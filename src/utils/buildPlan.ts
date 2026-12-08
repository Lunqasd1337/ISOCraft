import type {
  AppsQueueState,
  BuildConfig,
  DriversQueueState,
  FeaturesQueueState,
  FilesQueueState,
  ImageInspectionResult,
  OutputOptions,
  PostSetupQueueState,
  RegistryQueueState,
  SectionId,
  ServicesQueueState,
  SourceKind,
  UpdatesQueueState,
} from "../types/studio";

export const UNSAFE_KEYS = new Set(["__proto__", "constructor", "prototype"]);

export function safeOwnValue<T>(
  record: Record<string, T> | undefined,
  key: string
): T | undefined {
  if (!record || UNSAFE_KEYS.has(key) || !Object.hasOwn(record, key)) {
    return undefined;
  }
  return record[key];
}

export function createSafeRecord<T>(
  source?: Record<string, T>,
  mapValue?: (value: T, key: string) => T
): Record<string, T> {
  const next = Object.create(null) as Record<string, T>;
  if (!source) return next;
  for (const [key, value] of Object.entries(source)) {
    if (UNSAFE_KEYS.has(key)) continue;
    next[key] = mapValue ? mapValue(value, key) : value;
  }
  return next;
}

export const DEFAULT_VOLUME_LABEL = "WIN11_CUSTOM";

export const EMPTY_APPS_QUEUE: AppsQueueState = {
  removeFamilies: [],
  addPackages: [],
};

export const EMPTY_FEATURES_QUEUE: FeaturesQueueState = {
  enableFeatures: [],
  disableFeatures: [],
  addCapabilities: [],
  removeCapabilities: [],
  enableAll: true,
  limitAccess: true,
  customSxsPath: null,
  featureOverrides: Object.create(null),
  capabilityOverrides: Object.create(null),
};

export const EMPTY_SERVICES_QUEUE: ServicesQueueState = {
  changes: [],
};

export const EMPTY_UPDATES_QUEUE: UpdatesQueueState = {
  items: [],
  runComponentCleanup: false,
  cleanupResetBase: false,
};

export const EMPTY_DRIVERS_QUEUE: DriversQueueState = {
  items: [],
  removePublishedNames: [],
};

export const EMPTY_REGISTRY_QUEUE: RegistryQueueState = {
  regFiles: [],
};

export const EMPTY_FILES_QUEUE: FilesQueueState = {
  items: [],
};

export const EMPTY_POST_SETUP_QUEUE: PostSetupQueueState = {
  items: [],
  firstLogonMode: "runOnce",
  cleanupTempFiles: true,
  waitForNetwork: true,
  elevateFirstLogon: true,
};

export const DEFAULT_OUTPUT_OPTIONS: OutputOptions = {
  target: "iso",
  installFormat: "wim",
  outputPath: "",
  autounattendPath: null,
  addGenericEiCfg: false,
  uefiNoPrompt: true,
  volumeLabel: DEFAULT_VOLUME_LABEL,
};

export function createDefaultOutputOptions(
  sourceKind?: SourceKind | null
): OutputOptions {
  return {
    ...DEFAULT_OUTPUT_OPTIONS,
    target: sourceKind && sourceKind !== "iso" ? "image" : "iso",
  };
}

export interface QueuesSnapshot {
  appsQueue: AppsQueueState;
  featuresQueue: FeaturesQueueState;
  servicesQueue: ServicesQueueState;
  updatesQueue: UpdatesQueueState;
  driversQueue: DriversQueueState;
  registryQueue: RegistryQueueState;
  filesQueue: FilesQueueState;
  postSetupQueue: PostSetupQueueState;
  output: OutputOptions;
}

export interface BuildPlanFromQueuesOptions {
  hasBootWim: boolean;
  filterIsoRootFiles: boolean;
}

