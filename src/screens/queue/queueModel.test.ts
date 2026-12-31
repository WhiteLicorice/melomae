import { describe, expect, it } from "vitest";

import { VERDICT_META, VERDICT_ORDER } from "../restore/triageModel";
import {
  STALL_TIMEOUT_MS,
  deriveQueueItems,
  formatBitrateCodec,
  formatEta,
  friendlyJobError,
  friendlyLocationError,
  parseProvenanceDevice,
  smoothEta,
  stageMeta,
  verdictDisplay,
} from "./queueModel";

describe("queueModel", () => {
  it("uses a stall threshold grounded in slow CPU chunk time (> 71 s)", () => {
    expect(STALL_TIMEOUT_MS).toBe(180_000);
    expect(STALL_TIMEOUT_MS).toBeGreaterThan(72_000);
  });

  it("formats ETA by rounding up and shows a dash before measurement", () => {
    expect(formatEta(null)).toBe("—");
    expect(formatEta(undefined)).toBe("—");
    expect(formatEta(Number.NaN)).toBe("—");
    expect(formatEta(-5)).toBe("—");
    expect(formatEta(0)).toBe("0 s");
    expect(formatEta(41)).toBe("45 s");
    expect(formatEta(60)).toBe("1 min");
    expect(formatEta(61)).toBe("2 min");
    expect(formatEta(11 * 60 + 1)).toBe("12 min");
    expect(formatEta(65 * 60)).toBe("1 hr 5 min");
  });

  it("smooths ETA updates without jumping wildly and resets when requested", () => {
    // First measurement adopts the reading directly.
    expect(smoothEta(null, 720, false)).toBe(720);
    // Single fast chunk does not drop a 12 min CPU estimate down to 2 min.
    const damped = smoothEta(720, 120, false);
    expect(damped).toBeGreaterThan(450);
    expect(damped).toBeLessThan(720);
    // Reset (e.g. GPU fallback to CPU) immediately adopts the new measurement.
    expect(smoothEta(120, 720, true)).toBe(720);
    expect(smoothEta(120, null, true)).toBeNull();
  });

  it("maps raw Rust error strings to plain user messages with no raw leak", () => {
    const rawDecode = "decode error: symphonia invalid frame header at offset 0x42";
    const msg = friendlyJobError(rawDecode);
    expect(msg).not.toContain("symphonia");
    expect(msg).not.toContain("0x42");
    expect(msg).toMatch(/read/i);

    const rawOom = "inference error: InsufficientMemory: need 9.2 GB, free 4.1 GB";
    expect(friendlyJobError(rawOom)).toMatch(/memory/i);
    expect(friendlyJobError(rawOom)).not.toContain("InsufficientMemory");

    const rawIo = "encode error: permission denied opening D:\\out\\track.flac";
    expect(friendlyJobError(rawIo)).toMatch(/write/i);
    expect(friendlyJobError(rawIo)).not.toContain("D:\\out\\track.flac");

    expect(friendlyJobError("panicked at src/foo.rs:12")).not.toContain("foo.rs");
    expect(friendlyJobError(null)).toMatch(/failed/i);
  });

  it("parses device from provenance and formats codec/bitrate/verdict", () => {
    expect(
      parseProvenanceDevice(
        "melomae=0.1.0 model=apollo sha256=abc device=gpu chunk=20/1/1 date=2026-12-30T00:00:00Z",
      ),
    ).toBe("gpu");
    expect(parseProvenanceDevice("melomae=0.1.0 model=none device=cpu")).toBe("cpu");
    expect(parseProvenanceDevice(null)).toBeNull();

    expect(formatBitrateCodec("mp3", 128)).toBe("MP3 · 128 kb/s");
    expect(formatBitrateCodec("flac", null)).toBe("FLAC");
    expect(formatBitrateCodec(null, null)).toBeNull();

    expect(verdictDisplay("restore")).toEqual({ label: "Can restore", shape: "●" });
    expect(verdictDisplay("lossless")).toEqual({
      label: "Already full bandwidth",
      shape: "■",
    });
  });

  it("computes 1-based monotonic whole-file progress across stereo channels (F1)", () => {
    const makeStream = (seq: number, channel: number, chunk: number, chunks: number, channels: number) => ({
      key: "batch:1",
      jobId: 1,
      attemptId: 1,
      lastSeq: seq,
      latest: {
        jobId: 1,
        runKind: "batch" as const,
        attemptId: 1,
        seq,
        stage: "restoring" as const,
        payload: {
          kind: "batchProgress" as const,
          event: { jobId: 1, stage: "restoring" as const, channel, chunk, chunks, channels },
        },
      },
      latestByStage: {},
      fallbackMessage: null,
    });
    const base = {
      jobs: [{ id: 1, inputPath: "D:\\a.mp3", restoreEnabled: true, state: "restoring" as const, createdAt: 1, unsupportedFields: [], clamped: 0 }],
      triageByPath: new Map(),
      etaByJob: new Map(),
      outcomesByJob: new Map(),
      appDevice: null,
      stalledJobIds: new Set<number>(),
    };

    const first = deriveQueueItems({ ...base, streams: { "batch:1": makeStream(1, 0, 0, 12, 2) } }).items[0];
    expect(first.chunkLabel).toBe("1 / 24");
    expect(first.percent).toBe(4);

    const endCh0 = deriveQueueItems({ ...base, streams: { "batch:1": makeStream(2, 0, 11, 12, 2) } }).items[0];
    expect(endCh0.chunkLabel).toBe("12 / 24");
    expect(endCh0.percent).toBe(50);

    const startCh1 = deriveQueueItems({ ...base, streams: { "batch:1": makeStream(3, 1, 0, 12, 2) } }).items[0];
    expect(startCh1.chunkLabel).toBe("13 / 24");
    expect(startCh1.percent).toBe(54);

    const endCh1 = deriveQueueItems({ ...base, streams: { "batch:1": makeStream(4, 1, 11, 12, 2) } }).items[0];
    expect(endCh1.chunkLabel).toBe("24 / 24");
    expect(endCh1.percent).toBe(100);
  });

  it("shows no stale restoring ETA during Writing or Tagging (F8)", () => {
    const base = {
      jobs: [{ id: 1, inputPath: "D:\\a.mp3", restoreEnabled: true, state: "restoring" as const, createdAt: 1, unsupportedFields: [], clamped: 0 }],
      triageByPath: new Map(),
      etaByJob: new Map([[1, { attemptId: 1, smoothedSeconds: 420, hadFallback: false }]]),
      outcomesByJob: new Map(),
      appDevice: null,
      stalledJobIds: new Set<number>(),
    };
    const stream = {
      key: "batch:1",
      jobId: 1,
      attemptId: 1,
      lastSeq: 5,
      latest: {
        jobId: 1,
        runKind: "batch" as const,
        attemptId: 1,
        seq: 5,
        stage: "encoding" as const,
        payload: {
          kind: "batchProgress" as const,
          event: { jobId: 1, stage: "encoding" as const, etaSeconds: null },
        },
      },
      latestByStage: {},
      fallbackMessage: null,
    };
    const item = deriveQueueItems({ ...base, streams: { "batch:1": stream } }).items[0];
    expect(item.stageLabel).toBe("Writing");
    expect(item.etaText).toBe("—");
  });

  it("maps revealJobOutput errors to short plain messages without paths (F9)", () => {
    const gone = friendlyLocationError({
      code: "job_output_gone",
      message: "output file is gone: D:\\Out\\secret\\track.flac",
      detail: "missing D:\\Out\\secret\\track.flac",
    });
    expect(gone).toBe("Could not open file location. The output file is missing.");
    expect(gone).not.toContain("D:\\");

    const none = friendlyLocationError({
      code: "job_no_output",
      message: "job 4 has no output path",
      detail: "null output_path",
    });
    expect(none).toBe("Could not open file location. No output file exists.");
  });

  it("shares verdict labels with VERDICT_META and uses slashed-ring for cancelled stage", () => {
    for (const verdict of VERDICT_ORDER) {
      expect(verdictDisplay(verdict).label).toBe(VERDICT_META[verdict].label);
    }
    expect(stageMeta("cancelled")).toEqual({
      label: "Cancelled",
      bucket: "cancelled",
      tone: "muted",
      shape: "slashed-ring",
    });
  });
});
