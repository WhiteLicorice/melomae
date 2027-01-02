// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { open } from "@tauri-apps/plugin-dialog";

import type {
  BatchItemInput,
  JobOutcomeView,
  JobResultView,
  JobView,
  TriageView,
  VerdictView,
} from "../../bindings";

export const CUTOFF_MAX_HZ = 22050;

export const AUDIO_EXTENSIONS = [
  "mp3",
  "m4a",
  "wav",
  "aiff",
  "aif",
  "flac",
  "opus",
  "ogg",
  "webm",
] as const;

export const VERDICT_ORDER: readonly VerdictView[] = [
  "restore",
  "low-benefit",
  "suspect-lossless",
  "lossless",
  "unreadable",
];

export const BATCH_RESULT_ORDER: readonly JobResultView[] = [
  "restored",
  "skipped",
  "failed",
  "cancelled",
];

export type VerdictTone = "accent" | "warn" | "muted" | "danger";

export interface VerdictMeta {
  verdict: VerdictView;
  label: string;
  tone: VerdictTone;
  explanation: string;
  defaultSelected: boolean;
}

/** Plain labels and explanations from interface-proposal.md section 1. */
export const VERDICT_META: Record<VerdictView, VerdictMeta> = {
  restore: {
    verdict: "restore",
    label: "Can restore",
    tone: "accent",
    explanation:
      "The file lost high frequencies. Melomae can add plausible detail.",
    defaultSelected: true,
  },
  "low-benefit": {
    verdict: "low-benefit",
    label: "Little to gain",
    tone: "warn",
    explanation:
      "The file kept most of its high frequencies. Restoring adds generated detail that may not help.",
    defaultSelected: true,
  },
  "suspect-lossless": {
    verdict: "suspect-lossless",
    label: "Looks converted",
    tone: "warn",
    explanation:
      "The file is marked as a full-quality format, but its high frequencies look like a converted file. Check the source.",
    defaultSelected: true,
  },
  lossless: {
    verdict: "lossless",
    label: "Already full bandwidth",
    tone: "muted",
    explanation:
      "The file kept its full frequency range. Restoring would add generated detail to audio that lost nothing.",
    defaultSelected: false,
  },
  unreadable: {
    verdict: "unreadable",
    label: "Can't read",
    tone: "danger",
    explanation:
      "Melomae could not decode this file. The reason is shown on the row.",
    defaultSelected: false,
  },
};

export type BatchResultTone = "ok" | "warn" | "danger" | "muted";

export const BATCH_RESULT_META: Record<
  JobResultView,
  { result: JobResultView; label: string; tone: BatchResultTone }
> = {
  restored: { result: "restored", label: "Restored", tone: "ok" },
  skipped: { result: "skipped", label: "Skipped", tone: "warn" },
  failed: { result: "failed", label: "Failed", tone: "danger" },
  cancelled: { result: "cancelled", label: "Cancelled", tone: "muted" },
};

const COUNT_FORMATTER = new Intl.NumberFormat("en-US");

export function formatCount(value: number): string {
  return COUNT_FORMATTER.format(value);
}

/**
 * Map raw decoder/probe error strings to a short plain summary.
 * Keeps the raw text in `detail` so the row can put it behind Details.
 */
export function humanizeRowReason(raw: string): {
  summary: string;
  detail: string | null;
} {
  const trimmed = raw.trim();
  if (/no suitable format reader|unsupported feature|probe/i.test(trimmed)) {
    return { summary: "Unsupported or corrupt file", detail: trimmed };
  }
  if (/permission denied|access is denied/i.test(trimmed)) {
    return { summary: "Cannot open file", detail: trimmed };
  }
  if (/no such file|not found|cannot find/i.test(trimmed)) {
    return { summary: "File missing", detail: trimmed };
  }
  if (/malformed|unexpected eof|corrupt|invalid frame|decode/i.test(trimmed)) {
    if (trimmed.length <= 36 && !/[():]/.test(trimmed)) {
      return { summary: trimmed, detail: null };
    }
    return { summary: "Cannot decode", detail: trimmed };
  }
  if (trimmed.length > 36 || /[():]/.test(trimmed)) {
    return { summary: "Cannot decode", detail: trimmed };
  }
  return { summary: trimmed, detail: null };
}

