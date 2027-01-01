// @ts-expect-error type error without @types/node package
import { readdirSync, readFileSync } from "node:fs";
// @ts-expect-error type error without @types/node package
import { dirname, join } from "node:path";
// @ts-expect-error type error without @types/node package
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

import designSource from "../DESIGN.md?raw";

function findCssFiles(dir: string): string[] {
  const results: string[] = [];
  for (const entry of readdirSync(dir, { withFileTypes: true }) as Array<{
    name: string;
    isDirectory: () => boolean;
  }>) {
    const full = join(dir, entry.name) as string;
    if (entry.isDirectory()) {
      results.push(...findCssFiles(full));
    } else if (entry.name.endsWith(".css")) {
      results.push(full);
    }
  }
  return results.sort();
}

const srcDir = join(dirname(fileURLToPath(import.meta.url)), "..", "src");
const cssFiles = findCssFiles(srcDir);
const combinedCss = cssFiles
  .map((file: string) => readFileSync(file, "utf8") as string)
  .join("\n");

type Theme = "light" | "dark";

interface ContrastPair {
  label: string;
  foreground: string;
  background: string;
  minimum: number;
}

const THEMES: Theme[] = ["light", "dark"];
const THEME_SUFFIX = /-(light|dark)$/;

function stripComments(css: string): string {
  return css.replace(/\/\*[\s\S]*?\*\//g, "");
}

function readFrontmatterColorTokens(source: string): Map<string, string> {
  const match = /^---\r?\n([\s\S]*?)\r?\n---\r?\n/.exec(source);
  if (match === null) {
    throw new Error("DESIGN.md has no YAML frontmatter.");
  }
  const lines = match[1].split(/\r?\n/);
  const start = lines.findIndex((line) => /^colors:\s*$/.test(line));
  if (start === -1) {
    throw new Error("DESIGN.md has no colors block.");
  }
  const tokens = new Map<string, string>();
  for (const line of lines.slice(start + 1)) {
    if (line.trim() === "") {
      continue;
    }
    if (/^[a-z0-9-]+:\s*$/.test(line)) {
      break;
    }
    const entry = /^[ \t]+([a-z0-9-]+):\s*"(#[0-9a-fA-F]{6})"\s*$/.exec(line);
    if (entry !== null) {
      tokens.set(entry[1], entry[2].toLowerCase());
    }
  }
  return tokens;
}

function readContrastPairs(source: string): ContrastPair[] {
  const lines = source.split(/\r?\n/);
  const start = lines.findIndex((line) => /^### Contrast pairs\s*$/.test(line));
  if (start === -1) {
    throw new Error("DESIGN.md has no '### Contrast pairs' table.");
  }
  const pairs: ContrastPair[] = [];
  let pipeLines = 0;
  for (const line of lines.slice(start + 1)) {
    if (line.startsWith("## ")) {
      break;
    }
    if (!line.includes("|")) {
      continue;
    }
    pipeLines++;
    if (pipeLines <= 2) {
      continue;
    }
    const cells = line.split("|").map((cell) => cell.trim());
    if (cells.length === 6) {
      pairs.push({
        label: cells[1],
        foreground: cells[2],
        background: cells[3],
        minimum: Number(cells[4]),
      });
    }
  }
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

function extractMatchingBlock(source: string, openBraceIndex: number): string {
  let depth = 0;
  for (let i = openBraceIndex; i < source.length; i++) {
    if (source[i] === "{") {
      depth++;
    } else if (source[i] === "}") {
      depth--;
      if (depth === 0) {
        return source.slice(openBraceIndex + 1, i);
      }
    }
  }
  throw new Error("Unclosed CSS block.");
}

function extractMediaBlocks(css: string, mediaPattern: RegExp): string[] {
  const blocks: string[] = [];
  const regex = new RegExp(mediaPattern.source, "gi");
  let match: RegExpExecArray | null;
  while ((match = regex.exec(css)) !== null) {
    const openBrace = css.indexOf("{", match.index + match[0].length - 1);
    if (openBrace !== -1) {
      blocks.push(extractMatchingBlock(css, openBrace));
    }
  }
  return blocks;
}

function removeMediaBlocks(css: string): string {
  let result = "";
  let index = 0;
  while (index < css.length) {
    const nextMedia = css.indexOf("@media", index);
    if (nextMedia === -1) {
      result += css.slice(index);
      break;
    }
    result += css.slice(index, nextMedia);
    const openBrace = css.indexOf("{", nextMedia);
    if (openBrace === -1) {
      break;
    }
    const body = extractMatchingBlock(css, openBrace);
    index = openBrace + body.length + 2;
  }
  return result;
}

function extractRootDeclarations(css: string): Map<string, string> {
  const map = new Map<string, string>();
  const regex = /:root\s*\{/g;
  let match: RegExpExecArray | null;
  while ((match = regex.exec(css)) !== null) {
    const openBrace = match.index + match[0].length - 1;
    const body = extractMatchingBlock(css, openBrace);
    for (const decl of body.split(";")) {
      const colon = decl.indexOf(":");
      if (colon === -1) {
        continue;
      }
      const prop = decl.slice(0, colon).trim();
      const value = decl.slice(colon + 1).trim();
      if (prop.startsWith("--")) {
        map.set(prop, value.toLowerCase());
      }
    }
  }
  return map;
}

function readStylesheetTokens(css: string): Record<Theme, Map<string, string>> {
  const cleaned = stripComments(css);
  const light = extractRootDeclarations(removeMediaBlocks(cleaned));
  const darkBlocks = extractMediaBlocks(
    cleaned,
    /@media\s*\(\s*prefers-color-scheme\s*:\s*dark\s*\)\s*\{/,
  );
  const dark = new Map<string, string>(light);
  for (const block of darkBlocks) {
    for (const [prop, value] of extractRootDeclarations(block)) {
      dark.set(prop, value);
    }
  }
  return { light, dark };
}

describe("stylesheet contract", () => {
  const cleaned = stripComments(combinedCss);
  const designTokens = readFrontmatterColorTokens(designSource);
  const contrastPairs = readContrastPairs(designSource);
  const tokenNames = [
    ...new Set([...designTokens.keys()].map((key) => key.replace(THEME_SUFFIX, ""))),
  ];

  it("loads at least one stylesheet from src/", () => {
    expect(cssFiles.length).toBeGreaterThan(0);
  });

  it("sets color-scheme: light dark on :root", () => {
    expect(cleaned).toMatch(/:root\s*\{[^}]*color-scheme\s*:\s*light\s+dark\s*;/);
  });

  it("has no outline: none or outline: 0 without a :focus-visible ring", () => {
    const hasOutlineReset = /outline\s*:\s*(none|0)\b/i.test(cleaned);
    const hasFocusVisible = /:focus-visible\s*\{[^}]*outline\s*:\s*2px\s+solid\s+var\(--color-focus\)/i.test(
      cleaned,
    );
    expect(hasOutlineReset, "stylesheet must not suppress outlines").toBe(false);
    expect(hasFocusVisible, "stylesheet must define a 2px :focus-visible ring").toBe(true);
    expect(cleaned).toMatch(
      /:focus-visible\s*\{[^}]*outline-offset\s*:\s*2px\s*;/i,
    );
  });

  it("defines a prefers-reduced-motion block that removes transforms", () => {
    const blocks = extractMediaBlocks(
      cleaned,
      /@media\s*\(\s*prefers-reduced-motion\s*:\s*reduce\s*\)\s*\{/,
    );
    expect(blocks.length).toBeGreaterThan(0);
    expect(blocks.join("\n")).toMatch(/transform\s*:\s*none/i);
  });

  it("removes starter stylesheet rules and bundled or remote fonts", () => {
    expect(cleaned).not.toMatch(/\.logo\.vite|\.logo\.tauri|#greet-input/);
    expect(cleaned).not.toMatch(/@font-face/i);
    expect(cleaned).not.toMatch(/url\s*\(/i);
    expect(cleaned).not.toMatch(/\bInter\b/);
    expect(cleaned).toMatch(/system-ui/);
    expect(cleaned).toMatch(/ui-monospace/);
  });

  it("defines every DESIGN.md color token in both light and dark themes", () => {
    const sheetTokens = readStylesheetTokens(combinedCss);
    for (const theme of THEMES) {
      for (const name of tokenNames) {
        const expected = designTokens.get(`${name}-${theme}`);
        const actual = sheetTokens[theme].get(`--color-${name}`);
        expect(
          actual,
          `--color-${name} in ${theme} theme should equal ${expected}`,
        ).toBe(expected);
      }
    }
  });

  it.each(THEMES)(
    "meets every DESIGN.md contrast pair computed from stylesheet tokens in %s theme",
    (theme) => {
      const sheetTokens = readStylesheetTokens(combinedCss);
      for (const pair of contrastPairs) {
        const fg = sheetTokens[theme].get(`--color-${pair.foreground}`);
        const bg = sheetTokens[theme].get(`--color-${pair.background}`);
        expect(fg, `missing --color-${pair.foreground} in ${theme}`).toMatch(
          /^#[0-9a-f]{6}$/,
        );
        expect(bg, `missing --color-${pair.background} in ${theme}`).toMatch(
          /^#[0-9a-f]{6}$/,
        );
        const ratio = contrast(fg!, bg!);
        expect(
          ratio,
          `${pair.label} (${theme}): ${fg} on ${bg} = ${ratio.toFixed(2)}:1 < ${pair.minimum}:1`,
        ).toBeGreaterThanOrEqual(pair.minimum);
      }
    },
  );

  it("keeps progress-fill distinct from accent in both themes", () => {
    const sheetTokens = readStylesheetTokens(combinedCss);
    for (const theme of THEMES) {
      const progress = sheetTokens[theme].get("--color-progress-fill");
      const accent = sheetTokens[theme].get("--color-accent");
      expect(progress).toBeDefined();
      expect(accent).toBeDefined();
      expect(progress).not.toBe(accent);
    }
  });

  it("pins the frame to the window height so only main scrolls", () => {
    expect(cleaned).toMatch(/\.app-frame\s*\{[^}]*\bheight\s*:\s*100%\s*;/);
    expect(cleaned).not.toMatch(/\.app-frame\s*\{[^}]*\bmin-height\s*:\s*100%\s*;/);
    expect(cleaned).toMatch(/\.app-main\s*\{[^}]*overflow-y\s*:\s*auto\s*;/);
    expect(cleaned).toMatch(/\.app-main\s*\{[^}]*scroll-padding\s*:/);
  });

  it("keeps square corners on rail items so the active marker stays straight", () => {
    expect(cleaned).not.toMatch(/\.rail-item\s*\{[^}]*border-radius\s*:\s*var\(--radius-/);
    expect(cleaned).toMatch(/\.rail-item\s*\{[^}]*border\s*:\s*0\s*;/);
    expect(cleaned).toMatch(/\.rail-item-active::before\s*\{[^}]*width\s*:\s*2px\s*;/);
  });

  it("hides the browser search cancel control on every search field", () => {
    expect(cleaned).toMatch(
      /input\[type="search"\]::-webkit-search-cancel-button\s*\{[^}]*display\s*:\s*none\s*;/,
    );
  });

  it("reflows the rail into one row below 640 px effective width", () => {
    const blocks = extractMediaBlocks(
      cleaned,
      /@media\s*\(\s*max-width\s*:\s*639px\s*\)\s*\{/,
    );
    expect(blocks.length).toBeGreaterThan(0);
    const body = blocks.join("\n");
    expect(body).toMatch(/\.rail-list\s*\{[^}]*flex-direction\s*:\s*row\s*;/);
    expect(body).toMatch(/\.rail-brand\s*\{[^}]*padding\s*:\s*var\(--space-2xs\)\s+0\s*;/);
  });

  it("gives every control a 44 px hit area", () => {
    expect(cleaned).toMatch(/\.btn::after\s*\{[^}]*top\s*:\s*-6px\s*;/);
    expect(cleaned).toMatch(/\.segmented-option::after\s*\{[^}]*top\s*:\s*-6px\s*;/);
    expect(cleaned).toMatch(/\.field-input,\s*\.field-select\s*\{[^}]*min-height\s*:\s*var\(--hit-min\)\s*;/);
    expect(cleaned).toMatch(/\.switch-input::after\s*\{[^}]*top\s*:\s*-12px\s*;/);
    expect(cleaned).toMatch(/\.disclosure-summary\s*\{[^}]*min-height\s*:\s*var\(--hit-min\)\s*;/);
  });

  it("keeps Restore header and rows on one shared column grid at desktop and narrow widths", () => {
    const normalize = (value: string) => value.replace(/\s+/g, " ").trim();
    const headerMatch = /\.restore-grid-header\s*\{[^}]*grid-template-columns\s*:\s*([^;]+);/.exec(
      cleaned,
    );
    const rowMatch = /\.restore-row\s*\{[^}]*grid-template-columns\s*:\s*([^;]+);/.exec(
      cleaned,
    );
    expect(headerMatch).not.toBeNull();
    expect(rowMatch).not.toBeNull();
    expect(normalize(headerMatch![1])).toBe(normalize(rowMatch![1]));

    const narrowBlocks = extractMediaBlocks(
      cleaned,
      /@media\s*\(\s*max-width\s*:\s*960px\s*\)\s*\{/,
    );
    expect(narrowBlocks.length).toBeGreaterThan(0);
    const narrowBody = narrowBlocks.join("\n");
    expect(narrowBody).toMatch(
      /\.restore-grid-header\s*,\s*\.restore-row\s*\{[^}]*grid-template-columns\s*:\s*[^;]+;/,
    );
  });

  it("uses an inner focus ring on Restore rows so all four edges stay visible", () => {
    expect(cleaned).toMatch(
      /\.restore-row:focus-visible\s*\{[^}]*outline\s*:\s*2px\s+solid\s+var\(--color-focus\)\s*;[^}]*outline-offset\s*:\s*-2px\s*;/i,
    );
  });

  it("caps stacked Restore alerts in one scrollable container", () => {
    const restoreCss = stripComments(
      readFileSync(join(srcDir, "screens", "RestoreScreen.css"), "utf8") as string,
    );
    expect(restoreCss).toMatch(/\.restore-alerts\s*\{[^}]*flex\s*:\s*0\s+0\s+auto\s*;/);
    expect(restoreCss).toMatch(/\.restore-alerts\s*\{[^}]*max-height\s*:\s*180px\s*;/);
    expect(restoreCss).toMatch(/\.restore-alerts\s*\{[^}]*overflow-y\s*:\s*auto\s*;/);
  });

  it("gives error banners equal top and bottom padding so action buttons clear the border and hit area", () => {
    expect(cleaned).toMatch(
      /\.error-banner\s*\{[^}]*padding\s*:\s*var\(--space-sm\)\s+var\(--space-md\)\s*;/,
    );
  });

  it("uses one flex-filled scroll area in Queue with a three-row list minimum", () => {
    const queueCss = stripComments(
      readFileSync(join(srcDir, "screens", "QueueScreen.css"), "utf8") as string,
    );
    expect(queueCss).not.toMatch(/\.queue-list-viewport\s*\{[^}]*max-height\s*:\s*calc\(\s*100vh/i);
    expect(queueCss).toMatch(/\.app-main:has\(\.queue-screen\)\s*\{[^}]*display\s*:\s*flex\s*;/);
    expect(queueCss).toMatch(/\.work-area:has\(\.queue-screen\)\s*\{[^}]*min-height\s*:\s*0\s*;/);
    expect(queueCss).toMatch(/\.queue-screen\s*\{[^}]*min-height\s*:\s*0\s*;/);
    expect(queueCss).toMatch(/\.queue-list-viewport\s*\{[^}]*flex\s*:\s*0\s+1\s+auto\s*;/);
    expect(queueCss).toMatch(/\.queue-list-viewport\s*\{[^}]*min-height\s*:\s*156px\s*;/);
    expect(queueCss).toMatch(
      /\.queue-list-viewport\[data-few-rows="1"\]\s*\{[^}]*min-height\s*:\s*52px\s*;/,
    );
    expect(queueCss).toMatch(
      /\.queue-list-viewport\[data-few-rows="2"\]\s*\{[^}]*min-height\s*:\s*104px\s*;/,
    );
  });

  it("keeps the Settings Save folder button on one line and able to fit its label", () => {
    const settingsCss = stripComments(
      readFileSync(join(srcDir, "screens", "SettingsScreen.css"), "utf8") as string,
    );
    const rule = /\.setting-folder-save\s*\{([^}]*)\}/.exec(settingsCss);
    expect(rule).not.toBeNull();
    const body = rule![1];
    expect(body).toMatch(/flex\s*:\s*0\s+0\s+auto\s*;/);
    expect(body).toMatch(/min-width\s*:\s*93px\s*;/);
    expect(body).toMatch(/white-space\s*:\s*nowrap\s*;/);
    expect(body).not.toMatch(/(?<!-)width\s*:\s*93px\s*;/);
  });
});
