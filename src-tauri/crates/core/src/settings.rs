use crate::error::{ApiError, CoreResult, ErrorCode};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::fs_utils::{
    is_path_overlapping_dir, is_symlink_or_reparse, is_unc_or_device_path,
    normalize_path_for_prefix, system_windows_dir, write_file_atomic,
};

static SETTINGS_FILE_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    pub workspace_dir: String,
    pub oscdimg_path: Option<String>,
    pub theme: String,
    pub language: String,
    #[serde(default)]
    pub window_width: Option<u32>,
    #[serde(default)]
    pub window_height: Option<u32>,
    #[serde(default)]
    pub window_maximized: Option<bool>,
}

fn valid_abs_dir_candidate(p: PathBuf) -> Option<PathBuf> {
    if p.as_os_str().is_empty() || !p.is_absolute() || is_unc_or_device_path(&p) {
        return None;
    }
    Some(p)
}

#[cfg(windows)]
fn known_folder_local_appdata() -> Option<PathBuf> {
    use std::ffi::c_void;

    #[repr(C)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHGetKnownFolderPath(
            rfid: *const Guid,
            dw_flags: u32,
            h_token: *mut c_void,
            ppsz_path: *mut *mut u16,
        ) -> i32;
    }

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoTaskMemFree(pv: *mut c_void);
    }

    // FOLDERID_LocalAppData = {F1B32785-6FBA-4FCF-9D55-7B8E7F157091}
    const FOLDERID_LOCAL_APPDATA: Guid = Guid {
        data1: 0xF1B3_2785,
        data2: 0x6FBA,
        data3: 0x4FCF,
        data4: [0x9D, 0x55, 0x7B, 0x8E, 0x7F, 0x15, 0x70, 0x91],
    };

    let mut ptr: *mut u16 = std::ptr::null_mut();
    let hr =
        unsafe { SHGetKnownFolderPath(&FOLDERID_LOCAL_APPDATA, 0, std::ptr::null_mut(), &mut ptr) };
    if hr < 0 || ptr.is_null() {
        if !ptr.is_null() {
            unsafe { CoTaskMemFree(ptr as *mut c_void) };
        }
        return None;
    }

    unsafe {
        let mut len = 0usize;
        while *ptr.add(len) != 0 {
            len += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
        CoTaskMemFree(ptr as *mut c_void);
        valid_abs_dir_candidate(PathBuf::from(s))
    }
}

#[cfg(not(windows))]
fn known_folder_local_appdata() -> Option<PathBuf> {
    None
}

fn resolve_app_data_root_from(
    local_appdata: Option<PathBuf>,
    known_folder: Option<PathBuf>,
    user_profile: Option<PathBuf>,
    temp_dir: PathBuf,
) -> PathBuf {
    let base = local_appdata
        .and_then(valid_abs_dir_candidate)
        .or_else(|| known_folder.and_then(valid_abs_dir_candidate))
        .or_else(|| {
            user_profile
                .and_then(valid_abs_dir_candidate)
                .map(|p| p.join("AppData").join("Local"))
        })
        .unwrap_or(temp_dir);
    base.join("ISOCraft")
}

pub fn app_data_root() -> PathBuf {
    resolve_app_data_root_from(
        std::env::var_os("LOCALAPPDATA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from),
        known_folder_local_appdata(),
        std::env::var_os("USERPROFILE")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from),
        std::env::temp_dir(),
    )
}

pub fn default_workspace_dir() -> PathBuf {
    app_data_root().join("work")
}

pub fn webview_user_data_dir() -> PathBuf {
    app_data_root().join("WebView2")
}

pub fn settings_file_path() -> PathBuf {
    app_data_root().join("settings.json")
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            workspace_dir: default_workspace_dir().to_string_lossy().to_string(),
            oscdimg_path: None,
            theme: "system".to_string(),
            language: "auto".to_string(),
            window_width: None,
            window_height: None,
            window_maximized: None,
        }
    }
}

pub fn load_settings() -> AppSettings {
    let _lock = SETTINGS_FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = settings_file_path();
    if let Ok(raw) = fs::read_to_string(&path)
        && let Ok(mut parsed) = serde_json::from_str::<AppSettings>(&raw)
    {
        if parsed.workspace_dir.trim().is_empty()
            || validate_workspace_dir(&PathBuf::from(&parsed.workspace_dir)).is_err()
        {
            parsed.workspace_dir = default_workspace_dir().to_string_lossy().to_string();
        }
        return parsed;
    }
    AppSettings::default()
}

