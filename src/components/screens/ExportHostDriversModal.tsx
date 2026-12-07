import {
  memo,
  useCallback,
  useDeferredValue,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
} from "react";
import { useTranslation } from "react-i18next";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";
import {
  CheckSquare,
  FolderOpen,
  HardDriveDownload,
  Loader2,
  RefreshCw,
  Square,
  X,
} from "lucide-react";
import { FluentModal, useAnimatedModalClose } from "../FluentModal";
import { DriverInfoContent } from "./DriverInfoContent";
import { AlertBanner } from "../ui/AlertBanner";
import { FluentButton } from "../ui/FluentButton";
import { LoadingStateCard } from "../ui/LoadingStateCard";
import { SearchInput } from "../ui/SearchInput";
import { useVariableVirtualList } from "../../hooks/useVariableVirtualList";
import { localizeApiError, toBackendError } from "../../utils/backendErrors";
import { driverCategoryLabelKey } from "../../utils/driverCategories";
import type {
  BackendErrorValue,
  DriverExportProgress,
  HostDriverExportResult,
  InstalledDriverInfo,
} from "../../types/studio";

interface ExportDriverRowProps {
  driver: InstalledDriverInfo;
  checked: boolean;
  exporting: boolean;
  showTopBorder: boolean;
  measureRef: (el: HTMLElement | null) => void;
  onToggle: (publishedName: string) => void;
}

const ExportDriverRow = memo(function ExportDriverRow({
  driver,
  checked,
  exporting,
  showTopBorder,
  measureRef,
  onToggle,
}: ExportDriverRowProps) {
  return (
    <label
      ref={measureRef}
      className={`px-5 py-2.5 flex items-start gap-3 transition-colors ${
        showTopBorder ? "border-t border-border-subtle " : ""
      }${exporting ? "cursor-not-allowed opacity-70" : "cursor-pointer hover:bg-subtle"}`}
    >
      <input
        type="checkbox"
        disabled={exporting}
        checked={checked}
        onChange={() => onToggle(driver.publishedName)}
        className="accent-accent mt-1 shrink-0"
      />
      <DriverInfoContent driver={driver} titleSizeClass="text-[13px]" />
    </label>
  );
});

interface ExportHostDriversModalProps {
  workspaceDir: string;
  canInjectBootWim: boolean;
  onExported: (
    result: HostDriverExportResult,
    injectStorageToBootWim: boolean
  ) => void;
  onClose: () => void;
}

const CATEGORY_ORDER = [
  "all",
  "storage",
  "network",
  "display",
  "audio",
  "usb",
  "bluetooth",
  "input",
  "other",
] as const;

function buildDefaultExportDir(workspaceDir: string): string {
  const cleanWs = workspaceDir.trim().replace(/[\\/]+$/, "");
  const now = new Date();
  const yyyy = now.getFullYear();
  const mm = String(now.getMonth() + 1).padStart(2, "0");
  const dd = String(now.getDate()).padStart(2, "0");
  const hh = String(now.getHours()).padStart(2, "0");
  const mi = String(now.getMinutes()).padStart(2, "0");
  const base = cleanWs || "C:\\ISOCraft";
  return `${base}\\exports\\drivers\\host_${yyyy}${mm}${dd}_${hh}${mi}`;
}

