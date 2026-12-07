import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { getVersion } from "@tauri-apps/api/app";
import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import { X } from "lucide-react";
import { FluentModal, useAnimatedModalClose } from "./FluentModal";
import { WorkspaceSettingsSection } from "./settings/WorkspaceSettingsSection";
import { ToolsStatusSection } from "./settings/ToolsStatusSection";
import { AppUpdatesSection } from "./settings/AppUpdatesSection";
import { StorageSection } from "./settings/StorageSection";
import { AlertBanner } from "./ui/AlertBanner";
import { FluentButton } from "./ui/FluentButton";
import { useIsUpdatingApp } from "../stores/appUpdaterStore";
import { localizeApiError, toBackendError } from "../utils/backendErrors";
import { MOTION_DURATION_MS, prefersReducedMotion } from "../utils/motion";
import type {
  AppSettings,
  BackendErrorValue,
  EnvironmentStatus,
  WorkspaceStorageStats,
} from "../types/studio";

interface SettingsModalProps {
  settings: AppSettings;
  envStatus: EnvironmentStatus | null;
  isBusy?: boolean;
  onRefreshEnv: () => Promise<void>;
  onClearStorage: (target: "cache" | "downloads") => Promise<WorkspaceStorageStats>;
  onSave: (updated: AppSettings) => Promise<void>;
  onClose: () => void;
}

