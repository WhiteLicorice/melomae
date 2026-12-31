import { StrictMode } from "react";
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

import App from "../App";
import type {
  AppStateView,
  CompareEvent,
  CompareStateView,
  HistoryRowView,
  JobView,
} from "../bindings";
import type { SetupClient } from "../bridge/setupClient";
import { CompareScreenView } from "./CompareScreen";
import {
  formatSliderValueText,
  formatTimeMs,
  formatVolumeOffset,
} from "./compare/compareModel";

const invokeMock = vi.hoisted(() => vi.fn());
const createdChannels = vi.hoisted(
  () => [] as Array<{ onmessage: ((e: unknown) => void) | null }>,
);

vi.mock("@tauri-apps/api/core", () => ({
  invoke: invokeMock,
  Channel: class {
    onmessage: ((e: unknown) => void) | null = null;
    constructor() {
      createdChannels.push(this);
    }
  },
}));

const completedSetup: SetupClient = {
  getSetup: async () => ({
    completedSteps: ["caveat", "outputFolder", "benchmark"],
    benchmark: null,
  }),
  completeSetupStep: async () => ({
    completedSteps: ["caveat", "outputFolder", "benchmark"],
    benchmark: null,
  }),
  runBenchmark: async () => ({
    cpuMinutes: 12.0,
    gpuMinutes: null,
    gpuFailed: null,
    measuredAt: "2026-12-31T00:00:00Z",
  }),
  cancelBenchmark: async () => {},
  openLink: async () => {},
  openCudaAgreement: async () => {},
  openCudaLicenses: async () => {},
};

function makeAppState(overrides?: Partial<AppStateView>): AppStateView {
  return {
    processStartId: 42,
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
    },
    ...overrides,
  };
}

function makeCompareState(
  overrides?: Partial<CompareStateView>,
): CompareStateView {
  return {
    sessionId: 1,
    playing: false,
    ended: false,
    positionMs: 83_000,
    lengthMs: 225_000,
    version: "a",
    volumeMatching: true,
    gainADb: 0,
    gainBDb: -3.2,
    loudnessADb: -14.0,
    loudnessBDb: -10.8,
    device: {
      state: "ready",
      sampleRateHz: 44100,
      channels: 2,
      sampleFormat: "f32",
    },
    ...overrides,
  };
}

function makeJob(overrides?: Partial<JobView>): JobView {
  return {
    id: 7,
    inputPath: "D:\\Music\\Album\\Midnight Song.mp3",
    outputPath: "D:\\Out\\Album\\Midnight Song.flac",
    restoreEnabled: true,
    state: "done",
    error: null,
    createdAt: Math.floor(Date.UTC(2026, 11, 30) / 1000),
    verdict: "restore",
    settings: "chunk=20/1/1",
    provenance:
      "melomae=0.1.0 model=apollo sha256=abc device=gpu chunk=20/1/1 date=2026-12-30T00:00:00Z",
    skipReason: null,
    unsupportedFields: [],
    clamped: 0,
    ...overrides,
  };
}

const sampleMeta = {
  fileName: "Midnight Song.mp3",
  outputFormat: "FLAC",
  device: "GPU",
  recordedAt: Math.floor(Date.UTC(2026, 11, 30) / 1000),
  inputPath: "D:\\Music\\Album\\Midnight Song.mp3",
  outputPath: "D:\\Out\\Album\\Midnight Song.flac",
};

function makeBaseViewProps() {
  return {
    origin: "queue" as const,
    meta: sampleMeta,
    status: "ready" as const,
    stage: null,
    state: makeCompareState(),
    error: null,
    commandError: null,
    canRetry: true,
    onBack: vi.fn(),
    onRetry: vi.fn(),
    onPlay: vi.fn(),
    onPause: vi.fn(),
    onSeekTo: vi.fn(),
    onSeekBy: vi.fn(),
    onSelectVersion: vi.fn(),
    onSetVolumeMatching: vi.fn(),
  };
}

