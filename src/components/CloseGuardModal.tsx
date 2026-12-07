import { useState } from "react";
import { useTranslation } from "react-i18next";
import { ConfirmDialog } from "./ui/ConfirmDialog";
import { AlertBanner } from "./ui/AlertBanner";
import { localizeApiError, toBackendError } from "../utils/backendErrors";
import type { BackendErrorValue } from "../types/studio";

interface CloseGuardModalProps {
  onKeepRunning: () => void;
  onForceStop: () => Promise<void> | void;
}

export function CloseGuardModal({
  onKeepRunning,
  onForceStop,
}: CloseGuardModalProps) {
  const { t } = useTranslation();
  const [stopping, setStopping] = useState(false);
  const [closeError, setCloseError] = useState<BackendErrorValue | null>(null);

  const handleForceStop = async () => {
    if (stopping) return;
    setStopping(true);
    setCloseError(null);
    try {
      await onForceStop();
    } catch (err) {
      setCloseError(toBackendError(err));
      setStopping(false);
    }
  };

  return (
    <ConfirmDialog
      title={t("closeGuard.title")}
      description={t("closeGuard.description")}
      cancelLabel={t("closeGuard.keepRunning")}
      confirmLabel={t("closeGuard.forceStop")}
      locked={stopping}
      animateConfirmClose={false}
      extraContent={
        closeError ? (
          <AlertBanner variant="danger" animate={false} className="mt-2 px-3 py-2 text-[12px]">
            {localizeApiError(closeError, t)}
          </AlertBanner>
        ) : undefined
      }
      onCancel={onKeepRunning}
      onConfirm={() => void handleForceStop()}
    />
  );
}
