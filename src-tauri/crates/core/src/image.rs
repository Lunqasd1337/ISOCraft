use crate::env::find_powershell;
use crate::error::{ApiError, CoreResult, ErrorCode};
use crate::fs_utils::{
    DEFAULT_COPY_BUFFER_SIZE, copy_file_cancellable_with_buf, is_symlink_or_reparse,
    is_unc_or_device_path,
};
use crate::process::{ProcessGuard, run_tracked_command_raw, run_tracked_command_raw_with_env};
use crate::wim::{export_single_edition, is_swm_part_for_stem};
use quick_xml::Reader;
use quick_xml::events::Event;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SourceKind {
    Iso,
    Wim,
    Esd,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WimEditionInfo {
    pub index: u32,
    pub name: String,
    pub description: String,
    pub edition_id: String,
    pub installation_type: String,
    pub architecture: String,
    pub version: String,
    pub build_number: u32,
    pub total_bytes: u64,
    pub languages: Vec<String>,
    pub is_supported: bool,
    pub rejection_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageInspectionResult {
    pub source_path: String,
    pub source_kind: SourceKind,
    pub install_file_format: String,
    pub has_boot_wim: bool,
    pub has_sxs: bool,
    pub total_size_bytes: u64,
    pub editions: Vec<WimEditionInfo>,
    pub is_valid_win11_client_x64: bool,
    pub blocking_reason: Option<String>,
}

fn is_valid_utf16_text_char(ch: char) -> bool {
    let code = ch as u32;
    if code == 0 || (0xE000..=0xF8FF).contains(&code) || matches!(code, 0xFFFE | 0xFFFF) {
        return false;
    }
    if ch.is_control() {
        matches!(ch, '\t' | '\n' | '\r' | '\u{000C}')
    } else {
        true
    }
}

fn looks_like_bomless_utf16le(bytes: &[u8]) -> bool {
    if bytes.len() < 4 || !bytes.len().is_multiple_of(2) {
        return false;
    }
    let sample_len = bytes.len().min(512);
    let sample_even = sample_len - (sample_len % 2);
    let pairs = sample_even / 2;
    if pairs < 2 {
        return false;
    }

    let mut zero_even = 0usize;
    let mut zero_odd = 0usize;
    let mut low_page_odd = 0usize;
    let mut code_units = Vec::with_capacity(pairs);

    for &[lo, hi] in bytes[..sample_even].as_chunks::<2>().0 {
        if lo == 0 {
            zero_even += 1;
        }
        if hi == 0 {
            zero_odd += 1;
        } else if (0x01..=0x1F).contains(&hi) {
            low_page_odd += 1;
        }
        code_units.push(u16::from_le_bytes([lo, hi]));
    }

    if zero_even > 0 {
        return false;
    }

    let mut valid_chars = 0usize;
    let mut total_chars = 0usize;
    for decoded in char::decode_utf16(code_units) {
        let Ok(ch) = decoded else {
            return false;
        };
        total_chars += 1;
        if is_valid_utf16_text_char(ch) {
            valid_chars += 1;
        } else {
            return false;
        }
    }

    if total_chars == 0 || valid_chars * 10 < total_chars * 9 {
        return false;
    }

    // Either >= 75% of code units belong to ASCII or low Unicode blocks (Latin/Cyrillic/Greek/etc.),
    // or at least 20% are ASCII (zero_odd) such as XML/log markup surrounding CJK text.
    (zero_odd + low_page_odd) * 4 >= pairs * 3 || zero_odd * 5 >= pairs
}

pub fn decode_text_bytes(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let u16s: Vec<u16> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| u16::from_le_bytes(c))
            .collect();
        return String::from_utf16_lossy(&u16s);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        let u16s: Vec<u16> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| u16::from_be_bytes(c))
            .collect();
        return String::from_utf16_lossy(&u16s);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(rest).into_owned();
    }

    if let Ok(utf8) = std::str::from_utf8(bytes)
        && !utf8
            .bytes()
            .any(|b| b < 0x20 && !matches!(b, b'\t' | b'\n' | b'\r' | 0x0C))
    {
        return utf8.to_string();
    }

    // Heuristic for BOM-less UTF-16LE (common in wimlib XML output on Windows)
    if looks_like_bomless_utf16le(bytes) {
        let u16s: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| u16::from_le_bytes(c))
            .collect();
        return String::from_utf16_lossy(&u16s);
    }
    String::from_utf8_lossy(bytes).into_owned()
}

fn map_wim_arch(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "0" | "x86" | "i386" => "x86".to_string(),
        "5" | "arm" => "arm".to_string(),
        "6" | "ia64" => "ia64".to_string(),
        "9" | "amd64" | "x64" | "x86_64" => "x64".to_string(),
        "12" | "arm64" | "aarch64" => "arm64".to_string(),
        other => other.to_string(),
    }
}

pub fn validate_edition(edition: &mut WimEditionInfo) {
    if edition.installation_type.eq_ignore_ascii_case("WindowsPE")
        || edition.name.to_ascii_lowercase().contains("windows pe")
        || edition.name.to_ascii_lowercase().contains("windows setup")
    {
        edition.is_supported = false;
        edition.rejection_reason = Some("boot_wim".to_string());
        return;
    }

    if edition.architecture != "x64" {
        edition.is_supported = false;
        edition.rejection_reason = Some("not_x64".to_string());
        return;
    }

    if !edition.installation_type.eq_ignore_ascii_case("Client") {
        edition.is_supported = false;
        edition.rejection_reason = Some("not_client".to_string());
        return;
    }

    if edition.build_number < 22000 {
        edition.is_supported = false;
        edition.rejection_reason = Some("not_win11".to_string());
        return;
    }

    edition.is_supported = true;
    edition.rejection_reason = None;
}

