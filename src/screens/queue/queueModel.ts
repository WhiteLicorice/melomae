// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import type {
  CommandError,
  DeviceSetting,
  DeviceView,
  EventStage,
  JobOutcomeView,
  JobStateView,
  JobView,
  PipelineEventView,
  TriageView,
  VerdictView,
} from "../../bindings";
import type { TrackedStream } from "../../bridge/reducer";
import type { StatusShape, StatusTone } from "../../components/StatusChip";
import { VERDICT_META, formatCodecBitrate, normalizePathKey } from "../restore/triageModel";
import { formatWithBitrate } from "../outputFormat";

/**
 * Stall timeout for a running job with no incoming event.
 *
 * Grounded in docs/melomae-stack.md §K and SRS §12.2:
 * - Reference torch CPU RTF (Ryzen 7 6800H, 8 threads, 3 s stereo): 2.70
 * - SRS §12.2 ONNX Runtime CPU limit: 1.2 * 2.70 = 3.24 RTF
 * - Default chunk budget (chunk=20 s, overlap=1 s, pad=1 s): 22 s per chunk
 * - One chunk at RTF 3.24 takes 22 * 3.24 = 71.3 s (~1.2 min)
 * - A slower 4-core CPU can take ~140 s for one chunk
 * 180 s (3 min) is 2.5x the reference max-spec chunk time and avoids false alarms.
 */
export const STALL_TIMEOUT_MS = 180_000;

export type QueueBucket = "active" | "waiting" | "done" | "failed" | "cancelled";

export interface QueueCounts {
  active: number;
  waiting: number;
  done: number;
  failed: number;
  cancelled: number;
}

export interface VerdictInfo {
  label: string;
  shape: string;
}

export interface StageMeta {
  label: string;
  bucket: QueueBucket;
  tone: StatusTone;
  shape: StatusShape;
}

export interface QueueJobItem {
  id: number;
  inputPath: string;
  outputPath: string | null;
  hasOutput: boolean;
  fileName: string;
  restoreEnabled: boolean;
  stageKey: JobStateView | EventStage;
  stageLabel: string;
  bucket: QueueBucket;
  tone: StatusTone;
  shape: StatusShape;
  verdict: VerdictView | null;
  formatLabel: string | null;
  chunk: number | null;
  chunks: number | null;
  channel: number | null;
  percent: number | null;
  chunkLabel: string | null;
  etaSeconds: number | null;
  etaText: string;
  deviceChip: {
    label: string;
    tone: StatusTone;
    shape: StatusShape;
    fallbackDetail: string | null;
  } | null;
  clamped: number;
  unsupportedFields: string[];
  errorMessage: string | null;
  errorDetail: string | null;
  skipReason: string | null;
  isStalled: boolean;
}

/** Smallest step shown while a restoring job still waits for its next report. */
export const MIN_ETA_STEP_SECONDS = 5;

/** Ignore upward rate jitter within this fraction of the previous remaining time. */
const UPWARD_JITTER_FRACTION = 0.15;

/** A report time more than this far ahead of now means the wall clock moved back. */
export const CLOCK_BACK_TOLERANCE_MS = 5_000;

/** A gap between display ticks over this size counts as a forward clock jump when the monotonic clock did not advance with it. */
export const TICK_GAP_TOLERANCE_MS = 5_000;

/**
 * Hidden WebView timers fire about once per minute. A wall gap above this
 * bound is not a throttled tick: it is a sleep or a long stall, and it records
 * a jump even when performance.now advances with the wall clock during sleep.
 */
export const HIDDEN_TICK_MAX_GAP_MS = 90_000;

/** An expected end this far in the past with a large new report means the wall clock jumped forward (sleep or a manual change). */
const STALE_END_TOLERANCE_MS = 60_000;

export interface EtaRecord {
  attemptId: number;
  endTimeMs: number | null;
  lastReportNowMs?: number;
  exactZero: boolean;
  hadFallback: boolean;
}

export function fileNameFromPath(path: string): string {
  const parts = path.split(/[/\\]/);
  return parts[parts.length - 1] || path;
}

