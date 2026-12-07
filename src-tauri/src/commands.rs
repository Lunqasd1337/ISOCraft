use crate::state::{
    AppState, BuildConfig, apply_window_theme, cleanup_session_dir_if_clean, log_and_emit,
};
use isocraft_core::apps::{DependencyScanResult, scan_appx_dependencies as core_scan_deps};
use isocraft_core::authenticode::is_trusted_oscdimg_path;
use isocraft_core::dism::{ImageCatalog, load_image_catalog as core_load_catalog};
use isocraft_core::drivers::{
    DriverScanResult, HostDriverExportRequest, HostDriverExportResult, InstalledDriverInfo,
    export_host_drivers as core_export_host_drivers, list_host_drivers as core_list_host_drivers,
    scan_driver_path as core_scan_driver_path,
};
use isocraft_core::env::{
    EnvironmentStatus, check_environment_status, find_bundled_or_path, find_curl, find_dism,
    find_explorer, find_pnputil, find_tar, find_winsqlite3, strip_windows_verbatim_prefix,
};
use isocraft_core::error::{ApiError, CoreResult, ErrorCode};
use isocraft_core::files::{FileScanResult, scan_custom_file_path as core_scan_custom_file_path};
use isocraft_core::fs_utils::is_unc_or_device_path;
use isocraft_core::image::{
    ImageInspectionResult, SourceKind, inspect_image as core_inspect_image,
};
use isocraft_core::iso::{
    AutounattendValidation, validate_autounattend as core_validate_autounattend,
};
use isocraft_core::logger::{LogEntry, SessionLogger, sanitize_frontend_error_log};
use isocraft_core::post_setup::{
    PostSetupBuildPlan, PostSetupFileScanResult, PostSetupPreview, WingetSource,
    preview_post_setup_scripts as core_preview_post_setup,
    scan_post_setup_file as core_scan_post_setup_file,
};
use isocraft_core::preset::{
    PresetImportResult, StudioPreset, export_preset_to_file, import_preset_from_file,
};
use isocraft_core::process::OperationKind;
use isocraft_core::reg_parser::{RegFilePreview, preview_reg_file as core_preview_reg_file};
use isocraft_core::registry::unload_hive_by_name;
use isocraft_core::settings::{
    AppSettings, default_workspace_dir, save_settings_to_disk, validate_workspace_dir,
};
use isocraft_core::storage::{
    WorkspaceStorageStats, clear_workspace_storage as core_clear_workspace_storage,
    compute_workspace_storage_stats,
};
use isocraft_core::update_catalog::{
    CatalogDownloadResult, CatalogUpdateEntry,
    download_catalog_update as core_download_catalog_update,
    search_microsoft_catalog as core_search_microsoft_catalog,
};
use isocraft_core::updates::{UpdateScanInfo, inspect_update_path as core_inspect_update_path};
use isocraft_core::winget_catalog::{
    DEFAULT_SEARCH_LIMIT, WingetSearchResponse, search_winget_catalog as core_search_winget_catalog,
};
use isocraft_core::workspace_state::{read_workspace_state_status, recover_workspace_async};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_updater::UpdaterExt;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppUpdateInfo {
    pub version: String,
    pub date: Option<String>,
    pub body: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppUpdateProgress {
    pub event: String,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub percent: Option<u8>,
}

fn settings_poison_err() -> ApiError {
    ApiError::new(ErrorCode::SettingsLockPoisoned, "Settings lock poisoned")
}

#[tauri::command]
pub(crate) async fn check_environment(
    app: AppHandle,
    state: State<'_, AppState>,
) -> CoreResult<EnvironmentStatus> {
    let settings = state
        .settings
        .lock()
        .map_err(|_| settings_poison_err())?
        .clone();
    let res_dir = app.path().resource_dir().ok();
    let status = tokio::task::spawn_blocking(move || {
        check_environment_status(res_dir.as_deref(), &settings)
    })
    .await
    .map_err(|e| ApiError::unknown(format!("Environment check task failed: {e}")))?;
    log_and_emit(
        &state,
        &app,
        "info",
        format!(
            "Environment check: admin={}, dism={}, wimlib={}, xorriso={}, oscdimg={}, free={:.1} GB",
            status.is_admin,
            status.dism.found,
            status.wimlib.found,
            status.xorriso.found,
            status.oscdimg.found,
            status.free_space_gb
        ),
    );
    Ok(status)
}

#[tauri::command]
pub(crate) fn get_settings(state: State<AppState>) -> CoreResult<AppSettings> {
    state
        .settings
        .lock()
        .map(|g| g.clone())
        .map_err(|_| settings_poison_err())
}

#[tauri::command]
pub(crate) async fn save_settings(
    app: AppHandle,
    state: State<'_, AppState>,
    mut new_settings: AppSettings,
) -> CoreResult<AppSettings> {
    let _io_guard = state.settings_io_lock.lock().await;

    let workspace_changed = {
        let guard = state.settings.lock().map_err(|_| settings_poison_err())?;
        let changed = !guard
            .workspace_dir
            .trim()
            .eq_ignore_ascii_case(new_settings.workspace_dir.trim());
        if state.process_guard.is_busy() && changed {
            return Err(ApiError::new(
                ErrorCode::CannotChangeWorkspaceWhileBusy,
                "Cannot change workspace directory while an image operation is running.",
            ));
        }
        if new_settings.window_width.is_none() {
            new_settings.window_width = guard.window_width;
        }
        if new_settings.window_height.is_none() {
            new_settings.window_height = guard.window_height;
        }
        if new_settings.window_maximized.is_none() {
            new_settings.window_maximized = guard.window_maximized;
        }
        changed
    };

    let oscdimg_opt = new_settings.oscdimg_path.clone();
    let workspace_raw = new_settings.workspace_dir.clone();
    tokio::task::spawn_blocking(move || -> CoreResult<()> {
        if let Some(ref oscdimg) = oscdimg_opt {
            let trimmed = oscdimg.trim();
            if !trimmed.is_empty() && !is_trusted_oscdimg_path(Path::new(trimmed)) {
                return Err(ApiError::new(
                    ErrorCode::OscdimgUntrusted,
                    "Selected oscdimg.exe must be a valid Microsoft-signed binary inside a protected Program Files directory.",
                ));
            }
        }
        validate_workspace_dir(&PathBuf::from(&workspace_raw))
    })
    .await
    .map_err(|e| ApiError::unknown(format!("Settings validation task failed: {e}")))??;

    // Re-check busy status right before committing to disk to prevent a TOCTOU race
    // if an image operation started while validation was running.
    if workspace_changed && state.process_guard.is_busy() {
        return Err(ApiError::new(
            ErrorCode::CannotChangeWorkspaceWhileBusy,
            "Cannot change workspace directory while an image operation is running.",
        ));
    }

    let settings_to_write = new_settings.clone();
    tokio::task::spawn_blocking(move || save_settings_to_disk(&settings_to_write))
        .await
        .map_err(|e| ApiError::unknown(format!("Settings write task failed: {e}")))??;

    {
        let mut guard = state.settings.lock().map_err(|_| settings_poison_err())?;
        *guard = new_settings.clone();
    }
    apply_window_theme(&app, &new_settings.theme);
    log_and_emit(
        &state,
        &app,
        "info",
        format!(
            "Settings saved (workspace: {}, theme: {}, lang: {})",
            new_settings.workspace_dir, new_settings.theme, new_settings.language
        ),
    );
    Ok(new_settings)
}

#[tauri::command]
pub(crate) async fn set_app_theme(
    app: AppHandle,
    state: State<'_, AppState>,
    theme: String,
) -> CoreResult<()> {
    apply_window_theme(&app, &theme);
    let _io_guard = state.settings_io_lock.lock().await;
    let updated = {
        let mut guard = state.settings.lock().map_err(|_| settings_poison_err())?;
        guard.theme = theme;
        guard.clone()
    };
    let _ = tokio::task::spawn_blocking(move || save_settings_to_disk(&updated)).await;
    Ok(())
}

#[tauri::command]
pub(crate) fn get_logs(state: State<AppState>) -> Vec<LogEntry> {
    state.logger.snapshot()
}

pub(crate) fn record_frontend_error(
    logger: &SessionLogger,
    message: &str,
    component_stack: Option<&str>,
) -> LogEntry {
    let sanitized = sanitize_frontend_error_log(message, component_stack);
    logger.record("error", sanitized)
}

#[tauri::command]
pub(crate) fn log_frontend_error(
    app: AppHandle,
    state: State<AppState>,
    message: String,
    component_stack: Option<String>,
) {
    let entry = record_frontend_error(&state.logger, &message, component_stack.as_deref());
    let _ = app.emit("app-log", &entry);
}

#[tauri::command]
pub(crate) async fn export_diagnostics(
    state: State<'_, AppState>,
    dest_path: String,
) -> CoreResult<String> {
    let workspace_dir = state
        .settings
        .lock()
        .map(|s| PathBuf::from(&s.workspace_dir))
        .unwrap_or_else(|_| default_workspace_dir());
    let entries = state.logger.snapshot();
    tokio::task::spawn_blocking(move || {
        SessionLogger::export_diagnostics_from_entries(
            &entries,
            &PathBuf::from(dest_path.trim()),
            &workspace_dir,
        )
    })
    .await
    .map_err(|e| ApiError::unknown(format!("Diagnostics export task failed: {e}")))?
}

#[tauri::command]
pub(crate) async fn inspect_image(
    app: AppHandle,
    state: State<'_, AppState>,
    path: String,
) -> CoreResult<ImageInspectionResult> {
    let Some(_busy) = state
        .process_guard
        .try_enter_busy_for(OperationKind::ImageInspect)
    else {
        return Err(ApiError::new(
            ErrorCode::AnotherImageOpRunning,
            "Another image operation is currently running.",
        ));
    };

    let res_dir = app.path().resource_dir().ok();
    let wimlib_path = tokio::task::spawn_blocking(move || {
        find_bundled_or_path(
            res_dir.as_deref(),
            &["wimlib/wimlib-imagex.exe", "wimlib-imagex.exe"],
            "wimlib-imagex.exe",
        )
        .path
        .map(PathBuf::from)
        .ok_or_else(|| {
            ApiError::new(
                ErrorCode::WimlibMissing,
                "wimlib-imagex.exe not found. Run scripts/fetch-tools.ps1.",
            )
        })
    })
    .await
    .map_err(|e| ApiError::unknown(format!("Tool lookup task failed: {e}")))??;

    let trimmed_path = path.trim().to_string();
    log_and_emit(
        &state,
        &app,
        "info",
        format!("Inspecting image: {trimmed_path}"),
    );
    let result = core_inspect_image(
        &PathBuf::from(&trimmed_path),
        &wimlib_path,
        Some(&state.process_guard),
    )
    .await?;
    log_and_emit(
        &state,
        &app,
        if result.is_valid_win11_client_x64 {
            "info"
        } else {
            "warn"
        },
        format!(
            "Inspection finished: kind={:?}, editions={}, valid_win11_x64={}, reason={:?}",
            result.source_kind,
            result.editions.len(),
            result.is_valid_win11_client_x64,
            result.blocking_reason
        ),
    );
    Ok(result)
}

#[tauri::command]
pub(crate) async fn load_image_catalog(
    app: AppHandle,
    state: State<'_, AppState>,
    source_path: String,
    source_kind: SourceKind,
    index: u32,
    force_refresh: Option<bool>,
) -> CoreResult<ImageCatalog> {
    let Some(_busy) = state
        .process_guard
        .try_enter_busy_for(OperationKind::CatalogLoad)
    else {
        return Err(ApiError::new(
            ErrorCode::AnotherImageOpRunning,
            "Another image operation is currently running.",
        ));
    };

    let settings = state
        .settings
        .lock()
        .map_err(|_| settings_poison_err())?
        .clone();
    let workspace_dir = PathBuf::from(&settings.workspace_dir);

    let res_dir = app.path().resource_dir().ok();
    let (dism_path, wimlib_path) =
        tokio::task::spawn_blocking(move || -> CoreResult<(PathBuf, PathBuf)> {
            let dism = find_dism()
                .path
                .map(PathBuf::from)
                .ok_or_else(|| ApiError::new(ErrorCode::DismNotFound, "dism.exe not found."))?;
            let wimlib = find_bundled_or_path(
                res_dir.as_deref(),
                &["wimlib/wimlib-imagex.exe", "wimlib-imagex.exe"],
                "wimlib-imagex.exe",
            )
            .path
            .map(PathBuf::from)
            .ok_or_else(|| {
                ApiError::new(ErrorCode::WimlibMissing, "wimlib-imagex.exe not found.")
            })?;
            Ok((dism, wimlib))
        })
        .await
        .map_err(|e| ApiError::unknown(format!("Tool lookup task failed: {e}")))??;

    let preferred_lang = match settings.language.trim().to_ascii_lowercase().as_str() {
        "ru" => Some("ru-RU"),
        "en" => Some("en-US"),
        _ => None,
    };

    let res = core_load_catalog(
        &dism_path,
        &wimlib_path,
        &PathBuf::from(source_path.trim()),
        &source_kind,
        index,
        &workspace_dir,
        force_refresh.unwrap_or(false),
        preferred_lang,
        Some(&state.process_guard),
        |msg| log_and_emit(&state, &app, "info", msg),
    )
    .await;
    drop(_busy);

    if let Err(ref e) = res {
        log_and_emit(&state, &app, "error", format!("Catalog load failed: {e}"));
    }
    res
}

#[tauri::command]
pub(crate) async fn scan_appx_dependencies(paths: Vec<String>) -> CoreResult<DependencyScanResult> {
    for raw in &paths {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && is_unc_or_device_path(Path::new(trimmed)) {
            return Err(ApiError::new(
                ErrorCode::UncPathNotAllowed,
                format!("UNC network or device paths are not allowed for '{trimmed}'."),
            )
            .with_param("path", trimmed));
        }
    }
    tokio::task::spawn_blocking(move || core_scan_deps(&paths))
        .await
        .map_err(|e| ApiError::unknown(format!("Dependency scan task failed: {e}")))
}

#[tauri::command]
pub(crate) async fn scan_update_path(path: String) -> CoreResult<UpdateScanInfo> {
    tokio::task::spawn_blocking(move || core_inspect_update_path(&PathBuf::from(path.trim())))
        .await
        .map_err(|e| ApiError::unknown(format!("Update scan task failed: {e}")))?
}

#[tauri::command]
pub(crate) async fn search_update_catalog(
    app: AppHandle,
    state: State<'_, AppState>,
    query: String,
    only_win11_x64: Option<bool>,
) -> CoreResult<Vec<CatalogUpdateEntry>> {
    let curl_path = tokio::task::spawn_blocking(|| {
        find_curl().path.map(PathBuf::from).ok_or_else(|| {
            ApiError::new(
                ErrorCode::CurlNotFound,
                "curl.exe not found on this Windows installation.",
            )
        })
    })
    .await
    .map_err(|e| ApiError::unknown(format!("Tool lookup task failed: {e}")))??;
    let filter = only_win11_x64.unwrap_or(true);
    log_and_emit(
        &state,
        &app,
        "info",
        format!("Searching Microsoft Update Catalog for '{query}' (win11_x64={filter})..."),
    );

    let res = core_search_microsoft_catalog(
        &curl_path,
        &query,
        filter,
        Some(&state.background_process_guard),
    )
    .await;
    match &res {
        Ok(entries) => log_and_emit(
            &state,
            &app,
            "info",
            format!(
                "Microsoft Update Catalog returned {} result(s).",
                entries.len()
            ),
        ),
        Err(e) => log_and_emit(
            &state,
            &app,
            "error",
            format!("Microsoft Update Catalog search failed: {e}"),
        ),
    }
    res
}

#[tauri::command]
pub(crate) async fn download_catalog_update(
    app: AppHandle,
    state: State<'_, AppState>,
    update_id: String,
    title: String,
    expected_size_bytes: Option<u64>,
) -> CoreResult<CatalogDownloadResult> {
    let Some(_busy) = state
        .process_guard
        .try_enter_busy_for(OperationKind::CatalogDownload)
    else {
        return Err(ApiError::new(
            ErrorCode::AnotherImageOrDownloadRunning,
            "Another image or download operation is currently running.",
        ));
    };

    let curl_path = tokio::task::spawn_blocking(|| {
        find_curl().path.map(PathBuf::from).ok_or_else(|| {
            ApiError::new(
                ErrorCode::CurlNotFound,
                "curl.exe not found on this Windows installation.",
            )
        })
    })
    .await
    .map_err(|e| ApiError::unknown(format!("Tool lookup task failed: {e}")))??;

    let workspace_dir = state
        .settings
        .lock()
        .map_err(|_| settings_poison_err())?
        .workspace_dir
        .clone();
    let workspace_path = PathBuf::from(workspace_dir);

    log_and_emit(
        &state,
        &app,
        "info",
        format!("Starting Microsoft Update Catalog download: {title} ({update_id})"),
    );

    let res = core_download_catalog_update(
        &curl_path,
        &update_id,
        expected_size_bytes.unwrap_or(0),
        &workspace_path,
        Some(&state.process_guard),
        |msg| log_and_emit(&state, &app, "info", msg),
        |progress| {
            let _ = app.emit("catalog-download-progress", &progress);
        },
    )
    .await;

    drop(_busy);

    if let Err(ref e) = res {
        let level = if e.is_cancelled() { "warn" } else { "error" };
        log_and_emit(
            &state,
            &app,
            level,
            format!("Catalog update download failed: {e}"),
        );
    }

    res
}

#[tauri::command]
pub(crate) async fn cancel_catalog_download(
    app: AppHandle,
    state: State<'_, AppState>,
) -> CoreResult<()> {
    if state
        .process_guard
        .cancel_operation_kind(OperationKind::CatalogDownload)
    {
        log_and_emit(
            &state,
            &app,
            "warn",
            "Catalog download cancellation requested; terminating curl...",
        );
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            state.process_guard.wait_until_idle(),
        )
        .await;
    }
    Ok(())
}