fn decode_xml_entity(raw: &str) -> String {
    match raw {
        "amp" => "&".to_string(),
        "lt" => "<".to_string(),
        "gt" => ">".to_string(),
        "quot" => "\"".to_string(),
        "apos" => "'".to_string(),
        _ => {
            if let Some(hex) = raw.strip_prefix("#x").or_else(|| raw.strip_prefix("#X")) {
                if let Ok(code) = u32::from_str_radix(hex, 16)
                    && let Some(ch) = char::from_u32(code)
                {
                    return ch.to_string();
                }
            } else if let Some(dec) = raw.strip_prefix('#')
                && let Ok(code) = dec.parse::<u32>()
                && let Some(ch) = char::from_u32(code)
            {
                return ch.to_string();
            }
            format!("&{raw};")
        }
    }
}

pub fn parse_wim_xml(xml: &str) -> CoreResult<Vec<WimEditionInfo>> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);

    let mut editions = Vec::new();
    let mut current: Option<WimEditionInfo> = None;
    let mut display_name = String::new();
    let mut display_desc = String::new();
    let mut major = 0u32;
    let mut minor = 0u32;
    let mut build = 0u32;
    let mut spbuild = 0u32;
    let mut path_stack: Vec<String> = Vec::new();
    let mut current_text = String::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let tag = e.name().as_ref().to_ascii_uppercase();
                current_text.clear();
                if tag == "IMAGE" {
                    let mut idx = 0u32;
                    for attr in e.attributes().flatten() {
                        if attr.key.as_ref().eq_ignore_ascii_case("INDEX") {
                            idx = attr.value.trim().parse::<u32>().unwrap_or(0);
                        }
                    }
                    if idx == 0 {
                        let details = "invalid or missing IMAGE INDEX (expected >= 1).";
                        return Err(ApiError::new(
                            ErrorCode::FailedParseWimXml,
                            format!("Failed to parse WIM XML metadata: {details}"),
                        )
                        .with_param("details", details));
                    }
                    current = Some(WimEditionInfo {
                        index: idx,
                        name: String::new(),
                        description: String::new(),
                        edition_id: String::new(),
                        installation_type: String::new(),
                        architecture: String::new(),
                        version: String::new(),
                        build_number: 0,
                        total_bytes: 0,
                        languages: Vec::new(),
                        is_supported: false,
                        rejection_reason: None,
                    });
                    display_name.clear();
                    display_desc.clear();
                    major = 0;
                    minor = 0;
                    build = 0;
                    spbuild = 0;
                }
                path_stack.push(tag);
            }
            Ok(Event::Text(t)) => {
                if current.is_some() {
                    current_text.push_str(t.as_ref());
                }
            }
            Ok(Event::CData(c)) => {
                if current.is_some() {
                    current_text.push_str(c.as_ref());
                }
            }
            Ok(Event::GeneralRef(r)) => {
                if current.is_some() {
                    current_text.push_str(&decode_xml_entity(r.as_ref()));
                }
            }
            Ok(Event::End(e)) => {
                if let Some(ed) = current.as_mut() {
                    let text = current_text.trim().to_string();
                    if !text.is_empty() {
                        let path = path_stack.join("/");
                        match path.as_str() {
                            "WIM/IMAGE/NAME" => ed.name = text,
                            "WIM/IMAGE/DESCRIPTION" => ed.description = text,
                            "WIM/IMAGE/DISPLAYNAME" => display_name = text,
                            "WIM/IMAGE/DISPLAYDESCRIPTION" => display_desc = text,
                            "WIM/IMAGE/TOTALBYTES" => {
                                ed.total_bytes = text.parse::<u64>().unwrap_or(0);
                            }
                            "WIM/IMAGE/WINDOWS/ARCH" => {
                                ed.architecture = map_wim_arch(&text);
                            }
                            "WIM/IMAGE/WINDOWS/EDITIONID" => ed.edition_id = text,
                            "WIM/IMAGE/WINDOWS/INSTALLATIONTYPE" => ed.installation_type = text,
                            "WIM/IMAGE/WINDOWS/LANGUAGES/LANGUAGE" => {
                                if !ed.languages.contains(&text) {
                                    ed.languages.push(text);
                                }
                            }
                            "WIM/IMAGE/WINDOWS/VERSION/MAJOR" => {
                                major = text.parse::<u32>().unwrap_or(0);
                            }
                            "WIM/IMAGE/WINDOWS/VERSION/MINOR" => {
                                minor = text.parse::<u32>().unwrap_or(0);
                            }
                            "WIM/IMAGE/WINDOWS/VERSION/BUILD" => {
                                build = text.parse::<u32>().unwrap_or(0);
                            }
                            "WIM/IMAGE/WINDOWS/VERSION/SPBUILD" => {
                                spbuild = text.parse::<u32>().unwrap_or(0);
                            }
                            _ => {}
                        }
                    }
                }
                current_text.clear();

                let tag = e.name().as_ref().to_ascii_uppercase();
                if tag == "IMAGE"
                    && let Some(mut ed) = current.take()
                {
                    if !display_name.is_empty() {
                        ed.name = display_name.clone();
                    }
                    if !display_desc.is_empty() {
                        ed.description = display_desc.clone();
                    }
                    ed.build_number = build;
                    ed.version = if spbuild > 0 {
                        format!("{major}.{minor}.{build}.{spbuild}")
                    } else if build > 0 {
                        format!("{major}.{minor}.{build}")
                    } else {
                        String::new()
                    };
                    validate_edition(&mut ed);
                    editions.push(ed);
                }
                path_stack.pop();
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                let details = e.to_string();
                return Err(ApiError::new(
                    ErrorCode::FailedParseWimXml,
                    format!("Failed to parse WIM XML metadata: {details}"),
                )
                .with_param("details", details));
            }
            _ => {}
        }
    }

    if editions.is_empty() {
        return Err(ApiError::new(
            ErrorCode::NoImageIndices,
            "No image indices found in WIM/ESD metadata.",
        ));
    }
    Ok(editions)
}

