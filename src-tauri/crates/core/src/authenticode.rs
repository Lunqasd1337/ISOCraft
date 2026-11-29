use crate::fs_utils::{
    is_path_strictly_within_dir, is_symlink_or_reparse, is_unc_or_device_path, system_windows_dir,
};
use std::path::{Path, PathBuf};

const OID_PKIX_KP_CODE_SIGNING: &str = "1.3.6.1.5.5.7.3.3";

pub fn is_microsoft_signer_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    lower == "microsoft corporation"
        || lower == "microsoft windows"
        || lower.starts_with("microsoft corporation ")
        || lower.starts_with("microsoft windows ")
}

pub fn is_microsoft_root_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    lower == "microsoft root authority"
        || lower == "microsoft root certificate authority"
        || lower.starts_with("microsoft root certificate authority ")
        || lower == "microsoft code verification root"
        || lower.starts_with("microsoft ecc product root certificate authority")
        || lower.starts_with("microsoft rsa root certificate authority")
        || lower.starts_with("microsoft identity verification root certificate authority")
}

pub fn has_code_signing_eku_oids(oids: &[&str]) -> bool {
    oids.iter()
        .any(|oid| oid.trim() == OID_PKIX_KP_CODE_SIGNING)
}

pub fn is_in_protected_system_dir(path: &Path) -> bool {
    if is_unc_or_device_path(path) || !path.is_absolute() {
        return false;
    }
    let mut dirs: Vec<PathBuf> = Vec::new();
    for env_key in ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"] {
        if let Some(val) = std::env::var_os(env_key)
            && !val.is_empty()
        {
            dirs.push(PathBuf::from(val));
        }
    }
    dirs.push(system_windows_dir());
    dirs.iter()
        .any(|dir| is_path_strictly_within_dir(path, dir))
}

