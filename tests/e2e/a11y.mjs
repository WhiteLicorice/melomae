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
import { Key, remote } from "webdriverio";

import {
  assertE2eBinary,
  assertWebView2MatchesDriver,
} from "./preflight.mjs";
import { scanPageAxe } from "./axe-scan.mjs";

const __dirname = dirname(fileURLToPath(import.meta.url));
const repoRoot = resolve(__dirname, "..", "..");

const DRIVER_PORT = Number(process.env.E2E_DRIVER_PORT ?? "4444");
const NATIVE_PORT = Number(process.env.E2E_NATIVE_PORT ?? "4445");
const HOST = "127.0.0.1";
const PART = process.env.E2E_A11Y_PART ?? "all"; // "all" | "shell" | "work"

const APP_ID = "io.github.whitelicorice.melomae";
const DEFAULT_TARGET_DIR = join(repoRoot, "target-e2e");
const PROFILE = process.env.E2E_PROFILE ?? "debug";
const APP_BINARY = process.env.E2E_APP_BINARY
  ? resolve(process.env.E2E_APP_BINARY)
  : join(
      process.env.E2E_TARGET_DIR ? resolve(process.env.E2E_TARGET_DIR) : DEFAULT_TARGET_DIR,
      PROFILE,
      process.platform === "win32" ? "melomae.exe" : "melomae",
    );

const PINNED_EDGE_DRIVER_VERSION = "159.0.4402.78";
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

const E2E_DATA_DIR = join(dirname(APP_BINARY), "e2e-data");
const SHOT_DIR = process.env.E2E_SHOT_DIR
  ? resolve(process.env.E2E_SHOT_DIR)
  : join(repoRoot, "test-results", "e2e");
const REPORT_FILE = process.env.E2E_REPORT_FILE
  ? resolve(process.env.E2E_REPORT_FILE)
  : join(SHOT_DIR, PART === "all" ? "e2e-a11y-measurements.json" : `e2e-a11y-${PART}.json`);

const ROUTES = ["Restore", "Queue", "History", "Settings"];
const SIZES = [
  { name: "1100x720", width: 1100, height: 720 },
  { name: "800x600", width: 800, height: 600 },
  { name: "800x600-200pct", width: 400, height: 300 },
];

