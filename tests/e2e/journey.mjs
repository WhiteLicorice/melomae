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

const HOST = "127.0.0.1";
const APP_ID = "io.github.whitelicorice.melomae";
const PINNED_EDGE_DRIVER_VERSION = "159.0.4402.78";

const BASE_DRIVER_PORT = Number(process.env.E2E_DRIVER_PORT ?? "4474");
const BASE_NATIVE_PORT = Number(process.env.E2E_NATIVE_PORT ?? "4475");
let portStep = 0;

const TARGET_DIR = process.env.E2E_TARGET_DIR
  ? resolve(process.env.E2E_TARGET_DIR)
  : resolve(repoRoot, "..", "tFR-e2e");
const APP_BINARY = process.env.E2E_APP_BINARY
  ? resolve(process.env.E2E_APP_BINARY)
  : join(
      TARGET_DIR,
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
const WORK_DIR = join(E2E_DATA_DIR, "journey-work");
const INPUT_DIR = join(WORK_DIR, "input", "Album");
const OUTPUT_DIR = join(WORK_DIR, "output");
const SHOT_DIR = process.env.E2E_SHOT_DIR
  ? resolve(process.env.E2E_SHOT_DIR)
  : resolve(repoRoot, "..", "rep", "SC-journey");
const REPORT_FILE = join(SHOT_DIR, "journey-measurements.json");

function sleep(ms) {
  return new Promise((r) => setTimeout(r, ms));
}

function allocPorts() {
  const offset = portStep * 2;
  portStep += 1;
  return {
    driverPort: BASE_DRIVER_PORT + offset,
    nativePort: BASE_NATIVE_PORT + offset,
  };
}

function listFilesRecursive(dir) {
  if (!existsSync(dir)) return [];
  const out = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) {
      out.push(...listFilesRecursive(full));
    } else {
      out.push(full);
    }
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
  if (process.platform === "win32") {
    return [
      process.env.APPDATA ? join(process.env.APPDATA, APP_ID) : null,
      process.env.LOCALAPPDATA ? join(process.env.LOCALAPPDATA, APP_ID) : null,
    ].filter(Boolean);
  }
  const home = process.env.HOME ?? "";
  return [
    join(process.env.XDG_DATA_HOME ?? join(home, ".local", "share"), APP_ID),
    join(process.env.XDG_CACHE_HOME ?? join(home, ".cache"), APP_ID),
  ];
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

async function waitForDriver(url, timeoutMs = 20000) {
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

async function waitForFile(filePath, timeoutMs = 15000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (existsSync(filePath)) return;
    await sleep(150);
  }
  throw new Error(`Database not created at ${filePath}`);
}

async function stopProcessTree(child) {
  if (!child || child.exitCode !== null || child.pid === undefined) return;
  if (process.platform === "win32") {
    await new Promise((res) => {
      const killer = spawn("taskkill", ["/PID", String(child.pid), "/T", "/F"], {
        stdio: "ignore",
        windowsHide: true,
      });
      killer.on("close", () => res());
      killer.on("error", () => res());
    });
  } else {
    try {
      process.kill(-child.pid, "SIGTERM");
    } catch {
      try {
        child.kill("SIGTERM");
      } catch {
        // Already stopped.
      }
    }
  }
}

function spawnDriver(ports) {
  const driverArgs = [
    "--port",
    String(ports.driverPort),
    "--native-port",
    String(ports.nativePort),
    "--native-driver",
    NATIVE_DRIVER,
  ];
  if (process.platform !== "win32") {
    driverArgs.push("--native-host", HOST);
  }
  return spawn(TAURI_DRIVER, driverArgs, {
    stdio: ["ignore", "pipe", "pipe"],
    windowsHide: true,
    detached: process.platform !== "win32",
  });
}

async function startSession(driverPort) {
  return remote({
    hostname: HOST,
    port: driverPort,
    path: "/",
    logLevel: "error",
    capabilities: {
      "tauri:options": {
        application: APP_BINARY,
      },
    },
  });
}

async function installTelemetry(browser) {
  await browser.execute(() => {
    if (window.__SC_TELEMETRY__) return;
    const state = {
      cspViolations: [],
      consoleErrors: [],
      pageErrors: [],
      unhandledRejections: [],
      headingsSeen: [],
    };
    window.__SC_TELEMETRY__ = state;

    const recordHeading = () => {
      const h1 = document.querySelector("h1");
      const text = h1?.textContent?.trim();
      if (text && state.headingsSeen[state.headingsSeen.length - 1] !== text) {
        state.headingsSeen.push(text);
      }
    };
    recordHeading();
    const obs = new MutationObserver(() => recordHeading());
    obs.observe(document.documentElement, {
      childList: true,
      subtree: true,
      characterData: true,
    });

    document.addEventListener("securitypolicyviolation", (event) => {
      state.cspViolations.push({
        violatedDirective: event.violatedDirective,
        effectiveDirective: event.effectiveDirective,
        blockedURI: event.blockedURI,
        sourceFile: event.sourceFile,
        lineNumber: event.lineNumber,
      });
    });

    const origError = console.error.bind(console);
    console.error = (...args) => {
      state.consoleErrors.push(args.map((a) => String(a)).join(" "));
      origError(...args);
    };

    window.addEventListener("error", (event) => {
      state.pageErrors.push(event.message || String(event.error || "error"));
    });
    window.addEventListener("unhandledrejection", (event) => {
      state.unhandledRejections.push(String(event.reason));
    });
  });
}

async function collectTelemetry(browser, label) {
  const pageState = await browser.execute(() => {
    const bodyText = (document.body?.innerText ?? "").trim();
    const tel = window.__SC_TELEMETRY__;
    if (!tel || typeof tel !== "object") {
      return {
        telemetryMissing: true,
        bodyLength: bodyText.length,
        cspViolations: [],
        consoleErrors: [],
        pageErrors: [],
        unhandledRejections: [],
        headingsSeen: [],
      };
    }
    return {
      telemetryMissing: false,
      bodyLength: bodyText.length,
      cspViolations: [...tel.cspViolations],
      consoleErrors: [...tel.consoleErrors],
      pageErrors: [...tel.pageErrors],
      unhandledRejections: [...tel.unhandledRejections],
      headingsSeen: [...tel.headingsSeen],
    };
  });

  if (pageState.telemetryMissing) {
    throw new Error(
      `Telemetry object window.__SC_TELEMETRY__ is missing at ${label}. ` +
        "The page replaced the telemetry object before collection.",
    );
  }

  if (pageState.bodyLength === 0) {
    throw new Error(`Empty page detected during journey (${label})`);
  }

  let browserLogs = [];
  try {
    const logs = await browser.getLogs("browser");
    browserLogs = (logs ?? []).filter(
      (entry) =>
        entry.level === "SEVERE" ||
        /content security policy|refused to/i.test(entry.message ?? ""),
    );
  } catch {
    // Some driver versions disable WebDriver logs; DOM listeners still run.
  }

  return { label, ...pageState, browserLogs };
}

function assertCleanTelemetry(entry) {
  const problems = [];
  if (entry.bodyLength === 0) {
    problems.push("empty page body");
  }
  if (entry.cspViolations.length > 0) {
    problems.push(`CSP violations: ${JSON.stringify(entry.cspViolations)}`);
  }
  if (entry.consoleErrors.length > 0) {
    problems.push(`console.error: ${JSON.stringify(entry.consoleErrors)}`);
  }
  if (entry.pageErrors.length > 0) {
    problems.push(`page errors: ${JSON.stringify(entry.pageErrors)}`);
  }
  if (entry.unhandledRejections.length > 0) {
    problems.push(
      `unhandled rejections: ${JSON.stringify(entry.unhandledRejections)}`,
    );
  }
  if (entry.browserLogs.length > 0) {
    problems.push(`browser SEVERE/CSP logs: ${JSON.stringify(entry.browserLogs)}`);
  }
  if (problems.length > 0) {
    throw new Error(`Telemetry failure at ${entry.label}: ${problems.join(" | ")}`);
  }
}

async function scanViaInvoke(browser, roots) {
  return browser.execute(async (scanRoots) => {
    const invoke = window.__TAURI_INTERNALS__.invoke;
    const transformCb = window.__TAURI_INTERNALS__.transformCallback;
    return await new Promise((resolveDone) => {
      const onEvent = transformCb((raw) => {
        const event = raw && typeof raw === "object" && "message" in raw ? raw.message : raw;
        if (!event || typeof event !== "object") return;
        if (
          event?.payload?.kind === "scanFinished" ||
          event?.payload?.kind === "failed"
        ) {
          invoke("list_triage_items")
            .then((items) =>
              resolveDone({ ok: event.payload.kind === "scanFinished", event, items }),
            )
            .catch((err) => resolveDone({ ok: false, error: String(err) }));
        }
      });
      invoke("start_scan", {
        roots: scanRoots,
        onEvent: `__CHANNEL__:${onEvent}`,
      }).catch((err) => resolveDone({ ok: false, error: JSON.stringify(err) }));
    });
  }, roots);
}

async function encodeBothSongs(browser, expectedJobs) {
  await browser.waitUntil(
    async () => (await browser.$$(".restore-row")).length === 2,
    { timeout: 15000, timeoutMsg: "Restore rows did not render" },
  );
  const boxes = await browser.$$(".restore-row input[type='checkbox']");
  for (const box of boxes) {
    if (!(await box.isSelected())) {
      await box.click();
      await sleep(100);
    }
  }
  const restoreSwitch = await browser.$(
    "input[role='switch'][aria-label='Restore']",
  );
  if (await restoreSwitch.isSelected()) {
    await restoreSwitch.click();
    await browser.waitUntil(async () => !(await restoreSwitch.isSelected()), {
      timeout: 5000,
      timeoutMsg: "Restore switch did not turn off",
    });
  }
  const startBtn = await browser.$(
    "//button[starts-with(normalize-space(.),'Encode ')]",
  );
  await browser.waitUntil(async () => await startBtn.isEnabled(), {
    timeout: 5000,
    timeoutMsg: "Encode button stayed disabled",
  });
  await startBtn.click();
  await browser.waitUntil(
    async () => (await browser.$("h1").getText().catch(() => "")) === "Queue",
    { timeout: 15000, timeoutMsg: "Did not navigate to Queue" },
  );
  await browser.waitUntil(
    async () => {
      const jobs = await browser.execute(() =>
        window.__TAURI_INTERNALS__.invoke("list_jobs"),
      );
      return (
        Array.isArray(jobs) &&
        jobs.length >= expectedJobs &&
        jobs.every((job) =>
          ["done", "failed", "cancelled", "skipped"].includes(job.state),
        )
      );
    },
    { timeout: 60000, timeoutMsg: "Encode jobs did not finish" },
  );
  return browser.execute(() => window.__TAURI_INTERNALS__.invoke("list_jobs"));
}

// Scan root scenario. A nested folder with one song name in two albums
// must mirror into both albums after a Settings round trip and after a
// cold restart. Encode only jobs need no model file.
async function runScanRootPhase() {
  if (existsSync(E2E_DATA_DIR)) {
    rmSync(E2E_DATA_DIR, { recursive: true, force: true });
  }
  const workDir = join(E2E_DATA_DIR, "scanroot-work");
  const musicDir = join(workDir, "Music");
  const outputDir = join(workDir, "output");
  mkdirSync(join(musicDir, "AlbumA"), { recursive: true });
  mkdirSync(join(musicDir, "AlbumB"), { recursive: true });
  mkdirSync(outputDir, { recursive: true });
  writeSineWav(join(musicDir, "AlbumA", "song.wav"), 1.5, 44100, 2);
  writeSineWav(join(musicDir, "AlbumB", "song.wav"), 1.5, 44100, 2);

  const albumAOut = join(outputDir, "AlbumA", "song.flac");
  const albumBOut = join(outputDir, "AlbumB", "song.flac");
  const flatOut = join(outputDir, "song.flac");
  const summarize = (jobs) => ({
    jobs: jobs.map((job) => ({
      inputPath: job.inputPath,
      outputPath: job.outputPath,
      state: job.state,
    })),
    albumAExists: existsSync(albumAOut),
    albumBExists: existsSync(albumBOut),
    flatExists: existsSync(flatOut),
  });
  const assertMirrored = (summary, label) => {
    if (!summary.albumAExists || !summary.albumBExists || summary.flatExists) {
      throw new Error(
        `Mirrored outputs wrong ${label}: ${JSON.stringify(summary)}`,
      );
    }
    const states = summary.jobs.map((job) => job.state);
    if (states.some((state) => state !== "done")) {
      throw new Error(`Jobs not done ${label}: ${JSON.stringify(summary.jobs)}`);
    }
  };

  let ports = allocPorts();
  let driver = spawnDriver(ports);
  let browser = null;
  const result = { musicDir, outputDir, rows: [], afterSettings: null, afterRestart: null };
  try {
    await waitForDriver(`http://${HOST}:${ports.driverPort}`);
    browser = await startSession(ports.driverPort);
    await waitForFile(join(E2E_DATA_DIR, "melomae.db"));
    await browser.execute(async (folder) => {
      const invoke = window.__TAURI_INTERNALS__.invoke;
      await invoke("set_settings", {
        patch: { outputFolder: folder, outputFormat: "flac" },
      });
      for (const step of ["caveat", "outputFolder", "benchmark"]) {
        await invoke("complete_setup_step", { step });
      }
    }, outputDir);
    await browser.refresh();
    await browser.waitUntil(
      async () => (await browser.$$("nav[aria-label='Primary'] button")).length === 4,
      { timeout: 15000, timeoutMsg: "App shell did not render in scan root phase" },
    );

    const scanResult = await scanViaInvoke(browser, [musicDir]);
    if (!scanResult.ok) {
      throw new Error(`Scan failed in scan root phase: ${JSON.stringify(scanResult)}`);
    }
    if (scanResult.items.length !== 2) {
      throw new Error(
        `Expected 2 scanned files, got ${scanResult.items.length}: ${JSON.stringify(scanResult.items)}`,
      );
    }
    for (const item of scanResult.items) {
      if (item.scanRoot !== musicDir) {
        throw new Error(
          `Row scanRoot mismatch: got ${JSON.stringify(item.scanRoot)}, want ${musicDir}`,
        );
      }
    }
    result.rows = scanResult.items.map((item) => ({
      path: item.path,
      scanRoot: item.scanRoot,
    }));

    const navButton = async (label) =>
      browser.$(`//nav[@aria-label='Primary']//button[normalize-space(.)='${label}']`);
    await (await navButton("Settings")).click();
    await browser.waitUntil(
      async () => (await browser.$("h1").getText().catch(() => "")) === "Settings",
      { timeout: 15000, timeoutMsg: "Settings did not open in scan root phase" },
    );
    await (await navButton("Restore")).click();
    await browser.waitUntil(
      async () => (await browser.$("h1").getText().catch(() => "")) === "Restore",
      { timeout: 15000, timeoutMsg: "Restore did not reopen in scan root phase" },
    );

    const jobsAfterSettings = await encodeBothSongs(browser, 2);
    await browser.saveScreenshot(join(SHOT_DIR, "06-scanroot-queue.png"));
    result.afterSettings = summarize(jobsAfterSettings);
    assertMirrored(result.afterSettings, "after the Settings round trip");

    rmSync(join(outputDir, "AlbumA"), { recursive: true, force: true });
    rmSync(join(outputDir, "AlbumB"), { recursive: true, force: true });

    await browser.deleteSession();
    browser = null;
    await stopProcessTree(driver);
    driver = null;
    await sleep(600);

    ports = allocPorts();
    driver = spawnDriver(ports);
    await waitForDriver(`http://${HOST}:${ports.driverPort}`);
    browser = await startSession(ports.driverPort);
    await browser.waitUntil(
      async () => (await browser.$$("nav[aria-label='Primary'] button")).length === 4,
      { timeout: 15000, timeoutMsg: "App shell did not render after restart" },
    );

    const jobsAfterRestart = await encodeBothSongs(browser, 4);
    result.afterRestart = summarize(jobsAfterRestart);
    assertMirrored(result.afterRestart, "after the restart");
    await browser.saveScreenshot(join(SHOT_DIR, "07-scanroot-restart-queue.png"));
  } finally {
    if (browser) {
      await browser.deleteSession().catch(() => {});
    }
    await stopProcessTree(driver);
  }
  return result;
}

async function run() {
  assertE2eBinary(APP_BINARY);
  if (!existsSync(TAURI_DRIVER)) {
    throw new Error(`tauri-driver not found: ${TAURI_DRIVER}`);
  }
  if (process.platform === "win32") {
    if (!existsSync(NATIVE_DRIVER)) {
      throw new Error(`msedgedriver not found: ${NATIVE_DRIVER}`);
    }
    assertWebView2MatchesDriver(
      readInstalledWebView2Version(),
      PINNED_EDGE_DRIVER_VERSION,
    );
  }

  mkdirSync(SHOT_DIR, { recursive: true });
  const realDirs = realAppDataDirs();
  const beforeSnaps = realDirs.map((dir) => ({ dir, snap: snapshotDirectory(dir) }));

  if (existsSync(E2E_DATA_DIR)) {
    rmSync(E2E_DATA_DIR, { recursive: true, force: true });
  }
  mkdirSync(INPUT_DIR, { recursive: true });
  mkdirSync(OUTPUT_DIR, { recursive: true });

  // Prepare a tiny stereo WAV so scan + encode-only completes quickly with no model.
  const wavPath = join(INPUT_DIR, "journey-tone.wav");
  writeSineWav(wavPath, 1.5, 44100, 2);

  const measurements = {
    appBinary: APP_BINARY,
    e2eDataDir: E2E_DATA_DIR,
    firstRunCompleted: false,
    speedTestCancelledOrFailed: null,
    scannedFiles: 0,
    outputFiles: [],
    restartHeading: null,
    restartHeadingsSeen: [],
    telemetry: [],
    screenshots: [],
  };

  let ports = allocPorts();
  let driver = spawnDriver(ports);
  let browser = null;
  let driverStderr = "";
  driver.stderr.on("data", (c) => {
    driverStderr += c.toString();
  });

  try {
    await waitForDriver(`http://${HOST}:${ports.driverPort}`);
    browser = await startSession(ports.driverPort);
    await waitForFile(join(E2E_DATA_DIR, "melomae.db"));

    // 1. First run: Step 1 (What it does)
    await browser.waitUntil(
      async () => (await browser.$("h1").getText().catch(() => "")) === "What it does",
      { timeout: 15000, timeoutMsg: "FirstRun step 1 did not appear" },
    );
    await installTelemetry(browser);
    await browser.setWindowSize(1100, 720);
    await sleep(150);
    const t1 = await collectTelemetry(browser, "firstrun-step1");
    assertCleanTelemetry(t1);
    measurements.telemetry.push(t1);
    await browser.saveScreenshot(join(SHOT_DIR, "01-firstrun-caveat.png"));

    await (await browser.$("//button[normalize-space(.)='Continue']")).click();

    // 2. First run: Step 2 (Where to save)
    await browser.waitUntil(
      async () => (await browser.$("h1").getText().catch(() => "")) === "Where to save",
      { timeout: 10000, timeoutMsg: "FirstRun step 2 did not appear" },
    );
    const folderInput = await browser.$("#setup-output-folder");
    await folderInput.setValue(OUTPUT_DIR);
    await sleep(100);
    await (await browser.$("//button[normalize-space(.)='Continue']")).click();

    // 3. First run: Step 3 (How fast) - cancel if running, else continue after missing-model failure
    await browser.waitUntil(
      async () => (await browser.$("h1").getText().catch(() => "")) === "How fast",
      { timeout: 10000, timeoutMsg: "FirstRun step 3 did not appear" },
    );
    await browser.waitUntil(
      async () => {
        const cancelBtns = await browser.$$("//button[normalize-space(.)='Cancel']");
        const continueBtns = await browser.$$("//button[normalize-space(.)='Continue']");
        return cancelBtns.length > 0 || continueBtns.length > 0;
      },
      { timeout: 15000, timeoutMsg: "FirstRun step 3 never showed Cancel or Continue" },
    );
    const cancelBtns = await browser.$$("//button[normalize-space(.)='Cancel']");
    if (cancelBtns.length > 0) {
      await cancelBtns[0].click();
      measurements.speedTestCancelledOrFailed = "cancelled";
      // Continue renders during the cancel but stays disabled until the
      // benchmark unwinds. Wait for the enabled button, not its presence.
      await browser.waitUntil(
        async () => {
          const btns = await browser.$$("//button[normalize-space(.)='Continue']");
          return btns.length > 0 && (await btns[0].isEnabled());
        },
        { timeout: 90000, timeoutMsg: "Continue did not enable after cancelling speed test" },
      );
    } else {
      measurements.speedTestCancelledOrFailed = "no-model-alert";
    }
    const t3 = await collectTelemetry(browser, "firstrun-step3");
    assertCleanTelemetry(t3);
    measurements.telemetry.push(t3);
    await browser.saveScreenshot(join(SHOT_DIR, "02-firstrun-benchmark.png"));

    await (await browser.$("//button[normalize-space(.)='Continue']")).click();
    await browser.waitUntil(
      async () => (await browser.$("h1").getText().catch(() => "")) === "Restore",
      { timeout: 15000, timeoutMsg: "Did not land on Restore after finishing first run" },
    );
    measurements.firstRunCompleted = true;

    // 4. Add a folder on Restore via the real Tauri bridge command (never click native dialog).
    const scanResult = await browser.execute(async (roots) => {
      const invoke = window.__TAURI_INTERNALS__.invoke;
      const transformCb = window.__TAURI_INTERNALS__.transformCallback;
      return await new Promise((resolveDone) => {
        const onEvent = transformCb((raw) => {
          const event = raw && typeof raw === "object" && "message" in raw ? raw.message : raw;
          if (!event || typeof event !== "object") return;
          if (
            event?.payload?.kind === "scanFinished" ||
            event?.payload?.kind === "failed"
          ) {
            invoke("list_triage_items")
              .then((items) =>
                resolveDone({
                  ok: event.payload.kind === "scanFinished",
                  event,
                  items,
                }),
              )
              .catch((err) => resolveDone({ ok: false, error: String(err) }));
          }
        });
        invoke("start_scan", {
          roots,
          onEvent: `__CHANNEL__:${onEvent}`,
        }).catch((err) => resolveDone({ ok: false, error: JSON.stringify(err) }));
      });
    }, [join(WORK_DIR, "input")]);

    if (!scanResult.ok) {
      throw new Error(`Scan failed in journey: ${JSON.stringify(scanResult)}`);
    }
    measurements.scannedFiles = scanResult.items.length;
    if (scanResult.items.length !== 1) {
      throw new Error(`Expected 1 scanned file, got ${scanResult.items.length}`);
    }

    // Reload Restore so the scanned row renders with the saved output folder.
    await browser.refresh();
    await browser.waitUntil(
      async () => (await browser.$$(".restore-row")).length === 1,
      { timeout: 15000, timeoutMsg: "Scanned row did not render on Restore" },
    );
    await installTelemetry(browser);
    await sleep(150);

    // 5. Select the WAV row, turn Restore switch OFF (no model needed), and start encoding.
    const rowCheckbox = await browser.$(".restore-row input[type='checkbox']");
    const alreadyChecked = await rowCheckbox.isSelected();
    if (!alreadyChecked) {
      await (await browser.$(".restore-row")).click();
      await sleep(100);
    }

    const restoreSwitch = await browser.$("input[role='switch'][aria-label='Restore']");
    if (await restoreSwitch.isSelected()) {
      await restoreSwitch.click();
      await browser.waitUntil(
        async () => !(await restoreSwitch.isSelected()),
        { timeout: 5000, timeoutMsg: "Restore switch did not turn off" },
      );
    }
    await sleep(100);
    await browser.saveScreenshot(join(SHOT_DIR, "03-restore-ready.png"));
    const tRestore = await collectTelemetry(browser, "restore-ready");
    assertCleanTelemetry(tRestore);
    measurements.telemetry.push(tRestore);

    const startBtn = await browser.$("//button[starts-with(normalize-space(.),'Encode ')]");
    await browser.waitUntil(async () => await startBtn.isEnabled(), {
      timeout: 5000,
      timeoutMsg: "Encode button stayed disabled",
    });
    await startBtn.click();

    // 6. Navigate to Queue automatically and wait for job to end.
    await browser.waitUntil(
      async () => (await browser.$("h1").getText().catch(() => "")) === "Queue",
      { timeout: 15000, timeoutMsg: "Did not navigate to Queue after starting batch" },
    );
    await browser.waitUntil(
      async () => {
        const jobs = await browser.execute(() =>
          window.__TAURI_INTERNALS__.invoke("list_jobs"),
        );
        return (
          Array.isArray(jobs) &&
          jobs.length === 1 &&
          (jobs[0].state === "done" ||
            jobs[0].state === "failed" ||
            jobs[0].state === "cancelled" ||
            jobs[0].state === "skipped")
        );
      },
      { timeout: 30000, timeoutMsg: "Encode-only job did not finish within 30 s" },
    );
    const jobsAfter = await browser.execute(() =>
      window.__TAURI_INTERNALS__.invoke("list_jobs"),
    );
    if (jobsAfter[0].state !== "done") {
      throw new Error(`Expected job state 'done', got ${JSON.stringify(jobsAfter[0])}`);
    }
    await sleep(300);
    const tQueue = await collectTelemetry(browser, "queue-done");
    assertCleanTelemetry(tQueue);
    measurements.telemetry.push(tQueue);
    await browser.saveScreenshot(join(SHOT_DIR, "04-queue-done.png"));

    // 7. Find output file on disk.
    const outputFiles = listFilesRecursive(OUTPUT_DIR);
    measurements.outputFiles = outputFiles;
    if (outputFiles.length === 0) {
      throw new Error(`No output file found in ${OUTPUT_DIR}`);
    }

    // 8. Restart the app cold and confirm it lands on Restore without first run or flash.
    const restartRuns = Number(process.env.E2E_JOURNEY_RESTART_RUNS ?? "1");
    measurements.restartRuns = [];
    for (let restartRun = 1; restartRun <= restartRuns; restartRun++) {
      await browser.deleteSession();
      browser = null;
      await stopProcessTree(driver);
      driver = null;
      await sleep(600);

      ports = allocPorts();
      driver = spawnDriver(ports);
      driver.stderr.on("data", (c) => {
        driverStderr += c.toString();
      });
      await waitForDriver(`http://${HOST}:${ports.driverPort}`);
      browser = await startSession(ports.driverPort);

      await browser.waitUntil(
        async () => (await browser.$$("h1")).length > 0,
        { timeout: 15000, timeoutMsg: "No h1 rendered after cold restart" },
      );
      await browser.waitUntil(
        async () =>
          browser.execute(
            () =>
              document.readyState === "complete" &&
              document.querySelectorAll("nav[aria-label='Primary'] button").length === 4 &&
              document.querySelector("h1")?.textContent?.trim() === "Restore",
          ),
        { timeout: 15000, timeoutMsg: "Page was not ready after cold restart" },
      );
      await sleep(250);
      await installTelemetry(browser);
      await sleep(250);
      const tRestart = await collectTelemetry(browser, `after-restart-${restartRun}`);
      assertCleanTelemetry(tRestart);
      measurements.telemetry.push(tRestart);
      const heading = tRestart.headingsSeen[tRestart.headingsSeen.length - 1] ?? null;
      measurements.restartHeading = heading;
      measurements.restartHeadingsSeen = tRestart.headingsSeen;

      if (heading !== "Restore") {
        throw new Error(
          `Expected 'Restore' after restart, got '${heading}' (seen: ${JSON.stringify(tRestart.headingsSeen)})`,
        );
      }
      const flashedOther = tRestart.headingsSeen.some((h) => h !== "Restore");
      if (flashedOther) {
        throw new Error(
          `Flashed another screen on restart: ${JSON.stringify(tRestart.headingsSeen)}`,
        );
      }
      const navAfterRestart = (await browser.$$("nav[aria-label='Primary'] button")).length;
      if (navAfterRestart !== 4) {
        throw new Error(`Expected 4 nav buttons after restart, got ${navAfterRestart}`);
      }
      await browser.saveScreenshot(
        join(
          SHOT_DIR,
          restartRuns === 1
            ? "05-restart-restore.png"
            : `05-restart-restore-${restartRun}.png`,
        ),
      );
      measurements.restartRuns.push({ run: restartRun, heading, headingsSeen: tRestart.headingsSeen });
    }

    // 9. Scan root scenario. A fresh database, a nested folder, a
    // Settings round trip, then a cold restart. Both encodes must mirror.
    await browser.deleteSession();
    browser = null;
    await stopProcessTree(driver);
    driver = null;
    await sleep(600);
    measurements.scanRootScenario = await runScanRootPhase();

    writeFileSync(REPORT_FILE, JSON.stringify(measurements, null, 2));
  } finally {
    if (browser) {
      await browser.deleteSession().catch(() => {});
    }
    await stopProcessTree(driver);
    if (driverStderr.trim().length > 0) {
      writeFileSync(join(SHOT_DIR, "journey-driver-stderr.log"), driverStderr);
    }
  }

  for (let i = 0; i < realDirs.length; i++) {
    const afterSnap = snapshotDirectory(realDirs[i]);
    if (!mapsEqual(beforeSnaps[i].snap, afterSnap)) {
      throw new Error(`Real app data dir changed during journey E2E: ${realDirs[i]}`);
    }
  }

  console.log(`JOURNEY_E2E_OK ${REPORT_FILE}`);
  console.log(JSON.stringify(measurements, null, 2));
}

run().catch((err) => {
  console.error("JOURNEY_E2E_FAILED:", err);
  process.exit(1);
});
