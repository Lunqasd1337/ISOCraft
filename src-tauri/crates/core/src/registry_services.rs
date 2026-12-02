use crate::error::{ApiError, CoreResult};
use crate::fs_utils::is_symlink_or_reparse;
use crate::services::{RawOfflineService, ServiceApplyReport, ServiceStartChange};
use std::path::Path;

#[cfg(any(windows, test))]
pub(crate) fn make_temp_system_filename(nonce: &str) -> String {
    format!("temp_SYSTEM_{nonce}")
}

pub(crate) fn is_temp_system_artifact_name(file_name: &str) -> bool {
    let lower = file_name.to_ascii_lowercase();
    lower.starts_with("temp_system") || lower.ends_with(".blf") || lower.ends_with(".regtrans-ms")
}

fn clear_file_attributes_for_delete(path: &Path) {
    #[cfg(windows)]
    {
        use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_NORMAL, SetFileAttributesW};
        use windows::core::PCWSTR;

        let wide: Vec<u16> = path
            .as_os_str()
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        if unsafe { SetFileAttributesW(PCWSTR(wide.as_ptr()), FILE_ATTRIBUTE_NORMAL) }.is_ok() {
            return;
        }
    }
    #[allow(clippy::permissions_set_readonly_false)]
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        let mut perms = meta.permissions();
        if perms.readonly() {
            perms.set_readonly(false);
            let _ = std::fs::set_permissions(path, perms);
        }
    }
}

pub(crate) fn cleanup_temp_system_hive_files(inspect_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(inspect_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if is_symlink_or_reparse(&meta) || !meta.is_file() {
            continue;
        }
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if is_temp_system_artifact_name(&name_str) {
            clear_file_attributes_for_delete(&path);
            let _ = std::fs::remove_file(&path);
        }
    }
}

#[cfg(windows)]
struct TempSystemHiveCleanup<'a>(&'a Path);

#[cfg(windows)]
impl Drop for TempSystemHiveCleanup<'_> {
    fn drop(&mut self) {
        cleanup_temp_system_hive_files(self.0);
    }
}

#[cfg(windows)]
mod win32_impl {
    use super::*;
    use crate::reg_parser::{OfflineHive, decode_utf16le_multi};
    use crate::registry::win32_impl::{
        LoadedHiveSession, OwnedHKey, REG_OPTION_OPEN_LINK, enable_backup_restore_privileges,
        enum_subkeys, open_single_segment_no_link, open_subkey_no_links,
        read_current_control_set_name, to_wide_null,
    };
    use crate::registry::{combine_apply_and_unload, next_hive_nonce};
    use crate::services::{
        ServiceStartType, ServicesBuildPlan, is_manageable_win32_service_type,
        validate_services_plan,
    };
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows::Win32::System::Registry::{
        HKEY, KEY_ENUMERATE_SUB_KEYS, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_DWORD, REG_EXPAND_SZ,
        REG_MULTI_SZ, REG_OPTION_BACKUP_RESTORE, REG_SAM_FLAGS, REG_SZ, REG_VALUE_TYPE,
        RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    };
    use windows::core::PCWSTR;

    fn query_dword_value(hkey: HKEY, name: &str) -> Option<u32> {
        let val_w = to_wide_null(name);
        let mut reg_type = REG_VALUE_TYPE(0);
        let mut buf = [0u8; 4];
        let mut size = 4u32;
        let qerr = unsafe {
            RegQueryValueExW(
                hkey,
                PCWSTR(val_w.as_ptr()),
                None,
                Some(&mut reg_type),
                Some(buf.as_mut_ptr()),
                Some(&mut size),
            )
        };
        if qerr == ERROR_SUCCESS && reg_type == REG_DWORD && size == 4 {
            Some(u32::from_le_bytes(buf))
        } else {
            None
        }
    }

