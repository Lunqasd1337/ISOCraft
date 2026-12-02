use crate::authenticode::is_trusted_oscdimg_path;
use crate::error::{ApiError, CoreResult, ErrorCode};
use crate::fs_utils::{
    is_symlink_or_reparse, is_unc_or_device_path, read_file_bounded,
    strip_windows_verbatim_prefix_unbounded, write_file_atomic,
};
use crate::image::decode_text_bytes;
use crate::process::{ProcessGuard, run_tracked_command};
use quick_xml::Reader;
use quick_xml::events::Event;
use quick_xml::events::attributes::Attributes;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

const MAX_AUTOUNATTEND_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutounattendValidation {
    pub valid: bool,
    pub root_element: Option<String>,
    pub passes: Vec<String>,
    pub error: Option<ApiError>,
}

pub fn validate_autounattend(path: &Path) -> AutounattendValidation {
    validate_autounattend_with_bytes(path).0
}

pub fn validate_autounattend_bytes(bytes: &[u8]) -> AutounattendValidation {
    let content = decode_text_bytes(bytes);
    validate_autounattend_str(&content)
}

pub fn validate_autounattend_with_bytes(path: &Path) -> (AutounattendValidation, Option<Vec<u8>>) {
    if is_unc_or_device_path(path) {
        let path_str = path.to_string_lossy().to_string();
        return (
            AutounattendValidation {
                valid: false,
                root_element: None,
                passes: Vec::new(),
                error: Some(
                    ApiError::new(
                        ErrorCode::UncPathNotAllowed,
                        format!("UNC network or device paths are not allowed for '{path_str}'."),
                    )
                    .with_param("path", path_str),
                ),
            },
            None,
        );
    }

    let bytes = match read_file_bounded(path, MAX_AUTOUNATTEND_BYTES, true) {
        Ok(b) => b,
        Err(e) => {
            let err = if matches!(
                e.code,
                ErrorCode::SymlinkNotAllowed | ErrorCode::FileTooLarge
            ) {
                e
            } else {
                let details = e.raw;
                ApiError::new(
                    ErrorCode::XmlReadFailed,
                    format!("Failed to read file: {details}"),
                )
                .with_param("details", details)
            };
            return (
                AutounattendValidation {
                    valid: false,
                    root_element: None,
                    passes: Vec::new(),
                    error: Some(err),
                },
                None,
            );
        }
    };

    let content = decode_text_bytes(&bytes);
    let validation = validate_autounattend_str(&content);
    let out_bytes = if validation.valid { Some(bytes) } else { None };
    (validation, out_bytes)
}

fn xml_error(
    root_element: Option<String>,
    passes: Vec<String>,
    err: ApiError,
) -> AutounattendValidation {
    AutounattendValidation {
        valid: false,
        root_element,
        passes,
        error: Some(err),
    }
}

fn xml_syntax_err(details: impl Into<String>) -> ApiError {
    let details = details.into();
    ApiError::new(
        ErrorCode::XmlInvalidSyntax,
        format!("Invalid XML syntax: {details}"),
    )
    .with_param("details", details)
}

fn split_qualified_xml_name(qname: &str) -> Result<(String, String), String> {
    if let Some((prefix, local)) = qname.split_once(':') {
        if prefix.is_empty() || local.is_empty() || local.contains(':') {
            return Err(format!("malformed qualified tag <{qname}>."));
        }
        Ok((qname.to_string(), local.to_string()))
    } else {
        Ok((qname.to_string(), qname.to_string()))
    }
}

