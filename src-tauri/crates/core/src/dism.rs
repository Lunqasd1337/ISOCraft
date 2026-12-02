use crate::apps::{ProvisionedAppxInfo, extract_package_family_name, protected_appx_reason};
use crate::drivers::{InstalledDriverInfo, RawPsDriver, map_raw_drivers};
use crate::error::{ApiError, CoreResult, ErrorCode};
use crate::features::{WindowsCapabilityInfo, WindowsFeatureInfo};
use crate::fs_utils::{
    is_symlink_or_reparse, is_unc_or_device_path, read_file_bounded, write_file_atomic,
};
use crate::image::{
    MountedIsoGuard, SourceKind, clear_readonly_recursive, locate_install_image_in_root,
    run_powershell_script_with_env,
};
use crate::process::{CommandOutput, ProcessGuard, run_tracked_command};
use crate::registry_services::read_offline_services_from_mount;
use crate::services::{WindowsServiceInfo, build_services_from_raw, reclassify_services};
use crate::wim::{export_single_edition, mount_wim, unmount_wim};
use crate::workspace_state::read_workspace_state_status;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::UNIX_EPOCH;

pub(crate) const JSON_BEGIN_MARKER: &str = "___ISOCRAFT_JSON_BEGIN___";
pub(crate) const JSON_END_MARKER: &str = "___ISOCRAFT_JSON_END___";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageCatalog {
    pub source_path: String,
    pub edition_index: u32,
    pub from_cache: bool,
    pub appx_packages: Vec<ProvisionedAppxInfo>,
    pub features: Vec<WindowsFeatureInfo>,
    pub capabilities: Vec<WindowsCapabilityInfo>,
    #[serde(default)]
    pub drivers: Vec<InstalledDriverInfo>,
    #[serde(default)]
    pub services: Vec<WindowsServiceInfo>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawPsAppx {
    display_name: Option<String>,
    package_name: String,
    version: Option<String>,
    publisher_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawPsFeature {
    feature_name: String,
    state: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawPsCapability {
    name: String,
    state: String,
}

fn fnv1a_64(input: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in input.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

fn catalog_cache_path(
    workspace_dir: &Path,
    source_path: &Path,
    index: u32,
    preferred_lang: Option<&str>,
) -> PathBuf {
    let norm_path = fs::canonicalize(source_path)
        .unwrap_or_else(|_| source_path.to_path_buf())
        .to_string_lossy()
        .to_lowercase();
    let meta = fs::metadata(source_path).ok();
    let len = meta.as_ref().map(|m| m.len()).unwrap_or(0);
    let mtime = meta
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let lang_key = preferred_lang
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase)
        .unwrap_or_else(|| "default".to_string());
    let key = format!("{norm_path}|{len}|{mtime}|{index}|{lang_key}|v4");
    workspace_dir
        .join("cache")
        .join(format!("catalog_{}.json", fnv1a_64(&key)))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawPsCatalogBundle {
    #[serde(default)]
    appx: Vec<RawPsAppx>,
    #[serde(default)]
    features: Vec<RawPsFeature>,
    #[serde(default)]
    capabilities: Vec<RawPsCapability>,
    #[serde(default)]
    drivers: Vec<RawPsDriver>,
}

fn map_raw_appx(raw: Vec<RawPsAppx>) -> Vec<ProvisionedAppxInfo> {
    let mut out: Vec<ProvisionedAppxInfo> = raw
        .into_iter()
        .map(|item| {
            let family = extract_package_family_name(&item.package_name);
            let reason = protected_appx_reason(&item.package_name)
                .or_else(|| protected_appx_reason(&family));
            let display = item
                .display_name
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| {
                    family
                        .split('_')
                        .next()
                        .unwrap_or(&item.package_name)
                        .to_string()
                });
            ProvisionedAppxInfo {
                display_name: display,
                package_name: item.package_name,
                package_family_name: family,
                version: item.version.unwrap_or_default(),
                publisher_id: item.publisher_id.unwrap_or_default(),
                is_protected: reason.is_some(),
                protection_reason: reason.map(|r| r.to_string()),
            }
        })
        .collect();

    out.sort_by(|a, b| {
        a.display_name
            .to_ascii_lowercase()
            .cmp(&b.display_name.to_ascii_lowercase())
    });
    out
}

fn map_raw_features(raw: Vec<RawPsFeature>) -> Vec<WindowsFeatureInfo> {
    let mut out: Vec<WindowsFeatureInfo> = raw
        .into_iter()
        .map(|f| WindowsFeatureInfo {
            name: f.feature_name,
            state: f.state,
        })
        .collect();

    out.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
    });
    out
}

fn map_raw_capabilities(raw: Vec<RawPsCapability>) -> Vec<WindowsCapabilityInfo> {
    let mut out: Vec<WindowsCapabilityInfo> = raw
        .into_iter()
        .map(|c| WindowsCapabilityInfo {
            name: c.name,
            state: c.state,
        })
        .collect();

    out.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
    });
    out
}

