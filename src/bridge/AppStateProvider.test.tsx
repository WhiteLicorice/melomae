import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { Envelope } from "../bindings";
import { AppStateProvider, useApp } from "./AppStateProvider";

const invokeMock = vi.hoisted(() => vi.fn());
const createdChannels = vi.hoisted(() => [] as Array<{ onmessage: ((e: Envelope) => void) | null }>);

vi.mock("@tauri-apps/api/core", () => ({
  invoke: invokeMock,
  Channel: class {
    onmessage: ((e: Envelope) => void) | null = null;
    constructor() {
      createdChannels.push(this);
    }
  },
}));

const readyState = {
  processStartId: 42,
  recovery: null,
  recoveryPending: false,
  pendingJobs: [],
  running: [],
  settings: {
    outputFolder: null,
    outputFormat: "flac",
    restoreDefault: true,
    device: "auto",
    volumeMatching: true,
    invalidKeys: [],
  },
  device: { configured: "auto", gpuAvailable: false, nvidiaGpu: true },
  model: {
    state: "ready",
    path: "apollo.onnx",
    expectedSha256: "pin",
    actualSha256: "pin",
  },
  cuda: {
    consent: "not_asked",
    agreements: [],
    otherComponents: [],
    installed: false,
    libDir: null,
  },
};

function Probe({ onRender }: { onRender?: () => void }) {
  onRender?.();
  const app = useApp();
  const latestSeq = app.bridge.streams["batch:1"]?.lastSeq ?? "";
  return (
    <div>
      <span data-testid="route">{app.route}</span>
      <span data-testid="load-error-msg">{app.error?.message ?? ""}</span>
      <span data-testid="load-error-detail">{app.error?.detail ?? ""}</span>
      <span data-testid="jobs">{app.jobs.length}</span>
      <span data-testid="jobs-loaded">{String(app.jobsLoaded)}</span>
      <span data-testid="jobs-error">{app.jobsError?.message ?? ""}</span>
      <span data-testid="triage">{app.triageItems.length}</span>
      <span data-testid="triage-loaded">{String(app.triageLoaded)}</span>
      <span data-testid="triage-error">{app.triageError?.message ?? ""}</span>
      <span data-testid="history-version">{app.historyVersion}</span>
      <span data-testid="streams">{Object.keys(app.bridge.streams).join(",")}</span>
      <span data-testid="latest-seq">{String(latestSeq)}</span>
      <button type="button" onClick={() => app.navigate("queue")}>
        Go Queue
      </button>
      <button type="button" onClick={() => void app.startScan(["D:\\Music"]).catch(() => {})}>
        Start Scan
      </button>
      <button type="button" onClick={() => void app.attachScan()}>
        Attach Scan
      </button>
      <button
        type="button"
        onClick={() =>
          void app
            .startBatch([
              { inputRoot: "D:\\Music", inputPath: "D:\\Music\\a.mp3", restoreEnabled: true },
            ])
            .catch(() => {})
        }
      >
        Start Batch
      </button>
      <button type="button" onClick={() => void app.refresh().catch(() => {})}>
        Refresh App
      </button>
      <button type="button" onClick={() => void app.refreshJobs().catch(() => {})}>
        Refresh Jobs
      </button>
      <button type="button" onClick={() => void app.refreshTriage().catch(() => {})}>
        Refresh Triage
      </button>
      <button type="button" onClick={() => void app.startCudaDownload().catch(() => {})}>
        Start CUDA
      </button>
    </div>
  );
}

