use crate::dism::{JSON_BEGIN_MARKER, JSON_END_MARKER, extract_framed_json, run_dism_step};
use crate::error::{ApiError, CoreResult, ErrorCode};
use crate::fs_utils::{
    is_path_overlapping_dir, is_symlink_or_reparse, is_unc_or_device_path,
    normalize_path_for_prefix, system_windows_dir,
};
use crate::image::run_powershell_script_with_env;
use crate::process::{ProcessGuard, run_tracked_command};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DriverScanResult {
    pub path: String,
    pub is_directory: bool,
    pub inf_count: usize,
    pub sample_infs: Vec<String>,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct InstalledDriverInfo {
    pub published_name: String,
    pub original_file_name: String,
    pub class_name: String,
    pub category: String,
    pub provider_name: String,
    pub date: String,
    pub version: String,
    pub boot_critical: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DriverQueueItem {
    pub path: String,
    pub is_directory: bool,
    pub recurse: bool,
    pub force_unsigned: bool,
    pub inject_to_install_wim: bool,
    pub inject_to_boot_wim: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DriversBuildPlan {
    pub items: Vec<DriverQueueItem>,
    pub remove_published_names: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostDriverExportRequest {
    pub published_names: Vec<String>,
    pub export_all: bool,
    pub destination_dir: String,
    pub auto_split_storage: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DriverExportProgress {
    pub current: usize,
    pub total: usize,
    pub driver_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostDriverExportResult {
    pub destination_dir: String,
    pub exported_count: usize,
    pub failed: Vec<String>,
    pub storage_scan: Option<DriverScanResult>,
    pub other_scan: Option<DriverScanResult>,
    pub combined_scan: Option<DriverScanResult>,
}

fn deserialize_opt_string_flexible<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    let val = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(val.and_then(|v| match v {
        serde_json::Value::Null => None,
        serde_json::Value::String(s) => Some(s),
        serde_json::Value::Number(n) => Some(n.to_string()),
        serde_json::Value::Bool(b) => Some(b.to_string()),
        other => Some(other.to_string()),
    }))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(crate) struct RawPsDriver {
    pub driver: String,
    pub original_file_name: Option<String>,
    pub class_name: Option<String>,
    pub provider_name: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_string_flexible")]
    pub date: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_string_flexible")]
    pub version: Option<String>,
    #[serde(default)]
    pub boot_critical: bool,
}

pub fn classify_driver_class(class_name: &str) -> &'static str {
    let norm = class_name.trim().to_ascii_lowercase();
    if norm.is_empty() {
        return "other";
    }
    if matches!(
        norm.as_str(),
        "scsiadapter" | "hdc" | "diskdrive" | "nvme" | "storagevolumes" | "volumemanager"
    ) || norm.contains("storage")
        || norm.contains("raid")
    {
        return "storage";
    }
    if matches!(
        norm.as_str(),
        "net" | "netclient" | "netservice" | "nettrans" | "netadaptercx"
    ) || norm.contains("network")
    {
        return "network";
    }
    if matches!(norm.as_str(), "display" | "monitor") {
        return "display";
    }
    if matches!(
        norm.as_str(),
        "media" | "audioendpoint" | "audioprocessingobject"
    ) || norm.contains("audio")
    {
        return "audio";
    }
    if matches!(
        norm.as_str(),
        "usb" | "usbdevice" | "usbconnectormanagers" | "system" | "chipset" | "thunderbolt"
    ) {
        return "usb";
    }
    if norm == "bluetooth" || norm.contains("bluetooth") {
        return "bluetooth";
    }
    if matches!(
        norm.as_str(),
        "hidclass" | "keyboard" | "mouse" | "biometric"
    ) {
        return "input";
    }
    "other"
}

pub fn is_valid_published_inf_name(name: &str) -> bool {
    let trimmed = name.trim();
    let lower = trimmed.to_ascii_lowercase();
    let Some(middle) = lower
        .strip_prefix("oem")
        .and_then(|s| s.strip_suffix(".inf"))
    else {
        return false;
    };
    !middle.is_empty() && middle.len() <= 6 && middle.bytes().all(|b| b.is_ascii_digit())
}

pub(crate) fn published_inf_subdir_name(pub_name: &str) -> CoreResult<String> {
    let trimmed = pub_name.trim();
    if !is_valid_published_inf_name(trimmed) {
        return Err(ApiError::new(
            ErrorCode::DriverInvalidPublishedName,
            format!(
                "Invalid OEM driver published name '{pub_name}'. Expected format like oem12.inf."
            ),
        )
        .with_param("name", pub_name));
    }
    let stem = &trimmed[..trimmed.len() - 4];
    Ok(stem.to_ascii_lowercase())
}

pub(crate) fn map_raw_drivers(raw: Vec<RawPsDriver>) -> Vec<InstalledDriverInfo> {
    let mut out: Vec<InstalledDriverInfo> = raw
        .into_iter()
        .filter_map(|item| {
            let published = item.driver.trim().to_string();
            if published.is_empty() {
                return None;
            }
            let orig_raw = item.original_file_name.unwrap_or_default();
            let orig_clean = orig_raw
                .trim()
                .rsplit(['\\', '/'])
                .next()
                .unwrap_or(orig_raw.trim())
                .to_string();
            let original_file_name = if orig_clean.is_empty() {
                published.clone()
            } else {
                orig_clean
            };
            let class_name = item.class_name.unwrap_or_default().trim().to_string();
            let category = classify_driver_class(&class_name).to_string();
            Some(InstalledDriverInfo {
                published_name: published,
                original_file_name,
                class_name,
                category,
                provider_name: item.provider_name.unwrap_or_default().trim().to_string(),
                date: item.date.unwrap_or_default().trim().to_string(),
                version: item.version.unwrap_or_default().trim().to_string(),
                boot_critical: item.boot_critical,
            })
        })
        .collect();

    out.sort_by(|a, b| {
        a.category
            .cmp(&b.category)
            .then_with(|| {
                a.original_file_name
                    .to_ascii_lowercase()
                    .cmp(&b.original_file_name.to_ascii_lowercase())
            })
            .then_with(|| {
                a.published_name
                    .to_ascii_lowercase()
                    .cmp(&b.published_name.to_ascii_lowercase())
            })
    });
    out
}

pub fn parse_ps_drivers_json(json_str: &str) -> CoreResult<Vec<InstalledDriverInfo>> {
    let trimmed = json_str.trim();
    if trimmed.is_empty() || trimmed == "null" {
        return Ok(Vec::new());
    }
    let raw: Vec<RawPsDriver> = serde_json::from_str(trimmed)
        .map_err(|e| ApiError::unknown(format!("Failed parsing DISM Drivers JSON: {e}")))?;
    Ok(map_raw_drivers(raw))
}

pub async fn list_host_drivers(
    guard: Option<&ProcessGuard>,
) -> CoreResult<Vec<InstalledDriverInfo>> {
    let script = format!(
        "$ErrorActionPreference = 'Stop'; Import-Module Dism -ErrorAction Stop; \
         $items = @(Get-WindowsDriver -Online -ErrorAction Stop | Select-Object \
           @{{N='Driver';E={{if($_.Driver){{$_.Driver.ToString()}}else{{''}}}}}}, \
           @{{N='OriginalFileName';E={{if($_.OriginalFileName){{$_.OriginalFileName.ToString()}}else{{''}}}}}}, \
           @{{N='ClassName';E={{if($_.ClassName){{$_.ClassName.ToString()}}else{{''}}}}}}, \
           @{{N='ProviderName';E={{if($_.ProviderName){{$_.ProviderName.ToString()}}else{{''}}}}}}, \
           @{{N='Date';E={{if($_.Date -is [datetime]){{$_.Date.ToString('yyyy-MM-dd')}}elseif($_.Date){{$_.Date.ToString()}}else{{''}}}}}}, \
           @{{N='Version';E={{if($_.Version){{$_.Version.ToString()}}else{{''}}}}}}, \
           @{{N='BootCritical';E={{[bool]$_.BootCritical}}}}); \
         Write-Output '{JSON_BEGIN_MARKER}'; \
         Write-Output (ConvertTo-Json -InputObject $items -Depth 4 -Compress); \
         Write-Output '{JSON_END_MARKER}'"
    );
    let raw = run_powershell_script_with_env(&script, &[], guard).await?;
    let json = extract_framed_json(&raw)?;
    parse_ps_drivers_json(json)
}

pub fn validate_driver_export_dir(path: &Path, session_dir: Option<&Path>) -> CoreResult<()> {
    let raw = path.to_string_lossy();
    let path_str = raw.to_string();
    if raw.trim().is_empty() {
        return Err(ApiError::new(
            ErrorCode::DriverExportDestEmpty,
            "Driver export destination path must not be empty.",
        ));
    }
    if is_unc_or_device_path(path) {
        return Err(ApiError::new(
            ErrorCode::DriverExportUncNotAllowed,
            format!(
                "Network/UNC or Windows device paths are not allowed for driver export destination: '{path_str}'"
            ),
        )
        .with_param("path", &path_str));
    }
    if !path.is_absolute() {
        return Err(ApiError::new(
            ErrorCode::DriverExportNotAbsolute,
            format!("Driver export destination must be an absolute path: '{path_str}'"),
        )
        .with_param("path", &path_str));
    }
    if let Ok(meta) = fs::symlink_metadata(path) {
        if is_symlink_or_reparse(&meta) {
            return Err(ApiError::new(
                ErrorCode::DriverExportSymlinkUnsupported,
                format!(
                    "Symbolic links and junctions are not supported for driver export destination: '{path_str}'"
                ),
            )
            .with_param("path", &path_str));
        }
        if !meta.is_dir() {
            return Err(ApiError::new(
                ErrorCode::DriverExportIsFile,
                format!("Driver export destination '{path_str}' points to an existing file."),
            )
            .with_param("path", &path_str));
        }
    }
    if let Some(sess) = session_dir
        && is_path_overlapping_dir(path, sess)
    {
        return Err(ApiError::new(
            ErrorCode::DriverExportInsideSession,
            format!(
                "Driver export destination cannot reside inside temporary workspace session_current: '{path_str}'"
            ),
        )
        .with_param("path", &path_str));
    }
    let normalized = normalize_path_for_prefix(path);
    if normalized.parent().is_none() {
        return Err(ApiError::new(
            ErrorCode::DriverExportDriveRoot,
            format!("Drive root cannot be used as driver export destination: '{path_str}'"),
        )
        .with_param("path", &path_str));
    }
    for ancestor in normalized.ancestors() {
        if ancestor.parent().is_none() {
            break;
        }
        if let Ok(meta) = fs::symlink_metadata(ancestor) {
            if is_symlink_or_reparse(&meta) {
                return Err(ApiError::new(
                    ErrorCode::DriverExportSymlinkUnsupported,
                    format!(
                        "Symbolic links and junctions are not supported for driver export destination: '{path_str}'"
                    ),
                )
                .with_param("path", &path_str));
            }
            if !meta.is_dir() {
                return Err(ApiError::new(
                    ErrorCode::DriverExportIsFile,
                    format!("Driver export destination '{path_str}' points to an existing file."),
                )
                .with_param("path", &path_str));
            }
        }
    }
    if is_path_overlapping_dir(path, &system_windows_dir()) {
        return Err(ApiError::new(
            ErrorCode::DriverExportWindowsDir,
            format!("Windows directory cannot be used as driver export destination: '{path_str}'"),
        )
        .with_param("path", &path_str));
    }
    for sys_env in ["SystemRoot", "WINDIR"] {
        if let Some(val) = std::env::var_os(sys_env) {
            let sys_path = PathBuf::from(val);
            if is_path_overlapping_dir(path, &sys_path) {
                return Err(ApiError::new(
                    ErrorCode::DriverExportWindowsDir,
                    format!(
                        "Windows directory cannot be used as driver export destination: '{path_str}'"
                    ),
                )
                .with_param("path", &path_str));
            }
        }
    }
    Ok(())
}

fn is_inf_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("inf"))
        .unwrap_or(false)
}

pub fn scan_driver_path(path: &Path) -> CoreResult<DriverScanResult> {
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
            ErrorCode::DriverPathNotFound,
            format!("Driver path does not exist: {path_str}"),
        )
        .with_param("path", &path_str)
    })?;
    if is_symlink_or_reparse(&top_meta) {
        return Err(ApiError::new(
            ErrorCode::DriverSymlinkUnsupported,
            format!("Symbolic links and junctions are not supported for driver paths: {path_str}"),
        )
        .with_param("path", path_str));
    }

    if top_meta.is_file() {
        if !is_inf_file(path) {
            return Err(ApiError::new(
                ErrorCode::DriverUnsupportedFile,
                format!("Unsupported driver file '{path_str}'. Expected .inf file."),
            )
            .with_param("path", &path_str));
        }
        let total_bytes = top_meta.len();
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("driver.inf")
            .to_string();
        return Ok(DriverScanResult {
            path: path_str,
            is_directory: false,
            inf_count: 1,
            sample_infs: vec![name],
            total_bytes,
        });
    }

    if top_meta.is_dir() {
        let mut inf_names = Vec::new();
        let mut total_bytes = 0u64;
        let mut stack: Vec<PathBuf> = vec![path.to_path_buf()];

        while let Some(dir) = stack.pop() {
            let entries = fs::read_dir(&dir).map_err(|e| {
                ApiError::new(
                    ErrorCode::DriverReadFolderFailed,
                    format!("Failed reading driver folder '{}': {e}", dir.display()),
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
                } else if meta.is_file() {
                    total_bytes += meta.len();
                    if is_inf_file(&child)
                        && let Some(name) = child.file_name().and_then(|n| n.to_str())
                    {
                        inf_names.push(name.to_string());
                    }
                }
            }
        }

        if inf_names.is_empty() {
            return Err(ApiError::new(
                ErrorCode::DriverNoInfFound,
                "No .inf driver files found in the selected folder.",
            ));
        }

        inf_names.sort();
        let inf_count = inf_names.len();
        let sample_infs = inf_names.into_iter().take(5).collect();

        return Ok(DriverScanResult {
            path: path_str,
            is_directory: true,
            inf_count,
            sample_infs,
            total_bytes,
        });
    }

    Err(ApiError::unknown(format!(
        "Invalid driver path: {path_str}"
    )))
}

pub fn build_add_driver_args(
    mount_dir: &Path,
    log_path: &Path,
    item: &DriverQueueItem,
) -> Vec<String> {
    let drv_path = item.path.trim();
    let mut args = vec![
        "/English".to_string(),
        format!("/LogPath:{}", log_path.display()),
        format!("/Image:{}", mount_dir.display()),
        "/Add-Driver".to_string(),
        format!("/Driver:{drv_path}"),
    ];

    // DISM returns error 87 if /Recurse is passed for a single .inf file
    if item.is_directory && item.recurse {
        args.push("/Recurse".to_string());
    }
    if item.force_unsigned {
        args.push("/ForceUnsigned".to_string());
    }

    args
}

pub async fn inject_driver<F>(
    dism_path: &Path,
    mount_dir: &Path,
    log_path: &Path,
    item: &DriverQueueItem,
    target_label: &str,
    guard: Option<&ProcessGuard>,
    mut on_log: F,
) -> CoreResult<()>
where
    F: FnMut(&str) + Send,
{
    let drv_path = item.path.trim();
    let args = build_add_driver_args(mount_dir, log_path, item);
    on_log(&format!(
        "Injecting driver(s) into {target_label}: {drv_path}"
    ));

    run_dism_step(
        dism_path,
        &args,
        &format!("Failed injecting driver '{drv_path}' into {target_label}"),
        guard,
        on_log,
    )
    .await
}

pub fn build_remove_driver_args(
    mount_dir: &Path,
    log_path: &Path,
    published_name: &str,
) -> CoreResult<Vec<String>> {
    let trimmed = published_name.trim();
    if !is_valid_published_inf_name(trimmed) {
        return Err(ApiError::new(
            ErrorCode::DriverInvalidPublishedName,
            format!(
                "Invalid OEM driver published name '{published_name}'. Expected format like oem12.inf."
            ),
        )
        .with_param("name", published_name));
    }
    Ok(vec![
        "/English".to_string(),
        format!("/LogPath:{}", log_path.display()),
        format!("/Image:{}", mount_dir.display()),
        "/Remove-Driver".to_string(),
        format!("/Driver:{trimmed}"),
    ])
}

pub async fn remove_driver<F>(
    dism_path: &Path,
    mount_dir: &Path,
    log_path: &Path,
    published_name: &str,
    guard: Option<&ProcessGuard>,
    mut on_log: F,
) -> CoreResult<()>
where
    F: FnMut(&str) + Send,
{
    let trimmed = published_name.trim();
    let args = build_remove_driver_args(mount_dir, log_path, trimmed)?;
    on_log(&format!("Removing driver '{trimmed}' from install.wim..."));

    run_dism_step(
        dism_path,
        &args,
        &format!("Failed removing driver '{trimmed}' from install.wim"),
        guard,
        on_log,
    )
    .await
}

pub(crate) fn ensure_safe_export_subdir(dir: &Path) -> CoreResult<bool> {
    let path_str = dir.to_string_lossy().to_string();
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) {
                return Err(ApiError::new(
                    ErrorCode::DriverExportSymlinkUnsupported,
                    format!(
                        "Symbolic links and junctions are not supported for driver export destination: '{path_str}'"
                    ),
                )
                .with_param("path", path_str));
            }
            if !meta.is_dir() {
                return Err(ApiError::new(
                    ErrorCode::DriverExportIsFile,
                    format!("Driver export destination '{path_str}' points to an existing file."),
                )
                .with_param("path", path_str));
            }
            Ok(false)
        }
        Err(e) if e.kind() == ErrorKind::NotFound => match fs::create_dir(dir) {
            Ok(()) => Ok(true),
            Err(ce) if ce.kind() == ErrorKind::AlreadyExists => {
                let meta = fs::symlink_metadata(dir).map_err(|me| {
                    ApiError::unknown(format!(
                        "Failed inspecting driver export folder '{path_str}': {me}"
                    ))
                })?;
                if is_symlink_or_reparse(&meta) {
                    return Err(ApiError::new(
                        ErrorCode::DriverExportSymlinkUnsupported,
                        format!(
                            "Symbolic links and junctions are not supported for driver export destination: '{path_str}'"
                        ),
                    )
                    .with_param("path", path_str));
                }
                if !meta.is_dir() {
                    return Err(ApiError::new(
                        ErrorCode::DriverExportIsFile,
                        format!(
                            "Driver export destination '{path_str}' points to an existing file."
                        ),
                    )
                    .with_param("path", path_str));
                }
                Ok(false)
            }
            Err(ce) => Err(ApiError::unknown(format!(
                "Failed creating driver export folder '{path_str}': {ce}"
            ))),
        },
        Err(e) => Err(ApiError::unknown(format!(
            "Failed inspecting driver export folder '{path_str}': {e}"
        ))),
    }
}

