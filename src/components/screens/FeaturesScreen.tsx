import {
  memo,
  useCallback,
  useDeferredValue,
  useId,
  useMemo,
  useState,
  type Dispatch,
  type SetStateAction,
} from "react";
import { useTranslation } from "react-i18next";
import { open } from "@tauri-apps/plugin-dialog";
import {
  FolderOpen,
  Info,
  RefreshCw,
  RotateCcw,
  SlidersHorizontal,
} from "lucide-react";
import { EmptyStateCard, ScreenHeader } from "./ScreenShell";
import { FluentReveal, FluentSegmentedControl } from "../FluentMotion";
import { FluentSwitch } from "../FluentSwitch";
import { AlertBanner } from "../ui/AlertBanner";
import { FluentButton } from "../ui/FluentButton";
import { LoadingStateCard } from "../ui/LoadingStateCard";
import { SearchInput } from "../ui/SearchInput";
import { useVariableVirtualList } from "../../hooks/useVariableVirtualList";
import { localizeApiError } from "../../utils/backendErrors";
import { UNSAFE_KEYS, createSafeRecord } from "../../utils/buildPlan";
import type {
  BackendErrorValue,
  FeaturesQueueState,
  ImageCatalog,
  ImageInspectionResult,
} from "../../types/studio";

type FeatureTab = "optional" | "capabilities";
type FeatureFilter = "all" | "enabled" | "disabled" | "changed";

interface FeaturesScreenProps {
  inspection: ImageInspectionResult | null;
  catalog: ImageCatalog | null;
  catalogLoading: boolean;
  catalogError?: BackendErrorValue | null;
  onReloadCatalog?: () => void;
  featuresQueue: FeaturesQueueState;
  onChangeFeaturesQueue: Dispatch<SetStateAction<FeaturesQueueState>>;
  isBuilding?: boolean;
}

function isInitiallyEnabledFeature(state: string): boolean {
  const s = state.toLowerCase();
  return s === "enabled" || s === "enablepending";
}

function isInitiallyInstalledCap(state: string): boolean {
  const s = state.toLowerCase();
  return s === "installed" || s === "installpending" || s === "staged";
}

const DISM_STATE_KEYS = {
  enabled: "screens.features.stateEnabled",
  disabled: "screens.features.stateDisabled",
  enablepending: "screens.features.stateEnablePending",
  disablepending: "screens.features.stateDisablePending",
  disabledwithpayloadremoved: "screens.features.stateDisabledPayloadRemoved",
  installed: "screens.features.stateInstalled",
  notpresent: "screens.features.stateNotPresent",
  staged: "screens.features.stateStaged",
  installpending: "screens.features.stateInstallPending",
  uninstallpending: "screens.features.stateUninstallPending",
} as const;

interface FeatureRowItem {
  name: string;
  state: string;
  baseOn: boolean;
  effectiveOn: boolean;
  changed: boolean;
}

interface FeatureListRowProps {
  item: FeatureRowItem;
  tab: FeatureTab;
  stateLabel: string;
  isBuilding: boolean;
  showTopBorder: boolean;
  measureRef: (el: HTMLElement | null) => void;
  onToggle: (tab: FeatureTab, name: string, baseOn: boolean) => void;
  onRevert: (tab: FeatureTab, name: string) => void;
}