fn process_open_tag(
    qname: &str,
    attrs: Attributes<'_>,
    is_empty: bool,
    root_element: &mut Option<String>,
    completed_root: &mut bool,
    passes: &mut Vec<String>,
    open_tags: &mut Vec<String>,
) -> Result<(), AutounattendValidation> {
    let (qname, local) = split_qualified_xml_name(qname).map_err(|details| {
        xml_error(
            root_element.clone(),
            passes.clone(),
            xml_syntax_err(details),
        )
    })?;

    if *completed_root {
        return Err(xml_error(
            root_element.clone(),
            passes.clone(),
            xml_syntax_err(format!("unexpected second root XML element <{qname}>.")),
        ));
    }

    if root_element.is_none() {
        *root_element = Some(local.clone());
        if !local.eq_ignore_ascii_case("unattend") {
            return Err(xml_error(
                root_element.clone(),
                passes.clone(),
                ApiError::new(
                    ErrorCode::XmlExpectedUnattendRoot,
                    format!("Expected root XML element <unattend>, found <{local}>."),
                )
                .with_param("tag", local),
            ));
        }
    }

    for attr_res in attrs {
        let attr = attr_res.map_err(|err| {
            xml_error(
                root_element.clone(),
                passes.clone(),
                xml_syntax_err(format!("invalid XML attribute: {err}")),
            )
        })?;
        if local.eq_ignore_ascii_case("settings") && attr.key.as_ref().eq_ignore_ascii_case("pass")
        {
            let pass_val = attr.value.trim().to_string();
            if !pass_val.is_empty() && !passes.contains(&pass_val) {
                passes.push(pass_val);
            }
        }
    }

    if is_empty {
        if open_tags.is_empty() {
            *completed_root = true;
        }
    } else {
        open_tags.push(qname);
    }
    Ok(())
}

pub fn validate_autounattend_str(content: &str) -> AutounattendValidation {
    let mut reader = Reader::from_str(content);
    reader.config_mut().trim_text(true);

    let mut root_element: Option<String> = None;
    let mut completed_root = false;
    let mut passes = Vec::new();
    let mut open_tags: Vec<String> = Vec::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                if let Err(err_val) = process_open_tag(
                    e.name().as_ref(),
                    e.attributes(),
                    false,
                    &mut root_element,
                    &mut completed_root,
                    &mut passes,
                    &mut open_tags,
                ) {
                    return err_val;
                }
            }
            Ok(Event::Empty(e)) => {
                if let Err(err_val) = process_open_tag(
                    e.name().as_ref(),
                    e.attributes(),
                    true,
                    &mut root_element,
                    &mut completed_root,
                    &mut passes,
                    &mut open_tags,
                ) {
                    return err_val;
                }
            }
            Ok(Event::Text(t)) => {
                if open_tags.is_empty() && !t.as_ref().trim().is_empty() {
                    return xml_error(
                        root_element,
                        passes,
                        xml_syntax_err("unexpected character data outside root element."),
                    );
                }
            }
            Ok(Event::CData(_)) | Ok(Event::GeneralRef(_)) => {
                if open_tags.is_empty() {
                    return xml_error(
                        root_element,
                        passes,
                        xml_syntax_err("unexpected character data outside root element."),
                    );
                }
            }
            Ok(Event::End(e)) => {
                let (qname, _) = match split_qualified_xml_name(e.name().as_ref()) {
                    Ok(v) => v,
                    Err(details) => {
                        return xml_error(root_element, passes, xml_syntax_err(details));
                    }
                };
                match open_tags.pop() {
                    Some(expected) if expected == qname => {
                        if open_tags.is_empty() {
                            completed_root = true;
                        }
                    }
                    Some(expected) => {
                        return xml_error(
                            root_element,
                            passes,
                            ApiError::new(
                                ErrorCode::XmlMismatchedClosingTag,
                                format!(
                                    "Mismatched closing tag </{qname}>, expected </{expected}>."
                                ),
                            )
                            .with_param("actual", qname)
                            .with_param("expected", expected),
                        );
                    }
                    None => {
                        return xml_error(
                            root_element,
                            passes,
                            ApiError::new(
                                ErrorCode::XmlUnexpectedClosingTag,
                                format!("Unexpected closing tag </{qname}>."),
                            )
                            .with_param("tag", qname),
                        );
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return xml_error(root_element, passes, xml_syntax_err(e.to_string()));
            }
            _ => {}
        }
    }

    if !open_tags.is_empty() {
        let tags = open_tags.join(", ");
        return xml_error(
            root_element,
            passes,
            ApiError::new(
                ErrorCode::XmlUnclosedElements,
                format!("Unclosed XML element(s): {tags}"),
            )
            .with_param("tags", tags),
        );
    }

    if root_element.is_none() {
        return xml_error(
            None,
            passes,
            ApiError::new(
                ErrorCode::XmlNoRootElement,
                "XML file contains no root element.",
            ),
        );
    }

    AutounattendValidation {
        valid: true,
        root_element,
        passes,
        error: None,
    }
}

