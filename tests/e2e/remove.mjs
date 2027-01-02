import { spawn, spawnSync } from "node:child_process";
import {
  existsSync,
  mkdirSync,
  readFileSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { remote } from "webdriverio";

import { assertE2eBinary, assertWebView2MatchesDriver } from "./preflight.mjs";

const __dirname = dirname(fileURLToPath(import.meta.url));
const repoRoot = resolve(__dirname, "..", "..");

const HOST = "127.0.0.1";
const BASE_DRIVER_PORT = Number(process.env.E2E_DRIVER_PORT ?? "4580");
const BASE_NATIVE_PORT = Number(process.env.E2E_NATIVE_PORT ?? "4581");
const PINNED_EDGE_DRIVER_VERSION = "159.0.4402.78";

const APP_BINARY = process.env.E2E_APP_BINARY
  ? resolve(process.env.E2E_APP_BINARY)
  : join(
      process.env.E2E_TARGET_DIR
        ? resolve(process.env.E2E_TARGET_DIR)
        : join(repoRoot, "target-e2e"),
      "debug",
      process.platform === "win32" ? "melomae.exe" : "melomae",
    );

const TAURI_DRIVER =
  process.env.E2E_TAURI_DRIVER ??
  join(
    repoRoot,
    ".cache",
    "tauri-driver",
    "2.2.0",
    "bin",
    process.platform === "win32" ? "tauri-driver.exe" : "tauri-driver",
  );
const NATIVE_DRIVER =
  process.env.E2E_NATIVE_DRIVER ??
  (process.platform === "win32"
    ? join(
        repoRoot,
        ".cache",
        "msedgedriver",
        PINNED_EDGE_DRIVER_VERSION,
        "msedgedriver.exe",
      )
    : "WebKitWebDriver");

const E2E_DATA_DIR = join(dirname(APP_BINARY), "e2e-data");
const WORK_DIR = join(E2E_DATA_DIR, "remove-work");
const INPUT_DIR = join(WORK_DIR, "input");
const SHOT_DIR = process.env.E2E_SHOT_DIR
  ? resolve(process.env.E2E_SHOT_DIR)
  : join(repoRoot, "test-results", "e2e");
const REPORT_FILE = join(SHOT_DIR, "remove-measurements.json");

function sleep(ms) {
  return new Promise((resolvePromise) => setTimeout(resolvePromise, ms));
}

function writeSineWav(filePath, seconds, sampleRate = 44100, channels = 2) {
  const numFrames = Math.floor(seconds * sampleRate);
  const bytesPerSample = 2;
  const dataSize = numFrames * channels * bytesPerSample;
  const buf = Buffer.alloc(44 + dataSize);
  buf.write("RIFF", 0);
  buf.writeUInt32LE(36 + dataSize, 4);
  buf.write("WAVE", 8);
  buf.write("fmt ", 12);
  buf.writeUInt32LE(16, 16);
  buf.writeUInt16LE(1, 20);
  buf.writeUInt16LE(channels, 22);
  buf.writeUInt32LE(sampleRate, 24);
  buf.writeUInt32LE(sampleRate * channels * bytesPerSample, 28);
  buf.writeUInt16LE(channels * bytesPerSample, 32);
  buf.writeUInt16LE(16, 34);
  buf.write("data", 36);
  buf.writeUInt32LE(dataSize, 40);
  for (let i = 0; i < numFrames; i++) {
    const sample = Math.round(
      Math.sin((2 * Math.PI * 440 * i) / sampleRate) * 12000,
    );
    for (let c = 0; c < channels; c++) {
      buf.writeInt16LE(sample, 44 + (i * channels + c) * 2);
    }
  }
  writeFileSync(filePath, buf);
}

function readInstalledWebView2Version() {
  if (process.platform !== "win32") return null;
  const result = spawnSync(
    "pwsh",
    [
      "-NoProfile",
      "-Command",
      "Get-ItemProperty -Path 'HKLM:\\SOFTWARE\\WOW6432Node\\Microsoft\\EdgeUpdate\\Clients\\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}' -Name pv -ErrorAction SilentlyContinue | Select-Object -ExpandProperty pv",
    ],
    { encoding: "utf8", windowsHide: true },
  );
  return result.status === 0 ? result.stdout.trim() || null : null;
}

async function waitForDriver(url, timeoutMs = 15000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      const response = await fetch(`${url}/status`);
      if (response.ok) return;
    } catch {
      // Wait for tauri-driver.
    }
    await sleep(150);
  }
  throw new Error(`tauri-driver did not answer at ${url}/status`);
}

