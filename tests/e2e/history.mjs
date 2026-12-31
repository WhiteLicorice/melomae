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
const claygoRoot = resolve(repoRoot, "..");

const BASE_DRIVER_PORT = Number(process.env.E2E_DRIVER_PORT ?? "4466");
const BASE_NATIVE_PORT = Number(process.env.E2E_NATIVE_PORT ?? "4467");
let driverPort = BASE_DRIVER_PORT;
let nativePort = BASE_NATIVE_PORT;
let driverLaunchCount = 0;

const HOST = "127.0.0.1";
const APP_ID = "io.github.whitelicorice.melomae";
const PINNED_EDGE_DRIVER_VERSION = "159.0.4402.78";

const TARGET_DIR = process.env.E2E_TARGET_DIR
  ? resolve(process.env.E2E_TARGET_DIR)
  : join(claygoRoot, "tPH");
const APP_BINARY = process.env.E2E_APP_BINARY
  ? resolve(process.env.E2E_APP_BINARY)
  : join(TARGET_DIR, "debug", process.platform === "win32" ? "melomae.exe" : "melomae");

function resolveDriver(relParts) {
  const candidates = [
    join(repoRoot, ".cache", ...relParts),
    join(claygoRoot, "wAX", ".cache", ...relParts),
  ];
  return candidates.find((p) => existsSync(p)) ?? candidates[0];
}

const TAURI_DRIVER =
  process.env.E2E_TAURI_DRIVER ??
  resolveDriver(["tauri-driver", "2.2.0", "bin", "tauri-driver.exe"]);
const NATIVE_DRIVER =
  process.env.E2E_NATIVE_DRIVER ??
  resolveDriver(["msedgedriver", PINNED_EDGE_DRIVER_VERSION, "msedgedriver.exe"]);

const E2E_DATA_DIR = join(dirname(APP_BINARY), "e2e-data");
const SHOT_DIR = process.env.E2E_SHOT_DIR
  ? resolve(process.env.E2E_SHOT_DIR)
  : join(claygoRoot, "rep");
const WORK_DIR = join(TARGET_DIR, "history-e2e-work");
const REPORT_FILE = join(SHOT_DIR, "PH-e2e-measurements.json");

const SIZES = [
  { name: "1100x720", width: 1100, height: 720 },
  { name: "800x600", width: 800, height: 600 },
  { name: "800x600-200pct", width: 400, height: 300 },
];

function sleep(ms) {
  return new Promise((r) => setTimeout(r, ms));
}

function writeSilentWav(filePath, seconds, sampleRate = 44100, channels = 2) {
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
  writeFileSync(filePath, buf);
}

function listFilesRecursive(dir) {
  if (!existsSync(dir)) return [];
  const out = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) out.push(...listFilesRecursive(full));
    else out.push(full);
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
    await new Promise((r) => {
      const killer = spawn("taskkill", ["/PID", String(child.pid), "/T", "/F"], {
        stdio: "ignore",
        windowsHide: true,
      });
      killer.on("close", () => r());
      killer.on("error", () => r());
    });
  } else {
    child.kill("SIGTERM");
  }
}

