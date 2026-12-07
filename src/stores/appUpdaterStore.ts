import { useSyncExternalStore } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { toBackendError } from "../utils/backendErrors";
import type {
  AppUpdateInfo,
  AppUpdateProgress,
  BackendErrorValue,
} from "../types/studio";

export type AppUpdateStatus =
  | "idle"
  | "checking"
  | "up-to-date"
  | "available"
  | "downloading"
  | "installing"
  | "error";

export interface AppUpdaterSnapshot {
  status: AppUpdateStatus;
  availableUpdate: AppUpdateInfo | null;
  downloadProgress: {
    percent: number | null;
    downloadedBytes: number;
  };
  error: BackendErrorValue | null;
}

export interface AppUpdaterStoreDeps {
  listen: <T>(
    event: string,
    handler: (event: { payload: T }) => void
  ) => Promise<UnlistenFn>;
  invoke: <T>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
  setTimeout: (fn: () => void, ms: number) => number;
  clearTimeout: (id: number) => void;
}

const defaultDeps: AppUpdaterStoreDeps = {
  listen: (event, handler) => listen(event, handler),
  invoke: (cmd, args) => invoke(cmd, args),
  setTimeout: (fn, ms) => window.setTimeout(fn, ms),
  clearTimeout: (id) => window.clearTimeout(id),
};

const INITIAL_SNAPSHOT: AppUpdaterSnapshot = {
  status: "idle",
  availableUpdate: null,
  downloadProgress: { percent: null, downloadedBytes: 0 },
  error: null,
};

const STARTUP_CHECK_DELAY_MS = 2500;

