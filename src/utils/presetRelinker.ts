import { createSafeRecord } from "./buildPlan";
import type {
  AppsQueueState,
  DriverQueueItem,
  DriverScanResult,
  DriversQueueState,
  FeaturesQueueState,
  FileScanResult,
  FilesQueueState,
  MissingPresetPath,
  OutputOptions,
  PostSetupFileScanResult,
  PostSetupQueueState,
  RegFilePreview,
  RegQueueItem,
  RegistryQueueState,
  UpdateQueueItem,
  UpdateScanInfo,
  UpdatesQueueState,
} from "../types/studio";

export interface MissingPathPruneSource {
  appsQueue: AppsQueueState;
  featuresQueue: FeaturesQueueState;
  updatesQueue: UpdatesQueueState;
  driversQueue: DriversQueueState;
  registryQueue: RegistryQueueState;
  filesQueue: FilesQueueState;
  postSetupQueue: PostSetupQueueState;
  autounattendPath: string | null;
}

export function pruneResolvedMissingPaths(
  missingPaths: MissingPresetPath[],
  source: MissingPathPruneSource
): MissingPresetPath[] {
  if (missingPaths.length === 0) return missingPaths;

  const {
    appsQueue,
    featuresQueue,
    updatesQueue,
    driversQueue,
    registryQueue,
    filesQueue,
    postSetupQueue,
    autounattendPath,
  } = source;

  const pkgSet = new Set(
    appsQueue.addPackages.map((p) => p.packagePath.toLowerCase())
  );
  const updSet = new Set(updatesQueue.items.map((u) => u.path.toLowerCase()));
  const drvSet = new Set(driversQueue.items.map((d) => d.path.toLowerCase()));
  const regSet = new Set(
    registryQueue.regFiles.map((r) => r.path.toLowerCase())
  );
  const fileSet = new Set(
    filesQueue.items.map((f) => f.sourcePath.toLowerCase())
  );
  const postSetupSet = new Set(
    postSetupQueue.items
      .map((i) => i.sourcePath?.toLowerCase() ?? "")
      .filter(Boolean)
  );
  const sxsSet = new Set<string>();
  if (featuresQueue.customSxsPath) {
    sxsSet.add(featuresQueue.customSxsPath.toLowerCase());
  }
  for (const v of Object.values(featuresQueue.featureOverrides ?? {})) {
    if (v.customSxsPath) sxsSet.add(v.customSxsPath.toLowerCase());
  }
  for (const v of Object.values(featuresQueue.capabilityOverrides ?? {})) {
    if (v.customSxsPath) sxsSet.add(v.customSxsPath.toLowerCase());
  }
  const unattendLower = autounattendPath?.toLowerCase() ?? null;

  const filtered = missingPaths.filter((m) => {
    const pLow = m.path.toLowerCase();
    switch (m.kind) {
      case "appxPackage":
        return pkgSet.has(pLow);
      case "appxDependency":
        return appsQueue.addPackages.some(
          (pkg) =>
            (!m.parentPath ||
              pkg.packagePath.toLowerCase() === m.parentPath.toLowerCase()) &&
            pkg.dependencyPaths.some((d) => d.toLowerCase() === pLow)
        );
      case "appxLicense":
        return appsQueue.addPackages.some(
          (pkg) =>
            (!m.parentPath ||
              pkg.packagePath.toLowerCase() === m.parentPath.toLowerCase()) &&
            !pkg.skipLicense &&
            pkg.licensePath?.toLowerCase() === pLow
        );
      case "featuresSxs":
        return sxsSet.has(pLow);
      case "updateItem":
        return updSet.has(pLow);
      case "driverItem":
        return drvSet.has(pLow);
      case "regFile":
        return regSet.has(pLow);
      case "customFile":
        return fileSet.has(pLow);
      case "postSetupFile":
        return postSetupSet.has(pLow);
      case "autounattendXml":
        return unattendLower === pLow;
      default:
        return true;
    }
  });

  return filtered.length === missingPaths.length ? missingPaths : filtered;
}

export type RelinkPayload =
  | { kind: "pathOnly"; picked: string }
  | { kind: "updateItem"; info: UpdateScanInfo }
  | { kind: "driverItem"; scan: DriverScanResult }
  | { kind: "regFile"; preview: RegFilePreview }
  | { kind: "customFile"; scan: FileScanResult }
  | { kind: "postSetupFile"; scan: PostSetupFileScanResult };

