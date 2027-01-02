// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type MouseEvent as ReactMouseEvent,
} from "react";
import { useVirtualizer } from "@tanstack/react-virtual";

import type {
  AppStateView,
  BatchAck,
  BatchItemInput,
  BatchReportView,
  CommandError,
  JobOutcomeView,
  JobResultView,
  LinkId,
  OutputFormatView,
  ScanAck,
  ScanReportView,
  SettingsPatch,
  SettingsView,
  TriageView,
  VerdictView,
} from "../bindings";
import { useApp } from "../bridge/AppStateProvider";
import { commands } from "../bridge/client";
import type { BridgeState } from "../bridge/reducer";
import { ErrorAlert } from "../components/ErrorAlert";
import { ConfirmDialog } from "../components/ConfirmDialog";
import {
  isOutputFolderError,
  isOutputFolderView,
  outputFolderViewToError,
} from "../components/outputFolder";
import { isFocusLost, restoreFocusIfLost } from "../components/focus";
import { ListErrorAlert } from "../components/ListErrorAlert";
import { StatusChip } from "../components/StatusChip";
import {
  BITRATE_CHOICES,
  FORMAT_LABEL,
  bitrateChoiceAriaLabel,
  bitrateChoiceLabel,
  bitrateForFormat,
  bitratePatch,
  isLossyFormat,
  type LossyFormat,
} from "./outputFormat";
import { CutoffMeter } from "./restore/CutoffMeter";
import { EstimateLegendTip } from "./restore/EstimateLegendTip";
import {
  attachDropListener,
  BATCH_RESULT_META,
  BATCH_RESULT_ORDER,
  buildBatchItems,
  buildFolderLabels,
  computeBatchResultCounts,
  computeVerdictCounts,
  defaultSelectedForVerdict,
  fileNameOf,
  finishedRestorePaths,
  formatAudioFormat,
  formatCount,
  formatDuration,
  humanizeRowReason,
  isSelectable,
  isWindowsPath,
  pickAudioFiles,
  pickFolders,
  pickOutputFolder,
  VERDICT_META,
  VERDICT_ORDER,
} from "./restore/triageModel";
import { BatchResultShape, VerdictShape } from "./restore/VerdictShape";
import "./RestoreScreen.css";

const ROW_HEIGHT = 36;
const EMPTY_FINISHED_PATHS: ReadonlySet<string> = new Set();

type PendingRemoveFocus =
  | { kind: "row"; removedPath: string; targetPath: string | null }
  | { kind: "all" };

function isCommandError(value: unknown): value is CommandError {
  return (
    typeof value === "object" &&
    value !== null &&
    "code" in value &&
    "message" in value &&
    typeof (value as { message: unknown }).message === "string" &&
    "detail" in value &&
    typeof (value as { detail: unknown }).detail === "string"
  );
}

function toCommandError(caught: unknown, fallback: string): CommandError {
  if (isCommandError(caught)) {
    return caught;
  }
  return {
    code: "internal",
    message: fallback,
    detail: String(caught),
  };
}

function outcomeReasonInfo(outcome: JobOutcomeView): {
  summary: string;
  detail: string | null;
} | null {
  if (outcome.result === "failed") {
    const trimmed = outcome.error?.trim() ?? "";
    if (!trimmed) {
      return null;
    }
    return trimmed.length <= 36
      ? { summary: trimmed, detail: null }
      : { summary: "Failed", detail: trimmed };
  }
  if (outcome.result === "skipped") {
    const trimmed = outcome.skipReason?.trim() ?? "";
    if (!trimmed) {
      return null;
    }
    return trimmed.length <= 36
      ? { summary: trimmed, detail: null }
      : { summary: "Skipped", detail: trimmed };
  }
  if (outcome.fallbackReason) {
    const trimmed = outcome.fallbackReason.trim();
    if (trimmed) {
      if (trimmed.length <= 36 && !/[():]/.test(trimmed)) {
        return { summary: trimmed, detail: null };
      }
      return {
        summary: /cpu/i.test(trimmed) ? "CPU instead of GPU" : "Fallback used",
        detail: trimmed,
      };
    }
  }
  if (outcome.unsupportedFields.length > 0) {
    const raw = `Dropped tags: ${outcome.unsupportedFields.join(", ")}`;
    if (raw.length <= 36) {
      return { summary: raw, detail: null };
    }
    const count = outcome.unsupportedFields.length;
    return {
      summary: count === 1 ? "Dropped 1 tag" : `Dropped ${formatCount(count)} tags`,
      detail: raw,
    };
  }
  if (outcome.tagWarning) {
    const trimmed = outcome.tagWarning.trim();
    if (trimmed) {
      return trimmed.length <= 36
        ? { summary: trimmed, detail: null }
        : { summary: "Tag warning", detail: trimmed };
    }
  }
  if (outcome.clamped > 0) {
    return { summary: `${formatCount(outcome.clamped)} clamped`, detail: null };
  }
  return null;
}

function rowReasonInfo(
  row: TriageView,
  outcome: JobOutcomeView | undefined,
): { summary: string; detail: string | null } | null {
  if (row.verdict === "unreadable") {
    return humanizeRowReason(row.reason ?? "Cannot decode");
  }
  if (outcome) {
    return outcomeReasonInfo(outcome);
  }
  return null;
}

interface ScanUiState {
  active: boolean;
  label: string;
  done: number | null;
  total: number | null;
  error: CommandError | null;
  finishedReport: ScanReportView | null;
}

function deriveScanState(bridge: BridgeState): ScanUiState {
  const latest = bridge.streams.scan?.latest;
  if (!latest) {
    return {
      active: false,
      label: "",
      done: null,
      total: null,
      error: null,
      finishedReport: null,
    };
  }
  const payload = latest.payload;
  if (payload.kind === "scanProgress") {
    const progress = payload.progress;
    if (progress.kind === "visiting") {
      const done = progress.done ?? 0;
      const total = progress.total ?? 0;
      return {
        active: true,
        label: `${formatCount(done)} / ${formatCount(total)}`,
        done,
        total,
        error: null,
        finishedReport: null,
      };
    }
    const found = progress.found ?? 0;
    return {
      active: true,
      label: `Found ${formatCount(found)}`,
      done: null,
      total: null,
      error: null,
      finishedReport: null,
    };
  }
  if (payload.kind === "scanFinished") {
    return {
      active: false,
      label: "",
      done: null,
      total: null,
      error: null,
      finishedReport: payload.report,
    };
  }
  if (payload.kind === "failed") {
    return {
      active: false,
      label: "",
      done: null,
      total: null,
      error: payload.error,
      finishedReport: null,
    };
  }
  return {
    active: false,
    label: "",
    done: null,
    total: null,
    error: null,
    finishedReport: null,
  };
}

function deriveBatchReport(
  bridge: BridgeState,
  appState: AppStateView | null,
): {
  running: boolean;
  report: BatchReportView | null;
} {
  const batchSummary = bridge.streams["batch:null"]?.latest;
  if (batchSummary?.payload.kind === "batchFinished") {
    return { running: false, report: batchSummary.payload.report };
  }
  if (batchSummary?.payload.kind === "failed") {
    return { running: false, report: null };
  }
  const hasActiveBatchSummary =
    batchSummary !== null && batchSummary !== undefined;
  const hasActiveJobStream = Object.entries(bridge.streams).some(
    ([key, stream]) =>
      key.startsWith("batch:") &&
      key !== "batch:null" &&
      stream.latest !== null &&
      stream.latest.stage !== "done" &&
      stream.latest.stage !== "failed" &&
      stream.latest.stage !== "cancelled" &&
      stream.latest.stage !== "skipped",
  );
  // Only a running batch locks the Restore screen. A scan entry has its
  // own scan state. A speed test entry can outlive the test in a stale
  // snapshot. Neither may lock the screen.
  const hasRunningAppStateJob =
    appState?.running.some((run) => run.kind === "batch") ?? false;
  return {
    running:
      hasActiveBatchSummary || hasActiveJobStream || hasRunningAppStateJob,
    report: null,
  };
}

export interface RestoreScreenViewProps {
  appState: AppStateView | null;
  bridge: BridgeState;
  triageItems: TriageView[];
  triageError?: CommandError | null;
  onStartScan: (roots: string[]) => Promise<ScanAck>;
  onCancelScan: () => Promise<null>;
  onStartBatch: (items: BatchItemInput[]) => Promise<BatchAck>;
  onSaveSettings: (patch: SettingsPatch) => Promise<SettingsView>;
  onValidateOutputFolder: (
    path: string,
  ) => Promise<{ path: string; ok: boolean }>;
  onNavigateQueue: () => void;
  onNavigateSettings?: () => void;
  onRefreshTriage: () => Promise<TriageView[]>;
  selectedPaths: ReadonlySet<string>;
  touchedPaths: ReadonlySet<string>;
  onSelectionChange: (selected: Set<string>, touched: Set<string>) => void;
  onRemoveTriageItems?: (paths: string[]) => Promise<void>;
  finishedPaths?: ReadonlySet<string>;
  restoreEnabledChoice: boolean | null;
  onRestoreEnabledChoiceChange: (enabled: boolean) => void;
  startError?: CommandError | null;
  onReportStartError?: (error: CommandError) => void;
  onClearStartError?: () => void;
  outputFolderError?: CommandError | null;
  outputFolderCheckVisible?: boolean;
  onReportOutputFolderError?: (error: CommandError) => void;
  onClearOutputFolderError?: () => void;
  pendingFormat?: OutputFormatView | null;
  savingFormat?: boolean;
  formatSaveError?: CommandError | null;
  startPending?: boolean;
  pendingStartItems?: BatchItemInput[] | null;
  onSaveOutputFormat?: (format: OutputFormatView) => Promise<CommandError | null>;
  onOpenLink?: (link: LinkId) => Promise<void>;
}