const FeatureListRow = memo(function FeatureListRow({
  item,
  tab,
  stateLabel,
  isBuilding,
  showTopBorder,
  measureRef,
  onToggle,
  onRevert,
}: FeatureListRowProps) {
  const { t } = useTranslation();

  return (
    <div
      ref={measureRef}
      className={`px-4 py-2.5 flex items-center justify-between gap-4 transition-colors ${
        showTopBorder ? "border-t border-border-subtle " : ""
      }${item.changed ? "bg-subtle" : "hover:bg-subtle"}`}
    >
      <div className="min-w-0">
        <div className="text-[13px] font-mono font-medium text-text-primary truncate">
          {item.name}
        </div>
        <div className="flex items-center gap-2 mt-0.5 text-[11.5px]">
          <span
            className={
              item.baseOn ? "text-status-success" : "text-text-secondary"
            }
          >
            {stateLabel}
          </span>
          {item.changed && (
            <span
              className={`animate-fluent-icon-pop px-1.5 py-0.5 rounded font-medium ${
                item.effectiveOn
                  ? "bg-status-success-bg text-status-success"
                  : "bg-status-warning-bg text-status-warning"
              }`}
            >
              {item.effectiveOn
                ? t("screens.features.pendingEnable")
                : t("screens.features.pendingDisable")}
            </span>
          )}
        </div>
      </div>

      <div className="flex items-center gap-2 shrink-0">
        <FluentSwitch
          checked={item.effectiveOn}
          disabled={isBuilding}
          label={item.name}
          onToggle={() => onToggle(tab, item.name, item.baseOn)}
        />
        {item.changed && (
          <button
            type="button"
            disabled={isBuilding}
            onClick={() => onRevert(tab, item.name)}
            title={t("screens.features.revertOneBtn")}
            aria-label={t("screens.features.revertOneBtn")}
            className="p-1.5 rounded-md text-text-secondary hover:text-text-primary hover:bg-surface border border-transparent hover:border-border-subtle transition-fluent motion-safe:active:scale-[0.95] disabled:opacity-40 disabled:cursor-not-allowed disabled:active:scale-100"
          >
            <RotateCcw className="w-3.5 h-3.5" strokeWidth={1.7} />
          </button>
        )}
      </div>
    </div>
  );
});

