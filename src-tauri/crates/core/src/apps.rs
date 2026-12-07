use crate::dism::run_dism_step;
use crate::error::{ApiError, CoreResult, ErrorCode};
use crate::fs_utils::{is_symlink_or_reparse, is_unc_or_device_path};
use crate::process::ProcessGuard;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProvisionedAppxInfo {
    pub display_name: String,
    pub package_name: String,
    pub package_family_name: String,
    pub version: String,
    pub publisher_id: String,
    pub is_protected: bool,
    pub protection_reason: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum StubOption {
    #[default]
    None,
    UseStub,
    UsePreference,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddAppxRequest {
    pub package_path: String,
    pub dependency_paths: Vec<String>,
    pub license_path: Option<String>,
    pub skip_license: bool,
    pub region_all: bool,
    pub stub_option: StubOption,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkippedDependency {
    pub path: String,
    pub detected_arch: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DependencyScanResult {
    pub compatible: Vec<String>,
    pub skipped_incompatible: Vec<SkippedDependency>,
}

pub fn extract_package_family_name(package_name: &str) -> String {
    let trimmed = package_name.trim();
    if let (Some(first_us), Some(last_us)) = (trimmed.find('_'), trimmed.rfind('_'))
        && first_us < last_us
    {
        let name = &trimmed[..first_us];
        let pub_id = &trimmed[last_us + 1..];
        if !name.is_empty() && !pub_id.is_empty() {
            return format!("{name}_{pub_id}");
        }
    }
    trimmed.to_string()
}

pub fn protected_appx_reason(package_name_or_family: &str) -> Option<&'static str> {
    let lower = package_name_or_family.to_ascii_lowercase();
    let name_part = lower.split('_').next().unwrap_or(&lower);

    if name_part == "microsoft.windowsstore" {
        return Some("store");
    }
    if name_part == "microsoft.storepurchaseapp" {
        return Some("store_purchase");
    }
    if name_part == "microsoft.desktopappinstaller" {
        return Some("app_installer");
    }
    if name_part == "microsoft.sechealthui" {
        return Some("windows_security");
    }
    if name_part == "microsoft.win32webviewhost" || name_part.contains("webview2") {
        return Some("webview");
    }
    if name_part.starts_with("microsoft.ui.xaml") {
        return Some("ui_xaml");
    }
    if name_part.starts_with("microsoft.vclibs") {
        return Some("vclibs");
    }
    if name_part.starts_with("microsoft.net.native") {
        return Some("net_native");
    }
    if name_part.starts_with("microsoft.windowsappruntime") {
        return Some("windows_app_runtime");
    }
    None
}

/// Detects Appx/MSIX dependency package architecture from standard package filenames
/// (e.g. `Microsoft.VCLibs.x64.14.00.appx`, `Microsoft.UI.Xaml.2.8_8.2310.30001.0_x64__8wekyb3d8bbwe.appx`,
/// `Foo_1.0_neutral_~_pub.appxbundle`, `Bar_x86.appx`, `Baz_arm64.msix`).
pub fn classify_appx_arch(path: &Path) -> &'static str {
    let name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    // Prefer x64/amd64 and multi-arch bundles over arm64 so hybrid/bundle packages are not dropped;
    // do not treat "win32" (Desktop Bridge) as x86.
    let tokens: Vec<&str> = name
        .split(['_', '.', '-', ' '])
        .filter(|t| !t.is_empty())
        .collect();

    if tokens.contains(&"x64") || tokens.contains(&"amd64") {
        return "x64";
    }
    if tokens.contains(&"neutral") || ext.ends_with("bundle") {
        return "neutral";
    }
    if tokens.contains(&"arm64") || tokens.contains(&"aarch64") {
        return "arm64";
    }
    if tokens.contains(&"x86") {
        return "x86";
    }
    if tokens.contains(&"arm") {
        return "arm";
    }
    "unknown"
}

pub fn scan_appx_dependencies(paths: &[String]) -> DependencyScanResult {
    let mut compatible = Vec::new();
    let mut skipped_incompatible = Vec::new();

    for raw in paths {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let p = PathBuf::from(trimmed);
        if is_unc_or_device_path(&p) {
            continue;
        }
        let Ok(top_meta) = fs::symlink_metadata(&p) else {
            continue;
        };
        if is_symlink_or_reparse(&top_meta) {
            continue;
        }
        if top_meta.is_dir() {
            let mut stack = vec![p];
            while let Some(dir) = stack.pop() {
                if let Ok(entries) = fs::read_dir(&dir) {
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
                        } else if meta.is_file() && is_appx_package_file(&child) {
                            classify_and_push(&child, &mut compatible, &mut skipped_incompatible);
                        }
                    }
                }
            }
        } else if top_meta.is_file() && is_appx_package_file(&p) {
            classify_and_push(&p, &mut compatible, &mut skipped_incompatible);
        }
    }

    compatible.sort_by(|a, b| {
        a.to_lowercase()
            .cmp(&b.to_lowercase())
            .then_with(|| a.cmp(b))
    });
    compatible.dedup_by(|a, b| a.to_lowercase() == b.to_lowercase());
    skipped_incompatible.sort_by(|a, b| {
        a.path
            .to_lowercase()
            .cmp(&b.path.to_lowercase())
            .then_with(|| a.path.cmp(&b.path))
    });
    skipped_incompatible.dedup_by(|a, b| a.path.to_lowercase() == b.path.to_lowercase());
    DependencyScanResult {
        compatible,
        skipped_incompatible,
    }
}