export function RestoreScreenView({
  appState,
  bridge,
  triageItems,
  triageError = null,
  onStartScan,
  onCancelScan,
  onStartBatch,
  onSaveSettings,
  onValidateOutputFolder,
  onNavigateQueue,
  onNavigateSettings,
  onRefreshTriage,
  selectedPaths,
  touchedPaths,
  onSelectionChange,
  onRemoveTriageItems,
  finishedPaths = EMPTY_FINISHED_PATHS,
  restoreEnabledChoice,
  onRestoreEnabledChoiceChange,
  startError = null,
  onReportStartError,
  onClearStartError,
  outputFolderError = null,
  outputFolderCheckVisible = false,
  onReportOutputFolderError,
  onClearOutputFolderError,
  pendingFormat = null,
  savingFormat = false,
  formatSaveError = null,
  startPending = false,
  pendingStartItems = null,
  onSaveOutputFormat,
  onOpenLink,
}: RestoreScreenViewProps) {
  // The scan root, selection, and restore choice come from props. The app
  // state holder owns the choices, so a route change keeps them. The scan
  // root stands on each row from the store, so a restart keeps it too.
  // While a pressed start waits, show the songs of that press and keep the
  // rows fixed until the start succeeds or fails.
  const selectionLocked = startPending && pendingStartItems !== null;
  const lockedSelectedPaths = useMemo(() => {
    if (!selectionLocked || pendingStartItems === null) {
      return null;
    }
    return new Set(pendingStartItems.map((item) => item.inputPath));
  }, [selectionLocked, pendingStartItems]);
  const effectiveSelectedPaths = lockedSelectedPaths ?? selectedPaths;
  const [verdictFilter, setVerdictFilter] = useState<VerdictView | null>(null);
  const [resultFilter, setResultFilter] = useState<JobResultView | null>(null);
  const [openDetailPath, setOpenDetailPath] = useState<string | null>(null);
  const [dragActive, setDragActive] = useState(false);
  const [actionError, setActionError] = useState<CommandError | null>(null);
  const [folderError, setFolderError] = useState<CommandError | null>(null);
  const [pendingBitrate, setPendingBitrate] = useState<{
    format: LossyFormat;
    kbps: number;
  } | null>(null);
  const [savingBitrate, setSavingBitrate] = useState(false);
  const [bitrateSaveError, setBitrateSaveError] = useState<CommandError | null>(
    null,
  );
  const [alertRetryPending, setAlertRetryPending] = useState(false);
  const alertsRef = useRef<HTMLDivElement | null>(null);
  const alertRetryPendingRef = useRef(false);
  const recoverAfterAlertRetryRef = useRef(false);
  const restoreEnabled =
    restoreEnabledChoice ?? appState?.settings.restoreDefault ?? true;
  const [batchStartAccepted, setBatchStartAccepted] = useState(false);
  const [pickerOpen, setPickerOpen] = useState(false);
  const [cancellingScan, setCancellingScan] = useState(false);
  const [focusedPath, setFocusedPath] = useState<string | null>(null);
  const [fallbackFocusIndex, setFallbackFocusIndex] = useState<number>(0);
  const [confirmRemoveAll, setConfirmRemoveAll] = useState(false);
  const [pendingRemoveFocus, setPendingRemoveFocus] =
    useState<PendingRemoveFocus | null>(null);

  const addFilesBtnRef = useRef<HTMLButtonElement | null>(null);

  const pickerOpenRef = useRef<boolean>(false);
  const cancellingScanRef = useRef<boolean>(false);
  const cancellingScanChipRef = useRef<HTMLSpanElement | null>(null);
  const wasCancellingScanRef = useRef<boolean>(false);
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);
  const startingBatchRef = useRef<boolean>(false);
  const scanActiveRef = useRef<boolean>(false);
  const scanStartingRef = useRef<boolean>(false);
  const pendingBitrateChoiceRef = useRef<{
    format: LossyFormat;
    kbps: number;
  } | null>(null);
  const bitrateSaveLoopRef = useRef<Promise<CommandError | null> | null>(null);

  const anchorPathRef = useRef<string | null>(null);
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const headerCheckboxRef = useRef<HTMLInputElement | null>(null);
  const addFolderBtnRef = useRef<HTMLButtonElement | null>(null);
  const lastProgressRefreshRef = useRef<number>(0);
  const [pendingFocusPath, setPendingFocusPath] = useState<string | null>(null);
  const gridRowFocusedRef = useRef<boolean>(false);
  const focusedPathRef = useRef<string | null>(null);

  // Apply SRS §4.5 defaults to untouched rows on every rescan; keep user
  // choices for touched rows. The choices live in the app state holder.
  // A remounted screen reads them back, so a cleared song stays cleared.
  // Paths absent from the current list keep both choices. The list can
  // stand empty for a moment, for example when a rescan proves each
  // file gone. The batch builder and the footer counter read present
  // rows only, so an absent path writes nothing and counts nothing.
  // Its cleared or selected state applies again when the path returns.
  useEffect(() => {
    let changed = false;
    const nextSelected = new Set(selectedPaths);
    for (const row of triageItems) {
      if (touchedPaths.has(row.path)) {
        continue;
      }
      if (!isSelectable(row)) {
        if (nextSelected.delete(row.path)) {
          changed = true;
        }
        continue;
      }
      const shouldSelect =
        !finishedPaths.has(row.path) &&
        defaultSelectedForVerdict(row.verdict);
      if (shouldSelect && !nextSelected.has(row.path)) {
        nextSelected.add(row.path);
        changed = true;
      } else if (!shouldSelect && nextSelected.has(row.path)) {
        nextSelected.delete(row.path);
        changed = true;
      }
    }
    if (changed) {
      onSelectionChange(nextSelected, new Set(touchedPaths));
    }
  }, [triageItems, selectedPaths, touchedPaths, onSelectionChange, finishedPaths]);

  // Refresh stored triage items on mount.
  useEffect(() => {
    void onRefreshTriage().catch(() => {});
  }, [onRefreshTriage]);

  const scanState = useMemo(() => deriveScanState(bridge), [bridge]);
  scanActiveRef.current = scanState.active;

  useEffect(() => {
    if (!scanState.active && cancellingScan) {
      setCancellingScan(false);
    }
  }, [scanState.active, cancellingScan]);

  useLayoutEffect(() => {
    if (cancellingScan) {
      restoreFocusIfLost(cancellingScanChipRef.current, "#heading-restore");
    } else if (wasCancellingScanRef.current) {
      restoreFocusIfLost(addFolderBtnRef.current, "#heading-restore");
    }
    wasCancellingScanRef.current = cancellingScan;
  }, [cancellingScan]);
  const batchState = useMemo(
    () => deriveBatchReport(bridge, appState),
    [bridge, appState],
  );

  // Clear local start-accepted flag once a terminal batch report arrives.
  const hasTerminalBatch =
    batchState.report !== null ||
    bridge.streams["batch:null"]?.latest?.payload.kind === "failed";
  useEffect(() => {
    if (hasTerminalBatch && batchStartAccepted) {
      setBatchStartAccepted(false);
    }
  }, [hasTerminalBatch, batchStartAccepted]);

  // Stream newly written rows during a running scan (throttled).
  const scanProgressKey =
    bridge.streams.scan?.latest?.payload.kind === "scanProgress"
      ? `${bridge.streams.scan.attemptId}:${bridge.streams.scan.lastSeq}`
      : null;

  useEffect(() => {
    if (!scanProgressKey) {
      return;
    }
    const now = Date.now();
    if (now - lastProgressRefreshRef.current >= 250) {
      lastProgressRefreshRef.current = now;
      void onRefreshTriage().catch(() => {});
    }
  }, [scanProgressKey, onRefreshTriage]);

  const runScan = useCallback(
    async (roots: string[]) => {
      if (
        roots.length === 0 ||
        scanActiveRef.current ||
        scanStartingRef.current
      ) {
        return;
      }
      scanStartingRef.current = true;
      setActionError(null);
      setResultFilter(null);
      try {
        await onStartScan(roots);
      } catch (caught: unknown) {
        setActionError(
          toCommandError(caught, "Melomae could not start the scan. Try again."),
        );
      } finally {
        scanStartingRef.current = false;
      }
    },
    [onStartScan],
  );

  // Native Tauri drag-drop listener (tauri://drag-*).
  useEffect(() => {
    let active = true;
    let unlisten: (() => void) | null = null;
    attachDropListener({
      onDragStateChange: (next) => {
        if (active) {
          setDragActive(next);
        }
      },
      onDropPaths: (paths) => {
        if (active) {
          void runScan(paths);
        }
      },
    })
      .then((fn) => {
        if (active) {
          unlisten = fn;
        } else {
          fn();
        }
      })
      .catch(() => {
        // Non-Tauri test or browser environment without webview IPC.
      });
    return () => {
      active = false;
      if (unlisten) {
        unlisten();
      }
    };
  }, [runScan]);

  const outcomesByPath = useMemo(() => {
    const map = new Map<string, JobOutcomeView>();
    if (batchState.report) {
      for (const outcome of batchState.report.outcomes) {
        map.set(outcome.inputPath, outcome);
      }
    }
    return map;
  }, [batchState.report]);

  const verdictCounts = useMemo(
    () => computeVerdictCounts(triageItems),
    [triageItems],
  );

  const batchResultCounts = useMemo(
    () =>
      batchState.report
        ? computeBatchResultCounts(batchState.report.outcomes)
        : null,
    [batchState.report],
  );

  const visibleRows = useMemo(() => {
    return triageItems.filter((row) => {
      if (verdictFilter !== null && row.verdict !== verdictFilter) {
        return false;
      }
      if (resultFilter !== null) {
        const outcome = outcomesByPath.get(row.path);
        if (!outcome || outcome.result !== resultFilter) {
          return false;
        }
      }
      return true;
    });
  }, [triageItems, verdictFilter, resultFilter, outcomesByPath]);

  // Derive focused index from focusedPath so removal, insertion, sort, or filter
  // changes before the active row never drift Space/Shift+Arrow/Ctrl+A targets.
  const safeFocusedIndex = useMemo(() => {
    if (visibleRows.length === 0) {
      return -1;
    }
    if (focusedPath !== null) {
      const matchIndex = visibleRows.findIndex(
        (row) => row.path === focusedPath,
      );
      if (matchIndex !== -1) {
        return matchIndex;
      }
    }
    return Math.min(Math.max(0, fallbackFocusIndex), visibleRows.length - 1);
  }, [visibleRows, focusedPath, fallbackFocusIndex]);

  const setFocusedRow = useCallback(
    (index: number) => {
      setFallbackFocusIndex(index);
      const path = visibleRows[index]?.path ?? null;
      focusedPathRef.current = path;
      setFocusedPath(path);
    },
    [visibleRows],
  );

  useEffect(() => {
    if (safeFocusedIndex >= 0 && safeFocusedIndex !== fallbackFocusIndex) {
      setFallbackFocusIndex(safeFocusedIndex);
    } else if (visibleRows.length === 0 && fallbackFocusIndex !== 0) {
      setFallbackFocusIndex(0);
    }
  }, [safeFocusedIndex, fallbackFocusIndex, visibleRows.length]);

  const folderLabels = useMemo(
    () => buildFolderLabels(triageItems),
    [triageItems],
  );

  // When two rows share a file name and both have an outcome reason, keep the
  // short folder prefix inline on the reason line so the rows stay distinguishable.
  const duplicateReasonNameKeys = useMemo(() => {
    const counts = new Map<string, number>();
    for (const row of triageItems) {
      if (row.verdict === "unreadable") {
        continue;
      }
      if (!rowReasonInfo(row, outcomesByPath.get(row.path))) {
        continue;
      }
      const name = fileNameOf(row.path);
      const key = isWindowsPath(row.path) ? name.toLowerCase() : name;
      counts.set(key, (counts.get(key) ?? 0) + 1);
    }
    const dups = new Set<string>();
    for (const [key, count] of counts) {
      if (count >= 2) {
        dups.add(key);
      }
    }
    return dups;
  }, [triageItems, outcomesByPath]);

  const visibleSelectable = useMemo(
    () => visibleRows.filter(isSelectable),
    [visibleRows],
  );

  const selectedVisibleCount = useMemo(() => {
    let count = 0;
    for (const row of visibleSelectable) {
      if (effectiveSelectedPaths.has(row.path)) {
        count++;
      }
    }
    return count;
  }, [visibleSelectable, effectiveSelectedPaths]);

  const allVisibleSelected =
    visibleSelectable.length > 0 &&
    selectedVisibleCount === visibleSelectable.length;
  const someVisibleSelected =
    selectedVisibleCount > 0 && selectedVisibleCount < visibleSelectable.length;

  useEffect(() => {
    if (headerCheckboxRef.current) {
      headerCheckboxRef.current.indeterminate = someVisibleSelected;
    }
  }, [someVisibleSelected]);

  const selectedTotalCount = useMemo(() => {
    let count = 0;
    for (const row of triageItems) {
      if (isSelectable(row) && effectiveSelectedPaths.has(row.path)) {
        count++;
      }
    }
    return count;
  }, [triageItems, effectiveSelectedPaths]);

  // TanStack Virtual's hook returns non-memoizable functions by design.
  // eslint-disable-next-line react-hooks/incompatible-library
  const virtualizer = useVirtualizer({
    count: visibleRows.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => ROW_HEIGHT,
    overscan: 8,
    scrollPaddingStart: ROW_HEIGHT,
    initialRect: { width: 800, height: 460 },
  });

  const focusRowElement = useCallback(
    (index: number) => {
      const targetRow = visibleRows[index];
      if (!targetRow) {
        return;
      }
      setFocusedRow(index);
      virtualizer.scrollToIndex(index);
      const el = scrollRef.current?.querySelector<HTMLElement>(
        `[data-row-index="${index}"]`,
      );
      if (el) {
        setPendingFocusPath(null);
        el.focus();
      } else {
        setPendingFocusPath(targetRow.path);
      }
    },
    [virtualizer, visibleRows, setFocusedRow],
  );

  const removeDisabled =
    scanState.active || startPending || onRemoveTriageItems === undefined;

  const handleRemoveRows = useCallback(
    async (
      paths: string[],
      focus: PendingRemoveFocus,
      fallbackMessage = "Melomae could not remove the song. Try again.",
    ) => {
      if (!onRemoveTriageItems || paths.length === 0) {
        return;
      }
      setActionError(null);
      try {
        await onRemoveTriageItems(paths);
        setPendingRemoveFocus(focus);
      } catch (caught: unknown) {
        setActionError(toCommandError(caught, fallbackMessage));
      }
    },
    [onRemoveTriageItems],
  );

  const handleRemoveRow = useCallback(
    (index: number) => {
      if (removeDisabled) {
        return;
      }
      const row = visibleRows[index];
      if (!row) {
        return;
      }
      const targetPath =
        visibleRows[index + 1]?.path ?? visibleRows[index - 1]?.path ?? null;
      void handleRemoveRows([row.path], {
        kind: "row",
        removedPath: row.path,
        targetPath,
      });
    },
    [removeDisabled, visibleRows, handleRemoveRows],
  );

  const handleRemoveAll = useCallback(() => {
    if (removeDisabled || triageItems.length === 0) {
      return;
    }
    void handleRemoveRows(
      triageItems.map((row) => row.path),
      { kind: "all" },
      "Melomae could not remove the songs. Try again.",
    );
  }, [removeDisabled, triageItems, handleRemoveRows]);

  const toggleSingleRow = useCallback(
    (row: TriageView) => {
      if (selectionLocked || !isSelectable(row)) {
        return;
      }
      anchorPathRef.current = row.path;
      const nextTouched = new Set(touchedPaths);
      nextTouched.add(row.path);
      const nextSelected = new Set(selectedPaths);
      if (nextSelected.has(row.path)) {
        nextSelected.delete(row.path);
      } else {
        nextSelected.add(row.path);
      }
      onSelectionChange(nextSelected, nextTouched);
    },
    [selectionLocked, selectedPaths, touchedPaths, onSelectionChange],
  );

  const selectRangeTo = useCallback(
    (targetIndex: number) => {
      if (selectionLocked || targetIndex < 0 || targetIndex >= visibleRows.length) {
        return;
      }
      const anchorPath = anchorPathRef.current;
      const anchorIndex = anchorPath
        ? visibleRows.findIndex((row) => row.path === anchorPath)
        : targetIndex;
      const startIndex = anchorIndex === -1 ? targetIndex : anchorIndex;
      const lo = Math.min(startIndex, targetIndex);
      const hi = Math.max(startIndex, targetIndex);
      const nextTouched = new Set(touchedPaths);
      const nextSelected = new Set(selectedPaths);
      for (let i = lo; i <= hi; i++) {
        const row = visibleRows[i];
        if (row && isSelectable(row)) {
          nextTouched.add(row.path);
          nextSelected.add(row.path);
        }
      }
      onSelectionChange(nextSelected, nextTouched);
    },
    [selectionLocked, visibleRows, selectedPaths, touchedPaths, onSelectionChange],
  );

  const handleRowSelection = useCallback(
    (index: number, shiftKey: boolean) => {
      const row = visibleRows[index];
      if (selectionLocked || !row || !isSelectable(row)) {
        return;
      }
      if (shiftKey && anchorPathRef.current !== null) {
        selectRangeTo(index);
      } else {
        toggleSingleRow(row);
      }
    },
    [selectionLocked, visibleRows, selectRangeTo, toggleSingleRow],
  );

  const handleHeaderToggle = useCallback(() => {
    if (selectionLocked || visibleSelectable.length === 0) {
      return;
    }
    const nextTouched = new Set(touchedPaths);
    const nextSelected = new Set(selectedPaths);
    for (const row of visibleSelectable) {
      nextTouched.add(row.path);
      if (allVisibleSelected) {
        nextSelected.delete(row.path);
      } else {
        nextSelected.add(row.path);
      }
    }
    onSelectionChange(nextSelected, nextTouched);
  }, [
    selectionLocked,
    visibleSelectable,
    allVisibleSelected,
    selectedPaths,
    touchedPaths,
    onSelectionChange,
  ]);

  const handleGridKeyDown = useCallback(
    (event: ReactKeyboardEvent<HTMLElement>) => {
      if (visibleRows.length === 0) {
        return;
      }
      const target = event.target as HTMLElement | null;
      const isNavKey =
        event.key === "ArrowDown" ||
        event.key === "ArrowUp" ||
        event.key === "PageDown" ||
        event.key === "PageUp" ||
        event.key === "Home" ||
        event.key === "End";
      const inDataRow = Boolean(target?.closest("[data-row-index]"));
      if (
        (target?.tagName === "INPUT" ||
          target?.tagName === "SELECT" ||
          target?.tagName === "BUTTON") &&
        !(isNavKey && inDataRow)
      ) {
        return;
      }
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "a") {
        event.preventDefault();
        if (selectionLocked) {
          return;
        }
        const nextTouched = new Set(touchedPaths);
        const nextSelected = new Set(selectedPaths);
        for (const row of visibleSelectable) {
          nextTouched.add(row.path);
          nextSelected.add(row.path);
        }
        onSelectionChange(nextSelected, nextTouched);
        return;
      }

      const current = safeFocusedIndex >= 0 ? safeFocusedIndex : 0;
      if (event.key === "ArrowDown") {
        event.preventDefault();
        const nextIndex = Math.min(visibleRows.length - 1, current + 1);
        if (event.shiftKey) {
          if (anchorPathRef.current === null && visibleRows[current]) {
            anchorPathRef.current = visibleRows[current].path;
          }
          selectRangeTo(nextIndex);
        }
        focusRowElement(nextIndex);
      } else if (event.key === "ArrowUp") {
        event.preventDefault();
        const nextIndex = Math.max(0, current - 1);
        if (event.shiftKey) {
          if (anchorPathRef.current === null && visibleRows[current]) {
            anchorPathRef.current = visibleRows[current].path;
          }
          selectRangeTo(nextIndex);
        }
        focusRowElement(nextIndex);
      } else if (event.key === "PageDown") {
        event.preventDefault();
        const pageStep = Math.max(
          1,
          Math.floor(
            ((scrollRef.current?.clientHeight ?? ROW_HEIGHT * 10) - ROW_HEIGHT) /
              ROW_HEIGHT,
          ),
        );
        const nextIndex = Math.min(visibleRows.length - 1, current + pageStep);
        if (event.shiftKey) {
          if (anchorPathRef.current === null && visibleRows[current]) {
            anchorPathRef.current = visibleRows[current].path;
          }
          selectRangeTo(nextIndex);
        }
        focusRowElement(nextIndex);
      } else if (event.key === "PageUp") {
        event.preventDefault();
        const pageStep = Math.max(
          1,
          Math.floor(
            ((scrollRef.current?.clientHeight ?? ROW_HEIGHT * 10) - ROW_HEIGHT) /
              ROW_HEIGHT,
          ),
        );
        const nextIndex = Math.max(0, current - pageStep);
        if (event.shiftKey) {
          if (anchorPathRef.current === null && visibleRows[current]) {
            anchorPathRef.current = visibleRows[current].path;
          }
          selectRangeTo(nextIndex);
        }
        focusRowElement(nextIndex);
      } else if (event.key === "Home") {
        event.preventDefault();
        if (event.shiftKey) {
          if (anchorPathRef.current === null && visibleRows[current]) {
            anchorPathRef.current = visibleRows[current].path;
          }
          selectRangeTo(0);
        }
        focusRowElement(0);
      } else if (event.key === "End") {
        event.preventDefault();
        const last = visibleRows.length - 1;
        if (event.shiftKey) {
          if (anchorPathRef.current === null && visibleRows[current]) {
            anchorPathRef.current = visibleRows[current].path;
          }
          selectRangeTo(last);
        }
        focusRowElement(last);
      } else if (event.key === " ") {
        event.preventDefault();
        const row = visibleRows[current];
        if (row) {
          toggleSingleRow(row);
        }
      } else if (event.key === "Delete") {
        if (!removeDisabled) {
          event.preventDefault();
          handleRemoveRow(current);
        }
      } else if (event.key === "Enter") {
        const row = visibleRows[current];
        if (!row) {
          return;
        }
        const info = rowReasonInfo(row, outcomesByPath.get(row.path));
        if (info?.detail) {
          event.preventDefault();
          setOpenDetailPath((prev) => (prev === row.path ? null : row.path));
        }
      }
    },
    [
      visibleRows,
      visibleSelectable,
      safeFocusedIndex,
      outcomesByPath,
      focusRowElement,
      selectRangeTo,
      selectionLocked,
      toggleSingleRow,
      selectedPaths,
      touchedPaths,
      onSelectionChange,
      removeDisabled,
      handleRemoveRow,
    ],
  );

  const handleAddFolders = useCallback(async () => {
    if (pickerOpenRef.current || scanActiveRef.current || scanStartingRef.current) {
      return;
    }
    pickerOpenRef.current = true;
    setPickerOpen(true);
    setActionError(null);
    try {
      const picked = await pickFolders();
      if (picked.length > 0) {
        await runScan(picked);
      }
    } catch (caught: unknown) {
      setActionError(
        toCommandError(caught, "Melomae could not open the folder picker. Try again."),
      );
    } finally {
      pickerOpenRef.current = false;
      setPickerOpen(false);
    }
  }, [runScan]);

  const handleAddFiles = useCallback(async () => {
    if (pickerOpenRef.current || scanActiveRef.current || scanStartingRef.current) {
      return;
    }
    pickerOpenRef.current = true;
    setPickerOpen(true);
    setActionError(null);
    try {
      const picked = await pickAudioFiles();
      if (picked.length > 0) {
        await runScan(picked);
      }
    } catch (caught: unknown) {
      setActionError(
        toCommandError(caught, "Melomae could not open the file picker. Try again."),
      );
    } finally {
      pickerOpenRef.current = false;
      setPickerOpen(false);
    }
  }, [runScan]);

  const handlePickOutputFolder = useCallback(async () => {
    if (pickerOpenRef.current) {
      return;
    }
    pickerOpenRef.current = true;
    setPickerOpen(true);
    setActionError(null);
    try {
      const picked = await pickOutputFolder(appState?.settings.outputFolder);
      if (!picked) {
        return;
      }
      try {
        const check = await onValidateOutputFolder(picked);
        if (isOutputFolderView(check) && !check.ok) {
          throw outputFolderViewToError(check);
        }
        await onSaveSettings({ outputFolder: picked });
        setFolderError(null);
        onClearOutputFolderError?.();
      } catch (caught: unknown) {
        const folderErr = toCommandError(
          caught,
          "Melomae cannot write to this folder. Choose another folder.",
        );
        if (onReportOutputFolderError) {
          setFolderError(null);
          onReportOutputFolderError(folderErr);
        } else {
          setFolderError(folderErr);
        }
      }
    } catch (caught: unknown) {
      setActionError(
        toCommandError(caught, "Melomae could not open the folder picker. Try again."),
      );
    } finally {
      pickerOpenRef.current = false;
      setPickerOpen(false);
    }
  }, [
    appState?.settings.outputFolder,
    onClearOutputFolderError,
    onReportOutputFolderError,
    onSaveSettings,
    onValidateOutputFolder,
  ]);

  const handleFormatChange = useCallback(
    (format: OutputFormatView): Promise<CommandError | null> => {
      setActionError(null);
      onClearStartError?.();
      return onSaveOutputFormat?.(format) ?? Promise.resolve(null);
    },
    [onSaveOutputFormat, onClearStartError],
  );

  const handleBitrateChange = useCallback(
    (format: LossyFormat, kbps: number): Promise<CommandError | null> => {
      pendingBitrateChoiceRef.current = { format, kbps };
      setPendingBitrate({ format, kbps });
      setBitrateSaveError(null);
      setActionError(null);
      onClearStartError?.();
      if (bitrateSaveLoopRef.current !== null) {
        return bitrateSaveLoopRef.current;
      }
      setSavingBitrate(true);
      const loop = (async (): Promise<CommandError | null> => {
        let failed: CommandError | null = null;
        try {
          while (pendingBitrateChoiceRef.current !== null) {
            const choice = pendingBitrateChoiceRef.current;
            pendingBitrateChoiceRef.current = null;
            failed = null;
            try {
              await onSaveSettings(bitratePatch(choice.format, choice.kbps));
              if (pendingBitrateChoiceRef.current === null) {
                setPendingBitrate(null);
              }
            } catch (caught: unknown) {
              if (pendingBitrateChoiceRef.current === null) {
                failed = toCommandError(
                  caught,
                  "Melomae could not save the bitrate. Try again.",
                );
                setPendingBitrate(null);
                setBitrateSaveError(failed);
              }
            }
          }
          return failed;
        } finally {
          setSavingBitrate(false);
          bitrateSaveLoopRef.current = null;
        }
      })();
      bitrateSaveLoopRef.current = loop;
      return loop;
    },
    [onSaveSettings, onClearStartError],
  );

  const handleCancelScan = useCallback(async () => {
    if (cancellingScanRef.current) {
      return;
    }
    cancellingScanRef.current = true;
    setCancellingScan(true);
    try {
      await onCancelScan();
    } catch (caught: unknown) {
      setCancellingScan(false);
      setActionError(
        toCommandError(caught, "Melomae could not cancel the scan. Try again."),
      );
    } finally {
      cancellingScanRef.current = false;
    }
  }, [onCancelScan]);

  const activeFolderError = folderError ?? outputFolderError;
  const outputFolder = appState?.settings.outputFolder ?? null;

  const restoreHasAlerts =
    actionError !== null ||
    startError !== null ||
    formatSaveError !== null ||
    bitrateSaveError !== null ||
    activeFolderError !== null ||
    scanState.error !== null ||
    (batchState.report?.storeFailure !== null &&
      batchState.report?.storeFailure !== undefined) ||
    triageError !== null;

  useEffect(() => {
    if (restoreHasAlerts) {
      recoverAfterAlertRetryRef.current = false;
      const target =
        alertsRef.current?.querySelector<HTMLElement>("button") ??
        alertsRef.current;
      restoreFocusIfLost(target, "#heading-restore");
    } else if (alertRetryPending) {
      restoreFocusIfLost(alertsRef.current, "#heading-restore");
    } else if (recoverAfterAlertRetryRef.current) {
      recoverAfterAlertRetryRef.current = false;
      restoreFocusIfLost(null, "#heading-restore");
    }
  }, [
    restoreHasAlerts,
    alertRetryPending,
    actionError,
    startError,
    formatSaveError,
    activeFolderError,
    scanState.error,
    batchState.report?.storeFailure,
    triageError,
  ]);

  const handleAlertRetry = useCallback(
    (work: () => Promise<void>) => {
      if (alertRetryPendingRef.current) {
        return;
      }
      alertRetryPendingRef.current = true;
      setAlertRetryPending(true);
      void (async () => {
        try {
          await work();
        } finally {
          alertRetryPendingRef.current = false;
          recoverAfterAlertRetryRef.current = true;
          setAlertRetryPending(false);
        }
      })();
    },
    [],
  );
  const outputFolderLabel = outputFolder
    ? `Output: ${fileNameOf(outputFolder)}`
    : "Output folder";
  const outputFormat: OutputFormatView =
    appState?.settings.outputFormat ?? "flac";
  const displayOutputFormat: OutputFormatView =
    pendingFormat ?? outputFormat;
  const activeBitrate = isLossyFormat(displayOutputFormat)
    ? pendingBitrate !== null && pendingBitrate.format === displayOutputFormat
      ? pendingBitrate.kbps
      : appState !== null
        ? bitrateForFormat(appState.settings, displayOutputFormat)
        : null
    : null;
  const modelState = appState?.model.state ?? "ready";

  const disabledReason = useMemo(() => {
    if (batchState.running) {
      return "Batch running";
    }
    if (startPending) {
      return "Starting";
    }
    if (batchStartAccepted) {
      return "Batch running";
    }
    if (!outputFolder) {
      return "No output folder";
    }
    if (activeFolderError !== null) {
      return "Output folder invalid";
    }
    if (selectedTotalCount === 0) {
      return "No files selected";
    }
    if (restoreEnabled && modelState === "missing") {
      return "Model missing";
    }
    if (restoreEnabled && modelState === "wrong_hash") {
      return "Model damaged";
    }
    return null;
  }, [
    batchState.running,
    startPending,
    batchStartAccepted,
    outputFolder,
    activeFolderError,
    selectedTotalCount,
    restoreEnabled,
    modelState,
  ]);

  const handleStartBatch = useCallback(async () => {
    if (disabledReason !== null || startingBatchRef.current) {
      return;
    }
    startingBatchRef.current = true;
    setActionError(null);
    onClearStartError?.();
    try {
      const pendingBitrateSave = bitrateSaveLoopRef.current;
      if (pendingBitrateSave !== null) {
        const saveError = await pendingBitrateSave;
        if (saveError !== null) {
          throw saveError;
        }
      }
      const items = buildBatchItems(triageItems, selectedPaths, restoreEnabled);
      await onStartBatch(items);
      setBatchStartAccepted(true);
      if (mountedRef.current) {
        onNavigateQueue();
      }
    } catch (caught: unknown) {
      const startError = toCommandError(
        caught,
        "Melomae could not start the batch. Try again.",
      );
      if (isOutputFolderError(startError)) {
        if (mountedRef.current || onReportStartError === undefined) {
          if (onReportOutputFolderError) {
            setFolderError(null);
            onReportOutputFolderError(startError);
          } else {
            setFolderError(startError);
          }
        } else {
          // The user left Restore while the pressed start waited. Report the
          // refusal where the user is, as any other start error.
          onReportStartError(startError);
        }
      } else if (mountedRef.current) {
        setActionError(startError);
      } else {
        onReportStartError?.(startError);
      }
    } finally {
      startingBatchRef.current = false;
    }
  }, [
    disabledReason,
    triageItems,
    selectedPaths,
    restoreEnabled,
    onStartBatch,
    onNavigateQueue,
    onClearStartError,
    onReportStartError,
    onReportOutputFolderError,
  ]);

  useEffect(() => {
    if (openDetailPath === null) {
      return;
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        const closedPath = openDetailPath;
        setOpenDetailPath(null);
        const rowIdx = visibleRows.findIndex((row) => row.path === closedPath);
        if (rowIdx !== -1) {
          scrollRef.current
            ?.querySelector<HTMLElement>(`[data-row-index="${rowIdx}"]`)
            ?.focus();
        }
      }
    };
    const onMouseDown = (event: MouseEvent) => {
      const target = event.target as HTMLElement | null;
      if (!target?.closest(".restore-row-detail-popup, .restore-row-details-btn")) {
        setOpenDetailPath(null);
      }
    };
    document.addEventListener("keydown", onKeyDown);
    document.addEventListener("mousedown", onMouseDown);
    return () => {
      document.removeEventListener("keydown", onKeyDown);
      document.removeEventListener("mousedown", onMouseDown);
    };
  }, [openDetailPath, visibleRows]);

  const hasRows = triageItems.length > 0;
  const scanPercent =
    scanState.done !== null && scanState.total !== null && scanState.total > 0
      ? Math.min(100, Math.round((scanState.done / scanState.total) * 100))
      : null;

  const virtualRows = virtualizer.getVirtualItems();

  // Wait for a scrolled-to virtual row to mount before moving focus (no timer).
  useEffect(() => {
    if (pendingFocusPath === null) {
      return;
    }
    const active = document.activeElement;
    const grid = scrollRef.current?.closest("[role='grid']");
    if (active && active !== document.body && grid && !grid.contains(active)) {
      setPendingFocusPath(null);
      return;
    }
    const targetIdx = visibleRows.findIndex(
      (row) => row.path === pendingFocusPath,
    );
    if (targetIdx === -1) {
      setPendingFocusPath(null);
      return;
    }
    const el = scrollRef.current?.querySelector<HTMLElement>(
      `[data-row-index="${targetIdx}"]`,
    );
    if (el) {
      el.focus();
      setPendingFocusPath(null);
    }
  }, [pendingFocusPath, visibleRows, virtualRows]);

  // Recover focus when the active row leaves the DOM (filter, rescan, or scroll-out).
  useEffect(() => {
    if (pendingFocusPath !== null || !gridRowFocusedRef.current) {
      return;
    }
    if (!isFocusLost()) {
      return;
    }
    if (visibleRows.length === 0) {
      gridRowFocusedRef.current = false;
      focusedPathRef.current = null;
      setFocusedPath(null);
      if (triageItems.length === 0) {
        restoreFocusIfLost(addFolderBtnRef.current);
      } else {
        restoreFocusIfLost(headerCheckboxRef.current);
      }
      return;
    }
    const currentIndex = safeFocusedIndex >= 0 ? safeFocusedIndex : 0;
    const currentEl = scrollRef.current?.querySelector<HTMLElement>(
      `[data-row-index="${currentIndex}"]`,
    );
    if (currentEl) {
      if (focusedPathRef.current !== visibleRows[currentIndex]?.path) {
        focusedPathRef.current = visibleRows[currentIndex]?.path ?? null;
        restoreFocusIfLost(currentEl);
      }
      return;
    }
    if (virtualRows.length > 0) {
      const firstIdx = virtualRows[0].index;
      const lastIdx = virtualRows[virtualRows.length - 1].index;
      const nearestIdx =
        currentIndex < firstIdx
          ? firstIdx
          : currentIndex > lastIdx
            ? lastIdx
            : currentIndex;
      const nearestEl = scrollRef.current?.querySelector<HTMLElement>(
        `[data-row-index="${nearestIdx}"]`,
      );
      if (nearestEl) {
        setFocusedRow(nearestIdx);
        restoreFocusIfLost(nearestEl);
      }
    }
  }, [
    visibleRows,
    virtualRows,
    safeFocusedIndex,
    setFocusedRow,
    triageItems.length,
    pendingFocusPath,
  ]);

  useEffect(() => {
    if (pendingRemoveFocus === null) {
      return;
    }
    if (pendingRemoveFocus.kind === "all") {
      if (triageItems.length > 0) {
        return;
      }
      setPendingRemoveFocus(null);
      addFilesBtnRef.current?.focus();
      return;
    }
    if (
      visibleRows.some((row) => row.path === pendingRemoveFocus.removedPath)
    ) {
      return;
    }
    const targetPath = pendingRemoveFocus.targetPath;
    setPendingRemoveFocus(null);
    if (targetPath !== null) {
      const targetIndex = visibleRows.findIndex(
        (row) => row.path === targetPath,
      );
      if (targetIndex !== -1) {
        focusRowElement(targetIndex);
        return;
      }
    }
    addFilesBtnRef.current?.focus();
  }, [
    pendingRemoveFocus,
    visibleRows,
    triageItems.length,
    focusRowElement,
  ]);

  const isModelError =
    disabledReason === "Model missing" || disabledReason === "Model damaged";

  const startLabel = (selectionLocked
    ? (pendingStartItems?.[0]?.restoreEnabled ?? restoreEnabled)
    : restoreEnabled)
    ? `Restore ${formatCount(selectedTotalCount)}`
    : `Encode ${formatCount(selectedTotalCount)}`;

  return (
    <section className="screen restore-screen" aria-labelledby="heading-restore">
      <header className="screen-header restore-header">
        <h1 id="heading-restore" className="screen-title" tabIndex={-1}>
          Restore
        </h1>
        {scanState.active ? (
          <div className="restore-scan-inline">
            <span
              className="restore-scan-count tabular"
              role="status"
              aria-live="polite"
            >
              {scanState.label}
            </span>
            <div
              className="progress-track restore-scan-track"
              role="progressbar"
              aria-label="Scan progress"
              aria-valuemin={0}
              aria-valuemax={100}
              aria-valuenow={scanPercent !== null ? scanPercent : undefined}
              aria-valuetext={scanState.label}
            >
              <div
                className="progress-fill"
                style={{
                  width: scanPercent !== null ? `${scanPercent}%` : "0%",
                }}
              />
            </div>
            {cancellingScan ? (
              <span ref={cancellingScanChipRef} tabIndex={-1}>
                <StatusChip tone="muted" shape="open-dot" label="Cancelling" />
              </span>
            ) : (
              <button
                type="button"
                className="btn"
                onClick={() => void handleCancelScan()}
              >
                Cancel
              </button>
            )}
          </div>
        ) : null}
        {hasRows ? (
          <div className="restore-header-actions">
            <button
              type="button"
              className="btn"
              aria-disabled={
                pickerOpen || scanState.active ? "true" : undefined
              }
              onClick={() => void handleAddFolders()}
            >
              Add folder
            </button>
            <button
              ref={addFilesBtnRef}
              type="button"
              className="btn"
              aria-disabled={
                pickerOpen || scanState.active ? "true" : undefined
              }
              onClick={() => void handleAddFiles()}
            >
              Add files
            </button>
          </div>
        ) : null}
      </header>

      {restoreHasAlerts || alertRetryPending ? (
        <div
          ref={alertsRef}
          className="restore-alerts"
          role="region"
          aria-label="Alerts"
          tabIndex={0}
        >
          {actionError !== null ? (
            <ErrorAlert
              error={actionError}
              onRetry={
                actionError.code === "system_runtime_missing"
                  ? () => handleAlertRetry(() => handleStartBatch())
                  : undefined
              }
              onOpenLink={onOpenLink}
            />
          ) : null}
          {startError !== null ? (
            <ErrorAlert
              error={startError}
              onRetry={
                startError.code === "system_runtime_missing"
                  ? () => handleAlertRetry(() => handleStartBatch())
                  : undefined
              }
              onOpenLink={onOpenLink}
            />
          ) : null}
          {formatSaveError !== null ? (
            <ErrorAlert error={formatSaveError} />
          ) : null}
          {bitrateSaveError !== null ? (
            <ErrorAlert error={bitrateSaveError} />
          ) : null}
          {activeFolderError !== null ? (
            <ErrorAlert
              error={activeFolderError}
              retryLabel="Choose folder"
              onRetry={() => handleAlertRetry(() => handlePickOutputFolder())}
            />
          ) : null}
          {scanState.error !== null ? <ErrorAlert error={scanState.error} /> : null}
          {batchState.report?.storeFailure ? (
            <ErrorAlert error={batchState.report.storeFailure} />
          ) : null}
          <ListErrorAlert
            error={triageError}
            onRetry={() =>
              handleAlertRetry(async () => {
                await onRefreshTriage().catch(() => {});
              })
            }
          />
        </div>
      ) : null}

      {scanState.finishedReport?.cancelled ? (
        <div className="panel warn-banner" role="status">
          <p className="body-text">Scan cancelled</p>
        </div>
      ) : null}

      {scanState.finishedReport && scanState.finishedReport.skips.length > 0 ? (
        <div className="panel warn-banner" role="status">
          <p className="body-text">
            {formatCount(scanState.finishedReport.skips.length)} path(s) could
            not be opened
          </p>
          <details className="disclosure">
            <summary className="disclosure-summary">Details</summary>
            <pre className="detail-pre mono">
              {scanState.finishedReport.skips
                .map((skip) => `${skip.path}: ${skip.reason}`)
                .join("\n")}
            </pre>
          </details>
        </div>
      ) : null}

      {!hasRows && !scanState.active ? (
        <div
          className={
            dragActive
              ? "restore-drop-zone restore-drop-zone-active"
              : "restore-drop-zone"
          }
        >
          <svg
            className="restore-empty-mark"
            width="56"
            height="56"
            viewBox="0 0 56 56"
            fill="none"
            aria-hidden="true"
          >
            <path
              d="M6 16C6 13.8 7.8 12 10 12H22L26 17H46C48.2 17 50 18.8 50 21V41C50 43.2 48.2 45 46 45H10C7.8 45 6 43.2 6 41V16Z"
              stroke="currentColor"
              strokeWidth="1.75"
              strokeLinejoin="round"
            />
            <path
              d="M27 36V25L36 23V33.5"
              stroke="currentColor"
              strokeWidth="1.75"
              strokeLinecap="round"
              strokeLinejoin="round"
            />
            <circle cx="24.2" cy="36" r="2.8" stroke="currentColor" strokeWidth="1.75" />
            <circle cx="33.2" cy="33.5" r="2.8" stroke="currentColor" strokeWidth="1.75" />
          </svg>
          <p className="restore-empty-status">Drop music here</p>
          <div className="restore-empty-actions">
            <button
              ref={addFolderBtnRef}
              type="button"
              className="btn btn-primary"
              aria-disabled={pickerOpen ? "true" : undefined}
              onClick={() => void handleAddFolders()}
            >
              Add folder
            </button>
            <button
              ref={addFilesBtnRef}
              type="button"
              className="btn"
              aria-disabled={pickerOpen ? "true" : undefined}
              onClick={() => void handleAddFiles()}
            >
              Add files
            </button>
          </div>
        </div>
      ) : (
        <>
          {batchResultCounts !== null ? (
            <div
              className="restore-batch-bar"
              role="group"
              aria-label="Batch results"
            >
              {BATCH_RESULT_ORDER.filter(
                (result) =>
                  batchResultCounts[result] > 0 || resultFilter === result,
              ).map((result) => {
                const meta = BATCH_RESULT_META[result];
                const active = resultFilter === result;
                return (
                  <button
                    key={result}
                    type="button"
                    aria-pressed={active}
                    className={
                      active
                        ? `restore-filter-chip restore-tone-${meta.tone} restore-filter-chip-active`
                        : `restore-filter-chip restore-tone-${meta.tone}`
                    }
                    onClick={() => {
                      setResultFilter((prev) =>
                        prev === result ? null : result,
                      );
                      setVerdictFilter(null);
                    }}
                  >
                    <BatchResultShape result={result} />
                    <span>{meta.label}</span>
                    <span className="restore-chip-count tabular">
                      {formatCount(batchResultCounts[result])}
                    </span>
                  </button>
                );
              })}
            </div>
          ) : null}

          <div
            className="restore-filter-bar"
            role="group"
            aria-label="Filter by estimate"
          >
            {VERDICT_ORDER.filter(
              (verdict) =>
                verdictCounts[verdict] > 0 || verdictFilter === verdict,
            ).map((verdict) => {
              const meta = VERDICT_META[verdict];
              const count = verdictCounts[verdict];
              const active = verdictFilter === verdict;
              return (
                <button
                  key={verdict}
                  type="button"
                  aria-pressed={active}
                  className={
                    active
                      ? `restore-filter-chip restore-tone-${meta.tone} restore-filter-chip-active`
                      : `restore-filter-chip restore-tone-${meta.tone}`
                  }
                  onClick={() => {
                    setVerdictFilter((prev) =>
                      prev === verdict ? null : verdict,
                    );
                    setResultFilter(null);
                  }}
                >
                  <VerdictShape verdict={verdict} />
                  <span>{meta.label}</span>
                  <span className="restore-chip-count tabular">
                    {formatCount(count)}
                  </span>
                </button>
              );
            })}
          </div>

          <div
            className={
              dragActive
                ? "restore-table-wrap restore-table-wrap-drop"
                : "restore-table-wrap"
            }
          >
            <div
              role="grid"
              aria-label="Files"
              aria-rowcount={visibleRows.length + 1}
              className={
                visibleRows.length === 0
                  ? "restore-grid restore-grid-empty"
                  : "restore-grid"
              }
              onKeyDown={handleGridKeyDown}
            >
              <div
                ref={scrollRef}
                className="restore-grid-viewport"
              >
                <div role="row" aria-rowindex={1} className="restore-grid-header">
                  <div role="columnheader" className="restore-col-header restore-cell-check">
                    <input
                      ref={headerCheckboxRef}
                      type="checkbox"
                      className="restore-checkbox"
                      aria-label="Select visible files"
                      checked={allVisibleSelected}
                      aria-disabled={
                        visibleSelectable.length === 0 || selectionLocked
                      }
                      onChange={handleHeaderToggle}
                    />
                  </div>
                  <div role="columnheader" className="restore-col-header">
                    Name
                  </div>
                  <div role="columnheader" className="restore-col-header">
                    <span>Estimate</span>
                    <EstimateLegendTip />
                  </div>
                  <div role="columnheader" className="restore-col-header">
                    Format
                  </div>
                  <div
                    role="columnheader"
                    className="restore-col-header restore-col-header-cutoff"
                  >
                    <span>Cutoff</span>
                    <span className="restore-cutoff-scale-row" aria-hidden="true">
                      <span className="restore-cutoff-scale">
                        <span>0</span>
                        <span>22.05 kHz</span>
                      </span>
                      <span className="restore-cutoff-value-spacer" />
                    </span>
                  </div>
                  <div
                    role="columnheader"
                    className="restore-col-header restore-col-header-duration"
                  >
                    Duration
                  </div>
                  <div
                    role="columnheader"
                    className="restore-col-header restore-col-header-actions"
                  >
                    <span className="sr-only">Actions</span>
                  </div>
                </div>

                <div role="rowgroup" className="restore-grid-body">
                  {visibleRows.length > 0 ? (
                    <div
                      className="restore-grid-spacer"
                      style={{ height: `${virtualizer.getTotalSize()}px` }}
                    >
                      {virtualRows.map((virtualRow) => {
                        const index = virtualRow.index;
                        const row = visibleRows[index];
                        if (!row) {
                          return null;
                        }
                        const selectable = isSelectable(row);
                        const checked = selectable && effectiveSelectedPaths.has(row.path);
                        const meta = VERDICT_META[row.verdict];
                        const name = fileNameOf(row.path);
                        const folderLabel = folderLabels.get(row.path) ?? null;
                        const checkboxLabel = folderLabel
                          ? `Select ${name} in ${folderLabel}`
                          : `Select ${name}`;
                        const outcome = outcomesByPath.get(row.path);
                        const batchMeta = outcome
                          ? BATCH_RESULT_META[outcome.result]
                          : null;
                        const reasonInfo = rowReasonInfo(row, outcome);
                        const isUnreadable = row.verdict === "unreadable";
                        const hasOutcomeReason = !isUnreadable && reasonInfo !== null;
                        const nameKey = isWindowsPath(row.path)
                          ? name.toLowerCase()
                          : name;
                        const showReasonFolder =
                          hasOutcomeReason &&
                          folderLabel !== null &&
                          duplicateReasonNameKeys.has(nameKey);
                        const detailOpen =
                          reasonInfo?.detail != null &&
                          openDetailPath === row.path;
                        const reasonNode = reasonInfo ? (
                          <span className="restore-row-reason-line">
                            {showReasonFolder ? (
                              <>
                                <span
                                  className="restore-row-reason-folder"
                                  title={folderLabel}
                                >
                                  {`${folderLabel} ·`}
                                </span>{" "}
                              </>
                            ) : null}
                            <span
                              className={
                                isUnreadable || outcome?.result === "failed"
                                  ? "restore-row-reason"
                                  : "restore-row-reason restore-row-reason-warn"
                              }
                              title={
                                showReasonFolder
                                  ? `${folderLabel} · ${reasonInfo.summary}`
                                  : reasonInfo.summary
                              }
                            >
                              {reasonInfo.summary}
                            </span>
                            {reasonInfo.detail ? (
                              <button
                                type="button"
                                tabIndex={-1}
                                className="restore-row-details-btn"
                                aria-label={`Details for ${name}`}
                                aria-expanded={detailOpen}
                                onClick={(event) => {
                                  event.stopPropagation();
                                  setOpenDetailPath((prev) =>
                                    prev === row.path ? null : row.path,
                                  );
                                }}
                              >
                                Details
                              </button>
                            ) : null}
                            {detailOpen && reasonInfo.detail ? (
                              <div
                                className={
                                  isUnreadable
                                    ? "restore-row-detail-popup restore-row-detail-popup-end"
                                    : "restore-row-detail-popup"
                                }
                                role="region"
                                aria-label={`Details for ${name}`}
                                onClick={(event) => event.stopPropagation()}
                              >
                                <pre className="detail-pre mono">
                                  {reasonInfo.detail}
                                </pre>
                              </div>
                            ) : null}
                          </span>
                        ) : null;
                        const durationLabel = formatDuration(row.durationSeconds);
                        const isTabTarget = index === safeFocusedIndex;

                        return (
                          <div
                            key={row.path}
                            data-row-index={index}
                            role="row"
                            aria-rowindex={index + 2}
                            aria-selected={selectable ? checked : undefined}
                            tabIndex={isTabTarget ? 0 : -1}
                            className={[
                              "restore-row",
                              checked ? "restore-row-selected" : "",
                              selectable ? "" : "restore-row-unreadable",
                              detailOpen ? "restore-row-detail-open" : "",
                            ]
                              .filter(Boolean)
                              .join(" ")}
                            style={{
                              top: `${virtualRow.start}px`,
                            }}
                            onFocus={() => {
                              gridRowFocusedRef.current = true;
                              setFocusedRow(index);
                            }}
                            onBlur={(event) => {
                              const next = event.relatedTarget as Node | null;
                              if (
                                next !== null &&
                                !event.currentTarget
                                  .closest("[role='grid']")
                                  ?.contains(next)
                              ) {
                                gridRowFocusedRef.current = false;
                              }
                            }}
                            onClick={(event: ReactMouseEvent<HTMLDivElement>) => {
                              const target = event.target as HTMLElement | null;
                              if (
                                target?.tagName === "INPUT" ||
                                target?.closest(
                                  ".restore-row-details-btn, .restore-row-detail-popup, .restore-row-remove",
                                )
                              ) {
                                return;
                              }
                              setFocusedRow(index);
                              if (selectable && !selectionLocked) {
                                handleRowSelection(index, event.shiftKey);
                              }
                            }}
                          >
                            <div
                              role="gridcell"
                              className="restore-cell restore-cell-check"
                            >
                              <input
                                type="checkbox"
                                tabIndex={-1}
                                className="restore-checkbox"
                                aria-label={checkboxLabel}
                                checked={checked}
                                disabled={!selectable || selectionLocked}
                                onClick={(event) => {
                                  event.stopPropagation();
                                  setFocusedRow(index);
                                  event.currentTarget
                                    .closest<HTMLElement>("[role='row']")
                                    ?.focus();
                                  if (!selectionLocked) {
                                    handleRowSelection(index, event.shiftKey);
                                  }
                                }}
                                onChange={() => {}}
                              />
                            </div>
                            <div
                              role="gridcell"
                              className="restore-cell restore-cell-name"
                            >
                              <span className="restore-file-name" title={row.path}>
                                {name}
                                {durationLabel !== "—" ? (
                                  <span className="restore-name-duration">
                                    {` · ${durationLabel}`}
                                  </span>
                                ) : null}
                              </span>
                              {folderLabel && !hasOutcomeReason ? (
                                <span
                                  className="restore-file-folder"
                                  title={folderLabel}
                                >
                                  {folderLabel}
                                </span>
                              ) : null}
                              {hasOutcomeReason ? reasonNode : null}
                            </div>
                            <div
                              role="gridcell"
                              className="restore-cell restore-cell-estimate"
                            >
                              {batchMeta ? (
                                <span
                                  className={`restore-verdict-chip restore-tone-${batchMeta.tone}`}
                                >
                                  <BatchResultShape result={batchMeta.result} />
                                  <span>{batchMeta.label}</span>
                                </span>
                              ) : (
                                <span
                                  className={`restore-verdict-chip restore-tone-${meta.tone}`}
                                >
                                  <VerdictShape verdict={row.verdict} />
                                  <span>{meta.label}</span>
                                </span>
                              )}
                            </div>
                            {isUnreadable ? (
                              <div
                                role="gridcell"
                                aria-colspan={2}
                                className="restore-cell restore-cell-reason-span"
                              >
                                {reasonNode}
                              </div>
                            ) : (
                              <>
                                <div
                                  role="gridcell"
                                  className="restore-cell restore-cell-format"
                                >
                                  {formatAudioFormat(row)}
                                </div>
                                <div
                                  role="gridcell"
                                  className="restore-cell restore-cell-cutoff"
                                >
                                  <CutoffMeter cutoffHz={row.spectralCutoffHz} />
                                </div>
                              </>
                            )}
                            <div
                              role="gridcell"
                              className="restore-cell restore-cell-duration"
                            >
                              {formatDuration(row.durationSeconds)}
                            </div>
                            <div
                              role="gridcell"
                              className="restore-cell restore-cell-remove"
                            >
                              <button
                                type="button"
                                tabIndex={-1}
                                className="btn restore-row-remove"
                                aria-label={`Remove ${name}`}
                                disabled={removeDisabled}
                                onClick={(event) => {
                                  event.stopPropagation();
                                  handleRemoveRow(index);
                                }}
                              >
                                <svg
                                  width="14"
                                  height="14"
                                  viewBox="0 0 16 16"
                                  fill="none"
                                  aria-hidden="true"
                                  focusable="false"
                                >
                                  <path
                                    d="M2.5 4.5h11M6 4.5V3a1 1 0 0 1 1-1h2a1 1 0 0 1 1 1v1.5M4 4.5l.6 8a1 1 0 0 0 1 .9h4.8a1 1 0 0 0 1-.9l.6-8M6.5 7v4M9.5 7v4"
                                    stroke="currentColor"
                                    strokeWidth="1.25"
                                    strokeLinecap="round"
                                    strokeLinejoin="round"
                                  />
                                </svg>
                              </button>
                            </div>
                          </div>
                        );
                      })}
                    </div>
                  ) : null}
                </div>
              </div>
            </div>
            {visibleRows.length === 0 ? (
              <div className="restore-empty-filter body-text" role="status">
                No matching files
              </div>
            ) : null}
          </div>

          <footer className="restore-bottom-bar" aria-label="Batch controls">
            <span className="sr-only" role="status" aria-live="polite">
              {savingFormat || savingBitrate ? "Saving" : ""}
            </span>
            <div className="restore-bottom-group">
              <span className="restore-selection-count" aria-live="polite">
                {formatCount(selectedTotalCount)} of{" "}
                {formatCount(triageItems.length)}
              </span>

              <label className="restore-bar-field restore-bar-field-format">
                <span className="label-text">Format</span>
                <select
                  aria-label="Output format"
                  className="field-select restore-bar-select"
                  value={displayOutputFormat}
                  onChange={(event) => {
                    void handleFormatChange(
                      event.target.value as OutputFormatView,
                    );
                  }}
                >
                  <option value="flac">{FORMAT_LABEL.flac}</option>
                  <option value="mp3">{FORMAT_LABEL.mp3}</option>
                  <option value="ogg">{FORMAT_LABEL.ogg}</option>
                  <option value="opus">{FORMAT_LABEL.opus}</option>
                  <option value="wav">{FORMAT_LABEL.wav}</option>
                </select>
              </label>

              {isLossyFormat(displayOutputFormat) && activeBitrate !== null ? (
                <label className="restore-bar-field restore-bar-field-bitrate">
                  <span className="label-text">Bitrate</span>
                  <select
                    aria-label="Bitrate kb/s"
                    className="field-select restore-bar-select"
                    value={String(activeBitrate)}
                    onChange={(event) => {
                      if (isLossyFormat(displayOutputFormat)) {
                        void handleBitrateChange(
                          displayOutputFormat,
                          Number(event.target.value),
                        );
                      }
                    }}
                  >
                    {BITRATE_CHOICES[displayOutputFormat].map((kbps) => (
                      <option
                        key={kbps}
                        value={String(kbps)}
                        aria-label={bitrateChoiceAriaLabel(
                          displayOutputFormat as LossyFormat,
                          kbps,
                        )}
                      >
                        {bitrateChoiceLabel(
                          displayOutputFormat as LossyFormat,
                          kbps,
                        )}
                      </option>
                    ))}
                  </select>
                  <span className="muted-text mono setting-meta">kb/s</span>
                </label>
              ) : null}

              <label className="restore-bar-field">
                <span className="label-text">Restore</span>
                <input
                  type="checkbox"
                  role="switch"
                  aria-label="Restore"
                  className="switch-input"
                  checked={restoreEnabled}
                  onChange={(event) => {
                    onRestoreEnabledChoiceChange(event.target.checked);
                  }}
                />
              </label>

              <button
                type="button"
                className="btn restore-output-btn"
                aria-disabled={pickerOpen ? "true" : undefined}
                title={outputFolder ?? undefined}
                aria-label={
                  outputFolder
                    ? `${outputFolderLabel}, ${outputFolder}`
                    : "Output folder"
                }
                onClick={() => void handlePickOutputFolder()}
              >
                <span className="restore-output-btn-text">
                  {outputFolderLabel}
                </span>
              </button>
              {outputFolderCheckVisible && activeFolderError === null ? (
                <StatusChip tone="muted" shape="open-dot" label="Checking" />
              ) : null}
            </div>

            <div className="restore-start-group">
              {disabledReason ? (
                isModelError && onNavigateSettings ? (
                  <button
                    type="button"
                    className="restore-disabled-reason restore-disabled-reason-link"
                    onClick={onNavigateSettings}
                  >
                    {disabledReason}
                  </button>
                ) : (
                  <span
                    className={
                      disabledReason === "No files selected"
                        ? "restore-disabled-reason restore-reason-none-selected"
                        : "restore-disabled-reason"
                    }
                    role="status"
                  >
                    {disabledReason}
                  </span>
                )
              ) : null}
              {triageItems.length > 0 ? (
                <button
                  type="button"
                  className="btn btn-danger restore-remove-all"
                  disabled={removeDisabled}
                  onClick={() => setConfirmRemoveAll(true)}
                >
                  Remove all
                </button>
              ) : null}
              <button
                type="button"
                className="btn btn-primary"
                disabled={
                  disabledReason !== null && disabledReason !== "Starting"
                }
                aria-disabled={disabledReason !== null ? "true" : undefined}
                onClick={() => void handleStartBatch()}
              >
                {startLabel}
              </button>
            </div>
          </footer>
        </>
      )}
      <ConfirmDialog
        open={confirmRemoveAll}
        title={`Remove all ${formatCount(triageItems.length)} ${
          triageItems.length === 1 ? "song" : "songs"
        }?`}
        description="Your files stay on your disk."
        confirmLabel="Remove all"
        cancelLabel="Cancel"
        tone="danger"
        onConfirm={() => {
          setConfirmRemoveAll(false);
          handleRemoveAll();
        }}
        onCancel={() => setConfirmRemoveAll(false)}
      />
    </section>
  );
}

