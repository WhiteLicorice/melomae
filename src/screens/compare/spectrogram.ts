// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS

export type CompareSpectrogram = {
  columns: number;
  rows: number;
  maxHz: number;
  source: string;
  restored: string;
};

export type Rgb = readonly [number, number, number];

export interface FrequencyTick {
  hz: number;
  label: string;
  topPct: number;
}

export interface SpectrogramPalette {
  bg: Rgb;
  mid: Rgb;
  hi: Rgb;
}

export const SPECTROGRAM_MARKS_HZ: readonly number[] = [
  20000, 15000, 10000, 5000, 0,
];

const FALLBACK_BG: Rgb = [251, 249, 246];
const FALLBACK_MID: Rgb = [154, 71, 8];
const FALLBACK_HI: Rgb = [28, 26, 23];

/** Lifts quiet detail so real music above 15 kHz stays visible under the pair ceiling. */
export const SPECTROGRAM_GAMMA = 0.6;

/** The loudest byte in the pair. Both pictures use this one ceiling. */
export function pairMaxByte(source: Uint8Array, restored: Uint8Array): number {
  let max = 0;
  const length = Math.min(source.length, restored.length);
  for (let i = 0; i < length; i += 1) {
    if (source[i] > max) {
      max = source[i];
    }
    if (restored[i] > max) {
      max = restored[i];
    }
  }
  return max;
}

/**
 * Expands the pair's 0..maxByte range across the full color ramp with a
 * gamma curve. Byte 0 stays at the background and the pair ceiling reaches
 * the strongest ink. Both pictures share the one LUT built from the pair.
 */
export function buildDisplayLut(baseLut: Uint8Array, maxByte: number): Uint8Array {
  const ceiling = Math.max(1, Math.min(255, Math.round(maxByte)));
  const lut = new Uint8Array(256 * 3);
  for (let i = 0; i < 256; i += 1) {
    const normalized = Math.min(1, i / ceiling);
    const index = Math.round(normalized ** SPECTROGRAM_GAMMA * 255) * 3;
    const base = i * 3;
    lut[base] = baseLut[index];
    lut[base + 1] = baseLut[index + 1];
    lut[base + 2] = baseLut[index + 2];
  }
  return lut;
}

function srgbToLinear(channel: number): number {
  const v = channel / 255;
  return v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4;
}

function relativeLuminance(rgb: Rgb): number {
  return (
    0.2126 * srgbToLinear(rgb[0]) +
    0.7152 * srgbToLinear(rgb[1]) +
    0.0722 * srgbToLinear(rgb[2])
  );
}

function lightnessLStar(rgb: Rgb): number {
  const y = relativeLuminance(rgb);
  return y > 0.008856 ? 116 * Math.cbrt(y) - 16 : 903.3 * y;
}

/**
 * Builds a 256-entry RGB lookup table from panel background through accent
 * to ink. The accent stop is placed at its proportional CIE L* position so
 * perceived lightness progresses evenly across dB in both themes.
 */
export function buildColorRamp(bg: Rgb, mid: Rgb, hi: Rgb): Uint8Array {
  const lut = new Uint8Array(256 * 3);
  const lBg = lightnessLStar(bg);
  const lMid = lightnessLStar(mid);
  const lHi = lightnessLStar(hi);
  const span = lHi - lBg;
  const rawStop = Math.abs(span) > 1e-6 ? (lMid - lBg) / span : 0.5;
  const midStop = Math.max(0.05, Math.min(0.95, rawStop));

  for (let i = 0; i < 256; i += 1) {
    const t = i / 255;
    let r: number;
    let g: number;
    let b: number;
    if (t <= midStop) {
      const u = t / midStop;
      r = bg[0] + (mid[0] - bg[0]) * u;
      g = bg[1] + (mid[1] - bg[1]) * u;
      b = bg[2] + (mid[2] - bg[2]) * u;
    } else {
      const u = (t - midStop) / (1 - midStop);
      r = mid[0] + (hi[0] - mid[0]) * u;
      g = mid[1] + (hi[1] - mid[1]) * u;
      b = mid[2] + (hi[2] - mid[2]) * u;
    }
    const base = i * 3;
    lut[base] = Math.round(r);
    lut[base + 1] = Math.round(g);
    lut[base + 2] = Math.round(b);
  }
  return lut;
}

export function buildFrequencyTicks(maxHz: number): FrequencyTick[] {
  if (!Number.isFinite(maxHz) || maxHz <= 0) {
    return [];
  }
  return SPECTROGRAM_MARKS_HZ.filter((hz) => hz < maxHz).map((hz) => ({
    hz,
    label: hz === 0 ? "0" : `${hz / 1000}k`,
    topPct: ((maxHz - hz) / maxHz) * 100,
  }));
}

export function decodeBase64Bytes(base64: string): Uint8Array | null {
  if (typeof base64 !== "string" || base64.length === 0) {
    return null;
  }
  try {
    const binary = atob(base64);
    const bytes = new Uint8Array(binary.length);
    for (let i = 0; i < binary.length; i += 1) {
      bytes[i] = binary.charCodeAt(i);
    }
    return bytes;
  } catch {
    return null;
  }
}