describe("compareModel helpers", () => {
  it("formats elapsed and total time in tabular minutes and seconds", () => {
    expect(formatTimeMs(0)).toBe("0:00");
    expect(formatTimeMs(5_400)).toBe("0:05");
    expect(formatTimeMs(83_000)).toBe("1:23");
    expect(formatTimeMs(225_000)).toBe("3:45");
    expect(formatTimeMs(3_723_000)).toBe("1:02:03");
  });

  it("formats slider value text in minutes and seconds", () => {
    expect(formatSliderValueText(0, 225_000)).toBe(
      "0 minutes 0 seconds of 3 minutes 45 seconds",
    );
    expect(formatSliderValueText(61_000, 121_000)).toBe(
      "1 minute 1 second of 2 minutes 1 second",
    );
  });

  it("formats volume matching offset only when matching is on", () => {
    expect(formatVolumeOffset(makeCompareState({ volumeMatching: true, gainADb: 0, gainBDb: -3.2 }))).toBe(
      "-3.2 dB on Restored",
    );
    expect(formatVolumeOffset(makeCompareState({ volumeMatching: true, gainADb: -1.8, gainBDb: 0 }))).toBe(
      "-1.8 dB on Source",
    );
    expect(formatVolumeOffset(makeCompareState({ volumeMatching: false, gainADb: 0, gainBDb: -3.2 }))).toBeNull();
    expect(formatVolumeOffset(makeCompareState({ volumeMatching: true, gainADb: 0, gainBDb: 0, loudnessADb: null, loudnessBDb: null }))).toBeNull();
  });
});

