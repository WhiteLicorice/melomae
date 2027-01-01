// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import { describe, expect, it } from "vitest";

import type { Envelope } from "../bindings";
import {
  applyEnvelope,
  applySnapshot,
  createBridgeState,
} from "./reducer";

type TestEnvelope = Envelope;

function batchEvent(
  jobId: number,
  attemptId: number,
  seq: number,
  chunk: number,
  stage = "restoring",
): TestEnvelope {
  return {
    jobId,
    runKind: "batch",
    attemptId,
    seq,
    stage,
    payload: {
      kind: "batchProgress",
      event: {
        jobId,
        stage,
        chunk,
        chunks: 10,
        channel: 0,
        etaSeconds: null,
        message: null,
      },
    },
  } as unknown as TestEnvelope;
}

function scanEvent(attemptId: number, seq: number): TestEnvelope {
  return {
    jobId: null,
    runKind: "scan",
    attemptId,
    seq,
    stage: "scanning",
    payload: {
      kind: "scanProgress",
      progress: { kind: "visiting", found: null, done: 3, total: 9 },
    },
  } as unknown as TestEnvelope;
}

function latestChunk(state: ReturnType<typeof createBridgeState>, jobId: number) {
  const stream = state.streams[`batch:${jobId}`];
  const payload = stream?.latest?.payload as
    | { event?: { chunk?: number | null } }
    | undefined;
  return payload?.event?.chunk ?? null;
}

