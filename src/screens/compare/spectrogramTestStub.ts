// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import { commands } from "../../bindings";

export type CompareSpectrogramStub = {
  columns: number;
  rows: number;
  maxHz: number;
  source: string;
  restored: string;
};

/**
 * Installs a test-only stub of commands.getCompareSpectrogram onto the
 * imported bindings object so tests route through the mocked Tauri invoke
 * without editing the generated src/bindings.ts file.
 */
export function installSpectrogramStub(
  invokeFn: (cmd: string, args?: unknown) => Promise<unknown>,
): void {
  (commands as Record<string, unknown>).getCompareSpectrogram = () =>
    invokeFn("get_compare_spectrogram");
}

function bytesToBase64(bytes: Uint8Array): string {
  let binary = "";
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return btoa(binary);
}

/** Deterministic PRNG (Mulberry32) so tests and screenshots reproduce identically. */
function mulberry32(seed: number): () => number {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

/**
 * Generates a realistic musical spectrogram pair:
 * - Source: low-passed pink-ish noise, bass/chord notes, harmonics, and drum
 *   transients with a sharp MP3-like cutoff around 15.8 kHz.
 * - Restored: identical below the cutoff, with plausible generated upper-band
 *   harmonics, transient sparkle, and airy noise extending up to 22.05 kHz.
 */
export function makeSyntheticSpectrogram(options?: {
  columns?: number;
  rows?: number;
  maxHz?: number;
  cutoffHz?: number;
  seed?: number;
}): CompareSpectrogramStub {
  const columns = options?.columns ?? 600;
  const rows = options?.rows ?? 160;
  const maxHz = options?.maxHz ?? 22050;
  const cutoffHz = options?.cutoffHz ?? 15800;
  const rng = mulberry32(options?.seed ?? 20270101);

  const sourceBytes = new Uint8Array(columns * rows);
  const restoredBytes = new Uint8Array(columns * rows);

  // Chord progression frequencies (Hz) across 8 bars of a song.
  const chordRoots = [110, 146.83, 130.81, 164.81, 110, 123.47, 146.83, 98.0];
  const beatPeriod = columns / 32;

  for (let x = 0; x < columns; x += 1) {
    const tNorm = x / Math.max(1, columns - 1);
    // Gentle song envelope: intro fade-in, louder chorus middle, outro fade-out.
    const songEnv =
      tNorm < 0.08
        ? 0.55 + (tNorm / 0.08) * 0.45
        : tNorm > 0.9
          ? 0.45 + ((1 - tNorm) / 0.1) * 0.55
          : tNorm > 0.35 && tNorm < 0.72
            ? 1.0
            : 0.85;

    const barIdx = Math.min(chordRoots.length - 1, Math.floor(tNorm * chordRoots.length));
    const root = chordRoots[barIdx];
    const beatPhase = (x % beatPeriod) / beatPeriod;
    const isHit = beatPhase < 0.12;
    const hitEnv = Math.exp(-beatPhase * 14);
    const isSnare = Math.floor(x / beatPeriod) % 2 === 1 && beatPhase < 0.18;
    const snareEnv = isSnare ? Math.exp(-beatPhase * 10) : 0;

    // Slow melodic contour moving between 1 kHz and 4.5 kHz.
    const melodyHz = 1200 + 950 * Math.sin(tNorm * Math.PI * 5) + 450 * Math.sin(tNorm * Math.PI * 13);

    for (let r = 0; r < rows; r += 1) {
      const hz = ((r + 0.5) / rows) * maxHz;
      const noise = rng();

      // Base pink-ish spectral tilt (-100 dBFS = 0, 0 dBFS = 255).
      const tiltDb = -46 - 24 * Math.log10(1 + hz / 1200);
      let levelDb = tiltDb + (noise - 0.5) * 14;

      // Kick / bass foundation.
      if (hz < 220) {
        levelDb += 22 * Math.exp(-hz / 110) + (isHit ? 10 * hitEnv : 0);
      }

      // Harmonic chord stack.
      const chordPitches = [root, root * 1.2, root * 1.5, root * 2.0, root * 3.0];
      for (const pitch of chordPitches) {
        for (let h = 1; h <= 6; h += 1) {
          const hHz = pitch * h;
          if (hHz > maxHz) {
            break;
          }
          const dist = Math.abs(hz - hHz) / (180 + hHz * 0.015);
          if (dist < 2.2) {
            const amp = (24 - h * 2.6) * Math.exp(-dist * dist * 1.6);
            levelDb = Math.max(levelDb, -42 + amp);
          }
        }
      }

      // Lead voice / melody band with overtones.
      for (let h = 1; h <= 4; h += 1) {
        const mHz = melodyHz * h;
        if (mHz > maxHz) {
          break;
        }
        const dist = Math.abs(hz - mHz) / (160 + mHz * 0.012);
        if (dist < 2.4) {
          levelDb = Math.max(levelDb, -20 - h * 7 + 16 * Math.exp(-dist * dist * 1.8));
        }
      }

      // Snare / hi-hat broadband bursts.
      levelDb += snareEnv * (8 + 8 * noise) * Math.exp(-Math.abs(hz - 4200) / 7000);
      if (isHit && hz > 5000) {
        levelDb += hitEnv * (6 + 9 * noise);
      }

      // Apply song dynamics.
      levelDb += (songEnv - 1) * 18;

      // Upper-band restored version keeps continuous spectrum with natural high-freq rolloff.
      const highRolloffDb = hz > cutoffHz ? -((hz - cutoffHz) / 6250) * 12 : 0;
      const restoredDb = Math.max(-100, Math.min(0, levelDb + highRolloffDb));

      // Source applies a brickwall-like MP3 low-pass filter near cutoffHz.
      let sourceDb = restoredDb;
      if (hz > cutoffHz - 600) {
        const transition = (hz - (cutoffHz - 600)) / 900;
        const clamped = Math.max(0, Math.min(1, transition));
        // Smooth steep drop to near-silence (-98 dBFS floor) above cutoff.
        sourceDb = restoredDb - clamped * clamped * 76;
        if (hz > cutoffHz + 300) {
          sourceDb = -99 + rng() * 2;
        }
      }
      sourceDb = Math.max(-100, Math.min(0, sourceDb));

      const idx = x * rows + r;
      sourceBytes[idx] = Math.round(((sourceDb + 100) / 100) * 255);
      restoredBytes[idx] = Math.round(((restoredDb + 100) / 100) * 255);
    }
  }

  return {
    columns,
    rows,
    maxHz,
    source: bytesToBase64(sourceBytes),
    restored: bytesToBase64(restoredBytes),
  };
}
