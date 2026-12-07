import {
  createContext,
  useCallback,
  useContext,
  useMemo,
  useRef,
  useState,
  type Dispatch,
  type MutableRefObject,
  type ReactNode,
  type SetStateAction,
} from "react";
import {
  EMPTY_APPS_QUEUE,
  EMPTY_DRIVERS_QUEUE,
  EMPTY_FEATURES_QUEUE,
  EMPTY_FILES_QUEUE,
  EMPTY_POST_SETUP_QUEUE,
  EMPTY_REGISTRY_QUEUE,
  EMPTY_SERVICES_QUEUE,
  EMPTY_UPDATES_QUEUE,
  computeEditionResetCount,
  computeSidebarBadges,
  computeTotalQueuedCount,
  createDefaultOutputOptions,
  hasCustomOutputOptions as checkHasCustomOutputOptions,
  type QueuesSnapshot,
} from "../utils/buildPlan";
import {
  getBaseName,
  validateDestinationClient,
} from "../utils/destinationValidation";
import type {
  AddAppxRequest,
  AppsQueueState,
  DriversQueueState,
  FeaturesQueueState,
  FilesQueueState,
  OutputOptions,
  PostSetupQueueState,
  RegistryQueueState,
  SectionId,
  ServicesQueueState,
  SourceKind,
  UpdatesQueueState,
} from "../types/studio";

interface QueuesContextValue {
  appsQueue: AppsQueueState;
  setAppsQueue: Dispatch<SetStateAction<AppsQueueState>>;
  featuresQueue: FeaturesQueueState;
  setFeaturesQueue: Dispatch<SetStateAction<FeaturesQueueState>>;
  servicesQueue: ServicesQueueState;
  setServicesQueue: Dispatch<SetStateAction<ServicesQueueState>>;
  updatesQueue: UpdatesQueueState;
  setUpdatesQueue: Dispatch<SetStateAction<UpdatesQueueState>>;
  driversQueue: DriversQueueState;
  setDriversQueue: Dispatch<SetStateAction<DriversQueueState>>;
  registryQueue: RegistryQueueState;
  setRegistryQueue: Dispatch<SetStateAction<RegistryQueueState>>;
  filesQueue: FilesQueueState;
  setFilesQueue: Dispatch<SetStateAction<FilesQueueState>>;
  postSetupQueue: PostSetupQueueState;
  setPostSetupQueue: Dispatch<SetStateAction<PostSetupQueueState>>;
  output: OutputOptions;
  setOutput: Dispatch<SetStateAction<OutputOptions>>;
  queuesSnapshotRef: MutableRefObject<QueuesSnapshot>;
  resetAllQueuesAndOutput: (sourceKind?: SourceKind | null) => void;
  resetEditionQueues: () => void;
  handleOutputChange: (next: OutputOptions) => void;
  handleToggleRemoveFamily: (family: string) => void;
  handleBulkRemoveFamilies: (families: string[]) => void;
  handleResetAppsQueue: () => void;
  handleAddAppxPackage: (req: AddAppxRequest) => void;
  handleRemoveAddedPackage: (packagePath: string) => void;
  hasInvalidFileDestinations: boolean;
  hasCustomOutputOptions: (sourceKind?: SourceKind | null) => boolean;
  sidebarBadgesWithBuild: Partial<Record<SectionId, string>>;
  totalQueuedCount: number;
  editionResetCount: number;
}

const QueuesContext = createContext<QueuesContextValue | null>(null);