function snapshotDirectory(dir) {
  if (!existsSync(dir)) return new Map();
  const entries = new Map();
  const walk = (current) => {
    for (const item of readdirSync(current, { withFileTypes: true })) {
      const full = join(current, item.name);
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
  if (result.status !== 0) return null;
  const trimmed = result.stdout.trim();
  return trimmed.length > 0 ? trimmed : null;
}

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

async function waitForDriver(url, timeoutMs = 15000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      const response = await fetch(`${url}/status`);
      if (response.ok) return;
    } catch {
      // Wait for tauri-driver to bind.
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
  throw new Error(`Expected app database at ${filePath} was not created within ${timeoutMs} ms`);
}

async function waitForTauriInvoke(browser) {
  await browser.waitUntil(
    async () =>
      await browser.execute(() => typeof window.__TAURI_INTERNALS__?.invoke === "function"),
    { timeout: 15000, timeoutMsg: "Tauri invoke did not initialize" },
  );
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

function spawnDriver() {
  const driverArgs = [
    "--port",
    String(DRIVER_PORT),
    "--native-port",
    String(NATIVE_PORT),
    "--native-driver",
    NATIVE_DRIVER,
  ];
  if (process.platform !== "win32") {
    driverArgs.push("--native-host", HOST);
  }
  return spawn(TAURI_DRIVER, driverArgs, {
    stdio: ["ignore", "pipe", "pipe"],
    windowsHide: true,
  });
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

async function navButton(browser, label) {
  return browser.$(`//nav[@aria-label='Primary']//button[normalize-space(.)='${label}']`);
}

async function pressKey(browser, key) {
  await browser.keys([Key[key] ?? key]);
  await sleep(90);
}

async function pressShiftTab(browser) {
  await browser.keys([Key.Shift, Key.Tab]);
  await sleep(90);
}

async function readFocus(browser) {
  return browser.execute(() => {
    const el = document.activeElement;
    if (!el) return null;
    const style = window.getComputedStyle(el);
    return {
      tag: el.tagName.toLowerCase(),
      id: el.id || null,
      role: el.getAttribute("role") || null,
      ariaLabel: el.getAttribute("aria-label") || null,
      ariaChecked: el.getAttribute("aria-checked") || null,
      ariaDescribedBy: el.getAttribute("aria-describedby") || null,
      text: (el.textContent ?? "").trim().slice(0, 60),
      inNav: el.closest("nav[aria-label='Primary']") !== null,
      inMain: el.closest("#main-content") !== null,
      isBody: el === document.body,
      outlineStyle: style.outlineStyle,
      outlineWidth: style.outlineWidth,
      outlineOffset: style.outlineOffset,
      matchesFocusVisible: el.matches(":focus-visible"),
    };
  });
}

function assertFocusRing(name, info) {
  if (!info) {
    throw new Error(`Missing focused element for ${name}`);
  }
  if (info.isBody) {
    throw new Error(`Focus fell to document.body at ${name}: ${JSON.stringify(info)}`);
  }
  if (!info.matchesFocusVisible) {
    throw new Error(`${name} did not match :focus-visible (${JSON.stringify(info)})`);
  }
  if (info.outlineStyle === "none" || info.outlineWidth !== "2px" || info.outlineOffset !== "2px") {
    throw new Error(`${name} focus ring mismatch: ${JSON.stringify(info)}`);
  }
}

async function readFocusSettled(browser) {
  const deadline = Date.now() + 2000;
  let info = await readFocus(browser);
  while (
    !(
      info &&
      !info.isBody &&
      info.matchesFocusVisible &&
      info.outlineStyle !== "none" &&
      info.outlineWidth === "2px" &&
      info.outlineOffset === "2px"
    ) &&
    Date.now() < deadline
  ) {
    await sleep(100);
    const next = await readFocus(browser);
    if (!next) break;
    info = next;
  }
  return info;
}

async function recordStop(browser, keyboard, name) {
  const info = await readFocusSettled(browser);
  keyboard.stops.push({ name, ...info });
  assertFocusRing(name, info);
  return info;
}

async function shiftTabToShellLink(browser, keyboard, name, label) {
  await pressShiftTab(browser);
  const stop = await recordStop(browser, keyboard, name);
  if (
    stop.tag !== "button" ||
    stop.ariaLabel !== label ||
    stop.text !== "" ||
    stop.inNav ||
    stop.inMain
  ) {
    throw new Error(`Expected shell ${label} link outside the menu, got ${JSON.stringify(stop)}`);
  }
  const tipId = `tip-shell-${label.toLowerCase()}`;
  const tip = await browser.execute((id) => {
    const el = document.getElementById(id);
    return {
      hidden: el ? el.hidden : null,
      text: el ? (el.textContent ?? "").trim() : null,
    };
  }, tipId);
  keyboard.tooltips.push({ name: `${name}-focus-tooltip`, ...tip });
  if (tip.hidden !== false || tip.text !== label) {
    throw new Error(
      `Expected open ${label} tooltip on focus, got ${JSON.stringify(tip)} (stop ${JSON.stringify(stop)})`,
    );
  }
  if (stop.ariaDescribedBy !== tipId) {
    throw new Error(`Expected ${label} aria-describedby ${tipId}, got ${JSON.stringify(stop)}`);
  }
  return stop;
}

async function shiftTabToProfileLink(browser, keyboard, name) {
  await pressShiftTab(browser);
  const stop = await recordStop(browser, keyboard, name);
  const label = "Open the GitHub profile by WhiteLicorice";
  if (
    stop.tag !== "a" ||
    stop.ariaLabel !== label ||
    stop.text !== "by WhiteLicorice" ||
    stop.inNav ||
    stop.inMain
  ) {
    throw new Error(`Expected shell profile link outside the menu, got ${JSON.stringify(stop)}`);
  }
  return stop;
}

async function pressShellLinkKeyWithoutOpening(browser, keyName, label) {
  await browser.execute((label) => {
    window.__shellLinkClick = null;
    if (window.__shellLinkProbe) {
      document.removeEventListener("click", window.__shellLinkProbe, true);
      window.__shellLinkProbe = null;
    }
    const handler = (event) => {
      const target = event.target instanceof Element ? event.target.closest("button, a") : null;
      if (!target || target.getAttribute("aria-label") !== label) return;
      window.__shellLinkClick = { label };
      event.preventDefault();
      event.stopImmediatePropagation();
      document.removeEventListener("click", handler, true);
      window.__shellLinkProbe = null;
    };
    window.__shellLinkProbe = handler;
    document.addEventListener("click", handler, true);
  }, label);
  await pressKey(browser, keyName);
  const click = await browser.execute(() => window.__shellLinkClick);
  if (!click || click.label !== label) {
    throw new Error(`${keyName} did not activate the ${label} button: ${JSON.stringify(click)}`);
  }
  await browser.execute(() => {
    window.__shellLinkClick = null;
  });
}

async function readTooltip(browser, popupId, triggerSelector) {
  return browser.execute(
    (id, selector) => {
      const popup = document.getElementById(id);
      const trigger = document.querySelector(selector);
      return {
        hidden: popup ? popup.hidden : null,
        expanded: trigger ? trigger.getAttribute("aria-expanded") : null,
        text: popup ? (popup.textContent ?? "").trim() : null,
      };
    },
    popupId,
    triggerSelector,
  );
}

async function expectTooltip(browser, keyboard, name, popupId, triggerSelector, expectedOpen) {
  const state = await readTooltip(browser, popupId, triggerSelector);
  keyboard.tooltips.push({ name, ...state });
  if (state.hidden !== !expectedOpen) {
    throw new Error(
      `Tooltip ${popupId} state mismatch at ${name}: hidden=${state.hidden}, expected hidden=${!expectedOpen}`,
    );
  }
  if (state.expanded !== String(expectedOpen)) {
    throw new Error(
      `Tooltip ${popupId} aria-expanded mismatch at ${name}: ${state.expanded}, expected ${expectedOpen}`,
    );
  }
  return state;
}

async function waitForSaved(browser) {
  try {
    await browser.waitUntil(
      async () =>
        await browser.execute(() => {
          const row = document.activeElement?.closest?.(".setting-row");
          if (!row) return false;
          return [...row.querySelectorAll(".status-chip")].some((el) =>
            (el.textContent ?? "").trim().includes("Saved"),
          );
        }),
      { timeout: 10000, timeoutMsg: "Settings did not show Saved status in the active row after keyboard change" },
    );
  } catch (error) {
    const state = await browser.execute(() => ({
      chips: [...document.querySelectorAll(".setting-row .status-chip")].map((el) => (el.textContent ?? "").trim()),
      alert: document.querySelector(".error-banner[role='alert']")?.textContent ?? null,
      active: {
        tag: document.activeElement?.tagName,
        text: (document.activeElement?.textContent ?? "").trim(),
        role: document.activeElement?.getAttribute("role"),
        checked: document.activeElement?.getAttribute("aria-checked"),
        id: document.activeElement?.id,
      },
    }));
    throw new Error(`Settings did not show Saved: ${JSON.stringify(state)} (${error.message})`);
  }
  await sleep(120);
}

async function readSegmentedSelection(browser, groupId) {
  return browser.execute((id) => {
    const active = document.activeElement;
    const group = document.getElementById(id);
    const checked = group?.querySelector("button[role='radio'][aria-checked='true']");
    return {
      isBody: active === document.body,
      focusedText: (active?.textContent ?? "").trim(),
      focusedInGroup: active?.closest(`#${id}`) !== null,
      selectedText: (checked?.textContent ?? "").trim(),
    };
  }, groupId);
}

async function setColorScheme(browser, value) {
  const attempts = [];
  for (const endpoint of ["ms/cdp/execute", "goog/cdp/execute"]) {
    const response = await fetch(
      `http://${HOST}:${DRIVER_PORT}/session/${browser.sessionId}/${endpoint}`,
      {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({
          cmd: "Emulation.setEmulatedMedia",
          params: {
            features: [{ name: "prefers-color-scheme", value }],
          },
        }),
      },
    );
    const bodyText = await response.text();
    await sleep(220);
    const matches = await browser.execute(
      (expected) => window.matchMedia(`(prefers-color-scheme: ${expected})`).matches,
      value,
    );
    attempts.push({ endpoint, status: response.status, body: bodyText.slice(0, 200), matches });
    if (matches) return attempts;
  }
  throw new Error(`Could not enable prefers-color-scheme: ${value} via CDP: ${JSON.stringify(attempts)}`);
}

async function markSetupComplete(browser) {
  await waitForTauriInvoke(browser);
  await browser.execute(async () => {
    for (const step of ["caveat", "outputFolder", "benchmark"]) {
      await window.__TAURI_INTERNALS__.invoke("complete_setup_step", { step });
    }
  });
  await browser.refresh();
  await browser.waitUntil(
    async () => (await browser.$$("nav[aria-label='Primary'] button")).length === 4,
    { timeout: 15000, timeoutMsg: "Primary nav did not render four destinations" },
  );
}

async function recordScan(browser, measurements, label) {
  const summary = await scanPageAxe(browser, label);
  measurements.a11y.scans.push(summary);
  return summary;
}

async function runGateProbes(browser, measurements) {
  measurements.a11y.probes = {};

  // 1. Empty page probe via blank data URL.
  const originalUrl = await browser.getUrl();
  await browser.url("data:text/html,<!doctype html><html><body></body></html>");
  await sleep(100);
  let emptyCaught = null;
  try {
    await scanPageAxe(browser, "empty probe");
  } catch (error) {
    emptyCaught = error;
  }
  await browser.url(originalUrl);
  await browser.waitUntil(
    async () => (await browser.$$("nav[aria-label='Primary'] button")).length === 4,
    { timeout: 15000 },
  );
  if (!emptyCaught || !/empty/i.test(String(emptyCaught.message))) {
    throw new Error(`Empty probe did not fail with empty page error: ${emptyCaught ? emptyCaught.message : "scan passed"}`);
  }
  measurements.a11y.probes.empty = {
    failedAsExpected: true,
    message: String(emptyCaught.message).slice(0, 300),
  };

  await browser.setWindowSize(1100, 720);
  await sleep(120);

  // 2. Broken label probe.
  await browser.execute(() => {
    const probe = document.createElement("button");
    probe.id = "a11y-label-probe";
    probe.type = "button";
    document.querySelector(".work-area")?.prepend(probe);
  });
  let labelCaught = null;
  try {
    await scanPageAxe(browser, "label probe");
  } catch (error) {
    labelCaught = error;
  } finally {
    await browser.execute(() => document.getElementById("a11y-label-probe")?.remove());
  }
  if (!labelCaught || !/button-name/.test(String(labelCaught.message))) {
    throw new Error(`Label probe did not fail with button-name: ${labelCaught ? labelCaught.message : "scan passed"}`);
  }
  measurements.a11y.probes.label = {
    rule: "button-name",
    failedAsExpected: true,
    message: String(labelCaught.message).slice(0, 300),
  };

  // 3. Broken contrast probe.
  await browser.execute(() => {
    const probe = document.createElement("p");
    probe.id = "a11y-contrast-probe";
    probe.textContent = "Contrast probe";
    probe.style.color = "rgb(30, 30, 30)";
    probe.style.backgroundColor = "rgb(0, 0, 0)";
    probe.style.fontSize = "16px";
    probe.style.lineHeight = "24px";
    probe.style.padding = "8px";
    document.querySelector(".work-area")?.prepend(probe);
  });
  let contrastCaught = null;
  try {
    await scanPageAxe(browser, "contrast probe");
  } catch (error) {
    contrastCaught = error;
  } finally {
    await browser.execute(() => document.getElementById("a11y-contrast-probe")?.remove());
  }
  if (!contrastCaught || !/color-contrast/.test(String(contrastCaught.message))) {
    throw new Error(`Contrast probe did not fail with color-contrast: ${contrastCaught ? contrastCaught.message : "scan passed"}`);
  }
  measurements.a11y.probes.contrast = {
    rule: "color-contrast",
    failedAsExpected: true,
    message: String(contrastCaught.message).slice(0, 300),
  };
  measurements.a11y.contrastProbe = measurements.a11y.probes.contrast;

  // 4. Broken role probe.
  await browser.execute(() => {
    const probe = document.createElement("div");
    probe.id = "a11y-role-probe";
    probe.setAttribute("role", "bogus-role");
    probe.textContent = "Role probe";
    document.querySelector(".work-area")?.prepend(probe);
  });
  let roleCaught = null;
  try {
    await scanPageAxe(browser, "role probe");
  } catch (error) {
    roleCaught = error;
  } finally {
    await browser.execute(() => document.getElementById("a11y-role-probe")?.remove());
  }
  if (!roleCaught || !/aria-roles/.test(String(roleCaught.message))) {
    throw new Error(`Role probe did not fail with aria-roles: ${roleCaught ? roleCaught.message : "scan passed"}`);
  }
  measurements.a11y.probes.role = {
    rule: "aria-roles",
    failedAsExpected: true,
    message: String(roleCaught.message).slice(0, 300),
  };
}

async function runFirstRunScans(browser, measurements) {
  await browser.waitUntil(
    async () => (await browser.$$("h1")).length > 0,
    { timeout: 15000, timeoutMsg: "First run screen did not render" },
  );
  const h1Text = await browser.$("h1").getText();
  if (h1Text !== "What it does") {
    throw new Error(`Expected First run step 1 'What it does', got '${h1Text}'`);
  }

  for (const theme of ["light", "dark"]) {
    await setColorScheme(browser, theme);
    for (const size of SIZES) {
      await browser.setWindowSize(size.width, size.height);
      await sleep(160);
      await recordScan(browser, measurements, `${theme} FirstRun step1 ${size.name}`);
    }
  }
  await setColorScheme(browser, "light");
  await browser.setWindowSize(1100, 720);
  await sleep(120);
  await (await browser.$("//button[normalize-space(.)='Continue']")).click();
  await browser.waitUntil(async () => (await browser.$("h1").getText()) === "Where to save", {
    timeout: 10000,
  });

  const firstRunOut = join(E2E_DATA_DIR, "first-run-out");
  mkdirSync(firstRunOut, { recursive: true });
  const folderInput = await browser.$("input[type='text']");
  await folderInput.setValue(firstRunOut);

  for (const theme of ["light", "dark"]) {
    await setColorScheme(browser, theme);
    for (const size of SIZES) {
      await browser.setWindowSize(size.width, size.height);
      await sleep(160);
      await recordScan(browser, measurements, `${theme} FirstRun step2 ${size.name}`);
    }
  }
  await setColorScheme(browser, "light");
  await browser.setWindowSize(1100, 720);
  await sleep(120);
  await (await browser.$("//button[normalize-space(.)='Continue']")).click();
  await browser.waitUntil(async () => (await browser.$("h1").getText()) === "How fast", {
    timeout: 10000,
  });
  await browser.waitUntil(
    async () => (await browser.$$("[role='alert']")).length > 0,
    { timeout: 15000, timeoutMsg: "Expected failed speed test alert on FirstRun step 3 (no model)" },
  );

  for (const theme of ["light", "dark"]) {
    await setColorScheme(browser, theme);
    for (const size of SIZES) {
      await browser.setWindowSize(size.width, size.height);
      await sleep(160);
      await recordScan(browser, measurements, `${theme} FirstRun step3-failed ${size.name}`);
    }
  }
  await setColorScheme(browser, "light");
  await browser.setWindowSize(1100, 720);
  await sleep(120);
  await (await browser.$("//button[normalize-space(.)='Continue']")).click();
  await browser.waitUntil(
    async () => (await browser.$$("nav[aria-label='Primary'] button")).length === 4,
    { timeout: 15000, timeoutMsg: "First run did not transition to main app shell" },
  );
}

async function runShellScans(browser, themeLabel, measurements) {
  for (const size of SIZES) {
    await browser.setWindowSize(size.width, size.height);
    await sleep(180);
    for (const route of ROUTES) {
      await (await navButton(browser, route)).click();
      await sleep(140);
      await recordScan(browser, measurements, `${themeLabel} ${route} ${size.name}`);
    }
    // About sub-screen (from Settings)
    await (await browser.$("//button[normalize-space(.)='About']")).click();
    await browser.waitUntil(async () => (await browser.$("h1").getText()) === "About", {
      timeout: 5000,
    });
    await sleep(120);
    await recordScan(browser, measurements, `${themeLabel} About ${size.name}`);
    await (await browser.$("//button[normalize-space(.)='Back to Settings']")).click();
    await browser.waitUntil(async () => (await browser.$("h1").getText()) === "Settings", {
      timeout: 5000,
    });
    // GPU setup sub-screen (reachable via hash even without NVIDIA GPU)
    await browser.execute(() => {
      window.location.hash = "#/nvidia-setup";
    });
    await browser.waitUntil(async () => (await browser.$("h1").getText()) === "NVIDIA GPU setup", {
      timeout: 5000,
    });
    await sleep(120);
    await recordScan(browser, measurements, `${themeLabel} NvidiaSetup ${size.name}`);
    await (await browser.$("//button[normalize-space(.)='Back to Settings']")).click();
    await browser.waitUntil(async () => (await browser.$("h1").getText()) === "Settings", {
      timeout: 5000,
    });
  }

  for (const size of [SIZES[0], SIZES[2]]) {
    await browser.setWindowSize(size.width, size.height);
    await sleep(180);
    await (await navButton(browser, "Settings")).click();
    await sleep(140);
    const trigger = await browser.$("button[aria-label='Help: Default output folder']");
    await trigger.scrollIntoView();
    await sleep(100);
    await trigger.click();
    await sleep(140);
    const tooltip = await readTooltip(
      browser,
      "tip-output-folder",
      "button[aria-label='Help: Default output folder']",
    );
    if (tooltip.hidden !== false) {
      throw new Error(`Tooltip did not open (${themeLabel} ${size.name}): ${JSON.stringify(tooltip)}`);
    }
    await recordScan(browser, measurements, `${themeLabel} Settings tooltip ${size.name}`);
    await pressKey(browser, "Escape");
    await sleep(100);
  }

  await browser.setWindowSize(1100, 720);
  await sleep(140);
  await (await navButton(browser, "Settings")).click();
  await sleep(140);
  const missingFolder =
    process.platform === "win32"
      ? "Z:\\melomae-missing-e2e-folder"
      : "/melomae-missing-e2e-folder";
  const input = await browser.$("#setting-output-folder");
  await input.setValue(missingFolder);
  const saveButton = await browser.$("//button[normalize-space(.)='Save folder']");
  await saveButton.click();
  await browser.waitUntil(
    async () => (await browser.$$(".error-banner[role='alert'], .field-error-text[role='alert']")).length > 0,
    { timeout: 10000, timeoutMsg: `Settings save error did not appear (${themeLabel})` },
  );
  await sleep(100);
  await recordScan(browser, measurements, `${themeLabel} Settings error 1100x720`);

  await (await navButton(browser, "Restore")).click();
  await sleep(140);
}

async function runKeyboardShellJourney(browser, measurements) {
  const keyboard = {
    stops: [],
    tooltips: [],
    trap: null,
    finalState: null,
  };
  measurements.a11y.keyboard = keyboard;

  await browser.refresh();
  await browser.waitUntil(
    async () => (await browser.$$("nav[aria-label='Primary'] button")).length === 4,
    { timeout: 15000 },
  );
  await browser.setWindowSize(1100, 720);
  await sleep(150);

  // 1. Skip link with real keys.
  await pressKey(browser, "Tab");
  const skip = await recordStop(browser, keyboard, "skip-link");
  if (skip.text !== "Skip to content") {
    throw new Error(`First Tab did not focus Skip to content: ${JSON.stringify(skip)}`);
  }
  await pressKey(browser, "Enter");
  const afterSkip = await browser.execute(() => ({
    id: document.activeElement?.id ?? null,
    heading: document.querySelector("h1")?.textContent?.trim() ?? null,
  }));
  if (afterSkip.id !== "main-content" || afterSkip.heading !== "Restore") {
    throw new Error(`Skip link by keyboard failed: ${JSON.stringify(afterSkip)}`);
  }
  keyboard.stops.push({ name: "skip-target", ...(await readFocus(browser)) });

  // 2. Walk sidebar and visit all 4 primary routes.
  // The profile link and GitHub link sit after the four menu items, the lute link before them.
  await shiftTabToProfileLink(browser, keyboard, "shell-link-profile");
  await pressShellLinkKeyWithoutOpening(
    browser,
    "Enter",
    "Open the GitHub profile by WhiteLicorice",
  );
  await shiftTabToShellLink(browser, keyboard, "shell-link-github", "GitHub");
  await pressShellLinkKeyWithoutOpening(browser, "Space", "GitHub");
  await pressShellLinkKeyWithoutOpening(browser, "Enter", "GitHub");
  for (const expected of ["Settings", "History", "Queue", "Restore"]) {
    await pressShiftTab(browser);
    const stop = await recordStop(browser, keyboard, `nav-${expected.toLowerCase()}`);
    if (!stop.inNav || stop.text !== expected) {
      throw new Error(`Expected sidebar ${expected}, got ${JSON.stringify(stop)}`);
    }
  }
  await shiftTabToShellLink(browser, keyboard, "shell-link-website", "Website");
  await pressShellLinkKeyWithoutOpening(browser, "Enter", "Website");
  await pressShellLinkKeyWithoutOpening(browser, "Space", "Website");
  await pressKey(browser, "Tab");
  const restoreNav = await recordStop(browser, keyboard, "nav-restore-again");
  if (!restoreNav.inNav || restoreNav.text !== "Restore") {
    throw new Error(`Expected sidebar Restore, got ${JSON.stringify(restoreNav)}`);
  }
  await pressKey(browser, "Enter");
  await sleep(120);
  await recordStop(browser, keyboard, "activate-restore");

  await pressKey(browser, "Tab");
  const queueNav = await recordStop(browser, keyboard, "nav-queue");
  if (!queueNav.inNav || queueNav.text !== "Queue") {
    throw new Error(`Expected sidebar Queue, got ${JSON.stringify(queueNav)}`);
  }
  await pressKey(browser, "Enter");
  await sleep(120);
  const queueHeading = await recordStop(browser, keyboard, "heading-queue");
  if (queueHeading.tag !== "h1" || queueHeading.text !== "Queue") {
    throw new Error(`Enter on Queue did not focus its heading: ${JSON.stringify(queueHeading)}`);
  }

  await shiftTabToProfileLink(browser, keyboard, "nav-to-history-shell-profile");
  await shiftTabToShellLink(browser, keyboard, "nav-to-history-shell-github", "GitHub");
  for (const expected of ["Settings", "History"]) {
    await pressShiftTab(browser);
    const stop = await recordStop(browser, keyboard, `nav-to-history-${expected.toLowerCase()}`);
    if (!stop.inNav || stop.text !== expected) {
      throw new Error(`Expected sidebar ${expected}, got ${JSON.stringify(stop)}`);
    }
  }
  await pressKey(browser, "Enter");
  await sleep(120);
  const historyHeading = await recordStop(browser, keyboard, "heading-history");
  if (historyHeading.tag !== "h1" || historyHeading.text !== "History") {
    throw new Error(`Enter on History did not focus its heading: ${JSON.stringify(historyHeading)}`);
  }

  await shiftTabToProfileLink(browser, keyboard, "nav-to-settings-shell-profile");
  await shiftTabToShellLink(browser, keyboard, "nav-to-settings-shell-github", "GitHub");
  await pressShiftTab(browser);
  const settingsNav = await recordStop(browser, keyboard, "nav-to-settings");
  if (!settingsNav.inNav || settingsNav.text !== "Settings") {
    throw new Error(`Expected sidebar Settings, got ${JSON.stringify(settingsNav)}`);
  }
  await pressKey(browser, "Enter");
  await sleep(150);
  const settingsHeading = await recordStop(browser, keyboard, "heading-settings");
  if (settingsHeading.tag !== "h1" || settingsHeading.text !== "Settings") {
    throw new Error(`Enter on Settings did not focus its heading: ${JSON.stringify(settingsHeading)}`);
  }

  // 3. Every Settings control with real keys.
  const folderTriggerSelector = "button[aria-label='Help: Default output folder']";
  const restoreTriggerSelector = "button[aria-label='Help: Restore by default']";

  await pressKey(browser, "Tab");
  const helpFolder = await recordStop(browser, keyboard, "settings-help-folder");
  if (helpFolder.ariaLabel !== "Help: Default output folder") {
    throw new Error(`Expected folder help trigger, got ${JSON.stringify(helpFolder)}`);
  }
  await expectTooltip(browser, keyboard, "folder-focus-open", "tip-output-folder", folderTriggerSelector, true);
  await pressKey(browser, "Escape");
  await expectTooltip(browser, keyboard, "folder-escape-close", "tip-output-folder", folderTriggerSelector, false);
  await pressKey(browser, "Enter");
  await expectTooltip(browser, keyboard, "folder-enter-open", "tip-output-folder", folderTriggerSelector, true);
  await pressKey(browser, "Escape");
  await expectTooltip(browser, keyboard, "folder-escape-close-2", "tip-output-folder", folderTriggerSelector, false);

  await pressKey(browser, "Tab");
  const inputStop = await recordStop(browser, keyboard, "settings-folder-input");
  if (inputStop.id !== "setting-output-folder") {
    throw new Error(`Expected folder input, got ${JSON.stringify(inputStop)}`);
  }
  const folderBefore = await browser.$("#setting-output-folder").getValue();
  await browser.keys([Key.End]);
  await sleep(60);
  await browser.keys(["x"]);
  await sleep(100);
  const folderDraft = await browser.$("#setting-output-folder").getValue();
  if (folderDraft !== `${folderBefore}x`) {
    throw new Error(`Typing x did not edit folder input: ${folderDraft} (before=${folderBefore})`);
  }

  // Tab across Browse -> Save folder, then Shift+Tab back.
  await pressKey(browser, "Tab");
  const browseStop = await recordStop(browser, keyboard, "settings-browse-folder");
  if (browseStop.text !== "Browse") {
    throw new Error(`Expected Browse button, got ${JSON.stringify(browseStop)}`);
  }
  await pressKey(browser, "Tab");
  const saveStop = await recordStop(browser, keyboard, "settings-save-folder");
  if (saveStop.text !== "Save folder") {
    throw new Error(`Expected Save folder button, got ${JSON.stringify(saveStop)}`);
  }
  await pressShiftTab(browser);
  await pressShiftTab(browser);
  const inputAgain = await recordStop(browser, keyboard, "settings-folder-input-again");
  if (inputAgain.id !== "setting-output-folder") {
    throw new Error(`Expected folder input again, got ${JSON.stringify(inputAgain)}`);
  }
  await pressKey(browser, "Escape");
  const folderRestored = await browser.$("#setting-output-folder").getValue();
  if (folderRestored !== folderBefore) {
    throw new Error(`Escape did not restore folder input: ${folderRestored} vs ${folderBefore}`);
  }

  // Tab past Browse -> Save folder (aria-disabled, still focusable) -> Output format.
  await pressKey(browser, "Tab"); // Browse
  await pressKey(browser, "Tab"); // Save folder
  const disabledSaveStop = await recordStop(browser, keyboard, "settings-save-folder-not-dirty");
  if (disabledSaveStop.text !== "Save folder") {
    throw new Error(`Expected Save folder after Browse, got ${JSON.stringify(disabledSaveStop)}`);
  }
  const disabledSaveAttrs = await browser.execute(() => {
    const el = document.activeElement;
    return {
      ariaDisabled: el ? el.getAttribute("aria-disabled") : null,
      disabled: el instanceof HTMLButtonElement ? el.disabled : null,
    };
  });
  if (disabledSaveAttrs.ariaDisabled !== "true" || disabledSaveAttrs.disabled !== false) {
    throw new Error(`Save folder should be aria-disabled and focusable: ${JSON.stringify(disabledSaveAttrs)}`);
  }
  await pressKey(browser, "Tab"); // Output format
  const formatStop = await recordStop(browser, keyboard, "settings-format");
  if (formatStop.role !== "radio") {
    throw new Error(`Expected output format radio, got ${JSON.stringify(formatStop)}`);
  }
  let formatState = await readSegmentedSelection(browser, "setting-output-format");
  if (!formatState.focusedInGroup || formatState.selectedText !== "FLAC") {
    throw new Error(`Unexpected initial format state: ${JSON.stringify(formatState)}`);
  }
  await pressKey(browser, "ArrowRight");
  await waitForSaved(browser);
  formatState = await readSegmentedSelection(browser, "setting-output-format");
  keyboard.stops.push({ name: "settings-format-right", ...formatState });
  if (formatState.isBody || !formatState.focusedInGroup || formatState.selectedText !== "MP3") {
    throw new Error(`ArrowRight focus/selection defect on Output format: ${JSON.stringify(formatState)}`);
  }
  await pressKey(browser, "ArrowLeft");
  await waitForSaved(browser);
  formatState = await readSegmentedSelection(browser, "setting-output-format");
  keyboard.stops.push({ name: "settings-format-left", ...formatState });
  if (formatState.isBody || !formatState.focusedInGroup || formatState.selectedText !== "FLAC") {
    throw new Error(`ArrowLeft focus/selection defect on Output format: ${JSON.stringify(formatState)}`);
  }

  await pressKey(browser, "Tab");
  const helpRestore = await recordStop(browser, keyboard, "settings-help-restore");
  if (helpRestore.ariaLabel !== "Help: Restore by default") {
    throw new Error(`Expected restore help trigger, got ${JSON.stringify(helpRestore)}`);
  }
  await expectTooltip(browser, keyboard, "restore-focus-open", "tip-restore-default", restoreTriggerSelector, true);
  await pressKey(browser, "Escape");
  await expectTooltip(browser, keyboard, "restore-escape-close", "tip-restore-default", restoreTriggerSelector, false);
  await pressKey(browser, "Enter");
  await expectTooltip(browser, keyboard, "restore-enter-open", "tip-restore-default", restoreTriggerSelector, true);
  await pressKey(browser, "Escape");
  await expectTooltip(browser, keyboard, "restore-escape-close-2", "tip-restore-default", restoreTriggerSelector, false);

  await pressKey(browser, "Tab");
  const restoreSwitchStop = await recordStop(browser, keyboard, "settings-restore-switch");
  if (restoreSwitchStop.role !== "switch") {
    throw new Error(`Expected restore switch, got ${JSON.stringify(restoreSwitchStop)}`);
  }
  await pressKey(browser, "Space");
  await waitForSaved(browser);
  const restoreOffFocus = await recordStop(browser, keyboard, "settings-restore-after-off");
  let restoreChecked = await browser.$("#setting-restore-default").isSelected();
  if (restoreOffFocus.id !== "setting-restore-default" || restoreChecked) {
    throw new Error(`Space off defect on Restore switch: checked=${restoreChecked} focus=${JSON.stringify(restoreOffFocus)}`);
  }
  await pressKey(browser, "Space");
  await waitForSaved(browser);
  restoreChecked = await browser.$("#setting-restore-default").isSelected();
  if (!restoreChecked) {
    throw new Error("Space did not turn Restore by default back on");
  }

  await pressKey(browser, "Tab");
  const deviceStop = await recordStop(browser, keyboard, "settings-device");
  if (deviceStop.role !== "radio") {
    throw new Error(`Expected device radio, got ${JSON.stringify(deviceStop)}`);
  }
  await pressKey(browser, "ArrowRight");
  await waitForSaved(browser);
  let deviceState = await readSegmentedSelection(browser, "setting-device");
  keyboard.stops.push({ name: "settings-device-right", ...deviceState });
  if (deviceState.isBody || !deviceState.focusedInGroup || deviceState.selectedText !== "CPU") {
    throw new Error(`ArrowRight focus/selection defect on Device: ${JSON.stringify(deviceState)}`);
  }
  await pressKey(browser, "ArrowLeft");
  await waitForSaved(browser);
  deviceState = await readSegmentedSelection(browser, "setting-device");
  keyboard.stops.push({ name: "settings-device-left", ...deviceState });
  if (deviceState.isBody || !deviceState.focusedInGroup || deviceState.selectedText !== "Auto") {
    throw new Error(`ArrowLeft focus/selection defect on Device: ${JSON.stringify(deviceState)}`);
  }

  await pressKey(browser, "Tab");
  let nextStop = await readFocus(browser);
  if (nextStop?.text === "Details") {
    await recordStop(browser, keyboard, "settings-model-details");
    await pressKey(browser, "Enter");
    const detailsOpen = await browser.execute(() => ({
      expanded: document.querySelector("button.disclosure-inline-btn")?.getAttribute("aria-expanded") ?? null,
      detailsShown: document.getElementById("model-details") !== null,
    }));
    if (detailsOpen.expanded !== "true" || !detailsOpen.detailsShown) {
      throw new Error(`Enter did not open model details: ${JSON.stringify(detailsOpen)}`);
    }
    await pressKey(browser, "Enter");
    await pressKey(browser, "Tab");
    nextStop = await readFocus(browser);
  }
  if (nextStop?.text === "Set up GPU") {
    await recordStop(browser, keyboard, "settings-gpu-setup-btn");
    await pressKey(browser, "Tab");
    nextStop = await readFocus(browser);
  }
  const volumeStop = await recordStop(browser, keyboard, "settings-volume-switch");
  if (volumeStop.role !== "switch") {
    throw new Error(`Expected volume switch, got ${JSON.stringify(volumeStop)}`);
  }
  await pressKey(browser, "Space");
  await waitForSaved(browser);
  const volumeOffFocus = await recordStop(browser, keyboard, "settings-volume-after-off");
  let volumeChecked = await browser.$("#setting-volume-matching").isSelected();
  if (volumeOffFocus.id !== "setting-volume-matching" || volumeChecked) {
    throw new Error(`Space off defect on Equal loudness switch: checked=${volumeChecked} focus=${JSON.stringify(volumeOffFocus)}`);
  }
  await pressKey(browser, "Space");
  await waitForSaved(browser);
  volumeChecked = await browser.$("#setting-volume-matching").isSelected();
  if (!volumeChecked) {
    throw new Error("Space did not turn Equal loudness back on");
  }

  // Tab to About button, open About by keyboard, return by keyboard.
  await pressKey(browser, "Tab");
  const aboutBtnStop = await recordStop(browser, keyboard, "settings-about-btn");
  if (aboutBtnStop.text !== "About") {
    throw new Error(`Expected About button, got ${JSON.stringify(aboutBtnStop)}`);
  }
  await pressKey(browser, "Enter");
  await browser.waitUntil(async () => (await browser.$("h1").getText()) === "About", {
    timeout: 5000,
  });
  await sleep(120);
  const aboutHeading = await recordStop(browser, keyboard, "heading-about");
  if (aboutHeading.tag !== "h1" || aboutHeading.text !== "About") {
    throw new Error(`Enter on About did not focus its heading: ${JSON.stringify(aboutHeading)}`);
  }
  await pressKey(browser, "Tab");
  const aboutFirstControl = await recordStop(browser, keyboard, "about-first-link");
  if (aboutFirstControl.text !== "GPL-3.0-only") {
    throw new Error(`Expected GPL-3.0-only after About heading, got ${JSON.stringify(aboutFirstControl)}`);
  }
  await pressShiftTab(browser);
  const aboutBackStop = await recordStop(browser, keyboard, "about-back-btn");
  if (aboutBackStop.text !== "Back to Settings") {
    throw new Error(`Expected Back to Settings on About via Shift+Tab, got ${JSON.stringify(aboutBackStop)}`);
  }
  await pressKey(browser, "Enter");
  await browser.waitUntil(async () => (await browser.$("h1").getText()) === "Settings", {
    timeout: 5000,
  });
  await sleep(120);
  const settingsReturnHeading = await recordStop(browser, keyboard, "heading-settings-return");
  if (settingsReturnHeading.tag !== "h1" || settingsReturnHeading.text !== "Settings") {
    throw new Error(`Return from About did not focus Settings heading: ${JSON.stringify(settingsReturnHeading)}`);
  }

  // Also test GPU setup keyboard return.
  await browser.execute(() => {
    window.location.hash = "#/nvidia-setup";
  });
  await browser.waitUntil(async () => (await browser.$("h1").getText()) === "NVIDIA GPU setup", {
    timeout: 5000,
  });
  await sleep(120);
  const nvidiaHeading = await recordStop(browser, keyboard, "heading-nvidia-setup");
  if (nvidiaHeading.tag !== "h1" || nvidiaHeading.text !== "NVIDIA GPU setup") {
    throw new Error(`Navigating to NVIDIA GPU setup did not focus its heading: ${JSON.stringify(nvidiaHeading)}`);
  }
  await pressShiftTab(browser);
  const nvidiaBackStop = await recordStop(browser, keyboard, "nvidia-back-btn");
  if (nvidiaBackStop.text !== "Back to Settings") {
    throw new Error(`Expected Back to Settings on NVIDIA GPU setup via Shift+Tab, got ${JSON.stringify(nvidiaBackStop)}`);
  }
  await pressKey(browser, "Enter");
  await browser.waitUntil(async () => (await browser.$("h1").getText()) === "Settings", {
    timeout: 5000,
  });
  await sleep(120);

  // 4. Leave no trap: Tab from Settings heading exits main content.
  let escaped = null;
  for (let i = 1; i <= 16; i++) {
    await pressKey(browser, "Tab");
    const info = await readFocus(browser);
    if (!info || !info.inMain) {
      escaped = { tabs: i, stop: info };
      break;
    }
  }
  keyboard.trap = escaped;
  if (!escaped) {
    throw new Error("Keyboard focus stayed trapped inside Settings controls after 16 Tab presses");
  }

  const finalState = await browser.execute(() => {
    const checkedText = (id) =>
      document.querySelector(`#${id} button[role='radio'][aria-checked='true']`)?.textContent?.trim() ?? null;
    return {
      folder: document.getElementById("setting-output-folder")?.value ?? null,
      format: checkedText("setting-output-format"),
      restoreDefault: document.getElementById("setting-restore-default")?.checked ?? null,
      device: checkedText("setting-device"),
      volumeMatching: document.getElementById("setting-volume-matching")?.checked ?? null,
    };
  });
  keyboard.finalState = finalState;
  if (
    finalState.folder !== folderBefore ||
    finalState.format !== "FLAC" ||
    finalState.restoreDefault !== true ||
    finalState.device !== "Auto" ||
    finalState.volumeMatching !== true
  ) {
    throw new Error(`Keyboard journey left Settings changed: ${JSON.stringify(finalState)}`);
  }
}

async function runWorkScansAndKeyboard(browser, measurements) {
  const workDir = join(E2E_DATA_DIR, "a11y-work");
  if (existsSync(workDir)) rmSync(workDir, { recursive: true, force: true });
  const inDir = join(workDir, "in");
  const outDir = join(workDir, "out");
  mkdirSync(inDir, { recursive: true });
  mkdirSync(outDir, { recursive: true });

  writeSineWav(join(inDir, "short-1.wav"), 0.5);
  writeSineWav(join(inDir, "short-2.wav"), 0.5);
  writeFileSync(join(inDir, "corrupt.mp3"), Buffer.from("not-an-mp3-frame-header-0000"));
  for (let i = 1; i <= 3; i++) {
    writeSineWav(join(inDir, `long-${i}.wav`), 120);
  }

  // Trigger real scan of inDir.
  await waitForTauriInvoke(browser);
  await browser.execute(
    async (folder, rootDir) => {
      const invoke = window.__TAURI_INTERNALS__.invoke;
      await invoke("set_settings", {
        patch: { outputFolder: folder, outputFormat: "flac" },
      });
      await new Promise((resolveDone, rejectDone) => {
        const scanCb = window.__TAURI_INTERNALS__.transformCallback((raw) => {
          const event = raw && typeof raw === "object" && "message" in raw ? raw.message : raw;
          if (event?.payload?.kind === "scanFinished") resolveDone();
          else if (event?.payload?.kind === "failed") {
            rejectDone(new Error(JSON.stringify(event.payload.error)));
          }
        });
        invoke("start_scan", { roots: [rootDir], onEvent: `__CHANNEL__:${scanCb}` }).catch(rejectDone);
      });
    },
    outDir,
    inDir,
  );
  await browser.refresh();
  await browser.waitUntil(
    async () => (await browser.$$("[role='row'][data-row-index]")).length >= 3,
    { timeout: 15000, timeoutMsg: "Restore list rows did not appear after scan" },
  );

  // Restore list + Details open matrix in both themes and all 3 sizes.
    // Row Details open + Queue + Restore list continue even if we want full diagnostics.
    const reportAll = process.env.E2E_A11Y_COLLECT_ALL === "1";
    const safeScan = async (label) => {
      try {
        await recordScan(browser, measurements, label);
      } catch (error) {
        if (!reportAll) throw error;
        measurements.a11y.errors = measurements.a11y.errors ?? [];
        measurements.a11y.errors.push({ label, message: String(error.message) });
      }
    };
  for (const theme of ["light", "dark"]) {
    await setColorScheme(browser, theme);
    for (const size of SIZES) {
      await browser.setWindowSize(size.width, size.height);
      await sleep(160);
      await safeScan(`${theme} Restore list ${size.name}`);
      if (theme === "light" && size.name === "1100x720" && process.env.E2E_SAVE_SHOTS === "1") {
        await browser.saveScreenshot(join(SHOT_DIR, "restore-list.png"));
      }
      const detailsBtn = await browser.$("button[aria-label='Details for corrupt.mp3']");
      if (await detailsBtn.isExisting()) {
        await detailsBtn.click();
        await sleep(120);
        await safeScan(`${theme} Restore Details ${size.name}`);
        await detailsBtn.click();
        await sleep(80);
      }
    }
  }

  // Restore list single tab-stop & keyboard navigation check.
  await setColorScheme(browser, "light");
  await browser.setWindowSize(1100, 720);
  await sleep(140);
  const restoreTabStops = await browser.execute(() => {
    const grid = document.querySelector(".restore-grid, [role='table'], [role='grid']");
    const rows = grid ? [...grid.querySelectorAll("[role='row'][data-row-index]")] : [];
    return {
      rowCount: rows.length,
      zeroTabRows: rows.filter((el) => el.getAttribute("tabindex") === "0").length,
      zeroTabTotal: grid ? grid.querySelectorAll("[tabindex='0']").length : 0,
    };
  });
  if (restoreTabStops.rowCount < 3 || restoreTabStops.zeroTabRows !== 1) {
    throw new Error(`Restore list must have 1 tab stop, got ${JSON.stringify(restoreTabStops)}`);
  }
  const firstRestoreRow = await browser.$("[role='row'][data-row-index='0']");
  await firstRestoreRow.click();
  await sleep(80);
  await pressKey(browser, "ArrowDown");
  const restoreKb = await readFocus(browser);
  if (!restoreKb || restoreKb.isBody || restoreKb.role !== "row") {
    throw new Error(`ArrowDown on Restore list failed: ${JSON.stringify(restoreKb)}`);
  }
  measurements.a11y.restoreListKeyboard = { tabStops: restoreTabStops, afterArrowDown: restoreKb };

  // Run one short restore-off batch so Queue has a "done" job.
  await browser.execute(
    async (rootDir, filePath) => {
      const invoke = window.__TAURI_INTERNALS__.invoke;
      const id = window.__TAURI_INTERNALS__.transformCallback(() => {});
      await invoke("start_batch", {
        items: [{ inputRoot: rootDir, inputPath: filePath, restoreEnabled: false }],
        onEvent: `__CHANNEL__:${id}`,
      });
    },
    inDir,
    join(inDir, "short-1.wav"),
  );
  await browser.waitUntil(
    async () => {
      const jobs = await browser.execute(async () => window.__TAURI_INTERNALS__.invoke("list_jobs"));
      return jobs.some((j) => j.state === "done");
    },
    { timeout: 25000, timeoutMsg: "Short restore-off job did not finish" },
  );

  // Switch to Opus and start 3 long jobs -> Queue has active + queued + done (mixed!).
  await browser.execute(
    async (rootDir, files) => {
      const invoke = window.__TAURI_INTERNALS__.invoke;
      await invoke("set_settings", { patch: { outputFormat: "opus" } });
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
    inDir,
    [1, 2, 3].map((i) => join(inDir, `long-${i}.wav`)),
  );
  await (await navButton(browser, "Queue")).click();
  await browser.waitUntil(
    async () => (await browser.$$(".queue-row, .queue-active-card")).length >= 2,
    { timeout: 15000, timeoutMsg: "Queue active/mixed state did not appear" },
  );

  for (const theme of ["light", "dark"]) {
    await setColorScheme(browser, theme);
    for (const size of SIZES) {
      await browser.setWindowSize(size.width, size.height);
      await sleep(160);
      await safeScan(`${theme} Queue mixed-active ${size.name}`);
    }
  }

  // Open Cancel all dialog and scan in both themes at 1100x720 and 400x300.
  await setColorScheme(browser, "light");
  await browser.setWindowSize(1100, 720);
  await sleep(140);
  const cancelAllBtn = await browser.$("//button[normalize-space(.)='Cancel all']");
  await cancelAllBtn.click();
  await browser.waitUntil(
    async () => (await browser.$$("dialog[open]")).length === 1,
    { timeout: 5000, timeoutMsg: "Cancel all dialog did not open" },
  );
  for (const theme of ["light", "dark"]) {
    await setColorScheme(browser, theme);
    for (const size of SIZES) {
      await browser.setWindowSize(size.width, size.height);
      await sleep(140);
      await safeScan(`${theme} Queue dialog ${size.name}`);
    }
  }
  await pressKey(browser, "Escape");
  await browser.waitUntil(
    async () => (await browser.$$("dialog[open]")).length === 0,
    { timeout: 5000 },
  );

  // Queue list single tab-stop & keyboard navigation check.
  await setColorScheme(browser, "light");
  await browser.setWindowSize(1100, 720);
  await sleep(140);
  const queueTabStops = await browser.execute(() => {
    const list = document.querySelector(".queue-list-inner, .queue-list-viewport");
    const rows = list ? [...list.querySelectorAll("[tabindex]")] : [];
    return {
      totalTabIndexed: rows.length,
      zeroTabCount: list ? list.querySelectorAll("[tabindex='0']").length : 0,
      rowButtons: rows.filter((el) => el.getAttribute("tabindex") === "0").map((el) => el.tagName),
    };
  });
  if (queueTabStops.zeroTabCount !== 1) {
    throw new Error(`Queue list must have 1 tab stop, got ${JSON.stringify(queueTabStops)}`);
  }
  measurements.a11y.queueListKeyboard = { tabStops: queueTabStops };

  // Confirm Cancel all to leave clean cancelled + done state and scan it.
  await (await browser.$("//button[normalize-space(.)='Cancel all']")).click();
  const dialog = await browser.$("dialog[open]");
  await (await dialog.$(".//button[normalize-space(.)='Cancel all']")).click();
  await browser.waitUntil(
    async () => {
      const jobs = await browser.execute(async () => window.__TAURI_INTERNALS__.invoke("list_jobs"));
      return jobs.some((j) => j.state === "cancelled");
    },
    { timeout: 25000, timeoutMsg: "Queue jobs did not cancel" },
  );
  await sleep(150);
  await safeScan("light Queue mixed-done-cancelled 1100x720");
  await setColorScheme(browser, "dark");
  await safeScan("dark Queue mixed-done-cancelled 1100x720");
  if ((measurements.a11y.errors?.length ?? 0) > 0) {
    writeFileSync(REPORT_FILE, `${JSON.stringify(measurements, null, 2)}\n`, "utf8");
    throw new Error(
      `Collected ${measurements.a11y.errors.length} violation(s) in work part:\n${measurements.a11y.errors.map((e) => `${e.label}: ${e.message}`).join("\n---\n")}`,
    );
  }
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
    const webview2 = readInstalledWebView2Version();
    assertWebView2MatchesDriver(webview2, PINNED_EDGE_DRIVER_VERSION);
  }

  mkdirSync(SHOT_DIR, { recursive: true });
  const realDirs = realAppDataDirs();
  const beforeSnapshots = realDirs.map((dir) => ({ dir, snap: snapshotDirectory(dir) }));

  if (existsSync(E2E_DATA_DIR)) {
    rmSync(E2E_DATA_DIR, { recursive: true, force: true });
  }
  mkdirSync(E2E_DATA_DIR, { recursive: true });

  const measurements = {
    part: PART,
    appBinary: APP_BINARY,
    e2eDataDir: E2E_DATA_DIR,
    platform: process.platform,
    a11y: {
      scans: [],
      probes: null,
      contrastProbe: null,
      keyboard: null,
      restoreListKeyboard: null,
      queueListKeyboard: null,
    },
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
    await waitForFile(join(E2E_DATA_DIR, "melomae.db"));
    await waitForTauriInvoke(browser);
    await browser.setWindowSize(1100, 720);
    await sleep(150);

    if (PART === "shell" || PART === "all") {
      await runFirstRunScans(browser, measurements);
      await runGateProbes(browser, measurements);
      await setColorScheme(browser, "light");
      await runShellScans(browser, "light", measurements);
      await setColorScheme(browser, "dark");
      await runShellScans(browser, "dark", measurements);
      await setColorScheme(browser, "light");
      writeFileSync(REPORT_FILE, `${JSON.stringify(measurements, null, 2)}\n`, "utf8");
      await runKeyboardShellJourney(browser, measurements);
      writeFileSync(REPORT_FILE, `${JSON.stringify(measurements, null, 2)}\n`, "utf8");
    }

    if (PART === "work" || PART === "all") {
      if (PART === "work") {
        await markSetupComplete(browser);
      } else {
        // The shell journey ends on Settings. Return to Restore before the work scans.
        const restoreNav = await browser.$(
          "//nav[@aria-label='Primary']//button[normalize-space(.)='Restore']",
        );
        await restoreNav.click();
        await browser.waitUntil(
          async () => (await browser.$("#heading-restore")).isDisplayed(),
          { timeout: 10000, timeoutMsg: "Restore heading did not appear after shell journey" },
        );
        await sleep(150);
      }
      await runWorkScansAndKeyboard(browser, measurements);
      writeFileSync(REPORT_FILE, `${JSON.stringify(measurements, null, 2)}\n`, "utf8");
    }
  } finally {
    if (browser) {
      try {
        await browser.deleteSession();
      } catch {
        // Session may already be closed.
      }
    }
    await stopProcessTree(driver);
    if (driverStderr.trim().length > 0 && !existsSync(REPORT_FILE)) {
      console.error("tauri-driver stderr:", driverStderr.trim());
    }
  }

  for (const { dir, snap } of beforeSnapshots) {
    if (!mapsEqual(snap, snapshotDirectory(dir))) {
      throw new Error(`Real app data folder changed during accessibility E2E (${dir})`);
    }
  }

  console.log(
    `Accessibility E2E (${PART}) passed: ${measurements.a11y.scans.length} scans. Measurements written to ${REPORT_FILE}`,
  );
}

run().catch((error) => {
  console.error(error);
  process.exit(1);
});
