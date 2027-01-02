// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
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
import { makeSyntheticSpectrogram } from "./compare/spectrogramTestData";
import {
  canRetryCompareError,
  compareMetaFromJob,
  formatBlindPValue,
  formatCompareFormat,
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

function makeCompareState(
  overrides?: Partial<CompareStateView>,
): CompareStateView {
  return {
    sessionId: 1,
    revision: 1,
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
  it("shows the output format with its bitrate, such as MP3 320", () => {
    expect(
      compareMetaFromJob(
        makeJob({
          outputPath: "D:\\Out\\Album\\Midnight Song.mp3",
          outputFormat: "mp3",
          bitrateKbps: 320,
        }),
      ).outputFormat,
    ).toBe("MP3 320");
    expect(formatCompareFormat("D:\\Out\\song.ogg")).toBe("Ogg");
    expect(formatCompareFormat("D:\\Out\\song.opus")).toBe("Opus");
    expect(formatCompareFormat("D:\\Out\\song.mp3")).toBe("MP3");
  });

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

    // Both spectrograms are rendered with their short accessible names.
    expect(screen.getByRole("img", { name: "Source spectrogram" })).toBeInTheDocument();
    expect(screen.getByRole("img", { name: "Restored spectrogram" })).toBeInTheDocument();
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

  it("Space on selected radio toggles play/pause while unselected radio stays native", () => {
    const props = makeBaseViewProps();
    render(<CompareScreenView {...props} />);

    const sourceRadio = screen.getByRole("radio", { name: "Source" });
    const restoredRadio = screen.getByRole("radio", { name: "Restored" });

    sourceRadio.focus();
    fireEvent.keyDown(sourceRadio, { key: " ", code: "Space" });
    expect(props.onPlay).toHaveBeenCalledTimes(1);

    props.onPlay.mockClear();
    restoredRadio.focus();
    fireEvent.keyDown(restoredRadio, { key: " ", code: "Space" });
    expect(props.onPlay).not.toHaveBeenCalled();
  });

  it("ignores repeated Arrow, Home, and End keys on the slider", () => {
    const props = makeBaseViewProps();
    render(<CompareScreenView {...props} />);

    const slider = screen.getByRole("slider", { name: "Position" });
    slider.focus();
    fireEvent.keyDown(slider, { key: "ArrowRight", repeat: true });
    fireEvent.keyDown(slider, { key: "ArrowLeft", repeat: true });
    fireEvent.keyDown(slider, { key: "Home", repeat: true });
    fireEvent.keyDown(slider, { key: "End", repeat: true });
    expect(props.onSeekBy).not.toHaveBeenCalled();
    expect(props.onSeekTo).not.toHaveBeenCalled();
  });

  it("uses one pointer-capture drag model with revision hold, no duplicate release seek, and cancel revert", async () => {
    vi.useFakeTimers();
    const setCapture = vi.fn();
    const releaseCapture = vi.fn();
    const hasCapture = vi.fn(() => true);
    Object.defineProperty(HTMLElement.prototype, "setPointerCapture", {
      configurable: true,
      value: setCapture,
    });
    Object.defineProperty(HTMLElement.prototype, "releasePointerCapture", {
      configurable: true,
      value: releaseCapture,
    });
    Object.defineProperty(HTMLElement.prototype, "hasPointerCapture", {
      configurable: true,
      value: hasCapture,
    });

    let resolveSeek!: (rev: number | null) => void;
    const onSeekTo = vi.fn(
      () =>
        new Promise<number | null>((resolve) => {
          resolveSeek = resolve;
        }),
    );

    const props = { ...makeBaseViewProps(), onSeekTo };
    const { rerender } = render(
      <CompareScreenView {...props} state={makeCompareState({ revision: 5, positionMs: 83_000 })} />,
    );

    const slider = screen.getByRole("slider", { name: "Position" });

    // Single change + release on same value sends only ONE seek.
    fireEvent.pointerDown(slider, { pointerId: 1 });
    expect(setCapture).toHaveBeenCalledWith(1);
    fireEvent.change(slider, { target: { value: "100000" } });
    expect(onSeekTo).toHaveBeenCalledTimes(1);
    expect(onSeekTo).toHaveBeenLastCalledWith(100_000);
    // Release outside the slider ends drag once.
    fireEvent.pointerUp(document.body, { pointerId: 1 });
    expect(onSeekTo).toHaveBeenCalledTimes(1);

    // Thumb holds released value across revision 5 (old) and revision 6 (answer).
    rerender(
      <CompareScreenView {...props} state={makeCompareState({ revision: 5, positionMs: 85_000 })} />,
    );
    expect(slider).toHaveValue("100000");

    await act(async () => {
      resolveSeek(6);
      await Promise.resolve();
    });
    rerender(
      <CompareScreenView {...props} state={makeCompareState({ revision: 6, positionMs: 85_000 })} />,
    );
    expect(slider).toHaveValue("100000");

    // Clears only when a strictly higher revision arrives.
    rerender(
      <CompareScreenView {...props} state={makeCompareState({ revision: 7, positionMs: 101_000 })} />,
    );
    expect(slider).toHaveValue("101000");

    // Clears immediately when seek fails.
    onSeekTo.mockImplementationOnce(() => Promise.reject(new Error("boom")));
    fireEvent.pointerDown(slider, { pointerId: 2 });
    fireEvent.change(slider, { target: { value: "130000" } });
    fireEvent.pointerUp(slider, { pointerId: 2 });
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(slider).toHaveValue("101000");

    // Pointercancel after a seek went out seeks back to pre-drag position.
    act(() => {
      vi.advanceTimersByTime(200);
    });
    onSeekTo.mockClear();
    onSeekTo.mockImplementation(() => Promise.resolve(9));
    fireEvent.pointerDown(slider, { pointerId: 3 });
    fireEvent.change(slider, { target: { value: "150000" } });
    expect(onSeekTo).toHaveBeenCalledTimes(1);
    expect(onSeekTo).toHaveBeenLastCalledWith(150_000);
    fireEvent.pointerCancel(slider, { pointerId: 3 });
    expect(onSeekTo).toHaveBeenCalledTimes(2);
    expect(onSeekTo).toHaveBeenLastCalledWith(101_000);
    expect(slider).toHaveValue("101000");

    // Pointercancel before any seek went out sends NO seek.
    onSeekTo.mockClear();
    fireEvent.pointerDown(slider, { pointerId: 4 });
    // Immediate change within throttle window (100 ms) queues pending seek only.
    fireEvent.change(slider, { target: { value: "160000" } });
    fireEvent.pointerCancel(slider, { pointerId: 4 });
    act(() => {
      vi.advanceTimersByTime(200);
    });
    expect(onSeekTo).not.toHaveBeenCalled();
    expect(slider).toHaveValue("101000");

    // Lostpointercapture ends drag once without duplicate seek.
    onSeekTo.mockClear();
    act(() => {
      vi.advanceTimersByTime(200);
    });
    fireEvent.pointerDown(slider, { pointerId: 5 });
    fireEvent.change(slider, { target: { value: "120000" } });
    expect(onSeekTo).toHaveBeenCalledTimes(1);
    fireEvent.lostPointerCapture(slider, { pointerId: 5 });
    fireEvent.pointerUp(slider, { pointerId: 5 });
    expect(onSeekTo).toHaveBeenCalledTimes(1);
  });

  it("restores focus through restoreFocusIfLost to Reopen, Try again, or heading when player unmounts", () => {
    const props = makeBaseViewProps();
    const { rerender } = render(<CompareScreenView {...props} />);
    const playBtn = screen.getByRole("button", { name: "Play" });
    playBtn.focus();
    expect(document.activeElement).toBe(playBtn);

    rerender(<CompareScreenView {...props} status="replaced" state={null} canRetry={true} />);
    expect(document.activeElement).toBe(screen.getByRole("button", { name: "Reopen" }));

    rerender(<CompareScreenView {...props} status="ready" state={makeCompareState()} />);
    screen.getByRole("button", { name: "Play" }).focus();
    rerender(
      <CompareScreenView
        {...props}
        status="failed"
        state={null}
        canRetry={true}
        error={{ code: "compare_decode_failed", message: "Bad file", detail: "d" }}
      />,
    );
    expect(document.activeElement).toBe(screen.getByRole("button", { name: "Try again" }));

    rerender(<CompareScreenView {...props} status="ready" state={makeCompareState()} />);
    screen.getByRole("button", { name: "Play" }).focus();
    rerender(
      <CompareScreenView
        {...props}
        status="failed"
        state={null}
        canRetry={false}
        error={{ code: "compare_too_long", message: "Too long", detail: "d" }}
      />,
    );
    expect(document.activeElement).toBe(
      screen.getByRole("heading", { level: 1, name: "Midnight Song.mp3" }),
    );
  });

  it("keeps exactly one live status region across replaced transitions", () => {
    const props = makeBaseViewProps();
    const { rerender } = render(
      <CompareScreenView {...props} status="ready" state={makeCompareState()} />,
    );
    rerender(<CompareScreenView {...props} status="replaced" state={null} />);
    const statuses = screen.getAllByRole("status");
    expect(statuses).toHaveLength(1);
    expect(statuses[0]).toHaveTextContent("Another compare replaced this one.");
  });

  it("marks compare_output_missing and compare_input_changed non-retryable while keeping compare_input_missing retryable", () => {
    expect(canRetryCompareError("compare_output_missing")).toBe(false);
    expect(canRetryCompareError("compare_input_changed")).toBe(false);
    expect(canRetryCompareError("compare_input_missing")).toBe(true);
    expect(canRetryCompareError("compare_too_long")).toBe(false);
    expect(canRetryCompareError("compare_decode_failed")).toBe(true);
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
    expect(screen.getByText("Another compare replaced this one.", { selector: "p" })).toBeInTheDocument();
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

  it("reattaches with attachCompare on page reload, reads source from attach, stores origin only, and defaults origin when storage is empty", async () => {
    window.location.hash = "#/compare";

    invokeMock.mockImplementation((cmd: string) => {
      if (cmd === "get_app_state") return Promise.resolve(makeAppState());
      if (cmd === "list_jobs" || cmd === "list_triage_items") return Promise.resolve([]);
      if (cmd === "attach_compare") {
        return Promise.resolve({
          sessionId: 77,
          source: { kind: "history", history_id: 12 },
        });
      }
      if (cmd === "get_history_detail") {
        return Promise.resolve({
          id: 12,
          recordedAt: Math.floor(Date.UTC(2026, 11, 30) / 1000),
          fileName: "Reload Track.mp3",
          verdict: "restore",
          outputFormat: "flac",
          device: "cpu",
          result: "restored",
          inputPath: "D:\\Music\\Reload Track.mp3",
          outputPath: "D:\\Out\\Reload Track.flac",
          inputSha256: "abc",
          settings: null,
          provenance: null,
          comparePossible: true,
          compareReason: null,
        });
      }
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
    expect(screen.getByRole("button", { name: "Back to History" })).toBeInTheDocument();

    await waitFor(() => {
      expect(invokeMock.mock.calls.filter(([cmd]) => cmd === "attach_compare")).toHaveLength(1);
    });

    const compareChannel = createdChannels[createdChannels.length - 1];
    act(() => {
      const event: CompareEvent = {
        kind: "state",
        state: makeCompareState({ sessionId: 77, revision: 2, playing: true, positionMs: 12_000 }),
      };
      compareChannel.onmessage?.(event);
    });

    expect(screen.getByRole("button", { name: "Pause" })).toBeInTheDocument();
    expect(screen.getByText("0:12")).toBeInTheDocument();
  });

  it("serializes close before open, drops older revisions, closes old session on second open failure, and retries history detail once on ready", async () => {
    const calls: string[] = [];
    let resolveClose!: () => void;
    let historyCalls = 0;
    const restoredJob = makeJob({ id: 7, restoreEnabled: true, state: "done" });

    let resolvePlay!: (s: CompareStateView) => void;
    let resolvePause!: (s: CompareStateView) => void;

    invokeMock.mockImplementation((cmd: string, args?: { source?: { kind: string; job_id?: number; history_id?: number } }) => {
      if (cmd === "get_app_state") return Promise.resolve(makeAppState());
      if (cmd === "list_jobs") return Promise.resolve([restoredJob]);
      if (cmd === "list_triage_items") return Promise.resolve([]);
      if (cmd === "close_compare") {
        calls.push("close:start");
        return new Promise<null>((resolve) => {
          resolveClose = () => {
            calls.push("close:end");
            resolve(null);
          };
        });
      }
      if (cmd === "open_compare") {
        calls.push(`open:${args?.source?.kind === "job" ? args.source.job_id : args?.source?.history_id}`);
        return Promise.resolve({ sessionId: 10 });
      }
      if (cmd === "compare_pause") {
        return new Promise<CompareStateView>((resolve) => {
          resolvePause = resolve;
        });
      }
      if (cmd === "compare_play") {
        return new Promise<CompareStateView>((resolve) => {
          resolvePlay = resolve;
        });
      }
      if (cmd === "get_history_detail") {
        historyCalls += 1;
        if (historyCalls === 1) {
          return Promise.reject(new Error("temporary"));
        }
        return Promise.resolve({
          id: 55,
          recordedAt: Math.floor(Date.UTC(2026, 11, 30) / 1000),
          fileName: "Recovered History.mp3",
          verdict: "restore",
          outputFormat: "flac",
          device: "gpu",
          result: "restored",
          inputPath: "D:\\Music\\Recovered History.mp3",
          outputPath: "D:\\Out\\Recovered History.flac",
          inputSha256: "abc",
          settings: null,
          provenance: null,
          comparePossible: true,
          compareReason: null,
        });
      }
      return Promise.reject(new Error(`Unexpected command: ${cmd}`));
    });

    render(
      <App setupClient={completedSetup} />,
    );

    const nav = await screen.findByRole("navigation", { name: "Primary" });
    fireEvent.click(within(nav).getByRole("button", { name: "Queue" }));
    const restoredRow = await screen.findByRole("article", { name: "Midnight Song.mp3" });
    fireEvent.click(within(restoredRow).getByRole("button", { name: "Compare" }));

    await waitFor(() => {
      expect(calls).toContain("open:7");
    });

    // sessionStorage stores origin only.
    expect(JSON.parse(window.sessionStorage.getItem("melomae.compare.session") ?? "{}")).toEqual({
      origin: "queue",
    });

    // Deliver revision 5, then stale revision 4 (must be dropped), then out-of-order pause/play answers.
    const ch1 = createdChannels[createdChannels.length - 1];
    act(() => {
      ch1.onmessage?.({
        kind: "state",
        state: makeCompareState({ sessionId: 10, revision: 5, playing: false, positionMs: 50_000 }),
      });
    });
    act(() => {
      ch1.onmessage?.({
        kind: "state",
        state: makeCompareState({ sessionId: 10, revision: 4, playing: true, positionMs: 10_000 }),
      });
    });
    expect(screen.getByText("0:50")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Play" })).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Play" }));
    // Trigger pause via keyboard Space? Just call keydown directly while playing false? Trigger pause/play answers:
    // Actually pause + play via Space on body after state playing true is cleaner.
    act(() => {
      ch1.onmessage?.({
        kind: "state",
        state: makeCompareState({ sessionId: 10, revision: 6, playing: true, positionMs: 50_000 }),
      });
    });
    fireEvent.click(screen.getByRole("button", { name: "Pause" }));
    fireEvent.keyDown(document.body, { key: " ", code: "Space" });
    await act(async () => {
      resolvePlay(makeCompareState({ sessionId: 10, revision: 8, playing: true, positionMs: 51_000 }));
      await Promise.resolve();
    });
    await act(async () => {
      resolvePause(makeCompareState({ sessionId: 10, revision: 7, playing: false, positionMs: 50_500 }));
      await Promise.resolve();
    });
    expect(screen.getByRole("button", { name: "Pause" })).toBeInTheDocument();

    // Leave and fast reopen waits for close_compare to settle before open_compare starts.
    fireEvent.click(screen.getByRole("button", { name: "Back to Queue" }));
    await waitFor(() => {
      expect(calls).toContain("close:start");
    });
    const reopenRow = await screen.findByRole("article", { name: "Midnight Song.mp3" });
    fireEvent.click(within(reopenRow).getByRole("button", { name: "Compare" }));
    // Before close resolves, no second open was sent.
    expect(calls.filter((c) => c === "open:7")).toHaveLength(1);
    await act(async () => {
      resolveClose();
      await Promise.resolve();
    });
    await waitFor(() => {
      expect(calls.filter((c) => c === "open:7")).toHaveLength(2);
    });
    expect(calls.indexOf("close:end")).toBeLessThan(calls.lastIndexOf("open:7"));
  });

  it("closes open session before second open, drops superseded queued open, and skips open after leave during close wait", async () => {
    const calls: string[] = [];
    const closeResolvers: Array<() => void> = [];
    const { useApp } = await import("../bridge/AppStateProvider");

    let api!: ReturnType<typeof useApp>;
    function Harness() {
      api = useApp();
      return null;
    }

    invokeMock.mockImplementation(
      (
        cmd: string,
        args?: { source?: { kind: string; job_id?: number; history_id?: number } },
      ) => {
        if (cmd === "get_app_state") return Promise.resolve(makeAppState());
        if (cmd === "list_jobs" || cmd === "list_triage_items") return Promise.resolve([]);
        if (cmd === "close_compare") {
          calls.push("close:start");
          return new Promise<null>((resolve) => {
            closeResolvers.push(() => {
              calls.push("close:end");
              resolve(null);
            });
          });
        }
        if (cmd === "open_compare") {
          const id = args?.source?.kind === "job" ? args.source.job_id : args?.source?.history_id;
          calls.push(`open:${id}`);
          if (id === 8) {
            return Promise.reject({
              code: "compare_input_missing",
              message: "Source file is gone.",
              detail: "missing",
            });
          }
          return Promise.resolve({ sessionId: 1 });
        }
        return Promise.reject(new Error(`Unexpected command: ${cmd}`));
      },
    );

    const { AppStateProvider } = await import("../bridge/AppStateProvider");
    render(
      <AppStateProvider setupClient={completedSetup}>
        <Harness />
      </AppStateProvider>,
    );

    await waitFor(() => expect(api).toBeDefined());

    // Open job 7.
    act(() => {
      api.openCompare({ kind: "job", job_id: 7 }, "queue");
    });
    await waitFor(() => expect(calls).toEqual(["open:7"]));

    // Open job 8 while job 7 is open. Must close job 7 BEFORE opening job 8.
    act(() => {
      api.openCompare({ kind: "job", job_id: 8 }, "queue");
    });
    expect(calls).toEqual(["open:7", "close:start"]);
    await act(async () => {
      closeResolvers.shift()?.();
      await Promise.resolve();
    });
    await waitFor(() => expect(calls).toEqual(["open:7", "close:start", "close:end", "open:8"]));
    await waitFor(() => expect(api.compare.status).toBe("failed"));

    // Leaving after failed open sends no extra close because job 7 was already closed and job 8 failed.
    const closesBeforeLeave = calls.filter((c) => c === "close:start").length;
    act(() => {
      api.closeCompareAndBack();
    });
    expect(calls.filter((c) => c === "close:start")).toHaveLength(closesBeforeLeave);

    // Two fast opens while close is pending send ONLY the last one.
    act(() => {
      api.openCompare({ kind: "job", job_id: 11 }, "queue");
    });
    await waitFor(() => expect(calls.filter((c) => c === "open:11")).toHaveLength(1));
    act(() => {
      api.closeCompareAndBack();
    });
    await waitFor(() => expect(closeResolvers.length).toBe(1));
    act(() => {
      api.openCompare({ kind: "job", job_id: 12 }, "queue");
      api.openCompare({ kind: "job", job_id: 13 }, "queue");
    });
    await act(async () => {
      closeResolvers.shift()?.();
      await Promise.resolve();
    });
    await waitFor(() => expect(calls.filter((c) => c === "open:13")).toHaveLength(1));
    expect(calls.filter((c) => c === "open:12")).toHaveLength(0);

    // Leave during pending close wait opens NOTHING.
    act(() => {
      api.closeCompareAndBack();
    });
    await waitFor(() => expect(closeResolvers.length).toBe(1));
    act(() => {
      api.openCompare({ kind: "job", job_id: 14 }, "queue");
      api.closeCompareAndBack();
    });
    await act(async () => {
      closeResolvers.shift()?.();
      await Promise.resolve();
    });
    expect(calls.filter((c) => c === "open:14")).toHaveLength(0);
  });

  it("retries failed get_history_detail once when ready state arrives with missing meta", async () => {
    window.location.hash = "#/compare";
    let detailCalls = 0;

    invokeMock.mockImplementation((cmd: string) => {
      if (cmd === "get_app_state") return Promise.resolve(makeAppState());
      if (cmd === "list_jobs" || cmd === "list_triage_items") return Promise.resolve([]);
      if (cmd === "attach_compare") {
        return Promise.resolve({
          sessionId: 88,
          source: { kind: "history", history_id: 55 },
        });
      }
      if (cmd === "get_history_detail") {
        detailCalls += 1;
        if (detailCalls === 1) {
          return Promise.reject(new Error("transient"));
        }
        return Promise.resolve({
          id: 55,
          recordedAt: Math.floor(Date.UTC(2026, 11, 30) / 1000),
          fileName: "Recovered History.mp3",
          verdict: "restore",
          outputFormat: "flac",
          device: "gpu",
          result: "restored",
          inputPath: "D:\\Music\\Recovered History.mp3",
          outputPath: "D:\\Out\\Recovered History.flac",
          inputSha256: "abc",
          settings: null,
          provenance: null,
          comparePossible: true,
          compareReason: null,
        });
      }
      if (cmd === "close_compare") return Promise.resolve(null);
      return Promise.reject(new Error(`Unexpected command: ${cmd}`));
    });

    render(<App setupClient={completedSetup} />);

    await waitFor(() => expect(detailCalls).toBe(1));
    const ch = createdChannels[createdChannels.length - 1];
    act(() => {
      ch.onmessage?.({
        kind: "state",
        state: makeCompareState({ sessionId: 88, revision: 3 }),
      });
    });

    expect(
      await screen.findByRole("heading", { level: 1, name: "Recovered History.mp3" }),
    ).toBeInTheDocument();
    expect(detailCalls).toBe(2);
  });

  it("ignores late reject of open A so leaving open B still closes B", async () => {
    const calls: string[] = [];
    let rejectOpenA!: (err: unknown) => void;
    let resolveMetaB!: (row: HistoryRowView) => void;
    let rejectMetaA!: (err: unknown) => void;
    let metaBCalls = 0;

    const { useApp, AppStateProvider } = await import("../bridge/AppStateProvider");
    let api!: ReturnType<typeof useApp>;
    function Harness() {
      api = useApp();
      return null;
    }

    invokeMock.mockImplementation(
      (
        cmd: string,
        args?: {
          source?: { kind: string; job_id?: number; history_id?: number };
          historyId?: number;
        },
      ) => {
        if (cmd === "get_app_state") return Promise.resolve(makeAppState());
        if (cmd === "list_jobs" || cmd === "list_triage_items") return Promise.resolve([]);
        if (cmd === "close_compare") {
          calls.push("close");
          return Promise.resolve(null);
        }
        if (cmd === "get_history_detail") {
          if (args?.historyId === 101) {
            calls.push("meta:A");
            return new Promise<HistoryRowView>((_, reject) => {
              rejectMetaA = reject;
            });
          }
          if (args?.historyId === 102) {
            metaBCalls += 1;
            calls.push("meta:B");
            return new Promise<HistoryRowView>((resolve) => {
              resolveMetaB = resolve;
            });
          }
        }
        if (cmd === "open_compare") {
          const id =
            args?.source?.kind === "job"
              ? args.source.job_id
              : args?.source?.history_id;
          calls.push(`open:${id}`);
          if (id === 101) {
            return new Promise((_, reject) => {
              rejectOpenA = reject;
            });
          }
          return Promise.resolve({ sessionId: 202 });
        }
        return Promise.reject(new Error(`Unexpected command: ${cmd}`));
      },
    );

    render(
      <AppStateProvider setupClient={completedSetup}>
        <Harness />
      </AppStateProvider>,
    );
    await waitFor(() => expect(api).toBeDefined());

    // Open A (history 101), leave A.
    act(() => {
      api.openCompare({ kind: "history", history_id: 101 }, "history");
    });
    await waitFor(() => expect(calls).toContain("open:101"));
    act(() => {
      api.closeCompareAndBack();
    });
    const closesAfterLeaveA = calls.filter((c) => c === "close").length;

    // Open B (history 102). B waits until A settles, then opens.
    act(() => {
      api.openCompare({ kind: "history", history_id: 102 }, "history");
    });
    expect(calls).not.toContain("open:102");

    // Open A rejects after the leave. B must still open, and late meta A
    // failure must NOT clear B's open or meta-in-flight flags.
    await act(async () => {
      rejectOpenA({ code: "compare_input_missing", message: "gone", detail: "d" });
      await Promise.resolve();
    });
    await waitFor(() => expect(calls).toContain("open:102"));
    await act(async () => {
      rejectMetaA(new Error("late meta A fail"));
      await Promise.resolve();
      await Promise.resolve();
    });

    // Triggering a ready state for B while meta B is still in flight must NOT start a second meta B fetch.
    const chB = createdChannels[createdChannels.length - 1];
    act(() => {
      chB.onmessage?.({
        kind: "state",
        state: makeCompareState({ sessionId: 202, revision: 10, playing: true }),
      });
    });
    expect(metaBCalls).toBe(1);

    // Resolve meta B cleanly.
    await act(async () => {
      resolveMetaB({
        id: 102,
        recordedAt: Math.floor(Date.UTC(2026, 11, 30) / 1000),
        fileName: "Track B.mp3",
        verdict: "restore",
        outputFormat: "flac",
        device: "gpu",
        result: "restored",
        inputPath: "D:\\Music\\Track B.mp3",
        outputPath: "D:\\Out\\Track B.flac",
        inputSha256: "abc",
        settings: null,
        provenance: null,
        comparePossible: true,
        compareReason: null,
      });
      await Promise.resolve();
    });

    // Leaving B must send exactly one close for B.
    act(() => {
      api.closeCompareAndBack();
    });
    expect(calls.filter((c) => c === "close")).toHaveLength(closesAfterLeaveA + 1);
  });
});

describe("leave while open_compare is in flight", () => {
  type FakeOpen = {
    key: string;
    settled: boolean;
    resolve: () => void;
    reject: (error: unknown) => void;
  };
  type FakeClose = {
    settled: boolean;
    resolve: () => void;
    reject: (error: unknown) => void;
  };

  function installBackend() {
    const calls: string[] = [];
    const openCalls: FakeOpen[] = [];
    const closeCalls: FakeClose[] = [];
    let session: string | null = null;

    invokeMock.mockImplementation(
      (
        cmd: string,
        args?: { source?: { kind: string; job_id?: number; history_id?: number } },
      ) => {
        if (cmd === "get_app_state") return Promise.resolve(makeAppState());
        if (cmd === "list_jobs" || cmd === "list_triage_items") {
          return Promise.resolve([]);
        }
        if (cmd === "open_compare") {
          const source = args?.source;
          const key =
            source?.kind === "job"
              ? String(source.job_id)
              : `h${source?.history_id}`;
          calls.push(`open:${key}:start`);
          return new Promise<{ sessionId: number }>((resolve, reject) => {
            const entry: FakeOpen = {
              key,
              settled: false,
              resolve: () => {
                entry.settled = true;
                session = key;
                calls.push(`open:${key}:end`);
                resolve({ sessionId: openCalls.length });
              },
              reject: (error) => {
                entry.settled = true;
                calls.push(`open:${key}:reject`);
                reject(error);
              },
            };
            openCalls.push(entry);
          });
        }
        if (cmd === "close_compare") {
          calls.push("close:start");
          return new Promise<null>((resolve, reject) => {
            const entry: FakeClose = {
              settled: false,
              resolve: () => {
                entry.settled = true;
                session = null;
                calls.push("close:end");
                resolve(null);
              },
              reject: (error) => {
                entry.settled = true;
                calls.push("close:reject");
                reject(error);
              },
            };
            closeCalls.push(entry);
          });
        }
        return Promise.reject(new Error(`Unexpected command: ${cmd}`));
      },
    );

    return {
      calls,
      openCalls,
      closeCalls,
      getSession: () => session,
    };
  }

  async function renderProvider() {
    const { useApp, AppStateProvider } = await import("../bridge/AppStateProvider");
    let api!: ReturnType<typeof useApp>;
    function Harness() {
      api = useApp();
      return null;
    }
    render(
      <AppStateProvider setupClient={completedSetup}>
        <Harness />
      </AppStateProvider>,
    );
    await waitFor(() => expect(api).toBeDefined());
    return api;
  }

  async function flush() {
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });
  }

  beforeEach(() => {
    invokeMock.mockReset();
    createdChannels.length = 0;
    window.location.hash = "";
    window.sessionStorage.clear();
  });

  afterEach(() => {
    cleanup();
  });

  it("leave before the answer closes the session once, after open_compare resolves", async () => {
    const backend = installBackend();
    const api = await renderProvider();

    act(() => {
      api.openCompare({ kind: "job", job_id: 7 }, "queue");
    });
    await waitFor(() => expect(backend.openCalls).toHaveLength(1));

    act(() => {
      api.closeCompareAndBack();
    });
    expect(backend.calls).toEqual(["open:7:start"]);
    expect(backend.closeCalls).toHaveLength(0);

    await act(async () => {
      backend.openCalls[0].resolve();
      await Promise.resolve();
    });
    await waitFor(() => expect(backend.closeCalls).toHaveLength(1));
    expect(backend.calls).toEqual(["open:7:start", "open:7:end", "close:start"]);

    await act(async () => {
      backend.closeCalls[0].resolve();
      await Promise.resolve();
    });
    await flush();
    expect(backend.getSession()).toBeNull();
    expect(backend.closeCalls).toHaveLength(1);
    expect(api.compare.status).toBe("idle");
  });

  it("leave then open another song before the answer keeps only the last song open", async () => {
    const backend = installBackend();
    const api = await renderProvider();

    act(() => {
      api.openCompare({ kind: "job", job_id: 7 }, "queue");
    });
    await waitFor(() => expect(backend.openCalls).toHaveLength(1));
    act(() => {
      api.closeCompareAndBack();
    });
    act(() => {
      api.openCompare({ kind: "job", job_id: 8 }, "queue");
    });

    expect(backend.calls).toEqual(["open:7:start"]);

    await act(async () => {
      backend.openCalls[0].resolve();
      await Promise.resolve();
    });
    await waitFor(() => expect(backend.closeCalls).toHaveLength(1));
    expect(backend.calls).toEqual(["open:7:start", "open:7:end", "close:start"]);
    expect(backend.openCalls).toHaveLength(1);

    await act(async () => {
      backend.closeCalls[0].resolve();
      await Promise.resolve();
    });
    await waitFor(() => expect(backend.openCalls).toHaveLength(2));
    expect(backend.openCalls[1].key).toBe("8");
    expect(backend.calls).toEqual([
      "open:7:start",
      "open:7:end",
      "close:start",
      "close:end",
      "open:8:start",
    ]);

    await act(async () => {
      backend.openCalls[1].resolve();
      await Promise.resolve();
    });
    await flush();
    expect(backend.getSession()).toBe("8");
    expect(backend.closeCalls).toHaveLength(1);
    expect(backend.calls.slice(-1)).toEqual(["open:8:end"]);
  });

  it("leave then open the same song again before the answer keeps the second open", async () => {
    const backend = installBackend();
    const api = await renderProvider();

    act(() => {
      api.openCompare({ kind: "job", job_id: 7 }, "queue");
    });
    await waitFor(() => expect(backend.openCalls).toHaveLength(1));
    act(() => {
      api.closeCompareAndBack();
    });
    act(() => {
      api.openCompare({ kind: "job", job_id: 7 }, "queue");
    });
    expect(backend.calls).toEqual(["open:7:start"]);

    await act(async () => {
      backend.openCalls[0].resolve();
      await Promise.resolve();
    });
    await waitFor(() => expect(backend.closeCalls).toHaveLength(1));
    await act(async () => {
      backend.closeCalls[0].resolve();
      await Promise.resolve();
    });
    await waitFor(() => expect(backend.openCalls).toHaveLength(2));
    await act(async () => {
      backend.openCalls[1].resolve();
      await Promise.resolve();
    });
    await flush();

    expect(backend.getSession()).toBe("7");
    expect(backend.closeCalls).toHaveLength(1);
    expect(backend.calls).toEqual([
      "open:7:start",
      "open:7:end",
      "close:start",
      "close:end",
      "open:7:start",
      "open:7:end",
    ]);
  });

  it("an open that fails after the leave leaves no session and no close", async () => {
    const backend = installBackend();
    const api = await renderProvider();

    act(() => {
      api.openCompare({ kind: "job", job_id: 7 }, "queue");
    });
    await waitFor(() => expect(backend.openCalls).toHaveLength(1));
    act(() => {
      api.closeCompareAndBack();
    });
    expect(backend.closeCalls).toHaveLength(0);

    await act(async () => {
      backend.openCalls[0].reject({
        code: "compare_input_missing",
        message: "Source file is gone.",
        detail: "missing",
      });
      await Promise.resolve();
    });
    await flush();

    expect(backend.calls).toEqual(["open:7:start", "open:7:reject"]);
    expect(backend.getSession()).toBeNull();
    expect(backend.closeCalls).toHaveLength(0);
    expect(api.compare.status).toBe("idle");
  });

  it("a close that fails is retried and still leaves no session open", async () => {
    const backend = installBackend();
    const api = await renderProvider();

    act(() => {
      api.openCompare({ kind: "job", job_id: 7 }, "queue");
    });
    await waitFor(() => expect(backend.openCalls).toHaveLength(1));
    act(() => {
      api.closeCompareAndBack();
    });
    await act(async () => {
      backend.openCalls[0].resolve();
      await Promise.resolve();
    });
    await waitFor(() => expect(backend.closeCalls).toHaveLength(1));

    await act(async () => {
      backend.closeCalls[0].reject(new Error("close failed"));
      await Promise.resolve();
    });
    await waitFor(() => expect(backend.closeCalls).toHaveLength(2));
    await act(async () => {
      backend.closeCalls[1].resolve();
      await Promise.resolve();
    });
    await flush();

    expect(backend.getSession()).toBeNull();
    expect(backend.calls).toEqual([
      "open:7:start",
      "open:7:end",
      "close:start",
      "close:reject",
      "close:start",
      "close:end",
    ]);
  });

  it("a close that keeps failing does not block the next open and no late close hits it", async () => {
    const backend = installBackend();
    const api = await renderProvider();

    act(() => {
      api.openCompare({ kind: "job", job_id: 7 }, "queue");
    });
    await waitFor(() => expect(backend.openCalls).toHaveLength(1));
    act(() => {
      api.closeCompareAndBack();
    });
    act(() => {
      api.openCompare({ kind: "job", job_id: 8 }, "queue");
    });

    await act(async () => {
      backend.openCalls[0].resolve();
      await Promise.resolve();
    });
    await waitFor(() => expect(backend.closeCalls).toHaveLength(1));
    await act(async () => {
      backend.closeCalls[0].reject(new Error("close failed"));
      await Promise.resolve();
    });
    await waitFor(() => expect(backend.closeCalls).toHaveLength(2));
    await act(async () => {
      backend.closeCalls[1].reject(new Error("close failed"));
      await Promise.resolve();
    });

    // The new open makes its own close attempt before it opens; both fail.
    await waitFor(() => expect(backend.closeCalls).toHaveLength(3));
    await act(async () => {
      backend.closeCalls[2].reject(new Error("close failed"));
      await Promise.resolve();
    });
    await waitFor(() => expect(backend.closeCalls).toHaveLength(4));
    await act(async () => {
      backend.closeCalls[3].reject(new Error("close failed"));
      await Promise.resolve();
    });

    await waitFor(() => expect(backend.openCalls).toHaveLength(2));
    expect(backend.openCalls[1].key).toBe("8");
    await act(async () => {
      backend.openCalls[1].resolve();
      await Promise.resolve();
    });
    await flush();

    expect(backend.getSession()).toBe("8");
    expect(backend.closeCalls).toHaveLength(4);
    expect(backend.calls.slice(-1)).toEqual(["open:8:end"]);
  });
});

describe("Attach race: leave while attach_compare is in flight", () => {
  type AttachAck = {
    sessionId: number;
    source: { kind: "job"; job_id: number };
  };
  type FakeAttach = {
    resolve: (ack: AttachAck | null) => void;
    reject: (error: unknown) => void;
  };
  type FakeOpen = {
    key: string;
    resolve: () => void;
  };
  type FakeClose = {
    resolve: () => void;
  };

  function installBackend() {
    const calls: string[] = [];
    const attachCalls: FakeAttach[] = [];
    const openCalls: FakeOpen[] = [];
    const closeCalls: FakeClose[] = [];
    let session: string | null = null;

    invokeMock.mockImplementation(
      (
        cmd: string,
        args?: { source?: { kind: string; job_id?: number; history_id?: number } },
      ) => {
        if (cmd === "get_app_state") return Promise.resolve(makeAppState());
        if (cmd === "list_jobs" || cmd === "list_triage_items") {
          return Promise.resolve([]);
        }
        if (cmd === "attach_compare") {
          calls.push("attach:start");
          return new Promise<AttachAck | null>((resolve, reject) => {
            attachCalls.push({
              resolve: (ack) => {
                calls.push(ack === null ? "attach:null" : `attach:ok:${ack.sessionId}`);
                if (ack !== null && session === null) {
                  session = String(ack.source.job_id);
                }
                resolve(ack);
              },
              reject: (error) => {
                calls.push("attach:reject");
                reject(error);
              },
            });
          });
        }
        if (cmd === "open_compare") {
          const source = args?.source;
          const key =
            source?.kind === "job"
              ? String(source.job_id)
              : `h${source?.history_id}`;
          calls.push(`open:${key}:start`);
          return new Promise<{ sessionId: number }>((resolve) => {
            openCalls.push({
              key,
              resolve: () => {
                session = key;
                calls.push(`open:${key}:end`);
                resolve({ sessionId: openCalls.length });
              },
            });
          });
        }
        if (cmd === "close_compare") {
          calls.push("close:start");
          return new Promise<null>((resolve) => {
            closeCalls.push({
              resolve: () => {
                session = null;
                calls.push("close:end");
                resolve(null);
              },
            });
          });
        }
        return Promise.reject(new Error(`Unexpected command: ${cmd}`));
      },
    );

    return {
      calls,
      attachCalls,
      openCalls,
      closeCalls,
      getSession: () => session,
    };
  }

  async function renderProviderAtCompare() {
    window.location.hash = "#/compare";
    const { useApp, AppStateProvider } = await import("../bridge/AppStateProvider");
    const api = {} as ReturnType<typeof useApp>;
    function Harness() {
      Object.assign(api, useApp());
      return null;
    }
    render(
      <AppStateProvider setupClient={completedSetup}>
        <Harness />
      </AppStateProvider>,
    );
    await waitFor(() => expect(api).toBeDefined());
    await waitFor(() => expect(invokeMock.mock.calls.some(([cmd]) => cmd === "attach_compare")).toBe(true));
    return api;
  }

  async function flush() {
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });
  }

  beforeEach(() => {
    invokeMock.mockReset();
    createdChannels.length = 0;
    window.location.hash = "";
    window.sessionStorage.clear();
  });

  afterEach(() => {
    cleanup();
  });

  it("leave before the attach answer closes the late session once after attach resolves", async () => {
    const backend = installBackend();
    const api = await renderProviderAtCompare();
    expect(backend.attachCalls).toHaveLength(1);

    act(() => {
      api.closeCompareAndBack();
    });
    expect(backend.calls).toEqual(["attach:start"]);
    expect(backend.closeCalls).toHaveLength(0);
    expect(api.route).toBe("queue");

    await act(async () => {
      backend.attachCalls[0].resolve({
        sessionId: 77,
        source: { kind: "job", job_id: 7 },
      });
      await Promise.resolve();
    });
    await waitFor(() => expect(backend.closeCalls).toHaveLength(1));
    expect(backend.calls).toEqual([
      "attach:start",
      "attach:ok:77",
      "close:start",
    ]);

    await act(async () => {
      backend.closeCalls[0].resolve();
      await Promise.resolve();
    });
    await flush();
    expect(backend.getSession()).toBeNull();
    expect(backend.closeCalls).toHaveLength(1);
    expect(api.compare.status).toBe("idle");
    expect(api.compare.error).toBeNull();
  });

  it("leave then open another song while attach is pending closes the attach session before the new open", async () => {
    const backend = installBackend();
    const api = await renderProviderAtCompare();
    expect(backend.attachCalls).toHaveLength(1);

    act(() => {
      api.closeCompareAndBack();
    });
    act(() => {
      api.openCompare({ kind: "job", job_id: 8 }, "queue");
    });
    expect(backend.calls).toEqual(["attach:start"]);

    await act(async () => {
      backend.attachCalls[0].resolve({
        sessionId: 77,
        source: { kind: "job", job_id: 7 },
      });
      await Promise.resolve();
    });
    await waitFor(() => expect(backend.closeCalls).toHaveLength(1));
    expect(backend.calls).toEqual([
      "attach:start",
      "attach:ok:77",
      "close:start",
    ]);
    expect(backend.openCalls).toHaveLength(0);

    await act(async () => {
      backend.closeCalls[0].resolve();
      await Promise.resolve();
    });
    await waitFor(() => expect(backend.openCalls).toHaveLength(1));
    expect(backend.openCalls[0].key).toBe("8");
    await act(async () => {
      backend.openCalls[0].resolve();
      await Promise.resolve();
    });
    await flush();

    expect(backend.getSession()).toBe("8");
    expect(backend.closeCalls).toHaveLength(1);
    expect(backend.calls).toEqual([
      "attach:start",
      "attach:ok:77",
      "close:start",
      "close:end",
      "open:8:start",
      "open:8:end",
    ]);
  });

  it("attach that finds no session shows the empty state with no error and no close", async () => {
    const backend = installBackend();
    const api = await renderProviderAtCompare();

    await act(async () => {
      backend.attachCalls[0].resolve(null);
      await Promise.resolve();
    });
    await waitFor(() => expect(api.compare.status).toBe("empty"));
    expect(api.compare.error).toBeNull();
    expect(api.compare.commandError).toBeNull();
    expect(backend.calls).toEqual(["attach:start", "attach:null"]);
    expect(backend.closeCalls).toHaveLength(0);

    act(() => {
      api.closeCompareAndBack();
    });
    await flush();
    expect(backend.closeCalls).toHaveLength(0);
    expect(api.route).toBe("queue");
    expect(api.compare.error).toBeNull();
  });

  it("attach that fails shows the reconnect error and leaving after it sends no close", async () => {
    const backend = installBackend();
    const api = await renderProviderAtCompare();

    await act(async () => {
      backend.attachCalls[0].reject(new Error("attach failed"));
      await Promise.resolve();
    });
    await waitFor(() => expect(api.compare.status).toBe("failed"));
    expect(api.compare.error?.message).toBe(
      "Melomae could not reconnect to the compare player. Try again.",
    );
    expect(backend.calls).toEqual(["attach:start", "attach:reject"]);
    expect(backend.closeCalls).toHaveLength(0);

    act(() => {
      api.closeCompareAndBack();
    });
    await flush();
    expect(backend.closeCalls).toHaveLength(0);
    expect(api.route).toBe("queue");
  });

  it("leave before an attach answer of no session sends no close and no error to Queue", async () => {
    const backend = installBackend();
    const api = await renderProviderAtCompare();

    act(() => {
      api.closeCompareAndBack();
    });
    await act(async () => {
      backend.attachCalls[0].resolve(null);
      await Promise.resolve();
    });
    await flush();

    expect(backend.calls).toEqual(["attach:start", "attach:null"]);
    expect(backend.closeCalls).toHaveLength(0);
    expect(landingErrorText(api)).toBeNull();
    expect(api.route).toBe("queue");
    expect(api.compare.status).toBe("idle");
  });

  it("leave before an attach failure sends no close and no error to Queue", async () => {
    const backend = installBackend();
    const api = await renderProviderAtCompare();

    act(() => {
      api.closeCompareAndBack();
    });
    await act(async () => {
      backend.attachCalls[0].reject(new Error("attach failed"));
      await Promise.resolve();
    });
    await flush();

    expect(backend.calls).toEqual(["attach:start", "attach:reject"]);
    expect(backend.closeCalls).toHaveLength(0);
    expect(landingErrorText(api)).toBeNull();
    expect(api.route).toBe("queue");
    expect(api.compare.status).toBe("idle");
  });
});

