import { spawn } from "node:child_process";
import { createServer } from "node:http";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { remote } from "webdriverio";

import { decodePng, formatPaintedColor, pngPixel } from "./preflight.mjs";

const __dirname = dirname(fileURLToPath(import.meta.url));
const repoRoot = resolve(__dirname, "..", "..");
const distDir = join(repoRoot, "dist");
const NATIVE_DRIVER =
  process.env.E2E_NATIVE_DRIVER ??
  join(repoRoot, ".cache", "msedgedriver", "159.0.4402.78", "msedgedriver.exe");
const SHOT_DIR = process.env.FC_CONTROLS_SHOT_DIR
  ? resolve(process.env.FC_CONTROLS_SHOT_DIR)
  : null;
const HOST = "127.0.0.1";
const DRIVER_PORT = Number(process.env.E2E_DRIVER_PORT ?? "4470");

function sleep(ms) {
  return new Promise((resolvePromise) => setTimeout(resolvePromise, ms));
}

function parseCssRgb(value) {
  const match = /rgba?\((\d+),\s*(\d+),\s*(\d+)/.exec(value ?? "");
  return match ? [Number(match[1]), Number(match[2]), Number(match[3])] : null;
}

function linear(value) {
  const channel = value / 255;
  return channel <= 0.04045 ? channel / 12.92 : ((channel + 0.055) / 1.055) ** 2.4;
}

function luminance(rgb) {
  return 0.2126 * linear(rgb[0]) + 0.7152 * linear(rgb[1]) + 0.0722 * linear(rgb[2]);
}

function contrastRatio(first, second) {
  const a = luminance(first);
  const b = luminance(second);
  const high = Math.max(a, b);
  const low = Math.min(a, b);
  return (high + 0.05) / (low + 0.05);
}

function formatRatio(ratio) {
  return `${ratio.toFixed(2)}:1`;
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
  throw new Error(`msedgedriver did not answer at ${url}/status`);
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
    if (res.ok) return true;
  }
  return false;
}

async function setForcedColors(browser, port, theme) {
  const ok = await cdpExecute(browser, port, "Emulation.setEmulatedMedia", {
    features: [
      { name: "prefers-color-scheme", value: theme },
      { name: "forced-colors", value: "active" },
    ],
  });
  if (!ok) throw new Error(`Failed to set forced colors ${theme}`);
  await sleep(220);
}