fn is_appx_package_file(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .as_deref(),
        Some("appx" | "appxbundle" | "msix" | "msixbundle")
    )
}

/// Validates that an `AddAppxRequest` references existing regular non-symlink package,
/// dependency, and license files with expected extensions before DISM runs.
pub fn validate_appx_request_paths(req: &AddAppxRequest) -> CoreResult<()> {
    let pkg_raw = req.package_path.trim();
    if pkg_raw.is_empty() {
        return Err(ApiError::new(
            ErrorCode::AppxPathEmpty,
            "Appx package path cannot be empty.",
        ));
    }
    let pkg_path = Path::new(pkg_raw);
    if is_unc_or_device_path(pkg_path) {
        return Err(ApiError::new(
            ErrorCode::UncPathNotAllowed,
            format!("UNC network or device paths are not allowed for '{pkg_raw}'."),
        )
        .with_param("path", pkg_raw));
    }
    let pkg_meta = fs::symlink_metadata(pkg_path).map_err(|_| {
        ApiError::new(
            ErrorCode::AppxPackageNotFound,
            format!("Appx package file does not exist: '{pkg_raw}'"),
        )
        .with_param("path", pkg_raw)
    })?;
    if is_symlink_or_reparse(&pkg_meta) || !pkg_meta.is_file() || !is_appx_package_file(pkg_path) {
        return Err(ApiError::new(
            ErrorCode::AppxPackageInvalid,
            format!("Invalid Appx/MSIX package file: '{pkg_raw}'"),
        )
        .with_param("path", pkg_raw));
    }

    for dep in &req.dependency_paths {
        let dep_trimmed = dep.trim();
        if dep_trimmed.is_empty() {
            continue;
        }
        let dep_path = Path::new(dep_trimmed);
        if is_unc_or_device_path(dep_path) {
            return Err(ApiError::new(
                ErrorCode::UncPathNotAllowed,
                format!("UNC network or device paths are not allowed for '{dep_trimmed}'."),
            )
            .with_param("path", dep_trimmed));
        }
        let dep_meta = fs::symlink_metadata(dep_path).map_err(|_| {
            ApiError::new(
                ErrorCode::AppxDependencyNotFound,
                format!("Appx dependency file does not exist: '{dep_trimmed}'"),
            )
            .with_param("path", dep_trimmed)
        })?;
        if is_symlink_or_reparse(&dep_meta)
            || !dep_meta.is_file()
            || !is_appx_package_file(dep_path)
        {
            return Err(ApiError::new(
                ErrorCode::AppxDependencyInvalid,
                format!("Invalid Appx dependency file: '{dep_trimmed}'"),
            )
            .with_param("path", dep_trimmed));
        }
    }

    if !req.skip_license
        && let Some(lic) = req
            .license_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        let lic_path = Path::new(lic);
        if is_unc_or_device_path(lic_path) {
            return Err(ApiError::new(
                ErrorCode::UncPathNotAllowed,
                format!("UNC network or device paths are not allowed for '{lic}'."),
            )
            .with_param("path", lic));
        }
        let lic_meta = fs::symlink_metadata(lic_path).map_err(|_| {
            ApiError::new(
                ErrorCode::AppxLicenseNotFound,
                format!("Appx license file does not exist: '{lic}'"),
            )
            .with_param("path", lic)
        })?;
        let is_xml = lic_path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("xml"))
            .unwrap_or(false);
        if is_symlink_or_reparse(&lic_meta) || !lic_meta.is_file() || !is_xml {
            return Err(ApiError::new(
                ErrorCode::AppxLicenseInvalid,
                format!("Invalid Appx XML license file: '{lic}'"),
            )
            .with_param("path", lic));
        }
    }

    Ok(())
}

