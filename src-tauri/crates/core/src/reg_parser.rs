use crate::error::{ApiError, CoreResult, ErrorCode};
use crate::fs_utils::read_file_bounded;
use crate::image::decode_text_bytes;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::Path;

const MAX_PREVIEW_OPS: usize = 500;
const MAX_REG_FILE_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OfflineHive {
    Software,
    System,
    Default,
    DefaultUser,
    Security,
    Sam,
}

impl OfflineHive {
    pub fn label(self) -> &'static str {
        match self {
            OfflineHive::Software => "SOFTWARE",
            OfflineHive::System => "SYSTEM",
            OfflineHive::Default => "DEFAULT",
            OfflineHive::DefaultUser => "HKCU → Default User",
            OfflineHive::Security => "SECURITY",
            OfflineHive::Sam => "SAM",
        }
    }

    pub fn temp_suffix(self) -> &'static str {
        match self {
            OfflineHive::Software => "SOFTWARE",
            OfflineHive::System => "SYSTEM",
            OfflineHive::Default => "DEFAULT",
            OfflineHive::DefaultUser => "NTUSER",
            OfflineHive::Security => "SECURITY",
            OfflineHive::Sam => "SAM",
        }
    }

    pub fn relative_hive_path(self) -> &'static str {
        match self {
            OfflineHive::Software => r"Windows\System32\config\SOFTWARE",
            OfflineHive::System => r"Windows\System32\config\SYSTEM",
            OfflineHive::Default => r"Windows\System32\config\DEFAULT",
            OfflineHive::DefaultUser => r"Users\Default\NTUSER.DAT",
            OfflineHive::Security => r"Windows\System32\config\SECURITY",
            OfflineHive::Sam => r"Windows\System32\config\SAM",
        }
    }
}

