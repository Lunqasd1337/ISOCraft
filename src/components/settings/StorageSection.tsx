import { useTranslation } from "react-i18next";
import { Trash2 } from "lucide-react";
import { formatBytes } from "../../utils/format";
import type { WorkspaceStorageStats } from "../../types/studio";

interface StorageSectionProps {
  storageStats: WorkspaceStorageStats | null;
  clearingTarget: "cache" | "downloads" | null;
  disabled: boolean;
  onClearStorage: (target: "cache" | "downloads") => void;
}

export function StorageSection({
  storageStats,
  clearingTarget,
  disabled,
  onClearStorage,
}: StorageSectionProps) {
  const { t } = useTranslation();

  const rows = [
    {
      target: "cache" as const,
      label: t("settings.storageCacheLabel"),
      bytes: storageStats?.cacheBytes ?? 0,
      files: storageStats?.cacheFiles ?? 0,
    },
    {
      target: "downloads" as const,
      label: t("settings.storageDownloadsLabel"),
      bytes: storageStats?.downloadsBytes ?? 0,
      files: storageStats?.downloadsFiles ?? 0,
    },
  ];

  return (
    <div className="space-y-2">
      <span className="block text-[13px] font-semibold text-text-primary">
        {t("settings.storageTitle")}
      </span>
      <div className="space-y-1.5">
        {rows.map((row) => {
          const isEmpty = row.bytes === 0 && row.files === 0;
          const isClearing = clearingTarget === row.target;
          return (
            <div
              key={row.target}
              className="py-2 px-3 rounded-md bg-subtle border border-border-subtle flex items-center justify-between gap-3"
            >
              <div className="min-w-0">
                <div className="text-[12.5px] font-medium text-text-primary truncate">
                  {row.label}
                </div>
                <div className="text-[11.5px] font-mono text-text-secondary">
                  {isEmpty
                    ? t("settings.storageEmpty")
                    : `${formatBytes(row.bytes)} • ${t("settings.storageFilesCount", {
                        count: row.files,
                      })}`}
                </div>
              </div>
              <button
                type="button"
                disabled={disabled || clearingTarget !== null || isEmpty}
                onClick={() => onClearStorage(row.target)}
                className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded text-[12px] font-medium bg-surface border border-border-subtle hover:bg-status-danger-bg hover:text-status-danger text-text-primary transition-fluent motion-safe:active:scale-[0.98] disabled:opacity-45 disabled:cursor-not-allowed disabled:active:scale-100 shrink-0"
              >
                <Trash2 className="w-3.5 h-3.5" strokeWidth={1.6} />
                <span>
                  {isClearing
                    ? t("settings.storageClearing")
                    : t("settings.storageClearBtn")}
                </span>
              </button>
            </div>
          );
        })}
      </div>
    </div>
  );
}
