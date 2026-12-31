import { spawn, spawnSync } from "node:child_process";
import { createServer } from "node:http";
import {
  existsSync,
  mkdirSync,
  readFileSync,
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

const BASE_DRIVER_PORT = Number(process.env.E2E_DRIVER_PORT ?? "4456");
const BASE_NATIVE_PORT = Number(process.env.E2E_NATIVE_PORT ?? "4457");
let DRIVER_PORT = BASE_DRIVER_PORT;
let NATIVE_PORT = BASE_NATIVE_PORT;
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
const WORK_DIR = join(TARGET_DIR, "compare-e2e-work");
const SHOT_DIR = process.env.E2E_SHOT_DIR
  ? resolve(process.env.E2E_SHOT_DIR)
  : resolve(runRoot, ".claygo", "rep");
const REPORT_FILE = join(SHOT_DIR, "PC-compare-e2e-measurements.json");

const SIZES = [
  { name: "1100x720", width: 1100, height: 720 },
  { name: "800x600", width: 800, height: 600 },
  { name: "400x300", width: 400, height: 300 },
];

function sleep(ms) {
  return new Promise((resolvePromise) => setTimeout(resolvePromise, ms));
}

function writeSilentWav(filePath, seconds = 12, sampleRate = 44100, channels = 2) {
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
  // Data stays all zeros so no audible sound can ever play.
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
  if (process.platform !== "win32") {
    const home = process.env.HOME ?? "";
    return [join(home, ".local", "share", APP_ID), join(home, ".cache", APP_ID)];
  }
  return [
    process.env.APPDATA ? join(process.env.APPDATA, APP_ID) : null,
    process.env.LOCALAPPDATA ? join(process.env.LOCALAPPDATA, APP_ID) : null,
  ].filter(Boolean);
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
    if (res.ok) {
      return true;
    }
  }
  return false;
}

async function setEmulatedMedia(browser, port, features) {
  const ok = await cdpExecute(browser, port, "Emulation.setEmulatedMedia", { features });
  if (ok) await sleep(180);
  return ok;
}

async function setCssViewport(browser, port, width, height) {
  await cdpExecute(browser, port, "Emulation.setDeviceMetricsOverride", {
    width,
    height,
    deviceScaleFactor: 1,
    mobile: false,
  });
  await sleep(180);
}

async function markSetupComplete(browser) {
  await browser.waitUntil(
    async () =>
      browser.execute(() => typeof window.__TAURI_INTERNALS__?.invoke === "function"),
    { timeout: 15000, timeoutMsg: "Tauri invoke did not initialize" },
  );
  await browser.execute(async () => {
    for (const step of ["caveat", "outputFolder", "benchmark"]) {
      await window.__TAURI_INTERNALS__.invoke("complete_setup_step", { step });
    }
  });
  await browser.refresh();
  await browser.waitUntil(
    async () => (await browser.$$("nav[aria-label='Primary'] button")).length === 4,
    { timeout: 15000 },
  );
}

function seedCompareDb(dbPath, inWav, outWav, encodeOnlyWav, encodeOnlyOutWav) {
  const script = `
import hashlib, sqlite3, sys
db_path, in_wav, out_wav, enc_in, enc_out = sys.argv[1:6]
with open(in_wav, "rb") as f:
    in_hash = hashlib.sha256(f.read()).hexdigest()
conn = sqlite3.connect(db_path)
cur = conn.cursor()
cur.execute("DELETE FROM jobs")
cur.execute("DELETE FROM history")
cur.execute(
    "INSERT INTO jobs (id, input_path, output_path, restore_enabled, state, error, created_at, verdict, settings, provenance) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    (101, in_wav, out_wav, 1, "done", None, 1798588800, "restore", "chunk=20/1/1", "melomae=0.1.0 model=apollo sha256=abc device=gpu chunk=20/1/1 date=2026-12-30T00:00:00Z"),
)
cur.execute(
    "INSERT INTO jobs (id, input_path, output_path, restore_enabled, state, error, created_at, verdict, settings, provenance) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    (102, enc_in, enc_out, 0, "done", None, 1798588801, "lossless", None, "melomae=0.1.0 model=none sha256=none device=cpu chunk=0/0/0 date=2026-12-30T00:00:00Z"),
)
cur.execute(
    "INSERT INTO history (input_path, input_sha256, output_path, verdict, settings, provenance, result, recorded_at, restore_ran, device) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    (in_wav, in_hash, out_wav, "restore", "chunk=20/1/1", "melomae=0.1.0 model=apollo sha256=abc device=gpu chunk=20/1/1 date=2026-12-30T00:00:00Z", "restored", 1798588800, 1, "gpu"),
)
conn.commit()
conn.close()
`;
  const res = spawnSync(
    "python",
    ["-c", script, dbPath, inWav, outWav, encodeOnlyWav, encodeOnlyOutWav],
    { encoding: "utf8", windowsHide: true },
  );
  if (res.status !== 0) {
    throw new Error(`seedCompareDb failed: ${res.stderr}`);
  }
}

