import type {
  CompareLoadStage,
  CompareSource,
  CompareStateView,
  ErrorCode,
  HistoryRowView,
  JobView,
} from "../../bindings";
import { fileNameFromPath, parseProvenanceDevice } from "../queue/queueModel";

export type CompareOrigin = "queue" | "history";

export type CompareStatus =
  | "idle"
  | "loading"
  | "ready"
  | "failed"
  | "replaced"
  | "empty";

export interface CompareMeta {
  fileName: string;
  outputFormat?: string | null;
  device?: string | null;
  recordedAt?: number | null;
  inputPath?: string | null;
  outputPath?: string | null;
}

export interface StoredCompareSession {
  origin: CompareOrigin;
  source: CompareSource | null;
  meta: CompareMeta | null;
}

export const COMPARE_SESSION_STORAGE_KEY = "melomae.compare.session";
export const LOADING_DELAY_MS = 1000;
export const SEEK_STEP_MS = 5000;
export const SEEK_THROTTLE_MS = 100;

export const LOAD_STAGE_LABELS: Record<CompareLoadStage, string> = {
  checking_files: "Checking files",
  decoding_input: "Reading source",
  decoding_output: "Reading restored",
  measuring_loudness: "Measuring loudness",
};

export const LOAD_STAGE_PERCENT: Record<CompareLoadStage, number> = {
  checking_files: 25,
  decoding_input: 50,
  decoding_output: 75,
  measuring_loudness: 90,
};

export const GENERATED_DETAIL_HELP =
  "Apollo generates plausible high frequencies from patterns in its training data. The result is a reconstruction, not the original recording.";

export const EQUAL_LOUDNESS_LABEL = "Equal loudness when comparing";

export const VOLUME_MATCHING_HELP =
  "Lowers the louder version using EBU R128 loudness so both play equally loud. This changes playback only and never changes a file.";

const NON_RETRYABLE_CODES = new Set<ErrorCode>([
  "compare_too_long",
  "compare_encode_only",
  "compare_not_restored",
  "compare_not_finished",
  "job_not_found",
  "history_not_found",
]);

export function canRetryCompareError(code: ErrorCode): boolean {
  return !NON_RETRYABLE_CODES.has(code);
}

export function formatTimeMs(ms: number): string {
  const safeSeconds = Math.max(0, Math.floor((Number.isFinite(ms) ? ms : 0) / 1000));
  const hours = Math.floor(safeSeconds / 3600);
  const minutes = Math.floor((safeSeconds % 3600) / 60);
  const seconds = safeSeconds % 60;
  const paddedSeconds = String(seconds).padStart(2, "0");
  if (hours > 0) {
    return `${hours}:${String(minutes).padStart(2, "0")}:${paddedSeconds}`;
  }
  return `${minutes}:${paddedSeconds}`;
}

function formatDurationWords(ms: number): string {
  const safeSeconds = Math.max(0, Math.floor((Number.isFinite(ms) ? ms : 0) / 1000));
  const minutes = Math.floor(safeSeconds / 60);
  const seconds = safeSeconds % 60;
  const minuteLabel = minutes === 1 ? "minute" : "minutes";
  const secondLabel = seconds === 1 ? "second" : "seconds";
  return `${minutes} ${minuteLabel} ${seconds} ${secondLabel}`;
}

export function formatSliderValueText(positionMs: number, lengthMs: number): string {
  return `${formatDurationWords(positionMs)} of ${formatDurationWords(lengthMs)}`;
}

function formatDb(value: number): string {
  const rounded = Math.round(value * 10) / 10;
  if (Object.is(rounded, -0) || rounded === 0) {
    return "0.0";
  }
  return rounded > 0 ? `+${rounded.toFixed(1)}` : rounded.toFixed(1);
}

export function formatVolumeOffset(state: CompareStateView): string | null {
  if (!state.volumeMatching) {
    return null;
  }
  const gainA = typeof state.gainADb === "number" && Number.isFinite(state.gainADb) ? state.gainADb : 0;
  const gainB = typeof state.gainBDb === "number" && Number.isFinite(state.gainBDb) ? state.gainBDb : 0;

  if (Math.abs(gainB) >= 0.05) {
    return `${formatDb(gainB)} dB on Restored`;
  }
  if (Math.abs(gainA) >= 0.05) {
    return `${formatDb(gainA)} dB on Source`;
  }
  if (state.loudnessADb != null && state.loudnessBDb != null) {
    return "0.0 dB";
  }
  return null;
}

