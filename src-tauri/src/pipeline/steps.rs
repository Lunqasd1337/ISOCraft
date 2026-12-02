use crate::pipeline::mounts::ActiveBuildMounts;
use crate::state::{
    AppState, BuildConfig, ProgressSpec, ProgressTool, emit_progress, log_and_emit,
    log_with_progress,
};
use isocraft_core::apps::{add_provisioned_appx, remove_provisioned_appx};
use isocraft_core::dism::query_mounted_appx_list_tracked;
use isocraft_core::drivers::{inject_driver, remove_driver};
use isocraft_core::error::{ApiError, CoreResult, ErrorCode};
use isocraft_core::features::{
    apply_add_capability, apply_disable_feature, apply_enable_feature, apply_remove_capability,
};
use isocraft_core::files::{FileTarget, apply_file_injections};
use isocraft_core::image::{SourceKind, extract_iso_and_export_edition};
use isocraft_core::iso::{IsoBuildOptions, build_bootable_iso, validate_autounattend_with_bytes};
use isocraft_core::post_setup::{
    FirstLogonMode, apply_post_setup_to_mount_cancellable, merge_first_logon_into_autounattend,
};
use isocraft_core::registry::apply_reg_files_to_mount_cancellable;
use isocraft_core::registry_services::apply_service_changes_to_mount_cancellable;
use isocraft_core::updates::{apply_updates, run_component_cleanup};
use isocraft_core::wim::{
    export_single_edition, package_install_image, package_install_image_to_path,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Manager};

pub(crate) struct BuildContext<'a> {
    pub app: &'a AppHandle,
    pub state: &'a AppState,
    pub config: &'a BuildConfig,
    pub workspace_dir: PathBuf,
    pub iso_root: PathBuf,
    pub work_wim: PathBuf,
    pub mount_install_dir: PathBuf,
    pub mount_boot_dir: PathBuf,
    pub dism_log: PathBuf,
    pub dism_path: PathBuf,
    pub wimlib_path: PathBuf,
    pub oscdimg_path: Option<PathBuf>,
    pub xorriso_path: Option<PathBuf>,
}

pub(crate) fn make_progress_cb<'a>(
    state: &'a AppState,
    app: &'a AppHandle,
    step: u8,
    phase_key: &'a str,
    start_pct: f32,
    end_pct: f32,
    tool: ProgressTool,
) -> impl FnMut(&str) + 'a {
    let mut pct = start_pct;
    move |msg: &str| {
        log_with_progress(
            state,
            app,
            ProgressSpec {
                step,
                phase_key,
                start_pct,
                end_pct,
                tool,
            },
            &mut pct,
            msg,
        );
    }
}

pub(crate) async fn prepare_source_and_export_edition(ctx: &BuildContext<'_>) -> CoreResult<()> {
    emit_progress(
        ctx.app,
        1,
        9,
        "step_prepare",
        5.0,
        "Preparing workspace directory...",
    );

    let src_path = PathBuf::from(ctx.config.source_path.trim());
    if ctx.config.source_kind == SourceKind::Iso {
        let mut export_phase_emitted = false;
        let mut step2_cb = make_progress_cb(
            ctx.state,
            ctx.app,
            2,
            "step_export_edition",
            16.0,
            26.0,
            ProgressTool::Wimlib,
        );
        extract_iso_and_export_edition(
            &src_path,
            &ctx.iso_root,
            &ctx.wimlib_path,
            ctx.config.selected_index,
            &ctx.work_wim,
            Some(&ctx.state.process_guard),
            |msg| log_and_emit(ctx.state, ctx.app, "info", msg),
            |msg| {
                if !export_phase_emitted {
                    export_phase_emitted = true;
                    emit_progress(
                        ctx.app,
                        2,
                        9,
                        "step_export_edition",
                        16.0,
                        format!(
                            "Exporting selected edition (Index {})...",
                            ctx.config.selected_index
                        ),
                    );
                }
                step2_cb(msg);
            },
        )
        .await?;
        if !export_phase_emitted {
            emit_progress(
                ctx.app,
                2,
                9,
                "step_export_edition",
                26.0,
                format!(
                    "Exported selected edition (Index {}).",
                    ctx.config.selected_index
                ),
            );
        }
    } else {
        emit_progress(
            ctx.app,
            2,
            9,
            "step_export_edition",
            16.0,
            format!(
                "Exporting selected edition (Index {})...",
                ctx.config.selected_index
            ),
        );

        let step2_cb = make_progress_cb(
            ctx.state,
            ctx.app,
            2,
            "step_export_edition",
            16.0,
            26.0,
            ProgressTool::Wimlib,
        );
        export_single_edition(
            &ctx.wimlib_path,
            &src_path,
            ctx.config.selected_index,
            &ctx.work_wim,
            Some(&ctx.state.process_guard),
            step2_cb,
        )
        .await?;
    }

    Ok(())
}

