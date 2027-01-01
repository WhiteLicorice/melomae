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

import type { CudaView, Envelope } from "../bindings";
import { AppStateProvider } from "../bridge/AppStateProvider";
import type { SetupCommandError } from "../bridge/setupClient";
import { NvidiaSetupScreen, NvidiaSetupView } from "./NvidiaSetupScreen";

const invokeMock = vi.hoisted(() => vi.fn());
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

const baseAgreements = [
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
];

const baseCuda: CudaView = {
  consent: "not_asked",
  agreements: baseAgreements,
  otherComponents: [],
  installed: false,
  libDir: null,
  restartNeeded: false,
};

function makeProps(overrides: Partial<Parameters<typeof NvidiaSetupView>[0]> = {}) {
  return {
    cuda: baseCuda,
    latestEvent: null as Envelope | null,
    onSetConsent: vi.fn(async (accepted: boolean) => ({
      ...baseCuda,
      consent: accepted ? ("accepted" as const) : ("declined" as const),
    })),
    onStartDownload: vi.fn(async () => ({ attemptId: 1 })),
    onCancelDownload: vi.fn(async () => {}),
    onOpenAgreement: vi.fn(async () => {}),
    onOpenLicenses: vi.fn(async () => {}),
    onBack: vi.fn(),
    ...overrides,
  };
}

