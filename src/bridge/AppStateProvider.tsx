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
  Envelope,
  JobView,
  RetryAck,
  RunKind,
  RunningView,
  ScanAck,
  SettingsPatch,
  SettingsView,
  TriageView,
} from "../bindings";
import { commands, loadAppState, makeEventChannel } from "./client";
import {
  applyEnvelope,
  applySnapshot,
  createBridgeState,
  type BridgeState,
} from "./reducer";
import type { RouteId } from "../components/AppShell";

const ROUTE_LABELS: Record<RouteId, string> = {
  restore: "Restore",
  queue: "Queue",
  history: "History",
  settings: "Settings",
};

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

function toCommandError(caught: unknown, fallbackMessage: string): CommandError {
  if (isCommandError(caught)) {
    return caught;
  }
  return {
    code: "internal",
    message: fallbackMessage,
    detail: String(caught),
  };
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

function parseRoute(hash: string): RouteId | null {
  const raw = hash.replace(/^#\/?/, "").toLowerCase();
  if (
    raw === "restore" ||
    raw === "queue" ||
    raw === "history" ||
    raw === "settings"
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
  startCudaDownload: () => Promise<CudaAck>;
  attachCudaDownload: () => Promise<number | null>;
}

const AppStateContext = createContext<AppContextValue | null>(null);

export function AppStateProvider({ children }: { children: ReactNode }) {
  const [route, setRoute] = useState<RouteId>(
    () => parseRoute(window.location.hash) ?? "restore",
  );
  const [appState, setAppState] = useState<AppStateView | null>(null);
  const [error, setError] = useState<CommandError | null>(null);
  const [appStateError, setAppStateError] = useState<CommandError | null>(null);
  const [bridge, setBridge] = useState<BridgeState>(createBridgeState);
  const [jobs, setJobs] = useState<JobView[]>([]);
  const [jobsLoaded, setJobsLoaded] = useState(false);
  const [jobsError, setJobsError] = useState<CommandError | null>(null);
  const [triageItems, setTriageItems] = useState<TriageView[]>([]);
  const [triageLoaded, setTriageLoaded] = useState(false);
  const [triageError, setTriageError] = useState<CommandError | null>(null);
  const [historyVersion, setHistoryVersion] = useState(0);

  const aliveRef = useRef(true);
  const shouldFocusHeading = useRef(false);
  const activeRunsRef = useRef<Partial<Record<RunKind, ActiveRun>>>({});
  const pendingEnvelopesRef = useRef<Envelope[]>([]);
  const rafIdRef = useRef<number | null>(null);
  const jobsSeqRef = useRef(0);
  const triageSeqRef = useRef(0);
  const appStateSeqRef = useRef(0);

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

  const refresh = useCallback(async (): Promise<void> => {
    setError(null);
    try {
      const state = await reloadAppStateSnapshot();
      if (!aliveRef.current) {
        return;
      }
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
  }, [attachRunning, refreshJobs, refreshTriage, reloadAppStateSnapshot]);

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
  }, [attachRunning, refreshJobs, refreshTriage]);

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

  const attachScan = useCallback(() => attachRun("scan"), [attachRun]);
  const attachBatch = useCallback(() => attachRun("batch"), [attachRun]);
  const attachCudaDownload = useCallback(() => attachRun("cuda"), [attachRun]);

  const saveSettings = useCallback(
    async (patch: SettingsPatch): Promise<SettingsView> => {
      if (
        typeof patch.outputFolder === "string" &&
        patch.outputFolder.length > 0
      ) {
        await commands.validateOutputFolder(patch.outputFolder);
      }
      const updated = await commands.setSettings(patch);
      if (aliveRef.current) {
        setAppState((prev) =>
          prev === null
            ? prev
            : {
                ...prev,
                settings: updated,
                device: { ...prev.device, configured: updated.device },
              },
        );
      }
      return updated;
    },
    [],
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
      startCudaDownload,
      attachCudaDownload,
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
      startCudaDownload,
      attachCudaDownload,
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