/** Default selection follows SRS §4.5. */
export function defaultSelectedForVerdict(verdict: VerdictView): boolean {
  return VERDICT_META[verdict].defaultSelected;
}

/**
 * Paths whose current triage row belongs to a job that ended well.
 *
 * A done job row is the source. A job counts for a row only when the job
 * row is at least as new as the row's scan time, so a song that is removed
 * and added again starts as a new row with the default tick.
 */
export function finishedRestorePaths(
  rows: readonly TriageView[],
  jobs: readonly JobView[],
): ReadonlySet<string> {
  const finished = new Set<string>();
  if (rows.length === 0 || jobs.length === 0) {
    return finished;
  }
  for (const row of rows) {
    if (
      jobs.some(
        (job) =>
          job.state === "done" &&
          job.inputPath === row.path &&
          job.createdAt >= row.scannedAt,
      )
    ) {
      finished.add(row.path);
    }
  }
  return finished;
}

export function isSelectable(item: Pick<TriageView, "verdict">): boolean {
  return item.verdict !== "unreadable";
}

export function cutoffFraction(hz: number | null | undefined): number | null {
  if (typeof hz !== "number" || !Number.isFinite(hz)) {
    return null;
  }
  return Math.min(1, Math.max(0, hz / CUTOFF_MAX_HZ));
}

export function formatCutoffKhz(hz: number | null | undefined): string {
  if (typeof hz !== "number" || !Number.isFinite(hz)) {
    return "—";
  }
  if (Math.abs(hz - CUTOFF_MAX_HZ) < 1 || hz > CUTOFF_MAX_HZ) {
    return "22.05 kHz";
  }
  return `${(hz / 1000).toFixed(1)} kHz`;
}

export function formatDuration(seconds: number | null | undefined): string {
  if (typeof seconds !== "number" || !Number.isFinite(seconds) || seconds < 0) {
    return "—";
  }
  const whole = Math.floor(seconds);
  const hours = Math.floor(whole / 3600);
  const minutes = Math.floor((whole % 3600) / 60);
  const secs = whole % 60;
  const paddedSecs = String(secs).padStart(2, "0");
  if (hours > 0) {
    return `${hours}:${String(minutes).padStart(2, "0")}:${paddedSecs}`;
  }
  return `${minutes}:${paddedSecs}`;
}

export function formatCodecBitrate(
  codec: string | null | undefined,
  bitrateKbps: number | null | undefined,
): string | null {
  const cleanCodec = codec?.trim() ? codec.trim().toUpperCase() : null;
  const cleanBitrate =
    typeof bitrateKbps === "number" &&
    Number.isFinite(bitrateKbps) &&
    bitrateKbps > 0
      ? `${Math.round(bitrateKbps)} kb/s`
      : null;
  if (cleanCodec && cleanBitrate) {
    return `${cleanCodec} · ${cleanBitrate}`;
  }
  return cleanCodec ?? cleanBitrate;
}

export function formatAudioFormat(
  item: Pick<TriageView, "codec" | "container" | "bitrateKbps">,
): string {
  return formatCodecBitrate(item.codec ?? item.container ?? null, item.bitrateKbps) ?? "—";
}

export function fileNameOf(filePath: string): string {
  const normalized = filePath.replace(/[\\/]+$/, "");
  const index = Math.max(
    normalized.lastIndexOf("\\"),
    normalized.lastIndexOf("/"),
  );
  if (index === -1) {
    return filePath;
  }
  return normalized.slice(index + 1) || filePath;
}

export function parentDirOf(filePath: string): string {
  const index = Math.max(filePath.lastIndexOf("\\"), filePath.lastIndexOf("/"));
  if (index <= 0) {
    return filePath;
  }
  if (index === 2 && /^[a-zA-Z]:/.test(filePath)) {
    return filePath.slice(0, 3);
  }
  return filePath.slice(0, index);
}

export function isWindowsPath(filePath: string): boolean {
  return filePath.includes("\\") || /^[a-zA-Z]:/.test(filePath);
}

function pathParts(filePath: string): string[] {
  const windows = isWindowsPath(filePath);
  const cleaned = windows ? filePath.toLowerCase() : filePath;
  return cleaned
    .split(/[\\/]+/)
    .filter((part, idx) => part.length > 0 || (idx === 0 && !windows));
}

