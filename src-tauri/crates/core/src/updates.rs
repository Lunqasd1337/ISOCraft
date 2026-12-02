use crate::dism::run_dism_command;
use crate::error::{ApiError, CoreResult, ErrorCode};
use crate::fs_utils::{is_symlink_or_reparse, is_unc_or_device_path};
use crate::process::ProcessGuard;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

pub(crate) const MAX_DISM_CMDLINE_CHARS: usize = 30_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateQueueItem {
    pub path: String,
    pub is_directory: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateScanInfo {
    pub path: String,
    pub is_directory: bool,
    pub kind: String,
    pub package_count: usize,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UpdatesBuildPlan {
    pub items: Vec<UpdateQueueItem>,
    pub run_component_cleanup: bool,
    pub cleanup_reset_base: bool,
}

pub(crate) fn is_update_file(path: &Path) -> Option<&'static str> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())?;
    match ext.as_str() {
        "msu" => Some("msu"),
        "cab" => Some("cab"),
        _ => None,
    }
}

pub fn inspect_update_path(path: &Path) -> CoreResult<UpdateScanInfo> {
    let path_str = path.to_string_lossy().to_string();
    if is_unc_or_device_path(path) {
        return Err(ApiError::new(
            ErrorCode::UncPathNotAllowed,
            format!("UNC network or device paths are not allowed for '{path_str}'."),
        )
        .with_param("path", path_str));
    }
    let top_meta = fs::symlink_metadata(path).map_err(|_| {
        ApiError::new(
            ErrorCode::UpdatePathNotFound,
            format!("Update path does not exist: {path_str}"),
        )
        .with_param("path", &path_str)
    })?;
    if is_symlink_or_reparse(&top_meta) {
        return Err(ApiError::new(
            ErrorCode::UpdateSymlinkUnsupported,
            format!("Symbolic links and junctions are not supported for update paths: {path_str}"),
        )
        .with_param("path", path_str));
    }

    if top_meta.is_file() {
        let kind = is_update_file(path).ok_or_else(|| {
            ApiError::new(
                ErrorCode::UpdateUnsupportedFile,
                format!("Unsupported update file '{path_str}'. Expected .msu or .cab."),
            )
            .with_param("path", &path_str)
        })?;
        let total_bytes = top_meta.len();
        return Ok(UpdateScanInfo {
            path: path_str,
            is_directory: false,
            kind: kind.to_string(),
            package_count: 1,
            total_bytes,
        });
    }

    if top_meta.is_dir() {
        let mut package_count = 0usize;
        let mut total_bytes = 0u64;
        let mut stack: Vec<PathBuf> = vec![path.to_path_buf()];

        while let Some(dir) = stack.pop() {
            let entries = fs::read_dir(&dir).map_err(|e| {
                ApiError::new(
                    ErrorCode::UpdateReadFolderFailed,
                    format!("Failed reading update folder '{}': {e}", dir.display()),
                )
                .with_param("path", dir.to_string_lossy().to_string())
                .with_param("details", e.to_string())
            })?;
            for entry in entries.flatten() {
                let child = entry.path();
                let Ok(meta) = fs::symlink_metadata(&child) else {
                    continue;
                };
                if is_symlink_or_reparse(&meta) {
                    continue;
                }
                if meta.is_dir() {
                    stack.push(child);
                } else if meta.is_file() && is_update_file(&child).is_some() {
                    package_count += 1;
                    total_bytes += meta.len();
                }
            }
        }

        if package_count == 0 {
            return Err(ApiError::new(
                ErrorCode::UpdateNoPackagesFound,
                "Selected folder contains no .msu or .cab update packages.",
            ));
        }

        return Ok(UpdateScanInfo {
            path: path_str,
            is_directory: true,
            kind: "folder".to_string(),
            package_count,
            total_bytes,
        });
    }

    Err(ApiError::unknown(format!(
        "Invalid update path: {path_str}"
    )))
}

pub fn build_add_packages_args(
    mount_dir: &Path,
    log_path: &Path,
    package_paths: &[&Path],
) -> Vec<String> {
    let mut args = vec![
        "/English".to_string(),
        format!("/LogPath:{}", log_path.display()),
        format!("/Image:{}", mount_dir.display()),
        "/Add-Package".to_string(),
    ];

    for pkg in package_paths {
        args.push(format!("/PackagePath:{}", pkg.display()));
    }
    args
}

pub fn explain_dism_update_error(exit_code: i32, stdout: &str, stderr: &str) -> Option<ErrorCode> {
    let hex_code = format!("0x{:08x}", exit_code as u32);
    let combined = format!("{stdout}\n{stderr}\n{hex_code}").to_ascii_lowercase();

    if combined.contains("0x800f0993")
        || combined.contains("0x80073712")
        || combined.contains("0x800f0988")
        || combined.contains("0x800f0982")
    {
        return Some(ErrorCode::DismHintCheckpoint);
    }

    if combined.contains("0x800f081e") {
        return Some(ErrorCode::DismHintNotApplicable);
    }

    if combined.contains("0x800f0823") {
        return Some(ErrorCode::DismHintSsuRequired);
    }

    if combined.contains("0x800f0806") {
        return Some(ErrorCode::DismHintPendingCbs);
    }

    None
}

fn dism_hint_raw(code: ErrorCode) -> &'static str {
    match code {
        ErrorCode::DismHintCheckpoint => {
            "Windows 11 24H2+ Checkpoint Cumulative Update prerequisite missing (0x800f0993 / 0x80073712): place the baseline Checkpoint .msu and target cumulative .msu in the same folder or queue them together so DISM can resolve the update chain."
        }
        ErrorCode::DismHintNotApplicable => {
            "Update package is not applicable to this Windows 11 image (0x800f081e): verify build, edition, and x64 architecture."
        }
        ErrorCode::DismHintSsuRequired => {
            "Update package requires a newer Servicing Stack Update (SSU) to be integrated first (0x800f0823)."
        }
        ErrorCode::DismHintPendingCbs => {
            "The offline image has pending CBS servicing operations (0x800f0806) that will complete on first boot."
        }
        _ => "",
    }
}

