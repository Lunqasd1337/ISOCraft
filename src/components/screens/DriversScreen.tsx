import {
  Suspense,
  lazy,
  memo,
  useCallback,
  useDeferredValue,
  useEffect,
  useMemo,
  useRef,
  useState,
  type Dispatch,
  type SetStateAction,
} from "react";
import { useTranslation } from "react-i18next";
import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import {
  Cpu,
  FileCode,
  Folder,
  FolderPlus,
  HardDriveDownload,
  Plus,
  RefreshCw,
  RotateCcw,
  Trash2,
} from "lucide-react";
import { EmptyStateCard, ScreenHeader } from "./ScreenShell";
import {
  FluentSegmentedControl,
  useScreenActive,
} from "../FluentMotion";
import { DriverInfoContent } from "./DriverInfoContent";
import { AlertBanner } from "../ui/AlertBanner";
import { FluentButton } from "../ui/FluentButton";
import { LoadingStateCard } from "../ui/LoadingStateCard";
import { SearchInput } from "../ui/SearchInput";
import { useVariableVirtualList } from "../../hooks/useVariableVirtualList";
import { localizeApiError, toBackendError } from "../../utils/backendErrors";
import { getBaseName } from "../../utils/destinationValidation";
import type {
  BackendErrorValue,
  DriverQueueItem,
  DriverScanResult,
  DriversQueueState,
  HostDriverExportResult,
  ImageCatalog,
  InstalledDriverInfo,
} from "../../types/studio";

const ExportHostDriversModal = lazy(() =>
  import("./ExportHostDriversModal").then((m) => ({
    default: m.ExportHostDriversModal,
  }))
);

type DriversTab = "add" | "installed";
type InstalledFilter =
  | "all"
  | "storage"
  | "network"
  | "display"
  | "audio"
  | "usb"
  | "other"
  | "removing";

interface InstalledDriverRowProps {
  driver: InstalledDriverInfo;
  marked: boolean;
  isBuilding: boolean;
  showTopBorder: boolean;
  measureRef: (el: HTMLElement | null) => void;
  onToggleRemove: (publishedName: string) => void;
}

const InstalledDriverRow = memo(function InstalledDriverRow({
  driver,
  marked,
  isBuilding,
  showTopBorder,
  measureRef,
  onToggleRemove,
}: InstalledDriverRowProps) {
  const { t } = useTranslation();

  return (
    <div
      ref={measureRef}
      className={`px-4 py-3 flex items-center justify-between gap-4 transition-colors ${
        showTopBorder ? "border-t border-border-subtle " : ""
      }${marked ? "bg-status-danger-bg" : "hover:bg-subtle"}`}
    >
      <DriverInfoContent
        driver={driver}
        extraBadges={
          marked ? (
            <span className="px-1.5 py-0.5 rounded text-[11px] font-semibold bg-status-danger-bg text-status-danger shrink-0">
              {t("screens.drivers.markedForRemoval")}
            </span>
          ) : undefined
        }
      />

      <button
        type="button"
        disabled={isBuilding}
        onClick={() => onToggleRemove(driver.publishedName)}
        className={`inline-flex items-center gap-1 px-2.5 py-1 rounded-md text-[12px] font-medium transition-fluent motion-safe:active:scale-[0.98] disabled:opacity-50 disabled:cursor-not-allowed disabled:active:scale-100 shrink-0 ${
          marked
            ? "bg-surface border border-border-subtle text-text-primary hover:bg-subtle"
            : "bg-subtle hover:bg-status-danger-bg hover:text-status-danger text-text-secondary"
        }`}
      >
        {marked ? (
          <>
            <RotateCcw className="w-3.5 h-3.5" strokeWidth={1.6} />
            <span>{t("screens.drivers.keepDriverBtn")}</span>
          </>
        ) : (
          <>
            <Trash2 className="w-3.5 h-3.5" strokeWidth={1.6} />
            <span>{t("screens.drivers.removeDriverBtn")}</span>
          </>
        )}
      </button>
    </div>
  );
});

