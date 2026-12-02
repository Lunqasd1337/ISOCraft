use crate::dism::run_dism_step;
use crate::error::{ApiError, CoreResult};
use crate::process::ProcessGuard;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowsFeatureInfo {
    pub name: String,
    pub state: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowsCapabilityInfo {
    pub name: String,
    pub state: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeatureEnableItem {
    pub name: String,
    pub enable_all: bool,
    #[serde(default = "default_true")]
    pub limit_access: bool,
    pub custom_sxs_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CapabilityAddItem {
    pub name: String,
    pub limit_access: bool,
    pub custom_sxs_path: Option<String>,
}

pub fn is_feature_enabled(state: &str) -> bool {
    matches!(
        state.to_ascii_lowercase().as_str(),
        "enabled" | "enablepending"
    )
}

pub fn is_capability_installed(state: &str) -> bool {
    matches!(
        state.to_ascii_lowercase().as_str(),
        "installed" | "installpending" | "staged"
    )
}

pub fn validate_feature_name(name: &str) -> CoreResult<&str> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.len() > 256 {
        return Err(ApiError::unknown(format!(
            "Invalid Windows feature name '{name}'."
        )));
    }
    if trimmed.starts_with('-') || trimmed.starts_with('.') {
        return Err(ApiError::unknown(format!(
            "Invalid Windows feature name '{name}'."
        )));
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(ApiError::unknown(format!(
            "Invalid Windows feature name '{name}'."
        )));
    }
    Ok(trimmed)
}

pub fn validate_capability_name(name: &str) -> CoreResult<&str> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.len() > 256 {
        return Err(ApiError::unknown(format!(
            "Invalid Windows capability name '{name}'."
        )));
    }
    if trimmed.starts_with('-') || trimmed.starts_with('.') || trimmed.starts_with('~') {
        return Err(ApiError::unknown(format!(
            "Invalid Windows capability name '{name}'."
        )));
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b'+'))
    {
        return Err(ApiError::unknown(format!(
            "Invalid Windows capability name '{name}'."
        )));
    }
    Ok(trimmed)
}

pub fn build_enable_feature_args(
    mount_dir: &Path,
    log_path: &Path,
    feature_name: &str,
    enable_all: bool,
    limit_access: bool,
    sxs_source: Option<&Path>,
) -> CoreResult<Vec<String>> {
    let clean = validate_feature_name(feature_name)?;
    let mut args = vec![
        "/English".to_string(),
        format!("/LogPath:{}", log_path.display()),
        format!("/Image:{}", mount_dir.display()),
        "/Enable-Feature".to_string(),
        format!("/FeatureName:{clean}"),
    ];

    if enable_all {
        args.push("/All".to_string());
    }
    if limit_access {
        args.push("/LimitAccess".to_string());
    }
    if let Some(sxs) = sxs_source {
        args.push(format!("/Source:{}", sxs.display()));
    }
    Ok(args)
}

pub fn build_disable_feature_args(
    mount_dir: &Path,
    log_path: &Path,
    feature_name: &str,
) -> CoreResult<Vec<String>> {
    let clean = validate_feature_name(feature_name)?;
    Ok(vec![
        "/English".to_string(),
        format!("/LogPath:{}", log_path.display()),
        format!("/Image:{}", mount_dir.display()),
        "/Disable-Feature".to_string(),
        format!("/FeatureName:{clean}"),
    ])
}

pub fn build_add_capability_args(
    mount_dir: &Path,
    log_path: &Path,
    capability_name: &str,
    limit_access: bool,
    sxs_source: Option<&Path>,
) -> CoreResult<Vec<String>> {
    let clean = validate_capability_name(capability_name)?;
    let mut args = vec![
        "/English".to_string(),
        format!("/LogPath:{}", log_path.display()),
        format!("/Image:{}", mount_dir.display()),
        "/Add-Capability".to_string(),
        format!("/CapabilityName:{clean}"),
    ];

    if limit_access {
        args.push("/LimitAccess".to_string());
    }
    if let Some(sxs) = sxs_source {
        args.push(format!("/Source:{}", sxs.display()));
    }
    Ok(args)
}