pub(crate) async fn apply_install_and_boot_modifications(
    ctx: &BuildContext<'_>,
    mounts: &ActiveBuildMounts<'_>,
) -> CoreResult<()> {
    if let Some(mount_install) = mounts.install_dir() {
        step_features(ctx, mount_install).await?;
        step_updates(ctx, mount_install).await?;
        step_appx(ctx, mount_install).await?;
    }

    step_drivers(ctx, mounts.install_dir(), mounts.boot_dir()).await?;

    if let Some(mount_install) = mounts.install_dir() {
        step_cleanup(ctx, mount_install).await?;
        step_services(ctx, mount_install).await?;
        step_registry(ctx, mount_install).await?;
        step_install_files(ctx, mount_install).await?;
        step_post_setup(ctx, mount_install).await?;
    }

    Ok(())
}

async fn step_features(ctx: &BuildContext<'_>, mount_install: &Path) -> CoreResult<()> {
    let f = &ctx.config.features;
    if f.enable.is_empty()
        && f.disable.is_empty()
        && f.capabilities_add.is_empty()
        && f.capabilities_remove.is_empty()
    {
        return Ok(());
    }

    emit_progress(
        ctx.app,
        4,
        9,
        "step_features",
        36.0,
        "Applying Windows Features & Capabilities...",
    );

    let auto_iso_sxs = ctx.iso_root.join("sources").join("sxs");
    let user_sxs = f
        .default_sxs_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let fallback_sxs: Option<PathBuf> = if let Some(p) = user_sxs {
        Some(p)
    } else if tokio::fs::metadata(&auto_iso_sxs)
        .await
        .is_ok_and(|m| m.is_dir())
    {
        Some(auto_iso_sxs)
    } else {
        None
    };

    let total_feat_ops =
        (f.enable.len() + f.disable.len() + f.capabilities_add.len() + f.capabilities_remove.len())
            .max(1) as f32;
    let mut op_idx = 0usize;

    for feat in &f.enable {
        let s = 34.0 + 12.0 * (op_idx as f32 / total_feat_ops);
        let e = 34.0 + 12.0 * ((op_idx + 1) as f32 / total_feat_ops);
        let cb = make_progress_cb(
            ctx.state,
            ctx.app,
            4,
            "step_features",
            s,
            e,
            ProgressTool::Dism,
        );
        apply_enable_feature(
            &ctx.dism_path,
            mount_install,
            &ctx.dism_log,
            feat,
            fallback_sxs.as_deref(),
            Some(&ctx.state.process_guard),
            cb,
        )
        .await?;
        op_idx += 1;
    }

    for feat_name in &f.disable {
        let s = 34.0 + 12.0 * (op_idx as f32 / total_feat_ops);
        let e = 34.0 + 12.0 * ((op_idx + 1) as f32 / total_feat_ops);
        let cb = make_progress_cb(
            ctx.state,
            ctx.app,
            4,
            "step_features",
            s,
            e,
            ProgressTool::Dism,
        );
        apply_disable_feature(
            &ctx.dism_path,
            mount_install,
            &ctx.dism_log,
            feat_name,
            Some(&ctx.state.process_guard),
            cb,
        )
        .await?;
        op_idx += 1;
    }

    for cap in &f.capabilities_add {
        let s = 34.0 + 12.0 * (op_idx as f32 / total_feat_ops);
        let e = 34.0 + 12.0 * ((op_idx + 1) as f32 / total_feat_ops);
        let cb = make_progress_cb(
            ctx.state,
            ctx.app,
            4,
            "step_features",
            s,
            e,
            ProgressTool::Dism,
        );
        apply_add_capability(
            &ctx.dism_path,
            mount_install,
            &ctx.dism_log,
            cap,
            fallback_sxs.as_deref(),
            Some(&ctx.state.process_guard),
            cb,
        )
        .await?;
        op_idx += 1;
    }

    for cap_name in &f.capabilities_remove {
        let s = 34.0 + 12.0 * (op_idx as f32 / total_feat_ops);
        let e = 34.0 + 12.0 * ((op_idx + 1) as f32 / total_feat_ops);
        let cb = make_progress_cb(
            ctx.state,
            ctx.app,
            4,
            "step_features",
            s,
            e,
            ProgressTool::Dism,
        );
        apply_remove_capability(
            &ctx.dism_path,
            mount_install,
            &ctx.dism_log,
            cap_name,
            Some(&ctx.state.process_guard),
            cb,
        )
        .await?;
        op_idx += 1;
    }

    Ok(())
}

