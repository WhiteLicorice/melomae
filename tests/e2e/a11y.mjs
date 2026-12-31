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
const REPORT_FILE = join(SHOT_DIR, "e2e-a11y-measurements.json");

const ROUTES = ["Restore", "Queue", "History", "Settings"];
const SIZES = [
  { name: "1100x720", width: 1100, height: 720 },
  { name: "800x600", width: 800, height: 600 },
  { name: "800x600-200pct", width: 400, height: 300 },
];

function snapshotDirectory(dir) {
  if (!existsSync(dir)) {
    return new Map();
  }
  const entries = new Map();
  const walk = (current) => {
    for (const item of readdirSync(current, { withFileTypes: true })) {
      const full = join(current, item.name);
      const rel = full.slice(dir.length);
      const info = statSync(full);
      entries.set(rel, `${info.isDirectory() ? "d" : "f"}:${info.size}:${info.mtimeMs}`);
      if (item.isDirectory()) {
        walk(full);
      }
    }
  };
  walk(dir);
  return entries;
}

function mapsEqual(a, b) {
  if (a.size !== b.size) {
    return false;
  }
  for (const [k, v] of a) {
    if (b.get(k) !== v) {
      return false;
    }
  }
  return true;
}

function realAppDataDirs() {
  if (process.platform === "win32") {
    const dirs = [];
    if (process.env.APPDATA) {
      dirs.push(join(process.env.APPDATA, APP_ID));
    }
    if (process.env.LOCALAPPDATA) {
      dirs.push(join(process.env.LOCALAPPDATA, APP_ID));
    }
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
  if (process.platform !== "win32") {
    return null;
  }
  const result = spawnSync(
    "pwsh",
    [
      "-NoProfile",
      "-Command",
      "Get-ItemProperty -Path 'HKLM:\\SOFTWARE\\WOW6432Node\\Microsoft\\EdgeUpdate\\Clients\\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}' -Name pv -ErrorAction SilentlyContinue | Select-Object -ExpandProperty pv",
    ],
    { encoding: "utf8", windowsHide: true },
  );
  if (result.status !== 0) {
    return null;
  }
  const trimmed = result.stdout.trim();
  return trimmed.length > 0 ? trimmed : null;
}

function sleep(ms) {
  return new Promise((resolvePromise) => setTimeout(resolvePromise, ms));
}

async function waitForDriver(url, timeoutMs = 15000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      const response = await fetch(`${url}/status`);
      if (response.ok) {
        return;
      }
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
    if (existsSync(filePath)) {
      return;
    }
    await sleep(150);
  }
  throw new Error(`Expected app database at ${filePath} was not created within ${timeoutMs} ms`);
}

async function stopProcessTree(child) {
  if (!child || child.exitCode !== null || child.pid === undefined) {
    return;
  }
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
    if (!el) {
      return null;
    }
    const style = window.getComputedStyle(el);
    return {
      tag: el.tagName.toLowerCase(),
      id: el.id || null,
      role: el.getAttribute("role") || null,
      ariaLabel: el.getAttribute("aria-label") || null,
      ariaChecked: el.getAttribute("aria-checked") || null,
      text: (el.textContent ?? "").trim().slice(0, 60),
      inNav: el.closest("nav[aria-label='Primary']") !== null,
      inMain: el.closest("#main-content") !== null,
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
  if (!info.matchesFocusVisible) {
    throw new Error(`${name} did not match :focus-visible (${JSON.stringify(info)})`);
  }
  if (info.outlineStyle === "none" || info.outlineWidth !== "2px" || info.outlineOffset !== "2px") {
    throw new Error(`${name} focus ring mismatch: ${JSON.stringify(info)}`);
  }
}

async function recordStop(browser, keyboard, name) {
  const info = await readFocus(browser);
  keyboard.stops.push({ name, ...info });
  assertFocusRing(name, info);
  return info;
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
        await browser.execute(() =>
          [...document.querySelectorAll("header .status-chip")].some(
            (el) => (el.textContent ?? "").trim().includes("Saved"),
          ),
        ),
      { timeout: 10000, timeoutMsg: "Settings did not show Saved status in header after keyboard change" },
    );
  } catch (error) {
    const state = await browser.execute(() => ({
      chips: [...document.querySelectorAll("header .status-chip")].map((el) => (el.textContent ?? "").trim()),
      alert: document.querySelector(".error-banner[role='alert']")?.textContent ?? null,
      active: {
        text: (document.activeElement?.textContent ?? "").trim(),
        role: document.activeElement?.getAttribute("role"),
        checked: document.activeElement?.getAttribute("aria-checked"),
        id: document.activeElement?.id,
      },
      formats: [...document.querySelectorAll("#setting-output-format button")].map((el) => ({
        text: (el.textContent ?? "").trim(),
        checked: el.getAttribute("aria-checked"),
      })),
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
      focusedText: (active?.textContent ?? "").trim(),
      focusedInGroup: active?.closest(`#${id}`) !== null,
      selectedText: (checked?.textContent ?? "").trim(),
    };
  }, groupId);
}

