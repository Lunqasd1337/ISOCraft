import { useId } from "react";
import { useTranslation } from "react-i18next";
import { AlertTriangle, FolderOpen } from "lucide-react";
import { FluentButton } from "../ui/FluentButton";
import type { EnvironmentStatus } from "../../types/studio";

interface WorkspaceSettingsSectionProps {
  workspaceDir: string;
  oscdimgPath: string;
  envStatus: EnvironmentStatus | null;
  disabled: boolean;
  onChangeWorkspaceDir: (value: string) => void;
  onChangeOscdimgPath: (value: string) => void;
  onBrowseWorkspace: () => void;
  onBrowseOscdimg: () => void;
  onClearOscdimg: () => void;
}

export function WorkspaceSettingsSection({
  workspaceDir,
  oscdimgPath,
  envStatus,
  disabled,
  onChangeWorkspaceDir,
  onChangeOscdimgPath,
  onBrowseWorkspace,
  onBrowseOscdimg,
  onClearOscdimg,
}: WorkspaceSettingsSectionProps) {
  const { t } = useTranslation();
  const workspaceInputId = useId();
  const oscdimgInputId = useId();

  const showFreeSpace = Boolean(
    envStatus &&
      Number.isFinite(envStatus.freeSpaceGb) &&
      (envStatus.freeSpaceGb > 0 || envStatus.lowSpaceWarning)
  );

  return (
    <>
      {/* Workspace Directory */}
      <div className="space-y-2">
        <label
          htmlFor={workspaceInputId}
          className="block text-[13px] font-semibold text-text-primary"
        >
          {t("settings.workspaceLabel")}
        </label>
        <div className="flex items-center gap-2">
          <input
            id={workspaceInputId}
            type="text"
            value={workspaceDir}
            disabled={disabled}
            onChange={(e) => onChangeWorkspaceDir(e.target.value)}
            className="flex-1 px-3 py-1.5 rounded-md bg-canvas border border-border-subtle text-[12.5px] font-mono text-text-primary transition-colors duration-150 focus:outline-none focus:border-accent focus-visible:ring-2 focus-visible:ring-accent/30 disabled:opacity-60"
          />
          <FluentButton
            variant="secondary"
            size="sm"
            icon={FolderOpen}
            disabled={disabled}
            onClick={onBrowseWorkspace}
          >
            {t("settings.browse")}
          </FluentButton>
        </div>
        <p className="text-[12px] text-text-secondary">
          {t("settings.workspaceHint")}
        </p>
        {showFreeSpace && envStatus && (
          <div
            className={`flex items-center gap-2 px-3 py-2 rounded-md text-[12px] ${
              envStatus.lowSpaceWarning
                ? "bg-status-warning-bg text-status-warning"
                : "bg-subtle text-text-secondary"
            }`}
          >
            {envStatus.lowSpaceWarning && (
              <AlertTriangle className="w-4 h-4 shrink-0" strokeWidth={1.75} />
            )}
            <span>
              {t("settings.freeSpaceLabel", {
                gb: envStatus.freeSpaceGb.toFixed(1),
              })}
              {envStatus.lowSpaceWarning ? ` — ${t("settings.lowSpaceWarning")}` : ""}
            </span>
          </div>
        )}
      </div>

      {/* oscdimg.exe optional path */}
      <div className="space-y-2">
        <label
          htmlFor={oscdimgInputId}
          className="block text-[13px] font-semibold text-text-primary"
        >
          {t("settings.oscdimgLabel")}
        </label>
        <div className="flex items-center gap-2">
          <input
            id={oscdimgInputId}
            type="text"
            value={oscdimgPath}
            disabled={disabled}
            placeholder="C:\Program Files (x86)\Windows Kits\10\...\oscdimg.exe"
            onChange={(e) => onChangeOscdimgPath(e.target.value)}
            className="flex-1 px-3 py-1.5 rounded-md bg-canvas border border-border-subtle text-[12.5px] font-mono text-text-primary transition-colors duration-150 focus:outline-none focus:border-accent focus-visible:ring-2 focus-visible:ring-accent/30 disabled:opacity-60"
          />
          <FluentButton
            variant="secondary"
            size="sm"
            disabled={disabled}
            onClick={onBrowseOscdimg}
          >
            {t("settings.browse")}
          </FluentButton>
          {oscdimgPath && (
            <FluentButton
              variant="ghost"
              size="sm"
              disabled={disabled}
              onClick={onClearOscdimg}
            >
              {t("settings.clear")}
            </FluentButton>
          )}
        </div>
        <p className="text-[12px] text-text-secondary">
          {t("settings.oscdimgHint")}
        </p>
      </div>
    </>
  );
}
