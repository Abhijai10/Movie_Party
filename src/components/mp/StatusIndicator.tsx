import { statusEyebrowClass } from "./classTokens";
type StatusIndicatorProps = {
  state?: "ready" | "waiting" | "live" | "sync" | "idle";
  label?: string;
  className?: string;
  showLabel?: boolean;
};

const map: Record<string, { color: string; pulse: boolean; label: string }> = {
  ready: { color: "var(--mp-success)", pulse: false, label: "Ready" },
  waiting: { color: "var(--mp-accent)", pulse: true, label: "Waiting" },
  live: { color: "var(--mp-danger)", pulse: true, label: "Live" },
  sync: { color: "var(--mp-success)", pulse: false, label: "In sync" },
  idle: { color: "var(--mp-text-3)", pulse: false, label: "Idle" },
};

export function StatusIndicator({
  state = "ready",
  label,
  className = "",
  showLabel = true,
}: StatusIndicatorProps) {
  const idleCfg = { color: "var(--mp-text-3)", pulse: false, label: "Idle" };
  const cfg = map[state] ?? idleCfg;
  return (
    <div
      className={`inline-flex items-center gap-2.5 ${className}`}
      data-testid={`status-${state}`}
    >
      <span
        className={`status-dot inline-block w-2 h-2 rounded-full ${cfg.pulse ? "animate-pulse" : ""}`}
        style={{ background: cfg.color, color: cfg.color }}
        aria-hidden="true"
      />
      {showLabel ? (
        <span className={statusEyebrowClass}>
          {label ?? cfg.label}
        </span>
      ) : (
        /* M9A: icon-only mode used to carry no accessible name at all, so a
           screen reader got silence inside the live region. The state is
           still announced in words; only the visible text is dropped. */
        <span className="sr-only">{label ?? cfg.label}</span>
      )}
    </div>
  );
}

export default StatusIndicator;