function makeReplayScript(scene) {
  return `
<script>
(() => {
  const scene = ${JSON.stringify(scene)};
  const cbs = new Map();
  let nextCbId = 1;
  const emit = (raw, event) => {
    if (!raw) return;
    if (typeof raw.onmessage === "function") {
      raw.onmessage(event);
      return;
    }
    const s = raw && typeof raw.toJSON === "function" ? raw.toJSON() : String(raw);
    const m = /^__CHANNEL__:(\\d+)$/.exec(s);
    const cb = m ? cbs.get(Number(m[1])) : null;
    if (cb) cb({ index: 0, message: event });
  };
  const settings = { outputFolder: "D:\\\\Music\\\\Restored", outputFormat: "flac", restoreDefault: true, device: "auto", volumeMatching: true, invalidKeys: [] };
  const triageRows = [
    { path: "D:\\\\Music\\\\Album\\\\short.wav", sizeBytes: 88244, modifiedAt: 1, container: "wav", codec: "pcm_s16le", bitrateKbps: 1411, sampleRateHz: 44100, bitDepth: 16, durationSeconds: 0.5, spectralCutoffHz: 15800, verdict: "restore", reason: null, scannedAt: 1 },
    { path: "D:\\\\Music\\\\Album\\\\long.wav", sizeBytes: 5292044, modifiedAt: 1, container: "wav", codec: "pcm_s16le", bitrateKbps: 1411, sampleRateHz: 44100, bitDepth: 16, durationSeconds: 30, spectralCutoffHz: 11025, verdict: "restore", reason: null, scannedAt: 1 },
    { path: "D:\\\\Music\\\\Album\\\\full.flac", sizeBytes: 3000000, modifiedAt: 1, container: "flac", codec: "flac", bitrateKbps: 880, sampleRateHz: 44100, bitDepth: 16, durationSeconds: 180, spectralCutoffHz: 22050, verdict: "lossless", reason: null, scannedAt: 1 },
    { path: "D:\\\\Music\\\\Album\\\\corrupt.mp3", sizeBytes: 31, modifiedAt: 1, container: null, codec: null, bitrateKbps: null, sampleRateHz: null, bitDepth: null, durationSeconds: null, spectralCutoffHz: null, verdict: "unreadable", reason: "Invalid frame header at byte 0", scannedAt: 1 }
  ];
  const jobBase = { restoreEnabled: true, error: null, createdAt: 1700000001, verdict: "restore", settings: "chunk=20/1/1", provenance: null, skipReason: null, unsupportedFields: [], clamped: 0 };
  const activeJob = { ...jobBase, id: 1, inputPath: "D:\\\\Music\\\\Album\\\\01 - Midnight Signal.mp3", outputPath: "D:\\\\Out\\\\active.flac", state: "restoring" };
  const queuedJob = { ...jobBase, id: 2, inputPath: "D:\\\\Music\\\\Album\\\\02 - Waiting Track.mp3", outputPath: "D:\\\\Out\\\\waiting.flac", state: "queued" };
  const compareState = {
    sessionId: 1, revision: 1, playing: false, ended: false, positionMs: 83000, lengthMs: 225000,
    version: null, volumeMatching: true, gainADb: null, gainBDb: null, loudnessADb: null, loudnessBDb: null,
    device: { state: "ready", sampleRateHz: 44100, channels: 2, sampleFormat: "f32" },
    blind: { trial: 2, slot: "x" }
  };
  window.__TAURI_INTERNALS__ = {
    transformCallback(cb) { const id = nextCbId++; cbs.set(id, cb); return id; },
    unregisterCallback(id) { cbs.delete(id); },
    convertFileSrc(path) { return path; },
    async invoke(cmd, args) {
      if (cmd === "get_setup") return { completedSteps: ["caveat", "outputFolder", "benchmark"], benchmark: null };
      if (cmd === "complete_setup_step") return { completedSteps: ["caveat", "outputFolder", "benchmark"], benchmark: null };
      if (cmd === "get_app_state") {
        const running = scene === "queue-active" ? [{ kind: "batch", attemptId: 10, lastSeq: 1 }] : [];
        return {
          processStartId: 1, recovery: null, recoveryPending: false, pendingJobs: [], running,
          settings,
          device: { configured: "auto", gpuAvailable: true, nvidiaGpu: true },
          model: { state: "ready", path: "apollo.onnx", expectedSha256: "pin", actualSha256: "pin" },
          cuda: { consent: "accepted", agreements: [], otherComponents: [], installed: true, libDir: "C:\\\\cuda", restartNeeded: false }
        };
      }
      if (cmd === "list_jobs") return scene === "queue-active" ? [activeJob, queuedJob] : [];
      if (cmd === "list_triage_items") return triageRows;
      if (cmd === "get_output_folder_status") return { path: settings.outputFolder, ok: true, reason: null, message: "Melomae can write in D:\\\\Music\\\\Restored." };
      if (cmd === "validate_output_folder") return { path: args?.path ?? "", ok: true, reason: null, message: "ok" };
      if (cmd === "set_settings") return settings;
      if (cmd === "attach_batch") {
        const channel = args?.onEvent;
        setTimeout(() => emit(channel, {
          processStartId: 1, runKind: "batch", attemptId: 10, jobId: 1, seq: 1, stage: "restoring",
          payload: { kind: "batchProgress", event: { stage: "restoring", chunk: 6, chunks: 12, channel: 0, channels: 1, etaSeconds: 312 } }
        }), 80);
        return 10;
      }
      if (cmd === "attach_compare") {
        const channel = args?.onEvent;
        setTimeout(() => emit(channel, { kind: "state", state: compareState }), 40);
        return { sessionId: 1, source: { kind: "job", job_id: 7 } };
      }
      if (cmd === "start_batch") return new Promise(() => {});
      if (cmd === "close_compare") return null;
      return null;
    }
  };
})();
</script>`;
}

const SCENES = [
  { name: "compare-blind", route: "compare", ready: ".compare-blind-header", control: "switch" },
  { name: "restore-locked", route: "restore", ready: ".restore-row", control: "checkboxes" },
  { name: "queue-active", route: "queue", ready: ".queue-active-card .progress-value", control: "chip" },
];

async function lockRestoreSelection(browser) {
  await browser.execute(() => document.querySelector(".restore-checkbox")?.click());
  await sleep(250);
  await browser.execute(() =>
    document.querySelector(".restore-start-group .btn-primary")?.click(),
  );
  await browser.waitUntil(
    async () =>
      browser.execute(() => {
        const boxes = [...document.querySelectorAll(".restore-row .restore-checkbox")];
        return boxes.length > 0 && boxes.every((box) => box.disabled);
      }),
    { timeout: 5000, timeoutMsg: "Restore rows did not lock while the batch starts" },
  );
  await sleep(200);
}