/// Returns true if deleting `resolved_subkey` inside `hive` would destroy a critical root
/// of the offline hive (e.g., hive root, `SOFTWARE\Classes`, `SYSTEM\Select`, `SYSTEM\ControlSetNNN`).
pub fn is_protected_root_delete(hive: OfflineHive, resolved_subkey: &str) -> bool {
    let norm = resolved_subkey.trim_matches('\\').to_ascii_lowercase();
    if norm.is_empty() {
        return true;
    }
    match hive {
        OfflineHive::Software => norm == "classes",
        OfflineHive::System => {
            norm == "select"
                || (norm.starts_with("controlset")
                    && norm.len() == 13
                    && norm[10..].bytes().all(|b| b.is_ascii_digit()))
        }
        _ => false,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegValueData {
    Sz(String),
    Dword(u32),
    Qword(u64),
    ExpandSz(Vec<u8>),
    MultiSz(Vec<u8>),
    Binary(Vec<u8>),
    None(Vec<u8>),
    Raw { reg_type: u32, bytes: Vec<u8> },
}

impl RegValueData {
    pub fn reg_type_id(&self) -> u32 {
        match self {
            RegValueData::None(_) => 0,
            RegValueData::Sz(_) => 1,
            RegValueData::ExpandSz(_) => 2,
            RegValueData::Binary(_) => 3,
            RegValueData::Dword(_) => 4,
            RegValueData::MultiSz(_) => 7,
            RegValueData::Qword(_) => 11,
            RegValueData::Raw { reg_type, .. } => *reg_type,
        }
    }

    pub fn type_name(&self) -> String {
        match self {
            RegValueData::None(_) => "REG_NONE".to_string(),
            RegValueData::Sz(_) => "REG_SZ".to_string(),
            RegValueData::ExpandSz(_) => "REG_EXPAND_SZ".to_string(),
            RegValueData::Binary(_) => "REG_BINARY".to_string(),
            RegValueData::Dword(_) => "REG_DWORD".to_string(),
            RegValueData::MultiSz(_) => "REG_MULTI_SZ".to_string(),
            RegValueData::Qword(_) => "REG_QWORD".to_string(),
            RegValueData::Raw { reg_type, .. } => format!("REG_TYPE({reg_type})"),
        }
    }

    pub fn to_win32_bytes(&self) -> Vec<u8> {
        match self {
            RegValueData::Sz(s) => {
                let mut bytes = Vec::with_capacity((s.len() + 1) * 2);
                for code_unit in s.encode_utf16().chain(std::iter::once(0)) {
                    bytes.extend_from_slice(&code_unit.to_le_bytes());
                }
                bytes
            }
            RegValueData::Dword(v) => v.to_le_bytes().to_vec(),
            RegValueData::Qword(v) => v.to_le_bytes().to_vec(),
            RegValueData::ExpandSz(b)
            | RegValueData::MultiSz(b)
            | RegValueData::Binary(b)
            | RegValueData::None(b)
            | RegValueData::Raw { bytes: b, .. } => b.clone(),
        }
    }

    pub fn preview_string(&self) -> String {
        match self {
            RegValueData::Sz(s) => format!("\"{s}\""),
            RegValueData::Dword(v) => format!("0x{v:08x} ({v})"),
            RegValueData::Qword(v) => format!("0x{v:016x} ({v})"),
            RegValueData::ExpandSz(b) => {
                let decoded = decode_utf16le_z(b);
                format!("\"{decoded}\"")
            }
            RegValueData::MultiSz(b) => {
                let parts = decode_utf16le_multi(b);
                format!("[{}]", parts.join(", "))
            }
            RegValueData::Binary(b)
            | RegValueData::None(b)
            | RegValueData::Raw { bytes: b, .. } => {
                if b.is_empty() {
                    "(empty)".to_string()
                } else {
                    let shown: Vec<String> = b
                        .iter()
                        .take(12)
                        .map(|byte| format!("{byte:02x}"))
                        .collect();
                    if b.len() > 12 {
                        format!("{} ... ({} bytes)", shown.join(" "), b.len())
                    } else {
                        shown.join(" ")
                    }
                }
            }
        }
    }
}

fn decode_utf16le_z(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| u16::from_le_bytes(c))
        .take_while(|&u| u != 0)
        .collect();
    String::from_utf16_lossy(&units)
}

pub(crate) fn decode_utf16le_multi(bytes: &[u8]) -> Vec<String> {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| u16::from_le_bytes(c))
        .collect();
    let mut items = Vec::new();
    let mut start = 0usize;
    for (idx, &u) in units.iter().enumerate() {
        if u == 0 {
            if idx == start {
                return items;
            }
            items.push(String::from_utf16_lossy(&units[start..idx]));
            start = idx + 1;
        }
    }
    if start < units.len() {
        let tail = String::from_utf16_lossy(&units[start..]);
        if !tail.is_empty() {
            items.push(tail);
        }
    }
    items
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParsedOpKind {
    CreateKey,
    DeleteKey,
    SetValue,
    DeleteValue,
}

#[derive(Debug, Clone)]
pub struct ParsedRegOp {
    pub line: usize,
    pub kind: ParsedOpKind,
    pub original_key: String,
    pub hive: OfflineHive,
    pub subkey: String,
    pub uses_current_control_set: bool,
    pub value_name: Option<String>,
    pub value_data: Option<RegValueData>,
}

impl ParsedRegOp {
    pub fn resolved_subkey(&self, control_set_name: &str) -> String {
        if self.uses_current_control_set {
            if self.subkey.is_empty() {
                control_set_name.to_string()
            } else {
                format!("{control_set_name}\\{}", self.subkey)
            }
        } else {
            self.subkey.clone()
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegPreviewOperation {
    pub line: usize,
    pub kind: String,
    pub hive: OfflineHive,
    pub hive_display: String,
    pub target_path: String,
    pub value_name: Option<String>,
    pub value_type: Option<String>,
    pub value_preview: Option<String>,
    pub uses_current_control_set: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegFilePreview {
    pub path: String,
    pub valid: bool,
    pub total_set: usize,
    pub total_delete: usize,
    pub affected_hives: Vec<String>,
    pub operations: Vec<RegPreviewOperation>,
    pub warnings: Vec<ApiError>,
    pub errors: Vec<ApiError>,
}

#[derive(Debug, Clone)]
pub struct ParsedRegFile {
    pub operations: Vec<ParsedRegOp>,
    pub warnings: Vec<ApiError>,
    pub errors: Vec<ApiError>,
}

#[derive(Debug, Clone)]
struct MappedSection {
    original_key: String,
    hive: OfflineHive,
    subkey: String,
    uses_current_control_set: bool,
}

enum KeyMapOutcome {
    Mapped(MappedSection),
    Unsupported(String),
    Invalid(ApiError),
}

fn line_reg_msg(line: usize, inner: ApiError) -> ApiError {
    let raw = format!("Line {line}: {}", inner.raw);
    ApiError::new(ErrorCode::RegLinePrefix, raw)
        .with_param("line", line)
        .with_nested("message", inner)
}

fn split_first_component(path: &str) -> (&str, &str) {
    let trimmed = path.trim_matches('\\');
    match trimmed.find('\\') {
        Some(idx) => (&trimmed[..idx], trimmed[idx + 1..].trim_start_matches('\\')),
        None => (trimmed, ""),
    }
}

fn map_offline_key_path(raw_key: &str) -> KeyMapOutcome {
    if raw_key.contains('\0') {
        return KeyMapOutcome::Invalid(ApiError::new(
            ErrorCode::RegKeyContainsNul,
            "Registry key path contains an embedded NUL character",
        ));
    }
    let trimmed = raw_key.trim();
    if trimmed.is_empty() {
        return KeyMapOutcome::Invalid(ApiError::new(
            ErrorCode::RegEmptyKeyPath,
            "Empty registry key path",
        ));
    }

    let (root, after_root) = split_first_component(trimmed);
    let root_upper = root.to_ascii_uppercase();

    match root_upper.as_str() {
        "HKEY_LOCAL_MACHINE" | "HKLM" => {
            if after_root.is_empty() {
                return KeyMapOutcome::Unsupported(trimmed.to_string());
            }
            let (subhive, tail) = split_first_component(after_root);
            match subhive.to_ascii_uppercase().as_str() {
                "SOFTWARE" => KeyMapOutcome::Mapped(MappedSection {
                    original_key: trimmed.to_string(),
                    hive: OfflineHive::Software,
                    subkey: tail.to_string(),
                    uses_current_control_set: false,
                }),
                "SYSTEM" => {
                    let (first_sys, sys_tail) = split_first_component(tail);
                    if first_sys.eq_ignore_ascii_case("CurrentControlSet") {
                        KeyMapOutcome::Mapped(MappedSection {
                            original_key: trimmed.to_string(),
                            hive: OfflineHive::System,
                            subkey: sys_tail.to_string(),
                            uses_current_control_set: true,
                        })
                    } else {
                        KeyMapOutcome::Mapped(MappedSection {
                            original_key: trimmed.to_string(),
                            hive: OfflineHive::System,
                            subkey: tail.to_string(),
                            uses_current_control_set: false,
                        })
                    }
                }
                "SECURITY" => KeyMapOutcome::Mapped(MappedSection {
                    original_key: trimmed.to_string(),
                    hive: OfflineHive::Security,
                    subkey: tail.to_string(),
                    uses_current_control_set: false,
                }),
                "SAM" => KeyMapOutcome::Mapped(MappedSection {
                    original_key: trimmed.to_string(),
                    hive: OfflineHive::Sam,
                    subkey: tail.to_string(),
                    uses_current_control_set: false,
                }),
                _ => KeyMapOutcome::Unsupported(trimmed.to_string()),
            }
        }
        "HKEY_CURRENT_USER" | "HKCU" => KeyMapOutcome::Mapped(MappedSection {
            original_key: trimmed.to_string(),
            hive: OfflineHive::DefaultUser,
            subkey: after_root.to_string(),
            uses_current_control_set: false,
        }),
        "HKEY_CLASSES_ROOT" | "HKCR" => {
            let subkey = if after_root.is_empty() {
                "Classes".to_string()
            } else {
                format!("Classes\\{after_root}")
            };
            KeyMapOutcome::Mapped(MappedSection {
                original_key: trimmed.to_string(),
                hive: OfflineHive::Software,
                subkey,
                uses_current_control_set: false,
            })
        }
        "HKEY_USERS" | "HKU" => {
            if after_root.is_empty() {
                return KeyMapOutcome::Unsupported(trimmed.to_string());
            }
            let (user_root, tail) = split_first_component(after_root);
            if user_root.eq_ignore_ascii_case(".DEFAULT") {
                KeyMapOutcome::Mapped(MappedSection {
                    original_key: trimmed.to_string(),
                    hive: OfflineHive::Default,
                    subkey: tail.to_string(),
                    uses_current_control_set: false,
                })
            } else {
                KeyMapOutcome::Unsupported(trimmed.to_string())
            }
        }
        "HKEY_CURRENT_CONFIG" | "HKCC" => KeyMapOutcome::Unsupported(trimmed.to_string()),
        _ => KeyMapOutcome::Invalid(ApiError::unknown(format!(
            "Unknown registry root '{root}' in '{trimmed}'"
        ))),
    }
}

fn unescape_reg_string(raw: &str) -> CoreResult<String> {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => {
                    return Err(ApiError::new(
                        ErrorCode::RegDanglingEscape,
                        "Dangling escape '\\' inside quoted string",
                    ));
                }
            }
        } else {
            out.push(ch);
        }
    }
    Ok(out)
}

fn parse_quoted_string_literal(s: &str) -> CoreResult<(String, &str)> {
    if !s.starts_with('"') {
        return Err(ApiError::new(
            ErrorCode::RegExpectedOpeningQuote,
            "Expected opening quote '\"'",
        ));
    }
    let bytes = s.as_bytes();
    let mut idx = 1usize;
    let mut escaped = false;
    while idx < bytes.len() {
        let b = bytes[idx];
        if escaped {
            escaped = false;
            idx += 1;
            continue;
        }
        if b == b'\\' {
            escaped = true;
            idx += 1;
            continue;
        }
        if b == b'"' {
            let inner = &s[1..idx];
            let rest = &s[idx + 1..];
            let unescaped = unescape_reg_string(inner)?;
            return Ok((unescaped, rest));
        }
        idx += 1;
    }
    Err(ApiError::unknown("Unterminated quoted string literal"))
}

fn parse_hex_byte_list(raw: &str) -> CoreResult<Vec<u8>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let mut bytes = Vec::new();
    for part in trimmed.split(',') {
        let token = part.trim();
        if token.is_empty() {
            continue;
        }
        let byte = u8::from_str_radix(token, 16).map_err(|_| {
            ApiError::new(
                ErrorCode::RegInvalidHexByte,
                format!("Invalid hex byte '{token}' in hex list"),
            )
            .with_param("token", token)
        })?;
        bytes.push(byte);
    }
    Ok(bytes)
}

fn cp1252_byte_to_u16(b: u8) -> u16 {
    match b {
        0x80 => 0x20AC,
        0x82 => 0x201A,
        0x83 => 0x0192,
        0x84 => 0x201E,
        0x85 => 0x2026,
        0x86 => 0x2020,
        0x87 => 0x2021,
        0x88 => 0x02C6,
        0x89 => 0x2030,
        0x8A => 0x0160,
        0x8B => 0x2039,
        0x8C => 0x0152,
        0x8E => 0x017D,
        0x91 => 0x2018,
        0x92 => 0x2019,
        0x93 => 0x201C,
        0x94 => 0x201D,
        0x95 => 0x2022,
        0x96 => 0x2013,
        0x97 => 0x2014,
        0x98 => 0x02DC,
        0x99 => 0x2122,
        0x9A => 0x0161,
        0x9B => 0x203A,
        0x9C => 0x0153,
        0x9E => 0x017E,
        0x9F => 0x0178,
        other => u16::from(other),
    }
}

#[cfg(windows)]
mod ansi_win32 {
    use super::cp1252_byte_to_u16;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MultiByteToWideChar(
            code_page: u32,
            dw_flags: u32,
            lp_multi_byte_str: *const u8,
            cb_multi_byte: i32,
            lp_wide_char_str: *mut u16,
            cch_wide_char: i32,
        ) -> i32;
    }

    pub(super) fn decode_ansi_with_codepage(bytes: &[u8], code_page: u32) -> Vec<u16> {
        if bytes.is_empty() {
            return Vec::new();
        }
        if bytes.is_ascii() {
            return bytes.iter().map(|&b| u16::from(b)).collect();
        }
        let Ok(in_len) = i32::try_from(bytes.len()) else {
            return bytes.iter().map(|&b| cp1252_byte_to_u16(b)).collect();
        };
        let required = unsafe {
            MultiByteToWideChar(
                code_page,
                0,
                bytes.as_ptr(),
                in_len,
                std::ptr::null_mut(),
                0,
            )
        };
        if required <= 0 {
            return bytes.iter().map(|&b| cp1252_byte_to_u16(b)).collect();
        }
        let mut out = vec![0u16; required as usize];
        let written = unsafe {
            MultiByteToWideChar(
                code_page,
                0,
                bytes.as_ptr(),
                in_len,
                out.as_mut_ptr(),
                required,
            )
        };
        if written <= 0 {
            return bytes.iter().map(|&b| cp1252_byte_to_u16(b)).collect();
        }
        out.truncate(written as usize);
        out
    }
}