export function formatCompareFormat(value: string | null | undefined): string | null {
  if (!value) {
    return null;
  }
  const lower = value.toLowerCase();
  const extMatch = /\.([a-z0-9]+)$/.exec(lower);
  const raw = extMatch ? extMatch[1] : lower;
  switch (raw) {
    case "flac":
      return "FLAC";
    case "wav":
      return "WAV";
    case "opus":
    case "ogg":
      return "Opus";
    default:
      return raw.length > 0 && raw.length <= 6 ? raw.toUpperCase() : null;
  }
}

export function formatCompareDevice(value: string | null | undefined): string | null {
  if (!value) {
    return null;
  }
  const lower = value.toLowerCase();
  if (lower === "gpu") {
    return "GPU";
  }
  if (lower === "cpu") {
    return "CPU";
  }
  return value;
}

export function formatCompareDate(
  recordedAt: number | null | undefined,
  provenance?: string | null,
): string | null {
  if (provenance) {
    const match = /\bdate=(\d{4}-\d{2}-\d{2})/.exec(provenance);
    if (match) {
      return match[1];
    }
  }
  if (typeof recordedAt !== "number" || !Number.isFinite(recordedAt) || recordedAt <= 0) {
    return null;
  }
  const date = new Date(recordedAt * 1000);
  if (Number.isNaN(date.getTime())) {
    return null;
  }
  return date.toISOString().slice(0, 10);
}

export function compareMetaFromJob(job: JobView): CompareMeta {
  return {
    fileName: fileNameFromPath(job.inputPath),
    outputFormat: formatCompareFormat(job.outputPath),
    device: formatCompareDevice(parseProvenanceDevice(job.provenance)),
    recordedAt: job.createdAt,
    inputPath: job.inputPath,
    outputPath: job.outputPath ?? null,
  };
}

export function compareMetaFromHistory(row: HistoryRowView): CompareMeta {
  return {
    fileName: row.fileName || fileNameFromPath(row.inputPath),
    outputFormat: formatCompareFormat(row.outputFormat ?? row.outputPath),
    device: formatCompareDevice(row.device ?? parseProvenanceDevice(row.provenance)),
    recordedAt: row.recordedAt,
    inputPath: row.inputPath,
    outputPath: row.outputPath ?? null,
  };
}

export function compareSourceKey(source: CompareSource): string {
  return source.kind === "job" ? `job:${source.job_id}` : `history:${source.history_id}`;
}

export function saveCompareSession(session: StoredCompareSession): void {
  try {
    window.sessionStorage.setItem(COMPARE_SESSION_STORAGE_KEY, JSON.stringify(session));
  } catch {
    // Ignore storage quota or restricted context errors.
  }
}

export function loadCompareSession(): StoredCompareSession | null {
  try {
    const raw = window.sessionStorage.getItem(COMPARE_SESSION_STORAGE_KEY);
    if (!raw) {
      return null;
    }
    const parsed = JSON.parse(raw) as Partial<StoredCompareSession>;
    const origin: CompareOrigin = parsed.origin === "history" ? "history" : "queue";
    const source =
      parsed.source &&
      ((parsed.source.kind === "job" && typeof parsed.source.job_id === "number") ||
        (parsed.source.kind === "history" && typeof parsed.source.history_id === "number"))
        ? parsed.source
        : null;
    const meta =
      parsed.meta && typeof parsed.meta.fileName === "string"
        ? {
            fileName: parsed.meta.fileName,
            outputFormat: parsed.meta.outputFormat ?? null,
            device: parsed.meta.device ?? null,
            recordedAt: typeof parsed.meta.recordedAt === "number" ? parsed.meta.recordedAt : null,
            inputPath: typeof parsed.meta.inputPath === "string" ? parsed.meta.inputPath : null,
            outputPath: typeof parsed.meta.outputPath === "string" ? parsed.meta.outputPath : null,
          }
        : null;
    return { origin, source, meta };
  } catch {
    return null;
  }
}

export function clearCompareSession(): void {
  try {
    window.sessionStorage.removeItem(COMPARE_SESSION_STORAGE_KEY);
  } catch {
    // Ignore storage errors.
  }
}
