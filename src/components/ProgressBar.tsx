interface ProgressBarProps {
  /** Percent from 0 to 100, or null/undefined while unknown. */
  value: number | null | undefined;
  /** Shown in place of percent when value is unknown. */
  stage?: string;
  label: string;
}

export function ProgressBar({ value, stage = "Working", label }: ProgressBarProps) {
  const known = typeof value === "number" && Number.isFinite(value);
  const clamped = known ? Math.min(100, Math.max(0, Math.round(value))) : 0;

  return (
    <div className="progress-row">
      <div
        role="progressbar"
        aria-label={label}
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={known ? clamped : undefined}
        aria-valuetext={known ? `${clamped}%` : stage}
        className="progress-track"
      >
        <div
          className="progress-fill"
          style={{ width: known ? `${clamped}%` : "0%" }}
        />
      </div>
      {known ? (
        <span className="progress-value tabular">{clamped}%</span>
      ) : (
        <span className="progress-stage">{stage}</span>
      )}
    </div>
  );
}