fn decode_ansi_to_utf16(bytes: &[u8]) -> Vec<u16> {
    #[cfg(windows)]
    {
        ansi_win32::decode_ansi_with_codepage(bytes, 0)
    }
    #[cfg(not(windows))]
    {
        bytes.iter().map(|&b| cp1252_byte_to_u16(b)).collect()
    }
}

pub(crate) fn decode_reg_file_bytes(bytes: &[u8]) -> String {
    let has_bom = bytes.starts_with(&[0xFF, 0xFE])
        || bytes.starts_with(&[0xFE, 0xFF])
        || bytes.starts_with(&[0xEF, 0xBB, 0xBF]);
    let sample_len = bytes.len().min(128);
    let looks_like_utf16le_without_bom = sample_len >= 4 && bytes.len().is_multiple_of(2) && {
        let pairs = sample_len / 2;
        let zero_odd = (0..pairs).filter(|&i| bytes[i * 2 + 1] == 0).count();
        let has_ascii_even = (0..pairs).any(|i| bytes[i * 2].is_ascii_graphic());
        has_ascii_even && zero_odd * 4 >= pairs * 3
    };
    if has_bom || looks_like_utf16le_without_bom {
        return decode_text_bytes(bytes);
    }
    if let Ok(utf8) = std::str::from_utf8(bytes) {
        return utf8.to_owned();
    }
    String::from_utf16_lossy(&decode_ansi_to_utf16(bytes))
}

fn encode_ansi_to_utf16le(segment: &[u8], out: &mut Vec<u8>) {
    for cu in decode_ansi_to_utf16(segment) {
        out.extend_from_slice(&cu.to_le_bytes());
    }
}

fn regedit4_bytes_to_utf16le(bytes: &[u8], double_null: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() * 2 + 4);
    if double_null {
        for seg in bytes.split(|&b| b == 0) {
            if seg.is_empty() {
                break;
            }
            encode_ansi_to_utf16le(seg, &mut out);
            out.extend_from_slice(&[0, 0]);
        }
        if out.is_empty() {
            out.extend_from_slice(&[0, 0, 0, 0]);
        } else {
            out.extend_from_slice(&[0, 0]);
        }
    } else {
        let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
        encode_ansi_to_utf16le(&bytes[..end], &mut out);
        out.extend_from_slice(&[0, 0]);
    }
    out
}

