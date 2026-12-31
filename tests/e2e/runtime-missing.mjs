import { spawn, spawnSync } from "node:child_process";
import {
  copyFileSync,
  existsSync,
  linkSync,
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

const DRIVER_PORT = Number(process.env.E2E_DRIVER_PORT ?? "4590");
const NATIVE_PORT = Number(process.env.E2E_NATIVE_PORT ?? "4591");
const HOST = "127.0.0.1";
const APP_ID = "io.github.whitelicorice.melomae";
const PINNED_EDGE_DRIVER_VERSION = "159.0.4402.78";

const DEFAULT_TARGET_DIR = process.env.E2E_TARGET_DIR
  ? resolve(process.env.E2E_TARGET_DIR)
  : resolve(repoRoot, "..", "tVC");
const SOURCE_BINARY = process.env.E2E_APP_BINARY
  ? resolve(process.env.E2E_APP_BINARY)
  : join(
      DEFAULT_TARGET_DIR,
      "debug",
      process.platform === "win32" ? "melomae.exe" : "melomae",
    );
const RUN_DIR = process.env.E2E_RUN_DIR
  ? resolve(process.env.E2E_RUN_DIR)
  : join(DEFAULT_TARGET_DIR, "e2e-runs", "runtime-missing");
const APP_BINARY = join(
  RUN_DIR,
  process.platform === "win32" ? "melomae.exe" : "melomae",
);
const E2E_DATA_DIR = join(RUN_DIR, "e2e-data");
const INPUT_DIR = join(RUN_DIR, "fixtures", "input");
const OUTPUT_DIR = join(RUN_DIR, "fixtures", "output");
const STATE_FILE = join(RUN_DIR, "vc-runtime-state.txt");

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
    ? join(repoRoot, ".cache", "msedgedriver", PINNED_EDGE_DRIVER_VERSION, "msedgedriver.exe")
    : "WebKitWebDriver");

const SHOT_DIR = process.env.E2E_SHOT_DIR
  ? resolve(process.env.E2E_SHOT_DIR)
  : resolve(repoRoot, "..", "rep", "VC-look");
const REPORT_FILE = join(SHOT_DIR, "runtime-missing-measurements.json");

const MODEL_CANDIDATES = [
  process.env.E2E_MODEL_PATH,
  join(repoRoot, "models", "apollo.onnx"),
  resolve(repoRoot, "..", "..", "models", "apollo.onnx"),
].filter(Boolean);
const RUNTIME_CANDIDATES = [
  process.env.E2E_CPU_RUNTIME,
  join(
    repoRoot,
    ".cache",
    "onnxruntime",
    "v1.31.1",
    "onnxruntime-win-x64-1.31.1",
    "lib",
    "onnxruntime.dll",
  ),
  resolve(
    repoRoot,
    "..",
    "..",
    ".cache",
    "onnxruntime",
    "v1.31.1",
    "onnxruntime-win-x64-1.31.1",
    "lib",
    "onnxruntime.dll",
  ),
].filter(Boolean);
const FFMPEG_CANDIDATES = [
  process.env.E2E_FFMPEG,
  join(
    repoRoot,
    ".cache",
    "ffmpeg",
    "autobuild-2026-08-31-13-27",
    "ffmpeg-N-126342-gf88b741dbf-win64-gpl",
    "bin",
    "ffmpeg.exe",
  ),
  resolve(
    repoRoot,
    "..",
    "..",
    ".cache",
    "ffmpeg",
    "autobuild-2026-08-31-13-27",
    "ffmpeg-N-126342-gf88b741dbf-win64-gpl",
    "bin",
    "ffmpeg.exe",
  ),
].filter(Boolean);

const RUNTIME_MESSAGE = "The Microsoft Visual C++ runtime is missing or too old.";

function pickExisting(candidates, label) {
  for (const candidate of candidates) {
    if (existsSync(candidate)) {
      return candidate;
    }
  }
  throw new Error(`${label} not found. Checked:\n- ${candidates.join("\n- ")}`);
}

function sleep(ms) {
  return new Promise((resolvePromise) => setTimeout(resolvePromise, ms));
}

