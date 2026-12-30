import { spawn } from "node:child_process";
import { existsSync, mkdirSync, readdirSync, rmSync, statSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { remote } from "webdriverio";

const __dirname = dirname(fileURLToPath(import.meta.url));
const repoRoot = resolve(__dirname, "..", "..");

const DRIVER_PORT = Number(process.env.E2E_DRIVER_PORT ?? "4444");
const NATIVE_PORT = Number(process.env.E2E_NATIVE_PORT ?? "4445");
const HOST = "127.0.0.1";

const APP_ID = "io.github.whitelicorice.melomae";
const DEFAULT_TARGET_DIR = resolve(repoRoot, "..", "tU-e2e");
const PROFILE = process.env.E2E_PROFILE ?? "debug";
const APP_BINARY = process.env.E2E_APP_BINARY
  ? resolve(process.env.E2E_APP_BINARY)
  : join(
      process.env.E2E_TARGET_DIR ? resolve(process.env.E2E_TARGET_DIR) : DEFAULT_TARGET_DIR,
      PROFILE,
      process.platform === "win32" ? "melomae.exe" : "melomae",
    );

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
    ? join(repoRoot, ".cache", "msedgedriver", "159.0.4402.78", "msedgedriver.exe")
    : "WebKitWebDriver");

const E2E_DATA_DIR = join(dirname(APP_BINARY), "e2e-data");
const SHOT_DIR = process.env.E2E_SHOT_DIR
  ? resolve(process.env.E2E_SHOT_DIR)
  : resolve(repoRoot, "..", "rep", "U");
const REPORT_FILE = join(SHOT_DIR, "e2e-measurements.json");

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

async function readFocusStyle(browser, selector) {
  return browser.execute((sel) => {
    const el = document.querySelector(sel);
    if (!el) {
      return null;
    }
    el.focus();
    const style = window.getComputedStyle(el);
    return {
      selector: sel,
      outlineStyle: style.outlineStyle,
      outlineWidth: style.outlineWidth,
      outlineColor: style.outlineColor,
      outlineOffset: style.outlineOffset,
      color: style.color,
      backgroundColor: style.backgroundColor,
    };
  }, selector);
}

async function navButton(browser, label) {
  return browser.$(`//nav[@aria-label='Primary']//button[normalize-space(.)='${label}']`);
}

