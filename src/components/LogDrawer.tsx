import {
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
import { save } from "@tauri-apps/plugin-dialog";
import { Check, Copy, Download, X } from "lucide-react";
import { FluentSegmentedControl } from "./FluentMotion";
import { SearchInput } from "./ui/SearchInput";
import { MOTION_DURATION_MS, prefersReducedMotion } from "../utils/motion";
import type { BackendErrorValue } from "../types/studio";
import { localizeApiError, toBackendError } from "../utils/backendErrors";
import { useLogs } from "../hooks/useLogStore";
import { useVariableVirtualList } from "../hooks/useVariableVirtualList";

type LogLevelFilter = "all" | "warn" | "error";

interface LogDrawerProps {
  isOpen: boolean;
  onClose: () => void;
}

interface LogDrawerContentProps {
  expanded: boolean;
  levelFilter: LogLevelFilter;
  onChangeLevelFilter: Dispatch<SetStateAction<LogLevelFilter>>;
  search: string;
  onChangeSearch: Dispatch<SetStateAction<string>>;
  onClose: () => void;
}

function LogDrawerContent({
  expanded,
  levelFilter,
  onChangeLevelFilter,
  search,
  onChangeSearch,
  onClose,
}: LogDrawerContentProps) {
  const { t } = useTranslation();
  const logs = useLogs();
  const scrollContainerRef = useRef<HTMLDivElement>(null);
  const isNearBottomRef = useRef(true);
  const mountedRef = useRef(true);
  const [exportMsg, setExportMsg] = useState<
    { ok: true; path: string } | { ok: false; error: BackendErrorValue } | null
  >(null);
  const [exporting, setExporting] = useState(false);
  const exportingRef = useRef(false);
  const deferredSearch = useDeferredValue(search);
  const [copied, setCopied] = useState(false);
  const copyTimerRef = useRef<number | null>(null);
  const exportTimerRef = useRef<number | null>(null);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
      if (exportTimerRef.current !== null) {
        window.clearTimeout(exportTimerRef.current);
      }
    };
  }, []);

  const filteredLogs = useMemo(() => {
    const q = deferredSearch.trim().toLowerCase();
    return logs.filter((entry) => {
      if (
        levelFilter === "warn" &&
        entry.level !== "warn" &&
        entry.level !== "error"
      ) {
        return false;
      }
      if (levelFilter === "error" && entry.level !== "error") {
        return false;
      }
      if (!q) return true;
      return (
        entry.message.toLowerCase().includes(q) ||
        entry.timestamp.toLowerCase().includes(q)
      );
    });
  }, [deferredSearch, levelFilter, logs]);

  const {
    listRef,
    startIndex,
    endIndex,
    topSpacerHeight,
    bottomSpacerHeight,
    totalHeight,
    measureElement,
    scrollToBottom,
  } = useVariableVirtualList({
    count: filteredLogs.length,
    estimateSize: 24,
    overscan: 12,
    threshold: 100,
    getItemKey: (idx) => filteredLogs[idx]?.id ?? idx,
    scrollContainerRef,
    enabled: true,
    anchorScrollOnTopResize: () => !isNearBottomRef.current,
  });

  const lastEntryId =
    filteredLogs.length > 0 ? filteredLogs[filteredLogs.length - 1].id : null;

  useEffect(() => {
    if (isNearBottomRef.current) {
      scrollToBottom();
    }
  }, [lastEntryId, totalHeight, scrollToBottom]);

  const handleCopy = async () => {
    if (filteredLogs.length === 0) return;
    const text = filteredLogs
      .map((e) => `[${e.timestamp}] ${e.level.toUpperCase()} ${e.message}`)
      .join("\n");
    try {
      await navigator.clipboard.writeText(text);
      if (!mountedRef.current) return;
      setCopied(true);
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
      copyTimerRef.current = window.setTimeout(() => {
        copyTimerRef.current = null;
        if (mountedRef.current) setCopied(false);
      }, 2000);
    } catch {
      // ignore clipboard errors
    }
  };

  const handleScroll = () => {
    const el = scrollContainerRef.current;
    if (!el) return;
    isNearBottomRef.current =
      el.scrollHeight - el.scrollTop - el.clientHeight < 48;
  };

  const visibleLogs = filteredLogs.slice(startIndex, endIndex);

  const handleExport = async () => {
    if (exportingRef.current) return;
    exportingRef.current = true;
    setExporting(true);
    try {
      const dest = await save({
        defaultPath: "isocraft-diagnostics.log",
        filters: [{ name: t("dialogs.logFiles"), extensions: ["log", "txt"] }],
      });
      if (!dest || !mountedRef.current) return;
      const savedPath = await invoke<string>("export_diagnostics", {
        destPath: dest,
      });
      if (!mountedRef.current) return;
      setExportMsg({ ok: true, path: savedPath });
      if (exportTimerRef.current !== null) {
        window.clearTimeout(exportTimerRef.current);
      }
      exportTimerRef.current = window.setTimeout(() => {
        exportTimerRef.current = null;
        if (mountedRef.current) setExportMsg(null);
      }, 4000);
    } catch (err) {
      if (mountedRef.current) {
        setExportMsg({ ok: false, error: toBackendError(err) });
      }
    } finally {
      exportingRef.current = false;
      if (mountedRef.current) {
        setExporting(false);
      }
    }
  };

  return (
    <section
      id="isocraft-log-drawer"
      aria-label={t("logDrawer.title")}
      className={`h-[200px] bg-surface border-t border-border-subtle shadow-lg flex flex-col ${
        expanded
          ? "opacity-100 translate-y-0 fluent-drawer-panel-open"
          : "opacity-0 translate-y-full fluent-drawer-panel-close"
      }`}
    >
      <div className="min-h-10 px-4 py-1.5 border-b border-border-subtle flex items-center justify-between gap-3 bg-sidebar shrink-0">
        <div className="flex items-center gap-3 min-w-0">
          <span className="text-[12.5px] font-semibold text-text-primary shrink-0">
            {t("logDrawer.title")}
          </span>
          {exportMsg && (
            <span
              className={`animate-fluent-item text-[11.5px] truncate max-w-[280px] ${
                exportMsg.ok ? "text-status-success" : "text-status-danger"
              }`}
            >
              {exportMsg.ok
                ? t("logDrawer.exported", { path: exportMsg.path })
                : localizeApiError(exportMsg.error, t)}
            </span>
          )}
        </div>
        <div className="flex items-center gap-2 shrink-0">
          <FluentSegmentedControl<LogLevelFilter>
            value={levelFilter}
            onChange={onChangeLevelFilter}
            variant="accent"
            size="xs"
            ariaLabel={t("logDrawer.filterAriaLabel")}
            options={[
              { value: "all", label: t("logDrawer.filterAll") },
              { value: "warn", label: t("logDrawer.filterWarn") },
              { value: "error", label: t("logDrawer.filterError") },
            ]}
          />
          <SearchInput
            value={search}
            onChange={onChangeSearch}
            placeholder={t("logDrawer.searchPlaceholder")}
            size="xs"
            surface="surface"
            className="w-36 sm:w-44"
          />
          <button
            type="button"
            onClick={() => void handleCopy()}
            disabled={filteredLogs.length === 0}
            className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded text-[12px] font-medium text-text-primary bg-surface border border-border-subtle hover:bg-subtle transition-fluent motion-safe:active:scale-[0.98] disabled:opacity-45 disabled:cursor-not-allowed disabled:active:scale-100"
          >
            {copied ? (
              <Check className="w-3.5 h-3.5 text-status-success" strokeWidth={1.8} />
            ) : (
              <Copy className="w-3.5 h-3.5" strokeWidth={1.6} />
            )}
            <span>{copied ? t("logDrawer.copied") : t("logDrawer.copy")}</span>
          </button>
          <button
            type="button"
            disabled={exporting}
            onClick={() => void handleExport()}
            className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded text-[12px] font-medium text-text-primary bg-surface border border-border-subtle hover:bg-subtle transition-fluent motion-safe:active:scale-[0.98] disabled:opacity-50 disabled:cursor-not-allowed disabled:active:scale-100"
          >
            <Download className="w-3.5 h-3.5" strokeWidth={1.6} />
            <span>{t("logDrawer.export")}</span>
          </button>
          <button
            type="button"
            onClick={onClose}
            title={t("logDrawer.close")}
            aria-label={t("logDrawer.close")}
            className="w-7 h-7 rounded flex items-center justify-center text-text-secondary hover:text-text-primary hover:bg-subtle transition-fluent motion-safe:active:scale-[0.95] disabled:active:scale-100"
          >
            <X className="w-3.5 h-3.5" strokeWidth={1.75} />
          </button>
        </div>
      </div>

      <div
        ref={scrollContainerRef}
        onScroll={handleScroll}
        role="log"
        aria-live="polite"
        aria-label={t("logDrawer.title")}
        className="flex-1 overflow-y-auto px-4 py-2 font-mono text-[12px] leading-relaxed select-text"
      >
        {logs.length === 0 ? (
          <div className="text-text-secondary italic py-4">
            {t("logDrawer.empty")}
          </div>
        ) : filteredLogs.length === 0 ? (
          <div className="text-text-secondary italic py-4">
            {t("logDrawer.noMatches")}
          </div>
        ) : (
          <div ref={listRef}>
            {topSpacerHeight > 0 && (
              <div style={{ height: topSpacerHeight }} aria-hidden="true" />
            )}
            {visibleLogs.map((entry, idx) => {
              const actualIndex = startIndex + idx;
              const levelColor =
                entry.level === "error"
                  ? "text-status-danger"
                  : entry.level === "warn"
                  ? "text-status-warning"
                  : "text-text-secondary";
              return (
                <div
                  key={entry.id ?? actualIndex}
                  ref={measureElement(actualIndex, entry.id ?? actualIndex)}
                  className="flex items-start gap-2.5 py-0.5 min-h-[24px]"
                >
                  <span className="text-text-secondary shrink-0">
                    [{entry.timestamp}]
                  </span>
                  <span className={`uppercase font-semibold shrink-0 w-11 ${levelColor}`}>
                    {entry.level}
                  </span>
                  <span className="text-text-primary break-all">{entry.message}</span>
                </div>
              );
            })}
            {bottomSpacerHeight > 0 && (
              <div style={{ height: bottomSpacerHeight }} aria-hidden="true" />
            )}
          </div>
        )}
      </div>
    </section>
  );
}