export function formatEta(seconds: number | null | undefined): string {
  if (typeof seconds !== "number" || !Number.isFinite(seconds) || seconds < 0) {
    return "—";
  }
  if (seconds === 0) {
    return "0 s";
  }
  if (seconds < 60) {
    const rounded = Math.ceil(seconds / 5) * 5;
    return rounded >= 60 ? "1 min" : `${rounded} s`;
  }
  const totalMinutes = Math.ceil(seconds / 60);
  if (totalMinutes >= 60) {
    const hours = Math.floor(totalMinutes / 60);
    const minutes = totalMinutes % 60;
    return minutes > 0 ? `${hours} hr ${minutes} min` : `${hours} hr`;
  }
  return `${totalMinutes} min`;
}

/**
 * Smooth the expected end time (epoch ms) instead of remaining seconds, so
 * elapsed clock time counts down cleanly between chunk reports.
 * - First report (or reset on new job / GPU fallback) adopts the report directly.
 * - Small upward jitter (<= 15%) does not push the end time later.
 * - Real slowdowns (> 15%) blend with alpha 0.65 so they show within two reports.
 * - Faster reports (<= previous end time) blend with alpha 0.5, and an explicit
 *   etaSeconds === 0 adopts nowMs immediately.
 * - A wall clock jump adopts the report at once. The jump cases are a clock moved
 *   back past the last report time, and a previous end long in the past beside a
 *   large remaining report (sleep or a forward clock change). A monotonic clock
 *   (performance.now) does not jump on wall changes, but ETA reports and the
 *   one-second display tick in QueueScreen both run on Date.now, and a frozen
 *   monotonic remaining after sleep would blend instead of adopting the fresh
 *   backend report. The jump rules keep the lane fake-clock tests valid.
 */
export function smoothEtaEndMs(
  prevEndMs: number | null,
  etaSeconds: number | null | undefined,
  nowMs: number,
  reset: boolean,
  prevReportNowMs?: number,
): number | null {
  if (typeof etaSeconds !== "number" || !Number.isFinite(etaSeconds) || etaSeconds < 0) {
    return reset ? null : prevEndMs;
  }
  const reportedEndMs = nowMs + etaSeconds * 1000;
  if (reset || prevEndMs === null || !Number.isFinite(prevEndMs) || etaSeconds === 0) {
    return reportedEndMs;
  }
  if (
    prevReportNowMs !== undefined &&
    Number.isFinite(prevReportNowMs) &&
    nowMs < prevReportNowMs - CLOCK_BACK_TOLERANCE_MS
  ) {
    return reportedEndMs;
  }
  if (prevEndMs < nowMs - STALE_END_TOLERANCE_MS) {
    return reportedEndMs;
  }
  if (reportedEndMs > prevEndMs) {
    const prevRemainingMs = Math.max(0, prevEndMs - nowMs);
    const reportedRemainingMs = reportedEndMs - nowMs;
    if (
      prevRemainingMs > 0 &&
      reportedRemainingMs <= prevRemainingMs * (1 + UPWARD_JITTER_FRACTION)
    ) {
      return prevEndMs;
    }
    return prevEndMs * 0.35 + reportedEndMs * 0.65;
  }
  return prevEndMs * 0.5 + reportedEndMs * 0.5;
}

/**
 * Remaining seconds from a smoothed expected end time, clamped to the smallest
 * step while running. Returns null (the dash) in the gap after a wall clock
 * jump and before the next report, instead of a wrong number.
 */
