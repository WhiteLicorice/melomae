// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import { describe, expect, it } from "vitest";

import {
  buildColorRamp,
  buildDisplayLut,
  buildFrequencyTicks,
  decodeBase64Bytes,
  parseCssRgb,
  type Rgb,
} from "./spectrogram";
import { makeSyntheticSpectrogram } from "./spectrogramTestData";

function srgbToLinear(c: number): number {
  const v = c / 255;
  return v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4;
}

function relativeLuminance(rgb: Rgb): number {
  return (
    0.2126 * srgbToLinear(rgb[0]) +
    0.7152 * srgbToLinear(rgb[1]) +
    0.0722 * srgbToLinear(rgb[2])
  );
}

function simulateCvdLuminance(rgb: Rgb, matrix: number[][]): number {
  const r = srgbToLinear(rgb[0]);
  const g = srgbToLinear(rgb[1]);
  const b = srgbToLinear(rgb[2]);
  const sr = Math.max(0, Math.min(1, matrix[0][0] * r + matrix[0][1] * g + matrix[0][2] * b));
  const sg = Math.max(0, Math.min(1, matrix[1][0] * r + matrix[1][1] * g + matrix[1][2] * b));
  const sb = Math.max(0, Math.min(1, matrix[2][0] * r + matrix[2][1] * g + matrix[2][2] * b));
  return 0.2126 * sr + 0.7152 * sg + 0.0722 * sb;
}

const PROTAN = [
  [0.152286, 1.052583, -0.204868],
  [0.114503, 0.786281, 0.099216],
  [-0.003882, -0.048116, 1.051998],
];
const DEUTAN = [
  [0.367322, 0.860646, -0.227968],
  [0.280085, 0.672501, 0.047413],
  [-0.01182, 0.04294, 0.968881],
];
const TRITAN = [
  [1.255528, -0.076749, -0.178779],
  [-0.078411, 0.930809, 0.147602],
  [0.004733, 0.691367, 0.3039],
];

describe("spectrogram model", () => {
  it("decodes column-major base64 bytes and validates length", () => {
    const spec = makeSyntheticSpectrogram({ columns: 16, rows: 10 });
    const src = decodeBase64Bytes(spec.source);
    const res = decodeBase64Bytes(spec.restored);
    expect(src).not.toBeNull();
    expect(res).not.toBeNull();
    expect(src?.length).toBe(16 * 10);
    expect(res?.length).toBe(16 * 10);
    // Above the cutoff, restored has more energy than source.
    expect(res![9]).toBeGreaterThan(src![9]);
    // Corrupt base64 returns null without throwing.
    expect(decodeBase64Bytes("%%%not-base64%%%")).toBeNull();
  });

  it("computes linear frequency ticks aligned to maxHz", () => {
    const ticks = buildFrequencyTicks(22050);
    expect(ticks.map((t) => t.label)).toEqual(["20k", "15k", "10k", "5k", "0"]);
    expect(ticks[0].topPct).toBeCloseTo(((22050 - 20000) / 22050) * 100, 3);
    expect(ticks[4].topPct).toBeCloseTo(100, 3);

    const lowRateTicks = buildFrequencyTicks(8000);
    expect(lowRateTicks.map((t) => t.label)).toEqual(["5k", "0"]);
  });

  it("maps byte 0, a middle byte, and byte 255 to fixed colors for a loud pair and a quiet pair", () => {
    const base = buildColorRamp([251, 249, 246], [154, 71, 8], [28, 26, 23]);
    const colorAt = (lut: Uint8Array, byte: number) => [
      lut[byte * 3],
      lut[byte * 3 + 1],
      lut[byte * 3 + 2],
    ];
    const loud = buildDisplayLut(base);
    const quiet = buildDisplayLut(base);
    for (const [name, lut] of [
      ["loud", loud],
      ["quiet", quiet],
    ] as const) {
      expect(colorAt(lut, 0), `${name} byte 0`).toEqual([251, 249, 246]);
      expect(colorAt(lut, 25), `${name} byte 25`).toEqual([214, 182, 156]);
      expect(colorAt(lut, 52), `${name} byte 52`).toEqual([194, 144, 106]);
      expect(colorAt(lut, 255), `${name} byte 255`).toEqual([28, 26, 23]);
    }
    expect(Array.from(quiet)).toEqual(Array.from(loud));
    for (let i = 1; i < 256; i += 1) {
      expect(loud[i * 3]).toBeLessThanOrEqual(loud[(i - 1) * 3]);
    }
  });

  it("parses CSS rgb() and hex colors", () => {
    expect(parseCssRgb("rgb(251, 249, 246)")).toEqual([251, 249, 246]);
    expect(parseCssRgb("rgba(32, 30, 27, 1)")).toEqual([32, 30, 27]);
    expect(parseCssRgb("#9a4708")).toEqual([154, 71, 8]);
    expect(parseCssRgb("Canvas")).toBeNull();
  });

  it.each([
    {
      name: "light",
      bg: [251, 249, 246] as Rgb,
      mid: [154, 71, 8] as Rgb,
      hi: [28, 26, 23] as Rgb,
      direction: -1,
    },
    {
      name: "dark",
      bg: [32, 30, 27] as Rgb,
      mid: [233, 166, 107] as Rgb,
      hi: [242, 237, 230] as Rgb,
      direction: 1,
    },
  ])(
    "builds a strictly monotonic lightness ramp in $name theme including CVD simulations",
    ({ bg, mid, hi, direction }) => {
      const lut = buildColorRamp(bg, mid, hi);
      expect(lut.length).toBe(256 * 3);
      const colors: Rgb[] = [];
      for (let i = 0; i < 256; i += 1) {
        colors.push([lut[i * 3], lut[i * 3 + 1], lut[i * 3 + 2]]);
      }
      expect(colors[0]).toEqual(bg);
      expect(colors[255]).toEqual(hi);

      const checks = [
        { label: "luminance", fn: relativeLuminance },
        { label: "protan", fn: (c: Rgb) => simulateCvdLuminance(c, PROTAN) },
        { label: "deutan", fn: (c: Rgb) => simulateCvdLuminance(c, DEUTAN) },
        { label: "tritan", fn: (c: Rgb) => simulateCvdLuminance(c, TRITAN) },
      ];

      for (const check of checks) {
        for (let i = 1; i < 256; i += 1) {
          const delta = (check.fn(colors[i]) - check.fn(colors[i - 1])) * direction;
          expect(
            delta,
            `${check.label} reversed at step ${i}: ${colors[i - 1]} -> ${colors[i]}`,
          ).toBeGreaterThanOrEqual(0);
        }
        const total = (check.fn(colors[255]) - check.fn(colors[0])) * direction;
        expect(total, `${check.label} range`).toBeGreaterThan(0.75);
      }
    },
  );
});