async function measureSwitch(browser) {
  return browser.execute(() => {
    const input = document.querySelector("#compare-volume-matching");
    if (!input) return null;
    const rect = input.getBoundingClientRect();
    const style = getComputedStyle(input);
    const knob = getComputedStyle(input, "::before");
    return {
      checked: input.checked,
      disabled: input.disabled,
      ariaDisabled: input.getAttribute("aria-disabled"),
      forced: window.matchMedia("(forced-colors: active)").matches,
      innerWidth: window.innerWidth,
      innerHeight: window.innerHeight,
      rect: { left: rect.left, top: rect.top, width: rect.width, height: rect.height },
      trackBackground: style.backgroundColor,
      border: style.borderTopColor,
      knobBackground: knob.backgroundColor,
      knobLeft: Number.parseFloat(knob.left),
      knobWidth: Number.parseFloat(knob.width),
    };
  });
}

async function assertSwitch(browser, theme) {
  const metrics = await measureSwitch(browser);
  if (!metrics || !metrics.forced) {
    throw new Error(`Forced-colors compare switch missing in ${theme}`);
  }
  if (!metrics.checked || !metrics.disabled) {
    throw new Error(
      `Expected the blind Equal loudness switch to be checked and disabled in ${theme}: ${JSON.stringify(metrics)}`,
    );
  }
  const knob = parseCssRgb(metrics.knobBackground);
  const track = parseCssRgb(metrics.trackBackground);
  if (!knob || !track) {
    throw new Error(`Could not read switch colors in ${theme}: ${JSON.stringify(metrics)}`);
  }
  const computedRatio = contrastRatio(knob, track);
  if (computedRatio < 3) {
    throw new Error(
      `Checked and disabled switch knob has low contrast against its track in ${theme}: ` +
        `knob ${metrics.knobBackground}, track ${metrics.trackBackground}, ratio ${formatRatio(computedRatio)} (minimum 3:1)`,
    );
  }
  const png = decodePng(Buffer.from(await browser.takeScreenshot(), "base64"));
  const sx = png.width / metrics.innerWidth;
  const sy = png.height / metrics.innerHeight;
  const sample = (x, y) => pngPixel(png, x * sx, y * sy);
  const knobX = metrics.rect.left + metrics.knobLeft + metrics.knobWidth / 2;
  const y = metrics.rect.top + metrics.rect.height / 2;
  const knobPixel = sample(knobX, y);
  const trackPixel = sample(metrics.rect.left + 8, y);
  const paintedRatio = contrastRatio(knobPixel, trackPixel);
  if (paintedRatio < 3) {
    throw new Error(
      `Checked and disabled switch knob and track paint the same color in ${theme}: ` +
        `knob ${formatPaintedColor(knobPixel)} at (${Math.round(knobX)}, ${Math.round(y)}), ` +
        `track ${formatPaintedColor(trackPixel)}, ratio ${formatRatio(paintedRatio)} (minimum 3:1)`,
    );
  }
  return {
    theme,
    checked: metrics.checked,
    disabled: metrics.disabled,
    trackBackground: metrics.trackBackground,
    knobBackground: metrics.knobBackground,
    computedRatio: Number(computedRatio.toFixed(2)),
    knobPixel: formatPaintedColor(knobPixel),
    trackPixel: formatPaintedColor(trackPixel),
    paintedRatio: Number(paintedRatio.toFixed(2)),
  };
}

async function measureCheckboxes(browser) {
  return browser.execute(() => {
    const row = document.querySelector(".restore-row");
    const box = row?.querySelector(".restore-checkbox");
    if (!row || !box) return null;
    const rect = box.getBoundingClientRect();
    const rowRect = row.getBoundingClientRect();
    const style = getComputedStyle(box);
    return {
      checked: box.checked,
      disabled: box.disabled,
      ariaDisabled: box.getAttribute("aria-disabled"),
      forced: window.matchMedia("(forced-colors: active)").matches,
      opacity: style.opacity,
      innerWidth: window.innerWidth,
      innerHeight: window.innerHeight,
      rect: { left: rect.left, top: rect.top, width: rect.width, height: rect.height },
      rowRect: { left: rowRect.left, top: rowRect.top, width: rowRect.width, height: rowRect.height },
    };
  });
}

