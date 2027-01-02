// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { useEffect, useState } from "react";

import type { Envelope, JobView, RunKind } from "../bindings";
import { AppStateProvider, useApp } from "./AppStateProvider";
import { hasRestartBlockingRun } from "./reducer";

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
    theme: "system",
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
    restartNeeded: false,
  },
};

function Probe({ onRender }: { onRender?: () => void }) {
  onRender?.();
  const app = useApp();
  const [setupOutcome, setSetupOutcome] = useState("idle");
  const latestSeq = app.bridge.streams["batch:1"]?.lastSeq ?? "";
  return (
    <div>
      <span data-testid="route">{app.route}</span>
      <span data-testid="load-error-msg">{app.error?.message ?? ""}</span>
      <span data-testid="load-error-detail">{app.error?.detail ?? ""}</span>
      <span data-testid="state-error-msg">{app.appStateError?.message ?? ""}</span>
      <span data-testid="running">
        {(app.appState?.running ?? [])
          .map((run) => `${run.kind}:${run.attemptId}`)
          .join(",")}
      </span>
      <span data-testid="pending-jobs">
        {(app.appState?.pendingJobs ?? []).map((job) => job.id).join(",")}
      </span>
      <span data-testid="cuda-consent">{app.appState?.cuda.consent ?? ""}</span>
      <span data-testid="setup-steps">
        {app.setup ? (app.setup.completedSteps ?? []).join(",") : "none"}
      </span>
      <span data-testid="setup-error">{app.setupError?.message ?? ""}</span>
      <span data-testid="setup-outcome">{setupOutcome}</span>
      <span data-testid="jobs">{app.jobs.length}</span>
      <span data-testid="jobs-loaded">{String(app.jobsLoaded)}</span>
      <span data-testid="jobs-error">{app.jobsError?.message ?? ""}</span>
      <span data-testid="triage">{app.triageItems.length}</span>
      <span data-testid="triage-loaded">{String(app.triageLoaded)}</span>
      <span data-testid="triage-error">{app.triageError?.message ?? ""}</span>
      <span data-testid="selected">{[...app.restoreSelectedPaths].join(",")}</span>
      <span data-testid="touched">{[...app.restoreTouchedPaths].join(",")}</span>
      <span data-testid="history-version">{app.historyVersion}</span>
      <span data-testid="streams">{Object.keys(app.bridge.streams).join(",")}</span>
      <span data-testid="latest-seq">{String(latestSeq)}</span>
      <button
        type="button"
        onClick={() =>
          app.setRestoreSelection(
            new Set(["A", "B", "C"]),
            new Set(["A", "B", "C"]),
          )
        }
      >
        Select ABC
      </button>
      <button
        type="button"
        onClick={() =>
          app.setRestoreSelection(
            new Set([...app.restoreSelectedPaths, "A"]),
            new Set([...app.restoreTouchedPaths, "A"]),
          )
        }
      >
        Tick A
      </button>
      <button
        type="button"
        onClick={() =>
          void app.removeTriageItems(["A"]).catch(() => {})
        }
      >
        Remove A
      </button>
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
      <button
        type="button"
        onClick={() => void app.setCudaConsent(true).catch(() => {})}
      >
        Accept CUDA
      </button>
      <button
        type="button"
        onClick={() => void app.setCudaConsent(false).catch(() => {})}
      >
        Decline CUDA
      </button>
      <button type="button" onClick={() => void app.retrySetup().catch(() => {})}>
        Retry Setup
      </button>
      <button
        type="button"
        onClick={() =>
          void app.completeSetupStep("caveat").then(
            () => setSetupOutcome("resolved"),
            () => setSetupOutcome("rejected"),
          )
        }
      >
        Complete Caveat
      </button>
      <button
        type="button"
        onClick={() =>
          void app.completeSetupStep("outputFolder").then(
            () => setSetupOutcome("resolved"),
            () => setSetupOutcome("rejected"),
          )
        }
      >
        Complete Output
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

  it("keeps the Restore choices when the screen consumer unmounts and mounts again", async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") return Promise.resolve(readyState);
      if (command === "list_jobs") return Promise.resolve([]);
      if (command === "list_triage_items") return Promise.resolve([]);
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });

    function ChoicesProbe() {
      const app = useApp();
      return (
        <div>
          <span data-testid="choice-selected">
            {[...app.restoreSelectedPaths].join(",")}
          </span>
          <span data-testid="choice-touched">
            {[...app.restoreTouchedPaths].join(",")}
          </span>
          <span data-testid="choice-restore">
            {String(app.restoreEnabledChoice)}
          </span>
          <button
            type="button"
            onClick={() => {
              app.setRestoreSelection(new Set(["D:\\Music\\a.mp3"]), new Set(["D:\\Music\\a.mp3"]));
              app.setRestoreEnabledChoice(false);
            }}
          >
            Make choices
          </button>
        </div>
      );
    }

    const tree = (mounted: boolean) => (
      <AppStateProvider>{mounted ? <ChoicesProbe /> : <p>Other screen</p>}</AppStateProvider>
    );
    const { rerender } = render(tree(true));
    await waitFor(() => {
      expect(screen.getByTestId("choice-selected")).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole("button", { name: "Make choices" }));
    await waitFor(() => {
      expect(screen.getByTestId("choice-restore")).toHaveTextContent("false");
    });

    rerender(tree(false));
    expect(await screen.findByText("Other screen")).toBeInTheDocument();

    rerender(tree(true));
    await waitFor(() => {
      expect(screen.getByTestId("choice-selected")).toHaveTextContent("D:\\Music\\a.mp3");
      expect(screen.getByTestId("choice-touched")).toHaveTextContent("D:\\Music\\a.mp3");
      expect(screen.getByTestId("choice-restore")).toHaveTextContent("false");
    });
  });

  let benchResolve: (value: unknown) => void = () => {};
  let benchReject: (error: unknown) => void = () => {};

  function BenchmarkProbe() {
    const app = useApp();
    const [outcome, setOutcome] = useState("idle");
    return (
      <div>
        <span data-testid="running-kinds">
          {app.appState?.running.map((run) => run.kind).join(",") ?? "none"}
        </span>
        <span data-testid="bench-outcome">{outcome}</span>
        <span data-testid="state-error-msg">{app.appStateError?.message ?? ""}</span>
        <button
          type="button"
          onClick={() => {
            app.runBenchmark(() => {}).then(
              () => setOutcome("resolved"),
              () => setOutcome("rejected"),
            );
          }}
        >
          Run speed test
        </button>
        <button
          type="button"
          onClick={() => {
            void app.cancelBenchmark();
          }}
        >
          Cancel speed test
        </button>
      </div>
    );
  }

  function mockBenchmarkInvoke(getRunning: () => unknown[]) {
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") {
        return Promise.resolve({ ...readyState, running: getRunning() });
      }
      if (command === "list_jobs") return Promise.resolve([]);
      if (command === "list_triage_items") return Promise.resolve([]);
      if (command === "attach_scan") return Promise.resolve(null);
      if (command === "attach_batch") return Promise.resolve(null);
      if (command === "attach_cuda_download") return Promise.resolve(null);
      if (command === "run_benchmark") {
        return new Promise((resolve, reject) => {
          benchResolve = resolve;
          benchReject = reject;
        });
      }
      if (command === "cancel_benchmark") return Promise.resolve(undefined);
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });
  }

  const attachCalls = () =>
    invokeMock.mock.calls
      .map((call) => String(call[0]))
      .filter(
        (command) =>
          command === "attach_scan" ||
          command === "attach_batch" ||
          command === "attach_cuda_download",
      );

  it("never attaches to a download for a benchmark entry after a reload", async () => {
    const running = [{ kind: "benchmark", attemptId: 7, lastSeq: 0 }];
    mockBenchmarkInvoke(() => running);

    render(
      <AppStateProvider>
        <BenchmarkProbe />
      </AppStateProvider>,
    );

    await waitFor(() => {
      expect(screen.getByTestId("running-kinds")).toHaveTextContent("benchmark");
    });
    expect(attachCalls()).toEqual([]);
  });

  it("refreshes the snapshot when the speed test ends after the snapshot", async () => {
    let running: unknown[] = [{ kind: "benchmark", attemptId: 7, lastSeq: 0 }];
    mockBenchmarkInvoke(() => running);

    render(
      <AppStateProvider>
        <BenchmarkProbe />
      </AppStateProvider>,
    );
    await waitFor(() => {
      expect(screen.getByTestId("running-kinds")).toHaveTextContent("benchmark");
    });

    fireEvent.click(screen.getByRole("button", { name: "Run speed test" }));
    running = [];
    benchResolve({ attemptId: 7 });

    await waitFor(() => {
      expect(screen.getByTestId("bench-outcome")).toHaveTextContent("resolved");
      expect(screen.getByTestId("running-kinds")).toHaveTextContent("");
    });
    expect(
      invokeMock.mock.calls.filter((call) => call[0] === "get_app_state").length,
    ).toBeGreaterThan(1);
  });

  it("refreshes the snapshot when the speed test fails", async () => {
    let running: unknown[] = [{ kind: "benchmark", attemptId: 7, lastSeq: 0 }];
    mockBenchmarkInvoke(() => running);

    render(
      <AppStateProvider>
        <BenchmarkProbe />
      </AppStateProvider>,
    );
    await waitFor(() => {
      expect(screen.getByTestId("running-kinds")).toHaveTextContent("benchmark");
    });

    fireEvent.click(screen.getByRole("button", { name: "Run speed test" }));
    running = [];
    benchReject(new Error("benchmark failed"));

    await waitFor(() => {
      expect(screen.getByTestId("bench-outcome")).toHaveTextContent("rejected");
      expect(screen.getByTestId("running-kinds")).toHaveTextContent("");
    });
  });

  it("refreshes the snapshot when the speed test is cancelled", async () => {
    let running: unknown[] = [{ kind: "benchmark", attemptId: 7, lastSeq: 0 }];
    mockBenchmarkInvoke(() => running);

    render(
      <AppStateProvider>
        <BenchmarkProbe />
      </AppStateProvider>,
    );
    await waitFor(() => {
      expect(screen.getByTestId("running-kinds")).toHaveTextContent("benchmark");
    });

    fireEvent.click(screen.getByRole("button", { name: "Run speed test" }));
    fireEvent.click(screen.getByRole("button", { name: "Cancel speed test" }));
    await waitFor(() => {
      expect(
        invokeMock.mock.calls.some((call) => call[0] === "cancel_benchmark"),
      ).toBe(true);
    });
    expect(screen.getByTestId("running-kinds")).toHaveTextContent("benchmark");

    running = [];
    benchReject(new Error("cancelled"));

    await waitFor(() => {
      expect(screen.getByTestId("bench-outcome")).toHaveTextContent("rejected");
      expect(screen.getByTestId("running-kinds")).toHaveTextContent("");
    });
  });

  it("keeps a failed speed test reload quiet", async () => {
    let stateCalls = 0;
    let resolveBench: (value: unknown) => void = () => {};
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") {
        stateCalls += 1;
        if (stateCalls === 1) {
          return Promise.resolve({
            ...readyState,
            running: [{ kind: "benchmark", attemptId: 7, lastSeq: 0 }],
          });
        }
        return Promise.reject(new Error("state read failed"));
      }
      if (command === "list_jobs" || command === "list_triage_items") {
        return Promise.resolve([]);
      }
      if (command === "run_benchmark") {
        return new Promise((resolve) => {
          resolveBench = resolve;
        });
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });

    render(
      <AppStateProvider>
        <BenchmarkProbe />
      </AppStateProvider>,
    );
    await waitFor(() =>
      expect(screen.getByTestId("running-kinds")).toHaveTextContent("benchmark"),
    );

    fireEvent.click(screen.getByRole("button", { name: "Run speed test" }));
    await act(async () => {
      resolveBench({ attemptId: 7 });
      await Promise.resolve();
    });
    await waitFor(() =>
      expect(screen.getByTestId("bench-outcome")).toHaveTextContent("resolved"),
    );
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    expect(screen.getByTestId("state-error-msg")).toHaveTextContent("");
    expect(screen.getByTestId("running-kinds")).toHaveTextContent("benchmark");
  });

  it("starts the speed test only after a pending cancel settles", async () => {
    const order: string[] = [];
    let resolveCancel: () => void = () => {};
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") return Promise.resolve(readyState);
      if (command === "list_jobs" || command === "list_triage_items") {
        return Promise.resolve([]);
      }
      if (command === "get_setup") {
        return Promise.resolve({
          completedSteps: ["caveat", "outputFolder", "benchmark"],
          benchmark: null,
        });
      }
      if (command === "cancel_benchmark") {
        order.push("cancel");
        return new Promise<void>((resolve) => {
          resolveCancel = () => resolve(undefined);
        });
      }
      if (command === "run_benchmark") {
        order.push("run");
        return Promise.resolve({ attemptId: 7 });
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });

    render(
      <AppStateProvider>
        <BenchmarkProbe />
      </AppStateProvider>,
    );
    await waitFor(() =>
      expect(screen.getByTestId("bench-outcome")).toHaveTextContent("idle"),
    );

    fireEvent.click(screen.getByRole("button", { name: "Cancel speed test" }));
    fireEvent.click(screen.getByRole("button", { name: "Run speed test" }));
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    expect(order).toEqual(["cancel"]);

    await act(async () => {
      resolveCancel();
      await Promise.resolve();
    });
    await waitFor(() => expect(order).toEqual(["cancel", "run"]));
    await waitFor(() =>
      expect(screen.getByTestId("bench-outcome")).toHaveTextContent("resolved"),
    );
  });

  it("counts scan, batch, and cuda runs as restart blocking and not a speed test", () => {
    const run = (kind: RunKind) => ({ kind, attemptId: 1, lastSeq: 0 });
    expect(hasRestartBlockingRun([])).toBe(false);
    expect(hasRestartBlockingRun([run("benchmark")])).toBe(false);
    expect(hasRestartBlockingRun([run("batch")])).toBe(true);
    expect(hasRestartBlockingRun([run("scan")])).toBe(true);
    expect(hasRestartBlockingRun([run("cuda")])).toBe(true);
    expect(hasRestartBlockingRun([run("benchmark"), run("batch")])).toBe(true);
  });

  function ConsentProbe() {
    const app = useApp();
    const [outcome, setOutcome] = useState("idle");
    return (
      <div>
        <span data-testid="gpu-available">
          {String(app.appState?.device.gpuAvailable ?? "")}
        </span>
        <span data-testid="cuda-consent">{app.appState?.cuda.consent ?? ""}</span>
        <span data-testid="consent-outcome">{outcome}</span>
        <span data-testid="state-error-msg">{app.appStateError?.message ?? ""}</span>
        <button
          type="button"
          onClick={() => {
            app.setCudaConsent(false).then(
              () => setOutcome("resolved"),
              () => setOutcome("rejected"),
            );
          }}
        >
          Decline CUDA
        </button>
        <button
          type="button"
          onClick={() => {
            app.setCudaConsent(true).then(
              () => setOutcome("resolved"),
              () => setOutcome("rejected"),
            );
          }}
        >
          Accept CUDA
        </button>
        <button
          type="button"
          onClick={() => void app.cancelCudaDownload().catch(() => {})}
        >
          Cancel Download
        </button>
        <button
          type="button"
          onClick={() => void app.startCudaDownload().catch(() => {})}
        >
          Start CUDA Download
        </button>
        <button
          type="button"
          onClick={() => {
            app.saveSettings({ device: "cpu" }).then(
              () => setOutcome("resolved"),
              () => setOutcome("rejected"),
            );
          }}
        >
          Use CPU device
        </button>
      </div>
    );
  }

  it("reloads the snapshot after a decline so gpuAvailable clears", async () => {
    let gpuAvailable = true;
    let consent = "accepted";
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") {
        return Promise.resolve({
          ...readyState,
          device: { ...readyState.device, gpuAvailable },
          cuda: { ...readyState.cuda, consent, installed: true },
        });
      }
      if (command === "list_jobs") return Promise.resolve([]);
      if (command === "list_triage_items") return Promise.resolve([]);
      if (command === "set_cuda_consent") {
        consent = "declined";
        gpuAvailable = false;
        return Promise.resolve({ ...readyState.cuda, consent, installed: true });
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });

    render(
      <AppStateProvider>
        <ConsentProbe />
      </AppStateProvider>,
    );
    await waitFor(() =>
      expect(screen.getByTestId("gpu-available")).toHaveTextContent("true"),
    );

    fireEvent.click(screen.getByRole("button", { name: "Decline CUDA" }));
    await waitFor(() =>
      expect(screen.getByTestId("cuda-consent")).toHaveTextContent("declined"),
    );
    await waitFor(() =>
      expect(screen.getByTestId("gpu-available")).toHaveTextContent("false"),
    );
  });

  it("reloads the snapshot after an accept so gpuAvailable sets", async () => {
    let gpuAvailable = false;
    let consent = "declined";
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") {
        return Promise.resolve({
          ...readyState,
          device: { ...readyState.device, gpuAvailable },
          cuda: { ...readyState.cuda, consent, installed: true },
        });
      }
      if (command === "list_jobs") return Promise.resolve([]);
      if (command === "list_triage_items") return Promise.resolve([]);
      if (command === "set_cuda_consent") {
        consent = "accepted";
        gpuAvailable = true;
        return Promise.resolve({ ...readyState.cuda, consent, installed: true });
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });

    render(
      <AppStateProvider>
        <ConsentProbe />
      </AppStateProvider>,
    );
    await waitFor(() =>
      expect(screen.getByTestId("gpu-available")).toHaveTextContent("false"),
    );

    fireEvent.click(screen.getByRole("button", { name: "Accept CUDA" }));
    await waitFor(() =>
      expect(screen.getByTestId("cuda-consent")).toHaveTextContent("accepted"),
    );
    await waitFor(() =>
      expect(screen.getByTestId("gpu-available")).toHaveTextContent("true"),
    );
  });

  it("keeps a stored consent when the snapshot reload after it fails", async () => {
    let stateCalls = 0;
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") {
        stateCalls += 1;
        if (stateCalls === 1) {
          return Promise.resolve({
            ...readyState,
            device: { ...readyState.device, gpuAvailable: true },
            cuda: { ...readyState.cuda, consent: "accepted", installed: true },
          });
        }
        return Promise.reject(new Error("state read failed"));
      }
      if (command === "list_jobs") return Promise.resolve([]);
      if (command === "list_triage_items") return Promise.resolve([]);
      if (command === "set_cuda_consent") {
        return Promise.resolve({
          ...readyState.cuda,
          consent: "declined",
          installed: true,
        });
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });

    render(
      <AppStateProvider>
        <ConsentProbe />
      </AppStateProvider>,
    );
    await waitFor(() =>
      expect(screen.getByTestId("gpu-available")).toHaveTextContent("true"),
    );

    fireEvent.click(screen.getByRole("button", { name: "Decline CUDA" }));
    await waitFor(() => {
      expect(screen.getByTestId("consent-outcome")).toHaveTextContent("resolved");
      expect(screen.getByTestId("cuda-consent")).toHaveTextContent("declined");
    });
  });

  it("keeps a failed consent reload quiet", async () => {
    let stateCalls = 0;
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") {
        stateCalls += 1;
        if (stateCalls === 1) {
          return Promise.resolve({
            ...readyState,
            cuda: { ...readyState.cuda, consent: "accepted", installed: true },
          });
        }
        return Promise.reject(new Error("state read failed"));
      }
      if (command === "list_jobs" || command === "list_triage_items") {
        return Promise.resolve([]);
      }
      if (command === "get_setup") {
        return Promise.resolve({
          completedSteps: ["caveat", "outputFolder", "benchmark"],
          benchmark: null,
        });
      }
      if (command === "set_cuda_consent") {
        return Promise.resolve({
          ...readyState.cuda,
          consent: "declined",
          installed: true,
        });
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });

    render(
      <AppStateProvider>
        <Probe />
      </AppStateProvider>,
    );
    await waitFor(() =>
      expect(screen.getByTestId("cuda-consent")).toHaveTextContent("accepted"),
    );

    fireEvent.click(screen.getByRole("button", { name: "Decline CUDA" }));
    await waitFor(() =>
      expect(screen.getByTestId("cuda-consent")).toHaveTextContent("declined"),
    );
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    expect(screen.getByTestId("state-error-msg")).toHaveTextContent("");
  });

  it("keeps an error that stood before a quiet consent reload fails", async () => {
    let stateCalls = 0;
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") {
        stateCalls += 1;
        if (stateCalls === 1) {
          return Promise.resolve({
            ...readyState,
            cuda: { ...readyState.cuda, consent: "accepted", installed: true },
          });
        }
        return Promise.reject(new Error("state read failed"));
      }
      if (command === "list_jobs" || command === "list_triage_items") {
        return Promise.resolve([]);
      }
      if (command === "get_setup") {
        return Promise.resolve({
          completedSteps: ["caveat", "outputFolder", "benchmark"],
          benchmark: null,
        });
      }
      if (command === "set_cuda_consent") {
        return Promise.resolve({
          ...readyState.cuda,
          consent: "declined",
          installed: true,
        });
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });

    render(
      <AppStateProvider>
        <Probe />
      </AppStateProvider>,
    );
    await waitFor(() =>
      expect(screen.getByTestId("cuda-consent")).toHaveTextContent("accepted"),
    );

    fireEvent.click(screen.getByRole("button", { name: "Refresh App" }));
    await waitFor(() =>
      expect(screen.getByTestId("state-error-msg")).toHaveTextContent(
        "Melomae could not load. Try again.",
      ),
    );

    fireEvent.click(screen.getByRole("button", { name: "Decline CUDA" }));
    await waitFor(() =>
      expect(screen.getByTestId("cuda-consent")).toHaveTextContent("declined"),
    );
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    expect(screen.getByTestId("state-error-msg")).toHaveTextContent(
      "Melomae could not load. Try again.",
    );
  });

  it("reloads again after a quiet consent reload failure", async () => {
    let stateCalls = 0;
    let gpuAvailable = true;
    let consent = "accepted";
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") {
        stateCalls += 1;
        if (stateCalls === 2) {
          return Promise.reject(new Error("state read failed"));
        }
        return Promise.resolve({
          ...readyState,
          device: { ...readyState.device, gpuAvailable },
          cuda: { ...readyState.cuda, consent, installed: true },
        });
      }
      if (command === "list_jobs" || command === "list_triage_items") {
        return Promise.resolve([]);
      }
      if (command === "set_cuda_consent") {
        consent = "declined";
        gpuAvailable = false;
        return Promise.resolve({
          ...readyState.cuda,
          consent,
          installed: true,
        });
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });

    render(
      <AppStateProvider>
        <ConsentProbe />
      </AppStateProvider>,
    );
    await waitFor(() =>
      expect(screen.getByTestId("gpu-available")).toHaveTextContent("true"),
    );

    fireEvent.click(screen.getByRole("button", { name: "Decline CUDA" }));
    await waitFor(() => {
      expect(screen.getByTestId("consent-outcome")).toHaveTextContent("resolved");
      expect(screen.getByTestId("cuda-consent")).toHaveTextContent("declined");
    });
    expect(screen.getByTestId("gpu-available")).toHaveTextContent("true");

    await waitFor(
      () => expect(screen.getByTestId("gpu-available")).toHaveTextContent("false"),
      { timeout: 5000 },
    );
  });

  it("reloads the snapshot after a device settings change so gpuAvailable clears", async () => {
    let gpuAvailable = true;
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") {
        return Promise.resolve({
          ...readyState,
          device: { ...readyState.device, gpuAvailable },
        });
      }
      if (command === "list_jobs") return Promise.resolve([]);
      if (command === "list_triage_items") return Promise.resolve([]);
      if (command === "set_settings") {
        gpuAvailable = false;
        return Promise.resolve({ ...readyState.settings, device: "cpu" });
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });

    render(
      <AppStateProvider>
        <ConsentProbe />
      </AppStateProvider>,
    );
    await waitFor(() =>
      expect(screen.getByTestId("gpu-available")).toHaveTextContent("true"),
    );

    fireEvent.click(screen.getByRole("button", { name: "Use CPU device" }));
    await waitFor(() => {
      expect(screen.getByTestId("consent-outcome")).toHaveTextContent("resolved");
      expect(screen.getByTestId("gpu-available")).toHaveTextContent("false");
    });
  });

  it("keeps a failed device reload quiet", async () => {
    let stateCalls = 0;
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") {
        stateCalls += 1;
        if (stateCalls === 1) {
          return Promise.resolve({
            ...readyState,
            device: { ...readyState.device, gpuAvailable: true },
          });
        }
        return Promise.reject(new Error("state read failed"));
      }
      if (command === "list_jobs" || command === "list_triage_items") {
        return Promise.resolve([]);
      }
      if (command === "set_settings") {
        return Promise.resolve({ ...readyState.settings, device: "cpu" });
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });

    render(
      <AppStateProvider>
        <ConsentProbe />
      </AppStateProvider>,
    );
    await waitFor(() =>
      expect(screen.getByTestId("gpu-available")).toHaveTextContent("true"),
    );

    fireEvent.click(screen.getByRole("button", { name: "Use CPU device" }));
    await waitFor(() =>
      expect(screen.getByTestId("consent-outcome")).toHaveTextContent("resolved"),
    );
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    expect(screen.getByTestId("state-error-msg")).toHaveTextContent("");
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

  it("keeps a new batch run alive when a stale pending attach resolves null or rejects", async () => {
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

  it("opens compare with the current job details when the click comes before the jobs ref effect", async () => {
    const makeJob = (overrides?: Partial<JobView>): JobView => ({
      id: 7,
      inputPath: "D:\\Music\\Midnight Song.mp3",
      outputPath: "D:\\Out\\Midnight Song.flac",
      restoreEnabled: true,
      state: "restoring",
      createdAt: 1,
      provenance: null,
      unsupportedFields: [],
      clamped: 0,
      ...overrides,
    });
    let jobs = [makeJob()];
    let latestApp: ReturnType<typeof useApp> | null = null;

    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") return Promise.resolve(readyState);
      if (command === "list_jobs") return Promise.resolve(jobs);
      if (command === "list_triage_items") return Promise.resolve([]);
      if (command === "open_compare") return Promise.resolve({ sessionId: 1 });
      if (command === "close_compare") return Promise.resolve(null);
      return Promise.resolve(null);
    });

    function CompareProbe() {
      const app = useApp();
      useEffect(() => {
        latestApp = app;
      });
      return (
        <div>
          <span data-testid="compare-device">{app.compare.meta?.device ?? ""}</span>
          {app.jobs
            .filter((job) => job.state === "done")
            .map((job) => (
              <button
                key={job.id}
                type="button"
                onClick={() => app.openCompare({ kind: "job", job_id: job.id }, "queue")}
              >
                Open compare {job.id}
              </button>
            ))}
        </div>
      );
    }

    render(
      <AppStateProvider>
        <CompareProbe />
      </AppStateProvider>,
    );
    await waitFor(() =>
      expect(invokeMock.mock.calls.filter(([cmd]) => cmd === "list_jobs")).toHaveLength(1),
    );
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 20));
    });

    const openAtOnce = new MutationObserver(() => {
      const button = screen.queryByRole("button", { name: "Open compare 7" });
      if (button) {
        openAtOnce.disconnect();
        fireEvent.click(button);
      }
    });
    openAtOnce.observe(document.body, {
      childList: true,
      subtree: true,
      characterData: true,
    });

    jobs = [
      makeJob({
        state: "done",
        provenance:
          "melomae=0.1.0 model=apollo sha256=abc device=gpu chunk=20/1/1 date=2026-12-30T00:00:00Z",
      }),
    ];
    await latestApp!.refreshJobs();

    await waitFor(() =>
      expect(screen.getByTestId("compare-device")).toHaveTextContent("GPU"),
    );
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

  function SettingsProbe() {
    const app = useApp();
    return (
      <div>
        <span data-testid="settings-format">
          {app.appState?.settings.outputFormat ?? ""}
        </span>
        <span data-testid="settings-device">
          {app.appState?.settings.device ?? ""}
        </span>
        <span data-testid="settings-folder">
          {app.appState?.settings.outputFolder ?? ""}
        </span>
        <span data-testid="device-configured">
          {app.appState?.device.configured ?? ""}
        </span>
        <button
          type="button"
          onClick={() => void app.saveSettings({ outputFormat: "opus" }).catch(() => {})}
        >
          Save Format Opus
        </button>
        <button
          type="button"
          onClick={() => void app.saveSettings({ outputFormat: "wav" }).catch(() => {})}
        >
          Save Format Wav
        </button>
        <button
          type="button"
          onClick={() => void app.saveSettings({ device: "cpu" }).catch(() => {})}
        >
          Save Device CPU
        </button>
        <button
          type="button"
          onClick={() => void app.saveSettings({ outputFolder: "D:\\Dead" }).catch(() => {})}
        >
          Save Folder Dead
        </button>
        <button
          type="button"
          onClick={() =>
            void app
              .startBatchAfterSave([
                {
                  inputRoot: "D:\\Music",
                  inputPath: "D:\\Music\\a.mp3",
                  restoreEnabled: true,
                },
              ])
              .catch(() => {})
          }
        >
          Start After Save
        </button>
      </div>
    );
  }

  function settingsProbeHarness() {
    const calls: Array<{
      patch: Record<string, unknown>;
      resolve: (value: unknown) => void;
      reject: (err: unknown) => void;
    }> = [];
    let currentSettings = { ...readyState.settings };
    invokeMock.mockImplementation((command: string, args?: unknown) => {
      if (command === "get_app_state") {
        return Promise.resolve({
          ...readyState,
          settings: currentSettings,
          device: {
            ...readyState.device,
            configured: currentSettings.device,
          },
        });
      }
      if (command === "list_jobs" || command === "list_triage_items") return Promise.resolve([]);
      if (command === "set_settings") {
        const patch =
          (args as { patch?: Record<string, unknown> } | undefined)?.patch ?? {};
        return new Promise<unknown>((resolve, reject) => {
          calls.push({
            patch,
            resolve: (value) => {
              currentSettings = {
                ...currentSettings,
                ...(value as typeof currentSettings),
              };
              resolve(value);
            },
            reject,
          });
        });
      }
      if (command === "start_batch") return Promise.resolve({ attemptId: 9 });
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });
    return calls;
  }

  it("issues writes for different settings in parallel and merges each answer into its own field", async () => {
    const calls = settingsProbeHarness();
    render(
      <AppStateProvider>
        <SettingsProbe />
      </AppStateProvider>,
    );
    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("get_app_state", undefined, undefined),
    );

    fireEvent.click(screen.getByRole("button", { name: "Save Format Opus" }));
    fireEvent.click(screen.getByRole("button", { name: "Save Device CPU" }));
    await waitFor(() => expect(calls).toHaveLength(2));
    expect(calls[0].patch).toEqual({ outputFormat: "opus" });
    expect(calls[1].patch).toEqual({ device: "cpu" });

    // The device answer lands first and still carries the old format.
    await act(async () => {
      calls[1].resolve({ ...readyState.settings, device: "cpu" });
    });
    await waitFor(() => {
      expect(screen.getByTestId("settings-device")).toHaveTextContent("cpu");
      expect(screen.getByTestId("device-configured")).toHaveTextContent("cpu");
    });

    // The older format answer lands later with the old device; it must not put auto back.
    await act(async () => {
      calls[0].resolve({ ...readyState.settings, outputFormat: "opus" });
    });
    await waitFor(() =>
      expect(screen.getByTestId("settings-format")).toHaveTextContent("opus"),
    );
    expect(screen.getByTestId("settings-device")).toHaveTextContent("cpu");
    expect(screen.getByTestId("device-configured")).toHaveTextContent("cpu");

    // A stuck folder write holds back no device write and no start.
    fireEvent.click(screen.getByRole("button", { name: "Save Folder Dead" }));
    await waitFor(() => expect(calls).toHaveLength(3));
    fireEvent.click(screen.getByRole("button", { name: "Save Device CPU" }));
    await waitFor(() => expect(calls).toHaveLength(4));
    expect(calls[3].patch).toEqual({ device: "cpu" });
    fireEvent.click(screen.getByRole("button", { name: "Start After Save" }));
    await waitFor(() =>
      expect(
        invokeMock.mock.calls.filter((call) => call[0] === "start_batch"),
      ).toHaveLength(1),
    );
  });

  it("keeps writes to the same setting in order so the last choice is stored", async () => {
    const calls = settingsProbeHarness();
    render(
      <AppStateProvider>
        <SettingsProbe />
      </AppStateProvider>,
    );
    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("get_app_state", undefined, undefined),
    );

    fireEvent.click(screen.getByRole("button", { name: "Save Format Opus" }));
    fireEvent.click(screen.getByRole("button", { name: "Save Format Wav" }));
    await waitFor(() => expect(calls).toHaveLength(1));
    expect(calls[0].patch).toEqual({ outputFormat: "opus" });

    await act(async () => {
      calls[0].resolve({ ...readyState.settings, outputFormat: "opus" });
    });
    await waitFor(() => expect(calls).toHaveLength(2));
    expect(calls[1].patch).toEqual({ outputFormat: "wav" });
    await act(async () => {
      calls[1].resolve({ ...readyState.settings, outputFormat: "wav" });
    });
    await waitFor(() =>
      expect(screen.getByTestId("settings-format")).toHaveTextContent("wav"),
    );
  });

  it("sets outputFolderError when the stored folder check fails and clears it when a focus check succeeds", async () => {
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

  it("keeps the newer successful refresh state when an older refresh fails later", async () => {
    let stateCalls = 0;
    const resolvers: Array<{
      resolve: (value: unknown) => void;
      reject: (err: unknown) => void;
    }> = [];
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") {
        stateCalls++;
        if (stateCalls === 1) return Promise.resolve(readyState);
        return new Promise((resolve, reject) => {
          resolvers.push({ resolve, reject });
        });
      }
      if (command === "get_setup") {
        return Promise.resolve({
          completedSteps: ["caveat", "outputFolder", "benchmark"],
          benchmark: null,
        });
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
    await waitFor(() =>
      expect(screen.getByTestId("setup-steps")).toHaveTextContent(
        "caveat,outputFolder,benchmark",
      ),
    );
    fireEvent.click(screen.getByRole("button", { name: "Refresh App" }));
    fireEvent.click(screen.getByRole("button", { name: "Refresh App" }));
    await waitFor(() => expect(resolvers).toHaveLength(2));

    await act(async () => {
      resolvers[1].resolve(readyState);
      await Promise.resolve();
    });
    await waitFor(() =>
      expect(screen.getByTestId("state-error-msg")).toHaveTextContent(""),
    );

    await act(async () => {
      resolvers[0].reject({
        code: "store_error",
        message: "Melomae could not refresh its state. Try again.",
        detail: "older failure",
      });
      await Promise.resolve();
    });
    expect(screen.getByTestId("load-error-msg")).toHaveTextContent("");
    expect(screen.getByTestId("state-error-msg")).toHaveTextContent("");
  });

  it("keeps a new run when a state reload started before the start resolves later", async () => {
    let stateCalls = 0;
    let resolveReload!: (value: unknown) => void;
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") {
        stateCalls++;
        if (stateCalls === 1) return Promise.resolve(readyState);
        return new Promise((resolve) => {
          resolveReload = resolve;
        });
      }
      if (command === "get_setup") {
        return Promise.resolve({
          completedSteps: ["caveat", "outputFolder", "benchmark"],
          benchmark: null,
        });
      }
      if (command === "list_jobs" || command === "list_triage_items") {
        return Promise.resolve([]);
      }
      if (command === "start_batch") return Promise.resolve({ attemptId: 9 });
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });
    render(
      <AppStateProvider>
        <Probe />
      </AppStateProvider>,
    );
    await waitFor(() =>
      expect(screen.getByTestId("setup-steps")).toHaveTextContent(
        "caveat,outputFolder,benchmark",
      ),
    );
    fireEvent.click(screen.getByRole("button", { name: "Refresh App" }));
    await waitFor(() => expect(stateCalls).toBe(2));
    fireEvent.click(screen.getByRole("button", { name: "Start Batch" }));
    await waitFor(() =>
      expect(screen.getByTestId("running")).toHaveTextContent("batch:9"),
    );

    await act(async () => {
      resolveReload({
        ...readyState,
        running: [],
        pendingJobs: [
          {
            id: 77,
            inputPath: "D:\\Music\\old.mp3",
            restoreEnabled: true,
            state: "queued",
            createdAt: 1,
          },
        ],
      });
      await Promise.resolve();
    });
    expect(screen.getByTestId("running")).toHaveTextContent("batch:9");
    expect(screen.getByTestId("pending-jobs")).toHaveTextContent("");
  });

  it.each([
    {
      label: "scan",
      button: "Start Scan",
      command: "start_scan",
      attemptId: 7,
      kind: "scan",
    },
    {
      label: "CUDA download",
      button: "Start CUDA",
      command: "start_cuda_download",
      attemptId: 5,
      kind: "cuda",
    },
    {
      label: "new batch",
      button: "Start Batch",
      command: "start_batch",
      attemptId: 9,
      kind: "batch",
    },
  ] as const)(
    "drops a finished batch from running when a $label starts during the finish reload",
    async ({ button, command, attemptId, kind }) => {
      let stateCalls = 0;
      let resolveReload!: (value: unknown) => void;
      invokeMock.mockImplementation((name: string) => {
        if (name === "get_app_state") {
          stateCalls++;
          if (stateCalls === 1) {
            return Promise.resolve({
              ...readyState,
              running: [{ kind: "batch", attemptId: 1, lastSeq: 0 }],
            });
          }
          return new Promise((resolve) => {
            resolveReload = resolve;
          });
        }
        if (name === "get_setup") {
          return Promise.resolve({
            completedSteps: ["caveat", "outputFolder", "benchmark"],
            benchmark: null,
          });
        }
        if (name === "list_jobs" || name === "list_triage_items") {
          return Promise.resolve([]);
        }
        if (name === "attach_batch") return Promise.resolve(1);
        if (name === command) return Promise.resolve({ attemptId });
        return Promise.reject(new Error(`Unexpected command: ${name}`));
      });
      render(
        <AppStateProvider>
          <Probe />
        </AppStateProvider>,
      );
      await waitFor(() =>
        expect(screen.getByTestId("setup-steps")).toHaveTextContent(
          "caveat,outputFolder,benchmark",
        ),
      );
      await waitFor(() =>
        expect(screen.getByTestId("running")).toHaveTextContent("batch:1"),
      );
      fireEvent.click(screen.getByRole("button", { name: "Refresh App" }));
      await waitFor(() => expect(stateCalls).toBe(2));
      fireEvent.click(screen.getByRole("button", { name: button }));
      await waitFor(() =>
        expect(screen.getByTestId("running")).toHaveTextContent(
          `${kind}:${attemptId}`,
        ),
      );
      await act(async () => {
        resolveReload({ ...readyState, running: [], pendingJobs: [] });
        await Promise.resolve();
      });
      const runningText = screen.getByTestId("running").textContent ?? "";
      expect(runningText).toBe(`${kind}:${attemptId}`);
      expect(runningText).not.toContain("batch:1");
    },
  );

  it("runs two consent calls in order so the last choice stands after a refresh", async () => {
    const cudaCalls: Array<{
      accepted: boolean;
      resolve: (value: unknown) => void;
    }> = [];
    let currentConsent: string = readyState.cuda.consent;
    invokeMock.mockImplementation((command: string, args: unknown) => {
      if (command === "get_app_state") {
        return Promise.resolve({
          ...readyState,
          cuda: { ...readyState.cuda, consent: currentConsent },
        });
      }
      if (command === "get_setup") {
        return Promise.resolve({
          completedSteps: ["caveat", "outputFolder", "benchmark"],
          benchmark: null,
        });
      }
      if (command === "list_jobs" || command === "list_triage_items") {
        return Promise.resolve([]);
      }
      if (command === "set_cuda_consent") {
        return new Promise<unknown>((resolve) => {
          cudaCalls.push({
            accepted: (args as { accepted: boolean }).accepted,
            resolve: (value) => {
              currentConsent = (value as { consent: string }).consent;
              resolve(value);
            },
          });
        });
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });
    render(
      <AppStateProvider>
        <Probe />
      </AppStateProvider>,
    );
    await waitFor(() =>
      expect(screen.getByTestId("cuda-consent")).toHaveTextContent("not_asked"),
    );
    fireEvent.click(screen.getByRole("button", { name: "Accept CUDA" }));
    fireEvent.click(screen.getByRole("button", { name: "Decline CUDA" }));
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    expect(cudaCalls).toHaveLength(1);
    expect(cudaCalls[0].accepted).toBe(true);

    await act(async () => {
      cudaCalls[0].resolve({ ...readyState.cuda, consent: "accepted" });
      await Promise.resolve();
    });
    await waitFor(() => expect(cudaCalls).toHaveLength(2));
    expect(cudaCalls[1].accepted).toBe(false);

    await act(async () => {
      cudaCalls[1].resolve({ ...readyState.cuda, consent: "declined" });
      await Promise.resolve();
    });
    await waitFor(() =>
      expect(screen.getByTestId("cuda-consent")).toHaveTextContent("declined"),
    );

    fireEvent.click(screen.getByRole("button", { name: "Refresh App" }));
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    expect(currentConsent).toBe("declined");
    expect(screen.getByTestId("cuda-consent")).toHaveTextContent("declined");
  });

  it("runs the next consent call after the first one fails", async () => {
    const cudaCalls: Array<{
      accepted: boolean;
      resolve: (value: unknown) => void;
      reject: (err: unknown) => void;
    }> = [];
    let currentConsent = "accepted";
    invokeMock.mockImplementation((command: string, args: unknown) => {
      if (command === "get_app_state") {
        return Promise.resolve({
          ...readyState,
          cuda: { ...readyState.cuda, consent: currentConsent, installed: true },
        });
      }
      if (command === "list_jobs" || command === "list_triage_items") {
        return Promise.resolve([]);
      }
      if (command === "set_cuda_consent") {
        return new Promise<unknown>((resolve, reject) => {
          cudaCalls.push({
            accepted: (args as { accepted: boolean }).accepted,
            resolve: (value) => {
              currentConsent = (value as { consent: string }).consent;
              resolve(value);
            },
            reject,
          });
        });
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });
    render(
      <AppStateProvider>
        <ConsentProbe />
      </AppStateProvider>,
    );
    await waitFor(() =>
      expect(screen.getByTestId("cuda-consent")).toHaveTextContent("accepted"),
    );
    fireEvent.click(screen.getByRole("button", { name: "Accept CUDA" }));
    fireEvent.click(screen.getByRole("button", { name: "Decline CUDA" }));
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    expect(cudaCalls).toHaveLength(1);

    await act(async () => {
      cudaCalls[0].reject(new Error("consent write failed"));
      await Promise.resolve();
    });
    await waitFor(() => expect(cudaCalls).toHaveLength(2));
    expect(cudaCalls[1].accepted).toBe(false);

    await act(async () => {
      cudaCalls[1].resolve({
        ...readyState.cuda,
        consent: "declined",
        installed: true,
      });
      await Promise.resolve();
    });
    await waitFor(() => {
      expect(screen.getByTestId("consent-outcome")).toHaveTextContent("resolved");
      expect(screen.getByTestId("cuda-consent")).toHaveTextContent("declined");
    });
  });

  it("shows the stored consent when the current consent call fails after an older one landed", async () => {
    const cudaCalls: Array<{
      accepted: boolean;
      resolve: (value: unknown) => void;
      reject: (err: unknown) => void;
    }> = [];
    let currentConsent = "declined";
    invokeMock.mockImplementation((command: string, args: unknown) => {
      if (command === "get_app_state") {
        return Promise.resolve({
          ...readyState,
          cuda: { ...readyState.cuda, consent: currentConsent, installed: true },
        });
      }
      if (command === "list_jobs" || command === "list_triage_items") {
        return Promise.resolve([]);
      }
      if (command === "set_cuda_consent") {
        return new Promise<unknown>((resolve, reject) => {
          cudaCalls.push({
            accepted: (args as { accepted: boolean }).accepted,
            resolve: (value) => {
              currentConsent = (value as { consent: string }).consent;
              resolve(value);
            },
            reject,
          });
        });
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });
    render(
      <AppStateProvider>
        <ConsentProbe />
      </AppStateProvider>,
    );
    await waitFor(() =>
      expect(screen.getByTestId("cuda-consent")).toHaveTextContent("declined"),
    );

    fireEvent.click(screen.getByRole("button", { name: "Accept CUDA" }));
    fireEvent.click(screen.getByRole("button", { name: "Decline CUDA" }));
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    expect(cudaCalls).toHaveLength(1);

    // The older Accept lands on the server. Its answer is no longer
    // current, so the page keeps showing declined for now.
    await act(async () => {
      cudaCalls[0].resolve({
        ...readyState.cuda,
        consent: "accepted",
        installed: true,
      });
      await Promise.resolve();
    });
    await waitFor(() => expect(cudaCalls).toHaveLength(2));
    expect(screen.getByTestId("cuda-consent")).toHaveTextContent("declined");

    // The current Decline fails. The error still reaches its caller,
    // and the page then shows the stored accepted consent.
    await act(async () => {
      cudaCalls[1].reject(new Error("consent write failed"));
      await Promise.resolve();
    });
    await waitFor(() => {
      expect(screen.getByTestId("consent-outcome")).toHaveTextContent("rejected");
      expect(screen.getByTestId("cuda-consent")).toHaveTextContent("accepted");
    });
    expect(currentConsent).toBe("accepted");
  });

  it("starts a download only after a pending cancel settles", async () => {
    const order: string[] = [];
    let resolveCancel: () => void = () => {};
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") return Promise.resolve(readyState);
      if (command === "list_jobs" || command === "list_triage_items") {
        return Promise.resolve([]);
      }
      if (command === "get_setup") {
        return Promise.resolve({
          completedSteps: ["caveat", "outputFolder", "benchmark"],
          benchmark: null,
        });
      }
      if (command === "cancel_cuda_download") {
        order.push("cancel");
        return new Promise<void>((resolve) => {
          resolveCancel = () => resolve(undefined);
        });
      }
      if (command === "start_cuda_download") {
        order.push("start");
        return Promise.resolve({ attemptId: 11 });
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });

    render(
      <AppStateProvider>
        <ConsentProbe />
      </AppStateProvider>,
    );
    await screen.findByRole("button", { name: "Start CUDA Download" });

    fireEvent.click(screen.getByRole("button", { name: "Cancel Download" }));
    fireEvent.click(screen.getByRole("button", { name: "Start CUDA Download" }));
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    expect(order).toEqual(["cancel"]);

    await act(async () => {
      resolveCancel();
      await Promise.resolve();
    });
    await waitFor(() => expect(order).toEqual(["cancel", "start"]));
  });

  it("keeps a newer CUDA consent when an older state reload resolves later", async () => {
    let stateCalls = 0;
    const reloadResolvers: Array<(value: unknown) => void> = [];
    const acceptedState = {
      ...readyState,
      cuda: { ...readyState.cuda, consent: "accepted" },
    };
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") {
        stateCalls++;
        if (stateCalls === 1) return Promise.resolve(readyState);
        if (stateCalls === 3) return Promise.resolve(acceptedState);
        return new Promise((resolve) => {
          reloadResolvers.push(resolve);
        });
      }
      if (command === "get_setup") {
        return Promise.resolve({
          completedSteps: ["caveat", "outputFolder", "benchmark"],
          benchmark: null,
        });
      }
      if (command === "list_jobs" || command === "list_triage_items") {
        return Promise.resolve([]);
      }
      if (command === "set_cuda_consent") {
        return Promise.resolve({ ...readyState.cuda, consent: "accepted" });
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });
    render(
      <AppStateProvider>
        <Probe />
      </AppStateProvider>,
    );
    await waitFor(() =>
      expect(screen.getByTestId("setup-steps")).toHaveTextContent(
        "caveat,outputFolder,benchmark",
      ),
    );
    fireEvent.click(screen.getByRole("button", { name: "Refresh App" }));
    await waitFor(() => expect(stateCalls).toBe(2));
    fireEvent.click(screen.getByRole("button", { name: "Accept CUDA" }));
    await waitFor(() =>
      expect(screen.getByTestId("cuda-consent")).toHaveTextContent("accepted"),
    );
    await act(async () => {
      reloadResolvers[0](readyState);
      await Promise.resolve();
    });
    expect(screen.getByTestId("cuda-consent")).toHaveTextContent("accepted");
  });

  it("keeps the newest setup answer when two setup loads overlap", async () => {
    const setupCalls: Array<{
      resolve: (value: unknown) => void;
    }> = [];
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") return Promise.resolve(readyState);
      if (command === "list_jobs" || command === "list_triage_items") {
        return Promise.resolve([]);
      }
      if (command === "get_setup") {
        return new Promise((resolve) => {
          setupCalls.push({ resolve });
        });
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });
    render(
      <AppStateProvider>
        <Probe />
      </AppStateProvider>,
    );
    await waitFor(() => expect(setupCalls).toHaveLength(1));
    await act(async () => {
      setupCalls[0].resolve({
        completedSteps: ["caveat"],
        benchmark: null,
      });
      await Promise.resolve();
    });
    fireEvent.click(screen.getByRole("button", { name: "Retry Setup" }));
    fireEvent.click(screen.getByRole("button", { name: "Retry Setup" }));
    await waitFor(() => expect(setupCalls).toHaveLength(3));
    await act(async () => {
      setupCalls[2].resolve({
        completedSteps: ["caveat", "outputFolder"],
        benchmark: null,
      });
      await Promise.resolve();
    });
    await waitFor(() =>
      expect(screen.getByTestId("setup-steps")).toHaveTextContent(
        "caveat,outputFolder",
      ),
    );
    await act(async () => {
      setupCalls[1].resolve({
        completedSteps: ["caveat"],
        benchmark: null,
      });
      await Promise.resolve();
    });
    expect(screen.getByTestId("setup-steps")).toHaveTextContent(
      "caveat,outputFolder",
    );
  });

  it("keeps a complete step result when an older setup load resolves later", async () => {
    const stepCalls: Array<{ resolve: (value: unknown) => void }> = [];
    let setupLoadCount = 0;
    let resolveSecondLoad!: (value: unknown) => void;
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") return Promise.resolve(readyState);
      if (command === "list_jobs" || command === "list_triage_items") {
        return Promise.resolve([]);
      }
      if (command === "get_setup") {
        setupLoadCount++;
        if (setupLoadCount === 1) {
          return Promise.resolve({ completedSteps: [], benchmark: null });
        }
        return new Promise((resolve) => {
          resolveSecondLoad = resolve;
        });
      }
      if (command === "complete_setup_step") {
        return new Promise((resolve) => {
          stepCalls.push({ resolve });
        });
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });
    render(
      <AppStateProvider>
        <Probe />
      </AppStateProvider>,
    );
    await waitFor(() => expect(setupLoadCount).toBe(1));
    fireEvent.click(screen.getByRole("button", { name: "Complete Caveat" }));
    await waitFor(() => expect(stepCalls).toHaveLength(1));
    fireEvent.click(screen.getByRole("button", { name: "Retry Setup" }));
    await waitFor(() => expect(setupLoadCount).toBe(2));

    await act(async () => {
      stepCalls[0].resolve({ completedSteps: ["caveat"], benchmark: null });
      await Promise.resolve();
    });
    await waitFor(() =>
      expect(screen.getByTestId("setup-steps")).toHaveTextContent("caveat"),
    );
    await act(async () => {
      resolveSecondLoad({ completedSteps: [], benchmark: null });
      await Promise.resolve();
    });
    expect(screen.getByTestId("setup-steps")).toHaveTextContent("caveat");
  });

  it("runs two complete step calls in order so both steps stand", async () => {
    const stepCalls: Array<{
      step: string;
      resolve: (value: unknown) => void;
    }> = [];
    invokeMock.mockImplementation((command: string, args: unknown) => {
      if (command === "get_app_state") return Promise.resolve(readyState);
      if (command === "list_jobs" || command === "list_triage_items") {
        return Promise.resolve([]);
      }
      if (command === "get_setup") {
        return Promise.resolve({ completedSteps: [], benchmark: null });
      }
      if (command === "complete_setup_step") {
        return new Promise((resolve) => {
          stepCalls.push({
            step: (args as { step: string }).step,
            resolve,
          });
        });
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });
    render(
      <AppStateProvider>
        <Probe />
      </AppStateProvider>,
    );
    await waitFor(() => expect(screen.getByTestId("setup-steps")).toBeInTheDocument());
    fireEvent.click(screen.getByRole("button", { name: "Complete Caveat" }));
    fireEvent.click(screen.getByRole("button", { name: "Complete Output" }));
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    expect(stepCalls).toHaveLength(1);
    expect(stepCalls[0].step).toBe("caveat");

    await act(async () => {
      stepCalls[0].resolve({ completedSteps: ["caveat"], benchmark: null });
      await Promise.resolve();
    });
    await waitFor(() => expect(stepCalls).toHaveLength(2));
    expect(stepCalls[1].step).toBe("outputFolder");

    await act(async () => {
      stepCalls[1].resolve({
        completedSteps: ["caveat", "outputFolder"],
        benchmark: null,
      });
      await Promise.resolve();
    });
    await waitFor(() =>
      expect(screen.getByTestId("setup-steps")).toHaveTextContent(
        "caveat,outputFolder",
      ),
    );
  });

  it("shows the stored steps when the current step call fails after an older one landed", async () => {
    const stepCalls: Array<{
      step: string;
      resolve: (value: unknown) => void;
      reject: (err: unknown) => void;
    }> = [];
    const serverSteps: string[] = [];
    invokeMock.mockImplementation((command: string, args: unknown) => {
      if (command === "get_app_state") return Promise.resolve(readyState);
      if (command === "list_jobs" || command === "list_triage_items") {
        return Promise.resolve([]);
      }
      if (command === "get_setup") {
        return Promise.resolve({
          completedSteps: [...serverSteps],
          benchmark: null,
        });
      }
      if (command === "complete_setup_step") {
        return new Promise<unknown>((resolve, reject) => {
          const step = (args as { step: string }).step;
          stepCalls.push({
            step,
            resolve: (value) => {
              if (!serverSteps.includes(step)) {
                serverSteps.push(step);
              }
              resolve(value);
            },
            reject,
          });
        });
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });
    render(
      <AppStateProvider>
        <Probe />
      </AppStateProvider>,
    );
    await waitFor(() => expect(screen.getByTestId("setup-steps")).toBeInTheDocument());

    fireEvent.click(screen.getByRole("button", { name: "Complete Caveat" }));
    fireEvent.click(screen.getByRole("button", { name: "Complete Output" }));
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    expect(stepCalls).toHaveLength(1);

    // The older caveat step lands on the server. Its answer is no
    // longer current, so the page keeps showing no steps for now.
    await act(async () => {
      stepCalls[0].resolve({ completedSteps: ["caveat"], benchmark: null });
      await Promise.resolve();
    });
    await waitFor(() => expect(stepCalls).toHaveLength(2));
    expect(screen.getByTestId("setup-steps")).toHaveTextContent("");

    // The current outputFolder step fails. The error still reaches
    // its caller, and the page then shows the stored caveat step.
    await act(async () => {
      stepCalls[1].reject(new Error("step write failed"));
      await Promise.resolve();
    });
    await waitFor(() => {
      expect(screen.getByTestId("setup-outcome")).toHaveTextContent("rejected");
      expect(screen.getByTestId("setup-steps")).toHaveTextContent("caveat");
    });
    expect(serverSteps).toEqual(["caveat"]);
  });

  it("ignores a late start ack after a newer start owns the active channel", async () => {
    const rafSpy = vi
      .spyOn(window, "requestAnimationFrame")
      .mockImplementation((cb) => {
        cb(0);
        return 1;
      });
    const cafSpy = vi
      .spyOn(window, "cancelAnimationFrame")
      .mockImplementation(() => {});
    const startCalls: Array<{ resolve: (value: unknown) => void }> = [];
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") return Promise.resolve(readyState);
      if (command === "get_setup") {
        return Promise.resolve({
          completedSteps: ["caveat", "outputFolder", "benchmark"],
          benchmark: null,
        });
      }
      if (command === "list_jobs" || command === "list_triage_items") {
        return Promise.resolve([]);
      }
      if (command === "start_batch") {
        return new Promise((resolve) => {
          startCalls.push({ resolve });
        });
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });
    render(
      <AppStateProvider>
        <Probe />
      </AppStateProvider>,
    );
    await waitFor(() =>
      expect(screen.getByTestId("setup-steps")).toHaveTextContent(
        "caveat,outputFolder,benchmark",
      ),
    );
    fireEvent.click(screen.getByRole("button", { name: "Start Batch" }));
    fireEvent.click(screen.getByRole("button", { name: "Start Batch" }));
    await waitFor(() => expect(startCalls).toHaveLength(2));
    expect(createdChannels).toHaveLength(2);
    const firstChannel = createdChannels[0];
    const secondChannel = createdChannels[1];

    await act(async () => {
      startCalls[1].resolve({ attemptId: 2 });
      await Promise.resolve();
    });
    await act(async () => {
      startCalls[0].resolve({ attemptId: 1 });
      await Promise.resolve();
    });
    act(() => {
      secondChannel.onmessage?.({
        jobId: 1,
        runKind: "batch",
        attemptId: 2,
        seq: 1,
        stage: "restoring",
        payload: {
          kind: "batchProgress",
          event: {
            jobId: 1,
            stage: "restoring",
            chunk: 0,
            chunks: 2,
            channel: 0,
            channels: 1,
            etaSeconds: 60,
          },
        },
      } as Envelope);
    });
    await waitFor(() =>
      expect(screen.getByTestId("latest-seq")).toHaveTextContent("1"),
    );
    act(() => {
      firstChannel.onmessage?.({
        jobId: 2,
        runKind: "batch",
        attemptId: 1,
        seq: 1,
        stage: "restoring",
        payload: {
          kind: "batchProgress",
          event: {
            jobId: 2,
            stage: "restoring",
            chunk: 0,
            chunks: 2,
            channel: 0,
            channels: 1,
            etaSeconds: 60,
          },
        },
      } as Envelope);
    });
    expect(screen.getByTestId("streams")).not.toHaveTextContent("batch:2");
    rafSpy.mockRestore();
    cafSpy.mockRestore();
  });

  it("removes triage items, clears their ticks, and drops a stale list read that lands later", async () => {
    const triageRow = (path: string) => ({
      path,
      scanRoot: "D:\\Music",
      sizeBytes: 4,
      modifiedAt: 1,
      container: "mp3",
      codec: "mp3",
      bitrateKbps: 128,
      sampleRateHz: 44100,
      bitDepth: null,
      durationSeconds: 180,
      spectralCutoffHz: 16000,
      verdict: "restore",
      reason: null,
      scannedAt: 10,
    });
    let resolveStaleList: ((rows: unknown) => void) | null = null;
    let listCalls = 0;
    invokeMock.mockImplementation((command: string, args?: unknown) => {
      if (command === "get_app_state") return Promise.resolve(readyState);
      if (command === "list_jobs") return Promise.resolve([]);
      if (command === "list_triage_items") {
        listCalls += 1;
        if (listCalls === 1) {
          return Promise.resolve([triageRow("A"), triageRow("B")]);
        }
        return new Promise((resolve) => {
          resolveStaleList = resolve;
        });
      }
      if (command === "remove_triage_items") {
        expect(args).toEqual({ paths: ["A"] });
        return Promise.resolve(null);
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });

    render(
      <AppStateProvider>
        <Probe />
      </AppStateProvider>,
    );
    await waitFor(() => {
      expect(screen.getByTestId("triage")).toHaveTextContent("2");
      expect(screen.getByTestId("triage-loaded")).toHaveTextContent("true");
    });
    fireEvent.click(screen.getByRole("button", { name: "Select ABC" }));
    await waitFor(() => {
      expect(screen.getByTestId("selected")).toHaveTextContent("A,B,C");
    });

    // Start a list read before the remove. Its late answer must not bring A back.
    fireEvent.click(screen.getByRole("button", { name: "Refresh Triage" }));
    await waitFor(() => expect(resolveStaleList).not.toBeNull());
    fireEvent.click(screen.getByRole("button", { name: "Remove A" }));
    await waitFor(() => {
      expect(screen.getByTestId("triage")).toHaveTextContent("1");
      expect(screen.getByTestId("selected")).not.toHaveTextContent("A");
      expect(screen.getByTestId("touched")).not.toHaveTextContent("A");
    });
    await act(async () => {
      resolveStaleList?.([triageRow("A"), triageRow("B")]);
      await Promise.resolve();
    });
    expect(screen.getByTestId("triage")).toHaveTextContent("1");
  });

  it("untick each finished song while a batch runs on any screen, keeps failed and cancelled ticks, and keeps a later hand tick", async () => {
    const triageRow = (path: string) => ({
      path,
      scanRoot: "D:\\Music",
      sizeBytes: 4,
      modifiedAt: 1,
      container: "mp3",
      codec: "mp3",
      bitrateKbps: 128,
      sampleRateHz: 44100,
      bitDepth: null,
      durationSeconds: 180,
      spectralCutoffHz: 16000,
      verdict: "restore",
      reason: null,
      scannedAt: 10,
    });
    const jobRow = (id: number, inputPath: string, state: string) => ({
      id,
      inputPath,
      restoreEnabled: true,
      state,
      createdAt: 10,
      unsupportedFields: [],
      clamped: 0,
    });
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") return Promise.resolve(readyState);
      if (command === "list_triage_items") {
        return Promise.resolve([triageRow("A"), triageRow("B"), triageRow("C")]);
      }
      if (command === "list_jobs") {
        return Promise.resolve([
          jobRow(1, "A", "restoring"),
          jobRow(2, "B", "restoring"),
          jobRow(3, "C", "restoring"),
        ]);
      }
      if (command === "start_batch") return Promise.resolve({ attemptId: 3 });
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });

    render(
      <AppStateProvider>
        <Probe />
      </AppStateProvider>,
    );
    await waitFor(() => {
      expect(screen.getByTestId("triage")).toHaveTextContent("3");
      expect(screen.getByTestId("jobs-loaded")).toHaveTextContent("true");
    });
    fireEvent.click(screen.getByRole("button", { name: "Select ABC" }));
    fireEvent.click(screen.getByRole("button", { name: "Start Batch" }));
    await waitFor(() => expect(createdChannels).toHaveLength(1));

    const progress = (
      jobId: number,
      stage: "done" | "failed" | "cancelled",
      seq: number,
    ) =>
      createdChannels[0].onmessage?.({
        jobId,
        runKind: "batch",
        attemptId: 3,
        seq,
        stage,
        payload: {
          kind: "batchProgress",
          event: { jobId, stage },
        },
      } as Envelope);

    act(() => progress(1, "done", 1));
    await waitFor(() => {
      expect(screen.getByTestId("selected")).toHaveTextContent("B,C");
      expect(screen.getByTestId("selected")).not.toHaveTextContent("A");
      expect(screen.getByTestId("touched")).toHaveTextContent("A");
    });

    act(() => {
      progress(2, "failed", 2);
      progress(3, "cancelled", 3);
    });
    await waitFor(() => {
      expect(screen.getByTestId("selected")).toHaveTextContent("B,C");
    });
    expect(screen.getByTestId("selected")).not.toHaveTextContent("A");

    // The user ticks the finished song again by hand. The batch end must not clear it again.
    fireEvent.click(screen.getByRole("button", { name: "Tick A" }));
    await waitFor(() => {
      expect(screen.getByTestId("selected")).toHaveTextContent("A");
    });
    act(() => {
      createdChannels[0].onmessage?.({
        jobId: null,
        runKind: "batch",
        attemptId: 3,
        seq: 4,
        stage: "finished",
        payload: {
          kind: "batchFinished",
          report: {
            outcomes: [
              { jobId: 1, inputPath: "A", result: "restored" },
              { jobId: 2, inputPath: "B", result: "failed" },
              { jobId: 3, inputPath: "C", result: "cancelled" },
            ],
            storeFailure: null,
          },
        },
      } as Envelope);
    });
    await waitFor(() =>
      expect(screen.getByTestId("history-version")).toHaveTextContent("1"),
    );
    expect(screen.getByTestId("selected")).toHaveTextContent("A");
    expect(screen.getByTestId("selected")).toHaveTextContent("B");
    expect(screen.getByTestId("selected")).toHaveTextContent("C");
  });
});
