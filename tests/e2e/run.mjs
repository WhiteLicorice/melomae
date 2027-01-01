import { spawn, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, readdirSync, rmSync, statSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { remote } from "webdriverio";

import {
  assertContrastSample,
  assertE2eBinary,
  assertFocusOrder,
  assertWebView2MatchesDriver,
} from "./preflight.mjs";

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
const EDGE_DRIVER_VERSION =
  process.env.E2E_EDGE_DRIVER_VERSION ?? PINNED_EDGE_DRIVER_VERSION;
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
    ? join(repoRoot, ".cache", "msedgedriver", EDGE_DRIVER_VERSION, "msedgedriver.exe")
    : "WebKitWebDriver");

const E2E_DATA_DIR = join(dirname(APP_BINARY), "e2e-data");
const SHOT_DIR = process.env.E2E_SHOT_DIR
  ? resolve(process.env.E2E_SHOT_DIR)
  : join(repoRoot, "test-results", "e2e");
const REPORT_FILE = join(SHOT_DIR, "e2e-measurements.json");

const ROUTES = ["Restore", "Queue", "History", "Settings"];
const IS_WINDOWS = process.platform === "win32";
// 800x600 at 200% OS/browser zoom gives an effective CSS viewport of 400x300.
// On Linux, WebKitGTK enforces the 800x600 minimum window from tauri.conf.json
// (tao sets GTK MIN_SIZE geometry hints), so setWindowSize(400, 300) stays
// 800x600: innerWidth 800, devicePixelRatio 1, (max-width: 639px) false and
// the rail stays a column (run 53209231275). On Linux this size checks the
// minimum-window layout; the 400x300 narrow layout check runs on Windows.
const SIZES = [
  { name: "1100x720", width: 1100, height: 720, expectNavDir: "column" },
  { name: "800x600", width: 800, height: 600, expectNavDir: "column" },
  {
    name: "800x600-200pct",
    width: 400,
    height: 300,
    expectNavDir: IS_WINDOWS ? "row" : "column",
  },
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

function diffMaps(before, after) {
  const changes = [];
  for (const [k, v] of after) {
    if (!before.has(k)) {
      changes.push(`added ${k}`);
    } else if (before.get(k) !== v) {
      changes.push(`changed ${k}`);
    }
  }
  for (const k of before.keys()) {
    if (!after.has(k)) {
      changes.push(`removed ${k}`);
    }
  }
  return changes;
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
    try {
      process.kill(-child.pid, "SIGTERM");
    } catch {
      try {
        child.kill("SIGTERM");
      } catch {
        // Process already exited.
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
        // Process already exited.
      }
    }
  }
}

