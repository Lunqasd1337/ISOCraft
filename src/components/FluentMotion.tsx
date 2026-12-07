import {
  createContext,
  useContext,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type ComponentPropsWithRef,
  type MutableRefObject,
  type ReactNode,
} from "react";
import { MOTION_DURATION_MS, prefersReducedMotion } from "../utils/motion";

const FALLBACK_READY_REF: MutableRefObject<boolean> = { current: true };
const ScreenRevealReadyContext =
  createContext<MutableRefObject<boolean>>(FALLBACK_READY_REF);
const ScreenActiveContext = createContext<boolean>(true);

export function useScreenActive(): boolean {
  return useContext(ScreenActiveContext);
}

interface ScreenTransitionProps {
  children: ReactNode;
  className?: string;
}

export function ScreenTransition({
  children,
  className = "",
}: ScreenTransitionProps) {
  const readyRef = useRef(false);

  useEffect(() => {
    readyRef.current = true;
    return () => {
      readyRef.current = false;
    };
  }, []);

  return (
    <ScreenRevealReadyContext.Provider value={readyRef}>
      <div className={`animate-fluent-screen ${className}`.trim()}>
        {children}
      </div>
    </ScreenRevealReadyContext.Provider>
  );
}

interface ScreenPanelProps {
  isActive: boolean;
  children: ReactNode;
  className?: string;
}

export function ScreenPanel({
  isActive,
  children,
  className = "",
}: ScreenPanelProps) {
  const readyRef = useRef(false);

  useEffect(() => {
    readyRef.current = isActive;
  }, [isActive]);

  useEffect(() => {
    return () => {
      readyRef.current = false;
    };
  }, []);

  return (
    <ScreenActiveContext.Provider value={isActive}>
      <ScreenRevealReadyContext.Provider value={readyRef}>
        <div
          aria-hidden={!isActive || undefined}
          className={
            isActive ? `animate-fluent-screen ${className}`.trim() : "hidden"
          }
        >
          {children}
        </div>
      </ScreenRevealReadyContext.Provider>
    </ScreenActiveContext.Provider>
  );
}

export function FluentReveal({
  className = "",
  children,
  ref,
  ...rest
}: ComponentPropsWithRef<"div">) {
  const readyRef = useContext(ScreenRevealReadyContext);
  const shouldAnimate = useRef(readyRef.current).current;

  return (
    <div
      ref={ref}
      {...rest}
      className={`${shouldAnimate ? "animate-fluent-item" : ""} ${className}`.trim()}
    >
      {children}
    </div>
  );
}

export interface SegmentedOption<T extends string> {
  value: T;
  label: string;
  disabled?: boolean;
  title?: string;
}

interface FluentSegmentedControlProps<T extends string> {
  options: readonly SegmentedOption<T>[];
  value: T;
  onChange: (value: T) => void;
  ariaLabel: string;
  variant?: "accent" | "surface";
  size?: "xs" | "sm" | "md";
  fullWidth?: boolean;
  disabled?: boolean;
  className?: string;
}

interface PillRect {
  left: number;
  width: number;
}

