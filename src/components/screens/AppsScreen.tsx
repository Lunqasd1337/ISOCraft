import {
  memo,
  useCallback,
  useDeferredValue,
  useMemo,
  useRef,
  useState,
} from "react";
import { useTranslation } from "react-i18next";
import { FluentReveal, FluentSegmentedControl } from "../FluentMotion";
import {
  LayoutGrid,
  PackagePlus,
  Plus,
  RefreshCw,
  RotateCcw,
  ShieldAlert,
  Trash2,
} from "lucide-react";
import { EmptyStateCard, ScreenHeader } from "./ScreenShell";
import { AddAppxModal } from "./AddAppxModal";
import { AlertBanner } from "../ui/AlertBanner";
import { ConfirmDialog } from "../ui/ConfirmDialog";
import { FluentButton } from "../ui/FluentButton";
import { LoadingStateCard } from "../ui/LoadingStateCard";
import { SearchInput } from "../ui/SearchInput";
import { useVariableVirtualList } from "../../hooks/useVariableVirtualList";
import { localizeApiError } from "../../utils/backendErrors";
import { getBaseName } from "../../utils/destinationValidation";
import type {
  AddAppxRequest,
  AppsQueueState,
  BackendErrorValue,
  ImageCatalog,
  ProvisionedAppxInfo,
} from "../../types/studio";

type AppsFilter = "all" | "remove" | "added" | "protected";

const PROTECT_REASON_KEYS = {
  store: "screens.apps.protectReasons.store",
  store_purchase: "screens.apps.protectReasons.store_purchase",
  app_installer: "screens.apps.protectReasons.app_installer",
  windows_security: "screens.apps.protectReasons.windows_security",
  webview: "screens.apps.protectReasons.webview",
  ui_xaml: "screens.apps.protectReasons.ui_xaml",
  vclibs: "screens.apps.protectReasons.vclibs",
  net_native: "screens.apps.protectReasons.net_native",
  windows_app_runtime: "screens.apps.protectReasons.windows_app_runtime",
} as const;

interface ProvisionedAppRowProps {
  pkg: ProvisionedAppxInfo;
  markedForRemoval: boolean;
  isBuilding: boolean;
  showTopBorder: boolean;
  measureRef: (el: HTMLElement | null) => void;
  onToggleClick: (pkg: ProvisionedAppxInfo) => void;
}

const ProvisionedAppRow = memo(function ProvisionedAppRow({
  pkg,
  markedForRemoval,
  isBuilding,
  showTopBorder,
  measureRef,
  onToggleClick,
}: ProvisionedAppRowProps) {
  const { t } = useTranslation();

  return (
    <div
      ref={measureRef}
      className={`px-4 py-2.5 flex items-center justify-between gap-4 transition-colors ${
        showTopBorder ? "border-t border-border-subtle " : ""
      }${markedForRemoval ? "bg-status-danger-bg" : "hover:bg-subtle"}`}
    >
      <div className="min-w-0">
        <div className="flex items-center gap-2">
          <span
            className={`text-[13.5px] font-semibold truncate ${
              markedForRemoval
                ? "line-through text-text-secondary"
                : "text-text-primary"
            }`}
          >
            {pkg.displayName}
          </span>
          {pkg.isProtected && (
            <span className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded text-[11px] font-medium bg-status-warning-bg text-status-warning shrink-0">
              <ShieldAlert className="w-3 h-3" strokeWidth={1.75} />
              {t("screens.apps.protectedBadge")}
            </span>
          )}
        </div>
        <div className="text-[11.5px] font-mono text-text-secondary truncate mt-0.5">
          {pkg.packageName} • v{pkg.version}
        </div>
      </div>

      <button
        type="button"
        disabled={isBuilding}
        onClick={() => onToggleClick(pkg)}
        className={`px-3 py-1.5 rounded-md text-[12px] font-semibold border transition-fluent motion-safe:active:scale-[0.98] disabled:opacity-50 disabled:cursor-not-allowed disabled:active:scale-100 shrink-0 ${
          markedForRemoval
            ? "bg-surface border-border-subtle text-text-primary hover:bg-subtle"
            : "bg-surface border-border-subtle text-status-danger hover:bg-status-danger-bg"
        }`}
      >
        {markedForRemoval
          ? t("screens.apps.keepAction")
          : t("screens.apps.removeAction")}
      </button>
    </div>
  );
});

interface AppsScreenProps {
  catalog: ImageCatalog | null;
  catalogLoading: boolean;
  catalogError?: BackendErrorValue | null;
  onReloadCatalog?: () => void;
  isBuilding?: boolean;
  appsQueue: AppsQueueState;
  onToggleRemoveFamily: (family: string) => void;
  onBulkRemoveFamilies: (families: string[]) => void;
  onResetQueue: () => void;
  onAddPackage: (req: AddAppxRequest) => void;
  onRemoveAddedPackage: (packagePath: string) => void;
}

