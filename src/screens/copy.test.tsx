// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import { cleanup, render } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { CudaView } from "../bindings";
import { AboutView } from "./AboutScreen";
import { CompareScreenView } from "./CompareScreen";
import { FirstRunScreen } from "./FirstRunScreen";
import { HistoryScreenView } from "./HistoryScreen";
import { NvidiaSetupView } from "./NvidiaSetupScreen";
import { SettingsForm } from "./SettingsScreen";

const BANNED_PATTERNS: ReadonlyArray<{ label: string; pattern: RegExp }> = [
  { label: "lossless", pattern: /\blossless\b/i },
  { label: "original quality", pattern: /\boriginal quality\b/i },
  { label: "recovered", pattern: /\brecovered\b/i },
  { label: "download tool yt-dlp", pattern: /\byt-?dlp\b/i },
  { label: "download tool youtube-dl", pattern: /\byoutube-?dl\b/i },
  { label: "download tool spotdl", pattern: /\bspotdl\b/i },
  { label: "download tool deemix", pattern: /\bdeemix\b/i },
  { label: "streaming service Spotify", pattern: /\bspotify\b/i },
  { label: "streaming service Apple Music", pattern: /\bapple music\b/i },
  { label: "streaming service Tidal", pattern: /\btidal\b/i },
  { label: "streaming service Deezer", pattern: /\bdeezer\b/i },
  { label: "streaming service Qobuz", pattern: /\bqobuz\b/i },
  { label: "streaming service SoundCloud", pattern: /\bsoundcloud\b/i },
  { label: "streaming service YouTube", pattern: /\byoutube\b/i },
  { label: "streaming service Bandcamp", pattern: /\bbandcamp\b/i },
  { label: "streaming service Amazon Music", pattern: /\bamazon music\b/i },
  { label: "em-dash", pattern: /—/ },
  { label: "double hyphen dash", pattern: /--/ },
  { label: "semicolon", pattern: /;/ },
];

function checkText(screenName: string, text: string) {
  for (const rule of BANNED_PATTERNS) {
    expect(text, `${screenName} contains banned ${rule.label}: ${text}`).not.toMatch(
      rule.pattern,
    );
  }
  const withoutLabName = text.replace(/Tencent AI Lab/g, "");
  expect(
    withoutLabName,
    `${screenName} must not use standalone word AI in visible copy`,
  ).not.toMatch(/\bAI\b/);
}

const sampleCuda: CudaView = {
  consent: "accepted",
  agreements: [
    {
      component: "CUDA Runtime 12.9.79 (cudart)",
      agreement: "NVIDIA Software License Agreement and CUDA Supplement",
      url: "https://docs.nvidia.com/cuda/archive/12.9.1/eula/index.html",
    },
  ],
  otherComponents: [
    {
      name: "ONNX Runtime",
      version: "1.31.1",
      publisher: "Microsoft",
      license: "MIT",
    },
  ],
  installed: true,
  libDir: "C:\\cuda\\lib",
  restartNeeded: false,
};

