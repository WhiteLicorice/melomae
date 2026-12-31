import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const root = resolve(import.meta.dirname, "..");
const committedPath = join(root, "src", "bindings.ts");
const scratch = mkdtempSync(join(tmpdir(), "melomae-bindings-"));
const generatedPath = join(scratch, "bindings.ts");

function normalized(path) {
  return readFileSync(path, "utf8")
    .replace(/\r\n/g, "\n")
    .replace(/[ \t]+$/gm, "")
    .replace(/\n+$/, "\n");
}

try {
  const run = spawnSync(
    "cargo",
    [
      "run",
      "--quiet",
      "-p",
      "melomae",
      "--example",
      "export-bindings",
      "--",
      generatedPath,
    ],
    { cwd: root, stdio: "inherit" },
  );
  if (run.status !== 0) {
    process.exit(run.status ?? 1);
  }
  if (normalized(committedPath) !== normalized(generatedPath)) {
    console.error(
      "src/bindings.ts does not match the Rust types. Run pnpm bindings:generate and commit the result.",
    );
    process.exit(1);
  }
  console.log("bindings ok");
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
