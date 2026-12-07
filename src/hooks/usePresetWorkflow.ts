import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type Dispatch,
  type SetStateAction,
} from "react";
import { invoke } from "@tauri-apps/api/core";
import { open, save } from "@tauri-apps/plugin-dialog";
import { useTranslation } from "react-i18next";
import { toBackendError } from "../utils/backendErrors";
import type { QueuesSnapshot } from "../utils/buildPlan";
import { serializeStudioPreset } from "../utils/presetSerializer";
import {
  importPresetQueues,
  type PresetScanWarning,
} from "../utils/presetImporter";
import {
  applyRemoveMissingPath,
  pruneResolvedMissingPaths,
  relinkAppsQueue,
  relinkDriversQueue,
  relinkFeaturesSxs,
  relinkFilesQueue,
  relinkPostSetupQueue,
  relinkRegistryQueue,
  relinkUpdatesQueue,
  updateMissingPathsAfterRelink,
} from "../utils/presetRelinker";
import type {
  AppsQueueState,
  BackendErrorValue,
  DriverScanResult,
  DriversQueueState,
  FeaturesQueueState,
  FileScanResult,
  FilesQueueState,
  ImageCatalog,
  ImageInspectionResult,
  MissingPresetPath,
  OutputOptions,
  PostSetupFileScanResult,
  PostSetupQueueState,
  PresetImportResult,
  RegFilePreview,
  RegistryQueueState,
  ServicesQueueState,
  UpdateScanInfo,
  UpdatesQueueState,
} from "../types/studio";

export type PresetBannerState =
  | {
      ok: true;
      kind: "saved" | "loaded";
      path: string;
      scanWarnings?: PresetScanWarning[];
    }
  | {
      ok: true;
      kind: "loadedWithMissing";
      path: string;
      count: number;
      scanWarnings?: PresetScanWarning[];
    }
  | { ok: false; kind: "error"; error: BackendErrorValue };

interface UsePresetWorkflowParams {
  inspection: ImageInspectionResult | null;
  selectedIndex: number | null;
  catalog: ImageCatalog | null;
  isBusy?: boolean;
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
}