    fn query_raw_value_bytes(hkey: HKEY, name: &str) -> Option<(REG_VALUE_TYPE, Vec<u8>)> {
        const MAX_SERVICE_VAL_BYTES: u32 = 256 * 1024;
        let val_w = to_wide_null(name);
        let mut reg_type = REG_VALUE_TYPE(0);
        let mut size = 0u32;
        let qerr = unsafe {
            RegQueryValueExW(
                hkey,
                PCWSTR(val_w.as_ptr()),
                None,
                Some(&mut reg_type),
                None,
                Some(&mut size),
            )
        };
        if qerr != ERROR_SUCCESS || size == 0 || size > MAX_SERVICE_VAL_BYTES {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        let mut actual_size = size;
        let qerr2 = unsafe {
            RegQueryValueExW(
                hkey,
                PCWSTR(val_w.as_ptr()),
                None,
                Some(&mut reg_type),
                Some(buf.as_mut_ptr()),
                Some(&mut actual_size),
            )
        };
        if qerr2 != ERROR_SUCCESS {
            return None;
        }
        buf.truncate(actual_size as usize);
        Some((reg_type, buf))
    }

    fn query_string_value(hkey: HKEY, name: &str) -> Option<String> {
        let (reg_type, bytes) = query_raw_value_bytes(hkey, name)?;
        if reg_type != REG_SZ && reg_type != REG_EXPAND_SZ {
            return None;
        }
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| u16::from_le_bytes(c))
            .take_while(|&u| u != 0)
            .collect();
        let s = String::from_utf16_lossy(&units).trim().to_string();
        if s.is_empty() { None } else { Some(s) }
    }

