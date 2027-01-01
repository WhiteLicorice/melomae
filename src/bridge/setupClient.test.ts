// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import { beforeEach, describe, expect, it, vi } from "vitest";

import { createTauriSetupClient, toSetupError } from "./setupClient";

const invokeMock = vi.hoisted(() => vi.fn());
const channelInstances = vi.hoisted(() => [] as Array<{ onmessage: unknown }>);

vi.mock("@tauri-apps/api/core", () => ({
  invoke: invokeMock,
  Channel: class {
    onmessage: unknown = null;
    constructor() {
      channelInstances.push(this);
    }
  },
}));

describe("createTauriSetupClient", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    channelInstances.length = 0;
  });

  it("forwards setup state, benchmark channel stages, cancel, and link commands", async () => {
    const client = createTauriSetupClient();

    invokeMock.mockResolvedValueOnce({ completedSteps: ["caveat"], benchmark: null });
    expect(await client.getSetup()).toEqual({ completedSteps: ["caveat"], benchmark: null });
    expect(invokeMock).toHaveBeenLastCalledWith("get_setup", undefined, undefined);

    invokeMock.mockResolvedValueOnce({
      completedSteps: ["caveat", "outputFolder"],
      benchmark: null,
    });
    expect(await client.completeSetupStep("outputFolder")).toEqual({
      completedSteps: ["caveat", "outputFolder"],
      benchmark: null,
    });
    expect(invokeMock).toHaveBeenLastCalledWith(
      "complete_setup_step",
      { step: "outputFolder" },
      undefined,
    );

    const onStage = vi.fn();
    invokeMock.mockImplementationOnce(async (cmd: string, args: { channel: { onmessage: (s: string) => void } }) => {
      expect(cmd).toBe("run_benchmark");
      args.channel.onmessage("opening");
      args.channel.onmessage("cpu");
      return { cpuMinutes: 4.2, gpuMinutes: 0.9, gpuFailed: null, measuredAt: "2026-12-31T00:00:00Z" };
    });
    const bench = await client.runBenchmark(onStage);
    expect(onStage).toHaveBeenCalledWith("opening");
    expect(onStage).toHaveBeenCalledWith("cpu");
    expect(bench.cpuMinutes).toBe(4.2);

    invokeMock.mockResolvedValueOnce(null);
    await client.cancelBenchmark();
    expect(invokeMock).toHaveBeenLastCalledWith("cancel_benchmark", undefined, undefined);

    invokeMock.mockResolvedValueOnce(null);
    await client.openLink("apolloSource");
    expect(invokeMock).toHaveBeenLastCalledWith("open_link", { link: "apolloSource" }, undefined);

    invokeMock.mockResolvedValueOnce(null);
    await client.openLink("whiteLicoriceProfile");
    expect(invokeMock).toHaveBeenLastCalledWith(
      "open_link",
      { link: "whiteLicoriceProfile" },
      undefined,
    );

    invokeMock.mockResolvedValueOnce(null);
    await client.openCudaAgreement(2);
    expect(invokeMock).toHaveBeenLastCalledWith("open_cuda_agreement", { index: 2 }, undefined);

    invokeMock.mockResolvedValueOnce(null);
    await client.openCudaLicenses();
    expect(invokeMock).toHaveBeenLastCalledWith("open_cuda_licenses", undefined, undefined);
  });

  it("maps no_nvidia_gpu to a fixed user-facing message", () => {
    const err = toSetupError(
      { code: "no_nvidia_gpu", message: "raw backend text", detail: "nvml missing" },
      "fallback",
    );
    expect(err.code).toBe("no_nvidia_gpu");
    expect(err.message).toBe("No NVIDIA GPU was found on this computer.");
    expect(err.detail).toBe("nvml missing");
  });
});
