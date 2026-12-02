import type { TFunction } from "i18next";
import i18n from "../i18n";
import type {
  ApiErrorParam,
  ApiErrorPayload,
  BackendErrorValue,
} from "../types/studio";

const ERROR_CODE_TO_I18N_KEY: ReadonlyMap<string, string> = new Map<string, string>([
  ["operationCancelled", "backendErrors.operationCancelled"],
  ["anotherImageOpRunning", "backendErrors.anotherImageOpRunning"],
  ["anotherImageOrDownloadRunning", "backendErrors.anotherImageOrDownloadRunning"],
  ["anotherBuildRunning", "backendErrors.anotherBuildRunning"],
  ["cannotRecoverWhileBusy", "backendErrors.cannotRecoverWhileBusy"],
  ["cannotClearCacheWhileBusy", "backendErrors.cannotClearCacheWhileBusy"],
  ["cannotClearStorageDirtyWorkspace", "backendErrors.cannotClearStorageDirtyWorkspace"],
  ["cannotUpdateDirtyWorkspace", "backendErrors.cannotUpdateDirtyWorkspace"],
  ["buildDirtyWorkspace", "backendErrors.buildDirtyWorkspace"],
  ["cannotChangeWorkspaceWhileBusy", "backendErrors.cannotChangeWorkspaceWhileBusy"],
  ["cancelTimeout", "backendErrors.cancelTimeout"],
  ["noAppUpdateAvailable", "backendErrors.noAppUpdateAvailable"],
  ["explorerNotFound", "backendErrors.explorerNotFound"],
  ["settingsLockPoisoned", "backendErrors.settingsLockPoisoned"],
  ["unsupportedExternalUrl", "backendErrors.unsupportedExternalUrl"],
  ["failedOpenBrowser", "backendErrors.failedOpenBrowser"],
  ["failedSpawnProcess", "backendErrors.failedSpawnProcess"],
  ["failedWaitProcess", "backendErrors.failedWaitProcess"],
  ["invalidEditionIndex", "backendErrors.invalidEditionIndex"],
  ["sourcePathEmpty", "backendErrors.sourcePathEmpty"],
  ["outputPathEmpty", "backendErrors.outputPathEmpty"],
  ["outputInsideSessionCurrent", "backendErrors.outputInsideSessionCurrent"],
  ["outputOverwritesSource", "backendErrors.outputOverwritesSource"],
  ["workspaceDirEmpty", "backendErrors.workspaceDirEmpty"],
  ["workspaceSymlinkNotAllowed", "backendErrors.workspaceSymlinkNotAllowed"],
  ["workspaceDirInvalid", "backendErrors.workspaceDirInvalid"],
  ["appxPathEmpty", "backendErrors.appxPathEmpty"],
  ["appxPackageNotFound", "backendErrors.appxPackageNotFound"],
  ["appxPackageInvalid", "backendErrors.appxPackageInvalid"],
  ["appxDependencyNotFound", "backendErrors.appxDependencyNotFound"],
  ["appxDependencyInvalid", "backendErrors.appxDependencyInvalid"],
  ["appxLicenseNotFound", "backendErrors.appxLicenseNotFound"],
  ["appxLicenseInvalid", "backendErrors.appxLicenseInvalid"],
  ["dismNotFound", "backendErrors.dismNotFound"],
  ["pnputilNotFound", "backendErrors.pnputilNotFound"],
  ["wimlibMissing", "backendErrors.wimlibMissing"],
  ["isoRequiresIsoSource", "backendErrors.isoRequiresIsoSource"],
  ["noIsoBuilderAvailable", "backendErrors.noIsoBuilderAvailable"],
  ["bootWimNotFound", "backendErrors.bootWimNotFound"],
  ["failedCreateSessionDir", "backendErrors.failedCreateSessionDir"],
  ["imageFileNotFound", "backendErrors.imageFileNotFound"],
  ["sourceSymlinkUnsupported", "backendErrors.sourceSymlinkUnsupported"],
  ["symlinkOverwriteBlocked", "backendErrors.symlinkOverwriteBlocked"],
  ["outputIsDirectory", "backendErrors.outputIsDirectory"],
  ["invalidAutounattend", "backendErrors.invalidAutounattend"],
  ["symlinkNotAllowed", "backendErrors.symlinkNotAllowed"],
  ["fileTooLarge", "backendErrors.fileTooLarge"],
  ["blockedUntrustedRedirect", "backendErrors.blockedUntrustedRedirect"],
  ["regSyntaxErrors", "backendErrors.regSyntaxErrors"],
  ["updaterInitFailed", "backendErrors.updaterInitFailed"],
  ["updaterCheckFailed", "backendErrors.updaterCheckFailed"],
  ["noImageIndices", "backendErrors.noImageIndices"],
  ["failedParseWimXml", "backendErrors.failedParseWimXml"],
  ["failedRunWimlib", "backendErrors.failedRunWimlib"],
  ["driverPathNotFound", "backendErrors.driverPathNotFound"],
  ["driverSymlinkUnsupported", "backendErrors.driverSymlinkUnsupported"],
  ["driverUnsupportedFile", "backendErrors.driverUnsupportedFile"],
  ["driverReadFolderFailed", "backendErrors.driverReadFolderFailed"],
  ["driverNoInfFound", "backendErrors.driverNoInfFound"],
  ["driverInvalidPublishedName", "backendErrors.driverInvalidPublishedName"],
  ["driverExportNoneSelected", "backendErrors.driverExportNoneSelected"],
  ["driverExportDestEmpty", "backendErrors.driverExportDestEmpty"],
  ["driverExportAllFailed", "backendErrors.driverExportAllFailed"],
  ["driverExportUncNotAllowed", "backendErrors.driverExportUncNotAllowed"],
  ["driverExportNotAbsolute", "backendErrors.driverExportNotAbsolute"],
  ["driverExportSymlinkUnsupported", "backendErrors.driverExportSymlinkUnsupported"],
  ["driverExportIsFile", "backendErrors.driverExportIsFile"],
  ["driverExportInsideSession", "backendErrors.driverExportInsideSession"],
  ["driverExportDriveRoot", "backendErrors.driverExportDriveRoot"],
  ["driverExportWindowsDir", "backendErrors.driverExportWindowsDir"],
  ["updatePathNotFound", "backendErrors.updatePathNotFound"],
  ["updateSymlinkUnsupported", "backendErrors.updateSymlinkUnsupported"],
  ["updateUnsupportedFile", "backendErrors.updateUnsupportedFile"],
  ["updateReadFolderFailed", "backendErrors.updateReadFolderFailed"],
  ["updateNoPackagesFound", "backendErrors.updateNoPackagesFound"],
  ["dismHintCheckpoint", "backendErrors.dismHintCheckpoint"],
  ["dismHintNotApplicable", "backendErrors.dismHintNotApplicable"],
  ["dismHintSsuRequired", "backendErrors.dismHintSsuRequired"],
  ["dismHintPendingCbs", "backendErrors.dismHintPendingCbs"],
  ["catalogQueryEmpty", "backendErrors.catalogQueryEmpty"],
  ["catalogSearchFailed", "backendErrors.catalogSearchFailed"],
  ["catalogResolveLinksFailed", "backendErrors.catalogResolveLinksFailed"],
  ["catalogNoLinksReturned", "backendErrors.catalogNoLinksReturned"],
  ["fileUncNotAllowed", "backendErrors.fileUncNotAllowed"],
  ["fileDriveLetterNotAllowed", "backendErrors.fileDriveLetterNotAllowed"],
  ["fileInvalidChar", "backendErrors.fileInvalidChar"],
  ["fileEmptySegment", "backendErrors.fileEmptySegment"],
  ["fileInvalidSegment", "backendErrors.fileInvalidSegment"],
  ["fileNonRelativeComponent", "backendErrors.fileNonRelativeComponent"],
  ["fileProtectedSystemHive", "backendErrors.fileProtectedSystemHive"],
  ["fileProtectedDefaultUserHive", "backendErrors.fileProtectedDefaultUserHive"],
  ["fileProtectedIsoFile", "backendErrors.fileProtectedIsoFile"],
  ["fileProtectedIsoSwm", "backendErrors.fileProtectedIsoSwm"],
  ["filePathEmpty", "backendErrors.filePathEmpty"],
  ["filePathNotFound", "backendErrors.filePathNotFound"],
  ["fileInspectFailed", "backendErrors.fileInspectFailed"],
  ["fileReadFolderFailed", "backendErrors.fileReadFolderFailed"],
  ["presetReadFailed", "backendErrors.presetReadFailed"],
  ["presetInvalidJson", "backendErrors.presetInvalidJson"],
  ["presetUnsupportedSchema", "backendErrors.presetUnsupportedSchema"],
  ["presetCreateDirFailed", "backendErrors.presetCreateDirFailed"],
  ["presetSerializeFailed", "backendErrors.presetSerializeFailed"],
  ["presetWriteFailed", "backendErrors.presetWriteFailed"],
  ["settingsCreateDirFailed", "backendErrors.settingsCreateDirFailed"],
  ["settingsInitWorkspaceFailed", "backendErrors.settingsInitWorkspaceFailed"],
  ["settingsSerializeFailed", "backendErrors.settingsSerializeFailed"],
  ["settingsWriteFailed", "backendErrors.settingsWriteFailed"],
  ["diagCreateDirFailed", "backendErrors.diagCreateDirFailed"],
  ["diagWriteFailed", "backendErrors.diagWriteFailed"],
  ["oscdimgUntrusted", "backendErrors.oscdimgUntrusted"],
  ["uncPathNotAllowedFor", "backendErrors.uncPathNotAllowedFor"],
  ["uncPathNotAllowed", "backendErrors.uncPathNotAllowed"],
  ["inputInsideSessionCurrent", "backendErrors.inputInsideSessionCurrent"],
  ["dirNotFound", "backendErrors.dirNotFound"],
  ["regularDirRequired", "backendErrors.regularDirRequired"],
  ["unsafeDownloadsDir", "backendErrors.unsafeDownloadsDir"],
  ["updateAuthenticodeFailed", "backendErrors.updateAuthenticodeFailed"],
  ["redirectMissingLocation", "backendErrors.redirectMissingLocation"],
  ["tooManyRedirects", "backendErrors.tooManyRedirects"],
  ["postSetupWingetEmpty", "backendErrors.postSetupWingetEmpty"],
  ["postSetupWingetInvalid", "backendErrors.postSetupWingetInvalid"],
  ["postSetupArgsUnsafe", "backendErrors.postSetupArgsUnsafe"],
  ["postSetupPathEmpty", "backendErrors.postSetupPathEmpty"],
  ["postSetupWingetPhase", "backendErrors.postSetupWingetPhase"],
  ["postSetupAutounattendRequiresIso", "backendErrors.postSetupAutounattendRequiresIso"],
  ["postSetupFileNotFound", "backendErrors.postSetupFileNotFound"],
  ["postSetupSymlinkUnsupported", "backendErrors.postSetupSymlinkUnsupported"],
  ["postSetupNotRegularFile", "backendErrors.postSetupNotRegularFile"],
  ["postSetupUnsupportedFile", "backendErrors.postSetupUnsupportedFile"],
  ["curlNotFound", "backendErrors.curlNotFound"],
  ["tarNotFound", "backendErrors.tarNotFound"],
  ["winsqliteNotFound", "backendErrors.winsqliteNotFound"],
  ["wingetIndexDownloadFailed", "backendErrors.wingetIndexDownloadFailed"],
  ["msstoreSearchFailed", "backendErrors.msstoreSearchFailed"],
  ["serviceInvalidName", "backendErrors.serviceInvalidName"],
  ["serviceDuplicateEntry", "backendErrors.serviceDuplicateEntry"],
  ["serviceCriticalLocked", "backendErrors.serviceCriticalLocked"],
  ["xmlReadFailed", "xmlErrors.readFailed"],
  ["xmlExpectedUnattendRoot", "xmlErrors.expectedUnattendRoot"],
  ["xmlMismatchedClosingTag", "xmlErrors.mismatchedClosingTag"],
  ["xmlUnexpectedClosingTag", "xmlErrors.unexpectedClosingTag"],
  ["xmlInvalidSyntax", "xmlErrors.invalidSyntax"],
  ["xmlUnclosedElements", "xmlErrors.unclosedElements"],
  ["xmlNoRootElement", "xmlErrors.noRootElement"],
  ["regLinePrefix", "regMessages.linePrefix"],
  ["regEmptyOrNoHeader", "regMessages.emptyOrNoHeader"],
  ["regMissingHeader", "regMessages.missingHeader"],
  ["regUnclosedSection", "regMessages.unclosedSection"],
  ["regSkippedUnsupportedRoot", "regMessages.skippedUnsupportedRoot"],
  ["regKeyContainsNul", "regMessages.keyContainsNul"],
  ["regEmptyKeyPath", "regMessages.emptyKeyPath"],
  ["regValueOutsideSection", "regMessages.valueOutsideSection"],
  ["regExpectedEqualsAfterAt", "regMessages.expectedEqualsAfterAt"],
  ["regExpectedEqualsAfterName", "regMessages.expectedEqualsAfterName"],
  ["regInvalidEntry", "regMessages.invalidEntry"],
  ["regValueNameContainsNul", "regMessages.valueNameContainsNul"],
  ["regDanglingEscape", "regMessages.danglingEscape"],
  ["regExpectedOpeningQuote", "regMessages.expectedOpeningQuote"],
  ["regInvalidHexByte", "regMessages.invalidHexByte"],
  ["regUnexpectedTrailingChars", "regMessages.unexpectedTrailingChars"],
  ["regInvalidDwordHex", "regMessages.invalidDwordHex"],
  ["regInvalidHexType", "regMessages.invalidHexType"],
  ["regExpandSzOddBytes", "regMessages.expandSzOddBytes"],
  ["regSzOddBytes", "regMessages.szOddBytes"],
  ["regDwordByteCount", "regMessages.dwordByteCount"],
  ["regMultiSzOddBytes", "regMessages.multiSzOddBytes"],
  ["regQwordByteCount", "regMessages.qwordByteCount"],
  ["regUnsupportedValueSyntax", "regMessages.unsupportedValueSyntax"],
  ["regLinkNotAllowed", "regMessages.regLinkNotAllowed"],
  ["regProtectedRootDelete", "regMessages.protectedRootDelete"],
  ["regFailedReadFile", "regMessages.failedReadFile"],
  ["regPreviewTruncated", "regMessages.previewTruncated"],
]);