    fn query_multi_sz_value(hkey: HKEY, name: &str) -> Vec<String> {
        let Some((reg_type, bytes)) = query_raw_value_bytes(hkey, name) else {
            return Vec::new();
        };
        if reg_type != REG_MULTI_SZ && reg_type != REG_SZ {
            return Vec::new();
        }
        if reg_type == REG_SZ {
            let units: Vec<u16> = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&c| u16::from_le_bytes(c))
                .take_while(|&u| u != 0)
                .collect();
            let s = String::from_utf16_lossy(&units).trim().to_string();
            return if s.is_empty() { Vec::new() } else { vec![s] };
        }
        decode_utf16le_multi(&bytes)
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect()
    }

    fn has_subkey(parent: HKEY, name: &str) -> bool {
        let sub_w = to_wide_null(name);
        let mut raw = HKEY::default();
        let err = unsafe {
            RegOpenKeyExW(
                parent,
                PCWSTR(sub_w.as_ptr()),
                Some(REG_OPTION_BACKUP_RESTORE.0 | REG_OPTION_OPEN_LINK),
                KEY_QUERY_VALUE,
                &mut raw,
            )
        };
        if err == ERROR_SUCCESS && !raw.is_invalid() {
            let _owned = OwnedHKey(raw);
            true
        } else {
            false
        }
    }

    /// Reads Win32 services from a read-only mounted WIM by copying `SYSTEM` (+ logs)
    /// into `inspect_dir`, clearing attributes, and loading it temporarily with `SeBackupPrivilege`.
    pub fn read_offline_services_from_mount<F, C>(
        mount_dir: &Path,
        inspect_dir: &Path,
        workspace_dir: &Path,
        is_cancelled: C,
        mut on_log: F,
    ) -> CoreResult<Vec<RawOfflineService>>
    where
        F: FnMut(&str),
        C: Fn() -> bool,
    {
        let src_system = mount_dir.join(OfflineHive::System.relative_hive_path());
        if !src_system.is_file() {
            return Err(ApiError::unknown(format!(
                "Offline registry hive file missing: {}",
                src_system.display()
            )));
        }

        std::fs::create_dir_all(inspect_dir)
            .map_err(|e| ApiError::unknown(format!("Failed creating inspect dir: {e}")))?;
        cleanup_temp_system_hive_files(inspect_dir);
        let _cleanup_guard = TempSystemHiveCleanup(inspect_dir);

        let hive_nonce = next_hive_nonce();
        let temp_base = make_temp_system_filename(&hive_nonce);
        let dst_system = inspect_dir.join(&temp_base);
        std::fs::copy(&src_system, &dst_system).map_err(|e| {
            ApiError::unknown(format!("Failed copying SYSTEM hive for inspection: {e}"))
        })?;
        clear_file_attributes_for_delete(&dst_system);

        for log_ext in ["LOG1", "LOG2"] {
            let src_log = mount_dir.join(format!(
                "{}.{}",
                OfflineHive::System.relative_hive_path(),
                log_ext
            ));
            if src_log.is_file() {
                let dst_log = inspect_dir.join(format!("{temp_base}.{log_ext}"));
                if std::fs::copy(&src_log, &dst_log).is_ok() {
                    clear_file_attributes_for_delete(&dst_log);
                }
            }
        }

        enable_backup_restore_privileges()?;
        let mut session = LoadedHiveSession::new(workspace_dir);
        let inner: CoreResult<Vec<RawOfflineService>> = (|| {
            if is_cancelled() {
                return Err(ApiError::cancelled());
            }
            let temp_root = session.load_hive_file(
                None,
                "SYSTEM (RO)",
                "SYSTEM_RO",
                &dst_system,
                &mut on_log,
            )?;
            let control_set_name = read_current_control_set_name(&temp_root, &mut on_log);
            let services_subkey = format!("{control_set_name}\\Services");

            let svc_access = REG_SAM_FLAGS(KEY_ENUMERATE_SUB_KEYS.0 | KEY_QUERY_VALUE.0);
            let Some(services_key) =
                open_subkey_no_links(&temp_root, &services_subkey, svc_access)?
            else {
                return Ok(Vec::new());
            };

            let names = enum_subkeys(services_key.0)?;
            let mut raw_services = Vec::with_capacity(names.len());
            for name in names {
                if is_cancelled() {
                    return Err(ApiError::cancelled());
                }
                let trace = format!("{temp_root}\\{services_subkey}\\{name}");
                let Ok(Some(entry_key)) = open_single_segment_no_link(
                    services_key.0,
                    &name,
                    KEY_QUERY_VALUE | KEY_ENUMERATE_SUB_KEYS,
                    &trace,
                ) else {
                    continue;
                };

                let Some(service_type) = query_dword_value(entry_key.0, "Type") else {
                    continue;
                };
                if !is_manageable_win32_service_type(service_type) {
                    continue;
                }
                let Some(start) = query_dword_value(entry_key.0, "Start") else {
                    continue;
                };
                let delayed_autostart = query_dword_value(entry_key.0, "DelayedAutostart");
                if ServiceStartType::from_registry_values(start, delayed_autostart).is_none() {
                    continue;
                }

                let display_name = query_string_value(entry_key.0, "DisplayName");
                let description = query_string_value(entry_key.0, "Description");
                let group = query_string_value(entry_key.0, "Group");
                let mut depends_on = query_multi_sz_value(entry_key.0, "DependOnService");
                for grp in query_multi_sz_value(entry_key.0, "DependOnGroup") {
                    let g = grp.trim();
                    if g.is_empty() {
                        continue;
                    }
                    if g.starts_with('+') {
                        depends_on.push(g.to_string());
                    } else {
                        depends_on.push(format!("+{g}"));
                    }
                }
                let has_trigger_start = has_subkey(entry_key.0, "TriggerInfo");

                raw_services.push(RawOfflineService {
                    name,
                    service_type,
                    start,
                    delayed_autostart,
                    display_name,
                    description,
                    group,
                    depends_on,
                    has_trigger_start,
                });
            }
            Ok(raw_services)
        })();
        let unload_res = session.unload_all(&mut on_log);
        combine_apply_and_unload(inner, unload_res)
    }

    pub fn apply_service_changes_to_mount_cancellable<F, C>(
        mount_dir: &Path,
        workspace_dir: &Path,
        changes: &[ServiceStartChange],
        is_cancelled: C,
        mut on_log: F,
    ) -> CoreResult<ServiceApplyReport>
    where
        F: FnMut(&str),
        C: Fn() -> bool,
    {
        if changes.is_empty() {
            return Ok(ServiceApplyReport::default());
        }
        validate_services_plan(&ServicesBuildPlan {
            changes: changes.to_vec(),
        })?;

        enable_backup_restore_privileges()?;

        let mut session = LoadedHiveSession::new(workspace_dir);
        let mut report = ServiceApplyReport::default();

        let apply_res: CoreResult<()> = (|| {
            if is_cancelled() {
                return Err(ApiError::cancelled());
            }
            let sys_temp = session.load_hive(OfflineHive::System, mount_dir, &mut on_log)?;
            let control_set_name = read_current_control_set_name(&sys_temp, &mut on_log);
            on_log(&format!(
                "Resolved SYSTEM CurrentControlSet -> {control_set_name} (for {} service change(s))",
                changes.len()
            ));

            let access = REG_SAM_FLAGS(KEY_QUERY_VALUE.0 | KEY_SET_VALUE.0);
            for change in changes {
                if is_cancelled() {
                    return Err(ApiError::cancelled());
                }
                let subkey = format!("{control_set_name}\\Services\\{}", change.name);
                let Some(key) = open_subkey_no_links(&sys_temp, &subkey, access)? else {
                    on_log(&format!(
                        "Service '{}' not found in mounted edition; skipping.",
                        change.name
                    ));
                    report.skipped_missing += 1;
                    continue;
                };

                let Some(service_type) = query_dword_value(key.0, "Type") else {
                    on_log(&format!(
                        "Registry key '{}' has no service Type value; skipping.",
                        change.name
                    ));
                    report.skipped_non_win32 += 1;
                    continue;
                };
                if !is_manageable_win32_service_type(service_type) {
                    on_log(&format!(
                        "Entry '{}' is not a manageable Win32 service (Type=0x{service_type:x}); skipping.",
                        change.name
                    ));
                    report.skipped_non_win32 += 1;
                    continue;
                }

                let (start_dword, set_delayed) = change.start_type.to_registry_values();
                let start_w = to_wide_null("Start");
                let start_bytes = start_dword.to_le_bytes();
                let err = unsafe {
                    RegSetValueExW(
                        key.0,
                        PCWSTR(start_w.as_ptr()),
                        Some(0),
                        REG_DWORD,
                        Some(&start_bytes),
                    )
                };
                if err != ERROR_SUCCESS {
                    return Err(ApiError::unknown(format!(
                        "RegSetValueExW failed for service '{}\\Start': WIN32_ERROR({})",
                        change.name, err.0
                    )));
                }

                let delayed_w = to_wide_null("DelayedAutostart");
                if set_delayed {
                    let one_bytes = 1u32.to_le_bytes();
                    let derr = unsafe {
                        RegSetValueExW(
                            key.0,
                            PCWSTR(delayed_w.as_ptr()),
                            Some(0),
                            REG_DWORD,
                            Some(&one_bytes),
                        )
                    };
                    if derr != ERROR_SUCCESS {
                        return Err(ApiError::unknown(format!(
                            "RegSetValueExW failed for service '{}\\DelayedAutostart': WIN32_ERROR({})",
                            change.name, derr.0
                        )));
                    }
                } else {
                    let derr = unsafe { RegDeleteValueW(key.0, PCWSTR(delayed_w.as_ptr())) };
                    if derr != ERROR_SUCCESS && derr != ERROR_FILE_NOT_FOUND {
                        return Err(ApiError::unknown(format!(
                            "RegDeleteValueW failed for service '{}\\DelayedAutostart': WIN32_ERROR({})",
                            change.name, derr.0
                        )));
                    }
                }

                report.applied += 1;
                on_log(&format!(
                    "Service '{}' -> {} (Start={start_dword}, DelayedAutostart={set_delayed})",
                    change.name,
                    change.start_type.label()
                ));
            }
            Ok(())
        })();

        // Guarantee loaded SYSTEM hive is closed and unloaded BEFORE unmount_wim runs
        let unload_res = session.unload_all(&mut on_log);
        combine_apply_and_unload(apply_res.map(|()| report), unload_res)
    }
}