export function normalizePathKey(filePath: string): string {
  return pathParts(filePath).join("/");
}

function rawPathParts(filePath: string): string[] {
  const windows = isWindowsPath(filePath);
  return filePath
    .split(/[\\/]+/)
    .filter((part, idx) => part.length > 0 || (idx === 0 && !windows));
}

/**
 * Compute muted second-line folder labels for rows so subfolders are visible,
 * files directly inside a single root have no second line, multiple added roots
 * prepend the root name, and same-name rows with no scan root still differ.
 */
export function buildFolderLabels(
  rows: readonly Pick<TriageView, "path" | "scanRoot">[],
): Map<string, string> {
  const labels = new Map<string, string>();
  const scanRoots = rows
    .map((row) =>
      row.scanRoot && row.scanRoot.trim().length > 0 ? row.scanRoot : null,
    )
    .filter((root): root is string => root !== null);
  const nonEmptyRoots = new Set(scanRoots.map(normalizePathKey));
  const multiRoot = nonEmptyRoots.size > 1;
  const byName = new Map<
    string,
    Array<{ path: string; parent: string; matched: boolean }>
  >();

  for (const row of rows) {
    const matchedRoot =
      row.scanRoot && row.scanRoot.trim().length > 0 ? row.scanRoot : null;
    const matched = matchedRoot !== null;
    if (matchedRoot !== null) {
      const sep = isWindowsPath(row.path) ? "\\" : "/";
      const parentParts = rawPathParts(parentDirOf(row.path));
      const rootParts = rawPathParts(matchedRoot);
      const isSingleFileRoot =
        normalizePathKey(matchedRoot) === normalizePathKey(row.path);
      if (!isSingleFileRoot) {
        const relParts =
          parentParts.length >= rootParts.length
            ? parentParts.slice(rootParts.length)
            : [];
        const parts = multiRoot ? [fileNameOf(matchedRoot), ...relParts] : relParts;
        if (parts.length > 0) {
          labels.set(row.path, parts.join(sep));
        }
      }
    }
    const name = fileNameOf(row.path);
    const nameKey = isWindowsPath(row.path) ? name.toLowerCase() : name;
    const bucket = byName.get(nameKey) ?? [];
    bucket.push({ path: row.path, parent: parentDirOf(row.path), matched });
    byName.set(nameKey, bucket);
  }

  // Disambiguate colliding file names across all rows (matched, unmatched, or mixed).
  for (const bucket of byName.values()) {
    const uniqueParents = [...new Set(bucket.map((item) => item.parent))];
    if (uniqueParents.length < 2) {
      continue;
    }
    const hasUnmatched = bucket.some((item) => !item.matched);
    if (!hasUnmatched) {
      const seenLabels = new Set<string>();
      const labelsByParent = new Map<string, string>();
      let allDistinct = true;
      for (const item of bucket) {
        const raw = labels.get(item.path) ?? "";
        const key = isWindowsPath(item.path) ? raw.toLowerCase() : raw;
        const prevForParent = labelsByParent.get(item.parent);
        if (prevForParent !== undefined && prevForParent !== key) {
          allDistinct = false;
          break;
        }
        if (prevForParent === undefined) {
          if (seenLabels.has(key)) {
            allDistinct = false;
            break;
          }
          labelsByParent.set(item.parent, key);
          seenLabels.add(key);
        }
      }
      if (allDistinct) {
        continue;
      }
    }
    const splitParents = new Map<string, string[]>();
    let maxLen = 1;
    for (const parent of uniqueParents) {
      const parts = rawPathParts(parent);
      splitParents.set(parent, parts);
      if (parts.length > maxLen) {
        maxLen = parts.length;
      }
    }
    let depth = 1;
    while (depth < maxLen) {
      const suffixes = new Set(
        uniqueParents.map((parent) =>
          (splitParents.get(parent) ?? []).slice(-depth).join("/").toLowerCase(),
        ),
      );
      if (suffixes.size === uniqueParents.length) {
        break;
      }
      depth++;
    }
    for (const item of bucket) {
      const sep = isWindowsPath(item.path) ? "\\" : "/";
      const parts = splitParents.get(item.parent) ?? [];
      const suffix = parts.slice(-depth).join(sep);
      if (suffix) {
        labels.set(item.path, suffix);
      }
    }
  }

  return labels;
}

