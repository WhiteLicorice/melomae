// Startup failure box proof. Runs the built E2E app against a damaged
// database and against a file in place of the data folder. It checks the
// dialog title and text, captures a screenshot, closes the box with its
// button, checks exit code 1, checks no app process stays, and checks the
// protected file bytes did not change.

import { spawn, spawnSync } from "node:child_process";
import {
  existsSync,
  mkdirSync,
  readFileSync,
  rmSync,
  unlinkSync,
  writeFileSync,
} from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { assertE2eBinary } from "./preflight.mjs";

const __dirname = dirname(fileURLToPath(import.meta.url));
const repoRoot = resolve(__dirname, "..", "..");
const APP_BINARY = process.env.E2E_APP_BINARY
  ? resolve(process.env.E2E_APP_BINARY)
  : join(
      repoRoot,
      "target-e2e",
      "debug",
      process.platform === "win32" ? "melomae.exe" : "melomae",
    );
const DATA_DIR = join(dirname(APP_BINARY), "e2e-data");
const DB_PATH = join(DATA_DIR, "melomae.db");
const SHOT_DIR = process.env.E2E_SHOT_DIR
  ? resolve(process.env.E2E_SHOT_DIR)
  : join(repoRoot, "test-results", "e2e", "startup");
const REPORT_FILE = join(SHOT_DIR, "startup-measurements.json");
const WINDOWS_SCRIPT = join(__dirname, "startup-windows.ps1");
const LINUX_ATSPI = join(__dirname, "startup-linux-atspi.py");
const LINUX_PYTHON = "/usr/bin/python3";
const TIMEOUT_MS = 30000;
const TITLE = "Melomae";

const sleep = (ms) => new Promise((resolvePromise) => setTimeout(resolvePromise, ms));

function runCommand(command, args, options = {}) {
  return spawnSync(command, args, {
    encoding: "utf8",
    windowsHide: true,
    ...options,
  });
}

function parseLastJson(stdout) {
  const lines = String(stdout ?? "")
    .trim()
    .split(/\r?\n/)
    .filter((line) => line.trim().length > 0);
  if (lines.length === 0) return null;
  try {
    return JSON.parse(lines[lines.length - 1]);
  } catch {
    return null;
  }
}

function killTree(child) {
  if (!child || child.exitCode !== null || child.pid === undefined) return;
  if (process.platform === "win32") {
    runCommand("taskkill", ["/PID", String(child.pid), "/T", "/F"], {
      stdio: "ignore",
    });
  } else {
    try {
      process.kill(child.pid, "SIGKILL");
    } catch {}
  }
}

function startApp() {
  const child = spawn(APP_BINARY, [], {
    cwd: dirname(APP_BINARY),
    stdio: ["ignore", "pipe", "pipe"],
    windowsHide: true,
  });
  let stdout = "";
  let stderr = "";
  child.stdout.on("data", (chunk) => {
    stdout += chunk.toString();
  });
  child.stderr.on("data", (chunk) => {
    stderr += chunk.toString();
  });
  const exit = new Promise((resolvePromise) => {
    child.on("exit", (code, signal) => resolvePromise({ code, signal }));
    child.on("error", (error) => resolvePromise({ code: null, signal: null, error }));
  });
  return { child, exit, getStdout: () => stdout, getStderr: () => stderr };
}

function waitExit(processInfo, timeoutMs) {
  return Promise.race([
    processInfo.exit,
    sleep(timeoutMs).then(() => null),
  ]);
}

function appPids() {
  if (process.platform === "win32") {
    const powershell = join(
      process.env.SystemRoot ?? "C:\\Windows",
      "System32",
      "WindowsPowerShell",
      "v1.0",
      "powershell.exe",
    );
    const run = runCommand(
      powershell,
      [
        "-NoProfile",
        "-Command",
        "Get-Process -Name melomae -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Id",
      ],
      { timeout: 15000 },
    );
    return String(run.stdout ?? "")
      .split(/\r?\n/)
      .map((line) => line.trim())
      .filter((line) => /^[0-9]+$/.test(line));
  }
  const run = runCommand("pgrep", ["-x", "melomae"], { timeout: 15000 });
  if (run.status !== 0) return [];
  return String(run.stdout ?? "")
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => /^[0-9]+$/.test(line));
}

async function waitNoAppProcess(timeoutMs) {
  const deadline = Date.now() + timeoutMs;
  let remaining = appPids();
  while (remaining.length > 0 && Date.now() < deadline) {
    await sleep(200);
    remaining = appPids();
  }
  return remaining;
}

