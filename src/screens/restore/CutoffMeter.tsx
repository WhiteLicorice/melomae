// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import { cutoffFraction, formatCutoffKhz } from "./triageModel";

interface CutoffMeterProps {
  cutoffHz: number | null | undefined;
}

/**
 * 0 to 22.05 kHz track with a vertical marker at the measured cutoff and a
 * quiet hatched band for the missing range above it. Shows data only.
 */
export function CutoffMeter({ cutoffHz }: CutoffMeterProps) {
  const fraction = cutoffFraction(cutoffHz);
  const label = formatCutoffKhz(cutoffHz);

  if (fraction === null) {
    return (
      <div className="restore-cutoff-cell">
        <div
          className="cutoff-meter cutoff-meter-empty"
          aria-hidden="true"
        />
        <span className="restore-cutoff-value restore-cutoff-none tabular">
          {label}
        </span>
      </div>
    );
  }

  const pct = Number((fraction * 100).toFixed(4));
  const missingPct = Number(((1 - fraction) * 100).toFixed(4));

  return (
    <div
      className="restore-cutoff-cell"
      aria-label={`Cutoff ${label} of 22.05 kHz`}
    >
      <div className="cutoff-meter restore-cutoff-track" aria-hidden="true">
        <span
          className="cutoff-meter-present"
          style={{ width: `${pct}%` }}
        />
        <span
          className="cutoff-meter-missing"
          style={{ width: `${missingPct}%` }}
        />
        <span
          className="cutoff-meter-marker"
          style={{ left: `${pct}%` }}
        />
      </div>
      <span className="restore-cutoff-value tabular">{label}</span>
    </div>
  );
}