describe("CompareScreenView", () => {
  afterEach(() => {
    cleanup();
    vi.useRealTimers();
  });

  it("renders header metadata, paths behind a disclosure, and the A/B switch first", () => {
    const props = makeBaseViewProps();
    render(<CompareScreenView {...props} />);

    expect(
      screen.getByRole("heading", { level: 1, name: "Midnight Song.mp3" }),
    ).toBeInTheDocument();
    expect(screen.getByText("FLAC")).toBeInTheDocument();
    expect(screen.getByText("GPU")).toBeInTheDocument();
    expect(screen.getByText("2026-12-30")).toBeInTheDocument();

    // Paths stay hidden until disclosure is opened.
    const details = screen.getByText("Paths").closest("details");
    expect(details).not.toBeNull();
    expect(details).not.toHaveAttribute("open");
    expect(screen.getByText(sampleMeta.inputPath)).not.toBeVisible();
    expect(screen.getByText(sampleMeta.outputPath)).not.toBeVisible();
    fireEvent.click(screen.getByText("Paths"));
    expect(screen.getByText(sampleMeta.inputPath)).toBeVisible();
    expect(screen.getByText(sampleMeta.outputPath)).toBeVisible();

    // Switch has Source and Restored, with Generated detail label + tooltip.
    const group = screen.getByRole("radiogroup", { name: "Version" });
    expect(within(group).getByRole("radio", { name: "Source" })).toHaveAttribute("aria-checked", "true");
    expect(within(group).getByRole("radio", { name: "Restored" })).toHaveAttribute("aria-checked", "false");
    expect(screen.getByText("Generated detail")).toBeInTheDocument();

    const tip = screen.getByRole("button", { name: "Help: Generated detail" });
    fireEvent.click(tip);
    expect(tip).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByRole("tooltip")).toHaveTextContent(
      /plausible high frequencies/i,
    );

    // No cut features.
    expect(screen.queryByText(/locate source/i)).not.toBeInTheDocument();
    expect(screen.queryByText(/blind mode/i)).not.toBeInTheDocument();
    expect(screen.queryByText(/cutoff/i)).not.toBeInTheDocument();
    expect(screen.queryByText(/spectrogram/i)).not.toBeInTheDocument();
  });

  it("shows volume matching offset when on and hides it when off", () => {
    const props = makeBaseViewProps();
    const { rerender } = render(<CompareScreenView {...props} />);

    const toggle = screen.getByRole("switch", { name: /Equal loudness when comparing/i });
    expect(toggle).toBeChecked();
    expect(screen.getByText("-3.2 dB on Restored")).toBeInTheDocument();

    const tip = screen.getByRole("button", { name: "Help: Equal loudness when comparing" });
    fireEvent.click(tip);
    expect(screen.getByRole("tooltip")).toHaveTextContent(/never changes a file/i);

    fireEvent.click(toggle);
    expect(props.onSetVolumeMatching).toHaveBeenCalledWith(false);

    rerender(
      <CompareScreenView
        {...props}
        state={makeCompareState({ volumeMatching: false, gainADb: 0, gainBDb: 0 })}
      />,
    );
    expect(screen.getByRole("switch", { name: /Equal loudness when comparing/i })).not.toBeChecked();
    expect(screen.queryByText(/dB on/)).not.toBeInTheDocument();
  });

  it("renders position slider with minutes and seconds value text and throttles drag seeks", () => {
    vi.useFakeTimers();
    const props = makeBaseViewProps();
    const { rerender } = render(<CompareScreenView {...props} />);

    const slider = screen.getByRole("slider", { name: "Position" });
    expect(slider).toHaveAttribute(
      "aria-valuetext",
      "1 minute 23 seconds of 3 minutes 45 seconds",
    );
    expect(screen.getByText("1:23")).toBeInTheDocument();
    expect(screen.getByText("3:45")).toBeInTheDocument();

    // Drag start and rapid moves send throttled seeks and ignore incoming positions.
    fireEvent.pointerDown(slider);
    fireEvent.change(slider, { target: { value: "100000" } });
    fireEvent.change(slider, { target: { value: "120000" } });
    fireEvent.change(slider, { target: { value: "140000" } });

    // Incoming ticker state while dragging must not snap slider back.
    rerender(
      <CompareScreenView
        {...props}
        state={makeCompareState({ positionMs: 85_000 })}
      />,
    );
    expect(slider).toHaveValue("140000");

    // Throttled seeks sent at most once immediately/within interval.
    const callsBeforeTimer = props.onSeekTo.mock.calls.length;
    expect(callsBeforeTimer).toBeLessThanOrEqual(1);

    act(() => {
      vi.advanceTimersByTime(150);
    });
    expect(props.onSeekTo).toHaveBeenLastCalledWith(140_000);

    // Drag end sends final seek cleanly.
    fireEvent.change(slider, { target: { value: "150000" } });
    fireEvent.pointerUp(slider);
    expect(props.onSeekTo).toHaveBeenLastCalledWith(150_000);
  });

  it("shows Play at the end and calls onPlay to restart", () => {
    const props = makeBaseViewProps();
    render(
      <CompareScreenView
        {...props}
        state={makeCompareState({ playing: false, ended: true, positionMs: 225_000 })}
      />,
    );
    const playBtn = screen.getByRole("button", { name: "Play" });
    fireEvent.click(playBtn);
    expect(props.onPlay).toHaveBeenCalledTimes(1);
  });

  it("handles keyboard shortcuts without double action on focused controls", () => {
    const props = makeBaseViewProps();
    render(<CompareScreenView {...props} />);

    // Anywhere on screen: Space, Left, Right, A, B.
    fireEvent.keyDown(document.body, { key: " ", code: "Space" });
    expect(props.onPlay).toHaveBeenCalledTimes(1);

    fireEvent.keyDown(document.body, { key: "ArrowRight" });
    expect(props.onSeekBy).toHaveBeenCalledWith(5000);

    fireEvent.keyDown(document.body, { key: "ArrowLeft" });
    expect(props.onSeekBy).toHaveBeenCalledWith(-5000);

    fireEvent.keyDown(document.body, { key: "b" });
    expect(props.onSelectVersion).toHaveBeenCalledWith("b");

    fireEvent.keyDown(document.body, { key: "a" });
    expect(props.onSelectVersion).toHaveBeenCalledWith("a");

    // Reset counts.
    props.onPlay.mockClear();
    props.onSeekBy.mockClear();
    props.onSelectVersion.mockClear();

    // On a button: Space must NOT fire screen play shortcut.
    const backBtn = screen.getByRole("button", { name: "Back to Queue" });
    backBtn.focus();
    fireEvent.keyDown(backBtn, { key: " ", code: "Space" });
    expect(props.onPlay).not.toHaveBeenCalled();

    // On a radio inside the segmented control: Left/Right must NOT fire seek.
    const sourceRadio = screen.getByRole("radio", { name: "Source" });
    sourceRadio.focus();
    fireEvent.keyDown(sourceRadio, { key: "ArrowRight" });
    expect(props.onSeekBy).not.toHaveBeenCalled();
    expect(props.onSelectVersion).toHaveBeenCalledWith("b");

    props.onSeekBy.mockClear();
    // On the slider: Left/Right fires exactly ONE 5 s seek (no double action).
    const slider = screen.getByRole("slider", { name: "Position" });
    slider.focus();
    fireEvent.keyDown(slider, { key: "ArrowRight" });
    expect(props.onSeekBy).toHaveBeenCalledTimes(1);
    expect(props.onSeekBy).toHaveBeenCalledWith(5000);

    // Keys show as keycaps, not as a sentence.
    expect(screen.getByText("Space").tagName).toBe("KBD");
    expect(screen.getByText("A").tagName).toBe("KBD");
    expect(screen.getByText("B").tagName).toBe("KBD");
  });

  it("delays loading display for 1 second, shows stage progress, and announces end of loading", () => {
    vi.useFakeTimers();
    const props = makeBaseViewProps();
    const { rerender } = render(
      <CompareScreenView
        {...props}
        status="loading"
        stage="checking_files"
        state={null}
      />,
    );

    expect(screen.queryByRole("progressbar")).not.toBeInTheDocument();
    expect(screen.queryByText("Checking files", { selector: ".compare-loading-stage" })).not.toBeInTheDocument();

    act(() => {
      vi.advanceTimersByTime(1000);
    });
    expect(screen.getByRole("progressbar", { name: "Preparing compare" })).toHaveAttribute("aria-valuenow", "25");
    expect(screen.getByText("Checking files", { selector: ".compare-loading-stage" })).toBeInTheDocument();

    rerender(
      <CompareScreenView
        {...props}
        status="loading"
        stage="decoding_output"
        state={null}
      />,
    );
    expect(screen.getByRole("progressbar", { name: "Preparing compare" })).toHaveAttribute("aria-valuenow", "75");
    expect(screen.getByText("Reading restored", { selector: ".compare-loading-stage" })).toBeInTheDocument();
    expect(screen.getByRole("status")).toHaveTextContent("Reading restored");

    rerender(
      <CompareScreenView
        {...props}
        status="ready"
        stage={null}
        state={makeCompareState()}
      />,
    );
    expect(screen.getByRole("status")).toHaveTextContent("Compare ready.");

    rerender(
      <CompareScreenView
        {...props}
        status="loading"
        stage="measuring_loudness"
        state={null}
      />,
    );
    expect(screen.getByRole("status")).toHaveTextContent("Measuring loudness");

    rerender(
      <CompareScreenView
        {...props}
        status="failed"
        stage={null}
        state={null}
        error={{
          code: "compare_decode_failed",
          message: "Melomae cannot read Midnight Song.mp3.",
          detail: "decode failed",
        }}
      />,
    );
    expect(screen.getByRole("status")).toHaveTextContent("Compare failed.");
  });

  it("renders failed load, too long, missing, changed, device error, and replaced states", () => {
    const props = makeBaseViewProps();
    const { rerender } = render(
      <CompareScreenView
        {...props}
        status="failed"
        state={null}
        canRetry={true}
        error={{
          code: "compare_decode_failed",
          message: "Melomae cannot read one of those files. Open the file in another player to check it.",
          detail: "decoder failed on Midnight Song.mp3",
        }}
      />,
    );
    expect(screen.getByText("Midnight Song.mp3", { selector: "h1" })).toBeInTheDocument();
    expect(screen.getByRole("alert")).toHaveTextContent(/cannot read one of those files/i);
    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(props.onRetry).toHaveBeenCalledTimes(1);

    // Too long: bridge message, no Retry button.
    rerender(
      <CompareScreenView
        {...props}
        status="failed"
        state={null}
        canRetry={false}
        error={{
          code: "compare_too_long",
          message: "That recording is too long to compare here. The longest compare is about 50 minutes.",
          detail: "over budget",
        }}
      />,
    );
    expect(screen.getByRole("alert")).toHaveTextContent(/longest compare is about 50 minutes/i);
    expect(screen.queryByRole("button", { name: "Try again" })).not.toBeInTheDocument();

    // Input missing, input changed, output missing.
    for (const [code, msg] of [
      ["compare_input_missing", "The source file of that restore is gone. Melomae cannot play a compare without it."],
      ["compare_input_changed", "The source file changed since that restore. Melomae cannot compare against a different file."],
      ["compare_output_missing", "The restored file of that restore is gone. Run the restore again to compare."],
    ] as const) {
      rerender(
        <CompareScreenView
          {...props}
          status="failed"
          state={null}
          canRetry={true}
          error={{ code, message: msg, detail: code }}
        />,
      );
      expect(screen.getByRole("alert")).toHaveTextContent(msg);
    }

    // No sound device during ready session.
    rerender(
      <CompareScreenView
        {...props}
        status="ready"
        state={makeCompareState({
          playing: false,
          device: { state: "unavailable", sampleRateHz: null, channels: null, sampleFormat: null },
        })}
      />,
    );
    expect(screen.getByText("No sound device")).toBeInTheDocument();
    expect(screen.getByRole("alert")).toHaveTextContent(/no output sound device/i);

    // Device lost during play.
    rerender(
      <CompareScreenView
        {...props}
        status="ready"
        state={makeCompareState({
          playing: false,
          device: { state: "error", sampleRateHz: null, channels: null, sampleFormat: null },
        })}
      />,
    );
    expect(screen.getByText("Sound device lost")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(props.onPlay).toHaveBeenCalledTimes(1);

    // Replaced by another compare.
    rerender(
      <CompareScreenView
        {...props}
        status="replaced"
        state={null}
      />,
    );
    expect(screen.getByText("Another compare replaced this one.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Reopen" })).toBeInTheDocument();
  });
});