fn is_non_symlink_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| !is_symlink_or_reparse(&m) && m.is_dir())
}

#[allow(clippy::too_many_arguments)]
pub async fn export_host_drivers<F, P>(
    dism_path: &Path,
    pnputil_path: &Path,
    req: &HostDriverExportRequest,
    host_drivers: &[InstalledDriverInfo],
    session_dir: Option<&Path>,
    guard: Option<&ProcessGuard>,
    mut on_log: F,
    mut on_progress: P,
) -> CoreResult<HostDriverExportResult>
where
    F: FnMut(&str) + Send,
    P: FnMut(DriverExportProgress) + Send,
{
    let dest_root = PathBuf::from(req.destination_dir.trim());
    let dest_val = dest_root.clone();
    let sess_val = session_dir.map(Path::to_path_buf);
    tokio::task::spawn_blocking(move || validate_driver_export_dir(&dest_val, sess_val.as_deref()))
        .await
        .map_err(|e| ApiError::unknown(format!("Driver export validation task failed: {e}")))??;

    let mut category_by_pub: HashMap<String, String> = HashMap::new();
    for d in host_drivers {
        category_by_pub.insert(
            d.published_name.trim().to_ascii_lowercase(),
            d.category.clone(),
        );
    }

    let raw_candidates: Vec<String> = if req.export_all {
        host_drivers
            .iter()
            .map(|d| d.published_name.clone())
            .collect()
    } else {
        req.published_names.clone()
    };

    let mut seen = HashSet::new();
    let mut selected_entries: Vec<(String, String)> = Vec::new();
    for name in &raw_candidates {
        let sub_name = published_inf_subdir_name(name)?;
        let trimmed = name.trim();
        let key = trimmed.to_ascii_lowercase();
        if seen.insert(key) {
            selected_entries.push((trimmed.to_string(), sub_name));
        }
    }

    if selected_entries.is_empty() {
        return Err(ApiError::new(
            ErrorCode::DriverExportNoneSelected,
            "No host drivers selected for export.",
        ));
    }

    tokio::fs::create_dir_all(&dest_root).await.map_err(|e| {
        ApiError::unknown(format!(
            "Failed creating driver export folder '{}': {e}",
            dest_root.display()
        ))
    })?;

    if req.export_all && !req.auto_split_storage {
        on_log(&format!(
            "Exporting all third-party host drivers to '{}' via DISM...",
            dest_root.display()
        ));
        on_progress(DriverExportProgress {
            current: 0,
            total: selected_entries.len(),
            driver_name: "*".to_string(),
        });
        let args = vec![
            "/English".to_string(),
            "/Online".to_string(),
            "/Export-Driver".to_string(),
            format!("/Destination:{}", dest_root.display()),
        ];
        run_dism_step(
            dism_path,
            &args,
            "Failed exporting host drivers via DISM",
            guard,
            &mut on_log,
        )
        .await?;

        let scan_path_clone = dest_root.clone();
        let combined_scan = tokio::task::spawn_blocking(move || scan_driver_path(&scan_path_clone))
            .await
            .map_err(|e| ApiError::unknown(format!("Driver scan task failed: {e}")))??;
        on_progress(DriverExportProgress {
            current: selected_entries.len(),
            total: selected_entries.len(),
            driver_name: "*".to_string(),
        });

        return Ok(HostDriverExportResult {
            destination_dir: dest_root.to_string_lossy().to_string(),
            exported_count: combined_scan.inf_count,
            failed: Vec::new(),
            storage_scan: None,
            other_scan: None,
            combined_scan: Some(combined_scan),
        });
    }

    let storage_root = dest_root.join("storage");
    let other_root = dest_root.join("system");
    let mut storage_used = false;
    let mut other_used = false;
    let mut exported_count = 0usize;
    let mut failed: Vec<String> = Vec::new();
    let total = selected_entries.len();

    for (idx, (pub_name, sub_name)) in selected_entries.iter().enumerate() {
        if let Some(g) = guard
            && g.is_cancel_requested()
        {
            return Err(ApiError::cancelled());
        }

        on_progress(DriverExportProgress {
            current: idx + 1,
            total,
            driver_name: pub_name.clone(),
        });

        let cat = category_by_pub
            .get(&pub_name.to_ascii_lowercase())
            .map(String::as_str)
            .unwrap_or("other");
        let is_storage = req.auto_split_storage && cat == "storage";
        let target_base = if !req.auto_split_storage {
            &dest_root
        } else if is_storage {
            storage_used = true;
            &storage_root
        } else {
            other_used = true;
            &other_root
        };

        if target_base != &dest_root {
            let base_clone = target_base.clone();
            tokio::task::spawn_blocking(move || ensure_safe_export_subdir(&base_clone))
                .await
                .map_err(|e| {
                    ApiError::unknown(format!("Driver export folder task failed: {e}"))
                })??;
        }

        let driver_dest = target_base.join(sub_name);
        let driver_dest_clone = driver_dest.clone();
        let created_by_us =
            tokio::task::spawn_blocking(move || ensure_safe_export_subdir(&driver_dest_clone))
                .await
                .map_err(|e| {
                    ApiError::unknown(format!("Driver export folder task failed: {e}"))
                })??;

        on_log(&format!(
            "Exporting host driver {pub_name} ({cat}) -> {}",
            driver_dest.display()
        ));
        let args = vec![
            "/export-driver".to_string(),
            pub_name.clone(),
            driver_dest.to_string_lossy().to_string(),
        ];
        let out = run_tracked_command(&pnputil_path.to_string_lossy(), &args, None, guard, |l| {
            if !l.trim().is_empty() {
                on_log(l);
            }
        })
        .await?;

        if out.exit_code == 0 {
            exported_count += 1;
        } else {
            let reason = if !out.stderr.trim().is_empty() {
                out.stderr.trim().to_string()
            } else {
                out.stdout.trim().to_string()
            };
            on_log(&format!(
                "Warning: failed exporting {pub_name} (exit {}): {reason}",
                out.exit_code
            ));
            if created_by_us {
                let _ = tokio::fs::remove_dir_all(&driver_dest).await;
            }
            failed.push(format!("{pub_name}: {reason}"));
        }
    }

    if exported_count == 0 {
        return Err(ApiError::new(
            ErrorCode::DriverExportAllFailed,
            "Failed exporting any selected host drivers.",
        ));
    }

    let storage_scan = if storage_used {
        let p = storage_root.clone();
        tokio::task::spawn_blocking(move || {
            is_non_symlink_dir(&p)
                .then(|| scan_driver_path(&p).ok())
                .flatten()
        })
        .await
        .unwrap_or(None)
    } else {
        None
    };

    let other_scan = if other_used {
        let p = other_root.clone();
        tokio::task::spawn_blocking(move || {
            is_non_symlink_dir(&p)
                .then(|| scan_driver_path(&p).ok())
                .flatten()
        })
        .await
        .unwrap_or(None)
    } else {
        None
    };

    let combined_scan = if !req.auto_split_storage {
        let p = dest_root.clone();
        tokio::task::spawn_blocking(move || {
            is_non_symlink_dir(&p)
                .then(|| scan_driver_path(&p).ok())
                .flatten()
        })
        .await
        .unwrap_or(None)
    } else {
        None
    };

    Ok(HostDriverExportResult {
        destination_dir: dest_root.to_string_lossy().to_string(),
        exported_count,
        failed,
        storage_scan,
        other_scan,
        combined_scan,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_nested_driver_folder_and_single_inf() {
        let base = std::env::temp_dir().join(format!("w11_drv_test_{}", std::process::id()));
        let sub = base.join("nvme");
        let empty = base.join("empty");
        fs::create_dir_all(&sub).unwrap();
        fs::create_dir_all(&empty).unwrap();

        let inf1 = base.join("iastorvd.inf");
        let inf2 = sub.join("nvme.inf");
        let sys = sub.join("nvme.sys");
        fs::write(&inf1, b"inf1").unwrap();
        fs::write(&inf2, b"inf2").unwrap();
        fs::write(&sys, b"binarysys").unwrap();

        let folder_res = scan_driver_path(&base).unwrap();
        assert!(folder_res.is_directory);
        assert_eq!(folder_res.inf_count, 2);
        assert_eq!(folder_res.sample_infs, vec!["iastorvd.inf", "nvme.inf"]);
        assert_eq!(folder_res.total_bytes, 17);

        let file_res = scan_driver_path(&inf1).unwrap();
        assert!(!file_res.is_directory);
        assert_eq!(file_res.inf_count, 1);

        let empty_err = scan_driver_path(&empty).unwrap_err();
        assert_eq!(empty_err.code, ErrorCode::DriverNoInfFound);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn builds_driver_args_respecting_directory_and_force_unsigned() {
        let mount = Path::new(r"C:\work\mount");
        let log = Path::new(r"C:\work\dism.log");

        let folder_item = DriverQueueItem {
            path: r"C:\drivers\intel_vmd".to_string(),
            is_directory: true,
            recurse: true,
            force_unsigned: true,
            inject_to_install_wim: true,
            inject_to_boot_wim: true,
        };
        let args_dir = build_add_driver_args(mount, log, &folder_item);
        assert!(args_dir.contains(&"/Add-Driver".to_string()));
        assert!(args_dir.contains(&"/Recurse".to_string()));
        assert!(args_dir.contains(&"/ForceUnsigned".to_string()));

        // Even if recurse=true, single .inf file must NOT include /Recurse
        let file_item = DriverQueueItem {
            path: r"C:\drivers\nvme.inf".to_string(),
            is_directory: false,
            recurse: true,
            force_unsigned: false,
            inject_to_install_wim: true,
            inject_to_boot_wim: false,
        };
        let args_file = build_add_driver_args(mount, log, &file_item);
        assert!(!args_file.contains(&"/Recurse".to_string()));
        assert!(!args_file.contains(&"/ForceUnsigned".to_string()));
    }

    #[test]
    fn builds_driver_args_with_spaces_and_cyrillic() {
        let mount = Path::new(r"D:\Сборка\mount_boot 2");
        let log = Path::new(r"D:\Сборка\dism.log");
        let item = DriverQueueItem {
            path: r"E:\Драйверы NVMe и Intel VMD\iaStorVD.inf".to_string(),
            is_directory: false,
            recurse: true,
            force_unsigned: true,
            inject_to_install_wim: true,
            inject_to_boot_wim: true,
        };
        let args = build_add_driver_args(mount, log, &item);
        assert!(args.contains(&r"/Image:D:\Сборка\mount_boot 2".to_string()));
        assert!(args.contains(&r"/LogPath:D:\Сборка\dism.log".to_string()));
        assert!(args.contains(&r"/Driver:E:\Драйверы NVMe и Intel VMD\iaStorVD.inf".to_string()));
        assert!(args.contains(&"/ForceUnsigned".to_string()));
        assert!(!args.contains(&"/Recurse".to_string()));
    }

    #[test]
    fn validates_published_inf_names_and_remove_args() {
        assert!(is_valid_published_inf_name("oem0.inf"));
        assert!(is_valid_published_inf_name("OEM123.INF"));
        assert!(!is_valid_published_inf_name(""));
        assert!(!is_valid_published_inf_name("nvme.inf"));
        assert!(!is_valid_published_inf_name("oem.inf"));
        assert!(!is_valid_published_inf_name(r"..\oem1.inf"));
        assert!(!is_valid_published_inf_name("oem1.inf /all"));

        let mount = Path::new(r"C:\work\mount");
        let log = Path::new(r"C:\work\dism.log");
        let args = build_remove_driver_args(mount, log, "oem12.inf").unwrap();
        assert!(args.contains(&"/Remove-Driver".to_string()));
        assert!(args.contains(&"/Driver:oem12.inf".to_string()));
        assert!(build_remove_driver_args(mount, log, "bad.inf").is_err());
    }

    #[test]
    fn classifies_driver_classes_and_parses_json() {
        assert_eq!(classify_driver_class("SCSIAdapter"), "storage");
        assert_eq!(classify_driver_class("Net"), "network");
        assert_eq!(classify_driver_class("Display"), "display");
        assert_eq!(classify_driver_class("MEDIA"), "audio");
        assert_eq!(classify_driver_class("USB"), "usb");
        assert_eq!(classify_driver_class("Bluetooth"), "bluetooth");
        assert_eq!(classify_driver_class("HIDClass"), "input");
        assert_eq!(classify_driver_class("Printer"), "other");

        let json = r#"[
          {
            "Driver": "oem5.inf",
            "OriginalFileName": "C:\\Windows\\System32\\DriverStore\\FileRepository\\iastorvd.inf_amd64_1234\\iastorvd.inf",
            "ClassName": "SCSIAdapter",
            "ProviderName": "Intel Corporation",
            "Date": "2025-02-14",
            "Version": "20.1.0.1015",
            "BootCritical": true
          },
          {
            "Driver": "oem8.inf",
            "OriginalFileName": "e1d.inf",
            "ClassName": "Net",
            "ProviderName": "Intel",
            "Date": "2024-11-01",
            "Version": "12.19.2.61",
            "BootCritical": false
          }
        ]"#;
        let parsed = parse_ps_drivers_json(json).unwrap();
        assert_eq!(parsed.len(), 2);
        let net = parsed
            .iter()
            .find(|d| d.published_name == "oem8.inf")
            .unwrap();
        assert_eq!(net.category, "network");
        assert!(!net.boot_critical);

        let stg = parsed
            .iter()
            .find(|d| d.published_name == "oem5.inf")
            .unwrap();
        assert_eq!(stg.category, "storage");
        assert_eq!(stg.original_file_name, "iastorvd.inf");
        assert!(stg.boot_critical);
    }

    #[test]
    fn validates_driver_export_directory_safely() {
        let sess = Path::new(r"C:\work\session_current");
        assert!(validate_driver_export_dir(Path::new(""), Some(sess)).is_err());
        assert!(validate_driver_export_dir(Path::new("rel\\drv"), Some(sess)).is_err());
        assert!(validate_driver_export_dir(Path::new(r"\\server\share\drv"), Some(sess)).is_err());
        assert!(validate_driver_export_dir(Path::new(r"C:\"), Some(sess)).is_err());
        assert!(
            validate_driver_export_dir(Path::new(r"C:\work\session_current\drv"), Some(sess))
                .is_err()
        );
        if let Some(sys) = std::env::var_os("SystemRoot") {
            assert!(validate_driver_export_dir(&PathBuf::from(sys), Some(sess)).is_err());
        }
        assert!(validate_driver_export_dir(Path::new(r"D:\ExportedDrivers"), Some(sess)).is_ok());
    }

    #[test]
    fn parses_non_datetime_driver_date_and_supports_mixed_case_inf() {
        assert_eq!(published_inf_subdir_name("oem12.Inf").unwrap(), "oem12");
        assert_eq!(published_inf_subdir_name("  OEM4.INF ").unwrap(), "oem4");
        assert!(published_inf_subdir_name(r"..\evil.inf").is_err());

        let json = r#"[
          {
            "Driver": "oem7.inf",
            "OriginalFileName": "nvme.inf",
            "ClassName": "SCSIAdapter",
            "ProviderName": "Contoso",
            "Date": 20250101,
            "Version": "1.0.0.0",
            "BootCritical": false
          },
          {
            "Driver": "oem8.inf",
            "OriginalFileName": "net.inf",
            "ClassName": "Net",
            "ProviderName": "Contoso",
            "Date": "02/14/2025 00:00:00",
            "Version": "2.0",
            "BootCritical": false
          }
        ]"#;
        let parsed = parse_ps_drivers_json(json).unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].date, "02/14/2025 00:00:00");
        assert_eq!(parsed[1].date, "20250101");
    }

    #[test]
    fn ensure_safe_export_subdir_tracks_ownership_and_rejects_symlinks() {
        let base = std::env::temp_dir().join(format!("w11_drv_sub_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let preexisting = base.join("oem1");
        fs::create_dir_all(&preexisting).unwrap();
        assert!(!ensure_safe_export_subdir(&preexisting).unwrap());

        let fresh = base.join("oem2");
        assert!(ensure_safe_export_subdir(&fresh).unwrap());
        assert!(fresh.is_dir());

        let file_collision = base.join("oem3");
        fs::write(&file_collision, b"not a dir").unwrap();
        assert!(ensure_safe_export_subdir(&file_collision).is_err());

        #[cfg(windows)]
        {
            let outside = base.join("outside");
            fs::create_dir_all(&outside).unwrap();
            let link_dir = base.join("oem_link");
            if std::os::windows::fs::symlink_dir(&outside, &link_dir).is_ok() {
                assert!(ensure_safe_export_subdir(&link_dir).is_err());
                assert!(validate_driver_export_dir(&link_dir.join("child"), None).is_err());
            }
        }

        assert!(scan_driver_path(Path::new(r"\\server\share\drv.inf")).is_err());

        let _ = fs::remove_dir_all(&base);
    }
}