export function remainingSecondsFromEnd(
  endTimeMs: number | null | undefined,
  nowMs: number,
  exactZero = false,
  lastReportNowMs?: number,
  tickJumpedAtMs?: number | null,
): number | null {
  if (typeof endTimeMs !== "number" || !Number.isFinite(endTimeMs)) {
    return null;
  }
  if (!exactZero) {
    if (
      lastReportNowMs !== undefined &&
      Number.isFinite(lastReportNowMs) &&
      nowMs < lastReportNowMs - CLOCK_BACK_TOLERANCE_MS
    ) {
      return null;
    }
    if (
      tickJumpedAtMs !== undefined &&
      tickJumpedAtMs !== null &&
      Number.isFinite(tickJumpedAtMs) &&
      lastReportNowMs !== undefined &&
      Number.isFinite(lastReportNowMs) &&
      tickJumpedAtMs > lastReportNowMs &&
      endTimeMs < tickJumpedAtMs
    ) {
      return null;
    }
  }
  const remaining = (endTimeMs - nowMs) / 1000;
  if (remaining <= 0) {
    return exactZero ? 0 : MIN_ETA_STEP_SECONDS;
  }
  if (!exactZero && remaining < MIN_ETA_STEP_SECONDS) {
    return MIN_ETA_STEP_SECONDS;
  }
  return remaining;
}

export function friendlyLocationError(err: CommandError): string {
  switch (err.code) {
    case "job_output_gone":
      return "Could not open file location. The output file is missing. Restore the file or run the job again.";
    case "job_no_output":
      return "Could not open file location. No output file exists. Run the job again.";
    case "job_not_found":
      return "Could not open file location. The job was not found. Close Melomae and open it again.";
    default:
      return "Could not open file location. Try again.";
  }
}

export function friendlyJobError(raw: string | null | undefined): string {
  if (!raw || raw.trim().length === 0) {
    return "This file failed. Retry to run it again.";
  }
  if (/decode|decoder|corrupt|invalid data|unsupported codec|symphonia/i.test(raw)) {
    return "Could not read this file. Check that it plays and try again.";
  }
  if (/insufficient.*memory|out of memory|\boom\b|allocation/i.test(raw)) {
    return "Not enough memory to restore this file. Close other apps and retry.";
  }
  if (/permission|access is denied|read-only|cannot write/i.test(raw)) {
    return "Cannot write to the output folder. Choose another folder in Settings.";
  }
  if (/no space|disk full/i.test(raw)) {
    return "Not enough disk space. Free space and retry.";
  }
  if (/no such file|not found|cannot find/i.test(raw)) {
    return "Source file was not found. Check that it still exists.";
  }
  if (/model|onnx|provider|inference|nonfinite|bothfailed/i.test(raw)) {
    return "Restore stopped before finishing. Retry or switch Device to CPU.";
  }
  if (/encode|tag|metadata|flac|opus|wav/i.test(raw)) {
    return "Could not write the output file. Retry or check the output folder.";
  }
  return "This file failed. Retry to run it again.";
}

export function parseProvenanceDevice(
  provenance: string | null | undefined,
): "cpu" | "gpu" | null {
  if (!provenance) {
    return null;
  }
  const match = /\bdevice=(cpu|gpu)\b/i.exec(provenance);
  if (!match) {
    return null;
  }
  return match[1].toLowerCase() === "gpu" ? "gpu" : "cpu";
}

export function formatBitrateCodec(
  codec: string | null | undefined,
  bitrateKbps: number | null | undefined,
): string | null {
  return formatCodecBitrate(codec, bitrateKbps);
}

export function verdictDisplay(verdict: VerdictView): VerdictInfo {
  const label = VERDICT_META[verdict].label;
  switch (verdict) {
    case "restore":
      return { label, shape: "●" };
    case "low-benefit":
      return { label, shape: "◐" };
    case "suspect-lossless":
      return { label, shape: "◇" };
    case "lossless":
      return { label, shape: "■" };
    case "unreadable":
      return { label, shape: "⊗" };
  }
}

