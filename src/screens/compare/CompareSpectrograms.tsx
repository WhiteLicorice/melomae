// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import { useEffect, useMemo, useRef, useState, type CSSProperties } from "react";

import {
  buildColorRamp,
  buildDisplayLut,
  buildFrequencyTicks,
  decodeBase64Bytes,
  pairMaxByte,
  readSpectrogramPalette,
  renderSpectrogramCanvas,
  type CompareSpectrogram,
} from "./spectrogram";

interface CompareSpectrogramsProps {
  spectrogram: CompareSpectrogram | null;
  progressRatio: number;
}

const DEFAULT_MAX_HZ = 22050;

export function CompareSpectrograms({
  spectrogram,
  progressRatio,
}: CompareSpectrogramsProps) {
  const rowRef = useRef<HTMLDivElement | null>(null);
  const sourceCanvasRef = useRef<HTMLCanvasElement | null>(null);
  const restoredCanvasRef = useRef<HTMLCanvasElement | null>(null);

  const [themeVersion, setThemeVersion] = useState(0);
  const [sizeVersion, setSizeVersion] = useState(0);

  const decoded = useMemo(() => {
    if (spectrogram === null) {
      return null;
    }
    const { columns, rows, maxHz } = spectrogram;
    if (
      !Number.isFinite(columns) ||
      !Number.isFinite(rows) ||
      !Number.isFinite(maxHz) ||
      columns <= 0 ||
      rows <= 0 ||
      maxHz <= 0
    ) {
      return null;
    }
    const source = decodeBase64Bytes(spectrogram.source);
    const restored = decodeBase64Bytes(spectrogram.restored);
    const expected = columns * rows;
    if (
      source === null ||
      restored === null ||
      source.length < expected ||
      restored.length < expected
    ) {
      return null;
    }
    return { columns, rows, maxHz, source, restored };
  }, [spectrogram]);

  const ticks = useMemo(
    () => buildFrequencyTicks(decoded?.maxHz ?? DEFAULT_MAX_HZ),
    [decoded?.maxHz],
  );

  // Redraw only when the OS theme or forced-colors mode changes.
  useEffect(() => {
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
      return;
    }
    const darkMq = window.matchMedia("(prefers-color-scheme: dark)");
    const forcedMq = window.matchMedia("(forced-colors: active)");
    const onChange = () => setThemeVersion((v) => v + 1);
    darkMq.addEventListener?.("change", onChange);
    forcedMq.addEventListener?.("change", onChange);
    return () => {
      darkMq.removeEventListener?.("change", onChange);
      forcedMq.removeEventListener?.("change", onChange);
    };
  }, []);

  // Redraw when frame dimensions change (window resize, zoom, or reflow).
  useEffect(() => {
    const node = sourceCanvasRef.current;
    if (!node || typeof ResizeObserver === "undefined") {
      return;
    }
    let lastW = Math.round(node.getBoundingClientRect().width);
    let lastH = Math.round(node.getBoundingClientRect().height);
    const observer = new ResizeObserver((entries) => {
      const entry = entries[0];
      if (!entry) {
        return;
      }
      const nextW = Math.round(entry.contentRect.width);
      const nextH = Math.round(entry.contentRect.height);
      if (nextW !== lastW || nextH !== lastH) {
        lastW = nextW;
        lastH = nextH;
        setSizeVersion((v) => v + 1);
      }
    });
    observer.observe(node);
    return () => observer.disconnect();
  }, []);

  // Paint canvases once per (song, theme, size). Never runs on playback ticks.
  useEffect(() => {
    const host = rowRef.current;
    const sourceCanvas = sourceCanvasRef.current;
    const restoredCanvas = restoredCanvasRef.current;
    if (!host || !sourceCanvas || !restoredCanvas) {
      return;
    }
    if (decoded === null) {
      renderSpectrogramCanvas(sourceCanvas, null, 0, 0, new Uint8Array(256 * 3));
      renderSpectrogramCanvas(restoredCanvas, null, 0, 0, new Uint8Array(256 * 3));
      return;
    }
    const palette = readSpectrogramPalette(host);
    const lut = buildDisplayLut(
      buildColorRamp(palette.bg, palette.mid, palette.hi),
      pairMaxByte(decoded.source, decoded.restored),
    );
    renderSpectrogramCanvas(
      sourceCanvas,
      decoded.source,
      decoded.columns,
      decoded.rows,
      lut,
    );
    renderSpectrogramCanvas(
      restoredCanvas,
      decoded.restored,
      decoded.columns,
      decoded.rows,
      lut,
    );
  }, [decoded, themeVersion, sizeVersion]);

  const clampedRatio = Number.isFinite(progressRatio)
    ? Math.max(0, Math.min(1, progressRatio))
    : 0;

  return (
    <div
      ref={rowRef}
      className="compare-spec-row"
      style={{ "--compare-progress-ratio": String(clampedRatio) } as CSSProperties}
    >
      <div className="compare-spec-axis" aria-hidden="true">
        {ticks.map((tick) => (
          <span
            key={tick.hz}
            className={
              tick.hz === 0
                ? "compare-spec-tick compare-spec-tick-zero tabular"
                : "compare-spec-tick tabular"
            }
            style={tick.hz === 0 ? undefined : { top: `${tick.topPct}%` }}
          >
            {tick.label}
          </span>
        ))}
      </div>

      <div className="compare-spec-frame">
        <canvas
          ref={sourceCanvasRef}
          className="compare-spec-canvas"
          role="img"
          aria-label="Source spectrogram"
        />
        {ticks
          .filter((tick) => tick.hz > 0)
          .map((tick) => (
            <span
              key={tick.hz}
              className="compare-spec-gridline"
              style={{ top: `${tick.topPct}%` }}
              aria-hidden="true"
            />
          ))}
        <span className="compare-spec-playhead" aria-hidden="true" />
      </div>

      <div className="compare-spec-frame">
        <canvas
          ref={restoredCanvasRef}
          className="compare-spec-canvas"
          role="img"
          aria-label="Restored spectrogram"
        />
        {ticks
          .filter((tick) => tick.hz > 0)
          .map((tick) => (
            <span
              key={tick.hz}
              className="compare-spec-gridline"
              style={{ top: `${tick.topPct}%` }}
              aria-hidden="true"
            />
          ))}
        <span className="compare-spec-playhead" aria-hidden="true" />
      </div>
    </div>
  );
}
