import {
  useCallback,
  useEffect,
  useId,
  useRef,
  useState,
  type KeyboardEvent,
} from "react";
import { Check, ChevronDown } from "lucide-react";
import { MOTION_DURATION_MS, prefersReducedMotion } from "../../utils/motion";

export interface FluentSelectOption<T extends string> {
  value: T;
  label: string;
}

interface FluentSelectProps<T extends string> {
  id?: string;
  value: T;
  options: readonly FluentSelectOption<T>[];
  onChange: (value: T) => void;
  ariaLabel?: string;
  disabled?: boolean;
  className?: string;
  menuClassName?: string;
  onOpenChange?: (open: boolean) => void;
}

export function FluentSelect<T extends string>({
  id,
  value,
  options,
  onChange,
  ariaLabel,
  disabled = false,
  className = "",
  menuClassName = "",
  onOpenChange,
}: FluentSelectProps<T>) {
  const baseId = useId();
  const [isOpen, setIsOpen] = useState(false);
  const [isClosing, setIsClosing] = useState(false);
  const [focusedIndex, setFocusedIndex] = useState<number>(() =>
    Math.max(
      0,
      options.findIndex((o) => o.value === value)
    )
  );
  const rootRef = useRef<HTMLDivElement>(null);
  const timerRef = useRef<number | null>(null);
  const buttonRef = useRef<HTMLButtonElement>(null);

  const clearTimer = useCallback(() => {
    if (timerRef.current !== null) {
      window.clearTimeout(timerRef.current);
      timerRef.current = null;
    }
  }, []);

  const openMenu = useCallback(() => {
    if (disabled) return;
    clearTimer();
    const idx = options.findIndex((o) => o.value === value);
    setFocusedIndex(idx >= 0 ? idx : 0);
    setIsClosing(false);
    setIsOpen(true);
    onOpenChange?.(true);
  }, [clearTimer, disabled, onOpenChange, options, value]);

  const closeMenu = useCallback(
    (restoreFocus = false) => {
      if (!isOpen || isClosing) return;
      if (prefersReducedMotion()) {
        clearTimer();
        setIsOpen(false);
        setIsClosing(false);
        onOpenChange?.(false);
        if (restoreFocus) buttonRef.current?.focus();
        return;
      }
      setIsClosing(true);
      clearTimer();
      timerRef.current = window.setTimeout(() => {
        timerRef.current = null;
        setIsOpen(false);
        setIsClosing(false);
        onOpenChange?.(false);
        if (restoreFocus) buttonRef.current?.focus();
      }, MOTION_DURATION_MS.menuExit);
    },
    [clearTimer, isClosing, isOpen, onOpenChange]
  );

  useEffect(() => {
    return () => {
      clearTimer();
    };
  }, [clearTimer]);

  useEffect(() => {
    if (!isOpen) return;
    const onMouseDown = (e: MouseEvent) => {
      if (rootRef.current && !rootRef.current.contains(e.target as Node)) {
        closeMenu(false);
      }
    };
    const onEscape = (e: globalThis.KeyboardEvent) => {
      if (e.key === "Escape") {
        e.stopPropagation();
        closeMenu(true);
      }
    };
    document.addEventListener("mousedown", onMouseDown);
    document.addEventListener("keydown", onEscape, { capture: true });
    return () => {
      document.removeEventListener("mousedown", onMouseDown);
      document.removeEventListener("keydown", onEscape, { capture: true });
    };
  }, [closeMenu, isOpen]);

  const selectedOption =
    options.find((o) => o.value === value) ?? options[0] ?? null;

  const handleKeyDown = (e: KeyboardEvent<HTMLButtonElement>) => {
    if (disabled) return;
    if (!isOpen) {
      if (e.key === "ArrowDown" || e.key === "ArrowUp" || e.key === "Enter" || e.key === " ") {
        e.preventDefault();
        openMenu();
      }
      return;
    }

    if (e.key === "ArrowDown") {
      e.preventDefault();
      setFocusedIndex((prev) => (prev + 1) % options.length);
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      setFocusedIndex((prev) => (prev - 1 + options.length) % options.length);
    } else if (e.key === "Home") {
      e.preventDefault();
      setFocusedIndex(0);
    } else if (e.key === "End") {
      e.preventDefault();
      setFocusedIndex(options.length - 1);
    } else if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      const target = options[focusedIndex];
      if (target) {
        onChange(target.value);
      }
      closeMenu(true);
    } else if (e.key === "Tab") {
      closeMenu(false);
    }
  };

  const activeOptionId =
    isOpen && focusedIndex >= 0 && focusedIndex < options.length
      ? `${baseId}-opt-${focusedIndex}`
      : undefined;

  return (
    <div ref={rootRef} className={`relative ${className}`.trim()}>
      <button
        id={id}
        ref={buttonRef}
        type="button"
        disabled={disabled}
        aria-label={ariaLabel}
        aria-haspopup="listbox"
        aria-expanded={isOpen && !isClosing}
        aria-activedescendant={activeOptionId}
        onClick={() => {
          if (isOpen && !isClosing) closeMenu(false);
          else openMenu();
        }}
        onKeyDown={handleKeyDown}
        className={`w-full inline-flex items-center justify-between gap-2 px-3 py-1.5 rounded-md bg-canvas border text-[12.5px] text-text-primary hover:bg-subtle transition-colors duration-150 focus:outline-none focus:border-accent focus-visible:ring-2 focus-visible:ring-accent/30 disabled:opacity-50 disabled:cursor-not-allowed ${
          isOpen && !isClosing ? "border-accent" : "border-border-subtle"
        }`}
      >
        <span className="truncate">{selectedOption?.label ?? ""}</span>
        <ChevronDown
          className={`w-3.5 h-3.5 shrink-0 transition-transform duration-150 ${
            isOpen && !isClosing ? "rotate-180 text-accent" : "text-text-secondary"
          }`}
          strokeWidth={1.8}
        />
      </button>

      {isOpen && (
        <div
          role="listbox"
          aria-label={ariaLabel}
          className={`${
            isClosing ? "animate-fluent-menu-exit" : "animate-fluent-menu"
          } absolute left-0 right-0 top-full mt-1.5 z-30 p-1 rounded-lg bg-surface border border-border-subtle shadow-xl space-y-0.5 ${menuClassName}`.trim()}
        >
          {options.map((opt, idx) => {
            const selected = opt.value === value;
            const focused = idx === focusedIndex;
            return (
              <button
                key={opt.value}
                id={`${baseId}-opt-${idx}`}
                type="button"
                role="option"
                aria-selected={selected}
                onMouseEnter={() => setFocusedIndex(idx)}
                onClick={() => {
                  onChange(opt.value);
                  closeMenu(true);
                }}
                className={`relative w-full flex items-center justify-between gap-2 pl-3 pr-2.5 py-1.5 rounded-md text-[12.5px] text-left transition-colors ${
                  selected
                    ? "bg-subtle text-text-primary font-semibold"
                    : focused
                    ? "bg-subtle text-text-primary font-normal"
                    : "text-text-secondary hover:text-text-primary hover:bg-subtle font-normal"
                }`}
              >
                {selected && (
                  <span
                    className="animate-fluent-pill absolute left-0 top-1/2 -translate-y-1/2 w-[3px] h-[14px] rounded-full bg-accent"
                    aria-hidden="true"
                  />
                )}
                <span className="truncate">{opt.label}</span>
                {selected && (
                  <Check
                    className="w-3.5 h-3.5 text-accent animate-fluent-icon-pop shrink-0"
                    strokeWidth={2}
                  />
                )}
              </button>
            );
          })}
        </div>
      )}
    </div>
  );
}