interface DriversScreenProps {
  hasValidImage: boolean;
  canInjectBootWim: boolean;
  catalog: ImageCatalog | null;
  catalogLoading: boolean;
  catalogError?: BackendErrorValue | null;
  onReloadCatalog?: () => void;
  workspaceDir: string;
  isBuilding?: boolean;
  driversQueue: DriversQueueState;
  onChangeDriversQueue: Dispatch<SetStateAction<DriversQueueState>>;
}

export function DriversScreen({
  hasValidImage,
  canInjectBootWim,
  catalog,
  catalogLoading,
  catalogError = null,
  onReloadCatalog,
  workspaceDir,
  isBuilding = false,
  driversQueue,
  onChangeDriversQueue,
}: DriversScreenProps) {
  const { t } = useTranslation();
  const screenActive = useScreenActive();
  const [tab, setTab] = useState<DriversTab>("add");
  const [scanning, setScanning] = useState(false);
  const [scanErrors, setScanErrors] = useState<
    { path: string; error: BackendErrorValue }[]
  >([]);
  const [exportSuccessBanner, setExportSuccessBanner] = useState<string | null>(null);
  const [isHostExportOpen, setIsHostExportOpen] = useState(false);

  const [installedSearch, setInstalledSearch] = useState("");
  const deferredInstalledSearch = useDeferredValue(installedSearch);
  const [installedFilter, setInstalledFilter] = useState<InstalledFilter>("all");
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const removeSet = useMemo(
    () => new Set(driversQueue.removePublishedNames.map((n) => n.toLowerCase())),
    [driversQueue.removePublishedNames]
  );

  const removeFilterSet = installedFilter === "removing" ? removeSet : null;

  const scanAndAddPaths = async (paths: string[]) => {
    if (isBuilding || scanning) return;
    setScanErrors([]);
    setScanning(true);
    const added: DriverQueueItem[] = [];
    const errors: { path: string; error: BackendErrorValue }[] = [];

    try {
      for (const p of paths) {
        try {
          const res = await invoke<DriverScanResult>("scan_driver_folder", {
            path: p,
          });
          added.push({
            ...res,
            recurse: res.isDirectory,
            forceUnsigned: false,
            injectToInstallWim: true,
            injectToBootWim: false,
          });
        } catch (err) {
          errors.push({ path: p, error: toBackendError(err) });
        }
      }
      if (!mountedRef.current) return;
      if (errors.length > 0) {
        setScanErrors(errors);
      }
      if (added.length > 0) {
        onChangeDriversQueue((prev) => {
          const existingMap = new Map(
            prev.items.map((item) => [item.path.toLowerCase(), item])
          );
          for (const item of added) {
            if (!existingMap.has(item.path.toLowerCase())) {
              existingMap.set(item.path.toLowerCase(), item);
            }
          }
          return {
            ...prev,
            items: Array.from(existingMap.values()),
          };
        });
      }
    } finally {
      if (mountedRef.current) {
        setScanning(false);
      }
    }
  };

  const handleHostDriversExported = (
    res: HostDriverExportResult,
    injectStorageToBootWim: boolean
  ) => {
    const newItems: DriverQueueItem[] = [];
    if (res.storageScan) {
      newItems.push({
        ...res.storageScan,
        recurse: true,
        forceUnsigned: false,
        injectToInstallWim: true,
        injectToBootWim: injectStorageToBootWim,
      });
    }
    if (res.otherScan) {
      newItems.push({
        ...res.otherScan,
        recurse: true,
        forceUnsigned: false,
        injectToInstallWim: true,
        injectToBootWim: false,
      });
    }
    if (res.combinedScan) {
      newItems.push({
        ...res.combinedScan,
        recurse: true,
        forceUnsigned: false,
        injectToInstallWim: true,
        injectToBootWim: false,
      });
    }

    if (newItems.length > 0) {
      onChangeDriversQueue((prev) => {
        const existingMap = new Map(
          prev.items.map((item) => [item.path.toLowerCase(), item])
        );
        for (const item of newItems) {
          existingMap.set(item.path.toLowerCase(), item);
        }
        return {
          ...prev,
          items: Array.from(existingMap.values()),
        };
      });
    }

    setExportSuccessBanner(
      t("screens.drivers.hostExportSuccess", {
        count: res.exportedCount,
        path: res.destinationDir,
      })
    );
    setTab("add");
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

  const handleAddFiles = async () => {
    if (isBuilding || scanning) return;
    try {
      const selected = await open({
        multiple: true,
        filters: [{ name: t("dialogs.driverInf"), extensions: ["inf"] }],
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

  const updateItem = (path: string, patch: Partial<DriverQueueItem>) => {
    if (isBuilding) return;
    onChangeDriversQueue((prev) => ({
      ...prev,
      items: prev.items.map((item) =>
        item.path === path ? { ...item, ...patch } : item
      ),
    }));
  };

  const removeItem = (path: string) => {
    if (isBuilding) return;
    onChangeDriversQueue((prev) => ({
      ...prev,
      items: prev.items.filter((item) => item.path !== path),
    }));
  };

  const toggleRemoveInstalledDriver = useCallback(
    (publishedName: string) => {
      if (isBuilding) return;
      const key = publishedName.toLowerCase();
      onChangeDriversQueue((prev) => {
        const exists = prev.removePublishedNames.some(
          (n) => n.toLowerCase() === key
        );
        return {
          ...prev,
          removePublishedNames: exists
            ? prev.removePublishedNames.filter((n) => n.toLowerCase() !== key)
            : [...prev.removePublishedNames, publishedName],
        };
      });
    },
    [isBuilding, onChangeDriversQueue]
  );

  const handleResetRemoveList = () => {
    if (isBuilding) return;
    onChangeDriversQueue((prev) => ({
      ...prev,
      removePublishedNames: [],
    }));
  };

  const filteredInstalledDrivers = useMemo(() => {
    if (!catalog) return [];
    const q = deferredInstalledSearch.trim().toLowerCase();
    return catalog.drivers.filter((d) => {
      if (removeFilterSet) {
        if (!removeFilterSet.has(d.publishedName.toLowerCase())) return false;
      } else if (installedFilter !== "all") {
        if (installedFilter === "other") {
          if (
            ["storage", "network", "display", "audio", "usb"].includes(
              d.category
            )
          ) {
            return false;
          }
        } else if (d.category !== installedFilter) {
          return false;
        }
      }
      if (!q) return true;
      return (
        d.originalFileName.toLowerCase().includes(q) ||
        d.publishedName.toLowerCase().includes(q) ||
        d.providerName.toLowerCase().includes(q) ||
        d.className.toLowerCase().includes(q)
      );
    });
  }, [catalog, deferredInstalledSearch, installedFilter, removeFilterSet]);

  const {
    listRef,
    startIndex,
    endIndex,
    topSpacerHeight,
    bottomSpacerHeight,
    measureElement,
  } = useVariableVirtualList({
    count: filteredInstalledDrivers.length,
    estimateSize: 60,
    overscan: 8,
    threshold: 40,
    enabled: screenActive && tab === "installed",
    getItemKey: (idx) => filteredInstalledDrivers[idx]?.publishedName ?? idx,
  });

  const visibleInstalledDrivers = filteredInstalledDrivers.slice(
    startIndex,
    endIndex
  );
  const actionsDisabled = !hasValidImage || isBuilding || scanning;

  return (
    <div className="space-y-4">
      <ScreenHeader
        title={t("screens.drivers.title")}
        subtitle={t("screens.drivers.subtitle")}
        actions={
          <>
            <FluentButton
              variant="secondary"
              size="md"
              icon={HardDriveDownload}
              disabled={actionsDisabled}
              onClick={() => setIsHostExportOpen(true)}
            >
              {t("screens.drivers.exportHostBtn")}
            </FluentButton>
            <FluentButton
              variant="secondary"
              size="md"
              icon={Plus}
              loading={scanning}
              disabled={actionsDisabled}
              onClick={() => void handleAddFiles()}
            >
              {t("screens.drivers.addFileBtn")}
            </FluentButton>
            <FluentButton
              variant="primary"
              size="md"
              icon={FolderPlus}
              loading={scanning}
              disabled={actionsDisabled}
              onClick={() => void handleAddFolder()}
            >
              {t("screens.drivers.addFolderBtn")}
            </FluentButton>
          </>
        }
      />

      {!hasValidImage ? (
        <EmptyStateCard
          icon={Cpu}
          title={t("screens.drivers.emptyTitle")}
          description={t("screens.drivers.emptyNeedImage")}
        />
      ) : (
        <>
          <div className="flex flex-wrap items-center justify-between gap-3">
            <FluentSegmentedControl<DriversTab>
              value={tab}
              onChange={setTab}
              ariaLabel={t("screens.drivers.tabAriaLabel")}
              variant="accent"
              size="md"
              options={[
                {
                  value: "add",
                  label: `${t("screens.drivers.tabAdd")} (${driversQueue.items.length})`,
                },
                {
                  value: "installed",
                  label: `${t("screens.drivers.tabInstalled")} (${catalog?.drivers.length ?? 0})`,
                },
              ]}
            />

            {tab === "installed" &&
              driversQueue.removePublishedNames.length > 0 && (
                <FluentButton
                  variant="secondary"
                  size="sm"
                  icon={RotateCcw}
                  disabled={isBuilding}
                  onClick={handleResetRemoveList}
                  className="text-text-secondary hover:text-text-primary"
                >
                  {t("screens.drivers.resetRemoveBtn")}
                </FluentButton>
              )}
          </div>

          {exportSuccessBanner && (
            <AlertBanner
              variant="success"
              onDismiss={() => setExportSuccessBanner(null)}
            >
              <span className="break-all">{exportSuccessBanner}</span>
            </AlertBanner>
          )}

          {scanErrors.length > 0 && (
            <AlertBanner
              variant="danger"
              onDismiss={() => setScanErrors([])}
            >
              {scanErrors.length === 1 ? (
                t("screens.drivers.scanError", {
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

          {tab === "add" ? (
            driversQueue.items.length === 0 ? (
              <EmptyStateCard
                icon={Cpu}
                title={t("screens.drivers.emptyTitle")}
                description={t("screens.drivers.emptyDesc")}
                action={
                  <div className="flex flex-wrap items-center justify-center gap-2">
                    <FluentButton
                      variant="secondary"
                      size="md"
                      icon={HardDriveDownload}
                      disabled={isBuilding || scanning}
                      onClick={() => setIsHostExportOpen(true)}
                    >
                      {t("screens.drivers.exportHostBtn")}
                    </FluentButton>
                    <FluentButton
                      variant="secondary"
                      size="md"
                      icon={Plus}
                      loading={scanning}
                      disabled={isBuilding || scanning}
                      onClick={() => void handleAddFiles()}
                    >
                      {t("screens.drivers.addFileBtn")}
                    </FluentButton>
                    <FluentButton
                      variant="primary"
                      size="md"
                      icon={FolderPlus}
                      loading={scanning}
                      disabled={isBuilding || scanning}
                      onClick={() => void handleAddFolder()}
                    >
                      {t("screens.drivers.addFolderBtn")}
                    </FluentButton>
                  </div>
                }
              />
            ) : (
              <div className="bg-surface border border-border-subtle rounded-lg divide-y divide-border-subtle overflow-hidden">
                {driversQueue.items.map((item) => {
                  const baseName = getBaseName(item.path) || item.path;
                  return (
                    <div key={item.path} className="px-4 py-3 space-y-2.5">
                      <div className="flex items-start justify-between gap-4">
                        <div className="flex items-start gap-3 min-w-0">
                          {item.isDirectory ? (
                            <Folder
                              className="w-4 h-4 text-accent shrink-0 mt-0.5"
                              strokeWidth={1.7}
                            />
                          ) : (
                            <FileCode
                              className="w-4 h-4 text-accent shrink-0 mt-0.5"
                              strokeWidth={1.7}
                            />
                          )}
                          <div className="min-w-0">
                            <div className="flex flex-wrap items-center gap-2">
                              <span className="text-[13.5px] font-semibold text-text-primary truncate">
                                {baseName}
                              </span>
                              <span className="px-1.5 py-0.5 rounded text-[11px] font-medium bg-status-success-bg text-status-success shrink-0">
                                {t("screens.drivers.foundInfBadge", {
                                  count: item.infCount,
                                })}
                              </span>
                            </div>
                            <div className="text-[11.5px] font-mono text-text-secondary truncate mt-0.5">
                              {item.path}
                            </div>
                            {item.sampleInfs.length > 0 && item.isDirectory && (
                              <div className="text-[11px] font-mono text-text-secondary truncate mt-0.5">
                                {item.sampleInfs.join(", ")}
                                {item.infCount > item.sampleInfs.length
                                  ? ", ..."
                                  : ""}
                              </div>
                            )}
                          </div>
                        </div>

                        <FluentButton
                          variant="dangerSubtle"
                          size="xs"
                          icon={Trash2}
                          disabled={isBuilding}
                          onClick={() => removeItem(item.path)}
                          title={t("screens.drivers.remove")}
                        >
                          {t("screens.drivers.remove")}
                        </FluentButton>
                      </div>

                      <div className="pl-7 flex flex-wrap items-center gap-x-5 gap-y-2 text-[12.5px]">
                        <label className="flex items-center gap-2 cursor-pointer text-text-primary">
                          <input
                            type="checkbox"
                            disabled={isBuilding}
                            checked={item.injectToInstallWim}
                            onChange={(e) =>
                              updateItem(item.path, {
                                injectToInstallWim: e.target.checked,
                              })
                            }
                            className="accent-accent"
                          />
                          <span className="font-mono text-[12px]">
                            {t("screens.drivers.targetInstallWim")}
                          </span>
                        </label>

                        <label
                          title={
                            canInjectBootWim
                              ? t("screens.drivers.bootWimHint")
                              : t("screens.drivers.bootWimUnavailable")
                          }
                          className={`flex items-center gap-2 ${
                            canInjectBootWim && !isBuilding
                              ? "cursor-pointer text-text-primary"
                              : "cursor-not-allowed opacity-50 text-text-secondary"
                          }`}
                        >
                          <input
                            type="checkbox"
                            disabled={!canInjectBootWim || isBuilding}
                            checked={canInjectBootWim && item.injectToBootWim}
                            onChange={(e) =>
                              updateItem(item.path, {
                                injectToBootWim: e.target.checked,
                              })
                            }
                            className="accent-accent"
                          />
                          <span className="font-mono text-[12px]">
                            {t("screens.drivers.targetBootWim")}
                          </span>
                        </label>

                        <label className="flex items-center gap-2 cursor-pointer text-text-primary">
                          <input
                            type="checkbox"
                            disabled={isBuilding}
                            checked={item.forceUnsigned}
                            onChange={(e) =>
                              updateItem(item.path, {
                                forceUnsigned: e.target.checked,
                              })
                            }
                            className="accent-accent"
                          />
                          <span>{t("screens.drivers.forceUnsigned")}</span>
                        </label>

                        {item.isDirectory && (
                          <label className="flex items-center gap-2 cursor-pointer text-text-primary">
                            <input
                              type="checkbox"
                              disabled={isBuilding}
                              checked={item.recurse}
                              onChange={(e) =>
                                updateItem(item.path, {
                                  recurse: e.target.checked,
                                })
                              }
                              className="accent-accent"
                            />
                            <span>{t("screens.drivers.recurse")}</span>
                          </label>
                        )}
                      </div>
                    </div>
                  );
                })}
              </div>
            )
          ) : catalogLoading && !catalog ? (
            <LoadingStateCard message={t("screens.drivers.installedLoading")} />
          ) : catalogError && !catalog ? (
            <AlertBanner
              variant="danger"
              action={
                onReloadCatalog ? (
                  <FluentButton
                    variant="secondary"
                    size="xs"
                    icon={RefreshCw}
                    disabled={isBuilding}
                    onClick={onReloadCatalog}
                  >
                    {t("common.retry")}
                  </FluentButton>
                ) : undefined
              }
            >
              {t("screens.image.catalogError", {
                error: localizeApiError(catalogError, t),
              })}
            </AlertBanner>
          ) : !catalog || catalog.drivers.length === 0 ? (
            <EmptyStateCard
              icon={Cpu}
              title={t("screens.drivers.installedEmptyTitle")}
              description={t("screens.drivers.installedEmptyDesc")}
            />
          ) : (
            <div className="space-y-3">
              {/* Search & Filter */}
              <div className="flex flex-wrap items-center gap-2.5">
                <SearchInput
                  value={installedSearch}
                  onChange={setInstalledSearch}
                  placeholder={t("screens.drivers.installedSearchPlaceholder")}
                  size="md"
                  surface="surface"
                  className="flex-1 min-w-[220px]"
                />
                <div className="max-w-full overflow-x-auto pb-0.5">
                  <FluentSegmentedControl<InstalledFilter>
                    value={installedFilter}
                    onChange={setInstalledFilter}
                    ariaLabel={t("screens.drivers.filterAriaLabel")}
                    variant="accent"
                    size="sm"
                    options={[
                      {
                        value: "all",
                        label: t("screens.drivers.categories.all"),
                      },
                      {
                        value: "storage",
                        label: t("screens.drivers.categories.storage"),
                      },
                      {
                        value: "network",
                        label: t("screens.drivers.categories.network"),
                      },
                      {
                        value: "display",
                        label: t("screens.drivers.categories.display"),
                      },
                      {
                        value: "audio",
                        label: t("screens.drivers.categories.audio"),
                      },
                      {
                        value: "usb",
                        label: t("screens.drivers.categories.usb"),
                      },
                      {
                        value: "other",
                        label: t("screens.drivers.categories.other"),
                      },
                      {
                        value: "removing",
                        label: t("screens.drivers.filterRemoving", {
                          count: driversQueue.removePublishedNames.length,
                        }),
                      },
                    ]}
                  />
                </div>
              </div>

              {filteredInstalledDrivers.length === 0 ? (
                <div className="bg-surface border border-border-subtle rounded-lg px-5 py-8 text-center text-[13px] text-text-secondary">
                  {t("screens.drivers.installedNoMatches")}
                </div>
              ) : (
                <div
                  ref={listRef}
                  className="bg-surface border border-border-subtle rounded-lg overflow-hidden"
                >
                  {topSpacerHeight > 0 && (
                    <div
                      style={{ height: topSpacerHeight }}
                      aria-hidden="true"
                    />
                  )}
                  {visibleInstalledDrivers.map((drv, idx) => {
                    const actualIndex = startIndex + idx;
                    const marked = removeSet.has(
                      drv.publishedName.toLowerCase()
                    );
                    return (
                      <InstalledDriverRow
                        key={drv.publishedName}
                        driver={drv}
                        marked={marked}
                        isBuilding={isBuilding}
                        showTopBorder={actualIndex > 0}
                        measureRef={measureElement(
                          actualIndex,
                          drv.publishedName
                        )}
                        onToggleRemove={toggleRemoveInstalledDriver}
                      />
                    );
                  })}
                  {bottomSpacerHeight > 0 && (
                    <div
                      style={{ height: bottomSpacerHeight }}
                      aria-hidden="true"
                    />
                  )}
                </div>
              )}
            </div>
          )}
        </>
      )}

      {isHostExportOpen && (
        <Suspense fallback={null}>
          <ExportHostDriversModal
            workspaceDir={workspaceDir}
            canInjectBootWim={canInjectBootWim}
            onExported={handleHostDriversExported}
            onClose={() => setIsHostExportOpen(false)}
          />
        </Suspense>
      )}
    </div>
  );
}
