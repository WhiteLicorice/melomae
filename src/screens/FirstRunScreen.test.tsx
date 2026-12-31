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

import type {
  BenchmarkStage,
  BenchmarkView,
  SetupCommandError,
  SetupStep,
  SetupView,
} from "../bridge/setupClient";
import { FirstRunScreen } from "./FirstRunScreen";

const mockOpenDialog = vi.hoisted(() => vi.fn());

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: (...args: unknown[]) => mockOpenDialog(...args),
}));

function makeProps(overrides: Partial<Parameters<typeof FirstRunScreen>[0]> = {}) {
  let completed: SetupStep[] = [];
  const completeStep = vi.fn(async (step: SetupStep): Promise<SetupView> => {
    if (!completed.includes(step)) {
      completed = [...completed, step];
    }
    return { completedSteps: completed, benchmark: null };
  });
  const validateOutputFolder = vi.fn(async (path: string) => ({
    path,
    ok: true,
  }));
  const saveOutputFolder = vi.fn(async () => {});
  const runBenchmark = vi.fn(
    async (onStage: (stage: BenchmarkStage) => void): Promise<BenchmarkView> => {
      onStage("opening");
      return {
        cpuMinutes: 12.0,
        gpuMinutes: 1.0,
        gpuFailed: null,
        measuredAt: "2026-12-31T00:00:00Z",
      };
    },
  );
  const cancelBenchmark = vi.fn(async () => {});
  const onFinished = vi.fn();

  return {
    initialStep: "caveat" as SetupStep,
    initialOutputFolder: "",
    initialBenchmark: null,
    completeStep,
    validateOutputFolder,
    saveOutputFolder,
    runBenchmark,
    cancelBenchmark,
    onFinished,
    ...overrides,
  };
}