async function assertCheckboxes(browser, theme) {
  const metrics = await measureCheckboxes(browser);
  if (!metrics || !metrics.forced) {
    throw new Error(`Forced-colors restore checkbox missing in ${theme}`);
  }
  if (!metrics.checked || !metrics.disabled) {
    throw new Error(
      `Expected a checked and locked restore row checkbox in ${theme}: ${JSON.stringify(metrics)}`,
    );
  }
  if (metrics.opacity !== "1") {
    throw new Error(
      `Locked restore checkbox keeps a fading opacity in ${theme}: opacity ${metrics.opacity} (expected 1)`,
    );
  }
  const png = decodePng(Buffer.from(await browser.takeScreenshot(), "base64"));
  const sx = png.width / metrics.innerWidth;
  const sy = png.height / metrics.innerHeight;
  const sample = (x, y) => pngPixel(png, x * sx, y * sy);
  const y = metrics.rect.top + metrics.rect.height / 2;
  const fillPixel = sample(metrics.rect.left + 3, metrics.rect.top + 3);
  const rowPixel = sample(metrics.rect.left - 8, y);
  const ratio = contrastRatio(fillPixel, rowPixel);
  if (ratio < 4.5) {
    throw new Error(
      `Locked restore checkbox fill fades into the row in ${theme}: ` +
        `fill ${formatPaintedColor(fillPixel)} at (${Math.round(metrics.rect.left + 4)}, ${Math.round(y)}), ` +
        `row ${formatPaintedColor(rowPixel)}, ratio ${formatRatio(ratio)} (minimum 4.5:1)`,
    );
  }
  return {
    theme,
    checked: metrics.checked,
    disabled: metrics.disabled,
    opacity: metrics.opacity,
    fillPixel: formatPaintedColor(fillPixel),
    rowPixel: formatPaintedColor(rowPixel),
    ratio: Number(ratio.toFixed(2)),
  };
}

async function measureChip(browser) {
  return browser.execute(() => {
    const chips = [...document.querySelectorAll(".queue-active-card .status-chip")];
    const chip = chips.find((item) => (item.textContent ?? "").trim().startsWith("\u25cc"));
    if (!chip) return null;
    const glyph = chip.querySelector("span[aria-hidden='true']");
    if (!glyph) return null;
    const rect = glyph.getBoundingClientRect();
    const style = getComputedStyle(chip);
    const glyphStyle = getComputedStyle(glyph);
    return {
      forced: window.matchMedia("(forced-colors: active)").matches,
      innerWidth: window.innerWidth,
      innerHeight: window.innerHeight,
      rect: { left: rect.left, top: rect.top, width: rect.width, height: rect.height },
      chipBackground: style.backgroundColor,
      color: style.color,
      glyphColor: glyphStyle.color,
      glyphFill: glyphStyle.webkitTextFillColor,
    };
  });
}

async function assertChip(browser, theme) {
  const metrics = await measureChip(browser);
  if (!metrics || !metrics.forced) {
    throw new Error(`Forced-colors Restoring chip missing in ${theme}`);
  }
  const ink = parseCssRgb(metrics.color);
  const fill = parseCssRgb(metrics.glyphFill);
  const background = parseCssRgb(metrics.chipBackground);
  if (!ink || !fill || !background) {
    throw new Error(`Could not read Restoring chip colors in ${theme}: ${JSON.stringify(metrics)}`);
  }
  const png = decodePng(Buffer.from(await browser.takeScreenshot(), "base64"));
  const sx = png.width / metrics.innerWidth;
  const sy = png.height / metrics.innerHeight;
  let strongest = null;
  for (let y = Math.floor(metrics.rect.top) - 1; y <= Math.ceil(metrics.rect.top + metrics.rect.height) + 1; y += 1) {
    for (let x = Math.floor(metrics.rect.left) - 1; x <= Math.ceil(metrics.rect.left + metrics.rect.width) + 1; x += 1) {
      const pixel = pngPixel(png, x * sx, y * sy);
      const ratio = contrastRatio(pixel, background);
      if (strongest === null || ratio > strongest.ratio) {
        strongest = { pixel, ratio, x, y };
      }
    }
  }
  if (!strongest || strongest.ratio < 15) {
    throw new Error(
      `Restoring chip circle has no solid ink pixel in ${theme}: ` +
        `strongest pixel ${strongest ? formatPaintedColor(strongest.pixel) : "none"} ` +
        `at (${strongest?.x}, ${strongest?.y}), chip background ${formatPaintedColor(background)}, ` +
        `ratio ${strongest ? formatRatio(strongest.ratio) : "0.00:1"} (minimum 15:1)`,
    );
  }
  if (contrastRatio(ink, fill) > 1.02) {
    throw new Error(
      `Restoring glyph keeps the author text fill instead of the forced ink in ${theme}: ` +
        `color ${metrics.color}, text-fill ${metrics.glyphFill}`,
    );
  }
  return {
    theme,
    color: metrics.color,
    glyphFill: metrics.glyphFill,
    strongestPixel: formatPaintedColor(strongest.pixel),
    ratio: Number(strongest.ratio.toFixed(2)),
  };
}

