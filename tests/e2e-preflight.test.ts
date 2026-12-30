// @ts-expect-error type error without @types/node package
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
// @ts-expect-error type error without @types/node package
import { tmpdir } from "node:os";
// @ts-expect-error type error without @types/node package
import { join } from "node:path";
import { describe, expect, it } from "vitest";

import {
  assertContrastSample,
  assertE2eBinary,
  assertFocusOrder,
  assertWebView2MatchesDriver,
// @ts-expect-error plain ESM helper module with no .d.ts file
} from "./e2e/preflight.mjs";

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
      assertContrastSample("light", {
        bodyRatio: 15.4,
        activeRatio: 3.1,
        railBodyRatio: 16.5,
      }),
    ).toThrow(/activeRatio/);
  });
});