async fn step_updates(ctx: &BuildContext<'_>, mount_install: &Path) -> CoreResult<()> {
    if ctx.config.updates.items.is_empty() {
        return Ok(());
    }

    emit_progress(
        ctx.app,
        5,
        9,
        "step_updates",
        46.0,
        "Integrating Windows Updates...",
    );
    let cb = make_progress_cb(
        ctx.state,
        ctx.app,
        5,
        "step_updates",
        46.0,
        58.0,
        ProgressTool::Dism,
    );
    apply_updates(
        &ctx.dism_path,
        mount_install,
        &ctx.dism_log,
        &ctx.config.updates.items,
        Some(&ctx.state.process_guard),
        cb,
    )
    .await
}

async fn step_appx(ctx: &BuildContext<'_>, mount_install: &Path) -> CoreResult<()> {
    let apps = &ctx.config.apps;
    if apps.remove_families.is_empty() && apps.add_packages.is_empty() {
        return Ok(());
    }

    emit_progress(
        ctx.app,
        6,
        9,
        "step_appx",
        58.0,
        "Applying Provisioned Appx / MSIX changes...",
    );

    let total_appx_ops = (apps.remove_families.len() + apps.add_packages.len()).max(1) as f32;
    let mut appx_idx = 0usize;

    if !apps.remove_families.is_empty() {
        let live_apps =
            query_mounted_appx_list_tracked(mount_install, Some(&ctx.state.process_guard)).await?;
        let mut by_family: HashMap<String, String> = HashMap::new();
        for a in live_apps {
            by_family.insert(
                a.package_family_name.to_ascii_lowercase(),
                a.package_name.clone(),
            );
        }

        for fam in &apps.remove_families {
            let s = 58.0 + 8.0 * (appx_idx as f32 / total_appx_ops);
            let e = 58.0 + 8.0 * ((appx_idx + 1) as f32 / total_appx_ops);
            let key = fam.to_ascii_lowercase();
            if let Some(exact_pkg) = by_family.get(&key) {
                let cb =
                    make_progress_cb(ctx.state, ctx.app, 6, "step_appx", s, e, ProgressTool::Dism);
                remove_provisioned_appx(
                    &ctx.dism_path,
                    mount_install,
                    &ctx.dism_log,
                    exact_pkg,
                    Some(&ctx.state.process_guard),
                    cb,
                )
                .await?;
            } else {
                log_and_emit(
                    ctx.state,
                    ctx.app,
                    "warn",
                    format!(
                        "Provisioned Appx '{fam}' not present in mounted edition; skipping removal."
                    ),
                );
            }
            appx_idx += 1;
        }
    }

    for pkg in &apps.add_packages {
        let s = 58.0 + 8.0 * (appx_idx as f32 / total_appx_ops);
        let e = 58.0 + 8.0 * ((appx_idx + 1) as f32 / total_appx_ops);
        let cb = make_progress_cb(ctx.state, ctx.app, 6, "step_appx", s, e, ProgressTool::Dism);
        add_provisioned_appx(
            &ctx.dism_path,
            mount_install,
            &ctx.dism_log,
            pkg,
            Some(&ctx.state.process_guard),
            cb,
        )
        .await?;
        appx_idx += 1;
    }

    Ok(())
}