export function relinkAppsQueue(
  prev: AppsQueueState,
  missing: MissingPresetPath,
  picked: string
): AppsQueueState {
  const oldLower = missing.path.toLowerCase();
  const parentLower = missing.parentPath?.toLowerCase() ?? null;

  switch (missing.kind) {
    case "appxPackage": {
      const seen = new Set<string>();
      const nextPkgs = [];
      for (const pkg of prev.addPackages) {
        const updated =
          pkg.packagePath.toLowerCase() === oldLower
            ? { ...pkg, packagePath: picked }
            : pkg;
        const k = updated.packagePath.toLowerCase();
        if (!seen.has(k)) {
          seen.add(k);
          nextPkgs.push(updated);
        }
      }
      return { ...prev, addPackages: nextPkgs };
    }
    case "appxDependency":
      return {
        ...prev,
        addPackages: prev.addPackages.map((pkg) => {
          if (parentLower && pkg.packagePath.toLowerCase() !== parentLower) {
            return pkg;
          }
          const seen = new Set<string>();
          const nextDeps: string[] = [];
          for (const d of pkg.dependencyPaths) {
            const candidate = d.toLowerCase() === oldLower ? picked : d;
            const k = candidate.toLowerCase();
            if (!seen.has(k)) {
              seen.add(k);
              nextDeps.push(candidate);
            }
          }
          return { ...pkg, dependencyPaths: nextDeps };
        }),
      };
    case "appxLicense":
      return {
        ...prev,
        addPackages: prev.addPackages.map((pkg) => {
          if (parentLower && pkg.packagePath.toLowerCase() !== parentLower) {
            return pkg;
          }
          if (pkg.licensePath?.toLowerCase() === oldLower) {
            return { ...pkg, licensePath: picked, skipLicense: false };
          }
          return pkg;
        }),
      };
    default:
      return prev;
  }
}

export function relinkFeaturesSxs(
  prev: FeaturesQueueState,
  oldPath: string,
  picked: string
): FeaturesQueueState {
  const oldLower = oldPath.toLowerCase();
  const nextFeat = createSafeRecord(prev.featureOverrides, (v) =>
    v.customSxsPath?.toLowerCase() === oldLower
      ? { ...v, customSxsPath: picked }
      : v
  );
  const nextCap = createSafeRecord(prev.capabilityOverrides, (v) =>
    v.customSxsPath?.toLowerCase() === oldLower
      ? { ...v, customSxsPath: picked }
      : v
  );

  return {
    ...prev,
    customSxsPath:
      prev.customSxsPath && prev.customSxsPath.toLowerCase() === oldLower
        ? picked
        : prev.customSxsPath,
    featureOverrides: nextFeat,
    capabilityOverrides: nextCap,
  };
}

export function relinkUpdatesQueue(
  prev: UpdatesQueueState,
  oldPath: string,
  info: UpdateScanInfo
): UpdatesQueueState {
  const oldLower = oldPath.toLowerCase();
  const next: UpdateQueueItem[] = [];
  const seen = new Set<string>();
  for (const item of prev.items) {
    const candidate = item.path.toLowerCase() === oldLower ? info : item;
    const k = candidate.path.toLowerCase();
    if (!seen.has(k)) {
      seen.add(k);
      next.push(candidate);
    }
  }
  return { ...prev, items: next };
}

export function relinkDriversQueue(
  prev: DriversQueueState,
  oldPath: string,
  scan: DriverScanResult
): DriversQueueState {
  const oldLower = oldPath.toLowerCase();
  const seen = new Set<string>();
  const next: DriverQueueItem[] = [];
  for (const d of prev.items) {
    const candidate =
      d.path.toLowerCase() === oldLower
        ? {
            ...d,
            path: scan.path,
            isDirectory: scan.isDirectory,
            infCount: scan.infCount,
            sampleInfs: scan.sampleInfs,
            totalBytes: scan.totalBytes,
          }
        : d;
    const k = candidate.path.toLowerCase();
    if (!seen.has(k)) {
      seen.add(k);
      next.push(candidate);
    }
  }
  return { ...prev, items: next };
}

export function relinkRegistryQueue(
  prev: RegistryQueueState,
  oldPath: string,
  preview: RegFilePreview
): RegistryQueueState {
  const oldLower = oldPath.toLowerCase();
  const seen = new Set<string>();
  const next: RegQueueItem[] = [];
  for (const r of prev.regFiles) {
    const candidate =
      r.path.toLowerCase() === oldLower
        ? { ...r, path: preview.path, missingFile: false, preview }
        : r;
    const k = candidate.path.toLowerCase();
    if (!seen.has(k)) {
      seen.add(k);
      next.push(candidate);
    }
  }
  return { regFiles: next };
}

export function relinkFilesQueue(
  prev: FilesQueueState,
  oldPath: string,
  scan: FileScanResult
): FilesQueueState {
  const oldLower = oldPath.toLowerCase();
  return {
    items: prev.items.map((f) =>
      f.sourcePath.toLowerCase() === oldLower
        ? {
            ...f,
            sourcePath: scan.path,
            isDirectory: scan.isDirectory,
            fileCount: scan.fileCount,
            totalBytes: scan.totalBytes,
          }
        : f
    ),
  };
}

export function relinkPostSetupQueue(
  prev: PostSetupQueueState,
  oldPath: string,
  scan: PostSetupFileScanResult
): PostSetupQueueState {
  const oldLower = oldPath.toLowerCase();
  return {
    ...prev,
    items: prev.items.map((item) =>
      item.sourcePath?.toLowerCase() === oldLower
        ? {
            ...item,
            kind: scan.kind,
            sourcePath: scan.path,
            displayName: scan.fileName,
            phase: item.phase,
          }
        : item
    ),
  };
}