export function usePresetWorkflow({
  inspection,
  selectedIndex,
  catalog,
  isBusy = false,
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
}: UsePresetWorkflowParams) {
  const { t } = useTranslation();
  const [missingPresetPaths, setMissingPresetPaths] = useState<
    MissingPresetPath[]
  >([]);
  const [presetBanner, setPresetBanner] = useState<PresetBannerState | null>(
    null
  );
  const [presetLoading, setPresetLoading] = useState(false);
  const presetLoadingRef = useRef(false);
  const presetSeqRef = useRef(0);

  const inspectionRef = useRef(inspection);
  inspectionRef.current = inspection;
  const selectedIndexRef = useRef(selectedIndex);
  selectedIndexRef.current = selectedIndex;
  const catalogRef = useRef(catalog);
  catalogRef.current = catalog;
  const isBusyRef = useRef(isBusy);
  isBusyRef.current = isBusy;

  const queuesRef = useRef<QueuesSnapshot>({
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
  queuesRef.current = {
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

  useEffect(() => {
    setMissingPresetPaths((prev) =>
      pruneResolvedMissingPaths(prev, {
        appsQueue,
        featuresQueue,
        updatesQueue,
        driversQueue,
        registryQueue,
        filesQueue,
        postSetupQueue,
        autounattendPath: output.autounattendPath,
      })
    );
  }, [
    appsQueue,
    featuresQueue,
    updatesQueue,
    driversQueue,
    registryQueue,
    filesQueue,
    postSetupQueue,
    output.autounattendPath,
  ]);

  const dismissPresetBanner = useCallback(() => {
    setPresetBanner(null);
  }, []);

  const resetPresetState = useCallback(() => {
    presetSeqRef.current += 1;
    presetLoadingRef.current = false;
    setPresetLoading(false);
    setMissingPresetPaths([]);
    setPresetBanner(null);
  }, []);

  const handleSavePreset = useCallback(async () => {
    if (
      !inspectionRef.current ||
      selectedIndexRef.current === null ||
      isBusyRef.current ||
      presetLoadingRef.current
    ) {
      return;
    }

    const seq = ++presetSeqRef.current;
    presetLoadingRef.current = true;
    setPresetLoading(true);
    setPresetBanner(null);

    try {
      const picked = await save({
        defaultPath: "isocraft-preset.json",
        filters: [{ name: t("dialogs.jsonPreset"), extensions: ["json"] }],
      });
      if (seq !== presetSeqRef.current) return;
      const chosen =
        typeof picked === "string" && picked.trim() ? picked : null;
      if (!chosen) return;

      const latestInspection = inspectionRef.current;
      const latestSelectedIndex = selectedIndexRef.current;
      if (!latestInspection || latestSelectedIndex === null) return;
      const latestEdition =
        latestInspection.editions.find(
          (e) => e.index === latestSelectedIndex
        ) ?? null;

      const preset = serializeStudioPreset({
        queues: queuesRef.current,
        inspection: latestInspection,
        selectedEdition: latestEdition,
        catalog: catalogRef.current,
      });

      const savedPath = await invoke<string>("export_preset", {
        path: chosen,
        preset,
      });
      if (seq !== presetSeqRef.current) return;
      setPresetBanner({
        ok: true,
        kind: "saved",
        path: savedPath,
      });
    } catch (err) {
      if (seq === presetSeqRef.current) {
        setPresetBanner({
          ok: false,
          kind: "error",
          error: toBackendError(err),
        });
      }
    } finally {
      if (seq === presetSeqRef.current) {
        presetLoadingRef.current = false;
        setPresetLoading(false);
      }
    }
  }, [t]);

  const handleLoadPreset = useCallback(async () => {
    if (isBusyRef.current || presetLoadingRef.current) return;

    const seq = ++presetSeqRef.current;
    presetLoadingRef.current = true;
    setPresetLoading(true);
    setPresetBanner(null);

    try {
      const picked = await open({
        multiple: false,
        filters: [{ name: t("dialogs.jsonPreset"), extensions: ["json"] }],
      });
      if (seq !== presetSeqRef.current) return;
      const chosen =
        typeof picked === "string" && picked.trim() ? picked : null;
      if (!chosen) return;

      const res = await invoke<PresetImportResult>("import_preset", {
        path: chosen,
      });
      if (seq !== presetSeqRef.current) return;

      const imported = await importPresetQueues(res, {
        inspection: inspectionRef.current,
        getLatestInspection: () => inspectionRef.current,
        isCancelled: () => seq !== presetSeqRef.current,
        prevOutputPath: queuesRef.current.output.outputPath,
        scanners: {
          scanUpdatePath: (path) =>
            invoke<UpdateScanInfo>("scan_update_path", { path }),
          scanDriverFolder: (path) =>
            invoke<DriverScanResult>("scan_driver_folder", { path }),
          previewRegFile: (path) =>
            invoke<RegFilePreview>("preview_reg_file", { path }),
          scanCustomFilePath: (path) =>
            invoke<FileScanResult>("scan_custom_file_path", { path }),
        },
      });
      if (!imported || seq !== presetSeqRef.current) return;

      setAppsQueue(imported.queues.appsQueue);
      setFeaturesQueue(imported.queues.featuresQueue);
      setServicesQueue(imported.queues.servicesQueue);
      setUpdatesQueue(imported.queues.updatesQueue);
      setDriversQueue(imported.queues.driversQueue);
      setRegistryQueue(imported.queues.registryQueue);
      setFilesQueue(imported.queues.filesQueue);
      setPostSetupQueue(imported.queues.postSetupQueue);
      setOutput(imported.queues.output);

      setMissingPresetPaths(imported.missingPaths);
      setPresetBanner(
        imported.missingPaths.length > 0
          ? {
              ok: true,
              kind: "loadedWithMissing",
              path: chosen,
              count: imported.missingPaths.length,
              scanWarnings: imported.scanWarnings,
            }
          : {
              ok: true,
              kind: "loaded",
              path: chosen,
              scanWarnings: imported.scanWarnings,
            }
      );
    } catch (err) {
      if (seq === presetSeqRef.current) {
        setPresetBanner({
          ok: false,
          kind: "error",
          error: toBackendError(err),
        });
      }
    } finally {
      if (seq === presetSeqRef.current) {
        presetLoadingRef.current = false;
        setPresetLoading(false);
      }
    }
  }, [
    setAppsQueue,
    setDriversQueue,
    setFeaturesQueue,
    setFilesQueue,
    setOutput,
    setPostSetupQueue,
    setRegistryQueue,
    setServicesQueue,
    setUpdatesQueue,
    t,
  ]);

  const handleRelinkMissingPath = useCallback(
    async (missing: MissingPresetPath) => {
      if (isBusyRef.current || presetLoadingRef.current) return;

      let filters: { name: string; extensions: string[] }[] | undefined;
      if (!missing.expectedDirectory) {
        switch (missing.kind) {
          case "appxPackage":
          case "appxDependency":
            filters = [
              {
                name: t("dialogs.appxPackages"),
                extensions: ["appx", "appxbundle", "msix", "msixbundle"],
              },
            ];
            break;
          case "appxLicense":
          case "autounattendXml":
            filters = [{ name: t("dialogs.xmlFiles"), extensions: ["xml"] }];
            break;
          case "updateItem":
            filters = [
              { name: t("dialogs.windowsUpdates"), extensions: ["msu", "cab"] },
            ];
            break;
          case "driverItem":
            filters = [{ name: t("dialogs.driverInf"), extensions: ["inf"] }];
            break;
          case "regFile":
            filters = [
              { name: t("dialogs.registryFiles"), extensions: ["reg"] },
            ];
            break;
          case "postSetupFile":
            filters = [
              {
                name: t("dialogs.postSetupFiles"),
                extensions: ["exe", "msi", "ps1", "cmd", "bat"],
              },
            ];
            break;
          default:
            filters = undefined;
        }
      }

      const seq = ++presetSeqRef.current;
      presetLoadingRef.current = true;
      setPresetLoading(true);
      setPresetBanner(null);

      try {
        const pickedRaw = await open({
          directory: missing.expectedDirectory,
          multiple: false,
          filters,
        });
        if (seq !== presetSeqRef.current) return;
        const picked =
          typeof pickedRaw === "string" && pickedRaw.trim() ? pickedRaw : null;
        if (!picked) return;

        switch (missing.kind) {
          case "appxPackage":
          case "appxDependency":
          case "appxLicense":
            setAppsQueue((prev) => relinkAppsQueue(prev, missing, picked));
            break;
          case "featuresSxs":
            setFeaturesQueue((prev) =>
              relinkFeaturesSxs(prev, missing.path, picked)
            );
            break;
          case "updateItem": {
            const info = await invoke<UpdateScanInfo>("scan_update_path", {
              path: picked,
            });
            if (seq !== presetSeqRef.current) return;
            setUpdatesQueue((prev) =>
              relinkUpdatesQueue(prev, missing.path, info)
            );
            break;
          }
          case "driverItem": {
            const scan = await invoke<DriverScanResult>("scan_driver_folder", {
              path: picked,
            });
            if (seq !== presetSeqRef.current) return;
            setDriversQueue((prev) =>
              relinkDriversQueue(prev, missing.path, scan)
            );
            break;
          }
          case "regFile": {
            const preview = await invoke<RegFilePreview>("preview_reg_file", {
              path: picked,
            });
            if (seq !== presetSeqRef.current) return;
            setRegistryQueue((prev) =>
              relinkRegistryQueue(prev, missing.path, preview)
            );
            break;
          }
          case "customFile": {
            const scan = await invoke<FileScanResult>(
              "scan_custom_file_path",
              {
                path: picked,
              }
            );
            if (seq !== presetSeqRef.current) return;
            setFilesQueue((prev) =>
              relinkFilesQueue(prev, missing.path, scan)
            );
            break;
          }
          case "postSetupFile": {
            const scan = await invoke<PostSetupFileScanResult>(
              "scan_post_setup_file",
              {
                path: picked,
              }
            );
            if (seq !== presetSeqRef.current) return;
            setPostSetupQueue((prev) =>
              relinkPostSetupQueue(prev, missing.path, scan)
            );
            break;
          }
          case "autounattendXml":
            setOutput((prev) => ({ ...prev, autounattendPath: picked }));
            break;
        }

        setMissingPresetPaths((prev) =>
          updateMissingPathsAfterRelink(prev, missing, picked)
        );
      } catch (err) {
        if (seq === presetSeqRef.current) {
          setPresetBanner({
            ok: false,
            kind: "error",
            error: toBackendError(err),
          });
        }
      } finally {
        if (seq === presetSeqRef.current) {
          presetLoadingRef.current = false;
          setPresetLoading(false);
        }
      }
    },
    [
      setAppsQueue,
      setDriversQueue,
      setFeaturesQueue,
      setFilesQueue,
      setOutput,
      setPostSetupQueue,
      setRegistryQueue,
      setUpdatesQueue,
      t,
    ]
  );

  const handleRemoveMissingPath = useCallback(
    (missing: MissingPresetPath) => {
      const q = queuesRef.current;
      const patch = applyRemoveMissingPath(missing, {
        appsQueue: q.appsQueue,
        featuresQueue: q.featuresQueue,
        updatesQueue: q.updatesQueue,
        driversQueue: q.driversQueue,
        registryQueue: q.registryQueue,
        filesQueue: q.filesQueue,
        postSetupQueue: q.postSetupQueue,
        output: q.output,
        missingPresetPaths,
      });

      if (patch.appsQueue) setAppsQueue(patch.appsQueue);
      if (patch.featuresQueue) setFeaturesQueue(patch.featuresQueue);
      if (patch.updatesQueue) setUpdatesQueue(patch.updatesQueue);
      if (patch.driversQueue) setDriversQueue(patch.driversQueue);
      if (patch.registryQueue) setRegistryQueue(patch.registryQueue);
      if (patch.filesQueue) setFilesQueue(patch.filesQueue);
      if (patch.postSetupQueue) setPostSetupQueue(patch.postSetupQueue);
      if (patch.output) setOutput(patch.output);
      if (patch.missingPresetPaths) {
        setMissingPresetPaths(patch.missingPresetPaths);
      }
    },
    [
      missingPresetPaths,
      setAppsQueue,
      setDriversQueue,
      setFeaturesQueue,
      setFilesQueue,
      setOutput,
      setPostSetupQueue,
      setRegistryQueue,
      setUpdatesQueue,
    ]
  );

  return {
    missingPresetPaths,
    presetBanner,
    presetLoading,
    dismissPresetBanner,
    resetPresetState,
    handleSavePreset,
    handleLoadPreset,
    handleRelinkMissingPath,
    handleRemoveMissingPath,
  };
}
