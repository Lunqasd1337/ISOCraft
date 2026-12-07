import { memo, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { driverCategoryLabelKey } from "../../utils/driverCategories";
import type { InstalledDriverInfo } from "../../types/studio";

interface DriverInfoContentProps {
  driver: InstalledDriverInfo;
  extraBadges?: ReactNode;
  titleSizeClass?: string;
}

export const DriverInfoContent = memo(function DriverInfoContent({
  driver,
  extraBadges,
  titleSizeClass = "text-[13.5px]",
}: DriverInfoContentProps) {
  const { t } = useTranslation();

  return (
    <div className="min-w-0 flex-1">
      <div className="flex flex-wrap items-center gap-2">
        <span className={`${titleSizeClass} font-semibold text-text-primary truncate`}>
          {driver.originalFileName}
        </span>
        <span className="px-1.5 py-0.5 rounded text-[11px] font-mono bg-subtle text-text-secondary shrink-0">
          {driver.publishedName}
        </span>
        <span className="px-1.5 py-0.5 rounded text-[11px] font-medium bg-canvas border border-border-subtle text-text-secondary shrink-0">
          {driver.className || t(driverCategoryLabelKey(driver.category))}
        </span>
        {driver.bootCritical && (
          <span className="px-1.5 py-0.5 rounded text-[11px] font-medium bg-status-warning-bg text-status-warning shrink-0">
            {t("screens.drivers.bootCriticalBadge")}
          </span>
        )}
        {extraBadges}
      </div>
      <div className="text-[11.5px] text-text-secondary flex flex-wrap items-center gap-x-2.5 mt-0.5">
        {driver.providerName && <span>{driver.providerName}</span>}
        {driver.version && <span className="font-mono">v{driver.version}</span>}
        {driver.date && <span className="font-mono">{driver.date}</span>}
      </div>
    </div>
  );
});
