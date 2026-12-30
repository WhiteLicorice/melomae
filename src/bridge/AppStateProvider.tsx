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
    "detail" in value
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
  bridge: BridgeState;
  jobs: JobView[];
  triageItems: TriageView[];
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
  const [bridge, setBridge] = useState<BridgeState>(createBridgeState);
  const [jobs, setJobs] = useState<JobView[]>([]);
  const [triageItems, setTriageItems] = useState<TriageView[]>([]);
  const [historyVersion, setHistoryVersion] = useState(0);

  const aliveRef = useRef(true);
  const shouldFocusHeading = useRef(false);
  const activeRunsRef = useRef<Partial<Record<RunKind, ActiveRun>>>({});

  useEffect(() => {
    aliveRef.current = true;
    const runs = activeRunsRef.current;
    return () => {
      aliveRef.current = false;
      for (const kind of Object.keys(runs) as RunKind[]) {
        const entry = runs[kind];
        if (entry) {
          entry.channel.onmessage = () => {};
          delete runs[kind];
        }
      }
    };
  }, []);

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
    const next = await commands.listJobs();
    if (aliveRef.current) {
      setJobs(next);
    }
    return next;
  }, []);

  const refreshTriage = useCallback(async (): Promise<TriageView[]> => {
    const next = await commands.listTriageItems();
    if (aliveRef.current) {
      setTriageItems(next);
    }
    return next;
  }, []);

  const reloadAppStateSnapshot = useCallback(async (): Promise<AppStateView> => {
    const state = await loadAppState();
    if (aliveRef.current) {
      setError(null);
      setAppState(state);
      setBridge((prev) => applySnapshot(prev, state.processStartId));
    }
    return state;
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
      setBridge((prev) => applyEnvelope(prev, event));

      const payloadKind = event.payload.kind;
      if (payloadKind === "scanFinished") {
        clearRun("scan", token);
        void refreshTriage().catch(() => {});
        void reloadAppStateSnapshot().catch(() => {});
      } else if (payloadKind === "batchFinished") {
        clearRun("batch", token);
        setHistoryVersion((v) => v + 1);
        void refreshJobs().catch(() => {});
        void reloadAppStateSnapshot().catch(() => {});
      } else if (payloadKind === "cudaFinished") {
        clearRun("cuda", token);
        void reloadAppStateSnapshot().catch(() => {});
      } else if (payloadKind === "failed") {
        clearRun(event.runKind, token);
        if (event.runKind === "batch") {
          void refreshJobs().catch(() => {});
        } else if (event.runKind === "scan") {
          void refreshTriage().catch(() => {});
        }
        void reloadAppStateSnapshot().catch(() => {});
      }
    },
    [clearRun, refreshJobs, refreshTriage, reloadAppStateSnapshot],
  );

  const openRunChannel = useCallback(
    (kind: RunKind): { token: symbol; channel: Channel<Envelope> } => {
      const existing = activeRunsRef.current[kind];
      if (existing) {
        existing.channel.onmessage = () => {};
      }
      const token = Symbol(kind);
      const channel = makeEventChannel((event) => {
        handleEnvelope(kind, token, event);
      });
      activeRunsRef.current[kind] = { attemptId: null, token, channel };
      return { token, channel };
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

      const { token, channel } = openRunChannel(kind);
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
            } else {
              entry.attemptId = attemptId;
              entry.pendingAttach = undefined;
            }
          }
          return attemptId;
        })
        .catch((caught: unknown) => {
          clearRun(kind, token);
          throw caught;
        });

      const entry = activeRunsRef.current[kind];
      if (entry && entry.token === token) {
        entry.pendingAttach = tracked;
      }
      return tracked;
    },
    [clearRun, openRunChannel],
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
      if (aliveRef.current && state.running.length > 0) {
        await attachRunning(state.running);
      }
    } catch (caught: unknown) {
      if (aliveRef.current && isCommandError(caught)) {
        setError(caught);
      }
    }
  }, [attachRunning, reloadAppStateSnapshot]);

  useEffect(() => {
    let active = true;
    loadAppState()
      .then(async (state) => {
        if (!active) {
          return;
        }
        setError(null);
        setAppState(state);
        setBridge((prev) => applySnapshot(prev, state.processStartId));
        if (state.running.length > 0) {
          await attachRunning(state.running);
        }
      })
      .catch((caught: unknown) => {
        if (active && isCommandError(caught)) {
          setError(caught);
        }
      });
    return () => {
      active = false;
    };
  }, [attachRunning]);

  const startScan = useCallback(
    async (roots: string[]): Promise<ScanAck> => {
      const { token, channel } = openRunChannel("scan");
      try {
        const ack = await commands.startScan(roots, channel);
        const entry = activeRunsRef.current.scan;
        if (entry && entry.token === token) {
          entry.attemptId = ack.attemptId;
        }
        return ack;
      } catch (caught: unknown) {
        clearRun("scan", token);
        throw caught;
      }
    },
    [clearRun, openRunChannel],
  );

  const startBatch = useCallback(
    async (items: BatchItemInput[]): Promise<BatchAck> => {
      const { token, channel } = openRunChannel("batch");
      try {
        const ack = await commands.startBatch(items, channel);
        const entry = activeRunsRef.current.batch;
        if (entry && entry.token === token) {
          entry.attemptId = ack.attemptId;
        }
        return ack;
      } catch (caught: unknown) {
        clearRun("batch", token);
        throw caught;
      }
    },
    [clearRun, openRunChannel],
  );

  const resumeBatch = useCallback(async (): Promise<BatchAck> => {
    const { token, channel } = openRunChannel("batch");
    try {
      const ack = await commands.resumeBatch(channel);
      const entry = activeRunsRef.current.batch;
      if (entry && entry.token === token) {
        entry.attemptId = ack.attemptId;
      }
      return ack;
    } catch (caught: unknown) {
      clearRun("batch", token);
      throw caught;
    }
  }, [clearRun, openRunChannel]);

  const retryJob = useCallback(
    async (jobId: number): Promise<RetryAck> => {
      const { token, channel } = openRunChannel("batch");
      try {
        const ack = await commands.retryJob(jobId, channel);
        const entry = activeRunsRef.current.batch;
        if (entry && entry.token === token) {
          entry.attemptId = ack.attemptId;
        }
        return ack;
      } catch (caught: unknown) {
        clearRun("batch", token);
        throw caught;
      }
    },
    [clearRun, openRunChannel],
  );

  const startCudaDownload = useCallback(async (): Promise<CudaAck> => {
    const { token, channel } = openRunChannel("cuda");
    try {
      const ack = await commands.startCudaDownload(channel);
      const entry = activeRunsRef.current.cuda;
      if (entry && entry.token === token) {
        entry.attemptId = ack.attemptId;
      }
      return ack;
    } catch (caught: unknown) {
      clearRun("cuda", token);
      throw caught;
    }
  }, [clearRun, openRunChannel]);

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
      bridge,
      jobs,
      triageItems,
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
      bridge,
      jobs,
      triageItems,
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
