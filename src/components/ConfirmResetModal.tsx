import { useTranslation } from "react-i18next";
import { ConfirmDialog } from "./ui/ConfirmDialog";

export type PendingResetAction =
  | { kind: "image"; path: string }
  | { kind: "edition"; index: number };

interface ConfirmResetModalProps {
  action: PendingResetAction;
  queuedCount: number;
  hasCustomOutput?: boolean;
  onCancel: () => void;
  onConfirm: () => void;
}

export function ConfirmResetModal({
  action,
  queuedCount,
  hasCustomOutput = false,
  onCancel,
  onConfirm,
}: ConfirmResetModalProps) {
  const { t } = useTranslation();

  const description =
    action.kind === "image"
      ? queuedCount > 0
        ? t("confirmReset.imageDesc", { count: queuedCount })
        : hasCustomOutput
        ? t("confirmReset.outputDesc")
        : t("confirmReset.imageDesc", { count: 0 })
      : t("confirmReset.editionDesc", { count: queuedCount });

  return (
    <ConfirmDialog
      title={t("confirmReset.title")}
      description={description}
      cancelLabel={t("confirmReset.cancel")}
      confirmLabel={t("confirmReset.confirm")}
      onCancel={onCancel}
      onConfirm={onConfirm}
    />
  );
}
