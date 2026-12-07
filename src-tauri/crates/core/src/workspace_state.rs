use crate::error::{ApiError, CoreResult};
use crate::fs_utils::{is_path_strictly_within_dir, normalize_path_for_prefix, write_file_atomic};
use crate::process::run_tracked_command;
use chrono::Local;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

static WORKSPACE_STATE_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceState {
    pub active_mounts: Vec<String>,
    pub loaded_hives: Vec<String>,
    pub updated_at: String,
}

impl WorkspaceState {
    /// Returns true if any active WIM mounts or loaded offline registry hives are tracked.
    pub fn is_dirty(&self) -> bool {
        !self.active_mounts.is_empty() || !self.loaded_hives.is_empty()
    }
}

fn state_file_path(workspace_dir: &Path) -> PathBuf {
    workspace_dir.join("workspace_state.json")
}

/// Normalizes a mount directory path for case-insensitive, separator-agnostic comparisons.
pub(crate) fn normalize_mount_key(path: &Path) -> String {
    let normalized = normalize_path_for_prefix(path);
    let raw = normalized.to_string_lossy();
    let trimmed = raw.trim_end_matches(['\\', '/']);
    #[cfg(windows)]
    {
        trimmed.to_lowercase()
    }
    #[cfg(not(windows))]
    {
        trimmed.to_string()
    }
}

fn empty_workspace_state() -> WorkspaceState {
    WorkspaceState {
        active_mounts: Vec::new(),
        loaded_hives: Vec::new(),
        updated_at: Local::now().to_rfc3339(),
    }
}

fn read_workspace_state_status_unlocked(workspace_dir: &Path) -> (WorkspaceState, bool) {
    let path = state_file_path(workspace_dir);
    if path.exists() {
        match fs::read_to_string(&path) {
            Ok(raw) => match serde_json::from_str::<WorkspaceState>(&raw) {
                Ok(parsed) => return (parsed, false),
                Err(_) => return (empty_workspace_state(), true),
            },
            Err(_) => return (empty_workspace_state(), true),
        }
    }
    (empty_workspace_state(), false)
}

fn write_workspace_state_unlocked(workspace_dir: &Path, state: &WorkspaceState) -> CoreResult<()> {
    fs::create_dir_all(workspace_dir)
        .map_err(|e| ApiError::unknown(format!("Failed creating workspace directory: {e}")))?;
    let path = state_file_path(workspace_dir);
    if !state.is_dirty() {
        if path.exists() {
            fs::remove_file(&path).map_err(|e| {
                ApiError::unknown(format!("Failed removing workspace_state.json: {e}"))
            })?;
        }
        return Ok(());
    }
    let json = serde_json::to_string_pretty(state)
        .map_err(|e| ApiError::unknown(format!("Failed serializing workspace_state.json: {e}")))?;
    write_file_atomic(&path, json.as_bytes())
        .map_err(|e| ApiError::unknown(format!("Failed writing workspace_state.json: {e}")))
}

pub fn read_workspace_state_status(workspace_dir: &Path) -> (WorkspaceState, bool) {
    let _lock = WORKSPACE_STATE_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    read_workspace_state_status_unlocked(workspace_dir)
}

pub fn read_workspace_state(workspace_dir: &Path) -> WorkspaceState {
    read_workspace_state_status(workspace_dir).0
}

pub fn write_workspace_state(workspace_dir: &Path, state: &WorkspaceState) -> CoreResult<()> {
    let _lock = WORKSPACE_STATE_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    write_workspace_state_unlocked(workspace_dir, state)
}

pub fn is_mount_registered_in_state(workspace_dir: &Path, mount_dir: &Path) -> bool {
    let _lock = WORKSPACE_STATE_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let (state, _) = read_workspace_state_status_unlocked(workspace_dir);
    let target_key = normalize_mount_key(mount_dir);
    state
        .active_mounts
        .iter()
        .any(|m| normalize_mount_key(Path::new(m)) == target_key)
}

pub fn register_mount_in_state(workspace_dir: &Path, mount_dir: &Path) -> CoreResult<()> {
    let _lock = WORKSPACE_STATE_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let (mut state, _) = read_workspace_state_status_unlocked(workspace_dir);
    let target_key = normalize_mount_key(mount_dir);
    if !state
        .active_mounts
        .iter()
        .any(|existing| normalize_mount_key(Path::new(existing)) == target_key)
    {
        state
            .active_mounts
            .push(mount_dir.to_string_lossy().to_string());
    }
    state.updated_at = Local::now().to_rfc3339();
    write_workspace_state_unlocked(workspace_dir, &state)
}

