import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type RefObject,
} from "react";
import { useScreenActive } from "../components/FluentMotion";
import { useMainScrollRef } from "../contexts/MainScrollContext";

export interface VirtualRange {
  startIndex: number;
  endIndex: number;
  topSpacerHeight: number;
  bottomSpacerHeight: number;
  totalHeight: number;
}

export function buildPrefixSums(
  count: number,
  getSize: (index: number) => number
): Float64Array {
  const safeCount = Math.max(0, Math.floor(count));
  const offsets = new Float64Array(safeCount + 1);
  offsets[0] = 0;
  for (let i = 0; i < safeCount; i += 1) {
    const raw = getSize(i);
    const size = Number.isFinite(raw) && raw > 1 ? raw : 1;
    offsets[i + 1] = offsets[i] + size;
  }
  return offsets;
}

export function findStartIndex(
  offsets: ArrayLike<number>,
  count: number,
  scrollOffset: number
): number {
  if (count <= 0) return 0;
  if (!Number.isFinite(scrollOffset) || scrollOffset <= 0) return 0;
  const total = offsets[count] ?? 0;
  if (scrollOffset >= total) return Math.max(0, count - 1);

  let lo = 0;
  let hi = count - 1;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (offsets[mid + 1] > scrollOffset) {
      hi = mid;
    } else {
      lo = mid + 1;
    }
  }
  return lo;
}

export function findEndIndex(
  offsets: ArrayLike<number>,
  count: number,
  viewportEnd: number
): number {
  if (count <= 0) return 0;
  if (!Number.isFinite(viewportEnd) || viewportEnd <= 0) return 0;
  const total = offsets[count] ?? 0;
  if (viewportEnd >= total) return count;

  let lo = 0;
  let hi = count - 1;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (offsets[mid + 1] >= viewportEnd) {
      hi = mid;
    } else {
      lo = mid + 1;
    }
  }
  return Math.min(count, lo + 1);
}

export function computeVirtualRange(params: {
  count: number;
  offsets: ArrayLike<number>;
  scrollOffset: number;
  viewportHeight: number;
  overscan: number;
}): VirtualRange {
  const safeCount = Math.max(0, Math.floor(params.count));
  if (safeCount === 0) {
    return {
      startIndex: 0,
      endIndex: 0,
      topSpacerHeight: 0,
      bottomSpacerHeight: 0,
      totalHeight: 0,
    };
  }

  const totalHeight = params.offsets[safeCount] ?? 0;
  const safeScroll = Math.max(
    0,
    Number.isFinite(params.scrollOffset) ? params.scrollOffset : 0
  );
  const safeViewport = Math.max(
    0,
    Number.isFinite(params.viewportHeight) ? params.viewportHeight : 0
  );
  const safeOverscan = Math.max(0, Math.floor(params.overscan));

  const rawStart = findStartIndex(params.offsets, safeCount, safeScroll);
  const rawEnd = findEndIndex(
    params.offsets,
    safeCount,
    safeScroll + safeViewport
  );

  const startIndex = Math.max(0, rawStart - safeOverscan);
  const endIndex = Math.min(safeCount, Math.max(startIndex, rawEnd + safeOverscan));
  const topSpacerHeight = params.offsets[startIndex] ?? 0;
  const bottomSpacerHeight = Math.max(
    0,
    totalHeight - (params.offsets[endIndex] ?? totalHeight)
  );

  return {
    startIndex,
    endIndex,
    topSpacerHeight,
    bottomSpacerHeight,
    totalHeight,
  };
}

export interface UseVariableVirtualListOptions {
  count: number;
  estimateSize: number | ((index: number) => number);
  getItemKey: (index: number) => string | number;
  overscan?: number;
  threshold?: number;
  scrollContainerRef?: RefObject<HTMLElement | null>;
  enabled?: boolean;
  anchorScrollOnTopResize?: boolean | (() => boolean);
}

export interface UseVariableVirtualListResult {
  listRef: RefObject<HTMLDivElement | null>;
  startIndex: number;
  endIndex: number;
  topSpacerHeight: number;
  bottomSpacerHeight: number;
  totalHeight: number;
  isVirtualized: boolean;
  measureElement: (
    index: number,
    key: string | number
  ) => (el: HTMLElement | null) => void;
  scrollToBottom: () => void;
}