async function waitLinuxWindow(processInfo, timeoutMs) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (processInfo.child.exitCode !== null) {
      throw new Error("app exited before the dialog window appeared");
    }
    const run = runCommand(
      "xdotool",
      ["search", "--onlyvisible", "--name", "^Melomae$"],
      { timeout: 5000 },
    );
    if (run.status === 0) {
      const ids = String(run.stdout ?? "")
        .trim()
        .split(/\s+/)
        .filter(Boolean);
      let smallest = null;
      for (const id of ids) {
        const geometry = runCommand("xdotool", ["getwindowgeometry", "--shell", id], {
          timeout: 5000,
        });
        if (geometry.status !== 0) continue;
        const values = {};
        for (const line of String(geometry.stdout ?? "").split(/\r?\n/)) {
          const match = /^([A-Z]+)=(-?[0-9]+)$/.exec(line.trim());
          if (match) values[match[1]] = Number(match[2]);
        }
        const area = (values.WIDTH ?? 0) * (values.HEIGHT ?? 0);
        if (area > 0 && (smallest === null || area < smallest.area)) {
          smallest = { id, area };
        }
      }
      if (smallest) return smallest.id;
    }
    await sleep(200);
  }
  throw new Error("dialog window did not appear within timeout");
}

function runLinuxAtspi(command, pid, timeoutSeconds, button) {
  const args = [LINUX_ATSPI, command, "--pid", String(pid), "--timeout", String(timeoutSeconds)];
  if (button) args.push("--button", button);
  const run = runCommand(LINUX_PYTHON, args, { timeout: (timeoutSeconds + 10) * 1000 });
  const parsed = parseLastJson(run.stdout);
  if (!parsed) {
    throw new Error(
      `AT-SPI ${command} failed: status=${run.status} stdout=${run.stdout} stderr=${run.stderr}`,
    );
  }
  return parsed;
}

function captureLinuxWindow(windowId, file) {
  const geometry = runCommand("xdotool", ["getwindowgeometry", "--shell", windowId], {
    timeout: 5000,
  });
  if (geometry.status !== 0) {
    throw new Error(`xdotool geometry failed: ${geometry.stderr}`);
  }
  const values = {};
  for (const line of String(geometry.stdout ?? "").split(/\r?\n/)) {
    const match = /^([A-Z]+)=(-?[0-9]+)$/.exec(line.trim());
    if (match) values[match[1]] = Number(match[2]);
  }
  const fullPath = file.replace(/\.png$/, "-full.png");
  const capture = runCommand("import", ["-window", "root", fullPath], { timeout: 15000 });
  if (capture.status !== 0) {
    throw new Error(`screenshot capture failed: ${capture.stderr}`);
  }
  const crop = runCommand(
    "convert",
    [
      fullPath,
      "-crop",
      `${values.WIDTH}x${values.HEIGHT}+${values.X}+${values.Y}`,
      "+repage",
      file,
    ],
    { timeout: 15000 },
  );
  if (crop.status !== 0) {
    throw new Error(`screenshot crop failed: ${crop.stderr}`);
  }
  if (existsSync(fullPath)) unlinkSync(fullPath);
}