export function updateMissingPathsAfterRelink(
  prev: MissingPresetPath[],
  missing: MissingPresetPath,
  pickedPath?: string
): MissingPresetPath[] {
  const oldLower = missing.path.toLowerCase();
  if (missing.kind === "appxPackage" && pickedPath) {
    return prev
      .filter((m) => m.id !== missing.id)
      .map((m) =>
        m.parentPath && m.parentPath.toLowerCase() === oldLower
          ? { ...m, parentPath: pickedPath }
          : m
      );
  }
  return prev.filter((m) => m.id !== missing.id);
}

export interface MissingPathRemovalState {
  appsQueue: AppsQueueState;
  featuresQueue: FeaturesQueueState;
  updatesQueue: UpdatesQueueState;
  driversQueue: DriversQueueState;
  registryQueue: RegistryQueueState;
  filesQueue: FilesQueueState;
  postSetupQueue: PostSetupQueueState;
  output: OutputOptions;
  missingPresetPaths: MissingPresetPath[];
}

export function applyRemoveMissingPath(
  missing: MissingPresetPath,
  state: MissingPathRemovalState
): Partial<MissingPathRemovalState> {
  const oldLower = missing.path.toLowerCase();
  const parentLower = missing.parentPath?.toLowerCase() ?? null;
  const nextMissing = state.missingPresetPaths.filter(
    (m) => m.id !== missing.id
  );

  switch (missing.kind) {
    case "appxPackage":
      return {
        appsQueue: {
          ...state.appsQueue,
          addPackages: state.appsQueue.addPackages.filter(
            (pkg) => pkg.packagePath.toLowerCase() !== oldLower
          ),
        },
        missingPresetPaths: state.missingPresetPaths.filter(
          (m) =>
            m.id !== missing.id &&
            (!m.parentPath || m.parentPath.toLowerCase() !== oldLower)
        ),
      };
    case "appxDependency":
      return {
        appsQueue: {
          ...state.appsQueue,
          addPackages: state.appsQueue.addPackages.map((pkg) => {
            if (parentLower && pkg.packagePath.toLowerCase() !== parentLower) {
              return pkg;
            }
            return {
              ...pkg,
              dependencyPaths: pkg.dependencyPaths.filter(
                (d) => d.toLowerCase() !== oldLower
              ),
            };
          }),
        },
        missingPresetPaths: nextMissing,
      };
    case "appxLicense":
      return {
        appsQueue: {
          ...state.appsQueue,
          addPackages: state.appsQueue.addPackages.map((pkg) => {
            if (parentLower && pkg.packagePath.toLowerCase() !== parentLower) {
              return pkg;
            }
            if (pkg.licensePath?.toLowerCase() === oldLower) {
              return { ...pkg, licensePath: null, skipLicense: true };
            }
            return pkg;
          }),
        },
        missingPresetPaths: nextMissing,
      };
    case "featuresSxs": {
      const nextFeat = createSafeRecord(state.featuresQueue.featureOverrides, (v) =>
        v.customSxsPath?.toLowerCase() === oldLower
          ? { ...v, customSxsPath: null }
          : v
      );
      const nextCap = createSafeRecord(state.featuresQueue.capabilityOverrides, (v) =>
        v.customSxsPath?.toLowerCase() === oldLower
          ? { ...v, customSxsPath: null }
          : v
      );
      return {
        featuresQueue: {
          ...state.featuresQueue,
          customSxsPath:
            state.featuresQueue.customSxsPath?.toLowerCase() === oldLower
              ? null
              : state.featuresQueue.customSxsPath,
          featureOverrides: nextFeat,
          capabilityOverrides: nextCap,
        },
        missingPresetPaths: nextMissing,
      };
    }
    case "updateItem":
      return {
        updatesQueue: {
          ...state.updatesQueue,
          items: state.updatesQueue.items.filter(
            (u) => u.path.toLowerCase() !== oldLower
          ),
        },
        missingPresetPaths: nextMissing,
      };
    case "driverItem":
      return {
        driversQueue: {
          ...state.driversQueue,
          items: state.driversQueue.items.filter(
            (d) => d.path.toLowerCase() !== oldLower
          ),
        },
        missingPresetPaths: nextMissing,
      };
    case "regFile":
      return {
        registryQueue: {
          regFiles: state.registryQueue.regFiles.filter(
            (r) => r.path.toLowerCase() !== oldLower
          ),
        },
        missingPresetPaths: nextMissing,
      };
    case "customFile":
      return {
        filesQueue: {
          items: state.filesQueue.items.filter(
            (f) => f.sourcePath.toLowerCase() !== oldLower
          ),
        },
        missingPresetPaths: nextMissing,
      };
    case "postSetupFile":
      return {
        postSetupQueue: {
          ...state.postSetupQueue,
          items: state.postSetupQueue.items.filter(
            (i) => i.sourcePath?.toLowerCase() !== oldLower
          ),
        },
        missingPresetPaths: nextMissing,
      };
    case "autounattendXml":
      return {
        output: { ...state.output, autounattendPath: null },
        missingPresetPaths: nextMissing,
      };
  }
}
