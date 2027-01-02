// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import type { Channel } from "@tauri-apps/api/core";

import type {
  AppStateView,
  BatchAck,
  BatchItemInput,
  CommandError,
  CompareBlindResult,
  CompareBlindSlot,
  CompareEvent,
  CompareLoadStage,
  CompareSource,
  CompareStateView,
  CompareVersion,
  CudaAck,
  CudaView,
  Envelope,
  JobOutcomeView,
  JobView,
  OutputFolderView,
  OutputFormatView,
  RetryAck,
  RunKind,
  RunningView,
  ScanAck,
  SettingsPatch,
  SettingsView,
  TriageView,
} from "../bindings";
import {
  commands,
  fetchCompareSpectrogram,
  loadAppState,
  makeCompareChannel,
  makeEventChannel,
  type CompareSpectrogram,
} from "./client";
import { toCommandError } from "./errors";
import { outputFolderViewToError } from "../components/outputFolder";
import {
  clearCompareSession,
  compareMetaFromHistory,
  compareMetaFromJob,
  compareSourceKey,
  loadCompareSession,
  saveCompareSession,
  type CompareMeta,
  type CompareOrigin,
  type CompareStatus,
} from "../screens/compare/compareModel";
import { clearHistoryViewSnapshot } from "../screens/history/historyModel";
import type { EtaRecord } from "../screens/queue/queueModel";
import { restoreFocus } from "../components/focus";
import {
  applyEnvelope,
  applySnapshot,
  createBridgeState,
  type BridgeState,
} from "./reducer";
import {
  createTauriSetupClient,
  type BenchmarkStage,
  type BenchmarkView,
  type LinkId,
  type SetupClient,
  type SetupStep,
  type SetupView,
} from "./setupClient";
import type { RouteId } from "../components/AppShell";

const APP_STATE_RETRY_DELAY_MS = 1000;

const ROUTE_LABELS: Record<RouteId, string> = {
  restore: "Restore",
  queue: "Queue",
  history: "History",
  settings: "Settings",
  "nvidia-setup": "NVIDIA GPU setup",
  about: "About",
  compare: "Compare",
};

/// Run one choice command after the last command on the same chain
/// settles. A failed command does not stop the next one. The first
/// call on an idle chain starts at once.
function enqueueChain<T>(
  chainRef: { current: Promise<unknown> | null },
  run: () => Promise<T>,
): Promise<T> {
  const previous = chainRef.current;
  const result = previous === null ? run() : previous.then(run);
  const settled: Promise<unknown> = result.catch(() => undefined);
  chainRef.current = settled;
  void settled.then(() => {
    if (chainRef.current === settled) {
      chainRef.current = null;
    }
  });
  return result;
}

function isTerminalPayload(event: Envelope): boolean {
  const kind = event.payload.kind;
  return (
    kind === "scanFinished" ||
    kind === "batchFinished" ||
    kind === "cudaFinished" ||
    kind === "failed"
  );
}

type SettingsPatchField = keyof {
  [K in keyof SettingsPatch as string extends K
    ? never
    : number extends K
      ? never
      : K]: SettingsPatch[K];
};

const SETTINGS_STORED_KEY_BY_FIELD: Record<SettingsPatchField, string> = {
  theme: "theme",
  outputFolder: "output_folder",
  outputFormat: "output_format",
  mp3Bitrate: "mp3_bitrate",
  oggBitrate: "ogg_bitrate",
  opusBitrate: "opus_bitrate",
  restoreDefault: "restore_default",
  device: "device",
  volumeMatching: "volume_matching",
};

function copySettingsField<K extends SettingsPatchField>(
  target: SettingsView,
  source: SettingsView,
  field: K,
): void {
  target[field] = source[field];
}

