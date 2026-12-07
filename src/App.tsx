import {
  Suspense,
  lazy,
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { useTranslation } from "react-i18next";
import { AlertTriangle, RefreshCw } from "lucide-react";
import { Titlebar } from "./components/Titlebar";
import { Sidebar } from "./components/Sidebar";
import { StatusBar } from "./components/StatusBar";
import { LogDrawer } from "./components/LogDrawer";
import { CloseGuardModal } from "./components/CloseGuardModal";
import { ConfirmResetModal } from "./components/ConfirmResetModal";
import { ScreenPanel } from "./components/FluentMotion";
import { localizeApiError } from "./utils/backendErrors";
import { ImageScreen } from "./components/screens/ImageScreen";
import { AppsScreen } from "./components/screens/AppsScreen";
import { FeaturesScreen } from "./components/screens/FeaturesScreen";
import { ServicesScreen } from "./components/screens/ServicesScreen";
import { UpdatesScreen } from "./components/screens/UpdatesScreen";
import { DriversScreen } from "./components/screens/DriversScreen";
import { RegistryScreen } from "./components/screens/RegistryScreen";
import { FilesScreen } from "./components/screens/FilesScreen";
import { PostSetupScreen } from "./components/screens/PostSetupScreen";
import { BuildScreen } from "./components/screens/BuildScreen";
import { destroyLogStore, initLogStore } from "./hooks/useLogStore";
import {
  destroyBuildProgressStore,
  initBuildProgressStore,
} from "./stores/buildProgressStore";
import {
  destroyAppUpdaterStore,
  initAppUpdaterStore,
} from "./stores/appUpdaterStore";
import {
  StudioSettingsProvider,
  useStudioSettings,
} from "./contexts/StudioSettingsContext";
import { QueuesProvider, useQueues } from "./contexts/QueuesContext";
import {
  ImageSessionProvider,
  useImageSession,
} from "./contexts/ImageSessionContext";
import { MainScrollProvider } from "./contexts/MainScrollContext";
import type { SectionId } from "./types/studio";

const SettingsModal = lazy(() =>
  import("./components/SettingsModal").then((m) => ({
    default: m.SettingsModal,
  }))
);

function AppShell({
  activeSection,
  visitedSections,
  onNavigate,
}: {
  activeSection: SectionId;
  visitedSections: SectionId[];
  onNavigate: (section: SectionId) => void;
}) {
  const { t } = useTranslation();
  const {
    settings,
    envStatus,
    recovering,
    recoveryError,
    refreshEnvironment,
    handleLanguageChange,
    handleCycleTheme,
    handleSaveSettings,
    clearWorkspaceStorage,
  } = useStudioSettings();

  const {
    appsQueue,
    featuresQueue,
    setFeaturesQueue,
    servicesQueue,
    setServicesQueue,
    updatesQueue,
    setUpdatesQueue,
    driversQueue,
    setDriversQueue,
    registryQueue,
    setRegistryQueue,
    filesQueue,
    setFilesQueue,
    postSetupQueue,
    setPostSetupQueue,
    output,
    handleOutputChange,
    handleToggleRemoveFamily,
    handleBulkRemoveFamilies,
    handleResetAppsQueue,
    handleAddAppxPackage,
    handleRemoveAddedPackage,
    hasCustomOutputOptions,
    hasInvalidFileDestinations,
    sidebarBadgesWithBuild,
    totalQueuedCount,
    editionResetCount,
  } = useQueues();

  const {
    selectedImagePath,
    inspection,
    inspecting,
    inspectError,
    selectedIndex,
    selectedEdition,
    imageBaseName,
    catalog,
    catalogLoading,
    catalogError,
    isBuilding,
    cancellingBuild,
    cancelError,
    buildStartedAt,
    buildResultMessage,
    isGlobalBusy,
    canBuild,
    pendingResetAction,
    setPendingResetAction,
    showCloseGuard,
    setShowCloseGuard,
    missingPresetPaths,
    presetBanner,
    presetLoading,
    dismissPresetBanner,
    handleSavePreset,
    handleLoadPreset,
    handleRelinkMissingPath,
    handleRemoveMissingPath,
    handleSelectImagePath,
    handleSelectEditionIndex,
    handleConfirmPendingReset,
    handleReloadCatalog,
    handleStartBuild,
    handleCancelBuild,
    handleForceClose,
    handleRecover,
  } = useImageSession();

  const [isLogOpen, setIsLogOpen] = useState(false);
  const [isSettingsOpen, setIsSettingsOpen] = useState(false);
  const mainScrollRef = useRef<HTMLElement | null>(null);

  useLayoutEffect(() => {
    if (mainScrollRef.current) {
      mainScrollRef.current.scrollTop = 0;
    }
  }, [activeSection]);

  useEffect(() => {
    let active = true;

    void initLogStore();
    void initBuildProgressStore();
    void initAppUpdaterStore();

    let unlistenCloseFn: UnlistenFn | null = null;
    listen("close-requested-while-busy", () => {
      if (active) setShowCloseGuard(true);
    })
      .then((fn) => {
        if (!active) {
          fn();
        } else {
          unlistenCloseFn = fn;
        }
      })
      .catch(() => {});

    return () => {
      active = false;
      destroyLogStore();
      destroyBuildProgressStore();
      destroyAppUpdaterStore();
      unlistenCloseFn?.();
    };
  }, [setShowCloseGuard]);

  const handlePrimaryBuildClick = useCallback(() => {
    if (activeSection !== "build") {
      onNavigate("build");
      return;
    }
    void handleStartBuild();
  }, [activeSection, handleStartBuild, onNavigate]);

  const hasValidImage = Boolean(
    inspection?.isValidWin11ClientX64 && selectedIndex !== null
  );
  const screenBusy = isGlobalBusy;
  const buildDisabledReason = !hasValidImage
    ? t("statusBar.disabledNoImage")
    : isGlobalBusy
    ? t("statusBar.disabledBusy")
    : envStatus?.hasDirtyWorkspace
    ? t("statusBar.disabledDirtyWorkspace")
    : hasInvalidFileDestinations
    ? t("statusBar.disabledInvalidFiles")
    : null;

  const renderSection = (section: SectionId) => {
    switch (section) {
      case "image":
        return (
          <ImageScreen
            selectedImagePath={selectedImagePath}
            inspection={inspection}
            inspecting={inspecting}
            inspectError={inspectError}
            selectedIndex={selectedIndex}
            catalog={catalog}
            catalogLoading={catalogLoading}
            catalogError={catalogError}
            envStatus={envStatus}
            isBuilding={screenBusy}
            onSelectImagePath={handleSelectImagePath}
            onSelectEditionIndex={handleSelectEditionIndex}
            onReloadCatalog={handleReloadCatalog}
          />
        );
      case "apps":
        return (
          <AppsScreen
            catalog={catalog}
            catalogLoading={catalogLoading}
            catalogError={catalogError}
            onReloadCatalog={handleReloadCatalog}
            isBuilding={screenBusy}
            appsQueue={appsQueue}
            onToggleRemoveFamily={handleToggleRemoveFamily}
            onBulkRemoveFamilies={handleBulkRemoveFamilies}
            onResetQueue={handleResetAppsQueue}
            onAddPackage={handleAddAppxPackage}
            onRemoveAddedPackage={handleRemoveAddedPackage}
          />
        );
      case "features":
        return (
          <FeaturesScreen
            inspection={inspection}
            catalog={catalog}
            catalogLoading={catalogLoading}
            catalogError={catalogError}
            onReloadCatalog={handleReloadCatalog}
            isBuilding={screenBusy}
            featuresQueue={featuresQueue}
            onChangeFeaturesQueue={setFeaturesQueue}
          />
        );
      case "services":
        return (
          <ServicesScreen
            catalog={catalog}
            catalogLoading={catalogLoading}
            catalogError={catalogError}
            onReloadCatalog={handleReloadCatalog}
            isBuilding={screenBusy}
            servicesQueue={servicesQueue}
            onChangeServicesQueue={setServicesQueue}
          />
        );
      case "updates":
        return (
          <UpdatesScreen
            hasValidImage={hasValidImage}
            editionBuildNumber={selectedEdition?.buildNumber ?? null}
            workspaceDir={settings.workspaceDir}
            isBuilding={screenBusy}
            updatesQueue={updatesQueue}
            onChangeUpdatesQueue={setUpdatesQueue}
          />
        );
      case "drivers":
        return (
          <DriversScreen
            hasValidImage={hasValidImage}
            canInjectBootWim={Boolean(
              inspection?.hasBootWim && output.target === "iso"
            )}
            catalog={catalog}
            catalogLoading={catalogLoading}
            catalogError={catalogError}
            onReloadCatalog={handleReloadCatalog}
            workspaceDir={settings.workspaceDir}
            isBuilding={screenBusy}
            driversQueue={driversQueue}
            onChangeDriversQueue={setDriversQueue}
          />
        );
      case "registry":
        return (
          <RegistryScreen
            hasValidImage={hasValidImage}
            isBuilding={screenBusy}
            registryQueue={registryQueue}
            onChangeRegistryQueue={setRegistryQueue}
          />
        );
      case "files":
        return (
          <FilesScreen
            hasValidImage={hasValidImage}
            canTargetIso={Boolean(
              inspection?.sourceKind === "iso" && output.target === "iso"
            )}
            isBuilding={screenBusy}
            filesQueue={filesQueue}
            onChangeFilesQueue={setFilesQueue}
          />
        );
      case "postSetup":
        return (
          <PostSetupScreen
            hasValidImage={hasValidImage}
            canTargetIso={Boolean(
              inspection?.sourceKind === "iso" && output.target === "iso"
            )}
            autounattendPath={output.autounattendPath}
            outputTarget={output.target}
            isBuilding={screenBusy}
            postSetupQueue={postSetupQueue}
            onChangePostSetupQueue={setPostSetupQueue}
          />
        );
      case "build":
        return (
          <BuildScreen
            inspection={inspection}
            selectedIndex={selectedIndex}
            appsQueue={appsQueue}
            featuresQueue={featuresQueue}
            servicesQueue={servicesQueue}
            updatesQueue={updatesQueue}
            driversQueue={driversQueue}
            registryQueue={registryQueue}
            filesQueue={filesQueue}
            postSetupQueue={postSetupQueue}
            onChangeUpdatesQueue={setUpdatesQueue}
            output={output}
            onChangeOutput={handleOutputChange}
            onNavigate={onNavigate}
            isBuilding={isBuilding}
            isBusy={isGlobalBusy}
            recovering={recovering}
            cancellingBuild={cancellingBuild}
            cancelError={cancelError}
            buildStartedAt={buildStartedAt}
            presetLoading={presetLoading}
            buildResultMessage={buildResultMessage}
            missingPresetPaths={missingPresetPaths}
            presetBanner={presetBanner}
            onDismissPresetBanner={dismissPresetBanner}
            onLoadPreset={handleLoadPreset}
            onSavePreset={handleSavePreset}
            onRelinkMissingPath={handleRelinkMissingPath}
            onRemoveMissingPath={handleRemoveMissingPath}
            onCancelBuild={handleCancelBuild}
          />
        );
    }
  };

  return (
    <div className="h-screen w-screen flex flex-col bg-canvas text-text-primary overflow-hidden border border-border-subtle">
      <Titlebar
        language={settings.language === "en" ? "en" : "ru"}
        onChangeLanguage={handleLanguageChange}
        theme={settings.theme}
        onCycleTheme={handleCycleTheme}
        isBusy={isGlobalBusy}
        onOpenSettings={() => setIsSettingsOpen(true)}
      />

      <div className="relative flex flex-1 min-h-0">
        <Sidebar
          activeSection={activeSection}
          onSelectSection={onNavigate}
          badges={sidebarBadgesWithBuild}
        />

        <main ref={mainScrollRef} className="flex-1 overflow-y-auto px-8 py-6">
          <div className="max-w-[920px] mx-auto space-y-4">
            {envStatus && !envStatus.isAdmin && (
              <div className="animate-fluent-item flex items-center gap-2.5 px-4 py-2.5 rounded-lg bg-status-warning-bg text-status-warning text-[12.5px] font-medium">
                <AlertTriangle className="w-4 h-4 shrink-0" strokeWidth={1.75} />
                <span>{t("app.noAdminWarning")}</span>
              </div>
            )}

            {envStatus?.hasDirtyWorkspace && (
              <div className="animate-fluent-item flex flex-col gap-2 px-4 py-3 rounded-lg bg-status-warning-bg text-status-warning">
                <div className="flex items-center justify-between gap-4">
                  <div className="flex items-start gap-2.5 min-w-0">
                    <AlertTriangle
                      className="w-4 h-4 shrink-0 mt-0.5"
                      strokeWidth={1.75}
                    />
                    <div className="min-w-0">
                      <div className="text-[13px] font-semibold">
                        {t("recovery.bannerTitle")}
                      </div>
                      <div className="text-[12px] opacity-90">
                        {t("recovery.bannerDesc", {
                          mounts: envStatus.dirtyMountsCount,
                          hives: envStatus.dirtyHivesCount,
                        })}
                      </div>
                    </div>
                  </div>
                  <button
                    type="button"
                    onClick={handleRecover}
                    disabled={isGlobalBusy}
                    className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-md text-[12.5px] font-semibold bg-surface text-text-primary border border-border-subtle hover:bg-subtle transition-fluent motion-safe:active:scale-[0.98] disabled:opacity-60 disabled:active:scale-100 shrink-0"
                  >
                    <RefreshCw
                      className={`w-3.5 h-3.5 ${recovering ? "animate-spin" : ""}`}
                      strokeWidth={1.7}
                    />
                    <span>{t("recovery.recoverBtn")}</span>
                  </button>
                </div>
                {recoveryError && (
                  <div className="text-[12px] text-status-danger bg-status-danger-bg rounded px-2.5 py-1.5">
                    {localizeApiError(recoveryError, t)}
                  </div>
                )}
              </div>
            )}

            <MainScrollProvider value={mainScrollRef}>
              {visitedSections.map((sec) => (
                <ScreenPanel key={sec} isActive={activeSection === sec}>
                  {renderSection(sec)}
                </ScreenPanel>
              ))}
            </MainScrollProvider>
          </div>
        </main>

        <LogDrawer
          isOpen={isLogOpen}
          onClose={() => setIsLogOpen(false)}
        />
      </div>

      <StatusBar
        activeSection={activeSection}
        hasValidImage={hasValidImage}
        imageLabel={imageBaseName}
        editionLabel={selectedEdition?.name ?? null}
        queuedCount={totalQueuedCount}
        freeSpaceGb={envStatus ? envStatus.freeSpaceGb : null}
        lowSpaceWarning={envStatus ? envStatus.lowSpaceWarning : false}
        isLogOpen={isLogOpen}
        onToggleLog={() => setIsLogOpen((v) => !v)}
        onPrimaryBuildClick={handlePrimaryBuildClick}
        buildDisabled={!canBuild}
        buildDisabledReason={buildDisabledReason}
        isBuilding={isBuilding}
      />

      {isSettingsOpen && (
        <Suspense fallback={null}>
          <SettingsModal
            settings={settings}
            envStatus={envStatus}
            isBusy={isGlobalBusy}
            onRefreshEnv={refreshEnvironment}
            onClearStorage={clearWorkspaceStorage}
            onSave={handleSaveSettings}
            onClose={() => setIsSettingsOpen(false)}
          />
        </Suspense>
      )}

      {pendingResetAction && (
        <ConfirmResetModal
          action={pendingResetAction}
          queuedCount={
            pendingResetAction.kind === "edition"
              ? editionResetCount
              : totalQueuedCount
          }
          hasCustomOutput={hasCustomOutputOptions(inspection?.sourceKind)}
          onCancel={() => setPendingResetAction(null)}
          onConfirm={handleConfirmPendingReset}
        />
      )}

      {showCloseGuard && (
        <CloseGuardModal
          onKeepRunning={() => setShowCloseGuard(false)}
          onForceStop={handleForceClose}
        />
      )}
    </div>
  );
}

export function App() {
  const [activeSection, setActiveSection] = useState<SectionId>("image");
  const [visitedSections, setVisitedSections] = useState<SectionId[]>([
    "image",
  ]);

  const navigateToSection = useCallback((section: SectionId) => {
    setActiveSection(section);
    setVisitedSections((prev) =>
      prev.includes(section) ? prev : [...prev, section]
    );
  }, []);

  return (
    <StudioSettingsProvider>
      <QueuesProvider>
        <ImageSessionProvider onNavigate={navigateToSection}>
          <AppShell
            activeSection={activeSection}
            visitedSections={visitedSections}
            onNavigate={navigateToSection}
          />
        </ImageSessionProvider>
      </QueuesProvider>
    </StudioSettingsProvider>
  );
}

export default App;
