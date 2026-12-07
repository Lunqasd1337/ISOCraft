import { useTranslation } from "react-i18next";
import {
  AlertTriangle,
  CheckCircle2,
  Info,
  X,
  XCircle,
  type LucideIcon,
} from "lucide-react";
import type { ReactNode } from "react";

export type AlertBannerVariant = "info" | "success" | "warning" | "danger";

interface AlertBannerProps {
  variant: AlertBannerVariant;
  title?: string;
  children: ReactNode;
  action?: ReactNode;
  onDismiss?: () => void;
  dismissLabel?: string;
  animate?: boolean;
  className?: string;
}

const VARIANT_STYLES: Record<
  AlertBannerVariant,
  { container: string; icon: LucideIcon }
> = {
  info: {
    container: "bg-subtle border border-border-subtle text-text-secondary",
    icon: Info,
  },
  success: {
    container: "bg-status-success-bg text-status-success",
    icon: CheckCircle2,
  },
  warning: {
    container: "bg-status-warning-bg text-status-warning",
    icon: AlertTriangle,
  },
  danger: {
    container: "bg-status-danger-bg text-status-danger",
    icon: XCircle,
  },
};

export function AlertBanner({
  variant,
  title,
  children,
  action,
  onDismiss,
  dismissLabel,
  animate = true,
  className = "",
}: AlertBannerProps) {
  const { t } = useTranslation();
  const { container, icon: Icon } = VARIANT_STYLES[variant];
  const role = variant === "danger" || variant === "warning" ? "alert" : "status";

  return (
    <div
      role={role}
      className={`${
        animate ? "animate-fluent-item " : ""
      }flex items-start justify-between gap-3 px-4 py-2.5 rounded-lg text-[12.5px] ${container} ${className}`.trim()}
    >
      <div className="flex items-start gap-2.5 min-w-0 flex-1">
        <Icon className="w-4 h-4 shrink-0 mt-0.5" strokeWidth={1.75} />
        <div className="min-w-0 flex-1 space-y-0.5">
          {title && <div className="font-semibold">{title}</div>}
          <div className="break-words">{children}</div>
        </div>
      </div>
      {(action || onDismiss) && (
        <div className="flex items-center gap-2 shrink-0">
          {action}
          {onDismiss && (
            <button
              type="button"
              onClick={onDismiss}
              aria-label={dismissLabel ?? t("common.dismiss")}
              className="p-1 rounded hover:bg-subtle transition-colors shrink-0"
            >
              <X className="w-3.5 h-3.5" strokeWidth={1.7} />
            </button>
          )}
        </div>
      )}
    </div>
  );
}
