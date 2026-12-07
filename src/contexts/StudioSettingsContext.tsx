import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { invoke } from "@tauri-apps/api/core";
import { useTranslation } from "react-i18next";
import {
  detectSystemLanguage,
  persistCachedLanguage,
  resolveInitialLanguage,
} from "../i18n";
import { toBackendError } from "../utils/backendErrors";
import { MOTION_DURATION_MS, prefersReducedMotion } from "../utils/motion";
import type {
  AppLanguage,
  AppSettings,
  AppTheme,
  BackendErrorValue,
  EnvironmentStatus,
  WorkspaceStorageStats,
} from "../types/studio";

const THEME_CYCLE: AppTheme[] = ["system", "light", "dark"];

interface StudioSettingsContextValue {
  settings: AppSettings;
  envStatus: EnvironmentStatus | null;
  recovering: boolean;
  recoveryError: BackendErrorValue | null;
  clearingStorage: boolean;
  refreshEnvironment: () => Promise<void>;
  handleLanguageChange: (lang: AppLanguage) => Promise<void>;
  handleCycleTheme: () => Promise<void>;
  handleSaveSettings: (updated: AppSettings) => Promise<void>;
  handleRecoverWorkspace: (isBlockedByOtherBusy?: boolean) => Promise<void>;
  clearWorkspaceStorage: (
    target: "cache" | "downloads"
  ) => Promise<WorkspaceStorageStats>;
}

const StudioSettingsContext =
  createContext<StudioSettingsContextValue | null>(null);

