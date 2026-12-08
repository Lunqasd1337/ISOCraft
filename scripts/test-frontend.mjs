import assert from "node:assert/strict";
import fs from "node:fs";
import { createRequire } from "node:module";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import {
  bumpSemver,
  checkVersionFiles,
  normalizeVersion,
  resolveTargetVersion,
  syncVersionFiles,
} from "./sync-version.mjs";

let esbuildBuild;
try {
  ({ build: esbuildBuild } = await import("esbuild"));
} catch {
  console.error(
    "Missing 'esbuild' dependency. Run 'npm ci' or 'npm install' before running frontend tests."
  );
  process.exit(1);
}

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const rootDir = path.resolve(__dirname, "..");

async function loadFrontendModules() {
  const result = await esbuildBuild({
    stdin: {
      contents: `
        export * as destinationValidation from "./src/utils/destinationValidation";
        export * as win11Version from "./src/utils/win11Version";
        export * as format from "./src/utils/format";
        export * as driverCategories from "./src/utils/driverCategories";
        export * as idUtils from "./src/utils/id";
        export * as backendErrors from "./src/utils/backendErrors";
        export * as contextMenu from "./src/utils/contextMenu";
        export * as buildPlan from "./src/utils/buildPlan";
        export * as presetSerializer from "./src/utils/presetSerializer";
        export * as presetImporter from "./src/utils/presetImporter";
        export * as presetRelinker from "./src/utils/presetRelinker";
        export * as useLogStore from "./src/hooks/useLogStore";
        export * as virtualList from "./src/hooks/useVariableVirtualList";
        export * as buildProgressStore from "./src/stores/buildProgressStore";
        export * as appUpdaterStore from "./src/stores/appUpdaterStore";
        export * as motion from "./src/utils/motion";
        export { default as i18n } from "./src/i18n";
      `,
      resolveDir: rootDir,
      loader: "ts",
    },
    bundle: true,
    platform: "node",
    format: "cjs",
    write: false,
    logLevel: "silent",
  });

  const code = result.outputFiles[0].text;
  const moduleObj = { exports: {} };
  const storage = new Map();
  const mockLocalStorage = {
    getItem(key) {
      return storage.has(key) ? storage.get(key) : null;
    },
    setItem(key, value) {
      storage.set(key, String(value));
    },
    removeItem(key) {
      storage.delete(key);
    },
  };
  const mockWindow = { localStorage: mockLocalStorage };
  const mockDocument = { documentElement: { lang: "en" } };
  const mockNavigator = { language: "en-US", languages: ["en-US"] };
  const cjsRequire = createRequire(import.meta.url);

  const runner = new Function(
    "exports",
    "require",
    "module",
    "__filename",
    "__dirname",
    "window",
    "document",
    "navigator",
    "localStorage",
    code
  );
  runner(
    moduleObj.exports,
    cjsRequire,
    moduleObj,
    path.join(rootDir, "virtual-frontend-tests.cjs"),
    rootDir,
    mockWindow,
    mockDocument,
    mockNavigator,
    mockLocalStorage
  );

  return { mod: moduleObj.exports, mockDocument, mockWindow };
}

const { mod, mockDocument, mockWindow } = await loadFrontendModules();
const {
  destinationValidation,
  win11Version,
  format,
  driverCategories,
  idUtils,
  backendErrors,
  contextMenu,
  buildPlan,
  presetSerializer,
  presetImporter,
  presetRelinker,
  useLogStore,
  virtualList,
  buildProgressStore,
  appUpdaterStore,
  motion,
  i18n,
} = mod;

let passed = 0;
function test(name, fn) {
  fn();
  passed += 1;
  console.log(`  ok - ${name}`);
}

async function testAsync(name, fn) {
  await fn();
  passed += 1;
  console.log(`  ok - ${name}`);
}

console.log("Running frontend unit tests...");

test("destinationValidation.getBaseName extracts trailing segment across separators", () => {
  assert.equal(destinationValidation.getBaseName("C:\\Tools\\setup.exe"), "setup.exe");
  assert.equal(destinationValidation.getBaseName("/opt/scripts/run.ps1"), "run.ps1");
  assert.equal(destinationValidation.getBaseName("C:\\Tools\\MyApp\\"), "MyApp");
  assert.equal(destinationValidation.getBaseName("plain.txt"), "plain.txt");
});

test("destinationValidation.defaultDestinationForScan chooses defaults by type and extension", () => {
  assert.equal(
    destinationValidation.defaultDestinationForScan({
      path: "C:\\Payload\\AppDir",
      isDirectory: true,
      sizeBytes: 0,
      fileCount: 3,
    }),
    ""
  );
  for (const ext of ["cmd", "bat", "ps1"]) {
    assert.equal(
      destinationValidation.defaultDestinationForScan({
        path: `C:\\Scripts\\FirstLogon.${ext}`,
        isDirectory: false,
        sizeBytes: 120,
        fileCount: 1,
      }),
      "Windows\\Setup\\Scripts"
    );
  }
  assert.equal(
    destinationValidation.defaultDestinationForScan({
      path: "C:\\Tools\\app.exe",
      isDirectory: false,
      sizeBytes: 1024,
      fileCount: 1,
    }),
    "Tools"
  );
});

test("destinationValidation.validateDestinationClient rejects traversal, UNC, drives, reserved names and trailing dots/spaces", () => {
  const invalidInputs = [
    "..",
    "Windows\\..\\System32",
    "\\\\server\\share\\dir",
    "C:\\Windows\\Temp",
    "Folder:Stream",
    "Bad<Name>",
    "...",
    "Windows\\\\DoubleSlash",
    "CON",
    "Windows\\nul\\Sub",
    "Folder.",
    "Folder \\Sub",
  ];
  for (const dest of invalidInputs) {
    const res = destinationValidation.validateDestinationClient("installWim", dest, "file.txt");
    assert.equal(res.errorKey, "invalidDestTraversal", `Expected traversal error for ${dest}`);
  }
  for (const badBaseName of ["NUL.txt", "COM1", "LPT9.log", "file.", "file "]) {
    const res = destinationValidation.validateDestinationClient("installWim", "Tools", badBaseName);
    assert.equal(
      res.errorKey,
      "invalidDestTraversal",
      `Expected reserved/trailing error for baseName ${badBaseName}`
    );
  }
});

test("destinationValidation.validateDestinationClient protects critical installWim and isoRoot targets", () => {
  assert.equal(
    destinationValidation.validateDestinationClient(
      "installWim",
      "Windows\\System32\\config",
      "SYSTEM"
    ).errorKey,
    "invalidDestProtected"
  );
  assert.equal(
    destinationValidation.validateDestinationClient(
      "installWim",
      "Users/Default",
      "NTUSER.DAT"
    ).errorKey,
    "invalidDestProtected"
  );
  assert.equal(
    destinationValidation.validateDestinationClient("isoRoot", "sources", "install.wim").errorKey,
    "invalidDestProtected"
  );
  assert.equal(
    destinationValidation.validateDestinationClient("isoRoot", "sources", "install2.swm").errorKey,
    "invalidDestProtected"
  );
  assert.equal(
    destinationValidation.validateDestinationClient("isoRoot", "efi/microsoft/boot", "efisys.bin")
      .errorKey,
    "invalidDestProtected"
  );
  assert.equal(
    destinationValidation.validateDestinationClient("isoRoot", "", "bootmgr").errorKey,
    "invalidDestProtected"
  );
});

test("destinationValidation.validateDestinationClient normalizes valid relative paths", () => {
  const res = destinationValidation.validateDestinationClient(
    "installWim",
    " /Windows/Setup/Scripts\\ ",
    "setupcomplete.cmd"
  );
  assert.deepEqual(res, {
    errorKey: null,
    cleanDir: "Windows\\Setup\\Scripts",
  });

  const customTools = destinationValidation.validateDestinationClient(
    "isoRoot",
    "Soft/Utils",
    "install.wim"
  );
  assert.deepEqual(customTools, {
    errorKey: null,
    cleanDir: "Soft\\Utils",
  });
});

test("win11Version.resolveWin11Version maps build thresholds accurately", () => {
  assert.equal(win11Version.resolveWin11Version(null), "26H2");
  assert.equal(win11Version.resolveWin11Version(26300), "26H2");
  assert.equal(win11Version.resolveWin11Version(26200), "25H2");
  assert.equal(win11Version.resolveWin11Version(26100), "24H2");
  assert.equal(win11Version.resolveWin11Version(22631), "23H2");
  assert.equal(win11Version.resolveWin11Version(22621), "22H2");
  assert.equal(win11Version.resolveWin11Version(22000), "21H2");
  assert.equal(win11Version.resolveWin11Version(19045), "26H2");
});

test("format.formatBytes formats B/KB/MB/GB in EN and RU", () => {
  i18n.changeLanguage("en");
  assert.equal(mockDocument.documentElement.lang, "en");
  assert.equal(format.formatBytes(512), "512 B");
  assert.equal(format.formatBytes(2048), "2 KB");
  assert.equal(format.formatBytes(5 * 1024 * 1024), "5.0 MB");
  assert.equal(format.formatBytes(2.5 * 1024 * 1024 * 1024), "2.50 GB");

  i18n.changeLanguage("ru");
  assert.equal(mockDocument.documentElement.lang, "ru");
  assert.equal(format.formatBytes(512), "512 Б");
  assert.equal(format.formatBytes(2048), "2 КБ");
  assert.equal(format.formatBytes(5 * 1024 * 1024), "5.0 МБ");
  assert.equal(format.formatBytes(2.5 * 1024 * 1024 * 1024), "2.50 ГБ");
});