export function QueuesProvider({ children }: { children: ReactNode }) {
  const [appsQueue, setAppsQueue] = useState<AppsQueueState>(EMPTY_APPS_QUEUE);
  const [featuresQueue, setFeaturesQueue] =
    useState<FeaturesQueueState>(EMPTY_FEATURES_QUEUE);
  const [servicesQueue, setServicesQueue] =
    useState<ServicesQueueState>(EMPTY_SERVICES_QUEUE);
  const [updatesQueue, setUpdatesQueue] =
    useState<UpdatesQueueState>(EMPTY_UPDATES_QUEUE);
  const [driversQueue, setDriversQueue] =
    useState<DriversQueueState>(EMPTY_DRIVERS_QUEUE);
  const [registryQueue, setRegistryQueue] =
    useState<RegistryQueueState>(EMPTY_REGISTRY_QUEUE);
  const [filesQueue, setFilesQueue] =
    useState<FilesQueueState>(EMPTY_FILES_QUEUE);
  const [postSetupQueue, setPostSetupQueue] =
    useState<PostSetupQueueState>(EMPTY_POST_SETUP_QUEUE);
  const [output, setOutput] = useState<OutputOptions>(() =>
    createDefaultOutputOptions()
  );

  const queuesSnapshotRef = useRef<QueuesSnapshot>({
    appsQueue,
    featuresQueue,
    servicesQueue,
    updatesQueue,
    driversQueue,
    registryQueue,
    filesQueue,
    postSetupQueue,
    output,
  });
  queuesSnapshotRef.current = {
    appsQueue,
    featuresQueue,
    servicesQueue,
    updatesQueue,
    driversQueue,
    registryQueue,
    filesQueue,
    postSetupQueue,
    output,
  };

  const resetAllQueuesAndOutput = useCallback(
    (sourceKind?: SourceKind | null) => {
      setAppsQueue(EMPTY_APPS_QUEUE);
      setFeaturesQueue(EMPTY_FEATURES_QUEUE);
      setServicesQueue(EMPTY_SERVICES_QUEUE);
      setUpdatesQueue(EMPTY_UPDATES_QUEUE);
      setDriversQueue(EMPTY_DRIVERS_QUEUE);
      setRegistryQueue(EMPTY_REGISTRY_QUEUE);
      setFilesQueue(EMPTY_FILES_QUEUE);
      setPostSetupQueue(EMPTY_POST_SETUP_QUEUE);
      setOutput(createDefaultOutputOptions(sourceKind));
    },
    []
  );

  const resetEditionQueues = useCallback(() => {
    setAppsQueue(EMPTY_APPS_QUEUE);
    setFeaturesQueue(EMPTY_FEATURES_QUEUE);
    setServicesQueue(EMPTY_SERVICES_QUEUE);
    setDriversQueue((prev) =>
      prev.removePublishedNames.length > 0
        ? { ...prev, removePublishedNames: [] }
        : prev
    );
  }, []);

  const handleOutputChange = useCallback((next: OutputOptions) => {
    if (next.target !== "iso") {
      setDriversQueue((prev) =>
        prev.items.some((d) => d.injectToBootWim)
          ? {
              ...prev,
              items: prev.items.map((d) => ({ ...d, injectToBootWim: false })),
            }
          : prev
      );
      setPostSetupQueue((prev) =>
        prev.firstLogonMode === "autounattend"
          ? { ...prev, firstLogonMode: "runOnce" }
          : prev
      );
    }
    setOutput(next);
  }, []);

  const handleToggleRemoveFamily = useCallback((family: string) => {
    const famLower = family.toLowerCase();
    setAppsQueue((prev) => {
      const exists = prev.removeFamilies.some(
        (f) => f.toLowerCase() === famLower
      );
      return {
        ...prev,
        removeFamilies: exists
          ? prev.removeFamilies.filter((f) => f.toLowerCase() !== famLower)
          : [...prev.removeFamilies, family],
      };
    });
  }, []);

  const handleBulkRemoveFamilies = useCallback((families: string[]) => {
    if (families.length === 0) return;
    setAppsQueue((prev) => {
      const seen = new Set(prev.removeFamilies.map((f) => f.toLowerCase()));
      const next = [...prev.removeFamilies];
      for (const fam of families) {
        const key = fam.toLowerCase();
        if (!seen.has(key)) {
          seen.add(key);
          next.push(fam);
        }
      }
      return {
        ...prev,
        removeFamilies: next,
      };
    });
  }, []);

  const handleResetAppsQueue = useCallback(() => {
    setAppsQueue(EMPTY_APPS_QUEUE);
  }, []);

  const handleAddAppxPackage = useCallback((req: AddAppxRequest) => {
    const pkgLower = req.packagePath.toLowerCase();
    setAppsQueue((prev) => ({
      ...prev,
      addPackages: [
        ...prev.addPackages.filter(
          (p) => p.packagePath.toLowerCase() !== pkgLower
        ),
        req,
      ],
    }));
  }, []);

  const handleRemoveAddedPackage = useCallback((packagePath: string) => {
    const pkgLower = packagePath.toLowerCase();
    setAppsQueue((prev) => ({
      ...prev,
      addPackages: prev.addPackages.filter(
        (p) => p.packagePath.toLowerCase() !== pkgLower
      ),
    }));
  }, []);

  const hasInvalidFileDestinations = useMemo(
    () =>
      filesQueue.items
        .filter((f) => f.target !== "isoRoot" || output.target === "iso")
        .some(
          (f) =>
            validateDestinationClient(
              f.target,
              f.destinationPath,
              getBaseName(f.sourcePath)
            ).errorKey !== null
        ),
    [filesQueue.items, output.target]
  );

  const hasCustomOutputOptions = useCallback(
    (sourceKind?: SourceKind | null) =>
      checkHasCustomOutputOptions(queuesSnapshotRef.current.output, sourceKind),
    []
  );

  const sidebarBadges = useMemo(
    () =>
      computeSidebarBadges({
        appsQueue,
        featuresQueue,
        servicesQueue,
        updatesQueue,
        driversQueue,
        registryQueue,
        filesQueue,
        postSetupQueue,
        output,
      }),
    [
      appsQueue,
      driversQueue,
      featuresQueue,
      filesQueue,
      output,
      postSetupQueue,
      registryQueue,
      servicesQueue,
      updatesQueue,
    ]
  );

  const totalQueuedCount = useMemo(
    () =>
      computeTotalQueuedCount({
        appsQueue,
        featuresQueue,
        servicesQueue,
        updatesQueue,
        driversQueue,
        registryQueue,
        filesQueue,
        postSetupQueue,
        output,
      }),
    [
      appsQueue,
      driversQueue,
      featuresQueue,
      filesQueue,
      output,
      postSetupQueue,
      registryQueue,
      servicesQueue,
      updatesQueue,
    ]
  );

  const sidebarBadgesWithBuild = useMemo<
    Partial<Record<SectionId, string>>
  >(() => {
    if (totalQueuedCount <= 0) return sidebarBadges;
    return { ...sidebarBadges, build: String(totalQueuedCount) };
  }, [sidebarBadges, totalQueuedCount]);

  const editionResetCount = useMemo(
    () =>
      computeEditionResetCount({
        appsQueue,
        featuresQueue,
        servicesQueue,
        driversQueue,
      }),
    [appsQueue, driversQueue, featuresQueue, servicesQueue]
  );

  const value = useMemo<QueuesContextValue>(
    () => ({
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
      handleOutputChange,
      handleToggleRemoveFamily,
      handleBulkRemoveFamilies,
      handleResetAppsQueue,
      handleAddAppxPackage,
      handleRemoveAddedPackage,
      hasInvalidFileDestinations,
      hasCustomOutputOptions,
      sidebarBadgesWithBuild,
      totalQueuedCount,
      editionResetCount,
    }),
    [
      appsQueue,
      featuresQueue,
      servicesQueue,
      updatesQueue,
      driversQueue,
      registryQueue,
      filesQueue,
      postSetupQueue,
      output,
      resetAllQueuesAndOutput,
      resetEditionQueues,
      handleOutputChange,
      handleToggleRemoveFamily,
      handleBulkRemoveFamilies,
      handleResetAppsQueue,
      handleAddAppxPackage,
      handleRemoveAddedPackage,
      hasInvalidFileDestinations,
      hasCustomOutputOptions,
      sidebarBadgesWithBuild,
      totalQueuedCount,
      editionResetCount,
    ]
  );

  return (
    <QueuesContext.Provider value={value}>{children}</QueuesContext.Provider>
  );
}

export function useQueues(): QueuesContextValue {
  const ctx = useContext(QueuesContext);
  if (!ctx) {
    throw new Error("useQueues must be used within QueuesProvider");
  }
  return ctx;
}
