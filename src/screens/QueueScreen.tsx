// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import { useCallback, useEffect, useMemo, useRef, useState, type KeyboardEvent } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";

import type { CommandError, TriageView } from "../bindings";
import { useApp } from "../bridge/AppStateProvider";
import { commands } from "../bridge/client";
import { toCommandError } from "../bridge/errors";
import { ConfirmDialog } from "../components/ConfirmDialog";
import { ErrorAlert } from "../components/ErrorAlert";
import { ListErrorAlert } from "../components/ListErrorAlert";
import { isFocusLost, restoreFocusIfLost } from "../components/focus";
import { normalizePathKey } from "./restore/triageModel";
import { ActiveJobCard } from "./queue/ActiveJobCard";
import { QueueJobRow } from "./queue/QueueJobRow";
import {
  CLOCK_BACK_TOLERANCE_MS,
  HIDDEN_TICK_MAX_GAP_MS,
  STALL_TIMEOUT_MS,
  TICK_GAP_TOLERANCE_MS,
  deriveQueueItems,
  friendlyLocationError,
  smoothEtaEndMs,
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

const QUEUE_TWO_LINE_QUERY = "(max-width: 1249px)";
const ENDING_REFRESH_INTERVAL_MS = 1000;
const ENDING_REFRESH_RETRY_GROWTH = 2;
const ENDING_REFRESH_RETRY_MAX_MS = 30_000;
const QUEUE_ROW_HEIGHT_ONE_LINE = 52;
const QUEUE_FAILED_HEIGHT_ONE_LINE = 96;
const QUEUE_ROW_HEIGHT_TWO_LINE = 75;
const QUEUE_FAILED_HEIGHT_TWO_LINE = 101;

function isTwoLineQueueLayout(): boolean {
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
    return false;
  }
  return window.matchMedia(QUEUE_TWO_LINE_QUERY).matches;
}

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
    openCompare,
    pendingCompareOpener,
    consumeCompareOpener,
    openLink,
    queueTracking,
  } = useApp();

  const [filter, setFilter] = useState<QueueBucket | null>(null);
  const [confirmCancelAll, setConfirmCancelAll] = useState(false);
  const [bannerError, setBannerError] = useState<CommandError | null>(null);
  const [bannerRetry, setBannerRetry] = useState<
    { kind: "resume" } | { kind: "retry"; jobId: number } | null
  >(null);
  const [alertRetryPending, setAlertRetryPending] = useState(false);
  const [locationErrors, setLocationErrors] = useState<Record<number, LocationErrorView>>({});
  const [announcement, setAnnouncement] = useState("");
  const [stalledJobIds, setStalledJobIds] = useState<Set<number>>(() => new Set());
  const [focusedJobId, setFocusedJobId] = useState<number | null>(null);
  const [busyJobIds, setBusyJobIds] = useState<Set<number>>(() => new Set());
  const [cancellingJobIds, setCancellingJobIds] = useState<Set<number>>(
    () => new Set(),
  );
  const [cancellingAll, setCancellingAll] = useState(false);
  const [continuePending, setContinuePending] = useState(false);
  const [continueStarted, setContinueStarted] = useState(false);
  const [outcomesVersion, setOutcomesVersion] = useState(0);
  const [clockMs, setClockMs] = useState(() => Date.now());
  const [tickEpoch, setTickEpoch] = useState(0);
  const [etaVersion, setEtaVersion] = useState(0);
  const [twoLineRows, setTwoLineRows] = useState(isTwoLineQueueLayout);
  const refreshedMissingJobsRef = useRef<Set<string>>(new Set());
  const lastStageAnnouncedRef = useRef<Map<number, string>>(new Map());
  const busyJobIdsRef = useRef<Set<number>>(new Set());
  const cancellingJobIdsRef = useRef<Set<number>>(new Set());
  const cancellingAllRef = useRef(false);
  const continuePendingRef = useRef(false);
  const observedBatchRunningRef = useRef(false);
  const continueAttemptIdRef = useRef<number | null>(null);
  const endingRefreshTimerRef = useRef<number | null>(null);
  const lastEndingRefreshAtRef = useRef(0);
  const endingRefreshSeqRef = useRef(0);
  const endingRefreshCoveredSeqRef = useRef(0);
  const endingRefreshRetryCountRef = useRef(0);
  const endingRefreshUnmountedRef = useRef(false);
  const runEndingRefreshRef = useRef<() => void>(() => {});

  const [scrollEl, setScrollEl] = useState<HTMLDivElement | null>(null);
  const emptyActionRef = useRef<HTMLButtonElement | null>(null);
  const chipGroupRef = useRef<HTMLDivElement | null>(null);
  const pendingFocusJobRef = useRef<number | "empty" | null>(null);
  const pendingFallbackJobRef = useRef<number | null>(null);
  const pendingRowFocusIdRef = useRef<number | null>(null);
  const pendingContinueFocusRef = useRef(false);
  const pendingChipResetFocusRef = useRef(false);
  const prevListIdsRef = useRef<Set<number>>(new Set());
  const prevActiveIdsRef = useRef<Set<number>>(new Set());
  const alertsRef = useRef<HTMLDivElement | null>(null);
  const alertRetryPendingRef = useRef(false);
  const recoverAfterAlertRetryRef = useRef(false);

  const queueHasAlerts =
    bannerError !== null || jobsError !== null || triageError !== null;

  useEffect(() => {
    if (queueHasAlerts) {
      recoverAfterAlertRetryRef.current = false;
      const target =
        alertsRef.current?.querySelector<HTMLElement>("button") ??
        alertsRef.current;
      restoreFocusIfLost(target, "#heading-queue");
    } else if (alertRetryPending) {
      restoreFocusIfLost(alertsRef.current, "#heading-queue");
    } else if (recoverAfterAlertRetryRef.current) {
      recoverAfterAlertRetryRef.current = false;
      restoreFocusIfLost(null, "#heading-queue");
    }
  }, [
    queueHasAlerts,
    alertRetryPending,
    bannerError,
    jobsError,
    triageError,
  ]);

  useEffect(() => {
    void refreshJobs().catch(() => {});
    void refreshTriage().catch(() => {});
  }, [refreshJobs, refreshTriage]);

  // A song that ends can update its reason and output from the event itself.
  // Coalesce the row read so many endings cause at most one read each second,
  // with one trailing read after the last ending. A failed read retries on its
  // own with a growing wait capped at 30 seconds while the screen is mounted.
  const runEndingRefresh = useCallback(() => {
    if (endingRefreshUnmountedRef.current) {
      return;
    }
    endingRefreshTimerRef.current = null;
    lastEndingRefreshAtRef.current = Date.now();
    const seqAtStart = endingRefreshSeqRef.current;
    void refreshJobs()
      .then(() => {
        if (endingRefreshUnmountedRef.current) {
          return;
        }
        endingRefreshRetryCountRef.current = 0;
        if (seqAtStart > endingRefreshCoveredSeqRef.current) {
          endingRefreshCoveredSeqRef.current = seqAtStart;
        }
        if (
          endingRefreshCoveredSeqRef.current >= endingRefreshSeqRef.current &&
          endingRefreshTimerRef.current !== null
        ) {
          window.clearTimeout(endingRefreshTimerRef.current);
          endingRefreshTimerRef.current = null;
        }
      })
      .catch(() => {
        if (endingRefreshUnmountedRef.current) {
          return;
        }
        if (endingRefreshCoveredSeqRef.current >= endingRefreshSeqRef.current) {
          return;
        }
        if (endingRefreshTimerRef.current !== null) {
          return;
        }
        endingRefreshRetryCountRef.current += 1;
        const delay = Math.min(
          ENDING_REFRESH_INTERVAL_MS *
            ENDING_REFRESH_RETRY_GROWTH ** (endingRefreshRetryCountRef.current - 1),
          ENDING_REFRESH_RETRY_MAX_MS,
        );
        endingRefreshTimerRef.current = window.setTimeout(() => {
          endingRefreshTimerRef.current = null;
          if (endingRefreshUnmountedRef.current) {
            return;
          }
          runEndingRefreshRef.current();
        }, delay);
      });
  }, [refreshJobs]);

  useEffect(() => {
    runEndingRefreshRef.current = runEndingRefresh;
  }, [runEndingRefresh]);

  const requestEndingRefresh = useCallback(() => {
    if (endingRefreshUnmountedRef.current) {
      return;
    }
    endingRefreshSeqRef.current += 1;
    if (endingRefreshTimerRef.current !== null) {
      return;
    }
    endingRefreshRetryCountRef.current = 0;
    const now = Date.now();
    const elapsed = now - lastEndingRefreshAtRef.current;
    if (elapsed >= ENDING_REFRESH_INTERVAL_MS) {
      runEndingRefreshRef.current();
      return;
    }
    endingRefreshTimerRef.current = window.setTimeout(() => {
      endingRefreshTimerRef.current = null;
      if (endingRefreshUnmountedRef.current) {
        return;
      }
      runEndingRefreshRef.current();
    }, ENDING_REFRESH_INTERVAL_MS - elapsed);
  }, []);

  useEffect(() => {
    endingRefreshUnmountedRef.current = false;
    return () => {
      endingRefreshUnmountedRef.current = true;
      if (endingRefreshTimerRef.current !== null) {
        window.clearTimeout(endingRefreshTimerRef.current);
        endingRefreshTimerRef.current = null;
        void refreshJobs().catch(() => {});
      }
    };
  }, [refreshJobs]);

  useEffect(() => {
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
      return;
    }
    const query = window.matchMedia(QUEUE_TWO_LINE_QUERY);
    const onChange = () => {
      setTwoLineRows(query.matches);
    };
    onChange();
    if (typeof query.addEventListener === "function") {
      query.addEventListener("change", onChange);
      return () => query.removeEventListener("change", onChange);
    }
    query.addListener(onChange);
    return () => query.removeListener(onChange);
  }, []);

  // Drop location errors for job rows that are no longer in the queue.
  useEffect(() => {
    setLocationErrors((prev) => {
      const ids = Object.keys(prev).map(Number);
      if (ids.length === 0) {
        return prev;
      }
      const present = new Set(jobs.map((job) => job.id));
      if (ids.every((id) => present.has(id))) {
        return prev;
      }
      const next = { ...prev };
      for (const id of ids) {
        if (!present.has(id)) {
          delete next[id];
        }
      }
      return next;
    });
  }, [jobs]);

  const batchRunning =
    appState?.running.some((entry) => entry.kind === "batch") ?? false;

  // Clear continueStarted once a running batch finishes cleanly, or when the
  // batch ends before any app-state snapshot showed it running.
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
  // batch outcomes across attempts, and event timestamps.
  useEffect(() => {
    const now = Date.now();
    let etaChanged = false;
    let latestReportAt: number | null = null;
    let endingSeen = false;

    const batchSummary = bridge.streams["batch:null"];
    const finished = batchSummary?.latest?.payload;
    if (batchSummary && finished?.kind === "batchFinished") {
      const finishedKey = `${batchSummary.attemptId}:${batchSummary.lastSeq}`;
      if (queueTracking.lastFinishedKey !== finishedKey) {
        queueTracking.lastFinishedKey = finishedKey;
        let changed = false;
        for (const outcome of finished.report.outcomes) {
          queueTracking.outcomesByJob.set(outcome.jobId, outcome);
          changed = true;
        }
        if (changed) {
          setOutcomesVersion((v) => v + 1);
          const finishedIds = new Set(
            finished.report.outcomes.map((outcome) => outcome.jobId),
          );
          setLocationErrors((prev) => {
            const keys = Object.keys(prev).map(Number);
            if (!keys.some((id) => finishedIds.has(id))) {
              return prev;
            }
            const next = { ...prev };
            for (const id of keys) {
              if (finishedIds.has(id)) {
                delete next[id];
              }
            }
            return next;
          });
        }
      }
    }

    for (const [key, stream] of Object.entries(bridge.streams)) {
      if (!key.startsWith("batch:")) {
        continue;
      }
      const prevSeen = queueTracking.lastSeqSeen.get(key);
      if (
        prevSeen &&
        prevSeen.attemptId === stream.attemptId &&
        prevSeen.seq >= stream.lastSeq
      ) {
        continue;
      }
      queueTracking.lastSeqSeen.set(key, {
        attemptId: stream.attemptId,
        seq: stream.lastSeq,
      });

      const payload = stream.latest?.payload;
      if (payload?.kind === "batchProgress" && stream.jobId !== null) {
        const jobId = stream.jobId;
        const reportAt = stream.receivedAtMs ?? now;
        latestReportAt =
          latestReportAt === null ? reportAt : Math.max(latestReportAt, reportAt);
        queueTracking.lastEventAt.set(jobId, reportAt);
        const event = payload.event;
        if (
          event.stage === "done" ||
          event.stage === "failed" ||
          event.stage === "skipped"
        ) {
          endingSeen = true;
        }

        // Track whole-file monotonic progress high per attempt.
        const prevAttempt = queueTracking.maxPercentAttempt.get(jobId);
        if (prevAttempt !== stream.attemptId) {
          queueTracking.maxPercentAttempt.set(jobId, stream.attemptId);
          queueTracking.maxPercentByJob.set(jobId, 0);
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
          const prevMax = queueTracking.maxPercentByJob.get(jobId) ?? 0;
          if (pct > prevMax) {
            queueTracking.maxPercentByJob.set(jobId, pct);
          }
        }

        // Only keep smoothed ETA while restoring; clear on other stages.
        if (event.stage !== "restoring") {
          if (queueTracking.etaByJob.delete(jobId)) {
            etaChanged = true;
          }
          continue;
        }
        const prevEta = queueTracking.etaByJob.get(jobId);
        const hadFallback = Boolean(stream.fallbackMessage);
        const justFellBack =
          hadFallback &&
          (!prevEta || !prevEta.hadFallback || prevEta.attemptId !== stream.attemptId);
        const resetEta =
          !prevEta || prevEta.attemptId !== stream.attemptId || justFellBack;
        const nextEndTimeMs = smoothEtaEndMs(
          resetEta ? null : prevEta.endTimeMs,
          event.etaSeconds,
          reportAt,
          resetEta,
          resetEta ? undefined : prevEta?.lastReportNowMs,
        );
        const exactZero =
          event.etaSeconds === 0
            ? true
            : typeof event.etaSeconds === "number" && event.etaSeconds > 0
              ? false
              : (resetEta ? false : prevEta.exactZero);
        queueTracking.etaByJob.set(jobId, {
          attemptId: stream.attemptId,
          endTimeMs: nextEndTimeMs,
          lastReportNowMs: reportAt,
          exactZero,
          hadFallback,
        });
        etaChanged = true;
      }
    }
    if (endingSeen) {
      requestEndingRefresh();
    }
    if (etaChanged) {
      setEtaVersion((v) => v + 1);
    }
    // A fresh report sets the display clock to its arrival time, so the first
    // rendered remaining equals the reported eta and never rounds above it.
    if (latestReportAt !== null) {
      const arrival = latestReportAt;
      setClockMs((prev) => (arrival > prev ? arrival : prev));
    }
  }, [bridge.streams, queueTracking, requestEndingRefresh]);

  // Re-fetch jobs when live batch progress arrives for a job ID missing from
  // the loaded snapshot (the worker inserts the row asynchronously after start).
  useEffect(() => {
    if (!jobsLoaded) {
      return;
    }
    const knownIds = new Set(jobs.map((job) => job.id));
    const missing: Array<{ key: string; jobId: number }> = [];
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
      missing.push({ key: refreshKey, jobId: stream.jobId });
    }
    if (missing.length > 0) {
      void refreshJobs()
        .then((fetched) => {
          const fetchedIds = new Set(fetched.map((job) => job.id));
          for (const entry of missing) {
            if (!fetchedIds.has(entry.jobId)) {
              refreshedMissingJobsRef.current.delete(entry.key);
            }
          }
        })
        .catch(() => {
          for (const entry of missing) {
            refreshedMissingJobsRef.current.delete(entry.key);
          }
        });
    }
  }, [bridge.streams, jobs, jobsLoaded, refreshJobs]);

  const triageByPath = useMemo(() => {
    const map = new Map<string, TriageView>();
    for (const row of triageItems) {
      map.set(normalizePathKey(row.path), row);
    }
    return map;
  }, [triageItems]);

  const { items, counts } = useMemo(
    () =>
      deriveQueueItems({
        jobs,
        triageByPath,
        streams: bridge.streams,
        etaByJob: queueTracking.etaByJob,
        maxPercentByJob: queueTracking.maxPercentByJob,
        outcomesByJob: queueTracking.outcomesByJob,
        appDevice: appState?.device ?? null,
        stalledJobIds,
        nowMs: clockMs,
        tickJumpedAtMs: queueTracking.tickJumpedAtMs,
      }),
    // outcomesVersion signals when outcomesByJob receives a new batch report.
    // etaVersion signals a new smoothed ETA report. tickEpoch signals a recorded
    // tick jump on a remount where clockMs matched.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [jobs, triageByPath, bridge.streams, outcomesVersion, etaVersion, appState?.device, stalledJobIds, clockMs, tickEpoch, queueTracking],
  );

  // Reset an active filter when its count drops to 0 so the body never goes blank.
  // Move focus to the Queue heading only when the reset unmounts the focused chip.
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
      restoreFocusIfLost(null, "#heading-queue");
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
    const tick = () => {
      const now = Date.now();
      const perfNow = performance.now();
      const prev = queueTracking.prevTickMs;
      if (prev !== null) {
        const wallDelta = now - prev;
        const monotonicDelta =
          queueTracking.prevTickPerfMs === null
            ? wallDelta
            : perfNow - queueTracking.prevTickPerfMs;
        const clockMovedBack = now < prev - CLOCK_BACK_TOLERANCE_MS;
        // A clock change moves the wall clock away from the monotonic clock.
        const wallOutranMonotonic =
          wallDelta - monotonicDelta > TICK_GAP_TOLERANCE_MS;
        // A throttled hidden timer fires about once a minute. A longer gap is a
        // sleep or a stall even when performance.now advances during sleep.
        const longerThanThrottledTick = wallDelta > HIDDEN_TICK_MAX_GAP_MS;
        if (clockMovedBack || wallOutranMonotonic || longerThanThrottledTick) {
          queueTracking.tickJumpedAtMs = now;
          setTickEpoch((v) => v + 1);
        }
      }
      queueTracking.prevTickMs = now;
      queueTracking.prevTickPerfMs = perfNow;
      setClockMs(now);
    };
    tick();
    const timer = window.setInterval(tick, 1000);
    return () => window.clearInterval(timer);
  }, [activeIds.length, queueTracking]);
  useEffect(() => {
    if (activeIds.length === 0) {
      setStalledJobIds((prev) => (prev.size === 0 ? prev : new Set()));
      return;
    }
    const now = Date.now();
    for (const id of activeIds) {
      if (!queueTracking.lastEventAt.has(id)) {
        queueTracking.lastEventAt.set(id, now);
      }
    }
    const check = () => {
      const current = Date.now();
      const next = new Set<number>();
      for (const id of activeIds) {
        const last = queueTracking.lastEventAt.get(id) ?? current;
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
  }, [activeIds, queueTracking]);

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

  // Move focus between the list row and active card when a focused job promotes or returns.
  useEffect(() => {
    const prevListIds = prevListIdsRef.current;
    const prevActiveIds = prevActiveIdsRef.current;
    prevListIdsRef.current = new Set(listItems.map((item) => item.id));
    prevActiveIdsRef.current = new Set(activeItems.map((item) => item.id));
    if (focusedJobId === null || !isFocusLost() || pendingFocusJobRef.current !== null) {
      return;
    }
    if (prevListIds.has(focusedJobId) && activeItems.some((item) => item.id === focusedJobId)) {
      const card = document.querySelector<HTMLElement>(
        `article.queue-active-card[data-job-id='${focusedJobId}']`,
      );
      restoreFocusIfLost(card, "#heading-queue");
    } else if (
      prevActiveIds.has(focusedJobId) &&
      listItems.some((item) => item.id === focusedJobId)
    ) {
      const row = document.querySelector<HTMLElement>(
        `article.queue-row[data-job-id='${focusedJobId}']`,
      );
      restoreFocusIfLost(row, "#heading-queue");
    }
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
    estimateSize: (index) => {
      const failed = listItems[index]?.bucket === "failed";
      if (twoLineRows) {
        return failed
          ? QUEUE_FAILED_HEIGHT_TWO_LINE
          : QUEUE_ROW_HEIGHT_TWO_LINE;
      }
      return failed ? QUEUE_FAILED_HEIGHT_ONE_LINE : QUEUE_ROW_HEIGHT_ONE_LINE;
    },
    overscan: 6,
    initialRect: { width: 800, height: 480 },
  });

  useEffect(() => {
    // Cached row measurements belong to the previous row layout.
    virtualizer.measure();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [twoLineRows]);

  // Restore focus after a cancel or retry removes its control only when focus is lost.
  useEffect(() => {
    const target = pendingFocusJobRef.current;
    if (target === null) {
      return;
    }
    const fallbackId = pendingFallbackJobRef.current;
    pendingFocusJobRef.current = null;
    pendingFallbackJobRef.current = null;
    if (!isFocusLost()) {
      return;
    }
    if (target === "empty") {
      if (emptyActionRef.current) {
        restoreFocusIfLost(emptyActionRef.current, "#heading-queue");
        return;
      }
      if (fallbackId !== null) {
        const selfEl = document.querySelector<HTMLElement>(`[data-job-id='${fallbackId}']`);
        if (selfEl) {
          setFocusedJobId(fallbackId);
          restoreFocusIfLost(selfEl, "#heading-queue");
          return;
        }
      }
      restoreFocusIfLost(null, "#heading-queue");
      return;
    }
    const el = document.querySelector<HTMLElement>(`[data-job-id='${target}']`);
    if (el) {
      setFocusedJobId(target);
      restoreFocusIfLost(el, "#heading-queue");
    } else if (fallbackId !== null) {
      const selfEl = document.querySelector<HTMLElement>(`[data-job-id='${fallbackId}']`);
      if (selfEl) {
        setFocusedJobId(fallbackId);
        restoreFocusIfLost(selfEl, "#heading-queue");
      } else {
        restoreFocusIfLost(null, "#heading-queue");
      }
    } else {
      restoreFocusIfLost(null, "#heading-queue");
    }
  }, [jobs, visibleItems]);

  // Complete keyboard roving focus after virtualizer scrolls a row into the DOM.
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

  const setJobCancelling = useCallback((jobId: number, cancelling: boolean) => {
    if (cancelling) {
      cancellingJobIdsRef.current.add(jobId);
    } else {
      cancellingJobIdsRef.current.delete(jobId);
    }
    setCancellingJobIds(new Set(cancellingJobIdsRef.current));
  }, []);

  const handleCancelJob = useCallback(
    async (jobId: number) => {
      if (
        busyJobIdsRef.current.has(jobId) ||
        cancellingJobIdsRef.current.has(jobId)
      ) {
        return;
      }
      setJobBusy(jobId, true);
      setJobCancelling(jobId, true);
      setBannerError(null);
      setBannerRetry(null);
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
        setJobCancelling(jobId, false);
        setBannerRetry(null);
        const error = toCommandError(caught, "Could not cancel this job. Try again.");
        setBannerError(error);
        if (error.code === "job_not_running") {
          await refreshJobs().catch(() => {});
        }
      } finally {
        setJobBusy(jobId, false);
      }
    },
    [visibleItems, refreshJobs, setJobBusy, setJobCancelling],
  );

  const handleCancelAll = useCallback(async () => {
    setConfirmCancelAll(false);
    if (cancellingAllRef.current) {
      return;
    }
    cancellingAllRef.current = true;
    setCancellingAll(true);
    setBannerError(null);
    setBannerRetry(null);
    const activeIds = activeItems.map((item) => item.id);
    for (const id of activeIds) {
      setJobCancelling(id, true);
    }
    try {
      await commands.cancelBatch();
      await refreshJobs();
    } catch (caught: unknown) {
      for (const id of activeIds) {
        setJobCancelling(id, false);
      }
      setBannerRetry(null);
      setBannerError(toCommandError(caught, "Could not cancel all jobs. Try again."));
    } finally {
      cancellingAllRef.current = false;
      setCancellingAll(false);
    }
  }, [refreshJobs, activeItems, setJobCancelling]);

  const handleRetry = useCallback(
    async (jobId: number) => {
      if (busyJobIdsRef.current.has(jobId)) {
        return;
      }
      setJobBusy(jobId, true);
      setBannerError(null);
      setBannerRetry(null);
      setLocationErrors((prev) => {
        if (!(jobId in prev)) {
          return prev;
        }
        const next = { ...prev };
        delete next[jobId];
        return next;
      });
      const currentIdx = visibleItems.findIndex((item) => item.id === jobId);
      const nextItem =
        currentIdx >= 0
          ? visibleItems[currentIdx + 1] ?? visibleItems[currentIdx - 1] ?? null
          : null;
      pendingFocusJobRef.current = nextItem ? nextItem.id : "empty";
      pendingFallbackJobRef.current = jobId;
      try {
        await retryJob(jobId);
        await refreshJobs();
      } catch (caught: unknown) {
        pendingFocusJobRef.current = null;
        pendingFallbackJobRef.current = null;
        setBannerError(toCommandError(caught, "Could not retry this job. Try again."));
        setBannerRetry({ kind: "retry", jobId });
      } finally {
        setJobBusy(jobId, false);
      }
    },
    [visibleItems, retryJob, refreshJobs, setJobBusy],
  );

  const handleContinue = useCallback(async () => {
    if (continuePendingRef.current) {
      return;
    }
    continuePendingRef.current = true;
    setContinuePending(true);
    setBannerError(null);
    setBannerRetry(null);
    try {
      const ack = await resumeBatch();
      continueAttemptIdRef.current = ack.attemptId;
      pendingContinueFocusRef.current = true;
      setContinueStarted(true);
      await refresh();
    } catch (caught: unknown) {
      continueAttemptIdRef.current = null;
      pendingContinueFocusRef.current = false;
      setContinueStarted(false);
      setBannerError(toCommandError(caught, "Could not continue the batch. Try again."));
      setBannerRetry({ kind: "resume" });
    } finally {
      continuePendingRef.current = false;
      setContinuePending(false);
    }
  }, [resumeBatch, refresh]);

  const handleBannerRetry = useCallback(() => {
    if (bannerRetry === null || alertRetryPendingRef.current) {
      return;
    }
    alertRetryPendingRef.current = true;
    setAlertRetryPending(true);
    void (async () => {
      try {
        if (bannerRetry.kind === "resume") {
          await handleContinue();
        } else {
          await handleRetry(bannerRetry.jobId);
        }
      } finally {
        alertRetryPendingRef.current = false;
        recoverAfterAlertRetryRef.current = true;
        setAlertRetryPending(false);
      }
    })();
  }, [bannerRetry, handleContinue, handleRetry]);

  const handleReconnect = useCallback(async () => {
    setBannerError(null);
    setBannerRetry(null);
    try {
      await reattachBatch();
      const now = Date.now();
      for (const id of activeIds) {
        queueTracking.lastEventAt.set(id, now);
      }
      setStalledJobIds(new Set());
    } catch (caught: unknown) {
      setBannerRetry(null);
      setBannerError(toCommandError(caught, "Could not reconnect to the batch. Try again."));
    }
  }, [activeIds, queueTracking, reattachBatch]);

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
        const err = toCommandError(
          caught,
          "Could not open file location. Check that the output file still exists.",
        );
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

  const handleCompare = useCallback(
    (jobId: number) => {
      openCompare({ kind: "job", job_id: jobId }, "queue");
    },
    [openCompare],
  );

  // Restore focus to the Compare button when returning from Compare to Queue.
  useEffect(() => {
    if (
      !pendingCompareOpener ||
      pendingCompareOpener.origin !== "queue" ||
      pendingCompareOpener.source.kind !== "job" ||
      !jobsLoaded
    ) {
      return;
    }
    const targetJobId = pendingCompareOpener.source.job_id;
    const listIdx = listItems.findIndex((item) => item.id === targetJobId);
    const focusButton = () => {
      const btn = document.querySelector<HTMLElement>(
        `[data-compare-source="job:${targetJobId}"]`,
      );
      if (btn && btn.isConnected) {
        btn.focus();
        consumeCompareOpener();
        return true;
      }
      return false;
    };
    if (focusButton()) {
      setFocusedJobId(targetJobId);
      return;
    }
    if (listIdx >= 0) {
      setFocusedJobId(targetJobId);
      virtualizer.scrollToIndex(listIdx, { align: "auto" });
      const timer = window.setTimeout(() => {
        if (!focusButton()) {
          consumeCompareOpener();
          document.getElementById("heading-queue")?.focus();
        }
      }, 0);
      return () => window.clearTimeout(timer);
    }
    consumeCompareOpener();
    document.getElementById("heading-queue")?.focus();
  }, [pendingCompareOpener, jobsLoaded, listItems, virtualizer, consumeCompareOpener]);

  const hasCancellable = counts.active + counts.waiting > 0;
  const canContinue = counts.waiting > 0 && !batchRunning && !continueStarted;

  useEffect(() => {
    if (cancellingJobIdsRef.current.size === 0) {
      return;
    }
    const activeIds = new Set(activeItems.map((item) => item.id));
    const next = new Set(
      [...cancellingJobIdsRef.current].filter((id) => activeIds.has(id)),
    );
    if (next.size !== cancellingJobIdsRef.current.size) {
      cancellingJobIdsRef.current = next;
      setCancellingJobIds(next);
    }
  }, [activeItems]);

  useEffect(() => {
    if (!canContinue && pendingContinueFocusRef.current) {
      pendingContinueFocusRef.current = false;
      restoreFocusIfLost(null, "#heading-queue");
    }
  }, [canContinue]);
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
              aria-disabled={continuePending ? "true" : undefined}
              onClick={() => void handleContinue()}
            >
              Continue
            </button>
          ) : null}
          <button
            type="button"
            className="btn btn-danger queue-cancel-all"
            disabled={!hasCancellable}
            aria-disabled={cancellingAll ? "true" : undefined}
            onClick={() => {
              if (!cancellingAll) {
                setConfirmCancelAll(true);
              }
            }}
          >
            Cancel all
          </button>
        </div>
      </header>

      <div className="sr-only" role="status" aria-live="polite" aria-atomic="true">
        {announcement}
      </div>

      {queueHasAlerts || alertRetryPending ? (
        <div
          ref={alertsRef}
          className="queue-alerts"
          role="region"
          aria-label="Alerts"
          tabIndex={0}
        >
          {bannerError ? (
            <ErrorAlert
              error={bannerError}
              onRetry={bannerRetry !== null ? handleBannerRetry : undefined}
              retryLabel="Try again"
              retryVariant="secondary"
              onOpenLink={openLink}
            />
          ) : null}
          <ListErrorAlert
            error={jobsError}
            onRetry={() => void refreshJobs().catch(() => {})}
          />
          <ListErrorAlert
            error={triageError}
            onRetry={() => void refreshTriage().catch(() => {})}
          />
        </div>
      ) : null}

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
                isCancelling={cancellingJobIds.has(item.id)}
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
                        onCompare={handleCompare}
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