async function runKeyboardOnlyJourney(browser, measurements) {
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

  // 2. Walk backward through the sidebar to Restore, then visit all four destinations by keyboard.
  for (const expected of ["Settings", "History", "Queue", "Restore"]) {
    await pressShiftTab(browser);
    const stop = await recordStop(browser, keyboard, `nav-${expected.toLowerCase()}`);
    if (!stop.inNav || stop.text !== expected) {
      throw new Error(`Expected sidebar ${expected}, got ${JSON.stringify(stop)}`);
    }
  }
  await pressKey(browser, "Enter");
  await sleep(120);
  const restoreActive = await recordStop(browser, keyboard, "activate-restore");
  const restoreHeading = await browser.$("h1").getText();
  if (restoreActive.text !== "Restore" || restoreHeading !== "Restore") {
    throw new Error(`Enter on Restore did not keep the Restore screen: ${JSON.stringify(restoreActive)}`);
  }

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

  // 3. Each Settings control with real keys.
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
  await browser.keys(["x"]);
  await sleep(100);
  const folderDraft = await browser.$("#setting-output-folder").getValue();
  if (folderDraft !== `${folderBefore}x`) {
    throw new Error(`Typing x did not edit folder input: ${folderDraft}`);
  }
  keyboard.stops.push({ name: "settings-folder-draft", value: folderDraft });

  await pressKey(browser, "Tab");
  const saveStop = await recordStop(browser, keyboard, "settings-save-folder");
  if (saveStop.text !== "Save folder") {
    throw new Error(`Expected Save folder button, got ${JSON.stringify(saveStop)}`);
  }
  const saveDisabled = await browser.execute(
    () =>
      [...document.querySelectorAll("button")]
        .find((el) => (el.textContent ?? "").trim() === "Save folder")
        ?.disabled ?? null,
  );
  if (saveDisabled !== false) {
    throw new Error(`Save folder should be enabled after typing, got disabled=${saveDisabled}`);
  }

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

  await pressKey(browser, "Tab");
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
  if (!formatState.focusedInGroup || formatState.selectedText !== "WAV") {
    throw new Error(`ArrowRight did not select WAV: ${JSON.stringify(formatState)}`);
  }
  await pressKey(browser, "ArrowLeft");
  await waitForSaved(browser);
  formatState = await readSegmentedSelection(browser, "setting-output-format");
  keyboard.stops.push({ name: "settings-format-left", ...formatState });
  if (!formatState.focusedInGroup || formatState.selectedText !== "FLAC") {
    throw new Error(`ArrowLeft did not restore FLAC: ${JSON.stringify(formatState)}`);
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
  let restoreChecked = await browser.$("#setting-restore-default").isSelected();
  keyboard.stops.push({ name: "settings-restore-space-off", checked: restoreChecked });
  if (restoreChecked) {
    throw new Error("Space did not turn Restore by default off");
  }
  await pressKey(browser, "Space");
  await waitForSaved(browser);
  restoreChecked = await browser.$("#setting-restore-default").isSelected();
  keyboard.stops.push({ name: "settings-restore-space-on", checked: restoreChecked });
  if (!restoreChecked) {
    throw new Error("Space did not turn Restore by default back on");
  }

  await pressKey(browser, "Tab");
  const deviceStop = await recordStop(browser, keyboard, "settings-device");
  if (deviceStop.role !== "radio") {
    throw new Error(`Expected device radio, got ${JSON.stringify(deviceStop)}`);
  }
  let deviceState = await readSegmentedSelection(browser, "setting-device");
  if (!deviceState.focusedInGroup || deviceState.selectedText !== "Auto") {
    throw new Error(`Unexpected initial device state: ${JSON.stringify(deviceState)}`);
  }
  await pressKey(browser, "ArrowRight");
  await waitForSaved(browser);
  deviceState = await readSegmentedSelection(browser, "setting-device");
  keyboard.stops.push({ name: "settings-device-right", ...deviceState });
  if (!deviceState.focusedInGroup || deviceState.selectedText !== "CPU") {
    throw new Error(`ArrowRight did not select CPU: ${JSON.stringify(deviceState)}`);
  }
  await pressKey(browser, "ArrowLeft");
  await waitForSaved(browser);
  deviceState = await readSegmentedSelection(browser, "setting-device");
  keyboard.stops.push({ name: "settings-device-left", ...deviceState });
  if (!deviceState.focusedInGroup || deviceState.selectedText !== "Auto") {
    throw new Error(`ArrowLeft did not restore Auto: ${JSON.stringify(deviceState)}`);
  }

  await pressKey(browser, "Tab");
  let nextStop = await readFocus(browser);
  if (nextStop?.text === "Details") {
    const detailsStop = await recordStop(browser, keyboard, "settings-model-details");
    if (detailsStop.tag !== "button") {
      throw new Error(`Expected Details button, got ${JSON.stringify(detailsStop)}`);
    }
    await pressKey(browser, "Enter");
    const detailsOpen = await browser.execute(() => ({
      expanded: document.querySelector("button.disclosure-inline-btn")?.getAttribute("aria-expanded") ?? null,
      detailsShown: document.getElementById("model-details") !== null,
    }));
    keyboard.stops.push({ name: "settings-model-details-open", ...detailsOpen });
    if (detailsOpen.expanded !== "true" || !detailsOpen.detailsShown) {
      throw new Error(`Enter did not open model details: ${JSON.stringify(detailsOpen)}`);
    }
    await pressKey(browser, "Enter");
    const detailsClosed = await browser.execute(() => ({
      expanded: document.querySelector("button.disclosure-inline-btn")?.getAttribute("aria-expanded") ?? null,
      detailsShown: document.getElementById("model-details") !== null,
    }));
    keyboard.stops.push({ name: "settings-model-details-close", ...detailsClosed });
    if (detailsClosed.expanded !== "false" || detailsClosed.detailsShown) {
      throw new Error(`Enter did not close model details: ${JSON.stringify(detailsClosed)}`);
    }
    await pressKey(browser, "Tab");
  }
  const volumeStop = await recordStop(browser, keyboard, "settings-volume-switch");
  if (volumeStop.role !== "switch") {
    throw new Error(`Expected volume switch, got ${JSON.stringify(volumeStop)}`);
  }
  await pressKey(browser, "Space");
  await waitForSaved(browser);
  let volumeChecked = await browser.$("#setting-volume-matching").isSelected();
  keyboard.stops.push({ name: "settings-volume-space-off", checked: volumeChecked });
  if (volumeChecked) {
    throw new Error("Space did not turn Equal loudness off");
  }
  await pressKey(browser, "Space");
  await waitForSaved(browser);
  volumeChecked = await browser.$("#setting-volume-matching").isSelected();
  keyboard.stops.push({ name: "settings-volume-space-on", checked: volumeChecked });
  if (!volumeChecked) {
    throw new Error("Space did not turn Equal loudness back on");
  }

  // 4. Leave no trap: Tab must exit the Settings controls.
  let escaped = null;
  for (let i = 1; i <= 8; i++) {
    await pressKey(browser, "Tab");
    const info = await readFocus(browser);
    if (!info || !info.inMain) {
      escaped = { tabs: i, stop: info };
      break;
    }
  }
  keyboard.trap = escaped;
  if (!escaped) {
    throw new Error("Keyboard focus stayed trapped inside Settings controls after 8 Tab presses");
  }

  const finalState = await browser.execute(() => {
    const checkedText = (id) =>
      document
        .querySelector(`#${id} button[role='radio'][aria-checked='true']`)
        ?.textContent?.trim() ?? null;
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

async function runContrastProbe(browser, measurements) {
  await browser.setWindowSize(1100, 720);
  await sleep(150);
  await (await navButton(browser, "Restore")).click();
  await sleep(150);
  await browser.execute(() => {
    const probe = document.createElement("p");
    probe.id = "a11y-contrast-probe";
    probe.textContent = "Contrast probe";
    probe.style.color = "rgb(30, 30, 30)";
    probe.style.backgroundColor = "rgb(0, 0, 0)";
    probe.style.fontSize = "16px";
    probe.style.lineHeight = "24px";
    probe.style.padding = "8px";
    const host = document.querySelector(".work-area") ?? document.querySelector("#main-content");
    host?.prepend(probe);
  });

  let caught = null;
  try {
    await scanPageAxe(browser, "contrast probe");
  } catch (error) {
    caught = error;
  } finally {
    await browser.execute(() => {
      document.getElementById("a11y-contrast-probe")?.remove();
    });
  }

  if (!caught || !/color-contrast/.test(String(caught.message))) {
    const debug = await browser.execute(() => ({
      probe: document.getElementById("a11y-contrast-probe")?.outerHTML ?? null,
      violations: window.__melomaeAxeResults?.violations?.map((v) => ({
        id: v.id,
        impact: v.impact,
        nodes: v.nodes?.length ?? 0,
      })),
      incomplete: window.__melomaeAxeResults?.incomplete?.map((v) => ({
        id: v.id,
        impact: v.impact,
        nodes: v.nodes?.length ?? 0,
      })),
      incompleteDetails: window.__melomaeAxeResults?.incomplete?.flatMap((v) =>
        (v.nodes ?? []).map((node) => ({
          target: node.target,
          html: node.html,
          failureSummary: node.failureSummary,
        })),
      ),
      passes: (window.__melomaeAxeResults?.passes ?? []).map((v) => v.id).filter((id) => id === "color-contrast"),
    }));
    throw new Error(
      `Contrast probe did not fail the E2E scan with color-contrast: ${
        caught ? caught.message : "scan passed"
      } debug=${JSON.stringify(debug)}`,
    );
  }
  measurements.a11y.contrastProbe = {
    rule: "color-contrast",
    failedAsExpected: true,
    message: String(caught.message).slice(0, 400),
  };
}

async function recordScan(browser, measurements, label) {
  const summary = await scanPageAxe(browser, label);
  measurements.a11y.scans.push(summary);
  return summary;
}

async function runAccessibilityScans(browser, themeLabel, measurements) {
  for (const size of SIZES) {
    await browser.setWindowSize(size.width, size.height);
    await sleep(200);
    for (const route of ROUTES) {
      await (await navButton(browser, route)).click();
      await sleep(150);
      await recordScan(browser, measurements, `${themeLabel} ${route} ${size.name}`);
    }
  }

  for (const size of [SIZES[0], SIZES[2]]) {
    await browser.setWindowSize(size.width, size.height);
    await sleep(200);
    await (await navButton(browser, "Settings")).click();
    await sleep(150);
    const trigger = await browser.$("button[aria-label='Help: Default output folder']");
    await trigger.scrollIntoView();
    await sleep(100);
    await trigger.click();
    await sleep(150);
    const tooltip = await readTooltip(
      browser,
      "tip-output-folder",
      "button[aria-label='Help: Default output folder']",
    );
    if (tooltip.hidden !== false) {
      throw new Error(`Tooltip did not open for scan (${themeLabel} ${size.name}): ${JSON.stringify(tooltip)}`);
    }
    await recordScan(browser, measurements, `${themeLabel} Settings tooltip ${size.name}`);
    await pressKey(browser, "Escape");
    await sleep(100);
    const closed = await readTooltip(
      browser,
      "tip-output-folder",
      "button[aria-label='Help: Default output folder']",
    );
    if (closed.hidden !== true) {
      throw new Error(`Escape did not close tooltip after scan (${themeLabel} ${size.name})`);
    }
  }

  await browser.setWindowSize(1100, 720);
  await sleep(150);
  await (await navButton(browser, "Settings")).click();
  await sleep(150);
  const missingFolder =
    process.platform === "win32"
      ? "Z:\\melomae-missing-e2e-folder"
      : "/melomae-missing-e2e-folder";
  const input = await browser.$("#setting-output-folder");
  await input.setValue(missingFolder);
  const saveButton = await browser.$("//button[normalize-space(.)='Save folder']");
  await saveButton.click();
  await browser.waitUntil(
    async () => (await browser.$$(".error-banner[role='alert']")).length > 0,
    { timeout: 10000, timeoutMsg: `Settings save error did not appear (${themeLabel})` },
  );
  await sleep(100);
  await recordScan(browser, measurements, `${themeLabel} Settings error 1100x720`);

  // Leave the error state by unmounting the Settings screen, without touching stored settings.
  await (await navButton(browser, "Restore")).click();
  await sleep(150);
}

async function enableDarkTheme(browser) {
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
            features: [{ name: "prefers-color-scheme", value: "dark" }],
          },
        }),
      },
    );
    const bodyText = await response.text();
    await sleep(250);
    const prefersDark = await browser.execute(() =>
      window.matchMedia("(prefers-color-scheme: dark)").matches,
    );
    attempts.push({ endpoint, status: response.status, body: bodyText.slice(0, 200), prefersDark });
    if (prefersDark) {
      return attempts;
    }
  }
  throw new Error(`Could not enable prefers-color-scheme: dark via CDP: ${JSON.stringify(attempts)}`);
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
    appBinary: APP_BINARY,
    e2eDataDir: E2E_DATA_DIR,
    platform: process.platform,
    a11y: {
      scans: [],
      contrastProbe: null,
      keyboard: null,
    },
    darkThemeProbe: null,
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
    await browser.waitUntil(
      async () => (await browser.$$("nav[aria-label='Primary'] button")).length === 4,
      { timeout: 15000, timeoutMsg: "Primary nav did not render four destinations" },
    );

    await browser.setWindowSize(1100, 720);
    await sleep(150);

    await runContrastProbe(browser, measurements);
    await runAccessibilityScans(browser, "light", measurements);

    measurements.darkThemeProbe = await enableDarkTheme(browser);
    await runAccessibilityScans(browser, "dark", measurements);
    writeFileSync(REPORT_FILE, `${JSON.stringify(measurements, null, 2)}\n`, "utf8");

    await runKeyboardOnlyJourney(browser, measurements);
    writeFileSync(REPORT_FILE, `${JSON.stringify(measurements, null, 2)}\n`, "utf8");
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
    `Accessibility E2E passed: ${measurements.a11y.scans.length} scans, contrast probe failed as expected, keyboard journey reached ${measurements.a11y.keyboard.stops.length} stops. Measurements written to ${REPORT_FILE}`,
  );
}

run().catch((error) => {
  console.error(error);
  process.exit(1);
});
