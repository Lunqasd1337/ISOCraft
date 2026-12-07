import { useSyncExternalStore } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type { LogEntry } from "../types/studio";

export const MAX_LOG_ENTRIES = 2000;
const BATCH_FLUSH_MS = 100;

export interface LogStoreDeps {
  listen: <T>(
    event: string,
    handler: (event: { payload: T }) => void
  ) => Promise<UnlistenFn>;
  invoke: <T>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
  setTimeout: (fn: () => void, ms: number) => number;
  clearTimeout: (id: number) => void;
}

const defaultDeps: LogStoreDeps = {
  listen: (event, handler) => listen(event, handler),
  invoke: (cmd, args) => invoke(cmd, args),
  setTimeout: (fn, ms) => window.setTimeout(fn, ms),
  clearTimeout: (id) => window.clearTimeout(id),
};

export function createLogStore(deps: LogStoreDeps = defaultDeps) {
  let entries: LogEntry[] = [];
  let seenIds = new Set<number>();
  let pendingQueue: LogEntry[] = [];
  let flushTimer: number | null = null;
  let initialized = false;
  let refCount = 0;
  let unlistenFn: UnlistenFn | null = null;
  let initToken = 0;

  const listeners = new Set<() => void>();

  function notifyListeners() {
    for (const listener of listeners) {
      listener();
    }
  }

  function appendUniqueEntries(batch: LogEntry[]): boolean {
    if (batch.length === 0) return false;
    let changed = false;
    let needsSort = false;
    const next = entries.slice();
    let lastId = next.length > 0 ? next[next.length - 1].id : -Infinity;

    for (const item of batch) {
      if (seenIds.has(item.id)) continue;
      seenIds.add(item.id);
      if (item.id < lastId) {
        needsSort = true;
      } else {
        lastId = item.id;
      }
      next.push(item);
      changed = true;
    }

    if (!changed) return false;

    if (needsSort) {
      next.sort((a, b) => a.id - b.id);
    }

    if (next.length > MAX_LOG_ENTRIES) {
      const dropped = next.length - MAX_LOG_ENTRIES;
      for (let i = 0; i < dropped; i += 1) {
        seenIds.delete(next[i].id);
      }
      entries = next.slice(dropped);
    } else {
      entries = next;
    }
    return true;
  }

  function flushPending() {
    if (flushTimer !== null) {
      deps.clearTimeout(flushTimer);
      flushTimer = null;
    }
    if (pendingQueue.length === 0) return;
    const batch = pendingQueue;
    pendingQueue = [];
    if (appendUniqueEntries(batch)) {
      notifyListeners();
    }
  }

  function enqueueEntry(entry: LogEntry) {
    pendingQueue.push(entry);
    if (flushTimer === null) {
      flushTimer = deps.setTimeout(flushPending, BATCH_FLUSH_MS);
    }
  }

  async function initLogStore(): Promise<void> {
    refCount += 1;
    if (initialized) return;
    initialized = true;
    const myToken = ++initToken;

    try {
      const fn = await deps.listen<LogEntry>("app-log", (event) => {
        if (myToken !== initToken || !initialized) return;
        enqueueEntry(event.payload);
      });
      if (myToken !== initToken || !initialized) {
        fn();
        return;
      }
      unlistenFn = fn;
    } catch {
      // Backend event listener may be unavailable in non-Tauri preview contexts
    }

    if (myToken !== initToken || !initialized) return;

    try {
      const initialLogs = await deps.invoke<LogEntry[]>("get_logs");
      if (myToken !== initToken || !initialized) return;
      const buffered = pendingQueue;
      pendingQueue = [];
      if (flushTimer !== null) {
        deps.clearTimeout(flushTimer);
        flushTimer = null;
      }
      const merged =
        buffered.length > 0 ? [...initialLogs, ...buffered] : initialLogs;
      if (appendUniqueEntries(merged)) {
        notifyListeners();
      }
    } catch {
      // Backend log store may be unavailable in non-Tauri preview contexts
    }
  }

  function destroyLogStore(): void {
    if (refCount > 0) {
      refCount -= 1;
    }
    if (refCount > 0) return;
    initialized = false;
    initToken += 1;
    if (flushTimer !== null) {
      deps.clearTimeout(flushTimer);
      flushTimer = null;
    }
    pendingQueue = [];
    if (unlistenFn) {
      unlistenFn();
      unlistenFn = null;
    }
    const hadEntries = entries.length > 0;
    entries = [];
    seenIds = new Set<number>();
    if (hadEntries) {
      notifyListeners();
    }
  }

  function subscribe(listener: () => void): () => void {
    listeners.add(listener);
    return () => {
      listeners.delete(listener);
    };
  }

  function getSnapshot(): LogEntry[] {
    return entries;
  }

  return {
    initLogStore,
    destroyLogStore,
    flushPending,
    subscribe,
    getSnapshot,
  };
}

const defaultLogStore = createLogStore();

export const initLogStore = defaultLogStore.initLogStore;
export const destroyLogStore = defaultLogStore.destroyLogStore;

export function useLogs(): LogEntry[] {
  return useSyncExternalStore(
    defaultLogStore.subscribe,
    defaultLogStore.getSnapshot,
    defaultLogStore.getSnapshot
  );
}
