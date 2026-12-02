use crate::state::{
    AppState, ProgressSpec, ProgressTool, emit_progress, log_and_emit, log_with_progress,
};
use isocraft_core::error::{ApiError, CoreResult, ErrorCode};
use isocraft_core::wim::{mount_wim, unmount_wim};
use std::path::{Path, PathBuf};
use tauri::AppHandle;

/// Owns active DISM WIM mounts for a single build run and guarantees `/Discard`
/// cleanup (ignoring cancellation) if the build aborts or fails to commit.
pub(crate) struct ActiveBuildMounts<'a> {
    dism_path: &'a Path,
    workspace_dir: &'a Path,
    state: &'a AppState,
    app: &'a AppHandle,
    mount_install: Option<PathBuf>,
    mount_boot: Option<PathBuf>,
    finalized: bool,
}

impl<'a> ActiveBuildMounts<'a> {
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn mount_all(
        dism_path: &'a Path,
        workspace_dir: &'a Path,
        work_wim: &Path,
        iso_root: &Path,
        mount_install_path: PathBuf,
        mount_boot_path: PathBuf,
        needs_install: bool,
        needs_boot: bool,
        state: &'a AppState,
        app: &'a AppHandle,
    ) -> CoreResult<Self> {
        let mut mounts = Self {
            dism_path,
            workspace_dir,
            state,
            app,
            mount_install: None,
            mount_boot: None,
            finalized: false,
        };

        emit_progress(
            app,
            3,
            9,
            "step_mount_rw",
            26.0,
            "Mounting WIM image(s) (Read-Write)...",
        );

        if needs_install {
            let mut step3_pct = 26.0f32;
            let install_end = if needs_boot { 32.0 } else { 34.0 };
            mount_wim(
                dism_path,
                work_wim,
                1,
                &mount_install_path,
                false,
                workspace_dir,
                Some(&state.process_guard),
                |msg| {
                    log_with_progress(
                        state,
                        app,
                        ProgressSpec {
                            step: 3,
                            phase_key: "step_mount_rw",
                            start_pct: 26.0,
                            end_pct: install_end,
                            tool: ProgressTool::Dism,
                        },
                        &mut step3_pct,
                        msg,
                    )
                },
            )
            .await?;
            mounts.mount_install = Some(mount_install_path);
        }

        if needs_boot {
            let boot_wim_path = iso_root.join("sources").join("boot.wim");
            let boot_chk = boot_wim_path.clone();
            let boot_exists = tokio::task::spawn_blocking(move || boot_chk.is_file())
                .await
                .unwrap_or(false);
            if !boot_exists {
                mounts.discard_all().await;
                return Err(ApiError::new(
                    ErrorCode::BootWimNotFound,
                    "sources\\boot.wim not found in ISO; cannot inject Setup drivers.",
                ));
            }

            let mut boot_pct = 32.0f32;
            if let Err(err) = mount_wim(
                dism_path,
                &boot_wim_path,
                2,
                &mount_boot_path,
                false,
                workspace_dir,
                Some(&state.process_guard),
                |msg| {
                    log_with_progress(
                        state,
                        app,
                        ProgressSpec {
                            step: 3,
                            phase_key: "step_mount_rw",
                            start_pct: 32.0,
                            end_pct: 34.0,
                            tool: ProgressTool::Dism,
                        },
                        &mut boot_pct,
                        msg,
                    )
                },
            )
            .await
            {
                mounts.discard_all().await;
                return Err(err);
            }
            mounts.mount_boot = Some(mount_boot_path);
        }

        Ok(mounts)
    }

    pub(crate) fn install_dir(&self) -> Option<&Path> {
        self.mount_install.as_deref()
    }

    pub(crate) fn boot_dir(&self) -> Option<&Path> {
        self.mount_boot.as_deref()
    }

    pub(crate) async fn commit_all(mut self) -> CoreResult<()> {
        emit_progress(
            self.app,
            9,
            9,
            "step_unmount_commit",
            78.0,
            "Committing and unmounting WIM image(s)...",
        );

        let had_install = self.mount_install.is_some();
        let had_boot = self.mount_boot.is_some();

        if let Some(boot_dir) = self.mount_boot.take() {
            let mut um_boot_pct = 78.0f32;
            let boot_end = if had_install { 80.0 } else { 85.0 };
            if let Err(err) = unmount_wim(
                self.dism_path,
                &boot_dir,
                true,
                self.workspace_dir,
                Some(&self.state.process_guard),
                |msg| {
                    log_with_progress(
                        self.state,
                        self.app,
                        ProgressSpec {
                            step: 9,
                            phase_key: "step_unmount_commit",
                            start_pct: 78.0,
                            end_pct: boot_end,
                            tool: ProgressTool::Dism,
                        },
                        &mut um_boot_pct,
                        msg,
                    )
                },
            )
            .await
            {
                self.discard_remaining().await;
                self.finalized = true;
                return Err(err);
            }
        }

        if let Some(install_dir) = self.mount_install.take() {
            let start_pct = if had_boot { 80.0 } else { 78.0 };
            let mut um_inst_pct = start_pct;
            if let Err(err) = unmount_wim(
                self.dism_path,
                &install_dir,
                true,
                self.workspace_dir,
                Some(&self.state.process_guard),
                |msg| {
                    log_with_progress(
                        self.state,
                        self.app,
                        ProgressSpec {
                            step: 9,
                            phase_key: "step_unmount_commit",
                            start_pct,
                            end_pct: 85.0,
                            tool: ProgressTool::Dism,
                        },
                        &mut um_inst_pct,
                        msg,
                    )
                },
            )
            .await
            {
                self.finalized = true;
                return Err(err);
            }
        }

        self.finalized = true;
        Ok(())
    }

    pub(crate) async fn discard_all(mut self) {
        self.discard_remaining().await;
        self.finalized = true;
    }

    async fn discard_remaining(&mut self) {
        if let Some(boot_dir) = self.mount_boot.take() {
            let _ = unmount_wim(
                self.dism_path,
                &boot_dir,
                false,
                self.workspace_dir,
                None,
                |msg| log_and_emit(self.state, self.app, "warn", msg),
            )
            .await;
        }
        if let Some(install_dir) = self.mount_install.take() {
            let _ = unmount_wim(
                self.dism_path,
                &install_dir,
                false,
                self.workspace_dir,
                None,
                |msg| log_and_emit(self.state, self.app, "warn", msg),
            )
            .await;
        }
    }
}

impl Drop for ActiveBuildMounts<'_> {
    fn drop(&mut self) {
        if !self.finalized && (self.mount_boot.is_some() || self.mount_install.is_some()) {
            log_and_emit(
                self.state,
                self.app,
                "warn",
                "ActiveBuildMounts dropped before commit/discard; run workspace recovery if mounts remain.",
            );
        }
    }
}
