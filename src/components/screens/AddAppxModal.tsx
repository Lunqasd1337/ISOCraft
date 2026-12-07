import { useCallback, useEffect, useId, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import { AlertTriangle, FolderOpen, Plus, Trash2, X } from "lucide-react";
import { FluentModal, useAnimatedModalClose } from "../FluentModal";
import { AlertBanner } from "../ui/AlertBanner";
import { FluentButton } from "../ui/FluentButton";
import { FluentSelect } from "../ui/FluentSelect";
import { localizeApiError, toBackendError } from "../../utils/backendErrors";
import { getBaseName } from "../../utils/destinationValidation";
import type {
  AddAppxRequest,
  BackendErrorValue,
  DependencyScanResult,
  SkippedDependency,
  StubOption,
} from "../../types/studio";

interface AddAppxModalProps {
  onAdd: (req: AddAppxRequest) => void;
  onClose: () => void;
}

export function AddAppxModal({ onAdd, onClose }: AddAppxModalProps) {
  const { t } = useTranslation();
  const [packagePath, setPackagePath] = useState("");
  const [dependencyPaths, setDependencyPaths] = useState<string[]>([]);
  const [skippedDeps, setSkippedDeps] = useState<SkippedDependency[]>([]);
  const [scanningDeps, setScanningDeps] = useState(false);
  const [scanError, setScanError] = useState<BackendErrorValue | null>(null);
  const [skipLicense, setSkipLicense] = useState(true);
  const [licensePath, setLicensePath] = useState("");
  const [stubOption, setStubOption] = useState<StubOption>("None");
  const [regionAll, setRegionAll] = useState(true);
  const [stubMenuOpen, setStubMenuOpen] = useState(false);
  const mountedRef = useRef(true);
  const packageInputId = useId();
  const licenseInputId = useId();
  const stubSelectId = useId();

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const handleBeforeEscape = useCallback(() => stubMenuOpen, [stubMenuOpen]);

  const { isClosing, requestClose } = useAnimatedModalClose(onClose, {
    locked: scanningDeps,
    onBeforeEscape: handleBeforeEscape,
  });

  const handleBrowsePackage = async () => {
    if (scanningDeps) return;
    setScanError(null);
    try {
      const selected = await open({
        multiple: false,
        filters: [
          {
            name: t("dialogs.appxPackages"),
            extensions: ["appx", "appxbundle", "msix", "msixbundle"],
          },
        ],
      });
      if (!mountedRef.current) return;
      if (typeof selected === "string" && selected.trim()) {
        setPackagePath(selected);
      }
    } catch (err) {
      if (mountedRef.current) {
        setScanError(toBackendError(err));
      }
    }
  };

  const scanAndMergeDeps = async (rawPaths: string[]) => {
    if (rawPaths.length === 0 || scanningDeps) return;
    setScanError(null);
    setScanningDeps(true);
    try {
      const scan = await invoke<DependencyScanResult>("scan_appx_dependencies", {
        paths: rawPaths,
      });
      if (!mountedRef.current) return;
      setDependencyPaths((prev) =>
        Array.from(new Set([...prev, ...scan.compatible])).sort()
      );
      if (scan.skippedIncompatible.length > 0) {
        setSkippedDeps(scan.skippedIncompatible);
      }
    } catch (err) {
      if (mountedRef.current) {
        setScanError(toBackendError(err));
      }
    } finally {
      if (mountedRef.current) {
        setScanningDeps(false);
      }
    }
  };

  const handleAddDepFiles = async () => {
    if (scanningDeps) return;
    try {
      const selected = await open({
        multiple: true,
        filters: [
          {
            name: t("dialogs.appxDeps"),
            extensions: ["appx", "appxbundle", "msix", "msixbundle"],
          },
        ],
      });
      if (!mountedRef.current) return;
      if (Array.isArray(selected) && selected.length > 0) {
        await scanAndMergeDeps(selected);
      }
    } catch (err) {
      if (mountedRef.current) {
        setScanError(toBackendError(err));
      }
    }
  };

  const handleAddDepFolder = async () => {
    if (scanningDeps) return;
    try {
      const selected = await open({
        directory: true,
        multiple: false,
      });
      if (!mountedRef.current) return;
      if (typeof selected === "string" && selected.trim()) {
        await scanAndMergeDeps([selected]);
      }
    } catch (err) {
      if (mountedRef.current) {
        setScanError(toBackendError(err));
      }
    }
  };

  const handleBrowseLicense = async () => {
    if (scanningDeps) return;
    try {
      const selected = await open({
        multiple: false,
        filters: [{ name: t("dialogs.licenseXml"), extensions: ["xml"] }],
      });
      if (!mountedRef.current) return;
      if (typeof selected === "string" && selected.trim()) {
        setLicensePath(selected);
      }
    } catch (err) {
      if (mountedRef.current) {
        setScanError(toBackendError(err));
      }
    }
  };

  const handleSubmit = () => {
    if (!packagePath.trim() || scanningDeps) return;
    onAdd({
      packagePath: packagePath.trim(),
      dependencyPaths,
      licensePath: !skipLicense && licensePath.trim() ? licensePath.trim() : null,
      skipLicense,
      regionAll,
      stubOption,
    });
    requestClose();
  };

  const canSubmit =
    !scanningDeps &&
    packagePath.trim().length > 0 &&
    (skipLicense || licensePath.trim().length > 0);

  return (
    <FluentModal
      isClosing={isClosing}
      onRequestClose={requestClose}
      ariaLabel={t("screens.apps.modal.title")}
      maxWidthClass="max-w-[600px]"
      panelClassName="flex flex-col max-h-[85vh]"
    >
      <div className="px-5 py-4 border-b border-border-subtle flex items-center justify-between">
        <h2 className="text-[15.5px] font-semibold text-text-primary">
          {t("screens.apps.modal.title")}
        </h2>
        <button
          type="button"
          disabled={scanningDeps}
          onClick={requestClose}
          aria-label={t("modals.closeAria")}
          className="w-7 h-7 rounded-md flex items-center justify-center text-text-secondary hover:text-text-primary hover:bg-subtle transition-fluent motion-safe:active:scale-[0.95] disabled:opacity-40 disabled:active:scale-100"
        >
          <X className="w-4 h-4" strokeWidth={1.75} />
        </button>
      </div>

      <div className="p-5 space-y-4 overflow-y-auto">
        {/* Package file */}
        <div className="space-y-1.5">
          <label
            htmlFor={packageInputId}
            className="block text-[12.5px] font-semibold text-text-primary"
          >
            {t("screens.apps.modal.packageLabel")}
          </label>
          <div className="flex items-center gap-2">
            <input
              id={packageInputId}
              type="text"
              value={packagePath}
              placeholder={t("screens.apps.modal.packagePlaceholder")}
              onChange={(e) => setPackagePath(e.target.value)}
              className="flex-1 px-3 py-1.5 rounded-md bg-canvas border border-border-subtle text-[12.5px] font-mono text-text-primary transition-colors duration-150 focus:outline-none focus:border-accent focus-visible:ring-2 focus-visible:ring-accent/30"
            />
            <FluentButton
              variant="secondary"
              size="sm"
              icon={FolderOpen}
              disabled={scanningDeps}
              onClick={() => void handleBrowsePackage()}
            >
              {t("screens.apps.modal.browse")}
            </FluentButton>
          </div>
        </div>

        {/* Dependencies */}
        <div className="space-y-2">
          <div className="flex items-center justify-between gap-2">
            <span className="text-[12.5px] font-semibold text-text-primary">
              {t("screens.apps.modal.depsLabel")}
            </span>
            <div className="flex items-center gap-1.5">
              <FluentButton
                variant="secondary"
                size="xs"
                icon={Plus}
                loading={scanningDeps}
                onClick={() => void handleAddDepFiles()}
              >
                {t("screens.apps.modal.addDepFiles")}
              </FluentButton>
              <FluentButton
                variant="secondary"
                size="xs"
                icon={FolderOpen}
                loading={scanningDeps}
                onClick={() => void handleAddDepFolder()}
              >
                {t("screens.apps.modal.addDepFolder")}
              </FluentButton>
            </div>
          </div>

          {dependencyPaths.length === 0 ? (
            <div className="px-3 py-2.5 rounded-md bg-subtle border border-border-subtle text-[12px] text-text-secondary">
              {t("screens.apps.modal.noDeps")}
            </div>
          ) : (
            <div className="max-h-28 overflow-y-auto rounded-md border border-border-subtle divide-y divide-border-subtle">
              {dependencyPaths.map((dep) => (
                <div
                  key={dep}
                  className="flex items-center justify-between gap-2 px-3 py-1.5 text-[12px] font-mono text-text-primary"
                >
                  <span className="truncate">{dep}</span>
                  <button
                    type="button"
                    aria-label={t("screens.apps.removeFromQueue")}
                    onClick={() =>
                      setDependencyPaths((prev) => prev.filter((p) => p !== dep))
                    }
                    className="text-text-secondary hover:text-status-danger shrink-0"
                  >
                    <Trash2 className="w-3.5 h-3.5" strokeWidth={1.6} />
                  </button>
                </div>
              ))}
            </div>
          )}

          {skippedDeps.length > 0 && (
            <div className="animate-fluent-item px-3 py-2 rounded-md bg-status-warning-bg text-status-warning text-[12px] space-y-1">
              <div className="flex items-center gap-1.5 font-semibold">
                <AlertTriangle className="w-3.5 h-3.5 shrink-0" strokeWidth={1.75} />
                <span>
                  {t("screens.apps.modal.skippedDepsWarning", {
                    count: skippedDeps.length,
                  })}
                </span>
              </div>
              <div className="font-mono text-[11px] opacity-90 truncate">
                {skippedDeps
                  .map((s) => `${getBaseName(s.path) || s.path} (${s.detectedArch})`)
                  .join(", ")}
              </div>
            </div>
          )}

          {scanError && (
            <AlertBanner
              variant="danger"
              onDismiss={() => setScanError(null)}
              className="px-3 py-2 text-[12px]"
            >
              {t("screens.apps.modal.scanError", {
                error: localizeApiError(scanError, t),
              })}
            </AlertBanner>
          )}
        </div>

        {/* License */}
        <div className="space-y-2">
          <span className="block text-[12.5px] font-semibold text-text-primary">
            {t("screens.apps.modal.licenseLabel")}
          </span>
          <div
            role="radiogroup"
            aria-label={t("screens.apps.modal.licenseLabel")}
            className="flex items-center gap-4 text-[12.5px]"
          >
            <label className="flex items-center gap-2 cursor-pointer">
              <input
                type="radio"
                name="appx-license-mode"
                checked={skipLicense}
                onChange={() => setSkipLicense(true)}
                className="accent-accent"
              />
              <span>{t("screens.apps.modal.skipLicense")}</span>
            </label>
            <label className="flex items-center gap-2 cursor-pointer">
              <input
                type="radio"
                name="appx-license-mode"
                checked={!skipLicense}
                onChange={() => setSkipLicense(false)}
                className="accent-accent"
              />
              <span>{t("screens.apps.modal.useLicenseFile")}</span>
            </label>
          </div>
          {!skipLicense && (
            <div className="animate-fluent-item flex items-center gap-2">
              <input
                id={licenseInputId}
                type="text"
                value={licensePath}
                aria-label={t("screens.apps.modal.licensePlaceholder")}
                placeholder={t("screens.apps.modal.licensePlaceholder")}
                onChange={(e) => setLicensePath(e.target.value)}
                className="flex-1 px-3 py-1.5 rounded-md bg-canvas border border-border-subtle text-[12.5px] font-mono text-text-primary transition-colors duration-150 focus:outline-none focus:border-accent focus-visible:ring-2 focus-visible:ring-accent/30"
              />
              <FluentButton
                variant="secondary"
                size="sm"
                disabled={scanningDeps}
                onClick={() => void handleBrowseLicense()}
              >
                {t("screens.apps.modal.browse")}
              </FluentButton>
            </div>
          )}
        </div>

        {/* Stub & Region */}
        <div className="grid grid-cols-1 sm:grid-cols-2 gap-4 items-center">
          <div className="space-y-1">
            <label
              htmlFor={stubSelectId}
              className="block text-[12.5px] font-semibold text-text-primary"
            >
              {t("screens.apps.modal.stubLabel")}
            </label>
            <FluentSelect<StubOption>
              id={stubSelectId}
              value={stubOption}
              onChange={setStubOption}
              ariaLabel={t("screens.apps.modal.stubLabel")}
              onOpenChange={setStubMenuOpen}
              options={[
                { value: "None", label: t("screens.apps.modal.stubNone") },
                { value: "UseStub", label: t("screens.apps.modal.stubUseStub") },
                {
                  value: "UsePreference",
                  label: t("screens.apps.modal.stubUsePreference"),
                },
              ]}
            />
          </div>

          <label className="flex items-center gap-2 text-[12.5px] text-text-primary cursor-pointer pt-4">
            <input
              type="checkbox"
              checked={regionAll}
              onChange={(e) => setRegionAll(e.target.checked)}
              className="accent-accent"
            />
            <span>{t("screens.apps.modal.regionAll")}</span>
          </label>
        </div>
      </div>

      <div className="px-5 py-3.5 border-t border-border-subtle bg-sidebar flex items-center justify-end gap-2">
        <FluentButton
          variant="secondary"
          size="sm"
          disabled={scanningDeps}
          onClick={requestClose}
        >
          {t("screens.apps.cancel")}
        </FluentButton>
        <FluentButton
          variant="primary"
          size="sm"
          disabled={!canSubmit}
          onClick={handleSubmit}
        >
          {t("screens.apps.modal.add")}
        </FluentButton>
      </div>
    </FluentModal>
  );
}
