// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
interface ProgressBarProps {
  /** Percent from 0 to 100, or null/undefined while unknown. */
  value: number | null | undefined;
  /** Shown in place of percent when value is unknown. */
  stage?: string;
  /** Show the stage word beside the bar when value is unknown. */
  showStageText?: boolean;
  label: string;
}

export function ProgressBar({
  value,
  stage = "Working",
  showStageText = true,
  label,
}: ProgressBarProps) {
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
      ) : showStageText ? (
        <span className="progress-stage">{stage}</span>
      ) : null}
    </div>
  );
}
