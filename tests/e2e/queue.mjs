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

const DRIVER_PORT = Number(process.env.E2E_DRIVER_PORT ?? "4446");
const NATIVE_PORT = Number(process.env.E2E_NATIVE_PORT ?? "4447");
const HOST = "127.0.0.1";
const APP_ID = "io.github.whitelicorice.melomae";
const PINNED_EDGE_DRIVER_VERSION = "159.0.4402.78";

const TARGET_DIR = process.env.E2E_TARGET_DIR
  ? resolve(process.env.E2E_TARGET_DIR)
  : join(repoRoot, "target-e2e");
const APP_BINARY = process.env.E2E_APP_BINARY
  ? resolve(process.env.E2E_APP_BINARY)
  : join(TARGET_DIR, "debug", process.platform === "win32" ? "melomae.exe" : "melomae");

const TAURI_DRIVER =
  process.env.E2E_TAURI_DRIVER ??
  join(repoRoot, ".cache", "tauri-driver", "2.2.0", "bin", "tauri-driver.exe");
const NATIVE_DRIVER =
  process.env.E2E_NATIVE_DRIVER ??
  join(repoRoot, ".cache", "msedgedriver", PINNED_EDGE_DRIVER_VERSION, "msedgedriver.exe");

const E2E_DATA_DIR = join(dirname(APP_BINARY), "e2e-data");
const SHOT_DIR = process.env.E2E_SHOT_DIR
  ? resolve(process.env.E2E_SHOT_DIR)
  : join(repoRoot, "test-results", "queue-e2e");
const WORK_DIR = join(TARGET_DIR, "queue-e2e-work");
const REPORT_FILE = join(SHOT_DIR, "queue-e2e-measurements.json");

const SIZES = [
  { name: "1100x720", width: 1100, height: 720 },
  { name: "800x600", width: 800, height: 600 },
  { name: "800x600-200pct", width: 400, height: 300 },
];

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
    const sample = Math.round(Math.sin((2 * Math.PI * 440 * i) / sampleRate) * 12000);
    for (let c = 0; c < channels; c++) {
      buf.writeInt16LE(sample, 44 + (i * channels + c) * 2);
    }
  }
  writeFileSync(filePath, buf);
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
  return [join(home, ".local", "share", APP_ID), join(home, ".cache", APP_ID)];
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

async function waitForFile(filePath, timeoutMs = 15000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (existsSync(filePath)) return;
    await sleep(150);
  }
  throw new Error(`Missing DB file: ${filePath}`);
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
    child.kill("SIGTERM");
  }
}

