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
const REQUIRED_PAIRS: ReadonlyArray<{
  foreground: string;
  background: string;
}> = [
  ...["ink", "ink-muted", "accent", "cutoff", "ok", "warn", "danger"].flatMap(
    (foreground) =>
      REQUIRED_BACKGROUNDS.map((background) => ({ foreground, background })),
  ),
  { foreground: "accent-ink", background: "accent" },
  ...["control-edge", "focus", "progress-fill"].flatMap((foreground) =>
    REQUIRED_BACKGROUNDS.map((background) => ({ foreground, background })),
  ),
];

function readFrontmatter(source: string): string {
  const match = /^---\r?\n([\s\S]*?)\r?\n---\r?\n/.exec(source);
  if (match === null) {
    throw new Error("DESIGN.md has no YAML frontmatter.");
  }
  return match[1];
}

function readColorTokens(source: string): Map<string, string> {
  const lines = readFrontmatter(source).split(/\r?\n/);
  const starts = lines.filter((line) => /^colors:\s*$/.test(line));
  if (starts.length !== 1) {
    throw new Error("DESIGN.md must have exactly one colors block.");
  }
  const start = lines.findIndex((line) => /^colors:\s*$/.test(line));

  const tokens = new Map<string, string>();
  for (const line of lines.slice(start + 1)) {
    if (line.trim() === "") {
      continue;
    }
    if (/^[a-z0-9-]+:\s*$/.test(line)) {
      break;
    }
    if (!/^[ \t]/.test(line)) {
      throw new Error(`DESIGN.md has a malformed color token line: ${line}`);
    }
    const entry = /^[ \t]+([a-z0-9-]+):\s*"(#[0-9a-fA-F]{6})"\s*$/.exec(line);
    if (entry === null) {
      throw new Error(`DESIGN.md has a malformed color token line: ${line}`);
    }
    if (tokens.has(entry[1])) {
      throw new Error(
        `DESIGN.md defines the color token ${entry[1]} more than once.`,
      );
    }
    tokens.set(entry[1], entry[2].toLowerCase());
  }
  if (tokens.size === 0) {
    throw new Error("DESIGN.md has no color tokens in its frontmatter.");
  }
  return tokens;
}

const CONTRAST_HEADER = ["", "Pair", "Foreground", "Background", "Minimum", ""];

