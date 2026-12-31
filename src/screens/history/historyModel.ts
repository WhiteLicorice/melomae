// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import type {
  CompareUnavailableReason,
  DeviceSetting,
  HistoryRowView,
  OutputFormatView,
} from "../../bindings";
import type { BridgeState } from "../../bridge/reducer";
import { formatWithBitrate } from "../outputFormat";
import { formatCount } from "../restore/triageModel";

export const HISTORY_PAGE_SIZE = 100;
export const HISTORY_END_PAGE_SIZE = 500;
export const HISTORY_ROW_HEIGHT = 36;
export const HISTORY_STACKED_ROW_HEIGHT = 52;
export const HISTORY_COMPACT_ROW_HEIGHT = 68;
export const HISTORY_TINY_ROW_HEIGHT = 88;
export const HISTORY_PREFETCH_ROWS = 25;
export const HISTORY_LOADING_DELAY_MS = 1000;
export const HISTORY_MAX_HEAD_PAGES = 10;
export const HISTORY_COMPACT_BREAKPOINT = 828;
export const HISTORY_TINY_BREAKPOINT = 480;
/**
 * The wide table keeps the full Format and Device columns only when its
 * file column still gets 280px for the name. Its fixed columns, gaps and
 * padding take 690px of the table width, so 690 + 280 = 970.
 */
export const HISTORY_WIDE_NAME_MIN_CONTAINER = 970;
export const HISTORY_VIEW_STORAGE_KEY = "melomae.history.view";

export type HistoryRowMode = "wide" | "stacked" | "compact" | "tiny";

export function historyRowModeForWidth(width: number): HistoryRowMode {
  if (width > 0 && width <= HISTORY_TINY_BREAKPOINT) {
    return "tiny";
  }
  if (width > 0 && width <= HISTORY_COMPACT_BREAKPOINT) {
    return "compact";
  }
  if (width > 0 && width < HISTORY_WIDE_NAME_MIN_CONTAINER) {
    return "stacked";
  }
  return "wide";
}

export function historyRowHeightForMode(mode: HistoryRowMode): number {
  switch (mode) {
    case "tiny":
      return HISTORY_TINY_ROW_HEIGHT;
    case "compact":
      return HISTORY_COMPACT_ROW_HEIGHT;
    case "stacked":
      return HISTORY_STACKED_ROW_HEIGHT;
    case "wide":
      return HISTORY_ROW_HEIGHT;
  }
}

export function historyRowHeightForWidth(width: number): number {
  return historyRowHeightForMode(historyRowModeForWidth(width));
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
  bitrateKbps?: number | null,
): string | null {
  return formatWithBitrate(format, bitrateKbps);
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
      return "Encoded only";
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
  rowHeight?: number;
  focusedId: number | null;
  openDetailId: number | null;
  refreshSignal: string;
}

export interface HistoryStoredSnapshot {
  filterText: string;
  scrollTop: number;
  rowHeight: number;
  focusedId: number | null;
  openDetailId: number | null;
  loadedCount: number;
  total: number;
  unfilteredTotal: number | null;
  refreshSignal: string;
}

let savedSnapshot: HistoryViewSnapshot | null = null;

export function getHistoryViewSnapshot(): HistoryViewSnapshot | null {
  return savedSnapshot;
}

export function loadHistoryStoredSnapshot(): HistoryStoredSnapshot | null {
  try {
    if (typeof window === "undefined" || !window.sessionStorage) {
      return null;
    }
    const raw = window.sessionStorage.getItem(HISTORY_VIEW_STORAGE_KEY);
    if (!raw) {
      return null;
    }
    const parsed = JSON.parse(raw) as Partial<HistoryStoredSnapshot>;
    if (typeof parsed.filterText !== "string") {
      return null;
    }
    return {
      filterText: parsed.filterText,
      scrollTop:
        typeof parsed.scrollTop === "number" && Number.isFinite(parsed.scrollTop)
          ? Math.max(0, parsed.scrollTop)
          : 0,
      rowHeight:
        typeof parsed.rowHeight === "number" &&
        Number.isFinite(parsed.rowHeight) &&
        parsed.rowHeight > 0
          ? parsed.rowHeight
          : HISTORY_ROW_HEIGHT,
      focusedId: typeof parsed.focusedId === "number" ? parsed.focusedId : null,
      openDetailId:
        typeof parsed.openDetailId === "number" ? parsed.openDetailId : null,
      loadedCount:
        typeof parsed.loadedCount === "number" &&
        Number.isFinite(parsed.loadedCount)
          ? Math.max(0, Math.floor(parsed.loadedCount))
          : 0,
      total:
        typeof parsed.total === "number" && Number.isFinite(parsed.total)
          ? Math.max(0, Math.floor(parsed.total))
          : 0,
      unfilteredTotal:
        typeof parsed.unfilteredTotal === "number" &&
        Number.isFinite(parsed.unfilteredTotal)
          ? Math.max(0, Math.floor(parsed.unfilteredTotal))
          : null,
      refreshSignal:
        typeof parsed.refreshSignal === "string" ? parsed.refreshSignal : "0",
    };
  } catch {
    return null;
  }
}

export function saveHistoryViewSnapshot(snapshot: HistoryViewSnapshot): void {
  savedSnapshot = snapshot;
  try {
    if (typeof window === "undefined" || !window.sessionStorage) {
      return;
    }
    const stored: HistoryStoredSnapshot = {
      filterText: snapshot.filterText,
      scrollTop: snapshot.scrollTop,
      rowHeight: snapshot.rowHeight ?? HISTORY_ROW_HEIGHT,
      focusedId: snapshot.focusedId,
      openDetailId: snapshot.openDetailId,
      loadedCount: snapshot.rows.length,
      total: snapshot.total,
      unfilteredTotal: snapshot.unfilteredTotal,
      refreshSignal: snapshot.refreshSignal,
    };
    window.sessionStorage.setItem(
      HISTORY_VIEW_STORAGE_KEY,
      JSON.stringify(stored),
    );
  } catch {
    // Ignore storage quota or privacy mode errors.
  }
}

export function clearHistoryViewSnapshot(): void {
  savedSnapshot = null;
  try {
    if (typeof window !== "undefined" && window.sessionStorage) {
      window.sessionStorage.removeItem(HISTORY_VIEW_STORAGE_KEY);
    }
  } catch {
    // Ignore storage errors.
  }
}

export function resetHistoryViewState(): void {
  savedSnapshot = null;
}
