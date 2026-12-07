use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

/// Typed, machine-readable error codes shared across `isocraft-core`, Tauri IPC commands,
/// and the TypeScript frontend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ErrorCode {
    Unknown,
    OperationCancelled,
    AnotherImageOpRunning,
    AnotherImageOrDownloadRunning,
    AnotherBuildRunning,
    CannotRecoverWhileBusy,
    CannotClearCacheWhileBusy,
    CannotClearStorageDirtyWorkspace,
    CannotUpdateDirtyWorkspace,
    BuildDirtyWorkspace,
    CannotChangeWorkspaceWhileBusy,
    CancelTimeout,
    NoAppUpdateAvailable,
    ExplorerNotFound,
    SettingsLockPoisoned,
    UnsupportedExternalUrl,
    FailedOpenBrowser,
    FailedSpawnProcess,
    FailedWaitProcess,
    InvalidEditionIndex,
    SourcePathEmpty,
    OutputPathEmpty,
    OutputInsideSessionCurrent,
    OutputOverwritesSource,
    WorkspaceDirEmpty,
    WorkspaceSymlinkNotAllowed,
    WorkspaceDirInvalid,
    AppxPathEmpty,
    AppxPackageNotFound,
    AppxPackageInvalid,
    AppxDependencyNotFound,
    AppxDependencyInvalid,
    AppxLicenseNotFound,
    AppxLicenseInvalid,
    DismNotFound,
    PnputilNotFound,
    WimlibMissing,
    IsoRequiresIsoSource,
    NoIsoBuilderAvailable,
    BootWimNotFound,
    FailedCreateSessionDir,
    ImageFileNotFound,
    SourceSymlinkUnsupported,
    SymlinkOverwriteBlocked,
    OutputIsDirectory,
    InvalidAutounattend,
    SymlinkNotAllowed,
    FileTooLarge,
    BlockedUntrustedRedirect,
    RegSyntaxErrors,
    UpdaterInitFailed,
    UpdaterCheckFailed,
    NoImageIndices,
    FailedParseWimXml,
    FailedRunWimlib,
    DriverPathNotFound,
    DriverSymlinkUnsupported,
    DriverUnsupportedFile,
    DriverReadFolderFailed,
    DriverNoInfFound,
    DriverInvalidPublishedName,
    DriverExportNoneSelected,
    DriverExportDestEmpty,
    DriverExportAllFailed,
    DriverExportUncNotAllowed,
    DriverExportNotAbsolute,
    DriverExportSymlinkUnsupported,
    DriverExportIsFile,
    DriverExportInsideSession,
    DriverExportDriveRoot,
    DriverExportWindowsDir,
    UpdatePathNotFound,
    UpdateSymlinkUnsupported,
    UpdateUnsupportedFile,
    UpdateReadFolderFailed,
    UpdateNoPackagesFound,
    DismHintCheckpoint,
    DismHintNotApplicable,
    DismHintSsuRequired,
    DismHintPendingCbs,
    CatalogQueryEmpty,
    CatalogSearchFailed,
    CatalogResolveLinksFailed,
    CatalogNoLinksReturned,
    FileUncNotAllowed,
    FileDriveLetterNotAllowed,
    FileInvalidChar,
    FileEmptySegment,
    FileInvalidSegment,
    FileNonRelativeComponent,
    FileProtectedSystemHive,
    FileProtectedDefaultUserHive,
    FileProtectedIsoFile,
    FileProtectedIsoSwm,
    FilePathEmpty,
    FilePathNotFound,
    FileInspectFailed,
    FileReadFolderFailed,
    PresetReadFailed,
    PresetInvalidJson,
    PresetUnsupportedSchema,
    PresetCreateDirFailed,
    PresetSerializeFailed,
    PresetWriteFailed,
    SettingsCreateDirFailed,
    SettingsInitWorkspaceFailed,
    SettingsSerializeFailed,
    SettingsWriteFailed,
    DiagCreateDirFailed,
    DiagWriteFailed,
    OscdimgUntrusted,
    UncPathNotAllowedFor,
    UncPathNotAllowed,
    InputInsideSessionCurrent,
    DirNotFound,
    RegularDirRequired,
    UnsafeDownloadsDir,
    UpdateAuthenticodeFailed,
    RedirectMissingLocation,
    TooManyRedirects,
    PostSetupWingetEmpty,
    PostSetupWingetInvalid,
    PostSetupArgsUnsafe,
    PostSetupPathEmpty,
    PostSetupWingetPhase,
    PostSetupAutounattendRequiresIso,
    PostSetupFileNotFound,
    PostSetupSymlinkUnsupported,
    PostSetupNotRegularFile,
    PostSetupUnsupportedFile,
    CurlNotFound,
    TarNotFound,
    WinsqliteNotFound,
    WingetIndexDownloadFailed,
    MsstoreSearchFailed,
    ServiceInvalidName,
    ServiceDuplicateEntry,
    ServiceCriticalLocked,

    // XML validation errors (`xmlErrors.*`)
    XmlReadFailed,
    XmlExpectedUnattendRoot,
    XmlMismatchedClosingTag,
    XmlUnexpectedClosingTag,
    XmlInvalidSyntax,
    XmlUnclosedElements,
    XmlNoRootElement,

    // Registry `.reg` parser messages (`regMessages.*`)
    RegLinePrefix,
    RegEmptyOrNoHeader,
    RegMissingHeader,
    RegUnclosedSection,
    RegSkippedUnsupportedRoot,
    RegKeyContainsNul,
    RegEmptyKeyPath,
    RegValueOutsideSection,
    RegExpectedEqualsAfterAt,
    RegExpectedEqualsAfterName,
    RegInvalidEntry,
    RegValueNameContainsNul,
    RegDanglingEscape,
    RegExpectedOpeningQuote,
    RegInvalidHexByte,
    RegUnexpectedTrailingChars,
    RegInvalidDwordHex,
    RegInvalidHexType,
    RegExpandSzOddBytes,
    RegSzOddBytes,
    RegDwordByteCount,
    RegMultiSzOddBytes,
    RegQwordByteCount,
    RegUnsupportedValueSyntax,
    RegLinkNotAllowed,
    RegProtectedRootDelete,
    RegFailedReadFile,
    RegPreviewTruncated,
}