export function LogDrawer({ isOpen, onClose }: LogDrawerProps) {
  const [levelFilter, setLevelFilter] = useState<LogLevelFilter>("all");
  const [search, setSearch] = useState("");
  const [rendered, setRendered] = useState(isOpen);
  const [expanded, setExpanded] = useState(isOpen && prefersReducedMotion());
  const closeTimerRef = useRef<number | null>(null);
  const rafRef = useRef<number | null>(null);
  const rafInnerRef = useRef<number | null>(null);

  const cancelPending = () => {
    if (closeTimerRef.current !== null) {
      window.clearTimeout(closeTimerRef.current);
      closeTimerRef.current = null;
    }
    if (rafRef.current !== null) {
      window.cancelAnimationFrame(rafRef.current);
      rafRef.current = null;
    }
    if (rafInnerRef.current !== null) {
      window.cancelAnimationFrame(rafInnerRef.current);
      rafInnerRef.current = null;
    }
  };

  useEffect(() => {
    cancelPending();

    if (isOpen) {
      setRendered(true);
      if (prefersReducedMotion()) {
        setExpanded(true);
      }
      return;
    }

    setExpanded(false);
    if (prefersReducedMotion()) {
      setRendered(false);
    } else if (rendered) {
      closeTimerRef.current = window.setTimeout(() => {
        closeTimerRef.current = null;
        setRendered(false);
      }, MOTION_DURATION_MS.drawerClose);
    }
  }, [isOpen, rendered]);

  useEffect(() => {
    if (!rendered || !isOpen || prefersReducedMotion()) return;
    rafRef.current = window.requestAnimationFrame(() => {
      rafRef.current = null;
      rafInnerRef.current = window.requestAnimationFrame(() => {
        rafInnerRef.current = null;
        setExpanded(true);
      });
    });
    return () => {
      if (rafRef.current !== null) {
        window.cancelAnimationFrame(rafRef.current);
        rafRef.current = null;
      }
      if (rafInnerRef.current !== null) {
        window.cancelAnimationFrame(rafInnerRef.current);
        rafInnerRef.current = null;
      }
    };
  }, [rendered, isOpen]);

  useEffect(() => {
    return () => {
      cancelPending();
    };
  }, []);

  if (!rendered) return null;

  return (
    <div
      className={`absolute inset-x-0 bottom-0 z-30 h-[200px] overflow-hidden ${
        expanded ? "" : "pointer-events-none"
      }`}
    >
      <LogDrawerContent
        expanded={expanded}
        levelFilter={levelFilter}
        onChangeLevelFilter={setLevelFilter}
        search={search}
        onChangeSearch={setSearch}
        onClose={onClose}
      />
    </div>
  );
}
