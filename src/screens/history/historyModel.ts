import type {
  CompareUnavailableReason,
  DeviceSetting,
  HistoryRowView,
  OutputFormatView,
} from "../../bindings";
import type { BridgeState } from "../../bridge/reducer";
import { formatCount } from "../restore/triageModel";

export const HISTORY_PAGE_SIZE = 100;
export const HISTORY_ROW_HEIGHT = 36;
export const HISTORY_COMPACT_ROW_HEIGHT = 68;
export const HISTORY_TINY_ROW_HEIGHT = 88;
export const HISTORY_PREFETCH_ROWS = 25;
export const HISTORY_LOADING_DELAY_MS = 1000;
export const HISTORY_MAX_HEAD_PAGES = 10;

export function historyRowHeightForWidth(width: number): number {
  if (width > 0 && width <= 480) {
    return HISTORY_TINY_ROW_HEIGHT;
  }
  if (width > 0 && width <= 720) {
    return HISTORY_COMPACT_ROW_HEIGHT;
  }
  return HISTORY_ROW_HEIGHT;
}

export type HistoryResultKind = "restored" | "encode-only" | "skipped" | "failed";
export type HistoryTone = "ok" | "warn" | "danger" | "muted";

export interface HistoryResultMeta {
  kind: HistoryResultKind;
  label: string;
  tone: HistoryTone;
}

export function historyResultMeta(
  row: Pick<HistoryRowView, "result" | "compareReason">,
): HistoryResultMeta {
  if (row.result === "restored" && row.compareReason === "encode_only") {
    return { kind: "encode-only", label: "Encoded only", tone: "muted" };
  }
  switch (row.result) {
    case "restored":
      return { kind: "restored", label: "Restored", tone: "ok" };
    case "skipped":
      return { kind: "skipped", label: "Skipped", tone: "warn" };
    case "failed":
      return { kind: "failed", label: "Failed", tone: "danger" };
  }
}

export function formatRecordedAt(unixSeconds: number): string {
  if (!Number.isFinite(unixSeconds)) {
    return "";
  }
  const date = new Date(unixSeconds * 1000);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${pad(date.getHours())}:${pad(date.getMinutes())}`;
}

export function formatOutputFormat(
  format: OutputFormatView | null | undefined,
): string | null {
  switch (format) {
    case "flac":
      return "FLAC";
    case "wav":
      return "WAV";
    case "opus":
      return "Opus";
    default:
      return null;
  }
}

export function formatDevice(
  device: DeviceSetting | null | undefined,
): string | null {
  switch (device) {
    case "cpu":
      return "CPU";
    case "gpu":
      return "GPU";
    case "auto":
      return "Auto";
    default:
      return null;
  }
}

export function compareReasonShort(
  reason: CompareUnavailableReason | null | undefined,
): string {
  switch (reason) {
    case "input_missing":
      return "Source missing";
    case "output_missing":
      return "Output missing";
    case "encode_only":
      return "Encode only";
    case "not_restored":
      return "Not restored";
    default:
      return "Unavailable";
  }
}

export function compareReasonMessage(
  reason: CompareUnavailableReason | null | undefined,
): string {
  switch (reason) {
    case "input_missing":
      return "The source file of that restore is gone. Melomae cannot play a compare without it.";
    case "output_missing":
      return "The restored file of that restore is gone. Run the restore again to compare.";
    case "encode_only":
      return "That job only converted the file. It has no restored version to compare.";
    case "not_restored":
      return "That restore did not finish. There is no restored version to compare.";
    default:
      return "Compare is not available for this row.";
  }
}

export function formatHistoryCount(
  total: number,
  hasFilter: boolean,
  unfilteredTotal?: number | null,
): string {
  const formatted = formatCount(total);
  if (hasFilter) {
    const overall = Math.max(unfilteredTotal ?? total, total);
    return `${formatted} of ${formatCount(overall)}`;
  }
  return total === 1 ? "1 song" : `${formatted} songs`;
}

export function deriveTerminalJobSignal(
  historyVersion: number,
  bridge: BridgeState,
): string {
  const parts: string[] = [String(historyVersion)];
  for (const [key, stream] of Object.entries(bridge.streams)) {
    if (!key.startsWith("batch:") || key === "batch:null") {
      continue;
    }
    const stage = stream.latest?.stage;
    if (
      stage === "done" ||
      stage === "failed" ||
      stage === "skipped" ||
      stage === "cancelled"
    ) {
      parts.push(`${key}:${stream.attemptId}:${stage}:${stream.lastSeq}`);
    }
  }
  parts.sort();
  return parts.join("|");
}

export function mergeUniqueById(
  existing: HistoryRowView[],
  incoming: HistoryRowView[],
): HistoryRowView[] {
  const seen = new Set(existing.map((r) => r.id));
  const merged = existing.slice();
  for (const row of incoming) {
    if (!seen.has(row.id)) {
      seen.add(row.id);
      merged.push(row);
    }
  }
  return merged;
}

export interface HistoryViewSnapshot {
  filterText: string;
  rows: HistoryRowView[];
  nextCursor: number | null;
  total: number;
  unfilteredTotal: number | null;
  loaded: boolean;
  scrollTop: number;
  focusedId: number | null;
  openDetailId: number | null;
  refreshSignal: string;
}

let savedSnapshot: HistoryViewSnapshot | null = null;

export function getHistoryViewSnapshot(): HistoryViewSnapshot | null {
  return savedSnapshot;
}

export function saveHistoryViewSnapshot(snapshot: HistoryViewSnapshot): void {
  savedSnapshot = snapshot;
}

export function resetHistoryViewState(): void {
  savedSnapshot = null;
}
