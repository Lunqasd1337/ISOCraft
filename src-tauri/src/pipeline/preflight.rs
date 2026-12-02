use crate::state::BuildConfig;
use isocraft_core::apps::validate_appx_request_paths;
use isocraft_core::drivers::{is_valid_published_inf_name, scan_driver_path};
use isocraft_core::error::{ApiError, CoreResult, ErrorCode};
use isocraft_core::features::{validate_capability_name, validate_feature_name};
use isocraft_core::files::{FileTarget, validate_file_injection_item};
use isocraft_core::fs_utils::{
    is_path_overlapping_dir, is_symlink_or_reparse, is_unc_or_device_path,
};
use isocraft_core::image::SourceKind;
use isocraft_core::iso::validate_autounattend;
use isocraft_core::post_setup::{FirstLogonMode, validate_post_setup_plan};
use isocraft_core::reg_parser::preview_reg_file;
use isocraft_core::services::validate_services_plan;
use isocraft_core::updates::inspect_update_path;
use isocraft_core::workspace_state::read_workspace_state_status;
use std::path::{Path, PathBuf};

fn normalize_path_for_compare(p: &Path) -> String {
    if let Ok(canon) = std::fs::canonicalize(p) {
        return canon.to_string_lossy().to_ascii_lowercase();
    }
    if let (Some(parent), Some(name)) = (p.parent(), p.file_name())
        && !parent.as_os_str().is_empty()
        && let Ok(canon_parent) = std::fs::canonicalize(parent)
    {
        return canon_parent
            .join(name)
            .to_string_lossy()
            .to_ascii_lowercase();
    }
    p.to_string_lossy()
        .trim()
        .replace('/', "\\")
        .to_ascii_lowercase()
}

fn paths_overlap_source(source: &Path, output: &Path) -> bool {
    let src_norm = normalize_path_for_compare(source);
    let out_norm = normalize_path_for_compare(output);
    src_norm == out_norm
}

fn reject_unc_or_session_path(path: &Path, session_dir: &Path, label: &str) -> CoreResult<()> {
    let path_str = path.to_string_lossy().to_string();
    if is_unc_or_device_path(path) {
        return Err(ApiError::new(
            ErrorCode::UncPathNotAllowedFor,
            format!(
                "Network/UNC or Windows device paths are not allowed for {label}: '{path_str}'"
            ),
        )
        .with_param("label", label)
        .with_param("path", path_str));
    }
    if is_path_overlapping_dir(path, session_dir) {
        return Err(ApiError::new(
            ErrorCode::InputInsideSessionCurrent,
            format!(
                "{label} cannot reside inside temporary workspace session_current: '{path_str}'"
            ),
        )
        .with_param("label", label)
        .with_param("path", path_str));
    }
    Ok(())
}

fn validate_sxs_dir(path_raw: &str, session_dir: &Path, label: &str) -> CoreResult<()> {
    let trimmed = path_raw.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    let path = Path::new(trimmed);
    let path_str = path.to_string_lossy().to_string();
    reject_unc_or_session_path(path, session_dir, label)?;
    let meta = std::fs::symlink_metadata(path).map_err(|_| {
        ApiError::new(
            ErrorCode::DirNotFound,
            format!("{label} directory does not exist: '{path_str}'"),
        )
        .with_param("label", label)
        .with_param("path", &path_str)
    })?;
    if is_symlink_or_reparse(&meta) || !meta.is_dir() {
        return Err(ApiError::new(
            ErrorCode::RegularDirRequired,
            format!("{label} must be a regular non-symlink directory: '{path_str}'"),
        )
        .with_param("label", label)
        .with_param("path", path_str));
    }
    Ok(())
}

