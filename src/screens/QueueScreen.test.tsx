// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { StrictMode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type {
  AppStateView,
  BatchReportView,
  Envelope,
  JobOutcomeView,
  JobView,
  TriageView,
} from "../bindings";
import { AppStateProvider } from "../bridge/AppStateProvider";
import { QueueScreen } from "./QueueScreen";

const invokeMock = vi.hoisted(() => vi.fn());
const createdChannels = vi.hoisted(
  () => [] as Array<{ onmessage: ((e: Envelope) => void) | null }>,
);

vi.mock("@tauri-apps/api/core", () => ({
  invoke: invokeMock,
  Channel: class {
    onmessage: ((e: Envelope) => void) | null = null;
    constructor() {
      createdChannels.push(this);
    }
  },
}));

function makeAppState(overrides?: Partial<AppStateView>): AppStateView {
  return {
    processStartId: 100,
    recovery: null,
    recoveryPending: false,
    pendingJobs: [],
    running: [],
    settings: {
      outputFolder: "D:\\Out",
      outputFormat: "flac",
      mp3Bitrate: 320,
      oggBitrate: 320,
      opusBitrate: 256,
      restoreDefault: true,
      device: "auto",
      volumeMatching: true,
      theme: "system",
      invalidKeys: [],
    },
    device: { configured: "auto", gpuAvailable: true, nvidiaGpu: true },
    model: {
      state: "ready",
      path: "apollo.onnx",
      expectedSha256: "pin",
      actualSha256: "pin",
    },
    cuda: {
      consent: "accepted",
      agreements: [],
      otherComponents: [],
      installed: true,
      libDir: "C:\\cuda",
      restartNeeded: false,
    },
    ...overrides,
  };
}

function makeJob(overrides: Partial<JobView>): JobView {
  return {
    id: 1,
    inputPath: "D:\\Music\\track-01.mp3",
    outputPath: "D:\\Out\\track-01.flac",
    restoreEnabled: true,
    state: "queued",
    error: null,
    createdAt: 1700000000,
    verdict: "restore",
    settings: null,
    provenance: null,
    unsupportedFields: [],
    clamped: 0,
    ...overrides,
  };
}

function makeTriage(overrides: Partial<TriageView>): TriageView {
  return {
    path: "D:\\Music\\track-01.mp3",
    sizeBytes: 1000,
    modifiedAt: 1,
    container: "mp3",
    codec: "mp3",
    bitrateKbps: 128,
    sampleRateHz: 44100,
    bitDepth: null,
    durationSeconds: 240,
    spectralCutoffHz: 15800,
    verdict: "restore",
    reason: null,
    scannedAt: 1,
    ...overrides,
  };
}

function progressEvent(
  jobId: number,
  attemptId: number,
  seq: number,
  stage: Envelope["stage"],
  opts?: {
    chunk?: number | null;
    chunks?: number | null;
    channel?: number | null;
    channels?: number | null;
    etaSeconds?: number | null;
    message?: string | null;
    device?: "auto" | "cpu" | "gpu" | null;
  },
): Envelope {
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
        chunk: opts?.chunk ?? null,
        chunks: opts?.chunks ?? null,
        channel: opts?.channel ?? null,
        etaSeconds: opts?.etaSeconds ?? null,
        message: opts?.message ?? null,
        ...(opts?.channels !== undefined ? { channels: opts.channels } : {}),
        ...(opts?.device !== undefined ? { device: opts.device } : {}),
      } as Envelope["payload"] extends { kind: "batchProgress"; event: infer E } ? E : never,
    },
  };
}

function finishedEvent(attemptId: number, seq: number, outcomes: JobOutcomeView[]): Envelope {
  const report: BatchReportView = { outcomes, storeFailure: null };
  return {
    jobId: null,
    runKind: "batch",
    attemptId,
    seq,
    stage: "finished",
    payload: { kind: "batchFinished", report },
  };
}

function setupInvoke(opts: {
  appState?: AppStateView;
  jobs?: JobView[];
  triage?: TriageView[];
  cancelJob?: (jobId: number) => Promise<null>;
  cancelBatch?: () => Promise<null>;
  resumeBatch?: () => Promise<{ attemptId: number }>;
  retryJob?: (jobId: number) => Promise<{ attemptId: number; oldJobId: number }>;
  attachBatch?: () => Promise<number | null>;
  listJobs?: () => Promise<JobView[]>;
}) {
  const jobsRef = { current: opts.jobs ?? [] };
  const appStateRef = { current: opts.appState ?? makeAppState() };
  invokeMock.mockImplementation((command: string, args?: Record<string, unknown>) => {
    if (command === "get_app_state") return Promise.resolve(appStateRef.current);
    if (command === "list_jobs") {
      return opts.listJobs ? opts.listJobs() : Promise.resolve(jobsRef.current);
    }
    if (command === "list_triage_items") return Promise.resolve(opts.triage ?? []);
    if (command === "attach_batch") {
      return opts.attachBatch
        ? opts.attachBatch()
        : Promise.resolve(appStateRef.current.running[0]?.attemptId ?? null);
    }
    if (command === "cancel_job") {
      return opts.cancelJob
        ? opts.cancelJob(Number(args?.jobId))
        : Promise.resolve(null);
    }
    if (command === "cancel_batch") {
      return opts.cancelBatch ? opts.cancelBatch() : Promise.resolve(null);
    }
    if (command === "resume_batch") {
      if (opts.resumeBatch) {
        return opts.resumeBatch().then((ack) => {
          appStateRef.current = makeAppState({
            ...appStateRef.current,
            running: [{ kind: "batch", attemptId: ack.attemptId, lastSeq: 0 }],
          });
          return ack;
        });
      }
      return Promise.resolve({ attemptId: 77 });
    }
    if (command === "retry_job") {
      return opts.retryJob
        ? opts.retryJob(Number(args?.jobId))
        : Promise.resolve({ attemptId: 99, oldJobId: Number(args?.jobId) });
    }
    if (command === "reveal_job_output") {
      return Promise.resolve(null);
    }
    if (command === "open_link") {
      return Promise.resolve(null);
    }
    return Promise.reject(new Error(`Unexpected command: ${command}`));
  });
  return jobsRef;
}

function spyAnimationFrames() {
  const rafCallbacks: FrameRequestCallback[] = [];
  const rafSpy = vi.spyOn(window, "requestAnimationFrame").mockImplementation((cb) => {
    rafCallbacks.push(cb);
    return rafCallbacks.length;
  });
  const cafSpy = vi.spyOn(window, "cancelAnimationFrame").mockImplementation(() => {});
  return {
    flush: () => {
      while (rafCallbacks.length > 0) {
        const cb = rafCallbacks.shift()!;
        cb(0);
      }
    },
    restore: () => {
      rafSpy.mockRestore();
      cafSpy.mockRestore();
    },
  };
}

