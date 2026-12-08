export type SectionId =
  | "image"
  | "apps"
  | "features"
  | "services"
  | "updates"
  | "drivers"
  | "registry"
  | "files"
  | "postSetup"
  | "build";

export type AppTheme = "light" | "dark" | "system";
export type AppLanguage = "ru" | "en";

export type ToolSource =
  | "system"
  | "bundled"
  | "adk"
  | "settings"
  | "path"
  | "missing";

export interface ToolStatus {
  found: boolean;
  path: string | null;
  source: ToolSource;
}

export interface EnvironmentStatus {
  isAdmin: boolean;
  dism: ToolStatus;
  wimlib: ToolStatus;
  xorriso: ToolStatus;
  oscdimg: ToolStatus;
  workspaceDir: string;
  freeSpaceBytes: number;
  freeSpaceGb: number;
  lowSpaceWarning: boolean;
  hasDirtyWorkspace: boolean;
  dirtyMountsCount: number;
  dirtyHivesCount: number;
  dirtyWorkspaceDetails: string | null;
}

export interface AppSettings {
  workspaceDir: string;
  oscdimgPath: string | null;
  theme: AppTheme;
  language: AppLanguage | "auto";
  windowWidth?: number | null;
  windowHeight?: number | null;
  windowMaximized?: boolean | null;
}

export interface WorkspaceStorageStats {
  cacheBytes: number;
  cacheFiles: number;
  downloadsBytes: number;
  downloadsFiles: number;
}

export type LogLevel = "info" | "warn" | "error";

export interface LogEntry {
  id: number;
  timestamp: string;
  level: LogLevel;
  message: string;
}

export type SourceKind = "iso" | "wim" | "esd";

export interface WimEditionInfo {
  index: number;
  name: string;
  description: string;
  editionId: string;
  installationType: string;
  architecture: string;
  version: string;
  buildNumber: number;
  totalBytes: number;
  languages: string[];
  isSupported: boolean;
  rejectionReason: string | null;
}

export interface ImageInspectionResult {
  sourcePath: string;
  sourceKind: SourceKind;
  installFileFormat: string;
  hasBootWim: boolean;
  hasSxs: boolean;
  totalSizeBytes: number;
  editions: WimEditionInfo[];
  isValidWin11ClientX64: boolean;
  blockingReason: string | null;
}

export interface ProvisionedAppxInfo {
  displayName: string;
  packageName: string;
  packageFamilyName: string;
  version: string;
  publisherId: string;
  isProtected: boolean;
  protectionReason: string | null;
}

export type StubOption = "None" | "UseStub" | "UsePreference";

export interface AddAppxRequest {
  packagePath: string;
  dependencyPaths: string[];
  licensePath: string | null;
  skipLicense: boolean;
  regionAll: boolean;
  stubOption: StubOption;
}

export interface SkippedDependency {
  path: string;
  detectedArch: string;
}

export interface DependencyScanResult {
  compatible: string[];
  skippedIncompatible: SkippedDependency[];
}

export interface WindowsFeatureInfo {
  name: string;
  state: string;
}

export interface WindowsCapabilityInfo {
  name: string;
  state: string;
}

export type ServiceStartType =
  | "automatic"
  | "delayedAuto"
  | "manual"
  | "disabled";

export type ServiceRiskLevel = "safe" | "medium" | "high" | "critical";

export type ServiceCategory =
  | "core"
  | "security"
  | "network"
  | "updates"
  | "telemetry"
  | "devices"
  | "gaming"
  | "enterprise"
  | "other";

export interface WindowsServiceInfo {
  name: string;
  displayName: string;
  description: string;
  startType: ServiceStartType;
  serviceType: number;
  isPerUserTemplate: boolean;
  hasTriggerStart: boolean;
  group: string;
  dependsOn: string[];
  requiredBy: string[];
  riskLevel: ServiceRiskLevel;
  category: ServiceCategory;
  isLockedCritical: boolean;
  protectionReason: string | null;
}

export interface ServiceStartChange {
  name: string;
  startType: ServiceStartType;
}

