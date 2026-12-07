import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { CheckCircle2, Circle, Download, Loader2 } from "lucide-react";
import { FluentReveal } from "../../FluentMotion";
import { AlertBanner } from "../../ui/AlertBanner";
import { FluentButton } from "../../ui/FluentButton";
import { useBuildProgress } from "../../../stores/buildProgressStore";
import { localizeApiError } from "../../../utils/backendErrors";
import type { BackendErrorValue } from "../../../types/studio";

const PIPELINE_STEPS = [1, 2, 3, 4, 5, 6, 7, 8, 9] as const;

function formatElapsedTime(totalSeconds: number): string {
  const hrs = Math.floor(totalSeconds / 3600);
  const mins = Math.floor((totalSeconds % 3600) / 60);
  const secs = totalSeconds % 60;
  const mm = String(mins).padStart(2, "0");
  const ss = String(secs).padStart(2, "0");
  return hrs > 0 ? `${hrs}:${mm}:${ss}` : `${mm}:${ss}`;
}

export type DiagStatus =
  | { ok: true; path: string }
  | { ok: false; error: BackendErrorValue }
  | null;

interface BuildProgressCardProps {
  buildStartedAt: number | null;
  cancellingBuild?: boolean;
  cancelError?: BackendErrorValue | null;
  diagStatus: DiagStatus;
  onDismissDiag: () => void;
  onExportDiagnostics: () => void;
  onCancelBuild: () => void;
}

export function BuildProgressCard({
  buildStartedAt,
  cancellingBuild = false,
  cancelError = null,
  diagStatus,
  onDismissDiag,
  onExportDiagnostics,
  onCancelBuild,
}: BuildProgressCardProps) {
  const { t } = useTranslation();
  const buildProgress = useBuildProgress();
  const [elapsedSec, setElapsedSec] = useState(() =>
    buildStartedAt
      ? Math.max(0, Math.floor((Date.now() - buildStartedAt) / 1000))
      : 0
  );

  useEffect(() => {
    const sync = () => {
      if (buildStartedAt) {
        setElapsedSec(Math.max(0, Math.floor((Date.now() - buildStartedAt) / 1000)));
      } else {
        setElapsedSec((prev) => prev + 1);
      }
    };
    sync();
    const timer = window.setInterval(sync, 1000);
    return () => window.clearInterval(timer);
  }, [buildStartedAt]);

  const detailMessage =
    buildProgress?.message &&
    buildProgress.message.trim().length > 0 &&
    buildProgress.message.trim() !== "..."
      ? buildProgress.message
      : null;

  return (
    <FluentReveal className="bg-surface border border-border-subtle rounded-lg p-5 space-y-4">
      <div className="flex items-center justify-between gap-3">
        <div className="flex items-center gap-2.5 min-w-0">
          <Loader2
            className="w-4 h-4 animate-spin text-accent shrink-0"
            strokeWidth={1.8}
          />
          <h2 className="text-[14px] font-semibold text-text-primary truncate">
            {t("screens.build.progressTitle")}
          </h2>
        </div>
        <div className="flex items-center gap-3 shrink-0 text-[12.5px] font-mono text-text-secondary">
          <span>
            {t("screens.build.elapsedLabel", {
              time: formatElapsedTime(elapsedSec),
            })}
          </span>
          {buildProgress && (
            <span>
              {t("screens.build.stepCounter", {
                step: buildProgress.step,
                total: buildProgress.totalSteps,
              })}{" "}
              • {Math.round(buildProgress.percent)}%
            </span>
          )}
        </div>
      </div>

      <div
        role="progressbar"
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={Math.round(Math.min(100, Math.max(0, buildProgress?.percent ?? 5)))}
        aria-label={t("screens.build.progressTitle")}
        className="w-full h-2 rounded-full bg-subtle overflow-hidden"
      >
        <div
          className="h-full w-full origin-left bg-accent fluent-progress-fill"
          style={{
            transform: `scaleX(${Math.min(1, Math.max(0.02, (buildProgress?.percent ?? 5) / 100))})`,
          }}
        />
      </div>

      {detailMessage && (
        <div
          className="text-[12px] text-text-secondary font-mono truncate"
          title={detailMessage}
        >
          {detailMessage}
        </div>
      )}

      {/* 9-Step Pipeline Checklist */}
      <div className="grid grid-cols-1 sm:grid-cols-3 gap-2 pt-1">
        {PIPELINE_STEPS.map((stepNum) => {
          const currentStep = buildProgress?.step ?? 1;
          const isDone =
            stepNum < currentStep || buildProgress?.phaseKey === "step_done";
          const isActive =
            stepNum === currentStep && buildProgress?.phaseKey !== "step_done";
          return (
            <div
              key={stepNum}
              className={`flex items-center gap-2 px-2.5 py-2 rounded-md border text-[12px] transition-colors ${
                isActive
                  ? "bg-accent/10 border-accent text-text-primary font-medium"
                  : isDone
                  ? "bg-canvas border-border-subtle text-text-primary"
                  : "bg-canvas border-border-subtle text-text-secondary opacity-70"
              }`}
            >
              {isDone ? (
                <CheckCircle2
                  className="animate-fluent-icon-pop w-3.5 h-3.5 shrink-0 text-status-success"
                  strokeWidth={1.8}
                />
              ) : isActive ? (
                <Loader2
                  className="w-3.5 h-3.5 shrink-0 animate-spin text-accent"
                  strokeWidth={1.8}
                />
              ) : (
                <Circle
                  className="w-3.5 h-3.5 shrink-0 text-text-secondary"
                  strokeWidth={1.6}
                />
              )}
              <span className="truncate">
                {stepNum}. {t(`screens.build.steps.${stepNum}`)}
              </span>
            </div>
          );
        })}
      </div>

      {diagStatus && (
        <AlertBanner
          variant={diagStatus.ok ? "success" : "danger"}
          onDismiss={onDismissDiag}
          className="px-3 py-2 text-[12px]"
        >
          <span className="break-all">
            {diagStatus.ok
              ? t("screens.build.diagnosticsExported", {
                  path: diagStatus.path,
                })
              : t("screens.build.diagnosticsExportError", {
                  error: localizeApiError(diagStatus.error, t),
                })}
          </span>
        </AlertBanner>
      )}
      {cancelError && (
        <AlertBanner
          variant="danger"
          animate={false}
          className="px-3 py-2 text-[12px]"
        >
          {localizeApiError(cancelError, t)}
        </AlertBanner>
      )}
      <div className="flex items-center justify-end gap-2 pt-1">
        <FluentButton
          variant="secondary"
          size="sm"
          icon={Download}
          onClick={onExportDiagnostics}
        >
          {t("screens.build.exportDiagnostics")}
        </FluentButton>
        <FluentButton
          variant="danger"
          size="sm"
          disabled={cancellingBuild}
          onClick={onCancelBuild}
        >
          {cancellingBuild
            ? t("screens.build.cancellingBuild")
            : t("screens.build.cancelBuild")}
        </FluentButton>
      </div>
    </FluentReveal>
  );
}
