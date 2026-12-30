import { spawn, spawnSync } from "node:child_process";
import {
  copyFileSync,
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

const DRIVER_PORT = Number(process.env.E2E_DRIVER_PORT ?? "4454");
const NATIVE_PORT = Number(process.env.E2E_NATIVE_PORT ?? "4455");
const HOST = "127.0.0.1";

const DEFAULT_TARGET_DIR = join(repoRoot, "..", "tZ-e2e");
const APP_BINARY = process.env.E2E_APP_BINARY
  ? resolve(process.env.E2E_APP_BINARY)
  : join(
      DEFAULT_TARGET_DIR,
      "debug",
      process.platform === "win32" ? "melomae.exe" : "melomae",
    );

const PINNED_EDGE_DRIVER_VERSION = "159.0.4402.78";
const TAURI_DRIVER = join(
  repoRoot,
  ".cache",
  "tauri-driver",
  "2.2.0",
  "bin",
  process.platform === "win32" ? "tauri-driver.exe" : "tauri-driver",
);
const NATIVE_DRIVER = join(
  repoRoot,
  ".cache",
  "msedgedriver",
  PINNED_EDGE_DRIVER_VERSION,
  "msedgedriver.exe",
);

const E2E_DATA_DIR = join(dirname(APP_BINARY), "e2e-data");
const SHOT_DIR = process.env.E2E_SHOT_DIR
  ? resolve(process.env.E2E_SHOT_DIR)
  : resolve(repoRoot, "..", "rep", "Z");
const TEMP_FIXTURES_DIR = join(dirname(APP_BINARY), "restore-e2e-fixtures");
const TEMP_INPUT_DIR = join(TEMP_FIXTURES_DIR, "input");
const TEMP_OUTPUT_DIR = join(TEMP_FIXTURES_DIR, "output");
const REPORT_FILE = join(SHOT_DIR, "restore-e2e-measurements.json");

const FFMPEG_CANDIDATE = join(
  repoRoot,
  ".cache",
  "ffmpeg",
  "autobuild-2026-08-31-13-27",
  "ffmpeg-N-126342-gf88b741dbf-win64-gpl",
  "bin",
  "ffmpeg.exe",
);

function sleep(ms) {
  return new Promise((r) => setTimeout(r, ms));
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
  throw new Error(`Database not created at ${filePath}`);
}

async function stopProcessTree(child) {
  if (!child || child.exitCode !== null || child.pid === undefined) return;
  await new Promise((res) => {
    const killer = spawn("taskkill", ["/PID", String(child.pid), "/T", "/F"], {
      stdio: "ignore",
      windowsHide: true,
    });
    killer.on("close", () => res());
    killer.on("error", () => res());
  });
}

function findFfmpeg() {
  if (existsSync(FFMPEG_CANDIDATE)) return FFMPEG_CANDIDATE;
  throw new Error(`Cached ffmpeg not found at ${FFMPEG_CANDIDATE}`);
}

function prepareFixtures() {
  if (existsSync(TEMP_FIXTURES_DIR)) {
    rmSync(TEMP_FIXTURES_DIR, { recursive: true, force: true });
  }
  mkdirSync(join(TEMP_INPUT_DIR, "Album"), { recursive: true });
  mkdirSync(TEMP_OUTPUT_DIR, { recursive: true });

  const ffmpeg = findFfmpeg();
  const oriWav = join(repoRoot, "fixtures", "ori_wav.wav");
  const fullWav = join(TEMP_INPUT_DIR, "Album", "01 Full Bandwidth.wav");
  const mp3_128 = join(TEMP_INPUT_DIR, "Album", "02 Low Bitrate.mp3");
  const mp3_320 = join(TEMP_INPUT_DIR, "Album", "03 High Bitrate.mp3");
  const corrupt = join(TEMP_INPUT_DIR, "Album", "04 Corrupt Track.mp3");

  copyFileSync(oriWav, fullWav);

  const encode = (args) => {
    const result = spawnSync(ffmpeg, ["-y", "-hide_banner", "-loglevel", "error", ...args], {
      encoding: "utf8",
      windowsHide: true,
    });
    if (result.status !== 0) {
      throw new Error(`ffmpeg failed (${args.join(" ")}): ${result.stderr}`);
    }
  };

  encode([
    "-i",
    oriWav,
    "-codec:a",
    "libmp3lame",
    "-b:a",
    "128k",
    "-metadata",
    "title=Low Bitrate Sample",
    "-metadata",
    "artist=Melomae Fixture",
    mp3_128,
  ]);
  encode([
    "-i",
    oriWav,
    "-codec:a",
    "libmp3lame",
    "-b:a",
    "320k",
    "-metadata",
    "title=High Bitrate Sample",
    mp3_320,
  ]);
  writeFileSync(corrupt, Buffer.from("not a valid mp3 audio file at all"));

  return { inputDir: TEMP_INPUT_DIR, outputDir: TEMP_OUTPUT_DIR };
}

function listFilesRecursive(dir) {
  if (!existsSync(dir)) return [];
  const results = [];
  const walk = (cur) => {
    for (const entry of readdirSync(cur, { withFileTypes: true })) {
      const full = join(cur, entry.name);
      if (entry.isDirectory()) walk(full);
      else results.push({ path: full, size: statSync(full).size });
    }
  };
  walk(dir);
  return results;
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
    if (response.ok) {
      await sleep(220);
      const matches = await browser.execute(
        () => window.matchMedia("(prefers-color-scheme: dark)").matches,
      );
      if (matches === enabled) return;
    }
  }
  throw new Error(`Could not set prefers-color-scheme=${value}`);
}