async fn step_drivers(
    ctx: &BuildContext<'_>,
    mount_install: Option<&Path>,
    mount_boot: Option<&Path>,
) -> CoreResult<()> {
    let drvs = &ctx.config.drivers;
    if drvs.items.is_empty()
        && !(mount_install.is_some() && !drvs.remove_published_names.is_empty())
    {
        return Ok(());
    }

    emit_progress(
        ctx.app,
        7,
        9,
        "step_drivers",
        66.0,
        "Managing device drivers...",
    );

    let remove_drv_count = if mount_install.is_some() {
        drvs.remove_published_names.len()
    } else {
        0
    };
    let install_drv_count = if mount_install.is_some() {
        drvs.items
            .iter()
            .filter(|d| d.inject_to_install_wim)
            .count()
    } else {
        0
    };
    let boot_drv_count = if mount_boot.is_some() {
        drvs.items.iter().filter(|d| d.inject_to_boot_wim).count()
    } else {
        0
    };
    let total_drv_ops = (remove_drv_count + install_drv_count + boot_drv_count).max(1) as f32;
    let mut drv_idx = 0usize;

    if let Some(install_dir) = mount_install {
        for pub_name in &drvs.remove_published_names {
            let s = 66.0 + 6.0 * (drv_idx as f32 / total_drv_ops);
            let e = 66.0 + 6.0 * ((drv_idx + 1) as f32 / total_drv_ops);
            let cb = make_progress_cb(
                ctx.state,
                ctx.app,
                7,
                "step_drivers",
                s,
                e,
                ProgressTool::Dism,
            );
            remove_driver(
                &ctx.dism_path,
                install_dir,
                &ctx.dism_log,
                pub_name,
                Some(&ctx.state.process_guard),
                cb,
            )
            .await?;
            drv_idx += 1;
        }

        for drv in drvs.items.iter().filter(|d| d.inject_to_install_wim) {
            let s = 66.0 + 6.0 * (drv_idx as f32 / total_drv_ops);
            let e = 66.0 + 6.0 * ((drv_idx + 1) as f32 / total_drv_ops);
            let cb = make_progress_cb(
                ctx.state,
                ctx.app,
                7,
                "step_drivers",
                s,
                e,
                ProgressTool::Dism,
            );
            inject_driver(
                &ctx.dism_path,
                install_dir,
                &ctx.dism_log,
                drv,
                "install.wim",
                Some(&ctx.state.process_guard),
                cb,
            )
            .await?;
            drv_idx += 1;
        }
    }

    if let Some(boot_dir) = mount_boot {
        for drv in drvs.items.iter().filter(|d| d.inject_to_boot_wim) {
            let s = 66.0 + 6.0 * (drv_idx as f32 / total_drv_ops);
            let e = 66.0 + 6.0 * ((drv_idx + 1) as f32 / total_drv_ops);
            let cb = make_progress_cb(
                ctx.state,
                ctx.app,
                7,
                "step_drivers",
                s,
                e,
                ProgressTool::Dism,
            );
            inject_driver(
                &ctx.dism_path,
                boot_dir,
                &ctx.dism_log,
                drv,
                "boot.wim (Index 2)",
                Some(&ctx.state.process_guard),
                cb,
            )
            .await?;
            drv_idx += 1;
        }
    }

    Ok(())
}

async fn step_cleanup(ctx: &BuildContext<'_>, mount_install: &Path) -> CoreResult<()> {
    if !ctx.config.updates.run_component_cleanup {
        return Ok(());
    }

    emit_progress(
        ctx.app,
        8,
        9,
        "step_cleanup",
        72.0,
        "Running component store cleanup...",
    );
    let cb = make_progress_cb(
        ctx.state,
        ctx.app,
        8,
        "step_cleanup",
        72.0,
        75.0,
        ProgressTool::Dism,
    );
    let cleaned = run_component_cleanup(
        &ctx.dism_path,
        mount_install,
        &ctx.dism_log,
        ctx.config.updates.cleanup_reset_base,
        Some(&ctx.state.process_guard),
        cb,
    )
    .await?;
    if !cleaned {
        log_and_emit(
            ctx.state,
            ctx.app,
            "warn",
            "DISM /StartComponentCleanup skipped (0x800f0806): offline image has pending servicing operations (e.g. from features or updates) that will complete on first boot.",
        );
    }
    Ok(())
}

async fn step_services(ctx: &BuildContext<'_>, mount_install: &Path) -> CoreResult<()> {
    if ctx.config.services.changes.is_empty() {
        return Ok(());
    }

    emit_progress(
        ctx.app,
        8,
        9,
        "step_services",
        74.5,
        "Applying offline Windows Services configuration...",
    );

    let mount_clone = mount_install.to_path_buf();
    let ws_clone = ctx.workspace_dir.clone();
    let svc_changes = ctx.config.services.changes.clone();
    let app_clone = ctx.app.clone();
    let rep = tokio::task::spawn_blocking(move || {
        apply_service_changes_to_mount_cancellable(
            &mount_clone,
            &ws_clone,
            &svc_changes,
            || {
                app_clone
                    .state::<AppState>()
                    .process_guard
                    .is_cancel_requested()
            },
            |msg| {
                let st = app_clone.state::<AppState>();
                log_and_emit(&st, &app_clone, "info", msg);
            },
        )
    })
    .await
    .map_err(|e| ApiError::unknown(format!("Offline services task panicked: {e}")))??;

    log_and_emit(
        ctx.state,
        ctx.app,
        "info",
        format!(
            "Offline Windows Services applied (applied={}, skipped_missing={}, skipped_non_win32={}).",
            rep.applied, rep.skipped_missing, rep.skipped_non_win32
        ),
    );
    Ok(())
}