export function stageMeta(stage: JobStateView | EventStage): StageMeta {
  switch (stage) {
    case "queued":
      return { label: "Waiting", bucket: "waiting", tone: "muted", shape: "ring" };
    case "decoding":
      return { label: "Reading", bucket: "active", tone: "muted", shape: "open-dot" };
    case "restoring":
      return { label: "Restoring", bucket: "active", tone: "warn", shape: "open-dot" };
    case "encoding":
      return { label: "Writing", bucket: "active", tone: "muted", shape: "open-dot" };
    case "tagging":
      return { label: "Tagging", bucket: "active", tone: "muted", shape: "open-dot" };
    case "done":
    case "finished":
      return { label: "Done", bucket: "done", tone: "ok", shape: "dot" };
    case "skipped":
      return { label: "Skipped", bucket: "done", tone: "warn", shape: "triangle" };
    case "failed":
      return { label: "Failed", bucket: "failed", tone: "danger", shape: "cross" };
    case "cancelled":
      return { label: "Cancelled", bucket: "cancelled", tone: "muted", shape: "slashed-ring" };
    case "scanning":
    case "downloading":
      return { label: "Waiting", bucket: "waiting", tone: "muted", shape: "ring" };
  }
}

function extractProgress(stream: TrackedStream | undefined): PipelineEventView | null {
  const payload = stream?.latest?.payload;
  if (payload?.kind === "batchProgress") {
    return payload.event;
  }
  return null;
}

function isTerminalState(state: JobStateView | EventStage): boolean {
  return (
    state === "done" ||
    state === "failed" ||
    state === "cancelled" ||
    state === "skipped" ||
    state === "finished"
  );
}

function resolveDeviceChip(params: {
  restoreEnabled: boolean;
  fallbackDetail: string | null;
  outcomeDevice: DeviceSetting | null | undefined;
  provenanceDevice: "cpu" | "gpu" | null;
  appDevice: DeviceView | null;
  openedDevice: DeviceSetting | null | undefined;
  bucket: QueueBucket;
}): QueueJobItem["deviceChip"] {
  if (!params.restoreEnabled) {
    return {
      label: "Encoded only",
      tone: "muted",
      shape: "ring",
      fallbackDetail: null,
    };
  }
  if (params.fallbackDetail) {
    return {
      label: "CPU instead of GPU",
      tone: "warn",
      shape: "triangle",
      fallbackDetail: params.fallbackDetail,
    };
  }
  const explicit =
    params.outcomeDevice === "gpu" || params.outcomeDevice === "cpu"
      ? params.outcomeDevice
      : params.provenanceDevice;
  if (explicit === "gpu") {
    return { label: "GPU", tone: "muted", shape: "dot", fallbackDetail: null };
  }
  if (explicit === "cpu") {
    return { label: "CPU", tone: "muted", shape: "ring", fallbackDetail: null };
  }
  if (params.bucket === "active" || params.bucket === "done") {
    // The job shows the device it opened. A setting change during
    // the batch does not move this chip. A finished row keeps it
    // until the batch outcome arrives. Null until a backend opens.
    if (params.openedDevice === "gpu" || params.openedDevice === "cpu") {
      return params.openedDevice === "gpu"
        ? { label: "GPU", tone: "muted", shape: "dot", fallbackDetail: null }
        : { label: "CPU", tone: "muted", shape: "ring", fallbackDetail: null };
    }
    return null;
  }
  if (params.bucket === "waiting" && params.appDevice) {
    const useGpu =
      params.appDevice.configured === "gpu" ||
      (params.appDevice.configured === "auto" && params.appDevice.gpuAvailable);
    return useGpu
      ? { label: "GPU", tone: "muted", shape: "dot", fallbackDetail: null }
      : { label: "CPU", tone: "muted", shape: "ring", fallbackDetail: null };
  }
  return null;
}

interface RowPathKeys {
  inputKey: string;
  pairKey: string;
}

const rowPathKeysCache = new WeakMap<JobView, RowPathKeys>();

function rowPathKeys(job: JobView): RowPathKeys {
  let keys = rowPathKeysCache.get(job);
  if (!keys) {
    const inputKey = normalizePathKey(job.inputPath);
    const outputKey = job.outputPath ? normalizePathKey(job.outputPath) : "";
    keys = { inputKey, pairKey: `${inputKey}\u0000${outputKey}` };
    rowPathKeysCache.set(job, keys);
  }
  return keys;
}