test("i18n pluralization handles RU and EN storageFilesCount forms", () => {
  i18n.changeLanguage("ru");
  assert.equal(i18n.t("settings.storageFilesCount", { count: 1 }), "1 файл");
  assert.equal(i18n.t("settings.storageFilesCount", { count: 2 }), "2 файла");
  assert.equal(i18n.t("settings.storageFilesCount", { count: 5 }), "5 файлов");
  assert.equal(i18n.t("settings.storageFilesCount", { count: 21 }), "21 файл");

  i18n.changeLanguage("en");
  assert.equal(i18n.t("settings.storageFilesCount", { count: 1 }), "1 file");
  assert.equal(i18n.t("settings.storageFilesCount", { count: 2 }), "2 files");
});

test("backendErrors.localizeApiError and toBackendError localize structured payloads and pass through unknown ones", () => {
  i18n.changeLanguage("ru");
  assert.equal(
    backendErrors.localizeApiError({
      code: "cannotClearCacheWhileBusy",
      raw: "Cannot clear workspace cache while an image operation is running.",
    }),
    i18n.t("backendErrors.cannotClearCacheWhileBusy")
  );
  assert.equal(
    backendErrors.localizeApiError({
      code: "explorerNotFound",
      raw: "explorer.exe not found in Windows directory.",
    }),
    i18n.t("backendErrors.explorerNotFound")
  );
  assert.equal(
    backendErrors.localizeApiError({
      code: "unknown",
      raw: "Some unmapped custom error 42",
    }),
    "Some unmapped custom error 42"
  );
  assert.equal(
    backendErrors.localizeApiError("Some unmapped custom error 42"),
    "Some unmapped custom error 42"
  );
  assert.equal(
    backendErrors.localizeApiError(new Error("JS error message")),
    "JS error message"
  );

  // toBackendError preserves ApiErrorPayload, strings, and Error messages
  const payload = { code: "cannotClearCacheWhileBusy", raw: "raw fallback" };
  assert.strictEqual(backendErrors.toBackendError(payload), payload);
  assert.equal(backendErrors.toBackendError("plain error"), "plain error");
  assert.equal(backendErrors.toBackendError(new Error("boom")), "boom");

  // Windows paths containing apostrophes must not be HTML-escaped (escapeValue: false)
  const pathWithApostrophe = "C:\\Users\\O'Brien\\win11.iso";
  const pathTranslated = backendErrors.localizeApiError({
    code: "imageFileNotFound",
    params: { path: pathWithApostrophe },
    raw: `Image file not found: ${pathWithApostrophe}`,
  });
  assert.ok(pathTranslated.includes(pathWithApostrophe));
  assert.ok(!pathTranslated.includes("&#39;"));

  // Recursive XML error localization
  const xmlTranslated = backendErrors.localizeApiError({
    code: "invalidAutounattend",
    params: {
      details: {
        code: "xmlExpectedUnattendRoot",
        params: { tag: "settings" },
        raw: "Expected root XML element <unattend>, found <settings>.",
      },
    },
    raw: "Invalid autounattend.xml: Expected root XML element <unattend>, found <settings>.",
  });
  assert.ok(!xmlTranslated.includes("{{"), `Uninterpolated placeholder in: ${xmlTranslated}`);
  assert.ok(xmlTranslated.includes("<settings>"), `Expected <settings> in: ${xmlTranslated}`);
  assert.equal(
    xmlTranslated,
    i18n.t("backendErrors.invalidAutounattend", {
      details: i18n.t("xmlErrors.expectedUnattendRoot", {
        tag: "settings",
        interpolation: { escapeValue: false },
      }),
      interpolation: { escapeValue: false },
    })
  );

  // Recursive REG error localization (single line + array of syntax errors)
  assert.equal(
    backendErrors.localizeApiError({
      code: "regLinePrefix",
      params: {
        line: 3,
        message: {
          code: "regLinkNotAllowed",
          raw: "REG_LINK (hex(6)) values are not allowed in offline registry files.",
        },
      },
      raw: "Line 3: REG_LINK (hex(6)) values are not allowed in offline registry files.",
    }),
    i18n.t("regMessages.linePrefix", {
      line: "3",
      message: i18n.t("regMessages.regLinkNotAllowed"),
    })
  );

  const regMulti = backendErrors.localizeApiError({
    code: "regSyntaxErrors",
    params: {
      errors: [
        {
          code: "regLinePrefix",
          params: {
            line: 2,
            message: { code: "regEmptyKeyPath", raw: "Empty registry key path." },
          },
          raw: "Line 2: Empty registry key path.",
        },
        {
          code: "regLinePrefix",
          params: {
            line: 5,
            message: { code: "regLinkNotAllowed", raw: "REG_LINK disallowed." },
          },
          raw: "Line 5: REG_LINK disallowed.",
        },
      ],
    },
    raw: "Registry syntax errors",
  });
  assert.ok(regMulti.includes("2"));
  assert.ok(regMulti.includes("5"));
  assert.ok(regMulti.includes(i18n.t("regMessages.emptyKeyPath")));
  assert.ok(regMulti.includes(i18n.t("regMessages.regLinkNotAllowed")));

  // DISM hint attachment
  const withHint = backendErrors.localizeApiError({
    code: "failedWaitProcess",
    params: { program: "dism.exe", details: "0x800f081e" },
    hint: "dismHintCheckpoint",
    raw: "Failed waiting for dism.exe: 0x800f081e",
  });
  assert.ok(withHint.includes("dism.exe"));
  assert.ok(withHint.includes(i18n.t("backendErrors.dismHintCheckpoint")));

  // Prototype-safe lookup: "constructor" and "__proto__" must fall back to raw safely
  assert.equal(
    backendErrors.localizeApiError({
      code: "constructor",
      raw: "safe raw constructor",
    }),
    "safe raw constructor"
  );
  assert.equal(
    backendErrors.localizeApiError({
      code: "__proto__",
      raw: "safe raw proto",
    }),
    "safe raw proto"
  );
  const unsafeParams = JSON.parse('{"__proto__":"evil","path":"C:\\\\safe.wim"}');
  const unsafeResult = backendErrors.localizeApiError({
    code: "imageFileNotFound",
    params: unsafeParams,
    raw: "fallback",
  });
  assert.ok(unsafeResult.includes("C:\\safe.wim"));

  // Other structured codes (RU and EN)
  i18n.changeLanguage("ru");
  assert.equal(
    backendErrors.localizeApiError({
      code: "cannotChangeWorkspaceWhileBusy",
      raw: "busy",
    }),
    i18n.t("backendErrors.cannotChangeWorkspaceWhileBusy")
  );
  assert.equal(
    backendErrors.localizeApiError({
      code: "oscdimgUntrusted",
      raw: "untrusted",
    }),
    i18n.t("backendErrors.oscdimgUntrusted")
  );
  assert.equal(
    backendErrors.localizeApiError({
      code: "updateAuthenticodeFailed",
      params: { name: "kb123.msu" },
      raw: "auth failed",
    }),
    i18n.t("backendErrors.updateAuthenticodeFailed", { name: "kb123.msu" })
  );
  assert.equal(
    backendErrors.localizeApiError({ code: "pnputilNotFound", raw: "missing" }),
    i18n.t("backendErrors.pnputilNotFound")
  );
  assert.equal(
    backendErrors.localizeApiError({
      code: "driverInvalidPublishedName",
      params: { name: "bad.inf" },
      raw: "bad inf",
    }),
    i18n.t("backendErrors.driverInvalidPublishedName", { name: "bad.inf" })
  );
  assert.equal(
    backendErrors.localizeApiError({
      code: "postSetupWingetPhase",
      raw: "wrong phase",
    }),
    i18n.t("backendErrors.postSetupWingetPhase")
  );
  assert.equal(
    backendErrors.localizeApiError({
      code: "postSetupWingetInvalid",
      params: { id: "bad;id", details: "bad" },
      raw: "invalid id",
    }),
    i18n.t("backendErrors.postSetupWingetInvalid", { id: "bad;id" })
  );
  assert.equal(
    backendErrors.localizeApiError({
      code: "serviceCriticalLocked",
      params: { name: "RpcSs" },
      raw: "locked",
    }),
    i18n.t("backendErrors.serviceCriticalLocked", { name: "RpcSs" })
  );

  i18n.changeLanguage("en");
  assert.equal(
    backendErrors.localizeApiError({ code: "explorerNotFound", raw: "missing" }),
    i18n.t("backendErrors.explorerNotFound")
  );
  assert.equal(
    backendErrors.localizeApiError({
      code: "postSetupAutounattendRequiresIso",
      raw: "iso required",
    }),
    i18n.t("backendErrors.postSetupAutounattendRequiresIso")
  );

  // Exhaustive ErrorCode parity: every Rust ErrorCode (except Unknown) maps cleanly in both RU and EN
  const errorRsPath = path.join(rootDir, "src-tauri", "crates", "core", "src", "error.rs");
  const errorRs = fs.readFileSync(errorRsPath, "utf8");
  const enumMatch = errorRs.match(/pub enum ErrorCode \{([\s\S]*?)\n\}/);
  assert.ok(enumMatch, "Could not locate ErrorCode enum in error.rs");
  const variants = [...enumMatch[1].matchAll(/^\s*([A-Z][A-Za-z0-9]+),/gm)]
    .map((m) => m[1])
    .filter((v) => v !== "Unknown");
  assert.ok(variants.length >= 170, `Expected >=170 ErrorCode variants, got ${variants.length}`);

  const sentinelRaw = "__RAW_FALLBACK__";
  for (const lang of ["ru", "en"]) {
    i18n.changeLanguage(lang);
    for (const variant of variants) {
      const code = variant[0].toLowerCase() + variant.slice(1);
      const localized = backendErrors.localizeApiError({
        code,
        params: {},
        raw: sentinelRaw,
      });
      assert.ok(
        typeof localized === "string" && localized.length > 0,
        `Empty localization for ${code} (${lang})`
      );
      assert.notEqual(
        localized,
        sentinelRaw,
        `ErrorCode '${code}' fell back to raw in ${lang} (missing in backendErrors.ts or locales)`
      );
    }
  }

  // Dynamic language switch on the same ApiErrorPayload object
  const sharedErr = { code: "buildDirtyWorkspace", raw: "Dirty workspace" };
  i18n.changeLanguage("ru");
  const ruMsg = backendErrors.localizeApiError(sharedErr);
  i18n.changeLanguage("en");
  const enMsg = backendErrors.localizeApiError(sharedErr);
  assert.notEqual(ruMsg, enMsg);
  assert.equal(ruMsg, i18n.getFixedT("ru")("backendErrors.buildDirtyWorkspace"));
  assert.equal(enMsg, i18n.getFixedT("en")("backendErrors.buildDirtyWorkspace"));

  // Edge cases: null, undefined, unknown hint, non-object payloads
  assert.equal(backendErrors.localizeApiError(null), "");
  assert.equal(backendErrors.localizeApiError(undefined), "");
  assert.equal(backendErrors.isApiErrorPayload(null), false);
  assert.equal(backendErrors.isApiErrorPayload([]), false);
  assert.equal(backendErrors.isApiErrorPayload({ code: "x" }), false);
  const withUnknownHint = backendErrors.localizeApiError({
    code: "explorerNotFound",
    hint: "nonExistentHint",
    raw: "missing",
  });
  assert.equal(withUnknownHint, i18n.t("backendErrors.explorerNotFound"));
});

