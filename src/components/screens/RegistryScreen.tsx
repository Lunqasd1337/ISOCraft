import {
  memo,
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type Dispatch,
  type SetStateAction,
} from "react";
import { useTranslation } from "react-i18next";
import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import {
  AlertTriangle,
  ArrowDown,
  ArrowUp,
  FileCode2,
  Plus,
  Trash2,
  XCircle,
} from "lucide-react";
import { EmptyStateCard, ScreenHeader } from "./ScreenShell";
import { FluentReveal, useScreenActive } from "../FluentMotion";
import { AlertBanner } from "../ui/AlertBanner";
import { FluentButton } from "../ui/FluentButton";
import { useVariableVirtualList } from "../../hooks/useVariableVirtualList";
import { prefersReducedMotion } from "../../utils/motion";
import { localizeApiError, toBackendError } from "../../utils/backendErrors";
import { getBaseName } from "../../utils/destinationValidation";
import type {
  BackendErrorValue,
  RegFilePreview,
  RegOperationKind,
  RegPreviewOperation,
  RegQueueItem,
  RegistryQueueState,
} from "../../types/studio";

function opBadgeClass(kind: RegOperationKind): string {
  if (kind === "delete_key" || kind === "delete_value") {
    return "bg-status-danger-bg text-status-danger";
  }
  if (kind === "set_value") {
    return "bg-status-success-bg text-status-success";
  }
  return "bg-subtle text-text-secondary";
}

interface RegOperationRowProps {
  op: RegPreviewOperation;
  opLabelText: string;
  defaultValueText: string;
  rootKeyText: string;
  showTopBorder: boolean;
  measureRef: (el: HTMLElement | null) => void;
}

const RegOperationRow = memo(function RegOperationRow({
  op,
  opLabelText,
  defaultValueText,
  rootKeyText,
  showTopBorder,
  measureRef,
}: RegOperationRowProps) {
  const valLabel =
    op.valueName === null
      ? ""
      : op.valueName === ""
      ? defaultValueText
      : op.valueName;

  return (
    <div
      ref={measureRef}
      className={`grid grid-cols-12 gap-2 px-3 py-2 text-[11.5px] items-start hover:bg-subtle ${
        showTopBorder ? "border-t border-border-subtle" : ""
      }`}
    >
      <div className="col-span-2">
        <span
          className={`inline-block px-1.5 py-0.5 rounded text-[10.5px] font-medium ${opBadgeClass(
            op.kind
          )}`}
        >
          {opLabelText}
        </span>
      </div>
      <div className="col-span-3 font-mono text-text-secondary break-all">
        {op.hiveDisplay}
      </div>
      <div className="col-span-4 font-mono text-text-primary break-all">
        <div>{op.targetPath || rootKeyText}</div>
        {valLabel && <div className="text-text-secondary">{valLabel}</div>}
      </div>
      <div className="col-span-3 font-mono text-text-secondary break-all">
        {op.valueType && (
          <span className="text-[10.5px] opacity-80 block">
            {op.valueType}
          </span>
        )}
        {op.valuePreview && (
          <span className="text-text-primary">{op.valuePreview}</span>
        )}
      </div>
    </div>
  );
});

interface RegistryScreenProps {
  hasValidImage: boolean;
  isBuilding?: boolean;
  registryQueue: RegistryQueueState;
  onChangeRegistryQueue: Dispatch<SetStateAction<RegistryQueueState>>;
}