#[cfg(windows)]
pub fn verify_microsoft_authenticode(path: &Path) -> bool {
    use std::ffi::{CStr, c_char, c_void};
    use std::os::windows::ffi::OsStrExt;

    #[repr(C)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    #[repr(C)]
    struct WintrustFileInfo {
        cb_struct: u32,
        pcwsz_file_path: *const u16,
        h_file: *mut c_void,
        pg_known_subject: *const Guid,
    }

    #[repr(C)]
    struct WintrustData {
        cb_struct: u32,
        p_policy_callback_data: *mut c_void,
        p_sip_client_data: *mut c_void,
        dw_ui_choice: u32,
        fdw_revocation_checks: u32,
        dw_union_choice: u32,
        p_file: *mut WintrustFileInfo,
        dw_state_action: u32,
        h_wvt_state_data: *mut c_void,
        pwsz_url_reference: *const u16,
        dw_prov_flags: u32,
        dw_ui_context: u32,
        p_signature_settings: *mut c_void,
    }

    #[repr(C)]
    struct CryptProviderCert {
        cb_struct: u32,
        p_cert: *const c_void,
        f_commercial: i32,
        f_trusted_root: i32,
        f_self_signed: i32,
        f_test_cert: i32,
    }

    #[repr(C)]
    struct CertEnhkeyUsage {
        c_usage_identifier: u32,
        rgpsz_usage_identifier: *const *const c_char,
    }

    #[link(name = "wintrust")]
    unsafe extern "system" {
        fn WinVerifyTrust(
            hwnd: *mut c_void,
            pg_action_id: *const Guid,
            p_wvt_data: *mut WintrustData,
        ) -> i32;
        fn WTHelperProvDataFromStateData(h_state_data: *mut c_void) -> *mut c_void;
        fn WTHelperGetProvSignerFromChain(
            p_prov_data: *mut c_void,
            idx_signer: u32,
            f_counter_signer: i32,
            idx_counter_signer: u32,
        ) -> *mut c_void;
        fn WTHelperGetProvCertFromChain(
            p_sgnr: *mut c_void,
            idx_cert: u32,
        ) -> *mut CryptProviderCert;
    }

    #[link(name = "crypt32")]
    unsafe extern "system" {
        fn CertGetNameStringW(
            p_cert_context: *const c_void,
            dw_type: u32,
            dw_flags: u32,
            pv_type_para: *const c_void,
            psz_name_string: *mut u16,
            cch_name_string: u32,
        ) -> u32;
        fn CertGetEnhancedKeyUsage(
            p_cert_context: *const c_void,
            dw_flags: u32,
            p_usage: *mut CertEnhkeyUsage,
            pcb_usage: *mut u32,
        ) -> i32;
    }

    const WTD_UI_NONE: u32 = 2;
    const WTD_REVOKE_NONE: u32 = 0;
    const WTD_CHOICE_FILE: u32 = 1;
    const WTD_STATEACTION_VERIFY: u32 = 1;
    const WTD_STATEACTION_CLOSE: u32 = 2;
    const CERT_NAME_SIMPLE_DISPLAY_TYPE: u32 = 4;
    const INVALID_HANDLE: *mut c_void = -1isize as *mut c_void;
    const MAX_CHAIN_CERTS: u32 = 32;

    struct WintrustStateGuard<'a> {
        action_id: &'a Guid,
        data: &'a mut WintrustData,
    }

    impl Drop for WintrustStateGuard<'_> {
        fn drop(&mut self) {
            if !self.data.h_wvt_state_data.is_null() {
                self.data.dw_state_action = WTD_STATEACTION_CLOSE;
                unsafe {
                    let _ = WinVerifyTrust(INVALID_HANDLE, self.action_id, self.data);
                }
            }
        }
    }

    unsafe fn cert_simple_name(cert_ctx: *const c_void) -> Option<String> {
        let mut name_buf = [0u16; 256];
        let chars = unsafe {
            CertGetNameStringW(
                cert_ctx,
                CERT_NAME_SIMPLE_DISPLAY_TYPE,
                0,
                std::ptr::null(),
                name_buf.as_mut_ptr(),
                name_buf.len() as u32,
            )
        };
        if chars > 1 {
            Some(String::from_utf16_lossy(&name_buf[..(chars as usize - 1)]))
        } else {
            None
        }
    }

    unsafe fn cert_has_code_signing_eku(cert_ctx: *const c_void) -> bool {
        let mut cb_usage = 0u32;
        let ok =
            unsafe { CertGetEnhancedKeyUsage(cert_ctx, 0, std::ptr::null_mut(), &mut cb_usage) };
        if ok == 0 || cb_usage < std::mem::size_of::<CertEnhkeyUsage>() as u32 {
            return false;
        }

        let words = (cb_usage as usize).div_ceil(std::mem::size_of::<usize>());
        let mut buf = vec![0usize; words];
        let usage_ptr = buf.as_mut_ptr() as *mut CertEnhkeyUsage;
        let ok2 = unsafe { CertGetEnhancedKeyUsage(cert_ctx, 0, usage_ptr, &mut cb_usage) };
        if ok2 == 0 {
            return false;
        }

        let count = unsafe { (*usage_ptr).c_usage_identifier as usize };
        let ptrs = unsafe { (*usage_ptr).rgpsz_usage_identifier };
        if count == 0 || ptrs.is_null() {
            return false;
        }

        let oid_ptrs = unsafe { std::slice::from_raw_parts(ptrs, count) };
        let oids: Vec<String> = oid_ptrs
            .iter()
            .filter(|p| !p.is_null())
            .map(|&p| unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned())
            .collect();
        let oid_refs: Vec<&str> = oids.iter().map(String::as_str).collect();
        has_code_signing_eku_oids(&oid_refs)
    }

    let action_id = Guid {
        data1: 0x00aa_c56b,
        data2: 0xcd44,
        data3: 0x11d0,
        data4: [0x8c, 0xc2, 0x00, 0xc0, 0x4f, 0xc2, 0x95, 0xee],
    };

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    let mut file_info = WintrustFileInfo {
        cb_struct: std::mem::size_of::<WintrustFileInfo>() as u32,
        pcwsz_file_path: wide.as_ptr(),
        h_file: std::ptr::null_mut(),
        pg_known_subject: std::ptr::null(),
    };

    let mut data = WintrustData {
        cb_struct: std::mem::size_of::<WintrustData>() as u32,
        p_policy_callback_data: std::ptr::null_mut(),
        p_sip_client_data: std::ptr::null_mut(),
        dw_ui_choice: WTD_UI_NONE,
        fdw_revocation_checks: WTD_REVOKE_NONE,
        dw_union_choice: WTD_CHOICE_FILE,
        p_file: &mut file_info,
        dw_state_action: WTD_STATEACTION_VERIFY,
        h_wvt_state_data: std::ptr::null_mut(),
        pwsz_url_reference: std::ptr::null(),
        dw_prov_flags: 0,
        dw_ui_context: 0,
        p_signature_settings: std::ptr::null_mut(),
    };

    unsafe {
        let status = WinVerifyTrust(INVALID_HANDLE, &action_id, &mut data);
        let state_guard = WintrustStateGuard {
            action_id: &action_id,
            data: &mut data,
        };
        if status != 0 || state_guard.data.h_wvt_state_data.is_null() {
            return false;
        }

        let prov_data = WTHelperProvDataFromStateData(state_guard.data.h_wvt_state_data);
        if prov_data.is_null() {
            return false;
        }
        let signer = WTHelperGetProvSignerFromChain(prov_data, 0, 0, 0);
        if signer.is_null() {
            return false;
        }

        let min_cert_struct = std::mem::size_of::<CryptProviderCert>() as u32;
        let mut leaf_ok = false;
        let mut last_cert: Option<(*const c_void, i32, i32)> = None;

        for idx in 0..MAX_CHAIN_CERTS {
            let prov_cert = WTHelperGetProvCertFromChain(signer, idx);
            if prov_cert.is_null() {
                break;
            }
            if (*prov_cert).cb_struct < min_cert_struct || (*prov_cert).p_cert.is_null() {
                return false;
            }
            let cert_ctx = (*prov_cert).p_cert;
            let f_trusted_root = (*prov_cert).f_trusted_root;
            let f_test_cert = (*prov_cert).f_test_cert;
            if f_test_cert != 0 {
                return false;
            }

            if idx == 0 {
                let Some(leaf_name) = cert_simple_name(cert_ctx) else {
                    return false;
                };
                if !is_microsoft_signer_name(&leaf_name) || !cert_has_code_signing_eku(cert_ctx) {
                    return false;
                }
                leaf_ok = true;
            }

            last_cert = Some((cert_ctx, f_trusted_root, f_test_cert));
        }

        if !leaf_ok {
            return false;
        }

        let Some((root_ctx, f_trusted_root, f_test_cert)) = last_cert else {
            return false;
        };
        if f_trusted_root == 0 || f_test_cert != 0 {
            return false;
        }
        let Some(root_name) = cert_simple_name(root_ctx) else {
            return false;
        };
        is_microsoft_root_name(&root_name)
    }
}

