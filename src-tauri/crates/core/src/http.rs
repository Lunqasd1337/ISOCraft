use crate::error::{ApiError, ErrorCode};
use crate::fs_utils::is_symlink_or_reparse;
use crate::process::{
    ProcessGuard, run_tracked_command_raw_cancellable, run_tracked_command_raw_limited,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::sync::Notify;

pub(crate) const MAX_REDIRECTS: usize = 5;
const MAX_HEADER_FILE_BYTES: u64 = 64 * 1024;
const HEADER_CAPTURE_OVERHEAD_BYTES: usize = 128 * 1024;
static SENTINEL_COUNTER: AtomicU64 = AtomicU64::new(1);

#[derive(Debug)]
pub(crate) struct TempPathGuard {
    files: Vec<PathBuf>,
    dirs: Vec<PathBuf>,
}

impl TempPathGuard {
    pub(crate) fn new() -> Self {
        Self {
            files: Vec::new(),
            dirs: Vec::new(),
        }
    }

    pub(crate) fn track_file(&mut self, path: PathBuf) {
        self.files.push(path);
    }

    pub(crate) fn track_dir(&mut self, path: PathBuf) {
        self.dirs.push(path);
    }

    pub(crate) fn disarm_file(&mut self, path: &Path) {
        self.files.retain(|p| p != path);
    }
}

impl Drop for TempPathGuard {
    fn drop(&mut self) {
        for f in &self.files {
            let _ = fs::remove_file(f);
        }
        for d in self.dirs.iter().rev() {
            let _ = fs::remove_dir_all(d);
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) enum HttpsError {
    Cancelled,
    BlockedRedirect(String),
    MissingLocation { status: u16, url: String },
    TooManyRedirects(String),
    SizeLimitExceeded(u64),
    CurlExit { exit_code: i32, stderr: String },
    Api(ApiError),
    Io(String),
}

impl HttpsError {
    pub(crate) fn into_api_error(self, context: &str) -> ApiError {
        match self {
            Self::Cancelled => ApiError::cancelled(),
            Self::BlockedRedirect(url) => ApiError::new(
                ErrorCode::BlockedUntrustedRedirect,
                format!("Blocked download redirect to untrusted host: '{url}'."),
            )
            .with_param("url", url),
            Self::MissingLocation { status, url } => ApiError::new(
                ErrorCode::RedirectMissingLocation,
                format!("HTTP {status} redirect missing Location header from '{url}'."),
            )
            .with_param("status", status.to_string())
            .with_param("url", url),
            Self::TooManyRedirects(url) => ApiError::new(
                ErrorCode::TooManyRedirects,
                format!("Too many redirects resolving download URL '{url}'."),
            )
            .with_param("url", url),
            Self::SizeLimitExceeded(max_bytes) => ApiError::new(
                ErrorCode::FileTooLarge,
                format!("{context} exceeded maximum allowed size of {max_bytes} bytes."),
            )
            .with_param("path", context.to_string())
            .with_param("maxBytes", max_bytes.to_string()),
            Self::CurlExit { exit_code, stderr } => {
                ApiError::unknown(format!("{context} (exit {exit_code}): {stderr}"))
            }
            Self::Api(err) => err,
            Self::Io(msg) => ApiError::unknown(msg),
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) enum PostBody {
    UrlEncoded(String),
    BinaryFile(PathBuf),
}

#[derive(Debug, Clone)]
pub(crate) struct HttpsFetchResponse {
    pub(crate) body: Vec<u8>,
}

fn is_valid_dns_label(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= 63
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// Validates that `url` uses `https://`, has no userinfo or non-443 port, contains only valid
/// ASCII DNS labels, and targets `*.microsoft.com` or `*.windowsupdate.com`.
pub fn is_allowed_microsoft_host(url: &str) -> bool {
    if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return false;
    }
    let Some(scheme) = url.get(..8) else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("https://") {
        return false;
    }

    let after_scheme = &url[8..];
    let authority = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') || authority.contains('\\') {
        return false;
    }

    let host_raw = if let Some((h, port_str)) = authority.split_once(':') {
        if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        let Ok(port) = port_str.parse::<u16>() else {
            return false;
        };
        if port != 443 {
            return false;
        }
        h
    } else {
        authority
    };

    let host = host_raw.to_ascii_lowercase();
    if host.is_empty()
        || host.len() > 253
        || host.starts_with('.')
        || host.ends_with('.')
        || host.contains("..")
    {
        return false;
    }

    if !host.split('.').all(is_valid_dns_label) {
        return false;
    }

    host == "microsoft.com"
        || host.ends_with(".microsoft.com")
        || host == "windowsupdate.com"
        || host.ends_with(".windowsupdate.com")
}

fn has_scheme_before_delimiter(loc: &str) -> bool {
    for b in loc.bytes() {
        match b {
            b':' => return true,
            b'/' | b'?' | b'#' => return false,
            _ => {}
        }
    }
    false
}

/// Safely resolves a `Location` header value against `current_url`, normalizing `http://` -> `https://`
/// and handling UTF-8 boundaries, relative paths without leading `/`, `?query`, and `#fragment`.
pub fn resolve_redirect_url(current_url: &str, location: &str) -> Option<String> {
    let loc = location.trim();
    if loc.is_empty() || loc.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    if loc
        .get(..8)
        .is_some_and(|p| p.eq_ignore_ascii_case("https://"))
    {
        return Some(format!("https://{}", &loc[8..]));
    }
    if loc
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("http://"))
    {
        return Some(format!("https://{}", &loc[7..]));
    }
    if let Some(rest) = loc.strip_prefix("//") {
        return Some(format!("https://{rest}"));
    }
    if has_scheme_before_delimiter(loc) {
        return None;
    }

    if !current_url
        .get(..8)
        .is_some_and(|p| p.eq_ignore_ascii_case("https://"))
    {
        return None;
    }
    let after_scheme = &current_url[8..];
    let authority = after_scheme
        .split(['/', '?', '#'])
        .next()
        .filter(|a| !a.is_empty())?;

    if loc.starts_with('/') {
        return Some(format!("https://{authority}{loc}"));
    }
    if loc.starts_with('?') {
        let path_end = after_scheme.find(['?', '#']).unwrap_or(after_scheme.len());
        return Some(format!("https://{}{loc}", &after_scheme[..path_end]));
    }
    if loc.starts_with('#') {
        let frag_end = after_scheme.find('#').unwrap_or(after_scheme.len());
        return Some(format!("https://{}{loc}", &after_scheme[..frag_end]));
    }

    let path_end = after_scheme.find(['?', '#']).unwrap_or(after_scheme.len());
    let base_no_query = &after_scheme[..path_end];
    if let Some(dir_end) = base_no_query.rfind('/') {
        Some(format!("https://{}/{loc}", &base_no_query[..dir_end]))
    } else {
        Some(format!("https://{authority}/{loc}"))
    }
}

fn find_header_terminator(buf: &[u8]) -> Option<(usize, usize)> {
    let mut i = 0usize;
    while i < buf.len() {
        if buf[i] == b'\r' && buf.get(i..i + 4) == Some(b"\r\n\r\n") {
            return Some((i, i + 4));
        }
        if buf[i] == b'\n' && buf.get(i..i + 2) == Some(b"\n\n") {
            return Some((i, i + 2));
        }
        i += 1;
    }
    None
}

fn parse_status_line(block: &[u8]) -> Option<(u16, String)> {
    let first_line_end = block
        .iter()
        .position(|&b| b == b'\n')
        .unwrap_or(block.len());
    let line = std::str::from_utf8(&block[..first_line_end])
        .ok()?
        .trim_end_matches('\r')
        .trim();
    if !line
        .get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case("HTTP/"))
    {
        return None;
    }
    let mut parts = line.split_whitespace();
    let _proto = parts.next()?;
    let code = parts.next()?.parse::<u16>().ok()?;
    let reason = parts.collect::<Vec<_>>().join(" ").to_ascii_lowercase();
    Some((code, reason))
}

fn is_intermediate_http_block(block: &[u8]) -> bool {
    let Some((code, reason)) = parse_status_line(block) else {
        return false;
    };
    (100..=199).contains(&code) || (code == 200 && reason.contains("connection established"))
}

fn starts_with_http_status(slice: &[u8]) -> bool {
    let trimmed = slice
        .iter()
        .position(|&b| !matches!(b, b'\r' | b'\n' | b' ' | b'\t'))
        .map(|idx| &slice[idx..])
        .unwrap_or(&[]);
    trimmed
        .get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case(b"HTTP/"))
}

/// Splits `curl -i` output into `(final_header_block, body)`, skipping any `1xx` or proxy
/// `200 Connection established` header blocks.
pub(crate) fn split_curl_headers_and_body(raw: &[u8]) -> Result<(&[u8], &[u8]), String> {
    let mut pos = 0usize;
    loop {
        if !starts_with_http_status(&raw[pos..]) {
            return Err("Malformed HTTP response headers from curl.".to_string());
        }
        let Some((hdr_end, rest_rel)) = find_header_terminator(&raw[pos..]) else {
            return Err("Incomplete HTTP headers in curl response.".to_string());
        };
        let block = &raw[pos..pos + hdr_end];
        let rest_start = pos + rest_rel;
        if is_intermediate_http_block(block) && starts_with_http_status(&raw[rest_start..]) {
            pos = rest_start;
            continue;
        }
        return Ok((block, &raw[rest_start..]));
    }
}

/// Returns `(final_header_block, is_complete)` from a `-D <hdr_path>` dump file.
pub(crate) fn extract_final_header_block(raw_headers: &[u8]) -> (&[u8], bool) {
    let mut pos = 0usize;
    while pos < raw_headers.len() {
        if let Some((hdr_end, next_rel)) = find_header_terminator(&raw_headers[pos..]) {
            let block = &raw_headers[pos..pos + hdr_end];
            let next_pos = pos + next_rel;
            if is_intermediate_http_block(block) && next_pos < raw_headers.len() {
                pos = next_pos;
                continue;
            }
            return (block, true);
        }
        return (&raw_headers[pos..], false);
    }
    (&[], false)
}

/// Extracts the `Location` header from the final HTTP header block.
pub fn extract_redirect_location(headers: &str) -> Option<String> {
    let (block, _) = extract_final_header_block(headers.as_bytes());
    let text = String::from_utf8_lossy(block);
    let mut last_location: Option<String> = None;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed
            .get(..9)
            .is_some_and(|p| p.eq_ignore_ascii_case("location:"))
        {
            let val = trimmed[9..].trim();
            if !val.is_empty() {
                last_location = Some(val.to_string());
            }
        }
    }
    last_location
}