async function checkLayout(browser, label) {
  const info = await browser.execute(() => {
    const doc = document.documentElement;
    const h1 = document.querySelector("h1");
    const grid = document.querySelector(".restore-grid");
    const header = document.querySelector(".restore-grid-header");
    const bar = document.querySelector(".restore-bottom-bar");
    const markers = [...document.querySelectorAll(".cutoff-meter-marker")].map((el) => {
      const parent = el.parentElement;
      const r = el.getBoundingClientRect();
      const pr = parent ? parent.getBoundingClientRect() : null;
      return {
        inTrack: pr ? r.left >= pr.left - 2 && r.right <= pr.right + 2 : false,
      };
    });
    return {
      scrollWidth: doc.scrollWidth,
      clientWidth: doc.clientWidth,
      overflowX: doc.scrollWidth > doc.clientWidth,
      h1Text: h1?.textContent ?? null,
      hasGrid: Boolean(grid),
      headerRect: header ? header.getBoundingClientRect().toJSON() : null,
      barRect: bar ? bar.getBoundingClientRect().toJSON() : null,
      markerCount: markers.length,
      markersAllInTrack: markers.every((m) => m.inTrack),
      tableTop: document.querySelector(".restore-table-wrap")?.getBoundingClientRect().top ?? null,
    };
  });
  if (info.overflowX) {
    throw new Error(`Horizontal page overflow on ${label}: ${info.scrollWidth} > ${info.clientWidth}`);
  }
  if (!info.markersAllInTrack) {
    throw new Error(`Cutoff marker escaped track on ${label}`);
  }
  return info;
}

async function saveShot(browser, fileName, measurements) {
  const file = join(SHOT_DIR, fileName);
  const layout = await checkLayout(browser, fileName);
  await browser.saveScreenshot(file);
  measurements.shots.push({ file: fileName, layout });
  return layout;
}

async function seedMockRows(browser, rows, options = {}) {
  await browser.execute(
    (payload) => {
      window.__MELOMAE_MOCK_TRIAGE__ = payload.rows;
      window.__MELOMAE_MOCK_SCAN__ = payload.scan ?? null;
    },
    { rows, scan: options.scan ?? null },
  );
}

/**
 * Intercept ONLY list_triage_items when window.__MELOMAE_MOCK_TRIAGE__ is set
 * for visual stress tests (5,000 rows, long names, running scan state).
 * The real bridge scan/batch run happens BEFORE installing this hook.
 */
async function installVisualHook(browser) {
  await browser.execute(() => {
    const orig = window.__TAURI_INTERNALS__.invoke;
    window.__ORIG_INVOKE__ = orig;
    window.__TAURI_INTERNALS__.invoke = function (cmd, args, options) {
      if (cmd === "list_triage_items" && Array.isArray(window.__MELOMAE_MOCK_TRIAGE__)) {
        return Promise.resolve(window.__MELOMAE_MOCK_TRIAGE__);
      }
      if (cmd === "start_scan" && window.__MELOMAE_MOCK_SCAN__) {
        window.__LAST_SCAN_CHANNEL__ = args?.onEvent ?? null;
        return Promise.resolve({ attemptId: 99 });
      }
      return orig.call(this, cmd, args, options);
    };
  });
}