describe("App compare route, Queue button, StrictMode, and reload attach", () => {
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
    window.location.hash = "";
    window.sessionStorage.clear();

    Object.defineProperty(HTMLElement.prototype, "clientHeight", {
      configurable: true,
      get(this: HTMLElement) {
        return this.classList?.contains("queue-list-viewport") ? 480 : 0;
      },
    });
    Object.defineProperty(HTMLElement.prototype, "clientWidth", {
      configurable: true,
      get(this: HTMLElement) {
        return this.classList?.contains("queue-list-viewport") ? 800 : 0;
      },
    });
    Object.defineProperty(HTMLElement.prototype, "offsetHeight", {
      configurable: true,
      get(this: HTMLElement) {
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
  });

  it("shows Compare only on finished restored Queue jobs, keeps Queue active in sidebar, opens once in StrictMode, closes once on leave, and restores focus", async () => {
    const restoredJob = makeJob({ id: 7, restoreEnabled: true, state: "done" });
    const encodeOnlyJob = makeJob({
      id: 8,
      inputPath: "D:\\Music\\Album\\Converted Only.mp3",
      outputPath: "D:\\Out\\Album\\Converted Only.flac",
      restoreEnabled: false,
      state: "done",
    });

    invokeMock.mockImplementation((cmd: string) => {
      if (cmd === "get_app_state") return Promise.resolve(makeAppState());
      if (cmd === "list_jobs") return Promise.resolve([restoredJob, encodeOnlyJob]);
      if (cmd === "list_triage_items") return Promise.resolve([]);
      if (cmd === "open_compare") return Promise.resolve({ sessionId: 99 });
      if (cmd === "close_compare") return Promise.resolve(null);
      if (cmd === "compare_select_version") {
        return Promise.resolve(makeCompareState({ sessionId: 99, version: "b" }));
      }
      if (cmd === "get_history_detail") {
        const row: HistoryRowView = {
          id: 5,
          recordedAt: Math.floor(Date.UTC(2026, 11, 30) / 1000),
          fileName: "History Track.mp3",
          verdict: "restore",
          outputFormat: "flac",
          device: "cpu",
          result: "restored",
          inputPath: "D:\\Music\\History Track.mp3",
          outputPath: "D:\\Out\\History Track.flac",
          inputSha256: "abc",
          settings: null,
          provenance: null,
          comparePossible: true,
          compareReason: null,
        };
        return Promise.resolve(row);
      }
      return Promise.reject(new Error(`Unexpected command: ${cmd}`));
    });

    render(
      <StrictMode>
        <App setupClient={completedSetup} />
      </StrictMode>,
    );

    const nav = await screen.findByRole("navigation", { name: "Primary" });
    // Compare is never in the sidebar.
    expect(within(nav).queryByRole("button", { name: "Compare" })).not.toBeInTheDocument();

    fireEvent.click(within(nav).getByRole("button", { name: "Queue" }));
    const restoredRow = await screen.findByRole("article", { name: "Midnight Song.mp3" });
    const encodeRow = await screen.findByRole("article", { name: "Converted Only.mp3" });

    const compareBtn = within(restoredRow).getByRole("button", { name: "Compare" });
    expect(within(encodeRow).queryByRole("button", { name: "Compare" })).not.toBeInTheDocument();

    fireEvent.click(compareBtn);
    expect(
      await screen.findByRole("heading", { level: 1, name: "Midnight Song.mp3" }),
    ).toBeInTheDocument();

    // Sidebar keeps Queue marked.
    expect(within(nav).getByRole("button", { name: "Queue" })).toHaveAttribute(
      "aria-current",
      "page",
    );

    // Exactly one openCompare call in StrictMode.
    const openCalls = invokeMock.mock.calls.filter(([cmd]) => cmd === "open_compare");
    expect(openCalls).toHaveLength(1);
    expect(openCalls[0][1].source).toEqual({ kind: "job", job_id: 7 });

    // Deliver ready state event from backend channel.
    const compareChannel = createdChannels[createdChannels.length - 1];
    act(() => {
      const event: CompareEvent = {
        kind: "state",
        state: makeCompareState({ sessionId: 99 }),
      };
      compareChannel.onmessage?.(event);
    });
    expect(screen.getByRole("radiogroup", { name: "Version" })).toBeInTheDocument();

    // Leave via Back to Queue closes compare once and returns focus to opener.
    fireEvent.click(screen.getByRole("button", { name: "Back to Queue" }));
    await waitFor(() => {
      expect(invokeMock.mock.calls.filter(([cmd]) => cmd === "close_compare")).toHaveLength(1);
    });
    await waitFor(() => {
      const returnedRow = screen.getByRole("article", { name: "Midnight Song.mp3" });
      const returnedBtn = within(returnedRow).getByRole("button", { name: "Compare" });
      expect(document.activeElement).toBe(returnedBtn);
    });
  });

  it("reattaches with attachCompare on page reload during load or play", async () => {
    window.location.hash = "#/compare";
    window.sessionStorage.setItem(
      "melomae.compare.session",
      JSON.stringify({
        origin: "history",
        source: { kind: "history", history_id: 12 },
        meta: {
          fileName: "Reload Track.mp3",
          outputFormat: "FLAC",
          device: "CPU",
          recordedAt: Math.floor(Date.UTC(2026, 11, 30) / 1000),
          inputPath: "D:\\Music\\Reload Track.mp3",
          outputPath: "D:\\Out\\Reload Track.flac",
        },
      }),
    );

    invokeMock.mockImplementation((cmd: string) => {
      if (cmd === "get_app_state") return Promise.resolve(makeAppState());
      if (cmd === "list_jobs" || cmd === "list_triage_items") return Promise.resolve([]);
      if (cmd === "attach_compare") return Promise.resolve(77);
      if (cmd === "close_compare") return Promise.resolve(null);
      return Promise.reject(new Error(`Unexpected command: ${cmd}`));
    });

    render(
      <StrictMode>
        <App setupClient={completedSetup} />
      </StrictMode>,
    );

    expect(
      await screen.findByRole("heading", { level: 1, name: "Reload Track.mp3" }),
    ).toBeInTheDocument();

    const nav = screen.getByRole("navigation", { name: "Primary" });
    expect(within(nav).getByRole("button", { name: "History" })).toHaveAttribute(
      "aria-current",
      "page",
    );

    await waitFor(() => {
      expect(invokeMock.mock.calls.filter(([cmd]) => cmd === "attach_compare")).toHaveLength(1);
    });

    const compareChannel = createdChannels[createdChannels.length - 1];
    act(() => {
      const event: CompareEvent = {
        kind: "state",
        state: makeCompareState({ sessionId: 77, playing: true, positionMs: 12_000 }),
      };
      compareChannel.onmessage?.(event);
    });

    expect(screen.getByRole("button", { name: "Pause" })).toBeInTheDocument();
    expect(screen.getByText("0:12")).toBeInTheDocument();
  });
});