export function ExportHostDriversModal({
  workspaceDir,
  canInjectBootWim,
  onExported,
  onClose,
}: ExportHostDriversModalProps) {
  const { t } = useTranslation();
  const [drivers, setDrivers] = useState<InstalledDriverInfo[]>([]);
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<BackendErrorValue | null>(null);
  const [search, setSearch] = useState("");
  const deferredSearch = useDeferredValue(search);
  const [categoryFilter, setCategoryFilter] = useState<string>("all");
  const [selectedNames, setSelectedNames] = useState<Set<string>>(() => new Set());
  const [destinationDir, setDestinationDir] = useState<string>(() =>
    buildDefaultExportDir(workspaceDir)
  );
  const [autoSplitStorage, setAutoSplitStorage] =
    useState<boolean>(canInjectBootWim);

  const [exporting, setExporting] = useState(false);
  const [cancelling, setCancelling] = useState(false);
  const [exportProgress, setExportProgress] =
    useState<DriverExportProgress | null>(null);
  const [exportError, setExportError] = useState<BackendErrorValue | null>(null);

  const mountedRef = useRef(true);
  const loadSeqRef = useRef(0);
  const scrollContainerRef = useRef<HTMLDivElement>(null);
  const destInputId = useId();

  const { isClosing, requestClose } = useAnimatedModalClose(onClose, {
    locked: exporting,
  });

  const loadDrivers = useCallback(async () => {
    const seq = ++loadSeqRef.current;
    setLoading(true);
    setLoadError(null);
    try {
      const items = await invoke<InstalledDriverInfo[]>("list_host_drivers");
      if (!mountedRef.current || loadSeqRef.current !== seq) return;
      setDrivers(items);
    } catch (err) {
      if (!mountedRef.current || loadSeqRef.current !== seq) return;
      setLoadError(toBackendError(err));
    } finally {
      if (mountedRef.current && loadSeqRef.current === seq) {
        setLoading(false);
      }
    }
  }, []);

  useEffect(() => {
    mountedRef.current = true;
    void loadDrivers();
    return () => {
      mountedRef.current = false;
      loadSeqRef.current += 1;
    };
  }, [loadDrivers]);

  useEffect(() => {
    let active = true;
    const unlisten = listen<DriverExportProgress>(
      "driver-export-progress",
      (event) => {
        if (!active) return;
        setExportProgress(event.payload);
      }
    );
    return () => {
      active = false;
      unlisten.then((fn) => fn()).catch(() => {});
    };
  }, []);

  const availableCategories = useMemo(() => {
    const counts = new Map<string, number>();
    for (const d of drivers) {
      counts.set(d.category, (counts.get(d.category) ?? 0) + 1);
    }
    return CATEGORY_ORDER.filter(
      (cat) => cat === "all" || (counts.get(cat) ?? 0) > 0
    ).map((cat) => ({
      id: cat,
      count: cat === "all" ? drivers.length : counts.get(cat) ?? 0,
    }));
  }, [drivers]);

  const filteredDrivers = useMemo(() => {
    const q = deferredSearch.trim().toLowerCase();
    return drivers.filter((d) => {
      if (categoryFilter !== "all" && d.category !== categoryFilter) return false;
      if (!q) return true;
      return (
        d.originalFileName.toLowerCase().includes(q) ||
        d.publishedName.toLowerCase().includes(q) ||
        d.providerName.toLowerCase().includes(q) ||
        d.className.toLowerCase().includes(q)
      );
    });
  }, [categoryFilter, deferredSearch, drivers]);

  const {
    listRef,
    startIndex,
    endIndex,
    topSpacerHeight,
    bottomSpacerHeight,
    measureElement,
  } = useVariableVirtualList({
    count: filteredDrivers.length,
    estimateSize: 58,
    overscan: 8,
    threshold: 40,
    scrollContainerRef,
    enabled: !loading && !loadError && filteredDrivers.length > 0,
    getItemKey: (idx) => filteredDrivers[idx]?.publishedName ?? idx,
  });

  const toggleDriver = useCallback(
    (publishedName: string) => {
      if (exporting) return;
      const key = publishedName.toLowerCase();
      setSelectedNames((prev) => {
        const next = new Set(prev);
        if (next.has(key)) next.delete(key);
        else next.add(key);
        return next;
      });
    },
    [exporting]
  );

  const handleSelectVisible = () => {
    if (exporting) return;
    setSelectedNames((prev) => {
      const next = new Set(prev);
      for (const d of filteredDrivers) {
        next.add(d.publishedName.toLowerCase());
      }
      return next;
    });
  };

  const handleClearSelection = () => {
    if (exporting) return;
    setSelectedNames(new Set());
  };

  const handleBrowseDestination = async () => {
    if (exporting) return;
    try {
      const selected = await open({
        directory: true,
        multiple: false,
      });
      if (!mountedRef.current) return;
      if (typeof selected === "string" && selected.trim()) {
        setDestinationDir(selected);
      }
    } catch (err) {
      if (mountedRef.current) {
        setExportError(toBackendError(err));
      }
    }
  };

  const runExport = async (exportAll: boolean) => {
    if (exporting || loading) return;
    if (!exportAll && selectedNames.size === 0) return;

    setExporting(true);
    setCancelling(false);
    setExportError(null);
    setExportProgress(null);

    try {
      const publishedNames = drivers
        .filter((d) => selectedNames.has(d.publishedName.toLowerCase()))
        .map((d) => d.publishedName);

      const res = await invoke<HostDriverExportResult>("export_host_drivers", {
        request: {
          publishedNames: exportAll ? [] : publishedNames,
          exportAll,
          destinationDir: destinationDir.trim(),
          autoSplitStorage: canInjectBootWim ? autoSplitStorage : false,
        },
      });
      if (!mountedRef.current) return;
      onExported(res, canInjectBootWim && autoSplitStorage);
      setExporting(false);
      requestClose({ force: true });
    } catch (err) {
      if (!mountedRef.current) return;
      setExportError(toBackendError(err));
      setExporting(false);
      setCancelling(false);
    }
  };

  const handleCancelExport = async () => {
    if (!exporting || cancelling) return;
    setCancelling(true);
    try {
      await invoke("cancel_driver_export");
    } catch (err) {
      if (mountedRef.current) {
        setExportError(toBackendError(err));
      }
    }
  };

  const progressPct =
    exportProgress && exportProgress.total > 0
      ? Math.min(
          100,
          Math.round((exportProgress.current / exportProgress.total) * 100)
        )
      : null;

  const visibleDrivers = filteredDrivers.slice(startIndex, endIndex);

  return (
    <FluentModal
      isClosing={isClosing}
      onRequestClose={requestClose}
      ariaLabel={t("screens.drivers.hostExportModal.title")}
      maxWidthClass="max-w-[760px]"
      panelClassName="flex flex-col max-h-[86vh]"
    >
      {/* Header */}
      <div className="px-5 py-4 border-b border-border-subtle flex items-start justify-between gap-4">
        <div className="min-w-0">
          <h2 className="text-[15.5px] font-semibold text-text-primary flex items-center gap-2">
            <HardDriveDownload
              className="w-4 h-4 text-accent shrink-0"
              strokeWidth={1.75}
            />
            <span>{t("screens.drivers.hostExportModal.title")}</span>
          </h2>
          <p className="text-[12px] text-text-secondary mt-0.5">
            {t("screens.drivers.hostExportModal.subtitle")}
          </p>
        </div>
        <button
          type="button"
          disabled={exporting}
          onClick={requestClose}
          aria-label={t("modals.closeAria")}
          className="w-7 h-7 rounded-md flex items-center justify-center text-text-secondary hover:text-text-primary hover:bg-subtle transition-fluent motion-safe:active:scale-[0.95] disabled:opacity-40 disabled:cursor-not-allowed disabled:active:scale-100 shrink-0"
        >
          <X className="w-4 h-4" strokeWidth={1.75} />
        </button>
      </div>

      {/* Filter & Search Bar */}
      <div className="px-5 py-3 border-b border-border-subtle space-y-2.5 bg-canvas">
        <div className="flex flex-wrap items-center gap-2">
          <SearchInput
            value={search}
            onChange={setSearch}
            disabled={loading || exporting}
            placeholder={t(
              "screens.drivers.hostExportModal.searchPlaceholder"
            )}
            size="sm"
            surface="surface"
            className="flex-1 min-w-[200px]"
          />
          <FluentButton
            variant="secondary"
            size="xs"
            icon={CheckSquare}
            disabled={loading || exporting || filteredDrivers.length === 0}
            onClick={handleSelectVisible}
          >
            {t("screens.drivers.hostExportModal.selectVisible")}
          </FluentButton>
          <FluentButton
            variant="secondary"
            size="xs"
            icon={Square}
            disabled={loading || exporting || selectedNames.size === 0}
            onClick={handleClearSelection}
            className="text-text-secondary hover:text-text-primary"
          >
            {t("screens.drivers.hostExportModal.clearSelection")}
          </FluentButton>
        </div>

        <div className="flex flex-wrap items-center gap-1.5">
          {availableCategories.map((cat) => {
            const active = categoryFilter === cat.id;
            return (
              <button
                key={cat.id}
                type="button"
                aria-pressed={active}
                disabled={loading || exporting}
                onClick={() => setCategoryFilter(cat.id)}
                className={`px-2.5 py-1 rounded-md text-[11.5px] font-medium border transition-fluent motion-safe:active:scale-[0.98] disabled:opacity-50 disabled:active:scale-100 ${
                  active
                    ? "bg-accent border-accent text-accent-fg"
                    : "bg-surface border-border-subtle text-text-secondary hover:text-text-primary hover:bg-subtle"
                }`}
              >
                {t(driverCategoryLabelKey(cat.id))} ({cat.count})
              </button>
            );
          })}
        </div>
      </div>

      {/* Driver List */}
      <div
        ref={scrollContainerRef}
        className="flex-1 overflow-y-auto min-h-[220px]"
      >
        {loading ? (
          <LoadingStateCard
            compact
            message={t("screens.drivers.hostExportModal.loading")}
            className="border-0 rounded-none bg-transparent"
          />
        ) : loadError ? (
          <div className="p-6 flex flex-col items-center text-center gap-3">
            <AlertBanner variant="danger" animate={false}>
              {localizeApiError(loadError, t)}
            </AlertBanner>
            <FluentButton
              variant="secondary"
              size="sm"
              icon={RefreshCw}
              onClick={() => void loadDrivers()}
            >
              {t("screens.drivers.hostExportModal.retry")}
            </FluentButton>
          </div>
        ) : filteredDrivers.length === 0 ? (
          <div className="py-10 text-center text-[13px] text-text-secondary">
            {t("screens.drivers.hostExportModal.noMatches")}
          </div>
        ) : (
          <div ref={listRef}>
            {topSpacerHeight > 0 && (
              <div style={{ height: topSpacerHeight }} aria-hidden="true" />
            )}
            {visibleDrivers.map((drv, idx) => {
              const actualIndex = startIndex + idx;
              const key = drv.publishedName.toLowerCase();
              const checked = selectedNames.has(key);
              return (
                <ExportDriverRow
                  key={drv.publishedName}
                  driver={drv}
                  checked={checked}
                  exporting={exporting}
                  showTopBorder={actualIndex > 0}
                  measureRef={measureElement(actualIndex, drv.publishedName)}
                  onToggle={toggleDriver}
                />
              );
            })}
            {bottomSpacerHeight > 0 && (
              <div style={{ height: bottomSpacerHeight }} aria-hidden="true" />
            )}
          </div>
        )}
      </div>

      {/* Footer / Destination & Export Progress */}
      <div className="px-5 py-4 border-t border-border-subtle bg-sidebar space-y-3">
        {exportError && (
          <AlertBanner
            variant="danger"
            onDismiss={() => setExportError(null)}
            className="px-3 py-2 text-[12px]"
          >
            {localizeApiError(exportError, t)}
          </AlertBanner>
        )}

        {exporting ? (
          <div className="animate-fluent-item space-y-2.5">
            <div className="flex items-center justify-between gap-3 text-[12.5px]">
              <div className="flex items-center gap-2 text-text-primary font-medium min-w-0">
                <Loader2
                  className="w-4 h-4 animate-spin text-accent shrink-0"
                  strokeWidth={1.8}
                />
                <span className="truncate">
                  {exportProgress
                    ? t("screens.drivers.hostExportModal.exportProgress", {
                        current: exportProgress.current,
                        total: exportProgress.total,
                        name: exportProgress.driverName,
                      })
                    : t("screens.drivers.hostExportModal.exportingLabel")}
                </span>
              </div>
              {progressPct !== null && (
                <span className="font-mono text-text-secondary shrink-0">
                  {progressPct}%
                </span>
              )}
            </div>
            <div
              role="progressbar"
              aria-valuemin={0}
              aria-valuemax={100}
              aria-valuenow={progressPct ?? undefined}
              aria-label={t("screens.drivers.hostExportModal.progressAriaLabel")}
              className="w-full h-1.5 rounded-full bg-subtle overflow-hidden"
            >
              {progressPct !== null ? (
                <div
                  className="h-full w-full origin-left bg-accent fluent-progress-fill"
                  style={{ transform: `scaleX(${Math.min(1, Math.max(0, progressPct / 100))})` }}
                />
              ) : (
                <div className="h-full w-2/5 bg-accent animate-fluent-indeterminate rounded-full" />
              )}
            </div>
            <div className="flex justify-end">
              <FluentButton
                variant="danger"
                size="sm"
                disabled={cancelling}
                onClick={() => void handleCancelExport()}
              >
                {cancelling
                  ? t("screens.drivers.hostExportModal.cancelling")
                  : t("screens.drivers.hostExportModal.cancelExport")}
              </FluentButton>
            </div>
          </div>
        ) : (
          <>
            <div className="space-y-1.5">
              <label
                htmlFor={destInputId}
                className="block text-[12px] font-semibold text-text-primary"
              >
                {t("screens.drivers.hostExportModal.destLabel")}
              </label>
              <div className="flex items-center gap-2">
                <input
                  id={destInputId}
                  type="text"
                  value={destinationDir}
                  onChange={(e) => setDestinationDir(e.target.value)}
                  className="flex-1 px-3 py-1.5 rounded-md bg-surface border border-border-subtle text-[12px] font-mono text-text-primary focus:outline-none focus:border-accent focus-visible:ring-2 focus-visible:ring-accent/30 transition-colors duration-150"
                />
                <FluentButton
                  variant="secondary"
                  size="sm"
                  icon={FolderOpen}
                  onClick={() => void handleBrowseDestination()}
                >
                  {t("screens.drivers.hostExportModal.browse")}
                </FluentButton>
              </div>
            </div>

            <div className="flex flex-wrap items-center justify-between gap-3 pt-1">
              <label
                title={
                  canInjectBootWim
                    ? undefined
                    : t("screens.drivers.bootWimUnavailable")
                }
                className={`flex items-center gap-2 text-[12.5px] ${
                  canInjectBootWim
                    ? "cursor-pointer text-text-primary"
                    : "cursor-not-allowed opacity-50 text-text-secondary"
                }`}
              >
                <input
                  type="checkbox"
                  disabled={!canInjectBootWim}
                  checked={canInjectBootWim && autoSplitStorage}
                  onChange={(e) => setAutoSplitStorage(e.target.checked)}
                  className="accent-accent"
                />
                <span>{t("screens.drivers.hostExportModal.autoSplitStorage")}</span>
              </label>

              <div className="flex items-center gap-2">
                <FluentButton
                  variant="secondary"
                  size="sm"
                  onClick={requestClose}
                >
                  {t("screens.drivers.hostExportModal.close")}
                </FluentButton>
                <FluentButton
                  variant="secondary"
                  size="sm"
                  disabled={
                    loading || drivers.length === 0 || !destinationDir.trim()
                  }
                  onClick={() => void runExport(true)}
                >
                  {t("screens.drivers.hostExportModal.exportAllBtn", {
                    count: drivers.length,
                  })}
                </FluentButton>
                <FluentButton
                  variant="primary"
                  size="sm"
                  icon={HardDriveDownload}
                  disabled={
                    loading ||
                    selectedNames.size === 0 ||
                    !destinationDir.trim()
                  }
                  onClick={() => void runExport(false)}
                >
                  {t("screens.drivers.hostExportModal.exportSelectedBtn", {
                    count: selectedNames.size,
                  })}
                </FluentButton>
              </div>
            </div>
          </>
        )}
      </div>
    </FluentModal>
  );
}