fn classify_and_push(
    path: &Path,
    compatible: &mut Vec<String>,
    skipped: &mut Vec<SkippedDependency>,
) {
    let arch = classify_appx_arch(path);
    let path_str = path.to_string_lossy().to_string();
    match arch {
        "x86" | "arm" | "arm64" => skipped.push(SkippedDependency {
            path: path_str,
            detected_arch: arch.to_string(),
        }),
        _ => compatible.push(path_str),
    }
}

pub fn build_remove_appx_args(
    mount_dir: &Path,
    log_path: &Path,
    package_name: &str,
) -> Vec<String> {
    let pkg = package_name.trim();
    vec![
        "/English".to_string(),
        format!("/LogPath:{}", log_path.display()),
        format!("/Image:{}", mount_dir.display()),
        "/Remove-ProvisionedAppxPackage".to_string(),
        format!("/PackageName:{pkg}"),
    ]
}

pub fn build_add_appx_args(mount_dir: &Path, log_path: &Path, req: &AddAppxRequest) -> Vec<String> {
    let pkg_path = req.package_path.trim();
    let mut args = vec![
        "/English".to_string(),
        format!("/LogPath:{}", log_path.display()),
        format!("/Image:{}", mount_dir.display()),
        "/Add-ProvisionedAppxPackage".to_string(),
        format!("/PackagePath:{pkg_path}"),
    ];

    for dep in &req.dependency_paths {
        let dep_trimmed = dep.trim();
        if dep_trimmed.is_empty() {
            continue;
        }
        let p = Path::new(dep_trimmed);
        let arch = classify_appx_arch(p);
        if !matches!(arch, "x86" | "arm" | "arm64") {
            args.push(format!("/DependencyPackagePath:{dep_trimmed}"));
        }
    }

    if req.skip_license {
        args.push("/SkipLicense".to_string());
    } else if let Some(lic) = req
        .license_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        args.push(format!("/LicensePath:{lic}"));
    } else {
        args.push("/SkipLicense".to_string());
    }

    if req.region_all {
        args.push("/Region:all".to_string());
    }

    match req.stub_option {
        StubOption::None => {}
        StubOption::UseStub => args.push("/StubPackageOption:UseStub".to_string()),
        StubOption::UsePreference => args.push("/StubPackageOption:UsePreference".to_string()),
    }

    args
}

pub async fn remove_provisioned_appx<F>(
    dism_path: &Path,
    mount_dir: &Path,
    log_path: &Path,
    package_name: &str,
    guard: Option<&ProcessGuard>,
    mut on_log: F,
) -> CoreResult<()>
where
    F: FnMut(&str) + Send,
{
    let pkg = package_name.trim();
    let args = build_remove_appx_args(mount_dir, log_path, pkg);
    on_log(&format!("Removing Provisioned Appx: {pkg}"));
    run_dism_step(
        dism_path,
        &args,
        &format!("Failed removing Appx '{pkg}'"),
        guard,
        on_log,
    )
    .await
}