export interface ServicesQueueState {
  changes: ServiceStartChange[];
}

export interface ImageCatalog {
  sourcePath: string;
  editionIndex: number;
  fromCache: boolean;
  appxPackages: ProvisionedAppxInfo[];
  features: WindowsFeatureInfo[];
  capabilities: WindowsCapabilityInfo[];
  drivers: InstalledDriverInfo[];
  services?: WindowsServiceInfo[];
}

export interface FeatureEnableItem {
  name: string;
  enableAll: boolean;
  limitAccess?: boolean;
  customSxsPath: string | null;
}

export interface CapabilityAddItem {
  name: string;
  limitAccess: boolean;
  customSxsPath: string | null;
}

export interface AppsQueueState {
  removeFamilies: string[];
  addPackages: AddAppxRequest[];
}

export interface FeaturesQueueState {
  enableFeatures: string[];
  disableFeatures: string[];
  addCapabilities: string[];
  removeCapabilities: string[];
  enableAll: boolean;
  limitAccess: boolean;
  customSxsPath: string | null;
  featureOverrides?: Record<
    string,
    { enableAll: boolean; limitAccess?: boolean; customSxsPath: string | null }
  >;
  capabilityOverrides?: Record<string, { limitAccess: boolean; customSxsPath: string | null }>;
}

export type UpdateKind = "msu" | "cab" | "folder";

export interface UpdateScanInfo {
  path: string;
  isDirectory: boolean;
  kind: UpdateKind;
  packageCount: number;
  totalBytes: number;
}

export type UpdateQueueItem = UpdateScanInfo;

export interface UpdatesQueueState {
  items: UpdateQueueItem[];
  runComponentCleanup: boolean;
  cleanupResetBase: boolean;
}

export interface CatalogUpdateEntry {
  updateId: string;
  title: string;
  kb: string | null;
  products: string;
  classification: string;
  lastUpdated: string;
  version: string;
  sizeText: string;
  sizeBytes: number;
}

export interface CatalogDownloadProgress {
  updateId: string;
  fileName: string;
  fileIndex: number;
  totalFiles: number;
  downloadedBytes: number;
  totalBytes: number;
  percent: number;
}

export interface CatalogDownloadResult {
  updateId: string;
  targetDir: string;
  downloadedFiles: UpdateScanInfo[];
}

export interface DriverScanResult {
  path: string;
  isDirectory: boolean;
  infCount: number;
  sampleInfs: string[];
  totalBytes: number;
}

export type DriverCategory =
  | "storage"
  | "network"
  | "display"
  | "audio"
  | "usb"
  | "bluetooth"
  | "input"
  | "other";

export interface InstalledDriverInfo {
  publishedName: string;
  originalFileName: string;
  className: string;
  category: DriverCategory;
  providerName: string;
  date: string;
  version: string;
  bootCritical: boolean;
}

export interface HostDriverExportRequest {
  publishedNames: string[];
  exportAll: boolean;
  destinationDir: string;
  autoSplitStorage: boolean;
}

export interface DriverExportProgress {
  current: number;
  total: number;
  driverName: string;
}

export interface HostDriverExportResult {
  destinationDir: string;
  exportedCount: number;
  failed: string[];
  storageScan: DriverScanResult | null;
  otherScan: DriverScanResult | null;
  combinedScan: DriverScanResult | null;
}

export interface DriverQueueItem {
  path: string;
  isDirectory: boolean;
  infCount: number;
  sampleInfs: string[];
  totalBytes: number;
  recurse: boolean;
  forceUnsigned: boolean;
  injectToInstallWim: boolean;
  injectToBootWim: boolean;
}

export interface DriversQueueState {
  items: DriverQueueItem[];
  removePublishedNames: string[];
}

export type OfflineHive =
  | "software"
  | "system"
  | "default"
  | "defaultUser"
  | "security"
  | "sam";

export type RegOperationKind =
  | "create_key"
  | "delete_key"
  | "set_value"
  | "delete_value";