#[tauri::command]
pub(crate) async fn scan_driver_folder(path: String) -> CoreResult<DriverScanResult> {
    tokio::task::spawn_blocking(move || core_scan_driver_path(&PathBuf::from(path.trim())))
        .await
        .map_err(|e| ApiError::unknown(format!("Driver scan task failed: {e}")))?
}

#[tauri::command]
pub(crate) async fn list_host_drivers(
    app: AppHandle,
    state: State<'_, AppState>,
) -> CoreResult<Vec<InstalledDriverInfo>> {
    let Some(_busy) = state
        .process_guard
        .try_enter_busy_for(OperationKind::DriverExport)
    else {
        return Err(ApiError::new(
            ErrorCode::AnotherImageOpRunning,
            "Another image operation is currently running.",
        ));
    };

    log_and_emit(
        &state,
        &app,
        "info",
        "Querying third-party drivers installed on this PC...",
    );
    let res = core_list_host_drivers(Some(&state.process_guard)).await;
    drop(_busy);
    match &res {
        Ok(items) => {
            if let Ok(mut cache) = state.cached_host_drivers.lock() {
                *cache = Some(items.clone());
            }
            log_and_emit(
                &state,
                &app,
                "info",
                format!("Found {} third-party driver(s) on this PC.", items.len()),
            );
        }
        Err(e) => log_and_emit(
            &state,
            &app,
            "error",
            format!("Failed querying host drivers: {e}"),
        ),
    }
    res
}

