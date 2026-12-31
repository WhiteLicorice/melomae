// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type FormEvent,
} from "react";

import {
  SETUP_STEP_ORDER,
  toSetupError,
  type BenchmarkStage,
  type BenchmarkView,
  type LinkId,
  type SetupCommandError,
  type SetupStep,
  type SetupView,
} from "../bridge/setupClient";
import { hasExtraErrorDetail } from "../bridge/errors";
import { ErrorAlert } from "../components/ErrorAlert";
import {
  isOutputFolderView,
  outputFolderViewToError,
} from "../components/outputFolder";
import { restoreFocus, restoreFocusIfLost } from "../components/focus";
import { StatusChip } from "../components/StatusChip";
import type { OutputFormatView } from "../bindings";
import { isWindowsPlatform } from "../platform";
import { pickOutputFolder } from "./restore/triageModel";
import "./FirstRunScreen.css";

interface FirstRunScreenProps {
  initialStep: SetupStep;
  initialOutputFolder: string;
  initialOutputFormat?: OutputFormatView;
  initialBenchmark: BenchmarkView | null;
  completeStep: (step: SetupStep) => Promise<SetupView>;
  validateOutputFolder: (path: string) => Promise<unknown>;
  saveOutputFolder: (path: string) => Promise<void>;
  runBenchmark: (onStage: (stage: BenchmarkStage) => void) => Promise<BenchmarkView>;
  cancelBenchmark: () => Promise<void>;
  onOpenLink?: (link: LinkId) => Promise<void>;
  refreshError?: SetupCommandError | null;
  onRetryRefresh?: () => void;
  onFinished: () => void;
}

const STEP_LABELS: Record<SetupStep, string> = {
  caveat: "What it does",
  outputFolder: "Where to save",
  benchmark: "How fast",
};

const STAGE_LABELS: Record<BenchmarkStage, string> = {
  opening: "Opening model",
  cpu: "Testing CPU",
  gpu: "Testing GPU",
};

function folderBasename(raw: string): string {
  const trimmed = raw.trim().replace(/[\\/]+$/, "");
  if (trimmed.length === 0) {
    return "Output";
  }
  const parts = trimmed.split(/[\\/]/);
  const last = parts[parts.length - 1];
  return last && last.length > 0 ? last : "Output";
}

function SpectrumPicture() {
  return (
    <div className="setup-spectrum-box">
      <svg
        role="img"
        aria-label="Spectrum comparison showing Original frequencies ending early and Generated detail filling the upper range"
        viewBox="0 0 560 176"
        className="setup-spectrum-svg"
      >
        <defs>
          <pattern
            id="generated-hatch"
            width="8"
            height="8"
            patternUnits="userSpaceOnUse"
          >
            <path
              d="M-2,2 L2,-2 M0,8 L8,0 M6,10 L10,6"
              stroke="var(--color-warn)"
              strokeWidth="2"
            />
          </pattern>
        </defs>

        {/* Axis guide lines */}
        <line
          x1="72"
          y1="146"
          x2="540"
          y2="146"
          stroke="var(--color-control-edge)"
          strokeWidth="1"
        />
        <line
          x1="406"
          y1="16"
          x2="406"
          y2="146"
          stroke="var(--color-ink-muted)"
          strokeWidth="1"
          strokeDasharray="4 4"
        />

        {/* Before row */}
        <text
          x="60"
          y="50"
          textAnchor="end"
          fill="var(--color-ink)"
          fontSize="12"
          fontWeight="600"
        >
          Before
        </text>
        <rect
          x="72"
          y="22"
          width="334"
          height="46"
          fill="var(--color-cutoff)"
          opacity="0.88"
        />
        <rect
          x="406"
          y="22"
          width="134"
          height="46"
          fill="none"
          stroke="var(--color-control-edge)"
          strokeWidth="1.5"
          strokeDasharray="4 3"
        />

        {/* After row */}
        <text
          x="60"
          y="112"
          textAnchor="end"
          fill="var(--color-ink)"
          fontSize="12"
          fontWeight="600"
        >
          After
        </text>
        <rect
          x="72"
          y="84"
          width="334"
          height="46"
          fill="var(--color-cutoff)"
          opacity="0.88"
        />
        <rect
          x="406"
          y="84"
          width="134"
          height="46"
          fill="url(#generated-hatch)"
          stroke="var(--color-warn)"
          strokeWidth="1.5"
          strokeDasharray="4 3"
        />

        {/* Frequency ticks */}
        <text x="72" y="166" fill="var(--color-ink-muted)" fontSize="11">
          0 kHz
        </text>
        <text
          x="406"
          y="166"
          textAnchor="middle"
          fill="var(--color-ink-muted)"
          fontSize="11"
        >
          16 kHz
        </text>
        <text
          x="540"
          y="166"
          textAnchor="end"
          fill="var(--color-ink-muted)"
          fontSize="11"
        >
          22.05 kHz
        </text>
      </svg>
      <div className="setup-spectrum-legend">
        <span className="setup-legend-item">
          <span className="setup-swatch setup-swatch-original" aria-hidden="true" />
          Original
        </span>
        <span className="setup-legend-item">
          <span className="setup-swatch setup-swatch-generated" aria-hidden="true" />
          Generated
        </span>
      </div>
    </div>
  );
}

