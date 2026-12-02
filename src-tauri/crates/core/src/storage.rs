use crate::error::{ApiError, CoreResult, ErrorCode};
use crate::fs_utils::is_symlink_or_reparse;
use crate::settings::validate_workspace_dir;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceStorageStats {
    pub cache_bytes: u64,
    pub cache_files: usize,
    pub downloads_bytes: u64,
    pub downloads_files: usize,
}

fn measure_dir_contents(dir: &Path) -> (u64, usize) {
    let Ok(top_meta) = fs::symlink_metadata(dir) else {
        return (0, 0);
    };
    if is_symlink_or_reparse(&top_meta) || !top_meta.is_dir() {
        return (0, 0);
    }

    let mut total_bytes = 0u64;
    let mut total_files = 0usize;
    let mut stack = vec![dir.to_path_buf()];

    while let Some(cur) = stack.pop() {
        let Ok(entries) = fs::read_dir(&cur) else {
            continue;
        };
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
            } else if meta.is_file() {
                total_bytes = total_bytes.saturating_add(meta.len());
                total_files = total_files.saturating_add(1);
            }
        }
    }

    (total_bytes, total_files)
}

pub fn compute_workspace_storage_stats(workspace_dir: &Path) -> WorkspaceStorageStats {
    let (cache_bytes, cache_files) = measure_dir_contents(&workspace_dir.join("cache"));
    let (downloads_bytes, downloads_files) =
        measure_dir_contents(&workspace_dir.join("downloads").join("updates"));
    WorkspaceStorageStats {
        cache_bytes,
        cache_files,
        downloads_bytes,
        downloads_files,
    }
}

#[allow(clippy::permissions_set_readonly_false)]
fn clear_readonly_if_needed(path: &Path, meta: &fs::Metadata) -> CoreResult<()> {
    let mut perms = meta.permissions();
    if perms.readonly() {
        perms.set_readonly(false);
        fs::set_permissions(path, perms).map_err(|e| {
            ApiError::unknown(format!(
                "Failed clearing ReadOnly on '{}': {e}",
                path.display()
            ))
        })?;
    }
    Ok(())
}

/// Recursively deletes regular files and subdirectories inside `dir`, skipping symlinks/reparse
/// points at every depth, clearing `ReadOnly` before removal, and returning `(freed_bytes, kept_reparse)`.
fn remove_dir_contents_safe(dir: &Path) -> CoreResult<(u64, bool)> {
    let mut freed_bytes = 0u64;
    let mut kept_reparse = false;

    let entries = fs::read_dir(dir).map_err(|e| {
        let path_str = dir.to_string_lossy().to_string();
        ApiError::new(
            ErrorCode::FileReadFolderFailed,
            format!("Failed reading folder '{path_str}': {e}"),
        )
        .with_param("path", path_str)
        .with_param("details", e.to_string())
    })?;
    for entry in entries {
        let entry = entry.map_err(|e| {
            let path_str = dir.to_string_lossy().to_string();
            ApiError::new(
                ErrorCode::FileReadFolderFailed,
                format!("Failed reading entry in '{path_str}': {e}"),
            )
            .with_param("path", path_str)
            .with_param("details", e.to_string())
        })?;
        let child = entry.path();
        let meta = match fs::symlink_metadata(&child) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                let path_str = child.to_string_lossy().to_string();
                return Err(ApiError::new(
                    ErrorCode::FileInspectFailed,
                    format!("Failed inspecting '{path_str}': {e}"),
                )
                .with_param("path", path_str)
                .with_param("details", e.to_string()));
            }
        };

        if is_symlink_or_reparse(&meta) {
            kept_reparse = true;
            continue;
        }

        if meta.is_dir() {
            clear_readonly_if_needed(&child, &meta)?;
            let (sub_freed, sub_kept_reparse) = remove_dir_contents_safe(&child)?;
            freed_bytes = freed_bytes.saturating_add(sub_freed);
            if sub_kept_reparse {
                kept_reparse = true;
            } else {
                fs::remove_dir(&child).map_err(|e| {
                    ApiError::unknown(format!("Failed cleaning '{}': {e}", child.display()))
                })?;
            }
        } else if meta.is_file() {
            let file_len = meta.len();
            clear_readonly_if_needed(&child, &meta)?;
            fs::remove_file(&child).map_err(|e| {
                ApiError::unknown(format!("Failed removing '{}': {e}", child.display()))
            })?;
            freed_bytes = freed_bytes.saturating_add(file_len);
        }
    }

    Ok((freed_bytes, kept_reparse))
}