#[tauri::command]
pub(crate) async fn export_host_drivers(
    app: AppHandle,
    state: State<'_, AppState>,
    request: HostDriverExportRequest,
) -> CoreResult<HostDriverExportResult> {
    let Some(_busy) = state
        .process_guard
        .try_enter_busy_for(OperationKind::DriverExport)
    else {
        return Err(ApiError::new(
            ErrorCode::AnotherImageOpRunning,
            "Another image operation is currently running.",
        ));
    };

    let (dism_path, pnputil_path) =
        tokio::task::spawn_blocking(|| -> CoreResult<(PathBuf, PathBuf)> {
            let dism = find_dism()
                .path
                .map(PathBuf::from)
                .ok_or_else(|| ApiError::new(ErrorCode::DismNotFound, "dism.exe not found."))?;
            let pnputil = find_pnputil().path.map(PathBuf::from).ok_or_else(|| {
                ApiError::new(
                    ErrorCode::PnputilNotFound,
                    "pnputil.exe not found in Windows directory.",
                )
            })?;
            Ok((dism, pnputil))
        })
        .await
        .map_err(|e| ApiError::unknown(format!("Tool lookup task failed: {e}")))??;

    let workspace_dir = state
        .settings
        .lock()
        .map_err(|_| settings_poison_err())?
        .workspace_dir
        .clone();
    let session_dir = PathBuf::from(&workspace_dir).join("session_current");

    let cached_drivers = state
        .cached_host_drivers
        .lock()
        .ok()
        .and_then(|g| g.clone());
    let host_drivers = if !request.export_all && !request.auto_split_storage {
        Vec::new()
    } else if let Some(cached) = cached_drivers {
        cached
    } else {
        let fresh = core_list_host_drivers(Some(&state.process_guard)).await?;
        if let Ok(mut cache) = state.cached_host_drivers.lock() {
            *cache = Some(fresh.clone());
        }
        fresh
    };

    let res = core_export_host_drivers(
        &dism_path,
        &pnputil_path,
        &request,
        &host_drivers,
        Some(&session_dir),
        Some(&state.process_guard),
        |msg| log_and_emit(&state, &app, "info", msg),
        |progress| {
            let _ = app.emit("driver-export-progress", &progress);
        },
    )
    .await;
    drop(_busy);

    match &res {
        Ok(out) => log_and_emit(
            &state,
            &app,
            "info",
            format!(
                "Host driver export finished: exported={}, failed={}, destination={}",
                out.exported_count,
                out.failed.len(),
                out.destination_dir
            ),
        ),
        Err(e) => {
            let level = if e.is_cancelled() { "warn" } else { "error" };
            log_and_emit(
                &state,
                &app,
                level,
                format!("Host driver export failed: {e}"),
            );
        }
    }
    res
}