export function FluentSegmentedControl<T extends string>({
  options,
  value,
  onChange,
  ariaLabel,
  variant = "accent",
  size = "sm",
  fullWidth = false,
  disabled = false,
  className = "",
}: FluentSegmentedControlProps<T>) {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const pillRef = useRef<HTMLSpanElement | null>(null);
  const buttonRefs = useRef<Record<string, HTMLButtonElement | null>>({});
  const prevValueRef = useRef<T>(value);
  const prevRectRef = useRef<PillRect | null>(null);
  const pendingFlipFromRef = useRef<PillRect | null>(null);

  const [pillRect, setPillRect] = useState<PillRect | null>(null);

  const labelsKey = options
    .map((o) => `${o.value}:${o.label}`)
    .join("|");

  const measureActive = (): PillRect | null => {
    const btn = buttonRefs.current[value];
    if (!btn || btn.offsetWidth === 0) return null;
    return {
      left: btn.offsetLeft,
      width: btn.offsetWidth,
    };
  };

  useLayoutEffect(() => {
    const valueChanged = prevValueRef.current !== value;
    if (valueChanged) {
      prevValueRef.current = value;
      if (!prefersReducedMotion() && prevRectRef.current) {
        pendingFlipFromRef.current = prevRectRef.current;
      }
    }
    const next = measureActive();
    if (next) {
      prevRectRef.current = next;
      setPillRect((prev) =>
        prev && prev.left === next.left && prev.width === next.width
          ? prev
          : next
      );
    }
  }, [value, fullWidth, labelsKey]);

  useLayoutEffect(() => {
    const from = pendingFlipFromRef.current;
    const pill = pillRef.current;
    if (!from || !pill || !pillRect || prefersReducedMotion()) {
      pendingFlipFromRef.current = null;
      return;
    }
    pendingFlipFromRef.current = null;

    if (
      Math.abs(from.left - pillRect.left) < 0.5 &&
      Math.abs(from.width - pillRect.width) < 0.5
    ) {
      return;
    }

    const scaleX = pillRect.width > 0 ? from.width / pillRect.width : 1;
    pill.style.transition = "none";
    pill.style.transform = `translate3d(${from.left}px, 0, 0) scaleX(${scaleX})`;

    void pill.offsetWidth;

    let cleaned = false;
    let safetyTimer: number | null = null;

    const clearStyles = () => {
      if (cleaned) return;
      cleaned = true;
      if (safetyTimer !== null) {
        window.clearTimeout(safetyTimer);
        safetyTimer = null;
      }
      pill.removeEventListener("transitionend", onEnd);
      pill.style.transition = "";
    };

    const onEnd = (ev: TransitionEvent) => {
      if (ev.target !== pill || ev.propertyName !== "transform") return;
      clearStyles();
    };

    pill.addEventListener("transitionend", onEnd);
    safetyTimer = window.setTimeout(
      clearStyles,
      MOTION_DURATION_MS.flipReorder + 80
    );

    pill.style.transition =
      "transform var(--motion-duration-normal) var(--motion-ease-standard)";
    pill.style.transform = `translate3d(${pillRect.left}px, 0, 0) scaleX(1)`;

    return () => {
      clearStyles();
    };
  }, [pillRect]);

  useEffect(() => {
    const container = containerRef.current;
    if (!container || typeof ResizeObserver === "undefined") return;

    const observer = new ResizeObserver(() => {
      const next = measureActive();
      if (next) {
        prevRectRef.current = next;
        setPillRect((prev) =>
          prev && prev.left === next.left && prev.width === next.width
            ? prev
            : next
        );
      }
    });

    observer.observe(container);
    return () => observer.disconnect();
  }, [value, labelsKey]);

  const containerColors =
    variant === "accent"
      ? "bg-surface border-border-subtle"
      : "bg-canvas border-border-subtle";

  const sizeContainer =
    size === "xs"
      ? "p-0.5 text-[11px] font-semibold"
      : size === "sm"
      ? "p-0.5 text-[12px] font-medium"
      : "p-0.5 text-[12.5px] font-medium";

  const sizeButton =
    size === "xs"
      ? "px-2 py-0.5 rounded-[4px]"
      : size === "sm"
      ? "px-2.5 py-1 rounded-[4px]"
      : "px-3 py-1.5 rounded-[4px]";

  const pillColors =
    variant === "accent" ? "bg-accent" : "bg-surface shadow-xs";

  return (
    <div
      ref={containerRef}
      role="group"
      aria-label={ariaLabel}
      className={`relative inline-flex items-center rounded-md border ${containerColors} ${sizeContainer} ${
        fullWidth ? "w-full" : ""
      } ${className}`.trim()}
    >
      {pillRect && (
        <span
          ref={pillRef}
          aria-hidden="true"
          className={`pointer-events-none absolute top-0.5 bottom-0.5 left-0 z-0 origin-left rounded-[4px] ${pillColors}`}
          style={{
            transform: `translate3d(${pillRect.left}px, 0, 0)`,
            width: `${pillRect.width}px`,
          }}
        />
      )}

      {options.map((option) => {
        const active = option.value === value;
        const optDisabled = disabled || Boolean(option.disabled);
        const textClass = active
          ? variant === "accent"
            ? "text-accent-fg"
            : "text-text-primary"
          : "text-text-secondary hover:text-text-primary";

        return (
          <button
            key={option.value}
            ref={(el) => {
              buttonRefs.current[option.value] = el;
            }}
            type="button"
            disabled={optDisabled}
            title={option.title}
            aria-pressed={active}
            onClick={() => {
              if (!optDisabled) onChange(option.value);
            }}
            className={`relative z-10 ${
              fullWidth ? "flex-1" : ""
            } ${sizeButton} ${textClass} transition-colors duration-150 disabled:opacity-45 disabled:cursor-not-allowed whitespace-nowrap`}
          >
            {option.label}
          </button>
        );
      })}
    </div>
  );
}