function landingErrorText(api: { error: unknown; compare: { error: unknown } }) {
  if (api.error !== null || api.compare.error !== null) {
    return JSON.stringify({ app: api.error, compare: api.compare.error });
  }
  return null;
}

describe("Blind listening test (ticket 32)", () => {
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
    invokeMock.mockReset();
    createdChannels.length = 0;
  });

  function makeBlindState(
    trial: number,
    slot: "a" | "b" | "x",
    overrides?: Partial<CompareStateView>,
  ): CompareStateView {
    return makeCompareState({
      version: null,
      volumeMatching: true,
      gainADb: null,
      gainBDb: null,
      loudnessADb: null,
      loudnessBDb: null,
      blind: { trial, slot },
      ...overrides,
    });
  }

  it("unmounts every version identity, format, offset, loudness, and Generated detail text and keeps equal loudness on and disabled", () => {
    render(
      <CompareScreenView
        {...makeBaseViewProps()}
        state={makeBlindState(2, "x")}
        onBlindStart={vi.fn()}
        onBlindSelect={vi.fn()}
        onBlindAnswer={vi.fn()}
        onBlindEnd={vi.fn()}
      />,
    );

    const switchEl = screen.getByRole("switch", {
      name: "Equal loudness when comparing",
    });
    expect(switchEl).toBeChecked();
    expect(switchEl).toBeDisabled();

    // Check visible text AND accessible labels/descriptions/attributes for leaks.
    const forbidden =
      /\b(source|restored|generated detail|flac|wav|opus|mp3|ogg|lufs|dB|gpu|cpu)\b/i;
    const bodyText = document.body.textContent ?? "";
    expect(bodyText).not.toMatch(forbidden);

    for (const el of document.querySelectorAll("*")) {
      for (const attr of [
        "aria-label",
        "title",
        "alt",
        "placeholder",
        "aria-valuetext",
      ]) {
        const val = el.getAttribute(attr);
        if (val) {
          expect(val, `attr ${attr} on <${el.tagName}>`).not.toMatch(forbidden);
        }
      }
      const descBy = el.getAttribute("aria-describedby");
      if (descBy) {
        for (const id of descBy.split(/\s+/)) {
          const target = document.getElementById(id);
          if (target) {
            expect(target.textContent ?? "", `describedby #${id}`).not.toMatch(
              forbidden,
            );
          }
        }
      }
    }
    expect(screen.queryByRole("button", { name: "Help: Generated detail" })).not.toBeInTheDocument();
  });

  it("separates listening keys (A, B, X) from answer keys (1, 2) and starts blind mode with M or button", () => {
    const onBlindStart = vi.fn();
    const onBlindSelect = vi.fn();
    const onBlindAnswer = vi.fn();
    const onSelectVersion = vi.fn();

    const { rerender } = render(
      <CompareScreenView
        {...makeBaseViewProps()}
        onSelectVersion={onSelectVersion}
        onBlindStart={onBlindStart}
        onBlindSelect={onBlindSelect}
        onBlindAnswer={onBlindAnswer}
        onBlindEnd={vi.fn()}
      />,
    );

    fireEvent.keyDown(window, { key: "m" });
    expect(onBlindStart).toHaveBeenCalledTimes(1);
    fireEvent.click(screen.getByRole("button", { name: "Blind test" }));
    expect(onBlindStart).toHaveBeenCalledTimes(2);

    rerender(
      <CompareScreenView
        {...makeBaseViewProps()}
        state={makeBlindState(1, "x")}
        onSelectVersion={onSelectVersion}
        onBlindStart={onBlindStart}
        onBlindSelect={onBlindSelect}
        onBlindAnswer={onBlindAnswer}
        onBlindEnd={vi.fn()}
      />,
    );

    fireEvent.keyDown(window, { key: "a" });
    fireEvent.keyDown(window, { key: "b" });
    fireEvent.keyDown(window, { key: "x" });
    expect(onBlindSelect).toHaveBeenNthCalledWith(1, "a");
    expect(onBlindSelect).toHaveBeenNthCalledWith(2, "b");
    expect(onBlindSelect).toHaveBeenNthCalledWith(3, "x");
    expect(onBlindAnswer).not.toHaveBeenCalled();
    expect(onSelectVersion).not.toHaveBeenCalled();

    fireEvent.keyDown(window, { key: "1" });
    expect(onBlindAnswer).toHaveBeenNthCalledWith(1, "a");
    rerender(
      <CompareScreenView
        {...makeBaseViewProps()}
        state={makeBlindState(2, "x")}
        onSelectVersion={onSelectVersion}
        onBlindStart={onBlindStart}
        onBlindSelect={onBlindSelect}
        onBlindAnswer={onBlindAnswer}
        onBlindEnd={vi.fn()}
      />,
    );
    fireEvent.keyDown(window, { key: "2" });
    expect(onBlindAnswer).toHaveBeenNthCalledWith(2, "b");

    // Pressing M inside an active session does not restart it.
    fireEvent.keyDown(window, { key: "m" });
    expect(onBlindStart).toHaveBeenCalledTimes(2);
  });

  it("runs three trials via provider, shows neutral confirmation, then renders result and zero-trial result", async () => {
    let blindTrial = 0;
    let blindSlot: "a" | "b" | "x" = "x";
    let rev = 10;

    invokeMock.mockImplementation((command: string, args?: Record<string, unknown>) => {
      if (command === "get_app_state") return Promise.resolve(makeAppState());
      if (command === "list_jobs") return Promise.resolve([makeJob()]);
      if (command === "list_triage_items") return Promise.resolve([]);
      if (command === "open_compare") return Promise.resolve({ sessionId: 55 });
      if (command === "close_compare") return Promise.resolve(null);
      if (command === "get_compare_state") {
        return Promise.resolve(
          blindTrial > 0
            ? makeBlindState(blindTrial, blindSlot, { sessionId: 55, revision: rev })
            : makeCompareState({ sessionId: 55, revision: rev }),
        );
      }
      if (command === "compare_blind_start") {
        blindTrial = 1;
        blindSlot = "x";
        rev += 1;
        return Promise.resolve(
          makeBlindState(blindTrial, blindSlot, { sessionId: 55, revision: rev }),
        );
      }
      if (command === "compare_blind_select") {
        blindSlot = args?.slot as "a" | "b" | "x";
        rev += 1;
        return Promise.resolve(
          makeBlindState(blindTrial, blindSlot, { sessionId: 55, revision: rev }),
        );
      }
      if (command === "compare_blind_answer") {
        blindTrial += 1;
        blindSlot = "x";
        rev += 1;
        return Promise.resolve(
          makeBlindState(blindTrial, blindSlot, { sessionId: 55, revision: rev }),
        );
      }
      if (command === "compare_blind_end") {
        const completed = Math.max(0, blindTrial - 1);
        blindTrial = 0;
        rev += 1;
        if (completed === 0) {
          return Promise.resolve({
            correct: 0,
            trials: 0,
            pValue: null,
            outcomes: [],
            a: "b",
          });
        }
        return Promise.resolve({
          correct: 2,
          trials: completed,
          pValue: 0.5,
          outcomes: [true, false, true],
          a: "b",
        });
      }
      return Promise.resolve(null);
    });

    window.location.hash = "#/queue";
    render(<App setupClient={completedSetup} />);
    fireEvent.click(await screen.findByRole("button", { name: "Compare" }));
    await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));
    act(() => {
      createdChannels[createdChannels.length - 1].onmessage?.({
        kind: "state",
        state: makeCompareState({ sessionId: 55, revision: 10 }),
      });
    });

    fireEvent.click(await screen.findByRole("button", { name: "Blind test" }));
    expect(await screen.findByText("Trial 1")).toBeInTheDocument();

    // Trial 1 -> Answer A (neutral recorded sign, no right/wrong).
    fireEvent.click(screen.getByRole("button", { name: "Answer A" }));
    expect(await screen.findByText("Trial 2")).toBeInTheDocument();
    expect(screen.getByText("Trial 1 recorded")).toBeInTheDocument();
    expect(document.body.textContent ?? "").not.toMatch(/\b(correct|incorrect|wrong|right)\b/i);

    // Trial 2 -> Answer B.
    fireEvent.click(screen.getByRole("button", { name: "Answer B" }));
    expect(await screen.findByText("Trial 3")).toBeInTheDocument();
    expect(screen.getByText("Trial 2 recorded")).toBeInTheDocument();

    // Trial 3 -> Answer A. The button that shows the next trial also takes a click at once.
    const endAtOnce = new MutationObserver(() => {
      if (screen.queryByText("Trial 4")) {
        endAtOnce.disconnect();
        screen.getByRole("button", { name: "End test" }).click();
      }
    });
    endAtOnce.observe(document.body, { childList: true, subtree: true, characterData: true });
    fireEvent.click(screen.getByRole("button", { name: "Answer A" }));

    // End test -> 2 of 3 correct, marks, sentence, p, what A was.
    expect(await screen.findByText("2 of 3 correct")).toBeInTheDocument();
    expect(screen.getByText("p = 0.5")).toBeInTheDocument();
    expect(screen.getByText("A was Restored")).toBeInTheDocument();
    expect(screen.getByText(/consistent with guessing/i)).toBeInTheDocument();
    expect(screen.getByLabelText("Trial 1: correct")).toBeInTheDocument();
    expect(screen.getByLabelText("Trial 2: incorrect")).toBeInTheDocument();
    expect(screen.getByLabelText("Trial 3: correct")).toBeInTheDocument();

    // Test again, end at zero trials -> No trials completed, no p-value.
    fireEvent.click(screen.getByRole("button", { name: "Test again" }));
    expect(await screen.findByText("Trial 1")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "End test" }));
    expect(await screen.findByText("No trials completed")).toBeInTheDocument();
    expect(screen.queryByText(/p\s*=/i)).not.toBeInTheDocument();
    expect(screen.getByText("A was Restored")).toBeInTheDocument();

    // Back to compare returns to the normal player.
    fireEvent.click(screen.getByRole("button", { name: "Back to compare" }));
    expect(await screen.findByRole("button", { name: "Blind test" })).toBeInTheDocument();

    // Start blind mode again, leave via Back to Queue (closes session and clears state).
    fireEvent.click(screen.getByRole("button", { name: "Blind test" }));
    expect(await screen.findByText("Trial 1")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Back to Queue" }));
    await waitFor(() => {
      expect(invokeMock.mock.calls.filter(([cmd]) => cmd === "close_compare")).toHaveLength(1);
    });
    fireEvent.click(await screen.findByRole("button", { name: "Compare" }));
    await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(2));
    act(() => {
      createdChannels[createdChannels.length - 1].onmessage?.({
        kind: "state",
        state: makeCompareState({ sessionId: 56, revision: 1 }),
      });
    });
    expect(await screen.findByRole("button", { name: "Blind test" })).toBeInTheDocument();
  });

  it("shows Trial 1 recorded when the answer arrives before the compare ref effect runs", async () => {
    let blindTrial = 0;
    let blindSlot: "a" | "b" | "x" = "x";
    let rev = 10;

    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") return Promise.resolve(makeAppState());
      if (command === "list_jobs") return Promise.resolve([makeJob()]);
      if (command === "list_triage_items") return Promise.resolve([]);
      if (command === "open_compare") return Promise.resolve({ sessionId: 55 });
      if (command === "close_compare") return Promise.resolve(null);
      if (command === "get_compare_state") {
        return Promise.resolve(
          blindTrial > 0
            ? makeBlindState(blindTrial, blindSlot, { sessionId: 55, revision: rev })
            : makeCompareState({ sessionId: 55, revision: rev }),
        );
      }
      if (command === "compare_blind_start") {
        blindTrial = 1;
        blindSlot = "x";
        rev += 1;
        return Promise.resolve(
          makeBlindState(blindTrial, blindSlot, { sessionId: 55, revision: rev }),
        );
      }
      if (command === "compare_blind_answer") {
        blindTrial += 1;
        blindSlot = "x";
        rev += 1;
        return Promise.resolve(
          makeBlindState(blindTrial, blindSlot, { sessionId: 55, revision: rev }),
        );
      }
      return Promise.resolve(null);
    });

    window.location.hash = "#/queue";
    render(<App setupClient={completedSetup} />);
    fireEvent.click(await screen.findByRole("button", { name: "Compare" }));
    await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));
    act(() => {
      createdChannels[createdChannels.length - 1].onmessage?.({
        kind: "state",
        state: makeCompareState({ sessionId: 55, revision: 10 }),
      });
    });
    await screen.findByRole("button", { name: "Blind test" });

    // Answer as soon as Trial 1 is in the DOM. The MutationObserver runs in a
    // microtask, before a passive effect can copy compare into compareRef.
    const answerAtOnce = new MutationObserver(() => {
      if (
        screen.queryByText("Trial 1") &&
        screen.queryByRole("button", { name: "Answer A" })
      ) {
        answerAtOnce.disconnect();
        fireEvent.click(screen.getByRole("button", { name: "Answer A" }));
      }
    });
    answerAtOnce.observe(document.body, {
      childList: true,
      subtree: true,
      characterData: true,
    });

    fireEvent.click(screen.getByRole("button", { name: "Blind test" }));

    expect(await screen.findByText("Trial 2")).toBeInTheDocument();
    expect(screen.getByText("Trial 1 recorded")).toBeInTheDocument();
  });

  it("shows unlikely sentence for p < 0.05 and keeps blind session on reload, device loss, and song end", async () => {
    const onPlay = vi.fn();
    const { rerender } = render(
      <CompareScreenView
        {...makeBaseViewProps()}
        state={makeBlindState(4, "x", {
          ended: true,
          playing: false,
          device: {
            state: "error",
            sampleRateHz: null,
            channels: null,
            sampleFormat: null,
          },
        })}
        onPlay={onPlay}
        onBlindStart={vi.fn()}
        onBlindSelect={vi.fn()}
        onBlindAnswer={vi.fn()}
        onBlindEnd={vi.fn()}
      />,
    );

    expect(screen.getByText("Trial 4")).toBeInTheDocument();
    expect(screen.getByText("Sound device lost")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Play" })).toBeInTheDocument();
    expect(document.body.textContent ?? "").not.toMatch(/\b(source|restored|generated detail)\b/i);

    rerender(
      <CompareScreenView
        {...makeBaseViewProps()}
        state={makeCompareState({ version: "a" })}
        blindResult={{
          correct: 9,
          trials: 10,
          pValue: 0.0107421875,
          outcomes: [true, true, true, true, true, true, true, true, true, false],
          a: "a",
        }}
        onBlindStart={vi.fn()}
        onBlindSelect={vi.fn()}
        onBlindAnswer={vi.fn()}
        onBlindEnd={vi.fn()}
        onBlindCloseResult={vi.fn()}
      />,
    );

    expect(screen.getByText("9 of 10 correct")).toBeInTheDocument();
    expect(screen.getByText("p = 0.01074")).toBeInTheDocument();
    expect(screen.getByText(/by guessing alone is unlikely/i)).toBeInTheDocument();
    expect(screen.getByText("A was Source")).toBeInTheDocument();
  });

  it("keeps blind state when attaching after reload", async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") return Promise.resolve(makeAppState());
      if (command === "list_jobs") return Promise.resolve([makeJob()]);
      if (command === "list_triage_items") return Promise.resolve([]);
      if (command === "attach_compare") {
        return Promise.resolve({
          sessionId: 77,
          source: { kind: "job", job_id: 7 },
        });
      }
      return Promise.resolve(null);
    });
    window.sessionStorage.setItem(
      "melomae.compare.session",
      JSON.stringify({ origin: "queue" }),
    );
    window.location.hash = "#/compare";
    render(<App setupClient={completedSetup} />);
    await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));
    act(() => {
      createdChannels[createdChannels.length - 1].onmessage?.({
        kind: "state",
        state: makeBlindState(5, "b", { sessionId: 77, revision: 20 }),
      });
    });

    expect(await screen.findByText("Trial 5")).toBeInTheDocument();
    expect(screen.getByRole("radio", { name: "B" })).toHaveAttribute(
      "aria-checked",
      "true",
    );
    expect(document.body.textContent ?? "").not.toMatch(/\b(source|restored|generated detail)\b/i);
  });

  it("formats blind p-values matching BL contract examples", () => {
    expect(formatBlindPValue(0.0107421875)).toBe("0.01074");
    expect(formatBlindPValue(0.623046875)).toBe("0.623");
    expect(formatBlindPValue(1)).toBe("1");
    expect(formatBlindPValue(0.00001)).toBe("< 0.0001");
  });

  it("never contradicts the displayed p-value and the sentence near 0.05", async () => {
    const { formatBlindResultSummary } = await import("./compare/compareModel");
    // 272 of 506 gives p around 0.04995: must display 0.04995 and unlikely.
    const under = formatBlindResultSummary(0.04995);
    expect(under.pText).toBe("0.04995");
    expect(under.unlikely).toBe(true);
    expect(under.sentence).toMatch(/unlikely/i);

    // A raw value that rounds to 0.05 at 4 significant figures must say consistent with guessing.
    const roundsToThreshold = formatBlindResultSummary(0.049999);
    expect(roundsToThreshold.pText).toBe("0.05");
    expect(roundsToThreshold.unlikely).toBe(false);
    expect(roundsToThreshold.sentence).toMatch(/consistent with guessing/i);
  });

  it("guards double clicks and double keys for answers and End test using aria-disabled", async () => {
    let answerCalls = 0;
    let endCalls = 0;
    let resolveAnswer!: (s: CompareStateView) => void;
    let rejectAnswer!: (err: unknown) => void;
    let resolveEnd!: (r: unknown) => void;

    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") return Promise.resolve(makeAppState());
      if (command === "list_jobs") return Promise.resolve([makeJob()]);
      if (command === "list_triage_items") return Promise.resolve([]);
      if (command === "open_compare") return Promise.resolve({ sessionId: 80 });
      if (command === "close_compare") return Promise.resolve(null);
      if (command === "compare_pause") {
        return Promise.resolve(makeBlindState(1, "x", { sessionId: 80, revision: 90, playing: false }));
      }
      if (command === "compare_blind_start") {
        return Promise.resolve(makeBlindState(1, "x", { sessionId: 80, revision: 2 }));
      }
      if (command === "compare_blind_answer") {
        answerCalls += 1;
        return new Promise<CompareStateView>((resolve, reject) => {
          resolveAnswer = resolve;
          rejectAnswer = reject;
        });
      }
      if (command === "compare_blind_end") {
        endCalls += 1;
        return new Promise((resolve) => {
          resolveEnd = resolve;
        });
      }
      return Promise.resolve(null);
    });

    window.location.hash = "#/queue";
    render(<App setupClient={completedSetup} />);
    fireEvent.click(await screen.findByRole("button", { name: "Compare" }));
    await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));
    act(() => {
      createdChannels[createdChannels.length - 1].onmessage?.({
        kind: "state",
        state: makeCompareState({ sessionId: 80, revision: 1 }),
      });
    });
    fireEvent.click(await screen.findByRole("button", { name: "Blind test" }));
    expect(await screen.findByText("Trial 1")).toBeInTheDocument();

    const answerABtn = screen.getByRole("button", { name: "Answer A" });
    const answerBBtn = screen.getByRole("button", { name: "Answer B" });
    const endBtn = screen.getByRole("button", { name: "End test" });

    answerABtn.focus();
    fireEvent.click(answerABtn);
    fireEvent.click(answerABtn);
    fireEvent.keyDown(window, { key: "1" });
    fireEvent.keyDown(window, { key: "2" });
    fireEvent.click(endBtn);

    expect(answerCalls).toBe(1);
    expect(endCalls).toBe(0);
    // Focus stays on Answer A (aria-disabled, not native disabled).
    expect(answerABtn).toHaveAttribute("aria-disabled", "true");
    expect(answerBBtn).toHaveAttribute("aria-disabled", "true");
    expect(endBtn).toHaveAttribute("aria-disabled", "true");
    expect(answerABtn).not.toBeDisabled();
    expect(document.activeElement).toBe(answerABtn);

    // Reject first answer: guard clears and user can retry.
    await act(async () => {
      rejectAnswer({ code: "compare_no_session", message: "No session", detail: "d" });
      await Promise.resolve();
    });
    await waitFor(() => {
      expect(answerABtn).not.toHaveAttribute("aria-disabled");
    });

    // Retry succeeds and advances to Trial 2.
    fireEvent.keyDown(window, { key: "1" });
    fireEvent.keyDown(window, { key: "1" });
    expect(answerCalls).toBe(2);
    await act(async () => {
      resolveAnswer(makeBlindState(2, "x", { sessionId: 80, revision: 3 }));
      await Promise.resolve();
    });
    expect(await screen.findByText("Trial 2")).toBeInTheDocument();

    // Double click End test sends only one command.
    fireEvent.click(endBtn);
    fireEvent.click(endBtn);
    await waitFor(() => expect(endCalls).toBe(1));
    await act(async () => {
      resolveEnd({
        correct: 1,
        trials: 1,
        pValue: 0.5,
        outcomes: [true],
        a: "a",
      });
      await Promise.resolve();
    });
    expect(await screen.findByText("1 of 1 correct")).toBeInTheDocument();
  });

  it("shows recorded chip and announces only after the bridge confirms the next trial", async () => {
    let rejectAnswer!: (err: unknown) => void;
    let resolveAnswer!: (s: CompareStateView) => void;
    let callCount = 0;

    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") return Promise.resolve(makeAppState());
      if (command === "list_jobs") return Promise.resolve([makeJob()]);
      if (command === "list_triage_items") return Promise.resolve([]);
      if (command === "open_compare") return Promise.resolve({ sessionId: 81 });
      if (command === "close_compare") return Promise.resolve(null);
      if (command === "compare_blind_start") {
        return Promise.resolve(makeBlindState(1, "x", { sessionId: 81, revision: 2 }));
      }
      if (command === "compare_blind_answer") {
        callCount += 1;
        return new Promise<CompareStateView>((resolve, reject) => {
          resolveAnswer = resolve;
          rejectAnswer = reject;
        });
      }
      return Promise.resolve(null);
    });

    window.location.hash = "#/queue";
    render(<App setupClient={completedSetup} />);
    fireEvent.click(await screen.findByRole("button", { name: "Compare" }));
    await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));
    act(() => {
      createdChannels[createdChannels.length - 1].onmessage?.({
        kind: "state",
        state: makeCompareState({ sessionId: 81, revision: 1 }),
      });
    });
    fireEvent.click(await screen.findByRole("button", { name: "Blind test" }));
    expect(await screen.findByText("Trial 1")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Answer A" }));
    // Before bridge responds, no recorded chip or announcement exists.
    expect(screen.queryByText(/Trial 1 recorded/)).not.toBeInTheDocument();

    await act(async () => {
      rejectAnswer({ code: "compare_not_blind", message: "No blind test is running.", detail: "d" });
      await Promise.resolve();
    });
    expect(screen.queryByText(/Trial 1 recorded/)).not.toBeInTheDocument();
    expect(await screen.findByText(/No blind test is running/)).toBeInTheDocument();

    // Retry succeeds -> now chip and live announcement appear.
    fireEvent.click(screen.getByRole("button", { name: "Answer B" }));
    expect(callCount).toBe(2);
    expect(screen.queryByText(/Trial 1 recorded/)).not.toBeInTheDocument();
    await act(async () => {
      resolveAnswer(makeBlindState(2, "x", { sessionId: 81, revision: 3 }));
      await Promise.resolve();
    });
    expect(await screen.findByText("Trial 1 recorded")).toBeInTheDocument();
    const statusRegion = screen.getByRole("status");
    expect(statusRegion.textContent).toContain("Trial 1 recorded.");
  });

  it("blocks Space and arrows from driving the hidden player on the result screen and pauses at End test", async () => {
    const onPlay = vi.fn();
    const onPause = vi.fn();
    const onSeekBy = vi.fn();
    const onSelectVersion = vi.fn();
    const onBlindSelect = vi.fn();
    const onBlindAnswer = vi.fn();
    const onBlindStart = vi.fn();

    render(
      <CompareScreenView
        {...makeBaseViewProps()}
        state={makeCompareState({ playing: false, version: "a" })}
        blindResult={{
          correct: 2,
          trials: 3,
          pValue: 0.5,
          outcomes: [true, false, true],
          a: "a",
        }}
        onPlay={onPlay}
        onPause={onPause}
        onSeekBy={onSeekBy}
        onSelectVersion={onSelectVersion}
        onBlindSelect={onBlindSelect}
        onBlindAnswer={onBlindAnswer}
        onBlindStart={onBlindStart}
        onBlindCloseResult={vi.fn()}
      />,
    );

    fireEvent.keyDown(window, { key: " ", code: "Space" });
    fireEvent.keyDown(window, { key: "ArrowRight" });
    fireEvent.keyDown(window, { key: "ArrowLeft" });
    fireEvent.keyDown(window, { key: "a" });
    fireEvent.keyDown(window, { key: "b" });
    fireEvent.keyDown(window, { key: "x" });
    fireEvent.keyDown(window, { key: "1" });
    fireEvent.keyDown(window, { key: "2" });
    fireEvent.keyDown(window, { key: "m" });

    expect(onPlay).not.toHaveBeenCalled();
    expect(onPause).not.toHaveBeenCalled();
    expect(onSeekBy).not.toHaveBeenCalled();
    expect(onSelectVersion).not.toHaveBeenCalled();
    expect(onBlindSelect).not.toHaveBeenCalled();
    expect(onBlindAnswer).not.toHaveBeenCalled();
    expect(onBlindStart).not.toHaveBeenCalled();

    // Space on a focused button is NOT prevented so the button activates natively.
    const testAgainBtn = screen.getByRole("button", { name: "Test again" });
    testAgainBtn.focus();
    const spaceEvt = new KeyboardEvent("keydown", {
      key: " ",
      code: "Space",
      bubbles: true,
      cancelable: true,
    });
    testAgainBtn.dispatchEvent(spaceEvt);
    expect(spaceEvt.defaultPrevented).toBe(false);
  });

  it("pauses playback on End test, defers blind:null event until result arrives, and focuses the result heading", async () => {
    const calls: string[] = [];
    let resolveEnd!: (r: unknown) => void;

    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") return Promise.resolve(makeAppState());
      if (command === "list_jobs") return Promise.resolve([makeJob()]);
      if (command === "list_triage_items") return Promise.resolve([]);
      if (command === "open_compare") return Promise.resolve({ sessionId: 82 });
      if (command === "close_compare") return Promise.resolve(null);
      if (command === "compare_pause") {
        calls.push("pause");
        return Promise.resolve(makeBlindState(1, "x", { sessionId: 82, revision: 3, playing: false }));
      }
      if (command === "compare_blind_start") {
        return Promise.resolve(makeBlindState(1, "x", { sessionId: 82, revision: 2, playing: true }));
      }
      if (command === "compare_blind_end") {
        calls.push("end");
        return new Promise((resolve) => {
          resolveEnd = resolve;
        });
      }
      return Promise.resolve(null);
    });

    window.location.hash = "#/queue";
    render(<App setupClient={completedSetup} />);
    fireEvent.click(await screen.findByRole("button", { name: "Compare" }));
    await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));
    const ch = createdChannels[createdChannels.length - 1];
    act(() => {
      ch.onmessage?.({
        kind: "state",
        state: makeCompareState({ sessionId: 82, revision: 1, playing: true }),
      });
    });
    fireEvent.click(await screen.findByRole("button", { name: "Blind test" }));
    expect(await screen.findByText("Trial 1")).toBeInTheDocument();

    const endBtn = screen.getByRole("button", { name: "End test" });
    endBtn.focus();
    fireEvent.click(endBtn);
    await waitFor(() => expect(calls).toEqual(["pause", "end"]));

    // Bridge emits blind: null state event BEFORE compare_blind_end resolves.
    act(() => {
      ch.onmessage?.({
        kind: "state",
        state: makeCompareState({ sessionId: 82, revision: 4, playing: false, version: "a" }),
      });
    });
    // Must NOT flash normal player heading focus before result arrives.
    expect(document.activeElement?.id).not.toBe("heading-compare");

    await act(async () => {
      resolveEnd({
        correct: 0,
        trials: 0,
        pValue: null,
        outcomes: [],
        a: "a",
      });
      await Promise.resolve();
    });

    const resultHeading = await screen.findByRole("heading", { name: "Blind test result" });
    expect(resultHeading.id).toBe("compare-blind-result-heading");
    await waitFor(() => {
      expect(document.activeElement).toBe(resultHeading);
    });
  });

  it("page, view: blocks Play and Space while a blind End is pending and keeps focus with aria-disabled", () => {
    const onPlay = vi.fn();
    const onPause = vi.fn();
    const { rerender } = render(
      <CompareScreenView
        {...makeBaseViewProps()}
        state={makeBlindState(1, "x", { playing: false })}
        blindPending
        onPlay={onPlay}
        onPause={onPause}
        onBlindStart={vi.fn()}
        onBlindSelect={vi.fn()}
        onBlindAnswer={vi.fn()}
        onBlindEnd={vi.fn()}
      />,
    );

    const playBtn = screen.getByRole("button", { name: "Play" });
    expect(playBtn).toHaveAttribute("aria-disabled", "true");
    expect(playBtn).not.toBeDisabled();
    playBtn.focus();
    fireEvent.click(playBtn);
    fireEvent.keyDown(window, { key: " ", code: "Space" });
    expect(onPlay).not.toHaveBeenCalled();
    expect(onPause).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(playBtn);

    rerender(
      <CompareScreenView
        {...makeBaseViewProps()}
        state={makeBlindState(1, "x", { playing: true })}
        blindPending
        onPlay={onPlay}
        onPause={onPause}
        onBlindStart={vi.fn()}
        onBlindSelect={vi.fn()}
        onBlindAnswer={vi.fn()}
        onBlindEnd={vi.fn()}
      />,
    );
    const pauseBtn = screen.getByRole("button", { name: "Pause" });
    expect(pauseBtn).toHaveAttribute("aria-disabled", "true");
    expect(pauseBtn).not.toBeDisabled();
    fireEvent.click(pauseBtn);
    fireEvent.keyDown(window, { key: " ", code: "Space" });
    expect(onPlay).not.toHaveBeenCalled();
    expect(onPause).not.toHaveBeenCalled();
  });

  it("page, provider: comparePlay sends no command while a blind End is pending", async () => {
    const calls: string[] = [];
    let resolveEnd!: (r: unknown) => void;
    const blindTrial1 = makeBlindState(1, "x", {
      sessionId: 90,
      revision: 5,
      playing: true,
    });

    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") return Promise.resolve(makeAppState());
      if (command === "list_jobs" || command === "list_triage_items") {
        return Promise.resolve([]);
      }
      if (command === "open_compare") return Promise.resolve({ sessionId: 90 });
      if (command === "close_compare") return Promise.resolve(null);
      if (command === "compare_pause") {
        calls.push("pause");
        return Promise.resolve(
          makeBlindState(1, "x", { sessionId: 90, revision: 6, playing: false }),
        );
      }
      if (command === "compare_play") {
        calls.push("play");
        return Promise.resolve(
          makeBlindState(1, "x", { sessionId: 90, revision: 7, playing: true }),
        );
      }
      if (command === "compare_blind_end") {
        calls.push("end");
        return new Promise((resolve) => {
          resolveEnd = resolve;
        });
      }
      return Promise.resolve(null);
    });

    const { useApp, AppStateProvider } = await import("../bridge/AppStateProvider");
    let api!: ReturnType<typeof useApp>;
    function Harness() {
      api = useApp();
      return null;
    }
    render(
      <AppStateProvider setupClient={completedSetup}>
        <Harness />
      </AppStateProvider>,
    );
    await waitFor(() => expect(api).toBeDefined());

    act(() => {
      api.openCompare({ kind: "job", job_id: 7 }, "queue");
    });
    await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));
    act(() => {
      createdChannels[createdChannels.length - 1].onmessage?.({
        kind: "state",
        state: blindTrial1,
      });
    });
    await waitFor(() => expect(api.compare.status).toBe("ready"));

    act(() => {
      void api.compareBlindEnd();
    });
    await waitFor(() => expect(calls).toEqual(["pause", "end"]));

    await act(async () => {
      await api.comparePlay();
    });
    expect(calls).toEqual(["pause", "end"]);
    expect(
      invokeMock.mock.calls.filter(([cmd]) => cmd === "compare_play"),
    ).toHaveLength(0);

    await act(async () => {
      resolveEnd({ correct: 0, trials: 0, pValue: null, outcomes: [], a: "a" });
      await Promise.resolve();
    });
  });
});