function linkOrCopyFile(src, dst) {
  try {
    linkSync(src, dst);
  } catch {
    copyFileSync(src, dst);
  }
}

function snapshotDirectory(dir) {
  if (!existsSync(dir)) return new Map();
  const entries = new Map();
  const walk = (cur) => {
    for (const item of readdirSync(cur, { withFileTypes: true })) {
      const full = join(cur, item.name);
      const rel = full.slice(dir.length);
      const info = statSync(full);
      entries.set(rel, `${info.isDirectory() ? "d" : "f"}:${info.size}:${info.mtimeMs}`);
      if (item.isDirectory()) walk(full);
    }
  };
  walk(dir);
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
    const dirs = [];
    if (process.env.APPDATA) dirs.push(join(process.env.APPDATA, APP_ID));
    if (process.env.LOCALAPPDATA) dirs.push(join(process.env.LOCALAPPDATA, APP_ID));
    return dirs;
  }
  const home = process.env.HOME ?? "";
  return [
    join(process.env.XDG_DATA_HOME ?? join(home, ".local", "share"), APP_ID),
    join(process.env.XDG_CACHE_HOME ?? join(home, ".cache"), APP_ID),
    join(process.env.XDG_CONFIG_HOME ?? join(home, ".config"), APP_ID),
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
  return result.status === 0 && result.stdout.trim().length > 0 ? result.stdout.trim() : null;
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
  throw new Error(`tauri-driver did not answer at ${url}/status within ${timeoutMs} ms`);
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
    await new Promise((resolvePromise) => {
      const killer = spawn("taskkill", ["/PID", String(child.pid), "/T", "/F"], {
        stdio: "ignore",
        windowsHide: true,
      });
      killer.on("close", () => resolvePromise());
      killer.on("error", () => resolvePromise());
    });
  } else {
    try {
      process.kill(-child.pid, "SIGTERM");
    } catch {
      try {
        child.kill("SIGTERM");
      } catch {
        // Already exited.
      }
    }
    const deadline = Date.now() + 1500;
    while (Date.now() < deadline && child.exitCode === null) {
      await sleep(50);
    }
    if (child.exitCode === null) {
      try {
        process.kill(-child.pid, "SIGKILL");
      } catch {
        // Already exited.
      }
    }
  }
}

function spawnDriver() {
  const args = [
    "--port",
    String(DRIVER_PORT),
    "--native-port",
    String(NATIVE_PORT),
    "--native-driver",
    NATIVE_DRIVER,
  ];
  if (process.platform !== "win32") args.push("--native-host", HOST);
  return spawn(TAURI_DRIVER, args, {
    stdio: ["ignore", "pipe", "pipe"],
    windowsHide: true,
    detached: process.platform !== "win32",
  });
}

async function startSession() {
  return remote({
    hostname: HOST,
    port: DRIVER_PORT,
    path: "/",
    logLevel: "error",
    capabilities: { "tauri:options": { application: APP_BINARY } },
  });
}

async function setDarkMode(browser, enabled) {
  const value = enabled ? "dark" : "light";
  for (const endpoint of ["ms/cdp/execute", "goog/cdp/execute"]) {
    const response = await fetch(
      `http://${HOST}:${DRIVER_PORT}/session/${browser.sessionId}/${endpoint}`,
      {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({
          cmd: "Emulation.setEmulatedMedia",
          params: { features: [{ name: "prefers-color-scheme", value }] },
        }),
      },
    );
    await response.text();
    await sleep(180);
    const active = await browser.execute(
      (expected) => window.matchMedia(`(prefers-color-scheme: ${expected})`).matches,
      value,
    );
    if (active) return true;
  }
  return false;
}

