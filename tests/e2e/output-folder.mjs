import { spawn, spawnSync } from "node:child_process";
import {
  existsSync,
  mkdirSync,
  readdirSync,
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
const runRoot = resolve(repoRoot, "..", "..");

const BASE_DRIVER_PORT = Number(process.env.E2E_DRIVER_PORT ?? "4486");
const BASE_NATIVE_PORT = Number(process.env.E2E_NATIVE_PORT ?? "4487");
let driverPort = BASE_DRIVER_PORT;
let nativePort = BASE_NATIVE_PORT;
let driverLaunchCount = 0;

const HOST = "127.0.0.1";
const APP_ID = "io.github.whitelicorice.melomae";
const PINNED_EDGE_DRIVER_VERSION = "159.0.4402.78";

const TARGET_DIR = process.env.E2E_TARGET_DIR
  ? resolve(process.env.E2E_TARGET_DIR)
  : resolve(runRoot, ".claygo", "tPC");
const APP_BINARY = process.env.E2E_APP_BINARY
  ? resolve(process.env.E2E_APP_BINARY)
  : join(TARGET_DIR, "debug", process.platform === "win32" ? "melomae.exe" : "melomae");

const CACHE_ROOT = existsSync(resolve(runRoot, ".claygo", "wAX", ".cache"))
  ? resolve(runRoot, ".claygo", "wAX", ".cache")
  : join(repoRoot, ".cache");

const TAURI_DRIVER =
  process.env.E2E_TAURI_DRIVER ??
  join(CACHE_ROOT, "tauri-driver", "2.2.0", "bin", "tauri-driver.exe");
const NATIVE_DRIVER =
  process.env.E2E_NATIVE_DRIVER ??
  join(CACHE_ROOT, "msedgedriver", PINNED_EDGE_DRIVER_VERSION, "msedgedriver.exe");

const E2E_DATA_DIR = join(dirname(APP_BINARY), "e2e-data");
const WORK_DIR = join(TARGET_DIR, "output-folder-e2e-work");
const SHOT_DIR = process.env.E2E_SHOT_DIR
  ? resolve(process.env.E2E_SHOT_DIR)
  : resolve(runRoot, ".claygo", "rep");
const REPORT_FILE = join(SHOT_DIR, "OP-e2e-measurements.json");

const SIZES = [
  { name: "1100x720", width: 1100, height: 720, dsf: 1 },
  { name: "800x600", width: 800, height: 600, dsf: 1 },
  { name: "400x300-200pct", width: 400, height: 300, dsf: 2 },
];

function sleep(ms) {
  return new Promise((r) => setTimeout(r, ms));
}

function listFilesRecursive(dir) {
  if (!existsSync(dir)) return [];
  const out = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) out.push(...listFilesRecursive(full));
    else out.push(full);
  }
  return out;
}

function snapshotDirectory(dir) {
  if (!existsSync(dir)) return new Map();
  const entries = new Map();
  for (const full of listFilesRecursive(dir)) {
    const info = statSync(full);
    entries.set(full.slice(dir.length), `${info.size}:${info.mtimeMs}`);
  }
  return entries;
}

function mapsEqual(a, b) {
  if (a.size !== b.size) return false;
  for (const [k, v] of a) {
    if (b.get(k) !== v) return false;
  }
  return true;
}

function realAppDataDirs() {
  return [
    process.env.APPDATA ? join(process.env.APPDATA, APP_ID) : null,
    process.env.LOCALAPPDATA ? join(process.env.LOCALAPPDATA, APP_ID) : null,
  ].filter(Boolean);
}

function readInstalledWebView2Version() {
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

async function waitForDriver(url, timeoutMs = 20000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      const response = await fetch(`${url}/status`);
      if (response.ok) return;
    } catch {
      // Wait for driver.
    }
    await sleep(150);
  }
  throw new Error(`Driver did not answer at ${url}/status`);
}

async function stopProcessTree(child) {
  if (!child || child.exitCode !== null || child.pid === undefined) return;
  await new Promise((resolvePromise) => {
    const killer = spawn("taskkill", ["/PID", String(child.pid), "/T", "/F"], {
      stdio: "ignore",
      windowsHide: true,
    });
    killer.on("close", () => resolvePromise());
    killer.on("error", () => resolvePromise());
  });
}

