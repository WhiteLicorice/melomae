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
  device: { configured: "auto", gpuAvailable: false },
  model: {
    state: "ready",
    path: "apollo.onnx",
    expectedSha256: "pin",
    actualSha256: "pin",
  },
  cuda: {
    consent: "not_asked",
    agreements: [],
    installed: false,
    libDir: null,
  },
};

function Probe() {
  const app = useApp();
  return (
    <div>
      <span data-testid="route">{app.route}</span>
      <span data-testid="jobs">{app.jobs.length}</span>
      <span data-testid="triage">{app.triageItems.length}</span>
      <span data-testid="history-version">{app.historyVersion}</span>
      <span data-testid="streams">{Object.keys(app.bridge.streams).join(",")}</span>
      <button type="button" onClick={() => app.navigate("queue")}>
        Go Queue
      </button>
      <button type="button" onClick={() => void app.startScan(["D:\\Music"])}>
        Start Scan
      </button>
      <button type="button" onClick={() => void app.attachScan()}>
        Attach Scan
      </button>
      <button
        type="button"
        onClick={() =>
          void app.startBatch([
            { inputRoot: "D:\\Music", inputPath: "D:\\Music\\a.mp3", restoreEnabled: true },
          ])
        }
      >
        Start Batch
      </button>
      <button type="button" onClick={() => void app.startCudaDownload()}>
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
  });

  it("throws when useApp is called outside AppStateProvider", () => {
    const errSpy = vi.spyOn(console, "error").mockImplementation(() => {});
    expect(() => render(<Probe />)).toThrow(/AppStateProvider/);
    errSpy.mockRestore();
  });

  it("starts a scan once, drops a duplicate attach channel, and refreshes triage on finish", async () => {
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
      if (command === "list_triage_items") return Promise.resolve(triageRows);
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

    fireEvent.click(screen.getByRole("button", { name: "Start Scan" }));
    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith(
        "start_scan",
        expect.objectContaining({ roots: ["D:\\Music"] }),
        undefined,
      );
    });
    expect(createdChannels).toHaveLength(1);

    // Attaching while the scan is already active must not open a second channel.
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
    });
    expect(screen.getByTestId("streams")).toHaveTextContent("scan");
    expect(invokeMock).toHaveBeenCalledWith("list_triage_items", undefined, undefined);
  });

  it("refreshes jobs and bumps history version when a batch finishes", async () => {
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
      if (command === "list_jobs") return Promise.resolve(jobRows);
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
});
