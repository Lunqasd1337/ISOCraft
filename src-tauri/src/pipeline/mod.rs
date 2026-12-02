mod mounts;
pub(crate) mod preflight;
mod steps;

use preflight::preflight_validate_build_config;

use crate::state::{
    AppState, BuildConfig, cleanup_session_dir_if_clean, emit_progress, log_and_emit,
};
use isocraft_core::env::{find_bundled_or_path, find_dism, find_oscdimg};
use isocraft_core::error::{ApiError, CoreResult, ErrorCode};
use isocraft_core::files::FileTarget;
use isocraft_core::image::{SourceKind, clear_readonly_recursive};
use isocraft_core::process::OperationKind;
use mounts::ActiveBuildMounts;
use std::path::{Path, PathBuf};
use steps::{
    BuildContext, apply_install_and_boot_modifications, finalize_output,
    prepare_source_and_export_edition,
};
use tauri::{AppHandle, Manager, State};

struct ResolvedBuildTools {
    dism: PathBuf,
    wimlib: PathBuf,
    xorriso: Option<PathBuf>,
    oscdimg: Option<PathBuf>,
}

fn resolve_build_tools(
    res_dir: Option<&Path>,
    custom_oscdimg: Option<&str>,
) -> CoreResult<ResolvedBuildTools> {
    let dism = find_dism()
        .path
        .map(PathBuf::from)
        .ok_or_else(|| ApiError::new(ErrorCode::DismNotFound, "dism.exe not found."))?;

    let wimlib = find_bundled_or_path(
        res_dir,
        &["wimlib/wimlib-imagex.exe", "wimlib-imagex.exe"],
        "wimlib-imagex.exe",
    )
    .path
    .map(PathBuf::from)
    .ok_or_else(|| ApiError::new(ErrorCode::WimlibMissing, "wimlib-imagex.exe is missing."))?;

    let xorriso = find_bundled_or_path(
        res_dir,
        &["xorriso/xorriso.exe", "xorriso.exe"],
        "xorriso.exe",
    )
    .path
    .map(PathBuf::from);

    let oscdimg = find_oscdimg(custom_oscdimg).path.map(PathBuf::from);

    Ok(ResolvedBuildTools {
        dism,
        wimlib,
        xorriso,
        oscdimg,
    })
}

fn prepare_clean_session_dir(
    session_dir: &Path,
    iso_root: &Path,
    work_dir: &Path,
    mount_install: &Path,
    mount_boot: &Path,
) -> CoreResult<()> {
    std::fs::create_dir_all(session_dir).map_err(|e| {
        ApiError::new(
            ErrorCode::FailedCreateSessionDir,
            format!("Failed creating session directory: {e}"),
        )
        .with_param("details", e.to_string())
    })?;

    for stale_dir in [iso_root, work_dir, mount_install, mount_boot] {
        if stale_dir.exists() {
            let _ = clear_readonly_recursive(stale_dir);
            let _ = std::fs::remove_dir_all(stale_dir);
        }
    }
    Ok(())
}