test("syncVersion.normalizeVersion & bumpSemver handle valid/invalid versions", () => {
  assert.equal(normalizeVersion("0.4.3"), "0.4.3");
  assert.equal(normalizeVersion(" v0.4.3 "), "0.4.3");
  assert.equal(normalizeVersion("v0.5.0-rc.1"), "0.5.0-rc.1");

  for (const bad of ["0.4", "latest", "v1.2.3.4", ""]) {
    assert.throws(() => normalizeVersion(bad), /Invalid SemVer version/);
  }

  assert.equal(bumpSemver("0.4.2", "patch"), "0.4.3");
  assert.equal(bumpSemver("0.4.2", "minor"), "0.5.0");
  assert.equal(bumpSemver("0.4.2", "major"), "1.0.0");
  assert.equal(bumpSemver("0.4.3-rc.1", "patch"), "0.4.4");
});

test("syncVersion.resolveTargetVersion picks max tag/package and resolves prerelease", () => {
  assert.deepEqual(
    resolveTargetVersion({
      explicitVersion: "",
      bump: "patch",
      existingTags: ["v0.3.0", "v0.4.2", "v0.4.1", "non-semver"],
      currentPackageVersion: "0.2.0",
      prereleaseMode: "auto",
    }),
    {
      version: "0.4.3",
      tagName: "v0.4.3",
      winVersion: "0.4.3.0",
      isPrerelease: false,
    }
  );

  assert.deepEqual(
    resolveTargetVersion({
      explicitVersion: "v0.5.0-rc.1",
      prereleaseMode: "auto",
    }),
    {
      version: "0.5.0-rc.1",
      tagName: "v0.5.0-rc.1",
      winVersion: "0.5.0.0",
      isPrerelease: true,
    }
  );

  assert.equal(
    resolveTargetVersion({
      explicitVersion: "0.5.0-rc.1",
      prereleaseMode: "false",
    }).isPrerelease,
    false
  );
  assert.equal(
    resolveTargetVersion({
      explicitVersion: "0.4.3",
      prereleaseMode: "true",
    }).isPrerelease,
    true
  );
});

