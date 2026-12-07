import { AlertTriangle, type LucideIcon } from "lucide-react";
import type { ReactNode } from "react";
import { FluentModal, useAnimatedModalClose } from "../FluentModal";
import { FluentButton, type FluentButtonVariant } from "./FluentButton";

interface ConfirmDialogProps {
  title: string;
  description: string;
  confirmLabel: string;
  cancelLabel: string;
  confirmVariant?: FluentButtonVariant;
  icon?: LucideIcon;
  tone?: "warning" | "danger";
  locked?: boolean;
  animateConfirmClose?: boolean;
  confirmDisabled?: boolean;
  cancelDisabled?: boolean;
  maxWidthClass?: string;
  extraContent?: ReactNode;
  onCancel: () => void;
  onConfirm: () => void;
}

export function ConfirmDialog({
  title,
  description,
  confirmLabel,
  cancelLabel,
  confirmVariant = "danger",
  icon: Icon = AlertTriangle,
  tone = "warning",
  locked = false,
  animateConfirmClose = true,
  confirmDisabled = false,
  cancelDisabled = false,
  maxWidthClass = "max-w-[440px]",
  extraContent,
  onCancel,
  onConfirm,
}: ConfirmDialogProps) {
  const { isClosing, requestClose } = useAnimatedModalClose(onCancel, {
    locked,
  });

  const badgeClass =
    tone === "danger"
      ? "bg-status-danger-bg text-status-danger"
      : "bg-status-warning-bg text-status-warning";

  return (
    <FluentModal
      isClosing={isClosing}
      onRequestClose={locked ? () => {} : requestClose}
      ariaLabel={title}
      maxWidthClass={maxWidthClass}
      backdropClass="bg-black/50"
    >
      <div className="p-5 space-y-3">
        <div className="flex items-start gap-3.5">
          <div
            className={`w-9 h-9 rounded-full flex items-center justify-center shrink-0 ${badgeClass}`}
          >
            <Icon className="animate-fluent-icon-pop w-5 h-5" strokeWidth={1.75} />
          </div>
          <div className="space-y-1.5 min-w-0 flex-1">
            <h3 className="text-[15px] font-semibold text-text-primary">
              {title}
            </h3>
            <p className="text-[13px] text-text-secondary leading-relaxed">
              {description}
            </p>
            {extraContent}
          </div>
        </div>
      </div>

      <div className="px-5 py-3 border-t border-border-subtle bg-sidebar flex items-center justify-end gap-2">
        <FluentButton
          variant="secondary"
          size="sm"
          disabled={cancelDisabled || locked}
          onClick={requestClose}
        >
          {cancelLabel}
        </FluentButton>
        <FluentButton
          variant={confirmVariant}
          size="sm"
          disabled={confirmDisabled || locked}
          onClick={() => {
            if (animateConfirmClose) {
              requestClose({ afterClose: onConfirm });
            } else {
              onConfirm();
            }
          }}
        >
          {confirmLabel}
        </FluentButton>
      </div>
    </FluentModal>
  );
}
