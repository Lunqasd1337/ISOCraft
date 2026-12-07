import { Loader2 } from "lucide-react";

interface LoadingStateCardProps {
  message: string;
  detail?: string | null;
  compact?: boolean;
  className?: string;
}

export function LoadingStateCard({
  message,
  detail,
  compact = false,
  className = "",
}: LoadingStateCardProps) {
  return (
    <div
      className={`animate-fluent-item bg-surface border border-border-subtle rounded-lg px-6 ${
        compact ? "py-8" : "py-10"
      } flex flex-col items-center gap-3 text-center ${className}`.trim()}
    >
      <Loader2 className="w-6 h-6 animate-spin text-accent" strokeWidth={1.7} />
      <div className="text-[13.5px] font-medium text-text-primary">
        {message}
      </div>
      {detail && (
        <div className="text-[12px] font-mono text-text-secondary break-all max-w-[600px]">
          {detail}
        </div>
      )}
    </div>
  );
}