describe("visible copy policy (SRS §1.4, §1.5, STE)", () => {
  afterEach(() => {
    cleanup();
  });

  it("keeps FirstRun steps free of banned claims, tool names, and punctuation", () => {
    for (const step of ["caveat", "outputFolder", "benchmark"] as const) {
      const { container } = render(
        <FirstRunScreen
          initialStep={step}
          initialOutputFolder="D:\\Music\\Out"
          initialBenchmark={
            step === "benchmark"
              ? {
                  cpuMinutes: 12.0,
                  gpuMinutes: 1.0,
                  gpuFailed: null,
                  measuredAt: "2026-12-31T00:00:00Z",
                }
              : null
          }
          completeStep={vi.fn(async () => ({ completedSteps: [step], benchmark: null }))}
          validateOutputFolder={vi.fn(async (path) => ({ path, ok: true }))}
          saveOutputFolder={vi.fn(async () => {})}
          runBenchmark={vi.fn(async () => ({
            cpuMinutes: 12.0,
            gpuMinutes: 1.0,
            gpuFailed: null,
            measuredAt: "2026-12-31T00:00:00Z",
          }))}
          cancelBenchmark={vi.fn(async () => {})}
          onFinished={vi.fn()}
        />,
      );
      checkText(`FirstRun:${step}`, container.textContent ?? "");
      cleanup();
    }
  });

  it("keeps NvidiaSetup and About free of banned claims, tool names, and punctuation", () => {
    const nvidia = render(
      <NvidiaSetupView
        cuda={sampleCuda}
        latestEvent={null}
        onSetConsent={vi.fn(async () => sampleCuda)}
        onStartDownload={vi.fn(async () => ({ attemptId: 1 }))}
        onCancelDownload={vi.fn(async () => {})}
        onOpenAgreement={vi.fn(async () => {})}
        onOpenLicenses={vi.fn(async () => {})}
        onBack={vi.fn()}
      />,
    );
    checkText("NvidiaSetup", nvidia.container.textContent ?? "");
    cleanup();

    const nvidiaRestart = render(
      <NvidiaSetupView
        cuda={{ ...sampleCuda, restartNeeded: true }}
        latestEvent={null}
        onSetConsent={vi.fn(async () => sampleCuda)}
        onStartDownload={vi.fn(async () => ({ attemptId: 1 }))}
        onCancelDownload={vi.fn(async () => {})}
        onOpenAgreement={vi.fn(async () => {})}
        onOpenLicenses={vi.fn(async () => {})}
        onBack={vi.fn()}
      />,
    );
    checkText("NvidiaSetup:restartNeeded", nvidiaRestart.container.textContent ?? "");
    cleanup();

    const settingsRestart = render(
      <SettingsForm
        settings={{
          outputFolder: "D:\\Music\\Out",
          outputFormat: "flac",
          mp3Bitrate: 320,
          oggBitrate: 320,
          opusBitrate: 256,
          restoreDefault: true,
          device: "auto",
          volumeMatching: true,
          theme: "system",
          invalidKeys: [],
        }}
        device={{ configured: "auto", gpuAvailable: false, nvidiaGpu: true }}
        model={{ state: "ready", path: "apollo.onnx", expectedSha256: "abc", actualSha256: "abc" }}
        cuda={{ ...sampleCuda, restartNeeded: true }}
        onSave={vi.fn()}
        onOpenNvidiaSetup={vi.fn()}
        onRestartApp={vi.fn(async () => {})}
      />,
    );
    checkText("Settings:restartNeeded", settingsRestart.container.textContent ?? "");
    cleanup();

    const about = render(
      <AboutView
        version="0.1.0"
        cuda={sampleCuda}
        onOpenLink={vi.fn(async () => {})}
        onOpenCudaAgreement={vi.fn(async () => {})}
        onOpenCudaLicenses={vi.fn(async () => {})}
        onBack={vi.fn()}
      />,
    );
    checkText("About", about.container.textContent ?? "");
  });

  it("keeps History free of banned claims, tool names, and punctuation", async () => {
    const sampleRows = [
      {
        id: 2,
        recordedAt: 1_767_189_900,
        fileName: "song-a.mp3",
        verdict: "restore" as const,
        outputFormat: "flac" as const,
        device: "cpu" as const,
        result: "restored" as const,
        inputPath: "D:\\Music\\song-a.mp3",
        outputPath: "D:\\Output\\song-a.flac",
        inputSha256: "a".repeat(64),
        settings: "chunk=20s device=cpu",
        provenance: "melomae=0.1.0 model=apollo device=cpu",
        comparePossible: true,
        compareReason: null,
      },
      {
        id: 1,
        recordedAt: 1_767_189_800,
        fileName: "song-b.flac",
        verdict: "lossless" as const,
        outputFormat: "opus" as const,
        device: null,
        result: "restored" as const,
        inputPath: "D:\\Music\\song-b.flac",
        outputPath: "D:\\Output\\song-b.opus",
        inputSha256: "b".repeat(64),
        settings: null,
        provenance: "melomae=0.1.0 model=none",
        comparePossible: false,
        compareReason: "encode_only" as const,
      },
    ];
    const history = render(
      <HistoryScreenView
        listHistoryPage={async () => ({ rows: sampleRows, nextCursor: null, total: 2 })}
        getHistoryDetail={async (id) => sampleRows.find((r) => r.id === id)!}
        onOpenCompare={vi.fn()}
        onNavigateRestore={vi.fn()}
        persistState={false}
      />,
    );
    await history.findByText("song-a.mp3");
    checkText("History:list", history.container.textContent ?? "");

    history.getByText("song-b.flac").click();
    await history.findByRole("region", { name: "Details for song-b.flac" });
    checkText("History:detail", history.container.textContent ?? "");
  });

  it("keeps CompareScreen free of banned claims, tool names, and punctuation", () => {
    const compare = render(
      <CompareScreenView
        origin="queue"
        meta={{
          fileName: "Midnight Song.mp3",
          outputFormat: "FLAC",
          device: "GPU",
          recordedAt: 1767052800,
          inputPath: "D:\\Music\\Midnight Song.mp3",
          outputPath: "D:\\Out\\Midnight Song.flac",
        }}
        status="ready"
        stage={null}
        state={{
          sessionId: 1,
          revision: 1,
          playing: false,
          ended: false,
          positionMs: 83_000,
          lengthMs: 225_000,
          version: "b",
          volumeMatching: true,
          gainADb: 0,
          gainBDb: -3.2,
          loudnessADb: -14.0,
          loudnessBDb: -10.8,
          device: { state: "ready", sampleRateHz: 44100, channels: 2, sampleFormat: "f32" },
        }}
        error={null}
        commandError={null}
        canRetry={true}
        onBack={vi.fn()}
        onRetry={vi.fn()}
        onPlay={vi.fn()}
        onPause={vi.fn()}
        onSeekTo={vi.fn()}
        onSeekBy={vi.fn()}
        onSelectVersion={vi.fn()}
        onSetVolumeMatching={vi.fn()}
      />,
    );
    checkText("Compare", compare.container.textContent ?? "");
  });
});