pub fn unregister_mount_in_state(workspace_dir: &Path, mount_dir: &Path) -> CoreResult<()> {
    let _lock = WORKSPACE_STATE_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let (mut state, _) = read_workspace_state_status_unlocked(workspace_dir);
    let target_key = normalize_mount_key(mount_dir);
    state
        .active_mounts
        .retain(|m| normalize_mount_key(Path::new(m)) != target_key);
    state.updated_at = Local::now().to_rfc3339();
    write_workspace_state_unlocked(workspace_dir, &state)
}

pub fn register_hive_in_state(workspace_dir: &Path, hive_name: &str) -> CoreResult<()> {
    let _lock = WORKSPACE_STATE_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let (mut state, _) = read_workspace_state_status_unlocked(workspace_dir);
    if !state
        .loaded_hives
        .iter()
        .any(|h| h.eq_ignore_ascii_case(hive_name))
    {
        state.loaded_hives.push(hive_name.to_string());
    }
    state.updated_at = Local::now().to_rfc3339();
    write_workspace_state_unlocked(workspace_dir, &state)
}

pub fn unregister_hive_in_state(workspace_dir: &Path, hive_name: &str) -> CoreResult<()> {
    let _lock = WORKSPACE_STATE_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let (mut state, _) = read_workspace_state_status_unlocked(workspace_dir);
    state
        .loaded_hives
        .retain(|h| !h.eq_ignore_ascii_case(hive_name));
    state.updated_at = Local::now().to_rfc3339();
    write_workspace_state_unlocked(workspace_dir, &state)
}

pub fn parse_dism_mounted_dirs(stdout: &str) -> Vec<String> {
    let mut dirs = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if let Some((lhs, rhs)) = trimmed.split_once(':')
            && lhs.trim().eq_ignore_ascii_case("Mount Dir")
        {
            let val = rhs.trim();
            if !val.is_empty() {
                dirs.push(val.to_string());
            }
        }
    }
    dirs
}

pub async fn query_dism_mounted_dirs(dism_path: &Path, log_path: &Path) -> Option<Vec<String>> {
    let args = vec![
        "/English".to_string(),
        format!("/LogPath:{}", log_path.display()),
        "/Get-MountedImageInfo".to_string(),
    ];
    let out = run_tracked_command(&dism_path.to_string_lossy(), &args, None, None, |_| {})
        .await
        .ok()?;
    if out.exit_code != 0 {
        return None;
    }
    Some(parse_dism_mounted_dirs(&out.stdout))
}

/// Returns true only when DISM positively confirms that `mount_dir` is NOT currently mounted.
pub(crate) fn should_unregister_failed_mount(
    mount_dir: &Path,
    live_mounts: Option<&[String]>,
) -> bool {
    let Some(mounts) = live_mounts else {
        return false;
    };
    let target_key = normalize_mount_key(mount_dir);
    !mounts
        .iter()
        .any(|m| normalize_mount_key(Path::new(m)) == target_key)
}

trait DismRecoveryOps {
    fn query_mounted_dirs(&mut self) -> impl Future<Output = Option<Vec<String>>> + Send;
    fn discard_mount<F: FnMut(&str) + Send>(
        &mut self,
        mount: &str,
        on_log: &mut F,
    ) -> impl Future<Output = Result<(), String>> + Send;
    fn cleanup_wim<F: FnMut(&str) + Send>(
        &mut self,
        on_log: &mut F,
    ) -> impl Future<Output = Result<(), String>> + Send;
}

struct RealDismRecoveryOps<'a> {
    dism_path: &'a Path,
    log_path: &'a Path,
}

