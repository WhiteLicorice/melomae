// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import { describe, expect, it } from "vitest";

import type { DeviceSetting, Envelope, JobOutcomeView } from "../../bindings";
import { applyEnvelope, createBridgeState, type TrackedStream } from "../../bridge/reducer";
import { VERDICT_META, VERDICT_ORDER } from "../restore/triageModel";
import {
  MIN_ETA_STEP_SECONDS,
  STALL_TIMEOUT_MS,
  deriveQueueItems,
  formatBitrateCodec,
  formatEta,
  friendlyJobError,
  friendlyLocationError,
  parseProvenanceDevice,
  remainingSecondsFromEnd,
  smoothEtaEndMs,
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

  it("smooths expected end time, counts down with the clock, and ignores small upward jitter", () => {
    expect(MIN_ETA_STEP_SECONDS).toBe(5);
    const t0 = 1_000_000;

    // No value before the first report.
    expect(smoothEtaEndMs(null, null, t0, false)).toBeNull();
    expect(remainingSecondsFromEnd(null, t0)).toBeNull();

    // First report adopts expected end time directly.
    const end1 = smoothEtaEndMs(null, 65, t0, false);
    expect(end1).toBe(t0 + 65_000);
    expect(formatEta(remainingSecondsFromEnd(end1, t0))).toBe("2 min");

    // Counts down between reports and never falls below the smallest step while running.
    expect(formatEta(remainingSecondsFromEnd(end1, t0 + 10_000))).toBe("55 s");
    expect(formatEta(remainingSecondsFromEnd(end1, t0 + 25_000))).toBe("40 s");
    expect(formatEta(remainingSecondsFromEnd(end1, t0 + 70_000))).toBe("5 s");

    // Small upward jitter (<= 15%) does not push the end time later.
    const endJitter = smoothEtaEndMs(end1, 60, t0 + 10_000, false); // prevRem=55s, new=60s (+9%)
    expect(endJitter).toBe(end1);

    // Real slowdown (> 15%) shows within two reports.
    const endSlow1 = smoothEtaEndMs(end1, 130, t0 + 10_000, false); // prevRem=55s, new=130s
    const endSlow2 = smoothEtaEndMs(endSlow1, 125, t0 + 15_000, false);
    expect(remainingSecondsFromEnd(endSlow2, t0 + 15_000)!).toBeGreaterThan(100);

    // New job / GPU fallback resets fresh.
    expect(smoothEtaEndMs(endSlow2, 720, t0 + 20_000, true)).toBe(t0 + 20_000 + 720_000);
    expect(smoothEtaEndMs(endSlow2, null, t0 + 20_000, true)).toBeNull();
  });

  it("shows a dash in the sleep gap and adopts the next report at once", () => {
    const t0 = 1_000_000;
    const end = smoothEtaEndMs(null, 300, t0, false);
    const wake = t0 + 3_600_000;
    expect(remainingSecondsFromEnd(end, wake, false, t0, wake)).toBeNull();
    expect(formatEta(remainingSecondsFromEnd(end, wake, false, t0, wake))).toBe("—");

    const adopted = smoothEtaEndMs(end, 240, wake, false, t0);
    expect(adopted).toBe(wake + 240_000);
    expect(remainingSecondsFromEnd(adopted, wake)).toBe(240);
  });

  it("adopts a small wake report at once after a long sleep", () => {
    const t0 = 1_000_000;
    const end = smoothEtaEndMs(null, 300, t0, false);
    const wake = t0 + 3_600_000;
    const adopted = smoothEtaEndMs(end, 30, wake, false, t0);
    expect(adopted).toBe(wake + 30_000);
    expect(remainingSecondsFromEnd(adopted, wake)).toBe(30);
  });

  it("shows a dash in the clock-back gap and adopts the next report at once", () => {
    const t0 = 1_000_000;
    const end = smoothEtaEndMs(null, 300, t0, false);
    const backNow = t0 - 3_600_000;
    expect(remainingSecondsFromEnd(end, backNow, false, t0)).toBeNull();
    expect(formatEta(remainingSecondsFromEnd(end, backNow, false, t0))).toBe("—");

    const adopted = smoothEtaEndMs(end, 290, backNow, false, t0);
    expect(adopted).toBe(backNow + 290_000);
    expect(remainingSecondsFromEnd(adopted, backNow)).toBe(290);
  });

  it("adopts the next report at once after a forward clock jump past the end", () => {
    const t0 = 1_000_000;
    const end = smoothEtaEndMs(null, 65, t0, false);
    const fwd = t0 + 155_000;
    expect(remainingSecondsFromEnd(end, fwd, false, t0, fwd)).toBeNull();

    const adopted = smoothEtaEndMs(end, 200, fwd, false, t0);
    expect(adopted).toBe(fwd + 200_000);
  });

  it("holds the five second floor through a slow final chunk with no tick jump", () => {
    const t0 = 1_000_000;
    const end = smoothEtaEndMs(null, 90, t0, false);
    expect(end).not.toBeNull();
    const endMs = end as number;
    for (let now = t0; now <= t0 + 170_000; now += 1_000) {
      expect(remainingSecondsFromEnd(endMs, now, false, t0, null)).not.toBeNull();
    }
    expect(remainingSecondsFromEnd(endMs, endMs - 10_000, false, t0, null)).toBe(10);
    expect(remainingSecondsFromEnd(endMs, endMs + 61_000, false, t0, null)).toBe(5);
  });

  it("shows no dash when a throttled tick gap returns with the end still ahead", () => {
    const t0 = 1_000_000;
    const end = smoothEtaEndMs(null, 300, t0, false);
    expect(remainingSecondsFromEnd(end, t0 + 60_000, false, t0, t0 + 60_000)).toBe(240);
    expect(remainingSecondsFromEnd(end, t0 + 120_000, false, t0, t0 + 60_000)).toBe(180);
    expect(remainingSecondsFromEnd(end, t0 + 100_000, false, t0, t0 + 100_000)).toBe(200);
  });

  it("keeps the smooth value for a small backward jitter inside the tolerance", () => {
    const t0 = 1_000_000;
    const end1 = smoothEtaEndMs(null, 65, t0, false);
    const end2 = smoothEtaEndMs(end1, 50, t0 + 7_000, false, t0 + 10_000);
    expect(end2).toBe(t0 + 61_000);
    expect(end2).not.toBe(t0 + 57_000);
    expect(remainingSecondsFromEnd(end2, t0 + 7_000, false, t0 + 10_000)).toBe(54);
  });

  it("shows a dash for an active job in the sleep gap", () => {
    const t0 = 1_000_000;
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
        stage: "restoring" as const,
        payload: {
          kind: "batchProgress" as const,
          event: {
            jobId: 1,
            stage: "restoring" as const,
            channel: 0,
            chunk: 0,
            chunks: 4,
            channels: 1,
            etaSeconds: 300,
          },
        },
      },
      latestByStage: {},
      fallbackMessage: null,
    };
    const derived = deriveQueueItems({
      jobs: [
        {
          id: 1,
          inputPath: "D:\\a.mp3",
          restoreEnabled: true,
          state: "restoring" as const,
          createdAt: 1,
          unsupportedFields: [],
          clamped: 0,
        },
      ],
      triageByPath: new Map(),
      etaByJob: new Map([
        [
          1,
          {
            attemptId: 1,
            endTimeMs: t0 + 300_000,
            lastReportNowMs: t0,
            exactZero: false,
            hadFallback: false,
          },
        ],
      ]),
      outcomesByJob: new Map(),
      streams: { "batch:1": stream },
      appDevice: null,
      stalledJobIds: new Set<number>(),
      nowMs: t0 + 3_600_000,
      tickJumpedAtMs: t0 + 3_600_000,
    });
    expect(derived.items[0].etaText).toBe("—");
  });

  it("tracks the 4-chunk CPU model-walk trace within one step at 75%", () => {
    const base = 10_000;
    // Chunk 1/4 (25%): no etaSeconds yet.
    let endMs = smoothEtaEndMs(null, null, base + 30_000, true);
    expect(formatEta(remainingSecondsFromEnd(endMs, base + 30_000))).toBe("—");

    // Chunk 2/4 (50%): reported ~65 s remaining (displayed "2 min" in SC-fix1 walk).
    endMs = smoothEtaEndMs(endMs, 65, base + 65_000, false);
    expect(formatEta(remainingSecondsFromEnd(endMs, base + 65_000))).toBe("2 min");

    // Between chunk 2 and 3, the clock ticks down cleanly.
    expect(formatEta(remainingSecondsFromEnd(endMs, base + 80_000))).toBe("50 s");

    // Chunk 3/4 (75%): true remaining is 30 s. Shown time must be within one 5 s step.
    const trueRem75 = 30;
    endMs = smoothEtaEndMs(endMs, trueRem75, base + 95_000, false);
    const rem75 = remainingSecondsFromEnd(endMs, base + 95_000)!;
    expect(Math.abs(rem75 - trueRem75)).toBeLessThanOrEqual(MIN_ETA_STEP_SECONDS);
    expect(formatEta(rem75)).toBe("35 s");

    // Late waiting at 95%: clamped to smallest step, never 0 s.
    expect(formatEta(remainingSecondsFromEnd(endMs, base + 140_000))).toBe("5 s");

    // Chunk 4/4 (100%): explicit 0 s settles to 0 s.
    endMs = smoothEtaEndMs(endMs, 0, base + 125_000, false);
    expect(formatEta(remainingSecondsFromEnd(endMs, base + 125_000, true))).toBe("0 s");
  });

  it("tracks a 40-chunk song with jitter and a real slowdown within two reports", () => {
    const totalChunks = 40;
    const baseChunkSec = 3;
    let nowSec = 0;
    let endMs: number | null = null;

    // Steady pace for chunks 1..10.
    for (let i = 1; i <= 10; i++) {
      nowSec += baseChunkSec;
      const reportedRem = (totalChunks - i) * baseChunkSec;
      endMs = smoothEtaEndMs(endMs, reportedRem, nowSec * 1000, i === 1);
    }
    const remAt10 = remainingSecondsFromEnd(endMs, nowSec * 1000)!;
    expect(formatEta(remAt10)).toBe("2 min"); // 90 s remaining -> 2 min

    // Chunk 11 has small jitter (+10% rate bump): shown value must not jump up.
    nowSec += baseChunkSec * 1.1;
    const endBeforeJitter = endMs;
    endMs = smoothEtaEndMs(endMs, (totalChunks - 11) * (baseChunkSec * 1.1), nowSec * 1000, false);
    expect(endMs).toBe(endBeforeJitter);

    // Chunks 12..13 experience a real 2x slowdown (6 s/chunk).
    const beforeSlowRem = remainingSecondsFromEnd(endMs, nowSec * 1000)!;
    nowSec += baseChunkSec * 2;
    endMs = smoothEtaEndMs(endMs, (totalChunks - 12) * (baseChunkSec * 2), nowSec * 1000, false);
    nowSec += baseChunkSec * 2;
    endMs = smoothEtaEndMs(endMs, (totalChunks - 13) * (baseChunkSec * 2), nowSec * 1000, false);
    const afterSlowRem = remainingSecondsFromEnd(endMs, nowSec * 1000)!;
    expect(afterSlowRem).toBeGreaterThan(beforeSlowRem + 30);
    expect(formatEta(afterSlowRem)).toBe("3 min");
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

    const queue = deriveQueueItems({
      jobs: [
        {
          id: 1,
          inputPath: "D:\\a.mp3",
          outputPath: "D:\\out\\a.mp3",
          outputFormat: "mp3",
          bitrateKbps: 320,
          restoreEnabled: true,
          state: "done" as const,
          createdAt: 1,
          unsupportedFields: [],
          clamped: 0,
        },
      ],
      triageByPath: new Map(),
      streams: {},
      etaByJob: new Map(),
      outcomesByJob: new Map(),
      appDevice: null,
      stalledJobIds: new Set<number>(),
    });
    expect(queue.items[0].formatLabel).toBe("MP3 320");
  });

  it("computes 1-based monotonic whole-file progress across stereo channels", () => {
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

  it("keeps the opened device chip when the setting changes during a batch", () => {
    const makeStream = (device: DeviceSetting | undefined, fallbackMessage: string | null = null) => ({
      key: "batch:1",
      jobId: 1,
      attemptId: 1,
      lastSeq: 1,
      latest: {
        jobId: 1,
        runKind: "batch" as const,
        attemptId: 1,
        seq: 1,
        stage: "restoring" as const,
        payload: {
          kind: "batchProgress" as const,
          event: {
            jobId: 1,
            stage: "restoring" as const,
            channel: 0,
            chunk: 2,
            chunks: 12,
            channels: 2,
            ...(device === undefined ? {} : { device }),
          },
        },
      },
      latestByStage: {},
      fallbackMessage,
    });
    const activeBase = {
      jobs: [{ id: 1, inputPath: "D:\\a.mp3", restoreEnabled: true, state: "restoring" as const, createdAt: 1, unsupportedFields: [], clamped: 0 }],
      triageByPath: new Map(),
      etaByJob: new Map(),
      outcomesByJob: new Map(),
      stalledJobIds: new Set<number>(),
    };
    const cpuSetting = { configured: "cpu" as const, gpuAvailable: false, nvidiaGpu: true };
    const gpuSetting = { configured: "gpu" as const, gpuAvailable: true, nvidiaGpu: true };

    // Opened on GPU. The setting now says CPU. The chip stays GPU.
    const openedGpu = deriveQueueItems({
      ...activeBase,
      streams: { "batch:1": makeStream("gpu") },
      appDevice: cpuSetting,
    }).items[0];
    expect(openedGpu.deviceChip?.label).toBe("GPU");

    // Opened on CPU. The setting now says GPU. The chip stays CPU.
    const openedCpu = deriveQueueItems({
      ...activeBase,
      streams: { "batch:1": makeStream("cpu") },
      appDevice: gpuSetting,
    }).items[0];
    expect(openedCpu.deviceChip?.label).toBe("CPU");

    // Not opened yet. No device chip shows even with a GPU setting.
    const unknown = deriveQueueItems({
      ...activeBase,
      streams: { "batch:1": makeStream(undefined) },
      appDevice: gpuSetting,
    }).items[0];
    expect(unknown.deviceChip).toBeNull();

    // After a fallback the warn chip shows.
    const fellBack = deriveQueueItems({
      ...activeBase,
      streams: { "batch:1": makeStream("cpu", "the GPU restore failed: boom. Falling back to the CPU.") },
      appDevice: gpuSetting,
    }).items[0];
    expect(fellBack.deviceChip?.label).toBe("CPU instead of GPU");

    // A waiting row keeps the setting chip.
    const waiting = deriveQueueItems({
      jobs: [{ id: 2, inputPath: "D:\\b.mp3", restoreEnabled: true, state: "queued" as const, createdAt: 1, unsupportedFields: [], clamped: 0 }],
      triageByPath: new Map(),
      etaByJob: new Map(),
      outcomesByJob: new Map(),
      streams: {},
      appDevice: gpuSetting,
      stalledJobIds: new Set<number>(),
    }).items[0];
    expect(waiting.deviceChip?.label).toBe("GPU");
  });

  it("shows no stale restoring ETA during Writing or Tagging", () => {
    const base = {
      jobs: [{ id: 1, inputPath: "D:\\a.mp3", restoreEnabled: true, state: "restoring" as const, createdAt: 1, unsupportedFields: [], clamped: 0 }],
      triageByPath: new Map(),
      etaByJob: new Map([[1, { attemptId: 1, endTimeMs: 500_000, exactZero: false, hadFallback: false }]]),
      outcomesByJob: new Map(),
      appDevice: null,
      stalledJobIds: new Set<number>(),
      nowMs: 80_000,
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

  it("maps revealJobOutput errors to short plain messages without paths", () => {
    const gone = friendlyLocationError({
      code: "job_output_gone",
      message: "output file is gone: D:\\Out\\secret\\track.flac",
      detail: "missing D:\\Out\\secret\\track.flac",
    });
    expect(gone).toBe(
      "Could not open file location. The output file is missing. Restore the file or run the job again.",
    );
    expect(gone).not.toContain("D:\\");

    const none = friendlyLocationError({
      code: "job_no_output",
      message: "job 4 has no output path",
      detail: "null output_path",
    });
    expect(none).toBe(
      "Could not open file location. No output file exists. Run the job again.",
    );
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

  it("shows no fallback label for an ending without a fallback outcome", () => {
    const gpuSetting = { configured: "gpu" as const, gpuAvailable: true, nvidiaGpu: true };
    const streamWithMessage = (message: string) => ({
      key: "batch:1",
      jobId: 1,
      attemptId: 1,
      lastSeq: 9,
      latest: {
        jobId: 1,
        runKind: "batch" as const,
        attemptId: 1,
        seq: 9,
        stage: "failed" as const,
        payload: {
          kind: "batchProgress" as const,
          event: { jobId: 1, stage: "failed" as const, message },
        },
      },
      latestByStage: {},
      fallbackMessage: message,
    });
    const job = (state: "failed" | "done" | "cancelled") => ({
      id: 1, inputPath: "D:\\a.mp3", restoreEnabled: true, state, createdAt: 1, unsupportedFields: [], clamped: 0,
    });
    const derive = (jobState: "failed" | "done" | "cancelled", outcome: JobOutcomeView, message: string) =>
      deriveQueueItems({
        jobs: [job(jobState)],
        triageByPath: new Map(),
        streams: { "batch:1": streamWithMessage(message) },
        etaByJob: new Map(),
        outcomesByJob: new Map([[1, outcome]]),
        appDevice: gpuSetting,
        stalledJobIds: new Set<number>(),
      }).items[0];

    const failed = derive("failed", {
      jobId: 1, inputPath: "D:\\a.mp3", result: "failed", error: "no suitable format reader found",
      unsupportedFields: [], clamped: 0, fallbackReason: null,
    }, "no suitable format reader found");
    expect(failed.deviceChip).toBeNull();

    const skipped = derive("done", {
      jobId: 1, inputPath: "D:\\a.mp3", result: "skipped", skipReason: "exists already",
      unsupportedFields: [], clamped: 0, fallbackReason: null, device: "gpu",
    }, "exists already");
    expect(skipped.deviceChip?.label).toBe("GPU");

    const cancelled = derive("cancelled", {
      jobId: 1, inputPath: "D:\\a.mp3", result: "cancelled",
      unsupportedFields: [], clamped: 0, fallbackReason: null,
    }, "cancelled by the user");
    expect(cancelled.deviceChip).toBeNull();

    const tagged = derive("done", {
      jobId: 1, inputPath: "D:\\a.mp3", result: "restored", device: "gpu",
      unsupportedFields: [], clamped: 0, fallbackReason: null, tagWarning: "cover dropped",
    }, "finished with a tag warning");
    expect(tagged.deviceChip?.label).toBe("GPU");
  });

  it("keeps the fallback label for a real GPU fallback in every phase", () => {
    const gpuSetting = { configured: "gpu" as const, gpuAvailable: true, nvidiaGpu: true };
    const notice = "the GPU restore failed: boom. Falling back to the CPU.";
    const baseJob = { id: 1, inputPath: "D:\\a.mp3", restoreEnabled: true, createdAt: 1, unsupportedFields: [], clamped: 0 };
    const runningStream = {
      key: "batch:1",
      jobId: 1,
      attemptId: 1,
      lastSeq: 9,
      latest: {
        jobId: 1,
        runKind: "batch" as const,
        attemptId: 1,
        seq: 9,
        stage: "restoring" as const,
        payload: {
          kind: "batchProgress" as const,
          event: { jobId: 1, stage: "restoring" as const, channel: 0, chunk: 1, chunks: 4, channels: 1, device: "cpu" as const },
        },
      },
      latestByStage: {},
      fallbackMessage: notice,
    };

    // While it runs: the stream notice drives the chip.
    const running = deriveQueueItems({
      jobs: [{ ...baseJob, state: "restoring" as const }],
      triageByPath: new Map(),
      streams: { "batch:1": runningStream },
      etaByJob: new Map(),
      outcomesByJob: new Map(),
      appDevice: gpuSetting,
      stalledJobIds: new Set<number>(),
    }).items[0];
    expect(running.deviceChip?.label).toBe("CPU instead of GPU");
    expect(running.deviceChip?.fallbackDetail).toBe(notice);

    // When it is done: the outcome fact drives the chip.
    const restored = {
      jobId: 1, inputPath: "D:\\a.mp3", result: "restored" as const, device: "cpu" as const,
      unsupportedFields: [], clamped: 0, fallbackReason: "CUDA out of memory",
    };
    const done = deriveQueueItems({
      jobs: [{ ...baseJob, state: "done" as const }],
      triageByPath: new Map(),
      streams: { "batch:1": runningStream },
      etaByJob: new Map(),
      outcomesByJob: new Map([[1, restored]]),
      appDevice: gpuSetting,
      stalledJobIds: new Set<number>(),
    }).items[0];
    expect(done.deviceChip?.label).toBe("CPU instead of GPU");
    expect(done.deviceChip?.fallbackDetail).toBe("CUDA out of memory");

    // When it fails later: the outcome fact keeps the chip.
    const failedLater = deriveQueueItems({
      jobs: [{ ...baseJob, state: "failed" as const }],
      triageByPath: new Map(),
      streams: { "batch:1": runningStream },
      etaByJob: new Map(),
      outcomesByJob: new Map([[1, {
        jobId: 1, inputPath: "D:\\a.mp3", result: "failed" as const, device: "cpu" as const,
        error: "encode blew up", unsupportedFields: [], clamped: 0, fallbackReason: "CUDA out of memory",
      }]]),
      appDevice: gpuSetting,
      stalledJobIds: new Set<number>(),
    }).items[0];
    expect(failedLater.deviceChip?.label).toBe("CPU instead of GPU");

    // After a page reload: no stream remains, the outcome fact alone drives the chip.
    const reloaded = deriveQueueItems({
      jobs: [{ ...baseJob, state: "done" as const }],
      triageByPath: new Map(),
      streams: {},
      etaByJob: new Map(),
      outcomesByJob: new Map([[1, restored]]),
      appDevice: gpuSetting,
      stalledJobIds: new Set<number>(),
    }).items[0];
    expect(reloaded.deviceChip?.label).toBe("CPU instead of GPU");
    expect(reloaded.deviceChip?.fallbackDetail).toBe("CUDA out of memory");
  });

  it("keeps the fallback label from a replayed notice behind a failed ending", () => {
    const notice =
      "the GPU restore failed: CUDA out of memory. Falling back to the CPU.";
    const envelope = (
      jobId: number,
      seq: number,
      stage: string,
      event: Record<string, unknown>,
    ): Envelope =>
      ({
        jobId,
        runKind: "batch",
        attemptId: 4,
        seq,
        stage,
        payload: { kind: "batchProgress", event: { jobId, stage, ...event } },
      }) as unknown as Envelope;
    let state = createBridgeState();
    // Job 7 replay after a page reload: notice, chunk report, failed
    // ending with a text. The ending text must not replace the notice.
    state = applyEnvelope(state, envelope(7, 2, "restoring", {
      chunk: null, device: null, message: notice,
    }), 1000);
    state = applyEnvelope(state, envelope(7, 3, "restoring", {
      chunk: 3, chunks: 10, channel: 0, device: "cpu", message: null,
    }), 1001);
    state = applyEnvelope(state, envelope(7, 4, "failed", {
      chunk: null, device: "cpu", message: "encode blew up",
    }), 1002);
    // Job 8 replay: chunk report and failed ending. No notice ever.
    state = applyEnvelope(state, envelope(8, 5, "restoring", {
      chunk: 1, chunks: 10, channel: 0, device: "cpu", message: null,
    }), 1003);
    state = applyEnvelope(state, envelope(8, 6, "failed", {
      chunk: null, device: "cpu", message: "encode blew up",
    }), 1004);

    const gpuSetting = { configured: "gpu" as const, gpuAvailable: true, nvidiaGpu: true };
    const job = (id: number, inputPath: string) => ({
      id, inputPath, restoreEnabled: true, state: "failed" as const,
      createdAt: 1, unsupportedFields: [], clamped: 0,
    });
    const { items } = deriveQueueItems({
      jobs: [job(7, "D:\\a.mp3"), job(8, "D:\\b.mp3")],
      triageByPath: new Map(),
      streams: state.streams,
      etaByJob: new Map(),
      outcomesByJob: new Map(),
      appDevice: gpuSetting,
      stalledJobIds: new Set<number>(),
    });
    const [fallbackSong, plainSong] = items;
    expect(fallbackSong.deviceChip?.label).toBe("CPU instead of GPU");
    expect(fallbackSong.deviceChip?.fallbackDetail).toBe(notice);
    expect(plainSong.deviceChip).toBeNull();
  });

  it("keeps the opened device label on ended rows until the batch outcome arrives", () => {
    const gpuSetting = { configured: "gpu" as const, gpuAvailable: true, nvidiaGpu: true };
    const notice = "the GPU restore failed: CUDA out of memory. Falling back to the CPU.";
    const terminalStream = (
      stage: "done" | "failed" | "cancelled" | "skipped",
      device: DeviceSetting | null,
      fallbackMessage: string | null = null,
    ) => ({
      key: "batch:1",
      jobId: 1,
      attemptId: 1,
      lastSeq: 9,
      latest: {
        jobId: 1,
        runKind: "batch" as const,
        attemptId: 1,
        seq: 9,
        stage,
        payload: {
          kind: "batchProgress" as const,
          event: { jobId: 1, stage, device },
        },
      },
      latestByStage: {},
      fallbackMessage,
    });
    const derive = (
      stage: "done" | "failed" | "cancelled" | "skipped",
      device: DeviceSetting | null,
      fallbackMessage: string | null = null,
      restoreEnabled = true,
    ) =>
      deriveQueueItems({
        jobs: [{
          id: 1, inputPath: "D:\\a.mp3", restoreEnabled, state: "restoring" as const,
          createdAt: 1, unsupportedFields: [], clamped: 0,
        }],
        triageByPath: new Map(),
        streams: { "batch:1": terminalStream(stage, device, fallbackMessage) },
        etaByJob: new Map(),
        outcomesByJob: new Map(),
        appDevice: gpuSetting,
        stalledJobIds: new Set<number>(),
      }).items[0];

    expect(derive("done", "gpu").deviceChip?.label).toBe("GPU");
    expect(derive("done", "cpu").deviceChip?.label).toBe("CPU");

    const fellBack = derive("done", "gpu", notice);
    expect(fellBack.deviceChip?.label).toBe("CPU instead of GPU");
    expect(fellBack.deviceChip?.fallbackDetail).toBe(notice);

    expect(derive("failed", "cpu").deviceChip).toBeNull();
    expect(derive("cancelled", "gpu").deviceChip).toBeNull();
    expect(derive("done", null, null, false).deviceChip?.label).toBe("Encoded only");
  });

  it("shows Skipped for a done job with a stored skip reason and no outcome", () => {
    const gpuSetting = { configured: "gpu" as const, gpuAvailable: true, nvidiaGpu: true };
    const storedJob = {
      id: 1, inputPath: "D:\\a.mp3", outputPath: "D:\\a.flac", outputFormat: "flac" as const,
      restoreEnabled: true, state: "done" as const, createdAt: 1, unsupportedFields: [], clamped: 0,
      skipReason: "exists already",
    };
    const derived = deriveQueueItems({
      jobs: [storedJob],
      triageByPath: new Map(),
      streams: {},
      etaByJob: new Map(),
      outcomesByJob: new Map(),
      appDevice: gpuSetting,
      stalledJobIds: new Set<number>(),
    });
    const item = derived.items[0];
    expect(item.stageKey).toBe("skipped");
    expect(item.stageLabel).toBe("Skipped");
    expect(item.skipReason).toBe("exists already");
    expect(item.hasOutput).toBe(false);
    expect(derived.counts.done).toBe(1);

    // The live outcome still wins over the stored reason.
    const live = deriveQueueItems({
      jobs: [storedJob],
      triageByPath: new Map(),
      streams: {},
      etaByJob: new Map(),
      outcomesByJob: new Map([[1, {
        jobId: 1, inputPath: "D:\\a.mp3", result: "skipped" as const,
        skipReason: "same output name as D:\\b.mp3", unsupportedFields: [], clamped: 0,
      }]]),
      appDevice: gpuSetting,
      stalledJobIds: new Set<number>(),
    }).items[0];
    expect(live.stageKey).toBe("skipped");
    expect(live.skipReason).toBe("same output name as D:\\b.mp3");

    // A done job with no stored reason stays Done.
    const plain = deriveQueueItems({
      jobs: [{ ...storedJob, skipReason: null }],
      triageByPath: new Map(),
      streams: {},
      etaByJob: new Map(),
      outcomesByJob: new Map(),
      appDevice: gpuSetting,
      stalledJobIds: new Set<number>(),
    }).items[0];
    expect(plain.stageKey).toBe("done");
    expect(plain.skipReason).toBeNull();
  });

  it("uses the stored tag and clamp notes when no batch outcome is there", () => {
    const storedJob = {
      id: 1, inputPath: "D:\\a.mp3", outputPath: "D:\\a.flac", outputFormat: "flac" as const,
      restoreEnabled: true, state: "done" as const, createdAt: 1,
      unsupportedFields: ["DESCRIPTION", "DATE"], clamped: 5,
    };
    const restarted = deriveQueueItems({
      jobs: [storedJob],
      triageByPath: new Map(),
      streams: {},
      etaByJob: new Map(),
      outcomesByJob: new Map(),
      appDevice: null,
      stalledJobIds: new Set<number>(),
    }).items[0];
    expect(restarted.unsupportedFields).toEqual(["DESCRIPTION", "DATE"]);
    expect(restarted.clamped).toBe(5);

    // A live outcome still wins over the stored note.
    const live = deriveQueueItems({
      jobs: [storedJob],
      triageByPath: new Map(),
      streams: {},
      etaByJob: new Map(),
      outcomesByJob: new Map([[1, {
        jobId: 1, inputPath: "D:\\a.mp3", result: "restored" as const,
        unsupportedFields: ["ENCODER"], clamped: 2,
      }]]),
      appDevice: null,
      stalledJobIds: new Set<number>(),
    }).items[0];
    expect(live.unsupportedFields).toEqual(["ENCODER"]);
    expect(live.clamped).toBe(2);
  });

  it("shows only the newest job of one input and output pair and counts only it", () => {
    const oldCancelled = {
      id: 1, inputPath: "D:\\Music\\song.mp3", outputPath: "D:\\Out\\song.mp3",
      outputFormat: "mp3" as const, restoreEnabled: true, state: "cancelled" as const,
      createdAt: 1, unsupportedFields: [], clamped: 0,
    };
    const retried = {
      ...oldCancelled, id: 2, state: "queued" as const, createdAt: 2,
    };
    const derived = deriveQueueItems({
      jobs: [oldCancelled, retried],
      triageByPath: new Map(),
      streams: {},
      etaByJob: new Map(),
      outcomesByJob: new Map(),
      appDevice: null,
      stalledJobIds: new Set<number>(),
    });
    expect(derived.items.map((item) => item.id)).toEqual([2]);
    expect(derived.counts.waiting).toBe(1);
    expect(derived.counts.cancelled).toBe(0);

    const oldFailed = { ...oldCancelled, id: 3, state: "failed" as const };
    const retriedDone = { ...oldCancelled, id: 4, state: "done" as const };
    const doneDerived = deriveQueueItems({
      jobs: [oldFailed, retriedDone],
      triageByPath: new Map(),
      streams: {},
      etaByJob: new Map(),
      outcomesByJob: new Map(),
      appDevice: null,
      stalledJobIds: new Set<number>(),
    });
    expect(doneDerived.items.map((item) => item.id)).toEqual([4]);
    expect(doneDerived.counts.done).toBe(1);
    expect(doneDerived.counts.failed).toBe(0);

    // A retry that is cancelled again shows as the one cancelled row.
    const retryCancelled = { ...oldCancelled, id: 5, state: "cancelled" as const };
    const cancelledDerived = deriveQueueItems({
      jobs: [oldCancelled, retryCancelled],
      triageByPath: new Map(),
      streams: {},
      etaByJob: new Map(),
      outcomesByJob: new Map(),
      appDevice: null,
      stalledJobIds: new Set<number>(),
    });
    expect(cancelledDerived.items.map((item) => item.id)).toEqual([5]);
    expect(cancelledDerived.items[0].bucket).toBe("cancelled");
    expect(cancelledDerived.counts.cancelled).toBe(1);

    // Two different output files of one input stay two rows.
    const otherOutput = {
      ...oldCancelled, id: 6, outputPath: "D:\\Out\\other.flac", outputFormat: "flac" as const,
      state: "done" as const,
    };
    const twoOutputs = deriveQueueItems({
      jobs: [retriedDone, otherOutput],
      triageByPath: new Map(),
      streams: {},
      etaByJob: new Map(),
      outcomesByJob: new Map(),
      appDevice: null,
      stalledJobIds: new Set<number>(),
    });
    expect(twoOutputs.items.map((item) => item.id)).toEqual([4, 6]);
    expect(twoOutputs.counts.done).toBe(2);
  });

  it("hides an older row only when it holds nothing the user needs, for every old and new state pair", () => {
    type Job = Parameters<typeof deriveQueueItems>[0]["jobs"][number];
    const states = [
      "waiting",
      "working",
      "noStreamActive",
      "failed",
      "cancelled",
      "skipped",
      "done",
    ] as const;
    type RowState = (typeof states)[number];

    const rowJob = (state: RowState, id: number): Job =>
      ({
        id,
        inputPath: "D:\\Music\\song.mp3",
        outputPath: "D:\\Out\\song.mp3",
        outputFormat: "mp3",
        restoreEnabled: true,
        state:
          state === "waiting"
            ? "queued"
            : state === "working" || state === "noStreamActive"
              ? "restoring"
              : state === "skipped"
                ? "done"
                : state,
        error: state === "failed" ? "boom" : null,
        createdAt: id,
        verdict: "restore",
        settings: null,
        provenance: null,
        skipReason: state === "skipped" ? "exists already" : null,
        unsupportedFields: [],
        clamped: 0,
      }) as Job;

    const workingStream = (id: number): TrackedStream => {
      const event = {
        jobId: id,
        runKind: "batch",
        attemptId: 1,
        seq: 1,
        stage: "restoring",
        payload: {
          kind: "batchProgress",
          event: {
            jobId: id,
            stage: "restoring",
            chunk: 0,
            chunks: 1,
            channel: 0,
            channels: 1,
            etaSeconds: 60,
            message: null,
            device: "cpu",
          },
        },
      } as Envelope;
      return {
        key: `batch:${id}`,
        jobId: id,
        attemptId: 1,
        lastSeq: 1,
        latest: event,
        latestByStage: { restoring: event },
        fallbackMessage: null,
      };
    };

    const streamsFor = (state: RowState, id: number): Record<string, TrackedStream> =>
      state === "working" ? { [`batch:${id}`]: workingStream(id) } : {};

    const bucketOf = (state: RowState) =>
      state === "working" || state === "noStreamActive"
        ? "active"
        : state === "waiting"
          ? "waiting"
          : state === "failed"
            ? "failed"
            : state === "cancelled"
              ? "cancelled"
              : "done";

    for (const oldState of states) {
      for (const newState of states) {
        const derived = deriveQueueItems({
          jobs: [rowJob(oldState, 1), rowJob(newState, 2)],
          triageByPath: new Map(),
          streams: {
            ...streamsFor(oldState, 1),
            ...streamsFor(newState, 2),
          },
          etaByJob: new Map(),
          outcomesByJob: new Map(),
          appDevice: null,
          stalledJobIds: new Set<number>(),
        });
        const oldVisible =
          oldState === "waiting" ||
          oldState === "working" ||
          oldState === "noStreamActive" ||
          (oldState === "done" && newState !== "done");
        const expectedIds = oldVisible ? [1, 2] : [2];
        expect(
          derived.items.map((item) => item.id),
          `${oldState} behind ${newState}`,
        ).toEqual(expectedIds);

        const expectedCounts = { active: 0, waiting: 0, done: 0, failed: 0, cancelled: 0 };
        if (oldVisible) {
          expectedCounts[bucketOf(oldState)] += 1;
        }
        expectedCounts[bucketOf(newState)] += 1;
        expect(derived.counts, `${oldState} behind ${newState} counts`).toEqual(
          expectedCounts,
        );

        const oldItem = derived.items.find((item) => item.id === 1);
        if (oldState === "done" && oldVisible) {
          expect(oldItem?.hasOutput, `old done behind ${newState}`).toBe(true);
        }
        const newItem = derived.items.find((item) => item.id === 2);
        if (newState === "done") {
          expect(newItem?.hasOutput, `new done after ${oldState}`).toBe(true);
        }
      }
    }
  });

  it("uses one path key for Windows case and slash differences and keeps case on Linux", () => {
    const base = {
      inputPath: "D:\\Music\\song.mp3",
      outputPath: "D:\\Out\\song.mp3",
      outputFormat: "mp3" as const,
      restoreEnabled: true,
      createdAt: 1,
      verdict: "restore" as const,
      settings: null,
      provenance: null,
      error: null,
      skipReason: null,
      unsupportedFields: [],
      clamped: 0,
    };
    const derive = (jobs: Array<Record<string, unknown>>) =>
      deriveQueueItems({
        jobs: jobs as unknown as Parameters<typeof deriveQueueItems>[0]["jobs"],
        triageByPath: new Map(),
        streams: {},
        etaByJob: new Map(),
        outcomesByJob: new Map(),
        appDevice: null,
        stalledJobIds: new Set<number>(),
      });

    const caseDiff = derive([
      { ...base, id: 1, state: "cancelled" },
      {
        ...base,
        id: 2,
        state: "queued",
        inputPath: "d:\\music\\song.mp3",
        outputPath: "d:\\out\\song.mp3",
      },
    ]);
    expect(caseDiff.items.map((item) => item.id)).toEqual([2]);
    expect(caseDiff.counts).toMatchObject({ waiting: 1, cancelled: 0 });

    const slashDiff = derive([
      { ...base, id: 1, state: "cancelled" },
      {
        ...base,
        id: 2,
        state: "queued",
        inputPath: "D:/Music/song.mp3",
        outputPath: "D:/Out/song.mp3",
      },
    ]);
    expect(slashDiff.items.map((item) => item.id)).toEqual([2]);
    expect(slashDiff.counts).toMatchObject({ waiting: 1, cancelled: 0 });

    const linuxCase = derive([
      {
        ...base,
        id: 1,
        state: "cancelled",
        inputPath: "/music/song.mp3",
        outputPath: "/out/song.mp3",
      },
      {
        ...base,
        id: 2,
        state: "queued",
        inputPath: "/Music/song.mp3",
        outputPath: "/Out/song.mp3",
      },
    ]);
    expect(linuxCase.items.map((item) => item.id)).toEqual([1, 2]);
    expect(linuxCase.counts).toMatchObject({ waiting: 1, cancelled: 1 });
  });

  it("reads a failed or skipped reason from the ending event before any job refresh", () => {
    const base = {
      inputPath: "D:\\Music\\a.mp3",
      outputPath: "D:\\Out\\a.mp3",
      outputFormat: "mp3" as const,
      restoreEnabled: true,
      state: "restoring" as const,
      createdAt: 1,
      verdict: "restore" as const,
      settings: null,
      provenance: null,
      error: null,
      skipReason: null,
      unsupportedFields: [],
      clamped: 0,
    };
    const makeEvent = (
      jobId: number,
      stage: "failed" | "skipped",
      message: string,
    ): Envelope =>
      ({
        jobId,
        runKind: "batch",
        attemptId: 1,
        seq: 1,
        stage,
        payload: {
          kind: "batchProgress",
          event: {
            jobId,
            stage,
            chunk: null,
            chunks: null,
            channel: null,
            channels: null,
            etaSeconds: null,
            message,
            device: null,
          },
        },
      }) as Envelope;
    const failed = makeEvent(1, "failed", "decode error: invalid frame header");
    const skipped = makeEvent(2, "skipped", "exists already");
    const derived = deriveQueueItems({
      jobs: [
        { ...base, id: 1 },
        { ...base, id: 2, inputPath: "D:\\Music\\b.mp3", outputPath: "D:\\Out\\b.mp3" },
      ],
      triageByPath: new Map(),
      streams: {
        "batch:1": {
          key: "batch:1",
          jobId: 1,
          attemptId: 1,
          lastSeq: 1,
          latest: failed,
          latestByStage: { failed },
          fallbackMessage: null,
        },
        "batch:2": {
          key: "batch:2",
          jobId: 2,
          attemptId: 1,
          lastSeq: 1,
          latest: skipped,
          latestByStage: { skipped },
          fallbackMessage: null,
        },
      },
      etaByJob: new Map(),
      outcomesByJob: new Map(),
      appDevice: null,
      stalledJobIds: new Set<number>(),
    });
    const failedItem = derived.items.find((item) => item.id === 1);
    expect(failedItem?.stageKey).toBe("failed");
    expect(failedItem?.errorMessage).toBe(
      "Could not read this file. Check that it plays and try again.",
    );
    expect(failedItem?.errorDetail).toBe("decode error: invalid frame header");
    const skippedItem = derived.items.find((item) => item.id === 2);
    expect(skippedItem?.stageKey).toBe("skipped");
    expect(skippedItem?.skipReason).toBe("exists already");
  });
});