#[allow(clippy::permissions_set_readonly_false)]
pub fn clear_readonly_recursive(root: &Path) -> CoreResult<usize> {
    let mut cleared = 0usize;
    let mut stack = vec![root.to_path_buf()];

    while let Some(path) = stack.pop() {
        let meta = fs::symlink_metadata(&path).map_err(|e| {
            ApiError::unknown(format!(
                "Failed to read metadata for '{}': {e}",
                path.display()
            ))
        })?;
        if is_symlink_or_reparse(&meta) {
            continue;
        }
        let mut perms = meta.permissions();
        if perms.readonly() {
            perms.set_readonly(false);
            fs::set_permissions(&path, perms).map_err(|e| {
                ApiError::unknown(format!(
                    "Failed to clear ReadOnly on '{}': {e}",
                    path.display()
                ))
            })?;
            cleared += 1;
        }
        if meta.is_dir() {
            let entries = fs::read_dir(&path).map_err(|e| {
                ApiError::unknown(format!(
                    "Failed to read directory '{}': {e}",
                    path.display()
                ))
            })?;
            for entry in entries.flatten() {
                stack.push(entry.path());
            }
        }
    }

    Ok(cleared)
}

fn should_skip_iso_install_payload(rel_path: &Path) -> bool {
    let mut comps = rel_path.components();
    let Some(first) = comps.next() else {
        return false;
    };
    let Some(second) = comps.next() else {
        return false;
    };
    if comps.next().is_some() {
        return false;
    }
    if !first
        .as_os_str()
        .to_string_lossy()
        .eq_ignore_ascii_case("sources")
    {
        return false;
    }
    let file_lower = second.as_os_str().to_string_lossy().to_ascii_lowercase();
    file_lower == "install.wim"
        || file_lower == "install.esd"
        || is_swm_part_for_stem(&file_lower, "install")
}

fn copy_dir_recursive<C, P>(
    src: &Path,
    dst: &Path,
    skip_install_payload: bool,
    is_cancelled: C,
    mut on_progress: P,
) -> CoreResult<u64>
where
    C: Fn() -> bool,
    P: FnMut(u64),
{
    fs::create_dir_all(dst).map_err(|e| {
        ApiError::unknown(format!(
            "Failed to create directory '{}': {e}",
            dst.display()
        ))
    })?;
    let mut total_files = 0u64;
    let mut copy_buf = vec![0u8; DEFAULT_COPY_BUFFER_SIZE];
    let mut stack = vec![(src.to_path_buf(), dst.to_path_buf(), PathBuf::new())];

    while let Some((cur_src, cur_dst, cur_rel)) = stack.pop() {
        if is_cancelled() {
            return Err(ApiError::cancelled());
        }
        let entries = fs::read_dir(&cur_src).map_err(|e| {
            ApiError::unknown(format!("Failed to list '{}': {e}", cur_src.display()))
        })?;
        for entry in entries {
            if is_cancelled() {
                return Err(ApiError::cancelled());
            }
            let entry =
                entry.map_err(|e| ApiError::unknown(format!("Failed reading dir entry: {e}")))?;
            let file_name = entry.file_name();
            let next_rel = cur_rel.join(&file_name);
            if skip_install_payload && should_skip_iso_install_payload(&next_rel) {
                continue;
            }
            let src_path = entry.path();
            let dst_path = cur_dst.join(&file_name);
            let meta = fs::symlink_metadata(&src_path).map_err(|e| {
                ApiError::unknown(format!(
                    "Failed reading metadata '{}': {e}",
                    src_path.display()
                ))
            })?;
            if is_symlink_or_reparse(&meta) {
                continue;
            }
            if meta.is_dir() {
                fs::create_dir_all(&dst_path).map_err(|e| {
                    ApiError::unknown(format!("Failed creating dir '{}': {e}", dst_path.display()))
                })?;
                stack.push((src_path, dst_path, next_rel));
            } else if meta.is_file() {
                copy_file_cancellable_with_buf(&src_path, &dst_path, &mut copy_buf, &is_cancelled)?;
                total_files += 1;
                if total_files.is_multiple_of(50) {
                    on_progress(total_files);
                }
            }
        }
    }
    on_progress(total_files);
    Ok(total_files)
}

async fn read_wim_xml_with_wimlib(
    wimlib_path: &Path,
    image_path: &Path,
    guard: Option<&ProcessGuard>,
) -> CoreResult<String> {
    let args = vec![
        "info".to_string(),
        image_path.to_string_lossy().to_string(),
        "--xml".to_string(),
    ];
    let out = run_tracked_command_raw(&wimlib_path.to_string_lossy(), &args, None, guard).await?;

    if out.exit_code != 0 {
        let stderr = decode_text_bytes(&out.stderr);
        let details = format!("info failed (code {}): {}", out.exit_code, stderr.trim());
        return Err(ApiError::new(
            ErrorCode::FailedRunWimlib,
            format!("Failed to execute wimlib-imagex: {details}"),
        )
        .with_param("details", details));
    }

    if out.stdout_truncated {
        return Err(ApiError::unknown(
            "wimlib-imagex XML metadata exceeded the 32 MiB capture limit.",
        ));
    }

    Ok(decode_text_bytes(&out.stdout))
}

