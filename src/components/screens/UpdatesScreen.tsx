import {
  Suspense,
  lazy,
  useEffect,
  useRef,
  useState,
  type Dispatch,
  type SetStateAction,
} from "react";
import { useTranslation } from "react-i18next";
import { formatBytes } from "../../utils/format";
import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import {
  FileArchive,
  Folder,
  FolderPlus,
  Globe,
  Info,
  Plus,
  RefreshCw,
  Trash2,
} from "lucide-react";
import { EmptyStateCard, ScreenHeader } from "./ScreenShell";
import { FluentReveal } from "../FluentMotion";
import { AlertBanner } from "../ui/AlertBanner";
import { FluentButton } from "../ui/FluentButton";
import { localizeApiError, toBackendError } from "../../utils/backendErrors";
import { getBaseName } from "../../utils/destinationValidation";
import type {
  BackendErrorValue,
  UpdateQueueItem,
  UpdateScanInfo,
  UpdatesQueueState,
} from "../../types/studio";

const CatalogModal = lazy(() =>
  import("./CatalogModal").then((m) => ({ default: m.CatalogModal }))
);

interface UpdatesScreenProps {
  hasValidImage: boolean;
  editionBuildNumber?: number | null;
  workspaceDir?: string;
  isBuilding?: boolean;
  updatesQueue: UpdatesQueueState;
  onChangeUpdatesQueue: Dispatch<SetStateAction<UpdatesQueueState>>;
}