function stopProcessTree(child) {
  return new Promise((resolvePromise) => {
    if (!child || child.exitCode !== null) {
      resolvePromise();
      return;
    }
    if (process.platform === "win32") {
      const killer = spawn("taskkill", ["/PID", String(child.pid), "/T", "/F"], {
        stdio: "ignore",
        windowsHide: true,
      });
      killer.on("close", () => resolvePromise());
      killer.on("error", () => resolvePromise());
    } else {
      child.kill("SIGTERM");
      resolvePromise();
    }
  });
}

let driverLaunchCount = 0;

function spawnDriver() {
  const driverPort = BASE_DRIVER_PORT + driverLaunchCount * 2;
  const nativePort = BASE_NATIVE_PORT + driverLaunchCount * 2;
  driverLaunchCount += 1;
  const child = spawn(
    TAURI_DRIVER,
    [
      "--port",
      String(driverPort),
      "--native-port",
      String(nativePort),
      "--native-driver",
      NATIVE_DRIVER,
    ],
    { stdio: ["ignore", "pipe", "pipe"], windowsHide: true },
  );
  return { child, driverPort };
}

async function startSession(driverPort) {
  return remote({
    hostname: HOST,
    port: driverPort,
    path: "/",
    logLevel: "error",
    capabilities: { "tauri:options": { application: APP_BINARY } },
  });
}

async function markSetupComplete(browser) {
  await browser.waitUntil(
    async () =>
      await browser.execute(() => Boolean(window.__TAURI_INTERNALS__?.invoke)),
    { timeout: 15000, timeoutMsg: "window.__TAURI_INTERNALS__.invoke did not initialize" },
  );
  await browser.execute(async () => {
    const invoke = window.__TAURI_INTERNALS__.invoke;
    for (const step of ["caveat", "outputFolder", "benchmark"]) {
      await invoke("complete_setup_step", { step });
    }
  });
  await browser.refresh();
  await browser.waitUntil(
    async () => (await browser.$("#heading-restore")).isExisting(),
    { timeout: 15000, timeoutMsg: "Restore heading did not render" },
  );
}

async function listTriage(browser) {
  return browser.execute(() => window.__TAURI_INTERNALS__.invoke("list_triage_items"));
}

async function scan(browser, roots) {
  return browser.execute(async (scanRoots) => {
    const invoke = window.__TAURI_INTERNALS__.invoke;
    const transformCb = window.__TAURI_INTERNALS__.transformCallback;
    return await new Promise((resolveDone) => {
      const onEvent = transformCb((raw) => {
        const event =
          raw && typeof raw === "object" && "message" in raw ? raw.message : raw;
        if (!event || typeof event !== "object") return;
        if (
          event?.payload?.kind === "scanFinished" ||
          event?.payload?.kind === "failed"
        ) {
          resolveDone({ ok: event.payload.kind === "scanFinished", event });
        }
      });
      invoke("start_scan", {
        roots: scanRoots,
        onEvent: `__CHANNEL__:${onEvent}`,
      }).catch((err) => resolveDone({ ok: false, error: String(err) }));
    });
  }, roots);
}

function fileSnapshot(paths) {
  const out = new Map();
  for (const path of paths) {
    const info = statSync(path);
    out.set(path, {
      bytes: readFileSync(path).toString("base64"),
      size: info.size,
      mtimeMs: info.mtimeMs,
    });
  }
  return out;
}

function assertFilesUnchanged(before, label) {
  for (const [path, expected] of before) {
    if (!existsSync(path)) {
      throw new Error(`${label}: file is gone: ${path}`);
    }
    const info = statSync(path);
    const bytes = readFileSync(path).toString("base64");
    if (
      bytes !== expected.bytes ||
      info.size !== expected.size ||
      info.mtimeMs !== expected.mtimeMs
    ) {
      throw new Error(`${label}: file changed: ${path}`);
    }
  }
}