export function StudioSettingsProvider({ children }: { children: ReactNode }) {
  const { i18n } = useTranslation();
  const [settings, setSettings] = useState<AppSettings>(() => ({
    workspaceDir: "",
    oscdimgPath: null,
    theme: "system",
    language: resolveInitialLanguage(),
  }));
  const [envStatus, setEnvStatus] = useState<EnvironmentStatus | null>(null);
  const [recovering, setRecovering] = useState(false);
  const [recoveryError, setRecoveryError] =
    useState<BackendErrorValue | null>(null);
  const [clearingStorage, setClearingStorage] = useState(false);

  const settingsLoadedRef = useRef(false);
  const settingsRef = useRef(settings);
  settingsRef.current = settings;
  const recoveringRef = useRef(false);
  const clearingStorageRef = useRef(false);
  const userTouchedLanguageRef = useRef(false);
  const userTouchedThemeRef = useRef(false);
  const themeTransitionTimerRef = useRef<number | null>(null);

  const applyDomTheme = useCallback((theme: AppTheme, animate = false) => {
    const prefersDark = window.matchMedia(
      "(prefers-color-scheme: dark)"
    ).matches;
    const shouldDark =
      theme === "dark" || (theme === "system" && prefersDark);
    const root = document.documentElement;
    const changed = root.classList.contains("dark") !== shouldDark;

    if (animate && changed && !prefersReducedMotion()) {
      root.classList.add("theme-transitioning");
      if (themeTransitionTimerRef.current !== null) {
        window.clearTimeout(themeTransitionTimerRef.current);
      }
      themeTransitionTimerRef.current = window.setTimeout(() => {
        themeTransitionTimerRef.current = null;
        root.classList.remove("theme-transitioning");
      }, MOTION_DURATION_MS.themeTransition);
    }

    root.classList.toggle("dark", shouldDark);
  }, []);

  const refreshEnvironment = useCallback(async () => {
    try {
      const status = await invoke<EnvironmentStatus>("check_environment");
      setEnvStatus(status);
    } catch {
      // ignore outside tauri
    }
  }, []);

  useEffect(() => {
    let active = true;

    const init = async () => {
      try {
        const loadedSettings = await invoke<AppSettings>("get_settings");
        if (!active) return;

        const loadedLang: AppLanguage =
          loadedSettings.language === "ru" || loadedSettings.language === "en"
            ? loadedSettings.language
            : detectSystemLanguage();

        const effectiveLang: AppLanguage = userTouchedLanguageRef.current
          ? settingsRef.current.language === "en"
            ? "en"
            : "ru"
          : loadedLang;
        const effectiveTheme: AppTheme = userTouchedThemeRef.current
          ? settingsRef.current.theme
          : loadedSettings.theme;

        const mergedSettings: AppSettings = {
          ...loadedSettings,
          language: effectiveLang,
          theme: effectiveTheme,
        };

        settingsLoadedRef.current = true;
        setSettings(mergedSettings);

        await i18n.changeLanguage(effectiveLang);
        persistCachedLanguage(effectiveLang);
        applyDomTheme(effectiveTheme, false);

        if (
          (userTouchedLanguageRef.current || userTouchedThemeRef.current) &&
          mergedSettings.workspaceDir.trim()
        ) {
          invoke("save_settings", { newSettings: mergedSettings }).catch(() => {});
        }

        const status = await invoke<EnvironmentStatus>("check_environment");
        if (active) setEnvStatus(status);
      } catch {
        if (active && !userTouchedThemeRef.current) {
          applyDomTheme("system", false);
        }
      }
    };

    void init();

    const media = window.matchMedia("(prefers-color-scheme: dark)");
    const onMediaChange = () => {
      if (settingsRef.current.theme === "system") {
        applyDomTheme("system", true);
      }
    };
    media.addEventListener("change", onMediaChange);

    return () => {
      active = false;
      media.removeEventListener("change", onMediaChange);
      if (themeTransitionTimerRef.current !== null) {
        window.clearTimeout(themeTransitionTimerRef.current);
        themeTransitionTimerRef.current = null;
      }
      document.documentElement.classList.remove("theme-transitioning");
    };
  }, [applyDomTheme, i18n]);

  const handleLanguageChange = useCallback(
    async (lang: AppLanguage) => {
      userTouchedLanguageRef.current = true;
      await i18n.changeLanguage(lang);
      persistCachedLanguage(lang);
      const updated: AppSettings = { ...settingsRef.current, language: lang };
      setSettings((prev) => ({ ...prev, language: lang }));
      if (!settingsLoadedRef.current || !updated.workspaceDir.trim()) {
        return;
      }
      try {
        await invoke("save_settings", { newSettings: updated });
      } catch {
        // ignore outside tauri
      }
    },
    [i18n]
  );

  const handleCycleTheme = useCallback(async () => {
    userTouchedThemeRef.current = true;
    const cur = settingsRef.current;
    const idx = THEME_CYCLE.indexOf(cur.theme);
    const nextTheme = THEME_CYCLE[(idx + 1) % THEME_CYCLE.length];
    setSettings((prev) => ({ ...prev, theme: nextTheme }));
    applyDomTheme(nextTheme, true);
    try {
      await invoke("set_app_theme", { theme: nextTheme });
    } catch {
      // ignore outside tauri
    }
  }, [applyDomTheme]);

  const handleSaveSettings = useCallback(
    async (updated: AppSettings) => {
      const saved = await invoke<AppSettings>("save_settings", {
        newSettings: updated,
      });
      settingsLoadedRef.current = true;
      setSettings(saved);
      applyDomTheme(saved.theme, true);
    },
    [applyDomTheme]
  );

  const handleRecoverWorkspace = useCallback(
    async (isBlockedByOtherBusy = false) => {
      if (recoveringRef.current || isBlockedByOtherBusy) return;
      recoveringRef.current = true;
      setRecovering(true);
      setRecoveryError(null);
      try {
        await invoke("recover_workspace");
        await refreshEnvironment();
      } catch (err) {
        setRecoveryError(toBackendError(err));
      } finally {
        recoveringRef.current = false;
        setRecovering(false);
      }
    },
    [refreshEnvironment]
  );

  const clearWorkspaceStorage = useCallback(
    async (target: "cache" | "downloads"): Promise<WorkspaceStorageStats> => {
      if (clearingStorageRef.current) {
        throw new Error("Storage cleanup already in progress");
      }
      clearingStorageRef.current = true;
      setClearingStorage(true);
      try {
        const next = await invoke<WorkspaceStorageStats>(
          "clear_workspace_storage",
          { target }
        );
        await refreshEnvironment();
        return next;
      } finally {
        clearingStorageRef.current = false;
        setClearingStorage(false);
      }
    },
    [refreshEnvironment]
  );

  const value = useMemo<StudioSettingsContextValue>(
    () => ({
      settings,
      envStatus,
      recovering,
      recoveryError,
      clearingStorage,
      refreshEnvironment,
      handleLanguageChange,
      handleCycleTheme,
      handleSaveSettings,
      handleRecoverWorkspace,
      clearWorkspaceStorage,
    }),
    [
      settings,
      envStatus,
      recovering,
      recoveryError,
      clearingStorage,
      refreshEnvironment,
      handleLanguageChange,
      handleCycleTheme,
      handleSaveSettings,
      handleRecoverWorkspace,
      clearWorkspaceStorage,
    ]
  );

  return (
    <StudioSettingsContext.Provider value={value}>
      {children}
    </StudioSettingsContext.Provider>
  );
}

export function useStudioSettings(): StudioSettingsContextValue {
  const ctx = useContext(StudioSettingsContext);
  if (!ctx) {
    throw new Error(
      "useStudioSettings must be used within StudioSettingsProvider"
    );
  }
  return ctx;
}