describe("QueueScreen", () => {
  const originalClientHeight = Object.getOwnPropertyDescriptor(
    HTMLElement.prototype,
    "clientHeight",
  );
  const originalClientWidth = Object.getOwnPropertyDescriptor(
    HTMLElement.prototype,
    "clientWidth",
  );
  const originalOffsetHeight = Object.getOwnPropertyDescriptor(
    HTMLElement.prototype,
    "offsetHeight",
  );

  beforeEach(() => {
    invokeMock.mockReset();
    createdChannels.length = 0;
    window.location.hash = "#/queue";
    // jsdom reports 0 for layout box dimensions; give the viewport and measured slots real sizes.
    Object.defineProperty(HTMLElement.prototype, "clientHeight", {
      configurable: true,
      get() {
        return this.classList?.contains("queue-list-viewport") ? 480 : 0;
      },
    });
    Object.defineProperty(HTMLElement.prototype, "clientWidth", {
      configurable: true,
      get() {
        return this.classList?.contains("queue-list-viewport") ? 800 : 0;
      },
    });
    Object.defineProperty(HTMLElement.prototype, "offsetHeight", {
      configurable: true,
      get() {
        return this.classList?.contains("queue-list-slot") ? 52 : 0;
      },
    });
  });

  afterEach(() => {
    if (originalOffsetHeight) {
      Object.defineProperty(HTMLElement.prototype, "offsetHeight", originalOffsetHeight);
    }
    if (originalClientHeight) {
      Object.defineProperty(HTMLElement.prototype, "clientHeight", originalClientHeight);
    }
    if (originalClientWidth) {
      Object.defineProperty(HTMLElement.prototype, "clientWidth", originalClientWidth);
    }
    cleanup();
    vi.useRealTimers();
  });

  it("renders the empty state with one button to Restore and no second sentence", async () => {
    setupInvoke({ jobs: [] });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );

    expect(await screen.findByText("No jobs")).toBeInTheDocument();
    expect(screen.queryByRole("group", { name: "Job filters" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Go to Restore" })).toBeInTheDocument();
    expect(screen.queryByText(/Add folders/i)).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Go to Restore" }));
    expect(window.location.hash).toBe("#/restore");
  });

  it("shows connecting state before the first event arrives for a running batch", async () => {
    setupInvoke({
      appState: makeAppState({
        running: [{ kind: "batch", attemptId: 5, lastSeq: 0 }],
      }),
      jobs: [makeJob({ id: 1, state: "restoring" })],
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );

    expect(await screen.findByText("Connecting")).toBeInTheDocument();
  });

  it("walks every stage, shows chunk n / m with progressbar role, and announces stage changes only once", async () => {
    setupInvoke({
      appState: makeAppState({
        running: [{ kind: "batch", attemptId: 7, lastSeq: 0 }],
      }),
      jobs: [makeJob({ id: 10, state: "queued", outputFormat: "mp3", bitrateKbps: 320 })],
      triage: [makeTriage({ path: "D:\\Music\\track-01.mp3", codec: "mp3", bitrateKbps: 128 })],
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );

    await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));
    const ch = createdChannels[0];

    act(() => {
      ch.onmessage?.(progressEvent(10, 7, 1, "decoding"));
    });
    const barReading = await screen.findByRole("progressbar");
    expect(barReading).not.toHaveAttribute("aria-valuenow");
    expect(barReading).toHaveAttribute("aria-valuetext", "Reading");
    const activeCard = screen.getByRole("article", { name: "track-01.mp3" });
    expect(within(activeCard).getAllByText("Reading")).toHaveLength(1);
    expect(screen.getByText("MP3 320")).toBeInTheDocument();
    expect(screen.getByText("Can restore")).toBeInTheDocument();

    const live = screen.getByRole("status", { hidden: false }).closest("[aria-live='polite']")
      ?? document.querySelector("[aria-live='polite']");
    expect(live?.textContent).toMatch(/Reading/);

    act(() => {
      ch.onmessage?.(
        progressEvent(10, 7, 2, "restoring", {
          channel: 0,
          channels: 2,
          chunk: 3,
          chunks: 12,
          etaSeconds: 660,
        }),
      );
    });
    await waitFor(() => {
      const bar = screen.getByRole("progressbar");
      expect(bar).toHaveAttribute("aria-valuenow", "17");
      expect(screen.getByText("4 / 24")).toBeInTheDocument();
      expect(screen.getByText("11 min")).toBeInTheDocument();
    });

    // Polite live region announces stage change, never chunk counts.
    await waitFor(() => {
      expect(live?.textContent).toMatch(/Restoring/);
    });
    expect(live?.textContent).not.toMatch(/4 \/ 24|17%/);

    // Channel 2 continues monotonically across the whole file with no "Ch 2" prefix.
    const liveAfterStage = live?.textContent;
    act(() => {
      ch.onmessage?.(
        progressEvent(10, 7, 3, "restoring", {
          channel: 1,
          channels: 2,
          chunk: 3,
          chunks: 12,
          etaSeconds: 600,
        }),
      );
    });
    await waitFor(() => {
      expect(screen.getByRole("progressbar")).toHaveAttribute("aria-valuenow", "67");
      expect(screen.getByText("16 / 24")).toBeInTheDocument();
    });
    expect(screen.queryByText(/Ch 2/)).not.toBeInTheDocument();
    expect(live?.textContent).toBe(liveAfterStage);

    act(() => {
      ch.onmessage?.(progressEvent(10, 7, 4, "encoding"));
    });
    await waitFor(() => {
      expect(screen.getByLabelText("Time left")).toHaveTextContent("—");
    });
    await waitFor(() => {
      const bar = screen.getByRole("progressbar");
      expect(bar).not.toHaveAttribute("aria-valuenow");
      expect(bar).toHaveAttribute("aria-valuetext", "Writing");
    });

    act(() => {
      ch.onmessage?.(progressEvent(10, 7, 5, "tagging"));
    });
    await waitFor(() => {
      const bar = screen.getByRole("progressbar");
      expect(bar).toHaveAttribute("aria-valuetext", "Tagging");
    });

    act(() => {
      ch.onmessage?.(progressEvent(10, 7, 6, "done"));
    });
    await waitFor(() => {
      const row = screen.getByLabelText("track-01.mp3");
      expect(within(row).getByText("Done")).toBeInTheDocument();
      expect(screen.getByRole("button", { name: /Done\s*1/i })).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: /Active/i })).not.toBeInTheDocument();
      expect(screen.queryByRole("button", { name: /Waiting/i })).not.toBeInTheDocument();
      expect(screen.queryByRole("button", { name: /Failed/i })).not.toBeInTheDocument();
      expect(screen.queryByRole("button", { name: /Cancelled/i })).not.toBeInTheDocument();
    });
  });

  it("handles a restore-off job without a restoring stage or GPU chip", async () => {
    setupInvoke({
      appState: makeAppState({
        running: [{ kind: "batch", attemptId: 2, lastSeq: 0 }],
      }),
      jobs: [makeJob({ id: 2, restoreEnabled: false, state: "queued" })],
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );

    await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));
    const ch = createdChannels[0];
    act(() => {
      ch.onmessage?.(progressEvent(2, 2, 1, "decoding"));
      ch.onmessage?.(progressEvent(2, 2, 2, "encoding"));
    });

    await waitFor(() => expect(screen.getByText("Encoded only")).toBeInTheDocument());
    expect(screen.queryByText("Restoring")).not.toBeInTheDocument();
  });

  it("keeps the GPU label on a finished row while the next song of the batch runs", async () => {
    setupInvoke({
      appState: makeAppState({
        running: [{ kind: "batch", attemptId: 8, lastSeq: 0 }],
      }),
      jobs: [
        makeJob({ id: 1, inputPath: "D:\\Music\\one.mp3", state: "queued" }),
        makeJob({ id: 2, inputPath: "D:\\Music\\two.mp3", state: "queued" }),
      ],
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );

    await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));
    const ch = createdChannels[0];
    act(() => {
      ch.onmessage?.(progressEvent(1, 8, 1, "decoding"));
      ch.onmessage?.(
        progressEvent(1, 8, 2, "restoring", {
          chunk: 0,
          chunks: 2,
          channel: 0,
          channels: 1,
          device: "gpu",
        }),
      );
      ch.onmessage?.(progressEvent(1, 8, 3, "encoding", { device: "gpu" }));
      ch.onmessage?.(progressEvent(1, 8, 4, "tagging", { device: "gpu" }));
      ch.onmessage?.(progressEvent(1, 8, 5, "done", { device: "gpu" }));
      ch.onmessage?.(progressEvent(2, 8, 6, "decoding"));
      ch.onmessage?.(
        progressEvent(2, 8, 7, "restoring", {
          chunk: 0,
          chunks: 2,
          channel: 0,
          channels: 1,
          device: "gpu",
        }),
      );
    });

    await waitFor(() => {
      const firstRow = screen.getByLabelText("one.mp3");
      expect(within(firstRow).getByText("Done")).toBeInTheDocument();
      expect(within(firstRow).getByText("GPU")).toBeInTheDocument();
      const secondCard = screen.getByRole("article", { name: "two.mp3" });
      expect(within(secondCard).getByText("GPU")).toBeInTheDocument();
    });
  });

  it("shows caution chip when GPU falls back to CPU and keeps technical reason behind Details", async () => {
    setupInvoke({
      appState: makeAppState({
        running: [{ kind: "batch", attemptId: 3, lastSeq: 0 }],
      }),
      jobs: [makeJob({ id: 3, state: "restoring" })],
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );

    await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));
    const ch = createdChannels[0];

    act(() => {
      ch.onmessage?.(progressEvent(3, 3, 1, "restoring", { chunk: 1, chunks: 12, etaSeconds: 120 }));
      ch.onmessage?.(
        progressEvent(3, 3, 2, "restoring", {
          message: "the GPU restore failed: CUDA out of memory. Falling back to the CPU.",
        }),
      );
      // Even in the same React batch, sticky fallbackMessage preserves the fallback chip
      // and the ETA jumps up to the CPU estimate.
      ch.onmessage?.(progressEvent(3, 3, 3, "restoring", { chunk: 0, chunks: 12, etaSeconds: 720 }));
    });

    expect(await screen.findByText("CPU instead of GPU")).toBeInTheDocument();
    expect(await screen.findByText("12 min")).toBeInTheDocument();
    const detailsBtn = screen.getByRole("button", { name: "Details" });
    expect(detailsBtn).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByText(/CUDA out of memory/)).not.toBeInTheDocument();
    fireEvent.click(detailsBtn);
    expect(detailsBtn).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByText(/CUDA out of memory/)).toBeInTheDocument();
  });

  it("shows clamped count and unsupported tag fields chips only when non-zero", async () => {
    setupInvoke({
      appState: makeAppState({
        running: [{ kind: "batch", attemptId: 4, lastSeq: 0 }],
      }),
      jobs: [
        makeJob({ id: 1, inputPath: "D:\\Music\\a.mp3", state: "done" }),
        makeJob({ id: 2, inputPath: "D:\\Music\\b.mp3", state: "done" }),
      ],
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );

    await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));
    act(() => {
      createdChannels[0].onmessage?.(
        finishedEvent(4, 1, [
          {
            jobId: 1,
            inputPath: "D:\\Music\\a.mp3",
            outputPath: "D:\\Out\\a.flac",
            result: "restored",
            error: null,
            skipReason: null,
            unsupportedFields: ["MY_CUSTOM_TAG", "OTHER_TAG"],
            clamped: 42,
            device: "cpu",
            fallbackReason: null,
            tagWarning: null,
          },
          {
            jobId: 2,
            inputPath: "D:\\Music\\b.mp3",
            outputPath: "D:\\Out\\b.flac",
            result: "restored",
            error: null,
            skipReason: null,
            unsupportedFields: [],
            clamped: 0,
            device: "cpu",
            fallbackReason: null,
            tagWarning: null,
          },
        ]),
      );
    });

    expect(await screen.findByText(/42 clamped/i)).toBeInTheDocument();
    expect(screen.getByText(/2 tag fields/i)).toBeInTheDocument();
    expect(screen.queryByText(/0 clamped/i)).not.toBeInTheDocument();
    expect(screen.queryByText(/0 tag fields/i)).not.toBeInTheDocument();
  });

  it("shows plain message first on failed job, then Retry, with raw error behind Details and Copy", async () => {
    const writeText = vi.fn(async () => {});
    Object.assign(navigator, { clipboard: { writeText } });
    const retrySpy = vi.fn(async () => ({ attemptId: 12, oldJobId: 8 }));
    setupInvoke({
      jobs: [
        makeJob({
          id: 8,
          state: "failed",
          error: "decode error: symphonia malformed packet 0xdead",
        }),
      ],
      retryJob: retrySpy,
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );

    const plainMsg = await screen.findByText(/Could not read this file/i);
    expect(plainMsg).toBeVisible();
    const retryBtn = screen.getByRole("button", { name: "Retry" });
    expect(
      plainMsg.compareDocumentPosition(retryBtn) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();

    const detailsBtn = screen.getByRole("button", { name: "Details" });
    expect(detailsBtn).toHaveAttribute("aria-expanded", "false");
    fireEvent.click(detailsBtn);
    expect(detailsBtn).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByText(/symphonia malformed packet 0xdead/)).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Copy" }));
    await waitFor(() =>
      expect(writeText).toHaveBeenCalledWith("decode error: symphonia malformed packet 0xdead"),
    );

    fireEvent.click(retryBtn);
    await waitFor(() => expect(retrySpy).toHaveBeenCalledWith(8));
  });

  it("shows Copy failed briefly in row and active card copy buttons when clipboard rejects", async () => {
    const writeText = vi.fn<() => Promise<void>>(async () => {
      throw new Error("clipboard denied");
    });
    Object.assign(navigator, { clipboard: { writeText } });
    setupInvoke({
      appState: makeAppState({
        running: [{ kind: "batch", attemptId: 33, lastSeq: 0 }],
      }),
      jobs: [
        makeJob({ id: 30, inputPath: "D:\\Music\\active.mp3", state: "restoring" }),
        makeJob({
          id: 31,
          inputPath: "D:\\Music\\broken.mp3",
          state: "failed",
          error: "decode error: bad frame",
        }),
      ],
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );

    await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));
    act(() => {
      createdChannels[0].onmessage?.(
        progressEvent(30, 33, 1, "restoring", {
          message: "CUDA out of memory. Falling back to the CPU.",
        }),
      );
    });

    const activeCard = await screen.findByRole("article", { name: "active.mp3" });
    fireEvent.click(await within(activeCard).findByRole("button", { name: "Details" }));
    fireEvent.click(within(activeCard).getByRole("button", { name: "Copy" }));
    expect(await within(activeCard).findByRole("button", { name: "Copy failed" })).toBeInTheDocument();

    const failedRow = screen.getByRole("article", { name: "broken.mp3" });
    fireEvent.click(within(failedRow).getByRole("button", { name: "Details" }));
    fireEvent.click(within(failedRow).getByRole("button", { name: "Copy" }));
    expect(await within(failedRow).findByRole("button", { name: "Copy failed" })).toBeInTheDocument();

    writeText.mockResolvedValueOnce(undefined);
    fireEvent.click(within(failedRow).getByRole("button", { name: "Copy failed" }));
    expect(await within(failedRow).findByRole("button", { name: "Copied" })).toBeInTheDocument();

    await waitFor(
      () => {
        expect(within(activeCard).getByRole("button", { name: "Copy" })).toBeInTheDocument();
        expect(within(failedRow).getByRole("button", { name: "Copy" })).toBeInTheDocument();
      },
      { timeout: 2500 },
    );
  });

  it("shows Copy failed when clipboard writeText throws synchronously", async () => {
    const writeText = vi.fn<() => Promise<void>>(() => {
      throw new Error("sync clipboard error");
    });
    Object.assign(navigator, { clipboard: { writeText } });
    setupInvoke({
      jobs: [
        makeJob({
          id: 32,
          inputPath: "D:\\Music\\sync-throw.mp3",
          state: "failed",
          error: "decode error: bad header",
        }),
      ],
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );

    const row = await screen.findByRole("article", { name: "sync-throw.mp3" });
    fireEvent.click(within(row).getByRole("button", { name: "Details" }));
    fireEvent.click(within(row).getByRole("button", { name: "Copy" }));
    expect(await within(row).findByRole("button", { name: "Copy failed" })).toBeInTheDocument();
  });

  it("detects a stalled event stream after 3 minutes and reconnects", async () => {
    vi.useFakeTimers();
    const attachSpy = vi.fn(async () => 11);
    setupInvoke({
      appState: makeAppState({
        running: [{ kind: "batch", attemptId: 11, lastSeq: 0 }],
      }),
      jobs: [makeJob({ id: 11, state: "restoring" })],
      attachBatch: attachSpy,
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );

    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });
    const ch = createdChannels[0];
    act(() => {
      ch.onmessage?.(progressEvent(11, 11, 1, "restoring", { chunk: 1, chunks: 10 }));
    });
    // Let AppStateProvider's rAF batch flush the incoming event at t=0.
    await act(async () => {
      vi.advanceTimersByTime(50);
    });
    await act(async () => {
      vi.advanceTimersByTime(60_000);
    });
    expect(screen.queryByText(/No updates/i)).not.toBeInTheDocument();

    await act(async () => {
      vi.advanceTimersByTime(140_000);
    });
    expect(screen.getByText("No updates (3 min)")).toBeInTheDocument();
    const reconnect = screen.getByRole("button", { name: "Reconnect" });
    fireEvent.click(reconnect);
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(attachSpy).toHaveBeenCalledTimes(2);
    expect(screen.queryByText("No updates (3 min)")).not.toBeInTheDocument();
  });

  it("keeps the stall label and Reconnect button when reconnect fails", async () => {
    vi.useFakeTimers();
    let attachCalls = 0;
    const attachSpy = vi.fn(async () => {
      attachCalls += 1;
      if (attachCalls >= 2) {
        throw new Error("channel closed");
      }
      return 11;
    });
    setupInvoke({
      appState: makeAppState({
        running: [{ kind: "batch", attemptId: 11, lastSeq: 0 }],
      }),
      jobs: [makeJob({ id: 11, state: "restoring" })],
      attachBatch: attachSpy,
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );

    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });
    act(() => {
      createdChannels[0].onmessage?.(progressEvent(11, 11, 1, "restoring", { chunk: 1, chunks: 10 }));
    });
    await act(async () => {
      vi.advanceTimersByTime(50);
    });
    await act(async () => {
      vi.advanceTimersByTime(190_000);
    });
    expect(screen.getByText("No updates (3 min)")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Reconnect" }));
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(attachSpy).toHaveBeenCalledTimes(2);
    expect(screen.getByRole("alert")).toHaveTextContent(
      "Could not reconnect to the batch. Try again.",
    );
    expect(screen.getByText("No updates (3 min)")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Reconnect" })).toBeInTheDocument();
  });

  it("reattaches and restores the running job state after a page reload", async () => {
    setupInvoke({
      appState: makeAppState({
        running: [{ kind: "batch", attemptId: 15, lastSeq: 3 }],
      }),
      jobs: [makeJob({ id: 15, state: "restoring" })],
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );

    await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));
    // Simulated replay emitted by Hub on attach_batch
    act(() => {
      createdChannels[0].onmessage?.(
        progressEvent(15, 15, 3, "restoring", {
          channels: 1,
          channel: 0,
          chunk: 7,
          chunks: 12,
          etaSeconds: 300,
        }),
      );
    });

    expect(await screen.findByText("8 / 12")).toBeInTheDocument();
    expect(screen.getByText("5 min")).toBeInTheDocument();
  });

  it("filters by count chips, cancels a job and moves focus, and confirms Cancel all", async () => {
    const jobsRef = setupInvoke({
      jobs: [
        makeJob({ id: 1, inputPath: "D:\\Music\\one.mp3", state: "restoring" }),
        makeJob({ id: 2, inputPath: "D:\\Music\\two.mp3", state: "queued" }),
        makeJob({ id: 3, inputPath: "D:\\Music\\three.mp3", state: "done" }),
        makeJob({ id: 4, inputPath: "D:\\Music\\four.mp3", state: "failed", error: "err" }),
        makeJob({ id: 5, inputPath: "D:\\Music\\five.mp3", state: "cancelled" }),
      ],
      cancelJob: async () => {
        jobsRef.current = jobsRef.current.map((j) =>
          j.id === 1 ? { ...j, state: "cancelled" } : j,
        );
        return null;
      },
      cancelBatch: async () => {
        jobsRef.current = jobsRef.current.map((j) =>
          j.state === "queued" || j.state === "restoring" ? { ...j, state: "cancelled" } : j,
        );
        return null;
      },
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );

    expect(await screen.findByText("one.mp3")).toBeInTheDocument();

    // Filter chips show counts; zero-count chips hide when the queue is non-empty.
    const failedChip = screen.getByRole("button", { name: /Failed\s*1/i });
    const cancelledRow = screen.getByLabelText("five.mp3");
    expect(within(cancelledRow).queryByRole("button", { name: "Open location" })).not.toBeInTheDocument();
    const failedRow = screen.getByLabelText("four.mp3");
    expect(within(failedRow).getByRole("button", { name: "Retry" }).className).toBe(
      within(cancelledRow).getByRole("button", { name: "Retry" }).className,
    );
    fireEvent.click(failedChip);
    expect(screen.getByText("four.mp3")).toBeInTheDocument();
    expect(screen.queryByText("two.mp3")).not.toBeInTheDocument();
    fireEvent.click(failedChip);
    expect(screen.getByText("two.mp3")).toBeInTheDocument();

    // Cancel active job and verify focus moves to next job.
    const cancelOne = screen.getAllByRole("button", { name: "Cancel" })[0];
    fireEvent.click(cancelOne);
    await waitFor(() => {
      expect(document.activeElement?.closest("[data-job-id='2']")).not.toBeNull();
    });

    // Cancel all opens confirmation dialog naming consequence in one sentence.
    fireEvent.click(screen.getByRole("button", { name: "Cancel all" }));
    const dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByText(/No partial output is kept/i)).toBeInTheDocument();
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel all" }));
    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith("cancel_batch", undefined, undefined);
    });
  });

  it("shows Continue when jobs wait after restart, shows errors, and hides Continue once running", async () => {
    let calls = 0;
    const resumeSpy = vi.fn(async () => {
      calls += 1;
      if (calls === 1) {
        throw {
          code: "model_missing",
          message: "The restore model is missing.",
          detail: "apollo.onnx not found at D:\\models\\apollo.onnx",
        };
      }
      return { attemptId: 42 };
    });
    setupInvoke({
      appState: makeAppState({ running: [] }),
      jobs: [
        makeJob({ id: 1, inputPath: "D:\\Music\\a.mp3", state: "queued" }),
        makeJob({ id: 2, inputPath: "D:\\Music\\b.mp3", state: "queued" }),
      ],
      resumeBatch: resumeSpy,
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );

    const continueBtn = await screen.findByRole("button", { name: "Continue" });
    expect(screen.getByRole("button", { name: "Cancel all" })).toBeEnabled();

    // First click fails (e.g. missing model): show error and keep Continue visible.
    fireEvent.click(continueBtn);
    expect(await screen.findByText("The restore model is missing.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Continue" })).toBeInTheDocument();

    // Second click succeeds: batch starts running and Continue disappears.
    fireEvent.click(screen.getByRole("button", { name: "Continue" }));
    await waitFor(() => {
      expect(resumeSpy).toHaveBeenCalledTimes(2);
      expect(screen.queryByRole("button", { name: "Continue" })).not.toBeInTheDocument();
    });
  });

  it("shows the system runtime alert with Microsoft and Try again on resume and retry", async () => {
    const missing = {
      code: "system_runtime_missing",
      message: "The Microsoft Visual C++ runtime is missing or too old.",
      detail:
        "Missing Microsoft Visual C++ runtime files: msvcp140.dll at C:\\Windows\\System32",
    };
    let resumeCalls = 0;
    const resumeSpy = vi.fn(async () => {
      resumeCalls += 1;
      if (resumeCalls === 1) {
        throw missing;
      }
      return { attemptId: 43 };
    });
    setupInvoke({
      appState: makeAppState({ running: [] }),
      jobs: [
        makeJob({ id: 1, inputPath: "D:\\Music\\waiting.mp3", state: "queued" }),
      ],
      resumeBatch: resumeSpy,
    });
    const first = render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    fireEvent.click(await screen.findByRole("button", { name: "Continue" }));
    expect(await screen.findByTestId("system-runtime-alert")).toBeInTheDocument();
    expect(screen.getByRole("alert")).toHaveTextContent(missing.message);
    expect(screen.getByRole("alert")).not.toHaveTextContent("msvcp140.dll");
    expect(screen.getByText("Details")).toBeInTheDocument();
    expect(screen.getByText(missing.detail)).toBeInTheDocument();
    const getBtn = screen.getByRole("button", {
      name: "Get it from Microsoft",
    });
    const tryBtn = screen.getByRole("button", { name: "Try again" });
    expect(getBtn).toHaveClass("btn", "btn-primary");
    expect(tryBtn).toHaveClass("btn");
    expect(tryBtn).not.toHaveClass("btn-primary");
    fireEvent.click(getBtn);
    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith(
        "open_link",
        { link: "vcRedist" },
        undefined,
      ),
    );
    fireEvent.click(tryBtn);
    await waitFor(() => expect(resumeSpy).toHaveBeenCalledTimes(2));
    first.unmount();

    let retryCalls = 0;
    const retrySpy = vi.fn(async () => {
      retryCalls += 1;
      if (retryCalls === 1) {
        throw missing;
      }
      return { attemptId: 44, oldJobId: 2 };
    });
    setupInvoke({
      appState: makeAppState({ running: [] }),
      jobs: [
        makeJob({
          id: 2,
          inputPath: "D:\\Music\\failed.mp3",
          state: "failed",
          error: "boom",
        }),
      ],
      retryJob: retrySpy,
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    fireEvent.click(await screen.findByRole("button", { name: "Retry" }));
    expect(await screen.findByTestId("system-runtime-alert")).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Get it from Microsoft" }),
    ).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    await waitFor(() => expect(retrySpy).toHaveBeenCalledTimes(2));
  });

  it("moves focus to the alert's first button when a list error appears with focus lost", async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") return Promise.resolve(makeAppState());
      if (command === "list_jobs") {
        return Promise.reject({
          code: "store_failed",
          message: "Could not load jobs.",
          detail: "sqlite busy on jobs table",
        });
      }
      if (command === "list_triage_items") return Promise.resolve([]);
      return Promise.resolve(null);
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    const retryBtn = await screen.findByRole("button", { name: "Try again" });
    await waitFor(() => expect(document.activeElement).toBe(retryBtn));
  });

  it("keeps focus off the page body after Try again when another error follows", async () => {
    const missing = {
      code: "system_runtime_missing",
      message: "The Microsoft Visual C++ runtime is missing or too old.",
      detail: "missing msvcp140.dll",
    };
    const other = {
      code: "output_folder_invalid",
      message: "The output folder D:\\Missing does not exist.",
      detail: "",
    };
    let rejectResume!: (error: unknown) => void;
    const resumeBatch = vi
      .fn()
      .mockRejectedValueOnce(missing)
      .mockImplementationOnce(
        () =>
          new Promise<{ attemptId: number }>((_resolve, reject) => {
            rejectResume = reject;
          }),
      );
    setupInvoke({
      appState: makeAppState({ running: [] }),
      jobs: [makeJob({ id: 1, inputPath: "D:\\Music\\waiting.mp3", state: "queued" })],
      resumeBatch,
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    fireEvent.click(await screen.findByRole("button", { name: "Continue" }));
    await screen.findByTestId("system-runtime-alert");
    const tryBtn = screen.getByRole("button", { name: "Try again" });
    tryBtn.focus();
    fireEvent.click(tryBtn);
    await waitFor(() => expect(resumeBatch).toHaveBeenCalledTimes(2));
    expect(document.activeElement).not.toBe(document.body);
    await act(async () => {
      rejectResume(other);
    });
    await waitFor(() =>
      expect(screen.getByRole("alert")).toHaveTextContent(other.message),
    );
    expect(document.activeElement).not.toBe(document.body);
    const alerts = document.querySelector(".queue-alerts");
    expect(alerts).not.toBeNull();
    expect(alerts!.contains(document.activeElement)).toBe(true);
  });

  it("renders jobsError with ErrorAlert and retries list_jobs on Try again", async () => {
    let fail = true;
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") return Promise.resolve(makeAppState());
      if (command === "list_jobs") {
        if (fail) {
          return Promise.reject({
            code: "store_failed",
            message: "Could not load jobs.",
            detail: "sqlite busy on jobs table",
          });
        }
        return Promise.resolve([makeJob({ id: 1, inputPath: "D:\\Music\\ok.mp3", state: "queued" })]);
      }
      if (command === "list_triage_items") return Promise.resolve([]);
      return Promise.resolve(null);
    });

    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );

    const alertMsg = await screen.findByRole("alert");
    expect(alertMsg).toHaveTextContent("Could not load jobs.");
    expect(alertMsg.tagName).toBe("P");
    const details = screen.getByText("Details").closest("details");
    expect(details).not.toHaveAttribute("open");
    expect(details?.textContent).toContain("sqlite busy on jobs table");

    fail = false;
    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByText("ok.mp3")).toBeInTheDocument();
  });

  it("opens file location by sending only the job ID to reveal_job_output", async () => {
    setupInvoke({
      jobs: [
        makeJob({
          id: 1,
          inputPath: "D:\\Music\\song.mp3",
          outputPath: "D:\\Out\\song.flac",
          state: "done",
        }),
      ],
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );

    const openBtn = await screen.findByRole("button", { name: "Open location" });
    fireEvent.click(openBtn);
    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith("reveal_job_output", { jobId: 1 }, undefined);
    });
  });

  it("keeps earlier batch outcomes when a second batch finishes", async () => {
    const jobsRef = setupInvoke({
      appState: makeAppState({ running: [{ kind: "batch", attemptId: 1, lastSeq: 0 }] }),
      jobs: [
        makeJob({ id: 1, inputPath: "D:\\Music\\one.mp3", state: "done" }),
        makeJob({ id: 2, inputPath: "D:\\Music\\two.mp3", state: "failed", error: "boom" }),
      ],
      retryJob: async () => {
        jobsRef.current = jobsRef.current.map((j) =>
          j.id === 2 ? { ...j, state: "done", error: null } : j,
        );
        return { attemptId: 2, oldJobId: 2 };
      },
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));
    const ch1 = createdChannels[0];
    act(() => {
      ch1.onmessage?.(
        finishedEvent(1, 1, [
          { jobId: 1, inputPath: "D:\\Music\\one.mp3", result: "restored", clamped: 7, unsupportedFields: ["LYRICS"], device: "cpu" },
        ]),
      );
    });
    expect(await screen.findByText("7 clamped")).toBeInTheDocument();
    expect(screen.getByText("1 tag fields")).toBeInTheDocument();

    // Start a real second batch attempt (attempt 2) so bridge.streams["batch:null"] is replaced.
    const channelsBefore = createdChannels.length;
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    await waitFor(() => expect(createdChannels.length).toBeGreaterThan(channelsBefore));
    const ch2 = createdChannels[createdChannels.length - 1];
    act(() => {
      ch2.onmessage?.(
        finishedEvent(2, 1, [
          { jobId: 2, inputPath: "D:\\Music\\two.mp3", result: "restored", clamped: 3, unsupportedFields: [], device: "gpu" },
        ]),
      );
    });
    await waitFor(() => {
      expect(screen.getByText("3 clamped")).toBeInTheDocument();
      expect(screen.getByText("7 clamped")).toBeInTheDocument();
      expect(screen.getByText("1 tag fields")).toBeInTheDocument();
    });
  });

  it("shows stored tag and clamp notes as soon as the song ends while the batch runs", async () => {
    const jobsRef = setupInvoke({
      appState: makeAppState({
        running: [{ kind: "batch", attemptId: 12, lastSeq: 0 }],
      }),
      jobs: [makeJob({ id: 1, inputPath: "D:\\Music\\note.mp3", state: "restoring" })],
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));
    await screen.findByRole("article", { name: "note.mp3" });

    jobsRef.current = [
      makeJob({
        id: 1,
        inputPath: "D:\\Music\\note.mp3",
        state: "done",
        unsupportedFields: ["DESCRIPTION", "DATE"],
        clamped: 7,
      }),
    ];
    act(() => {
      createdChannels[0].onmessage?.(progressEvent(1, 12, 1, "done"));
    });
    expect(await screen.findByText("7 clamped")).toBeInTheDocument();
    expect(screen.getByText("2 tag fields")).toBeInTheDocument();
  });

  it("shows stored tag and clamp notes after a restart", async () => {
    setupInvoke({
      jobs: [
        makeJob({
          id: 1,
          inputPath: "D:\\Music\\restarted.mp3",
          state: "done",
          unsupportedFields: ["DESCRIPTION"],
          clamped: 3,
        }),
      ],
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    expect(await screen.findByText("3 clamped")).toBeInTheDocument();
    expect(screen.getByText("1 tag fields")).toBeInTheDocument();
  });

  it("shows one row and one chip count after a retry of the same song", async () => {
    setupInvoke({
      jobs: [
        makeJob({
          id: 1,
          inputPath: "D:\\Music\\retried.mp3",
          outputPath: "D:\\Out\\retried.mp3",
          state: "cancelled",
        }),
        makeJob({
          id: 2,
          inputPath: "D:\\Music\\retried.mp3",
          outputPath: "D:\\Out\\retried.mp3",
          state: "cancelled",
        }),
      ],
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    expect(await screen.findByRole("button", { name: /Cancelled\s*1/i })).toBeInTheDocument();
    expect(screen.getAllByRole("article", { name: "retried.mp3" })).toHaveLength(1);
    expect(screen.getAllByRole("button", { name: "Retry" })).toHaveLength(1);
  });

  it("shows the failed reason as soon as the song ends while the batch runs", async () => {
    const raw = "decode error: invalid frame header";
    const jobsRef = setupInvoke({
      appState: makeAppState({
        running: [{ kind: "batch", attemptId: 20, lastSeq: 0 }],
      }),
      jobs: [makeJob({ id: 1, inputPath: "D:\\Music\\broken.mp3", state: "restoring" })],
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));
    await screen.findByRole("article", { name: "broken.mp3" });

    jobsRef.current = [
      makeJob({
        id: 1,
        inputPath: "D:\\Music\\broken.mp3",
        state: "failed",
        error: raw,
      }),
    ];
    act(() => {
      createdChannels[0].onmessage?.(
        progressEvent(1, 20, 1, "failed", { message: raw }),
      );
    });
    expect(
      await screen.findByText("Could not read this file. Check that it plays and try again."),
    ).toBeInTheDocument();
    expect(
      screen.queryByText("This file failed. Retry to run it again."),
    ).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Details" }));
    expect(screen.getByText(raw)).toBeInTheDocument();
  });

  it("shows the skipped reason as soon as the song ends while the batch runs", async () => {
    const jobsRef = setupInvoke({
      appState: makeAppState({
        running: [{ kind: "batch", attemptId: 21, lastSeq: 0 }],
      }),
      jobs: [makeJob({ id: 1, inputPath: "D:\\Music\\dup.mp3", state: "restoring" })],
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));
    await screen.findByRole("article", { name: "dup.mp3" });

    jobsRef.current = [
      makeJob({
        id: 1,
        inputPath: "D:\\Music\\dup.mp3",
        state: "done",
        skipReason: "exists already",
      }),
    ];
    act(() => {
      createdChannels[0].onmessage?.(progressEvent(1, 21, 1, "skipped"));
    });
    expect(await screen.findByText("exists already")).toBeInTheDocument();
    expect(screen.getByText("Skipped", { selector: ".status-chip" })).toBeInTheDocument();
  });

  it("shows the stored skipped and failed reasons after a restart", async () => {
    setupInvoke({
      jobs: [
        makeJob({
          id: 1,
          inputPath: "D:\\Music\\kept-skip.mp3",
          outputPath: "D:\\Out\\kept-skip.mp3",
          state: "done",
          skipReason: "exists already",
        }),
        makeJob({
          id: 2,
          inputPath: "D:\\Music\\kept-fail.mp3",
          outputPath: "D:\\Out\\kept-fail.mp3",
          state: "failed",
          error: "decode error: invalid frame header",
        }),
      ],
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    expect(await screen.findByText("exists already")).toBeInTheDocument();
    expect(
      await screen.findByText("Could not read this file. Check that it plays and try again."),
    ).toBeInTheDocument();
  });

  it("keeps focus off body when cancelling the only job", async () => {
    const jobsRef = setupInvoke({
      jobs: [makeJob({ id: 1, inputPath: "D:\\Music\\solo.mp3", state: "queued" })],
      cancelJob: async () => {
        jobsRef.current = [{ ...jobsRef.current[0], state: "cancelled" }];
        return null;
      },
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    const cancelBtn = await screen.findByRole("button", { name: "Cancel" });
    fireEvent.click(cancelBtn);
    await waitFor(() => {
      expect(document.activeElement).not.toBe(document.body);
      expect(document.activeElement?.closest("[data-job-id='1']")).not.toBeNull();
    });
  });

  it("guards double-click on Continue and hides it while resolving", async () => {
    let resolveResume!: (ack: { attemptId: number }) => void;
    const resumeSpy = vi.fn(
      () => new Promise<{ attemptId: number }>((res) => { resolveResume = res; }),
    );
    setupInvoke({
      appState: makeAppState({ running: [] }),
      jobs: [makeJob({ id: 1, state: "queued" })],
      resumeBatch: resumeSpy,
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    const btn = await screen.findByRole("button", { name: "Continue" });
    fireEvent.click(btn);
    fireEvent.click(btn);
    expect(resumeSpy).toHaveBeenCalledTimes(1);
    expect(btn).toHaveAttribute("aria-disabled", "true");
    expect(btn).not.toBeDisabled();
    await act(async () => {
      resolveResume({ attemptId: 99 });
      await Promise.resolve();
    });
    await waitFor(() => {
      expect(screen.queryByRole("button", { name: "Continue" })).not.toBeInTheDocument();
    });
  });

  it("brings Continue back when a resumed batch finishes before any snapshot shows it running", async () => {
    let jobs: JobView[] = [
      makeJob({ id: 1, inputPath: "D:\\Music\\fast.mp3", state: "queued" }),
    ];
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") return Promise.resolve(makeAppState({ running: [] }));
      if (command === "list_jobs") return Promise.resolve(jobs);
      if (command === "list_triage_items") return Promise.resolve([]);
      if (command === "resume_batch") return Promise.resolve({ attemptId: 88 });
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });

    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );

    const continueBtn = await screen.findByRole("button", { name: "Continue" });
    fireEvent.click(continueBtn);
    await waitFor(() => {
      expect(screen.queryByRole("button", { name: "Continue" })).not.toBeInTheDocument();
    });

    jobs = [
      makeJob({ id: 1, inputPath: "D:\\Music\\fast.mp3", state: "done" }),
      makeJob({ id: 2, inputPath: "D:\\Music\\next.mp3", state: "queued" }),
    ];
    const ch = createdChannels[createdChannels.length - 1];
    act(() => {
      ch.onmessage?.(
        finishedEvent(88, 1, [
          {
            jobId: 1,
            inputPath: "D:\\Music\\fast.mp3",
            outputPath: "D:\\Out\\fast.flac",
            result: "restored",
            error: null,
            skipReason: null,
            unsupportedFields: [],
            clamped: 0,
            device: "cpu",
            fallbackReason: null,
            tagWarning: null,
          },
        ]),
      );
    });

    expect(await screen.findByRole("button", { name: /Waiting\s*1/i })).toBeInTheDocument();
    expect(await screen.findByRole("button", { name: "Continue" })).toBeInTheDocument();
  });

  it("maps job_output_gone to plain text and hides the path behind Details", async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") return Promise.resolve(makeAppState());
      if (command === "list_jobs") {
        return Promise.resolve([
          makeJob({ id: 5, inputPath: "D:\\Music\\song.mp3", outputPath: "D:\\Out\\song.flac", state: "done" }),
        ]);
      }
      if (command === "list_triage_items") return Promise.resolve([]);
      if (command === "reveal_job_output") {
        return Promise.reject({
          code: "job_output_gone",
          message: "output file is gone: D:\\Out\\secret\\song.flac",
          detail: "output file is gone: D:\\Out\\secret\\song.flac",
        });
      }
      return Promise.resolve(null);
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    fireEvent.click(await screen.findByRole("button", { name: "Open location" }));
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(
      "Could not open file location. The output file is missing. Restore the file or run the job again.",
    );
    expect(alert.textContent).not.toContain("D:\\Out\\secret\\song.flac");
    fireEvent.click(screen.getByRole("button", { name: "Details" }));
    expect(screen.getByText(/D:\\Out\\secret\\song\.flac/)).toBeInTheDocument();
  });

  it("clears a location error for a job when a new batch report finishes it", async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") {
        return Promise.resolve(
          makeAppState({
            running: [{ kind: "batch", attemptId: 1, lastSeq: 0 }],
          }),
        );
      }
      if (command === "attach_batch") return Promise.resolve(1);
      if (command === "list_jobs") {
        return Promise.resolve([
          makeJob({
            id: 5,
            inputPath: "D:\\Music\\song.mp3",
            outputPath: "D:\\Out\\song.flac",
            state: "done",
          }),
        ]);
      }
      if (command === "list_triage_items") return Promise.resolve([]);
      if (command === "reveal_job_output") {
        return Promise.reject({
          code: "job_output_gone",
          message: "output file is gone",
          detail: "output file is gone",
        });
      }
      return Promise.resolve(null);
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    fireEvent.click(
      await screen.findByRole("button", { name: "Open location" }),
    );
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Could not open file location. The output file is missing. Restore the file or run the job again.",
    );
    await waitFor(() =>
      expect(createdChannels.length).toBeGreaterThanOrEqual(1),
    );
    const ch = createdChannels[0];
    act(() => {
      ch.onmessage?.(
        finishedEvent(1, 2, [
          {
            jobId: 5,
            inputPath: "D:\\Music\\song.mp3",
            outputPath: "D:\\Out\\song.flac",
            result: "restored",
            error: null,
            skipReason: null,
            unsupportedFields: [],
            clamped: 0,
            device: "cpu",
            fallbackReason: null,
            tagWarning: null,
          },
        ]),
      );
    });
    await waitFor(() =>
      expect(screen.queryByRole("alert")).not.toBeInTheDocument(),
    );
  });

  it("clears a location error when the job is retried", async () => {
    let jobs: JobView[] = [
      makeJob({
        id: 5,
        inputPath: "D:\\Music\\song.mp3",
        outputPath: "D:\\Out\\song.flac",
        state: "done",
      }),
    ];
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") {
        return Promise.resolve(
          makeAppState({
            running: [{ kind: "batch", attemptId: 1, lastSeq: 0 }],
          }),
        );
      }
      if (command === "attach_batch") return Promise.resolve(1);
      if (command === "list_jobs") return Promise.resolve(jobs);
      if (command === "list_triage_items") return Promise.resolve([]);
      if (command === "reveal_job_output") {
        return Promise.reject({
          code: "job_output_gone",
          message: "output file is gone",
          detail: "output file is gone",
        });
      }
      if (command === "retry_job") {
        return Promise.resolve({ attemptId: 99, oldJobId: 5 });
      }
      return Promise.resolve(null);
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    fireEvent.click(
      await screen.findByRole("button", { name: "Open location" }),
    );
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Could not open file location. The output file is missing. Restore the file or run the job again.",
    );
    await waitFor(() =>
      expect(createdChannels.length).toBeGreaterThanOrEqual(1),
    );
    jobs = [
      makeJob({
        id: 5,
        inputPath: "D:\\Music\\song.mp3",
        outputPath: "D:\\Out\\song.flac",
        state: "failed",
        error: "stopped",
      }),
    ];
    const ch = createdChannels[0];
    act(() => {
      ch.onmessage?.({
        jobId: null,
        runKind: "batch",
        attemptId: 1,
        seq: 2,
        stage: "failed",
        payload: {
          kind: "failed",
          error: {
            code: "worker_failed",
            message: "Stopped.",
            detail: "raw",
          },
        },
      } as Envelope);
    });
    const retry = await screen.findByRole("button", { name: "Retry" });
    expect(
      screen.getByText(
        "Could not open file location. The output file is missing. Restore the file or run the job again.",
      ),
    ).toBeInTheDocument();
    fireEvent.click(retry);
    await waitFor(() =>
      expect(
        screen.queryByText(
          "Could not open file location. The output file is missing. Restore the file or run the job again.",
        ),
      ).not.toBeInTheDocument(),
    );
  });

  it("surfaces non-CommandError rejections via toCommandError", async () => {
    setupInvoke({
      appState: makeAppState({ running: [] }),
      jobs: [makeJob({ id: 1, state: "queued" })],
      resumeBatch: async () => {
        throw new Error("transport disconnected");
      },
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    fireEvent.click(await screen.findByRole("button", { name: "Continue" }));
    const alert = await screen.findByRole("alert");
    expect(alert.textContent).not.toContain("transport disconnected");
    expect(alert).toHaveTextContent(/Could not/i);
  });

  it("resets an active filter to all rows when its count drops to 0", async () => {
    setupInvoke({
      appState: makeAppState({ running: [{ kind: "batch", attemptId: 7, lastSeq: 0 }] }),
      jobs: [makeJob({ id: 1, inputPath: "D:\\Music\\only.mp3", state: "restoring" })],
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));
    const activeChip = await screen.findByRole("button", { name: /Active\s*1/i });
    fireEvent.click(activeChip);
    act(() => {
      createdChannels[0].onmessage?.(progressEvent(1, 7, 1, "done"));
    });
    await waitFor(() => {
      expect(screen.getByText("only.mp3")).toBeInTheDocument();
      expect(screen.getByRole("button", { name: /Done\s*1/i })).toHaveAttribute("aria-pressed", "false");
    });
  });

  it("moves focus to the active card when a focused waiting row starts running", async () => {
    setupInvoke({
      appState: makeAppState({ running: [{ kind: "batch", attemptId: 9, lastSeq: 0 }] }),
      jobs: [makeJob({ id: 2, inputPath: "D:\\Music\\wait.mp3", state: "queued" })],
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));
    const row = await screen.findByLabelText("wait.mp3");
    row.focus();
    expect(document.activeElement).toBe(row);

    act(() => {
      createdChannels[0].onmessage?.(
        progressEvent(2, 9, 1, "restoring", {
          channels: 1,
          channel: 0,
          chunk: 0,
          chunks: 10,
        }),
      );
    });

    await waitFor(() => {
      const card = document.querySelector<HTMLElement>("article.queue-active-card[data-job-id='2']");
      expect(card).not.toBeNull();
      expect(document.activeElement).toBe(card);
    });
  });

  it("moves focus to the Queue heading when the focused filter chip resets and unmounts", async () => {
    setupInvoke({
      appState: makeAppState({ running: [{ kind: "batch", attemptId: 10, lastSeq: 0 }] }),
      jobs: [makeJob({ id: 1, inputPath: "D:\\Music\\only.mp3", state: "restoring" })],
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));
    const activeChip = await screen.findByRole("button", { name: /Active\s*1/i });
    activeChip.focus();
    fireEvent.click(activeChip);
    expect(document.activeElement).toBe(activeChip);

    act(() => {
      createdChannels[0].onmessage?.(progressEvent(1, 10, 1, "done"));
    });

    await waitFor(() => {
      expect(screen.queryByRole("button", { name: /Active/i })).not.toBeInTheDocument();
      expect(document.activeElement).toBe(document.getElementById("heading-queue"));
    });
  });

  it("keeps focus on another chip that stays mounted when the selected filter resets", async () => {
    setupInvoke({
      appState: makeAppState({ running: [{ kind: "batch", attemptId: 24, lastSeq: 0 }] }),
      jobs: [
        makeJob({ id: 1, inputPath: "D:\\Music\\active.mp3", state: "restoring" }),
        makeJob({ id: 2, inputPath: "D:\\Music\\waiting.mp3", state: "queued" }),
      ],
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));
    const activeChip = await screen.findByRole("button", { name: /Active\s*1/i });
    const waitingChip = screen.getByRole("button", { name: /Waiting\s*1/i });
    fireEvent.click(activeChip);
    waitingChip.focus();
    expect(document.activeElement).toBe(waitingChip);

    act(() => {
      createdChannels[0].onmessage?.(progressEvent(1, 24, 1, "done"));
    });

    await waitFor(() => {
      expect(screen.queryByRole("button", { name: /Active/i })).not.toBeInTheDocument();
      expect(screen.getByRole("button", { name: /Done\s*1/i })).toHaveAttribute("aria-pressed", "false");
    });
    await waitFor(() => {
      expect(document.activeElement).toBe(waitingChip);
    });
  });

  it("moves focus to the next and previous row on arrow keys from a row button", async () => {
    setupInvoke({
      jobs: [
        makeJob({ id: 1, inputPath: "D:\\Music\\first.mp3", state: "queued" }),
        makeJob({ id: 2, inputPath: "D:\\Music\\second.mp3", state: "queued" }),
      ],
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );

    const firstRow = await screen.findByLabelText("first.mp3");
    const secondRow = screen.getByLabelText("second.mp3");
    const firstCancel = within(firstRow).getByRole("button", { name: "Cancel" });
    firstCancel.focus();
    fireEvent.keyDown(firstCancel, { key: "ArrowDown" });
    await waitFor(() => {
      expect(document.activeElement).toBe(secondRow);
    });

    const secondCancel = within(secondRow).getByRole("button", { name: "Cancel" });
    secondCancel.focus();
    fireEvent.keyDown(secondCancel, { key: "ArrowUp" });
    await waitFor(() => {
      expect(document.activeElement).toBe(firstRow);
    });
  });

  it("keeps focus on the row button at the first and last row edges", async () => {
    setupInvoke({
      jobs: [
        makeJob({ id: 1, inputPath: "D:\\Music\\first.mp3", state: "queued" }),
        makeJob({ id: 2, inputPath: "D:\\Music\\second.mp3", state: "queued" }),
      ],
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );

    const firstRow = await screen.findByLabelText("first.mp3");
    const secondRow = screen.getByLabelText("second.mp3");
    const firstCancel = within(firstRow).getByRole("button", { name: "Cancel" });
    const secondCancel = within(secondRow).getByRole("button", { name: "Cancel" });

    firstCancel.focus();
    fireEvent.keyDown(firstCancel, { key: "ArrowUp" });
    expect(document.activeElement).toBe(firstCancel);

    secondCancel.focus();
    fireEvent.keyDown(secondCancel, { key: "ArrowDown" });
    expect(document.activeElement).toBe(secondCancel);
  });

  it("supports Home, End, PageDown, and PageUp from a row button", async () => {
    const jobs = Array.from({ length: 12 }, (_, i) =>
      makeJob({
        id: i + 1,
        inputPath: `D:\\Music\\row-${String(i + 1).padStart(2, "0")}.mp3`,
        state: "queued",
      }),
    );
    setupInvoke({ jobs });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );

    const row1 = await screen.findByLabelText("row-01.mp3");
    const row1Cancel = within(row1).getByRole("button", { name: "Cancel" });
    row1Cancel.focus();
    fireEvent.keyDown(row1Cancel, { key: "PageDown" });
    await waitFor(() => {
      expect(document.activeElement).toBe(screen.getByLabelText("row-09.mp3"));
    });

    const row9Cancel = within(screen.getByLabelText("row-09.mp3")).getByRole("button", { name: "Cancel" });
    row9Cancel.focus();
    fireEvent.keyDown(row9Cancel, { key: "PageUp" });
    await waitFor(() => {
      expect(document.activeElement).toBe(screen.getByLabelText("row-01.mp3"));
    });

    row1Cancel.focus();
    fireEvent.keyDown(row1Cancel, { key: "End" });
    await waitFor(() => {
      expect(document.activeElement).toBe(screen.getByLabelText("row-12.mp3"));
    });

    const row12Cancel = within(screen.getByLabelText("row-12.mp3")).getByRole("button", { name: "Cancel" });
    row12Cancel.focus();
    fireEvent.keyDown(row12Cancel, { key: "Home" });
    await waitFor(() => {
      expect(document.activeElement).toBe(screen.getByLabelText("row-01.mp3"));
    });
  });

  it("virtualizes a 500-job stream and renders only the visible rows", async () => {
    const jobs = Array.from({ length: 500 }, (_, i) =>
      makeJob({
        id: i + 1,
        inputPath: `D:\\Music\\track-${String(i + 1).padStart(3, "0")}.mp3`,
        outputPath: `D:\\Out\\track-${String(i + 1).padStart(3, "0")}.flac`,
        state: i === 0 ? "restoring" : "queued",
      }),
    );
    setupInvoke({
      appState: makeAppState({
        running: [{ kind: "batch", attemptId: 50, lastSeq: 0 }],
      }),
      jobs,
    });
    const t0 = performance.now();
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );

    expect(await screen.findByText("track-001.mp3")).toBeInTheDocument();
    const mountMs = performance.now() - t0;
    const renderedRows = document.querySelectorAll("[data-virtual-job]");
    expect(renderedRows.length).toBeGreaterThan(0);
    expect(renderedRows.length).toBeLessThan(40);

    // Simulate browser layout metrics and scrollTo firing a scroll event in jsdom.
    const viewport = screen.getByRole("region", { name: "Jobs" });
    Object.defineProperty(viewport, "clientHeight", { configurable: true, value: 480 });
    Object.defineProperty(viewport, "scrollHeight", { configurable: true, value: 499 * 52 });
    Object.defineProperty(viewport, "scrollTo", {
      configurable: true,
      value: (arg: number | ScrollToOptions) => {
        const top = typeof arg === "number" ? arg : (arg.top ?? 0);
        viewport.scrollTop = top;
        viewport.dispatchEvent(new Event("scroll"));
      },
    });

    // Keyboard navigation with roving tabindex reaches row 500 and returns home.
    const firstRow = screen.getByLabelText("track-002.mp3");
    expect(firstRow).toHaveAttribute("tabindex", "0");
    firstRow.focus();
    fireEvent.keyDown(firstRow, { key: "ArrowDown" });
    await waitFor(() => {
      expect(screen.getByLabelText("track-003.mp3")).toHaveAttribute("tabindex", "0");
      expect(document.activeElement).toBe(screen.getByLabelText("track-003.mp3"));
    });
    fireEvent.keyDown(screen.getByLabelText("track-003.mp3"), { key: "End" });
    await waitFor(() => {
      expect(screen.getByLabelText("track-500.mp3")).toHaveAttribute("tabindex", "0");
      expect(document.activeElement).toBe(screen.getByLabelText("track-500.mp3"));
    });
    fireEvent.keyDown(screen.getByLabelText("track-500.mp3"), { key: "Home" });
    await waitFor(() => {
      expect(screen.getByLabelText("track-002.mp3")).toHaveAttribute("tabindex", "0");
      expect(document.activeElement).toBe(screen.getByLabelText("track-002.mp3"));
    });

    // Send 500 rapid chunk progress events in one burst and measure coalescing.
    const ch = createdChannels[0];
    const t1 = performance.now();
    act(() => {
      for (let seq = 1; seq <= 500; seq++) {
        ch.onmessage?.(
          progressEvent(1, 50, seq, "restoring", {
            channel: 0,
            channels: 1,
            chunk: Math.min(11, Math.floor((seq / 500) * 12)),
            chunks: 12,
            etaSeconds: 600 - (seq % 100),
          }),
        );
      }
    });
    const streamMs = performance.now() - t1;
    await waitFor(() => {
      expect(screen.getByText("12 / 12")).toBeInTheDocument();
    });
    console.info(
      `[PROFILE-500] mount=${mountMs.toFixed(1)}ms renderedRows=${renderedRows.length}/499 burst500=${streamMs.toFixed(1)}ms`,
    );
  });

  it("shrinks the list viewport min-height for fewer than three rows", async () => {
    setupInvoke({
      jobs: [makeJob({ id: 1, inputPath: "D:\\Music\\only.mp3", state: "done" })],
    });
    const r1 = render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    const vp1 = await screen.findByRole("region", { name: "Jobs" });
    expect(vp1).toHaveAttribute("data-few-rows", "1");
    r1.unmount();

    setupInvoke({
      jobs: [
        makeJob({ id: 1, inputPath: "D:\\Music\\a.mp3", state: "done" }),
        makeJob({ id: 2, inputPath: "D:\\Music\\b.mp3", state: "done" }),
      ],
    });
    const r2 = render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    const vp2 = await screen.findByRole("region", { name: "Jobs" });
    expect(vp2).toHaveAttribute("data-few-rows", "2");
    r2.unmount();

    setupInvoke({
      jobs: [
        makeJob({ id: 1, inputPath: "D:\\Music\\a.mp3", state: "done" }),
        makeJob({ id: 2, inputPath: "D:\\Music\\b.mp3", state: "done" }),
        makeJob({ id: 3, inputPath: "D:\\Music\\c.mp3", state: "done" }),
      ],
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    const vp3 = await screen.findByRole("region", { name: "Jobs" });
    expect(vp3).not.toHaveAttribute("data-few-rows");
  });

  it("counts down Time left between chunk reports with a fake clock", async () => {
    vi.useFakeTimers({
      toFake: ["Date", "setInterval", "clearInterval"],
    });
    const rafCallbacks: FrameRequestCallback[] = [];
    const rafSpy = vi.spyOn(window, "requestAnimationFrame").mockImplementation((cb) => {
      rafCallbacks.push(cb);
      return rafCallbacks.length;
    });
    const cafSpy = vi.spyOn(window, "cancelAnimationFrame").mockImplementation(() => {});
    const flushRaf = () => {
      while (rafCallbacks.length > 0) {
        const cb = rafCallbacks.shift()!;
        cb(0);
      }
    };
    try {
      vi.setSystemTime(new Date("2026-12-31T06:00:00Z"));
      setupInvoke({
        appState: makeAppState({
          running: [{ kind: "batch", attemptId: 1, lastSeq: 0 }],
        }),
        jobs: [makeJob({ id: 7, inputPath: "D:\\Music\\walk.wav", state: "restoring" })],
      });
      render(
        <AppStateProvider>
          <QueueScreen />
        </AppStateProvider>,
      );
      await screen.findByRole("article", { name: "walk.wav" });
      await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));
      await act(async () => {
        await new Promise((resolve) => setTimeout(resolve, 0));
      });
      const ch = createdChannels[0];
      act(() => {
        ch.onmessage?.(
          progressEvent(7, 1, 2, "restoring", {
            chunk: 1,
            chunks: 2,
            channel: 0,
            channels: 2,
            etaSeconds: 65,
          }),
        );
        flushRaf();
      });
      expect(screen.getByLabelText("Time left")).toHaveTextContent("2 min");

      act(() => {
        vi.advanceTimersByTime(15_000);
      });
      expect(screen.getByLabelText("Time left")).toHaveTextContent("50 s");

      act(() => {
        vi.advanceTimersByTime(60_000);
      });
      expect(screen.getByLabelText("Time left")).toHaveTextContent("5 s");
    } finally {
      rafSpy.mockRestore();
      cafSpy.mockRestore();
      vi.useRealTimers();
    }
  });

  it("keeps the 5 s floor in a hidden window with one tick each minute", async () => {
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
    const frames = spyAnimationFrames();
    const clock = { wall: new Date("2026-12-31T06:00:00Z").getTime(), perf: 0 };
    const dateSpy = vi.spyOn(Date, "now").mockImplementation(() => clock.wall);
    const perfSpy = vi.spyOn(performance, "now").mockImplementation(() => clock.perf);
    try {
      setupInvoke({
        appState: makeAppState({
          running: [{ kind: "batch", attemptId: 1, lastSeq: 0 }],
        }),
        jobs: [makeJob({ id: 7, inputPath: "D:\\Music\\walk.wav", state: "restoring" })],
      });
      render(
        <AppStateProvider>
          <QueueScreen />
        </AppStateProvider>,
      );
      await screen.findByRole("article", { name: "walk.wav" });
      await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));
      await act(async () => {
        await new Promise((resolve) => setTimeout(resolve, 0));
      });
      const ch = createdChannels[0];
      act(() => {
        ch.onmessage?.(
          progressEvent(7, 1, 2, "restoring", {
            chunk: 1,
            chunks: 2,
            channel: 0,
            channels: 2,
            etaSeconds: 90,
          }),
        );
        frames.flush();
      });
      expect(screen.getByLabelText("Time left")).toHaveTextContent("2 min");

      // Hidden window: the throttled timer fires once a minute. Both clocks advance together.
      clock.wall += 60_000;
      clock.perf += 60_000;
      act(() => {
        vi.advanceTimersByTime(1000);
      });
      expect(screen.getByLabelText("Time left")).toHaveTextContent("30 s");

      // Second throttled tick past the predicted end: the healthy final chunk keeps the floor.
      clock.wall += 60_000;
      clock.perf += 60_000;
      act(() => {
        vi.advanceTimersByTime(1000);
      });
      expect(screen.getByLabelText("Time left")).toHaveTextContent("5 s");

      clock.wall += 1_000;
      clock.perf += 1_000;
      act(() => {
        vi.advanceTimersByTime(1000);
      });
      expect(screen.getByLabelText("Time left")).toHaveTextContent("5 s");
    } finally {
      dateSpy.mockRestore();
      perfSpy.mockRestore();
      frames.restore();
      vi.useRealTimers();
    }
  });

  it("shows the dash after a sleep even when performance.now advances during sleep", async () => {
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
    const frames = spyAnimationFrames();
    const clock = { wall: new Date("2026-12-31T06:00:00Z").getTime(), perf: 0 };
    const dateSpy = vi.spyOn(Date, "now").mockImplementation(() => clock.wall);
    const perfSpy = vi.spyOn(performance, "now").mockImplementation(() => clock.perf);
    try {
      setupInvoke({
        appState: makeAppState({
          running: [{ kind: "batch", attemptId: 1, lastSeq: 0 }],
        }),
        jobs: [makeJob({ id: 7, inputPath: "D:\\Music\\walk.wav", state: "restoring" })],
      });
      render(
        <AppStateProvider>
          <QueueScreen />
        </AppStateProvider>,
      );
      await screen.findByRole("article", { name: "walk.wav" });
      await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));
      await act(async () => {
        await new Promise((resolve) => setTimeout(resolve, 0));
      });
      const ch = createdChannels[0];
      act(() => {
        ch.onmessage?.(
          progressEvent(7, 1, 2, "restoring", {
            chunk: 1,
            chunks: 2,
            channel: 0,
            channels: 2,
            etaSeconds: 300,
          }),
        );
        frames.flush();
      });
      expect(screen.getByLabelText("Time left")).toHaveTextContent("5 min");

      clock.wall += 10_000;
      clock.perf += 10_000;
      act(() => {
        vi.advanceTimersByTime(1000);
      });

      // Sleep 1 h. performance.now advances with the wall clock on some WebView2 builds.
      clock.wall += 3_600_000;
      clock.perf += 3_600_000;
      act(() => {
        vi.advanceTimersByTime(1000);
      });
      expect(screen.getByLabelText("Time left")).toHaveTextContent("—");

      clock.wall += 1_000;
      clock.perf += 1_000;
      act(() => {
        vi.advanceTimersByTime(1000);
      });
      expect(screen.getByLabelText("Time left")).toHaveTextContent("—");

      // The first report after the wake adopts at once.
      clock.wall += 19_000;
      clock.perf += 19_000;
      act(() => {
        vi.advanceTimersByTime(1000);
      });
      act(() => {
        ch.onmessage?.(
          progressEvent(7, 1, 3, "restoring", {
            chunk: 1,
            chunks: 2,
            channel: 0,
            channels: 2,
            etaSeconds: 240,
          }),
        );
        frames.flush();
      });
      expect(screen.getByLabelText("Time left")).toHaveTextContent("4 min");
    } finally {
      dateSpy.mockRestore();
      perfSpy.mockRestore();
      frames.restore();
      vi.useRealTimers();
    }
  });

  it("shows the dash after a sleep when performance.now pauses with the system", async () => {
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
    const frames = spyAnimationFrames();
    const clock = { wall: new Date("2026-12-31T06:00:00Z").getTime(), perf: 0 };
    const dateSpy = vi.spyOn(Date, "now").mockImplementation(() => clock.wall);
    const perfSpy = vi.spyOn(performance, "now").mockImplementation(() => clock.perf);
    try {
      setupInvoke({
        appState: makeAppState({
          running: [{ kind: "batch", attemptId: 1, lastSeq: 0 }],
        }),
        jobs: [makeJob({ id: 7, inputPath: "D:\\Music\\walk.wav", state: "restoring" })],
      });
      render(
        <AppStateProvider>
          <QueueScreen />
        </AppStateProvider>,
      );
      await screen.findByRole("article", { name: "walk.wav" });
      await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));
      await act(async () => {
        await new Promise((resolve) => setTimeout(resolve, 0));
      });
      const ch = createdChannels[0];
      act(() => {
        ch.onmessage?.(
          progressEvent(7, 1, 2, "restoring", {
            chunk: 1,
            chunks: 2,
            channel: 0,
            channels: 2,
            etaSeconds: 300,
          }),
        );
        frames.flush();
      });

      clock.wall += 10_000;
      clock.perf += 10_000;
      act(() => {
        vi.advanceTimersByTime(1000);
      });

      // Wall clock jumps an hour while the monotonic clock only advances one second.
      clock.wall += 3_600_000;
      clock.perf += 1_000;
      act(() => {
        vi.advanceTimersByTime(1000);
      });
      expect(screen.getByLabelText("Time left")).toHaveTextContent("—");
    } finally {
      dateSpy.mockRestore();
      perfSpy.mockRestore();
      frames.restore();
      vi.useRealTimers();
    }
  });

  it("keeps the time left when the user leaves Queue and returns after the predicted end", async () => {
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
    const frames = spyAnimationFrames();
    const clock = { wall: new Date("2026-12-31T06:00:00Z").getTime(), perf: 0 };
    const dateSpy = vi.spyOn(Date, "now").mockImplementation(() => clock.wall);
    const perfSpy = vi.spyOn(performance, "now").mockImplementation(() => clock.perf);
    try {
      setupInvoke({
        appState: makeAppState({
          running: [{ kind: "batch", attemptId: 1, lastSeq: 0 }],
        }),
        jobs: [makeJob({ id: 7, inputPath: "D:\\Music\\walk.wav", state: "restoring" })],
      });
      const { rerender } = render(
        <AppStateProvider>
          <QueueScreen />
        </AppStateProvider>,
      );
      await screen.findByRole("article", { name: "walk.wav" });
      await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));
      await act(async () => {
        await new Promise((resolve) => setTimeout(resolve, 0));
      });
      const ch = createdChannels[0];
      act(() => {
        ch.onmessage?.(
          progressEvent(7, 1, 2, "restoring", {
            chunk: 1,
            chunks: 2,
            channel: 0,
            channels: 2,
            etaSeconds: 90,
          }),
        );
        frames.flush();
      });
      expect(screen.getByLabelText("Time left")).toHaveTextContent("2 min");

      clock.wall += 10_000;
      clock.perf += 10_000;
      act(() => {
        vi.advanceTimersByTime(1000);
      });

      // Leave Queue at second 10 and return at second 150, after the predicted end.
      rerender(
        <AppStateProvider>
          <div>Settings</div>
        </AppStateProvider>,
      );
      clock.wall += 140_000;
      clock.perf += 140_000;
      rerender(
        <AppStateProvider>
          <QueueScreen />
        </AppStateProvider>,
      );
      expect(screen.getByLabelText("Time left")).toHaveTextContent("—");

      // The next report adopts at once.
      clock.wall += 10_000;
      clock.perf += 10_000;
      act(() => {
        vi.advanceTimersByTime(1000);
      });
      act(() => {
        ch.onmessage?.(
          progressEvent(7, 1, 3, "restoring", {
            chunk: 1,
            chunks: 2,
            channel: 0,
            channels: 2,
            etaSeconds: 30,
          }),
        );
        frames.flush();
      });
      expect(screen.getByLabelText("Time left")).toHaveTextContent("30 s");
    } finally {
      dateSpy.mockRestore();
      perfSpy.mockRestore();
      frames.restore();
      vi.useRealTimers();
    }
  });

  it("keeps the time left when the user returns before the predicted end", async () => {
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
    const frames = spyAnimationFrames();
    const clock = { wall: new Date("2026-12-31T06:00:00Z").getTime(), perf: 0 };
    const dateSpy = vi.spyOn(Date, "now").mockImplementation(() => clock.wall);
    const perfSpy = vi.spyOn(performance, "now").mockImplementation(() => clock.perf);
    try {
      setupInvoke({
        appState: makeAppState({
          running: [{ kind: "batch", attemptId: 1, lastSeq: 0 }],
        }),
        jobs: [makeJob({ id: 7, inputPath: "D:\\Music\\walk.wav", state: "restoring" })],
      });
      const { rerender } = render(
        <AppStateProvider>
          <QueueScreen />
        </AppStateProvider>,
      );
      await screen.findByRole("article", { name: "walk.wav" });
      await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));
      await act(async () => {
        await new Promise((resolve) => setTimeout(resolve, 0));
      });
      const ch = createdChannels[0];
      act(() => {
        ch.onmessage?.(
          progressEvent(7, 1, 2, "restoring", {
            chunk: 1,
            chunks: 2,
            channel: 0,
            channels: 2,
            etaSeconds: 300,
          }),
        );
        frames.flush();
      });
      expect(screen.getByLabelText("Time left")).toHaveTextContent("5 min");

      clock.wall += 10_000;
      clock.perf += 10_000;
      act(() => {
        vi.advanceTimersByTime(1000);
      });

      // Leave at second 10 and return at second 120: 180 s remain, not a fresh 300 s.
      rerender(
        <AppStateProvider>
          <div>Settings</div>
        </AppStateProvider>,
      );
      clock.wall += 110_000;
      clock.perf += 110_000;
      rerender(
        <AppStateProvider>
          <QueueScreen />
        </AppStateProvider>,
      );
      expect(screen.getByLabelText("Time left")).toHaveTextContent("3 min");
    } finally {
      dateSpy.mockRestore();
      perfSpy.mockRestore();
      frames.restore();
      vi.useRealTimers();
    }
  });

  it("anchors a report that arrived while Queue was closed at its arrival time", async () => {
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
    const frames = spyAnimationFrames();
    const clock = { wall: new Date("2026-12-31T06:00:00Z").getTime(), perf: 0 };
    const dateSpy = vi.spyOn(Date, "now").mockImplementation(() => clock.wall);
    const perfSpy = vi.spyOn(performance, "now").mockImplementation(() => clock.perf);
    try {
      setupInvoke({
        appState: makeAppState({
          running: [{ kind: "batch", attemptId: 1, lastSeq: 0 }],
        }),
        jobs: [makeJob({ id: 7, inputPath: "D:\\Music\\walk.wav", state: "restoring" })],
      });
      const { rerender } = render(
        <AppStateProvider>
          <QueueScreen />
        </AppStateProvider>,
      );
      await screen.findByRole("article", { name: "walk.wav" });
      await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));
      await act(async () => {
        await new Promise((resolve) => setTimeout(resolve, 0));
      });
      const ch = createdChannels[0];
      act(() => {
        ch.onmessage?.(
          progressEvent(7, 1, 2, "restoring", {
            chunk: 1,
            chunks: 2,
            channel: 0,
            channels: 2,
            etaSeconds: 90,
          }),
        );
        frames.flush();
      });
      clock.wall += 10_000;
      clock.perf += 10_000;
      act(() => {
        vi.advanceTimersByTime(1000);
      });
      rerender(
        <AppStateProvider>
          <div>Settings</div>
        </AppStateProvider>,
      );
      // A newer report arrives at second 50 while the user is on another screen.
      clock.wall += 40_000;
      clock.perf += 40_000;
      act(() => {
        ch.onmessage?.(
          progressEvent(7, 1, 3, "restoring", {
            chunk: 1,
            chunks: 2,
            channel: 0,
            channels: 2,
            etaSeconds: 100,
          }),
        );
        frames.flush();
      });
      // Return at second 150: the report and its predicted end are already past.
      clock.wall += 100_000;
      clock.perf += 100_000;
      rerender(
        <AppStateProvider>
          <QueueScreen />
        </AppStateProvider>,
      );
      expect(screen.getByLabelText("Time left")).toHaveTextContent("—");
    } finally {
      dateSpy.mockRestore();
      perfSpy.mockRestore();
      frames.restore();
      vi.useRealTimers();
    }
  });

  it("refreshes jobs when live progress arrives for a job not yet in the snapshot", async () => {
    const jobsRef = setupInvoke({
      appState: makeAppState({
        running: [{ kind: "batch", attemptId: 5, lastSeq: 0 }],
      }),
      jobs: [makeJob({ id: 1, inputPath: "D:\\Music\\cpu-track.wav", state: "done" })],
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    await screen.findByText("cpu-track.wav");
    await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));

    // Worker inserts job 2 after the initial list_jobs call returned only job 1.
    jobsRef.current = [
      makeJob({ id: 1, inputPath: "D:\\Music\\cpu-track.wav", state: "done" }),
      makeJob({ id: 2, inputPath: "D:\\Music\\gpu-track.wav", state: "restoring" }),
    ];
    act(() => {
      createdChannels[0].onmessage?.(
        progressEvent(2, 5, 1, "restoring", {
          chunk: 0,
          chunks: 4,
          channel: 0,
          channels: 2,
          etaSeconds: 60,
        }),
      );
    });

    const card = await screen.findByRole("article", { name: "gpu-track.wav" });
    expect(within(card).getByText("1 / 8")).toBeInTheDocument();
  });

  it("moves focus to the Queue heading when Continue disappears after resuming", async () => {
    setupInvoke({
      jobs: [makeJob({ id: 1, state: "queued", inputPath: "D:\\Music\\waiting.mp3" })],
      resumeBatch: async () => ({ attemptId: 77 }),
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    const cont = await screen.findByRole("button", { name: "Continue" });
    cont.focus();
    fireEvent.click(cont);

    const heading = screen.getByRole("heading", { level: 1, name: "Queue" });
    await waitFor(() => {
      expect(screen.queryByRole("button", { name: "Continue" })).not.toBeInTheDocument();
      expect(document.activeElement).toBe(heading);
    });
  });

  it("keeps focus on Retry while saving and when Retry fails", async () => {
    let rejectRetry: (err: unknown) => void = () => {};
    setupInvoke({
      jobs: [
        makeJob({
          id: 1,
          state: "cancelled",
          inputPath: "D:\\Music\\cancelled.mp3",
          outputPath: "D:\\Out\\cancelled.flac",
        }),
      ],
      retryJob: async () =>
        new Promise<{ attemptId: number; oldJobId: number }>((_, reject) => {
          rejectRetry = reject;
        }),
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    const retryBtn = await screen.findByRole("button", { name: "Retry" });
    retryBtn.focus();
    fireEvent.click(retryBtn);

    await waitFor(() => {
      expect(retryBtn).toHaveAttribute("aria-disabled", "true");
    });
    expect(document.activeElement).toBe(retryBtn);

    await act(async () => {
      rejectRetry({ code: "batch_running", message: "A batch is already running." });
    });
    await waitFor(() => {
      expect(retryBtn).not.toHaveAttribute("aria-disabled");
    });
    expect(document.activeElement).toBe(retryBtn);
  });

  it("moves focus off body when Retry succeeds and removes the Retry button", async () => {
    let currentJobs = [
      makeJob({
        id: 1,
        state: "cancelled",
        inputPath: "D:\\Music\\cancelled.mp3",
        outputPath: "D:\\Out\\cancelled.flac",
      }),
      makeJob({
        id: 2,
        state: "queued",
        inputPath: "D:\\Music\\waiting.mp3",
      }),
    ];
    invokeMock.mockImplementation(async (cmd: string) => {
      switch (cmd) {
        case "get_app_state":
          return makeAppState();
        case "list_jobs":
          return currentJobs;
        case "list_triage_items":
          return [];
        case "retry_job":
          currentJobs = [
            makeJob({
              id: 1,
              state: "queued",
              inputPath: "D:\\Music\\cancelled.mp3",
              outputPath: "D:\\Out\\cancelled.flac",
            }),
            makeJob({
              id: 2,
              state: "queued",
              inputPath: "D:\\Music\\waiting.mp3",
            }),
          ];
          return { attemptId: 99, oldJobId: 1 };
        default:
          return null;
      }
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    const retryBtn = await screen.findByRole("button", { name: "Retry" });
    retryBtn.focus();
    fireEvent.click(retryBtn);

    await waitFor(() => {
      expect(screen.queryByRole("button", { name: "Retry" })).not.toBeInTheDocument();
      expect(document.activeElement).not.toBe(document.body);
    });
  });

  it("moves focus to the list row when a focused active card moves back to the list", async () => {
    setupInvoke({
      appState: makeAppState({ running: [{ kind: "batch", attemptId: 55, lastSeq: 0 }] }),
      jobs: [makeJob({ id: 1, state: "queued", inputPath: "D:\\Music\\track-01.mp3" })],
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));

    const row = await screen.findByLabelText("track-01.mp3");
    row.focus();
    expect(document.activeElement).toBe(row);

    // Promote job 1 from waiting list row to active card.
    act(() => {
      createdChannels[0].onmessage?.(progressEvent(1, 55, 1, "decoding"));
    });
    await waitFor(() => {
      const card = document.querySelector<HTMLElement>("article.queue-active-card[data-job-id='1']");
      expect(card).not.toBeNull();
      expect(document.activeElement).toBe(card);
    });

    // Move job 1 from active card back to list row (cancelled).
    act(() => {
      createdChannels[0].onmessage?.(progressEvent(1, 55, 2, "cancelled"));
    });
    await waitFor(() => {
      const backRow = document.querySelector<HTMLElement>("article.queue-row[data-job-id='1']");
      expect(backRow).not.toBeNull();
      expect(document.activeElement).toBe(backRow);
    });
  });

  it("does not steal focus from another control when Continue resolves late", async () => {
    let resolveResume!: (ack: { attemptId: number }) => void;
    setupInvoke({
      jobs: [makeJob({ id: 1, state: "queued", inputPath: "D:\\Music\\waiting.mp3" })],
      resumeBatch: async () =>
        new Promise<{ attemptId: number }>((resolve) => {
          resolveResume = resolve;
        }),
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    const cont = await screen.findByRole("button", { name: "Continue" });
    const cancelAll = screen.getByRole("button", { name: "Cancel all" });
    cont.focus();
    fireEvent.click(cont);
    cancelAll.focus();
    expect(document.activeElement).toBe(cancelAll);

    await act(async () => {
      resolveResume({ attemptId: 77 });
    });
    await waitFor(() => {
      expect(screen.queryByRole("button", { name: "Continue" })).not.toBeInTheDocument();
    });
    expect(document.activeElement).toBe(cancelAll);
  });

  it("does not steal focus from an open dialog when Continue resolves late", async () => {
    let resolveResume!: (ack: { attemptId: number }) => void;
    setupInvoke({
      jobs: [makeJob({ id: 1, state: "queued", inputPath: "D:\\Music\\waiting.mp3" })],
      resumeBatch: async () =>
        new Promise<{ attemptId: number }>((resolve) => {
          resolveResume = resolve;
        }),
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    const cont = await screen.findByRole("button", { name: "Continue" });
    const cancelAll = screen.getByRole("button", { name: "Cancel all" });
    cont.focus();
    fireEvent.click(cont);
    fireEvent.click(cancelAll);
    const keepRunning = await screen.findByRole("button", { name: "Keep running" });
    await waitFor(() => {
      expect(document.activeElement).toBe(keepRunning);
    });

    await act(async () => {
      resolveResume({ attemptId: 77 });
    });
    await waitFor(() => {
      expect(screen.queryByRole("button", { name: "Continue" })).not.toBeInTheDocument();
    });
    expect(document.activeElement).toBe(keepRunning);
  });

  it("does not steal focus from another control when Retry resolves late", async () => {
    let resolveRetry!: (ack: { attemptId: number; oldJobId: number }) => void;
    let currentJobs = [
      makeJob({
        id: 1,
        state: "cancelled",
        inputPath: "D:\\Music\\cancelled.mp3",
        outputPath: "D:\\Out\\cancelled.flac",
      }),
      makeJob({
        id: 2,
        state: "queued",
        inputPath: "D:\\Music\\waiting.mp3",
      }),
    ];
    invokeMock.mockImplementation(async (cmd: string) => {
      switch (cmd) {
        case "get_app_state":
          return makeAppState();
        case "list_jobs":
          return currentJobs;
        case "list_triage_items":
          return [];
        case "retry_job":
          return new Promise<{ attemptId: number; oldJobId: number }>((resolve) => {
            resolveRetry = (ack) => {
              currentJobs = [
                makeJob({
                  id: 1,
                  state: "queued",
                  inputPath: "D:\\Music\\cancelled.mp3",
                  outputPath: "D:\\Out\\cancelled.flac",
                }),
                makeJob({
                  id: 2,
                  state: "queued",
                  inputPath: "D:\\Music\\waiting.mp3",
                }),
              ];
              resolve(ack);
            };
          });
        default:
          return null;
      }
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    const retryBtn = await screen.findByRole("button", { name: "Retry" });
    const cancelAll = screen.getByRole("button", { name: "Cancel all" });
    retryBtn.focus();
    fireEvent.click(retryBtn);
    cancelAll.focus();
    expect(document.activeElement).toBe(cancelAll);

    await act(async () => {
      resolveRetry({ attemptId: 99, oldJobId: 1 });
    });
    await waitFor(() => {
      expect(screen.queryByRole("button", { name: "Retry" })).not.toBeInTheDocument();
    });
    expect(document.activeElement).toBe(cancelAll);
  });

  it("does not steal focus from an open dialog when Retry resolves late", async () => {
    let resolveRetry!: (ack: { attemptId: number; oldJobId: number }) => void;
    let currentJobs = [
      makeJob({
        id: 1,
        state: "cancelled",
        inputPath: "D:\\Music\\cancelled.mp3",
        outputPath: "D:\\Out\\cancelled.flac",
      }),
      makeJob({
        id: 2,
        state: "queued",
        inputPath: "D:\\Music\\waiting.mp3",
      }),
    ];
    invokeMock.mockImplementation(async (cmd: string) => {
      switch (cmd) {
        case "get_app_state":
          return makeAppState();
        case "list_jobs":
          return currentJobs;
        case "list_triage_items":
          return [];
        case "retry_job":
          return new Promise<{ attemptId: number; oldJobId: number }>((resolve) => {
            resolveRetry = (ack) => {
              currentJobs = [
                makeJob({
                  id: 1,
                  state: "queued",
                  inputPath: "D:\\Music\\cancelled.mp3",
                  outputPath: "D:\\Out\\cancelled.flac",
                }),
                makeJob({
                  id: 2,
                  state: "queued",
                  inputPath: "D:\\Music\\waiting.mp3",
                }),
              ];
              resolve(ack);
            };
          });
        default:
          return null;
      }
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    const retryBtn = await screen.findByRole("button", { name: "Retry" });
    const cancelAll = screen.getByRole("button", { name: "Cancel all" });
    retryBtn.focus();
    fireEvent.click(retryBtn);
    fireEvent.click(cancelAll);
    const keepRunning = await screen.findByRole("button", { name: "Keep running" });
    await waitFor(() => {
      expect(document.activeElement).toBe(keepRunning);
    });

    await act(async () => {
      resolveRetry({ attemptId: 99, oldJobId: 1 });
    });
    await waitFor(() => {
      expect(screen.queryByRole("button", { name: "Retry" })).not.toBeInTheDocument();
    });
    expect(document.activeElement).toBe(keepRunning);
  });

  it("shows Cancelling on the active card after Cancel until the job ends", async () => {
    setupInvoke({
      appState: makeAppState({
        running: [{ kind: "batch", attemptId: 5, lastSeq: 0 }],
      }),
      jobs: [makeJob({ id: 1, inputPath: "D:\\Music\\cpu.mp3", state: "restoring" })],
      cancelJob: async () => null,
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));
    act(() => {
      createdChannels[0].onmessage?.(
        progressEvent(1, 5, 1, "restoring", {
          chunk: 0,
          chunks: 4,
          channel: 0,
          channels: 1,
          etaSeconds: 60,
        }),
      );
    });
    const card = await screen.findByRole("article", { name: "cpu.mp3" });
    expect(within(card).queryByText("Cancelling")).not.toBeInTheDocument();

    fireEvent.click(within(card).getByRole("button", { name: "Cancel" }));

    await waitFor(() => {
      expect(
        within(card).getByText("Cancelling", { selector: ".status-chip" }),
      ).toBeInTheDocument();
    });
    expect(
      within(card).getByRole("button", { name: "Cancel" }),
    ).toHaveAttribute("aria-disabled", "true");

    act(() => {
      createdChannels[0].onmessage?.(progressEvent(1, 5, 2, "cancelled"));
    });
    await waitFor(() => {
      expect(
        document.querySelector("article.queue-active-card[data-job-id='1']"),
      ).toBeNull();
    });
  });

  it("shows Cancelling on the active card after Cancel all until the job ends", async () => {
    setupInvoke({
      appState: makeAppState({
        running: [{ kind: "batch", attemptId: 5, lastSeq: 0 }],
      }),
      jobs: [
        makeJob({ id: 1, inputPath: "D:\\Music\\cpu.mp3", state: "restoring" }),
        makeJob({ id: 2, inputPath: "D:\\Music\\wait.mp3", state: "queued" }),
      ],
      cancelBatch: async () => null,
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));
    act(() => {
      createdChannels[0].onmessage?.(
        progressEvent(1, 5, 1, "restoring", {
          chunk: 0,
          chunks: 4,
          channel: 0,
          channels: 1,
          etaSeconds: 60,
        }),
      );
    });
    const card = await screen.findByRole("article", { name: "cpu.mp3" });

    fireEvent.click(screen.getByRole("button", { name: "Cancel all" }));
    const dialog = await screen.findByRole("dialog");
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel all" }));

    await waitFor(() => {
      expect(
        within(card).getByText("Cancelling", { selector: ".status-chip" }),
      ).toBeInTheDocument();
    });

    act(() => {
      createdChannels[0].onmessage?.(progressEvent(1, 5, 2, "cancelled"));
    });
    await waitFor(() => {
      expect(
        document.querySelector("article.queue-active-card[data-job-id='1']"),
      ).toBeNull();
    });
  });

  it("keeps a done outcome when the job finishes after Cancel was pressed", async () => {
    setupInvoke({
      appState: makeAppState({
        running: [{ kind: "batch", attemptId: 5, lastSeq: 0 }],
      }),
      jobs: [makeJob({ id: 1, inputPath: "D:\\Music\\cpu.mp3", state: "restoring" })],
      cancelJob: async () => null,
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));
    act(() => {
      createdChannels[0].onmessage?.(
        progressEvent(1, 5, 1, "restoring", {
          chunk: 0,
          chunks: 4,
          channel: 0,
          channels: 1,
          etaSeconds: 60,
        }),
      );
    });
    const card = await screen.findByRole("article", { name: "cpu.mp3" });
    fireEvent.click(within(card).getByRole("button", { name: "Cancel" }));
    await waitFor(() => {
      expect(
        within(card).getByText("Cancelling", { selector: ".status-chip" }),
      ).toBeInTheDocument();
    });

    act(() => {
      createdChannels[0].onmessage?.(
        progressEvent(1, 5, 2, "done", {
          chunk: 3,
          chunks: 4,
          channel: 0,
          channels: 1,
        }),
      );
    });
    await waitFor(() => {
      expect(
        document.querySelector("article.queue-active-card[data-job-id='1']"),
      ).toBeNull();
    });
    const row = await screen.findByRole("article", { name: "cpu.mp3" });
    expect(within(row).getByText("Done", { selector: ".status-chip" })).toBeInTheDocument();
    expect(screen.queryByText("Cancelling")).not.toBeInTheDocument();
  });

  it("retries the missing-job refresh on the next progress event when the refresh still lacked the job", async () => {
    const jobsRef = setupInvoke({
      appState: makeAppState({
        running: [{ kind: "batch", attemptId: 5, lastSeq: 0 }],
      }),
      jobs: [makeJob({ id: 1, inputPath: "D:\\Music\\one.mp3", state: "done" })],
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));
    await screen.findByRole("article", { name: "one.mp3" });
    const listJobsCalls = () =>
      invokeMock.mock.calls.filter((call) => call[0] === "list_jobs").length;
    const baseline = listJobsCalls();

    act(() => {
      createdChannels[0].onmessage?.(
        progressEvent(2, 5, 1, "restoring", {
          chunk: 0,
          chunks: 4,
          channel: 0,
          channels: 1,
          etaSeconds: 60,
        }),
      );
    });
    await waitFor(() => expect(listJobsCalls()).toBe(baseline + 1));
    expect(screen.queryByRole("article", { name: "two.mp3" })).not.toBeInTheDocument();

    jobsRef.current = [
      makeJob({ id: 1, inputPath: "D:\\Music\\one.mp3", state: "done" }),
      makeJob({ id: 2, inputPath: "D:\\Music\\two.mp3", state: "restoring" }),
    ];
    act(() => {
      createdChannels[0].onmessage?.(
        progressEvent(2, 5, 2, "restoring", {
          chunk: 1,
          chunks: 4,
          channel: 0,
          channels: 1,
          etaSeconds: 55,
        }),
      );
    });
    expect(await screen.findByRole("article", { name: "two.mp3" })).toBeInTheDocument();
  });

  it("bounds missing-job refreshes to one per progress event when the job never appears", async () => {
    setupInvoke({
      appState: makeAppState({
        running: [{ kind: "batch", attemptId: 5, lastSeq: 0 }],
      }),
      jobs: [makeJob({ id: 1, inputPath: "D:\\Music\\one.mp3", state: "done" })],
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));
    await screen.findByRole("article", { name: "one.mp3" });
    const listJobsCalls = () =>
      invokeMock.mock.calls.filter((call) => call[0] === "list_jobs").length;
    const baseline = listJobsCalls();

    for (let seq = 1; seq <= 3; seq += 1) {
      act(() => {
        createdChannels[0].onmessage?.(
          progressEvent(99, 5, seq, "restoring", {
            chunk: 0,
            chunks: 4,
            channel: 0,
            channels: 1,
            etaSeconds: 60,
          }),
        );
      });
      await waitFor(() => expect(listJobsCalls()).toBe(baseline + seq));
    }

    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 250));
    });
    expect(listJobsCalls()).toBe(baseline + 3);
  });

  it("shows folder refusal message with Try again and no Details or Choose folder on refused resume and retry", async () => {
    const resumeMsg =
      "The output folder D:\\OldOut does not exist. Create the folder, or pick an existing folder.";
    const retryMsg =
      "Melomae cannot write in the output folder D:\\LockedOut. Pick a folder Melomae can write to, or fix the folder permissions.";
    let resumeCalls = 0;
    let retryCalls = 0;
    const jobsRef = setupInvoke({
      jobs: [
        makeJob({ id: 1, inputPath: "D:\\Music\\waiting.mp3", state: "queued" }),
        makeJob({ id: 2, inputPath: "D:\\Music\\failed.mp3", state: "failed", error: "decode error" }),
      ],
      resumeBatch: async () => {
        resumeCalls += 1;
        if (resumeCalls === 1) {
          throw { code: "output_folder_invalid", message: resumeMsg, detail: "" };
        }
        return { attemptId: 10 };
      },
      retryJob: async (jobId) => {
        retryCalls += 1;
        if (retryCalls === 1) {
          throw { code: "output_folder_unusable", message: retryMsg, detail: "" };
        }
        jobsRef.current = jobsRef.current.map((j) =>
          j.id === jobId ? { ...j, state: "queued", error: null } : j,
        );
        return { attemptId: 11, oldJobId: jobId };
      },
    });

    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );

    const continueBtn = await screen.findByRole("button", { name: "Continue" });
    fireEvent.click(continueBtn);

    await waitFor(() => {
      const banner = document.querySelector(".error-banner");
      expect(banner?.querySelector("[role='alert']")).toHaveTextContent(resumeMsg);
    });
    let banner = document.querySelector(".error-banner") as HTMLElement;
    expect(banner.querySelector("details")).toBeNull();
    expect(screen.queryByRole("button", { name: "Choose folder" })).not.toBeInTheDocument();

    const retryBtn1 = banner.querySelector("button") as HTMLButtonElement;
    expect(retryBtn1).toHaveTextContent("Try again");
    expect(retryBtn1).toHaveClass("btn");
    expect(retryBtn1).not.toHaveClass("btn-primary");
    fireEvent.click(retryBtn1);
    await waitFor(() => expect(resumeCalls).toBe(2));
    expect(document.querySelector(".error-banner")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    await waitFor(() => {
      const nextBanner = document.querySelector(".error-banner");
      expect(nextBanner?.querySelector("[role='alert']")).toHaveTextContent(retryMsg);
    });
    banner = document.querySelector(".error-banner") as HTMLElement;
    expect(banner.querySelector("details")).toBeNull();
    expect(screen.queryByRole("button", { name: "Choose folder" })).not.toBeInTheDocument();
    const retryBtn2 = banner.querySelector("button") as HTMLButtonElement;
    expect(retryBtn2).toHaveTextContent("Try again");
    expect(retryBtn2).toHaveClass("btn");
    expect(retryBtn2).not.toHaveClass("btn-primary");

    fireEvent.click(retryBtn2);
    await waitFor(() => expect(retryCalls).toBe(2));
    expect(document.querySelector(".error-banner")).toBeNull();
  });

  it("keeps the done row and its actions behind a newer skipped row", async () => {
    setupInvoke({
      jobs: [
        makeJob({
          id: 1,
          state: "done",
          inputPath: "D:\\Music\\song.mp3",
          outputPath: "D:\\Out\\song.mp3",
        }),
        makeJob({
          id: 2,
          state: "done",
          skipReason: "exists already",
          inputPath: "D:\\Music\\song.mp3",
          outputPath: "D:\\Out\\song.mp3",
        }),
      ],
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    await screen.findAllByRole("article", { name: "song.mp3" });
    expect(screen.getAllByRole("article", { name: "song.mp3" })).toHaveLength(2);
    const doneRow = document.querySelector<HTMLElement>("[data-job-id='1']");
    expect(doneRow).not.toBeNull();
    expect(within(doneRow!).getByRole("button", { name: "Open location" })).toBeInTheDocument();
    expect(within(doneRow!).getByRole("button", { name: "Compare" })).toBeInTheDocument();
    expect(screen.getByText("exists already")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /Done\s*2/i })).toBeInTheDocument();
  });

  it("keeps an old waiting row and its controls behind a newer done row", async () => {
    setupInvoke({
      jobs: [
        makeJob({
          id: 1,
          state: "queued",
          inputPath: "D:\\Music\\song.mp3",
          outputPath: "D:\\Out\\song.mp3",
        }),
        makeJob({
          id: 2,
          state: "done",
          inputPath: "D:\\Music\\song.mp3",
          outputPath: "D:\\Out\\song.mp3",
        }),
      ],
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    await screen.findAllByRole("article", { name: "song.mp3" });
    expect(screen.getAllByRole("article", { name: "song.mp3" })).toHaveLength(2);
    expect(screen.getByRole("button", { name: /Waiting\s*1/i })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /Done\s*1/i })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Continue" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Cancel all" })).toBeEnabled();
    const waitingRow = document.querySelector<HTMLElement>("[data-job-id='1']");
    expect(waitingRow).not.toBeNull();
    expect(within(waitingRow!).getByRole("button", { name: "Cancel" })).toBeInTheDocument();
    const doneRow = document.querySelector<HTMLElement>("[data-job-id='2']");
    expect(doneRow).not.toBeNull();
    expect(within(doneRow!).getByRole("button", { name: "Open location" })).toBeInTheDocument();
  });

  it("shows one row and one count for the same Windows song with other path case or slash", async () => {
    setupInvoke({
      jobs: [
        makeJob({
          id: 1,
          state: "done",
          inputPath: "D:\\Music\\song.mp3",
          outputPath: "D:\\Out\\song.mp3",
        }),
        makeJob({
          id: 2,
          state: "done",
          inputPath: "d:\\music\\song.mp3",
          outputPath: "d:/out/song.mp3",
        }),
      ],
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    await screen.findByRole("article", { name: "song.mp3" });
    expect(screen.getAllByRole("article", { name: "song.mp3" })).toHaveLength(1);
    expect(screen.getByRole("button", { name: /Done\s*1/i })).toBeInTheDocument();
  });

  it("shows a failed and a skipped reason from the ending event without a finished list read", async () => {
    const jobsRef = setupInvoke({
      appState: makeAppState({
        running: [{ kind: "batch", attemptId: 41, lastSeq: 0 }],
      }),
      jobs: [
        makeJob({ id: 1, inputPath: "D:\\Music\\broken.mp3", state: "restoring" }),
        makeJob({ id: 2, inputPath: "D:\\Music\\dup.mp3", state: "restoring" }),
      ],
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));
    await screen.findByRole("article", { name: "broken.mp3" });
    // Hold every later list read so only the event can supply the reason.
    jobsRef.current = [];
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") return Promise.resolve(makeAppState());
      if (command === "list_jobs") return new Promise(() => {});
      if (command === "list_triage_items") return Promise.resolve([]);
      return Promise.resolve(null);
    });
    act(() => {
      createdChannels[0].onmessage?.(
        progressEvent(1, 41, 1, "failed", { message: "decode error: invalid frame header" }),
      );
    });
    expect(
      await screen.findByText("Could not read this file. Check that it plays and try again."),
    ).toBeInTheDocument();
    act(() => {
      createdChannels[0].onmessage?.(
        progressEvent(2, 41, 2, "skipped", { message: "exists already" }),
      );
    });
    expect(await screen.findByText("exists already")).toBeInTheDocument();
  });

  it("shows a running song after reload with no stream yet beside a newer waiting row", async () => {
    setupInvoke({
      appState: makeAppState({ running: [{ kind: "batch", attemptId: 50, lastSeq: 0 }] }),
      jobs: [
        makeJob({
          id: 1,
          state: "restoring",
          inputPath: "D:\\Music\\song.mp3",
          outputPath: "D:\\Out\\song.mp3",
        }),
        makeJob({
          id: 2,
          state: "queued",
          inputPath: "D:\\Music\\song.mp3",
          outputPath: "D:\\Out\\song.mp3",
        }),
      ],
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));
    await screen.findAllByRole("article", { name: "song.mp3" });
    await new Promise((resolve) => setTimeout(resolve, 100));
    expect(document.querySelector("[data-job-id='1']")).not.toBeNull();
    expect(document.querySelector("[data-job-id='2']")).not.toBeNull();
    expect(screen.getByRole("button", { name: /Active\s*1/i })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /Waiting\s*1/i })).toBeInTheDocument();
  });

  it("retries a failed ending read on its own and clears the message after a good read", async () => {
    const initial = [
      makeJob({
        id: 1,
        inputPath: "D:\\Music\\a.mp3",
        outputPath: "D:\\Out\\a.flac",
        state: "restoring",
      }),
    ];
    const final = [{ ...initial[0], state: "done" as const, clamped: 9 }];
    let failNext = false;
    let serveFinal = false;
    setupInvoke({
      appState: makeAppState({
        running: [{ kind: "batch", attemptId: 62, lastSeq: 0 }],
      }),
      jobs: initial,
      listJobs: () => {
        if (failNext) {
          failNext = false;
          return Promise.reject(new Error("disk busy"));
        }
        return Promise.resolve(serveFinal ? final : initial);
      },
    });
    const raf = spyAnimationFrames();
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));
    await screen.findByRole("article", { name: "a.mp3" });
    await new Promise((resolve) => setTimeout(resolve, 100));
    const listJobsCalls = () =>
      invokeMock.mock.calls.filter((call) => call[0] === "list_jobs").length;
    const baseline = listJobsCalls();
    serveFinal = true;
    failNext = true;
    act(() => {
      createdChannels[0].onmessage?.(progressEvent(1, 62, 1, "done"));
      raf.flush();
    });
    expect(
      await screen.findByText("Melomae could not read the queue. Try again."),
    ).toBeInTheDocument();
    expect(listJobsCalls()).toBe(baseline + 1);
    await waitFor(() => expect(screen.getByText("9 clamped")).toBeInTheDocument(), {
      timeout: 3000,
    });
    expect(listJobsCalls()).toBe(baseline + 2);
    expect(
      screen.queryByText("Melomae could not read the queue. Try again."),
    ).not.toBeInTheDocument();
    raf.restore();
  });

  it("keeps retrying a failed ending read with a wait capped at 30 seconds", async () => {
    const initial = [
      makeJob({
        id: 1,
        inputPath: "D:\\Music\\a.mp3",
        outputPath: "D:\\Out\\a.flac",
        state: "restoring",
      }),
    ];
    let failAll = false;
    setupInvoke({
      appState: makeAppState({
        running: [{ kind: "batch", attemptId: 63, lastSeq: 0 }],
      }),
      jobs: initial,
      listJobs: () => {
        if (failAll) {
          return Promise.reject(new Error("disk busy"));
        }
        return Promise.resolve(initial);
      },
    });
    const raf = spyAnimationFrames();
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));
    await screen.findByRole("article", { name: "a.mp3" });
    await new Promise((resolve) => setTimeout(resolve, 100));
    const listJobsCalls = () =>
      invokeMock.mock.calls.filter((call) => call[0] === "list_jobs").length;
    const baseline = listJobsCalls();
    failAll = true;
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const settle = async () => {
      await act(async () => {
        for (let i = 0; i < 8; i += 1) {
          await Promise.resolve();
        }
      });
    };
    const advance = async (ms: number) => {
      await act(async () => {
        vi.advanceTimersByTime(ms);
        await Promise.resolve();
      });
      await settle();
      return listJobsCalls() - baseline;
    };
    act(() => {
      createdChannels[0].onmessage?.(progressEvent(1, 63, 1, "done"));
      raf.flush();
    });
    await settle();
    expect(
      screen.getByText("Melomae could not read the queue. Try again."),
    ).toBeInTheDocument();
    expect(listJobsCalls() - baseline).toBe(1);

    // Waits of 1, 2, 4, 8, 16, then 30 seconds at the cap.
    expect(await advance(1000)).toBe(2);
    expect(await advance(2000)).toBe(3);
    expect(await advance(4000)).toBe(4);
    expect(await advance(8000)).toBe(5);
    expect(await advance(16_000)).toBe(6);
    expect(await advance(29_999)).toBe(6);
    expect(await advance(1)).toBe(7);
    expect(await advance(30_000)).toBe(8);
    expect(
      screen.getByText("Melomae could not read the queue. Try again."),
    ).toBeInTheDocument();
    vi.useRealTimers();
    raf.restore();
  });

  it("clears the message when the store answers at 10 seconds after a failed ending read", async () => {
    const initial = [
      makeJob({
        id: 1,
        inputPath: "D:\\Music\\a.mp3",
        outputPath: "D:\\Out\\a.flac",
        state: "restoring",
      }),
    ];
    const final = [{ ...initial[0], state: "done" as const, clamped: 9 }];
    let failAll = false;
    let serveFinal = false;
    setupInvoke({
      appState: makeAppState({
        running: [{ kind: "batch", attemptId: 68, lastSeq: 0 }],
      }),
      jobs: initial,
      listJobs: () => {
        if (failAll) {
          return Promise.reject(new Error("disk busy"));
        }
        return Promise.resolve(serveFinal ? final : initial);
      },
    });
    const raf = spyAnimationFrames();
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));
    await screen.findByRole("article", { name: "a.mp3" });
    await new Promise((resolve) => setTimeout(resolve, 100));
    const listJobsCalls = () =>
      invokeMock.mock.calls.filter((call) => call[0] === "list_jobs").length;
    const baseline = listJobsCalls();
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const settle = async () => {
      await act(async () => {
        for (let i = 0; i < 8; i += 1) {
          await Promise.resolve();
        }
      });
    };
    const advance = async (ms: number) => {
      await act(async () => {
        vi.advanceTimersByTime(ms);
        await Promise.resolve();
      });
      await settle();
      return listJobsCalls() - baseline;
    };
    failAll = true;
    serveFinal = true;
    act(() => {
      createdChannels[0].onmessage?.(progressEvent(1, 68, 1, "done"));
      raf.flush();
    });
    await settle();
    expect(listJobsCalls() - baseline).toBe(1);
    expect(
      screen.getByText("Melomae could not read the queue. Try again."),
    ).toBeInTheDocument();
    expect(await advance(1000)).toBe(2);
    expect(await advance(2000)).toBe(3);
    expect(await advance(4000)).toBe(4);
    expect(await advance(3000)).toBe(4);
    // The store answers at 10 seconds. The next retry reads it at 15 seconds.
    failAll = false;
    expect(await advance(5000)).toBe(5);
    expect(
      screen.queryByText("Melomae could not read the queue. Try again."),
    ).not.toBeInTheDocument();
    expect(screen.getByText("9 clamped")).toBeInTheDocument();
    expect(vi.getTimerCount()).toBe(0);
    raf.restore();
  });

  it("keeps the pending trailing ending read at unmount", async () => {
    const initial = [
      makeJob({
        id: 1,
        inputPath: "D:\\Music\\a.mp3",
        outputPath: "D:\\Out\\a.flac",
        state: "restoring",
      }),
      makeJob({
        id: 2,
        inputPath: "D:\\Music\\b.mp3",
        outputPath: "D:\\Out\\b.flac",
        state: "restoring",
      }),
    ];
    const final = [
      { ...initial[0], state: "done" as const },
      { ...initial[1], state: "done" as const, clamped: 7 },
    ];
    let serveFinal = false;
    setupInvoke({
      appState: makeAppState({
        running: [{ kind: "batch", attemptId: 64, lastSeq: 0 }],
      }),
      jobs: initial,
      listJobs: () => Promise.resolve(serveFinal ? final : initial),
    });
    const raf = spyAnimationFrames();
    const view = render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));
    await screen.findByRole("article", { name: "a.mp3" });
    await new Promise((resolve) => setTimeout(resolve, 100));
    const listJobsCalls = () =>
      invokeMock.mock.calls.filter((call) => call[0] === "list_jobs").length;
    const baseline = listJobsCalls();
    act(() => {
      createdChannels[0].onmessage?.(progressEvent(1, 64, 1, "done"));
      raf.flush();
    });
    await waitFor(() => expect(listJobsCalls()).toBe(baseline + 1));
    serveFinal = true;
    await new Promise((resolve) => setTimeout(resolve, 100));
    act(() => {
      createdChannels[0].onmessage?.(progressEvent(2, 64, 2, "done"));
      raf.flush();
    });
    view.unmount();
    await new Promise((resolve) => setTimeout(resolve, 1300));
    expect(listJobsCalls()).toBe(baseline + 2);
    raf.restore();
  });

  it("schedules no retry timer and no read after unmount when an in-flight ending read fails", async () => {
    const initial = [
      makeJob({
        id: 1,
        inputPath: "D:\\Music\\a.mp3",
        outputPath: "D:\\Out\\a.flac",
        state: "restoring",
      }),
    ];
    let listJobsCalls = 0;
    let rejectRead: ((error: Error) => void) | null = null;
    let holdRead = false;
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") {
        return Promise.resolve(
          makeAppState({ running: [{ kind: "batch", attemptId: 82, lastSeq: 0 }] }),
        );
      }
      if (command === "list_jobs") {
        listJobsCalls += 1;
        if (holdRead) {
          return new Promise<JobView[]>((_resolve, reject) => {
            rejectRead = reject;
          });
        }
        return Promise.resolve(initial);
      }
      if (command === "list_triage_items") return Promise.resolve([] as TriageView[]);
      if (command === "attach_batch") return Promise.resolve(82);
      return Promise.resolve(null);
    });
    const raf = spyAnimationFrames();
    const view = render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));
    await screen.findByRole("article", { name: "a.mp3" });
    await new Promise((resolve) => setTimeout(resolve, 100));
    const baseline = listJobsCalls;
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const settle = async () => {
      await act(async () => {
        for (let i = 0; i < 8; i += 1) {
          await Promise.resolve();
        }
      });
    };
    holdRead = true;
    act(() => {
      createdChannels[0].onmessage?.(progressEvent(1, 82, 1, "done"));
      raf.flush();
    });
    await settle();
    expect(listJobsCalls - baseline).toBe(1);
    view.unmount();
    await settle();
    expect(vi.getTimerCount()).toBe(0);
    await act(async () => {
      rejectRead?.(new Error("disk busy"));
      await Promise.resolve();
    });
    await settle();
    expect(vi.getTimerCount()).toBe(0);
    await act(async () => {
      vi.advanceTimersByTime(1000);
      await Promise.resolve();
    });
    await settle();
    expect(listJobsCalls - baseline).toBe(1);
    raf.restore();
  });

  it("still reads ending rows after a StrictMode remount", async () => {
    const initial = [
      makeJob({
        id: 1,
        inputPath: "D:\\Music\\a.mp3",
        outputPath: "D:\\Out\\a.flac",
        state: "restoring",
      }),
    ];
    setupInvoke({
      appState: makeAppState({
        running: [{ kind: "batch", attemptId: 84, lastSeq: 0 }],
      }),
      jobs: initial,
    });
    const raf = spyAnimationFrames();
    render(
      <StrictMode>
        <AppStateProvider>
          <QueueScreen />
        </AppStateProvider>
      </StrictMode>,
    );
    await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));
    await screen.findAllByRole("article", { name: "a.mp3" });
    await new Promise((resolve) => setTimeout(resolve, 100));
    const listJobsCalls = () =>
      invokeMock.mock.calls.filter((call) => call[0] === "list_jobs").length;
    const baseline = listJobsCalls();
    act(() => {
      createdChannels[0].onmessage?.(progressEvent(1, 84, 1, "done"));
      raf.flush();
    });
    await waitFor(() => expect(listJobsCalls()).toBeGreaterThan(baseline));
    raf.restore();
  });

  it("reads the list again when Cancel answers that the job is not running", async () => {
    let jobs = [
      makeJob({
        id: 1,
        inputPath: "D:\\Music\\old.mp3",
        outputPath: "D:\\Out\\old.flac",
        state: "restoring",
      }),
    ];
    let listJobsCalls = 0;
    let cancelJobCalls = 0;
    invokeMock.mockImplementation((command: string, args?: Record<string, unknown>) => {
      if (command === "get_app_state") {
        return Promise.resolve(makeAppState({ recoveryPending: true, running: [] }));
      }
      if (command === "list_jobs") {
        listJobsCalls += 1;
        return Promise.resolve(jobs);
      }
      if (command === "list_triage_items") return Promise.resolve([] as TriageView[]);
      if (command === "cancel_job") {
        cancelJobCalls += 1;
        return Promise.reject({
          code: "job_not_running",
          message: "That job is not running now. Refresh the queue to see its state.",
          detail: `job ${Number(args?.jobId)} is not running in the current batch`,
        });
      }
      return Promise.resolve(null);
    });
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    const row = await screen.findByRole("article", { name: "old.mp3" });
    await new Promise((resolve) => setTimeout(resolve, 100));
    const callsBefore = listJobsCalls;
    jobs = jobs.map((job) => ({ ...job, state: "queued" as const }));
    fireEvent.click(within(row).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(listJobsCalls).toBeGreaterThan(callsBefore));
    await waitFor(() =>
      expect(document.querySelector("[data-job-id='1']")?.textContent).toContain("Waiting"),
    );
    expect(cancelJobCalls).toBe(1);
    expect(
      await screen.findByText("That job is not running now. Refresh the queue to see its state."),
    ).toBeInTheDocument();
  });

  it("reads at most about once a second for 2000 ended songs and keeps the last state", async () => {
    const n = 2000;
    const initialJobs = Array.from({ length: n }, (_, index) =>
      makeJob({
        id: index + 1,
        inputPath: `D:\\Music\\batch-${index + 1}.mp3`,
        outputPath: `D:\\Out\\batch-${index + 1}.flac`,
        state: "queued",
      }),
    );
    const finalJobs = initialJobs.map((job, index) => ({
      ...job,
      state: "done" as const,
      clamped: index === 0 ? 9 : 0,
      unsupportedFields: index === 0 ? ["DESCRIPTION"] : [],
    }));
    let serveFinal = false;
    setupInvoke({
      appState: makeAppState({
        running: [{ kind: "batch", attemptId: 42, lastSeq: 0 }],
      }),
      jobs: initialJobs,
      listJobs: () => Promise.resolve(serveFinal ? finalJobs : initialJobs),
    });
    const raf = spyAnimationFrames();
    render(
      <AppStateProvider>
        <QueueScreen />
      </AppStateProvider>,
    );
    await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));
    await screen.findByRole("article", { name: "batch-1.mp3" });
    const listJobsCalls = () =>
      invokeMock.mock.calls.filter((call) => call[0] === "list_jobs").length;
    const baseline = listJobsCalls();
    for (let index = 0; index < n - 1; index += 1) {
      act(() => {
        createdChannels[0].onmessage?.(progressEvent(index + 1, 42, index + 1, "done"));
        raf.flush();
      });
    }
    expect(listJobsCalls()).toBe(baseline + 1);
    serveFinal = true;
    act(() => {
      createdChannels[0].onmessage?.(progressEvent(n, 42, n, "done"));
      raf.flush();
    });
    expect(await screen.findByText("9 clamped", {}, { timeout: 5000 })).toBeInTheDocument();
    expect(screen.getByText("1 tag fields")).toBeInTheDocument();
    await new Promise((resolve) => setTimeout(resolve, 50));
    expect(listJobsCalls() - baseline).toBeLessThanOrEqual(2);
    raf.restore();
  }, 60000);
});