type DynamicTranslate = (key: string, options?: Record<string, unknown>) => string;

const defaultT: TFunction = ((key: string, options?: Record<string, unknown>) =>
  (i18n.t as unknown as DynamicTranslate)(key, options)) as unknown as TFunction;

export function isApiErrorPayload(value: unknown): value is ApiErrorPayload {
  return (
    typeof value === "object" &&
    value !== null &&
    !Array.isArray(value) &&
    typeof (value as ApiErrorPayload).code === "string" &&
    typeof (value as ApiErrorPayload).raw === "string"
  );
}

export function toBackendError(err: unknown): BackendErrorValue {
  if (isApiErrorPayload(err)) {
    return err;
  }
  if (typeof err === "string") {
    return err;
  }
  if (err instanceof Error) {
    return err.message;
  }
  return String(err);
}

function formatParamValue(val: ApiErrorParam, t: TFunction): string {
  if (typeof val === "string") {
    return val;
  }
  if (typeof val === "number") {
    return String(val);
  }
  if (Array.isArray(val)) {
    return val.map((item) => localizeApiError(item, t)).join("; ");
  }
  if (isApiErrorPayload(val)) {
    return localizeApiError(val, t);
  }
  return String(val);
}

export function localizeApiError(err: unknown, t: TFunction = defaultT): string {
  if (!isApiErrorPayload(err)) {
    if (typeof err === "string") {
      return err;
    }
    if (err instanceof Error) {
      return err.message;
    }
    return String(err ?? "");
  }

  const callT = t as unknown as DynamicTranslate;
  const i18nKey = ERROR_CODE_TO_I18N_KEY.get(err.code);
  let mainMessage: string;

  if (!i18nKey || err.code === "unknown") {
    mainMessage = err.raw;
  } else {
    const formattedParams: Record<string, string> = Object.create(null);
    if (err.params) {
      for (const [k, v] of Object.entries(err.params)) {
        if (k === "__proto__" || k === "constructor" || k === "prototype") {
          continue;
        }
        const formatted = formatParamValue(v, t);
        formattedParams[k] = formatted;
        // `regSyntaxErrors` stores the nested list under `errors` while the i18n template uses `{{details}}`.
        if (k === "errors" && err.params.details === undefined) {
          formattedParams.details = formatted;
        }
      }
    }
    mainMessage = callT(i18nKey, {
      ...formattedParams,
      interpolation: { escapeValue: false },
    });
  }

  if (err.hint) {
    const hintKey = ERROR_CODE_TO_I18N_KEY.get(err.hint);
    if (hintKey) {
      const hintText = callT(hintKey, { interpolation: { escapeValue: false } });
      const withPrefix = callT("backendErrors.hintPrefix", {
        hint: hintText,
        interpolation: { escapeValue: false },
      });
      return `${mainMessage}\n${withPrefix}`;
    }
  }

  return mainMessage;
}
