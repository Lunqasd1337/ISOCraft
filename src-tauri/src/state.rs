use isocraft_core::apps::AddAppxRequest;
use isocraft_core::drivers::{DriversBuildPlan, InstalledDriverInfo};
use isocraft_core::features::{CapabilityAddItem, FeatureEnableItem};
use isocraft_core::files::FilesBuildPlan;
use isocraft_core::image::{SourceKind, clear_readonly_recursive};
use isocraft_core::logger::SessionLogger;
use isocraft_core::post_setup::PostSetupBuildPlan;
use isocraft_core::process::ProcessGuard;
use isocraft_core::registry::RegistryBuildPlan;
use isocraft_core::services::ServicesBuildPlan;
use isocraft_core::settings::AppSettings;
use isocraft_core::updates::UpdatesBuildPlan;
use isocraft_core::wim::{InstallOutputFormat, parse_dism_progress, parse_wimlib_progress};
use isocraft_core::workspace_state::read_workspace_state_status;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, Manager, Theme};

pub struct AppState {
    pub settings: Mutex<AppSettings>,
    pub logger: SessionLogger,
    pub process_guard: ProcessGuard,
    pub background_process_guard: ProcessGuard,
    pub winget_index_lock: std::sync::Arc<tokio::sync::RwLock<()>>,
    pub cached_host_drivers: Mutex<Option<Vec<InstalledDriverInfo>>>,
    pub settings_io_lock: tokio::sync::Mutex<()>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildProgressEvent {
    pub step: u8,
    pub total_steps: u8,
    pub phase_key: String,
    pub percent: f32,
    pub message: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AppsBuildPlan {
    pub remove_families: Vec<String>,
    pub add_packages: Vec<AddAppxRequest>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FeaturesBuildPlan {
    pub enable: Vec<FeatureEnableItem>,
    pub disable: Vec<String>,
    pub capabilities_add: Vec<CapabilityAddItem>,
    pub capabilities_remove: Vec<String>,
    pub default_sxs_path: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildConfig {
    pub source_path: String,
    pub source_kind: SourceKind,
    pub selected_index: u32,
    pub target: String, // "iso" | "image"
    pub install_format: InstallOutputFormat,
    pub output_path: String,
    pub autounattend_path: Option<String>,
    pub add_generic_ei_cfg: bool,
    pub uefi_no_prompt: bool,
    pub volume_label: String,
    #[serde(default)]
    pub apps: AppsBuildPlan,
    #[serde(default)]
    pub features: FeaturesBuildPlan,
    #[serde(default)]
    pub services: ServicesBuildPlan,
    #[serde(default)]
    pub updates: UpdatesBuildPlan,
    #[serde(default)]
    pub drivers: DriversBuildPlan,
    #[serde(default)]
    pub registry: RegistryBuildPlan,
    #[serde(default)]
    pub files: FilesBuildPlan,
    #[serde(default)]
    pub post_setup: PostSetupBuildPlan,
}

pub(crate) fn log_and_emit(
    state: &AppState,
    app: &AppHandle,
    level: &str,
    message: impl Into<String>,
) {
    let entry = state.logger.record(level, message);
    let _ = app.emit("app-log", &entry);
}

pub(crate) fn emit_progress(
    app: &AppHandle,
    step: u8,
    total_steps: u8,
    phase_key: &str,
    percent: f32,
    message: impl Into<String>,
) {
    let payload = BuildProgressEvent {
        step,
        total_steps,
        phase_key: phase_key.to_string(),
        percent,
        message: message.into(),
    };
    let _ = app.emit("build-progress", &payload);
}

#[derive(Clone, Copy)]
pub(crate) enum ProgressTool {
    Dism,
    Wimlib,
}

#[derive(Clone, Copy)]
pub(crate) struct ProgressSpec<'a> {
    pub step: u8,
    pub phase_key: &'a str,
    pub start_pct: f32,
    pub end_pct: f32,
    pub tool: ProgressTool,
}

pub(crate) fn log_with_progress(
    state: &AppState,
    app: &AppHandle,
    spec: ProgressSpec<'_>,
    last_pct: &mut f32,
    line: &str,
) {
    log_and_emit(state, app, "info", line);
    let parsed = match spec.tool {
        ProgressTool::Dism => parse_dism_progress(line),
        ProgressTool::Wimlib => parse_wimlib_progress(line),
    };
    if let Some(sub_pct) = parsed {
        let mapped = spec.start_pct + (spec.end_pct - spec.start_pct) * (sub_pct / 100.0);
        if mapped >= *last_pct + 0.5 || (sub_pct >= 100.0 && mapped > *last_pct) {
            *last_pct = mapped;
            emit_progress(app, spec.step, 9, spec.phase_key, mapped, line.trim());
        }
    }
}

pub(crate) async fn cleanup_session_dir_if_clean(
    state: &AppState,
    app: &AppHandle,
    workspace_dir: &Path,
    session_dir: &Path,
) {
    let ws_dir_clone = workspace_dir.to_path_buf();
    let dir_clone = session_dir.to_path_buf();
    let res = tokio::task::spawn_blocking(move || -> Option<std::io::Result<()>> {
        let (ws, is_corrupted) = read_workspace_state_status(&ws_dir_clone);
        if is_corrupted || ws.is_dirty() {
            return None;
        }
        if !dir_clone.exists() {
            return Some(Ok(()));
        }
        let _ = clear_readonly_recursive(&dir_clone);
        Some(std::fs::remove_dir_all(&dir_clone))
    })
    .await;
    match res {
        Ok(None) => log_and_emit(
            state,
            app,
            "warn",
            "Skipping session_current cleanup because active WIM mounts or registry hives remain.",
        ),
        Ok(Some(Ok(()))) => {
            if !session_dir.exists() {
                log_and_emit(
                    state,
                    app,
                    "info",
                    "Cleaned up temporary session_current workspace.",
                );
            }
        }
        Ok(Some(Err(e))) => log_and_emit(
            state,
            app,
            "warn",
            format!("Could not fully clean session_current: {e}"),
        ),
        Err(e) => log_and_emit(
            state,
            app,
            "warn",
            format!("Session cleanup task failed: {e}"),
        ),
    }
}

pub(crate) fn apply_window_theme(app: &AppHandle, theme: &str) {
    if let Some(win) = app.get_webview_window("main") {
        let tauri_theme = match theme {
            "light" => Some(Theme::Light),
            "dark" => Some(Theme::Dark),
            _ => None,
        };
        let _ = win.set_theme(tauri_theme);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deserializes_minimal_build_config_with_camel_case_and_defaults() {
        let json = r#"{
          "sourcePath": "D:\\Win11.iso",
          "sourceKind": "iso",
          "selectedIndex": 1,
          "target": "iso",
          "installFormat": "wim",
          "outputPath": "D:\\out.iso",
          "autounattendPath": null,
          "addGenericEiCfg": false,
          "uefiNoPrompt": true,
          "volumeLabel": "WIN11_CUSTOM"
        }"#;
        let cfg: BuildConfig = serde_json::from_str(json).unwrap();
        assert_eq!(cfg.source_path, r"D:\Win11.iso");
        assert_eq!(cfg.source_kind, SourceKind::Iso);
        assert_eq!(cfg.selected_index, 1);
        assert!(cfg.apps.remove_families.is_empty());
        assert!(cfg.features.enable.is_empty());
        assert!(cfg.services.changes.is_empty());
        assert!(!cfg.updates.run_component_cleanup);
        assert!(cfg.drivers.items.is_empty());
        assert!(cfg.registry.reg_files.is_empty());
        assert!(cfg.files.items.is_empty());
        assert!(cfg.post_setup.items.is_empty());
    }

    #[test]
    fn serializes_build_progress_event_as_camel_case() {
        let ev = BuildProgressEvent {
            step: 3,
            total_steps: 9,
            phase_key: "step_mount_rw".to_string(),
            percent: 26.5,
            message: "Mounting...".to_string(),
        };
        let val = serde_json::to_value(&ev).unwrap();
        assert_eq!(val["step"], 3);
        assert_eq!(val["totalSteps"], 9);
        assert_eq!(val["phaseKey"], "step_mount_rw");
        assert_eq!(val["percent"], 26.5);
        assert_eq!(val["message"], "Mounting...");
    }
}