impl DismRecoveryOps for RealDismRecoveryOps<'_> {
    async fn query_mounted_dirs(&mut self) -> Option<Vec<String>> {
        query_dism_mounted_dirs(self.dism_path, self.log_path).await
    }

    async fn discard_mount<F: FnMut(&str) + Send>(
        &mut self,
        mount: &str,
        on_log: &mut F,
    ) -> Result<(), String> {
        let args = vec![
            "/English".to_string(),
            format!("/LogPath:{}", self.log_path.display()),
            "/Unmount-Image".to_string(),
            format!("/MountDir:{mount}"),
            "/Discard".to_string(),
        ];
        match run_tracked_command(&self.dism_path.to_string_lossy(), &args, None, None, |l| {
            if !l.trim().is_empty() {
                on_log(l);
            }
        })
        .await
        {
            Ok(out) if out.exit_code == 0 => Ok(()),
            Ok(out) => Err(format!(
                "DISM /Unmount-Image /Discard failed for '{mount}' (code {})",
                out.exit_code
            )),
            Err(err) => Err(format!(
                "DISM /Unmount-Image /Discard failed for '{mount}': {err}"
            )),
        }
    }

    async fn cleanup_wim<F: FnMut(&str) + Send>(&mut self, on_log: &mut F) -> Result<(), String> {
        let cleanup_args = vec![
            "/English".to_string(),
            format!("/LogPath:{}", self.log_path.display()),
            "/Cleanup-Wim".to_string(),
        ];
        match run_tracked_command(
            &self.dism_path.to_string_lossy(),
            &cleanup_args,
            None,
            None,
            |l| {
                if !l.trim().is_empty() {
                    on_log(l);
                }
            },
        )
        .await
        {
            Ok(out) if out.exit_code == 0 => Ok(()),
            Ok(out) => Err(format!("DISM /Cleanup-Wim failed (code {})", out.exit_code)),
            Err(err) => Err(format!("DISM /Cleanup-Wim failed: {err}")),
        }
    }
}

fn push_unique_mount(mounts: &mut Vec<String>, candidate: &str) {
    let key = normalize_mount_key(Path::new(candidate));
    if !mounts
        .iter()
        .any(|existing| normalize_mount_key(Path::new(existing)) == key)
    {
        mounts.push(candidate.to_string());
    }
}

pub async fn recover_workspace_async<U, F>(
    dism_path: &Path,
    workspace_dir: &Path,
    unload_hive: U,
    on_log: F,
) -> CoreResult<()>
where
    U: FnMut(&str) -> CoreResult<()> + Send,
    F: FnMut(&str) + Send,
{
    let log_path = workspace_dir.join("dism.log");
    let mut ops = RealDismRecoveryOps {
        dism_path,
        log_path: &log_path,
    };
    recover_workspace_with_ops(workspace_dir, &mut ops, unload_hive, on_log).await
}

async fn check_strictly_within_workspace(path: PathBuf, workspace: PathBuf) -> bool {
    tokio::task::spawn_blocking(move || is_path_strictly_within_dir(&path, &workspace))
        .await
        .unwrap_or(false)
}