export function UpdatesScreen({
  hasValidImage,
  editionBuildNumber = null,
  workspaceDir = "",
  isBuilding = false,
  updatesQueue,
  onChangeUpdatesQueue,
}: UpdatesScreenProps) {
  const { t } = useTranslation();
  const [scanning, setScanning] = useState(false);
  const [scanErrors, setScanErrors] = useState<
    { path: string; error: BackendErrorValue }[]
  >([]);
  const [isCatalogOpen, setIsCatalogOpen] = useState(false);
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const mergeUpdateItems = (added: UpdateQueueItem[]) => {
    if (added.length === 0) return;
    onChangeUpdatesQueue((prev) => {
      const existingMap = new Map(
        prev.items.map((item) => [item.path.toLowerCase(), item])
      );
      for (const item of added) {
        existingMap.set(item.path.toLowerCase(), item);
      }
      return {
        ...prev,
        items: Array.from(existingMap.values()),
      };
    });
  };

  const scanAndAddPaths = async (paths: string[]) => {
    if (isBuilding || scanning) return;
    setScanErrors([]);
    setScanning(true);
    const added: UpdateQueueItem[] = [];
    const errors: { path: string; error: BackendErrorValue }[] = [];

    try {
      for (const p of paths) {
        try {
          const info = await invoke<UpdateScanInfo>("scan_update_path", {
            path: p,
          });
          added.push(info);
        } catch (err) {
          errors.push({ path: p, error: toBackendError(err) });
        }
      }
      if (!mountedRef.current) return;
      if (errors.length > 0) {
        setScanErrors(errors);
      }
      mergeUpdateItems(added);
    } finally {
      if (mountedRef.current) {
        setScanning(false);
      }
    }
  };

  const handleAddFiles = async () => {
    if (isBuilding || scanning) return;
    try {
      const selected = await open({
        multiple: true,
        filters: [
          { name: t("dialogs.windowsUpdates"), extensions: ["msu", "cab"] },
        ],
      });
      if (!mountedRef.current) return;
      if (Array.isArray(selected) && selected.length > 0) {
        await scanAndAddPaths(selected);
      }
    } catch (err) {
      if (mountedRef.current) {
        setScanErrors([{ path: "", error: toBackendError(err) }]);
      }
    }
  };

  const handleAddFolder = async () => {
    if (isBuilding || scanning) return;
    try {
      const selected = await open({
        directory: true,
        multiple: false,
      });
      if (!mountedRef.current) return;
      if (typeof selected === "string" && selected.trim()) {
        await scanAndAddPaths([selected]);
      }
    } catch (err) {
      if (mountedRef.current) {
        setScanErrors([{ path: "", error: toBackendError(err) }]);
      }
    }
  };

  const handleRemoveItem = (path: string) => {
    if (isBuilding) return;
    onChangeUpdatesQueue((prev) => ({
      ...prev,
      items: prev.items.filter((i) => i.path !== path),
    }));
  };

  const actionsDisabled = !hasValidImage || isBuilding || scanning;

  return (
    <div className="space-y-4">
      <ScreenHeader
        title={t("screens.updates.title")}
        subtitle={t("screens.updates.subtitle")}
        actions={
          <>
            <FluentButton
              variant="secondary"
              size="md"
              icon={Globe}
              disabled={actionsDisabled}
              onClick={() => setIsCatalogOpen(true)}
            >
              {t("screens.updates.catalogBtn")}
            </FluentButton>
            <FluentButton
              variant="secondary"
              size="md"
              icon={Plus}
              loading={scanning}
              disabled={actionsDisabled}
              onClick={() => void handleAddFiles()}
            >
              {t("screens.updates.addFilesBtn")}
            </FluentButton>
            <FluentButton
              variant="primary"
              size="md"
              icon={FolderPlus}
              loading={scanning}
              disabled={actionsDisabled}
              onClick={() => void handleAddFolder()}
            >
              {t("screens.updates.addFolderBtn")}
            </FluentButton>
          </>
        }
      />

      {!hasValidImage ? (
        <EmptyStateCard
          icon={RefreshCw}
          title={t("screens.updates.emptyTitle")}
          description={t("screens.updates.emptyNeedImage")}
        />
      ) : (
        <>
          <div className="flex items-start gap-2.5 px-4 py-3 rounded-lg bg-surface border border-border-subtle text-[12.5px] text-text-secondary">
            <Info
              className="w-4 h-4 text-accent shrink-0 mt-0.5"
              strokeWidth={1.6}
            />
            <span className="leading-relaxed">
              {t("screens.updates.checkpointInfo")}
            </span>
          </div>

          {scanErrors.length > 0 && (
            <AlertBanner
              variant="danger"
              onDismiss={() => setScanErrors([])}
            >
              {scanErrors.length === 1 ? (
                t("screens.updates.scanError", {
                  error: localizeApiError(scanErrors[0].error, t),
                })
              ) : (
                <ul className="list-disc pl-4 space-y-0.5">
                  {scanErrors.map((item, idx) => (
                    <li key={`${item.path}-${idx}`}>
                      {item.path ? (
                        <>
                          <span className="font-mono">
                            {getBaseName(item.path) || item.path}
                          </span>
                          {": "}
                        </>
                      ) : null}
                      {localizeApiError(item.error, t)}
                    </li>
                  ))}
                </ul>
              )}
            </AlertBanner>
          )}

          {updatesQueue.items.length === 0 ? (
            <EmptyStateCard
              icon={RefreshCw}
              title={t("screens.updates.emptyTitle")}
              description={t("screens.updates.emptyDesc")}
              action={
                <div className="flex flex-wrap items-center justify-center gap-2">
                  <FluentButton
                    variant="secondary"
                    size="md"
                    icon={Globe}
                    disabled={isBuilding || scanning}
                    onClick={() => setIsCatalogOpen(true)}
                  >
                    {t("screens.updates.catalogBtn")}
                  </FluentButton>
                  <FluentButton
                    variant="secondary"
                    size="md"
                    icon={Plus}
                    loading={scanning}
                    disabled={isBuilding || scanning}
                    onClick={() => void handleAddFiles()}
                  >
                    {t("screens.updates.addFilesBtn")}
                  </FluentButton>
                  <FluentButton
                    variant="primary"
                    size="md"
                    icon={FolderPlus}
                    loading={scanning}
                    disabled={isBuilding || scanning}
                    onClick={() => void handleAddFolder()}
                  >
                    {t("screens.updates.addFolderBtn")}
                  </FluentButton>
                </div>
              }
            />
          ) : (
            <div className="bg-surface border border-border-subtle rounded-lg divide-y divide-border-subtle overflow-hidden">
              {updatesQueue.items.map((item) => {
                const baseName = getBaseName(item.path) || item.path;
                const badgeLabel =
                  item.kind === "folder"
                    ? `${t("screens.updates.kindFolder")} • ${t(
                        "screens.updates.packagesCount",
                        { count: item.packageCount }
                      )}`
                    : item.kind.toUpperCase();

                return (
                  <FluentReveal
                    key={item.path}
                    className="px-4 py-3 flex items-center justify-between gap-4 hover:bg-subtle transition-colors"
                  >
                    <div className="flex items-center gap-3 min-w-0">
                      {item.isDirectory ? (
                        <Folder
                          className="w-4 h-4 text-accent shrink-0"
                          strokeWidth={1.7}
                        />
                      ) : (
                        <FileArchive
                          className="w-4 h-4 text-accent shrink-0"
                          strokeWidth={1.7}
                        />
                      )}
                      <div className="min-w-0">
                        <div className="flex items-center gap-2">
                          <span className="text-[13.5px] font-semibold text-text-primary truncate">
                            {baseName}
                          </span>
                          <span className="px-1.5 py-0.5 rounded text-[11px] font-medium bg-subtle text-text-secondary shrink-0">
                            {badgeLabel}
                          </span>
                        </div>
                        <div className="text-[11.5px] font-mono text-text-secondary truncate mt-0.5">
                          {item.path}
                        </div>
                      </div>
                    </div>

                    <div className="flex items-center gap-3 shrink-0">
                      <span className="text-[12px] font-mono text-text-secondary">
                        {formatBytes(item.totalBytes)}
                      </span>
                      <FluentButton
                        variant="dangerSubtle"
                        size="xs"
                        icon={Trash2}
                        disabled={isBuilding}
                        onClick={() => handleRemoveItem(item.path)}
                        title={t("screens.updates.remove")}
                      >
                        {t("screens.updates.remove")}
                      </FluentButton>
                    </div>
                  </FluentReveal>
                );
              })}
            </div>
          )}
        </>
      )}

      {isCatalogOpen && (
        <Suspense fallback={null}>
          <CatalogModal
            editionBuildNumber={editionBuildNumber}
            workspaceDir={workspaceDir}
            isBuilding={isBuilding}
            queuedPaths={updatesQueue.items.map((i) => i.path)}
            onDownloaded={mergeUpdateItems}
            onClose={() => setIsCatalogOpen(false)}
          />
        </Suspense>
      )}
    </div>
  );
}