export interface RegPreviewOperation {
  line: number;
  kind: RegOperationKind;
  hive: OfflineHive;
  hiveDisplay: string;
  targetPath: string;
  valueName: string | null;
  valueType: string | null;
  valuePreview: string | null;
  usesCurrentControlSet: boolean;
}

export type ApiErrorParam =
  | string
  | number
  | ApiErrorPayload
  | ApiErrorPayload[];

export interface ApiErrorPayload {
  code: string;
  raw: string;
  params?: Record<string, ApiErrorParam>;
  hint?: string | null;
}

export type BackendErrorValue = ApiErrorPayload | string;

export interface RegFilePreview {
  path: string;
  valid: boolean;
  totalSet: number;
  totalDelete: number;
  affectedHives: string[];
  operations: RegPreviewOperation[];
  warnings: ApiErrorPayload[];
  errors: ApiErrorPayload[];
}

export interface RegQueueItem {
  path: string;
  enabled: boolean;
  preview: RegFilePreview;
  missingFile?: boolean;
}

export interface RegistryQueueState {
  regFiles: RegQueueItem[];
}

export type FileTarget = "installWim" | "isoRoot";
export type ConflictPolicy = "overwrite" | "skip";

export interface FileScanResult {
  path: string;
  isDirectory: boolean;
  fileCount: number;
  totalBytes: number;
}

export interface FileQueueItem {
  id: string;
  sourcePath: string;
  isDirectory: boolean;
  fileCount: number;
  totalBytes: number;
  target: FileTarget;
  destinationPath: string;
  conflictPolicy: ConflictPolicy;
}

export interface FilesQueueState {
  items: FileQueueItem[];
}

export type PostSetupPhase = "beforeLogon" | "firstLogon";
export type FirstLogonMode = "runOnce" | "autounattend";
export type PostSetupItemKind = "installer" | "script" | "winget";
export type WingetScope = "default" | "machine" | "user";
export type WingetSource = "winget" | "msstore";

export interface WingetSearchEntry {
  id: string;
  name: string;
  version: string;
  publisher: string | null;
  moniker: string | null;
  source: WingetSource;
}

export interface WingetSearchResponse {
  items: WingetSearchEntry[];
  source: WingetSource;
  indexUpdatedAt: string | null;
  fromCache: boolean;
}

export interface PostSetupItem {
  id: string;
  kind: PostSetupItemKind;
  phase: PostSetupPhase;
  enabled: boolean;
  sourcePath: string | null;
  args: string;
  wingetId: string | null;
  displayName: string | null;
  wingetSource: WingetSource;
  wingetScope: WingetScope;
}

export interface PostSetupQueueState {
  items: PostSetupItem[];
  firstLogonMode: FirstLogonMode;
  cleanupTempFiles: boolean;
  waitForNetwork: boolean;
  elevateFirstLogon: boolean;
}

export interface PostSetupFileScanResult {
  path: string;
  fileName: string;
  kind: "installer" | "script";
  extension: string;
  sizeBytes: number;
  suggestedArgs: string;
}

export interface PostSetupPreview {
  setupCompleteSnippet: string | null;
  beforeLogonCmd: string | null;
  firstLogonCmd: string | null;
  firstLogonPs1: string | null;
  runOnceRegEntry: string | null;
  autounattendSnippet: string | null;
}

export interface AutounattendValidation {
  valid: boolean;
  rootElement: string | null;
  passes: string[];
  error: ApiErrorPayload | null;
}

export type OutputTarget = "iso" | "image";
export type InstallOutputFormat = "wim" | "esd";

export interface OutputOptions {
  target: OutputTarget;
  installFormat: InstallOutputFormat;
  outputPath: string;
  autounattendPath: string | null;
  addGenericEiCfg: boolean;
  uefiNoPrompt: boolean;
  volumeLabel: string;
}

export interface BuildProgressEvent {
  step: number;
  totalSteps: number;
  phaseKey: string;
  percent: number;
  message: string;
}