fn parse_value_rhs(rhs: &str, is_regedit4: bool) -> CoreResult<Option<RegValueData>> {
    let trimmed = rhs.trim();
    if trimmed == "-" {
        return Ok(None);
    }

    if trimmed.starts_with('"') {
        let (val, rest) = parse_quoted_string_literal(trimmed)?;
        let rest_clean = rest.trim();
        if !rest_clean.is_empty() && !rest_clean.starts_with(';') {
            return Err(ApiError::new(
                ErrorCode::RegUnexpectedTrailingChars,
                format!("Unexpected trailing characters after string value: '{rest_clean}'"),
            )
            .with_param("rest", rest_clean));
        }
        return Ok(Some(RegValueData::Sz(val)));
    }

    let lower = trimmed.to_ascii_lowercase();
    if let Some(hex_str) = lower.strip_prefix("dword:") {
        let clean = hex_str.trim();
        let val = u32::from_str_radix(clean, 16).map_err(|_| {
            ApiError::new(
                ErrorCode::RegInvalidDwordHex,
                format!("Invalid DWORD hex value '{clean}'"),
            )
            .with_param("value", clean)
        })?;
        return Ok(Some(RegValueData::Dword(val)));
    }

    if let Some(hex_body) = lower.strip_prefix("hex:") {
        let bytes = parse_hex_byte_list(hex_body)?;
        return Ok(Some(RegValueData::Binary(bytes)));
    }

    if lower.starts_with("hex(")
        && let Some(close_paren) = trimmed.find("):")
    {
        let type_str = trimmed[4..close_paren].trim();
        let reg_type = u32::from_str_radix(type_str, 16).map_err(|_| {
            ApiError::new(
                ErrorCode::RegInvalidHexType,
                format!("Invalid hex(<type>) specifier '{type_str}'"),
            )
            .with_param("spec", type_str)
        })?;
        let bytes = parse_hex_byte_list(&trimmed[close_paren + 2..])?;
        let data = match reg_type {
            0 => RegValueData::None(bytes),
            1 => {
                if is_regedit4 {
                    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
                    let decoded = String::from_utf16_lossy(&decode_ansi_to_utf16(&bytes[..end]));
                    RegValueData::Sz(decoded)
                } else {
                    if !bytes.len().is_multiple_of(2) {
                        return Err(ApiError::new(
                            ErrorCode::RegSzOddBytes,
                            format!(
                                "REG_SZ (hex(1)) byte count must be even, got {}",
                                bytes.len()
                            ),
                        )
                        .with_param("count", bytes.len()));
                    }
                    RegValueData::Sz(decode_utf16le_z(&bytes))
                }
            }
            2 => {
                if is_regedit4 {
                    RegValueData::ExpandSz(regedit4_bytes_to_utf16le(&bytes, false))
                } else {
                    if !bytes.len().is_multiple_of(2) {
                        return Err(ApiError::new(
                            ErrorCode::RegExpandSzOddBytes,
                            format!(
                                "REG_EXPAND_SZ (hex(2)) byte count must be even, got {}",
                                bytes.len()
                            ),
                        )
                        .with_param("count", bytes.len()));
                    }
                    RegValueData::ExpandSz(bytes)
                }
            }
            3 => RegValueData::Binary(bytes),
            4 => {
                if bytes.len() != 4 {
                    return Err(ApiError::new(
                        ErrorCode::RegDwordByteCount,
                        format!("REG_DWORD (hex(4)) requires 4 bytes, got {}", bytes.len()),
                    )
                    .with_param("count", bytes.len()));
                }
                RegValueData::Dword(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
            }
            6 => {
                return Err(ApiError::new(
                    ErrorCode::RegLinkNotAllowed,
                    "REG_LINK (hex(6)) values are not allowed in offline registry files.",
                ));
            }
            7 => {
                if is_regedit4 {
                    RegValueData::MultiSz(regedit4_bytes_to_utf16le(&bytes, true))
                } else {
                    if !bytes.len().is_multiple_of(2) {
                        return Err(ApiError::new(
                            ErrorCode::RegMultiSzOddBytes,
                            format!(
                                "REG_MULTI_SZ (hex(7)) byte count must be even, got {}",
                                bytes.len()
                            ),
                        )
                        .with_param("count", bytes.len()));
                    }
                    RegValueData::MultiSz(bytes)
                }
            }
            11 => {
                if bytes.len() != 8 {
                    return Err(ApiError::new(
                        ErrorCode::RegQwordByteCount,
                        format!("REG_QWORD (hex(b)) requires 8 bytes, got {}", bytes.len()),
                    )
                    .with_param("count", bytes.len()));
                }
                RegValueData::Qword(u64::from_le_bytes([
                    bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
                ]))
            }
            other => RegValueData::Raw {
                reg_type: other,
                bytes,
            },
        };
        return Ok(Some(data));
    }

    Err(ApiError::new(
        ErrorCode::RegUnsupportedValueSyntax,
        format!("Unsupported registry value syntax: '{trimmed}'"),
    )
    .with_param("syntax", trimmed))
}

fn split_value_lhs_rhs(line: &str) -> CoreResult<(String, &str)> {
    if let Some(after_at) = line.strip_prefix('@') {
        let after_at_trimmed = after_at.trim_start();
        let Some(rhs) = after_at_trimmed.strip_prefix('=') else {
            return Err(ApiError::new(
                ErrorCode::RegExpectedEqualsAfterAt,
                "Expected '=' after '@' default value.",
            ));
        };
        Ok((String::new(), rhs))
    } else if line.starts_with('"') {
        let (name, rest) = parse_quoted_string_literal(line)?;
        let rest_trimmed = rest.trim_start();
        let Some(rhs) = rest_trimmed.strip_prefix('=') else {
            return Err(ApiError::new(
                ErrorCode::RegExpectedEqualsAfterName,
                format!("Expected '=' after value name \"{name}\"."),
            )
            .with_param("name", &name));
        };
        Ok((name, rhs))
    } else {
        Err(ApiError::new(
            ErrorCode::RegInvalidEntry,
            format!("Invalid registry entry '{line}'."),
        )
        .with_param("entry", line))
    }
}

fn is_hex_rhs(rhs: &str) -> bool {
    let lower = rhs.trim_start().to_ascii_lowercase();
    lower.starts_with("hex:") || (lower.starts_with("hex(") && lower.contains("):"))
}

pub fn parse_reg_content(content: &str) -> ParsedRegFile {
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);
    let mut operations = Vec::new();
    let mut warnings = Vec::new();
    let mut errors = Vec::new();

    let raw_lines: Vec<&str> = content.lines().collect();
    let mut idx = 0usize;
    let mut header_seen = false;
    let mut is_regedit4 = false;
    let mut current_section: Option<MappedSection> = None;
    let mut in_unsupported_section = false;

    while idx < raw_lines.len() {
        let start_line_num = idx + 1;
        let line_trimmed = raw_lines[idx].trim();
        idx += 1;

        if line_trimmed.is_empty() || line_trimmed.starts_with(';') {
            continue;
        }

        if !header_seen {
            if line_trimmed.eq_ignore_ascii_case("Windows Registry Editor Version 5.00") {
                header_seen = true;
                is_regedit4 = false;
                continue;
            }
            if line_trimmed.eq_ignore_ascii_case("REGEDIT4") {
                header_seen = true;
                is_regedit4 = true;
                continue;
            }
            errors.push(line_reg_msg(
                start_line_num,
                ApiError::new(
                    ErrorCode::RegMissingHeader,
                    "Missing or unsupported .reg header (expected 'Windows Registry Editor Version 5.00').",
                ),
            ));
            return ParsedRegFile {
                operations,
                warnings,
                errors,
            };
        }

        // Section header [Key] or [-Key]
        if line_trimmed.starts_with('[') {
            if !line_trimmed.ends_with(']') {
                errors.push(line_reg_msg(
                    start_line_num,
                    ApiError::new(
                        ErrorCode::RegUnclosedSection,
                        format!("Unclosed registry section header '{line_trimmed}'."),
                    )
                    .with_param("header", line_trimmed),
                ));
                current_section = None;
                in_unsupported_section = false;
                continue;
            }

            let inner = &line_trimmed[1..line_trimmed.len() - 1];
            let (is_delete, key_str) = if let Some(rest) = inner.strip_prefix('-') {
                (true, rest)
            } else {
                (false, inner)
            };

            match map_offline_key_path(key_str) {
                KeyMapOutcome::Mapped(mapped) => {
                    if is_delete {
                        let resolved = if mapped.uses_current_control_set {
                            if mapped.subkey.is_empty() {
                                "ControlSet001".to_string()
                            } else {
                                format!("ControlSet001\\{}", mapped.subkey)
                            }
                        } else {
                            mapped.subkey.clone()
                        };
                        if is_protected_root_delete(mapped.hive, &resolved) {
                            errors.push(line_reg_msg(
                                start_line_num,
                                ApiError::new(
                                    ErrorCode::RegProtectedRootDelete,
                                    format!(
                                        "Refusing to delete protected root key '{}' in offline hive '{}'.",
                                        mapped.original_key,
                                        mapped.hive.label()
                                    ),
                                )
                                .with_param("key", &mapped.original_key)
                                .with_param("hive", mapped.hive.label()),
                            ));
                            current_section = None;
                            in_unsupported_section = false;
                            continue;
                        }
                    }
                    in_unsupported_section = false;
                    let kind = if is_delete {
                        ParsedOpKind::DeleteKey
                    } else {
                        ParsedOpKind::CreateKey
                    };
                    operations.push(ParsedRegOp {
                        line: start_line_num,
                        kind,
                        original_key: mapped.original_key.clone(),
                        hive: mapped.hive,
                        subkey: mapped.subkey.clone(),
                        uses_current_control_set: mapped.uses_current_control_set,
                        value_name: None,
                        value_data: None,
                    });
                    current_section = if is_delete { None } else { Some(mapped) };
                }
                KeyMapOutcome::Unsupported(raw) => {
                    warnings.push(line_reg_msg(
                        start_line_num,
                        ApiError::new(
                            ErrorCode::RegSkippedUnsupportedRoot,
                            format!("Skipped unsupported offline root '{raw}'."),
                        )
                        .with_param("root", raw),
                    ));
                    current_section = None;
                    in_unsupported_section = true;
                }
                KeyMapOutcome::Invalid(err) => {
                    errors.push(line_reg_msg(start_line_num, err));
                    current_section = None;
                    in_unsupported_section = false;
                }
            }
            continue;
        }

        // Join backslash line continuations strictly for hex value lines
        let should_join_continuations =
            split_value_lhs_rhs(line_trimmed).is_ok_and(|(_, rhs)| is_hex_rhs(rhs));
        let mut logical = line_trimmed.to_string();
        while should_join_continuations && logical.ends_with('\\') && idx < raw_lines.len() {
            logical.pop();
            let cont = raw_lines[idx].trim_start();
            logical.push_str(cont.trim_end());
            idx += 1;
        }

        if in_unsupported_section {
            continue;
        }

        let Some(ref section) = current_section else {
            errors.push(line_reg_msg(
                start_line_num,
                ApiError::new(
                    ErrorCode::RegValueOutsideSection,
                    "Registry value defined outside of any [Key] section.",
                ),
            ));
            continue;
        };

        let (value_name, rhs) = match split_value_lhs_rhs(&logical) {
            Ok(parts) => parts,
            Err(err) => {
                errors.push(line_reg_msg(start_line_num, err));
                continue;
            }
        };

        if value_name.contains('\0') {
            errors.push(line_reg_msg(
                start_line_num,
                ApiError::new(
                    ErrorCode::RegValueNameContainsNul,
                    "Registry value name contains an embedded NUL character.",
                ),
            ));
            continue;
        }

        match parse_value_rhs(rhs, is_regedit4) {
            Ok(Some(data)) => {
                operations.push(ParsedRegOp {
                    line: start_line_num,
                    kind: ParsedOpKind::SetValue,
                    original_key: section.original_key.clone(),
                    hive: section.hive,
                    subkey: section.subkey.clone(),
                    uses_current_control_set: section.uses_current_control_set,
                    value_name: Some(value_name),
                    value_data: Some(data),
                });
            }
            Ok(None) => {
                operations.push(ParsedRegOp {
                    line: start_line_num,
                    kind: ParsedOpKind::DeleteValue,
                    original_key: section.original_key.clone(),
                    hive: section.hive,
                    subkey: section.subkey.clone(),
                    uses_current_control_set: section.uses_current_control_set,
                    value_name: Some(value_name),
                    value_data: None,
                });
            }
            Err(e) => {
                errors.push(line_reg_msg(start_line_num, e));
            }
        }
    }

    if !header_seen && errors.is_empty() {
        errors.push(ApiError::new(
            ErrorCode::RegEmptyOrNoHeader,
            "Registry file is empty or has no valid header.",
        ));
    }

    ParsedRegFile {
        operations,
        warnings,
        errors,
    }
}