export function FeaturesScreen({
  inspection,
  catalog,
  catalogLoading,
  catalogError = null,
  onReloadCatalog,
  featuresQueue,
  onChangeFeaturesQueue,
  isBuilding = false,
}: FeaturesScreenProps) {
  const { t } = useTranslation();
  const [tab, setTab] = useState<FeatureTab>("optional");
  const [search, setSearch] = useState("");
  const deferredSearch = useDeferredValue(search);
  const [filter, setFilter] = useState<FeatureFilter>("all");
  const sxsInputId = useId();

  const translateDismState = useCallback(
    (state: string): string => {
      const norm = state.toLowerCase().replace(/[^a-z]/g, "");
      if (norm in DISM_STATE_KEYS) {
        return t(DISM_STATE_KEYS[norm as keyof typeof DISM_STATE_KEYS]);
      }
      return state;
    },
    [t]
  );

  const enableFeatSet = useMemo(
    () => new Set(featuresQueue.enableFeatures),
    [featuresQueue.enableFeatures]
  );
  const disableFeatSet = useMemo(
    () => new Set(featuresQueue.disableFeatures),
    [featuresQueue.disableFeatures]
  );
  const addCapSet = useMemo(
    () => new Set(featuresQueue.addCapabilities),
    [featuresQueue.addCapabilities]
  );
  const removeCapSet = useMemo(
    () => new Set(featuresQueue.removeCapabilities),
    [featuresQueue.removeCapabilities]
  );

  const handleToggleItem = useCallback(
    (itemTab: FeatureTab, name: string, baseOn: boolean) => {
      if (isBuilding) return;
      if (itemTab === "optional") {
        onChangeFeaturesQueue((prev) => {
          const nextEnable = new Set(prev.enableFeatures);
          const nextDisable = new Set(prev.disableFeatures);
          if (baseOn) {
            if (nextDisable.has(name)) nextDisable.delete(name);
            else nextDisable.add(name);
            nextEnable.delete(name);
          } else {
            if (nextEnable.has(name)) nextEnable.delete(name);
            else nextEnable.add(name);
            nextDisable.delete(name);
          }
          return {
            ...prev,
            enableFeatures: Array.from(nextEnable),
            disableFeatures: Array.from(nextDisable),
          };
        });
      } else {
        onChangeFeaturesQueue((prev) => {
          const nextAdd = new Set(prev.addCapabilities);
          const nextRemove = new Set(prev.removeCapabilities);
          if (baseOn) {
            if (nextRemove.has(name)) nextRemove.delete(name);
            else nextRemove.add(name);
            nextAdd.delete(name);
          } else {
            if (nextAdd.has(name)) nextAdd.delete(name);
            else nextAdd.add(name);
            nextRemove.delete(name);
          }
          return {
            ...prev,
            addCapabilities: Array.from(nextAdd),
            removeCapabilities: Array.from(nextRemove),
          };
        });
      }
    },
    [isBuilding, onChangeFeaturesQueue]
  );

  const handleRevertItem = useCallback(
    (itemTab: FeatureTab, name: string) => {
      if (isBuilding) return;
      if (itemTab === "optional") {
        onChangeFeaturesQueue((prev) => {
          const nextOverrides = Object.create(null) as NonNullable<
            FeaturesQueueState["featureOverrides"]
          >;
          if (prev.featureOverrides) {
            for (const [k, v] of Object.entries(prev.featureOverrides)) {
              if (k !== name && !UNSAFE_KEYS.has(k)) {
                nextOverrides[k] = v;
              }
            }
          }
          return {
            ...prev,
            enableFeatures: prev.enableFeatures.filter((n) => n !== name),
            disableFeatures: prev.disableFeatures.filter((n) => n !== name),
            featureOverrides: nextOverrides,
          };
        });
      } else {
        onChangeFeaturesQueue((prev) => {
          const nextOverrides = Object.create(null) as NonNullable<
            FeaturesQueueState["capabilityOverrides"]
          >;
          if (prev.capabilityOverrides) {
            for (const [k, v] of Object.entries(prev.capabilityOverrides)) {
              if (k !== name && !UNSAFE_KEYS.has(k)) {
                nextOverrides[k] = v;
              }
            }
          }
          return {
            ...prev,
            addCapabilities: prev.addCapabilities.filter((n) => n !== name),
            removeCapabilities: prev.removeCapabilities.filter((n) => n !== name),
            capabilityOverrides: nextOverrides,
          };
        });
      }
    },
    [isBuilding, onChangeFeaturesQueue]
  );

  const updateSxsPath = (nextPath: string | null) => {
    if (isBuilding) return;
    onChangeFeaturesQueue((prev) => ({
      ...prev,
      customSxsPath: nextPath,
      featureOverrides: createSafeRecord(prev.featureOverrides, (v) => ({
        ...v,
        customSxsPath: nextPath,
      })),
      capabilityOverrides: createSafeRecord(prev.capabilityOverrides, (v) => ({
        ...v,
        customSxsPath: nextPath,
      })),
    }));
  };

  const handleBrowseSxs = async () => {
    if (isBuilding) return;
    try {
      const selected = await open({
        directory: true,
        multiple: false,
      });
      if (typeof selected === "string" && selected.trim()) {
        updateSxsPath(selected);
      }
    } catch {
      // ignore dialog errors
    }
  };

  // Filter only the currently active tab
  const filteredItems = useMemo<FeatureRowItem[]>(() => {
    if (!catalog) return [];
    const q = deferredSearch.trim().toLowerCase();
    const rawList =
      tab === "optional" ? catalog.features : catalog.capabilities;
    const onSet = tab === "optional" ? enableFeatSet : addCapSet;
    const offSet = tab === "optional" ? disableFeatSet : removeCapSet;
    const isInit =
      tab === "optional" ? isInitiallyEnabledFeature : isInitiallyInstalledCap;

    const out: FeatureRowItem[] = [];
    for (const item of rawList) {
      const baseOn = isInit(item.state);
      const pendingOn = onSet.has(item.name);
      const pendingOff = offSet.has(item.name);
      const effectiveOn = baseOn ? !pendingOff : pendingOn;
      const changed = pendingOn || pendingOff;

      if (filter === "enabled" && !effectiveOn) continue;
      if (filter === "disabled" && effectiveOn) continue;
      if (filter === "changed" && !changed) continue;
      if (q && !item.name.toLowerCase().includes(q)) continue;

      out.push({
        name: item.name,
        state: item.state,
        baseOn,
        effectiveOn,
        changed,
      });
    }
    return out;
  }, [
    addCapSet,
    catalog,
    deferredSearch,
    disableFeatSet,
    enableFeatSet,
    filter,
    removeCapSet,
    tab,
  ]);

  const {
    listRef,
    startIndex,
    endIndex,
    topSpacerHeight,
    bottomSpacerHeight,
    measureElement,
  } = useVariableVirtualList({
    count: filteredItems.length,
    estimateSize: 56,
    overscan: 8,
    threshold: 40,
    getItemKey: (idx) => `${tab}:${filteredItems[idx]?.name ?? idx}`,
  });

  const showSourceCard =
    featuresQueue.enableFeatures.length > 0 ||
    featuresQueue.addCapabilities.length > 0;

  const hasQueuedChanges =
    featuresQueue.enableFeatures.length > 0 ||
    featuresQueue.disableFeatures.length > 0 ||
    featuresQueue.addCapabilities.length > 0 ||
    featuresQueue.removeCapabilities.length > 0;

  const handleResetChanges = () => {
    if (isBuilding) return;
    onChangeFeaturesQueue((prev) => ({
      ...prev,
      enableFeatures: [],
      disableFeatures: [],
      addCapabilities: [],
      removeCapabilities: [],
      featureOverrides: Object.create(null) as Record<string, never>,
      capabilityOverrides: Object.create(null) as Record<string, never>,
    }));
  };

  const visibleItems = filteredItems.slice(startIndex, endIndex);

  return (
    <div className="space-y-4">
      <ScreenHeader
        title={t("screens.features.title")}
        subtitle={t("screens.features.subtitle")}
        actions={
          catalog && hasQueuedChanges ? (
            <FluentButton
              variant="secondary"
              size="md"
              icon={RotateCcw}
              disabled={isBuilding}
              onClick={handleResetChanges}
              className="text-text-secondary hover:text-text-primary"
            >
              {t("screens.features.resetQueueBtn")}
            </FluentButton>
          ) : undefined
        }
      />

      {catalogLoading && (
        <LoadingStateCard message={t("screens.features.loading")} />
      )}

      {!catalogLoading && catalogError && (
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
      )}

      {!catalogLoading && !catalogError && !catalog && (
        <EmptyStateCard
          icon={SlidersHorizontal}
          title={t("screens.features.emptyTitle")}
          description={t("screens.features.emptyDesc")}
        />
      )}

      {!catalogLoading && catalog && (
        <>
          {/* Tab + Search + Filter */}
          <div className="flex flex-wrap items-center justify-between gap-3">
            <FluentSegmentedControl
              value={tab}
              onChange={setTab}
              ariaLabel={t("screens.features.tabAriaLabel")}
              variant="accent"
              size="md"
              options={[
                {
                  value: "optional",
                  label: `${t("screens.features.tabOptional")} (${catalog.features.length})`,
                },
                {
                  value: "capabilities",
                  label: `${t("screens.features.tabCapabilities")} (${catalog.capabilities.length})`,
                },
              ]}
            />

            <div className="flex flex-wrap items-center gap-2 flex-1 justify-end min-w-[min(100%,460px)]">
              <SearchInput
                value={search}
                onChange={setSearch}
                placeholder={t("screens.features.searchPlaceholder")}
                size="sm"
                surface="surface"
                className="flex-1 min-w-[200px]"
              />

              <FluentSegmentedControl
                value={filter}
                onChange={setFilter}
                ariaLabel={t("screens.features.filterAriaLabel")}
                variant="accent"
                size="sm"
                options={[
                  { value: "all", label: t("screens.features.filterAll") },
                  { value: "enabled", label: t("screens.features.filterEnabled") },
                  { value: "disabled", label: t("screens.features.filterDisabled") },
                  { value: "changed", label: t("screens.features.filterChanged") },
                ]}
              />
            </div>
          </div>

          {/* Contextual sxs / EnableAll / LimitAccess card */}
          {showSourceCard && (
            <FluentReveal className="bg-surface border border-border-subtle rounded-lg p-4 space-y-3">
              <div className="text-[13px] font-semibold text-text-primary">
                {t("screens.features.sxsCardTitle")}
              </div>
              {inspection?.hasSxs && !featuresQueue.customSxsPath && (
                <div className="flex items-center gap-2 px-3 py-2 rounded-md bg-subtle text-[12px] text-text-secondary">
                  <Info className="w-4 h-4 text-accent shrink-0" strokeWidth={1.6} />
                  <span>{t("screens.features.sxsAutoDetected")}</span>
                </div>
              )}
              <div className="space-y-1">
                <label
                  htmlFor={sxsInputId}
                  className="block text-[12px] text-text-secondary"
                >
                  {t("screens.features.sxsManualLabel")}
                </label>
                <div className="flex items-center gap-2">
                  <input
                    id={sxsInputId}
                    type="text"
                    disabled={isBuilding}
                    value={featuresQueue.customSxsPath ?? ""}
                    placeholder={t("screens.features.sxsPlaceholder")}
                    onChange={(e) =>
                      updateSxsPath(
                        e.target.value.trim() ? e.target.value : null
                      )
                    }
                    className="flex-1 px-3 py-1.5 rounded-md bg-canvas border border-border-subtle text-[12px] font-mono text-text-primary transition-colors duration-150 focus:outline-none focus:border-accent focus-visible:ring-2 focus-visible:ring-accent/30 disabled:opacity-50"
                  />
                  <FluentButton
                    variant="secondary"
                    size="sm"
                    icon={FolderOpen}
                    disabled={isBuilding}
                    onClick={() => void handleBrowseSxs()}
                  >
                    {t("screens.features.browse")}
                  </FluentButton>
                  {featuresQueue.customSxsPath && (
                    <FluentButton
                      variant="ghost"
                      size="sm"
                      disabled={isBuilding}
                      onClick={() => updateSxsPath(null)}
                    >
                      {t("screens.features.clear")}
                    </FluentButton>
                  )}
                </div>
              </div>

              <div className="flex flex-wrap items-center gap-5 pt-1 text-[12.5px]">
                <label className="flex items-center gap-2 cursor-pointer">
                  <input
                    type="checkbox"
                    disabled={isBuilding}
                    checked={featuresQueue.enableAll}
                    onChange={(e) => {
                      if (isBuilding) return;
                      const val = e.target.checked;
                      onChangeFeaturesQueue((prev) => ({
                        ...prev,
                        enableAll: val,
                        featureOverrides: createSafeRecord(
                          prev.featureOverrides,
                          (v) => ({ ...v, enableAll: val })
                        ),
                      }));
                    }}
                    className="accent-accent disabled:opacity-50"
                  />
                  <span>{t("screens.features.enableAllLabel")}</span>
                </label>
                <label className="flex items-center gap-2 cursor-pointer">
                  <input
                    type="checkbox"
                    disabled={isBuilding}
                    checked={featuresQueue.limitAccess}
                    onChange={(e) => {
                      if (isBuilding) return;
                      const val = e.target.checked;
                      onChangeFeaturesQueue((prev) => ({
                        ...prev,
                        limitAccess: val,
                        featureOverrides: createSafeRecord(
                          prev.featureOverrides,
                          (v) => ({ ...v, limitAccess: val })
                        ),
                        capabilityOverrides: createSafeRecord(
                          prev.capabilityOverrides,
                          (v) => ({ ...v, limitAccess: val })
                        ),
                      }));
                    }}
                    className="accent-accent disabled:opacity-50"
                  />
                  <span>{t("screens.features.limitAccessLabel")}</span>
                </label>
              </div>
            </FluentReveal>
          )}

          {/* List */}
          {filteredItems.length === 0 ? (
            <div className="bg-surface border border-border-subtle rounded-lg px-6 py-8 text-center text-[13px] text-text-secondary">
              {t("screens.features.noMatches")}
            </div>
          ) : (
            <div
              ref={listRef}
              className="bg-surface border border-border-subtle rounded-lg overflow-hidden"
            >
              {topSpacerHeight > 0 && (
                <div style={{ height: topSpacerHeight }} aria-hidden="true" />
              )}
              {visibleItems.map((item, idx) => {
                const actualIndex = startIndex + idx;
                const rowKey = `${tab}:${item.name}`;
                return (
                  <FeatureListRow
                    key={rowKey}
                    item={item}
                    tab={tab}
                    stateLabel={translateDismState(item.state)}
                    isBuilding={isBuilding}
                    showTopBorder={actualIndex > 0}
                    measureRef={measureElement(actualIndex, rowKey)}
                    onToggle={handleToggleItem}
                    onRevert={handleRevertItem}
                  />
                );
              })}
              {bottomSpacerHeight > 0 && (
                <div style={{ height: bottomSpacerHeight }} aria-hidden="true" />
              )}
            </div>
          )}
        </>
      )}
    </div>
  );
}