pub(crate) async fn run_build_pipeline(
    app: AppHandle,
    state: State<'_, AppState>,
    config: BuildConfig,
) -> CoreResult<String> {
    let Some(_busy) = state.process_guard.try_enter_busy_for(OperationKind::Build) else {
        return Err(ApiError::new(
            ErrorCode::AnotherBuildRunning,
            "Another build or image operation is already running.",
        ));
    };

    let settings = state
        .settings
        .lock()
        .map_err(|_| ApiError::new(ErrorCode::SettingsLockPoisoned, "Settings lock poisoned"))?
        .clone();
    let workspace_dir = PathBuf::from(&settings.workspace_dir);

    let config_for_check = config.clone();
    let ws_for_check = workspace_dir.clone();
    tokio::task::spawn_blocking(move || {
        preflight_validate_build_config(&config_for_check, &ws_for_check)
    })
    .await
    .map_err(|e| ApiError::unknown(format!("Pre-flight validation task failed: {e}")))??;

    let res_dir = app.path().resource_dir().ok();
    let custom_oscdimg = settings.oscdimg_path.clone();
    let tools = tokio::task::spawn_blocking(move || {
        resolve_build_tools(res_dir.as_deref(), custom_oscdimg.as_deref())
    })
    .await
    .map_err(|e| ApiError::unknown(format!("Build tool resolution task failed: {e}")))??;

    if config.target == "iso" && tools.oscdimg.is_none() && tools.xorriso.is_none() {
        return Err(ApiError::new(
            ErrorCode::NoIsoBuilderAvailable,
            "Neither oscdimg.exe nor xorriso.exe is available for ISO creation.",
        ));
    }

    let session_dir = workspace_dir.join("session_current");
    let iso_root = session_dir.join("iso_root");
    let work_dir = session_dir.join("work");
    let work_wim = work_dir.join("install.wim");
    let mount_install = session_dir.join("mount_install");
    let mount_boot = session_dir.join("mount_boot");
    let dism_log = workspace_dir.join("dism.log");

    let needs_install_rw_mount = !config.apps.remove_families.is_empty()
        || !config.apps.add_packages.is_empty()
        || !config.features.enable.is_empty()
        || !config.features.disable.is_empty()
        || !config.features.capabilities_add.is_empty()
        || !config.features.capabilities_remove.is_empty()
        || !config.updates.items.is_empty()
        || config.updates.run_component_cleanup
        || config.drivers.items.iter().any(|d| d.inject_to_install_wim)
        || !config.drivers.remove_published_names.is_empty()
        || !config.services.changes.is_empty()
        || config.registry.reg_files.iter().any(|r| r.enabled)
        || config
            .files
            .items
            .iter()
            .any(|f| f.target == FileTarget::InstallWim)
        || config.post_setup.has_enabled_items();

    let needs_boot_wim_mount = config.target == "iso"
        && config.source_kind == SourceKind::Iso
        && config.drivers.items.iter().any(|d| d.inject_to_boot_wim);

    let ctx = BuildContext {
        app: &app,
        state: &state,
        config: &config,
        workspace_dir: workspace_dir.clone(),
        iso_root: iso_root.clone(),
        work_wim: work_wim.clone(),
        mount_install_dir: mount_install.clone(),
        mount_boot_dir: mount_boot.clone(),
        dism_log,
        dism_path: tools.dism,
        wimlib_path: tools.wimlib,
        oscdimg_path: tools.oscdimg,
        xorriso_path: tools.xorriso,
    };

    let build_res: CoreResult<String> = async {
        let sess_p = session_dir.clone();
        let iso_p = iso_root.clone();
        let work_p = work_dir.clone();
        let m_inst_p = mount_install.clone();
        let m_boot_p = mount_boot.clone();
        tokio::task::spawn_blocking(move || {
            prepare_clean_session_dir(&sess_p, &iso_p, &work_p, &m_inst_p, &m_boot_p)
        })
        .await
        .map_err(|e| {
            ApiError::new(
                ErrorCode::FailedCreateSessionDir,
                format!("Failed creating session directory: {e}"),
            )
            .with_param("details", e.to_string())
        })??;

        prepare_source_and_export_edition(&ctx).await?;

        if needs_install_rw_mount || needs_boot_wim_mount {
            let mounts = ActiveBuildMounts::mount_all(
                &ctx.dism_path,
                &ctx.workspace_dir,
                &ctx.work_wim,
                &ctx.iso_root,
                ctx.mount_install_dir.clone(),
                ctx.mount_boot_dir.clone(),
                needs_install_rw_mount,
                needs_boot_wim_mount,
                ctx.state,
                ctx.app,
            )
            .await?;

            match apply_install_and_boot_modifications(&ctx, &mounts).await {
                Ok(()) => mounts.commit_all().await?,
                Err(err) => {
                    mounts.discard_all().await;
                    return Err(err);
                }
            }
        }

        let final_output_display = finalize_output(&ctx, !needs_install_rw_mount).await?;
        emit_progress(&app, 9, 9, "step_done", 100.0, "Build completed.");
        Ok(final_output_display)
    }
    .await;

    cleanup_session_dir_if_clean(&state, &app, &workspace_dir, &session_dir).await;
    drop(_busy);
    if let Err(ref e) = build_res {
        log_and_emit(&state, &app, "error", format!("Build failed: {e}"));
    }
    build_res
}