pub fn write_generic_ei_cfg(iso_root: &Path) -> CoreResult<()> {
    let sources = iso_root.join("sources");
    fs::create_dir_all(&sources)
        .map_err(|e| ApiError::unknown(format!("Failed creating sources directory: {e}")))?;
    let ei_path = sources.join("ei.cfg");
    let content = "[Channel]\r\nRetail\r\n[VL]\r\n0\r\n";
    write_file_atomic(&ei_path, content.as_bytes())
        .map_err(|e| ApiError::unknown(format!("Failed writing '{}': {e}", ei_path.display())))
}

pub fn to_cygwin_path(win_path: &Path) -> String {
    let cleaned = strip_windows_verbatim_prefix_unbounded(win_path);
    let raw = cleaned.to_string_lossy().replace('\\', "/");
    let bytes = raw.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        let drive = (bytes[0] as char).to_ascii_lowercase();
        let rest = &raw[2..];
        let rest_trimmed = rest.strip_prefix('/').unwrap_or(rest);
        if rest_trimmed.is_empty() {
            format!("/cygdrive/{drive}")
        } else {
            format!("/cygdrive/{drive}/{rest_trimmed}")
        }
    } else {
        raw
    }
}

pub struct IsoBuildOptions<'a> {
    pub iso_root: &'a Path,
    pub output_iso: &'a Path,
    pub volume_label: &'a str,
    pub uefi_no_prompt: bool,
    pub autounattend_path: Option<&'a Path>,
    pub autounattend_xml_override: Option<&'a [u8]>,
    pub add_generic_ei_cfg: bool,
    pub oscdimg_path: Option<&'a Path>,
    pub xorriso_path: Option<&'a Path>,
}

enum SelectedIsoBuilder {
    Oscdimg(PathBuf),
    Xorriso(PathBuf),
}

fn absolutize_path(path: &Path) -> PathBuf {
    if path.is_relative() {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    } else {
        path.to_path_buf()
    }
}

struct PreparedIsoStage {
    iso_root_abs: PathBuf,
    output_iso_abs: PathBuf,
    uefi_boot_rel: &'static str,
    builder: SelectedIsoBuilder,
}

