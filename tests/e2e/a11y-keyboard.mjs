import { spawn, spawnSync } from "node:child_process";
import {
  existsSync,
  mkdirSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { Key, remote } from "webdriverio";

import { assertE2eBinary, assertWebView2MatchesDriver } from "./preflight.mjs";
import { scanPageAxe } from "./axe-scan.mjs";

const __dirname = dirname(fileURLToPath(import.meta.url));
const repoRoot = resolve(__dirname, "..", "..");

const DRIVER_PORT = Number(process.env.E2E_DRIVER_PORT ?? "4570");
const NATIVE_PORT = Number(process.env.E2E_NATIVE_PORT ?? "4571");
const HOST = "127.0.0.1";
const PART = process.env.E2E_KB_PART ?? "fr-restore"; // "fr-restore" | "queue" | "settings" | "contrast"

const APP_BINARY = resolve(process.env.E2E_APP_BINARY);
const E2E_DATA_DIR = join(dirname(APP_BINARY), "e2e-data");
const SHOT_DIR = resolve(process.env.E2E_SHOT_DIR ?? join(repoRoot, "test-results", "e2e"));
const REPORT_FILE = join(SHOT_DIR, `a11y-kb-${PART}.json`);

const PINNED_EDGE_DRIVER_VERSION = "159.0.4402.78";
const TAURI_DRIVER =
  process.env.E2E_TAURI_DRIVER ??
  join(repoRoot, ".cache", "tauri-driver", "2.2.0", "bin", process.platform === "win32" ? "tauri-driver.exe" : "tauri-driver");
const NATIVE_DRIVER =
  process.env.E2E_NATIVE_DRIVER ??
  (process.platform === "win32"
    ? join(repoRoot, ".cache", "msedgedriver", PINNED_EDGE_DRIVER_VERSION, "msedgedriver.exe")
    : "WebKitWebDriver");

function sleep(ms) {
  return new Promise((r) => setTimeout(r, ms));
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
      // Wait for driver.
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
  throw new Error(`Expected file ${filePath} not created`);
}

async function waitForTauriInvoke(browser) {
  await browser.waitUntil(
    async () => await browser.execute(() => typeof window.__TAURI_INTERNALS__?.invoke === "function"),
    { timeout: 15000, timeoutMsg: "Tauri invoke did not initialize" },
  );
}

async function stopProcessTree(child) {
  if (!child || child.exitCode !== null || child.pid === undefined) return;
  if (process.platform === "win32") {
    await new Promise((res) => {
      const k = spawn("taskkill", ["/PID", String(child.pid), "/T", "/F"], { stdio: "ignore", windowsHide: true });
      k.on("close", () => res());
      k.on("error", () => res());
    });
  } else {
    child.kill("SIGTERM");
  }
}

function spawnDriver() {
  const args = ["--port", String(DRIVER_PORT), "--native-port", String(NATIVE_PORT), "--native-driver", NATIVE_DRIVER];
  if (process.platform !== "win32") args.push("--native-host", HOST);
  return spawn(TAURI_DRIVER, args, { stdio: ["ignore", "pipe", "pipe"], windowsHide: true });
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

async function setColorScheme(browser, value) {
  for (const endpoint of ["ms/cdp/execute", "goog/cdp/execute"]) {
    const res = await fetch(`http://${HOST}:${DRIVER_PORT}/session/${browser.sessionId}/${endpoint}`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({
        cmd: "Emulation.setEmulatedMedia",
        params: { features: [{ name: "prefers-color-scheme", value }] },
      }),
    });
    if (res.ok) {
      await sleep(200);
      return;
    }
  }
  throw new Error(`Could not set color scheme to ${value}`);
}

async function pressKey(browser, key) {
  await browser.keys([Key[key] ?? key]);
  await sleep(90);
}

async function pressCombo(browser, ...keys) {
  await browser.keys(keys.map((k) => Key[k] ?? k));
  await sleep(90);
}

async function readFocusDetailed(browser) {
  return browser.execute(() => {
    const el = document.activeElement;
    if (!el) return null;
    const style = window.getComputedStyle(el);
    const rect = el.getBoundingClientRect();
    let clippedByScroll = false;
    let clipAncestor = null;
    let p = el.parentElement;
    while (p && p !== document.body) {
      const ps = window.getComputedStyle(p);
      if (/(auto|scroll|hidden|clip)/.test(ps.overflowY) || /(auto|scroll|hidden|clip)/.test(ps.overflowX)) {
        const pr = p.getBoundingClientRect();
        if (
          rect.width > 0 &&
          rect.height > 0 &&
          (rect.top < pr.top - 2 || rect.bottom > pr.bottom + 2 || rect.left < pr.left - 2 || rect.right > pr.right + 2)
        ) {
          clippedByScroll = true;
          clipAncestor = p.className || p.tagName;
          break;
        }
      }
      p = p.parentElement;
    }
    const inViewport =
      rect.width > 0 &&
      rect.height > 0 &&
      rect.top >= -2 &&
      rect.left >= -2 &&
      rect.bottom <= window.innerHeight + 2 &&
      rect.right <= window.innerWidth + 2;
    return {
      tag: el.tagName.toLowerCase(),
      id: el.id || null,
      type: el.getAttribute("type") || null,
      role: el.getAttribute("role") || null,
      ariaLabel: el.getAttribute("aria-label") || null,
      ariaPressed: el.getAttribute("aria-pressed") || null,
      ariaExpanded: el.getAttribute("aria-expanded") || null,
      ariaSelected: el.getAttribute("aria-selected") || null,
      rowIndex: el.getAttribute("data-row-index") || null,
      jobId: el.closest("[data-job-id]")?.getAttribute("data-job-id") || null,
      text: (el.innerText ?? el.textContent ?? "").trim().replace(/\s+/g, " ").slice(0, 70),
      inNav: el.closest("nav[aria-label='Primary']") !== null,
      inMain: el.closest("#main-content") !== null,
      inDialog: el.closest("dialog[open]") !== null,
      isBody: el === document.body,
      matchesFocusVisible: el.matches(":focus-visible"),
      outlineStyle: style.outlineStyle,
      outlineWidth: style.outlineWidth,
      outlineOffset: style.outlineOffset,
      inViewport,
      clippedByScroll,
      clipAncestor,
    };
  });
}

function focusPasses(info, { allowHeading = false, allowBody = false } = {}) {
  if (!info) return false;
  if (info.isBody) return allowBody;
  if (info.clippedByScroll) return false;
  if (!allowHeading && info.tag !== "h1") {
    if (!info.matchesFocusVisible || info.outlineStyle === "none" || info.outlineWidth !== "2px") {
      return false;
    }
  }
  return true;
}

async function settleFocusSample(browser, info, predicate = null, options = {}) {
  const deadline = Date.now() + 2000;
  let current = info;
  while (!focusPasses(current, options) && Date.now() < deadline) {
    await sleep(100);
    const next = await readFocusDetailed(browser);
    if (!next) break;
    current = next;
    if (predicate && !predicate(current)) break;
  }
  return current;
}

async function checkFocus(browser, results, step, info, options = {}) {
  const { allowHeading = false, allowBody = false } = options;
  const settled = await settleFocusSample(browser, info, null, options);
  results.stops.push({ step, ...settled });
  if (!settled) {
    results.faults.push(`${step}: activeElement is null`);
    return;
  }
  if (settled.isBody && !allowBody) {
    results.faults.push(`${step}: focus fell to document.body (${JSON.stringify(settled)})`);
    return;
  }
  if (!allowHeading && settled.tag !== "h1" && !settled.isBody) {
    if (!settled.matchesFocusVisible || settled.outlineStyle === "none" || settled.outlineWidth !== "2px") {
      results.faults.push(`${step}: missing/weak focus ring (${settled.outlineStyle} ${settled.outlineWidth} ${settled.outlineOffset}, :focus-visible=${settled.matchesFocusVisible}) on <${settled.tag}> "${settled.text}"`);
    }
  }
  if (!settled.isBody && settled.clippedByScroll) {
    results.faults.push(`${step}: focused element clipped by scroll container ${settled.clipAncestor} on <${settled.tag}> "${settled.text}"`);
  }
}

async function tabUntil(browser, predicate, maxTabs = 25) {
  for (let i = 1; i <= maxTabs; i++) {
    await pressKey(browser, "Tab");
    const f = await readFocusDetailed(browser);
    if (predicate(f)) {
      const settled = await settleFocusSample(browser, f, predicate);
      return { tabs: i, focus: settled };
    }
  }
  return null;
}

async function shiftTabUntil(browser, predicate, maxTabs = 25) {
  for (let i = 1; i <= maxTabs; i++) {
    await pressCombo(browser, "Shift", "Tab");
    const f = await readFocusDetailed(browser);
    if (predicate(f)) {
      const settled = await settleFocusSample(browser, f, predicate);
      return { tabs: i, focus: settled };
    }
  }
  return null;
}

async function collectContrast(browser, results, label) {
  const summary = await scanPageAxe(browser, label);
  const items = summary.incompleteContrast ?? [];
  if (items.length > 0) {
    const enriched = await browser.execute((rawItems) => {
      return rawItems.map((item) => {
        let el = null;
        try {
          el = document.querySelector(item.target);
        } catch {
          el = null;
        }
        const style = el ? window.getComputedStyle(el) : null;
        const disabled = el
          ? el.matches(":disabled") || el.getAttribute("aria-disabled") === "true" || el.closest(":disabled") !== null
          : false;
        const opacity = style ? Number(style.opacity) : null;
        return {
          ...item,
          text: el ? (el.innerText ?? el.textContent ?? "").trim().replace(/\s+/g, " ").slice(0, 80) : "",
          disabled,
          opacity,
          computedColor: style?.color ?? null,
          computedBg: style?.backgroundColor ?? null,
        };
      });
    }, items);
    for (const entry of enriched) {
      results.incompleteContrast.push({ label, ...entry });
    }
  }
  return summary;
}

async function runFirstRunKeyboard(browser, results) {
  await browser.waitUntil(async () => (await browser.$$("h1")).length > 0, { timeout: 15000 });
  const initialFocus = await readFocusDetailed(browser);
  results.firstRun = { initialFocus, note: "Native folder dialog cannot be driven; output folder is set via real set_settings IPC before finishing step 2." };

  for (const size of [{ w: 1100, h: 720 }, { w: 800, h: 600 }]) {
    await browser.setWindowSize(size.w, size.h);
    await sleep(140);
    const cont = await tabUntil(browser, (f) => f?.text === "Continue");
    if (!cont) {
      results.faults.push(`FirstRun step1 (${size.w}x${size.h}): Tab could not reach Continue`);
    } else {
      await checkFocus(browser, results, `fr-step1-continue-${size.w}x${size.h}`, cont.focus);
    }
    // Walk back out with Shift+Tab
    await pressCombo(browser, "Shift", "Tab");
    const backOut = await readFocusDetailed(browser);
    results.stops.push({ step: `fr-step1-shift-tab-${size.w}x${size.h}`, ...backOut });
  }

  await browser.setWindowSize(1100, 720);
  await sleep(100);
  const cont1 = await tabUntil(browser, (f) => f?.text === "Continue");
  if (!cont1) throw new Error("Could not Tab to Continue on FirstRun step 1");
  await pressKey(browser, "Enter");
  await browser.waitUntil(async () => (await browser.$("h1").getText()) === "Where to save", { timeout: 10000 });
  await sleep(120);
  const h2Focus = await readFocusDetailed(browser);
  await checkFocus(browser, results, "fr-step2-after-enter", h2Focus, { allowHeading: true });

  // Set output folder via real set_settings command (native dialog cannot be driven).
  const outDir = join(E2E_DATA_DIR, "fr-out");
  mkdirSync(outDir, { recursive: true });
  await browser.execute(async (folder) => {
    await window.__TAURI_INTERNALS__.invoke("set_settings", { patch: { outputFolder: folder } });
  }, outDir);
  await browser.refresh();
  await browser.waitUntil(async () => (await browser.$("h1").getText()) === "Where to save", { timeout: 10000 });
  await sleep(120);

  // Visit every control on step 2 with Tab at 1100x720 and 800x600.
  for (const size of [{ w: 1100, h: 720 }, { w: 800, h: 600 }]) {
    await browser.setWindowSize(size.w, size.h);
    await sleep(120);
    await browser.$("h1").click();
    const seen = [];
    for (let i = 0; i < 6; i++) {
      await pressKey(browser, "Tab");
      const f = await readFocusDetailed(browser);
      if (!f || f.isBody) break;
      seen.push(f.text || f.id || f.tag);
      await checkFocus(browser, results, `fr-step2-${size.w}x${size.h}-${f.id || f.text}`, f);
      if (f.text === "Continue") break;
    }
    results.firstRun[`step2Controls_${size.w}x${size.h}`] = seen;
  }

  // Advance step 2 -> step 3 via keyboard.
  await browser.setWindowSize(1100, 720);
  await browser.$("h1").click();
  const cont2 = await tabUntil(browser, (f) => f?.text === "Continue");
  if (!cont2) throw new Error("Could not Tab to Continue on FirstRun step 2");
  await pressKey(browser, "Enter");
  await browser.waitUntil(async () => (await browser.$("h1").getText()) === "How fast", { timeout: 10000 });
  await browser.waitUntil(async () => (await browser.$$("[role='alert']")).length > 0, { timeout: 15000 });
  await sleep(120);
  const h3Focus = await readFocusDetailed(browser);
  await checkFocus(browser, results, "fr-step3-after-enter", h3Focus, { allowHeading: true });

  // Visit Details disclosure, Retry, Back, Continue on step 3 at 1100x720 and 800x600.
  for (const size of [{ w: 1100, h: 720 }, { w: 800, h: 600 }]) {
    await browser.setWindowSize(size.w, size.h);
    await sleep(120);
    await browser.$("h1").click();
    const seen = [];
    for (let i = 0; i < 6; i++) {
      await pressKey(browser, "Tab");
      const f = await readFocusDetailed(browser);
      if (!f || f.isBody) break;
      seen.push(f.text || f.tag);
      await checkFocus(browser, results, `fr-step3-${size.w}x${size.h}-${f.text || f.tag}`, f);
      if (f.text === "Details") {
        await pressKey(browser, "Enter");
        const openNow = await browser.execute(() => document.querySelector("details")?.open ?? false);
        if (!openNow) results.faults.push(`fr-step3-${size.w}x${size.h}: Enter did not open Details`);
        await pressKey(browser, "Enter");
      }
      if (f.text === "Continue") break;
    }
    results.firstRun[`step3Controls_${size.w}x${size.h}`] = seen;
  }

  // Finish first run via keyboard on Continue.
  await browser.setWindowSize(1100, 720);
  await browser.$("h1").click();
  const cont3 = await tabUntil(browser, (f) => f?.text === "Continue");
  if (!cont3) throw new Error("Could not Tab to Continue on FirstRun step 3");
  await pressKey(browser, "Enter");
  await browser.waitUntil(async () => (await browser.$$("nav[aria-label='Primary'] button")).length === 4, { timeout: 15000 });
  await sleep(150);
  const afterFinish = await readFocusDetailed(browser);
  results.firstRun.afterFinishFocus = afterFinish;
  await checkFocus(browser, results, "fr-after-finish", afterFinish, { allowHeading: true });
}

async function runRestoreKeyboard(browser, results) {
  const workDir = join(E2E_DATA_DIR, "kb-restore");
  if (existsSync(workDir)) rmSync(workDir, { recursive: true, force: true });
  const inDir = join(workDir, "in");
  const outDir = join(workDir, "out");
  mkdirSync(inDir, { recursive: true });
  mkdirSync(outDir, { recursive: true });

  writeSineWav(join(inDir, "song-1.wav"), 0.5);
  writeSineWav(join(inDir, "song-2.wav"), 0.5);
  writeSineWav(join(inDir, "song-3.wav"), 0.5);
  writeFileSync(join(inDir, "corrupt.mp3"), Buffer.from("not-an-mp3-frame-header-0000"));

  await browser.execute(
    async (folder, rootDir) => {
      const invoke = window.__TAURI_INTERNALS__.invoke;
      await invoke("set_settings", { patch: { outputFolder: folder, outputFormat: "flac" } });
      await new Promise((resolveDone, rejectDone) => {
        const cb = window.__TAURI_INTERNALS__.transformCallback((raw) => {
          const event = raw && typeof raw === "object" && "message" in raw ? raw.message : raw;
          if (event?.payload?.kind === "scanFinished") resolveDone();
          else if (event?.payload?.kind === "failed") rejectDone(new Error(JSON.stringify(event.payload.error)));
        });
        invoke("start_scan", { roots: [rootDir], onEvent: `__CHANNEL__:${cb}` }).catch(rejectDone);
      });
    },
    outDir,
    inDir,
  );
  await browser.refresh();
  await browser.waitUntil(async () => (await browser.$$("[role='row'][data-row-index]")).length === 4, { timeout: 15000 });
  results.restore = { actions: [] };

  // Also capture incomplete contrast nodes on Restore in light and dark.
  await setColorScheme(browser, "light");
  await collectContrast(browser, results, "light Restore list 1100x720");
  await setColorScheme(browser, "dark");
  await collectContrast(browser, results, "dark Restore list 1100x720");
  await setColorScheme(browser, "light");

  // Run full focus visibility check at BOTH 1100x720 and 800x600.
  for (const size of [{ w: 1100, h: 720 }, { w: 800, h: 600 }]) {
    await browser.setWindowSize(size.w, size.h);
    await sleep(160);
    // Start from Restore nav button in sidebar.
    const restoreNav = await browser.$("//nav[@aria-label='Primary']//button[normalize-space(.)='Restore']");
    await restoreNav.click();
    await sleep(120);
    // Verify tabbing forward reaches every Restore control.
    const foundAddFolder = await tabUntil(browser, (f) => f?.text === "Add folder", 12);
    await checkFocus(browser, results, `restore-${size.w}x${size.h}-add-folder`, foundAddFolder?.focus);
    const foundAddFiles = await tabUntil(browser, (f) => f?.text === "Add files", 4);
    await checkFocus(browser, results, `restore-${size.w}x${size.h}-add-files`, foundAddFiles?.focus);
    const foundFilter1 = await tabUntil(browser, (f) => f?.text?.includes("Looks converted"), 4);
    await checkFocus(browser, results, `restore-${size.w}x${size.h}-filter-converted`, foundFilter1?.focus);
    const foundFilter2 = await tabUntil(browser, (f) => f?.text?.includes("Can't read"), 4);
    await checkFocus(browser, results, `restore-${size.w}x${size.h}-filter-unreadable`, foundFilter2?.focus);
    const foundSelectAll = await tabUntil(browser, (f) => f?.ariaLabel === "Select visible files", 5);
    await checkFocus(browser, results, `restore-${size.w}x${size.h}-select-all`, foundSelectAll?.focus);
    const foundTip = await tabUntil(browser, (f) => f?.ariaLabel?.startsWith("Help:") || f?.text === "?", 5);
    await checkFocus(browser, results, `restore-${size.w}x${size.h}-estimate-tip`, foundTip?.focus);
    const foundRow = await tabUntil(browser, (f) => f?.role === "row", 5);
    await checkFocus(browser, results, `restore-${size.w}x${size.h}-list-row`, foundRow?.focus);
    const foundFmt = await tabUntil(browser, (f) => f?.tag === "select" || f?.ariaLabel === "Output format", 8);
    await checkFocus(browser, results, `restore-${size.w}x${size.h}-format`, foundFmt?.focus);
    const foundSwitch = await tabUntil(browser, (f) => f?.role === "switch", 4);
    await checkFocus(browser, results, `restore-${size.w}x${size.h}-restore-switch`, foundSwitch?.focus);
    const foundOut = await tabUntil(browser, (f) => f?.text?.startsWith("Output:"), 4);
    await checkFocus(browser, results, `restore-${size.w}x${size.h}-output-btn`, foundOut?.focus);
    // Start button is disabled when Restore switch is ON and model is missing.
    const startState = await browser.execute(() => {
      const btn = [...document.querySelectorAll("button")].find((b) => /^(Restore|Encode)\s+\d+/.test(b.textContent ?? ""));
      return btn ? { text: btn.textContent?.trim(), disabled: btn.disabled } : null;
    });
    results.restore.actions.push({ name: `start-btn-state-${size.w}x${size.h}`, ...startState });
    if (startState && !startState.disabled) {
      const foundStart = await tabUntil(browser, (f) => /^(Restore|Encode)\s+\d+/.test(f?.text ?? ""), 5);
      await checkFocus(browser, results, `restore-${size.w}x${size.h}-start-btn`, foundStart?.focus);
    }

    // Shift+Tab walks all the way back to the sidebar with no trap.
    const backNav = await shiftTabUntil(browser, (f) => f?.inNav === true, 20);
    if (!backNav) {
      results.faults.push(`restore-${size.w}x${size.h}: Shift+Tab could not walk back out to sidebar`);
    } else {
      results.restore.actions.push({ name: `shift-tab-to-sidebar-${size.w}x${size.h}`, tabs: backNav.tabs, stop: backNav.focus.text });
    }
  }

  // Now operate EVERY Restore control with the keyboard alone at 1100x720 and read state!
  await browser.setWindowSize(1100, 720);
  await sleep(140);
  await (await browser.$("//nav[@aria-label='Primary']//button[normalize-space(.)='Restore']")).click();
  await sleep(120);

  // Filter toggle: Can't read ON then OFF
  const filterUnreadable = await tabUntil(browser, (f) => f?.text?.includes("Can't read"), 16);
  if (!filterUnreadable) throw new Error("Could not reach Can't read filter");
  await pressKey(browser, "Enter");
  await sleep(100);
  const filteredRows = await browser.execute(() => ({
    pressed: document.activeElement?.getAttribute("aria-pressed"),
    rows: document.querySelectorAll("[role='row'][data-row-index]").length,
  }));
  results.restore.actions.push({ name: "filter-unreadable-on", ...filteredRows });
  if (filteredRows.rows !== 1) results.faults.push(`Filter Can't read expected 1 row, got ${filteredRows.rows}`);
  await pressKey(browser, "Enter");
  await sleep(100);
  const restoredRows = await browser.execute(() => document.querySelectorAll("[role='row'][data-row-index]").length);
  if (restoredRows !== 4) results.faults.push(`Filter Can't read off expected 4 rows, got ${restoredRows}`);

  // Select-all box toggle: off (0 selected) then on (3 selected)
  const selectAll = await tabUntil(browser, (f) => f?.ariaLabel === "Select visible files", 6);
  if (!selectAll) throw new Error("Could not reach select-all checkbox");
  await pressKey(browser, "Space");
  await sleep(100);
  const afterSelectAll1 = await browser.execute(() => ({
    checked: document.activeElement?.checked,
    summary: document.querySelector(".restore-selected-count, .restore-bottom-group")?.textContent?.trim() ?? "",
    checkedBoxes: document.querySelectorAll("[role='row'][data-row-index] input[type='checkbox']:checked").length,
  }));
  results.restore.actions.push({ name: "select-all-off", ...afterSelectAll1 });
  await pressKey(browser, "Space");
  await sleep(100);
  const afterSelectAll2 = await browser.execute(() => ({
    checked: document.activeElement?.checked,
    checkedBoxes: document.querySelectorAll("[role='row'][data-row-index] input[type='checkbox']:checked").length,
  }));
  results.restore.actions.push({ name: "select-all-on", ...afterSelectAll2 });
  if (afterSelectAll2.checkedBoxes !== 3) {
    results.faults.push(`Select-all on expected 3 checked rows, got ${afterSelectAll2.checkedBoxes}`);
  }

  // Estimate ? tip: focus opens, Escape closes, Enter opens, Escape closes
  const tip = await tabUntil(browser, (f) => f?.ariaLabel?.startsWith("Help:") || f?.text === "?", 6);
  if (!tip) throw new Error("Could not reach Estimate ? tip");
  const tipOpen1 = await browser.execute(() => document.activeElement?.getAttribute("aria-expanded"));
  await pressKey(browser, "Escape");
  const tipClosed1 = await browser.execute(() => document.activeElement?.getAttribute("aria-expanded"));
  await pressKey(browser, "Enter");
  const tipOpen2 = await browser.execute(() => document.activeElement?.getAttribute("aria-expanded"));
  await pressKey(browser, "Escape");
  const tipClosed2 = await browser.execute(() => document.activeElement?.getAttribute("aria-expanded"));
  results.restore.actions.push({ name: "estimate-tip", tipOpen1, tipClosed1, tipOpen2, tipClosed2 });
  if (tipOpen1 !== "true" || tipClosed1 !== "false" || tipOpen2 !== "true" || tipClosed2 !== "false") {
    results.faults.push(`Estimate ? tip states wrong: ${JSON.stringify({ tipOpen1, tipClosed1, tipOpen2, tipClosed2 })}`);
  }

  // List keyboard: Home, Enter (Details open/close on corrupt.mp3), Space (no toggle on unreadable),
  // ArrowDown, Space (toggles ONLY focused row), Shift+ArrowDown, End, Ctrl+A!
  const listRow = await tabUntil(browser, (f) => f?.role === "row", 6);
  if (!listRow) throw new Error("Could not reach Restore list row");
  await pressKey(browser, "Home");
  const homeFocus = await readFocusDetailed(browser);
  results.restore.actions.push({ name: "list-home", rowIndex: homeFocus?.rowIndex, text: homeFocus?.text });

  // Open & close Details on corrupt.mp3 with Enter!
  await pressKey(browser, "Enter");
  await sleep(100);
  const detailsOpen = await browser.execute(() => document.querySelector(".restore-row-detail-popup") !== null);
  results.restore.actions.push({ name: "row-details-open-enter", detailsOpen });
  if (!detailsOpen) results.faults.push("Enter on unreadable row corrupt.mp3 did not open Details popup");
  await pressKey(browser, "Enter");
  await sleep(100);
  const detailsClosed = await browser.execute(() => document.querySelector(".restore-row-detail-popup") === null);
  results.restore.actions.push({ name: "row-details-close-enter", detailsClosed });
  if (!detailsClosed) results.faults.push("Second Enter on corrupt.mp3 did not close Details popup");

  // Uncheck all first via Ctrl+A check later: toggle row 1 (song-1.wav) with Space!
  await pressKey(browser, "ArrowDown");
  const song1Focus = await readFocusDetailed(browser);
  await checkFocus(browser, results, "restore-list-arrow-down-song1", song1Focus);
  const beforeToggle = await browser.execute(() => {
    const r = document.activeElement;
    return {
      text: r?.textContent?.trim(),
      checked: r?.querySelector("input[type='checkbox']")?.checked,
      totalChecked: document.querySelectorAll("[role='row'][data-row-index] input[type='checkbox']:checked").length,
    };
  });
  await pressKey(browser, "Space");
  await sleep(80);
  const afterToggle = await browser.execute(() => {
    const r = document.activeElement;
    return {
      text: r?.textContent?.trim(),
      checked: r?.querySelector("input[type='checkbox']")?.checked,
      totalChecked: document.querySelectorAll("[role='row'][data-row-index] input[type='checkbox']:checked").length,
    };
  });
  results.restore.actions.push({ name: "row-space-toggle", before: beforeToggle, after: afterToggle });
  if (beforeToggle.checked === afterToggle.checked) {
    results.faults.push("Space on focused row song-1.wav did not toggle its checkbox");
  }

  // Shift+ArrowDown
  await pressCombo(browser, "Shift", "ArrowDown");
  await sleep(80);
  const afterShiftDown = await browser.execute(() => ({
    focusedRow: document.activeElement?.getAttribute("data-row-index"),
    totalChecked: document.querySelectorAll("[role='row'][data-row-index] input[type='checkbox']:checked").length,
  }));
  results.restore.actions.push({ name: "list-shift-arrow-down", ...afterShiftDown });

  // End
  await pressKey(browser, "End");
  const endFocus = await readFocusDetailed(browser);
  results.restore.actions.push({ name: "list-end", rowIndex: endFocus?.rowIndex });
  if (endFocus?.rowIndex !== "3") results.faults.push(`End expected rowIndex 3, got ${endFocus?.rowIndex}`);

  // Ctrl+A selects all 3 selectable rows
  await pressCombo(browser, "Control", "a");
  await sleep(100);
  const afterCtrlA = await browser.execute(() => ({
    totalChecked: document.querySelectorAll("[role='row'][data-row-index] input[type='checkbox']:checked").length,
  }));
  results.restore.actions.push({ name: "list-ctrl-a", ...afterCtrlA });
  if (afterCtrlA.totalChecked !== 3) results.faults.push(`Ctrl+A expected 3 checked rows, got ${afterCtrlA.totalChecked}`);

  // Uncheck song-1 and song-2 with keyboard so only 1 file runs as Encode only!
  await pressKey(browser, "Home");
  await pressKey(browser, "ArrowDown"); // song-1
  await pressKey(browser, "Space"); // uncheck song-1
  await pressKey(browser, "ArrowDown"); // song-2
  await pressKey(browser, "Space"); // uncheck song-2
  const singleSelected = await browser.execute(() =>
    document.querySelectorAll("[role='row'][data-row-index] input[type='checkbox']:checked").length,
  );
  if (singleSelected !== 1) results.faults.push(`Expected 1 selected file for Encode only run, got ${singleSelected}`);

  // Format choice with keyboard: stays focused on <select> while saving!
  const fmt = await tabUntil(browser, (f) => f?.tag === "select" || f?.ariaLabel === "Output format", 8);
  if (!fmt) throw new Error("Could not reach Output format select");
  const fmtBefore = await browser.execute(() => document.activeElement?.value);
  await pressKey(browser, "ArrowDown");
  await sleep(250);
  const fmtAfterInfo = await browser.execute(() => ({
    tag: document.activeElement?.tagName.toLowerCase(),
    value: document.activeElement?.value ?? null,
    isBody: document.activeElement === document.body,
  }));
  await pressKey(browser, "ArrowUp");
  await sleep(250);
  const fmtRestoredInfo = await browser.execute(() => ({
    tag: document.activeElement?.tagName.toLowerCase(),
    value: document.activeElement?.value ?? null,
    isBody: document.activeElement === document.body,
  }));
  results.restore.actions.push({ name: "format-change", fmtBefore, fmtAfter: fmtAfterInfo, fmtRestored: fmtRestoredInfo });
  if (fmtAfterInfo.isBody || fmtAfterInfo.value !== "wav" || fmtRestoredInfo.isBody || fmtRestoredInfo.value !== "flac") {
    results.faults.push(`Format select focus/value fault: before=${fmtBefore} after=${JSON.stringify(fmtAfterInfo)} restored=${JSON.stringify(fmtRestoredInfo)}`);
  }

  // Restore switch OFF -> Encode only!
  const sw = await tabUntil(browser, (f) => f?.role === "switch", 4);
  if (!sw) throw new Error("Could not reach Restore switch");
  await pressKey(browser, "Space");
  await sleep(120);
  const swState = await browser.execute(() => ({
    checked: document.activeElement?.checked,
    startBtnText: [...document.querySelectorAll("button")].find((b) => /^(Restore|Encode)\s+\d+/.test(b.textContent ?? ""))?.textContent?.trim(),
  }));
  results.restore.actions.push({ name: "restore-switch-off", ...swState });
  if (swState.checked !== false || swState.startBtnText !== "Encode 1") {
    results.faults.push(`Restore switch off expected Encode 1, got ${JSON.stringify(swState)}`);
  }

  // Output button (focus only)
  const outBtn = await tabUntil(browser, (f) => f?.text?.startsWith("Output:"), 4);
  await checkFocus(browser, results, "restore-output-btn-focus-only", outBtn?.focus);

  // Start button -> Enter! Verify Encode 1 finishes as done in Queue!
  const startBtn = await tabUntil(browser, (f) => f?.text === "Encode 1", 4);
  await checkFocus(browser, results, "restore-start-encode-1", startBtn?.focus);
  await pressKey(browser, "Enter");
  await browser.waitUntil(async () => (await browser.$("h1").getText()) === "Queue", { timeout: 10000 });
  await browser.waitUntil(
    async () => {
      const jobs = await browser.execute(() => window.__TAURI_INTERNALS__.invoke("list_jobs"));
      return jobs.length === 1 && jobs[0].state === "done" && jobs[0].restoreEnabled === false;
    },
    { timeout: 25000, timeoutMsg: "Encode 1 job started by keyboard did not finish as done in Queue" },
  );
  results.restore.actions.push({ name: "encode-1-finished-in-queue", ok: true });
}

async function runSettingsKeyboard(browser, results) {
  const workDir = join(E2E_DATA_DIR, "kb-settings");
  if (existsSync(workDir)) rmSync(workDir, { recursive: true, force: true });
  const outA = join(workDir, "out-a");
  const outB = join(workDir, "out-b");
  const outC = join(workDir, "out-c");
  mkdirSync(outA, { recursive: true });
  mkdirSync(outB, { recursive: true });
  mkdirSync(outC, { recursive: true });

  await browser.execute(
    async (folder) => {
      const invoke = window.__TAURI_INTERNALS__.invoke;
      await invoke("set_settings", { patch: { outputFolder: folder, outputFormat: "flac" } });
      for (const step of ["caveat", "outputFolder", "benchmark"]) {
        await invoke("complete_setup_step", { step });
      }
    },
    outA,
  );
  await browser.refresh();
  await browser.waitUntil(
    async () => (await browser.$$("nav[aria-label='Primary'] button")).length === 4,
    { timeout: 15000 },
  );
  await browser.setWindowSize(1100, 720);
  await sleep(150);
  await (await browser.$("//nav[@aria-label='Primary']//button[normalize-space(.)='Settings']")).click();
  await browser.waitUntil(async () => (await browser.$("h1").getText()) === "Settings", {
    timeout: 10000,
  });
  await sleep(150);

  results.settings = { actions: [] };
  const assertFocusNotBody = async (step) => {
    const info = await readFocusDetailed(browser);
    results.stops.push({ step, ...info });
    if (!info || info.isBody) {
      results.faults.push(
        `${step}: focus fell to document.body after activation (${JSON.stringify(info)})`,
      );
    }
    return info;
  };

  await browser.execute(() => document.getElementById("heading-settings")?.focus());
  const folderInput = await tabUntil(browser, (f) => f?.id === "setting-output-folder", 8);
  if (!folderInput) {
    throw new Error("Could not Tab to the Settings folder input");
  }

  const saveAndAssert = async (key, folder, label) => {
    await browser.$("#setting-output-folder").setValue(folder);
    await sleep(80);
    const saveStop = await tabUntil(browser, (f) => f?.text === "Save folder", 6);
    if (!saveStop) {
      throw new Error(`Could not Tab to Save folder for the ${label} case`);
    }
    const before = await readFocusDetailed(browser);
    results.settings.actions.push({ name: `save-folder-${label}-before`, ...before });
    await pressKey(browser, key);
    await browser.waitUntil(
      async () =>
        await browser.execute(() => {
          const row = document.getElementById("setting-output-folder")?.closest(".setting-row");
          if (!row) return false;
          return [...row.querySelectorAll(".status-chip")].some((el) =>
            (el.textContent ?? "").trim().includes("Saved"),
          );
        }),
      { timeout: 10000, timeoutMsg: `Settings did not show Saved after Save folder by ${label}` },
    );
    await sleep(160);
    const after = await assertFocusNotBody(`settings-save-folder-by-${label}`);
    results.settings.actions.push({
      name: `save-folder-${label}-after`,
      tag: after?.tag ?? null,
      id: after?.id ?? null,
      text: after?.text ?? null,
      isBody: after?.isBody ?? null,
    });
    return after;
  };

  await saveAndAssert("Space", outB, "space");
  await saveAndAssert("Enter", outC, "enter");

  // Walk the remaining Settings controls with real keys and assert no activation drops focus to body.
  await browser.execute(() => document.getElementById("heading-settings")?.focus());
  const activateAndAssert = async (name, predicate, key) => {
    const hit = await tabUntil(browser, predicate, 16);
    if (!hit) {
      results.faults.push(`settings-walk: Tab could not reach ${name}`);
      return;
    }
    await pressKey(browser, key);
    await sleep(250);
    await assertFocusNotBody(`settings-activate-${name}`);
  };

  await activateAndAssert(
    "output-format-arrow",
    (f) => f?.role === "radio" && f?.text === "FLAC",
    "ArrowRight",
  );
  await activateAndAssert(
    "restore-switch",
    (f) => f?.id === "setting-restore-default",
    "Space",
  );
  await activateAndAssert(
    "volume-switch",
    (f) => f?.id === "setting-volume-matching",
    "Space",
  );
}

async function runQueueKeyboardAndContrast(browser, results) {
  const workDir = join(E2E_DATA_DIR, "kb-queue");
  if (existsSync(workDir)) rmSync(workDir, { recursive: true, force: true });
  const inDir = join(workDir, "in");
  const outDir = join(workDir, "out");
  mkdirSync(inDir, { recursive: true });
  mkdirSync(outDir, { recursive: true });

  writeSineWav(join(inDir, "done-1.wav"), 0.5);
  for (let i = 1; i <= 3; i++) writeSineWav(join(inDir, `long-${i}.wav`), 120);

  await browser.execute(
    async (folder, rootDir, doneFile) => {
      const invoke = window.__TAURI_INTERNALS__.invoke;
      await invoke("set_settings", { patch: { outputFolder: folder, outputFormat: "flac" } });
      await new Promise((resolveDone, rejectDone) => {
        const cb = window.__TAURI_INTERNALS__.transformCallback((raw) => {
          const event = raw && typeof raw === "object" && "message" in raw ? raw.message : raw;
          if (event?.payload?.kind === "scanFinished") resolveDone();
          else if (event?.payload?.kind === "failed") rejectDone(new Error(JSON.stringify(event.payload.error)));
        });
        invoke("start_scan", { roots: [rootDir], onEvent: `__CHANNEL__:${cb}` }).catch(rejectDone);
      });
      const id = window.__TAURI_INTERNALS__.transformCallback(() => {});
      await invoke("start_batch", {
        items: [{ inputRoot: rootDir, inputPath: doneFile, restoreEnabled: false }],
        onEvent: `__CHANNEL__:${id}`,
      });
    },
    outDir,
    inDir,
    join(inDir, "done-1.wav"),
  );
  await browser.waitUntil(
    async () => (await browser.execute(() => window.__TAURI_INTERNALS__.invoke("list_jobs"))).some((j) => j.state === "done"),
    { timeout: 25000 },
  );

  // Start 3 long Opus jobs -> active + waiting + done
  await browser.execute(
    async (rootDir, files) => {
      const invoke = window.__TAURI_INTERNALS__.invoke;
      await invoke("set_settings", { patch: { outputFormat: "opus" } });
      const id = window.__TAURI_INTERNALS__.transformCallback(() => {});
      await invoke("start_batch", {
        items: files.map((inputPath) => ({ inputRoot: rootDir, inputPath, restoreEnabled: false })),
        onEvent: `__CHANNEL__:${id}`,
      });
    },
    inDir,
    [1, 2, 3].map((i) => join(inDir, `long-${i}.wav`)),
  );
  await browser.refresh();
  await browser.waitUntil(async () => (await browser.$$("nav[aria-label='Primary'] button")).length === 4, { timeout: 15000 });
  await (await browser.$("//nav[@aria-label='Primary']//button[normalize-space(.)='Queue']")).click();
  await browser.waitUntil(async () => (await browser.$$(".queue-row, .queue-active-card")).length >= 2, { timeout: 15000 });
  results.queue = { actions: [] };

  // Collect incomplete contrast nodes on Queue + Settings + About + NvidiaSetup + History.
  for (const theme of ["light", "dark"]) {
    await setColorScheme(browser, theme);
    await collectContrast(browser, results, `${theme} Queue mixed-active 1100x720`);
  }
  await setColorScheme(browser, "light");

  // 0. Queue list keyboard walk (ArrowDown, End, Home) on roving list rows.
  await browser.setWindowSize(1100, 720);
  await browser.$("h1").click();
  const firstQueueRow = await tabUntil(
    browser,
    (f) => f?.tag === "article" && f.inMain && f.jobId !== null,
    18,
  );
  if (!firstQueueRow) {
    results.faults.push("Could not Tab to a Queue list row");
  } else {
    await checkFocus(browser, results, "queue-list-initial-row", firstQueueRow.focus);
    const id0 = firstQueueRow.focus.jobId;
    await pressKey(browser, "ArrowDown");
    await sleep(100);
    const downRow = await readFocusDetailed(browser);
    await checkFocus(browser, results, "queue-list-arrow-down", downRow);
    await pressKey(browser, "End");
    await sleep(100);
    const endRow = await readFocusDetailed(browser);
    await checkFocus(browser, results, "queue-list-end", endRow);
    await pressKey(browser, "Home");
    await sleep(100);
    const homeRow = await readFocusDetailed(browser);
    await checkFocus(browser, results, "queue-list-home", homeRow);
    results.queue.actions.push({
      name: "queue-list-arrows-home-end",
      id0,
      afterDown: downRow?.jobId,
      afterEnd: endRow?.jobId,
      afterHome: homeRow?.jobId,
    });
  }

  // 1. Cancel all dialog keyboard trap & Escape focus return!
  await browser.setWindowSize(1100, 720);
  await browser.$("h1").click();
  const cancelAllHit = await tabUntil(browser, (f) => f?.text === "Cancel all", 12);
  if (!cancelAllHit) throw new Error("Could not Tab to Cancel all");
  await checkFocus(browser, results, "queue-cancel-all-before-dialog", cancelAllHit.focus);
  await pressKey(browser, "Enter");
  await browser.waitUntil(async () => (await browser.$$("dialog[open]")).length === 1, { timeout: 5000 });
  await sleep(100);
  const dialogInitial = await readFocusDetailed(browser);
  await checkFocus(browser, results, "queue-dialog-initial", dialogInitial);
  if (!dialogInitial?.inDialog) results.faults.push("Cancel all dialog did not move focus into dialog");
  for (let i = 1; i <= 3; i++) {
    await pressKey(browser, "Tab");
    const f = await readFocusDetailed(browser);
    if (!f?.inDialog) results.faults.push(`Cancel all dialog Tab #${i} escaped dialog: ${JSON.stringify(f)}`);
  }
  await pressCombo(browser, "Shift", "Tab");
  const afterShift = await readFocusDetailed(browser);
  if (!afterShift?.inDialog) results.faults.push(`Cancel all dialog Shift+Tab escaped dialog: ${JSON.stringify(afterShift)}`);
  await pressKey(browser, "Escape");
  await browser.waitUntil(async () => (await browser.$$("dialog[open]")).length === 0, { timeout: 5000 });
  await sleep(100);
  const afterEsc = await readFocusDetailed(browser);
  await checkFocus(browser, results, "queue-dialog-after-escape", afterEsc);
  if (afterEsc?.text !== "Cancel all") {
    results.faults.push(`Escape did not return focus to Cancel all; got ${JSON.stringify(afterEsc)}`);
  }
  results.queue.actions.push({ name: "dialog-focus-trap-and-escape", dialogInitial: dialogInitial?.text, afterEsc: afterEsc?.text });

  // 2a. Waiting job Cancel via keyboard (target a .queue-row Cancel button, NOT ActiveJobCard).
  // Note: pipeline.rs sets a cancel flag and stops the waiting job when the worker reaches it,
  // so it remains "queued" until the active job finishes or is cancelled.
  const waitingCancel = await tabUntil(
    browser,
    (f) => f?.text === "Cancel" && f.inMain && f.jobId !== null,
    25,
  );
  let targetCancel = waitingCancel;
  const hitInList = waitingCancel
    ? await browser.execute(() => document.activeElement?.closest(".queue-row") !== null)
    : false;
  if (waitingCancel && !hitInList) {
    const nextWaiting = await tabUntil(
      browser,
      (f) => f?.text === "Cancel" && f.inMain && f.jobId !== null,
      10,
    );
    if (nextWaiting) targetCancel = nextWaiting;
  }
  let cancelledWaitingJobId = null;
  if (!targetCancel) {
    results.faults.push("Could not Tab to Cancel button of a waiting job in Queue");
  } else {
    await checkFocus(browser, results, "queue-waiting-cancel-btn", targetCancel.focus);
    cancelledWaitingJobId = Number(targetCancel.focus.jobId);
    await pressKey(browser, "Enter");
    await sleep(300);
    const afterWaitCancel = await readFocusDetailed(browser);
    await checkFocus(browser, results, "queue-after-waiting-cancel", afterWaitCancel);
    const stateAfterWaitCancel = await browser.execute(async (jid) => {
      const jobs = await window.__TAURI_INTERNALS__.invoke("list_jobs");
      return jobs.find((x) => x.id === jid)?.state ?? null;
    }, cancelledWaitingJobId);
    results.queue.actions.push({
      name: "waiting-cancel-focus-after",
      jobId: cancelledWaitingJobId,
      stateImmediatelyAfter: stateAfterWaitCancel,
      afterCancel: afterWaitCancel,
    });
  }

  // 2b. Active job Cancel via keyboard so the worker stops it and reaches the flagged waiting job.
  await browser.$("h1").click();
  const activeCancelHit = await tabUntil(
    browser,
    (f) => f?.text === "Cancel" && f.inMain && f.jobId !== null,
    18,
  );
  if (activeCancelHit) {
    const activeJobId = Number(activeCancelHit.focus.jobId);
    await checkFocus(browser, results, "queue-active-cancel-btn", activeCancelHit.focus);
    await pressKey(browser, "Enter");
    await browser.waitUntil(
      async () => {
        const jobs = await browser.execute(() => window.__TAURI_INTERNALS__.invoke("list_jobs"));
        const a = jobs.find((x) => x.id === activeJobId);
        const w = cancelledWaitingJobId !== null ? jobs.find((x) => x.id === cancelledWaitingJobId) : null;
        return a?.state === "cancelled" && (!w || w.state === "cancelled");
      },
      { timeout: 20000, timeoutMsg: "Active + flagged waiting job did not reach cancelled state" },
    );
    await sleep(200);
    const afterActiveCancel = await readFocusDetailed(browser);
    await checkFocus(browser, results, "queue-after-active-cancel", afterActiveCancel);
    results.queue.actions.push({
      name: "active-cancel-and-flagged-waiting-cancelled",
      activeJobId,
      cancelledWaitingJobId,
      afterActiveCancel,
    });
  }

  // Wait for Queue UI to render Retry button(s) on cancelled job(s).
  try {
    await browser.waitUntil(
      async () => (await browser.$$("//button[normalize-space(.)='Retry']")).length >= 1,
      { timeout: 10000, timeoutMsg: "Retry button did not appear in Queue UI within 10 s after cancel" },
    );
  } catch (waitErr) {
    results.queue.retryWaitError = String(waitErr.message);
  }

  const queueAfterCancelSnap = await browser.execute(async () => ({
    jobs: await window.__TAURI_INTERNALS__.invoke("list_jobs"),
    buttons: [...document.querySelectorAll("button")].map((b) => ({
      text: (b.textContent ?? "").trim().replace(/\s+/g, " "),
      disabled: b.disabled,
    })),
  }));
  results.queue.afterCancelSnap = queueAfterCancelSnap;

  // 3. Retry via keyboard on cancelled job!
  await browser.$("h1").click();
  const retryHit = await tabUntil(browser, (f) => f?.text === "Retry", 30);
  if (!retryHit) {
    results.faults.push(`Could not Tab to Retry button on cancelled job (buttons=${JSON.stringify(queueAfterCancelSnap.buttons)})`);
  } else {
    await checkFocus(browser, results, "queue-retry-btn", retryHit.focus);
    await pressKey(browser, "Enter");
    await sleep(300);
    const afterRetry = await readFocusDetailed(browser);
    await checkFocus(browser, results, "queue-after-retry", afterRetry);
    results.queue.actions.push({ name: "retry-focus-after", afterRetry });
  }

  // 4. Open location (focus only!)
  await browser.$("h1").click();
  const openLoc = await tabUntil(browser, (f) => f?.text === "Open location", 25);
  if (!openLoc) {
    results.faults.push("Could not Tab to Open location button on done job");
  } else {
    await checkFocus(browser, results, "queue-open-location-focus-only", openLoc.focus);
    results.queue.actions.push({ name: "open-location-reachable", ok: true });
  }

  // 5. Focus visibility & Shift+Tab back out at 800x600!
  await browser.setWindowSize(800, 600);
  await sleep(140);
  await browser.$("h1").click();
  const listRow800 = await tabUntil(browser, (f) => f?.tag === "article" || f?.text === "Cancel all", 12);
  await checkFocus(browser, results, "queue-800x600-first-control", listRow800?.focus);
  const backSidebar = await shiftTabUntil(browser, (f) => f?.inNav === true, 16);
  if (!backSidebar) results.faults.push("queue-800x600: Shift+Tab could not exit back to sidebar");
  results.queue.actions.push({ name: "shift-tab-to-sidebar-800x600", ok: Boolean(backSidebar) });

  // 6. Cancel all via dialog Confirm with keyboard!
  await browser.setWindowSize(1100, 720);
  await browser.$("h1").click();
  const ca = await tabUntil(browser, (f) => f?.text === "Cancel all", 12);
  await pressKey(browser, "Enter");
  await browser.waitUntil(async () => (await browser.$$("dialog[open]")).length === 1, { timeout: 5000 });
  await tabUntil(browser, (f) => f?.inDialog && f?.text === "Cancel all", 3);
  await pressKey(browser, "Enter");
  await browser.waitUntil(
    async () => {
      const jobs = await browser.execute(() => window.__TAURI_INTERNALS__.invoke("list_jobs"));
      return jobs.every((j) => j.state === "done" || j.state === "cancelled" || j.state === "failed");
    },
    { timeout: 25000 },
  );
  await sleep(160);
  const afterCancelAll = await readFocusDetailed(browser);
  await checkFocus(browser, results, "queue-after-cancel-all-confirm", afterCancelAll);
  results.queue.actions.push({ name: "cancel-all-confirm-focus-after", afterCancelAll });

  // 7. Also collect Settings / About / NvidiaSetup / History incomplete contrast nodes!
  for (const route of ["History", "Settings"]) {
    await (await browser.$(`//nav[@aria-label='Primary']//button[normalize-space(.)='${route}']`)).click();
    await sleep(140);
    for (const theme of ["light", "dark"]) {
      await setColorScheme(browser, theme);
      await collectContrast(browser, results, `${theme} ${route} 1100x720`);
    }
  }
  await browser.execute(() => {
    window.location.hash = "#/nvidia-setup";
  });
  await browser.waitUntil(async () => (await browser.$("h1").getText()) === "NVIDIA GPU setup", { timeout: 5000 });
  for (const theme of ["light", "dark"]) {
    await setColorScheme(browser, theme);
    await collectContrast(browser, results, `${theme} NvidiaSetup 1100x720`);
  }
}

async function runContinueRecoveryKeyboard(results) {
  // Real kill-and-restart to surface Queue "Continue" button!
  const workDir = join(E2E_DATA_DIR, "kb-continue");
  if (existsSync(workDir)) rmSync(workDir, { recursive: true, force: true });
  const inDir = join(workDir, "in");
  const outDir = join(workDir, "out");
  mkdirSync(inDir, { recursive: true });
  mkdirSync(outDir, { recursive: true });
  for (let i = 1; i <= 3; i++) writeSineWav(join(inDir, `cont-${i}.wav`), 120);

  let d1 = spawnDriver();
  let b1 = null;
  try {
    await waitForDriver(`http://${HOST}:${DRIVER_PORT}`);
    b1 = await startSession();
    await waitForTauriInvoke(b1);
    await b1.execute(async (folder, rootDir, files) => {
      const invoke = window.__TAURI_INTERNALS__.invoke;
      for (const step of ["caveat", "outputFolder", "benchmark"]) {
        await invoke("complete_setup_step", { step });
      }
      await invoke("set_settings", { patch: { outputFolder: folder, outputFormat: "opus" } });
      await new Promise((resolveDone, rejectDone) => {
        const cb = window.__TAURI_INTERNALS__.transformCallback((raw) => {
          const event = raw && typeof raw === "object" && "message" in raw ? raw.message : raw;
          if (event?.payload?.kind === "scanFinished") resolveDone();
          else if (event?.payload?.kind === "failed") rejectDone(new Error(JSON.stringify(event.payload.error)));
        });
        invoke("start_scan", { roots: [rootDir], onEvent: `__CHANNEL__:${cb}` }).catch(rejectDone);
      });
      const id = window.__TAURI_INTERNALS__.transformCallback(() => {});
      await invoke("start_batch", {
        items: files.map((inputPath) => ({ inputRoot: rootDir, inputPath, restoreEnabled: false })),
        onEvent: `__CHANNEL__:${id}`,
      });
    }, outDir, inDir, [1, 2, 3].map((i) => join(inDir, `cont-${i}.wav`)));
    await sleep(500);
  } finally {
    if (b1) { try { await b1.deleteSession(); } catch {} }
    await stopProcessTree(d1);
  }
  await sleep(600);

  // Restart app -> waiting jobs remain -> Continue button should appear on Queue!
  let d2 = spawnDriver();
  let b2 = null;
  try {
    await waitForDriver(`http://${HOST}:${DRIVER_PORT}`);
    b2 = await startSession();
    await waitForTauriInvoke(b2);
    await (await b2.$("//nav[@aria-label='Primary']//button[normalize-space(.)='Queue']")).click();
    await b2.waitUntil(
      async () => (await b2.$$("//button[normalize-space(.)='Continue']")).length === 1,
      { timeout: 15000, timeoutMsg: "Continue button did not appear after crash recovery" },
    );
    await b2.$("h1").click();
    const contBtn = await tabUntil(b2, (f) => f?.text === "Continue", 12);
    if (!contBtn) {
      results.faults.push("Could not Tab to Continue button on Queue after restart");
    } else {
      await checkFocus(b2, results, "queue-continue-btn", contBtn.focus);
      await pressKey(b2, "Enter");
      await b2.waitUntil(
        async () => (await b2.$$("//button[normalize-space(.)='Continue']")).length === 0,
        { timeout: 10000, timeoutMsg: "Continue button did not disappear after Enter" },
      );
      await sleep(160);
      const afterCont = await readFocusDetailed(b2);
      await checkFocus(b2, results, "queue-after-continue", afterCont);
      results.queue.actions.push({ name: "continue-focus-after", afterCont });
      // Stop the resumed batch cleanly.
      await b2.execute(() => window.__TAURI_INTERNALS__.invoke("cancel_batch").catch(() => {}));
      await sleep(300);
    }
  } finally {
    if (b2) { try { await b2.deleteSession(); } catch {} }
    await stopProcessTree(d2);
  }
}

async function run() {
  assertE2eBinary(APP_BINARY);
  if (process.platform === "win32") {
    assertWebView2MatchesDriver(readInstalledWebView2Version(), PINNED_EDGE_DRIVER_VERSION);
  }
  mkdirSync(SHOT_DIR, { recursive: true });
  if (existsSync(E2E_DATA_DIR)) rmSync(E2E_DATA_DIR, { recursive: true, force: true });
  mkdirSync(E2E_DATA_DIR, { recursive: true });

  const results = {
    part: PART,
    stops: [],
    faults: [],
    incompleteContrast: [],
  };

  try {
    if (PART === "fr-restore") {
      const driver = spawnDriver();
      let browser = null;
      try {
        await waitForDriver(`http://${HOST}:${DRIVER_PORT}`);
        browser = await startSession();
        await waitForFile(join(E2E_DATA_DIR, "melomae.db"));
        await waitForTauriInvoke(browser);
        await runFirstRunKeyboard(browser, results);
        await runRestoreKeyboard(browser, results);
      } finally {
        if (browser) { try { await browser.deleteSession(); } catch {} }
        await stopProcessTree(driver);
      }
    } else if (PART === "settings") {
      const driver = spawnDriver();
      let browser = null;
      try {
        await waitForDriver(`http://${HOST}:${DRIVER_PORT}`);
        browser = await startSession();
        await waitForFile(join(E2E_DATA_DIR, "melomae.db"));
        await waitForTauriInvoke(browser);
        await runSettingsKeyboard(browser, results);
      } finally {
        if (browser) { try { await browser.deleteSession(); } catch {} }
        await stopProcessTree(driver);
      }
    } else if (PART === "queue") {
      const driver = spawnDriver();
      let browser = null;
      try {
        await waitForDriver(`http://${HOST}:${DRIVER_PORT}`);
        browser = await startSession();
        await waitForFile(join(E2E_DATA_DIR, "melomae.db"));
        await waitForTauriInvoke(browser);
        await browser.execute(async () => {
          for (const step of ["caveat", "outputFolder", "benchmark"]) {
            await window.__TAURI_INTERNALS__.invoke("complete_setup_step", { step });
          }
        });
        await browser.refresh();
        await browser.waitUntil(async () => (await browser.$$("nav[aria-label='Primary'] button")).length === 4, { timeout: 15000 });
        await runQueueKeyboardAndContrast(browser, results);
      } finally {
        if (browser) { try { await browser.deleteSession(); } catch {} }
        await stopProcessTree(driver);
      }
      await sleep(400);
      await runContinueRecoveryKeyboard(results);
    }
  } finally {
    writeFileSync(REPORT_FILE, `${JSON.stringify(results, null, 2)}\n`, "utf8");
    console.log(`Keyboard E2E (${PART}): ${results.stops.length} stops, ${results.faults.length} faults, ${results.incompleteContrast.length} incomplete contrast nodes. Report: ${REPORT_FILE}`);
  }
  if (results.faults.length > 0) {
    console.error("FAULTS:\n" + results.faults.map((f) => "  - " + f).join("\n"));
    process.exit(1);
  }
}

run().catch((err) => {
  console.error(err);
  process.exit(1);
});
