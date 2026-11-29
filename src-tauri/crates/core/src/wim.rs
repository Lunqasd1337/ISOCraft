use crate::fs_utils::copy_file_cancellable;
use crate::image::run_wimlib_command;
use crate::process::{ProcessGuard, run_tracked_command};
use crate::workspace_state::{
    is_mount_registered_in_state, query_dism_mounted_dirs, register_mount_in_state,
    should_unregister_failed_mount, unregister_mount_in_state,
};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum InstallOutputFormat {
    Wim,
    Esd,
}

pub fn parse_dism_progress(line: &str) -> Option<f32> {
    // Matches DISM progress bar lines like: "[==========================100.0%==========================]"
    // or " 45.2% " or localized prefixes ending directly before digits.
    let pct_idx = line.find('%')?;
    let prefix = &line[..pct_idx];
    let num_start = prefix
        .char_indices()
        .rev()
        .find(|&(_, c)| !c.is_ascii_digit() && c != '.')
        .map(|(i, c)| i + c.len_utf8())
        .unwrap_or(0);
    let num_str = prefix[num_start..].trim();
    if num_str.is_empty() {
        return None;
    }
    let val = num_str.parse::<f32>().ok()?;
    if (0.0..=100.0).contains(&val) {
        Some(val)
    } else {
        None
    }
}

pub fn parse_wimlib_progress(line: &str) -> Option<f32> {
    // Matches e.g. "1234 MiB of 4567 MiB (27%) done" or "(100%)"
    if let Some(open) = line.rfind('(')
        && let Some(pct_rel) = line[open + 1..].find('%')
    {
        let num_str = line[open + 1..open + 1 + pct_rel].trim();
        if let Ok(val) = num_str.parse::<f32>()
            && (0.0..=100.0).contains(&val)
        {
            return Some(val);
        }
    }
    None
}

/// Exports ONLY the chosen edition index from source `.wim` or `.esd` into a single-edition
/// `install.wim` (becomes Index 1), trimming all unused editions.
pub async fn export_single_edition<F>(
    wimlib_path: &Path,
    src_install: &Path,
    selected_index: u32,
    dest_wim: &Path,
    guard: Option<&ProcessGuard>,
    mut on_log: F,
) -> Result<(), String>
where
    F: FnMut(&str) + Send,
{
    if let Some(parent) = dest_wim.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| format!("Failed creating directory '{}': {e}", parent.display()))?;
    }
    if dest_wim.exists() {
        tokio::fs::remove_file(dest_wim)
            .await
            .map_err(|e| format!("Failed removing existing '{}': {e}", dest_wim.display()))?;
    }

    on_log(&format!(
        "Exporting single edition (Index {selected_index}) from '{}' -> '{}'",
        src_install.display(),
        dest_wim.display()
    ));

    let args = vec![
        "export".to_string(),
        src_install.to_string_lossy().to_string(),
        selected_index.to_string(),
        dest_wim.to_string_lossy().to_string(),
        "--compress=LZX".to_string(),
    ];

    run_wimlib_command(wimlib_path, &args, guard, |line| {
        if !line.trim().is_empty() {
            on_log(line);
        }
    })
    .await
}