#[tauri::command]
pub(crate) async fn cancel_driver_export(
    app: AppHandle,
    state: State<'_, AppState>,
) -> CoreResult<()> {
    if state
        .process_guard
        .cancel_operation_kind(OperationKind::DriverExport)
    {
        log_and_emit(
            &state,
            &app,
            "warn",
            "Host driver export cancellation requested...",
        );
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            state.process_guard.wait_until_idle(),
        )
        .await;
    }
    Ok(())
}

#[tauri::command]
pub(crate) async fn scan_custom_file_path(path: String) -> CoreResult<FileScanResult> {
    tokio::task::spawn_blocking(move || core_scan_custom_file_path(&PathBuf::from(path.trim())))
        .await
        .map_err(|e| ApiError::unknown(format!("File scan task failed: {e}")))?
}

#[tauri::command]
pub(crate) async fn scan_post_setup_file(path: String) -> CoreResult<PostSetupFileScanResult> {
    tokio::task::spawn_blocking(move || core_scan_post_setup_file(&PathBuf::from(path.trim())))
        .await
        .map_err(|e| ApiError::unknown(format!("Post-Setup file scan task failed: {e}")))?
}

#[tauri::command]
pub(crate) async fn preview_post_setup(
    plan: PostSetupBuildPlan,
    autounattend_path: Option<String>,
    target: Option<String>,
) -> CoreResult<PostSetupPreview> {
    tokio::task::spawn_blocking(move || {
        let xml_path = autounattend_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let tgt = target.unwrap_or_else(|| "iso".to_string());
        core_preview_post_setup(&plan, xml_path.as_deref(), &tgt)
    })
    .await
    .map_err(|e| ApiError::unknown(format!("Post-Setup preview task failed: {e}")))?
}

