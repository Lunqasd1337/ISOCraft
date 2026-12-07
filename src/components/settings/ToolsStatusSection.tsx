import { useTranslation } from "react-i18next";
import { CheckCircle2, RefreshCw, XCircle } from "lucide-react";
import type { EnvironmentStatus, ToolSource, ToolStatus } from "../../types/studio";

interface ToolsStatusSectionProps {
  envStatus: EnvironmentStatus | null;
  refreshing: boolean;
  refreshSpinning: boolean;
  disabled: boolean;
  onRefresh: () => void;
  onSpinAnimationEnd: () => void;
}

export function ToolsStatusSection({
  envStatus,
  refreshing,
  refreshSpinning,
  disabled,
  onRefresh,
  onSpinAnimationEnd,
}: ToolsStatusSectionProps) {
  const { t } = useTranslation();

  const formatSource = (source: ToolSource) => {
    switch (source) {
      case "system":
        return t("settings.sourceSystem");
      case "bundled":
        return t("settings.sourceBundled");
      case "adk":
        return t("settings.sourceAdk");
      case "settings":
        return t("settings.sourceSettings");
      case "path":
        return t("settings.sourcePath");
      default:
        return source;
    }
  };

  const renderToolRow = (name: string, tool?: ToolStatus) => (
    <div
      key={name}
      className="py-2 px-3 rounded-md bg-subtle border border-border-subtle space-y-1"
    >
      <div className="flex items-center justify-between gap-3">
        <div className="text-[13px] font-medium font-mono text-text-primary truncate">
          {name}
        </div>
        {tool?.found ? (
          <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded text-[11px] font-medium bg-status-success-bg text-status-success shrink-0">
            <CheckCircle2 className="w-3.5 h-3.5" strokeWidth={1.75} />
            {t("settings.toolFound")} ({formatSource(tool.source)})
          </span>
        ) : (
          <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded text-[11px] font-medium bg-status-danger-bg text-status-danger shrink-0">
            <XCircle className="w-3.5 h-3.5" strokeWidth={1.75} />
            {t("settings.toolMissing")}
          </span>
        )}
      </div>
      {tool?.path && (
        <div
          title={tool.path}
          className="text-[11px] font-mono text-text-secondary break-all select-text"
        >
          {tool.path}
        </div>
      )}
    </div>
  );

  return (
    <div className="space-y-2">
      <div className="flex items-center justify-between">
        <span className="text-[13px] font-semibold text-text-primary">
          {t("settings.toolsTitle")}
        </span>
        <button
          type="button"
          onClick={onRefresh}
          disabled={refreshing || disabled}
          className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded text-[12px] font-medium text-text-secondary hover:text-text-primary hover:bg-subtle transition-all duration-150 active:scale-[0.97] disabled:opacity-50 disabled:active:scale-100"
        >
          <RefreshCw
            onAnimationIteration={onSpinAnimationEnd}
            className={`w-3.5 h-3.5 ${
              refreshSpinning ? "animate-fluent-spin-loop" : ""
            }`}
            strokeWidth={1.6}
          />
          {t("settings.refresh")}
        </button>
      </div>
      <div className="space-y-1.5">
        {renderToolRow("dism.exe", envStatus?.dism)}
        {renderToolRow("wimlib-imagex.exe", envStatus?.wimlib)}
        {renderToolRow("xorriso.exe", envStatus?.xorriso)}
        {renderToolRow("oscdimg.exe", envStatus?.oscdimg)}
      </div>
      <p className="text-[11.5px] text-text-secondary font-mono">
        {t("settings.toolsFetchHint")}
      </p>
    </div>
  );
}