pub async fn build_bootable_iso<F>(
    opts: IsoBuildOptions<'_>,
    guard: Option<&ProcessGuard>,
    mut on_log: F,
) -> CoreResult<String>
where
    F: FnMut(&str) + Send,
{
    let iso_root_in = opts.iso_root.to_path_buf();
    let output_iso_in = opts.output_iso.to_path_buf();
    let xml_override_in = opts.autounattend_xml_override.map(|b| b.to_vec());
    let xml_path_in = opts.autounattend_path.map(Path::to_path_buf);
    let add_ei_cfg = opts.add_generic_ei_cfg;
    let uefi_no_prompt = opts.uefi_no_prompt;
    let oscdimg_in = opts.oscdimg_path.map(Path::to_path_buf);
    let xorriso_in = opts.xorriso_path.map(Path::to_path_buf);

    let (logs, stage_res) = tokio::task::spawn_blocking(
        move || -> (Vec<String>, CoreResult<PreparedIsoStage>) {
            let mut logs = Vec::new();
            let res = (|| -> CoreResult<PreparedIsoStage> {
                let iso_root_abs = absolutize_path(&iso_root_in);

        if let Some(xml_bytes) = xml_override_in {
            let validation = validate_autounattend_bytes(&xml_bytes);
            if !validation.valid {
                let inner = validation
                    .error
                    .unwrap_or_else(|| ApiError::unknown("unknown XML error"));
                return Err(ApiError::new(
                    ErrorCode::InvalidAutounattend,
                    format!("Invalid autounattend.xml: {}", inner.raw),
                )
                .with_nested("details", inner));
            }
            let dest = iso_root_abs.join("autounattend.xml");
            write_file_atomic(&dest, &xml_bytes).map_err(|e| {
                ApiError::unknown(format!("Failed writing autounattend.xml into ISO root: {e}"))
            })?;
            logs.push(format!("Written autounattend.xml to '{}'", dest.display()));
        } else if let Some(autounattend) = xml_path_in {
            let (validation, bytes_opt) = validate_autounattend_with_bytes(&autounattend);
            if !validation.valid {
                let inner = validation
                    .error
                    .unwrap_or_else(|| ApiError::unknown("unknown XML error"));
                return Err(ApiError::new(
                    ErrorCode::InvalidAutounattend,
                    format!("Invalid autounattend.xml: {}", inner.raw),
                )
                .with_nested("details", inner));
            }
            let bytes = bytes_opt.ok_or_else(|| {
                ApiError::unknown("Failed reading validated autounattend.xml.")
            })?;
            let dest = iso_root_abs.join("autounattend.xml");
            write_file_atomic(&dest, &bytes).map_err(|e| {
                ApiError::unknown(format!("Failed copying autounattend.xml into ISO root: {e}"))
            })?;
            logs.push(format!("Copied autounattend.xml to '{}'", dest.display()));
        }

        if add_ei_cfg {
            write_generic_ei_cfg(&iso_root_abs)?;
            logs.push("Generated sources\\ei.cfg (Retail).".to_string());
        }

        let bios_boot_abs = iso_root_abs.join("boot").join("etfsboot.com");
        if !bios_boot_abs.is_file() {
            return Err(ApiError::unknown(format!(
                "BIOS boot image missing in ISO root: {}",
                bios_boot_abs.display()
            )));
        }

        let efi_noprompt_abs = iso_root_abs
            .join("efi")
            .join("microsoft")
            .join("boot")
            .join("efisys_noprompt.bin");
        let efi_prompt_abs = iso_root_abs
            .join("efi")
            .join("microsoft")
            .join("boot")
            .join("efisys.bin");

        let uefi_boot_rel = if uefi_no_prompt && efi_noprompt_abs.is_file() {
            "efi/microsoft/boot/efisys_noprompt.bin"
        } else if efi_prompt_abs.is_file() {
            "efi/microsoft/boot/efisys.bin"
        } else {
            return Err(ApiError::unknown(
                "UEFI boot image (efisys.bin / efisys_noprompt.bin) missing in ISO root.",
            ));
        };

        // Select and trust-verify the ISO builder BEFORE removing any existing output_iso
        let builder = if let Some(oscdimg) = oscdimg_in {
            if is_trusted_oscdimg_path(&oscdimg) {
                SelectedIsoBuilder::Oscdimg(oscdimg)
            } else {
                logs.push(format!(
                    "Warning: skipping untrusted or missing oscdimg.exe ('{}'); falling back to xorriso.",
                    oscdimg.display()
                ));
                if let Some(xorriso) = xorriso_in.filter(|p| p.is_file()) {
                    SelectedIsoBuilder::Xorriso(xorriso)
                } else {
                    return Err(ApiError::new(
                        ErrorCode::NoIsoBuilderAvailable,
                        "Neither oscdimg.exe nor xorriso.exe is available to build the ISO.",
                    ));
                }
            }
        } else if let Some(xorriso) = xorriso_in.filter(|p| p.is_file()) {
            SelectedIsoBuilder::Xorriso(xorriso)
        } else {
            return Err(ApiError::new(
                ErrorCode::NoIsoBuilderAvailable,
                "Neither oscdimg.exe nor xorriso.exe is available to build the ISO.",
            ));
        };

        let output_iso_abs = absolutize_path(&output_iso_in);
        if let Ok(out_meta) = fs::symlink_metadata(&output_iso_abs)
            && is_symlink_or_reparse(&out_meta)
        {
            let out_str = output_iso_abs.to_string_lossy().to_string();
            return Err(ApiError::new(
                ErrorCode::SymlinkOverwriteBlocked,
                format!("Refusing to overwrite symlink or reparse point at '{out_str}'."),
            )
            .with_param("path", out_str));
        }

        if let Some(parent) = output_iso_abs
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
        {
            fs::create_dir_all(parent).map_err(|e| {
                ApiError::unknown(format!(
                    "Failed creating output directory '{}': {e}",
                    parent.display()
                ))
            })?;
        }
        if output_iso_abs.exists() {
            fs::remove_file(&output_iso_abs).map_err(|e| {
                ApiError::unknown(format!(
                    "Failed removing existing ISO '{}': {e}",
                    output_iso_abs.display()
                ))
            })?;
        }

                Ok(PreparedIsoStage {
                    iso_root_abs,
                    output_iso_abs,
                    uefi_boot_rel,
                    builder,
                })
            })();
            (logs, res)
        },
    )
    .await
    .map_err(|e| ApiError::unknown(format!("ISO preparation task failed: {e}")))?;

    for msg in &logs {
        on_log(msg);
    }
    let stage = stage_res?;

    let iso_root_abs = stage.iso_root_abs;
    let output_iso_abs = stage.output_iso_abs;
    let uefi_boot_rel = stage.uefi_boot_rel;
    let bios_boot_rel = "boot/etfsboot.com";

    let clean_label: String = opts
        .volume_label
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .take(32)
        .collect();
    let label = if clean_label.is_empty() {
        "WIN11_CUSTOM".to_string()
    } else {
        clean_label
    };

    match stage.builder {
        SelectedIsoBuilder::Oscdimg(oscdimg) => {
            on_log(&format!(
                "Building ISO using oscdimg.exe: {}",
                oscdimg.display()
            ));
            let bios_boot_rel_win = Path::new(r"boot\etfsboot.com");
            let uefi_boot_rel_win = if uefi_boot_rel.ends_with("efisys_noprompt.bin") {
                Path::new(r"efi\microsoft\boot\efisys_noprompt.bin")
            } else {
                Path::new(r"efi\microsoft\boot\efisys.bin")
            };
            let args = build_oscdimg_args(
                &iso_root_abs,
                &output_iso_abs,
                bios_boot_rel_win,
                uefi_boot_rel_win,
                &label,
            );

            let out = run_tracked_command(
                &oscdimg.to_string_lossy(),
                &args,
                Some(&iso_root_abs),
                guard,
                |line| {
                    if !line.trim().is_empty() {
                        on_log(line);
                    }
                },
            )
            .await?;

            if out.exit_code != 0 {
                return Err(ApiError::unknown(format!(
                    "oscdimg.exe failed (code {}): {} {}",
                    out.exit_code,
                    out.stdout.trim(),
                    out.stderr.trim()
                )));
            }
            Ok("oscdimg".to_string())
        }
        SelectedIsoBuilder::Xorriso(xorriso) => {
            on_log(&format!(
                "Building ISO using xorriso fallback: {}",
                xorriso.display()
            ));
            let args = build_xorriso_args(
                &iso_root_abs,
                &output_iso_abs,
                bios_boot_rel,
                uefi_boot_rel,
                &label,
            );

            let out = run_tracked_command(&xorriso.to_string_lossy(), &args, None, guard, |line| {
                if !line.trim().is_empty() {
                    on_log(line);
                }
            })
            .await?;

            if out.exit_code != 0 {
                return Err(ApiError::unknown(format!(
                    "xorriso failed (code {}): {} {}",
                    out.exit_code,
                    out.stdout.trim(),
                    out.stderr.trim()
                )));
            }
            Ok("xorriso".to_string())
        }
    }
}