/**
 * Resolve the mirroring input root for a row. The scan root stored on the
 * row is the one root, so nested subfolders keep their full relative path
 * after a route change and after a restart. A row with no stored root
 * fails here. The bridge refuses such a row again from the store. No
 * parent folder fallback stands.
 */
export function resolveInputRoot(
  row: Pick<TriageView, "path" | "scanRoot">,
): string {
  if (row.scanRoot && row.scanRoot.trim().length > 0) {
    return row.scanRoot;
  }
  throw new Error(
    `No scan folder is stored for ${row.path}. Scan the folder again.`,
  );
}

/**
 * Build batch items for the bridge. Sends only paths and the restore choice;
 * the verdict comes from the stored triage row in the bridge.
 */
export function buildBatchItems(
  rows: readonly TriageView[],
  selectedPaths: ReadonlySet<string>,
  restoreEnabled: boolean,
): BatchItemInput[] {
  const items: BatchItemInput[] = [];
  for (const row of rows) {
    if (!isSelectable(row) || !selectedPaths.has(row.path)) {
      continue;
    }
    items.push({
      inputRoot: resolveInputRoot(row),
      inputPath: row.path,
      restoreEnabled,
    });
  }
  return items;
}

export function computeVerdictCounts(
  rows: readonly TriageView[],
): Record<VerdictView, number> {
  const counts: Record<VerdictView, number> = {
    restore: 0,
    "low-benefit": 0,
    "suspect-lossless": 0,
    lossless: 0,
    unreadable: 0,
  };
  for (const row of rows) {
    counts[row.verdict]++;
  }
  return counts;
}

export function computeBatchResultCounts(
  outcomes: readonly JobOutcomeView[],
): Record<JobResultView, number> {
  const counts: Record<JobResultView, number> = {
    restored: 0,
    skipped: 0,
    failed: 0,
    cancelled: 0,
  };
  for (const outcome of outcomes) {
    counts[outcome.result]++;
  }
  return counts;
}

export function filterDroppedPaths(paths: readonly string[]): string[] {
  return paths.map((p) => p.trim()).filter((p) => p.length > 0);
}

export function normalizeDialogSelection(
  result: string | string[] | null,
): string[] {
  if (result === null) {
    return [];
  }
  const list = Array.isArray(result) ? result : [result];
  return filterDroppedPaths(list);
}

export async function pickFolders(): Promise<string[]> {
  const result = await open({ directory: true, multiple: true });
  return normalizeDialogSelection(result);
}

export async function pickOutputFolder(
  defaultPath?: string | null,
): Promise<string | null> {
  const result = await open({
    directory: true,
    multiple: false,
    ...(defaultPath ? { defaultPath } : {}),
  });
  const list = normalizeDialogSelection(result);
  return list[0] ?? null;
}

export async function pickAudioFiles(): Promise<string[]> {
  const result = await open({
    directory: false,
    multiple: true,
    filters: [
      {
        name: "Audio",
        extensions: [...AUDIO_EXTENSIONS],
      },
    ],
  });
  return normalizeDialogSelection(result);
}

export interface DropListenerCallbacks {
  onDragStateChange: (active: boolean) => void;
  onDropPaths: (paths: string[]) => void;
}

/**
 * Subscribe to Tauri's native drag-and-drop webview event (tauri://drag-*).
 * Returns an unlisten function for cleanup.
 */
export async function attachDropListener(
  callbacks: DropListenerCallbacks,
): Promise<() => void> {
  const unlisten = await getCurrentWebview().onDragDropEvent((event) => {
    const payload = event.payload;
    if (payload.type === "enter" || payload.type === "over") {
      callbacks.onDragStateChange(true);
    } else if (payload.type === "drop") {
      callbacks.onDragStateChange(false);
      const paths = filterDroppedPaths(payload.paths);
      if (paths.length > 0) {
        callbacks.onDropPaths(paths);
      }
    } else {
      callbacks.onDragStateChange(false);
    }
  });
  return unlisten;
}