pub async fn add_provisioned_appx<F>(
    dism_path: &Path,
    mount_dir: &Path,
    log_path: &Path,
    req: &AddAppxRequest,
    guard: Option<&ProcessGuard>,
    mut on_log: F,
) -> CoreResult<()>
where
    F: FnMut(&str) + Send,
{
    let pkg_path = req.package_path.trim();
    let args = build_add_appx_args(mount_dir, log_path, req);
    on_log(&format!("Adding Provisioned Appx: {pkg_path}"));
    run_dism_step(
        dism_path,
        &args,
        &format!("Failed adding Appx '{pkg_path}'"),
        guard,
        on_log,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_package_family_name_accurately() {
        assert_eq!(
            extract_package_family_name("Microsoft.WindowsStore_22409.1401.6.0_x64__8wekyb3d8bbwe"),
            "Microsoft.WindowsStore_8wekyb3d8bbwe"
        );
        assert_eq!(
            extract_package_family_name("Microsoft.VCLibs.140.00_14.0.33519.0_x64__8wekyb3d8bbwe"),
            "Microsoft.VCLibs.140.00_8wekyb3d8bbwe"
        );
    }

    #[test]
    fn identifies_protected_system_appx() {
        assert_eq!(
            protected_appx_reason("Microsoft.WindowsStore_8wekyb3d8bbwe"),
            Some("store")
        );
        assert_eq!(
            protected_appx_reason("Microsoft.DesktopAppInstaller_8wekyb3d8bbwe"),
            Some("app_installer")
        );
        assert_eq!(
            protected_appx_reason("Microsoft.UI.Xaml.2.8_8.2310.30001.0_x64__8wekyb3d8bbwe"),
            Some("ui_xaml")
        );
        assert_eq!(
            protected_appx_reason(
                "Microsoft.Win32WebViewHost_10.0.26100.1_neutral_neutral_cw5n1h2txyewy"
            ),
            Some("webview")
        );
        assert_eq!(
            protected_appx_reason("Clipchamp.Clipchamp_3.0.0.0_neutral__yxz26nhyzhsrt"),
            None
        );
    }

    #[test]
    fn scans_and_filters_dependencies_by_arch() {
        let dir = std::env::temp_dir().join(format!("w11_appx_dep_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();

        let x64_dep = dir.join("Microsoft.VCLibs.x64.14.00.appx");
        let neutral_dep = dir.join("Framework_1.0_neutral_~_8wekyb3d8bbwe.msixbundle");
        let x86_dep = dir.join("Microsoft.VCLibs.x86.14.00.appx");
        let arm64_dep = dir.join("Microsoft.UI.Xaml.2.8_arm64.appx");
        let txt = dir.join("readme.txt");

        for p in [&x64_dep, &neutral_dep, &x86_dep, &arm64_dep, &txt] {
            fs::write(p, b"dummy").unwrap();
        }

        let res = scan_appx_dependencies(&[dir.to_string_lossy().to_string()]);
        assert_eq!(res.compatible.len(), 2);
        assert_eq!(res.skipped_incompatible.len(), 2);
        assert!(
            res.skipped_incompatible
                .iter()
                .any(|s| s.detected_arch == "x86")
        );
        assert!(
            res.skipped_incompatible
                .iter()
                .any(|s| s.detected_arch == "arm64")
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn builds_add_appx_dism_args_correctly() {
        let req = AddAppxRequest {
            package_path: r"C:\Apps\MyApp.msixbundle".to_string(),
            dependency_paths: vec![
                r"C:\Apps\Microsoft.VCLibs.x64.appx".to_string(),
                r"C:\Apps\Microsoft.VCLibs.x86.appx".to_string(),
            ],
            license_path: None,
            skip_license: true,
            region_all: true,
            stub_option: StubOption::UsePreference,
        };
        let args = build_add_appx_args(
            Path::new(r"C:\work\mount"),
            Path::new(r"C:\work\dism.log"),
            &req,
        );
        assert!(args.contains(&"/SkipLicense".to_string()));
        assert!(args.contains(&"/Region:all".to_string()));
        assert!(args.contains(&"/StubPackageOption:UsePreference".to_string()));
        assert!(
            args.contains(&r"/DependencyPackagePath:C:\Apps\Microsoft.VCLibs.x64.appx".to_string())
        );
        assert!(
            !args
                .contains(&r"/DependencyPackagePath:C:\Apps\Microsoft.VCLibs.x86.appx".to_string())
        );
    }

    #[test]
    fn builds_appx_args_with_spaces_cyrillic_and_license() {
        let req = AddAppxRequest {
            package_path: r"C:\Пакеты Win11\My App\App.msixbundle".to_string(),
            dependency_paths: vec![
                r"C:\Пакеты Win11\Deps\Microsoft.UI.Xaml.x64.appx".to_string(),
                r"C:\Пакеты Win11\Deps\Neutral.Lib.appx".to_string(),
            ],
            license_path: Some(r"C:\Пакеты Win11\License File\app_license.xml".to_string()),
            skip_license: false,
            region_all: true,
            stub_option: StubOption::UseStub,
        };
        let args = build_add_appx_args(
            Path::new(r"C:\Рабочая папка\mount_install"),
            Path::new(r"C:\Рабочая папка\dism.log"),
            &req,
        );
        assert!(args.contains(&r"/Image:C:\Рабочая папка\mount_install".to_string()));
        assert!(args.contains(&r"/LogPath:C:\Рабочая папка\dism.log".to_string()));
        assert!(args.contains(&r"/PackagePath:C:\Пакеты Win11\My App\App.msixbundle".to_string()));
        assert!(args.contains(
            &r"/DependencyPackagePath:C:\Пакеты Win11\Deps\Microsoft.UI.Xaml.x64.appx".to_string()
        ));
        assert!(args.contains(
            &r"/DependencyPackagePath:C:\Пакеты Win11\Deps\Neutral.Lib.appx".to_string()
        ));
        assert!(
            args.contains(
                &r"/LicensePath:C:\Пакеты Win11\License File\app_license.xml".to_string()
            )
        );
        assert!(!args.contains(&"/SkipLicense".to_string()));
        assert!(args.contains(&"/StubPackageOption:UseStub".to_string()));
        assert!(args.contains(&"/Region:all".to_string()));
    }

    #[test]
    fn classifies_win32_x64_and_scans_subfolders_recursively() {
        assert_eq!(
            classify_appx_arch(Path::new(r"C:\Deps\MyApp_Win32_x64.msix")),
            "x64"
        );
        assert_eq!(
            classify_appx_arch(Path::new(r"C:\Deps\MyApp x86.appx")),
            "x86"
        );

        let dir = std::env::temp_dir().join(format!("w11_appx_rec_{}", std::process::id()));
        let sub_x64 = dir.join("x64");
        let sub_x86 = dir.join("x86");
        fs::create_dir_all(&sub_x64).unwrap();
        fs::create_dir_all(&sub_x86).unwrap();
        fs::write(sub_x64.join("VCLibs_Win32_x64.appx"), b"x64").unwrap();
        fs::write(sub_x86.join("VCLibs_x86.appx"), b"x86").unwrap();

        let res = scan_appx_dependencies(&[dir.to_string_lossy().to_string()]);
        assert_eq!(res.compatible.len(), 1);
        assert!(res.compatible[0].ends_with("VCLibs_Win32_x64.appx"));
        assert_eq!(res.skipped_incompatible.len(), 1);
        assert_eq!(res.skipped_incompatible[0].detected_arch, "x86");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn prioritizes_x64_and_bundle_over_arm64_and_does_not_treat_win32_as_x86() {
        assert_eq!(
            classify_appx_arch(Path::new(r"C:\Deps\App_x64_arm64.msixbundle")),
            "x64"
        );
        assert_eq!(
            classify_appx_arch(Path::new(r"C:\Deps\Foo_arm64.msixbundle")),
            "neutral"
        );
        assert_eq!(
            classify_appx_arch(Path::new(r"C:\Deps\DesktopBridge_Win32.msix")),
            "unknown"
        );
        assert_eq!(
            classify_appx_arch(Path::new(r"C:\Deps\VCLibs_arm64.appx")),
            "arm64"
        );
        assert_eq!(
            classify_appx_arch(Path::new(r"C:\Deps\App_x86_x64.appxbundle")),
            "x64"
        );
        assert_eq!(
            classify_appx_arch(Path::new(r"C:\Deps\App_x64_x86_arm64.msix")),
            "x64"
        );
        assert_eq!(
            classify_appx_arch(Path::new(r"C:\Deps\Tool_win32_x86.appx")),
            "x86"
        );
        assert_eq!(
            classify_appx_arch(Path::new(r"C:\Deps\Tool_win32_x64.appx")),
            "x64"
        );
        assert_eq!(
            classify_appx_arch(Path::new(r"C:\Deps\Runtime_X64.APPX")),
            "x64"
        );
        assert_eq!(
            classify_appx_arch(Path::new(r"C:\Deps\Runtime_ARM64.MSIX")),
            "arm64"
        );
    }

    #[test]
    fn skips_whitespace_dependencies_dedups_case_insensitively_and_rejects_unc() {
        let req = AddAppxRequest {
            package_path: r"  C:\Apps\MyApp.msixbundle  ".to_string(),
            dependency_paths: vec![
                "".to_string(),
                "   ".to_string(),
                r"  C:\Apps\VCLibs.x64.appx  ".to_string(),
            ],
            license_path: Some(r"  C:\Apps\lic.xml  ".to_string()),
            skip_license: false,
            region_all: false,
            stub_option: StubOption::None,
        };
        let args = build_add_appx_args(
            Path::new(r"C:\work\mount"),
            Path::new(r"C:\work\dism.log"),
            &req,
        );
        assert!(args.contains(&r"/PackagePath:C:\Apps\MyApp.msixbundle".to_string()));
        assert!(args.contains(&r"/DependencyPackagePath:C:\Apps\VCLibs.x64.appx".to_string()));
        assert!(args.contains(&r"/LicensePath:C:\Apps\lic.xml".to_string()));
        assert_eq!(
            args.iter()
                .filter(|a| a.starts_with("/DependencyPackagePath:"))
                .count(),
            1
        );

        let dir = std::env::temp_dir().join(format!("w11_appx_ci_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let pkg = dir.join("App.msix");
        let dep_x64 = dir.join("Dep_x64.appx");
        let dep_x86 = dir.join("Dep_x86.appx");
        fs::write(&pkg, b"pkg").unwrap();
        fs::write(&dep_x64, b"x64").unwrap();
        fs::write(&dep_x86, b"x86").unwrap();

        let upper_x64 = dep_x64.to_string_lossy().to_uppercase();
        let lower_x64 = dep_x64.to_string_lossy().to_lowercase();
        let upper_x86 = dep_x86.to_string_lossy().to_uppercase();
        let lower_x86 = dep_x86.to_string_lossy().to_lowercase();
        let scan = scan_appx_dependencies(&[
            "   ".to_string(),
            upper_x64,
            lower_x64,
            upper_x86,
            lower_x86,
        ]);
        assert_eq!(scan.compatible.len(), 1);
        assert_eq!(scan.skipped_incompatible.len(), 1);

        let unc_lic_req = AddAppxRequest {
            package_path: pkg.to_string_lossy().to_string(),
            dependency_paths: vec![],
            license_path: Some(r"\\server\share\lic.xml".to_string()),
            skip_license: false,
            region_all: true,
            stub_option: StubOption::None,
        };
        assert_eq!(
            validate_appx_request_paths(&unc_lic_req).unwrap_err().code,
            ErrorCode::UncPathNotAllowed
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
