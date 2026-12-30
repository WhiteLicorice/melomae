import type { ErrorCode, ModelState } from "../bindings";

export type SetupStep = "caveat" | "outputFolder" | "benchmark";

export const SETUP_STEP_ORDER: readonly SetupStep[] = [
  "caveat",
  "outputFolder",
  "benchmark",
];

export type BenchmarkView = {
  cpuMinutes: number | null;
  gpuMinutes?: number | null;
  gpuFailed?: string | null;
  measuredAt: string;
};

export type BenchmarkStage = "opening" | "cpu" | "gpu";

export type SetupView = {
  completedSteps: SetupStep[];
  benchmark?: BenchmarkView | null;
};

export type LinkId =
  | "apolloSource"
  | "apolloModel"
  | "ccBySa4"
  | "melomaeSource"
  | "gpl3"
  | "thirdPartyNotices"
  | "modelNotice"
  | "licenseExceptions";

export type SetupErrorCode =
  | ErrorCode
  | "benchmark_failed"
  | "benchmark_running"
  | "link_unavailable";

export type SetupCommandError = {
  code: SetupErrorCode;
  message: string;
  detail: string;
};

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

const STORAGE_KEY = "melomae:mock-setup:v1";

function readStoredSetup(): SetupView {
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY);
    if (!raw) {
      return { completedSteps: [], benchmark: null };
    }
    const parsed = JSON.parse(raw) as Partial<SetupView>;
    const valid = Array.isArray(parsed.completedSteps)
      ? parsed.completedSteps.filter((step): step is SetupStep =>
          SETUP_STEP_ORDER.includes(step as SetupStep),
        )
      : [];
    const ordered = SETUP_STEP_ORDER.filter((step) => valid.includes(step));
    return {
      completedSteps: ordered,
      benchmark: parsed.benchmark ?? null,
    };
  } catch {
    return { completedSteps: [], benchmark: null };
  }
}

function writeStoredSetup(next: SetupView): void {
  try {
    window.localStorage.setItem(STORAGE_KEY, JSON.stringify(next));
  } catch {
    // Ignore storage failures in restricted test environments.
  }
}

export interface MockSetupOptions {
  /** Current model state supplier so the mock reports missing/wrong model accurately. */
  getModelState?: () => ModelState | null;
  /** Optional delay before rejecting the mock benchmark (ms). */
  benchmarkDelayMs?: number;
}

/**
 * Temporary mock adapter for lane BM's setup, benchmark, and link commands
 * defined in briefs/setup-contract.md. Replace with generated Specta commands
 * once lane BM lands.
 */
export function createMockSetupClient(options: MockSetupOptions = {}): SetupClient {
  let runningCancel: (() => void) | null = null;
  const delayMs = options.benchmarkDelayMs ?? 250;

  return {
    async getSetup(): Promise<SetupView> {
      return readStoredSetup();
    },

    async completeSetupStep(step: SetupStep): Promise<SetupView> {
      const current = readStoredSetup();
      const set = new Set<SetupStep>(current.completedSteps);
      set.add(step);
      const next: SetupView = {
        completedSteps: SETUP_STEP_ORDER.filter((item) => set.has(item)),
        benchmark: current.benchmark,
      };
      writeStoredSetup(next);
      return next;
    },

    runBenchmark(onStage: (stage: BenchmarkStage) => void): Promise<BenchmarkView> {
      if (runningCancel !== null) {
        return Promise.reject<BenchmarkView>({
          code: "benchmark_running",
          message: "A speed test is already running.",
          detail: "mock benchmark already active",
        });
      }

      return new Promise<BenchmarkView>((resolve, reject) => {
        onStage("opening");
        let settled = false;

        const finish = (fn: () => void) => {
          if (settled) {
            return;
          }
          settled = true;
          window.clearTimeout(timer);
          runningCancel = null;
          fn();
        };

        const timer = window.setTimeout(() => {
          const modelState = options.getModelState?.() ?? "missing";
          if (modelState === "missing") {
            finish(() =>
              reject({
                code: "model_missing",
                message: "The Apollo model file is missing. Put apollo.onnx in the models folder, then retry.",
                detail: "Mock setup client: model.state is missing (lane BM commands not yet merged).",
              } satisfies SetupCommandError),
            );
            return;
          }
          if (modelState === "wrong_hash") {
            finish(() =>
              reject({
                code: "benchmark_failed",
                message: "The Apollo model file does not match the expected checksum. Replace it, then retry.",
                detail: "Mock setup client: model.state is wrong_hash (lane BM commands not yet merged).",
              } satisfies SetupCommandError),
            );
            return;
          }
          finish(() =>
            reject({
              code: "benchmark_failed",
              message: "Speed measurement is not connected yet. Continue to finish setup.",
              detail: "Mock setup client: lane BM run_benchmark command not yet merged.",
            } satisfies SetupCommandError),
          );
        }, delayMs);

        runningCancel = () => {
          finish(() =>
            reject({
              code: "cancelled",
              message: "Speed test cancelled.",
              detail: "Cancelled by caller.",
            } satisfies SetupCommandError),
          );
        };
        void resolve;
      });
    },

    async cancelBenchmark(): Promise<void> {
      runningCancel?.();
    },

    async openLink(link: LinkId): Promise<void> {
      throw {
        code: "link_unavailable",
        message: "This link is not available yet.",
        detail: `Mock setup client: open_link("${link}") is waiting for lane BM.`,
      } satisfies SetupCommandError;
    },

    async openCudaAgreement(index: number): Promise<void> {
      throw {
        code: "link_unavailable",
        message: "This agreement link is not available yet.",
        detail: `Mock setup client: open_cuda_agreement(${index}) is waiting for lane BM.`,
      } satisfies SetupCommandError;
    },

    async openCudaLicenses(): Promise<void> {
      throw {
        code: "link_unavailable",
        message: "The licenses folder is not available yet.",
        detail: "Mock setup client: open_cuda_licenses() is waiting for lane BM.",
      } satisfies SetupCommandError;
    },
  };
}