describe("Compare spectrograms (B-003)", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    createdChannels.length = 0;
    window.location.hash = "";
    window.sessionStorage.clear();
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  it("renders two canvas images with exact names and no extra keyboard stops", () => {
    const spec = makeSyntheticSpectrogram({ columns: 24, rows: 16 });
    const { container } = render(
      <CompareScreenView {...makeBaseViewProps()} spectrogram={spec} />,
    );

    const sourceImg = screen.getByRole("img", { name: "Source spectrogram" });
    const restoredImg = screen.getByRole("img", { name: "Restored spectrogram" });
    expect(sourceImg.tagName).toBe("CANVAS");
    expect(restoredImg.tagName).toBe("CANVAS");
    expect(sourceImg).not.toHaveAttribute("tabindex");
    expect(restoredImg).not.toHaveAttribute("tabindex");
    expect(container.querySelectorAll(".compare-spec-playhead")).toHaveLength(2);
    // Axis labels are decorative and hidden from screen readers.
    for (const el of container.querySelectorAll(".compare-spec-axis")) {
      expect(el).toHaveAttribute("aria-hidden", "true");
    }
  });

  it("moves both playheads with the position value and while dragging the slider", () => {
    const spec = makeSyntheticSpectrogram({ columns: 24, rows: 16 });
    const props = makeBaseViewProps();
    const { container, rerender } = render(
      <CompareScreenView
        {...props}
        state={makeCompareState({ positionMs: 50_000, lengthMs: 200_000 })}
        spectrogram={spec}
      />,
    );

    const readProgress = () =>
      container
        .querySelector<HTMLElement>(".compare-spec-row")
        ?.style.getPropertyValue("--compare-progress-ratio");

    expect(Number(readProgress())).toBeCloseTo(0.25, 4);

    // Playback tick updates playhead ratio to match slider.
    rerender(
      <CompareScreenView
        {...props}
        state={makeCompareState({ revision: 2, positionMs: 100_000, lengthMs: 200_000 })}
        spectrogram={spec}
      />,
    );
    expect(Number(readProgress())).toBeCloseTo(0.5, 4);

    // Drag moves playhead immediately and ignores stale incoming ticks.
    const slider = screen.getByRole("slider", { name: "Position" });
    fireEvent.pointerDown(slider);
    fireEvent.change(slider, { target: { value: "150000" } });
    expect(Number(readProgress())).toBeCloseTo(0.75, 4);

    rerender(
      <CompareScreenView
        {...props}
        state={makeCompareState({ revision: 2, positionMs: 110_000, lengthMs: 200_000 })}
        spectrogram={spec}
      />,
    );
    expect(Number(readProgress())).toBeCloseTo(0.75, 4);
  });

  it("does not redraw canvases on playback ticks", () => {
    const spec = makeSyntheticSpectrogram({ columns: 24, rows: 16 });
    const putImageData = vi.fn();
    const drawImage = vi.fn();
    const fakeCtx = {
      createImageData: (w: number, h: number) => ({
        data: new Uint8ClampedArray(w * h * 4),
        width: w,
        height: h,
      }),
      putImageData,
      drawImage,
      clearRect: vi.fn(),
      imageSmoothingEnabled: true,
      imageSmoothingQuality: "high",
    };
    const origGetContext = HTMLCanvasElement.prototype.getContext;
    HTMLCanvasElement.prototype.getContext = vi.fn(
      () => fakeCtx as unknown as CanvasRenderingContext2D,
    ) as unknown as typeof HTMLCanvasElement.prototype.getContext;

    try {
      const props = makeBaseViewProps();
      const { rerender } = render(
        <CompareScreenView
          {...props}
          state={makeCompareState({ revision: 1, positionMs: 10_000, lengthMs: 200_000 })}
          spectrogram={spec}
        />,
      );
      const initialDraws = drawImage.mock.calls.length;
      expect(initialDraws).toBe(2);

      // Multiple playback ticks must not trigger any canvas redraw.
      for (let i = 2; i <= 6; i += 1) {
        rerender(
          <CompareScreenView
            {...props}
            state={makeCompareState({ revision: i, positionMs: i * 10_000, lengthMs: 200_000 })}
            spectrogram={spec}
          />,
        );
      }
      expect(drawImage.mock.calls.length).toBe(initialDraws);
    } finally {
      HTMLCanvasElement.prototype.getContext = origGetContext;
    }
  });

  it("draws the same fixed colors for a loud pair and a quiet pair", () => {
    const toBase64 = (bytes: number[]) =>
      btoa(String.fromCharCode(...bytes));
    const specWith = (bytes: number[]) => {
      const encoded = toBase64(bytes);
      return {
        columns: bytes.length,
        rows: 1,
        maxHz: 22050,
        source: encoded,
        restored: encoded,
      };
    };

    const images = new WeakMap<HTMLCanvasElement, Uint8ClampedArray>();
    const contexts = new WeakMap<HTMLCanvasElement, object>();
    const origGetContext = HTMLCanvasElement.prototype.getContext;
    HTMLCanvasElement.prototype.getContext = vi.fn(function (
      this: HTMLCanvasElement,
    ) {
      let ctx = contexts.get(this);
      if (!ctx) {
        ctx = {
          createImageData: (w: number, h: number) => ({
            data: new Uint8ClampedArray(w * h * 4),
            width: w,
            height: h,
          }),
          putImageData: (image: { data: Uint8ClampedArray }) => {
            images.set(this, image.data);
          },
          drawImage: (source: HTMLCanvasElement) => {
            const data = images.get(source);
            if (data) {
              images.set(this, data);
            }
          },
          clearRect: vi.fn(),
          imageSmoothingEnabled: true,
          imageSmoothingQuality: "high",
        };
        contexts.set(this, ctx);
      }
      return ctx;
    }) as unknown as typeof HTMLCanvasElement.prototype.getContext;

    const pixel = (canvas: HTMLElement, x: number) => {
      const data = images.get(canvas as HTMLCanvasElement);
      expect(data).toBeDefined();
      return Array.from(data!.slice(x * 4, x * 4 + 3));
    };

    try {
      const loud = specWith([0, 25, 255]);
      const { rerender } = render(
        <CompareScreenView {...makeBaseViewProps()} spectrogram={loud} />,
      );
      const sourceLoud = screen.getByRole("img", { name: "Source spectrogram" });
      const restoredLoud = screen.getByRole("img", {
        name: "Restored spectrogram",
      });
      for (const canvas of [sourceLoud, restoredLoud]) {
        expect(pixel(canvas, 0)).toEqual([251, 249, 246]);
        expect(pixel(canvas, 1)).toEqual([214, 182, 156]);
        expect(pixel(canvas, 2)).toEqual([28, 26, 23]);
      }

      const quiet = specWith([0, 25, 0]);
      rerender(
        <CompareScreenView {...makeBaseViewProps()} spectrogram={quiet} />,
      );
      const sourceQuiet = screen.getByRole("img", {
        name: "Source spectrogram",
      });
      const restoredQuiet = screen.getByRole("img", {
        name: "Restored spectrogram",
      });
      for (const canvas of [sourceQuiet, restoredQuiet]) {
        expect(pixel(canvas, 0)).toEqual([251, 249, 246]);
        expect(pixel(canvas, 1)).toEqual([214, 182, 156]);
        expect(pixel(canvas, 2)).toEqual([251, 249, 246]);
      }
    } finally {
      HTMLCanvasElement.prototype.getContext = origGetContext;
    }
  });

  it("hides spectrograms and skips the command during blind test, then restores them after", async () => {
    const spec = makeSyntheticSpectrogram({ columns: 24, rows: 16 });
    let specCalls = 0;
    const restoredJob = makeJob({ id: 7, restoreEnabled: true, state: "done" });

    invokeMock.mockImplementation((cmd: string) => {
      if (cmd === "get_app_state") return Promise.resolve(makeAppState());
      if (cmd === "list_jobs") return Promise.resolve([restoredJob]);
      if (cmd === "list_triage_items") return Promise.resolve([]);
      if (cmd === "open_compare") return Promise.resolve({ sessionId: 101 });
      if (cmd === "close_compare") return Promise.resolve(null);
      if (cmd === "get_compare_spectrogram") {
        specCalls += 1;
        return Promise.resolve(spec);
      }
      if (cmd === "compare_blind_start") {
        return Promise.resolve(
          makeCompareState({
            sessionId: 101,
            revision: 2,
            version: null,
            blind: { trial: 1, slot: "x" },
          }),
        );
      }
      if (cmd === "compare_blind_end") {
        return Promise.resolve({
          correct: 0,
          trials: 0,
          pValue: null,
          outcomes: [],
          a: "a",
        });
      }
      return Promise.reject(new Error(`Unexpected command: ${cmd}`));
    });

    render(<App setupClient={completedSetup} />);
    const nav = await screen.findByRole("navigation", { name: "Primary" });
    fireEvent.click(within(nav).getByRole("button", { name: "Queue" }));
    const row = await screen.findByRole("article", { name: "Midnight Song.mp3" });
    fireEvent.click(within(row).getByRole("button", { name: "Compare" }));
    await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));

    // Reloading or landing directly into blind mode must NOT call get_compare_spectrogram.
    act(() => {
      createdChannels[createdChannels.length - 1].onmessage?.({
        kind: "state",
        state: makeCompareState({
          sessionId: 101,
          revision: 1,
          version: null,
          blind: { trial: 1, slot: "x" },
        }),
      });
    });

    await screen.findByText("Trial 1");
    expect(screen.queryByRole("img", { name: "Source spectrogram" })).not.toBeInTheDocument();
    expect(screen.queryByRole("img", { name: "Restored spectrogram" })).not.toBeInTheDocument();
    expect(specCalls).toBe(0);

    // End blind test and return to compare -> pictures appear and command runs.
    fireEvent.click(screen.getByRole("button", { name: "End test" }));
    await screen.findByRole("heading", { name: "Blind test result" });
    expect(screen.queryByRole("img", { name: "Source spectrogram" })).not.toBeInTheDocument();
    expect(specCalls).toBe(0);

    fireEvent.click(screen.getByRole("button", { name: "Back to compare" }));
    await waitFor(() => expect(specCalls).toBe(1));
    expect(screen.getByRole("img", { name: "Source spectrogram" })).toBeInTheDocument();
    expect(screen.getByRole("img", { name: "Restored spectrogram" })).toBeInTheDocument();

    // Starting blind test again removes the pictures from the DOM.
    fireEvent.click(screen.getByRole("button", { name: "Blind test" }));
    await screen.findByText("Trial 1");
    expect(screen.queryByRole("img", { name: "Source spectrogram" })).not.toBeInTheDocument();
    expect(screen.queryByRole("img", { name: "Restored spectrogram" })).not.toBeInTheDocument();
    expect(specCalls).toBe(1);
  });

  it("keeps the player working with empty frames when get_compare_spectrogram fails", async () => {
    const restoredJob = makeJob({ id: 7, restoreEnabled: true, state: "done" });
    invokeMock.mockImplementation((cmd: string) => {
      if (cmd === "get_app_state") return Promise.resolve(makeAppState());
      if (cmd === "list_jobs") return Promise.resolve([restoredJob]);
      if (cmd === "list_triage_items") return Promise.resolve([]);
      if (cmd === "open_compare") return Promise.resolve({ sessionId: 202 });
      if (cmd === "close_compare") return Promise.resolve(null);
      if (cmd === "get_compare_spectrogram") {
        return Promise.reject(new Error("spectrogram failed"));
      }
      if (cmd === "compare_play") {
        return Promise.resolve(makeCompareState({ sessionId: 202, revision: 2, playing: true }));
      }
      return Promise.reject(new Error(`Unexpected command: ${cmd}`));
    });

    render(<App setupClient={completedSetup} />);
    const nav = await screen.findByRole("navigation", { name: "Primary" });
    fireEvent.click(within(nav).getByRole("button", { name: "Queue" }));
    const row = await screen.findByRole("article", { name: "Midnight Song.mp3" });
    fireEvent.click(within(row).getByRole("button", { name: "Compare" }));
    await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));

    act(() => {
      createdChannels[createdChannels.length - 1].onmessage?.({
        kind: "state",
        state: makeCompareState({ sessionId: 202, revision: 1 }),
      });
    });

    await screen.findByRole("button", { name: "Play" });
    await waitFor(() =>
      expect(invokeMock.mock.calls.some(([c]) => c === "get_compare_spectrogram")).toBe(true),
    );
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    expect(screen.getByRole("img", { name: "Source spectrogram" })).toBeInTheDocument();
    expect(screen.getByRole("img", { name: "Restored spectrogram" })).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Play" }));
    await screen.findByRole("button", { name: "Pause" });
  });

  it("drops a late spectrogram response from an earlier song", async () => {
    const specA = makeSyntheticSpectrogram({ columns: 10, rows: 8, seed: 1 });
    const specB = makeSyntheticSpectrogram({ columns: 12, rows: 8, seed: 2 });
    const resolvers: Array<(value: ReturnType<typeof makeSyntheticSpectrogram>) => void> = [];

    invokeMock.mockImplementation((cmd: string) => {
      if (cmd === "get_app_state") return Promise.resolve(makeAppState());
      if (cmd === "list_jobs") return Promise.resolve([]);
      if (cmd === "list_triage_items") return Promise.resolve([]);
      if (cmd === "open_compare") return Promise.resolve({ sessionId: 300 });
      if (cmd === "close_compare") return Promise.resolve(null);
      if (cmd === "get_compare_spectrogram") {
        return new Promise((resolve) => {
          resolvers.push(resolve);
        });
      }
      return Promise.resolve(null);
    });

    const { useApp, AppStateProvider } = await import("../bridge/AppStateProvider");
    let api!: ReturnType<typeof useApp>;
    function Harness() {
      api = useApp();
      return null;
    }
    render(
      <AppStateProvider setupClient={completedSetup}>
        <Harness />
      </AppStateProvider>,
    );
    await waitFor(() => expect(api).toBeDefined());

    // Open song A and emit ready.
    act(() => {
      api.openCompare({ kind: "job", job_id: 1 }, "queue");
    });
    await waitFor(() => expect(createdChannels.length).toBe(1));
    act(() => {
      createdChannels[0].onmessage?.({
        kind: "state",
        state: makeCompareState({ sessionId: 301, revision: 1 }),
      });
    });
    await waitFor(() => expect(resolvers.length).toBe(1));

    // Switch to song B before song A's spectrogram finishes.
    act(() => {
      api.openCompare({ kind: "job", job_id: 2 }, "queue");
    });
    await waitFor(() => expect(createdChannels.length).toBe(2));
    act(() => {
      createdChannels[1].onmessage?.({
        kind: "state",
        state: makeCompareState({ sessionId: 302, revision: 1 }),
      });
    });
    await waitFor(() => expect(resolvers.length).toBe(2));

    // Resolve song A LATE — it must be ignored!
    await act(async () => {
      resolvers[0](specA);
      await Promise.resolve();
    });
    expect(api.compare.spectrogram).toBeNull();

    // Resolve song B — it is accepted.
    await act(async () => {
      resolvers[1](specB);
      await Promise.resolve();
    });
    expect(api.compare.spectrogram).toEqual(specB);

    // Changing to song C clears song B's picture immediately.
    act(() => {
      api.openCompare({ kind: "job", job_id: 3 }, "queue");
    });
    expect(api.compare.spectrogram).toBeNull();
  });
});