pub(crate) fn extract_framed_json(raw: &str) -> CoreResult<&str> {
    let Some(begin_pos) = raw.find(JSON_BEGIN_MARKER) else {
        return Err(ApiError::unknown(
            "Failed locating framed JSON begin marker in PowerShell output.",
        ));
    };
    let after_begin = &raw[begin_pos + JSON_BEGIN_MARKER.len()..];
    let Some(end_pos) = after_begin.find(JSON_END_MARKER) else {
        return Err(ApiError::unknown(
            "Failed locating framed JSON end marker in PowerShell output.",
        ));
    };
    Ok(after_begin[..end_pos].trim())
}

pub type CatalogBundleTuple = (
    Vec<ProvisionedAppxInfo>,
    Vec<WindowsFeatureInfo>,
    Vec<WindowsCapabilityInfo>,
    Vec<InstalledDriverInfo>,
);

pub fn parse_ps_catalog_bundle_json(json_str: &str) -> CoreResult<CatalogBundleTuple> {
    let trimmed = json_str.trim();
    if trimmed.is_empty() || trimmed == "null" {
        return Ok((Vec::new(), Vec::new(), Vec::new(), Vec::new()));
    }
    let raw: RawPsCatalogBundle = serde_json::from_str(trimmed)
        .map_err(|e| ApiError::unknown(format!("Failed parsing DISM Catalog Bundle JSON: {e}")))?;
    Ok((
        map_raw_appx(raw.appx),
        map_raw_features(raw.features),
        map_raw_capabilities(raw.capabilities),
        map_raw_drivers(raw.drivers),
    ))
}

pub fn parse_ps_appx_json(json_str: &str) -> CoreResult<Vec<ProvisionedAppxInfo>> {
    let trimmed = json_str.trim();
    if trimmed.is_empty() || trimmed == "null" {
        return Ok(Vec::new());
    }
    let raw: Vec<RawPsAppx> = serde_json::from_str(trimmed)
        .map_err(|e| ApiError::unknown(format!("Failed parsing DISM Appx JSON: {e}")))?;
    Ok(map_raw_appx(raw))
}

pub fn parse_ps_features_json(json_str: &str) -> CoreResult<Vec<WindowsFeatureInfo>> {
    let trimmed = json_str.trim();
    if trimmed.is_empty() || trimmed == "null" {
        return Ok(Vec::new());
    }
    let raw: Vec<RawPsFeature> = serde_json::from_str(trimmed)
        .map_err(|e| ApiError::unknown(format!("Failed parsing DISM Features JSON: {e}")))?;
    Ok(map_raw_features(raw))
}

pub fn parse_ps_capabilities_json(json_str: &str) -> CoreResult<Vec<WindowsCapabilityInfo>> {
    let trimmed = json_str.trim();
    if trimmed.is_empty() || trimmed == "null" {
        return Ok(Vec::new());
    }
    let raw: Vec<RawPsCapability> = serde_json::from_str(trimmed)
        .map_err(|e| ApiError::unknown(format!("Failed parsing DISM Capabilities JSON: {e}")))?;
    Ok(map_raw_capabilities(raw))
}

pub async fn query_mounted_appx_list(mount_dir: &Path) -> CoreResult<Vec<ProvisionedAppxInfo>> {
    query_mounted_appx_list_tracked(mount_dir, None).await
}

pub async fn query_mounted_appx_list_tracked(
    mount_dir: &Path,
    guard: Option<&ProcessGuard>,
) -> CoreResult<Vec<ProvisionedAppxInfo>> {
    let script = format!(
        "$ErrorActionPreference = 'Stop'; Import-Module Dism -ErrorAction Stop; \
         $items = @(Get-AppxProvisionedPackage -Path $env:ISOCRAFT_TARGET_PATH -ErrorAction Stop | Select-Object DisplayName, PackageName, @{{N='Version';E={{$_.Version.ToString()}}}}, PublisherId); \
         Write-Output '{JSON_BEGIN_MARKER}'; \
         Write-Output (ConvertTo-Json -InputObject $items -Depth 4 -Compress); \
         Write-Output '{JSON_END_MARKER}'"
    );
    let raw = run_powershell_script_with_env(
        &script,
        &[("ISOCRAFT_TARGET_PATH", mount_dir.as_os_str())],
        guard,
    )
    .await?;
    let json = extract_framed_json(&raw)?;
    parse_ps_appx_json(json)
}

pub async fn query_mounted_features_list(mount_dir: &Path) -> CoreResult<Vec<WindowsFeatureInfo>> {
    query_mounted_features_list_tracked(mount_dir, None).await
}

