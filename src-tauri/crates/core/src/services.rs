use crate::error::{ApiError, CoreResult, ErrorCode};
use crate::fs_utils::is_windows_reserved_name;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Component, Path};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ServiceStartType {
    Automatic,
    DelayedAuto,
    Manual,
    Disabled,
}

impl ServiceStartType {
    /// Maps Windows SCM `Start` and `DelayedAutostart` DWORDs to `ServiceStartType`.
    /// Returns `None` for kernel/boot start values (`0`, `1`) or unknown codes.
    pub fn from_registry_values(start: u32, delayed_autostart: Option<u32>) -> Option<Self> {
        match start {
            2 => {
                if delayed_autostart == Some(1) {
                    Some(ServiceStartType::DelayedAuto)
                } else {
                    Some(ServiceStartType::Automatic)
                }
            }
            3 => Some(ServiceStartType::Manual),
            4 => Some(ServiceStartType::Disabled),
            _ => None,
        }
    }

    /// Returns `(Start DWORD, whether DelayedAutostart should be set to 1)`.
    pub fn to_registry_values(self) -> (u32, bool) {
        match self {
            ServiceStartType::Automatic => (2, false),
            ServiceStartType::DelayedAuto => (2, true),
            ServiceStartType::Manual => (3, false),
            ServiceStartType::Disabled => (4, false),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ServiceStartType::Automatic => "Automatic",
            ServiceStartType::DelayedAuto => "DelayedAuto",
            ServiceStartType::Manual => "Manual",
            ServiceStartType::Disabled => "Disabled",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ServiceRiskLevel {
    Safe,
    Medium,
    High,
    Critical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ServiceCategory {
    Core,
    Security,
    Network,
    Updates,
    Telemetry,
    Devices,
    Gaming,
    Enterprise,
    Other,
}

#[derive(Debug, Clone)]
pub struct RawOfflineService {
    pub name: String,
    pub service_type: u32,
    pub start: u32,
    pub delayed_autostart: Option<u32>,
    pub display_name: Option<String>,
    pub description: Option<String>,
    pub group: Option<String>,
    pub depends_on: Vec<String>,
    pub has_trigger_start: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowsServiceInfo {
    pub name: String,
    pub display_name: String,
    pub description: String,
    pub start_type: ServiceStartType,
    pub service_type: u32,
    pub is_per_user_template: bool,
    pub has_trigger_start: bool,
    pub group: String,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub required_by: Vec<String>,
    pub risk_level: ServiceRiskLevel,
    pub category: ServiceCategory,
    pub is_locked_critical: bool,
    pub protection_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceStartChange {
    pub name: String,
    pub start_type: ServiceStartType,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ServicesBuildPlan {
    pub changes: Vec<ServiceStartChange>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServiceApplyReport {
    pub applied: usize,
    pub skipped_missing: usize,
    pub skipped_non_win32: usize,
}

/// Returns true for Win32 services and per-user service templates, excluding
/// kernel/file-system drivers (`0x01`, `0x02`, `0x08`) and runtime per-user instances (`0x80`).
pub fn is_manageable_win32_service_type(service_type: u32) -> bool {
    (service_type & 0x30) != 0 && (service_type & 0x80) == 0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServiceClassificationRule {
    pub risk_level: ServiceRiskLevel,
    pub category: ServiceCategory,
    pub is_locked_critical: bool,
    pub protection_reason: Option<&'static str>,
}

/// Strips per-user runtime suffix (e.g. `WpnUserService_1a2b3c` -> `wpnuserservice`) if present.
fn canonical_service_lookup_key(name: &str) -> String {
    let lower = name.trim().to_ascii_lowercase();
    if let Some((base, suffix)) = lower.rsplit_once('_')
        && !base.is_empty()
        && !suffix.is_empty()
        && suffix.len() <= 8
        && suffix.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return base.to_string();
    }
    lower
}

pub fn classify_service_base(name: &str) -> ServiceClassificationRule {
    let key = canonical_service_lookup_key(name);
    match key.as_str() {
        // --- CRITICAL (hard-blocked from Disabled) ---
        "rpcss" | "rpceptmapper" | "dcomlaunch" => ServiceClassificationRule {
            risk_level: ServiceRiskLevel::Critical,
            category: ServiceCategory::Core,
            is_locked_critical: true,
            protection_reason: Some("core_rpc"),
        },
        "lsm"
        | "plugplay"
        | "power"
        | "profsvc"
        | "samss"
        | "usermanager"
        | "brokerinfrastructure"
        | "systemeventsbroker"
        | "staterepository"
        | "coremessagingregistrar"
        | "appinfo"
        | "cryptsvc"
        | "eventlog" => ServiceClassificationRule {
            risk_level: ServiceRiskLevel::Critical,
            category: ServiceCategory::Core,
            is_locked_critical: true,
            protection_reason: Some("core_boot"),
        },
        "trustedinstaller" => ServiceClassificationRule {
            risk_level: ServiceRiskLevel::Critical,
            category: ServiceCategory::Updates,
            is_locked_critical: true,
            protection_reason: Some("servicing"),
        },
        "nsi" | "dhcp" | "dnscache" | "bfe" | "mpssvc" => ServiceClassificationRule {
            risk_level: ServiceRiskLevel::Critical,
            category: ServiceCategory::Network,
            is_locked_critical: true,
            protection_reason: Some("network_core"),
        },
        "windefend" | "securityhealthservice" | "wscsvc" | "sense" => ServiceClassificationRule {
            risk_level: ServiceRiskLevel::Critical,
            category: ServiceCategory::Security,
            is_locked_critical: true,
            protection_reason: Some("security_core"),
        },

        // --- HIGH RISK (confirmation modal required) ---
        "wuauserv" | "usosvc" | "waasmedicsvc" | "bits" | "dosvc" => ServiceClassificationRule {
            risk_level: ServiceRiskLevel::High,
            category: ServiceCategory::Updates,
            is_locked_critical: false,
            protection_reason: Some("windows_update"),
        },
        "msiserver" => ServiceClassificationRule {
            risk_level: ServiceRiskLevel::High,
            category: ServiceCategory::Core,
            is_locked_critical: false,
            protection_reason: Some("servicing"),
        },
        "schedule"
        | "winmgmt"
        | "storsvc"
        | "themes"
        | "fontcache"
        | "sens"
        | "shellhwdetection"
        | "timebrokersvc"
        | "devicesflowusersvc"
        | "cbdhsvc"
        | "textinputmanagementservice"
        | "dispbrokerdesktopsvc" => ServiceClassificationRule {
            risk_level: ServiceRiskLevel::High,
            category: ServiceCategory::Core,
            is_locked_critical: false,
            protection_reason: Some("system_important"),
        },
        "gpsvc" => ServiceClassificationRule {
            risk_level: ServiceRiskLevel::High,
            category: ServiceCategory::Enterprise,
            is_locked_critical: false,
            protection_reason: Some("system_important"),
        },
        "nlasvc" | "netprofm" | "lanmanworkstation" | "lanmanserver" | "netman" | "iphlpsvc" => {
            ServiceClassificationRule {
                risk_level: ServiceRiskLevel::High,
                category: ServiceCategory::Network,
                is_locked_critical: false,
                protection_reason: Some("network_important"),
            }
        }
        "wlansvc" | "wwansvc" => ServiceClassificationRule {
            risk_level: ServiceRiskLevel::High,
            category: ServiceCategory::Network,
            is_locked_critical: false,
            protection_reason: Some("wireless"),
        },
        "audiosrv" | "audioendpointbuilder" => ServiceClassificationRule {
            risk_level: ServiceRiskLevel::High,
            category: ServiceCategory::Devices,
            is_locked_critical: false,
            protection_reason: Some("audio"),
        },
        "vaultsvc" | "keyiso" => ServiceClassificationRule {
            risk_level: ServiceRiskLevel::High,
            category: ServiceCategory::Security,
            is_locked_critical: false,
            protection_reason: Some("security_important"),
        },

        // --- SAFE TO DISABLE ---
        "diagtrack"
        | "dmwappushservice"
        | "wersvc"
        | "dps"
        | "wdiservicehost"
        | "wdisystemhost"
        | "pcasvc"
        | "wisvc"
        | "diagnosticshub.standardcollector.service" => ServiceClassificationRule {
            risk_level: ServiceRiskLevel::Safe,
            category: ServiceCategory::Telemetry,
            is_locked_critical: false,
            protection_reason: None,
        },
        "xblauthmanager" | "xblgamesave" | "xboxgipsvc" | "xboxnetapisvc" => {
            ServiceClassificationRule {
                risk_level: ServiceRiskLevel::Safe,
                category: ServiceCategory::Gaming,
                is_locked_critical: false,
                protection_reason: None,
            }
        }
        "fax" | "phonesvc" | "alljoynrouter" | "ajrouter" => ServiceClassificationRule {
            risk_level: ServiceRiskLevel::Safe,
            category: ServiceCategory::Devices,
            is_locked_critical: false,
            protection_reason: None,
        },
        "remoteregistry" | "workfolderssvc" | "assignedaccessmanagersvc" | "shpamsvc" => {
            ServiceClassificationRule {
                risk_level: ServiceRiskLevel::Safe,
                category: ServiceCategory::Enterprise,
                is_locked_critical: false,
                protection_reason: None,
            }
        }
        "retaildemo"
        | "mapsbroker"
        | "wmpnetworksvc"
        | "sysmain"
        | "trkwks"
        | "lfsvc"
        | "walletservice"
        | "semgrsvc"
        | "naturalauthentication" => ServiceClassificationRule {
            risk_level: ServiceRiskLevel::Safe,
            category: ServiceCategory::Other,
            is_locked_critical: false,
            protection_reason: None,
        },

        // --- COMMON MEDIUM RISK WITH CATEGORY HINTS ---
        "spooler" | "bthserv" | "btagservice" | "printnotify" | "stisvc" | "wiaservc"
        | "cameraserver" | "frameserver" | "tabletinputservice" => ServiceClassificationRule {
            risk_level: ServiceRiskLevel::Medium,
            category: ServiceCategory::Devices,
            is_locked_critical: false,
            protection_reason: None,
        },
        "wbiosrvc" | "bdesvc" | "scardsvr" | "scdeviceenum" | "seclogon" | "certpropsvc" => {
            ServiceClassificationRule {
                risk_level: ServiceRiskLevel::Medium,
                category: ServiceCategory::Security,
                is_locked_critical: false,
                protection_reason: None,
            }
        }
        "termservice" | "sessionenv" | "umrdpservice" | "vmms" | "vmcompute" | "hvhost"
        | "webclient" => ServiceClassificationRule {
            risk_level: ServiceRiskLevel::Medium,
            category: ServiceCategory::Enterprise,
            is_locked_critical: false,
            protection_reason: None,
        },
        "w32time" | "lmhosts" | "ssdpsrv" | "upnphost" | "fdrespub" | "fdphost"
        | "sharedaccess" | "icssvc" => ServiceClassificationRule {
            risk_level: ServiceRiskLevel::Medium,
            category: ServiceCategory::Network,
            is_locked_critical: false,
            protection_reason: None,
        },
        "wsearch" => ServiceClassificationRule {
            risk_level: ServiceRiskLevel::Medium,
            category: ServiceCategory::Core,
            is_locked_critical: false,
            protection_reason: None,
        },
        _ => ServiceClassificationRule {
            risk_level: ServiceRiskLevel::Medium,
            category: ServiceCategory::Other,
            is_locked_critical: false,
            protection_reason: None,
        },
    }
}

/// Recomputes `risk_level`, `category`, `is_locked_critical`, `protection_reason`,
/// and reverse dependency graph (`required_by`) across all services.
/// Resolves SCM group dependencies (`+GroupName`) into member services and
/// automatically upgrades non-critical services depended on by a `Critical` service to `High`.
pub fn reclassify_services(services: &mut [WindowsServiceInfo]) {
    let mut lower_to_canonical: HashMap<String, String> = HashMap::with_capacity(services.len());
    let mut group_to_services: HashMap<String, Vec<String>> = HashMap::new();
    let mut group_lower_to_canonical: HashMap<String, String> = HashMap::new();
    for svc in services.iter() {
        let svc_low = svc.name.to_ascii_lowercase();
        lower_to_canonical.insert(svc_low.clone(), svc.name.clone());
        let g = svc.group.trim();
        if !g.is_empty() {
            let g_low = g.to_ascii_lowercase();
            group_lower_to_canonical
                .entry(g_low.clone())
                .or_insert_with(|| g.to_string());
            group_to_services.entry(g_low).or_default().push(svc_low);
        }
    }

    let mut rev_map: HashMap<String, BTreeSet<String>> = HashMap::new();
    let mut deps_map: HashMap<String, Vec<String>> = HashMap::with_capacity(services.len());

    for svc in services.iter_mut() {
        let rule = classify_service_base(&svc.name);
        svc.risk_level = rule.risk_level;
        svc.category = rule.category;
        svc.is_locked_critical = rule.is_locked_critical;
        svc.protection_reason = rule.protection_reason.map(str::to_string);

        let self_low = svc.name.to_ascii_lowercase();
        let mut norm_deps: Vec<String> = Vec::new();
        let mut seen_deps: HashSet<String> = HashSet::new();
        let mut resolved_deps: Vec<String> = Vec::new();
        let mut seen_resolved: HashSet<String> = HashSet::new();

        for dep in &svc.depends_on {
            let trimmed = dep.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(raw_group) = trimmed.strip_prefix('+') {
                let group_trimmed = raw_group.trim();
                if group_trimmed.is_empty() {
                    continue;
                }
                let group_low = group_trimmed.to_ascii_lowercase();
                if !seen_deps.insert(format!("+{group_low}")) {
                    continue;
                }
                let canonical_group = group_lower_to_canonical
                    .get(&group_low)
                    .map(String::as_str)
                    .unwrap_or(group_trimmed);
                norm_deps.push(format!("+{canonical_group}"));
                if let Some(members) = group_to_services.get(&group_low) {
                    for member_low in members {
                        if member_low == &self_low {
                            continue;
                        }
                        rev_map
                            .entry(member_low.clone())
                            .or_default()
                            .insert(svc.name.clone());
                        if seen_resolved.insert(member_low.clone()) {
                            resolved_deps.push(member_low.clone());
                        }
                    }
                }
            } else {
                let dep_low = trimmed.to_ascii_lowercase();
                if dep_low == self_low || !seen_deps.insert(dep_low.clone()) {
                    continue;
                }
                let canonical_dep = lower_to_canonical
                    .get(&dep_low)
                    .cloned()
                    .unwrap_or_else(|| trimmed.to_string());
                norm_deps.push(canonical_dep);
                if lower_to_canonical.contains_key(&dep_low) {
                    rev_map
                        .entry(dep_low.clone())
                        .or_default()
                        .insert(svc.name.clone());
                    if seen_resolved.insert(dep_low.clone()) {
                        resolved_deps.push(dep_low);
                    }
                }
            }
        }
        svc.depends_on = norm_deps;
        deps_map.insert(self_low, resolved_deps);
    }

    // BFS from every Critical service down `depends_on` (including resolved `+GroupName`) edges
    let mut visited: HashSet<String> = HashSet::new();
    let mut required_by_critical: HashSet<String> = HashSet::new();
    let mut queue: VecDeque<String> = VecDeque::new();
    for svc in services.iter() {
        if svc.is_locked_critical {
            let low = svc.name.to_ascii_lowercase();
            if visited.insert(low.clone()) {
                queue.push_back(low);
            }
        }
    }
    while let Some(cur) = queue.pop_front() {
        if let Some(deps) = deps_map.get(&cur) {
            for dep_low in deps {
                if lower_to_canonical.contains_key(dep_low) && visited.insert(dep_low.clone()) {
                    required_by_critical.insert(dep_low.clone());
                    queue.push_back(dep_low.clone());
                }
            }
        }
    }

    for svc in services.iter_mut() {
        let low = svc.name.to_ascii_lowercase();
        let mut req_list: Vec<String> = rev_map
            .get(&low)
            .map(|s| s.iter().cloned().collect())
            .unwrap_or_default();
        req_list.sort_by_key(|a| a.to_ascii_lowercase());
        svc.required_by = req_list;

        if !svc.is_locked_critical && required_by_critical.contains(&low) {
            if svc.risk_level < ServiceRiskLevel::High {
                svc.risk_level = ServiceRiskLevel::High;
            }
            if svc.protection_reason.is_none() {
                svc.protection_reason = Some("dependency_of_critical".to_string());
            }
        }
    }

    services.sort_by(|a, b| {
        a.display_name
            .to_ascii_lowercase()
            .cmp(&b.display_name.to_ascii_lowercase())
            .then_with(|| {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
            })
    });
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IndirectStringKind {
    Plain(String),
    Resource {
        file_path: String,
        resource_id: u32,
        fallback: Option<String>,
    },
}

fn split_indirect_spec_and_fallback(without_at: &str) -> (&str, Option<&str>) {
    if let Some(after_open) = without_at.strip_prefix('"')
        && let Some(rel_end) = after_open.find('"')
    {
        let after_quote_idx = 1 + rel_end + 1;
        if let Some(semi_rel) = without_at[after_quote_idx..].find(';') {
            let split_idx = after_quote_idx + semi_rel;
            return (&without_at[..split_idx], Some(&without_at[split_idx + 1..]));
        }
        return (without_at, None);
    }

    match without_at.split_once(';') {
        Some((spec, fb)) => (spec, Some(fb)),
        None => (without_at, None),
    }
}

/// Parses a Windows registry indirect resource string such as:
/// - `@%SystemRoot%\system32\spoolsv.exe,-1` -> `Resource`
/// - `@%SystemRoot%\system32\foo.dll,-100;Fallback` -> `Resource { ..., fallback: Some("Fallback") }`
/// - `@acpi.inf,%ACPI.SvcDesc%;Microsoft ACPI Driver` -> `Plain("Microsoft ACPI Driver")`
/// - `Plain text` -> `Plain("Plain text")`
pub fn parse_indirect_string(raw: &str) -> IndirectStringKind {
    let trimmed = raw.trim();
    let Some(without_at) = trimmed.strip_prefix('@') else {
        return IndirectStringKind::Plain(trimmed.to_string());
    };

    let (spec_part, fallback_opt) = split_indirect_spec_and_fallback(without_at);
    let fallback = fallback_opt
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    if let Some((path_part, id_part)) = spec_part.rsplit_once(',') {
        let id_clean = id_part.trim();
        if let Ok(signed_id) = id_clean.parse::<i64>() {
            let abs_id = signed_id.unsigned_abs();
            if abs_id > 0 && abs_id <= u32::MAX as u64 {
                let clean_path = path_part.trim().trim_matches('"').to_string();
                if !clean_path.is_empty() {
                    return IndirectStringKind::Resource {
                        file_path: clean_path,
                        resource_id: abs_id as u32,
                        fallback,
                    };
                }
            }
        }
    }

    if let Some(clean_fallback) = fallback {
        return IndirectStringKind::Plain(clean_fallback);
    }

    IndirectStringKind::Plain(String::new())
}

#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn resolve_image_relative_segments(raw_win_path: &str) -> Option<Vec<String>> {
    let trimmed = raw_win_path.trim().replace('/', "\\");
    if trimmed.is_empty() || trimmed.starts_with("\\\\") {
        return None;
    }

    let lower = trimmed.to_ascii_lowercase();
    let rel = if lower.starts_with("%systemroot%\\") {
        format!("Windows\\{}", &trimmed["%systemroot%\\".len()..])
    } else if lower == "%systemroot%" {
        "Windows".to_string()
    } else if lower.starts_with("\\systemroot\\") {
        format!("Windows\\{}", &trimmed["\\systemroot\\".len()..])
    } else if lower == "\\systemroot" {
        "Windows".to_string()
    } else if lower.starts_with("%windir%\\") {
        format!("Windows\\{}", &trimmed["%windir%\\".len()..])
    } else if lower == "%windir%" {
        "Windows".to_string()
    } else if lower.starts_with("%systemdrive%\\") {
        trimmed["%systemdrive%\\".len()..].to_string()
    } else if lower.starts_with("c:\\") {
        trimmed[3..].to_string()
    } else if trimmed.starts_with('\\') {
        trimmed.trim_start_matches('\\').to_string()
    } else if !trimmed.contains('\\') {
        format!("Windows\\System32\\{trimmed}")
    } else if lower.starts_with("system32\\") || lower.starts_with("syswow64\\") {
        format!("Windows\\{trimmed}")
    } else {
        trimmed
    };

    // Ignore unresolved environment variables, drive letters/ADS, wildcards, and invalid filename chars.
    if rel.contains('%')
        || rel.contains(':')
        || rel
            .chars()
            .any(|c| matches!(c, '<' | '>' | '"' | '|' | '?' | '*') || c.is_control())
    {
        return None;
    }

    let mut stack: Vec<String> = Vec::new();
    for comp in Path::new(&rel).components() {
        match comp {
            Component::Normal(seg) => {
                let s = seg.to_string_lossy().to_string();
                if is_windows_reserved_name(&s) {
                    return None;
                }
                stack.push(s);
            }
            Component::CurDir => {}
            Component::ParentDir => {
                stack.pop()?;
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if stack.is_empty() {
        return None;
    }
    Some(stack)
}

#[cfg(windows)]
mod mui_win32 {
    use super::{IndirectStringKind, parse_indirect_string, resolve_image_relative_segments};
    use crate::fs_utils::is_symlink_or_reparse;
    use std::collections::HashMap;
    use std::ffi::c_void;
    use std::fs;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};

    const LOAD_LIBRARY_AS_DATAFILE: u32 = 0x0000_0002;
    const LOAD_LIBRARY_AS_IMAGE_RESOURCE: u32 = 0x0000_0020;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryExW(
            lpLibFileName: *const u16,
            hFile: *mut c_void,
            dwFlags: u32,
        ) -> *mut c_void;
        fn FreeLibrary(hLibModule: *mut c_void) -> i32;
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn LoadStringW(
            hInstance: *mut c_void,
            uID: u32,
            lpBuffer: *mut u16,
            cchBufferMax: i32,
        ) -> i32;
    }

    struct OwnedHModule(*mut c_void);

    impl Drop for OwnedHModule {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = FreeLibrary(self.0);
                }
            }
        }
    }

    fn path_to_wide_null(path: &Path) -> Vec<u16> {
        path.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    fn is_lang_tag_dir(name: &str) -> bool {
        let Some((lang, rest)) = name.split_once('-') else {
            return false;
        };
        (2..=3).contains(&lang.len())
            && lang.bytes().all(|b| b.is_ascii_alphabetic())
            && !rest.is_empty()
            && rest.len() <= 10
            && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    }

    /// Validates intermediate directories and the target file strictly below `mount_dir`
    /// so symlinks or NTFS junctions cannot escape the mounted image. `mount_dir` itself
    /// is not checked here because active DISM WIM mounts can carry `IO_REPARSE_TAG_WIM`.
    pub(super) fn validate_relative_binary(
        mount_dir: &Path,
        rel_segments: &[String],
    ) -> Option<PathBuf> {
        let (file_seg, dir_segs) = rel_segments.split_last()?;
        let mut cur = mount_dir.to_path_buf();
        for dir_seg in dir_segs {
            cur.push(dir_seg);
            let meta = fs::symlink_metadata(&cur).ok()?;
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return None;
            }
        }
        cur.push(file_seg);
        let meta = fs::symlink_metadata(&cur).ok()?;
        if is_symlink_or_reparse(&meta) || !meta.is_file() {
            return None;
        }
        Some(cur)
    }

    pub(super) fn discover_preferred_langs(
        mount_dir: &Path,
        preferred_lang: Option<&str>,
    ) -> Vec<String> {
        let win_dir = mount_dir.join("Windows");
        let Ok(win_meta) = fs::symlink_metadata(&win_dir) else {
            return Vec::new();
        };
        if is_symlink_or_reparse(&win_meta) || !win_meta.is_dir() {
            return Vec::new();
        }

        let sys32 = win_dir.join("System32");
        let Ok(sys32_meta) = fs::symlink_metadata(&sys32) else {
            return Vec::new();
        };
        if is_symlink_or_reparse(&sys32_meta) || !sys32_meta.is_dir() {
            return Vec::new();
        }

        let mut available: Vec<String> = Vec::new();
        if let Ok(entries) = fs::read_dir(&sys32) {
            for entry in entries.flatten() {
                let Ok(meta) = fs::symlink_metadata(entry.path()) else {
                    continue;
                };
                if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().to_string();
                if is_lang_tag_dir(&name) {
                    available.push(name);
                }
            }
        }
        available.sort_by_key(|a| a.to_ascii_lowercase());

        let mut ordered: Vec<String> = Vec::new();

        if let Some(pref) = preferred_lang.map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(found) = available.iter().find(|l| l.eq_ignore_ascii_case(pref)) {
                ordered.push(found.clone());
            }
            if let Some((short, _)) = pref.split_once('-') {
                for l in &available {
                    if l.to_ascii_lowercase()
                        .starts_with(&format!("{}-", short.to_ascii_lowercase()))
                        && !ordered.iter().any(|x| x.eq_ignore_ascii_case(l))
                    {
                        ordered.push(l.clone());
                    }
                }
            }
        }
        if let Some(found) = available.iter().find(|l| l.eq_ignore_ascii_case("en-US"))
            && !ordered.iter().any(|x| x.eq_ignore_ascii_case(found))
        {
            ordered.push(found.clone());
        }
        for l in available {
            if !ordered.iter().any(|x| x.eq_ignore_ascii_case(&l)) {
                ordered.push(l);
            }
        }
        ordered
    }

    pub struct MuiResolver {
        mount_dir: PathBuf,
        preferred_langs: Vec<String>,
        modules: HashMap<String, Option<OwnedHModule>>,
    }

    impl MuiResolver {
        pub fn new(mount_dir: &Path, preferred_lang: Option<&str>) -> Self {
            let preferred_langs = discover_preferred_langs(mount_dir, preferred_lang);
            Self {
                mount_dir: mount_dir.to_path_buf(),
                preferred_langs,
                modules: HashMap::new(),
            }
        }

        #[cfg(test)]
        pub(super) fn cached_module_count(&self) -> usize {
            self.modules.len()
        }

        fn load_string_from_relative(
            mount_dir: &Path,
            modules: &mut HashMap<String, Option<OwnedHModule>>,
            rel_segments: &[String],
            resource_id: u32,
        ) -> Option<String> {
            let cache_key = rel_segments.join("\\").to_lowercase();
            if !modules.contains_key(&cache_key) {
                let loaded =
                    if let Some(safe_path) = validate_relative_binary(mount_dir, rel_segments) {
                        let wide = path_to_wide_null(&safe_path);
                        let handle = unsafe {
                            LoadLibraryExW(
                                wide.as_ptr(),
                                std::ptr::null_mut(),
                                LOAD_LIBRARY_AS_DATAFILE | LOAD_LIBRARY_AS_IMAGE_RESOURCE,
                            )
                        };
                        if handle.is_null() {
                            None
                        } else {
                            Some(OwnedHModule(handle))
                        }
                    } else {
                        None
                    };
                modules.insert(cache_key.clone(), loaded);
            }

            let handle = modules.get(&cache_key)?.as_ref()?.0;
            let mut buf = vec![0u16; 2048];
            let len =
                unsafe { LoadStringW(handle, resource_id, buf.as_mut_ptr(), buf.len() as i32) };
            if len <= 0 {
                return None;
            }
            if len as usize + 1 >= buf.len() {
                buf.resize(8192, 0);
                let len2 =
                    unsafe { LoadStringW(handle, resource_id, buf.as_mut_ptr(), buf.len() as i32) };
                if len2 <= 0 {
                    return None;
                }
                return Some(String::from_utf16_lossy(&buf[..len2 as usize]));
            }
            Some(String::from_utf16_lossy(&buf[..len as usize]))
        }

        pub fn resolve(&mut self, raw: &str) -> Option<String> {
            match parse_indirect_string(raw) {
                IndirectStringKind::Plain(s) => {
                    if s.is_empty() {
                        None
                    } else {
                        Some(s)
                    }
                }
                IndirectStringKind::Resource {
                    file_path,
                    resource_id,
                    fallback,
                } => {
                    if let Some(segments) = resolve_image_relative_segments(&file_path) {
                        if let Some((file_name, parent_segs)) = segments.split_last() {
                            let mui_name = format!("{file_name}.mui");
                            for lang in &self.preferred_langs {
                                let mut mui_segments = Vec::with_capacity(parent_segs.len() + 2);
                                mui_segments.extend(parent_segs.iter().cloned());
                                mui_segments.push(lang.clone());
                                mui_segments.push(mui_name.clone());
                                if let Some(text) = Self::load_string_from_relative(
                                    &self.mount_dir,
                                    &mut self.modules,
                                    &mui_segments,
                                    resource_id,
                                ) && !text.trim().is_empty()
                                {
                                    return Some(text.trim().to_string());
                                }
                            }
                        }
                        if let Some(text) = Self::load_string_from_relative(
                            &self.mount_dir,
                            &mut self.modules,
                            &segments,
                            resource_id,
                        ) && !text.trim().is_empty()
                        {
                            return Some(text.trim().to_string());
                        }
                    }
                    fallback.filter(|s| !s.is_empty())
                }
            }
        }
    }
}

#[cfg(not(windows))]
mod mui_win32 {
    use super::{IndirectStringKind, parse_indirect_string};
    use std::path::Path;

    pub struct MuiResolver;

    impl MuiResolver {
        pub fn new(_mount_dir: &Path, _preferred_lang: Option<&str>) -> Self {
            Self
        }

        pub fn resolve(&mut self, raw: &str) -> Option<String> {
            match parse_indirect_string(raw) {
                IndirectStringKind::Plain(s) if !s.is_empty() => Some(s),
                IndirectStringKind::Resource { fallback, .. } => fallback.filter(|s| !s.is_empty()),
                _ => None,
            }
        }
    }
}

/// Converts raw offline registry service records into classified, MUI-resolved `WindowsServiceInfo` items.
pub fn build_services_from_raw(
    mount_dir: &Path,
    raw_services: Vec<RawOfflineService>,
    preferred_lang: Option<&str>,
) -> Vec<WindowsServiceInfo> {
    let mut resolver = mui_win32::MuiResolver::new(mount_dir, preferred_lang);
    let mut out = Vec::with_capacity(raw_services.len());

    for raw in raw_services {
        if !is_manageable_win32_service_type(raw.service_type) {
            continue;
        }
        let Some(start_type) =
            ServiceStartType::from_registry_values(raw.start, raw.delayed_autostart)
        else {
            continue;
        };

        let display_name = raw
            .display_name
            .as_deref()
            .and_then(|s| resolver.resolve(s))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| raw.name.clone());

        let description = raw
            .description
            .as_deref()
            .and_then(|s| resolver.resolve(s))
            .unwrap_or_default();

        let rule = classify_service_base(&raw.name);

        out.push(WindowsServiceInfo {
            name: raw.name,
            display_name,
            description,
            start_type,
            service_type: raw.service_type,
            is_per_user_template: (raw.service_type & 0x40) != 0,
            has_trigger_start: raw.has_trigger_start,
            group: raw.group.unwrap_or_default(),
            depends_on: raw.depends_on,
            required_by: Vec::new(),
            risk_level: rule.risk_level,
            category: rule.category,
            is_locked_critical: rule.is_locked_critical,
            protection_reason: rule.protection_reason.map(str::to_string),
        });
    }

    drop(resolver);
    reclassify_services(&mut out);
    out
}

/// Validates that a Windows service key name is a safe single registry subkey segment.
pub fn is_valid_service_name(name: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.len() > 256 || trimmed == "." || trimmed == ".." {
        return false;
    }
    if name != trimmed {
        return false;
    }
    !trimmed
        .chars()
        .any(|c| c == '\\' || c == '/' || c == '\0' || c.is_control())
}

pub fn validate_services_plan(plan: &ServicesBuildPlan) -> CoreResult<()> {
    let mut seen: BTreeMap<String, String> = BTreeMap::new();
    for item in &plan.changes {
        if !is_valid_service_name(&item.name) {
            return Err(ApiError::new(
                ErrorCode::ServiceInvalidName,
                format!("Invalid service name '{}'.", item.name),
            )
            .with_param("name", &item.name));
        }
        let low = item.name.to_ascii_lowercase();
        if seen.contains_key(&low) {
            return Err(ApiError::new(
                ErrorCode::ServiceDuplicateEntry,
                format!("Duplicate service entry '{}' in services plan.", item.name),
            )
            .with_param("name", &item.name));
        }
        seen.insert(low, item.name.clone());

        if item.start_type == ServiceStartType::Disabled {
            let rule = classify_service_base(&item.name);
            if rule.is_locked_critical {
                return Err(ApiError::new(
                    ErrorCode::ServiceCriticalLocked,
                    format!(
                        "Critical system service '{}' cannot be disabled.",
                        item.name
                    ),
                )
                .with_param("name", &item.name));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn filters_win32_services_and_excludes_drivers_and_instances() {
        assert!(is_manageable_win32_service_type(0x10)); // SERVICE_WIN32_OWN_PROCESS
        assert!(is_manageable_win32_service_type(0x20)); // SERVICE_WIN32_SHARE_PROCESS
        assert!(is_manageable_win32_service_type(0x50)); // UserOwnProcess template
        assert!(is_manageable_win32_service_type(0x60)); // UserShareProcess template
        assert!(is_manageable_win32_service_type(0x110)); // Interactive own process

        assert!(!is_manageable_win32_service_type(0x01)); // Kernel driver
        assert!(!is_manageable_win32_service_type(0x02)); // FS driver
        assert!(!is_manageable_win32_service_type(0x08)); // Recognizer driver
        assert!(!is_manageable_win32_service_type(0xD0)); // Per-user runtime instance (0x50 | 0x80)
        assert!(!is_manageable_win32_service_type(0xE0)); // Per-user runtime instance (0x60 | 0x80)
        assert!(!is_manageable_win32_service_type(0x00));
    }

    #[test]
    fn maps_start_and_delayed_autostart_roundtrip() {
        assert_eq!(
            ServiceStartType::from_registry_values(2, None),
            Some(ServiceStartType::Automatic)
        );
        assert_eq!(
            ServiceStartType::from_registry_values(2, Some(0)),
            Some(ServiceStartType::Automatic)
        );
        assert_eq!(
            ServiceStartType::from_registry_values(2, Some(1)),
            Some(ServiceStartType::DelayedAuto)
        );
        // Stale DelayedAutostart=1 on Manual/Disabled must still report Manual/Disabled
        assert_eq!(
            ServiceStartType::from_registry_values(3, Some(1)),
            Some(ServiceStartType::Manual)
        );
        assert_eq!(
            ServiceStartType::from_registry_values(4, Some(1)),
            Some(ServiceStartType::Disabled)
        );
        assert_eq!(ServiceStartType::from_registry_values(0, None), None);
        assert_eq!(ServiceStartType::from_registry_values(1, None), None);

        assert_eq!(ServiceStartType::Automatic.to_registry_values(), (2, false));
        assert_eq!(
            ServiceStartType::DelayedAuto.to_registry_values(),
            (2, true)
        );
        assert_eq!(ServiceStartType::Manual.to_registry_values(), (3, false));
        assert_eq!(ServiceStartType::Disabled.to_registry_values(), (4, false));
    }

    #[test]
    fn parses_indirect_and_inf_fallback_strings() {
        assert_eq!(
            parse_indirect_string("Plain Display Name"),
            IndirectStringKind::Plain("Plain Display Name".to_string())
        );
        assert_eq!(
            parse_indirect_string("@1394.inf,%PCI\\CC_0C0010.DeviceDesc%;1394 OHCI Controller"),
            IndirectStringKind::Plain("1394 OHCI Controller".to_string())
        );
        assert_eq!(
            parse_indirect_string(r"@%SystemRoot%\system32\AarSvc.dll,-100"),
            IndirectStringKind::Resource {
                file_path: r"%SystemRoot%\system32\AarSvc.dll".to_string(),
                resource_id: 100,
                fallback: None,
            }
        );
        assert_eq!(
            parse_indirect_string(r#"@"%SystemRoot%\system32\spoolsv.exe",-2"#),
            IndirectStringKind::Resource {
                file_path: r"%SystemRoot%\system32\spoolsv.exe".to_string(),
                resource_id: 2,
                fallback: None,
            }
        );
    }

    #[test]
    fn parse_indirect_string_prioritizes_numeric_id_over_semicolon_fallback() {
        assert_eq!(
            parse_indirect_string(r"@%SystemRoot%\system32\foo.dll,-100;English Fallback"),
            IndirectStringKind::Resource {
                file_path: r"%SystemRoot%\system32\foo.dll".to_string(),
                resource_id: 100,
                fallback: Some("English Fallback".to_string()),
            }
        );
        assert_eq!(
            parse_indirect_string(r"@%SystemRoot%\system32\foo.dll,-100;Service, Inc. Helper"),
            IndirectStringKind::Resource {
                file_path: r"%SystemRoot%\system32\foo.dll".to_string(),
                resource_id: 100,
                fallback: Some("Service, Inc. Helper".to_string()),
            }
        );
        assert_eq!(
            parse_indirect_string(r#"@"%SystemRoot%\a;b\foo.dll",-2;Quoted Path"#),
            IndirectStringKind::Resource {
                file_path: r"%SystemRoot%\a;b\foo.dll".to_string(),
                resource_id: 2,
                fallback: Some("Quoted Path".to_string()),
            }
        );
        assert_eq!(
            parse_indirect_string(r"@\SystemRoot\system32\bar.dll,-50"),
            IndirectStringKind::Resource {
                file_path: r"\SystemRoot\system32\bar.dll".to_string(),
                resource_id: 50,
                fallback: None,
            }
        );
        assert_eq!(
            parse_indirect_string("@acpi.inf,%ACPI.SvcDesc%;"),
            IndirectStringKind::Plain(String::new())
        );

        let mut resolver = mui_win32::MuiResolver::new(&PathBuf::from(r"C:\nonexistent"), None);
        assert_eq!(
            resolver.resolve(r"@%SystemRoot%\system32\missing.dll,-100;Fallback Name"),
            Some("Fallback Name".to_string())
        );
    }

    #[test]
    fn resolves_image_relative_segments_including_systemroot_and_blocks_unsafe_paths() {
        let segs = |raw: &str| resolve_image_relative_segments(raw);

        assert_eq!(
            segs(r"\SystemRoot\System32\foo.dll"),
            Some(vec![
                "Windows".to_string(),
                "System32".to_string(),
                "foo.dll".to_string()
            ])
        );
        assert_eq!(
            segs(r"\systemroot\system32\foo.dll"),
            Some(vec![
                "Windows".to_string(),
                "system32".to_string(),
                "foo.dll".to_string()
            ])
        );
        assert_eq!(
            segs("/SystemRoot/System32/foo.dll"),
            Some(vec![
                "Windows".to_string(),
                "System32".to_string(),
                "foo.dll".to_string()
            ])
        );
        assert_eq!(
            segs(r"%SystemRoot%\system32\foo.dll"),
            Some(vec![
                "Windows".to_string(),
                "system32".to_string(),
                "foo.dll".to_string()
            ])
        );
        assert_eq!(
            segs(r"%windir%\System32\foo.dll"),
            Some(vec![
                "Windows".to_string(),
                "System32".to_string(),
                "foo.dll".to_string()
            ])
        );
        assert_eq!(
            segs(r"%SystemDrive%\Windows\System32\foo.dll"),
            Some(vec![
                "Windows".to_string(),
                "System32".to_string(),
                "foo.dll".to_string()
            ])
        );
        assert_eq!(
            segs(r"C:\Windows\System32\foo.dll"),
            Some(vec![
                "Windows".to_string(),
                "System32".to_string(),
                "foo.dll".to_string()
            ])
        );
        assert_eq!(
            segs("foo.dll"),
            Some(vec![
                "Windows".to_string(),
                "System32".to_string(),
                "foo.dll".to_string()
            ])
        );
        assert_eq!(
            segs(r"system32\foo.dll"),
            Some(vec![
                "Windows".to_string(),
                "system32".to_string(),
                "foo.dll".to_string()
            ])
        );
        assert_eq!(
            segs(r"syswow64\bar.dll"),
            Some(vec![
                "Windows".to_string(),
                "syswow64".to_string(),
                "bar.dll".to_string()
            ])
        );

        for bad in [
            "",
            "   ",
            r"\\server\share\foo.dll",
            r"\\SystemRoot\System32\foo.dll",
            r"\SystemRoot\..\..\escape.dll",
            r"%ProgramFiles%\app\foo.dll",
            r"\??\C:\Windows\System32\foo.dll",
            r"%SystemRoot%\System32\foo.dll:ads",
            r"%SystemRoot%\System32\foo*.dll",
            r"%SystemRoot%\System32\CON",
            r"%SystemRoot%\System32\NUL.dll",
        ] {
            assert_eq!(segs(bad), None, "expected None for unsafe path '{bad}'");
        }
    }

    #[cfg(windows)]
    #[test]
    fn mui_resolver_rejects_junctions_and_deduplicates_cache_case_insensitively() {
        use std::fs;
        use std::time::{SystemTime, UNIX_EPOCH};

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!(
            "isocraft_mui_junction_test_{}_{nanos}",
            std::process::id()
        ));
        let mount = base.join("mount");
        let sys32 = mount.join("Windows").join("System32");
        let outside = base.join("outside");
        let outside_lang = base.join("outside_lang");
        fs::create_dir_all(&sys32).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::create_dir_all(&outside_lang).unwrap();

        let regular_dll = sys32.join("regular.dll");
        fs::write(&regular_dll, b"not-a-pe").unwrap();
        let outside_mui = outside_lang.join("regular.dll.mui");
        fs::write(&outside_mui, b"outside").unwrap();
        let outside_dll = outside.join("escaped.dll");
        fs::write(&outside_dll, b"outside").unwrap();

        let lang_junction = sys32.join("en-US");
        let mk_lang = std::process::Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                &lang_junction.to_string_lossy(),
                &outside_lang.to_string_lossy(),
            ])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);

        if mk_lang {
            let langs = mui_win32::discover_preferred_langs(&mount, Some("en-US"));
            assert!(
                !langs.iter().any(|l| l.eq_ignore_ascii_case("en-US")),
                "junction language dir must be skipped, got {langs:?}"
            );
            assert!(
                mui_win32::validate_relative_binary(
                    &mount,
                    &[
                        "Windows".to_string(),
                        "System32".to_string(),
                        "en-US".to_string(),
                        "regular.dll.mui".to_string()
                    ]
                )
                .is_none()
            );
            let _ = fs::remove_dir(&lang_junction);
        }

        // Valid regular binary inside mount passes validation
        assert_eq!(
            mui_win32::validate_relative_binary(
                &mount,
                &[
                    "Windows".to_string(),
                    "System32".to_string(),
                    "regular.dll".to_string()
                ]
            ),
            Some(regular_dll.clone())
        );

        // File symlink check (when developer mode / privilege allows creating file symlinks)
        let linked_dll = sys32.join("linked.dll");
        if std::os::windows::fs::symlink_file(&outside_dll, &linked_dll).is_ok() {
            assert!(
                mui_win32::validate_relative_binary(
                    &mount,
                    &[
                        "Windows".to_string(),
                        "System32".to_string(),
                        "linked.dll".to_string()
                    ]
                )
                .is_none()
            );
            let _ = fs::remove_file(&linked_dll);
        }

        // Lowercase module cache deduplication
        let mut resolver = mui_win32::MuiResolver::new(&mount, None);
        assert_eq!(
            resolver.resolve(r"@%SystemRoot%\System32\missing.dll,-1"),
            None
        );
        assert_eq!(resolver.cached_module_count(), 1);
        assert_eq!(
            resolver.resolve(r"@%SystemRoot%\system32\MISSING.DLL,-2"),
            None
        );
        assert_eq!(resolver.cached_module_count(), 1);

        // Junction replacing Windows\System32 blocks both lang discovery and binary validation
        let sys32_backup = mount.join("Windows").join("System32_real");
        fs::rename(&sys32, &sys32_backup).unwrap();
        let mk_sys32 = std::process::Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                &sys32.to_string_lossy(),
                &outside.to_string_lossy(),
            ])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if mk_sys32 {
            assert!(mui_win32::discover_preferred_langs(&mount, Some("en-US")).is_empty());
            assert!(
                mui_win32::validate_relative_binary(
                    &mount,
                    &[
                        "Windows".to_string(),
                        "System32".to_string(),
                        "escaped.dll".to_string()
                    ]
                )
                .is_none()
            );
            let _ = fs::remove_dir(&sys32);
        }

        let _ = fs::remove_dir_all(&base);
    }

    fn make_test_service(name: &str, group: &str, depends_on: &[&str]) -> WindowsServiceInfo {
        let rule = classify_service_base(name);
        WindowsServiceInfo {
            name: name.to_string(),
            display_name: name.to_string(),
            description: String::new(),
            start_type: ServiceStartType::Manual,
            service_type: 0x10,
            is_per_user_template: false,
            has_trigger_start: false,
            group: group.to_string(),
            depends_on: depends_on.iter().map(|s| s.to_string()).collect(),
            required_by: Vec::new(),
            risk_level: rule.risk_level,
            category: rule.category,
            is_locked_critical: rule.is_locked_critical,
            protection_reason: rule.protection_reason.map(str::to_string),
        }
    }

    #[test]
    fn reclassify_services_resolves_group_dependencies_transitively_and_idempotently() {
        let mut services = vec![
            // Critical service depends on +groupa (case-insensitive) and unknown driver group +TDI
            make_test_service(
                "RpcSs",
                "COM Infrastructure",
                &["+groupa", "+GroupA", "+TDI", "+", ""],
            ),
            // Member of GroupA, depends on +GroupB
            make_test_service("SvcA", "GroupA", &["+GroupB"]),
            // Member of GroupB, depends on SvcC directly
            make_test_service("SvcB", "GroupB", &["SvcC"]),
            // Leaf service reached transitively through GroupA -> GroupB -> SvcC
            make_test_service("SvcC", "", &[]),
            // Non-critical service depending on +HelperGroup
            make_test_service("SvcD", "", &["+HelperGroup"]),
            make_test_service("SvcHelper", "HelperGroup", &[]),
            // Self-group dependency must not add self to required_by
            make_test_service("SvcSelf", "SelfGroup", &["+SelfGroup"]),
            // Cycle between groups (+CycleA <-> +CycleB)
            make_test_service("SvcCycle1", "CycleA", &["+CycleB"]),
            make_test_service("SvcCycle2", "CycleB", &["+CycleA"]),
            // Name collision: service named "Shared" vs group named "Shared"
            make_test_service("Shared", "", &[]),
            make_test_service("SharedGroupMember", "Shared", &[]),
            make_test_service("SharedConsumer", "", &["+Shared"]),
        ];

        reclassify_services(&mut services);

        let find = |n: &str| services.iter().find(|s| s.name == n).unwrap();

        let rpcss = find("RpcSs");
        assert_eq!(rpcss.depends_on, vec!["+GroupA", "+TDI"]);

        for n in ["SvcA", "SvcB", "SvcC"] {
            let svc = find(n);
            assert_eq!(
                svc.risk_level,
                ServiceRiskLevel::High,
                "expected '{n}' to be upgraded to High"
            );
            assert_eq!(
                svc.protection_reason.as_deref(),
                Some("dependency_of_critical"),
                "expected '{n}' to have dependency_of_critical reason"
            );
        }
        assert_eq!(find("SvcA").required_by, vec!["RpcSs"]);
        assert_eq!(find("SvcB").required_by, vec!["SvcA"]);
        assert_eq!(find("SvcC").required_by, vec!["SvcB"]);

        // Non-critical group dependency populates required_by without upgrading risk
        let helper = find("SvcHelper");
        assert_eq!(helper.required_by, vec!["SvcD"]);
        assert_eq!(helper.risk_level, ServiceRiskLevel::Medium);
        assert_eq!(helper.protection_reason, None);

        // Self-group dependency does not self-reference
        assert!(find("SvcSelf").required_by.is_empty());

        // Cycle resolved cleanly without infinite loop
        assert_eq!(find("SvcCycle1").required_by, vec!["SvcCycle2"]);
        assert_eq!(find("SvcCycle2").required_by, vec!["SvcCycle1"]);
        assert_eq!(find("SvcCycle1").risk_level, ServiceRiskLevel::Medium);

        // +Shared targets group member, NOT unrelated service named "Shared"
        assert!(find("Shared").required_by.is_empty());
        assert_eq!(
            find("SharedGroupMember").required_by,
            vec!["SharedConsumer"]
        );

        // Idempotency across repeated reclassify_services calls (e.g., catalog cache reload)
        type ServiceSnapshot = (
            String,
            Vec<String>,
            Vec<String>,
            ServiceRiskLevel,
            Option<String>,
        );
        let capture_snapshot = |items: &[WindowsServiceInfo]| -> Vec<ServiceSnapshot> {
            items
                .iter()
                .map(|s| {
                    (
                        s.name.clone(),
                        s.depends_on.clone(),
                        s.required_by.clone(),
                        s.risk_level,
                        s.protection_reason.clone(),
                    )
                })
                .collect()
        };

        let snapshot = capture_snapshot(&services);
        reclassify_services(&mut services);
        let after = capture_snapshot(&services);
        assert_eq!(snapshot, after);
    }

    #[test]
    fn builds_reverse_dependencies_and_upgrades_critical_dependency_risk() {
        let raw = vec![
            RawOfflineService {
                name: "RpcSs".to_string(),
                service_type: 0x20,
                start: 2,
                delayed_autostart: None,
                display_name: Some("Remote Procedure Call".to_string()),
                description: None,
                group: None,
                depends_on: vec!["DcomLaunch".to_string(), "CustomHelperSvc".to_string()],
                has_trigger_start: false,
            },
            RawOfflineService {
                name: "DcomLaunch".to_string(),
                service_type: 0x20,
                start: 2,
                delayed_autostart: None,
                display_name: Some("DCOM Server Process Launcher".to_string()),
                description: None,
                group: None,
                depends_on: vec![],
                has_trigger_start: false,
            },
            RawOfflineService {
                name: "CustomHelperSvc".to_string(),
                service_type: 0x10,
                start: 3,
                delayed_autostart: None,
                display_name: Some("Custom Helper".to_string()),
                description: None,
                group: None,
                depends_on: vec![],
                has_trigger_start: true,
            },
            RawOfflineService {
                name: "DiagTrack".to_string(),
                service_type: 0x10,
                start: 2,
                delayed_autostart: None,
                display_name: Some("@%SystemRoot%\\system32\\diagtrack.dll,-3001".to_string()),
                description: None,
                group: None,
                depends_on: vec![],
                has_trigger_start: false,
            },
            RawOfflineService {
                name: "disk".to_string(),
                service_type: 0x01, // driver, must be filtered out
                start: 0,
                delayed_autostart: None,
                display_name: Some("Disk Driver".to_string()),
                description: None,
                group: None,
                depends_on: vec![],
                has_trigger_start: false,
            },
        ];

        let services = build_services_from_raw(&PathBuf::from(r"C:\nonexistent"), raw, None);
        assert_eq!(services.len(), 4);

        let helper = services
            .iter()
            .find(|s| s.name == "CustomHelperSvc")
            .unwrap();
        assert_eq!(helper.required_by, vec!["RpcSs".to_string()]);
        assert_eq!(helper.risk_level, ServiceRiskLevel::High);
        assert_eq!(
            helper.protection_reason.as_deref(),
            Some("dependency_of_critical")
        );
        assert!(helper.has_trigger_start);

        // Unresolved indirect DisplayName falls back cleanly to service key name
        let diag = services.iter().find(|s| s.name == "DiagTrack").unwrap();
        assert_eq!(diag.display_name, "DiagTrack");
        assert_eq!(diag.risk_level, ServiceRiskLevel::Safe);
    }

    #[test]
    fn validates_services_plan_strictly() {
        let valid = ServicesBuildPlan {
            changes: vec![
                ServiceStartChange {
                    name: "DiagTrack".to_string(),
                    start_type: ServiceStartType::Disabled,
                },
                ServiceStartChange {
                    name: "RpcSs".to_string(),
                    start_type: ServiceStartType::Automatic,
                },
            ],
        };
        assert!(validate_services_plan(&valid).is_ok());

        let locked_err = validate_services_plan(&ServicesBuildPlan {
            changes: vec![ServiceStartChange {
                name: "rpcss".to_string(),
                start_type: ServiceStartType::Disabled,
            }],
        })
        .unwrap_err();
        assert_eq!(locked_err.code, ErrorCode::ServiceCriticalLocked);

        let dup_err = validate_services_plan(&ServicesBuildPlan {
            changes: vec![
                ServiceStartChange {
                    name: "DiagTrack".to_string(),
                    start_type: ServiceStartType::Disabled,
                },
                ServiceStartChange {
                    name: "diagtrack".to_string(),
                    start_type: ServiceStartType::Manual,
                },
            ],
        })
        .unwrap_err();
        assert_eq!(dup_err.code, ErrorCode::ServiceDuplicateEntry);

        for bad in ["", "..", "a\\b", "a/b", " spaced "] {
            let err = validate_services_plan(&ServicesBuildPlan {
                changes: vec![ServiceStartChange {
                    name: bad.to_string(),
                    start_type: ServiceStartType::Manual,
                }],
            })
            .unwrap_err();
            assert_eq!(err.code, ErrorCode::ServiceInvalidName);
        }
    }
}
