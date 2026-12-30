import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { revealItemInDir } from "@tauri-apps/plugin-opener";

import type { CommandError, JobOutcomeView, TriageView } from "../bindings";
import { useApp } from "../bridge/AppStateProvider";
import { commands } from "../bridge/client";
import type { TrackedStream } from "../bridge/reducer";
import { ConfirmDialog } from "../components/ConfirmDialog";
import { ActiveJobCard } from "./queue/ActiveJobCard";
import { QueueJobRow } from "./queue/QueueJobRow";
import {
  STALL_TIMEOUT_MS,
  deriveQueueItems,
  smoothEta,
  type EtaRecord,
  type FallbackRecord,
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

const FILTER_CHIPS: ReadonlyArray<FilterChipSpec> = [
  { bucket: "active", label: "Active", shape: "◌", countKey: "active" },
  { bucket: "waiting", label: "Waiting", shape: "○", countKey: "waiting" },
  { bucket: "done", label: "Done", shape: "●", countKey: "done" },
  { bucket: "failed", label: "Failed", shape: "✕", countKey: "failed" },
  { bucket: "cancelled", label: "Cancelled", shape: "⊘", countKey: "cancelled" },
];

function isCommandError(value: unknown): value is CommandError {
  return (
    typeof value === "object" &&
    value !== null &&
    "code" in value &&
    "message" in value &&
    typeof (value as { message: unknown }).message === "string"
  );
}

export function QueueScreen() {
  const {
    appState,
    bridge,
    jobs,
    triageItems,
    navigate,
    refreshJobs,
    refreshTriage,
    retryJob,
    attachBatch,
  } = useApp();

  const [filter, setFilter] = useState<QueueBucket | null>(null);
  const [confirmCancelAll, setConfirmCancelAll] = useState(false);
  const [bannerError, setBannerError] = useState<CommandError | null>(null);
  const [locationErrors, setLocationErrors] = useState<Record<number, string>>({});
  const [announcement, setAnnouncement] = useState("");
  const [stalledJobIds, setStalledJobIds] = useState<Set<number>>(() => new Set());

  // Coalesce incoming event streams to at most once per animation frame.
  const [renderedStreams, setRenderedStreams] = useState<Record<string, TrackedStream>>(
    bridge.streams,
  );
  const rafRef = useRef<number | null>(null);
  const pendingStreamsRef = useRef<Record<string, TrackedStream>>(bridge.streams);

  const fallbackNoticesRef = useRef<Map<number, FallbackRecord>>(new Map());
  const etaByJobRef = useRef<Map<number, EtaRecord>>(new Map());
  const outcomesByJobRef = useRef<Map<number, JobOutcomeView>>(new Map());
  const lastEventAtRef = useRef<Map<number, number>>(new Map());
  const lastSeqSeenRef = useRef<Map<string, { attemptId: number; seq: number }>>(new Map());
  const lastStageAnnouncedRef = useRef<Map<number, string>>(new Map());

  const [scrollEl, setScrollEl] = useState<HTMLDivElement | null>(null);
  const emptyActionRef = useRef<HTMLButtonElement | null>(null);
  const pendingFocusJobRef = useRef<number | "empty" | null>(null);

  useEffect(() => {
    void refreshJobs().catch(() => {});
    void refreshTriage().catch(() => {});
  }, [refreshJobs, refreshTriage]);

  // Capture sticky fallback notices, smoothed ETAs, outcomes, and event timestamps
  // before the next rAF flushes the visual snapshot.
  useEffect(() => {
    pendingStreamsRef.current = bridge.streams;
    const now = Date.now();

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
      if (payload?.kind === "batchFinished") {
        for (const outcome of payload.report.outcomes) {
          outcomesByJobRef.current.set(outcome.jobId, outcome);
        }
        continue;
      }
      if (payload?.kind === "batchProgress" && stream.jobId !== null) {
        const jobId = stream.jobId;
        lastEventAtRef.current.set(jobId, now);
        const event = payload.event;
        const isFallback =
          event.stage === "restoring" &&
          typeof event.message === "string" &&
          event.message.length > 0;
        if (isFallback) {
          fallbackNoticesRef.current.set(jobId, {
            attemptId: stream.attemptId,
            reason: event.message!,
          });
          etaByJobRef.current.set(jobId, {
            attemptId: stream.attemptId,
            smoothedSeconds: null,
            hadFallback: true,
          });
        } else {
          const prevEta = etaByJobRef.current.get(jobId);
          const resetEta =
            !prevEta ||
            prevEta.attemptId !== stream.attemptId ||
            (prevEta.hadFallback && prevEta.smoothedSeconds === null);
          const nextSmoothed = smoothEta(
            resetEta ? null : prevEta.smoothedSeconds,
            event.etaSeconds,
            resetEta,
          );
          etaByJobRef.current.set(jobId, {
            attemptId: stream.attemptId,
            smoothedSeconds: nextSmoothed,
            hadFallback: Boolean(prevEta?.hadFallback && prevEta.attemptId === stream.attemptId),
          });
        }
      }
    }

    if (rafRef.current === null) {
      const schedule =
        typeof window.requestAnimationFrame === "function"
          ? window.requestAnimationFrame.bind(window)
          : (cb: FrameRequestCallback) => window.setTimeout(() => cb(performance.now()), 0);
      rafRef.current = schedule(() => {
        rafRef.current = null;
        setRenderedStreams(pendingStreamsRef.current);
      });
    }
  }, [bridge.streams]);

  useEffect(() => {
    return () => {
      if (rafRef.current !== null) {
        if (typeof window.cancelAnimationFrame === "function") {
          window.cancelAnimationFrame(rafRef.current);
        } else {
          window.clearTimeout(rafRef.current);
        }
      }
    };
  }, []);

  const triageByPath = useMemo(() => {
    const map = new Map<string, TriageView>();
    for (const row of triageItems) {
      map.set(row.path, row);
    }
    return map;
  }, [triageItems]);

  const { items, counts, knownDbPaths } = useMemo(
    () =>
      deriveQueueItems({
        jobs,
        triageByPath,
        streams: renderedStreams,
        fallbackNotices: fallbackNoticesRef.current,
        etaByJob: etaByJobRef.current,
        outcomesByJob: outcomesByJobRef.current,
        appDevice: appState?.device ?? null,
        stalledJobIds,
      }),
    [jobs, triageByPath, renderedStreams, appState?.device, stalledJobIds],
  );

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

  const batchRunning =
    appState?.running.some((entry) => entry.kind === "batch") ?? false;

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

  // eslint-disable-next-line react-hooks/incompatible-library
  const virtualizer = useVirtualizer({
    count: listItems.length,
    getScrollElement: () => scrollEl,
    getItemKey: (index) => listItems[index]?.id ?? index,
    estimateSize: (index) => (listItems[index]?.bucket === "failed" ? 124 : 52),
    overscan: 6,
    initialRect: { width: 800, height: 480 },
  });

  // Restore focus after a cancel moves the job out of the list.
  useEffect(() => {
    const target = pendingFocusJobRef.current;
    if (target === null) {
      return;
    }
    pendingFocusJobRef.current = null;
    if (target === "empty") {
      emptyActionRef.current?.focus();
      return;
    }
    const el = document.querySelector<HTMLElement>(`[data-job-id='${target}']`);
    if (el) {
      el.focus();
    } else {
      document.getElementById("heading-queue")?.focus();
    }
  }, [jobs, visibleItems]);

  const handleCancelJob = useCallback(
    async (jobId: number) => {
      setBannerError(null);
      const currentIdx = visibleItems.findIndex((item) => item.id === jobId);
      const nextItem =
        currentIdx >= 0
          ? visibleItems[currentIdx + 1] ?? visibleItems[currentIdx - 1] ?? null
          : null;
      pendingFocusJobRef.current = nextItem ? nextItem.id : "empty";
      try {
        await commands.cancelJob(jobId);
        await refreshJobs();
      } catch (caught: unknown) {
        pendingFocusJobRef.current = null;
        if (isCommandError(caught)) {
          setBannerError(caught);
        }
      }
    },
    [visibleItems, refreshJobs],
  );

  const handleCancelAll = useCallback(async () => {
    setConfirmCancelAll(false);
    setBannerError(null);
    try {
      await commands.cancelBatch();
      await refreshJobs();
    } catch (caught: unknown) {
      if (isCommandError(caught)) {
        setBannerError(caught);
      }
    }
  }, [refreshJobs]);

  const handleRetry = useCallback(
    async (jobId: number) => {
      setBannerError(null);
      try {
        await retryJob(jobId);
        await refreshJobs();
      } catch (caught: unknown) {
        if (isCommandError(caught)) {
          setBannerError(caught);
        }
      }
    },
    [retryJob, refreshJobs],
  );

  const handleReconnect = useCallback(async () => {
    setBannerError(null);
    const now = Date.now();
    for (const id of activeIds) {
      lastEventAtRef.current.set(id, now);
    }
    setStalledJobIds(new Set());
    try {
      await attachBatch();
    } catch (caught: unknown) {
      if (isCommandError(caught)) {
        setBannerError(caught);
      }
    }
  }, [activeIds, attachBatch]);

  const handleOpenLocation = useCallback(
    async (jobId: number, path: string) => {
      if (!knownDbPaths.has(path)) {
        setLocationErrors((prev) => ({
          ...prev,
          [jobId]: "File location is not stored in the job database.",
        }));
        return;
      }
      setLocationErrors((prev) => {
        if (!(jobId in prev)) {
          return prev;
        }
        const next = { ...prev };
        delete next[jobId];
        return next;
      });
      try {
        await revealItemInDir(path);
      } catch {
        setLocationErrors((prev) => ({
          ...prev,
          [jobId]: "Could not open file location.",
        }));
      }
    },
    [knownDbPaths],
  );

  const hasCancellable = counts.active + counts.waiting > 0;

  return (
    <section className="screen queue-screen" aria-labelledby="heading-queue">
      <header className="screen-header queue-header">
        <div className="queue-header-left">
          <h1 id="heading-queue" className="screen-title" tabIndex={-1}>
            Queue
          </h1>
          <div className="queue-chip-group" role="group" aria-label="Job filters">
            {FILTER_CHIPS.map((chip) => {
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
        </div>
        <button
          type="button"
          className="btn btn-danger queue-cancel-all"
          disabled={!hasCancellable}
          onClick={() => setConfirmCancelAll(true)}
        >
          Cancel all
        </button>
      </header>

      <div className="sr-only" role="status" aria-live="polite" aria-atomic="true">
        {announcement}
      </div>

      {bannerError ? (
        <div className="panel error-banner" role="alert">
          <p className="body-text">{bannerError.message}</p>
          <details className="disclosure">
            <summary className="disclosure-summary">Details</summary>
            <pre className="detail-pre mono">{bannerError.detail}</pre>
          </details>
        </div>
      ) : null}

      {items.length === 0 ? (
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
            const hasStream = Boolean(renderedStreams[`batch:${item.id}`]);
            return (
              <ActiveJobCard
                key={item.id}
                item={item}
                isConnecting={batchRunning && !hasStream}
                onCancel={(id) => void handleCancelJob(id)}
                onReconnect={() => void handleReconnect()}
                onOpenLocation={(id, path) => void handleOpenLocation(id, path)}
                locationError={locationErrors[item.id] ?? null}
              />
            );
          })}

          {listItems.length > 0 ? (
            <div
              ref={setScrollEl}
              className="queue-list-viewport"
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
                        onCancel={(id) => void handleCancelJob(id)}
                        onRetry={(id) => void handleRetry(id)}
                        onOpenLocation={(id, path) => void handleOpenLocation(id, path)}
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
