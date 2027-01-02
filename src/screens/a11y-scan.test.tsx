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
import { useCallback, useState } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import App from "../App";
import type {
  AppStateView,
  CudaView,
  Envelope,
  JobView,
  TriageView,
} from "../bindings";
import { AppStateProvider } from "../bridge/AppStateProvider";
import { createBridgeState, type BridgeState } from "../bridge/reducer";
import type {
  BenchmarkStage,
  BenchmarkView,
  SetupCommandError,
  SetupClient,
  SetupView,
} from "../bridge/setupClient";
import { AppShell } from "../components/AppShell";
import { ConfirmDialog } from "../components/ConfirmDialog";
import { scanScreen } from "../test/a11y";
import { AboutView } from "./AboutScreen";
import { CompareScreenView } from "./CompareScreen";
import { FirstRunScreen } from "./FirstRunScreen";
import { HistoryScreen, HistoryScreenView } from "./HistoryScreen";
import { NvidiaSetupView } from "./NvidiaSetupScreen";
import { QueueScreen } from "./QueueScreen";
import {
  RestoreScreenView as RestoreScreenViewBase,
  type RestoreScreenViewProps,
} from "./RestoreScreen";
import { SettingsForm } from "./SettingsScreen";

const invokeMock = vi.hoisted(() => vi.fn());
const mockOpenDialog = vi.hoisted(() => vi.fn());
const mockOnDragDropEvent = vi.hoisted(() => vi.fn());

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

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: (...args: unknown[]) => mockOpenDialog(...args),
}));

vi.mock("@tauri-apps/api/webview", () => ({
  getCurrentWebview: () => ({
    onDragDropEvent: (...args: unknown[]) => mockOnDragDropEvent(...args),
  }),
}));

const readyCuda: CudaView = {
  consent: "not_asked",
  agreements: [
    {
      component: "CUDA Runtime 12.9.79 (cudart)",
      agreement: "NVIDIA Software License Agreement and CUDA Supplement",
      url: "https://docs.nvidia.com/cuda/archive/12.9.1/eula/index.html",
    },
    {
      component: "cuDNN 9.27.0.42 (cuda12)",
      agreement: "NVIDIA SDK License Agreement and cuDNN Supplement",
      url: "https://developer.download.nvidia.com/compute/cudnn/redist/cudnn/LICENSE.txt",
    },
  ],
  otherComponents: [
    {
      name: "ONNX Runtime",
      version: "1.22.0",
      publisher: "Microsoft",
      license: "MIT",
    },
  ],
  installed: false,
  libDir: null,
  restartNeeded: false,
  downloadBytes: 512 * 1024 * 1024,
  freeDiskBytes: 20 * 1024 * 1024 * 1024,
};

function makeAppState(overrides?: Partial<AppStateView>): AppStateView {
  return {
    processStartId: 42,
    recovery: null,
    recoveryPending: false,
    pendingJobs: [],
    running: [],
    settings: {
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
    },
    device: { configured: "auto", gpuAvailable: false, nvidiaGpu: true },
    model: {
      state: "ready",
      path: "apollo.onnx",
      expectedSha256: "pin",
      actualSha256: "pin",
    },
    cuda: readyCuda,
    ...overrides,
  };
}

function makeSetupClient(overrides?: Partial<SetupClient>): SetupClient {
  const completed: SetupView = {
    completedSteps: ["caveat", "outputFolder", "benchmark"],
    benchmark: {
      cpuMinutes: 12.0,
      gpuMinutes: 1.0,
      gpuFailed: null,
      measuredAt: "2026-12-31T00:00:00Z",
    },
  };
  return {
    getSetup: vi.fn().mockResolvedValue(completed),
    completeSetupStep: vi.fn().mockResolvedValue(completed),
    runBenchmark: vi.fn().mockResolvedValue(completed.benchmark!),
    cancelBenchmark: vi.fn().mockResolvedValue(undefined),
    openLink: vi.fn().mockResolvedValue(undefined),
    openCudaAgreement: vi.fn().mockResolvedValue(undefined),
    openCudaLicenses: vi.fn().mockResolvedValue(undefined),
    ...overrides,
  };
}

type RestoreScreenViewOwnProps = Omit<
  RestoreScreenViewProps,
  | "selectedPaths"
  | "touchedPaths"
  | "onSelectionChange"
  | "restoreEnabledChoice"
  | "onRestoreEnabledChoiceChange"
>;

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

const FIVE_VERDICT_ROWS: TriageView[] = [
  {
    path: "D:\\Music\\a-restore.mp3",
    scanRoot: "D:\\Music",
    sizeBytes: 4_000_000,
    modifiedAt: 1_700_000_000,
    container: "mp3",
    codec: "mp3",
    bitrateKbps: 128,
    sampleRateHz: 44100,
    bitDepth: null,
    durationSeconds: 185,
    spectralCutoffHz: 16200,
    verdict: "restore",
    reason: null,
    scannedAt: 1_700_000_100,
  },
  {
    path: "D:\\Music\\b-high.mp3",
    scanRoot: "D:\\Music",
    sizeBytes: 5_000_000,
    modifiedAt: 1_700_000_000,
    container: "mp3",
    codec: "mp3",
    bitrateKbps: 320,
    sampleRateHz: 44100,
    bitDepth: null,
    durationSeconds: 204,
    spectralCutoffHz: 20015,
    verdict: "low-benefit",
    reason: null,
    scannedAt: 1_700_000_100,
  },
  {
    path: "D:\\Music\\c-converted.flac",
    scanRoot: "D:\\Music",
    sizeBytes: 18_000_000,
    modifiedAt: 1_700_000_000,
    container: "flac",
    codec: "flac",
    bitrateKbps: 720,
    sampleRateHz: 44100,
    bitDepth: 16,
    durationSeconds: 241,
    spectralCutoffHz: 16350,
    verdict: "suspect-lossless",
    reason: null,
    scannedAt: 1_700_000_100,
  },
  {
    path: "D:\\Music\\d-full.flac",
    scanRoot: "D:\\Music",
    sizeBytes: 22_000_000,
    modifiedAt: 1_700_000_000,
    container: "flac",
    codec: "flac",
    bitrateKbps: 980,
    sampleRateHz: 44100,
    bitDepth: 16,
    durationSeconds: 199,
    spectralCutoffHz: 22050,
    verdict: "lossless",
    reason: null,
    scannedAt: 1_700_000_100,
  },
  {
    path: "D:\\Music\\e-corrupt.mp3",
    scanRoot: "D:\\Music",
    sizeBytes: 1_000_000,
    modifiedAt: 1_700_000_000,
    container: "mp3",
    codec: null,
    bitrateKbps: null,
    sampleRateHz: null,
    bitDepth: null,
    durationSeconds: null,
    spectralCutoffHz: null,
    verdict: "unreadable",
    reason: "Invalid frame header at byte 0\ndetail line 2",
    scannedAt: 1_700_000_100,
  },
];