pub fn build_remove_capability_args(
    mount_dir: &Path,
    log_path: &Path,
    capability_name: &str,
) -> CoreResult<Vec<String>> {
    let clean = validate_capability_name(capability_name)?;
    Ok(vec![
        "/English".to_string(),
        format!("/LogPath:{}", log_path.display()),
        format!("/Image:{}", mount_dir.display()),
        "/Remove-Capability".to_string(),
        format!("/CapabilityName:{clean}"),
    ])
}

pub async fn apply_enable_feature<F>(
    dism_path: &Path,
    mount_dir: &Path,
    log_path: &Path,
    item: &FeatureEnableItem,
    fallback_sxs: Option<&Path>,
    guard: Option<&ProcessGuard>,
    mut on_log: F,
) -> CoreResult<()>
where
    F: FnMut(&str) + Send,
{
    let sxs_owned = item
        .custom_sxs_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let sxs_ref = sxs_owned.as_deref().or(fallback_sxs);

    let clean_name = validate_feature_name(&item.name)?;
    let args = build_enable_feature_args(
        mount_dir,
        log_path,
        clean_name,
        item.enable_all,
        item.limit_access,
        sxs_ref,
    )?;
    on_log(&format!("Enabling Optional Feature: {clean_name}"));

    run_dism_step(
        dism_path,
        &args,
        &format!("Failed enabling feature '{clean_name}'"),
        guard,
        on_log,
    )
    .await
}

pub async fn apply_disable_feature<F>(
    dism_path: &Path,
    mount_dir: &Path,
    log_path: &Path,
    feature_name: &str,
    guard: Option<&ProcessGuard>,
    mut on_log: F,
) -> CoreResult<()>
where
    F: FnMut(&str) + Send,
{
    let clean_name = validate_feature_name(feature_name)?;
    let args = build_disable_feature_args(mount_dir, log_path, clean_name)?;
    on_log(&format!("Disabling Optional Feature: {clean_name}"));

    run_dism_step(
        dism_path,
        &args,
        &format!("Failed disabling feature '{clean_name}'"),
        guard,
        on_log,
    )
    .await
}

pub async fn apply_add_capability<F>(
    dism_path: &Path,
    mount_dir: &Path,
    log_path: &Path,
    item: &CapabilityAddItem,
    fallback_sxs: Option<&Path>,
    guard: Option<&ProcessGuard>,
    mut on_log: F,
) -> CoreResult<()>
where
    F: FnMut(&str) + Send,
{
    let sxs_owned = item
        .custom_sxs_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let sxs_ref = sxs_owned.as_deref().or(fallback_sxs);

    let clean_name = validate_capability_name(&item.name)?;
    let args =
        build_add_capability_args(mount_dir, log_path, clean_name, item.limit_access, sxs_ref)?;
    on_log(&format!("Adding Capability: {clean_name}"));

    run_dism_step(
        dism_path,
        &args,
        &format!("Failed adding capability '{clean_name}'"),
        guard,
        on_log,
    )
    .await
}