pub async fn query_mounted_features_list_tracked(
    mount_dir: &Path,
    guard: Option<&ProcessGuard>,
) -> CoreResult<Vec<WindowsFeatureInfo>> {
    let script = format!(
        "$ErrorActionPreference = 'Stop'; Import-Module Dism -ErrorAction Stop; \
         $items = @(Get-WindowsOptionalFeature -Path $env:ISOCRAFT_TARGET_PATH -ErrorAction Stop | Select-Object FeatureName, @{{N='State';E={{$_.State.ToString()}}}}); \
         Write-Output '{JSON_BEGIN_MARKER}'; \
         Write-Output (ConvertTo-Json -InputObject $items -Depth 3 -Compress); \
         Write-Output '{JSON_END_MARKER}'"
    );
    let raw = run_powershell_script_with_env(
        &script,
        &[("ISOCRAFT_TARGET_PATH", mount_dir.as_os_str())],
        guard,
    )
    .await?;
    let json = extract_framed_json(&raw)?;
    parse_ps_features_json(json)
}

pub async fn query_mounted_capabilities_list(
    mount_dir: &Path,
) -> CoreResult<Vec<WindowsCapabilityInfo>> {
    query_mounted_capabilities_list_tracked(mount_dir, None).await
}

pub async fn query_mounted_capabilities_list_tracked(
    mount_dir: &Path,
    guard: Option<&ProcessGuard>,
) -> CoreResult<Vec<WindowsCapabilityInfo>> {
    let script = format!(
        "$ErrorActionPreference = 'Stop'; Import-Module Dism -ErrorAction Stop; \
         $items = @(Get-WindowsCapability -Path $env:ISOCRAFT_TARGET_PATH -ErrorAction Stop | Select-Object Name, @{{N='State';E={{$_.State.ToString()}}}}); \
         Write-Output '{JSON_BEGIN_MARKER}'; \
         Write-Output (ConvertTo-Json -InputObject $items -Depth 3 -Compress); \
         Write-Output '{JSON_END_MARKER}'"
    );
    let raw = run_powershell_script_with_env(
        &script,
        &[("ISOCRAFT_TARGET_PATH", mount_dir.as_os_str())],
        guard,
    )
    .await?;
    let json = extract_framed_json(&raw)?;
    parse_ps_capabilities_json(json)
}

pub async fn query_mounted_catalog_bundle_tracked(
    mount_dir: &Path,
    guard: Option<&ProcessGuard>,
) -> CoreResult<CatalogBundleTuple> {
    let script = format!(
        "$ErrorActionPreference = 'Stop'; Import-Module Dism -ErrorAction Stop; \
         $p = $env:ISOCRAFT_TARGET_PATH; \
         $appx = @(Get-AppxProvisionedPackage -Path $p -ErrorAction Stop | Select-Object DisplayName, PackageName, @{{N='Version';E={{$_.Version.ToString()}}}}, PublisherId); \
         $feats = @(Get-WindowsOptionalFeature -Path $p -ErrorAction Stop | Select-Object FeatureName, @{{N='State';E={{$_.State.ToString()}}}}); \
         $caps = @(Get-WindowsCapability -Path $p -ErrorAction Stop | Select-Object Name, @{{N='State';E={{$_.State.ToString()}}}}); \
         $drvs = @(Get-WindowsDriver -Path $p -ErrorAction Stop | Select-Object \
           @{{N='Driver';E={{if($_.Driver){{$_.Driver.ToString()}}else{{''}}}}}}, \
           @{{N='OriginalFileName';E={{if($_.OriginalFileName){{$_.OriginalFileName.ToString()}}else{{''}}}}}}, \
           @{{N='ClassName';E={{if($_.ClassName){{$_.ClassName.ToString()}}else{{''}}}}}}, \
           @{{N='ProviderName';E={{if($_.ProviderName){{$_.ProviderName.ToString()}}else{{''}}}}}}, \
           @{{N='Date';E={{if($_.Date -is [datetime]){{$_.Date.ToString('yyyy-MM-dd')}}elseif($_.Date){{$_.Date.ToString()}}else{{''}}}}}}, \
           @{{N='Version';E={{if($_.Version){{$_.Version.ToString()}}else{{''}}}}}}, \
           @{{N='BootCritical';E={{[bool]$_.BootCritical}}}}); \
         $bundle = [PSCustomObject]@{{ Appx = $appx; Features = $feats; Capabilities = $caps; Drivers = $drvs }}; \
         Write-Output '{JSON_BEGIN_MARKER}'; \
         Write-Output (ConvertTo-Json -InputObject $bundle -Depth 5 -Compress); \
         Write-Output '{JSON_END_MARKER}'"
    );
    let raw = run_powershell_script_with_env(
        &script,
        &[("ISOCRAFT_TARGET_PATH", mount_dir.as_os_str())],
        guard,
    )
    .await?;
    let json = extract_framed_json(&raw)?;
    parse_ps_catalog_bundle_json(json)
}