/// Validates that `workspace_dir` is a safe, absolute directory suitable for destructive workspace operations.
pub fn validate_workspace_dir(workspace: &Path) -> CoreResult<()> {
    let raw = workspace.to_string_lossy().to_string();
    if raw.trim().is_empty() {
        return Err(ApiError::new(
            ErrorCode::WorkspaceDirEmpty,
            "Invalid workspace directory: path cannot be empty.",
        ));
    }
    let ws_err = |details: &str| {
        ApiError::new(
            ErrorCode::WorkspaceDirInvalid,
            format!("Invalid workspace directory '{raw}': {details}"),
        )
        .with_param("path", &raw)
        .with_param("details", details)
    };
    if is_unc_or_device_path(workspace) {
        return Err(ws_err("UNC network and device paths are not allowed."));
    }
    if !workspace.is_absolute() {
        return Err(ws_err("path must be absolute."));
    }

    if let Ok(meta) = fs::symlink_metadata(workspace) {
        if is_symlink_or_reparse(&meta) {
            return Err(ApiError::new(
                ErrorCode::WorkspaceSymlinkNotAllowed,
                format!(
                    "Invalid workspace directory '{raw}': symbolic links and reparse points are not allowed."
                ),
            )
            .with_param("path", &raw));
        }
        if !meta.is_dir() {
            return Err(ws_err("path exists and is not a directory."));
        }
    }

    let normalized = normalize_path_for_prefix(workspace);
    if normalized.parent().is_none() {
        return Err(ws_err("drive or share root cannot be used as a workspace."));
    }

    for ancestor in normalized.ancestors() {
        if ancestor.parent().is_none() {
            break;
        }
        if let Ok(meta) = fs::symlink_metadata(ancestor) {
            if is_symlink_or_reparse(&meta) {
                return Err(ApiError::new(
                    ErrorCode::WorkspaceSymlinkNotAllowed,
                    format!(
                        "Invalid workspace directory '{raw}': symbolic links and reparse points are not allowed."
                    ),
                )
                .with_param("path", &raw));
            }
            if !meta.is_dir() {
                return Err(ws_err("path exists and is not a directory."));
            }
        }
    }

    if let Some(val) = std::env::var_os("USERPROFILE") {
        let env_norm = normalize_path_for_prefix(Path::new(&val))
            .to_string_lossy()
            .to_lowercase();
        let norm_lower = normalized.to_string_lossy().to_lowercase();
        if !env_norm.is_empty() && norm_lower == env_norm {
            return Err(ws_err(
                "system or user profile root cannot be used as a workspace.",
            ));
        }
    }

    for env_key in [
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramW6432",
        "ProgramData",
    ] {
        if let Some(val) = std::env::var_os(env_key)
            && !val.is_empty()
        {
            let env_path = PathBuf::from(val);
            if is_path_overlapping_dir(workspace, &env_path) {
                return Err(ws_err(
                    "system or program directory cannot be used as a workspace.",
                ));
            }
        }
    }

    let sys_win = system_windows_dir();
    if is_path_overlapping_dir(workspace, &sys_win) {
        return Err(ws_err("Windows directory cannot be used as a workspace."));
    }

    for sys_env in ["SystemRoot", "WINDIR"] {
        if let Some(val) = std::env::var_os(sys_env)
            && !val.is_empty()
        {
            let sys_path = PathBuf::from(val);
            if is_path_overlapping_dir(workspace, &sys_path) {
                return Err(ws_err("Windows directory cannot be used as a workspace."));
            }
        }
    }

    Ok(())
}

