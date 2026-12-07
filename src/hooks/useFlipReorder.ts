import { useCallback, useLayoutEffect, useRef } from "react";
import { MOTION_DURATION_MS, prefersReducedMotion } from "../utils/motion";

export function useFlipReorder(orderKey: string, keys: readonly string[]) {
  const rowRefs = useRef<Map<string, HTMLElement>>(new Map());
  const prevTopsRef = useRef<Map<string, number>>(new Map());
  const keysRef = useRef(keys);
  keysRef.current = keys;

  const registerRow = useCallback(
    (key: string) => (el: HTMLElement | null) => {
      if (el) rowRefs.current.set(key, el);
      else rowRefs.current.delete(key);
    },
    []
  );

  const capturePositions = useCallback(() => {
    prevTopsRef.current.clear();
    if (prefersReducedMotion()) return;
    for (const key of keysRef.current) {
      const el = rowRefs.current.get(key);
      if (el) {
        prevTopsRef.current.set(key, el.getBoundingClientRect().top);
      }
    }
  }, []);

  useLayoutEffect(() => {
    if (prevTopsRef.current.size === 0 || prefersReducedMotion()) {
      prevTopsRef.current.clear();
      return;
    }

    const prevTops = new Map(prevTopsRef.current);
    prevTopsRef.current.clear();

    // Phase 1: READ all layout positions before mutating any styles
    const moved: Array<{ el: HTMLElement; deltaY: number }> = [];
    for (const key of keysRef.current) {
      const el = rowRefs.current.get(key);
      const prevTop = prevTops.get(key);
      if (!el || prevTop === undefined) continue;
      const deltaY = prevTop - el.getBoundingClientRect().top;
      if (Math.abs(deltaY) < 0.5) continue;
      moved.push({ el, deltaY });
    }

    if (moved.length === 0) return;

    // Phase 2: WRITE initial inverted transforms
    for (const { el, deltaY } of moved) {
      el.style.transition = "none";
      el.style.transform = `translate3d(0, ${deltaY}px, 0)`;
    }

    // Single shared layout flush before starting the transition
    void moved[0].el.offsetHeight;

    // Phase 3: WRITE target transform and attach transitionend + safety timer cleanup
    const cleanups: Array<() => void> = [];
    for (const { el } of moved) {
      let cleaned = false;
      let safetyTimer: number | null = null;

      const clearStyles = () => {
        if (cleaned) return;
        cleaned = true;
        if (safetyTimer !== null) {
          window.clearTimeout(safetyTimer);
          safetyTimer = null;
        }
        el.removeEventListener("transitionend", onEnd);
        el.style.transition = "";
        el.style.transform = "";
      };

      const onEnd = (ev: TransitionEvent) => {
        if (ev.target !== el || ev.propertyName !== "transform") return;
        clearStyles();
      };

      el.addEventListener("transitionend", onEnd);
      safetyTimer = window.setTimeout(
        clearStyles,
        MOTION_DURATION_MS.flipReorder + 80
      );

      el.style.transition =
        "transform var(--motion-duration-normal) var(--motion-ease-standard)";
      el.style.transform = "translate3d(0, 0, 0)";
      cleanups.push(clearStyles);
    }

    return () => {
      for (const cleanup of cleanups) {
        cleanup();
      }
    };
  }, [orderKey]);

  return { registerRow, capturePositions };
}
