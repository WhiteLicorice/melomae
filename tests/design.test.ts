import { describe, expect, it } from "vitest";

import designSource from "../DESIGN.md?raw";

type Theme = "light" | "dark";

interface ContrastPair {
  label: string;
  foreground: string;
  background: string;
  minimum: number;
}

const THEMES: Theme[] = ["light", "dark"];
const THEME_SUFFIX = /-(light|dark)$/;
const TEXT_MINIMUM = 4.5;
const NON_TEXT_MINIMUM = 3;
const NON_TEXT_FOREGROUNDS = new Set([
  "control-edge",
  "focus",
  "progress-fill",
]);
const REQUIRED_BACKGROUNDS = ["canvas", "surface"] as const;

function readFrontmatter(source: string): string {
  const match = /^---\r?\n([\s\S]*?)\r?\n---\r?\n/.exec(source);
  if (match === null) {
    throw new Error("DESIGN.md has no YAML frontmatter.");
  }
  return match[1];
}

function readColorTokens(source: string): Map<string, string> {
  const block = /^colors:\r?\n((?:[ \t]+\S.*\r?\n)+)/m.exec(
    readFrontmatter(source),
  );
  if (block === null) {
    throw new Error("DESIGN.md has no color tokens in its frontmatter.");
  }

  const tokens = new Map<string, string>();
  for (const line of block[1].split(/\r?\n/)) {
    const entry = /^[ \t]+([a-z0-9-]+):\s*"(#[0-9a-fA-F]{6})"\s*$/.exec(line);
    if (entry !== null) {
      tokens.set(entry[1], entry[2].toLowerCase());
    }
  }
  return tokens;
}

function readContrastPairs(source: string): ContrastPair[] {
  const start = source.indexOf("### Contrast pairs");
  if (start === -1) {
    throw new Error("DESIGN.md has no '### Contrast pairs' table.");
  }

  const pairs: ContrastPair[] = [];
  for (const line of source.slice(start).split(/\r?\n/).slice(1)) {
    if (line.startsWith("## ")) {
      break;
    }
    if (!line.startsWith("|")) {
      continue;
    }
    const cells = line.split("|").map((cell) => cell.trim());
    if (cells.length !== 6) {
      throw new Error(
        `Contrast table row is malformed. It must have 4 columns but it has ${cells.length - 2} columns: ${line}`,
      );
    }
    const [, label, foreground, background, minimum] = cells;
    if (label === "Pair" || /^-+$/.test(label)) {
      continue;
    }
    const required = Number(minimum);
    if (!Number.isFinite(required)) {
      throw new Error(`Contrast pair has no numeric minimum: ${line}`);
    }
    pairs.push({ label, foreground, background, minimum: required });
  }
  return pairs;
}

function requiredMinimum(foreground: string): number {
  return NON_TEXT_FOREGROUNDS.has(foreground)
    ? NON_TEXT_MINIMUM
    : TEXT_MINIMUM;
}

function requirePinnedMinimums(pairs: ContrastPair[]): void {
  for (const pair of pairs) {
    const required = requiredMinimum(pair.foreground);
    if (pair.minimum < required) {
      throw new Error(
        `Contrast pair "${pair.label}" has a lowered minimum. The row requires ${pair.minimum}:1 but ${pair.foreground} pairs must require at least ${required}:1.`,
      );
    }
  }
}

function requireBackgroundRows(pairs: ContrastPair[]): void {
  for (const foreground of NON_TEXT_FOREGROUNDS) {
    for (const background of REQUIRED_BACKGROUNDS) {
      const found = pairs.some(
        (pair) =>
          pair.foreground === foreground && pair.background === background,
      );
      if (!found) {
        throw new Error(
          `Contrast pair for ${foreground} is missing its ${background} row. ${foreground} needs both a canvas row and a surface row.`,
        );
      }
    }
  }
}

function validateContrastPairs(pairs: ContrastPair[]): void {
  requirePinnedMinimums(pairs);
  requireBackgroundRows(pairs);
}

function checkContrastTable(source: string): ContrastPair[] {
  const pairs = readContrastPairs(source);
  validateContrastPairs(pairs);
  return pairs;
}

function luminance(hex: string): number {
  const channel = (offset: number): number => {
    const value = parseInt(hex.slice(1 + offset, 3 + offset), 16) / 255;
    return value <= 0.03928 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4;
  };
  return 0.2126 * channel(0) + 0.7152 * channel(2) + 0.0722 * channel(4);
}

