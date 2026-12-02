use crate::error::{ApiError, CoreResult, ErrorCode};
use crate::fs_utils::{is_symlink_or_reparse, is_unc_or_device_path, write_file_atomic};
use crate::image::decode_text_bytes;
use chrono::Local;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

const MAX_LOG_ENTRIES: usize = 5000;
pub const MAX_FRONTEND_ERROR_LOG_BYTES: usize = 8 * 1024;

/// Sanitizes an error message and optional React component stack reported from the UI:
/// normalizes line endings, strips ASCII/Unicode control characters (except `\n`),
/// and truncates UTF-8-safely to [`MAX_FRONTEND_ERROR_LOG_BYTES`].
pub fn sanitize_frontend_error_log(message: &str, component_stack: Option<&str>) -> String {
    fn clean_text(input: &str) -> String {
        let mut out = String::with_capacity(input.len().min(MAX_FRONTEND_ERROR_LOG_BYTES));
        let mut prev_cr = false;
        for ch in input.chars() {
            if ch == '\r' {
                out.push('\n');
                prev_cr = true;
                continue;
            }
            if ch == '\n' {
                if !prev_cr {
                    out.push('\n');
                }
                prev_cr = false;
                continue;
            }
            prev_cr = false;
            if ch == '\t' {
                out.push(' ');
            } else if !ch.is_control() {
                out.push(ch);
            }
        }
        out.trim().to_string()
    }

    let clean_msg = clean_text(message);
    let clean_stack = component_stack.map(clean_text).filter(|s| !s.is_empty());

    let mut combined = if clean_msg.is_empty() {
        "Frontend UI error (empty message)".to_string()
    } else {
        format!("Frontend UI error: {clean_msg}")
    };
    if let Some(stack) = clean_stack {
        combined.push_str("\nComponent stack:\n");
        combined.push_str(&stack);
    }

    if combined.len() <= MAX_FRONTEND_ERROR_LOG_BYTES {
        return combined;
    }

    const SUFFIX: &str = " [truncated]";
    let max_prefix = MAX_FRONTEND_ERROR_LOG_BYTES.saturating_sub(SUFFIX.len());
    let cut = combined.floor_char_boundary(max_prefix);
    combined.truncate(cut);
    combined.push_str(SUFFIX);
    combined
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogEntry {
    pub id: u64,
    pub timestamp: String,
    pub level: String,
    pub message: String,
}

pub struct SessionLogger {
    entries: Mutex<VecDeque<LogEntry>>,
    next_id: AtomicU64,
}

impl Default for SessionLogger {
    fn default() -> Self {
        Self::new()
    }
}

fn read_file_tail_bytes(path: &Path, max_bytes: u64) -> std::io::Result<Vec<u8>> {
    let meta = fs::symlink_metadata(path)?;
    if is_symlink_or_reparse(&meta) || !meta.is_file() {
        return Err(std::io::Error::new(
            ErrorKind::InvalidInput,
            "Refusing to read symlink, reparse point, or non-regular file",
        ));
    }

    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    if len <= max_bytes {
        let mut buf = Vec::with_capacity(len.min(max_bytes) as usize);
        file.by_ref().take(max_bytes).read_to_end(&mut buf)?;
        return Ok(buf);
    }

    let mut bom = [0u8; 2];
    let has_utf16_bom = if len >= 2 && file.read_exact(&mut bom).is_ok() {
        bom == [0xFF, 0xFE] || bom == [0xFE, 0xFF]
    } else {
        false
    };

    let mut start = len.saturating_sub(max_bytes);
    if has_utf16_bom && start % 2 != 0 {
        start = start.saturating_add(1).min(len);
    }

    file.seek(SeekFrom::Start(start))?;
    let mut tail = Vec::with_capacity(max_bytes as usize + 2);
    if has_utf16_bom && start >= 2 {
        tail.extend_from_slice(&bom);
    }
    file.by_ref().take(max_bytes).read_to_end(&mut tail)?;
    Ok(tail)
}

impl SessionLogger {
    pub fn new() -> Self {
        Self {
            entries: Mutex::new(VecDeque::new()),
            next_id: AtomicU64::new(1),
        }
    }

    pub fn record(&self, level: &str, message: impl Into<String>) -> LogEntry {
        let entry = LogEntry {
            id: self.next_id.fetch_add(1, Ordering::Relaxed),
            timestamp: Local::now().format("%H:%M:%S").to_string(),
            level: level.to_string(),
            message: message.into(),
        };

        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        while guard.len() >= MAX_LOG_ENTRIES {
            guard.pop_front();
        }
        guard.push_back(entry.clone());

        entry
    }

    pub fn snapshot(&self) -> Vec<LogEntry> {
        let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard.iter().cloned().collect()
    }

    pub fn export_diagnostics(&self, dest_path: &Path, workspace_dir: &Path) -> CoreResult<String> {
        let snapshot = self.snapshot();
        Self::export_diagnostics_from_entries(&snapshot, dest_path, workspace_dir)
    }

    pub fn export_diagnostics_from_entries(
        entries: &[LogEntry],
        dest_path: &Path,
        workspace_dir: &Path,
    ) -> CoreResult<String> {
        let mut report = String::new();
        report.push_str("=== ISOCraft Diagnostic Log ===\n");
        report.push_str(&format!(
            "Generated: {}\n",
            Local::now().format("%Y-%m-%d %H:%M:%S")
        ));
        report.push_str(&format!("Workspace: {}\n\n", workspace_dir.display()));

        report.push_str("--- Application Session Log ---\n");
        for entry in entries {
            report.push_str(&format!(
                "[{}] [{}] {}\n",
                entry.timestamp,
                entry.level.to_uppercase(),
                entry.message
            ));
        }

        let dism_log = workspace_dir.join("dism.log");
        match fs::symlink_metadata(&dism_log) {
            Ok(meta) if is_symlink_or_reparse(&meta) => {
                report.push_str(
                    "\n--- DISM Log ---\n(Skipped reading dism.log: symbolic links and reparse points are not allowed)\n",
                );
            }
            Ok(meta) if meta.is_file() => {
                report.push_str("\n--- DISM Log (tail) ---\n");
                match read_file_tail_bytes(&dism_log, 256_000) {
                    Ok(bytes) => {
                        let content = decode_text_bytes(&bytes);
                        let len = content.len();
                        let tail_start = if len > 256_000 {
                            content.floor_char_boundary(len - 256_000)
                        } else {
                            0
                        };
                        report.push_str(&content[tail_start..]);
                    }
                    Err(e) => {
                        report.push_str(&format!("(Failed to read dism.log: {e})\n"));
                    }
                }
            }
            Ok(_) => {
                report.push_str(
                    "\n--- DISM Log ---\n(Skipped reading dism.log: path is not a regular file)\n",
                );
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                report.push_str("\n--- DISM Log ---\n(No dism.log in current workspace yet)\n");
            }
            Err(e) => {
                report.push_str(&format!(
                    "\n--- DISM Log ---\n(Failed to inspect dism.log: {e})\n"
                ));
            }
        }

        if is_unc_or_device_path(dest_path) {
            let details = format!(
                "UNC network or device path '{}' is not allowed.",
                dest_path.display()
            );
            return Err(ApiError::new(
                ErrorCode::DiagWriteFailed,
                format!("Failed to write diagnostics file: {details}"),
            )
            .with_param("details", details));
        }
        write_file_atomic(dest_path, report.as_bytes()).map_err(|e| {
            ApiError::new(
                ErrorCode::DiagWriteFailed,
                format!("Failed to write diagnostics file: {e}"),
            )
            .with_param("details", e.raw)
        })?;
        Ok(dest_path.to_string_lossy().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logger_records_and_exports_entries() {
        let logger = SessionLogger::new();
        logger.record("info", "stage 1 ready");
        logger.record("warn", "low disk space");

        let snap = logger.snapshot();
        assert_eq!(snap.len(), 2);
        assert_eq!(snap[0].id, 1);
        assert_eq!(snap[1].id, 2);
        assert_eq!(snap[0].level, "info");
        assert_eq!(snap[1].message, "low disk space");
    }

    #[test]
    fn logger_evicts_oldest_entries_above_capacity() {
        let logger = SessionLogger::new();
        for i in 1..=(MAX_LOG_ENTRIES as u64 + 50) {
            logger.record("info", format!("msg-{i}"));
        }
        let snap = logger.snapshot();
        assert_eq!(snap.len(), MAX_LOG_ENTRIES);
        assert_eq!(snap.first().unwrap().id, 51);
        assert_eq!(snap.last().unwrap().id, MAX_LOG_ENTRIES as u64 + 50);
    }

    #[test]
    fn export_diagnostics_handles_non_utf8_dism_log() {
        let dir = std::env::temp_dir().join(format!("w11_diag_test_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let dism_log = dir.join("dism.log");
        let mut raw = b"DISM started\nError bytes: ".to_vec();
        raw.extend_from_slice(&[0xC0, 0xFF, 0xFE, b'\n']);
        fs::write(&dism_log, raw).unwrap();

        let logger = SessionLogger::new();
        logger.record("info", "diag test");
        let dest = dir.join("out.log");
        logger.export_diagnostics(&dest, &dir).unwrap();

        let exported = fs::read_to_string(&dest).unwrap();
        assert!(exported.contains("DISM started"));
        assert!(exported.contains("diag test"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_diagnostics_reads_only_tail_of_large_dism_log() {
        let dir = std::env::temp_dir().join(format!("w11_diag_tail_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let dism_log = dir.join("dism.log");
        let mut large = b"HEAD_MARKER\n".to_vec();
        large.extend(std::iter::repeat_n(b'A', 300_000));
        large.extend_from_slice(b"\nTAIL_MARKER\n");
        fs::write(&dism_log, large).unwrap();

        let logger = SessionLogger::new();
        let dest = dir.join("tail_out.log");
        logger.export_diagnostics(&dest, &dir).unwrap();

        let exported = fs::read_to_string(&dest).unwrap();
        assert!(!exported.contains("HEAD_MARKER"));
        assert!(exported.contains("TAIL_MARKER"));

        let small_tail = read_file_tail_bytes(&dism_log, 64).unwrap();
        assert!(small_tail.len() <= 64);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_file_tail_bytes_and_diagnostics_reject_symlinks() {
        let dir = std::env::temp_dir().join(format!("w11_diag_sym_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let secret = dir.join("secret.txt");
        let dism_log = dir.join("dism.log");
        fs::write(&secret, b"TOP_SECRET_MARKER").unwrap();

        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_file(&secret, &dism_log).is_ok();
        #[cfg(not(windows))]
        let linked = std::os::unix::fs::symlink(&secret, &dism_log).is_ok();

        if linked {
            assert!(read_file_tail_bytes(&dism_log, 1024).is_err());
            let logger = SessionLogger::new();
            let dest = dir.join("diag_sym.log");
            logger.export_diagnostics(&dest, &dir).unwrap();
            let exported = fs::read_to_string(&dest).unwrap();
            assert!(!exported.contains("TOP_SECRET_MARKER"));
            assert!(exported.contains("symbolic links and reparse points are not allowed"));
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sanitize_frontend_error_log_strips_controls_and_caps_8kib_utf8_safely() {
        let msg = "TypeError:\x1b[31m boom\x00\r\nline2\tcol";
        let stack = Some("  at App\x07\r\n  at Root  ");
        let cleaned = sanitize_frontend_error_log(msg, stack);
        assert!(!cleaned.contains('\x1b'));
        assert!(!cleaned.contains('\x00'));
        assert!(!cleaned.contains('\x07'));
        assert!(!cleaned.contains('\r'));
        assert!(cleaned.contains("Frontend UI error: TypeError:[31m boom\nline2 col"));
        assert!(cleaned.contains("Component stack:\nat App\n  at Root"));

        // Multibyte Cyrillic text exceeding 8 KiB must truncate on valid UTF-8 boundary
        let long_msg = "Ошибка_".repeat(2000);
        let truncated = sanitize_frontend_error_log(&long_msg, Some("стек".repeat(500).as_str()));
        assert!(truncated.len() <= MAX_FRONTEND_ERROR_LOG_BYTES);
        assert!(truncated.ends_with(" [truncated]"));
    }
}