describe("AppStateProvider", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    createdChannels.length = 0;
    window.location.hash = "";
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  it("throws when useApp is called outside AppStateProvider", () => {
    const errSpy = vi.spyOn(console, "error").mockImplementation(() => {});
    expect(() => render(<Probe />)).toThrow(/AppStateProvider/);
    errSpy.mockRestore();
  });

  it("starts a scan once, drops a duplicate attach channel, and refreshes triage on finish", async () => {
    let triageCalls = 0;
    const triageRows = [
      {
        path: "D:\\Music\\a.mp3",
        sizeBytes: 100,
        modifiedAt: 1,
        verdict: "restore",
        scannedAt: 2,
      },
    ];
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") return Promise.resolve(readyState);
      if (command === "start_scan") return Promise.resolve({ attemptId: 7 });
      if (command === "attach_scan") return Promise.resolve(7);
      if (command === "list_jobs") return Promise.resolve([]);
      if (command === "list_triage_items") {
        triageCalls++;
        return Promise.resolve(triageCalls === 1 ? [] : triageRows);
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });

    render(
      <AppStateProvider>
        <Probe />
      </AppStateProvider>,
    );

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith("get_app_state", undefined, undefined);
      expect(screen.getByTestId("triage-loaded")).toHaveTextContent("true");
    });

    fireEvent.click(screen.getByRole("button", { name: "Start Scan" }));
    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith(
        "start_scan",
        expect.objectContaining({ roots: ["D:\\Music"] }),
        undefined,
      );
    });
    expect(createdChannels).toHaveLength(1);

    fireEvent.click(screen.getByRole("button", { name: "Attach Scan" }));
    expect(invokeMock).not.toHaveBeenCalledWith("attach_scan", expect.anything(), undefined);
    expect(createdChannels).toHaveLength(1);

    const scanChannel = createdChannels[0];
    act(() => {
      scanChannel.onmessage?.({
        jobId: null,
        runKind: "scan",
        attemptId: 7,
        seq: 1,
        stage: "finished",
        payload: {
          kind: "scanFinished",
          report: { scanned: 1, skipped: 0, removed: 0, unreadable: 0, skips: [], cancelled: false },
        },
      });
    });

    await waitFor(() => {
      expect(screen.getByTestId("triage")).toHaveTextContent("1");
      expect(screen.getByTestId("triage-loaded")).toHaveTextContent("true");
    });
    expect(screen.getByTestId("streams")).toHaveTextContent("scan");
  });

  it("keeps the live batch channel when a second start is refused", async () => {
    let startCalls = 0;
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") return Promise.resolve(readyState);
      if (command === "start_batch") {
        startCalls++;
        if (startCalls === 1) {
          return Promise.resolve({ attemptId: 1 });
        }
        return Promise.reject({
          code: "batch_already_running",
          message: "A batch is already running.",
          detail: "busy",
        });
      }
      if (command === "list_jobs") return Promise.resolve([]);
      if (command === "list_triage_items") return Promise.resolve([]);
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });

    render(
      <AppStateProvider>
        <Probe />
      </AppStateProvider>,
    );

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith("get_app_state", undefined, undefined);
    });

    fireEvent.click(screen.getByRole("button", { name: "Start Batch" }));
    await waitFor(() => {
      expect(createdChannels).toHaveLength(1);
    });
    const liveChannel = createdChannels[0];

    fireEvent.click(screen.getByRole("button", { name: "Start Batch" }));
    await waitFor(() => {
      expect(startCalls).toBe(2);
    });

    act(() => {
      liveChannel.onmessage?.({
        jobId: 1,
        runKind: "batch",
        attemptId: 1,
        seq: 2,
        stage: "restoring",
        payload: {
          kind: "batchProgress",
          event: { jobId: 1, stage: "restoring", chunk: 1, chunks: 2, channel: 0 },
        },
      });
      liveChannel.onmessage?.({
        jobId: null,
        runKind: "batch",
        attemptId: 1,
        seq: 3,
        stage: "finished",
        payload: { kind: "batchFinished", report: { outcomes: [], storeFailure: null } },
      });
    });

    await waitFor(() => {
      expect(screen.getByTestId("latest-seq")).toHaveTextContent("2");
      expect(screen.getByTestId("history-version")).toHaveTextContent("1");
    });
  });

  it("batches progress events per animation frame and flushes end events immediately", async () => {
    const rafCallbacks: FrameRequestCallback[] = [];
    vi.spyOn(window, "requestAnimationFrame").mockImplementation((cb) => {
      rafCallbacks.push(cb);
      return rafCallbacks.length;
    });
    vi.spyOn(window, "cancelAnimationFrame").mockImplementation(() => {});

    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") return Promise.resolve(readyState);
      if (command === "start_batch") return Promise.resolve({ attemptId: 3 });
      if (command === "list_jobs") return Promise.resolve([]);
      if (command === "list_triage_items") return Promise.resolve([]);
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });

    let renders = 0;
    render(
      <AppStateProvider>
        <Probe onRender={() => { renders++; }} />
      </AppStateProvider>,
    );

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith("get_app_state", undefined, undefined);
    });

    fireEvent.click(screen.getByRole("button", { name: "Start Batch" }));
    await waitFor(() => {
      expect(createdChannels).toHaveLength(1);
    });

    const rendersBefore = renders;
    const ch = createdChannels[0];
    act(() => {
      for (let seq = 1; seq <= 3; seq++) {
        ch.onmessage?.({
          jobId: 1,
          runKind: "batch",
          attemptId: 3,
          seq,
          stage: "restoring",
          payload: {
            kind: "batchProgress",
            event: { jobId: 1, stage: "restoring", chunk: seq, chunks: 10, channel: 0 },
          },
        });
      }
    });

    // No state flush before animation frame fires.
    expect(renders).toBe(rendersBefore);
    expect(rafCallbacks).toHaveLength(1);

    act(() => {
      rafCallbacks[0](16);
    });
    expect(screen.getByTestId("latest-seq")).toHaveTextContent("3");
    expect(renders).toBe(rendersBefore + 1);

    // End event flushes synchronously without needing another animation frame.
    act(() => {
      ch.onmessage?.({
        jobId: 1,
        runKind: "batch",
        attemptId: 3,
        seq: 4,
        stage: "restoring",
        payload: {
          kind: "batchProgress",
          event: { jobId: 1, stage: "restoring", chunk: 4, chunks: 10, channel: 0 },
        },
      });
      ch.onmessage?.({
        jobId: null,
        runKind: "batch",
        attemptId: 3,
        seq: 5,
        stage: "finished",
        payload: { kind: "batchFinished", report: { outcomes: [], storeFailure: null } },
      });
    });

    expect(screen.getByTestId("latest-seq")).toHaveTextContent("4");
    expect(screen.getByTestId("streams")).toHaveTextContent("batch:null");
  });

  it("exposes failed list reads instead of swallowing errors", async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") return Promise.resolve(readyState);
      if (command === "list_jobs") {
        return Promise.reject({
          code: "store_error",
          message: "Could not read jobs.",
          detail: "locked",
        });
      }
      if (command === "list_triage_items") {
        return Promise.reject({
          code: "store_error",
          message: "Could not read triage items.",
          detail: "locked",
        });
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });

    render(
      <AppStateProvider>
        <Probe />
      </AppStateProvider>,
    );

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith("get_app_state", undefined, undefined);
    });

    fireEvent.click(screen.getByRole("button", { name: "Refresh Jobs" }));
    fireEvent.click(screen.getByRole("button", { name: "Refresh Triage" }));

    await waitFor(() => {
      expect(screen.getByTestId("jobs-error")).toHaveTextContent("Could not read jobs.");
      expect(screen.getByTestId("triage-error")).toHaveTextContent("Could not read triage items.");
    });
    expect(screen.getByTestId("jobs-loaded")).toHaveTextContent("false");
    expect(screen.getByTestId("triage-loaded")).toHaveTextContent("false");
  });

  it("ignores older out-of-order list responses", async () => {
    let jobCalls = 0;
    const resolvers: Array<(rows: unknown) => void> = [];
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") return Promise.resolve(readyState);
      if (command === "list_triage_items") return Promise.resolve([]);
      if (command === "list_jobs") {
        jobCalls++;
        if (jobCalls === 1) {
          return Promise.resolve([]);
        }
        return new Promise((resolve) => {
          resolvers.push(resolve);
        });
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });

    render(
      <AppStateProvider>
        <Probe />
      </AppStateProvider>,
    );

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith("get_app_state", undefined, undefined);
      expect(screen.getByTestId("jobs-loaded")).toHaveTextContent("true");
    });

    fireEvent.click(screen.getByRole("button", { name: "Refresh Jobs" }));
    fireEvent.click(screen.getByRole("button", { name: "Refresh Jobs" }));
    expect(resolvers).toHaveLength(2);

    // Second (newer) read resolves first with 2 jobs.
    act(() => {
      resolvers[1]([
        { id: 1, inputPath: "a", restoreEnabled: true, state: "done", createdAt: 1 },
        { id: 2, inputPath: "b", restoreEnabled: true, state: "done", createdAt: 2 },
      ]);
    });
    await waitFor(() => {
      expect(screen.getByTestId("jobs")).toHaveTextContent("2");
      expect(screen.getByTestId("jobs-loaded")).toHaveTextContent("true");
    });

    // First (older) read resolves later with 0 jobs and must be ignored.
    await act(async () => {
      resolvers[0]([]);
      await Promise.resolve();
    });
    expect(screen.getByTestId("jobs")).toHaveTextContent("2");
  });

  it("keeps a new batch run alive when a stale pending attach resolves null or rejects (F9)", async () => {
    let resolveAttach!: (value: number | null) => void;
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") {
        return Promise.resolve({
          ...readyState,
          running: [{ kind: "batch", attemptId: 1, lastSeq: 0 }],
        });
      }
      if (command === "attach_batch") {
        return new Promise<number | null>((resolve) => {
          resolveAttach = resolve;
        });
      }
      if (command === "start_batch") {
        return Promise.resolve({ attemptId: 2 });
      }
      if (command === "list_jobs" || command === "list_triage_items") {
        return Promise.resolve([]);
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });

    render(
      <AppStateProvider>
        <Probe />
      </AppStateProvider>,
    );

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith("attach_batch", expect.anything(), undefined);
      expect(createdChannels).toHaveLength(1);
    });
    const staleAttachChannel = createdChannels[0];

    fireEvent.click(screen.getByRole("button", { name: "Start Batch" }));
    await waitFor(() => {
      expect(createdChannels).toHaveLength(2);
    });
    const newBatchChannel = createdChannels[1];

    // Stale attach resolves null after the new batch was already accepted.
    await act(async () => {
      resolveAttach(null);
      await Promise.resolve();
    });

    // Old channel events must be ignored; new channel events must still land.
    act(() => {
      staleAttachChannel.onmessage?.({
        jobId: 1,
        runKind: "batch",
        attemptId: 1,
        seq: 99,
        stage: "restoring",
        payload: {
          kind: "batchProgress",
          event: { jobId: 1, stage: "restoring", chunk: 9, chunks: 10, channel: 0 },
        },
      });
      newBatchChannel.onmessage?.({
        jobId: 1,
        runKind: "batch",
        attemptId: 2,
        seq: 1,
        stage: "restoring",
        payload: {
          kind: "batchProgress",
          event: { jobId: 1, stage: "restoring", chunk: 1, chunks: 2, channel: 0 },
        },
      });
      newBatchChannel.onmessage?.({
        jobId: null,
        runKind: "batch",
        attemptId: 2,
        seq: 2,
        stage: "finished",
        payload: { kind: "batchFinished", report: { outcomes: [], storeFailure: null } },
      });
    });

    await waitFor(() => {
      expect(screen.getByTestId("latest-seq")).toHaveTextContent("1");
      expect(screen.getByTestId("history-version")).toHaveTextContent("1");
    });
  });

  it("refreshes jobs and bumps history version when a batch finishes", async () => {
    let jobCalls = 0;
    const jobRows = [
      {
        id: 1,
        inputPath: "D:\\Music\\a.mp3",
        restoreEnabled: true,
        state: "done",
        createdAt: 1,
      },
    ];
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") return Promise.resolve(readyState);
      if (command === "start_batch") return Promise.resolve({ attemptId: 3 });
      if (command === "list_triage_items") return Promise.resolve([]);
      if (command === "list_jobs") {
        jobCalls++;
        return Promise.resolve(jobCalls === 1 ? [] : jobRows);
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });

    render(
      <AppStateProvider>
        <Probe />
      </AppStateProvider>,
    );

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith("get_app_state", undefined, undefined);
      expect(screen.getByTestId("jobs-loaded")).toHaveTextContent("true");
    });

    fireEvent.click(screen.getByRole("button", { name: "Start Batch" }));
    await waitFor(() => {
      expect(createdChannels).toHaveLength(1);
    });

    act(() => {
      createdChannels[0].onmessage?.({
        jobId: null,
        runKind: "batch",
        attemptId: 3,
        seq: 1,
        stage: "finished",
        payload: {
          kind: "batchFinished",
          report: { outcomes: [], storeFailure: null },
        },
      });
    });

    await waitFor(() => {
      expect(screen.getByTestId("jobs")).toHaveTextContent("1");
      expect(screen.getByTestId("jobs-loaded")).toHaveTextContent("true");
      expect(screen.getByTestId("history-version")).toHaveTextContent("1");
    });
    expect(screen.getByTestId("streams")).toHaveTextContent("batch:null");
  });

  it("feeds CUDA events into the reducer and reloads app state on finish", async () => {
    let stateCalls = 0;
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") {
        stateCalls++;
        return Promise.resolve(readyState);
      }
      if (command === "start_cuda_download") return Promise.resolve({ attemptId: 5 });
      if (command === "list_jobs") return Promise.resolve([]);
      if (command === "list_triage_items") return Promise.resolve([]);
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });

    render(
      <AppStateProvider>
        <Probe />
      </AppStateProvider>,
    );

    await waitFor(() => {
      expect(stateCalls).toBe(1);
    });

    fireEvent.click(screen.getByRole("button", { name: "Start CUDA" }));
    await waitFor(() => {
      expect(createdChannels).toHaveLength(1);
    });

    act(() => {
      createdChannels[0].onmessage?.({
        jobId: null,
        runKind: "cuda",
        attemptId: 5,
        seq: 1,
        stage: "finished",
        payload: {
          kind: "cudaFinished",
          outcome: { kind: "ready", libDir: "C:\\cuda", reason: null },
        },
      });
    });

    await waitFor(() => {
      expect(stateCalls).toBe(2);
    });
    expect(screen.getByTestId("streams")).toHaveTextContent("cuda");
  });

  it("updates route and hash when navigating", async () => {
    invokeMock.mockResolvedValue(readyState);
    render(
      <AppStateProvider>
        <Probe />
      </AppStateProvider>,
    );
    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalled();
    });

    fireEvent.click(screen.getByRole("button", { name: "Go Queue" }));
    expect(screen.getByTestId("route")).toHaveTextContent("queue");
    expect(window.location.hash).toBe("#/queue");
  });

  it("wraps a raw string rejection on first load and refresh with a fixed user message", async () => {
    invokeMock
      .mockRejectedValueOnce("invalid args `state` for command `get_app_state`")
      .mockRejectedValueOnce("raw refresh failure");

    render(
      <AppStateProvider>
        <Probe />
      </AppStateProvider>,
    );

    await waitFor(() => {
      expect(screen.getByTestId("load-error-msg")).toHaveTextContent(
        "Melomae could not load. Try again.",
      );
    });
    expect(screen.getByTestId("load-error-msg")).not.toHaveTextContent("invalid args");
    expect(screen.getByTestId("load-error-detail")).toHaveTextContent(
      "invalid args `state` for command `get_app_state`",
    );

    fireEvent.click(screen.getByRole("button", { name: "Refresh App" }));
    await waitFor(() => {
      expect(screen.getByTestId("load-error-detail")).toHaveTextContent(
        "raw refresh failure",
      );
    });
    expect(screen.getByTestId("load-error-msg")).toHaveTextContent(
      "Melomae could not load. Try again.",
    );
  });

  it("reads jobs and triage after first load and re-reads all when attach returns null", async () => {
    let stateCalls = 0;
    let jobCalls = 0;
    let triageCalls = 0;
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") {
        stateCalls++;
        if (stateCalls === 1) {
          return Promise.resolve({
            ...readyState,
            running: [{ kind: "batch", attemptId: 9, lastSeq: 3 }],
          });
        }
        return Promise.resolve(readyState);
      }
      if (command === "attach_batch") {
        // Run ended between get_app_state and attach_batch.
        return Promise.resolve(null);
      }
      if (command === "list_jobs") {
        jobCalls++;
        return Promise.resolve([]);
      }
      if (command === "list_triage_items") {
        triageCalls++;
        return Promise.resolve([]);
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });

    render(
      <AppStateProvider>
        <Probe />
      </AppStateProvider>,
    );

    await waitFor(() => {
      expect(stateCalls).toBe(2);
      expect(jobCalls).toBe(2);
      expect(triageCalls).toBe(2);
    });
    expect(screen.getByTestId("jobs-loaded")).toHaveTextContent("true");
    expect(screen.getByTestId("triage-loaded")).toHaveTextContent("true");
    expect(screen.getByTestId("history-version")).toHaveTextContent("1");
  });

  it("checks getOutputFolderStatus at launch and on focus, clears when drive returns, and drops late answers for an old folder", async () => {
    let statusCalls = 0;
    let resolveFirst!: (val: unknown) => void;
    const savedState = {
      ...readyState,
      settings: { ...readyState.settings, outputFolder: "D:\\Old" },
    };

    invokeMock.mockImplementation((command: string, args?: { patch?: { outputFolder?: string } }) => {
      if (command === "get_app_state") return Promise.resolve(savedState);
      if (command === "get_setup") {
        return Promise.resolve({
          completedSteps: ["caveat", "outputFolder", "benchmark"],
          benchmark: null,
        });
      }
      if (command === "list_jobs" || command === "list_triage_items") return Promise.resolve([]);
      if (command === "get_output_folder_status") {
        statusCalls += 1;
        if (statusCalls === 1) {
          return new Promise((resolve) => {
            resolveFirst = resolve;
          });
        }
        return Promise.resolve({
          path: "D:\\Old",
          ok: true,
          reason: null,
          message: "Melomae can write in D:\\Old.",
        });
      }
      if (command === "set_settings") {
        return Promise.resolve({
          ...savedState.settings,
          outputFolder: args?.patch?.outputFolder ?? "D:\\New",
        });
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });

    function FolderProbe() {
      const app = useApp();
      return (
        <div>
          <span data-testid="folder-err">
            {(app as unknown as { outputFolderError?: { message: string } | null }).outputFolderError?.message ?? ""}
          </span>
          <button
            type="button"
            onClick={() => void app.saveSettings({ outputFolder: "D:\\New" }).catch(() => {})}
          >
            Save New
          </button>
        </div>
      );
    }

    render(
      <AppStateProvider>
        <FolderProbe />
      </AppStateProvider>,
    );

    await waitFor(() => expect(statusCalls).toBe(1));

    // Save a newer folder while the first check is still in flight.
    fireEvent.click(screen.getByRole("button", { name: "Save New" }));
    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith(
        "set_settings",
        { patch: { outputFolder: "D:\\New" } },
        undefined,
      );
    });

    // Late failure for D:\Old must NOT overwrite D:\New.
    await act(async () => {
      resolveFirst({
        path: "D:\\Old",
        ok: false,
        reason: "drive_missing",
        message: "The drive for the output folder D:\\Old is not there. Connect the drive, or pick a folder on a drive that exists.",
      });
      await Promise.resolve();
    });
    expect(screen.getByTestId("folder-err")).toHaveTextContent("");

    // Focus triggers a fresh check (drive back -> stays clear).
    fireEvent.focus(window);
    await waitFor(() => expect(statusCalls).toBe(2));
    expect(screen.getByTestId("folder-err")).toHaveTextContent("");
  });

  it("sets outputFolderError when the stored folder check fails and clears it when a focus check succeeds (F10)", async () => {
    let statusCalls = 0;
    const savedState = {
      ...readyState,
      settings: { ...readyState.settings, outputFolder: "D:\\Music" },
    };
    const missingMsg =
      "The drive for the output folder D:\\Music is not there. Connect the drive, or pick a folder on a drive that exists.";

    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") return Promise.resolve(savedState);
      if (command === "get_setup") {
        return Promise.resolve({
          completedSteps: ["caveat", "outputFolder", "benchmark"],
          benchmark: null,
        });
      }
      if (command === "list_jobs" || command === "list_triage_items") return Promise.resolve([]);
      if (command === "get_output_folder_status") {
        statusCalls += 1;
        if (statusCalls === 1) {
          return Promise.resolve({
            path: "D:\\Music",
            ok: false,
            reason: "drive_missing",
            message: missingMsg,
          });
        }
        return Promise.resolve({
          path: "D:\\Music",
          ok: true,
          reason: null,
          message: "Melomae can write in D:\\Music.",
        });
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });

    function FolderProbe() {
      const app = useApp();
      return (
        <span data-testid="folder-err">
          {app.outputFolderError?.message ?? ""}
        </span>
      );
    }

    render(
      <AppStateProvider>
        <FolderProbe />
      </AppStateProvider>,
    );

    await waitFor(() => {
      expect(statusCalls).toBe(1);
      expect(screen.getByTestId("folder-err")).toHaveTextContent(missingMsg);
    });

    fireEvent.focus(window);
    await waitFor(() => {
      expect(statusCalls).toBe(2);
      expect(screen.getByTestId("folder-err")).toBeEmptyDOMElement();
    });
  });
});
