import { spawn, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, readdirSync, rmSync, statSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { remote } from "webdriverio";

import { assertE2eBinary, assertWebView2MatchesDriver } from "./preflight.mjs";

const __dirname = dirname(fileURLToPath(import.meta.url));
const repoRoot = resolve(__dirname, "..", "..");

const DRIVER_PORT = Number(process.env.E2E_DRIVER_PORT ?? "4464");
const NATIVE_PORT = Number(process.env.E2E_NATIVE_PORT ?? "4465");
const HOST = "127.0.0.1";
const APP_ID = "io.github.whitelicorice.melomae";
const PINNED_EDGE_DRIVER_VERSION = "159.0.4402.78";

const TARGET_DIR = process.env.E2E_TARGET_DIR
  ? resolve(process.env.E2E_TARGET_DIR)
  : resolve(repoRoot, "..", "tFR-e2e");
const APP_BINARY = process.env.E2E_APP_BINARY
  ? resolve(process.env.E2E_APP_BINARY)
  : join(TARGET_DIR, "debug", process.platform === "win32" ? "melomae.exe" : "melomae");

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
const E2E_OUT_DIR = join(E2E_DATA_DIR, "e2e-out");
const SHOT_DIR = process.env.E2E_SHOT_DIR
  ? resolve(process.env.E2E_SHOT_DIR)
  : resolve(repoRoot, "..", "rep", "FR");
const REPORT_FILE = join(SHOT_DIR, "fr-e2e-measurements.json");

const SIZES = [
  { name: "1100x720", width: 1100, height: 720 },
  { name: "800x600", width: 800, height: 600 },
  { name: "800x600-200pct", width: 400, height: 300 },
];

function sleep(ms) {
  return new Promise((r) => setTimeout(r, ms));
}

function snapshotDirectory(dir) {
  if (!existsSync(dir)) return new Map();
  const entries = new Map();
  const walk = (cur) => {
    for (const item of readdirSync(cur, { withFileTypes: true })) {
      const full = join(cur, item.name);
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
  return result.status === 0 && result.stdout.trim().length > 0 ? result.stdout.trim() : null;
}

async function waitForDriver(url, timeoutMs = 15000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      const res = await fetch(`${url}/status`);
      if (res.ok) return;
    } catch {
      // Wait.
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
  throw new Error(`Database not created at ${filePath}`);
}

async function stopProcessTree(child) {
  if (!child || child.exitCode !== null || child.pid === undefined) return;
  if (process.platform === "win32") {
    await new Promise((res) => {
      const killer = spawn("taskkill", ["/PID", String(child.pid), "/T", "/F"], {
        stdio: "ignore",
        windowsHide: true,
      });
      killer.on("close", () => res());
      killer.on("error", () => res());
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

let nextPortOffset = 0;
function spawnDriver(ports) {
  const args = [
    "--port",
    String(ports.driverPort),
    "--native-port",
    String(ports.nativePort),
    "--native-driver",
    NATIVE_DRIVER,
  ];
  if (process.platform !== "win32") args.push("--native-host", HOST);
  return spawn(TAURI_DRIVER, args, {
    stdio: ["ignore", "pipe", "pipe"],
    windowsHide: true,
    detached: process.platform !== "win32",
  });
}

function allocPorts() {
  const offset = nextPortOffset++ * 2;
  return {
    driverPort: DRIVER_PORT + offset,
    nativePort: NATIVE_PORT + offset,
  };
}

async function startSession(driverPort) {
  return remote({
    hostname: HOST,
    port: driverPort,
    path: "/",
    logLevel: "error",
    capabilities: { "tauri:options": { application: APP_BINARY } },
  });
}

async function setColorScheme(browser, driverPort, value) {
  for (const endpoint of ["ms/cdp/execute", "goog/cdp/execute"]) {
    const res = await fetch(
      `http://${HOST}:${driverPort}/session/${browser.sessionId}/${endpoint}`,
      {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({
          cmd: "Emulation.setEmulatedMedia",
          params: { features: [{ name: "prefers-color-scheme", value }] },
        }),
      },
    );
    await res.text();
    await sleep(200);
    const active = await browser.execute(
      (expected) => window.matchMedia(`(prefers-color-scheme: ${expected})`).matches,
      value,
    );
    if (active) return true;
  }
  return false;
}

async function measureAndCapture(browser, screenName, theme, measurements) {
  for (const size of SIZES) {
    await browser.setWindowSize(size.width, size.height);
    await sleep(180);
    const metrics = await browser.execute(() => {
      const docOverflow = document.documentElement.scrollWidth > document.documentElement.clientWidth;
      const buttons = [...document.querySelectorAll("button")].map((b) => {
        const r = b.getBoundingClientRect();
        return {
          text: (b.textContent ?? "").trim().slice(0, 32),
          width: Number(r.width.toFixed(1)),
          height: Number(r.height.toFixed(1)),
          top: Number(r.top.toFixed(1)),
          left: Number(r.left.toFixed(1)),
          right: Number(r.right.toFixed(1)),
        };
      });
      const main = document.querySelector("#main-content") ?? document.querySelector(".setup-frame");
      const topbar = document.querySelector(".setup-topbar");
      const card = document.querySelector(".setup-card");
      return {
        innerWidth: window.innerWidth,
        innerHeight: window.innerHeight,
        scrollWidth: document.documentElement.scrollWidth,
        clientWidth: document.documentElement.clientWidth,
        docOverflow,
        mainScrollHeight: main ? main.scrollHeight : null,
        mainClientHeight: main ? main.clientHeight : null,
        setupTopbarTop: topbar ? Number(topbar.getBoundingClientRect().top.toFixed(1)) : null,
        setupCardTop: card ? Number(card.getBoundingClientRect().top.toFixed(1)) : null,
        hoveredText: [...document.querySelectorAll("button:hover")].map((b) => (b.textContent ?? "").trim()),
        buttons,
      };
    });
    if (metrics.docOverflow) {
      throw new Error(
        `Horizontal overflow on ${screenName} (${theme} ${size.name}): ${metrics.scrollWidth} > ${metrics.clientWidth}`,
      );
    }
    const suffix = theme === "light" ? size.name : `${theme}-${size.name}`;
    const file = join(SHOT_DIR, `${screenName}-${suffix}.png`);
    await browser.saveScreenshot(file);
    measurements.screenshots.push({ screen: screenName, theme, size: size.name, file, metrics });
  }
}

async function run() {
  assertE2eBinary(APP_BINARY);
  if (!existsSync(TAURI_DRIVER)) throw new Error(`tauri-driver not found: ${TAURI_DRIVER}`);
  if (process.platform === "win32") {
    if (!existsSync(NATIVE_DRIVER)) throw new Error(`msedgedriver not found: ${NATIVE_DRIVER}`);
    assertWebView2MatchesDriver(readInstalledWebView2Version(), PINNED_EDGE_DRIVER_VERSION);
  }

  mkdirSync(SHOT_DIR, { recursive: true });
  const realDirs = realAppDataDirs();
  const beforeSnaps = realDirs.map((dir) => ({ dir, snap: snapshotDirectory(dir) }));

  if (existsSync(E2E_DATA_DIR)) {
    rmSync(E2E_DATA_DIR, { recursive: true, force: true });
  }
  mkdirSync(E2E_OUT_DIR, { recursive: true });

  const measurements = {
    appBinary: APP_BINARY,
    e2eDataDir: E2E_DATA_DIR,
    step1ShownWithoutSidebar: false,
    resumedAtStep2AfterRestart: false,
    step3MissingModelShownNoSkip: false,
    nvidiaEqualButtons: null,
    nvidiaDeclinePersistedAcrossRestart: false,
    screenshots: [],
  };

  let ports = allocPorts();
  let driver = spawnDriver(ports);
  let browser = null;
  let driverStderr = "";
  driver.stderr.on("data", (c) => {
    driverStderr += c.toString();
  });

  try {
    await waitForDriver(`http://${HOST}:${ports.driverPort}`);
    browser = await startSession(ports.driverPort);
    await waitForFile(join(E2E_DATA_DIR, "melomae.db"));

    // Step 1: What it does (no sidebar)
    await browser.waitUntil(
      async () => (await browser.$("h1").getText().catch(() => "")) === "What it does",
      { timeout: 15000, timeoutMsg: "FirstRun step 1 did not appear" },
    );
    const navCountStep1 = (await browser.$$("nav[aria-label='Primary']")).length;
    if (navCountStep1 !== 0) {
      throw new Error(`Expected no sidebar on FirstRun step 1, found ${navCountStep1}`);
    }
    measurements.step1ShownWithoutSidebar = true;

    await measureAndCapture(browser, "firstrun-1-caveat", "light", measurements);
    const step1Top = measurements.screenshots.find(
      (s) => s.screen === "firstrun-1-caveat" && s.theme === "light" && s.size === "1100x720",
    ).metrics.setupCardTop;
    await setColorScheme(browser, ports.driverPort, "dark");
    await measureAndCapture(browser, "firstrun-1-caveat", "dark", measurements);
    await setColorScheme(browser, ports.driverPort, "light");
    await browser.setWindowSize(1100, 720);
    await sleep(120);

    // Complete step 1
    await (await browser.$("//button[normalize-space(.)='Continue']")).click();
    await browser.waitUntil(
      async () => (await browser.$("h1").getText().catch(() => "")) === "Where to save",
      { timeout: 10000, timeoutMsg: "Did not advance to step 2" },
    );
    // Restart app to prove step 1 persisted in SQLite and resumes at step 2
    await browser.deleteSession();
    browser = null;
    await stopProcessTree(driver);
    driver = null;
    await sleep(500);

    ports = allocPorts();
    driver = spawnDriver(ports);
    driver.stderr.on("data", (c) => {
      driverStderr += c.toString();
    });
    await waitForDriver(`http://${HOST}:${ports.driverPort}`);
    browser = await startSession(ports.driverPort);

    await browser.waitUntil(
      async () => (await browser.$$("h1")).length > 0,
      { timeout: 15000, timeoutMsg: "No h1 rendered after restart" },
    );
    const afterRestart = await browser.execute(() => ({
      href: window.location.href,
      heading: document.querySelector("h1")?.textContent ?? null,
    }));
    console.log("After restart:", JSON.stringify(afterRestart));
    if (afterRestart.heading !== "Where to save") {
      throw new Error(`Expected setup to resume at 'Where to save' after restart, got '${afterRestart.heading}'`);
    }
    measurements.resumedAtStep2AfterRestart = true;

    // Step 2: Where to save
    const folderInput = await browser.$("#setup-output-folder");
    await folderInput.setValue(E2E_OUT_DIR);
    await sleep(100);
    await measureAndCapture(browser, "firstrun-2-folder", "light", measurements);
    const step2Top = measurements.screenshots.find(
      (s) => s.screen === "firstrun-2-folder" && s.theme === "light" && s.size === "1100x720",
    ).metrics.setupCardTop;
    if (Math.abs(step2Top - step1Top) > 0.5) {
      throw new Error(`FirstRun card jumped vertically between step 1 (${step1Top}) and step 2 (${step2Top})`);
    }
    await setColorScheme(browser, ports.driverPort, "dark");
    await measureAndCapture(browser, "firstrun-2-folder", "dark", measurements);
    await setColorScheme(browser, ports.driverPort, "light");
    await browser.setWindowSize(1100, 720);
    await sleep(120);

    await (await browser.$("//button[normalize-space(.)='Continue']")).click();
    await browser.waitUntil(
      async () => (await browser.$("h1").getText().catch(() => "")) === "How fast",
      { timeout: 10000, timeoutMsg: "Did not advance to step 3" },
    );

    // Step 3: How fast (missing model -> Retry and Continue, no Skip)
    await browser.waitUntil(
      async () => (await browser.$$("[role='alert']")).length > 0,
      { timeout: 10000, timeoutMsg: "Missing model alert did not appear on step 3" },
    );
    const skipCount = (await browser.$$("//button[contains(normalize-space(.),'Skip')]")).length;
    if (skipCount !== 0) throw new Error("Found forbidden Skip button on step 3");
    measurements.step3MissingModelShownNoSkip = true;

    await measureAndCapture(browser, "firstrun-3-benchmark-failed", "light", measurements);
    const step3Top = measurements.screenshots.find(
      (s) => s.screen === "firstrun-3-benchmark-failed" && s.theme === "light" && s.size === "1100x720",
    ).metrics.setupCardTop;
    if (Math.abs(step3Top - step1Top) > 0.5) {
      throw new Error(`FirstRun card jumped vertically between step 1 (${step1Top}) and step 3 (${step3Top})`);
    }
    await setColorScheme(browser, ports.driverPort, "dark");
    await measureAndCapture(browser, "firstrun-3-benchmark-failed", "dark", measurements);
    await setColorScheme(browser, ports.driverPort, "light");
    await browser.setWindowSize(1100, 720);
    await sleep(120);

    // Complete step 3 -> enter main shell
    await (await browser.$("//button[normalize-space(.)='Continue']")).click();
    await browser.waitUntil(
      async () => (await browser.$$("nav[aria-label='Primary'] button")).length === 4,
      { timeout: 10000, timeoutMsg: "Did not enter main shell after step 3 Continue" },
    );

    // Settings
    await (await browser.$("//nav[@aria-label='Primary']//button[normalize-space(.)='Settings']")).click();
    await browser.waitUntil(
      async () => (await browser.$("h1").getText().catch(() => "")) === "Settings",
      { timeout: 10000 },
    );
    await measureAndCapture(browser, "settings", "light", measurements);
    const settingsMetrics = measurements.screenshots.find(
      (s) => s.screen === "settings" && s.theme === "light" && s.size === "1100x720",
    ).metrics;
    measurements.settingsVerticalScroll1100x720 =
      settingsMetrics.mainScrollHeight > settingsMetrics.mainClientHeight;
    await setColorScheme(browser, ports.driverPort, "dark");
    await measureAndCapture(browser, "settings", "dark", measurements);
    await setColorScheme(browser, ports.driverPort, "light");
    await browser.setWindowSize(1100, 720);
    await sleep(120);

    // Verify real WebView2 focus preservation across saving controls (F8).
    const opusBtn = await browser.$(
      "//div[@id='setting-output-format']//button[@role='radio' and normalize-space(.)='Opus']",
    );
    await opusBtn.click();
    await browser.waitUntil(
      async () =>
        (
          await browser.$$(
            "//div[@id='setting-output-format']/ancestor::div[contains(@class,'setting-row')][1]//span[contains(@class,'status-chip') and contains(normalize-space(.),'Saved')]",
          )
        ).length > 0,
      { timeout: 10000, timeoutMsg: "Saved chip did not appear after selecting Opus" },
    );
    const activeAfterOpus = await browser.execute(() => ({
      tag: document.activeElement?.tagName ?? null,
      role: document.activeElement?.getAttribute("role") ?? null,
      text: (document.activeElement?.textContent ?? "").trim(),
      id: document.activeElement?.id ?? null,
    }));
    if (activeAfterOpus.role !== "radio" || activeAfterOpus.text !== "Opus") {
      throw new Error(`Focus lost after saving Opus radio: ${JSON.stringify(activeAfterOpus)}`);
    }

    const volumeSwitch = await browser.$("#setting-volume-matching");
    await volumeSwitch.click();
    await browser.waitUntil(
      async () => (await volumeSwitch.getAttribute("aria-checked")) === "false" || !(await volumeSwitch.isSelected()),
      { timeout: 10000, timeoutMsg: "Volume switch did not toggle off" },
    );
    await browser.waitUntil(
      async () =>
        (
          await browser.$$(
            "//*[@id='setting-volume-matching']/ancestor::div[contains(@class,'setting-row')][1]//span[contains(@class,'status-chip') and contains(normalize-space(.),'Saved')]",
          )
        ).length > 0,
      { timeout: 10000, timeoutMsg: "Saved chip did not appear after toggling switch" },
    );
    const activeAfterSwitch = await browser.execute(() => ({
      id: document.activeElement?.id ?? null,
      tag: document.activeElement?.tagName ?? null,
    }));
    if (activeAfterSwitch.id !== "setting-volume-matching") {
      throw new Error(
        `Focus lost after saving volume switch: ${JSON.stringify(activeAfterSwitch)}`,
      );
    }
    measurements.settingsFocusPreserved = {
      formatOpus: activeAfterOpus,
      volumeSwitch: activeAfterSwitch,
    };

    // Restore original settings, waiting for each save to finish so the busy guard does not skip the second click.
    await (
      await browser.$(
        "//div[@id='setting-output-format']//button[@role='radio' and normalize-space(.)='FLAC']",
      )
    ).click();
    await browser.waitUntil(
      async () => (await volumeSwitch.getAttribute("aria-disabled")) === null,
      { timeout: 10000, timeoutMsg: "First restore save did not finish" },
    );
    await volumeSwitch.click();
    await browser.waitUntil(
      async () => (await volumeSwitch.getAttribute("aria-disabled")) === null,
      { timeout: 10000, timeoutMsg: "Second restore save did not finish" },
    );

    // Trigger inline folder validation error (F7) and capture light/dark pictures.
    const settingsFolderInput = await browser.$("#setting-output-folder");
    const savedFolderBeforeError = await settingsFolderInput.getValue();
    await settingsFolderInput.setValue(join(E2E_DATA_DIR, "melomae.db"));
    await (await browser.$("//button[normalize-space(.)='Save folder']")).click();
    await browser.waitUntil(
      async () => (await settingsFolderInput.getAttribute("aria-invalid")) === "true",
      { timeout: 10000, timeoutMsg: "Folder input did not set aria-invalid='true' on failed save" },
    );
    const folderErrorCheck = await browser.execute(() => {
      const input = document.getElementById("setting-output-folder");
      const errNode = document.getElementById("error-output-folder");
      return {
        value: input?.value ?? null,
        ariaInvalid: input?.getAttribute("aria-invalid") ?? null,
        ariaDescribedBy: input?.getAttribute("aria-describedby") ?? null,
        hasInlineError: Boolean(errNode),
        focusedId: document.activeElement?.id ?? null,
      };
    });
    if (
      folderErrorCheck.value !== savedFolderBeforeError ||
      folderErrorCheck.focusedId !== "setting-output-folder" ||
      !folderErrorCheck.hasInlineError
    ) {
      throw new Error(`Inline folder error check failed: ${JSON.stringify(folderErrorCheck)}`);
    }
    measurements.settingsFolderErrorCheck = folderErrorCheck;
    await measureAndCapture(browser, "settings-folder-error", "light", measurements);
    await setColorScheme(browser, ports.driverPort, "dark");
    await measureAndCapture(browser, "settings-folder-error", "dark", measurements);
    await setColorScheme(browser, ports.driverPort, "light");
    await browser.setWindowSize(1100, 720);
    await sleep(120);

    // About (before CUDA acceptance -> no NVIDIA section)
    await (await browser.$("//button[normalize-space(.)='About']")).click();
    await browser.waitUntil(
      async () => (await browser.$("h1").getText().catch(() => "")) === "About",
      { timeout: 10000 },
    );
    const nvidiaInAbout = (await browser.$$("//h2[normalize-space(.)='NVIDIA']")).length;
    if (nvidiaInAbout !== 0) {
      throw new Error("NVIDIA section appeared in About before acceptance");
    }
    await measureAndCapture(browser, "about", "light", measurements);
    await setColorScheme(browser, ports.driverPort, "dark");
    await measureAndCapture(browser, "about", "dark", measurements);
    await setColorScheme(browser, ports.driverPort, "light");
    await browser.setWindowSize(1100, 720);
    await sleep(120);

    // NVIDIA GPU setup
    await (await browser.$("//button[normalize-space(.)='Back to Settings']")).click();
    await browser.waitUntil(
      async () => (await browser.$("h1").getText().catch(() => "")) === "Settings",
      { timeout: 10000 },
    );
    await (await browser.$("//button[normalize-space(.)='Set up GPU']")).click();
    await browser.waitUntil(
      async () => (await browser.$("h1").getText().catch(() => "")) === "NVIDIA GPU setup",
      { timeout: 10000 },
    );

    const equalCheck = await browser.execute(() => {
      const buttons = [...document.querySelectorAll(".nvidia-actions button")];
      return buttons.map((b) => {
        const r = b.getBoundingClientRect();
        const s = window.getComputedStyle(b);
        return {
          text: (b.textContent ?? "").trim(),
          className: b.className,
          height: Number(r.height.toFixed(1)),
          bg: s.backgroundColor,
          color: s.color,
        };
      });
    });
    measurements.nvidiaEqualButtons = equalCheck;
    if (
      equalCheck.length !== 2 ||
      equalCheck[0].className !== equalCheck[1].className ||
      equalCheck[0].bg !== equalCheck[1].bg ||
      equalCheck[0].height !== equalCheck[1].height
    ) {
      throw new Error(`NVIDIA consent buttons are not equal weight: ${JSON.stringify(equalCheck)}`);
    }

    // Move pointer away from the old Set up GPU button position before capturing.
    await browser.performActions([
      {
        type: "pointer",
        id: "mouse",
        parameters: { pointerType: "mouse" },
        actions: [{ type: "pointerMove", duration: 0, x: 0, y: 0 }],
      },
    ]);
    await sleep(120);
    const groupedRowCount = (await browser.$$(".nvidia-agreement-row")).length;
    measurements.nvidiaGroupedAgreementCount = groupedRowCount;
    if (groupedRowCount !== 3) {
      throw new Error(`Expected 3 grouped NVIDIA agreement rows, found ${groupedRowCount}`);
    }
    const otherComponentLines = await browser.execute(() =>
      [...document.querySelectorAll(".nvidia-other-component-row")].map((el) => ({
        text: (el.textContent ?? "").trim(),
        hasButton: el.querySelector("button") !== null,
      })),
    );
    measurements.nvidiaOtherComponents = otherComponentLines;
    if (
      otherComponentLines.length !== 1 ||
      !otherComponentLines[0].text.includes("ONNX Runtime") ||
      !otherComponentLines[0].text.includes("1.31.1") ||
      !otherComponentLines[0].text.includes("MIT") ||
      otherComponentLines[0].hasButton
    ) {
      throw new Error(
        `Unexpected other component rows: ${JSON.stringify(otherComponentLines)}`,
      );
    }
    measurements.nvidiaSizeMeta = await browser.execute(() =>
      [...document.querySelectorAll(".nvidia-size-meta span")].map((el) =>
        (el.textContent ?? "").trim(),
      ),
    );
    await measureAndCapture(browser, "nvidia-setup", "light", measurements);
    await setColorScheme(browser, ports.driverPort, "dark");
    await measureAndCapture(browser, "nvidia-setup", "dark", measurements);
    await setColorScheme(browser, ports.driverPort, "light");
    await browser.setWindowSize(1100, 720);
    await sleep(120);

    // Decline with "Use CPU" (never starts download!)
    await (await browser.$("//button[normalize-space(.)='Use CPU']")).click();
    await browser.waitUntil(
      async () =>
        (await browser.$$("//header//span[contains(normalize-space(.),'Declined')]")).length > 0,
      { timeout: 10000, timeoutMsg: "Declined status did not appear after Use CPU" },
    );

    // Restart and confirm decline persisted in SQLite and Settings shows Declined
    await browser.deleteSession();
    browser = null;
    await stopProcessTree(driver);
    driver = null;
    await sleep(500);

    ports = allocPorts();
    driver = spawnDriver(ports);
    driver.stderr.on("data", (c) => {
      driverStderr += c.toString();
    });
    await waitForDriver(`http://${HOST}:${ports.driverPort}`);
    browser = await startSession(ports.driverPort);
    await browser.waitUntil(
      async () => (await browser.$$("h1")).length > 0,
      { timeout: 15000, timeoutMsg: "App did not render after decline restart" },
    );
    await browser.waitUntil(
      async () => (await browser.$$("nav[aria-label='Primary'] button")).length === 4,
      { timeout: 15000, timeoutMsg: "Main shell did not open directly after decline restart" },
    );
    await (await browser.$("//nav[@aria-label='Primary']//button[normalize-space(.)='Settings']")).click();
    await browser.waitUntil(
      async () => (await browser.$$("//span[contains(normalize-space(.),'Declined')]")).length > 0,
      { timeout: 10000, timeoutMsg: "Declined GPU status did not persist after restart" },
    );
    measurements.nvidiaDeclinePersistedAcrossRestart = true;

    writeFileSync(REPORT_FILE, `${JSON.stringify(measurements, null, 2)}\n`, "utf8");
  } finally {
    if (browser) {
      try {
        await browser.deleteSession();
      } catch {
        // Ignore close errors.
      }
    }
    await stopProcessTree(driver);
    if (driverStderr.trim().length > 0 && !existsSync(REPORT_FILE)) {
      console.error("tauri-driver stderr:", driverStderr.trim());
    }
    const changedDirs = [];
    for (const { dir, snap } of beforeSnaps) {
      if (!mapsEqual(snap, snapshotDirectory(dir))) {
        changedDirs.push(dir);
      }
    }
    if (changedDirs.length > 0) {
      console.error(`Real app data dir changed during E2E: ${changedDirs.join(", ")}`);
      if (!process.exitCode) {
        process.exitCode = 1;
      }
    }
  }

  if (process.exitCode === 1) {
    throw new Error("Real app data dir changed during E2E");
  }

  console.log(`FR E2E passed. Measurements: ${REPORT_FILE}`);
}

run().catch((err) => {
  console.error(err);
  process.exit(1);
});