function readContrastPairs(source: string): ContrastPair[] {
  const lines = source.split(/\r?\n/);
  const headings = lines.filter((line) => /^### Contrast pairs\s*$/.test(line));
  if (headings.length !== 1) {
    throw new Error("DESIGN.md must have exactly one '### Contrast pairs' table.");
  }
  const start = lines.findIndex((line) => /^### Contrast pairs\s*$/.test(line));

  const pairs: ContrastPair[] = [];
  const seen = new Set<string>();
  let pipeLines = 0;
  let sectionEnd = lines.length;
  for (let index = start + 1; index < lines.length; index++) {
    const line = lines[index];
    if (line.startsWith("## ")) {
      sectionEnd = index;
      break;
    }
    if (!line.includes("|")) {
      continue;
    }
    pipeLines++;
    const cells = line.split("|").map((cell) => cell.trim());
    if (pipeLines === 1) {
      const headerOk =
        line.startsWith("|") &&
        cells.length === 6 &&
        CONTRAST_HEADER.every((cell, position) => cells[position] === cell);
      if (!headerOk) {
        throw new Error(
          "Contrast table header is malformed. It must be: | Pair | Foreground | Background | Minimum |",
        );
      }
      continue;
    }
    if (pipeLines === 2) {
      const separatorOk =
        line.startsWith("|") &&
        cells.length === 6 &&
        cells.slice(1, 5).every((cell) => cell === "---");
      if (!separatorOk) {
        throw new Error(
          "Contrast table separator is malformed. It must be: | --- | --- | --- | --- |",
        );
      }
      continue;
    }
    if (!line.startsWith("|")) {
      throw new Error(
        `Contrast table row is malformed. It must start with a pipe: ${line}`,
      );
    }
    if (cells.length !== 6) {
      throw new Error(
        `Contrast table row is malformed. It must have 4 columns but it has ${cells.length - 2} columns: ${line}`,
      );
    }
    const [, label, foreground, background, minimum] = cells;
    const required = Number(minimum);
    if (!Number.isFinite(required)) {
      throw new Error(`Contrast pair has no numeric minimum: ${line}`);
    }
    const key = `${foreground}|${background}`;
    if (seen.has(key)) {
      throw new Error(
        `Contrast table has a duplicate row for ${foreground} on ${background}: ${line}`,
      );
    }
    seen.add(key);
    pairs.push({ label, foreground, background, minimum: required });
  }
  if (pipeLines === 0) {
    throw new Error(
      "Contrast table header is malformed. It must be: | Pair | Foreground | Background | Minimum |",
    );
  }
  if (pipeLines === 1) {
    throw new Error(
      "Contrast table separator is malformed. It must be: | --- | --- | --- | --- |",
    );
  }
  for (const line of lines.slice(sectionEnd)) {
    if (!line.includes("|")) {
      continue;
    }
    const cells = line.split("|").map((cell) => cell.trim());
    const isContrastHeader =
      cells.length === 6 &&
      CONTRAST_HEADER.every((cell, position) => cells[position] === cell);
    if (isContrastHeader) {
      throw new Error(
        `DESIGN.md has a second contrast table after the contrast section: ${line}`,
      );
    }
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

function requireRequiredPairs(pairs: ContrastPair[]): void {
  for (const { foreground, background } of REQUIRED_PAIRS) {
    const count = pairs.filter(
      (pair) =>
        pair.foreground === foreground && pair.background === background,
    ).length;
    if (count === 0) {
      throw new Error(
        `Contrast pair for ${foreground} is missing its ${background} row.`,
      );
    }
    if (count > 1) {
      throw new Error(
        `Contrast table has ${count} rows for ${foreground} on ${background}.`,
      );
    }
  }
}

const TOKENS_WITHOUT_CONTRAST_ROWS = new Map<string, string>([
  [
    "border",
    "Border divides content only. It carries no text and outlines no control.",
  ],
]);

function requireTokenContrastRows(
  tokens: Map<string, string>,
  pairs: ContrastPair[],
): void {
  const names = new Set(
    [...tokens.keys()].map((token) => token.replace(THEME_SUFFIX, "")),
  );
  for (const name of names) {
    if (TOKENS_WITHOUT_CONTRAST_ROWS.has(name)) {
      continue;
    }
    const found = pairs.some(
      (pair) => pair.foreground === name || pair.background === name,
    );
    if (!found) {
      throw new Error(
        `Color token ${name} has no contrast row. Add a contrast row for ${name} or name an exemption with a reason.`,
      );
    }
  }
}

function requireProgressAccentContrast(tokens: Map<string, string>): void {
  for (const theme of THEMES) {
    const progress = tokens.get(`progress-fill-${theme}`);
    const accent = tokens.get(`accent-${theme}`);
    if (progress === undefined || accent === undefined) {
      throw new Error(`progress-fill or accent has no ${theme} value.`);
    }
    const ratio = contrast(progress, accent);
    if (ratio < 1.15) {
      throw new Error(
        `progress-fill in the ${theme} theme reaches ${ratio.toFixed(2)}:1 against accent. It needs at least 1.15:1.`,
      );
    }
  }
}

function validateContrastPairs(pairs: ContrastPair[]): void {
  requirePinnedMinimums(pairs);
  requireRequiredPairs(pairs);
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

  it("requires every contrast pair exactly once", () => {
    requireRequiredPairs(pairs);
  });

  it("requires a contrast row for every color token", () => {
    requireTokenContrastRows(tokens, pairs);
  });

  it("gives progress-fill a value distinct from every other token in its theme", () => {
    for (const theme of THEMES) {
      const progress = tokens.get(`progress-fill-${theme}`);
      expect(progress, `progress-fill has no ${theme} value.`).toBeDefined();
      for (const [name, value] of tokens) {
        if (name.startsWith("progress-fill") || !name.endsWith(`-${theme}`)) {
          continue;
        }
        expect(progress, `progress-fill-${theme} equals ${name}.`).not.toBe(
          value,
        );
      }
    }
  });

  it("requires progress-fill to differ from accent by at least 1.15 in each theme", () => {
    requireProgressAccentContrast(tokens);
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
  const textForegrounds = [
    "ink",
    "ink-muted",
    "accent",
    "cutoff",
    "ok",
    "warn",
    "danger",
  ];
  const validRows = [
    ...textForegrounds.flatMap((foreground) =>
      REQUIRED_BACKGROUNDS.map(
        (background) =>
          `| ${foreground} on ${background} | ${foreground} | ${background} | 4.5 |`,
      ),
    ),
    "| accent-ink on accent | accent-ink | accent | 4.5 |",
    ...["control-edge", "focus", "progress-fill"].flatMap((foreground) =>
      REQUIRED_BACKGROUNDS.map(
        (background) =>
          `| ${foreground} on ${background} | ${foreground} | ${background} | 3 |`,
      ),
    ),
  ];

  function inlineTable(rows: string[], joiner = "\n"): string {
    return [
      "### Contrast pairs",
      "",
      "| Pair | Foreground | Background | Minimum |",
      "| --- | --- | --- | --- |",
      ...rows,
      "",
      "## Typography",
    ].join(joiner);
  }

  function replaceRow(
    rows: string[],
    prefix: string,
    replacement: string,
  ): string[] {
    return rows.map((row) => (row.startsWith(prefix) ? replacement : row));
  }

  function dropRow(rows: string[], prefix: string): string[] {
    return rows.filter((row) => !row.startsWith(prefix));
  }

  it("accepts a valid inline table", () => {
    expect(checkContrastTable(inlineTable(validRows))).toHaveLength(
      validRows.length,
    );
  });

  it("fails a lowered minimum by its own message", () => {
    const loweredText = inlineTable(
      replaceRow(
        validRows,
        "| ink on canvas |",
        "| ink on canvas | ink | canvas | 1 |",
      ),
    );
    expect(() => checkContrastTable(loweredText)).toThrow(/lowered minimum/);

    const loweredEdge = inlineTable(
      replaceRow(
        validRows,
        "| control-edge on canvas |",
        "| control-edge on canvas | control-edge | canvas | 1 |",
      ),
    );
    expect(() => checkContrastTable(loweredEdge)).toThrow(/lowered minimum/);

    const loweredProgress = inlineTable(
      replaceRow(
        validRows,
        "| progress-fill on canvas |",
        "| progress-fill on canvas | progress-fill | canvas | 2 |",
      ),
    );
    expect(() => checkContrastTable(loweredProgress)).toThrow(
      /lowered minimum/,
    );
  });

  it("fails a malformed row by its own message", () => {
    const malformed = inlineTable(
      replaceRow(validRows, "| ink on canvas |", "| ink on canvas | ink | canvas | 4.5"),
    );
    expect(() => checkContrastTable(malformed)).toThrow(/malformed/);
  });

  it("fails a missing background row by its own message", () => {
    const missingSurface = inlineTable(
      dropRow(validRows, "| focus on surface |"),
    );
    expect(() => checkContrastTable(missingSurface)).toThrow(
      /missing its surface row/,
    );
  });

  it("fails a deleted text row by its own message", () => {
    const deletedCanvas = inlineTable(dropRow(validRows, "| ink on canvas |"));
    expect(() => checkContrastTable(deletedCanvas)).toThrow(
      /for ink is missing its canvas row/,
    );

    const deletedAccentInk = inlineTable(
      dropRow(validRows, "| accent-ink on accent |"),
    );
    expect(() => checkContrastTable(deletedAccentInk)).toThrow(
      /for accent-ink is missing its accent row/,
    );
  });

  it("fails a duplicate row by its own message", () => {
    const duplicated = inlineTable([...validRows, validRows[0]]);
    expect(() => checkContrastTable(duplicated)).toThrow(
      /duplicate row for ink on canvas/,
    );
  });

  it("fails a swapped background by its own message", () => {
    const swapped = inlineTable(
      replaceRow(
        validRows,
        "| ink on surface |",
        "| ink on surface | ink | canvas | 4.5 |",
      ),
    );
    expect(() => checkContrastTable(swapped)).toThrow(
      /duplicate row for ink on canvas/,
    );
  });

  it("fails an indented row by its own message", () => {
    const indented = inlineTable(
      replaceRow(validRows, "| ink on canvas |", "  | ink on canvas | ink | canvas | 4.5 |"),
    );
    expect(() => checkContrastTable(indented)).toThrow(/must start with a pipe/);
  });

  it("accepts reordered rows", () => {
    expect(
      checkContrastTable(inlineTable([...validRows].reverse())),
    ).toHaveLength(validRows.length);
  });

  it("accepts CRLF line endings", () => {
    expect(checkContrastTable(inlineTable(validRows, "\r\n"))).toHaveLength(
      validRows.length,
    );
  });

  it("fails a second contrast heading by its own message", () => {
    const secondHeading =
      inlineTable(validRows) +
      "\n\n### Contrast pairs\n\n| Pair | Foreground | Background | Minimum |\n| --- | --- | --- | --- |\n| ink on canvas | ink | canvas | 4.5 |\n";
    expect(() => checkContrastTable(secondHeading)).toThrow(/exactly one/);
  });

  it("fails a second contrast header after the section by its own message", () => {
    const secondHeader =
      inlineTable(validRows) +
      "\n| Pair | Foreground | Background | Minimum |\n| --- | --- | --- | --- |\n| ghost on canvas | ghost | canvas | 4.5 |\n";
    expect(() => checkContrastTable(secondHeader)).toThrow(
      /second contrast table/,
    );
  });

  it("fails a swapped header by its own message", () => {
    const swappedHeader = [
      "### Contrast pairs",
      "",
      "| Pair | Background | Foreground | Minimum |",
      "| --- | --- | --- | --- |",
      ...validRows,
      "",
      "## Typography",
    ].join("\n");
    expect(() => checkContrastTable(swappedHeader)).toThrow(
      /header is malformed/,
    );
  });

  it("fails a deleted header by its own message", () => {
    const deletedHeader = [
      "### Contrast pairs",
      "",
      "| --- | --- | --- | --- |",
      ...validRows,
      "",
      "## Typography",
    ].join("\n");
    expect(() => checkContrastTable(deletedHeader)).toThrow(
      /header is malformed/,
    );
  });

  it("fails a wrong or deleted separator by its own message", () => {
    const wrongSeparator = [
      "### Contrast pairs",
      "",
      "| Pair | Foreground | Background | Minimum |",
      "| x | y | z | w |",
      ...validRows,
      "",
      "## Typography",
    ].join("\n");
    expect(() => checkContrastTable(wrongSeparator)).toThrow(
      /separator is malformed/,
    );

    const deletedSeparator = [
      "### Contrast pairs",
      "",
      "| Pair | Foreground | Background | Minimum |",
      ...validRows,
      "",
      "## Typography",
    ].join("\n");
    expect(() => checkContrastTable(deletedSeparator)).toThrow(
      /separator is malformed/,
    );
  });

  it("fails a pipe line that does not start with a pipe by its own message", () => {
    const noted = inlineTable([
      ...validRows,
      "note | ink on canvas | ink | canvas | 4.5 |",
    ]);
    expect(() => checkContrastTable(noted)).toThrow(/must start with a pipe/);
  });
});

describe("weakened color token blocks", () => {
  function inlineTokens(lines: string[], joiner = "\n"): string {
    return ["---", "name: Melomae", "colors:", ...lines, "typography:", "---", ""].join(
      joiner,
    );
  }

  const validTokenLines = [
    '  ink-light: "#1C1A17"',
    '  ink-dark: "#F2EDE6"',
  ];

  it("accepts a valid inline token block", () => {
    expect(
      readColorTokens(inlineTokens(validTokenLines)).get("ink-light"),
    ).toBe("#1c1a17");
  });

  it("fails a malformed token line by its own message", () => {
    const malformed = inlineTokens([
      ...validTokenLines,
      '  ghost-light: "#12345"',
      "  ghost-dark: not-a-color",
    ]);
    expect(() => readColorTokens(malformed)).toThrow(/malformed color token/);
  });

  it("fails a duplicate token by its own message", () => {
    const duplicated = inlineTokens([
      ...validTokenLines,
      '  ink-light: "#000000"',
    ]);
    expect(() => readColorTokens(duplicated)).toThrow(/more than once/);
  });

  it("accepts tab indents and CRLF line endings", () => {
    const tabbed = inlineTokens(
      ['\tink-light: "#1C1A17"', '\tink-dark: "#F2EDE6"'],
      "\r\n",
    );
    expect(readColorTokens(tabbed).get("ink-dark")).toBe("#f2ede6");
  });

  it("fails an unindented token line by its own message", () => {
    const unindented = inlineTokens([
      ...validTokenLines,
      'ghost-light: "#123456"',
    ]);
    expect(() => readColorTokens(unindented)).toThrow(/malformed color token/);
  });

  it("fails a second colors block by its own message", () => {
    const secondBlock = [
      "---",
      "colors:",
      ...validTokenLines,
      "typography:",
      "  body:",
      "colors:",
      '  ghost-light: "#123456"',
      "---",
      "",
    ].join("\n");
    expect(() => readColorTokens(secondBlock)).toThrow(/exactly one colors/);
  });

  it("fails a progress fill near the accent by its own message", () => {
    const nearAccent = readColorTokens(
      inlineTokens([
        '  accent-light: "#9A4708"',
        '  accent-dark: "#E9A66B"',
        '  progress-fill-light: "#9A4709"',
        '  progress-fill-dark: "#E9A66B"',
      ]),
    );
    expect(() => requireProgressAccentContrast(nearAccent)).toThrow(
      /against accent/,
    );

    const candidateA = readColorTokens(
      inlineTokens([
        '  accent-light: "#9A4708"',
        '  accent-dark: "#E9A66B"',
        '  progress-fill-light: "#4A2C17"',
        '  progress-fill-dark: "#E0BE8F"',
      ]),
    );
    expect(() => requireProgressAccentContrast(candidateA)).not.toThrow();
  });

  it("fails a token with no contrast row by its own message", () => {
    const tokens = readColorTokens(
      inlineTokens([
        ...validTokenLines,
        '  ghost-light: "#123456"',
        '  ghost-dark: "#ABCDEF"',
      ]),
    );
    const pairs = readContrastPairs(
      [
        "### Contrast pairs",
        "",
        "| Pair | Foreground | Background | Minimum |",
        "| --- | --- | --- | --- |",
        "| ink on canvas | ink | canvas | 4.5 |",
        "",
        "## Typography",
      ].join("\n"),
    );
    expect(() => requireTokenContrastRows(tokens, pairs)).toThrow(
      /ghost has no contrast row/,
    );
  });
});
