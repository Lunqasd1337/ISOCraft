use crate::error::{ApiError, CoreResult, ErrorCode};
use crate::fs_utils::{
    DEFAULT_COPY_BUFFER_SIZE, copy_file_cancellable_with_buf, is_path_overlapping_dir,
    is_symlink_or_reparse, is_unc_or_device_path, prepare_file_for_overwrite, read_file_bounded,
};
use crate::image::decode_text_bytes;
use crate::iso::{validate_autounattend_bytes, validate_autounattend_with_bytes};
use crate::reg_parser::{OfflineHive, ParsedOpKind, ParsedRegOp, RegValueData};
use crate::registry::apply_reg_ops_to_mount_cancellable;
use quick_xml::Reader;
use quick_xml::events::Event;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

const MAX_AUTOUNATTEND_BYTES: u64 = 16 * 1024 * 1024;
const BEFORE_LOGON_CALL_MARKER: &str = r#"ISOCraft\before_logon.cmd"#;
const FIRST_LOGON_CMD_MARKER: &str = r"ISOCraft\PostSetup\first_logon.cmd";
const RUNONCE_VALUE_NAME: &str = "ISOCraftPostSetup";
const RUNONCE_COMMAND: &str = r#"cmd.exe /c "C:\ProgramData\ISOCraft\PostSetup\first_logon.cmd""#;

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PostSetupPhase {
    BeforeLogon,
    FirstLogon,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FirstLogonMode {
    #[default]
    RunOnce,
    Autounattend,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PostSetupItemKind {
    Installer,
    Script,
    Winget,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WingetScope {
    #[default]
    Default,
    Machine,
    User,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WingetSource {
    #[default]
    Winget,
    Msstore,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PostSetupItem {
    #[serde(default)]
    pub id: String,
    pub kind: PostSetupItemKind,
    pub phase: PostSetupPhase,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub source_path: Option<String>,
    #[serde(default)]
    pub args: String,
    #[serde(default)]
    pub winget_id: Option<String>,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub winget_source: WingetSource,
    #[serde(default)]
    pub winget_scope: WingetScope,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PostSetupBuildPlan {
    pub items: Vec<PostSetupItem>,
    pub first_logon_mode: FirstLogonMode,
    #[serde(default = "default_true")]
    pub cleanup_temp_files: bool,
    #[serde(default = "default_true")]
    pub wait_for_network: bool,
    #[serde(default = "default_true")]
    pub elevate_first_logon: bool,
}

impl Default for PostSetupBuildPlan {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            first_logon_mode: FirstLogonMode::RunOnce,
            cleanup_temp_files: true,
            wait_for_network: true,
            elevate_first_logon: true,
        }
    }
}

impl PostSetupBuildPlan {
    pub fn has_enabled_items(&self) -> bool {
        self.items.iter().any(|i| i.enabled)
    }

    pub fn has_enabled_before_logon(&self) -> bool {
        self.items
            .iter()
            .any(|i| i.enabled && i.phase == PostSetupPhase::BeforeLogon)
    }

    pub fn has_enabled_first_logon(&self) -> bool {
        self.items
            .iter()
            .any(|i| i.enabled && i.phase == PostSetupPhase::FirstLogon)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PostSetupFileScanResult {
    pub path: String,
    pub file_name: String,
    pub kind: PostSetupItemKind,
    pub extension: String,
    pub size_bytes: u64,
    pub suggested_args: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PostSetupPreview {
    pub setup_complete_snippet: Option<String>,
    pub before_logon_cmd: Option<String>,
    pub first_logon_cmd: Option<String>,
    pub first_logon_ps1: Option<String>,
    pub run_once_reg_entry: Option<String>,
    pub autounattend_snippet: Option<String>,
}

pub fn validate_winget_id(id: &str) -> CoreResult<()> {
    let trimmed = id.trim();
    if trimmed.is_empty() {
        return Err(ApiError::new(
            ErrorCode::PostSetupWingetEmpty,
            "Winget package ID must not be empty.",
        ));
    }
    if trimmed.len() > 128 {
        return Err(ApiError::new(
            ErrorCode::PostSetupWingetInvalid,
            format!("Winget package ID '{trimmed}' is too long."),
        )
        .with_param("id", trimmed));
    }
    if trimmed.starts_with('-') {
        return Err(ApiError::new(
            ErrorCode::PostSetupWingetInvalid,
            format!("Invalid Winget package ID '{trimmed}': must not start with '-'."),
        )
        .with_param("id", trimmed));
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'+' | b'-'))
    {
        return Err(ApiError::new(
            ErrorCode::PostSetupWingetInvalid,
            format!(
                "Invalid Winget package ID '{trimmed}': only letters, digits, '.', '_', '+', '-' are allowed."
            ),
        )
        .with_param("id", trimmed));
    }
    Ok(())
}

/// Splits an argument string into individual arguments using Win32 `CommandLineToArgvW` /
/// MSVCRT quoting rules, preserving backslashes in Windows paths and rejecting unclosed quotes.
pub fn tokenize_win32_args(raw: &str) -> CoreResult<Vec<String>> {
    let chars: Vec<char> = raw.chars().collect();
    let len = chars.len();
    let mut i = 0usize;
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut has_token = false;
    let mut in_quotes = false;

    while i < len {
        let ch = chars[i];
        if !in_quotes && (ch == ' ' || ch == '\t') {
            if has_token {
                tokens.push(std::mem::take(&mut cur));
                has_token = false;
            }
            while i < len && (chars[i] == ' ' || chars[i] == '\t') {
                i += 1;
            }
            continue;
        }

        has_token = true;
        if ch == '\\' {
            let mut bs = 0usize;
            while i + bs < len && chars[i + bs] == '\\' {
                bs += 1;
            }
            if i + bs < len && chars[i + bs] == '"' {
                for _ in 0..(bs / 2) {
                    cur.push('\\');
                }
                i += bs;
                if bs % 2 == 1 {
                    cur.push('"');
                    i += 1;
                } else if in_quotes && chars.get(i + 1) == Some(&'"') {
                    cur.push('"');
                    i += 2;
                } else {
                    in_quotes = !in_quotes;
                    i += 1;
                }
            } else {
                for _ in 0..bs {
                    cur.push('\\');
                }
                i += bs;
            }
        } else if ch == '"' {
            if in_quotes && chars.get(i + 1) == Some(&'"') {
                cur.push('"');
                i += 2;
            } else {
                in_quotes = !in_quotes;
                i += 1;
            }
        } else {
            cur.push(ch);
            i += 1;
        }
    }

    if in_quotes {
        return Err(ApiError::new(
            ErrorCode::PostSetupArgsUnsafe,
            "Post-Setup arguments contain an unclosed double quote.",
        ));
    }
    if has_token {
        tokens.push(cur);
    }
    Ok(tokens)
}

pub fn validate_args_safe(args: &str) -> CoreResult<()> {
    if args.contains(['\0', '\r', '\n', '\u{0085}', '\u{2028}', '\u{2029}'])
        || args.chars().any(|c| c.is_control() && c != '\t')
    {
        return Err(ApiError::new(
            ErrorCode::PostSetupArgsUnsafe,
            "Post-Setup arguments must not contain newline or NUL characters.",
        ));
    }
    tokenize_win32_args(args)?;
    Ok(())
}

pub fn scan_post_setup_file(path: &Path) -> CoreResult<PostSetupFileScanResult> {
    let raw = path.to_string_lossy();
    let path_str = raw.to_string();
    if raw.trim().is_empty() {
        return Err(ApiError::new(
            ErrorCode::PostSetupPathEmpty,
            "Post-Setup file path must not be empty.",
        ));
    }
    if is_unc_or_device_path(path) {
        return Err(ApiError::new(
            ErrorCode::UncPathNotAllowed,
            format!("UNC network or device paths are not allowed for '{path_str}'."),
        )
        .with_param("path", path_str));
    }
    let meta = fs::symlink_metadata(path).map_err(|_| {
        ApiError::new(
            ErrorCode::PostSetupFileNotFound,
            format!("Post-Setup file does not exist: '{path_str}'"),
        )
        .with_param("path", &path_str)
    })?;
    if is_symlink_or_reparse(&meta) {
        return Err(ApiError::new(
            ErrorCode::PostSetupSymlinkUnsupported,
            format!(
                "Symbolic links and junctions are not supported for Post-Setup files: '{path_str}'"
            ),
        )
        .with_param("path", path_str));
    }
    if !meta.is_file() {
        return Err(ApiError::new(
            ErrorCode::PostSetupNotRegularFile,
            format!("Post-Setup item must be a regular file: '{path_str}'"),
        )
        .with_param("path", path_str));
    }

    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();

    let (kind, suggested_args) = match ext.as_str() {
        "msi" => (PostSetupItemKind::Installer, "/qn /norestart".to_string()),
        "exe" => (PostSetupItemKind::Installer, String::new()),
        "ps1" | "cmd" | "bat" => (PostSetupItemKind::Script, String::new()),
        _ => {
            return Err(ApiError::new(
                ErrorCode::PostSetupUnsupportedFile,
                format!(
                    "Unsupported Post-Setup file '{path_str}'. Expected .exe, .msi, .ps1, .cmd, or .bat."
                ),
            )
            .with_param("path", path_str));
        }
    };

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("payload")
        .to_string();

    Ok(PostSetupFileScanResult {
        path: path_str,
        file_name,
        kind,
        extension: ext,
        size_bytes: meta.len(),
        suggested_args,
    })
}

pub fn validate_post_setup_item_metadata(item: &PostSetupItem) -> CoreResult<()> {
    validate_args_safe(&item.args)?;
    match item.kind {
        PostSetupItemKind::Winget => {
            if item.phase != PostSetupPhase::FirstLogon {
                return Err(ApiError::new(
                    ErrorCode::PostSetupWingetPhase,
                    "Winget packages can only run during the First Logon (User) phase.",
                ));
            }
            let id = item.winget_id.as_deref().unwrap_or("");
            validate_winget_id(id)?;
        }
        PostSetupItemKind::Installer | PostSetupItemKind::Script => {
            let raw = item.source_path.as_deref().map(str::trim).unwrap_or("");
            if raw.is_empty() {
                if item.enabled {
                    return Err(ApiError::new(
                        ErrorCode::PostSetupPathEmpty,
                        "Post-Setup local file path must not be empty.",
                    ));
                }
                return Ok(());
            }
            let p = Path::new(raw);
            let p_str = p.to_string_lossy().to_string();
            let ext = p
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_ascii_lowercase())
                .unwrap_or_default();
            let expected_kind = match ext.as_str() {
                "msi" | "exe" => PostSetupItemKind::Installer,
                "ps1" | "cmd" | "bat" => PostSetupItemKind::Script,
                _ => {
                    return Err(ApiError::new(
                        ErrorCode::PostSetupUnsupportedFile,
                        format!(
                            "Unsupported Post-Setup file '{p_str}'. Expected .exe, .msi, .ps1, .cmd, or .bat."
                        ),
                    )
                    .with_param("path", p_str));
                }
            };
            if expected_kind != item.kind {
                return Err(ApiError::unknown(format!(
                    "Post-Setup file '{p_str}' extension does not match item type."
                )));
            }
            if item.phase == PostSetupPhase::BeforeLogon || matches!(ext.as_str(), "cmd" | "bat") {
                format_cmd_args(&item.args)?;
            }
        }
    }
    Ok(())
}

pub fn validate_post_setup_plan(
    plan: &PostSetupBuildPlan,
    session_dir: Option<&Path>,
) -> CoreResult<()> {
    for item in &plan.items {
        if !item.enabled {
            continue;
        }
        validate_post_setup_item_metadata(item)?;
        if matches!(
            item.kind,
            PostSetupItemKind::Installer | PostSetupItemKind::Script
        ) {
            let raw = item.source_path.as_deref().map(str::trim).unwrap_or("");
            let p = Path::new(raw);
            let p_str = p.to_string_lossy().to_string();
            if is_unc_or_device_path(p) {
                return Err(ApiError::new(
                    ErrorCode::UncPathNotAllowedFor,
                    format!(
                        "Network/UNC or Windows device paths are not allowed for Post-Setup file: '{p_str}'"
                    ),
                )
                .with_param("label", "Post-Setup file")
                .with_param("path", p_str));
            }
            if let Some(sess) = session_dir
                && is_path_overlapping_dir(p, sess)
            {
                return Err(ApiError::new(
                    ErrorCode::InputInsideSessionCurrent,
                    format!(
                        "Post-Setup file cannot reside inside temporary workspace session_current: '{p_str}'"
                    ),
                )
                .with_param("label", "Post-Setup file")
                .with_param("path", p_str));
            }
            let scanned = scan_post_setup_file(p)?;
            if scanned.kind != item.kind {
                return Err(ApiError::unknown(format!(
                    "Post-Setup file '{p_str}' extension does not match item type."
                )));
            }
        }
    }
    Ok(())
}

fn sanitize_payload_filename(raw_name: &str) -> String {
    let cleaned: String = raw_name
        .trim()
        .chars()
        .map(|c| {
            if matches!(
                c,
                '<' | '>'
                    | ':'
                    | '"'
                    | '/'
                    | '\\'
                    | '|'
                    | '?'
                    | '*'
                    | '%'
                    | '&'
                    | '^'
                    | '$'
                    | '`'
                    | '!'
            ) || (c as u32) <= 0x1F
            {
                '_'
            } else {
                c
            }
        })
        .collect();
    if cleaned.is_empty() {
        "payload.bin".to_string()
    } else {
        cleaned
    }
}

fn payload_name_for_item(index: usize, item: &PostSetupItem) -> String {
    let base = item
        .source_path
        .as_deref()
        .and_then(|p| Path::new(p.trim()).file_name())
        .and_then(|n| n.to_str())
        .unwrap_or("payload.bin");
    format!("{:03}_{}", index + 1, sanitize_payload_filename(base))
}

fn file_extension_lower(path_str: &str) -> String {
    Path::new(path_str.trim())
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default()
}

fn ps_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

fn escape_cmd_echo_literal(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '^' | '&' | '|' | '<' | '>' | '(' | ')' | '"' | '!' => {
                out.push('^');
                out.push(ch);
            }
            '%' => out.push_str("%%"),
            _ => out.push(ch),
        }
    }
    out
}

fn needs_cmd_quoting(s: &str) -> bool {
    s.chars().any(|c| {
        c.is_whitespace() || matches!(c, '^' | '&' | '|' | '<' | '>' | '(' | ')' | '%' | ';' | ',')
    })
}

fn quote_cmd_value(val: &str) -> String {
    let mut out = String::with_capacity(val.len() + 2);
    out.push('"');
    for ch in val.chars() {
        if ch == '%' {
            out.push_str("%%");
        } else {
            out.push(ch);
        }
    }
    // Double any trailing backslashes so the closing '"' is not escaped by CommandLineToArgvW.
    let trailing_bs = val.chars().rev().take_while(|&c| c == '\\').count();
    for _ in 0..trailing_bs {
        out.push('\\');
    }
    out.push('"');
    out
}

fn format_cmd_args(args: &str) -> CoreResult<String> {
    validate_args_safe(args)?;
    let tokens = tokenize_win32_args(args)?;
    if tokens.is_empty() {
        return Ok(String::new());
    }

    let mut formatted = Vec::with_capacity(tokens.len());
    for tok in tokens {
        if tok.contains('"') {
            return Err(ApiError::new(
                ErrorCode::PostSetupArgsUnsafe,
                "Post-Setup arguments for Before-Logon or batch scripts must not contain escaped embedded quotes.",
            ));
        }
        if tok.is_empty() {
            formatted.push("\"\"".to_string());
        } else if !needs_cmd_quoting(&tok) {
            formatted.push(tok);
        } else if let Some((key, val)) = tok.split_once('=')
            && !key.is_empty()
            && key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-' | b'/'))
        {
            formatted.push(format!("{key}={}", quote_cmd_value(val)));
        } else {
            formatted.push(quote_cmd_value(&tok));
        }
    }

    Ok(formatted.join(" "))
}

pub fn format_winget_command(item: &PostSetupItem) -> String {
    let id = item.winget_id.as_deref().unwrap_or("").trim();
    let mut parts = vec![
        "winget".to_string(),
        "install".to_string(),
        "--id".to_string(),
        id.to_string(),
        "--exact".to_string(),
        "--silent".to_string(),
        "--accept-package-agreements".to_string(),
        "--accept-source-agreements".to_string(),
    ];
    parts.push("--source".to_string());
    match item.winget_source {
        WingetSource::Winget => parts.push("winget".to_string()),
        WingetSource::Msstore => parts.push("msstore".to_string()),
    }
    match item.winget_scope {
        WingetScope::Default => {}
        WingetScope::Machine => {
            parts.push("--scope".to_string());
            parts.push("machine".to_string());
        }
        WingetScope::User => {
            parts.push("--scope".to_string());
            parts.push("user".to_string());
        }
    }
    let extra = item.args.trim();
    if !extra.is_empty() {
        parts.push(extra.to_string());
    }
    parts.join(" ")
}

pub fn generate_before_logon_cmd(plan: &PostSetupBuildPlan) -> CoreResult<Option<String>> {
    let active: Vec<(usize, &PostSetupItem)> = plan
        .items
        .iter()
        .enumerate()
        .filter(|(_, i)| i.enabled && i.phase == PostSetupPhase::BeforeLogon)
        .collect();
    if active.is_empty() {
        return Ok(None);
    }

    let mut lines: Vec<String> = vec![
        "@echo off".to_string(),
        "chcp 65001 >nul".to_string(),
        "setlocal DisableDelayedExpansion".to_string(),
        r#"set "ISOCRAFT_LOG=%SystemRoot%\Setup\ISOCraft\before_logon.log""#.to_string(),
        r#"echo [%date% %time%] Starting ISOCraft Before-Logon Post-Setup > "%ISOCRAFT_LOG%""#
            .to_string(),
    ];

    for (idx, item) in active {
        let Some(src) = item.source_path.as_deref() else {
            continue;
        };
        let payload_name = payload_name_for_item(idx, item);
        let ext = file_extension_lower(src);
        let formatted_args = format_cmd_args(&item.args)?;
        let args_suffix = if formatted_args.is_empty() {
            String::new()
        } else {
            format!(" {formatted_args}")
        };

        lines.push(format!(
            r#"echo [%date% %time%] Running {} >> "%ISOCRAFT_LOG%""#,
            escape_cmd_echo_literal(&payload_name)
        ));

        match ext.as_str() {
            "msi" => lines.push(format!(
                r#"msiexec.exe /i "%~dp0Payload\{payload_name}"{args_suffix} >> "%ISOCRAFT_LOG%" 2>&1"#
            )),
            "exe" => lines.push(format!(
                r#"start "" /wait "%~dp0Payload\{payload_name}"{args_suffix}"#
            )),
            "ps1" => lines.push(format!(
                r#"powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0Payload\{payload_name}"{args_suffix} >> "%ISOCRAFT_LOG%" 2>&1"#
            )),
            _ => lines.push(format!(
                r#"cmd.exe /d /c call "%~dp0Payload\{payload_name}"{args_suffix} >> "%ISOCRAFT_LOG%" 2>&1"#
            )),
        }
        lines.push(
            r#"echo [%date% %time%] Exit code: %errorlevel% >> "%ISOCRAFT_LOG%""#.to_string(),
        );
    }

    if plan.cleanup_temp_files {
        lines.push(r#"if exist "%~dp0Payload" rmdir /s /q "%~dp0Payload""#.to_string());
    }
    lines.push(
        r#"echo [%date% %time%] Finished ISOCraft Before-Logon Post-Setup >> "%ISOCRAFT_LOG%""#
            .to_string(),
    );
    lines.push("endlocal".to_string());

    Ok(Some(format!("{}\r\n", lines.join("\r\n"))))
}

fn is_batch_comment_or_empty(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with("::") {
        return true;
    }
    let no_at = trimmed.strip_prefix('@').unwrap_or(trimmed).trim_start();
    if no_at.len() >= 3 && no_at[..3].eq_ignore_ascii_case("rem") {
        return no_at.len() == 3 || no_at.as_bytes()[3].is_ascii_whitespace();
    }
    false
}

fn is_standalone_batch_exit(line: &str) -> bool {
    let trimmed = line.trim();
    let no_at = trimmed.strip_prefix('@').unwrap_or(trimmed).trim();
    let lower = no_at.to_ascii_lowercase();
    if lower == "exit"
        || lower
            .strip_prefix("exit")
            .is_some_and(|rest| rest.starts_with(char::is_whitespace))
    {
        return true;
    }
    if let Some(rest) = lower.strip_prefix("goto")
        && rest.starts_with(char::is_whitespace)
    {
        let target = rest.trim();
        return target == ":eof" || target == "eof";
    }
    false
}

fn extract_batch_label(line: &str) -> Option<String> {
    let trimmed = line.trim();
    let rest = trimmed.strip_prefix(':')?;
    if rest.starts_with(':') {
        return None;
    }
    let name = rest.split_whitespace().next().unwrap_or("");
    if name.is_empty() {
        None
    } else {
        Some(name.to_ascii_lowercase())
    }
}

fn line_has_goto_to_any(line: &str, labels: &[String]) -> bool {
    if labels.is_empty() || is_batch_comment_or_empty(line) {
        return false;
    }
    let words: Vec<String> = line
        .split(|c: char| c.is_whitespace() || matches!(c, '&' | '|' | '(' | ')'))
        .filter(|w| !w.is_empty())
        .map(|w| w.to_ascii_lowercase())
        .collect();
    for pair in words.windows(2) {
        let cmd = pair[0].strip_prefix('@').unwrap_or(&pair[0]);
        if cmd == "goto" {
            let target = pair[1].strip_prefix(':').unwrap_or(&pair[1]);
            if labels.iter().any(|l| l == target) {
                return true;
            }
        }
    }
    false
}

fn compute_batch_line_depths(lines: &[&str]) -> Vec<usize> {
    let mut depths = Vec::with_capacity(lines.len());
    let mut depth = 0usize;
    for &line in lines {
        depths.push(depth);
        if is_batch_comment_or_empty(line) {
            continue;
        }
        let mut in_quotes = false;
        let mut prev_caret = false;
        for ch in line.chars() {
            if prev_caret {
                prev_caret = false;
                continue;
            }
            if !in_quotes && ch == '^' {
                prev_caret = true;
                continue;
            }
            if ch == '"' {
                in_quotes = !in_quotes;
                continue;
            }
            if !in_quotes {
                if ch == '(' {
                    depth = depth.saturating_add(1);
                } else if ch == ')' {
                    depth = depth.saturating_sub(1);
                }
            }
        }
    }
    depths
}

fn walk_back_consecutive_exits(lines: &[&str], depths: &[usize], mut idx: usize) -> usize {
    while idx > 0 {
        let prev = idx - 1;
        if depths[prev] == 0 && is_standalone_batch_exit(lines[prev]) {
            idx = prev;
        } else {
            break;
        }
    }
    idx
}

pub fn build_setup_complete_content(existing: Option<&str>) -> String {
    let call_line = r#"call "%SystemRoot%\Setup\ISOCraft\before_logon.cmd""#;
    match existing {
        Some(raw) if !raw.trim().is_empty() => {
            let clean = raw
                .trim_start_matches('\u{feff}')
                .replace("\r\n", "\n")
                .replace('\r', "\n");
            if clean
                .to_ascii_lowercase()
                .contains(&BEFORE_LOGON_CALL_MARKER.to_ascii_lowercase())
            {
                let mut normalized = clean.replace('\n', "\r\n");
                if !normalized.ends_with("\r\n") {
                    normalized.push_str("\r\n");
                }
                return normalized;
            }

            let trimmed = clean.trim_end_matches('\n');
            let lines: Vec<&str> = trimmed.split('\n').collect();
            let depths = compute_batch_line_depths(&lines);

            let first_label_idx = (0..lines.len())
                .find(|&i| depths[i] == 0 && extract_batch_label(lines[i]).is_some());

            let mut insert_idx = lines.len();
            let mut found_main_exit = false;

            if let Some(label_idx) = first_label_idx {
                let tail_labels: Vec<String> = (label_idx..lines.len())
                    .filter(|&j| depths[j] == 0)
                    .filter_map(|j| extract_batch_label(lines[j]))
                    .collect();
                let main_has_goto_tail =
                    (0..label_idx).any(|i| line_has_goto_to_any(lines[i], &tail_labels));
                if !main_has_goto_tail
                    && let Some(exec_idx) = (0..label_idx)
                        .rev()
                        .find(|&i| !is_batch_comment_or_empty(lines[i]))
                    && depths[exec_idx] == 0
                    && is_standalone_batch_exit(lines[exec_idx])
                {
                    insert_idx = walk_back_consecutive_exits(&lines, &depths, exec_idx);
                    found_main_exit = true;
                }
            }

            if !found_main_exit
                && let Some(last_exec_idx) = (0..lines.len())
                    .rev()
                    .find(|&i| !is_batch_comment_or_empty(lines[i]))
                && depths[last_exec_idx] == 0
                && is_standalone_batch_exit(lines[last_exec_idx])
            {
                insert_idx = walk_back_consecutive_exits(&lines, &depths, last_exec_idx);
            }

            let mut out_lines: Vec<&str> = Vec::with_capacity(lines.len() + 1);
            out_lines.extend_from_slice(&lines[..insert_idx]);
            out_lines.push(call_line);
            out_lines.extend_from_slice(&lines[insert_idx..]);
            format!("{}\r\n", out_lines.join("\r\n"))
        }
        _ => format!("@echo off\r\nchcp 65001 >nul\r\n{call_line}\r\n"),
    }
}

pub fn generate_first_logon_cmd() -> String {
    [
        "@echo off",
        "chcp 65001 >nul",
        "title ISOCraft Post-Setup",
        r#"powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0first_logon.ps1""#,
    ]
    .join("\r\n")
        + "\r\n"
}

pub fn generate_first_logon_ps1(plan: &PostSetupBuildPlan) -> CoreResult<Option<String>> {
    let active: Vec<(usize, &PostSetupItem)> = plan
        .items
        .iter()
        .enumerate()
        .filter(|(_, i)| i.enabled && i.phase == PostSetupPhase::FirstLogon)
        .collect();
    if active.is_empty() {
        return Ok(None);
    }

    for (_, item) in &active {
        validate_args_safe(&item.args)?;
    }

    let has_winget = active
        .iter()
        .any(|(_, i)| i.kind == PostSetupItemKind::Winget);
    let has_msstore = active.iter().any(|(_, i)| {
        i.kind == PostSetupItemKind::Winget && i.winget_source == WingetSource::Msstore
    });
    let has_scripts = active
        .iter()
        .any(|(_, i)| i.kind == PostSetupItemKind::Script);

    let should_self_elevate =
        plan.first_logon_mode == FirstLogonMode::RunOnce && plan.elevate_first_logon;

    let mut lines: Vec<String> = Vec::new();
    if should_self_elevate {
        lines.push("param([switch]$IsElevatedAttempt)".to_string());
    }
    lines.extend([
        "$ErrorActionPreference = 'Continue'".to_string(),
        "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8".to_string(),
        "$OutputEncoding = [System.Text.Encoding]::UTF8".to_string(),
        "try { $Host.UI.RawUI.WindowTitle = 'ISOCraft Post-Setup' } catch {}".to_string(),
        "$isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)".to_string(),
    ]);

    if should_self_elevate {
        lines.extend([
            "$elevationNote = $null".to_string(),
            "if (-not $isAdmin -and -not $IsElevatedAttempt) {".to_string(),
            "    try {".to_string(),
            "        $elevArgs = '-NoProfile -ExecutionPolicy Bypass -File \"' + $PSCommandPath + '\" -IsElevatedAttempt'".to_string(),
            "        Start-Process -FilePath 'powershell.exe' -Verb RunAs -ArgumentList $elevArgs -ErrorAction Stop".to_string(),
            "        exit 0".to_string(),
            "    } catch {".to_string(),
            "        $elevationNote = 'Administrator elevation was declined or failed (' + $_.Exception.Message + '); continuing without elevation.'".to_string(),
            "    }".to_string(),
            "}".to_string(),
        ]);
    }

    lines.extend([
        "$script:failedCount = 0".to_string(),
        "$logDir = Join-Path $env:LOCALAPPDATA 'ISOCraft'".to_string(),
        "New-Item -ItemType Directory -Path $logDir -Force | Out-Null".to_string(),
        "$logFile = Join-Path $logDir 'post_setup_first_logon.log'".to_string(),
        "function Write-Log([string]$msg, [string]$color = 'Gray') {".to_string(),
        "    $ts = Get-Date -Format 'yyyy-MM-dd HH:mm:ss'".to_string(),
        "    Add-Content -LiteralPath $logFile -Value \"[$ts] $msg\" -Encoding UTF8".to_string(),
        "    Write-Host \"[$ts] $msg\" -ForegroundColor $color".to_string(),
        "}".to_string(),
    ]);

    if has_scripts {
        lines.extend([
            "function Invoke-LoggedScript([string]$filePath, [string]$argLine) {".to_string(),
            "    $tmpOut = [System.IO.Path]::GetTempFileName()".to_string(),
            "    $tmpErr = [System.IO.Path]::GetTempFileName()".to_string(),
            "    try {".to_string(),
            "        $proc = Start-Process -FilePath $filePath -ArgumentList $argLine -Wait -NoNewWindow -PassThru -RedirectStandardOutput $tmpOut -RedirectStandardError $tmpErr"
                .to_string(),
            "        foreach ($f in @($tmpOut, $tmpErr)) {".to_string(),
            "            if (Test-Path -LiteralPath $f) {".to_string(),
            "                $text = [System.IO.File]::ReadAllText($f, [System.Text.Encoding]::UTF8)"
                .to_string(),
            "                if ($text.Trim() -ne '') {".to_string(),
            "                    Add-Content -LiteralPath $logFile -Value $text.TrimEnd(\"`r\", \"`n\") -Encoding UTF8"
                .to_string(),
            "                }".to_string(),
            "            }".to_string(),
            "        }".to_string(),
            "        if ($null -ne $proc) {".to_string(),
            "            if ($proc.ExitCode -eq 0) { Write-Log 'Exit code: 0' 'Green' } else { $script:failedCount++; Write-Log ('Exit code: ' + $proc.ExitCode) 'Yellow' }"
                .to_string(),
            "        }".to_string(),
            "    } finally {".to_string(),
            "        Remove-Item -LiteralPath $tmpOut, $tmpErr -Force -ErrorAction SilentlyContinue"
                .to_string(),
            "    }".to_string(),
            "}".to_string(),
        ]);
    }

    if has_winget {
        lines.extend([
            "function Resolve-WingetPath {".to_string(),
            "    $cmd = Get-Command winget -ErrorAction SilentlyContinue".to_string(),
            "    if ($null -ne $cmd -and $cmd.Source) { return $cmd.Source }".to_string(),
            "    $localAlias = Join-Path $env:LOCALAPPDATA 'Microsoft\\WindowsApps\\winget.exe'"
                .to_string(),
            "    if (Test-Path -LiteralPath $localAlias) { return $localAlias }".to_string(),
            "    return $null".to_string(),
            "}".to_string(),
        ]);
    }

    lines.extend([
        "Write-Host '============================================================' -ForegroundColor Cyan"
            .to_string(),
        "Write-Host '  ISOCraft Post-Setup (First Logon)' -ForegroundColor Cyan".to_string(),
        "Write-Host '  Installing queued apps and scripts. Please do not close.' -ForegroundColor Gray"
            .to_string(),
        "Write-Host ('  Log: ' + $logFile) -ForegroundColor DarkGray".to_string(),
        "Write-Host '============================================================' -ForegroundColor Cyan"
            .to_string(),
        "Write-Log ('Starting ISOCraft First-Logon Post-Setup (Elevated: ' + $isAdmin + ')') 'Cyan'"
            .to_string(),
    ]);
    if should_self_elevate {
        lines.push(
            "if ($null -ne $elevationNote) { Write-Log $elevationNote 'Yellow' }".to_string(),
        );
    }

    if has_msstore {
        lines.push("$msstoreNetAvailable = $true".to_string());
        if plan.wait_for_network {
            lines.extend([
                "$msstoreNetLogged = $false".to_string(),
                "$msstoreNetAvailable = $false".to_string(),
                "for ($i = 0; $i -lt 12; $i++) {".to_string(),
                "    if ([System.Net.NetworkInformation.NetworkInterface]::GetIsNetworkAvailable()) { $msstoreNetAvailable = $true; break }".to_string(),
                "    if (-not $msstoreNetLogged) { Write-Log 'Waiting for network before AppInstaller update...' 'DarkGray'; $msstoreNetLogged = $true }".to_string(),
                "    Start-Sleep -Seconds 5".to_string(),
                "}".to_string(),
            ]);
        }
        lines.extend([
            "if ($msstoreNetAvailable) {".to_string(),
            "    Write-Log 'Updating Microsoft.DesktopAppInstaller (App Installer) for msstore support...' 'Cyan'"
                .to_string(),
            "    $wingetTmp = Join-Path $env:TEMP 'ISOCraft_AppInstaller'".to_string(),
            "    try {".to_string(),
            "        New-Item -ItemType Directory -Path $wingetTmp -Force | Out-Null".to_string(),
            "        $curlExe = Join-Path $env:SystemRoot 'System32\\curl.exe'".to_string(),
            "        $tarExe = Join-Path $env:SystemRoot 'System32\\tar.exe'".to_string(),
            "        $bundlePath = Join-Path $wingetTmp 'Microsoft.DesktopAppInstaller.msixbundle'"
                .to_string(),
            "        $depsZip = Join-Path $wingetTmp 'DesktopAppInstaller_Dependencies.zip'"
                .to_string(),
            "        $depsDir = Join-Path $wingetTmp 'deps'".to_string(),
            "        & $curlExe -sSL --fail --proto =https --proto-redir =https --connect-timeout 15 --max-time 180 -o $bundlePath 'https://aka.ms/getwinget'"
                .to_string(),
            "        $bundleExit = $LASTEXITCODE".to_string(),
            "        if ($bundleExit -eq 0 -and (Test-Path -LiteralPath $bundlePath) -and (Get-Item -LiteralPath $bundlePath).Length -gt 0) {"
                .to_string(),
            "            $depPaths = @()".to_string(),
            "            & $curlExe -sSL --fail --proto =https --proto-redir =https --connect-timeout 15 --max-time 180 -o $depsZip 'https://aka.ms/getwingetdependencies'"
                .to_string(),
            "            if ($LASTEXITCODE -eq 0 -and (Test-Path -LiteralPath $depsZip) -and (Get-Item -LiteralPath $depsZip).Length -gt 0) {"
                .to_string(),
            "                New-Item -ItemType Directory -Path $depsDir -Force | Out-Null"
                .to_string(),
            "                & $tarExe -xf $depsZip -C $depsDir".to_string(),
            "                if ($LASTEXITCODE -eq 0) {".to_string(),
            "                    $x64Dir = Join-Path $depsDir 'x64'".to_string(),
            "                    $searchDir = if (Test-Path -LiteralPath $x64Dir) { $x64Dir } else { $depsDir }"
                .to_string(),
            "                    $depPaths = @(Get-ChildItem -LiteralPath $searchDir -File -ErrorAction SilentlyContinue | Where-Object { $_.Extension -in @('.appx', '.msix') } | Select-Object -ExpandProperty FullName)"
                .to_string(),
            "                } else {".to_string(),
            "                    Write-Log ('AppInstaller dependencies extraction failed (tar exit ' + $LASTEXITCODE + '); continuing without dependencies.') 'Yellow'"
                .to_string(),
            "                }".to_string(),
            "            }".to_string(),
            "            if ($depPaths.Count -gt 0) {".to_string(),
            "                Add-AppxPackage -Path $bundlePath -DependencyPath $depPaths -ErrorAction Stop"
                .to_string(),
            "            } else {".to_string(),
            "                Add-AppxPackage -Path $bundlePath -ErrorAction Stop".to_string(),
            "            }".to_string(),
            "            Start-Sleep -Seconds 2".to_string(),
            "            $wgExeVer = Resolve-WingetPath".to_string(),
            "            if (-not $wgExeVer) { $wgExeVer = 'winget' }".to_string(),
            "            $wgVer = (& $wgExeVer --version 2>&1 | Select-Object -First 1)".to_string(),
            "            Write-Log ('AppInstaller updated: ' + $wgVer) 'Green'".to_string(),
            "        } else {".to_string(),
            "            Write-Log ('Skipping AppInstaller update: download failed (exit ' + $bundleExit + ')') 'Yellow'"
                .to_string(),
            "        }".to_string(),
            "    } catch {".to_string(),
            "        Write-Log ('AppInstaller update note: ' + $_.Exception.Message) 'Yellow'"
                .to_string(),
            "    } finally {".to_string(),
            "        if (Test-Path -LiteralPath $wingetTmp) {".to_string(),
            "            Remove-Item -LiteralPath $wingetTmp -Recurse -Force -ErrorAction SilentlyContinue"
                .to_string(),
            "        }".to_string(),
            "    }".to_string(),
            "} else {".to_string(),
            "    Write-Log 'Skipping AppInstaller update: network not available.' 'Yellow'".to_string(),
            "}".to_string(),
        ]);
    }

    if has_winget {
        lines.extend([
            "$wingetExe = Resolve-WingetPath".to_string(),
            "if (-not $wingetExe) {".to_string(),
            "    try { Add-AppxPackage -RegisterByFamilyName -MainPackage 'Microsoft.DesktopAppInstaller_8wekyb3d8bbwe' -ErrorAction SilentlyContinue } catch {}"
                .to_string(),
            "    $wingetExe = Resolve-WingetPath".to_string(),
            "}".to_string(),
        ]);

        if plan.wait_for_network {
            let indent = if has_msstore { "    " } else { "" };
            if has_msstore {
                lines.push("if ($msstoreNetAvailable) {".to_string());
            }
            lines.extend([
                format!("{indent}$waitLogged = $false"),
                format!("{indent}$netReady = $false"),
                format!("{indent}for ($i = 0; $i -lt 24; $i++) {{"),
                format!(
                    "{indent}    $netOk = [System.Net.NetworkInformation.NetworkInterface]::GetIsNetworkAvailable()"
                ),
                format!("{indent}    $wingetExe = Resolve-WingetPath"),
                format!("{indent}    $wingetOk = [bool]$wingetExe"),
                format!("{indent}    if ($netOk -and $wingetOk) {{ $netReady = $true; break }}"),
                format!(
                    "{indent}    if (-not $waitLogged) {{ Write-Log 'Waiting for network and winget...' 'DarkGray'; $waitLogged = $true }}"
                ),
                format!("{indent}    Start-Sleep -Seconds 5"),
                format!("{indent}}}"),
                format!(
                    "{indent}if ($netReady) {{ Write-Log 'Network and winget ready.' 'Green' }} else {{ Write-Log 'Timed out waiting for network/winget; continuing anyway.' 'Yellow' }}"
                ),
            ]);
            if has_msstore {
                lines.push("}".to_string());
            }
        }

        lines.push("if (-not $wingetExe) { $wingetExe = 'winget' }".to_string());
    }

    let total_steps = active.len();
    for (step_idx, (idx, item)) in active.into_iter().enumerate() {
        let step_num = step_idx + 1;
        match item.kind {
            PostSetupItemKind::Winget => {
                let id = item.winget_id.as_deref().unwrap_or("").trim();
                let source_flag = match item.winget_source {
                    WingetSource::Winget => " --source winget".to_string(),
                    WingetSource::Msstore => " --source msstore".to_string(),
                };
                let scope_flag = match item.winget_scope {
                    WingetScope::Default => String::new(),
                    WingetScope::Machine => " --scope machine".to_string(),
                    WingetScope::User => " --scope user".to_string(),
                };
                let extra_tokens = tokenize_win32_args(&item.args)?;
                let cmd_desc = ps_single_quote(&format_winget_command(item));
                lines.extend([
                    format!(
                        "Write-Log ('[{step_num}/{total_steps}] Running: ' + {cmd_desc}) 'Cyan'"
                    ),
                    "try {".to_string(),
                ]);
                if extra_tokens.is_empty() {
                    lines.push(format!(
                        "    $wingetOut = & $wingetExe install --id {} --exact --silent --accept-package-agreements --accept-source-agreements{source_flag}{scope_flag} 2>&1",
                        ps_single_quote(id)
                    ));
                } else {
                    let quoted_tokens = extra_tokens
                        .iter()
                        .map(|t| ps_single_quote(t))
                        .collect::<Vec<_>>()
                        .join(", ");
                    lines.push(format!("    $extraArgs = @({quoted_tokens})"));
                    lines.push(format!(
                        "    $wingetOut = & $wingetExe install --id {} --exact --silent --accept-package-agreements --accept-source-agreements{source_flag}{scope_flag} @extraArgs 2>&1",
                        ps_single_quote(id)
                    ));
                }
                lines.extend([
                    "    $wingetExit = $LASTEXITCODE".to_string(),
                    "    $wingetOut | ForEach-Object { $_.ToString() } | Where-Object { $_.Trim() -ne '' -and $_ -notmatch '^\\s*[-\\\\|/]\\s*$' -and $_ -notmatch '[\\u2580-\\u259F]{3,}' } | Add-Content -LiteralPath $logFile -Encoding UTF8".to_string(),
                    "    if ($wingetExit -eq 0) { Write-Log 'Winget exit code: 0' 'Green' } elseif ($wingetExit -eq -1978335146) { $script:failedCount++; Write-Log 'Winget exit code: -1978335146 (0x8A150056: package prohibits elevated/admin installation; use --scope machine or disable First Logon UAC elevation)' 'Yellow' } else { $script:failedCount++; Write-Log ('Winget exit code: ' + $wingetExit) 'Yellow' }".to_string(),
                    "} catch {".to_string(),
                    "    $script:failedCount++".to_string(),
                    "    Write-Log ('Winget error: ' + $_.Exception.Message) 'Red'".to_string(),
                    "}".to_string(),
                ]);
            }
            PostSetupItemKind::Installer | PostSetupItemKind::Script => {
                let Some(src) = item.source_path.as_deref() else {
                    continue;
                };
                let payload_name = payload_name_for_item(idx, item);
                let ext = file_extension_lower(src);
                let args = item.args.trim();
                let q_name = ps_single_quote(&payload_name);
                let q_args = ps_single_quote(args);

                lines.extend([
                    format!("$itemPath = Join-Path (Join-Path $PSScriptRoot 'Payload') {q_name}"),
                    format!(
                        "Write-Log ('[{step_num}/{total_steps}] Executing ' + {q_name}) 'Cyan'"
                    ),
                    "try {".to_string(),
                ]);

                match ext.as_str() {
                    "msi" => {
                        if args.is_empty() {
                            lines.push(
                                "    $proc = Start-Process -FilePath 'msiexec.exe' -ArgumentList ('/i \"' + $itemPath + '\"') -Wait -NoNewWindow -PassThru"
                                    .to_string(),
                            );
                        } else {
                            lines.push(format!(
                                "    $proc = Start-Process -FilePath 'msiexec.exe' -ArgumentList ('/i \"' + $itemPath + '\" ' + {q_args}) -Wait -NoNewWindow -PassThru"
                            ));
                        }
                        lines.push(
                            "    if ($null -ne $proc) { if ($proc.ExitCode -eq 0 -or $proc.ExitCode -eq 3010) { Write-Log ('Exit code: ' + $proc.ExitCode) 'Green' } else { $script:failedCount++; Write-Log ('Exit code: ' + $proc.ExitCode) 'Yellow' } }"
                                .to_string(),
                        );
                    }
                    "exe" => {
                        if args.is_empty() {
                            lines.push(
                                "    $proc = Start-Process -FilePath $itemPath -Wait -PassThru"
                                    .to_string(),
                            );
                        } else {
                            lines.push(format!(
                                "    $proc = Start-Process -FilePath $itemPath -ArgumentList {q_args} -Wait -PassThru"
                            ));
                        }
                        lines.push(
                            "    if ($null -ne $proc) { if ($proc.ExitCode -eq 0 -or $proc.ExitCode -eq 3010) { Write-Log ('Exit code: ' + $proc.ExitCode) 'Green' } else { $script:failedCount++; Write-Log ('Exit code: ' + $proc.ExitCode) 'Yellow' } }"
                                .to_string(),
                        );
                    }
                    "ps1" => {
                        if args.is_empty() {
                            lines.push(
                                "    Invoke-LoggedScript 'powershell.exe' ('-NoProfile -ExecutionPolicy Bypass -File \"' + $itemPath + '\"')"
                                    .to_string(),
                            );
                        } else {
                            lines.push(format!(
                                "    Invoke-LoggedScript 'powershell.exe' ('-NoProfile -ExecutionPolicy Bypass -File \"' + $itemPath + '\" ' + {q_args})"
                            ));
                        }
                    }
                    _ => {
                        let formatted_args = format_cmd_args(&item.args)?;
                        if formatted_args.is_empty() {
                            lines.push(
                                "    Invoke-LoggedScript 'cmd.exe' ('/d /c call \"' + $itemPath + '\"')"
                                    .to_string(),
                            );
                        } else {
                            lines.push(format!(
                                "    Invoke-LoggedScript 'cmd.exe' ('/d /c call \"' + $itemPath + '\" ' + {})",
                                ps_single_quote(&formatted_args)
                            ));
                        }
                    }
                }

                lines.extend([
                    "} catch {".to_string(),
                    "    $script:failedCount++".to_string(),
                    "    Write-Log ('Execution error: ' + $_.Exception.Message) 'Red'".to_string(),
                    "}".to_string(),
                ]);
            }
        }
    }

    if plan.cleanup_temp_files {
        lines.extend([
            "$payloadDir = Join-Path $PSScriptRoot 'Payload'".to_string(),
            "if (Test-Path -LiteralPath $payloadDir) {".to_string(),
            "    Remove-Item -LiteralPath $payloadDir -Recurse -Force -ErrorAction SilentlyContinue"
                .to_string(),
            "}".to_string(),
        ]);
    }

    lines.extend([
        "Write-Log 'Finished ISOCraft First-Logon Post-Setup' 'Cyan'".to_string(),
        "Write-Host ''".to_string(),
        "if ($script:failedCount -eq 0) { Write-Host 'All tasks finished successfully.' -ForegroundColor Green } else { Write-Host ('Finished with ' + $script:failedCount + ' warning(s)/error(s).') -ForegroundColor Yellow }".to_string(),
        "Write-Host ('Log file: ' + $logFile) -ForegroundColor Cyan".to_string(),
        "try {".to_string(),
        "    if ([Environment]::UserInteractive -and -not [Console]::IsInputRedirected) {".to_string(),
        "        $waitSec = if ($script:failedCount -gt 0) { 15 } else { 8 }".to_string(),
        "        Write-Host ('Press [L] to open log folder, or any other key to close (auto-closing in ' + $waitSec + 's)...') -ForegroundColor Gray".to_string(),
        "        $deadline = (Get-Date).AddSeconds($waitSec)".to_string(),
        "        while ((Get-Date) -lt $deadline) {".to_string(),
        "            if ([Console]::KeyAvailable) {".to_string(),
        "                $key = [Console]::ReadKey($true)".to_string(),
        "                if ($key.Key -eq [ConsoleKey]::L) {".to_string(),
        "                    Start-Process -FilePath 'explorer.exe' -ArgumentList ('/select,\"' + $logFile + '\"')".to_string(),
        "                }".to_string(),
        "                break".to_string(),
        "            }".to_string(),
        "            Start-Sleep -Milliseconds 200".to_string(),
        "        }".to_string(),
        "    }".to_string(),
        "} catch {}".to_string(),
    ]);

    // Windows PowerShell 5.1 requires UTF-8 BOM + CRLF for non-ASCII characters
    Ok(Some(format!("\u{feff}{}\r\n", lines.join("\r\n"))))
}

fn inspect_first_logon_commands(fragment: &str) -> (u32, bool) {
    let mut reader = Reader::from_str(fragment);
    let mut in_order = false;
    let mut in_command_line = false;
    let mut order_buf = String::new();
    let mut cmd_buf = String::new();
    let mut max_order = 0u32;
    let mut already_present = false;
    let marker_lower = FIRST_LOGON_CMD_MARKER.to_ascii_lowercase();

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let name = e.name().as_ref().to_string();
                let local = name.rsplit(':').next().unwrap_or(&name);
                if local.eq_ignore_ascii_case("Order") {
                    in_order = true;
                    order_buf.clear();
                } else if local.eq_ignore_ascii_case("CommandLine") {
                    in_command_line = true;
                    cmd_buf.clear();
                }
            }
            Ok(Event::Text(t)) => {
                if in_order {
                    order_buf.push_str(t.as_ref());
                } else if in_command_line {
                    cmd_buf.push_str(t.as_ref());
                }
            }
            Ok(Event::CData(c)) => {
                if in_order {
                    order_buf.push_str(c.as_ref());
                } else if in_command_line {
                    cmd_buf.push_str(c.as_ref());
                }
            }
            Ok(Event::GeneralRef(g)) if in_order || in_command_line => {
                let resolved: Option<String> = match g.as_ref() {
                    "amp" => Some("&".to_string()),
                    "lt" => Some("<".to_string()),
                    "gt" => Some(">".to_string()),
                    "quot" => Some("\"".to_string()),
                    "apos" => Some("'".to_string()),
                    _ => g.resolve_char_ref().ok().flatten().map(|ch| ch.to_string()),
                };
                if let Some(s) = resolved {
                    if in_order {
                        order_buf.push_str(&s);
                    } else if in_command_line {
                        cmd_buf.push_str(&s);
                    }
                }
            }
            Ok(Event::End(e)) => {
                let name = e.name().as_ref().to_string();
                let local = name.rsplit(':').next().unwrap_or(&name);
                if local.eq_ignore_ascii_case("Order") && in_order {
                    if let Ok(val) = order_buf.trim().parse::<u32>() {
                        max_order = max_order.max(val);
                    }
                    in_order = false;
                    order_buf.clear();
                } else if local.eq_ignore_ascii_case("CommandLine") && in_command_line {
                    let normalized = cmd_buf.replace('/', "\\").to_ascii_lowercase();
                    if normalized.contains(&marker_lower) {
                        already_present = true;
                    }
                    in_command_line = false;
                    cmd_buf.clear();
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }

    (max_order, already_present)
}

fn normalize_xml_declaration_encoding_to_utf8(xml: &str) -> String {
    let mut reader = Reader::from_str(xml);
    loop {
        let pos_before = reader.buffer_position() as usize;
        match reader.read_event() {
            Ok(Event::Decl(_)) => {
                let pos_after = reader.buffer_position() as usize;
                let decl = &xml[pos_before..pos_after];
                let bytes = decl.as_bytes();
                let mut i = 0usize;
                while i + 8 < bytes.len() {
                    if i > 0
                        && bytes[i - 1].is_ascii_whitespace()
                        && bytes[i..i + 8].eq_ignore_ascii_case(b"encoding")
                    {
                        let mut j = i + 8;
                        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                            j += 1;
                        }
                        if j < bytes.len() && bytes[j] == b'=' {
                            j += 1;
                            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                                j += 1;
                            }
                            if j < bytes.len() && (bytes[j] == b'"' || bytes[j] == b'\'') {
                                let quote = bytes[j];
                                let val_start = j + 1;
                                if let Some(rel_end) =
                                    bytes[val_start..].iter().position(|&b| b == quote)
                                {
                                    let val_end = val_start + rel_end;
                                    if !decl[val_start..val_end].eq_ignore_ascii_case("utf-8") {
                                        let mut out = String::with_capacity(xml.len() + 8);
                                        out.push_str(&xml[..pos_before + val_start]);
                                        out.push_str("utf-8");
                                        out.push_str(&xml[pos_before + val_end..]);
                                        return out;
                                    }
                                    return xml.to_string();
                                }
                            }
                        }
                    }
                    i += 1;
                }
                break;
            }
            Ok(Event::Start(_)) | Ok(Event::Empty(_)) | Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    xml.to_string()
}

fn ensure_wcm_namespace(xml: &str) -> String {
    let mut reader = Reader::from_str(xml);
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let name = e.name().as_ref().to_string();
                let local = name.rsplit(':').next().unwrap_or(&name);
                if local.eq_ignore_ascii_case("unattend") {
                    let has_wcm = e
                        .attributes()
                        .flatten()
                        .any(|a| a.key.as_ref() == "xmlns:wcm");
                    if has_wcm {
                        return xml.to_string();
                    }
                    let pos_after = reader.buffer_position() as usize;
                    if xml.as_bytes().get(pos_after.saturating_sub(1)) == Some(&b'>') {
                        let insert_at = pos_after - 1;
                        let mut out = String::with_capacity(xml.len() + 64);
                        out.push_str(&xml[..insert_at]);
                        out.push_str(
                            r#" xmlns:wcm="http://schemas.microsoft.com/WMIConfig/2002/State""#,
                        );
                        out.push_str(&xml[insert_at..]);
                        return out;
                    }
                }
                break;
            }
            Ok(Event::Empty(e)) => {
                let name = e.name().as_ref().to_string();
                let local = name.rsplit(':').next().unwrap_or(&name);
                if local.eq_ignore_ascii_case("unattend") {
                    let has_wcm = e
                        .attributes()
                        .flatten()
                        .any(|a| a.key.as_ref() == "xmlns:wcm");
                    if has_wcm {
                        return xml.to_string();
                    }
                    let pos_after = reader.buffer_position() as usize;
                    if xml.as_bytes().get(pos_after.saturating_sub(2)..pos_after) == Some(b"/>") {
                        let insert_at = pos_after - 2;
                        let mut out = String::with_capacity(xml.len() + 64);
                        out.push_str(&xml[..insert_at]);
                        out.push_str(
                            r#" xmlns:wcm="http://schemas.microsoft.com/WMIConfig/2002/State""#,
                        );
                        out.push_str(&xml[insert_at..]);
                        return out;
                    }
                }
                break;
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    xml.to_string()
}

fn is_amd64_shell_setup_component(e: &quick_xml::events::BytesStart<'_>) -> bool {
    let mut is_name_ok = false;
    let mut is_arch_ok = false;
    for attr in e.attributes().flatten() {
        if attr.key.as_ref().eq_ignore_ascii_case("name")
            && attr
                .value
                .trim()
                .eq_ignore_ascii_case("Microsoft-Windows-Shell-Setup")
        {
            is_name_ok = true;
        } else if attr
            .key
            .as_ref()
            .eq_ignore_ascii_case("processorArchitecture")
            && attr.value.trim().eq_ignore_ascii_case("amd64")
        {
            is_arch_ok = true;
        }
    }
    is_name_ok && is_arch_ok
}

pub fn merge_first_logon_into_autounattend(existing_xml: Option<&[u8]>) -> CoreResult<Vec<u8>> {
    let Some(raw_bytes) = existing_xml else {
        let generated = format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\r\n\
<unattend xmlns=\"urn:schemas-microsoft-com:unattend\" xmlns:wcm=\"http://schemas.microsoft.com/WMIConfig/2002/State\">\r\n\
  <settings pass=\"oobeSystem\">\r\n\
    <component name=\"Microsoft-Windows-Shell-Setup\" processorArchitecture=\"amd64\" publicKeyToken=\"31bf3856ad364e35\" language=\"neutral\" versionScope=\"nonSxS\">\r\n\
      <FirstLogonCommands>\r\n\
        <SynchronousCommand wcm:action=\"add\">\r\n\
          <Order>1</Order>\r\n\
          <CommandLine>{RUNONCE_COMMAND}</CommandLine>\r\n\
          <Description>ISOCraft Post-Setup (First Logon)</Description>\r\n\
        </SynchronousCommand>\r\n\
      </FirstLogonCommands>\r\n\
    </component>\r\n\
  </settings>\r\n\
</unattend>\r\n"
        );
        return Ok(generated.into_bytes());
    };

    let validation = validate_autounattend_bytes(raw_bytes);
    if !validation.valid {
        let inner = validation
            .error
            .unwrap_or_else(|| ApiError::unknown("unknown XML error"));
        return Err(ApiError::new(
            ErrorCode::InvalidAutounattend,
            format!("Invalid autounattend.xml: {}", inner.raw),
        )
        .with_nested("details", inner));
    }

    let decoded = decode_text_bytes(raw_bytes);
    let normalized_decl = normalize_xml_declaration_encoding_to_utf8(&decoded);
    let content = ensure_wcm_namespace(&normalized_decl);

    #[derive(Clone)]
    struct TagSpan {
        raw_name: String,
        start_open: usize,
        end_open: usize,
        start_close: usize,
        end_close: usize,
        is_empty: bool,
    }

    struct StackEntry {
        raw_name: String,
        local_lower: String,
        start_open: usize,
        end_open: usize,
        is_oobe_settings: bool,
        is_shell_setup: bool,
    }

    fn expand_empty_tag(content: &str, span: &TagSpan, inner: &str) -> CoreResult<String> {
        let raw_open = &content[span.start_open..span.end_open];
        let without_close = raw_open
            .strip_suffix("/>")
            .ok_or_else(|| {
                ApiError::unknown(format!(
                    "Expected self-closing XML tag for <{}>.",
                    span.raw_name
                ))
            })?
            .trim_end_matches(|c: char| c.is_ascii_whitespace());
        Ok(format!(
            "{}{without_close}>{inner}</{}>{}",
            &content[..span.start_open],
            span.raw_name,
            &content[span.end_close..]
        ))
    }

    let mut stack: Vec<StackEntry> = Vec::new();
    let mut unattend_prefix: Option<String> = None;
    let mut unattend_span: Option<TagSpan> = None;
    let mut oobe_span: Option<TagSpan> = None;
    let mut shell_setup_span: Option<TagSpan> = None;
    let mut first_logon_span: Option<TagSpan> = None;

    let mut reader = Reader::from_str(&content);
    loop {
        let pos_before = reader.buffer_position() as usize;
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let pos_after = reader.buffer_position() as usize;
                let raw_name = e.name().as_ref().to_string();
                let local_lower = raw_name
                    .rsplit(':')
                    .next()
                    .unwrap_or(&raw_name)
                    .to_ascii_lowercase();

                if local_lower == "unattend" && unattend_prefix.is_none() {
                    unattend_prefix = Some(
                        raw_name
                            .split_once(':')
                            .map(|(p, _)| format!("{p}:"))
                            .unwrap_or_default(),
                    );
                }

                let mut is_oobe_settings = false;
                let mut is_shell_setup = false;
                if local_lower == "settings" {
                    for attr in e.attributes().flatten() {
                        if attr.key.as_ref().eq_ignore_ascii_case("pass")
                            && attr.value.trim().eq_ignore_ascii_case("oobeSystem")
                        {
                            is_oobe_settings = true;
                        }
                    }
                } else if local_lower == "component"
                    && stack.last().map(|s| s.is_oobe_settings).unwrap_or(false)
                    && is_amd64_shell_setup_component(&e)
                {
                    is_shell_setup = true;
                }

                stack.push(StackEntry {
                    raw_name,
                    local_lower,
                    start_open: pos_before,
                    end_open: pos_after,
                    is_oobe_settings,
                    is_shell_setup,
                });
            }
            Ok(Event::Empty(e)) => {
                let pos_after = reader.buffer_position() as usize;
                let raw_name = e.name().as_ref().to_string();
                let local_lower = raw_name
                    .rsplit(':')
                    .next()
                    .unwrap_or(&raw_name)
                    .to_ascii_lowercase();

                if local_lower == "unattend" && unattend_prefix.is_none() {
                    unattend_prefix = Some(
                        raw_name
                            .split_once(':')
                            .map(|(p, _)| format!("{p}:"))
                            .unwrap_or_default(),
                    );
                }

                let span = TagSpan {
                    raw_name,
                    start_open: pos_before,
                    end_open: pos_after,
                    start_close: pos_before,
                    end_close: pos_after,
                    is_empty: true,
                };
                if local_lower == "unattend" && unattend_span.is_none() {
                    unattend_span = Some(span);
                } else if local_lower == "settings"
                    && oobe_span.is_none()
                    && e.attributes().flatten().any(|a| {
                        a.key.as_ref().eq_ignore_ascii_case("pass")
                            && a.value.trim().eq_ignore_ascii_case("oobeSystem")
                    })
                {
                    oobe_span = Some(span);
                } else if local_lower == "component"
                    && shell_setup_span.is_none()
                    && stack.last().map(|s| s.is_oobe_settings).unwrap_or(false)
                    && is_amd64_shell_setup_component(&e)
                {
                    shell_setup_span = Some(span);
                } else if local_lower == "firstlogoncommands"
                    && first_logon_span.is_none()
                    && stack.last().map(|s| s.is_shell_setup).unwrap_or(false)
                {
                    first_logon_span = Some(span);
                }
            }
            Ok(Event::End(_)) => {
                let pos_after = reader.buffer_position() as usize;
                if let Some(entry) = stack.pop() {
                    let span = TagSpan {
                        raw_name: entry.raw_name,
                        start_open: entry.start_open,
                        end_open: entry.end_open,
                        start_close: pos_before,
                        end_close: pos_after,
                        is_empty: false,
                    };
                    if entry.local_lower == "unattend" && unattend_span.is_none() {
                        unattend_span = Some(span);
                    } else if entry.is_oobe_settings && oobe_span.is_none() {
                        oobe_span = Some(span);
                    } else if entry.is_shell_setup && shell_setup_span.is_none() {
                        shell_setup_span = Some(span);
                    } else if entry.local_lower == "firstlogoncommands"
                        && first_logon_span.is_none()
                        && stack.last().map(|s| s.is_shell_setup).unwrap_or(false)
                    {
                        first_logon_span = Some(span);
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(ApiError::unknown(format!("Invalid autounattend.xml: {e}"))),
            _ => {}
        }
    }

    let p = unattend_prefix.unwrap_or_default();
    let make_sync_cmd = |order: u32| -> String {
        format!(
            "        <{p}SynchronousCommand wcm:action=\"add\">\r\n\
          <{p}Order>{order}</{p}Order>\r\n\
          <{p}CommandLine>{RUNONCE_COMMAND}</{p}CommandLine>\r\n\
          <{p}Description>ISOCraft Post-Setup (First Logon)</{p}Description>\r\n\
        </{p}SynchronousCommand>"
        )
    };

    let merged = if let Some(span) = first_logon_span {
        if span.is_empty {
            let inner = format!("\r\n{}\r\n      ", make_sync_cmd(1));
            expand_empty_tag(&content, &span, &inner)?
        } else {
            let existing_inner = &content[span.end_open..span.start_close];
            let (max_order, already_present) = inspect_first_logon_commands(existing_inner);
            if already_present {
                content.clone()
            } else {
                let next_order = max_order.saturating_add(1);
                let insert_block = format!("\r\n{}\r\n      ", make_sync_cmd(next_order));
                format!(
                    "{}{insert_block}{}",
                    &content[..span.start_close],
                    &content[span.start_close..]
                )
            }
        }
    } else if let Some(span) = shell_setup_span {
        let block = format!(
            "\r\n      <{p}FirstLogonCommands>\r\n{}\r\n      </{p}FirstLogonCommands>\r\n    ",
            make_sync_cmd(1)
        );
        if span.is_empty {
            expand_empty_tag(&content, &span, &block)?
        } else {
            format!(
                "{}{block}{}",
                &content[..span.start_close],
                &content[span.start_close..]
            )
        }
    } else if let Some(span) = oobe_span {
        let block = format!(
            "\r\n    <{p}component name=\"Microsoft-Windows-Shell-Setup\" processorArchitecture=\"amd64\" publicKeyToken=\"31bf3856ad364e35\" language=\"neutral\" versionScope=\"nonSxS\">\r\n\
      <{p}FirstLogonCommands>\r\n{}\r\n      </{p}FirstLogonCommands>\r\n\
    </{p}component>\r\n  ",
            make_sync_cmd(1)
        );
        if span.is_empty {
            expand_empty_tag(&content, &span, &block)?
        } else {
            format!(
                "{}{block}{}",
                &content[..span.start_close],
                &content[span.start_close..]
            )
        }
    } else if let Some(span) = unattend_span {
        let block = format!(
            "\r\n  <{p}settings pass=\"oobeSystem\">\r\n\
    <{p}component name=\"Microsoft-Windows-Shell-Setup\" processorArchitecture=\"amd64\" publicKeyToken=\"31bf3856ad364e35\" language=\"neutral\" versionScope=\"nonSxS\">\r\n\
      <{p}FirstLogonCommands>\r\n{}\r\n      </{p}FirstLogonCommands>\r\n\
    </{p}component>\r\n\
  </{p}settings>\r\n",
            make_sync_cmd(1)
        );
        if span.is_empty {
            expand_empty_tag(&content, &span, &block)?
        } else {
            format!(
                "{}{block}{}",
                &content[..span.start_close],
                &content[span.start_close..]
            )
        }
    } else {
        return Err(ApiError::unknown("Expected root XML element <unattend>."));
    };

    let merged_bytes = merged.into_bytes();
    let recheck = validate_autounattend_bytes(&merged_bytes);
    if !recheck.valid {
        let inner = recheck
            .error
            .unwrap_or_else(|| ApiError::unknown("unknown XML error"));
        return Err(ApiError::unknown(format!(
            "Generated autounattend.xml failed validation: {}",
            inner.raw
        )));
    }
    Ok(merged_bytes)
}

pub fn preview_post_setup_scripts(
    plan: &PostSetupBuildPlan,
    autounattend_path: Option<&Path>,
    target: &str,
) -> CoreResult<PostSetupPreview> {
    let before_logon_cmd = generate_before_logon_cmd(plan)?;
    let setup_complete_snippet = before_logon_cmd
        .as_ref()
        .map(|_| build_setup_complete_content(None));

    let first_logon_ps1 = generate_first_logon_ps1(plan)?;
    let first_logon_cmd = first_logon_ps1.as_ref().map(|_| generate_first_logon_cmd());

    let has_first = first_logon_ps1.is_some();
    let run_once_reg_entry = if has_first && plan.first_logon_mode == FirstLogonMode::RunOnce {
        Some(format!(
            "[HKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\RunOnce] (Users\\Default\\NTUSER.DAT)\r\n\"{RUNONCE_VALUE_NAME}\"=\"{}\"",
            RUNONCE_COMMAND.replace('\\', "\\\\").replace('"', "\\\"")
        ))
    } else {
        None
    };

    let autounattend_snippet =
        if has_first && plan.first_logon_mode == FirstLogonMode::Autounattend && target == "iso" {
            let existing = if let Some(xml_p) = autounattend_path {
                let (v, b) = validate_autounattend_with_bytes(xml_p);
                if !v.valid {
                    let inner = v
                        .error
                        .unwrap_or_else(|| ApiError::unknown("unknown XML error"));
                    return Err(ApiError::new(
                        ErrorCode::InvalidAutounattend,
                        format!("Invalid autounattend.xml: {}", inner.raw),
                    )
                    .with_nested("details", inner));
                }
                b
            } else {
                None
            };
            let merged = merge_first_logon_into_autounattend(existing.as_deref())?;
            Some(String::from_utf8_lossy(&merged).to_string())
        } else {
            None
        };

    Ok(PostSetupPreview {
        setup_complete_snippet,
        before_logon_cmd,
        first_logon_cmd,
        first_logon_ps1,
        run_once_reg_entry,
        autounattend_snippet,
    })
}

fn ensure_clean_dir_no_reparse(mount_dir: &Path, rel_dir: &Path) -> CoreResult<PathBuf> {
    let mut cur = mount_dir.to_path_buf();
    for comp in rel_dir.components() {
        cur.push(comp);
        if let Ok(meta) = fs::symlink_metadata(&cur) {
            if is_symlink_or_reparse(&meta) {
                let path_str = cur.to_string_lossy().to_string();
                return Err(ApiError::new(
                    ErrorCode::SymlinkNotAllowed,
                    format!(
                        "Refusing to write Post-Setup files through symlink or junction: '{path_str}'"
                    ),
                )
                .with_param("path", path_str));
            }
            if !meta.is_dir() {
                return Err(ApiError::unknown(format!(
                    "Post-Setup target path collides with existing file: '{}'",
                    cur.display()
                )));
            }
        } else {
            fs::create_dir(&cur).map_err(|e| {
                ApiError::unknown(format!(
                    "Failed creating Post-Setup directory '{}': {e}",
                    cur.display()
                ))
            })?;
        }
    }
    Ok(cur)
}

fn write_post_setup_file(path: &Path, data: &[u8]) -> CoreResult<()> {
    prepare_file_for_overwrite(path)?;
    fs::write(path, data)
        .map_err(|e| ApiError::unknown(format!("Failed writing '{}': {e}", path.display())))
}

pub fn apply_post_setup_to_mount_cancellable<F, C>(
    mount_dir: &Path,
    workspace_dir: &Path,
    plan: &PostSetupBuildPlan,
    is_cancelled: C,
    mut on_log: F,
) -> CoreResult<()>
where
    F: FnMut(&str),
    C: Fn() -> bool,
{
    if !plan.has_enabled_items() {
        return Ok(());
    }
    validate_post_setup_plan(plan, None)?;

    let mut copied_before = 0usize;
    let mut copied_first = 0usize;

    let before_payload_dir = if plan.has_enabled_before_logon() {
        Some(ensure_clean_dir_no_reparse(
            mount_dir,
            Path::new(r"Windows\Setup\ISOCraft\Payload"),
        )?)
    } else {
        None
    };
    let first_payload_dir = if plan.has_enabled_first_logon() {
        Some(ensure_clean_dir_no_reparse(
            mount_dir,
            Path::new(r"ProgramData\ISOCraft\PostSetup\Payload"),
        )?)
    } else {
        None
    };

    let mut copy_buf: Option<Vec<u8>> = None;

    for (idx, item) in plan.items.iter().enumerate() {
        if !item.enabled {
            continue;
        }
        if is_cancelled() {
            return Err(ApiError::cancelled());
        }
        if matches!(
            item.kind,
            PostSetupItemKind::Installer | PostSetupItemKind::Script
        ) && let Some(src_raw) = item.source_path.as_deref()
        {
            let src = Path::new(src_raw.trim());
            let payload_name = payload_name_for_item(idx, item);
            let dest = match item.phase {
                PostSetupPhase::BeforeLogon => {
                    copied_before += 1;
                    before_payload_dir
                        .as_ref()
                        .expect("before payload dir created")
                        .join(&payload_name)
                }
                PostSetupPhase::FirstLogon => {
                    copied_first += 1;
                    first_payload_dir
                        .as_ref()
                        .expect("first payload dir created")
                        .join(&payload_name)
                }
            };
            let buf = copy_buf.get_or_insert_with(|| vec![0u8; DEFAULT_COPY_BUFFER_SIZE]);
            prepare_file_for_overwrite(&dest)?;
            copy_file_cancellable_with_buf(src, &dest, buf, &is_cancelled)?;
            on_log(&format!(
                "Staged Post-Setup payload ({:?}): {} -> {}",
                item.phase,
                src.display(),
                dest.display()
            ));
        }
    }

    if let Some(before_cmd) = generate_before_logon_cmd(plan)? {
        let isocraft_setup_dir =
            ensure_clean_dir_no_reparse(mount_dir, Path::new(r"Windows\Setup\ISOCraft"))?;
        let before_path = isocraft_setup_dir.join("before_logon.cmd");
        write_post_setup_file(&before_path, before_cmd.as_bytes())?;

        let scripts_dir =
            ensure_clean_dir_no_reparse(mount_dir, Path::new(r"Windows\Setup\Scripts"))?;
        let setup_complete_path = scripts_dir.join("SetupComplete.cmd");
        let existing_text = match fs::symlink_metadata(&setup_complete_path) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) {
                    let path_str = setup_complete_path.to_string_lossy().to_string();
                    return Err(ApiError::new(
                        ErrorCode::SymlinkNotAllowed,
                        format!(
                            "Symbolic links and reparse points are not supported for '{path_str}'."
                        ),
                    )
                    .with_param("path", path_str));
                }
                if !meta.is_file() {
                    return Err(ApiError::unknown(format!(
                        "Target path collides with existing directory: '{}'",
                        setup_complete_path.display()
                    )));
                }
                let bytes = read_file_bounded(&setup_complete_path, MAX_AUTOUNATTEND_BYTES, true)?;
                Some(decode_text_bytes(&bytes))
            }
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(e) => {
                return Err(ApiError::unknown(format!(
                    "Failed inspecting '{}': {e}",
                    setup_complete_path.display()
                )));
            }
        };
        let final_setup_complete = build_setup_complete_content(existing_text.as_deref());
        write_post_setup_file(&setup_complete_path, final_setup_complete.as_bytes())?;
        on_log(&format!(
            "Configured Windows\\Setup\\Scripts\\SetupComplete.cmd (payload files: {copied_before})."
        ));
    }

    if let Some(first_ps1) = generate_first_logon_ps1(plan)? {
        let first_dir =
            ensure_clean_dir_no_reparse(mount_dir, Path::new(r"ProgramData\ISOCraft\PostSetup"))?;
        let ps1_path = first_dir.join("first_logon.ps1");
        let cmd_path = first_dir.join("first_logon.cmd");

        write_post_setup_file(&ps1_path, first_ps1.as_bytes())?;
        write_post_setup_file(&cmd_path, generate_first_logon_cmd().as_bytes())?;

        if plan.first_logon_mode == FirstLogonMode::RunOnce {
            let run_once_op = ParsedRegOp {
                line: 1,
                kind: ParsedOpKind::SetValue,
                original_key:
                    r"HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\RunOnce"
                        .to_string(),
                hive: OfflineHive::DefaultUser,
                subkey: r"Software\Microsoft\Windows\CurrentVersion\RunOnce".to_string(),
                uses_current_control_set: false,
                value_name: Some(RUNONCE_VALUE_NAME.to_string()),
                value_data: Some(RegValueData::Sz(RUNONCE_COMMAND.to_string())),
            };
            apply_reg_ops_to_mount_cancellable(
                mount_dir,
                workspace_dir,
                &[run_once_op],
                &is_cancelled,
                &mut on_log,
            )?;
            on_log(&format!(
                "Registered First-Logon RunOnce in Default User NTUSER.DAT (payload files: {copied_first})."
            ));
        } else {
            on_log(&format!(
                "Staged First-Logon scripts for autounattend.xml FirstLogonCommands (payload files: {copied_first})."
            ));
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_dir(prefix: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("{prefix}_{}_{nanos}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn validates_winget_ids_and_safe_args() {
        assert!(validate_winget_id("7zip.7zip").is_ok());
        assert!(validate_winget_id("Notepad++.Notepad++").is_ok());
        assert!(validate_winget_id("9WZDNCRFJ3TJ").is_ok());
        assert!(validate_winget_id("").is_err());
        assert!(validate_winget_id("-bad").is_err());
        assert!(validate_winget_id("foo; calc.exe").is_err());
        assert!(validate_winget_id("foo & calc").is_err());

        assert!(validate_args_safe("/qn /norestart").is_ok());
        assert!(validate_args_safe("/S\r\ncalc.exe").is_err());
        assert!(validate_args_safe("a\0b").is_err());
        assert!(validate_args_safe("a\x1ab").is_err());
        assert!(validate_args_safe("a\u{2028}b").is_err());
        assert!(validate_args_safe(r#"--dir "unclosed"#).is_err());

        let tokens = tokenize_win32_args(
            r#"/qn /qb! /DIR="C:\Program Files (x86)\My App" INSTALLDIR="C:\Test\\" PROP="" "a\"b" "" /S"#,
        )
        .unwrap();
        assert_eq!(
            tokens,
            vec![
                "/qn",
                "/qb!",
                r"/DIR=C:\Program Files (x86)\My App",
                r"INSTALLDIR=C:\Test\",
                "PROP=",
                r#"a"b"#,
                "",
                "/S",
            ]
        );
    }

    #[test]
    fn generates_crlf_cmd_without_bom_and_ps1_with_utf8_bom() {
        let dir = make_temp_dir("isocraft_ps_gen");
        let msi = dir.join("setup.msi");
        let exe = dir.join("установщик.exe");
        fs::write(&msi, b"msi").unwrap();
        fs::write(&exe, b"exe").unwrap();

        let plan = PostSetupBuildPlan {
            items: vec![
                PostSetupItem {
                    id: "1".into(),
                    kind: PostSetupItemKind::Installer,
                    phase: PostSetupPhase::BeforeLogon,
                    enabled: true,
                    source_path: Some(msi.to_string_lossy().to_string()),
                    args: "/qn /norestart".into(),
                    winget_id: None,
                    display_name: None,
                    winget_source: WingetSource::Winget,
                    winget_scope: WingetScope::Default,
                },
                PostSetupItem {
                    id: "2".into(),
                    kind: PostSetupItemKind::Installer,
                    phase: PostSetupPhase::FirstLogon,
                    enabled: true,
                    source_path: Some(exe.to_string_lossy().to_string()),
                    args: "/S".into(),
                    winget_id: None,
                    display_name: None,
                    winget_source: WingetSource::Winget,
                    winget_scope: WingetScope::Default,
                },
                PostSetupItem {
                    id: "3".into(),
                    kind: PostSetupItemKind::Winget,
                    phase: PostSetupPhase::FirstLogon,
                    enabled: true,
                    source_path: None,
                    args: String::new(),
                    winget_id: Some("7zip.7zip".into()),
                    display_name: Some("7-Zip".into()),
                    winget_source: WingetSource::Winget,
                    winget_scope: WingetScope::Machine,
                },
            ],
            first_logon_mode: FirstLogonMode::RunOnce,
            cleanup_temp_files: true,
            wait_for_network: true,
            elevate_first_logon: true,
        };

        let before_cmd = generate_before_logon_cmd(&plan).unwrap().unwrap();
        assert!(!before_cmd.starts_with('\u{feff}'));
        assert!(before_cmd.contains("chcp 65001 >nul\r\nsetlocal DisableDelayedExpansion\r\n"));
        assert!(before_cmd.ends_with("\r\nendlocal\r\n"));
        assert!(
            before_cmd.contains(r#"msiexec.exe /i "%~dp0Payload\001_setup.msi" /qn /norestart"#)
        );
        assert!(before_cmd.contains(r#"rmdir /s /q "%~dp0Payload""#));
        assert!(before_cmd.contains("Exit code: %errorlevel%"));

        let first_cmd = generate_first_logon_cmd();
        assert!(first_cmd.contains("title ISOCraft Post-Setup"));

        let first_ps1 = generate_first_logon_ps1(&plan).unwrap().unwrap();
        assert!(first_ps1.starts_with('\u{feff}'));
        assert!(first_ps1.contains("[Console]::OutputEncoding = [System.Text.Encoding]::UTF8"));
        assert!(first_ps1.contains("$Host.UI.RawUI.WindowTitle = 'ISOCraft Post-Setup'"));
        assert!(first_ps1.contains("Write-Host"));
        assert!(first_ps1.contains("[1/2]"));
        assert!(first_ps1.contains("[ConsoleKey]::L"));
        assert!(first_ps1.contains("explorer.exe"));
        assert!(first_ps1.contains("/select,"));
        assert!(first_ps1.contains("002_установщик.exe"));
        assert!(first_ps1.contains("-Wait -PassThru"));
        assert!(first_ps1.contains("Exit code:"));
        assert!(!first_ps1.contains("Invoke-LoggedScript"));
        assert!(first_ps1.contains("$wingetExe install --id '7zip.7zip' --exact --silent"));
        assert!(first_ps1.contains("--source winget"));
        assert!(first_ps1.contains("--scope machine"));
        assert!(!first_ps1.contains("aka.ms/getwinget"));
        assert!(!first_ps1.contains("*>> $logFile"));
        assert!(first_ps1.contains("Winget exit code:"));
        assert!(first_ps1.contains("Remove-Item -LiteralPath $payloadDir"));
        assert!(format_winget_command(&plan.items[2]).contains("--source winget"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn isolates_batch_scripts_and_logs_script_output_and_exit_codes() {
        let dir = make_temp_dir("isocraft_ps_scripts");
        let cmd_before = dir.join("prep (1).cmd");
        let cmd_first = dir.join("tweak (1).cmd");
        let ps1_first = dir.join("config.ps1");
        fs::write(&cmd_before, b"@echo off\r\nexit 0\r\n").unwrap();
        fs::write(&cmd_first, b"@echo off\r\necho ok\r\n").unwrap();
        fs::write(&ps1_first, b"Write-Output 'hi'\r\n").unwrap();

        let plan = PostSetupBuildPlan {
            items: vec![
                PostSetupItem {
                    id: "1".into(),
                    kind: PostSetupItemKind::Script,
                    phase: PostSetupPhase::BeforeLogon,
                    enabled: true,
                    source_path: Some(cmd_before.to_string_lossy().to_string()),
                    args: String::new(),
                    winget_id: None,
                    display_name: None,
                    winget_source: WingetSource::Winget,
                    winget_scope: WingetScope::Default,
                },
                PostSetupItem {
                    id: "2".into(),
                    kind: PostSetupItemKind::Script,
                    phase: PostSetupPhase::FirstLogon,
                    enabled: true,
                    source_path: Some(cmd_first.to_string_lossy().to_string()),
                    args: String::new(),
                    winget_id: None,
                    display_name: None,
                    winget_source: WingetSource::Winget,
                    winget_scope: WingetScope::Default,
                },
                PostSetupItem {
                    id: "3".into(),
                    kind: PostSetupItemKind::Script,
                    phase: PostSetupPhase::FirstLogon,
                    enabled: true,
                    source_path: Some(ps1_first.to_string_lossy().to_string()),
                    args: "-Quiet".into(),
                    winget_id: None,
                    display_name: None,
                    winget_source: WingetSource::Winget,
                    winget_scope: WingetScope::Default,
                },
            ],
            first_logon_mode: FirstLogonMode::RunOnce,
            cleanup_temp_files: true,
            wait_for_network: true,
            elevate_first_logon: true,
        };

        let before_cmd = generate_before_logon_cmd(&plan).unwrap().unwrap();
        assert!(before_cmd.contains(r#"Running 001_prep ^(1^).cmd >> "%ISOCRAFT_LOG%""#));
        assert!(
            before_cmd.contains(
                r#"cmd.exe /d /c call "%~dp0Payload\001_prep (1).cmd" >> "%ISOCRAFT_LOG%""#
            )
        );
        assert!(before_cmd.contains("Exit code: %errorlevel%"));

        let first_ps1 = generate_first_logon_ps1(&plan).unwrap().unwrap();
        assert!(first_ps1.contains("function Invoke-LoggedScript"));
        assert!(
            first_ps1.contains("-RedirectStandardOutput $tmpOut -RedirectStandardError $tmpErr")
        );
        assert!(
            first_ps1
                .contains("Invoke-LoggedScript 'cmd.exe' ('/d /c call \"' + $itemPath + '\"')")
        );
        assert!(first_ps1.contains("Invoke-LoggedScript 'powershell.exe' ('-NoProfile -ExecutionPolicy Bypass -File \"' + $itemPath + '\" ' + '-Quiet')"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn prevents_cmd_and_powershell_argument_injection_while_preserving_valid_flags() {
        let dir = make_temp_dir("isocraft_ps_inj");
        let exe = dir.join("setup.exe");
        let msi = dir.join("app.msi");
        let bat = dir.join("task.cmd");
        fs::write(&exe, b"exe").unwrap();
        fs::write(&msi, b"msi").unwrap();
        fs::write(&bat, b"@echo off\r\n").unwrap();

        let plan = PostSetupBuildPlan {
            items: vec![
                PostSetupItem {
                    id: "1".into(),
                    kind: PostSetupItemKind::Installer,
                    phase: PostSetupPhase::BeforeLogon,
                    enabled: true,
                    source_path: Some(exe.to_string_lossy().to_string()),
                    args: r#"/VERYSILENT /DIR="C:\Program Files (x86)\My App" & calc.exe | whoami > pwn.txt %COMSPEC%"#.into(),
                    winget_id: None,
                    display_name: None,
                    winget_source: WingetSource::Winget,
                    winget_scope: WingetScope::Default,
                },
                PostSetupItem {
                    id: "2".into(),
                    kind: PostSetupItemKind::Installer,
                    phase: PostSetupPhase::BeforeLogon,
                    enabled: true,
                    source_path: Some(msi.to_string_lossy().to_string()),
                    args: "/qb! /norestart".into(),
                    winget_id: None,
                    display_name: None,
                    winget_source: WingetSource::Winget,
                    winget_scope: WingetScope::Default,
                },
                PostSetupItem {
                    id: "3".into(),
                    kind: PostSetupItemKind::Winget,
                    phase: PostSetupPhase::FirstLogon,
                    enabled: true,
                    source_path: None,
                    args: r#"--location "C:\Program Files (x86)\7-Zip" ; calc.exe $(whoami) `id` 'quoted'"#.into(),
                    winget_id: Some("7zip.7zip".into()),
                    display_name: None,
                    winget_source: WingetSource::Winget,
                    winget_scope: WingetScope::Default,
                },
                PostSetupItem {
                    id: "4".into(),
                    kind: PostSetupItemKind::Script,
                    phase: PostSetupPhase::FirstLogon,
                    enabled: true,
                    source_path: Some(bat.to_string_lossy().to_string()),
                    args: r#"/flag "a & b""#.into(),
                    winget_id: None,
                    display_name: None,
                    winget_source: WingetSource::Winget,
                    winget_scope: WingetScope::Default,
                },
            ],
            first_logon_mode: FirstLogonMode::RunOnce,
            cleanup_temp_files: true,
            wait_for_network: false,
            elevate_first_logon: true,
        };

        let before = generate_before_logon_cmd(&plan).unwrap().unwrap();
        let echo_line = before
            .lines()
            .find(|l| l.contains("Running 001_setup.exe"))
            .unwrap();
        assert!(!echo_line.contains("calc.exe"));
        assert!(!echo_line.contains("VERYSILENT"));
        assert!(before.contains(r#"/DIR="C:\Program Files (x86)\My App""#));
        assert!(before.contains(r#""&" calc.exe "|" whoami ">" pwn.txt "%%COMSPEC%%""#));
        assert!(before.contains(r#"msiexec.exe /i "%~dp0Payload\002_app.msi" /qb! /norestart"#));

        let ps1 = generate_first_logon_ps1(&plan).unwrap().unwrap();
        assert!(ps1.contains(
            "$extraArgs = @('--location', 'C:\\Program Files (x86)\\7-Zip', ';', 'calc.exe', '$(whoami)', '`id`', '''quoted''')"
        ));
        assert!(ps1.contains("--accept-source-agreements --source winget @extraArgs 2>&1"));
        assert!(ps1.contains(
            "Invoke-LoggedScript 'cmd.exe' ('/d /c call \"' + $itemPath + '\" ' + '/flag \"a & b\"')"
        ));

        let bad_embedded = PostSetupBuildPlan {
            items: vec![PostSetupItem {
                id: "bad".into(),
                kind: PostSetupItemKind::Installer,
                phase: PostSetupPhase::BeforeLogon,
                enabled: true,
                source_path: Some(exe.to_string_lossy().to_string()),
                args: r#"foo\"bar"#.into(),
                winget_id: None,
                display_name: None,
                winget_source: WingetSource::Winget,
                winget_scope: WingetScope::Default,
            }],
            ..Default::default()
        };
        assert!(validate_post_setup_plan(&bad_embedded, None).is_err());
        assert!(generate_before_logon_cmd(&bad_embedded).is_err());

        // .ps1 and .cmd payloads in before_logon.cmd escape ^, &, |, <, >, %, ! and preserve flags
        let ps1_file = dir.join("prep.ps1");
        fs::write(&ps1_file, "Write-Host 'hi'\r\n").unwrap();
        let meta_plan = PostSetupBuildPlan {
            items: vec![
                PostSetupItem {
                    id: "p1".into(),
                    kind: PostSetupItemKind::Script,
                    phase: PostSetupPhase::BeforeLogon,
                    enabled: true,
                    source_path: Some(ps1_file.to_string_lossy().to_string()),
                    args: "-Flag ^ & | < > %USER% !DELAY!".into(),
                    winget_id: None,
                    display_name: None,
                    winget_source: WingetSource::Winget,
                    winget_scope: WingetScope::Default,
                },
                PostSetupItem {
                    id: "p2".into(),
                    kind: PostSetupItemKind::Script,
                    phase: PostSetupPhase::BeforeLogon,
                    enabled: true,
                    source_path: Some(bat.to_string_lossy().to_string()),
                    args: r#"/Opt "val ^ !x!""#.into(),
                    winget_id: None,
                    display_name: None,
                    winget_source: WingetSource::Winget,
                    winget_scope: WingetScope::Default,
                },
                PostSetupItem {
                    id: "w1".into(),
                    kind: PostSetupItemKind::Winget,
                    phase: PostSetupPhase::FirstLogon,
                    enabled: true,
                    source_path: None,
                    args: r#"--location "C:\Dir\\" --empty """#.into(),
                    winget_id: Some("Git.Git".into()),
                    display_name: None,
                    winget_source: WingetSource::Winget,
                    winget_scope: WingetScope::Default,
                },
            ],
            ..Default::default()
        };
        let meta_before = generate_before_logon_cmd(&meta_plan).unwrap().unwrap();
        assert!(meta_before.contains("powershell.exe -NoProfile -ExecutionPolicy Bypass -File"));
        assert!(meta_before.contains(r#"-Flag "^" "&" "|" "<" ">" "%%USER%%" !DELAY!"#));
        assert!(meta_before.contains(r#"call "%~dp0Payload\002_task.cmd" /Opt "val ^ !x!""#));

        let meta_ps1 = generate_first_logon_ps1(&meta_plan).unwrap().unwrap();
        assert!(meta_ps1.contains(r"$extraArgs = @('--location', 'C:\Dir\', '--empty', '')"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn emits_appinstaller_update_only_when_msstore_item_enabled() {
        let disabled_plan = PostSetupBuildPlan {
            items: vec![PostSetupItem {
                id: "1".into(),
                kind: PostSetupItemKind::Winget,
                phase: PostSetupPhase::FirstLogon,
                enabled: false,
                source_path: None,
                args: String::new(),
                winget_id: Some("9NKSQGP7F2NH".into()),
                display_name: Some("WhatsApp".into()),
                winget_source: WingetSource::Msstore,
                winget_scope: WingetScope::Default,
            }],
            first_logon_mode: FirstLogonMode::RunOnce,
            cleanup_temp_files: true,
            wait_for_network: true,
            elevate_first_logon: true,
        };
        assert!(generate_first_logon_ps1(&disabled_plan).unwrap().is_none());

        let enabled_plan = PostSetupBuildPlan {
            items: vec![PostSetupItem {
                id: "1".into(),
                kind: PostSetupItemKind::Winget,
                phase: PostSetupPhase::FirstLogon,
                enabled: true,
                source_path: None,
                args: String::new(),
                winget_id: Some("9NKSQGP7F2NH".into()),
                display_name: Some("WhatsApp".into()),
                winget_source: WingetSource::Msstore,
                winget_scope: WingetScope::Default,
            }],
            first_logon_mode: FirstLogonMode::RunOnce,
            cleanup_temp_files: true,
            wait_for_network: true,
            elevate_first_logon: true,
        };
        let ps1 = generate_first_logon_ps1(&enabled_plan).unwrap().unwrap();
        let update_pos = ps1
            .find("https://aka.ms/getwinget")
            .expect("expected aka.ms/getwinget download");
        let wait_winget_pos = ps1
            .find("for ($i = 0; $i -lt 24; $i++)")
            .expect("expected 120s winget wait loop");
        let install_pos = ps1
            .find("$wingetExe install --id '9NKSQGP7F2NH'")
            .expect("expected msstore winget install");
        assert!(update_pos < wait_winget_pos);
        assert!(wait_winget_pos < install_pos);
        assert!(ps1.contains("https://aka.ms/getwingetdependencies"));
        assert!(ps1.contains(
            "& $tarExe -xf $depsZip -C $depsDir\r\n                if ($LASTEXITCODE -eq 0)"
        ));
        assert!(ps1.contains("Add-AppxPackage"));
        assert!(ps1.contains("-DependencyPath"));
        assert!(ps1.contains("--source msstore"));
    }

    #[test]
    fn appends_setup_complete_idempotently_and_before_exit() {
        let fresh = build_setup_complete_content(None);
        assert!(fresh.contains("before_logon.cmd"));
        assert!(!fresh.starts_with('\u{feff}'));

        let custom = "@echo off\r\necho Custom user step\r\n";
        let appended = build_setup_complete_content(Some(custom));
        assert!(appended.contains("echo Custom user step"));
        assert!(appended.contains("before_logon.cmd"));

        let again = build_setup_complete_content(Some(&appended));
        assert_eq!(again.matches("before_logon.cmd").count(), 1);

        for exit_stmt in [
            "exit",
            "exit 0",
            "exit /b 0",
            "goto :eof",
            "@EXIT /B %errorlevel%",
        ] {
            let script =
                format!("@echo off\r\necho User step\r\n{exit_stmt}\r\nrem trailing\r\n\r\n");
            let merged = build_setup_complete_content(Some(&script));
            let call_pos = merged.find("before_logon.cmd").unwrap();
            let exit_pos = merged.find(exit_stmt).unwrap();
            assert!(
                call_pos < exit_pos,
                "expected call before '{exit_stmt}' in:\n{merged}"
            );
        }

        let with_subroutine =
            "@echo off\r\ncall :helper\r\nexit /b 0\r\n:helper\r\necho hi\r\ngoto :eof\r\n";
        let merged_sub = build_setup_complete_content(Some(with_subroutine));
        let call_pos = merged_sub.find("before_logon.cmd").unwrap();
        let exit_pos = merged_sub.find("exit /b 0").unwrap();
        assert!(
            call_pos < exit_pos,
            "expected call before main exit:\n{merged_sub}"
        );

        let with_exit_var = "@echo off\r\nset exit_code=0\r\n";
        let merged_var = build_setup_complete_content(Some(with_exit_var));
        assert!(merged_var.ends_with("before_logon.cmd\"\r\n"));
    }

    #[test]
    fn merges_first_logon_commands_into_autounattend_variants() {
        // 1. No existing XML -> creates minimal valid unattend
        let fresh = merge_first_logon_into_autounattend(None).unwrap();
        let fresh_val = validate_autounattend_bytes(&fresh);
        assert!(fresh_val.valid);
        assert_eq!(fresh_val.passes, vec!["oobeSystem"]);
        assert!(String::from_utf8_lossy(&fresh).contains("<Order>1</Order>"));

        // 2. Existing XML without oobeSystem
        let no_oobe = br#"<?xml version="1.0" encoding="utf-8"?>
<unattend xmlns="urn:schemas-microsoft-com:unattend">
  <settings pass="windowsPE"></settings>
</unattend>"#;
        let merged2 = merge_first_logon_into_autounattend(Some(no_oobe)).unwrap();
        let val2 = validate_autounattend_bytes(&merged2);
        assert!(val2.valid);
        assert!(val2.passes.contains(&"oobeSystem".to_string()));
        assert!(String::from_utf8_lossy(&merged2).contains("xmlns:wcm="));

        // 3. Existing FirstLogonCommands with Order 2 -> adds Order 3; idempotent on re-merge
        let with_cmd = br#"<?xml version="1.0" encoding="utf-8"?>
<unattend xmlns="urn:schemas-microsoft-com:unattend" xmlns:wcm="http://schemas.microsoft.com/WMIConfig/2002/State">
  <settings pass="oobeSystem">
    <component name="Microsoft-Windows-Shell-Setup" processorArchitecture="amd64" publicKeyToken="31bf3856ad364e35" language="neutral" versionScope="nonSxS">
      <FirstLogonCommands>
        <SynchronousCommand wcm:action="add">
          <Order>2</Order>
          <CommandLine>cmd /c echo hi</CommandLine>
        </SynchronousCommand>
      </FirstLogonCommands>
    </component>
  </settings>
</unattend>"#;
        let merged3 = merge_first_logon_into_autounattend(Some(with_cmd)).unwrap();
        let val3 = validate_autounattend_bytes(&merged3);
        assert!(val3.valid);
        let txt3 = String::from_utf8_lossy(&merged3);
        assert!(txt3.contains("<Order>3</Order>"));
        assert!(txt3.contains("first_logon.cmd"));

        let merged3_again = merge_first_logon_into_autounattend(Some(&merged3)).unwrap();
        let txt3_again = String::from_utf8_lossy(&merged3_again);
        assert_eq!(txt3_again.matches("first_logon.cmd").count(), 1);

        // 4. Multi-arch: x86 component before amd64 -> targets amd64, ignores x86
        let multi_arch = br#"<?xml version="1.0" encoding="utf-8"?>
<unattend xmlns="urn:schemas-microsoft-com:unattend" xmlns:wcm="http://schemas.microsoft.com/WMIConfig/2002/State">
  <settings pass="oobeSystem">
    <component name="Microsoft-Windows-Shell-Setup" processorArchitecture="x86" publicKeyToken="31bf3856ad364e35" language="neutral" versionScope="nonSxS">
      <FirstLogonCommands />
    </component>
    <component name="Microsoft-Windows-Shell-Setup" processorArchitecture="amd64" publicKeyToken="31bf3856ad364e35" language="neutral" versionScope="nonSxS" />
  </settings>
</unattend>"#;
        let merged4 = merge_first_logon_into_autounattend(Some(multi_arch)).unwrap();
        assert!(validate_autounattend_bytes(&merged4).valid);
        let txt4 = String::from_utf8_lossy(&merged4);
        assert!(txt4.contains(r#"processorArchitecture="x86""#));
        assert!(txt4.contains("<FirstLogonCommands />"));
        assert_eq!(txt4.matches("first_logon.cmd").count(), 1);

        // 5. x86-only component -> creates new amd64 component
        let x86_only = br#"<?xml version="1.0" encoding="utf-8"?>
<unattend xmlns="urn:schemas-microsoft-com:unattend">
  <settings pass="oobeSystem">
    <component name="Microsoft-Windows-Shell-Setup" processorArchitecture="x86" publicKeyToken="31bf3856ad364e35" language="neutral" versionScope="nonSxS" />
  </settings>
</unattend>"#;
        let merged5 = merge_first_logon_into_autounattend(Some(x86_only)).unwrap();
        assert!(validate_autounattend_bytes(&merged5).valid);
        let txt5 = String::from_utf8_lossy(&merged5);
        assert!(txt5.contains(r#"processorArchitecture="amd64""#));
        assert!(txt5.contains("first_logon.cmd"));

        // 6. '/>' inside attribute value + UTF-16LE BOM encoding="utf-16" -> utf-8 + prefixed self-closing tags
        let tricky_xml = "<?xml version=\"1.0\" encoding=\"utf-16\"?>\r\n\
<u:unattend xmlns:u=\"urn:schemas-microsoft-com:unattend\" note=\"a/>b\">\r\n\
  <u:settings pass=\"oobeSystem\">\r\n\
    <u:component name=\"Microsoft-Windows-Shell-Setup\" processorArchitecture=\"amd64\" publicKeyToken=\"31bf3856ad364e35\" language=\"neutral\" versionScope=\"nonSxS\">\r\n\
      <u:FirstLogonCommands />\r\n\
    </u:component>\r\n\
  </u:settings>\r\n\
</u:unattend>";
        let mut utf16le = vec![0xFFu8, 0xFE];
        for unit in tricky_xml.encode_utf16() {
            utf16le.extend_from_slice(&unit.to_le_bytes());
        }
        let merged6 = merge_first_logon_into_autounattend(Some(&utf16le)).unwrap();
        assert!(validate_autounattend_bytes(&merged6).valid);
        let txt6 = String::from_utf8(merged6.clone()).unwrap();
        assert!(txt6.contains(r#"encoding="utf-8""#));
        assert!(!txt6.contains(r#"encoding="utf-16""#));
        assert!(txt6.contains(r#"note="a/>b" xmlns:wcm="#));
        assert!(txt6.contains("<u:FirstLogonCommands>"));
        assert!(txt6.contains("</u:FirstLogonCommands>"));
        assert!(txt6.contains("<u:SynchronousCommand"));

        let merged6_again = merge_first_logon_into_autounattend(Some(&merged6)).unwrap();
        assert_eq!(
            String::from_utf8(merged6_again)
                .unwrap()
                .matches("first_logon.cmd")
                .count(),
            1
        );

        // 6b. UTF-16BE BOM encoding="utf-16" -> utf-8 + idempotency
        let mut utf16be = vec![0xFEu8, 0xFF];
        for unit in tricky_xml.encode_utf16() {
            utf16be.extend_from_slice(&unit.to_be_bytes());
        }
        let merged6_be = merge_first_logon_into_autounattend(Some(&utf16be)).unwrap();
        assert!(validate_autounattend_bytes(&merged6_be).valid);
        let txt6_be = String::from_utf8(merged6_be).unwrap();
        assert!(txt6_be.contains(r#"encoding="utf-8""#));
        assert_eq!(txt6_be.matches("first_logon.cmd").count(), 1);

        // 7. Self-closing prefixed root <u:unattend /> + saturating_add(1) for u32::MAX Order + &quot; entity
        let self_close_root = br#"<u:unattend xmlns:u="urn:schemas-microsoft-com:unattend" />"#;
        let merged7 = merge_first_logon_into_autounattend(Some(self_close_root)).unwrap();
        assert!(validate_autounattend_bytes(&merged7).valid);
        let txt7 = String::from_utf8(merged7).unwrap();
        assert!(txt7.contains("</u:unattend>"));

        let max_order_xml = br#"<?xml version="1.0" encoding="utf-8"?>
<unattend xmlns="urn:schemas-microsoft-com:unattend" xmlns:wcm="http://schemas.microsoft.com/WMIConfig/2002/State">
  <settings pass="oobeSystem">
    <component name="Microsoft-Windows-Shell-Setup" processorArchitecture="amd64" publicKeyToken="31bf3856ad364e35" language="neutral" versionScope="nonSxS">
      <FirstLogonCommands>
        <SynchronousCommand wcm:action="add">
          <Order>4294967295</Order>
          <CommandLine>cmd /c &quot;echo hi&quot;</CommandLine>
        </SynchronousCommand>
      </FirstLogonCommands>
    </component>
  </settings>
</unattend>"#;
        let merged8 = merge_first_logon_into_autounattend(Some(max_order_xml)).unwrap();
        assert!(validate_autounattend_bytes(&merged8).valid);
        let txt8 = String::from_utf8(merged8).unwrap();
        assert_eq!(txt8.matches("<Order>4294967295</Order>").count(), 2);

        let entity_existing = br#"<?xml version="1.0" encoding="utf-8"?>
<unattend xmlns="urn:schemas-microsoft-com:unattend" xmlns:wcm="http://schemas.microsoft.com/WMIConfig/2002/State">
  <settings pass="oobeSystem">
    <component name="Microsoft-Windows-Shell-Setup" processorArchitecture="amd64" publicKeyToken="31bf3856ad364e35" language="neutral" versionScope="nonSxS">
      <FirstLogonCommands>
        <SynchronousCommand wcm:action="add">
          <Order>1</Order>
          <CommandLine>cmd.exe /c &quot;C:\ProgramData\ISOCraft\PostSetup\first_logon.cmd&quot;</CommandLine>
        </SynchronousCommand>
      </FirstLogonCommands>
    </component>
  </settings>
</unattend>"#;
        let merged9 = merge_first_logon_into_autounattend(Some(entity_existing)).unwrap();
        assert_eq!(
            String::from_utf8(merged9)
                .unwrap()
                .matches("first_logon.cmd")
                .count(),
            1
        );
    }

    #[test]
    fn stages_payload_and_scripts_in_mount_without_overwriting_user_setup_complete() {
        let dir = make_temp_dir("isocraft_ps_stage");
        let mount = dir.join("mount");
        let ws = dir.join("work");
        fs::create_dir_all(mount.join(r"Windows\Setup\Scripts")).unwrap();
        fs::create_dir_all(&ws).unwrap();
        let sc_path = mount.join(r"Windows\Setup\Scripts\SetupComplete.cmd");
        fs::write(&sc_path, "@echo off\r\necho User Script\r\nexit /b 0\r\n").unwrap();

        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            use windows::Win32::Storage::FileSystem::{
                FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_SYSTEM,
                FILE_FLAGS_AND_ATTRIBUTES, SetFileAttributesW,
            };
            use windows::core::PCWSTR;
            let wide: Vec<u16> = sc_path
                .as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            let mask =
                FILE_ATTRIBUTE_READONLY.0 | FILE_ATTRIBUTE_HIDDEN.0 | FILE_ATTRIBUTE_SYSTEM.0;
            unsafe { SetFileAttributesW(PCWSTR(wide.as_ptr()), FILE_FLAGS_AND_ATTRIBUTES(mask)) }
                .unwrap();
        }

        let bat = dir.join("hello.cmd");
        fs::write(&bat, "@echo off\r\necho Hello\r\n").unwrap();

        let plan = PostSetupBuildPlan {
            items: vec![PostSetupItem {
                id: "1".into(),
                kind: PostSetupItemKind::Script,
                phase: PostSetupPhase::BeforeLogon,
                enabled: true,
                source_path: Some(bat.to_string_lossy().to_string()),
                args: String::new(),
                winget_id: None,
                display_name: None,
                winget_source: WingetSource::Winget,
                winget_scope: WingetScope::Default,
            }],
            first_logon_mode: FirstLogonMode::RunOnce,
            cleanup_temp_files: true,
            wait_for_network: true,
            elevate_first_logon: true,
        };

        apply_post_setup_to_mount_cancellable(&mount, &ws, &plan, || false, |_| {}).unwrap();

        let sc = fs::read_to_string(&sc_path).unwrap();
        assert!(sc.contains("echo User Script"));
        assert!(sc.contains("before_logon.cmd"));
        assert!(sc.find("before_logon.cmd").unwrap() < sc.find("exit /b 0").unwrap());
        assert!(
            mount
                .join(r"Windows\Setup\ISOCraft\before_logon.cmd")
                .is_file()
        );
        assert!(
            mount
                .join(r"Windows\Setup\ISOCraft\Payload\001_hello.cmd")
                .is_file()
        );

        let dir_collision = dir.join("mount_collision");
        fs::create_dir_all(dir_collision.join(r"Windows\Setup\Scripts\SetupComplete.cmd")).unwrap();
        assert!(
            apply_post_setup_to_mount_cancellable(&dir_collision, &ws, &plan, || false, |_| {})
                .is_err()
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn generates_self_elevation_and_winget_resolution_according_to_mode() {
        let base_item = PostSetupItem {
            id: "1".into(),
            kind: PostSetupItemKind::Winget,
            phase: PostSetupPhase::FirstLogon,
            enabled: true,
            source_path: None,
            args: String::new(),
            winget_id: Some("7zip.7zip".into()),
            display_name: Some("7-Zip".into()),
            winget_source: WingetSource::Winget,
            winget_scope: WingetScope::Machine,
        };

        // 1. RunOnce + elevate_first_logon: true -> param(...) immediately after BOM + -Verb RunAs + winget helpers
        let plan_elevated = PostSetupBuildPlan {
            items: vec![base_item.clone()],
            first_logon_mode: FirstLogonMode::RunOnce,
            cleanup_temp_files: true,
            wait_for_network: false,
            elevate_first_logon: true,
        };
        let ps1_elevated = generate_first_logon_ps1(&plan_elevated).unwrap().unwrap();
        assert!(ps1_elevated.starts_with("\u{feff}param([switch]$IsElevatedAttempt)\r\n"));
        assert!(ps1_elevated.contains("-Verb RunAs"));
        assert!(ps1_elevated.contains("-IsElevatedAttempt"));
        assert!(ps1_elevated.contains("Elevated: "));
        assert!(ps1_elevated.contains("function Resolve-WingetPath"));
        assert!(ps1_elevated.contains(
            "Add-AppxPackage -RegisterByFamilyName -MainPackage 'Microsoft.DesktopAppInstaller_8wekyb3d8bbwe'"
        ));
        assert!(ps1_elevated.contains("& $wingetExe install"));
        assert!(ps1_elevated.contains("-1978335146"));
        assert!(ps1_elevated.contains("0x8A150056"));

        // 2. RunOnce + elevate_first_logon: false -> no param(...) or -Verb RunAs
        let plan_unelevated = PostSetupBuildPlan {
            items: vec![base_item.clone()],
            first_logon_mode: FirstLogonMode::RunOnce,
            cleanup_temp_files: true,
            wait_for_network: true,
            elevate_first_logon: false,
        };
        let ps1_unelevated = generate_first_logon_ps1(&plan_unelevated).unwrap().unwrap();
        assert!(!ps1_unelevated.contains("param([switch]$IsElevatedAttempt)"));
        assert!(!ps1_unelevated.contains("-Verb RunAs"));
        assert!(ps1_unelevated.contains("Elevated: "));

        // 3. Autounattend + elevate_first_logon: true -> no param(...) or -Verb RunAs (already elevated)
        let plan_unattend = PostSetupBuildPlan {
            items: vec![base_item],
            first_logon_mode: FirstLogonMode::Autounattend,
            cleanup_temp_files: true,
            wait_for_network: true,
            elevate_first_logon: true,
        };
        let ps1_unattend = generate_first_logon_ps1(&plan_unattend).unwrap().unwrap();
        assert!(!ps1_unattend.contains("param([switch]$IsElevatedAttempt)"));
        assert!(!ps1_unattend.contains("-Verb RunAs"));
        assert!(ps1_unattend.contains("Elevated: "));
    }
}