async fn verify_and_unregister_failed_mount<F>(
    dism_path: &Path,
    log_path: &Path,
    workspace_dir: &Path,
    mount_dir: &Path,
    on_log: &mut F,
) where
    F: FnMut(&str) + Send,
{
    let live_mounts = query_dism_mounted_dirs(dism_path, log_path).await;
    if should_unregister_failed_mount(mount_dir, live_mounts.as_deref()) {
        let _ = unregister_mount_in_state(workspace_dir, mount_dir);
    } else if live_mounts.is_some() {
        on_log(&format!(
            "Mount directory '{}' is still reported by DISM after failed mount; keeping registration in workspace_state.json for recovery.",
            mount_dir.display()
        ));
    } else {
        on_log(&format!(
            "Could not query DISM mounted images after failed mount of '{}'; keeping registration in workspace_state.json for recovery.",
            mount_dir.display()
        ));
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn mount_wim<F>(
    dism_path: &Path,
    wim_path: &Path,
    index: u32,
    mount_dir: &Path,
    read_only: bool,
    workspace_dir: &Path,
    guard: Option<&ProcessGuard>,
    mut on_log: F,
) -> Result<(), String>
where
    F: FnMut(&str) + Send,
{
    if is_mount_registered_in_state(workspace_dir, mount_dir) {
        return Err(format!(
            "Mount directory '{}' is already registered as an active WIM mount. Run workspace recovery first.",
            mount_dir.display()
        ));
    }

    if guard.is_some_and(|g| g.is_cancel_requested()) {
        return Err("Operation cancelled by user.".to_string());
    }

    fs::create_dir_all(mount_dir)
        .map_err(|e| format!("Failed creating mount dir '{}': {e}", mount_dir.display()))?;

    register_mount_in_state(workspace_dir, mount_dir)?;

    let log_path = workspace_dir.join("dism.log");
    let mut args = vec![
        "/English".to_string(),
        format!("/LogPath:{}", log_path.display()),
        "/Mount-Image".to_string(),
        format!("/ImageFile:{}", wim_path.display()),
        format!("/Index:{index}"),
        format!("/MountDir:{}", mount_dir.display()),
    ];
    if read_only {
        args.push("/ReadOnly".to_string());
    }

    on_log(&format!(
        "Mounting '{}' (Index {index}, ro={read_only}) at '{}'",
        wim_path.display(),
        mount_dir.display()
    ));

    let res = run_tracked_command(&dism_path.to_string_lossy(), &args, None, guard, |line| {
        if !line.trim().is_empty() {
            on_log(line);
        }
    })
    .await;

    match res {
        Ok(out) if out.exit_code == 0 => Ok(()),
        Ok(out) => {
            verify_and_unregister_failed_mount(
                dism_path,
                &log_path,
                workspace_dir,
                mount_dir,
                &mut on_log,
            )
            .await;
            Err(format!(
                "DISM /Mount-Image failed (code {}): {} {}",
                out.exit_code,
                out.stdout.trim(),
                out.stderr.trim()
            ))
        }
        Err(e) => {
            let cancelled = guard.map(|g| g.is_cancel_requested()).unwrap_or(false);
            if !cancelled {
                verify_and_unregister_failed_mount(
                    dism_path,
                    &log_path,
                    workspace_dir,
                    mount_dir,
                    &mut on_log,
                )
                .await;
            }
            Err(e)
        }
    }
}

pub async fn unmount_wim<F>(
    dism_path: &Path,
    mount_dir: &Path,
    commit: bool,
    workspace_dir: &Path,
    guard: Option<&ProcessGuard>,
    mut on_log: F,
) -> Result<(), String>
where
    F: FnMut(&str) + Send,
{
    let log_path = workspace_dir.join("dism.log");
    let mode = if commit { "/Commit" } else { "/Discard" };
    let args = vec![
        "/English".to_string(),
        format!("/LogPath:{}", log_path.display()),
        "/Unmount-Image".to_string(),
        format!("/MountDir:{}", mount_dir.display()),
        mode.to_string(),
    ];

    on_log(&format!("Unmounting '{}' ({mode})...", mount_dir.display()));

    let out = run_tracked_command(&dism_path.to_string_lossy(), &args, None, guard, |line| {
        if !line.trim().is_empty() {
            on_log(line);
        }
    })
    .await?;

    if out.exit_code != 0 {
        return Err(format!(
            "DISM /Unmount-Image {mode} failed (code {}): {} {}",
            out.exit_code,
            out.stdout.trim(),
            out.stderr.trim()
        ));
    }

    unregister_mount_in_state(workspace_dir, mount_dir)?;
    Ok(())
}

pub fn is_swm_part_for_stem(file_name: &str, stem: &str) -> bool {
    let lower_name = file_name.to_ascii_lowercase();
    let lower_stem = stem.to_ascii_lowercase();
    let Some(rest) = lower_name.strip_prefix(&lower_stem) else {
        return false;
    };
    let Some(num_part) = rest.strip_suffix(".swm") else {
        return false;
    };
    num_part.is_empty() || num_part.chars().all(|c| c.is_ascii_digit())
}

/// Packages a single-index `install.wim` into `dest_dir` with standard `install.{wim,esd}` naming
/// (used for `iso_root\sources`), removing stale `install.*` artifacts in `dest_dir` first.
#[allow(clippy::too_many_arguments)]
pub async fn package_install_image<F>(
    wimlib_path: &Path,
    src_wim: &Path,
    dest_dir: &Path,
    format: &InstallOutputFormat,
    skip_recompress_wim: bool,
    guard: Option<&ProcessGuard>,
    on_log: F,
) -> Result<Vec<PathBuf>, String>
where
    F: FnMut(&str) + Send,
{
    let target_file = match format {
        InstallOutputFormat::Wim => dest_dir.join("install.wim"),
        InstallOutputFormat::Esd => dest_dir.join("install.esd"),
    };
    package_install_image_impl(
        wimlib_path,
        src_wim,
        &target_file,
        format,
        true,
        skip_recompress_wim,
        guard,
        on_log,
    )
    .await
}

/// Packages a single-index `install.wim` directly to `target_file` (used for standalone image export)
/// without removing unrelated `install.*` files in the destination directory.
#[allow(clippy::too_many_arguments)]
pub async fn package_install_image_to_path<F>(
    wimlib_path: &Path,
    src_wim: &Path,
    target_file: &Path,
    format: &InstallOutputFormat,
    skip_recompress_wim: bool,
    guard: Option<&ProcessGuard>,
    on_log: F,
) -> Result<Vec<PathBuf>, String>
where
    F: FnMut(&str) + Send,
{
    package_install_image_impl(
        wimlib_path,
        src_wim,
        target_file,
        format,
        false,
        skip_recompress_wim,
        guard,
        on_log,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn package_install_image_impl<F>(
    wimlib_path: &Path,
    src_wim: &Path,
    target_file: &Path,
    format: &InstallOutputFormat,
    clean_all_install_artifacts: bool,
    skip_recompress_wim: bool,
    guard: Option<&ProcessGuard>,
    mut on_log: F,
) -> Result<Vec<PathBuf>, String>
where
    F: FnMut(&str) + Send,
{
    let dest_dir = target_file
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));

    tokio::fs::create_dir_all(dest_dir).await.map_err(|e| {
        format!(
            "Failed creating destination dir '{}': {e}",
            dest_dir.display()
        )
    })?;

    if clean_all_install_artifacts {
        // Clean any pre-existing install.* artifacts in dest_dir (when packaging inside iso_root\sources)
        if let Ok(mut entries) = tokio::fs::read_dir(dest_dir).await {
            while let Ok(Some(entry)) = entries.next_entry().await {
                let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                let is_install_art = name == "install.wim"
                    || name == "install.esd"
                    || is_swm_part_for_stem(&name, "install");
                if is_install_art && entry.path() != src_wim {
                    let _ = tokio::fs::remove_file(entry.path()).await;
                }
            }
        }
    } else if target_file.exists() && target_file != src_wim {
        let _ = tokio::fs::remove_file(target_file).await;
    }

    match format {
        InstallOutputFormat::Wim => {
            if src_wim != target_file {
                if skip_recompress_wim {
                    on_log(&format!(
                        "Moving unmodified single-edition WIM image to '{}'...",
                        target_file.display()
                    ));
                    if tokio::fs::rename(src_wim, target_file).await.is_err() {
                        let s = src_wim.to_path_buf();
                        let t = target_file.to_path_buf();
                        let cancel_flag = guard.map(|g| g.cancel_handle());
                        tokio::task::spawn_blocking(move || {
                            copy_file_cancellable(&s, &t, || {
                                cancel_flag
                                    .as_ref()
                                    .is_some_and(|c| c.load(std::sync::atomic::Ordering::SeqCst))
                            })
                        })
                        .await
                        .map_err(|e| format!("WIM copy task failed: {e}"))??;
                    }
                } else {
                    on_log(&format!(
                        "Optimizing/exporting WIM image to '{}'...",
                        target_file.display()
                    ));
                    let args = vec![
                        "export".to_string(),
                        src_wim.to_string_lossy().to_string(),
                        "1".to_string(),
                        target_file.to_string_lossy().to_string(),
                        "--compress=LZX".to_string(),
                    ];
                    run_wimlib_command(wimlib_path, &args, guard, |l| {
                        if !l.trim().is_empty() {
                            on_log(l);
                        }
                    })
                    .await?;
                }
            }
            Ok(vec![target_file.to_path_buf()])
        }
        InstallOutputFormat::Esd => {
            on_log(&format!(
                "Compressing to ESD (LZMS solid) at '{}'...",
                target_file.display()
            ));
            let args = vec![
                "export".to_string(),
                src_wim.to_string_lossy().to_string(),
                "1".to_string(),
                target_file.to_string_lossy().to_string(),
                "--compress=LZMS".to_string(),
                "--solid".to_string(),
            ];
            run_wimlib_command(wimlib_path, &args, guard, |l| {
                if !l.trim().is_empty() {
                    on_log(l);
                }
            })
            .await?;
            Ok(vec![target_file.to_path_buf()])
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_dism_progress_lines() {
        assert_eq!(
            parse_dism_progress("[=========== 45.0%          ]"),
            Some(45.0)
        );
        assert_eq!(
            parse_dism_progress("[==========================100.0%==========================]"),
            Some(100.0)
        );
        assert_eq!(parse_dism_progress("Прогресс45.5%"), Some(45.5));
        assert_eq!(
            parse_dism_progress("Deployment Image Servicing and Management tool"),
            None
        );
    }

    #[test]
    fn parses_wimlib_progress_lines() {
        assert_eq!(
            parse_wimlib_progress(
                "Writing LZX-compressed data: 1234 MiB of 4567 MiB (27%) written"
            ),
            Some(27.0)
        );
        assert_eq!(parse_wimlib_progress("Done exporting WIM image."), None);
    }

    #[test]
    fn parses_dism_and_wimlib_progress_edge_cases() {
        assert_eq!(parse_dism_progress("[0.0%]"), Some(0.0));
        assert_eq!(parse_dism_progress("[== 5.5% ==]"), Some(5.5));
        assert_eq!(parse_dism_progress("  100.0%  "), Some(100.0));
        assert_eq!(parse_dism_progress("150.0%"), None);
        assert_eq!(parse_dism_progress("no percent here"), None);

        assert_eq!(
            parse_wimlib_progress("Archiving file data: 0 MiB of 100 MiB (0%) done"),
            Some(0.0)
        );
        assert_eq!(
            parse_wimlib_progress(
                "Writing LZX-compressed data: 4567 MiB of 4567 MiB (100%) written"
            ),
            Some(100.0)
        );
        assert_eq!(parse_wimlib_progress("Invalid (120%) percentage"), None);
        assert_eq!(parse_wimlib_progress("Finished."), None);
    }

    #[test]
    fn matches_swm_parts_by_stem_strictly() {
        assert!(is_swm_part_for_stem("install.swm", "install"));
        assert!(is_swm_part_for_stem("install2.swm", "install"));
        assert!(is_swm_part_for_stem("Win11Pro12.SWM", "Win11Pro"));
        assert!(!is_swm_part_for_stem("install_backup.swm", "install"));
        assert!(!is_swm_part_for_stem("install.wim", "install"));
        assert!(!is_swm_part_for_stem("other2.swm", "install"));
    }
}