export function createAppUpdaterStore(
  deps: AppUpdaterStoreDeps = defaultDeps
) {
  let snapshot: AppUpdaterSnapshot = INITIAL_SNAPSHOT;
  let initialized = false;
  let refCount = 0;
  let initToken = 0;
  let checkSeq = 0;
  let unlistenFn: UnlistenFn | null = null;
  let startupTimer: number | null = null;
  const listeners = new Set<() => void>();

  function notifyListeners() {
    for (const listener of listeners) {
      listener();
    }
  }

  function updateSnapshot(next: AppUpdaterSnapshot) {
    snapshot = next;
    notifyListeners();
  }

  async function checkForAppUpdate(options?: { silent?: boolean }): Promise<void> {
    const silent = Boolean(options?.silent);
    if (
      snapshot.status === "checking" ||
      snapshot.status === "downloading" ||
      snapshot.status === "installing"
    ) {
      return;
    }

    const myCheckSeq = ++checkSeq;
    const myToken = initToken;

    if (!silent) {
      updateSnapshot({
        ...snapshot,
        status: "checking",
        availableUpdate: null,
        error: null,
      });
    }

    try {
      const update = await deps.invoke<AppUpdateInfo | null>("check_app_update");
      if (myCheckSeq !== checkSeq || (initialized && myToken !== initToken)) {
        return;
      }
      if (update?.version) {
        updateSnapshot({
          ...snapshot,
          status: "available",
          availableUpdate: update,
          error: null,
        });
      } else if (!silent) {
        updateSnapshot({
          ...snapshot,
          status: "up-to-date",
          availableUpdate: null,
          error: null,
        });
      }
    } catch (err) {
      if (myCheckSeq !== checkSeq || (initialized && myToken !== initToken)) {
        return;
      }
      if (!silent) {
        updateSnapshot({
          ...snapshot,
          status: "error",
          error: toBackendError(err),
        });
      }
    }
  }

  async function installAppUpdate(
    isBlockedByOtherBusy = false
  ): Promise<void> {
    if (
      isBlockedByOtherBusy ||
      !snapshot.availableUpdate ||
      snapshot.status === "downloading" ||
      snapshot.status === "installing"
    ) {
      return;
    }

    const myToken = initToken;
    updateSnapshot({
      ...snapshot,
      status: "downloading",
      downloadProgress: { percent: 0, downloadedBytes: 0 },
      error: null,
    });

    try {
      await deps.invoke("install_app_update");
    } catch (err) {
      if (initialized && myToken !== initToken) return;
      updateSnapshot({
        ...snapshot,
        status: "error",
        error: toBackendError(err),
      });
    }
  }

  async function initAppUpdaterStore(): Promise<void> {
    refCount += 1;
    if (initialized) return;
    initialized = true;
    const myToken = ++initToken;

    startupTimer = deps.setTimeout(() => {
      startupTimer = null;
      if (myToken !== initToken || !initialized) return;
      void checkForAppUpdate({ silent: true });
    }, STARTUP_CHECK_DELAY_MS);

    try {
      const fn = await deps.listen<AppUpdateProgress>(
        "app-update-progress",
        (event) => {
          if (myToken !== initToken || !initialized) return;
          const p = event.payload;
          if (p.event === "finished") {
            updateSnapshot({
              ...snapshot,
              status: "installing",
              downloadProgress: {
                percent: 100,
                downloadedBytes: p.downloadedBytes,
              },
            });
          } else {
            updateSnapshot({
              ...snapshot,
              downloadProgress: {
                percent: p.percent,
                downloadedBytes: p.downloadedBytes,
              },
            });
          }
        }
      );
      if (myToken !== initToken || !initialized) {
        fn();
        return;
      }
      unlistenFn = fn;
    } catch {
      // Ignore outside Tauri runtime
    }
  }

  function destroyAppUpdaterStore(): void {
    if (refCount > 0) {
      refCount -= 1;
    }
    if (refCount > 0) return;
    initialized = false;
    initToken += 1;
    checkSeq += 1;
    if (startupTimer !== null) {
      deps.clearTimeout(startupTimer);
      startupTimer = null;
    }
    if (unlistenFn) {
      unlistenFn();
      unlistenFn = null;
    }
    if (snapshot !== INITIAL_SNAPSHOT) {
      snapshot = INITIAL_SNAPSHOT;
      notifyListeners();
    }
  }

  function subscribe(listener: () => void): () => void {
    listeners.add(listener);
    return () => {
      listeners.delete(listener);
    };
  }

  function getSnapshot(): AppUpdaterSnapshot {
    return snapshot;
  }

  function getAvailableVersionSnapshot(): string | null {
    return snapshot.availableUpdate?.version ?? null;
  }

  function getIsUpdatingSnapshot(): boolean {
    return (
      snapshot.status === "downloading" || snapshot.status === "installing"
    );
  }

  return {
    initAppUpdaterStore,
    destroyAppUpdaterStore,
    checkForAppUpdate,
    installAppUpdate,
    subscribe,
    getSnapshot,
    getAvailableVersionSnapshot,
    getIsUpdatingSnapshot,
  };
}

const defaultStore = createAppUpdaterStore();

export const initAppUpdaterStore = defaultStore.initAppUpdaterStore;
export const destroyAppUpdaterStore = defaultStore.destroyAppUpdaterStore;
export const checkForAppUpdate = defaultStore.checkForAppUpdate;
export const installAppUpdate = defaultStore.installAppUpdate;

export function useAppUpdater(): AppUpdaterSnapshot {
  return useSyncExternalStore(
    defaultStore.subscribe,
    defaultStore.getSnapshot,
    defaultStore.getSnapshot
  );
}

export function useAvailableAppVersion(): string | null {
  return useSyncExternalStore(
    defaultStore.subscribe,
    defaultStore.getAvailableVersionSnapshot,
    defaultStore.getAvailableVersionSnapshot
  );
}

export function useIsUpdatingApp(): boolean {
  return useSyncExternalStore(
    defaultStore.subscribe,
    defaultStore.getIsUpdatingSnapshot,
    defaultStore.getIsUpdatingSnapshot
  );
}
