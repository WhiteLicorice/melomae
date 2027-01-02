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
import { useCallback, useRef, useState } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type {
  AppStateView,
  BatchAck,
  BatchItemInput,
  CommandError,
  Envelope,
  JobOutcomeView,
  JobView,
  LinkId,
  OutputFormatView,
  ScanAck,
  SettingsPatch,
  SettingsView,
  TriageView,
} from "../bindings";
import { toCommandError } from "../bridge/errors";
import type { BridgeState } from "../bridge/reducer";
import { createBridgeState } from "../bridge/reducer";
import {
  RestoreScreenView as RestoreScreenViewBase,
  type RestoreScreenViewProps,
} from "./RestoreScreen";
import {
  attachDropListener,
  buildBatchItems,
  cutoffFraction,
  defaultSelectedForVerdict,
  finishedRestorePaths,
  formatAudioFormat,
  formatCutoffKhz,
  formatDuration,
  pickAudioFiles,
  pickFolders,
  resolveInputRoot,
} from "./restore/triageModel";

const mockOpenDialog = vi.fn();
const mockOnDragDropEvent = vi.fn();

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: (...args: unknown[]) => mockOpenDialog(...args),
}));

vi.mock("@tauri-apps/api/webview", () => ({
  getCurrentWebview: () => ({
    onDragDropEvent: (...args: unknown[]) => mockOnDragDropEvent(...args),
  }),
}));

type RestoreScreenViewOwnProps = Omit<
  RestoreScreenViewProps,
  | "selectedPaths"
  | "touchedPaths"
  | "onSelectionChange"
  | "restoreEnabledChoice"
  | "onRestoreEnabledChoiceChange"
>;

/**
 * A stateful stand-in for the app state holder. Each mount owns fresh
 * choices. A rerender of the same mount keeps them, as a remounted screen
 * in the app reads the holder choices back.
 */
function RestoreScreenView(props: RestoreScreenViewOwnProps) {
  const [selectedPaths, setSelectedPaths] = useState<Set<string>>(new Set());
  const [touchedPaths, setTouchedPaths] = useState<Set<string>>(new Set());
  const [restoreEnabledChoice, setRestoreEnabledChoice] =
    useState<boolean | null>(null);
  const handleSelectionChange = useCallback(
    (selected: Set<string>, touched: Set<string>) => {
      setSelectedPaths(selected);
      setTouchedPaths(touched);
    },
    [],
  );
  return (
    <RestoreScreenViewBase
      {...props}
      selectedPaths={selectedPaths}
      touchedPaths={touchedPaths}
      onSelectionChange={handleSelectionChange}
      restoreEnabledChoice={restoreEnabledChoice}
      onRestoreEnabledChoiceChange={setRestoreEnabledChoice}
    />
  );
}

function makeSettings(overrides: Partial<SettingsView> = {}): SettingsView {
  return {
    outputFolder: "D:\\Output",
    outputFormat: "flac",
    mp3Bitrate: 320,
    oggBitrate: 320,
    opusBitrate: 256,
    restoreDefault: true,
    device: "auto",
    volumeMatching: true,
    theme: "system",
    invalidKeys: [],
    ...overrides,
  };
}

function makeAppState(overrides: Partial<AppStateView> = {}): AppStateView {
  return {
    processStartId: 1,
    recovery: null,
    recoveryPending: false,
    pendingJobs: [],
    running: [],
    settings: makeSettings(),
    device: { configured: "auto", gpuAvailable: false, nvidiaGpu: false },
    model: {
      state: "ready",
      path: "D:\\Melomae\\apollo.onnx",
      expectedSha256: "abc",
      actualSha256: "abc",
    },
    cuda: {
      consent: "not_asked",
      agreements: [],
      otherComponents: [],
      installed: false,
      libDir: null,
      restartNeeded: false,
    },
    ...overrides,
  };
}

function makeRow(overrides: Partial<TriageView> = {}): TriageView {
  return {
    path: "D:\\Music\\Album\\01.mp3",
    scanRoot: "D:\\Music",
    sizeBytes: 4_000_000,
    modifiedAt: 1_700_000_000,
    container: "mp3",
    codec: "mp3",
    bitrateKbps: 128,
    sampleRateHz: 44100,
    bitDepth: null,
    durationSeconds: 215,
    spectralCutoffHz: 16200,
    verdict: "restore",
    reason: null,
    scannedAt: 1_700_000_100,
    ...overrides,
  };
}

const FIVE_VERDICT_FIXTURES: TriageView[] = [
  makeRow({
    path: "D:\\Music\\a-restore.mp3",
    codec: "mp3",
    bitrateKbps: 128,
    spectralCutoffHz: 16200,
    durationSeconds: 185,
    verdict: "restore",
  }),
  makeRow({
    path: "D:\\Music\\b-high.mp3",
    codec: "mp3",
    bitrateKbps: 320,
    spectralCutoffHz: 20015,
    durationSeconds: 204,
    verdict: "low-benefit",
  }),
  makeRow({
    path: "D:\\Music\\c-converted.flac",
    container: "flac",
    codec: "flac",
    bitrateKbps: 720,
    spectralCutoffHz: 16350,
    durationSeconds: 241,
    verdict: "suspect-lossless",
  }),
  makeRow({
    path: "D:\\Music\\d-full.flac",
    container: "flac",
    codec: "flac",
    bitrateKbps: 980,
    spectralCutoffHz: 22050,
    durationSeconds: 199,
    verdict: "lossless",
  }),
  makeRow({
    path: "D:\\Music\\e-corrupt.mp3",
    codec: null,
    bitrateKbps: null,
    spectralCutoffHz: null,
    durationSeconds: null,
    verdict: "unreadable",
    reason: "Invalid frame header at byte 0",
  }),
];

function makeScanBridge(done: number, total: number): BridgeState {
  const envelope: Envelope = {
    jobId: null,
    runKind: "scan",
    attemptId: 1,
    seq: 2,
    stage: "scanning",
    payload: {
      kind: "scanProgress",
      progress: { kind: "visiting", found: null, done, total },
    },
  };
  return {
    processStartId: 1,
    streams: {
      scan: {
        key: "scan",
        jobId: null,
        attemptId: 1,
        lastSeq: 2,
        latest: envelope,
        latestByStage: { scanning: envelope },
        fallbackMessage: null,
      },
    },
  };
}

function makeBatchFinishedBridge(
  outcomes: JobOutcomeView[],
  storeFailure: { code: "batch_store_failed"; message: string; detail: string } | null = null,
): BridgeState {
  const envelope: Envelope = {
    jobId: null,
    runKind: "batch",
    attemptId: 2,
    seq: 10,
    stage: "finished",
    payload: {
      kind: "batchFinished",
      report: { outcomes, storeFailure },
    },
  };
  return {
    processStartId: 1,
    streams: {
      "batch:null": {
        key: "batch:null",
        jobId: null,
        attemptId: 2,
        lastSeq: 10,
        latest: envelope,
        latestByStage: { finished: envelope },
        fallbackMessage: null,
      },
    },
  };
}

function renderScreen(overrides: {
  appState?: AppStateView | null;
  bridge?: BridgeState;
  triageItems?: TriageView[];
  onStartScan?: (roots: string[]) => Promise<ScanAck>;
  onCancelScan?: () => Promise<null>;
  onStartBatch?: (items: BatchItemInput[]) => Promise<BatchAck>;
  onSaveSettings?: (patch: SettingsPatch) => Promise<SettingsView>;
  onValidateOutputFolder?: (path: string) => Promise<{ path: string; ok: boolean }>;
  onNavigateQueue?: () => void;
  onNavigateSettings?: () => void;
  onRefreshTriage?: () => Promise<TriageView[]>;
  triageError?: { code: "store_error"; message: string; detail: string } | null;
  startError?: CommandError | null;
  onReportStartError?: (error: CommandError) => void;
  onClearStartError?: () => void;
  pendingFormat?: OutputFormatView | null;
  savingFormat?: boolean;
  formatSaveError?: CommandError | null;
  startPending?: boolean;
  onSaveOutputFormat?: (format: OutputFormatView) => Promise<CommandError | null>;
  onOpenLink?: (link: LinkId) => Promise<void>;
} = {}) {
  const onStartScan =
    overrides.onStartScan ?? vi.fn().mockResolvedValue({ attemptId: 1 });
  const onCancelScan = overrides.onCancelScan ?? vi.fn().mockResolvedValue(null);
  const onStartBatch =
    overrides.onStartBatch ?? vi.fn().mockResolvedValue({ attemptId: 2 });
  const onSaveSettings =
    overrides.onSaveSettings ??
    vi.fn(async (patch: SettingsPatch) =>
      makeSettings({
        outputFolder:
          patch.outputFolder !== undefined ? patch.outputFolder : "D:\\Output",
        outputFormat: (patch.outputFormat as SettingsView["outputFormat"]) ?? "flac",
      }),
    );
  const onValidateOutputFolder =
    overrides.onValidateOutputFolder ??
    vi.fn(async (path: string) => ({ path, ok: true }));
  const onNavigateQueue = overrides.onNavigateQueue ?? vi.fn();
  const onNavigateSettings = overrides.onNavigateSettings ?? vi.fn();
  const onRefreshTriage =
    overrides.onRefreshTriage ??
    vi.fn(async () => overrides.triageItems ?? []);

  function Harness() {
    const [pendingFormat, setPendingFormat] =
      useState<OutputFormatView | null>(null);
    const [savingFormat, setSavingFormat] = useState(false);
    const [formatSaveError, setFormatSaveError] =
      useState<CommandError | null>(null);
    const [startPending, setStartPending] = useState(false);
    const pendingChoiceRef = useRef<OutputFormatView | null>(null);
    const loopRef = useRef<Promise<CommandError | null> | null>(null);
    const saveOutputFormat = (
      format: OutputFormatView,
    ): Promise<CommandError | null> => {
      pendingChoiceRef.current = format;
      setPendingFormat(format);
      setFormatSaveError(null);
      if (loopRef.current !== null) {
        return loopRef.current;
      }
      setSavingFormat(true);
      const loop = (async (): Promise<CommandError | null> => {
        let failed: CommandError | null = null;
        try {
          while (pendingChoiceRef.current !== null) {
            const next = pendingChoiceRef.current;
            pendingChoiceRef.current = null;
            failed = null;
            try {
              await onSaveSettings({ outputFormat: next });
              if (pendingChoiceRef.current === null) {
                setPendingFormat(null);
              }
            } catch (caught: unknown) {
              if (pendingChoiceRef.current === null) {
                failed = toCommandError(
                  caught,
                  "Melomae could not save the output format. Try again.",
                );
                setPendingFormat(null);
                setFormatSaveError(failed);
              }
            }
          }
          return failed;
        } finally {
          setSavingFormat(false);
          loopRef.current = null;
        }
      })();
      loopRef.current = loop;
      return loop;
    };
    const startBatchWithPending = async (
      items: BatchItemInput[],
    ): Promise<BatchAck> => {
      setStartPending(true);
      try {
        return await onStartBatch(items);
      } finally {
        setStartPending(false);
      }
    };
    return (
      <RestoreScreenView
        appState={overrides.appState === undefined ? makeAppState() : overrides.appState}
        bridge={overrides.bridge ?? createBridgeState()}
        triageItems={overrides.triageItems ?? []}
        triageError={overrides.triageError ?? null}
        onStartScan={onStartScan}
        onCancelScan={onCancelScan}
        onStartBatch={startBatchWithPending}
        onSaveSettings={onSaveSettings}
        onValidateOutputFolder={onValidateOutputFolder}
        onNavigateQueue={onNavigateQueue}
        onNavigateSettings={onNavigateSettings}
        onRefreshTriage={onRefreshTriage}
        startError={overrides.startError ?? null}
        onReportStartError={overrides.onReportStartError}
        onClearStartError={overrides.onClearStartError}
        pendingFormat={overrides.pendingFormat ?? pendingFormat}
        savingFormat={overrides.savingFormat ?? savingFormat}
        formatSaveError={overrides.formatSaveError ?? formatSaveError}
        startPending={overrides.startPending ?? startPending}
        onSaveOutputFormat={overrides.onSaveOutputFormat ?? saveOutputFormat}
        onOpenLink={overrides.onOpenLink ?? vi.fn(async () => {})}
      />
    );
  }

  const result = render(<Harness />);

  return {
    ...result,
    onStartScan,
    onCancelScan,
    onStartBatch,
    onSaveSettings,
    onValidateOutputFolder,
    onNavigateQueue,
    onNavigateSettings,
    onRefreshTriage,
  };
}

function makeRestoreProps(items: TriageView[]) {
  return {
    appState: makeAppState(),
    bridge: createBridgeState(),
    triageItems: items,
    onStartScan: vi.fn().mockResolvedValue({ attemptId: 1 }),
    onCancelScan: vi.fn().mockResolvedValue(null),
    onStartBatch: vi.fn().mockResolvedValue({ attemptId: 2 }),
    onSaveSettings: vi.fn(),
    onValidateOutputFolder: vi.fn(),
    onNavigateQueue: vi.fn(),
    onRefreshTriage: vi.fn().mockResolvedValue(items),
  };
}

describe("triageModel helpers", () => {
  it("matches SRS §4.5 default selection by verdict", () => {
    expect(defaultSelectedForVerdict("restore")).toBe(true);
    expect(defaultSelectedForVerdict("low-benefit")).toBe(true);
    expect(defaultSelectedForVerdict("suspect-lossless")).toBe(true);
    expect(defaultSelectedForVerdict("lossless")).toBe(false);
    expect(defaultSelectedForVerdict("unreadable")).toBe(false);
  });

  it("finds finished songs from done job rows that belong to the current scan row", () => {
    const row = makeRow({ path: "D:\\Music\\a.mp3", scannedAt: 100 });
    const makeJob = (overrides: Partial<JobView>): JobView => ({
      id: 1,
      inputPath: row.path,
      restoreEnabled: true,
      state: "done",
      createdAt: 100,
      unsupportedFields: [],
      clamped: 0,
      ...overrides,
    });
    expect([...finishedRestorePaths([row], [makeJob({})])]).toEqual([row.path]);
    expect(
      finishedRestorePaths([row], [makeJob({ state: "failed" })]).size,
    ).toBe(0);
    expect(
      finishedRestorePaths([row], [makeJob({ state: "cancelled" })]).size,
    ).toBe(0);
    expect(
      finishedRestorePaths([row], [makeJob({ state: "restoring" })]).size,
    ).toBe(0);
    expect(
      finishedRestorePaths([row], [makeJob({ createdAt: 99 })]).size,
    ).toBe(0);
    expect(
      finishedRestorePaths([row], [makeJob({ inputPath: "D:\\Music\\b.mp3" })])
        .size,
    ).toBe(0);
  });

  it("computes cutoff fraction, kHz label, duration, and audio format", () => {
    expect(cutoffFraction(0)).toBe(0);
    expect(cutoffFraction(11025)).toBeCloseTo(0.5, 4);
    expect(cutoffFraction(22050)).toBe(1);
    expect(cutoffFraction(24000)).toBe(1);
    expect(cutoffFraction(null)).toBeNull();
    expect(formatCutoffKhz(16200)).toBe("16.2 kHz");
    expect(formatCutoffKhz(null)).toBe("—");
    expect(formatDuration(215)).toBe("3:35");
    expect(formatDuration(3661)).toBe("1:01:01");
    expect(formatDuration(null)).toBe("—");
    expect(formatAudioFormat(makeRow({ codec: "mp3", bitrateKbps: 128 }))).toBe(
      "MP3 · 128 kb/s",
    );
    expect(formatAudioFormat(makeRow({ codec: null, container: null, bitrateKbps: null }))).toBe(
      "—",
    );
  });

  it("resolves inputRoot from the stored scan root and builds verdict-free batch items", () => {
    expect(
      resolveInputRoot(
        makeRow({ path: "D:\\Music\\Rock\\01.mp3", scanRoot: "D:\\Music" }),
      ),
    ).toBe("D:\\Music");
    expect(
      resolveInputRoot(
        makeRow({ path: "d:\\music\\rock\\01.mp3", scanRoot: "D:\\Music" }),
      ),
    ).toBe("D:\\Music");
    expect(
      resolveInputRoot(
        makeRow({
          path: "/home/user/music/a.flac",
          scanRoot: "/home/user/music",
        }),
      ),
    ).toBe("/home/user/music");
    expect(
      resolveInputRoot(
        makeRow({
          path: "D:\\Single\\song.opus",
          scanRoot: "D:\\Single\\song.opus",
        }),
      ),
    ).toBe("D:\\Single\\song.opus");
    expect(() =>
      resolveInputRoot(makeRow({ scanRoot: null })),
    ).toThrow();

    const rows = FIVE_VERDICT_FIXTURES;
    const selected = new Set([rows[0].path, rows[4].path]);
    const items = buildBatchItems(rows, selected, true);
    expect(items).toEqual([
      {
        inputRoot: "D:\\Music",
        inputPath: rows[0].path,
        restoreEnabled: true,
      },
    ]);
    expect("verdict" in items[0]).toBe(false);
  });

  it("builds batch items from the scan root stored on each row", () => {
    const rows = [
      makeRow({ path: "D:\\Music\\AlbumA\\song.mp3", scanRoot: "D:\\Music" }),
      makeRow({ path: "D:\\Music\\AlbumB\\song.mp3", scanRoot: "D:\\Music" }),
    ];
    const selected = new Set(rows.map((row) => row.path));
    expect(buildBatchItems(rows, selected, false)).toEqual([
      { inputRoot: "D:\\Music", inputPath: rows[0].path, restoreEnabled: false },
      { inputRoot: "D:\\Music", inputPath: rows[1].path, restoreEnabled: false },
    ]);
    expect(resolveInputRoot(rows[0])).toBe("D:\\Music");
    expect(() =>
      resolveInputRoot(makeRow({ path: "D:\\Music\\AlbumA\\song.mp3", scanRoot: null })),
    ).toThrow();
  });

  it("wires Tauri dialog pickers with folder and audio filters", async () => {
    mockOpenDialog.mockResolvedValueOnce(["D:\\Music"]);
    expect(await pickFolders()).toEqual(["D:\\Music"]);
    expect(mockOpenDialog).toHaveBeenLastCalledWith({
      directory: true,
      multiple: true,
    });

    mockOpenDialog.mockResolvedValueOnce("D:\\Music\\a.mp3");
    expect(await pickAudioFiles()).toEqual(["D:\\Music\\a.mp3"]);
    expect(mockOpenDialog).toHaveBeenLastCalledWith(
      expect.objectContaining({
        directory: false,
        multiple: true,
        filters: expect.arrayContaining([
          expect.objectContaining({
            extensions: expect.arrayContaining(["mp3", "flac", "opus", "webm"]),
          }),
        ]),
      }),
    );

    mockOpenDialog.mockResolvedValueOnce(null);
    expect(await pickFolders()).toEqual([]);
  });

  it("wires Tauri onDragDropEvent enter, over, leave, and drop callbacks", async () => {
    let captured: ((event: { payload: unknown }) => void) | null = null;
    const unlisten = vi.fn();
    mockOnDragDropEvent.mockImplementationOnce(async (cb) => {
      captured = cb;
      return unlisten;
    });

    const onDragStateChange = vi.fn();
    const onDropPaths = vi.fn();
    const stop = await attachDropListener({ onDragStateChange, onDropPaths });

    expect(captured).not.toBeNull();
    captured!({ payload: { type: "enter", paths: ["D:\\Music"], position: { x: 1, y: 2 } } });
    expect(onDragStateChange).toHaveBeenLastCalledWith(true);

    captured!({ payload: { type: "over", position: { x: 5, y: 6 } } });
    expect(onDragStateChange).toHaveBeenLastCalledWith(true);

    captured!({ payload: { type: "leave" } });
    expect(onDragStateChange).toHaveBeenLastCalledWith(false);

    captured!({ payload: { type: "drop", paths: ["D:\\Music", ""], position: { x: 5, y: 6 } } });
    expect(onDragStateChange).toHaveBeenLastCalledWith(false);
    expect(onDropPaths).toHaveBeenCalledWith(["D:\\Music"]);

    stop();
    expect(unlisten).toHaveBeenCalledOnce();
  });
});

