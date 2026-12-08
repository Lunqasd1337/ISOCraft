use crate::apps::StubOption;
use crate::drivers::is_valid_published_inf_name;
use crate::error::{ApiError, CoreResult, ErrorCode};
use crate::features::{validate_capability_name, validate_feature_name};
use crate::files::{
    ConflictPolicy, FileTarget, check_protected_relative_path, normalize_destination_dir,
};
use crate::fs_utils::{
    is_symlink_or_reparse, is_unc_or_device_path, is_windows_reserved_name, read_file_bounded,
    write_file_atomic,
};
use crate::post_setup::{
    FirstLogonMode, PostSetupItem, PostSetupItemKind, PostSetupPhase, WingetScope, WingetSource,
    validate_post_setup_item_metadata,
};
use crate::services::{
    ServiceStartChange, ServiceStartType, ServicesBuildPlan, validate_services_plan,
};
use crate::wim::InstallOutputFormat;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

pub const PRESET_SCHEMA_VERSION: &str = "1.0";

fn default_true() -> bool {
    true
}

fn default_target_arch() -> String {
    "x64".to_string()
}

fn default_target() -> String {
    "iso".to_string()
}

fn default_install_format() -> InstallOutputFormat {
    InstallOutputFormat::Wim
}

fn default_volume_label() -> String {
    "WIN11_CUSTOM".to_string()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PresetMeta {
    pub name: String,
    pub description: String,
    pub created_at: String,
    #[serde(default = "default_target_arch")]
    pub target_arch: String,
    pub target_edition_hint: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum PresetRemoveAppx {
    Detailed {
        #[serde(rename = "packageFamilyName")]
        package_family_name: String,
        #[serde(rename = "displayNameHint", default)]
        display_name_hint: Option<String>,
    },
    FamilyOnly(String),
}

impl PresetRemoveAppx {
    pub fn package_family_name(&self) -> &str {
        match self {
            PresetRemoveAppx::Detailed {
                package_family_name,
                ..
            } => package_family_name.as_str(),
            PresetRemoveAppx::FamilyOnly(s) => s.as_str(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PresetAddAppx {
    pub package_path: String,
    pub dependency_paths: Vec<String>,
    pub license_path: Option<String>,
    #[serde(default = "default_true")]
    pub skip_license: bool,
    #[serde(default = "default_true")]
    pub region_all: bool,
    pub stub_option: StubOption,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PresetApps {
    pub remove_packages: Vec<PresetRemoveAppx>,
    pub add_packages: Vec<PresetAddAppx>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PresetFeatureEnable {
    pub name: String,
    #[serde(default = "default_true")]
    pub enable_all: bool,
    #[serde(default = "default_true")]
    pub limit_access: bool,
    pub custom_sxs_path: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PresetCapabilityAdd {
    pub name: String,
    #[serde(default = "default_true")]
    pub limit_access: bool,
    pub custom_sxs_path: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PresetFeatures {
    pub enable: Vec<PresetFeatureEnable>,
    pub disable: Vec<String>,
    pub capabilities_add: Vec<PresetCapabilityAdd>,
    pub capabilities_remove: Vec<String>,
    pub default_sxs_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresetServiceChange {
    pub name: String,
    pub start_type: ServiceStartType,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PresetServices {
    pub changes: Vec<PresetServiceChange>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresetUpdateItem {
    pub path: String,
    pub is_directory: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PresetUpdates {
    pub items: Vec<PresetUpdateItem>,
    pub run_component_cleanup: bool,
    pub cleanup_reset_base: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresetRegFile {
    pub path: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PresetRegistry {
    pub reg_files: Vec<PresetRegFile>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresetFileItem {
    pub source_path: String,
    pub is_directory: bool,
    pub target: FileTarget,
    pub destination_path: String,
    #[serde(default)]
    pub conflict_policy: ConflictPolicy,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PresetFiles {
    pub items: Vec<PresetFileItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresetPostSetupItem {
    #[serde(default)]
    pub id: String,
    pub kind: PostSetupItemKind,
    pub phase: PostSetupPhase,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub source_path: Option<String>,
    #[serde(default)]
    pub args: String,
    #[serde(default)]
    pub winget_id: Option<String>,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub winget_source: WingetSource,
    #[serde(default)]
    pub winget_scope: WingetScope,
}

impl From<&PresetPostSetupItem> for PostSetupItem {
    fn from(item: &PresetPostSetupItem) -> Self {
        Self {
            id: item.id.clone(),
            kind: item.kind,
            phase: item.phase,
            enabled: item.enabled,
            source_path: item.source_path.clone(),
            args: item.args.clone(),
            winget_id: item.winget_id.clone(),
            display_name: item.display_name.clone(),
            winget_source: item.winget_source,
            winget_scope: item.winget_scope,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PresetPostSetup {
    pub items: Vec<PresetPostSetupItem>,
    pub first_logon_mode: FirstLogonMode,
    #[serde(default = "default_true")]
    pub cleanup_temp_files: bool,
    #[serde(default = "default_true")]
    pub wait_for_network: bool,
    #[serde(default = "default_true")]
    pub elevate_first_logon: bool,
}

impl Default for PresetPostSetup {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            first_logon_mode: FirstLogonMode::RunOnce,
            cleanup_temp_files: true,
            wait_for_network: true,
            elevate_first_logon: true,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PresetDriverItem {
    pub path: String,
    pub is_directory: Option<bool>,
    #[serde(default = "default_true")]
    pub recurse: bool,
    pub force_unsigned: bool,
    #[serde(default = "default_true")]
    pub inject_to_install_wim: bool,
    pub inject_to_boot_wim: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PresetDrivers {
    pub items: Vec<PresetDriverItem>,
    pub remove_published_names: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PresetOutput {
    #[serde(default = "default_target")]
    pub target: String,
    #[serde(default = "default_install_format")]
    pub install_format: InstallOutputFormat,
    pub autounattend_path: Option<String>,
    pub add_generic_ei_cfg: bool,
    #[serde(default = "default_true")]
    pub uefi_no_prompt: bool,
    #[serde(default = "default_volume_label")]
    pub volume_label: String,
}

impl Default for PresetOutput {
    fn default() -> Self {
        Self {
            target: default_target(),
            install_format: default_install_format(),
            autounattend_path: None,
            add_generic_ei_cfg: false,
            uefi_no_prompt: true,
            volume_label: default_volume_label(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StudioPreset {
    pub schema_version: String,
    pub meta: PresetMeta,
    pub apps: PresetApps,
    pub features: PresetFeatures,
    pub services: PresetServices,
    pub updates: PresetUpdates,
    pub drivers: PresetDrivers,
    pub registry: PresetRegistry,
    pub files: PresetFiles,
    pub post_setup: PresetPostSetup,
    pub output: PresetOutput,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MissingPathKind {
    AppxPackage,
    AppxDependency,
    AppxLicense,
    FeaturesSxs,
    UpdateItem,
    DriverItem,
    RegFile,
    CustomFile,
    PostSetupFile,
    AutounattendXml,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MissingPresetPath {
    pub id: String,
    pub kind: MissingPathKind,
    pub expected_directory: bool,
    pub path: String,
    pub parent_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresetImportResult {
    pub preset: StudioPreset,
    pub missing_paths: Vec<MissingPresetPath>,
}

fn path_exists_matching(raw_path: &str, expect_dir: bool) -> bool {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return false;
    }
    let p = Path::new(trimmed);
    if is_unc_or_device_path(p) {
        return false;
    }
    let Ok(meta) = fs::symlink_metadata(p) else {
        return false;
    };
    if is_symlink_or_reparse(&meta) {
        return false;
    }
    if expect_dir {
        meta.is_dir()
    } else {
        meta.is_file()
    }
}

struct PresetPathRef<'a> {
    kind: MissingPathKind,
    expected_directory: bool,
    path: &'a str,
    parent_path: Option<&'a str>,
    check_missing: bool,
}

fn for_each_preset_path<E, F>(preset: &StudioPreset, mut visit: F) -> Result<(), E>
where
    F: FnMut(PresetPathRef<'_>) -> Result<(), E>,
{
    for pkg in &preset.apps.add_packages {
        visit(PresetPathRef {
            kind: MissingPathKind::AppxPackage,
            expected_directory: false,
            path: &pkg.package_path,
            parent_path: None,
            check_missing: true,
        })?;
        for dep in &pkg.dependency_paths {
            visit(PresetPathRef {
                kind: MissingPathKind::AppxDependency,
                expected_directory: false,
                path: dep,
                parent_path: Some(&pkg.package_path),
                check_missing: true,
            })?;
        }
        if let Some(lic) = pkg
            .license_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            visit(PresetPathRef {
                kind: MissingPathKind::AppxLicense,
                expected_directory: false,
                path: lic,
                parent_path: Some(&pkg.package_path),
                check_missing: true,
            })?;
        }
    }

    for sxs in std::iter::once(preset.features.default_sxs_path.as_deref())
        .chain(
            preset
                .features
                .enable
                .iter()
                .map(|f| f.custom_sxs_path.as_deref()),
        )
        .chain(
            preset
                .features
                .capabilities_add
                .iter()
                .map(|c| c.custom_sxs_path.as_deref()),
        )
    {
        if let Some(trimmed) = sxs.map(str::trim).filter(|s| !s.is_empty()) {
            visit(PresetPathRef {
                kind: MissingPathKind::FeaturesSxs,
                expected_directory: true,
                path: trimmed,
                parent_path: None,
                check_missing: true,
            })?;
        }
    }

    for upd in &preset.updates.items {
        visit(PresetPathRef {
            kind: MissingPathKind::UpdateItem,
            expected_directory: upd.is_directory,
            path: &upd.path,
            parent_path: None,
            check_missing: true,
        })?;
    }

    for drv in &preset.drivers.items {
        let expect_dir = drv
            .is_directory
            .unwrap_or_else(|| !drv.path.trim().to_ascii_lowercase().ends_with(".inf"));
        visit(PresetPathRef {
            kind: MissingPathKind::DriverItem,
            expected_directory: expect_dir,
            path: &drv.path,
            parent_path: None,
            check_missing: true,
        })?;
    }

    for reg in &preset.registry.reg_files {
        visit(PresetPathRef {
            kind: MissingPathKind::RegFile,
            expected_directory: false,
            path: &reg.path,
            parent_path: None,
            check_missing: true,
        })?;
    }

    for file_item in &preset.files.items {
        visit(PresetPathRef {
            kind: MissingPathKind::CustomFile,
            expected_directory: file_item.is_directory,
            path: &file_item.source_path,
            parent_path: None,
            check_missing: true,
        })?;
    }

    for ps_item in &preset.post_setup.items {
        if let Some(src) = ps_item
            .source_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            visit(PresetPathRef {
                kind: MissingPathKind::PostSetupFile,
                expected_directory: false,
                path: src,
                parent_path: None,
                check_missing: matches!(
                    ps_item.kind,
                    PostSetupItemKind::Installer | PostSetupItemKind::Script
                ),
            })?;
        }
    }

    if let Some(xml) = preset
        .output
        .autounattend_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        visit(PresetPathRef {
            kind: MissingPathKind::AutounattendXml,
            expected_directory: false,
            path: xml,
            parent_path: None,
            check_missing: true,
        })?;
    }

    Ok(())
}

pub fn reject_unc_paths_in_preset(preset: &StudioPreset) -> CoreResult<()> {
    for_each_preset_path(preset, |entry| {
        let trimmed = entry.path.trim();
        if !trimmed.is_empty() && is_unc_or_device_path(Path::new(trimmed)) {
            return Err(ApiError::new(
                ErrorCode::UncPathNotAllowed,
                format!("UNC network or device path is not allowed in preset: '{trimmed}'"),
            )
            .with_param("path", trimmed));
        }
        Ok(())
    })
}

pub fn find_missing_preset_paths(preset: &StudioPreset) -> Vec<MissingPresetPath> {
    let mut missing = Vec::new();
    let mut checked_sxs: HashSet<String> = HashSet::new();
    let mut next_id = 0usize;

    let _ = for_each_preset_path(preset, |entry| -> Result<(), std::convert::Infallible> {
        if !entry.check_missing {
            return Ok(());
        }
        if entry.kind == MissingPathKind::FeaturesSxs {
            let key = entry.path.trim().to_lowercase();
            if !checked_sxs.insert(key) {
                return Ok(());
            }
        }
        if !path_exists_matching(entry.path, entry.expected_directory) {
            missing.push(MissingPresetPath {
                id: format!("missing-{next_id}"),
                kind: entry.kind,
                expected_directory: entry.expected_directory,
                path: entry.path.to_string(),
                parent_path: entry.parent_path.map(str::to_string),
            });
            next_id += 1;
        }
        Ok(())
    });

    missing
}

fn validate_output_target(raw: &str) -> CoreResult<String> {
    let norm = raw.trim().to_ascii_lowercase();
    let resolved = if norm.is_empty() {
        default_target()
    } else {
        norm
    };
    if !matches!(resolved.as_str(), "iso" | "image") {
        return Err(ApiError::unknown(format!(
            "Unsupported preset output target '{resolved}'; expected 'iso' or 'image'."
        )));
    }
    Ok(resolved)
}

fn validate_preset_sections(preset: &StudioPreset) -> CoreResult<()> {
    let services_plan = ServicesBuildPlan {
        changes: preset
            .services
            .changes
            .iter()
            .map(|c| ServiceStartChange {
                name: c.name.clone(),
                start_type: c.start_type,
            })
            .collect(),
    };
    validate_services_plan(&services_plan)?;

    for feat in &preset.features.enable {
        validate_feature_name(&feat.name)?;
    }
    for feat_name in &preset.features.disable {
        validate_feature_name(feat_name)?;
    }
    for cap in &preset.features.capabilities_add {
        validate_capability_name(&cap.name)?;
    }
    for cap_name in &preset.features.capabilities_remove {
        validate_capability_name(cap_name)?;
    }

    for pub_name in &preset.drivers.remove_published_names {
        if !is_valid_published_inf_name(pub_name) {
            return Err(ApiError::new(
                ErrorCode::DriverInvalidPublishedName,
                format!(
                    "Invalid OEM driver published name '{pub_name}'. Expected format like oem12.inf."
                ),
            )
            .with_param("name", pub_name));
        }
    }

    for file_item in &preset.files.items {
        let trimmed_src = file_item.source_path.trim();
        if trimmed_src.is_empty() {
            return Err(ApiError::new(
                ErrorCode::FilePathEmpty,
                "Custom file or folder path must not be empty.",
            ));
        }
        let dest_dir = normalize_destination_dir(&file_item.destination_path)?;
        check_protected_relative_path(&file_item.target, &dest_dir)?;
        if let Some(entry_name) = Path::new(trimmed_src).file_name() {
            let name_lossy = entry_name.to_string_lossy().to_string();
            if is_windows_reserved_name(&name_lossy) {
                return Err(ApiError::new(
                    ErrorCode::FileInvalidSegment,
                    format!("Source entry name '{name_lossy}' is a reserved Windows device name."),
                )
                .with_param("segment", name_lossy));
            }
            let full_rel = if dest_dir.as_os_str().is_empty() {
                PathBuf::from(entry_name)
            } else {
                dest_dir.join(entry_name)
            };
            check_protected_relative_path(&file_item.target, &full_rel)?;
        }
    }

    for ps_item in &preset.post_setup.items {
        let item = PostSetupItem::from(ps_item);
        validate_post_setup_item_metadata(&item)?;
    }

    Ok(())
}

pub fn export_preset_to_file(dest_path: &Path, mut preset: StudioPreset) -> CoreResult<String> {
    let dest_str = dest_path.to_string_lossy().to_string();
    if is_unc_or_device_path(dest_path) {
        return Err(ApiError::new(
            ErrorCode::UncPathNotAllowed,
            format!("UNC network or device paths are not allowed for '{dest_str}'."),
        )
        .with_param("path", dest_str));
    }

    preset.schema_version = PRESET_SCHEMA_VERSION.to_string();
    if preset.meta.created_at.trim().is_empty() {
        preset.meta.created_at = Utc::now().to_rfc3339();
    }
    if preset.meta.target_arch.trim().is_empty() {
        preset.meta.target_arch = default_target_arch();
    }
    preset.output.target = validate_output_target(&preset.output.target)?;
    reject_unc_paths_in_preset(&preset)?;

    let json = serde_json::to_string_pretty(&preset).map_err(|e| {
        ApiError::new(
            ErrorCode::PresetSerializeFailed,
            format!("Failed serializing JSON preset: {e}"),
        )
        .with_param("details", e.to_string())
    })?;
    write_file_atomic(dest_path, json.as_bytes()).map_err(|e| {
        ApiError::new(
            ErrorCode::PresetWriteFailed,
            format!("Failed writing preset '{dest_str}': {e}"),
        )
        .with_param("path", &dest_str)
        .with_param("details", e.to_string())
    })?;

    Ok(dest_str)
}

pub fn import_preset_from_file(src_path: &Path) -> CoreResult<PresetImportResult> {
    let src_str = src_path.to_string_lossy().to_string();
    if is_unc_or_device_path(src_path) {
        return Err(ApiError::new(
            ErrorCode::UncPathNotAllowed,
            format!("UNC network or device paths are not allowed for '{src_str}'."),
        )
        .with_param("path", src_str));
    }
    let bytes = read_file_bounded(src_path, 16 * 1024 * 1024, true).map_err(|e| {
        if e.code == ErrorCode::Unknown {
            ApiError::new(ErrorCode::PresetReadFailed, e.raw.clone())
                .with_param("path", &src_str)
                .with_param("details", e.raw)
        } else {
            e
        }
    })?;
    let raw = String::from_utf8(bytes).map_err(|e| {
        ApiError::new(
            ErrorCode::PresetInvalidJson,
            format!("Preset '{src_str}' is not valid UTF-8: {e}"),
        )
        .with_param("path", &src_str)
        .with_param("details", e.to_string())
    })?;
    let clean = raw.trim_start_matches('\u{feff}').trim();

    let mut preset: StudioPreset = serde_json::from_str(clean).map_err(|e| {
        ApiError::new(
            ErrorCode::PresetInvalidJson,
            format!("Invalid preset JSON '{src_str}': {e}"),
        )
        .with_param("path", &src_str)
        .with_param("details", e.to_string())
    })?;

    if preset.schema_version.trim() != PRESET_SCHEMA_VERSION {
        let ver = preset.schema_version.clone();
        return Err(ApiError::new(
            ErrorCode::PresetUnsupportedSchema,
            format!(
                "Unsupported preset schemaVersion '{ver}'; expected '{PRESET_SCHEMA_VERSION}'."
            ),
        )
        .with_param("actual", ver)
        .with_param("expected", PRESET_SCHEMA_VERSION));
    }

    preset.output.target = validate_output_target(&preset.output.target)?;
    reject_unc_paths_in_preset(&preset)?;
    validate_preset_sections(&preset)?;

    let missing_paths = find_missing_preset_paths(&preset);
    Ok(PresetImportResult {
        preset,
        missing_paths,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_dir(prefix: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("{prefix}_{}_{nanos}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn roundtrips_full_preset_v1_with_files_and_metadata() {
        let base = make_temp_dir("isocraft_preset_rt");
        let preset_file = base.join("nested").join("my-preset.json");

        let sxs_dir = base.join("sxs");
        let drv_dir = base.join("drv");
        fs::create_dir_all(&sxs_dir).unwrap();
        fs::create_dir_all(&drv_dir).unwrap();

        let appx_file = base.join("app.msix");
        let dep_file = base.join("vclibs.appx");
        let lic_file = base.join("license.xml");
        let upd_file = base.join("cu.msu");
        let reg_file = base.join("tweaks.reg");
        let custom_file = base.join("SetupComplete.cmd");
        let unattend_file = base.join("autounattend.xml");

        for f in [
            &appx_file,
            &dep_file,
            &lic_file,
            &upd_file,
            &reg_file,
            &custom_file,
            &unattend_file,
        ] {
            fs::write(f, b"stub").unwrap();
        }

        let preset = StudioPreset {
            schema_version: String::new(),
            meta: PresetMeta {
                name: "Gaming Minimal".to_string(),
                description: "Clean Win11 Pro x64".to_string(),
                created_at: String::new(),
                target_arch: String::new(),
                target_edition_hint: Some("Windows 11 Pro".to_string()),
            },
            apps: PresetApps {
                remove_packages: vec![PresetRemoveAppx::Detailed {
                    package_family_name: "Microsoft.BingNews_8wekyb3d8bbwe".to_string(),
                    display_name_hint: Some("Bing News".to_string()),
                }],
                add_packages: vec![PresetAddAppx {
                    package_path: appx_file.to_string_lossy().to_string(),
                    dependency_paths: vec![dep_file.to_string_lossy().to_string()],
                    license_path: Some(lic_file.to_string_lossy().to_string()),
                    skip_license: false,
                    region_all: true,
                    stub_option: StubOption::UsePreference,
                }],
            },
            features: PresetFeatures {
                enable: vec![PresetFeatureEnable {
                    name: "NetFx3".to_string(),
                    enable_all: true,
                    limit_access: true,
                    custom_sxs_path: Some(sxs_dir.to_string_lossy().to_string()),
                }],
                disable: vec!["WorkFolders-Client".to_string()],
                capabilities_add: vec![PresetCapabilityAdd {
                    name: "OpenSSH.Client~~~~0.0.1.0".to_string(),
                    limit_access: true,
                    custom_sxs_path: None,
                }],
                capabilities_remove: vec!["Hello.Face.20134~~~~0.0.1.0".to_string()],
                default_sxs_path: Some(sxs_dir.to_string_lossy().to_string()),
            },
            services: PresetServices {
                changes: vec![PresetServiceChange {
                    name: "DiagTrack".to_string(),
                    start_type: ServiceStartType::Disabled,
                }],
            },
            updates: PresetUpdates {
                items: vec![PresetUpdateItem {
                    path: upd_file.to_string_lossy().to_string(),
                    is_directory: false,
                }],
                run_component_cleanup: true,
                cleanup_reset_base: false,
            },
            drivers: PresetDrivers {
                items: vec![PresetDriverItem {
                    path: drv_dir.to_string_lossy().to_string(),
                    is_directory: Some(true),
                    recurse: true,
                    force_unsigned: false,
                    inject_to_install_wim: true,
                    inject_to_boot_wim: true,
                }],
                remove_published_names: vec!["oem5.inf".to_string()],
            },
            registry: PresetRegistry {
                reg_files: vec![PresetRegFile {
                    path: reg_file.to_string_lossy().to_string(),
                    enabled: true,
                }],
            },
            files: PresetFiles {
                items: vec![PresetFileItem {
                    source_path: custom_file.to_string_lossy().to_string(),
                    is_directory: false,
                    target: FileTarget::InstallWim,
                    destination_path: r"Windows\Setup\Scripts".to_string(),
                    conflict_policy: ConflictPolicy::Overwrite,
                }],
            },
            post_setup: PresetPostSetup {
                items: vec![PresetPostSetupItem {
                    id: "winget-1".to_string(),
                    kind: PostSetupItemKind::Winget,
                    phase: PostSetupPhase::FirstLogon,
                    enabled: true,
                    source_path: None,
                    args: String::new(),
                    winget_id: Some("7zip.7zip".to_string()),
                    display_name: Some("7-Zip".to_string()),
                    winget_source: WingetSource::Winget,
                    winget_scope: WingetScope::Default,
                }],
                ..Default::default()
            },
            output: PresetOutput {
                target: "iso".to_string(),
                install_format: InstallOutputFormat::Esd,
                autounattend_path: Some(unattend_file.to_string_lossy().to_string()),
                add_generic_ei_cfg: true,
                uefi_no_prompt: true,
                volume_label: "WIN11_PRO_X64".to_string(),
            },
        };

        export_preset_to_file(&preset_file, preset).unwrap();
        let imported = import_preset_from_file(&preset_file).unwrap();

        assert_eq!(imported.preset.schema_version, "1.0");
        assert!(!imported.preset.meta.created_at.is_empty());
        assert_eq!(imported.preset.meta.target_arch, "x64");
        assert_eq!(imported.preset.apps.remove_packages.len(), 1);
        assert_eq!(
            imported.preset.apps.remove_packages[0].package_family_name(),
            "Microsoft.BingNews_8wekyb3d8bbwe"
        );
        assert_eq!(
            imported.preset.output.install_format,
            InstallOutputFormat::Esd
        );
        assert_eq!(imported.preset.files.items.len(), 1);
        assert_eq!(imported.preset.post_setup.items.len(), 1);
        assert_eq!(
            imported.preset.post_setup.items[0].winget_id.as_deref(),
            Some("7zip.7zip")
        );
        assert_eq!(
            imported.preset.drivers.remove_published_names,
            vec!["oem5.inf".to_string()]
        );
        assert_eq!(imported.preset.services.changes.len(), 1);
        assert_eq!(imported.preset.services.changes[0].name, "DiagTrack");
        assert!(imported.missing_paths.is_empty());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn imports_legacy_string_remove_packages_and_minimal_driver_items() {
        let base = make_temp_dir("isocraft_preset_compat");
        let preset_file = base.join("compat.json");

        // UTF-8 BOM + string-form removePackages + minimal driver item without isDirectory + omitted files
        let raw_json = "\u{feff}{\
          \"schemaVersion\": \"1.0\",\
          \"meta\": { \"name\": \"Legacy Spec\" },\
          \"apps\": {\
            \"removePackages\": [\
              \"Microsoft.XboxGamingOverlay_8wekyb3d8bbwe\",\
              { \"packageFamilyName\": \"Microsoft.Todos_8wekyb3d8bbwe\", \"displayNameHint\": \"To Do\" }\
            ]\
          },\
          \"drivers\": {\
            \"items\": [\
              { \"path\": \"C:\\\\missing_driver\\\\nvme.inf\", \"recurse\": false, \"forceUnsigned\": true, \"injectToInstallWim\": true, \"injectToBootWim\": true }\
            ]\
          },\
          \"output\": {\
            \"target\": \"image\",\
            \"installFormat\": \"esd\",\
            \"splitSizeMb\": 3500\
          }\
        }";
        fs::write(&preset_file, raw_json).unwrap();

        let imported = import_preset_from_file(&preset_file).unwrap();
        assert_eq!(imported.preset.apps.remove_packages.len(), 2);
        assert_eq!(
            imported.preset.apps.remove_packages[0].package_family_name(),
            "Microsoft.XboxGamingOverlay_8wekyb3d8bbwe"
        );
        assert_eq!(
            imported.preset.apps.remove_packages[1].package_family_name(),
            "Microsoft.Todos_8wekyb3d8bbwe"
        );
        // Unknown legacy splitSizeMb field is safely ignored; installFormat is parsed.
        assert_eq!(
            imported.preset.output.install_format,
            InstallOutputFormat::Esd
        );
        assert!(imported.preset.files.items.is_empty());

        // Single .inf omitted is_directory -> inferred as expected_directory = false
        assert_eq!(imported.missing_paths.len(), 1);
        assert_eq!(imported.missing_paths[0].kind, MissingPathKind::DriverItem);
        assert!(!imported.missing_paths[0].expected_directory);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn rejects_removed_swm_install_format_in_preset() {
        let base = make_temp_dir("isocraft_preset_swm_reject");
        let preset_file = base.join("swm.json");
        fs::write(
            &preset_file,
            r#"{ "schemaVersion": "1.0", "output": { "target": "image", "installFormat": "swm" } }"#,
        )
        .unwrap();

        let err = import_preset_from_file(&preset_file).unwrap_err();
        assert_eq!(err.code, ErrorCode::PresetInvalidJson);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn rejects_unsupported_schema_version() {
        let base = make_temp_dir("isocraft_preset_ver");
        let preset_file = base.join("v2.json");
        fs::write(&preset_file, r#"{ "schemaVersion": "2.0" }"#).unwrap();

        let err = import_preset_from_file(&preset_file).unwrap_err();
        assert_eq!(err.code, ErrorCode::PresetUnsupportedSchema);
        assert!(err.raw.contains("2.0"));
        assert_eq!(
            err.params.get("actual"),
            Some(&crate::error::ErrorParam::Text("2.0".to_string()))
        );
        assert_eq!(
            err.params.get("expected"),
            Some(&crate::error::ErrorParam::Text(
                PRESET_SCHEMA_VERSION.to_string()
            ))
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn legacy_schema_v1_full_json_parity_across_all_sections() {
        let base = make_temp_dir("isocraft_preset_legacy_parity");
        let preset_file = base.join("legacy_full.json");

        // Legacy schema v1.0 fixture omitting newer defaults like `limitAccess` & `meta.targetArch`
        let raw_json = r#"{
          "schemaVersion": "1.0",
          "meta": { "name": "Legacy Full", "description": "All sections" },
          "apps": {
            "removePackages": ["Microsoft.BingWeather_8wekyb3d8bbwe"],
            "addPackages": [
              { "packagePath": "C:\\missing\\app.msix" }
            ]
          },
          "features": {
            "enable": [{ "name": "NetFx3" }],
            "disable": ["WorkFolders-Client"],
            "capabilitiesAdd": [{ "name": "OpenSSH.Client~~~~0.0.1.0" }],
            "capabilitiesRemove": ["Browser.InternetExplorer~~~~0.0.11.0"]
          },
          "services": {
            "changes": [{ "name": "DiagTrack", "startType": "disabled" }]
          },
          "updates": {
            "items": [{ "path": "C:\\missing\\kb.msu", "isDirectory": false }],
            "runComponentCleanup": true,
            "cleanupResetBase": false
          },
          "drivers": {
            "items": [{ "path": "C:\\missing\\drv" }],
            "removePublishedNames": ["oem1.inf"]
          },
          "registry": {
            "regFiles": [{ "path": "C:\\missing\\tweak.reg" }]
          },
          "files": {
            "items": [{
              "sourcePath": "C:\\missing\\tool.exe",
              "isDirectory": false,
              "target": "isoRoot",
              "destinationPath": "Tools"
            }]
          },
          "postSetup": {
            "items": [{
              "kind": "winget",
              "phase": "firstLogon",
              "wingetId": "7zip.7zip"
            }],
            "firstLogonMode": "runOnce"
          },
          "output": {
            "target": "iso",
            "installFormat": "wim",
            "addGenericEiCfg": true,
            "uefiNoPrompt": false,
            "volumeLabel": "WIN11_PARITY"
          }
        }"#;
        fs::write(&preset_file, raw_json).unwrap();

        let imported = import_preset_from_file(&preset_file).unwrap();
        assert_eq!(imported.preset.meta.target_arch, "x64");
        assert!(imported.preset.features.enable[0].enable_all);
        assert!(imported.preset.features.enable[0].limit_access);
        assert!(imported.preset.features.capabilities_add[0].limit_access);
        assert!(imported.preset.registry.reg_files[0].enabled);
        assert!(imported.preset.post_setup.cleanup_temp_files);
        assert!(imported.preset.post_setup.wait_for_network);
        assert_eq!(imported.preset.files.items[0].target, FileTarget::IsoRoot);

        // Re-serialize and confirm camelCase wire parity
        let re_exported = base.join("reexported.json");
        export_preset_to_file(&re_exported, imported.preset).unwrap();
        let val: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&re_exported).unwrap()).unwrap();
        assert_eq!(val["schemaVersion"], "1.0");
        assert_eq!(val["features"]["enable"][0]["limitAccess"], true);
        assert_eq!(val["updates"]["runComponentCleanup"], true);
        assert_eq!(val["files"]["items"][0]["target"], "isoRoot");
        assert_eq!(val["postSetup"]["items"][0]["wingetId"], "7zip.7zip");
        assert_eq!(val["output"]["volumeLabel"], "WIN11_PARITY");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn detects_all_missing_local_paths_accurately() {
        let base = make_temp_dir("isocraft_preset_missing");
        let existing_sxs = base.join("existing_sxs");
        fs::create_dir_all(&existing_sxs).unwrap();
        let existing_reg = base.join("ok.reg");
        fs::write(&existing_reg, b"Windows Registry Editor Version 5.00\r\n").unwrap();

        let missing_sxs = base.join("missing_sxs").to_string_lossy().to_string();
        let preset = StudioPreset {
            schema_version: "1.0".to_string(),
            apps: PresetApps {
                add_packages: vec![PresetAddAppx {
                    package_path: base.join("missing.msix").to_string_lossy().to_string(),
                    dependency_paths: vec![
                        base.join("missing_dep.appx").to_string_lossy().to_string(),
                    ],
                    license_path: Some(base.join("missing_lic.xml").to_string_lossy().to_string()),
                    ..Default::default()
                }],
                ..Default::default()
            },
            features: PresetFeatures {
                default_sxs_path: Some(missing_sxs.clone()),
                enable: vec![
                    PresetFeatureEnable {
                        name: "NetFx3".to_string(),
                        enable_all: true,
                        limit_access: true,
                        custom_sxs_path: Some(missing_sxs), // duplicate should be reported once
                    },
                    PresetFeatureEnable {
                        name: "TelnetClient".to_string(),
                        enable_all: true,
                        limit_access: true,
                        custom_sxs_path: Some(existing_sxs.to_string_lossy().to_string()),
                    },
                ],
                ..Default::default()
            },
            updates: PresetUpdates {
                items: vec![PresetUpdateItem {
                    path: base.join("missing_upd_dir").to_string_lossy().to_string(),
                    is_directory: true,
                }],
                ..Default::default()
            },
            drivers: PresetDrivers {
                items: vec![PresetDriverItem {
                    path: base.join("missing_drv_dir").to_string_lossy().to_string(),
                    is_directory: Some(true),
                    ..Default::default()
                }],
                ..Default::default()
            },
            registry: PresetRegistry {
                reg_files: vec![
                    PresetRegFile {
                        path: existing_reg.to_string_lossy().to_string(),
                        enabled: true,
                    },
                    PresetRegFile {
                        path: base.join("missing.reg").to_string_lossy().to_string(),
                        enabled: true,
                    },
                ],
            },
            files: PresetFiles {
                items: vec![PresetFileItem {
                    source_path: base
                        .join("missing_script.cmd")
                        .to_string_lossy()
                        .to_string(),
                    is_directory: false,
                    target: FileTarget::InstallWim,
                    destination_path: r"Windows\Setup\Scripts".to_string(),
                    conflict_policy: ConflictPolicy::Overwrite,
                }],
            },
            post_setup: PresetPostSetup {
                items: vec![PresetPostSetupItem {
                    id: "ps-1".to_string(),
                    kind: PostSetupItemKind::Installer,
                    phase: PostSetupPhase::BeforeLogon,
                    enabled: true,
                    source_path: Some(base.join("missing_setup.exe").to_string_lossy().to_string()),
                    args: "/S".to_string(),
                    winget_id: None,
                    display_name: None,
                    winget_source: WingetSource::Winget,
                    winget_scope: WingetScope::Default,
                }],
                ..Default::default()
            },
            output: PresetOutput {
                autounattend_path: Some(
                    base.join("missing_unattend.xml")
                        .to_string_lossy()
                        .to_string(),
                ),
                ..Default::default()
            },
            ..Default::default()
        };

        let missing = find_missing_preset_paths(&preset);
        assert_eq!(missing.len(), 10);
        assert_eq!(missing[0].kind, MissingPathKind::AppxPackage);
        assert_eq!(missing[1].kind, MissingPathKind::AppxDependency);
        assert_eq!(missing[2].kind, MissingPathKind::AppxLicense);
        assert_eq!(missing[3].kind, MissingPathKind::FeaturesSxs);
        assert!(missing[3].expected_directory);
        assert_eq!(missing[4].kind, MissingPathKind::UpdateItem);
        assert!(missing[4].expected_directory);
        assert_eq!(missing[5].kind, MissingPathKind::DriverItem);
        assert!(missing[5].expected_directory);
        assert_eq!(missing[6].kind, MissingPathKind::RegFile);
        assert_eq!(missing[7].kind, MissingPathKind::CustomFile);
        assert_eq!(missing[8].kind, MissingPathKind::PostSetupFile);
        assert_eq!(missing[9].kind, MissingPathKind::AutounattendXml);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn rejects_unc_paths_in_imported_preset() {
        let base = make_temp_dir("isocraft_preset_unc");
        let preset_file = base.join("unc.json");
        let raw_json = r#"{
          "schemaVersion": "1.0",
          "registry": {
            "regFiles": [
              { "path": "\\\\attacker.example\\share\\evil.reg", "enabled": true }
            ]
          }
        }"#;
        fs::write(&preset_file, raw_json).unwrap();

        let err = import_preset_from_file(&preset_file).unwrap_err();
        assert_eq!(err.code, ErrorCode::UncPathNotAllowed);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn rejects_locked_critical_service_disable_in_imported_preset() {
        let base = make_temp_dir("isocraft_preset_svc_lock");
        let preset_file = base.join("locked_svc.json");
        let raw_json = r#"{
          "schemaVersion": "1.0",
          "services": {
            "changes": [
              { "name": "RpcSs", "startType": "disabled" }
            ]
          }
        }"#;
        fs::write(&preset_file, raw_json).unwrap();

        let err = import_preset_from_file(&preset_file).unwrap_err();
        assert_eq!(err.code, ErrorCode::ServiceCriticalLocked);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn validates_preset_sections_and_unc_on_import_and_export() {
        let base = make_temp_dir("isocraft_preset_validation");

        // UNС source/dest path rejected on import and export
        assert!(import_preset_from_file(Path::new(r"\\server\share\p.json")).is_err());
        assert!(
            export_preset_to_file(Path::new(r"\\server\share\p.json"), StudioPreset::default())
                .is_err()
        );

        // Invalid output.target rejected
        let bad_target = base.join("bad_target.json");
        fs::write(
            &bad_target,
            r#"{ "schemaVersion": "1.0", "output": { "target": "vhd" } }"#,
        )
        .unwrap();
        assert!(import_preset_from_file(&bad_target).is_err());

        // Invalid files destination path (traversal / protected) rejected even when source missing
        let bad_files = base.join("bad_files.json");
        fs::write(
            &bad_files,
            r#"{ "schemaVersion": "1.0", "files": { "items": [{ "sourcePath": "D:\\Missing\\evil.cmd", "isDirectory": false, "target": "installWim", "destinationPath": "..\\Windows" }] } }"#,
        )
        .unwrap();
        assert!(import_preset_from_file(&bad_files).is_err());

        let protected_files = base.join("prot_files.json");
        fs::write(
            &protected_files,
            r#"{ "schemaVersion": "1.0", "files": { "items": [{ "sourcePath": "D:\\Missing\\NTUSER.DAT", "isDirectory": false, "target": "installWim", "destinationPath": "Users\\Default" }] } }"#,
        )
        .unwrap();
        assert!(import_preset_from_file(&protected_files).is_err());

        // Valid missing custom file path is accepted on import and reported in missing_paths
        let missing_ok = base.join("missing_ok.json");
        fs::write(
            &missing_ok,
            r#"{ "schemaVersion": "1.0", "files": { "items": [{ "sourcePath": "D:\\Missing\\tool.exe", "isDirectory": false, "target": "installWim", "destinationPath": "Tools" }] } }"#,
        )
        .unwrap();
        let res = import_preset_from_file(&missing_ok).unwrap();
        assert_eq!(res.missing_paths.len(), 1);
        assert_eq!(res.missing_paths[0].kind, MissingPathKind::CustomFile);

        // Invalid postSetup (winget in beforeLogon) rejected
        let bad_post = base.join("bad_post.json");
        fs::write(
            &bad_post,
            r#"{ "schemaVersion": "1.0", "postSetup": { "items": [{ "kind": "winget", "phase": "beforeLogon", "wingetId": "7zip.7zip" }] } }"#,
        )
        .unwrap();
        assert!(import_preset_from_file(&bad_post).is_err());

        // Invalid driver removePublishedNames rejected
        let bad_drv = base.join("bad_drv.json");
        fs::write(
            &bad_drv,
            r#"{ "schemaVersion": "1.0", "drivers": { "removePublishedNames": ["bad_name.inf"] } }"#,
        )
        .unwrap();
        assert!(import_preset_from_file(&bad_drv).is_err());

        // Invalid feature name rejected
        let bad_feat = base.join("bad_feat.json");
        fs::write(
            &bad_feat,
            r#"{ "schemaVersion": "1.0", "features": { "disable": ["-BadFlag"] } }"#,
        )
        .unwrap();
        assert!(import_preset_from_file(&bad_feat).is_err());

        // Symlink in path_exists_matching is treated as non-existent/missing
        #[cfg(windows)]
        {
            let real_reg = base.join("real.reg");
            let link_reg = base.join("link.reg");
            fs::write(&real_reg, b"Windows Registry Editor Version 5.00\r\n").unwrap();
            if std::os::windows::fs::symlink_file(&real_reg, &link_reg).is_ok() {
                assert!(!path_exists_matching(&link_reg.to_string_lossy(), false));
            }
        }

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn defaults_elevate_first_logon_for_legacy_presets_and_preserves_explicit_false() {
        let base = make_temp_dir("isocraft_preset_elevate");
        let legacy_file = base.join("legacy.json");
        fs::write(
            &legacy_file,
            r#"{
              "schemaVersion": "1.0",
              "postSetup": {
                "items": [{ "kind": "winget", "phase": "firstLogon", "wingetId": "7zip.7zip" }],
                "firstLogonMode": "runOnce",
                "cleanupTempFiles": true,
                "waitForNetwork": false
              }
            }"#,
        )
        .unwrap();
        let legacy_res = import_preset_from_file(&legacy_file).unwrap();
        assert!(legacy_res.preset.post_setup.elevate_first_logon);
        assert!(!legacy_res.preset.post_setup.wait_for_network);

        let explicit_false_file = base.join("false.json");
        fs::write(
            &explicit_false_file,
            r#"{
              "schemaVersion": "1.0",
              "postSetup": {
                "items": [],
                "firstLogonMode": "runOnce",
                "elevateFirstLogon": false
              }
            }"#,
        )
        .unwrap();
        let false_res = import_preset_from_file(&explicit_false_file).unwrap();
        assert!(!false_res.preset.post_setup.elevate_first_logon);

        let _ = fs::remove_dir_all(&base);
    }
}