#[tauri::command]
pub(crate) async fn search_winget_packages(
    app: AppHandle,
    state: State<'_, AppState>,
    query: String,
    source: WingetSource,
    force_refresh: Option<bool>,
    limit: Option<usize>,
) -> CoreResult<WingetSearchResponse> {
    let (curl_path, tar_path, winsqlite_path) =
        tokio::task::spawn_blocking(|| -> CoreResult<(PathBuf, PathBuf, PathBuf)> {
            let curl = find_curl().path.map(PathBuf::from).ok_or_else(|| {
                ApiError::new(
                    ErrorCode::CurlNotFound,
                    "curl.exe not found on this Windows installation.",
                )
            })?;
            let tar = find_tar().path.map(PathBuf::from).ok_or_else(|| {
                ApiError::new(
                    ErrorCode::TarNotFound,
                    "tar.exe not found on this Windows installation.",
                )
            })?;
            let winsqlite = find_winsqlite3().path.map(PathBuf::from).ok_or_else(|| {
                ApiError::new(
                    ErrorCode::WinsqliteNotFound,
                    "winsqlite3.dll not found on this Windows installation.",
                )
            })?;
            Ok((curl, tar, winsqlite))
        })
        .await
        .map_err(|e| ApiError::unknown(format!("Tool lookup task failed: {e}")))??;

    let workspace_dir = state
        .settings
        .lock()
        .map_err(|_| settings_poison_err())?
        .workspace_dir
        .clone();
    let workspace_path = PathBuf::from(workspace_dir);

    let res = core_search_winget_catalog(
        &curl_path,
        &tar_path,
        &winsqlite_path,
        &workspace_path,
        &query,
        source,
        force_refresh.unwrap_or(false),
        limit.unwrap_or(DEFAULT_SEARCH_LIMIT),
        &state.winget_index_lock,
        Some(&state.background_process_guard),
        |msg| log_and_emit(&state, &app, "info", msg),
    )
    .await;

    if let Err(ref e) = res {
        log_and_emit(
            &state,
            &app,
            "error",
            format!("Winget catalog search failed: {e}"),
        );
    }
    res
}

#[tauri::command]
pub(crate) async fn preview_reg_file(path: String) -> CoreResult<RegFilePreview> {
    tokio::task::spawn_blocking(move || core_preview_reg_file(&PathBuf::from(path.trim())))
        .await
        .map_err(|e| ApiError::unknown(format!("Registry preview task failed: {e}")))?
}

#[tauri::command]
pub(crate) async fn validate_autounattend(path: String) -> CoreResult<AutounattendValidation> {
    tokio::task::spawn_blocking(move || core_validate_autounattend(&PathBuf::from(path.trim())))
        .await
        .map_err(|e| ApiError::unknown(format!("Autounattend validation task failed: {e}")))
}

#[tauri::command]
pub(crate) async fn export_preset(
    app: AppHandle,
    state: State<'_, AppState>,
    path: String,
    preset: StudioPreset,
) -> CoreResult<String> {
    let path_clone = path.trim().to_string();
    let saved = tokio::task::spawn_blocking(move || {
        export_preset_to_file(&PathBuf::from(&path_clone), preset)
    })
    .await
    .map_err(|e| ApiError::unknown(format!("Preset export task failed: {e}")))??;
    log_and_emit(&state, &app, "info", format!("Preset exported: {saved}"));
    Ok(saved)
}

#[tauri::command]
pub(crate) async fn import_preset(
    app: AppHandle,
    state: State<'_, AppState>,
    path: String,
) -> CoreResult<PresetImportResult> {
    let path_clone = path.trim().to_string();
    let res =
        tokio::task::spawn_blocking(move || import_preset_from_file(&PathBuf::from(&path_clone)))
            .await
            .map_err(|e| ApiError::unknown(format!("Preset import task failed: {e}")))??;
    if res.missing_paths.is_empty() {
        log_and_emit(
            &state,
            &app,
            "info",
            format!("Preset imported cleanly: {path}"),
        );
    } else {
        log_and_emit(
            &state,
            &app,
            "warn",
            format!(
                "Preset imported ({path}) with {} missing local path(s).",
                res.missing_paths.len()
            ),
        );
    }
    Ok(res)
}

const ALLOWED_EXTERNAL_URLS: [&str; 5] = [
    "https://www.microsoft.com/software-download/windows11",
    "https://uupdump.net/",
    "https://www.catalog.update.microsoft.com/",
    "https://github.com/Lunqasd1337/ISOCraft",
    "https://github.com/Lunqasd1337/ISOCraft/releases",
];

fn is_allowed_external_url(url: &str) -> bool {
    ALLOWED_EXTERNAL_URLS.contains(&url)
}

