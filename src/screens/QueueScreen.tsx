import { useCallback, useEffect, useMemo, useRef, useState, type KeyboardEvent } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";

import type { CommandError, JobOutcomeView, TriageView } from "../bindings";
import { useApp } from "../bridge/AppStateProvider";
import { commands } from "../bridge/client";
import { toCommandError } from "../bridge/errors";
import { ConfirmDialog } from "../components/ConfirmDialog";
import { ErrorAlert } from "../components/ErrorAlert";
import { ListErrorAlert } from "../components/ListErrorAlert";
import { restoreFocus } from "../components/focus";
import { ActiveJobCard } from "./queue/ActiveJobCard";
import { QueueJobRow } from "./queue/QueueJobRow";
import {
  STALL_TIMEOUT_MS,
  deriveQueueItems,
  friendlyLocationError,
  smoothEtaEndMs,
  type EtaRecord,
  type QueueBucket,
  type QueueCounts,
} from "./queue/queueModel";
import "./QueueScreen.css";

interface FilterChipSpec {
  bucket: QueueBucket;
  label: string;
  shape: string;
  countKey: keyof QueueCounts;
}

interface LocationErrorView {
  message: string;
  detail: string;
}

const FILTER_CHIPS: ReadonlyArray<FilterChipSpec> = [
  { bucket: "active", label: "Active", shape: "◉", countKey: "active" },
  { bucket: "waiting", label: "Waiting", shape: "○", countKey: "waiting" },
  { bucket: "done", label: "Done", shape: "●", countKey: "done" },
  { bucket: "failed", label: "Failed", shape: "✕", countKey: "failed" },
  { bucket: "cancelled", label: "Cancelled", shape: "⊘", countKey: "cancelled" },
];