pub fn clear_workspace_storage(workspace_dir: &Path, target: &str) -> CoreResult<u64> {
    validate_workspace_dir(workspace_dir)?;

    let (ws, is_corrupted) = crate::workspace_state::read_workspace_state_status(workspace_dir);
    if is_corrupted || !ws.active_mounts.is_empty() || !ws.loaded_hives.is_empty() {
        return Err(ApiError::new(
            ErrorCode::CannotClearStorageDirtyWorkspace,
            "Cannot clear workspace storage while mounts or registry hives are active. Run workspace recovery first.",
        ));
    }

    let target_dir = match target {
        "cache" => workspace_dir.join("cache"),
        "downloads" => {
            let dl_root = workspace_dir.join("downloads");
            if let Ok(dl_meta) = fs::symlink_metadata(&dl_root)
                && (is_symlink_or_reparse(&dl_meta) || !dl_meta.is_dir())
            {
                return Ok(0);
            }
            dl_root.join("updates")
        }
        _ => return Err(ApiError::unknown("Unsupported cache target.")),
    };
    let Ok(top_meta) = fs::symlink_metadata(&target_dir) else {
        return Ok(0);
    };
    if is_symlink_or_reparse(&top_meta) || !top_meta.is_dir() {
        return Ok(0);
    }

    let (freed_bytes, _) = remove_dir_contents_safe(&target_dir)?;
    Ok(freed_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_and_clears_workspace_storage_safely() {
        let dir = std::env::temp_dir().join(format!(
            "isocraft_storage_stats_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let cache_dir = dir.join("cache");
        let nested_ro_dir = cache_dir.join("nested_ro");
        let downloads_dir = dir.join("downloads").join("updates");
        fs::create_dir_all(&nested_ro_dir).unwrap();
        fs::create_dir_all(&downloads_dir).unwrap();

        let cat_file = cache_dir.join("catalog_1.json");
        let ro_file = nested_ro_dir.join("ro_item.bin");
        fs::write(&cat_file, b"12345").unwrap();
        fs::write(&ro_file, b"6789").unwrap();

        let mut perms = fs::metadata(&ro_file).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&ro_file, perms).unwrap();

        fs::write(downloads_dir.join("kb123.msu"), b"1234567890").unwrap();

        let stats = compute_workspace_storage_stats(&dir);
        assert_eq!(stats.cache_bytes, 9);
        assert_eq!(stats.cache_files, 2);
        assert_eq!(stats.downloads_bytes, 10);
        assert_eq!(stats.downloads_files, 1);

        assert!(clear_workspace_storage(&dir, "invalid").is_err());

        let freed_cache = clear_workspace_storage(&dir, "cache").unwrap();
        assert_eq!(freed_cache, 9);
        let after_cache = compute_workspace_storage_stats(&dir);
        assert_eq!(after_cache.cache_bytes, 0);
        assert_eq!(after_cache.cache_files, 0);
        assert_eq!(after_cache.downloads_bytes, 10);
        assert_eq!(after_cache.downloads_files, 1);

        let freed_dl = clear_workspace_storage(&dir, "downloads").unwrap();
        assert_eq!(freed_dl, 10);
        assert_eq!(clear_workspace_storage(&dir, "downloads").unwrap(), 0);

        // Dirty workspace must block storage clearing
        fs::write(
            dir.join("workspace_state.json"),
            r#"{"activeMounts":["C:\\mount"],"loadedHives":[],"updatedAt":"now"}"#,
        )
        .unwrap();
        assert!(clear_workspace_storage(&dir, "cache").is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn clear_workspace_storage_skips_reparse_junction_and_counts_only_removed_files() {
        let dir = std::env::temp_dir().join(format!(
            "isocraft_storage_junction_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let cache_dir = dir.join("cache");
        let outside_dir = dir.join("outside_keep");
        fs::create_dir_all(&cache_dir).unwrap();
        fs::create_dir_all(&outside_dir).unwrap();

        fs::write(cache_dir.join("regular.bin"), b"1234567").unwrap();
        let outside_file = outside_dir.join("keep.bin");
        fs::write(&outside_file, b"keep-me").unwrap();

        let junction = cache_dir.join("sub").join("escape_link");
        fs::create_dir_all(junction.parent().unwrap()).unwrap();
        let mklink_ok = std::process::Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                &junction.to_string_lossy(),
                &outside_dir.to_string_lossy(),
            ])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);

        if mklink_ok {
            let freed = clear_workspace_storage(&dir, "cache").unwrap();
            assert_eq!(freed, 7);
            assert!(outside_file.exists());
            let _ = fs::remove_dir(&junction);
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