fn validate_reveal_path_input(path: &str) -> CoreResult<String> {
    let trimmed = path.trim().to_string();
    if trimmed.is_empty()
        || trimmed.contains('"')
        || trimmed.contains('\r')
        || trimmed.contains('\n')
        || trimmed.contains('\0')
    {
        return Err(ApiError::new(
            ErrorCode::FilePathNotFound,
            format!("Path does not exist: {trimmed}"),
        )
        .with_param("path", trimmed));
    }
    Ok(trimmed)
}

#[tauri::command]
pub(crate) async fn open_external_url(url: String) -> CoreResult<()> {
    if !is_allowed_external_url(&url) {
        return Err(ApiError::new(
            ErrorCode::UnsupportedExternalUrl,
            "Unsupported external URL.",
        ));
    }
    tokio::task::spawn_blocking(move || -> CoreResult<()> {
        #[cfg(windows)]
        {
            let explorer = find_explorer().path.ok_or_else(|| {
                ApiError::new(
                    ErrorCode::ExplorerNotFound,
                    "explorer.exe not found in Windows directory.",
                )
            })?;
            std::process::Command::new(explorer)
                .arg(&url)
                .spawn()
                .map_err(|e| {
                    ApiError::new(
                        ErrorCode::FailedOpenBrowser,
                        format!("Failed to open browser: {e}"),
                    )
                    .with_param("details", e.to_string())
                })?;
        }
        Ok(())
    })
    .await
    .map_err(|e| ApiError::unknown(format!("Open URL task failed: {e}")))?
}

#[tauri::command]
pub(crate) async fn reveal_in_explorer(path: String) -> CoreResult<()> {
    let trimmed = validate_reveal_path_input(&path)?;
    tokio::task::spawn_blocking(move || -> CoreResult<()> {
        let target = Path::new(&trimmed);
        if !target.exists() {
            return Err(ApiError::new(
                ErrorCode::FilePathNotFound,
                format!("Path does not exist: {trimmed}"),
            )
            .with_param("path", trimmed));
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let explorer = find_explorer().path.ok_or_else(|| {
                ApiError::new(
                    ErrorCode::ExplorerNotFound,
                    "explorer.exe not found in Windows directory.",
                )
            })?;
            let canonical = std::fs::canonicalize(target)
                .map(|p| strip_windows_verbatim_prefix(&p))
                .unwrap_or_else(|_| target.to_path_buf());
            let display_path = canonical.to_string_lossy().replace('"', "");
            std::process::Command::new(explorer)
                .raw_arg(format!("/select,\"{display_path}\""))
                .spawn()
                .map_err(|e| {
                    ApiError::new(
                        ErrorCode::FailedOpenBrowser,
                        format!("Failed to open Explorer: {e}"),
                    )
                    .with_param("details", e.to_string())
                })?;
        }
        Ok(())
    })
    .await
    .map_err(|e| ApiError::unknown(format!("Reveal in Explorer task failed: {e}")))?
}

#[tauri::command]
pub(crate) async fn check_app_update(app: AppHandle) -> CoreResult<Option<AppUpdateInfo>> {
    let updater = app
        .updater_builder()
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| {
            ApiError::new(
                ErrorCode::UpdaterInitFailed,
                format!("Failed initializing updater: {e}"),
            )
            .with_param("details", e.to_string())
        })?;

    let update = updater.check().await.map_err(|e| {
        ApiError::new(
            ErrorCode::UpdaterCheckFailed,
            format!("Failed checking for updates: {e}"),
        )
        .with_param("details", e.to_string())
    })?;

    Ok(update.map(|u| AppUpdateInfo {
        version: u.version,
        date: u
            .date
            .map(|d| format!("{:04}-{:02}-{:02}", d.year(), d.month() as u8, d.day())),
        body: u.body,
    }))
}