pub fn is_dism_pending_error(exit_code: i32, stdout: &str, stderr: &str) -> bool {
    let hex_code = format!("0x{:08x}", exit_code as u32);
    let combined = format!("{stdout}\n{stderr}\n{hex_code}").to_ascii_lowercase();
    combined.contains("0x800f0806")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum UpdateExecutionBatch {
    Folder(PathBuf),
    Files(Vec<PathBuf>),
}

fn estimated_arg_utf16_len(arg: &str) -> usize {
    arg.encode_utf16().count().saturating_add(3)
}

pub(crate) fn plan_update_batches(
    dism_path: &Path,
    mount_dir: &Path,
    log_path: &Path,
    items: &[UpdateQueueItem],
    max_cmdline_chars: usize,
) -> Vec<UpdateExecutionBatch> {
    let base_len = dism_path
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .count()
        .saturating_add(3)
        + estimated_arg_utf16_len("/English")
        + estimated_arg_utf16_len(&format!("/LogPath:{}", log_path.display()))
        + estimated_arg_utf16_len(&format!("/Image:{}", mount_dir.display()))
        + estimated_arg_utf16_len("/Add-Package");

    let mut batches = Vec::new();
    let mut current_files: Vec<PathBuf> = Vec::new();
    let mut current_len = base_len;

    for item in items {
        let trimmed = item.path.trim();
        if trimmed.is_empty() {
            continue;
        }
        let p = PathBuf::from(trimmed);
        if item.is_directory {
            if !current_files.is_empty() {
                batches.push(UpdateExecutionBatch::Files(std::mem::take(
                    &mut current_files,
                )));
                current_len = base_len;
            }
            batches.push(UpdateExecutionBatch::Folder(p));
        } else {
            let arg_len = estimated_arg_utf16_len(&format!("/PackagePath:{trimmed}"));
            if !current_files.is_empty() && current_len.saturating_add(arg_len) > max_cmdline_chars
            {
                batches.push(UpdateExecutionBatch::Files(std::mem::take(
                    &mut current_files,
                )));
                current_len = base_len;
            }
            current_files.push(p);
            current_len = current_len.saturating_add(arg_len);
        }
    }

    if !current_files.is_empty() {
        batches.push(UpdateExecutionBatch::Files(current_files));
    }

    batches
}

pub async fn apply_updates<F>(
    dism_path: &Path,
    mount_dir: &Path,
    log_path: &Path,
    items: &[UpdateQueueItem],
    guard: Option<&ProcessGuard>,
    mut on_log: F,
) -> CoreResult<()>
where
    F: FnMut(&str) + Send,
{
    let batches = plan_update_batches(
        dism_path,
        mount_dir,
        log_path,
        items,
        MAX_DISM_CMDLINE_CHARS,
    );

    for batch in batches {
        if guard.is_some_and(|g| g.is_cancel_requested()) {
            return Err(ApiError::cancelled());
        }

        match batch {
            UpdateExecutionBatch::Folder(dir_path) => {
                let args = build_add_packages_args(mount_dir, log_path, &[dir_path.as_path()]);
                on_log(&format!(
                    "Integrating update folder (DISM resolves Checkpoint CU chain): {}",
                    dir_path.display()
                ));

                let out = run_dism_command(dism_path, &args, guard, |l| on_log(l)).await?;

                if out.exit_code != 0 {
                    let hint = explain_dism_update_error(out.exit_code, &out.stdout, &out.stderr);
                    let mut msg = format!(
                        "Failed integrating update folder '{}' (exit {}): {} {}",
                        dir_path.display(),
                        out.exit_code,
                        out.stdout.trim(),
                        out.stderr.trim()
                    );
                    if let Some(h) = hint {
                        msg.push_str(&format!("\nHint: {}", dism_hint_raw(h)));
                    }
                    return Err(ApiError::unknown(msg).with_opt_hint(hint));
                }
            }
            UpdateExecutionBatch::Files(file_paths) => {
                let path_refs: Vec<&Path> = file_paths.iter().map(PathBuf::as_path).collect();
                let args = build_add_packages_args(mount_dir, log_path, &path_refs);
                on_log(&format!(
                    "Integrating {} update package(s) in batched DISM call...",
                    path_refs.len()
                ));

                let out = run_dism_command(dism_path, &args, guard, |l| on_log(l)).await?;

                if out.exit_code != 0 {
                    let hint = explain_dism_update_error(out.exit_code, &out.stdout, &out.stderr);
                    let mut msg = format!(
                        "Failed integrating update packages (exit {}): {} {}",
                        out.exit_code,
                        out.stdout.trim(),
                        out.stderr.trim()
                    );
                    if let Some(h) = hint {
                        msg.push_str(&format!("\nHint: {}", dism_hint_raw(h)));
                    }
                    return Err(ApiError::unknown(msg).with_opt_hint(hint));
                }
            }
        }
    }

    Ok(())
}

pub fn build_component_cleanup_args(
    mount_dir: &Path,
    log_path: &Path,
    reset_base: bool,
) -> Vec<String> {
    let mut args = vec![
        "/English".to_string(),
        format!("/LogPath:{}", log_path.display()),
        format!("/Image:{}", mount_dir.display()),
        "/Cleanup-Image".to_string(),
        "/StartComponentCleanup".to_string(),
    ];
    if reset_base {
        args.push("/ResetBase".to_string());
    }
    args
}

pub async fn run_component_cleanup<F>(
    dism_path: &Path,
    mount_dir: &Path,
    log_path: &Path,
    reset_base: bool,
    guard: Option<&ProcessGuard>,
    mut on_log: F,
) -> CoreResult<bool>
where
    F: FnMut(&str) + Send,
{
    let args = build_component_cleanup_args(mount_dir, log_path, reset_base);
    on_log(&format!(
        "Running DISM /StartComponentCleanup (reset_base={reset_base})..."
    ));

    let out = run_dism_command(dism_path, &args, guard, |l| on_log(l)).await?;

    if out.exit_code != 0 {
        if is_dism_pending_error(out.exit_code, &out.stdout, &out.stderr) {
            return Ok(false);
        }
        return Err(ApiError::unknown(format!(
            "DISM /StartComponentCleanup failed (exit {}): {} {}",
            out.exit_code,
            out.stdout.trim(),
            out.stderr.trim()
        )));
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspects_update_folder_and_rejects_empty() {
        let base = std::env::temp_dir().join(format!("w11_upd_test_{}", std::process::id()));
        let sub = base.join("nested");
        let empty = base.join("empty");
        fs::create_dir_all(&sub).unwrap();
        fs::create_dir_all(&empty).unwrap();

        fs::write(base.join("checkpoint.msu"), b"12345").unwrap();
        fs::write(sub.join("ssu.cab"), b"123").unwrap();
        fs::write(base.join("notes.txt"), b"ignore me").unwrap();

        let info = inspect_update_path(&base).unwrap();
        assert!(info.is_directory);
        assert_eq!(info.kind, "folder");
        assert_eq!(info.package_count, 2);
        assert_eq!(info.total_bytes, 8);

        let empty_err = inspect_update_path(&empty).unwrap_err();
        assert_eq!(empty_err.code, ErrorCode::UpdateNoPackagesFound);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn builds_add_packages_args_for_folder_and_batch() {
        let mount = Path::new(r"C:\work\mount");
        let log = Path::new(r"C:\work\dism.log");

        let single = build_add_packages_args(mount, log, &[Path::new(r"C:\upd\24h2")]);
        assert!(single.contains(&"/Add-Package".to_string()));
        assert!(single.contains(&r"/PackagePath:C:\upd\24h2".to_string()));

        let batch = build_add_packages_args(
            mount,
            log,
            &[Path::new(r"C:\upd\ckpt.msu"), Path::new(r"C:\upd\lcu.msu")],
        );
        assert!(batch.contains(&r"/PackagePath:C:\upd\ckpt.msu".to_string()));
        assert!(batch.contains(&r"/PackagePath:C:\upd\lcu.msu".to_string()));
    }

    #[test]
    fn explains_known_dism_update_errors() {
        let h1 = explain_dism_update_error(-2146498157, "Error: 0x800f0993", "");
        assert_eq!(h1, Some(ErrorCode::DismHintCheckpoint));

        let h2 = explain_dism_update_error(1, "", "HRESULT 0x80073712 missing file");
        assert_eq!(h2, Some(ErrorCode::DismHintCheckpoint));

        let h3 = explain_dism_update_error(-2146498530, "", "");
        assert_eq!(h3, Some(ErrorCode::DismHintNotApplicable));
    }

    #[test]
    fn builds_component_cleanup_args_with_safe_default() {
        let mount = Path::new(r"C:\work\mount");
        let log = Path::new(r"C:\work\dism.log");

        let safe = build_component_cleanup_args(mount, log, false);
        assert!(safe.contains(&"/StartComponentCleanup".to_string()));
        assert!(!safe.contains(&"/ResetBase".to_string()));

        let reset = build_component_cleanup_args(mount, log, true);
        assert!(reset.contains(&"/StartComponentCleanup".to_string()));
        assert!(reset.contains(&"/ResetBase".to_string()));
    }

    #[test]
    fn detects_pending_operations_error_0x800f0806() {
        assert!(is_dism_pending_error(-2146498554, "", ""));
        assert!(is_dism_pending_error(1, "Error: 0x800f0806", ""));
        assert!(!is_dism_pending_error(
            0,
            "The operation completed successfully.",
            ""
        ));
    }

    #[test]
    fn builds_update_args_with_spaces_and_cyrillic() {
        let mount = Path::new(r"C:\Работа с Win11\mount dir");
        let log = Path::new(r"C:\Работа с Win11\dism.log");
        let pkg1 = Path::new(r"D:\Обновления 24H2\Checkpoint\kb_ckpt.msu");
        let pkg2 = Path::new(r"D:\Обновления 24H2\Cumulative\kb_cu.msu");

        let args = build_add_packages_args(mount, log, &[pkg1, pkg2]);
        assert!(args.contains(&r"/Image:C:\Работа с Win11\mount dir".to_string()));
        assert!(args.contains(&r"/LogPath:C:\Работа с Win11\dism.log".to_string()));
        assert!(
            args.contains(&r"/PackagePath:D:\Обновления 24H2\Checkpoint\kb_ckpt.msu".to_string())
        );
        assert!(
            args.contains(&r"/PackagePath:D:\Обновления 24H2\Cumulative\kb_cu.msu".to_string())
        );
    }

    #[test]
    fn preserves_queue_order_and_splits_file_batches_under_cmdline_limit() {
        let dism = Path::new(r"C:\Windows\System32\dism.exe");
        let mount = Path::new(r"C:\work\mount");
        let log = Path::new(r"C:\work\dism.log");

        let items = vec![
            UpdateQueueItem {
                path: r"  C:\upd\ssu.cab  ".to_string(),
                is_directory: false,
            },
            UpdateQueueItem {
                path: r"C:\upd\ckpt_dir".to_string(),
                is_directory: true,
            },
            UpdateQueueItem {
                path: r"C:\upd\cu1.msu".to_string(),
                is_directory: false,
            },
            UpdateQueueItem {
                path: r"C:\upd\cu2.msu".to_string(),
                is_directory: false,
            },
            UpdateQueueItem {
                path: r"C:\upd\dotnet.msu".to_string(),
                is_directory: false,
            },
            UpdateQueueItem {
                path: r"C:\upd\final_dir".to_string(),
                is_directory: true,
            },
        ];

        let batches = plan_update_batches(dism, mount, log, &items, MAX_DISM_CMDLINE_CHARS);
        assert_eq!(
            batches,
            vec![
                UpdateExecutionBatch::Files(vec![PathBuf::from(r"C:\upd\ssu.cab")]),
                UpdateExecutionBatch::Folder(PathBuf::from(r"C:\upd\ckpt_dir")),
                UpdateExecutionBatch::Files(vec![
                    PathBuf::from(r"C:\upd\cu1.msu"),
                    PathBuf::from(r"C:\upd\cu2.msu"),
                    PathBuf::from(r"C:\upd\dotnet.msu"),
                ]),
                UpdateExecutionBatch::Folder(PathBuf::from(r"C:\upd\final_dir")),
            ]
        );

        let many_files: Vec<UpdateQueueItem> = (0..300)
            .map(|i| UpdateQueueItem {
                path: format!(
                    r"C:\VeryLongUpdatesDirectoryName\Windows11_24H2\CumulativeUpdate_Package_{i:04}_amd64_KB5044284.msu"
                ),
                is_directory: false,
            })
            .collect();
        let split = plan_update_batches(dism, mount, log, &many_files, MAX_DISM_CMDLINE_CHARS);
        assert!(split.len() >= 2);
        let flattened: Vec<PathBuf> = split
            .iter()
            .flat_map(|b| match b {
                UpdateExecutionBatch::Files(v) => v.clone(),
                UpdateExecutionBatch::Folder(p) => vec![p.clone()],
            })
            .collect();
        assert_eq!(flattened.len(), 300);
        for b in &split {
            if let UpdateExecutionBatch::Files(paths) = b {
                let refs: Vec<&Path> = paths.iter().map(PathBuf::as_path).collect();
                let args = build_add_packages_args(mount, log, &refs);
                let total_chars: usize = dism.to_string_lossy().encode_utf16().count()
                    + 3
                    + args
                        .iter()
                        .map(|a| a.encode_utf16().count() + 3)
                        .sum::<usize>();
                assert!(total_chars <= MAX_DISM_CMDLINE_CHARS);
            }
        }
    }

    #[test]
    fn inspect_update_path_rejects_unc_path() {
        let err = inspect_update_path(Path::new(r"\\server\share\kb.msu")).unwrap_err();
        assert_eq!(err.code, ErrorCode::UncPathNotAllowed);
    }
}