export function RestoreScreen() {
  const {
    appState,
    bridge,
    triageItems,
    triageError,
    restoreStartError,
    reportRestoreStartError,
    clearRestoreStartError,
    outputFolderError,
    outputFolderCheckVisible,
    reportOutputFolderError,
    clearOutputFolderError,
    pendingOutputFormat,
    savingOutputFormat,
    formatSaveError,
    saveOutputFormat,
    restoreStartPending,
    pendingStartItems,
    restoreSelectedPaths,
    restoreTouchedPaths,
    setRestoreSelection,
    removeTriageItems,
    restoreEnabledChoice,
    setRestoreEnabledChoice,
    startBatchAfterSave,
    startScan,
    saveSettings,
    navigate,
    refreshTriage,
    openLink,
    jobs,
  } = useApp();

  const finishedPaths = useMemo(
    () => finishedRestorePaths(triageItems, jobs),
    [triageItems, jobs],
  );

  const handleCancelScan = useCallback(() => commands.cancelScan(), []);
  const handleValidateOutputFolder = useCallback(
    (path: string) => commands.validateOutputFolder(path),
    [],
  );
  const handleNavigateQueue = useCallback(() => navigate("queue"), [navigate]);
  const handleNavigateSettings = useCallback(
    () => navigate("settings"),
    [navigate],
  );

  return (
    <RestoreScreenView
      appState={appState}
      bridge={bridge}
      triageItems={triageItems}
      triageError={triageError}
      onStartScan={startScan}
      onCancelScan={handleCancelScan}
      onStartBatch={startBatchAfterSave}
      onSaveSettings={saveSettings}
      onSaveOutputFormat={saveOutputFormat}
      pendingFormat={pendingOutputFormat}
      savingFormat={savingOutputFormat}
      formatSaveError={formatSaveError}
      startPending={restoreStartPending}
      pendingStartItems={pendingStartItems}
      selectedPaths={restoreSelectedPaths}
      touchedPaths={restoreTouchedPaths}
      onSelectionChange={setRestoreSelection}
      onRemoveTriageItems={removeTriageItems}
      finishedPaths={finishedPaths}
      restoreEnabledChoice={restoreEnabledChoice}
      onRestoreEnabledChoiceChange={setRestoreEnabledChoice}
      onValidateOutputFolder={handleValidateOutputFolder}
      onNavigateQueue={handleNavigateQueue}
      onNavigateSettings={handleNavigateSettings}
      onRefreshTriage={refreshTriage}
      startError={restoreStartError}
      onReportStartError={reportRestoreStartError}
      onClearStartError={clearRestoreStartError}
      outputFolderError={outputFolderError}
      outputFolderCheckVisible={outputFolderCheckVisible}
      onReportOutputFolderError={reportOutputFolderError}
      onClearOutputFolderError={clearOutputFolderError}
      onOpenLink={openLink}
    />
  );
}