pub(crate) async fn run_dism_command<F>(
    dism_path: &Path,
    args: &[String],
    guard: Option<&ProcessGuard>,
    mut on_log: F,
) -> CoreResult<CommandOutput>
where
    F: FnMut(&str) + Send,
{
    run_tracked_command(&dism_path.to_string_lossy(), args, None, guard, |l| {
        if !l.trim().is_empty() {
            on_log(l);
        }
    })
    .await
}

pub(crate) async fn run_dism_step<F>(
    dism_path: &Path,
    args: &[String],
    error_prefix: &str,
    guard: Option<&ProcessGuard>,
    on_log: F,
) -> CoreResult<()>
where
    F: FnMut(&str) + Send,
{
    let out = run_dism_command(dism_path, args, guard, on_log).await?;
    if out.exit_code != 0 {
        return Err(ApiError::unknown(format!(
            "{error_prefix} (exit {}): {} {}",
            out.exit_code,
            out.stdout.trim(),
            out.stderr.trim()
        )));
    }
    Ok(())
}

struct TempFileGuard {
    path: PathBuf,
    active: bool,
}

impl TempFileGuard {
    fn new(path: PathBuf, active: bool) -> Self {
        Self { path, active }
    }

    fn defuse(&mut self) {
        self.active = false;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if self.active {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn validate_catalog_source(source_path: &Path) -> CoreResult<()> {
    let path_str = source_path.to_string_lossy().to_string();
    if is_unc_or_device_path(source_path) {
        return Err(ApiError::new(
            ErrorCode::SourceSymlinkUnsupported,
            format!("Source image must be a regular non-symlink file: '{path_str}'"),
        )
        .with_param("path", path_str));
    }
    let meta = fs::symlink_metadata(source_path).map_err(|_| {
        ApiError::new(
            ErrorCode::ImageFileNotFound,
            format!("Image file not found: {path_str}"),
        )
        .with_param("path", &path_str)
    })?;
    if is_symlink_or_reparse(&meta) || !meta.is_file() {
        return Err(ApiError::new(
            ErrorCode::SourceSymlinkUnsupported,
            format!("Source image must be a regular non-symlink file: '{path_str}'"),
        )
        .with_param("path", path_str));
    }
    Ok(())
}

async fn try_load_cached_catalog(cache_path: &Path, index: u32) -> Option<ImageCatalog> {
    let cp = cache_path.to_path_buf();
    tokio::task::spawn_blocking(move || -> Option<ImageCatalog> {
        if !cp.is_file() {
            return None;
        }
        let bytes = read_file_bounded(&cp, 32 * 1024 * 1024, true).ok()?;
        let raw = std::str::from_utf8(&bytes).ok()?;
        let mut cached = serde_json::from_str::<ImageCatalog>(raw).ok()?;
        if cached.edition_index == index
            && (!cached.appx_packages.is_empty()
                || !cached.features.is_empty()
                || !cached.capabilities.is_empty())
        {
            for pkg in &mut cached.appx_packages {
                let reason = protected_appx_reason(&pkg.package_name)
                    .or_else(|| protected_appx_reason(&pkg.package_family_name));
                pkg.is_protected = reason.is_some();
                pkg.protection_reason = reason.map(str::to_string);
            }
            reclassify_services(&mut cached.services);
            cached.from_cache = true;
            return Some(cached);
        }
        None
    })
    .await
    .ok()
    .flatten()
}

fn prepare_ro_inspect_dirs(
    inspect_dir: &Path,
    ro_mount_dir: &Path,
    temp_wim: &Path,
) -> CoreResult<()> {
    if let Ok(meta) = fs::symlink_metadata(inspect_dir)
        && (is_symlink_or_reparse(&meta) || !meta.is_dir())
    {
        return Err(ApiError::unknown(format!(
            "Inspect directory '{}' must be a regular non-symlink directory.",
            inspect_dir.display()
        )));
    }

    match fs::symlink_metadata(ro_mount_dir) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) {
                let path_str = ro_mount_dir.to_string_lossy().to_string();
                return Err(ApiError::new(
                    ErrorCode::SymlinkNotAllowed,
                    format!("Symbolic links and reparse points are not allowed for '{path_str}'."),
                )
                .with_param("path", path_str));
            }
            if meta.is_dir() {
                let _ = clear_readonly_recursive(ro_mount_dir);
                fs::remove_dir_all(ro_mount_dir).map_err(|e| {
                    ApiError::unknown(format!(
                        "Failed cleaning stale read-only mount dir '{}': {e}",
                        ro_mount_dir.display()
                    ))
                })?;
            } else {
                fs::remove_file(ro_mount_dir).map_err(|e| {
                    ApiError::unknown(format!(
                        "Failed removing stale mount path '{}': {e}",
                        ro_mount_dir.display()
                    ))
                })?;
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => {
            return Err(ApiError::unknown(format!(
                "Failed inspecting read-only mount dir '{}': {e}",
                ro_mount_dir.display()
            )));
        }
    }

    match fs::symlink_metadata(temp_wim) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) {
                let path_str = temp_wim.to_string_lossy().to_string();
                return Err(ApiError::new(
                    ErrorCode::SymlinkNotAllowed,
                    format!("Symbolic links and reparse points are not allowed for '{path_str}'."),
                )
                .with_param("path", path_str));
            }
            let _ = clear_readonly_recursive(temp_wim);
            if meta.is_dir() {
                fs::remove_dir_all(temp_wim).map_err(|e| {
                    ApiError::unknown(format!("Failed cleaning stale temp WIM dir: {e}"))
                })?;
            } else {
                fs::remove_file(temp_wim).map_err(|e| {
                    ApiError::unknown(format!("Failed removing stale temp WIM: {e}"))
                })?;
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => {
            return Err(ApiError::unknown(format!(
                "Failed inspecting temp WIM '{}': {e}",
                temp_wim.display()
            )));
        }
    }

    fs::create_dir_all(inspect_dir)
        .map_err(|e| ApiError::unknown(format!("Failed creating inspect directory: {e}")))
}

async fn prepare_wim_for_ro_mount<F>(
    wimlib_path: &Path,
    source_path: &Path,
    source_kind: &SourceKind,
    index: u32,
    temp_wim: &Path,
    guard: Option<&ProcessGuard>,
    on_log: &mut F,
) -> CoreResult<(PathBuf, u32)>
where
    F: FnMut(&str) + Send,
{
    match source_kind {
        SourceKind::Wim => Ok((source_path.to_path_buf(), index)),
        SourceKind::Esd => {
            on_log("Exporting ESD index to temporary WIM for read-only catalog inspection...");
            export_single_edition(wimlib_path, source_path, index, temp_wim, guard, |l| {
                on_log(l);
            })
            .await?;
            Ok((temp_wim.to_path_buf(), 1))
        }
        SourceKind::Iso => {
            on_log(&format!(
                "Temporarily mounting ISO for catalog inspection: {}",
                source_path.display()
            ));
            let iso_guard = MountedIsoGuard::mount(source_path, guard).await?;
            let drive_root = iso_guard.drive_root();

            let located =
                tokio::task::spawn_blocking(move || locate_install_image_in_root(&drive_root))
                    .await
                    .map_err(|e| {
                        ApiError::unknown(format!("ISO payload probe task failed: {e}"))
                    })?;

            let export_res = match located {
                Some((install_path, kind)) => {
                    if kind == "esd" {
                        on_log(
                            "Exporting ISO install.esd index to temporary WIM for catalog scan...",
                        );
                    } else {
                        on_log("Preparing temporary single-index WIM from ISO for catalog scan...");
                    }
                    export_single_edition(wimlib_path, &install_path, index, temp_wim, guard, |l| {
                        on_log(l)
                    })
                    .await
                }
                None => Err(ApiError::unknown(
                    "ISO does not contain sources\\install.wim or sources\\install.esd",
                )),
            };

            let _ = iso_guard.dismount().await;
            export_res?;
            Ok((temp_wim.to_path_buf(), 1))
        }
    }
}

async fn query_offline_services_for_catalog(
    mount_dir: &Path,
    inspect_dir: &Path,
    workspace_dir: &Path,
    preferred_lang: Option<&str>,
    guard: Option<&ProcessGuard>,
) -> CoreResult<Vec<WindowsServiceInfo>> {
    let mount_clone = mount_dir.to_path_buf();
    let inspect_clone = inspect_dir.to_path_buf();
    let ws_clone = workspace_dir.to_path_buf();
    let lang_clone = preferred_lang.map(str::to_string);
    let cancel_flag = guard.map(|g| g.cancel_handle());

    tokio::task::spawn_blocking(move || {
        let raw = read_offline_services_from_mount(
            &mount_clone,
            &inspect_clone,
            &ws_clone,
            || {
                cancel_flag
                    .as_ref()
                    .is_some_and(|c| c.load(Ordering::SeqCst))
            },
            |_msg| {},
        )?;
        Ok::<Vec<WindowsServiceInfo>, ApiError>(build_services_from_raw(
            &mount_clone,
            raw,
            lang_clone.as_deref(),
        ))
    })
    .await
    .map_err(|e| ApiError::unknown(format!("Offline services scan task panicked: {e}")))
    .and_then(|r| r)
}

async fn save_cached_catalog(cache_path: &Path, catalog: &ImageCatalog) -> CoreResult<()> {
    let cache_clone = cache_path.to_path_buf();
    let cat_clone = catalog.clone();
    tokio::task::spawn_blocking(move || -> CoreResult<()> {
        let cache_is_symlink = fs::symlink_metadata(&cache_clone)
            .map(|m| is_symlink_or_reparse(&m))
            .unwrap_or(false);
        if cache_is_symlink {
            return Err(ApiError::unknown(format!(
                "Refusing to write catalog cache to symlink '{}'.",
                cache_clone.display()
            )));
        }
        let json = serde_json::to_string_pretty(&cat_clone)
            .map_err(|e| ApiError::unknown(format!("Failed serializing catalog cache: {e}")))?;
        write_file_atomic(&cache_clone, json.as_bytes())
    })
    .await
    .map_err(|e| ApiError::unknown(format!("Catalog cache write task panicked: {e}")))?
}

/// Loads the catalog (Provisioned Appx, Optional Features, Capabilities, Drivers, Services) for a selected edition.
/// Uses disk cache when valid; otherwise performs a single read-only mount, extracts JSON via
/// a single PowerShell Dism session and reads offline Services via Win32, then immediately unmounts with `/Discard`.
#[allow(clippy::too_many_arguments)]
pub async fn load_image_catalog<F>(
    dism_path: &Path,
    wimlib_path: &Path,
    source_path: &Path,
    source_kind: &SourceKind,
    index: u32,
    workspace_dir: &Path,
    force_refresh: bool,
    preferred_lang: Option<&str>,
    guard: Option<&ProcessGuard>,
    mut on_log: F,
) -> CoreResult<ImageCatalog>
where
    F: FnMut(&str) + Send,
{
    let src_check = source_path.to_path_buf();
    let ws_for_cache = workspace_dir.to_path_buf();
    let src_for_cache = source_path.to_path_buf();
    let lang_for_cache = preferred_lang.map(str::to_string);
    let cache_path = tokio::task::spawn_blocking(move || -> CoreResult<PathBuf> {
        validate_catalog_source(&src_check)?;
        Ok(catalog_cache_path(
            &ws_for_cache,
            &src_for_cache,
            index,
            lang_for_cache.as_deref(),
        ))
    })
    .await
    .map_err(|e| ApiError::unknown(format!("Catalog source validation task failed: {e}")))??;

    if !force_refresh && let Some(cached) = try_load_cached_catalog(&cache_path, index).await {
        on_log(&format!(
            "Loaded edition catalog from cache ({} Appx, {} Features, {} Capabilities, {} Drivers, {} Services).",
            cached.appx_packages.len(),
            cached.features.len(),
            cached.capabilities.len(),
            cached.drivers.len(),
            cached.services.len()
        ));
        return Ok(cached);
    }

    let ws_check = workspace_dir.to_path_buf();
    let (ws_state, is_corrupted) =
        tokio::task::spawn_blocking(move || read_workspace_state_status(&ws_check))
            .await
            .map_err(|e| ApiError::unknown(format!("Workspace state check task failed: {e}")))?;
    if is_corrupted || !ws_state.active_mounts.is_empty() || !ws_state.loaded_hives.is_empty() {
        return Err(ApiError::new(
            ErrorCode::BuildDirtyWorkspace,
            "Workspace has active WIM mounts or loaded registry hives. Run workspace recovery before starting a build.",
        ));
    }

    let inspect_dir = workspace_dir.join("cache").join("ro_inspect");
    let ro_mount_dir = inspect_dir.join("mount");
    let temp_wim = inspect_dir.join("ro_temp.wim");

    let insp_clone = inspect_dir.clone();
    let mount_clone = ro_mount_dir.clone();
    let wim_clone = temp_wim.clone();
    tokio::task::spawn_blocking(move || {
        prepare_ro_inspect_dirs(&insp_clone, &mount_clone, &wim_clone)
    })
    .await
    .map_err(|e| ApiError::unknown(format!("Failed preparing inspect directories task: {e}")))??;

    let mut temp_wim_guard =
        TempFileGuard::new(temp_wim.clone(), !matches!(source_kind, SourceKind::Wim));

    let res: CoreResult<ImageCatalog> = async {
        let (wim_to_mount, mount_index) = prepare_wim_for_ro_mount(
            wimlib_path,
            source_path,
            source_kind,
            index,
            &temp_wim,
            guard,
            &mut on_log,
        )
        .await?;

        mount_wim(
            dism_path,
            &wim_to_mount,
            mount_index,
            &ro_mount_dir,
            true,
            workspace_dir,
            guard,
            |l| on_log(l),
        )
        .await?;

        on_log(
            "Querying Appx, Optional Features, Capabilities, and Drivers via PowerShell Dism...",
        );
        let query_res = query_mounted_catalog_bundle_tracked(&ro_mount_dir, guard).await;

        let services_res = match &query_res {
            Ok(_) => {
                on_log("Reading offline Windows Services & MUI metadata from SYSTEM hive...");
                query_offline_services_for_catalog(
                    &ro_mount_dir,
                    &inspect_dir,
                    workspace_dir,
                    preferred_lang,
                    guard,
                )
                .await
            }
            Err(_) => Ok(Vec::new()),
        };

        let unmount_res = unmount_wim(dism_path, &ro_mount_dir, false, workspace_dir, None, |l| {
            on_log(l)
        })
        .await;

        let (appx_packages, features, capabilities, drivers) = match (query_res, unmount_res) {
            (Ok(bundle), Ok(())) => bundle,
            (Err(qerr), Ok(())) => return Err(qerr),
            (Ok(_), Err(uerr)) => return Err(uerr),
            (Err(qerr), Err(uerr)) => {
                return Err(ApiError::unknown(format!(
                    "{qerr}; additionally unmount failed: {uerr}"
                )));
            }
        };

        let (services, services_ok) = match services_res {
            Ok(svcs) => (svcs, true),
            Err(err) => {
                if guard.is_some_and(|g| g.is_cancel_requested()) {
                    return Err(ApiError::cancelled());
                }
                on_log(&format!(
                    "Warning: failed reading offline services catalog ({err}); continuing without services."
                ));
                (Vec::new(), false)
            }
        };

        let catalog = ImageCatalog {
            source_path: source_path.to_string_lossy().to_string(),
            edition_index: index,
            from_cache: false,
            appx_packages,
            features,
            capabilities,
            drivers,
            services,
        };

        if services_ok {
            match save_cached_catalog(&cache_path, &catalog).await {
                Ok(()) => on_log(&format!(
                    "Catalog cached ({} Appx, {} Features, {} Capabilities, {} Drivers, {} Services).",
                    catalog.appx_packages.len(),
                    catalog.features.len(),
                    catalog.capabilities.len(),
                    catalog.drivers.len(),
                    catalog.services.len()
                )),
                Err(err) => on_log(&format!(
                    "Warning: failed writing catalog cache ({err})."
                )),
            }
        } else {
            on_log(
                "Skipping catalog disk cache write because offline services could not be read.",
            );
        }

        Ok(catalog)
    }
    .await;

    if temp_wim_guard.active && tokio::fs::try_exists(&temp_wim).await.unwrap_or(false) {
        let _ = tokio::fs::remove_file(&temp_wim).await;
        temp_wim_guard.defuse();
    }

    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_appx_json_array_and_marks_protected() {
        let json = r#"[
          {
            "DisplayName": "Microsoft Store",
            "PackageName": "Microsoft.WindowsStore_22409.1401.6.0_x64__8wekyb3d8bbwe",
            "Version": "22409.1401.6.0",
            "PublisherId": "8wekyb3d8bbwe"
          },
          {
            "DisplayName": "Microsoft Clipchamp",
            "PackageName": "Clipchamp.Clipchamp_3.1.0.0_neutral__yxz26nhyzhsrt",
            "Version": "3.1.0.0",
            "PublisherId": "yxz26nhyzhsrt"
          }
        ]"#;
        let items = parse_ps_appx_json(json).unwrap();
        assert_eq!(items.len(), 2);
        let store = items
            .iter()
            .find(|i| i.package_family_name == "Microsoft.WindowsStore_8wekyb3d8bbwe")
            .unwrap();
        assert!(store.is_protected);
        assert_eq!(store.protection_reason.as_deref(), Some("store"));

        let clip = items
            .iter()
            .find(|i| i.display_name == "Microsoft Clipchamp")
            .unwrap();
        assert!(!clip.is_protected);
    }