export interface PresetMeta {
  name: string;
  description: string;
  createdAt: string;
  targetArch: string;
  targetEditionHint: string | null;
}

export type PresetRemoveAppx =
  | {
      packageFamilyName: string;
      displayNameHint?: string | null;
    }
  | string;

export interface PresetDriverItem {
  path: string;
  isDirectory?: boolean;
  recurse: boolean;
  forceUnsigned: boolean;
  injectToInstallWim: boolean;
  injectToBootWim: boolean;
}

export interface PresetOutput {
  target: OutputTarget;
  installFormat: InstallOutputFormat;
  autounattendPath: string | null;
  addGenericEiCfg: boolean;
  uefiNoPrompt: boolean;
  volumeLabel: string;
}

export interface StudioPreset {
  schemaVersion: string;
  meta: PresetMeta;
  apps: {
    removePackages: PresetRemoveAppx[];
    addPackages: AddAppxRequest[];
  };
  features: {
    enable: FeatureEnableItem[];
    disable: string[];
    capabilitiesAdd: CapabilityAddItem[];
    capabilitiesRemove: string[];
    defaultSxsPath: string | null;
  };
  services?: ServicesQueueState;
  updates: {
    items: { path: string; isDirectory: boolean }[];
    runComponentCleanup: boolean;
    cleanupResetBase: boolean;
  };
  drivers: {
    items: PresetDriverItem[];
    removePublishedNames?: string[];
  };
  registry: {
    regFiles: { path: string; enabled: boolean }[];
  };
  files?: {
    items: {
      sourcePath: string;
      isDirectory: boolean;
      target: FileTarget;
      destinationPath: string;
      conflictPolicy: ConflictPolicy;
    }[];
  };
  postSetup?: PostSetupQueueState;
  output: PresetOutput;
}

export type MissingPathKind =
  | "appxPackage"
  | "appxDependency"
  | "appxLicense"
  | "featuresSxs"
  | "updateItem"
  | "driverItem"
  | "regFile"
  | "customFile"
  | "postSetupFile"
  | "autounattendXml";

export interface MissingPresetPath {
  id: string;
  kind: MissingPathKind;
  expectedDirectory: boolean;
  path: string;
  parentPath: string | null;
}

export interface PresetImportResult {
  preset: StudioPreset;
  missingPaths: MissingPresetPath[];
}

export type BuildResultState =
  | { ok: true; path: string }
  | { ok: false; error: BackendErrorValue };

export interface AppUpdateInfo {
  version: string;
  date: string | null;
  body: string | null;
}

export interface AppUpdateProgress {
  event: "started" | "progress" | "finished";
  downloadedBytes: number;
  totalBytes: number | null;
  percent: number | null;
}

export interface BuildConfig {
  sourcePath: string;
  sourceKind: SourceKind;
  selectedIndex: number;
  target: OutputTarget;
  installFormat: InstallOutputFormat;
  outputPath: string;
  autounattendPath: string | null;
  addGenericEiCfg: boolean;
  uefiNoPrompt: boolean;
  volumeLabel: string;
  apps: AppsQueueState;
  features: {
    enable: FeatureEnableItem[];
    disable: string[];
    capabilitiesAdd: CapabilityAddItem[];
    capabilitiesRemove: string[];
    defaultSxsPath: string | null;
  };
  services: ServicesQueueState;
  updates: {
    items: { path: string; isDirectory: boolean }[];
    runComponentCleanup: boolean;
    cleanupResetBase: boolean;
  };
  drivers: {
    items: {
      path: string;
      isDirectory: boolean;
      recurse: boolean;
      forceUnsigned: boolean;
      injectToInstallWim: boolean;
      injectToBootWim: boolean;
    }[];
    removePublishedNames: string[];
  };
  registry: {
    regFiles: { path: string; enabled: boolean }[];
  };
  files: {
    items: {
      sourcePath: string;
      isDirectory: boolean;
      target: FileTarget;
      destinationPath: string;
      conflictPolicy: ConflictPolicy;
    }[];
  };
  postSetup: PostSetupQueueState;
}
