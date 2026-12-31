import { Channel } from "@tauri-apps/api/core";

import {
  commands,
  type BenchmarkStage,
  type BenchmarkView,
  type CommandError,
  type DeviceView,
  type ErrorCode,
  type LinkId,
  type SetupStep,
  type SetupView,
} from "../bindings";

export const NO_NVIDIA_GPU_MESSAGE = "No NVIDIA GPU was found on this computer.";

/**
 * Return DeviceView.nvidiaGpu when the bridge reports it. Returns undefined
 * while merging ahead of the backend field commit.
 */
export function hasNvidiaGpu(device: DeviceView): boolean | undefined {
  const value = (device as DeviceView & { nvidiaGpu?: unknown }).nvidiaGpu;
  return typeof value === "boolean" ? value : undefined;
}

export type {
  BenchmarkStage,
  BenchmarkView,
  LinkId,
  SetupStep,
  SetupView,
};

export const SETUP_STEP_ORDER: readonly SetupStep[] = [
  "caveat",
  "outputFolder",
  "benchmark",
];

export type SetupErrorCode = ErrorCode;

export type SetupCommandError = CommandError;

export interface SetupClient {
  getSetup(): Promise<SetupView>;
  completeSetupStep(step: SetupStep): Promise<SetupView>;
  runBenchmark(onStage: (stage: BenchmarkStage) => void): Promise<BenchmarkView>;
  cancelBenchmark(): Promise<void>;
  openLink(link: LinkId): Promise<void>;
  openCudaAgreement(index: number): Promise<void>;
  openCudaLicenses(): Promise<void>;
}

export function isSetupError(value: unknown): value is SetupCommandError {
  return (
    typeof value === "object" &&
    value !== null &&
    "code" in value &&
    typeof (value as { code: unknown }).code === "string" &&
    "message" in value &&
    typeof (value as { message: unknown }).message === "string" &&
    "detail" in value &&
    typeof (value as { detail: unknown }).detail === "string"
  );
}

export function toSetupError(
  caught: unknown,
  fallbackMessage: string,
): SetupCommandError {
  if (isSetupError(caught)) {
    if ((caught.code as string) === "no_nvidia_gpu") {
      return { ...caught, message: NO_NVIDIA_GPU_MESSAGE };
    }
    return caught;
  }
  return {
    code: "internal",
    message: fallbackMessage,
    detail: String(caught),
  };
}

export function firstIncompleteStep(completedSteps: readonly SetupStep[]): SetupStep | null {
  for (const step of SETUP_STEP_ORDER) {
    if (!completedSteps.includes(step)) {
      return step;
    }
  }
  return null;
}

export function isSetupComplete(setup: SetupView | null): boolean {
  return setup !== null && firstIncompleteStep(setup.completedSteps) === null;
}

/** Real Tauri adapter backed by the Specta-generated setup commands. */
export function createTauriSetupClient(): SetupClient {
  return {
    getSetup: () => commands.getSetup(),
    completeSetupStep: (step) => commands.completeSetupStep(step),
    runBenchmark: (onStage) => {
      const channel = new Channel<BenchmarkStage>();
      channel.onmessage = onStage;
      return commands.runBenchmark(channel);
    },
    cancelBenchmark: async () => {
      await commands.cancelBenchmark();
    },
    openLink: async (link) => {
      await commands.openLink(link);
    },
    openCudaAgreement: async (index) => {
      await commands.openCudaAgreement(index);
    },
    openCudaLicenses: async () => {
      await commands.openCudaLicenses();
    },
  };
}
