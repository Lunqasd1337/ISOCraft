import { Loader2, type LucideIcon } from "lucide-react";
import type { ButtonHTMLAttributes, ReactNode } from "react";

export type FluentButtonVariant =
  | "primary"
  | "secondary"
  | "subtle"
  | "ghost"
  | "danger"
  | "dangerSubtle"
  | "dangerOutline";

export type FluentButtonSize = "xs" | "sm" | "md" | "icon";

export interface FluentButtonProps
  extends ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: FluentButtonVariant;
  size?: FluentButtonSize;
  loading?: boolean;
  icon?: LucideIcon;
  children?: ReactNode;
}

const VARIANT_CLASSES: Record<FluentButtonVariant, string> = {
  primary:
    "bg-accent hover:bg-accent-hover text-accent-fg font-semibold border border-transparent",
  secondary:
    "bg-surface border border-border-subtle hover:bg-subtle text-text-primary font-medium",
  subtle:
    "bg-subtle hover:bg-border-subtle text-text-primary font-medium border border-transparent",
  ghost:
    "bg-transparent hover:bg-subtle text-text-secondary hover:text-text-primary font-medium border border-transparent",
  danger:
    "bg-status-danger text-status-danger-fg hover:opacity-90 font-semibold border border-transparent",
  dangerSubtle:
    "bg-subtle hover:bg-status-danger-bg hover:text-status-danger text-text-secondary font-medium border border-transparent",
  dangerOutline:
    "bg-surface border border-border-subtle hover:bg-status-danger-bg hover:text-status-danger text-status-danger font-semibold",
};

const SIZE_CLASSES: Record<FluentButtonSize, string> = {
  xs: "px-2.5 py-1 rounded text-[12px] gap-1",
  sm: "px-3 py-1.5 rounded-md text-[12.5px] gap-1.5",
  md: "px-3.5 py-2 rounded-md text-[13px] gap-1.5",
  icon: "w-7 h-7 rounded-md justify-center",
};

export function FluentButton({
  variant = "secondary",
  size = "sm",
  loading = false,
  icon: Icon,
  disabled,
  className = "",
  type = "button",
  children,
  ...rest
}: FluentButtonProps) {
  const iconSize = size === "xs" ? "w-3.5 h-3.5" : "w-4 h-4";
  return (
    <button
      type={type}
      disabled={Boolean(disabled || loading)}
      className={`inline-flex items-center justify-center transition-fluent motion-safe:active:scale-[0.98] disabled:opacity-50 disabled:cursor-not-allowed disabled:active:scale-100 shrink-0 ${VARIANT_CLASSES[variant]} ${SIZE_CLASSES[size]} ${className}`.trim()}
      {...rest}
    >
      {loading ? (
        <Loader2 className={`${iconSize} animate-spin shrink-0`} strokeWidth={1.75} />
      ) : Icon ? (
        <Icon className={`${iconSize} shrink-0`} strokeWidth={1.65} />
      ) : null}
      {children}
    </button>
  );
}