export function buildPlanFromQueues(
  queues: QueuesSnapshot,
  options: BuildPlanFromQueuesOptions
) {
  const {
    featuresQueue,
    servicesQueue,
    updatesQueue,
    driversQueue,
    registryQueue,
    filesQueue,
    postSetupQueue,
    output,
  } = queues;
  const isIsoTarget = output.target === "iso";

  const filteredFiles = options.filterIsoRootFiles
    ? filesQueue.items.filter((f) => f.target !== "isoRoot" || isIsoTarget)
    : filesQueue.items;

  return {
    features: {
      enable: featuresQueue.enableFeatures.map((name) => {
        const ov = safeOwnValue(featuresQueue.featureOverrides, name);
        return {
          name,
          enableAll: ov?.enableAll ?? featuresQueue.enableAll,
          limitAccess: ov?.limitAccess ?? featuresQueue.limitAccess,
          customSxsPath: ov?.customSxsPath ?? featuresQueue.customSxsPath,
        };
      }),
      disable: featuresQueue.disableFeatures,
      capabilitiesAdd: featuresQueue.addCapabilities.map((name) => {
        const ov = safeOwnValue(featuresQueue.capabilityOverrides, name);
        return {
          name,
          limitAccess: ov?.limitAccess ?? featuresQueue.limitAccess,
          customSxsPath: ov?.customSxsPath ?? featuresQueue.customSxsPath,
        };
      }),
      capabilitiesRemove: featuresQueue.removeCapabilities,
      defaultSxsPath: featuresQueue.customSxsPath,
    },
    services: {
      changes: servicesQueue.changes,
    },
    updates: {
      items: updatesQueue.items.map((u) => ({
        path: u.path,
        isDirectory: u.isDirectory,
      })),
      runComponentCleanup: updatesQueue.runComponentCleanup,
      cleanupResetBase: updatesQueue.cleanupResetBase,
    },
    drivers: {
      items: driversQueue.items.map((d) => ({
        path: d.path,
        isDirectory: d.isDirectory,
        recurse: d.recurse,
        forceUnsigned: d.forceUnsigned,
        injectToInstallWim: d.injectToInstallWim,
        injectToBootWim:
          isIsoTarget && options.hasBootWim ? d.injectToBootWim : false,
      })),
      removePublishedNames: driversQueue.removePublishedNames,
    },
    registry: {
      regFiles: registryQueue.regFiles.map((r) => ({
        path: r.path,
        enabled: r.enabled,
      })),
    },
    files: {
      items: filteredFiles.map((f) => ({
        sourcePath: f.sourcePath,
        isDirectory: f.isDirectory,
        target: f.target,
        destinationPath: f.destinationPath,
        conflictPolicy: f.conflictPolicy,
      })),
    },
    postSetup: {
      ...postSetupQueue,
      firstLogonMode: isIsoTarget ? postSetupQueue.firstLogonMode : "runOnce",
    },
  };
}

export function buildConfigFromQueues(params: {
  inspection: ImageInspectionResult;
  selectedIndex: number;
  outputPath: string;
  queues: QueuesSnapshot;
}): BuildConfig {
  const { inspection, selectedIndex, outputPath, queues } = params;
  const { appsQueue, output } = queues;
  const plan = buildPlanFromQueues(queues, {
    hasBootWim: Boolean(inspection.hasBootWim),
    filterIsoRootFiles: true,
  });

  return {
    sourcePath: inspection.sourcePath,
    sourceKind: inspection.sourceKind,
    selectedIndex,
    target: output.target,
    installFormat: output.installFormat,
    outputPath,
    autounattendPath: output.autounattendPath,
    addGenericEiCfg: output.addGenericEiCfg,
    uefiNoPrompt: output.uefiNoPrompt,
    volumeLabel: output.volumeLabel,
    apps: {
      removeFamilies: appsQueue.removeFamilies,
      addPackages: appsQueue.addPackages,
    },
    ...plan,
  };
}

export function hasCustomOutputOptions(
  output: OutputOptions,
  sourceKind?: SourceKind | null
): boolean {
  if (output.outputPath.trim().length > 0) return true;
  if (output.autounattendPath && output.autounattendPath.trim().length > 0) {
    return true;
  }
  if (output.addGenericEiCfg) return true;
  if (!output.uefiNoPrompt) return true;
  if (output.installFormat !== "wim") return true;
  if (output.volumeLabel.trim() !== DEFAULT_VOLUME_LABEL) return true;
  if (sourceKind === "iso" && output.target !== "iso") return true;
  return false;
}