export function QueueScreen() {
  const {
    appState,
    bridge,
    jobs,
    jobsLoaded,
    jobsError,
    triageItems,
    triageError,
    navigate,
    refresh,
    refreshJobs,
    refreshTriage,
    resumeBatch,
    retryJob,
    reattachBatch,
  } = useApp();

  const [filter, setFilter] = useState<QueueBucket | null>(null);
  const [confirmCancelAll, setConfirmCancelAll] = useState(false);
  const [bannerError, setBannerError] = useState<CommandError | null>(null);
  const [locationErrors, setLocationErrors] = useState<Record<number, LocationErrorView>>({});
  const [announcement, setAnnouncement] = useState("");
  const [stalledJobIds, setStalledJobIds] = useState<Set<number>>(() => new Set());
  const [focusedJobId, setFocusedJobId] = useState<number | null>(null);
  const [busyJobIds, setBusyJobIds] = useState<Set<number>>(() => new Set());
  const [cancellingAll, setCancellingAll] = useState(false);
  const [continuePending, setContinuePending] = useState(false);
  const [continueStarted, setContinueStarted] = useState(false);
  const [outcomesVersion, setOutcomesVersion] = useState(0);
  const [clockMs, setClockMs] = useState(() => Date.now());

  const etaByJobRef = useRef<Map<number, EtaRecord>>(new Map());
  const maxPercentByJobRef = useRef<Map<number, number>>(new Map());
  const maxPercentAttemptRef = useRef<Map<number, number>>(new Map());
  const outcomesByJobRef = useRef<Map<number, JobOutcomeView>>(new Map());
  const lastFinishedKeyRef = useRef<string | null>(null);
  const lastEventAtRef = useRef<Map<number, number>>(new Map());
  const lastSeqSeenRef = useRef<Map<string, { attemptId: number; seq: number }>>(new Map());
  const refreshedMissingJobsRef = useRef<Set<string>>(new Set());
  const lastStageAnnouncedRef = useRef<Map<number, string>>(new Map());
  const busyJobIdsRef = useRef<Set<number>>(new Set());
  const cancellingAllRef = useRef(false);
  const continuePendingRef = useRef(false);
  const observedBatchRunningRef = useRef(false);
  const continueAttemptIdRef = useRef<number | null>(null);

  const [scrollEl, setScrollEl] = useState<HTMLDivElement | null>(null);
  const emptyActionRef = useRef<HTMLButtonElement | null>(null);
  const chipGroupRef = useRef<HTMLDivElement | null>(null);
  const pendingFocusJobRef = useRef<number | "empty" | null>(null);
  const pendingFallbackJobRef = useRef<number | null>(null);
  const pendingRowFocusIdRef = useRef<number | null>(null);
  const pendingChipResetFocusRef = useRef(false);
  const prevListIdsRef = useRef<Set<number>>(new Set());

  useEffect(() => {
    void refreshJobs().catch(() => {});
    void refreshTriage().catch(() => {});
  }, [refreshJobs, refreshTriage]);

  const batchRunning =
    appState?.running.some((entry) => entry.kind === "batch") ?? false;

  // Clear continueStarted once a running batch finishes cleanly, or when the
  // batch ends before any app-state snapshot showed it running (F17).
  useEffect(() => {
    if (batchRunning) {
      observedBatchRunningRef.current = true;
      return;
    }
    const batchSummary = bridge.streams["batch:null"];
    const summaryKind = batchSummary?.latest?.payload.kind;
    const endedForAttempt =
      continueStarted &&
      continueAttemptIdRef.current !== null &&
      batchSummary?.attemptId === continueAttemptIdRef.current &&
      (summaryKind === "batchFinished" || summaryKind === "failed");
    if (observedBatchRunningRef.current || endedForAttempt) {
      observedBatchRunningRef.current = false;
      continueAttemptIdRef.current = null;
      setContinueStarted(false);
    }
  }, [batchRunning, continueStarted, bridge.streams]);

  // Capture smoothed ETAs, monotonic whole-file progress highs, accumulated
  // batch outcomes across attempts (F3), and event timestamps.
  useEffect(() => {
    const now = Date.now();

    const batchSummary = bridge.streams["batch:null"];
    const finished = batchSummary?.latest?.payload;
    if (batchSummary && finished?.kind === "batchFinished") {
      const finishedKey = `${batchSummary.attemptId}:${batchSummary.lastSeq}`;
      if (lastFinishedKeyRef.current !== finishedKey) {
        lastFinishedKeyRef.current = finishedKey;
        let changed = false;
        for (const outcome of finished.report.outcomes) {
          outcomesByJobRef.current.set(outcome.jobId, outcome);
          changed = true;
        }
        if (changed) {
          setOutcomesVersion((v) => v + 1);
        }
      }
    }

    for (const [key, stream] of Object.entries(bridge.streams)) {
      if (!key.startsWith("batch:")) {
        continue;
      }
      const prevSeen = lastSeqSeenRef.current.get(key);
      if (
        prevSeen &&
        prevSeen.attemptId === stream.attemptId &&
        prevSeen.seq >= stream.lastSeq
      ) {
        continue;
      }
      lastSeqSeenRef.current.set(key, {
        attemptId: stream.attemptId,
        seq: stream.lastSeq,
      });

      const payload = stream.latest?.payload;
      if (payload?.kind === "batchProgress" && stream.jobId !== null) {
        const jobId = stream.jobId;
        lastEventAtRef.current.set(jobId, now);
        const event = payload.event;

        // Track whole-file monotonic progress high per attempt.
        const prevAttempt = maxPercentAttemptRef.current.get(jobId);
        if (prevAttempt !== stream.attemptId) {
          maxPercentAttemptRef.current.set(jobId, stream.attemptId);
          maxPercentByJobRef.current.set(jobId, 0);
        }
        if (
          event.stage === "restoring" &&
          typeof event.channels === "number" &&
          event.channels > 0 &&
          typeof event.chunks === "number" &&
          event.chunks > 0 &&
          typeof event.chunk === "number" &&
          event.chunk >= 0
        ) {
          const chCount = event.channels;
          const perCh = event.chunks;
          const chIdx = Math.max(0, Math.min(chCount - 1, event.channel ?? 0));
          const total = chCount * perCh;
          const completed = Math.min(total, chIdx * perCh + event.chunk + 1);
          const pct = Math.min(100, Math.max(0, Math.round((completed / total) * 100)));
          const prevMax = maxPercentByJobRef.current.get(jobId) ?? 0;
          if (pct > prevMax) {
            maxPercentByJobRef.current.set(jobId, pct);
          }
        }

        // Only keep smoothed ETA while restoring; clear on other stages (F8).
        if (event.stage !== "restoring") {
          etaByJobRef.current.delete(jobId);
          continue;
        }
        const prevEta = etaByJobRef.current.get(jobId);
        const hadFallback = Boolean(stream.fallbackMessage);
        const justFellBack =
          hadFallback &&
          (!prevEta || !prevEta.hadFallback || prevEta.attemptId !== stream.attemptId);
        const resetEta =
          !prevEta || prevEta.attemptId !== stream.attemptId || justFellBack;
        const nextEndTimeMs = smoothEtaEndMs(
          resetEta ? null : prevEta.endTimeMs,
          event.etaSeconds,
          now,
          resetEta,
        );
        const exactZero =
          event.etaSeconds === 0
            ? true
            : typeof event.etaSeconds === "number" && event.etaSeconds > 0
              ? false
              : (resetEta ? false : prevEta.exactZero);
        etaByJobRef.current.set(jobId, {
          attemptId: stream.attemptId,
          endTimeMs: nextEndTimeMs,
          exactZero,
          hadFallback,
        });
      }
    }
  }, [bridge.streams]);

  // Re-fetch jobs when live batch progress arrives for a job ID missing from
  // the loaded snapshot (the worker inserts the row asynchronously after start).
  useEffect(() => {
    if (!jobsLoaded) {
      return;
    }
    const knownIds = new Set(jobs.map((job) => job.id));
    const missingKeys: string[] = [];
    for (const [key, stream] of Object.entries(bridge.streams)) {
      if (!key.startsWith("batch:") || stream.jobId === null) {
        continue;
      }
      if (knownIds.has(stream.jobId)) {
        continue;
      }
      const refreshKey = `${stream.attemptId}:${stream.jobId}`;
      if (refreshedMissingJobsRef.current.has(refreshKey)) {
        continue;
      }
      refreshedMissingJobsRef.current.add(refreshKey);
      missingKeys.push(refreshKey);
    }
    if (missingKeys.length > 0) {
      void refreshJobs().catch(() => {
        for (const key of missingKeys) {
          refreshedMissingJobsRef.current.delete(key);
        }
      });
    }
  }, [bridge.streams, jobs, jobsLoaded, refreshJobs]);

  const triageByPath = useMemo(() => {
    const map = new Map<string, TriageView>();
    for (const row of triageItems) {
      map.set(row.path, row);
    }
    return map;
  }, [triageItems]);

  const { items, counts } = useMemo(
    () =>
      deriveQueueItems({
        jobs,
        triageByPath,
        streams: bridge.streams,
        etaByJob: etaByJobRef.current,
        maxPercentByJob: maxPercentByJobRef.current,
        outcomesByJob: outcomesByJobRef.current,
        appDevice: appState?.device ?? null,
        stalledJobIds,
        nowMs: clockMs,
      }),
    // outcomesVersion signals when outcomesByJobRef receives a new batch report.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [jobs, triageByPath, bridge.streams, outcomesVersion, appState?.device, stalledJobIds, clockMs],
  );

  // Reset an active filter when its count drops to 0 so the body never goes blank (F11).
  // Move focus to the Queue heading only when the reset unmounts the focused chip (F19, F24).
  useEffect(() => {
    if (filter !== null && counts[filter] === 0) {
      const activeEl = document.activeElement;
      if (
        activeEl instanceof HTMLElement &&
        chipGroupRef.current?.contains(activeEl) &&
        activeEl.getAttribute("aria-pressed") === "true"
      ) {
        pendingChipResetFocusRef.current = true;
      }
      setFilter(null);
    }
  }, [filter, counts]);

  useEffect(() => {
    if (filter === null && pendingChipResetFocusRef.current) {
      pendingChipResetFocusRef.current = false;
      const activeEl = document.activeElement;
      if (!activeEl || activeEl === document.body || !activeEl.isConnected) {
        restoreFocus(null, "#heading-queue");
      }
    }
  }, [filter]);

  // Polite live region: announce stage changes once, never chunk counts.
  useEffect(() => {
    for (const item of items) {
      const prevStage = lastStageAnnouncedRef.current.get(item.id);
      if (prevStage !== item.stageLabel) {
        lastStageAnnouncedRef.current.set(item.id, item.stageLabel);
        if (prevStage !== undefined || item.bucket === "active") {
          setAnnouncement(`${item.fileName}: ${item.stageLabel}`);
        }
      }
    }
  }, [items]);

  // Stall detector: check every 15 s whether an active job passed STALL_TIMEOUT_MS.
  const activeIds = useMemo(
    () => items.filter((item) => item.bucket === "active").map((item) => item.id),
    [items],
  );
  useEffect(() => {
    if (activeIds.length === 0) {
      return;
    }
    setClockMs(Date.now());
    const timer = window.setInterval(() => {
      setClockMs(Date.now());
    }, 1000);
    return () => window.clearInterval(timer);
  }, [activeIds.length]);
  useEffect(() => {
    if (activeIds.length === 0) {
      setStalledJobIds((prev) => (prev.size === 0 ? prev : new Set()));
      return;
    }
    const now = Date.now();
    for (const id of activeIds) {
      if (!lastEventAtRef.current.has(id)) {
        lastEventAtRef.current.set(id, now);
      }
    }
    const check = () => {
      const current = Date.now();
      const next = new Set<number>();
      for (const id of activeIds) {
        const last = lastEventAtRef.current.get(id) ?? current;
        if (current - last >= STALL_TIMEOUT_MS) {
          next.add(id);
        }
      }
      setStalledJobIds((prev) => {
        if (prev.size === next.size && [...prev].every((id) => next.has(id))) {
          return prev;
        }
        return next;
      });
    };
    const timer = window.setInterval(check, 15_000);
    return () => window.clearInterval(timer);
  }, [activeIds]);

  const visibleItems = useMemo(
    () => (filter === null ? items : items.filter((item) => item.bucket === filter)),
    [items, filter],
  );

  const activeItems = useMemo(
    () =>
      filter === null || filter === "active"
        ? visibleItems.filter((item) => item.bucket === "active")
        : [],
    [visibleItems, filter],
  );

  const listItems = useMemo(
    () => (filter === "active" ? [] : visibleItems.filter((item) => item.bucket !== "active")),
    [visibleItems, filter],
  );

  // Move focus to the active card when a focused list row promotes to active (F18).
  useEffect(() => {
    const prevListIds = prevListIdsRef.current;
    prevListIdsRef.current = new Set(listItems.map((item) => item.id));
    if (
      focusedJobId === null ||
      document.activeElement !== document.body ||
      !prevListIds.has(focusedJobId) ||
      !activeItems.some((item) => item.id === focusedJobId)
    ) {
      return;
    }
    const card = document.querySelector<HTMLElement>(
      `article.queue-active-card[data-job-id='${focusedJobId}']`,
    );
    restoreFocus(card, "#heading-queue");
  }, [focusedJobId, listItems, activeItems]);

  const activeRovingId = useMemo(() => {
    if (listItems.length === 0) {
      return null;
    }
    if (focusedJobId !== null && listItems.some((item) => item.id === focusedJobId)) {
      return focusedJobId;
    }
    return listItems[0].id;
  }, [listItems, focusedJobId]);

  const virtualizer = useVirtualizer({
    count: listItems.length,
    getScrollElement: () => scrollEl,
    getItemKey: (index) => listItems[index]?.id ?? index,
    estimateSize: (index) => (listItems[index]?.bucket === "failed" ? 96 : 52),
    overscan: 6,
    initialRect: { width: 800, height: 480 },
  });

  // Restore focus after a cancel moves focus or when the empty state is not shown (F5).
  useEffect(() => {
    const target = pendingFocusJobRef.current;
    if (target === null) {
      return;
    }
    const fallbackId = pendingFallbackJobRef.current;
    pendingFocusJobRef.current = null;
    pendingFallbackJobRef.current = null;
    if (target === "empty") {
      if (emptyActionRef.current) {
        emptyActionRef.current.focus();
        return;
      }
      if (fallbackId !== null) {
        const selfEl = document.querySelector<HTMLElement>(`[data-job-id='${fallbackId}']`);
        if (selfEl) {
          setFocusedJobId(fallbackId);
          selfEl.focus();
          return;
        }
      }
      document.getElementById("heading-queue")?.focus();
      return;
    }
    const el = document.querySelector<HTMLElement>(`[data-job-id='${target}']`);
    if (el) {
      setFocusedJobId(target);
      el.focus();
    } else if (fallbackId !== null) {
      const selfEl = document.querySelector<HTMLElement>(`[data-job-id='${fallbackId}']`);
      if (selfEl) {
        setFocusedJobId(fallbackId);
        selfEl.focus();
      } else {
        document.getElementById("heading-queue")?.focus();
      }
    } else {
      document.getElementById("heading-queue")?.focus();
    }
  }, [jobs, visibleItems]);

  // Complete keyboard roving focus after virtualizer scrolls a row into the DOM (F4).
  useEffect(() => {
    const targetId = pendingRowFocusIdRef.current;
    if (targetId === null) {
      return;
    }
    const el = document.querySelector<HTMLElement>(`[data-job-id='${targetId}']`);
    if (el) {
      pendingRowFocusIdRef.current = null;
      el.focus();
    }
  });

  const handleRowKeyDown = useCallback(
    (index: number, event: KeyboardEvent<HTMLElement>) => {
      const isRow = event.target === event.currentTarget;
      const isRowButton =
        event.target instanceof Element && event.target.closest("button") !== null;
      if (listItems.length === 0 || (!isRow && !isRowButton)) {
        return;
      }
      const pageStep = 8;
      let nextIdx: number;
      switch (event.key) {
        case "ArrowDown":
          nextIdx = Math.min(listItems.length - 1, index + 1);
          break;
        case "ArrowUp":
          nextIdx = Math.max(0, index - 1);
          break;
        case "Home":
          nextIdx = 0;
          break;
        case "End":
          nextIdx = listItems.length - 1;
          break;
        case "PageDown":
          nextIdx = Math.min(listItems.length - 1, index + pageStep);
          break;
        case "PageUp":
          nextIdx = Math.max(0, index - pageStep);
          break;
        default:
          return;
      }
      event.preventDefault();
      if (nextIdx === index) {
        return;
      }
      const targetItem = listItems[nextIdx];
      if (!targetItem) {
        return;
      }
      pendingRowFocusIdRef.current = targetItem.id;
      setFocusedJobId(targetItem.id);
      virtualizer.scrollToIndex(nextIdx, { align: "auto" });
      const existing = document.querySelector<HTMLElement>(`[data-job-id='${targetItem.id}']`);
      if (existing) {
        pendingRowFocusIdRef.current = null;
        existing.focus();
      }
    },
    [listItems, virtualizer],
  );

  const setJobBusy = useCallback((jobId: number, busy: boolean) => {
    if (busy) {
      busyJobIdsRef.current.add(jobId);
    } else {
      busyJobIdsRef.current.delete(jobId);
    }
    setBusyJobIds(new Set(busyJobIdsRef.current));
  }, []);

  const handleCancelJob = useCallback(
    async (jobId: number) => {
      if (busyJobIdsRef.current.has(jobId)) {
        return;
      }
      setJobBusy(jobId, true);
      setBannerError(null);
      const currentIdx = visibleItems.findIndex((item) => item.id === jobId);
      const nextItem =
        currentIdx >= 0
          ? visibleItems[currentIdx + 1] ?? visibleItems[currentIdx - 1] ?? null
          : null;
      pendingFocusJobRef.current = nextItem ? nextItem.id : "empty";
      pendingFallbackJobRef.current = jobId;
      try {
        await commands.cancelJob(jobId);
        await refreshJobs();
      } catch (caught: unknown) {
        pendingFocusJobRef.current = null;
        pendingFallbackJobRef.current = null;
        setBannerError(toCommandError(caught, "Could not cancel this job."));
      } finally {
        setJobBusy(jobId, false);
      }
    },
    [visibleItems, refreshJobs, setJobBusy],
  );

  const handleCancelAll = useCallback(async () => {
    setConfirmCancelAll(false);
    if (cancellingAllRef.current) {
      return;
    }
    cancellingAllRef.current = true;
    setCancellingAll(true);
    setBannerError(null);
    try {
      await commands.cancelBatch();
      await refreshJobs();
    } catch (caught: unknown) {
      setBannerError(toCommandError(caught, "Could not cancel all jobs."));
    } finally {
      cancellingAllRef.current = false;
      setCancellingAll(false);
    }
  }, [refreshJobs]);

  const handleRetry = useCallback(
    async (jobId: number) => {
      if (busyJobIdsRef.current.has(jobId)) {
        return;
      }
      setJobBusy(jobId, true);
      setBannerError(null);
      try {
        await retryJob(jobId);
        await refreshJobs();
      } catch (caught: unknown) {
        setBannerError(toCommandError(caught, "Could not retry this job."));
      } finally {
        setJobBusy(jobId, false);
      }
    },
    [retryJob, refreshJobs, setJobBusy],
  );

  const handleContinue = useCallback(async () => {
    if (continuePendingRef.current) {
      return;
    }
    continuePendingRef.current = true;
    setContinuePending(true);
    setBannerError(null);
    try {
      const ack = await resumeBatch();
      continueAttemptIdRef.current = ack.attemptId;
      setContinueStarted(true);
      await refresh();
    } catch (caught: unknown) {
      continueAttemptIdRef.current = null;
      setContinueStarted(false);
      setBannerError(toCommandError(caught, "Could not continue the batch."));
    } finally {
      continuePendingRef.current = false;
      setContinuePending(false);
    }
  }, [resumeBatch, refresh]);

  const handleReconnect = useCallback(async () => {
    setBannerError(null);
    try {
      await reattachBatch();
      const now = Date.now();
      for (const id of activeIds) {
        lastEventAtRef.current.set(id, now);
      }
      setStalledJobIds(new Set());
    } catch (caught: unknown) {
      setBannerError(toCommandError(caught, "Could not reconnect to the batch."));
    }
  }, [activeIds, reattachBatch]);

  const handleOpenLocation = useCallback(
    async (jobId: number) => {
      if (busyJobIdsRef.current.has(jobId)) {
        return;
      }
      setJobBusy(jobId, true);
      setLocationErrors((prev) => {
        if (!(jobId in prev)) {
          return prev;
        }
        const next = { ...prev };
        delete next[jobId];
        return next;
      });
      try {
        await commands.revealJobOutput(jobId);
      } catch (caught: unknown) {
        const err = toCommandError(caught, "Could not open file location.");
        setLocationErrors((prev) => ({
          ...prev,
          [jobId]: {
            message: friendlyLocationError(err),
            detail: err.detail || err.message,
          },
        }));
      } finally {
        setJobBusy(jobId, false);
      }
    },
    [setJobBusy],
  );

  const hasCancellable = counts.active + counts.waiting > 0;
  const canContinue = counts.waiting > 0 && !batchRunning && !continueStarted;
  const visibleChips =
    items.length === 0
      ? []
      : FILTER_CHIPS.filter((chip) => counts[chip.countKey] > 0 || filter === chip.bucket);

  return (
    <section className="screen queue-screen" aria-labelledby="heading-queue">
      <header className="screen-header queue-header">
        <div className="queue-header-left">
          <h1 id="heading-queue" className="screen-title" tabIndex={-1}>
            Queue
          </h1>
          {visibleChips.length > 0 ? (
            <div ref={chipGroupRef} className="queue-chip-group" role="group" aria-label="Job filters">
              {visibleChips.map((chip) => {
                const selected = filter === chip.bucket;
                const count = counts[chip.countKey];
                return (
                  <button
                    key={chip.bucket}
                    type="button"
                    className={
                      selected ? "queue-filter-chip queue-filter-chip-active" : "queue-filter-chip"
                    }
                    aria-pressed={selected}
                    onClick={() => setFilter(selected ? null : chip.bucket)}
                  >
                    <span aria-hidden="true">{chip.shape}</span>{" "}
                    <span>{chip.label}</span>{" "}
                    <span className="tabular">{count}</span>
                  </button>
                );
              })}
            </div>
          ) : null}
        </div>
        <div className="queue-header-actions">
          {canContinue ? (
            <button
              type="button"
              className="btn btn-primary"
              disabled={continuePending}
              onClick={() => void handleContinue()}
            >
              Continue
            </button>
          ) : null}
          <button
            type="button"
            className="btn btn-danger queue-cancel-all"
            disabled={!hasCancellable || cancellingAll}
            onClick={() => setConfirmCancelAll(true)}
          >
            Cancel all
          </button>
        </div>
      </header>

      <div className="sr-only" role="status" aria-live="polite" aria-atomic="true">
        {announcement}
      </div>

      {bannerError ? <ErrorAlert error={bannerError} /> : null}
      <ListErrorAlert
        error={jobsError}
        onRetry={() => void refreshJobs().catch(() => {})}
      />
      <ListErrorAlert
        error={triageError}
        onRetry={() => void refreshTriage().catch(() => {})}
      />

      {!jobsLoaded && items.length === 0 ? (
        <p className="body-text">Loading</p>
      ) : items.length === 0 ? (
        <div className="panel queue-empty">
          <p className="body-text">No jobs</p>
          <div>
            <button
              ref={emptyActionRef}
              type="button"
              className="btn btn-primary"
              onClick={() => navigate("restore")}
            >
              Go to Restore
            </button>
          </div>
        </div>
      ) : (
        <>
          {activeItems.map((item) => {
            const hasStream = Boolean(bridge.streams[`batch:${item.id}`]);
            return (
              <ActiveJobCard
                key={item.id}
                item={item}
                isConnecting={batchRunning && !hasStream}
                isBusy={busyJobIds.has(item.id)}
                onCancel={(id) => void handleCancelJob(id)}
                onReconnect={() => void handleReconnect()}
                onOpenLocation={(id) => void handleOpenLocation(id)}
                locationError={locationErrors[item.id] ?? null}
              />
            );
          })}

          {listItems.length > 0 ? (
            <div
              ref={setScrollEl}
              className="queue-list-viewport"
              data-few-rows={
                listItems.length < 3 ? String(listItems.length) : undefined
              }
              role="region"
              aria-label="Jobs"
            >
              <div
                className="queue-list-inner"
                style={{ height: `${virtualizer.getTotalSize()}px` }}
              >
                {virtualizer.getVirtualItems().map((virtualRow) => {
                  const item = listItems[virtualRow.index];
                  return (
                    <div
                      key={item.id}
                      data-index={virtualRow.index}
                      ref={virtualizer.measureElement}
                      className="queue-list-slot"
                      style={{ top: `${virtualRow.start}px` }}
                    >
                      <QueueJobRow
                        item={item}
                        isLast={virtualRow.index === listItems.length - 1}
                        isBusy={busyJobIds.has(item.id)}
                        rowTabIndex={item.id === activeRovingId ? 0 : -1}
                        onRowKeyDown={(event) => handleRowKeyDown(virtualRow.index, event)}
                        onRowFocus={() => setFocusedJobId(item.id)}
                        onCancel={(id) => void handleCancelJob(id)}
                        onRetry={(id) => void handleRetry(id)}
                        onOpenLocation={(id) => void handleOpenLocation(id)}
                        locationError={locationErrors[item.id] ?? null}
                      />
                    </div>
                  );
                })}
              </div>
            </div>
          ) : null}
        </>
      )}

      <ConfirmDialog
        open={confirmCancelAll}
        title="Cancel all jobs?"
        description="Stops the running job and cancels all waiting jobs. No partial output is kept."
        confirmLabel="Cancel all"
        cancelLabel="Keep running"
        tone="danger"
        onConfirm={() => void handleCancelAll()}
        onCancel={() => setConfirmCancelAll(false)}
      />
    </section>
  );
}