async function setEmulatedMedia(browser, features) {
  for (const endpoint of ["ms/cdp/execute", "goog/cdp/execute"]) {
    const res = await fetch(
      `http://${HOST}:${driverPort}/session/${browser.sessionId}/${endpoint}`,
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

async function navToHistory(browser) {
  const btn = await browser.$("//nav[@aria-label='Primary']//button[normalize-space(.)='History']");
  await btn.click();
  await browser.waitUntil(
    async () => (await browser.$("#heading-history")).isDisplayed(),
    { timeout: 10000 },
  );
  await sleep(200);
}

async function setWideFont(browser, on) {
  await browser.execute((enable) => {
    let style = document.getElementById("e2e-wide-font");
    if (enable) {
      if (!style) {
        style = document.createElement("style");
        style.id = "e2e-wide-font";
        style.textContent =
          ':root { --font-ui: "DejaVu Sans", Verdana, sans-serif !important; }';
        document.head.appendChild(style);
      }
    } else if (style) {
      style.remove();
    }
  }, on);
  await sleep(120);
}

async function assertHistoryTextClear(browser, tag) {
  const issues = await browser.execute(() => {
    const found = [];
    const visible = (el) => {
      const style = getComputedStyle(el);
      if (style.display === "none" || style.visibility === "hidden") return false;
      const r = el.getBoundingClientRect();
      if (r.width <= 1 && r.height <= 1 && style.position === "absolute") {
        return false;
      }
      return r.width > 0 && r.height > 0;
    };
    const gridHeader = document.querySelector(".history-grid-header");
    const headerShown = (() => {
      if (!gridHeader) return false;
      const style = getComputedStyle(gridHeader);
      if (style.display === "none" || style.visibility === "hidden") return false;
      const r = gridHeader.getBoundingClientRect();
      return r.width > 1 && r.height > 1;
    })();
    const headers = headerShown
      ? Array.from(document.querySelectorAll(".history-col-header")).filter(visible)
      : [];
    const headerBoxes = headers.map((h) => ({ el: h, r: h.getBoundingClientRect() }));
    for (const { el: header, r } of headerBoxes) {
      if (header.scrollWidth > header.clientWidth + 1) {
        found.push(
          `cut heading "${header.textContent?.trim()}": scroll=${header.scrollWidth} client=${header.clientWidth}`,
        );
      }
      const gridHeader = header.closest(".history-grid-header");
      if (gridHeader) {
        const gr = gridHeader.getBoundingClientRect();
        if (r.left < gr.left - 1 || r.right > gr.right + 1) {
          found.push(`heading "${header.textContent?.trim()}" escapes its header row`);
        }
      }
    }
    for (let i = 1; i < headerBoxes.length; i++) {
      if (headerBoxes[i - 1].r.right > headerBoxes[i].r.left + 0.5) {
        found.push(
          `headings overlap: "${headerBoxes[i - 1].el.textContent?.trim()}" and "${headerBoxes[i].el.textContent?.trim()}"`,
        );
      }
    }
    for (const row of document.querySelectorAll(".history-row, .history-detail-panel")) {
      if (!visible(row)) continue;
      for (const cell of row.querySelectorAll(".history-cell")) {
        if (!visible(cell)) continue;
        if (cell.classList.contains("history-cell-file")) continue;
        if (cell.scrollWidth > cell.clientWidth + 1) {
          found.push(
            `cut cell "${cell.className}": scroll=${cell.scrollWidth} client=${cell.clientWidth} text="${cell.textContent?.trim().slice(0, 60)}"`,
          );
        }
      }
      const fileCell = row.querySelector(".history-cell-file");
      if (fileCell && visible(fileCell) && window.innerWidth >= 1000) {
        const fr = fileCell.getBoundingClientRect();
        if (fr.width < 280 - 0.5) {
          found.push(
            `file name column width ${fr.width.toFixed(1)} < 280 in ${window.innerWidth}px window`,
          );
        }
      }
      const controls = Array.from(
        row.querySelectorAll("button, a[href], input, select, textarea"),
      ).filter(visible);
      const labels = Array.from(row.querySelectorAll("*")).filter((el) => {
        if (el.children.length > 0) return false;
        if (el.closest("button, a[href], input, select, textarea")) return false;
        if (el.closest(".sr-only")) return false;
        if (el.classList.contains("history-file-name")) return false;
        if ((el.textContent ?? "").trim().length === 0) return false;
        return visible(el);
      });
      for (const label of labels) {
        const l = label.getBoundingClientRect();
        if (label.scrollWidth > label.clientWidth + 1) {
          found.push(
            `cut label "${label.textContent?.trim().slice(0, 60)}": scroll=${label.scrollWidth} client=${label.clientWidth}`,
          );
        }
        for (const control of controls) {
          const c = control.getBoundingClientRect();
          const ox = Math.min(l.right, c.right) - Math.max(l.left, c.left);
          const oy = Math.min(l.bottom, c.bottom) - Math.max(l.top, c.top);
          if (ox > 0.5 && oy > 0.5) {
            found.push(
              `label "${label.textContent?.trim().slice(0, 60)}" overlaps control "${(control.textContent ?? control.getAttribute("aria-label") ?? "").trim().slice(0, 60)}"`,
            );
          }
        }
      }
    }
    return found;
  });
  if (issues.length > 0) {
    throw new Error(
      `History heading/cell check failed for ${tag}: ${issues.join("; ")}`,
    );
  }
  await assertHistoryViewportFit(browser, tag);
}

async function assertHistoryViewportFit(browser, tag, requireScrollbar = false) {
  const issues = await browser.execute((needScrollbar) => {
    const found = [];
    const viewport = document.querySelector(".history-grid-viewport");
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
    const gridHeader = document.querySelector(".history-grid-header");
    const headerShown = (() => {
      if (!gridHeader) return false;
      const style = getComputedStyle(gridHeader);
      if (style.display === "none" || style.visibility === "hidden") return false;
      const hr = gridHeader.getBoundingClientRect();
      return hr.width > 1 && hr.height > 1;
    })();
    if (gridHeader && headerShown) {
      if (gridHeader.scrollWidth > gridHeader.clientWidth + 1) {
        found.push(
          `grid header scrollWidth ${gridHeader.scrollWidth} > clientWidth ${gridHeader.clientWidth}`,
        );
      }
      const hr = gridHeader.getBoundingClientRect();
      if (hr.right > clientRight + 0.5 || hr.left < clientLeft - 0.5) {
        found.push(
          `grid header spans ${hr.left.toFixed(1)}..${hr.right.toFixed(1)}, client area is ${clientLeft.toFixed(1)}..${clientRight.toFixed(1)}`,
        );
      }
    }
    const check = (el, kind) => {
      if (!visible(el)) return;
      const r = el.getBoundingClientRect();
      if (r.right > clientRight + 0.5) {
        found.push(
          `${kind} "${(el.textContent ?? "").trim().slice(0, 40)}" right ${r.right.toFixed(1)} > client right ${clientRight.toFixed(1)} (scrollbar ${scrollbar})`,
        );
      }
      if (r.left < clientLeft - 0.5) {
        found.push(
          `${kind} "${(el.textContent ?? "").trim().slice(0, 40)}" left ${r.left.toFixed(1)} < client left ${clientLeft.toFixed(1)}`,
        );
      }
    };
    if (headerShown) {
      for (const heading of document.querySelectorAll(".history-col-header")) {
        check(heading, "heading");
      }
    }
    for (const row of document.querySelectorAll(".history-row")) {
      check(row, "row");
      for (const cell of row.querySelectorAll(".history-cell")) {
        check(cell, "cell");
      }
    }
    return found;
  }, requireScrollbar);
  if (issues.length > 0) {
    throw new Error(
      `History viewport fit check failed for ${tag}: ${issues.join("; ")}`,
    );
  }
}

async function assertHistoryStackedContent(browser, tag, expectedMode) {
  const result = await browser.execute((mode) => {
    const issues = [];
    const wrap = document.querySelector(".history-table-wrap");
    if (!wrap) {
      // Empty and error states have no table.
      return issues;
    }
    const classList = [...wrap.classList];
    const isTiny = classList.includes("history-layout-tiny");
    const isCompact = classList.includes("history-layout-compact");
    const isStacked = classList.includes("history-layout-stacked");
    const isWide = classList.includes("history-layout-wide");
    const wrapWidth = wrap.clientWidth;
    const widthMode =
      wrapWidth <= 480
        ? "tiny"
        : wrapWidth <= 828
          ? "compact"
          : wrapWidth < 970
            ? "stacked"
            : "wide";
    const actualMode = isTiny
      ? "tiny"
      : isCompact
        ? "compact"
        : isStacked
          ? "stacked"
          : isWide
            ? "wide"
            : "none";
    if (actualMode !== widthMode) {
      issues.push(
        `layout ${actualMode} does not match wrap width ${wrapWidth} (${widthMode})`,
      );
    }
    if (mode === "stacked" && widthMode !== "compact" && widthMode !== "tiny" && !isStacked) {
      issues.push(`expected stacked layout, got ${classList.join(" ")}`);
    }
    if (mode === "wide" && !isWide) {
      issues.push(`expected wide layout, got ${classList.join(" ")}`);
    }
    const headerShown = (() => {
      const header = document.querySelector(".history-grid-header");
      if (!header) return false;
      const style = getComputedStyle(header);
      if (style.display === "none" || style.visibility === "hidden") return false;
      const r = header.getBoundingClientRect();
      return r.width > 1 && r.height > 1;
    })();
    const headers = headerShown
      ? Array.from(document.querySelectorAll(".history-col-header")).map((h) =>
          (h.textContent ?? "").trim(),
        )
      : [];
    if (isStacked) {
      if (headers.includes("Format") || headers.includes("Device")) {
        issues.push(`Format or Device heading still present: ${headers.join(",")}`);
      }
      if (
        headers.length !== 5 ||
        headers.join(",") !== "Date,File,Verdict,Result,Compare"
      ) {
        issues.push(`unexpected stacked headings: ${headers.join(",")}`);
      }
    }
    if (isWide) {
      for (const name of ["Date", "File", "Verdict", "Format", "Device", "Result", "Compare"]) {
        if (!headers.includes(name)) {
          issues.push(`missing wide heading ${name}: ${headers.join(",")}`);
        }
      }
      const formatSample = document.querySelector(".history-cell-format");
      if (formatSample) {
        const style = getComputedStyle(formatSample);
        const canvas = document.createElement("canvas");
        const ctx = canvas.getContext("2d");
        if (ctx) {
          ctx.font = `${style.fontWeight} ${style.fontSize} ${style.fontFamily}`;
          const needed = ctx.measureText("Ogg 500").width;
          const have = formatSample.getBoundingClientRect().width;
          if (have + 0.5 < needed) {
            issues.push(
              `Format column ${have.toFixed(1)}px cannot hold Ogg 500 (${needed.toFixed(1)}px)`,
            );
          }
        }
      }
    }
    if (isStacked) {
      const fileSample = document.querySelector(".history-cell-file");
      if (fileSample) {
        const metaSample = document.querySelector(".history-file-meta");
        const style = metaSample
          ? getComputedStyle(metaSample)
          : getComputedStyle(fileSample);
        const canvas = document.createElement("canvas");
        const ctx = canvas.getContext("2d");
        if (ctx) {
          ctx.font = `${style.fontWeight} ${style.fontSize} ${style.fontFamily}`;
          const needed = ctx.measureText("Ogg 500 · GPU").width;
          const have = fileSample.getBoundingClientRect().width;
          if (have + 0.5 < needed) {
            issues.push(
              `Stacked file column ${have.toFixed(1)}px cannot hold Ogg 500 · GPU (${needed.toFixed(1)}px)`,
            );
          }
        }
      }
    }
    const rows = Array.from(document.querySelectorAll(".history-row"));
    if (rows.length > 0) {
      const heights = rows.map((row) => row.getBoundingClientRect().height);
      if (Math.max(...heights) - Math.min(...heights) > 1) {
        issues.push(
          `row heights differ: ${Math.min(...heights).toFixed(1)}..${Math.max(...heights).toFixed(1)}`,
        );
      }
      if (isStacked && Math.abs(heights[0] - 52) > 1) {
        issues.push(`stacked row height ${heights[0]} is not 52`);
      }
      if (isWide && Math.abs(heights[0] - 36) > 1) {
        issues.push(`wide row height ${heights[0]} is not 36`);
      }
    }
    for (const row of rows) {
      const id = row.getAttribute("data-history-id");
      const dateText =
        row.querySelector(".history-cell-date")?.textContent?.trim() ?? "";
      if (!/^\d{4}-\d{2}-\d{2} \d{2}:\d{2}$/.test(dateText)) {
        issues.push(`row ${id} date missing or malformed: "${dateText}"`);
      }
      const meta = row.querySelector(".history-file-meta");
      const formatCell = row.querySelector(".history-cell-format");
      const deviceCell = row.querySelector(".history-cell-device");
      if (isStacked) {
        if (formatCell || deviceCell) {
          issues.push(`row ${id} still renders separate Format or Device cells`);
        }
        if (meta) {
          const text = (meta.textContent ?? "").trim();
          if (!text) issues.push(`row ${id} has an empty second line`);
          if (text.includes("No format") || text.includes("No device")) {
            issues.push(`row ${id} second line carries a hidden No-format or No-device label`);
          }
          const labels = Array.from(meta.querySelectorAll(".sr-only")).map((el) =>
            (el.textContent ?? "").trim(),
          );
          const valueSpans = Array.from(meta.children).filter(
            (el) =>
              !el.classList.contains("sr-only") &&
              el.getAttribute("aria-hidden") !== "true",
          );
          const separators = Array.from(meta.children).filter(
            (el) => el.getAttribute("aria-hidden") === "true",
          );
          if (labels.length !== valueSpans.length) {
            issues.push(
              `row ${id} value names ${labels.length} do not match values ${valueSpans.length}`,
            );
          }
          if (labels.length === 2) {
            if (labels[0] !== "Format" || labels[1] !== "Device") {
              issues.push(`row ${id} second line labels: ${labels.join(",")}`);
            }
            if (separators.length !== 1) {
              issues.push(`row ${id} needs one separator, got ${separators.length}`);
            }
          }
          if (labels.length === 1) {
            if (!["Format", "Device"].includes(labels[0])) {
              issues.push(`row ${id} single second-line label is ${labels[0]}`);
            }
            if (separators.length !== 0) {
              issues.push(`row ${id} has a separator for one value`);
            }
          }
          for (const span of valueSpans) {
            const value = (span.textContent ?? "").trim();
            if (!value) issues.push(`row ${id} second line has an empty value`);
            if (value === "-" || value === "—") {
              issues.push(`row ${id} second line shows a dash for a missing value`);
            }
          }
        } else {
          const fileCellText =
            row.querySelector(".history-cell-file")?.textContent ?? "";
          if (
            fileCellText.includes("No format") ||
            fileCellText.includes("No device") ||
            fileCellText.includes("·")
          ) {
            issues.push(`row ${id} without values still says something in its second line`);
          }
        }
      } else if (isWide) {
        if (meta) {
          issues.push(`row ${id} has stacked second line in the wide table`);
        }
        if (!formatCell || !deviceCell) {
          issues.push(`row ${id} is missing Format or Device cell in the wide table`);
        }
      }
    }
    return issues;
  }, expectedMode);
  if (result.length > 0) {
    throw new Error(
      `History stacked content check failed for ${tag}: ${result.join("; ")}`,
    );
  }
}

async function assertRowLayout(browser, tag, expectedCount) {
  const result = await browser.execute((expected) => {
    const rowEls = Array.from(document.querySelectorAll("[data-history-id]"));
    const rows = rowEls.map((el) => {
      const r = el.getBoundingClientRect();
      return {
        id: el.getAttribute("data-history-id"),
        top: r.top,
        bottom: r.bottom,
        left: r.left,
        right: r.right,
        height: r.height,
        width: r.width,
        el,
      };
    });
    rows.sort((a, b) => a.top - b.top);
    const issues = [];
    if (expected !== null && rows.length !== expected) {
      issues.push(`expected ${expected} rows, got ${rows.length}`);
    }
    if (rows.length > 0) {
      const heights = rows.map((r) => r.height);
      const minH = Math.min(...heights);
      const maxH = Math.max(...heights);
      if (maxH - minH > 1) {
        issues.push(`non-uniform row heights: min=${minH.toFixed(1)} max=${maxH.toFixed(1)}`);
      }
      for (let i = 1; i < rows.length; i++) {
        const prev = rows[i - 1];
        const curr = rows[i];
        if (prev.bottom > curr.top + 0.5) {
          issues.push(`row overlap: id=${prev.id} bottom=${prev.bottom.toFixed(1)} > id=${curr.id} top=${curr.top.toFixed(1)}`);
        }
        if (curr.top - prev.bottom > 1.5) {
          issues.push(`row gap: id=${prev.id} bottom=${prev.bottom.toFixed(1)} to id=${curr.id} top=${curr.top.toFixed(1)}`);
        }
      }
      for (const row of rows) {
        const checkSelectors = [
          ".history-cell-date",
          ".history-cell-verdict",
          ".history-cell-format",
          ".history-cell-device",
          ".history-cell-result",
          ".history-cell-compare",
          ".history-compare-reason",
          ".history-compare-btn",
          ".history-state-text",
        ];
        for (const sel of checkSelectors) {
          for (const cell of Array.from(row.el.querySelectorAll(sel))) {
            const cr = cell.getBoundingClientRect();
            const isSrOnlyCompact =
              cell.classList.contains("history-cell-empty") &&
              getComputedStyle(cell).position === "absolute" &&
              cr.width <= 1;
            if (isSrOnlyCompact) continue;
            if (cell.scrollWidth > cell.clientWidth + 1) {
              issues.push(`cut text horizontally in row ${row.id} ${sel}: scroll=${cell.scrollWidth} client=${cell.clientWidth} text="${cell.textContent?.trim()}"`);
            }
            if (cr.top < row.top - 1 || cr.bottom > row.bottom + 1 || cr.left < row.left - 1 || cr.right > row.right + 1) {
              issues.push(`clipped cell in row ${row.id} ${sel}: cell=[${cr.left.toFixed(1)},${cr.top.toFixed(1)},${cr.right.toFixed(1)},${cr.bottom.toFixed(1)}] row=[${row.left.toFixed(1)},${row.top.toFixed(1)},${row.right.toFixed(1)},${row.bottom.toFixed(1)}]`);
            }
          }
        }
        const fileCell = row.el.querySelector(".history-cell-file");
        if (fileCell) {
          const fr = fileCell.getBoundingClientRect();
          if (fr.top < row.top - 1 || fr.bottom > row.bottom + 1 || fr.left < row.left - 1 || fr.right > row.right + 1) {
            issues.push(`clipped file cell in row ${row.id}: cell=[${fr.left.toFixed(1)},${fr.top.toFixed(1)},${fr.right.toFixed(1)},${fr.bottom.toFixed(1)}] row=[${row.left.toFixed(1)},${row.top.toFixed(1)},${row.right.toFixed(1)},${row.bottom.toFixed(1)}]`);
          }
        }
      }
    }
    return {
      count: rows.length,
      heights: rows.map((r) => Number(r.height.toFixed(1))),
      tops: rows.map((r) => Number(r.top.toFixed(1))),
      issues,
    };
  }, expectedCount);
  if (result.issues.length > 0) {
    throw new Error(`Row layout check failed for ${tag}: ${result.issues.join("; ")}`);
  }
  return result;
}

async function captureMatrix(browser, label, measurements, options = {}) {
  const { expectedRows = null } = options;
  for (const theme of ["light", "dark"]) {
    const ok = await setEmulatedMedia(browser, [
      { name: "prefers-color-scheme", value: theme },
      { name: "forced-colors", value: "none" },
    ]);
    if (!ok) throw new Error(`Failed to set color scheme ${theme}`);
    for (const size of SIZES) {
      await browser.setWindowSize(size.width, size.height);
      await sleep(300);
      const layout = await browser.execute(() => ({
        scrollWidth: document.documentElement.scrollWidth,
        clientWidth: document.documentElement.clientWidth,
        scrollHeight: document.documentElement.scrollHeight,
        clientHeight: document.documentElement.clientHeight,
        virtualRows: document.querySelectorAll("[data-history-id]").length,
      }));
      if (layout.scrollWidth > layout.clientWidth) {
        throw new Error(
          `Horizontal overflow in history-PH-${label}-${theme}-${size.name}: ${layout.scrollWidth} > ${layout.clientWidth}`,
        );
      }
      if (layout.scrollHeight > layout.clientHeight) {
        throw new Error(
          `Document scrolls in history-PH-${label}-${theme}-${size.name}: ${layout.scrollHeight} > ${layout.clientHeight}`,
        );
      }
      let rowCheck = null;
      if (expectedRows !== null) {
        rowCheck = await assertRowLayout(
          browser,
          `history-PH-${label}-${theme}-${size.name}`,
          expectedRows,
        );
      }
      await assertHistoryTextClear(
        browser,
        `history-PH-${label}-${theme}-${size.name}`,
      );
      await assertHistoryStackedContent(
        browser,
        `history-PH-${label}-${theme}-${size.name}`,
        size.name === "1100x720" ? "stacked" : null,
      );
      const file = join(SHOT_DIR, `history-PH-${label}-${theme}-${size.name}.png`);
      await browser.saveScreenshot(file);
      measurements.screenshots.push({ label, theme, size: size.name, layout, rowCheck, file });
    }
  }
  await setEmulatedMedia(browser, [
    { name: "prefers-color-scheme", value: "light" },
    { name: "forced-colors", value: "none" },
  ]);
}

function seedDb(dbPath, mode, existingInput, existingOutput, restoredInput = existingInput, restoredOutput = existingOutput) {
  const script = `
import hashlib, sqlite3, sys
conn = sqlite3.connect(sys.argv[1])
cur = conn.cursor()
cur.execute("DELETE FROM history")
mode = sys.argv[2]
in_ok = sys.argv[3]
out_ok = sys.argv[4]
restored_in = sys.argv[5]
restored_out = sys.argv[6]
with open(restored_in, "rb") as f:
    real_sha = hashlib.sha256(f.read()).hexdigest()
sha_a = "a" * 64
sha_b = "b" * 64
prov = "melomae=0.1.0 model=apollo sha256=deadbeef0123456789abcdef device=gpu chunk=20s"
if mode == "mixed":
    long_in = r"D:\\Music\\Very Long Folder Name\\01 - An Extremely Long Track Title With Extra Words To Test Truncation And Wrapping Without Overflow.mp3"
    long_out = r"D:\\Output\\Very Long Folder Name\\01 - An Extremely Long Track Title With Extra Words To Test Truncation And Wrapping Without Overflow.flac"
    # Insert oldest-first with explicit ids so id DESC matches recorded_at DESC (newest on top).
    rows = [
        (1, r"D:\\Music\\Corrupt Track.mp3", None, None, "unreadable", None, None, "failed", 1767190100, 0, None),
        (2, r"D:\\Music\\Already Full.flac", sha_b, None, "lossless", None, None, "skipped", 1767190200, 0, None),
        (3, in_ok, sha_a, out_ok, "suspect-lossless", None, "melomae=0.1.0 model=none", "restored", 1767190300, 0, None),
        (4, long_in, sha_b, long_out, "low-benefit", "chunk 20s: reserve 1 bytes, predicted inference peak 2 bytes", prov.replace("gpu", "cpu"), "restored", 1767190400, 1, "cpu"),
        (5, restored_in, real_sha, restored_out, "restore", "chunk 20s: reserve 1 bytes, predicted video memory peak 2 bytes", prov, "restored", 1767190500, 1, "gpu"),
    ]
    cur.executemany(
        "INSERT INTO history (id, input_path, input_sha256, output_path, verdict, settings, provenance, result, recorded_at, restore_ran, device) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        rows,
    )
elif mode == "1000":
    rows = []
    for i in range(1, 1001):
        res = "restored" if i % 10 != 0 else "skipped"
        if res == "skipped":
            dev = None
            ran = 0
            out_p = None
        else:
            dev = ["gpu", "cpu", None][i % 3]
            ran = 1 if dev is not None else 0
            ext = ["flac", "wav", "opus"][i % 3]
            out_p = f"D:\\\\Output\\\\song-{i:04d}.{ext}"
        ver = ["restore", "low-benefit", "suspect-lossless", "lossless", "unreadable"][i % 5]
        rows.append((i, f"D:\\\\Music\\\\song-{i:04d}.mp3", sha_a, out_p, ver, "chunk 20s", prov, res, 1767000000 + i * 25000, ran, dev))
    cur.executemany(
        "INSERT INTO history (id, input_path, input_sha256, output_path, verdict, settings, provenance, result, recorded_at, restore_ran, device) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        rows,
    )
elif mode == "5000":
    rows = []
    for i in range(1, 5001):
        if i == 4700:
            rows.append((i, restored_in, real_sha, restored_out, "restore", "chunk 20s", prov, "restored", 1767100000 + i, 1, "gpu"))
            continue
        dev = "gpu" if i % 3 == 0 else ("cpu" if i % 3 == 1 else None)
        ran = 1 if dev is not None else 0
        res = "restored" if i % 10 != 0 else "skipped"
        ver = ["restore", "low-benefit", "suspect-lossless", "lossless", "unreadable"][i % 5]
        ext = ["flac", "wav", "opus"][i % 3]
        out_p = f"D:\\\\Output\\\\track-{i:04d}.{ext}" if res == "restored" else None
        rows.append((i, f"D:\\\\Music\\\\track-{i:04d}.mp3", sha_a, out_p, ver, "chunk 20s", prov, res, 1767100000 + i, ran, dev))
    cur.executemany(
        "INSERT INTO history (id, input_path, input_sha256, output_path, verdict, settings, provenance, result, recorded_at, restore_ran, device) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        rows,
    )
elif mode == "50000":
    rows = []
    for i in range(1, 50001):
        dev = "gpu" if i % 3 == 0 else ("cpu" if i % 3 == 1 else None)
        ran = 1 if dev is not None else 0
        res = "restored" if i % 10 != 0 else "skipped"
        ver = ["restore", "low-benefit", "suspect-lossless", "lossless", "unreadable"][i % 5]
        ext = ["flac", "wav", "opus"][i % 3]
        out_p = f"D:\\\\Output\\\\track-{i:05d}.{ext}" if res == "restored" else None
        rows.append((i, f"D:\\\\Music\\\\track-{i:05d}.mp3", sha_a, out_p, ver, "chunk 20s", prov, res, 1767000000 + i, ran, dev))
    cur.executemany(
        "INSERT INTO history (id, input_path, input_sha256, output_path, verdict, settings, provenance, result, recorded_at, restore_ran, device) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        rows,
    )
conn.commit()
conn.close()
`;
  const res = spawnSync("python", ["-c", script, dbPath, mode, existingInput, existingOutput, restoredInput, restoredOutput], {
    encoding: "utf8",
    windowsHide: true,
  });
  if (res.status !== 0) {
    throw new Error(`seedDb(${mode}) failed: ${res.stderr}`);
  }
}

function spawnDriver() {
  driverPort = BASE_DRIVER_PORT + driverLaunchCount * 2;
  nativePort = BASE_NATIVE_PORT + driverLaunchCount * 2;
  driverLaunchCount += 1;
  return spawn(
    TAURI_DRIVER,
    [
      "--port",
      String(driverPort),
      "--native-port",
      String(nativePort),
      "--native-driver",
      NATIVE_DRIVER,
    ],
    { stdio: ["ignore", "pipe", "pipe"], windowsHide: true },
  );
}

async function startSession() {
  return remote({
    hostname: HOST,
    port: driverPort,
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
  mkdirSync(inDir, { recursive: true });
  mkdirSync(outDir, { recursive: true });

  const silentInput = join(inDir, "silent-probe.wav");
  writeSilentWav(silentInput, 1.0);

  const measurements = {
    appBinary: APP_BINARY,
    e2eDataDir: E2E_DATA_DIR,
    liveArrivalTest: null,
    filterTest: null,
    detailAndCopyTest: null,
    virtual5000RowsRendered: null,
    virtual5000KeyboardNav: null,
    screenshots: [],
  };

  let driver = spawnDriver();
  let browser = null;
  let driverStderr = "";
  let runError = null;
  driver.stderr.on("data", (chunk) => {
    driverStderr += chunk.toString();
  });

  try {
    await waitForDriver(`http://${HOST}:${driverPort}`);
    browser = await startSession();
    const dbPath = join(E2E_DATA_DIR, "melomae.db");
    await waitForFile(dbPath);
    await markSetupComplete(browser);

    // 1. Empty state + Open Restore link + matrix screenshots.
    await navToHistory(browser);
    const emptyText = await browser.$(".history-empty").getText();
    if (!emptyText.includes("No restores yet.")) {
      throw new Error(`Expected empty status line, got: ${emptyText}`);
    }
    await captureMatrix(browser, "empty", measurements);
    const openRestoreBtn = await browser.$("//button[normalize-space(.)='Open Restore']");
    await openRestoreBtn.click();
    await browser.waitUntil(
      async () => (await browser.$("#heading-restore")).isDisplayed(),
      { timeout: 10000 },
    );

    // 2. Real encode-only job runs via the UI -> row appears in History without restart.
    await browser.execute(
      async (folder, rootDir) => {
        const invoke = window.__TAURI_INTERNALS__.invoke;
        await invoke("set_settings", {
          patch: { outputFolder: folder, outputFormat: "opus", restoreDefault: false },
        });
        await new Promise((resolveDone, rejectDone) => {
          const scanCb = window.__TAURI_INTERNALS__.transformCallback((raw) => {
            const event = raw && typeof raw === "object" && "message" in raw ? raw.message : raw;
            if (event?.payload?.kind === "scanFinished") resolveDone();
            else if (event?.payload?.kind === "failed") rejectDone(new Error(JSON.stringify(event.payload.error)));
          });
          invoke("start_scan", { roots: [rootDir], onEvent: `__CHANNEL__:${scanCb}` }).catch(rejectDone);
        });
      },
      outDir,
      inDir,
    );
    await browser.refresh();
    await browser.waitUntil(
      async () => (await browser.$$("nav[aria-label='Primary'] button")).length === 4,
      { timeout: 15000 },
    );
    await browser.waitUntil(
      async () =>
        (await browser.execute(() => document.body.textContent ?? "")).includes("silent-probe.wav"),
      { timeout: 10000 },
    );
    // Select silent WAV (silent files may default to unchecked full-bandwidth verdict).
    const selectAllBox = await browser.$("input[aria-label='Select visible files']");
    if (!(await selectAllBox.isSelected())) {
      await selectAllBox.click();
    }
    const startBtn = await browser.$(".restore-start-group button.btn-primary");
    await startBtn.waitForEnabled({ timeout: 10000 });
    await startBtn.click();
    await navToHistory(browser);

    await browser.waitUntil(
      async () => {
        const text = await browser.execute(
          () => document.querySelector(".history-screen")?.textContent ?? "",
        );
        return text.includes("silent-probe.wav") && text.includes("Encoded only");
      },
      { timeout: 25000, timeoutMsg: "Finished encode-only job did not appear in History without restart" },
    );
    const outFiles = listFilesRecursive(outDir);
    if (outFiles.length !== 1) {
      throw new Error(`Expected 1 silent Opus output file, got ${outFiles.length}`);
    }
    const liveRowCheck = await browser.execute(() => {
      const btn = document.querySelector("button[data-compare-btn='true']");
      const reason = document.querySelector(".history-compare-reason");
      return {
        hasListButton: btn !== null,
        reasonText: reason?.textContent?.trim() ?? null,
        hasNoDeviceSr: document.body.textContent?.includes("No device") ?? false,
      };
    });
    if (liveRowCheck.hasListButton || liveRowCheck.reasonText !== "Encoded only") {
      throw new Error(`Unexpected encode-only list Compare cell: ${JSON.stringify(liveRowCheck)}`);
    }
    const liveRow = (await browser.$$("[data-history-id]"))[0];
    await liveRow.click();
    const liveDetail = await browser.$(".history-detail-panel");
    await liveDetail.waitForDisplayed({ timeout: 5000 });
    const detailCompareCheck = await browser.execute(() => {
      const btn = document.querySelector(".history-detail-panel button.history-compare-btn");
      return {
        ariaDisabled: btn?.getAttribute("aria-disabled") ?? null,
        describedByText: btn?.getAttribute("aria-describedby")
          ? document.getElementById(btn.getAttribute("aria-describedby"))?.textContent ?? null
          : null,
      };
    });
    measurements.liveArrivalTest = { outFile: outFiles[0], liveRowCheck, detailCompareCheck };
    if (
      detailCompareCheck.ariaDisabled !== "true" ||
      !detailCompareCheck.describedByText?.includes("only converted")
    ) {
      throw new Error(`Unexpected encode-only detail Compare button: ${JSON.stringify(detailCompareCheck)}`);
    }
    await browser.keys(["Escape"]);
    await browser.waitUntil(
      async () => (await browser.$$(".history-detail-panel")).length === 0,
      { timeout: 5000 },
    );

    await browser.deleteSession();
    browser = null;
    await stopProcessTree(driver);
    driver = null;
    await sleep(400);

    // 3. Mixed rows (matrix, details side-by-side & overlay, copy confirmation, Esc focus return, filter, forced colors).
    const restoredInput = join(WORK_DIR, "Midnight Tape.wav");
    const restoredOutput = join(WORK_DIR, "Midnight Tape.restored.wav");
    writeSilentWav(restoredInput, 2.0);
    writeSilentWav(restoredOutput, 2.0);
    seedDb(dbPath, "mixed", silentInput, outFiles[0], restoredInput, restoredOutput);
    driver = spawnDriver();
    await waitForDriver(`http://${HOST}:${driverPort}`);
    browser = await startSession();
    await markSetupComplete(browser);
    await navToHistory(browser);
    await browser.waitUntil(
      async () => (await browser.$$("[data-history-id]")).length === 5,
      { timeout: 10000 },
    );
    const mixedHeader = await browser.execute(
      () => document.querySelector(".history-header")?.textContent ?? "",
    );
    if (!mixedHeader.includes("5 songs")) {
      throw new Error(`Expected '5 songs' in header, got: ${mixedHeader}`);
    }
    const filterMeta = await browser.execute(() => {
      const label = document.querySelector("label[for='history-filter']");
      const input = document.querySelector("#history-filter");
      return {
        label: label?.textContent?.trim() ?? null,
        type: input?.getAttribute("type") ?? null,
      };
    });
    if (filterMeta.label !== "Find" || filterMeta.type !== "search") {
      throw new Error(`Unexpected filter field metadata: ${JSON.stringify(filterMeta)}`);
    }
    measurements.columnWidthsAfter = {};
    for (const w of [1100, 1280]) {
      await browser.setWindowSize(w, 720);
      await sleep(250);
      measurements.columnWidthsAfter[String(w)] = await browser.execute(() => {
        const row = document.querySelector("[data-history-id]");
        const q = (s) => Math.round((row.querySelector(s)?.getBoundingClientRect().width ?? 0) * 10) / 10;
        const emptyCount = document.querySelectorAll(".history-cell-empty").length;
        const emptyVisible = Array.from(document.querySelectorAll(".history-cell-empty")).every(
          (el) => el.getBoundingClientRect().width > 1 && el.textContent?.includes("-"),
        );
        return {
          winW: window.innerWidth,
          tableW: Math.round(document.querySelector(".history-table-wrap").getBoundingClientRect().width * 10) / 10,
          date: q(".history-cell-date"),
          file: q(".history-cell-file"),
          verdict: q(".history-cell-verdict"),
          format: q(".history-cell-format"),
          device: q(".history-cell-device"),
          result: q(".history-cell-result"),
          compare: q(".history-cell-compare"),
          listCompareButtons: document.querySelectorAll("button[data-compare-btn='true']").length,
          emptyCount,
          emptyVisible,
        };
      });
    }
    if (measurements.columnWidthsAfter["1100"].listCompareButtons !== 1) {
      throw new Error(`Expected exactly 1 Compare button in mixed list, got ${measurements.columnWidthsAfter["1100"].listCompareButtons}`);
    }
    if (measurements.columnWidthsAfter["1100"].emptyCount !== 0) {
      throw new Error(
        `Expected no format/device cells in stacked 1100 table, got ${measurements.columnWidthsAfter["1100"].emptyCount}`,
      );
    }
    if (measurements.columnWidthsAfter["1100"].file < 280) {
      throw new Error(
        `Expected at least 280px file name width at 1100, got ${measurements.columnWidthsAfter["1100"].file}`,
      );
    }
    if (!measurements.columnWidthsAfter["1280"].emptyVisible) {
      throw new Error("Expected '-' in wide table empty format/device cells at 1280");
    }
    await captureMatrix(browser, "mixed", measurements, { expectedRows: 5 });
    await setWideFont(browser, true);
    measurements.wideFontChecks = [];
    const wideSizes = [
      { name: "1100x720", width: 1100, height: 720, mode: "stacked" },
      { name: "1280x720", width: 1280, height: 720, mode: "wide" },
      ...SIZES.filter((s) => s.name !== "1100x720").map((s) => ({
        ...s,
        mode: null,
      })),
    ];
    for (const size of wideSizes) {
      await browser.setWindowSize(size.width, size.height);
      await sleep(250);
      await assertHistoryTextClear(
        browser,
        `history-PH-mixed-wide-${size.name}`,
      );
      await assertHistoryStackedContent(
        browser,
        `history-PH-mixed-wide-${size.name}`,
        size.mode,
      );
      if (size.mode === "stacked" || size.mode === "wide") {
        await assertRowLayout(
          browser,
          `history-PH-mixed-wide-${size.name}`,
          5,
        );
      }
      const file = join(SHOT_DIR, `history-PH-mixed-wide-light-${size.name}.png`);
      await browser.saveScreenshot(file);
      measurements.wideFontChecks.push({ size: size.name, file });
    }
    await setWideFont(browser, false);

    // Verify compact rows hide '-' visually while keeping sr-only labels.
    await browser.setWindowSize(800, 600);
    await sleep(250);
    const compactEmptyCheck = await browser.execute(() => {
      const empties = Array.from(document.querySelectorAll(".history-cell-empty"));
      return {
        count: empties.length,
        allVisuallyHidden: empties.every((el) => el.getBoundingClientRect().width <= 1),
        allHaveSrText: empties.every((el) => (el.querySelector(".sr-only")?.textContent?.trim().length ?? 0) > 0),
      };
    });
    measurements.compactEmptyCheck = compactEmptyCheck;
    if (compactEmptyCheck.count === 0 || !compactEmptyCheck.allVisuallyHidden || !compactEmptyCheck.allHaveSrText) {
      throw new Error(`Compact empty cell check failed: ${JSON.stringify(compactEmptyCheck)}`);
    }

    // F8: width sweep (coarse by default; full 640..1300 step 10 when HISTORY_FULL_WIDTH_SWEEP=1).
    const fullSweep = process.env.HISTORY_FULL_WIDTH_SWEEP === "1";
    const sweepWidths = fullSweep
      ? Array.from({ length: 67 }, (_, i) => 640 + i * 10)
      : [640, 760, 800, 900, 960, 990, 1000, 1020, 1060, 1100, 1200, 1300];
    const sweepFailures = [];
    const sweepMode = async (stateLabel) => {
      for (const w of sweepWidths) {
        await browser.setWindowSize(w, 720);
        await sleep(fullSweep ? 80 : 140);
        const hOverflow = await browser.execute(() => ({
          scrollWidth: document.documentElement.scrollWidth,
          clientWidth: document.documentElement.clientWidth,
        }));
        if (hOverflow.scrollWidth > hOverflow.clientWidth) {
          sweepFailures.push(`${stateLabel} w=${w}: page overflow ${hOverflow.scrollWidth} > ${hOverflow.clientWidth}`);
        }
        try {
          await assertRowLayout(browser, `sweep-${stateLabel}-w${w}`, 5);
        } catch (err) {
          sweepFailures.push(`${stateLabel} w=${w}: ${err.message}`);
        }
      }
    };
    await sweepMode("closed");
    const firstForSweep = (await browser.$$("[data-history-id]"))[0];
    await browser.setWindowSize(1100, 720);
    await sleep(150);
    await firstForSweep.click();
    await (await browser.$(".history-detail-panel")).waitForDisplayed({ timeout: 5000 });
    await sweepMode("open");
    await browser.setWindowSize(1100, 720);
    await sleep(150);
    await browser.keys(["Escape"]);
    await browser.waitUntil(
      async () => (await browser.$$(".history-detail-panel")).length === 0,
      { timeout: 5000 },
    );
    measurements.widthSweep = {
      fullSweep,
      widthsChecked: sweepWidths.length,
      failures: sweepFailures,
    };
    if (sweepFailures.length > 0) {
      throw new Error(`F8 width sweep failed (${sweepFailures.length}): ${sweepFailures.slice(0, 5).join(" | ")}`);
    }

    // F6 & F7: Space opens details, and at 800x600 overlay makes table inert + moves focus into details.
    await browser.setWindowSize(800, 600);
    await sleep(200);
    const spaceRow = (await browser.$$("[data-history-id]"))[0];
    const spaceRowId = await spaceRow.getAttribute("data-history-id");
    await browser.execute((el) => el.focus(), spaceRow);
    await browser.keys([" "]);
    await (await browser.$(".history-detail-panel")).waitForDisplayed({ timeout: 5000 });
    const overlayCheck = await browser.execute(() => {
      const wrap = document.querySelector(".history-table-wrap");
      const panel = document.querySelector(".history-detail-panel");
      return {
        tableInert: wrap?.hasAttribute("inert") ?? false,
        focusInPanel: panel?.contains(document.activeElement) ?? false,
      };
    });
    measurements.overlayA11yCheck = overlayCheck;
    if (!overlayCheck.tableInert || !overlayCheck.focusInPanel) {
      throw new Error(`F6/F7 overlay check failed: ${JSON.stringify(overlayCheck)}`);
    }
    await browser.keys(["Escape"]);
    await browser.waitUntil(
      async () => (await browser.$$(".history-detail-panel")).length === 0,
      { timeout: 5000 },
    );
    const returnedAfterOverlay = await browser.execute(() => ({
      tableInert: document.querySelector(".history-table-wrap")?.hasAttribute("inert") ?? false,
      activeId: document.activeElement?.getAttribute("data-history-id") ?? null,
    }));
    measurements.overlayA11yCheck.returned = returnedAfterOverlay;
    if (returnedAfterOverlay.tableInert || returnedAfterOverlay.activeId !== spaceRowId) {
      throw new Error(`F7 Escape return failed: ${JSON.stringify(returnedAfterOverlay)}`);
    }

    // Forced-colors check
    await browser.setWindowSize(1100, 720);
    await setEmulatedMedia(browser, [
      { name: "prefers-color-scheme", value: "light" },
      { name: "forced-colors", value: "active" },
    ]);
    await sleep(200);
    await assertRowLayout(browser, "history-PH-forced-colors-1100x720", 5);
    await browser.saveScreenshot(join(SHOT_DIR, "history-PH-forced-colors-1100x720.png"));
    await setEmulatedMedia(browser, [
      { name: "prefers-color-scheme", value: "light" },
      { name: "forced-colors", value: "none" },
    ]);

    // Open details on unavailable row (row 4: long name, Source missing) to inspect disabled Compare button + full reason.
    const unavailableRow = (await browser.$$("[data-history-id]"))[1];
    await unavailableRow.click();
    const unavailableDetail = await browser.$(".history-detail-panel");
    await unavailableDetail.waitForDisplayed({ timeout: 5000 });
    await captureMatrix(browser, "detail-blocked", measurements, { expectedRows: 5 });
    await browser.keys(["Escape"]);
    await browser.waitUntil(
      async () => (await browser.$$(".history-detail-panel")).length === 0,
      { timeout: 5000 },
    );

    // Open details on first row (Midnight Tape.wav) and capture side-by-side (1100x720) + overlay (800x600 & 400x300).
    const firstRow = (await browser.$$("[data-history-id]"))[0];
    const firstRowId = await firstRow.getAttribute("data-history-id");
    await firstRow.click();
    const detailPanel = await browser.$(".history-detail-panel");
    await detailPanel.waitForDisplayed({ timeout: 5000 });
    await captureMatrix(browser, "detail", measurements, { expectedRows: 5 });

    // Copy provenance & verify confirmation label.
    await browser.setWindowSize(1100, 720);
    await sleep(150);
    const copyBtn = await detailPanel.$(".history-copy-btn");
    await copyBtn.click();
    await browser.waitUntil(
      async () => (await copyBtn.getText()).trim() === "Copied",
      { timeout: 5000, timeoutMsg: "Copy button did not change label to 'Copied'" },
    );
    // Close details with Escape and confirm focus returned to row.
    await browser.keys(["Escape"]);
    await browser.waitUntil(
      async () => (await browser.$$(".history-detail-panel")).length === 0,
      { timeout: 5000 },
    );
    const focusedAfterEsc = await browser.execute(
      () => document.activeElement?.getAttribute("data-history-id") ?? null,
    );
    measurements.detailAndCopyTest = { firstRowId, focusedAfterEsc, copyConfirmed: true };
    if (focusedAfterEsc !== firstRowId) {
      throw new Error(`Expected focus to return to row ${firstRowId}, got ${focusedAfterEsc}`);
    }

    // Filtered History -> Compare -> reload on #/compare -> Back to History round-trip (F5).
    const filterInput = await browser.$("#history-filter");
    await filterInput.setValue("Midnight");
    await browser.waitUntil(
      async () =>
        (await browser.execute(() => document.querySelector(".history-header")?.textContent ?? "")).includes("1 of 5"),
      { timeout: 5000 },
    );
    const filteredCompareBtn = await browser.$("[data-compare-source='history:5']");
    await filteredCompareBtn.click();
    await browser.waitUntil(
      async () => (await browser.$("#heading-compare")).isDisplayed(),
      { timeout: 10000 },
    );
    await browser.waitUntil(
      async () => {
        const text = await browser.execute(
          () => document.querySelector(".compare-screen")?.textContent ?? "",
        );
        return (
          text.includes("Midnight Tape.wav") &&
          text.includes("WAV") &&
          text.includes("GPU") &&
          text.includes("Back to History") &&
          text.includes("Play")
        );
      },
      { timeout: 15000, timeoutMsg: "Compare player did not finish loading Midnight Tape.wav" },
    );
    await browser.saveScreenshot(join(SHOT_DIR, "history-PH-compare-filtered-light-1100x720.png"));
    // F5: full reload on #/compare must re-attach, keep History filter, and return focus to history:5.
    await browser.refresh();
    await browser.waitUntil(
      async () => (await browser.$("#heading-compare")).isDisplayed(),
      { timeout: 15000 },
    );
    await browser.waitUntil(
      async () => {
        const text = await browser.execute(
          () => document.querySelector(".compare-screen")?.textContent ?? "",
        );
        return text.includes("Midnight Tape.wav") && text.includes("Back to History");
      },
      { timeout: 15000, timeoutMsg: "Compare did not re-attach after reload" },
    );
    await browser.saveScreenshot(join(SHOT_DIR, "history-PH-compare-after-reload-light-1100x720.png"));
    const backFromFiltered = await browser.$("//button[contains(normalize-space(.), 'Back to History')]");
    await backFromFiltered.click();
    await browser.waitUntil(
      async () => (await browser.$("#heading-history")).isDisplayed(),
      { timeout: 10000 },
    );
    await browser.waitUntil(
      async () => (await browser.$$("[data-history-id]")).length > 0,
      { timeout: 10000, timeoutMsg: "History rows did not reload from sessionStorage" },
    );
    await browser.waitUntil(
      async () =>
        (await browser.execute(() => document.activeElement?.getAttribute("data-compare-source") ?? null)) === "history:5",
      { timeout: 5000, timeoutMsg: "Focus did not return to Midnight Tape Compare button after reload" },
    );
    const afterFilteredBack = await browser.execute(() => ({
      filterValue: document.querySelector("#history-filter")?.value ?? null,
      headerText: document.querySelector(".history-header")?.textContent ?? null,
      focusedSource: document.activeElement?.getAttribute("data-compare-source") ?? null,
      focusedRowId: document.activeElement?.getAttribute("data-history-id") ?? null,
      focusedId: document.activeElement?.id ?? null,
      reloadedOnCompare: true,
      compareReattached: true,
    }));
    measurements.compareFilteredRoundTrip = afterFilteredBack;
    if (
      afterFilteredBack.filterValue !== "Midnight" ||
      !afterFilteredBack.headerText?.includes("1 of 5") ||
      afterFilteredBack.focusedSource !== "history:5"
    ) {
      throw new Error(`Filtered return state lost after reload: ${JSON.stringify(afterFilteredBack)}`);
    }

    // Filter test: match + no match + clear.
    const filterInput2 = await browser.$("#history-filter");
    await filterInput2.setValue("Already");
    await browser.waitUntil(
      async () => {
        const text = await browser.execute(
          () => document.querySelector(".history-header")?.textContent ?? "",
        );
        return text.includes("1 of 5");
      },
      { timeout: 5000 },
    );
    await filterInput2.setValue("no-such-file-xyz");
    await browser.waitUntil(
      async () => {
        const text = await browser.execute(
          () => document.querySelector(".history-screen")?.textContent ?? "",
        );
        return text.includes("No matching files.") && text.includes("0 of 5");
      },
      { timeout: 5000 },
    );
    await captureMatrix(browser, "nomatch", measurements);
    const clearBtn = await browser.$("//button[normalize-space(.)='Clear filter']");
    await clearBtn.click();
    await browser.waitUntil(
      async () => (await browser.$$("[data-history-id]")).length === 5,
      { timeout: 5000 },
    );
    measurements.filterTest = { passed: true, filterMeta };

    await browser.deleteSession();
    browser = null;
    await stopProcessTree(driver);
    driver = null;
    await sleep(400);

    // 3c. 1,000-row stacked table at 1100x720 (SX3): height, scroll, dates, keyboard, names.
    seedDb(dbPath, "1000", silentInput, outFiles[0], restoredInput, restoredOutput);
    driver = spawnDriver();
    await waitForDriver(`http://${HOST}:${driverPort}`);
    browser = await startSession();
    await markSetupComplete(browser);
    await navToHistory(browser);
    await browser.setWindowSize(1100, 720);
    await browser.waitUntil(
      async () => (await browser.$$("[data-history-id]")).length > 0,
      { timeout: 10000 },
    );
    await sleep(250);
    const start1000 = Date.now();
    const initial1000 = await browser.execute(() => {
      const rows = [...document.querySelectorAll(".history-row")];
      const heights = rows.map((row) => row.getBoundingClientRect().height);
      const spacer = document.querySelector(".history-grid-spacer");
      const dates = [
        ...new Set(
          rows.map(
            (row) =>
              row.querySelector(".history-cell-date")?.textContent?.trim() ?? "",
          ),
        ),
      ];
      return {
        rendered: rows.length,
        minHeight: heights.length > 0 ? Math.min(...heights) : 0,
        maxHeight: heights.length > 0 ? Math.max(...heights) : 0,
        spacerHeight: spacer ? spacer.style.height : "",
        dates,
      };
    });
    if (initial1000.rendered === 0 || initial1000.rendered >= 60) {
      throw new Error(
        `Expected virtualized 1,000-row count in 1..59, got ${initial1000.rendered}`,
      );
    }
    if (
      Math.abs(initial1000.minHeight - initial1000.maxHeight) > 1 ||
      Math.abs(initial1000.minHeight - 52) > 1
    ) {
      throw new Error(
        `Expected uniform 52px stacked rows, got ${JSON.stringify(initial1000)}`,
      );
    }
    if (initial1000.spacerHeight !== "5200px") {
      throw new Error(
        `Expected first 100-row page spacer height 5200px, got ${initial1000.spacerHeight}`,
      );
    }
    if (initial1000.dates.length < 2) {
      throw new Error(
        `Expected rows across more than one date, got ${JSON.stringify(initial1000.dates)}`,
      );
    }
    await assertHistoryTextClear(browser, "history-PH-1000-stacked");
    await assertHistoryStackedContent(browser, "history-PH-1000-stacked", "stacked");
    await assertRowLayout(browser, "history-PH-1000-stacked", null);

    const activeRow1000 = await browser.$("[data-history-id][tabindex='0']");
    const startId1000 = await activeRow1000.getAttribute("data-history-id");
    await browser.execute((el) => el.focus(), activeRow1000);
    await browser.keys("ArrowDown");
    await sleep(120);
    const afterDown1000 = await browser.execute(
      () => document.activeElement?.getAttribute("data-history-id") ?? null,
    );
    await browser.keys("PageDown");
    await sleep(120);
    const afterPageDown1000 = await browser.execute(
      () => document.activeElement?.getAttribute("data-history-id") ?? null,
    );
    await browser.keys("PageUp");
    await sleep(120);
    const afterPageUp1000 = await browser.execute(
      () => document.activeElement?.getAttribute("data-history-id") ?? null,
    );
    if (
      afterDown1000 === startId1000 ||
      afterPageDown1000 === afterDown1000 ||
      afterPageUp1000 !== afterDown1000
    ) {
      throw new Error(
        `1,000-row keyboard navigation failed: start=${startId1000} down=${afterDown1000} pageDown=${afterPageDown1000} pageUp=${afterPageUp1000}`,
      );
    }

    // End loads every page and focuses oldest row id=1.
    await browser.keys("End");
    await browser.waitUntil(
      async () =>
        (await browser.execute(
          () => document.activeElement?.getAttribute("data-history-id") ?? null,
        )) === "1",
      { timeout: 30000, timeoutMsg: "End jump on 1,000 rows did not focus oldest row id=1" },
    );
    await sleep(350);
    const allLoaded1000 = await browser.execute(() => {
      const rows = [...document.querySelectorAll(".history-row")];
      const heights = rows.map((row) => row.getBoundingClientRect().height);
      const spacer = document.querySelector(".history-grid-spacer");
      return {
        rendered: rows.length,
        minHeight: heights.length > 0 ? Math.min(...heights) : 0,
        maxHeight: heights.length > 0 ? Math.max(...heights) : 0,
        spacerHeight: spacer ? spacer.style.height : "",
      };
    });
    if (allLoaded1000.spacerHeight !== "52000px") {
      throw new Error(
        `Expected 1,000-row spacer height 52000px after End, got ${allLoaded1000.spacerHeight}`,
      );
    }
    if (
      allLoaded1000.rendered === 0 ||
      allLoaded1000.rendered >= 60 ||
      Math.abs(allLoaded1000.minHeight - 52) > 1 ||
      Math.abs(allLoaded1000.maxHeight - 52) > 1
    ) {
      throw new Error(
        `Expected virtualized 52px rows at oldest end, got ${JSON.stringify(allLoaded1000)}`,
      );
    }
    await assertHistoryTextClear(browser, "history-PH-1000-end-stacked");
    await assertHistoryStackedContent(browser, "history-PH-1000-end-stacked", "stacked");

    await browser.execute(() => {
      const viewport = document.querySelector(".history-grid-viewport");
      if (viewport) {
        viewport.scrollTop = 500 * 52;
        viewport.dispatchEvent(new Event("scroll"));
      }
    });
    await sleep(350);
    const middle1000 = await browser.execute(() => {
      const viewport = document.querySelector(".history-grid-viewport");
      const rows = [...document.querySelectorAll(".history-row")];
      const ids = rows.map((row) => Number(row.getAttribute("data-history-id")));
      const heights = rows.map((row) => row.getBoundingClientRect().height);
      const dates = [
        ...new Set(
          rows.map(
            (row) =>
              row.querySelector(".history-cell-date")?.textContent?.trim() ?? "",
          ),
        ),
      ];
      return {
        scrollTop: viewport ? viewport.scrollTop : 0,
        renderedCount: ids.length,
        minId: ids.length > 0 ? Math.min(...ids) : 0,
        maxId: ids.length > 0 ? Math.max(...ids) : 0,
        minHeight: heights.length > 0 ? Math.min(...heights) : 0,
        maxHeight: heights.length > 0 ? Math.max(...heights) : 0,
        dates,
      };
    });
    await sleep(250);
    const middleStable1000 = await browser.execute(
      () => document.querySelector(".history-grid-viewport")?.scrollTop ?? 0,
    );
    if (Math.abs(middleStable1000 - middle1000.scrollTop) > 1) {
      throw new Error(
        `1,000-row scroll jumped: ${middle1000.scrollTop} -> ${middleStable1000}`,
      );
    }
    if (
      middle1000.renderedCount === 0 ||
      middle1000.renderedCount >= 60 ||
      middle1000.minId > 500 ||
      middle1000.maxId < 500 ||
      Math.abs(middle1000.minHeight - 52) > 1 ||
      Math.abs(middle1000.maxHeight - 52) > 1
    ) {
      throw new Error(
        `1,000-row middle scroll landed wrong: ${JSON.stringify(middle1000)}`,
      );
    }
    await assertHistoryTextClear(browser, "history-PH-1000-middle-stacked");
    await assertHistoryStackedContent(browser, "history-PH-1000-middle-stacked", "stacked");
    await browser.saveScreenshot(
      join(SHOT_DIR, "history-PH-1000-middle-stacked-light-1100x720.png"),
    );
    measurements.virtual1000 = {
      initial: initial1000,
      allLoaded: allLoaded1000,
      middle: middle1000,
      middleStable: middleStable1000,
      keyboard: {
        startId: startId1000,
        afterDown: afterDown1000,
        afterPageDown: afterPageDown1000,
        afterPageUp: afterPageUp1000,
      },
      elapsedMs: Date.now() - start1000,
    };
    measurements.longListViewportChecks = [];
    for (const wide of [false, true]) {
      await setWideFont(browser, wide);
      for (const size of SIZES) {
        await browser.setWindowSize(size.width, size.height);
        await sleep(250);
        const label = `history-PH-1000-${wide ? "wide" : "normal"}-${size.name}`;
        await assertHistoryViewportFit(browser, label, true);
        measurements.longListViewportChecks.push({
          size: size.name,
          font: wide ? "wide" : "normal",
        });
      }
    }
    await setWideFont(browser, false);
    await browser.deleteSession();
    browser = null;
    await stopProcessTree(driver);
    driver = null;
    await sleep(400);

    // 4. 5,000 rows virtualization + keyboard nav + Compare round-trip on far row id=4700.
    const farInput = join(WORK_DIR, "Midnight Far.wav");
    const farOutput = join(WORK_DIR, "Midnight Far.restored.wav");
    writeSilentWav(farInput, 2.0);
    writeSilentWav(farOutput, 2.0);
    seedDb(dbPath, "5000", silentInput, outFiles[0], farInput, farOutput);
    driver = spawnDriver();
    await waitForDriver(`http://${HOST}:${driverPort}`);
    browser = await startSession();
    await markSetupComplete(browser);
    await navToHistory(browser);
    await browser.setWindowSize(1100, 720);
    await browser.waitUntil(
      async () => (await browser.$$("[data-history-id]")).length > 0,
      { timeout: 10000 },
    );
    const rendered5000 = await browser.execute(
      () => document.querySelectorAll("[data-history-id]").length,
    );
    measurements.virtual5000RowsRendered = rendered5000;
    if (rendered5000 === 0 || rendered5000 >= 50) {
      throw new Error(`Expected virtualized 5,000-row count in 1..49, got ${rendered5000}`);
    }

    const activeRow = await browser.$("[data-history-id][tabindex='0']");
    const startId = await activeRow.getAttribute("data-history-id");
    await browser.execute((el) => el.focus(), activeRow);
    await browser.keys("ArrowDown");
    await sleep(100);
    const afterDown = await browser.execute(
      () => document.activeElement?.getAttribute("data-history-id") ?? null,
    );
    await browser.keys("PageDown");
    await sleep(100);
    const afterPageDown = await browser.execute(
      () => document.activeElement?.getAttribute("data-history-id") ?? null,
    );
    await browser.keys("PageUp");
    await sleep(100);
    const afterPageUp = await browser.execute(
      () => document.activeElement?.getAttribute("data-history-id") ?? null,
    );
    const end5kStart = Date.now();
    await browser.keys("End");
    await browser.waitUntil(
      async () =>
        (await browser.execute(
          () => document.activeElement?.getAttribute("data-history-id") ?? null,
        )) === "1",
      { timeout: 30000, timeoutMsg: "End jump on 5,000 rows did not focus oldest row id=1" },
    );
    const end5kMs = Date.now() - end5kStart;
    const afterEnd = await browser.execute(
      () => document.activeElement?.getAttribute("data-history-id") ?? null,
    );
    await browser.saveScreenshot(join(SHOT_DIR, "history-PH-5000-end-light-1100x720.png"));
    await browser.keys("Home");
    await browser.waitUntil(
      async () =>
        (await browser.execute(
          () => document.activeElement?.getAttribute("data-history-id") ?? null,
        )) === startId,
      { timeout: 10000 },
    );
    measurements.virtual5000KeyboardNav = {
      startId,
      afterDown,
      afterPageDown,
      afterPageUp,
      afterEnd,
      end5kMs,
    };
    if (afterDown === startId || afterPageDown === afterDown || afterEnd === startId) {
      throw new Error(
        `Keyboard nav failed on 5,000-row list: ${JSON.stringify(measurements.virtual5000KeyboardNav)}`,
      );
    }
    await browser.saveScreenshot(join(SHOT_DIR, "history-PH-5000-light-1100x720.png"));

    // Scroll far down (row 4700 = index 300, past 3 cursor pages) -> Compare -> Back to History.
    // The stacked 1100 table uses 52px rows; scroll the viewport within row 4700's band.
    await browser.execute(() => {
      const vp = document.querySelector(".history-grid-viewport");
      if (vp) {
        vp.scrollTop = 300 * 52 - 100;
        vp.dispatchEvent(new Event("scroll"));
      }
    });
    await browser.waitUntil(
      async () =>
        (await browser.execute(
          () => document.querySelector("[data-compare-source='history:4700']") !== null,
        )),
      { timeout: 10000, timeoutMsg: "Row 4700 did not render after scrolling to its band in 5,000 rows" },
    );
    await browser.execute(() => {
      const btn = document.querySelector("[data-compare-source='history:4700']");
      btn?.scrollIntoView({ block: "center" });
    });
    await sleep(150);
    const scrollTopBefore = await browser.execute(
      () => document.querySelector(".history-grid-viewport")?.scrollTop ?? 0,
    );
    await browser.saveScreenshot(join(SHOT_DIR, "history-PH-5000-far-light-1100x720.png"));
    const farCompareBtn = await browser.$("[data-compare-source='history:4700']");
    await farCompareBtn.click();
    await browser.waitUntil(
      async () => (await browser.$("#heading-compare")).isDisplayed(),
      { timeout: 10000 },
    );
    await browser.waitUntil(
      async () => {
        const text = await browser.execute(
          () => document.querySelector(".compare-screen")?.textContent ?? "",
        );
        return (
          text.includes("Midnight Far.wav") &&
          text.includes("WAV") &&
          text.includes("GPU") &&
          text.includes("Back to History") &&
          text.includes("Play")
        );
      },
      { timeout: 15000, timeoutMsg: "Compare player did not finish loading Midnight Far.wav" },
    );
    await captureMatrix(browser, "compare-far", measurements);
    await browser.setWindowSize(1100, 720);
    await sleep(250);
    const backFromFar = await browser.$("//button[contains(normalize-space(.), 'Back to History')]");
    await backFromFar.click();
    await browser.waitUntil(
      async () => (await browser.$("#heading-history")).isDisplayed(),
      { timeout: 10000 },
    );
    await browser.waitUntil(
      async () =>
        (await browser.execute(() => document.activeElement?.getAttribute("data-compare-source") ?? null)) === "history:4700",
      { timeout: 5000, timeoutMsg: "Focus did not return to far row 4700 Compare button" },
    );
    const scrollTopAfter = await browser.execute(
      () => document.querySelector(".history-grid-viewport")?.scrollTop ?? 0,
    );
    measurements.compareFarRoundTrip = {
      rowId: "4700",
      scrollTopBefore,
      scrollTopAfter,
      scrollDelta: Math.abs(scrollTopAfter - scrollTopBefore),
    };
    if (Math.abs(scrollTopAfter - scrollTopBefore) > 2) {
      throw new Error(`Far row return shifted scrollTop: before=${scrollTopBefore}, after=${scrollTopAfter}`);
    }

    // F5 breakpoint-crossing resize while on Compare: wide (1100x720) -> tiny (400x300) -> Back,
    // and tiny (400x300) -> wide (1100x720) -> Back.
    const crossCheck = {};
    for (const pair of [
      { from: [1100, 720], to: [400, 300], key: "wideToTiny" },
      { from: [400, 300], to: [1100, 720], key: "tinyToWide" },
    ]) {
      await browser.setWindowSize(pair.from[0], pair.from[1]);
      await sleep(250);
      await browser.execute(() => {
        const btn = document.querySelector("[data-compare-source='history:4700']");
        btn?.scrollIntoView({ block: "center" });
      });
      await sleep(150);
      await (await browser.$("[data-compare-source='history:4700']")).click();
      await browser.waitUntil(
        async () => (await browser.$("#heading-compare")).isDisplayed(),
        { timeout: 10000 },
      );
      await browser.setWindowSize(pair.to[0], pair.to[1]);
      await sleep(300);
      const backBtn = await browser.$("//button[contains(normalize-space(.), 'Back to History')]");
      await backBtn.click();
      await browser.waitUntil(
        async () => (await browser.$("#heading-history")).isDisplayed(),
        { timeout: 10000 },
      );
      await browser.waitUntil(
        async () =>
          (await browser.execute(() => document.activeElement?.getAttribute("data-compare-source") ?? null)) === "history:4700",
        { timeout: 5000, timeoutMsg: `Focus did not return to history:4700 on ${pair.key}` },
      );
      crossCheck[pair.key] = await browser.execute(() => {
        const btn = document.querySelector("[data-compare-source='history:4700']");
        const vp = document.querySelector(".history-grid-viewport");
        const br = btn?.getBoundingClientRect();
        const vr = vp?.getBoundingClientRect();
        return {
          focusedSource: document.activeElement?.getAttribute("data-compare-source") ?? null,
          visibleInViewport: Boolean(br && vr && br.bottom > vr.top && br.top < vr.bottom),
        };
      });
    }
    measurements.compareBreakpointCross = crossCheck;

    await browser.deleteSession();
    browser = null;
    await stopProcessTree(driver);
    driver = null;
    await sleep(400);

    // 4b. F3: 50,000 rows End jump measurement in the built app.
    seedDb(dbPath, "50000", silentInput, outFiles[0], farInput, farOutput);
    driver = spawnDriver();
    await waitForDriver(`http://${HOST}:${driverPort}`);
    browser = await startSession();
    await markSetupComplete(browser);
    await navToHistory(browser);
    await browser.setWindowSize(1100, 720);
    await browser.waitUntil(
      async () => (await browser.$$("[data-history-id]")).length > 0,
      { timeout: 15000 },
    );
    const active50k = await browser.$("[data-history-id][tabindex='0']");
    await browser.execute((el) => el.focus(), active50k);
    const end50kStart = Date.now();
    await browser.keys("End");
    await browser.waitUntil(
      async () =>
        (await browser.execute(
          () => document.activeElement?.getAttribute("data-history-id") ?? null,
        )) === "1",
      { timeout: 120000, timeoutMsg: "End jump on 50,000 rows did not focus oldest row id=1" },
    );
    const end50kMs = Date.now() - end50kStart;
    measurements.virtual50000EndJumpMs = end50kMs;
    await browser.saveScreenshot(join(SHOT_DIR, "history-PH-50000-end-light-1100x720.png"));

    await browser.deleteSession();
    browser = null;
    await stopProcessTree(driver);
    driver = null;
    await sleep(400);

    // 5. Error state: drop the history table in the temp E2E DB and capture ErrorAlert.
    const dropRes = spawnSync(
      "python",
      ["-c", "import sqlite3, sys; c = sqlite3.connect(sys.argv[1]); c.execute('DROP TABLE history'); c.commit(); c.close()", dbPath],
      { encoding: "utf8", windowsHide: true },
    );
    if (dropRes.status !== 0) {
      throw new Error(`Failed to drop history table for error screenshot: ${dropRes.stderr}`);
    }
    driver = spawnDriver();
    await waitForDriver(`http://${HOST}:${driverPort}`);
    browser = await startSession();
    await markSetupComplete(browser);
    await navToHistory(browser);
    await browser.waitUntil(
      async () => (await browser.$$("[role='alert']")).length > 0,
      { timeout: 10000, timeoutMsg: "Expected ErrorAlert after dropping history table" },
    );
    await captureMatrix(browser, "error", measurements);
    measurements.errorStateTest = { passed: true };
  } catch (err) {
    runError = err;
  } finally {
    if (browser) await browser.deleteSession().catch(() => {});
    if (driver) await stopProcessTree(driver);
    writeFileSync(REPORT_FILE, `${JSON.stringify(measurements, null, 2)}\n`);
    const afterReal = realDirs.map((dir) => ({ dir, snap: snapshotDirectory(dir) }));
    for (let i = 0; i < realDirs.length; i++) {
      if (!mapsEqual(beforeReal[i].snap, afterReal[i].snap)) {
        const msg = `E2E touched real app data directory: ${realDirs[i]}`;
        if (!runError) runError = new Error(msg);
        else console.error(msg);
      }
    }
    if (runError) {
      console.error("history e2e failed:", runError);
      if (driverStderr) console.error("driver stderr:", driverStderr.slice(-2000));
      process.exit(1);
    }
  }
  console.log(`history e2e ok: ${REPORT_FILE}`);
}

void run();