async function runCase(testCase) {
  rmSync(DATA_DIR, { recursive: true, force: true });
  testCase.setup();
  const before = readFileSync(testCase.protectedPath);
  const screenshotPath = join(SHOT_DIR, `${testCase.name}.png`);
  if (existsSync(screenshotPath)) unlinkSync(screenshotPath);

  const started = Date.now();
  const processInfo = startApp();
  const result = {
    name: testCase.name,
    expectedPath: testCase.expectedPath,
    expectedFragment: testCase.expectedFragment,
    screenshot: screenshotPath,
    title: null,
    text: null,
    buttons: [],
    clicked: false,
    exitCode: null,
    signal: null,
    processLeft: [],
    bytesUnchanged: false,
    stderr: "",
    stdout: "",
    durationMs: null,
    passed: false,
  };

  try {
    let dialog;
    if (process.platform === "win32") {
      const powershell = join(
        process.env.SystemRoot ?? "C:\\Windows",
        "System32",
        "WindowsPowerShell",
        "v1.0",
        "powershell.exe",
      );
      const run = runCommand(
        powershell,
        [
          "-NoProfile",
          "-ExecutionPolicy",
          "Bypass",
          "-File",
          WINDOWS_SCRIPT,
          "-ProcessId",
          String(processInfo.child.pid),
          "-ScreenshotPath",
          screenshotPath,
          "-TimeoutSeconds",
          String(Math.ceil(TIMEOUT_MS / 1000)),
        ],
        { timeout: TIMEOUT_MS + 20000 },
      );
      const parsed = parseLastJson(run.stdout);
      if (!parsed) {
        throw new Error(
          `Windows dialog check failed: status=${run.status} stdout=${run.stdout} stderr=${run.stderr}`,
        );
      }
      if (!parsed.found || parsed.error) {
        throw new Error(`Windows dialog check failed: ${JSON.stringify(parsed)}`);
      }
      dialog = {
        title: parsed.title,
        text: (parsed.texts ?? []).join("\n"),
        buttons: parsed.buttons ?? [],
        clicked: parsed.clicked === true,
      };
    } else {
      const windowId = await waitLinuxWindow(processInfo, TIMEOUT_MS);
      const titleRun = runCommand("xdotool", ["getwindowname", windowId], { timeout: 5000 });
      const xdotoolTitle = String(titleRun.stdout ?? "").trim();
      captureLinuxWindow(windowId, screenshotPath);
      const read = runLinuxAtspi("read", processInfo.child.pid, 15);
      if (!read.found) {
        const dump = runLinuxAtspi("dump", processInfo.child.pid, 2);
        throw new Error(
          `Linux dialog read failed: ${JSON.stringify(read)} window=${windowId} title=${JSON.stringify(xdotoolTitle)} dump=${JSON.stringify(dump)}`,
        );
      }
      const labels = Array.isArray(read.labels) ? read.labels : [];
      dialog = {
        title: xdotoolTitle || read.title,
        text: labels.join("\n"),
        buttons: Array.isArray(read.buttons) ? read.buttons : [],
      };
      const click = runLinuxAtspi("click", processInfo.child.pid, 10, "OK");
      if (!click.clicked) {
        throw new Error(`Linux dialog button click failed: ${JSON.stringify(click)}`);
      }
      dialog.clicked = true;
    }

    result.title = dialog.title;
    result.text = dialog.text;
    result.buttons = dialog.buttons;
    result.clicked = dialog.clicked;

    const exited = await waitExit(processInfo, 15000);
    if (exited === null) {
      throw new Error("app did not exit after the dialog closed");
    }
    result.exitCode = exited.code;
    result.signal = exited.signal;
    result.stderr = processInfo.getStderr().slice(0, 4000);
    result.stdout = processInfo.getStdout().slice(0, 4000);
    result.processLeft = await waitNoAppProcess(5000);
    const after = readFileSync(testCase.protectedPath);
    result.bytesUnchanged = after.equals(before);
    result.durationMs = Date.now() - started;

    if (result.title !== TITLE) {
      throw new Error(`dialog title expected ${TITLE}, got ${JSON.stringify(result.title)}`);
    }
    if (!result.text.includes(testCase.expectedPath)) {
      throw new Error(
        `dialog text must contain the full path ${testCase.expectedPath}: ${JSON.stringify(result.text)}`,
      );
    }
    if (!result.text.includes(testCase.expectedFragment)) {
      throw new Error(
        `dialog text must name ${testCase.expectedFragment}: ${JSON.stringify(result.text)}`,
      );
    }
    if (result.buttons.length !== 1 || result.buttons[0] !== "OK") {
      throw new Error(`dialog must have one OK button, got ${JSON.stringify(result.buttons)}`);
    }
    if (result.exitCode !== 1) {
      throw new Error(`app exit code expected 1, got ${result.exitCode}`);
    }
    if (result.processLeft.length > 0) {
      throw new Error(`app process left after exit: ${result.processLeft.join(",")}`);
    }
    if (!result.bytesUnchanged) {
      throw new Error(`protected file changed: ${testCase.protectedPath}`);
    }
    if (!existsSync(screenshotPath)) {
      throw new Error(`screenshot missing: ${screenshotPath}`);
    }
    result.passed = true;
    return result;
  } catch (error) {
    result.stderr = processInfo.getStderr().slice(0, 4000);
    result.stdout = processInfo.getStdout().slice(0, 4000);
    killTree(processInfo.child);
    throw Object.assign(error, { caseResult: result });
  }
}

async function main() {
  assertE2eBinary(APP_BINARY);
  mkdirSync(SHOT_DIR, { recursive: true });
  const measurements = {
    appBinary: APP_BINARY,
    platform: process.platform,
    e2eDataDir: DATA_DIR,
    cases: [],
  };
  const cases = [
    {
      name: "damaged-database",
      expectedPath: DB_PATH,
      expectedFragment: "damaged",
      protectedPath: DB_PATH,
      setup: () => {
        mkdirSync(DATA_DIR, { recursive: true });
        writeFileSync(DB_PATH, "this is not a SQLite database.\n", "utf8");
      },
    },
    {
      name: "data-folder-is-file",
      expectedPath: DATA_DIR,
      expectedFragment: "data folder",
      protectedPath: DATA_DIR,
      setup: () => {
        writeFileSync(DATA_DIR, "not a folder\n", "utf8");
      },
    },
  ];
  let failed = false;
  for (const testCase of cases) {
    try {
      const result = await runCase(testCase);
      measurements.cases.push(result);
      console.log(`startup case ${testCase.name}: passed`);
    } catch (error) {
      failed = true;
      if (error.caseResult) measurements.cases.push(error.caseResult);
      console.error(`startup case ${testCase.name}: ${error.message}`);
      if (error.caseResult) {
        console.error(`case state: ${JSON.stringify(error.caseResult, null, 2)}`);
      }
    }
  }
  writeFileSync(REPORT_FILE, `${JSON.stringify(measurements, null, 2)}\n`, "utf8");
  if (failed) {
    process.exitCode = 1;
  } else {
    console.log(`Startup check passed. Measurements written to ${REPORT_FILE}`);
  }
}

main().catch((error) => {
  console.error(error);
  process.exit(1);
});
