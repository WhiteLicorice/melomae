// @ts-expect-error type error without @types/node package
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
// @ts-expect-error type error without @types/node package
import { tmpdir } from "node:os";
// @ts-expect-error type error without @types/node package
import { dirname, join, resolve } from "node:path";
// @ts-expect-error type error without @types/node package
import { fileURLToPath } from "node:url";
// @ts-expect-error type error without @types/node package
import { deflateSync } from "node:zlib";
import { describe, expect, it } from "vitest";

import {
  assertContrastSample,
  assertE2eBinary,
  assertFocusOrder,
  assertWebView2MatchesDriver,
  decodePng,
  formatPaintedColor,
  pngPixel,
  samePaintedColor,
// @ts-expect-error type error without @types/node package
} from "./e2e/preflight.mjs";

interface PngBuffer {
  length: number;
  [index: number]: number;
  [Symbol.iterator](): Iterator<number>;
  subarray(start?: number, end?: number): PngBuffer;
  readUInt32BE(offset: number): number;
  toString(encoding: string, start?: number, end?: number): string;
  writeUInt32BE(value: number, offset: number): number;
  fill(value: number): this;
}

declare const Buffer: {
  alloc(size: number): PngBuffer;
  from(value: string | number[]): PngBuffer;
  concat(list: PngBuffer[]): PngBuffer;
};

function makePng(width: number, height: number, rows: number[][]): PngBuffer {
  const raw = Buffer.alloc(height * (1 + width * 3));
  for (let y = 0; y < height; y++) {
    const rowStart = y * (1 + width * 3);
    raw[rowStart] = 0;
    for (let x = 0; x < width; x++) {
      const value = rows[y][x];
      raw[rowStart + 1 + x * 3] = (value >> 16) & 0xff;
      raw[rowStart + 2 + x * 3] = (value >> 8) & 0xff;
      raw[rowStart + 3 + x * 3] = value & 0xff;
    }
  }
  const chunk = (type: string, data: PngBuffer): PngBuffer => {
    const length = Buffer.alloc(4);
    length.writeUInt32BE(data.length, 0);
    const body = Buffer.concat([Buffer.from(type), data]);
    const crc = Buffer.alloc(4);
    let c = 0xffffffff;
    for (const byte of body) {
      c ^= byte;
      for (let i = 0; i < 8; i++) {
        c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
      }
    }
    crc.writeUInt32BE((c ^ 0xffffffff) >>> 0, 0);
    return Buffer.concat([length, body, crc]);
  };
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(width, 0);
  ihdr.writeUInt32BE(height, 4);
  ihdr[8] = 8;
  ihdr[9] = 2;
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk("IHDR", ihdr),
    chunk("IDAT", deflateSync(raw)),
    chunk("IEND", Buffer.alloc(0)),
  ]);
}

describe("E2E preflight checks", () => {
  it("refuses a binary that lacks the embedded e2e-data override", () => {
    const dir = mkdtempSync(join(tmpdir(), "melomae-e2e-guard-"));
    try {
      const normalBin = join(dir, "melomae.exe");
      writeFileSync(normalBin, "normal shipped binary payload");
      expect(() => assertE2eBinary(normalBin)).toThrow(/e2e-data/);

      const e2eBin = join(dir, "melomae-e2e.exe");
      writeFileSync(e2eBin, "binary with ./e2e-data embedded");
      expect(() => assertE2eBinary(e2eBin)).not.toThrow();
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("reports a mismatched WebView2 major version with the file to update", () => {
    expect(() => assertWebView2MatchesDriver("160.0.1000.1", "159.0.4402.78")).toThrow(
      /tools\/fetch_e2e_drivers\.py/,
    );
    expect(() =>
      assertWebView2MatchesDriver("159.0.4402.99", "159.0.4402.78"),
    ).not.toThrow();
  });

  it("fails when focus order or contrast breaks", () => {
    expect(() =>
      assertFocusOrder([
        { text: "Restore" },
        { text: "Queue" },
        { text: "History" },
        { text: "Settings" },
        { text: "Skip to content" },
      ]),
    ).toThrow(/Focus order mismatch/);
    expect(() =>
      assertFocusOrder([
        { text: "Skip to content" },
        { text: "Website" },
        { text: "Restore" },
        { text: "Queue" },
        { text: "History" },
        { text: "Settings" },
      ]),
    ).not.toThrow();

    expect(() =>
      assertContrastSample("light", {
        bodyRatio: 15.4,
        activeRatio: 3.1,
        railBodyRatio: 16.5,
      }),
    ).toThrow(/activeRatio/);
  });

  it("decodes screenshot pixels and compares painted colors", () => {
    const png = decodePng(
      makePng(2, 2, [
        [0x37006e, 0xffffff],
        [0x000000, 0x1aebff],
      ]),
    );
    expect(png.width).toBe(2);
    expect(png.height).toBe(2);
    expect(pngPixel(png, 0, 0)).toEqual([0x37, 0x00, 0x6e, 255]);
    expect(pngPixel(png, 1, 0)).toEqual([255, 255, 255, 255]);
    expect(pngPixel(png, 1, 1)).toEqual([0x1a, 0xeb, 0xff, 255]);
    expect(formatPaintedColor(pngPixel(png, 0, 0))).toBe("rgb(55, 0, 110)");
    expect(samePaintedColor(pngPixel(png, 0, 0), pngPixel(png, 1, 0))).toBe(false);
    expect(samePaintedColor(pngPixel(png, 1, 0), [254, 255, 255, 255])).toBe(true);
  });

  it("rejects a non-PNG screenshot", () => {
    expect(() => decodePng(Buffer.from("not a png"))).toThrow(/Not a PNG/);
  });

  it("reads a real saved screenshot from the FC evidence folder when present", () => {
    const shot = join(
      "D:/Creative Corner/Projects/Software/melomae/.claygo/rep/FC-look",
      "FC-queue-active-forced-light-1100x720.png",
    );
    let buffer: PngBuffer;
    try {
      buffer = readFileSync(shot);
    } catch {
      return;
    }
    const png = decodePng(buffer);
    expect(png.width).toBeGreaterThan(0);
    expect(png.height).toBeGreaterThan(0);
  });
});

describe("E2E workflow mode input", () => {
  it("offers theme and full modes with theme as the default", () => {
    const workflow = readFileSync(
      resolve(
        dirname(fileURLToPath(import.meta.url)),
        "..",
        ".github",
        "workflows",
        "e2e.yml",
      ),
      "utf8",
    ) as string;
    expect(workflow).toContain("workflow_dispatch:");
    expect(workflow).toMatch(/inputs:\s*\n\s*mode:/);
    expect(workflow).toMatch(
      /options:\s*\n\s*-\s*theme\s*\n\s*-\s*full\s*\n\s*-\s*startup/,
    );
    expect(workflow).toMatch(/default:\s*theme/);
    expect(workflow).not.toMatch(/E2E_ONLY:\s*theme\s*$/m);
    expect(workflow).toContain("inputs.mode");
    expect(workflow).not.toContain("53159157713");
    expect(workflow).not.toContain("old harness mismatches");
    expect(workflow).toContain("tests/e2e/startup.mjs");
  });
});