impl ErrorCode {
    /// Returns the canonical English description for DISM update hints when `self` is a `DismHint*` code.
    pub fn dism_hint_english(self) -> Option<&'static str> {
        match self {
            Self::DismHintCheckpoint => Some(
                "Windows 11 24H2+ Checkpoint Cumulative Update prerequisite missing (0x800f0993 / 0x80073712): place the baseline Checkpoint .msu and target cumulative .msu in the same folder or queue them together so DISM can resolve the update chain.",
            ),
            Self::DismHintNotApplicable => Some(
                "Update package is not applicable to this Windows 11 image (0x800f081e): verify build, edition, and x64 architecture.",
            ),
            Self::DismHintSsuRequired => Some(
                "Update package requires a newer Servicing Stack Update (SSU) to be integrated first (0x800f0823).",
            ),
            Self::DismHintPendingCbs => Some(
                "The offline image has pending CBS servicing operations (0x800f0806) that will complete on first boot.",
            ),
            _ => None,
        }
    }
}

/// Typed interpolation parameter value carried inside [`ApiError::params`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ErrorParam {
    Text(String),
    Int(i64),
    Uint(u64),
    Nested(Box<ApiError>),
    NestedList(Vec<ApiError>),
}

impl From<&str> for ErrorParam {
    fn from(value: &str) -> Self {
        Self::Text(value.to_string())
    }
}

impl From<String> for ErrorParam {
    fn from(value: String) -> Self {
        Self::Text(value)
    }
}

impl From<&String> for ErrorParam {
    fn from(value: &String) -> Self {
        Self::Text(value.clone())
    }
}

impl From<i32> for ErrorParam {
    fn from(value: i32) -> Self {
        Self::Int(i64::from(value))
    }
}

impl From<i64> for ErrorParam {
    fn from(value: i64) -> Self {
        Self::Int(value)
    }
}

impl From<u32> for ErrorParam {
    fn from(value: u32) -> Self {
        Self::Uint(u64::from(value))
    }
}

impl From<u64> for ErrorParam {
    fn from(value: u64) -> Self {
        Self::Uint(value)
    }
}

impl From<usize> for ErrorParam {
    fn from(value: usize) -> Self {
        Self::Uint(value as u64)
    }
}

impl From<char> for ErrorParam {
    fn from(value: char) -> Self {
        Self::Text(value.to_string())
    }
}

impl From<ApiError> for ErrorParam {
    fn from(value: ApiError) -> Self {
        Self::Nested(Box::new(value))
    }
}

impl From<Vec<ApiError>> for ErrorParam {
    fn from(value: Vec<ApiError>) -> Self {
        Self::NestedList(value)
    }
}

/// Structured IPC and core domain error serialized to the frontend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiError {
    pub code: ErrorCode,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, ErrorParam>,
    pub raw: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<ErrorCode>,
}

pub type CoreResult<T> = Result<T, ApiError>;

impl ApiError {
    pub fn new(code: ErrorCode, raw: impl Into<String>) -> Self {
        Self {
            code,
            params: BTreeMap::new(),
            raw: raw.into(),
            hint: None,
        }
    }

    pub fn unknown(raw: impl Into<String>) -> Self {
        Self::new(ErrorCode::Unknown, raw)
    }

    pub fn cancelled() -> Self {
        Self::new(
            ErrorCode::OperationCancelled,
            "Operation cancelled by user.",
        )
    }

    pub fn is_cancelled(&self) -> bool {
        self.code == ErrorCode::OperationCancelled
    }

    pub fn with_param(mut self, key: impl Into<String>, value: impl Into<ErrorParam>) -> Self {
        self.params.insert(key.into(), value.into());
        self
    }

    pub fn with_nested(mut self, key: impl Into<String>, err: ApiError) -> Self {
        self.params
            .insert(key.into(), ErrorParam::Nested(Box::new(err)));
        self
    }