pub async fn apply_remove_capability<F>(
    dism_path: &Path,
    mount_dir: &Path,
    log_path: &Path,
    capability_name: &str,
    guard: Option<&ProcessGuard>,
    mut on_log: F,
) -> CoreResult<()>
where
    F: FnMut(&str) + Send,
{
    let clean_name = validate_capability_name(capability_name)?;
    let args = build_remove_capability_args(mount_dir, log_path, clean_name)?;
    on_log(&format!("Removing Capability: {clean_name}"));

    run_dism_step(
        dism_path,
        &args,
        &format!("Failed removing capability '{clean_name}'"),
        guard,
        on_log,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_netfx3_enable_args_with_sxs() {
        let args = build_enable_feature_args(
            Path::new(r"C:\work\mount"),
            Path::new(r"C:\work\dism.log"),
            "NetFx3",
            true,
            true,
            Some(Path::new(r"C:\work\iso_root\sources\sxs")),
        )
        .unwrap();
        assert!(args.contains(&"/Enable-Feature".to_string()));
        assert!(args.contains(&"/FeatureName:NetFx3".to_string()));
        assert!(args.contains(&"/All".to_string()));
        assert!(args.contains(&"/LimitAccess".to_string()));
        assert!(args.contains(&r"/Source:C:\work\iso_root\sources\sxs".to_string()));
    }

    #[test]
    fn builds_capability_args_with_limit_access() {
        let args = build_add_capability_args(
            Path::new(r"C:\work\mount"),
            Path::new(r"C:\work\dism.log"),
            "OpenSSH.Client~~~~0.0.1.0",
            true,
            None,
        )
        .unwrap();
        assert!(args.contains(&"/Add-Capability".to_string()));
        assert!(args.contains(&"/CapabilityName:OpenSSH.Client~~~~0.0.1.0".to_string()));
        assert!(args.contains(&"/LimitAccess".to_string()));
    }

    #[test]
    fn builds_feature_args_with_spaces_and_cyrillic_sxs() {
        let mount = Path::new(r"D:\Образы и маунты\mount install");
        let log = Path::new(r"D:\Образы и маунты\dism.log");
        let sxs = Path::new(r"D:\Источники ISO\sources\sxs");

        let en = build_enable_feature_args(mount, log, "NetFx3", true, true, Some(sxs)).unwrap();
        assert!(en.contains(&r"/Image:D:\Образы и маунты\mount install".to_string()));
        assert!(en.contains(&r"/LogPath:D:\Образы и маунты\dism.log".to_string()));
        assert!(en.contains(&r"/Source:D:\Источники ISO\sources\sxs".to_string()));
        assert!(en.contains(&"/All".to_string()));
        assert!(en.contains(&"/LimitAccess".to_string()));

        let dis = build_disable_feature_args(mount, log, "WorkFolders-Client").unwrap();
        assert!(dis.contains(&"/Disable-Feature".to_string()));
        assert!(dis.contains(&"/FeatureName:WorkFolders-Client".to_string()));
        assert!(dis.contains(&r"/Image:D:\Образы и маунты\mount install".to_string()));
    }

    #[test]
    fn validates_feature_and_capability_names_and_explicit_limit_access() {
        assert_eq!(validate_feature_name("  NetFx3 ").unwrap(), "NetFx3");
        assert!(validate_feature_name("").is_err());
        assert!(validate_feature_name("-BadFlag").is_err());
        assert!(validate_feature_name("NetFx3 /All").is_err());
        assert!(validate_feature_name("NetFx3;calc").is_err());

        assert_eq!(
            validate_capability_name("OpenSSH.Client~~~~0.0.1.0").unwrap(),
            "OpenSSH.Client~~~~0.0.1.0"
        );
        assert_eq!(
            validate_capability_name("Language.Basic~~~ru-RU~0.0.1.0").unwrap(),
            "Language.Basic~~~ru-RU~0.0.1.0"
        );
        assert!(validate_capability_name("~~bad").is_err());
        assert!(validate_capability_name("OpenSSH /Source:C:\\evil").is_err());

        let mount = Path::new(r"C:\work\mount");
        let log = Path::new(r"C:\work\dism.log");
        let sxs = Path::new(r"C:\sxs");

        let online_fallback =
            build_enable_feature_args(mount, log, "NetFx3", true, false, Some(sxs)).unwrap();
        assert!(!online_fallback.contains(&"/LimitAccess".to_string()));
        assert!(online_fallback.contains(&r"/Source:C:\sxs".to_string()));

        let parsed: FeatureEnableItem =
            serde_json::from_str(r#"{"name":"NetFx3","enableAll":true,"customSxsPath":null}"#)
                .unwrap();
        assert!(parsed.limit_access);
    }
}