async function setColorScheme(browser, value) {
  for (const endpoint of ["ms/cdp/execute", "goog/cdp/execute"]) {
    const res = await fetch(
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
    if (res.ok) {
      await sleep(200);
      return true;
    }
  }
  return false;
}

async function navToQueue(browser) {
  const btn = await browser.$("//nav[@aria-label='Primary']//button[normalize-space(.)='Queue']");
  await btn.click();
  await browser.waitUntil(
    async () => (await browser.$("#heading-queue")).isDisplayed(),
    { timeout: 10000 },
  );
  await sleep(150);
}

async function captureMatrix(browser, label, measurements) {
  for (const theme of ["light", "dark"]) {
    const ok = await setColorScheme(browser, theme);
    if (!ok) throw new Error(`Failed to set color scheme ${theme}`);
    for (const size of SIZES) {
      await browser.setWindowSize(size.width, size.height);
      await sleep(200);
      const layout = await browser.execute(() => ({
        scrollWidth: document.documentElement.scrollWidth,
        clientWidth: document.documentElement.clientWidth,
        virtualRows: document.querySelectorAll("[data-virtual-job]").length,
      }));
      if (layout.scrollWidth > layout.clientWidth) {
        throw new Error(
          `Horizontal overflow in queue-${label}-${theme}-${size.name}: ${layout.scrollWidth} > ${layout.clientWidth}`,
        );
      }
      const file = join(SHOT_DIR, `queue-${label}-${theme}-${size.name}.png`);
      await browser.saveScreenshot(file);
      measurements.screenshots.push({ label, theme, size: size.name, layout, file });
    }
  }
  await setColorScheme(browser, "light");
}

function seedDb(dbPath, mode) {
  const script = `
import sqlite3, sys
conn = sqlite3.connect(sys.argv[1])
cur = conn.cursor()
cur.execute("DELETE FROM jobs")
cur.execute("DELETE FROM triage_items")
mode = sys.argv[2]
if mode == "one":
    cur.execute(
        "INSERT INTO jobs (id, input_path, output_path, restore_enabled, state, error, created_at, verdict, settings, provenance) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        (1, r"D:\\Music\\A Very Long Album Name\\01 - A Very Long Track Title With Extra Words That Must Truncate Cleanly Without Pushing Any Control Off Screen At Narrow Widths Or Two Hundred Percent Zoom.mp3", r"D:\\Out\\track.flac", 1, "restoring", None, 1700000000, "restore", "chunk=20/1/1", None),
    )
    cur.execute(
        "INSERT INTO triage_items (path, size_bytes, modified_at, container, codec, bitrate_kbps, sample_rate_hz, bit_depth, duration_seconds, spectral_cutoff_hz, verdict, reason, scanned_at, analysis_version) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        (r"D:\\Music\\A Very Long Album Name\\01 - A Very Long Track Title With Extra Words That Must Truncate Cleanly Without Pushing Any Control Off Screen At Narrow Widths Or Two Hundred Percent Zoom.mp3", 4000000, 1, "mp3", "mp3", 128, 44100, None, 240.0, 15800.0, "restore", None, 1, 1),
    )
elif mode == "mixed":
    long_name = r"D:\\Music\\VeryLongFolderNameThatGoesOnAndOn\\01_An_Extremely_Long_Audio_File_Name_To_Verify_Ellipsis_And_Zero_Horizontal_Overflow_In_Queue_At_800x600_And_200_Percent_Zoom.mp3"
    long_err = "decode error: symphonia::core::errors::Error::DecodeError: invalid MPEG audio frame header at byte offset 0x0048A21F while reading D:\\\\Music\\\\broken_track_with_a_very_long_diagnostic_message_that_must_wrap_cleanly_inside_details_disclosure_and_never_leak_to_main_row.mp3\\nstack: melomae_core::decode::mp3::read_frame line 142"
    cur.executemany(
        "INSERT INTO jobs (id, input_path, output_path, restore_enabled, state, error, created_at, verdict, settings, provenance) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        [
            (1, r"D:\\Music\\Active Track.mp3", r"D:\\Out\\Active Track.flac", 1, "restoring", None, 1700000001, "restore", "chunk=20/1/1", None),
            (2, long_name, r"D:\\Out\\long.flac", 1, "queued", None, 1700000002, "restore", None, None),
            (3, r"D:\\Music\\Finished Song.mp3", r"D:\\Out\\Finished Song.flac", 1, "done", None, 1700000003, "low-benefit", "chunk=20/1/1", "melomae=0.1.0 model=apollo sha256=abc device=cpu chunk=20/1/1 date=2026-12-30T00:00:00Z"),
            (4, r"D:\\Music\\Broken Track.mp3", None, 1, "failed", long_err, 1700000004, "restore", None, None),
            (5, r"D:\\Music\\Cancelled Track.mp3", None, 1, "cancelled", None, 1700000005, "suspect-lossless", None, None),
        ],
    )
elif mode == "500":
    rows = []
    for i in range(1, 501):
        state = "restoring" if i == 1 else ("failed" if i == 3 else ("done" if i == 2 else "queued"))
        err = "decode error: symphonia malformed packet" if i == 3 else None
        rows.append((i, f"D:\\\\Music\\\\track-{i:03d}.mp3", f"D:\\\\Out\\\\track-{i:03d}.flac", 1, state, err, 1700000000 + i, "restore", None, None))
    cur.executemany(
        "INSERT INTO jobs (id, input_path, output_path, restore_enabled, state, error, created_at, verdict, settings, provenance) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        rows,
    )
conn.commit()
conn.close()
`;
  const res = spawnSync("python", ["-c", script, dbPath, mode], {
    encoding: "utf8",
    windowsHide: true,
  });
  if (res.status !== 0) {
    throw new Error(`seedDb(${mode}) failed: ${res.stderr}`);
  }
}

function spawnDriver() {
  return spawn(
    TAURI_DRIVER,
    [
      "--port",
      String(DRIVER_PORT),
      "--native-port",
      String(NATIVE_PORT),
      "--native-driver",
      NATIVE_DRIVER,
    ],
    { stdio: ["ignore", "pipe", "pipe"], windowsHide: true },
  );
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

async function run() {
  assertE2eBinary(APP_BINARY);
  if (!existsSync(TAURI_DRIVER)) throw new Error(`Missing tauri-driver: ${TAURI_DRIVER}`);
  if (!existsSync(NATIVE_DRIVER)) throw new Error(`Missing msedgedriver: ${NATIVE_DRIVER}`);
  assertWebView2MatchesDriver(readInstalledWebView2Version(), PINNED_EDGE_DRIVER_VERSION);

  mkdirSync(SHOT_DIR, { recursive: true });
  const realDirs = realAppDataDirs();
  const beforeReal = realDirs.map((dir) => ({ dir, snap: snapshotDirectory(dir) }));

  if (existsSync(E2E_DATA_DIR)) rmSync(E2E_DATA_DIR, { recursive: true, force: true });
  mkdirSync(E2E_DATA_DIR, { recursive: true });
  if (existsSync(WORK_DIR)) rmSync(WORK_DIR, { recursive: true, force: true });
  const inDir = join(WORK_DIR, "in");
  const outDir = join(WORK_DIR, "out");
  const cancelInDir = join(WORK_DIR, "in-cancel");
  const cancelOutDir = join(WORK_DIR, "out-cancel");
  for (const d of [inDir, outDir, cancelInDir, cancelOutDir]) mkdirSync(d, { recursive: true });

  // Short WAVs for completed restore-off batch
  for (let i = 1; i <= 3; i++) {
    writeSineWav(join(inDir, `short-${i}.wav`), 0.5);
  }
  // Longer WAVs for single Cancel + Cancel all test (Opus encode gives plenty of time to click)
  for (let i = 1; i <= 3; i++) {
    writeSineWav(join(cancelInDir, `long-${i}.wav`), 120);
  }

  const measurements = {
    appBinary: APP_BINARY,
    e2eDataDir: E2E_DATA_DIR,
    restoreOffBatch: null,
    cancelAllTest: null,
    screenshots: [],
    virtual500RowsRendered: null,
  };

  let driver = spawnDriver();
  let browser = null;
  let driverStderr = "";
  driver.stderr.on("data", (chunk) => {
    driverStderr += chunk.toString();
  });

  try {
    await waitForDriver(`http://${HOST}:${DRIVER_PORT}`);
    browser = await startSession();
    const dbPath = join(E2E_DATA_DIR, "melomae.db");
    await waitForFile(dbPath);
    await browser.waitUntil(
      async () => (await browser.$$("nav[aria-label='Primary'] button")).length === 4,
      { timeout: 15000 },
    );

    // 1. Empty state matrix (0 jobs)
    await navToQueue(browser);
    const emptyText = await browser.$(".queue-empty").getText();
    if (!emptyText.includes("No jobs")) {
      throw new Error(`Expected 'No jobs' empty state, got: ${emptyText}`);
    }
    await captureMatrix(browser, "empty", measurements);

    // 2. Real restore-off batch (3 short WAVs -> FLAC, no model needed)
    await browser.execute(
      async (folder, rootDir, files) => {
        await window.__TAURI_INTERNALS__.invoke("set_settings", {
          patch: { outputFolder: folder, outputFormat: "flac" },
        });
        const id = window.__TAURI_INTERNALS__.transformCallback(() => {});
        await window.__TAURI_INTERNALS__.invoke("start_batch", {
          items: files.map((inputPath) => ({
            inputRoot: rootDir,
            inputPath,
            restoreEnabled: false,
          })),
          onEvent: `__CHANNEL__:${id}`,
        });
      },
      outDir,
      inDir,
      [1, 2, 3].map((i) => join(inDir, `short-${i}.wav`)),
    );
    await browser.waitUntil(
      async () => {
        const jobs = await browser.execute(async () =>
          window.__TAURI_INTERNALS__.invoke("list_jobs"),
        );
        return jobs.length === 3 && jobs.every((j) => j.state === "done");
      },
      { timeout: 30000, timeoutMsg: "Restore-off batch did not finish" },
    );
    await browser.refresh();
    await waitForFile(dbPath);
    await navToQueue(browser);
    const outFiles = listFilesRecursive(outDir);
    measurements.restoreOffBatch = { outFilesCount: outFiles.length, outFiles };
    if (outFiles.length !== 3) {
      throw new Error(`Expected 3 output files, got ${outFiles.length}: ${outFiles.join(", ")}`);
    }

    // 3. Real single Cancel + "Cancel all" on 3 long WAVs -> Opus, assert 0 output files left
    await browser.execute(
      async (folder, rootDir, files) => {
        await window.__TAURI_INTERNALS__.invoke("set_settings", {
          patch: { outputFolder: folder, outputFormat: "opus" },
        });
        const id = window.__TAURI_INTERNALS__.transformCallback(() => {});
        await window.__TAURI_INTERNALS__.invoke("start_batch", {
          items: files.map((inputPath) => ({
            inputRoot: rootDir,
            inputPath,
            restoreEnabled: false,
          })),
          onEvent: `__CHANNEL__:${id}`,
        });
      },
      cancelOutDir,
      cancelInDir,
      [1, 2, 3].map((i) => join(cancelInDir, `long-${i}.wav`)),
    );
    await browser.refresh();
    await navToQueue(browser);
    const firstCancel = await browser.$(".queue-active-card button.btn-danger");
    await firstCancel.waitForClickable({ timeout: 10000 });
    await firstCancel.click();
    await browser.waitUntil(
      async () => {
        const jobs = await browser.execute(async () =>
          window.__TAURI_INTERNALS__.invoke("list_jobs"),
        );
        return jobs.slice(-3).some((j) => j.state === "cancelled");
      },
      { timeout: 15000, timeoutMsg: "Single job Cancel did not cancel the active job" },
    );

    const cancelAllBtn = await browser.$("//button[normalize-space(.)='Cancel all']");
    await cancelAllBtn.waitForEnabled({ timeout: 10000 });
    await cancelAllBtn.click();
    const confirmDialog = await browser.$("[role='dialog']");
    await confirmDialog.waitForDisplayed({ timeout: 5000 });
    const confirmBtn = await confirmDialog.$("//button[normalize-space(.)='Cancel all']");
    await confirmBtn.click();
    await browser.waitUntil(
      async () => {
        const jobs = await browser.execute(async () =>
          window.__TAURI_INTERNALS__.invoke("list_jobs"),
        );
        const batchJobs = jobs.slice(-3);
        return batchJobs.length === 3 && batchJobs.every((j) => j.state === "cancelled");
      },
      { timeout: 30000, timeoutMsg: "Cancel all did not cancel all 3 jobs" },
    );
    await sleep(300);
    const cancelOutFiles = listFilesRecursive(cancelOutDir);
    measurements.cancelAllTest = { outFilesCount: cancelOutFiles.length, outFiles: cancelOutFiles };
    if (cancelOutFiles.length !== 0) {
      throw new Error(`Expected 0 output files after Cancel all, got: ${cancelOutFiles.join(", ")}`);
    }

    // 4. Visual matrices for 1 job (long name), mixed (first look + long error), and 500 jobs
    await browser.deleteSession();
    browser = null;
    await stopProcessTree(driver);
    driver = null;

    for (const mode of ["mixed", "one", "500"]) {
      seedDb(dbPath, mode);
      driver = spawnDriver();
      await waitForDriver(`http://${HOST}:${DRIVER_PORT}`);
      browser = await startSession();
      await browser.waitUntil(
        async () => (await browser.$$("nav[aria-label='Primary'] button")).length === 4,
        { timeout: 15000 },
      );
      await navToQueue(browser);
      await sleep(250);
      if (mode === "500") {
        const count = await browser.execute(
          () => document.querySelectorAll("[data-virtual-job]").length,
        );
        measurements.virtual500RowsRendered = count;
        if (count === 0 || count >= 50) {
          throw new Error(`Expected virtualized 500-job row count in 1..49, got ${count}`);
        }
      }
      if (mode === "mixed") {
        // Also capture Details disclosure opened on the long error row
        await browser.setWindowSize(1100, 720);
        await sleep(150);
        const summary = await browser.$("details.disclosure > summary");
        await summary.click();
        await sleep(150);
        await browser.saveScreenshot(join(SHOT_DIR, "queue-mixed-error-open-light-1100x720.png"));
        await summary.click();
        await sleep(100);
      }
      await captureMatrix(browser, mode, measurements);
      await browser.deleteSession();
      browser = null;
      await stopProcessTree(driver);
      driver = null;
    }

    writeFileSync(REPORT_FILE, `${JSON.stringify(measurements, null, 2)}\n`, "utf8");
  } finally {
    if (browser) {
      try {
        await browser.deleteSession();
      } catch {
        // Already closed.
      }
    }
    await stopProcessTree(driver);
    if (existsSync(WORK_DIR)) {
      rmSync(WORK_DIR, { recursive: true, force: true });
    }
    if (driverStderr.trim().length > 0 && !existsSync(REPORT_FILE)) {
      console.error("tauri-driver stderr:", driverStderr.trim());
    }
  }

  for (const { dir, snap } of beforeReal) {
    const after = snapshotDirectory(dir);
    if (!mapsEqual(snap, after)) {
      throw new Error(`Real app data changed during queue E2E: ${dir}`);
    }
  }

  console.log(`Queue E2E passed. Measurements written to ${REPORT_FILE}`);
}

run().catch((error) => {
  console.error(error);
  process.exit(1);
});