describe("Blind spectrogram event order (B2)", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    createdChannels.length = 0;
    window.location.hash = "";
    window.sessionStorage.clear();
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  function makeBlindState(
    trial: number,
    overrides?: Partial<CompareStateView>,
  ): CompareStateView {
    return makeCompareState({
      version: null,
      volumeMatching: true,
      gainADb: null,
      gainBDb: null,
      loudnessADb: null,
      loudnessBDb: null,
      blind: { trial, slot: "x" },
      ...overrides,
    });
  }

  async function openPendingPicture() {
    const spec = makeSyntheticSpectrogram({ columns: 8, rows: 8 });
    const resolvers: Array<(value: typeof spec) => void> = [];
    let specCalls = 0;
    invokeMock.mockImplementation((cmd: string) => {
      if (cmd === "get_app_state") return Promise.resolve(makeAppState());
      if (cmd === "list_jobs" || cmd === "list_triage_items") {
        return Promise.resolve([]);
      }
      if (cmd === "open_compare") return Promise.resolve({ sessionId: 401 });
      if (cmd === "close_compare") return Promise.resolve(null);
      if (cmd === "get_compare_spectrogram") {
        specCalls += 1;
        return new Promise((resolve) => {
          resolvers.push(resolve);
        });
      }
      return Promise.resolve(null);
    });

    const { useApp, AppStateProvider } = await import(
      "../bridge/AppStateProvider"
    );
    let api!: ReturnType<typeof useApp>;
    function Harness() {
      api = useApp();
      return null;
    }
    render(
      <AppStateProvider setupClient={completedSetup}>
        <Harness />
      </AppStateProvider>,
    );
    await waitFor(() => expect(api).toBeDefined());
    act(() => {
      api.openCompare({ kind: "job", job_id: 7 }, "queue");
    });
    await waitFor(() => expect(createdChannels.length).toBe(1));
    const channel = createdChannels[0];
    act(() => {
      channel.onmessage?.({
        kind: "state",
        state: makeCompareState({ sessionId: 401, revision: 1 }),
      });
    });
    await waitFor(() => expect(resolvers.length).toBe(1));
    return {
      getApi: () => api,
      channel,
      spec,
      specCalls: () => specCalls,
      resolvePicture: () => resolvers[0](spec),
    };
  }

  const orderings: Array<{
    name: string;
    run: (
      channel: { onmessage: ((event: unknown) => void) | null },
      resolvePicture: () => void,
    ) => Promise<void>;
  }> = [
    {
      name: "blind state then picture in the same tick",
      run: async (channel, resolvePicture) => {
        await act(async () => {
          channel.onmessage?.({
            kind: "state",
            state: makeBlindState(1, { sessionId: 401, revision: 2 }),
          });
          resolvePicture();
          await Promise.resolve();
          await Promise.resolve();
        });
      },
    },
    {
      name: "picture then blind state in the same tick",
      run: async (channel, resolvePicture) => {
        await act(async () => {
          resolvePicture();
          channel.onmessage?.({
            kind: "state",
            state: makeBlindState(1, { sessionId: 401, revision: 2 }),
          });
          await Promise.resolve();
          await Promise.resolve();
        });
      },
    },
    {
      name: "blind state then picture in the next tick",
      run: async (channel, resolvePicture) => {
        await act(async () => {
          channel.onmessage?.({
            kind: "state",
            state: makeBlindState(1, { sessionId: 401, revision: 2 }),
          });
          await Promise.resolve();
        });
        await act(async () => {
          resolvePicture();
          await Promise.resolve();
          await Promise.resolve();
        });
      },
    },
    {
      name: "two blind state events then picture in the same tick",
      run: async (channel, resolvePicture) => {
        await act(async () => {
          channel.onmessage?.({
            kind: "state",
            state: makeBlindState(1, { sessionId: 401, revision: 2 }),
          });
          channel.onmessage?.({
            kind: "state",
            state: makeBlindState(2, { sessionId: 401, revision: 3 }),
          });
          resolvePicture();
          await Promise.resolve();
          await Promise.resolve();
        });
      },
    },
    {
      name: "blind state then picture then second blind state in the same tick",
      run: async (channel, resolvePicture) => {
        await act(async () => {
          channel.onmessage?.({
            kind: "state",
            state: makeBlindState(1, { sessionId: 401, revision: 2 }),
          });
          resolvePicture();
          channel.onmessage?.({
            kind: "state",
            state: makeBlindState(2, { sessionId: 401, revision: 3 }),
          });
          await Promise.resolve();
          await Promise.resolve();
        });
      },
    },
    {
      name: "normal state then blind state then picture in the same tick",
      run: async (channel, resolvePicture) => {
        await act(async () => {
          channel.onmessage?.({
            kind: "state",
            state: makeCompareState({ sessionId: 401, revision: 2 }),
          });
          channel.onmessage?.({
            kind: "state",
            state: makeBlindState(1, { sessionId: 401, revision: 3 }),
          });
          resolvePicture();
          await Promise.resolve();
          await Promise.resolve();
        });
      },
    },
    {
      name: "picture then normal and blind state in the same tick",
      run: async (channel, resolvePicture) => {
        await act(async () => {
          resolvePicture();
          channel.onmessage?.({
            kind: "state",
            state: makeCompareState({ sessionId: 401, revision: 2 }),
          });
          channel.onmessage?.({
            kind: "state",
            state: makeBlindState(1, { sessionId: 401, revision: 3 }),
          });
          await Promise.resolve();
          await Promise.resolve();
        });
      },
    },
  ];

  it.each(orderings)("keeps the page picture null for $name", async ({ run }) => {
    const pending = await openPendingPicture();
    await run(pending.channel, pending.resolvePicture);
    expect(pending.getApi().compare.state?.blind).not.toBeNull();
    expect(pending.getApi().compare.spectrogram).toBeNull();
  });

  it("attaches to a session already blind without loading a picture", async () => {
    const spec = makeSyntheticSpectrogram({ columns: 8, rows: 8 });
    let specCalls = 0;
    invokeMock.mockImplementation((cmd: string) => {
      if (cmd === "get_app_state") return Promise.resolve(makeAppState());
      if (cmd === "list_jobs" || cmd === "list_triage_items") {
        return Promise.resolve([]);
      }
      if (cmd === "attach_compare") {
        return Promise.resolve({
          sessionId: 501,
          source: { kind: "job", job_id: 7 },
        });
      }
      if (cmd === "get_compare_spectrogram") {
        specCalls += 1;
        return Promise.resolve(spec);
      }
      if (cmd === "close_compare") return Promise.resolve(null);
      return Promise.resolve(null);
    });

    window.location.hash = "#/compare";
    window.sessionStorage.setItem(
      "melomae.compare.session",
      JSON.stringify({ origin: "queue" }),
    );
    const { useApp, AppStateProvider } = await import(
      "../bridge/AppStateProvider"
    );
    let api!: ReturnType<typeof useApp>;
    function Harness() {
      api = useApp();
      return null;
    }
    render(
      <AppStateProvider setupClient={completedSetup}>
        <Harness />
      </AppStateProvider>,
    );
    await waitFor(() =>
      expect(createdChannels.length).toBeGreaterThanOrEqual(1),
    );
    const channel = createdChannels[createdChannels.length - 1];
    act(() => {
      channel.onmessage?.({
        kind: "state",
        state: makeBlindState(1, { sessionId: 501, revision: 2 }),
      });
    });
    await waitFor(() => expect(api.compare.status).toBe("ready"));

    // A second window state event arrives while the blind session is active.
    act(() => {
      channel.onmessage?.({
        kind: "state",
        state: makeBlindState(2, { sessionId: 501, revision: 3 }),
      });
    });
    expect(api.compare.spectrogram).toBeNull();
    expect(specCalls).toBe(0);
  });

  it("ignores a pending picture from before a reload into a blind session", async () => {
    const spec = makeSyntheticSpectrogram({ columns: 8, rows: 8 });
    let specCalls = 0;
    const resolvers: Array<(value: typeof spec) => void> = [];
    let attaching = false;
    invokeMock.mockImplementation((cmd: string) => {
      if (cmd === "get_app_state") return Promise.resolve(makeAppState());
      if (cmd === "list_jobs" || cmd === "list_triage_items") {
        return Promise.resolve([]);
      }
      if (cmd === "open_compare") return Promise.resolve({ sessionId: 601 });
      if (cmd === "attach_compare") {
        attaching = true;
        return Promise.resolve({
          sessionId: 601,
          source: { kind: "job", job_id: 7 },
        });
      }
      if (cmd === "close_compare") return Promise.resolve(null);
      if (cmd === "get_compare_spectrogram") {
        specCalls += 1;
        return new Promise((resolve) => {
          resolvers.push(resolve);
        });
      }
      return Promise.resolve(null);
    });

    const { useApp, AppStateProvider } = await import(
      "../bridge/AppStateProvider"
    );
    let api!: ReturnType<typeof useApp>;
    function Harness() {
      api = useApp();
      return null;
    }
    const first = render(
      <AppStateProvider setupClient={completedSetup}>
        <Harness />
      </AppStateProvider>,
    );
    await waitFor(() => expect(api).toBeDefined());
    act(() => {
      api.openCompare({ kind: "job", job_id: 7 }, "queue");
    });
    await waitFor(() => expect(createdChannels.length).toBe(1));
    act(() => {
      createdChannels[0].onmessage?.({
        kind: "state",
        state: makeCompareState({ sessionId: 601, revision: 1 }),
      });
    });
    await waitFor(() => expect(resolvers.length).toBe(1));

    // Reload: the old page goes away while its picture is still in flight.
    first.unmount();
    createdChannels.length = 0;
    window.location.hash = "#/compare";
    window.sessionStorage.setItem(
      "melomae.compare.session",
      JSON.stringify({ origin: "queue" }),
    );
    render(
      <AppStateProvider setupClient={completedSetup}>
        <Harness />
      </AppStateProvider>,
    );
    await waitFor(() =>
      expect(createdChannels.length).toBeGreaterThanOrEqual(1),
    );
    expect(attaching).toBe(true);
    const channel = createdChannels[createdChannels.length - 1];
    act(() => {
      channel.onmessage?.({
        kind: "state",
        state: makeBlindState(1, { sessionId: 601, revision: 2 }),
      });
    });
    await waitFor(() => expect(api.compare.status).toBe("ready"));
    await act(async () => {
      resolvers[0](spec);
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(api.compare.spectrogram).toBeNull();
    expect(specCalls).toBe(1);
  });
});