async function cdpExecute(browser, port, cmd, params = {}) {
  for (const endpoint of ["ms/cdp/execute", "goog/cdp/execute"]) {
    const res = await fetch(
      `http://${HOST}:${port}/session/${browser.sessionId}/${endpoint}`,
      {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ cmd, params }),
      },
    );
    if (res.ok) return true;
  }
  return false;
}

async function setEmulatedMedia(browser, port, features) {
  const ok = await cdpExecute(browser, port, "Emulation.setEmulatedMedia", { features });
  if (ok) await sleep(180);
  return ok;
}

async function setCssViewport(browser, port, width, height, deviceScaleFactor = 1) {
  await cdpExecute(browser, port, "Emulation.setDeviceMetricsOverride", {
    width,
    height,
    deviceScaleFactor,
    mobile: false,
  });
  await sleep(180);
}

function spawnDriver() {
  driverPort = BASE_DRIVER_PORT + driverLaunchCount * 2;
  nativePort = BASE_NATIVE_PORT + driverLaunchCount * 2;
  driverLaunchCount += 1;
  return spawn(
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
}

async function launchApp() {
  const driver = spawnDriver();
  await waitForDriver(`http://${HOST}:${driverPort}`);
  const browser = await remote({
    hostname: HOST,
    port: driverPort,
    path: "/",
    logLevel: "error",
    capabilities: { "tauri:options": { application: APP_BINARY } },
  });
  await browser.waitUntil(
    async () =>
      browser.execute(() => typeof window.__TAURI_INTERNALS__?.invoke === "function"),
    { timeout: 15000, timeoutMsg: "Tauri invoke did not initialize" },
  );
  return { driver, browser };
}

async function markSetupComplete(browser, initialFolder) {
  await browser.execute(async (folder) => {
    await window.__TAURI_INTERNALS__.invoke("set_settings", {
      patch: { outputFolder: folder },
    });
    for (const step of ["caveat", "outputFolder", "benchmark"]) {
      await window.__TAURI_INTERNALS__.invoke("complete_setup_step", { step });
    }
  }, initialFolder);
  await browser.refresh();
  await browser.waitUntil(
    async () => (await browser.$$("nav[aria-label='Primary'] button")).length === 4,
    { timeout: 15000 },
  );
}

async function setFolderViaInputAndSave(browser, folderPath) {
  const input = await browser.$("#setting-output-folder");
  await input.waitForDisplayed({ timeout: 5000 });
  // Clear and set value via native React setter + input event (no native dialog needed).
  await browser.execute((val) => {
    const el = document.querySelector("#setting-output-folder");
    const setter = Object.getOwnPropertyDescriptor(
      window.HTMLInputElement.prototype,
      "value",
    ).set;
    setter.call(el, val);
    el.dispatchEvent(new Event("input", { bubbles: true }));
    el.dispatchEvent(new Event("change", { bubbles: true }));
  }, folderPath);
  const saveBtn = await browser.$("//button[@type='submit' and normalize-space(.)='Save folder']");
  await saveBtn.waitForEnabled({ timeout: 5000 });
  await saveBtn.click();
}

async function captureSet(browser, port, prefix, measurements) {
  for (const theme of ["light", "dark"]) {
    await setEmulatedMedia(browser, port, [
      { name: "prefers-color-scheme", value: theme },
    ]);
    for (const size of SIZES) {
      await setCssViewport(browser, port, size.width, size.height, size.dsf);
      const layout = await browser.execute(() => ({
        scrollWidth: document.documentElement.scrollWidth,
        clientWidth: document.documentElement.clientWidth,
      }));
      if (layout.scrollWidth > layout.clientWidth) {
        throw new Error(
          `Horizontal overflow in ${prefix}-${theme}-${size.name}: ${layout.scrollWidth} > ${layout.clientWidth}`,
        );
      }
      const file = join(SHOT_DIR, `${prefix}-${theme}-${size.name}.png`);
      await browser.saveScreenshot(file);
      measurements.screenshots.push({ prefix, theme, size: size.name, layout, file });
    }
  }
  await setEmulatedMedia(browser, port, [
    { name: "prefers-color-scheme", value: "light" },
  ]);
  await setCssViewport(browser, port, 1100, 720, 1);
}

async function run() {
  assertE2eBinary(APP_BINARY);
  if (!existsSync(TAURI_DRIVER)) throw new Error(`Missing tauri-driver: ${TAURI_DRIVER}`);
  if (!existsSync(NATIVE_DRIVER)) throw new Error(`Missing msedgedriver: ${NATIVE_DRIVER}`);
  assertWebView2MatchesDriver(readInstalledWebView2Version(), PINNED_EDGE_DRIVER_VERSION);

  const realDirs = realAppDataDirs();
  const beforeReal = realDirs.map((dir) => ({ dir, snap: snapshotDirectory(dir) }));

  if (existsSync(E2E_DATA_DIR)) rmSync(E2E_DATA_DIR, { recursive: true, force: true });
  mkdirSync(E2E_DATA_DIR, { recursive: true });
  if (existsSync(WORK_DIR)) rmSync(WORK_DIR, { recursive: true, force: true });
  mkdirSync(WORK_DIR, { recursive: true });
  mkdirSync(SHOT_DIR, { recursive: true });

  const goodDir = join(WORK_DIR, "good-output");
  const deletedDir = join(WORK_DIR, "deleted-after-save");
  const fileAsFolder = join(WORK_DIR, "not-a-folder.txt");
  const noWriteDir = join(WORK_DIR, "no-write-dir");
  mkdirSync(goodDir, { recursive: true });
  mkdirSync(deletedDir, { recursive: true });
  writeFileSync(fileAsFolder, "not a folder", "utf8");
  mkdirSync(noWriteDir, { recursive: true });

  const whoami = spawnSync("whoami", [], { encoding: "utf8", windowsHide: true }).stdout.trim();
  let deniedNoWrite = false;
  let driver = null;
  let browser = null;
  let runError = null;

  const measurements = {
    appBinary: APP_BINARY,
    e2eDataDir: E2E_DATA_DIR,
    checks: {},
    screenshots: [],
  };

  try {
    // Session 1: complete setup with deletedDir, then shut down and delete deletedDir.
    ({ driver, browser } = await launchApp());
    await markSetupComplete(browser, deletedDir);
    await browser.deleteSession();
    browser = null;
    await stopProcessTree(driver);
    driver = null;
    await sleep(300);

    rmSync(deletedDir, { recursive: true, force: true });

    // Session 2: relaunch with deleted folder. Restore and Settings must show error naming deletedDir.
    ({ driver, browser } = await launchApp());
    await browser.waitUntil(
      async () => (await browser.$$("nav[aria-label='Primary'] button")).length === 4,
      { timeout: 15000 },
    );
    await browser.waitUntil(
      async () => {
        const text = await browser.execute(() =>
          [...document.querySelectorAll("[role='alert']")].map((el) => el.textContent?.trim() ?? "").join(" | "),
        );
        return text.includes(deletedDir) && text.includes("does not exist");
      },
      { timeout: 10000, timeoutMsg: "Restore did not show deleted-folder error on relaunch" },
    );
    const restoreChooseBtn = await browser.$("//button[normalize-space(.)='Choose folder']");
    if (!(await restoreChooseBtn.isDisplayed())) {
      throw new Error("Restore folder error missing Choose folder button");
    }
    await setCssViewport(browser, nativePort, 1100, 720, 1);
    const restoreAlertsOverflow = await browser.execute(() => {
      const wrap = document.querySelector(".restore-alerts");
      return wrap
        ? { scrollHeight: wrap.scrollHeight, clientHeight: wrap.clientHeight }
        : null;
    });
    if (
      restoreAlertsOverflow &&
      restoreAlertsOverflow.scrollHeight > restoreAlertsOverflow.clientHeight
    ) {
      throw new Error(
        `Restore alerts showed a vertical scrollbar at 1100x720: ${JSON.stringify(restoreAlertsOverflow)}`,
      );
    }
    measurements.checks.deletedOnRestore = await browser.execute(() => ({
      alert: document.querySelector("[role='alert']")?.textContent?.trim(),
      hasChooseButton: true,
      hasDetails: document.querySelector(".error-banner details") !== null,
      alertsOverflow: (() => {
        const wrap = document.querySelector(".restore-alerts");
        return wrap
          ? { scrollHeight: wrap.scrollHeight, clientHeight: wrap.clientHeight }
          : null;
      })(),
    }));
    await captureSet(browser, nativePort, "OP-restore-missing", measurements);

    // Open Settings -> deleted folder error shows below Default output folder.
    const settingsNav = await browser.$("//nav[@aria-label='Primary']//button[normalize-space(.)='Settings']");
    await settingsNav.click();
    await browser.waitUntil(
      async () => (await browser.$("#setting-output-folder")).isDisplayed(),
      { timeout: 10000 },
    );
    await browser.waitUntil(
      async () => {
        const text = await browser.$("#error-output-folder [role='alert']").getText();
        return text.includes(deletedDir) && text.includes("does not exist");
      },
      { timeout: 10000, timeoutMsg: "Settings did not show deleted-folder error" },
    );
    measurements.checks.deletedOnSettings = await browser.$("#error-output-folder [role='alert']").getText();

    // Save a good folder via input + Save folder. Error must clear and Saved chip must appear.
    await setFolderViaInputAndSave(browser, goodDir);
    await browser.waitUntil(
      async () =>
        await browser.execute((expected) => {
          const input = document.querySelector("#setting-output-folder");
          const err = document.querySelector("#error-output-folder");
          const chips = [...document.querySelectorAll(".status-chip")].map((el) =>
            el.textContent?.trim(),
          );
          return (
            input?.value === expected &&
            err === null &&
            chips.some((c) => c?.includes("Saved"))
          );
        }, goodDir),
      { timeout: 10000, timeoutMsg: "Settings did not save good folder and clear error" },
    );
    measurements.checks.savedGood = await browser.$("#setting-output-folder").getValue();

    // Scenario 2: file in place of a folder.
    await setFolderViaInputAndSave(browser, fileAsFolder);
    await browser.waitUntil(
      async () => {
        const err = await browser.$("#error-output-folder [role='alert']");
        if (!(await err.isExisting())) return false;
        const text = await err.getText();
        return text.includes(fileAsFolder) && text.includes("is a file");
      },
      { timeout: 10000, timeoutMsg: "Settings did not show file-as-folder error naming path" },
    );
    const afterFileVal = await browser.$("#setting-output-folder").getValue();
    if (afterFileVal !== goodDir) {
      throw new Error(`Expected field to keep ${goodDir} after file error, got ${afterFileVal}`);
    }
    const fileDetails = await browser.execute(() =>
      document.querySelector("#error-output-folder details") !== null,
    );
    if (fileDetails) {
      throw new Error("Expected no Details disclosure on Settings file-as-folder error");
    }
    measurements.checks.fileAsFolder = await browser.$("#error-output-folder [role='alert']").getText();
    measurements.checks.fileAsFolderHasDetails = fileDetails;
    await captureSet(browser, nativePort, "OP-settings-file-error", measurements);

    // Scenario 3: folder without write permission via icacls.
    const denyRes = spawnSync(
      "icacls",
      [noWriteDir, "/deny", `${whoami}:(W,WD,AD)`],
      { encoding: "utf8", windowsHide: true },
    );
    if (denyRes.status !== 0) {
      throw new Error(`icacls deny failed: ${denyRes.stderr || denyRes.stdout}`);
    }
    deniedNoWrite = true;

    await setFolderViaInputAndSave(browser, noWriteDir);
    await browser.waitUntil(
      async () => {
        const err = await browser.$("#error-output-folder [role='alert']");
        if (!(await err.isExisting())) return false;
        const text = await err.getText();
        return text.includes(noWriteDir) && text.toLowerCase().includes("cannot write");
      },
      { timeout: 10000, timeoutMsg: "Settings did not show no-write-access error naming path" },
    );
    const afterDenyVal = await browser.$("#setting-output-folder").getValue();
    if (afterDenyVal !== goodDir) {
      throw new Error(`Expected field to keep ${goodDir} after deny error, got ${afterDenyVal}`);
    }
    const noWriteDetails = await browser.execute(() => {
      const details = document.querySelector("#error-output-folder details");
      return details ? (details.textContent?.trim() ?? "") : null;
    });
    if (noWriteDetails === null) {
      throw new Error("Expected Details disclosure on Settings no-write error");
    }
    if (!noWriteDetails.includes("os error")) {
      throw new Error(
        `Expected Details on Settings no-write error to carry the system text, got: ${noWriteDetails}`,
      );
    }
    const noWriteText = await browser.$("#error-output-folder [role='alert']").getText();
    if (`${noWriteText}\n${noWriteDetails}`.includes(".melomae-write-check-")) {
      throw new Error(
        `Expected no probe file path in Settings no-write error: ${noWriteText} / ${noWriteDetails}`,
      );
    }
    measurements.checks.noWriteAccess = noWriteText;
    measurements.checks.noWriteHasDetails = true;
    measurements.checks.noWriteDetail = noWriteDetails;
    await captureSet(browser, nativePort, "OP-settings-nowrite", measurements);

    // Verify no probe file left in goodDir.
    const leftover = readdirSync(goodDir);
    if (leftover.length !== 0) {
      throw new Error(`Leftover probe file(s) in goodDir: ${leftover.join(", ")}`);
    }
    measurements.checks.leftoverProbeFiles = leftover.length;

    // Restore icacls rights and verify Settings now accepts noWriteDir!
    const grantRes = spawnSync(
      "icacls",
      [noWriteDir, "/remove:d", whoami],
      { encoding: "utf8", windowsHide: true },
    );
    if (grantRes.status !== 0) {
      throw new Error(`icacls restore failed: ${grantRes.stderr || grantRes.stdout}`);
    }
    deniedNoWrite = false;

    await setFolderViaInputAndSave(browser, noWriteDir);
    await browser.waitUntil(
      async () =>
        await browser.execute((expected) => {
          const input = document.querySelector("#setting-output-folder");
          const err = document.querySelector("#error-output-folder");
          const chips = [...document.querySelectorAll(".status-chip")].map((el) =>
            el.textContent?.trim(),
          );
          return (
            input?.value === expected &&
            err === null &&
            chips.some((c) => c?.includes("Saved"))
          );
        }, noWriteDir),
      { timeout: 10000, timeoutMsg: "Settings did not accept restored folder after icacls grant" },
    );
    measurements.checks.restoredWriteAccepted = await browser.$("#setting-output-folder").getValue();

    writeFileSync(REPORT_FILE, `${JSON.stringify(measurements, null, 2)}\n`, "utf8");
    console.log(`Output folder E2E passed. Measurements written to ${REPORT_FILE}`);
  } catch (err) {
    runError = err;
    throw err;
  } finally {
    if (deniedNoWrite) {
      spawnSync("icacls", [noWriteDir, "/remove:d", whoami], {
        encoding: "utf8",
        windowsHide: true,
      });
    }
    if (browser) {
      try {
        await browser.deleteSession();
      } catch {
        // Already closed.
      }
    }
    await stopProcessTree(driver);
    if (existsSync(WORK_DIR)) rmSync(WORK_DIR, { recursive: true, force: true });
    if (existsSync(E2E_DATA_DIR)) rmSync(E2E_DATA_DIR, { recursive: true, force: true });

    const changedReal = [];
    for (const { dir, snap } of beforeReal) {
      const after = snapshotDirectory(dir);
      if (!mapsEqual(snap, after)) changedReal.push(dir);
    }
    if (changedReal.length > 0) {
      const msg = `Real app data changed during output folder E2E: ${changedReal.join(", ")}`;
      if (runError) console.error(msg);
      else throw new Error(msg);
    }
  }
}

run().catch((err) => {
  console.error(err);
  process.exit(1);
});