async function saveControlPicture(browser, scene, theme) {
  if (!SHOT_DIR) return null;
  mkdirSync(SHOT_DIR, { recursive: true });
  const selector =
    scene.control === "switch"
      ? ".compare-matching-row"
      : scene.control === "checkboxes"
        ? ".restore-table-wrap"
        : ".queue-active-card .queue-meta-row";
  const file = join(SHOT_DIR, `FC2-${scene.name}-forced-${theme}-1100x720.png`);
  const element = await browser.$(selector);
  await element.saveScreenshot(file);
  return file;
}

async function run() {
  const indexHtml = readFileSync(join(distDir, "index.html"), "utf8");
  const server = createServer((req, res) => {
    const reqPath = (req.url ?? "/").split("?")[0];
    if (reqPath === "/" || reqPath === "/index.html") {
      const scene = new URL(req.url ?? "/", "http://localhost").searchParams.get("scene") ?? "queue-active";
      res.writeHead(200, { "content-type": "text/html; charset=utf-8" });
      res.end(indexHtml.replace("</head>", `${makeReplayScript(scene)}</head>`));
      return;
    }
    const filePath = join(distDir, reqPath.replace(/^\/+/, ""));
    if (existsSync(filePath)) {
      res.writeHead(200, {
        "content-type": filePath.endsWith(".js")
          ? "application/javascript; charset=utf-8"
          : filePath.endsWith(".css")
            ? "text/css; charset=utf-8"
            : "application/octet-stream",
      });
      res.end(readFileSync(filePath));
      return;
    }
    res.writeHead(404);
    res.end("not found");
  });
  await new Promise((resolvePromise) => server.listen(0, HOST, resolvePromise));
  const { port } = server.address();
  const driver = spawn(NATIVE_DRIVER, [`--port=${DRIVER_PORT}`], {
    stdio: ["ignore", "pipe", "pipe"],
    windowsHide: true,
  });
  const measurements = { controls: {}, pictures: [] };
  try {
    await waitForDriver(`http://${HOST}:${DRIVER_PORT}`);
    const browser = await remote({
      hostname: HOST,
      port: DRIVER_PORT,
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
      const failures = [];
      for (const scene of SCENES) {
        await browser.url(`http://${HOST}:${port}/?scene=${scene.name}#/${scene.route}`);
        await browser.waitUntil(
          async () => browser.execute((selector) => Boolean(document.querySelector(selector)), scene.ready),
          { timeout: 15000, timeoutMsg: `Scene ${scene.name} did not render` },
        );
        await sleep(350);
        if (scene.control === "checkboxes") {
          await lockRestoreSelection(browser);
        }
        for (const theme of ["light", "dark"]) {
          await setForcedColors(browser, DRIVER_PORT, theme);
          try {
            if (scene.control === "switch") {
              measurements.controls[`${scene.name}:${theme}`] = await assertSwitch(browser, theme);
            } else if (scene.control === "checkboxes") {
              measurements.controls[`${scene.name}:${theme}`] = await assertCheckboxes(browser, theme);
            } else {
              measurements.controls[`${scene.name}:${theme}`] = await assertChip(browser, theme);
            }
          } catch (error) {
            failures.push(error.message);
          }
          const picture = await saveControlPicture(browser, scene, theme);
          if (picture) measurements.pictures.push(picture);
        }
      }
      if (failures.length > 0) {
        throw new Error(`Forced-colors control failures (${failures.length}):\n- ${failures.join("\n- ")}`);
      }
    } finally {
      await browser.deleteSession().catch(() => {});
    }
  } finally {
    try {
      driver.kill();
    } catch {
      // Already stopped.
    }
    server.close();
  }
  if (process.env.FC_CONTROLS_REPORT) {
    writeFileSync(resolve(process.env.FC_CONTROLS_REPORT), `${JSON.stringify(measurements, null, 2)}\n`, "utf8");
  }
  console.log(`Forced-colors control checks passed: ${JSON.stringify(measurements.controls)}`);
}

run().catch((error) => {
  console.error(error);
  process.exit(1);
});