async function saveShot(browser, fileName, measurements) {
  const layout = await browser.execute(() => ({
    innerWidth: window.innerWidth,
    innerHeight: window.innerHeight,
    scrollWidth: document.documentElement.scrollWidth,
    clientWidth: document.documentElement.clientWidth,
    alert: (() => {
      const el = document.querySelector("[data-testid='system-runtime-alert']");
      if (!el) return null;
      const r = el.getBoundingClientRect();
      return {
        left: Number(r.left.toFixed(1)),
        top: Number(r.top.toFixed(1)),
        right: Number(r.right.toFixed(1)),
        bottom: Number(r.bottom.toFixed(1)),
      };
    })(),
  }));
  if (layout.scrollWidth > layout.clientWidth) {
    throw new Error(
      `Horizontal overflow in ${fileName}: ${layout.scrollWidth} > ${layout.clientWidth}`,
    );
  }
  const file = join(SHOT_DIR, fileName);
  await browser.saveScreenshot(file);
  measurements.screenshots.push({ file: fileName, layout });
}

async function readAlert(browser) {
  return browser.execute(() => {
    const panel = document.querySelector("[data-testid='system-runtime-alert']");
    if (!panel) return null;
    const announcement = panel.querySelector("[role='alert']");
    const buttons = [...panel.querySelectorAll("button")].map((b) => ({
      text: (b.textContent ?? "").trim(),
      className: b.className,
      tabIndex: b.tabIndex,
    }));
    const details = panel.querySelector("details");
    const active = document.activeElement;
    return {
      message: (announcement?.textContent ?? "").trim(),
      buttons,
      detailText: details ? (details.textContent ?? "").trim() : null,
      activeText: (active?.textContent ?? "").trim(),
      activeInside: panel.contains(active),
    };
  });
}

async function captureAlertSizes(browser, prefix, measurements) {
  await setDarkMode(browser, false);
  await browser.setWindowSize(1100, 720);
  await sleep(200);
  await saveShot(browser, `${prefix}-light-1100x720.png`, measurements);
  await browser.setWindowSize(400, 300);
  await sleep(180);
  await saveShot(browser, `${prefix}-light-400x300.png`, measurements);
  const dark = await setDarkMode(browser, true);
  if (!dark) throw new Error("Could not enable dark theme emulation");
  await browser.setWindowSize(1100, 720);
  await sleep(200);
  await saveShot(browser, `${prefix}-dark-1100x720.png`, measurements);
  await browser.setWindowSize(400, 300);
  await sleep(180);
  await saveShot(browser, `${prefix}-dark-400x300.png`, measurements);
  await setDarkMode(browser, false);
  await browser.setWindowSize(1100, 720);
  await sleep(180);
}

async function checkAlertShape(browser, label, measurements) {
  await browser.waitUntil(
    async () => (await browser.$("[data-testid='system-runtime-alert']")).isExisting(),
    { timeout: 15000, timeoutMsg: `${label}: system runtime alert did not appear` },
  );
  const alert = await readAlert(browser);
  if (alert.message !== RUNTIME_MESSAGE) {
    throw new Error(`${label}: unexpected alert message: ${JSON.stringify(alert)}`);
  }
  if (alert.message.toLowerCase().includes(".dll")) {
    throw new Error(`${label}: the sentence names a DLL: ${alert.message}`);
  }
  const microsoft = alert.buttons.find((b) => b.text === "Get it from Microsoft");
  const tryAgain = alert.buttons.find((b) => b.text === "Try again");
  if (!microsoft || !tryAgain) {
    throw new Error(`${label}: both buttons must exist: ${JSON.stringify(alert)}`);
  }
  if (!microsoft.className.includes("btn-primary")) {
    throw new Error(`${label}: Get it from Microsoft must be primary: ${JSON.stringify(alert)}`);
  }
  if (tryAgain.className.includes("btn-primary") || !tryAgain.className.includes("btn")) {
    throw new Error(`${label}: Try again must be the secondary button: ${JSON.stringify(alert)}`);
  }
  if (alert.buttons[0].text !== "Get it from Microsoft") {
    throw new Error(`${label}: primary button must come first: ${JSON.stringify(alert)}`);
  }
  if (!alert.detailText || !alert.detailText.includes("Details")) {
    throw new Error(`${label}: Details disclosure must exist: ${JSON.stringify(alert)}`);
  }
  measurements.alerts[label] = alert;
  return alert;
}

