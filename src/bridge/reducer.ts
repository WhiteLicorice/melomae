import type {
  BridgeEventPayload_Serialize,
  Envelope_Serialize,
} from "../bindings";

/**
 * One tracked event stream. Attempt IDs are numbers that rise within one
 * process, and the reducer needs that order. An event with an older
 * attempt ID than the current one is dropped. An event whose sequence
 * number is not newer than the last applied one is dropped too. A new
 * attempt starts a fresh sequence, so its first event is always accepted.
 */
export interface TrackedStream {
  key: string;
  jobId: number | null;
  attemptId: number;
  lastSeq: number;
  latest: Envelope_Serialize | null;
  latestByStage: Record<string, Envelope_Serialize>;
}

export interface BridgeState {
  processStartId: number | null;
  streams: Record<string, TrackedStream>;
}

export function createBridgeState(): BridgeState {
  return { processStartId: null, streams: {} };
}

function streamKey(
  state: BridgeState,
  event: Envelope_Serialize,
): string {
  const kind: BridgeEventPayload_Serialize["kind"] = event.payload.kind;
  if (kind === "failed") {
    const match = Object.values(state.streams).find(
      (stream) => stream.attemptId === event.attemptId,
    );
    if (match) {
      return match.key;
    }
    return `batch:${event.jobId ?? "null"}`;
  }
  if (kind === "scanProgress" || kind === "scanFinished") {
    return "scan";
  }
  if (kind === "cudaProgress" || kind === "cudaFinished") {
    return "cuda";
  }
  return `batch:${event.jobId ?? "null"}`;
}

/**
 * Apply one envelope. Drops an event from an older attempt and an event
 * with an old sequence number. Returns the same state when it drops.
 */
export function applyEnvelope(
  state: BridgeState,
  event: Envelope_Serialize,
): BridgeState {
  const key = streamKey(state, event);
  const tracked = state.streams[key];
  if (tracked) {
    if (event.attemptId < tracked.attemptId) {
      return state;
    }
    if (event.attemptId === tracked.attemptId && event.seq <= tracked.lastSeq) {
      return state;
    }
  }
  const next: TrackedStream = {
    key,
    jobId: event.jobId,
    attemptId: event.attemptId,
    lastSeq: event.seq,
    latest: event,
    latestByStage: {
      ...(tracked?.latestByStage ?? {}),
      [event.stage]: event,
    },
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
