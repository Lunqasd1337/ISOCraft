import { useSyncExternalStore } from "react";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type { BuildProgressEvent } from "../types/studio";

export interface BuildProgressStoreDeps {
  listen: <T>(
    event: string,
    handler: (event: { payload: T }) => void
  ) => Promise<UnlistenFn>;
}

const defaultDeps: BuildProgressStoreDeps = {
  listen: (event, handler) => listen(event, handler),
};

export function createBuildProgressStore(
  deps: BuildProgressStoreDeps = defaultDeps
) {
  let snapshot: BuildProgressEvent | null = null;
  let initialized = false;
  let refCount = 0;
  let initToken = 0;
  let unlistenFn: UnlistenFn | null = null;
  const listeners = new Set<() => void>();

  function notifyListeners() {
    for (const listener of listeners) {
      listener();
    }
  }

  function setBuildProgress(next: BuildProgressEvent | null) {
    snapshot = next;
    notifyListeners();
  }

  function resetBuildProgress() {
    if (snapshot === null) return;
    snapshot = null;
    notifyListeners();
  }

  async function initBuildProgressStore(): Promise<void> {
    refCount += 1;
    if (initialized) return;
    initialized = true;
    const myToken = ++initToken;

    try {
      const fn = await deps.listen<BuildProgressEvent>("build-progress", (ev) => {
        if (myToken !== initToken || !initialized) return;
        setBuildProgress(ev.payload);
      });
      if (myToken !== initToken || !initialized) {
        fn();
        return;
      }
      unlistenFn = fn;
    } catch {
      // Ignore outside Tauri runtime
    }
  }

  function destroyBuildProgressStore(): void {
    if (refCount > 0) {
      refCount -= 1;
    }
    if (refCount > 0) return;
    initialized = false;
    initToken += 1;
    if (unlistenFn) {
      unlistenFn();
      unlistenFn = null;
    }
    if (snapshot !== null) {
      snapshot = null;
      notifyListeners();
    }
  }

  function subscribe(listener: () => void): () => void {
    listeners.add(listener);
    return () => {
      listeners.delete(listener);
    };
  }

  function getSnapshot(): BuildProgressEvent | null {
    return snapshot;
  }

  function getPercentSnapshot(): number {
    return Math.round(snapshot?.percent ?? 0);
  }

  return {
    initBuildProgressStore,
    destroyBuildProgressStore,
    setBuildProgress,
    resetBuildProgress,
    subscribe,
    getSnapshot,
    getPercentSnapshot,
  };
}

const defaultStore = createBuildProgressStore();

export const initBuildProgressStore = defaultStore.initBuildProgressStore;
export const destroyBuildProgressStore = defaultStore.destroyBuildProgressStore;
export const setBuildProgress = defaultStore.setBuildProgress;
export const resetBuildProgress = defaultStore.resetBuildProgress;

export function useBuildProgress(): BuildProgressEvent | null {
  return useSyncExternalStore(
    defaultStore.subscribe,
    defaultStore.getSnapshot,
    defaultStore.getSnapshot
  );
}

export function useBuildPercent(): number {
  return useSyncExternalStore(
    defaultStore.subscribe,
    defaultStore.getPercentSnapshot,
    defaultStore.getPercentSnapshot
  );
}