async function rowCount(browser) {
  return browser.$$(".restore-row").then((rows) => rows.length);
}

async function waitRows(browser, expected, timeout = 15000) {
  await browser.waitUntil(async () => (await rowCount(browser)) === expected, {
    timeout,
    timeoutMsg: `Expected ${expected} restore rows`,
  });
}

async function run() {
  assertE2eBinary(APP_BINARY);
  if (process.platform === "win32") {
    assertWebView2MatchesDriver(
      readInstalledWebView2Version(),
      PINNED_EDGE_DRIVER_VERSION,
    );
  }
  if (!existsSync(TAURI_DRIVER)) {
    throw new Error(`tauri-driver not found: ${TAURI_DRIVER}`);
  }

  mkdirSync(SHOT_DIR, { recursive: true });
  if (existsSync(E2E_DATA_DIR)) {
    rmSync(E2E_DATA_DIR, { recursive: true, force: true });
  }
  mkdirSync(INPUT_DIR, { recursive: true });

  const files = [
    join(INPUT_DIR, "Your Bed.wav"),
    join(INPUT_DIR, "Second Song.wav"),
    join(INPUT_DIR, "Third Song.wav"),
  ];
  for (const file of files) {
    writeSineWav(file, 0.3);
  }
  const before = fileSnapshot(files);
  const measurements = {
    appBinary: APP_BINARY,
    filesUnchanged: false,
    rowsAfterScan: 0,
    rowsAfterRemoveOne: 0,
    dialogTitle: null,
    dialogText: null,
    rowsAfterCancel: 0,
    rowsAfterRemoveAll: 0,
    rowsAfterRestart: 0,
    contextMenuBlockedOnRow: null,
    contextMenuAllowedInTextField: null,
    browserKeyBlocked: null,
    copyKeyAllowed: null,
  };

  let driver = spawnDriver();
  let browser = null;
  try {
    await waitForDriver(`http://${HOST}:${driver.driverPort}`);
    browser = await startSession(driver.driverPort);
    await markSetupComplete(browser);

    const scanResult = await scan(browser, [INPUT_DIR]);
    if (!scanResult.ok) {
      throw new Error(`Scan failed: ${JSON.stringify(scanResult)}`);
    }
    await browser.refresh();
    await browser.waitUntil(
      async () => (await browser.$("#heading-restore")).isExisting(),
      { timeout: 15000, timeoutMsg: "Restore heading did not render after scan" },
    );
    await waitRows(browser, 3);
    measurements.rowsAfterScan = await rowCount(browser);
    const initialRows = await listTriage(browser);
    if (initialRows.length !== 3) {
      throw new Error(`Expected 3 triage rows, got ${initialRows.length}`);
    }

    // Browser menu guard: row right-click and browser keys are blocked, a text field and Ctrl+C pass.
    const guard = await browser.execute(() => {
      const row = document.querySelector(".restore-row");
      const rowEvent = new MouseEvent("contextmenu", { bubbles: true, cancelable: true });
      row.dispatchEvent(rowEvent);
      const input = document.createElement("input");
      input.type = "text";
      document.body.appendChild(input);
      const inputEvent = new MouseEvent("contextmenu", { bubbles: true, cancelable: true });
      input.dispatchEvent(inputEvent);
      input.remove();
      const reload = new KeyboardEvent("keydown", {
        key: "r",
        ctrlKey: true,
        bubbles: true,
        cancelable: true,
      });
      row.dispatchEvent(reload);
      const copy = new KeyboardEvent("keydown", {
        key: "c",
        ctrlKey: true,
        bubbles: true,
        cancelable: true,
      });
      row.dispatchEvent(copy);
      return {
        rowBlocked: rowEvent.defaultPrevented,
        inputAllowed: !inputEvent.defaultPrevented,
        reloadBlocked: reload.defaultPrevented,
        copyAllowed: !copy.defaultPrevented,
      };
    });
    measurements.contextMenuBlockedOnRow = guard.rowBlocked;
    measurements.contextMenuAllowedInTextField = guard.inputAllowed;
    measurements.browserKeyBlocked = guard.reloadBlocked;
    measurements.copyKeyAllowed = guard.copyAllowed;
    if (
      !guard.rowBlocked ||
      !guard.inputAllowed ||
      !guard.reloadBlocked ||
      !guard.copyAllowed
    ) {
      throw new Error(`Browser menu guard failed: ${JSON.stringify(guard)}`);
    }

    // Remove one row with its named button.
    const removeOne = await browser.$(
      'button.restore-row-remove[aria-label="Remove Your Bed.wav"]',
    );
    if (!(await removeOne.isExisting())) {
      throw new Error("Remove button for Your Bed.wav was not found");
    }
    await removeOne.click();
    await waitRows(browser, 2);
    measurements.rowsAfterRemoveOne = await rowCount(browser);
    const afterOne = await listTriage(browser);
    if (
      afterOne.length !== 2 ||
      afterOne.some((row) => row.path.endsWith("Your Bed.wav"))
    ) {
      throw new Error(`Remove one left the wrong rows: ${JSON.stringify(afterOne)}`);
    }
    assertFilesUnchanged(before, "after remove one");

    // Remove all: cancel first, then confirm.
    await (await browser.$("//footer//button[normalize-space(.)='Remove all']")).click();
    await browser.waitUntil(
      async () => await browser.$("dialog.confirm-dialog[open]").isExisting(),
      { timeout: 5000, timeoutMsg: "Remove all dialog did not open" },
    );
    const dialog = await browser.$("dialog.confirm-dialog[open]");
    measurements.dialogTitle = await dialog.$("h2").getText();
    measurements.dialogText = await dialog.$("p").getText();
    if (
      measurements.dialogTitle !== "Remove all 2 songs?" ||
      measurements.dialogText !== "Your files stay on your disk."
    ) {
      throw new Error(
        `Wrong dialog copy: ${measurements.dialogTitle} / ${measurements.dialogText}`,
      );
    }
    await (await dialog.$("button.btn:not(.btn-danger)")).click();
    await browser.waitUntil(
      async () => !(await browser.$("dialog.confirm-dialog[open]").isExisting()),
      { timeout: 5000, timeoutMsg: "Remove all dialog did not close on Cancel" },
    );
    measurements.rowsAfterCancel = await rowCount(browser);
    if (measurements.rowsAfterCancel !== 2) {
      throw new Error("Cancel removed rows");
    }
    if ((await listTriage(browser)).length !== 2) {
      throw new Error("Cancel changed the stored triage rows");
    }

    await (await browser.$("//footer//button[normalize-space(.)='Remove all']")).click();
    await browser.waitUntil(
      async () => await browser.$("dialog.confirm-dialog[open]").isExisting(),
      { timeout: 5000, timeoutMsg: "Remove all dialog did not reopen" },
    );
    const confirmDialog = await browser.$("dialog.confirm-dialog[open]");
    await (await confirmDialog.$("button.btn-danger")).click();
    await waitRows(browser, 0);
    measurements.rowsAfterRemoveAll = await rowCount(browser);
    if ((await listTriage(browser)).length !== 0) {
      throw new Error("Remove all left stored triage rows");
    }
    assertFilesUnchanged(before, "after remove all");

    // Restart the app and prove the rows stay gone.
    await browser.deleteSession();
    browser = null;
    await stopProcessTree(driver.child);
    driver = null;
    await sleep(600);
    driver = spawnDriver();
    await waitForDriver(`http://${HOST}:${driver.driverPort}`);
    browser = await startSession(driver.driverPort);
    await browser.waitUntil(
      async () => (await browser.$("#heading-restore")).isExisting(),
      { timeout: 15000, timeoutMsg: "Restore did not render after restart" },
    );
    await waitRows(browser, 0);
    measurements.rowsAfterRestart = await rowCount(browser);
    if ((await listTriage(browser)).length !== 0) {
      throw new Error("Triage rows came back after restart");
    }
    assertFilesUnchanged(before, "after restart");
    measurements.filesUnchanged = true;

    writeFileSync(REPORT_FILE, `${JSON.stringify(measurements, null, 2)}\n`, "utf8");
    console.log(`Remove E2E passed: ${JSON.stringify(measurements)}`);
  } finally {
    if (browser) {
      await browser.deleteSession().catch(() => {});
    }
    if (driver) {
      await stopProcessTree(driver.child);
    }
  }
}

run().catch((error) => {
  console.error(error);
  process.exit(1);
});