pub fn escape_ps_single_quoted(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\'' | '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}' => {
                out.push(ch);
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out
}

pub async fn run_powershell_script(script: &str) -> CoreResult<String> {
    run_powershell_script_tracked(script, None).await
}

pub async fn run_powershell_script_tracked(
    script: &str,
    guard: Option<&ProcessGuard>,
) -> CoreResult<String> {
    run_powershell_script_with_env(script, &[], guard).await
}

pub async fn run_powershell_script_with_env(
    script: &str,
    envs: &[(&str, &std::ffi::OsStr)],
    guard: Option<&ProcessGuard>,
) -> CoreResult<String> {
    let ps_path = tokio::task::spawn_blocking(|| find_powershell().path)
        .await
        .map_err(|e| ApiError::unknown(format!("PowerShell lookup task failed: {e}")))?
        .ok_or_else(|| {
            ApiError::unknown("powershell.exe not found in Windows system directory.")
        })?;
    let full_script = format!(
        "[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false); $OutputEncoding = [System.Text.UTF8Encoding]::new($false); {script}"
    );
    let args = vec![
        "-NoLogo".to_string(),
        "-NoProfile".to_string(),
        "-NonInteractive".to_string(),
        "-ExecutionPolicy".to_string(),
        "Bypass".to_string(),
        "-Command".to_string(),
        full_script,
    ];
    let out = run_tracked_command_raw_with_env(&ps_path, &args, None, envs, guard).await?;

    if out.exit_code != 0 {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let stdout = String::from_utf8_lossy(&out.stdout);
        return Err(ApiError::unknown(format!(
            "PowerShell failed (code {}): {} {}",
            out.exit_code,
            stderr.trim(),
            stdout.trim()
        )));
    }

    if out.stdout_truncated {
        return Err(ApiError::unknown(
            "PowerShell output exceeded the 32 MiB capture limit.",
        ));
    }

    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountedIso {
    pub drive_letter: String,
    pub was_already_mounted: bool,
}

pub fn parse_mounted_iso_marker(stdout: &str) -> CoreResult<MountedIso> {
    for line in stdout.lines().rev() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("ISOCRAFT_ISO:")
            && let Some((attached_flag, letter_raw)) = rest.split_once(':')
        {
            let letter = letter_raw.trim();
            let mut chars = letter.chars();
            if let (Some(ch), None) = (chars.next(), chars.next())
                && ch.is_ascii_alphabetic()
                && (attached_flag == "0" || attached_flag == "1")
            {
                return Ok(MountedIso {
                    drive_letter: format!("{}:", ch.to_ascii_uppercase()),
                    was_already_mounted: attached_flag == "1",
                });
            }
        }
    }
    Err(ApiError::unknown(
        "Failed to determine mounted ISO drive letter from PowerShell output.",
    ))
}

enum PreMountIsoState {
    AlreadyMountedWithLetter(String),
    AlreadyMountedNoLetter,
    NotMounted,
}

fn parse_pre_mount_state(stdout: &str) -> PreMountIsoState {
    if let Ok(m) = parse_mounted_iso_marker(stdout) {
        return PreMountIsoState::AlreadyMountedWithLetter(m.drive_letter);
    }
    for line in stdout.lines().rev() {
        if line.trim() == "ISOCRAFT_ISO_ATTACHED:1" {
            return PreMountIsoState::AlreadyMountedNoLetter;
        }
    }
    PreMountIsoState::NotMounted
}

async fn query_pre_mount_iso_state(
    iso_path: &Path,
    guard: Option<&ProcessGuard>,
) -> PreMountIsoState {
    let script = "$p = $env:ISOCRAFT_TARGET_PATH; \
         $existing = Get-DiskImage -ImagePath $p -ErrorAction SilentlyContinue; \
         if ($existing -and $existing.Attached) { \
           $vol = $existing | Get-Volume -ErrorAction SilentlyContinue | Where-Object { $_.DriveLetter } | Select-Object -First 1; \
           if ($vol) { Write-Output (\"ISOCRAFT_ISO:1:\" + $vol.DriveLetter) } \
           else { Write-Output 'ISOCRAFT_ISO_ATTACHED:1' } \
         } else { Write-Output 'ISOCRAFT_ISO_ATTACHED:0' }";
    match run_powershell_script_with_env(
        script,
        &[("ISOCRAFT_TARGET_PATH", iso_path.as_os_str())],
        guard,
    )
    .await
    {
        Ok(out) => parse_pre_mount_state(&out),
        Err(_) => PreMountIsoState::NotMounted,
    }
}

pub async fn mount_iso_drive_letter(
    iso_path: &Path,
    guard: Option<&ProcessGuard>,
) -> CoreResult<MountedIso> {
    let was_already_mounted = match query_pre_mount_iso_state(iso_path, guard).await {
        PreMountIsoState::AlreadyMountedWithLetter(drive_letter) => {
            return Ok(MountedIso {
                drive_letter,
                was_already_mounted: true,
            });
        }
        PreMountIsoState::AlreadyMountedNoLetter => true,
        PreMountIsoState::NotMounted => false,
    };

    if guard.is_some_and(|g| g.is_cancel_requested()) {
        return Err(ApiError::cancelled());
    }

    let script = "$ErrorActionPreference = 'Stop'; \
         $p = $env:ISOCRAFT_TARGET_PATH; \
         $existing = Get-DiskImage -ImagePath $p -ErrorAction SilentlyContinue; \
         $wasAttached = [bool]($existing -and $existing.Attached); \
         if (-not $wasAttached) { $null = Mount-DiskImage -ImagePath $p -PassThru }; \
         $vol = $null; \
         for ($i = 0; $i -lt 25; $i++) { \
           $img = Get-DiskImage -ImagePath $p -ErrorAction SilentlyContinue; \
           if ($img) { $vol = $img | Get-Volume -ErrorAction SilentlyContinue | Where-Object { $_.DriveLetter } | Select-Object -First 1 }; \
           if ($vol) { break }; \
           Start-Sleep -Milliseconds 200 \
         }; \
         if (-not $vol) { if (-not $wasAttached) { Dismount-DiskImage -ImagePath $p -ErrorAction SilentlyContinue | Out-Null }; throw 'Mounted ISO has no drive letter.' }; \
         $flag = if ($wasAttached) { '1' } else { '0' }; \
         Write-Output (\"ISOCRAFT_ISO:\" + $flag + \":\" + $vol.DriveLetter)";

    let out = match run_powershell_script_with_env(
        script,
        &[("ISOCRAFT_TARGET_PATH", iso_path.as_os_str())],
        guard,
    )
    .await
    {
        Ok(o) => o,
        Err(e) => {
            if !was_already_mounted {
                dismount_iso(iso_path).await;
            }
            return Err(e);
        }
    };
    match parse_mounted_iso_marker(&out) {
        Ok(m) => Ok(m),
        Err(e) => {
            if !was_already_mounted {
                dismount_iso(iso_path).await;
            }
            Err(e)
        }
    }
}

pub async fn dismount_iso(iso_path: &Path) {
    let script = "Dismount-DiskImage -ImagePath $env:ISOCRAFT_TARGET_PATH -ErrorAction SilentlyContinue | Out-Null";
    let _ = run_powershell_script_with_env(
        script,
        &[("ISOCRAFT_TARGET_PATH", iso_path.as_os_str())],
        None,
    )
    .await;
}

fn dismount_iso_sync(iso_path: &Path) {
    let Some(ps_path) = find_powershell().path else {
        return;
    };
    let mut cmd = std::process::Command::new(ps_path);
    cmd.args([
        "-NoLogo",
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-Command",
        "Dismount-DiskImage -ImagePath $env:ISOCRAFT_TARGET_PATH -ErrorAction SilentlyContinue | Out-Null",
    ])
    .env("ISOCRAFT_TARGET_PATH", iso_path.as_os_str());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let _ = cmd.output();
}

/// RAII guard for a temporarily mounted ISO image. Guarantees dismount on panic, early return,
/// or dropped async task unless the ISO was already mounted before our operation.
pub struct MountedIsoGuard {
    iso_path: PathBuf,
    drive_letter: String,
    should_dismount: bool,
}

impl MountedIsoGuard {
    pub async fn mount(iso_path: &Path, guard: Option<&ProcessGuard>) -> CoreResult<Self> {
        let mounted = mount_iso_drive_letter(iso_path, guard).await?;
        Ok(Self {
            iso_path: iso_path.to_path_buf(),
            drive_letter: mounted.drive_letter,
            should_dismount: !mounted.was_already_mounted,
        })
    }

    pub fn drive_root(&self) -> PathBuf {
        PathBuf::from(format!("{}\\", self.drive_letter))
    }

    pub fn drive_letter(&self) -> &str {
        &self.drive_letter
    }

    pub fn was_already_mounted(&self) -> bool {
        !self.should_dismount
    }

    pub async fn dismount(mut self) -> bool {
        if self.should_dismount {
            self.should_dismount = false;
            dismount_iso(&self.iso_path).await;
            true
        } else {
            false
        }
    }
}

impl Drop for MountedIsoGuard {
    fn drop(&mut self) {
        if self.should_dismount {
            self.should_dismount = false;
            dismount_iso_sync(&self.iso_path);
        }
    }
}

pub(crate) fn locate_install_image_in_root(root: &Path) -> Option<(PathBuf, &'static str)> {
    let wim = root.join("sources").join("install.wim");
    if wim.is_file() {
        return Some((wim, "wim"));
    }
    let esd = root.join("sources").join("install.esd");
    if esd.is_file() {
        return Some((esd, "esd"));
    }
    None
}

pub async fn inspect_image(
    source_path: &Path,
    wimlib_path: &Path,
    guard: Option<&ProcessGuard>,
) -> CoreResult<ImageInspectionResult> {
    if guard.is_some_and(|g| g.is_cancel_requested()) {
        return Err(ApiError::cancelled());
    }

    let src_check = source_path.to_path_buf();
    let (source_kind, file_name_lower, total_size_bytes) =
        tokio::task::spawn_blocking(move || -> CoreResult<(SourceKind, String, u64)> {
            let path_str = src_check.to_string_lossy().to_string();
            if is_unc_or_device_path(&src_check) {
                return Err(ApiError::new(
                    ErrorCode::SourceSymlinkUnsupported,
                    format!("Source image must be a regular non-symlink file: '{path_str}'"),
                )
                .with_param("path", path_str));
            }

            let meta = fs::symlink_metadata(&src_check).map_err(|_| {
                ApiError::new(
                    ErrorCode::ImageFileNotFound,
                    format!("Image file not found: {path_str}"),
                )
                .with_param("path", &path_str)
            })?;
            if is_symlink_or_reparse(&meta) || !meta.is_file() {
                return Err(ApiError::new(
                    ErrorCode::SourceSymlinkUnsupported,
                    format!("Source image must be a regular non-symlink file: '{path_str}'"),
                )
                .with_param("path", path_str));
            }

            let file_name_lower = src_check
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();

            let ext = src_check
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();

            let source_kind = match ext.as_str() {
                "iso" => SourceKind::Iso,
                "wim" => SourceKind::Wim,
                "esd" => SourceKind::Esd,
                _ => {
                    return Err(ApiError::unknown(format!(
                        "Unsupported image extension '.{ext}'. Expected .iso, .wim, or .esd."
                    )));
                }
            };

            Ok((source_kind, file_name_lower, meta.len()))
        })
        .await
        .map_err(|e| ApiError::unknown(format!("Image metadata inspection task failed: {e}")))??;

    if file_name_lower == "boot.wim" {
        return Ok(ImageInspectionResult {
            source_path: source_path.to_string_lossy().to_string(),
            source_kind,
            install_file_format: "wim".to_string(),
            has_boot_wim: false,
            has_sxs: false,
            total_size_bytes,
            editions: Vec::new(),
            is_valid_win11_client_x64: false,
            blocking_reason: Some("boot_wim".to_string()),
        });
    }

    if source_kind != SourceKind::Iso {
        let xml = read_wim_xml_with_wimlib(wimlib_path, source_path, guard).await?;
        let editions = parse_wim_xml(&xml)?;
        let valid = editions.iter().any(|e| e.is_supported);
        let blocking_reason = if valid {
            None
        } else {
            editions
                .first()
                .and_then(|e| e.rejection_reason.clone())
                .or_else(|| Some("unsupported_image".to_string()))
        };

        return Ok(ImageInspectionResult {
            source_path: source_path.to_string_lossy().to_string(),
            source_kind: source_kind.clone(),
            install_file_format: if source_kind == SourceKind::Esd {
                "esd".to_string()
            } else {
                "wim".to_string()
            },
            has_boot_wim: false,
            has_sxs: false,
            total_size_bytes,
            editions,
            is_valid_win11_client_x64: valid,
            blocking_reason,
        });
    }

    // ISO flow: mount, inspect sources\install.wim / install.esd, always dismount
    let iso_guard = MountedIsoGuard::mount(source_path, guard).await?;
    let drive_root = iso_guard.drive_root();

    let inspect_res: CoreResult<ImageInspectionResult> = async {
        let drive_clone = drive_root.clone();
        let (has_boot_wim, has_sxs, located) = tokio::task::spawn_blocking(move || {
            let has_boot_wim = drive_clone.join("sources").join("boot.wim").is_file();
            let has_sxs = drive_clone.join("sources").join("sxs").is_dir();
            let located = locate_install_image_in_root(&drive_clone);
            (has_boot_wim, has_sxs, located)
        })
        .await
        .map_err(|e| ApiError::unknown(format!("ISO root probe task failed: {e}")))?;

        let Some((install_path, format)) = located else {
            return Ok(ImageInspectionResult {
                source_path: source_path.to_string_lossy().to_string(),
                source_kind: SourceKind::Iso,
                install_file_format: "unknown".to_string(),
                has_boot_wim,
                has_sxs,
                total_size_bytes,
                editions: Vec::new(),
                is_valid_win11_client_x64: false,
                blocking_reason: Some("missing_install_image".to_string()),
            });
        };

        let xml = read_wim_xml_with_wimlib(wimlib_path, &install_path, guard).await?;
        let editions = parse_wim_xml(&xml)?;
        let valid = editions.iter().any(|e| e.is_supported);
        let blocking_reason = if valid {
            None
        } else {
            editions
                .first()
                .and_then(|e| e.rejection_reason.clone())
                .or_else(|| Some("unsupported_image".to_string()))
        };

        Ok(ImageInspectionResult {
            source_path: source_path.to_string_lossy().to_string(),
            source_kind: SourceKind::Iso,
            install_file_format: format.to_string(),
            has_boot_wim,
            has_sxs,
            total_size_bytes,
            editions,
            is_valid_win11_client_x64: valid,
            blocking_reason,
        })
    }
    .await;

    let _ = iso_guard.dismount().await;
    inspect_res
}

async fn reset_iso_root_dir(dest_iso_root: &Path) -> CoreResult<()> {
    let dir = dest_iso_root.to_path_buf();
    tokio::task::spawn_blocking(move || {
        if dir.exists() {
            let _ = clear_readonly_recursive(&dir);
            fs::remove_dir_all(&dir).map_err(|e| {
                ApiError::unknown(format!("Failed cleaning existing iso_root: {e}"))
            })?;
        }
        fs::create_dir_all(&dir)
            .map_err(|e| ApiError::unknown(format!("Failed creating iso_root: {e}")))
    })
    .await
    .map_err(|e| ApiError::unknown(format!("Failed preparing iso_root task: {e}")))?
}

async fn copy_mounted_iso_to_workspace(
    drive_root: &Path,
    dest_iso_root: &Path,
    skip_install_payload: bool,
    guard: Option<&ProcessGuard>,
) -> CoreResult<(u64, usize)> {
    let cancel_flag = guard.map(|g| g.cancel_handle());
    let src = drive_root.to_path_buf();
    let dst = dest_iso_root.to_path_buf();
    tokio::task::spawn_blocking(move || -> CoreResult<(u64, usize)> {
        let copied = copy_dir_recursive(
            &src,
            &dst,
            skip_install_payload,
            || {
                cancel_flag
                    .as_ref()
                    .map(|f| f.load(Ordering::SeqCst))
                    .unwrap_or(false)
            },
            |_| {},
        )?;
        if cancel_flag
            .as_ref()
            .map(|f| f.load(Ordering::SeqCst))
            .unwrap_or(false)
        {
            return Err(ApiError::cancelled());
        }
        let cleared = clear_readonly_recursive(&dst)?;
        Ok((copied, cleared))
    })
    .await
    .map_err(|e| ApiError::unknown(format!("ISO copy task panicked: {e}")))?
}

pub async fn extract_iso_to_workspace<F>(
    iso_path: &Path,
    dest_iso_root: &Path,
    guard: Option<&ProcessGuard>,
    mut on_log: F,
) -> CoreResult<PathBuf>
where
    F: FnMut(&str) + Send,
{
    if let Some(g) = guard
        && g.is_cancel_requested()
    {
        return Err(ApiError::cancelled());
    }

    reset_iso_root_dir(dest_iso_root).await?;

    on_log(&format!("Mounting ISO: {}", iso_path.display()));
    let iso_guard = MountedIsoGuard::mount(iso_path, guard).await?;
    let drive_root = iso_guard.drive_root();

    let copy_result = copy_mounted_iso_to_workspace(&drive_root, dest_iso_root, false, guard).await;

    if iso_guard.dismount().await {
        on_log("ISO dismounted.");
    }

    let (copied_files, cleared_ro) = copy_result?;
    on_log(&format!(
        "Extracted {copied_files} files from ISO (cleared ReadOnly on {cleared_ro} items)."
    ));

    let dest_clone = dest_iso_root.to_path_buf();
    tokio::task::spawn_blocking(move || locate_install_image_in_root(&dest_clone))
        .await
        .map_err(|e| ApiError::unknown(format!("ISO payload probe task failed: {e}")))?
        .map(|(p, _)| p)
        .ok_or_else(|| {
            ApiError::unknown(
                "Extracted ISO does not contain sources\\install.wim or sources\\install.esd",
            )
        })
}

/// Mounts the source ISO once, copies boot/setup files (skipping `sources\install.*` payloads)
/// to `dest_iso_root`, and directly exports `selected_index` from the mounted ISO into `dest_work_wim`
/// before dismounting — avoiding redundant multi-GB disk writes.
#[allow(clippy::too_many_arguments)]
pub async fn extract_iso_and_export_edition<FLog, FExportLog>(
    iso_path: &Path,
    dest_iso_root: &Path,
    wimlib_path: &Path,
    selected_index: u32,
    dest_work_wim: &Path,
    guard: Option<&ProcessGuard>,
    mut on_extract_log: FLog,
    mut on_export_log: FExportLog,
) -> CoreResult<()>
where
    FLog: FnMut(&str) + Send,
    FExportLog: FnMut(&str) + Send,
{
    if guard.is_some_and(|g| g.is_cancel_requested()) {
        return Err(ApiError::cancelled());
    }

    reset_iso_root_dir(dest_iso_root).await?;

    on_extract_log(&format!("Mounting ISO: {}", iso_path.display()));
    let iso_guard = MountedIsoGuard::mount(iso_path, guard).await?;
    let drive_root = iso_guard.drive_root();

    let res: CoreResult<()> = async {
        let (copied_files, cleared_ro) =
            copy_mounted_iso_to_workspace(&drive_root, dest_iso_root, true, guard).await?;

        on_extract_log(&format!(
            "Extracted {copied_files} boot/setup files from ISO (cleared ReadOnly on {cleared_ro} items)."
        ));

        let drive_clone = drive_root.clone();
        let located = tokio::task::spawn_blocking(move || locate_install_image_in_root(&drive_clone))
            .await
            .map_err(|e| ApiError::unknown(format!("ISO payload probe task failed: {e}")))?;

        let Some((src_install, _)) = located else {
            return Err(ApiError::unknown(
                "Extracted ISO does not contain sources\\install.wim or sources\\install.esd",
            ));
        };

        export_single_edition(
            wimlib_path,
            &src_install,
            selected_index,
            dest_work_wim,
            guard,
            |msg| on_export_log(msg),
        )
        .await
    }
    .await;

    if iso_guard.dismount().await {
        on_extract_log("ISO dismounted.");
    }

    res
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_xml(arch: &str, inst_type: &str, build: &str, name: &str) -> String {
        format!(
            r#"<WIM>
  <TOTALBYTES>5000000000</TOTALBYTES>
  <IMAGE INDEX="1">
    <NAME>{name}</NAME>
    <DESCRIPTION>{name}</DESCRIPTION>
    <DISPLAYNAME>{name}</DISPLAYNAME>
    <TOTALBYTES>18000000000</TOTALBYTES>
    <WINDOWS>
      <ARCH>{arch}</ARCH>
      <EDITIONID>Professional</EDITIONID>
      <INSTALLATIONTYPE>{inst_type}</INSTALLATIONTYPE>
      <LANGUAGES>
        <LANGUAGE>en-US</LANGUAGE>
      </LANGUAGES>
      <VERSION>
        <MAJOR>10</MAJOR>
        <MINOR>0</MINOR>
        <BUILD>{build}</BUILD>
        <SPBUILD>1742</SPBUILD>
      </VERSION>
    </WINDOWS>
  </IMAGE>
</WIM>"#
        )
    }

    #[test]
    fn accepts_win11_client_x64() {
        let xml = sample_xml("9", "Client", "26100", "Windows 11 Pro");
        let eds = parse_wim_xml(&xml).unwrap();
        assert_eq!(eds.len(), 1);
        assert!(eds[0].is_supported);
        assert_eq!(eds[0].architecture, "x64");
        assert_eq!(eds[0].build_number, 26100);
        assert_eq!(eds[0].version, "10.0.26100.1742");
        assert_eq!(eds[0].rejection_reason, None);
    }

    #[test]
    fn rejects_win10_build() {
        let xml = sample_xml("9", "Client", "19045", "Windows 10 Pro");
        let eds = parse_wim_xml(&xml).unwrap();
        assert!(!eds[0].is_supported);
        assert_eq!(eds[0].rejection_reason.as_deref(), Some("not_win11"));
    }

    #[test]
    fn rejects_windows_server() {
        let xml = sample_xml("9", "Server", "26100", "Windows Server 2025");
        let eds = parse_wim_xml(&xml).unwrap();
        assert!(!eds[0].is_supported);
        assert_eq!(eds[0].rejection_reason.as_deref(), Some("not_client"));
    }

    #[test]
    fn rejects_arm64_and_x86() {
        let arm = parse_wim_xml(&sample_xml("12", "Client", "26100", "Win11 ARM64")).unwrap();
        assert!(!arm[0].is_supported);
        assert_eq!(arm[0].rejection_reason.as_deref(), Some("not_x64"));

        let x86 = parse_wim_xml(&sample_xml("0", "Client", "22621", "Win11 x86")).unwrap();
        assert!(!x86[0].is_supported);
        assert_eq!(x86[0].rejection_reason.as_deref(), Some("not_x64"));
    }

    #[test]
    fn rejects_winpe_boot_wim() {
        let xml = sample_xml("9", "WindowsPE", "26100", "Microsoft Windows Setup (x64)");
        let eds = parse_wim_xml(&xml).unwrap();
        assert!(!eds[0].is_supported);
        assert_eq!(eds[0].rejection_reason.as_deref(), Some("boot_wim"));
    }

    #[test]
    fn rejects_zero_or_missing_image_index_and_supports_cdata() {
        let zero_idx = r#"<WIM><IMAGE INDEX="0"><NAME>Bad</NAME></IMAGE></WIM>"#;
        assert!(parse_wim_xml(zero_idx).is_err());

        let missing_idx = r#"<WIM><IMAGE><NAME>Missing</NAME></IMAGE></WIM>"#;
        assert!(parse_wim_xml(missing_idx).is_err());

        let cdata_xml = r#"<WIM>
  <IMAGE INDEX="1">
    <NAME><![CDATA[Windows 11 Pro <Custom>]]></NAME>
    <DESCRIPTION><![CDATA[Custom & Edition]]></DESCRIPTION>
    <WINDOWS>
      <ARCH>9</ARCH>
      <EDITIONID>Professional</EDITIONID>
      <INSTALLATIONTYPE>Client</INSTALLATIONTYPE>
      <VERSION><MAJOR>10</MAJOR><MINOR>0</MINOR><BUILD>26100</BUILD><SPBUILD>1742</SPBUILD></VERSION>
    </WINDOWS>
  </IMAGE>
</WIM>"#;
        let eds = parse_wim_xml(cdata_xml).unwrap();
        assert_eq!(eds[0].name, "Windows 11 Pro <Custom>");
        assert_eq!(eds[0].description, "Custom & Edition");
        assert!(eds[0].is_supported);
    }

    #[test]
    fn clears_readonly_attributes_recursively() {
        let dir = std::env::temp_dir().join(format!("w11_ro_test_{}", std::process::id()));
        let sub = dir.join("sub");
        fs::create_dir_all(&sub).unwrap();
        let file = sub.join("test.txt");
        fs::write(&file, b"hello").unwrap();

        let mut perms = fs::metadata(&file).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&file, perms).unwrap();
        assert!(fs::metadata(&file).unwrap().permissions().readonly());

        let count = clear_readonly_recursive(&dir).unwrap();
        assert!(count >= 1);
        assert!(!fs::metadata(&file).unwrap().permissions().readonly());

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn escapes_powershell_single_quoted_paths_with_spaces_apostrophes_and_cyrillic() {
        let escaped = escape_ps_single_quoted(r"D:\Образы\O'Brien's Win11 x64\install.wim");
        assert_eq!(escaped, r"D:\Образы\O''Brien''s Win11 x64\install.wim");

        let unicode_quotes = escape_ps_single_quoted("a\u{2018}b\u{2019}c\u{201A}d\u{201B}e");
        assert_eq!(
            unicode_quotes,
            "a\u{2018}\u{2018}b\u{2019}\u{2019}c\u{201A}\u{201A}d\u{201B}\u{201B}e"
        );
    }

    #[test]
    fn decodes_xml_entities_inside_wim_edition_names() {
        let xml = sample_xml("9", "Client", "26100", "Windows 11 Pro &amp; Workstation");
        let eds = parse_wim_xml(&xml).unwrap();
        assert_eq!(eds[0].name, "Windows 11 Pro & Workstation");
    }

    #[test]
    fn parses_mounted_iso_marker_strictly_and_detects_text_encodings() {
        let m1 = parse_mounted_iso_marker("WARNING: something\nISOCRAFT_ISO:0:f\n").unwrap();
        assert_eq!(m1.drive_letter, "F:");
        assert!(!m1.was_already_mounted);

        let m2 = parse_mounted_iso_marker("ISOCRAFT_ISO:1:G\r\n").unwrap();
        assert_eq!(m2.drive_letter, "G:");
        assert!(m2.was_already_mounted);

        assert!(parse_mounted_iso_marker("Invalid output").is_err());

        // BOM-less UTF-16LE XML (ASCII, pure Cyrillic, and mixed CJK) vs UTF-8 / binary data
        let xml_u16: Vec<u8> = "<WIM>"
            .encode_utf16()
            .flat_map(|u| u.to_le_bytes())
            .collect();
        assert_eq!(decode_text_bytes(&xml_u16), "<WIM>");

        let cyr_u16: Vec<u8> = "Привет, Windows 11!"
            .encode_utf16()
            .flat_map(|u| u.to_le_bytes())
            .collect();
        assert_eq!(decode_text_bytes(&cyr_u16), "Привет, Windows 11!");

        let cjk_xml_u16: Vec<u8> = "<NAME>中文测试版</NAME>"
            .encode_utf16()
            .flat_map(|u| u.to_le_bytes())
            .collect();
        assert_eq!(decode_text_bytes(&cjk_xml_u16), "<NAME>中文测试版</NAME>");

        let utf8_cyr = "Образ Windows 11 Профессиональная".as_bytes();
        assert_eq!(
            decode_text_bytes(utf8_cyr),
            "Образ Windows 11 Профессиональная"
        );

        let cp1251_like = [0xCF, 0xF0, 0xE8, 0xE2, 0xE5, 0xF2];
        assert_eq!(
            decode_text_bytes(&cp1251_like),
            String::from_utf8_lossy(&cp1251_like)
        );

        let binary_stub = [0x01, 0x00, 0x02, 0x00, 0xFF, 0xFF, 0xAA, 0xBB];
        assert_eq!(
            decode_text_bytes(&binary_stub),
            String::from_utf8_lossy(&binary_stub)
        );
    }
}