    #[test]
    fn parses_features_and_capabilities_json() {
        let feat_json = r#"[
          {"FeatureName": "NetFx3", "State": "DisabledWithPayloadRemoved"},
          {"FeatureName": "Microsoft-Hyper-V-All", "State": "Enabled"}
        ]"#;
        let feats = parse_ps_features_json(feat_json).unwrap();
        assert_eq!(feats.len(), 2);
        assert_eq!(feats[1].name, "NetFx3");

        let cap_json = r#"[{"Name": "OpenSSH.Client~~~~0.0.1.0", "State": "Installed"}]"#;
        let caps = parse_ps_capabilities_json(cap_json).unwrap();
        assert_eq!(caps.len(), 1);
        assert_eq!(caps[0].state, "Installed");
    }

    #[test]
    fn parses_combined_catalog_bundle_json() {
        let bundle = r#"{
          "Appx": [
            {"DisplayName":"Microsoft Store","PackageName":"Microsoft.WindowsStore_1.0_x64__8wekyb3d8bbwe","Version":"1.0","PublisherId":"8wekyb3d8bbwe"}
          ],
          "Features": [
            {"FeatureName":"NetFx3","State":"DisabledWithPayloadRemoved"}
          ],
          "Capabilities": [
            {"Name":"OpenSSH.Client~~~~0.0.1.0","State":"Installed"}
          ],
          "Drivers": [
            {"Driver":"oem3.inf","OriginalFileName":"nvme.inf","ClassName":"SCSIAdapter","ProviderName":"Intel","Date":"2025-01-10","Version":"1.0.0.1","BootCritical":true}
          ]
        }"#;
        let (appx, feats, caps, drvs) = parse_ps_catalog_bundle_json(bundle).unwrap();
        assert_eq!(appx.len(), 1);
        assert!(appx[0].is_protected);
        assert_eq!(feats.len(), 1);
        assert_eq!(feats[0].name, "NetFx3");
        assert_eq!(caps.len(), 1);
        assert_eq!(caps[0].name, "OpenSSH.Client~~~~0.0.1.0");
        assert_eq!(drvs.len(), 1);
        assert_eq!(drvs[0].published_name, "oem3.inf");
        assert_eq!(drvs[0].category, "storage");
        assert!(drvs[0].boot_critical);
    }

    #[test]
    fn catalog_cache_path_includes_preferred_lang_and_v4_key() {
        let dir = std::env::temp_dir().join(format!("isocraft_cache_key_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let src = dir.join("install.wim");
        fs::write(&src, b"wim").unwrap();

        let p_ru = catalog_cache_path(&dir, &src, 1, Some("ru-RU"));
        let p_ru_case = catalog_cache_path(&dir, &src, 1, Some(" RU-ru "));
        let p_en = catalog_cache_path(&dir, &src, 1, Some("en-US"));
        let p_none = catalog_cache_path(&dir, &src, 1, None);

        assert_eq!(p_ru, p_ru_case);
        assert_ne!(p_ru, p_en);
        assert_ne!(p_ru, p_none);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn extracts_framed_json_with_noisy_stdout_and_rejects_unframed() {
        let noisy = format!(
            "WARNING: Initializing module...\n{JSON_BEGIN_MARKER}\n{{\"Appx\":[]}}\n{JSON_END_MARKER}\nDone.\n"
        );
        assert_eq!(extract_framed_json(&noisy).unwrap(), "{\"Appx\":[]}");
        assert!(extract_framed_json("{\"Appx\":[]}").is_err());
        assert!(extract_framed_json(JSON_BEGIN_MARKER).is_err());
    }

    #[test]
    fn temp_file_guard_cleans_up_on_drop_unless_defused() {
        let dir = std::env::temp_dir().join(format!("isocraft_tmp_guard_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let f1 = dir.join("ro_temp_1.wim");
        fs::write(&f1, b"partial").unwrap();
        {
            let _g = TempFileGuard::new(f1.clone(), true);
        }
        assert!(!f1.exists());

        let f2 = dir.join("ro_temp_2.wim");
        fs::write(&f2, b"keep").unwrap();
        {
            let mut g = TempFileGuard::new(f2.clone(), true);
            g.defuse();
        }
        assert!(f2.exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn validate_catalog_source_and_prepare_ro_inspect_dirs_work_safely() {
        let dir = std::env::temp_dir().join(format!("isocraft_dism_prep_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let inspect_dir = dir.join("ro_inspect");
        let ro_mount = inspect_dir.join("mount");
        let stale_file = ro_mount.join("stale.txt");
        let temp_wim = inspect_dir.join("ro_temp.wim");
        fs::create_dir_all(&ro_mount).unwrap();
        fs::write(&stale_file, b"stale").unwrap();
        let mut perms = fs::metadata(&stale_file).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&stale_file, perms).unwrap();
        fs::write(&temp_wim, b"old_wim").unwrap();

        prepare_ro_inspect_dirs(&inspect_dir, &ro_mount, &temp_wim).unwrap();
        assert!(!ro_mount.exists());
        assert!(!temp_wim.exists());
        assert!(inspect_dir.is_dir());

        let src_file = dir.join("source.wim");
        fs::write(&src_file, b"wim").unwrap();
        assert!(validate_catalog_source(&src_file).is_ok());
        assert!(validate_catalog_source(&dir).is_err());

        #[cfg(windows)]
        {
            let sym_src = dir.join("sym_source.wim");
            if std::os::windows::fs::symlink_file(&src_file, &sym_src).is_ok() {
                assert!(validate_catalog_source(&sym_src).is_err());
            }
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