pub fn build_oscdimg_args(
    iso_root: &Path,
    output_iso: &Path,
    bios_boot_abs: &Path,
    uefi_boot_abs: &Path,
    label: &str,
) -> Vec<String> {
    let bootdata = format!(
        "2#p0,e,b{}#pEF,e,b{}",
        bios_boot_abs.display(),
        uefi_boot_abs.display()
    );
    vec![
        "-m".to_string(),
        "-o".to_string(),
        "-u2".to_string(),
        "-udfver102".to_string(),
        format!("-l{label}"),
        format!("-bootdata:{bootdata}"),
        iso_root.to_string_lossy().to_string(),
        output_iso.to_string_lossy().to_string(),
    ]
}

pub fn build_xorriso_args(
    iso_root: &Path,
    output_iso: &Path,
    bios_boot_rel: &str,
    uefi_boot_rel: &str,
    label: &str,
) -> Vec<String> {
    let cyg_out = to_cygwin_path(output_iso);
    let cyg_root = to_cygwin_path(iso_root);

    vec![
        "-as".to_string(),
        "mkisofs".to_string(),
        "-iso-level".to_string(),
        "3".to_string(),
        "-full-iso9660-filenames".to_string(),
        "-relaxed-filenames".to_string(),
        "-allow-lowercase".to_string(),
        "-J".to_string(),
        "-joliet-long".to_string(),
        "-V".to_string(),
        label.to_string(),
        "-b".to_string(),
        bios_boot_rel.to_string(),
        "-no-emul-boot".to_string(),
        "-boot-load-size".to_string(),
        "8".to_string(),
        "-eltorito-alt-boot".to_string(),
        "-e".to_string(),
        uefi_boot_rel.to_string(),
        "-no-emul-boot".to_string(),
        "-isohybrid-gpt-basdat".to_string(),
        "-o".to_string(),
        cyg_out,
        cyg_root,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_windows_paths_to_cygwin_with_spaces_and_cyrillic() {
        assert_eq!(
            to_cygwin_path(Path::new(r"C:\Projects\ISOCraft App\Образ 24H2\out.iso")),
            "/cygdrive/c/Projects/ISOCraft App/Образ 24H2/out.iso"
        );
        assert_eq!(to_cygwin_path(Path::new(r"D:\")), "/cygdrive/d");

        let long_tail = "a".repeat(270);
        let long_verbatim = format!(r"\\?\E:\{long_tail}\out.iso");
        assert_eq!(
            to_cygwin_path(Path::new(&long_verbatim)),
            format!("/cygdrive/e/{long_tail}/out.iso")
        );
    }

    #[test]
    fn validates_autounattend_xml_strictly() {
        let dir = std::env::temp_dir().join(format!("w11_xml_test_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();

        let good = dir.join("autounattend.xml");
        fs::write(
            &good,
            r#"<?xml version="1.0" encoding="utf-8"?>
<unattend xmlns="urn:schemas-microsoft-com:unattend">
  <settings pass="windowsPE"></settings>
  <settings pass="oobeSystem"></settings>
</unattend>"#,
        )
        .unwrap();
        let res = validate_autounattend(&good);
        assert!(res.valid);
        assert_eq!(res.root_element.as_deref(), Some("unattend"));
        assert_eq!(res.passes, vec!["windowsPE", "oobeSystem"]);

        let wrong_root = dir.join("wrong.xml");
        fs::write(&wrong_root, "<configuration><item/></configuration>").unwrap();
        let res_bad = validate_autounattend(&wrong_root);
        assert!(!res_bad.valid);

        let broken = dir.join("broken.xml");
        fs::write(&broken, "<unattend><unclosed>").unwrap();
        let res_broken = validate_autounattend(&broken);
        assert!(!res_broken.valid);

        let multi_root = dir.join("multi.xml");
        fs::write(&multi_root, "<unattend></unattend><extra/>").unwrap();
        let res_multi = validate_autounattend(&multi_root);
        assert!(!res_multi.valid);

        // Namespace prefix mismatch must be rejected
        let ns_mismatch = validate_autounattend_str(
            r#"<a:unattend xmlns:a="urn:schemas-microsoft-com:unattend"></b:unattend>"#,
        );
        assert!(!ns_mismatch.valid);
        assert!(ns_mismatch.error.is_some());

        // Trailing and leading character data / CDATA outside root must be rejected
        let trailing_text = validate_autounattend_str("<unattend></unattend>junk");
        assert!(!trailing_text.valid);
        let leading_text = validate_autounattend_str("junk<unattend></unattend>");
        assert!(!leading_text.valid);
        let trailing_after_empty = validate_autounattend_str("<unattend/>trailing");
        assert!(!trailing_after_empty.valid);
        let trailing_cdata = validate_autounattend_str("<unattend/><![CDATA[junk]]>");
        assert!(!trailing_cdata.valid);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn writes_generic_ei_cfg_crlf() {
        let dir = std::env::temp_dir().join(format!("w11_eicfg_test_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        write_generic_ei_cfg(&dir).unwrap();
        let content = fs::read_to_string(dir.join("sources").join("ei.cfg")).unwrap();
        assert_eq!(content, "[Channel]\r\nRetail\r\n[VL]\r\n0\r\n");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn builds_oscdimg_args_with_spaces_and_cyrillic() {
        let root = Path::new(r"C:\Рабочая папка\iso_root");
        let out = Path::new(r"D:\Сборка Win11\ISOCraft Final.iso");
        let bios = Path::new(r"boot\etfsboot.com");
        let uefi = Path::new(r"efi\microsoft\boot\efisys_noprompt.bin");

        let args = build_oscdimg_args(root, out, bios, uefi, "WIN11_CUSTOM");
        assert!(args.contains(&"-m".to_string()));
        assert!(args.contains(&"-o".to_string()));
        assert!(args.contains(&"-u2".to_string()));
        assert!(args.contains(&"-udfver102".to_string()));
        assert!(args.contains(&"-lWIN11_CUSTOM".to_string()));
        let bootdata = args.iter().find(|a| a.starts_with("-bootdata:")).unwrap();
        assert_eq!(
            bootdata,
            r"-bootdata:2#p0,e,bboot\etfsboot.com#pEF,e,befi\microsoft\boot\efisys_noprompt.bin"
        );
        assert!(!bootdata.contains(' '));
        assert_eq!(args[args.len() - 2], r"C:\Рабочая папка\iso_root");
        assert_eq!(args[args.len() - 1], r"D:\Сборка Win11\ISOCraft Final.iso");
    }

    #[test]
    fn builds_xorriso_args_with_cygwin_paths_and_dual_boot() {
        let root = Path::new(r"C:\Мои проекты\ISOCraft App\iso_root");
        let out = Path::new(r"E:\Готовые образы\Win11 Custom.iso");

        let args = build_xorriso_args(
            root,
            out,
            "boot/etfsboot.com",
            "efi/microsoft/boot/efisys_noprompt.bin",
            "ISOCRAFT_11",
        );
        assert!(!args.contains(&"-udf".to_string()));
        assert_eq!(args[0], "-as");
        assert_eq!(args[1], "mkisofs");
        assert!(args.windows(2).any(|w| w == ["-iso-level", "3"]));
        assert!(args.windows(2).any(|w| w == ["-b", "boot/etfsboot.com"]));
        assert!(
            args.windows(2)
                .any(|w| w == ["-e", "efi/microsoft/boot/efisys_noprompt.bin"])
        );
        assert_eq!(
            args[args.len() - 2],
            "/cygdrive/e/Готовые образы/Win11 Custom.iso"
        );
        assert_eq!(
            args[args.len() - 1],
            "/cygdrive/c/Мои проекты/ISOCraft App/iso_root"
        );
    }

    #[tokio::test]
    async fn build_bootable_iso_preserves_existing_iso_when_no_builder_is_available() {
        let dir = std::env::temp_dir().join(format!("w11_iso_pres_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let iso_root = dir.join("iso_root");
        fs::create_dir_all(iso_root.join("boot")).unwrap();
        fs::create_dir_all(iso_root.join("efi").join("microsoft").join("boot")).unwrap();
        fs::write(iso_root.join("boot").join("etfsboot.com"), b"bios").unwrap();
        fs::write(
            iso_root
                .join("efi")
                .join("microsoft")
                .join("boot")
                .join("efisys_noprompt.bin"),
            b"uefi",
        )
        .unwrap();

        let existing_out = dir.join("existing.iso");
        fs::write(&existing_out, b"KEEP_THIS_ISO").unwrap();

        let untrusted_oscdimg = dir.join("oscdimg.exe");
        fs::write(&untrusted_oscdimg, b"fake").unwrap();

        let mut logs = Vec::new();
        let err = build_bootable_iso(
            IsoBuildOptions {
                iso_root: &iso_root,
                output_iso: &existing_out,
                volume_label: "WIN11",
                uefi_no_prompt: true,
                autounattend_path: None,
                autounattend_xml_override: None,
                add_generic_ei_cfg: false,
                oscdimg_path: Some(&untrusted_oscdimg),
                xorriso_path: None,
            },
            None,
            |msg| logs.push(msg.to_string()),
        )
        .await
        .unwrap_err();

        assert_eq!(err.code, ErrorCode::NoIsoBuilderAvailable);
        assert_eq!(fs::read(&existing_out).unwrap(), b"KEEP_THIS_ISO");
        assert!(logs.iter().any(|l| l.contains("falling back to xorriso")));

        let _ = fs::remove_dir_all(&dir);
    }
}
