import { toBackendError } from "./backendErrors";
import { UNSAFE_KEYS, type QueuesSnapshot } from "./buildPlan";
import type {
  ApiErrorPayload,
  BackendErrorValue,
  DriverQueueItem,
  DriverScanResult,
  FileQueueItem,
  FileScanResult,
  ImageInspectionResult,
  MissingPresetPath,
  PresetImportResult,
  RegFilePreview,
  RegQueueItem,
  ServiceStartChange,
  UpdateQueueItem,
  UpdateScanInfo,
} from "../types/studio";

export interface PresetScanWarning {
  kind: "updateItem" | "driverItem" | "regFile" | "customFile";
  path: string;
  error: BackendErrorValue;
}

export interface PresetScanAdapters {
  scanUpdatePath: (path: string) => Promise<UpdateScanInfo>;
  scanDriverFolder: (path: string) => Promise<DriverScanResult>;
  previewRegFile: (path: string) => Promise<RegFilePreview>;
  scanCustomFilePath: (path: string) => Promise<FileScanResult>;
}

export interface ImportPresetQueuesParams {
  inspection: ImageInspectionResult | null;
  getLatestInspection?: () => ImageInspectionResult | null;
  isCancelled: () => boolean;
  scanners: PresetScanAdapters;
  prevOutputPath: string;
  createId?: (sourcePath: string, index: number) => string;
}

export interface ImportedPresetQueues {
  queues: QueuesSnapshot;
  missingPaths: MissingPresetPath[];
  scanWarnings: PresetScanWarning[];
}

async function mapWithConcurrency<T, R>(
  items: readonly T[],
  limit: number,
  isCancelled: () => boolean,
  fn: (item: T, index: number) => Promise<R>
): Promise<R[]> {
  if (items.length === 0) return [];
  const results = new Array<R>(items.length);
  let nextIndex = 0;
  const workerCount = Math.min(limit, items.length);
  await Promise.all(
    Array.from({ length: workerCount }, async () => {
      while (nextIndex < items.length) {
        if (isCancelled()) return;
        const idx = nextIndex;
        nextIndex += 1;
        results[idx] = await fn(items[idx], idx);
      }
    })
  );
  return results;
}

function defaultCreateId(sourcePath: string): string {
  return typeof crypto !== "undefined" && typeof crypto.randomUUID === "function"
    ? crypto.randomUUID()
    : `${sourcePath}-${Date.now()}-${Math.random().toString(36).slice(2)}`;
}

