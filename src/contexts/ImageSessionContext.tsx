import {
  createContext,
  useCallback,
  useContext,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { invoke } from "@tauri-apps/api/core";
import { save } from "@tauri-apps/plugin-dialog";
import { useStudioSettings } from "./StudioSettingsContext";
import { useQueues } from "./QueuesContext";
import {
  usePresetWorkflow,
  type PresetBannerState,
} from "../hooks/usePresetWorkflow";
import { useIsUpdatingApp } from "../stores/appUpdaterStore";
import { setBuildProgress } from "../stores/buildProgressStore";
import { toBackendError } from "../utils/backendErrors";
import { buildConfigFromQueues } from "../utils/buildPlan";
import {
  getBaseName,
  validateDestinationClient,
} from "../utils/destinationValidation";
import type { PendingResetAction } from "../components/ConfirmResetModal";
import type {
  BackendErrorValue,
  BuildConfig,
  BuildResultState,
  ImageCatalog,
  ImageInspectionResult,
  MissingPresetPath,
  SectionId,
  WimEditionInfo,
} from "../types/studio";

interface ImageSessionContextValue {
  selectedImagePath: string | null;
  inspection: ImageInspectionResult | null;
  inspecting: boolean;
  inspectError: BackendErrorValue | null;
  selectedIndex: number | null;
  selectedEdition: WimEditionInfo | null;
  imageBaseName: string | null;
  catalog: ImageCatalog | null;
  catalogLoading: boolean;
  catalogError: BackendErrorValue | null;
  isBuilding: boolean;
  cancellingBuild: boolean;
  cancelError: BackendErrorValue | null;
  buildStartedAt: number | null;
  buildResultMessage: BuildResultState | null;
  isGlobalBusy: boolean;
  canBuild: boolean;
  pendingResetAction: PendingResetAction | null;
  setPendingResetAction: (action: PendingResetAction | null) => void;
  showCloseGuard: boolean;
  setShowCloseGuard: (open: boolean) => void;
  missingPresetPaths: MissingPresetPath[];
  presetBanner: PresetBannerState | null;
  presetLoading: boolean;
  dismissPresetBanner: () => void;
  handleSavePreset: () => Promise<void>;
  handleLoadPreset: () => Promise<void>;
  handleRelinkMissingPath: (missing: MissingPresetPath) => Promise<void>;
  handleRemoveMissingPath: (missing: MissingPresetPath) => void;
  handleSelectImagePath: (path: string) => void;
  handleSelectEditionIndex: (index: number) => void;
  handleConfirmPendingReset: () => void;
  handleReloadCatalog: () => void;
  handleStartBuild: () => Promise<void>;
  handleCancelBuild: () => Promise<void>;
  handleForceClose: () => Promise<void>;
  handleRecover: () => Promise<void>;
}

const ImageSessionContext = createContext<ImageSessionContextValue | null>(
  null
);

export function ImageSessionProvider({
  onNavigate,
  children,
}: {
  onNavigate: (section: SectionId) => void;
  children: ReactNode;
}) {
  const {
    envStatus,
    recovering,
    clearingStorage,
    refreshEnvironment,
    handleRecoverWorkspace,
  } = useStudioSettings();
  const {
    appsQueue,
    setAppsQueue,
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
    setOutput,
    queuesSnapshotRef,
    resetAllQueuesAndOutput,
    resetEditionQueues,
    hasInvalidFileDestinations,
    hasCustomOutputOptions,
    totalQueuedCount,
    editionResetCount,
  } = useQueues();
  const updatingApp = useIsUpdatingApp();

  const [selectedImagePath, setSelectedImagePath] = useState<string | null>(
    null
  );
  const [inspection, setInspection] = useState<ImageInspectionResult | null>(
    null
  );
  const [inspecting, setInspecting] = useState(false);
  const [inspectError, setInspectError] = useState<BackendErrorValue | null>(
    null
  );
  const [selectedIndex, setSelectedIndex] = useState<number | null>(null);

  const [catalog, setCatalog] = useState<ImageCatalog | null>(null);
  const [catalogLoading, setCatalogLoading] = useState(false);
  const [catalogError, setCatalogError] = useState<BackendErrorValue | null>(
    null
  );

  const [isBuilding, setIsBuilding] = useState(false);
  const [preparingBuild, setPreparingBuild] = useState(false);
  const [cancellingBuild, setCancellingBuild] = useState(false);
  const [cancelError, setCancelError] = useState<BackendErrorValue | null>(
    null
  );
  const [buildStartedAt, setBuildStartedAt] = useState<number | null>(null);
  const [buildResultMessage, setBuildResultMessage] =
    useState<BuildResultState | null>(null);
  const [pendingResetAction, setPendingResetAction] =
    useState<PendingResetAction | null>(null);
  const [showCloseGuard, setShowCloseGuard] = useState(false);

  const catalogSeqRef = useRef(0);
  const inspectSeqRef = useRef(0);
  const startingBuildRef = useRef(false);
  const isBuildingRef = useRef(false);
  isBuildingRef.current = isBuilding;
  const cancellingBuildRef = useRef(false);
  cancellingBuildRef.current = cancellingBuild;

  const isNonPresetBusy =
    isBuilding ||
    preparingBuild ||
    inspecting ||
    catalogLoading ||
    recovering ||
    cancellingBuild ||
    updatingApp ||
    clearingStorage;

  const {
    missingPresetPaths,
    presetBanner,
    presetLoading,
    dismissPresetBanner,
    resetPresetState,
    handleSavePreset,
    handleLoadPreset,
    handleRelinkMissingPath,
    handleRemoveMissingPath,
  } = usePresetWorkflow({
    inspection,
    selectedIndex,
    catalog,
    isBusy: isNonPresetBusy,
    appsQueue,
    setAppsQueue,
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
    setOutput,
  });

  const isGlobalBusy = isNonPresetBusy || presetLoading;

  const isGlobalBusyRef = useRef(isGlobalBusy);
  isGlobalBusyRef.current = isGlobalBusy;
  const inspectionRef = useRef(inspection);
  inspectionRef.current = inspection;
  const selectedIndexRef = useRef(selectedIndex);
  selectedIndexRef.current = selectedIndex;
  const envStatusRef = useRef(envStatus);
  envStatusRef.current = envStatus;
  const hasInvalidFileDestinationsRef = useRef(hasInvalidFileDestinations);
  hasInvalidFileDestinationsRef.current = hasInvalidFileDestinations;
  const totalQueuedCountRef = useRef(totalQueuedCount);
  totalQueuedCountRef.current = totalQueuedCount;
  const editionResetCountRef = useRef(editionResetCount);
  editionResetCountRef.current = editionResetCount;

  const loadCatalogForEdition = useCallback(
    async (
      insp: ImageInspectionResult,
      idx: number,
      forceRefresh = false
    ) => {
      const reqId = ++catalogSeqRef.current;
      setCatalogLoading(true);
      setCatalogError(null);
      setCatalog(null);
      try {
        const res = await invoke<ImageCatalog>("load_image_catalog", {
          sourcePath: insp.sourcePath,
          sourceKind: insp.sourceKind,
          index: idx,
          forceRefresh,
        });
        if (catalogSeqRef.current !== reqId) return;
        setCatalog(res);
      } catch (err) {
        if (catalogSeqRef.current !== reqId) return;
        setCatalogError(toBackendError(err));
      } finally {
        if (catalogSeqRef.current === reqId) {
          setCatalogLoading(false);
        }
      }
    },
    []
  );

  const applySelectImagePath = useCallback(
    async (path: string) => {
      const inspSeq = ++inspectSeqRef.current;
      catalogSeqRef.current += 1;
      setCatalogLoading(false);
      setSelectedImagePath(path);
      setInspecting(true);
      setInspectError(null);
      setInspection(null);
      setSelectedIndex(null);
      setCatalog(null);
      setCatalogError(null);
      resetAllQueuesAndOutput();
      resetPresetState();
      setBuildResultMessage(null);
      setBuildProgress(null);
      setBuildStartedAt(null);
      setCancelError(null);

      try {
        const res = await invoke<ImageInspectionResult>("inspect_image", {
          path,
        });
        if (inspectSeqRef.current !== inspSeq) return;
        setInspection(res);
        const firstSupported = res.editions.find((e) => e.isSupported);
        const idx = firstSupported ? firstSupported.index : null;
        setSelectedIndex(idx);
        setOutput((prev) => ({
          ...prev,
          target: res.sourceKind === "iso" ? "iso" : "image",
          outputPath: "",
        }));
        if (idx !== null && res.isValidWin11ClientX64) {
          void loadCatalogForEdition(res, idx, false);
        }
      } catch (err) {
        if (inspectSeqRef.current !== inspSeq) return;
        setInspectError(toBackendError(err));
      } finally {
        if (inspectSeqRef.current === inspSeq) {
          setInspecting(false);
        }
      }
    },
    [
      loadCatalogForEdition,
      resetAllQueuesAndOutput,
      resetPresetState,
      setOutput,
    ]
  );

  const applySelectEditionIndex = useCallback(
    (idx: number) => {
      if (idx === selectedIndexRef.current) return;
      setSelectedIndex(idx);
      resetEditionQueues();
      setBuildResultMessage(null);
      setBuildProgress(null);
      setBuildStartedAt(null);
      const currInspection = inspectionRef.current;
      if (currInspection && currInspection.isValidWin11ClientX64) {
        void loadCatalogForEdition(currInspection, idx, false);
      }
    },
    [loadCatalogForEdition, resetEditionQueues]
  );

  const handleSelectImagePath = useCallback(
    (path: string) => {
      if (isGlobalBusyRef.current) return;
      if (
        totalQueuedCountRef.current > 0 ||
        hasCustomOutputOptions(inspectionRef.current?.sourceKind)
      ) {
        setPendingResetAction({ kind: "image", path });
        return;
      }
      void applySelectImagePath(path);
    },
    [applySelectImagePath, hasCustomOutputOptions]
  );

  const handleSelectEditionIndex = useCallback(
    (idx: number) => {
      if (idx === selectedIndexRef.current || isGlobalBusyRef.current) return;
      if (editionResetCountRef.current > 0) {
        setPendingResetAction({ kind: "edition", index: idx });
        return;
      }
      applySelectEditionIndex(idx);
    },
    [applySelectEditionIndex]
  );

  const handleConfirmPendingReset = useCallback(() => {
    const action = pendingResetAction;
    setPendingResetAction(null);
    if (!action) return;
    if (action.kind === "image") {
      void applySelectImagePath(action.path);
    } else {
      applySelectEditionIndex(action.index);
    }
  }, [applySelectEditionIndex, applySelectImagePath, pendingResetAction]);

  const handleReloadCatalog = useCallback(() => {
    if (isGlobalBusyRef.current) return;
    const currInsp = inspectionRef.current;
    const currIdx = selectedIndexRef.current;
    if (currInsp && currIdx !== null) {
      void loadCatalogForEdition(currInsp, currIdx, true);
    }
  }, [loadCatalogForEdition]);

  const canBuild = Boolean(
    inspection?.isValidWin11ClientX64 &&
      selectedIndex !== null &&
      !isGlobalBusy &&
      !envStatus?.hasDirtyWorkspace &&
      !hasInvalidFileDestinations
  );

  const handleStartBuild = useCallback(async () => {
    const initialInsp = inspectionRef.current;
    const initialIdx = selectedIndexRef.current;
    if (
      startingBuildRef.current ||
      isGlobalBusyRef.current ||
      !initialInsp ||
      !initialInsp.isValidWin11ClientX64 ||
      initialIdx === null ||
      envStatusRef.current?.hasDirtyWorkspace ||
      hasInvalidFileDestinationsRef.current
    ) {
      return;
    }

    startingBuildRef.current = true;
    setPreparingBuild(true);

    try {
      const initialOutput = queuesSnapshotRef.current.output;
      let outPath = initialOutput.outputPath.trim();
      if (!outPath) {
        const ext =
          initialOutput.target === "iso"
            ? "iso"
            : initialOutput.installFormat === "esd"
            ? "esd"
            : "wim";
        let chosen: string | null = null;
        try {
          const picked = await save({
            defaultPath:
              initialOutput.target === "iso"
                ? "Win11_Custom_x64.iso"
                : `install.${ext}`,
            filters: [{ name: ext.toUpperCase(), extensions: [ext] }],
          });
          if (typeof picked === "string" && picked.trim()) {
            chosen = picked;
          }
        } catch (err) {
          setBuildResultMessage({
            ok: false,
            error: toBackendError(err),
          });
          return;
        }
        if (!chosen) return;
        outPath = chosen;
        setOutput((prev) => ({ ...prev, outputPath: chosen }));
      }

      // Re-read the latest refs after `await save(...)` to avoid stale closures.
      const latestInsp = inspectionRef.current;
      const latestIdx = selectedIndexRef.current;
      const latestEnv = envStatusRef.current;
      const latestQueues = queuesSnapshotRef.current;
      const latestHasInvalidFiles = latestQueues.filesQueue.items
        .filter(
          (f) => f.target !== "isoRoot" || latestQueues.output.target === "iso"
        )
        .some(
          (f) =>
            validateDestinationClient(
              f.target,
              f.destinationPath,
              getBaseName(f.sourcePath)
            ).errorKey !== null
        );

      if (
        !latestInsp ||
        !latestInsp.isValidWin11ClientX64 ||
        latestIdx === null ||
        latestEnv?.hasDirtyWorkspace ||
        latestHasInvalidFiles
      ) {
        return;
      }

      const config: BuildConfig = buildConfigFromQueues({
        inspection: latestInsp,
        selectedIndex: latestIdx,
        outputPath: outPath,
        queues: {
          ...latestQueues,
          output: {
            ...latestQueues.output,
            outputPath: outPath,
          },
        },
      });

      setPreparingBuild(false);
      onNavigate("build");
      setIsBuilding(true);
      isBuildingRef.current = true;
      setCancelError(null);
      setBuildResultMessage(null);
      setBuildStartedAt(Date.now());
      setBuildProgress({
        step: 1,
        totalSteps: 9,
        phaseKey: "step_prepare",
        percent: 2,
        message: "...",
      });

      try {
        const savedPath = await invoke<string>("start_build", { config });
        setBuildResultMessage({
          ok: true,
          path: savedPath,
        });
      } catch (err) {
        setBuildResultMessage({
          ok: false,
          error: toBackendError(err),
        });
      } finally {
        isBuildingRef.current = false;
        setIsBuilding(false);
        setBuildStartedAt(null);
        await refreshEnvironment();
      }
    } finally {
      setPreparingBuild(false);
      startingBuildRef.current = false;
    }
  }, [onNavigate, queuesSnapshotRef, refreshEnvironment, setOutput]);

  const handleCancelBuild = useCallback(async () => {
    if (!isBuildingRef.current || cancellingBuildRef.current) return;
    cancellingBuildRef.current = true;
    setCancellingBuild(true);
    setCancelError(null);
    try {
      await invoke("cancel_build");
      isBuildingRef.current = false;
      setIsBuilding(false);
      setBuildStartedAt(null);
    } catch (err) {
      setCancelError(toBackendError(err));
    } finally {
      cancellingBuildRef.current = false;
      setCancellingBuild(false);
    }
  }, []);

  const handleForceClose = useCallback(async () => {
    await invoke("force_cancel_and_close");
  }, []);

  const handleRecover = useCallback(async () => {
    const blockedByOther =
      isBuildingRef.current ||
      preparingBuild ||
      inspecting ||
      catalogLoading ||
      cancellingBuildRef.current ||
      presetLoading ||
      updatingApp ||
      clearingStorage;
    await handleRecoverWorkspace(blockedByOther);
  }, [
    catalogLoading,
    clearingStorage,
    handleRecoverWorkspace,
    inspecting,
    preparingBuild,
    presetLoading,
    updatingApp,
  ]);

  const imageBaseName = useMemo(
    () =>
      selectedImagePath
        ? selectedImagePath.split(/[\\/]/).pop() || selectedImagePath
        : null,
    [selectedImagePath]
  );

  const selectedEdition = useMemo(
    () =>
      inspection && selectedIndex !== null
        ? inspection.editions.find((e) => e.index === selectedIndex) ?? null
        : null,
    [inspection, selectedIndex]
  );

  const value = useMemo<ImageSessionContextValue>(
    () => ({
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
    }),
    [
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
      showCloseGuard,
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
    ]
  );

  return (
    <ImageSessionContext.Provider value={value}>
      {children}
    </ImageSessionContext.Provider>
  );
}

export function useImageSession(): ImageSessionContextValue {
  const ctx = useContext(ImageSessionContext);
  if (!ctx) {
    throw new Error(
      "useImageSession must be used within ImageSessionProvider"
    );
  }
  return ctx;
}