export function parseCssRgb(value: string): Rgb | null {
  const trimmed = value.trim();
  const rgbMatch =
    /^rgba?\(\s*(\d{1,3})\s*,\s*(\d{1,3})\s*,\s*(\d{1,3})(?:\s*,\s*[\d.]+)?\s*\)$/i.exec(
      trimmed,
    );
  if (rgbMatch) {
    return [
      Math.max(0, Math.min(255, Number(rgbMatch[1]))),
      Math.max(0, Math.min(255, Number(rgbMatch[2]))),
      Math.max(0, Math.min(255, Number(rgbMatch[3]))),
    ];
  }
  const hexMatch = /^#([0-9a-f]{2})([0-9a-f]{2})([0-9a-f]{2})$/i.exec(trimmed);
  if (hexMatch) {
    return [
      parseInt(hexMatch[1], 16),
      parseInt(hexMatch[2], 16),
      parseInt(hexMatch[3], 16),
    ];
  }
  return null;
}

function resolveCssColor(parent: HTMLElement, cssValue: string): Rgb | null {
  const probe = document.createElement("span");
  probe.style.position = "absolute";
  probe.style.visibility = "hidden";
  probe.style.pointerEvents = "none";
  probe.style.setProperty("forced-color-adjust", "none");
  probe.style.color = cssValue;
  parent.appendChild(probe);
  try {
    const computed = window.getComputedStyle(probe).color;
    return parseCssRgb(computed);
  } finally {
    probe.remove();
  }
}

export function readSpectrogramPalette(element: HTMLElement): SpectrogramPalette {
  const forcedColors =
    typeof window !== "undefined" &&
    typeof window.matchMedia === "function" &&
    window.matchMedia("(forced-colors: active)").matches;

  if (forcedColors) {
    const bg = resolveCssColor(element, "Canvas") ?? FALLBACK_HI;
    const hi = resolveCssColor(element, "CanvasText") ?? FALLBACK_BG;
    const mid: Rgb = [
      Math.round((bg[0] + hi[0]) / 2),
      Math.round((bg[1] + hi[1]) / 2),
      Math.round((bg[2] + hi[2]) / 2),
    ];
    return { bg, mid, hi };
  }

  const rootStyles = window.getComputedStyle(document.documentElement);
  const bg =
    parseCssRgb(rootStyles.getPropertyValue("--color-surface")) ??
    resolveCssColor(element, "var(--color-surface)") ??
    FALLBACK_BG;
  const mid =
    parseCssRgb(rootStyles.getPropertyValue("--color-accent")) ??
    resolveCssColor(element, "var(--color-accent)") ??
    FALLBACK_MID;
  const hi =
    parseCssRgb(rootStyles.getPropertyValue("--color-ink")) ??
    resolveCssColor(element, "var(--color-ink)") ??
    FALLBACK_HI;
  return { bg, mid, hi };
}

/**
 * Draws a column-major spectrogram byte buffer (lowest frequency row first)
 * onto a canvas, scaled to its current CSS size and devicePixelRatio.
 */
export function renderSpectrogramCanvas(
  canvas: HTMLCanvasElement,
  bytes: Uint8Array | null,
  columns: number,
  rows: number,
  lut: Uint8Array,
): boolean {
  const ctx = canvas.getContext("2d");
  if (!ctx) {
    return false;
  }

  const rect = canvas.getBoundingClientRect();
  const dpr =
    typeof window !== "undefined" && Number.isFinite(window.devicePixelRatio)
      ? Math.max(1, window.devicePixelRatio)
      : 1;
  const cssW = rect.width > 0 ? rect.width : Math.max(1, columns);
  const cssH = rect.height > 0 ? rect.height : Math.max(1, rows);
  const targetW = Math.max(1, Math.round(cssW * dpr));
  const targetH = Math.max(1, Math.round(cssH * dpr));

  if (canvas.width !== targetW) {
    canvas.width = targetW;
  }
  if (canvas.height !== targetH) {
    canvas.height = targetH;
  }

  if (
    bytes === null ||
    columns <= 0 ||
    rows <= 0 ||
    bytes.length < columns * rows
  ) {
    ctx.clearRect(0, 0, targetW, targetH);
    return false;
  }

  const offscreen = document.createElement("canvas");
  offscreen.width = columns;
  offscreen.height = rows;
  const offCtx = offscreen.getContext("2d");
  if (!offCtx) {
    ctx.clearRect(0, 0, targetW, targetH);
    return false;
  }

  const image = offCtx.createImageData(columns, rows);
  const pixels = image.data;

  for (let x = 0; x < columns; x += 1) {
    const colOffset = x * rows;
    for (let r = 0; r < rows; r += 1) {
      const value = bytes[colOffset + r];
      const lutIndex = value * 3;
      const y = rows - 1 - r;
      const pixelIndex = (y * columns + x) * 4;
      pixels[pixelIndex] = lut[lutIndex];
      pixels[pixelIndex + 1] = lut[lutIndex + 1];
      pixels[pixelIndex + 2] = lut[lutIndex + 2];
      pixels[pixelIndex + 3] = 255;
    }
  }

  offCtx.putImageData(image, 0, 0);
  ctx.clearRect(0, 0, targetW, targetH);
  ctx.imageSmoothingEnabled = true;
  ctx.imageSmoothingQuality = "high";
  ctx.drawImage(offscreen, 0, 0, targetW, targetH);
  return true;
}