pub(crate) fn preflight_validate_build_config(
    config: &BuildConfig,
    workspace_dir: &Path,
) -> CoreResult<()> {
    let (ws_state, ws_corrupted) = read_workspace_state_status(workspace_dir);
    if ws_corrupted || !ws_state.active_mounts.is_empty() || !ws_state.loaded_hives.is_empty() {
        return Err(ApiError::new(
            ErrorCode::BuildDirtyWorkspace,
            "Workspace has active WIM mounts or loaded registry hives. Run workspace recovery before starting a build.",
        ));
    }

    if config.selected_index == 0 {
        return Err(ApiError::new(
            ErrorCode::InvalidEditionIndex,
            "Selected edition index must be 1 or greater.",
        ));
    }

    let session_dir = workspace_dir.join("session_current");

    let source_trimmed = config.source_path.trim();
    if source_trimmed.is_empty() {
        return Err(ApiError::new(
            ErrorCode::SourcePathEmpty,
            "Source image path must not be empty.",
        ));
    }
    let source_path = PathBuf::from(source_trimmed);
    reject_unc_or_session_path(&source_path, &session_dir, "Source image path")?;
    let source_str = source_path.to_string_lossy().to_string();
    let src_meta = std::fs::symlink_metadata(&source_path).map_err(|_| {
        ApiError::new(
            ErrorCode::ImageFileNotFound,
            format!("Source image does not exist: '{source_str}'"),
        )
        .with_param("path", &source_str)
    })?;
    if is_symlink_or_reparse(&src_meta) || !src_meta.is_file() {
        return Err(ApiError::new(
            ErrorCode::SourceSymlinkUnsupported,
            format!("Source image must be a regular non-symlink file: '{source_str}'"),
        )
        .with_param("path", source_str));
    }

    let output_trimmed = config.output_path.trim();
    if output_trimmed.is_empty() {
        return Err(ApiError::new(
            ErrorCode::OutputPathEmpty,
            "Output path must not be empty.",
        ));
    }
    let output_path = PathBuf::from(output_trimmed);
    let output_str = output_path.to_string_lossy().to_string();
    if is_unc_or_device_path(&output_path) {
        return Err(ApiError::new(
            ErrorCode::UncPathNotAllowedFor,
            format!(
                "Network/UNC or Windows device paths are not allowed for Output path: '{output_str}'"
            ),
        )
        .with_param("label", "Output path")
        .with_param("path", output_str));
    }
    if let Ok(out_meta) = std::fs::symlink_metadata(&output_path) {
        if is_symlink_or_reparse(&out_meta) {
            return Err(ApiError::new(
                ErrorCode::SymlinkOverwriteBlocked,
                format!("Refusing to overwrite symlink or reparse point at '{output_str}'"),
            )
            .with_param("path", output_str));
        }
        if out_meta.is_dir() {
            return Err(ApiError::new(
                ErrorCode::OutputIsDirectory,
                format!("Output path '{output_str}' points to an existing directory."),
            )
            .with_param("path", output_str));
        }
    }

    if is_path_overlapping_dir(&output_path, &session_dir) {
        return Err(ApiError::new(
            ErrorCode::OutputInsideSessionCurrent,
            "Output path cannot be placed inside temporary workspace session_current directory.",
        ));
    }

    if paths_overlap_source(&source_path, &output_path) {
        return Err(ApiError::new(
            ErrorCode::OutputOverwritesSource,
            "Output path must not overwrite the source image file.",
        ));
    }

    if config.target == "iso" && config.source_kind != SourceKind::Iso {
        return Err(ApiError::new(
            ErrorCode::IsoRequiresIsoSource,
            "ISO output requires an .iso source image with bootloaders.",
        ));
    }

    if config.target == "iso"
        && let Some(xml_path) = config
            .autounattend_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        reject_unc_or_session_path(Path::new(xml_path), &session_dir, "autounattend.xml path")?;
        let res = validate_autounattend(Path::new(xml_path));
        if !res.valid {
            let inner = res
                .error
                .unwrap_or_else(|| ApiError::unknown("unknown XML error"));
            return Err(ApiError::new(
                ErrorCode::InvalidAutounattend,
                format!("Invalid autounattend.xml: {}", inner.raw),
            )
            .with_nested("details", inner));
        }
    }

    if let Some(ref sxs) = config.features.default_sxs_path {
        validate_sxs_dir(sxs, &session_dir, "Default SxS source")?;
    }
    for feat in &config.features.enable {
        validate_feature_name(&feat.name)?;
        if let Some(ref sxs) = feat.custom_sxs_path {
            validate_sxs_dir(sxs, &session_dir, "Feature custom SxS source")?;
        }
    }
    for feat_name in &config.features.disable {
        validate_feature_name(feat_name)?;
    }
    for cap in &config.features.capabilities_add {
        validate_capability_name(&cap.name)?;
        if let Some(ref sxs) = cap.custom_sxs_path {
            validate_sxs_dir(sxs, &session_dir, "Capability custom SxS source")?;
        }
    }
    for cap_name in &config.features.capabilities_remove {
        validate_capability_name(cap_name)?;
    }

    for pkg in &config.apps.add_packages {
        reject_unc_or_session_path(
            Path::new(pkg.package_path.trim()),
            &session_dir,
            "Appx package path",
        )?;
        for dep in &pkg.dependency_paths {
            let dep_trimmed = dep.trim();
            if dep_trimmed.is_empty() {
                continue;
            }
            reject_unc_or_session_path(
                Path::new(dep_trimmed),
                &session_dir,
                "Appx dependency path",
            )?;
        }
        if let Some(lic) = pkg
            .license_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            reject_unc_or_session_path(Path::new(lic), &session_dir, "Appx license path")?;
        }
        validate_appx_request_paths(pkg)?;
    }

    for upd in &config.updates.items {
        let p = Path::new(upd.path.trim());
        reject_unc_or_session_path(p, &session_dir, "Update package path")?;
        let info = inspect_update_path(p)?;
        if info.is_directory != upd.is_directory {
            return Err(ApiError::unknown(format!(
                "Update path '{}' type mismatch: expected {}, found {}.",
                p.display(),
                if upd.is_directory {
                    "directory"
                } else {
                    "file"
                },
                if info.is_directory {
                    "directory"
                } else {
                    "file"
                }
            )));
        }
    }

    for drv in &config.drivers.items {
        let p = Path::new(drv.path.trim());
        reject_unc_or_session_path(p, &session_dir, "Driver path")?;
        let scan = scan_driver_path(p)?;
        if scan.is_directory != drv.is_directory {
            return Err(ApiError::unknown(format!(
                "Driver path '{}' type mismatch: expected {}, found {}.",
                p.display(),
                if drv.is_directory {
                    "directory"
                } else {
                    "file"
                },
                if scan.is_directory {
                    "directory"
                } else {
                    "file"
                }
            )));
        }
    }

    for pub_name in &config.drivers.remove_published_names {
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

    for reg in config.registry.reg_files.iter().filter(|r| r.enabled) {
        let p = Path::new(reg.path.trim());
        let p_str = p.to_string_lossy().to_string();
        reject_unc_or_session_path(p, &session_dir, "Registry file path")?;
        let preview = preview_reg_file(p)?;
        if !preview.valid {
            let joined = preview
                .errors
                .iter()
                .map(|e| e.raw.as_str())
                .collect::<Vec<_>>()
                .join("; ");
            return Err(ApiError::new(
                ErrorCode::RegSyntaxErrors,
                format!("Syntax error(s) in '{p_str}': {joined}"),
            )
            .with_param("path", p_str)
            .with_nested_list("errors", preview.errors));
        }
    }

    validate_services_plan(&config.services)?;

    for item in &config.files.items {
        if item.target == FileTarget::IsoRoot && config.target != "iso" {
            continue;
        }
        reject_unc_or_session_path(
            Path::new(item.source_path.trim()),
            &session_dir,
            "Custom file source path",
        )?;
        validate_file_injection_item(item)?;
    }

    validate_post_setup_plan(&config.post_setup, Some(&session_dir))?;
    if config.post_setup.has_enabled_first_logon()
        && config.post_setup.first_logon_mode == FirstLogonMode::Autounattend
        && config.target != "iso"
    {
        return Err(ApiError::new(
            ErrorCode::PostSetupAutounattendRequiresIso,
            "Post-Setup FirstLogonCommands (autounattend.xml) requires ISO output target.",
        ));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{AppsBuildPlan, FeaturesBuildPlan};
    use isocraft_core::drivers::DriversBuildPlan;
    use isocraft_core::files::FilesBuildPlan;
    use isocraft_core::post_setup::{
        PostSetupBuildPlan, PostSetupItem, PostSetupItemKind, PostSetupPhase, WingetScope,
        WingetSource,
    };
    use isocraft_core::registry::{RegQueueEntry, RegistryBuildPlan};
    use isocraft_core::services::{ServiceStartChange, ServiceStartType, ServicesBuildPlan};
    use isocraft_core::updates::UpdatesBuildPlan;
    use isocraft_core::wim::InstallOutputFormat;

    fn sample_config(src: &Path, out: &Path) -> BuildConfig {
        BuildConfig {
            source_path: src.to_string_lossy().to_string(),
            source_kind: SourceKind::Iso,
            selected_index: 1,
            target: "iso".to_string(),
            install_format: InstallOutputFormat::Wim,
            output_path: out.to_string_lossy().to_string(),
            autounattend_path: None,
            add_generic_ei_cfg: false,
            uefi_no_prompt: true,
            volume_label: "WIN11".to_string(),
            apps: AppsBuildPlan::default(),
            features: FeaturesBuildPlan::default(),
            services: ServicesBuildPlan::default(),
            updates: UpdatesBuildPlan::default(),
            drivers: DriversBuildPlan::default(),
            registry: RegistryBuildPlan::default(),
            files: FilesBuildPlan::default(),
            post_setup: PostSetupBuildPlan::default(),
        }
    }

    #[test]
    fn preflight_rejects_dirty_workspace_and_bad_paths() {
        let dir = std::env::temp_dir().join(format!(
            "isocraft_pipeline_preflight_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("win11.iso");
        std::fs::write(&src, b"iso").unwrap();
        let out = dir.join("custom.iso");

        let mut cfg = sample_config(&src, &out);
        assert!(preflight_validate_build_config(&cfg, &dir).is_ok());

        // Dirty workspace_state.json blocks build
        std::fs::write(
            dir.join("workspace_state.json"),
            r#"{"activeMounts":["C:\\m"],"loadedHives":[],"updatedAt":"now"}"#,
        )
        .unwrap();
        assert_eq!(
            preflight_validate_build_config(&cfg, &dir)
                .unwrap_err()
                .code,
            ErrorCode::BuildDirtyWorkspace
        );
        let _ = std::fs::remove_file(dir.join("workspace_state.json"));

        // Index 0 rejected
        cfg.selected_index = 0;
        assert_eq!(
            preflight_validate_build_config(&cfg, &dir)
                .unwrap_err()
                .code,
            ErrorCode::InvalidEditionIndex
        );
        cfg.selected_index = 1;

        // Output inside session_current rejected
        cfg.output_path = dir
            .join("session_current")
            .join("out.iso")
            .to_string_lossy()
            .to_string();
        assert_eq!(
            preflight_validate_build_config(&cfg, &dir)
                .unwrap_err()
                .code,
            ErrorCode::OutputInsideSessionCurrent
        );

        // Existing dir as output rejected
        let existing_dir = dir.join("out_folder");
        std::fs::create_dir_all(&existing_dir).unwrap();
        cfg.output_path = existing_dir.to_string_lossy().to_string();
        assert_eq!(
            preflight_validate_build_config(&cfg, &dir)
                .unwrap_err()
                .code,
            ErrorCode::OutputIsDirectory
        );
        cfg.output_path = out.to_string_lossy().to_string();

        // Invalid .reg syntax rejected upfront
        let bad_reg = dir.join("bad.reg");
        std::fs::write(&bad_reg, "Not a reg header").unwrap();
        cfg.registry.reg_files.push(RegQueueEntry {
            path: bad_reg.to_string_lossy().to_string(),
            enabled: true,
        });
        assert_eq!(
            preflight_validate_build_config(&cfg, &dir)
                .unwrap_err()
                .code,
            ErrorCode::RegSyntaxErrors
        );

        // Protected root deletion in .reg rejected upfront in preflight
        let root_del_reg = dir.join("root_del.reg");
        std::fs::write(
            &root_del_reg,
            "Windows Registry Editor Version 5.00\r\n[-HKEY_LOCAL_MACHINE\\SYSTEM\\CurrentControlSet]\r\n",
        )
        .unwrap();
        cfg.registry.reg_files = vec![RegQueueEntry {
            path: root_del_reg.to_string_lossy().to_string(),
            enabled: true,
        }];
        let err = preflight_validate_build_config(&cfg, &dir).unwrap_err();
        assert_eq!(err.code, ErrorCode::RegSyntaxErrors);
        assert!(err.raw.contains("protected root key"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preflight_rejects_unc_bad_sxs_session_inputs_and_corrupt_state() {
        let dir = std::env::temp_dir().join(format!(
            "isocraft_pipeline_security_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("win11.iso");
        std::fs::write(&src, b"iso").unwrap();
        let out = dir.join("custom.iso");

        let mut cfg = sample_config(&src, &out);
        assert!(preflight_validate_build_config(&cfg, &dir).is_ok());

        // Corrupted workspace_state.json blocks build
        std::fs::write(dir.join("workspace_state.json"), b"{not-valid-json").unwrap();
        assert_eq!(
            preflight_validate_build_config(&cfg, &dir)
                .unwrap_err()
                .code,
            ErrorCode::BuildDirtyWorkspace
        );
        let _ = std::fs::remove_file(dir.join("workspace_state.json"));

        // UNC source path rejected
        cfg.source_path = r"\\server\share\win11.iso".to_string();
        assert_eq!(
            preflight_validate_build_config(&cfg, &dir)
                .unwrap_err()
                .code,
            ErrorCode::UncPathNotAllowedFor
        );
        cfg.source_path = src.to_string_lossy().to_string();

        // Missing default_sxs_path rejected
        cfg.features.default_sxs_path = Some(dir.join("missing_sxs").to_string_lossy().to_string());
        assert_eq!(
            preflight_validate_build_config(&cfg, &dir)
                .unwrap_err()
                .code,
            ErrorCode::DirNotFound
        );
        cfg.features.default_sxs_path = None;

        // Input residing inside session_current rejected
        let in_session = dir.join("session_current").join("input.reg");
        std::fs::create_dir_all(in_session.parent().unwrap()).unwrap();
        std::fs::write(&in_session, "Windows Registry Editor Version 5.00\r\n").unwrap();
        cfg.registry.reg_files.push(RegQueueEntry {
            path: in_session.to_string_lossy().to_string(),
            enabled: true,
        });
        assert_eq!(
            preflight_validate_build_config(&cfg, &dir)
                .unwrap_err()
                .code,
            ErrorCode::InputInsideSessionCurrent
        );

        // Invalid remove_published_names rejected; valid oemX.inf accepted
        cfg.registry.reg_files.clear();
        cfg.drivers.remove_published_names = vec!["oem12.inf".to_string()];
        assert!(preflight_validate_build_config(&cfg, &dir).is_ok());
        cfg.drivers.remove_published_names = vec!["..\\evil.inf".to_string()];
        assert_eq!(
            preflight_validate_build_config(&cfg, &dir)
                .unwrap_err()
                .code,
            ErrorCode::DriverInvalidPublishedName
        );
        cfg.drivers.remove_published_names.clear();

        // Invalid winget ID in Post-Setup rejected; valid accepted
        cfg.post_setup.items.push(PostSetupItem {
            id: "wg1".into(),
            kind: PostSetupItemKind::Winget,
            phase: PostSetupPhase::FirstLogon,
            enabled: true,
            source_path: None,
            args: String::new(),
            winget_id: Some("7zip.7zip".into()),
            display_name: None,
            winget_source: WingetSource::Winget,
            winget_scope: WingetScope::Default,
        });
        assert!(preflight_validate_build_config(&cfg, &dir).is_ok());
        cfg.post_setup.items[0].winget_id = Some("bad;calc".into());
        assert_eq!(
            preflight_validate_build_config(&cfg, &dir)
                .unwrap_err()
                .code,
            ErrorCode::PostSetupWingetInvalid
        );
        cfg.post_setup.items.clear();

        // Locked critical service disable rejected in preflight; safe service accepted
        cfg.services.changes = vec![ServiceStartChange {
            name: "DiagTrack".into(),
            start_type: ServiceStartType::Disabled,
        }];
        assert!(preflight_validate_build_config(&cfg, &dir).is_ok());
        cfg.services.changes = vec![ServiceStartChange {
            name: "RpcSs".into(),
            start_type: ServiceStartType::Disabled,
        }];
        assert_eq!(
            preflight_validate_build_config(&cfg, &dir)
                .unwrap_err()
                .code,
            ErrorCode::ServiceCriticalLocked
        );
        cfg.services.changes.clear();

        // Appx license_path inside session_current rejected
        let app_pkg = dir.join("app.msix");
        let session_lic = dir.join("session_current").join("lic.xml");
        std::fs::write(&app_pkg, b"msix").unwrap();
        std::fs::write(&session_lic, b"<License/>").unwrap();
        cfg.apps
            .add_packages
            .push(isocraft_core::apps::AddAppxRequest {
                package_path: app_pkg.to_string_lossy().to_string(),
                dependency_paths: vec!["".to_string(), "   ".to_string()],
                license_path: Some(session_lic.to_string_lossy().to_string()),
                skip_license: false,
                region_all: true,
                stub_option: isocraft_core::apps::StubOption::None,
            });
        assert_eq!(
            preflight_validate_build_config(&cfg, &dir)
                .unwrap_err()
                .code,
            ErrorCode::InputInsideSessionCurrent
        );
        cfg.apps.add_packages.clear();

        // Update & Driver is_directory mismatch rejected
        let upd_file = dir.join("kb.msu");
        std::fs::write(&upd_file, b"msu").unwrap();
        cfg.updates
            .items
            .push(isocraft_core::updates::UpdateQueueItem {
                path: upd_file.to_string_lossy().to_string(),
                is_directory: true,
            });
        assert!(
            preflight_validate_build_config(&cfg, &dir)
                .unwrap_err()
                .raw
                .contains("mismatch")
        );
        cfg.updates.items.clear();

        let drv_file = dir.join("nvme.inf");
        std::fs::write(&drv_file, b"inf").unwrap();
        cfg.drivers
            .items
            .push(isocraft_core::drivers::DriverQueueItem {
                path: drv_file.to_string_lossy().to_string(),
                is_directory: true,
                recurse: false,
                force_unsigned: false,
                inject_to_install_wim: true,
                inject_to_boot_wim: false,
            });
        assert!(
            preflight_validate_build_config(&cfg, &dir)
                .unwrap_err()
                .raw
                .contains("mismatch")
        );
        cfg.drivers.items.clear();

        // Invalid feature name rejected in preflight
        cfg.features.disable = vec!["-BadFlag".to_string()];
        assert!(preflight_validate_build_config(&cfg, &dir).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