#[cfg(windows)]
pub use win32_impl::{
    apply_service_changes_to_mount_cancellable, read_offline_services_from_mount,
};

#[cfg(not(windows))]
pub fn read_offline_services_from_mount<F, C>(
    _mount_dir: &Path,
    _inspect_dir: &Path,
    _workspace_dir: &Path,
    _is_cancelled: C,
    _on_log: F,
) -> CoreResult<Vec<RawOfflineService>>
where
    F: FnMut(&str),
    C: Fn() -> bool,
{
    Err(ApiError::unknown(
        "Offline registry operations are only supported on Windows.",
    ))
}

#[cfg(not(windows))]
pub fn apply_service_changes_to_mount_cancellable<F, C>(
    _mount_dir: &Path,
    _workspace_dir: &Path,
    _changes: &[ServiceStartChange],
    _is_cancelled: C,
    _on_log: F,
) -> CoreResult<ServiceApplyReport>
where
    F: FnMut(&str),
    C: Fn() -> bool,
{
    Err(ApiError::unknown(
        "Offline registry operations are only supported on Windows.",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn identifies_and_cleans_temp_system_and_txr_artifacts_preserving_other_entries() {
        assert!(is_temp_system_artifact_name("temp_SYSTEM"));
        assert!(is_temp_system_artifact_name("temp_SYSTEM_18f0a0001"));
        assert!(is_temp_system_artifact_name("temp_SYSTEM_18f0a0001.LOG1"));
        assert!(is_temp_system_artifact_name(
            "temp_SYSTEM_18f0a0001{1234}.TM.blf"
        ));
        assert!(is_temp_system_artifact_name(
            "temp_SYSTEM_18f0a0001{1234}.TMContainer0000000000000001.regtrans-ms"
        ));
        assert!(!is_temp_system_artifact_name("ro_temp.wim"));
        assert!(!is_temp_system_artifact_name("mount"));

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let inspect_dir = std::env::temp_dir().join(format!(
            "isocraft_reg_svc_test_{}_{nanos}",
            std::process::id()
        ));
        let mount_dir = inspect_dir.join("mount");
        fs::create_dir_all(&mount_dir).unwrap();

        let keep_mount_file = mount_dir.join("keep.txt");
        let keep_wim = inspect_dir.join("ro_temp.wim");
        fs::write(&keep_mount_file, b"keep").unwrap();
        fs::write(&keep_wim, b"wim").unwrap();

        let artifacts = [
            "temp_SYSTEM",
            "temp_SYSTEM_abc1",
            "temp_SYSTEM_abc1.LOG1",
            "temp_SYSTEM_abc1.LOG2",
            "temp_SYSTEM_abc1{guid}.TM.blf",
            "temp_SYSTEM_abc1{guid}.TMContainer0000000000000001.regtrans-ms",
        ];
        for name in artifacts {
            let p = inspect_dir.join(name);
            fs::write(&p, b"artifact").unwrap();
            let mut perms = fs::metadata(&p).unwrap().permissions();
            perms.set_readonly(true);
            fs::set_permissions(&p, perms).unwrap();
        }

        cleanup_temp_system_hive_files(&inspect_dir);

        for name in artifacts {
            assert!(
                !inspect_dir.join(name).exists(),
                "expected artifact '{name}' to be removed"
            );
        }
        assert!(keep_wim.is_file());
        assert!(keep_mount_file.is_file());

        let _ = fs::remove_dir_all(&inspect_dir);
    }
}