export async function importPresetQueues(
  res: PresetImportResult,
  params: ImportPresetQueuesParams
): Promise<ImportedPresetQueues | null> {
  const {
    inspection,
    getLatestInspection = () => inspection,
    isCancelled,
    scanners,
    prevOutputPath,
    createId = defaultCreateId,
  } = params;

  const p = res.preset;
  const isMissing = (kind: MissingPresetPath["kind"], targetPath: string) =>
    res.missingPaths.some(
      (m) =>
        m.kind === kind && m.path.toLowerCase() === targetPath.toLowerCase()
    );

  const seenFam = new Set<string>();
  const removeFamilies: string[] = [];
  for (const entry of p.apps.removePackages) {
    const fam = (
      typeof entry === "string" ? entry : entry.packageFamilyName
    ).trim();
    if (fam && !seenFam.has(fam.toLowerCase())) {
      seenFam.add(fam.toLowerCase());
      removeFamilies.push(fam);
    }
  }

  const seenPkg = new Set<string>();
  const addPackages = p.apps.addPackages.filter((pkg) => {
    const key = pkg.packagePath.trim().toLowerCase();
    if (!key || seenPkg.has(key)) return false;
    seenPkg.add(key);
    return true;
  });

  const resolvedSxs =
    p.features.defaultSxsPath ??
    p.features.enable.find((e) => Boolean(e.customSxsPath))?.customSxsPath ??
    p.features.capabilitiesAdd.find((c) => Boolean(c.customSxsPath))
      ?.customSxsPath ??
    null;

  const featureOverrides: Record<
    string,
    { enableAll: boolean; limitAccess?: boolean; customSxsPath: string | null }
  > = Object.create(null);
  for (const f of p.features.enable) {
    if (!UNSAFE_KEYS.has(f.name)) {
      featureOverrides[f.name] = {
        enableAll: f.enableAll,
        limitAccess: f.limitAccess ?? true,
        customSxsPath: f.customSxsPath ?? resolvedSxs,
      };
    }
  }

  const capabilityOverrides: Record<
    string,
    { limitAccess: boolean; customSxsPath: string | null }
  > = Object.create(null);
  for (const c of p.features.capabilitiesAdd) {
    if (!UNSAFE_KEYS.has(c.name)) {
      capabilityOverrides[c.name] = {
        limitAccess: c.limitAccess,
        customSxsPath: c.customSxsPath ?? resolvedSxs,
      };
    }
  }

  const scanWarnings: PresetScanWarning[] = [];

  const loadedUpdates = await mapWithConcurrency(
    p.updates.items,
    4,
    isCancelled,
    async (u): Promise<UpdateQueueItem> => {
      if (!isMissing("updateItem", u.path)) {
        try {
          return await scanners.scanUpdatePath(u.path);
        } catch (err) {
          if (!isCancelled()) {
            scanWarnings.push({
              kind: "updateItem",
              path: u.path,
              error: toBackendError(err),
            });
          }
        }
      }
      return {
        path: u.path,
        isDirectory: u.isDirectory,
        kind: u.isDirectory
          ? "folder"
          : u.path.toLowerCase().endsWith(".cab")
          ? "cab"
          : "msu",
        packageCount: 0,
        totalBytes: 0,
      };
    }
  );
  if (isCancelled()) return null;

  const latestInspectionBeforeDrivers = getLatestInspection();
  const canIsoNow = latestInspectionBeforeDrivers?.sourceKind === "iso";
  const clampedTarget =
    p.output.target === "iso" && canIsoNow ? "iso" : "image";

  const loadedDrivers = await mapWithConcurrency(
    p.drivers.items,
    4,
    isCancelled,
    async (d): Promise<DriverQueueItem> => {
      const inferDir =
        d.isDirectory ?? !d.path.toLowerCase().endsWith(".inf");
      let scan: DriverScanResult | null = null;
      if (!isMissing("driverItem", d.path)) {
        try {
          scan = await scanners.scanDriverFolder(d.path);
        } catch (err) {
          scan = null;
          if (!isCancelled()) {
            scanWarnings.push({
              kind: "driverItem",
              path: d.path,
              error: toBackendError(err),
            });
          }
        }
      }
      return {
        path: d.path,
        isDirectory: scan ? scan.isDirectory : inferDir,
        infCount: scan?.infCount ?? 0,
        sampleInfs: scan?.sampleInfs ?? [],
        totalBytes: scan?.totalBytes ?? 0,
        recurse: d.recurse,
        forceUnsigned: d.forceUnsigned,
        injectToInstallWim: d.injectToInstallWim,
        injectToBootWim:
          clampedTarget === "iso" &&
          Boolean(latestInspectionBeforeDrivers?.hasBootWim)
            ? d.injectToBootWim
            : false,
      };
    }
  );
  if (isCancelled()) return null;

  const loadedRegs = await mapWithConcurrency(
    p.registry.regFiles,
    4,
    isCancelled,
    async (r): Promise<RegQueueItem> => {
      const missingReg = isMissing("regFile", r.path);
      let preview: RegFilePreview | null = null;
      let readError: ApiErrorPayload | null = null;
      if (!missingReg) {
        try {
          preview = await scanners.previewRegFile(r.path);
        } catch (err) {
          const rawErr = toBackendError(err);
          if (!isCancelled()) {
            scanWarnings.push({
              kind: "regFile",
              path: r.path,
              error: rawErr,
            });
          }
          readError =
            typeof rawErr === "string"
              ? { code: "unknown", raw: rawErr }
              : rawErr;
          preview = null;
        }
      }
      return {
        path: r.path,
        enabled: r.enabled,
        missingFile: missingReg,
        preview: preview ?? {
          path: r.path,
          valid: false,
          totalSet: 0,
          totalDelete: 0,
          affectedHives: [],
          operations: [],
          warnings: [],
          errors: readError ? [readError] : [],
        },
      };
    }
  );
  if (isCancelled()) return null;

  const loadedFiles = await mapWithConcurrency(
    p.files?.items ?? [],
    4,
    isCancelled,
    async (f, idx): Promise<FileQueueItem> => {
      let scan: FileScanResult | null = null;
      if (!isMissing("customFile", f.sourcePath)) {
        try {
          scan = await scanners.scanCustomFilePath(f.sourcePath);
        } catch (err) {
          scan = null;
          if (!isCancelled()) {
            scanWarnings.push({
              kind: "customFile",
              path: f.sourcePath,
              error: toBackendError(err),
            });
          }
        }
      }
      return {
        id: createId(f.sourcePath, idx),
        sourcePath: f.sourcePath,
        isDirectory: scan ? scan.isDirectory : f.isDirectory,
        fileCount: scan?.fileCount ?? 0,
        totalBytes: scan?.totalBytes ?? 0,
        target: f.target,
        destinationPath: f.destinationPath,
        conflictPolicy: f.conflictPolicy,
      };
    }
  );
  if (isCancelled()) return null;

  const latestInspection = getLatestInspection();
  const latestCanIso = latestInspection?.sourceKind === "iso";
  const finalTarget =
    p.output.target === "iso" && latestCanIso ? "iso" : "image";

  const seenSvc = new Set<string>();
  const serviceChanges: ServiceStartChange[] = [];
  for (const ch of p.services?.changes ?? []) {
    const cleanName = ch.name?.trim();
    if (!cleanName) continue;
    const key = cleanName.toLowerCase();
    if (seenSvc.has(key)) continue;
    seenSvc.add(key);
    serviceChanges.push({ name: cleanName, startType: ch.startType });
  }

  let nextOutPath = prevOutputPath;
  if (nextOutPath) {
    const ext = finalTarget === "iso" ? "iso" : p.output.installFormat;
    nextOutPath = nextOutPath.replace(/\.(iso|wim|esd)$/i, `.${ext}`);
  }

  return {
    queues: {
      appsQueue: {
        removeFamilies,
        addPackages,
      },
      featuresQueue: {
        enableFeatures: p.features.enable.map((f) => f.name),
        disableFeatures: p.features.disable,
        addCapabilities: p.features.capabilitiesAdd.map((c) => c.name),
        removeCapabilities: p.features.capabilitiesRemove,
        enableAll: p.features.enable[0]?.enableAll ?? true,
        limitAccess:
          p.features.capabilitiesAdd[0]?.limitAccess ??
          p.features.enable[0]?.limitAccess ??
          true,
        customSxsPath: resolvedSxs,
        featureOverrides,
        capabilityOverrides,
      },
      servicesQueue: { changes: serviceChanges },
      updatesQueue: {
        items: loadedUpdates,
        runComponentCleanup: p.updates.runComponentCleanup,
        cleanupResetBase: p.updates.cleanupResetBase,
      },
      driversQueue: {
        items: loadedDrivers.map((d) => ({
          ...d,
          injectToBootWim:
            finalTarget === "iso" && Boolean(latestInspection?.hasBootWim)
              ? d.injectToBootWim
              : false,
        })),
        removePublishedNames: Array.from(
          new Set(
            (p.drivers.removePublishedNames ?? [])
              .map((n) => n.trim())
              .filter(Boolean)
          )
        ),
      },
      registryQueue: { regFiles: loadedRegs },
      filesQueue: { items: loadedFiles },
      postSetupQueue: {
        items: (p.postSetup?.items ?? []).map((item, idx) => ({
          ...item,
          id:
            item.id && item.id.trim()
              ? item.id
              : `${item.kind}-${idx}-${Date.now()}`,
        })),
        firstLogonMode:
          finalTarget === "iso" &&
          p.postSetup?.firstLogonMode === "autounattend"
            ? "autounattend"
            : "runOnce",
        cleanupTempFiles: p.postSetup?.cleanupTempFiles ?? true,
        waitForNetwork: p.postSetup?.waitForNetwork ?? true,
      },
      output: {
        target: finalTarget,
        installFormat: p.output.installFormat,
        outputPath: nextOutPath,
        autounattendPath: p.output.autounattendPath,
        addGenericEiCfg: p.output.addGenericEiCfg,
        uefiNoPrompt: p.output.uefiNoPrompt,
        volumeLabel: p.output.volumeLabel,
      },
    },
    missingPaths: res.missingPaths,
    scanWarnings,
  };
}