async fn step_registry(ctx: &BuildContext<'_>, mount_install: &Path) -> CoreResult<()> {
    let enabled_regs: Vec<PathBuf> = ctx
        .config
        .registry
        .reg_files
        .iter()
        .filter(|r| r.enabled)
        .map(|r| PathBuf::from(r.path.trim()))
        .collect();

    if enabled_regs.is_empty() {
        return Ok(());
    }

    emit_progress(
        ctx.app,
        8,
        9,
        "step_registry",
        75.0,
        "Applying offline .reg files...",
    );

    let mount_clone = mount_install.to_path_buf();
    let ws_clone = ctx.workspace_dir.clone();
    let app_clone = ctx.app.clone();
    tokio::task::spawn_blocking(move || {
        apply_reg_files_to_mount_cancellable(
            &mount_clone,
            &ws_clone,
            &enabled_regs,
            || {
                app_clone
                    .state::<AppState>()
                    .process_guard
                    .is_cancel_requested()
            },
            |msg| {
                let st = app_clone.state::<AppState>();
                log_and_emit(&st, &app_clone, "info", msg);
            },
        )
    })
    .await
    .map_err(|e| ApiError::unknown(format!("Offline registry task panicked: {e}")))?
}

async fn step_install_files(ctx: &BuildContext<'_>, mount_install: &Path) -> CoreResult<()> {
    let has_install_files = ctx
        .config
        .files
        .items
        .iter()
        .any(|f| f.target == FileTarget::InstallWim);
    if !has_install_files {
        return Ok(());
    }

    emit_progress(
        ctx.app,
        8,
        9,
        "step_files",
        76.0,
        "Copying custom files into install.wim...",
    );

    let mount_clone = mount_install.to_path_buf();
    let files_clone = ctx.config.files.items.clone();
    let app_clone = ctx.app.clone();
    let rep = tokio::task::spawn_blocking(move || {
        apply_file_injections(
            &mount_clone,
            FileTarget::InstallWim,
            &files_clone,
            || {
                app_clone
                    .state::<AppState>()
                    .process_guard
                    .is_cancel_requested()
            },
            |msg| {
                let st = app_clone.state::<AppState>();
                log_and_emit(&st, &app_clone, "info", msg);
            },
        )
    })
    .await
    .map_err(|e| ApiError::unknown(format!("Custom file copy task panicked: {e}")))??;

    log_and_emit(
        ctx.state,
        ctx.app,
        "info",
        format!(
            "Custom files applied to install.wim (copied={}, skipped={}, dirs={}).",
            rep.copied_files, rep.skipped_files, rep.created_dirs
        ),
    );
    Ok(())
}

async fn step_post_setup(ctx: &BuildContext<'_>, mount_install: &Path) -> CoreResult<()> {
    if !ctx.config.post_setup.has_enabled_items() {
        return Ok(());
    }

    emit_progress(
        ctx.app,
        8,
        9,
        "step_post_setup",
        77.0,
        "Configuring Post-Setup scripts and payloads...",
    );

    let mount_clone = mount_install.to_path_buf();
    let ws_clone = ctx.workspace_dir.clone();
    let post_setup_clone = ctx.config.post_setup.clone();
    let app_clone = ctx.app.clone();
    tokio::task::spawn_blocking(move || {
        apply_post_setup_to_mount_cancellable(
            &mount_clone,
            &ws_clone,
            &post_setup_clone,
            || {
                app_clone
                    .state::<AppState>()
                    .process_guard
                    .is_cancel_requested()
            },
            |msg| {
                let st = app_clone.state::<AppState>();
                log_and_emit(&st, &app_clone, "info", msg);
            },
        )
    })
    .await
    .map_err(|e| ApiError::unknown(format!("Post-Setup staging task panicked: {e}")))?
}