function parseRgb(value) {
  const match = /rgba?\((\d+),\s*(\d+),\s*(\d+)/.exec(value ?? "");
  if (!match) {
    return null;
  }
  return [Number(match[1]), Number(match[2]), Number(match[3])];
}

function luminance([r, g, b]) {
  const chan = (v) => {
    const s = v / 255;
    return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  };
  return 0.2126 * chan(r) + 0.7152 * chan(g) + 0.0722 * chan(b);
}

function contrastRatio(fg, bg) {
  const a = luminance(fg);
  const b = luminance(bg);
  const [hi, lo] = a > b ? [a, b] : [b, a];
  return (hi + 0.05) / (lo + 0.05);
}

async function navButton(browser, label) {
  return browser.$(`//nav[@aria-label='Primary']//button[normalize-space(.)='${label}']`);
}

/** Read WM_GETMINMAXINFO (0x0024) from the running app HWND with zero OS input. */
function readMinTrackSizeWindows(binaryPath) {
  if (process.platform !== "win32") {
    return null;
  }
  const script = `
$target = '${binaryPath.replace(/'/g, "''")}'
$proc = Get-Process -Name melomae -ErrorAction SilentlyContinue |
  Where-Object { $_.Path -eq $target -and $_.MainWindowHandle -ne 0 } |
  Select-Object -First 1
if (-not $proc) { Write-Output '{"error":"no_hwnd"}'; exit 0 }
Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class WinMinMax {
  [StructLayout(LayoutKind.Sequential)]
  public struct POINT { public int X; public int Y; }
  [StructLayout(LayoutKind.Sequential)]
  public struct MINMAXINFO {
    public POINT ptReserved;
    public POINT ptMaxSize;
    public POINT ptMaxPosition;
    public POINT ptMinTrackSize;
    public POINT ptMaxTrackSize;
  }
  [StructLayout(LayoutKind.Sequential)]
  public struct RECT { public int Left; public int Top; public int Right; public int Bottom; }
  [DllImport("user32.dll")] public static extern IntPtr SendMessage(IntPtr hWnd, uint Msg, IntPtr wParam, ref MINMAXINFO lParam);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT rect);
  [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr hWnd, out RECT rect);
  [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr hWnd);
}
"@
$mmi = New-Object WinMinMax+MINMAXINFO
[void][WinMinMax]::SendMessage($proc.MainWindowHandle, 0x0024, [IntPtr]::Zero, [ref]$mmi)
$wr = New-Object WinMinMax+RECT
$cr = New-Object WinMinMax+RECT
[void][WinMinMax]::GetWindowRect($proc.MainWindowHandle, [ref]$wr)
[void][WinMinMax]::GetClientRect($proc.MainWindowHandle, [ref]$cr)
$dpi = [WinMinMax]::GetDpiForWindow($proc.MainWindowHandle)
$frameW = ($wr.Right - $wr.Left) - ($cr.Right - $cr.Left)
$frameH = ($wr.Bottom - $wr.Top) - ($cr.Bottom - $cr.Top)
@{
  dpi = $dpi
  scale = [math]::Round($dpi / 96.0, 2)
  minTrackWidth = $mmi.ptMinTrackSize.X
  minTrackHeight = $mmi.ptMinTrackSize.Y
  frameWidth = $frameW
  frameHeight = $frameH
  minClientWidth = $mmi.ptMinTrackSize.X - $frameW
  minClientHeight = $mmi.ptMinTrackSize.Y - $frameH
} | ConvertTo-Json -Compress
`;
  const result = spawnSync("pwsh", ["-NoProfile", "-Command", script], {
    encoding: "utf8",
    windowsHide: true,
  });
  if (result.status !== 0) {
    return { error: result.stderr.trim() || `exit ${result.status}` };
  }
  try {
    return JSON.parse(result.stdout.trim());
  } catch {
    return { error: result.stdout.trim() };
  }
}

async function readFocusRing(browser) {
  return browser.execute(() => {
    const el = document.activeElement;
    if (!el) return null;
    const style = window.getComputedStyle(el);
    return {
      tag: el.tagName.toLowerCase(),
      id: el.id || null,
      text: (el.getAttribute("aria-label") || el.textContent || "").trim().slice(0, 40),
      outlineStyle: style.outlineStyle,
      outlineWidth: style.outlineWidth,
      outlineColor: style.outlineColor,
      outlineOffset: style.outlineOffset,
      matchesFocusVisible: el.matches(":focus-visible"),
    };
  });
}

async function readFocusRingSettled(browser) {
  const deadline = Date.now() + 2000;
  let info = await readFocusRing(browser);
  while (
    !(
      info &&
      info.matchesFocusVisible &&
      info.outlineStyle !== "none" &&
      info.outlineWidth === "2px" &&
      info.outlineOffset === "2px"
    ) &&
    Date.now() < deadline
  ) {
    await sleep(100);
    const next = await readFocusRing(browser);
    if (!next) break;
    info = next;
  }
  return info;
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

async function measureFocusRings(browser, suffix, measurements) {
  await browser.refresh();
  await browser.waitUntil(
    async () => (await browser.$$("nav[aria-label='Primary'] button")).length === 4,
    { timeout: 15000 },
  );
  await browser.setWindowSize(1100, 720);
  await sleep(150);
  if (suffix === "dark") {
    const stillDark = await browser.execute(
      () => window.matchMedia("(prefers-color-scheme: dark)").matches,
    );
    if (!stillDark) {
      throw new Error("Dark theme emulation was lost after browser.refresh()");
    }
  }
  if (
    !(await tabUntil(
      browser,
      () =>
        document.activeElement?.tagName === "BUTTON" &&
        document.activeElement.closest("nav[aria-label='Primary']") !== null,
    ))
  ) {
    throw new Error(`Could not reach sidebar button with Tab (${suffix})`);
  }
  const keyPrefix = suffix === "light" ? "" : `${suffix}_`;
  const fileSuffix = suffix === "light" ? "" : `-${suffix}`;
  measurements.focusStyles[`${keyPrefix}sidebar`] = await readFocusRingSettled(browser);
  assertFocusRing(`${suffix} sidebar`, measurements.focusStyles[`${keyPrefix}sidebar`]);
  await browser.saveScreenshot(join(SHOT_DIR, `focus-sidebar${fileSuffix}.png`));

  await (await navButton(browser, "Settings")).click();
  await sleep(150);
  if ((await browser.$$("#setting-output-folder")).length > 0) {
    if (
      !(await tabUntil(browser, () => document.activeElement?.id === "setting-output-folder"))
    ) {
      throw new Error(`Could not reach output folder input with Tab (${suffix})`);
    }
    measurements.focusStyles[`${keyPrefix}input`] = await readFocusRingSettled(browser);
    assertFocusRing(`${suffix} input`, measurements.focusStyles[`${keyPrefix}input`]);
    await browser.saveScreenshot(join(SHOT_DIR, `focus-input${fileSuffix}.png`));

    // Type a draft so the secondary Save folder button becomes enabled, verify its focus ring, then restore via Escape.
    const folderInput = await browser.$("#setting-output-folder");
    const originalFolder = await folderInput.getValue();
    await folderInput.setValue(`${originalFolder}x`);
    if (
      !(await tabUntil(
        browser,
        () =>
          document.activeElement?.tagName === "BUTTON" &&
          document.activeElement.classList.contains("btn"),
      ))
    ) {
      throw new Error(`Could not reach Settings Save folder button with Tab (${suffix})`);
    }
    measurements.focusStyles[`${keyPrefix}button`] = await readFocusRingSettled(browser);
    assertFocusRing(`${suffix} button`, measurements.focusStyles[`${keyPrefix}button`]);
    await browser.saveScreenshot(join(SHOT_DIR, `focus-button${fileSuffix}.png`));

    // Restore original draft with Escape on the folder input.
    await folderInput.click();
    await browser.keys(["Escape"]);
    await sleep(60);

    if (
      !(await tabUntil(
        browser,
        () =>
          document.activeElement?.getAttribute("role") === "radio" &&
          document.activeElement.closest("#setting-output-format") !== null,
      ))
    ) {
      throw new Error(`Could not reach Settings segmented control with Tab (${suffix})`);
    }
    measurements.focusStyles[`${keyPrefix}segmented`] = await readFocusRingSettled(browser);
    assertFocusRing(`${suffix} segmented`, measurements.focusStyles[`${keyPrefix}segmented`]);
    await browser.saveScreenshot(join(SHOT_DIR, `focus-segmented${fileSuffix}.png`));

    if (
      !(await tabUntil(
        browser,
        () => document.activeElement?.getAttribute("role") === "switch",
      ))
    ) {
      throw new Error(`Could not reach Settings switch with Tab (${suffix})`);
    }
    measurements.focusStyles[`${keyPrefix}switch`] = await readFocusRingSettled(browser);
    assertFocusRing(`${suffix} switch`, measurements.focusStyles[`${keyPrefix}switch`]);
    await browser.saveScreenshot(join(SHOT_DIR, `focus-switch${fileSuffix}.png`));
  }
}

async function measureSettingsHitAreas(browser, measurements) {
  await browser.setWindowSize(1100, 720);
  await sleep(150);
  await (await navButton(browser, "Settings")).click();
  await sleep(150);
  const result = await browser.execute(() => {
    const rows = [...document.querySelectorAll(".setting-row")];
    const items = [];
    const overlaps = [];
    const hitRect = (el) => {
      const target =
        el.id === "setting-output-folder" && el.closest(".setting-input-wrap")
          ? el.closest(".setting-input-wrap")
          : el;
      const r = target.getBoundingClientRect();
      let top = r.top;
      let bottom = r.bottom;
      let left = r.left;
      let right = r.right;
      if (
        el.classList.contains("btn") ||
        el.classList.contains("segmented-option") ||
        el.classList.contains("disclosure-inline-btn")
      ) {
        top -= 6;
        bottom += 6;
      } else if (el.classList.contains("switch-input")) {
        top -= 12;
        bottom += 12;
        left -= 2;
        right += 2;
      } else if (el.classList.contains("help-tip-trigger")) {
        top -= 12;
        bottom += 12;
        left -= 12;
        right += 12;
      }
      return {
        label:
          el.getAttribute("aria-label") ||
          el.id ||
          (el.textContent ?? "").trim().slice(0, 30),
        top: Number(top.toFixed(1)),
        bottom: Number(bottom.toFixed(1)),
        left: Number(left.toFixed(1)),
        right: Number(right.toFixed(1)),
        height: Number((bottom - top).toFixed(1)),
        width: Number((right - left).toFixed(1)),
        drawnHeight: Number(el.getBoundingClientRect().height.toFixed(1)),
      };
    };
    const intersects = (a, b) =>
      a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top;

    for (const row of rows) {
      const controls = [...row.querySelectorAll("button, input, select")].map(hitRect);
      items.push(...controls);
      for (let i = 0; i < controls.length; i++) {
        for (let j = i + 1; j < controls.length; j++) {
          if (intersects(controls[i], controls[j])) {
            overlaps.push([controls[i], controls[j]]);
          }
        }
      }
    }
    const undersized = items.filter((c) => c.height < 43.5);
    const boxControls = items.filter((c) =>
      ["setting-output-folder", "Save folder", "FLAC", "MP3", "Ogg", "Opus", "WAV", "Auto", "CPU", "GPU"].includes(
        c.label,
      ),
    );
    const boxHeights = [...new Set(boxControls.map((c) => c.drawnHeight))];
    return { count: items.length, undersized, overlaps, boxHeights, items };
  });
  measurements.hitAreaCheck = result;
  if (result.undersized.length > 0) {
    throw new Error(`Controls below 44 px hit height: ${JSON.stringify(result.undersized)}`);
  }
  if (result.overlaps.length > 0) {
    throw new Error(`Overlapping hit areas in Settings: ${JSON.stringify(result.overlaps)}`);
  }
  if (result.boxHeights.length > 1) {
    throw new Error(`Mismatched visible box heights in Settings: ${JSON.stringify(result.boxHeights)}`);
  }
}

async function captureTooltip(
  browser,
  width,
  height,
  fileName,
  measurements,
  triggerSelector = "button[aria-label='Help: Default output folder']",
  popupId = "tip-output-folder",
) {
  await browser.setWindowSize(width, height);
  await sleep(150);
  await (await navButton(browser, "Settings")).click();
  await sleep(150);
  const trigger = await browser.$(triggerSelector);
  await trigger.scrollIntoView();
  await sleep(100);
  await trigger.click();
  await sleep(150);
  const bounds = await browser.execute((id) => {
    const popup = document.getElementById(id);
    if (!popup || popup.hidden) {
      return null;
    }
    const r = popup.getBoundingClientRect();
    return {
      left: Number(r.left.toFixed(1)),
      top: Number(r.top.toFixed(1)),
      right: Number(r.right.toFixed(1)),
      bottom: Number(r.bottom.toFixed(1)),
      innerWidth: window.innerWidth,
      innerHeight: window.innerHeight,
    };
  }, popupId);
  if (
    !bounds ||
    bounds.left < 8 ||
    bounds.top < 8 ||
    bounds.right > bounds.innerWidth - 8 ||
    bounds.bottom > bounds.innerHeight - 8
  ) {
    throw new Error(`Tooltip clipped or closed in ${fileName}: ${JSON.stringify(bounds)}`);
  }
  const file = join(SHOT_DIR, fileName);
  await browser.saveScreenshot(file);
  measurements.tooltips = measurements.tooltips ?? [];
  measurements.tooltips.push({ file, popupId, bounds });
  await browser.keys(["Escape"]);
  await sleep(100);
}

async function captureSuite(browser, themeLabel, measurements) {
  for (const size of SIZES) {
    await browser.setWindowSize(size.width, size.height);
    await sleep(200);

    for (const route of ROUTES) {
      await (await navButton(browser, route)).click();
      await sleep(150);
      const windowSize = await browser.getWindowSize();
      const layout = await browser.execute(() => {
        const textLeft = (el) => {
          if (!el) return null;
          const walker = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
          const node = walker.nextNode();
          if (!node) return null;
          const range = document.createRange();
          range.selectNodeContents(node);
          return Number(range.getBoundingClientRect().left.toFixed(2));
        };
        const main = document.querySelector("#main-content");
        return {
          innerWidth: window.innerWidth,
          innerHeight: window.innerHeight,
          devicePixelRatio: window.devicePixelRatio,
          outerWidth: window.outerWidth,
          outerHeight: window.outerHeight,
          narrowMedia: window.matchMedia("(max-width: 639px)").matches,
          midMedia: window.matchMedia("(min-width: 640px) and (max-width: 960px)").matches,
          scrollWidth: document.documentElement.scrollWidth,
          clientWidth: document.documentElement.clientWidth,
          documentScrollHeight: document.documentElement.scrollHeight,
          documentClientHeight: document.documentElement.clientHeight,
          mainScrollHeight: main ? main.scrollHeight : null,
          mainClientHeight: main ? main.clientHeight : null,
          hasVerticalScroll: main ? main.scrollHeight > main.clientHeight : false,
          navDirection: window.getComputedStyle(document.querySelector(".rail-list")).flexDirection,
          brandLeft: (() => {
            const icon = document.querySelector(".rail-brand .rail-icon-link");
            if (!icon) return null;
            return Number(icon.getBoundingClientRect().left.toFixed(2));
          })(),
          headingLeft: textLeft(document.querySelector("h1")),
        };
      });
      measurements.layoutChecks.push({
        theme: themeLabel,
        route,
        size: size.name,
        windowSize,
        layout,
      });
      const viewport = {
        innerWidth: layout.innerWidth,
        innerHeight: layout.innerHeight,
        devicePixelRatio: layout.devicePixelRatio,
        outerWidth: layout.outerWidth,
        outerHeight: layout.outerHeight,
        narrowMedia: layout.narrowMedia,
        midMedia: layout.midMedia,
        windowSize,
      };
      if (
        !IS_WINDOWS &&
        size.name === "800x600-200pct" &&
        (layout.innerWidth < 800 || layout.innerHeight < 600 || layout.narrowMedia)
      ) {
        throw new Error(
          `WebKitGTK did not keep the 800x600 minimum window on ${route}: viewport=${JSON.stringify(viewport)}`,
        );
      }
      if (layout.scrollWidth > layout.clientWidth) {
        throw new Error(
          `Horizontal overflow on ${route} (${themeLabel} ${size.name}): ${layout.scrollWidth} > ${layout.clientWidth} viewport=${JSON.stringify(viewport)}`,
        );
      }
      if (layout.documentScrollHeight > layout.documentClientHeight) {
        throw new Error(
          `Document scrolls on ${route} (${themeLabel} ${size.name}): scrollHeight=${layout.documentScrollHeight} > clientHeight=${layout.documentClientHeight} viewport=${JSON.stringify(viewport)}`,
        );
      }
      if (route === "Settings" && size.name === "1100x720" && layout.hasVerticalScroll) {
        throw new Error(
          `Settings scrolled at 1100x720 (${themeLabel}): scrollHeight=${layout.mainScrollHeight} > clientHeight=${layout.mainClientHeight} viewport=${JSON.stringify(viewport)}`,
        );
      }
      if (layout.navDirection !== size.expectNavDir) {
        throw new Error(
          `Unexpected nav direction on ${route} (${themeLabel} ${size.name}): expected ${size.expectNavDir}, got ${layout.navDirection} viewport=${JSON.stringify(viewport)}`,
        );
      }
      if (
        size.expectNavDir === "row" &&
        (layout.brandLeft === null ||
          layout.headingLeft === null ||
          Math.abs(layout.brandLeft - layout.headingLeft) > 0.5)
      ) {
        throw new Error(
          `Narrow brand/title misaligned on ${route} (${themeLabel} ${size.name}): brand=${layout.brandLeft}, title=${layout.headingLeft} viewport=${JSON.stringify(viewport)}`,
        );
      }
      const suffix = themeLabel === "light" ? size.name : `${themeLabel}-${size.name}`;
      const file = join(SHOT_DIR, `${route.toLowerCase()}-${suffix}.png`);
      await browser.saveScreenshot(file);
      measurements.screenshots.push({ theme: themeLabel, route, size: size.name, file, layout });
    }
  }
}

async function readContrastSample(browser) {
  const sample = await browser.execute(() => {
    const body = window.getComputedStyle(document.body);
    const rail = document.querySelector(".app-rail");
    const active = document.querySelector(".rail-item-active");
    return {
      prefersDark: window.matchMedia("(prefers-color-scheme: dark)").matches,
      bodyFg: body.color,
      bodyBg: body.backgroundColor,
      railBg: rail ? window.getComputedStyle(rail).backgroundColor : null,
      activeFg: active ? window.getComputedStyle(active).color : null,
    };
  });
  const fgRgb = parseRgb(sample.bodyFg);
  const bgRgb = parseRgb(sample.bodyBg);
  const activeRgb = parseRgb(sample.activeFg);
  const railRgb = parseRgb(sample.railBg);
  return {
    ...sample,
    bodyRatio: fgRgb && bgRgb ? Number(contrastRatio(fgRgb, bgRgb).toFixed(2)) : null,
    activeRatio: activeRgb && bgRgb ? Number(contrastRatio(activeRgb, bgRgb).toFixed(2)) : null,
    railBodyRatio: fgRgb && railRgb ? Number(contrastRatio(fgRgb, railRgb).toFixed(2)) : null,
  };
}

async function readThemeState(browser) {
  return browser.execute(() => {
    const body = window.getComputedStyle(document.body);
    const html = window.getComputedStyle(document.documentElement);
    return {
      prefersDark: window.matchMedia("(prefers-color-scheme: dark)").matches,
      bodyBg: body.backgroundColor,
      htmlBg: html.backgroundColor,
    };
  });
}

function assertThemeState(label, state, { prefersDark, background }) {
  if (state.prefersDark !== prefersDark) {
    throw new Error(
      `${label}: prefers-color-scheme dark expected ${prefersDark}, got ${state.prefersDark} (${JSON.stringify(state)})`,
    );
  }
  const expected = parseRgb(background);
  for (const [name, value] of [
    ["body", state.bodyBg],
    ["html", state.htmlBg],
  ]) {
    const rgb = parseRgb(value);
    if (!rgb || !expected || rgb.some((channel, index) => channel !== expected[index])) {
      throw new Error(
        `${label}: ${name} background expected ${background}, got ${value} (${JSON.stringify(state)})`,
      );
    }
  }
}

async function themeRadio(browser, label) {
  return browser.$(
    `//div[@id='setting-theme']//button[@role='radio' and normalize-space(.)='${label}']`,
  );
}

async function waitForThemeSaved(browser, label) {
  const themeRow = "//div[@id='setting-theme']/ancestor::div[contains(@class,'setting-row')][1]";
  try {
    await browser.waitUntil(
      async () => {
        const radio = await themeRadio(browser, label);
        const checked = (await radio.getAttribute("aria-checked")) === "true";
        const saved =
          (
            await browser.$$(
              `${themeRow}//span[contains(@class,'status-chip') and contains(normalize-space(.),'Saved')]`,
            )
          ).length > 0;
        return checked && saved;
      },
      { timeout: 20000, timeoutMsg: `Theme ${label} did not save` },
    );
  } catch {
    const diagnostic = await browser.execute(() => ({
      body: document.body.innerText.slice(0, 600),
      alerts: [...document.querySelectorAll("[role='alert']")].map((node) =>
        (node.textContent ?? "").trim(),
      ),
      checked: [...document.querySelectorAll("#setting-theme [role='radio']")]
        .filter((node) => node.getAttribute("aria-checked") === "true")
        .map((node) => (node.textContent ?? "").trim()),
      chips: [...document.querySelectorAll("#setting-theme .status-chip")].map((node) =>
        (node.textContent ?? "").trim(),
      ),
    }));
    throw new Error(`Theme ${label} did not save: ${JSON.stringify(diagnostic)}`);
  }
}

async function waitForThemeState(browser, label, expected) {
  await browser.waitUntil(
    async () => {
      const state = await readThemeState(browser);
      const expectedRgb = parseRgb(expected.background);
      return (
        state.prefersDark === expected.prefersDark &&
        [state.bodyBg, state.htmlBg].every((value) => {
          const rgb = parseRgb(value);
          return (
            rgb &&
            expectedRgb &&
            rgb.every((channel, index) => channel === expectedRgb[index])
          );
        })
      );
    },
    { timeout: 20000, timeoutMsg: `Theme ${label} did not apply` },
  );
}

async function selectTheme(browser, label, expected) {
  await browser.waitUntil(
    async () => (await browser.$$("#setting-theme")).length > 0,
    { timeout: 15000, timeoutMsg: "Theme control did not render in Settings" },
  );
  await (await themeRadio(browser, label)).click();
  await waitForThemeSaved(browser, label);
  await waitForThemeState(browser, label, expected);
}

async function tabUntil(browser, predicateFn, maxTabs = 30) {
  for (let i = 0; i < maxTabs; i++) {
    await browser.keys(["Tab"]);
    await sleep(60);
    const matched = await browser.execute(predicateFn);
    if (matched) {
      return true;
    }
  }
  return false;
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
    detached: process.platform !== "win32",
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
    { timeout: 15000, timeoutMsg: "Primary nav did not render four destinations" },
  );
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
    assertWebView2MatchesDriver(webview2, EDGE_DRIVER_VERSION);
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
    minWindowCheck: null,
    railTextAlignment: null,
    focusOrder: [],
    focusStyles: {},
    contrastSamples: {},
    layoutChecks: [],
    screenshots: [],
    darkThemeProbe: null,
    settingsPersistence: null,
    themeCheck: null,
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

    const e2eDbPath = join(E2E_DATA_DIR, "melomae.db");
    await waitForFile(e2eDbPath);
    await markSetupComplete(browser);

    const themeOnly = process.env.E2E_ONLY === "theme";
    const runThemeCheck = async () => {
      // Theme choice in Settings: Dark, Light, System, then a restart that keeps Dark.
      await browser.setWindowSize(1100, 720);
      await sleep(150);
      await (await navButton(browser, "Settings")).click();
      await browser.waitUntil(
        async () => (await browser.$$("#setting-theme")).length > 0,
        { timeout: 15000, timeoutMsg: "Theme control did not render in Settings" },
      );
      const initialTheme = await readThemeState(browser);
      const systemRadio = await themeRadio(browser, "System");
      if ((await systemRadio.getAttribute("aria-checked")) !== "true") {
        throw new Error("Theme must default to System");
      }

      await (await themeRadio(browser, "Dark")).click();
      await waitForThemeSaved(browser, "Dark");
      await waitForThemeState(browser, "Dark", {
        prefersDark: true,
        background: "rgb(23, 22, 20)",
      });
      const darkTheme = await readThemeState(browser);
      assertThemeState("Dark", darkTheme, {
        prefersDark: true,
        background: "rgb(23, 22, 20)",
      });

      await (await themeRadio(browser, "Light")).click();
      await waitForThemeSaved(browser, "Light");
      await waitForThemeState(browser, "Light", {
        prefersDark: false,
        background: "rgb(244, 241, 236)",
      });
      const lightTheme = await readThemeState(browser);
      assertThemeState("Light", lightTheme, {
        prefersDark: false,
        background: "rgb(244, 241, 236)",
      });

      await (await themeRadio(browser, "System")).click();
      await waitForThemeSaved(browser, "System");
      await waitForThemeState(browser, "System", {
        prefersDark: initialTheme.prefersDark,
        background: initialTheme.bodyBg,
      });
      const systemTheme = await readThemeState(browser);
      assertThemeState("System", systemTheme, {
        prefersDark: initialTheme.prefersDark,
        background: initialTheme.bodyBg,
      });

      await (await themeRadio(browser, "Dark")).click();
      await waitForThemeSaved(browser, "Dark");
      await waitForThemeState(browser, "Dark", {
        prefersDark: true,
        background: "rgb(23, 22, 20)",
      });

      await browser.deleteSession();
      browser = null;
      await stopProcessTree(driver);
      driver = null;
      driver = spawnDriver();
      driver.stderr.on("data", (chunk) => {
        driverStderr += chunk.toString();
      });
      await waitForDriver(`http://${HOST}:${DRIVER_PORT}`);
      browser = await startSession();
      await browser.waitUntil(
        async () => (await browser.$$("nav[aria-label='Primary'] button")).length === 4,
        { timeout: 15000, timeoutMsg: "Primary nav did not render after theme restart" },
      );
      await (await navButton(browser, "Settings")).click();
      await browser.waitUntil(
        async () => (await browser.$$("#setting-theme")).length > 0,
        { timeout: 15000, timeoutMsg: "Theme control did not render after theme restart" },
      );
      const firstThemeAfterRestart = await readThemeState(browser);
      assertThemeState("Dark restart first read", firstThemeAfterRestart, {
        prefersDark: true,
        background: "rgb(23, 22, 20)",
      });
      const darkAfterRestart = await themeRadio(browser, "Dark");
      if ((await darkAfterRestart.getAttribute("aria-checked")) !== "true") {
        throw new Error("Theme Dark radio was not checked after restart");
      }
      measurements.themeCheck = {
        initial: initialTheme,
        dark: darkTheme,
        light: lightTheme,
        system: systemTheme,
        restartFirstRead: firstThemeAfterRestart,
        keptAfterRestart: "dark",
      };
    };

    if (!themeOnly) {
    // 1. Measure the left edge of the lute beside the name against each rail item.
    await browser.setWindowSize(1100, 720);
    await sleep(150);
    const alignment = await browser.execute(() => {
      const textLeft = (el) => {
        const walker = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
        const node = walker.nextNode();
        if (!node) return null;
        const range = document.createRange();
        range.selectNodeContents(node);
        return Number(range.getBoundingClientRect().left.toFixed(2));
      };
      const icon = document.querySelector(".rail-brand .rail-icon-link");
      const brandLeft = icon
        ? Number(icon.getBoundingClientRect().left.toFixed(2))
        : null;
      const items = [...document.querySelectorAll("nav[aria-label='Primary'] button")].map(
        (btn) => ({ label: (btn.textContent ?? "").trim(), left: textLeft(btn) }),
      );
      return { brandLeft, items };
    });
    measurements.railTextAlignment = alignment;
    if (alignment.brandLeft === null) {
      throw new Error("Rail brand icon not found");
    }
    for (const item of alignment.items) {
      if (Math.abs(item.left - alignment.brandLeft) > 0.5) {
        throw new Error(
          `Rail brand misaligned: brand=${alignment.brandLeft}, ${item.label}=${item.left}`,
        );
      }
    }

    // 2. Verify real minimum window track size via WM_GETMINMAXINFO (no OS input).
    const initialSize = await browser.getWindowSize();
    const initialViewport = await browser.execute(() => ({
      innerWidth: window.innerWidth,
      innerHeight: window.innerHeight,
      devicePixelRatio: window.devicePixelRatio,
    }));
    const wmMinMax = readMinTrackSizeWindows(APP_BINARY);
    measurements.minWindowCheck = { initialSize, initialViewport, wmMinMax };
    if (process.platform === "win32") {
      if (!wmMinMax || wmMinMax.error) {
        throw new Error(`Could not read WM_GETMINMAXINFO: ${JSON.stringify(wmMinMax)}`);
      }
      const expectedW = Math.floor(800 * wmMinMax.scale);
      const expectedH = Math.floor(600 * wmMinMax.scale);
      if (wmMinMax.minClientWidth < expectedW || wmMinMax.minClientHeight < expectedH) {
        throw new Error(
          `Minimum client size below 800x600 at ${wmMinMax.scale}x: got ${wmMinMax.minClientWidth}x${wmMinMax.minClientHeight}`,
        );
      }
    }

    // 3. Walk keyboard focus order from fresh load and enforce it.
    await browser.refresh();
    await browser.waitUntil(
      async () => (await browser.$$("nav[aria-label='Primary'] button")).length === 4,
      { timeout: 15000 },
    );
    const order = [];
    for (let i = 0; i < 6; i++) {
      await browser.keys(["Tab"]);
      order.push(await readFocusRingSettled(browser));
    }
    measurements.focusOrder = order;
    assertFocusOrder(order);

    // 4. Test skip link from Settings keeps user on Settings and focuses #main-content.
    await (await navButton(browser, "Settings")).click();
    await sleep(150);
    const headingBefore = await browser.$("h1").getText();
    if (headingBefore !== "Settings") {
      throw new Error(`Expected Settings heading, got ${headingBefore}`);
    }
    await browser.execute(() => {
      document.querySelector("a.skip-link")?.click();
    });
    await sleep(150);
    const headingAfter = await browser.$("h1").getText();
    const activeIdAfterSkip = await browser.execute(() => document.activeElement?.id ?? null);
    if (headingAfter !== "Settings" || activeIdAfterSkip !== "main-content") {
      throw new Error(
        `Skip link broke route or focus: heading=${headingAfter}, activeId=${activeIdAfterSkip}`,
      );
    }

    // 5. Real :focus-visible ring checks and screenshots in light theme via WebDriver Tab.
    await measureFocusRings(browser, "light", measurements);

    // 6. Light-theme screenshots, hit-area checks, open tooltips, and contrast verification.
    await captureSuite(browser, "light", measurements);
    await measureSettingsHitAreas(browser, measurements);
    await browser.setWindowSize(1100, 720);
    await sleep(150);
    await (await navButton(browser, "Settings")).click();
    await sleep(150);
    if ((await browser.$$("button.disclosure-inline-btn")).length > 0) {
      const detailsBtn = await browser.$("button.disclosure-inline-btn");
      await detailsBtn.click();
      await sleep(120);
      await browser.saveScreenshot(join(SHOT_DIR, "settings-details-open-1100x720.png"));
      await detailsBtn.click();
      await sleep(100);
    }
    await captureTooltip(browser, 1100, 720, "tooltip-light-1100x720.png", measurements);
    await captureTooltip(browser, 400, 300, "tooltip-light-800x600-200pct.png", measurements);
    await captureTooltip(
      browser,
      400,
      300,
      "tooltip-restore-light-800x600-200pct.png",
      measurements,
      "button[aria-label='Help: Restore by default']",
      "tip-restore-default",
    );
    await browser.setWindowSize(1100, 720);
    await sleep(150);
    measurements.contrastSamples.light = await readContrastSample(browser);
    assertContrastSample("light", measurements.contrastSamples.light);

    // 7. Dark-theme screenshots, focus rings, and contrast.
    const cdpAttempts = [];
    let darkActive = false;
    if (IS_WINDOWS) {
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
        const darkSample = await readContrastSample(browser);
        cdpAttempts.push({
          endpoint,
          status: response.status,
          body: bodyText.slice(0, 200),
          prefersDark: darkSample.prefersDark,
        });
        if (darkSample.prefersDark) {
          measurements.contrastSamples.dark = darkSample;
          assertContrastSample("dark", darkSample);
          await measureFocusRings(browser, "dark", measurements);
          await captureSuite(browser, "dark", measurements);
          await captureTooltip(browser, 1100, 720, "tooltip-dark-1100x720.png", measurements);
          darkActive = true;
          break;
        }
      }
      measurements.darkThemeProbe = cdpAttempts;
    } else {
      // WebKitGTK has no CDP endpoint. On Linux the Theme setting forces
      // prefers-color-scheme for the dark checks, then returns to System.
      const themeBeforeDark = await readThemeState(browser);
      await (await navButton(browser, "Settings")).click();
      await sleep(150);
      await selectTheme(browser, "Dark", {
        prefersDark: true,
        background: "rgb(23, 22, 20)",
      });
      const darkSample = await readContrastSample(browser);
      measurements.darkThemeProbe = [
        {
          endpoint: "settings-theme",
          status: 200,
          body: "",
          prefersDark: darkSample.prefersDark,
        },
      ];
      measurements.contrastSamples.dark = darkSample;
      assertContrastSample("dark", darkSample);
      await measureFocusRings(browser, "dark", measurements);
      await captureSuite(browser, "dark", measurements);
      await captureTooltip(browser, 1100, 720, "tooltip-dark-1100x720.png", measurements);
      darkActive = true;
      await selectTheme(browser, "System", {
        prefersDark: themeBeforeDark.prefersDark,
        background: themeBeforeDark.bodyBg,
      });
    }
    if (!darkActive) {
      throw new Error(
        `Could not enable prefers-color-scheme: dark: ${JSON.stringify(measurements.darkThemeProbe)}`,
      );
    }

    // 8. Settings persistence across a full app restart (same e2e-data folder).
    await (await navButton(browser, "Settings")).click();
    await sleep(150);
    if ((await browser.$$("#setting-output-format")).length > 0) {
      const opusRadio = await browser.$(
        "//div[@id='setting-output-format']//button[@role='radio' and normalize-space(.)='Opus']",
      );
      await opusRadio.click();
      await browser.waitUntil(
        async () =>
          (
            await browser.$$(
              "//div[@id='setting-output-format']/ancestor::div[contains(@class,'setting-row')][1]//span[contains(@class,'status-chip') and contains(normalize-space(.),'Saved')]",
            )
          ).length > 0,
        { timeout: 10000, timeoutMsg: "Settings did not show Saved status in the format row after change" },
      );

      await browser.deleteSession();
      browser = null;
      await stopProcessTree(driver);
      driver = null;

      driver = spawnDriver();
      driver.stderr.on("data", (chunk) => {
        driverStderr += chunk.toString();
      });
      await waitForDriver(`http://${HOST}:${DRIVER_PORT}`);
      browser = await startSession();
      await browser.waitUntil(
        async () => (await browser.$$("nav[aria-label='Primary'] button")).length === 4,
        { timeout: 15000, timeoutMsg: "Primary nav did not render after restart" },
      );
      await (await navButton(browser, "Settings")).click();
      await browser.waitUntil(
        async () => (await browser.$$("#setting-output-format")).length > 0,
        { timeout: 15000, timeoutMsg: "Settings segmented control did not render after restart" },
      );
      const checkedAfter = await (
        await browser.$(
          "//div[@id='setting-output-format']//button[@role='radio' and normalize-space(.)='Opus']",
        )
      ).getAttribute("aria-checked");
      const metaAfter = await (await browser.$("#meta-output-format")).getText();
      measurements.settingsPersistence = {
        expected: "opus",
        ariaChecked: checkedAfter,
        meta: metaAfter,
        verifiedAcrossRestart: true,
      };
      if (checkedAfter !== "true") {
        throw new Error(
          `Expected Opus radio aria-checked='true' after app restart, got '${checkedAfter}'`,
        );
      }
    }

    // 9. Settings document height and width on every format and size.
    const settingsFormatScroll = [];
    for (const format of ["FLAC", "MP3", "Ogg", "Opus", "WAV"]) {
      const radio = await browser.$(
        `//div[@id='setting-output-format']//button[@role='radio' and normalize-space(.)='${format}']`,
      );
      await radio.click();
      await browser.waitUntil(
        async () => (await radio.getAttribute("aria-checked")) === "true",
        { timeout: 5000, timeoutMsg: `Settings did not select ${format}` },
      );
      await sleep(180);
      for (const size of SIZES) {
        await browser.setWindowSize(size.width, size.height);
        await sleep(180);
        const layout = await browser.execute(() => {
          const doc = document.documentElement;
          const fSeg = document.querySelector("#setting-output-format");
          const bSeg = document.querySelector("#setting-bitrate");
          const bUnit = document.querySelector("#setting-bitrate-unit");
          const visible = (el) => {
            if (!el) return false;
            const s = getComputedStyle(el);
            if (s.display === "none" || s.visibility === "hidden") return false;
            const r = el.getBoundingClientRect();
            if (r.width <= 1 && r.height <= 1 && s.position === "absolute") return false;
            return r.width > 0 && r.height > 0;
          };
          const rows = (opts) => {
            const centers = [];
            for (const o of opts) {
              const r = o.getBoundingClientRect();
              const cy = r.top + r.height / 2;
              if (!centers.some((c) => Math.abs(c - cy) <= 8)) centers.push(cy);
            }
            return centers.length;
          };
          const pad = (opts) =>
            opts.length
              ? {
                  left: getComputedStyle(opts[0]).paddingLeft,
                  right: getComputedStyle(opts[0]).paddingRight,
                }
              : null;
          let controls = null;
          if (fSeg && bSeg) {
            const fOpts = [...fSeg.querySelectorAll(".segmented-option")];
            const bOpts = [...bSeg.querySelectorAll(".segmented-option")];
            const unitVisible = visible(bUnit);
            controls = {
              formatRight: fSeg.getBoundingClientRect().right,
              bitrateRight: unitVisible
                ? bUnit.getBoundingClientRect().right
                : bSeg.getBoundingClientRect().right,
              unitVisible,
              formatRows: rows(fOpts),
              bitrateRows: rows(bOpts),
              formatPad: pad(fOpts),
              bitratePad: pad(bOpts),
              bitrateOptionWidths: bOpts.map((o) => o.getBoundingClientRect().width),
            };
          }
          return {
            scrollHeight: doc.scrollHeight,
            clientHeight: doc.clientHeight,
            scrollWidth: doc.scrollWidth,
            clientWidth: doc.clientWidth,
            controls,
          };
        });
        settingsFormatScroll.push({ format, size: size.name, ...layout });
        if (layout.scrollHeight > layout.clientHeight) {
          throw new Error(
            `Document scrolls on Settings ${format} (${size.name}): scrollHeight=${layout.scrollHeight} > clientHeight=${layout.clientHeight}`,
          );
        }
        if (layout.scrollWidth > layout.clientWidth) {
          throw new Error(
            `Horizontal overflow on Settings ${format} (${size.name}): ${layout.scrollWidth} > ${layout.clientWidth}`,
          );
        }
        if (["MP3", "Ogg", "Opus"].includes(format) && layout.controls) {
          const c = layout.controls;
          if (Math.abs(c.formatRight - c.bitrateRight) > 1.5) {
            throw new Error(
              `Settings controls right edges differ on ${format} (${size.name}): format=${c.formatRight.toFixed(2)} bitrate=${c.bitrateRight.toFixed(2)}`,
            );
          }
          if (c.bitrateRows !== 1) {
            throw new Error(
              `Settings bitrate choices wrap on ${format} (${size.name}): rows=${c.bitrateRows}`,
            );
          }
          if (
            !c.formatPad ||
            !c.bitratePad ||
            c.formatPad.left !== c.bitratePad.left ||
            c.formatPad.right !== c.bitratePad.right
          ) {
            throw new Error(
              `Settings bitrate padding differs from format padding on ${format} (${size.name}): format=${JSON.stringify(c.formatPad)} bitrate=${JSON.stringify(c.bitratePad)}`,
            );
          }
          const minWidth = Math.min(...c.bitrateOptionWidths);
          const maxWidth = Math.max(...c.bitrateOptionWidths);
          if (minWidth > 0 && maxWidth > minWidth * 1.6) {
            throw new Error(
              `Settings bitrate has a stretched option on ${format} (${size.name}): widths=${JSON.stringify(c.bitrateOptionWidths)}`,
            );
          }
        }
      }
    }
    measurements.settingsFormatScroll = settingsFormatScroll;
    }

    await runThemeCheck();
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
    writeFileSync(REPORT_FILE, `${JSON.stringify(measurements, null, 2)}\n`, "utf8");
    const changedReports = [];
    for (const { dir, snap } of beforeSnapshots) {
      const after = snapshotDirectory(dir);
      if (!mapsEqual(snap, after)) {
        const diff = diffMaps(snap, after);
        changedReports.push(`${dir}: ${diff.join(", ")}`);
      }
    }
    if (changedReports.length > 0) {
      console.error(`Real app data folder changed during E2E: ${changedReports.join("; ")}`);
      if (!process.exitCode) {
        process.exitCode = 1;
      }
    }
  }

  if (process.exitCode === 1) {
    throw new Error("Real app data folder changed during E2E");
  }

  console.log(`E2E passed. Measurements written to ${REPORT_FILE}`);
}

run().catch((error) => {
  console.error(error);
  process.exit(1);
});