describe("bridge reducer", () => {
  it("holds the newest event and drops an old sequence number", () => {
    let state = createBridgeState();
    state = applyEnvelope(state, batchEvent(9, 1, 2, 2));
    const before = state;
    state = applyEnvelope(state, batchEvent(9, 1, 1, 1));
    expect(state).toBe(before);
    expect(latestChunk(state, 9)).toBe(2);
    state = applyEnvelope(state, batchEvent(9, 1, 3, 3));
    expect(latestChunk(state, 9)).toBe(3);
  });

  it("drops a late event from a cancelled attempt and accepts the new attempt", () => {
    let state = createBridgeState();
    state = applyEnvelope(state, batchEvent(9, 1, 4, 4));
    state = applyEnvelope(state, batchEvent(9, 2, 1, 0));
    expect(latestChunk(state, 9)).toBe(0);
    const before = state;
    state = applyEnvelope(state, batchEvent(9, 1, 99, 9));
    expect(state).toBe(before);
    expect(latestChunk(state, 9)).toBe(0);
  });

  it("keeps scan and batch streams apart", () => {
    let state = createBridgeState();
    state = applyEnvelope(state, scanEvent(1, 10));
    state = applyEnvelope(state, batchEvent(9, 1, 1, 1));
    expect(state.streams["scan"]?.latest?.seq).toBe(10);
    expect(latestChunk(state, 9)).toBe(1);
    const before = state;
    state = applyEnvelope(state, scanEvent(1, 9));
    expect(state).toBe(before);
  });

  it("resets when the process start id changes and keeps state when it does not", () => {
    let state = applySnapshot(createBridgeState(), 4242);
    state = applyEnvelope(state, batchEvent(9, 1, 1, 1));
    const kept = applySnapshot(state, 4242);
    expect(kept).toBe(state);
    const reset = applySnapshot(state, 777);
    expect(reset.processStartId).toBe(777);
    expect(reset.streams).toEqual({});
    const restarted = applyEnvelope(reset, batchEvent(9, 1, 1, 0));
    expect(latestChunk(restarted, 9)).toBe(0);
  });

  it("starts the stage map fresh on a new attempt", () => {
    let state = createBridgeState();
    state = applyEnvelope(state, batchEvent(9, 1, 1, 1, "restoring"));
    state = applyEnvelope(state, batchEvent(9, 1, 2, 2, "encoding"));
    state = applyEnvelope(state, batchEvent(9, 2, 1, 0, "restoring"));
    const stream = state.streams["batch:9"];
    expect(stream?.latestByStage["restoring"]?.seq).toBe(1);
    expect(stream?.latestByStage["encoding"]).toBeUndefined();
  });

  it("routes a failed event by its run kind", () => {
    let state = createBridgeState();
    state = applyEnvelope(state, batchEvent(9, 7, 1, 1));
    const failed = {
      jobId: null,
      runKind: "batch",
      attemptId: 7,
      seq: 2,
      stage: "failed",
      payload: {
        kind: "failed",
        error: { code: "worker_failed", message: "Stopped.", detail: "raw" },
      },
    } as unknown as TestEnvelope;
    state = applyEnvelope(state, failed);
    expect(state.streams["batch:null"]?.latest?.stage).toBe("failed");
    expect(state.streams["batch:9"]?.latest?.stage).toBe("restoring");
    expect(state.streams["scan"]).toBeUndefined();
  });

  it("keeps the last event of each stage for the stream", () => {
    let state = createBridgeState();
    state = applyEnvelope(state, batchEvent(9, 1, 1, 1, "restoring"));
    state = applyEnvelope(state, batchEvent(9, 1, 2, 2, "encoding"));
    const stream = state.streams["batch:9"];
    expect(stream?.latestByStage["restoring"]?.seq).toBe(1);
    expect(stream?.latestByStage["encoding"]?.seq).toBe(2);
    expect(stream?.latest?.seq).toBe(2);
  });

  it("keeps fallbackMessage sticky across chunks and resets it on a new attempt", () => {
    let state = createBridgeState();
    const fallbackNotice = {
      jobId: 9,
      runKind: "batch",
      attemptId: 1,
      seq: 1,
      stage: "restoring",
      payload: {
        kind: "batchProgress",
        event: {
          jobId: 9,
          stage: "restoring",
          chunk: null,
          chunks: null,
          channel: null,
          etaSeconds: null,
          message: "the GPU restore failed: no provider. Falling back to the CPU.",
        },
      },
    } as unknown as TestEnvelope;
    state = applyEnvelope(state, fallbackNotice);
    expect(state.streams["batch:9"]?.fallbackMessage).toBe(
      "the GPU restore failed: no provider. Falling back to the CPU.",
    );

    // Next restoring chunk has message: null and must not clear fallbackMessage.
    state = applyEnvelope(state, batchEvent(9, 1, 2, 0, "restoring"));
    expect(state.streams["batch:9"]?.fallbackMessage).toBe(
      "the GPU restore failed: no provider. Falling back to the CPU.",
    );

    // A fresh attempt resets fallbackMessage.
    state = applyEnvelope(state, batchEvent(9, 2, 1, 0, "restoring"));
    expect(state.streams["batch:9"]?.fallbackMessage).toBeNull();
  });

  function progressEnvelope(
    stage: string,
    message: string | null,
    extra: { chunk?: number | null; device?: string | null } = {},
  ): TestEnvelope {
    return {
      jobId: 9,
      runKind: "batch",
      attemptId: 1,
      seq: 5,
      stage,
      payload: {
        kind: "batchProgress",
        event: {
          jobId: 9,
          stage,
          chunk: extra.chunk ?? null,
          chunks: null,
          channel: null,
          etaSeconds: null,
          message,
          device: extra.device ?? null,
        },
      },
    } as unknown as TestEnvelope;
  }

  it("does not store an ending message as a fallback", () => {
    const endings: Array<[string, string]> = [
      ["failed", "D:\\a.mp3: no suitable format reader found"],
      ["skipped", "exists already"],
      ["cancelled", "cancelled by the user"],
      ["done", "finished with a tag warning"],
    ];
    for (const [stage, message] of endings) {
      const state = applyEnvelope(createBridgeState(), progressEnvelope(stage, message));
      expect(state.streams["batch:9"]?.fallbackMessage).toBeNull();
    }
  });

  it("does not store a non-fallback stage message as a fallback", () => {
    const decoding = applyEnvelope(
      createBridgeState(),
      progressEnvelope("decoding", "reading the file"),
    );
    expect(decoding.streams["batch:9"]?.fallbackMessage).toBeNull();

    const chunkReport = applyEnvelope(
      createBridgeState(),
      progressEnvelope("restoring", "half-way note", { chunk: 3, device: "cpu" }),
    );
    expect(chunkReport.streams["batch:9"]?.fallbackMessage).toBeNull();
  });

  it("does not store a restoring message with a chunk and no device as a fallback", () => {
    const withChunk = applyEnvelope(
      createBridgeState(),
      progressEnvelope("restoring", "half-way note", { chunk: 3 }),
    );
    expect(withChunk.streams["batch:9"]?.fallbackMessage).toBeNull();
  });

  it("does not store a restoring message with a device and no chunk as a fallback", () => {
    const withDevice = applyEnvelope(
      createBridgeState(),
      progressEnvelope("restoring", "half-way note", { device: "cpu" }),
    );
    expect(withDevice.streams["batch:9"]?.fallbackMessage).toBeNull();
  });

  it("keeps a real fallback notice when the job then fails", () => {
    let state = createBridgeState();
    state = applyEnvelope(
      state,
      progressEnvelope("restoring", "the GPU restore failed: boom. Falling back to the CPU."),
    );
    expect(state.streams["batch:9"]?.fallbackMessage).toBe(
      "the GPU restore failed: boom. Falling back to the CPU.",
    );
    const failed = {
      ...progressEnvelope("failed", "encode blew up"),
      seq: 6,
    } as unknown as TestEnvelope;
    state = applyEnvelope(state, failed);
    expect(state.streams["batch:9"]?.fallbackMessage).toBe(
      "the GPU restore failed: boom. Falling back to the CPU.",
    );
  });
});