async function run() {
  if (!existsSync(APP_BINARY)) {
    throw new Error(`Built E2E binary not found: ${APP_BINARY}`);
  }
  if (!existsSync(TAURI_DRIVER)) {
    throw new Error(`tauri-driver not found: ${TAURI_DRIVER}`);
  }
  if (process.platform === "win32" && !existsSync(NATIVE_DRIVER)) {
    throw new Error(`msedgedriver not found: ${NATIVE_DRIVER}`);
  }

  mkdirSync(SHOT_DIR, { recursive: true });

  // Snapshot real app data folders before touching anything (names and times only).
  const realDirs = realAppDataDirs();
  const beforeSnapshots = realDirs.map((dir) => ({ dir, snap: snapshotDirectory(dir) }));

  // Reset the isolated E2E data directory next to the E2E binary.
  if (existsSync(E2E_DATA_DIR)) {
    rmSync(E2E_DATA_DIR, { recursive: true, force: true });
  }
  mkdirSync(E2E_DATA_DIR, { recursive: true });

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

  const driver = spawn(TAURI_DRIVER, driverArgs, {
    stdio: ["ignore", "pipe", "pipe"],
    windowsHide: true,
  });

  let driverStderr = "";
  driver.stderr.on("data", (chunk) => {
    driverStderr += chunk.toString();
  });

  let browser = null;
  const measurements = {
    appBinary: APP_BINARY,
    e2eDataDir: E2E_DATA_DIR,
    platform: process.platform,
    minWindowCheck: null,
    focusOrder: [],
    focusStyles: {},
    contrastSamples: {},
    screenshots: [],
    settingsPersistence: null,
  };

  try {
    await waitForDriver(`http://${HOST}:${DRIVER_PORT}`);

    browser = await remote({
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

    // Prove the app wrote its database inside the isolated E2E folder.
    const e2eDbPath = join(E2E_DATA_DIR, "melomae.db");
    await waitForFile(e2eDbPath);

    // Wait for the React shell to mount.
    await browser.waitUntil(
      async () => (await browser.$$("nav[aria-label='Primary'] button")).length === 4,
      { timeout: 15000, timeoutMsg: "Primary nav did not render four destinations" },
    );

    // Check initial window size and minimum window size enforcement.
    const initialSize = await browser.getWindowSize();
    const initialViewport = await browser.execute(() => ({
      innerWidth: window.innerWidth,
      innerHeight: window.innerHeight,
      outerWidth: window.outerWidth,
      outerHeight: window.outerHeight,
      devicePixelRatio: window.devicePixelRatio,
    }));
    await browser.setWindowSize(600, 400);
    await sleep(300);
    const minSize = await browser.getWindowSize();
    const minViewport = await browser.execute(() => ({
      innerWidth: window.innerWidth,
      innerHeight: window.innerHeight,
      outerWidth: window.outerWidth,
      outerHeight: window.outerHeight,
    }));
    measurements.minWindowCheck = {
      initialSize,
      initialViewport,
      afterResizeTo600x400: minSize,
      minViewport,
      enforced: minSize.width >= 800 && minSize.height >= 600,
    };

    // Walk keyboard focus with WebDriver Tab keys only (no OS input).
    await browser.execute(() => {
      document.body.focus();
      window.getSelection()?.removeAllRanges();
    });
    const order = [];
    for (let i = 0; i < 8; i++) {
      await browser.keys(["Tab"]);
      const info = await browser.execute(() => {
        const el = document.activeElement;
        return el
          ? {
              tag: el.tagName.toLowerCase(),
              text: (el.textContent ?? "").trim().slice(0, 40),
              id: el.id || null,
              role: el.getAttribute("role"),
            }
          : null;
      });
      order.push(info);
    }
    measurements.focusOrder = order;

    // Test skip link from Settings keeps the user on Settings.
    const settingsButton = await navButton(browser, "Settings");
    await settingsButton.click();
    await sleep(200);
    const headingBefore = await browser.$("h1").getText();
    if (headingBefore !== "Settings") {
      throw new Error(`Expected Settings heading, got ${headingBefore}`);
    }
    await browser.execute(() => {
      const skip = document.querySelector("a.skip-link");
      skip?.click();
    });
    await sleep(150);
    const headingAfter = await browser.$("h1").getText();
    const activeIdAfterSkip = await browser.execute(() => document.activeElement?.id ?? null);
    if (headingAfter !== "Settings" || activeIdAfterSkip !== "main-content") {
      throw new Error(
        `Skip link broke route or focus: heading=${headingAfter}, activeId=${activeIdAfterSkip}`,
      );
    }

    // Capture real :focus-visible ring by tabbing with WebDriver keys.
    await browser.execute(() => {
      document.body.focus();
    });
    await browser.keys(["Tab"]); // Skip link
    await browser.keys(["Tab"]); // First sidebar button (Restore)
    await sleep(100);
    measurements.focusStyles.sidebar = await browser.execute(() => {
      const el = document.activeElement;
      if (!el) return null;
      const style = window.getComputedStyle(el);
      return {
        tag: el.tagName.toLowerCase(),
        text: (el.textContent ?? "").trim(),
        outlineStyle: style.outlineStyle,
        outlineWidth: style.outlineWidth,
        outlineColor: style.outlineColor,
        outlineOffset: style.outlineOffset,
        matchesFocusVisible: el.matches(":focus-visible"),
      };
    });
    await browser.saveScreenshot(join(SHOT_DIR, "focus-sidebar.png"));

    // Read focus rings on Settings controls when present (via keyboard Tab).
    if ((await browser.$$("#setting-output-folder")).length > 0) {
      measurements.focusStyles.button = await readFocusStyle(browser, "button.btn");
      measurements.focusStyles.input = await readFocusStyle(browser, "input.field-input");
      measurements.focusStyles.switch = await readFocusStyle(browser, "input.switch-input");
    }

    // Try WebdriverIO colorScheme emulation so both themes can be captured in one run.
    let canEmulateDark = false;
    try {
      await browser.emulate("colorScheme", "dark");
      canEmulateDark = await browser.execute(
        () => window.matchMedia("(prefers-color-scheme: dark)").matches,
      );
      await browser.emulate("colorScheme", "light");
    } catch {
      canEmulateDark = false;
    }
    measurements.canEmulateDark = canEmulateDark;

    // Capture screenshots across destinations and sizes (default theme as reported by WebView2).
    const sizes = [
      { name: "1100x720", width: 1100, height: 720, zoom: 1 },
      { name: "800x600", width: 800, height: 600, zoom: 1 },
      { name: "800x600-200pct", width: 800, height: 600, zoom: 2 },
    ];
    const routes = ["Restore", "Queue", "History", "Settings"];

    for (const size of sizes) {
      await browser.setWindowSize(size.width, size.height);
      await browser.execute((z) => {
        document.documentElement.style.zoom = String(z);
      }, size.zoom);
      await sleep(200);

      for (const route of routes) {
        const btn = await navButton(browser, route);
        await btn.click();
        await sleep(150);
        const overflow = await browser.execute(() => ({
          scrollWidth: document.documentElement.scrollWidth,
          clientWidth: document.documentElement.clientWidth,
        }));
        const file = join(SHOT_DIR, `${route.toLowerCase()}-${size.name}.png`);
        await browser.saveScreenshot(file);
        measurements.screenshots.push({ route, size: size.name, file, overflow });
      }
    }

    // Capture dark-theme screenshots if emulation is supported.
    if (canEmulateDark) {
      await browser.emulate("colorScheme", "dark");
      await browser.setWindowSize(1100, 720);
      await browser.execute(() => {
        document.documentElement.style.zoom = "1";
      });
      await sleep(200);
      for (const route of routes) {
        await (await navButton(browser, route)).click();
        await sleep(150);
        const file = join(SHOT_DIR, `${route.toLowerCase()}-dark-1100x720.png`);
        await browser.saveScreenshot(file);
        measurements.screenshots.push({ route, size: "dark-1100x720", file });
      }
      await browser.emulate("colorScheme", "light");
    }

    // Reset zoom and capture computed contrast samples from rendered DOM.
    await browser.execute(() => {
      document.documentElement.style.zoom = "1";
    });
    await browser.setWindowSize(1100, 720);
    await sleep(150);
    const bodyColors = await browser.execute(() => {
      const root = window.getComputedStyle(document.body);
      const rail = document.querySelector(".app-rail");
      const active = document.querySelector(".rail-item-active");
      return {
        prefersDark: window.matchMedia("(prefers-color-scheme: dark)").matches,
        bodyFg: root.color,
        bodyBg: root.backgroundColor,
        railBg: rail ? window.getComputedStyle(rail).backgroundColor : null,
        activeFg: active ? window.getComputedStyle(active).color : null,
      };
    });
    const fgRgb = parseRgb(bodyColors.bodyFg);
    const bgRgb = parseRgb(bodyColors.bodyBg);
    const activeRgb = parseRgb(bodyColors.activeFg);
    const railRgb = parseRgb(bodyColors.railBg);
    measurements.contrastSamples = {
      ...bodyColors,
      bodyRatio: fgRgb && bgRgb ? Number(contrastRatio(fgRgb, bgRgb).toFixed(2)) : null,
      activeRatio: activeRgb && bgRgb ? Number(contrastRatio(activeRgb, bgRgb).toFixed(2)) : null,
      railBodyRatio: fgRgb && railRgb ? Number(contrastRatio(fgRgb, railRgb).toFixed(2)) : null,
    };

    // Settings persistence test when the Settings select is present.
    const settingsBtn2 = await navButton(browser, "Settings");
    await settingsBtn2.click();
    await sleep(150);
    const hasFormatSelect = (await browser.$$("#setting-output-format")).length > 0;
    if (hasFormatSelect) {
      const select = await browser.$("#setting-output-format");
      await select.selectByAttribute("value", "opus");
      await sleep(300);
      await browser.refresh();
      await browser.waitUntil(
        async () => (await browser.$$("nav[aria-label='Primary'] button")).length === 4,
        { timeout: 15000 },
      );
      await (await navButton(browser, "Settings")).click();
      await sleep(200);
      const persisted = await (await browser.$("#setting-output-format")).getValue();
      measurements.settingsPersistence = { expected: "opus", actual: persisted };
      if (persisted !== "opus") {
        throw new Error(`Expected output format 'opus' after reload, got '${persisted}'`);
      }
    }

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

  // Confirm the real app data folders did not change at all.
  for (const { dir, snap } of beforeSnapshots) {
    const after = snapshotDirectory(dir);
    if (!mapsEqual(snap, after)) {
      const diff = diffMaps(snap, after);
      throw new Error(`Real app data folder changed during E2E (${dir}): ${diff.join(", ")}`);
    }
  }

  console.log(`E2E passed. Measurements written to ${REPORT_FILE}`);
}

run().catch((error) => {
  console.error(error);
  process.exit(1);
});