pub(crate) async fn finalize_output(
    ctx: &BuildContext<'_>,
    skip_recompress_wim: bool,
) -> CoreResult<String> {
    emit_progress(
        ctx.app,
        9,
        9,
        "step_finalize",
        85.0,
        "Finalizing output image...",
    );

    let out_path = PathBuf::from(ctx.config.output_path.trim());
    if ctx.config.target == "iso" {
        let sources_dir = ctx.iso_root.join("sources");
        let pkg_cb = make_progress_cb(
            ctx.state,
            ctx.app,
            9,
            "step_finalize",
            85.0,
            94.0,
            ProgressTool::Wimlib,
        );
        package_install_image(
            &ctx.wimlib_path,
            &ctx.work_wim,
            &sources_dir,
            &ctx.config.install_format,
            skip_recompress_wim,
            Some(&ctx.state.process_guard),
            pkg_cb,
        )
        .await?;

        let has_iso_files = ctx
            .config
            .files
            .items
            .iter()
            .any(|f| f.target == FileTarget::IsoRoot);

        if has_iso_files {
            emit_progress(
                ctx.app,
                9,
                9,
                "step_files_iso",
                94.0,
                "Copying custom files into ISO root...",
            );

            let iso_root_clone = ctx.iso_root.clone();
            let files_clone = ctx.config.files.items.clone();
            let app_clone = ctx.app.clone();
            let rep = tokio::task::spawn_blocking(move || {
                apply_file_injections(
                    &iso_root_clone,
                    FileTarget::IsoRoot,
                    &files_clone,
                    || {
                        app_clone
                            .state::<AppState>()
                            .process_guard
                            .is_cancel_requested()
                    },
                    |msg| {
                        let st = app_clone.state::<AppState>();
                        log_and_emit(&st, &app_clone, "info", msg);
                    },
                )
            })
            .await
            .map_err(|e| ApiError::unknown(format!("Custom ISO file copy task panicked: {e}")))??;

            log_and_emit(
                ctx.state,
                ctx.app,
                "info",
                format!(
                    "Custom files applied to ISO root (copied={}, skipped={}, dirs={}).",
                    rep.copied_files, rep.skipped_files, rep.created_dirs
                ),
            );
        }

        let autounattend_ref = ctx
            .config
            .autounattend_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);

        let merged_autounattend_bytes = if ctx.config.post_setup.has_enabled_first_logon()
            && ctx.config.post_setup.first_logon_mode == FirstLogonMode::Autounattend
        {
            let xml_opt = autounattend_ref.clone();
            let merged = tokio::task::spawn_blocking(move || -> CoreResult<Vec<u8>> {
                let existing_bytes = if let Some(ref xml_p) = xml_opt {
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
                merge_first_logon_into_autounattend(existing_bytes.as_deref())
            })
            .await
            .map_err(|e| ApiError::unknown(format!("Autounattend merge task failed: {e}")))??;
            Some(merged)
        } else {
            None
        };

        let iso_tool = build_bootable_iso(
            IsoBuildOptions {
                iso_root: &ctx.iso_root,
                output_iso: &out_path,
                volume_label: &ctx.config.volume_label,
                uefi_no_prompt: ctx.config.uefi_no_prompt,
                autounattend_path: autounattend_ref.as_deref(),
                autounattend_xml_override: merged_autounattend_bytes.as_deref(),
                add_generic_ei_cfg: ctx.config.add_generic_ei_cfg,
                oscdimg_path: ctx.oscdimg_path.as_deref(),
                xorriso_path: ctx.xorriso_path.as_deref(),
            },
            Some(&ctx.state.process_guard),
            |msg| log_and_emit(ctx.state, ctx.app, "info", msg),
        )
        .await?;

        log_and_emit(
            ctx.state,
            ctx.app,
            "info",
            format!("ISO created via {iso_tool}: {}", out_path.display()),
        );
        Ok(out_path.to_string_lossy().to_string())
    } else {
        let pkg_cb = make_progress_cb(
            ctx.state,
            ctx.app,
            9,
            "step_finalize",
            85.0,
            99.0,
            ProgressTool::Wimlib,
        );
        let files = package_install_image_to_path(
            &ctx.wimlib_path,
            &ctx.work_wim,
            &out_path,
            &ctx.config.install_format,
            skip_recompress_wim,
            Some(&ctx.state.process_guard),
            pkg_cb,
        )
        .await?;

        let primary_out = files.first().cloned().unwrap_or_else(|| out_path.clone());
        log_and_emit(
            ctx.state,
            ctx.app,
            "info",
            format!("Image package saved to '{}'", primary_out.display()),
        );
        Ok(primary_out.to_string_lossy().to_string())
    }
}