function parseRoute(hash: string): RouteId | null {
  const raw = hash.replace(/^#\/?/, "").toLowerCase();
  if (
    raw === "restore" ||
    raw === "queue" ||
    raw === "history" ||
    raw === "settings" ||
    raw === "nvidia-setup" ||
    raw === "about" ||
    raw === "compare"
  ) {
    return raw;
  }
  return null;
}

export interface CompareSessionState {
  origin: CompareOrigin;
  source: CompareSource | null;
  meta: CompareMeta | null;
  status: CompareStatus;
  stage: CompareLoadStage | null;
  state: CompareStateView | null;
  spectrogram: CompareSpectrogram | null;
  error: CommandError | null;
  commandError: CommandError | null;
  blindResult: CompareBlindResult | null;
  blindPending: boolean;
  blindRecordedTrial: number | null;
}

export interface CompareOpener {
  origin: CompareOrigin;
  source: CompareSource;
  selector: string;
}

/**
 * Queue stream trackers held by the provider so that leaving Queue and coming
 * back keeps the smoothed time left, seen sequence numbers, accumulated
 * outcomes, and tick timeline.
 */
export interface QueueTrackingState {
  etaByJob: Map<number, EtaRecord>;
  maxPercentByJob: Map<number, number>;
  maxPercentAttempt: Map<number, number>;
  outcomesByJob: Map<number, JobOutcomeView>;
  lastFinishedKey: string | null;
  lastEventAt: Map<number, number>;
  lastSeqSeen: Map<string, { attemptId: number; seq: number }>;
  prevTickMs: number | null;
  prevTickPerfMs: number | null;
  tickJumpedAtMs: number | null;
}

function createQueueTrackingState(): QueueTrackingState {
  return {
    etaByJob: new Map(),
    maxPercentByJob: new Map(),
    maxPercentAttempt: new Map(),
    outcomesByJob: new Map(),
    lastFinishedKey: null,
    lastEventAt: new Map(),
    lastSeqSeen: new Map(),
    prevTickMs: null,
    prevTickPerfMs: null,
    tickJumpedAtMs: null,
  };
}

/** Lets only the newest started request apply its answer. */
function createLatestRequest() {
  let current = 0;
  return {
    begin(): number {
      current += 1;
      return current;
    },
    isCurrent(token: number): boolean {
      return token === current;
    },
  };
}

function createInitialCompareSession(initialRoute: RouteId): CompareSessionState {
  if (initialRoute === "compare") {
    const stored = loadCompareSession();
    return {
      origin: stored?.origin ?? "queue",
      source: null,
      meta: null,
      status: "loading",
      stage: null,
      state: null,
      spectrogram: null,
      error: null,
      commandError: null,
      blindResult: null,
      blindPending: false,
      blindRecordedTrial: null,
    };
  }
  return {
    origin: "queue",
    source: null,
    meta: null,
    status: "idle",
    stage: null,
    state: null,
    spectrogram: null,
    error: null,
    commandError: null,
    blindResult: null,
    blindPending: false,
    blindRecordedTrial: null,
  };
}

interface ActiveRun {
  attemptId: number | null;
  token: symbol;
  channel: Channel<Envelope>;
  pendingAttach?: Promise<number | null>;
}

export interface AppContextValue {
  route: RouteId;
  navigate: (next: RouteId) => void;
  appState: AppStateView | null;
  error: CommandError | null;
  appStateError: CommandError | null;
  bridge: BridgeState;
  jobs: JobView[];
  jobsLoaded: boolean;
  jobsError: CommandError | null;
  triageItems: TriageView[];
  triageLoaded: boolean;
  triageError: CommandError | null;
  restoreStartError: CommandError | null;
  reportRestoreStartError: (error: CommandError) => void;
  clearRestoreStartError: () => void;
  pendingOutputFormat: OutputFormatView | null;
  savingOutputFormat: boolean;
  formatSaveError: CommandError | null;
  saveOutputFormat: (format: OutputFormatView) => Promise<CommandError | null>;
  restoreStartPending: boolean;
  pendingStartItems: BatchItemInput[] | null;
  restoreSelectedPaths: Set<string>;
  restoreTouchedPaths: Set<string>;
  setRestoreSelection: (selected: Set<string>, touched: Set<string>) => void;
  removeTriageItems: (paths: string[]) => Promise<void>;
  restoreEnabledChoice: boolean | null;
  setRestoreEnabledChoice: (enabled: boolean) => void;
  startBatchAfterSave: (items: BatchItemInput[]) => Promise<BatchAck>;
  queueTracking: QueueTrackingState;
  outputFolderStatus: OutputFolderView | null;
  outputFolderError: CommandError | null;
  outputFolderCheckVisible: boolean;
  checkOutputFolderStatus: () => Promise<OutputFolderView | null>;
  reportOutputFolderError: (error: CommandError) => void;
  clearOutputFolderError: () => void;
  historyVersion: number;
  refresh: () => Promise<void>;
  refreshJobs: () => Promise<JobView[]>;
  refreshTriage: () => Promise<TriageView[]>;
  saveSettings: (patch: SettingsPatch) => Promise<SettingsView>;
  startScan: (roots: string[]) => Promise<ScanAck>;
  attachScan: () => Promise<number | null>;
  startBatch: (items: BatchItemInput[]) => Promise<BatchAck>;
  resumeBatch: () => Promise<BatchAck>;
  retryJob: (jobId: number) => Promise<RetryAck>;
  attachBatch: () => Promise<number | null>;
  reattachBatch: () => Promise<number | null>;
  startCudaDownload: () => Promise<CudaAck>;
  cancelCudaDownload: () => Promise<void>;
  attachCudaDownload: () => Promise<number | null>;
  setCudaConsent: (accepted: boolean) => Promise<CudaView>;
  restartApp: () => Promise<void>;
  setup: SetupView | null;
  setupLoaded: boolean;
  setupError: CommandError | null;
  retrySetup: () => Promise<void>;
  completeSetupStep: (step: SetupStep) => Promise<SetupView>;
  runBenchmark: (onStage: (stage: BenchmarkStage) => void) => Promise<BenchmarkView>;
  cancelBenchmark: () => Promise<void>;
  openLink: (link: LinkId) => Promise<void>;
  openCudaAgreement: (index: number) => Promise<void>;
  openCudaLicenses: () => Promise<void>;
  openCompare: (source: CompareSource, origin: "queue" | "history") => void;
  compare: CompareSessionState;
  pendingCompareOpener: CompareOpener | null;
  consumeCompareOpener: () => void;
  closeCompareAndBack: () => void;
  retryCompare: () => Promise<void>;
  comparePlay: () => Promise<void>;
  comparePause: () => Promise<void>;
  compareSeekTo: (positionMs: number) => Promise<number | null>;
  compareSeekBy: (deltaMs: number) => Promise<void>;
  compareSelectVersion: (version: CompareVersion) => Promise<void>;
  compareSetVolumeMatching: (on: boolean) => Promise<void>;
  compareBlindStart: () => Promise<void>;
  compareBlindSelect: (slot: CompareBlindSlot) => Promise<void>;
  compareBlindAnswer: (slot: "a" | "b") => Promise<void>;
  compareBlindEnd: () => Promise<void>;
  clearCompareBlindResult: () => void;
}

const AppStateContext = createContext<AppContextValue | null>(null);

export function AppStateProvider({
  children,
  setupClient: setupClientProp,
}: {
  children: ReactNode;
  setupClient?: SetupClient;
}) {
  const [route, setRoute] = useState<RouteId>(
    () => parseRoute(window.location.hash) ?? "restore",
  );
  const [compare, setCompare] = useState<CompareSessionState>(() =>
    createInitialCompareSession(parseRoute(window.location.hash) ?? "restore"),
  );
  const [pendingCompareOpener, setPendingCompareOpener] =
    useState<CompareOpener | null>(null);
  const [appState, setAppState] = useState<AppStateView | null>(null);
  const [setup, setSetup] = useState<SetupView | null>(null);
  const [setupLoaded, setSetupLoaded] = useState(false);
  const [setupError, setSetupError] = useState<CommandError | null>(null);
  const [error, setError] = useState<CommandError | null>(null);
  const [appStateError, setAppStateError] = useState<CommandError | null>(null);
  const [bridge, setBridge] = useState<BridgeState>(createBridgeState);
  const [jobs, setJobs] = useState<JobView[]>([]);
  const [jobsLoaded, setJobsLoaded] = useState(false);
  const [jobsError, setJobsError] = useState<CommandError | null>(null);
  const [triageItems, setTriageItems] = useState<TriageView[]>([]);
  const [triageLoaded, setTriageLoaded] = useState(false);
  const [triageError, setTriageError] = useState<CommandError | null>(null);
  const [restoreStartError, setRestoreStartError] =
    useState<CommandError | null>(null);
  const [pendingOutputFormat, setPendingOutputFormat] =
    useState<OutputFormatView | null>(null);
  const [savingOutputFormat, setSavingOutputFormat] = useState(false);
  const [formatSaveError, setFormatSaveError] = useState<CommandError | null>(
    null,
  );
  const [restoreStartPending, setRestoreStartPending] = useState(false);
  const [pendingStartItems, setPendingStartItems] =
    useState<BatchItemInput[] | null>(null);
  // The Restore screen choices. This holder outlives route changes, so a
  // cleared song and the restore switch stay as the user left them for
  // the whole run of the app. A restart starts from the defaults again.
  const [restoreSelectedPaths, setRestoreSelectedPaths] =
    useState<Set<string>>(() => new Set());
  const [restoreTouchedPaths, setRestoreTouchedPaths] =
    useState<Set<string>>(() => new Set());
  const [restoreEnabledChoice, setRestoreEnabledChoice] =
    useState<boolean | null>(null);
  const setRestoreSelection = useCallback(
    (selected: Set<string>, touched: Set<string>) => {
      setRestoreSelectedPaths(selected);
      setRestoreTouchedPaths(touched);
    },
    [],
  );
  const setRestoreEnabledChoiceValue = useCallback((enabled: boolean) => {
    setRestoreEnabledChoice(enabled);
  }, []);
  const triageItemsRef = useRef<TriageView[]>(triageItems);
  const finishedJobIdsRef = useRef<Set<number>>(new Set());
  const pendingFinishedJobIdsRef = useRef<Set<number>>(new Set());
  const untickFinishedPaths = useCallback((paths: string[]) => {
    if (paths.length === 0) {
      return;
    }
    const present = new Set(triageItemsRef.current.map((row) => row.path));
    const toUntick = paths.filter((path) => present.has(path));
    if (toUntick.length === 0) {
      return;
    }
    setRestoreSelectedPaths((prev) => {
      let changed = false;
      const next = new Set(prev);
      for (const path of toUntick) {
        if (next.delete(path)) {
          changed = true;
        }
      }
      return changed ? next : prev;
    });
    setRestoreTouchedPaths((prev) => {
      let changed = false;
      const next = new Set(prev);
      for (const path of toUntick) {
        if (!next.has(path)) {
          next.add(path);
          changed = true;
        }
      }
      return changed ? next : prev;
    });
  }, []);
  const removeTriageItems = useCallback(async (paths: string[]): Promise<void> => {
    const unique = Array.from(new Set(paths));
    if (unique.length === 0) {
      return;
    }
    await commands.removeTriageItems(unique);
    if (!aliveRef.current) {
      return;
    }
    const removed = new Set(unique);
    // A list read that started before this remove must not bring a row back.
    triageSeqRef.current += 1;
    setTriageItems((prev) => prev.filter((row) => !removed.has(row.path)));
    setRestoreSelectedPaths((prev) => {
      const next = new Set(prev);
      for (const path of unique) {
        next.delete(path);
      }
      return next;
    });
    setRestoreTouchedPaths((prev) => {
      const next = new Set(prev);
      for (const path of unique) {
        next.delete(path);
      }
      return next;
    });
  }, []);
  const [queueTracking] = useState<QueueTrackingState>(
    createQueueTrackingState,
  );
  const [appStateRequest] = useState(createLatestRequest);
  const [setupLoadRequest] = useState(createLatestRequest);
  const [setupStepRequest] = useState(createLatestRequest);
  const [cudaConsentRequest] = useState(createLatestRequest);
  const pendingFormatChoiceRef = useRef<OutputFormatView | null>(null);
  const formatSaveLoopRef = useRef<Promise<CommandError | null> | null>(null);
  const pendingStartRef = useRef<Promise<BatchAck> | null>(null);
  const saveSettingsChainsRef = useRef<Map<string, Promise<unknown>>>(new Map());
  const cudaConsentChainRef = useRef<Promise<unknown> | null>(null);
  const setupStepChainRef = useRef<Promise<unknown> | null>(null);
  const cancelBenchmarkChainRef = useRef<Promise<unknown> | null>(null);
  const cancelCudaDownloadChainRef = useRef<Promise<unknown> | null>(null);
  const appStateRetryTimerRef = useRef<number | null>(null);
  const reloadAppStateSnapshotRef = useRef<
    (
      reportLoadError?: boolean,
      quiet?: boolean,
    ) => Promise<AppStateView | null>
  >(null);
  const settingsWriteSeqRef = useRef(0);
  const cudaWriteSeqRef = useRef(0);
  const setupWriteSeqRef = useRef(0);
  const runClaimSeqRef = useRef(0);
  const runStartSeqRef = useRef(0);
  const acceptedRunStartSeqRef = useRef<Partial<Record<RunKind, number>>>({});
  const [outputFolderStatus, setOutputFolderStatus] =
    useState<OutputFolderView | null>(null);
  const [outputFolderError, setOutputFolderError] =
    useState<CommandError | null>(null);
  const [outputFolderCheckVisible, setOutputFolderCheckVisible] =
    useState(false);
  const [historyVersion, setHistoryVersion] = useState(0);

  const aliveRef = useRef(true);
  const outputFolderSeqRef = useRef(0);
  const outputFolderInFlightRef = useRef<Promise<OutputFolderView | null> | null>(
    null,
  );
  const outputFolderLaunchCheckedRef = useRef(false);
  const outputFolderTimerRef = useRef<number | null>(null);
  const outputFolderRouteRef = useRef<RouteId | null>(null);
  const appStateRef = useRef<AppStateView | null>(null);
  const defaultSetupClientRef = useRef<SetupClient | null>(null);
  const getSetupClient = useCallback((): SetupClient => {
    if (setupClientProp) {
      return setupClientProp;
    }
    if (defaultSetupClientRef.current === null) {
      defaultSetupClientRef.current = createTauriSetupClient();
    }
    return defaultSetupClientRef.current;
  }, [setupClientProp]);
  const shouldFocusHeading = useRef(false);
  const activeRunsRef = useRef<Partial<Record<RunKind, ActiveRun>>>({});
  const pendingEnvelopesRef = useRef<Array<{ event: Envelope; receivedAtMs: number }>>([]);
  const rafIdRef = useRef<number | null>(null);
  const jobsSeqRef = useRef(0);
  const triageSeqRef = useRef(0);
  const hasAutoRoutedQueueRef = useRef(false);
  const routeRef = useRef<RouteId>(route);
  const jobsRef = useRef<JobView[]>(jobs);
  const compareRef = useRef<CompareSessionState>(compare);
  const compareTokenRef = useRef<symbol | null>(null);
  const compareChannelRef = useRef<Channel<CompareEvent> | null>(null);
  const compareSessionMayBeOpenRef = useRef(false);
  const comparePendingCloseRef = useRef<Promise<void> | null>(null);
  const compareOpenInFlightRef = useRef<Promise<void> | null>(null);
  const compareQueuedOpenIdRef = useRef(0);
  const compareLastRevisionRef = useRef(-1);
  const compareMetaRetryDoneRef = useRef(false);
  const compareMetaFetchInFlightRef = useRef(false);
  const compareAttachStartedRef = useRef(false);
  const compareOpenerRef = useRef<CompareOpener | null>(null);
  const compareBlindActionPendingRef = useRef(false);
  const compareBlindEndingRef = useRef(false);
  const compareDeferredEndStateRef = useRef<CompareStateView | null>(null);
  const compareSpecFetchedRef = useRef<{ token: symbol; sessionId: number } | null>(null);
  const compareSpecReqIdRef = useRef(0);

  useEffect(() => {
    routeRef.current = route;
  }, [route]);

  useLayoutEffect(() => {
    jobsRef.current = jobs;
  }, [jobs]);

  useLayoutEffect(() => {
    triageItemsRef.current = triageItems;
  }, [triageItems]);

  useLayoutEffect(() => {
    compareRef.current = compare;
  }, [compare]);

  useEffect(() => {
    appStateRef.current = appState;
  }, [appState]);

  const clearOutputFolderTimer = useCallback(() => {
    if (outputFolderTimerRef.current !== null) {
      window.clearTimeout(outputFolderTimerRef.current);
      outputFolderTimerRef.current = null;
    }
    setOutputFolderCheckVisible(false);
  }, []);

  const reportOutputFolderError = useCallback(
    (caught: CommandError) => {
      outputFolderSeqRef.current += 1;
      clearOutputFolderTimer();
      setOutputFolderError(caught);
    },
    [clearOutputFolderTimer],
  );

  const clearOutputFolderError = useCallback(() => {
    setOutputFolderError(null);
  }, []);

  const checkOutputFolderStatus = useCallback((): Promise<OutputFolderView | null> => {
    if (outputFolderInFlightRef.current !== null) {
      return outputFolderInFlightRef.current;
    }
    const seq = ++outputFolderSeqRef.current;
    const expectedPath = appStateRef.current?.settings.outputFolder ?? null;
    clearOutputFolderTimer();
    outputFolderTimerRef.current = window.setTimeout(() => {
      if (aliveRef.current && seq === outputFolderSeqRef.current) {
        setOutputFolderCheckVisible(true);
      }
    }, 1000);

    const task = commands
      .getOutputFolderStatus()
      .then((view) => {
        if (!aliveRef.current || seq !== outputFolderSeqRef.current) {
          return view;
        }
        const currentPath = appStateRef.current?.settings.outputFolder ?? null;
        if (view !== null && currentPath !== null && view.path !== currentPath) {
          return view;
        }
        if (expectedPath !== null && currentPath !== expectedPath) {
          return view;
        }
        setOutputFolderStatus(view);
        if (view === null || view.ok) {
          setOutputFolderError(null);
        } else {
          setOutputFolderError(outputFolderViewToError(view));
        }
        return view;
      })
      .catch(() => null)
      .finally(() => {
        if (outputFolderInFlightRef.current === task) {
          outputFolderInFlightRef.current = null;
        }
        if (seq === outputFolderSeqRef.current) {
          clearOutputFolderTimer();
        }
      });

    outputFolderInFlightRef.current = task;
    return task;
  }, [clearOutputFolderTimer]);

  // Recheck output folder once at launch once appState is loaded.
  useEffect(() => {
    if (appState === null || outputFolderLaunchCheckedRef.current) {
      return;
    }
    outputFolderLaunchCheckedRef.current = true;
    outputFolderRouteRef.current = route;
    void checkOutputFolderStatus();
  }, [appState, checkOutputFolderStatus, route]);

  // Recheck when opening Restore or Settings.
  useEffect(() => {
    if (!outputFolderLaunchCheckedRef.current) {
      return;
    }
    if (
      outputFolderRouteRef.current !== route &&
      (route === "restore" || route === "settings")
    ) {
      void checkOutputFolderStatus();
    }
    outputFolderRouteRef.current = route;
  }, [checkOutputFolderStatus, route]);

  // Recheck when the window regains focus (at most one check at a time).
  useEffect(() => {
    const onFocus = () => {
      if (appStateRef.current !== null) {
        void checkOutputFolderStatus();
      }
    };
    window.addEventListener("focus", onFocus);
    return () => {
      window.removeEventListener("focus", onFocus);
      if (outputFolderTimerRef.current !== null) {
        window.clearTimeout(outputFolderTimerRef.current);
        outputFolderTimerRef.current = null;
      }
    };
  }, [checkOutputFolderStatus]);

  const cancelScheduledFlush = useCallback(() => {
    if (rafIdRef.current !== null) {
      window.cancelAnimationFrame(rafIdRef.current);
      rafIdRef.current = null;
    }
  }, []);

  const flushPendingEnvelopes = useCallback(() => {
    cancelScheduledFlush();
    const queued = pendingEnvelopesRef.current;
    if (queued.length === 0) {
      return;
    }
    pendingEnvelopesRef.current = [];
    if (aliveRef.current) {
      setBridge((prev) =>
        queued.reduce(
          (state, item) => applyEnvelope(state, item.event, item.receivedAtMs),
          prev,
        ),
      );
    }
  }, [cancelScheduledFlush]);

  const scheduleFlush = useCallback(() => {
    if (rafIdRef.current !== null) {
      return;
    }
    rafIdRef.current = window.requestAnimationFrame(() => {
      rafIdRef.current = null;
      flushPendingEnvelopes();
    });
  }, [flushPendingEnvelopes]);

  useEffect(() => {
    aliveRef.current = true;
    const runs = activeRunsRef.current;
    return () => {
      aliveRef.current = false;
      if (appStateRetryTimerRef.current !== null) {
        window.clearTimeout(appStateRetryTimerRef.current);
        appStateRetryTimerRef.current = null;
      }
      cancelScheduledFlush();
      pendingEnvelopesRef.current = [];
      for (const kind of Object.keys(runs) as RunKind[]) {
        const entry = runs[kind];
        if (entry) {
          entry.channel.onmessage = () => {};
          delete runs[kind];
        }
      }
    };
  }, [cancelScheduledFlush]);

  const acceptCompareRevision = useCallback((nextState: CompareStateView): boolean => {
    if (nextState.revision < compareLastRevisionRef.current) {
      return false;
    }
    compareLastRevisionRef.current = nextState.revision;
    return true;
  }, []);

  const fetchCompareMeta = useCallback(
    (source: CompareSource, token: symbol) => {
      if (compareMetaFetchInFlightRef.current) {
        return;
      }
      compareMetaFetchInFlightRef.current = true;
      const onMeta = (fetchedMeta: CompareMeta) => {
        if (!aliveRef.current || compareTokenRef.current !== token) {
          return;
        }
        compareMetaFetchInFlightRef.current = false;
        setCompare((prev) => ({ ...prev, meta: fetchedMeta }));
      };
      const onFail = () => {
        if (!aliveRef.current || compareTokenRef.current !== token) {
          return;
        }
        compareMetaFetchInFlightRef.current = false;
        if (
          compareRef.current.status === "ready" &&
          compareRef.current.meta === null &&
          !compareMetaRetryDoneRef.current
        ) {
          compareMetaRetryDoneRef.current = true;
          fetchCompareMeta(source, token);
        }
      };

      if (source.kind === "history") {
        void commands
          .getHistoryDetail(source.history_id)
          .then((row) => onMeta(compareMetaFromHistory(row)))
          .catch(onFail);
        return;
      }

      const cached = jobsRef.current.find((entry) => entry.id === source.job_id);
      if (cached) {
        onMeta(compareMetaFromJob(cached));
        return;
      }
      void commands
        .listJobs()
        .then((list) => {
          const found = list.find((entry) => entry.id === source.job_id);
          if (found) {
            onMeta(compareMetaFromJob(found));
          } else {
            onFail();
          }
        })
        .catch(onFail);
    },
    [],
  );

  const maybeRetryCompareMetaOnReady = useCallback(
    (token: symbol) => {
      const current = compareRef.current;
      if (
        current.meta === null &&
        current.source !== null &&
        !compareMetaRetryDoneRef.current &&
        !compareMetaFetchInFlightRef.current
      ) {
        compareMetaRetryDoneRef.current = true;
        fetchCompareMeta(current.source, token);
      }
    },
    [fetchCompareMeta],
  );

  const handleCompareEvent = useCallback(
    (token: symbol, event: CompareEvent) => {
      if (!aliveRef.current || compareTokenRef.current !== token) {
        return;
      }
      if (event.kind === "loading") {
        setCompare((prev) => ({
          ...prev,
          status: "loading",
          stage: event.stage,
          error: null,
        }));
        return;
      }
      if (event.kind === "state") {
        if (!acceptCompareRevision(event.state)) {
          return;
        }
        // Hold blind: null state events while compareBlindEnd is in flight so
        // the normal player does not flash and steal focus from the result heading.
        if (compareBlindEndingRef.current && (event.state.blind ?? null) === null) {
          compareDeferredEndStateRef.current = event.state;
          return;
        }
        const isActiveBlind = (event.state.blind ?? null) !== null;
        if (isActiveBlind) {
          compareSpecFetchedRef.current = null;
          compareSpecReqIdRef.current += 1;
        }
        setCompare((prev) => {
          return {
            ...prev,
            status: "ready",
            stage: null,
            state: event.state,
            spectrogram: isActiveBlind ? null : prev.spectrogram,
            error: null,
            blindResult: isActiveBlind ? null : prev.blindResult,
            blindRecordedTrial:
              !isActiveBlind || (event.state.blind?.trial ?? 0) <= 1
                ? null
                : prev.blindRecordedTrial,
            commandError:
              event.state.device.state === "ready" ? null : prev.commandError,
          };
        });
        maybeRetryCompareMetaOnReady(token);
        return;
      }
      if (event.kind === "failed") {
        compareSessionMayBeOpenRef.current = false;
        compareBlindActionPendingRef.current = false;
        compareBlindEndingRef.current = false;
        compareDeferredEndStateRef.current = null;
        compareSpecFetchedRef.current = null;
        compareSpecReqIdRef.current += 1;
        setCompare((prev) => ({
          ...prev,
          status: "failed",
          stage: null,
          state: null,
          spectrogram: null,
          error: event.error,
          blindResult: null,
          blindPending: false,
          blindRecordedTrial: null,
        }));
        return;
      }
      if (event.kind === "closed" && event.reason === "replaced") {
        compareSessionMayBeOpenRef.current = false;
        compareBlindActionPendingRef.current = false;
        compareBlindEndingRef.current = false;
        compareDeferredEndStateRef.current = null;
        compareSpecFetchedRef.current = null;
        compareSpecReqIdRef.current += 1;
        setCompare((prev) => ({
          ...prev,
          status: "replaced",
          stage: null,
          state: null,
          spectrogram: null,
          blindResult: null,
          blindPending: false,
          blindRecordedTrial: null,
        }));
      }
    },
    [acceptCompareRevision, maybeRetryCompareMetaOnReady],
  );

  const detachCompareChannel = useCallback(() => {
    if (compareChannelRef.current) {
      compareChannelRef.current.onmessage = () => {};
      compareChannelRef.current = null;
    }
    compareTokenRef.current = null;
  }, []);

  const enqueueCloseCompare = useCallback((): Promise<void> => {
    const prev = comparePendingCloseRef.current;
    const startClose = async () => {
      // Wait for any openCompare call to settle before sending the close.
      // close_compare passes while the state is empty, so a close sent before
      // the open installs its session lets the late open stay open.
      const inFlightOpen = compareOpenInFlightRef.current;
      if (inFlightOpen) {
        await inFlightOpen;
      }
      if (!compareSessionMayBeOpenRef.current) {
        return;
      }
      for (let attempt = 0; attempt < 2; attempt += 1) {
        try {
          await commands.closeCompare();
          compareSessionMayBeOpenRef.current = false;
          return;
        } catch {
          // A failed close must not block the chain or hide a session.
        }
      }
    };
    const next = (prev ? prev.then(startClose) : startClose()).finally(() => {
      if (comparePendingCloseRef.current === next) {
        comparePendingCloseRef.current = null;
      }
    });
    comparePendingCloseRef.current = next;
    return next;
  }, []);

  const leaveCompare = useCallback(() => {
    compareQueuedOpenIdRef.current += 1;
    const shouldClose = compareSessionMayBeOpenRef.current;
    compareAttachStartedRef.current = false;
    compareMetaRetryDoneRef.current = false;
    compareMetaFetchInFlightRef.current = false;
    compareLastRevisionRef.current = -1;
    compareBlindActionPendingRef.current = false;
    compareBlindEndingRef.current = false;
    compareDeferredEndStateRef.current = null;
    compareSpecFetchedRef.current = null;
    compareSpecReqIdRef.current += 1;
    detachCompareChannel();
    clearCompareSession();
    setCompare((prev) => ({
      origin: prev.origin,
      source: null,
      meta: null,
      status: "idle",
      stage: null,
      state: null,
      spectrogram: null,
      error: null,
      commandError: null,
      blindResult: null,
      blindPending: false,
      blindRecordedTrial: null,
    }));
    if (shouldClose) {
      void enqueueCloseCompare();
    }
  }, [detachCompareChannel, enqueueCloseCompare]);

  const startCompareOpen = useCallback(
    (source: CompareSource, origin: CompareOrigin, initialMeta: CompareMeta | null) => {
      const openId = ++compareQueuedOpenIdRef.current;
      detachCompareChannel();
      const token = Symbol("compare");
      compareTokenRef.current = token;
      compareAttachStartedRef.current = true;
      compareMetaRetryDoneRef.current = false;
      compareMetaFetchInFlightRef.current = false;
      compareLastRevisionRef.current = -1;
      compareBlindActionPendingRef.current = false;
      compareBlindEndingRef.current = false;
      compareDeferredEndStateRef.current = null;
      compareSpecFetchedRef.current = null;
      compareSpecReqIdRef.current += 1;

      const nextState: CompareSessionState = {
        origin,
        source,
        meta: initialMeta,
        status: "loading",
        stage: "checking_files",
        state: null,
        spectrogram: null,
        error: null,
        commandError: null,
        blindResult: null,
        blindPending: false,
        blindRecordedTrial: null,
      };
      compareRef.current = nextState;
      setCompare(nextState);
      saveCompareSession({ origin });

      if (initialMeta === null) {
        fetchCompareMeta(source, token);
      }

      const runOpen = async () => {
        while (comparePendingCloseRef.current) {
          const pending = comparePendingCloseRef.current;
          await pending;
          if (comparePendingCloseRef.current === pending) {
            comparePendingCloseRef.current = null;
          }
        }
        if (
          !aliveRef.current ||
          compareTokenRef.current !== token ||
          compareQueuedOpenIdRef.current !== openId
        ) {
          return;
        }
        if (compareSessionMayBeOpenRef.current) {
          await enqueueCloseCompare();
          if (
            !aliveRef.current ||
            compareTokenRef.current !== token ||
            compareQueuedOpenIdRef.current !== openId
          ) {
            return;
          }
        }

        const channel = makeCompareChannel((event) => {
          handleCompareEvent(token, event);
        });
        compareChannelRef.current = channel;
        const priorSessionMayBeOpen = compareSessionMayBeOpenRef.current;
        compareSessionMayBeOpenRef.current = true;

        try {
          const openAttempt = commands.openCompare(source, channel);
          const openSettled = openAttempt.then(
            () => undefined,
            () => undefined,
          );
          compareOpenInFlightRef.current = openSettled;
          try {
            await openAttempt;
          } finally {
            if (compareOpenInFlightRef.current === openSettled) {
              compareOpenInFlightRef.current = null;
            }
          }
        } catch (caught: unknown) {
          // A failed open installs no session. If the user already left or
          // opened another song, keep the idle state and let no close run.
          if (!priorSessionMayBeOpen) {
            compareSessionMayBeOpenRef.current = false;
          }
          if (
            !aliveRef.current ||
            compareTokenRef.current !== token ||
            compareQueuedOpenIdRef.current !== openId
          ) {
            return;
          }
          detachCompareChannel();
          setCompare((prev) => ({
            ...prev,
            status: "failed",
            stage: null,
            state: null,
            blindResult: null,
            error: toCommandError(
              caught,
              "Melomae could not open this compare. Try again.",
            ),
          }));
          return;
        }

        if (
          !aliveRef.current ||
          compareTokenRef.current !== token ||
          compareQueuedOpenIdRef.current !== openId
        ) {
          // The user left or opened another song while openCompare ran.
          // Wait for the queued close, or queue one now, so the late session
          // cannot stay open behind the current screen.
          if (comparePendingCloseRef.current === null) {
            await enqueueCloseCompare();
          } else {
            await comparePendingCloseRef.current;
          }
        }
      };

      void runOpen();
    },
    [detachCompareChannel, enqueueCloseCompare, fetchCompareMeta, handleCompareEvent],
  );

  const openCompare = useCallback(
    (source: CompareSource, origin: CompareOrigin) => {
      const activeEl =
        document.activeElement instanceof HTMLElement
          ? document.activeElement
          : null;
      const defaultAttr = compareSourceKey(source);
      const selector = activeEl?.getAttribute("data-compare-source")
        ? `[data-compare-source="${activeEl.getAttribute("data-compare-source")}"]`
        : activeEl?.id
          ? `#${typeof CSS !== "undefined" && typeof CSS.escape === "function" ? CSS.escape(activeEl.id) : activeEl.id}`
          : `[data-compare-source="${defaultAttr}"]`;

      compareOpenerRef.current = { origin, source, selector };
      setPendingCompareOpener(null);

      let initialMeta: CompareMeta | null = null;
      if (source.kind === "job") {
        const job = jobsRef.current.find((entry) => entry.id === source.job_id);
        if (job) {
          initialMeta = compareMetaFromJob(job);
        }
      }

      startCompareOpen(source, origin, initialMeta);
      shouldFocusHeading.current = true;
      routeRef.current = "compare";
      setRoute("compare");
      window.location.hash = "#/compare";
    },
    [startCompareOpen],
  );

  const consumeCompareOpener = useCallback(() => {
    setPendingCompareOpener(null);
  }, []);

  const navigate = useCallback(
    (next: RouteId) => {
      if (routeRef.current === "compare" && next !== "compare") {
        leaveCompare();
        compareOpenerRef.current = null;
        setPendingCompareOpener(null);
      }
      if (next !== "history" && next !== "compare") {
        clearHistoryViewSnapshot();
      }
      shouldFocusHeading.current = true;
      routeRef.current = next;
      setRoute(next);
      window.location.hash = `#/${next}`;
    },
    [leaveCompare],
  );

  const closeCompareAndBack = useCallback(() => {
    const origin = compareRef.current.origin;
    const opener = compareOpenerRef.current;
    compareOpenerRef.current = null;
    leaveCompare();

    if (opener && opener.origin === origin) {
      shouldFocusHeading.current = false;
      setPendingCompareOpener(opener);
    } else {
      shouldFocusHeading.current = true;
      setPendingCompareOpener(null);
    }

    routeRef.current = origin;
    setRoute(origin);
    window.location.hash = `#/${origin}`;
  }, [leaveCompare]);

  // Restore focus to opener on non-virtualized origins (History) when returning from compare.
  useEffect(() => {
    if (
      !pendingCompareOpener ||
      route !== pendingCompareOpener.origin ||
      pendingCompareOpener.origin === "queue" ||
      pendingCompareOpener.origin === "history"
    ) {
      return;
    }
    const target = document.querySelector<HTMLElement>(pendingCompareOpener.selector);
    restoreFocus(target, `#heading-${pendingCompareOpener.origin}`);
    setPendingCompareOpener(null);
  }, [pendingCompareOpener, route]);

  // Attach to an open or loading compare after a page reload on #/compare.
  // Guarded with a ref so React StrictMode double-mount attaches once and never closes.
  useEffect(() => {
    if (routeRef.current !== "compare" || compareAttachStartedRef.current) {
      return;
    }
    compareAttachStartedRef.current = true;
    compareMetaRetryDoneRef.current = false;
    compareMetaFetchInFlightRef.current = false;
    const token = Symbol("compare-attach");
    compareTokenRef.current = token;
    const channel = makeCompareChannel((event) => {
      handleCompareEvent(token, event);
    });
    compareChannelRef.current = channel;
    compareSessionMayBeOpenRef.current = true;

    const attachAttempt = commands.attachCompare(channel);
    const attachSettled = attachAttempt
      .then((ack) => {
        if (!aliveRef.current || compareTokenRef.current !== token) {
          if (ack === null) {
            compareSessionMayBeOpenRef.current = false;
          }
          return;
        }
        if (ack === null) {
          compareSessionMayBeOpenRef.current = false;
          compareBlindActionPendingRef.current = false;
          compareBlindEndingRef.current = false;
          compareDeferredEndStateRef.current = null;
          compareSpecFetchedRef.current = null;
          compareSpecReqIdRef.current += 1;
          detachCompareChannel();
          clearCompareSession();
          setCompare((prev) => ({
            ...prev,
            status: "empty",
            stage: null,
            state: null,
            spectrogram: null,
            blindResult: null,
            blindPending: false,
            blindRecordedTrial: null,
          }));
        } else {
          compareSessionMayBeOpenRef.current = true;
          const stored = loadCompareSession();
          const origin: CompareOrigin =
            stored?.origin ?? (ack.source.kind === "history" ? "history" : "queue");
          if (compareOpenerRef.current === null) {
            compareOpenerRef.current = {
              origin,
              source: ack.source,
              selector: `[data-compare-source="${compareSourceKey(ack.source)}"]`,
            };
          }
          setCompare((prev) => {
            const next = { ...prev, origin, source: ack.source };
            compareRef.current = next;
            return next;
          });
          fetchCompareMeta(ack.source, token);
        }
      })
      .catch((caught: unknown) => {
        if (!aliveRef.current || compareTokenRef.current !== token) {
          compareSessionMayBeOpenRef.current = false;
          return;
        }
        compareSessionMayBeOpenRef.current = false;
        compareBlindActionPendingRef.current = false;
        compareBlindEndingRef.current = false;
        compareDeferredEndStateRef.current = null;
        compareSpecFetchedRef.current = null;
        compareSpecReqIdRef.current += 1;
        setCompare((prev) => ({
          ...prev,
          status: "failed",
          stage: null,
          state: null,
          spectrogram: null,
          blindResult: null,
          blindPending: false,
          blindRecordedTrial: null,
          error: toCommandError(
            caught,
            "Melomae could not reconnect to the compare player. Try again.",
          ),
        }));
      });
    compareOpenInFlightRef.current = attachSettled;
    void attachSettled.finally(() => {
      if (compareOpenInFlightRef.current === attachSettled) {
        compareOpenInFlightRef.current = null;
      }
    });
  }, [detachCompareChannel, fetchCompareMeta, handleCompareEvent]);

  useEffect(() => {
    const onHashChange = () => {
      const parsed = parseRoute(window.location.hash);
      if (parsed !== null) {
        if (routeRef.current === "compare" && parsed !== "compare") {
          leaveCompare();
        }
        if (parsed !== "history" && parsed !== "compare") {
          clearHistoryViewSnapshot();
        }
        shouldFocusHeading.current = true;
        routeRef.current = parsed;
        setRoute(parsed);
      }
    };
    window.addEventListener("hashchange", onHashChange);
    return () => window.removeEventListener("hashchange", onHashChange);
  }, [leaveCompare]);

  useEffect(() => {
    document.title = `${ROUTE_LABELS[route]} - Melomae`;
    if (shouldFocusHeading.current) {
      shouldFocusHeading.current = false;
      document.getElementById(`heading-${route}`)?.focus();
    }
  }, [route]);

  const retryCompare = useCallback(async () => {
    const current = compareRef.current;
    if (!current.source) {
      return;
    }
    startCompareOpen(current.source, current.origin, current.meta);
  }, [startCompareOpen]);

  const runCompareCommand = useCallback(
    async (
      work: () => Promise<CompareStateView>,
      fallbackMsg: string,
      clearCommandErrorOnSuccess: boolean,
    ): Promise<number | null> => {
      const token = compareTokenRef.current;
      try {
        const nextState = await work();
        if (!aliveRef.current || token === null || compareTokenRef.current !== token) {
          return null;
        }
        if (acceptCompareRevision(nextState)) {
          setCompare((prev) => ({
            ...prev,
            status: "ready",
            stage: null,
            state: nextState,
            error: null,
            commandError:
              clearCommandErrorOnSuccess || nextState.device.state === "ready"
                ? null
                : prev.commandError,
          }));
          maybeRetryCompareMetaOnReady(token);
        }
        return nextState.revision;
      } catch (caught: unknown) {
        if (!aliveRef.current || token === null || compareTokenRef.current !== token) {
          return null;
        }
        setCompare((prev) => ({
          ...prev,
          commandError: toCommandError(caught, fallbackMsg),
        }));
        return null;
      }
    },
    [acceptCompareRevision, maybeRetryCompareMetaOnReady],
  );

  const comparePlay = useCallback(
    async () => {
      if (compareBlindEndingRef.current) {
        return;
      }
      await runCompareCommand(
        () => commands.comparePlay(),
        "Could not start playback. Check your sound device and try again.",
        true,
      );
    },
    [runCompareCommand],
  );

  const comparePause = useCallback(
    async () => {
      await runCompareCommand(
        () => commands.comparePause(),
        "Could not pause playback. Try again.",
        false,
      );
    },
    [runCompareCommand],
  );

  const compareSeekTo = useCallback(
    (positionMs: number) =>
      runCompareCommand(
        () => commands.compareSeekTo(positionMs),
        "Could not seek playback. Try again.",
        false,
      ),
    [runCompareCommand],
  );

  const compareSeekBy = useCallback(
    async (deltaMs: number) => {
      await runCompareCommand(
        () => commands.compareSeekBy(deltaMs),
        "Could not seek playback. Try again.",
        false,
      );
    },
    [runCompareCommand],
  );

  const compareSelectVersion = useCallback(
    async (version: CompareVersion) => {
      await runCompareCommand(
        () => commands.compareSelectVersion(version),
        "Could not switch version. Try again.",
        false,
      );
    },
    [runCompareCommand],
  );

  const compareSetVolumeMatching = useCallback(
    async (on: boolean) => {
      await runCompareCommand(
        () => commands.compareSetVolumeMatching(on),
        "Could not update volume matching. Try again.",
        true,
      );
    },
    [runCompareCommand],
  );

  // Load spectrogram once per ready non-blind compare session. Never runs in
  // blind mode or on the blind result panel, and drops late answers after song
  // changes or entering a blind test.
  useEffect(() => {
    const token = compareTokenRef.current;
    const state = compare.state;
    const isReady = compare.status === "ready" && state !== null && token !== null;
    const isBlind = state !== null && (state.blind ?? null) !== null;
    const showingResult = compare.blindResult !== null;

    if (!isReady || isBlind || showingResult) {
      return;
    }

    const sessionId = state.sessionId;
    const fetched = compareSpecFetchedRef.current;
    if (fetched && fetched.token === token && fetched.sessionId === sessionId) {
      return;
    }

    compareSpecFetchedRef.current = { token, sessionId };
    const reqId = ++compareSpecReqIdRef.current;

    void fetchCompareSpectrogram()
      .then((spec) => {
        if (
          !aliveRef.current ||
          compareSpecReqIdRef.current !== reqId ||
          compareTokenRef.current !== token
        ) {
          return;
        }
        const cur = compareRef.current;
        if (
          cur.status !== "ready" ||
          cur.state === null ||
          cur.state.sessionId !== sessionId ||
          (cur.state.blind ?? null) !== null ||
          cur.blindResult !== null
        ) {
          return;
        }
        setCompare((prev) =>
          prev.state?.blind != null || prev.blindResult !== null
            ? prev
            : { ...prev, spectrogram: spec },
        );
      })
      .catch(() => {
        // Spectrogram failure keeps the frames empty and never blocks playback.
      });
  }, [compare.status, compare.state, compare.blindResult]);

  const compareBlindStart = useCallback(async () => {
    const token = compareTokenRef.current;
    compareBlindActionPendingRef.current = false;
    compareBlindEndingRef.current = false;
    compareDeferredEndStateRef.current = null;
    try {
      const nextState = await commands.compareBlindStart();
      if (!aliveRef.current || token === null || compareTokenRef.current !== token) {
        return;
      }
      if (acceptCompareRevision(nextState)) {
        compareSpecFetchedRef.current = null;
        compareSpecReqIdRef.current += 1;
        setCompare((prev) => ({
          ...prev,
          status: "ready",
          stage: null,
          state: nextState,
          spectrogram: null,
          error: null,
          blindResult: null,
          blindPending: false,
          blindRecordedTrial: null,
          commandError:
            nextState.device.state === "ready" ? null : prev.commandError,
        }));
      }
    } catch (caught: unknown) {
      if (!aliveRef.current || token === null || compareTokenRef.current !== token) {
        return;
      }
      setCompare((prev) => ({
        ...prev,
        blindPending: false,
        commandError: toCommandError(caught, "Could not start the blind test. Try again."),
      }));
    }
  }, [acceptCompareRevision]);

  const compareBlindSelect = useCallback(
    async (slot: CompareBlindSlot) => {
      await runCompareCommand(
        () => commands.compareBlindSelect(slot),
        "Could not switch slot. Try again.",
        false,
      );
    },
    [runCompareCommand],
  );

  const compareBlindAnswer = useCallback(
    async (slot: "a" | "b") => {
      if (compareBlindActionPendingRef.current) {
        return;
      }
      const token = compareTokenRef.current;
      const answeredTrial = compareRef.current.state?.blind?.trial ?? null;
      compareBlindActionPendingRef.current = true;
      setCompare((prev) => ({ ...prev, blindPending: true }));
      try {
        const nextState = await commands.compareBlindAnswer(slot);
        if (!aliveRef.current || token === null || compareTokenRef.current !== token) {
          return;
        }
        compareBlindActionPendingRef.current = false;
        const confirmedRecorded =
          answeredTrial !== null &&
          nextState.blind != null &&
          nextState.blind.trial === answeredTrial + 1
            ? answeredTrial
            : null;
        if (acceptCompareRevision(nextState)) {
          setCompare((prev) => ({
            ...prev,
            status: "ready",
            stage: null,
            state: nextState,
            error: null,
            blindPending: false,
            blindRecordedTrial: confirmedRecorded ?? prev.blindRecordedTrial,
            commandError:
              nextState.device.state === "ready" ? null : prev.commandError,
          }));
        } else {
          setCompare((prev) => ({
            ...prev,
            blindPending: false,
            blindRecordedTrial: confirmedRecorded ?? prev.blindRecordedTrial,
          }));
        }
      } catch (caught: unknown) {
        if (!aliveRef.current || token === null || compareTokenRef.current !== token) {
          return;
        }
        compareBlindActionPendingRef.current = false;
        setCompare((prev) => ({
          ...prev,
          blindPending: false,
          commandError: toCommandError(caught, "Could not record the answer. Try again."),
        }));
      }
    },
    [acceptCompareRevision],
  );

  const compareBlindEnd = useCallback(async () => {
    if (compareBlindActionPendingRef.current) {
      return;
    }
    const token = compareTokenRef.current;
    compareBlindActionPendingRef.current = true;
    compareBlindEndingRef.current = true;
    compareDeferredEndStateRef.current = null;
    setCompare((prev) => ({ ...prev, blindPending: true }));
    try {
      // Stop playback before leaving the blind session so sound never plays
      // behind the result panel with no transport controls.
      if (compareRef.current.state?.playing) {
        await commands.comparePause().then(
          () => undefined,
          () => undefined,
        );
        if (!aliveRef.current || token === null || compareTokenRef.current !== token) {
          return;
        }
      }
      const result = await commands.compareBlindEnd();
      if (!aliveRef.current || token === null || compareTokenRef.current !== token) {
        return;
      }
      const deferredState = compareDeferredEndStateRef.current;
      compareBlindActionPendingRef.current = false;
      compareBlindEndingRef.current = false;
      compareDeferredEndStateRef.current = null;
      setCompare((prev) => ({
        ...prev,
        state:
          deferredState ??
          (prev.state ? { ...prev.state, blind: null, playing: false } : prev.state),
        blindResult: result,
        blindPending: false,
        blindRecordedTrial: null,
        commandError: null,
      }));
    } catch (caught: unknown) {
      if (!aliveRef.current || token === null || compareTokenRef.current !== token) {
        return;
      }
      const deferredState = compareDeferredEndStateRef.current;
      compareBlindActionPendingRef.current = false;
      compareBlindEndingRef.current = false;
      compareDeferredEndStateRef.current = null;
      setCompare((prev) => ({
        ...prev,
        state: deferredState ?? prev.state,
        blindPending: false,
        commandError: toCommandError(caught, "Could not end the blind test. Try again."),
      }));
    }
  }, []);

  const clearCompareBlindResult = useCallback(() => {
    compareBlindActionPendingRef.current = false;
    compareBlindEndingRef.current = false;
    compareDeferredEndStateRef.current = null;
    setCompare((prev) => ({
      ...prev,
      blindResult: null,
      blindPending: false,
      blindRecordedTrial: null,
      commandError: null,
    }));
  }, []);

  const reportRestoreStartError = useCallback((nextError: CommandError) => {
    if (aliveRef.current) {
      setRestoreStartError(nextError);
    }
  }, []);

  const clearRestoreStartError = useCallback(() => {
    if (aliveRef.current) {
      setRestoreStartError(null);
    }
  }, []);

  const refreshJobs = useCallback(async (): Promise<JobView[]> => {
    const seq = ++jobsSeqRef.current;
    try {
      const next = await commands.listJobs();
      if (aliveRef.current && seq === jobsSeqRef.current) {
        setJobs(next);
        setJobsLoaded(true);
        setJobsError(null);
      }
      return next;
    } catch (caught: unknown) {
      if (aliveRef.current && seq === jobsSeqRef.current) {
        setJobsError(
          toCommandError(caught, "Melomae could not read the queue. Try again."),
        );
      }
      throw caught;
    }
  }, []);

  const refreshTriage = useCallback(async (): Promise<TriageView[]> => {
    const seq = ++triageSeqRef.current;
    try {
      const next = await commands.listTriageItems();
      if (aliveRef.current && seq === triageSeqRef.current) {
        setTriageItems(next);
        setTriageLoaded(true);
        setTriageError(null);
      }
      return next;
    } catch (caught: unknown) {
      if (aliveRef.current && seq === triageSeqRef.current) {
        setTriageError(
          toCommandError(
            caught,
            "Melomae could not read the scanned files. Try again.",
          ),
        );
      }
      throw caught;
    }
  }, []);

  const markFinishedJob = useCallback(
    (jobId: number, inputPath?: string) => {
      if (finishedJobIdsRef.current.has(jobId)) {
        return;
      }
      if (inputPath !== undefined) {
        finishedJobIdsRef.current.add(jobId);
        untickFinishedPaths([inputPath]);
        return;
      }
      const job = jobsRef.current.find((entry) => entry.id === jobId);
      if (job) {
        finishedJobIdsRef.current.add(jobId);
        untickFinishedPaths([job.inputPath]);
        return;
      }
      if (pendingFinishedJobIdsRef.current.has(jobId)) {
        return;
      }
      pendingFinishedJobIdsRef.current.add(jobId);
      void refreshJobs()
        .then((list) => {
          pendingFinishedJobIdsRef.current.delete(jobId);
          if (!aliveRef.current || finishedJobIdsRef.current.has(jobId)) {
            return;
          }
          const found = list.find((entry) => entry.id === jobId);
          if (found) {
            finishedJobIdsRef.current.add(jobId);
            untickFinishedPaths([found.inputPath]);
          }
        })
        .catch(() => {
          pendingFinishedJobIdsRef.current.delete(jobId);
        });
    },
    [refreshJobs, untickFinishedPaths],
  );

  const reloadAppStateSnapshot = useCallback(
    async (
      reportLoadError = false,
      quiet = false,
    ): Promise<AppStateView | null> => {
      const request = appStateRequest.begin();
      const settingsWriteSeq = settingsWriteSeqRef.current;
      const cudaWriteSeq = cudaWriteSeqRef.current;
      const runClaimSeq = runClaimSeqRef.current;
      const acceptedRunStartsAtStart = { ...acceptedRunStartSeqRef.current };
      const merge = (
        prev: AppStateView | null,
        state: AppStateView,
      ): AppStateView => {
        if (prev === null) {
          return state;
        }
        const keepSettings = settingsWriteSeq !== settingsWriteSeqRef.current;
        const keepCuda = cudaWriteSeq !== cudaWriteSeqRef.current;
        const keepRun =
          runClaimSeq !== runClaimSeqRef.current &&
          prev.processStartId === state.processStartId;
        if (!keepSettings && !keepCuda && !keepRun) {
          return state;
        }
        let keptRun: Pick<AppStateView, "running" | "pendingJobs"> | null = null;
        if (keepRun) {
          const newerKinds = new Set<RunKind>();
          for (const kind of Object.keys(
            acceptedRunStartSeqRef.current,
          ) as RunKind[]) {
            const current = acceptedRunStartSeqRef.current[kind] ?? 0;
            const atStart = acceptedRunStartsAtStart[kind] ?? 0;
            if (current > atStart) {
              newerKinds.add(kind);
            }
          }
          const prevByKind = new Map(
            prev.running
              .filter((run) => newerKinds.has(run.kind))
              .map((run) => [run.kind, run]),
          );
          const running = state.running.map(
            (run) => prevByKind.get(run.kind) ?? run,
          );
          for (const [kind, run] of prevByKind) {
            if (!running.some((item) => item.kind === kind)) {
              running.push(run);
            }
          }
          keptRun = {
            running,
            pendingJobs: newerKinds.has("batch")
              ? prev.pendingJobs
              : state.pendingJobs,
          };
        }
        return {
          ...state,
          ...(keepSettings
            ? {
                settings: prev.settings,
                device: { ...state.device, configured: prev.settings.device },
              }
            : {}),
          ...(keepCuda ? { cuda: prev.cuda } : {}),
          ...(keptRun ?? {}),
        };
      };
      try {
        const state = await loadAppState();
        if (!aliveRef.current || !appStateRequest.isCurrent(request)) {
          return null;
        }
        if (appStateRetryTimerRef.current !== null) {
          window.clearTimeout(appStateRetryTimerRef.current);
          appStateRetryTimerRef.current = null;
        }
        setError(null);
        setAppStateError(null);
        const next = merge(appStateRef.current, state);
        appStateRef.current = next;
        setAppState((prev) => {
          const merged = merge(prev, state);
          appStateRef.current = merged;
          return merged;
        });
        setBridge((prev) => applySnapshot(prev, state.processStartId));
        return next;
      } catch (caught: unknown) {
        if (!aliveRef.current || !appStateRequest.isCurrent(request)) {
          return null;
        }
        const err = toCommandError(
          caught,
          reportLoadError
            ? "Melomae could not load. Try again."
            : "Melomae could not refresh its state. Try again.",
        );
        if (reportLoadError) {
          setAppStateError(err);
          setError(err);
        } else if (!quiet) {
          setAppStateError(err);
        } else if (appStateRetryTimerRef.current === null) {
          // A follow-up reload after a stored choice stays quiet. An
          // error that stood before stays as it was. Quiet reloads
          // repeat each second until one succeeds, so a stale
          // snapshot does not stand forever.
          appStateRetryTimerRef.current = window.setTimeout(() => {
            appStateRetryTimerRef.current = null;
            if (aliveRef.current) {
              void reloadAppStateSnapshotRef.current?.(false, true).catch(
                () => {},
              );
            }
          }, APP_STATE_RETRY_DELAY_MS);
        }
        throw err;
      }
    },
    [appStateRequest],
  );

  useEffect(() => {
    reloadAppStateSnapshotRef.current = reloadAppStateSnapshot;
  }, [reloadAppStateSnapshot]);

  const clearRun = useCallback((kind: RunKind, token?: symbol) => {
    const existing = activeRunsRef.current[kind];
    if (!existing) {
      return;
    }
    if (token !== undefined && existing.token !== token) {
      return;
    }
    existing.channel.onmessage = () => {};
    delete activeRunsRef.current[kind];
  }, []);

  const handleEnvelope = useCallback(
    (kind: RunKind, token: symbol, event: Envelope) => {
      if (!aliveRef.current) {
        return;
      }
      const current = activeRunsRef.current[kind];
      if (!current || current.token !== token) {
        return;
      }

      if (
        event.payload.kind === "batchProgress" &&
        (event.payload.event.stage === "done" ||
          event.payload.event.stage === "skipped") &&
        event.jobId != null
      ) {
        markFinishedJob(event.jobId);
      }

      pendingEnvelopesRef.current.push({
        event,
        receivedAtMs: Date.now(),
      });
      if (!isTerminalPayload(event)) {
        scheduleFlush();
        return;
      }

      // End events flush synchronously so a hidden window never drops completion.
      flushPendingEnvelopes();
      clearRun(kind, token);

      const payloadKind = event.payload.kind;
      if (payloadKind === "scanFinished") {
        void refreshTriage().catch(() => {});
        void reloadAppStateSnapshot().catch(() => {});
      } else if (payloadKind === "batchFinished") {
        if (event.payload.kind === "batchFinished") {
          for (const outcome of event.payload.report.outcomes) {
            if (outcome.result === "restored" || outcome.result === "skipped") {
              markFinishedJob(outcome.jobId, outcome.inputPath);
            }
          }
        }
        setHistoryVersion((v) => v + 1);
        void refreshJobs().catch(() => {});
        void reloadAppStateSnapshot().catch(() => {});
      } else if (payloadKind === "cudaFinished") {
        void reloadAppStateSnapshot().catch(() => {});
      } else if (payloadKind === "failed") {
        switch (event.runKind) {
          case "batch":
            void refreshJobs().catch(() => {});
            break;
          case "scan":
            void refreshTriage().catch(() => {});
            break;
          case "cuda":
          case "benchmark":
            break;
          default: {
            const unreachable: never = event.runKind;
            throw new Error(`Unknown run kind: ${String(unreachable)}`);
          }
        }
        void reloadAppStateSnapshot().catch(() => {});
      }
    },
    [
      clearRun,
      flushPendingEnvelopes,
      markFinishedJob,
      refreshJobs,
      refreshTriage,
      reloadAppStateSnapshot,
      scheduleFlush,
    ],
  );

  const startRun = useCallback(
    async <TAck extends { attemptId: number }>(
      kind: RunKind,
      invoke: (channel: Channel<Envelope>) => Promise<TAck>,
    ): Promise<TAck> => {
      const startSeq = ++runStartSeqRef.current;
      const token = Symbol(kind);
      let accepted = false;
      const buffered: Envelope[] = [];
      const channel = makeEventChannel((event) => {
        if (accepted) {
          handleEnvelope(kind, token, event);
        } else {
          buffered.push(event);
        }
      });

      try {
        const ack = await invoke(channel);
        // A newer start for this kind already owns the active channel.
        if (startSeq < (acceptedRunStartSeqRef.current[kind] ?? 0)) {
          channel.onmessage = () => {};
          buffered.length = 0;
          return ack;
        }
        acceptedRunStartSeqRef.current[kind] = startSeq;
        runClaimSeqRef.current += 1;
        setAppState((prev) => {
          if (prev === null) {
            return prev;
          }
          const next: AppStateView = {
            ...prev,
            running: [
              ...prev.running.filter((run) => run.kind !== kind),
              { kind, attemptId: ack.attemptId, lastSeq: 0 },
            ],
          };
          appStateRef.current = next;
          return next;
        });
        const existing = activeRunsRef.current[kind];
        if (existing) {
          existing.channel.onmessage = () => {};
        }
        accepted = true;
        activeRunsRef.current[kind] = {
          attemptId: ack.attemptId,
          token,
          channel,
        };
        for (const event of buffered) {
          handleEnvelope(kind, token, event);
        }
        return ack;
      } catch (caught: unknown) {
        // Keep any existing live run untouched when the new start is refused.
        channel.onmessage = () => {};
        buffered.length = 0;
        throw caught;
      }
    },
    [handleEnvelope],
  );

  const attachRun = useCallback(
    async (kind: RunKind): Promise<number | null> => {
      const existing = activeRunsRef.current[kind];
      if (existing) {
        if (existing.pendingAttach) {
          return existing.pendingAttach;
        }
        return existing.attemptId;
      }

      // The speed test runs through the setup client. It has no attach
      // command and no event stream to follow. Never attach to it. Its
      // snapshot entry stands until the run settles and the refresh in
      // runBenchmark clears it.
      if (kind === "benchmark") {
        return null;
      }

      const token = Symbol(kind);
      let accepted = false;
      const buffered: Envelope[] = [];
      const channel = makeEventChannel((event) => {
        if (accepted) {
          handleEnvelope(kind, token, event);
        } else {
          buffered.push(event);
        }
      });

      const request = ((): Promise<number | null> => {
        switch (kind) {
          case "scan":
            return commands.attachScan(channel);
          case "batch":
            return commands.attachBatch(channel);
          case "cuda":
            return commands.attachCudaDownload(channel);
          default: {
            const unreachable: never = kind;
            throw new Error(`Unknown run kind: ${String(unreachable)}`);
          }
        }
      })();

      const tracked = request
        .then((attemptId) => {
          const entry = activeRunsRef.current[kind];
          if (entry && entry.token === token) {
            if (attemptId === null) {
              clearRun(kind, token);
              buffered.length = 0;
              if (kind === "batch") {
                setHistoryVersion((v) => v + 1);
              }
              void refreshJobs().catch(() => {});
              void refreshTriage().catch(() => {});
              void reloadAppStateSnapshot().catch(() => {});
            } else {
              accepted = true;
              entry.attemptId = attemptId;
              entry.pendingAttach = undefined;
              for (const event of buffered) {
                handleEnvelope(kind, token, event);
              }
            }
          }
          return attemptId;
        })
        .catch((caught: unknown) => {
          clearRun(kind, token);
          buffered.length = 0;
          throw caught;
        });

      activeRunsRef.current[kind] = {
        attemptId: null,
        token,
        channel,
        pendingAttach: tracked,
      };
      return tracked;
    },
    [clearRun, handleEnvelope, refreshJobs, refreshTriage, reloadAppStateSnapshot],
  );

  const attachRunning = useCallback(
    async (running: RunningView[]): Promise<void> => {
      const kinds = new Set<RunKind>(running.map((item) => item.kind));
      for (const kind of kinds) {
        await attachRun(kind);
      }
    },
    [attachRun],
  );

  const loadSetup = useCallback(async (): Promise<void> => {
    const request = setupLoadRequest.begin();
    const setupWriteSeq = setupWriteSeqRef.current;
    try {
      const loaded = await getSetupClient().getSetup();
      if (
        aliveRef.current &&
        setupLoadRequest.isCurrent(request) &&
        setupWriteSeq === setupWriteSeqRef.current
      ) {
        setSetupError(null);
        setSetup(loaded);
        setSetupLoaded(true);
      }
    } catch (caught: unknown) {
      if (
        aliveRef.current &&
        setupLoadRequest.isCurrent(request) &&
        setupWriteSeq === setupWriteSeqRef.current
      ) {
        setSetupError(
          toCommandError(
            caught,
            "Melomae could not read setup progress. Try again.",
          ),
        );
      }
    }
  }, [getSetupClient, setupLoadRequest]);

  const refresh = useCallback(async (): Promise<void> => {
    try {
      const state = await reloadAppStateSnapshot(true);
      if (!aliveRef.current || state === null) {
        return;
      }
      void loadSetup();
      void refreshJobs().catch(() => {});
      void refreshTriage().catch(() => {});
      if (state.running.length > 0) {
        await attachRunning(state.running);
      }
    } catch {
      // reloadAppStateSnapshot reported the current failure.
    }
  }, [attachRunning, loadSetup, refreshJobs, refreshTriage, reloadAppStateSnapshot]);

  useEffect(() => {
    let active = true;
    const request = appStateRequest.begin();
    loadAppState()
      .then(async (state) => {
        if (!active || !appStateRequest.isCurrent(request)) {
          return;
        }
        setError(null);
        setAppStateError(null);
        setAppState(state);
        setBridge((prev) => applySnapshot(prev, state.processStartId));
        if (
          !hasAutoRoutedQueueRef.current &&
          parseRoute(window.location.hash) === null &&
          state.pendingJobs.length > 0 &&
          !state.running.some((item) => item.kind === "batch")
        ) {
          hasAutoRoutedQueueRef.current = true;
          shouldFocusHeading.current = true;
          setRoute("queue");
          window.location.hash = "#/queue";
        }
        void loadSetup();
        void refreshJobs().catch(() => {});
        void refreshTriage().catch(() => {});
        if (state.running.length > 0) {
          await attachRunning(state.running);
        }
      })
      .catch((caught: unknown) => {
        if (active && appStateRequest.isCurrent(request)) {
          const err = toCommandError(caught, "Melomae could not load. Try again.");
          setError(err);
          setAppStateError(err);
        }
      });
    return () => {
      active = false;
    };
  }, [appStateRequest, attachRunning, loadSetup, refreshJobs, refreshTriage]);

  const startScan = useCallback(
    (roots: string[]): Promise<ScanAck> =>
      startRun("scan", (channel) => commands.startScan(roots, channel)),
    [startRun],
  );

  const startBatch = useCallback(
    (items: BatchItemInput[]): Promise<BatchAck> =>
      startRun("batch", (channel) => commands.startBatch(items, channel)).then(
        (ack) => {
          void refreshJobs().catch(() => {});
          return ack;
        },
      ),
    [refreshJobs, startRun],
  );

  const startBatchAfterSave = useCallback(
    (items: BatchItemInput[]): Promise<BatchAck> => {
      if (pendingStartRef.current !== null) {
        return pendingStartRef.current;
      }
      setRestoreStartPending(true);
      setPendingStartItems(items);
      setFormatSaveError(null);
      const task = (async (): Promise<BatchAck> => {
        const loop = formatSaveLoopRef.current;
        if (loop !== null) {
          const saveError = await loop;
          if (saveError !== null) {
            throw saveError;
          }
        }
        return startBatch(items);
      })();
      pendingStartRef.current = task;
      const clearPending = () => {
        if (pendingStartRef.current === task) {
          pendingStartRef.current = null;
          setRestoreStartPending(false);
          setPendingStartItems(null);
        }
      };
      void task.then(clearPending, clearPending);
      return task;
    },
    [startBatch],
  );

  const resumeBatch = useCallback(
    (): Promise<BatchAck> =>
      startRun("batch", (channel) => commands.resumeBatch(channel)).then(
        (ack) => {
          void refreshJobs().catch(() => {});
          return ack;
        },
      ),
    [refreshJobs, startRun],
  );

  const retryJob = useCallback(
    (jobId: number): Promise<RetryAck> =>
      startRun("batch", (channel) => commands.retryJob(jobId, channel)).then(
        (ack) => {
          void refreshJobs().catch(() => {});
          return ack;
        },
      ),
    [refreshJobs, startRun],
  );

  const startCudaDownload = useCallback(
    (): Promise<CudaAck> =>
      startRun("cuda", async (channel) => {
        const pendingCancel = cancelCudaDownloadChainRef.current;
        if (pendingCancel !== null) {
          await pendingCancel;
        }
        return commands.startCudaDownload(channel);
      }),
    [startRun],
  );

  const cancelCudaDownload = useCallback(
    (): Promise<void> =>
      enqueueChain(cancelCudaDownloadChainRef, async () => {
        await commands.cancelCudaDownload();
      }),
    [],
  );

  const setCudaConsent = useCallback(
    (accepted: boolean): Promise<CudaView> => {
      const request = cudaConsentRequest.begin();
      // One chain runs the consent commands in issue order. The
      // server can then not land an older choice after a newer one.
      return enqueueChain(cudaConsentChainRef, async (): Promise<CudaView> => {
        let updated: CudaView;
        try {
          updated = await commands.setCudaConsent(accepted);
        } catch (caught) {
          if (aliveRef.current && cudaConsentRequest.isCurrent(request)) {
            // An older call may have landed on the server. Its answer
            // did not reach the page. Reload quietly once, so the page
            // shows the stored choice. The error still goes to the
            // caller of this call.
            await reloadAppStateSnapshot(false, true).catch(() => {});
          }
          throw caught;
        }
        if (aliveRef.current && cudaConsentRequest.isCurrent(request)) {
          cudaWriteSeqRef.current += 1;
          setAppState((prev) => {
            if (prev === null) {
              return prev;
            }
            const next: AppStateView = { ...prev, cuda: updated };
            appStateRef.current = next;
            return next;
          });
          // The server clears its probe cache on a consent change. The
          // returned view carries no device reading. Reload the snapshot
          // for gpuAvailable before this call returns. A failed reload
          // keeps the stored consent and raises no error here.
          await reloadAppStateSnapshot(false, true).catch(() => {});
        }
        return updated;
      });
    },
    [cudaConsentRequest, reloadAppStateSnapshot],
  );

  const restartApp = useCallback(async (): Promise<void> => {
    await commands.restartApp();
  }, []);

  const completeSetupStep = useCallback(
    (step: SetupStep): Promise<SetupView> => {
      const request = setupStepRequest.begin();
      // One chain runs the step commands in issue order. An older
      // answer can then not land on the page after a newer one.
      return enqueueChain(setupStepChainRef, async (): Promise<SetupView> => {
        let updated: SetupView;
        try {
          updated = await getSetupClient().completeSetupStep(step);
        } catch (caught) {
          if (aliveRef.current && setupStepRequest.isCurrent(request)) {
            // An older call may have landed on the server. Its answer
            // did not reach the page. Reload the stored steps once,
            // so the page shows them. The error still goes to the
            // caller of this call.
            await loadSetup();
          }
          throw caught;
        }
        if (aliveRef.current && setupStepRequest.isCurrent(request)) {
          setupWriteSeqRef.current += 1;
          setSetup(updated);
          setSetupLoaded(true);
        }
        return updated;
      });
    },
    [getSetupClient, loadSetup, setupStepRequest],
  );

  const runBenchmark = useCallback(
    (onStage: (stage: BenchmarkStage) => void): Promise<BenchmarkView> => {
      const start = async (): Promise<BenchmarkView> => {
        const pendingCancel = cancelBenchmarkChainRef.current;
        if (pendingCancel !== null) {
          await pendingCancel;
        }
        return getSetupClient().runBenchmark(onStage);
      };
      return start()
        // The speed test has no event stream. Its end, failure, and
        // cancellation all settle this promise. Refresh then, so a
        // snapshot taken during the test drops its entry.
        .finally(() => {
          void reloadAppStateSnapshot(false, true).catch(() => {});
        });
    },
    [getSetupClient, reloadAppStateSnapshot],
  );

  const cancelBenchmark = useCallback(
    (): Promise<void> =>
      enqueueChain(cancelBenchmarkChainRef, () =>
        getSetupClient().cancelBenchmark(),
      ),
    [getSetupClient],
  );

  const openLink = useCallback(
    (link: LinkId): Promise<void> => getSetupClient().openLink(link),
    [getSetupClient],
  );

  const openCudaAgreement = useCallback(
    (index: number): Promise<void> => getSetupClient().openCudaAgreement(index),
    [getSetupClient],
  );

  const openCudaLicenses = useCallback(
    (): Promise<void> => getSetupClient().openCudaLicenses(),
    [getSetupClient],
  );

  const attachScan = useCallback(() => attachRun("scan"), [attachRun]);
  const attachBatch = useCallback(() => attachRun("batch"), [attachRun]);
  const reattachBatch = useCallback((): Promise<number | null> => {
    const existing = activeRunsRef.current.batch;
    if (existing) {
      existing.channel.onmessage = () => {};
      delete activeRunsRef.current.batch;
    }
    return attachRun("batch");
  }, [attachRun]);
  const attachCudaDownload = useCallback(() => attachRun("cuda"), [attachRun]);

  const saveSettings = useCallback(
    (patch: SettingsPatch): Promise<SettingsView> => {
      const run = async (): Promise<SettingsView> => {
        const isFolderPatch = "outputFolder" in patch;
        if (isFolderPatch) {
          outputFolderSeqRef.current += 1;
          clearOutputFolderTimer();
        }
        const updated = await commands.setSettings(patch);
        if (aliveRef.current) {
          if ("outputFormat" in patch) {
            setRestoreStartError(null);
            setFormatSaveError(null);
          }
          if (isFolderPatch) {
            outputFolderSeqRef.current += 1;
            outputFolderInFlightRef.current = null;
            setOutputFolderError(null);
            setOutputFolderStatus(
              updated.outputFolder
                ? {
                    path: updated.outputFolder,
                    ok: true,
                    reason: null,
                    message: `Melomae can write in ${updated.outputFolder}.`,
                  }
                : null,
            );
          }
          const appliedFields = Object.keys(patch).filter(
            (field): field is SettingsPatchField =>
              Object.prototype.hasOwnProperty.call(
                SETTINGS_STORED_KEY_BY_FIELD,
                field,
              ),
          );
          settingsWriteSeqRef.current += 1;
          setAppState((prev) => {
            if (prev === null) {
              return prev;
            }
            // Each answer carries a full snapshot. Apply only the fields this
            // write changed, so a parallel write to another field keeps the
            // newer value it already put on the screen.
            const nextSettings: SettingsView = { ...prev.settings };
            const appliedStoredKeys = new Set<string>();
            for (const field of appliedFields) {
              appliedStoredKeys.add(SETTINGS_STORED_KEY_BY_FIELD[field]);
              copySettingsField(nextSettings, updated, field);
            }
            const nextInvalidKeys = prev.settings.invalidKeys.filter(
              (key) => !appliedStoredKeys.has(key),
            );
            for (const key of updated.invalidKeys) {
              if (appliedStoredKeys.has(key) && !nextInvalidKeys.includes(key)) {
                nextInvalidKeys.push(key);
              }
            }
            nextSettings.invalidKeys = nextInvalidKeys;
            const next: AppStateView = {
              ...prev,
              settings: nextSettings,
              device:
                "device" in patch
                  ? { ...prev.device, configured: nextSettings.device }
                  : prev.device,
            };
            appStateRef.current = next;
            return next;
          });
        }
        if (aliveRef.current && "device" in patch) {
          // A device change alters the server gpuAvailable reading.
          // The saved view carries no device reading. Reload the
          // snapshot for it. A failed reload keeps the saved settings.
          await reloadAppStateSnapshot(false, true).catch(() => {});
        }
        return updated;
      };
      const patchFields = Object.keys(patch);
      const chains = saveSettingsChainsRef.current;
      const previous = patchFields.map((field) => chains.get(field));
      const result = Promise.all(previous).then(run);
      const settled = result.catch(() => undefined);
      for (const field of patchFields) {
        chains.set(field, settled);
      }
      return result;
    },
    [clearOutputFolderTimer, reloadAppStateSnapshot],
  );

  const saveOutputFormat = useCallback(
    (format: OutputFormatView): Promise<CommandError | null> => {
      pendingFormatChoiceRef.current = format;
      setPendingOutputFormat(format);
      setFormatSaveError(null);
      if (formatSaveLoopRef.current !== null) {
        return formatSaveLoopRef.current;
      }
      setSavingOutputFormat(true);
      const loop = (async (): Promise<CommandError | null> => {
        let failedError: CommandError | null = null;
        try {
          while (pendingFormatChoiceRef.current !== null) {
            const nextFormat = pendingFormatChoiceRef.current;
            pendingFormatChoiceRef.current = null;
            failedError = null;
            try {
              await saveSettings({ outputFormat: nextFormat });
              if (pendingFormatChoiceRef.current === null) {
                setPendingOutputFormat(null);
              }
            } catch (caught: unknown) {
              if (pendingFormatChoiceRef.current === null) {
                failedError = toCommandError(
                  caught,
                  "Melomae could not save the output format. Try again.",
                );
                setPendingOutputFormat(null);
                if (pendingStartRef.current === null) {
                  setFormatSaveError(failedError);
                }
              }
            }
          }
          return failedError;
        } finally {
          setSavingOutputFormat(false);
          formatSaveLoopRef.current = null;
        }
      })();
      formatSaveLoopRef.current = loop;
      return loop;
    },
    [saveSettings],
  );

  const value = useMemo<AppContextValue>(
    () => ({
      route,
      navigate,
      appState,
      error,
      appStateError,
      bridge,
      jobs,
      jobsLoaded,
      jobsError,
      triageItems,
      triageLoaded,
      triageError,
      restoreStartError,
      reportRestoreStartError,
      clearRestoreStartError,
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
      setRestoreEnabledChoice: setRestoreEnabledChoiceValue,
      startBatchAfterSave,
      queueTracking,
      outputFolderStatus,
      outputFolderError,
      outputFolderCheckVisible,
      checkOutputFolderStatus,
      reportOutputFolderError,
      clearOutputFolderError,
      historyVersion,
      refresh,
      refreshJobs,
      refreshTriage,
      saveSettings,
      startScan,
      attachScan,
      startBatch,
      resumeBatch,
      retryJob,
      attachBatch,
      reattachBatch,
      startCudaDownload,
      cancelCudaDownload,
      attachCudaDownload,
      setCudaConsent,
      restartApp,
      setup,
      setupLoaded,
      setupError,
      retrySetup: loadSetup,
      completeSetupStep,
      runBenchmark,
      cancelBenchmark,
      openLink,
      openCudaAgreement,
      openCudaLicenses,
      openCompare,
      compare,
      pendingCompareOpener,
      consumeCompareOpener,
      closeCompareAndBack,
      retryCompare,
      comparePlay,
      comparePause,
      compareSeekTo,
      compareSeekBy,
      compareSelectVersion,
      compareSetVolumeMatching,
      compareBlindStart,
      compareBlindSelect,
      compareBlindAnswer,
      compareBlindEnd,
      clearCompareBlindResult,
    }),
    [
      route,
      navigate,
      appState,
      error,
      appStateError,
      bridge,
      jobs,
      jobsLoaded,
      jobsError,
      triageItems,
      triageLoaded,
      triageError,
      restoreStartError,
      reportRestoreStartError,
      clearRestoreStartError,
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
      setRestoreEnabledChoiceValue,
      startBatchAfterSave,
      queueTracking,
      outputFolderStatus,
      outputFolderError,
      outputFolderCheckVisible,
      checkOutputFolderStatus,
      reportOutputFolderError,
      clearOutputFolderError,
      historyVersion,
      refresh,
      refreshJobs,
      refreshTriage,
      saveSettings,
      startScan,
      attachScan,
      startBatch,
      resumeBatch,
      retryJob,
      attachBatch,
      reattachBatch,
      startCudaDownload,
      cancelCudaDownload,
      attachCudaDownload,
      setCudaConsent,
      restartApp,
      setup,
      setupLoaded,
      setupError,
      loadSetup,
      completeSetupStep,
      runBenchmark,
      cancelBenchmark,
      openLink,
      openCudaAgreement,
      openCudaLicenses,
      openCompare,
      compare,
      pendingCompareOpener,
      consumeCompareOpener,
      closeCompareAndBack,
      retryCompare,
      comparePlay,
      comparePause,
      compareSeekTo,
      compareSeekBy,
      compareSelectVersion,
      compareSetVolumeMatching,
      compareBlindStart,
      compareBlindSelect,
      compareBlindAnswer,
      compareBlindEnd,
      clearCompareBlindResult,
    ],
  );

  return (
    <AppStateContext.Provider value={value}>{children}</AppStateContext.Provider>
  );
}

// eslint-disable-next-line react-refresh/only-export-components
export function useApp(): AppContextValue {
  const ctx = useContext(AppStateContext);
  if (ctx === null) {
    throw new Error("useApp must be used inside AppStateProvider.");
  }
  return ctx;
}
