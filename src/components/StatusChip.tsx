// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
export type StatusTone = "ok" | "warn" | "danger" | "muted";
export type StatusShape = "dot" | "ring" | "open-dot" | "triangle" | "cross" | "slashed-ring";

const SHAPE_GLYPHS: Record<StatusShape, string> = {
  dot: "●",
  ring: "○",
  "open-dot": "◌",
  triangle: "▲",
  cross: "✕",
  "slashed-ring": "⊘",
};

const DEFAULT_SHAPES: Record<StatusTone, StatusShape> = {
  ok: "dot",
  warn: "triangle",
  danger: "cross",
  muted: "ring",
};

interface StatusChipProps {
  tone: StatusTone;
  label: string;
  shape?: StatusShape;
  className?: string;
}

export function StatusChip({
  tone,
  label,
  shape,
  className,
}: StatusChipProps) {
  const glyph = SHAPE_GLYPHS[shape ?? DEFAULT_SHAPES[tone]];
  const classes = className
    ? `status-chip status-chip-${tone} ${className}`
    : `status-chip status-chip-${tone}`;
  return (
    <span className={classes}>
      <span aria-hidden="true">{glyph}</span> {label}
    </span>
  );
}