pub fn preview_reg_file(path: &Path) -> CoreResult<RegFilePreview> {
    if crate::fs_utils::is_unc_or_device_path(path) {
        let path_str = path.to_string_lossy().to_string();
        return Err(ApiError::new(
            ErrorCode::UncPathNotAllowed,
            format!("UNC network or device paths are not allowed for '{path_str}'."),
        )
        .with_param("path", path_str));
    }
    let bytes = read_file_bounded(path, MAX_REG_FILE_BYTES, true)?;
    let content = decode_reg_file_bytes(&bytes);
    let parsed = parse_reg_content(&content);

    let mut total_set = 0usize;
    let mut total_delete = 0usize;
    let mut hive_labels = BTreeSet::new();
    let mut preview_ops = Vec::new();
    let mut warnings = parsed.warnings;

    for op in &parsed.operations {
        match op.kind {
            ParsedOpKind::CreateKey | ParsedOpKind::SetValue => total_set += 1,
            ParsedOpKind::DeleteKey | ParsedOpKind::DeleteValue => total_delete += 1,
        }

        let hive_display = if op.uses_current_control_set {
            "SYSTEM → ControlSet001".to_string()
        } else {
            op.hive.label().to_string()
        };
        hive_labels.insert(hive_display.clone());

        if preview_ops.len() < MAX_PREVIEW_OPS {
            let kind_str = match op.kind {
                ParsedOpKind::CreateKey => "create_key",
                ParsedOpKind::DeleteKey => "delete_key",
                ParsedOpKind::SetValue => "set_value",
                ParsedOpKind::DeleteValue => "delete_value",
            };
            preview_ops.push(RegPreviewOperation {
                line: op.line,
                kind: kind_str.to_string(),
                hive: op.hive,
                hive_display,
                target_path: op.resolved_subkey("ControlSet001"),
                value_name: op.value_name.clone(),
                value_type: op.value_data.as_ref().map(|d| d.type_name()),
                value_preview: op.value_data.as_ref().map(|d| d.preview_string()),
                uses_current_control_set: op.uses_current_control_set,
            });
        }
    }

    if parsed.operations.len() > MAX_PREVIEW_OPS {
        let total = parsed.operations.len();
        warnings.push(
            ApiError::new(
                ErrorCode::RegPreviewTruncated,
                format!(
                    "Preview truncated to first {MAX_PREVIEW_OPS} operations (total: {total})."
                ),
            )
            .with_param("limit", MAX_PREVIEW_OPS)
            .with_param("total", total),
        );
    }

    Ok(RegFilePreview {
        path: path.to_string_lossy().to_string(),
        valid: parsed.errors.is_empty(),
        total_set,
        total_delete,
        affected_hives: hive_labels.into_iter().collect(),
        operations: preview_ops,
        warnings,
        errors: parsed.errors,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn parses_utf16le_bom_and_all_value_types() {
        let reg_text = "Windows Registry Editor Version 5.00\r\n\
; comment\r\n\
[HKEY_LOCAL_MACHINE\\SOFTWARE\\TestApp]\r\n\
@=\"Default\\\"Val\\\\\"\r\n\
\"DwordVal\"=dword:0000002a\r\n\
\"QwordVal\"=hex(b):01,00,00,00,00,00,00,00\r\n\
\"ExpandVal\"=hex(2):25,00,53,00,\\\r\n  59,00,53,00,25,00,00,00\r\n\
\"MultiVal\"=hex(7):41,00,00,00,\\\r\n  42,00,00,00,00,00\r\n\
\"BinVal\"=hex:de,ad,be,ef\r\n\
\"NoneVal\"=hex(0):01,02\r\n\
\"RemoveMe\"=-\r\n\
@=-\r\n";

        let mut utf16_bytes = vec![0xFFu8, 0xFEu8];
        for cu in reg_text.encode_utf16() {
            utf16_bytes.extend_from_slice(&cu.to_le_bytes());
        }
        let decoded = decode_text_bytes(&utf16_bytes);
        let parsed = parse_reg_content(&decoded);

        assert!(
            parsed.errors.is_empty(),
            "unexpected errors: {:?}",
            parsed.errors
        );
        assert!(parsed.warnings.is_empty());
        assert_eq!(parsed.operations.len(), 10);

        assert_eq!(parsed.operations[0].kind, ParsedOpKind::CreateKey);
        assert_eq!(parsed.operations[0].hive, OfflineHive::Software);
        assert_eq!(parsed.operations[0].subkey, "TestApp");

        assert_eq!(parsed.operations[1].value_name.as_deref(), Some(""));
        assert_eq!(
            parsed.operations[1].value_data,
            Some(RegValueData::Sz("Default\"Val\\".to_string()))
        );
        assert_eq!(
            parsed.operations[2].value_data,
            Some(RegValueData::Dword(42))
        );
        assert_eq!(
            parsed.operations[3].value_data,
            Some(RegValueData::Qword(1))
        );
        assert_eq!(
            parsed.operations[4]
                .value_data
                .as_ref()
                .unwrap()
                .preview_string(),
            "\"%SYS%\""
        );
        assert_eq!(
            parsed.operations[5]
                .value_data
                .as_ref()
                .unwrap()
                .preview_string(),
            "[A, B]"
        );
        assert_eq!(
            parsed.operations[6].value_data,
            Some(RegValueData::Binary(vec![0xde, 0xad, 0xbe, 0xef]))
        );
        assert_eq!(
            parsed.operations[7].value_data,
            Some(RegValueData::None(vec![0x01, 0x02]))
        );
        assert_eq!(parsed.operations[8].kind, ParsedOpKind::DeleteValue);
        assert_eq!(parsed.operations[8].value_name.as_deref(), Some("RemoveMe"));
        assert_eq!(parsed.operations[9].kind, ParsedOpKind::DeleteValue);
        assert_eq!(parsed.operations[9].value_name.as_deref(), Some(""));
    }

    #[test]
    fn remaps_current_control_set_hkcu_hkcr_hku_and_deletions() {
        let reg = "\
Windows Registry Editor Version 5.00
[HKLM\\SYSTEM\\CurrentControlSet\\Services\\DiagTrack]
\"Start\"=dword:00000004
[-HKEY_LOCAL_MACHINE\\SOFTWARE\\Protected\\TrustedKey]
[HKEY_CURRENT_USER\\Software\\MyPref]
\"Theme\"=dword:00000000
[HKCR\\.custom]
@=\"CustomFile\"
[HKU\\.DEFAULT\\Control Panel\\Desktop]
\"WallPaper\"=\"\"
";
        let parsed = parse_reg_content(reg);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);

        let ccs = &parsed.operations[0];
        assert_eq!(ccs.hive, OfflineHive::System);
        assert!(ccs.uses_current_control_set);
        assert_eq!(
            ccs.resolved_subkey("ControlSet001"),
            r"ControlSet001\Services\DiagTrack"
        );
        assert_eq!(
            ccs.resolved_subkey("ControlSet002"),
            r"ControlSet002\Services\DiagTrack"
        );

        let del = &parsed.operations[2];
        assert_eq!(del.kind, ParsedOpKind::DeleteKey);
        assert_eq!(del.hive, OfflineHive::Software);
        assert_eq!(del.subkey, r"Protected\TrustedKey");

        let hkcu = &parsed.operations[3];
        assert_eq!(hkcu.hive, OfflineHive::DefaultUser);
        assert_eq!(hkcu.subkey, r"Software\MyPref");

        let hkcr = &parsed.operations[5];
        assert_eq!(hkcr.hive, OfflineHive::Software);
        assert_eq!(hkcr.subkey, r"Classes\.custom");

        let hku = &parsed.operations[7];
        assert_eq!(hku.hive, OfflineHive::Default);
        assert_eq!(hku.subkey, r"Control Panel\Desktop");
    }

    #[test]
    fn warns_and_skips_unsupported_offline_roots() {
        let reg = "\
Windows Registry Editor Version 5.00
[HKEY_LOCAL_MACHINE\\HARDWARE\\DESCRIPTION\\System]
\"Identifier\"=\"AT/AT COMPATIBLE\"
[HKEY_CURRENT_CONFIG\\System]
\"Foo\"=dword:00000001
[HKEY_USERS\\S-1-5-21-12345\\Software]
\"Bar\"=\"baz\"
[HKEY_LOCAL_MACHINE\\SOFTWARE\\Valid]
\"Ok\"=dword:00000001
";
        let parsed = parse_reg_content(reg);
        assert!(parsed.errors.is_empty());
        assert_eq!(parsed.warnings.len(), 3);
        assert_eq!(parsed.operations.len(), 2);
        assert_eq!(parsed.operations[0].hive, OfflineHive::Software);
        assert_eq!(parsed.operations[0].subkey, "Valid");
    }

    #[test]
    fn reports_syntax_errors_cleanly() {
        let bad_header = "Not a reg file\n[HKLM\\SOFTWARE\\Foo]\n";
        assert!(!parse_reg_content(bad_header).errors.is_empty());

        let bad_types = "\
Windows Registry Editor Version 5.00
[HKLM\\SOFTWARE\\Foo]
\"BadDword\"=dword:zzzz
\"OddExpand\"=hex(2):41,00,42
";
        let p = parse_reg_content(bad_types);
        assert_eq!(p.errors.len(), 2);

        let embedded_nul = "Windows Registry Editor Version 5.00\n\
            [-HKLM\\SOFTWARE\\\0\\Test]\n\
            [HKLM\\SOFTWARE\\Valid]\n\
            \"Bad\0Name\"=dword:00000001\n";
        let p_nul = parse_reg_content(embedded_nul);
        assert_eq!(p_nul.errors.len(), 2);
        assert!(
            !p_nul
                .operations
                .iter()
                .any(|op| op.kind == ParsedOpKind::DeleteKey)
        );
    }

    #[test]
    fn parses_utf16be_utf8_bom_regedit4_and_cyrillic_preview() {
        let dir = std::env::temp_dir().join(format!(
            "isocraft_reg_enc_test_{}_{:?}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();

        let utf16be_text = "Windows Registry Editor Version 5.00\r\n\
[HKEY_LOCAL_MACHINE\\SOFTWARE\\ISOCraft Тест]\r\n\
\"Название\"=\"Сборка Про\"\r\n";
        let mut utf16be_bytes = vec![0xFEu8, 0xFFu8];
        for cu in utf16be_text.encode_utf16() {
            utf16be_bytes.extend_from_slice(&cu.to_be_bytes());
        }
        let be_path = dir.join("utf16be_кириллица.reg");
        fs::write(&be_path, utf16be_bytes).unwrap();
        let preview_be = preview_reg_file(&be_path).unwrap();
        assert!(preview_be.valid, "errors: {:?}", preview_be.errors);
        assert_eq!(preview_be.total_set, 2);
        assert_eq!(
            preview_be.operations[1].value_name.as_deref(),
            Some("Название")
        );

        let utf8_bom_reg4 = "\u{feff}REGEDIT4\r\n\
[HKEY_CURRENT_USER\\Software\\My App]\r\n\
\"Enabled\"=dword:00000001\r\n";
        let reg4_path = dir.join("regedit4.reg");
        fs::write(&reg4_path, utf8_bom_reg4.as_bytes()).unwrap();
        let preview_r4 = preview_reg_file(&reg4_path).unwrap();
        assert!(preview_r4.valid, "errors: {:?}", preview_r4.errors);
        assert_eq!(preview_r4.total_set, 2);
        assert_eq!(preview_r4.operations[0].hive, OfflineHive::DefaultUser);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn converts_regedit4_ansi_expand_and_multi_sz_to_utf16le() {
        let reg = "REGEDIT4\r\n\
[HKEY_LOCAL_MACHINE\\SOFTWARE\\LegacyApp]\r\n\
\"ExpandAnsi\"=hex(2):25,53,59,53,25,00\r\n\
\"MultiAnsi\"=hex(7):41,00,42,00,00\r\n";

        let parsed = parse_reg_content(reg);
        assert!(parsed.errors.is_empty(), "errors: {:?}", parsed.errors);
        assert_eq!(parsed.operations.len(), 3);
        assert_eq!(
            parsed.operations[1]
                .value_data
                .as_ref()
                .unwrap()
                .preview_string(),
            "\"%SYS%\""
        );
        assert_eq!(
            parsed.operations[2]
                .value_data
                .as_ref()
                .unwrap()
                .preview_string(),
            "[A, B]"
        );
    }

    #[test]
    fn preserves_non_quote_backslashes_in_reg_strings() {
        let reg = "Windows Registry Editor Version 5.00\r\n\
[HKEY_LOCAL_MACHINE\\SOFTWARE\\Paths]\r\n\
\"NotePath\"=\"C:\\new\\readme\\temp\"\r\n\
\"RealEscaped\"=\"C:\\\\next\\\\\\\"quoted\\\"\"\r\n";
        let parsed = parse_reg_content(reg);
        assert!(parsed.errors.is_empty(), "errors: {:?}", parsed.errors);
        assert_eq!(
            parsed.operations[1].value_data,
            Some(RegValueData::Sz(r"C:\new\readme\temp".to_string()))
        );
        assert_eq!(
            parsed.operations[2].value_data,
            Some(RegValueData::Sz("C:\\next\\\"quoted\"".to_string()))
        );
    }

    #[test]
    fn rejects_reg_link_hex6_values() {
        let reg = "Windows Registry Editor Version 5.00\r\n\
[HKEY_LOCAL_MACHINE\\SOFTWARE\\LinkTest]\r\n\
\"SymbolicLinkValue\"=hex(6):5c,00,52,00,00,00\r\n";
        let parsed = parse_reg_content(reg);
        assert_eq!(parsed.errors.len(), 1);
        assert!(parsed.errors[0].raw.contains("REG_LINK (hex(6))"));
    }

    #[test]
    fn blocks_protected_root_deletions_and_allows_subkeys() {
        assert!(is_protected_root_delete(OfflineHive::Software, ""));
        assert!(is_protected_root_delete(OfflineHive::Software, "Classes"));
        assert!(is_protected_root_delete(
            OfflineHive::Software,
            "\\classes\\"
        ));
        assert!(is_protected_root_delete(OfflineHive::System, "Select"));
        assert!(is_protected_root_delete(
            OfflineHive::System,
            "ControlSet001"
        ));
        assert!(is_protected_root_delete(
            OfflineHive::System,
            "controlset002"
        ));

        assert!(!is_protected_root_delete(
            OfflineHive::Software,
            r"Classes\MyCustomExt"
        ));
        assert!(!is_protected_root_delete(
            OfflineHive::System,
            r"ControlSet001\Services\Foo"
        ));
        assert!(!is_protected_root_delete(
            OfflineHive::DefaultUser,
            r"Software\MyApp"
        ));
    }

    #[test]
    fn rejects_protected_root_deletions_in_parse_and_preview() {
        let reg = "Windows Registry Editor Version 5.00\r\n\
[-HKLM\\SOFTWARE]\r\n\
[-HKLM\\SOFTWARE\\Classes]\r\n\
[-HKCR]\r\n\
[-HKLM\\SYSTEM\\Select]\r\n\
[-HKLM\\SYSTEM\\ControlSet001]\r\n\
[-HKLM\\SYSTEM\\CurrentControlSet]\r\n\
[-HKCU]\r\n\
[-HKLM\\SOFTWARE\\Classes\\MyCustomExt]\r\n\
[-HKLM\\SYSTEM\\CurrentControlSet\\Services\\Foo]\r\n";

        let parsed = parse_reg_content(reg);
        assert_eq!(parsed.errors.len(), 7, "errors: {:?}", parsed.errors);
        assert!(
            parsed
                .errors
                .iter()
                .all(|e| e.raw.contains("Refusing to delete protected root key"))
        );
        assert_eq!(parsed.operations.len(), 2);
        assert!(
            parsed
                .operations
                .iter()
                .all(|op| op.kind == ParsedOpKind::DeleteKey)
        );

        let dir = std::env::temp_dir().join(format!(
            "isocraft_reg_prot_root_test_{}_{:?}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let reg_path = dir.join("protected_delete.reg");
        fs::write(&reg_path, reg).unwrap();
        let preview = preview_reg_file(&reg_path).unwrap();
        assert!(!preview.valid);
        assert_eq!(preview.errors.len(), 7);
        assert_eq!(preview.total_delete, 2);
        for err in &preview.errors {
            assert_eq!(err.code, ErrorCode::RegLinePrefix);
            let Some(crate::error::ErrorParam::Nested(inner)) = err.params.get("message") else {
                panic!("expected nested message param on preview error: {err:?}");
            };
            assert_eq!(inner.code, ErrorCode::RegProtectedRootDelete);
            assert!(inner.params.contains_key("key"));
            assert!(inner.params.contains_key("hive"));
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn decodes_hex1_reg_sz_for_v5_and_regedit4() {
        let reg_v5 = "Windows Registry Editor Version 5.00\r\n\
[HKEY_LOCAL_MACHINE\\SOFTWARE\\Hex1Test]\r\n\
\"ValidSz\"=hex(1):48,00,69,00,00,00\r\n\
\"EmptySz\"=hex(1):\r\n\
\"OddSz\"=hex(1):41,00,42\r\n";
        let parsed_v5 = parse_reg_content(reg_v5);
        assert_eq!(parsed_v5.errors.len(), 1, "errors: {:?}", parsed_v5.errors);
        assert!(parsed_v5.errors[0].raw.contains("REG_SZ (hex(1))"));
        assert_eq!(
            parsed_v5.operations[1].value_data,
            Some(RegValueData::Sz("Hi".to_string()))
        );
        assert_eq!(
            parsed_v5.operations[2].value_data,
            Some(RegValueData::Sz(String::new()))
        );

        let reg_r4 = "REGEDIT4\r\n\
[HKEY_LOCAL_MACHINE\\SOFTWARE\\Hex1Legacy]\r\n\
\"LegacySz\"=hex(1):48,69,00\r\n";
        let parsed_r4 = parse_reg_content(reg_r4);
        assert!(
            parsed_r4.errors.is_empty(),
            "errors: {:?}",
            parsed_r4.errors
        );
        let sz_data = parsed_r4.operations[1].value_data.as_ref().unwrap();
        assert_eq!(sz_data, &RegValueData::Sz("Hi".to_string()));
        assert_eq!(
            sz_data.to_win32_bytes(),
            vec![0x48, 0x00, 0x69, 0x00, 0x00, 0x00]
        );
    }

    #[test]
    fn converts_non_ascii_ansi_in_regedit4() {
        assert_eq!(cp1252_byte_to_u16(0x80), 0x20AC);
        assert_eq!(cp1252_byte_to_u16(0x96), 0x2013);
        assert_eq!(cp1252_byte_to_u16(0xE9), 0x00E9);

        #[cfg(windows)]
        {
            let cp1251 =
                ansi_win32::decode_ansi_with_codepage(&[0xCF, 0xF0, 0xE8, 0xE2, 0xE5, 0xF2], 1251);
            assert_eq!(String::from_utf16_lossy(&cp1251), "Привет");

            let cp1252 = ansi_win32::decode_ansi_with_codepage(&[0x80, 0x96, 0xE9], 1252);
            assert_eq!(String::from_utf16_lossy(&cp1252), "€–é");
        }

        // Bytes [0xD0, 0x90] are valid 2-byte UTF-8 ('А'), which REGEDIT4 must treat as ANSI, not UTF-8,
        // and [0x80, 0xE9] is invalid UTF-8.
        let expected_sz = String::from_utf16_lossy(&decode_ansi_to_utf16(&[0xD0, 0x90]));
        let expected_multi = String::from_utf16_lossy(&decode_ansi_to_utf16(&[0x80, 0xE9]));
        let reg = "REGEDIT4\r\n\
[HKEY_LOCAL_MACHINE\\SOFTWARE\\AnsiTest]\r\n\
\"Hex1\"=hex(1):d0,90,00\r\n\
\"Hex2\"=hex(2):d0,90,00\r\n\
\"Hex7\"=hex(7):80,e9,00,00\r\n";
        let parsed = parse_reg_content(reg);
        assert!(parsed.errors.is_empty(), "errors: {:?}", parsed.errors);
        assert_eq!(
            parsed.operations[1].value_data,
            Some(RegValueData::Sz(expected_sz.clone()))
        );
        if let Some(RegValueData::ExpandSz(bytes)) = &parsed.operations[2].value_data {
            assert_eq!(decode_utf16le_z(bytes), expected_sz);
        } else {
            panic!("expected ExpandSz");
        }
        if let Some(RegValueData::MultiSz(bytes)) = &parsed.operations[3].value_data {
            assert_eq!(decode_utf16le_multi(bytes), vec![expected_multi]);
        } else {
            panic!("expected MultiSz");
        }

        let raw_ansi =
            b"REGEDIT4\r\n[HKEY_LOCAL_MACHINE\\SOFTWARE\\AnsiFile]\r\n\"Val\"=\"\x80\xE9\"\r\n";
        let decoded = decode_reg_file_bytes(raw_ansi);
        assert!(!decoded.contains('\u{FFFD}'));
        assert!(
            decoded.contains(&String::from_utf16_lossy(&decode_ansi_to_utf16(&[
                0x80, 0xE9
            ])))
        );
    }

    #[test]
    fn stops_multi_sz_decoding_at_double_null() {
        let utf16_with_tail: Vec<u8> = [b'A' as u16, 0, 0, b'B' as u16, 0, 0]
            .iter()
            .flat_map(|cu| cu.to_le_bytes())
            .collect();
        assert_eq!(decode_utf16le_multi(&utf16_with_tail), vec!["A"]);
        assert!(decode_utf16le_multi(&[0, 0, 0, 0, b'X', 0, 0, 0]).is_empty());

        let reg = "REGEDIT4\r\n\
[HKEY_LOCAL_MACHINE\\SOFTWARE\\MultiStop]\r\n\
\"List\"=hex(7):41,00,00,42,00,00\r\n";
        let parsed = parse_reg_content(reg);
        assert!(parsed.errors.is_empty(), "errors: {:?}", parsed.errors);
        assert_eq!(
            parsed.operations[1]
                .value_data
                .as_ref()
                .unwrap()
                .preview_string(),
            "[A]"
        );

        let reg_v5 = "Windows Registry Editor Version 5.00\r\n\
[HKEY_LOCAL_MACHINE\\SOFTWARE\\MultiStopV5]\r\n\
\"List\"=hex(7):41,00,00,00,00,00,42,00,00,00,00,00\r\n";
        let parsed_v5 = parse_reg_content(reg_v5);
        assert!(
            parsed_v5.errors.is_empty(),
            "errors: {:?}",
            parsed_v5.errors
        );
        assert_eq!(
            parsed_v5.operations[1]
                .value_data
                .as_ref()
                .unwrap()
                .preview_string(),
            "[A]"
        );
    }

    #[test]
    fn strips_utf8_bom_on_parse_reg_content_entry() {
        let v5 = "\u{feff}Windows Registry Editor Version 5.00\r\n\
[HKEY_LOCAL_MACHINE\\SOFTWARE\\BomV5]\r\n\
\"K\"=dword:00000001\r\n";
        let parsed_v5 = parse_reg_content(v5);
        assert!(
            parsed_v5.errors.is_empty(),
            "errors: {:?}",
            parsed_v5.errors
        );
        assert_eq!(parsed_v5.operations.len(), 2);

        let r4 = "\u{feff}REGEDIT4\r\n\
[HKEY_LOCAL_MACHINE\\SOFTWARE\\BomR4]\r\n\
\"K\"=dword:00000001\r\n";
        let parsed_r4 = parse_reg_content(r4);
        assert!(
            parsed_r4.errors.is_empty(),
            "errors: {:?}",
            parsed_r4.errors
        );
        assert_eq!(parsed_r4.operations.len(), 2);
    }

    #[test]
    fn limits_backslash_continuations_to_hex_values_only() {
        let reg = "Windows Registry Editor Version 5.00\r\n\
[HKEY_LOCAL_MACHINE\\HARDWARE\\Ignored]\r\n\
\"IgnoredMulti\"=hex:01,02,\\\r\n  03,04\r\n\
\"IgnoredNonHex\"=\"C:\\\" ; comment \\\r\n\
[HKEY_LOCAL_MACHINE\\SOFTWARE\\AfterUnsupported]\r\n\
\"PathWithComment\"=\"C:\\\\\" ; trailing backslash in comment \\\r\n\
\"AfterComment\"=dword:00000001\r\n\
\"BadString\"=\"C:\\\r\n\
\"AfterBadString\"=dword:00000002\r\n\
\"HexMulti\"=hex(2):41,00,\\\r\n  00,00\r\n";

        let parsed = parse_reg_content(reg);
        assert_eq!(parsed.warnings.len(), 1);
        assert_eq!(parsed.errors.len(), 1, "errors: {:?}", parsed.errors);
        assert!(parsed.errors[0].raw.contains("Unterminated quoted string"));

        // CreateKey(AfterUnsupported), PathWithComment, AfterComment, AfterBadString, HexMulti
        assert_eq!(parsed.operations.len(), 5);
        assert_eq!(parsed.operations[0].subkey, "AfterUnsupported");
        assert_eq!(
            parsed.operations[1].value_data,
            Some(RegValueData::Sz(r"C:\".to_string()))
        );
        assert_eq!(
            parsed.operations[2].value_data,
            Some(RegValueData::Dword(1))
        );
        assert_eq!(
            parsed.operations[3].value_data,
            Some(RegValueData::Dword(2))
        );
        assert_eq!(
            parsed.operations[4]
                .value_data
                .as_ref()
                .unwrap()
                .preview_string(),
            "\"A\""
        );
    }

    #[test]
    fn preview_reg_file_rejects_unc_path() {
        let err = preview_reg_file(Path::new(r"\\server\share\tweaks.reg")).unwrap_err();
        assert_eq!(err.code, ErrorCode::UncPathNotAllowed);
    }
}