export function AppsScreen({
  catalog,
  catalogLoading,
  catalogError = null,
  onReloadCatalog,
  isBuilding = false,
  appsQueue,
  onToggleRemoveFamily,
  onBulkRemoveFamilies,
  onResetQueue,
  onAddPackage,
  onRemoveAddedPackage,
}: AppsScreenProps) {
  const { t } = useTranslation();
  const [search, setSearch] = useState("");
  const deferredSearch = useDeferredValue(search);
  const [filter, setFilter] = useState<AppsFilter>("all");
  const [isAddOpen, setIsAddOpen] = useState(false);
  const [confirmProtected, setConfirmProtected] =
    useState<ProvisionedAppxInfo | null>(null);

  const removeSet = useMemo(
    () => new Set(appsQueue.removeFamilies.map((f) => f.toLowerCase())),
    [appsQueue.removeFamilies]
  );
  const removeSetRef = useRef(removeSet);
  removeSetRef.current = removeSet;

  const removeFilterSet = filter === "remove" ? removeSet : null;

  const filteredProvisioned = useMemo(() => {
    if (!catalog || filter === "added") return [];
    const q = deferredSearch.trim().toLowerCase();
    return catalog.appxPackages.filter((pkg) => {
      if (
        removeFilterSet &&
        !removeFilterSet.has(pkg.packageFamilyName.toLowerCase())
      ) {
        return false;
      }
      if (filter === "protected" && !pkg.isProtected) return false;
      if (!q) return true;
      return (
        pkg.displayName.toLowerCase().includes(q) ||
        pkg.packageName.toLowerCase().includes(q) ||
        pkg.packageFamilyName.toLowerCase().includes(q)
      );
    });
  }, [catalog, deferredSearch, filter, removeFilterSet]);

  const filteredAdded = useMemo(() => {
    if (filter === "remove" || filter === "protected") return [];
    const q = deferredSearch.trim().toLowerCase();
    return appsQueue.addPackages.filter((pkg) => {
      if (!q) return true;
      return pkg.packagePath.toLowerCase().includes(q);
    });
  }, [appsQueue.addPackages, deferredSearch, filter]);

  const bulkRemovableFamilies = useMemo(() => {
    return filteredProvisioned
      .filter(
        (pkg) =>
          !pkg.isProtected &&
          !removeSet.has(pkg.packageFamilyName.toLowerCase())
      )
      .map((pkg) => pkg.packageFamilyName);
  }, [filteredProvisioned, removeSet]);

  const {
    listRef,
    startIndex,
    endIndex,
    topSpacerHeight,
    bottomSpacerHeight,
    measureElement,
  } = useVariableVirtualList({
    count: filteredProvisioned.length,
    estimateSize: 60,
    overscan: 8,
    threshold: 40,
    getItemKey: (idx) => filteredProvisioned[idx]?.packageName ?? idx,
  });

  const hasQueuedChanges =
    appsQueue.removeFamilies.length > 0 || appsQueue.addPackages.length > 0;

  const handleToggleClick = useCallback(
    (pkg: ProvisionedAppxInfo) => {
      if (isBuilding) return;
      const currentlyMarked = removeSetRef.current.has(
        pkg.packageFamilyName.toLowerCase()
      );
      if (!currentlyMarked && pkg.isProtected) {
        setConfirmProtected(pkg);
        return;
      }
      onToggleRemoveFamily(pkg.packageFamilyName);
    },
    [isBuilding, onToggleRemoveFamily]
  );

  const visibleProvisioned = filteredProvisioned.slice(startIndex, endIndex);

  return (
    <div className="space-y-4">
      <ScreenHeader
        title={t("screens.apps.title")}
        subtitle={t("screens.apps.subtitle")}
        actions={
          <div className="flex flex-wrap items-center gap-2">
            {catalog && hasQueuedChanges && (
              <FluentButton
                variant="secondary"
                size="md"
                icon={RotateCcw}
                disabled={isBuilding}
                onClick={onResetQueue}
                className="text-text-secondary hover:text-text-primary"
              >
                {t("screens.apps.resetQueueBtn")}
              </FluentButton>
            )}
            {catalog && bulkRemovableFamilies.length > 0 && (
              <FluentButton
                variant="dangerOutline"
                size="md"
                icon={Trash2}
                disabled={isBuilding}
                onClick={() => onBulkRemoveFamilies(bulkRemovableFamilies)}
                className="font-medium text-text-primary"
              >
                {t("screens.apps.removeFilteredBtn", {
                  count: bulkRemovableFamilies.length,
                })}
              </FluentButton>
            )}
            <FluentButton
              variant="primary"
              size="md"
              icon={Plus}
              disabled={!catalog || catalogLoading || isBuilding}
              onClick={() => setIsAddOpen(true)}
            >
              {t("screens.apps.addBtn")}
            </FluentButton>
          </div>
        }
      />

      {catalogLoading && (
        <LoadingStateCard message={t("screens.apps.loading")} />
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
          icon={LayoutGrid}
          title={t("screens.apps.emptyTitle")}
          description={t("screens.apps.emptyDesc")}
        />
      )}

      {!catalogLoading && catalog && (
        <>
          {/* Search + Filter bar */}
          <div className="flex flex-wrap items-center justify-between gap-3">
            <SearchInput
              value={search}
              onChange={setSearch}
              placeholder={t("screens.apps.searchPlaceholder")}
              size="md"
              surface="surface"
              className="flex-1 min-w-[220px]"
            />

            <FluentSegmentedControl
              value={filter}
              onChange={setFilter}
              ariaLabel={t("screens.apps.filterAriaLabel")}
              variant="accent"
              size="sm"
              options={[
                { value: "all", label: t("screens.apps.filterAll") },
                { value: "remove", label: t("screens.apps.filterRemove") },
                { value: "added", label: t("screens.apps.filterAdded") },
                { value: "protected", label: t("screens.apps.filterProtected") },
              ]}
            />
          </div>

          {/* Queued Added Appx packages */}
          {filteredAdded.length > 0 && (
            <div className="bg-surface border border-border-subtle rounded-lg divide-y divide-border-subtle overflow-hidden">
              {filteredAdded.map((item) => {
                const base = getBaseName(item.packagePath) || item.packagePath;
                return (
                  <FluentReveal
                    key={item.packagePath}
                    className="px-4 py-3 flex items-center justify-between gap-4"
                  >
                    <div className="flex items-center gap-3 min-w-0">
                      <PackagePlus
                        className="w-4 h-4 text-status-success shrink-0"
                        strokeWidth={1.7}
                      />
                      <div className="min-w-0">
                        <div className="text-[13.5px] font-semibold text-text-primary truncate">
                          {base}
                        </div>
                        <div className="text-[11.5px] font-mono text-text-secondary truncate">
                          {item.packagePath} •{" "}
                          {t("screens.apps.addedMeta", {
                            count: item.dependencyPaths.length,
                            license: item.skipLicense
                              ? t("screens.apps.licenseSkipShort")
                              : t("screens.apps.licenseXmlShort"),
                          })}
                        </div>
                      </div>
                    </div>
                    <FluentButton
                      variant="dangerSubtle"
                      size="xs"
                      icon={Trash2}
                      disabled={isBuilding}
                      onClick={() => onRemoveAddedPackage(item.packagePath)}
                    >
                      {t("screens.apps.removeFromQueue")}
                    </FluentButton>
                  </FluentReveal>
                );
              })}
            </div>
          )}

          {/* Provisioned packages list */}
          {filteredProvisioned.length === 0 && filteredAdded.length === 0 ? (
            <div className="bg-surface border border-border-subtle rounded-lg px-6 py-8 text-center text-[13px] text-text-secondary">
              {t("screens.apps.noMatches")}
            </div>
          ) : (
            filteredProvisioned.length > 0 && (
              <div
                ref={listRef}
                className="bg-surface border border-border-subtle rounded-lg overflow-hidden"
              >
                {topSpacerHeight > 0 && (
                  <div style={{ height: topSpacerHeight }} aria-hidden="true" />
                )}
                {visibleProvisioned.map((pkg, idx) => {
                  const actualIndex = startIndex + idx;
                  const markedForRemoval = removeSet.has(
                    pkg.packageFamilyName.toLowerCase()
                  );
                  return (
                    <ProvisionedAppRow
                      key={pkg.packageName}
                      pkg={pkg}
                      markedForRemoval={markedForRemoval}
                      isBuilding={isBuilding}
                      showTopBorder={actualIndex > 0}
                      measureRef={measureElement(actualIndex, pkg.packageName)}
                      onToggleClick={handleToggleClick}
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
            )
          )}
        </>
      )}

      {isAddOpen && (
        <AddAppxModal
          onAdd={onAddPackage}
          onClose={() => setIsAddOpen(false)}
        />
      )}

      {confirmProtected && (
        <ConfirmDialog
          title={t("screens.apps.protectConfirmTitle")}
          description={t("screens.apps.protectConfirmDesc", {
            name: confirmProtected.displayName,
          })}
          cancelLabel={t("screens.apps.cancel")}
          confirmLabel={t("screens.apps.confirmRemoveAnyway")}
          extraContent={
            confirmProtected.protectionReason &&
            confirmProtected.protectionReason in PROTECT_REASON_KEYS ? (
              <p className="text-[12px] text-status-warning font-medium">
                {t(
                  PROTECT_REASON_KEYS[
                    confirmProtected.protectionReason as keyof typeof PROTECT_REASON_KEYS
                  ]
                )}
              </p>
            ) : undefined
          }
          onCancel={() => setConfirmProtected(null)}
          onConfirm={() => {
            onToggleRemoveFamily(confirmProtected.packageFamilyName);
            setConfirmProtected(null);
          }}
        />
      )}
    </div>
  );
}