const BENCH_CANCELLED_KEY = "melomae:benchmark-cancelled:v1";

function readBenchCancelled(): boolean {
  try {
    return window.localStorage.getItem(BENCH_CANCELLED_KEY) === "1";
  } catch {
    return false;
  }
}

function writeBenchCancelled(cancelled: boolean): void {
  try {
    if (cancelled) {
      window.localStorage.setItem(BENCH_CANCELLED_KEY, "1");
    } else {
      window.localStorage.removeItem(BENCH_CANCELLED_KEY);
    }
  } catch {
    // Ignore storage failures in restricted test environments.
  }
}

export function FirstRunScreen({
  initialStep,
  initialOutputFolder,
  initialOutputFormat = "flac",
  initialBenchmark,
  completeStep,
  validateOutputFolder,
  saveOutputFolder,
  runBenchmark,
  cancelBenchmark,
  onOpenLink,
  refreshError = null,
  onRetryRefresh,
  onFinished,
}: FirstRunScreenProps) {
  const [step, setStep] = useState<SetupStep>(initialStep);
  const [announcement, setAnnouncement] = useState("");
  const [folderDraft, setFolderDraft] = useState(initialOutputFolder);
  const [folderInvalid, setFolderInvalid] = useState(false);
  const [stepError, setStepError] = useState<SetupCommandError | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const [pickingFolder, setPickingFolder] = useState(false);

  const [benchStage, setBenchStage] = useState<BenchmarkStage>("opening");
  const [benchRunning, setBenchRunning] = useState(false);
  const [benchCancelling, setBenchCancelling] = useState(false);
  const [benchResult, setBenchResult] = useState<BenchmarkView | null>(
    initialBenchmark,
  );
  const [benchError, setBenchError] = useState<SetupCommandError | null>(null);
  const [benchCancelled, setBenchCancelled] = useState<boolean>(
    () => initialBenchmark === null && readBenchCancelled(),
  );
  const [elapsedSeconds, setElapsedSeconds] = useState(0);

  const headingRef = useRef<HTMLHeadingElement | null>(null);
  const folderInputRef = useRef<HTMLInputElement | null>(null);
  const cancelBenchBtnRef = useRef<HTMLButtonElement | null>(null);
  const cancellingChipRef = useRef<HTMLDivElement | null>(null);
  const wasBenchCancellingRef = useRef(false);
  const retryBenchBtnRef = useRef<HTMLButtonElement | null>(null);
  const benchAlertRef = useRef<HTMLDivElement | null>(null);
  const benchResultHeadingRef = useRef<HTMLHeadingElement | null>(null);
  const hasTransitionedRef = useRef(false);
  const wasBenchRunningRef = useRef(false);
  const wasBenchBusyRef = useRef(false);
  const wasBenchResultOpenRef = useRef(false);
  const benchRunIdRef = useRef(0);
  const activeBenchRunIdRef = useRef<number | null>(null);
  const benchCancelRequestedRef = useRef(false);
  const benchAutoStartedRef = useRef(false);
  const pickerOpenRef = useRef(false);

  const stepIndex = SETUP_STEP_ORDER.indexOf(step);

  const goToStep = useCallback((next: SetupStep) => {
    hasTransitionedRef.current = true;
    setStepError(null);
    setFolderInvalid(false);
    setStep(next);
    const nextNum = SETUP_STEP_ORDER.indexOf(next) + 1;
    setAnnouncement(`Step ${nextNum} of 3: ${STEP_LABELS[next]}`);
  }, []);

  useEffect(() => {
    document.title = `${STEP_LABELS[step]} - Melomae`;
    if (hasTransitionedRef.current) {
      headingRef.current?.focus();
    }
  }, [step]);

  useEffect(() => {
    if (!benchRunning) {
      return;
    }
    const timer = window.setInterval(() => {
      setElapsedSeconds((prev) => prev + 1);
    }, 1000);
    return () => window.clearInterval(timer);
  }, [benchRunning]);

  const startBenchmarkRun = useCallback(() => {
    if (activeBenchRunIdRef.current !== null) {
      return;
    }
    benchAutoStartedRef.current = true;
    const runId = ++benchRunIdRef.current;
    activeBenchRunIdRef.current = runId;
    benchCancelRequestedRef.current = false;
    writeBenchCancelled(false);
    setBenchCancelled(false);
    setBenchCancelling(false);
    setBenchRunning(true);
    setBenchError(null);
    setBenchResult(null);
    setBenchStage("opening");
    setElapsedSeconds(0);
    const openingLabel = STAGE_LABELS.opening;
    setAnnouncement((prev) =>
      prev.startsWith("Step 3 of 3:") && !prev.includes(openingLabel)
        ? `${prev}. ${openingLabel}`
        : openingLabel,
    );

    runBenchmark((stage) => {
      if (
        activeBenchRunIdRef.current === runId &&
        !benchCancelRequestedRef.current
      ) {
        setBenchStage(stage);
        const label = STAGE_LABELS[stage];
        setAnnouncement((prev) =>
          prev === label || prev.endsWith(`. ${label}`) ? prev : label,
        );
      }
    })
      .then((result) => {
        if (activeBenchRunIdRef.current !== runId) {
          return;
        }
        activeBenchRunIdRef.current = null;
        benchCancelRequestedRef.current = false;
        setBenchCancelling(false);
        setBenchResult(result);
        setBenchRunning(false);
        writeBenchCancelled(false);
        setBenchCancelled(false);
        setAnnouncement("Result ready");
      })
      .catch((caught: unknown) => {
        if (activeBenchRunIdRef.current !== runId) {
          return;
        }
        activeBenchRunIdRef.current = null;
        benchCancelRequestedRef.current = false;
        const err = toSetupError(
          caught,
          "The speed test failed. Retry or continue.",
        );
        if (err.code === "cancelled") {
          writeBenchCancelled(true);
          setBenchCancelled(true);
          setBenchError(null);
          setAnnouncement("Cancelled");
        } else {
          setBenchError(err);
          setAnnouncement("");
        }
        setBenchCancelling(false);
        setBenchRunning(false);
      });
  }, [runBenchmark]);

  const handleCancelBenchmark = useCallback(() => {
    if (activeBenchRunIdRef.current === null || benchCancelRequestedRef.current) {
      return;
    }
    benchCancelRequestedRef.current = true;
    setBenchRunning(false);
    setBenchCancelling(true);
    setBenchError(null);
    setAnnouncement("Cancelling");
    void cancelBenchmark().catch(() => {});
  }, [cancelBenchmark]);

  useEffect(() => {
    if (step !== "benchmark") {
      benchAutoStartedRef.current = false;
      return;
    }
    if (
      benchRunning ||
      benchCancelling ||
      activeBenchRunIdRef.current !== null ||
      benchResult !== null ||
      benchError !== null ||
      benchCancelled ||
      benchAutoStartedRef.current
    ) {
      return;
    }
    benchAutoStartedRef.current = true;
    startBenchmarkRun();
  }, [
    step,
    benchRunning,
    benchCancelling,
    benchResult,
    benchError,
    benchCancelled,
    startBenchmarkRun,
  ]);

  const isBenchRunning = step === "benchmark" && benchRunning;
  const isBenchBusy = step === "benchmark" && (benchRunning || benchCancelling);
  const isBenchResultOpen =
    step === "benchmark" && !benchRunning && !benchCancelling && benchResult !== null;
  const benchIsSystemRuntime = benchError?.code === "system_runtime_missing";

  useEffect(() => {
    if (isBenchRunning && !wasBenchRunningRef.current) {
      restoreFocus(cancelBenchBtnRef.current);
    }
    wasBenchRunningRef.current = isBenchRunning;
  }, [isBenchRunning]);

  useEffect(() => {
    if (
      !isBenchBusy &&
      wasBenchBusyRef.current &&
      step === "benchmark" &&
      benchResult === null
    ) {
      const target =
        benchError?.code === "system_runtime_missing"
          ? benchAlertRef.current?.querySelector<HTMLButtonElement>("button") ??
            null
          : retryBenchBtnRef.current;
      restoreFocusIfLost(target);
    }
    wasBenchBusyRef.current = isBenchBusy;
  }, [isBenchBusy, step, benchResult, benchError]);

  useEffect(() => {
    if (isBenchResultOpen && !wasBenchResultOpenRef.current) {
      restoreFocus(benchResultHeadingRef.current);
    }
    wasBenchResultOpenRef.current = isBenchResultOpen;
  }, [isBenchResultOpen]);

  useLayoutEffect(() => {
    if (benchCancelling) {
      restoreFocusIfLost(cancellingChipRef.current);
    } else if (wasBenchCancellingRef.current) {
      restoreFocusIfLost(retryBenchBtnRef.current);
    }
    wasBenchCancellingRef.current = benchCancelling;
  }, [benchCancelling]);

  useEffect(() => {
    const activeRef = activeBenchRunIdRef;
    return () => {
      if (activeRef.current !== null) {
        void cancelBenchmark().catch(() => {});
      }
    };
  }, [cancelBenchmark]);

  const handleCaveatContinue = async () => {
    if (submitting) {
      return;
    }
    setSubmitting(true);
    setStepError(null);
    try {
      await completeStep("caveat");
      goToStep("outputFolder");
    } catch (caught: unknown) {
      setStepError(toSetupError(caught, "Melomae could not save setup progress. Try again."));
    } finally {
      setSubmitting(false);
    }
  };

  const handleBrowseFolder = async () => {
    if (submitting || pickerOpenRef.current) {
      return;
    }
    pickerOpenRef.current = true;
    setPickingFolder(true);
    try {
      const picked = await pickOutputFolder(folderDraft.trim() || null);
      if (picked !== null) {
        setFolderDraft(picked);
        setFolderInvalid(false);
        setStepError(null);
      }
    } catch (caught: unknown) {
      setStepError(
        toSetupError(
          caught,
          "Melomae could not open the folder picker. Try again.",
        ),
      );
    } finally {
      pickerOpenRef.current = false;
      setPickingFolder(false);
    }
  };

  const handleFolderContinue = async (event?: FormEvent<HTMLFormElement>) => {
    event?.preventDefault();
    if (submitting) {
      return;
    }
    const trimmed = folderDraft.trim();
    if (trimmed.length === 0) {
      setFolderInvalid(true);
      setStepError({
        code: "output_folder_invalid",
        message: "Choose an output folder to continue.",
        detail: "The output folder field is empty.",
      });
      folderInputRef.current?.focus();
      return;
    }
    setSubmitting(true);
    setFolderInvalid(false);
    setStepError(null);
    let failedInFolder = true;
    try {
      const check = await validateOutputFolder(trimmed);
      if (isOutputFolderView(check) && !check.ok) {
        throw outputFolderViewToError(check);
      }
      await saveOutputFolder(trimmed);
      failedInFolder = false;
      await completeStep("outputFolder");
      goToStep("benchmark");
    } catch (caught: unknown) {
      if (failedInFolder) {
        setFolderInvalid(true);
      }
      const err = toSetupError(
        caught,
        failedInFolder
          ? "Melomae cannot use this folder. Choose another folder."
          : "Melomae could not save setup progress. Try again.",
      );
      setStepError(err);
    } finally {
      setSubmitting(false);
    }
  };

  const handleBenchmarkContinue = async () => {
    if (submitting || benchRunning) {
      return;
    }
    setSubmitting(true);
    setStepError(null);
    try {
      await completeStep("benchmark");
      writeBenchCancelled(false);
      onFinished();
    } catch (caught: unknown) {
      setStepError(toSetupError(caught, "Melomae could not save setup progress. Try again."));
    } finally {
      setSubmitting(false);
    }
  };

  const outputLabel = folderBasename(folderDraft);
  const separator = isWindowsPlatform() ? "\\" : "/";
  const folderPlaceholder = isWindowsPlatform() ? "D:\\Music\\Output" : "/Music/Output";

  return (
    <div className="setup-frame">
      <a
        className="skip-link"
        href="#setup-content"
        onClick={(event) => {
          event.preventDefault();
          headingRef.current?.focus();
        }}
      >
        Skip to content
      </a>

      <div className="sr-only" role="status" aria-live="polite">
        {announcement}
      </div>

      <main id="setup-content" className="setup-container" tabIndex={-1}>
        <header className="setup-topbar">
          <span className="setup-brand">Melomae</span>
          <ol className="setup-steps" aria-label="Setup steps">
            {SETUP_STEP_ORDER.map((item, idx) => {
              const state =
                idx < stepIndex ? "done" : idx === stepIndex ? "current" : "pending";
              return (
                <li
                  key={item}
                  className="setup-step-item"
                  data-state={state}
                  aria-current={state === "current" ? "step" : undefined}
                >
                  <span className="setup-step-num" aria-hidden="true">
                    {state === "done" ? "✓" : idx + 1}
                  </span>
                  <span>{STEP_LABELS[item]}</span>
                </li>
              );
            })}
          </ol>
        </header>

        {refreshError !== null ? (
          <ErrorAlert error={refreshError} onRetry={onRetryRefresh} />
        ) : null}

        <section className="panel setup-card" aria-labelledby={`heading-setup-${step}`}>
          <h1
            ref={headingRef}
            id={`heading-setup-${step}`}
            className="screen-title"
            tabIndex={-1}
          >
            {STEP_LABELS[step]}
          </h1>

          {stepError !== null ? (
            <div className="panel error-banner" role="alert">
              <p className="body-text">{stepError.message}</p>
              {hasExtraErrorDetail(stepError) ? (
                <details className="disclosure">
                  <summary className="disclosure-summary">Details</summary>
                  <pre className="detail-pre mono">{stepError.detail}</pre>
                </details>
              ) : null}
            </div>
          ) : null}

          {step === "caveat" ? (
            <>
              <SpectrumPicture />
              <div className="setup-caveat-text">
                <p className="body-text">
                  Melomae generates plausible high frequencies from patterns in its training data.
                </p>
                <p className="body-text">
                  It does not restore lost original data, so the result is an approximation.
                </p>
              </div>
              <div className="setup-actions">
                <div className="setup-actions-right">
                  <button
                    type="button"
                    className="btn btn-primary"
                    aria-disabled={submitting ? "true" : undefined}
                    onClick={() => void handleCaveatContinue()}
                  >
                    Continue
                  </button>
                </div>
              </div>
            </>
          ) : null}

          {step === "outputFolder" ? (
            <form className="screen" onSubmit={(event) => void handleFolderContinue(event)}>
              <div className="setup-field-group">
                <label htmlFor="setup-output-folder" className="field-label">
                  Output folder
                </label>
                <div className="setup-folder-row">
                  <span
                    className="setup-input-wrap"
                    onClick={() => folderInputRef.current?.focus()}
                  >
                    <input
                      ref={folderInputRef}
                      id="setup-output-folder"
                      type="text"
                      className="field-input setup-folder-input mono"
                      value={folderDraft}
                      aria-invalid={folderInvalid ? true : undefined}
                      placeholder={folderPlaceholder}
                      onChange={(event) => {
                        setFolderDraft(event.target.value);
                        if (folderInvalid) {
                          setFolderInvalid(false);
                        }
                        if (stepError !== null) {
                          setStepError(null);
                        }
                      }}
                    />
                  </span>
                  <button
                    type="button"
                    className="btn"
                    disabled={submitting}
                    aria-disabled={pickingFolder ? "true" : undefined}
                    onClick={() => void handleBrowseFolder()}
                  >
                    Browse
                  </button>
                </div>
              </div>

              <div className="setup-tree">
                <div className="setup-tree-col">
                  <span className="label-text">Input</span>
                  <span className="setup-tree-path mono">{`Music${separator}Artist${separator}Song.mp3`}</span>
                </div>
                <span className="setup-tree-arrow" aria-hidden="true">
                  <svg
                    className="setup-tree-arrow-right"
                    width="20"
                    height="20"
                    viewBox="0 0 20 20"
                    fill="none"
                  >
                    <path
                      d="M4 10H16M16 10L11 5M16 10L11 15"
                      stroke="currentColor"
                      strokeWidth="1.5"
                      strokeLinecap="round"
                      strokeLinejoin="round"
                    />
                  </svg>
                  <svg
                    className="setup-tree-arrow-down"
                    width="20"
                    height="20"
                    viewBox="0 0 20 20"
                    fill="none"
                  >
                    <path
                      d="M10 4V16M10 16L5 11M10 16L15 11"
                      stroke="currentColor"
                      strokeWidth="1.5"
                      strokeLinecap="round"
                      strokeLinejoin="round"
                    />
                  </svg>
                </span>
                <div className="setup-tree-col">
                  <span className="label-text">Output</span>
                  <span className="setup-tree-path mono">{`${outputLabel}${separator}Artist${separator}Song.${initialOutputFormat}`}</span>
                </div>
              </div>

              <div className="setup-actions">
                <button
                  type="button"
                  className="btn"
                  disabled={submitting}
                  onClick={() => goToStep("caveat")}
                >
                  Back
                </button>
                <div className="setup-actions-right">
                  <button
                    type="submit"
                    className="btn btn-primary"
                    aria-disabled={submitting ? "true" : undefined}
                  >
                    Continue
                  </button>
                </div>
              </div>
            </form>
          ) : null}

          {step === "benchmark" ? (
            <>
              {benchRunning ? (
                <div className="setup-bench-running">
                  <div className="progress-row">
                    <div
                      role="progressbar"
                      aria-label="Speed test"
                      aria-valuemin={0}
                      aria-valuemax={100}
                      aria-valuetext={STAGE_LABELS[benchStage]}
                      className="progress-track"
                    >
                      <div className="progress-fill progress-fill-indeterminate" />
                    </div>
                    <span className="progress-stage">{STAGE_LABELS[benchStage]}</span>
                  </div>
                  <div className="setup-elapsed-row">
                    <span className="label-text">Elapsed</span>
                    <span className="setup-elapsed mono tabular">{elapsedSeconds} s</span>
                  </div>
                </div>
              ) : null}

              {benchCancelling ? (
                <div ref={cancellingChipRef} tabIndex={-1}>
                  <StatusChip tone="muted" shape="open-dot" label="Cancelling" />
                </div>
              ) : null}

              {!benchRunning && !benchCancelling && benchCancelled ? (
                <div>
                  <StatusChip tone="muted" label="Cancelled" />
                </div>
              ) : null}

              {!benchRunning && !benchCancelling && benchError !== null ? (
                benchIsSystemRuntime ? (
                  <div ref={benchAlertRef}>
                    <ErrorAlert
                      error={benchError}
                      onRetry={startBenchmarkRun}
                      onOpenLink={onOpenLink}
                    />
                  </div>
                ) : (
                  <div className="panel error-banner" role="alert">
                    <p className="body-text">{benchError.message}</p>
                    {hasExtraErrorDetail(benchError) ? (
                      <details className="disclosure">
                        <summary className="disclosure-summary">Details</summary>
                        <pre className="detail-pre mono">{benchError.detail}</pre>
                      </details>
                    ) : null}
                  </div>
                )
              ) : null}

              {!benchRunning && !benchCancelling && benchResult !== null ? (
                <div className="setup-bench-results">
                  <h2
                    ref={benchResultHeadingRef}
                    className="label-text setup-result-heading"
                    tabIndex={-1}
                  >
                    4-minute track
                  </h2>
                  <div className="setup-metric-grid">
                    {benchResult.cpuMinutes !== null ? (
                      <div className="setup-metric-tile">
                        <span className="label-text">CPU</span>
                        <span className="setup-metric-value tabular">
                          {benchResult.cpuMinutes.toFixed(1)} min
                        </span>
                      </div>
                    ) : null}
                    {benchResult.gpuMinutes !== null && benchResult.gpuMinutes !== undefined ? (
                      <div className="setup-metric-tile">
                        <span className="label-text">GPU</span>
                        <span className="setup-metric-value tabular">
                          {benchResult.gpuMinutes.toFixed(1)} min
                        </span>
                      </div>
                    ) : null}
                  </div>
                  {benchResult.gpuFailed ? (
                    <div>
                      <StatusChip tone="warn" label={benchResult.gpuFailed} />
                    </div>
                  ) : null}
                </div>
              ) : null}

              <div className="setup-actions">
                <button
                  type="button"
                  className="btn"
                  disabled={benchRunning || submitting}
                  onClick={() => goToStep("outputFolder")}
                >
                  Back
                </button>
                <div className="setup-actions-right">
                  {benchRunning ? (
                    <button
                      ref={cancelBenchBtnRef}
                      type="button"
                      className="btn"
                      onClick={handleCancelBenchmark}
                    >
                      Cancel
                    </button>
                  ) : null}
                  {!benchRunning &&
                  !benchCancelling &&
                  ((benchError !== null && !benchIsSystemRuntime) || benchCancelled) ? (
                    <button
                      ref={retryBenchBtnRef}
                      type="button"
                      className="btn"
                      disabled={submitting}
                      onClick={startBenchmarkRun}
                    >
                      Retry
                    </button>
                  ) : null}
                  <button
                    type="button"
                    className="btn btn-primary"
                    disabled={benchRunning || benchCancelling}
                    aria-disabled={submitting ? "true" : undefined}
                    onClick={() => void handleBenchmarkContinue()}
                  >
                    Continue
                  </button>
                </div>
              </div>
            </>
          ) : null}
        </section>
      </main>
    </div>
  );
}
