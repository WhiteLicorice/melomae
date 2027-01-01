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
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import App from "./App";
import type { SetupClient, SetupView } from "./bridge/setupClient";

function makeSetupClient(initial: SetupView): SetupClient {
  let state: SetupView = {
    completedSteps: [...initial.completedSteps],
    benchmark: initial.benchmark,
  };
  return {
    getSetup: vi.fn(async () => ({
      completedSteps: [...state.completedSteps],
      benchmark: state.benchmark,
    })),
    completeSetupStep: vi.fn(async (step) => {
      if (!state.completedSteps.includes(step)) {
        state = {
          ...state,
          completedSteps: [...state.completedSteps, step],
        };
      }
      return {
        completedSteps: [...state.completedSteps],
        benchmark: state.benchmark,
      };
    }),
    runBenchmark: vi.fn(async () => ({
      cpuMinutes: 12.0,
      gpuMinutes: 1.0,
      gpuFailed: null,
      measuredAt: "2026-12-31T00:00:00Z",
    })),
    cancelBenchmark: vi.fn(async () => {}),
    openLink: vi.fn(async () => {}),
    openCudaAgreement: vi.fn(async () => {}),
    openCudaLicenses: vi.fn(async () => {}),
  };
}

const doneSetup: SetupView = {
  completedSteps: ["caveat", "outputFolder", "benchmark"],
  benchmark: null,
};

const invokeMock = vi.hoisted(() => vi.fn());
const createdChannels = vi.hoisted(() => [] as Array<{ onmessage: ((msg: unknown) => void) | null }>);

