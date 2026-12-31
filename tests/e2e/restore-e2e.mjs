import { spawn, spawnSync } from "node:child_process";
import {
  copyFileSync,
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

const DRIVER_PORT = Number(process.env.E2E_DRIVER_PORT ?? "4454");
const NATIVE_PORT = Number(process.env.E2E_NATIVE_PORT ?? "4455");
const HOST = "127.0.0.1";

const DEFAULT_TARGET_DIR = join(repoRoot, "..", "tZ-e2e");
const APP_BINARY = process.env.E2E_APP_BINARY
  ? resolve(process.env.E2E_APP_BINARY)
  : join(
      DEFAULT_TARGET_DIR,
      "debug",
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
  join(
    repoRoot,
    ".cache",
    "msedgedriver",
    PINNED_EDGE_DRIVER_VERSION,
    "msedgedriver.exe",
  );

const E2E_DATA_DIR = join(dirname(APP_BINARY), "e2e-data");
const SHOT_DIR = process.env.E2E_SHOT_DIR
  ? resolve(process.env.E2E_SHOT_DIR)
  : resolve(repoRoot, "..", "rep", "Z");
const TEMP_FIXTURES_DIR = join(dirname(APP_BINARY), "restore-e2e-fixtures");
const TEMP_INPUT_DIR = join(TEMP_FIXTURES_DIR, "input");
const TEMP_OUTPUT_DIR = join(TEMP_FIXTURES_DIR, "output");
const REPORT_FILE = join(SHOT_DIR, "restore-e2e-measurements.json");

const FFMPEG_CANDIDATE = join(
  repoRoot,
  ".cache",
  "ffmpeg",
  "autobuild-2026-08-31-13-27",
  "ffmpeg-N-126342-gf88b741dbf-win64-gpl",
  "bin",
  "ffmpeg.exe",
);

function sleep(ms) {
  return new Promise((r) => setTimeout(r, ms));
}

async function waitForDriver(url, timeoutMs = 15000) {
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
  throw new Error(`Database not created at ${filePath}`);
}

async function stopProcessTree(child) {
  if (!child || child.exitCode !== null || child.pid === undefined) return;
  await new Promise((res) => {
    const killer = spawn("taskkill", ["/PID", String(child.pid), "/T", "/F"], {
      stdio: "ignore",
      windowsHide: true,
    });
    killer.on("close", () => res());
    killer.on("error", () => res());
  });
}

function findFfmpeg() {
  if (existsSync(FFMPEG_CANDIDATE)) return FFMPEG_CANDIDATE;
  throw new Error(`Cached ffmpeg not found at ${FFMPEG_CANDIDATE}`);
}

function prepareFixtures() {
  if (existsSync(TEMP_FIXTURES_DIR)) {
    rmSync(TEMP_FIXTURES_DIR, { recursive: true, force: true });
  }
  mkdirSync(join(TEMP_INPUT_DIR, "Album"), { recursive: true });
  mkdirSync(TEMP_OUTPUT_DIR, { recursive: true });

  const ffmpeg = findFfmpeg();
  const oriWav = join(repoRoot, "fixtures", "ori_wav.wav");
  const fullWav = join(TEMP_INPUT_DIR, "Album", "01 Full Bandwidth.wav");
  const mp3_128 = join(TEMP_INPUT_DIR, "Album", "02 Low Bitrate.mp3");
  const mp3_320 = join(TEMP_INPUT_DIR, "Album", "03 High Bitrate.mp3");
  const corrupt = join(TEMP_INPUT_DIR, "Album", "04 Corrupt Track.mp3");

  copyFileSync(oriWav, fullWav);

  const encode = (args) => {
    const result = spawnSync(ffmpeg, ["-y", "-hide_banner", "-loglevel", "error", ...args], {
      encoding: "utf8",
      windowsHide: true,
    });
    if (result.status !== 0) {
      throw new Error(`ffmpeg failed (${args.join(" ")}): ${result.stderr}`);
    }
  };

  encode([
    "-i",
    oriWav,
    "-codec:a",
    "libmp3lame",
    "-b:a",
    "128k",
    "-metadata",
    "title=Low Bitrate Sample",
    "-metadata",
    "artist=Melomae Fixture",
    mp3_128,
  ]);
  encode([
    "-i",
    oriWav,
    "-codec:a",
    "libmp3lame",
    "-b:a",
    "320k",
    "-metadata",
    "title=High Bitrate Sample",
    mp3_320,
  ]);
  writeFileSync(corrupt, Buffer.from("not a valid mp3 audio file at all"));

  return { inputDir: TEMP_INPUT_DIR, outputDir: TEMP_OUTPUT_DIR };
}

function listFilesRecursive(dir) {
  if (!existsSync(dir)) return [];
  const results = [];
  const walk = (cur) => {
    for (const entry of readdirSync(cur, { withFileTypes: true })) {
      const full = join(cur, entry.name);
      if (entry.isDirectory()) walk(full);
      else results.push({ path: full, size: statSync(full).size });
    }
  };
  walk(dir);
  return results;
}

async function setDarkMode(browser, enabled) {
  const value = enabled ? "dark" : "light";
  for (const endpoint of ["ms/cdp/execute", "goog/cdp/execute"]) {
    const response = await fetch(
      `http://${HOST}:${DRIVER_PORT}/session/${browser.sessionId}/${endpoint}`,
      {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({
          cmd: "Emulation.setEmulatedMedia",
          params: { features: [{ name: "prefers-color-scheme", value }] },
        }),
      },
    );
    if (response.ok) {
      await sleep(220);
      const matches = await browser.execute(
        () => window.matchMedia("(prefers-color-scheme: dark)").matches,
      );
      if (matches === enabled) return;
    }
  }
  throw new Error(`Could not set prefers-color-scheme=${value}`);
}

async function setForcedColors(browser, theme, active) {
  const features = [
    { name: "prefers-color-scheme", value: theme },
    { name: "forced-colors", value: active ? "active" : "none" },
  ];
  for (const endpoint of ["ms/cdp/execute", "goog/cdp/execute"]) {
    const response = await fetch(
      `http://${HOST}:${DRIVER_PORT}/session/${browser.sessionId}/${endpoint}`,
      {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({
          cmd: "Emulation.setEmulatedMedia",
          params: { features },
        }),
      },
    );
    if (response.ok) {
      await sleep(220);
      const state = await browser.execute(
        () => ({
          forced: window.matchMedia("(forced-colors: active)").matches,
          dark: window.matchMedia("(prefers-color-scheme: dark)").matches,
        }),
      );
      if (state.forced === active && state.dark === (theme === "dark")) return;
    }
  }
  throw new Error(`Could not set forced colors ${active ? "active" : "none"} in ${theme}`);
}

function parseCssRgb(value) {
  const match = /rgba?\((\d+),\s*(\d+),\s*(\d+)/.exec(value ?? "");
  return match ? [Number(match[1]), Number(match[2]), Number(match[3]), 255] : null;
}

function cssColorsDiffer(first, second) {
  const a = parseCssRgb(first);
  const b = parseCssRgb(second);
  if (a && b) return !samePaintedColor(a, b);
  return first !== second;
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

async function checkLayout(browser, label, options = {}) {
  const info = await browser.execute((opts) => {
    const doc = document.documentElement;
    const h1 = document.querySelector("h1");
    const grid = document.querySelector(".restore-grid");
    const header = document.querySelector(".restore-grid-header");
    const firstRow =
      document.querySelector(".restore-row:not(.restore-row-unreadable)") ??
      document.querySelector(".restore-row");
    const bar = document.querySelector(".restore-bottom-bar");
    const formatSelect = document.querySelector(".restore-bar-select");
    const outputBtn = document.querySelector(".restore-output-btn");
    const outputBtnText = outputBtn?.textContent?.trim() ?? null;
    const markers = [...document.querySelectorAll(".cutoff-meter-marker")].map((el) => {
      const parent = el.parentElement;
      const r = el.getBoundingClientRect();
      const pr = parent ? parent.getBoundingClientRect() : null;
      return {
        inTrack: pr ? r.left >= pr.left - 2 && r.right <= pr.right + 2 : false,
      };
    });

    const visibleHeaderCells = header
      ? [...header.querySelectorAll("[role='columnheader']")].filter(
          (el) => window.getComputedStyle(el).display !== "none",
        )
      : [];
    const visibleRowCells = firstRow
      ? [...firstRow.querySelectorAll("[role='gridcell']")].filter(
          (el) => window.getComputedStyle(el).display !== "none",
        )
      : [];
    const columnDrifts = visibleHeaderCells.map((hc, idx) => {
      const rc = visibleRowCells[idx];
      if (!rc) return { idx, leftDiff: 0, rightDiff: 0 };
      const hr = hc.getBoundingClientRect();
      const rr = rc.getBoundingClientRect();
      return {
        idx,
        leftDiff: Math.abs(hr.left - rr.left),
        rightDiff: Math.abs(hr.right - rr.right),
      };
    });
    const maxColDriftPx = columnDrifts.reduce(
      (max, d) => Math.max(max, d.leftDiff, d.rightDiff),
      0,
    );

    const cutoffScale = document.querySelector(".restore-cutoff-scale");
    const cutoffTrack = document.querySelector(".restore-cutoff-track");
    const cutoffScaleDrift =
      cutoffScale && cutoffTrack
        ? {
            scaleLeft: cutoffScale.getBoundingClientRect().left,
            scaleRight: cutoffScale.getBoundingClientRect().right,
            trackLeft: cutoffTrack.getBoundingClientRect().left,
            trackRight: cutoffTrack.getBoundingClientRect().right,
            leftDiff: Math.abs(
              cutoffScale.getBoundingClientRect().left -
                cutoffTrack.getBoundingClientRect().left,
            ),
            rightDiff: Math.abs(
              cutoffScale.getBoundingClientRect().right -
                cutoffTrack.getBoundingClientRect().right,
            ),
          }
        : null;

    const zeroCountChips = [...document.querySelectorAll(".restore-filter-chip .restore-chip-count")]
      .filter((el) => el.textContent?.trim() === "0")
      .map((el) => el.parentElement?.textContent?.trim() ?? "0");

    const formatSelectHeight = formatSelect
      ? formatSelect.getBoundingClientRect().height
      : null;
    const outputBtnHeight = outputBtn
      ? outputBtn.getBoundingClientRect().height
      : null;

    const fieldGaps = [];
    for (const field of document.querySelectorAll(".restore-bar-field")) {
      const label = field.querySelector(".label-text");
      const control = field.querySelector("select, input");
      if (!label || !control) continue;
      const lr = label.getBoundingClientRect();
      if (lr.width <= 1 || lr.height <= 1) continue;
      const cr = control.getBoundingClientRect();
      fieldGaps.push({
        field: field.className,
        label: (label.textContent ?? "").trim(),
        gap: Number((cr.left - lr.right).toFixed(2)),
      });
    }

    const barRect = bar ? bar.getBoundingClientRect().toJSON() : null;
    const viewport = document.querySelector(".restore-grid-viewport");
    const viewportOverflowX =
      viewport ? viewport.scrollWidth > viewport.clientWidth + 1 : false;
    const viewportScrollWidth = viewport ? viewport.scrollWidth : null;
    const viewportClientWidth = viewport ? viewport.clientWidth : null;
    const startGroup = document.querySelector(".restore-start-group");
    const startRect = startGroup ? startGroup.getBoundingClientRect().toJSON() : null;

    const barNeighbourGaps = [];
    const barRows = [];
    const collectBarItems = (container, groupName) => {
      if (!container) return [];
      const items = [...container.children].filter((el) => {
        const s = getComputedStyle(el);
        if (s.display === "none" || s.visibility === "hidden") return false;
        const r = el.getBoundingClientRect();
        return r.width > 0 && r.height > 0;
      });
      return items.map((el) => ({
        group: groupName,
        name: (el.getAttribute("aria-label") ?? el.textContent ?? el.className ?? "")
          .trim()
          .slice(0, 40),
        rect: el.getBoundingClientRect(),
      }));
    };
    const bottomItems = collectBarItems(
      document.querySelector(".restore-bottom-group"),
      "bottom",
    );
    const startItems = collectBarItems(startGroup, "start");
    const barItems = [...bottomItems, ...startItems];
    for (const item of barItems) {
      const cy = item.rect.top + item.rect.height / 2;
      if (!barRows.some((c) => Math.abs(c - cy) <= 8)) barRows.push(cy);
    }
    for (const groupItems of [bottomItems, startItems]) {
      for (let i = 1; i < groupItems.length; i++) {
        const prev = groupItems[i - 1];
        const next = groupItems[i];
        const prevCy = prev.rect.top + prev.rect.height / 2;
        const nextCy = next.rect.top + next.rect.height / 2;
        const sameRow = Math.abs(prevCy - nextCy) <= 8;
        barNeighbourGaps.push({
          from: prev.name,
          to: next.name,
          sameRow,
          gap: sameRow
            ? Number((next.rect.left - prev.rect.right).toFixed(2))
            : null,
        });
      }
    }
    const barItemDebug = barItems.map((i) => ({
      name: i.name,
      left: Number(i.rect.left.toFixed(2)),
      right: Number(i.rect.right.toFixed(2)),
      top: Number(i.rect.top.toFixed(2)),
      bottom: Number(i.rect.bottom.toFixed(2)),
    }));
    const barLabelsVisible = [...document.querySelectorAll(".restore-bar-field .label-text")]
      .filter((el) => {
        const r = el.getBoundingClientRect();
        return r.width > 1 && r.height > 1;
      })
      .map((el) => (el.textContent ?? "").trim());
    const barLive = bar
      ? bar.querySelector(":scope > .sr-only[aria-live='polite']") !== null
      : false;
    const barVisibleChips = bar
      ? [...bar.querySelectorAll(".restore-bar-field .status-chip")].filter((el) => {
          const r = el.getBoundingClientRect();
          return r.width > 1 && r.height > 1;
        }).length
      : 0;

    const textIssues = [];
    const isVisible = (el) => {
      const style = getComputedStyle(el);
      if (style.display === "none" || style.visibility === "hidden") return false;
      const r = el.getBoundingClientRect();
      if (r.width <= 1 && r.height <= 1 && style.position === "absolute") {
        return false;
      }
      return r.width > 0 && r.height > 0;
    };
    const viewportFitIssues = [];
    let viewportScrollbarWidth = null;
    let viewportBoundRight = null;
    if (viewport) {
      const vr = viewport.getBoundingClientRect();
      viewportScrollbarWidth = viewport.offsetWidth - viewport.clientWidth;
      const clientRight = vr.left + viewport.clientLeft + viewport.clientWidth;
      const horizontalScroll = viewport.scrollWidth > viewport.clientWidth + 1;
      // Below 640px Restore intentionally scrolls sideways; the reachable
      // content edge is the scrollable area, not the first client window.
      const allowHorizontal = window.innerWidth < 640 && horizontalScroll;
      viewportBoundRight = allowHorizontal
        ? vr.left + viewport.clientLeft - viewport.scrollLeft + viewport.scrollWidth
        : clientRight;
      if (opts?.requireScrollbar && viewportScrollbarWidth <= 0) {
        viewportFitIssues.push(
          `expected a vertical scrollbar, got width ${viewportScrollbarWidth}`,
        );
      }
      const checkFit = (el, kind) => {
        if (!isVisible(el)) return;
        const r = el.getBoundingClientRect();
        if (r.right > viewportBoundRight + 0.5) {
          viewportFitIssues.push(
            `${kind} "${(el.textContent ?? "").trim().slice(0, 40)}" right ${r.right.toFixed(1)} > viewport right ${viewportBoundRight.toFixed(1)} (scrollbar ${viewportScrollbarWidth})`,
          );
        }
      };
      if (header && !allowHorizontal && header.scrollWidth > header.clientWidth + 1) {
        viewportFitIssues.push(
          `restore grid header scrollWidth ${header.scrollWidth} > clientWidth ${header.clientWidth}`,
        );
      }
      for (const hc of visibleHeaderCells) checkFit(hc, "heading");
      for (const row of document.querySelectorAll(".restore-row")) {
        checkFit(row, "row");
        for (const cell of row.querySelectorAll("[role='gridcell']")) {
          checkFit(cell, "cell");
        }
      }
    }
    if (header) {
      const headerRect = header.getBoundingClientRect();
      const headerBoxes = visibleHeaderCells
        .filter(isVisible)
        .map((el) => ({ el, r: el.getBoundingClientRect() }));
      for (const { el, r } of headerBoxes) {
        const headingText = (el.textContent ?? "").trim();
        if (!headingText) continue;
        if (el.scrollWidth > el.clientWidth + 1) {
          textIssues.push(
            `cut heading "${headingText}": scroll=${el.scrollWidth} client=${el.clientWidth}`,
          );
        }
        if (r.left < headerRect.left - 1 || r.right > headerRect.right + 1) {
          textIssues.push(
            `heading "${el.textContent?.trim()}" escapes the header row`,
          );
        }
      }
      for (let i = 1; i < headerBoxes.length; i++) {
        if (headerBoxes[i - 1].r.right > headerBoxes[i].r.left + 0.5) {
          textIssues.push(
            `headings overlap: "${headerBoxes[i - 1].el.textContent?.trim()}" and "${headerBoxes[i].el.textContent?.trim()}"`,
          );
        }
      }
    }
    for (const row of document.querySelectorAll(".restore-row")) {
      if (!isVisible(row)) continue;
      const rowRect = row.getBoundingClientRect();
      for (const cell of row.querySelectorAll("[role='gridcell']")) {
        if (!isVisible(cell)) continue;
        if (cell.classList.contains("restore-cell-name")) continue;
        if (cell.classList.contains("restore-cell-check")) continue;
        const cellText = (cell.textContent ?? "").trim();
        if (!cellText) continue;
        const cr = cell.getBoundingClientRect();
        if (cell.scrollWidth > cell.clientWidth + 1) {
          textIssues.push(
            `cut cell "${cell.className}": scroll=${cell.scrollWidth} client=${cell.clientWidth} text="${cell.textContent?.trim().slice(0, 60)}"`,
          );
        }
        if (
          cr.left < rowRect.left - 1 ||
          cr.right > rowRect.right + 1 ||
          cr.top < rowRect.top - 1 ||
          cr.bottom > rowRect.bottom + 1
        ) {
          textIssues.push(`cell "${cell.className}" escapes its row`);
        }
        for (const chip of cell.querySelectorAll(".restore-verdict-chip")) {
          if (!isVisible(chip)) continue;
          if (chip.scrollWidth > chip.clientWidth + 1) {
            textIssues.push(
              `cut verdict "${chip.textContent?.trim()}": scroll=${chip.scrollWidth} client=${chip.clientWidth}`,
            );
          }
        }
      }
      const controls = Array.from(
        row.querySelectorAll("button, a[href], input, select, textarea"),
      ).filter(isVisible);
      const labels = Array.from(row.querySelectorAll("*")).filter((el) => {
        if (el.children.length > 0) return false;
        if (el.closest("button, a[href], input, select, textarea")) return false;
        if (el.closest(".sr-only")) return false;
        if (el.classList.contains("restore-file-name")) return false;
        if ((el.textContent ?? "").trim().length === 0) return false;
        return isVisible(el);
      });
      for (const label of labels) {
        const l = label.getBoundingClientRect();
        for (const control of controls) {
          const c = control.getBoundingClientRect();
          const ox = Math.min(l.right, c.right) - Math.max(l.left, c.left);
          const oy = Math.min(l.bottom, c.bottom) - Math.max(l.top, c.top);
          if (ox > 0.5 && oy > 0.5) {
            textIssues.push(
              `label "${label.textContent?.trim().slice(0, 60)}" overlaps control "${(control.textContent ?? control.getAttribute("aria-label") ?? "").trim().slice(0, 60)}"`,
            );
          }
        }
      }
    }
    for (const group of document.querySelectorAll(".restore-header, .restore-bottom-bar")) {
      if (!isVisible(group)) continue;
      const controls = Array.from(
        group.querySelectorAll("button, a[href], input, select, textarea"),
      ).filter(isVisible);
      const labels = Array.from(group.querySelectorAll("*")).filter((el) => {
        if (el.children.length > 0) return false;
        if (el.closest("button, a[href], input, select, textarea")) return false;
        if (el.closest(".sr-only")) return false;
        if ((el.textContent ?? "").trim().length === 0) return false;
        return isVisible(el);
      });
      for (const label of labels) {
        const l = label.getBoundingClientRect();
        if (label.scrollWidth > label.clientWidth + 1) {
          textIssues.push(
            `cut label "${label.textContent?.trim().slice(0, 60)}": scroll=${label.scrollWidth} client=${label.clientWidth}`,
          );
        }
        for (const control of controls) {
          const c = control.getBoundingClientRect();
          const ox = Math.min(l.right, c.right) - Math.max(l.left, c.left);
          const oy = Math.min(l.bottom, c.bottom) - Math.max(l.top, c.top);
          if (ox > 0.5 && oy > 0.5) {
            textIssues.push(
              `label "${label.textContent?.trim().slice(0, 60)}" overlaps control "${(control.textContent ?? control.getAttribute("aria-label") ?? "").trim().slice(0, 60)}"`,
            );
          }
        }
      }
    }
    return {
      scrollWidth: doc.scrollWidth,
      clientWidth: doc.clientWidth,
      documentScrollHeight: doc.scrollHeight,
      documentClientHeight: doc.clientHeight,
      innerWidth: window.innerWidth,
      innerHeight: window.innerHeight,
      overflowX: doc.scrollWidth > doc.clientWidth,
      viewportOverflowX,
      viewportScrollWidth,
      viewportClientWidth,
      viewportScrollbarWidth,
      viewportBoundRight,
      viewportFitIssues,
      h1Text: h1?.textContent ?? null,
      hasGrid: Boolean(grid),
      headerRect: header ? header.getBoundingClientRect().toJSON() : null,
      barRect,
      startRect,
      startRightGap:
        barRect && startRect ? Math.abs(barRect.right - startRect.right) : null,
      bottomBarInView: barRect ? barRect.bottom <= window.innerHeight + 1 : true,
      maxColDriftPx,
      cutoffScaleDrift,
      zeroCountChips,
      formatSelectHeight,
      outputBtnHeight,
      outputBtnText,
      outputBtnWidth: outputBtn ? outputBtn.getBoundingClientRect().width : null,
      formatSelectHeightDiff:
        formatSelectHeight !== null && outputBtnHeight !== null
          ? Math.abs(formatSelectHeight - outputBtnHeight)
          : null,
      fieldGaps,
      barNeighbourGaps,
      barRows,
      barItemDebug,
      barLabelsVisible,
      barLive,
      barVisibleChips,
      markerCount: markers.length,
      markersAllInTrack: markers.every((m) => m.inTrack),
      tableTop: document.querySelector(".restore-table-wrap")?.getBoundingClientRect().top ?? null,
      tableBottom: document.querySelector(".restore-table-wrap")?.getBoundingClientRect().bottom ?? null,
      textIssues,
    };
  }, options);
  if (info.viewportFitIssues.length > 0) {
    throw new Error(
      `Restore viewport fit check failed on ${label}: ${info.viewportFitIssues.join("; ")}`,
    );
  }
  if (info.textIssues.length > 0) {
    throw new Error(`Restore heading/cell check failed on ${label}: ${info.textIssues.join("; ")}`);
  }
  if (info.overflowX) {
    throw new Error(`Horizontal page overflow on ${label}: ${info.scrollWidth} > ${info.clientWidth}`);
  }
  if (info.documentScrollHeight > info.documentClientHeight) {
    throw new Error(
      `Document scrolls on ${label}: scrollHeight=${info.documentScrollHeight} > clientHeight=${info.documentClientHeight}`,
    );
  }
  const compactRange = info.innerWidth >= 640 && info.innerWidth <= 960;
  for (const gap of info.fieldGaps) {
    const min = compactRange ? 3.5 : 7.5;
    const max = compactRange ? 4.5 : 12.5;
    if (gap.gap < min || gap.gap > max) {
      throw new Error(
        `Restore bar label "${gap.label}" is ${gap.gap}px from its control on ${label} (expected ${min} to ${max} px)`,
      );
    }
  }
  if (info.innerWidth >= 640 && info.viewportOverflowX) {
    throw new Error(`Horizontal table overflow on ${label}: ${info.viewportScrollWidth} > ${info.viewportClientWidth}`);
  }
  const wideBarGaps = info.barNeighbourGaps.filter(
    (g) => g.sameRow && g.gap !== null && g.gap > 24,
  );
  if (wideBarGaps.length > 0) {
    throw new Error(
      `Restore bar neighbour gap above 24 px on ${label}: ${JSON.stringify(wideBarGaps)}`,
    );
  }
  if (info.barRect && !info.barLive) {
    throw new Error(`Restore bar has no sr-only aria-live text on ${label}`);
  }
  if (info.barRect && info.barVisibleChips > 0) {
    throw new Error(
      `Restore bar shows a visible Saving chip on ${label}: count=${info.barVisibleChips}`,
    );
  }
  if (compactRange && info.barItemDebug.length > 0) {
    if (info.innerWidth >= 780 && info.barRows.length !== 1) {
      throw new Error(
        `Restore bar is not one row at ${info.innerWidth}px on ${label}: rows=${info.barRows.length} items=${JSON.stringify(info.barItemDebug)}`,
      );
    }
    const badGroupGaps = info.barNeighbourGaps.filter(
      (g) => g.sameRow && g.gap !== null && Math.abs(g.gap - 8) > 0.5,
    );
    if (badGroupGaps.length > 0) {
      throw new Error(
        `Restore bar group gap is not 8 px at ${info.innerWidth}px on ${label}: ${JSON.stringify(badGroupGaps)}`,
      );
    }
  }
  if (label.includes("format-sweep-mp3-800x600")) {
    if (
      info.barLabelsVisible.includes("Format") ||
      info.barLabelsVisible.includes("Bitrate")
    ) {
      throw new Error(
        `Restore bar shows the Format or Bitrate label for MP3 at 800x600 on ${label}: visible=${JSON.stringify(info.barLabelsVisible)}`,
      );
    }
  }
  if (!info.markersAllInTrack) {
    throw new Error(`Cutoff marker escaped track on ${label}`);
  }
  if (info.maxColDriftPx > 1.5) {
    throw new Error(`Header/row column misalignment on ${label}: maxColDriftPx=${info.maxColDriftPx}`);
  }
  if (
    info.cutoffScaleDrift &&
    (info.cutoffScaleDrift.leftDiff > 1.5 || info.cutoffScaleDrift.rightDiff > 1.5)
  ) {
    throw new Error(`Cutoff scale/track misaligned on ${label}: ${JSON.stringify(info.cutoffScaleDrift)}`);
  }
  if (info.zeroCountChips.length > 0) {
    throw new Error(`Zero-count chips visible on ${label}: ${JSON.stringify(info.zeroCountChips)}`);
  }
  if (info.formatSelectHeightDiff !== null && info.formatSelectHeightDiff > 1.5) {
    throw new Error(`Format select height mismatch on ${label}: ${info.formatSelectHeight} vs ${info.outputBtnHeight}`);
  }
  if (info.outputBtnText !== null && !info.outputBtnText.startsWith("Output")) {
    throw new Error(`Unexpected output button text on ${label}: ${info.outputBtnText}`);
  }
  if (info.innerWidth >= 640 && info.outputBtnWidth !== null && info.outputBtnWidth < 60) {
    throw new Error(`Output button collapsed on ${label}: width=${info.outputBtnWidth}`);
  }
  if (info.innerWidth >= 640 && !info.bottomBarInView) {
    throw new Error(`Bottom action bar below viewport on ${label}: bottom=${info.barRect?.bottom} innerHeight=${info.innerHeight}`);
  }
  return info;
}

async function saveShot(browser, fileName, measurements) {
  const file = join(SHOT_DIR, fileName);
  const layout = await checkLayout(browser, fileName);
  await browser.saveScreenshot(file);
  measurements.shots.push({ file: fileName, layout });
  return layout;
}

async function assertRestoreForcedColors(browser, label, measurements) {
  const results = {};
  for (const theme of ["light", "dark"]) {
    await setForcedColors(browser, theme, true);
    await browser.setWindowSize(1100, 720);
    await sleep(250);
    const metrics = await browser.execute(() => {
      const row = document.querySelector(".restore-row-selected");
      const track = document.querySelector("#e2e-inline-scan .progress-track");
      const fill = track?.querySelector(".progress-fill");
      const rect = (el) => {
        const r = el.getBoundingClientRect();
        return { left: r.left, top: r.top, width: r.width, height: r.height };
      };
      let bgPoint = null;
      if (row) {
        const r = row.getBoundingClientRect();
        const y = r.top + r.height / 2;
        for (let x = r.left + 4; x <= r.right - 3; x += 1) {
          if (document.elementFromPoint(x, y) === row) {
            bgPoint = { x, y };
            break;
          }
        }
        if (!bgPoint) bgPoint = { x: r.right - 2, y };
      }
      return {
        forced: window.matchMedia("(forced-colors: active)").matches,
        dark: window.matchMedia("(prefers-color-scheme: dark)").matches,
        innerWidth: window.innerWidth,
        innerHeight: window.innerHeight,
        row: row
          ? {
              ...rect(row),
              background: getComputedStyle(row).backgroundColor,
              markBackground: getComputedStyle(row, "::before").backgroundColor,
              markWidth: getComputedStyle(row, "::before").width,
              bgPoint,
            }
          : null,
        track: track
          ? {
              ...rect(track),
              background: getComputedStyle(track).backgroundColor,
              border: getComputedStyle(track).borderTopColor,
            }
          : null,
        fill: fill
          ? {
              ...rect(fill),
              background: getComputedStyle(fill).backgroundColor,
              styleWidth: fill.style.width,
            }
          : null,
      };
    });
    if (!metrics.forced || !metrics.row || !metrics.track || !metrics.fill) {
      throw new Error(
        `Forced-colors restore state missing in ${label}-${theme}: ${JSON.stringify(metrics)}`,
      );
    }
    const png = decodePng(Buffer.from(await browser.takeScreenshot(), "base64"));
    const sx = png.width / metrics.innerWidth;
    const sy = png.height / metrics.innerHeight;
    const sample = (x, y) => pngPixel(png, x * sx, y * sy);

    const markPixel = sample(metrics.row.left + 1, metrics.row.top + metrics.row.height / 2);
    const rowPixel = sample(metrics.row.bgPoint.x, metrics.row.bgPoint.y);
    if (samePaintedColor(markPixel, rowPixel)) {
      throw new Error(
        `Forced-colors selected row mark matches the row in ${label}-${theme}: ` +
          `mark ${formatPaintedColor(markPixel)}, row ${formatPaintedColor(rowPixel)}`,
      );
    }
    if (!(metrics.fill.width > 0) || metrics.fill.styleWidth === "0%") {
      throw new Error(
        `Forced-colors scan fill has no painted width in ${label}-${theme}: ${JSON.stringify(metrics.fill)}`,
      );
    }
    const fillPixel = sample(
      metrics.fill.left + Math.min(metrics.fill.width - 2, 6),
      metrics.fill.top + metrics.fill.height / 2,
    );
    const trackPixel = sample(
      metrics.fill.left + metrics.fill.width + Math.max(4, (metrics.track.width - metrics.fill.width) / 2),
      metrics.track.top + metrics.track.height / 2,
    );
    if (samePaintedColor(fillPixel, trackPixel)) {
      throw new Error(
        `Forced-colors scan fill matches the track in ${label}-${theme}: ` +
          `fill ${formatPaintedColor(fillPixel)}, track ${formatPaintedColor(trackPixel)}`,
      );
    }
    if (!cssColorsDiffer(metrics.fill.background, metrics.track.background)) {
      throw new Error(
        `Forced-colors scan fill and track share a computed color in ${label}-${theme}: ${JSON.stringify(metrics)}`,
      );
    }
    results[theme] = {
      forced: metrics.forced,
      rowBackground: metrics.row.background,
      markBackground: metrics.row.markBackground,
      markWidth: metrics.row.markWidth,
      markPixel: formatPaintedColor(markPixel),
      rowPixel: formatPaintedColor(rowPixel),
      fillBackground: metrics.fill.background,
      fillStyleWidth: metrics.fill.styleWidth,
      trackBackground: metrics.track.background,
      trackBorder: metrics.track.border,
      fillPixel: formatPaintedColor(fillPixel),
      trackPixel: formatPaintedColor(trackPixel),
      screenshot: { width: png.width, height: png.height },
    };
  }
  await setForcedColors(browser, "light", false);
  measurements.forcedColors = results;
}

function seedFiveThousandInSqlite(dbPath) {
  const py = `
import sqlite3, sys
db = sys.argv[1]
long_name = "07 Symphony No. 9 in D Minor, Op. 125 (Choral) - IV. Presto - Allegro Assai - Very Long Unbroken Filename Segment_Without_Spaces_To_Verify_Ellipsis_And_Zero_Overflow.mp3"
rows = []
for i in range(5000):
    m = i % 5
    verdict = ("restore", "low-benefit", "suspect-lossless", "lossless", "unreadable")[m]
    path = f"D:\\\\Library\\\\{long_name}" if i == 0 else f"D:\\\\Library\\\\Disc {i // 20 + 1}\\\\track-{i:04d}.mp3"
    container = "flac" if verdict in ("lossless", "suspect-lossless") else ("mp3" if verdict != "unreadable" else None)
    codec = container
    bitrate = None if verdict == "unreadable" else (128 if verdict == "restore" else (320 if verdict == "low-benefit" else 880))
    cutoff = None if verdict == "unreadable" else (15800.0 if verdict == "restore" else (20015.0 if verdict == "low-benefit" else (16350.0 if verdict == "suspect-lossless" else 22050.0)))
    reason = "Invalid frame header at byte 0" if verdict == "unreadable" else None
    rows.append((path, 3000000, 1700000000, container, codec, bitrate, 44100, None, float(180 + (i % 120)), cutoff, verdict, reason, 1700000100, 1))
conn = sqlite3.connect(db, timeout=15)
conn.execute("DELETE FROM triage_items")
conn.executemany(
    "INSERT INTO triage_items (path, size_bytes, modified_at, container, codec, bitrate_kbps, sample_rate_hz, bit_depth, duration_seconds, spectral_cutoff_hz, verdict, reason, scanned_at, analysis_version) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    rows,
)
conn.commit()
print(conn.execute("SELECT COUNT(*) FROM triage_items").fetchone()[0])
conn.close()
`;
  const result = spawnSync("python", ["-c", py, dbPath], {
    encoding: "utf8",
    windowsHide: true,
  });
  if (result.status !== 0) {
    throw new Error(`Failed to seed 5,000 triage rows in SQLite: ${result.stderr}`);
  }
  return Number(result.stdout.trim());
}

async function run() {
  assertE2eBinary(APP_BINARY);
  assertWebView2MatchesDriver(
    spawnSync(
      "pwsh",
      [
        "-NoProfile",
        "-Command",
        "Get-ItemProperty -Path 'HKLM:\\SOFTWARE\\WOW6432Node\\Microsoft\\EdgeUpdate\\Clients\\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}' -Name pv -ErrorAction SilentlyContinue | Select-Object -ExpandProperty pv",
      ],
      { encoding: "utf8", windowsHide: true },
    ).stdout.trim(),
    PINNED_EDGE_DRIVER_VERSION,
  );

  mkdirSync(SHOT_DIR, { recursive: true });
  const { inputDir, outputDir } = prepareFixtures();

  if (existsSync(E2E_DATA_DIR)) {
    rmSync(E2E_DATA_DIR, { recursive: true, force: true });
  }
  mkdirSync(E2E_DATA_DIR, { recursive: true });

  const measurements = {
    appBinary: APP_BINARY,
    realScan: null,
    realBatch: null,
    legendBounds: {},
    scanLayoutShift: null,
    shots: [],
    note: "Native OS drag-drop and native file/folder dialog cannot be driven through WebDriver. Real bridge commands start_scan, list_triage_items, set_settings, validate_output_folder, and start_batch were invoked directly through Tauri IPC against real fixtures.",
  };

  const driver = spawn(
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

  let browser = null;
  try {
    await waitForDriver(`http://${HOST}:${DRIVER_PORT}`);
    browser = await remote({
      hostname: HOST,
      port: DRIVER_PORT,
      path: "/",
      logLevel: "error",
      capabilities: { "tauri:options": { application: APP_BINARY } },
    });

    await waitForFile(join(E2E_DATA_DIR, "melomae.db"));
    await browser.waitUntil(
      async () =>
        await browser.execute(() =>
          Boolean(window.__TAURI_INTERNALS__?.invoke),
        ),
      { timeout: 15000, timeoutMsg: "window.__TAURI_INTERNALS__.invoke did not initialize" },
    );
    // Mark real FirstRun setup steps complete in e2e-data/melomae.db so Restore opens on launch.
    await browser.execute(async () => {
      const invoke = window.__TAURI_INTERNALS__.invoke;
      for (const step of ["caveat", "outputFolder", "benchmark"]) {
        await invoke("complete_setup_step", { step });
      }
    });
    await browser.refresh();
    await browser.waitUntil(
      async () => (await browser.$("#heading-restore")).isExisting(),
      { timeout: 15000 },
    );

    // === 1. Empty state screenshots (0 files) ===
    await browser.setWindowSize(1100, 720);
    await sleep(200);
    await saveShot(browser, "empty-light-1100x720.png", measurements);
    // Simulated drag-over state (WebDriver cannot trigger native OS drag-enter).
    await browser.execute(() => {
      document.querySelector(".restore-drop-zone")?.classList.add("restore-drop-zone-active");
    });
    await sleep(120);
    await saveShot(browser, "empty-drag-over-light-1100x720.png", measurements);
    await browser.execute(() => {
      document.querySelector(".restore-drop-zone")?.classList.remove("restore-drop-zone-active");
    });
    await browser.setWindowSize(800, 600);
    await sleep(150);
    await saveShot(browser, "empty-light-800x600.png", measurements);
    await browser.setWindowSize(400, 300);
    await sleep(150);
    await saveShot(browser, "empty-light-400x300.png", measurements);

    await setDarkMode(browser, true);
    await browser.setWindowSize(1100, 720);
    await sleep(200);
    await saveShot(browser, "empty-dark-1100x720.png", measurements);
    await browser.execute(() => {
      document.querySelector(".restore-drop-zone")?.classList.add("restore-drop-zone-active");
    });
    await sleep(120);
    await saveShot(browser, "empty-drag-over-dark-1100x720.png", measurements);
    await browser.execute(() => {
      document.querySelector(".restore-drop-zone")?.classList.remove("restore-drop-zone-active");
    });
    await browser.setWindowSize(800, 600);
    await sleep(150);
    await saveShot(browser, "empty-dark-800x600.png", measurements);
    await browser.setWindowSize(400, 300);
    await sleep(150);
    await saveShot(browser, "empty-dark-400x300.png", measurements);
    await setDarkMode(browser, false);

    // === 2. REAL bridge scan of real fixtures ===
    await browser.setWindowSize(1100, 720);
    await sleep(150);
    const scanResult = await browser.execute(async (roots, outDir) => {
      const invoke = window.__TAURI_INTERNALS__.invoke;
      const transformCb = window.__TAURI_INTERNALS__.transformCallback;
      const events = [];
      return await new Promise((resolveDone) => {
        const onEvent = transformCb((raw) => {
          const event = raw && typeof raw === "object" && "message" in raw ? raw.message : raw;
          if (!event || typeof event !== "object") return;
          events.push(event);
          if (
            event?.payload?.kind === "scanFinished" ||
            event?.payload?.kind === "failed"
          ) {
            invoke("list_triage_items")
              .then((items) => resolveDone({ ok: true, events, items }))
              .catch((err) => resolveDone({ ok: false, error: String(err) }));
          }
        });
        invoke("validate_output_folder", { path: outDir })
          .then(() =>
            invoke("set_settings", {
              patch: { outputFolder: outDir, outputFormat: "flac" },
            }),
          )
          .then(() =>
            invoke("start_scan", {
              roots,
              onEvent: `__CHANNEL__:${onEvent}`,
            }),
          )
          .catch((err) => resolveDone({ ok: false, error: JSON.stringify(err) }));
      });
    }, [inputDir], outputDir);

    if (!scanResult.ok) {
      throw new Error(`Real scan failed: ${scanResult.error}`);
    }
    measurements.realScan = {
      count: scanResult.items.length,
      verdicts: scanResult.items.map((i) => ({
        name: i.path.split(/[\\/]/).pop(),
        verdict: i.verdict,
        cutoffHz: i.spectralCutoffHz,
        codec: i.codec,
        bitrateKbps: i.bitrateKbps,
        reason: i.reason,
      })),
    };
    if (scanResult.items.length !== 4) {
      throw new Error(`Expected 4 scanned items, got ${scanResult.items.length}`);
    }

    // Refresh page so AppStateProvider loads real SQLite settings + Restore loads real triage rows.
    await browser.refresh();
    await browser.waitUntil(
      async () => (await browser.$$(".restore-row")).length === 4,
      { timeout: 15000, timeoutMsg: "Real scanned triage rows did not render" },
    );
    await browser.setWindowSize(1100, 720);
    await sleep(200);
    await saveShot(browser, "real-scan-light-1100x720.png", measurements);

    // Open row Details popup on the corrupt track to verify plain summary + raw disclosure.
    const detailsBtn = await browser.$(".restore-row-details-btn");
    await detailsBtn.click();
    await sleep(120);
    await saveShot(browser, "real-scan-details-light-1100x720.png", measurements);
    await browser.keys(["Escape"]);
    await sleep(100);

    // Check Estimate ? legend open at 1100x720 and 400x300
    const helpBtn = await browser.$("button[aria-label='Help: Estimate']");
    await helpBtn.click();
    await sleep(150);
    const legend1100 = await browser.execute(() => {
      const p = document.getElementById("tip-estimate-legend");
      if (!p || p.hidden) return null;
      const r = p.getBoundingClientRect();
      return {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
        w: window.innerWidth,
        h: window.innerHeight,
      };
    });
    measurements.legendBounds["1100x720"] = legend1100;
    if (
      !legend1100 ||
      legend1100.left < 8 ||
      legend1100.top < 8 ||
      legend1100.right > legend1100.w - 8 ||
      legend1100.bottom > legend1100.h - 8
    ) {
      throw new Error(`Legend clipped at 1100x720: ${JSON.stringify(legend1100)}`);
    }
    await saveShot(browser, "legend-light-1100x720.png", measurements);
    await browser.keys(["Escape"]);
    await browser.execute(() => {
      document.activeElement?.blur?.();
    });
    await (await browser.$("#heading-restore")).moveTo();
    await sleep(100);

    await browser.setWindowSize(800, 600);
    await sleep(150);
    await saveShot(browser, "real-scan-light-800x600.png", measurements);

    await browser.setWindowSize(400, 300);
    await sleep(150);
    await saveShot(browser, "real-scan-light-400x300.png", measurements);

    // Every format at every size: document height, bar label gap, no horizontal overflow.
    const restoreFormatScroll = [];
    for (const format of ["flac", "mp3", "ogg", "opus", "wav"]) {
      await browser.setWindowSize(1100, 720);
      await sleep(120);
      await browser.execute((value) => {
        const sel = document.querySelector('select[aria-label="Output format"]');
        const setter = Object.getOwnPropertyDescriptor(
          HTMLSelectElement.prototype,
          "value",
        ).set;
        setter.call(sel, value);
        sel.dispatchEvent(new Event("change", { bubbles: true }));
      }, format);
      await browser.waitUntil(
        async () =>
          (await browser.execute(
            () => document.querySelector('select[aria-label="Output format"]')?.value,
          )) === format,
        { timeout: 5000, timeoutMsg: `Restore did not select ${format}` },
      );
      if (format !== "flac" && format !== "wav") {
        await browser.waitUntil(
          async () => (await browser.$$('select[aria-label="Bitrate kb/s"]')).length > 0,
          { timeout: 5000, timeoutMsg: `Bitrate select missing for ${format}` },
        );
      }
      for (const [width, height, sizeName] of [
        [1100, 720, "1100x720"],
        [800, 600, "800x600"],
        [400, 300, "400x300"],
      ]) {
        await browser.setWindowSize(width, height);
        await sleep(180);
        const info = await checkLayout(
          browser,
          `format-sweep-${format}-${sizeName}`,
        );
        restoreFormatScroll.push({
          format,
          size: sizeName,
          scrollHeight: info.documentScrollHeight,
          clientHeight: info.documentClientHeight,
        });
      }
    }
    measurements.restoreFormatScroll = restoreFormatScroll;

    // The Restore bar announces Saving in one sr-only live text and shows no
    // visible chip, so the menus never move and no value is covered.
    await browser.setWindowSize(1100, 720);
    await sleep(150);
    await browser.execute(() => {
      const sel = document.querySelector('select[aria-label="Output format"]');
      const setter = Object.getOwnPropertyDescriptor(
        HTMLSelectElement.prototype,
        "value",
      ).set;
      setter.call(sel, "ogg");
      sel.dispatchEvent(new Event("change", { bubbles: true }));
    });
    await browser.waitUntil(
      async () => (await browser.$$('select[aria-label="Bitrate kb/s"]')).length > 0,
      { timeout: 5000 },
    );
    await sleep(250);
    const liveState = await browser.execute(() => {
      const bar = document.querySelector(".restore-bottom-bar");
      const live = bar?.querySelector(":scope > .sr-only[aria-live='polite']");
      const visibleChips = bar
        ? [...bar.querySelectorAll(".status-chip")].filter((el) => {
            const r = el.getBoundingClientRect();
            return r.width > 1 && r.height > 1;
          }).length
        : 0;
      const overlays = bar ? bar.querySelectorAll(".restore-field-saving").length : 0;
      return {
        liveExists: live !== null,
        liveText: (live?.textContent ?? "").trim(),
        visibleChips,
        overlays,
      };
    });
    measurements.restoreSavingLive = liveState;
    if (!liveState.liveExists) {
      throw new Error("Restore bar has no sr-only aria-live text");
    }
    if (liveState.visibleChips !== 0) {
      throw new Error(
        `Restore bar shows a visible Saving chip: ${JSON.stringify(liveState)}`,
      );
    }
    if (liveState.overlays !== 0) {
      throw new Error(
        `Restore bar still has the overlay Saving slots: ${JSON.stringify(liveState)}`,
      );
    }

    // Leave the batch on FLAC as the rest of the script expects.
    await browser.execute(() => {
      const sel = document.querySelector('select[aria-label="Output format"]');
      const setter = Object.getOwnPropertyDescriptor(
        HTMLSelectElement.prototype,
        "value",
      ).set;
      setter.call(sel, "flac");
      sel.dispatchEvent(new Event("change", { bubbles: true }));
    });
    await browser.waitUntil(
      async () =>
        (await browser.execute(
          () => document.querySelector('select[aria-label="Output format"]')?.value,
        )) === "flac",
      { timeout: 5000 },
    );
    await sleep(300);

    await setWideFont(browser, true);
    for (const [width, height, sizeName] of [
      [1100, 720, "1100x720"],
      [800, 600, "800x600"],
      [400, 300, "400x300"],
    ]) {
      await browser.setWindowSize(width, height);
      await sleep(200);
      await checkLayout(browser, `wide-font-real-scan-light-${sizeName}`);
      await browser.saveScreenshot(
        join(SHOT_DIR, `wide-font-real-scan-light-${sizeName}.png`),
      );
    }
    await setWideFont(browser, false);
    await browser.setWindowSize(400, 300);
    await sleep(150);

    // Dark theme real scan
    await setDarkMode(browser, true);
    await browser.setWindowSize(1100, 720);
    await sleep(200);
    await saveShot(browser, "real-scan-dark-1100x720.png", measurements);
    await browser.setWindowSize(800, 600);
    await sleep(150);
    await saveShot(browser, "real-scan-dark-800x600.png", measurements);
    await browser.setWindowSize(400, 300);
    await sleep(150);
    await saveShot(browser, "real-scan-dark-400x300.png", measurements);

    // Open legend in dark mode too at 400x300
    await helpBtn.scrollIntoView({ block: "center", inline: "center" });
    await sleep(100);
    await helpBtn.click();
    await sleep(150);
    const legend400 = await browser.execute(() => {
      const p = document.getElementById("tip-estimate-legend");
      if (!p || p.hidden) return null;
      const r = p.getBoundingClientRect();
      return {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
        w: window.innerWidth,
        h: window.innerHeight,
      };
    });
    measurements.legendBounds["400x300"] = legend400;
    if (
      !legend400 ||
      legend400.left < 8 ||
      legend400.top < 8 ||
      legend400.right > legend400.w - 8 ||
      legend400.bottom > legend400.h - 8
    ) {
      throw new Error(`Legend clipped at 400x300: ${JSON.stringify(legend400)}`);
    }
    await saveShot(browser, "legend-dark-400x300.png", measurements);
    await browser.keys(["Escape"]);
    await browser.execute(() => {
      document.activeElement?.blur?.();
    });
    await (await browser.$("#heading-restore")).moveTo();
    await setDarkMode(browser, false);

    // === 3. REAL batch Start via UI button (restore switch off -> fast real encode + tags!) ===
    await browser.setWindowSize(1100, 720);
    await sleep(150);
    const restoreSwitch = await browser.$("input[role='switch'][aria-label='Restore']");
    await restoreSwitch.click();
    await sleep(100);
    const startBtn = await browser.$("//footer[@aria-label='Batch controls']//button[starts-with(normalize-space(.),'Encode ')]");
    const startText = await startBtn.getText();
    await startBtn.click();
    await browser.waitUntil(
      async () => (await browser.$("#heading-queue")).isExisting(),
      { timeout: 10000, timeoutMsg: "Clicking Start did not navigate to Queue" },
    );
    await sleep(350);
    await saveShot(browser, "batch-started-light-1100x720.png", measurements);
    await sleep(2150);
    const outputFiles = listFilesRecursive(outputDir);
    const dbJobs = await browser.execute(() =>
      window.__TAURI_INTERNALS__.invoke("list_jobs"),
    );
    measurements.realBatch = {
      startButtonText: startText,
      jobsCount: dbJobs.length,
      jobStates: dbJobs.map((j) => ({ id: j.id, state: j.state, verdict: j.verdict })),
      outputFiles: outputFiles.map((f) => f.path.slice(outputDir.length)),
    };

    // === 4. Stress test: 5,000 real SQLite rows, very long name, all 5 verdicts ===
    const seededCount = seedFiveThousandInSqlite(join(E2E_DATA_DIR, "melomae.db"));
    measurements.seededSqliteRows = seededCount;
    await browser.execute(() => {
      window.location.hash = "#/restore";
    });
    await browser.refresh();
    await browser.waitUntil(
      async () => (await browser.$("#heading-restore")).isExisting(),
      { timeout: 15000 },
    );
    await browser.waitUntil(
      async () =>
        (await browser.execute(() => document.querySelector(".restore-grid")?.getAttribute("aria-rowcount"))) === "5001",
      { timeout: 15000, timeoutMsg: "5,000-row virtualized grid did not mount from SQLite" },
    );
    await browser.setWindowSize(1100, 720);
    await sleep(200);
    const renderedCount = await browser.execute(
      () => document.querySelectorAll(".restore-row").length,
    );
    measurements.virtual5000RenderedRows = renderedCount;
    if (renderedCount >= 100) {
      throw new Error(`Expected virtualization (<100 DOM rows), got ${renderedCount}`);
    }
    await saveShot(browser, "5000-long-light-1100x720.png", measurements);
    measurements.longListViewportChecks = [];
    for (const wide of [false, true]) {
      await setWideFont(browser, wide);
      for (const [width, height, sizeName] of [
        [1100, 720, "1100x720"],
        [800, 600, "800x600"],
        [400, 300, "400x300"],
      ]) {
        await browser.setWindowSize(width, height);
        await sleep(200);
        const info = await checkLayout(
          browser,
          `restore-5000-${wide ? "wide" : "normal"}-${sizeName}`,
          { requireScrollbar: true },
        );
        measurements.longListViewportChecks.push({
          size: sizeName,
          font: wide ? "wide" : "normal",
          scrollbar: info.viewportScrollbarWidth,
          boundRight: info.viewportBoundRight,
        });
      }
    }
    await setWideFont(browser, false);
    await browser.setWindowSize(1100, 720);
    await sleep(200);

    // Focus the very long name row to verify inner focus ring & full-name reveal in both themes and sizes
    const assertInnerRowFocusRing = async (
      label,
      selector = ".restore-row[data-row-index='0']",
      { focusFirst = true } = {},
    ) => {
      let ring = null;
      const deadline = Date.now() + 2000;
      while (Date.now() <= deadline) {
        ring = await browser.execute(
          (sel, shouldFocus) => {
            const el = document.querySelector(sel);
            if (!el) return null;
            if (shouldFocus) {
              el.focus();
            }
            const cs = window.getComputedStyle(el);
            return {
              outlineStyle: cs.outlineStyle,
              outlineWidth: cs.outlineWidth,
              outlineOffset: cs.outlineOffset,
              matchesFocusVisible: el.matches(":focus-visible"),
              isActiveElement: document.activeElement === el,
            };
          },
          selector,
          focusFirst,
        );
        if (
          ring &&
          ring.outlineStyle === "solid" &&
          ring.outlineWidth === "2px" &&
          ring.outlineOffset === "-2px" &&
          ring.isActiveElement
        ) {
          break;
        }
        await sleep(100);
      }
      if (
        !ring ||
        ring.outlineStyle !== "solid" ||
        ring.outlineWidth !== "2px" ||
        ring.outlineOffset !== "-2px" ||
        !ring.isActiveElement
      ) {
        throw new Error(`Invalid row focus ring on ${label}: ${JSON.stringify(ring)}`);
      }
      return ring;
    };

    measurements.rowFocusRings = {};
    measurements.rowFocusRings["1100x720-light-first"] = await assertInnerRowFocusRing(
      "5000-long-focused-light-1100x720.png",
    );
    await sleep(150);
    await saveShot(browser, "5000-long-focused-light-1100x720.png", measurements);

    await browser.setWindowSize(800, 600);
    await sleep(150);
    measurements.rowFocusRings["800x600-light-first"] = await assertInnerRowFocusRing(
      "5000-long-focused-light-800x600.png",
    );
    await sleep(150);
    await saveShot(browser, "5000-long-focused-light-800x600.png", measurements);

    await setDarkMode(browser, true);
    await browser.setWindowSize(1100, 720);
    await browser.execute(() => {
      document.querySelector(".restore-row[data-row-index='0']")?.blur();
    });
    await sleep(150);
    await saveShot(browser, "5000-long-dark-1100x720.png", measurements);
    measurements.rowFocusRings["1100x720-dark-first"] = await assertInnerRowFocusRing(
      "5000-long-focused-dark-1100x720.png",
    );
    await sleep(150);
    await saveShot(browser, "5000-long-focused-dark-1100x720.png", measurements);

    await browser.setWindowSize(800, 600);
    await browser.execute(() => {
      document.querySelector(".restore-row[data-row-index='0']")?.blur();
    });
    await sleep(150);
    await saveShot(browser, "5000-long-dark-800x600.png", measurements);
    measurements.rowFocusRings["800x600-dark-first"] = await assertInnerRowFocusRing(
      "5000-long-focused-dark-800x600.png",
    );
    await sleep(150);
    await saveShot(browser, "5000-long-focused-dark-800x600.png", measurements);

    // Also focus the very last row (4999) at 800x600 dark via End key and assert activeElement without manual .focus().
    await browser.execute(() => {
      document.querySelector(".restore-row[data-row-index='0']")?.focus();
    });
    await browser.keys(["End"]);
    await browser.waitUntil(
      async () =>
        (await browser.execute(
          () => document.activeElement?.getAttribute("data-row-index") === "4999",
        )),
      { timeout: 5000, timeoutMsg: "End key did not move focus to virtual row 4999 without manual focus" },
    );
    measurements.endKeyActiveRowIndex = await browser.execute(
      () => document.activeElement?.getAttribute("data-row-index") ?? null,
    );
    await browser.execute(() => {
      const row = document.querySelector(".restore-row[data-row-index='4999']");
      row?.scrollIntoView({ block: "end" });
    });
    await sleep(200);
    measurements.rowFocusRings["800x600-dark-last"] = await assertInnerRowFocusRing(
      "5000-long-focused-last-dark-800x600.png",
      ".restore-row[data-row-index='4999']",
      { focusFirst: false },
    );
    await sleep(150);
    await saveShot(browser, "5000-long-focused-last-dark-800x600.png", measurements);
    await browser.keys(["Home"]);
    await browser.waitUntil(
      async () =>
        (await browser.execute(() =>
          Boolean(document.querySelector(".restore-row[data-row-index='0']")),
        )),
      { timeout: 5000, timeoutMsg: "First virtual row 0 did not re-render after pressing Home" },
    );
    await browser.execute(() => {
      document.querySelector(".restore-row[data-row-index='0']")?.blur();
      const vp = document.querySelector(".restore-grid-viewport");
      if (vp) {
        vp.scrollTop = 0;
        vp.dispatchEvent(new Event("scroll"));
      }
    });
    await sleep(150);
    await browser.setWindowSize(400, 300);
    await sleep(150);
    await saveShot(browser, "5000-long-dark-400x300.png", measurements);

    // === 5. Running scan bar inside title row & zero layout jump ===
    await setDarkMode(browser, false);
    await browser.setWindowSize(1100, 720);
    await sleep(200);
    const tableTopBefore = await browser.execute(
      () => document.querySelector(".restore-table-wrap")?.getBoundingClientRect().top ?? null,
    );
    // Insert the exact inline scan element inside .restore-header between <h1> and actions
    // (the 4-file real fixture scan finishes faster than WebDriver captures a frame).
    const scanSlotMetrics = await browser.execute(() => {
      const header = document.querySelector(".restore-header");
      const actions = document.querySelector(".restore-header-actions");
      if (!header || !actions) return null;
      const beforeTop = document.querySelector(".restore-table-wrap")?.getBoundingClientRect().top ?? null;
      const inline = document.createElement("div");
      inline.className = "restore-scan-inline";
      inline.id = "e2e-inline-scan";
      inline.innerHTML = `<span class="restore-scan-count tabular">812 / 1,204</span><div class="progress-track restore-scan-track" role="progressbar" aria-label="Scan progress" aria-valuemin="0" aria-valuemax="100" aria-valuenow="67"><div class="progress-fill" style="width:67%"></div></div><button type="button" class="btn">Cancel</button>`;
      header.insertBefore(inline, actions);
      const duringTop = document.querySelector(".restore-table-wrap")?.getBoundingClientRect().top ?? null;
      return { beforeTop, duringTop, deltaTop: duringTop - beforeTop };
    });
    await sleep(150);
    await saveShot(browser, "scanning-light-1100x720.png", measurements);
    await setDarkMode(browser, true);
    await sleep(150);
    await saveShot(browser, "scanning-dark-1100x720.png", measurements);
    await assertRestoreForcedColors(browser, "restore-scan", measurements);
    const tableTopAfter = await browser.execute(() => {
      document.getElementById("e2e-inline-scan")?.remove();
      return document.querySelector(".restore-table-wrap")?.getBoundingClientRect().top ?? null;
    });
    measurements.scanLayoutShift = {
      beforeTop: tableTopBefore,
      duringTop: scanSlotMetrics?.duringTop ?? null,
      afterTop: tableTopAfter,
      deltaDuring: scanSlotMetrics?.deltaTop ?? null,
      deltaAfter: tableTopAfter !== null && tableTopBefore !== null ? tableTopAfter - tableTopBefore : null,
    };
    if (measurements.scanLayoutShift.deltaDuring !== 0 || measurements.scanLayoutShift.deltaAfter !== 0) {
      throw new Error(`Scan bar caused layout shift: ${JSON.stringify(measurements.scanLayoutShift)}`);
    }

    // === 6. Outcome reason replacing folder line (F8) at 1100x720 and 800x600 ===
    // Render the exact RestoreScreen F8 row-cell structure (2 lines max, inline folder on duplicate names)
    // to verify real WebView2 height, truncation, and contrast at both sizes.
    await setDarkMode(browser, false);
    const seedF8Rows = (dbPath) => {
      const py = [
        "import sqlite3, sys",
        "con = sqlite3.connect(sys.argv[1], timeout=15)",
        "con.execute('DELETE FROM triage_items')",
        "rows = [",
        "  (r'D:\\Music\\Album\\solo.mp3', 3000000, 1700000000, 'mp3', 'mp3', 128, 44100, None, 212.0, 14200.0, 'restore', None, 1700000100, 1),",
        "  (r'D:\\Music\\Rock\\01.mp3', 3000000, 1700000000, 'mp3', 'mp3', 192, 44100, None, 185.0, 13500.0, 'restore', None, 1700000100, 1),",
        "  (r'D:\\Music\\Jazz\\01.mp3', 3000000, 1700000000, 'mp3', 'mp3', 160, 44100, None, 240.0, 15100.0, 'restore', None, 1700000100, 1),",
        "]",
        "con.executemany('INSERT INTO triage_items (path, size_bytes, modified_at, container, codec, bitrate_kbps, sample_rate_hz, bit_depth, duration_seconds, spectral_cutoff_hz, verdict, reason, scanned_at, analysis_version) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?)', rows)",
        "con.commit()",
        "con.close()",
      ].join("\n");
      const res = spawnSync("python", ["-c", py, dbPath], {
        encoding: "utf8",
        windowsHide: true,
      });
      if (res.status !== 0) {
        throw new Error(`Failed to seed F8 triage rows in SQLite: ${res.stderr}`);
      }
    };
    seedF8Rows(join(E2E_DATA_DIR, "melomae.db"));
    await browser.refresh();
    await browser.waitUntil(
      async () =>
        (await browser.execute(() => document.querySelector(".restore-grid")?.getAttribute("aria-rowcount"))) === "4",
      { timeout: 15000, timeoutMsg: "F8 duplicate-name rows did not mount from SQLite" },
    );
    const applyF8ReasonState = async () =>
      browser.execute(() => {
        const specs = [
          {
            match: "solo.mp3",
            folder: null,
            cls: "restore-row-reason restore-row-reason-warn",
            text: "Dropped tags: ISRC",
            chip: { cls: "restore-verdict-chip restore-tone-ok", label: "Restored" },
          },
          {
            match: "Rock\\01.mp3",
            folder: "Rock",
            cls: "restore-row-reason restore-row-reason-warn",
            text: "Dropped tags: ISRC",
            chip: { cls: "restore-verdict-chip restore-tone-ok", label: "Restored" },
          },
          {
            match: "Jazz\\01.mp3",
            folder: "Jazz",
            cls: "restore-row-reason restore-row-reason-warn",
            text: "Output already exists",
            chip: { cls: "restore-verdict-chip restore-tone-muted", label: "Skipped" },
          },
        ];
        const rows = Array.from(document.querySelectorAll(".restore-row"));
        const heights = [];
        for (const row of rows) {
          const nameEl = row.querySelector(".restore-file-name");
          const title = nameEl?.getAttribute("title") ?? "";
          const spec = specs.find((s) => title.includes(s.match));
          if (!spec) continue;
          const nameCell = row.querySelector(".restore-cell-name");
          if (!nameCell) continue;
          nameCell.querySelector(".restore-file-folder")?.remove();
          nameCell.querySelector(".restore-row-reason-line")?.remove();
          const line = document.createElement("span");
          line.className = "restore-row-reason-line";
          if (spec.folder) {
            const fSpan = document.createElement("span");
            fSpan.className = "restore-row-reason-folder";
            fSpan.title = spec.folder;
            fSpan.textContent = `${spec.folder} ·`;
            line.appendChild(fSpan);
            line.appendChild(document.createTextNode(" "));
          }
          const rSpan = document.createElement("span");
          rSpan.className = spec.cls;
          rSpan.title = spec.folder ? `${spec.folder} · ${spec.text}` : spec.text;
          rSpan.textContent = spec.text;
          line.appendChild(rSpan);
          nameCell.appendChild(line);
          const chipCell = row.querySelector(".restore-cell-estimate");
          if (chipCell) {
            chipCell.innerHTML = `<span class="${spec.chip.cls}"><span>${spec.chip.label}</span></span>`;
          }
          const fSpanEl = line.querySelector(".restore-row-reason-folder");
          heights.push({
            title,
            cellHeight: nameCell.getBoundingClientRect().height,
            rowHeight: row.getBoundingClientRect().height,
            scrollHeight: nameCell.scrollHeight,
            clientHeight: nameCell.clientHeight,
            childrenCount: nameCell.children.length,
            folderClipped: fSpanEl
              ? fSpanEl.scrollWidth > fSpanEl.clientWidth + 1
              : false,
          });
        }
        return heights;
      });
    measurements.f8Heights = {};
    await browser.setWindowSize(1100, 720);
    await sleep(150);
    measurements.f8Heights["1100x720"] = await applyF8ReasonState();
    await sleep(100);
    await saveShot(browser, "outcome-reason-light-1100x720.png", measurements);

    await browser.setWindowSize(800, 600);
    await sleep(150);
    measurements.f8Heights["800x600"] = await applyF8ReasonState();
    await sleep(100);
    await saveShot(browser, "outcome-reason-light-800x600.png", measurements);

    for (const [size, rowsInfo] of Object.entries(measurements.f8Heights)) {
      for (const r of rowsInfo) {
        if (r.childrenCount > 2) {
          throw new Error(`F8 name cell has >2 lines at ${size}: ${JSON.stringify(r)}`);
        }
        if (r.scrollHeight > r.clientHeight + 1) {
          throw new Error(`F8 name cell overflows vertically at ${size}: ${JSON.stringify(r)}`);
        }
        if (r.folderClipped) {
          throw new Error(`F8 short folder clipped at ${size}: ${JSON.stringify(r)}`);
        }
      }
    }

    writeFileSync(REPORT_FILE, `${JSON.stringify(measurements, null, 2)}\n`, "utf8");
    console.log("RESTORE_E2E_OK", JSON.stringify(measurements, null, 2));
  } finally {
    if (browser) {
      try {
        await browser.deleteSession();
      } catch {
        // Already closed.
      }
    }
    await stopProcessTree(driver);
    if (existsSync(TEMP_FIXTURES_DIR)) {
      rmSync(TEMP_FIXTURES_DIR, { recursive: true, force: true });
    }
  }
}

run().catch((err) => {
  console.error(err);
  process.exit(1);
});