#[tauri::command]
pub(crate) async fn install_app_update(
    app: AppHandle,
    state: State<'_, AppState>,
) -> CoreResult<()> {
    let Some(_busy) = state
        .process_guard
        .try_enter_busy_for(OperationKind::AppUpdate)
    else {
        return Err(ApiError::new(
            ErrorCode::AnotherBuildRunning,
            "Another build or image operation is currently running.",
        ));
    };

    let workspace_dir = state
        .settings
        .lock()
        .map(|s| PathBuf::from(&s.workspace_dir))
        .unwrap_or_else(|_| default_workspace_dir());
    let (ws, ws_corrupted) =
        tokio::task::spawn_blocking(move || read_workspace_state_status(&workspace_dir))
            .await
            .map_err(|e| ApiError::unknown(format!("Workspace state task failed: {e}")))?;
    if ws_corrupted || !ws.active_mounts.is_empty() || !ws.loaded_hives.is_empty() {
        return Err(ApiError::new(
            ErrorCode::CannotUpdateDirtyWorkspace,
            "Cannot install application update while mounts or registry hives are active. Run workspace recovery first.",
        ));
    }

    log_and_emit(&state, &app, "info", "Checking for application updates...");
    let updater = app
        .updater_builder()
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| {
            ApiError::new(
                ErrorCode::UpdaterInitFailed,
                format!("Failed initializing updater: {e}"),
            )
            .with_param("details", e.to_string())
        })?;

    let update = updater
        .check()
        .await
        .map_err(|e| {
            ApiError::new(
                ErrorCode::UpdaterCheckFailed,
                format!("Failed checking for updates: {e}"),
            )
            .with_param("details", e.to_string())
        })?
        .ok_or_else(|| {
            ApiError::new(
                ErrorCode::NoAppUpdateAvailable,
                "No application update is currently available.",
            )
        })?;

    log_and_emit(
        &state,
        &app,
        "info",
        format!("Downloading ISOCraft v{} update...", update.version),
    );

    let started = AtomicBool::new(false);
    let downloaded = Arc::new(AtomicU64::new(0));
    let total_known = Arc::new(AtomicU64::new(0));
    let last_progress_emit = Arc::new(Mutex::new(None::<Instant>));
    let downloaded_finish = Arc::clone(&downloaded);
    let total_finish = Arc::clone(&total_known);
    let app_chunk = app.clone();
    let app_finish = app.clone();

    update
        .download_and_install(
            move |chunk_len, content_len| {
                if !started.swap(true, Ordering::SeqCst) {
                    if let Some(total) = content_len {
                        total_known.store(total, Ordering::SeqCst);
                    }
                    let total_opt = content_len.filter(|&v| v > 0);
                    let _ = app_chunk.emit(
                        "app-update-progress",
                        AppUpdateProgress {
                            event: "started".to_string(),
                            downloaded_bytes: 0,
                            total_bytes: total_opt,
                            percent: total_opt.map(|_| 0),
                        },
                    );
                }

                let cur =
                    downloaded.fetch_add(chunk_len as u64, Ordering::SeqCst) + chunk_len as u64;
                let total_raw = total_known.load(Ordering::SeqCst);
                let total_opt = if total_raw > 0 { Some(total_raw) } else { None };
                let pct = total_opt
                    .map(|t| ((cur as f64 / t as f64) * 100.0).round().clamp(0.0, 100.0) as u8);
                let should_emit = {
                    let mut last_guard =
                        last_progress_emit.lock().unwrap_or_else(|e| e.into_inner());
                    let now = Instant::now();
                    match *last_guard {
                        Some(prev) if now.duration_since(prev) < Duration::from_millis(120) => {
                            false
                        }
                        _ => {
                            *last_guard = Some(now);
                            true
                        }
                    }
                };
                if should_emit {
                    let _ = app_chunk.emit(
                        "app-update-progress",
                        AppUpdateProgress {
                            event: "progress".to_string(),
                            downloaded_bytes: cur,
                            total_bytes: total_opt,
                            percent: pct,
                        },
                    );
                }
            },
            move || {
                let total_raw = total_finish.load(Ordering::SeqCst);
                let total_opt = if total_raw > 0 { Some(total_raw) } else { None };
                let _ = app_finish.emit(
                    "app-update-progress",
                    AppUpdateProgress {
                        event: "finished".to_string(),
                        downloaded_bytes: downloaded_finish.load(Ordering::SeqCst),
                        total_bytes: total_opt,
                        percent: Some(100),
                    },
                );
            },
        )
        .await
        .map_err(|e| ApiError::unknown(format!("Failed downloading or installing update: {e}")))?;

    drop(_busy);
    log_and_emit(
        &state,
        &app,
        "info",
        "Application update installed; restarting...",
    );
    app.restart();
}

#[tauri::command]
pub(crate) async fn get_workspace_storage_stats(
    state: State<'_, AppState>,
) -> CoreResult<WorkspaceStorageStats> {
    let workspace_dir = state
        .settings
        .lock()
        .map(|s| PathBuf::from(&s.workspace_dir))
        .map_err(|_| settings_poison_err())?;
    tokio::task::spawn_blocking(move || compute_workspace_storage_stats(&workspace_dir))
        .await
        .map_err(|e| ApiError::unknown(format!("Storage stats task failed: {e}")))
}

#[tauri::command]
pub(crate) async fn clear_workspace_storage(
    app: AppHandle,
    state: State<'_, AppState>,
    target: String,
) -> CoreResult<WorkspaceStorageStats> {
    let Some(_busy) = state
        .process_guard
        .try_enter_busy_for(OperationKind::StorageClear)
    else {
        return Err(ApiError::new(
            ErrorCode::CannotClearCacheWhileBusy,
            "Cannot clear workspace cache while an image operation is running.",
        ));
    };
    let workspace_dir = state
        .settings
        .lock()
        .map(|s| PathBuf::from(&s.workspace_dir))
        .map_err(|_| settings_poison_err())?;
    let target_trimmed = target.trim().to_string();
    let cache_write_guard = if target_trimmed == "cache" {
        Some(Arc::clone(&state.winget_index_lock).write_owned().await)
    } else {
        None
    };
    let ws_clone = workspace_dir.clone();
    let (freed, stats) =
        tokio::task::spawn_blocking(move || -> CoreResult<(u64, WorkspaceStorageStats)> {
            let _hold = cache_write_guard;
            let freed = core_clear_workspace_storage(&ws_clone, &target_trimmed)?;
            let stats = compute_workspace_storage_stats(&ws_clone);
            Ok((freed, stats))
        })
        .await
        .map_err(|e| ApiError::unknown(format!("Storage clear task failed: {e}")))??;
    log_and_emit(
        &state,
        &app,
        "info",
        format!("Cleared workspace '{target}' ({freed} bytes freed)."),
    );
    Ok(stats)
}

#[tauri::command]
pub(crate) async fn start_build(
    app: AppHandle,
    state: State<'_, AppState>,
    config: BuildConfig,
) -> CoreResult<String> {
    crate::pipeline::run_build_pipeline(app, state, config).await
}

#[tauri::command]
pub(crate) async fn cancel_build(app: AppHandle, state: State<'_, AppState>) -> CoreResult<()> {
    log_and_emit(
        &state,
        &app,
        "warn",
        "Build cancellation requested; terminating active processes...",
    );
    state.process_guard.kill_all_tracked_trees();

    // Wait for the active build/catalog task to unwind its own /Discard and cleanup
    let waited = tokio::time::timeout(
        Duration::from_secs(30),
        state.process_guard.wait_until_idle(),
    )
    .await;

    if waited.is_err() {
        log_and_emit(
            &state,
            &app,
            "error",
            "Timed out waiting for active operation to stop cleanly.",
        );
        return Err(ApiError::new(
            ErrorCode::CancelTimeout,
            "Timed out waiting for active operation to stop; retry cancellation or workspace recovery.",
        ));
    }

    let workspace_dir = state
        .settings
        .lock()
        .map(|s| PathBuf::from(&s.workspace_dir))
        .unwrap_or_else(|_| default_workspace_dir());
    let (ws, ws_corrupted) =
        tokio::task::spawn_blocking(move || read_workspace_state_status(&workspace_dir))
            .await
            .map_err(|e| ApiError::unknown(format!("Workspace state task failed: {e}")))?;
    if ws_corrupted || !ws.active_mounts.is_empty() || !ws.loaded_hives.is_empty() {
        recover_workspace(app, state).await?;
    }
    Ok(())
}

