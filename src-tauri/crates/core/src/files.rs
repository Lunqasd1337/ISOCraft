use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use crate::error::{ApiError, CoreResult, ErrorCode};
use crate::fs_utils::{
    DEFAULT_COPY_BUFFER_SIZE, copy_file_cancellable_with_buf, is_symlink_or_reparse,
    is_unc_or_device_path, is_windows_reserved_name, prepare_file_for_overwrite,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FileTarget {
    InstallWim,
    IsoRoot,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConflictPolicy {
    #[default]
    Overwrite,
    Skip,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileScanResult {
    pub path: String,
    pub is_directory: bool,
    pub file_count: usize,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileInjectionItem {
    pub source_path: String,
    pub is_directory: bool,
    pub target: FileTarget,
    pub destination_path: String,
    #[serde(default)]
    pub conflict_policy: ConflictPolicy,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FilesBuildPlan {
    pub items: Vec<FileInjectionItem>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileInjectionReport {
    pub copied_files: usize,
    pub skipped_files: usize,
    pub created_dirs: usize,
}

/// Normalizes a relative Windows destination directory path inside `mount_install` or `iso_root`.
/// Empty input (or `"/"` / `"\\"`) maps to the root (`PathBuf::new()`).
/// Rejects drive letters, UNC paths, traversal segments (`.`, `..`), empty internal segments, and invalid filename chars.
pub fn normalize_destination_dir(raw_dest: &str) -> CoreResult<PathBuf> {
    let trimmed = raw_dest.trim();
    if trimmed.is_empty() {
        return Ok(PathBuf::new());
    }

    let unified = trimmed.replace('/', "\\");
    if unified.starts_with("\\\\") {
        return Err(ApiError::new(
            ErrorCode::FileUncNotAllowed,
            "UNC network paths are not allowed as a destination path.",
        ));
    }
    if unified.contains(':') {
        return Err(ApiError::new(
            ErrorCode::FileDriveLetterNotAllowed,
            "Drive letters or ':' characters are not allowed in destination path.",
        ));
    }

    for ch in unified.chars() {
        if matches!(ch, '<' | '>' | '"' | '|' | '?' | '*') || (ch as u32) <= 0x1F {
            return Err(ApiError::new(
                ErrorCode::FileInvalidChar,
                format!("Destination path contains invalid Windows path character: '{ch}'."),
            )
            .with_param("char", ch.to_string()));
        }
    }

    let stripped = unified.trim_matches('\\');
    if stripped.is_empty() {
        return Ok(PathBuf::new());
    }

    let mut out = PathBuf::new();
    for seg in stripped.split('\\') {
        if seg.is_empty() {
            return Err(ApiError::new(
                ErrorCode::FileEmptySegment,
                "Destination path contains an empty path segment.",
            ));
        }
        let seg_trimmed = seg.trim_end_matches([' ', '.']);
        if seg == "."
            || seg == ".."
            || seg_trimmed.is_empty()
            || seg != seg_trimmed
            || is_windows_reserved_name(seg)
        {
            return Err(ApiError::new(
                ErrorCode::FileInvalidSegment,
                format!(
                    "Path traversal or invalid segment '{seg}' is not allowed in destination path."
                ),
            )
            .with_param("segment", seg));
        }
        out.push(seg);
    }

    Ok(out)
}

fn rel_path_to_lower_backslash(rel_path: &Path) -> CoreResult<String> {
    let mut parts: Vec<String> = Vec::new();
    for comp in rel_path.components() {
        match comp {
            Component::Normal(s) => {
                let raw = s.to_string_lossy();
                parts.push(raw.trim_end_matches([' ', '.']).to_ascii_lowercase());
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                let path_str = rel_path.to_string_lossy().to_string();
                return Err(ApiError::new(
                    ErrorCode::FileNonRelativeComponent,
                    format!("Invalid non-relative component in destination path '{path_str}'."),
                )
                .with_param("path", path_str));
            }
        }
    }
    Ok(parts.join("\\"))
}

/// Blocks critical system registry hives in `install.wim` and boot/install payload files in ISO root.
pub fn check_protected_relative_path(target: &FileTarget, rel_path: &Path) -> CoreResult<()> {
    let norm = rel_path_to_lower_backslash(rel_path)?;
    if norm.is_empty() {
        return Ok(());
    }
    let rel_str = rel_path.to_string_lossy().to_string();

    match target {
        FileTarget::InstallWim => {
            if norm == "windows\\system32\\config"
                || norm.starts_with("windows\\system32\\config\\")
            {
                return Err(ApiError::new(
                    ErrorCode::FileProtectedSystemHive,
                    format!(
                        "Protected system path cannot be modified via file copy: '{rel_str}'. Use the Registry screen instead."
                    ),
                )
                .with_param("path", rel_str));
            }
            if let Some(after) = norm.strip_prefix("users\\default\\") {
                let first_seg = after.split('\\').next().unwrap_or("");
                if first_seg == "ntuser.dat"
                    || first_seg.starts_with("ntuser.dat.log")
                    || first_seg.ends_with(".blf")
                    || first_seg.ends_with(".regtrans-ms")
                {
                    return Err(ApiError::new(
                        ErrorCode::FileProtectedDefaultUserHive,
                        format!(
                            "Protected Default user hive cannot be modified via file copy: '{rel_str}'. Use the Registry screen instead."
                        ),
                    )
                    .with_param("path", rel_str));
                }
            }
        }
        FileTarget::IsoRoot => {
            const PROTECTED_ISO_FILES: [&str; 11] = [
                "sources\\install.wim",
                "sources\\install.esd",
                "sources\\boot.wim",
                "boot\\etfsboot.com",
                "efi\\microsoft\\boot\\efisys.bin",
                "efi\\microsoft\\boot\\efisys_noprompt.bin",
                "bootmgr",
                "bootmgr.efi",
                "efi\\boot\\bootx64.efi",
                "boot\\bcd",
                "efi\\microsoft\\boot\\bcd",
            ];
            if PROTECTED_ISO_FILES
                .iter()
                .any(|&p| norm == p || norm.starts_with(&format!("{p}\\")))
            {
                return Err(ApiError::new(
                    ErrorCode::FileProtectedIsoFile,
                    format!("Protected ISO boot/image file cannot be overwritten: '{rel_str}'."),
                )
                .with_param("path", rel_str));
            }
            if let Some(file_part) = norm.strip_prefix("sources\\") {
                let first_seg = file_part.split('\\').next().unwrap_or("");
                if first_seg.starts_with("install") && first_seg.ends_with(".swm") {
                    return Err(ApiError::new(
                        ErrorCode::FileProtectedIsoSwm,
                        format!(
                            "Protected ISO split image file cannot be overwritten: '{rel_str}'."
                        ),
                    )
                    .with_param("path", rel_str));
                }
            }
        }
    }

    Ok(())
}

struct VerifiedTargetDirCache {
    target_root: PathBuf,
    canon_root: Option<PathBuf>,
    verified_dirs: HashSet<String>,
}

impl VerifiedTargetDirCache {
    fn new(target_root: &Path) -> CoreResult<Self> {
        let root_meta = fs::symlink_metadata(target_root).map_err(|e| {
            ApiError::unknown(format!(
                "Failed reading target root metadata '{}': {e}",
                target_root.display()
            ))
        })?;
        if is_symlink_or_reparse(&root_meta) {
            let path_str = target_root.to_string_lossy().to_string();
            return Err(ApiError::new(
                ErrorCode::SymlinkNotAllowed,
                format!("Target root '{path_str}' must not be a symbolic link or reparse point."),
            )
            .with_param("path", path_str));
        }
        if !root_meta.is_dir() {
            return Err(ApiError::unknown(format!(
                "Target root '{}' is not a directory.",
                target_root.display()
            )));
        }
        let canon_root = fs::canonicalize(target_root).ok();
        let mut verified_dirs = HashSet::new();
        verified_dirs.insert(String::new());
        Ok(Self {
            target_root: target_root.to_path_buf(),
            canon_root,
            verified_dirs,
        })
    }

    fn verify_rel_path(&mut self, rel_path: &Path) -> CoreResult<()> {
        let mut cur = self.target_root.clone();
        let mut key = String::new();
        for comp in rel_path.components() {
            match comp {
                Component::CurDir => {}
                Component::Normal(seg) => {
                    cur.push(seg);
                    if !key.is_empty() {
                        key.push('\\');
                    }
                    key.push_str(
                        &seg.to_string_lossy()
                            .trim_end_matches([' ', '.'])
                            .to_ascii_lowercase(),
                    );
                    if self.verified_dirs.contains(&key) {
                        continue;
                    }
                    match fs::symlink_metadata(&cur) {
                        Ok(meta) => {
                            if is_symlink_or_reparse(&meta) {
                                let path_str = rel_path.to_string_lossy().to_string();
                                return Err(ApiError::new(
                                    ErrorCode::SymlinkNotAllowed,
                                    format!(
                                        "Destination path traverses a symbolic link or NTFS junction inside target image: '{path_str}'."
                                    ),
                                )
                                .with_param("path", path_str));
                            }
                            if let (Some(cr), Ok(cc)) = (&self.canon_root, fs::canonicalize(&cur))
                                && !cc.starts_with(cr)
                            {
                                return Err(ApiError::unknown(format!(
                                    "Destination path escapes target root '{}': '{}'.",
                                    self.target_root.display(),
                                    rel_path.display()
                                )));
                            }
                            if meta.is_dir() {
                                self.verified_dirs.insert(key.clone());
                            }
                        }
                        Err(e) if e.kind() == ErrorKind::NotFound => break,
                        Err(e) => {
                            let path_str = cur.to_string_lossy().to_string();
                            return Err(ApiError::new(
                                ErrorCode::FileInspectFailed,
                                format!("Failed inspecting destination path '{path_str}': {e}"),
                            )
                            .with_param("path", path_str)
                            .with_param("details", e.to_string()));
                        }
                    }
                }
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    let path_str = rel_path.to_string_lossy().to_string();
                    return Err(ApiError::new(
                        ErrorCode::FileNonRelativeComponent,
                        format!("Invalid non-relative component in destination path '{path_str}'."),
                    )
                    .with_param("path", path_str));
                }
            }
        }
        Ok(())
    }

    fn mark_verified_dir(&mut self, rel_dir: &Path) {
        let mut cur = PathBuf::new();
        for comp in rel_dir.components() {
            if let Component::Normal(seg) = comp {
                cur.push(seg);
                if let Ok(key) = rel_path_to_lower_backslash(&cur) {
                    self.verified_dirs.insert(key);
                }
            }
        }
    }
}

/// Verifies that no existing path segment along `target_root / rel_path` is a symlink or NTFS reparse point
/// (preventing escape out of `mount_install` via Windows compatibility junctions such as `Users\All Users`).
pub fn check_target_no_reparse_escape(target_root: &Path, rel_path: &Path) -> CoreResult<()> {
    VerifiedTargetDirCache::new(target_root)?.verify_rel_path(rel_path)
}

fn validate_file_injection_header(item: &FileInjectionItem) -> CoreResult<(PathBuf, PathBuf)> {
    let trimmed_src = item.source_path.trim();
    if trimmed_src.is_empty() {
        return Err(ApiError::new(
            ErrorCode::FilePathEmpty,
            "Custom file or folder path must not be empty.",
        ));
    }
    let src = PathBuf::from(trimmed_src);
    if is_unc_or_device_path(&src) {
        return Err(ApiError::new(
            ErrorCode::UncPathNotAllowed,
            format!("UNC network or device paths are not allowed for '{trimmed_src}'."),
        )
        .with_param("path", trimmed_src));
    }
    let src_meta = fs::symlink_metadata(&src).map_err(|_| {
        ApiError::new(
            ErrorCode::FilePathNotFound,
            format!("Custom file or folder does not exist: '{trimmed_src}'"),
        )
        .with_param("path", trimmed_src)
    })?;
    if is_symlink_or_reparse(&src_meta) {
        return Err(ApiError::new(
            ErrorCode::SymlinkNotAllowed,
            format!(
                "Symbolic links and junctions are not supported as custom sources: '{trimmed_src}'"
            ),
        )
        .with_param("path", trimmed_src));
    }

    if item.is_directory && !src_meta.is_dir() {
        return Err(ApiError::unknown(format!(
            "Expected a directory for custom file rule, got file: '{trimmed_src}'"
        )));
    }
    if !item.is_directory && !src_meta.is_file() {
        return Err(ApiError::unknown(format!(
            "Expected a file for custom file rule, got directory: '{trimmed_src}'"
        )));
    }

    let entry_name = src.file_name().ok_or_else(|| {
        ApiError::unknown(format!(
            "Source path has no valid file or folder name: '{trimmed_src}'"
        ))
    })?;
    let entry_name_str = entry_name.to_string_lossy().to_string();
    if is_windows_reserved_name(&entry_name_str) {
        return Err(ApiError::new(
            ErrorCode::FileInvalidSegment,
            format!("Source entry name '{entry_name_str}' is a reserved Windows device name."),
        )
        .with_param("segment", entry_name_str));
    }

    let dest_dir = normalize_destination_dir(&item.destination_path)?;
    let full_rel = if dest_dir.as_os_str().is_empty() {
        PathBuf::from(entry_name)
    } else {
        dest_dir.join(entry_name)
    };

    check_protected_relative_path(&item.target, &full_rel)?;
    Ok((src, full_rel))
}

fn collect_directory_entries<C>(
    src_root: &Path,
    rel_base: &Path,
    target: &FileTarget,
    is_cancelled: &C,
) -> CoreResult<Vec<(PathBuf, PathBuf, bool)>>
where
    C: Fn() -> bool,
{
    let mut collected = Vec::new();
    let mut stack: Vec<(PathBuf, PathBuf)> = vec![(src_root.to_path_buf(), rel_base.to_path_buf())];
    while let Some((cur_src, cur_rel)) = stack.pop() {
        if is_cancelled() {
            return Err(ApiError::cancelled());
        }
        let entries = fs::read_dir(&cur_src).map_err(|e| {
            let path_str = cur_src.to_string_lossy().to_string();
            ApiError::new(
                ErrorCode::FileReadFolderFailed,
                format!("Failed reading custom directory '{path_str}': {e}"),
            )
            .with_param("path", path_str)
            .with_param("details", e.to_string())
        })?;
        for entry in entries {
            if is_cancelled() {
                return Err(ApiError::cancelled());
            }
            let entry = entry.map_err(|e| {
                let path_str = cur_src.to_string_lossy().to_string();
                ApiError::new(
                    ErrorCode::FileReadFolderFailed,
                    format!("Failed iterating custom directory '{path_str}': {e}"),
                )
                .with_param("path", path_str)
                .with_param("details", e.to_string())
            })?;
            let child_path = entry.path();
            let Ok(child_meta) = fs::symlink_metadata(&child_path) else {
                continue;
            };
            if is_symlink_or_reparse(&child_meta) {
                continue;
            }
            let child_name = entry.file_name();
            let child_name_str = child_name.to_string_lossy().to_string();
            if is_windows_reserved_name(&child_name_str) {
                return Err(ApiError::new(
                    ErrorCode::FileInvalidSegment,
                    format!(
                        "Source entry name '{child_name_str}' is a reserved Windows device name."
                    ),
                )
                .with_param("segment", child_name_str));
            }
            let child_rel = cur_rel.join(child_name);
            check_protected_relative_path(target, &child_rel)?;
            if child_meta.is_dir() {
                collected.push((child_path.clone(), child_rel.clone(), true));
                stack.push((child_path, child_rel));
            } else if child_meta.is_file() {
                collected.push((child_path, child_rel, false));
            }
        }
    }
    Ok(collected)
}

/// Validates a queued file/folder injection item prior to mounting images.
/// Returns the normalized relative destination path (`<destination_path>\<source_name>`).
pub fn validate_file_injection_item(item: &FileInjectionItem) -> CoreResult<PathBuf> {
    let (src, full_rel) = validate_file_injection_header(item)?;

    if item.is_directory {
        let _ = collect_directory_entries(&src, &full_rel, &item.target, &|| false)?;
    }

    Ok(full_rel)
}

/// Scans a user-chosen file or folder to inspect file count and total size.
pub fn scan_custom_file_path(path: &Path) -> CoreResult<FileScanResult> {
    let path_str = path.to_string_lossy().to_string();
    if is_unc_or_device_path(path) {
        return Err(ApiError::new(
            ErrorCode::UncPathNotAllowed,
            format!("UNC network or device paths are not allowed for '{path_str}'."),
        )
        .with_param("path", path_str));
    }

    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return Err(ApiError::new(
                ErrorCode::FilePathNotFound,
                format!("Path does not exist: {path_str}"),
            )
            .with_param("path", path_str));
        }
        Err(e) => {
            return Err(ApiError::new(
                ErrorCode::FileInspectFailed,
                format!("Failed inspecting '{path_str}': {e}"),
            )
            .with_param("path", path_str)
            .with_param("details", e.to_string()));
        }
    };

    if is_symlink_or_reparse(&meta) {
        return Err(ApiError::new(
            ErrorCode::SymlinkNotAllowed,
            format!(
                "Symbolic links and junctions are not supported as top-level custom sources: '{path_str}'"
            ),
        )
        .with_param("path", path_str));
    }

    if meta.is_file() {
        return Ok(FileScanResult {
            path: path_str,
            is_directory: false,
            file_count: 1,
            total_bytes: meta.len(),
        });
    }

    if meta.is_dir() {
        let mut file_count = 0usize;
        let mut total_bytes = 0u64;
        let mut stack: Vec<PathBuf> = vec![path.to_path_buf()];

        while let Some(dir) = stack.pop() {
            let entries = fs::read_dir(&dir).map_err(|e| {
                let dir_str = dir.to_string_lossy().to_string();
                ApiError::new(
                    ErrorCode::FileReadFolderFailed,
                    format!("Failed reading folder '{dir_str}': {e}"),
                )
                .with_param("path", dir_str)
                .with_param("details", e.to_string())
            })?;
            for entry in entries.flatten() {
                let child_path = entry.path();
                let Ok(child_meta) = fs::symlink_metadata(&child_path) else {
                    continue;
                };
                if is_symlink_or_reparse(&child_meta) {
                    continue;
                }
                if child_meta.is_dir() {
                    stack.push(child_path);
                } else if child_meta.is_file() {
                    file_count += 1;
                    total_bytes += child_meta.len();
                }
            }
        }

        return Ok(FileScanResult {
            path: path_str,
            is_directory: true,
            file_count,
            total_bytes,
        });
    }

    Err(ApiError::unknown(format!(
        "Unsupported path type: {path_str}"
    )))
}

/// Copies all queued custom files/folders matching `target_kind` into `target_root` (`mount_install` or `iso_root`).
pub fn apply_file_injections<F, C>(
    target_root: &Path,
    target_kind: FileTarget,
    items: &[FileInjectionItem],
    is_cancelled: C,
    mut on_log: F,
) -> CoreResult<FileInjectionReport>
where
    F: FnMut(&str),
    C: Fn() -> bool,
{
    let mut report = FileInjectionReport::default();
    let mut copy_buf: Option<Vec<u8>> = None;
    let mut dir_cache = VerifiedTargetDirCache::new(target_root)?;

    for item in items.iter().filter(|i| i.target == target_kind) {
        if is_cancelled() {
            return Err(ApiError::cancelled());
        }

        let (src, rel_base) = validate_file_injection_header(item)?;
        dir_cache.verify_rel_path(&rel_base)?;

        if !item.is_directory {
            let dest_file = target_root.join(&rel_base);
            if let Some(parent) = dest_file.parent()
                && fs::symlink_metadata(parent)
                    .err()
                    .is_some_and(|e| e.kind() == ErrorKind::NotFound)
            {
                fs::create_dir_all(parent).map_err(|e| {
                    ApiError::unknown(format!(
                        "Failed creating destination directory '{}': {e}",
                        parent.display()
                    ))
                })?;
                if let Some(rel_parent) = rel_base.parent() {
                    dir_cache.mark_verified_dir(rel_parent);
                }
                report.created_dirs += 1;
            }

            if let Ok(dest_meta) = fs::symlink_metadata(&dest_file) {
                if is_symlink_or_reparse(&dest_meta) {
                    let path_str = dest_file.to_string_lossy().to_string();
                    return Err(ApiError::new(
                        ErrorCode::SymlinkOverwriteBlocked,
                        format!("Refusing to overwrite symlink or reparse point at '{path_str}'."),
                    )
                    .with_param("path", path_str));
                }
                if dest_meta.is_dir() {
                    return Err(ApiError::unknown(format!(
                        "Destination path '{}' already exists as a directory and cannot be overwritten by a file.",
                        dest_file.display()
                    )));
                }
                if item.conflict_policy == ConflictPolicy::Skip {
                    report.skipped_files += 1;
                    on_log(&format!(
                        "Skipped existing file '{}' -> '{}'",
                        src.display(),
                        rel_base.display()
                    ));
                    continue;
                }
                prepare_file_for_overwrite(&dest_file)?;
            }

            let buf = copy_buf.get_or_insert_with(|| vec![0u8; DEFAULT_COPY_BUFFER_SIZE]);
            copy_file_cancellable_with_buf(&src, &dest_file, buf, &is_cancelled)?;
            report.copied_files += 1;
            on_log(&format!(
                "Copied file '{}' -> '{}'",
                src.display(),
                rel_base.display()
            ));
        } else {
            let planned = collect_directory_entries(&src, &rel_base, &target_kind, &is_cancelled)?;

            let dest_root = target_root.join(&rel_base);
            if let Ok(dest_meta) = fs::symlink_metadata(&dest_root) {
                if is_symlink_or_reparse(&dest_meta) {
                    let path_str = dest_root.to_string_lossy().to_string();
                    return Err(ApiError::new(
                        ErrorCode::SymlinkNotAllowed,
                        format!("Refusing to traverse symlink or reparse point at '{path_str}'."),
                    )
                    .with_param("path", path_str));
                }
                if !dest_meta.is_dir() {
                    return Err(ApiError::unknown(format!(
                        "Destination path '{}' already exists as a file and cannot be replaced by a directory.",
                        dest_root.display()
                    )));
                }
            } else {
                fs::create_dir_all(&dest_root).map_err(|e| {
                    ApiError::unknown(format!(
                        "Failed creating destination directory '{}': {e}",
                        dest_root.display()
                    ))
                })?;
                report.created_dirs += 1;
            }
            dir_cache.mark_verified_dir(&rel_base);

            let mut dir_copied = 0usize;
            let mut dir_skipped = 0usize;

            for (child_src, child_rel, child_is_dir) in planned {
                if is_cancelled() {
                    return Err(ApiError::cancelled());
                }

                let child_dest = target_root.join(&child_rel);
                if child_is_dir {
                    if let Ok(existing_meta) = fs::symlink_metadata(&child_dest) {
                        if is_symlink_or_reparse(&existing_meta) {
                            let path_str = child_dest.to_string_lossy().to_string();
                            return Err(ApiError::new(
                                ErrorCode::SymlinkNotAllowed,
                                format!(
                                    "Refusing to traverse symlink or reparse point at '{path_str}'."
                                ),
                            )
                            .with_param("path", path_str));
                        }
                        if !existing_meta.is_dir() {
                            return Err(ApiError::unknown(format!(
                                "Destination path '{}' already exists as a file and cannot be replaced by a directory.",
                                child_dest.display()
                            )));
                        }
                    } else {
                        fs::create_dir_all(&child_dest).map_err(|e| {
                            ApiError::unknown(format!(
                                "Failed creating destination directory '{}': {e}",
                                child_dest.display()
                            ))
                        })?;
                        report.created_dirs += 1;
                    }
                    dir_cache.mark_verified_dir(&child_rel);
                } else {
                    if let Ok(existing_meta) = fs::symlink_metadata(&child_dest) {
                        if is_symlink_or_reparse(&existing_meta) {
                            let path_str = child_dest.to_string_lossy().to_string();
                            return Err(ApiError::new(
                                ErrorCode::SymlinkOverwriteBlocked,
                                format!(
                                    "Refusing to overwrite symlink or reparse point at '{path_str}'."
                                ),
                            )
                            .with_param("path", path_str));
                        }
                        if existing_meta.is_dir() {
                            return Err(ApiError::unknown(format!(
                                "Destination path '{}' already exists as a directory and cannot be overwritten by a file.",
                                child_dest.display()
                            )));
                        }
                        if item.conflict_policy == ConflictPolicy::Skip {
                            dir_skipped += 1;
                            report.skipped_files += 1;
                            continue;
                        }
                        prepare_file_for_overwrite(&child_dest)?;
                    }
                    let buf = copy_buf.get_or_insert_with(|| vec![0u8; DEFAULT_COPY_BUFFER_SIZE]);
                    copy_file_cancellable_with_buf(&child_src, &child_dest, buf, &is_cancelled)?;
                    dir_copied += 1;
                    report.copied_files += 1;
                }
            }

            on_log(&format!(
                "Copied folder '{}' -> '{}' (copied={}, skipped={})",
                src.display(),
                rel_base.display(),
                dir_copied,
                dir_skipped
            ));
        }
    }

    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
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
    fn normalizes_and_validates_destination_paths() {
        assert_eq!(normalize_destination_dir("").unwrap(), PathBuf::new());
        assert_eq!(normalize_destination_dir("  /  ").unwrap(), PathBuf::new());
        assert_eq!(normalize_destination_dir("\\").unwrap(), PathBuf::new());
        assert_eq!(
            normalize_destination_dir("/Windows/Setup/Scripts/").unwrap(),
            PathBuf::from(r"Windows\Setup\Scripts")
        );
        assert_eq!(
            normalize_destination_dir(r"sources\$OEM$").unwrap(),
            PathBuf::from(r"sources\$OEM$")
        );

        assert!(normalize_destination_dir(r"..\Windows").is_err());
        assert!(normalize_destination_dir(r"Windows\..\System32").is_err());
        assert!(normalize_destination_dir(r"C:\Tools").is_err());
        assert!(normalize_destination_dir(r"\\server\share").is_err());
        assert!(normalize_destination_dir(r"Tools\\Sub").is_err());
        assert!(normalize_destination_dir(r"Tools\bad*name").is_err());
        assert!(normalize_destination_dir("CON").is_err());
        assert!(normalize_destination_dir("NUL").is_err());
        assert!(normalize_destination_dir("COM1.txt").is_err());
        assert!(normalize_destination_dir(r"Tools\PRN").is_err());
    }

    #[test]
    fn checks_reparse_escape_and_blocks_symlinks_when_present() {
        let base = make_temp_dir("isocraft_reparse_test");
        let target_root = base.join("mount");
        let outside = base.join("outside_host");
        fs::create_dir_all(target_root.join("Windows").join("Setup")).unwrap();
        fs::create_dir_all(&outside).unwrap();

        assert!(
            check_target_no_reparse_escape(
                &target_root,
                Path::new(r"Windows\Setup\Scripts\run.cmd")
            )
            .is_ok()
        );

        #[cfg(windows)]
        {
            let link_dir = target_root.join("AllUsersLink");
            if std::os::windows::fs::symlink_dir(&outside, &link_dir).is_ok() {
                let err = check_target_no_reparse_escape(
                    &target_root,
                    Path::new(r"AllUsersLink\Startup\evil.cmd"),
                )
                .unwrap_err();
                assert_eq!(err.code, ErrorCode::SymlinkNotAllowed);

                let src_file = base.join("payload.cmd");
                fs::write(&src_file, b"echo hi").unwrap();
                let item = FileInjectionItem {
                    source_path: src_file.to_string_lossy().to_string(),
                    is_directory: false,
                    target: FileTarget::InstallWim,
                    destination_path: r"AllUsersLink\Startup".to_string(),
                    conflict_policy: ConflictPolicy::Overwrite,
                };
                assert!(
                    apply_file_injections(
                        &target_root,
                        FileTarget::InstallWim,
                        &[item],
                        || false,
                        |_| {}
                    )
                    .is_err()
                );
                assert!(!outside.join("Startup").exists());
            }
        }

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn blocks_protected_system_and_iso_paths() {
        assert!(
            check_protected_relative_path(
                &FileTarget::InstallWim,
                Path::new(r"Windows\System32\config")
            )
            .is_err()
        );
        assert!(
            check_protected_relative_path(
                &FileTarget::InstallWim,
                Path::new(r"windows/system32/config/SOFTWARE")
            )
            .is_err()
        );
        assert!(
            check_protected_relative_path(
                &FileTarget::InstallWim,
                Path::new(r"Users\Default\NTUSER.DAT")
            )
            .is_err()
        );
        assert!(
            check_protected_relative_path(
                &FileTarget::InstallWim,
                Path::new(r"Windows\Setup\Scripts\SetupComplete.cmd")
            )
            .is_ok()
        );

        assert!(
            check_protected_relative_path(&FileTarget::IsoRoot, Path::new(r"sources\install.wim"))
                .is_err()
        );
        assert!(
            check_protected_relative_path(&FileTarget::IsoRoot, Path::new(r"sources\install2.swm"))
                .is_err()
        );
        assert!(
            check_protected_relative_path(&FileTarget::IsoRoot, Path::new(r"sources\boot.wim"))
                .is_err()
        );
        assert!(
            check_protected_relative_path(&FileTarget::IsoRoot, Path::new(r"boot\etfsboot.com"))
                .is_err()
        );
        assert!(
            check_protected_relative_path(
                &FileTarget::IsoRoot,
                Path::new(r"efi\microsoft\boot\efisys_noprompt.bin")
            )
            .is_err()
        );
        assert!(
            check_protected_relative_path(
                &FileTarget::IsoRoot,
                Path::new(r"sources\$OEM$\$$\Setup\Scripts\setup.cmd")
            )
            .is_ok()
        );
    }

    #[test]
    fn scans_custom_file_and_nested_folder() {
        let base = make_temp_dir("isocraft_files_scan");
        let folder = base.join("Tools");
        let sub = folder.join("sub");
        fs::create_dir_all(&sub).unwrap();

        let f1 = folder.join("run.cmd");
        let f2 = sub.join("readme.txt");
        fs::write(&f1, b"echo ok").unwrap();
        fs::write(&f2, b"hello").unwrap();

        let file_scan = scan_custom_file_path(&f1).unwrap();
        assert!(!file_scan.is_directory);
        assert_eq!(file_scan.file_count, 1);
        assert_eq!(file_scan.total_bytes, 7);

        let dir_scan = scan_custom_file_path(&folder).unwrap();
        assert!(dir_scan.is_directory);
        assert_eq!(dir_scan.file_count, 2);
        assert_eq!(dir_scan.total_bytes, 12);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn applies_file_and_folder_injections_with_overwrite_and_skip() {
        let base = make_temp_dir("isocraft_files_apply");
        let src_dir = base.join("src");
        let bundle = src_dir.join("MyApp");
        fs::create_dir_all(bundle.join("bin")).unwrap();

        let script = src_dir.join("SetupComplete.cmd");
        fs::write(&script, b"@echo new").unwrap();
        fs::write(bundle.join("bin").join("app.exe"), b"exe-bytes").unwrap();

        let mount = base.join("mount");
        let iso = base.join("iso");
        fs::create_dir_all(mount.join(r"Windows\Setup\Scripts")).unwrap();
        fs::create_dir_all(iso.join("sources")).unwrap();

        // Pre-populate read-only target files to verify Overwrite & Skip
        let existing_script = mount.join(r"Windows\Setup\Scripts\SetupComplete.cmd");
        fs::write(&existing_script, b"@echo old").unwrap();
        let mut ro_perms = fs::metadata(&existing_script).unwrap().permissions();
        ro_perms.set_readonly(true);
        fs::set_permissions(&existing_script, ro_perms).unwrap();

        let skip_file = src_dir.join("keep.txt");
        fs::write(&skip_file, b"from-src").unwrap();
        let existing_skip = mount.join(r"Tools\keep.txt");
        fs::create_dir_all(existing_skip.parent().unwrap()).unwrap();
        fs::write(&existing_skip, b"original-keep").unwrap();

        let items = vec![
            FileInjectionItem {
                source_path: script.to_string_lossy().to_string(),
                is_directory: false,
                target: FileTarget::InstallWim,
                destination_path: r"Windows\Setup\Scripts".to_string(),
                conflict_policy: ConflictPolicy::Overwrite,
            },
            FileInjectionItem {
                source_path: skip_file.to_string_lossy().to_string(),
                is_directory: false,
                target: FileTarget::InstallWim,
                destination_path: "Tools".to_string(),
                conflict_policy: ConflictPolicy::Skip,
            },
            FileInjectionItem {
                source_path: bundle.to_string_lossy().to_string(),
                is_directory: true,
                target: FileTarget::IsoRoot,
                destination_path: "Soft".to_string(),
                conflict_policy: ConflictPolicy::Overwrite,
            },
        ];

        let mut logs = Vec::new();
        let rep_wim = apply_file_injections(
            &mount,
            FileTarget::InstallWim,
            &items,
            || false,
            |m| logs.push(m.to_string()),
        )
        .unwrap();

        assert_eq!(rep_wim.copied_files, 1);
        assert_eq!(rep_wim.skipped_files, 1);
        assert_eq!(fs::read(&existing_script).unwrap(), b"@echo new");
        assert_eq!(fs::read(&existing_skip).unwrap(), b"original-keep");

        let rep_iso = apply_file_injections(
            &iso,
            FileTarget::IsoRoot,
            &items,
            || false,
            |m| logs.push(m.to_string()),
        )
        .unwrap();
        assert_eq!(rep_iso.copied_files, 1);
        assert_eq!(
            fs::read(iso.join(r"Soft\MyApp\bin\app.exe")).unwrap(),
            b"exe-bytes"
        );

        // Verify a folder named `sources` containing `install.wim` at ISO root is blocked
        let evil_sources = src_dir.join("sources");
        fs::create_dir_all(&evil_sources).unwrap();
        fs::write(evil_sources.join("install.wim"), b"fake").unwrap();
        let blocked_item = FileInjectionItem {
            source_path: evil_sources.to_string_lossy().to_string(),
            is_directory: true,
            target: FileTarget::IsoRoot,
            destination_path: "".to_string(),
            conflict_policy: ConflictPolicy::Overwrite,
        };
        assert!(validate_file_injection_item(&blocked_item).is_err());
        assert!(
            apply_file_injections(&iso, FileTarget::IsoRoot, &[blocked_item], || false, |_| {})
                .is_err()
        );

        // Trailing dots/spaces in destination path and nested reserved device names must be blocked
        assert!(normalize_destination_dir("Windows\\System32\\config.").is_err());
        assert!(normalize_destination_dir("sources.").is_err());
        assert!(normalize_destination_dir("sources \\sub").is_err());
        assert!(
            check_protected_relative_path(&FileTarget::IsoRoot, Path::new("sources.\\install.wim"))
                .is_err()
        );

        let nested_reserved_dir = src_dir.join("NestedReserved");
        fs::create_dir_all(&nested_reserved_dir).unwrap();
        fs::write(nested_reserved_dir.join("CON.txt"), b"x").unwrap();
        let reserved_item = FileInjectionItem {
            source_path: nested_reserved_dir.to_string_lossy().to_string(),
            is_directory: true,
            target: FileTarget::IsoRoot,
            destination_path: "Tools".to_string(),
            conflict_policy: ConflictPolicy::Overwrite,
        };
        assert!(validate_file_injection_item(&reserved_item).is_err());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn blocks_extended_protected_paths_and_rejects_unc_and_broken_symlinks() {
        assert!(
            check_protected_relative_path(
                &FileTarget::InstallWim,
                Path::new(r"Users\Default\NTUSER.DAT.LOG1")
            )
            .is_err()
        );
        assert!(
            check_protected_relative_path(
                &FileTarget::InstallWim,
                Path::new(r"Users\Default\ntuser.dat{123}.TM.blf")
            )
            .is_err()
        );
        assert!(
            check_protected_relative_path(
                &FileTarget::InstallWim,
                Path::new(r"Users\Default\ntuser.dat{123}.regtrans-ms")
            )
            .is_err()
        );
        assert!(
            check_protected_relative_path(&FileTarget::IsoRoot, Path::new(r"efi\boot\bootx64.efi"))
                .is_err()
        );
        assert!(
            check_protected_relative_path(&FileTarget::IsoRoot, Path::new(r"boot\BCD")).is_err()
        );
        assert!(
            check_protected_relative_path(
                &FileTarget::IsoRoot,
                Path::new(r"efi\microsoft\boot\BCD")
            )
            .is_err()
        );

        assert!(scan_custom_file_path(Path::new(r"\\server\share\file.txt")).is_err());

        #[cfg(windows)]
        {
            let base = make_temp_dir("isocraft_files_hidden_sys");
            let src = base.join("new.txt");
            fs::write(&src, b"updated").unwrap();

            let mount = base.join("mount");
            fs::create_dir_all(mount.join("Tools")).unwrap();
            let target = mount.join(r"Tools\new.txt");
            fs::write(&target, b"old").unwrap();

            use std::os::windows::ffi::OsStrExt;
            use windows::Win32::Storage::FileSystem::{
                FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_SYSTEM,
                FILE_FLAGS_AND_ATTRIBUTES, SetFileAttributesW,
            };
            use windows::core::PCWSTR;
            let wide: Vec<u16> = target
                .as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            unsafe {
                SetFileAttributesW(
                    PCWSTR(wide.as_ptr()),
                    FILE_FLAGS_AND_ATTRIBUTES(
                        FILE_ATTRIBUTE_HIDDEN.0
                            | FILE_ATTRIBUTE_SYSTEM.0
                            | FILE_ATTRIBUTE_READONLY.0,
                    ),
                )
                .unwrap();
            }

            let item = FileInjectionItem {
                source_path: src.to_string_lossy().to_string(),
                is_directory: false,
                target: FileTarget::InstallWim,
                destination_path: "Tools".to_string(),
                conflict_policy: ConflictPolicy::Overwrite,
            };
            let rep =
                apply_file_injections(&mount, FileTarget::InstallWim, &[item], || false, |_| {})
                    .unwrap();
            assert_eq!(rep.copied_files, 1);
            assert_eq!(fs::read(&target).unwrap(), b"updated");

            let broken_link = base.join("broken.txt");
            if std::os::windows::fs::symlink_file(base.join("missing.txt"), &broken_link).is_ok() {
                let err = scan_custom_file_path(&broken_link).unwrap_err();
                assert_eq!(err.code, ErrorCode::SymlinkNotAllowed);
            }

            let _ = fs::remove_dir_all(&base);
        }
    }
}