async function run() {
  assertE2eBinary(SOURCE_BINARY);
  if (!existsSync(TAURI_DRIVER)) throw new Error(`tauri-driver not found: ${TAURI_DRIVER}`);
  if (process.platform === "win32") {
    if (!existsSync(NATIVE_DRIVER)) throw new Error(`msedgedriver not found: ${NATIVE_DRIVER}`);
    assertWebView2MatchesDriver(readInstalledWebView2Version(), PINNED_EDGE_DRIVER_VERSION);
  }

  mkdirSync(SHOT_DIR, { recursive: true });
  if (existsSync(REPORT_FILE)) {
    rmSync(REPORT_FILE, { force: true });
  }
  const realDirs = realAppDataDirs();
  const beforeSnaps = realDirs.map((dir) => ({ dir, snap: snapshotDirectory(dir) }));

  if (existsSync(RUN_DIR)) {
    rmSync(RUN_DIR, { recursive: true, force: true });
  }
  mkdirSync(RUN_DIR, { recursive: true });
  mkdirSync(INPUT_DIR, { recursive: true });
  mkdirSync(OUTPUT_DIR, { recursive: true });

  const modelPath = pickExisting(MODEL_CANDIDATES, "Apollo model (apollo.onnx)");
  const runtimePath = pickExisting(RUNTIME_CANDIDATES, "CPU ONNX Runtime (onnxruntime.dll)");
  const ffmpeg = pickExisting(FFMPEG_CANDIDATES, "Cached ffmpeg.exe");

  copyFileSync(SOURCE_BINARY, APP_BINARY);
  linkOrCopyFile(modelPath, join(RUN_DIR, "apollo.onnx"));
  linkOrCopyFile(runtimePath, join(RUN_DIR, "onnxruntime.dll"));

  const oriWav = join(repoRoot, "fixtures", "ori_wav.wav");
  const mp3Path = join(INPUT_DIR, "sample.mp3");
  const encoded = spawnSync(
    ffmpeg,
    [
      "-y",
      "-hide_banner",
      "-loglevel",
      "error",
      "-i",
      oriWav,
      "-codec:a",
      "libmp3lame",
      "-b:a",
      "128k",
      "-metadata",
      "title=Runtime Missing Sample",
      mp3Path,
    ],
    { encoding: "utf8", windowsHide: true },
  );
  if (encoded.status !== 0) {
    throw new Error(`ffmpeg failed: ${encoded.stderr}`);
  }

  writeFileSync(STATE_FILE, "missing", "utf8");
  process.env.MELOMAE_VC_RUNTIME_STATE_FILE = STATE_FILE;

  const measurements = {
    appBinary: APP_BINARY,
    modelPath,
    runtimePath,
    stateFile: STATE_FILE,
    runtimeMessage: RUNTIME_MESSAGE,
    alertTestId: "system-runtime-alert",
    alerts: {},
    screenshots: [],
    retryWhileMissingKeptAlert: false,
    retryAfterPresentSucceeded: false,
    benchmarkResult: null,
    restoreProof: null,
    scans: null,
  };

  let driver = spawnDriver();
  let browser = null;
  let driverStderr = "";
  let passed = false;
  driver.stderr.on("data", (chunk) => {
    driverStderr += chunk.toString();
  });

  try {
    await waitForDriver(`http://${HOST}:${DRIVER_PORT}`);
    browser = await startSession();
    await waitForFile(join(E2E_DATA_DIR, "melomae.db"));
    await browser.waitUntil(
      async () => (await browser.$("h1").getText().catch(() => "")) === "What it does",
      { timeout: 15000, timeoutMsg: "First run step 1 did not appear" },
    );

    // Step 1 -> Step 2 -> Step 3 (benchmark needs the engine).
    await (await browser.$("//button[normalize-space(.)='Continue']")).click();
    await browser.waitUntil(
      async () => (await browser.$("h1").getText().catch(() => "")) === "Where to save",
      { timeout: 10000, timeoutMsg: "Step 2 did not appear" },
    );
    await (await browser.$("#setup-output-folder")).setValue(OUTPUT_DIR);
    await (await browser.$("//button[normalize-space(.)='Continue']")).click();
    await browser.waitUntil(
      async () => (await browser.$("h1").getText().catch(() => "")) === "How fast",
      { timeout: 10000, timeoutMsg: "Step 3 did not appear" },
    );

    const firstAlert = await checkAlertShape(browser, "first-run-benchmark", measurements);
    await browser.waitUntil(
      async () => (await browser.execute(() => (document.activeElement?.textContent ?? "").trim())) === "Get it from Microsoft",
      { timeout: 5000, timeoutMsg: "Focus did not move to Get it from Microsoft" },
    );
    if (!firstAlert.activeInside) {
      throw new Error("Focus is not inside the system runtime alert");
    }
    await browser.setWindowSize(1100, 720);
    await sleep(150);
    await captureAlertSizes(browser, "firstrun-runtime-missing", measurements);

    // Try again while still missing: the alert comes back.
    await (
      await browser.$(
        "//div[@data-testid='system-runtime-alert']//button[normalize-space(.)='Try again']",
      )
    ).click();
    await sleep(500);
    await checkAlertShape(browser, "first-run-retry-still-missing", measurements);
    await browser.waitUntil(
      async () => (await browser.execute(() => (document.activeElement?.textContent ?? "").trim())) === "Get it from Microsoft",
      { timeout: 5000, timeoutMsg: "Focus did not return to Get it from Microsoft" },
    );
    measurements.retryWhileMissingKeptAlert = true;

    // Install in the override: present. Try again succeeds in the same process.
    writeFileSync(STATE_FILE, "present", "utf8");
    await (
      await browser.$(
        "//div[@data-testid='system-runtime-alert']//button[normalize-space(.)='Try again']",
      )
    ).click();
    await browser.waitUntil(
      async () =>
        await browser.execute(() => {
          const text = document.body.innerText;
          return text.includes("4-minute track") && text.includes("min");
        }),
      { timeout: 180000, timeoutMsg: "Benchmark did not finish after the runtime turned present" },
    );
    const alertStillThere = await browser.$("[data-testid='system-runtime-alert']");
    if (await alertStillThere.isExisting()) {
      throw new Error("System runtime alert stayed after the benchmark succeeded");
    }
    measurements.retryAfterPresentSucceeded = true;
    measurements.benchmarkResult = await browser.execute(() => {
      const el = document.querySelector(".setup-bench-results");
      return (el?.textContent ?? "").replace(/\s+/g, " ").trim();
    });

    // Enter the main shell.
    await (await browser.$("//button[normalize-space(.)='Continue']")).click();
    await browser.waitUntil(
      async () => (await browser.$$("nav[aria-label='Primary'] button")).length === 4,
      { timeout: 15000, timeoutMsg: "Main shell did not open after first run" },
    );

    // Scan the fixture folder through the real bridge command.
    const scanResult = await browser.execute(async (roots, outDir) => {
      const invoke = window.__TAURI_INTERNALS__.invoke;
      const transformCb = window.__TAURI_INTERNALS__.transformCallback;
      const events = [];
      return await new Promise((resolveDone) => {
        const onEvent = transformCb((raw) => {
          const event = raw && typeof raw === "object" && "message" in raw ? raw.message : raw;
          if (!event || typeof event !== "object") return;
          events.push(event);
          if (event?.payload?.kind === "scanFinished" || event?.payload?.kind === "failed") {
            invoke("list_triage_items")
              .then((items) => resolveDone({ ok: true, events, items }))
              .catch((err) => resolveDone({ ok: false, error: String(err) }));
          }
        });
        invoke("validate_output_folder", { path: outDir })
          .then(() =>
            invoke("set_settings", {
              patch: { outputFolder: outDir, outputFormat: "flac", restoreDefault: true },
            }),
          )
          .then(() =>
            invoke("start_scan", { roots, onEvent: `__CHANNEL__:${onEvent}` }),
          )
          .catch((err) => resolveDone({ ok: false, error: JSON.stringify(err) }));
      });
    }, [INPUT_DIR], OUTPUT_DIR);
    if (!scanResult.ok) {
      throw new Error(`Scan failed: ${scanResult.error}`);
    }
    measurements.scans = scanResult.items.map((item) => ({
      path: item.path,
      verdict: item.verdict,
      codec: item.codec,
      bitrateKbps: item.bitrateKbps,
    }));
    if (scanResult.items.length !== 1 || scanResult.items[0].verdict !== "restore") {
      throw new Error(`Expected one restore-verdict row, got: ${JSON.stringify(measurements.scans)}`);
    }

    await browser.refresh();
    await browser.waitUntil(
      async () => (await browser.$$(".restore-row")).length >= 1,
      { timeout: 15000, timeoutMsg: "Scanned triage row did not render" },
    );

    // Reset the override to missing: Restore start shows the alert before work.
    writeFileSync(STATE_FILE, "missing", "utf8");
    await browser.setWindowSize(1100, 720);
    await sleep(150);
    const restoreButton = await browser.$(
      "//footer[@aria-label='Batch controls']//button[starts-with(normalize-space(.),'Restore ')]",
    );
    await restoreButton.click();
    await checkAlertShape(browser, "restore-start", measurements);
    await captureAlertSizes(browser, "restore-runtime-missing", measurements);

    // Present again: Try again starts the restore and the job ends done.
    writeFileSync(STATE_FILE, "present", "utf8");
    await (
      await browser.$(
        "//div[@data-testid='system-runtime-alert']//button[normalize-space(.)='Try again']",
      )
    ).click();
    await browser.waitUntil(
      async () => (await browser.$("#heading-queue")).isExisting(),
      { timeout: 15000, timeoutMsg: "Try again on Restore did not open the Queue" },
    );
    await browser.waitUntil(
      async () => {
        const jobs = await browser.execute(() =>
          window.__TAURI_INTERNALS__.invoke("list_jobs"),
        );
        return jobs.length === 1 && jobs[0].state === "done";
      },
      { timeout: 240000, timeoutMsg: "Restore job did not end done after the runtime turned present" },
    );
    const jobs = await browser.execute(() =>
      window.__TAURI_INTERNALS__.invoke("list_jobs"),
    );
    const job = jobs[0];
    if (!job.outputPath || !existsSync(job.outputPath)) {
      throw new Error(`Restore job wrote no output file: ${JSON.stringify(job)}`);
    }
    measurements.restoreProof = {
      jobId: job.id,
      state: job.state,
      outputPath: job.outputPath,
      outputBytes: statSync(job.outputPath).size,
    };
    if (measurements.restoreProof.outputBytes <= 0) {
      throw new Error("Restore output file is empty");
    }

    writeFileSync(REPORT_FILE, `${JSON.stringify(measurements, null, 2)}\n`, "utf8");
    passed = true;
  } finally {
    if (browser) {
      try {
        await browser.deleteSession();
      } catch {
        // Session may already be closed.
      }
    }
    await stopProcessTree(driver);
    if (!passed && driverStderr.trim().length > 0) {
      console.error("tauri-driver stderr:", driverStderr.trim());
    }
    const changedDirs = [];
    for (const { dir, snap } of beforeSnaps) {
      const after = snapshotDirectory(dir);
      if (!mapsEqual(snap, after)) {
        changedDirs.push(dir);
      }
    }
    if (changedDirs.length > 0) {
      console.error(`Real app data folder changed during E2E: ${changedDirs.join(", ")}`);
      if (!process.exitCode) process.exitCode = 1;
    }
    delete process.env.MELOMAE_VC_RUNTIME_STATE_FILE;
    const keepRunDir = process.env.E2E_KEEP_RUN_DIR === "1";
    if (!keepRunDir && existsSync(RUN_DIR)) {
      rmSync(RUN_DIR, { recursive: true, force: true });
    }
    if (!keepRunDir && existsSync(RUN_DIR)) {
      console.error(`Staged run directory still exists: ${RUN_DIR}`);
      if (!process.exitCode) process.exitCode = 1;
    }
  }

  if (process.exitCode === 1) {
    throw new Error("Runtime missing E2E cleanup check failed");
  }
  console.log(`Runtime missing E2E passed. Measurements written to ${REPORT_FILE}`);
}

run().catch((error) => {
  console.error(error);
  process.exit(1);
});
