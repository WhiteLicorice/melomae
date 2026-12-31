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

const BASE_DRIVER_PORT = Number(process.env.E2E_DRIVER_PORT ?? "4466");
const BASE_NATIVE_PORT = Number(process.env.E2E_NATIVE_PORT ?? "4467");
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
const WORK_DIR = join(TARGET_DIR, "blind-e2e-work");
const SHOT_DIR = process.env.E2E_SHOT_DIR
  ? resolve(process.env.E2E_SHOT_DIR)
  : resolve(runRoot, ".claygo", "rep");
const REPORT_FILE = join(SHOT_DIR, "BP-blind-e2e-measurements.json");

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
  // All zeros so no audible sound can play on speakers.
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

async function setColorScheme(browser, port, scheme) {
  const ok = await cdpExecute(browser, port, "Emulation.setEmulatedMedia", {
    features: [{ name: "prefers-color-scheme", value: scheme }],
  });
  await sleep(180);
  const matchesDark = await browser.execute(
    () => window.matchMedia("(prefers-color-scheme: dark)").matches,
  );
  return { ok, matchesDark };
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

function seedBlindDb(dbPath, inWav, outWav) {
  const script = `
import hashlib, sqlite3, sys
db_path, in_wav, out_wav = sys.argv[1:4]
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
    "INSERT INTO history (input_path, input_sha256, output_path, verdict, settings, provenance, result, recorded_at, restore_ran, device) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    (in_wav, in_hash, out_wav, "restore", "chunk=20/1/1", "melomae=0.1.0 model=apollo sha256=abc device=gpu chunk=20/1/1 date=2026-12-30T00:00:00Z", "restored", 1798588800, 1, "gpu"),
)
conn.commit()
conn.close()
`;
  const res = spawnSync("python", ["-c", script, dbPath, inWav, outWav], {
    encoding: "utf8",
    windowsHide: true,
  });
  if (res.status !== 0) {
    throw new Error(`seedBlindDb failed: ${res.stderr}`);
  }
}

function countHistoryRows(dbPath) {
  const script = `
import sqlite3, sys
conn = sqlite3.connect(sys.argv[1])
count = conn.execute("SELECT COUNT(*) FROM history").fetchone()[0]
conn.close()
print(count)
`;
  const res = spawnSync("python", ["-c", script, dbPath], {
    encoding: "utf8",
    windowsHide: true,
  });
  if (res.status !== 0) {
    throw new Error(`countHistoryRows failed: ${res.stderr}`);
  }
  return Number(res.stdout.trim());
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

async function waitForSlotChecked(browser, slotLabel) {
  await browser.waitUntil(
    async () => {
      const el = await browser.$(
        `//div[@id='compare-blind-slot']//button[@role='radio' and normalize-space(.)='${slotLabel}']`,
      );
      return (await el.isExisting()) && (await el.getAttribute("aria-checked")) === "true";
    },
    { timeout: 5000, timeoutMsg: `Blind slot ${slotLabel} did not become checked` },
  );
}

async function scanBlindLeaks(browser, label) {
  const findings = await browser.execute(() => {
    const forbidden =
      /\b(source|restored|generated detail|flac|wav|opus|mp3|ogg|lufs|dB|gpu|cpu|silent-source|silent-restored|correct|incorrect|wrong|right(?!\s+arrow))\b/i;
    const hits = [];

    const mainText = document.body.textContent ?? "";
    const textMatch = mainText.match(forbidden);
    if (textMatch) {
      hits.push(`body.textContent matched: ${textMatch[0]}`);
    }
    if (/\bp\s*=/i.test(mainText)) {
      hits.push("body.textContent matched p =");
    }

    if (document.querySelector(".compare-offset")) {
      hits.push(".compare-offset is mounted");
    }
    if (document.querySelector(".compare-paths")) {
      hits.push(".compare-paths is mounted");
    }
    if (document.querySelector("#compare-generated-label")) {
      hits.push("#compare-generated-label is mounted");
    }

    const switchEl = document.querySelector("#compare-volume-matching");
    if (!switchEl || !switchEl.checked || !switchEl.disabled) {
      hits.push(
        `volume matching switch invalid: checked=${switchEl?.checked} disabled=${switchEl?.disabled}`,
      );
    }

    const attrs = ["aria-label", "title", "alt", "placeholder", "aria-valuetext"];
    for (const el of document.querySelectorAll("*")) {
      for (const attr of attrs) {
        const val = el.getAttribute(attr);
        if (!val) continue;
        const m = val.match(forbidden);
        if (m) {
          hits.push(`${el.tagName}[${attr}] matched: ${m[0]} (${val})`);
        }
      }
      for (const refAttr of ["aria-labelledby", "aria-describedby"]) {
        const raw = el.getAttribute(refAttr);
        if (!raw) continue;
        for (const id of raw.split(/\s+/)) {
          const target = document.getElementById(id);
          if (!target) continue;
          const m = (target.textContent ?? "").match(forbidden);
          if (m) {
            hits.push(`${el.tagName}[${refAttr}->#${id}] matched: ${m[0]}`);
          }
        }
      }
    }

    return {
      hits,
      heading: document.querySelector("#heading-compare")?.textContent?.trim() ?? null,
    };
  });

  if (findings.hits.length > 0) {
    throw new Error(`Blind leak scan failed (${label}): ${findings.hits.join("; ")}`);
  }
  if (findings.heading !== "Blind test") {
    throw new Error(`Blind heading mismatch (${label}): got '${findings.heading}'`);
  }
  return findings;
}

async function run() {
  mkdirSync(SHOT_DIR, { recursive: true });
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
  writeSilentWav(inWav, 12);
  writeSilentWav(outWav, 12);

  let driver = null;
  let browser = null;
  let runError = null;
  const screenshots = [];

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

    seedBlindDb(dbPath, inWav, outWav);
    const historyBefore = countHistoryRows(dbPath);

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
    await browser.setWindowSize(1100, 720);

    const queueNav = await browser.$("//nav[@aria-label='Primary']//button[normalize-space(.)='Queue']");
    await queueNav.click();
    await browser.waitUntil(
      async () => (await browser.$("#heading-queue")).isDisplayed(),
      { timeout: 10000 },
    );

    const compareBtn = await browser.$("[data-compare-source='job:101']");
    await compareBtn.waitForExist({ timeout: 10000 });
    await compareBtn.click();
    await browser.waitUntil(
      async () => {
        const el = await browser.$("[role='radiogroup'][aria-label='Version']");
        return (await el.isExisting()) && (await el.isDisplayed());
      },
      { timeout: 15000, timeoutMsg: "Compare session did not become ready" },
    );

    // Start blind test using M shortcut.
    await browser.keys("m");
    await browser.waitUntil(
      async () => (await browser.execute(() => document.body.textContent ?? "")).includes("Trial 1"),
      { timeout: 5000, timeoutMsg: "Key M did not start blind test" },
    );
    await waitForSlotChecked(browser, "X");

    // Listen to A, B, and X using keyboard shortcuts.
    await browser.keys("a");
    await waitForSlotChecked(browser, "A");
    await browser.keys("b");
    await waitForSlotChecked(browser, "B");
    await browser.keys("x");
    await waitForSlotChecked(browser, "X");

    // Leak scan during trial 1.
    await scanBlindLeaks(browser, "trial-1");

    // Trial 1: synchronous double click on Answer A must advance exactly one trial (R76 F4).
    await browser.execute(() => {
      const btn = [...document.querySelectorAll("button")].find(
        (b) => b.textContent?.trim() === "Answer A",
      );
      if (!btn) throw new Error("Answer A button missing");
      btn.focus();
      btn.click();
      btn.click();
    });
    await browser.waitUntil(
      async () => {
        const text = await browser.execute(() => document.body.textContent ?? "");
        return text.includes("Trial 2") && text.includes("Trial 1 recorded");
      },
      { timeout: 5000, timeoutMsg: "Double click on Answer A did not advance to Trial 2" },
    );
    await sleep(300);
    const afterDoubleClick = await browser.execute(() => ({
      text: document.body.textContent ?? "",
      activeText: document.activeElement?.textContent?.trim() ?? null,
    }));
    if (!afterDoubleClick.text.includes("Trial 2") || afterDoubleClick.text.includes("Trial 3")) {
      throw new Error(`R76 F4 failed: double click on Answer A did not stay at Trial 2`);
    }
    if (afterDoubleClick.activeText !== "Answer A") {
      throw new Error(`R76 F4 focus failed: expected Answer A, got '${afterDoubleClick.activeText}'`);
    }
    await waitForSlotChecked(browser, "X");

    // Capture real-app active blind screenshots (light & dark).
    const activeLightTheme = await setColorScheme(browser, DRIVER_PORT, "light");
    const activeLightPath = join(SHOT_DIR, "BP-blind-native-active-light-1100x720.png");
    await browser.saveScreenshot(activeLightPath);
    screenshots.push({ name: "active-light", path: activeLightPath, ...activeLightTheme });

    const activeDarkTheme = await setColorScheme(browser, DRIVER_PORT, "dark");
    const activeDarkPath = join(SHOT_DIR, "BP-blind-native-active-dark-1100x720.png");
    await browser.saveScreenshot(activeDarkPath);
    screenshots.push({ name: "active-dark", path: activeDarkPath, ...activeDarkTheme });

    await setColorScheme(browser, DRIVER_PORT, "light");

    await scanBlindLeaks(browser, "trial-2-after-first-answer");

    // Trial 2: synchronous double key '1' must advance exactly one trial (R76 F4).
    await browser.execute(() => {
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "1", bubbles: true, cancelable: true }));
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "1", bubbles: true, cancelable: true }));
    });
    await browser.waitUntil(
      async () => (await browser.execute(() => document.body.textContent ?? "")).includes("Trial 3"),
      { timeout: 5000, timeoutMsg: "Double key 1 did not advance to Trial 3" },
    );
    await sleep(300);
    const afterDoubleKey = await browser.execute(() => document.body.textContent ?? "");
    if (!afterDoubleKey.includes("Trial 3") || afterDoubleKey.includes("Trial 4")) {
      throw new Error("R76 F4 failed: double key 1 did not stay at Trial 3");
    }
    await waitForSlotChecked(browser, "X");

    await (await browser.$("//button[normalize-space(.)='Answer A']")).click();
    await browser.waitUntil(
      async () => (await browser.execute(() => document.body.textContent ?? "")).includes("Trial 4"),
      { timeout: 5000, timeoutMsg: "Trial 3 answer (button A) did not advance" },
    );

    await (await browser.$("//button[normalize-space(.)='Answer B']")).click();
    await browser.waitUntil(
      async () => (await browser.execute(() => document.body.textContent ?? "")).includes("Trial 5"),
      { timeout: 5000, timeoutMsg: "Trial 4 answer (button B) did not advance" },
    );

    await browser.keys("1");
    await browser.waitUntil(
      async () => {
        const text = await browser.execute(() => document.body.textContent ?? "");
        return text.includes("Trial 6") && text.includes("Trial 5 recorded");
      },
      { timeout: 5000, timeoutMsg: "Trial 5 answer did not advance to Trial 6" },
    );
    await waitForSlotChecked(browser, "X");

    // Reload during the blind session: attachCompare must keep Trial 6 and blind mode.
    await browser.refresh();
    await browser.waitUntil(
      async () => (await browser.execute(() => document.body.textContent ?? "")).includes("Trial 6"),
      { timeout: 15000, timeoutMsg: "Reload did not reattach to blind session at Trial 6" },
    );
    await waitForSlotChecked(browser, "X");
    await scanBlindLeaks(browser, "trial-6-after-reload");

    // Start playback so End test proves it stops playback (R76 F6).
    await browser.execute(() => {
      const btn = [...document.querySelectorAll("button")].find(
        (b) => b.textContent?.trim() === "Play",
      );
      if (btn) btn.click();
    });
    await browser.waitUntil(
      async () =>
        browser.execute(() =>
          [...document.querySelectorAll("button")].some((b) => b.textContent?.trim() === "Pause"),
        ),
      { timeout: 5000, timeoutMsg: "Playback did not start before End test" },
    );

    // End test and verify focus lands on result heading (R76 F7).
    await (await browser.$("//button[normalize-space(.)='End test']")).click();
    await browser.waitUntil(
      async () => (await browser.execute(() => document.body.textContent ?? "")).includes("Blind test result"),
      { timeout: 5000, timeoutMsg: "End test did not show Blind test result" },
    );
    const activeAfterEnd = await browser.execute(() => document.activeElement?.id ?? null);
    if (activeAfterEnd !== "compare-blind-result-heading") {
      throw new Error(`R76 F7 failed: expected focus on compare-blind-result-heading, got '${activeAfterEnd}'`);
    }

    const resultCheck = await browser.execute(() => {
      const text = document.body.textContent ?? "";
      const marks = document.querySelectorAll(".compare-result-mark");
      return {
        text,
        markCount: marks.length,
        hasScore: /[0-5] of 5 correct/.test(text),
        hasP: /p = (?:1|< 0\.0001|\d+\.\d+)/.test(text),
        hasA: /A was (Source|Restored)/.test(text),
      };
    });
    if (resultCheck.markCount !== 5 || !resultCheck.hasScore || !resultCheck.hasP || !resultCheck.hasA) {
      throw new Error(`Five-trial result check failed: ${JSON.stringify(resultCheck)}`);
    }

    const resLightTheme = await setColorScheme(browser, DRIVER_PORT, "light");
    const resLightPath = join(SHOT_DIR, "BP-blind-native-result-light-1100x720.png");
    await browser.saveScreenshot(resLightPath);
    screenshots.push({ name: "result-light", path: resLightPath, ...resLightTheme });

    const resDarkTheme = await setColorScheme(browser, DRIVER_PORT, "dark");
    const resDarkPath = join(SHOT_DIR, "BP-blind-native-result-dark-1100x720.png");
    await browser.saveScreenshot(resDarkPath);
    screenshots.push({ name: "result-dark", path: resDarkPath, ...resDarkTheme });

    await setColorScheme(browser, DRIVER_PORT, "light");

    // Keys on result screen must NOT drive the hidden player (R76 F6).
    await browser.execute(() => {
      document.getElementById("compare-blind-result-heading")?.focus();
    });
    await browser.keys([" ", "ArrowRight", "a", "b", "x", "1", "2", "m"]);
    await sleep(250);
    await (await browser.$("//button[normalize-space(.)='Back to compare']")).click();
    await browser.waitUntil(
      async () =>
        (await browser.$("[role='radiogroup'][aria-label='Version']")).isDisplayed(),
      { timeout: 5000, timeoutMsg: "Back to compare did not restore normal player" },
    );
    const afterResultKeys = await browser.execute(() => {
      const slider = document.querySelector("#compare-position-slider");
      const hasPause = [...document.querySelectorAll("button")].some(
        (b) => b.textContent?.trim() === "Pause",
      );
      return {
        hasPause,
        posMs: Number(slider?.getAttribute("aria-valuenow") ?? "-1"),
      };
    });
    if (afterResultKeys.hasPause) {
      throw new Error("R76 F6 failed: playback was running behind or after the result screen");
    }
    if (afterResultKeys.posMs >= 5000) {
      throw new Error(`R76 F6 failed: ArrowRight seeked hidden player to ${afterResultKeys.posMs} ms`);
    }

    // Zero-trial session via Blind test -> End test, then Space on focused Test again.
    await (await browser.$("//button[normalize-space(.)='Blind test']")).click();
    await browser.waitUntil(
      async () => (await browser.execute(() => document.body.textContent ?? "")).includes("Trial 1"),
      { timeout: 5000, timeoutMsg: "Blind test did not start Trial 1" },
    );
    await (await browser.$("//button[normalize-space(.)='End test']")).click();
    await browser.waitUntil(
      async () => (await browser.execute(() => document.body.textContent ?? "")).includes("No trials completed"),
      { timeout: 5000, timeoutMsg: "Zero-trial end did not show No trials completed" },
    );
    const zeroFocus = await browser.execute(() => document.activeElement?.id ?? null);
    if (zeroFocus !== "compare-blind-result-heading") {
      throw new Error(`R76 F7 failed on zero-trial result: focus was '${zeroFocus}'`);
    }
    const zeroCheck = await browser.execute(() => {
      const text = document.body.textContent ?? "";
      return {
        hasNoTrials: text.includes("No trials completed"),
        hasP: /\bp\s*=/i.test(text),
        hasA: /A was (Source|Restored)/.test(text),
      };
    });
    if (!zeroCheck.hasNoTrials || zeroCheck.hasP || !zeroCheck.hasA) {
      throw new Error(`Zero-trial check failed: ${JSON.stringify(zeroCheck)}`);
    }

    const zeroPath = join(SHOT_DIR, "BP-blind-native-zero-light-1100x720.png");
    await browser.saveScreenshot(zeroPath);
    screenshots.push({ name: "zero-light", path: zeroPath });

    // Space on focused Test again button activates it natively (R76 F6).
    const testAgainBtn = await browser.$("//button[normalize-space(.)='Test again']");
    await browser.execute((el) => el.focus(), testAgainBtn);
    await browser.keys(" ");
    await browser.waitUntil(
      async () => (await browser.execute(() => document.body.textContent ?? "")).includes("Trial 1"),
      { timeout: 5000, timeoutMsg: "Space on focused Test again did not start Trial 1" },
    );
    await (await browser.$("//button[normalize-space(.)='Back to Queue']")).click();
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
    await (await browser.$("[data-compare-source='job:101']")).click();
    await browser.waitUntil(
      async () => {
        const el = await browser.$("[role='radiogroup'][aria-label='Version']");
        return (await el.isExisting()) && (await el.isDisplayed());
      },
      { timeout: 15000, timeoutMsg: "Returning after blind leave did not reopen normal compare" },
    );

    const historyAfter = countHistoryRows(dbPath);
    if (historyAfter !== historyBefore) {
      throw new Error(`Blind session altered history count: ${historyBefore} -> ${historyAfter}`);
    }

    const report = {
      passed: true,
      appBinary: APP_BINARY,
      historyBefore,
      historyAfter,
      resultCheck: {
        markCount: resultCheck.markCount,
        hasScore: resultCheck.hasScore,
        hasP: resultCheck.hasP,
        hasA: resultCheck.hasA,
      },
      zeroCheck,
      screenshots,
    };
    writeFileSync(REPORT_FILE, `${JSON.stringify(report, null, 2)}\n`, "utf8");
    console.log(`Blind E2E passed. Measurements written to ${REPORT_FILE}`);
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
      const msg = `Real app data changed during blind E2E: ${changedReal.join(", ")}`;
      if (runError) console.error(msg);
      else throw new Error(msg);
    }
  }
}

run().catch((error) => {
  console.error(error);
  process.exit(1);
});