/// Parses `Content-Length` from the final HTTP header block, ignoring incomplete trailing lines
/// when `block_complete` is false.
pub(crate) fn parse_content_length_from_bytes(bytes: &[u8], block_complete: bool) -> Option<u64> {
    let (block, _) = extract_final_header_block(bytes);
    let mut found: Option<u64> = None;

    for raw_line in block.split_inclusive(|&b| b == b'\n') {
        let has_newline = raw_line.ends_with(b"\n");
        if !has_newline && !block_complete {
            continue;
        }
        let line = String::from_utf8_lossy(raw_line);
        let trimmed = line.trim();
        if trimmed
            .get(..15)
            .is_some_and(|p| p.eq_ignore_ascii_case("content-length:"))
            && let Ok(len) = trimmed[15..].trim().parse::<u64>()
            && len > 0
        {
            found = Some(len);
        }
    }
    found
}

fn next_sentinel() -> String {
    let pid = std::process::id();
    let nonce = SENTINEL_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("__ISOCRAFT_META_{pid}_{nonce}__")
}

/// Parses `\n<sentinel>\n<http_code>\n<url_effective>` (or Windows CRLF `\r\n<sentinel>\r\n...`)
/// from the end of curl's stdout. Fails closed if the sentinel or `url_effective` is missing or empty.
pub(crate) fn parse_curl_meta_trailer<'a>(
    raw: &'a [u8],
    sentinel: &str,
) -> Result<(&'a [u8], u16, String), String> {
    let crlf_marker = format!("\r\n{sentinel}\r\n");
    let lf_marker = format!("\n{sentinel}\n");
    let mixed_marker = format!("\n{sentinel}\r\n");
    let search_start = raw.len().saturating_sub(16 * 1024);
    let tail = &raw[search_start..];

    let best_match = [&crlf_marker, &lf_marker, &mixed_marker]
        .into_iter()
        .filter_map(|marker| {
            let bytes = marker.as_bytes();
            tail.windows(bytes.len())
                .rposition(|w| w == bytes)
                .map(|rel| (rel, bytes.len()))
        })
        .max_by_key(|&(rel, len)| (rel + len, len));

    let (rel, marker_len) =
        best_match.ok_or_else(|| "Missing curl metadata trailer.".to_string())?;
    let marker_pos = search_start + rel;
    let payload = &raw[..marker_pos];
    let trailer_bytes = &raw[marker_pos + marker_len..];
    let trailer_str = String::from_utf8_lossy(trailer_bytes);
    let mut lines = trailer_str.lines();
    let code_str = lines
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Missing HTTP status code in curl metadata trailer.".to_string())?;
    let status = code_str
        .parse::<u16>()
        .map_err(|_| format!("Invalid HTTP status code '{code_str}' in curl metadata trailer."))?;
    let effective_url = lines
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Missing effective URL in curl metadata trailer.".to_string())?
        .to_string();

    Ok((payload, status, effective_url))
}