export function RegistryScreen({
  hasValidImage,
  isBuilding = false,
  registryQueue,
  onChangeRegistryQueue,
}: RegistryScreenProps) {
  const { t } = useTranslation();
  const screenActive = useScreenActive();
  const [selectedPath, setSelectedPath] = useState<string | null>(null);
  const [scanning, setScanning] = useState(false);
  const [scanErrors, setScanErrors] = useState<
    { path: string; error: BackendErrorValue }[]
  >([]);
  const rowRefs = useRef<Map<string, HTMLDivElement>>(new Map());
  const prevTopsRef = useRef<Map<string, number>>(new Map());
  const operationsScrollRef = useRef<HTMLDivElement>(null);
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const handleAddRegFiles = async () => {
    if (isBuilding || scanning) return;
    setScanErrors([]);
    let selected: string | string[] | null = null;
    try {
      selected = await open({
        multiple: true,
        filters: [{ name: t("dialogs.registryFiles"), extensions: ["reg"] }],
      });
    } catch (err) {
      if (mountedRef.current) {
        setScanErrors([{ path: "", error: toBackendError(err) }]);
      }
      return;
    }
    if (!mountedRef.current || !Array.isArray(selected) || selected.length === 0) {
      return;
    }

    setScanning(true);
    const added: RegQueueItem[] = [];
    const errors: { path: string; error: BackendErrorValue }[] = [];

    try {
      for (const p of selected) {
        try {
          const preview = await invoke<RegFilePreview>("preview_reg_file", {
            path: p,
          });
          added.push({
            path: p,
            enabled: true,
            missingFile: false,
            preview,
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
        onChangeRegistryQueue((prev) => {
          const existing = new Map(
            prev.regFiles.map((item) => [item.path.toLowerCase(), item])
          );
          for (const item of added) {
            existing.set(item.path.toLowerCase(), item);
          }
          return {
            regFiles: Array.from(existing.values()),
          };
        });
        setSelectedPath(added[added.length - 1].path);
      }
    } finally {
      if (mountedRef.current) {
        setScanning(false);
      }
    }
  };

  const orderKey = registryQueue.regFiles.map((r) => r.path).join("|");

  useLayoutEffect(() => {
    if (prevTopsRef.current.size === 0 || prefersReducedMotion()) {
      prevTopsRef.current.clear();
      return;
    }

    const prevTops = new Map(prevTopsRef.current);
    prevTopsRef.current.clear();

    const moved: HTMLDivElement[] = [];
    for (const item of registryQueue.regFiles) {
      const el = rowRefs.current.get(item.path);
      const prevTop = prevTops.get(item.path);
      if (!el || prevTop === undefined) continue;
      const deltaY = prevTop - el.getBoundingClientRect().top;
      if (Math.abs(deltaY) < 0.5) continue;
      el.style.transition = "none";
      el.style.transform = `translate3d(0, ${deltaY}px, 0)`;
      moved.push(el);
    }

    if (moved.length === 0) return;
    moved[0].getBoundingClientRect();

    const cleanups: Array<{
      el: HTMLDivElement;
      onEnd: (ev: TransitionEvent) => void;
    }> = [];
    for (const el of moved) {
      el.style.transition = "transform 200ms cubic-bezier(0.22, 1, 0.36, 1)";
      el.style.transform = "translate3d(0, 0, 0)";
      const onEnd = (ev: TransitionEvent) => {
        if (ev.propertyName !== "transform") return;
        el.style.transition = "";
        el.style.transform = "";
        el.removeEventListener("transitionend", onEnd);
      };
      el.addEventListener("transitionend", onEnd);
      cleanups.push({ el, onEnd });
    }

    return () => {
      for (const { el, onEnd } of cleanups) {
        el.removeEventListener("transitionend", onEnd);
        el.style.transition = "";
        el.style.transform = "";
      }
    };
  }, [orderKey]);

  const moveItem = (index: number, delta: -1 | 1) => {
    if (isBuilding) return;
    const nextIdx = index + delta;
    if (nextIdx < 0 || nextIdx >= registryQueue.regFiles.length) return;
    prevTopsRef.current.clear();
    for (const item of registryQueue.regFiles) {
      const el = rowRefs.current.get(item.path);
      if (el) {
        prevTopsRef.current.set(item.path, el.getBoundingClientRect().top);
      }
    }
    onChangeRegistryQueue((prev) => {
      const targetIdx = index + delta;
      if (index < 0 || index >= prev.regFiles.length) return prev;
      if (targetIdx < 0 || targetIdx >= prev.regFiles.length) return prev;
      const copy = [...prev.regFiles];
      const [item] = copy.splice(index, 1);
      copy.splice(targetIdx, 0, item);
      return { regFiles: copy };
    });
  };

  const toggleEnabled = (path: string) => {
    if (isBuilding) return;
    onChangeRegistryQueue((prev) => ({
      regFiles: prev.regFiles.map((r) =>
        r.path === path ? { ...r, enabled: !r.enabled } : r
      ),
    }));
  };

  const removeItem = (path: string) => {
    if (isBuilding) return;
    onChangeRegistryQueue((prev) => ({
      regFiles: prev.regFiles.filter((r) => r.path !== path),
    }));
    if (selectedPath === path) {
      const remaining = registryQueue.regFiles.filter((r) => r.path !== path);
      setSelectedPath(remaining[0]?.path ?? null);
    }
  };

  const activeItem =
    registryQueue.regFiles.find((r) => r.path === selectedPath) ??
    registryQueue.regFiles[0] ??
    null;

  const operations = activeItem?.preview.operations ?? [];

  useEffect(() => {
    if (operationsScrollRef.current) {
      operationsScrollRef.current.scrollTop = 0;
    }
  }, [activeItem?.path]);

  const {
    listRef: opsListRef,
    startIndex: opsStartIndex,
    endIndex: opsEndIndex,
    topSpacerHeight: opsTopSpacer,
    bottomSpacerHeight: opsBottomSpacer,
    measureElement: measureOpElement,
  } = useVariableVirtualList({
    count: operations.length,
    estimateSize: 44,
    overscan: 10,
    threshold: 40,
    scrollContainerRef: operationsScrollRef,
    enabled: screenActive && operations.length > 0,
    getItemKey: (idx) => {
      const op = operations[idx];
      return `${activeItem?.path ?? ""}:${op?.line ?? idx}:${idx}`;
    },
  });

  const opLabel = useCallback(
    (kind: RegOperationKind) => {
      switch (kind) {
        case "create_key":
          return t("screens.registry.opCreateKey");
        case "delete_key":
          return t("screens.registry.opDeleteKey");
        case "set_value":
          return t("screens.registry.opSetValue");
        case "delete_value":
          return t("screens.registry.opDeleteValue");
      }
    },
    [t]
  );

  const visibleOperations = operations.slice(opsStartIndex, opsEndIndex);
  const defaultValueText = t("screens.registry.defaultValueName");
  const rootKeyText = t("screens.registry.rootKey");

  return (
    <div className="space-y-4">
      <ScreenHeader
        title={t("screens.registry.title")}
        subtitle={t("screens.registry.subtitle")}
        actions={
          <FluentButton
            variant="primary"
            size="md"
            icon={Plus}
            loading={scanning}
            disabled={!hasValidImage || isBuilding || scanning}
            onClick={() => void handleAddRegFiles()}
          >
            {t("screens.registry.addBtn")}
          </FluentButton>
        }
      />

      {!hasValidImage ? (
        <EmptyStateCard
          icon={FileCode2}
          title={t("screens.registry.emptyTitle")}
          description={t("screens.registry.emptyNeedImage")}
        />
      ) : (
        <>
          {scanErrors.length > 0 && (
            <AlertBanner
              variant="danger"
              onDismiss={() => setScanErrors([])}
            >
              {scanErrors.length === 1 ? (
                t("screens.registry.scanError", {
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

          {registryQueue.regFiles.length === 0 ? (
            <EmptyStateCard
              icon={FileCode2}
              title={t("screens.registry.emptyTitle")}
              description={t("screens.registry.emptyDesc")}
              action={
                <FluentButton
                  variant="primary"
                  size="md"
                  icon={Plus}
                  loading={scanning}
                  disabled={isBuilding || scanning}
                  onClick={() => void handleAddRegFiles()}
                >
                  {t("screens.registry.addBtn")}
                </FluentButton>
              }
            />
          ) : (
            <>
              {/* Queue list */}
              <div className="bg-surface border border-border-subtle rounded-lg divide-y divide-border-subtle overflow-hidden">
                {registryQueue.regFiles.map((item, idx) => {
                  const baseName = getBaseName(item.path) || item.path;
                  const isSelected = activeItem?.path === item.path;

                  return (
                    <FluentReveal
                      key={item.path}
                      ref={(el) => {
                        if (el) rowRefs.current.set(item.path, el);
                        else rowRefs.current.delete(item.path);
                      }}
                      onClick={() => setSelectedPath(item.path)}
                      className={`px-4 py-3 flex items-center justify-between gap-3 cursor-pointer transition-colors ${
                        isSelected ? "bg-subtle" : "hover:bg-subtle"
                      } ${!item.enabled ? "opacity-60" : ""}`}
                    >
                      <div className="flex items-start gap-3 min-w-0">
                        <input
                          type="checkbox"
                          disabled={isBuilding}
                          checked={item.enabled}
                          title={t("screens.registry.enableToggle")}
                          onClick={(e) => e.stopPropagation()}
                          onChange={() => toggleEnabled(item.path)}
                          className="mt-1 accent-accent shrink-0"
                        />
                        <div className="min-w-0 space-y-1">
                          <div className="flex flex-wrap items-center gap-2">
                            <span className="text-[13.5px] font-semibold text-text-primary truncate">
                              {baseName}
                            </span>
                            <span className="px-1.5 py-0.5 rounded text-[11px] font-mono bg-subtle text-text-secondary shrink-0">
                              {t("screens.registry.statsBadge", {
                                set: item.preview.totalSet,
                                del: item.preview.totalDelete,
                              })}
                            </span>
                            {!item.preview.valid && (
                              <span className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded text-[11px] font-medium bg-status-danger-bg text-status-danger shrink-0">
                                <XCircle className="w-3 h-3" strokeWidth={1.75} />
                                {t("screens.registry.syntaxErrorBadge")}
                              </span>
                            )}
                            {item.preview.warnings.length > 0 && (
                              <span className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded text-[11px] font-medium bg-status-warning-bg text-status-warning shrink-0">
                                <AlertTriangle
                                  className="w-3 h-3"
                                  strokeWidth={1.75}
                                />
                                {t("screens.registry.warningsBadge", {
                                  count: item.preview.warnings.length,
                                })}
                              </span>
                            )}
                          </div>
                          <div className="text-[11.5px] font-mono text-text-secondary truncate">
                            {item.path}
                          </div>
                          {item.preview.affectedHives.length > 0 && (
                            <div className="flex flex-wrap items-center gap-1.5 pt-0.5">
                              {item.preview.affectedHives.map((h) => (
                                <span
                                  key={h}
                                  className="px-1.5 py-0.5 rounded text-[11px] font-mono bg-canvas border border-border-subtle text-text-secondary"
                                >
                                  {h}
                                </span>
                              ))}
                            </div>
                          )}
                        </div>
                      </div>

                      <div
                        className="flex items-center gap-1 shrink-0"
                        onClick={(e) => e.stopPropagation()}
                      >
                        <button
                          type="button"
                          disabled={isBuilding || idx === 0}
                          onClick={() => moveItem(idx, -1)}
                          title={t("screens.registry.moveUp")}
                          className="p-1.5 rounded hover:bg-canvas text-text-secondary hover:text-text-primary transition-all duration-150 active:scale-[0.94] disabled:opacity-35 disabled:cursor-not-allowed disabled:active:scale-100"
                        >
                          <ArrowUp className="w-3.5 h-3.5" strokeWidth={1.7} />
                        </button>
                        <button
                          type="button"
                          disabled={
                            isBuilding ||
                            idx === registryQueue.regFiles.length - 1
                          }
                          onClick={() => moveItem(idx, 1)}
                          title={t("screens.registry.moveDown")}
                          className="p-1.5 rounded hover:bg-canvas text-text-secondary hover:text-text-primary transition-all duration-150 active:scale-[0.94] disabled:opacity-35 disabled:cursor-not-allowed disabled:active:scale-100"
                        >
                          <ArrowDown className="w-3.5 h-3.5" strokeWidth={1.7} />
                        </button>
                        <button
                          type="button"
                          disabled={isBuilding}
                          onClick={() => removeItem(item.path)}
                          title={t("screens.registry.remove")}
                          className="p-1.5 rounded hover:bg-status-danger-bg text-text-secondary hover:text-status-danger transition-all duration-150 active:scale-[0.94] disabled:opacity-35 disabled:cursor-not-allowed disabled:active:scale-100"
                        >
                          <Trash2 className="w-3.5 h-3.5" strokeWidth={1.6} />
                        </button>
                      </div>
                    </FluentReveal>
                  );
                })}
              </div>

              {/* Dry-run Preview panel */}
              {activeItem && (
                <FluentReveal
                  key={activeItem.path}
                  className="bg-surface border border-border-subtle rounded-lg overflow-hidden"
                >
                  <div className="px-4 py-3 border-b border-border-subtle flex flex-wrap items-center justify-between gap-2 bg-sidebar">
                    <div className="text-[13.5px] font-semibold text-text-primary">
                      {t("screens.registry.previewTitle")} —{" "}
                      <span className="font-mono text-[12.5px] font-normal text-text-secondary">
                        {getBaseName(activeItem.path)}
                      </span>
                    </div>
                    <span className="text-[12px] font-mono text-text-secondary">
                      {t("screens.registry.statsBadge", {
                        set: activeItem.preview.totalSet,
                        del: activeItem.preview.totalDelete,
                      })}
                    </span>
                  </div>

                  <div className="p-4 space-y-3">
                    {(activeItem.missingFile ||
                      activeItem.preview.errors.length > 0) && (
                      <div className="rounded-md bg-status-danger-bg text-status-danger p-3 space-y-1 text-[12px]">
                        <div className="font-semibold flex items-center gap-1.5">
                          <XCircle
                            className="w-4 h-4 shrink-0"
                            strokeWidth={1.75}
                          />
                          {t("screens.registry.errorsTitle")}
                        </div>
                        <ul className="list-disc pl-5 space-y-0.5 font-mono">
                          {activeItem.missingFile && (
                            <li>{t("screens.registry.fileNotFound")}</li>
                          )}
                          {activeItem.preview.errors.map((err, i) => (
                            <li key={i}>{localizeApiError(err, t)}</li>
                          ))}
                        </ul>
                      </div>
                    )}

                    {activeItem.preview.warnings.length > 0 && (
                      <div className="rounded-md bg-status-warning-bg text-status-warning p-3 space-y-1 text-[12px]">
                        <div className="font-semibold flex items-center gap-1.5">
                          <AlertTriangle
                            className="w-4 h-4 shrink-0"
                            strokeWidth={1.75}
                          />
                          {t("screens.registry.warningsTitle")}
                        </div>
                        <ul className="list-disc pl-5 space-y-0.5 font-mono">
                          {activeItem.preview.warnings.map((w, i) => (
                            <li key={i}>{localizeApiError(w, t)}</li>
                          ))}
                        </ul>
                      </div>
                    )}

                    {operations.length === 0 ? (
                      <div className="text-[12.5px] text-text-secondary py-4 text-center">
                        {t("screens.registry.previewEmptyOps")}
                      </div>
                    ) : (
                      <div
                        ref={operationsScrollRef}
                        className="max-h-[320px] overflow-y-auto border border-border-subtle rounded-md"
                      >
                        <div className="grid grid-cols-12 gap-2 px-3 py-1.5 bg-sidebar text-[11px] font-semibold text-text-secondary sticky top-0 z-10 border-b border-border-subtle">
                          <div className="col-span-2">
                            {t("screens.registry.colOp")}
                          </div>
                          <div className="col-span-3">
                            {t("screens.registry.colHive")}
                          </div>
                          <div className="col-span-4">
                            {t("screens.registry.colPath")}
                          </div>
                          <div className="col-span-3">
                            {t("screens.registry.colValue")}
                          </div>
                        </div>
                        <div ref={opsListRef}>
                          {opsTopSpacer > 0 && (
                            <div
                              style={{ height: opsTopSpacer }}
                              aria-hidden="true"
                            />
                          )}
                          {visibleOperations.map((op, i) => {
                            const actualIndex = opsStartIndex + i;
                            const rowKey = `${activeItem.path}:${op.line}:${actualIndex}`;
                            return (
                              <RegOperationRow
                                key={rowKey}
                                op={op}
                                opLabelText={opLabel(op.kind)}
                                defaultValueText={defaultValueText}
                                rootKeyText={rootKeyText}
                                showTopBorder={actualIndex > 0}
                                measureRef={measureOpElement(
                                  actualIndex,
                                  rowKey
                                )}
                              />
                            );
                          })}
                          {opsBottomSpacer > 0 && (
                            <div
                              style={{ height: opsBottomSpacer }}
                              aria-hidden="true"
                            />
                          )}
                        </div>
                      </div>
                    )}
                  </div>
                </FluentReveal>
              )}
            </>
          )}
        </>
      )}
    </div>
  );
}