export function useVariableVirtualList({
  count,
  estimateSize,
  getItemKey,
  overscan = 8,
  threshold = 40,
  scrollContainerRef,
  enabled,
  anchorScrollOnTopResize = false,
}: UseVariableVirtualListOptions): UseVariableVirtualListResult {
  const screenActive = useScreenActive();
  const mainScrollRef = useMainScrollRef();
  const isEnabled = enabled ?? screenActive;
  const effectiveScrollRef = scrollContainerRef ?? mainScrollRef;
  const isVirtualized = count > threshold;

  const listRef = useRef<HTMLDivElement | null>(null);
  const sizesRef = useRef<Map<string | number, number>>(new Map());
  const mountedElsRef = useRef<
    Map<HTMLElement, { index: number; key: string | number }>
  >(new Map());
  const refCallbacksRef = useRef<
    Map<
      string | number,
      { index: number; fn: (el: HTMLElement | null) => void }
    >
  >(new Map());

  const countRef = useRef(count);
  countRef.current = count;
  const estimateSizeRef = useRef(estimateSize);
  estimateSizeRef.current = estimateSize;
  const getItemKeyRef = useRef(getItemKey);
  getItemKeyRef.current = getItemKey;
  const overscanRef = useRef(overscan);
  overscanRef.current = overscan;
  const isEnabledRef = useRef(isEnabled);
  isEnabledRef.current = isEnabled;
  const isVirtualizedRef = useRef(isVirtualized);
  isVirtualizedRef.current = isVirtualized;
  const anchorScrollRef = useRef(anchorScrollOnTopResize);
  anchorScrollRef.current = anchorScrollOnTopResize;

  const lastWidthRef = useRef<number | null>(null);
  const rafIdRef = useRef<number | null>(null);
  const resizeObserverRef = useRef<ResizeObserver | null>(null);

  const getEstimated = useCallback((index: number): number => {
    const est = estimateSizeRef.current;
    const raw = typeof est === "function" ? est(index) : est;
    return Number.isFinite(raw) && raw > 1 ? raw : 48;
  }, []);

  const getItemSize = useCallback(
    (index: number): number => {
      const key = getItemKeyRef.current(index);
      const cached = sizesRef.current.get(key);
      if (cached !== undefined && cached > 0) {
        return cached;
      }
      return getEstimated(index);
    },
    [getEstimated]
  );

  const offsetsRef = useRef<Float64Array>(new Float64Array(1));
  const rebuildOffsets = useCallback((): Float64Array => {
    const next = buildPrefixSums(countRef.current, getItemSize);
    offsetsRef.current = next;
    return next;
  }, [getItemSize]);

  const [range, setRange] = useState<VirtualRange>(() => {
    if (!isVirtualized) {
      return {
        startIndex: 0,
        endIndex: count,
        topSpacerHeight: 0,
        bottomSpacerHeight: 0,
        totalHeight: 0,
      };
    }
    const offsets = buildPrefixSums(count, (idx) => {
      const est = typeof estimateSize === "function" ? estimateSize(idx) : estimateSize;
      return Number.isFinite(est) && est > 1 ? est : 48;
    });
    return computeVirtualRange({
      count,
      offsets,
      scrollOffset: 0,
      viewportHeight: 600,
      overscan,
    });
  });

  const rangeRef = useRef(range);
  rangeRef.current = range;

  const computeCurrentMetrics = useCallback(() => {
    const scrollEl = effectiveScrollRef?.current ?? null;
    const listEl = listRef.current;
    const offsets = rebuildOffsets();

    if (!isVirtualizedRef.current) {
      return {
        startIndex: 0,
        endIndex: countRef.current,
        topSpacerHeight: 0,
        bottomSpacerHeight: 0,
        totalHeight: offsets[countRef.current] ?? 0,
      };
    }

    if (!scrollEl) {
      return computeVirtualRange({
        count: countRef.current,
        offsets,
        scrollOffset: 0,
        viewportHeight: 600,
        overscan: overscanRef.current,
      });
    }

    const viewportHeight = scrollEl.clientHeight || 600;
    let listOffset = 0;
    if (listEl && listEl !== scrollEl) {
      const scrollRect = scrollEl.getBoundingClientRect();
      const listRect = listEl.getBoundingClientRect();
      if (listRect.height > 0 || listRect.width > 0) {
        listOffset = Math.max(
          0,
          listRect.top - scrollRect.top + scrollEl.scrollTop - scrollEl.clientTop
        );
      }
    }
    const localScrollOffset = Math.max(0, scrollEl.scrollTop - listOffset);
    return computeVirtualRange({
      count: countRef.current,
      offsets,
      scrollOffset: localScrollOffset,
      viewportHeight,
      overscan: overscanRef.current,
    });
  }, [effectiveScrollRef, rebuildOffsets]);

  const commitRangeIfChanged = useCallback((next: VirtualRange) => {
    const prev = rangeRef.current;
    if (
      prev.startIndex === next.startIndex &&
      prev.endIndex === next.endIndex &&
      Math.abs(prev.topSpacerHeight - next.topSpacerHeight) < 0.5 &&
      Math.abs(prev.bottomSpacerHeight - next.bottomSpacerHeight) < 0.5 &&
      Math.abs(prev.totalHeight - next.totalHeight) < 0.5
    ) {
      return;
    }
    rangeRef.current = next;
    setRange(next);
  }, []);

  const scheduleRecompute = useCallback(() => {
    if (!isEnabledRef.current) return;
    if (rafIdRef.current !== null) return;
    rafIdRef.current = window.requestAnimationFrame(() => {
      rafIdRef.current = null;
      if (!isEnabledRef.current) return;
      commitRangeIfChanged(computeCurrentMetrics());
    });
  }, [commitRangeIfChanged, computeCurrentMetrics]);

  // Prune stale cached heights when list shrinks or keys rotate
  useEffect(() => {
    const pruneLimit = Math.max(count * 2, 500);
    if (sizesRef.current.size > pruneLimit || refCallbacksRef.current.size > pruneLimit) {
      const validKeys = new Set<string | number>();
      for (let i = 0; i < count; i += 1) {
        validKeys.add(getItemKey(i));
      }
      for (const k of sizesRef.current.keys()) {
        if (!validKeys.has(k)) {
          sizesRef.current.delete(k);
        }
      }
      for (const k of refCallbacksRef.current.keys()) {
        if (!validKeys.has(k)) {
          refCallbacksRef.current.delete(k);
        }
      }
    }
  }, [count, getItemKey]);

  // Shared ResizeObserver for row elements
  useEffect(() => {
    if (typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver((entries) => {
      if (!isEnabledRef.current || !isVirtualizedRef.current) return;
      let anyChanged = false;
      let scrollDelta = 0;
      const scrollEl = effectiveScrollRef?.current ?? null;
      const listEl = listRef.current;
      const shouldAnchor =
        typeof anchorScrollRef.current === "function"
          ? anchorScrollRef.current()
          : anchorScrollRef.current;

      let listOffset = 0;
      if (shouldAnchor && scrollEl && listEl && listEl !== scrollEl) {
        const scrollRect = scrollEl.getBoundingClientRect();
        const listRect = listEl.getBoundingClientRect();
        listOffset = Math.max(
          0,
          listRect.top - scrollRect.top + scrollEl.scrollTop - scrollEl.clientTop
        );
      }

      for (const entry of entries) {
        const el = entry.target as HTMLElement;
        const meta = mountedElsRef.current.get(el);
        if (!meta) continue;
        const measuredHeight = el.getBoundingClientRect().height;
        if (!(measuredHeight > 0)) continue;

        const prevHeight = sizesRef.current.get(meta.key);
        const baseline = prevHeight ?? getEstimated(meta.index);
        if (Math.abs(measuredHeight - baseline) >= 0.5) {
          if (
            shouldAnchor &&
            scrollEl &&
            meta.index < offsetsRef.current.length - 1
          ) {
            const itemTopInScroll = listOffset + (offsetsRef.current[meta.index] ?? 0);
            if (itemTopInScroll < scrollEl.scrollTop) {
              scrollDelta += measuredHeight - baseline;
            }
          }
          sizesRef.current.set(meta.key, measuredHeight);
          anyChanged = true;
        } else if (prevHeight === undefined) {
          sizesRef.current.set(meta.key, measuredHeight);
        }
      }

      if (scrollEl && Math.abs(scrollDelta) >= 0.5) {
        scrollEl.scrollTop += scrollDelta;
      }
      if (anyChanged) {
        scheduleRecompute();
      }
    });

    resizeObserverRef.current = ro;
    for (const el of mountedElsRef.current.keys()) {
      ro.observe(el);
    }

    return () => {
      ro.disconnect();
      if (resizeObserverRef.current === ro) {
        resizeObserverRef.current = null;
      }
    };
  }, [effectiveScrollRef, getEstimated, scheduleRecompute]);

  // Observe scroll container & list width changes
  useEffect(() => {
    if (!isEnabled) return;
    const scrollEl = effectiveScrollRef?.current ?? null;
    const listEl = listRef.current;

    const handleScroll = () => {
      scheduleRecompute();
    };

    if (scrollEl && isVirtualized) {
      scrollEl.addEventListener("scroll", handleScroll, { passive: true });
    }

    let containerObserver: ResizeObserver | null = null;
    if (typeof ResizeObserver !== "undefined" && (listEl || scrollEl)) {
      containerObserver = new ResizeObserver(() => {
        if (!isEnabledRef.current) return;
        const target = listRef.current ?? effectiveScrollRef?.current;
        if (!target) return;
        const width = target.getBoundingClientRect().width;
        if (!(width > 0)) return;
        if (
          lastWidthRef.current !== null &&
          Math.abs(width - lastWidthRef.current) >= 1
        ) {
          sizesRef.current.clear();
          // Re-measure currently mounted elements immediately if visible
          for (const [el, meta] of mountedElsRef.current.entries()) {
            const h = el.getBoundingClientRect().height;
            if (h > 0) {
              sizesRef.current.set(meta.key, h);
            }
          }
        }
        lastWidthRef.current = width;
        scheduleRecompute();
      });
      if (listEl) containerObserver.observe(listEl);
      if (scrollEl && scrollEl !== listEl) containerObserver.observe(scrollEl);
    }

    return () => {
      if (scrollEl) {
        scrollEl.removeEventListener("scroll", handleScroll);
      }
      containerObserver?.disconnect();
    };
  }, [effectiveScrollRef, isEnabled, isVirtualized, scheduleRecompute]);

  // Recompute synchronously when count/threshold/enabled changes
  useLayoutEffect(() => {
    if (!isEnabled) return;
    commitRangeIfChanged(computeCurrentMetrics());
  }, [commitRangeIfChanged, computeCurrentMetrics, count, isEnabled, isVirtualized]);

  useEffect(() => {
    return () => {
      if (rafIdRef.current !== null) {
        window.cancelAnimationFrame(rafIdRef.current);
        rafIdRef.current = null;
      }
    };
  }, []);

  const measureElement = useCallback(
    (index: number, key: string | number) => {
      let entry = refCallbacksRef.current.get(key);
      if (!entry) {
        const fn = (el: HTMLElement | null) => {
          const currentEntry = refCallbacksRef.current.get(key);
          const currentIndex = currentEntry ? currentEntry.index : index;

          if (!el) {
            for (const [mountedEl, meta] of mountedElsRef.current.entries()) {
              if (meta.key === key) {
                mountedElsRef.current.delete(mountedEl);
                resizeObserverRef.current?.unobserve(mountedEl);
              }
            }
            return;
          }

          const existing = mountedElsRef.current.get(el);
          if (
            !existing ||
            existing.key !== key ||
            existing.index !== currentIndex
          ) {
            mountedElsRef.current.set(el, { index: currentIndex, key });
            resizeObserverRef.current?.observe(el);
          }

          if (isEnabledRef.current && isVirtualizedRef.current) {
            const h = el.getBoundingClientRect().height;
            if (h > 0) {
              const prev = sizesRef.current.get(key);
              if (prev === undefined || Math.abs(h - prev) >= 0.5) {
                sizesRef.current.set(key, h);
                scheduleRecompute();
              }
            }
          }
        };
        entry = { index, fn };
        refCallbacksRef.current.set(key, entry);
      } else {
        entry.index = index;
        // Keep mounted element index fresh if element is already mounted
        for (const meta of mountedElsRef.current.values()) {
          if (meta.key === key) {
            meta.index = index;
          }
        }
      }
      return entry.fn;
    },
    [scheduleRecompute]
  );

  const scrollToBottom = useCallback(() => {
    const scrollEl = effectiveScrollRef?.current ?? null;
    if (!scrollEl) return;
    scrollEl.scrollTop = scrollEl.scrollHeight;
    if (isEnabledRef.current) {
      commitRangeIfChanged(computeCurrentMetrics());
    }
  }, [commitRangeIfChanged, computeCurrentMetrics, effectiveScrollRef]);

  return {
    listRef,
    startIndex: isVirtualized ? range.startIndex : 0,
    endIndex: isVirtualized ? range.endIndex : count,
    topSpacerHeight: isVirtualized ? range.topSpacerHeight : 0,
    bottomSpacerHeight: isVirtualized ? range.bottomSpacerHeight : 0,
    totalHeight: range.totalHeight,
    isVirtualized,
    measureElement,
    scrollToBottom,
  };
}