async fn ensure_non_symlink_if_exists(path: &Path) -> Result<(), HttpsError> {
    if let Ok(meta) = tokio::fs::symlink_metadata(path).await
        && is_symlink_or_reparse(&meta)
    {
        let path_str = path.to_string_lossy().to_string();
        return Err(HttpsError::Api(
            ApiError::new(
                ErrorCode::SymlinkOverwriteBlocked,
                format!("Refusing to overwrite symlink or reparse point at '{path_str}'."),
            )
            .with_param("path", path_str),
        ));
    }
    Ok(())
}

async fn read_header_file_bounded(path: &Path) -> Result<Vec<u8>, String> {
    if let Ok(meta) = tokio::fs::symlink_metadata(path).await
        && is_symlink_or_reparse(&meta)
    {
        return Err(format!(
            "Symbolic links and reparse points are not allowed for '{}'.",
            path.display()
        ));
    }
    let file = tokio::fs::File::open(path)
        .await
        .map_err(|e| format!("Failed opening header file '{}': {e}", path.display()))?;
    let mut buf = Vec::new();
    let mut limited = file.take(MAX_HEADER_FILE_BYTES);
    limited
        .read_to_end(&mut buf)
        .await
        .map_err(|e| format!("Failed reading header file '{}': {e}", path.display()))?;
    Ok(buf)
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn https_fetch_bounded(
    curl_path: &Path,
    initial_url: &str,
    post_body: Option<PostBody>,
    headers: &[(&str, &str)],
    user_agent: Option<&str>,
    connect_timeout_secs: u32,
    max_time_secs: u32,
    max_body_bytes: usize,
    guard: Option<&ProcessGuard>,
) -> Result<HttpsFetchResponse, HttpsError> {
    if !is_allowed_microsoft_host(initial_url) {
        return Err(HttpsError::BlockedRedirect(initial_url.to_string()));
    }

    let mut current_url = initial_url.to_string();
    let mut active_post = post_body;
    let curl_str = curl_path.to_string_lossy().to_string();
    let raw_limit = max_body_bytes.saturating_add(HEADER_CAPTURE_OVERHEAD_BYTES);

    for hop in 0..=MAX_REDIRECTS {
        if guard.is_some_and(ProcessGuard::is_cancel_requested) {
            return Err(HttpsError::Cancelled);
        }
        if !is_allowed_microsoft_host(&current_url) {
            return Err(HttpsError::BlockedRedirect(current_url));
        }

        let sentinel = next_sentinel();
        let write_out = format!("\n{sentinel}\n%{{http_code}}\n%{{url_effective}}");
        let mut args = vec![
            "-sS".to_string(),
            "-i".to_string(),
            "--max-filesize".to_string(),
            max_body_bytes.to_string(),
            "--proto".to_string(),
            "=https".to_string(),
            "--fail".to_string(),
            "--connect-timeout".to_string(),
            connect_timeout_secs.to_string(),
            "--max-time".to_string(),
            max_time_secs.to_string(),
            "-w".to_string(),
            write_out,
        ];

        if let Some(ua) = user_agent {
            args.push("-A".to_string());
            args.push(ua.to_string());
        }
        for (name, value) in headers {
            if active_post.is_none() && name.eq_ignore_ascii_case("content-type") {
                continue;
            }
            args.push("-H".to_string());
            args.push(format!("{name}: {value}"));
        }
        if let Some(ref body) = active_post {
            args.push("-X".to_string());
            args.push("POST".to_string());
            match body {
                PostBody::UrlEncoded(form) => {
                    args.push("--data-urlencode".to_string());
                    args.push(form.clone());
                }
                PostBody::BinaryFile(path) => {
                    args.push("--data-binary".to_string());
                    args.push(format!("@{}", path.to_string_lossy()));
                }
            }
        }
        args.push(current_url.clone());

        let out = run_tracked_command_raw_limited(&curl_str, &args, None, guard, raw_limit)
            .await
            .map_err(|e| {
                if e.is_cancelled() {
                    HttpsError::Cancelled
                } else if e.code == ErrorCode::FileTooLarge {
                    HttpsError::SizeLimitExceeded(max_body_bytes as u64)
                } else {
                    HttpsError::Api(e)
                }
            })?;

        if out.exit_code != 0 {
            return Err(HttpsError::CurlExit {
                exit_code: out.exit_code,
                stderr: String::from_utf8_lossy(&out.stderr).trim().to_string(),
            });
        }

        let (payload, status, effective_url) = parse_curl_meta_trailer(&out.stdout, &sentinel)
            .map_err(|err| {
                HttpsError::Io(format!(
                    "Failed parsing curl metadata trailer for '{current_url}': {err}"
                ))
            })?;
        if !is_allowed_microsoft_host(&effective_url) {
            return Err(HttpsError::BlockedRedirect(effective_url));
        }

        let (hdr_block, body_slice) =
            split_curl_headers_and_body(payload).map_err(HttpsError::Io)?;

        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            if hop == MAX_REDIRECTS {
                return Err(HttpsError::TooManyRedirects(initial_url.to_string()));
            }
            let hdr_str = String::from_utf8_lossy(hdr_block);
            let loc =
                extract_redirect_location(&hdr_str).ok_or_else(|| HttpsError::MissingLocation {
                    status,
                    url: current_url.clone(),
                })?;
            let next = resolve_redirect_url(&current_url, &loc)
                .ok_or_else(|| HttpsError::BlockedRedirect(loc.clone()))?;
            if !is_allowed_microsoft_host(&next) {
                return Err(HttpsError::BlockedRedirect(next));
            }
            if matches!(status, 301..=303) {
                active_post = None;
            }
            current_url = next;
            continue;
        }

        if !(200..=299).contains(&status) {
            return Err(HttpsError::Io(format!(
                "Unexpected HTTP status {status} from '{effective_url}'."
            )));
        }

        if body_slice.len() > max_body_bytes {
            return Err(HttpsError::SizeLimitExceeded(max_body_bytes as u64));
        }

        return Ok(HttpsFetchResponse {
            body: body_slice.to_vec(),
        });
    }

    Err(HttpsError::TooManyRedirects(initial_url.to_string()))
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn https_download_to_file<FProg>(
    curl_path: &Path,
    initial_url: &str,
    part_path: &Path,
    hdr_path: &Path,
    max_bytes: u64,
    user_agent: Option<&str>,
    connect_timeout_secs: u32,
    max_time_secs: Option<u32>,
    speed_limit: Option<(u32, u32)>,
    guard: Option<&ProcessGuard>,
    mut on_progress: FProg,
) -> Result<String, HttpsError>
where
    FProg: FnMut(u64, Option<u64>) + Send,
{
    if !is_allowed_microsoft_host(initial_url) {
        return Err(HttpsError::BlockedRedirect(initial_url.to_string()));
    }

    let mut current_url = initial_url.to_string();
    let curl_str = curl_path.to_string_lossy().to_string();

    for hop in 0..=MAX_REDIRECTS {
        if guard.is_some_and(ProcessGuard::is_cancel_requested) {
            return Err(HttpsError::Cancelled);
        }
        if !is_allowed_microsoft_host(&current_url) {
            return Err(HttpsError::BlockedRedirect(current_url));
        }

        ensure_non_symlink_if_exists(part_path).await?;
        ensure_non_symlink_if_exists(hdr_path).await?;
        let _ = tokio::fs::remove_file(part_path).await;
        let _ = tokio::fs::remove_file(hdr_path).await;

        let sentinel = next_sentinel();
        let write_out = format!("\n{sentinel}\n%{{http_code}}\n%{{url_effective}}");
        let mut args = vec![
            "-sS".to_string(),
            "--max-filesize".to_string(),
            max_bytes.to_string(),
            "--proto".to_string(),
            "=https".to_string(),
            "--fail".to_string(),
            "--connect-timeout".to_string(),
            connect_timeout_secs.to_string(),
        ];
        if let Some(max_t) = max_time_secs {
            args.push("--max-time".to_string());
            args.push(max_t.to_string());
        }
        if let Some((min_bytes_per_sec, secs)) = speed_limit {
            args.push("--speed-limit".to_string());
            args.push(min_bytes_per_sec.to_string());
            args.push("--speed-time".to_string());
            args.push(secs.to_string());
        }
        if let Some(ua) = user_agent {
            args.push("-A".to_string());
            args.push(ua.to_string());
        }
        args.extend([
            "-w".to_string(),
            write_out,
            "-D".to_string(),
            hdr_path.to_string_lossy().to_string(),
            "-o".to_string(),
            part_path.to_string_lossy().to_string(),
            current_url.clone(),
        ]);

        let local_cancel = (Arc::new(AtomicBool::new(false)), Arc::new(Notify::new()));
        let mut cmd_fut = std::pin::pin!(run_tracked_command_raw_cancellable(
            &curl_str,
            &args,
            None,
            guard,
            Some(&local_cancel),
        ));
        let mut interval = tokio::time::interval(Duration::from_millis(180));
        let mut cached_content_length: Option<u64> = None;
        let mut hdr_finished = false;
        let mut size_exceeded = false;

        let cmd_res = loop {
            tokio::select! {
                res = &mut cmd_fut => break res,
                _ = interval.tick() => {
                    let downloaded = tokio::fs::metadata(part_path).await.map(|m| m.len()).unwrap_or(0);
                    if downloaded > max_bytes {
                        size_exceeded = true;
                        local_cancel.0.store(true, Ordering::SeqCst);
                        local_cancel.1.notify_waiters();
                        break (&mut cmd_fut).await;
                    }
                    if cached_content_length.is_none() && !hdr_finished
                        && let Ok(hdr_bytes) = read_header_file_bounded(hdr_path).await
                    {
                        let (_, complete) = extract_final_header_block(&hdr_bytes);
                        if let Some(len) = parse_content_length_from_bytes(&hdr_bytes, complete) {
                            cached_content_length = Some(len);
                            hdr_finished = true;
                        } else if complete {
                            hdr_finished = true;
                        }
                    }
                    on_progress(downloaded, cached_content_length);
                }
            }
        };

        if size_exceeded {
            let _ = tokio::fs::remove_file(part_path).await;
            let _ = tokio::fs::remove_file(hdr_path).await;
            return Err(HttpsError::SizeLimitExceeded(max_bytes));
        }

        let out = match cmd_res {
            Ok(o) => o,
            Err(e) => {
                let _ = tokio::fs::remove_file(part_path).await;
                let _ = tokio::fs::remove_file(hdr_path).await;
                if e.is_cancelled() {
                    return Err(HttpsError::Cancelled);
                }
                return Err(HttpsError::Api(e));
            }
        };

        if guard.is_some_and(ProcessGuard::is_cancel_requested) {
            let _ = tokio::fs::remove_file(part_path).await;
            let _ = tokio::fs::remove_file(hdr_path).await;
            return Err(HttpsError::Cancelled);
        }

        if out.exit_code != 0 {
            let _ = tokio::fs::remove_file(part_path).await;
            let _ = tokio::fs::remove_file(hdr_path).await;
            return Err(HttpsError::CurlExit {
                exit_code: out.exit_code,
                stderr: String::from_utf8_lossy(&out.stderr).trim().to_string(),
            });
        }

        let (_, status, effective_url) = match parse_curl_meta_trailer(&out.stdout, &sentinel) {
            Ok(parsed) => parsed,
            Err(err) => {
                let _ = tokio::fs::remove_file(part_path).await;
                let _ = tokio::fs::remove_file(hdr_path).await;
                return Err(HttpsError::Io(format!(
                    "Failed parsing curl metadata trailer for '{current_url}': {err}"
                )));
            }
        };
        if !is_allowed_microsoft_host(&effective_url) {
            let _ = tokio::fs::remove_file(part_path).await;
            let _ = tokio::fs::remove_file(hdr_path).await;
            return Err(HttpsError::BlockedRedirect(effective_url));
        }

        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            if hop == MAX_REDIRECTS {
                let _ = tokio::fs::remove_file(part_path).await;
                let _ = tokio::fs::remove_file(hdr_path).await;
                return Err(HttpsError::TooManyRedirects(initial_url.to_string()));
            }
            let hdr_bytes = read_header_file_bounded(hdr_path)
                .await
                .map_err(HttpsError::Io)?;
            let hdr_str = String::from_utf8_lossy(&hdr_bytes);
            let Some(loc) = extract_redirect_location(&hdr_str) else {
                let _ = tokio::fs::remove_file(part_path).await;
                let _ = tokio::fs::remove_file(hdr_path).await;
                return Err(HttpsError::MissingLocation {
                    status,
                    url: current_url.clone(),
                });
            };
            let Some(next) = resolve_redirect_url(&current_url, &loc) else {
                let _ = tokio::fs::remove_file(part_path).await;
                let _ = tokio::fs::remove_file(hdr_path).await;
                return Err(HttpsError::BlockedRedirect(loc));
            };
            if !is_allowed_microsoft_host(&next) {
                let _ = tokio::fs::remove_file(part_path).await;
                let _ = tokio::fs::remove_file(hdr_path).await;
                return Err(HttpsError::BlockedRedirect(next));
            }
            let _ = tokio::fs::remove_file(part_path).await;
            let _ = tokio::fs::remove_file(hdr_path).await;
            current_url = next;
            continue;
        }

        if !(200..=299).contains(&status) {
            let _ = tokio::fs::remove_file(part_path).await;
            let _ = tokio::fs::remove_file(hdr_path).await;
            return Err(HttpsError::Io(format!(
                "Unexpected HTTP status {status} from '{effective_url}'."
            )));
        }

        let _ = tokio::fs::remove_file(hdr_path).await;
        let part_meta = match tokio::fs::symlink_metadata(part_path).await {
            Ok(meta) => meta,
            Err(e) => {
                let _ = tokio::fs::remove_file(part_path).await;
                return Err(HttpsError::Io(format!(
                    "Downloaded file '{}' is missing: {e}",
                    part_path.display()
                )));
            }
        };
        if is_symlink_or_reparse(&part_meta) || !part_meta.is_file() {
            let _ = tokio::fs::remove_file(part_path).await;
            return Err(HttpsError::Io(format!(
                "Downloaded path '{}' is not a regular non-symlink file.",
                part_path.display()
            )));
        }
        if part_meta.len() > max_bytes {
            let _ = tokio::fs::remove_file(part_path).await;
            return Err(HttpsError::SizeLimitExceeded(max_bytes));
        }

        return Ok(effective_url);
    }

    Err(HttpsError::TooManyRedirects(initial_url.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_strict_dns_labels_and_https_in_microsoft_hosts() {
        assert!(is_allowed_microsoft_host(
            "HTTPS://WWW.CATALOG.UPDATE.MICROSOFT.COM/Search.aspx"
        ));
        assert!(is_allowed_microsoft_host(
            "https://download.windowsupdate.com:443/file.msu"
        ));
        assert!(!is_allowed_microsoft_host(
            "https://bad%2fhost.microsoft.com/file.msu"
        ));
        assert!(!is_allowed_microsoft_host(
            "https://bad_host.microsoft.com/file.msu"
        ));
        assert!(!is_allowed_microsoft_host(
            "https://-bad.microsoft.com/file.msu"
        ));
        assert!(!is_allowed_microsoft_host(
            "https://bad-.microsoft.com/file.msu"
        ));
        assert!(!is_allowed_microsoft_host(
            "https://münchen.microsoft.com/file.msu"
        ));
        let long_label = "a".repeat(64);
        assert!(!is_allowed_microsoft_host(&format!(
            "https://{long_label}.microsoft.com/file.msu"
        )));
    }

    #[test]
    fn resolves_redirects_safely_including_utf8_and_relative_without_slash() {
        // Multi-byte UTF-8 right across byte 7/8 must never panic
        assert_eq!(
            resolve_redirect_url(
                "https://www.catalog.update.microsoft.com/Search.aspx",
                "Яндекс"
            )
            .as_deref(),
            Some("https://www.catalog.update.microsoft.com/Яндекс")
        );
        assert_eq!(
            resolve_redirect_url("https://www.catalog.update.microsoft.com/Search.aspx", "ф")
                .as_deref(),
            Some("https://www.catalog.update.microsoft.com/ф")
        );
        // 4-byte UTF-8 emoji straddling byte index 7/8
        assert_eq!(
            resolve_redirect_url(
                "https://www.catalog.update.microsoft.com/Search.aspx",
                "abcdef🎉"
            )
            .as_deref(),
            Some("https://www.catalog.update.microsoft.com/abcdef🎉")
        );
        assert_eq!(
            resolve_redirect_url(
                "https://www.catalog.update.microsoft.com/Search.aspx",
                "abcdefg🎉"
            )
            .as_deref(),
            Some("https://www.catalog.update.microsoft.com/abcdefg🎉")
        );
        let non_ascii_loc = "HTTP/1.1 302 Found\r\nLocation: /Обновление/файл.msu\r\n\r\n";
        assert_eq!(
            extract_redirect_location(non_ascii_loc).as_deref(),
            Some("/Обновление/файл.msu")
        );

        // Case-insensitive schemes
        assert_eq!(
            resolve_redirect_url(
                "HTTPS://www.catalog.update.microsoft.com/Search.aspx",
                "HTTPS://download.windowsupdate.com/a.msu"
            )
            .as_deref(),
            Some("https://download.windowsupdate.com/a.msu")
        );
        assert_eq!(
            resolve_redirect_url(
                "HTTPS://www.catalog.update.microsoft.com/Search.aspx",
                "/DownloadDialog.aspx"
            )
            .as_deref(),
            Some("https://www.catalog.update.microsoft.com/DownloadDialog.aspx")
        );

        // Relative redirects without leading '/' when base URL has no path slash
        assert_eq!(
            resolve_redirect_url("https://download.microsoft.com", "sub/file.msu").as_deref(),
            Some("https://download.microsoft.com/sub/file.msu")
        );
        assert_eq!(
            resolve_redirect_url("https://download.microsoft.com?v=1", "file.msu").as_deref(),
            Some("https://download.microsoft.com/file.msu")
        );
        assert_eq!(
            resolve_redirect_url(
                "https://www.catalog.update.microsoft.com/v1/Search.aspx?q=1",
                "DownloadDialog.aspx"
            )
            .as_deref(),
            Some("https://www.catalog.update.microsoft.com/v1/DownloadDialog.aspx")
        );
        assert_eq!(
            resolve_redirect_url(
                "https://www.catalog.update.microsoft.com/Search.aspx?q=1",
                "?q=2"
            )
            .as_deref(),
            Some("https://www.catalog.update.microsoft.com/Search.aspx?q=2")
        );

        // Reject unsafe non-HTTP schemes
        assert!(
            resolve_redirect_url(
                "https://www.catalog.update.microsoft.com/Search.aspx",
                "file:///C:/Windows/win.ini"
            )
            .is_none()
        );
        assert!(
            resolve_redirect_url(
                "https://www.catalog.update.microsoft.com/Search.aspx",
                "javascript:alert(1)"
            )
            .is_none()
        );
    }

    #[test]
    fn parses_final_http_headers_across_proxy_tunnel_and_100_continue() {
        let raw = b"HTTP/1.1 200 Connection established\r\n\r\n\
            HTTP/1.1 100 Continue\r\n\r\n\
            HTTP/1.1 302 Found\r\nContent-Length: 42\r\nLocation: https://download.windowsupdate.com/kb.msu\r\n\r\n\
            Redirect body";
        let (hdrs, body) = split_curl_headers_and_body(raw).unwrap();
        let hdr_str = String::from_utf8_lossy(hdrs);
        assert!(hdr_str.starts_with("HTTP/1.1 302 Found"));
        assert_eq!(body, b"Redirect body");
        assert_eq!(
            extract_redirect_location(&hdr_str).as_deref(),
            Some("https://download.windowsupdate.com/kb.msu")
        );
        assert_eq!(parse_content_length_from_bytes(hdrs, true), Some(42));

        // Partial Content-Length line without newline must not be parsed prematurely
        let partial = b"HTTP/1.1 200 OK\r\nContent-Length: 12";
        let (block, complete) = extract_final_header_block(partial);
        assert!(!complete);
        assert_eq!(parse_content_length_from_bytes(block, complete), None);
    }

    #[test]
    fn parses_curl_meta_trailer_and_fails_closed_when_missing() {
        let sentinel = "__ISOCRAFT_META_1_1__";
        let good = format!("HTTP/1.1 200 OK\r\n\r\nbody\n{sentinel}\n200\nhttps://microsoft.com/");
        let (payload, status, eff) = parse_curl_meta_trailer(good.as_bytes(), sentinel).unwrap();
        assert_eq!(payload, b"HTTP/1.1 200 OK\r\n\r\nbody");
        assert_eq!(status, 200);
        assert_eq!(eff, "https://microsoft.com/");

        // Windows curl.exe `-o <file>` text-mode stdout converts LF in `-w` to CRLF.
        let win_download_trailer =
            format!("\r\n{sentinel}\r\n200\r\nhttps://cdn.winget.microsoft.com/cache/source2.msix");
        let (payload, status, eff) =
            parse_curl_meta_trailer(win_download_trailer.as_bytes(), sentinel).unwrap();
        assert_eq!(payload, b"");
        assert_eq!(status, 200);
        assert_eq!(eff, "https://cdn.winget.microsoft.com/cache/source2.msix");

        // CRLF trailer after payload.
        let crlf_with_payload =
            format!("HTTP/1.1 200 OK\r\n\r\nbody\r\n{sentinel}\r\n200\r\nhttps://microsoft.com/");
        let (payload, status, eff) =
            parse_curl_meta_trailer(crlf_with_payload.as_bytes(), sentinel).unwrap();
        assert_eq!(payload, b"HTTP/1.1 200 OK\r\n\r\nbody");
        assert_eq!(status, 200);
        assert_eq!(eff, "https://microsoft.com/");

        // Binary payload ending in '\r' before an LF trailer must preserve the trailing '\r'.
        let binary_cr_before_lf =
            format!("HTTP/1.1 200 OK\r\n\r\nbody\r\n{sentinel}\n200\nhttps://microsoft.com/");
        let (payload, status, eff) =
            parse_curl_meta_trailer(binary_cr_before_lf.as_bytes(), sentinel).unwrap();
        assert_eq!(payload, b"HTTP/1.1 200 OK\r\n\r\nbody\r");
        assert_eq!(status, 200);
        assert_eq!(eff, "https://microsoft.com/");

        // Mixed `\n<sentinel>\r\n` trailer.
        let mixed =
            format!("HTTP/1.1 200 OK\r\n\r\nbody\n{sentinel}\r\n200\r\nhttps://microsoft.com/");
        let (payload, status, eff) = parse_curl_meta_trailer(mixed.as_bytes(), sentinel).unwrap();
        assert_eq!(payload, b"HTTP/1.1 200 OK\r\n\r\nbody");
        assert_eq!(status, 200);
        assert_eq!(eff, "https://microsoft.com/");

        assert!(parse_curl_meta_trailer(b"body without sentinel", sentinel).is_err());
        let empty_eff = format!("body\n{sentinel}\n200\n   ");
        assert!(parse_curl_meta_trailer(empty_eff.as_bytes(), sentinel).is_err());
        let empty_eff_crlf = format!("\r\n{sentinel}\r\n200\r\n   \r\n");
        assert!(parse_curl_meta_trailer(empty_eff_crlf.as_bytes(), sentinel).is_err());
    }

    #[test]
    fn temp_path_guard_cleans_on_drop_and_respects_disarm() {
        let dir = std::env::temp_dir().join(format!("isocraft_http_guard_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let keep = dir.join("keep.msu");
        let drop_me = dir.join("drop.part");
        let drop_dir = dir.join("tmp_sub");
        fs::create_dir_all(&drop_dir).unwrap();
        fs::write(&keep, b"ok").unwrap();
        fs::write(&drop_me, b"part").unwrap();
        fs::write(drop_dir.join("inner.txt"), b"x").unwrap();

        {
            let mut guard = TempPathGuard::new();
            guard.track_file(keep.clone());
            guard.track_file(drop_me.clone());
            guard.track_dir(drop_dir.clone());
            guard.disarm_file(&keep);
        }

        assert!(keep.exists());
        assert!(!drop_me.exists());
        assert!(!drop_dir.exists());

        let _ = fs::remove_dir_all(&dir);
    }
}