function contrast(foreground: string, background: string): number {
  const first = luminance(foreground);
  const second = luminance(background);
  const [bright, dark] = first > second ? [first, second] : [second, first];
  return (bright + 0.05) / (dark + 0.05);
}

describe("DESIGN.md", () => {
  const tokens = readColorTokens(designSource);
  const pairs = readContrastPairs(designSource);

  it("computes the WCAG ratio of two known pairs", () => {
    expect(contrast("#000000", "#ffffff")).toBeCloseTo(21, 2);
    expect(contrast("#777777", "#ffffff")).toBeCloseTo(4.48, 2);
  });

  it("gives every color token a light value and a dark value", () => {
    const names = new Set(
      [...tokens.keys()].map((token) => token.replace(THEME_SUFFIX, "")),
    );

    expect(names.size).toBeGreaterThan(0);
    for (const name of names) {
      expect(tokens.has(`${name}-light`), `${name} has no light value.`).toBe(
        true,
      );
      expect(tokens.has(`${name}-dark`), `${name} has no dark value.`).toBe(
        true,
      );
    }
  });

  it("pins each row minimum at 4.5 for text and 3 for non-text", () => {
    requirePinnedMinimums(pairs);
  });

  it("requires a canvas row and a surface row for control-edge, focus, and progress-fill", () => {
    requireBackgroundRows(pairs);
  });

  it("defines the progress fill token for both themes", () => {
    expect(
      tokens.has("progress-fill-light"),
      "progress-fill has no light value.",
    ).toBe(true);
    expect(
      tokens.has("progress-fill-dark"),
      "progress-fill has no dark value.",
    ).toBe(true);
  });

  it.each(THEMES)("meets every stated minimum in the %s theme", (theme) => {
    expect(pairs.length).toBeGreaterThan(0);

    for (const pair of pairs) {
      const foreground = tokens.get(`${pair.foreground}-${theme}`);
      const background = tokens.get(`${pair.background}-${theme}`);
      if (foreground === undefined || background === undefined) {
        throw new Error(
          `${pair.label} in the ${theme} theme names a token that DESIGN.md does not define.`,
        );
      }

      const ratio = contrast(foreground, background);
      expect(
        ratio,
        `${pair.label} in the ${theme} theme: ${pair.foreground} on ${pair.background} is ${ratio.toFixed(2)}:1 and the table requires ${pair.minimum}:1.`,
      ).toBeGreaterThanOrEqual(pair.minimum);
    }
  });
});

describe("weakened contrast tables", () => {
  const validRows = [
    "| Body text on canvas | ink | canvas | 4.5 |",
    "| Body text on surface | ink | surface | 4.5 |",
    "| Control edge on canvas | control-edge | canvas | 3 |",
    "| Control edge on surface | control-edge | surface | 3 |",
    "| Focus ring on canvas | focus | canvas | 3 |",
    "| Focus ring on surface | focus | surface | 3 |",
    "| Progress fill on canvas | progress-fill | canvas | 3 |",
    "| Progress fill on surface | progress-fill | surface | 3 |",
  ];

  function inlineTable(rows: string[]): string {
    return [
      "### Contrast pairs",
      "",
      "| Pair | Foreground | Background | Minimum |",
      "| --- | --- | --- | --- |",
      ...rows,
      "",
      "## Typography",
    ].join("\n");
  }

  it("accepts a valid inline table", () => {
    expect(checkContrastTable(inlineTable(validRows))).toHaveLength(
      validRows.length,
    );
  });

  it("fails a lowered minimum by its own message", () => {
    const loweredText = inlineTable([
      "| Body text on canvas | ink | canvas | 1 |",
      ...validRows.slice(1),
    ]);
    expect(() => checkContrastTable(loweredText)).toThrow(/lowered minimum/);

    const loweredEdge = inlineTable([
      ...validRows.slice(0, 2),
      "| Control edge on canvas | control-edge | canvas | 1 |",
      ...validRows.slice(3),
    ]);
    expect(() => checkContrastTable(loweredEdge)).toThrow(/lowered minimum/);
  });

  it("fails a malformed row by its own message", () => {
    const malformed = inlineTable([
      "| Body text on canvas | ink | canvas | 4.5",
      ...validRows.slice(1),
    ]);
    expect(() => checkContrastTable(malformed)).toThrow(/malformed/);
  });

  it("fails a missing background row by its own message", () => {
    const missingSurface = inlineTable(
      validRows.filter((row) => !row.startsWith("| Focus ring on surface")),
    );
    expect(() => checkContrastTable(missingSurface)).toThrow(
      /missing its surface row/,
    );
  });
});
