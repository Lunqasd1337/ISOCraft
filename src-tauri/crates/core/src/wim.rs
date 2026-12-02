use crate::error::{ApiError, CoreResult, ErrorCode};
use crate::fs_utils::{copy_file_cancellable, is_symlink_or_reparse, normalize_path_for_prefix};
use crate::process::{ProcessGuard, run_tracked_command};
use crate::workspace_state::{
    is_mount_registered_in_state, query_dism_mounted_dirs, register_mount_in_state,
    should_unregister_failed_mount, unregister_mount_in_state,
};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum InstallOutputFormat {
    Wim,
    Esd,
}

fn is_strict_percent_token(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    let mut parts = s.split('.');
    let Some(int_part) = parts.next() else {
        return false;
    };
    if int_part.is_empty() || !int_part.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    if let Some(frac_part) = parts.next() {
        if frac_part.is_empty() || !frac_part.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        if parts.next().is_some() {
            return false;
        }
    }
    true
}

pub fn parse_dism_progress(line: &str) -> Option<f32> {
    // Matches DISM progress bar lines like: "[==========================100.0%==========================]"
    // or short progress lines like "45.2%" / "Progress: 45.2%" / "Прогресс45.5%".
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.matches('%').count() != 1 {
        return None;
    }

    if let Some(inner) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        let (before_pct, after_pct) = inner.split_once('%')?;
        if !after_pct.chars().all(|c| c == '=' || c.is_whitespace()) {
            return None;
        }
        let before_trimmed = before_pct.trim_end();
        let num_start = before_trimmed
            .char_indices()
            .rev()
            .find(|&(_, c)| !c.is_ascii_digit() && c != '.')
            .map(|(i, c)| i + c.len_utf8())
            .unwrap_or(0);
        let prefix = &before_trimmed[..num_start];
        if !prefix.chars().all(|c| c == '=' || c.is_whitespace()) {
            return None;
        }
        let num_str = &before_trimmed[num_start..];
        if !is_strict_percent_token(num_str) {
            return None;
        }
        let val = num_str.parse::<f32>().ok()?;
        return if (0.0..=100.0).contains(&val) {
            Some(val)
        } else {
            None
        };
    }

    let before_pct = trimmed.strip_suffix('%')?;
    if before_pct
        .chars()
        .any(|c| matches!(c, '\\' | '/' | '(' | ')' | '=' | '"' | '\''))
    {
        return None;
    }
    let before_trimmed = before_pct.trim_end();
    let num_start = before_trimmed
        .char_indices()
        .rev()
        .find(|&(_, c)| !c.is_ascii_digit() && c != '.')
        .map(|(i, c)| i + c.len_utf8())
        .unwrap_or(0);
    let prefix = before_trimmed[..num_start].trim();
    if !prefix.is_empty()
        && (prefix.chars().count() > 32
            || !prefix
                .chars()
                .all(|c| c.is_alphabetic() || c == ':' || c == '_'))
    {
        return None;
    }
    let num_str = &before_trimmed[num_start..];
    if !is_strict_percent_token(num_str) {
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

/// Helper to run wimlib-imagex with progress tracking when exporting/splitting
pub async fn run_wimlib_command<F>(
    wimlib_path: &Path,
    args: &[String],
    guard: Option<&ProcessGuard>,
    on_line: F,
) -> CoreResult<()>
where
    F: FnMut(&str) + Send,
{
    let out =
        run_tracked_command(&wimlib_path.to_string_lossy(), args, None, guard, on_line).await?;

    if out.exit_code != 0 {
        let details = format!("exit code {}: {}", out.exit_code, out.stderr.trim());
        return Err(ApiError::new(
            ErrorCode::FailedRunWimlib,
            format!("Failed to execute wimlib-imagex: {details}"),
        )
        .with_param("details", details));
    }
    Ok(())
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
) -> CoreResult<()>
where
    F: FnMut(&str) + Send,
{
    if let Some(parent) = dest_wim.parent() {
        tokio::fs::create_dir_all(parent).await.map_err(|e| {
            ApiError::unknown(format!(
                "Failed creating directory '{}': {e}",
                parent.display()
            ))
        })?;
    }
    if tokio::fs::try_exists(dest_wim).await.unwrap_or(false) {
        tokio::fs::remove_file(dest_wim).await.map_err(|e| {
            ApiError::unknown(format!(
                "Failed removing existing '{}': {e}",
                dest_wim.display()
            ))
        })?;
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
        let ws = workspace_dir.to_path_buf();
        let mnt = mount_dir.to_path_buf();
        let _ = tokio::task::spawn_blocking(move || unregister_mount_in_state(&ws, &mnt)).await;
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
) -> CoreResult<()>
where
    F: FnMut(&str) + Send,
{
    let ws_check = workspace_dir.to_path_buf();
    let mnt_check = mount_dir.to_path_buf();
    let already_registered =
        tokio::task::spawn_blocking(move || is_mount_registered_in_state(&ws_check, &mnt_check))
            .await
            .map_err(|e| ApiError::unknown(format!("Mount state check task failed: {e}")))?;

    if already_registered {
        return Err(ApiError::new(
            ErrorCode::BuildDirtyWorkspace,
            format!(
                "Mount directory '{}' is already registered as an active WIM mount. Run workspace recovery first.",
                mount_dir.display()
            ),
        ));
    }

    if guard.is_some_and(|g| g.is_cancel_requested()) {
        return Err(ApiError::cancelled());
    }

    tokio::fs::create_dir_all(mount_dir).await.map_err(|e| {
        ApiError::unknown(format!(
            "Failed creating mount dir '{}': {e}",
            mount_dir.display()
        ))
    })?;

    let ws_reg = workspace_dir.to_path_buf();
    let mnt_reg = mount_dir.to_path_buf();
    tokio::task::spawn_blocking(move || register_mount_in_state(&ws_reg, &mnt_reg))
        .await
        .map_err(|e| ApiError::unknown(format!("Mount registration task failed: {e}")))??;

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
            Err(ApiError::unknown(format!(
                "DISM /Mount-Image failed (code {}): {} {}",
                out.exit_code,
                out.stdout.trim(),
                out.stderr.trim()
            )))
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
) -> CoreResult<()>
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
        return Err(ApiError::unknown(format!(
            "DISM /Unmount-Image {mode} failed (code {}): {} {}",
            out.exit_code,
            out.stdout.trim(),
            out.stderr.trim()
        )));
    }

    let ws_unreg = workspace_dir.to_path_buf();
    let mnt_unreg = mount_dir.to_path_buf();
    tokio::task::spawn_blocking(move || unregister_mount_in_state(&ws_unreg, &mnt_unreg))
        .await
        .map_err(|e| ApiError::unknown(format!("Mount unregistration task failed: {e}")))??;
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

fn normalize_path_key(path: &Path) -> String {
    let norm = normalize_path_for_prefix(path)
        .to_string_lossy()
        .into_owned();
    #[cfg(windows)]
    {
        norm.to_lowercase()
    }
    #[cfg(not(windows))]
    {
        norm
    }
}

fn paths_refer_to_same_file(a: &Path, b: &Path) -> bool {
    if normalize_path_key(a) == normalize_path_key(b) {
        return true;
    }
    if let (Ok(ca), Ok(cb)) = (fs::canonicalize(a), fs::canonicalize(b)) {
        return normalize_path_key(&ca) == normalize_path_key(&cb);
    }
    false
}

#[allow(clippy::permissions_set_readonly_false)]
fn remove_regular_file_strict(path: &Path) -> CoreResult<()> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => {
            return Err(ApiError::unknown(format!(
                "Failed inspecting existing image '{}': {e}",
                path.display()
            )));
        }
    };
    if is_symlink_or_reparse(&meta) {
        let path_str = path.to_string_lossy().to_string();
        return Err(ApiError::new(
            ErrorCode::SymlinkOverwriteBlocked,
            format!("Refusing to overwrite symlink or reparse point at '{path_str}'."),
        )
        .with_param("path", path_str));
    }
    if meta.is_dir() {
        let path_str = path.to_string_lossy().to_string();
        return Err(ApiError::new(
            ErrorCode::OutputIsDirectory,
            format!("Output path '{path_str}' points to an existing directory."),
        )
        .with_param("path", path_str));
    }
    let mut perms = meta.permissions();
    if perms.readonly() {
        perms.set_readonly(false);
        fs::set_permissions(path, perms).map_err(|e| {
            ApiError::unknown(format!(
                "Failed clearing ReadOnly on existing '{}': {e}",
                path.display()
            ))
        })?;
    }
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(ApiError::unknown(format!(
            "Failed removing existing image '{}': {e}",
            path.display()
        ))),
    }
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
) -> CoreResult<Vec<PathBuf>>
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
) -> CoreResult<Vec<PathBuf>>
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
) -> CoreResult<Vec<PathBuf>>
where
    F: FnMut(&str) + Send,
{
    let dest_dir = target_file
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));

    tokio::fs::create_dir_all(dest_dir).await.map_err(|e| {
        ApiError::unknown(format!(
            "Failed creating destination dir '{}': {e}",
            dest_dir.display()
        ))
    })?;

    let src_check = src_wim.to_path_buf();
    let target_check = target_file.to_path_buf();
    let same_file = tokio::task::spawn_blocking(move || -> CoreResult<bool> {
        if let Ok(meta) = fs::symlink_metadata(&target_check)
            && is_symlink_or_reparse(&meta)
        {
            let target_str = target_check.to_string_lossy().to_string();
            return Err(ApiError::new(
                ErrorCode::SymlinkOverwriteBlocked,
                format!("Refusing to overwrite symlink or reparse point at '{target_str}'."),
            )
            .with_param("path", target_str));
        }
        Ok(paths_refer_to_same_file(&src_check, &target_check))
    })
    .await
    .map_err(|e| ApiError::unknown(format!("Target inspection task failed: {e}")))??;

    if clean_all_install_artifacts {
        let dest_clone = dest_dir.to_path_buf();
        let src_clone = src_wim.to_path_buf();
        tokio::task::spawn_blocking(move || -> CoreResult<()> {
            let entries = fs::read_dir(&dest_clone).map_err(|e| {
                ApiError::unknown(format!(
                    "Failed reading destination dir '{}': {e}",
                    dest_clone.display()
                ))
            })?;
            for entry in entries {
                let entry = entry.map_err(|e| {
                    ApiError::unknown(format!(
                        "Failed iterating destination dir '{}': {e}",
                        dest_clone.display()
                    ))
                })?;
                let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                let is_install_art = name == "install.wim"
                    || name == "install.esd"
                    || is_swm_part_for_stem(&name, "install");
                let entry_path = entry.path();
                if is_install_art && !paths_refer_to_same_file(&entry_path, &src_clone) {
                    remove_regular_file_strict(&entry_path)?;
                }
            }
            Ok(())
        })
        .await
        .map_err(|e| ApiError::unknown(format!("Cleanup destination dir task failed: {e}")))??;
    } else if !same_file {
        let target_clone = target_file.to_path_buf();
        tokio::task::spawn_blocking(move || remove_regular_file_strict(&target_clone))
            .await
            .map_err(|e| {
                ApiError::unknown(format!("Cleanup existing output task failed: {e}"))
            })??;
    }

    match format {
        InstallOutputFormat::Wim => {
            if !same_file {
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
                        .map_err(|e| ApiError::unknown(format!("WIM copy task failed: {e}")))??;
                        let s_del = src_wim.to_path_buf();
                        let _ =
                            tokio::task::spawn_blocking(move || remove_regular_file_strict(&s_del))
                                .await;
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
            if same_file {
                return Err(ApiError::new(
                    ErrorCode::OutputOverwritesSource,
                    format!(
                        "Source WIM and target ESD cannot be the same file '{}'.",
                        target_file.display()
                    ),
                ));
            }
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
        assert_eq!(parse_dism_progress("Progress: 72.5%"), Some(72.5));
        assert_eq!(
            parse_dism_progress("Deployment Image Servicing and Management tool"),
            None
        );
    }

    #[test]
    fn rejects_false_positive_dism_progress_lines() {
        assert_eq!(parse_dism_progress(r"Error processing C:\50%path"), None);
        assert_eq!(parse_dism_progress("Failed with 50% complete"), None);
        assert_eq!(parse_dism_progress("Operation failed: 12.5%"), None);
        assert_eq!(parse_dism_progress("[== 50% == 60% ==]"), None);
        assert_eq!(parse_dism_progress("[error 50%]"), None);
        assert_eq!(parse_dism_progress(".5%"), None);
        assert_eq!(parse_dism_progress("50.%"), None);
        assert_eq!(parse_dism_progress("1..0%"), None);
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

    #[tokio::test]
    async fn package_install_image_preserves_case_identical_src_and_propagates_dir_blocking() {
        let dir =
            std::env::temp_dir().join(format!("isocraft_wim_pkg_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let src_wim = dir.join("install.wim");
        fs::write(&src_wim, b"WIM_PAYLOAD").unwrap();

        #[cfg(windows)]
        let target_diff_case = dir.join("INSTALL.WIM");
        #[cfg(not(windows))]
        let target_diff_case = src_wim.clone();

        let out = package_install_image_to_path(
            Path::new("wimlib-imagex.exe"),
            &src_wim,
            &target_diff_case,
            &InstallOutputFormat::Wim,
            true,
            None,
            |_| {},
        )
        .await
        .unwrap();
        assert_eq!(out, vec![target_diff_case]);
        assert!(src_wim.exists());

        // Blocking directory at target must return an explicit error instead of letting wimlib fail/append
        let blocking_dir = dir.join("blocked_out.wim");
        fs::create_dir_all(&blocking_dir).unwrap();
        let err = package_install_image_to_path(
            Path::new("wimlib-imagex.exe"),
            &src_wim,
            &blocking_dir,
            &InstallOutputFormat::Wim,
            true,
            None,
            |_| {},
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::OutputIsDirectory);

        let _ = fs::remove_dir_all(&dir);
    }
}