describe("Restore choices across a route change", () => {
  beforeEach(() => {
    mockOpenDialog.mockReset();
    mockOnDragDropEvent.mockReset();
    mockOnDragDropEvent.mockResolvedValue(vi.fn());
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
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  it("keeps the cleared song and the restore switch off after a round trip to Settings", async () => {
    const rows = [
      makeRow({ path: "D:\\Music\\AlbumA\\song.mp3", scanRoot: "D:\\Music" }),
      makeRow({ path: "D:\\Music\\AlbumB\\song.mp3", scanRoot: "D:\\Music" }),
    ];
    const onStartBatch = vi.fn(async () => ({ attemptId: 9 }));

    // The harness holds the choices above the route switch, as the app
    // state holder does. The screen itself unmounts on every switch.
    function RouteHarness() {
      const [route, setRoute] = useState<"restore" | "settings">("restore");
      const [selectedPaths, setSelectedPaths] = useState<Set<string>>(new Set());
      const [touchedPaths, setTouchedPaths] = useState<Set<string>>(new Set());
      const [restoreEnabledChoice, setRestoreEnabledChoice] =
        useState<boolean | null>(null);
      return (
        <>
          <button type="button" onClick={() => setRoute("settings")}>
            Open Settings
          </button>
          <button type="button" onClick={() => setRoute("restore")}>
            Open Restore
          </button>
          {route === "settings" ? (
            <p>Settings screen</p>
          ) : (
            <RestoreScreenViewBase
              appState={makeAppState()}
              bridge={createBridgeState()}
              triageItems={rows}
              onStartScan={vi.fn(async () => ({ attemptId: 1 }))}
              onCancelScan={vi.fn(async () => null)}
              onStartBatch={onStartBatch}
              onSaveSettings={vi.fn(async (patch: SettingsPatch) =>
                makeSettings({ outputFolder: patch.outputFolder ?? "D:\\Output" }),
              )}
              onValidateOutputFolder={vi.fn(async (path: string) => ({
                path,
                ok: true,
              }))}
              onNavigateQueue={vi.fn()}
              onRefreshTriage={vi.fn(async () => rows)}
              selectedPaths={selectedPaths}
              touchedPaths={touchedPaths}
              onSelectionChange={(selected, touched) => {
                setSelectedPaths(selected);
                setTouchedPaths(touched);
              }}
              restoreEnabledChoice={restoreEnabledChoice}
              onRestoreEnabledChoiceChange={setRestoreEnabledChoice}
              onOpenLink={vi.fn(async () => {})}
            />
          )}
        </>
      );
    }

    render(<RouteHarness />);

    const albumACheckbox = await screen.findByLabelText(
      "Select song.mp3 in AlbumA",
    );
    const albumBCheckbox = await screen.findByLabelText(
      "Select song.mp3 in AlbumB",
    );
    await waitFor(() => {
      expect(albumACheckbox).toBeChecked();
      expect(albumBCheckbox).toBeChecked();
    });

    fireEvent.click(albumACheckbox);
    await waitFor(() => expect(albumACheckbox).not.toBeChecked());

    const restoreSwitch = screen.getByRole("switch", { name: "Restore" });
    expect(restoreSwitch).toBeChecked();
    fireEvent.click(restoreSwitch);
    await waitFor(() => expect(restoreSwitch).not.toBeChecked());
    expect(
      screen.getByRole("button", { name: /Encode 1/ }),
    ).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Open Settings" }));
    expect(await screen.findByText("Settings screen")).toBeInTheDocument();
    expect(screen.queryByLabelText("Select song.mp3 in AlbumA")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Open Restore" }));
    const albumAAfter = await screen.findByLabelText("Select song.mp3 in AlbumA");
    const albumBAfter = await screen.findByLabelText("Select song.mp3 in AlbumB");
    expect(albumAAfter).not.toBeChecked();
    expect(albumBAfter).toBeChecked();
    expect(screen.getByRole("switch", { name: "Restore" })).not.toBeChecked();

    fireEvent.click(screen.getByRole("button", { name: /Encode 1/ }));
    await waitFor(() => expect(onStartBatch).toHaveBeenCalledTimes(1));
    expect(onStartBatch).toHaveBeenCalledWith([
      {
        inputRoot: "D:\\Music",
        inputPath: "D:\\Music\\AlbumB\\song.mp3",
        restoreEnabled: false,
      },
    ]);
  });
});

describe("RestoreScreen", () => {
  beforeEach(() => {
    mockOpenDialog.mockReset();
    mockOnDragDropEvent.mockReset();
    mockOnDragDropEvent.mockResolvedValue(vi.fn());

    // jsdom has no layout engine, so give the virtualized viewport a real size.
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
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  it("does not lock the selection for a benchmark entry in the snapshot", async () => {
    renderScreen({
      triageItems: [makeRow({})],
      appState: makeAppState({
        running: [{ kind: "benchmark", attemptId: 3, lastSeq: 0 }],
      }),
    });

    const checkbox = await screen.findByLabelText("Select 01.mp3 in Album");
    expect(checkbox).not.toBeDisabled();
    expect(screen.getByRole("button", { name: "Restore 1" })).toBeEnabled();
    fireEvent.click(checkbox);
    expect(checkbox).not.toBeChecked();
  });

  it("keeps cleared and selected choices while the list stands empty for a moment", async () => {
    const rowA = makeRow({ path: "D:\\Music\\AlbumA\\song.mp3" });
    const rowB = makeRow({ path: "D:\\Music\\AlbumB\\song.mp3" });
    const onStartBatch = vi.fn(async () => ({ attemptId: 4 }));
    const propsFor = (rows: TriageView[]) => ({
      ...makeRestoreProps(rows),
      onStartBatch,
    });

    const { rerender } = render(
      <RestoreScreenView {...propsFor([rowA, rowB])} />,
    );
    const boxA = await screen.findByLabelText("Select song.mp3 in AlbumA");
    const boxB = await screen.findByLabelText("Select song.mp3 in AlbumB");
    await waitFor(() => {
      expect(boxA).toBeChecked();
      expect(boxB).toBeChecked();
    });
    fireEvent.click(boxA);
    await waitFor(() => expect(boxA).not.toBeChecked());

    rerender(<RestoreScreenView {...propsFor([])} />);
    expect(screen.queryByLabelText("Select song.mp3 in AlbumA")).toBeNull();
    expect(screen.queryByRole("button", { name: /Restore|Encode/ })).toBeNull();

    rerender(<RestoreScreenView {...propsFor([rowA, rowB])} />);
    const boxAAfter = await screen.findByLabelText("Select song.mp3 in AlbumA");
    const boxBAfter = await screen.findByLabelText("Select song.mp3 in AlbumB");
    expect(boxAAfter).not.toBeChecked();
    expect(boxBAfter).toBeChecked();

    fireEvent.click(screen.getByRole("button", { name: "Restore 1" }));
    await waitFor(() => expect(onStartBatch).toHaveBeenCalledTimes(1));
    expect(onStartBatch).toHaveBeenCalledWith([
      { inputRoot: "D:\\Music", inputPath: rowB.path, restoreEnabled: true },
    ]);
  });

  it("renders the empty state with drop zone, line mark, two add buttons, and one status line", () => {
    renderScreen({ triageItems: [] });

    expect(screen.getByRole("heading", { name: "Restore" })).toBeInTheDocument();
    expect(screen.getByText("Drop music here")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Add folder" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Add files" })).toBeInTheDocument();
    expect(document.querySelector(".restore-empty-mark")).toBeInTheDocument();
    expect(document.querySelectorAll(".restore-empty-meter-row")).toHaveLength(0);
    expect(screen.queryByText(/verdicts are estimates/i)).not.toBeInTheDocument();
    expect(screen.queryByText(/nothing is uploaded/i)).not.toBeInTheDocument();
  });

  it("shows the five plain verdict labels with no internal names and one Estimate ? legend", () => {
    const { container } = renderScreen({ triageItems: FIVE_VERDICT_FIXTURES });
    const text = container.textContent ?? "";

    expect(text).toContain("Can restore");
    expect(text).toContain("Little to gain");
    expect(text).toContain("Looks converted");
    expect(text).toContain("Already full bandwidth");
    expect(text).toContain("Can't read");

    expect(text).not.toMatch(/suspect-lossless/);
    expect(text).not.toMatch(/low-benefit/);
    expect(text).not.toMatch(/\bunreadable\b/i);
    expect(screen.queryByText(/verdicts are estimates/i)).not.toBeInTheDocument();

    const helpButtons = screen.getAllByRole("button", { name: /^Help:/ });
    expect(helpButtons).toHaveLength(1);
    expect(helpButtons[0]).toHaveAccessibleName("Help: Estimate");

    fireEvent.click(helpButtons[0]);
    const legend = screen.getByRole("tooltip");
    expect(legend).toBeVisible();
    expect(helpButtons[0]).toHaveAttribute("aria-describedby", legend.id);
    expect(legend.textContent).toContain("Can restore");
    expect(legend.textContent).toContain("Little to gain");
    expect(legend.textContent).toContain("Looks converted");
    expect(legend.textContent).toContain("Already full bandwidth");
    expect(legend.textContent).toContain("Can't read");
    expect(legend.textContent).toContain("lost high frequencies");

    fireEvent.keyDown(document, { key: "Escape" });
    expect(legend).not.toBeVisible();
  });

  it("applies SRS §4.5 default selection, keeps unreadable disabled with its reason, and filters by verdict", () => {
    renderScreen({ triageItems: FIVE_VERDICT_FIXTURES });

    // 3 of 5 selected by default (restore, low-benefit, suspect-lossless).
    expect(screen.getByText("3 of 5")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Restore 3" })).toBeEnabled();

    const corruptCheckbox = screen.getByRole("checkbox", {
      name: /Select e-corrupt\.mp3/,
    });
    expect(corruptCheckbox).toBeDisabled();
    expect(corruptCheckbox).not.toBeChecked();
    expect(screen.getByText("Invalid frame header at byte 0")).toBeInTheDocument();

    // Name cell includes duration metadata for narrow-width focus popup and screen readers.
    const firstRow = screen.getByRole("checkbox", {
      name: /Select a-restore\.mp3/,
    }).closest("[role='row']") as HTMLElement;
    expect(
      firstRow.querySelector(".restore-file-name .restore-name-duration"),
    ).toHaveTextContent("3:05");

    // Zero-count verdict chips are hidden.
    const single = renderScreen({
      triageItems: [makeRow({ verdict: "restore" })],
    });
    expect(within(single.container).queryByRole("button", { name: /Looks converted/ })).not.toBeInTheDocument();
    expect(within(single.container).queryByRole("button", { name: /Already full bandwidth/ })).not.toBeInTheDocument();
    single.unmount();

    const losslessCheckbox = screen.getByRole("checkbox", {
      name: /Select d-full\.flac/,
    });
    expect(losslessCheckbox).not.toBeChecked();

    // Filter to "Already full bandwidth" and select all visible.
    const losslessChip = screen.getByRole("button", {
      name: /Already full bandwidth/,
    });
    fireEvent.click(losslessChip);
    expect(screen.getAllByRole("row")).toHaveLength(2); // header + 1 row

    const headerCheckbox = screen.getByRole("checkbox", {
      name: "Select visible files",
    });
    fireEvent.click(headerCheckbox);
    expect(screen.getByText("4 of 5")).toBeInTheDocument();

    // Clear filter and verify count persists.
    fireEvent.click(losslessChip);
    expect(screen.getAllByRole("row")).toHaveLength(6); // header + 5 rows
    expect(screen.getByText("4 of 5")).toBeInTheDocument();
  });

  it("renders the cutoff meter with marker position and missing band from stored Hz", () => {
    renderScreen({
      triageItems: [
        makeRow({ path: "D:\\Music\\low.mp3", spectralCutoffHz: 11025, verdict: "restore" }),
        makeRow({ path: "D:\\Music\\full.flac", spectralCutoffHz: 22050, verdict: "lossless" }),
      ],
    });

    const values = Array.from(
      document.querySelectorAll(".restore-cutoff-value"),
    ).map((el) => el.textContent);
    expect(values).toEqual(["11.0 kHz", "22.05 kHz"]);

    const markers = document.querySelectorAll<HTMLElement>(".cutoff-meter-marker");
    expect(markers).toHaveLength(2);
    expect(markers[0].style.left).toBe("50%");
    expect(markers[1].style.left).toBe("100%");

    const missingBands = document.querySelectorAll<HTMLElement>(".cutoff-meter-missing");
    expect(missingBands[0].style.width).toBe("50%");
    expect(missingBands[1].style.width).toBe("0%");
  });

  it("shows the running scan bar with count and Cancel without dropping rows", () => {
    const { onCancelScan } = renderScreen({
      triageItems: FIVE_VERDICT_FIXTURES.slice(0, 2),
      bridge: makeScanBridge(812, 1204),
    });

    expect(screen.getByText("812 / 1,204")).toBeInTheDocument();
    const cancelBtn = screen.getByRole("button", { name: "Cancel" });
    fireEvent.click(cancelBtn);
    expect(onCancelScan).toHaveBeenCalledOnce();
    expect(screen.getByText("a-restore.mp3")).toBeInTheDocument();
  });

  it("disables Start with a visible reason when no folder or no selection is present", () => {
    const { rerender } = render(
      <RestoreScreenView
        appState={makeAppState({ settings: makeSettings({ outputFolder: null }) })}
        bridge={createBridgeState()}
        triageItems={FIVE_VERDICT_FIXTURES}
        onStartScan={vi.fn().mockResolvedValue({ attemptId: 1 })}
        onCancelScan={vi.fn().mockResolvedValue(null)}
        onStartBatch={vi.fn().mockResolvedValue({ attemptId: 2 })}
        onSaveSettings={vi.fn()}
        onValidateOutputFolder={vi.fn()}
        onNavigateQueue={vi.fn()}
        onRefreshTriage={vi.fn().mockResolvedValue([])}
      />,
    );

    expect(screen.getByRole("button", { name: "Restore 3" })).toBeDisabled();
    expect(screen.getByText("No output folder")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "No output folder" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Output folder" })).toHaveTextContent(
      "Output folder",
    );
    expect(document.querySelector(".restore-output-path")).toBeNull();

    rerender(
      <RestoreScreenView
        appState={makeAppState({
          settings: makeSettings({ outputFolder: "D:\\Creative\\My Output" }),
        })}
        bridge={createBridgeState()}
        triageItems={[makeRow({ verdict: "lossless", spectralCutoffHz: 22050 })]}
        onStartScan={vi.fn().mockResolvedValue({ attemptId: 1 })}
        onCancelScan={vi.fn().mockResolvedValue(null)}
        onStartBatch={vi.fn().mockResolvedValue({ attemptId: 2 })}
        onSaveSettings={vi.fn()}
        onValidateOutputFolder={vi.fn()}
        onNavigateQueue={vi.fn()}
        onRefreshTriage={vi.fn().mockResolvedValue([])}
      />,
    );

    const outputBtn = screen.getByRole("button", {
      name: "Output: My Output, D:\\Creative\\My Output",
    });
    expect(outputBtn).toHaveTextContent("Output: My Output");
    expect(outputBtn).toHaveAttribute("title", "D:\\Creative\\My Output");
    expect(document.querySelector(".restore-output-path")).toBeNull();

    expect(screen.getByRole("button", { name: "Restore 0" })).toBeDisabled();
    expect(screen.getByText("No files selected")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "No files selected" })).not.toBeInTheDocument();
  });

  it("sends only paths and restore choice on Start and navigates to Queue", async () => {
    const onStartBatch = vi.fn().mockResolvedValue({ attemptId: 5 });
    const onNavigateQueue = vi.fn();
    renderScreen({
      triageItems: FIVE_VERDICT_FIXTURES,
      onStartBatch,
      onNavigateQueue,
    });

    fireEvent.click(screen.getByRole("button", { name: "Restore 3" }));

    await waitFor(() => {
      expect(onStartBatch).toHaveBeenCalledOnce();
    });
    const sent = onStartBatch.mock.calls[0][0] as Array<Record<string, unknown>>;
    expect(sent).toHaveLength(3);
    for (const item of sent) {
      expect(Object.keys(item).sort()).toEqual([
        "inputPath",
        "inputRoot",
        "restoreEnabled",
      ]);
      expect(item.inputRoot).toBe("D:\\Music");
      expect(item.restoreEnabled).toBe(true);
    }
    expect(onNavigateQueue).toHaveBeenCalledOnce();
  });

  it("shows four batch result counts with click-to-filter and row reasons after batchFinished", () => {
    const outcomes: JobOutcomeView[] = [
      {
        jobId: 1,
        inputPath: FIVE_VERDICT_FIXTURES[0].path,
        outputPath: "D:\\Output\\a-restore.flac",
        result: "restored",
        error: null,
        skipReason: null,
        unsupportedFields: [],
        clamped: 0,
        device: "cpu",
        fallbackReason: null,
        tagWarning: null,
      },
      {
        jobId: 2,
        inputPath: FIVE_VERDICT_FIXTURES[1].path,
        outputPath: "D:\\Output\\b-low-benefit.flac",
        result: "skipped",
        error: null,
        skipReason: "Output already exists",
        unsupportedFields: [],
        clamped: 0,
        device: null,
        fallbackReason: null,
        tagWarning: null,
      },
      {
        jobId: 3,
        inputPath: FIVE_VERDICT_FIXTURES[2].path,
        outputPath: null,
        result: "failed",
        error: "Decode error at 12.4 s",
        skipReason: null,
        unsupportedFields: [],
        clamped: 0,
        device: "cpu",
        fallbackReason: null,
        tagWarning: null,
      },
      {
        jobId: 4,
        inputPath: FIVE_VERDICT_FIXTURES[3].path,
        outputPath: null,
        result: "cancelled",
        error: null,
        skipReason: null,
        unsupportedFields: [],
        clamped: 0,
        device: null,
        fallbackReason: null,
        tagWarning: null,
      },
    ];

    renderScreen({
      triageItems: FIVE_VERDICT_FIXTURES,
      bridge: makeBatchFinishedBridge(outcomes),
    });

    const summary = screen.getByRole("group", { name: "Batch results" });
    expect(within(summary).getByRole("button", { name: /Restored\s*1/ })).toBeInTheDocument();
    expect(within(summary).getByRole("button", { name: /Skipped\s*1/ })).toBeInTheDocument();
    const failedBtn = within(summary).getByRole("button", { name: /Failed\s*1/ });
    expect(failedBtn).toBeInTheDocument();
    expect(within(summary).getByRole("button", { name: /Cancelled\s*1/ })).toBeInTheDocument();

    fireEvent.click(failedBtn);
    expect(screen.getAllByRole("row")).toHaveLength(2); // header + failed row
    expect(screen.getByText("Decode error at 12.4 s")).toBeInTheDocument();

    fireEvent.click(within(summary).getByRole("button", { name: /Skipped\s*1/ }));
    expect(screen.getByText("Output already exists")).toBeInTheDocument();
  });

  it("humanizes raw decoder probe errors and shows raw text behind Details", () => {
    renderScreen({
      triageItems: [
        makeRow({
          path: "D:\\Music\\broken.mp3",
          verdict: "unreadable",
          reason: "unsupported feature: core (probe): no suitable format reader found",
        }),
      ],
    });

    expect(screen.getByText("Unsupported or corrupt file")).toBeInTheDocument();
    expect(
      screen.queryByText(/unsupported feature: core \(probe\)/i),
    ).not.toBeInTheDocument();

    // Unreadable reason spans Format and Cutoff columns instead of sitting under Name.
    const row = screen.getByRole("checkbox", {
      name: /Select broken\.mp3/,
    }).closest("[role='row']") as HTMLElement;
    expect(row.querySelector(".restore-cell-name .restore-row-reason-line")).toBeNull();
    const spanCell = row.querySelector(".restore-cell-reason-span");
    expect(spanCell).not.toBeNull();
    expect(spanCell).toHaveTextContent("Unsupported or corrupt file");
    expect(spanCell).toHaveTextContent("Details");
    expect(row.querySelector(".restore-cell-format")).toBeNull();
    expect(row.querySelector(".restore-cell-cutoff")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Details for broken.mp3" }));
    expect(
      screen.getByText("unsupported feature: core (probe): no suitable format reader found"),
    ).toBeInTheDocument();

    fireEvent.keyDown(document, { key: "Escape" });
    expect(
      screen.queryByText(/unsupported feature: core \(probe\)/i),
    ).not.toBeInTheDocument();
  });

  it("renders triageError with shared ErrorAlert and retries via onRefreshTriage", () => {
    const onRefreshTriage = vi.fn().mockResolvedValue([]);
    renderScreen({
      triageItems: [],
      triageError: {
        code: "store_error",
        message: "Melomae could not read the scanned files. Try again.",
        detail: "sqlite busy",
      },
      onRefreshTriage,
    });

    const alert = screen.getByRole("alert");
    expect(alert.tagName).toBe("P");
    expect(alert).toHaveTextContent("Melomae could not read the scanned files. Try again.");
    expect(screen.getByText("sqlite busy")).toBeInTheDocument();
    onRefreshTriage.mockClear();
    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(onRefreshTriage).toHaveBeenCalledOnce();
  });

  it("virtualizes 5,000 rows, keeps selection on scroll, and enforces keyboard contract", async () => {
    const rows: TriageView[] = Array.from({ length: 5000 }, (_, idx) =>
      makeRow({
        path: `D:\\Music\\track-${String(idx).padStart(4, "0")}.mp3`,
        verdict: idx === 1 ? "unreadable" : "lossless",
        reason: idx === 1 ? "Corrupt header" : null,
        spectralCutoffHz: idx === 1 ? null : 22050,
      }),
    );

    renderScreen({ triageItems: rows });

    // Only visible + overscan rows are rendered in the DOM.
    const grid = screen.getByRole("grid", { name: "Files" });
    expect(grid).toHaveAttribute("aria-rowcount", "5001");
    const renderedRows = within(grid).getAllByRole("row");
    expect(renderedRows.length).toBeLessThan(100);

    // Space toggles row 0; rows position via `top` (never `transform`, which reduced-motion clears).
    const firstRow = renderedRows[1];
    expect(renderedRows[2].style.top).toBe("36px");
    expect(renderedRows[2].style.transform).toBe("");
    act(() => {
      firstRow.focus();
    });
    fireEvent.keyDown(firstRow, { key: " " });
    expect(screen.getByText("1 of 5,000")).toBeInTheDocument();

    // ArrowDown moves to unreadable row 1; Space must NOT select it.
    fireEvent.keyDown(firstRow, { key: "ArrowDown" });
    const secondRow = within(grid).getAllByRole("row")[2];
    fireEvent.keyDown(secondRow, { key: " " });
    expect(screen.getByText("1 of 5,000")).toBeInTheDocument();

    // Shift+ArrowDown selects range from anchor 0 to row 2 (skipping unreadable row 1).
    fireEvent.keyDown(secondRow, { key: "ArrowDown", shiftKey: true });
    expect(screen.getByText("2 of 5,000")).toBeInTheDocument();

    // Ctrl+A selects all 4,999 selectable rows (excludes the 1 unreadable row).
    fireEvent.keyDown(grid, { key: "a", ctrlKey: true });
    expect(screen.getByText("4,999 of 5,000")).toBeInTheDocument();

    // Home and ArrowUp clamp safely at row 0; End and ArrowDown clamp safely at 4999.
    fireEvent.keyDown(grid, { key: "Home" });
    fireEvent.keyDown(grid, { key: "ArrowUp" });
    expect(within(grid).getAllByRole("row")[1]).toHaveAttribute("aria-rowindex", "2");

    // PageDown moves forward by one viewport page of rows; PageUp moves back and clamps at 0.
    // jsdom clientHeight is 460 px with 36 px sticky header and 36 px rows -> 11 rows per page.
    fireEvent.keyDown(grid, { key: "PageDown" });
    await waitFor(() => {
      expect(
        grid.querySelector("[aria-rowindex='13'][tabindex='0']"),
      ).not.toBeNull();
    });
    fireEvent.keyDown(grid, { key: "PageUp" });
    await waitFor(() => {
      expect(
        grid.querySelector("[aria-rowindex='2'][tabindex='0']"),
      ).not.toBeNull();
    });
    fireEvent.keyDown(grid, { key: "PageUp" });
    expect(within(grid).getAllByRole("row")[1]).toHaveAttribute("aria-rowindex", "2");

    fireEvent.keyDown(grid, { key: "End" });
    const viewport = grid.querySelector(".restore-grid-viewport") as HTMLElement;
    fireEvent.scroll(viewport, { target: { scrollTop: 5000 * 36 } });
    fireEvent.keyDown(grid, { key: "ArrowDown" });
    await waitFor(() => {
      expect(
        grid.querySelector("[aria-rowindex='5001'][tabindex='0']"),
      ).not.toBeNull();
    });
  });

  it("handles Tauri drag-drop on the mounted screen by calling startScan", async () => {
    let dropCb: ((event: { payload: unknown }) => void) | null = null;
    mockOnDragDropEvent.mockImplementationOnce(async (cb) => {
      dropCb = cb;
      return vi.fn();
    });
    const onStartScan = vi.fn().mockResolvedValue({ attemptId: 9 });
    renderScreen({ onStartScan });

    await waitFor(() => {
      expect(dropCb).not.toBeNull();
    });
    act(() => {
      dropCb!({
        payload: {
          type: "drop",
          paths: ["D:\\DropFolder"],
          position: { x: 100, y: 100 },
        },
      });
    });

    await waitFor(() => {
      expect(onStartScan).toHaveBeenCalledWith(["D:\\DropFolder"]);
    });
  });

  it("ignores a second Start click while startBatch is pending", async () => {
    let resolveStart!: (ack: BatchAck) => void;
    const pending = new Promise<BatchAck>((resolve) => {
      resolveStart = resolve;
    });
    const onStartBatch = vi.fn().mockReturnValue(pending);
    const onNavigateQueue = vi.fn();

    renderScreen({
      triageItems: FIVE_VERDICT_FIXTURES,
      onStartBatch,
      onNavigateQueue,
    });

    const startBtn = screen.getByRole("button", { name: "Restore 3" });
    fireEvent.click(startBtn);
    expect(startBtn).toHaveAttribute("aria-disabled", "true");
    expect(startBtn).not.toBeDisabled();
    expect(screen.getByText("Starting")).toBeInTheDocument();

    fireEvent.click(startBtn);
    expect(onStartBatch).toHaveBeenCalledOnce();

    await act(async () => {
      resolveStart({ attemptId: 7 });
      await pending;
    });
    expect(onNavigateQueue).toHaveBeenCalledOnce();
  });

  it("shows the system runtime alert with Microsoft and Try again on Start", async () => {
    const missing: CommandError = {
      code: "system_runtime_missing",
      message: "The Microsoft Visual C++ runtime is missing or too old.",
      detail:
        "Missing Microsoft Visual C++ runtime files: vcruntime140.dll at C:\\Windows\\System32",
    };
    const onStartBatch = vi
      .fn()
      .mockRejectedValueOnce(missing)
      .mockResolvedValueOnce({ attemptId: 7 });
    const onNavigateQueue = vi.fn();
    const onOpenLink = vi.fn(async () => {});
    renderScreen({
      triageItems: FIVE_VERDICT_FIXTURES,
      onStartBatch,
      onNavigateQueue,
      onOpenLink,
    });

    const startBtn = screen.getByRole("button", { name: "Restore 3" });
    startBtn.focus();
    fireEvent.click(startBtn);
    expect(await screen.findByTestId("system-runtime-alert")).toBeInTheDocument();
    expect(screen.getByRole("alert")).toHaveTextContent(missing.message);
    expect(screen.getByRole("alert")).not.toHaveTextContent(".dll");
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
    await waitFor(() => expect(onOpenLink).toHaveBeenCalledWith("vcRedist"));
    fireEvent.click(tryBtn);
    await waitFor(() => expect(onStartBatch).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(onNavigateQueue).toHaveBeenCalledOnce());
    expect(
      screen.queryByTestId("system-runtime-alert"),
    ).not.toBeInTheDocument();
  });

  it("moves focus to the alert's first button when a start error appears with focus lost", async () => {
    renderScreen({
      triageItems: FIVE_VERDICT_FIXTURES.slice(0, 1),
      startError: {
        code: "system_runtime_missing",
        message: "The Microsoft Visual C++ runtime is missing or too old.",
        detail: "missing vcruntime140.dll",
      },
    });
    const getBtn = await screen.findByRole("button", {
      name: "Get it from Microsoft",
    });
    await waitFor(() => expect(document.activeElement).toBe(getBtn));
  });

  it("keeps focus in a field when an alert appears asynchronously", async () => {
    let rejectStart!: (error: unknown) => void;
    const onStartBatch = vi.fn(
      () =>
        new Promise<BatchAck>((_resolve, reject) => {
          rejectStart = reject;
        }),
    );
    renderScreen({
      triageItems: FIVE_VERDICT_FIXTURES.slice(0, 1),
      onStartBatch,
    });
    fireEvent.click(screen.getByRole("button", { name: "Restore 1" }));
    await waitFor(() => expect(onStartBatch).toHaveBeenCalledOnce());
    const select = screen.getByRole("combobox", { name: "Output format" });
    select.focus();
    await act(async () => {
      rejectStart({
        code: "system_runtime_missing",
        message: "The Microsoft Visual C++ runtime is missing or too old.",
        detail: "missing vcruntime140.dll",
      });
    });
    await screen.findByTestId("system-runtime-alert");
    expect(document.activeElement).toBe(select);
  });

  it("keeps focus off the page body after Try again when another error follows", async () => {
    const missing: CommandError = {
      code: "system_runtime_missing",
      message: "The Microsoft Visual C++ runtime is missing or too old.",
      detail: "missing vcruntime140.dll",
    };
    const other: CommandError = {
      code: "store_error",
      message: "Melomae could not start the batch.",
      detail: "database busy",
    };
    let rejectStart!: (error: unknown) => void;
    const onStartBatch = vi
      .fn()
      .mockRejectedValueOnce(missing)
      .mockImplementationOnce(
        () =>
          new Promise<BatchAck>((_resolve, reject) => {
            rejectStart = reject;
          }),
      );
    renderScreen({
      triageItems: FIVE_VERDICT_FIXTURES.slice(0, 1),
      onStartBatch,
    });
    const startBtn = screen.getByRole("button", { name: "Restore 1" });
    startBtn.focus();
    fireEvent.click(startBtn);
    await screen.findByTestId("system-runtime-alert");
    const tryBtn = screen.getByRole("button", { name: "Try again" });
    tryBtn.focus();
    fireEvent.click(tryBtn);
    await waitFor(() => expect(onStartBatch).toHaveBeenCalledTimes(2));
    expect(document.activeElement).not.toBe(document.body);
    await act(async () => {
      rejectStart(other);
    });
    await waitFor(() =>
      expect(screen.getByRole("alert")).toHaveTextContent(other.message),
    );
    expect(document.activeElement).not.toBe(document.body);
    const alerts = document.querySelector(".restore-alerts");
    expect(alerts).not.toBeNull();
    expect(alerts!.contains(document.activeElement)).toBe(true);
  });

  it("disables Start for missing and wrong_hash models with Settings link buttons only when Restore switch is on", () => {
    const cases: Array<{ state: "missing" | "wrong_hash"; reason: string }> = [
      { state: "missing", reason: "Model missing" },
      { state: "wrong_hash", reason: "Model damaged" },
    ];

    for (const { state, reason } of cases) {
      const onNavigateSettings = vi.fn();
      const rendered = renderScreen({
        triageItems: FIVE_VERDICT_FIXTURES,
        onNavigateSettings,
        appState: makeAppState({
          model: {
            state,
            path: "D:\\Melomae\\apollo.onnx",
            expectedSha256: "abc",
            actualSha256: state === "wrong_hash" ? "def" : null,
          },
        }),
      });

      expect(screen.getByRole("button", { name: "Restore 3" })).toBeDisabled();
      expect(screen.queryByText("Model hash mismatch")).not.toBeInTheDocument();
      const reasonBtn = screen.getByRole("button", { name: reason });
      fireEvent.click(reasonBtn);
      expect(onNavigateSettings).toHaveBeenCalledOnce();

      fireEvent.click(screen.getByRole("switch", { name: "Restore" }));
      expect(screen.getByRole("button", { name: "Encode 3" })).toBeEnabled();
      expect(screen.queryByRole("button", { name: reason })).not.toBeInTheDocument();

      rendered.unmount();
    }
  });

  it("shows relative folder under file names, hides it at root, and disambiguates multiple roots", () => {
    // Single root: subfolder shown, file directly in root has no second line.
    const single = renderScreen({
      triageItems: [
        makeRow({ path: "D:\\Music\\01.mp3", verdict: "restore" }),
        makeRow({ path: "D:\\Music\\Album\\01.mp3", verdict: "restore" }),
      ],
    });
    expect(screen.getByRole("checkbox", { name: "Select 01.mp3" })).toBeInTheDocument();
    expect(
      screen.getByRole("checkbox", { name: "Select 01.mp3 in Album" }),
    ).toBeInTheDocument();
    expect(single.container.querySelectorAll(".restore-file-folder")).toHaveLength(1);
    expect(single.container.querySelector(".restore-file-folder")).toHaveTextContent(
      "Album",
    );
    single.unmount();

    // Two roots with the same relative folder path: root name is prepended.
    const multi = renderScreen({
      triageItems: [
        makeRow({
          path: "D:\\RootA\\Rock\\01.mp3",
          scanRoot: "D:\\RootA",
          verdict: "restore",
        }),
        makeRow({
          path: "D:\\RootB\\Rock\\01.mp3",
          scanRoot: "D:\\RootB",
          verdict: "restore",
        }),
      ],
    });
    expect(
      screen.getByRole("checkbox", { name: "Select 01.mp3 in RootA\\Rock" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("checkbox", { name: "Select 01.mp3 in RootB\\Rock" }),
    ).toBeInTheDocument();
    const folders = Array.from(
      multi.container.querySelectorAll(".restore-file-folder"),
    ).map((el) => el.textContent);
    expect(folders).toEqual(["RootA\\Rock", "RootB\\Rock"]);
    multi.unmount();

    // Same file names with no scan root on the rows still differ.
    const noRoots = renderScreen({
      triageItems: [
        makeRow({
          path: "D:\\Alpha\\Rock\\01.mp3",
          scanRoot: null,
          verdict: "restore",
        }),
        makeRow({
          path: "D:\\Beta\\Rock\\01.mp3",
          scanRoot: null,
          verdict: "restore",
        }),
      ],
    });
    expect(
      screen.getByRole("checkbox", { name: "Select 01.mp3 in Alpha\\Rock" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("checkbox", { name: "Select 01.mp3 in Beta\\Rock" }),
    ).toBeInTheDocument();
    noRoots.unmount();
  });

  it("renders No matching files outside the ARIA grid when filters match zero rows", () => {
    const { rerender } = render(
      <RestoreScreenView
        appState={makeAppState()}
        bridge={createBridgeState()}
        triageItems={[makeRow({ path: "D:\\Music\\01.mp3", verdict: "restore" })]}
        onStartScan={vi.fn().mockResolvedValue({ attemptId: 1 })}
        onCancelScan={vi.fn().mockResolvedValue(null)}
        onStartBatch={vi.fn().mockResolvedValue({ attemptId: 2 })}
        onSaveSettings={vi.fn()}
        onValidateOutputFolder={vi.fn()}
        onNavigateQueue={vi.fn()}
        onRefreshTriage={vi.fn().mockResolvedValue([])}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: /Can restore/ }));
    rerender(
      <RestoreScreenView
        appState={makeAppState()}
        bridge={createBridgeState()}
        triageItems={[makeRow({ path: "D:\\Music\\02.flac", verdict: "lossless" })]}
        onStartScan={vi.fn().mockResolvedValue({ attemptId: 1 })}
        onCancelScan={vi.fn().mockResolvedValue(null)}
        onStartBatch={vi.fn().mockResolvedValue({ attemptId: 2 })}
        onSaveSettings={vi.fn()}
        onValidateOutputFolder={vi.fn()}
        onNavigateQueue={vi.fn()}
        onRefreshTriage={vi.fn().mockResolvedValue([])}
      />,
    );

    const grid = screen.getByRole("grid", { name: "Files" });
    expect(within(grid).queryByText("No matching files")).toBeNull();
    const emptyMsg = screen.getByText("No matching files");
    expect(emptyMsg).toHaveAttribute("role", "status");
    expect(grid.contains(emptyMsg)).toBe(false);
  });

  it("uses one tab stop for rows and recovers focus on filter, rescan, and mouse scroll-out", async () => {
    const rows = Array.from({ length: 200 }, (_, idx) =>
      makeRow({
        path: `D:\\Music\\track-${String(idx).padStart(3, "0")}.mp3`,
        verdict: idx === 1 ? "restore" : "lossless",
      }),
    );

    const { rerender } = render(
      <RestoreScreenView
        appState={makeAppState()}
        bridge={createBridgeState()}
        triageItems={rows}
        onStartScan={vi.fn().mockResolvedValue({ attemptId: 1 })}
        onCancelScan={vi.fn().mockResolvedValue(null)}
        onStartBatch={vi.fn().mockResolvedValue({ attemptId: 2 })}
        onSaveSettings={vi.fn()}
        onValidateOutputFolder={vi.fn()}
        onNavigateQueue={vi.fn()}
        onRefreshTriage={vi.fn().mockResolvedValue([])}
      />,
    );

    const grid = screen.getByRole("grid", { name: "Files" });
    // Only the active roving row is a tab stop; row checkboxes have tabindex="-1".
    const rowCheckboxes = Array.from(
      grid.querySelectorAll<HTMLInputElement>("input.restore-checkbox"),
    ).slice(1); // skip header checkbox
    expect(rowCheckboxes.length).toBeGreaterThan(0);
    for (const box of rowCheckboxes) {
      expect(box).toHaveAttribute("tabindex", "-1");
    }
    expect(grid.querySelectorAll("[role='row'][tabindex='0']")).toHaveLength(1);

    // 1. Focus row 1 ("restore"), then filter it out via rescan -> focus moves to nearest row.
    const row1 = grid.querySelector("[data-row-index='1']") as HTMLElement;
    act(() => {
      row1.focus();
    });
    expect(document.activeElement).toBe(row1);

    const withoutRow1 = rows.filter((r) => r.path !== rows[1].path);
    rerender(
      <RestoreScreenView
        appState={makeAppState()}
        bridge={createBridgeState()}
        triageItems={withoutRow1}
        onStartScan={vi.fn().mockResolvedValue({ attemptId: 1 })}
        onCancelScan={vi.fn().mockResolvedValue(null)}
        onStartBatch={vi.fn().mockResolvedValue({ attemptId: 2 })}
        onSaveSettings={vi.fn()}
        onValidateOutputFolder={vi.fn()}
        onNavigateQueue={vi.fn()}
        onRefreshTriage={vi.fn().mockResolvedValue([])}
      />,
    );
    await waitFor(() => {
      const active = document.activeElement as HTMLElement | null;
      expect(active?.getAttribute("role")).toBe("row");
      expect(active?.getAttribute("data-row-index")).toBe("1");
    });

    // 2. Scroll the focused row out of the virtual viewport with the mouse -> focus moves to nearest visible row.
    const viewport = grid.querySelector(".restore-grid-viewport") as HTMLElement;
    fireEvent.scroll(viewport, { target: { scrollTop: 120 * 36 } });
    await waitFor(() => {
      const active = document.activeElement as HTMLElement | null;
      expect(active?.getAttribute("role")).toBe("row");
      const activeIdx = Number(active?.getAttribute("data-row-index"));
      expect(activeIdx).toBeGreaterThan(50);
    });

    // 3. Filter leaving zero matching rows -> focus moves to the heading (header checkbox is aria-disabled).
    const restoreSingle = [makeRow({ path: "D:\\Music\\only.mp3", verdict: "restore" })];
    rerender(
      <RestoreScreenView
        appState={makeAppState()}
        bridge={createBridgeState()}
        triageItems={restoreSingle}
        onStartScan={vi.fn().mockResolvedValue({ attemptId: 1 })}
        onCancelScan={vi.fn().mockResolvedValue(null)}
        onStartBatch={vi.fn().mockResolvedValue({ attemptId: 2 })}
        onSaveSettings={vi.fn()}
        onValidateOutputFolder={vi.fn()}
        onNavigateQueue={vi.fn()}
        onRefreshTriage={vi.fn().mockResolvedValue([])}
      />,
    );
    const onlyRow = grid.querySelector("[data-row-index='0']") as HTMLElement;
    act(() => {
      onlyRow.focus();
    });
    fireEvent.click(screen.getByRole("button", { name: /Can restore/ }));
    rerender(
      <RestoreScreenView
        appState={makeAppState()}
        bridge={createBridgeState()}
        triageItems={[makeRow({ path: "D:\\Music\\other.flac", verdict: "lossless" })]}
        onStartScan={vi.fn().mockResolvedValue({ attemptId: 1 })}
        onCancelScan={vi.fn().mockResolvedValue(null)}
        onStartBatch={vi.fn().mockResolvedValue({ attemptId: 2 })}
        onSaveSettings={vi.fn()}
        onValidateOutputFolder={vi.fn()}
        onNavigateQueue={vi.fn()}
        onRefreshTriage={vi.fn().mockResolvedValue([])}
      />,
    );
    const heading = screen.getByRole("heading", { level: 1, name: "Restore" });
    await waitFor(() => {
      expect(document.activeElement).toBe(heading);
    });
  });

  it("guards Add/Output/Cancel double-clicks, keeps Cancel outside live region, and marks batch running on batch:null", async () => {
    // 1. Add folder, Add files, and Output folder ignore second click while picker is open.
    let resolveFolder!: (value: string[] | null) => void;
    mockOpenDialog.mockImplementationOnce(
      () => new Promise<string[] | null>((resolve) => { resolveFolder = resolve; }),
    );
    const rendered = renderScreen({ triageItems: FIVE_VERDICT_FIXTURES });
    const addFolderBtn = screen.getByRole("button", { name: "Add folder" });
    fireEvent.click(addFolderBtn);
    fireEvent.click(addFolderBtn);
    expect(mockOpenDialog).toHaveBeenCalledTimes(1);
    await act(async () => {
      resolveFolder(null);
    });

    let resolveFiles!: (value: string[] | null) => void;
    mockOpenDialog.mockImplementationOnce(
      () => new Promise<string[] | null>((resolve) => { resolveFiles = resolve; }),
    );
    const addFilesBtn = screen.getByRole("button", { name: "Add files" });
    fireEvent.click(addFilesBtn);
    fireEvent.click(addFilesBtn);
    expect(mockOpenDialog).toHaveBeenCalledTimes(2);
    await act(async () => {
      resolveFiles(null);
    });

    let resolveOut!: (value: string[] | null) => void;
    mockOpenDialog.mockImplementationOnce(
      () => new Promise<string[] | null>((resolve) => { resolveOut = resolve; }),
    );
    const outBtn = screen.getByRole("button", { name: /^Output:/ });
    fireEvent.click(outBtn);
    fireEvent.click(outBtn);
    expect(mockOpenDialog).toHaveBeenCalledTimes(3);
    await act(async () => {
      resolveOut(null);
    });

    // Unreadable row omits aria-selected.
    const corruptRow = screen
      .getByRole("checkbox", { name: /Select e-corrupt\.mp3/ })
      .closest("[role='row']") as HTMLElement;
    expect(corruptRow).not.toHaveAttribute("aria-selected");
    const restoreRow = screen
      .getByRole("checkbox", { name: /Select a-restore\.mp3/ })
      .closest("[role='row']") as HTMLElement;
    expect(restoreRow).toHaveAttribute("aria-selected", "true");
    rendered.unmount();

    // 2. Cancel ignores second click while pending and sits outside the scan live region.
    let resolveCancel!: (value: null) => void;
    const onCancelScan = vi.fn(
      () => new Promise<null>((resolve) => { resolveCancel = resolve; }),
    );
    const scanRender = renderScreen({
      triageItems: FIVE_VERDICT_FIXTURES.slice(0, 2),
      bridge: makeScanBridge(10, 20),
      onCancelScan,
    });
    const cancelBtn = screen.getByRole("button", { name: "Cancel" });
    expect(cancelBtn.closest("[aria-live]")).toBeNull();
    expect(cancelBtn.closest("[role='status']")).toBeNull();
    expect(screen.getByText("10 / 20").closest("[role='status']")).not.toBeNull();
    fireEvent.click(cancelBtn);
    fireEvent.click(cancelBtn);
    expect(onCancelScan).toHaveBeenCalledOnce();
    await act(async () => {
      resolveCancel(null);
    });
    scanRender.unmount();

    // 3. Batch counts as running as soon as batch:null has a non-terminal event (before job streams).
    const batchStartedBridge: BridgeState = {
      processStartId: 1,
      streams: {
        "batch:null": {
          key: "batch:null",
          jobId: null,
          attemptId: 9,
          lastSeq: 1,
          latest: {
            jobId: null,
            runKind: "batch",
            attemptId: 9,
            seq: 1,
            stage: "decoding",
            payload: {
              kind: "batchProgress",
              done: 0,
              total: 3,
            } as unknown as Envelope["payload"],
          },
          latestByStage: {},
          fallbackMessage: null,
        },
      },
    };
    renderScreen({
      triageItems: FIVE_VERDICT_FIXTURES,
      bridge: batchStartedBridge,
    });
    expect(screen.getByRole("button", { name: "Restore 3" })).toBeDisabled();
    expect(screen.getByText("Batch running")).toBeInTheDocument();
  });

  it("derives focused row index from path across removal, insertion, sort, and filter", () => {
    const a = makeRow({ path: "D:\\Music\\a.mp3", verdict: "lossless" });
    const b = makeRow({ path: "D:\\Music\\b.mp3", verdict: "lossless" });
    const c = makeRow({ path: "D:\\Music\\c.mp3", verdict: "restore" });
    const d = makeRow({ path: "D:\\Music\\d.mp3", verdict: "lossless" });
    const z0 = makeRow({ path: "D:\\Music\\z0.mp3", verdict: "lossless" });
    const makeProps = (items: TriageView[]) => ({
      appState: makeAppState(),
      bridge: createBridgeState(),
      triageItems: items,
      onStartScan: vi.fn().mockResolvedValue({ attemptId: 1 }),
      onCancelScan: vi.fn().mockResolvedValue(null),
      onStartBatch: vi.fn().mockResolvedValue({ attemptId: 2 }),
      onSaveSettings: vi.fn(),
      onValidateOutputFolder: vi.fn(),
      onNavigateQueue: vi.fn(),
      onRefreshTriage: vi.fn().mockResolvedValue(items),
    });

    const { rerender } = render(<RestoreScreenView {...makeProps([a, b, c, d])} />);
    const grid = screen.getByRole("grid", { name: "Files" });
    const rowC = () =>
      screen.getByRole("checkbox", { name: "Select c.mp3" }).closest("[role='row']") as HTMLElement;
    const box = (name: string) =>
      screen.getByRole("checkbox", { name: `Select ${name}` }) as HTMLInputElement;

    // Focus c.mp3 (index 2, checked by default).
    act(() => {
      rowC().focus();
    });
    expect(box("c.mp3").checked).toBe(true);

    // 1. Remove a.mp3 before focused c.mp3 -> Space toggles c.mp3 (NOT d.mp3).
    rerender(<RestoreScreenView {...makeProps([b, c, d])} />);
    expect(document.activeElement).toBe(rowC());
    fireEvent.keyDown(rowC(), { key: " " });
    expect(box("c.mp3").checked).toBe(false);
    expect(box("d.mp3").checked).toBe(false);

    // Shift+ArrowDown from c.mp3 selects c.mp3 and d.mp3 (NOT b.mp3).
    fireEvent.keyDown(rowC(), { key: "ArrowDown", shiftKey: true });
    expect(box("c.mp3").checked).toBe(true);
    expect(box("d.mp3").checked).toBe(true);
    expect(box("b.mp3").checked).toBe(false);

    // 2. Insert a.mp3 and z0.mp3 before c.mp3 -> Space toggles c.mp3 (NOT b.mp3).
    rerender(<RestoreScreenView {...makeProps([a, z0, b, c, d])} />);
    act(() => {
      rowC().focus();
    });
    fireEvent.keyDown(rowC(), { key: " " });
    expect(box("c.mp3").checked).toBe(false);
    expect(box("b.mp3").checked).toBe(false);

    // Shift+ArrowUp from c.mp3 selects b.mp3 and c.mp3 (NOT a.mp3 or z0.mp3).
    fireEvent.keyDown(rowC(), { key: "ArrowUp", shiftKey: true });
    expect(box("b.mp3").checked).toBe(true);
    expect(box("c.mp3").checked).toBe(true);
    expect(box("a.mp3").checked).toBe(false);
    expect(box("z0.mp3").checked).toBe(false);

    // 3. Re-sort list ([d, c, b, a, z0]) while c.mp3 is focused -> focus stays on c.mp3 and Space toggles c.mp3.
    act(() => {
      rowC().focus();
    });
    rerender(<RestoreScreenView {...makeProps([d, c, b, a, z0])} />);
    expect(document.activeElement).toBe(rowC());
    fireEvent.keyDown(rowC(), { key: " " });
    expect(box("c.mp3").checked).toBe(false);
    expect(box("b.mp3").checked).toBe(true);
    expect(box("d.mp3").checked).toBe(true);

    // 4. Filter to "Can restore" (c.mp3 moves to index 0) -> Space toggles c.mp3, Ctrl+A selects visible only.
    fireEvent.click(screen.getByRole("button", { name: /Can restore/ }));
    act(() => {
      rowC().focus();
    });
    fireEvent.keyDown(rowC(), { key: " " });
    expect(box("c.mp3").checked).toBe(true);
    fireEvent.keyDown(grid, { key: "a", ctrlKey: true });
    expect(box("c.mp3").checked).toBe(true);
    expect(screen.getByText("3 of 5")).toBeInTheDocument(); // c + b (hidden) + d (hidden)
  });

  it("moves focus to Add folder when a rescan leaves zero rows", async () => {
    const only = makeRow({ path: "D:\\Music\\only.mp3", verdict: "restore" });
    const makeProps = (items: TriageView[]) => ({
      appState: makeAppState(),
      bridge: createBridgeState(),
      triageItems: items,
      onStartScan: vi.fn().mockResolvedValue({ attemptId: 1 }),
      onCancelScan: vi.fn().mockResolvedValue(null),
      onStartBatch: vi.fn().mockResolvedValue({ attemptId: 2 }),
      onSaveSettings: vi.fn(),
      onValidateOutputFolder: vi.fn(),
      onNavigateQueue: vi.fn(),
      onRefreshTriage: vi.fn().mockResolvedValue(items),
    });

    const { rerender } = render(<RestoreScreenView {...makeProps([only])} />);
    const row0 = screen
      .getByRole("checkbox", { name: "Select only.mp3" })
      .closest("[role='row']") as HTMLElement;
    act(() => {
      row0.focus();
    });
    expect(document.activeElement).toBe(row0);

    rerender(<RestoreScreenView {...makeProps([])} />);
    const addFolderBtn = await screen.findByRole("button", {
      name: "Add folder",
    });
    await waitFor(() => {
      expect(document.activeElement).toBe(addFolderBtn);
    });
  });

  it("does not steal focus to Add folder on rescan to zero rows while a dialog is open", async () => {
    const only = makeRow({ path: "D:\\Music\\only.mp3", verdict: "restore" });
    const { rerender } = render(<RestoreScreenView {...makeRestoreProps([only])} />);
    const row0 = screen
      .getByRole("checkbox", { name: "Select only.mp3" })
      .closest("[role='row']") as HTMLElement;
    act(() => {
      row0.focus();
    });
    const dialog = document.createElement("dialog");
    dialog.setAttribute("open", "");
    document.body.appendChild(dialog);
    rerender(<RestoreScreenView {...makeRestoreProps([])} />);
    const addFolderBtn = screen.getByRole("button", { name: "Add folder" });
    const activeAfter = document.activeElement;
    dialog.remove();
    expect(activeAfter).not.toBe(addFolderBtn);
    expect(activeAfter).toBe(document.body);
  });

  it("does not steal focus to the header checkbox on filter to zero rows while a dialog is open", async () => {
    const only = makeRow({ path: "D:\\Music\\only.mp3", verdict: "restore" });
    const { rerender } = render(<RestoreScreenView {...makeRestoreProps([only])} />);
    const onlyRow = screen
      .getByRole("checkbox", { name: "Select only.mp3" })
      .closest("[role='row']") as HTMLElement;
    act(() => {
      onlyRow.focus();
    });
    fireEvent.click(screen.getByRole("button", { name: /Can restore/ }));
    const dialog = document.createElement("dialog");
    dialog.setAttribute("open", "");
    document.body.appendChild(dialog);
    rerender(
      <RestoreScreenView
        {...makeRestoreProps([
          makeRow({ path: "D:\\Music\\other.flac", verdict: "lossless" }),
        ])}
      />,
    );
    const headerBox = screen.getByRole("checkbox", {
      name: "Select visible files",
    });
    const activeAfter = document.activeElement;
    dialog.remove();
    expect(activeAfter).not.toBe(headerBox);
    expect(activeAfter).toBe(document.body);
  });

  it("does not steal focus to the current row on rescan while a dialog is open", async () => {
    const a = makeRow({ path: "D:\\Music\\a.mp3", verdict: "restore" });
    const b = makeRow({ path: "D:\\Music\\b.mp3", verdict: "restore" });
    const c = makeRow({ path: "D:\\Music\\c.mp3", verdict: "restore" });
    const { rerender } = render(<RestoreScreenView {...makeRestoreProps([a, b])} />);
    const rowA = screen
      .getByRole("checkbox", { name: "Select a.mp3" })
      .closest("[role='row']") as HTMLElement;
    act(() => {
      rowA.focus();
    });
    const dialog = document.createElement("dialog");
    dialog.setAttribute("open", "");
    document.body.appendChild(dialog);
    rerender(<RestoreScreenView {...makeRestoreProps([b, c])} />);
    const activeAfter = document.activeElement;
    dialog.remove();
    expect(activeAfter?.getAttribute("role")).not.toBe("row");
    expect(activeAfter).toBe(document.body);
  });

  it("does not steal focus to the nearest row on scroll-out while a dialog is open", async () => {
    const rows = Array.from({ length: 200 }, (_, idx) =>
      makeRow({
        path: `D:\\Music\\track-${String(idx).padStart(3, "0")}.mp3`,
        verdict: idx === 1 ? "restore" : "lossless",
      }),
    );
    const { rerender } = render(<RestoreScreenView {...makeRestoreProps(rows)} />);
    const grid = screen.getByRole("grid", { name: "Files" });
    const row1 = grid.querySelector("[data-row-index='1']") as HTMLElement;
    act(() => {
      row1.focus();
    });
    const withoutRow1 = rows.filter((r) => r.path !== rows[1].path);
    rerender(<RestoreScreenView {...makeRestoreProps(withoutRow1)} />);
    await waitFor(() => {
      const active = document.activeElement as HTMLElement | null;
      expect(active?.getAttribute("role")).toBe("row");
    });
    const dialog = document.createElement("dialog");
    dialog.setAttribute("open", "");
    document.body.appendChild(dialog);
    const viewport = grid.querySelector(
      ".restore-grid-viewport",
    ) as HTMLElement;
    fireEvent.scroll(viewport, { target: { scrollTop: 120 * 36 } });
    const activeAfter = document.activeElement;
    dialog.remove();
    expect(activeAfter?.getAttribute("role")).not.toBe("row");
    expect(activeAfter).toBe(document.body);
  });

  it("keeps Details buttons out of tab order with unique names, Enter to open, and Escape returning focus", () => {
    renderScreen({
      triageItems: [
        makeRow({
          path: "D:\\Music\\first.mp3",
          verdict: "unreadable",
          reason: "unsupported feature: core (probe): no suitable format reader found",
        }),
        makeRow({
          path: "D:\\Music\\second.mp3",
          verdict: "unreadable",
          reason: "unsupported feature: core (probe): no suitable format reader found",
        }),
      ],
    });

    const firstBtn = screen.getByRole("button", { name: "Details for first.mp3" });
    const secondBtn = screen.getByRole("button", { name: "Details for second.mp3" });
    expect(firstBtn).toHaveAttribute("tabindex", "-1");
    expect(secondBtn).toHaveAttribute("tabindex", "-1");

    const row0 = firstBtn.closest("[role='row']") as HTMLElement;
    act(() => {
      row0.focus();
    });
    fireEvent.keyDown(row0, { key: "Enter" });
    expect(screen.getByRole("region", { name: "Details for first.mp3" })).toBeInTheDocument();

    fireEvent.keyDown(document, { key: "Escape" });
    expect(screen.queryByRole("region", { name: "Details for first.mp3" })).not.toBeInTheDocument();
    expect(document.activeElement).toBe(row0);
  });

  it("moves focus to the row on checkbox click so arrows, Home, End, and Page keys work", async () => {
    const rows = Array.from({ length: 20 }, (_, idx) =>
      makeRow({
        path: `D:\\Music\\track-${String(idx).padStart(2, "0")}.mp3`,
        verdict: "lossless",
      }),
    );
    renderScreen({ triageItems: rows });

    const box1 = screen.getByRole("checkbox", { name: "Select track-01.mp3" });
    const row1 = box1.closest("[role='row']") as HTMLElement;
    fireEvent.click(box1);
    expect(document.activeElement).toBe(row1);

    fireEvent.keyDown(document.activeElement!, { key: "ArrowDown" });
    expect(document.activeElement?.getAttribute("data-row-index")).toBe("2");

    fireEvent.keyDown(document.activeElement!, { key: "PageDown" });
    await waitFor(() => {
      expect(Number(document.activeElement?.getAttribute("data-row-index"))).toBeGreaterThan(2);
    });

    fireEvent.keyDown(document.activeElement!, { key: "Home" });
    expect(document.activeElement?.getAttribute("data-row-index")).toBe("0");

    fireEvent.keyDown(document.activeElement!, { key: "End" });
    await waitFor(() => {
      expect(document.activeElement?.getAttribute("data-row-index")).toBe("19");
    });
  });

  it("focuses target row via effect after End renders a far virtual row", async () => {
    const rows = Array.from({ length: 5000 }, (_, idx) =>
      makeRow({
        path: `D:\\Music\\track-${String(idx).padStart(4, "0")}.mp3`,
        verdict: "lossless",
      }),
    );
    renderScreen({ triageItems: rows });

    const grid = screen.getByRole("grid", { name: "Files" });
    const row0 = grid.querySelector("[data-row-index='0']") as HTMLElement;
    act(() => {
      row0.focus();
    });
    // Press End without scrolling yet; row 4999 is not mounted on the first frame.
    fireEvent.keyDown(row0, { key: "End" });
    expect(grid.querySelector("[data-row-index='4999']")).toBeNull();

    // Wait past one animation frame, then scroll so row 4999 mounts (no manual focus call).
    await new Promise((r) => setTimeout(r, 60));
    const viewport = grid.querySelector(".restore-grid-viewport") as HTMLElement;
    fireEvent.scroll(viewport, { target: { scrollTop: 5000 * 36 } });

    await waitFor(() => {
      expect(document.activeElement?.getAttribute("data-row-index")).toBe("4999");
    });
  });

  it("disambiguates duplicate file names when one row has a scan root and one does not", () => {
    const matched = makeRow({
      path: "D:\\Root\\01.mp3",
      scanRoot: "D:\\Root",
      verdict: "restore",
    });
    const unmatched = makeRow({
      path: "E:\\Other\\01.mp3",
      scanRoot: null,
      verdict: "restore",
    });

    // Order 1: matched first, unmatched second.
    const first = renderScreen({
      triageItems: [matched, unmatched],
    });
    expect(
      screen.getByRole("checkbox", { name: "Select 01.mp3 in Root" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("checkbox", { name: "Select 01.mp3 in Other" }),
    ).toBeInTheDocument();
    first.unmount();

    // Order 2: unmatched first, matched second.
    const second = renderScreen({
      triageItems: [unmatched, matched],
    });
    expect(
      screen.getByRole("checkbox", { name: "Select 01.mp3 in Other" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("checkbox", { name: "Select 01.mp3 in Root" }),
    ).toBeInTheDocument();
    second.unmount();

    // Subfolder collision where matched label matches unmatched parent name.
    const subMatched = makeRow({
      path: "D:\\Root\\Rock\\01.mp3",
      scanRoot: "D:\\Root",
      verdict: "restore",
    });
    const subUnmatched = makeRow({
      path: "E:\\Other\\Rock\\01.mp3",
      scanRoot: null,
      verdict: "restore",
    });
    const third = renderScreen({
      triageItems: [subMatched, subUnmatched],
    });
    expect(
      screen.getByRole("checkbox", { name: "Select 01.mp3 in Root\\Rock" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("checkbox", { name: "Select 01.mp3 in Other\\Rock" }),
    ).toBeInTheDocument();
    third.unmount();
  });

  it("shows short outcome words instead of Cannot decode and keeps raw detail behind Details", () => {
    const droppedRow = makeRow({
      path: "D:\\Music\\dropped.mp3",
      verdict: "restore",
    });
    const droppedManyRow = makeRow({
      path: "D:\\Music\\dropped-many.mp3",
      verdict: "restore",
    });
    const fallbackRow = makeRow({
      path: "D:\\Music\\fallback.mp3",
      verdict: "restore",
    });
    const tagWarnRow = makeRow({
      path: "D:\\Music\\tagwarn.mp3",
      verdict: "restore",
    });
    const outcomes: JobOutcomeView[] = [
      {
        jobId: 1,
        inputPath: droppedRow.path,
        outputPath: "D:\\Output\\dropped.flac",
        result: "restored",
        error: null,
        skipReason: null,
        unsupportedFields: ["ISRC"],
        clamped: 0,
        device: "gpu",
        fallbackReason: null,
        tagWarning: null,
      },
      {
        jobId: 2,
        inputPath: droppedManyRow.path,
        outputPath: "D:\\Output\\dropped-many.flac",
        result: "restored",
        error: null,
        skipReason: null,
        unsupportedFields: ["ISRC", "REPLAYGAIN_TRACK_GAIN", "MUSICBRAINZ_TRACKID"],
        clamped: 0,
        device: "gpu",
        fallbackReason: null,
        tagWarning: null,
      },
      {
        jobId: 3,
        inputPath: fallbackRow.path,
        outputPath: "D:\\Output\\fallback.flac",
        result: "restored",
        error: null,
        skipReason: null,
        unsupportedFields: [],
        clamped: 0,
        device: "cpu",
        fallbackReason: "CPU fallback: CUDA out of memory while loading weights",
        tagWarning: null,
      },
      {
        jobId: 4,
        inputPath: tagWarnRow.path,
        outputPath: "D:\\Output\\tagwarn.flac",
        result: "restored",
        error: null,
        skipReason: null,
        unsupportedFields: [],
        clamped: 0,
        device: "gpu",
        fallbackReason: null,
        tagWarning: "Could not copy embedded cover art frame from source header",
      },
    ];

    renderScreen({
      triageItems: [droppedRow, droppedManyRow, fallbackRow, tagWarnRow],
      bridge: makeBatchFinishedBridge(outcomes),
    });

    expect(screen.queryByText("Cannot decode")).not.toBeInTheDocument();
    expect(screen.getByText("Dropped tags: ISRC")).toBeInTheDocument();
    expect(screen.getByText("Dropped 3 tags")).toBeInTheDocument();
    expect(screen.getByText("CPU instead of GPU")).toBeInTheDocument();
    expect(screen.getByText("Tag warning")).toBeInTheDocument();

    fireEvent.click(
      screen.getByRole("button", { name: "Details for dropped-many.mp3" }),
    );
    expect(
      screen.getByText("Dropped tags: ISRC, REPLAYGAIN_TRACK_GAIN, MUSICBRAINZ_TRACKID"),
    ).toBeInTheDocument();
    fireEvent.keyDown(document, { key: "Escape" });

    fireEvent.click(
      screen.getByRole("button", { name: "Details for fallback.mp3" }),
    );
    expect(
      screen.getByText("CPU fallback: CUDA out of memory while loading weights"),
    ).toBeInTheDocument();
    fireEvent.keyDown(document, { key: "Escape" });

    fireEvent.click(
      screen.getByRole("button", { name: "Details for tagwarn.mp3" }),
    );
    expect(
      screen.getByText("Could not copy embedded cover art frame from source header"),
    ).toBeInTheDocument();
  });

  it("replaces folder line with outcome reason and keeps folder inline for duplicate names with reasons", () => {
    const singleSub = makeRow({
      path: "D:\\Music\\Album\\solo.mp3",
      verdict: "restore",
    });
    const dupA = makeRow({
      path: "D:\\Music\\Rock\\01.mp3",
      verdict: "restore",
    });
    const dupB = makeRow({
      path: "D:\\Music\\Jazz\\01.mp3",
      verdict: "restore",
    });
    const outcomes: JobOutcomeView[] = [
      {
        jobId: 1,
        inputPath: singleSub.path,
        outputPath: "D:\\Output\\Album\\solo.flac",
        result: "restored",
        error: null,
        skipReason: null,
        unsupportedFields: ["ISRC"],
        clamped: 0,
        device: "gpu",
        fallbackReason: null,
        tagWarning: null,
      },
      {
        jobId: 2,
        inputPath: dupA.path,
        outputPath: "D:\\Output\\Rock\\01.flac",
        result: "restored",
        error: null,
        skipReason: null,
        unsupportedFields: ["ISRC"],
        clamped: 0,
        device: "gpu",
        fallbackReason: null,
        tagWarning: null,
      },
      {
        jobId: 3,
        inputPath: dupB.path,
        outputPath: "D:\\Output\\Jazz\\01.flac",
        result: "skipped",
        error: null,
        skipReason: "Output already exists",
        unsupportedFields: [],
        clamped: 0,
        device: null,
        fallbackReason: null,
        tagWarning: null,
      },
    ];

    renderScreen({
      triageItems: [singleSub, dupA, dupB],
      bridge: makeBatchFinishedBridge(outcomes),
    });

    // Solo subfolder row with reason: never 3 lines; folder stays in title and checkbox name.
    const soloCheckbox = screen.getByRole("checkbox", {
      name: "Select solo.mp3 in Album",
    });
    const soloRow = soloCheckbox.closest("[role='row']") as HTMLElement;
    const soloNameCell = soloRow.querySelector(".restore-cell-name") as HTMLElement;
    expect(soloNameCell.querySelector(".restore-file-folder")).toBeNull();
    expect(soloNameCell.querySelector(".restore-file-name")).toHaveAttribute(
      "title",
      singleSub.path,
    );
    expect(soloNameCell.querySelector(".restore-row-reason-line")).toHaveTextContent(
      "Dropped tags: ISRC",
    );
    expect(soloNameCell.querySelector(".restore-row-reason-folder")).toBeNull();

    // Duplicate-name rows both with reasons: still 2 lines, short folder shown before reason on same line.
    const dupACheckbox = screen.getByRole("checkbox", {
      name: "Select 01.mp3 in Rock",
    });
    const dupARow = dupACheckbox.closest("[role='row']") as HTMLElement;
    const dupANameCell = dupARow.querySelector(".restore-cell-name") as HTMLElement;
    expect(dupANameCell.querySelector(".restore-file-folder")).toBeNull();
    expect(dupANameCell.querySelector(".restore-row-reason-line")).toHaveTextContent(
      "Rock · Dropped tags: ISRC",
    );

    const dupBCheckbox = screen.getByRole("checkbox", {
      name: "Select 01.mp3 in Jazz",
    });
    const dupBRow = dupBCheckbox.closest("[role='row']") as HTMLElement;
    const dupBNameCell = dupBRow.querySelector(".restore-cell-name") as HTMLElement;
    expect(dupBNameCell.querySelector(".restore-file-folder")).toBeNull();
    expect(dupBNameCell.querySelector(".restore-row-reason-line")).toHaveTextContent(
      "Jazz · Output already exists",
    );
  });

  it("updates untouched rows to new verdict defaults on rescan while preserving all four touch kinds", () => {
    const mkProps = (triageItems: TriageView[]) => ({
      appState: makeAppState(),
      bridge: createBridgeState(),
      triageItems,
      onStartScan: vi.fn().mockResolvedValue({ attemptId: 1 }),
      onCancelScan: vi.fn().mockResolvedValue(null),
      onStartBatch: vi.fn().mockResolvedValue({ attemptId: 2 }),
      onSaveSettings: vi.fn(),
      onValidateOutputFolder: vi.fn(),
      onNavigateQueue: vi.fn(),
      onRefreshTriage: vi.fn().mockResolvedValue(triageItems),
    });

    // 1. Untouched rows follow new verdict defaults in both directions; single toggle persists.
    const uToRestore = makeRow({ path: "D:\\Music\\a.mp3", verdict: "lossless" });
    const uToLossless = makeRow({ path: "D:\\Music\\b.mp3", verdict: "restore" });
    const singleOn = makeRow({ path: "D:\\Music\\c.mp3", verdict: "lossless" });
    const singleOff = makeRow({ path: "D:\\Music\\d.mp3", verdict: "restore" });

    const r1 = render(
      <RestoreScreenView
        {...mkProps([uToRestore, uToLossless, singleOn, singleOff])}
      />,
    );
    expect(screen.getByRole("checkbox", { name: "Select a.mp3" })).not.toBeChecked();
    expect(screen.getByRole("checkbox", { name: "Select b.mp3" })).toBeChecked();
    // Single toggles: turn c.mp3 ON and d.mp3 OFF.
    fireEvent.click(screen.getByRole("checkbox", { name: "Select c.mp3" }));
    fireEvent.click(screen.getByRole("checkbox", { name: "Select d.mp3" }));
    expect(screen.getByRole("checkbox", { name: "Select c.mp3" })).toBeChecked();
    expect(screen.getByRole("checkbox", { name: "Select d.mp3" })).not.toBeChecked();

    r1.rerender(
      <RestoreScreenView
        {...mkProps([
          makeRow({ path: "D:\\Music\\a.mp3", verdict: "restore" }),
          makeRow({ path: "D:\\Music\\b.mp3", verdict: "lossless" }),
          makeRow({ path: "D:\\Music\\c.mp3", verdict: "lossless" }),
          makeRow({ path: "D:\\Music\\d.mp3", verdict: "restore" }),
        ])}
      />,
    );
    expect(screen.getByRole("checkbox", { name: "Select a.mp3" })).toBeChecked();
    expect(screen.getByRole("checkbox", { name: "Select b.mp3" })).not.toBeChecked();
    expect(screen.getByRole("checkbox", { name: "Select c.mp3" })).toBeChecked();
    expect(screen.getByRole("checkbox", { name: "Select d.mp3" })).not.toBeChecked();
    r1.unmount();

    // 2. Range selection counts as a touch.
    const r2 = render(
      <RestoreScreenView
        {...mkProps([
          makeRow({ path: "D:\\Music\\r1.mp3", verdict: "lossless" }),
          makeRow({ path: "D:\\Music\\r2.mp3", verdict: "lossless" }),
        ])}
      />,
    );
    const r1Box = screen.getByRole("checkbox", { name: "Select r1.mp3" });
    fireEvent.click(r1Box); // anchor + toggle r1 ON
    fireEvent.keyDown(document.activeElement!, { key: "ArrowDown", shiftKey: true });
    expect(screen.getByRole("checkbox", { name: "Select r2.mp3" })).toBeChecked();
    r2.rerender(
      <RestoreScreenView
        {...mkProps([
          makeRow({ path: "D:\\Music\\r1.mp3", verdict: "lossless" }),
          makeRow({ path: "D:\\Music\\r2.mp3", verdict: "lossless" }),
        ])}
      />,
    );
    expect(screen.getByRole("checkbox", { name: "Select r2.mp3" })).toBeChecked();
    r2.unmount();

    // 3. Header checkbox counts as a touch.
    const r3 = render(
      <RestoreScreenView
        {...mkProps([
          makeRow({ path: "D:\\Music\\h1.mp3", verdict: "restore" }),
          makeRow({ path: "D:\\Music\\h2.mp3", verdict: "lossless" }),
        ])}
      />,
    );
    // First click selects all visible (partial -> all).
    fireEvent.click(screen.getByRole("checkbox", { name: "Select visible files" }));
    expect(screen.getByRole("checkbox", { name: "Select h2.mp3" })).toBeChecked();
    // Rescan flips h1 to lossless and h2 to restore, then back; header-touched rows keep ON.
    r3.rerender(
      <RestoreScreenView
        {...mkProps([
          makeRow({ path: "D:\\Music\\h1.mp3", verdict: "lossless" }),
          makeRow({ path: "D:\\Music\\h2.mp3", verdict: "lossless" }),
        ])}
      />,
    );
    expect(screen.getByRole("checkbox", { name: "Select h1.mp3" })).toBeChecked();
    expect(screen.getByRole("checkbox", { name: "Select h2.mp3" })).toBeChecked();
    r3.unmount();

    // 4. Ctrl+A counts as a touch.
    const r4 = render(
      <RestoreScreenView
        {...mkProps([
          makeRow({ path: "D:\\Music\\k1.mp3", verdict: "lossless" }),
          makeRow({ path: "D:\\Music\\k2.mp3", verdict: "lossless" }),
        ])}
      />,
    );
    const grid = screen.getByRole("grid", { name: "Files" });
    const row0 = grid.querySelector("[data-row-index='0']") as HTMLElement;
    act(() => {
      row0.focus();
    });
    fireEvent.keyDown(row0, { key: "a", ctrlKey: true });
    expect(screen.getByRole("checkbox", { name: "Select k1.mp3" })).toBeChecked();
    expect(screen.getByRole("checkbox", { name: "Select k2.mp3" })).toBeChecked();
    r4.rerender(
      <RestoreScreenView
        {...mkProps([
          makeRow({ path: "D:\\Music\\k1.mp3", verdict: "lossless" }),
          makeRow({ path: "D:\\Music\\k2.mp3", verdict: "lossless" }),
        ])}
      />,
    );
    expect(screen.getByRole("checkbox", { name: "Select k1.mp3" })).toBeChecked();
    expect(screen.getByRole("checkbox", { name: "Select k2.mp3" })).toBeChecked();
    r4.unmount();
  });

  it("ignores a drop while a scan is running or starting so no second scan or error occurs", async () => {
    let dropCb: ((event: { payload: unknown }) => void) | null = null;
    mockOnDragDropEvent.mockImplementationOnce(async (cb) => {
      dropCb = cb;
      return () => {};
    });

    const onStartScan = vi.fn().mockRejectedValue({
      code: "scan_already_running",
      message: "A scan is already running. Wait for it to finish or cancel it first.",
    });

    renderScreen({
      triageItems: FIVE_VERDICT_FIXTURES.slice(0, 2),
      bridge: makeScanBridge(10, 100),
      onStartScan,
    });

    await waitFor(() => {
      expect(dropCb).not.toBeNull();
    });

    // Drop while scan is active: must not call onStartScan or show an error alert.
    act(() => {
      dropCb!({ payload: { type: "drop", paths: ["D:\\Extra"] } });
    });
    await new Promise((r) => setTimeout(r, 20));
    expect(onStartScan).not.toHaveBeenCalled();
    expect(screen.queryByRole("alert")).toBeNull();
    expect(
      screen.getByRole("button", { name: "Add folder" }),
    ).toHaveAttribute("aria-disabled", "true");
    expect(
      screen.getByRole("button", { name: "Add files" }),
    ).toHaveAttribute("aria-disabled", "true");
  });

  it("keeps triageError and scan error visible even when an action error occurs", async () => {
    mockOpenDialog.mockRejectedValueOnce(new Error("picker down"));
    renderScreen({
      triageItems: FIVE_VERDICT_FIXTURES.slice(0, 1),
      triageError: {
        code: "store_error",
        message: "Melomae could not read the scanned files. Try again.",
        detail: "triage locked",
      },
      bridge: {
        streams: {
          scan: {
            key: "scan",
            jobId: null,
            attemptId: 2,
            lastSeq: 1,
            latest: {
              jobId: null,
              runKind: "scan",
              attemptId: 2,
              seq: 1,
              stage: "failed",
              payload: {
                kind: "failed",
                error: {
                  code: "scan_failed",
                  message: "Melomae could not finish scanning. Try again.",
                  detail: "scan io error",
                },
              },
            },
            latestByStage: {},
            fallbackMessage: null,
          },
        },
        processStartId: 1,
      },
    });
    fireEvent.click(screen.getByRole("button", { name: "Add folder" }));
    expect(
      await screen.findByText("Melomae could not open the folder picker. Try again."),
    ).toBeInTheDocument();
    expect(
      screen.getByText("Melomae could not read the scanned files. Try again."),
    ).toBeInTheDocument();
    expect(
      screen.getByText("Melomae could not finish scanning. Try again."),
    ).toBeInTheDocument();
    const alertsWrap = document.querySelector(".restore-alerts");
    expect(alertsWrap).not.toBeNull();
    expect(alertsWrap!.querySelectorAll('[role="alert"]')).toHaveLength(3);
  });

  it("does not mark the saved output folder invalid when the Browse dialog throws", async () => {
    mockOpenDialog.mockRejectedValueOnce(new Error("dialog crashed"));
    renderScreen({
      triageItems: FIVE_VERDICT_FIXTURES.slice(0, 1),
      appState: makeAppState({
        settings: makeSettings({ outputFolder: "D:\\Output" }),
      }),
    });
    fireEvent.click(screen.getByRole("button", { name: "Output: Output, D:\\Output" }));
    expect(
      await screen.findByText("Melomae could not open the folder picker. Try again."),
    ).toBeInTheDocument();
    expect(screen.queryByText("Output folder invalid")).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Restore 1" })).toBeEnabled();
  });

  it("shows Cancelling after Cancel scan until the scan ends", async () => {
    let resolveCancel!: (value: null) => void;
    const onCancelScan = vi.fn(
      () =>
        new Promise<null>((resolve) => {
          resolveCancel = resolve;
        }),
    );
    const { rerender } = renderScreen({
      triageItems: FIVE_VERDICT_FIXTURES.slice(0, 2),
      bridge: makeScanBridge(10, 20),
      onCancelScan,
    });
    expect(screen.queryByText("Cancelling")).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(
      screen.getByText("Cancelling", { selector: ".status-chip" }),
    ).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Cancel" })).not.toBeInTheDocument();

    await act(async () => {
      resolveCancel(null);
    });
    expect(
      screen.getByText("Cancelling", { selector: ".status-chip" }),
    ).toBeInTheDocument();

    const finished: Envelope = {
      jobId: null,
      runKind: "scan",
      attemptId: 1,
      seq: 3,
      stage: "finished",
      payload: {
        kind: "scanFinished",
        report: {
          scanned: 2,
          skipped: 0,
          removed: 0,
          unreadable: 0,
          skips: [],
          cancelled: true,
        },
      },
    };
    rerender(
      <RestoreScreenView
        appState={makeAppState()}
        bridge={{
          processStartId: 1,
          streams: {
            scan: {
              key: "scan",
              jobId: null,
              attemptId: 1,
              lastSeq: 3,
              latest: finished,
              latestByStage: { finished },
              fallbackMessage: null,
            },
          },
        }}
        triageItems={FIVE_VERDICT_FIXTURES.slice(0, 2)}
        triageError={null}
        onStartScan={vi.fn().mockResolvedValue({ attemptId: 1 })}
        onCancelScan={onCancelScan}
        onStartBatch={vi.fn().mockResolvedValue({ attemptId: 2 })}
        onSaveSettings={vi.fn()}
        onValidateOutputFolder={vi.fn()}
        onNavigateQueue={vi.fn()}
        onRefreshTriage={vi.fn().mockResolvedValue([])}
      />,
    );
    expect(screen.queryByText("Cancelling")).not.toBeInTheDocument();
    expect(screen.getByText("Scan cancelled")).toBeInTheDocument();
  });

  it("keeps a finished scan report when the scan finishes after Cancel was pressed", async () => {
    const onCancelScan = vi.fn().mockResolvedValue(null);
    const { rerender } = renderScreen({
      triageItems: FIVE_VERDICT_FIXTURES.slice(0, 2),
      bridge: makeScanBridge(10, 20),
      onCancelScan,
    });
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(
      screen.getByText("Cancelling", { selector: ".status-chip" }),
    ).toBeInTheDocument();

    const finished: Envelope = {
      jobId: null,
      runKind: "scan",
      attemptId: 1,
      seq: 3,
      stage: "finished",
      payload: {
        kind: "scanFinished",
        report: {
          scanned: 2,
          skipped: 0,
          removed: 0,
          unreadable: 0,
          skips: [
            { path: "D:\\Gone", reason: "The system cannot find the path specified.", notFound: true },
          ],
          cancelled: false,
        },
      },
    };
    rerender(
      <RestoreScreenView
        appState={makeAppState()}
        bridge={{
          processStartId: 1,
          streams: {
            scan: {
              key: "scan",
              jobId: null,
              attemptId: 1,
              lastSeq: 3,
              latest: finished,
              latestByStage: { finished },
              fallbackMessage: null,
            },
          },
        }}
        triageItems={FIVE_VERDICT_FIXTURES.slice(0, 2)}
        triageError={null}
        onStartScan={vi.fn().mockResolvedValue({ attemptId: 1 })}
        onCancelScan={onCancelScan}
        onStartBatch={vi.fn().mockResolvedValue({ attemptId: 2 })}
        onSaveSettings={vi.fn()}
        onValidateOutputFolder={vi.fn()}
        onNavigateQueue={vi.fn()}
        onRefreshTriage={vi.fn().mockResolvedValue([])}
      />,
    );
    expect(screen.queryByText("Cancelling")).not.toBeInTheDocument();
    expect(screen.queryByText("Scan cancelled")).not.toBeInTheDocument();
    expect(screen.getByText(/path\(s\) could not be opened/)).toBeInTheDocument();
  });

  it("offers five formats and shows the bitrate select only for lossy formats", () => {
    renderScreen({ triageItems: FIVE_VERDICT_FIXTURES.slice(0, 1) });
    const format = screen.getByRole("combobox", { name: "Output format" });
    expect(
      Array.from(format.querySelectorAll("option")).map((option) => option.textContent),
    ).toEqual(["FLAC", "MP3", "Ogg", "Opus", "WAV"]);
    expect(screen.queryByRole("combobox", { name: "Bitrate kb/s" })).toBeNull();

    const settings = makeSettings({
      outputFormat: "ogg",
      mp3Bitrate: 192,
      oggBitrate: 500,
      opusBitrate: 256,
    });
    renderScreen({
      appState: makeAppState({ settings }),
      triageItems: FIVE_VERDICT_FIXTURES.slice(0, 1),
    });
    const bitrates = screen.getAllByRole("combobox", { name: "Bitrate kb/s" });
    const bitrate = bitrates[bitrates.length - 1] as HTMLSelectElement;
    expect(
      Array.from(bitrate.querySelectorAll("option")).map((option) => option.textContent),
    ).toEqual(["~128", "~192", "~256", "~320", "~500"]);
    expect(bitrate).toHaveValue("500");
    expect(bitrate.querySelector('option[value="500"]')).toHaveAttribute(
      "aria-label",
      "about 500 kb/s",
    );
  });

  it("switches to the remembered bitrate of the new format when the format changes", () => {
    const settings = makeSettings({
      outputFormat: "ogg",
      mp3Bitrate: 192,
      oggBitrate: 500,
      opusBitrate: 256,
    });
    const onSaveSettings = vi.fn(async (patch: SettingsPatch) => ({
      ...settings,
      ...patch,
    } as SettingsView));
    renderScreen({
      appState: makeAppState({ settings }),
      triageItems: FIVE_VERDICT_FIXTURES.slice(0, 1),
      onSaveSettings,
    });
    fireEvent.change(screen.getByRole("combobox", { name: "Output format" }), {
      target: { value: "mp3" },
    });
    expect(onSaveSettings).toHaveBeenCalledWith({ outputFormat: "mp3" });
    const bitrate = screen.getByRole("combobox", { name: "Bitrate kb/s" });
    expect(
      Array.from(bitrate.querySelectorAll("option")).map((option) => option.textContent),
    ).toEqual(["128", "192", "256", "320"]);
    expect(bitrate).toHaveValue("192");
  });

  it("saves the bitrate with its own state, reverts on failure, and shows the error", async () => {
    const settings = makeSettings({
      outputFormat: "ogg",
      mp3Bitrate: 320,
      oggBitrate: 320,
      opusBitrate: 256,
    });
    let rejectSave!: (reason: unknown) => void;
    const onSaveSettings = vi.fn(
      (patch: SettingsPatch) => {
        if ("oggBitrate" in patch) {
          return new Promise<SettingsView>((_resolve, reject) => {
            rejectSave = reject;
          });
        }
        return Promise.resolve({ ...settings, ...patch } as SettingsView);
      },
    );
    renderScreen({
      appState: makeAppState({ settings }),
      triageItems: FIVE_VERDICT_FIXTURES.slice(0, 1),
      onSaveSettings,
    });
    const bitrate = screen.getByRole("combobox", { name: "Bitrate kb/s" });
    fireEvent.change(bitrate, { target: { value: "500" } });
    expect(onSaveSettings).toHaveBeenCalledWith({ oggBitrate: 500 });
    expect(bitrate).toHaveValue("500");
    expect(screen.getByText("Saving")).toHaveClass("sr-only");
    await act(async () => {
      rejectSave({ code: "io_error", message: "Could not save", detail: "disk" });
    });
    expect(await screen.findByRole("alert")).toHaveTextContent("Could not save");
    expect(bitrate).toHaveValue("320");
    expect(screen.queryByText("Saving")).toBeNull();
  });

  it("waits for a pending bitrate save before it starts the batch", async () => {
    const settings = makeSettings({
      outputFormat: "ogg",
      mp3Bitrate: 320,
      oggBitrate: 320,
      opusBitrate: 256,
    });
    let resolveBitrate!: (value: SettingsView) => void;
    const onSaveSettings = vi.fn(
      (patch: SettingsPatch) =>
        new Promise<SettingsView>((resolve) => {
          if ("oggBitrate" in patch) {
            resolveBitrate = resolve;
          } else {
            resolve({ ...settings, ...patch } as SettingsView);
          }
        }),
    );
    const onStartBatch = vi.fn(async () => ({ attemptId: 2 }));
    renderScreen({
      appState: makeAppState({ settings }),
      triageItems: FIVE_VERDICT_FIXTURES.slice(0, 1),
      onSaveSettings,
      onStartBatch,
    });
    fireEvent.change(screen.getByRole("combobox", { name: "Bitrate kb/s" }), {
      target: { value: "500" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Restore 1" }));
    expect(onStartBatch).not.toHaveBeenCalled();
    await act(async () => {
      resolveBitrate({ ...settings, oggBitrate: 500 });
    });
    await waitFor(() => expect(onStartBatch).toHaveBeenCalledOnce());
  });

  it("keeps the format select focusable without aria-disabled while saving", async () => {
    let resolveSave!: (value: SettingsView) => void;
    const onSaveSettings = vi.fn(
      () =>
        new Promise<SettingsView>((resolve) => {
          resolveSave = resolve;
        }),
    );
    renderScreen({
      triageItems: FIVE_VERDICT_FIXTURES.slice(0, 1),
      onSaveSettings,
    });
    const select = screen.getByRole("combobox", { name: "Output format" });
    select.focus();
    fireEvent.change(select, { target: { value: "wav" } });

    expect(select).not.toBeDisabled();
    expect(select).not.toHaveAttribute("aria-disabled");
    expect(document.activeElement).toBe(select);

    await act(async () => {
      resolveSave(makeSettings({ outputFormat: "wav" }));
    });
    expect(select).not.toHaveAttribute("aria-disabled");
    expect(document.activeElement).toBe(select);
  });

  it("queues a quick second format change, shows the newest choice, and saves it next", async () => {
    const deferred: Array<(value: SettingsView) => void> = [];
    const onSaveSettings = vi.fn(
      () =>
        new Promise<SettingsView>((resolve) => {
          deferred.push(resolve);
        }),
    );
    renderScreen({
      triageItems: FIVE_VERDICT_FIXTURES.slice(0, 1),
      onSaveSettings,
    });
    const select = screen.getByRole("combobox", { name: "Output format" });
    select.focus();
    fireEvent.change(select, { target: { value: "wav" } });
    fireEvent.change(select, { target: { value: "opus" } });

    expect(select).not.toBeDisabled();
    expect(select).not.toHaveAttribute("aria-disabled");
    expect(select).toHaveValue("opus");
    expect(onSaveSettings).toHaveBeenCalledTimes(1);
    expect(onSaveSettings).toHaveBeenNthCalledWith(1, { outputFormat: "wav" });

    await act(async () => {
      deferred[0](makeSettings({ outputFormat: "wav" }));
    });
    expect(onSaveSettings).toHaveBeenCalledTimes(2);
    expect(onSaveSettings).toHaveBeenNthCalledWith(2, { outputFormat: "opus" });
    expect(select).toHaveValue("opus");

    await act(async () => {
      deferred[1](makeSettings({ outputFormat: "opus" }));
    });
    expect(document.activeElement).toBe(select);
  });

  it("reverts the format select and shows an error when saving fails", async () => {
    const onSaveSettings = vi.fn().mockRejectedValue({
      code: "io_error",
      message: "Disk full",
      detail: "ENOSPC",
    });
    renderScreen({
      triageItems: FIVE_VERDICT_FIXTURES.slice(0, 1),
      onSaveSettings,
    });
    const select = screen.getByRole("combobox", { name: "Output format" });
    fireEvent.change(select, { target: { value: "opus" } });

    expect(await screen.findByRole("alert")).toHaveTextContent("Disk full");
    expect(select).toHaveValue("flac");
  });

  it("starts the batch from one press while the format save waits in the provider", async () => {
    let resolveSave!: (value: SettingsView) => void;
    const onSaveSettings = vi.fn(
      () =>
        new Promise<SettingsView>((resolve) => {
          resolveSave = resolve;
        }),
    );
    let resolveStart!: (value: { attemptId: number }) => void;
    const onStartBatch = vi.fn(
      () =>
        new Promise<{ attemptId: number }>((resolve) => {
          resolveStart = resolve;
        }),
    );
    const onNavigateQueue = vi.fn();
    renderScreen({
      triageItems: FIVE_VERDICT_FIXTURES.slice(0, 1),
      onSaveSettings,
      onStartBatch,
      onNavigateQueue,
    });
    const select = screen.getByRole("combobox", { name: "Output format" });
    fireEvent.change(select, { target: { value: "wav" } });
    expect(select).toHaveValue("wav");
    expect(onSaveSettings).toHaveBeenCalledTimes(1);

    const startBtn = screen.getByRole("button", { name: "Restore 1" });
    expect(startBtn).not.toHaveAttribute("aria-disabled");
    fireEvent.click(startBtn);
    expect(onStartBatch).toHaveBeenCalledOnce();
    expect(startBtn).toHaveAttribute("aria-disabled", "true");
    fireEvent.click(startBtn);
    expect(onStartBatch).toHaveBeenCalledOnce();

    await act(async () => {
      resolveSave(makeSettings({ outputFormat: "wav" }));
    });
    expect(screen.getByText("Starting")).toBeInTheDocument();
    await act(async () => {
      resolveStart({ attemptId: 3 });
    });
    await waitFor(() => expect(onNavigateQueue).toHaveBeenCalledOnce());
  });

  it("starts the batch after the save when the user left Restore and does not navigate", async () => {
    let resolveSave!: (value: SettingsView) => void;
    const onSaveSettings = vi.fn(
      () =>
        new Promise<SettingsView>((resolve) => {
          resolveSave = resolve;
        }),
    );
    let resolveStart!: (value: { attemptId: number }) => void;
    const onStartBatch = vi.fn(
      () =>
        new Promise<{ attemptId: number }>((resolve) => {
          resolveStart = resolve;
        }),
    );
    const onNavigateQueue = vi.fn();
    const onReportStartError = vi.fn();
    const { unmount } = renderScreen({
      triageItems: FIVE_VERDICT_FIXTURES.slice(0, 1),
      onSaveSettings,
      onStartBatch,
      onNavigateQueue,
      onReportStartError,
    });
    fireEvent.change(screen.getByRole("combobox", { name: "Output format" }), {
      target: { value: "wav" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Restore 1" }));
    expect(onStartBatch).toHaveBeenCalledOnce();

    unmount();
    await act(async () => {
      resolveSave(makeSettings({ outputFormat: "wav" }));
    });
    await act(async () => {
      resolveStart({ attemptId: 3 });
    });

    expect(onNavigateQueue).not.toHaveBeenCalled();
    expect(onReportStartError).not.toHaveBeenCalled();
  });

  it("reports a failed format save once when the user left Restore and starts no batch", async () => {
    let rejectSave!: (err: unknown) => void;
    const onSaveSettings = vi.fn(
      () =>
        new Promise<SettingsView>((_, reject) => {
          rejectSave = reject;
        }),
    );
    let rejectStart!: (err: unknown) => void;
    const onStartBatch = vi.fn(
      () =>
        new Promise<{ attemptId: number }>((_, reject) => {
          rejectStart = reject;
        }),
    );
    const onNavigateQueue = vi.fn();
    const onReportStartError = vi.fn();
    const { unmount } = renderScreen({
      triageItems: FIVE_VERDICT_FIXTURES.slice(0, 1),
      onSaveSettings,
      onStartBatch,
      onNavigateQueue,
      onReportStartError,
    });
    fireEvent.change(screen.getByRole("combobox", { name: "Output format" }), {
      target: { value: "wav" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Restore 1" }));
    expect(onStartBatch).toHaveBeenCalledOnce();

    unmount();
    await act(async () => {
      rejectSave({
        code: "io_error",
        message: "Disk full",
        detail: "ENOSPC",
      });
    });
    await act(async () => {
      rejectStart({
        code: "io_error",
        message: "Disk full",
        detail: "ENOSPC",
      });
    });

    await waitFor(() => expect(onReportStartError).toHaveBeenCalledOnce());
    expect(onReportStartError).toHaveBeenCalledWith(
      expect.objectContaining({ message: "Disk full" }),
    );
    expect(onNavigateQueue).not.toHaveBeenCalled();
  });

  it("reports a failed batch start once when the user left Restore and does not navigate", async () => {
    let resolveSave!: (value: SettingsView) => void;
    const onSaveSettings = vi.fn(
      () =>
        new Promise<SettingsView>((resolve) => {
          resolveSave = resolve;
        }),
    );
    const onStartBatch = vi.fn().mockRejectedValue({
      code: "io_error",
      message: "Start failed",
      detail: "batch refused",
    });
    const onNavigateQueue = vi.fn();
    const onReportStartError = vi.fn();
    const { unmount } = renderScreen({
      triageItems: FIVE_VERDICT_FIXTURES.slice(0, 1),
      onSaveSettings,
      onStartBatch,
      onNavigateQueue,
      onReportStartError,
    });
    fireEvent.change(screen.getByRole("combobox", { name: "Output format" }), {
      target: { value: "wav" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Restore 1" }));

    unmount();
    await act(async () => {
      resolveSave(makeSettings({ outputFormat: "wav" }));
    });

    await waitFor(() => expect(onReportStartError).toHaveBeenCalledOnce());
    expect(onReportStartError).toHaveBeenCalledWith(
      expect.objectContaining({ message: "Start failed" }),
    );
    expect(onNavigateQueue).not.toHaveBeenCalled();
  });

  it("announces Saving in the bar's sr-only live text while the format save runs", async () => {
    let resolveSave!: (value: SettingsView) => void;
    const onSaveSettings = vi.fn(
      () =>
        new Promise<SettingsView>((resolve) => {
          resolveSave = resolve;
        }),
    );
    renderScreen({
      triageItems: FIVE_VERDICT_FIXTURES.slice(0, 1),
      onSaveSettings,
    });
    expect(screen.queryByText("Saving")).not.toBeInTheDocument();

    fireEvent.change(screen.getByRole("combobox", { name: "Output format" }), {
      target: { value: "wav" },
    });
    const live = screen.getByText("Saving");
    expect(live).toHaveClass("sr-only");
    expect(live).toHaveAttribute("aria-live", "polite");
    expect(document.querySelector(".restore-bottom-bar .status-chip")).toBeNull();

    await act(async () => {
      resolveSave(makeSettings({ outputFormat: "wav" }));
    });
    await waitFor(() => {
      expect(screen.queryByText("Saving")).not.toBeInTheDocument();
    });
  });

  it("shows Starting after the press and Batch running only after the batch starts", async () => {
    let resolveSave!: (value: SettingsView) => void;
    const onSaveSettings = vi.fn(
      () =>
        new Promise<SettingsView>((resolve) => {
          resolveSave = resolve;
        }),
    );
    let resolveStart!: (value: { attemptId: number }) => void;
    const onStartBatch = vi.fn(
      () =>
        new Promise<{ attemptId: number }>((resolve) => {
          resolveStart = resolve;
        }),
    );
    const onNavigateQueue = vi.fn();
    renderScreen({
      triageItems: FIVE_VERDICT_FIXTURES.slice(0, 1),
      onSaveSettings,
      onStartBatch,
      onNavigateQueue,
    });
    fireEvent.change(screen.getByRole("combobox", { name: "Output format" }), {
      target: { value: "wav" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Restore 1" }));

    expect(screen.getByText("Starting")).toBeInTheDocument();
    expect(screen.queryByText("Batch running")).not.toBeInTheDocument();
    expect(screen.getByText("Saving")).toHaveClass("sr-only");

    await act(async () => {
      resolveSave(makeSettings({ outputFormat: "wav" }));
    });
    await waitFor(() => expect(onStartBatch).toHaveBeenCalledOnce());
    expect(screen.getByText("Starting")).toBeInTheDocument();
    expect(screen.queryByText("Saving")).not.toBeInTheDocument();

    await act(async () => {
      resolveStart({ attemptId: 3 });
    });
    await waitFor(() => {
      expect(screen.getByText("Batch running")).toBeInTheDocument();
    });
    expect(onNavigateQueue).toHaveBeenCalledOnce();
  });

  it("shows one output folder error with Choose folder on launch problem and on refused startBatch", async () => {
    const bridgeMsg = "Cannot use folder D:\\Missing.";
    const onStartBatch = vi.fn(async () => {
      throw {
        code: "output_folder_invalid",
        message: bridgeMsg,
        detail: "",
      };
    });
    const onValidateOutputFolder = vi.fn(async (path: string) => ({
      path,
      ok: path !== "D:\\Bad",
      reason: path === "D:\\Bad" ? ("missing" as const) : null,
      message:
        path === "D:\\Bad"
          ? "The output folder D:\\Bad does not exist. Create the folder, or pick an existing folder."
          : `Melomae can write in ${path}.`,
    }));
    const onSaveSettings = vi.fn(async (patch) =>
      makeSettings({ outputFolder: patch.outputFolder ?? "D:\\Good" }),
    );

    renderScreen({
      triageItems: FIVE_VERDICT_FIXTURES.slice(0, 1),
      appState: makeAppState({
        settings: makeSettings({ outputFolder: "D:\\Missing" }),
      }),
      onStartBatch,
      onValidateOutputFolder,
      onSaveSettings,
    });

    fireEvent.click(screen.getByRole("button", { name: "Restore 1" }));
    const alerts = await screen.findAllByRole("alert");
    expect(alerts).toHaveLength(1);
    expect(alerts[0]).toHaveTextContent(bridgeMsg);
    expect(screen.queryByText("Details")).not.toBeInTheDocument();
    const chooseBtn = screen.getByRole("button", { name: "Choose folder" });
    expect(screen.getByRole("button", { name: "Restore 1" })).toBeDisabled();

    // Picking a folder that returns ok: false does NOT call onSaveSettings.
    mockOpenDialog.mockResolvedValueOnce("D:\\Bad");
    fireEvent.click(chooseBtn);
    await waitFor(() => expect(onValidateOutputFolder).toHaveBeenCalledWith("D:\\Bad"));
    expect(onSaveSettings).not.toHaveBeenCalled();
    expect(await screen.findByRole("alert")).toHaveTextContent("D:\\Bad");
    expect(screen.queryByText("Details")).not.toBeInTheDocument();

    // Picking a valid folder saves and clears the error.
    mockOpenDialog.mockResolvedValueOnce("D:\\Good");
    fireEvent.click(screen.getByRole("button", { name: "Choose folder" }));
    await waitFor(() => expect(onSaveSettings).toHaveBeenCalledWith({ outputFolder: "D:\\Good" }));
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("uses shared outputFolderError when wired so a passing recheck clears a refused startBatch error", async () => {
    const bridgeMsg = "Custom text for D:\\Missing.";
    const onReportOutputFolderError = vi.fn();
    const onStartBatch = vi.fn(async () => {
      throw {
        code: "output_folder_invalid",
        message: bridgeMsg,
        detail: "",
      };
    });
    const baseProps = {
      appState: makeAppState({
        settings: makeSettings({ outputFolder: "D:\\Missing" }),
      }),
      bridge: createBridgeState(),
      triageItems: FIVE_VERDICT_FIXTURES.slice(0, 1),
      onStartScan: vi.fn().mockResolvedValue({ attemptId: 1 }),
      onCancelScan: vi.fn().mockResolvedValue(null),
      onStartBatch,
      onSaveSettings: vi.fn().mockResolvedValue(makeSettings()),
      onValidateOutputFolder: vi.fn().mockResolvedValue({
        path: "D:\\Missing",
        ok: true,
        reason: null,
        message: "Melomae can write in D:\\Missing.",
      }),
      onNavigateQueue: vi.fn(),
      onNavigateSettings: vi.fn(),
      onRefreshTriage: vi.fn().mockResolvedValue([]),
      onReportOutputFolderError,
    };

    const { rerender } = render(
      <RestoreScreenView {...baseProps} outputFolderError={null} />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Restore 1" }));
    await waitFor(() => expect(onReportOutputFolderError).toHaveBeenCalledOnce());
    const reported = onReportOutputFolderError.mock.calls[0][0];
    expect(reported.message).toBe(bridgeMsg);
    expect(reported.detail).toBe("");
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();

    rerender(<RestoreScreenView {...baseProps} outputFolderError={reported} />);
    expect(screen.getByRole("alert")).toHaveTextContent(bridgeMsg);
    expect(screen.queryByText("Details")).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Restore 1" })).toBeDisabled();

    rerender(<RestoreScreenView {...baseProps} outputFolderError={null} />);
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Restore 1" })).toBeEnabled();
  });

  it("keeps focus on Start while Starting and restores it to the heading after Cancel removes the scan button", async () => {
    let resolveStart!: (value: BatchAck) => void;
    const onStartBatch = vi.fn(
      () =>
        new Promise<BatchAck>((resolve) => {
          resolveStart = resolve;
        }),
    );
    renderScreen({
      triageItems: FIVE_VERDICT_FIXTURES.slice(0, 1),
      onStartBatch,
    });
    const startBtn = screen.getByRole("button", { name: "Restore 1" });
    startBtn.focus();
    fireEvent.click(startBtn);
    expect(startBtn).toHaveAttribute("aria-disabled", "true");
    expect(startBtn).not.toBeDisabled();
    expect(document.activeElement).toBe(startBtn);

    await act(async () => {
      resolveStart({ attemptId: 4 });
    });

    cleanup();

    let resolveCancel!: (value: null) => void;
    const onCancelScan = vi.fn(
      () => new Promise<null>((resolve) => { resolveCancel = resolve; }),
    );
    renderScreen({
      triageItems: FIVE_VERDICT_FIXTURES.slice(0, 2),
      bridge: makeScanBridge(10, 20),
      onCancelScan,
    });
    const cancelBtn = screen.getByRole("button", { name: "Cancel" });
    cancelBtn.focus();
    fireEvent.click(cancelBtn);
    const chip = screen.getByText("Cancelling", { selector: ".status-chip" });
    expect(document.activeElement).toBe(chip.closest("[tabindex='-1']"));
    expect(document.activeElement).not.toBe(document.body);
    await act(async () => {
      resolveCancel(null);
    });
    expect(document.activeElement).not.toBe(document.body);
  });

  function RemoveHarness({
    initialRows,
    onRemove,
    bridge,
    finishedPaths,
    startPending = false,
  }: {
    initialRows: TriageView[];
    onRemove?: (paths: string[]) => Promise<void>;
    bridge?: BridgeState;
    finishedPaths?: ReadonlySet<string>;
    startPending?: boolean;
  }) {
    const [rows, setRows] = useState<TriageView[]>(initialRows);
    const [selectedPaths, setSelectedPaths] = useState<Set<string>>(new Set());
    const [touchedPaths, setTouchedPaths] = useState<Set<string>>(new Set());
    const [restoreEnabledChoice, setRestoreEnabledChoice] =
      useState<boolean | null>(null);
    const handleRemove = useCallback(
      async (paths: string[]) => {
        await onRemove?.(paths);
        setRows((prev) => prev.filter((row) => !paths.includes(row.path)));
      },
      [onRemove],
    );
    return (
      <RestoreScreenViewBase
        appState={makeAppState()}
        bridge={bridge ?? createBridgeState()}
        triageItems={rows}
        onStartScan={vi.fn().mockResolvedValue({ attemptId: 1 })}
        onCancelScan={vi.fn().mockResolvedValue(null)}
        onStartBatch={vi.fn().mockResolvedValue({ attemptId: 2 })}
        onSaveSettings={vi.fn()}
        onValidateOutputFolder={vi.fn()}
        onNavigateQueue={vi.fn()}
        onRefreshTriage={vi.fn().mockResolvedValue(rows)}
        onRemoveTriageItems={onRemove ? handleRemove : undefined}
        finishedPaths={finishedPaths}
        startPending={startPending}
        selectedPaths={selectedPaths}
        touchedPaths={touchedPaths}
        onSelectionChange={(selected, touched) => {
          setSelectedPaths(selected);
          setTouchedPaths(touched);
        }}
        restoreEnabledChoice={restoreEnabledChoice}
        onRestoreEnabledChoiceChange={setRestoreEnabledChoice}
      />
    );
  }

  it("removes one row by its named button and moves focus to the next row, then previous, then Add files", async () => {
    const rows = [
      makeRow({ path: "D:\\Music\\A.mp3", verdict: "restore" }),
      makeRow({ path: "D:\\Music\\Your Bed.mp3", verdict: "restore" }),
      makeRow({ path: "D:\\Music\\C.mp3", verdict: "restore" }),
    ];
    const onRemove = vi.fn(async () => {});
    render(<RemoveHarness initialRows={rows} onRemove={onRemove} />);

    const removeB = await screen.findByRole("button", {
      name: "Remove Your Bed.mp3",
    });
    fireEvent.click(removeB);
    await waitFor(() => {
      expect(screen.queryByText("Your Bed.mp3")).not.toBeInTheDocument();
    });
    expect(onRemove).toHaveBeenCalledWith(["D:\\Music\\Your Bed.mp3"]);
    await waitFor(() => {
      expect(document.activeElement?.getAttribute("data-row-index")).toBe("1");
      expect(document.activeElement).toHaveTextContent("C.mp3");
    });

    fireEvent.click(screen.getByRole("button", { name: "Remove C.mp3" }));
    await waitFor(() => {
      expect(document.activeElement).toHaveTextContent("A.mp3");
    });

    fireEvent.click(screen.getByRole("button", { name: "Remove A.mp3" }));
    await waitFor(() => {
      expect(
        document.activeElement,
      ).toBe(screen.getByRole("button", { name: "Add files" }));
    });
    expect(screen.getByText("Drop music here")).toBeInTheDocument();
    expect(onRemove).toHaveBeenCalledTimes(3);
  });

  it("removes the focused row with Delete and keeps failed removes visible with their error", async () => {
    const rows = [
      makeRow({ path: "D:\\Music\\A.mp3", verdict: "restore" }),
      makeRow({ path: "D:\\Music\\B.mp3", verdict: "restore" }),
    ];
    const onRemove = vi.fn(async () => {});
    const { unmount } = render(
      <RemoveHarness initialRows={rows} onRemove={onRemove} />,
    );
    const rowA = (await screen.findByText("A.mp3")).closest(
      "[role='row']",
    ) as HTMLElement;
    act(() => {
      rowA.focus();
    });
    fireEvent.keyDown(rowA, { key: "Delete" });
    await waitFor(() => expect(onRemove).toHaveBeenCalledWith(["D:\\Music\\A.mp3"]));
    await waitFor(() =>
      expect(screen.queryByText("A.mp3")).not.toBeInTheDocument(),
    );
    unmount();

    const error: CommandError = {
      code: "store_error",
      message: "Melomae could not save to its database. Close other copies of Melomae and try again.",
      detail: "database is locked",
    };
    const failing = vi.fn(async () => {
      throw error;
    });
    render(<RemoveHarness initialRows={rows} onRemove={failing} />);
    fireEvent.click(
      await screen.findByRole("button", { name: "Remove B.mp3" }),
    );
    expect(await screen.findByRole("alert")).toHaveTextContent(error.message);
    expect(screen.getByText("B.mp3")).toBeInTheDocument();
  });

  it("removes all rows after the dialog confirms, counts hidden rows, cancels cleanly, and stays out of an empty list", async () => {
    const rows = FIVE_VERDICT_FIXTURES;
    const onRemove = vi.fn(async () => {});
    render(<RemoveHarness initialRows={rows} onRemove={onRemove} />);

    // Filter to one verdict so most rows are hidden. Remove all still counts every row.
    fireEvent.click(await screen.findByRole("button", { name: /Can restore/ }));
    expect(screen.queryByText("d-full.flac")).not.toBeInTheDocument();

    const removeAll = screen.getByRole("button", { name: "Remove all" });
    expect(removeAll).toHaveClass("btn-danger");
    expect(screen.getByRole("button", { name: "Restore 3" })).toHaveClass(
      "btn-primary",
    );
    fireEvent.click(removeAll);
    const dialog = await screen.findByRole("dialog", {
      name: "Remove all 5 songs?",
    });
    expect(dialog).toHaveTextContent("Your files stay on your disk.");
    expect(within(dialog).getByRole("button", { name: "Cancel" })).toBeInTheDocument();
    expect(
      within(dialog).getByRole("button", { name: "Remove all" }),
    ).toBeInTheDocument();

    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await waitFor(() =>
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument(),
    );
    expect(onRemove).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: "Remove all" })).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Remove all" }));
    const second = await screen.findByRole("dialog", {
      name: "Remove all 5 songs?",
    });
    fireEvent.click(within(second).getByRole("button", { name: "Remove all" }));
    await waitFor(() => expect(onRemove).toHaveBeenCalledOnce());
    expect(onRemove).toHaveBeenCalledWith(rows.map((row) => row.path));
    await waitFor(() =>
      expect(screen.getByText("Drop music here")).toBeInTheDocument(),
    );
    expect(screen.queryByRole("button", { name: "Remove all" })).toBeNull();
    await waitFor(() =>
      expect(document.activeElement).toBe(
        screen.getByRole("button", { name: "Add files" }),
      ),
    );

    cleanup();
    render(
      <RemoveHarness
        initialRows={[makeRow({ path: "D:\\Music\\One.mp3" })]}
        onRemove={vi.fn(async () => {})}
      />,
    );
    fireEvent.click(
      await screen.findByRole("button", { name: "Remove all" }),
    );
    expect(
      await screen.findByRole("dialog", { name: "Remove all 1 song?" }),
    ).toBeInTheDocument();
  });

  it("disables remove while a scan runs or a start is pending", async () => {
    const rows = [
      makeRow({ path: "D:\\Music\\A.mp3", verdict: "restore" }),
      makeRow({ path: "D:\\Music\\B.mp3", verdict: "restore" }),
    ];
    const onRemove = vi.fn(async () => {});
    const { unmount } = render(
      <RemoveHarness
        initialRows={rows}
        onRemove={onRemove}
        bridge={makeScanBridge(1, 2)}
      />,
    );
    expect(
      await screen.findByRole("button", { name: "Remove A.mp3" }),
    ).toBeDisabled();
    expect(screen.getByRole("button", { name: "Remove all" })).toBeDisabled();
    unmount();

    render(
      <RemoveHarness
        initialRows={rows}
        onRemove={onRemove}
        startPending
      />,
    );
    expect(
      await screen.findByRole("button", { name: "Remove A.mp3" }),
    ).toBeDisabled();
    expect(screen.getByRole("button", { name: "Remove all" })).toBeDisabled();
  });

  it("starts a finished song unticked and lets the user tick it again by hand", async () => {
    const rows = [
      makeRow({ path: "D:\\Music\\Done.mp3", verdict: "restore" }),
      makeRow({ path: "D:\\Music\\Open.mp3", verdict: "restore" }),
    ];
    render(
      <RemoveHarness
        initialRows={rows}
        finishedPaths={new Set(["D:\\Music\\Done.mp3"])}
      />,
    );
    const done = await screen.findByLabelText("Select Done.mp3");
    const open = screen.getByLabelText("Select Open.mp3");
    await waitFor(() => expect(done).not.toBeChecked());
    expect(open).toBeChecked();
    fireEvent.click(done);
    await waitFor(() => expect(done).toBeChecked());
  });
});
