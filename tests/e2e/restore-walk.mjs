import { spawn, spawnSync } from "node:child_process";
import {
  copyFileSync,
  existsSync,
  linkSync,
  mkdirSync,
  readdirSync,
  rmSync,
  statSync,
  unlinkSync,
  writeFileSync,
} from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { remote } from "webdriverio";

import { assertE2eBinary, assertWebView2MatchesDriver } from "./preflight.mjs";

const __dirname = dirname(fileURLToPath(import.meta.url));
const repoRoot = resolve(__dirname, "..", "..");
const mainRepoRoot = resolve(repoRoot, "..", "..");

const DRIVER_PORT = Number(process.env.E2E_DRIVER_PORT ?? "4540");
const NATIVE_PORT = Number(process.env.E2E_NATIVE_PORT ?? "4541");
const HOST = "127.0.0.1";

const DEFAULT_TARGET_DIR = process.env.E2E_TARGET_DIR
  ? resolve(process.env.E2E_TARGET_DIR)
  : resolve(repoRoot, "..", "tFR-e2e");
const SOURCE_BINARY = process.env.E2E_APP_BINARY
  ? resolve(process.env.E2E_APP_BINARY)
  : join(
      DEFAULT_TARGET_DIR,
      "debug",
      process.platform === "win32" ? "melomae.exe" : "melomae",
    );

const RUN_DIR = process.env.E2E_RUN_DIR
  ? resolve(process.env.E2E_RUN_DIR)
  : join(DEFAULT_TARGET_DIR, "e2e-runs", "model-walk");
const APP_BINARY = join(
  RUN_DIR,
  process.platform === "win32" ? "melomae.exe" : "melomae",
);
const E2E_DATA_DIR = join(RUN_DIR, "e2e-data");
const CUDA_CACHE_TAG = "v1.31.1-cuda12";
const DST_CUDA_LIB_DIR = join(E2E_DATA_DIR, "caches", CUDA_CACHE_TAG, "lib");

const FIXTURE_DIR = join(RUN_DIR, "fixtures");
const INPUT_DIR = join(FIXTURE_DIR, "input");
const OUTPUT_DIR = join(FIXTURE_DIR, "output");

const SHOT_DIR = process.env.E2E_SHOT_DIR
  ? resolve(process.env.E2E_SHOT_DIR)
  : resolve(repoRoot, "..", "rep", "SC-model-walk");
const REPORT_FILE = join(SHOT_DIR, "restore-walk-measurements.json");

const MODEL_CANDIDATES = process.env.E2E_MODEL_PATH
  ? [process.env.E2E_MODEL_PATH]
  : [
      join(repoRoot, "models", "apollo.onnx"),
      join(mainRepoRoot, "models", "apollo.onnx"),
    ];

const CPU_RUNTIME_CANDIDATES = [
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
  join(
    mainRepoRoot,
    ".cache",
    "onnxruntime",
    "v1.31.1",
    "onnxruntime-win-x64-1.31.1",
    "lib",
    "onnxruntime.dll",
  ),
].filter(Boolean);

const CUDA_LIB_CANDIDATES = [
  process.env.E2E_CUDA_LIB_DIR,
  join(mainRepoRoot, ".cache", "cuda", CUDA_CACHE_TAG, "lib"),
  join(repoRoot, ".cache", "cuda", CUDA_CACHE_TAG, "lib"),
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
  join(
    mainRepoRoot,
    ".cache",
    "ffmpeg",
    "autobuild-2026-08-31-13-27",
    "ffmpeg-N-126342-gf88b741dbf-win64-gpl",
    "bin",
    "ffmpeg.exe",
  ),
].filter(Boolean);

const TAURI_DRIVER_CANDIDATES = [
  process.env.E2E_TAURI_DRIVER,
  join(repoRoot, ".cache", "tauri-driver", "2.2.0", "bin", "tauri-driver.exe"),
  resolve(
    repoRoot,
    "..",
    "wAX",
    ".cache",
    "tauri-driver",
    "2.2.0",
    "bin",
    "tauri-driver.exe",
  ),
].filter(Boolean);

const NATIVE_DRIVER_CANDIDATES = [
  process.env.E2E_NATIVE_DRIVER,
  join(repoRoot, ".cache", "msedgedriver", "159.0.4402.78", "msedgedriver.exe"),
  resolve(
    repoRoot,
    "..",
    "wAX",
    ".cache",
    "msedgedriver",
    "159.0.4402.78",
    "msedgedriver.exe",
  ),
].filter(Boolean);

function pickExisting(candidates, label) {
  for (const candidate of candidates) {
    if (existsSync(candidate)) {
      return candidate;
    }
  }
  throw new Error(`${label} not found. Checked:\n- ${candidates.join("\n- ")}`);
}

function sleep(ms) {
  return new Promise((r) => setTimeout(r, ms));
}

