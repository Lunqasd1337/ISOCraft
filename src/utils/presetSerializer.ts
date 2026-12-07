import {
  buildPlanFromQueues,
  type QueuesSnapshot,
} from "./buildPlan";
import type {
  ImageCatalog,
  ImageInspectionResult,
  StudioPreset,
  WimEditionInfo,
} from "../types/studio";

export interface SerializeStudioPresetParams {
  queues: QueuesSnapshot;
  inspection: ImageInspectionResult | null;
  selectedEdition: WimEditionInfo | null;
  catalog: ImageCatalog | null;
  createdAt?: string;
}

export function serializeStudioPreset({
  queues,
  inspection,
  selectedEdition,
  catalog,
  createdAt = new Date().toISOString(),
}: SerializeStudioPresetParams): StudioPreset {
  const familyDisplayMap = new Map(
    catalog?.appxPackages.map((p) => [
      p.packageFamilyName.toLowerCase(),
      p.displayName,
    ]) ?? []
  );

  const plan = buildPlanFromQueues(queues, {
    hasBootWim: Boolean(inspection?.hasBootWim),
    filterIsoRootFiles: false,
  });

  return {
    schemaVersion: "1.0",
    meta: {
      name: selectedEdition
        ? `ISOCraft - ${selectedEdition.name}`
        : "ISOCraft Preset",
      description: "",
      createdAt,
      targetArch: "x64",
      targetEditionHint: selectedEdition?.name ?? null,
    },
    apps: {
      removePackages: queues.appsQueue.removeFamilies.map((fam) => ({
        packageFamilyName: fam,
        displayNameHint: familyDisplayMap.get(fam.toLowerCase()) ?? null,
      })),
      addPackages: queues.appsQueue.addPackages,
    },
    ...plan,
    output: {
      target: queues.output.target,
      installFormat: queues.output.installFormat,
      autounattendPath: queues.output.autounattendPath,
      addGenericEiCfg: queues.output.addGenericEiCfg,
      uefiNoPrompt: queues.output.uefiNoPrompt,
      volumeLabel: queues.output.volumeLabel,
    },
  };
}
