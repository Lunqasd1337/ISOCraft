import { useTranslation } from "react-i18next";
import { Search, X } from "lucide-react";

interface SearchInputProps {
  value: string;
  onChange: (value: string) => void;
  placeholder: string;
  disabled?: boolean;
  size?: "xs" | "sm" | "md";
  surface?: "surface" | "canvas";
  clearLabel?: string;
  ariaLabel?: string;
  className?: string;
  inputClassName?: string;
}

export function SearchInput({
  value,
  onChange,
  placeholder,
  disabled = false,
  size = "md",
  surface = "surface",
  clearLabel,
  ariaLabel,
  className = "",
  inputClassName = "",
}: SearchInputProps) {
  const { t } = useTranslation();
  const bgClass = surface === "canvas" ? "bg-canvas" : "bg-surface";

  const sizeStyles =
    size === "xs"
      ? {
          icon: "w-3.5 h-3.5 left-2",
          input: "pl-7 pr-6 py-1 text-[11.5px] rounded",
          clear: "w-5 h-5 right-1",
          clearIcon: "w-3 h-3",
        }
      : size === "sm"
      ? {
          icon: "w-3.5 h-3.5 left-2.5",
          input: "pl-8 pr-7 py-1.5 text-[12.5px] rounded-md",
          clear: "w-6 h-6 right-1",
          clearIcon: "w-3.5 h-3.5",
        }
      : {
          icon: "w-4 h-4 left-3",
          input: "pl-9 pr-8 py-1.5 text-[13px] rounded-md",
          clear: "w-6 h-6 right-1.5",
          clearIcon: "w-3.5 h-3.5",
        };

  return (
    <div className={`relative ${className}`.trim()}>
      <Search
        className={`text-text-secondary absolute top-1/2 -translate-y-1/2 pointer-events-none ${sizeStyles.icon}`}
        strokeWidth={1.65}
      />
      <input
        type="text"
        value={value}
        disabled={disabled}
        aria-label={ariaLabel ?? placeholder}
        onChange={(e) => onChange(e.target.value)}
        placeholder={placeholder}
        className={`w-full ${bgClass} border border-border-subtle text-text-primary transition-colors duration-150 focus:outline-none focus:border-accent focus-visible:ring-2 focus-visible:ring-accent/30 disabled:opacity-50 ${sizeStyles.input} ${inputClassName}`.trim()}
      />
      {value && !disabled && (
        <button
          type="button"
          onClick={() => onChange("")}
          aria-label={clearLabel ?? t("common.clearSearch")}
          className={`rounded flex items-center justify-center text-text-secondary hover:text-text-primary hover:bg-subtle absolute top-1/2 -translate-y-1/2 transition-colors duration-150 ${sizeStyles.clear}`}
        >
          <X className={sizeStyles.clearIcon} strokeWidth={1.75} />
        </button>
      )}
    </div>
  );
}