function spawnDriver() {
  DRIVER_PORT = BASE_DRIVER_PORT + driverLaunchCount * 2;
  NATIVE_PORT = BASE_NATIVE_PORT + driverLaunchCount * 2;
  driverLaunchCount += 1;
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

async function runReplayScreenshots(measurements) {
  const distDir = join(repoRoot, "dist");
  const indexHtml = readFileSync(join(distDir, "index.html"), "utf8");
  const mimeFor = (p) =>
    p.endsWith(".js")
      ? "application/javascript; charset=utf-8"
      : p.endsWith(".css")
        ? "text/css; charset=utf-8"
        : p.endsWith(".svg")
          ? "image/svg+xml"
          : "application/octet-stream";

  const makeReplayScript = (scene) => {
    const isLong = scene === "long-name";
    const fileName = isLong
      ? "01 - A Very Long Track Title With Extra Words That Must Truncate Cleanly Without Horizontal Overflow.mp3"
      : "Midnight Song.mp3";
    const inputPath = `D:\\Music\\Album\\${fileName}`;
    const outputPath = `D:\\Out\\Album\\${fileName.replace(/\.mp3$/, ".flac")}`;
    return `
<script>
(() => {
  const scene = ${JSON.stringify(scene)};
  const fileName = ${JSON.stringify(fileName)};
  const inputPath = ${JSON.stringify(inputPath)};
  const outputPath = ${JSON.stringify(outputPath)};
  const cbs = new Map();
  let nextCbId = 1;
  const emitCompare = (rawChannel, event) => {
    if (rawChannel && typeof rawChannel.onmessage === "function") {
      rawChannel.onmessage(event);
      return;
    }
    const s = rawChannel && typeof rawChannel.toJSON === "function" ? rawChannel.toJSON() : String(rawChannel ?? "");
    const m = /^__CHANNEL__:(\\d+)$/.exec(s);
    const cb = m ? cbs.get(Number(m[1])) : null;
    if (cb) cb({ index: 0, message: event });
  };
  const baseState = {
    sessionId: 1,
    playing: false,
    ended: false,
    positionMs: 83000,
    lengthMs: 225000,
    version: "b",
    volumeMatching: true,
    gainADb: 0,
    gainBDb: -3.2,
    loudnessADb: -14.0,
    loudnessBDb: -10.8,
    device: { state: "ready", sampleRateHz: 44100, channels: 2, sampleFormat: "f32" }
  };
  window.sessionStorage.setItem("melomae.compare.session", JSON.stringify({
    origin: "queue",
    source: { kind: "job", job_id: 7 },
    meta: {
      fileName,
      outputFormat: "FLAC",
      device: "GPU",
      recordedAt: 1798588800,
      inputPath,
      outputPath
    }
  }));
  window.__TAURI_INTERNALS__ = {
    transformCallback(cb) {
      const id = nextCbId++;
      cbs.set(id, cb);
      return id;
    },
    unregisterCallback(id) {
      cbs.delete(id);
    },
    convertFileSrc(path) {
      return path;
    },
    async invoke(cmd, args) {
      if (cmd === "get_setup") {
        return { completedSteps: ["caveat", "outputFolder", "benchmark"], benchmark: null };
      }
      if (cmd === "get_app_state") {
        return {
          processStartId: 100,
          recovery: null,
          recoveryPending: false,
          pendingJobs: [],
          running: [],
          settings: { outputFolder: "D:\\\\Out", outputFormat: "flac", restoreDefault: true, device: "auto", volumeMatching: true, invalidKeys: [] },
          device: { configured: "auto", gpuAvailable: true, nvidiaGpu: true },
          model: { state: "ready", path: "apollo.onnx", expectedSha256: "pin", actualSha256: "pin" },
          cuda: { consent: "accepted", agreements: [], otherComponents: [], installed: true, libDir: "C:\\\\cuda" }
        };
      }
      if (cmd === "list_jobs" || cmd === "list_triage_items") return [];
      if (cmd === "attach_compare") {
        setTimeout(() => {
          if (scene === "loading") {
            emitCompare(args?.onEvent, { kind: "loading", sessionId: 1, stage: "decoding_output" });
          } else if (scene === "failed") {
            emitCompare(args?.onEvent, {
              kind: "failed",
              sessionId: 1,
              error: {
                code: "compare_decode_failed",
                message: "Melomae cannot read one of those files. Open the file in another player to check it.",
                detail: "decode failed on " + fileName
              }
            });
          } else if (scene === "too-long") {
            emitCompare(args?.onEvent, {
              kind: "failed",
              sessionId: 1,
              error: {
                code: "compare_too_long",
                message: "That recording is too long to compare here. The longest compare is about 50 minutes.",
                detail: "pair exceeds budget"
              }
            });
          } else if (scene === "no-device") {
            emitCompare(args?.onEvent, {
              kind: "state",
              state: { ...baseState, device: { state: "unavailable", sampleRateHz: null, channels: null, sampleFormat: null } }
            });
          } else if (scene === "device-lost") {
            emitCompare(args?.onEvent, {
              kind: "state",
              state: { ...baseState, device: { state: "error", sampleRateHz: null, channels: null, sampleFormat: null } }
            });
          } else if (scene === "replaced") {
            emitCompare(args?.onEvent, { kind: "closed", sessionId: 1, reason: "replaced" });
          } else {
            emitCompare(args?.onEvent, { kind: "state", state: baseState });
          }
        }, 40);
        return 1;
      }
      if (cmd === "close_compare") return null;
      return baseState;
    }
  };
})();
</script>`;
  };

  const scenes = [
    { name: "ready", sizes: SIZES, themes: ["light", "dark"] },
    { name: "long-name", sizes: SIZES, themes: ["light"] },
    { name: "loading", sizes: [{ name: "1100x720", width: 1100, height: 720 }], themes: ["light"] },
    { name: "failed", sizes: [{ name: "1100x720", width: 1100, height: 720 }], themes: ["light"] },
    { name: "too-long", sizes: [{ name: "1100x720", width: 1100, height: 720 }], themes: ["light"] },
    { name: "no-device", sizes: [{ name: "1100x720", width: 1100, height: 720 }], themes: ["light"] },
    { name: "device-lost", sizes: [{ name: "1100x720", width: 1100, height: 720 }], themes: ["light"] },
    { name: "replaced", sizes: [{ name: "1100x720", width: 1100, height: 720 }], themes: ["light"] },
  ];

  for (const scene of scenes) {
    const server = createServer((req, res) => {
      const reqPath = (req.url ?? "/").split("?")[0];
      if (reqPath === "/" || reqPath === "/index.html") {
        const html = indexHtml.replace("</head>", `${makeReplayScript(scene.name)}</head>`);
        res.writeHead(200, { "content-type": "text/html; charset=utf-8" });
        res.end(html);
        return;
      }
      const filePath = join(distDir, reqPath.replace(/^\/+/, ""));
      if (existsSync(filePath)) {
        res.writeHead(200, { "content-type": mimeFor(filePath) });
        res.end(readFileSync(filePath));
        return;
      }
      res.writeHead(404);
      res.end("not found");
    });
    await new Promise((resolvePromise) => server.listen(0, HOST, resolvePromise));
    const { port } = server.address();

    const edgePort = BASE_DRIVER_PORT + driverLaunchCount * 2;
    driverLaunchCount += 1;
    const edgeDriver = spawn(NATIVE_DRIVER, [`--port=${edgePort}`], {
      stdio: ["ignore", "pipe", "pipe"],
      windowsHide: true,
    });
    await waitForDriver(`http://${HOST}:${edgePort}`);
    const edgeBrowser = await remote({
      hostname: HOST,
      port: edgePort,
      path: "/",
      logLevel: "error",
      capabilities: {
        browserName: "MicrosoftEdge",
        "ms:edgeOptions": {
          args: ["--headless=new", "--disable-gpu", "--window-size=1100,720"],
        },
      },
    });
    try {
      await edgeBrowser.setWindowSize(1100, 720);
      await edgeBrowser.url(`http://${HOST}:${port}/#/compare`);
      if (scene.name === "loading") {
        await sleep(1300);
        await edgeBrowser.waitUntil(
          async () => (await edgeBrowser.$("[role='progressbar']")).isDisplayed(),
          { timeout: 5000 },
        );
      } else {
        await edgeBrowser.waitUntil(
          async () => (await edgeBrowser.$("#heading-compare")).isDisplayed(),
          { timeout: 10000 },
        );
        await sleep(250);
      }

      for (const theme of scene.themes) {
        await setEmulatedMedia(edgeBrowser, edgePort, [
          { name: "prefers-color-scheme", value: theme },
        ]);
        for (const size of scene.sizes) {
          await setCssViewport(edgeBrowser, edgePort, size.width, size.height);
          const layout = await edgeBrowser.execute(() => ({
            scrollWidth: document.documentElement.scrollWidth,
            clientWidth: document.documentElement.clientWidth,
            bodyTextLen: (document.body.textContent ?? "").trim().length,
          }));
          if (layout.scrollWidth > layout.clientWidth) {
            throw new Error(
              `Horizontal overflow in PC-compare-${scene.name}-${theme}-${size.name}: ${layout.scrollWidth} > ${layout.clientWidth}`,
            );
          }
          const file = join(SHOT_DIR, `PC-compare-${scene.name}-${theme}-${size.name}.png`);
          await edgeBrowser.saveScreenshot(file);
          measurements.replayScreenshots.push({
            scene: scene.name,
            theme,
            size: size.name,
            layout,
            file,
          });
        }
      }

      if (scene.name === "ready") {
        // Tooltip open screenshot.
        await setEmulatedMedia(edgeBrowser, edgePort, [
          { name: "prefers-color-scheme", value: "light" },
        ]);
        await setCssViewport(edgeBrowser, edgePort, 1100, 720);
        const tipBtn = await edgeBrowser.$("button[aria-label='Help: Generated detail']");
        await tipBtn.click();
        await sleep(150);
        const tipFile = join(SHOT_DIR, "PC-compare-tooltip-light-1100x720.png");
        await edgeBrowser.saveScreenshot(tipFile);
        measurements.replayScreenshots.push({
          scene: "tooltip",
          theme: "light",
          size: "1100x720",
          file: tipFile,
        });
        await tipBtn.click();

        // Paths disclosure open screenshot.
        const pathsSummary = await edgeBrowser.$(".compare-paths summary");
        await pathsSummary.click();
        await sleep(150);
        const pathsFile = join(SHOT_DIR, "PC-compare-paths-open-light-1100x720.png");
        await edgeBrowser.saveScreenshot(pathsFile);
        measurements.replayScreenshots.push({
          scene: "paths-open",
          theme: "light",
          size: "1100x720",
          file: pathsFile,
        });
        await pathsSummary.click();

        // Forced colors screenshot.
        await setEmulatedMedia(edgeBrowser, edgePort, [
          { name: "forced-colors", value: "active" },
        ]);
        const fcFile = join(SHOT_DIR, "PC-compare-forced-colors-1100x720.png");
        await edgeBrowser.saveScreenshot(fcFile);
        measurements.replayScreenshots.push({
          scene: "forced-colors",
          theme: "forced-colors",
          size: "1100x720",
          file: fcFile,
        });
      }
    } finally {
      server.close();
      try {
        await edgeBrowser.deleteSession();
      } catch {
        // Already closed.
      }
      await stopProcessTree(edgeDriver);
    }
  }
}

async function runNativeAppTest(measurements) {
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

  const inWav = join(WORK_DIR, "silent-source.wav");
  const outWav = join(WORK_DIR, "silent-restored.wav");
  const encInWav = join(WORK_DIR, "encode-only.wav");
  const encOutWav = join(WORK_DIR, "encode-only-out.wav");
  writeSilentWav(inWav, 12);
  writeSilentWav(outWav, 12);
  writeSilentWav(encInWav, 2);
  writeSilentWav(encOutWav, 2);

  let driver = null;
  let browser = null;
  let runError = null;

  try {
    driver = spawnDriver();
    await waitForDriver(`http://${HOST}:${DRIVER_PORT}`);
    browser = await remote({
      hostname: HOST,
      port: DRIVER_PORT,
      path: "/",
      logLevel: "error",
      capabilities: { "tauri:options": { application: APP_BINARY } },
    });
    const dbPath = join(E2E_DATA_DIR, "melomae.db");
    await waitForFile(dbPath);
    await markSetupComplete(browser);
    await browser.deleteSession();
    browser = null;
    await stopProcessTree(driver);
    driver = null;
    await sleep(300);

    seedCompareDb(dbPath, inWav, outWav, encInWav, encOutWav);

    driver = spawnDriver();
    await waitForDriver(`http://${HOST}:${DRIVER_PORT}`);
    browser = await remote({
      hostname: HOST,
      port: DRIVER_PORT,
      path: "/",
      logLevel: "error",
      capabilities: { "tauri:options": { application: APP_BINARY } },
    });
    await markSetupComplete(browser);

    const queueNav = await browser.$("//nav[@aria-label='Primary']//button[normalize-space(.)='Queue']");
    await queueNav.click();
    await browser.waitUntil(
      async () => (await browser.$("#heading-queue")).isDisplayed(),
      { timeout: 10000 },
    );
    await sleep(250);

    const compareButtons = await browser.$$("[data-compare-source]");
    const buttonAttr = compareButtons.length === 1
      ? await compareButtons[0].getAttribute("data-compare-source")
      : null;
    if (buttonAttr !== "job:101") {
      throw new Error(
        `Expected exactly 1 Compare button for job:101 (none on encode-only job:102), got count=${compareButtons.length} attr=${buttonAttr}`,
      );
    }

    await compareButtons[0].click();
    await browser.waitUntil(
      async () => (await browser.$("#heading-compare")).isDisplayed(),
      { timeout: 10000 },
    );
    await browser.waitUntil(
      async () => {
        const el = await browser.$("[role='radiogroup'][aria-label='Version']");
        return (await el.isExisting()) && (await el.isDisplayed());
      },
      { timeout: 15000, timeoutMsg: "Native silent compare session did not become ready" },
    );

    const navChecks = await browser.execute(() => {
      const nav = document.querySelector("nav[aria-label='Primary']");
      const buttons = nav ? [...nav.querySelectorAll("button")] : [];
      return {
        labels: buttons.map((b) => b.textContent?.trim()),
        activeLabel: buttons.find((b) => b.getAttribute("aria-current") === "page")?.textContent?.trim(),
        title: document.querySelector("#heading-compare")?.textContent?.trim(),
      };
    });
    if (navChecks.labels.includes("Compare") || navChecks.activeLabel !== "Queue") {
      throw new Error(`Sidebar check failed: ${JSON.stringify(navChecks)}`);
    }

    await browser.setWindowSize(1100, 720);
    await sleep(200);
    const nativeShot = join(SHOT_DIR, "PC-compare-native-light-1100x720.png");
    await browser.saveScreenshot(nativeShot);

    // Toggle Source -> Restored via keyboard B and back via A.
    await browser.keys("b");
    await browser.waitUntil(
      async () => {
        const el = await browser.$("//button[@role='radio' and normalize-space(.)='Restored']");
        return (await el.getAttribute("aria-checked")) === "true";
      },
      { timeout: 5000, timeoutMsg: "Key B did not select Restored" },
    );
    await browser.keys("a");
    await browser.waitUntil(
      async () => {
        const el = await browser.$("//button[@role='radio' and normalize-space(.)='Source']");
        return (await el.getAttribute("aria-checked")) === "true";
      },
      { timeout: 5000, timeoutMsg: "Key A did not select Source" },
    );

    // Seek forward 5 s via Right arrow.
    await browser.keys("ArrowRight");
    await browser.waitUntil(
      async () => {
        const text = await browser.$("#compare-position-slider").getAttribute("aria-valuetext");
        return typeof text === "string" && text.startsWith("0 minutes 5 seconds");
      },
      { timeout: 5000, timeoutMsg: "ArrowRight did not seek to 5 seconds" },
    );

    // Leave via Back to Queue and verify focus returned to Compare button.
    const backBtn = await browser.$("//button[normalize-space(.)='Back to Queue']");
    await backBtn.click();
    await browser.waitUntil(
      async () => (await browser.$("#heading-queue")).isDisplayed(),
      { timeout: 10000 },
    );
    await browser.waitUntil(
      async () =>
        browser.execute(
          () => document.activeElement?.getAttribute("data-compare-source") === "job:101",
        ),
      { timeout: 5000, timeoutMsg: "Focus did not return to job:101 Compare button" },
    );

    measurements.native = {
      passed: true,
      navChecks,
      screenshot: nativeShot,
    };
  } catch (err) {
    runError = err;
    throw err;
  } finally {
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
      const msg = `Real app data changed during compare E2E: ${changedReal.join(", ")}`;
      if (runError) console.error(msg);
      else throw new Error(msg);
    }
  }
}

async function run() {
  mkdirSync(SHOT_DIR, { recursive: true });
  const measurements = {
    appBinary: APP_BINARY,
    e2eDataDir: E2E_DATA_DIR,
    replayScreenshots: [],
    native: null,
  };

  if (process.env.SKIP_NATIVE !== "1") {
    await runNativeAppTest(measurements);
  }
  if (process.env.SKIP_REPLAY !== "1") {
    await runReplayScreenshots(measurements);
  }

  writeFileSync(REPORT_FILE, `${JSON.stringify(measurements, null, 2)}\n`, "utf8");
  console.log(`Compare E2E passed. Measurements written to ${REPORT_FILE}`);
}

run().catch((error) => {
  console.error(error);
  process.exit(1);
});