pub fn save_settings_to_disk(settings: &AppSettings) -> CoreResult<()> {
    let _lock = SETTINGS_FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let workspace = PathBuf::from(&settings.workspace_dir);
    validate_workspace_dir(&workspace)?;

    let root = app_data_root();
    if let Ok(root_meta) = fs::symlink_metadata(&root)
        && is_symlink_or_reparse(&root_meta)
    {
        let details = format!(
            "'{}' must not be a symlink or reparse point.",
            root.display()
        );
        return Err(ApiError::new(
            ErrorCode::SettingsCreateDirFailed,
            format!("Failed to create settings directory: {details}"),
        )
        .with_param("details", details));
    }

    let path = settings_file_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            ApiError::new(
                ErrorCode::SettingsCreateDirFailed,
                format!("Failed to create settings directory: {e}"),
            )
            .with_param("details", e.to_string())
        })?;
    }
    fs::create_dir_all(&workspace).map_err(|e| {
        ApiError::new(
            ErrorCode::SettingsInitWorkspaceFailed,
            format!("Failed to initialize workspace directory: {e}"),
        )
        .with_param("details", e.to_string())
    })?;

    let json = serde_json::to_string_pretty(settings).map_err(|e| {
        ApiError::new(
            ErrorCode::SettingsSerializeFailed,
            format!("Failed to serialize settings: {e}"),
        )
        .with_param("details", e.to_string())
    })?;
    write_file_atomic(&path, json.as_bytes()).map_err(|e| {
        ApiError::new(
            ErrorCode::SettingsWriteFailed,
            format!("Failed to write settings file: {e}"),
        )
        .with_param("details", e.raw)
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_settings_point_to_local_appdata_work() {
        let s = AppSettings::default();
        assert!(s.workspace_dir.ends_with(r"ISOCraft\work"));
        assert_eq!(s.theme, "system");
        assert_eq!(s.language, "auto");
        assert!(s.oscdimg_path.is_none());
        assert!(s.window_width.is_none());
        assert!(s.window_height.is_none());
        assert!(s.window_maximized.is_none());
    }

    #[test]
    fn deserializes_legacy_settings_without_window_geometry() {
        let legacy_json = r#"{
            "workspaceDir": "D:\\ISOCraftWork",
            "oscdimgPath": null,
            "theme": "dark",
            "language": "en"
        }"#;
        let parsed: AppSettings = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(parsed.workspace_dir, r"D:\ISOCraftWork");
        assert_eq!(parsed.theme, "dark");
        assert_eq!(parsed.language, "en");
        assert!(parsed.window_width.is_none());
        assert!(parsed.window_height.is_none());
        assert!(parsed.window_maximized.is_none());
    }

    #[test]
    fn app_data_root_never_falls_back_to_program_data() {
        let temp = PathBuf::from(r"C:\TempFallback");
        let resolved_known = resolve_app_data_root_from(
            None,
            Some(PathBuf::from(r"C:\Users\Alice\AppData\Local")),
            Some(PathBuf::from(r"C:\Users\Alice")),
            temp.clone(),
        );
        assert_eq!(
            resolved_known,
            PathBuf::from(r"C:\Users\Alice\AppData\Local\ISOCraft")
        );

        let resolved_profile = resolve_app_data_root_from(
            None,
            None,
            Some(PathBuf::from(r"C:\Users\Alice")),
            temp.clone(),
        );
        assert_eq!(
            resolved_profile,
            PathBuf::from(r"C:\Users\Alice\AppData\Local\ISOCraft")
        );

        let resolved_temp = resolve_app_data_root_from(None, None, None, temp);
        assert_eq!(resolved_temp, PathBuf::from(r"C:\TempFallback\ISOCraft"));
        assert!(
            !resolved_temp
                .to_string_lossy()
                .to_ascii_lowercase()
                .contains("programdata")
        );
    }

    #[test]
    fn validate_workspace_dir_rejects_dangerous_or_relative_paths() {
        assert!(validate_workspace_dir(Path::new("")).is_err());
        assert!(validate_workspace_dir(Path::new("relative\\work")).is_err());
        assert!(validate_workspace_dir(Path::new(r"C:\")).is_err());
        assert!(validate_workspace_dir(Path::new(r"\\server\share\work")).is_err());
        assert!(validate_workspace_dir(Path::new(r"\\.\PhysicalDrive0")).is_err());

        assert!(validate_workspace_dir(&system_windows_dir()).is_err());
        assert!(validate_workspace_dir(&system_windows_dir().join("Temp").join("work")).is_err());

        for env_key in ["ProgramFiles", "ProgramFiles(x86)", "ProgramData"] {
            if let Some(val) = std::env::var_os(env_key)
                && !val.is_empty()
            {
                let p = PathBuf::from(val);
                assert!(validate_workspace_dir(&p).is_err());
                assert!(validate_workspace_dir(&p.join("ISOCraft").join("work")).is_err());
            }
        }

        assert!(validate_workspace_dir(&default_workspace_dir()).is_ok());
    }

    #[cfg(windows)]
    #[test]
    fn validate_workspace_dir_rejects_reparse_ancestors() {
        let dir =
            std::env::temp_dir().join(format!("isocraft_ws_ancestor_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let target = dir.join("real_target");
        let junction = dir.join("junction_parent");
        fs::create_dir_all(&target).unwrap();

        let mklink_ok = std::process::Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                &junction.to_string_lossy(),
                &target.to_string_lossy(),
            ])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);

        if mklink_ok {
            let err = validate_workspace_dir(&junction.join("nested").join("work")).unwrap_err();
            assert_eq!(err.code, ErrorCode::WorkspaceSymlinkNotAllowed);
            let _ = fs::remove_dir(&junction);
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