describe("FirstRunScreen", () => {
  // The paths in these tests are Windows paths, so the tests pass on each system.
  beforeEach(() => {
    vi.spyOn(window.navigator, "platform", "get").mockReturnValue("Win32");
  });

  afterEach(() => {
    cleanup();
    vi.useRealTimers();
    mockOpenDialog.mockReset();
    window.localStorage.clear();
  });

  it("renders step 1 caveat with spectrum picture, Original and Generated labels, and no Skip button", async () => {
    const props = makeProps();
    render(<FirstRunScreen {...props} />);

    const heading = screen.getByRole("heading", { level: 1, name: "What it does" });
    expect(heading).toBeInTheDocument();
    expect(heading).toHaveAttribute("tabindex", "-1");

    const img = screen.getByRole("img", { name: /spectrum/i });
    expect(img).toBeInTheDocument();
    expect(screen.getAllByText("Original").length).toBeGreaterThanOrEqual(1);
    expect(screen.getByText("Generated")).toBeInTheDocument();

    expect(screen.getByText(/plausible high frequencies/i)).toBeInTheDocument();
    expect(screen.getByText(/does not restore lost original data/i)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /skip/i })).not.toBeInTheDocument();
    expect(screen.queryByRole("navigation", { name: "Primary" })).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Continue" }));
    await waitFor(() => {
      expect(props.completeStep).toHaveBeenCalledWith("caveat");
      expect(screen.getByRole("heading", { level: 1, name: "Where to save" })).toBeInTheDocument();
    });
  });

  it("validates output folder on step 2, updates the folder tree preview, and blocks invalid paths", async () => {
    const validateOutputFolder = vi
      .fn()
      .mockRejectedValueOnce({
        code: "output_folder_unusable",
        message: "Melomae cannot write to this folder. Choose another folder.",
        detail: "Permission denied (os error 5)",
      } satisfies SetupCommandError)
      .mockResolvedValueOnce({ path: "D:\\Restored", ok: true });

    const props = makeProps({
      initialStep: "outputFolder",
      validateOutputFolder,
    });
    render(<FirstRunScreen {...props} />);

    expect(screen.getByRole("heading", { level: 1, name: "Where to save" })).toBeInTheDocument();
    expect(screen.getByText("Music\\Artist\\Song.mp3")).toBeInTheDocument();
    expect(screen.getByText("Output\\Artist\\Song.flac")).toBeInTheDocument();

    const input = screen.getByLabelText("Output folder");
    fireEvent.change(input, { target: { value: "C:\\ReadOnly" } });
    fireEvent.click(screen.getByRole("button", { name: "Continue" }));

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Melomae cannot write to this folder. Choose another folder.",
    );
    expect(screen.getByText("Permission denied (os error 5)")).toBeInTheDocument();
    expect(props.completeStep).not.toHaveBeenCalled();
    expect(screen.getByRole("heading", { level: 1, name: "Where to save" })).toBeInTheDocument();

    fireEvent.change(input, { target: { value: "D:\\Restored" } });
    expect(screen.getByText("Restored\\Artist\\Song.flac")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Continue" }));
    await waitFor(() => {
      expect(props.validateOutputFolder).toHaveBeenCalledWith("D:\\Restored");
      expect(props.saveOutputFolder).toHaveBeenCalledWith("D:\\Restored");
      expect(props.completeStep).toHaveBeenCalledWith("outputFolder");
      expect(screen.getByRole("heading", { level: 1, name: "How fast" })).toBeInTheDocument();
    });
  });

  it("uses the separator of this system in the first-run path preview", async () => {
    const platformSpy = vi
      .spyOn(window.navigator, "platform", "get")
      .mockReturnValue("Linux x86_64");
    try {
      const props = makeProps({
        initialStep: "outputFolder",
        initialOutputFolder: "/Music/Restored",
      });
      render(<FirstRunScreen {...props} />);
      expect(screen.getByText("Music/Artist/Song.mp3")).toBeInTheDocument();
      expect(screen.getByText("Restored/Artist/Song.flac")).toBeInTheDocument();
      expect(screen.getByLabelText("Output folder")).toHaveAttribute(
        "placeholder",
        "/Music/Output",
      );
    } finally {
      platformSpy.mockRestore();
    }
  });

  it("shows an empty-folder error when Continue is pressed with blank path", async () => {
    const props = makeProps({ initialStep: "outputFolder", initialOutputFolder: "" });
    render(<FirstRunScreen {...props} />);

    fireEvent.click(screen.getByRole("button", { name: "Continue" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(/choose an output folder/i);
    expect(props.validateOutputFolder).not.toHaveBeenCalled();
  });

  it("picks an output folder with Browse and leaves the field unchanged when cancelled", async () => {
    const props = makeProps({
      initialStep: "outputFolder",
      initialOutputFolder: "D:\\Music\\Initial",
    });
    render(<FirstRunScreen {...props} />);

    const input = screen.getByLabelText("Output folder");
    mockOpenDialog.mockResolvedValueOnce(null);
    fireEvent.click(screen.getByRole("button", { name: "Browse" }));
    await waitFor(() => {
      expect(mockOpenDialog).toHaveBeenCalledWith({
        directory: true,
        multiple: false,
        defaultPath: "D:\\Music\\Initial",
      });
    });
    expect(input).toHaveValue("D:\\Music\\Initial");

    mockOpenDialog.mockResolvedValueOnce("E:\\Restored");
    fireEvent.click(screen.getByRole("button", { name: "Browse" }));
    await waitFor(() => {
      expect(input).toHaveValue("E:\\Restored");
    });
    expect(screen.getByText("Restored\\Artist\\Song.flac")).toBeInTheDocument();
    expect(props.saveOutputFolder).not.toHaveBeenCalled();
  });

  it("treats a typed ok: false response from validateOutputFolder as a failure and never calls saveOutputFolder", async () => {
    const bridgeMsg =
      "Melomae cannot write in the output folder C:\\ReadOnly. Pick a folder Melomae can write to, or fix the folder permissions.";
    const validateOutputFolder = vi.fn(async () => ({
      path: "C:\\ReadOnly",
      ok: false,
      reason: "no_write_access" as const,
      message: bridgeMsg,
    }));
    const props = makeProps({
      initialStep: "outputFolder",
      validateOutputFolder,
    });
    render(<FirstRunScreen {...props} />);

    fireEvent.change(screen.getByLabelText("Output folder"), {
      target: { value: "C:\\ReadOnly" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Continue" }));

    expect(await screen.findByRole("alert")).toHaveTextContent(bridgeMsg);
    expect(screen.queryByText("Details")).not.toBeInTheDocument();
    expect(props.saveOutputFolder).not.toHaveBeenCalled();
    expect(props.completeStep).not.toHaveBeenCalled();
  });

  it("shows stage-only progress bar without false percent, elapsed time, and large CPU/GPU values", async () => {
    vi.useFakeTimers();
    let resolveBench!: (value: BenchmarkView) => void;
    const runBenchmark = vi.fn(
      (onStage: (stage: BenchmarkStage) => void) =>
        new Promise<BenchmarkView>((resolve) => {
          onStage("opening");
          resolveBench = (val) => resolve(val);
        }),
    );

    const props = makeProps({ initialStep: "benchmark", runBenchmark });
    render(<FirstRunScreen {...props} />);

    expect(screen.getByRole("heading", { level: 1, name: "How fast" })).toBeInTheDocument();
    const bar = screen.getByRole("progressbar", { name: "Speed test" });
    expect(bar).not.toHaveAttribute("aria-valuenow");
    expect(bar).toHaveAttribute("aria-valuetext", "Opening model");
    expect(screen.getByText("0 s")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /skip/i })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Continue" })).toBeDisabled();

    act(() => {
      vi.advanceTimersByTime(3000);
    });
    expect(screen.getByText("3 s")).toBeInTheDocument();

    act(() => {
      resolveBench({
        cpuMinutes: 12.0,
        gpuMinutes: 1.0,
        gpuFailed: null,
        measuredAt: "2026-12-31T00:00:00Z",
      });
    });

    vi.useRealTimers();
    expect(await screen.findByText("12.0 min")).toBeInTheDocument();
    expect(screen.getByText("1.0 min")).toBeInTheDocument();
    expect(screen.getByText("4-minute track")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Continue" }));
    await waitFor(() => {
      expect(props.completeStep).toHaveBeenCalledWith("benchmark");
      expect(props.onFinished).toHaveBeenCalledTimes(1);
    });
  });

  it("handles benchmark failures with Retry and Continue and no Skip", async () => {
    const errors: SetupCommandError[] = [
      {
        code: "model_missing",
        message: "The Apollo model file is missing. Put apollo.onnx in the models folder, then retry.",
        detail: "apollo.onnx not found",
      },
      {
        code: "runtime_missing",
        message: "The ONNX Runtime library is missing. Reinstall Melomae, then retry.",
        detail: "onnxruntime.dll not found",
      },
      {
        code: "benchmark_failed",
        message: "The speed test failed. Retry or continue.",
        detail: "runtime error",
      },
      {
        code: "benchmark_running",
        message: "A speed test is already running.",
        detail: "busy",
      },
    ];

    for (const err of errors) {
      cleanup();
      const runBenchmark = vi.fn().mockRejectedValueOnce(err).mockResolvedValueOnce({
        cpuMinutes: 9.5,
        gpuMinutes: null,
        gpuFailed: "GPU could not start. Using CPU.",
        measuredAt: "2026-12-31T00:00:00Z",
      });
      const props = makeProps({ initialStep: "benchmark", runBenchmark });
      render(<FirstRunScreen {...props} />);

      const alert = await screen.findByRole("alert");
      expect(alert).toHaveTextContent(err.message);
      expect(screen.getByText(err.detail)).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: /skip/i })).not.toBeInTheDocument();
      expect(screen.getByRole("button", { name: "Retry" })).toBeEnabled();
      expect(screen.getByRole("button", { name: "Continue" })).toBeEnabled();

      if (err.code === "model_missing") {
        // Verify Continue finishes setup even after a failed benchmark.
        fireEvent.click(screen.getByRole("button", { name: "Continue" }));
        await waitFor(() => {
          expect(props.completeStep).toHaveBeenCalledWith("benchmark");
          expect(props.onFinished).toHaveBeenCalledTimes(1);
        });
      } else if (err.code === "runtime_missing") {
        // Verify Retry succeeds and hides GPU tile while showing gpuFailed status.
        fireEvent.click(screen.getByRole("button", { name: "Retry" }));
        expect(await screen.findByText("9.5 min")).toBeInTheDocument();
        expect(screen.queryByText("GPU")).not.toBeInTheDocument();
        expect(screen.getByText("GPU could not start. Using CPU.")).toBeInTheDocument();
      }
    }
  });

  it("shows the system runtime alert with Microsoft and Try again buttons and retries in place", async () => {
    const missing = {
      code: "system_runtime_missing",
      message: "The Microsoft Visual C++ runtime is missing or too old.",
      detail:
        "Missing Microsoft Visual C++ runtime files: vcruntime140.dll at C:\\Windows\\System32",
    } satisfies SetupCommandError;
    const runBenchmark = vi
      .fn()
      .mockRejectedValueOnce(missing)
      .mockResolvedValueOnce({
        cpuMinutes: 9.5,
        gpuMinutes: null,
        gpuFailed: null,
        measuredAt: "2027-01-01T00:00:00Z",
      } satisfies BenchmarkView);
    const onOpenLink = vi.fn(async () => {});
    const props = makeProps({
      initialStep: "benchmark",
      runBenchmark,
      onOpenLink,
    });
    render(<FirstRunScreen {...props} />);

    expect(await screen.findByTestId("system-runtime-alert")).toBeInTheDocument();
    const announcement = screen.getByRole("alert");
    expect(announcement).toHaveTextContent(
      "The Microsoft Visual C++ runtime is missing or too old.",
    );
    expect(announcement).not.toHaveTextContent(".dll");
    expect(screen.getByText("Details")).toBeInTheDocument();
    expect(screen.getByText(missing.detail)).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Retry" }),
    ).not.toBeInTheDocument();
    const getBtn = screen.getByRole("button", {
      name: "Get it from Microsoft",
    });
    const tryBtn = screen.getByRole("button", { name: "Try again" });
    expect(getBtn).toHaveClass("btn", "btn-primary");
    expect(tryBtn).toHaveClass("btn");
    expect(tryBtn).not.toHaveClass("btn-primary");
    await waitFor(() => expect(document.activeElement).toBe(getBtn));

    fireEvent.click(getBtn);
    await waitFor(() => expect(onOpenLink).toHaveBeenCalledWith("vcRedist"));
    fireEvent.click(tryBtn);
    expect(runBenchmark).toHaveBeenCalledTimes(2);
    expect(await screen.findByText("9.5 min")).toBeInTheDocument();
    expect(
      screen.queryByTestId("system-runtime-alert"),
    ).not.toBeInTheDocument();
  });

  it("moves focus to each step heading and announces the step change once during keyboard flow", async () => {
    let resolveBench!: (value: BenchmarkView) => void;
    const runBenchmark = vi.fn(
      (onStage: (stage: BenchmarkStage) => void) =>
        new Promise<BenchmarkView>((resolve) => {
          onStage("opening");
          resolveBench = resolve;
        }),
    );
    const props = makeProps({ initialOutputFolder: "D:\\Music\\Out", runBenchmark });
    render(<FirstRunScreen {...props} />);

    // Step 1 -> Step 2
    const continue1 = screen.getByRole("button", { name: "Continue" });
    continue1.focus();
    fireEvent.click(continue1);

    const h2 = await screen.findByRole("heading", { level: 1, name: "Where to save" });
    await waitFor(() => {
      expect(document.activeElement).toBe(h2);
    });
    expect(screen.getByRole("status")).toHaveTextContent("Step 2 of 3: Where to save");

    // Back -> Step 1
    fireEvent.click(screen.getByRole("button", { name: "Back" }));
    const h1 = await screen.findByRole("heading", { level: 1, name: "What it does" });
    await waitFor(() => {
      expect(document.activeElement).toBe(h1);
    });
    expect(screen.getByRole("status")).toHaveTextContent("Step 1 of 3: What it does");

    // Step 1 -> Step 2 -> Step 3
    fireEvent.click(screen.getByRole("button", { name: "Continue" }));
    await screen.findByRole("heading", { level: 1, name: "Where to save" });
    fireEvent.click(screen.getByRole("button", { name: "Continue" }));

    const h3 = await screen.findByRole("heading", { level: 1, name: "How fast" });
    expect(h3).toBeInTheDocument();
    const cancelBtn = await screen.findByRole("button", { name: "Cancel" });
    expect(screen.getByRole("status")).toHaveTextContent("Step 3 of 3: How fast");
    await waitFor(() => {
      expect(document.activeElement).toBe(cancelBtn);
    });

    act(() => {
      resolveBench({
        cpuMinutes: 12.0,
        gpuMinutes: 1.0,
        gpuFailed: null,
        measuredAt: "2026-12-31T00:00:00Z",
      });
    });

    const resultHeading = await screen.findByRole("heading", { level: 2, name: "4-minute track" });
    await waitFor(() => {
      expect(document.activeElement).toBe(resultHeading);
    });
    expect(screen.getByRole("status")).toHaveTextContent("Result ready");
    await screen.findByText("12.0 min");
    fireEvent.click(screen.getByRole("button", { name: "Continue" }));
    await waitFor(() => {
      expect(props.onFinished).toHaveBeenCalledTimes(1);
    });
  });

  it("lets the user cancel a running speed test without a red banner and does not auto-start after restart", async () => {
    let rejectBench!: (error: SetupCommandError) => void;
    const runBenchmark = vi.fn(
      () =>
        new Promise<BenchmarkView>((_, reject) => {
          rejectBench = reject;
        }),
    );
    const props = makeProps({ initialStep: "benchmark", runBenchmark });
    const { unmount } = render(<FirstRunScreen {...props} />);

    const cancelBtn = screen.getByRole("button", { name: "Cancel" });
    expect(cancelBtn).toBeEnabled();
    expect(screen.getByRole("button", { name: "Continue" })).toBeDisabled();

    fireEvent.click(cancelBtn);
    expect(props.cancelBenchmark).toHaveBeenCalledTimes(1);

    // Wait for the backend command to finish before Retry appears.
    expect(screen.getByText("Cancelling", { selector: ".status-chip" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Retry" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Continue" })).toBeDisabled();

    act(() => {
      rejectBench({
        code: "cancelled",
        message: "Speed test cancelled.",
        detail: "Cancelled by user.",
      });
    });

    // Shows Retry and Continue with no red alert banner.
    expect(await screen.findByRole("button", { name: "Retry" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Continue" })).toBeEnabled();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    expect(screen.getByRole("status")).toHaveTextContent("Cancelled");
    expect(screen.getAllByText("Cancelled").length).toBeGreaterThanOrEqual(2);

    // Simulate restart after cancel: must not auto-start again.
    unmount();
    const runBenchmarkAfterRestart = vi.fn(
      () =>
        Promise.resolve<BenchmarkView>({
          cpuMinutes: 8.0,
          gpuMinutes: null,
          gpuFailed: null,
          measuredAt: "2026-12-31T00:00:00Z",
        }),
    );
    render(
      <FirstRunScreen
        {...makeProps({
          initialStep: "benchmark",
          runBenchmark: runBenchmarkAfterRestart,
        })}
      />,
    );
    expect(runBenchmarkAfterRestart).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: "Retry" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Continue" })).toBeEnabled();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();

    // Clicking Retry starts it explicitly.
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(runBenchmarkAfterRestart).toHaveBeenCalledTimes(1);
    expect(await screen.findByText("8.0 min")).toBeInTheDocument();
  });

  it("treats a cancelled benchmark rejection as no error", async () => {
    const runBenchmark = vi.fn().mockRejectedValueOnce({
      code: "cancelled",
      message: "Speed test cancelled.",
      detail: "Cancelled by user.",
    } satisfies SetupCommandError);
    const props = makeProps({ initialStep: "benchmark", runBenchmark });
    render(<FirstRunScreen {...props} />);

    expect(await screen.findByRole("button", { name: "Retry" })).toBeEnabled();
    expect(screen.getByRole("status")).toHaveTextContent("Cancelled");
    expect(screen.getAllByText("Cancelled").length).toBeGreaterThanOrEqual(2);
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Continue" })).toBeEnabled();
  });

  it("moves focus to Retry when the speed test ends by Cancel", async () => {
    let rejectBench!: (error: SetupCommandError) => void;
    const runBenchmark = vi.fn(
      () =>
        new Promise<BenchmarkView>((_, reject) => {
          rejectBench = reject;
        }),
    );
    render(<FirstRunScreen {...makeProps({ initialStep: "benchmark", runBenchmark })} />);

    const cancelBtn = screen.getByRole("button", { name: "Cancel" });
    expect(document.activeElement).toBe(cancelBtn);

    fireEvent.click(cancelBtn);
    expect(screen.queryByRole("button", { name: "Retry" })).not.toBeInTheDocument();

    act(() => {
      rejectBench({
        code: "cancelled",
        message: "Speed test cancelled.",
        detail: "Cancelled by user.",
      });
    });

    const retryBtn = await screen.findByRole("button", { name: "Retry" });
    await waitFor(() => {
      expect(document.activeElement).toBe(retryBtn);
    });
  });

  it("does not steal focus to Retry when the Cancelling run ends after focus moved to Back", async () => {
    let rejectBench!: (error: SetupCommandError) => void;
    const runBenchmark = vi.fn(
      () =>
        new Promise<BenchmarkView>((_, reject) => {
          rejectBench = reject;
        }),
    );
    render(<FirstRunScreen {...makeProps({ initialStep: "benchmark", runBenchmark })} />);

    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(screen.getByText("Cancelling", { selector: ".status-chip" })).toBeInTheDocument();

    const backBtn = screen.getByRole("button", { name: "Back" });
    act(() => {
      backBtn.focus();
    });
    expect(document.activeElement).toBe(backBtn);

    act(() => {
      rejectBench({
        code: "cancelled",
        message: "Speed test cancelled.",
        detail: "Cancelled by user.",
      });
    });

    await waitFor(() => {
      expect(screen.getByRole("button", { name: "Retry" })).toBeInTheDocument();
      expect(document.activeElement).toBe(backBtn);
    });
  });

  it("keeps a resolved result when the benchmark finishes after Cancel was pressed", async () => {
    let resolveBench!: (value: BenchmarkView) => void;
    const runBenchmark = vi.fn(
      () =>
        new Promise<BenchmarkView>((resolve) => {
          resolveBench = resolve;
        }),
    );
    render(
      <FirstRunScreen {...makeProps({ initialStep: "benchmark", runBenchmark })} />,
    );

    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(
      screen.getByText("Cancelling", { selector: ".status-chip" }),
    ).toBeInTheDocument();

    await act(async () => {
      resolveBench({
        cpuMinutes: 12.0,
        gpuMinutes: 1.0,
        gpuFailed: null,
        measuredAt: "2026-12-31T00:00:00Z",
      });
    });

    expect(await screen.findByText("12.0 min")).toBeInTheDocument();
    expect(
      screen.queryByText("Cancelled", { selector: ".status-chip" }),
    ).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Continue" })).toBeEnabled();
  });

  it("shows the error when a cancelling run ends with a failure instead of cancelled", async () => {
    let rejectBench!: (error: SetupCommandError) => void;
    const runBenchmark = vi.fn(
      () =>
        new Promise<BenchmarkView>((_, reject) => {
          rejectBench = reject;
        }),
    );
    render(
      <FirstRunScreen {...makeProps({ initialStep: "benchmark", runBenchmark })} />,
    );

    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(
      screen.getByText("Cancelling", { selector: ".status-chip" }),
    ).toBeInTheDocument();

    await act(async () => {
      rejectBench({
        code: "internal",
        message: "Benchmark failed hard. Try again.",
        detail: "boom",
      });
    });

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Benchmark failed hard. Try again.",
    );
    expect(
      screen.queryByText("Cancelled", { selector: ".status-chip" }),
    ).not.toBeInTheDocument();
  });

  it("keeps Cancelling and hides Retry across leaving step 3 and returning until the run ends", async () => {
    let rejectBench!: (error: SetupCommandError) => void;
    const runBenchmark = vi.fn(
      () =>
        new Promise<BenchmarkView>((_, reject) => {
          rejectBench = reject;
        }),
    );
    const props = makeProps({
      initialStep: "benchmark",
      initialOutputFolder: "D:\\Restored",
      runBenchmark,
    });
    render(<FirstRunScreen {...props} />);

    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(screen.getByText("Cancelling", { selector: ".status-chip" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Retry" })).not.toBeInTheDocument();

    // Leave step 3 while cancelling and come back.
    fireEvent.click(screen.getByRole("button", { name: "Back" }));
    expect(await screen.findByRole("heading", { level: 1, name: "Where to save" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Continue" }));
    expect(await screen.findByRole("heading", { level: 1, name: "How fast" })).toBeInTheDocument();

    // Must still show Cancelling, no Retry, and must not start a second benchmark.
    expect(runBenchmark).toHaveBeenCalledTimes(1);
    expect(screen.getByText("Cancelling", { selector: ".status-chip" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Retry" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Continue" })).toBeDisabled();

    // Once the first run settles, Cancelled and Retry appear. Focus stays on the
    // step heading (set by returning via Continue) and is not stolen to Retry.
    act(() => {
      rejectBench({
        code: "cancelled",
        message: "Speed test cancelled.",
        detail: "Cancelled by user.",
      });
    });

    const retryBtn = await screen.findByRole("button", { name: "Retry" });
    expect(retryBtn).toBeEnabled();
    await waitFor(() => {
      expect(document.activeElement).toBe(
        screen.getByRole("heading", { level: 1, name: "How fast" }),
      );
    });
    expect(screen.getByText("Cancelled", { selector: ".status-chip" })).toBeInTheDocument();
  });

  it("moves focus to Retry when the speed test fails", async () => {
    let rejectBench!: (error: SetupCommandError) => void;
    const runBenchmark = vi.fn(
      () =>
        new Promise<BenchmarkView>((_, reject) => {
          rejectBench = reject;
        }),
    );
    render(<FirstRunScreen {...makeProps({ initialStep: "benchmark", runBenchmark })} />);

    expect(document.activeElement).toBe(screen.getByRole("button", { name: "Cancel" }));

    rejectBench({
      code: "internal",
      message: "The speed test failed. Retry or continue.",
      detail: "model crashed",
    });
    const retryBtn = await screen.findByRole("button", { name: "Retry" });
    expect(screen.getByRole("alert")).toHaveTextContent(
      "The speed test failed. Retry or continue.",
    );
    await waitFor(() => {
      expect(document.activeElement).toBe(retryBtn);
    });
  });

  it("announces benchmark stage changes in one polite live region without elapsed ticks and manages focus", async () => {
    vi.useFakeTimers();
    let emitStage!: (stage: BenchmarkStage) => void;
    let resolveBench!: (value: BenchmarkView) => void;
    const runBenchmark = vi.fn(
      (onStage: (stage: BenchmarkStage) => void) =>
        new Promise<BenchmarkView>((resolve) => {
          emitStage = onStage;
          onStage("opening");
          resolveBench = resolve;
        }),
    );

    render(<FirstRunScreen {...makeProps({ initialStep: "benchmark", runBenchmark })} />);

    const cancelBtn = screen.getByRole("button", { name: "Cancel" });
    expect(document.activeElement).toBe(cancelBtn);

    const statusRegions = screen.getAllByRole("status");
    expect(statusRegions).toHaveLength(1);
    const live = statusRegions[0];
    expect(live).toHaveAttribute("aria-live", "polite");
    expect(live).toHaveTextContent("Opening model");

    act(() => {
      emitStage("cpu");
      vi.advanceTimersByTime(3000);
    });
    expect(live).toHaveTextContent("Testing CPU");
    expect(live).not.toHaveTextContent("3 s");

    act(() => {
      emitStage("gpu");
    });
    expect(live).toHaveTextContent("Testing GPU");

    act(() => {
      resolveBench({
        cpuMinutes: 5.0,
        gpuMinutes: 1.0,
        gpuFailed: null,
        measuredAt: "2026-12-31T00:00:00Z",
      });
    });
    vi.useRealTimers();

    const resultHeading = await screen.findByRole("heading", { level: 2, name: "4-minute track" });
    await waitFor(() => {
      expect(document.activeElement).toBe(resultHeading);
    });
    expect(live).toHaveTextContent("Result ready");
  });

  it("resumes on the first incomplete step after restart", () => {
    const props = makeProps({ initialStep: "outputFolder" });
    render(<FirstRunScreen {...props} />);

    expect(screen.getByRole("heading", { level: 1, name: "Where to save" })).toBeInTheDocument();
    const steps = screen.getAllByRole("listitem");
    expect(steps[0]).toHaveAttribute("data-state", "done");
    expect(steps[1]).toHaveAttribute("aria-current", "step");
    expect(steps[2]).toHaveAttribute("data-state", "pending");
  });

  it("ignores a second click on Browse while the dialog is open", async () => {
    let resolveDialog!: (value: string | null) => void;
    mockOpenDialog.mockReset();
    mockOpenDialog.mockImplementationOnce(
      () =>
        new Promise<string | null>((resolve) => {
          resolveDialog = resolve;
        }),
    );

    render(<FirstRunScreen {...makeProps({ initialStep: "outputFolder" })} />);
    const browseBtn = screen.getByRole("button", { name: "Browse" });
    fireEvent.click(browseBtn);
    fireEvent.click(browseBtn);

    expect(mockOpenDialog).toHaveBeenCalledTimes(1);

    resolveDialog("E:\\Picked");
    await waitFor(() => {
      expect(screen.getByLabelText("Output folder")).toHaveValue("E:\\Picked");
    });
  });

  it("does not mark the folder input aria-invalid on completeStep failure or Browse dialog error", async () => {
    const completeStep = vi.fn().mockRejectedValueOnce({
      code: "store_error",
      message: "Melomae could not save setup progress. Try again.",
      detail: "sqlite locked",
    } satisfies SetupCommandError);
    const props = makeProps({
      initialStep: "outputFolder",
      initialOutputFolder: "D:\\Music\\Out",
      completeStep,
    });
    render(<FirstRunScreen {...props} />);

    const input = screen.getByLabelText("Output folder");
    fireEvent.click(screen.getByRole("button", { name: "Continue" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Melomae could not save setup progress. Try again.",
    );
    expect(input).not.toHaveAttribute("aria-invalid");

    mockOpenDialog.mockReset();
    mockOpenDialog.mockRejectedValueOnce(new Error("dialog crashed"));
    fireEvent.click(screen.getByRole("button", { name: "Browse" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Melomae could not open the folder picker. Try again.",
    );
    expect(input).not.toHaveAttribute("aria-invalid");
  });

  it("does not put aria-label on the plain folder preview div", () => {
    const { container } = render(
      <FirstRunScreen {...makeProps({ initialStep: "outputFolder" })} />,
    );
    const preview = container.querySelector(".setup-tree");
    expect(preview).not.toBeNull();
    expect(preview).not.toHaveAttribute("aria-label");
  });

  it("keeps focus when Continue and Cancel turn aria-disabled or replaced while a run waits", async () => {
    let resolveStep!: (value: SetupView) => void;
    const props = makeProps({
      completeStep: vi.fn(
        () => new Promise<SetupView>((resolve) => { resolveStep = resolve; }),
      ),
    });
    render(<FirstRunScreen {...props} />);
    const continueBtn = screen.getByRole("button", { name: "Continue" });
    continueBtn.focus();
    fireEvent.click(continueBtn);
    expect(continueBtn).toHaveAttribute("aria-disabled", "true");
    expect(continueBtn).not.toBeDisabled();
    expect(document.activeElement).toBe(continueBtn);
    await act(async () => {
      resolveStep({ completedSteps: ["caveat"], benchmark: null });
    });

    cleanup();

    let rejectBench!: (error: SetupCommandError) => void;
    const runBenchmark = vi.fn(
      () => new Promise<BenchmarkView>((_, reject) => { rejectBench = reject; }),
    );
    render(<FirstRunScreen {...makeProps({ initialStep: "benchmark", runBenchmark })} />);
    const cancelBtn = screen.getByRole("button", { name: "Cancel" });
    cancelBtn.focus();
    fireEvent.click(cancelBtn);
    const chip = screen.getByText("Cancelling", { selector: ".status-chip" });
    expect(document.activeElement).toBe(chip.closest("[tabindex='-1']"));
    expect(document.activeElement).not.toBe(document.body);
    await act(async () => {
      rejectBench({ code: "cancelled", message: "Speed test cancelled.", detail: "cancelled" });
    });
    await waitFor(() => {
      expect(document.activeElement).toBe(screen.getByRole("button", { name: "Retry" }));
    });
  });
});