    pub fn with_nested_list(mut self, key: impl Into<String>, errs: Vec<ApiError>) -> Self {
        self.params.insert(key.into(), ErrorParam::NestedList(errs));
        self
    }

    pub fn with_hint(mut self, hint: ErrorCode) -> Self {
        self.hint = Some(hint);
        self
    }

    pub fn with_opt_hint(mut self, hint: Option<ErrorCode>) -> Self {
        if hint.is_some() {
            self.hint = hint;
        }
        self
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.raw)?;
        if let Some(hint_code) = self.hint
            && !self.raw.contains("\nHint: ")
            && let Some(hint_text) = hint_code.dism_hint_english()
        {
            write!(f, "\nHint: {hint_text}")?;
        }
        Ok(())
    }
}

impl std::error::Error for ApiError {}

impl From<String> for ApiError {
    fn from(value: String) -> Self {
        Self::unknown(value)
    }
}

impl From<&str> for ApiError {
    fn from(value: &str) -> Self {
        Self::unknown(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_error_code_as_camel_case_and_omits_empty_fields() {
        let err = ApiError::cancelled();
        let json = serde_json::to_value(&err).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "code": "operationCancelled",
                "raw": "Operation cancelled by user."
            })
        );
    }

    #[test]
    fn serializes_params_nested_error_and_hint() {
        let inner = ApiError::new(
            ErrorCode::XmlExpectedUnattendRoot,
            "Expected root XML element <unattend>, found <settings>.",
        )
        .with_param("tag", "settings");

        let outer = ApiError::new(
            ErrorCode::InvalidAutounattend,
            format!("Invalid autounattend.xml: {}", inner.raw),
        )
        .with_nested("details", inner)
        .with_hint(ErrorCode::DismHintCheckpoint);

        let json = serde_json::to_value(&outer).unwrap();
        assert_eq!(json["code"], "invalidAutounattend");
        assert_eq!(json["hint"], "dismHintCheckpoint");
        assert_eq!(json["params"]["details"]["code"], "xmlExpectedUnattendRoot");
        assert_eq!(json["params"]["details"]["params"]["tag"], "settings");
    }

    #[test]
    fn display_includes_hint_when_present() {
        let err = ApiError::new(ErrorCode::Unknown, "DISM failed")
            .with_hint(ErrorCode::DismHintPendingCbs);
        let text = err.to_string();
        assert!(text.starts_with("DISM failed\nHint: "));
        assert!(text.contains("0x800f0806"));

        // Does not duplicate hint if raw already ends with "\nHint: ..."
        let already_hinted = ApiError::new(
            ErrorCode::FailedWaitProcess,
            "DISM failed\nHint: Custom hint",
        )
        .with_hint(ErrorCode::DismHintPendingCbs);
        assert_eq!(already_hinted.to_string().matches("\nHint: ").count(), 1);
    }

    #[test]
    fn api_error_contracts_roundtrip_nested_list_and_cancelled() {
        assert!(ApiError::cancelled().is_cancelled());
        assert!(!ApiError::unknown("boom").is_cancelled());
        assert!(!ApiError::new(ErrorCode::CancelTimeout, "timeout").is_cancelled());

        let from_str: ApiError = "plain str error".into();
        assert_eq!(from_str.code, ErrorCode::Unknown);
        assert_eq!(from_str.raw, "plain str error");
        let from_string: ApiError = String::from("owned string error").into();
        assert_eq!(from_string.code, ErrorCode::Unknown);
        assert_eq!(from_string.raw, "owned string error");

        let reg_err = ApiError::new(ErrorCode::RegLinePrefix, "Line 2: Protected")
            .with_param("line", 2i64)
            .with_nested(
                "message",
                ApiError::new(ErrorCode::RegProtectedRootDelete, "Protected root")
                    .with_param("key", r"HKLM\SOFTWARE")
                    .with_param("hive", "SOFTWARE"),
            );
        let outer = ApiError::new(ErrorCode::RegSyntaxErrors, "Registry syntax errors")
            .with_nested_list("errors", vec![reg_err]);

        let serialized = serde_json::to_string(&outer).unwrap();
        let deserialized: ApiError = serde_json::from_str(&serialized).unwrap();
        assert_eq!(deserialized, outer);

        let uint_err =
            ApiError::new(ErrorCode::RegLinePrefix, "Line 2: Protected").with_param("line", 2usize);
        let uint_json = serde_json::to_string(&uint_err).unwrap();
        let uint_back: ApiError = serde_json::from_str(&uint_json).unwrap();
        assert_eq!(
            serde_json::to_value(&uint_back).unwrap(),
            serde_json::to_value(&uint_err).unwrap()
        );

        assert!(ErrorCode::DismHintCheckpoint.dism_hint_english().is_some());
        assert!(
            ErrorCode::DismHintNotApplicable
                .dism_hint_english()
                .is_some()
        );
        assert!(ErrorCode::DismHintSsuRequired.dism_hint_english().is_some());
        assert!(ErrorCode::DismHintPendingCbs.dism_hint_english().is_some());
        assert!(ErrorCode::Unknown.dism_hint_english().is_none());
    }
}