describe("NvidiaSetupView", () => {
  afterEach(() => {
    cleanup();
  });

  it("groups duplicate agreements into one row with full legal name and components under it", () => {
    const groupedCuda: CudaView = {
      consent: "not_asked",
      agreements: [
        {
          component: "CUDA Runtime 12.9.79 (cudart)",
          agreement: "NVIDIA Software License Agreement and CUDA Supplement (Last updated: January 7, 2025)",
          url: "https://docs.nvidia.com/cuda/archive/12.9.1/eula/index.html",
        },
        {
          component: "CUDA cuBLAS 12.9.1.4",
          agreement: "NVIDIA Software License Agreement and CUDA Supplement (Last updated: January 7, 2025)",
          url: "https://docs.nvidia.com/cuda/archive/12.9.1/eula/index.html",
        },
        {
          component: "CUDA cuFFT 11.4.1.4",
          agreement: "NVIDIA Software License Agreement and CUDA Supplement (Last updated: January 7, 2025)",
          url: "https://docs.nvidia.com/cuda/archive/12.9.1/eula/index.html",
        },
        {
          component: "cuDNN 9.27.0.42 (cuda12)",
          agreement: "NVIDIA SDK License Agreement and cuDNN Supplement (v. February 22, 2022)",
          url: "https://developer.download.nvidia.com/compute/cudnn/redist/cudnn/LICENSE.txt",
        },
      ],
      otherComponents: [],
      installed: false,
      libDir: null,
      restartNeeded: false,
    };
    const props = makeProps({ cuda: groupedCuda });
    render(<NvidiaSetupView {...props} />);

    const agreementButtons = screen.getAllByRole("button", { name: /view agreement/i });
    expect(agreementButtons).toHaveLength(2);
    expect(
      screen.getByText("CUDA Runtime 12.9.79 (cudart), CUDA cuBLAS 12.9.1.4, CUDA cuFFT 11.4.1.4"),
    ).toBeInTheDocument();
    expect(screen.getByText("cuDNN 9.27.0.42 (cuda12)")).toBeInTheDocument();

    fireEvent.click(agreementButtons[0]);
    expect(props.onOpenAgreement).toHaveBeenCalledWith(0);
    fireEvent.click(agreementButtons[1]);
    expect(props.onOpenAgreement).toHaveBeenCalledWith(3);
  });

  it("lists agreements with links, equal-weight Accept and Use CPU buttons, and no invented sizes", () => {
    const props = makeProps();
    render(<NvidiaSetupView {...props} />);

    expect(
      screen.getByRole("heading", { level: 1, name: "NVIDIA GPU setup" }),
    ).toBeInTheDocument();
    expect(screen.getByText("CUDA Runtime 12.9.79 (cudart)")).toBeInTheDocument();
    expect(screen.getByText("cuDNN 9.27.0.42 (cuda12)")).toBeInTheDocument();

    const agreementButtons = screen.getAllByRole("button", { name: /view agreement/i });
    expect(agreementButtons).toHaveLength(2);
    fireEvent.click(agreementButtons[1]);
    expect(props.onOpenAgreement).toHaveBeenCalledWith(1);

    // Must not invent download size or disk space when CudaView does not provide them.
    expect(screen.queryByText(/\b\d+(\.\d+)?\s*(GB|MB)\b/i)).not.toBeInTheDocument();

    const acceptBtn = screen.getByRole("button", { name: "Accept and download" });
    const declineBtn = screen.getByRole("button", { name: "Use CPU" });
    expect(acceptBtn.className).toBe(declineBtn.className);
    expect(acceptBtn).not.toHaveClass("btn-primary");
    expect(declineBtn).not.toHaveClass("btn-primary");
  });

  it("stores decline without starting download and still allows accepting later", async () => {
    const props = makeProps();
    const { rerender } = render(<NvidiaSetupView {...props} />);

    fireEvent.click(screen.getByRole("button", { name: "Use CPU" }));
    await waitFor(() => {
      expect(props.onSetConsent).toHaveBeenCalledWith(false);
    });
    expect(props.onStartDownload).not.toHaveBeenCalled();

    rerender(
      <NvidiaSetupView
        {...props}
        cuda={{ ...baseCuda, consent: "declined" }}
      />,
    );
    expect(screen.getByText("Declined")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Accept and download" })).toBeEnabled();

    fireEvent.click(screen.getByRole("button", { name: "Accept and download" }));
    await waitFor(() => {
      expect(props.onSetConsent).toHaveBeenCalledWith(true);
      expect(props.onStartDownload).toHaveBeenCalledTimes(1);
    });
  });

  const readyEvent: Envelope = {
    jobId: null,
    runKind: "cuda",
    attemptId: 2,
    seq: 9,
    stage: "finished",
    payload: {
      kind: "cudaFinished",
      outcome: { kind: "ready", libDir: "C:\\cuda\\lib", reason: null },
    },
  };

  it("stops saying Ready after a decline while a ready result stands", async () => {
    const accepted: CudaView = {
      ...baseCuda,
      consent: "accepted",
      installed: true,
      libDir: "C:\\cuda\\lib",
    };
    const props = makeProps({ cuda: accepted, latestEvent: readyEvent });
    const { rerender } = render(<NvidiaSetupView {...props} />);
    expect(screen.getAllByText("Ready").length).toBeGreaterThanOrEqual(1);

    fireEvent.click(screen.getByRole("button", { name: "Use CPU" }));
    await waitFor(() =>
      expect(props.onSetConsent).toHaveBeenCalledWith(false),
    );

    // The holder now carries the declined view. The stream latest
    // event stays the old ready event, as no new run started.
    rerender(
      <NvidiaSetupView {...props} cuda={{ ...accepted, consent: "declined" }} />,
    );

    expect(screen.queryByText("Ready")).toBeNull();
    expect(screen.getAllByText("Declined").length).toBeGreaterThanOrEqual(1);
  });

  it("does not say Ready for a ready event after the install stands gone", () => {
    render(
      <NvidiaSetupView
        {...makeProps({
          cuda: {
            ...baseCuda,
            consent: "accepted",
            installed: false,
            libDir: null,
          },
          latestEvent: readyEvent,
        })}
      />,
    );
    expect(screen.queryByText("Ready")).toBeNull();
  });

  it("keeps Restart needed from the snapshot over a ready event", () => {
    render(
      <NvidiaSetupView
        {...makeProps({
          cuda: {
            ...baseCuda,
            consent: "accepted",
            installed: true,
            libDir: "C:\\cuda\\lib",
            restartNeeded: true,
          },
          latestEvent: readyEvent,
        })}
      />,
    );
    expect(screen.getAllByText("Restart needed").length).toBeGreaterThanOrEqual(1);
    expect(screen.queryByText("Ready")).toBeNull();
  });

  it("drops the ready result when a second download fails", () => {
    const failedEvent: Envelope = {
      jobId: null,
      runKind: "cuda",
      attemptId: 3,
      seq: 3,
      stage: "failed",
      payload: {
        kind: "failed",
        error: { code: "cuda_failed", message: "Download failed.", detail: "network" },
      },
    };
    render(
      <NvidiaSetupView
        {...makeProps({
          cuda: { ...baseCuda, consent: "accepted", installed: false },
          latestEvent: failedEvent,
        })}
      />,
    );
    expect(screen.queryByText("Ready")).toBeNull();
  });

  it("shows live bytes, archive index, stage, and cancel during download", () => {
    const props = makeProps({
      cuda: { ...baseCuda, consent: "accepted" },
      latestEvent: {
        jobId: null,
        runKind: "cuda",
        attemptId: 2,
        seq: 4,
        stage: "downloading",
        payload: {
          kind: "cudaProgress",
          progress: {
            stage: "downloading",
            archiveIndex: 2,
            archiveCount: 6,
            bytesDone: 50 * 1024 * 1024,
            bytesTotal: 100 * 1024 * 1024,
          },
        },
      },
    });
    render(<NvidiaSetupView {...props} />);

    const bar = screen.getByRole("progressbar", { name: "GPU library download" });
    expect(bar).toHaveAttribute("aria-valuenow", "50");
    expect(
      screen.getByRole("heading", { level: 2, name: "Downloading" }),
    ).toBeInTheDocument();
    expect(screen.getByText("Archive 2 of 6")).toBeInTheDocument();
    expect(screen.getByText("50.0 MB / 100.0 MB")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(props.onCancelDownload).toHaveBeenCalledTimes(1);
  });

  it("shows Cancelling after Cancel until the last download event arrives", async () => {
    const progressEvent = (seq: number, bytesDone: number): Envelope => ({
      jobId: null,
      runKind: "cuda",
      attemptId: 2,
      seq,
      stage: "downloading",
      payload: {
        kind: "cudaProgress",
        progress: {
          stage: "downloading",
          archiveIndex: 2,
          archiveCount: 6,
          bytesDone,
          bytesTotal: 100 * 1024 * 1024,
        },
      },
    });
    const props = makeProps({
      cuda: {
        ...baseCuda,
        consent: "accepted",
        installed: true,
        libDir: "C:\\cuda\\lib",
      },
      latestEvent: progressEvent(1, 10 * 1024 * 1024),
    });
    const { rerender } = render(<NvidiaSetupView {...props} />);
    expect(screen.queryByText("Cancelling")).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(props.onCancelDownload).toHaveBeenCalledTimes(1);
    expect(
      screen.getByText("Cancelling", { selector: ".status-chip" }),
    ).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Cancel" })).not.toBeInTheDocument();

    rerender(
      <NvidiaSetupView {...props} latestEvent={progressEvent(2, 20 * 1024 * 1024)} />,
    );
    expect(
      screen.getByText("Cancelling", { selector: ".status-chip" }),
    ).toBeInTheDocument();

    rerender(
      <NvidiaSetupView
        {...props}
        latestEvent={{
          jobId: null,
          runKind: "cuda",
          attemptId: 2,
          seq: 3,
          stage: "finished",
          payload: {
            kind: "cudaFinished",
            outcome: { kind: "ready", libDir: "C:\\cuda\\lib", reason: null },
          },
        }}
      />,
    );
    expect(screen.queryByText("Cancelling")).not.toBeInTheDocument();
    expect(screen.getByRole("heading", { level: 2, name: "Result" })).toBeInTheDocument();
  });

  it("shows ready end state with Open licenses folder and use_cpu reason end state", () => {
    const props = makeProps({
      cuda: { ...baseCuda, consent: "accepted", installed: true, libDir: "C:\\cuda\\lib" },
      latestEvent: {
        jobId: null,
        runKind: "cuda",
        attemptId: 2,
        seq: 9,
        stage: "finished",
        payload: {
          kind: "cudaFinished",
          outcome: { kind: "ready", libDir: "C:\\cuda\\lib", reason: null },
        },
      },
    });
    const { rerender } = render(<NvidiaSetupView {...props} />);

    expect(screen.getAllByText(/Ready/).length).toBeGreaterThanOrEqual(1);
    fireEvent.click(screen.getByRole("button", { name: "Open licenses folder" }));
    expect(props.onOpenLicenses).toHaveBeenCalledTimes(1);

    rerender(
      <NvidiaSetupView
        {...props}
        cuda={{ ...baseCuda, consent: "accepted", installed: false }}
        latestEvent={{
          jobId: null,
          runKind: "cuda",
          attemptId: 3,
          seq: 2,
          stage: "finished",
          payload: {
            kind: "cudaFinished",
            outcome: { kind: "use_cpu", libDir: null, reason: "driver_too_old" },
          },
        }}
      />,
    );
    expect(screen.getAllByText(/Using CPU/).length).toBeGreaterThanOrEqual(1);
    expect(screen.getByText("GPU driver too old")).toBeInTheDocument();
  });

  it("shows the next-step fallback sentences when a link or folder open fails with a plain rejection", async () => {
    const props = makeProps({
      cuda: { ...baseCuda, consent: "accepted", installed: true, libDir: "C:\\cuda\\lib" },
      onOpenAgreement: vi.fn().mockRejectedValue(new Error("no browser")),
      onOpenLicenses: vi.fn().mockRejectedValue(new Error("no folder")),
    });
    render(<NvidiaSetupView {...props} />);

    fireEvent.click(screen.getAllByRole("button", { name: /view agreement/i })[0]);
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Melomae could not open that agreement. Check that a browser is installed, and try again.",
    );

    fireEvent.click(screen.getByRole("button", { name: "Open licenses folder" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Melomae could not open the licenses folder. Install the GPU libraries again, or reinstall Melomae.",
    );
  });

  it("surfaces contract errors with plain text and Details disclosure", async () => {
    const err: SetupCommandError = {
      code: "link_unavailable",
      message: "This agreement link is not available yet.",
      detail: "open_cuda_agreement failed",
    };
    const props = makeProps({
      onOpenAgreement: vi.fn().mockRejectedValue(err),
      onStartDownload: vi.fn().mockRejectedValue({
        code: "cuda_already_running",
        message: "A GPU download is already running.",
        detail: "attempt 4 active",
      }),
    });
    render(<NvidiaSetupView {...props} />);

    fireEvent.click(screen.getAllByRole("button", { name: /view agreement/i })[0]);
    expect(await screen.findByRole("alert")).toHaveTextContent(err.message);
    expect(screen.getByText(err.detail)).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Accept and download" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "A GPU download is already running.",
    );
  });

  it("shows download size and free disk space beside the buttons when provided", () => {
    const props = makeProps({
      cuda: {
        ...baseCuda,
        downloadBytes: 1.5 * 1024 * 1024 * 1024,
        freeDiskBytes: 42.3 * 1024 * 1024 * 1024,
      },
    });
    const { rerender } = render(<NvidiaSetupView {...props} />);

    expect(screen.getByText("Download 1.5 GB")).toBeInTheDocument();
    expect(screen.getByText("Free 42.3 GB")).toBeInTheDocument();

    rerender(
      <NvidiaSetupView
        {...props}
        cuda={{
          ...baseCuda,
          downloadBytes: 850 * 1024 * 1024,
          freeDiskBytes: null,
        }}
      />,
    );
    expect(screen.getByText("Download 850.0 MB")).toBeInTheDocument();
    expect(screen.queryByText(/^Free /)).not.toBeInTheDocument();
  });

  it("announces download stage changes without byte counts and focuses Cancel then Result heading", () => {
    const props = makeProps({ cuda: { ...baseCuda, consent: "accepted" } });
    const { rerender } = render(<NvidiaSetupView {...props} />);

    const acceptBtn = screen.getByRole("button", { name: "Accept and download" });
    acceptBtn.focus();

    const progressEvent = (stage: "downloading" | "verifying" | "extracting", seq: number, bytesDone: number): Envelope => ({
      jobId: null,
      runKind: "cuda",
      attemptId: 2,
      seq,
      stage: "downloading",
      payload: {
        kind: "cudaProgress",
        progress: {
          stage,
          archiveIndex: 1,
          archiveCount: 6,
          bytesDone,
          bytesTotal: 100 * 1024 * 1024,
        },
      },
    });

    rerender(<NvidiaSetupView {...props} latestEvent={progressEvent("downloading", 1, 1024 * 1024)} />);
    const cancelBtn = screen.getByRole("button", { name: "Cancel" });
    expect(document.activeElement).toBe(cancelBtn);

    const live = screen.getByRole("status");
    expect(live).toHaveAttribute("aria-live", "polite");
    expect(live).toHaveTextContent("Downloading");
    expect(live).not.toHaveTextContent("MB");

    rerender(<NvidiaSetupView {...props} latestEvent={progressEvent("downloading", 2, 50 * 1024 * 1024)} />);
    expect(live).toHaveTextContent("Downloading");
    expect(live).not.toHaveTextContent("50");

    rerender(<NvidiaSetupView {...props} latestEvent={progressEvent("verifying", 3, 100 * 1024 * 1024)} />);
    expect(live).toHaveTextContent("Verifying");

    rerender(<NvidiaSetupView {...props} latestEvent={progressEvent("extracting", 4, 100 * 1024 * 1024)} />);
    expect(live).toHaveTextContent("Extracting");

    rerender(
      <NvidiaSetupView
        {...props}
        cuda={{ ...baseCuda, consent: "accepted", installed: true, libDir: "C:\\cuda\\lib", restartNeeded: false }}
        latestEvent={{
          jobId: null,
          runKind: "cuda",
          attemptId: 2,
          seq: 5,
          stage: "finished",
          payload: {
            kind: "cudaFinished",
            outcome: { kind: "ready", libDir: "C:\\cuda\\lib", reason: null },
          },
        }}
      />,
    );
    const resultHeading = screen.getByRole("heading", { level: 2, name: "Result" });
    expect(document.activeElement).toBe(resultHeading);
    expect(live).toHaveTextContent("Ready");
    expect(screen.getAllByRole("status")).toHaveLength(1);

    rerender(
      <NvidiaSetupView
        {...props}
        cuda={{ ...baseCuda, consent: "accepted", installed: false }}
        latestEvent={{
          jobId: null,
          runKind: "cuda",
          attemptId: 3,
          seq: 1,
          stage: "finished",
          payload: {
            kind: "cudaFinished",
            outcome: { kind: "use_cpu", libDir: null, reason: "no_cuda_device" },
          },
        }}
      />,
    );
    expect(live).toHaveTextContent("Using CPU");
  });

  it("moves focus to Accept and download when download ends by failure or cancel", () => {
    const props = makeProps({ cuda: { ...baseCuda, consent: "accepted" } });
    const { rerender } = render(<NvidiaSetupView {...props} />);

    rerender(
      <NvidiaSetupView
        {...props}
        latestEvent={{
          jobId: null,
          runKind: "cuda",
          attemptId: 2,
          seq: 1,
          stage: "downloading",
          payload: {
            kind: "cudaProgress",
            progress: {
              stage: "downloading",
              archiveIndex: 1,
              archiveCount: 6,
              bytesDone: 1024,
              bytesTotal: 4096,
            },
          },
        }}
      />,
    );
    expect(document.activeElement).toBe(screen.getByRole("button", { name: "Cancel" }));

    rerender(
      <NvidiaSetupView
        {...props}
        latestEvent={{
          jobId: null,
          runKind: "cuda",
          attemptId: 2,
          seq: 2,
          stage: "failed",
          payload: {
            kind: "failed",
            error: {
              code: "cancelled",
              message: "Download cancelled.",
              detail: "Cancelled by user.",
            },
          },
        }}
      />,
    );
    const acceptBtn = screen.getByRole("button", { name: "Accept and download" });
    expect(document.activeElement).toBe(acceptBtn);
  });

  it("offers no download when the system has none", () => {
    const props = makeProps({
      cuda: { ...baseCuda, agreements: [], otherComponents: [] },
    });
    render(<NvidiaSetupView {...props} />);

    expect(screen.getByText("Not available on this system.")).toBeInTheDocument();
    expect(screen.getByText("Not available")).toBeInTheDocument();
    expect(screen.queryByText(/Melomae downloads these files/)).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Accept and download" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Use CPU" })).not.toBeInTheDocument();
  });

  it("hides download size, disables Accept and download, shows Installed, and keeps Use CPU when installed", () => {
    const props = makeProps({
      cuda: {
        ...baseCuda,
        consent: "accepted",
        installed: true,
        libDir: "C:\\cuda\\lib",
        restartNeeded: false,
        downloadBytes: 0,
        freeDiskBytes: 42.3 * 1024 * 1024 * 1024,
      },
    });
    const { rerender } = render(<NvidiaSetupView {...props} />);

    expect(screen.getByText("Installed")).toBeInTheDocument();
    expect(screen.queryByText(/^Download /)).not.toBeInTheDocument();
    expect(screen.getByText("Free 42.3 GB")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Accept and download" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Use CPU" })).toBeEnabled();

    // Also omit Download 0 B even when not installed.
    rerender(
      <NvidiaSetupView
        {...props}
        cuda={{
          ...baseCuda,
          installed: false,
          downloadBytes: 0,
          freeDiskBytes: null,
        }}
      />,
    );
    expect(screen.queryByText(/^Download /)).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Accept and download" })).toBeEnabled();
  });

  it("shows one line for otherComponents with name, version, and license without View agreement", () => {
    const props = makeProps({
      cuda: {
        ...baseCuda,
        otherComponents: [
          {
            name: "ONNX Runtime",
            version: "1.31.1",
            publisher: "Microsoft",
            license: "MIT",
          },
        ],
      },
    });
    render(<NvidiaSetupView {...props} />);

    // Only the two NVIDIA agreements get a View agreement button.
    expect(screen.getAllByRole("button", { name: /view agreement/i })).toHaveLength(2);
    const otherLine = screen.getByText("ONNX Runtime 1.31.1 (MIT)");
    expect(otherLine).toBeInTheDocument();
    expect(otherLine.closest("div")).not.toHaveTextContent("View agreement");
  });

  it("does not offer a download when no NVIDIA GPU is present", () => {
    const props = makeProps({
      cuda: {
        ...baseCuda,
        downloadBytes: 2.8 * 1024 * 1024 * 1024,
        freeDiskBytes: 42.3 * 1024 * 1024 * 1024,
      },
      device: { configured: "auto", gpuAvailable: false, nvidiaGpu: false },
    });
    render(<NvidiaSetupView {...props} />);

    expect(screen.getByText("No NVIDIA GPU")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Accept and download" })).not.toBeInTheDocument();
    expect(screen.queryByText(/^Download /)).not.toBeInTheDocument();
  });

  it("hides Details when error detail is empty, whitespace, or duplicates message", async () => {
    const onOpenAgreement = vi
      .fn()
      .mockRejectedValueOnce({
        code: "link_unavailable",
        message: "This agreement link is not available yet.",
        detail: "",
      })
      .mockRejectedValueOnce({
        code: "link_unavailable",
        message: "This agreement link is not available yet.",
        detail: "   ",
      })
      .mockRejectedValueOnce({
        code: "link_unavailable",
        message: "This agreement link is not available yet.",
        detail: "This agreement link is not available yet.",
      });
    render(<NvidiaSetupView {...makeProps({ onOpenAgreement })} />);

    const viewBtn = screen.getAllByRole("button", { name: /view agreement/i })[0];
    for (let i = 0; i < 3; i += 1) {
      fireEvent.click(viewBtn);
      expect(await screen.findByRole("alert")).toHaveTextContent(
        "This agreement link is not available yet.",
      );
      expect(screen.queryByText("Details")).not.toBeInTheDocument();
    }
  });

  it("keeps focus when Accept, Use CPU, and Cancel turn aria-disabled or are replaced", async () => {
    let resolveConsent!: (value: CudaView) => void;
    const props = makeProps({
      onSetConsent: vi.fn(
        () => new Promise<CudaView>((resolve) => { resolveConsent = resolve; }),
      ),
    });
    render(<NvidiaSetupView {...props} />);
    const acceptBtn = screen.getByRole("button", { name: "Accept and download" });
    const declineBtn = screen.getByRole("button", { name: "Use CPU" });
    acceptBtn.focus();
    fireEvent.click(acceptBtn);
    expect(acceptBtn).toHaveAttribute("aria-disabled", "true");
    expect(acceptBtn).not.toBeDisabled();
    expect(document.activeElement).toBe(acceptBtn);
    expect(declineBtn).toHaveAttribute("aria-disabled", "true");
    await act(async () => {
      resolveConsent({ ...baseCuda, consent: "accepted" });
    });

    cleanup();

    let resolveCancel!: () => void;
    const progressProps = makeProps({
      cuda: { ...baseCuda, consent: "accepted" },
      onCancelDownload: vi.fn(
        () => new Promise<void>((resolve) => { resolveCancel = resolve; }),
      ),
      latestEvent: {
        jobId: null,
        runKind: "cuda",
        attemptId: 2,
        seq: 1,
        stage: "downloading",
        payload: {
          kind: "cudaProgress",
          progress: {
            stage: "downloading",
            archiveIndex: 1,
            archiveCount: 6,
            bytesDone: 1024,
            bytesTotal: 4096,
          },
        },
      },
    });
    render(<NvidiaSetupView {...progressProps} />);
    const cancelBtn = screen.getByRole("button", { name: "Cancel" });
    cancelBtn.focus();
    fireEvent.click(cancelBtn);
    const chip = screen.getByText("Cancelling", { selector: ".status-chip" });
    expect(document.activeElement).toBe(chip.closest("[tabindex='-1']"));
    expect(document.activeElement).not.toBe(document.body);
    await act(async () => {
      resolveCancel();
    });
  });

  it("shows Restart needed in header and result panel with primary Restart Melomae and Open licenses folder", () => {
    const onRestartApp = vi.fn(async () => {});
    const restartCuda: CudaView = {
      ...baseCuda,
      consent: "accepted",
      installed: true,
      libDir: "C:\\cuda\\lib",
      restartNeeded: true,
    };
    const props = makeProps({
      cuda: restartCuda,
      onRestartApp,
      latestEvent: {
        jobId: null,
        runKind: "cuda",
        attemptId: 2,
        seq: 9,
        stage: "finished",
        payload: {
          kind: "cudaFinished",
          outcome: { kind: "ready", libDir: "C:\\cuda\\lib", reason: null },
        },
      },
    });
    const { rerender } = render(<NvidiaSetupView {...props} />);

    // Both header chip and result panel show Restart needed instead of Ready.
    expect(
      screen.getAllByText("Restart needed", { selector: ".status-chip" }),
    ).toHaveLength(2);
    expect(screen.queryByText("Ready", { selector: ".status-chip" })).not.toBeInTheDocument();
    expect(screen.getByRole("status")).toHaveTextContent("Restart needed");

    const restartBtn = screen.getByRole("button", { name: "Restart Melomae" });
    expect(restartBtn).toHaveClass("btn-primary");
    const licensesBtn = screen.getByRole("button", { name: "Open licenses folder" });
    expect(licensesBtn).toHaveClass("btn");
    expect(licensesBtn).not.toHaveClass("btn-primary");

    fireEvent.click(restartBtn);
    expect(onRestartApp).toHaveBeenCalledTimes(1);

    // Re-opened screen with no stream event shows Restart needed instead of Installed.
    rerender(<NvidiaSetupView {...props} latestEvent={null} />);
    expect(
      screen.getAllByText("Restart needed", { selector: ".status-chip" }),
    ).toHaveLength(2);
    expect(screen.queryByText("Installed", { selector: ".status-chip" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Restart Melomae" })).toHaveClass("btn-primary");
    expect(screen.getByRole("button", { name: "Open licenses folder" })).toBeInTheDocument();
  });

  it("guards Restart Melomae with aria-disabled during a batch, shows busy error in ErrorAlert, and keeps focus off body", async () => {
    const busyError = {
      code: "batch_already_running",
      message: "A batch is already running.",
      detail: "batch 3 active",
    };
    const onRestartApp = vi.fn().mockRejectedValue(busyError);
    const restartCuda: CudaView = {
      ...baseCuda,
      consent: "accepted",
      installed: true,
      libDir: "C:\\cuda\\lib",
      restartNeeded: true,
    };
    const props = makeProps({
      cuda: restartCuda,
      anyRunRunning: true,
      onRestartApp,
    });
    const { rerender } = render(<NvidiaSetupView {...props} />);

    const restartBtn = screen.getByRole("button", { name: "Restart Melomae" });
    expect(restartBtn).toHaveAttribute("aria-disabled", "true");
    expect(restartBtn).not.toBeDisabled();
    restartBtn.focus();
    fireEvent.click(restartBtn);
    expect(onRestartApp).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(restartBtn);

    rerender(<NvidiaSetupView {...props} anyRunRunning={false} />);
    fireEvent.click(restartBtn);
    expect(await screen.findByRole("alert")).toHaveTextContent(busyError.message);
    expect(screen.getByText(busyError.detail)).toBeInTheDocument();
    expect(document.activeElement).not.toBe(document.body);

    // Removing the button when restartNeeded clears must not leave focus on body.
    restartBtn.focus();
    rerender(
      <NvidiaSetupView
        {...props}
        anyRunRunning={false}
        cuda={{ ...restartCuda, restartNeeded: false }}
      />,
    );
    await waitFor(() => {
      expect(screen.queryByRole("button", { name: "Restart Melomae" })).not.toBeInTheDocument();
      expect(document.activeElement).not.toBe(document.body);
    });
  });

  describe("full container restart guard", () => {
    beforeEach(() => {
      invokeMock.mockReset();
      createdChannels.length = 0;
      window.location.hash = "";
    });

    it("keeps Restart Melomae inactive while a scan runs in the snapshot", async () => {
      invokeMock.mockImplementation((command: string) => {
        if (command === "get_app_state") {
          return Promise.resolve({
            processStartId: 1,
            recovery: null,
            recoveryPending: false,
            pendingJobs: [],
            running: [{ kind: "scan", attemptId: 5, lastSeq: 0 }],
            settings: {
              outputFolder: null,
              outputFormat: "flac",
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
              agreements: baseAgreements,
              otherComponents: [],
              installed: true,
              libDir: "C:\\cuda\\lib",
              restartNeeded: true,
            },
          });
        }
        if (command === "list_jobs") return Promise.resolve([]);
        if (command === "list_triage_items") return Promise.resolve([]);
        if (command === "attach_scan") return Promise.resolve(null);
        return Promise.reject(new Error(`Unexpected command: ${command}`));
      });

      render(
        <AppStateProvider>
          <NvidiaSetupScreen />
        </AppStateProvider>,
      );

      const btn = await screen.findByRole("button", {
        name: "Restart Melomae",
      });
      expect(btn).toHaveAttribute("aria-disabled", "true");
    });
  });

  it("guards Restart Melomae while any run runs and shows the true busy text for a bare busy code", async () => {
    const onRestartApp = vi.fn().mockRejectedValue({ code: "benchmark_running" });
    const restartCuda: CudaView = {
      ...baseCuda,
      consent: "accepted",
      installed: true,
      libDir: "C:\\cuda\\lib",
      restartNeeded: true,
    };
    const props = makeProps({
      cuda: restartCuda,
      anyRunRunning: true,
      onRestartApp,
    });
    const { rerender } = render(<NvidiaSetupView {...props} />);

    const restartBtn = screen.getByRole("button", { name: "Restart Melomae" });
    expect(restartBtn).toHaveAttribute("aria-disabled", "true");
    expect(restartBtn).not.toBeDisabled();
    restartBtn.focus();
    fireEvent.click(restartBtn);
    expect(onRestartApp).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(restartBtn);

    rerender(<NvidiaSetupView {...props} anyRunRunning={false} />);
    fireEvent.click(restartBtn);
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "The speed test is already running. Wait for it to finish or cancel it first.",
    );
    expect(screen.queryByText(/could not restart/i)).not.toBeInTheDocument();
    expect(document.activeElement).not.toBe(document.body);
  });

  const cancelledEvent = (attemptId = 2, seq = 9): Envelope => ({
    jobId: null,
    runKind: "cuda",
    attemptId,
    seq,
    stage: "failed",
    payload: {
      kind: "failed",
      error: {
        code: "cancelled",
        message: "The operation was cancelled.",
        detail: "the CUDA download was cancelled",
      },
    },
  });

  it("shows muted Cancelled chip and no error box when the download is cancelled", () => {
    const props = makeProps({ cuda: { ...baseCuda, consent: "accepted" } });
    const { rerender } = render(<NvidiaSetupView {...props} />);

    rerender(
      <NvidiaSetupView
        {...props}
        latestEvent={{
          jobId: null,
          runKind: "cuda",
          attemptId: 2,
          seq: 1,
          stage: "downloading",
          payload: {
            kind: "cudaProgress",
            progress: {
              stage: "downloading",
              archiveIndex: 2,
              archiveCount: 6,
              bytesDone: 1024,
              bytesTotal: 4096,
            },
          },
        }}
      />,
    );

    rerender(<NvidiaSetupView {...props} latestEvent={cancelledEvent(2, 2)} />);

    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    expect(screen.queryByText("The operation was cancelled.")).not.toBeInTheDocument();
    expect(screen.queryByText("Details")).not.toBeInTheDocument();

    const chip = screen.getByText("Cancelled", { selector: ".status-chip" });
    expect(chip).toHaveClass("status-chip-muted");
    expect(screen.getByRole("status")).toHaveTextContent("Cancelled");
    expect(screen.getByRole("button", { name: "Accept and download" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Use CPU" })).toBeEnabled();
    expect(document.activeElement).toBe(
      screen.getByRole("button", { name: "Accept and download" }),
    );
  });

  it("clears the Cancelled chip on next start and on Use CPU", async () => {
    let resolveStart!: (ack: { attemptId: number }) => void;
    const onStartDownload = vi.fn(
      () =>
        new Promise<{ attemptId: number }>((resolve) => {
          resolveStart = resolve;
        }),
    );
    const props = makeProps({
      cuda: { ...baseCuda, consent: "accepted" },
      latestEvent: cancelledEvent(2, 9),
      onStartDownload,
    });
    const { unmount } = render(<NvidiaSetupView {...props} />);
    expect(
      screen.getByText("Cancelled", { selector: ".status-chip" }),
    ).toBeInTheDocument();

    // Next start clears the chip before the first progress event arrives.
    fireEvent.click(screen.getByRole("button", { name: "Accept and download" }));
    await waitFor(() => expect(onStartDownload).toHaveBeenCalledTimes(1));
    expect(
      screen.queryByText("Cancelled", { selector: ".status-chip" }),
    ).not.toBeInTheDocument();
    await act(async () => {
      resolveStart({ attemptId: 3 });
    });
    unmount();

    // Use CPU clears the chip even while latestEvent still holds the old cancel.
    const declineProps = makeProps({
      cuda: { ...baseCuda, consent: "accepted" },
      latestEvent: cancelledEvent(2, 9),
    });
    const declineView = render(<NvidiaSetupView {...declineProps} />);
    expect(
      screen.getByText("Cancelled", { selector: ".status-chip" }),
    ).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Use CPU" }));
    await waitFor(() => expect(declineProps.onSetConsent).toHaveBeenCalledWith(false));
    expect(
      screen.queryByText("Cancelled", { selector: ".status-chip" }),
    ).not.toBeInTheDocument();
    declineView.rerender(
      <NvidiaSetupView
        {...declineProps}
        cuda={{ ...baseCuda, consent: "declined" }}
      />,
    );
    expect(
      screen.getByText("Declined", { selector: ".status-chip" }),
    ).toBeInTheDocument();
    declineView.unmount();
  });

  it("hides error box when an action rejects with cancelled and keeps it for real failures", async () => {
    const props = makeProps({
      cuda: { ...baseCuda, consent: "accepted" },
      onStartDownload: vi.fn().mockRejectedValue({
        code: "cancelled",
        message: "The operation was cancelled.",
        detail: "cancelled",
      }),
    });
    const { rerender } = render(<NvidiaSetupView {...props} />);
    fireEvent.click(screen.getByRole("button", { name: "Accept and download" }));
    await waitFor(() => expect(props.onStartDownload).toHaveBeenCalledTimes(1));
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();

    rerender(
      <NvidiaSetupView
        {...props}
        latestEvent={{
          jobId: null,
          runKind: "cuda",
          attemptId: 4,
          seq: 2,
          stage: "failed",
          payload: {
            kind: "failed",
            error: {
              code: "cuda_failed",
              message: "The download failed. Try again.",
              detail: "HTTP 503",
            },
          },
        }}
      />,
    );
    expect(screen.getByRole("alert")).toHaveTextContent(
      "The download failed. Try again.",
    );
    expect(screen.getByText("HTTP 503")).toBeInTheDocument();
    expect(
      screen.queryByText("Cancelled", { selector: ".status-chip" }),
    ).not.toBeInTheDocument();
  });

  it("clears the Cancelled chip when leaving and returning to NvidiaSetupScreen", async () => {
    invokeMock.mockReset();
    createdChannels.length = 0;
    window.location.hash = "";

    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") {
        return Promise.resolve({
          processStartId: 1,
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
          device: { configured: "auto", gpuAvailable: true, nvidiaGpu: true },
          model: {
            state: "ready",
            path: "apollo.onnx",
            expectedSha256: "pin",
            actualSha256: "pin",
          },
          cuda: {
            consent: "accepted",
            agreements: baseAgreements,
            otherComponents: [],
            installed: false,
            libDir: null,
            restartNeeded: false,
          },
        });
      }
      if (command === "list_jobs") return Promise.resolve([]);
      if (command === "list_triage_items") return Promise.resolve([]);
      if (command === "attach_scan") return Promise.resolve(null);
      if (command === "attach_cuda_download") return Promise.resolve(2);
      if (command === "set_cuda_consent") {
        return Promise.resolve({
          consent: "accepted",
          agreements: baseAgreements,
          otherComponents: [],
          installed: false,
          libDir: null,
          restartNeeded: false,
        });
      }
      if (command === "start_cuda_download") {
        return Promise.resolve({ attemptId: 2 });
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });

    const Wrapper = ({ show }: { show: boolean }) => (
      <AppStateProvider>
        {show ? <NvidiaSetupScreen /> : <div data-testid="other-page" />}
      </AppStateProvider>
    );
    const mounted = render(<Wrapper show={true} />);

    const acceptBtn = await screen.findByRole("button", {
      name: "Accept and download",
    });
    fireEvent.click(acceptBtn);
    await waitFor(() => expect(createdChannels).toHaveLength(1));
    const cudaChannel = createdChannels[createdChannels.length - 1];
    await act(async () => {
      cudaChannel?.onmessage?.({
        jobId: null,
        runKind: "cuda",
        attemptId: 2,
        seq: 1,
        stage: "downloading",
        payload: {
          kind: "cudaProgress",
          progress: {
            stage: "downloading",
            archiveIndex: 1,
            archiveCount: 6,
            bytesDone: 1024,
            bytesTotal: 4096,
          },
        },
      });
    });
    await act(async () => {
      cudaChannel?.onmessage?.(cancelledEvent(2, 2));
    });
    expect(
      screen.getByText("Cancelled", { selector: ".status-chip" }),
    ).toBeInTheDocument();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();

    mounted.rerender(<Wrapper show={false} />);
    expect(screen.getByTestId("other-page")).toBeInTheDocument();

    mounted.rerender(<Wrapper show={true} />);
    await screen.findByRole("button", { name: "Accept and download" });
    expect(
      screen.queryByText("Cancelled", { selector: ".status-chip" }),
    ).not.toBeInTheDocument();
    expect(
      screen.getByText("Accepted", { selector: ".status-chip" }),
    ).toBeInTheDocument();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("shows unknown-value progress bar without percent or bytes during Extracting and Verifying", () => {
    const props = makeProps({
      cuda: { ...baseCuda, consent: "accepted" },
      latestEvent: {
        jobId: null,
        runKind: "cuda",
        attemptId: 2,
        seq: 10,
        stage: "downloading",
        payload: {
          kind: "cudaProgress",
          progress: {
            stage: "extracting",
            archiveIndex: 6,
            archiveCount: 6,
            bytesDone: 0,
            bytesTotal: 1.8 * 1024 * 1024 * 1024,
          },
        },
      },
    });
    const { rerender } = render(<NvidiaSetupView {...props} />);

    let bar = screen.getByRole("progressbar", { name: "GPU library download" });
    expect(bar).not.toHaveAttribute("aria-valuenow");
    expect(bar).toHaveAttribute("aria-valuetext", "Extracting");
    expect(bar.querySelector(".progress-fill")).not.toHaveClass(
      "progress-fill-indeterminate",
    );
    expect(screen.queryByText("0%")).not.toBeInTheDocument();
    expect(screen.queryByText(/0 B \/ 1\.8 GB/)).not.toBeInTheDocument();
    expect(screen.getByText("Archive 6 of 6")).toBeInTheDocument();

    rerender(
      <NvidiaSetupView
        {...props}
        latestEvent={{
          jobId: null,
          runKind: "cuda",
          attemptId: 2,
          seq: 11,
          stage: "downloading",
          payload: {
            kind: "cudaProgress",
            progress: {
              stage: "verifying",
              archiveIndex: 3,
              archiveCount: 6,
              bytesDone: 100 * 1024 * 1024,
              bytesTotal: 100 * 1024 * 1024,
            },
          },
        }}
      />,
    );

    bar = screen.getByRole("progressbar", { name: "GPU library download" });
    expect(bar).not.toHaveAttribute("aria-valuenow");
    expect(bar).toHaveAttribute("aria-valuetext", "Verifying");
    expect(screen.queryByText("100%")).not.toBeInTheDocument();
    expect(screen.queryByText(/100\.0 MB \/ 100\.0 MB/)).not.toBeInTheDocument();
    expect(screen.getByText("Archive 3 of 6")).toBeInTheDocument();
  });
});
