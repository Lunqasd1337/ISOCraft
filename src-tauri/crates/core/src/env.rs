use crate::authenticode::is_trusted_oscdimg_path;
pub use crate::fs_utils::strip_windows_verbatim_prefix;
use crate::fs_utils::system_windows_dir;
use crate::settings::AppSettings;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolStatus {
    pub found: bool,
    pub path: Option<String>,
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvironmentStatus {
    pub is_admin: bool,
    pub dism: ToolStatus,
    pub wimlib: ToolStatus,
    pub xorriso: ToolStatus,
    pub oscdimg: ToolStatus,
    pub workspace_dir: String,
    pub free_space_bytes: u64,
    pub free_space_gb: f64,
    pub low_space_warning: bool,
    pub has_dirty_workspace: bool,
    pub dirty_mounts_count: usize,
    pub dirty_hives_count: usize,
    pub dirty_workspace_details: Option<String>,
}

pub fn check_environment_status(
    resource_dir: Option<&Path>,
    settings: &AppSettings,
) -> EnvironmentStatus {
    let workspace_path = PathBuf::from(&settings.workspace_dir);
    let space_opt = query_free_space(&workspace_path);
    let (free_space_bytes, free_space_gb) = space_opt.unwrap_or((0, 0.0));
    let low_space_warning = matches!(space_opt, Some((_, gb)) if gb < 40.0);

    let (ws, is_corrupted) = crate::workspace_state::read_workspace_state_status(&workspace_path);
    let (has_dirty_workspace, dirty_mounts_count, dirty_hives_count, dirty_workspace_details) =
        if is_corrupted {
            (
                true,
                0,
                0,
                Some("corrupted workspace_state.json".to_string()),
            )
        } else if !ws.active_mounts.is_empty() || !ws.loaded_hives.is_empty() {
            (
                true,
                ws.active_mounts.len(),
                ws.loaded_hives.len(),
                Some(format!(
                    "mounts: {}, hives: {}",
                    ws.active_mounts.len(),
                    ws.loaded_hives.len()
                )),
            )
        } else {
            (false, 0, 0, None)
        };

    EnvironmentStatus {
        is_admin: is_process_elevated(),
        dism: find_dism(),
        wimlib: find_bundled_or_path(
            resource_dir,
            &["wimlib/wimlib-imagex.exe", "wimlib-imagex.exe"],
            "wimlib-imagex.exe",
        ),
        xorriso: find_bundled_or_path(
            resource_dir,
            &["xorriso/xorriso.exe", "xorriso.exe"],
            "xorriso.exe",
        ),
        oscdimg: find_oscdimg(settings.oscdimg_path.as_deref()),
        workspace_dir: settings.workspace_dir.clone(),
        free_space_bytes,
        free_space_gb,
        low_space_warning,
        has_dirty_workspace,
        dirty_mounts_count,
        dirty_hives_count,
        dirty_workspace_details,
    }
}

fn find_system_binary(sys_exe: PathBuf, exe_name: &str) -> ToolStatus {
    if sys_exe.is_file() {
        let clean = strip_windows_verbatim_prefix(&sys_exe);
        return ToolStatus {
            found: true,
            path: Some(clean.to_string_lossy().to_string()),
            source: "system".to_string(),
        };
    }
    #[cfg(debug_assertions)]
    if let Some(p) = search_path(exe_name) {
        let clean = strip_windows_verbatim_prefix(&p);
        return ToolStatus {
            found: true,
            path: Some(clean.to_string_lossy().to_string()),
            source: "path".to_string(),
        };
    }
    let _ = exe_name;
    ToolStatus {
        found: false,
        path: None,
        source: "missing".to_string(),
    }
}

pub fn find_dism() -> ToolStatus {
    find_system_binary(
        system_windows_dir().join("System32").join("dism.exe"),
        "dism.exe",
    )
}

/// Locates the system pnputil.exe utility used for selective host driver export.
pub fn find_pnputil() -> ToolStatus {
    find_system_binary(
        system_windows_dir().join("System32").join("pnputil.exe"),
        "pnputil.exe",
    )
}

/// Locates the system curl.exe utility used for Microsoft Update Catalog HTTP operations.
pub fn find_curl() -> ToolStatus {
    find_system_binary(
        system_windows_dir().join("System32").join("curl.exe"),
        "curl.exe",
    )
}

/// Locates the system tar.exe (bsdtar) utility used for extracting Winget source2.msix.
pub fn find_tar() -> ToolStatus {
    find_system_binary(
        system_windows_dir().join("System32").join("tar.exe"),
        "tar.exe",
    )
}

/// Locates the built-in Windows SQLite library (`winsqlite3.dll`).
pub fn find_winsqlite3() -> ToolStatus {
    find_system_binary(
        system_windows_dir().join("System32").join("winsqlite3.dll"),
        "winsqlite3.dll",
    )
}

/// Locates the system Windows PowerShell 5.1 executable in `%SystemRoot%\System32`.
pub fn find_powershell() -> ToolStatus {
    find_system_binary(
        system_windows_dir()
            .join("System32")
            .join("WindowsPowerShell")
            .join("v1.0")
            .join("powershell.exe"),
        "powershell.exe",
    )
}

/// Locates `explorer.exe` in `%SystemRoot%`.
pub fn find_explorer() -> ToolStatus {
    find_system_binary(system_windows_dir().join("explorer.exe"), "explorer.exe")
}

pub fn find_bundled_or_path(
    resource_dir: Option<&Path>,
    relative_candidates: &[&str],
    exe_name: &str,
) -> ToolStatus {
    let mut search_roots = Vec::new();
    if let Some(res_dir) = resource_dir {
        let clean_res = strip_windows_verbatim_prefix(res_dir);
        search_roots.push(clean_res.join("resources").join("bin"));
        search_roots.push(clean_res.join("bin"));
    }
    if let Ok(exe_path) = std::env::current_exe() {
        let clean_exe = strip_windows_verbatim_prefix(&exe_path);
        if let Some(exe_dir) = clean_exe.parent() {
            search_roots.push(exe_dir.join("resources").join("bin"));
            search_roots.push(exe_dir.join("bin"));
            #[cfg(debug_assertions)]
            if let Some(target_dir) = exe_dir.parent().and_then(|p| p.parent())
                && let Some(src_tauri_dir) = target_dir.parent()
            {
                search_roots.push(src_tauri_dir.join("resources").join("bin"));
            }
        }
    }
    #[cfg(debug_assertions)]
    if let Ok(cwd) = std::env::current_dir() {
        search_roots.push(cwd.join("src-tauri").join("resources").join("bin"));
        search_roots.push(cwd.join("resources").join("bin"));
    }

    for root in search_roots {
        for rel in relative_candidates {
            let mut candidate = root.clone();
            for segment in rel.split(['/', '\\']) {
                if !segment.is_empty() {
                    candidate.push(segment);
                }
            }
            if candidate.is_file() {
                let clean = strip_windows_verbatim_prefix(&candidate);
                return ToolStatus {
                    found: true,
                    path: Some(clean.to_string_lossy().to_string()),
                    source: "bundled".to_string(),
                };
            }
        }
    }

    #[cfg(debug_assertions)]
    if let Some(p) = search_path(exe_name) {
        let clean = strip_windows_verbatim_prefix(&p);
        return ToolStatus {
            found: true,
            path: Some(clean.to_string_lossy().to_string()),
            source: "path".to_string(),
        };
    }

    let _ = exe_name;
    ToolStatus {
        found: false,
        path: None,
        source: "missing".to_string(),
    }
}

pub fn build_adk_oscdimg_candidates(program_files_roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut seen: Vec<String> = Vec::new();
    let mut deduped_roots: Vec<&Path> = Vec::new();
    for root in program_files_roots {
        let key = root.to_string_lossy().trim().to_lowercase();
        if key.is_empty() || seen.iter().any(|s| s == &key) {
            continue;
        }
        seen.push(key);
        deduped_roots.push(root.as_path());
    }

    let mut out = Vec::new();
    for root in deduped_roots {
        for kit_ver in ["10", "11"] {
            out.push(
                root.join("Windows Kits")
                    .join(kit_ver)
                    .join("Assessment and Deployment Kit")
                    .join("Deployment Tools")
                    .join("amd64")
                    .join("Oscdimg")
                    .join("oscdimg.exe"),
            );
        }
    }
    out
}

pub fn find_oscdimg(custom_path: Option<&str>) -> ToolStatus {
    if let Some(custom) = custom_path.filter(|s| !s.trim().is_empty()) {
        let p = PathBuf::from(custom.trim());
        if is_trusted_oscdimg_path(&p) {
            let clean = strip_windows_verbatim_prefix(&p);
            return ToolStatus {
                found: true,
                path: Some(clean.to_string_lossy().to_string()),
                source: "settings".to_string(),
            };
        }
    }

    let roots: Vec<PathBuf> = ["ProgramFiles(x86)", "ProgramFiles", "ProgramW6432"]
        .into_iter()
        .filter_map(std::env::var_os)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .collect();

    for candidate in build_adk_oscdimg_candidates(&roots) {
        if is_trusted_oscdimg_path(&candidate) {
            let clean = strip_windows_verbatim_prefix(&candidate);
            return ToolStatus {
                found: true,
                path: Some(clean.to_string_lossy().to_string()),
                source: "adk".to_string(),
            };
        }
    }

    #[cfg(debug_assertions)]
    if let Some(p) = search_path("oscdimg.exe")
        && is_trusted_oscdimg_path(&p)
    {
        let clean = strip_windows_verbatim_prefix(&p);
        return ToolStatus {
            found: true,
            path: Some(clean.to_string_lossy().to_string()),
            source: "path".to_string(),
        };
    }

    ToolStatus {
        found: false,
        path: None,
        source: "missing".to_string(),
    }
}

#[cfg(debug_assertions)]
fn search_path(exe_name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(exe_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

#[cfg(windows)]
fn is_process_elevated() -> bool {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Security::{
        GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION::default();
        let mut ret_len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elevation as *mut _ as *mut _),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok && elevation.TokenIsElevated != 0
    }
}

#[cfg(not(windows))]
fn is_process_elevated() -> bool {
    false
}

#[cfg(windows)]
fn query_free_space(path: &Path) -> Option<(u64, f64)> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    use windows::core::PCWSTR;

    let mut probe = path.to_path_buf();
    while !probe.exists() {
        if !probe.pop() {
            break;
        }
    }
    let wide: Vec<u16> = probe
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut free_bytes_available = 0u64;
    unsafe {
        if GetDiskFreeSpaceExW(
            PCWSTR(wide.as_ptr()),
            Some(&mut free_bytes_available),
            None,
            None,
        )
        .is_ok()
        {
            let gb = free_space_to_gb(free_bytes_available);
            return Some((free_bytes_available, gb));
        }
    }
    None
}

#[cfg(not(windows))]
fn query_free_space(_path: &Path) -> Option<(u64, f64)> {
    None
}

fn free_space_to_gb(bytes: u64) -> f64 {
    (bytes as f64) / (1024.0 * 1024.0 * 1024.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace_state::WorkspaceState;

    #[test]
    fn converts_bytes_to_gb_accurately() {
        let forty_gb = 40u64 * 1024 * 1024 * 1024;
        assert!((free_space_to_gb(forty_gb) - 40.0).abs() < 1e-6);
    }

    #[test]
    fn builds_adk_oscdimg_candidates_from_env_roots_and_deduplicates() {
        let candidates = build_adk_oscdimg_candidates(&[
            PathBuf::from(r"D:\Program Files (x86)"),
            PathBuf::from(r"d:\program files (x86)"),
            PathBuf::from(r"D:\Program Files"),
        ]);
        assert_eq!(candidates.len(), 4);
        assert_eq!(
            candidates[0],
            PathBuf::from(
                r"D:\Program Files (x86)\Windows Kits\10\Assessment and Deployment Kit\Deployment Tools\amd64\Oscdimg\oscdimg.exe"
            )
        );
        assert_eq!(
            candidates[1],
            PathBuf::from(
                r"D:\Program Files (x86)\Windows Kits\11\Assessment and Deployment Kit\Deployment Tools\amd64\Oscdimg\oscdimg.exe"
            )
        );
        assert_eq!(
            candidates[2],
            PathBuf::from(
                r"D:\Program Files\Windows Kits\10\Assessment and Deployment Kit\Deployment Tools\amd64\Oscdimg\oscdimg.exe"
            )
        );
    }

    #[test]
    fn strips_windows_verbatim_prefix_safely() {
        assert_eq!(
            strip_windows_verbatim_prefix(Path::new(
                r"\\?\C:\Program Files\ISOCraft\resources\bin\wimlib\wimlib-imagex.exe"
            )),
            PathBuf::from(r"C:\Program Files\ISOCraft\resources\bin\wimlib\wimlib-imagex.exe")
        );
        assert_eq!(
            strip_windows_verbatim_prefix(Path::new(r"\\?\UNC\server\share\tool.exe")),
            PathBuf::from(r"\\server\share\tool.exe")
        );
        assert_eq!(
            strip_windows_verbatim_prefix(Path::new(r"\\?\unc\server\share\tool.exe")),
            PathBuf::from(r"\\server\share\tool.exe")
        );
        assert_eq!(
            strip_windows_verbatim_prefix(Path::new(r"\\?\Volume{1234}\foo")),
            PathBuf::from(r"\\?\Volume{1234}\foo")
        );
        assert_eq!(
            strip_windows_verbatim_prefix(Path::new(r"C:\Windows\System32\dism.exe")),
            PathBuf::from(r"C:\Windows\System32\dism.exe")
        );
        let long_tail = "a".repeat(260);
        let long_verbatim = format!(r"\\?\C:\{long_tail}");
        assert_eq!(
            strip_windows_verbatim_prefix(Path::new(&long_verbatim)),
            PathBuf::from(&long_verbatim)
        );
    }

    #[test]
    fn find_bundled_or_path_strips_verbatim_prefix_and_normalizes_separators() {
        let dir = std::env::temp_dir().join(format!(
            "isocraft_bundled_verbatim_test_{}",
            std::process::id()
        ));
        let wimlib_dir = dir.join("resources").join("bin").join("wimlib");
        std::fs::create_dir_all(&wimlib_dir).unwrap();
        let exe = wimlib_dir.join("wimlib-imagex.exe");
        std::fs::write(&exe, b"mz").unwrap();

        #[cfg(windows)]
        let res_dir = {
            let abs = std::fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
            let abs_str = abs.to_string_lossy();
            if abs_str.starts_with(r"\\?\") {
                PathBuf::from(abs_str.to_string())
            } else {
                PathBuf::from(format!(r"\\?\{abs_str}"))
            }
        };
        #[cfg(not(windows))]
        let res_dir = dir.clone();

        let status = find_bundled_or_path(
            Some(&res_dir),
            &["wimlib/wimlib-imagex.exe", "wimlib-imagex.exe"],
            "wimlib-imagex.exe",
        );

        assert!(status.found);
        assert_eq!(status.source, "bundled");
        let resolved = status.path.expect("resolved path");
        assert!(
            !resolved.starts_with(r"\\?\"),
            "unexpected verbatim prefix in {resolved}"
        );
        #[cfg(windows)]
        assert!(
            !resolved.contains('/'),
            "unexpected forward slash in {resolved}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn check_environment_reports_dirty_mounts_and_hives_counts() {
        let dir = std::env::temp_dir().join(format!(
            "isocraft_dirty_workspace_test_{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();

        let ws_state = WorkspaceState {
            active_mounts: vec![
                r"C:\work\mount".to_string(),
                r"C:\work\boot_mount".to_string(),
            ],
            loaded_hives: vec!["ISOCRAFT_123_SOFTWARE".to_string()],
            updated_at: "2026-01-01T00:00:00Z".to_string(),
        };
        std::fs::write(
            dir.join("workspace_state.json"),
            serde_json::to_string(&ws_state).unwrap(),
        )
        .unwrap();

        let settings = AppSettings {
            workspace_dir: dir.to_string_lossy().to_string(),
            oscdimg_path: None,
            theme: "system".to_string(),
            language: "auto".to_string(),
            ..AppSettings::default()
        };

        let status = check_environment_status(None, &settings);
        assert!(status.has_dirty_workspace);
        assert_eq!(status.dirty_mounts_count, 2);
        assert_eq!(status.dirty_hives_count, 1);
        assert_eq!(
            status.dirty_workspace_details.as_deref(),
            Some("mounts: 2, hives: 1")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
