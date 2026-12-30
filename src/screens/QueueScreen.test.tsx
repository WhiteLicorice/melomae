import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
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
const revealMock = vi.hoisted(() => vi.fn(async () => {}));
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

vi.mock("@tauri-apps/plugin-opener", () => ({
  revealItemInDir: revealMock,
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
      restoreDefault: true,
      device: "auto",
      volumeMatching: true,
      invalidKeys: [],
    },
    device: { configured: "auto", gpuAvailable: true },
    model: {
      state: "ready",
      path: "apollo.onnx",
      expectedSha256: "pin",
      actualSha256: "pin",
    },
    cuda: {
      consent: "accepted",
      agreements: [],
      installed: true,
      libDir: "C:\\cuda",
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
    etaSeconds?: number | null;
    message?: string | null;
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
      },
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
  retryJob?: (jobId: number) => Promise<{ attemptId: number; oldJobId: number }>;
  attachBatch?: () => Promise<number | null>;
}) {
  const jobsRef = { current: opts.jobs ?? [] };
  invokeMock.mockImplementation((command: string, args?: Record<string, unknown>) => {
    if (command === "get_app_state") return Promise.resolve(opts.appState ?? makeAppState());
    if (command === "list_jobs") return Promise.resolve(jobsRef.current);
    if (command === "list_triage_items") return Promise.resolve(opts.triage ?? []);
    if (command === "attach_batch") {
      return opts.attachBatch
        ? opts.attachBatch()
        : Promise.resolve(opts.appState?.running[0]?.attemptId ?? null);
    }
    if (command === "cancel_job") {
      return opts.cancelJob
        ? opts.cancelJob(Number(args?.jobId))
        : Promise.resolve(null);
    }
    if (command === "cancel_batch") {
      return opts.cancelBatch ? opts.cancelBatch() : Promise.resolve(null);
    }
    if (command === "retry_job") {
      return opts.retryJob
        ? opts.retryJob(Number(args?.jobId))
        : Promise.resolve({ attemptId: 99, oldJobId: Number(args?.jobId) });
    }
    return Promise.reject(new Error(`Unexpected command: ${command}`));
  });
  return jobsRef;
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
    revealMock.mockClear();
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
      jobs: [makeJob({ id: 10, state: "queued" })],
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
    expect(screen.getByText("MP3 128 kb/s")).toBeInTheDocument();
    expect(screen.getByText("Can restore")).toBeInTheDocument();

    const live = screen.getByRole("status", { hidden: false }).closest("[aria-live='polite']")
      ?? document.querySelector("[aria-live='polite']");
    expect(live?.textContent).toMatch(/Reading/);

    act(() => {
      ch.onmessage?.(progressEvent(10, 7, 2, "restoring", { chunk: 4, chunks: 12, etaSeconds: 660 }));
    });
    await waitFor(() => {
      const bar = screen.getByRole("progressbar");
      expect(bar).toHaveAttribute("aria-valuenow", "33");
      expect(screen.getByText("4 / 12")).toBeInTheDocument();
      expect(screen.getByText("11 min")).toBeInTheDocument();
    });

    // Polite live region announces stage change, never chunk counts.
    expect(live?.textContent).toMatch(/Restoring/);
    expect(live?.textContent).not.toMatch(/4 \/ 12|33%/);

    // Another chunk must not change the live region text.
    const liveAfterStage = live?.textContent;
    act(() => {
      ch.onmessage?.(progressEvent(10, 7, 3, "restoring", { chunk: 5, chunks: 12, etaSeconds: 600 }));
    });
    await waitFor(() => expect(screen.getByText("5 / 12")).toBeInTheDocument());
    expect(live?.textContent).toBe(liveAfterStage);

    act(() => {
      ch.onmessage?.(progressEvent(10, 7, 4, "encoding"));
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
    await waitFor(() => expect(screen.getByText("Done")).toBeInTheDocument());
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

    await waitFor(() => expect(screen.getByText("Audio only")).toBeInTheDocument());
    expect(screen.queryByText("Restoring")).not.toBeInTheDocument();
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
    });
    // EventHub sends the fallback notice immediately without batching into the next chunk.
    act(() => {
      ch.onmessage?.(
        progressEvent(3, 3, 2, "restoring", {
          message: "the GPU restore failed: CUDA out of memory. Falling back to the CPU.",
        }),
      );
    });
    await waitFor(() => expect(screen.getByText("CPU instead of GPU")).toBeInTheDocument());
    act(() => {
      // Next CPU chunk must NOT erase the fallback chip, and ETA must jump up to CPU estimate.
      ch.onmessage?.(progressEvent(3, 3, 3, "restoring", { chunk: 0, chunks: 12, etaSeconds: 720 }));
    });

    expect(await screen.findByText("CPU instead of GPU")).toBeInTheDocument();
    expect(await screen.findByText("12 min")).toBeInTheDocument();
    const details = screen.getByText("Details").closest("details");
    expect(details).not.toHaveAttribute("open");
    expect(details?.textContent).toContain("CUDA out of memory");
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

    const details = screen.getByText("Details").closest("details");
    expect(details).not.toHaveAttribute("open");
    fireEvent.click(screen.getByText("Details"));
    expect(screen.getByText(/symphonia malformed packet 0xdead/)).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Copy" }));
    await waitFor(() =>
      expect(writeText).toHaveBeenCalledWith("decode error: symphonia malformed packet 0xdead"),
    );

    fireEvent.click(retryBtn);
    await waitFor(() => expect(retrySpy).toHaveBeenCalledWith(8));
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
    await act(async () => {
      vi.advanceTimersByTime(60_000);
    });
    expect(screen.queryByText(/No updates/i)).not.toBeInTheDocument();

    await act(async () => {
      vi.advanceTimersByTime(125_000);
    });
    expect(screen.getByText("No updates (3 min)")).toBeInTheDocument();
    const reconnect = screen.getByRole("button", { name: "Reconnect" });
    fireEvent.click(reconnect);
    await act(async () => {
      await Promise.resolve();
    });
    expect(screen.queryByText("No updates (3 min)")).not.toBeInTheDocument();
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
        progressEvent(15, 15, 3, "restoring", { chunk: 7, chunks: 12, etaSeconds: 300 }),
      );
    });

    expect(await screen.findByText("7 / 12")).toBeInTheDocument();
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

    // Filter chips show counts.
    const failedChip = screen.getByRole("button", { name: /Failed\s*1/i });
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

  it("opens file location only for paths held by the database job rows", async () => {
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
      expect(revealMock).toHaveBeenCalledWith("D:\\Out\\song.flac");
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

    // Send 500 rapid chunk progress events in one burst and measure coalescing.
    const ch = createdChannels[0];
    const t1 = performance.now();
    act(() => {
      for (let seq = 1; seq <= 500; seq++) {
        ch.onmessage?.(
          progressEvent(1, 50, seq, "restoring", {
            chunk: seq % 12,
            chunks: 12,
            etaSeconds: 600 - (seq % 100),
          }),
        );
      }
    });
    const streamMs = performance.now() - t1;
    await waitFor(() => {
      expect(screen.getByText("8 / 12")).toBeInTheDocument();
    });
    console.info(
      `[PROFILE-500] mount=${mountMs.toFixed(1)}ms renderedRows=${renderedRows.length}/499 burst500=${streamMs.toFixed(1)}ms`,
    );
  });
});