function linkOrCopyFile(src, dst) {
  try {
    linkSync(src, dst);
  } catch {
    copyFileSync(src, dst);
  }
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

function spawnDriver(tauriDriver, nativeDriver) {
  return spawn(
    tauriDriver,
    [
      "--port",
      String(DRIVER_PORT),
      "--native-port",
      String(NATIVE_PORT),
      "--native-driver",
      nativeDriver,
    ],
    {
      stdio: ["ignore", "pipe", "pipe"],
      windowsHide: true,
    },
  );
}

async function startSession() {
  return remote({
    hostname: HOST,
    port: DRIVER_PORT,
    path: "/",
    logLevel: "error",
    capabilities: {
      "tauri:options": {
        application: APP_BINARY,
      },
    },
  });
}

function generateCutoffWav(ffmpeg, outPath, seconds = 20) {
  const result = spawnSync(
    ffmpeg,
    [
      "-y",
      "-f",
      "lavfi",
      "-i",
      `anoisesrc=color=pink:sample_rate=44100:duration=${seconds}:amplitude=0.35`,
      "-af",
      "pan=stereo|c0=c0|c1=c0,firequalizer=gain_entry='entry(0,0);entry(11500,0);entry(12000,-70);entry(22050,-70)'",
      "-ar",
      "44100",
      "-ac",
      "2",
      "-c:a",
      "pcm_s16le",
      outPath,
    ],
    { encoding: "utf8", windowsHide: true },
  );
  if (result.status !== 0) {
    throw new Error(`ffmpeg failed generating ${outPath}: ${result.stderr}`);
  }
}

function measureRmsAbove12kDb(ffmpeg, filePath) {
  const result = spawnSync(
    ffmpeg,
    [
      "-hide_banner",
      "-i",
      filePath,
      "-af",
      "highpass=f=13000:p=2,highpass=f=13000:p=2,astats=metadata=0:reset=0",
      "-f",
      "null",
      "-",
    ],
    { encoding: "utf8", windowsHide: true },
  );
  const stderr = result.stderr || "";
  const matches = [...stderr.matchAll(/RMS level dB:\s*(-?\d+(?:\.\d+)?|-inf)/gi)];
  if (matches.length === 0) {
    throw new Error(`Could not parse RMS level dB from ffmpeg output for ${filePath}:\n${stderr.slice(-800)}`);
  }
  const overall = matches[matches.length - 1][1];
  return overall.toLowerCase() === "-inf" ? -120 : Number(overall);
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

async function installTelemetry(browser) {
  await browser.execute(() => {
    if (window.__MODEL_WALK_TEL__) return;
    const state = {
      cspViolations: [],
      consoleErrors: [],
      pageErrors: [],
      unhandledRejections: [],
    };
    window.__MODEL_WALK_TEL__ = state;

    document.addEventListener("securitypolicyviolation", (event) => {
      state.cspViolations.push({
        violatedDirective: event.violatedDirective,
        effectiveDirective: event.effectiveDirective,
        blockedURI: event.blockedURI,
        sourceFile: event.sourceFile,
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

async function checkTelemetry(browser, label, measurements) {
  const pageState = await browser.execute(() => {
    const bodyText = (document.body?.innerText ?? "").trim();
    const tel = window.__MODEL_WALK_TEL__ ?? {
      cspViolations: [],
      consoleErrors: [],
      pageErrors: [],
      unhandledRejections: [],
    };
    return {
      bodyLen: bodyText.length,
      cspViolations: [...tel.cspViolations],
      consoleErrors: [...tel.consoleErrors],
      pageErrors: [...tel.pageErrors],
      unhandledRejections: [...tel.unhandledRejections],
    };
  });
  let browserLogs = [];
  try {
    browserLogs = await browser.getLogs("browser");
  } catch {
    browserLogs = [];
  }
  const severeLogs = browserLogs.filter(
    (entry) =>
      entry.level === "SEVERE" ||
      /content security policy|csp|refused to/i.test(entry.message ?? ""),
  );
  measurements.telemetry[label] = {
    bodyLen: pageState.bodyLen,
    cspViolations: pageState.cspViolations,
    consoleErrors: pageState.consoleErrors,
    pageErrors: pageState.pageErrors,
    unhandledRejections: pageState.unhandledRejections,
    severeLogs: severeLogs.map((l) => l.message),
  };
  if (pageState.bodyLen === 0) {
    throw new Error(`Empty page detected at ${label}`);
  }
  const problems = [];
  if (pageState.cspViolations.length > 0) {
    problems.push(`CSP violations: ${JSON.stringify(pageState.cspViolations)}`);
  }
  if (pageState.pageErrors.length > 0) {
    problems.push(`page errors: ${JSON.stringify(pageState.pageErrors)}`);
  }
  if (pageState.unhandledRejections.length > 0) {
    problems.push(`unhandled rejections: ${JSON.stringify(pageState.unhandledRejections)}`);
  }
  if (severeLogs.length > 0) {
    problems.push(`SEVERE/CSP logs: ${JSON.stringify(severeLogs.map((l) => l.message))}`);
  }
  if (problems.length > 0) {
    throw new Error(`Telemetry failure at ${label}: ${problems.join(" | ")}`);
  }
}

async function saveShot(browser, fileName, measurements) {
  const fullPath = join(SHOT_DIR, fileName);
  await browser.saveScreenshot(fullPath);
  measurements.shots.push(fileName);
}

async function clickNav(browser, label) {
  await browser.execute((target) => {
    const buttons = [...document.querySelectorAll(".rail-item")];
    const match = buttons.find((b) => b.textContent?.trim() === target);
    if (!match) throw new Error(`Nav button not found: ${target}`);
    match.click();
  }, label);
  await browser.waitUntil(
    async () =>
      browser.execute(
        (target) => document.querySelector("h1")?.textContent?.trim() === target,
        label,
      ),
    { timeout: 15000, timeoutMsg: `Did not reach screen ${label}` },
  );
  await sleep(150);
}

async function setDevice(browser, deviceLabel) {
  await clickNav(browser, "Settings");
  const outcome = await browser.execute((label) => {
    const segs = [...document.querySelectorAll(".segmented-option")];
    const btn = segs.find((b) => b.textContent?.trim() === label);
    if (!btn) return { ok: false, reason: "button_not_found" };
    if (btn.disabled || btn.getAttribute("aria-disabled") === "true") {
      return { ok: false, reason: "disabled" };
    }
    btn.click();
    return { ok: true };
  }, deviceLabel);
  if (!outcome.ok) return outcome;
  await browser.waitUntil(
    async () =>
      browser.execute((label) => {
        const segs = [...document.querySelectorAll(".segmented-option")];
        const btn = segs.find((b) => b.textContent?.trim() === label);
        return Boolean(
          btn &&
            (btn.classList.contains("segmented-option-active") ||
              btn.getAttribute("aria-checked") === "true" ||
              btn.getAttribute("aria-pressed") === "true"),
        );
      }, deviceLabel),
    { timeout: 10000, timeoutMsg: `Device did not switch to ${deviceLabel}` },
  );
  await sleep(300);
  return outcome;
}

async function selectOnlyFileOnRestore(browser, targetFileName) {
  await clickNav(browser, "Restore");
  await browser.waitUntil(
    async () => (await browser.$$(".restore-row")).length >= 1,
    { timeout: 15000, timeoutMsg: "Restore rows did not render" },
  );
  // Select only targetFileName via real checkbox clicks.
  await browser.execute((want) => {
    const rows = [...document.querySelectorAll(".restore-row")];
    for (const row of rows) {
      const nameSpan = row.querySelector(".restore-file-name");
      const titlePath = nameSpan?.getAttribute("title") ?? "";
      const baseName = titlePath.split(/[\\/]/).pop() ?? "";
      const cb = row.querySelector('input[type="checkbox"]');
      if (!cb || cb.disabled) continue;
      const shouldCheck = baseName === want;
      if (cb.checked !== shouldCheck) {
        cb.click();
      }
    }
  }, targetFileName);
  await sleep(150);
  const startLabel = await browser.execute(() => {
    const btn = document.querySelector(".restore-start-group .btn-primary");
    return btn ? { text: btn.textContent?.trim(), disabled: btn.disabled } : null;
  });
  if (!startLabel || startLabel.disabled) {
    throw new Error(`Start button unavailable for ${targetFileName}: ${JSON.stringify(startLabel)}`);
  }
  return startLabel;
}

function parseEtaTextToSeconds(text) {
  const clean = (text ?? "").trim();
  if (!clean || clean === "—") return null;
  const hrMatch = /(\d+)\s*hr/i.exec(clean);
  const minMatch = /(\d+)\s*min/i.exec(clean);
  const sMatch = /(\d+)\s*s\b/i.exec(clean);
  if (!hrMatch && !minMatch && !sMatch) return null;
  let total = 0;
  if (hrMatch) total += Number(hrMatch[1]) * 3600;
  if (minMatch) total += Number(minMatch[1]) * 60;
  if (sMatch) total += Number(sMatch[1]);
  return total;
}

async function runRestoreAndObserve(browser, targetFileName, options) {
  const { expectedDevice, timeoutMs = 600000, shotPrefix, measurements } = options;
  await selectOnlyFileOnRestore(browser, targetFileName);
  await browser.execute(() => {
    const btn = document.querySelector(".restore-start-group .btn-primary");
    if (!btn || btn.disabled) throw new Error("Start button not clickable");
    btn.click();
  });

  await browser.waitUntil(
    async () =>
      browser.execute(() => document.querySelector("h1")?.textContent?.trim() === "Queue"),
    { timeout: 15000, timeoutMsg: "Did not navigate to Queue after starting restore" },
  );

  const percentSamples = [];
  const etaSamples = [];
  const progressTrace = [];
  const unmatchedActive = [];
  const diagnostics = [];
  const startedAt = Date.now();
  let pollCount = 0;
  let sawActiveShot = false;
  let sawMidShot = false;
  let sawStuckShot = false;
  let activeDeviceChip = null;

  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    pollCount += 1;
    const snap = await browser.execute((fname) => {
      const active = document.querySelector(".queue-active-card");
      const activeName = active?.querySelector(".queue-filename")?.textContent?.trim() ?? null;
      const bar = active?.querySelector('[role="progressbar"]');
      const nowRaw = bar?.getAttribute("aria-valuenow");
      const pct = nowRaw !== null && nowRaw !== undefined ? Number(nowRaw) : null;
      const etaText = active?.querySelector('[aria-label="Time left"]')?.textContent?.trim() ?? null;
      const metricEls = active ? [...active.querySelectorAll(".queue-active-metrics .queue-metric")] : [];
      const chunkLabel =
        metricEls
          .filter((el) => el.getAttribute("aria-label") !== "Time left")
          .map((el) => el.textContent?.trim() ?? "")
          .filter(Boolean)
          .join(" ") || null;
      const chips = active
        ? [...active.querySelectorAll(".status-chip")].map((c) => c.textContent?.trim() ?? "")
        : [];

      const rows = [...document.querySelectorAll(".queue-row")];
      const doneRow = rows.find((r) => (r.textContent ?? "").includes(fname));
      const doneChips = doneRow
        ? [...doneRow.querySelectorAll(".status-chip")].map((c) => c.textContent?.trim() ?? "")
        : [];
      const rowText = doneRow?.textContent?.trim() ?? null;
      return {
        visibilityState: document.visibilityState,
        hasFocus: document.hasFocus(),
        heading: document.querySelector("h1")?.textContent?.trim() ?? null,
        hasAnyActiveCard: Boolean(active),
        hasActive: Boolean(active && activeName?.includes(fname)),
        activeName,
        pct,
        etaText,
        chunkLabel,
        activeChips: chips,
        doneChips,
        rowText,
      };
    }, targetFileName);

    const elapsedMs = Date.now() - startedAt;
    if (snap.hasAnyActiveCard && !snap.hasActive && unmatchedActive.length < 5) {
      unmatchedActive.push({ elapsedMs, activeName: snap.activeName, chips: snap.activeChips });
    }

    if (!snap.hasActive && (pollCount === 1 || pollCount === 15 || pollCount === 40 || (elapsedMs > 10000 && !sawStuckShot))) {
      const probe = await browser.execute(async (fname) => {
        const jobs = await window.__TAURI_INTERNALS__.invoke("list_jobs");
        const job = jobs.find((j) => j.inputPath.includes(fname)) ?? null;
        const appState = await window.__TAURI_INTERNALS__.invoke("get_app_state");
        const rafFired = await new Promise((resolve) => {
          let done = false;
          const id = requestAnimationFrame(() => {
            if (!done) {
              done = true;
              resolve(true);
            }
          });
          setTimeout(() => {
            if (!done) {
              done = true;
              cancelAnimationFrame(id);
              resolve(false);
            }
          }, 400);
        });
        return {
          backendState: job?.state ?? null,
          backendJobId: job?.id ?? null,
          running: appState?.running ?? [],
          rafFired,
        };
      }, targetFileName);
      const diag = {
        elapsedMs,
        pollCount,
        visibilityState: snap.visibilityState,
        hasFocus: snap.hasFocus,
        heading: snap.heading,
        hasAnyActiveCard: snap.hasAnyActiveCard,
        activeName: snap.activeName,
        doneChips: snap.doneChips,
        ...probe,
      };
      diagnostics.push(diag);
      console.log(`[${shotPrefix}] DIAG ${JSON.stringify(diag)}`);
      if (elapsedMs > 10000 && !sawStuckShot && probe.backendState === "restoring") {
        await saveShot(browser, `${shotPrefix}-stuck.png`, measurements);
        sawStuckShot = true;
        throw new Error(`UI stuck without active card while backend is restoring: ${JSON.stringify(diag)}`);
      }
    }

    if (snap.hasActive) {
      const traceKey = `${snap.pct}|${snap.chunkLabel}|${snap.etaText}|${snap.activeChips.join(",")}`;
      const lastTrace = progressTrace[progressTrace.length - 1];
      if (!lastTrace || lastTrace.key !== traceKey) {
        const entry = {
          elapsedMs,
          pct: snap.pct,
          chunkLabel: snap.chunkLabel,
          etaText: snap.etaText,
          chips: snap.activeChips,
          key: traceKey,
        };
        progressTrace.push(entry);
        console.log(
          `[${shotPrefix}] +${elapsedMs}ms pct=${snap.pct} chunk=${snap.chunkLabel ?? "-"} eta=${snap.etaText ?? "-"} chips=${snap.activeChips.join("/")}`,
        );
      }
      if (snap.pct !== null && (percentSamples.length === 0 || percentSamples[percentSamples.length - 1] !== snap.pct)) {
        percentSamples.push(snap.pct);
      }
      const etaSec = parseEtaTextToSeconds(snap.etaText);
      if (etaSec !== null && (etaSamples.length === 0 || etaSamples[etaSamples.length - 1].text !== snap.etaText)) {
        etaSamples.push({ elapsedMs, text: snap.etaText, seconds: etaSec, pct: snap.pct, chunkLabel: snap.chunkLabel });
      }
      if (!activeDeviceChip) {
        activeDeviceChip = snap.activeChips.find((c) => /GPU|CPU/.test(c)) ?? null;
      }
      if (!sawActiveShot && snap.pct !== null && snap.pct > 0) {
        await saveShot(browser, `${shotPrefix}-active.png`, measurements);
        sawActiveShot = true;
      }
      if (!sawMidShot && snap.pct !== null && snap.pct >= 50) {
        await saveShot(browser, `${shotPrefix}-mid.png`, measurements);
        sawMidShot = true;
      }
    } else if (snap.doneChips.length > 0) {
      const doneChip = snap.doneChips.find((c) => /Done|Failed|Cancelled|Skipped/.test(c));
      if (doneChip) {
        await saveShot(browser, `${shotPrefix}-done.png`, measurements);
        console.log(
          `[${shotPrefix}] DONE +${elapsedMs}ms polls=${pollCount} status=${doneChip} chips=${snap.doneChips.join("/")}`,
        );
        return {
          status: doneChip,
          doneChips: snap.doneChips,
          activeDeviceChip,
          rowText: snap.rowText,
          durationMs: elapsedMs,
          pollCount,
          unmatchedActive,
          diagnostics,
          percentSamples,
          etaSamples,
          progressTrace: progressTrace.map(({ key: _k, ...rest }) => rest),
          expectedDevice,
        };
      }
    }
    await sleep(200);
  }
    throw new Error(`Timed out waiting for ${targetFileName} (${expectedDevice}) restore to finish`);
}

function cleanStagedRunDir() {
  if (existsSync(RUN_DIR)) {
    // Unlink staged files without traversing anything external.
    if (existsSync(DST_CUDA_LIB_DIR)) {
      for (const name of readdirSync(DST_CUDA_LIB_DIR)) {
        const full = join(DST_CUDA_LIB_DIR, name);
        try {
          unlinkSync(full);
        } catch {
          // ignore
        }
      }
    }
    rmSync(RUN_DIR, { recursive: true, force: true });
  }
}

const PINNED_EDGE_DRIVER_VERSION = "159.0.4402.78";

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
  const ver = (result.stdout || "").trim();
  return ver || null;
}

function readDriverVersion(driverPath) {
  const result = spawnSync(driverPath, ["--version"], {
    encoding: "utf8",
    windowsHide: true,
  });
  const match = /\b(\d+\.\d+\.\d+\.\d+)\b/.exec(result.stdout || "");
  return match ? match[1] : PINNED_EDGE_DRIVER_VERSION;
}

async function main() {
  let modelPath;
  try {
    modelPath = pickExisting(MODEL_CANDIDATES, "Apollo model (apollo.onnx)");
  } catch (err) {
    console.error(`MODEL_WALK_SKIPPED: ${err.message}`);
    console.error("Place apollo.onnx in models/apollo.onnx or set E2E_MODEL_PATH.");
    process.exit(1);
  }

  const cpuRuntimePath = pickExisting(CPU_RUNTIME_CANDIDATES, "CPU ONNX Runtime (onnxruntime.dll)");
  const cudaLibDir = pickExisting(CUDA_LIB_CANDIDATES, "CUDA runtime folder (v1.31.1-cuda12/lib)");
  const ffmpeg = pickExisting(FFMPEG_CANDIDATES, "Cached ffmpeg.exe");
  const tauriDriver = pickExisting(TAURI_DRIVER_CANDIDATES, "tauri-driver.exe");
  const nativeDriver = pickExisting(NATIVE_DRIVER_CANDIDATES, "msedgedriver.exe");

  assertE2eBinary(SOURCE_BINARY);
  const webview2Version = readInstalledWebView2Version();
  if (webview2Version) {
    assertWebView2MatchesDriver(webview2Version, readDriverVersion(nativeDriver));
  }

  mkdirSync(SHOT_DIR, { recursive: true });
  cleanStagedRunDir();
  mkdirSync(RUN_DIR, { recursive: true });
  mkdirSync(DST_CUDA_LIB_DIR, { recursive: true });
  mkdirSync(INPUT_DIR, { recursive: true });
  mkdirSync(OUTPUT_DIR, { recursive: true });

  // Stage binary, model, CPU runtime, and hard-linked CUDA runtime DLLs (never modifies .cache).
  copyFileSync(SOURCE_BINARY, APP_BINARY);
  copyFileSync(modelPath, join(RUN_DIR, "apollo.onnx"));
  copyFileSync(cpuRuntimePath, join(RUN_DIR, "onnxruntime.dll"));
  const cudaFiles = readdirSync(cudaLibDir);
  for (const name of cudaFiles) {
    const src = join(cudaLibDir, name);
    if (statSync(src).isFile()) {
      linkOrCopyFile(src, join(DST_CUDA_LIB_DIR, name));
    }
  }

  const cpuInput = join(INPUT_DIR, "cpu-track.wav");
  const gpuInput = join(INPUT_DIR, "gpu-track.wav");
  const cancelInput = join(INPUT_DIR, "cancel-track.wav");
  generateCutoffWav(ffmpeg, cpuInput, 40);
  generateCutoffWav(ffmpeg, gpuInput, 120);
  copyFileSync(cpuInput, cancelInput);
  const inputRmsAbove12kDb = measureRmsAbove12kDb(ffmpeg, cpuInput);

  const measurements = {
    sourceBinary: SOURCE_BINARY,
    modelPath,
    cudaLibDir,
    cudaLinkedFiles: cudaFiles.length,
    inputRmsAbove12kDb,
    benchmark: {},
    cpuRestore: null,
    gpuRestore: null,
    cancelRestore: null,
    restartJobs: null,
    telemetry: {},
    shots: [],
  };

  let driver = null;
  let browser = null;
  try {
    driver = spawnDriver(tauriDriver, nativeDriver);
    await waitForDriver(`http://${HOST}:${DRIVER_PORT}`);
    browser = await startSession();
    await browser.setWindowSize(1100, 720);
    await browser.waitUntil(
      async () =>
        browser.execute(() =>
          Boolean(window.__TAURI_INTERNALS__?.invoke && document.querySelector("h1")),
        ),
      { timeout: 25000, timeoutMsg: "First-run screen did not load" },
    );
    await installTelemetry(browser);

    // Record CUDA consent acceptance so installed_cuda_lib_dir() is active for benchmark + GPU restore.
    const cudaState = await browser.execute(async () => {
      const inv = window.__TAURI_INTERNALS__.invoke;
      return await inv("set_cuda_consent", { accepted: true });
    });
    measurements.cudaConsentAfterEnable = {
      consent: cudaState.consent,
      installed: cudaState.installed,
    };

    // === 1. First run with real speed test: Cancel during it, then rerun to end ===
    await browser.execute(() => {
      const btn = [...document.querySelectorAll("button")].find((b) =>
        b.textContent?.trim() === "Continue",
      );
      if (!btn) throw new Error("Step 1 Continue button not found");
      btn.click();
    });
    await browser.waitUntil(
      async () =>
        browser.execute(() =>
          Boolean(document.querySelector("#setup-output-folder")),
        ),
      { timeout: 10000, timeoutMsg: "Step 2 output folder input not found" },
    );
    await browser.execute((outDir) => {
      const input = document.querySelector("#setup-output-folder");
      const setter = Object.getOwnPropertyDescriptor(
        HTMLInputElement.prototype,
        "value",
      ).set;
      setter.call(input, outDir);
      input.dispatchEvent(new Event("input", { bubbles: true }));
      const btn = [...document.querySelectorAll("button")].find((b) =>
        b.textContent?.trim() === "Continue",
      );
      if (!btn) throw new Error("Step 2 Continue button not found");
      btn.click();
    }, OUTPUT_DIR);

    // Wait for step 3 speed test Cancel button, then press Cancel.
    await browser.waitUntil(
      async () =>
        browser.execute(() =>
          Boolean(
            [...document.querySelectorAll("button")].find(
              (b) => b.textContent?.trim() === "Cancel",
            ),
          ),
        ),
      { timeout: 20000, timeoutMsg: "Benchmark Cancel button did not appear" },
    );
    await sleep(500);
    await saveShot(browser, "01-benchmark-running.png", measurements);
    // Click Cancel and immediately verify Cancelling shows with no Retry while winding down.
    const immediatelyAfterCancel = await browser.execute(async () => {
      const btn = [...document.querySelectorAll("button")].find(
        (b) => b.textContent?.trim() === "Cancel",
      );
      btn?.click();
      await new Promise((resolve) =>
        requestAnimationFrame(() => requestAnimationFrame(resolve)),
      );
      return {
        text: document.body.innerText,
        chips: [...document.querySelectorAll(".status-chip")].map((c) => c.textContent?.trim() ?? ""),
        hasRetry: [...document.querySelectorAll("button")].some(
          (b) => b.textContent?.trim() === "Retry",
        ),
        hasCancelling: [...document.querySelectorAll(".status-chip")].some(
          (c) => c.textContent?.trim().includes("Cancelling"),
        ),
      };
    });
    measurements.benchmark.cancellingStateSeen = immediatelyAfterCancel.hasCancelling;
    measurements.benchmark.retryHiddenWhileCancelling = !immediatelyAfterCancel.hasRetry;
    measurements.benchmark.chipsAfterCancelClick = immediatelyAfterCancel.chips;
    await browser.waitUntil(
      async () =>
        browser.execute(() =>
          Boolean(
            document.body.innerText.includes("Cancelled") &&
              [...document.querySelectorAll("button")].find(
                (b) => b.textContent?.trim() === "Retry",
              ),
          ),
        ),
      { timeout: 60000, timeoutMsg: "Benchmark did not settle as Cancelled with Retry button" },
    );
    measurements.benchmark.cancelled = true;
    await checkTelemetry(browser, "benchmark-cancelled", measurements);

    // Re-run speed test to completion immediately on Retry; must never hit "already running".
    measurements.benchmark.retryErrors = [];
    const benchDeadline = Date.now() + 240000;
    let benchDone = false;
    await browser.execute(() => {
      const btn = [...document.querySelectorAll("button")].find(
        (b) => b.textContent?.trim() === "Retry",
      );
      btn?.click();
    });
    while (Date.now() < benchDeadline) {
      const state = await browser.execute(() => {
        const results = document.querySelector(".setup-bench-results");
        const errorBanner = document.querySelector(".panel.error-banner");
        return {
          hasResults: Boolean(results),
          errorText: errorBanner ? errorBanner.innerText.trim() : null,
        };
      });
      if (state.hasResults) {
        benchDone = true;
        break;
      }
      if (state.errorText) {
        measurements.benchmark.retryErrors.push(state.errorText);
        await saveShot(browser, "02-benchmark-error.png", measurements);
        throw new Error(`Benchmark failed after Retry: ${state.errorText}`);
      }
      await sleep(500);
    }
    if (!benchDone) {
      await saveShot(browser, "02-benchmark-timeout.png", measurements);
      throw new Error("Benchmark did not finish within 240s");
    }
    const benchFigures = await browser.execute(() => {
      const tiles = [...document.querySelectorAll(".setup-metric-tile")];
      const out = {};
      for (const tile of tiles) {
        const key = tile.querySelector(".label-text")?.textContent?.trim() ?? "";
        const val = tile.querySelector(".setup-metric-value")?.textContent?.trim() ?? "";
        out[key] = val;
      }
      const gpuWarn = document.querySelector(".setup-bench-results .status-chip")?.textContent?.trim() ?? null;
      return { tiles: out, gpuWarn };
    });
    measurements.benchmark.figures = benchFigures;
    await saveShot(browser, "02-benchmark-results.png", measurements);
    await checkTelemetry(browser, "benchmark-done", measurements);

    // Finish first-run wizard (the button reads Continue on step 3).
    await browser.execute(() => {
      const btn = [...document.querySelectorAll("button")].find(
        (b) => b.textContent?.trim() === "Continue",
      );
      if (!btn) throw new Error("Step 3 Continue button not found");
      btn.click();
    });
    await browser.waitUntil(
      async () =>
        browser.execute(() => document.querySelector("h1")?.textContent?.trim() === "Restore"),
      { timeout: 15000, timeoutMsg: "Did not land on Restore after Finish" },
    );

    // Check device state from backend.
    const appStateAfterSetup = await browser.execute(async () => {
      return await window.__TAURI_INTERNALS__.invoke("get_app_state");
    });
    measurements.deviceState = appStateAfterSetup.device;
    measurements.modelState = appStateAfterSetup.model;
    if (appStateAfterSetup.model.state !== "ready") {
      throw new Error(`Expected model state ready, got ${JSON.stringify(appStateAfterSetup.model)}`);
    }

    // === 2. Scan the generated 20s 12kHz-cutoff files ===
    const scanResult = await browser.execute(async (roots) => {
      const inv = window.__TAURI_INTERNALS__.invoke;
      const transformCb = window.__TAURI_INTERNALS__.transformCallback;
      return await new Promise((resolveDone) => {
        const onEvent = transformCb((raw) => {
          const event = raw && typeof raw === "object" && "message" in raw ? raw.message : raw;
          if (!event || typeof event !== "object") return;
          if (event?.payload?.kind === "scanFinished" || event?.payload?.kind === "failed") {
            inv("list_triage_items")
              .then((items) => resolveDone({ ok: event.payload.kind === "scanFinished", items, payload: event.payload }))
              .catch((err) => resolveDone({ ok: false, error: String(err) }));
          }
        });
        inv("start_scan", { roots, onEvent: `__CHANNEL__:${onEvent}` }).catch((err) =>
          resolveDone({ ok: false, error: String(err) }),
        );
      });
    }, [INPUT_DIR]);
    if (!scanResult.ok || scanResult.items.length < 3) {
      throw new Error(`Scan failed or missing rows: ${JSON.stringify(scanResult)}`);
    }
    measurements.scannedItems = scanResult.items.map((item) => ({
      name: item.path.split(/[\\/]/).pop(),
      verdict: item.verdict,
      cutoffHz: item.spectralCutoffHz,
    }));

    await browser.refresh();
    await browser.waitUntil(
      async () =>
        browser.execute(
          () =>
            Boolean(
              window.__TAURI_INTERNALS__?.invoke &&
                document.querySelectorAll(".restore-row").length >= 3,
            ),
        ),
      { timeout: 20000, timeoutMsg: "Scanned rows did not render on Restore" },
    );
    await installTelemetry(browser);
    await saveShot(browser, "03-restore-scanned.png", measurements);
    await checkTelemetry(browser, "restore-scanned", measurements);

    // === 3. CPU restore ===
    const cpuSwitch = await setDevice(browser, "CPU");
    if (!cpuSwitch.ok) {
      throw new Error(`Could not switch Device to CPU: ${JSON.stringify(cpuSwitch)}`);
    }
    const cpuRun = await runRestoreAndObserve(browser, "cpu-track.wav", {
      expectedDevice: "CPU",
      timeoutMs: 900000,
      shotPrefix: "04-cpu",
      measurements,
    });
    const cpuJobs = await browser.execute(async () => {
      return await window.__TAURI_INTERNALS__.invoke("list_jobs");
    });
    const cpuJob = cpuJobs.find((j) => j.inputPath.includes("cpu-track.wav"));
    if (!cpuJob || !cpuJob.outputPath || !existsSync(cpuJob.outputPath)) {
      throw new Error(`CPU output file missing: ${JSON.stringify(cpuJob)}`);
    }
    const cpuOutRmsAbove12kDb = measureRmsAbove12kDb(ffmpeg, cpuJob.outputPath);
    measurements.cpuRestore = {
      ...cpuRun,
      outputPath: cpuJob.outputPath,
      outputSizeBytes: statSync(cpuJob.outputPath).size,
      provenance: cpuJob.provenance,
      inputRmsAbove12kDb,
      outputRmsAbove12kDb: cpuOutRmsAbove12kDb,
      deltaAbove12kDb: cpuOutRmsAbove12kDb - inputRmsAbove12kDb,
    };
    if (!cpuRun.status.includes("Done")) {
      throw new Error(`CPU restore did not end Done: ${JSON.stringify(cpuRun)}`);
    }
    if (cpuRun.percentSamples.length < 2 || cpuRun.percentSamples[cpuRun.percentSamples.length - 1] <= cpuRun.percentSamples[0]) {
      throw new Error(`CPU progress bar did not advance: ${JSON.stringify(cpuRun.percentSamples)}`);
    }
    if (cpuOutRmsAbove12kDb <= inputRmsAbove12kDb + 3) {
      throw new Error(
        `CPU output did not gain energy above 12 kHz (in=${inputRmsAbove12kDb.toFixed(2)} dB, out=${cpuOutRmsAbove12kDb.toFixed(2)} dB)`,
      );
    }
    await checkTelemetry(browser, "cpu-restore-done", measurements);

    // === 4. GPU restore (when offered) ===
    const gpuSwitch = await setDevice(browser, "GPU");
    if (gpuSwitch.ok) {
      const gpuRun = await runRestoreAndObserve(browser, "gpu-track.wav", {
        expectedDevice: "GPU",
        timeoutMs: 300000,
        shotPrefix: "05-gpu",
        measurements,
      });
      const gpuJobs = await browser.execute(async () => {
        return await window.__TAURI_INTERNALS__.invoke("list_jobs");
      });
      const gpuJob = gpuJobs.find((j) => j.inputPath.includes("gpu-track.wav"));
      if (!gpuJob || !gpuJob.outputPath || !existsSync(gpuJob.outputPath)) {
        throw new Error(`GPU output file missing: ${JSON.stringify(gpuJob)}`);
      }
      const gpuOutRmsAbove12kDb = measureRmsAbove12kDb(ffmpeg, gpuJob.outputPath);
      const gpuInRmsAbove12kDb = measureRmsAbove12kDb(ffmpeg, gpuInput);
      measurements.gpuRestore = {
        offered: true,
        ...gpuRun,
        outputPath: gpuJob.outputPath,
        outputSizeBytes: statSync(gpuJob.outputPath).size,
        provenance: gpuJob.provenance,
        inputRmsAbove12kDb: gpuInRmsAbove12kDb,
        outputRmsAbove12kDb: gpuOutRmsAbove12kDb,
        deltaAbove12kDb: gpuOutRmsAbove12kDb - gpuInRmsAbove12kDb,
      };
      if (!gpuRun.status.includes("Done")) {
        throw new Error(`GPU restore did not end Done: ${JSON.stringify(gpuRun)}`);
      }
      if (gpuRun.percentSamples.length < 2 || gpuRun.percentSamples[gpuRun.percentSamples.length - 1] <= gpuRun.percentSamples[0]) {
        throw new Error(`GPU progress bar did not advance: ${JSON.stringify(gpuRun.percentSamples)}`);
      }
      const saysGpu =
        gpuRun.doneChips.some((c) => /\bGPU\b/.test(c) && !/instead of GPU/i.test(c)) ||
        (gpuJob.provenance ?? "").toLowerCase().includes("device=gpu");
      if (!saysGpu) {
        throw new Error(`GPU job did not report running on GPU: ${JSON.stringify({ gpuRun, provenance: gpuJob.provenance })}`);
      }
      if (gpuOutRmsAbove12kDb <= gpuInRmsAbove12kDb + 3) {
        throw new Error(
          `GPU output did not gain energy above 12 kHz (in=${gpuInRmsAbove12kDb.toFixed(2)} dB, out=${gpuOutRmsAbove12kDb.toFixed(2)} dB)`,
        );
      }
      await checkTelemetry(browser, "gpu-restore-done", measurements);
    } else {
      measurements.gpuRestore = { offered: false, reason: gpuSwitch.reason };
    }

    // === 5. Cancel a running restore (on CPU so there is ample time to cancel) ===
    await setDevice(browser, "CPU");
    const filesBeforeCancel = listFilesRecursive(OUTPUT_DIR).map((f) => f.path);
    await selectOnlyFileOnRestore(browser, "cancel-track.wav");
    await browser.execute(() => {
      const btn = document.querySelector(".restore-start-group .btn-primary");
      btn?.click();
    });
    await browser.waitUntil(
      async () =>
        browser.execute(() => {
          const active = document.querySelector(".queue-active-card");
          return Boolean(active?.textContent?.includes("cancel-track.wav"));
        }),
      { timeout: 15000, timeoutMsg: "cancel-track.wav did not appear as active" },
    );
    await sleep(600);
    await saveShot(browser, "06-cancel-active.png", measurements);
    await browser.execute(() => {
      const active = document.querySelector(".queue-active-card");
      const btn = [...(active?.querySelectorAll("button") ?? [])].find(
        (b) => b.textContent?.trim() === "Cancel",
      );
      if (!btn) throw new Error("Cancel button not found on active job card");
      btn.click();
    });
    await browser.waitUntil(
      async () =>
        browser.execute(() => {
          const rows = [...document.querySelectorAll(".queue-row")];
          const row = rows.find((r) => (r.textContent ?? "").includes("cancel-track.wav"));
          return Boolean(row && row.textContent?.includes("Cancelled"));
        }),
      { timeout: 120000, timeoutMsg: "Cancelled job row did not reach Cancelled state" },
    );
    await sleep(300);
    const filesAfterCancel = listFilesRecursive(OUTPUT_DIR).map((f) => f.path);
    const leftoverCancelFiles = filesAfterCancel.filter(
      (p) => !filesBeforeCancel.includes(p) || /cancel-track/i.test(p),
    );
    measurements.cancelRestore = {
      leftoverCancelFiles,
      ok: leftoverCancelFiles.length === 0,
    };
    if (leftoverCancelFiles.length > 0) {
      throw new Error(`Partial output file remained after cancel: ${JSON.stringify(leftoverCancelFiles)}`);
    }
    await saveShot(browser, "07-cancel-done.png", measurements);
    await checkTelemetry(browser, "cancel-restore-done", measurements);

    // === 6. Restart app cold and verify finished jobs keep their state ===
    await browser.deleteSession();
    browser = null;
    await stopProcessTree(driver);
    driver = null;
    await sleep(400);

    driver = spawnDriver(tauriDriver, nativeDriver);
    await waitForDriver(`http://${HOST}:${DRIVER_PORT}`);
    browser = await startSession();
    await browser.setWindowSize(1100, 720);
    await browser.waitUntil(
      async () =>
        browser.execute(() =>
          Boolean(
            window.__TAURI_INTERNALS__?.invoke &&
              document.querySelector("h1")?.textContent?.trim() === "Restore",
          ),
        ),
      { timeout: 25000, timeoutMsg: "App did not restart onto Restore" },
    );
    await installTelemetry(browser);
    await clickNav(browser, "Queue");
    await browser.waitUntil(
      async () => (await browser.$$(".queue-row")).length >= 2,
      { timeout: 15000, timeoutMsg: "Finished jobs did not appear after restart" },
    );
    const restartJobs = await browser.execute(() => {
      return [...document.querySelectorAll(".queue-row")].map((row) => ({
        name:
          row.querySelector(".queue-row-name")?.textContent?.trim() ??
          row.textContent?.trim() ??
          "",
        chips: [...row.querySelectorAll(".status-chip")].map((c) => c.textContent?.trim() ?? ""),
      }));
    });
    measurements.restartJobs = restartJobs;
    const cpuRestart = restartJobs.find((j) => j.name.includes("cpu-track.wav"));
    const cancelRestart = restartJobs.find((j) => j.name.includes("cancel-track.wav"));
    if (!cpuRestart?.chips.some((c) => c.includes("Done"))) {
      throw new Error(`Restarted CPU job missing Done state: ${JSON.stringify(restartJobs)}`);
    }
    if (!cancelRestart?.chips.some((c) => c.includes("Cancelled"))) {
      throw new Error(`Restarted cancelled job missing Cancelled state: ${JSON.stringify(restartJobs)}`);
    }
    if (measurements.gpuRestore?.offered) {
      const gpuRestart = restartJobs.find((j) => j.name.includes("gpu-track.wav"));
      if (!gpuRestart?.chips.some((c) => c.includes("Done"))) {
        throw new Error(`Restarted GPU job missing Done state: ${JSON.stringify(restartJobs)}`);
      }
    }
    await saveShot(browser, "08-restart-queue.png", measurements);
    await checkTelemetry(browser, "restart-queue", measurements);

    console.log(JSON.stringify(measurements, null, 2));
  } finally {
    try {
      writeFileSync(REPORT_FILE, JSON.stringify(measurements, null, 2), "utf8");
    } catch {
      // ignore report write failure during cleanup
    }
    if (browser) {
      await browser.deleteSession().catch(() => {});
    }
    if (driver) {
      await stopProcessTree(driver);
    }
  }
}

main().catch((err) => {
  console.error(`RESTORE_WALK_FAILED: ${err.message}`);
  process.exit(1);
});
