import {
  createContext,
  useCallback,
  useContext,
  useEffect,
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
  CudaAck,
  CudaView,
  Envelope,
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
import { commands, loadAppState, makeEventChannel } from "./client";
import { toCommandError } from "./errors";
import { outputFolderViewToError } from "../components/outputFolder";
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

const ROUTE_LABELS: Record<RouteId, string> = {
  restore: "Restore",
  queue: "Queue",
  history: "History",
  settings: "Settings",
  "nvidia-setup": "NVIDIA GPU setup",
  about: "About",
};

function isTerminalPayload(event: Envelope): boolean {
  const kind = event.payload.kind;
  return (
    kind === "scanFinished" ||
    kind === "batchFinished" ||
    kind === "cudaFinished" ||
    kind === "failed"
  );
}

function parseRoute(hash: string): RouteId | null {
  const raw = hash.replace(/^#\/?/, "").toLowerCase();
  if (
    raw === "restore" ||
    raw === "queue" ||
    raw === "history" ||
    raw === "settings" ||
    raw === "nvidia-setup" ||
    raw === "about"
  ) {
    return raw;
  }
  return null;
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
  startBatchAfterSave: (items: BatchItemInput[]) => Promise<BatchAck>;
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
  const pendingFormatChoiceRef = useRef<OutputFormatView | null>(null);
  const formatSaveLoopRef = useRef<Promise<CommandError | null> | null>(null);
  const pendingStartRef = useRef<Promise<BatchAck> | null>(null);
  const saveSettingsChainRef = useRef<Promise<unknown>>(Promise.resolve());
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
  const pendingEnvelopesRef = useRef<Envelope[]>([]);
  const rafIdRef = useRef<number | null>(null);
  const jobsSeqRef = useRef(0);
  const triageSeqRef = useRef(0);
  const appStateSeqRef = useRef(0);
  const hasAutoRoutedQueueRef = useRef(false);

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
      setBridge((prev) => queued.reduce(applyEnvelope, prev));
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

  useEffect(() => {
    const onHashChange = () => {
      const parsed = parseRoute(window.location.hash);
      if (parsed !== null) {
        shouldFocusHeading.current = true;
        setRoute(parsed);
      }
    };
    window.addEventListener("hashchange", onHashChange);
    return () => window.removeEventListener("hashchange", onHashChange);
  }, []);

  useEffect(() => {
    document.title = `${ROUTE_LABELS[route]} - Melomae`;
    if (shouldFocusHeading.current) {
      shouldFocusHeading.current = false;
      document.getElementById(`heading-${route}`)?.focus();
    }
  }, [route]);

  const navigate = useCallback((next: RouteId) => {
    shouldFocusHeading.current = true;
    setRoute(next);
    window.location.hash = `#/${next}`;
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

  const reloadAppStateSnapshot = useCallback(async (): Promise<AppStateView> => {
    const seq = ++appStateSeqRef.current;
    try {
      const state = await loadAppState();
      if (aliveRef.current && seq === appStateSeqRef.current) {
        setError(null);
        setAppStateError(null);
        setAppState(state);
        setBridge((prev) => applySnapshot(prev, state.processStartId));
      }
      return state;
    } catch (caught: unknown) {
      if (aliveRef.current && seq === appStateSeqRef.current) {
        setAppStateError(
          toCommandError(
            caught,
            "Melomae could not refresh its state. Try again.",
          ),
        );
      }
      throw caught;
    }
  }, []);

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

      pendingEnvelopesRef.current.push(event);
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
        setHistoryVersion((v) => v + 1);
        void refreshJobs().catch(() => {});
        void reloadAppStateSnapshot().catch(() => {});
      } else if (payloadKind === "cudaFinished") {
        void reloadAppStateSnapshot().catch(() => {});
      } else if (payloadKind === "failed") {
        if (event.runKind === "batch") {
          void refreshJobs().catch(() => {});
        } else if (event.runKind === "scan") {
          void refreshTriage().catch(() => {});
        }
        void reloadAppStateSnapshot().catch(() => {});
      }
    },
    [
      clearRun,
      flushPendingEnvelopes,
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

      const request =
        kind === "scan"
          ? commands.attachScan(channel)
          : kind === "batch"
            ? commands.attachBatch(channel)
            : commands.attachCudaDownload(channel);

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
    try {
      const loaded = await getSetupClient().getSetup();
      if (aliveRef.current) {
        setSetupError(null);
        setSetup(loaded);
        setSetupLoaded(true);
      }
    } catch (caught: unknown) {
      if (aliveRef.current) {
        setSetupError(
          toCommandError(
            caught,
            "Melomae could not read setup progress. Try again.",
          ),
        );
      }
    }
  }, [getSetupClient]);

  const refresh = useCallback(async (): Promise<void> => {
    setError(null);
    try {
      const state = await reloadAppStateSnapshot();
      if (!aliveRef.current) {
        return;
      }
      void loadSetup();
      void refreshJobs().catch(() => {});
      void refreshTriage().catch(() => {});
      if (state.running.length > 0) {
        await attachRunning(state.running);
      }
    } catch (caught: unknown) {
      if (aliveRef.current) {
        const err = toCommandError(caught, "Melomae could not load. Try again.");
        setError(err);
        setAppStateError(err);
      }
    }
  }, [attachRunning, loadSetup, refreshJobs, refreshTriage, reloadAppStateSnapshot]);

  useEffect(() => {
    let active = true;
    const seq = ++appStateSeqRef.current;
    loadAppState()
      .then(async (state) => {
        if (!active || seq !== appStateSeqRef.current) {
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
        if (active && seq === appStateSeqRef.current) {
          const err = toCommandError(caught, "Melomae could not load. Try again.");
          setError(err);
          setAppStateError(err);
        }
      });
    return () => {
      active = false;
    };
  }, [attachRunning, loadSetup, refreshJobs, refreshTriage]);

  const startScan = useCallback(
    (roots: string[]): Promise<ScanAck> =>
      startRun("scan", (channel) => commands.startScan(roots, channel)),
    [startRun],
  );

  const startBatch = useCallback(
    (items: BatchItemInput[]): Promise<BatchAck> =>
      startRun("batch", (channel) => commands.startBatch(items, channel)),
    [startRun],
  );

  const startBatchAfterSave = useCallback(
    (items: BatchItemInput[]): Promise<BatchAck> => {
      if (pendingStartRef.current !== null) {
        return pendingStartRef.current;
      }
      setRestoreStartPending(true);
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
        }
      };
      void task.then(clearPending, clearPending);
      return task;
    },
    [startBatch],
  );

  const resumeBatch = useCallback(
    (): Promise<BatchAck> =>
      startRun("batch", (channel) => commands.resumeBatch(channel)),
    [startRun],
  );

  const retryJob = useCallback(
    (jobId: number): Promise<RetryAck> =>
      startRun("batch", (channel) => commands.retryJob(jobId, channel)),
    [startRun],
  );

  const startCudaDownload = useCallback(
    (): Promise<CudaAck> =>
      startRun("cuda", (channel) => commands.startCudaDownload(channel)),
    [startRun],
  );

  const cancelCudaDownload = useCallback(async (): Promise<void> => {
    await commands.cancelCudaDownload();
  }, []);

  const setCudaConsent = useCallback(
    async (accepted: boolean): Promise<CudaView> => {
      const updated = await commands.setCudaConsent(accepted);
      if (aliveRef.current) {
        setAppState((prev) =>
          prev === null ? prev : { ...prev, cuda: updated },
        );
      }
      return updated;
    },
    [],
  );

  const completeSetupStep = useCallback(
    async (step: SetupStep): Promise<SetupView> => {
      const updated = await getSetupClient().completeSetupStep(step);
      if (aliveRef.current) {
        setSetup(updated);
        setSetupLoaded(true);
      }
      return updated;
    },
    [getSetupClient],
  );

  const runBenchmark = useCallback(
    (onStage: (stage: BenchmarkStage) => void): Promise<BenchmarkView> =>
      getSetupClient().runBenchmark(onStage),
    [getSetupClient],
  );

  const cancelBenchmark = useCallback(
    (): Promise<void> => getSetupClient().cancelBenchmark(),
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
          }
          if (isFolderPatch) {
            outputFolderSeqRef.current += 1;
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
          setAppState((prev) => {
            const next =
              prev === null
                ? prev
                : {
                    ...prev,
                    settings: updated,
                    device: { ...prev.device, configured: updated.device },
                  };
            appStateRef.current = next;
            return next;
          });
        }
        return updated;
      };
      const result = saveSettingsChainRef.current
        .catch(() => undefined)
        .then(run);
      saveSettingsChainRef.current = result.catch(() => undefined);
      return result;
    },
    [clearOutputFolderTimer],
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
                  "Melomae could not save the output format.",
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
      startBatchAfterSave,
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
      startBatchAfterSave,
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