#[cfg(not(windows))]
pub fn verify_microsoft_authenticode(_path: &Path) -> bool {
    false
}

pub fn is_valid_oscdimg_path(path: &Path) -> bool {
    if is_unc_or_device_path(path) {
        return false;
    }
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if is_symlink_or_reparse(&meta) || !meta.is_file() {
        return false;
    }
    path.file_name()
        .and_then(|n| n.to_str())
        .map(|n| n.eq_ignore_ascii_case("oscdimg.exe"))
        .unwrap_or(false)
}

pub fn is_trusted_oscdimg_path(path: &Path) -> bool {
    #[cfg(windows)]
    {
        is_valid_oscdimg_path(path)
            && is_in_protected_system_dir(path)
            && verify_microsoft_authenticode(path)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_microsoft_signer_and_root_names_and_protected_dirs() {
        assert!(is_microsoft_signer_name("Microsoft Corporation"));
        assert!(is_microsoft_signer_name("Microsoft Windows"));
        assert!(is_microsoft_signer_name("  microsoft corporation  "));
        assert!(!is_microsoft_signer_name("Evil Corp"));
        assert!(!is_microsoft_signer_name("Microsoft Fake"));

        assert!(is_microsoft_root_name(
            "Microsoft Root Certificate Authority 2011"
        ));
        assert!(is_microsoft_root_name(
            "Microsoft Root Certificate Authority 2010"
        ));
        assert!(is_microsoft_root_name("Microsoft Code Verification Root"));
        assert!(is_microsoft_root_name(
            "Microsoft ECC Product Root Certificate Authority 2018"
        ));
        assert!(is_microsoft_root_name(
            "Microsoft RSA Root Certificate Authority 2017"
        ));
        assert!(!is_microsoft_root_name("Contoso Test Root CA"));
        assert!(!is_microsoft_root_name("Microsoft Fake Root"));

        assert!(has_code_signing_eku_oids(&[
            "1.3.6.1.4.1.311.10.3.21",
            "1.3.6.1.5.5.7.3.3"
        ]));
        assert!(!has_code_signing_eku_oids(&["1.3.6.1.5.5.7.3.1"]));
        assert!(!has_code_signing_eku_oids(&[]));

        if let Some(pf) = std::env::var_os("ProgramFiles") {
            let p = PathBuf::from(pf)
                .join("Windows Kits")
                .join("10")
                .join("oscdimg.exe");
            assert!(is_in_protected_system_dir(&p));
        }
        assert!(!is_in_protected_system_dir(Path::new(
            r"C:\Users\Public\oscdimg.exe"
        )));
        assert!(!is_in_protected_system_dir(Path::new(
            r"\\server\share\oscdimg.exe"
        )));
    }

    #[test]
    fn validates_oscdimg_filename_strictly() {
        let dir =
            std::env::temp_dir().join(format!("isocraft_oscdimg_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        let valid = dir.join("oscdimg.exe");
        let evil = dir.join("cmd.exe");
        std::fs::write(&valid, b"mz").unwrap();
        std::fs::write(&evil, b"mz").unwrap();

        assert!(is_valid_oscdimg_path(&valid));
        assert!(!is_valid_oscdimg_path(&evil));
        assert!(!is_valid_oscdimg_path(&dir));
        assert!(!is_valid_oscdimg_path(&dir.join("missing_oscdimg.exe")));
        assert!(!is_trusted_oscdimg_path(&valid));

        #[cfg(windows)]
        {
            let uppercase = dir.join("OSCDIMG.EXE");
            assert!(is_valid_oscdimg_path(&uppercase));
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn verify_microsoft_authenticode_rejects_unsigned_and_accepts_signed_ms_binary() {
        let dir =
            std::env::temp_dir().join(format!("isocraft_auth_verify_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        let unsigned = dir.join("unsigned.exe");
        std::fs::write(&unsigned, b"MZnot-a-signed-binary").unwrap();
        assert!(!verify_microsoft_authenticode(&unsigned));
        assert!(!verify_microsoft_authenticode(&dir.join("missing.exe")));

        let sys32 = system_windows_dir().join("System32");
        let signed_sample = ["MpSigStub.exe", "MRT.exe", "appverif.exe"]
            .into_iter()
            .map(|name| sys32.join(name))
            .find(|p| p.is_file());

        if let Some(sample) = signed_sample {
            assert!(
                verify_microsoft_authenticode(&sample),
                "expected valid Microsoft Authenticode on '{}'",
                sample.display()
            );

            let tampered = dir.join("tampered.exe");
            let mut bytes = std::fs::read(&sample).unwrap();
            bytes.extend_from_slice(b"TAMPER");
            std::fs::write(&tampered, bytes).unwrap();
            assert!(!verify_microsoft_authenticode(&tampered));
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