test("syncVersion.syncVersionFiles & checkVersionFiles synchronize all 7 project files cleanly", () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "isocraft-ver-"));
  const relFiles = [
    "package.json",
    "package-lock.json",
    "src-tauri/tauri.conf.json",
    "src-tauri/Cargo.toml",
    "src-tauri/crates/core/Cargo.toml",
    "src-tauri/Cargo.lock",
    "src-tauri/app.manifest",
  ];
  try {
    for (const rel of relFiles) {
      const src = path.join(rootDir, ...rel.split("/"));
      const dst = path.join(tmpDir, ...rel.split("/"));
      fs.mkdirSync(path.dirname(dst), { recursive: true });
      fs.copyFileSync(src, dst);
    }

    const res = syncVersionFiles(tmpDir, "0.4.3-rc.1");
    assert.deepEqual(res, { version: "0.4.3-rc.1", winVersion: "0.4.3.0" });
    checkVersionFiles(tmpDir, "0.4.3-rc.1");

    const manifest = fs.readFileSync(
      path.join(tmpDir, "src-tauri", "app.manifest"),
      "utf8"
    );
    assert.ok(manifest.includes('version="0.4.3.0"'));
    assert.ok(manifest.includes('version="6.0.0.0"'));

    const cargoLock = fs.readFileSync(
      path.join(tmpDir, "src-tauri", "Cargo.lock"),
      "utf8"
    );
    assert.ok(
      cargoLock.includes('name = "isocraft"\r\nversion = "0.4.3-rc.1"') ||
        cargoLock.includes('name = "isocraft"\nversion = "0.4.3-rc.1"')
    );
    assert.ok(
      cargoLock.includes('name = "isocraft-core"\r\nversion = "0.4.3-rc.1"') ||
        cargoLock.includes('name = "isocraft-core"\nversion = "0.4.3-rc.1"')
    );

    assert.throws(() => checkVersionFiles(tmpDir, "0.4.4"), /Version check failed/);
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test("contextMenu.isTextEditableInputType accepts text inputs and rejects non-text inputs", () => {
  for (const type of ["", "text", "TEXT", "search", "url", "tel", "email", "password", "number", null, undefined]) {
    assert.equal(contextMenu.isTextEditableInputType(type), true, `Expected editable for ${String(type)}`);
  }
  for (const type of ["checkbox", "radio", "button", "submit", "reset", "file", "range", "color", "hidden"]) {
    assert.equal(contextMenu.isTextEditableInputType(type), false, `Expected non-editable for ${type}`);
  }
});

test("contextMenu.buildContextMenuItems builds expected items across all snapshot kinds", () => {
  const editableNoRedo = contextMenu.buildContextMenuItems({
    kind: "editable",
    canUndo: true,
    canRedo: false,
    hasSelection: true,
    hasValue: true,
    isAllSelected: false,
    isPassword: false,
    canSelectContainer: false,
  });
  assert.deepEqual(
    editableNoRedo.map((i) => (i.type === "action" ? [i.id, i.disabled] : i.type)),
    [
      ["undo", false],
      "separator",
      ["cut", false],
      ["copy", false],
      ["paste", false],
      ["delete", false],
      "separator",
      ["selectAll", false],
    ]
  );

  const editableWithRedoPassword = contextMenu.buildContextMenuItems({
    kind: "editable",
    canUndo: false,
    canRedo: true,
    hasSelection: true,
    hasValue: true,
    isAllSelected: true,
    isPassword: true,
    canSelectContainer: false,
  });
  assert.deepEqual(
    editableWithRedoPassword.map((i) => (i.type === "action" ? [i.id, i.disabled] : i.type)),
    [
      ["undo", true],
      ["redo", false],
      "separator",
      ["cut", true],
      ["copy", true],
      ["paste", false],
      ["delete", false],
      "separator",
      ["selectAll", true],
    ]
  );

  assert.deepEqual(
    contextMenu.buildContextMenuItems({
      kind: "readonly-input",
      canUndo: false,
      canRedo: false,
      hasSelection: false,
      hasValue: false,
      isAllSelected: false,
      isPassword: false,
      canSelectContainer: false,
    }),
    []
  );

  assert.deepEqual(
    contextMenu.buildContextMenuItems({
      kind: "readonly-input",
      canUndo: false,
      canRedo: false,
      hasSelection: true,
      hasValue: true,
      isAllSelected: false,
      isPassword: false,
      canSelectContainer: false,
    }).map((i) => [i.id, i.disabled]),
    [
      ["copy", false],
      ["selectAll", false],
    ]
  );

  assert.deepEqual(
    contextMenu.buildContextMenuItems({
      kind: "selection",
      canUndo: false,
      canRedo: false,
      hasSelection: true,
      hasValue: true,
      isAllSelected: false,
      isPassword: false,
      canSelectContainer: true,
    }).map((i) => [i.id, i.disabled]),
    [
      ["copy", false],
      ["selectAll", false],
    ]
  );

  assert.deepEqual(
    contextMenu.buildContextMenuItems({
      kind: "selectable",
      canUndo: false,
      canRedo: false,
      hasSelection: false,
      hasValue: true,
      isAllSelected: false,
      isPassword: false,
      canSelectContainer: true,
    }).map((i) => [i.id, i.disabled]),
    [
      ["copy", true],
      ["selectAll", false],
    ]
  );
});

test("contextMenu.shouldBlockBrowserShortcut blocks dangerous shortcuts across layouts and preserves editing shortcuts", () => {
  const base = { key: "", code: "", ctrlKey: false, metaKey: false, altKey: false, shiftKey: false };
  // Blocked in both dev & prod (including Russian keyboard layout via e.code)
  for (const ev of [
    { ...base, key: "F5", code: "F5" },
    { ...base, key: "r", code: "KeyR", ctrlKey: true },
    { ...base, key: "к", code: "KeyR", ctrlKey: true },
    { ...base, key: "R", code: "KeyR", ctrlKey: true, shiftKey: true },
    { ...base, key: "p", code: "KeyP", ctrlKey: true },
    { ...base, key: "s", code: "KeyS", ctrlKey: true },
    { ...base, key: "u", code: "KeyU", ctrlKey: true },
    { ...base, key: "ArrowLeft", code: "ArrowLeft", altKey: true },
    { ...base, key: "ArrowRight", code: "ArrowRight", altKey: true },
    { ...base, key: "F7", code: "F7" },
  ]) {
    assert.equal(contextMenu.shouldBlockBrowserShortcut(ev, true), true);
    assert.equal(contextMenu.shouldBlockBrowserShortcut(ev, false), true);
  }

  // DevTools blocked only in prod
  for (const ev of [
    { ...base, key: "F12", code: "F12" },
    { ...base, key: "I", code: "KeyI", ctrlKey: true, shiftKey: true },
    { ...base, key: "J", code: "KeyJ", ctrlKey: true, shiftKey: true },
    { ...base, key: "C", code: "KeyC", ctrlKey: true, shiftKey: true },
  ]) {
    assert.equal(contextMenu.shouldBlockBrowserShortcut(ev, true), false);
    assert.equal(contextMenu.shouldBlockBrowserShortcut(ev, false), true);
  }

  // Safe editing and AltGr combinations are preserved
  for (const ev of [
    { ...base, key: "c", code: "KeyC", ctrlKey: true },
    { ...base, key: "v", code: "KeyV", ctrlKey: true },
    { ...base, key: "x", code: "KeyX", ctrlKey: true },
    { ...base, key: "a", code: "KeyA", ctrlKey: true },
    { ...base, key: "z", code: "KeyZ", ctrlKey: true },
    { ...base, key: "y", code: "KeyY", ctrlKey: true },
    { ...base, key: "r", code: "KeyR", ctrlKey: true, altKey: true },
  ]) {
    assert.equal(contextMenu.shouldBlockBrowserShortcut(ev, false), false);
  }
});

test("contextMenu.clampMenuPosition places, flips, and clamps menu coordinates within viewport", () => {
  assert.deepEqual(contextMenu.clampMenuPosition(100, 120, 200, 180, 1280, 800), {
    left: 100,
    top: 120,
    originX: "left",
    originY: "top",
  });

  // Flips left and up near bottom-right corner
  assert.deepEqual(contextMenu.clampMenuPosition(1250, 780, 200, 180, 1280, 800), {
    left: 1050,
    top: 600,
    originX: "right",
    originY: "bottom",
  });

  // Clamps inside small viewport when flip cannot fit
  assert.deepEqual(contextMenu.clampMenuPosition(50, 40, 200, 180, 220, 190), {
    left: 12,
    top: 8,
    originX: "left",
    originY: "top",
  });
});

test("buildPlan.buildConfigFromQueues and computeSidebarBadges handle overrides, boot.wim clamping, isoRoot filtering, and cleanup badge", () => {
  const unsafeOverrides = JSON.parse(
    '{"__proto__":{"enableAll":false,"customSxsPath":"evil"},"NetFx3":{"enableAll":true,"limitAccess":false,"customSxsPath":"D:\\\\sxs"}}'
  );
  const queues = {
    appsQueue: { removeFamilies: ["Clipchamp.Clipchamp"], addPackages: [] },
    featuresQueue: {
      ...buildPlan.EMPTY_FEATURES_QUEUE,
      enableFeatures: ["NetFx3", "__proto__"],
      featureOverrides: unsafeOverrides,
    },
    servicesQueue: buildPlan.EMPTY_SERVICES_QUEUE,
    updatesQueue: {
      items: [],
      runComponentCleanup: true,
      cleanupResetBase: false,
    },
    driversQueue: {
      items: [
        {
          path: "C:\\Drivers\\Net",
          isDirectory: true,
          infCount: 2,
          sampleInfs: ["net.inf"],
          totalBytes: 100,
          recurse: true,
          forceUnsigned: false,
          injectToInstallWim: true,
          injectToBootWim: true,
        },
      ],
      removePublishedNames: [],
    },
    registryQueue: buildPlan.EMPTY_REGISTRY_QUEUE,
    filesQueue: {
      items: [
        {
          id: "1",
          sourcePath: "C:\\Files\\a.txt",
          isDirectory: false,
          fileCount: 1,
          totalBytes: 10,
          target: "isoRoot",
          destinationPath: "Tools",
          conflictPolicy: "overwrite",
        },
        {
          id: "2",
          sourcePath: "C:\\Files\\b.txt",
          isDirectory: false,
          fileCount: 1,
          totalBytes: 10,
          target: "installWim",
          destinationPath: "Tools",
          conflictPolicy: "overwrite",
        },
      ],
    },
    postSetupQueue: {
      ...buildPlan.EMPTY_POST_SETUP_QUEUE,
      firstLogonMode: "autounattend",
    },
    output: {
      ...buildPlan.DEFAULT_OUTPUT_OPTIONS,
      target: "image",
      outputPath: "D:\\out\\install.wim",
    },
  };

  const badges = buildPlan.computeSidebarBadges(queues);
  assert.equal(badges.updates, "1");
  assert.equal(badges.files, "1");
  assert.equal(buildPlan.hasCustomOutputOptions(queues.output, "iso"), true);
  assert.equal(
    buildPlan.hasCustomOutputOptions(buildPlan.DEFAULT_OUTPUT_OPTIONS, "iso"),
    false
  );

  const cfg = buildPlan.buildConfigFromQueues({
    inspection: {
      sourcePath: "D:\\Win11.iso",
      sourceKind: "iso",
      installFileFormat: "wim",
      hasBootWim: true,
      hasSxs: true,
      totalSizeBytes: 5000,
      editions: [],
      isValidWin11ClientX64: true,
      blockingReason: null,
    },
    selectedIndex: 1,
    outputPath: "D:\\out\\install.wim",
    queues,
  });

  assert.equal(cfg.features.enable[0].customSxsPath, "D:\\sxs");
  assert.equal(cfg.features.enable[1].customSxsPath, null);
  assert.equal(cfg.drivers.items[0].injectToBootWim, false);
  assert.equal(cfg.files.items.length, 1);
  assert.equal(cfg.files.items[0].target, "installWim");
  assert.equal(cfg.postSetup.firstLogonMode, "runOnce");
});

test("presetSerializer.serializeStudioPreset preserves isoRoot files for later ISO builds", () => {
  const preset = presetSerializer.serializeStudioPreset({
    queues: {
      appsQueue: { removeFamilies: ["Microsoft.BingNews"], addPackages: [] },
      featuresQueue: buildPlan.EMPTY_FEATURES_QUEUE,
      servicesQueue: buildPlan.EMPTY_SERVICES_QUEUE,
      updatesQueue: buildPlan.EMPTY_UPDATES_QUEUE,
      driversQueue: buildPlan.EMPTY_DRIVERS_QUEUE,
      registryQueue: buildPlan.EMPTY_REGISTRY_QUEUE,
      filesQueue: {
        items: [
          {
            id: "f1",
            sourcePath: "C:\\Tools\\run.exe",
            isDirectory: false,
            fileCount: 1,
            totalBytes: 50,
            target: "isoRoot",
            destinationPath: "Tools",
            conflictPolicy: "skip",
          },
        ],
      },
      postSetupQueue: buildPlan.EMPTY_POST_SETUP_QUEUE,
      output: {
        ...buildPlan.DEFAULT_OUTPUT_OPTIONS,
        target: "image",
      },
    },
    inspection: null,
    selectedEdition: null,
    catalog: {
      sourcePath: "D:\\Win11.iso",
      editionIndex: 1,
      fromCache: false,
      appxPackages: [
        {
          displayName: "Microsoft News",
          packageName: "Microsoft.BingNews_1.0",
          packageFamilyName: "Microsoft.BingNews",
          version: "1.0",
          publisherId: "pub",
          isProtected: false,
          protectionReason: null,
        },
      ],
      features: [],
      capabilities: [],
      drivers: [],
    },
    createdAt: "2026-01-01T00:00:00.000Z",
  });

  assert.equal(preset.apps.removePackages[0].displayNameHint, "Microsoft News");
  assert.equal(preset.files?.items.length, 1);
  assert.equal(preset.files?.items[0].target, "isoRoot");
});

await testAsync("presetImporter.importPresetQueues collects scanWarnings and guards UNSAFE_KEYS", async () => {
  const res = await presetImporter.importPresetQueues(
    {
      preset: {
        schemaVersion: "1.0",
        meta: {
          name: "Test",
          description: "",
          createdAt: "2026-01-01T00:00:00.000Z",
          targetArch: "x64",
          targetEditionHint: null,
        },
        apps: { removePackages: ["App1", "app1"], addPackages: [] },
        features: {
          enable: [
            { name: "__proto__", enableAll: true, limitAccess: true, customSxsPath: "evil" },
            { name: "NetFx3", enableAll: true, limitAccess: true, customSxsPath: "C:\\sxs" },
          ],
          disable: [],
          capabilitiesAdd: [],
          capabilitiesRemove: [],
          defaultSxsPath: null,
        },
        services: { changes: [] },
        updates: {
          items: [{ path: "C:\\Updates\\broken.msu", isDirectory: false }],
          runComponentCleanup: false,
          cleanupResetBase: false,
        },
        drivers: { items: [], removePublishedNames: [] },
        registry: { regFiles: [] },
        files: { items: [] },
        postSetup: buildPlan.EMPTY_POST_SETUP_QUEUE,
        output: {
          target: "iso",
          installFormat: "wim",
          autounattendPath: null,
          addGenericEiCfg: false,
          uefiNoPrompt: true,
          volumeLabel: "WIN11_CUSTOM",
        },
      },
      missingPaths: [],
    },
    {
      inspection: null,
      isCancelled: () => false,
      prevOutputPath: "",
      scanners: {
        scanUpdatePath: async () => {
          throw { code: "updateReadFolderFailed", raw: "scan failed" };
        },
        scanDriverFolder: async () => {
          throw new Error("unused");
        },
        previewRegFile: async () => {
          throw new Error("unused");
        },
        scanCustomFilePath: async () => {
          throw new Error("unused");
        },
      },
    }
  );

  assert.ok(res !== null);
  assert.deepEqual(res.queues.appsQueue.removeFamilies, ["App1"]);
  assert.equal(Object.getPrototypeOf(res.queues.featuresQueue.featureOverrides), null);
  assert.equal(Object.hasOwn(res.queues.featuresQueue.featureOverrides, "__proto__"), false);
  assert.equal(res.scanWarnings.length, 1);
  assert.equal(res.scanWarnings[0].kind, "updateItem");
  assert.equal(res.scanWarnings[0].error.code, "updateReadFolderFailed");
});

test("presetRelinker preserves beforeLogon phase on scripts, keeps null customSxsPath on override relink, and protects prototype on remove", () => {
  const sxsOverride = Object.create(null);
  sxsOverride["NetFx3"] = {
    enableAll: true,
    limitAccess: true,
    customSxsPath: "C:\\missing\\sxs",
  };
  const relinkedFeat = presetRelinker.relinkFeaturesSxs(
    {
      ...buildPlan.EMPTY_FEATURES_QUEUE,
      customSxsPath: null,
      featureOverrides: sxsOverride,
    },
    "C:\\missing\\sxs",
    "D:\\found\\sxs"
  );
  assert.equal(relinkedFeat.customSxsPath, null);
  assert.equal(relinkedFeat.featureOverrides["NetFx3"].customSxsPath, "D:\\found\\sxs");

  const relinkedPostSetup = presetRelinker.relinkPostSetupQueue(
    {
      ...buildPlan.EMPTY_POST_SETUP_QUEUE,
      items: [
        {
          id: "ps1",
          kind: "script",
          phase: "beforeLogon",
          enabled: true,
          sourcePath: "C:\\old\\prep.cmd",
          args: "",
          wingetId: null,
          displayName: "prep.cmd",
          wingetSource: "winget",
          wingetScope: "default",
        },
      ],
    },
    "C:\\old\\prep.cmd",
    {
      path: "D:\\new\\prep.cmd",
      fileName: "prep.cmd",
      kind: "script",
      extension: "cmd",
      sizeBytes: 42,
      suggestedArgs: "",
    }
  );
  assert.equal(relinkedPostSetup.items[0].phase, "beforeLogon");

  const unsafeOverrides = JSON.parse(
    '{"__proto__":{"enableAll":true,"customSxsPath":"C:\\\\missing\\\\sxs"},"NetFx3":{"enableAll":true,"customSxsPath":"C:\\\\missing\\\\sxs"}}'
  );
  const removed = presetRelinker.applyRemoveMissingPath(
    {
      id: "m1",
      kind: "featuresSxs",
      expectedDirectory: true,
      path: "C:\\missing\\sxs",
      parentPath: null,
    },
    {
      appsQueue: buildPlan.EMPTY_APPS_QUEUE,
      featuresQueue: {
        ...buildPlan.EMPTY_FEATURES_QUEUE,
        customSxsPath: null,
        featureOverrides: unsafeOverrides,
      },
      updatesQueue: buildPlan.EMPTY_UPDATES_QUEUE,
      driversQueue: buildPlan.EMPTY_DRIVERS_QUEUE,
      registryQueue: buildPlan.EMPTY_REGISTRY_QUEUE,
      filesQueue: buildPlan.EMPTY_FILES_QUEUE,
      postSetupQueue: buildPlan.EMPTY_POST_SETUP_QUEUE,
      output: buildPlan.DEFAULT_OUTPUT_OPTIONS,
      missingPresetPaths: [
        {
          id: "m1",
          kind: "featuresSxs",
          expectedDirectory: true,
          path: "C:\\missing\\sxs",
          parentPath: null,
        },
      ],
    }
  );
  assert.equal(Object.getPrototypeOf(removed.featuresQueue.featureOverrides), null);
  assert.equal(removed.featuresQueue.featureOverrides["NetFx3"].customSxsPath, null);
});

await testAsync("useLogStore awaits listen before get_logs, sorts/deduplicates merged entries, caps size, and resets on destroy", async () => {
  const order = [];
  let emitLog = null;
  let unlistenCalls = 0;

  const store = useLogStore.createLogStore({
    listen: async (_event, handler) => {
      order.push("listen");
      emitLog = (payload) => handler({ payload });
      return () => {
        unlistenCalls += 1;
      };
    },
    invoke: async () => {
      order.push("get_logs");
      // Live event arrives while get_logs is in flight (including a duplicate and out-of-order id)
      emitLog({ id: 3, timestamp: "00:00:03", level: "info", message: "live-3" });
      emitLog({ id: 2, timestamp: "00:00:02", level: "warn", message: "dup-2" });
      return [
        { id: 1, timestamp: "00:00:01", level: "info", message: "init-1" },
        { id: 2, timestamp: "00:00:02", level: "warn", message: "init-2" },
      ];
    },
    setTimeout: (fn, ms) => globalThis.setTimeout(fn, ms),
    clearTimeout: (id) => globalThis.clearTimeout(id),
  });

  await store.initLogStore();
  assert.deepEqual(order, ["listen", "get_logs"]);
  assert.deepEqual(
    store.getSnapshot().map((e) => [e.id, e.message]),
    [
      [1, "init-1"],
      [2, "init-2"],
      [3, "live-3"],
    ]
  );

  // Out-of-order batch after init still sorts by id and trims above MAX_LOG_ENTRIES
  for (let i = 4; i <= useLogStore.MAX_LOG_ENTRIES + 5; i += 1) {
    emitLog({ id: i, timestamp: "00:00:04", level: "info", message: `m-${i}` });
  }
  emitLog({ id: 0, timestamp: "00:00:00", level: "info", message: "late-0" });
  store.flushPending();
  const snap = store.getSnapshot();
  assert.equal(snap.length, useLogStore.MAX_LOG_ENTRIES);
  assert.equal(snap[0].id, 6);
  assert.equal(snap[snap.length - 1].id, useLogStore.MAX_LOG_ENTRIES + 5);

  store.destroyLogStore();
  assert.equal(unlistenCalls, 1);
  assert.deepEqual(store.getSnapshot(), []);
});

await testAsync("buildProgressStore tracks events and resets on destroy", async () => {
  let emitProgress = null;
  let unlistenCalls = 0;
  const store = buildProgressStore.createBuildProgressStore({
    listen: async (_event, handler) => {
      emitProgress = (payload) => handler({ payload });
      return () => {
        unlistenCalls += 1;
      };
    },
  });

  await store.initBuildProgressStore();
  emitProgress({
    step: 3,
    totalSteps: 9,
    phaseKey: "step_apps",
    percent: 33.6,
    message: "Removing apps",
  });
  assert.equal(store.getPercentSnapshot(), 34);
  assert.equal(store.getSnapshot()?.phaseKey, "step_apps");

  store.destroyBuildProgressStore();
  assert.equal(unlistenCalls, 1);
  assert.equal(store.getSnapshot(), null);
  assert.equal(store.getPercentSnapshot(), 0);
});

await testAsync("appUpdaterStore supports silent startup check, manual check error state, and install progress", async () => {
  let emitProgress = null;
  let scheduledFn = null;
  let checkCalls = 0;

  const store = appUpdaterStore.createAppUpdaterStore({
    listen: async (_event, handler) => {
      emitProgress = (payload) => handler({ payload });
      return () => {};
    },
    invoke: async (cmd) => {
      if (cmd === "check_app_update") {
        checkCalls += 1;
        if (checkCalls === 1) {
          throw new Error("offline");
        }
        return { version: "0.7.0", date: "2026-12-07", body: "Notes" };
      }
      if (cmd === "install_app_update") {
        emitProgress({ event: "progress", downloadedBytes: 512, totalBytes: 1024, percent: 50 });
        emitProgress({ event: "finished", downloadedBytes: 1024, totalBytes: 1024, percent: 100 });
        return null;
      }
      return null;
    },
    setTimeout: (fn) => {
      scheduledFn = fn;
      return 1;
    },
    clearTimeout: () => {},
  });

  await store.initAppUpdaterStore();
  assert.ok(typeof scheduledFn === "function");
  scheduledFn();
  await new Promise((r) => setTimeout(r, 0));
  // Silent check failure stays idle without flashing error
  assert.equal(store.getSnapshot().status, "idle");

  await store.checkForAppUpdate({ silent: false });
  assert.equal(store.getSnapshot().status, "available");
  assert.equal(store.getAvailableVersionSnapshot(), "0.7.0");

  await store.installAppUpdate(false);
  assert.equal(store.getSnapshot().status, "installing");
  assert.equal(store.getIsUpdatingSnapshot(), true);

  store.destroyAppUpdaterStore();
  assert.equal(store.getSnapshot().status, "idle");
});

await testAsync("External stores handle ref-counting, in-flight destroy, idempotent reset, and updater error/busy guards", async () => {
  // 1. useLogStore ref-counting, in-flight destroy cancellation, and clean re-init
  let deferredListenResolve = null;
  let unlistenCount = 0;
  let emitLog2 = null;
  let invokeCount = 0;
  const logStore2 = useLogStore.createLogStore({
    listen: () =>
      new Promise((resolve) => {
        deferredListenResolve = resolve;
      }),
    invoke: async () => {
      invokeCount += 1;
      return [{ id: 10, timestamp: "00:00:10", level: "info", message: `batch-${invokeCount}` }];
    },
    setTimeout: (fn, ms) => globalThis.setTimeout(fn, ms),
    clearTimeout: (id) => globalThis.clearTimeout(id),
  });

  const pendingInit = logStore2.initLogStore();
  logStore2.destroyLogStore(); // Destroy while listen() is still pending
  deferredListenResolve(() => {
    unlistenCount += 1;
  });
  await pendingInit;
  assert.equal(unlistenCount, 1);
  assert.equal(invokeCount, 0);
  assert.deepEqual(logStore2.getSnapshot(), []);

  // Re-init twice (refCount = 2) -> first destroy keeps store active, second tears down
  const logStore3 = useLogStore.createLogStore({
    listen: async (_ev, handler) => {
      emitLog2 = (payload) => handler({ payload });
      return () => {
        unlistenCount += 1;
      };
    },
    invoke: async () => [{ id: 1, timestamp: "00:00:01", level: "info", message: "first" }],
    setTimeout: (fn, ms) => globalThis.setTimeout(fn, ms),
    clearTimeout: (id) => globalThis.clearTimeout(id),
  });
  await logStore3.initLogStore();
  await logStore3.initLogStore();
  logStore3.destroyLogStore();
  assert.equal(unlistenCount, 1);
  emitLog2({ id: 2, timestamp: "00:00:02", level: "info", message: "second" });
  logStore3.flushPending();
  assert.equal(logStore3.getSnapshot().length, 2);
  logStore3.destroyLogStore();
  assert.equal(unlistenCount, 2);
  assert.deepEqual(logStore3.getSnapshot(), []);
  // Clean re-init accepts id 1 again because seenIds was reset
  await logStore3.initLogStore();
  assert.equal(logStore3.getSnapshot().length, 1);
  logStore3.destroyLogStore();

  // 2. buildProgressStore ref-counting, idempotent resetBuildProgress, and pending listen destroy
  let bpNotifications = 0;
  let bpUnlistenCalls = 0;
  let bpListenResolve = null;
  const bpStore = buildProgressStore.createBuildProgressStore({
    listen: () =>
      new Promise((resolve) => {
        bpListenResolve = resolve;
      }),
  });
  bpStore.subscribe(() => {
    bpNotifications += 1;
  });
  bpStore.resetBuildProgress(); // Already null -> must not notify
  assert.equal(bpNotifications, 0);

  const bpPending = bpStore.initBuildProgressStore();
  await bpStore.initBuildProgressStore(); // refCount = 2
  bpStore.destroyBuildProgressStore(); // refCount = 1, still initialized
  bpStore.destroyBuildProgressStore(); // refCount = 0, tears down before listen resolves
  bpListenResolve(() => {
    bpUnlistenCalls += 1;
  });
  await bpPending;
  assert.equal(bpUnlistenCalls, 1);

  // 3. appUpdaterStore: up-to-date, ApiErrorPayload preservation, busy guard, install failure, timer cleanup
  let clearedTimerId = null;
  let resolveSlowCheck = null;
  let invokeMode = "null";
  const updater2 = appUpdaterStore.createAppUpdaterStore({
    listen: async () => () => {},
    invoke: async (cmd) => {
      if (cmd === "check_app_update") {
        if (invokeMode === "null") return null;
        if (invokeMode === "error") {
          throw { code: "updaterCheckFailed", params: { details: "tls" }, raw: "tls" };
        }
        if (invokeMode === "available") {
          return { version: "0.8.0", date: "2026-12-08", body: null };
        }
        return new Promise((resolve) => {
          resolveSlowCheck = resolve;
        });
      }
      if (cmd === "install_app_update") {
        throw { code: "cannotUpdateDirtyWorkspace", raw: "dirty" };
      }
      return null;
    },
    setTimeout: () => 42,
    clearTimeout: (id) => {
      clearedTimerId = id;
    },
  });

  await updater2.initAppUpdaterStore();
  await updater2.checkForAppUpdate({ silent: false });
  assert.equal(updater2.getSnapshot().status, "up-to-date");

  invokeMode = "error";
  await updater2.checkForAppUpdate({ silent: false });
  assert.equal(updater2.getSnapshot().status, "error");
  assert.deepEqual(updater2.getSnapshot().error, {
    code: "updaterCheckFailed",
    params: { details: "tls" },
    raw: "tls",
  });

  invokeMode = "available";
  await updater2.checkForAppUpdate({ silent: false });
  assert.equal(updater2.getSnapshot().status, "available");

  // Blocked while other operation is busy
  await updater2.installAppUpdate(true);
  assert.equal(updater2.getSnapshot().status, "available");

  // Install error updates state to error
  await updater2.installAppUpdate(false);
  assert.equal(updater2.getSnapshot().status, "error");
  assert.equal(updater2.getSnapshot().error?.code, "cannotUpdateDirtyWorkspace");

  // Concurrent check ignored while checking & stale response ignored after destroy
  invokeMode = "slow";
  const pSlow1 = updater2.checkForAppUpdate({ silent: false });
  const pSlow2 = updater2.checkForAppUpdate({ silent: false });
  assert.equal(updater2.getSnapshot().status, "checking");
  updater2.destroyAppUpdaterStore();
  assert.equal(clearedTimerId, 42);
  resolveSlowCheck({ version: "9.9.9", date: null, body: null });
  await Promise.all([pSlow1, pSlow2]);
  assert.equal(updater2.getSnapshot().status, "idle");
});

await testAsync("Presets support full serialize->import round-trip, cancellation, global vs override relink, and UNSAFE_KEYS", async () => {
  const inspection = {
    sourcePath: "D:\\Win11.iso",
    sourceKind: "iso",
    installFileFormat: "wim",
    hasBootWim: true,
    hasSxs: true,
    totalSizeBytes: 5_000_000_000,
    editions: [],
    isValidWin11ClientX64: true,
    blockingReason: null,
  };
  const sxsOverrides = Object.create(null);
  sxsOverrides["NetFx3"] = {
    enableAll: true,
    limitAccess: false,
    customSxsPath: "D:\\custom\\sxs",
  };
  const capOverrides = Object.create(null);
  capOverrides["OpenSSH.Client~~~~0.0.1.0"] = {
    limitAccess: true,
    customSxsPath: null,
  };

  const queuesIn = {
    appsQueue: {
      removeFamilies: ["Microsoft.BingNews_8wekyb3d8bbwe"],
      addPackages: [
        {
          packagePath: "C:\\Apps\\App.msix",
          dependencyPaths: ["C:\\Apps\\Dep.appx"],
          licensePath: null,
          skipLicense: true,
          regionAll: true,
          stubOption: "None",
        },
      ],
    },
    featuresQueue: {
      ...buildPlan.EMPTY_FEATURES_QUEUE,
      enableFeatures: ["NetFx3"],
      disableFeatures: ["WorkFolders-Client"],
      addCapabilities: ["OpenSSH.Client~~~~0.0.1.0"],
      removeCapabilities: ["Hello.Face.20134~~~~0.0.1.0"],
      customSxsPath: "D:\\default\\sxs",
      featureOverrides: sxsOverrides,
      capabilityOverrides: capOverrides,
    },
    servicesQueue: {
      changes: [{ name: "DiagTrack", startType: "disabled" }],
    },
    updatesQueue: {
      items: [
        {
          path: "C:\\Updates\\kb.msu",
          isDirectory: false,
          kind: "msu",
          packageCount: 1,
          totalBytes: 1024,
        },
      ],
      runComponentCleanup: true,
      cleanupResetBase: false,
    },
    driversQueue: {
      items: [
        {
          path: "C:\\Drivers\\Net",
          isDirectory: true,
          infCount: 1,
          sampleInfs: ["net.inf"],
          totalBytes: 2048,
          recurse: true,
          forceUnsigned: false,
          injectToInstallWim: true,
          injectToBootWim: true,
        },
      ],
      removePublishedNames: ["oem3.inf"],
    },
    registryQueue: {
      regFiles: [
        {
          id: "r1",
          path: "C:\\Reg\\tweak.reg",
          fileName: "tweak.reg",
          enabled: true,
          preview: null,
          readError: null,
        },
      ],
    },
    filesQueue: {
      items: [
        {
          id: "f1",
          sourcePath: "C:\\Files\\tool.exe",
          isDirectory: false,
          fileCount: 1,
          totalBytes: 512,
          target: "isoRoot",
          destinationPath: "Tools",
          conflictPolicy: "overwrite",
        },
      ],
    },
    postSetupQueue: {
      items: [
        {
          id: "ps1",
          kind: "script",
          phase: "beforeLogon",
          enabled: true,
          sourcePath: "C:\\Scripts\\prep.cmd",
          args: "/S",
          wingetId: null,
          displayName: "prep.cmd",
          wingetSource: "winget",
          wingetScope: "default",
        },
        {
          id: "ps2",
          kind: "winget",
          phase: "firstLogon",
          enabled: true,
          sourcePath: null,
          args: "--silent",
          wingetId: "7zip.7zip",
          displayName: "7-Zip",
          wingetSource: "winget",
          wingetScope: "machine",
        },
      ],
      firstLogonMode: "runOnce",
      cleanupTempFiles: true,
      waitForNetwork: true,
      elevateFirstLogon: false,
    },
    output: {
      target: "iso",
      installFormat: "esd",
      outputPath: "D:\\Out\\custom.iso",
      autounattendPath: "C:\\Unattend\\autounattend.xml",
      addGenericEiCfg: true,
      uefiNoPrompt: false,
      volumeLabel: "WIN11_RT",
    },
  };

  const preset = presetSerializer.serializeStudioPreset({
    queues: queuesIn,
    inspection,
    selectedEdition: {
      index: 1,
      name: "Windows 11 Pro",
      description: "Pro",
      architecture: "x64",
      sizeBytes: 5_000_000_000,
    },
    catalog: null,
    createdAt: "2026-12-07T00:00:00.000Z",
  });

  const scanners = {
    scanUpdatePath: async (p) => ({
      path: p,
      isDirectory: false,
      kind: "msu",
      packageCount: 1,
      totalBytes: 1024,
    }),
    scanDriverFolder: async (p) => ({
      path: p,
      isDirectory: true,
      infCount: 1,
      sampleInfs: ["net.inf"],
      totalBytes: 2048,
    }),
    previewRegFile: async () => ({
      valid: true,
      format: "regedit5",
      totalSet: 1,
      totalDelete: 0,
      warnings: [],
      errors: [],
      operations: [],
      truncated: false,
    }),
    scanCustomFilePath: async (p) => ({
      path: p,
      isDirectory: false,
      fileCount: 1,
      totalBytes: 512,
    }),
  };

  const imported = await presetImporter.importPresetQueues(
    { preset, missingPaths: [] },
    {
      inspection,
      isCancelled: () => false,
      prevOutputPath: "D:\\prev.iso",
      scanners,
    }
  );
  assert.ok(imported !== null);
  assert.equal(imported.scanWarnings.length, 0);
  assert.deepEqual(imported.queues.appsQueue.removeFamilies, queuesIn.appsQueue.removeFamilies);
  assert.equal(imported.queues.featuresQueue.featureOverrides["NetFx3"].limitAccess, false);
  assert.equal(imported.queues.servicesQueue.changes[0].name, "DiagTrack");
  assert.equal(imported.queues.updatesQueue.runComponentCleanup, true);
  assert.equal(imported.queues.driversQueue.items[0].injectToBootWim, true);
  assert.equal(imported.queues.registryQueue.regFiles[0].enabled, true);
  assert.equal(imported.queues.filesQueue.items[0].target, "isoRoot");
  assert.equal(imported.queues.postSetupQueue.items[0].phase, "beforeLogon");
  assert.equal(imported.queues.postSetupQueue.items[1].wingetId, "7zip.7zip");
  assert.equal(imported.queues.postSetupQueue.elevateFirstLogon, false);
  assert.equal(imported.queues.output.volumeLabel, "WIN11_RT");
  assert.equal(imported.queues.output.outputPath, "D:\\prev.iso");

  const cfgFromImported = buildPlan.buildConfigFromQueues({
    inspection,
    selectedIndex: 1,
    outputPath: "D:\\out.iso",
    queues: imported.queues,
  });
  assert.equal(cfgFromImported.postSetup.elevateFirstLogon, false);

  // Legacy preset omitting postSetup.elevateFirstLogon defaults to true
  const legacyPreset = {
    ...preset,
    postSetup: {
      items: preset.postSetup.items,
      firstLogonMode: "runOnce",
      cleanupTempFiles: true,
      waitForNetwork: true,
    },
  };
  const importedLegacy = await presetImporter.importPresetQueues(
    { preset: legacyPreset, missingPaths: [] },
    {
      inspection,
      isCancelled: () => false,
      prevOutputPath: "D:\\prev.iso",
      scanners,
    }
  );
  assert.ok(importedLegacy !== null);
  assert.equal(importedLegacy.queues.postSetupQueue.elevateFirstLogon, true);

  // Cancellation during import returns null
  const cancelled = await presetImporter.importPresetQueues(
    { preset, missingPaths: [] },
    {
      inspection,
      isCancelled: () => true,
      prevOutputPath: "",
      scanners,
    }
  );
  assert.equal(cancelled, null);

  // Global SxS relink updates customSxsPath AND matching overrides, preserving null prototype
  const relinkedGlobal = presetRelinker.relinkFeaturesSxs(
    imported.queues.featuresQueue,
    "D:\\default\\sxs",
    "E:\\new\\sxs"
  );
  assert.equal(relinkedGlobal.customSxsPath, "E:\\new\\sxs");
  assert.equal(relinkedGlobal.featureOverrides["NetFx3"].customSxsPath, "D:\\custom\\sxs");
  assert.equal(Object.getPrototypeOf(relinkedGlobal.featureOverrides), null);
  assert.equal(Object.getPrototypeOf(relinkedGlobal.capabilityOverrides), null);

  // Explicit UNSAFE_KEYS check for constructor/prototype/__proto__
  for (const unsafeKey of ["__proto__", "constructor", "prototype"]) {
    assert.ok(buildPlan.UNSAFE_KEYS.has(unsafeKey));
  }
});

test("useVariableVirtualList pure helpers compute prefix sums and ranges for variable-height rows", () => {
  const emptyOffsets = virtualList.buildPrefixSums(0, () => 40);
  assert.equal(emptyOffsets.length, 1);
  assert.deepEqual(
    virtualList.computeVirtualRange({
      count: 0,
      offsets: emptyOffsets,
      scrollOffset: 0,
      viewportHeight: 400,
      overscan: 4,
    }),
    {
      startIndex: 0,
      endIndex: 0,
      topSpacerHeight: 0,
      bottomSpacerHeight: 0,
      totalHeight: 0,
    }
  );

  // 10 items with alternating heights: 30, 80, 30, 80...
  const heights = [30, 80, 30, 80, 30, 80, 30, 80, 30, 80];
  const offsets = virtualList.buildPrefixSums(heights.length, (i) => heights[i]);
  assert.equal(offsets[0], 0);
  assert.equal(offsets[10], 550);

  const mid = virtualList.computeVirtualRange({
    count: 10,
    offsets,
    scrollOffset: 150,
    viewportHeight: 140,
    overscan: 1,
  });
  // Row 3 starts at 140 (ends at 220), row 4 (220..250), row 5 (250..330) -> raw [3, 6)
  // With overscan=1 -> [2, 7)
  assert.equal(mid.startIndex, 2);
  assert.equal(mid.endIndex, 7);
  assert.equal(mid.topSpacerHeight, offsets[2]);
  assert.equal(mid.bottomSpacerHeight, offsets[10] - offsets[7]);
  assert.equal(mid.totalHeight, 550);

  // Scroll past end clamps safely
  const atEnd = virtualList.computeVirtualRange({
    count: 10,
    offsets,
    scrollOffset: 9999,
    viewportHeight: 200,
    overscan: 2,
  });
  assert.equal(atEnd.endIndex, 10);
  assert.equal(atEnd.bottomSpacerHeight, 0);

  // Dynamic height resize shifts subsequent offsets accurately
  heights[2] = 120;
  const resized = virtualList.buildPrefixSums(heights.length, (i) => heights[i]);
  assert.equal(resized[10], 640);

  // Direct helper edge cases: zero/negative/NaN heights clamp to >= 1, negative/NaN scroll, overscan=0, 1-item list, 5000-row invariant
  const clampedOffsets = virtualList.buildPrefixSums(4, (i) => [-5, 0, Number.NaN, 25][i]);
  assert.deepEqual(Array.from(clampedOffsets), [0, 1, 2, 3, 28]);
  assert.equal(virtualList.findStartIndex(clampedOffsets, 4, -50), 0);
  assert.equal(virtualList.findStartIndex(clampedOffsets, 4, Number.NaN), 0);
  assert.equal(virtualList.findStartIndex(clampedOffsets, 4, 999), 3);
  assert.equal(virtualList.findEndIndex(clampedOffsets, 4, 0), 0);
  assert.equal(virtualList.findEndIndex(clampedOffsets, 4, Number.NaN), 0);
  assert.equal(virtualList.findEndIndex(clampedOffsets, 4, 999), 4);

  const single = virtualList.computeVirtualRange({
    count: 1,
    offsets: virtualList.buildPrefixSums(1, () => 48),
    scrollOffset: 0,
    viewportHeight: 200,
    overscan: 0,
  });
  assert.deepEqual(single, {
    startIndex: 0,
    endIndex: 1,
    topSpacerHeight: 0,
    bottomSpacerHeight: 0,
    totalHeight: 48,
  });

  const manyCount = 5000;
  const manyOffsets = virtualList.buildPrefixSums(manyCount, (i) => 28 + ((i * 17) % 65));
  const manyRange = virtualList.computeVirtualRange({
    count: manyCount,
    offsets: manyOffsets,
    scrollOffset: 42_000,
    viewportHeight: 600,
    overscan: 4,
  });
  assert.ok(manyRange.startIndex < manyRange.endIndex && manyRange.endIndex <= manyCount);
  let visibleSum = 0;
  for (let i = manyRange.startIndex; i < manyRange.endIndex; i += 1) {
    visibleSum += manyOffsets[i + 1] - manyOffsets[i];
  }
  assert.equal(
    manyRange.topSpacerHeight + visibleSum + manyRange.bottomSpacerHeight,
    manyRange.totalHeight
  );
});

test("Phase 5 utility edge cases (formatBytes, win11Version, driverCategories, destinationValidation, clampMenuPosition, makeItemId)", () => {
  i18n.changeLanguage("en");
  assert.equal(format.formatBytes(0), "0 B");
  assert.equal(format.formatBytes(-50), "0 B");
  assert.equal(format.formatBytes(Number.NaN), "0 B");
  assert.equal(format.formatBytes(Number.POSITIVE_INFINITY), "0 B");
  assert.equal(format.formatBytes(1023.6), "1 KB");
  assert.equal(format.formatBytes(1024 * 1024 - 1), "1.0 MB");
  assert.equal(format.formatBytes(1024 * 1024 * 1024 - 1), "1.00 GB");

  assert.equal(win11Version.resolveWin11Version(undefined), "26H2");
  assert.equal(win11Version.resolveWin11Version(Number.NaN), "26H2");
  assert.equal(win11Version.resolveWin11Version(19044), "26H2");

  assert.equal(
    driverCategories.driverCategoryLabelKey(" Network "),
    "screens.drivers.categories.network"
  );
  assert.equal(
    driverCategories.driverCategoryLabelKey("toString"),
    "screens.drivers.categories.other"
  );
  assert.equal(
    driverCategories.driverCategoryLabelKey("__proto__"),
    "screens.drivers.categories.other"
  );
  assert.equal(driverCategories.driverCategoryLabelKey(null), "screens.drivers.categories.other");
  assert.equal(driverCategories.driverCategoryLabelKey(undefined), "screens.drivers.categories.other");
  assert.equal(driverCategories.driverCategoryLabelKey("   "), "screens.drivers.categories.other");
  for (const [cat, expectedKey] of Object.entries(driverCategories.DRIVER_CATEGORY_KEYS)) {
    assert.equal(driverCategories.driverCategoryLabelKey(cat), expectedKey);
    assert.equal(driverCategories.driverCategoryLabelKey(cat.toUpperCase()), expectedKey);
  }

  i18n.changeLanguage("ru");
  assert.equal(format.formatBytes(0), "0 Б");
  assert.equal(format.formatBytes(1023.6), "1 КБ");
  assert.equal(format.formatBytes(1024 * 1024 - 1), "1.0 МБ");
  assert.equal(format.formatBytes(1024 * 1024 * 1024 - 1), "1.00 ГБ");
  i18n.changeLanguage("en");

  assert.equal(destinationValidation.getBaseName(null), "");
  assert.equal(destinationValidation.getBaseName("///\\\\\\"), "");
  assert.equal(
    destinationValidation.validateDestinationClient(
      "installWim",
      "Users\\Default",
      "NTUSER.DAT.LOG1"
    ).errorKey,
    "invalidDestProtected"
  );
  assert.equal(
    destinationValidation.validateDestinationClient(
      "installWim",
      "Users\\Default",
      "session.regtrans-ms"
    ).errorKey,
    "invalidDestProtected"
  );
  assert.equal(
    destinationValidation.validateDestinationClient(
      "isoRoot",
      "efi\\boot",
      "bootx64.efi"
    ).errorKey,
    "invalidDestProtected"
  );
  assert.equal(
    destinationValidation.validateDestinationClient(
      "isoRoot",
      "boot",
      "BCD"
    ).errorKey,
    "invalidDestProtected"
  );

  // Out-of-viewport anchor and non-finite inputs clamp inside viewport
  const clampedOob = contextMenu.clampMenuPosition(2500, 1800, 200, 180, 1280, 800);
  assert.equal(clampedOob.left, 1072);
  assert.equal(clampedOob.top, 612);
  const clampedNan = contextMenu.clampMenuPosition(
    Number.NaN,
    Number.NEGATIVE_INFINITY,
    200,
    180,
    1280,
    800
  );
  assert.equal(clampedNan.left, 8);
  assert.equal(clampedNan.top, 8);

  const idA = idUtils.makeItemId("seed");
  const idB = idUtils.makeItemId("seed");
  assert.ok(idA.length > 0 && idB.length > 0 && idA !== idB);
});

function walkSourceFiles(dirPath) {
  const out = [];
  for (const entry of fs.readdirSync(dirPath, { withFileTypes: true })) {
    const full = path.join(dirPath, entry.name);
    if (entry.isDirectory()) {
      out.push(...walkSourceFiles(full));
    } else if (/\.(ts|tsx|css)$/.test(entry.name)) {
      out.push(full);
    }
  }
  return out;
}

test("Phase 6 CSS contrast, motion tokens, reduced-motion, and frontend invariants", () => {
  const cssPath = path.join(rootDir, "src", "index.css");
  const css = fs.readFileSync(cssPath, "utf8");

  // Danger foreground contrast tokens
  assert.match(css, /--color-status-danger-fg:\s*rgb\(var\(--status-danger-fg-rgb\)\)/);
  assert.match(css, /:root\s*\{[\s\S]*--status-danger-fg-rgb:\s*255\s+255\s+255;/);
  assert.match(css, /html\.dark\s*\{[\s\S]*--status-danger-fg-rgb:\s*0\s+0\s+0;/);

  // Motion tokens synchronized with MOTION_DURATION_MS
  const d = motion.MOTION_DURATION_MS;
  assert.match(css, new RegExp(`--motion-duration-modal-exit:\\s*${d.modalExit}ms;`));
  assert.match(css, new RegExp(`--motion-duration-drawer-close:\\s*${d.drawerClose}ms;`));
  assert.match(css, new RegExp(`--motion-duration-menu-exit:\\s*${d.menuExit}ms;`));
  assert.match(css, new RegExp(`--motion-duration-normal:\\s*${d.flipReorder}ms;`));
  assert.match(css, new RegExp(`--motion-duration-theme:\\s*${d.themeTransition}ms;`));
  assert.match(css, new RegExp(`--motion-duration-spin:\\s*${d.spin}ms;`));

  // Keyframes end with transform: none to avoid stuck stacking contexts
  for (const kf of ["fluent-modal-enter", "fluent-menu-enter", "fluent-item-enter"]) {
    const match = css.match(new RegExp(`@keyframes\\s+${kf}\\s*\\{[\\s\\S]*?to\\s*\\{([^}]*)\\}`));
    assert.ok(match, `Missing keyframe ${kf}`);
    assert.match(match[1], /transform:\s*none;/, `${kf} must end with transform: none`);
  }

  // No global theme-transitioning * selector, no will-change, no stroke-dashoffset
  assert.ok(!/html\.theme-transitioning\s*\*/.test(css), "html.theme-transitioning * must not exist");
  assert.ok(!css.includes("will-change:"), "Permanent will-change must not exist in index.css");
  assert.ok(!css.includes("stroke-dashoffset"), "Non-composited stroke-dashoffset must not exist");

  // Reduced motion block suppresses EVERY .animate-* class (defined in CSS or used in TSX),
  // sidebar icon animations, and resets transition/animation delays and durations
  const rmIdx = css.indexOf("@media (prefers-reduced-motion: reduce)");
  assert.ok(rmIdx !== -1, "Missing prefers-reduced-motion block");
  const rmBlock = css.slice(rmIdx);
  const definedAnimClasses = [...new Set([...css.matchAll(/\.(animate-[a-z0-9-]+)/g)].map((m) => m[1]))];
  assert.ok(definedAnimClasses.length >= 10, "Expected CSS animation classes");
  for (const cls of definedAnimClasses) {
    assert.ok(
      rmBlock.includes(`.${cls}`),
      `prefers-reduced-motion must suppress CSS class .${cls}`
    );
  }
  assert.ok(
    rmBlock.includes('svg[data-animating="true"] [class*="sidebar-icon-"]'),
    "prefers-reduced-motion must suppress sidebar icon animations"
  );
  assert.ok(rmBlock.includes("transition-duration: 0.01ms !important"), "prefers-reduced-motion must collapse transition-duration");
  assert.ok(rmBlock.includes("transition-delay: 0ms !important"), "prefers-reduced-motion must reset transition-delay");
  assert.ok(rmBlock.includes("animation-delay: 0ms !important"), "prefers-reduced-motion must reset animation-delay");

  // Across all src/ files: no transition-all, no bg-status-danger text-white, no onAnimationIteration,
  // and every animate-* class used in code is covered by prefers-reduced-motion
  const srcFiles = walkSourceFiles(path.join(rootDir, "src"));
  assert.ok(srcFiles.length > 0);
  for (const file of srcFiles) {
    const rel = path.relative(rootDir, file);
    const content = fs.readFileSync(file, "utf8");
    assert.ok(!content.includes("transition-all"), `Unexpected transition-all in ${rel}`);
    assert.ok(!/bg-status-danger[^\n"]*text-white/.test(content), `Unexpected bg-status-danger text-white in ${rel}`);
    assert.ok(!content.includes("onAnimationIteration"), `Unexpected onAnimationIteration in ${rel}`);
    if (/\.(ts|tsx)$/.test(file)) {
      for (const m of content.matchAll(/\b(animate-[a-z0-9-]+)/g)) {
        assert.ok(
          rmBlock.includes(`.${m[1]}`),
          `Animation class ${m[1]} used in ${rel} must be suppressed in prefers-reduced-motion`
        );
      }
    }
  }

  // motion.prefersReducedMotion() helper respects matchMedia safely
  const prevMatchMedia = mockWindow.matchMedia;
  try {
    delete mockWindow.matchMedia;
    assert.equal(motion.prefersReducedMotion(), false);
    mockWindow.matchMedia = () => ({ matches: false });
    assert.equal(motion.prefersReducedMotion(), false);
    mockWindow.matchMedia = (q) => ({ matches: q === "(prefers-reduced-motion: reduce)" });
    assert.equal(motion.prefersReducedMotion(), true);
  } finally {
    if (prevMatchMedia === undefined) {
      delete mockWindow.matchMedia;
    } else {
      mockWindow.matchMedia = prevMatchMedia;
    }
  }
});

console.log(`Frontend unit tests passed: ${passed} suites.`);
