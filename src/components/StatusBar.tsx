import { useTranslation } from "react-i18next";
import { ArrowRight, Disc, Loader2, Play, Terminal } from "lucide-react";
import { useBuildPercent } from "../stores/buildProgressStore";
import type { SectionId } from "../types/studio";

interface StatusBarProps {
  activeSection: SectionId;
  hasValidImage: boolean;
  imageLabel: string | null;
  editionLabel: string | null;
  queuedCount: number;
  freeSpaceGb: number | null;
  lowSpaceWarning: boolean;
  isLogOpen: boolean;
  onToggleLog: () => void;
  onPrimaryBuildClick: () => void;
  buildDisabled?: boolean;
  buildDisabledReason?: string | null;
  isBuilding?: boolean;
}

export function StatusBar({
  activeSection,
  hasValidImage,
  imageLabel,
  editionLabel,
  queuedCount,
  freeSpaceGb,
  lowSpaceWarning,
  isLogOpen,
  onToggleLog,
  onPrimaryBuildClick,
  buildDisabled = false,
  buildDisabledReason = null,
  isBuilding = false,
}: StatusBarProps) {
  const { t } = useTranslation();
  const buildPercent = useBuildPercent();

  const fullLabel = imageLabel
    ? editionLabel
      ? `${imageLabel} • ${editionLabel}`
      : imageLabel
    : t("statusBar.noImage");

  const showFreeSpace =
    freeSpaceGb !== null &&
    Number.isFinite(freeSpaceGb) &&
    (freeSpaceGb > 0 || lowSpaceWarning);

  const isBuildTab = activeSection === "build";
  const primaryDisabled = isBuildTab
    ? buildDisabled || isBuilding
    : !hasValidImage && !isBuilding;
  const primaryTitle = primaryDisabled
    ? buildDisabledReason ?? undefined
    : undefined;

  return (
    <footer className="h-[48px] shrink-0 bg-sidebar border-t border-border-subtle px-4 flex items-center justify-between gap-4 select-none">
      {/* Left: Image & Queue status */}
      <div
        aria-live="polite"
        className="flex items-center gap-3 min-w-0 text-[12.5px] text-text-secondary"
      >
        <span className="flex items-center gap-2 min-w-0 truncate">
          <Disc className="w-3.5 h-3.5 shrink-0 text-text-secondary" strokeWidth={1.6} />
          <span className="truncate font-medium text-text-primary">{fullLabel}</span>
        </span>
        <span className="text-border-subtle">•</span>
        <span className="shrink-0">
          {t("statusBar.queuedChanges", { count: queuedCount })}
        </span>
        {showFreeSpace && freeSpaceGb !== null && (
          <>
            <span className="text-border-subtle hidden sm:inline">•</span>
            <span
              className={`shrink-0 hidden sm:inline ${
                lowSpaceWarning ? "text-status-warning font-medium" : ""
              }`}
            >
              {t("statusBar.freeSpace", { gb: freeSpaceGb.toFixed(1) })}
            </span>
          </>
        )}
      </div>

      {/* Right: Log Drawer toggle + Build button */}
      <div className="flex items-center gap-2 shrink-0">
        <button
          type="button"
          onClick={onToggleLog}
          aria-expanded={isLogOpen}
          aria-controls="isocraft-log-drawer"
          className={`inline-flex items-center gap-1.5 px-3 py-1.5 rounded-md text-[12.5px] font-medium border transition-fluent motion-safe:active:scale-[0.98] disabled:active:scale-100 ${
            isLogOpen
              ? "bg-surface border-accent text-accent"
              : "bg-surface border-border-subtle text-text-primary hover:bg-subtle"
          }`}
        >
          <Terminal className="w-3.5 h-3.5" strokeWidth={1.6} />
          <span>{t("statusBar.logs")}</span>
        </button>

        <button
          type="button"
          onClick={onPrimaryBuildClick}
          disabled={primaryDisabled}
          title={primaryTitle}
          className="inline-flex items-center gap-1.5 px-4 py-1.5 rounded-md text-[12.5px] font-semibold bg-accent hover:bg-accent-hover text-accent-fg transition-fluent motion-safe:active:scale-[0.98] disabled:opacity-50 disabled:cursor-not-allowed disabled:active:scale-100"
        >
          {isBuilding ? (
            <>
              <Loader2 className="w-3.5 h-3.5 animate-spin" strokeWidth={1.8} />
              <span>
                {t("statusBar.building", { percent: Math.round(buildPercent) })}
              </span>
            </>
          ) : isBuildTab ? (
            <>
              <Play className="w-3.5 h-3.5" strokeWidth={1.8} />
              <span>{t("statusBar.buildImage")}</span>
            </>
          ) : (
            <>
              <span>{t("statusBar.goToBuild")}</span>
              <ArrowRight className="w-3.5 h-3.5" strokeWidth={1.8} />
            </>
          )}
        </button>
      </div>
    </footer>
  );
}