#[tauri::command]
pub(crate) async fn recover_workspace(
    app: AppHandle,
    state: State<'_, AppState>,
) -> CoreResult<String> {
    let Some(_busy) = state
        .process_guard
        .try_enter_busy_for(OperationKind::Recovery)
    else {
        return Err(ApiError::new(
            ErrorCode::CannotRecoverWhileBusy,
            "Cannot recover workspace while an image operation is running.",
        ));
    };

    let workspace_dir = state
        .settings
        .lock()
        .map(|s| PathBuf::from(&s.workspace_dir))
        .unwrap_or_else(|_| default_workspace_dir());

    let dism_path = tokio::task::spawn_blocking(|| {
        find_dism()
            .path
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("dism.exe"))
    })
    .await
    .map_err(|e| ApiError::unknown(format!("Tool lookup task failed: {e}")))?;

    log_and_emit(
        &state,
        &app,
        "warn",
        "Starting workspace recovery (DISM cleanup & state reset)...",
    );

    recover_workspace_async(&dism_path, &workspace_dir, unload_hive_by_name, |msg| {
        log_and_emit(&state, &app, "info", msg);
    })
    .await?;

    let session_dir = workspace_dir.join("session_current");
    cleanup_session_dir_if_clean(&state, &app, &workspace_dir, &session_dir).await;

    log_and_emit(&state, &app, "info", "Workspace recovery completed.");
    Ok("recovered".to_string())
}

#[tauri::command]
pub(crate) async fn force_cancel_and_close(
    app: AppHandle,
    state: State<'_, AppState>,
) -> CoreResult<()> {
    log_and_emit(
        &state,
        &app,
        "warn",
        "Force closing requested: terminating active child processes and cleaning workspace...",
    );
    state.process_guard.kill_all_tracked_trees();
    state.background_process_guard.kill_all_tracked_trees();
    let waited = tokio::time::timeout(
        Duration::from_secs(10),
        state.process_guard.wait_until_idle(),
    )
    .await;

    if waited.is_ok() {
        let workspace_dir = state
            .settings
            .lock()
            .map(|s| PathBuf::from(&s.workspace_dir))
            .unwrap_or_else(|_| default_workspace_dir());
        let (ws, ws_corrupted) =
            tokio::task::spawn_blocking(move || read_workspace_state_status(&workspace_dir))
                .await
                .map_err(|e| ApiError::unknown(format!("Workspace state task failed: {e}")))?;
        if ws_corrupted || !ws.active_mounts.is_empty() || !ws.loaded_hives.is_empty() {
            let _ = recover_workspace(app.clone(), state).await;
        }
    } else {
        log_and_emit(
            &state,
            &app,
            "warn",
            "Active operation did not become idle within force-close timeout; exiting now.",
        );
    }

    app.exit(0);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use isocraft_core::error::ErrorParam;
    use isocraft_core::logger::MAX_FRONTEND_ERROR_LOG_BYTES;

    #[test]
    fn record_frontend_error_sanitizes_caps_8kib_and_records_entry() {
        let logger = SessionLogger::new();
        let long_msg = "Ошибка_".repeat(2000);
        let entry = record_frontend_error(
            &logger,
            &format!("\x1b[31m{long_msg}\x00"),
            Some("  at App\x07\r\n  at Root  "),
        );
        assert_eq!(entry.level, "error");
        assert!(entry.message.len() <= MAX_FRONTEND_ERROR_LOG_BYTES);
        assert!(entry.message.ends_with(" [truncated]"));
        assert!(!entry.message.contains('\x1b'));
        assert!(!entry.message.contains('\x00'));

        let empty_entry = record_frontend_error(&logger, "   \r\n\t ", None);
        assert_eq!(empty_entry.level, "error");
        assert!(empty_entry.message.contains("empty message"));
        assert_eq!(logger.snapshot().len(), 2);
    }

    #[test]
    fn external_url_allowlist_and_reveal_path_validation() {
        for url in ALLOWED_EXTERNAL_URLS {
            assert!(is_allowed_external_url(url), "expected allowed: {url}");
        }
        assert!(!is_allowed_external_url("http://uupdump.net/"));
        assert!(!is_allowed_external_url("https://uupdump.net/extra"));
        assert!(!is_allowed_external_url("https://evil.example.com"));

        assert_eq!(
            validate_reveal_path_input("  C:\\out\\win11.iso  ").unwrap(),
            "C:\\out\\win11.iso"
        );
        for bad in [
            "",
            "   ",
            "C:\\bad\"path",
            "C:\\a\rb",
            "C:\\a\nb",
            "C:\\a\0b",
        ] {
            let err = validate_reveal_path_input(bad).unwrap_err();
            assert_eq!(err.code, ErrorCode::FilePathNotFound);
        }
    }

    #[tokio::test]
    async fn scan_appx_dependencies_rejects_unc_path() {
        let unc = r"\\server\share\dep.appx";
        let err = scan_appx_dependencies(vec![unc.to_string()])
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::UncPathNotAllowed);
        assert_eq!(
            err.params.get("path"),
            Some(&ErrorParam::Text(unc.to_string()))
        );
    }
}