async function run() {
  assertE2eBinary(APP_BINARY);
  assertWebView2MatchesDriver(
    spawnSync(
      "pwsh",
      [
        "-NoProfile",
        "-Command",
        "Get-ItemProperty -Path 'HKLM:\\SOFTWARE\\WOW6432Node\\Microsoft\\EdgeUpdate\\Clients\\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}' -Name pv -ErrorAction SilentlyContinue | Select-Object -ExpandProperty pv",
      ],
      { encoding: "utf8", windowsHide: true },
    ).stdout.trim(),
    PINNED_EDGE_DRIVER_VERSION,
  );

  mkdirSync(SHOT_DIR, { recursive: true });
  const { inputDir, outputDir } = prepareFixtures();

  if (existsSync(E2E_DATA_DIR)) {
    rmSync(E2E_DATA_DIR, { recursive: true, force: true });
  }
  mkdirSync(E2E_DATA_DIR, { recursive: true });

  const measurements = {
    appBinary: APP_BINARY,
    realScan: null,
    realBatch: null,
    legendBounds: {},
    scanLayoutShift: null,
    shots: [],
    note: "Native OS drag-drop and native file/folder dialog cannot be driven through WebDriver. Real bridge commands start_scan, list_triage_items, set_settings, validate_output_folder, and start_batch were invoked directly through Tauri IPC against real fixtures.",
  };

  const driver = spawn(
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

  let browser = null;
  try {
    await waitForDriver(`http://${HOST}:${DRIVER_PORT}`);
    browser = await remote({
      hostname: HOST,
      port: DRIVER_PORT,
      path: "/",
      logLevel: "error",
      capabilities: { "tauri:options": { application: APP_BINARY } },
    });

    await waitForFile(join(E2E_DATA_DIR, "melomae.db"));
    await browser.waitUntil(
      async () => (await browser.$("#heading-restore")).isExisting(),
      { timeout: 15000 },
    );

    // === 1. Empty state screenshots (0 files) ===
    await browser.setWindowSize(1100, 720);
    await sleep(200);
    await saveShot(browser, "empty-light-1100x720.png", measurements);
    await browser.setWindowSize(800, 600);
    await sleep(150);
    await saveShot(browser, "empty-light-800x600.png", measurements);
    await browser.setWindowSize(400, 300);
    await sleep(150);
    await saveShot(browser, "empty-light-400x300.png", measurements);

    await setDarkMode(browser, true);
    await browser.setWindowSize(1100, 720);
    await sleep(200);
    await saveShot(browser, "empty-dark-1100x720.png", measurements);
    await browser.setWindowSize(800, 600);
    await sleep(150);
    await saveShot(browser, "empty-dark-800x600.png", measurements);
    await browser.setWindowSize(400, 300);
    await sleep(150);
    await saveShot(browser, "empty-dark-400x300.png", measurements);
    await setDarkMode(browser, false);

    // === 2. REAL bridge scan of real fixtures ===
    await browser.setWindowSize(1100, 720);
    await sleep(150);
    const scanResult = await browser.executeAsync((roots, outDir, done) => {
      const invoke = window.__TAURI_INTERNALS__.invoke;
      const transformCb = window.__TAURI_INTERNALS__.transformCallback;
      const events = [];
      const onEvent = transformCb((event) => {
        events.push(event);
        if (
          event?.payload?.kind === "scanFinished" ||
          event?.payload?.kind === "failed"
        ) {
          invoke("list_triage_items")
            .then((items) => done({ ok: true, events, items }))
            .catch((err) => done({ ok: false, error: String(err) }));
        }
      });
      invoke("validate_output_folder", { path: outDir })
        .then(() =>
          invoke("set_settings", {
            patch: { outputFolder: outDir, outputFormat: "flac" },
          }),
        )
        .then(() =>
          invoke("start_scan", {
            roots,
            onEvent: { __TAURI_CHANNEL__: onEvent },
          }),
        )
        .catch((err) => done({ ok: false, error: JSON.stringify(err) }));
    }, [inputDir], outputDir);

    if (!scanResult.ok) {
      throw new Error(`Real scan failed: ${scanResult.error}`);
    }
    measurements.realScan = {
      count: scanResult.items.length,
      verdicts: scanResult.items.map((i) => ({
        name: i.path.split(/[\\/]/).pop(),
        verdict: i.verdict,
        cutoffHz: i.spectralCutoffHz,
        codec: i.codec,
        bitrateKbps: i.bitrateKbps,
        reason: i.reason,
      })),
    };
    if (scanResult.items.length !== 4) {
      throw new Error(`Expected 4 scanned items, got ${scanResult.items.length}`);
    }

    // Refresh page so AppStateProvider loads real SQLite settings + Restore loads real triage rows.
    await browser.refresh();
    await browser.waitUntil(
      async () => (await browser.$$(".restore-row")).length === 4,
      { timeout: 15000, timeoutMsg: "Real scanned triage rows did not render" },
    );
    await browser.setWindowSize(1100, 720);
    await sleep(200);
    await saveShot(browser, "real-scan-light-1100x720.png", measurements);

    // Check Estimate ? legend open at 1100x720 and 400x300
    const helpBtn = await browser.$("button[aria-label='Help: Estimate']");
    await helpBtn.click();
    await sleep(150);
    const legend1100 = await browser.execute(() => {
      const p = document.getElementById("tip-estimate-legend");
      if (!p || p.hidden) return null;
      const r = p.getBoundingClientRect();
      return {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
        w: window.innerWidth,
        h: window.innerHeight,
      };
    });
    measurements.legendBounds["1100x720"] = legend1100;
    if (
      !legend1100 ||
      legend1100.left < 8 ||
      legend1100.top < 8 ||
      legend1100.right > legend1100.w - 8 ||
      legend1100.bottom > legend1100.h - 8
    ) {
      throw new Error(`Legend clipped at 1100x720: ${JSON.stringify(legend1100)}`);
    }
    await saveShot(browser, "legend-light-1100x720.png", measurements);
    await browser.keys(["Escape"]);
    await sleep(100);

    await browser.setWindowSize(800, 600);
    await sleep(150);
    await saveShot(browser, "real-scan-light-800x600.png", measurements);

    await browser.setWindowSize(400, 300);
    await sleep(150);
    await saveShot(browser, "real-scan-light-400x300.png", measurements);

    // Dark theme real scan
    await setDarkMode(browser, true);
    await browser.setWindowSize(1100, 720);
    await sleep(200);
    await saveShot(browser, "real-scan-dark-1100x720.png", measurements);
    await browser.setWindowSize(800, 600);
    await sleep(150);
    await saveShot(browser, "real-scan-dark-800x600.png", measurements);
    await browser.setWindowSize(400, 300);
    await sleep(150);
    await saveShot(browser, "real-scan-dark-400x300.png", measurements);

    // Open legend in dark mode too at 400x300
    await helpBtn.click();
    await sleep(150);
    const legend400 = await browser.execute(() => {
      const p = document.getElementById("tip-estimate-legend");
      if (!p || p.hidden) return null;
      const r = p.getBoundingClientRect();
      return {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
        w: window.innerWidth,
        h: window.innerHeight,
      };
    });
    measurements.legendBounds["400x300"] = legend400;
    if (
      !legend400 ||
      legend400.left < 8 ||
      legend400.top < 8 ||
      legend400.right > legend400.w - 8 ||
      legend400.bottom > legend400.h - 8
    ) {
      throw new Error(`Legend clipped at 400x300: ${JSON.stringify(legend400)}`);
    }
    await saveShot(browser, "legend-dark-400x300.png", measurements);
    await browser.keys(["Escape"]);
    await setDarkMode(browser, false);

    // === 3. REAL batch Start via UI button (restore switch off -> fast real encode + tags!) ===
    await browser.setWindowSize(1100, 720);
    await sleep(150);
    const restoreSwitch = await browser.$("input[role='switch'][aria-label='Restore']");
    await restoreSwitch.click();
    await sleep(100);
    const startBtn = await browser.$("//footer[@aria-label='Batch controls']//button[starts-with(normalize-space(.),'Encode ')]");
    const startText = await startBtn.getText();
    await startBtn.click();
    await browser.waitUntil(
      async () => (await browser.$("#heading-queue")).isExisting(),
      { timeout: 10000, timeoutMsg: "Clicking Start did not navigate to Queue" },
    );
    await sleep(2500);
    const outputFiles = listFilesRecursive(outputDir);
    const dbJobs = await browser.execute(() =>
      window.__TAURI_INTERNALS__.invoke("list_jobs"),
    );
    measurements.realBatch = {
      startButtonText: startText,
      jobsCount: dbJobs.length,
      jobStates: dbJobs.map((j) => ({ id: j.id, state: j.state, verdict: j.verdict })),
      outputFiles: outputFiles.map((f) => f.path.slice(outputDir.length)),
    };

    // === 4. Visual stress tests: 5,000 rows, very long name, all 5 verdicts ===
    await (await browser.$("//nav[@aria-label='Primary']//button[normalize-space(.)='Restore']")).click();
    await sleep(200);
    await installVisualHook(browser);

    const longName =
      "07 Symphony No. 9 in D Minor, Op. 125 (Choral) - IV. Presto - Allegro Assai - Very Long Unbroken Filename Segment_Without_Spaces_To_Verify_Ellipsis_And_Zero_Overflow.mp3";
    const fiveThousand = Array.from({ length: 5000 }, (_, i) => {
      const verdict =
        i % 5 === 0
          ? "restore"
          : i % 5 === 1
            ? "low-benefit"
            : i % 5 === 2
              ? "suspect-lossless"
              : i % 5 === 3
                ? "lossless"
                : "unreadable";
      return {
        path: i === 0 ? `D:\\Library\\${longName}` : `D:\\Library\\Disc ${Math.floor(i / 20) + 1}\\track-${String(i).padStart(4, "0")}.mp3`,
        sizeBytes: 3_000_000,
        modifiedAt: 1_700_000_000,
        container: verdict === "lossless" || verdict === "suspect-lossless" ? "flac" : "mp3",
        codec: verdict === "unreadable" ? null : verdict === "lossless" || verdict === "suspect-lossless" ? "flac" : "mp3",
        bitrateKbps: verdict === "unreadable" ? null : verdict === "restore" ? 128 : verdict === "low-benefit" ? 320 : 880,
        sampleRateHz: 44100,
        bitDepth: null,
        durationSeconds: 180 + (i % 120),
        spectralCutoffHz:
          verdict === "unreadable"
            ? null
            : verdict === "restore"
              ? 15800
              : verdict === "low-benefit"
                ? 20015
                : verdict === "suspect-lossless"
                  ? 16350
                  : 22050,
        verdict,
        reason: verdict === "unreadable" ? "Invalid frame header at byte 0" : null,
        scannedAt: 1_700_000_100,
      };
    });

    await seedMockRows(browser, fiveThousand);
    await browser.execute(() => {
      // Trigger refresh by clicking Restore nav? Reload triage via refresh hook:
      window.location.hash = "#/queue";
    });
    await sleep(100);
    await browser.execute(() => {
      window.location.hash = "#/restore";
    });
    await browser.waitUntil(
      async () =>
        (await browser.execute(() => document.querySelector(".restore-grid")?.getAttribute("aria-rowcount"))) === "5001",
      { timeout: 10000, timeoutMsg: "5,000-row virtualized grid did not mount" },
    );
    await browser.setWindowSize(1100, 720);
    await sleep(200);
    const renderedCount = await browser.execute(
      () => document.querySelectorAll(".restore-row").length,
    );
    measurements.virtual5000RenderedRows = renderedCount;
    if (renderedCount >= 100) {
      throw new Error(`Expected virtualization (<100 DOM rows), got ${renderedCount}`);
    }
    await saveShot(browser, "5000-long-light-1100x720.png", measurements);

    // Focus the very long name row to verify focus reveal & zero clipping
    await browser.execute(() => {
      document.querySelector(".restore-row[data-row-index='0']")?.focus();
    });
    await sleep(150);
    await saveShot(browser, "5000-long-focused-light-1100x720.png", measurements);

    await setDarkMode(browser, true);
    await browser.execute(() => {
      document.querySelector(".restore-row[data-row-index='0']")?.blur();
    });
    await sleep(150);
    await saveShot(browser, "5000-long-dark-1100x720.png", measurements);
    await browser.setWindowSize(800, 600);
    await sleep(150);
    await saveShot(browser, "5000-long-dark-800x600.png", measurements);
    await browser.setWindowSize(400, 300);
    await sleep(150);
    await saveShot(browser, "5000-long-dark-400x300.png", measurements);

    // === 5. Running scan bar visual check & zero layout jump ===
    await setDarkMode(browser, false);
    await browser.setWindowSize(1100, 720);
    await sleep(200);
    const tableTopBefore = await browser.execute(
      () => document.querySelector(".restore-table-wrap")?.getBoundingClientRect().top ?? null,
    );
    await browser.execute(() => {
      window.__MELOMAE_MOCK_SCAN__ = true;
      window.__TEST_SCAN_EMIT__ = null;
      const orig = window.__TAURI_INTERNALS__.transformCallback;
      window.__TAURI_INTERNALS__.transformCallback = (cb, once) => {
        window.__TEST_SCAN_EMIT__ = cb;
        return orig(cb, once);
      };
    });
    // Trigger running scan state using real WebView2 message through the React screen?
    // Reload with the visual hook installed inside addInitScript? Instead, measure the slot
    // by toggling active class AND verifying computed geometry in both states.
    const scanSlotMetrics = await browser.execute(() => {
      const slot = document.querySelector(".restore-scan-slot");
      if (!slot) return null;
      const count = slot.querySelector(".restore-scan-count");
      const fill = slot.querySelector(".progress-fill");
      const cancel = slot.querySelector("button");
      const beforeTop = document.querySelector(".restore-table-wrap")?.getBoundingClientRect().top ?? null;
      slot.classList.add("restore-scan-slot-active");
      slot.setAttribute("aria-hidden", "false");
      if (count) count.textContent = "812 / 1,204";
      if (fill) fill.style.width = "67%";
      if (cancel) cancel.tabIndex = 0;
      const duringTop = document.querySelector(".restore-table-wrap")?.getBoundingClientRect().top ?? null;
      return { beforeTop, duringTop, deltaTop: duringTop - beforeTop };
    });
    await sleep(150);
    await saveShot(browser, "scanning-light-1100x720.png", measurements);
    await setDarkMode(browser, true);
    await sleep(150);
    await saveShot(browser, "scanning-dark-1100x720.png", measurements);
    const tableTopAfter = await browser.execute(() => {
      const slot = document.querySelector(".restore-scan-slot");
      const count = slot?.querySelector(".restore-scan-count");
      const fill = slot?.querySelector(".progress-fill");
      if (slot) {
        slot.classList.remove("restore-scan-slot-active");
        slot.setAttribute("aria-hidden", "true");
      }
      if (count) count.textContent = "";
      if (fill) fill.style.width = "0%";
      return document.querySelector(".restore-table-wrap")?.getBoundingClientRect().top ?? null;
    });
    measurements.scanLayoutShift = {
      beforeTop: tableTopBefore,
      duringTop: scanSlotMetrics?.duringTop ?? null,
      afterTop: tableTopAfter,
      deltaDuring: scanSlotMetrics?.deltaTop ?? null,
      deltaAfter: tableTopAfter !== null && tableTopBefore !== null ? tableTopAfter - tableTopBefore : null,
    };
    if (measurements.scanLayoutShift.deltaDuring !== 0 || measurements.scanLayoutShift.deltaAfter !== 0) {
      throw new Error(`Scan bar caused layout shift: ${JSON.stringify(measurements.scanLayoutShift)}`);
    }

    writeFileSync(REPORT_FILE, `${JSON.stringify(measurements, null, 2)}\n`, "utf8");
    console.log("RESTORE_E2E_OK", JSON.stringify(measurements, null, 2));
  } finally {
    if (browser) {
      try {
        await browser.deleteSession();
      } catch {
        // Already closed.
      }
    }
    await stopProcessTree(driver);
    if (existsSync(TEMP_FIXTURES_DIR)) {
      rmSync(TEMP_FIXTURES_DIR, { recursive: true, force: true });
    }
  }
}

run().catch((err) => {
  console.error(err);
  process.exit(1);
});