export function SettingsModal({
  settings,
  envStatus,
  isBusy = false,
  onRefreshEnv,
  onClearStorage,
  onSave,
  onClose,
}: SettingsModalProps) {
  const { t } = useTranslation();
  const [workspaceDir, setWorkspaceDir] = useState(settings.workspaceDir);
  const [oscdimgPath, setOscdimgPath] = useState(settings.oscdimgPath ?? "");
  const editedWorkspaceRef = useRef(false);
  const editedOscdimgRef = useRef(false);
  const [saving, setSaving] = useState(false);

  const [refreshing, setRefreshing] = useState(false);
  const [refreshSpinning, setRefreshSpinning] = useState(false);
  const refreshingRef = useRef(false);
  const spinStartedAtRef = useRef(0);
  const spinStopTimerRef = useRef<number | null>(null);
  const [error, setError] = useState<BackendErrorValue | null>(null);
  const [appVersion, setAppVersion] = useState<string | null>(null);
  const [storageStats, setStorageStats] = useState<WorkspaceStorageStats | null>(null);
  const [clearingTarget, setClearingTarget] = useState<"cache" | "downloads" | null>(
    null
  );

  const mountedRef = useRef(true);
  const isUpdateLocked = useIsUpdatingApp();

  const { isClosing, requestClose } = useAnimatedModalClose(onClose, {
    locked: isUpdateLocked || saving || clearingTarget !== null,
  });

  useEffect(() => {
    if (!editedWorkspaceRef.current && settings.workspaceDir) {
      setWorkspaceDir(settings.workspaceDir);
    }
  }, [settings.workspaceDir]);

  useEffect(() => {
    if (!editedOscdimgRef.current && settings.oscdimgPath !== undefined) {
      setOscdimgPath(settings.oscdimgPath ?? "");
    }
  }, [settings.oscdimgPath]);

  useEffect(() => {
    mountedRef.current = true;
    let active = true;

    getVersion()
      .then((ver) => {
        if (active && mountedRef.current) setAppVersion(ver);
      })
      .catch(() => {});
    invoke<WorkspaceStorageStats>("get_workspace_storage_stats")
      .then((stats) => {
        if (active && mountedRef.current) setStorageStats(stats);
      })
      .catch(() => {});

    return () => {
      active = false;
      mountedRef.current = false;
      if (spinStopTimerRef.current !== null) {
        window.clearTimeout(spinStopTimerRef.current);
        spinStopTimerRef.current = null;
      }
    };
  }, []);

  const isModalLocked = isUpdateLocked || saving || clearingTarget !== null || isClosing;
  const formDisabled = isBusy || isModalLocked;

  const handleBrowseWorkspace = async () => {
    if (formDisabled) return;
    try {
      const selected = await open({
        directory: true,
        multiple: false,
        defaultPath: workspaceDir || undefined,
      });
      if (!mountedRef.current) return;
      if (typeof selected === "string" && selected.trim()) {
        editedWorkspaceRef.current = true;
        setWorkspaceDir(selected);
      }
    } catch (err) {
      if (mountedRef.current) {
        setError(toBackendError(err));
      }
    }
  };

  const handleBrowseOscdimg = async () => {
    if (formDisabled) return;
    try {
      const selected = await open({
        multiple: false,
        filters: [{ name: "oscdimg.exe", extensions: ["exe"] }],
      });
      if (!mountedRef.current) return;
      if (typeof selected === "string" && selected.trim()) {
        editedOscdimgRef.current = true;
        setOscdimgPath(selected);
      }
    } catch (err) {
      if (mountedRef.current) {
        setError(toBackendError(err));
      }
    }
  };

  const handleRefresh = async () => {
    if (refreshingRef.current || isClosing) return;
    refreshingRef.current = true;
    setError(null);
    setRefreshing(true);
    if (spinStopTimerRef.current !== null) {
      window.clearTimeout(spinStopTimerRef.current);
      spinStopTimerRef.current = null;
    }
    spinStartedAtRef.current = performance.now();
    setRefreshSpinning(!prefersReducedMotion());
    try {
      await onRefreshEnv();
    } catch (err) {
      if (mountedRef.current) {
        setError(toBackendError(err));
      }
    } finally {
      refreshingRef.current = false;
      if (mountedRef.current) {
        setRefreshing(false);
        if (prefersReducedMotion()) {
          setRefreshSpinning(false);
        } else {
          const elapsed = performance.now() - spinStartedAtRef.current;
          const remaining = Math.max(0, MOTION_DURATION_MS.spin - elapsed);
          if (remaining === 0) {
            setRefreshSpinning(false);
          } else {
            spinStopTimerRef.current = window.setTimeout(() => {
              spinStopTimerRef.current = null;
              if (mountedRef.current) {
                setRefreshSpinning(false);
              }
            }, remaining);
          }
        }
      }
    }
  };

  const handleClearStorage = async (target: "cache" | "downloads") => {
    if (isBusy || clearingTarget !== null || isUpdateLocked || saving || isClosing) {
      return;
    }
    setError(null);
    setClearingTarget(target);
    try {
      const next = await onClearStorage(target);
      if (!mountedRef.current) return;
      setStorageStats(next);
    } catch (err) {
      if (mountedRef.current) {
        setError(toBackendError(err));
      }
    } finally {
      if (mountedRef.current) {
        setClearingTarget(null);
      }
    }
  };

  const handleSave = async () => {
    if (formDisabled) return;
    setError(null);
    setSaving(true);
    try {
      await onSave({
        ...settings,
        workspaceDir: workspaceDir.trim(),
        oscdimgPath: oscdimgPath.trim() ? oscdimgPath.trim() : null,
      });
      await onRefreshEnv();
      if (mountedRef.current) {
        setSaving(false);
        requestClose({ force: true });
      }
    } catch (err) {
      if (mountedRef.current) {
        setError(toBackendError(err));
        setSaving(false);
      }
    }
  };

  return (
    <FluentModal
      isClosing={isClosing}
      onRequestClose={requestClose}
      ariaLabel={t("settings.title")}
      maxWidthClass="max-w-[600px]"
      panelClassName="flex flex-col max-h-[85vh]"
    >
      {/* Header */}
      <div className="px-5 py-4 border-b border-border-subtle flex items-start justify-between">
        <div>
          <h2 className="text-[16px] font-semibold text-text-primary">
            {t("settings.title")}
          </h2>
          <p className="text-[12.5px] text-text-secondary mt-0.5">
            {t("settings.subtitle")}
          </p>
        </div>
        <button
          type="button"
          onClick={requestClose}
          disabled={isModalLocked}
          aria-label={t("modals.closeAria")}
          className="w-7 h-7 rounded-md flex items-center justify-center text-text-secondary hover:text-text-primary hover:bg-subtle transition-fluent motion-safe:active:scale-[0.95] disabled:opacity-40 disabled:active:scale-100"
        >
          <X className="w-4 h-4" strokeWidth={1.75} />
        </button>
      </div>

      {/* Body */}
      <div className="p-5 space-y-5 overflow-y-auto">
        <WorkspaceSettingsSection
          workspaceDir={workspaceDir}
          oscdimgPath={oscdimgPath}
          envStatus={envStatus}
          disabled={formDisabled}
          onChangeWorkspaceDir={(val) => {
            editedWorkspaceRef.current = true;
            setWorkspaceDir(val);
          }}
          onChangeOscdimgPath={(val) => {
            editedOscdimgRef.current = true;
            setOscdimgPath(val);
          }}
          onBrowseWorkspace={() => void handleBrowseWorkspace()}
          onBrowseOscdimg={() => void handleBrowseOscdimg()}
          onClearOscdimg={() => {
            editedOscdimgRef.current = true;
            setOscdimgPath("");
          }}
        />

        <ToolsStatusSection
          envStatus={envStatus}
          refreshing={refreshing}
          refreshSpinning={refreshSpinning}
          disabled={isClosing}
          onRefresh={() => void handleRefresh()}
        />

        <AppUpdatesSection
          appVersion={appVersion}
          isBusy={isBusy || saving || clearingTarget !== null}
          isClosing={isClosing}
          onReportError={setError}
        />

        <StorageSection
          storageStats={storageStats}
          clearingTarget={clearingTarget}
          disabled={isBusy || isUpdateLocked || saving || isClosing}
          onClearStorage={(target) => void handleClearStorage(target)}
        />

        {error && (
          <AlertBanner variant="danger" onDismiss={() => setError(null)}>
            {localizeApiError(error, t)}
          </AlertBanner>
        )}
      </div>

      {/* Footer */}
      <div className="px-5 py-3.5 border-t border-border-subtle bg-sidebar flex items-center justify-between gap-3">
        <span className="text-[12px] font-mono text-text-secondary select-all">
          {appVersion
            ? `${t("app.name")} v${appVersion} • © 2026 Lunqasd1337`
            : `${t("app.name")} • © 2026 Lunqasd1337`}
        </span>
        <div className="flex items-center gap-2">
          <FluentButton
            variant="secondary"
            size="sm"
            onClick={requestClose}
            disabled={isModalLocked}
          >
            {t("settings.cancel")}
          </FluentButton>
          <FluentButton
            variant="primary"
            size="sm"
            loading={saving}
            disabled={formDisabled}
            onClick={() => void handleSave()}
          >
            {t("settings.save")}
          </FluentButton>
        </div>
      </div>
    </FluentModal>
  );
}