export function computeSidebarBadges(
  queues: QueuesSnapshot
): Partial<Record<SectionId, string>> {
  const {
    appsQueue,
    featuresQueue,
    servicesQueue,
    updatesQueue,
    driversQueue,
    registryQueue,
    filesQueue,
    postSetupQueue,
    output,
  } = queues;

  const badges: Partial<Record<SectionId, string>> = {};
  const rem = appsQueue.removeFamilies.length;
  const add = appsQueue.addPackages.length;
  if (rem > 0 && add > 0) badges.apps = `-${rem} / +${add}`;
  else if (rem > 0) badges.apps = `-${rem}`;
  else if (add > 0) badges.apps = `+${add}`;

  const featTotal =
    featuresQueue.enableFeatures.length +
    featuresQueue.disableFeatures.length +
    featuresQueue.addCapabilities.length +
    featuresQueue.removeCapabilities.length;
  if (featTotal > 0) badges.features = String(featTotal);

  if (servicesQueue.changes.length > 0) {
    badges.services = String(servicesQueue.changes.length);
  }

  const updatesCount =
    updatesQueue.items.length + (updatesQueue.runComponentCleanup ? 1 : 0);
  if (updatesCount > 0) {
    badges.updates = String(updatesCount);
  }

  const drvRem = driversQueue.removePublishedNames.length;
  const drvAdd = driversQueue.items.length;
  if (drvRem > 0 && drvAdd > 0) badges.drivers = `-${drvRem} / +${drvAdd}`;
  else if (drvRem > 0) badges.drivers = `-${drvRem}`;
  else if (drvAdd > 0) badges.drivers = `+${drvAdd}`;

  const enabledRegsCount = registryQueue.regFiles.filter((r) => r.enabled).length;
  if (enabledRegsCount > 0) {
    badges.registry = String(enabledRegsCount);
  }

  const activeFilesCount = filesQueue.items.filter(
    (f) => f.target !== "isoRoot" || output.target === "iso"
  ).length;
  if (activeFilesCount > 0) {
    badges.files = String(activeFilesCount);
  }

  const activePostSetupCount = postSetupQueue.items.filter(
    (i) => i.enabled
  ).length;
  if (activePostSetupCount > 0) {
    badges.postSetup = String(activePostSetupCount);
  }

  return badges;
}

export function computeTotalQueuedCount(queues: QueuesSnapshot): number {
  const {
    appsQueue,
    featuresQueue,
    servicesQueue,
    updatesQueue,
    driversQueue,
    registryQueue,
    filesQueue,
    postSetupQueue,
    output,
  } = queues;
  return (
    appsQueue.removeFamilies.length +
    appsQueue.addPackages.length +
    featuresQueue.enableFeatures.length +
    featuresQueue.disableFeatures.length +
    featuresQueue.addCapabilities.length +
    featuresQueue.removeCapabilities.length +
    servicesQueue.changes.length +
    updatesQueue.items.length +
    (updatesQueue.runComponentCleanup ? 1 : 0) +
    driversQueue.items.length +
    driversQueue.removePublishedNames.length +
    registryQueue.regFiles.filter((r) => r.enabled).length +
    filesQueue.items.filter((f) => f.target !== "isoRoot" || output.target === "iso")
      .length +
    postSetupQueue.items.filter((i) => i.enabled).length
  );
}

export function computeEditionResetCount(
  queues: Pick<
    QueuesSnapshot,
    "appsQueue" | "featuresQueue" | "servicesQueue" | "driversQueue"
  >
): number {
  const { appsQueue, featuresQueue, servicesQueue, driversQueue } = queues;
  return (
    appsQueue.removeFamilies.length +
    appsQueue.addPackages.length +
    featuresQueue.enableFeatures.length +
    featuresQueue.disableFeatures.length +
    featuresQueue.addCapabilities.length +
    featuresQueue.removeCapabilities.length +
    servicesQueue.changes.length +
    driversQueue.removePublishedNames.length
  );
}
