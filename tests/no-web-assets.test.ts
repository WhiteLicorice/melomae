// @ts-expect-error type error without @types/node package
import { existsSync, readdirSync, readFileSync } from "node:fs";
// @ts-expect-error type error without @types/node package
import { dirname, join, resolve } from "node:path";
// @ts-expect-error type error without @types/node package
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const SOURCE_DIRS = ["src", "src-tauri", "crates"];
const BUILD_CONFIG_FILES = [
  "package.json",
  "pnpm-workspace.yaml",
  "vite.config.ts",
  "vitest.config.ts",
  "tsconfig.json",
  "tsconfig.node.json",
  "eslint.config.js",
  "Cargo.toml",
  "deny.toml",
  "pytest.ini",
  "src-tauri/Cargo.toml",
  "src-tauri/build.rs",
  "src-tauri/tauri.conf.json",
  "src-tauri/tauri.e2e.conf.json",
  "src-tauri/tauri.linux.conf.json",
  "src-tauri/tauri.windows.conf.json",
];
const SKIP_DIRS = new Set(["target", "node_modules", ".git", "gen"]);
const WEB_PATH = /(?:^|[^A-Za-z0-9_.-])(?:\.\.?[\\/]+)?web[\\/]/i;
const QUOTED_WEB = /(["'`])(?:\.\.?[\\/]+)?web\1/i;

function collectFiles(dir: string): string[] {
  if (!existsSync(dir)) {
    return [];
  }
  const files: string[] = [];
  for (const entry of readdirSync(dir, { withFileTypes: true }) as Array<{
    name: string;
    isDirectory: () => boolean;
  }>) {
    const full = join(dir, entry.name) as string;
    if (entry.isDirectory()) {
      if (!SKIP_DIRS.has(entry.name)) {
        files.push(...collectFiles(full));
      }
    } else {
      files.push(full);
    }
  }
  return files;
}

function findWebReferences(files: string[]): string[] {
  const hits: string[] = [];
  for (const file of files) {
    const source = readFileSync(file, "utf8") as string;
    const lines = source.split(/\r?\n/);
    lines.forEach((line, index) => {
      if (WEB_PATH.test(line) || QUOTED_WEB.test(line)) {
        hits.push(`${file.slice(root.length + 1)}:${index + 1}: ${line.trim()}`);
      }
    });
  }
  return hits;
}

const scannedFiles = [
  ...SOURCE_DIRS.flatMap((dir) => collectFiles(join(root, dir))),
  ...BUILD_CONFIG_FILES.map((file) => join(root, file)).filter((file) =>
    existsSync(file),
  ),
];

describe("the app does not read the web folder", () => {
  it("scans source folders and build configuration for web paths", () => {
    expect(scannedFiles.length).toBeGreaterThan(0);
  });

  it("finds no reference to a path in web/ in src, src-tauri, crates, or build configuration", () => {
    expect(findWebReferences(scannedFiles)).toEqual([]);
  });
});