function makeJob(overrides: Partial<JobView>): JobView {
  return {
    id: 1,
    inputPath: "D:\\Music\\track-01.mp3",
    outputPath: "D:\\Output\\track-01.flac",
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

function makeScanBridge(envelope: Envelope): BridgeState {
  return {
    processStartId: 42,
    streams: {
      scan: {
        key: "scan",
        jobId: null,
        attemptId: 1,
        lastSeq: envelope.seq,
        latest: envelope,
        latestByStage: { [envelope.stage]: envelope },
        fallbackMessage: null,
      },
    },
  };
}

function mockReadyInvoke(opts?: {
  appState?: AppStateView;
  jobs?: JobView[];
  triage?: TriageView[];
}) {
  const appState = opts?.appState ?? makeAppState();
  invokeMock.mockImplementation((command: string) => {
    if (command === "get_app_state") {
      return Promise.resolve(appState);
    }
    if (command === "list_jobs") {
      return Promise.resolve(opts?.jobs ?? []);
    }
    if (command === "list_triage_items") {
      return Promise.resolve(opts?.triage ?? []);
    }
    if (command === "list_history_page") {
      return Promise.resolve({ rows: [], nextCursor: null, total: 0 });
    }
    if (command === "set_settings") {
      return Promise.resolve(appState.settings);
    }
    if (command === "attach_batch") {
      return Promise.resolve(appState.running[0]?.attemptId ?? null);
    }
    return Promise.reject(new Error(`Unexpected command: ${command}`));
  });
}

describe("accessibility scans of all screens and states", () => {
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
    mockOpenDialog.mockReset();
    mockOnDragDropEvent.mockReset();
    mockOnDragDropEvent.mockResolvedValue(vi.fn());
    window.location.hash = "";
    mockReadyInvoke();

    Object.defineProperty(HTMLElement.prototype, "clientHeight", {
      configurable: true,
      get(this: HTMLElement) {
        if (this.classList?.contains("restore-grid-viewport")) return 460;
        if (this.classList?.contains("queue-list-viewport")) return 480;
        if (this.classList?.contains("history-grid-viewport")) return 460;
        return 0;
      },
    });
    Object.defineProperty(HTMLElement.prototype, "clientWidth", {
      configurable: true,
      get(this: HTMLElement) {
        if (this.classList?.contains("restore-grid-viewport")) return 800;
        if (this.classList?.contains("queue-list-viewport")) return 800;
        if (this.classList?.contains("history-grid-viewport")) return 820;
        return 0;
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
    vi.useRealTimers();
  });

  it("scans the shell and every destination in the ready state", async () => {
    render(<App setupClient={makeSetupClient()} />);
    const nav = await screen.findByRole("navigation", { name: "Primary" });

    for (const label of ["Restore", "Queue", "History", "Settings"] as const) {
      fireEvent.click(within(nav).getByRole("button", { name: label }));
      expect(
        await screen.findByRole("heading", { level: 1, name: label }),
      ).toBeInTheDocument();
      await scanScreen(document.body);
    }
  });

  it("scans the shell with the GitHub profile link", async () => {
    render(<App setupClient={makeSetupClient()} />);
    const profile = await screen.findByRole("link", {
      name: /GitHub profile/i,
    });
    expect(profile).toHaveTextContent(/^by WhiteLicorice$/);
    expect(profile).toHaveAttribute(
      "href",
      "https://github.com/WhiteLicorice",
    );
    await scanScreen(document.body);
  });

  it("scans Restore empty, list, scan in progress, error, and Details open", async () => {
    const baseProps = {
      appState: makeAppState(),
      onStartScan: vi.fn().mockResolvedValue({ attemptId: 1 }),
      onCancelScan: vi.fn().mockResolvedValue(null),
      onStartBatch: vi.fn().mockResolvedValue({ attemptId: 2 }),
      onSaveSettings: vi.fn().mockResolvedValue(makeAppState().settings),
      onValidateOutputFolder: vi.fn().mockResolvedValue({ path: "D:\\Output", ok: true }),
      onNavigateQueue: vi.fn(),
      onNavigateSettings: vi.fn(),
      onRefreshTriage: vi.fn().mockResolvedValue([]),
      onRemoveTriageItems: vi.fn().mockResolvedValue(undefined),
    };

    // Empty
    const { rerender } = render(
      <AppShell route="restore" onNavigate={() => {}}>
        <RestoreScreenView {...baseProps} bridge={createBridgeState()} triageItems={[]} />
      </AppShell>,
    );
    expect(screen.getByRole("heading", { level: 1, name: "Restore" })).toBeInTheDocument();
    await scanScreen(document.body);

    // List with all 5 verdicts
    rerender(
      <AppShell route="restore" onNavigate={() => {}}>
        <RestoreScreenView
          {...baseProps}
          bridge={createBridgeState()}
          triageItems={FIVE_VERDICT_ROWS}
        />
      </AppShell>,
    );
    expect(screen.getByText("a-restore.mp3")).toBeInTheDocument();
    await scanScreen(document.body);

    // Remove all confirm dialog open
    fireEvent.click(screen.getByRole("button", { name: "Remove all" }));
    expect(
      screen.getByRole("dialog", { name: "Remove all 5 songs?" }),
    ).toBeInTheDocument();
    await scanScreen(document.body);
    fireEvent.click(
      within(screen.getByRole("dialog")).getByRole("button", { name: "Cancel" }),
    );
    await waitFor(() =>
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument(),
    );

    // Row Details open
    fireEvent.click(screen.getByRole("button", { name: "Details for e-corrupt.mp3" }));
    expect(screen.getByRole("region", { name: "Details for e-corrupt.mp3" })).toBeInTheDocument();
    await scanScreen(document.body);

    // Scan in progress
    rerender(
      <AppShell route="restore" onNavigate={() => {}}>
        <RestoreScreenView
          {...baseProps}
          bridge={makeScanBridge({
            jobId: null,
            runKind: "scan",
            attemptId: 1,
            seq: 2,
            stage: "scanning",
            payload: {
              kind: "scanProgress",
              progress: { kind: "visiting", found: null, done: 3, total: 10 },
            },
          })}
          triageItems={FIVE_VERDICT_ROWS}
        />
      </AppShell>,
    );
    expect(screen.getByRole("button", { name: "Cancel" })).toBeInTheDocument();
    await scanScreen(document.body);

    // Error state (triageError + scan error)
    rerender(
      <AppShell route="restore" onNavigate={() => {}}>
        <RestoreScreenView
          {...baseProps}
          bridge={makeScanBridge({
            jobId: null,
            runKind: "scan",
            attemptId: 1,
            seq: 3,
            stage: "failed",
            payload: {
              kind: "failed",
              error: {
                code: "store_error",
                message: "Scan failed. Try again.",
                detail: "permission denied",
              },
            },
          })}
          triageItems={[]}
          triageError={{
            code: "store_error",
            message: "Melomae could not load your files. Try again.",
            detail: "database is locked",
          }}
        />
      </AppShell>,
    );
    expect(screen.getAllByRole("alert").length).toBeGreaterThanOrEqual(1);
    await scanScreen(document.body);
  });

  it("scans Queue empty, active, mixed, and dialog open", async () => {
    // Empty
    mockReadyInvoke({ jobs: [] });
    const { unmount: unmountEmpty } = render(
      <AppStateProvider setupClient={makeSetupClient()}>
        <AppShell route="queue" onNavigate={() => {}}>
          <QueueScreen />
        </AppShell>
      </AppStateProvider>,
    );
    expect(await screen.findByText("No jobs")).toBeInTheDocument();
    await scanScreen(document.body);
    unmountEmpty();

    // Active
    mockReadyInvoke({
      appState: makeAppState({
        running: [{ kind: "batch", attemptId: 7, lastSeq: 0 }],
      }),
      jobs: [
        makeJob({ id: 1, state: "restoring", inputPath: "D:\\Music\\active.mp3" }),
        makeJob({ id: 2, state: "queued", inputPath: "D:\\Music\\waiting.mp3" }),
      ],
    });
    const { unmount: unmountActive } = render(
      <AppStateProvider setupClient={makeSetupClient()}>
        <AppShell route="queue" onNavigate={() => {}}>
          <QueueScreen />
        </AppShell>
      </AppStateProvider>,
    );
    expect(await screen.findByText("active.mp3")).toBeInTheDocument();
    await scanScreen(document.body);

    // Dialog open (Cancel all jobs?)
    fireEvent.click(screen.getByRole("button", { name: "Cancel all" }));
    expect(await screen.findByRole("dialog", { name: "Cancel all jobs?" })).toBeInTheDocument();
    await scanScreen(document.body);
    unmountActive();

    // Mixed (done, failed, cancelled, queued, restoring)
    mockReadyInvoke({
      appState: makeAppState({
        running: [{ kind: "batch", attemptId: 8, lastSeq: 0 }],
      }),
      jobs: [
        makeJob({ id: 1, state: "restoring", inputPath: "D:\\Music\\run.mp3" }),
        makeJob({ id: 2, state: "queued", inputPath: "D:\\Music\\wait.mp3" }),
        makeJob({ id: 3, state: "done", inputPath: "D:\\Music\\ok.mp3" }),
        makeJob({
          id: 4,
          state: "failed",
          inputPath: "D:\\Music\\bad.mp3",
          error: "Could not decode input",
        }),
        makeJob({ id: 5, state: "cancelled", inputPath: "D:\\Music\\stop.mp3" }),
      ],
    });
    render(
      <AppStateProvider setupClient={makeSetupClient()}>
        <AppShell route="queue" onNavigate={() => {}}>
          <QueueScreen />
        </AppShell>
      </AppStateProvider>,
    );
    expect(await screen.findByText("run.mp3")).toBeInTheDocument();
    await scanScreen(document.body);
  });

  it("scans First run steps 1, 2, 3, and a failed speed test", async () => {
    const baseFirstRun = {
      initialOutputFolder: "D:\\Output",
      initialBenchmark: null,
      completeStep: vi.fn(async () => ({ completedSteps: ["caveat" as const], benchmark: null })),
      validateOutputFolder: vi.fn(async (path: string) => ({ path, ok: true })),
      saveOutputFolder: vi.fn(async () => {}),
      cancelBenchmark: vi.fn(async () => {}),
      onFinished: vi.fn(),
    };

    // Step 1: caveat
    const { unmount: unmount1 } = render(
      <FirstRunScreen
        {...baseFirstRun}
        initialStep="caveat"
        runBenchmark={vi.fn()}
      />,
    );
    expect(screen.getByRole("heading", { level: 1, name: "What it does" })).toBeInTheDocument();
    await scanScreen(document.body);
    unmount1();

    // Step 2: output folder
    const { unmount: unmount2 } = render(
      <FirstRunScreen
        {...baseFirstRun}
        initialStep="outputFolder"
        runBenchmark={vi.fn()}
      />,
    );
    expect(screen.getByRole("heading", { level: 1, name: "Where to save" })).toBeInTheDocument();
    await scanScreen(document.body);
    unmount2();

    // Step 3: benchmark running
    let resolveBench!: (value: BenchmarkView) => void;
    const { unmount: unmount3 } = render(
      <FirstRunScreen
        {...baseFirstRun}
        initialStep="benchmark"
        runBenchmark={(onStage: (stage: BenchmarkStage) => void) =>
          new Promise<BenchmarkView>((resolve) => {
            onStage("cpu");
            resolveBench = resolve;
          })
        }
      />,
    );
    expect(screen.getByRole("heading", { level: 1, name: "How fast" })).toBeInTheDocument();
    await scanScreen(document.body);

    // Step 3: benchmark done
    await act(async () => {
      resolveBench({
        cpuMinutes: 12.0,
        gpuMinutes: 1.0,
        gpuFailed: null,
        measuredAt: "2026-12-31T00:00:00Z",
      });
    });
    expect(await screen.findByText("12.0 min")).toBeInTheDocument();
    await scanScreen(document.body);
    unmount3();

    // Failed speed test
    const benchError: SetupCommandError = {
      code: "benchmark_failed",
      message: "The speed test failed. Retry or continue.",
      detail: "runtime error",
    };
    render(
      <FirstRunScreen
        {...baseFirstRun}
        initialStep="benchmark"
        runBenchmark={vi.fn().mockRejectedValueOnce(benchError)}
      />,
    );
    expect(await screen.findByRole("alert")).toHaveTextContent(benchError.message);
    await scanScreen(document.body);
  });

  it("scans GPU setup: not set up, download in progress, no NVIDIA GPU, and failed", async () => {
    const baseProps = {
      onSetConsent: vi.fn().mockResolvedValue({ ...readyCuda, consent: "accepted" }),
      onStartDownload: vi.fn().mockResolvedValue({ attemptId: 1 }),
      onCancelDownload: vi.fn().mockResolvedValue(undefined),
      onOpenAgreement: vi.fn().mockResolvedValue(undefined),
      onOpenLicenses: vi.fn().mockResolvedValue(undefined),
      onBack: vi.fn(),
    };

    // Not set up
    const { rerender } = render(
      <AppShell route="nvidia-setup" onNavigate={() => {}}>
        <NvidiaSetupView
          {...baseProps}
          cuda={readyCuda}
          device={{ configured: "auto", gpuAvailable: false, nvidiaGpu: true }}
          latestEvent={null}
        />
      </AppShell>,
    );
    expect(screen.getByRole("heading", { level: 1, name: "NVIDIA GPU setup" })).toBeInTheDocument();
    await scanScreen(document.body);

    // Download in progress
    rerender(
      <AppShell route="nvidia-setup" onNavigate={() => {}}>
        <NvidiaSetupView
          {...baseProps}
          cuda={{ ...readyCuda, consent: "accepted" }}
          device={{ configured: "auto", gpuAvailable: false, nvidiaGpu: true }}
          latestEvent={{
            jobId: null,
            runKind: "cuda",
            attemptId: 1,
            seq: 2,
            stage: "downloading",
            payload: {
              kind: "cudaProgress",
              progress: {
                stage: "downloading",
                archiveIndex: 1,
                archiveCount: 3,
                bytesDone: 100 * 1024 * 1024,
                bytesTotal: 512 * 1024 * 1024,
              },
            },
          }}
        />
      </AppShell>,
    );
    expect(screen.getByRole("progressbar", { name: "GPU library download" })).toBeInTheDocument();
    await scanScreen(document.body);

    // No NVIDIA GPU
    rerender(
      <AppShell route="nvidia-setup" onNavigate={() => {}}>
        <NvidiaSetupView
          {...baseProps}
          cuda={readyCuda}
          device={{ configured: "auto", gpuAvailable: false, nvidiaGpu: false }}
          latestEvent={null}
        />
      </AppShell>,
    );
    expect(screen.getByText("No NVIDIA GPU")).toBeInTheDocument();
    await scanScreen(document.body);

    // Failed
    rerender(
      <AppShell route="nvidia-setup" onNavigate={() => {}}>
        <NvidiaSetupView
          {...baseProps}
          cuda={readyCuda}
          device={{ configured: "auto", gpuAvailable: false, nvidiaGpu: true }}
          latestEvent={{
            jobId: null,
            runKind: "cuda",
            attemptId: 1,
            seq: 3,
            stage: "failed",
            payload: {
              kind: "failed",
              error: {
                code: "cuda_failed",
                message: "Download failed. Try again.",
                detail: "HTTP 503",
              },
            },
          }}
        />
      </AppShell>,
    );
    expect(screen.getByRole("alert")).toHaveTextContent("Download failed. Try again.");
    await scanScreen(document.body);

    // Restart needed (finished ready)
    rerender(
      <AppShell route="nvidia-setup" onNavigate={() => {}}>
        <NvidiaSetupView
          {...baseProps}
          cuda={{ ...readyCuda, consent: "accepted", installed: true, libDir: "C:\\cuda", restartNeeded: true }}
          device={{ configured: "auto", gpuAvailable: false, nvidiaGpu: true }}
          latestEvent={{
            jobId: null,
            runKind: "cuda",
            attemptId: 2,
            seq: 5,
            stage: "finished",
            payload: {
              kind: "cudaFinished",
              outcome: { kind: "ready", libDir: "C:\\cuda", reason: null },
            },
          }}
        />
      </AppShell>,
    );
    expect(
      screen.getAllByText("Restart needed", { selector: ".status-chip" }),
    ).toHaveLength(2);
    await scanScreen(document.body);

    // Restart needed (re-opened with no stream event)
    rerender(
      <AppShell route="nvidia-setup" onNavigate={() => {}}>
        <NvidiaSetupView
          {...baseProps}
          cuda={{ ...readyCuda, consent: "accepted", installed: true, libDir: "C:\\cuda", restartNeeded: true }}
          device={{ configured: "auto", gpuAvailable: false, nvidiaGpu: true }}
          latestEvent={null}
          anyRunRunning={true}
        />
      </AppShell>,
    );
    expect(
      screen.getAllByText("Restart needed", { selector: ".status-chip" }),
    ).toHaveLength(2);
    await scanScreen(document.body);
  });

  it("scans Settings with a tooltip open, save error shown, and model Details open", async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") {
        return Promise.resolve(
          makeAppState({
            model: {
              state: "missing",
              path: "D:\\Melomae\\apollo.onnx",
              expectedSha256: "abc",
              actualSha256: null,
            },
          }),
        );
      }
      if (command === "list_jobs" || command === "list_triage_items") {
        return Promise.resolve([]);
      }
      if (command === "set_settings") {
        return Promise.reject({
          code: "store_error",
          message: "Melomae could not save your settings. Try again.",
          detail: "database is locked",
        });
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });

    render(<App setupClient={makeSetupClient()} />);
    const nav = await screen.findByRole("navigation", { name: "Primary" });
    fireEvent.click(within(nav).getByRole("button", { name: "Settings" }));
    await screen.findByRole("heading", { level: 1, name: "Settings" });

    // Tooltip open
    const trigger = screen.getByRole("button", {
      name: "Help: Default output folder",
    });
    fireEvent.click(trigger);
    expect(trigger).toHaveAttribute("aria-expanded", "true");
    await scanScreen(document.body);
    fireEvent.click(trigger);

    // Model Details open
    fireEvent.click(screen.getByRole("button", { name: "Details" }));
    expect(document.getElementById("model-details")).toBeInTheDocument();
    await scanScreen(document.body);

    // Save error
    const formatGroup = screen.getByRole("radiogroup", {
      name: "Output format",
    });
    fireEvent.click(within(formatGroup).getByRole("radio", { name: "Opus" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Melomae could not save your settings. Try again.",
    );
    await scanScreen(document.body);

    // Restart needed with batch running
    cleanup();
    render(
      <AppShell route="settings" onNavigate={() => {}}>
        <SettingsForm
          settings={makeAppState().settings}
          device={{ configured: "auto", gpuAvailable: false, nvidiaGpu: true }}
          model={makeAppState().model}
          cuda={{ ...readyCuda, consent: "accepted", installed: true, libDir: "C:\\cuda", restartNeeded: true }}
          anyRunRunning={true}
          onSave={vi.fn()}
          onOpenNvidiaSetup={vi.fn()}
          onRestartApp={vi.fn(async () => {})}
        />
      </AppShell>,
    );
    expect(screen.getByText("Restart needed")).toBeInTheDocument();
    await scanScreen(document.body);
  });

  it("scans About before and after NVIDIA acceptance", async () => {
    const baseAbout = {
      version: "0.1.0",
      onOpenLink: vi.fn().mockResolvedValue(undefined),
      onOpenCudaAgreement: vi.fn().mockResolvedValue(undefined),
      onOpenCudaLicenses: vi.fn().mockResolvedValue(undefined),
      onBack: vi.fn(),
    };
    const { rerender } = render(
      <AppShell route="about" onNavigate={() => {}}>
        <AboutView {...baseAbout} cuda={readyCuda} />
      </AppShell>,
    );
    expect(screen.getByRole("heading", { level: 1, name: "About" })).toBeInTheDocument();
    await scanScreen(document.body);

    rerender(
      <AppShell route="about" onNavigate={() => {}}>
        <AboutView
          {...baseAbout}
          cuda={{ ...readyCuda, consent: "accepted", installed: true, libDir: "C:\\cuda", restartNeeded: false }}
        />
      </AppShell>,
    );
    expect(screen.getByRole("heading", { name: "NVIDIA" })).toBeInTheDocument();
    await scanScreen(document.body);
  });

  it("scans History", async () => {
    const { unmount } = render(
      <AppStateProvider setupClient={makeSetupClient()}>
        <AppShell route="history" onNavigate={() => {}}>
          <HistoryScreen />
        </AppShell>
      </AppStateProvider>,
    );
    expect(screen.getByRole("heading", { level: 1, name: "History" })).toBeInTheDocument();
    expect(await screen.findByText("No restores yet.")).toBeInTheDocument();
    await scanScreen(document.body);
    unmount();

    const sampleRows = [
      {
        id: 2,
        recordedAt: 1_767_189_900,
        fileName: "restored-track.mp3",
        verdict: "restore" as const,
        outputFormat: "flac" as const,
        device: "cpu" as const,
        result: "restored" as const,
        inputPath: "D:\\Music\\restored-track.mp3",
        outputPath: "D:\\Output\\restored-track.flac",
        inputSha256: "a".repeat(64),
        settings: "chunk=20s device=cpu",
        provenance: "melomae=0.1.0 model=apollo device=cpu",
        comparePossible: true,
        compareReason: null,
      },
      {
        id: 1,
        recordedAt: 1_767_189_800,
        fileName: "encoded-track.flac",
        verdict: "lossless" as const,
        outputFormat: "opus" as const,
        device: null,
        result: "restored" as const,
        inputPath: "D:\\Music\\encoded-track.flac",
        outputPath: "D:\\Output\\encoded-track.opus",
        inputSha256: "b".repeat(64),
        settings: null,
        provenance: "melomae=0.1.0 model=none",
        comparePossible: false,
        compareReason: "encode_only" as const,
      },
    ];
    render(
      <AppShell route="history" onNavigate={() => {}}>
        <HistoryScreenView
          listHistoryPage={async () => ({ rows: sampleRows, nextCursor: null, total: 2 })}
          getHistoryDetail={async (id) => sampleRows.find((r) => r.id === id)!}
          onOpenCompare={vi.fn()}
          onNavigateRestore={vi.fn()}
          persistState={false}
        />
      </AppShell>,
    );
    expect(await screen.findByText("restored-track.mp3")).toBeInTheDocument();
    await scanScreen(document.body);

    fireEvent.click(screen.getByText("restored-track.mp3"));
    expect(
      await screen.findByRole("region", { name: "Details for restored-track.mp3" }),
    ).toBeInTheDocument();
    await scanScreen(document.body);

    // Blocked-compare details panel (aria-disabled Compare button + full reason).
    fireEvent.click(screen.getByText("encoded-track.flac"));
    expect(
      await screen.findByRole("region", { name: "Details for encoded-track.flac" }),
    ).toBeInTheDocument();
    await scanScreen(document.body);
    cleanup();

    // No-match state.
    render(
      <AppShell route="history" onNavigate={() => {}}>
        <HistoryScreenView
          listHistoryPage={async (_l, _c, filter) =>
            filter ? { rows: [], nextCursor: null, total: 0 } : { rows: sampleRows, nextCursor: null, total: 2 }
          }
          getHistoryDetail={async (id) => sampleRows.find((r) => r.id === id)!}
          onOpenCompare={vi.fn()}
          onNavigateRestore={vi.fn()}
          persistState={false}
        />
      </AppShell>,
    );
    expect(await screen.findByText("restored-track.mp3")).toBeInTheDocument();
    fireEvent.change(screen.getByLabelText("Find"), { target: { value: "zzz" } });
    expect(await screen.findByText("No matching files.")).toBeInTheDocument();
    await scanScreen(document.body);
    cleanup();

    // Initial error state.
    render(
      <AppShell route="history" onNavigate={() => {}}>
        <HistoryScreenView
          listHistoryPage={async () => {
            throw {
              code: "store_error",
              message: "Melomae could not read history. Try again.",
              detail: "database unavailable",
            };
          }}
          getHistoryDetail={async () => sampleRows[0]}
          onOpenCompare={vi.fn()}
          onNavigateRestore={vi.fn()}
          persistState={false}
        />
      </AppShell>,
    );
    expect(await screen.findByRole("alert")).toBeInTheDocument();
    await scanScreen(document.body);
    cleanup();

    // Load-more error state (existing rows stay visible with footer alert).
    let pageCalls = 0;
    render(
      <AppShell route="history" onNavigate={() => {}}>
        <HistoryScreenView
          listHistoryPage={async () => {
            pageCalls += 1;
            if (pageCalls === 1) {
              return { rows: sampleRows, nextCursor: 1, total: 3 };
            }
            throw {
              code: "store_error",
              message: "Melomae could not load more history. Try again.",
              detail: "disk read error",
            };
          }}
          getHistoryDetail={async (id) => sampleRows.find((r) => r.id === id)!}
          onOpenCompare={vi.fn()}
          onNavigateRestore={vi.fn()}
          persistState={false}
        />
      </AppShell>,
    );
    expect(await screen.findByRole("alert")).toBeInTheDocument();
    await scanScreen(document.body);
    cleanup();

    // Delayed loading state (> 1 s).
    vi.useFakeTimers();
    try {
      render(
        <AppShell route="history" onNavigate={() => {}}>
          <HistoryScreenView
            listHistoryPage={() => new Promise(() => {})}
            getHistoryDetail={async () => sampleRows[0]}
            onOpenCompare={vi.fn()}
            onNavigateRestore={vi.fn()}
            persistState={false}
          />
        </AppShell>,
      );
      await act(async () => {
        vi.advanceTimersByTime(1000);
      });
      expect(screen.getByRole("status")).toHaveTextContent("Loading");
    } finally {
      vi.useRealTimers();
    }
    await scanScreen(document.body);
  });

  it("scans the Loading page", async () => {
    vi.useFakeTimers();
    invokeMock.mockImplementation(() => new Promise(() => {}));
    render(<App setupClient={makeSetupClient()} />);
    await act(async () => {
      vi.advanceTimersByTime(1100);
    });
    expect(screen.getByRole("status")).toHaveTextContent("Loading");
    vi.useRealTimers();
    await scanScreen(document.body);
  });

  it("scans the first-load error state", async () => {
    invokeMock.mockRejectedValueOnce({
      code: "store_error",
      message: "Melomae could not save to its database. Try again.",
      detail: "database is locked (raw detail)",
    });
    render(<App setupClient={makeSetupClient()} />);
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Melomae could not save to its database. Try again.",
    );
    await scanScreen(document.body);
  });

  it("scans an open confirm dialog inside the shell", async () => {
    render(
      <AppShell route="settings" onNavigate={() => {}}>
        <ConfirmDialog
          open
          title="Cancel batch?"
          description="Running work stops. Finished files stay on disk."
          confirmLabel="Stop batch"
          tone="danger"
          onConfirm={vi.fn()}
          onCancel={vi.fn()}
        />
      </AppShell>,
    );
    expect(screen.getByRole("dialog", { name: "Cancel batch?" })).toBeInTheDocument();
    await scanScreen(document.body);
  });

  it("scans the shell scan error with the Open Restore link off Restore", async () => {
    createdChannels.length = 0;
    window.location.hash = "#/queue";
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") {
        return Promise.resolve(
          makeAppState({
            running: [{ kind: "scan", attemptId: 9, lastSeq: 0 }],
          }),
        );
      }
      if (command === "attach_scan") return Promise.resolve(9);
      if (command === "list_jobs" || command === "list_triage_items") {
        return Promise.resolve([]);
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });
    render(<App setupClient={makeSetupClient()} />);
    expect(
      await screen.findByRole("heading", { level: 1, name: "Queue" }),
    ).toBeInTheDocument();
    await waitFor(() =>
      expect(createdChannels.length).toBeGreaterThanOrEqual(1),
    );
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
    expect(
      await screen.findByRole("button", { name: "Open Restore" }),
    ).toBeInTheDocument();
    await scanScreen(document.body);
  });

  it("scans First run Cancelling and cancelled states", async () => {
    let rejectBench!: (error: SetupCommandError) => void;
    render(
      <FirstRunScreen
        initialStep="benchmark"
        initialOutputFolder="D:\\Output"
        initialBenchmark={null}
        completeStep={vi.fn(async () => ({
          completedSteps: ["caveat" as const],
          benchmark: null,
        }))}
        validateOutputFolder={vi.fn(async (path: string) => ({ path, ok: true }))}
        saveOutputFolder={vi.fn(async () => {})}
        cancelBenchmark={vi.fn(async () => {})}
        onFinished={vi.fn()}
        runBenchmark={(onStage: (stage: BenchmarkStage) => void) =>
          new Promise<BenchmarkView>((_, reject) => {
            onStage("cpu");
            rejectBench = reject;
          })
        }
      />,
    );
    expect(screen.getByRole("heading", { level: 1, name: "How fast" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(
      screen.getByText("Cancelling", { selector: ".status-chip" }),
    ).toBeInTheDocument();
    await scanScreen(document.body);

    act(() => {
      rejectBench({
        code: "cancelled",
        message: "Speed test cancelled.",
        detail: "Cancelled by user.",
      });
    });
    expect(await screen.findByRole("button", { name: "Retry" })).toBeInTheDocument();
    await scanScreen(document.body);
  });

  it("scans Restore with several alerts in a keyboard-focusable alert area", async () => {
    mockOpenDialog.mockRejectedValueOnce(new Error("picker down"));
    render(
      <AppShell route="restore" onNavigate={() => {}}>
        <RestoreScreenView
          appState={makeAppState()}
          bridge={makeScanBridge({
            jobId: null,
            runKind: "scan",
            attemptId: 1,
            seq: 3,
            stage: "failed",
            payload: {
              kind: "failed",
              error: {
                code: "store_error",
                message: "Melomae could not finish scanning. Try again.",
                detail: "permission denied",
              },
            },
          })}
          triageItems={FIVE_VERDICT_ROWS.slice(0, 1)}
          triageError={{
            code: "store_error",
            message: "Melomae could not read the scanned files. Try again.",
            detail: "database is locked",
          }}
          onStartScan={vi.fn().mockResolvedValue({ attemptId: 1 })}
          onCancelScan={vi.fn().mockResolvedValue(null)}
          onStartBatch={vi.fn().mockResolvedValue({ attemptId: 2 })}
          onSaveSettings={vi.fn().mockResolvedValue(makeAppState().settings)}
          onValidateOutputFolder={vi.fn().mockResolvedValue({ path: "D:\\Output", ok: true })}
          onNavigateQueue={vi.fn()}
          onNavigateSettings={vi.fn()}
          onRefreshTriage={vi.fn().mockResolvedValue([])}
        />
      </AppShell>,
    );
    fireEvent.click(
      screen.getByRole("button", { name: "Output: Output, D:\\Output" }),
    );
    expect(
      await screen.findByText(
        "Melomae could not open the folder picker. Try again.",
      ),
    ).toBeInTheDocument();
    const wrap = document.querySelector(".restore-alerts") as HTMLElement;
    expect(wrap).not.toBeNull();
    expect(wrap.querySelectorAll('[role="alert"]')).toHaveLength(3);
    expect(wrap).toHaveAttribute("tabindex", "0");
    wrap.focus();
    expect(document.activeElement).toBe(wrap);
    await scanScreen(document.body);
  });

  it("scans Cancelling states in Queue, GPU download, and scan", async () => {
    // Queue active card
    createdChannels.length = 0;
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") {
        return Promise.resolve(
          makeAppState({ running: [{ kind: "batch", attemptId: 7, lastSeq: 0 }] }),
        );
      }
      if (command === "list_jobs") {
        return Promise.resolve([
          makeJob({ id: 1, state: "restoring", inputPath: "D:\\Music\\active.mp3" }),
        ]);
      }
      if (command === "list_triage_items") return Promise.resolve([]);
      if (command === "attach_batch") return Promise.resolve(7);
      if (command === "cancel_job") return Promise.resolve(null);
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });
    const { unmount: unmountQueue } = render(
      <AppStateProvider setupClient={makeSetupClient()}>
        <AppShell route="queue" onNavigate={() => {}}>
          <QueueScreen />
        </AppShell>
      </AppStateProvider>,
    );
    await waitFor(() => expect(createdChannels.length).toBeGreaterThanOrEqual(1));
    act(() => {
      createdChannels[0].onmessage?.({
        jobId: 1,
        runKind: "batch",
        attemptId: 7,
        seq: 1,
        stage: "restoring",
        payload: {
          kind: "batchProgress",
          event: {
            jobId: 1,
            stage: "restoring",
            chunk: 0,
            chunks: 4,
            channel: 0,
            channels: 1,
            etaSeconds: 60,
            message: null,
          },
        },
      });
    });
    const card = await screen.findByRole("article", { name: "active.mp3" });
    fireEvent.click(within(card).getByRole("button", { name: "Cancel" }));
    await waitFor(() => {
      expect(
        within(card).getByText("Cancelling", { selector: ".status-chip" }),
      ).toBeInTheDocument();
    });
    await scanScreen(document.body);
    unmountQueue();

    // GPU download
    const gpuProps = {
      onSetConsent: vi.fn().mockResolvedValue({ ...readyCuda, consent: "accepted" }),
      onStartDownload: vi.fn().mockResolvedValue({ attemptId: 1 }),
      onCancelDownload: vi.fn().mockResolvedValue(undefined),
      onOpenAgreement: vi.fn().mockResolvedValue(undefined),
      onOpenLicenses: vi.fn().mockResolvedValue(undefined),
      onBack: vi.fn(),
    };
    const { unmount: unmountGpu } = render(
      <AppShell route="nvidia-setup" onNavigate={() => {}}>
        <NvidiaSetupView
          {...gpuProps}
          cuda={{ ...readyCuda, consent: "accepted" }}
          device={{ configured: "auto", gpuAvailable: false, nvidiaGpu: true }}
          latestEvent={{
            jobId: null,
            runKind: "cuda",
            attemptId: 1,
            seq: 2,
            stage: "downloading",
            payload: {
              kind: "cudaProgress",
              progress: {
                stage: "downloading",
                archiveIndex: 1,
                archiveCount: 3,
                bytesDone: 100 * 1024 * 1024,
                bytesTotal: 512 * 1024 * 1024,
              },
            },
          }}
        />
      </AppShell>,
    );
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(
      await screen.findByText("Cancelling", { selector: ".status-chip" }),
    ).toBeInTheDocument();
    await scanScreen(document.body);
    unmountGpu();

    // Scan
    render(
      <AppShell route="restore" onNavigate={() => {}}>
        <RestoreScreenView
          appState={makeAppState()}
          bridge={makeScanBridge({
            jobId: null,
            runKind: "scan",
            attemptId: 1,
            seq: 2,
            stage: "scanning",
            payload: {
              kind: "scanProgress",
              progress: { kind: "visiting", found: null, done: 3, total: 10 },
            },
          })}
          triageItems={FIVE_VERDICT_ROWS.slice(0, 1)}
          onStartScan={vi.fn().mockResolvedValue({ attemptId: 1 })}
          onCancelScan={vi.fn().mockResolvedValue(null)}
          onStartBatch={vi.fn().mockResolvedValue({ attemptId: 2 })}
          onSaveSettings={vi.fn().mockResolvedValue(makeAppState().settings)}
          onValidateOutputFolder={vi.fn().mockResolvedValue({ path: "D:\\Output", ok: true })}
          onNavigateQueue={vi.fn()}
          onNavigateSettings={vi.fn()}
          onRefreshTriage={vi.fn().mockResolvedValue([])}
        />
      </AppShell>,
    );
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(
      await screen.findByText("Cancelling", { selector: ".status-chip" }),
    ).toBeInTheDocument();
    await scanScreen(document.body);
  });

  it("scans Compare states: ready, tooltip open, volume off, no device, device lost, loading, failed, too long, replaced", async () => {
    const baseCompare = {
      origin: "queue" as const,
      meta: {
        fileName: "Midnight Song.mp3",
        outputFormat: "FLAC",
        device: "GPU",
        recordedAt: 1767052800,
        inputPath: "D:\\Music\\Midnight Song.mp3",
        outputPath: "D:\\Out\\Midnight Song.flac",
      },
      stage: null,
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
    const readyState = {
      sessionId: 1,
      revision: 1,
      playing: false,
      ended: false,
      positionMs: 83_000,
      lengthMs: 225_000,
      version: "b" as const,
      volumeMatching: true,
      gainADb: 0,
      gainBDb: -3.2,
      loudnessADb: -14.0,
      loudnessBDb: -10.8,
      device: { state: "ready" as const, sampleRateHz: 44100, channels: 2, sampleFormat: "f32" },
    };

    const { rerender } = render(
      <AppShell route="compare" activeOrigin="queue" onNavigate={() => {}}>
        <CompareScreenView {...baseCompare} status="ready" state={readyState} />
      </AppShell>,
    );
    expect(screen.getByRole("heading", { level: 1, name: "Midnight Song.mp3" })).toBeInTheDocument();
    await scanScreen(document.body);

    // Generated detail tooltip open
    fireEvent.click(screen.getByRole("button", { name: "Help: Generated detail" }));
    expect(screen.getByRole("tooltip")).toBeVisible();
    await scanScreen(document.body);

    // Volume matching off + no sound device
    rerender(
      <AppShell route="compare" activeOrigin="queue" onNavigate={() => {}}>
        <CompareScreenView
          {...baseCompare}
          status="ready"
          state={{
            ...readyState,
            volumeMatching: false,
            gainADb: 0,
            gainBDb: 0,
            device: { state: "unavailable", sampleRateHz: null, channels: null, sampleFormat: null },
          }}
        />
      </AppShell>,
    );
    expect(screen.getByText("No sound device")).toBeInTheDocument();
    await scanScreen(document.body);

    // Device lost
    rerender(
      <AppShell route="compare" activeOrigin="queue" onNavigate={() => {}}>
        <CompareScreenView
          {...baseCompare}
          status="ready"
          state={{
            ...readyState,
            device: { state: "error", sampleRateHz: null, channels: null, sampleFormat: null },
          }}
        />
      </AppShell>,
    );
    expect(screen.getByText("Sound device lost")).toBeInTheDocument();
    await scanScreen(document.body);

    // Failed load
    rerender(
      <AppShell route="compare" activeOrigin="queue" onNavigate={() => {}}>
        <CompareScreenView
          {...baseCompare}
          status="failed"
          state={null}
          error={{
            code: "compare_decode_failed",
            message: "Melomae cannot read one of those files. Open the file in another player to check it.",
            detail: "decoder failed",
          }}
        />
      </AppShell>,
    );
    expect(screen.getByRole("alert")).toBeInTheDocument();
    await scanScreen(document.body);

    // Too long
    rerender(
      <AppShell route="compare" activeOrigin="queue" onNavigate={() => {}}>
        <CompareScreenView
          {...baseCompare}
          status="failed"
          state={null}
          canRetry={false}
          error={{
            code: "compare_too_long",
            message: "That recording is too long to compare here. The longest compare is about 50 minutes.",
            detail: "too long",
          }}
        />
      </AppShell>,
    );
    expect(screen.getByRole("alert")).toBeInTheDocument();
    await scanScreen(document.body);

    // Replaced
    rerender(
      <AppShell route="compare" activeOrigin="queue" onNavigate={() => {}}>
        <CompareScreenView {...baseCompare} status="replaced" state={null} />
      </AppShell>,
    );
    expect(screen.getByText("Another compare replaced this one.", { selector: "p" })).toBeInTheDocument();
    await scanScreen(document.body);

    // Loading after 1 s
    vi.useFakeTimers();
    rerender(
      <AppShell route="compare" activeOrigin="queue" onNavigate={() => {}}>
        <CompareScreenView {...baseCompare} status="loading" stage="measuring_loudness" state={null} />
      </AppShell>,
    );
    await act(async () => {
      vi.advanceTimersByTime(1100);
    });
    vi.useRealTimers();
    expect(screen.getByRole("progressbar", { name: "Preparing compare" })).toBeInTheDocument();
    await scanScreen(document.body);
  });

  it("scans Restore and Settings output folder error states", async () => {
    const bridgeMsg =
      "The output folder D:\\Missing does not exist. Create the folder, or pick an existing folder.";
    const { unmount } = render(
      <AppShell route="restore" onNavigate={() => {}}>
        <RestoreScreenView
          appState={makeAppState({
            settings: { ...makeAppState().settings, outputFolder: "D:\\Missing" },
          })}
          bridge={createBridgeState()}
          triageItems={FIVE_VERDICT_ROWS.slice(0, 1)}
          onStartScan={vi.fn().mockResolvedValue({ attemptId: 1 })}
          onCancelScan={vi.fn().mockResolvedValue(null)}
          onStartBatch={vi.fn().mockRejectedValue({
            code: "output_folder_invalid",
            message: "That output folder is not usable.",
            detail: bridgeMsg,
          })}
          onSaveSettings={vi.fn().mockResolvedValue(makeAppState().settings)}
          onValidateOutputFolder={vi.fn().mockResolvedValue({ path: "D:\\Output", ok: true })}
          onNavigateQueue={vi.fn()}
          onNavigateSettings={vi.fn()}
          onRefreshTriage={vi.fn().mockResolvedValue([])}
        />
      </AppShell>,
    );
    fireEvent.click(screen.getByRole("button", { name: "Restore 1" }));
    expect(await screen.findByRole("button", { name: "Choose folder" })).toBeInTheDocument();
    await scanScreen(document.body);
    unmount();

    const readOnlyMsg =
      "Melomae cannot write in the output folder D:\\ReadOnly. Pick a folder Melomae can write to, or fix the folder permissions.";
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") {
        return Promise.resolve(
          makeAppState({
            settings: { ...makeAppState().settings, outputFolder: "D:\\ReadOnly" },
          }),
        );
      }
      if (command === "get_output_folder_status") {
        return Promise.resolve({
          path: "D:\\ReadOnly",
          ok: false,
          reason: "no_write_access",
          message: readOnlyMsg,
        });
      }
      if (command === "list_jobs" || command === "list_triage_items") {
        return Promise.resolve([]);
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });
    render(<App setupClient={makeSetupClient()} />);
    const nav = await screen.findByRole("navigation", { name: "Primary" });
    fireEvent.click(within(nav).getByRole("button", { name: "Settings" }));
    await screen.findByRole("heading", { level: 1, name: "Settings" });
    expect(await screen.findByRole("alert")).toHaveTextContent(readOnlyMsg);
    await scanScreen(document.body);
  });

  it("scans Blind test active session, result, and zero-trial result", async () => {
    const baseCompare = {
      origin: "queue" as const,
      meta: {
        fileName: "Midnight Song.mp3",
        outputFormat: "FLAC",
        device: "GPU",
        recordedAt: Math.floor(Date.UTC(2026, 11, 30) / 1000),
        inputPath: "D:\\Music\\Midnight Song.mp3",
        outputPath: "D:\\Out\\Midnight Song.flac",
      },
      stage: null,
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
      onBlindStart: vi.fn(),
      onBlindSelect: vi.fn(),
      onBlindAnswer: vi.fn(),
      onBlindEnd: vi.fn(),
      onBlindCloseResult: vi.fn(),
    };
    const blindState = {
      sessionId: 1,
      revision: 2,
      playing: false,
      ended: false,
      positionMs: 83_000,
      lengthMs: 225_000,
      version: null,
      volumeMatching: true,
      gainADb: null,
      gainBDb: null,
      loudnessADb: null,
      loudnessBDb: null,
      blind: { trial: 3, slot: "x" as const },
      device: { state: "ready" as const, sampleRateHz: 44100, channels: 2, sampleFormat: "f32" },
    };

    const { rerender } = render(
      <AppShell route="compare" activeOrigin="queue" onNavigate={() => {}}>
        <CompareScreenView {...baseCompare} status="ready" state={blindState} />
      </AppShell>,
    );
    expect(screen.getByText("Trial 3")).toBeInTheDocument();
    await scanScreen(document.body);

    rerender(
      <AppShell route="compare" activeOrigin="queue" onNavigate={() => {}}>
        <CompareScreenView
          {...baseCompare}
          status="ready"
          state={{ ...blindState, version: "a", blind: null }}
          blindResult={{
            correct: 9,
            trials: 10,
            pValue: 0.0107421875,
            outcomes: [true, true, true, true, true, true, true, true, true, false],
            a: "b",
          }}
        />
      </AppShell>,
    );
    expect(screen.getByText("9 of 10 correct")).toBeInTheDocument();
    await scanScreen(document.body);

    rerender(
      <AppShell route="compare" activeOrigin="queue" onNavigate={() => {}}>
        <CompareScreenView
          {...baseCompare}
          status="ready"
          state={{ ...blindState, version: "a", blind: null }}
          blindResult={{
            correct: 0,
            trials: 0,
            pValue: null,
            outcomes: [],
            a: "a",
          }}
        />
      </AppShell>,
    );
    expect(screen.getByText("No trials completed")).toBeInTheDocument();
    await scanScreen(document.body);
  });
});