vi.mock("@tauri-apps/api/core", () => ({
  invoke: invokeMock,
  Channel: class {
    onmessage: ((msg: unknown) => void) | null = null;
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
    agreements: [
      {
        component: "CUDA Runtime 12.9.79 (cudart)",
        agreement: "NVIDIA Software License Agreement and CUDA Supplement",
        url: "https://docs.nvidia.com/cuda/archive/12.9.1/eula/index.html",
      },
    ],
    otherComponents: [],
    installed: false,
    libDir: null,
    restartNeeded: false,
  },
};

describe("App", () => {
  afterEach(() => {
    cleanup();
  });

  beforeEach(() => {
    invokeMock.mockReset();
    createdChannels.length = 0;
    window.location.hash = "";
  });

  it("loads the app state from get_app_state and opens Restore by default", async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") return Promise.resolve(readyState);
      if (command === "list_jobs" || command === "list_triage_items") {
        return Promise.resolve([]);
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });
    render(<App setupClient={makeSetupClient(doneSetup)} />);

    expect(
      await screen.findByRole("heading", { level: 1, name: "Restore" }),
    ).toBeInTheDocument();
    expect(invokeMock).toHaveBeenCalledWith(
      "get_app_state",
      undefined,
      undefined,
    );
  });

  it("shows ErrorAlert with Try again when getSetup fails instead of restarting at step 1", async () => {
    invokeMock.mockResolvedValue(readyState);
    const setupClient: SetupClient = {
      ...makeSetupClient({ completedSteps: ["caveat"], benchmark: null }),
      getSetup: vi
        .fn()
        .mockRejectedValueOnce({
          code: "store_error",
          message: "Melomae could not read setup progress. Try again.",
          detail: "sqlite locked",
        })
        .mockResolvedValueOnce({ completedSteps: ["caveat"], benchmark: null }),
    };

    render(<App setupClient={setupClient} />);
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("Melomae could not read setup progress. Try again.");
    expect(screen.getByText("sqlite locked")).toBeInTheDocument();
    expect(screen.queryByRole("heading", { level: 1, name: "What it does" })).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(
      await screen.findByRole("heading", { level: 1, name: "Where to save" }),
    ).toBeInTheDocument();
  });

  it("shows refreshError inside FirstRun when a state refresh fails during setup", async () => {
    let stateCalls = 0;
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") {
        stateCalls++;
        if (stateCalls === 1) {
          return Promise.resolve({
            ...readyState,
            running: [{ kind: "batch", attemptId: 1, lastSeq: 0 }],
          });
        }
        return Promise.reject({
          code: "store_error",
          message: "Melomae could not refresh its state. Try again.",
          detail: "busy during setup",
        });
      }
      if (command === "attach_batch") return Promise.resolve(null);
      if (command === "list_jobs" || command === "list_triage_items") return Promise.resolve([]);
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });

    render(<App setupClient={makeSetupClient({ completedSteps: [], benchmark: null })} />);
    expect(
      await screen.findByRole("heading", { level: 1, name: "What it does" }),
    ).toBeInTheDocument();
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("Melomae could not refresh its state. Try again.");
    expect(screen.getByText("busy during setup")).toBeInTheDocument();
  });

  it("does not flash Restore before getSetup finishes loading", async () => {
    invokeMock.mockResolvedValue(readyState);
    let resolveSetup!: (value: SetupView) => void;
    const setupClient: SetupClient = {
      ...makeSetupClient({ completedSteps: ["caveat"], benchmark: null }),
      getSetup: vi.fn(
        () =>
          new Promise<SetupView>((resolve) => {
            resolveSetup = resolve;
          }),
      ),
    };

    render(<App setupClient={setupClient} />);
    await waitFor(() => {
      expect(setupClient.getSetup).toHaveBeenCalledTimes(1);
    });
    expect(screen.queryByRole("heading", { level: 1, name: "Restore" })).not.toBeInTheDocument();

    resolveSetup({ completedSteps: ["caveat"], benchmark: null });
    expect(
      await screen.findByRole("heading", { level: 1, name: "Where to save" }),
    ).toBeInTheDocument();
  });

  it("opens FirstRun without the sidebar on a fresh profile and resumes on step 2 after restart", async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") return Promise.resolve(readyState);
      if (command === "list_jobs" || command === "list_triage_items") {
        return Promise.resolve([]);
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });
    const setupClient = makeSetupClient({ completedSteps: [], benchmark: null });

    const { unmount } = render(<App setupClient={setupClient} />);
    expect(
      await screen.findByRole("heading", { level: 1, name: "What it does" }),
    ).toBeInTheDocument();
    expect(screen.queryByRole("navigation", { name: "Primary" })).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Continue" }));
    expect(
      await screen.findByRole("heading", { level: 1, name: "Where to save" }),
    ).toBeInTheDocument();

    // Simulate closing and relaunching the app with the same setup store.
    unmount();
    render(<App setupClient={setupClient} />);
    expect(
      await screen.findByRole("heading", { level: 1, name: "Where to save" }),
    ).toBeInTheDocument();
    expect(screen.queryByRole("navigation", { name: "Primary" })).not.toBeInTheDocument();
  });

  it("opens NVIDIA setup and About from Settings while keeping Settings active in the rail", async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") return Promise.resolve(readyState);
      if (command === "list_jobs" || command === "list_triage_items") {
        return Promise.resolve([]);
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });
    render(<App setupClient={makeSetupClient(doneSetup)} />);

    const nav = await screen.findByRole("navigation", { name: "Primary" });
    fireEvent.click(within(nav).getByRole("button", { name: "Settings" }));
    fireEvent.click(await screen.findByRole("button", { name: "Set up GPU" }));

    expect(
      await screen.findByRole("heading", { level: 1, name: "NVIDIA GPU setup" }),
    ).toBeInTheDocument();
    expect(within(nav).getByRole("button", { name: "Settings" })).toHaveAttribute(
      "aria-current",
      "page",
    );

    fireEvent.click(screen.getByRole("button", { name: "Back to Settings" }));
    fireEvent.click(await screen.findByRole("button", { name: "About" }));
    expect(
      await screen.findByRole("heading", { level: 1, name: "About" }),
    ).toBeInTheDocument();
    expect(within(nav).getByRole("button", { name: "Settings" })).toHaveAttribute(
      "aria-current",
      "page",
    );
  });

  it("opens Queue first when jobs are waiting and no batch is running", async () => {
    const pendingJobs = [
      {
        id: 1,
        inputPath: "D:\\Music\\a.mp3",
        restoreEnabled: true,
        state: "queued",
        createdAt: 1,
      },
    ];
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") {
        return Promise.resolve({
          ...readyState,
          pendingJobs,
          running: [],
        });
      }
      if (command === "list_jobs") {
        return Promise.resolve(pendingJobs);
      }
      if (command === "list_triage_items") {
        return Promise.resolve([]);
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });
    render(<App setupClient={makeSetupClient(doneSetup)} />);

    expect(
      await screen.findByRole("heading", { level: 1, name: "Queue" }),
    ).toBeInTheDocument();
    const nav = screen.getByRole("navigation", { name: "Primary" });
    expect(within(nav).getByRole("button", { name: "Queue" })).toHaveAttribute(
      "aria-current",
      "page",
    );
  });

  it("keeps Restore as the first screen when jobs are waiting but a batch is already running", async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") {
        return Promise.resolve({
          ...readyState,
          pendingJobs: [
            {
              id: 1,
              inputPath: "D:\\Music\\a.mp3",
              restoreEnabled: true,
              state: "queued",
              createdAt: 1,
            },
          ],
          running: [{ kind: "batch", attemptId: 1, lastSeq: 0 }],
        });
      }
      if (command === "attach_batch") {
        return Promise.resolve(1);
      }
      if (command === "list_jobs" || command === "list_triage_items") {
        return Promise.resolve([]);
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });
    render(<App setupClient={makeSetupClient(doneSetup)} />);

    expect(
      await screen.findByRole("heading", { level: 1, name: "Restore" }),
    ).toBeInTheDocument();
  });

  it("replaces the screen with an error state and Try again action on failed first load", async () => {
    let firstLoad = true;
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state" && firstLoad) {
        firstLoad = false;
        return Promise.reject({
          code: "store_error",
          message: "Melomae could not save to its database. Try again.",
          detail: "database is locked (raw detail)",
        });
      }
      if (command === "get_app_state") {
        return Promise.resolve(readyState);
      }
      if (command === "list_jobs" || command === "list_triage_items") {
        return Promise.resolve([]);
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });
    render(<App setupClient={makeSetupClient(doneSetup)} />);

    expect(
      await screen.findByText(
        "Melomae could not save to its database. Try again.",
      ),
    ).toBeInTheDocument();
    expect(screen.getByText("Details")).toBeInTheDocument();
    expect(
      screen.getByText("database is locked (raw detail)"),
    ).toBeInTheDocument();
    expect(screen.queryByText(/not ready yet/i)).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Try again" }));

    expect(
      await screen.findByRole("heading", { level: 1, name: "Restore" }),
    ).toBeInTheDocument();
    expect(screen.getByText("Drop music here")).toBeInTheDocument();
  });

  it("shows a fixed user message and raw detail disclosure when first load rejects with a string", async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") {
        return Promise.reject(
          "invalid args `x` for command `get_app_state`: missing field",
        );
      }
      if (command === "list_jobs" || command === "list_triage_items") {
        return Promise.resolve([]);
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });
    render(<App setupClient={makeSetupClient(doneSetup)} />);

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("Melomae could not load. Try again.");
    expect(alert).not.toHaveTextContent("invalid args");
    expect(
      screen.getByRole("heading", { level: 1, name: "Could not load" }),
    ).toBeInTheDocument();
    expect(
      screen.getByText("invalid args `x` for command `get_app_state`: missing field"),
    ).toBeInTheDocument();
  });

  it("shows an alert with Try again when a state refresh fails after first load", async () => {
    let stateCalls = 0;
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") {
        stateCalls++;
        if (stateCalls === 1) {
          return Promise.resolve({
            ...readyState,
            running: [{ kind: "batch", attemptId: 1, lastSeq: 0 }],
          });
        }
        if (stateCalls === 2) {
          return Promise.reject({
            code: "store_error",
            message: "Melomae could not refresh its state. Try again.",
            detail: "database busy",
          });
        }
        return Promise.resolve(readyState);
      }
      if (command === "attach_batch") {
        return Promise.resolve(null);
      }
      if (command === "list_jobs" || command === "list_triage_items") {
        return Promise.resolve([]);
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });

    render(<App setupClient={makeSetupClient(doneSetup)} />);
    expect(
      await screen.findByRole("heading", { level: 1, name: "Restore" }),
    ).toBeInTheDocument();

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("Melomae could not refresh its state. Try again.");
    expect(alert).not.toHaveTextContent("database busy");
    expect(screen.getByText("database busy")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    await waitFor(() => {
      expect(screen.queryByRole("alert")).not.toBeInTheDocument();
      expect(stateCalls).toBe(3);
    });
  });

  it("renders jobsError in shell and triageError inside Restore via ListErrorAlert with retry actions", async () => {
    let jobsCalls = 0;
    let triageCalls = 0;
    let triageShouldFail = true;
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") return Promise.resolve(readyState);
      if (command === "list_jobs") {
        jobsCalls++;
        if (jobsCalls === 1) {
          return Promise.reject({
            code: "store_error",
            message: "Melomae could not read the queue. Try again.",
            detail: "jobs db locked",
          });
        }
        return Promise.resolve([]);
      }
      if (command === "list_triage_items") {
        triageCalls++;
        if (triageShouldFail) {
          return Promise.reject({
            code: "store_error",
            message: "Melomae could not read the scanned files. Try again.",
            detail: "triage db locked",
          });
        }
        return Promise.resolve([]);
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });

    render(<App setupClient={makeSetupClient(doneSetup)} />);
    expect(
      await screen.findByRole("heading", { level: 1, name: "Restore" }),
    ).toBeInTheDocument();

    const restoreSection = document.querySelector(".restore-screen") as HTMLElement;
    const alerts = await screen.findAllByRole("alert");
    expect(alerts).toHaveLength(2);
    expect(alerts[0]).toHaveTextContent("Melomae could not read the queue. Try again.");
    expect(restoreSection.contains(alerts[0])).toBe(false);
    expect(alerts[1]).toHaveTextContent("Melomae could not read the scanned files. Try again.");
    expect(restoreSection.contains(alerts[1])).toBe(true);

    // Navigating away removes the Restore-owned triageError from the shell.
    const nav = screen.getByRole("navigation", { name: "Primary" });
    fireEvent.click(within(nav).getByRole("button", { name: "Settings" }));
    expect(
      await screen.findByRole("heading", { level: 1, name: "Settings" }),
    ).toBeInTheDocument();
    const settingsAlerts = screen.getAllByRole("alert");
    expect(settingsAlerts).toHaveLength(1);
    expect(settingsAlerts[0]).toHaveTextContent("Melomae could not read the queue. Try again.");

    // Returning to Restore shows triageError again and both retries work.
    fireEvent.click(within(nav).getByRole("button", { name: "Restore" }));
    expect(
      await screen.findByRole("heading", { level: 1, name: "Restore" }),
    ).toBeInTheDocument();
    triageShouldFail = false;
    const triageBeforeRetry = triageCalls;
    const retryButtons = await screen.findAllByRole("button", { name: "Try again" });
    expect(retryButtons).toHaveLength(2);
    fireEvent.click(retryButtons[0]);
    fireEvent.click(retryButtons[1]);
    await waitFor(() => {
      expect(screen.queryByRole("alert")).not.toBeInTheDocument();
      expect(jobsCalls).toBe(2);
      expect(triageCalls).toBeGreaterThan(triageBeforeRetry);
    });
  });

  it("shows jobsError once on Queue and triageError once on Restore", async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") return Promise.resolve(readyState);
      if (command === "list_jobs") {
        return Promise.reject({
          code: "store_error",
          message: "Melomae could not read the queue. Try again.",
          detail: "jobs db locked",
        });
      }
      if (command === "list_triage_items") {
        return Promise.reject({
          code: "store_error",
          message: "Melomae could not read the scanned files. Try again.",
          detail: "triage db locked",
        });
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });

    render(<App setupClient={makeSetupClient(doneSetup)} />);
    expect(
      await screen.findByRole("heading", { level: 1, name: "Restore" }),
    ).toBeInTheDocument();

    const restoreAlerts = await screen.findAllByRole("alert");
    expect(
      restoreAlerts.filter((el) =>
        el.textContent?.includes("Melomae could not read the queue. Try again."),
      ),
    ).toHaveLength(1);
    expect(
      restoreAlerts.filter((el) =>
        el.textContent?.includes(
          "Melomae could not read the scanned files. Try again.",
        ),
      ),
    ).toHaveLength(1);

    const nav = screen.getByRole("navigation", { name: "Primary" });
    fireEvent.click(within(nav).getByRole("button", { name: "Queue" }));
    expect(
      await screen.findByRole("heading", { level: 1, name: "Queue" }),
    ).toBeInTheDocument();

    const queueAlerts = await screen.findAllByRole("alert");
    expect(
      queueAlerts.filter((el) =>
        el.textContent?.includes("Melomae could not read the queue. Try again."),
      ),
    ).toHaveLength(1);
  });

  it("shows jobsError and triageError inside Queue rather than in the shell", async () => {
    window.location.hash = "#/queue";
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") return Promise.resolve(readyState);
      if (command === "list_jobs") {
        return Promise.reject({
          code: "store_error",
          message: "Melomae could not read the queue. Try again.",
          detail: "jobs db locked",
        });
      }
      if (command === "list_triage_items") {
        return Promise.reject({
          code: "store_error",
          message: "Melomae could not read the scanned files. Try again.",
          detail: "triage db locked",
        });
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });

    render(<App setupClient={makeSetupClient(doneSetup)} />);
    const heading = await screen.findByRole("heading", { level: 1, name: "Queue" });
    const queueSection = heading.closest("section");
    expect(queueSection).not.toBeNull();

    const alerts = await screen.findAllByRole("alert");
    expect(alerts).toHaveLength(2);
    expect(queueSection).toContainElement(alerts[0]);
    expect(queueSection).toContainElement(alerts[1]);
  });

  it("wires Settings to validate_output_folder and set_settings and shows invalid keys", async () => {
    const stateWithInvalidKey = {
      ...readyState,
      settings: {
        ...readyState.settings,
        invalidKeys: ["output_format"],
      },
    };
    invokeMock.mockImplementation((command: string, args?: unknown) => {
      if (command === "get_app_state") {
        return Promise.resolve(stateWithInvalidKey);
      }
      if (command === "list_jobs" || command === "list_triage_items") {
        return Promise.resolve([]);
      }
      if (command === "validate_output_folder") {
        return Promise.resolve({ path: "D:\\Music\\Out", ok: true });
      }
      if (command === "set_settings") {
        const patch = (args as { patch: Record<string, unknown> }).patch;
        return Promise.resolve({
          ...readyState.settings,
          ...patch,
          invalidKeys: [],
        });
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });

    render(<App setupClient={makeSetupClient(doneSetup)} />);
    const nav = await screen.findByRole("navigation", { name: "Primary" });
    fireEvent.click(within(nav).getByRole("button", { name: "Settings" }));

    const warning = await screen.findByText(/Defaults active:/i);
    expect(warning).toBeInTheDocument();
    expect(warning).toHaveTextContent(/Output format/);

    const formatGroup = screen.getByRole("radiogroup", {
      name: "Output format",
    });
    fireEvent.click(within(formatGroup).getByRole("radio", { name: "Opus" }));
    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith(
        "set_settings",
        { patch: { outputFormat: "opus" } },
        undefined,
      );
    });
    expect(await screen.findByText("Saved")).toBeInTheDocument();
    expect(screen.queryByText(/Defaults active:/i)).not.toBeInTheDocument();

    fireEvent.change(screen.getByLabelText("Default output folder"), {
      target: { value: "D:\\Music\\Out" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Save folder" }));
    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith(
        "set_settings",
        { patch: { outputFolder: "D:\\Music\\Out" } },
        undefined,
      );
    });
    expect(
      invokeMock.mock.calls.filter(([cmd]) => cmd === "validate_output_folder"),
    ).toHaveLength(0);
  });

  it("does not flash Restore before get_app_state resolves", async () => {
    let resolveAppState!: (value: unknown) => void;
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") {
        return new Promise((resolve) => {
          resolveAppState = resolve;
        });
      }
      if (command === "list_jobs" || command === "list_triage_items") {
        return Promise.resolve([]);
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });

    render(<App setupClient={makeSetupClient({ completedSteps: ["caveat"], benchmark: null })} />);
    expect(screen.queryByRole("heading", { level: 1, name: "Restore" })).not.toBeInTheDocument();

    resolveAppState(readyState);
    expect(
      await screen.findByRole("heading", { level: 1, name: "Where to save" }),
    ).toBeInTheDocument();
  });

  it("shows nothing before 1 s and a polite Loading status after 1 s while get_app_state is pending", async () => {
    vi.useFakeTimers();
    try {
      let resolveAppState!: (value: unknown) => void;
      invokeMock.mockImplementation((command: string) => {
        if (command === "get_app_state") {
          return new Promise((resolve) => {
            resolveAppState = resolve;
          });
        }
        if (command === "list_jobs" || command === "list_triage_items") {
          return Promise.resolve([]);
        }
        return Promise.reject(new Error(`Unexpected command: ${command}`));
      });

      render(<App setupClient={makeSetupClient(doneSetup)} />);
      expect(screen.queryByText("Loading")).not.toBeInTheDocument();
      expect(screen.queryByRole("heading", { level: 1, name: "Restore" })).not.toBeInTheDocument();

      act(() => {
        vi.advanceTimersByTime(999);
      });
      expect(screen.queryByText("Loading")).not.toBeInTheDocument();

      act(() => {
        vi.advanceTimersByTime(1);
      });
      const status = screen.getByRole("status");
      expect(status).toHaveAttribute("aria-live", "polite");
      expect(status).toHaveTextContent("Loading");

      await act(async () => {
        resolveAppState(readyState);
        await Promise.resolve();
      });
      vi.useRealTimers();

      expect(
        await screen.findByRole("heading", { level: 1, name: "Restore" }),
      ).toBeInTheDocument();
      expect(screen.queryByText("Loading")).not.toBeInTheDocument();
    } finally {
      vi.useRealTimers();
    }
  });

  it("shows jobsError once on every route across the app", async () => {
    const routes: Array<{ hash: string; heading: string }> = [
      { hash: "#/restore", heading: "Restore" },
      { hash: "#/queue", heading: "Queue" },
      { hash: "#/history", heading: "History" },
      { hash: "#/settings", heading: "Settings" },
      { hash: "#/about", heading: "About" },
      { hash: "#/nvidia-setup", heading: "NVIDIA GPU setup" },
    ];
    for (const { hash, heading } of routes) {
      cleanup();
      window.location.hash = hash;
      invokeMock.mockImplementation((command: string) => {
        if (command === "get_app_state") return Promise.resolve(readyState);
        if (command === "list_jobs") {
          return Promise.reject({
            code: "store_error",
            message: "Melomae could not read the queue. Try again.",
            detail: "jobs locked",
          });
        }
        if (command === "list_triage_items") return Promise.resolve([]);
        return Promise.reject(new Error(`Unexpected command: ${command}`));
      });
      render(<App setupClient={makeSetupClient(doneSetup)} />);
      expect(
        await screen.findByRole("heading", { level: 1, name: heading }),
      ).toBeInTheDocument();
      const alerts = await screen.findAllByRole("alert");
      expect(
        alerts.filter((el) =>
          el.textContent?.includes("Melomae could not read the queue. Try again."),
        ),
        `jobsError count on ${hash}`,
      ).toHaveLength(1);
    }
  });

  it("shows triageError once on Restore and Queue, and zero times on other routes", async () => {
    const routes: Array<{ hash: string; heading: string; expected: number }> = [
      { hash: "#/restore", heading: "Restore", expected: 1 },
      { hash: "#/queue", heading: "Queue", expected: 1 },
      { hash: "#/history", heading: "History", expected: 0 },
      { hash: "#/settings", heading: "Settings", expected: 0 },
      { hash: "#/about", heading: "About", expected: 0 },
      { hash: "#/nvidia-setup", heading: "NVIDIA GPU setup", expected: 0 },
    ];
    for (const { hash, heading, expected } of routes) {
      cleanup();
      window.location.hash = hash;
      invokeMock.mockImplementation((command: string) => {
        if (command === "get_app_state") return Promise.resolve(readyState);
        if (command === "list_jobs") return Promise.resolve([]);
        if (command === "list_triage_items") {
          return Promise.reject({
            code: "store_error",
            message: "Melomae could not read the scanned files. Try again.",
            detail: "triage locked",
          });
        }
        return Promise.reject(new Error(`Unexpected command: ${command}`));
      });
      render(<App setupClient={makeSetupClient(doneSetup)} />);
      expect(
        await screen.findByRole("heading", { level: 1, name: heading }),
      ).toBeInTheDocument();
      await waitFor(() => {
        const matches = screen
          .queryAllByRole("alert")
          .filter((el) =>
            el.textContent?.includes(
              "Melomae could not read the scanned files. Try again.",
            ),
          );
        expect(matches, `triageError count on ${hash}`).toHaveLength(expected);
      });
    }
  });

  it("shows a failed scan error once on every route across the app", async () => {
    const routes: Array<{ hash: string; heading: string }> = [
      { hash: "#/restore", heading: "Restore" },
      { hash: "#/queue", heading: "Queue" },
      { hash: "#/history", heading: "History" },
      { hash: "#/settings", heading: "Settings" },
      { hash: "#/about", heading: "About" },
      { hash: "#/nvidia-setup", heading: "NVIDIA GPU setup" },
    ];
    for (const { hash, heading } of routes) {
      cleanup();
      createdChannels.length = 0;
      window.location.hash = hash;
      invokeMock.mockImplementation((command: string) => {
        if (command === "get_app_state") {
          return Promise.resolve({
            ...readyState,
            running: [{ kind: "scan", attemptId: 9, lastSeq: 0 }],
          });
        }
        if (command === "attach_scan") return Promise.resolve(9);
        if (command === "list_jobs" || command === "list_triage_items") {
          return Promise.resolve([]);
        }
        return Promise.reject(new Error(`Unexpected command: ${command}`));
      });
      render(<App setupClient={makeSetupClient(doneSetup)} />);
      expect(
        await screen.findByRole("heading", { level: 1, name: heading }),
      ).toBeInTheDocument();
      await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));
      act(() => {
        createdChannels[0].onmessage?.({
          jobId: null,
          runKind: "scan",
          attemptId: 9,
          seq: 1,
          stage: "failed",
          payload: {
            kind: "failed",
            error: {
              code: "scan_failed",
              message: "Melomae could not finish scanning. Try again.",
              detail: "permission denied",
            },
          },
        });
      });
      await waitFor(() => {
        const matches = screen
          .queryAllByRole("alert")
          .filter((el) =>
            el.textContent?.includes(
              "Melomae could not finish scanning. Try again.",
            ),
          );
        expect(matches, `scanError count on ${hash}`).toHaveLength(1);
      });
      if (hash === "#/restore") {
        expect(
          screen.queryByRole("button", { name: "Open Restore" }),
        ).not.toBeInTheDocument();
      } else {
        const openBtn = screen.getByRole("button", { name: "Open Restore" });
        expect(openBtn).toHaveClass("link-btn");
        fireEvent.click(openBtn);
        expect(
          await screen.findByRole("heading", { level: 1, name: "Restore" }),
        ).toBeInTheDocument();
      }
    }
  });

  it("focuses the Restore heading when first-run setup finishes", async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") return Promise.resolve(readyState);
      if (command === "list_jobs" || command === "list_triage_items") {
        return Promise.resolve([]);
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });
    const benchSetup: SetupClient = {
      ...makeSetupClient({
        completedSteps: ["caveat", "outputFolder"],
        benchmark: null,
      }),
      completeSetupStep: vi.fn(async () => doneSetup),
      runBenchmark: vi.fn(async () => ({
        cpuMinutes: 12.0,
        gpuMinutes: 1.0,
        gpuFailed: null,
        measuredAt: "2026-12-31T00:00:00Z",
      })),
    };

    render(<App setupClient={benchSetup} />);
    await screen.findByRole("heading", { level: 1, name: "How fast" });
    await screen.findByText("12.0 min");
    const cont = screen.getByRole("button", { name: "Continue" });
    cont.focus();
    fireEvent.click(cont);

    const restoreHeading = await screen.findByRole("heading", {
      level: 1,
      name: "Restore",
    });
    await waitFor(() => {
      expect(document.activeElement).toBe(restoreHeading);
    });
  });

  it("starts the pressed batch after a format save when the user left Restore and stays on the chosen screen", async () => {
    window.location.hash = "#/restore";
    let resolveSettings!: (value: unknown) => void;
    const settingsPromise = new Promise<unknown>((resolve) => {
      resolveSettings = resolve;
    });
    const stateWithFolder = {
      ...readyState,
      settings: { ...readyState.settings, outputFolder: "D:\\Output" },
    };
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") return Promise.resolve(stateWithFolder);
      if (command === "list_jobs") return Promise.resolve([]);
      if (command === "list_triage_items") {
        return Promise.resolve([
          {
            path: "D:\\Music\\a-restore.mp3",
            scanRoot: "D:\\Music",
            sizeBytes: 4000000,
            modifiedAt: 1700000000,
            container: "mp3",
            codec: "mp3",
            bitrateKbps: 128,
            sampleRateHz: 44100,
            bitDepth: null,
            durationSeconds: 185,
            spectralCutoffHz: 16200,
            verdict: "restore",
            reason: null,
            scannedAt: 1700000100,
          },
        ]);
      }
      if (command === "validate_output_folder") {
        return Promise.resolve({ path: "D:\\Output", ok: true });
      }
      if (command === "set_settings") return settingsPromise;
      if (command === "start_batch") return Promise.resolve({ attemptId: 5 });
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });
    render(<App setupClient={makeSetupClient(doneSetup)} />);
    fireEvent.change(
      await screen.findByRole("combobox", { name: "Output format" }),
      { target: { value: "wav" } },
    );
    fireEvent.click(screen.getByRole("button", { name: "Restore 1" }));
    fireEvent.click(screen.getByRole("button", { name: "Settings" }));
    expect(
      await screen.findByRole("heading", { level: 1, name: "Settings" }),
    ).toBeInTheDocument();

    await act(async () => {
      resolveSettings({
        ...stateWithFolder.settings,
        outputFormat: "wav",
      });
    });

    await waitFor(() => {
      expect(
        invokeMock.mock.calls.filter((call) => call[0] === "start_batch"),
      ).toHaveLength(1);
    });
    expect(
      screen.getByRole("heading", { level: 1, name: "Settings" }),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("heading", { level: 1, name: "Queue" }),
    ).not.toBeInTheDocument();
  });

  it("shows a failed format save once on the chosen screen after the user left Restore", async () => {
    window.location.hash = "#/restore";
    let rejectSettings!: (err: unknown) => void;
    const settingsPromise = new Promise<unknown>((_, reject) => {
      rejectSettings = reject;
    });
    const stateWithFolder = {
      ...readyState,
      settings: { ...readyState.settings, outputFolder: "D:\\Output" },
    };
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") return Promise.resolve(stateWithFolder);
      if (command === "list_jobs") return Promise.resolve([]);
      if (command === "list_triage_items") {
        return Promise.resolve([
          {
            path: "D:\\Music\\a-restore.mp3",
            scanRoot: "D:\\Music",
            sizeBytes: 4000000,
            modifiedAt: 1700000000,
            container: "mp3",
            codec: "mp3",
            bitrateKbps: 128,
            sampleRateHz: 44100,
            bitDepth: null,
            durationSeconds: 185,
            spectralCutoffHz: 16200,
            verdict: "restore",
            reason: null,
            scannedAt: 1700000100,
          },
        ]);
      }
      if (command === "validate_output_folder") {
        return Promise.resolve({ path: "D:\\Output", ok: true });
      }
      if (command === "set_settings") return settingsPromise;
      if (command === "start_batch") return Promise.resolve({ attemptId: 5 });
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });
    render(<App setupClient={makeSetupClient(doneSetup)} />);
    fireEvent.change(
      await screen.findByRole("combobox", { name: "Output format" }),
      { target: { value: "wav" } },
    );
    fireEvent.click(screen.getByRole("button", { name: "Restore 1" }));
    fireEvent.click(screen.getByRole("button", { name: "Settings" }));
    expect(
      await screen.findByRole("heading", { level: 1, name: "Settings" }),
    ).toBeInTheDocument();

    await act(async () => {
      rejectSettings({
        code: "io_error",
        message: "Disk full",
        detail: "ENOSPC",
      });
    });

    await waitFor(() => {
      const matches = screen
        .queryAllByRole("alert")
        .filter((el) => el.textContent?.includes("Disk full"));
      expect(matches).toHaveLength(1);
    });
    expect(
      invokeMock.mock.calls.filter((call) => call[0] === "start_batch"),
    ).toHaveLength(0);

    fireEvent.click(screen.getByRole("button", { name: "Open Restore" }));
    expect(
      await screen.findByRole("heading", { level: 1, name: "Restore" }),
    ).toBeInTheDocument();
    await waitFor(() => {
      const matches = screen
        .queryAllByRole("alert")
        .filter((el) => el.textContent?.includes("Disk full"));
      expect(matches).toHaveLength(1);
    });
  });

  function settingsHarness(triageRows?: unknown[]) {
    const stateWithFolder = {
      ...readyState,
      settings: { ...readyState.settings, outputFolder: "D:\\Output" },
    };
    const settingsCalls: Array<{
      patch: Record<string, unknown>;
      resolve: (value: unknown) => void;
      reject: (err: unknown) => void;
    }> = [];
    invokeMock.mockImplementation((command: string, args?: unknown) => {
      if (command === "get_app_state") return Promise.resolve(stateWithFolder);
      if (command === "list_jobs") return Promise.resolve([]);
      if (command === "list_triage_items") {
        return Promise.resolve(
          triageRows ?? [
            {
              path: "D:\\Music\\a-restore.mp3",
              scanRoot: "D:\\Music",
              sizeBytes: 4000000,
              modifiedAt: 1700000000,
              container: "mp3",
              codec: "mp3",
              bitrateKbps: 128,
              sampleRateHz: 44100,
              bitDepth: null,
              durationSeconds: 185,
              spectralCutoffHz: 16200,
              verdict: "restore",
              reason: null,
              scannedAt: 1700000100,
            },
          ],
        );
      }
      if (command === "validate_output_folder") {
        return Promise.resolve({ path: "D:\\Output", ok: true });
      }
      if (command === "get_output_folder_status") {
        return Promise.resolve({ path: "D:\\Output", ok: true, reason: null, message: "ok" });
      }
      if (command === "set_settings") {
        const patch = (args as { patch?: Record<string, unknown> } | undefined)?.patch ?? {};
        return new Promise<unknown>((resolve, reject) => {
          settingsCalls.push({ patch, resolve, reject });
        });
      }
      if (command === "start_batch") return Promise.resolve({ attemptId: 5 });
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });
    const resolveCall = (index: number) => {
      const call = settingsCalls[index];
      call.resolve({ ...stateWithFolder.settings, ...call.patch });
    };
    const startBatchCalls = () =>
      invokeMock.mock.calls.filter((call) => call[0] === "start_batch").length;
    return { settingsCalls, resolveCall, startBatchCalls };
  }

  it("keeps Starting and Saving after returning to Restore while the pressed start waits", async () => {
    window.location.hash = "#/restore";
    const { settingsCalls, resolveCall, startBatchCalls } = settingsHarness();
    render(<App setupClient={makeSetupClient(doneSetup)} />);
    fireEvent.change(
      await screen.findByRole("combobox", { name: "Output format" }),
      { target: { value: "wav" } },
    );
    fireEvent.click(screen.getByRole("button", { name: "Restore 1" }));
    fireEvent.click(screen.getByRole("button", { name: "Settings" }));
    expect(
      await screen.findByRole("heading", { level: 1, name: "Settings" }),
    ).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Restore" }));
    expect(
      await screen.findByRole("heading", { level: 1, name: "Restore" }),
    ).toBeInTheDocument();

    expect(await screen.findByText("Saving")).toHaveClass("sr-only");
    expect(screen.getByText("Starting")).toBeInTheDocument();
    const startBtn = screen.getByRole("button", { name: "Restore 1" });
    expect(startBtn).toHaveAttribute("aria-disabled", "true");
    expect(startBtn).not.toBeDisabled();
    fireEvent.click(startBtn);
    expect(startBatchCalls()).toBe(0);
    expect(settingsCalls).toHaveLength(1);

    await act(async () => {
      resolveCall(0);
    });
    await waitFor(() => expect(startBatchCalls()).toBe(1));
    expect(
      screen.queryByRole("heading", { level: 1, name: "Queue" }),
    ).not.toBeInTheDocument();
  });

  it("keeps the last chosen format when it changes again after returning to Restore", async () => {
    window.location.hash = "#/restore";
    const { settingsCalls, resolveCall } = settingsHarness();
    render(<App setupClient={makeSetupClient(doneSetup)} />);
    fireEvent.change(
      await screen.findByRole("combobox", { name: "Output format" }),
      { target: { value: "wav" } },
    );
    fireEvent.click(screen.getByRole("button", { name: "Settings" }));
    expect(
      await screen.findByRole("heading", { level: 1, name: "Settings" }),
    ).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Restore" }));
    await screen.findByRole("heading", { level: 1, name: "Restore" });
    fireEvent.change(screen.getByRole("combobox", { name: "Output format" }), {
      target: { value: "opus" },
    });
    expect(settingsCalls).toHaveLength(1);
    expect(screen.getByRole("combobox", { name: "Output format" })).toHaveValue(
      "opus",
    );

    await act(async () => {
      resolveCall(0);
    });
    await waitFor(() => expect(settingsCalls).toHaveLength(2));
    await act(async () => {
      resolveCall(1);
    });
    await waitFor(() => {
      expect(screen.getByRole("combobox", { name: "Output format" })).toHaveValue(
        "opus",
      );
    });
  });

  it("does not let a failed format save block the next save or the pending start", async () => {
    window.location.hash = "#/restore";
    const { settingsCalls, resolveCall, startBatchCalls } = settingsHarness();
    render(<App setupClient={makeSetupClient(doneSetup)} />);
    fireEvent.change(
      await screen.findByRole("combobox", { name: "Output format" }),
      { target: { value: "wav" } },
    );
    fireEvent.click(screen.getByRole("button", { name: "Restore 1" }));
    fireEvent.click(screen.getByRole("button", { name: "Settings" }));
    await screen.findByRole("heading", { level: 1, name: "Settings" });
    fireEvent.click(screen.getByRole("button", { name: "Restore" }));
    await screen.findByRole("heading", { level: 1, name: "Restore" });
    fireEvent.change(screen.getByRole("combobox", { name: "Output format" }), {
      target: { value: "opus" },
    });
    expect(settingsCalls).toHaveLength(1);

    await act(async () => {
      settingsCalls[0].reject({
        code: "io_error",
        message: "Disk full",
        detail: "ENOSPC",
      });
    });
    await waitFor(() => expect(settingsCalls).toHaveLength(2));
    await act(async () => {
      resolveCall(1);
    });
    await waitFor(() => expect(startBatchCalls()).toBe(1));
    expect(screen.getByRole("combobox", { name: "Output format" })).toHaveValue(
      "opus",
    );
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("clears a stale start error when a format save succeeds in Settings", async () => {
    window.location.hash = "#/restore";
    const { settingsCalls, resolveCall } = settingsHarness();
    render(<App setupClient={makeSetupClient(doneSetup)} />);
    fireEvent.change(
      await screen.findByRole("combobox", { name: "Output format" }),
      { target: { value: "wav" } },
    );
    fireEvent.click(screen.getByRole("button", { name: "Restore 1" }));
    fireEvent.click(screen.getByRole("button", { name: "Settings" }));
    await screen.findByRole("heading", { level: 1, name: "Settings" });

    await act(async () => {
      settingsCalls[0].reject({
        code: "io_error",
        message: "Disk full",
        detail: "ENOSPC",
      });
    });
    await waitFor(() => {
      const matches = screen
        .queryAllByRole("alert")
        .filter((el) => el.textContent?.includes("Disk full"));
      expect(matches).toHaveLength(1);
    });

    fireEvent.click(screen.getByRole("radio", { name: "WAV" }));
    await waitFor(() => expect(settingsCalls).toHaveLength(2));
    await act(async () => {
      resolveCall(1);
    });
    await waitFor(() => {
      const matches = screen
        .queryAllByRole("alert")
        .filter((el) => el.textContent?.includes("Disk full"));
      expect(matches).toHaveLength(0);
    });
  });

  it("does not let a stuck folder save hold back a format save or a start from Restore", async () => {
    window.location.hash = "#/restore";
    const { settingsCalls, resolveCall, startBatchCalls } = settingsHarness();
    render(<App setupClient={makeSetupClient(doneSetup)} />);
    const nav = await screen.findByRole("navigation", { name: "Primary" });

    fireEvent.click(within(nav).getByRole("button", { name: "Settings" }));
    await screen.findByRole("heading", { level: 1, name: "Settings" });
    fireEvent.change(screen.getByLabelText("Default output folder"), {
      target: { value: "D:\\Dead\\Out" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Save folder" }));
    await waitFor(() => expect(settingsCalls).toHaveLength(1));
    expect(settingsCalls[0].patch).toEqual({ outputFolder: "D:\\Dead\\Out" });

    fireEvent.click(within(nav).getByRole("button", { name: "Restore" }));
    await screen.findByRole("heading", { level: 1, name: "Restore" });
    fireEvent.change(screen.getByRole("combobox", { name: "Output format" }), {
      target: { value: "wav" },
    });
    await waitFor(() => expect(settingsCalls).toHaveLength(2));
    expect(settingsCalls[1].patch).toEqual({ outputFormat: "wav" });

    fireEvent.click(screen.getByRole("button", { name: "Restore 1" }));
    expect(startBatchCalls()).toBe(0);
    await act(async () => {
      resolveCall(1);
    });
    await waitFor(() => expect(startBatchCalls()).toBe(1));
    expect(
      await screen.findByRole("heading", { level: 1, name: "Queue" }),
    ).toBeInTheDocument();

    // The older folder answer still carries the old format; it must not replace the newer choice.
    await act(async () => {
      resolveCall(0);
    });
    fireEvent.click(within(nav).getByRole("button", { name: "Settings" }));
    await screen.findByRole("heading", { level: 1, name: "Settings" });
    expect(screen.getByRole("radio", { name: "WAV" })).toHaveAttribute(
      "aria-checked",
      "true",
    );
    expect(screen.getByLabelText("Default output folder")).toHaveValue(
      "D:\\Dead\\Out",
    );
  });

  it("shows WAV and equal loudness off when overlapping Settings saves answer B then stale A", async () => {
    window.location.hash = "#/settings";
    const { settingsCalls, resolveCall } = settingsHarness();
    render(<App setupClient={makeSetupClient(doneSetup)} />);
    await screen.findByRole("heading", { level: 1, name: "Settings" });

    // Save A (format WAV) and save B (equal loudness off) overlap.
    fireEvent.click(screen.getByRole("radio", { name: "WAV" }));
    await waitFor(() => expect(settingsCalls).toHaveLength(1));
    fireEvent.click(
      screen.getByRole("switch", { name: "Equal loudness when comparing" }),
    );
    await waitFor(() => expect(settingsCalls).toHaveLength(2));
    expect(settingsCalls[0].patch).toEqual({ outputFormat: "wav" });
    expect(settingsCalls[1].patch).toEqual({ volumeMatching: false });

    // B answers first with the old format.
    await act(async () => {
      resolveCall(1);
    });
    await waitFor(() =>
      expect(
        screen.getByRole("switch", { name: "Equal loudness when comparing" }),
      ).not.toBeChecked(),
    );

    // A answers later with the OLD value of B (volume matching on).
    await act(async () => {
      resolveCall(0);
    });
    await waitFor(() =>
      expect(screen.getByRole("radio", { name: "WAV" })).toHaveAttribute(
        "aria-checked",
        "true",
      ),
    );
    expect(
      screen.getByRole("switch", { name: "Equal loudness when comparing" }),
    ).not.toBeChecked();
  });

  it("shows WAV and equal loudness off when overlapping Settings saves answer A then stale B", async () => {
    window.location.hash = "#/settings";
    const { settingsCalls, resolveCall } = settingsHarness();
    render(<App setupClient={makeSetupClient(doneSetup)} />);
    await screen.findByRole("heading", { level: 1, name: "Settings" });

    fireEvent.click(screen.getByRole("radio", { name: "WAV" }));
    await waitFor(() => expect(settingsCalls).toHaveLength(1));
    fireEvent.click(
      screen.getByRole("switch", { name: "Equal loudness when comparing" }),
    );
    await waitFor(() => expect(settingsCalls).toHaveLength(2));

    // A answers first with the old equal loudness value.
    await act(async () => {
      resolveCall(0);
    });
    await waitFor(() =>
      expect(screen.getByRole("radio", { name: "WAV" })).toHaveAttribute(
        "aria-checked",
        "true",
      ),
    );

    // B answers later with the OLD format (FLAC).
    await act(async () => {
      resolveCall(1);
    });
    await waitFor(() =>
      expect(
        screen.getByRole("switch", { name: "Equal loudness when comparing" }),
      ).not.toBeChecked(),
    );
    expect(screen.getByRole("radio", { name: "WAV" })).toHaveAttribute(
      "aria-checked",
      "true",
    );
  });

  it("keeps equal loudness off when save A fails after save B passed", async () => {
    window.location.hash = "#/settings";
    const { settingsCalls, resolveCall } = settingsHarness();
    render(<App setupClient={makeSetupClient(doneSetup)} />);
    await screen.findByRole("heading", { level: 1, name: "Settings" });

    fireEvent.click(screen.getByRole("radio", { name: "WAV" }));
    await waitFor(() => expect(settingsCalls).toHaveLength(1));
    fireEvent.click(
      screen.getByRole("switch", { name: "Equal loudness when comparing" }),
    );
    await waitFor(() => expect(settingsCalls).toHaveLength(2));

    // B passes first.
    await act(async () => {
      resolveCall(1);
    });
    await waitFor(() =>
      expect(
        screen.getByRole("switch", { name: "Equal loudness when comparing" }),
      ).not.toBeChecked(),
    );

    // A fails later.
    await act(async () => {
      settingsCalls[0].reject({
        code: "io_error",
        message: "Disk full",
        detail: "ENOSPC",
      });
    });
    await waitFor(() => {
      const matches = screen
        .queryAllByRole("alert")
        .filter((el) => el.textContent?.includes("Disk full"));
      expect(matches.length).toBeGreaterThanOrEqual(1);
    });
    expect(
      screen.getByRole("switch", { name: "Equal loudness when comparing" }),
    ).not.toBeChecked();
    expect(screen.getByRole("radio", { name: "FLAC" })).toHaveAttribute(
      "aria-checked",
      "true",
    );
  });

  it("shows a start refused for the output folder once on Queue after leaving Restore, with Open Restore", async () => {
    window.location.hash = "#/restore";
    const folderMsg =
      "The output folder D:\\Output does not exist. Create the folder, or pick an existing folder.";
    const { settingsCalls, resolveCall } = settingsHarness();
    const baseImpl = invokeMock.getMockImplementation()!;
    invokeMock.mockImplementation((command: string, args?: unknown) => {
      if (command === "start_batch") {
        return Promise.reject({
          code: "output_folder_invalid",
          message: folderMsg,
          detail: "",
        });
      }
      return baseImpl(command, args);
    });
    render(<App setupClient={makeSetupClient(doneSetup)} />);
    fireEvent.change(
      await screen.findByRole("combobox", { name: "Output format" }),
      { target: { value: "wav" } },
    );
    fireEvent.click(screen.getByRole("button", { name: "Restore 1" }));
    fireEvent.click(screen.getByRole("button", { name: "Queue" }));
    await screen.findByRole("heading", { level: 1, name: "Queue" });

    await act(async () => {
      resolveCall(0);
    });
    await waitFor(() => {
      const matches = screen
        .queryAllByRole("alert")
        .filter((el) => el.textContent?.includes(folderMsg));
      expect(matches).toHaveLength(1);
    });
    expect(settingsCalls).toHaveLength(1);
    fireEvent.click(screen.getByRole("button", { name: "Open Restore" }));
    expect(
      await screen.findByRole("heading", { level: 1, name: "Restore" }),
    ).toBeInTheDocument();
    await waitFor(() => {
      const matches = screen
        .queryAllByRole("alert")
        .filter((el) => el.textContent?.includes(folderMsg));
      expect(matches).toHaveLength(1);
    });
  });

  it("shows the pressed selection and locks rows while the start waits after returning to Restore", async () => {
    window.location.hash = "#/restore";
    const triageRow = (path: string) => ({
      path,
      scanRoot: "D:\\Music",
      sizeBytes: 4000000,
      modifiedAt: 1700000000,
      container: "mp3",
      codec: "mp3",
      bitrateKbps: 128,
      sampleRateHz: 44100,
      bitDepth: null,
      durationSeconds: 185,
      spectralCutoffHz: 16200,
      verdict: "restore",
      reason: null,
      scannedAt: 1700000100,
    });
    const { settingsCalls, resolveCall } = settingsHarness([
      triageRow("D:\\Music\\song-1.mp3"),
      triageRow("D:\\Music\\song-2.mp3"),
    ]);
    const originalClientHeight = Object.getOwnPropertyDescriptor(
      HTMLElement.prototype,
      "clientHeight",
    );
    const originalClientWidth = Object.getOwnPropertyDescriptor(
      HTMLElement.prototype,
      "clientWidth",
    );
    Object.defineProperty(HTMLElement.prototype, "clientHeight", {
      configurable: true,
      get(this: HTMLElement) {
        return this.classList.contains("restore-grid-viewport") ? 460 : 0;
      },
    });
    Object.defineProperty(HTMLElement.prototype, "clientWidth", {
      configurable: true,
      get(this: HTMLElement) {
        return this.classList.contains("restore-grid-viewport") ? 800 : 0;
      },
    });
    try {
      render(<App setupClient={makeSetupClient(doneSetup)} />);
      await screen.findByRole("heading", { level: 1, name: "Restore" });
      fireEvent.click(
        await screen.findByRole("checkbox", { name: "Select song-2.mp3" }),
      );
      expect(screen.getByRole("button", { name: "Restore 1" })).toBeEnabled();

      fireEvent.change(
        screen.getByRole("combobox", { name: "Output format" }),
        { target: { value: "wav" } },
      );
      fireEvent.click(screen.getByRole("button", { name: "Restore 1" }));
      await waitFor(() => expect(settingsCalls).toHaveLength(1));

      const nav = screen.getByRole("navigation", { name: "Primary" });
      fireEvent.click(within(nav).getByRole("button", { name: "Settings" }));
      await screen.findByRole("heading", { level: 1, name: "Settings" });
      fireEvent.click(within(nav).getByRole("button", { name: "Restore" }));
      await screen.findByRole("heading", { level: 1, name: "Restore" });
      expect(await screen.findByText("Starting")).toBeInTheDocument();

      const box1 = screen.getByRole("checkbox", { name: "Select song-1.mp3" });
      const box2 = screen.getByRole("checkbox", { name: "Select song-2.mp3" });
      expect(box1).toBeChecked();
      expect(box2).not.toBeChecked();
      expect(box1).toBeDisabled();
      expect(box2).toBeDisabled();
      expect(
        screen.getByRole("button", { name: "Restore 1" }),
      ).toHaveAttribute("aria-disabled", "true");
      expect(
        document.querySelector(".restore-selection-count"),
      ).toHaveTextContent("1 of 2");

      // Rows and the header checkbox cannot change the selection while Starting.
      fireEvent.click(box2);
      fireEvent.click(box2.closest("[role='row']") as HTMLElement);
      fireEvent.click(
        screen.getByRole("checkbox", { name: "Select visible files" }),
      );
      expect(box1).toBeChecked();
      expect(box2).not.toBeChecked();
      expect(
        document.querySelector(".restore-selection-count"),
      ).toHaveTextContent("1 of 2");

      await act(async () => {
        resolveCall(0);
      });
      await waitFor(() => {
        const starts = invokeMock.mock.calls.filter(
          (call) => call[0] === "start_batch",
        );
        expect(starts).toHaveLength(1);
        const items = (starts[0][1] as { items: Array<{ inputPath: string }> })
          .items;
        expect(items.map((item) => item.inputPath)).toEqual([
          "D:\\Music\\song-1.mp3",
        ]);
      });
    } finally {
      if (originalClientHeight) {
        Object.defineProperty(
          HTMLElement.prototype,
          "clientHeight",
          originalClientHeight,
        );
      }
      if (originalClientWidth) {
        Object.defineProperty(
          HTMLElement.prototype,
          "clientWidth",
          originalClientWidth,
        );
      }
    }
  });

  it("clears a stale format error when a format save succeeds in Settings", async () => {
    window.location.hash = "#/restore";
    const { settingsCalls, resolveCall } = settingsHarness();
    render(<App setupClient={makeSetupClient(doneSetup)} />);
    fireEvent.change(
      await screen.findByRole("combobox", { name: "Output format" }),
      { target: { value: "wav" } },
    );
    await waitFor(() => expect(settingsCalls).toHaveLength(1));
    await act(async () => {
      settingsCalls[0].reject({
        code: "io_error",
        message: "Disk full",
        detail: "ENOSPC",
      });
    });
    const alertCount = () =>
      screen
        .queryAllByRole("alert")
        .filter((el) => el.textContent?.includes("Disk full")).length;
    await waitFor(() => expect(alertCount()).toBe(1));

    fireEvent.click(screen.getByRole("button", { name: "Settings" }));
    await screen.findByRole("heading", { level: 1, name: "Settings" });
    await waitFor(() => expect(alertCount()).toBe(1));
    fireEvent.click(screen.getByRole("radio", { name: "WAV" }));
    await waitFor(() => expect(settingsCalls).toHaveLength(2));
    await act(async () => {
      resolveCall(1);
    });
    await waitFor(() => expect(alertCount()).toBe(0));
  });

  it("keeps a newer saved setting when a state reload from a finished batch resolves later", async () => {
    window.location.hash = "#/settings";
    const stateWithFolder = {
      ...readyState,
      running: [{ kind: "batch", attemptId: 1, lastSeq: 0 }],
      settings: { ...readyState.settings, outputFolder: "D:\\Output" },
    };
    const settingsCalls: Array<{
      patch: Record<string, unknown>;
      resolve: (value: unknown) => void;
    }> = [];
    let stateCalls = 0;
    let resolveReload!: (value: unknown) => void;
    invokeMock.mockImplementation((command: string, args?: unknown) => {
      if (command === "get_app_state") {
        stateCalls++;
        if (stateCalls === 1) return Promise.resolve(stateWithFolder);
        return new Promise((resolve) => {
          resolveReload = resolve;
        });
      }
      if (command === "list_jobs") return Promise.resolve([]);
      if (command === "list_triage_items") {
        return Promise.resolve([
          {
            path: "D:\\Music\\a-restore.mp3",
            scanRoot: "D:\\Music",
            sizeBytes: 4000000,
            modifiedAt: 1700000000,
            container: "mp3",
            codec: "mp3",
            bitrateKbps: 128,
            sampleRateHz: 44100,
            bitDepth: null,
            durationSeconds: 185,
            spectralCutoffHz: 16200,
            verdict: "restore",
            reason: null,
            scannedAt: 1700000100,
          },
        ]);
      }
      if (command === "attach_batch") return Promise.resolve(1);
      if (command === "get_output_folder_status") {
        return Promise.resolve({
          path: "D:\\Output",
          ok: true,
          reason: null,
          message: "ok",
        });
      }
      if (command === "set_settings") {
        const patch =
          (args as { patch?: Record<string, unknown> } | undefined)?.patch ?? {};
        return new Promise<unknown>((resolve) => {
          settingsCalls.push({ patch, resolve });
        });
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });
    render(<App setupClient={makeSetupClient(doneSetup)} />);
    await screen.findByRole("heading", { level: 1, name: "Settings" });
    await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));

    fireEvent.click(screen.getByRole("radio", { name: "Opus" }));
    await waitFor(() => expect(settingsCalls).toHaveLength(1));
    expect(settingsCalls[0].patch).toEqual({ outputFormat: "opus" });

    // A running batch finishes and starts a deferred state reload.
    act(() => {
      createdChannels[0].onmessage?.({
        jobId: null,
        runKind: "batch",
        attemptId: 1,
        seq: 2,
        stage: "finished",
        payload: {
          kind: "batchFinished",
          report: { outcomes: [], storeFailure: null },
        },
      });
    });
    await waitFor(() => expect(stateCalls).toBe(2));

    // The save lands before the reload.
    await act(async () => {
      settingsCalls[0].resolve({ ...stateWithFolder.settings, outputFormat: "opus" });
    });
    await waitFor(() =>
      expect(screen.getByRole("radio", { name: "Opus" })).toHaveAttribute(
        "aria-checked",
        "true",
      ),
    );

    // The older reload snapshot still carries FLAC and must not replace Opus.
    await act(async () => {
      resolveReload({
        ...stateWithFolder,
        running: [],
      });
    });
    expect(screen.getByRole("radio", { name: "Opus" })).toHaveAttribute(
      "aria-checked",
      "true",
    );

    fireEvent.click(screen.getByRole("button", { name: "Restore" }));
    await screen.findByRole("heading", { level: 1, name: "Restore" });
    expect(screen.getByRole("combobox", { name: "Output format" })).toHaveValue(
      "opus",
    );
  });

  it("shows a setup refresh error in the shell after setup has loaded", async () => {
    window.location.hash = "#/queue";
    let setupCalls = 0;
    const pendingJobs = [
      {
        id: 1,
        inputPath: "D:\\Music\\a.mp3",
        restoreEnabled: true,
        state: "queued",
        createdAt: 1,
      },
    ];
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") {
        return Promise.resolve({ ...readyState, pendingJobs });
      }
      if (command === "get_setup") {
        setupCalls++;
        if (setupCalls === 1) {
          return Promise.resolve({
            completedSteps: ["caveat", "outputFolder", "benchmark"],
            benchmark: null,
          });
        }
        return Promise.reject({
          code: "store_error",
          message: "Melomae could not read setup progress. Try again.",
          detail: "setup busy",
        });
      }
      if (command === "list_jobs") return Promise.resolve(pendingJobs);
      if (command === "list_triage_items") return Promise.resolve([]);
      if (command === "resume_batch") return Promise.resolve({ attemptId: 9 });
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });
    render(<App />);
    const continueBtn = await screen.findByRole("button", { name: "Continue" });
    fireEvent.click(continueBtn);
    await waitFor(() => {
      const matches = screen
        .queryAllByRole("alert")
        .filter((el) =>
          el.textContent?.includes(
            "Melomae could not read setup progress. Try again.",
          ),
        );
      expect(matches).toHaveLength(1);
    });
  });
});
