// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import type { BridgeEventPayload, Envelope, RunKind } from "../bindings";

/**
 * One tracked event stream. Attempt IDs are numbers that rise within one
 * process, and the reducer needs that order. An event with an older
 * attempt ID than the current one is dropped. An event whose sequence
 * number is not newer than the last applied one is dropped too. A new
 * attempt starts a fresh sequence and a fresh stage map, so its first
 * event is always accepted. The envelope run kind picks the stream:
 * scan and cuda each have one stream, batch events key by job ID, and
 * whole-batch events (the finished report, a failed run) key by null.
 */
export interface TrackedStream {
  key: string;
  jobId: number | null;
  attemptId: number;
  lastSeq: number;
  latest: Envelope | null;
  latestByStage: Record<string, Envelope>;
  fallbackMessage: string | null;
  /** Wall time in ms when the latest event reached the page. */
  receivedAtMs?: number;
}

export interface BridgeState {
  processStartId: number | null;
  streams: Record<string, TrackedStream>;
}

export function createBridgeState(): BridgeState {
  return { processStartId: null, streams: {} };
}

function streamKey(event: Envelope): string {
  switch (event.runKind) {
    case "scan":
      return "scan";
    case "cuda":
      return "cuda";
    case "batch":
      return `batch:${event.jobId ?? "null"}`;
    case "benchmark":
      return "benchmark";
    default: {
      const unreachable: never = event.runKind;
      throw new Error(`Unknown run kind: ${String(unreachable)}`);
    }
  }
}

function eventMessage(event: Envelope): string | null {
  if (event.payload.kind !== "batchProgress") {
    return null;
  }
  // The core sends a message on the fallback notice and on endings.
  // The notice is the restoring report with no chunk and no device.
  // Endings carry their reason text in the same field and must not
  // read as a fallback. Stage, chunk, and device facts decide here.
  // The message words never decide.
  const progress = event.payload.event;
  const isFallbackNotice =
    progress.stage === "restoring" &&
    (progress.chunk === null || progress.chunk === undefined) &&
    (progress.device === null || progress.device === undefined);
  return isFallbackNotice ? (progress.message ?? null) : null;
}

/**
 * Apply one envelope. Drops an event from an older attempt and an event
 * with an old sequence number. Returns the same state when it drops.
 */
export function applyEnvelope(
  state: BridgeState,
  event: Envelope,
  receivedAtMs: number = Date.now(),
): BridgeState {
  const key = streamKey(event);
  const tracked = state.streams[key];
  if (tracked) {
    if (event.attemptId < tracked.attemptId) {
      return state;
    }
    if (event.attemptId === tracked.attemptId && event.seq <= tracked.lastSeq) {
      return state;
    }
  }
  const freshAttempt = !tracked || event.attemptId > tracked.attemptId;
  const message = eventMessage(event);
  const next: TrackedStream = {
    key,
    jobId: event.jobId ?? null,
    attemptId: event.attemptId,
    lastSeq: event.seq,
    latest: event,
    latestByStage: {
      ...(freshAttempt ? {} : tracked.latestByStage),
      [event.stage]: event,
    },
    fallbackMessage: freshAttempt
      ? message
      : (message ?? tracked.fallbackMessage),
    receivedAtMs,
  };
  return {
    processStartId: state.processStartId,
    streams: { ...state.streams, [key]: next },
  };
}

/**
 * Adopt the process start ID from an app state snapshot. The same ID
 * keeps every stream. A changed ID means the core restarted and attempt
 * numbers restart too, so every stream drops.
 */
export function applySnapshot(
  state: BridgeState,
  processStartId: number,
): BridgeState {
  if (state.processStartId === processStartId) {
    return state;
  }
  if (state.processStartId === null) {
    return { processStartId, streams: state.streams };
  }
  return { processStartId, streams: {} };
}

/**
 * Whether a running entry keeps the Restart button inactive. A speed
 * test entry counts for nothing here. No event stream clears it, so
 * after a reload its snapshot entry can outlive the test. The backend
 * refuses a restart while a speed test holds its claim. A missing
 * entry therefore never restarts over live work.
 */
export function hasRestartBlockingRun(
  running: readonly { kind: RunKind }[],
): boolean {
  return running.some((run) => run.kind !== "benchmark");
}

export type { BridgeEventPayload, Envelope };