export function deriveQueueItems(params: {
  jobs: JobView[];
  triageByPath: Map<string, TriageView>;
  streams: Record<string, TrackedStream>;
  etaByJob: Map<number, EtaRecord>;
  maxPercentByJob?: Map<number, number>;
  outcomesByJob: Map<number, JobOutcomeView>;
  appDevice: DeviceView | null;
  stalledJobIds: Set<number>;
  nowMs?: number;
  tickJumpedAtMs?: number | null;
}): { items: QueueJobItem[]; counts: QueueCounts } {
  const nowMs = params.nowMs ?? Date.now();
  const counts: QueueCounts = {
    active: 0,
    waiting: 0,
    done: 0,
    failed: 0,
    cancelled: 0,
  };

  type RowKind =
    | "waiting"
    | "working"
    | "failed"
    | "cancelled"
    | "skipped"
    | "doneWithOutput"
    | "doneWithoutOutput";

  const derivedRows = params.jobs.map((job) => {
    const stream = params.streams[`batch:${job.id}`];
    const progress = extractProgress(stream);
    const outcome = params.outcomesByJob.get(job.id);

    let effectiveStage: JobStateView | EventStage = job.state;
    if (outcome) {
      if (outcome.result === "skipped") {
        effectiveStage = "skipped";
      } else if (outcome.result === "failed") {
        effectiveStage = "failed";
      } else if (outcome.result === "cancelled") {
        effectiveStage = "cancelled";
      } else {
        effectiveStage = "done";
      }
    } else if (job.state === "done" && job.skipReason) {
      // A later session has no outcome for this job. The stored skip
      // reason on the row carries the skipped state across the restart.
      effectiveStage = "skipped";
    } else if (progress) {
      // Never let a stale non-terminal event override a terminal DB row.
      if (!isTerminalState(job.state) || isTerminalState(progress.stage)) {
        effectiveStage = progress.stage;
      }
    }

    const meta = stageMeta(effectiveStage);
    const hasOutput =
      meta.bucket === "done" &&
      effectiveStage !== "skipped" &&
      Boolean(job.outputPath);
    let kind: RowKind;
    switch (meta.bucket) {
      case "waiting":
        kind = "waiting";
        break;
      case "active":
        // Startup recovery moves an active row from an earlier run back to
        // queued. So an active row is always a running song, with or without
        // a stream yet.
        kind = "working";
        break;
      case "failed":
        kind = "failed";
        break;
      case "cancelled":
        kind = "cancelled";
        break;
      case "done":
        kind =
          effectiveStage === "skipped"
            ? "skipped"
            : hasOutput
              ? "doneWithOutput"
              : "doneWithoutOutput";
        break;
    }
    return {
      job,
      stream,
      progress,
      outcome,
      effectiveStage,
      meta,
      hasOutput,
      kind,
      pathKeys: rowPathKeys(job),
    };
  });

  const maxIdByPair = new Map<string, number>();
  const maxDoneWithOutputIdByPair = new Map<string, number>();
  for (const row of derivedRows) {
    const pairKey = row.pathKeys.pairKey;
    const id = row.job.id;
    const maxId = maxIdByPair.get(pairKey);
    if (maxId === undefined || id > maxId) {
      maxIdByPair.set(pairKey, id);
    }
    if (row.kind === "doneWithOutput") {
      const maxDoneId = maxDoneWithOutputIdByPair.get(pairKey);
      if (maxDoneId === undefined || id > maxDoneId) {
        maxDoneWithOutputIdByPair.set(pairKey, id);
      }
    }
  }
  const visibleRows = derivedRows.filter((row) => {
    if (row.kind === "waiting" || row.kind === "working") {
      return true;
    }
    const pairKey = row.pathKeys.pairKey;
    if (row.job.id === maxIdByPair.get(pairKey)) {
      return true;
    }
    return (
      row.kind === "doneWithOutput" &&
      row.job.id === maxDoneWithOutputIdByPair.get(pairKey)
    );
  });

  const items: QueueJobItem[] = visibleRows.map(
    ({ job, stream, progress, outcome, effectiveStage, meta, hasOutput, pathKeys }) => {
    const triage = params.triageByPath.get(pathKeys.inputKey);
    // An ended job reads only its outcome fact. A running job reads
    // the stream fallback notice. Stream text alone never labels an
    // ended song, because endings carry reason text in that stream.
    const fallbackDetail = outcome
      ? (outcome.fallbackReason ?? null)
      : (stream?.fallbackMessage ?? null);

    counts[meta.bucket] += 1;

    const isRestoringProgress =
      effectiveStage === "restoring" &&
      progress !== null &&
      typeof progress.chunks === "number" &&
      progress.chunks > 0 &&
      typeof progress.chunk === "number" &&
      progress.chunk >= 0 &&
      typeof progress.channels === "number" &&
      progress.channels > 0;

    let chunk: number | null = null;
    let chunks: number | null = null;
    let channel: number | null = null;
    let percent: number | null = null;
    let chunkLabel: string | null = null;

    if (isRestoringProgress && progress) {
      const chCount = progress.channels!;
      const perCh = progress.chunks!;
      const chIdx = Math.max(0, Math.min(chCount - 1, progress.channel ?? 0));
      const total = chCount * perCh;
      const completed = Math.min(total, chIdx * perCh + progress.chunk! + 1);
      const rawPercent = Math.min(100, Math.max(0, Math.round((completed / total) * 100)));
      const prevMax = params.maxPercentByJob?.get(job.id) ?? 0;
      percent = Math.max(prevMax, rawPercent);
      chunk = completed;
      chunks = total;
      channel = chIdx;
      chunkLabel = `${completed} / ${total}`;
    }

    const etaRec = params.etaByJob.get(job.id);
    const etaSeconds =
      effectiveStage === "restoring"
        ? (etaRec !== undefined && etaRec.endTimeMs !== null
            ? remainingSecondsFromEnd(
                etaRec.endTimeMs,
                nowMs,
                etaRec.exactZero,
                etaRec.lastReportNowMs,
                params.tickJumpedAtMs ?? null,
              )
            : (progress?.etaSeconds ?? null))
        : null;

    const rawError =
      meta.bucket === "failed"
        ? (outcome?.error ??
          job.error ??
          (progress?.stage === "failed" ? (progress.message ?? null) : null))
        : null;

    return {
      id: job.id,
      inputPath: job.inputPath,
      outputPath: job.outputPath ?? null,
      hasOutput,
      fileName: fileNameFromPath(job.inputPath),
      restoreEnabled: job.restoreEnabled,
      stageKey: effectiveStage,
      stageLabel: meta.label,
      bucket: meta.bucket,
      tone: meta.tone,
      shape: meta.shape,
      verdict: job.verdict ?? triage?.verdict ?? null,
      formatLabel: formatWithBitrate(job.outputFormat, job.bitrateKbps),
      chunk,
      chunks,
      channel,
      percent,
      chunkLabel,
      etaSeconds,
      etaText: effectiveStage === "restoring" ? formatEta(etaSeconds) : "—",
      deviceChip: resolveDeviceChip({
        restoreEnabled: job.restoreEnabled,
        fallbackDetail,
        outcomeDevice: outcome?.device,
        provenanceDevice: parseProvenanceDevice(job.provenance),
        appDevice: params.appDevice,
        openedDevice: progress?.device,
        bucket: meta.bucket,
      }),
      clamped: outcome?.clamped ?? job.clamped ?? 0,
      unsupportedFields: outcome?.unsupportedFields ?? job.unsupportedFields ?? [],
      errorMessage: meta.bucket === "failed" ? friendlyJobError(rawError) : null,
      errorDetail: rawError,
      skipReason:
        outcome?.skipReason ??
        job.skipReason ??
        (effectiveStage === "skipped" && progress?.stage === "skipped"
          ? (progress.message ?? null)
          : null),
      isStalled: meta.bucket === "active" && params.stalledJobIds.has(job.id),
    };
  });

  return { items, counts };
}