async fn recover_workspace_with_ops<O, U, F>(
    workspace_dir: &Path,
    ops: &mut O,
    mut unload_hive: U,
    mut on_log: F,
) -> CoreResult<()>
where
    O: DismRecoveryOps,
    U: FnMut(&str) -> CoreResult<()> + Send,
    F: FnMut(&str) + Send,
{
    let ws_for_read = workspace_dir.to_path_buf();
    let (state, is_corrupted) =
        tokio::task::spawn_blocking(move || read_workspace_state_status(&ws_for_read))
            .await
            .map_err(|e| ApiError::unknown(format!("Workspace state read task failed: {e}")))?;
    if is_corrupted {
        on_log(
            "Detected corrupted workspace_state.json; running DISM cleanup and resetting state...",
        );
    }

    let mut remaining_hives = Vec::new();
    let mut remaining_mounts = Vec::new();
    let mut missing_dir_mounts = Vec::new();
    let mut errors = Vec::new();

    // Unload any stale offline registry hives strictly BEFORE discarding WIM mounts
    for hive_name in &state.loaded_hives {
        on_log(&format!("Unloading stale registry hive: HKLM\\{hive_name}"));
        if let Err(err) = unload_hive(hive_name) {
            let msg = format!("Failed unloading hive HKLM\\{hive_name}: {err}");
            on_log(&msg);
            errors.push(msg);
            remaining_hives.push(hive_name.clone());
        }
    }

    let live_mounts = ops.query_mounted_dirs().await;
    let live_mount_keys: Option<HashSet<String>> = live_mounts.as_ref().map(|dirs| {
        dirs.iter()
            .map(|d| normalize_mount_key(Path::new(d)))
            .collect()
    });

    let mut mounts_to_recover = Vec::new();
    let mut seen_keys = HashSet::new();
    for mount in &state.active_mounts {
        if seen_keys.insert(normalize_mount_key(Path::new(mount))) {
            mounts_to_recover.push(mount.clone());
        }
    }

    if is_corrupted {
        if let Some(ref live_dirs) = live_mounts {
            for live_dir in live_dirs {
                let live_path = PathBuf::from(live_dir);
                if check_strictly_within_workspace(live_path.clone(), workspace_dir.to_path_buf())
                    .await
                    && seen_keys.insert(normalize_mount_key(&live_path))
                {
                    on_log(&format!(
                        "Discovered active DISM mount inside workspace while recovering corrupted state: '{live_dir}'"
                    ));
                    mounts_to_recover.push(live_dir.clone());
                }
            }
        } else {
            let msg = "DISM /Get-MountedImageInfo failed while recovering corrupted workspace_state.json.".to_string();
            on_log(&msg);
            errors.push(msg);
        }
    }

    for mount in &mounts_to_recover {
        let mount_path = PathBuf::from(mount);
        if !check_strictly_within_workspace(mount_path.clone(), workspace_dir.to_path_buf()).await {
            let msg =
                format!("Refusing to discard stale mount outside workspace directory: '{mount}'");
            on_log(&msg);
            errors.push(msg);
            push_unique_mount(&mut remaining_mounts, mount);
            continue;
        }
        let norm_mount = normalize_mount_key(&mount_path);
        if let Some(ref live) = live_mount_keys
            && !live.contains(&norm_mount)
        {
            on_log(&format!(
                "Stale mount entry '{mount}' is no longer mounted in DISM; clearing state."
            ));
            continue;
        }
        if tokio::fs::try_exists(&mount_path).await.unwrap_or(false) {
            on_log(&format!("Discarding stale WIM mount: {mount}"));
            if let Err(msg) = ops.discard_mount(mount, &mut on_log).await {
                on_log(&msg);
                errors.push(msg);
                push_unique_mount(&mut remaining_mounts, mount);
            }
        } else {
            on_log(&format!(
                "Mount directory '{mount}' no longer exists on disk; deferring cleanup to DISM /Cleanup-Wim."
            ));
            push_unique_mount(&mut missing_dir_mounts, mount);
        }
    }

    on_log("Running DISM /Cleanup-Wim...");
    let cleanup_ok = match ops.cleanup_wim(&mut on_log).await {
        Ok(()) => true,
        Err(msg) => {
            on_log(&msg);
            errors.push(msg);
            false
        }
    };

    if !cleanup_ok {
        for mount in &missing_dir_mounts {
            push_unique_mount(&mut remaining_mounts, mount);
        }
    } else if !remaining_mounts.is_empty() || !missing_dir_mounts.is_empty() {
        if let Some(after_dirs) = ops.query_mounted_dirs().await {
            let after_keys: HashSet<String> = after_dirs
                .iter()
                .map(|d| normalize_mount_key(Path::new(d)))
                .collect();
            let before_len = remaining_mounts.len();
            let mut filtered_remaining = Vec::with_capacity(remaining_mounts.len());
            for m in remaining_mounts {
                let within =
                    check_strictly_within_workspace(PathBuf::from(&m), workspace_dir.to_path_buf())
                        .await;
                if !within || after_keys.contains(&normalize_mount_key(Path::new(&m))) {
                    filtered_remaining.push(m);
                }
            }
            remaining_mounts = filtered_remaining;
            if remaining_mounts.len() < before_len && remaining_mounts.is_empty() {
                errors.retain(|e| !e.contains("DISM /Unmount-Image /Discard failed"));
            }
            for mount in &missing_dir_mounts {
                if after_keys.contains(&normalize_mount_key(Path::new(mount))) {
                    let msg = format!(
                        "Orphaned mount '{mount}' still reported by DISM after /Cleanup-Wim"
                    );
                    on_log(&msg);
                    errors.push(msg);
                    push_unique_mount(&mut remaining_mounts, mount);
                }
            }
        } else {
            for mount in &missing_dir_mounts {
                push_unique_mount(&mut remaining_mounts, mount);
            }
        }
    }

    let preserve_corrupted_file = is_corrupted
        && remaining_mounts.is_empty()
        && remaining_hives.is_empty()
        && (live_mounts.is_none() || !cleanup_ok);

    if !preserve_corrupted_file {
        let next_state = WorkspaceState {
            active_mounts: remaining_mounts,
            loaded_hives: remaining_hives,
            updated_at: Local::now().to_rfc3339(),
        };
        let ws_for_write = workspace_dir.to_path_buf();
        tokio::task::spawn_blocking(move || write_workspace_state(&ws_for_write, &next_state))
            .await
            .map_err(|e| ApiError::unknown(format!("Workspace state write task failed: {e}")))??;
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(ApiError::unknown(format!(
            "Workspace recovery completed with errors: {}",
            errors.join("; ")
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn make_temp_dir(label: &str) -> PathBuf {
        let id = TEST_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "isocraft_ws_test_{label}_{}_{}",
            std::process::id(),
            id
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    struct FakeDismRecoveryOps {
        query_responses: VecDeque<Option<Vec<String>>>,
        discard_results: Vec<Result<(), String>>,
        cleanup_result: Result<(), String>,
        discarded_mounts: Vec<String>,
        cleanup_called: bool,
    }

    impl FakeDismRecoveryOps {
        fn new(
            query_responses: Vec<Option<Vec<String>>>,
            cleanup_result: Result<(), String>,
        ) -> Self {
            Self {
                query_responses: VecDeque::from(query_responses),
                discard_results: Vec::new(),
                cleanup_result,
                discarded_mounts: Vec::new(),
                cleanup_called: false,
            }
        }
    }

    impl DismRecoveryOps for FakeDismRecoveryOps {
        async fn query_mounted_dirs(&mut self) -> Option<Vec<String>> {
            self.query_responses.pop_front().unwrap_or(None)
        }

        async fn discard_mount<F: FnMut(&str) + Send>(
            &mut self,
            mount: &str,
            _on_log: &mut F,
        ) -> Result<(), String> {
            self.discarded_mounts.push(mount.to_string());
            if !self.discard_results.is_empty() {
                self.discard_results.remove(0)
            } else {
                Ok(())
            }
        }

        async fn cleanup_wim<F: FnMut(&str) + Send>(
            &mut self,
            _on_log: &mut F,
        ) -> Result<(), String> {
            self.cleanup_called = true;
            self.cleanup_result.clone()
        }
    }

    #[test]
    fn workspace_state_roundtrip_and_cleanup() {
        let dir = make_temp_dir("roundtrip");
        let mount = dir.join("mount");

        register_mount_in_state(&dir, &mount).unwrap();
        register_hive_in_state(&dir, "ISOCRAFT_123_SOFTWARE").unwrap();
        let st = read_workspace_state(&dir);
        assert_eq!(st.active_mounts.len(), 1);
        assert_eq!(st.loaded_hives, vec!["ISOCRAFT_123_SOFTWARE"]);
        assert!(st.is_dirty());
        assert!(dir.join("workspace_state.json").exists());

        unregister_hive_in_state(&dir, "ISOCRAFT_123_SOFTWARE").unwrap();
        assert!(dir.join("workspace_state.json").exists());

        unregister_mount_in_state(&dir, &mount).unwrap();
        let st2 = read_workspace_state(&dir);
        assert!(st2.active_mounts.is_empty());
        assert!(st2.loaded_hives.is_empty());
        assert!(!st2.is_dirty());
        assert!(!dir.join("workspace_state.json").exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn register_and_unregister_mount_are_case_and_unicode_insensitive() {
        let dir = make_temp_dir("ci_unicode");

        let m1 = Path::new(r"C:\Work\Сборка\Mount");
        let m2 = Path::new(r"c:\work\сборка\mount\");
        let m3 = Path::new(r"\\?\C:\Work\Сборка\MOUNT");

        register_mount_in_state(&dir, m1).unwrap();
        register_mount_in_state(&dir, m2).unwrap();
        register_mount_in_state(&dir, m3).unwrap();

        let st = read_workspace_state(&dir);
        assert_eq!(st.active_mounts.len(), 1);
        assert!(is_mount_registered_in_state(&dir, m1));
        assert!(is_mount_registered_in_state(&dir, m2));
        assert!(is_mount_registered_in_state(&dir, m3));

        unregister_mount_in_state(&dir, m2).unwrap();
        assert!(!is_mount_registered_in_state(&dir, m1));
        assert!(!dir.join("workspace_state.json").exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_dism_mounted_dirs_and_detects_corrupted_state() {
        let dism_out = "\
Deployment Image Servicing and Management tool\r\n\
Mounted images:\r\n\
\r\n\
Mount Dir : C:\\ISOCraft\\work\\session_current\\mount_install\r\n\
Image File : C:\\ISOCraft\\work\\session_current\\work\\install.wim\r\n\
Image Index : 1\r\n\
Mounted Read/Write : Yes\r\n\
Status : Ok\r\n\
\r\n\
Mount Dir : D:\\Temp\\mount_boot\r\n\
Status : Needs Remount\r\n";
        let dirs = parse_dism_mounted_dirs(dism_out);
        assert_eq!(
            dirs,
            vec![
                r"C:\ISOCraft\work\session_current\mount_install",
                r"D:\Temp\mount_boot"
            ]
        );

        let dir = make_temp_dir("corrupt");
        fs::write(dir.join("workspace_state.json"), b"{broken json").unwrap();
        let (st, corrupted) = read_workspace_state_status(&dir);
        assert!(corrupted);
        assert!(st.active_mounts.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn should_unregister_failed_mount_respects_dism_state() {
        let target = Path::new(r"C:\Work\Сборка\Mount");
        assert!(!should_unregister_failed_mount(target, None));

        let present_same = vec![r"C:\Work\Сборка\Mount".to_string()];
        assert!(!should_unregister_failed_mount(target, Some(&present_same)));

        let present_diff_case_slash = vec![r"c:\work\сборка\mount\".to_string()];
        assert!(!should_unregister_failed_mount(
            target,
            Some(&present_diff_case_slash)
        ));

        let present_verbatim = vec![r"\\?\C:\Work\Сборка\MOUNT".to_string()];
        assert!(!should_unregister_failed_mount(
            target,
            Some(&present_verbatim)
        ));

        let other_only = vec![r"C:\Work\Other\Mount".to_string()];
        assert!(should_unregister_failed_mount(target, Some(&other_only)));

        let empty: Vec<String> = Vec::new();
        assert!(should_unregister_failed_mount(target, Some(&empty)));
    }

    #[tokio::test]
    async fn recover_corrupted_state_unions_live_mounts_strictly_within_workspace() {
        let dir = make_temp_dir("corrupt_union");
        let outside_dir = make_temp_dir("outside");
        let inside_mount = dir.join("session_current").join("mount_install");
        let outside_mount = outside_dir.join("external_mount");
        fs::create_dir_all(&inside_mount).unwrap();
        fs::create_dir_all(&outside_mount).unwrap();
        fs::write(dir.join("workspace_state.json"), b"{corrupt").unwrap();

        let mut ops = FakeDismRecoveryOps::new(
            vec![Some(vec![
                inside_mount.to_string_lossy().to_string(),
                outside_mount.to_string_lossy().to_string(),
            ])],
            Ok(()),
        );

        let res = recover_workspace_with_ops(&dir, &mut ops, |_| Ok(()), |_| {}).await;
        assert!(res.is_ok(), "unexpected error: {res:?}");
        assert_eq!(
            ops.discarded_mounts,
            vec![inside_mount.to_string_lossy().to_string()]
        );
        assert!(ops.cleanup_called);
        assert!(!dir.join("workspace_state.json").exists());

        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&outside_dir);
    }

    #[tokio::test]
    async fn recover_corrupted_state_preserves_corrupted_file_when_dism_query_fails() {
        let dir = make_temp_dir("corrupt_query_fail");
        fs::write(dir.join("workspace_state.json"), b"{corrupt").unwrap();

        let mut ops = FakeDismRecoveryOps::new(vec![None], Ok(()));

        let res = recover_workspace_with_ops(&dir, &mut ops, |_| Ok(()), |_| {}).await;
        assert!(res.is_err());
        assert!(dir.join("workspace_state.json").exists());
        let (_, is_corrupted) = read_workspace_state_status(&dir);
        assert!(is_corrupted);

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn recover_keeps_missing_mount_dir_when_cleanup_wim_fails() {
        let dir = make_temp_dir("missing_cleanup_fail");
        let missing_mount = dir.join("session_current").join("mount_missing");
        register_mount_in_state(&dir, &missing_mount).unwrap();

        let mut ops = FakeDismRecoveryOps::new(
            vec![Some(vec![missing_mount.to_string_lossy().to_string()])],
            Err("DISM /Cleanup-Wim failed (code 50)".to_string()),
        );

        let res = recover_workspace_with_ops(&dir, &mut ops, |_| Ok(()), |_| {}).await;
        assert!(res.is_err());
        assert!(ops.discarded_mounts.is_empty());
        assert!(dir.join("workspace_state.json").exists());
        let st = read_workspace_state(&dir);
        assert_eq!(
            st.active_mounts,
            vec![missing_mount.to_string_lossy().to_string()]
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn recover_clears_missing_mount_dir_when_cleanup_wim_succeeds() {
        let dir = make_temp_dir("missing_cleanup_ok");
        let missing_mount = dir.join("session_current").join("mount_missing");
        register_mount_in_state(&dir, &missing_mount).unwrap();

        let mut ops = FakeDismRecoveryOps::new(
            vec![
                Some(vec![missing_mount.to_string_lossy().to_string()]),
                Some(Vec::new()),
            ],
            Ok(()),
        );

        let res = recover_workspace_with_ops(&dir, &mut ops, |_| Ok(()), |_| {}).await;
        assert!(res.is_ok(), "unexpected error: {res:?}");
        assert!(!dir.join("workspace_state.json").exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn recover_clears_discard_error_when_cleanup_wim_resolves_mount() {
        let dir = make_temp_dir("discard_resolved_by_cleanup");
        let mount = dir.join("session_current").join("mount_install");
        fs::create_dir_all(&mount).unwrap();
        register_mount_in_state(&dir, &mount).unwrap();

        let mut ops = FakeDismRecoveryOps::new(
            vec![
                Some(vec![mount.to_string_lossy().to_string()]),
                Some(Vec::new()),
            ],
            Ok(()),
        );
        ops.discard_results.push(Err(
            "DISM /Unmount-Image /Discard failed for mount (code 1)".to_string(),
        ));

        let res = recover_workspace_with_ops(&dir, &mut ops, |_| Ok(()), |_| {}).await;
        assert!(res.is_ok(), "unexpected error: {res:?}");
        assert!(!dir.join("workspace_state.json").exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn recover_preserves_failed_hive_unload_in_state() {
        let dir = make_temp_dir("hive_unload_fail");
        register_hive_in_state(&dir, "ISOCRAFT_999_SOFTWARE").unwrap();

        let mut ops = FakeDismRecoveryOps::new(vec![Some(Vec::new())], Ok(()));

        let res = recover_workspace_with_ops(
            &dir,
            &mut ops,
            |_| Err(ApiError::unknown("Access denied")),
            |_| {},
        )
        .await;
        assert!(res.is_err());
        assert!(dir.join("workspace_state.json").exists());
        let st = read_workspace_state(&dir);
        assert_eq!(st.loaded_hives, vec!["ISOCRAFT_999_SOFTWARE"]);

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn recover_corrupted_state_ignores_live_mount_behind_junction_escape() {
        let dir = make_temp_dir("corrupt_junction_escape");
        let outside_dir = make_temp_dir("outside_target");
        let junction = dir.join("session_current").join("junction_link");
        fs::create_dir_all(junction.parent().unwrap()).unwrap();

        let mklink_ok = std::process::Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                &junction.to_string_lossy(),
                &outside_dir.to_string_lossy(),
            ])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);

        if mklink_ok {
            let escaped_mount = junction.join("mount_install");
            fs::create_dir_all(&escaped_mount).unwrap();
            fs::write(dir.join("workspace_state.json"), b"{corrupt").unwrap();

            let mut ops = FakeDismRecoveryOps::new(
                vec![Some(vec![escaped_mount.to_string_lossy().to_string()])],
                Ok(()),
            );
            let res = recover_workspace_with_ops(&dir, &mut ops, |_| Ok(()), |_| {}).await;
            assert!(res.is_ok(), "unexpected error: {res:?}");
            assert!(
                ops.discarded_mounts.is_empty(),
                "must not discard mount reached through NTFS junction: {:?}",
                ops.discarded_mounts
            );
            let _ = fs::remove_dir(&junction);
        }

        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&outside_dir);
    }
}
