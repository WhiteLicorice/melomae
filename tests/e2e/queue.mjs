import { spawn, spawnSync } from "node:child_process";
import { createServer } from "node:http";
import {
  existsSync,
  mkdirSync,
  readFileSync,
  readdirSync,
  renameSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { remote } from "webdriverio";

import {
  assertE2eBinary,
  assertWebView2MatchesDriver,
  decodePng,
  formatPaintedColor,
  pngPixel,
  samePaintedColor,
} from "./preflight.mjs";

const __dirname = dirname(fileURLToPath(import.meta.url));
const repoRoot = resolve(__dirname, "..", "..");

const BASE_DRIVER_PORT = Number(process.env.E2E_DRIVER_PORT ?? "4446");
const BASE_NATIVE_PORT = Number(process.env.E2E_NATIVE_PORT ?? "4447");
let DRIVER_PORT = BASE_DRIVER_PORT;
let NATIVE_PORT = BASE_NATIVE_PORT;
let driverLaunchCount = 0;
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

async function waitActiveLabelChange(browser, previousLabel, timeoutMsg) {
  const deadline = Date.now() + 2000;
  let label = await browser.execute(
    () => document.activeElement?.getAttribute("aria-label") ?? null,
  );
  while ((label === null || label === previousLabel) && Date.now() < deadline) {
    await sleep(100);
    label = await browser.execute(
      () => document.activeElement?.getAttribute("aria-label") ?? null,
    );
  }
  if (label === null || label === previousLabel) {
    throw new Error(timeoutMsg);
  }
  return label;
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

async function setColorScheme(browser, value, options = {}) {
  return setEmulatedMedia(browser, options.port ?? DRIVER_PORT, value, options);
}

async function setEmulatedMedia(browser, port, value, options = {}) {
  const features = [{ name: "prefers-color-scheme", value }];
  if (options.forcedColors === true) {
    features.push({ name: "forced-colors", value: "active" });
  }
  for (const endpoint of ["ms/cdp/execute", "goog/cdp/execute"]) {
    const res = await fetch(
      `http://${HOST}:${port}/session/${browser.sessionId}/${endpoint}`,
      {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({
          cmd: "Emulation.setEmulatedMedia",
          params: { features },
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

function parseCssRgb(value) {
  const match = /rgba?\((\d+),\s*(\d+),\s*(\d+)/.exec(value ?? "");
  return match ? [Number(match[1]), Number(match[2]), Number(match[3]), 255] : null;
}

function samePaintedColorName(first, second) {
  const a = parseCssRgb(first);
  const b = parseCssRgb(second);
  if (a && b) return samePaintedColor(a, b);
  return first === second;
}

function cssColorsDiffer(first, second) {
  const a = parseCssRgb(first);
  const b = parseCssRgb(second);
  if (a && b) return !samePaintedColor(a, b);
  return first !== second;
}

async function assertForcedProgressFill(browser, label, options = {}) {
  const sizes = options.sizes ?? [
    { name: "1100x720", width: 1100, height: 720 },
    { name: "800x600-200pct", width: 400, height: 300 },
  ];
  const records = [];
  for (const theme of ["light", "dark"]) {
    const ok = await setColorScheme(browser, theme, {
      forcedColors: true,
      port: options.port,
    });
    if (!ok) throw new Error(`Failed to set forced colors ${theme}`);
    for (const size of sizes) {
      await browser.setWindowSize(size.width, size.height);
      await sleep(250);
      await browser.execute(() => {
        document
          .querySelector(".queue-active-card .progress-track")
          ?.scrollIntoView({ block: "center", inline: "center" });
      });
      await sleep(200);
      const metrics = await browser.execute(() => {
        const track = document.querySelector(".queue-active-card .progress-track");
        const fill = track?.querySelector(".progress-fill");
        if (!track || !fill) return null;
        const tr = track.getBoundingClientRect();
        const fr = fill.getBoundingClientRect();
        const cs = getComputedStyle(fill);
        const ts = getComputedStyle(track);
        const percent = Number.parseFloat(fill.style.width);
        const expectedWidth = ((tr.width - 2) * percent) / 100;
        return {
          innerWidth: window.innerWidth,
          innerHeight: window.innerHeight,
          track: { left: tr.left, top: tr.top, width: tr.width, height: tr.height },
          fill: {
            left: fr.left,
            top: fr.top,
            width: fr.width,
            height: fr.height,
            background: cs.backgroundColor,
            opacity: cs.opacity,
            expectedWidth,
            styleWidth: fill.style.width,
          },
          trackBackground: ts.backgroundColor,
          trackBorder: ts.borderTopColor,
          forcedActive: window.matchMedia("(forced-colors: active)").matches,
        };
      });
      if (!metrics) {
        throw new Error(`Forced-colors progress bar missing in ${label}-${theme}-${size.name}`);
      }
      if (!metrics.forcedActive) {
        throw new Error(`Forced colors did not activate in ${label}-${theme}-${size.name}`);
      }
      if (!(metrics.fill.width > 0) || metrics.fill.styleWidth === "0%") {
        throw new Error(
          `Progress fill has no painted width in ${label}-${theme}-${size.name}: ${JSON.stringify(metrics.fill)}`,
        );
      }
      if (Math.abs(metrics.fill.width - metrics.fill.expectedWidth) > 2) {
        throw new Error(
          `Progress fill width does not match its value in ${label}-${theme}-${size.name}: ${JSON.stringify(metrics.fill)}`,
        );
      }
      const shot = await browser.takeScreenshot();
      const png = decodePng(Buffer.from(shot, "base64"));
      const sx = png.width / metrics.innerWidth;
      const sy = png.height / metrics.innerHeight;
      const sample = (x, y) => pngPixel(png, x * sx, y * sy);
      const fillX = metrics.fill.left + Math.min(metrics.fill.width - 2, 6);
      const fillY = metrics.fill.top + metrics.fill.height / 2;
      const fillPixel = sample(fillX, fillY);
      const trackBackgroundPixel = parseCssRgb(metrics.trackBackground);
      let trackPixel;
      if (metrics.fill.width >= metrics.track.width - 3) {
        trackPixel = trackBackgroundPixel;
      } else {
        const trackX =
          metrics.fill.left +
          metrics.fill.width +
          Math.max(4, (metrics.track.width - metrics.fill.width) / 2);
        const trackY = metrics.track.top + metrics.track.height / 2;
        trackPixel = sample(trackX, trackY);
      }
      if (!trackPixel || samePaintedColor(fillPixel, trackPixel)) {
        throw new Error(
          `Forced-colors progress fill and track have the same painted color in ${label}-${theme}-${size.name}: ` +
            `fill ${formatPaintedColor(fillPixel)} at (${Math.round(fillX)}, ${Math.round(fillY)}), ` +
            `track ${trackPixel ? formatPaintedColor(trackPixel) : "missing"}`,
        );
      }
      if (!cssColorsDiffer(metrics.fill.background, metrics.trackBackground)) {
        throw new Error(
          `Forced-colors progress fill and track share a computed color in ${label}-${theme}-${size.name}: ${JSON.stringify(metrics)}`,
        );
      }
      records.push({
        label,
        theme,
        size: size.name,
        fillStyleWidth: metrics.fill.styleWidth,
        fillBackground: metrics.fill.background,
        trackBackground: metrics.trackBackground,
        trackBorder: metrics.trackBorder,
        fillPixel: formatPaintedColor(fillPixel),
        trackPixel: trackPixel ? formatPaintedColor(trackPixel) : null,
      });
    }
  }
  await setColorScheme(browser, "light", { port: options.port });
  return records;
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

async function navToQueue(browser) {
  const btn = await browser.$("//nav[@aria-label='Primary']//button[normalize-space(.)='Queue']");
  await btn.click();
  await browser.waitUntil(
    async () => (await browser.$("#heading-queue")).isDisplayed(),
    { timeout: 10000 },
  );
  await sleep(150);
}

async function assertNoRowLabelButtonOverlap(browser, where) {
  const issues = await browser.execute(() => {
    const found = [];
    const rows = document.querySelectorAll(".queue-row, .queue-active-card");
    for (const row of rows) {
      const controls = [
        ...row.querySelectorAll("button, a[href], input, select, textarea"),
      ].filter((el) => {
        const r = el.getBoundingClientRect();
        return r.width > 0 && r.height > 0;
      });
      const labels = [...row.querySelectorAll("*")].filter((el) => {
        if (el.children.length > 0) return false;
        if (el.closest("button, a[href], input, select, textarea")) return false;
        const text = (el.textContent ?? "").trim();
        if (text.length === 0) return false;
        const r = el.getBoundingClientRect();
        return r.width > 0 && r.height > 0;
      });
      for (const label of labels) {
        const l = label.getBoundingClientRect();
        for (const control of controls) {
          const c = control.getBoundingClientRect();
          const overlapX =
            Math.min(l.right, c.right) - Math.max(l.left, c.left);
          const overlapY =
            Math.min(l.bottom, c.bottom) - Math.max(l.top, c.top);
          if (overlapX > 0.5 && overlapY > 0.5) {
            found.push({
              kind: "overlap",
              label: label.textContent.trim().slice(0, 80),
              control: (
                control.textContent ??
                control.getAttribute("aria-label") ??
                ""
              )
                .trim()
                .slice(0, 80),
              overlapX: Math.round(overlapX),
              overlapY: Math.round(overlapY),
            });
          }
        }
      }
    }
    for (const verdict of document.querySelectorAll(".queue-verdict-label")) {
      if (verdict.scrollWidth > verdict.clientWidth + 1) {
        found.push({
          kind: "clipped-verdict",
          label: verdict.textContent.trim(),
          clientWidth: verdict.clientWidth,
          scrollWidth: verdict.scrollWidth,
        });
      }
    }
    return found;
  });
  if (issues.length > 0) {
    throw new Error(
      `Queue label check failed in ${where}: ${JSON.stringify(issues)}`,
    );
  }
}

async function assertQueueRowNameSpace(browser, where) {
  const issues = await browser.execute(() => {
    const found = [];
    const width = window.innerWidth;
    const twoLine = width <= 1249;
    for (const row of document.querySelectorAll(".queue-row")) {
      const name = row.querySelector(".queue-row-name");
      if (!name) continue;
      const nr = name.getBoundingClientRect();
      if (width >= 800 && nr.width < 280 - 0.5) {
        found.push(
          `name width ${nr.width.toFixed(1)} < 280: "${name.textContent?.trim().slice(0, 60)}"`,
        );
      }
      if (twoLine) {
        const meta = row.querySelector(".queue-row-meta-group");
        if (meta && meta.children.length > 0) {
          const mr = meta.getBoundingClientRect();
          if (mr.width > 0 && mr.top < nr.bottom - 1) {
            found.push(
              `meta row sits beside or above the name: metaTop=${mr.top.toFixed(1)} nameBottom=${nr.bottom.toFixed(1)}`,
            );
          }
        }
        const message = row.querySelector(".queue-row-message");
        if (message && meta) {
          const mr = meta.getBoundingClientRect();
          const mr2 = message.getBoundingClientRect();
          if (mr.width > 0 && mr2.width > 0 && mr2.top < mr.bottom - 1) {
            found.push(
              `failed row message sits beside or above the meta row: messageTop=${mr2.top.toFixed(1)} metaBottom=${mr.bottom.toFixed(1)}`,
            );
          }
        }
      }
    }
    if (width >= 800) {
      for (const card of document.querySelectorAll(".queue-active-card")) {
        const title = card.querySelector(".queue-filename");
        if (!title) continue;
        const tr = title.getBoundingClientRect();
        if (tr.width < 280 - 0.5) {
          found.push(
            `active card title width ${tr.width.toFixed(1)} < 280: "${title.textContent?.trim().slice(0, 60)}"`,
          );
        }
        const meta = card.querySelector(".queue-meta-row");
        if (meta) {
          const mr = meta.getBoundingClientRect();
          if (mr.top < tr.bottom - 1) {
            found.push("active card meta row sits above the title");
          }
        }
      }
    }
    return found;
  });
  if (issues.length > 0) {
    throw new Error(
      `Queue name space check failed in ${where}: ${JSON.stringify(issues)}`,
    );
  }
}

async function assertQueueViewportFit(browser, where, requireScrollbar = false) {
  const issues = await browser.execute((needScrollbar) => {
    const found = [];
    const viewport = document.querySelector(".queue-list-viewport");
    if (!viewport) {
      return found;
    }
    const rect = viewport.getBoundingClientRect();
    const scrollbar = viewport.offsetWidth - viewport.clientWidth;
    const clientLeft = rect.left + viewport.clientLeft;
    const clientRight = clientLeft + viewport.clientWidth;
    if (needScrollbar && scrollbar <= 0) {
      found.push(`expected a vertical scrollbar, got width ${scrollbar}`);
    }
    const visible = (el) => {
      const style = getComputedStyle(el);
      if (style.display === "none" || style.visibility === "hidden") return false;
      const r = el.getBoundingClientRect();
      if (r.width <= 1 && r.height <= 1 && style.position === "absolute") return false;
      return r.width > 0 && r.height > 0;
    };
    const check = (el, kind) => {
      if (!visible(el)) return;
      const r = el.getBoundingClientRect();
      if (r.right > clientRight + 0.5) {
        found.push(
          `${kind} "${(el.textContent ?? el.getAttribute("aria-label") ?? "").trim().slice(0, 40)}" right ${r.right.toFixed(1)} > client right ${clientRight.toFixed(1)} (scrollbar ${scrollbar})`,
        );
      }
      if (r.left < clientLeft - 0.5) {
        found.push(
          `${kind} "${(el.textContent ?? el.getAttribute("aria-label") ?? "").trim().slice(0, 40)}" left ${r.left.toFixed(1)} < client left ${clientLeft.toFixed(1)}`,
        );
      }
    };
    const cellSelector =
      ".queue-row-name, .queue-row-meta-group, .queue-row-col, .queue-row-message, .queue-row-actions, .queue-row-details, .queue-filename, .queue-meta-row";
    for (const row of document.querySelectorAll(".queue-row, .queue-active-card")) {
      if (!visible(row)) continue;
      check(row, "row");
      for (const cell of row.querySelectorAll(cellSelector)) {
        check(cell, "cell");
      }
    }
    return found;
  }, requireScrollbar);
  if (issues.length > 0) {
    throw new Error(
      `Queue viewport fit check failed in ${where}: ${issues.join("; ")}`,
    );
  }
}

async function captureMatrix(browser, label, measurements, options = {}) {
  for (const theme of ["light", "dark"]) {
    const ok = await setColorScheme(browser, theme);
    if (!ok) throw new Error(`Failed to set color scheme ${theme}`);
    for (const size of SIZES) {
      await browser.setWindowSize(size.width, size.height);
      await sleep(200);
      const layout = await browser.execute(() => ({
        scrollWidth: document.documentElement.scrollWidth,
        clientWidth: document.documentElement.clientWidth,
        scrollHeight: document.documentElement.scrollHeight,
        clientHeight: document.documentElement.clientHeight,
        virtualRows: document.querySelectorAll("[data-virtual-job]").length,
      }));
      if (layout.scrollWidth > layout.clientWidth) {
        throw new Error(
          `Horizontal overflow in queue-${label}-${theme}-${size.name}: ${layout.scrollWidth} > ${layout.clientWidth}`,
        );
      }
      if (layout.scrollHeight > layout.clientHeight) {
        throw new Error(
          `Document scrolls in queue-${label}-${theme}-${size.name}: ${layout.scrollHeight} > ${layout.clientHeight}`,
        );
      }
      await assertNoRowLabelButtonOverlap(
        browser,
        `queue-${label}-${theme}-${size.name}`,
      );
      await assertQueueRowNameSpace(
        browser,
        `queue-${label}-${theme}-${size.name}`,
      );
      await assertQueueViewportFit(
        browser,
        `queue-${label}-${theme}-${size.name}`,
        options.requireScrollbar === true,
      );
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
elif mode == "1000":
    rows = []
    for i in range(1, 1001):
        rows.append((i, f"D:\\\\Music\\\\song-{i:04d}.mp3", f"D:\\\\Out\\\\song-{i:04d}.flac", 1, "queued", None, 1700000000 + i, "restore", None, None))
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
  const crashInDir = join(WORK_DIR, "in-crash");
  const crashOutDir = join(WORK_DIR, "out-crash");
  for (const d of [inDir, outDir, cancelInDir, cancelOutDir, crashInDir, crashOutDir]) {
    mkdirSync(d, { recursive: true });
  }

  // Short WAVs for completed restore-off batch
  for (let i = 1; i <= 3; i++) {
    writeSineWav(join(inDir, `short-${i}.wav`), 0.5);
  }
  // Longer WAVs for single Cancel + Cancel all test (Opus encode gives plenty of time to click)
  for (let i = 1; i <= 3; i++) {
    writeSineWav(join(cancelInDir, `long-${i}.wav`), 120);
  }
  // Crash-and-Continue batch: 1 short WAV finishes first, 3 medium Opus WAVs leave work waiting on kill
  writeSineWav(join(crashInDir, "crash-1.wav"), 0.5);
  for (let i = 2; i <= 4; i++) {
    writeSineWav(join(crashInDir, `crash-${i}.wav`), 5);
  }

  const measurements = {
    appBinary: APP_BINARY,
    e2eDataDir: E2E_DATA_DIR,
    restoreOffBatch: null,
    cancelAllTest: null,
    continueAfterCrashTest: null,
    screenshots: [],
    virtual500RowsRendered: null,
    virtual500KeyboardNav: null,
  };

  let driver = spawnDriver();
  let browser = null;
  let driverStderr = "";
  let runError = null;
  driver.stderr.on("data", (chunk) => {
    driverStderr += chunk.toString();
  });

  try {
    await waitForDriver(`http://${HOST}:${DRIVER_PORT}`);
    browser = await startSession();
    const dbPath = join(E2E_DATA_DIR, "melomae.db");
    await waitForFile(dbPath);
    await markSetupComplete(browser);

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
        const invoke = window.__TAURI_INTERNALS__.invoke;
        await invoke("set_settings", {
          patch: { outputFolder: folder, outputFormat: "flac" },
        });
        await new Promise((resolveDone, rejectDone) => {
          const scanCb = window.__TAURI_INTERNALS__.transformCallback((raw) => {
            const event = raw && typeof raw === "object" && "message" in raw ? raw.message : raw;
            if (event?.payload?.kind === "scanFinished") resolveDone();
            else if (event?.payload?.kind === "failed") rejectDone(new Error(JSON.stringify(event.payload.error)));
          });
          invoke("start_scan", { roots: [rootDir], onEvent: `__CHANNEL__:${scanCb}` }).catch(rejectDone);
        });
        const id = window.__TAURI_INTERNALS__.transformCallback(() => {});
        await invoke("start_batch", {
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
        const invoke = window.__TAURI_INTERNALS__.invoke;
        await invoke("set_settings", {
          patch: { outputFolder: folder, outputFormat: "opus" },
        });
        await new Promise((resolveDone, rejectDone) => {
          const scanCb = window.__TAURI_INTERNALS__.transformCallback((raw) => {
            const event = raw && typeof raw === "object" && "message" in raw ? raw.message : raw;
            if (event?.payload?.kind === "scanFinished") resolveDone();
            else if (event?.payload?.kind === "failed") rejectDone(new Error(JSON.stringify(event.payload.error)));
          });
          invoke("start_scan", { roots: [rootDir], onEvent: `__CHANNEL__:${scanCb}` }).catch(rejectDone);
        });
        const id = window.__TAURI_INTERNALS__.transformCallback(() => {});
        await invoke("start_batch", {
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
    await browser.setWindowSize(1100, 720);
    await sleep(200);
    await assertQueueRowNameSpace(browser, "queue-active-live-light-1100x720");
    await assertNoRowLabelButtonOverlap(browser, "queue-active-live-light-1100x720");
    await browser.saveScreenshot(join(SHOT_DIR, "queue-active-live-light-1100x720.png"));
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
    const confirmDialog = await browser.$("dialog[open]");
    await confirmDialog.waitForDisplayed({ timeout: 5000 });
    await sleep(150);
    await browser.saveScreenshot(join(SHOT_DIR, "queue-confirm-dialog-light-1100x720.png"));
    const confirmBtn = await confirmDialog.$(".//button[normalize-space(.)='Cancel all']");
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

    for (const mode of ["mixed", "one", "500", "1000"]) {
      seedDb(dbPath, mode);
      driver = spawnDriver();
      await waitForDriver(`http://${HOST}:${DRIVER_PORT}`);
      browser = await startSession();
      await markSetupComplete(browser);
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
        // Verify roving tabindex keyboard navigation reaches row 500 and returns home in WebView2.
        await browser.setWindowSize(1100, 720);
        await sleep(150);
        const firstRow = await browser.$("[data-virtual-job][tabindex='0']");
        const startLabel = await firstRow.getAttribute("aria-label");
        await browser.execute((el) => el.focus(), firstRow);
        await browser.keys("ArrowDown");
        await sleep(150);
        const afterDown = await waitActiveLabelChange(
          browser,
          startLabel,
          "ArrowDown did not move focus to the next row within 2000ms",
        );
        await browser.keys("PageDown");
        await sleep(150);
        const afterPageDown = await waitActiveLabelChange(
          browser,
          afterDown,
          "PageDown did not move focus within 2000ms",
        );
        await browser.keys("PageUp");
        await sleep(150);
        const afterPageUp = await waitActiveLabelChange(
          browser,
          afterPageDown,
          "PageUp did not move focus within 2000ms",
        );
        await browser.keys("End");
        await browser.waitUntil(
          async () => {
            const label = await browser.execute(
              () => document.activeElement?.getAttribute("aria-label") ?? null,
            );
            return label === "track-500.mp3";
          },
          { timeout: 10000, timeoutMsg: "End key did not scroll to and focus track-500.mp3" },
        );
        const atEnd = await browser.execute(
          () => document.activeElement?.getAttribute("aria-label") ?? null,
        );
        await browser.keys("Home");
        await browser.waitUntil(
          async () => {
            const label = await browser.execute(
              () => document.activeElement?.getAttribute("aria-label") ?? null,
            );
            return label === startLabel;
          },
          { timeout: 10000, timeoutMsg: `Home key did not return focus to ${startLabel}` },
        );
        const atHome = await browser.execute(
          () => document.activeElement?.getAttribute("aria-label") ?? null,
        );
        measurements.virtual500KeyboardNav = {
          startLabel,
          afterDown,
          afterPageDown,
          afterPageUp,
          atEnd,
          atHome,
        };
        if (afterDown === startLabel || afterPageDown === afterDown || atEnd !== "track-500.mp3" || atHome !== startLabel) {
          throw new Error(
            `Keyboard navigation failed on 500-row virtual list: ${JSON.stringify(measurements.virtual500KeyboardNav)}`,
          );
        }
      }
      if (mode === "1000") {
        await browser.setWindowSize(1100, 720);
        await sleep(250);
        const startAt = Date.now();
        const initial = await browser.execute(() => {
          const inner = document.querySelector(".queue-list-inner");
          const viewport = document.querySelector(".queue-list-viewport");
          const rows = [...document.querySelectorAll(".queue-row")];
          const heights = rows.map((row) => row.getBoundingClientRect().height);
          return {
            rendered: rows.length,
            rowHeight: heights.length > 0 ? heights[0] : 0,
            minHeight: heights.length > 0 ? Math.min(...heights) : 0,
            maxHeight: heights.length > 0 ? Math.max(...heights) : 0,
            innerHeight: inner ? inner.getBoundingClientRect().height : 0,
            scrollTop: viewport ? viewport.scrollTop : 0,
            scrollHeight: viewport ? viewport.scrollHeight : 0,
          };
        });
        if (initial.rendered === 0 || initial.rendered >= 80) {
          throw new Error(`Expected virtualized 1000-row count in 1..79, got ${initial.rendered}`);
        }
        if (
          Math.abs(initial.minHeight - initial.maxHeight) > 1 ||
          Math.abs(initial.rowHeight - 75) > 1
        ) {
          throw new Error(`Expected compact two-line row height 75, got ${JSON.stringify(initial)}`);
        }
        const expectedHeight = initial.rowHeight * 1000;
        if (Math.abs(initial.innerHeight - expectedHeight) > 2) {
          throw new Error(
            `1000-row list height mismatch: inner=${initial.innerHeight} expected=${expectedHeight}`,
          );
        }
        await browser.execute(() => {
          const viewport = document.querySelector(".queue-list-viewport");
          if (viewport) viewport.scrollTop = viewport.scrollHeight;
        });
        await browser.waitUntil(
          async () =>
            browser.execute(() => Boolean(document.querySelector("[data-job-id='1000']"))),
          { timeout: 5000, timeoutMsg: "1000-row list did not reach song-1000.mp3" },
        );
        const endMs = Date.now() - startAt;
        const atEnd = await browser.execute(() => {
          const viewport = document.querySelector(".queue-list-viewport");
          const rendered = [...document.querySelectorAll(".queue-row")].map((row) =>
            Number(row.getAttribute("data-job-id")),
          );
          return {
            scrollTop: viewport ? viewport.scrollTop : 0,
            scrollHeight: viewport ? viewport.scrollHeight : 0,
            renderedCount: rendered.length,
            maxId: rendered.length > 0 ? Math.max(...rendered) : 0,
          };
        });
        await sleep(250);
        const endStable = await browser.execute(() => {
          const viewport = document.querySelector(".queue-list-viewport");
          return viewport ? viewport.scrollTop : 0;
        });
        if (Math.abs(endStable - atEnd.scrollTop) > 1) {
          throw new Error(
            `1000-row scroll jumped at the end: ${atEnd.scrollTop} -> ${endStable}`,
          );
        }
        if (atEnd.renderedCount >= 80) {
          throw new Error(`Too many 1000-row items rendered: ${atEnd.renderedCount}`);
        }
        await browser.execute(() => {
          const viewport = document.querySelector(".queue-list-viewport");
          if (viewport) viewport.scrollTop = viewport.scrollHeight / 2;
        });
        await sleep(300);
        const middle = await browser.execute(() => {
          const viewport = document.querySelector(".queue-list-viewport");
          const ids = [...document.querySelectorAll(".queue-row")].map((row) =>
            Number(row.getAttribute("data-job-id")),
          );
          return {
            scrollTop: viewport ? viewport.scrollTop : 0,
            renderedCount: ids.length,
            minId: ids.length > 0 ? Math.min(...ids) : 0,
            maxId: ids.length > 0 ? Math.max(...ids) : 0,
          };
        });
        await sleep(250);
        const middleStable = await browser.execute(() => {
          const viewport = document.querySelector(".queue-list-viewport");
          return viewport ? viewport.scrollTop : 0;
        });
        if (Math.abs(middleStable - middle.scrollTop) > 1) {
          throw new Error(
            `1000-row scroll jumped in the middle: ${middle.scrollTop} -> ${middleStable}`,
          );
        }
        if (
          middle.renderedCount === 0 ||
          middle.renderedCount >= 80 ||
          middle.minId >= 500 ||
          middle.maxId <= 500
        ) {
          throw new Error(`1000-row middle scroll landed wrong: ${JSON.stringify(middle)}`);
        }
        measurements.virtual1000 = {
          initial,
          atEnd,
          middle,
          endStable,
          middleStable,
          elapsedMs: endMs,
        };
      }
      if (mode === "mixed") {
        // Also capture Details disclosure opened on the long error row
        await browser.setWindowSize(1100, 720);
        await sleep(150);
        const detailsBtn = await browser.$("button[aria-expanded]");
        await detailsBtn.click();
        await sleep(150);
        await browser.saveScreenshot(join(SHOT_DIR, "queue-mixed-error-open-light-1100x720.png"));
        await detailsBtn.click();
        await sleep(100);
      }
      const longListMode = mode === "500" || mode === "1000";
      await captureMatrix(browser, mode, measurements, {
        requireScrollbar: longListMode,
      });
      if (mode === "mixed" || longListMode) {
        await browser.execute(() => {
          const style = document.createElement("style");
          style.id = "e2e-wide-font";
          style.textContent =
            ':root { --font-ui: "DejaVu Sans", Verdana, sans-serif !important; }';
          document.head.appendChild(style);
        });
        await sleep(150);
        const wideChecks = [];
        for (const size of SIZES) {
          await browser.setWindowSize(size.width, size.height);
          await sleep(200);
          const layout = await browser.execute(() => ({
            scrollWidth: document.documentElement.scrollWidth,
            clientWidth: document.documentElement.clientWidth,
          }));
          if (layout.scrollWidth > layout.clientWidth) {
            throw new Error(
              `Horizontal overflow in queue-wide-${mode}-${size.name}: ${layout.scrollWidth} > ${layout.clientWidth}`,
            );
          }
          await assertNoRowLabelButtonOverlap(
            browser,
            `queue-${mode}-wide-${size.name}`,
          );
          await assertQueueRowNameSpace(
            browser,
            `queue-${mode}-wide-${size.name}`,
          );
          await assertQueueViewportFit(
            browser,
            `queue-${mode}-wide-${size.name}`,
            longListMode,
          );
          const file = join(SHOT_DIR, `queue-${mode}-wide-light-${size.name}.png`);
          await browser.saveScreenshot(file);
          wideChecks.push({ size: size.name, layout, file });
        }
        if (mode === "mixed") {
          measurements.wideFontChecks = wideChecks;
        } else {
          measurements.longListWideChecks = {
            ...(measurements.longListWideChecks ?? {}),
            [mode]: wideChecks,
          };
        }
        await browser.execute(() =>
          document.getElementById("e2e-wide-font")?.remove(),
        );
        await sleep(150);
      }
      await browser.deleteSession();
      browser = null;
      await stopProcessTree(driver);
      driver = null;
      await sleep(500);
    }

    // 5. Recorded event streams in the real WebView2 window (serving compiled dist/ with a
    //    recorded IPC replay stub so Tauri's non-writable __TAURI_INTERNALS__ lock is respected):
    //    (a) active GPU restore job above the fixed-column list
    //    (b) active job after GPU-to-CPU fallback ("CPU instead of GPU")
    const distDir = join(repoRoot, "dist");
    const makeReplayScript = (scene) => {
      const isFallback = scene === "active-fallback" || scene === "active-full-list";
      const isReading = scene === "active-reading";
      const isFullList = scene === "active-full-list";
      const isComplete = scene === "active-100";
      return `
<script>
(() => {
  const isFallback = ${isFallback ? "true" : "false"};
  const isReading = ${isReading ? "true" : "false"};
  const isFullList = ${isFullList ? "true" : "false"};
  const isComplete = ${isComplete ? "true" : "false"};
  const activePath = isFallback
    ? "D:\\\\Music\\\\Album\\\\04 - Live Session (Tape Master).mp3"
    : "D:\\\\Music\\\\Album\\\\01 - Midnight Signal.mp3";
  const longName = "D:\\\\Music\\\\VeryLongFolderNameThatGoesOnAndOn\\\\02_An_Extremely_Long_Audio_File_Name_To_Verify_Ellipsis_In_Its_Fixed_Column.mp3";
  const longErr = "decode error: symphonia::core::errors::Error::DecodeError: invalid MPEG audio frame header at byte offset 0x0048A21F";
  const jobs = [
    { id: 1, inputPath: activePath, outputPath: "D:\\\\Out\\\\active.flac", restoreEnabled: true, state: isReading ? "decoding" : "restoring", error: null, createdAt: 1700000001, verdict: "restore", settings: "chunk=20/1/1", provenance: null },
    { id: 2, inputPath: longName, outputPath: null, restoreEnabled: true, state: "queued", error: null, createdAt: 1700000002, verdict: "restore", settings: null, provenance: null },
    { id: 3, inputPath: "D:\\\\Music\\\\Finished Song.mp3", outputPath: "D:\\\\Out\\\\Finished Song.flac", restoreEnabled: true, state: "done", error: null, createdAt: 1700000003, verdict: "low-benefit", settings: "chunk=20/1/1", provenance: "melomae=0.1.0 model=apollo sha256=abc device=cpu chunk=20/1/1 date=2026-12-30T00:00:00Z" },
    { id: 4, inputPath: "D:\\\\Music\\\\Broken Track.mp3", outputPath: null, restoreEnabled: true, state: "failed", error: longErr, createdAt: 1700000004, verdict: "restore", settings: null, provenance: null },
    { id: 5, inputPath: "D:\\\\Music\\\\Cancelled Track.mp3", outputPath: null, restoreEnabled: true, state: "cancelled", error: null, createdAt: 1700000005, verdict: "suspect-lossless", settings: null, provenance: null }
  ];
  if (isFullList) {
    for (let i = 6; i <= 30; i++) {
      jobs.push({
        id: i,
        inputPath: "D:\\\\Music\\\\Album\\\\Track " + String(i).padStart(2, "0") + ".mp3",
        outputPath: null,
        restoreEnabled: true,
        state: "queued",
        error: null,
        createdAt: 1700000000 + i,
        verdict: "restore",
        settings: null,
        provenance: null
      });
    }
  }
  const triage = [
    { path: activePath, sizeBytes: 4200000, modifiedAt: 1, container: "mp3", codec: "mp3", bitrateKbps: 128, sampleRateHz: 44100, bitDepth: null, durationSeconds: 242, spectralCutoffHz: 15800, verdict: "restore", reason: null, scannedAt: 1 }
  ];
  const cbs = new Map();
  let nextCbId = 1;
  const emitStream = (rawChannel) => {
    const events = isReading
      ? [
          { processStartId: 100, runKind: "batch", attemptId: 10, jobId: 1, seq: 1, stage: "decoding", payload: { kind: "batchProgress", event: { stage: "decoding", chunk: null, chunks: null, channel: null, channels: null, etaSeconds: null } } }
        ]
      : isComplete
        ? [
            { processStartId: 100, runKind: "batch", attemptId: 10, jobId: 1, seq: 1, stage: "restoring", payload: { kind: "batchProgress", event: { stage: "restoring", chunk: 11, chunks: 12, channel: 0, channels: 1, etaSeconds: 0 } } }
          ]
        : isFallback
        ? [
            { processStartId: 100, runKind: "batch", attemptId: 10, jobId: 1, seq: 1, stage: "restoring", payload: { kind: "batchProgress", event: { stage: "restoring", chunk: 3, chunks: 12, channel: 1, channels: 2, etaSeconds: 1080, message: "the GPU restore failed: CUDA out of memory. Falling back to the CPU." } } },
            { processStartId: 100, runKind: "batch", attemptId: 10, jobId: 1, seq: 2, stage: "restoring", payload: { kind: "batchProgress", event: { stage: "restoring", chunk: 3, chunks: 12, channel: 1, channels: 2, etaSeconds: 1080 } } }
          ]
        : [
            { processStartId: 100, runKind: "batch", attemptId: 10, jobId: 1, seq: 1, stage: "restoring", payload: { kind: "batchProgress", event: { stage: "restoring", chunk: 7, chunks: 12, channel: 0, channels: 2, etaSeconds: 312 } } }
          ];
    if (rawChannel && typeof rawChannel.onmessage === "function") {
      events.forEach((env) => rawChannel.onmessage(env));
      return;
    }
    const s = rawChannel && typeof rawChannel.toJSON === "function" ? rawChannel.toJSON() : String(rawChannel ?? "");
    const m = /^__CHANNEL__:(\\d+)$/.exec(s);
    const cb = m ? cbs.get(Number(m[1])) : null;
    if (cb) events.forEach((env, idx) => cb({ index: idx, message: env }));
  };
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
          running: [{ kind: "batch", attemptId: 10, lastSeq: isFallback ? 2 : 1 }],
          settings: { outputFolder: "D:\\\\Out", outputFormat: "flac", restoreDefault: true, device: "auto", volumeMatching: true, invalidKeys: [] },
          device: { configured: "auto", gpuAvailable: true },
          model: { state: "ready", path: "apollo.onnx", expectedSha256: "pin", actualSha256: "pin" },
          cuda: { consent: "accepted", agreements: [], otherComponents: [], installed: true, libDir: "C:\\\\cuda", restartNeeded: false }
        };
      }
      if (cmd === "list_jobs") return jobs;
      if (cmd === "list_triage_items") return triage;
      if (cmd === "attach_batch") {
        setTimeout(() => emitStream(args?.onEvent), 50);
        return 10;
      }
      return null;
    }
  };
})();
</script>`;
    };
    const indexHtml = readFileSync(join(distDir, "index.html"), "utf8");
    const mimeFor = (p) =>
      p.endsWith(".js")
        ? "application/javascript; charset=utf-8"
        : p.endsWith(".css")
          ? "text/css; charset=utf-8"
          : p.endsWith(".svg")
            ? "image/svg+xml"
            : "application/octet-stream";

    for (const scene of ["active-gpu", "active-fallback", "active-full-list", "active-reading", "active-100"]) {
      const isFallback = scene === "active-fallback" || scene === "active-full-list";
      const isReading = scene === "active-reading";
      const isFullList = scene === "active-full-list";
      const isComplete = scene === "active-100";
      const server = createServer((req, res) => {
        const reqPath = (req.url ?? "/").split("?")[0];
        if (reqPath === "/" || reqPath === "/index.html") {
          const html = indexHtml.replace("</head>", `${makeReplayScript(scene)}</head>`);
          res.writeHead(200, { "content-type": "text/html; charset=utf-8" });
          res.end(html);
          return;
        }
        const safeRel = reqPath.replace(/^\/+/, "");
        const filePath = join(distDir, safeRel);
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
        await edgeBrowser.url(`http://${HOST}:${port}/#/queue`);
        await edgeBrowser.waitUntil(
          async () => (await edgeBrowser.$(".queue-active-card")).isDisplayed(),
          { timeout: 10000, timeoutMsg: `Active job card did not appear for ${scene}` },
        );
        await edgeBrowser.waitUntil(
          async () => {
            const text = await edgeBrowser.$(".queue-active-card").getText();
            if (text.includes("Ch 2")) {
              throw new Error(`Unexpected 'Ch 2' label in active card: ${text}`);
            }
            return isReading
              ? text.includes("Reading")
              : isComplete
                ? text.includes("12 / 12")
                : isFallback
                  ? text.includes("CPU instead of GPU") && text.includes("16 / 24")
                  : text.includes("8 / 24");
          },
          { timeout: 10000, timeoutMsg: `Recorded stream did not render for ${scene}` },
        );
        const sceneSizes = isFullList
          ? SIZES
          : isFallback
            ? [
                { name: "1100x720", width: 1100, height: 720 },
                { name: "800x600", width: 800, height: 600 },
              ]
            : [{ name: "1100x720", width: 1100, height: 720 }];
        for (const theme of ["light", "dark"]) {
          let themeOk = false;
          for (const endpoint of ["ms/cdp/execute", "goog/cdp/execute"]) {
            const res = await fetch(
              `http://${HOST}:${edgePort}/session/${edgeBrowser.sessionId}/${endpoint}`,
              {
                method: "POST",
                headers: { "content-type": "application/json" },
                body: JSON.stringify({
                  cmd: "Emulation.setEmulatedMedia",
                  params: { features: [{ name: "prefers-color-scheme", value: theme }] },
                }),
              },
            );
            if (res.ok) {
              themeOk = true;
              break;
            }
          }
          if (!themeOk) throw new Error(`Failed to set Edge color scheme ${theme}`);
          for (const size of sceneSizes) {
            await edgeBrowser.setWindowSize(size.width, size.height);
            await sleep(200);
            const layout = await edgeBrowser.execute(() => {
              const main = document.querySelector(".app-main");
              const list = document.querySelector(".queue-list-viewport");
              const card = document.querySelector(".queue-active-card");
              const stageMatches = card
                ? [...card.querySelectorAll(".status-chip, .progress-stage")].filter((s) =>
                    s.textContent?.includes("Reading"),
                  ).length
                : 0;
              return {
                scrollWidth: document.documentElement.scrollWidth,
                clientWidth: document.documentElement.clientWidth,
                mainScrollHeight: main ? main.scrollHeight : 0,
                mainClientHeight: main ? main.clientHeight : 0,
                listHeight: list ? Math.round(list.getBoundingClientRect().height) : 0,
                listScrollHeight: list ? list.scrollHeight : 0,
                listClientHeight: list ? list.clientHeight : 0,
                readingSpanCount: stageMatches,
                activeCardText: card?.textContent ?? "",
              };
            });
            if (layout.scrollWidth > layout.clientWidth) {
              throw new Error(`Horizontal overflow in queue-${scene}-${theme}-${size.name}`);
            }
            if (isReading && layout.readingSpanCount !== 1) {
              throw new Error(`Expected exactly 1 'Reading' span in active card, got ${layout.readingSpanCount}`);
            }
            if (isFullList && size.name !== "800x600-200pct" && layout.mainScrollHeight > layout.mainClientHeight) {
              throw new Error(
                `Expected single scroll area in queue-${scene}-${theme}-${size.name}: main ${layout.mainScrollHeight} > ${layout.mainClientHeight}`,
              );
            }
            if (isFullList && size.name === "800x600-200pct" && layout.listHeight < 150) {
              throw new Error(
                `Expected >=3-row list minimum height at 200% zoom in queue-${scene}-${theme}-${size.name}: got ${layout.listHeight}px`,
              );
            }
            const file = join(SHOT_DIR, `queue-${scene}-${theme}-${size.name}.png`);
            await edgeBrowser.saveScreenshot(file);
            measurements.screenshots.push({ label: scene, theme, size: size.name, layout, file });
          }
        }
        if (scene === "active-gpu") {
          const records = await assertForcedProgressFill(edgeBrowser, "queue-active-gpu", {
            port: edgePort,
            sizes: [
              { name: "1100x720", width: 1100, height: 720 },
              { name: "800x600-200pct", width: 400, height: 300 },
            ],
          });
          measurements.forcedProgressFillGpu = { label: "queue-active-gpu", ok: true, records };
        }
        if (scene === "active-100") {
          const records = await assertForcedProgressFill(edgeBrowser, "queue-active-100", {
            port: edgePort,
            sizes: [{ name: "1100x720", width: 1100, height: 720 }],
          });
          measurements.forcedProgressFillComplete = { label: "queue-active-100", ok: true, records };
        }
        if (scene === "active-reading") {
          for (const theme of ["light", "dark"]) {
            const ok = await setColorScheme(edgeBrowser, theme, {
              forcedColors: true,
              port: edgePort,
            });
            if (!ok) throw new Error(`Failed to set forced colors ${theme}`);
            const zero = await edgeBrowser.execute(() => {
              const track = document.querySelector(".queue-active-card .progress-track");
              const fill = track?.querySelector(".progress-fill");
              if (!track || !fill) return null;
              const ts = getComputedStyle(track);
              const fs = getComputedStyle(fill);
              return {
                fillBackground: fs.backgroundColor,
                trackBackground: ts.backgroundColor,
                trackBorder: ts.borderTopColor,
                fillWidth: fill.getBoundingClientRect().width,
                forcedActive: window.matchMedia("(forced-colors: active)").matches,
              };
            });
            if (!zero || !zero.forcedActive) {
              throw new Error(`Forced-colors 0 percent bar missing in active-reading ${theme}`);
            }
            if (zero.fillWidth !== 0) {
              throw new Error(`Expected 0% fill width in active-reading ${theme}, got ${zero.fillWidth}`);
            }
            if (samePaintedColorName(zero.fillBackground, zero.trackBackground)) {
              throw new Error(
                `Forced-colors 0 percent fill and track share a color in active-reading ${theme}: ${JSON.stringify(zero)}`,
              );
            }
            if (samePaintedColorName(zero.trackBorder, zero.trackBackground)) {
              throw new Error(
                `Forced-colors 0 percent track border is not visible in active-reading ${theme}: ${JSON.stringify(zero)}`,
              );
            }
          }
          await setColorScheme(edgeBrowser, "light", { port: edgePort });
          measurements.forcedProgressZero = { label: "queue-active-reading", ok: true };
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

    // 6. Crash mid-batch (restore off) -> restart -> Continue -> verify outputs
    if (existsSync(E2E_DATA_DIR)) rmSync(E2E_DATA_DIR, { recursive: true, force: true });
    mkdirSync(E2E_DATA_DIR, { recursive: true });
    driver = spawnDriver();
    await waitForDriver(`http://${HOST}:${DRIVER_PORT}`);
    browser = await startSession();
    await waitForFile(dbPath);
    await markSetupComplete(browser);
    await browser.execute(
      async (folder, rootDir, files) => {
        const invoke = window.__TAURI_INTERNALS__.invoke;
        await invoke("set_settings", {
          patch: { outputFolder: folder, outputFormat: "opus" },
        });
        await new Promise((resolveDone, rejectDone) => {
          const scanCb = window.__TAURI_INTERNALS__.transformCallback((raw) => {
            const event = raw && typeof raw === "object" && "message" in raw ? raw.message : raw;
            if (event?.payload?.kind === "scanFinished") resolveDone();
            else if (event?.payload?.kind === "failed") rejectDone(new Error(JSON.stringify(event.payload.error)));
          });
          invoke("start_scan", { roots: [rootDir], onEvent: `__CHANNEL__:${scanCb}` }).catch(rejectDone);
        });
        const id = window.__TAURI_INTERNALS__.transformCallback(() => {});
        await invoke("start_batch", {
          items: files.map((inputPath) => ({
            inputRoot: rootDir,
            inputPath,
            restoreEnabled: false,
          })),
          onEvent: `__CHANNEL__:${id}`,
        });
      },
      crashOutDir,
      crashInDir,
      [1, 2, 3, 4].map((i) => join(crashInDir, `crash-${i}.wav`)),
    );
    await browser.waitUntil(
      async () => {
        const jobs = await browser.execute(async () =>
          window.__TAURI_INTERNALS__.invoke("list_jobs"),
        );
        const first = jobs.find((j) => j.inputPath.endsWith("crash-1.wav"));
        const remaining = jobs.filter((j) => !j.inputPath.endsWith("crash-1.wav"));
        return first?.state === "done" && remaining.some((j) => j.state !== "done");
      },
      { timeout: 30000, timeoutMsg: "First job did not finish before simulated crash" },
    );
    const firstOutPath = listFilesRecursive(crashOutDir).find((p) => p.includes("crash-1."));
    if (!firstOutPath) {
      throw new Error("Expected crash-1 output file to exist before simulated crash");
    }
    const beforeStat = statSync(firstOutPath);
    // Simulate closing/crashing the app mid-batch (kills driver and melomae.exe tree).
    await stopProcessTree(driver);
    browser = null;
    driver = null;
    await sleep(300);

    // Restart against the same DB and verify Queue opens first with Continue!
    driver = spawnDriver();
    await waitForDriver(`http://${HOST}:${DRIVER_PORT}`);
    browser = await startSession();
    await markSetupComplete(browser);
    await browser.waitUntil(
      async () => (await browser.$("#heading-queue")).isDisplayed(),
      { timeout: 10000, timeoutMsg: "Queue did not open as first screen when jobs wait after restart" },
    );
    const continueBtn = await browser.$("//button[normalize-space(.)='Continue']");
    await continueBtn.waitForClickable({ timeout: 10000 });
    await browser.setWindowSize(1100, 720);
    await sleep(200);
    await browser.saveScreenshot(join(SHOT_DIR, "queue-continue-light-1100x720.png"));
    await browser.setWindowSize(800, 600);
    await sleep(200);
    await browser.saveScreenshot(join(SHOT_DIR, "queue-continue-light-800x600.png"));
    await browser.setWindowSize(1100, 720);
    await sleep(100);
    // Refuse resume once when the waiting job's output root is missing, then restore and click Try again.
    const crashOutDirAside = `${crashOutDir}-aside`;
    if (existsSync(crashOutDirAside)) rmSync(crashOutDirAside, { recursive: true, force: true });
    renameSync(crashOutDir, crashOutDirAside);
    try {
      await continueBtn.click();
      await browser.waitUntil(
        async () => {
          const text = await browser.execute(() =>
            [...document.querySelectorAll("[role='alert']")]
              .map((el) => el.textContent?.trim() ?? "")
              .join(" | "),
          );
          return text.includes(crashOutDir) && text.includes("does not exist");
        },
        { timeout: 10000, timeoutMsg: "Refused resume did not show missing output folder error" },
      );
      const refusedResumeCheck = await browser.execute(() => {
        const banner = document.querySelector(".error-banner");
        const alertText = banner?.querySelector("[role='alert']")?.textContent?.trim() ?? "";
        const hasDetails = banner?.querySelector("details") !== null;
        const buttons = [...(banner?.querySelectorAll("button") ?? [])].map((b) =>
          b.textContent?.trim(),
        );
        const retryBtn = banner?.querySelector("button");
        const retryIsOutlined =
          retryBtn !== null &&
          retryBtn.classList.contains("btn") &&
          !retryBtn.classList.contains("btn-primary");
        return { alertText, hasDetails, buttons, retryIsOutlined };
      });
      if (refusedResumeCheck.hasDetails) {
        throw new Error(`Expected no Details disclosure on refused resume: ${JSON.stringify(refusedResumeCheck)}`);
      }
      if (!refusedResumeCheck.buttons.includes("Try again")) {
        throw new Error(`Expected Try again button on refused resume: ${JSON.stringify(refusedResumeCheck)}`);
      }
      if (!refusedResumeCheck.retryIsOutlined) {
        throw new Error(`Expected outlined Try again button on refused resume: ${JSON.stringify(refusedResumeCheck)}`);
      }
      if (refusedResumeCheck.buttons.includes("Choose folder")) {
        throw new Error(`Did not expect Choose folder button on refused resume: ${JSON.stringify(refusedResumeCheck)}`);
      }
      await browser.saveScreenshot(join(SHOT_DIR, "queue-resume-refused-light-1100x720.png"));
      await setColorScheme(browser, "dark");
      await browser.saveScreenshot(join(SHOT_DIR, "queue-resume-refused-dark-1100x720.png"));
      await setColorScheme(browser, "light");
      measurements.refusedResumeCheck = refusedResumeCheck;
    } finally {
      if (existsSync(crashOutDirAside) && !existsSync(crashOutDir)) {
        renameSync(crashOutDirAside, crashOutDir);
      }
    }
    const retryResumeBtn = await browser.$("//button[normalize-space(.)='Try again']");
    await retryResumeBtn.waitForClickable({ timeout: 5000 });
    await retryResumeBtn.click();
    await browser.waitUntil(
      async () => {
        const jobs = await browser.execute(async () =>
          window.__TAURI_INTERNALS__.invoke("list_jobs"),
        );
        return jobs.length === 4 && jobs.every((j) => j.state === "done");
      },
      { timeout: 120000, timeoutMsg: "Continued batch did not finish all 4 jobs" },
    );
    const crashOutFiles = listFilesRecursive(crashOutDir);
    const afterStat = statSync(firstOutPath);
    const uniqueNames = new Set(crashOutFiles.map((p) => p.toLowerCase()));
    measurements.continueAfterCrashTest = {
      outFilesCount: crashOutFiles.length,
      uniqueCount: uniqueNames.size,
      firstOutPath,
      firstSizeBefore: beforeStat.size,
      firstSizeAfter: afterStat.size,
      firstMtimeBefore: beforeStat.mtimeMs,
      firstMtimeAfter: afterStat.mtimeMs,
      outFiles: crashOutFiles,
    };
    if (crashOutFiles.length !== 4 || uniqueNames.size !== 4) {
      throw new Error(`Expected 4 unique output files after Continue, got: ${crashOutFiles.join(", ")}`);
    }
    if (beforeStat.size !== afterStat.size || beforeStat.mtimeMs !== afterStat.mtimeMs) {
      throw new Error(
        `Finished output crash-1 was rewritten after Continue: before=(${beforeStat.size}, ${beforeStat.mtimeMs}) after=(${afterStat.size}, ${afterStat.mtimeMs})`,
      );
    }

    writeFileSync(REPORT_FILE, `${JSON.stringify(measurements, null, 2)}\n`, "utf8");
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
    if (existsSync(WORK_DIR)) {
      rmSync(WORK_DIR, { recursive: true, force: true });
    }
    if (existsSync(E2E_DATA_DIR)) {
      rmSync(E2E_DATA_DIR, { recursive: true, force: true });
    }
    if (driverStderr.trim().length > 0 && !existsSync(REPORT_FILE)) {
      console.error("tauri-driver stderr:", driverStderr.trim());
    }
    const changedReal = [];
    for (const { dir, snap } of beforeReal) {
      const after = snapshotDirectory(dir);
      if (!mapsEqual(snap, after)) {
        changedReal.push(dir);
      }
    }
    if (changedReal.length > 0) {
      const msg = `Real app data changed during queue E2E: ${changedReal.join(", ")}`;
      if (runError) {
        console.error(msg);
      } else {
        throw new Error(msg);
      }
    }
  }

  console.log(`Queue E2E passed. Measurements written to ${REPORT_FILE}`);
}

run().catch((error) => {
  console.error(error);
  process.exit(1);
});
