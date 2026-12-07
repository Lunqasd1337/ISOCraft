import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { invoke } from "@tauri-apps/api/core";
import {
  ArrowUpCircle,
  CheckCircle2,
  Download,
  ExternalLink,
  RefreshCw,
  XCircle,
} from "lucide-react";
import {
  checkForAppUpdate,
  installAppUpdate,
  useAppUpdater,
} from "../../stores/appUpdaterStore";
import { localizeApiError, toBackendError } from "../../utils/backendErrors";
import { MOTION_DURATION_MS, prefersReducedMotion } from "../../utils/motion";
import { FluentButton } from "../ui/FluentButton";
import type { BackendErrorValue } from "../../types/studio";

const GITHUB_RELEASES_URL = "https://github.com/Lunqasd1337/ISOCraft/releases";

interface AppUpdatesSectionProps {
  appVersion: string | null;
  isBusy: boolean;
  isClosing: boolean;
  onReportError: (err: BackendErrorValue) => void;
}

export function AppUpdatesSection({
  appVersion,
  isBusy,
  isClosing,
  onReportError,
}: AppUpdatesSectionProps) {
  const { t } = useTranslation();
  const {
    status: updateStatus,
    availableUpdate,
    downloadProgress,
    error: updateError,
  } = useAppUpdater();
  const [updateCheckSpinning, setUpdateCheckSpinning] = useState(false);
  const mountedRef = useRef(true);
  const spinStartedAtRef = useRef(0);
  const spinStopTimerRef = useRef<number | null>(null);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      if (spinStopTimerRef.current !== null) {
        window.clearTimeout(spinStopTimerRef.current);
        spinStopTimerRef.current = null;
      }
    };
  }, []);

  const isUpdatingBusy =
    updateStatus === "checking" ||
    updateStatus === "downloading" ||
    updateStatus === "installing";

  const handleCheckUpdates = async () => {
    if (isUpdatingBusy || isClosing) return;
    if (spinStopTimerRef.current !== null) {
      window.clearTimeout(spinStopTimerRef.current);
      spinStopTimerRef.current = null;
    }
    spinStartedAtRef.current = performance.now();
    setUpdateCheckSpinning(!prefersReducedMotion());
    try {
      await checkForAppUpdate({ silent: false });
    } finally {
      if (mountedRef.current) {
        if (prefersReducedMotion()) {
          setUpdateCheckSpinning(false);
        } else {
          const elapsed = performance.now() - spinStartedAtRef.current;
          const remaining = Math.max(0, MOTION_DURATION_MS.spin - elapsed);
          if (remaining === 0) {
            setUpdateCheckSpinning(false);
          } else {
            spinStopTimerRef.current = window.setTimeout(() => {
              spinStopTimerRef.current = null;
              if (mountedRef.current) {
                setUpdateCheckSpinning(false);
              }
            }, remaining);
          }
        }
      }
    }
  };

  const handleInstallUpdate = async () => {
    if (isBusy || isClosing) return;
    await installAppUpdate(isBusy);
  };

  const handleOpenReleases = () => {
    if (isClosing) return;
    invoke("open_external_url", { url: GITHUB_RELEASES_URL }).catch((err) => {
      if (mountedRef.current) {
        onReportError(toBackendError(err));
      }
    });
  };

  return (
    <div className="space-y-2">
      <div className="flex items-center justify-between gap-2">
        <span className="text-[13px] font-semibold text-text-primary">
          {t("settings.updatesTitle")}
        </span>
        <div className="flex items-center gap-1.5">
          <button
            type="button"
            onClick={handleOpenReleases}
            className="inline-flex items-center gap-1 px-2 py-1 rounded text-[12px] font-medium text-text-secondary hover:text-text-primary hover:bg-subtle transition-fluent motion-safe:active:scale-[0.98] disabled:active:scale-100"
          >
            <ExternalLink className="w-3.5 h-3.5" strokeWidth={1.6} />
            {t("settings.updatesOpenReleases")}
          </button>
          <button
            type="button"
            onClick={handleCheckUpdates}
            disabled={isUpdatingBusy || isClosing}
            className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded text-[12px] font-medium text-text-secondary hover:text-text-primary hover:bg-subtle transition-fluent motion-safe:active:scale-[0.98] disabled:opacity-50 disabled:active:scale-100"
          >
            <RefreshCw
              className={`w-3.5 h-3.5 ${
                updateCheckSpinning ? "animate-fluent-spin-loop" : ""
              }`}
              strokeWidth={1.6}
            />
            {updateStatus === "checking"
              ? t("settings.updatesChecking")
              : t("settings.updatesCheckBtn")}
          </button>
        </div>
      </div>

      {updateStatus === "idle" && (
        <div className="px-3 py-2 rounded-md bg-subtle border border-border-subtle text-[12px] text-text-secondary">
          {t("settings.updatesIdleHint")}
        </div>
      )}

      {updateStatus === "up-to-date" && (
        <div className="animate-fluent-item flex items-center gap-2 px-3 py-2 rounded-md bg-status-success-bg text-status-success text-[12px] font-medium">
          <CheckCircle2 className="w-4 h-4 shrink-0" strokeWidth={1.75} />
          <span>
            {t("settings.updatesUpToDate", {
              version: appVersion ?? "",
            })}
          </span>
        </div>
      )}

      {updateStatus === "available" && availableUpdate && (
        <div className="animate-fluent-item p-3 rounded-md bg-subtle border border-accent/40 space-y-2.5">
          <div className="flex items-center justify-between gap-3">
            <div className="flex items-center gap-2 min-w-0">
              <ArrowUpCircle
                className="w-4 h-4 text-accent shrink-0"
                strokeWidth={1.75}
              />
              <span className="text-[12.5px] font-semibold text-text-primary truncate">
                {t("settings.updatesAvailable", {
                  version: availableUpdate.version,
                })}
              </span>
            </div>
            <FluentButton
              variant="primary"
              size="xs"
              icon={Download}
              disabled={isBusy || isClosing}
              onClick={handleInstallUpdate}
            >
              {t("settings.updatesInstallBtn")}
            </FluentButton>
          </div>
          {availableUpdate.body && (
            <pre className="max-h-24 overflow-y-auto whitespace-pre-wrap text-[11.5px] font-sans text-text-secondary bg-canvas border border-border-subtle rounded p-2">
              {availableUpdate.body}
            </pre>
          )}
          {isBusy && (
            <p className="text-[11.5px] text-status-warning">
              {t("settings.updatesBuildingHint")}
            </p>
          )}
        </div>
      )}

      {(updateStatus === "downloading" || updateStatus === "installing") && (
        <div className="animate-fluent-item p-3 rounded-md bg-subtle border border-border-subtle space-y-2">
          <div className="flex items-center justify-between text-[12px] font-medium text-text-primary">
            <span>
              {updateStatus === "installing"
                ? t("settings.updatesInstalling")
                : downloadProgress.percent !== null
                ? t("settings.updatesDownloading", {
                    percent: downloadProgress.percent,
                  })
                : t("settings.updatesDownloadingBytes", {
                    mb: (downloadProgress.downloadedBytes / (1024 * 1024)).toFixed(1),
                  })}
            </span>
          </div>
          <div
            role="progressbar"
            aria-valuemin={0}
            aria-valuemax={100}
            aria-valuenow={
              updateStatus !== "installing" && downloadProgress.percent !== null
                ? Math.round(Math.min(100, Math.max(0, downloadProgress.percent)))
                : undefined
            }
            aria-label={t("settings.updatesProgressAriaLabel")}
            className="w-full h-1.5 rounded-full bg-canvas overflow-hidden"
          >
            {updateStatus === "installing" || downloadProgress.percent === null ? (
              <div className="h-full w-2/5 rounded-full bg-accent animate-fluent-indeterminate" />
            ) : (
              <div
                className="h-full w-full origin-left bg-accent fluent-progress-fill"
                style={{
                  transform: `scaleX(${Math.min(1, Math.max(0.02, downloadProgress.percent / 100))})`,
                }}
              />
            )}
          </div>
        </div>
      )}

      {updateStatus === "error" && updateError && (
        <div className="animate-fluent-item flex items-start gap-2 px-3 py-2 rounded-md bg-status-danger-bg text-status-danger text-[12px]">
          <XCircle className="w-4 h-4 shrink-0 mt-0.5" strokeWidth={1.75} />
          <span className="break-words">
            {t("settings.updatesError", {
              error: localizeApiError(updateError),
            })}
          </span>
        </div>
      )}
    </div>
  );
}
