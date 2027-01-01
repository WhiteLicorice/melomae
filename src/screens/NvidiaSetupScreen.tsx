// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import { useEffect, useLayoutEffect, useRef, useState } from "react";

import type {
  CudaAck,
  CudaView,
  DeviceView,
  DownloadStageView,
  EnsureOutcomeView,
  Envelope,
  ErrorCode,
  UseCpuReasonView,
} from "../bindings";
import { useApp } from "../bridge/AppStateProvider";
import { hasRestartBlockingRun } from "../bridge/reducer";
import {
  isSetupError,
  toSetupError,
  type SetupCommandError,
} from "../bridge/setupClient";
import { ErrorAlert } from "../components/ErrorAlert";
import { restoreFocus, restoreFocusIfLost } from "../components/focus";
import { ProgressBar } from "../components/ProgressBar";
import {
  StatusChip,
  type StatusShape,
  type StatusTone,
} from "../components/StatusChip";
import "./NvidiaSetupScreen.css";

interface NvidiaSetupViewProps {
  cuda: CudaView;
  device?: DeviceView;
  latestEvent: Envelope | null;
  initialDismissedCancelKey?: string | null;
  anyRunRunning?: boolean;
  onSetConsent: (accepted: boolean) => Promise<CudaView>;
  onStartDownload: () => Promise<CudaAck>;
  onCancelDownload: () => Promise<void>;
  onOpenAgreement: (index: number) => Promise<void>;
  onOpenLicenses: () => Promise<void>;
  onRestartApp?: () => Promise<void>;
  onBack: () => void;
}

const STAGE_LABELS: Record<DownloadStageView, string> = {
  downloading: "Downloading",
  verifying: "Verifying",
  extracting: "Extracting",
};

const RESTART_BUSY_MESSAGES: Partial<Record<ErrorCode, string>> = {
  batch_already_running:
    "A batch is already running. Wait for it to finish or cancel it first.",
  scan_already_running:
    "A scan is already running. Wait for it to finish or cancel it first.",
  cuda_already_running:
    "The CUDA setup is already running. Wait for it to finish or cancel it first.",
  benchmark_running:
    "The speed test is already running. Wait for it to finish or cancel it first.",
  restart_running: "Melomae is restarting. Wait a moment.",
};

function restartFailure(caught: unknown): SetupCommandError {
  if (isSetupError(caught)) {
    const busy = RESTART_BUSY_MESSAGES[caught.code];
    return busy ? { ...caught, message: busy } : caught;
  }
  if (typeof caught === "object" && caught !== null && "code" in caught) {
    const code = (caught as { code: unknown }).code;
    if (typeof code === "string" && code in RESTART_BUSY_MESSAGES) {
      return {
        code: code as ErrorCode,
        message: RESTART_BUSY_MESSAGES[code as ErrorCode] ?? "",
        detail: "",
      };
    }
  }
  return {
    code: "internal",
    message: "Melomae could not restart. Close and open Melomae again.",
    detail: String(caught),
  };
}

const CPU_REASON_LABELS: Record<UseCpuReasonView, string> = {
  declined: "Terms declined",
  no_cuda_device: "No CUDA GPU found",
  driver_too_old: "GPU driver too old",
  unsupported_compute_capability: "GPU not supported",
};

function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) {
    return "0 B";
  }
  const units = ["B", "KB", "MB", "GB"];
  let value = bytes;
  let unitIndex = 0;
  while (value >= 1024 && unitIndex < units.length - 1) {
    value /= 1024;
    unitIndex++;
  }
  return unitIndex === 0
    ? `${Math.round(value)} ${units[unitIndex]}`
    : `${value.toFixed(1)} ${units[unitIndex]}`;
}

function cancelEventKey(event: Envelope | null): string | null {
  if (
    event !== null &&
    event.payload.kind === "failed" &&
    event.payload.error.code === "cancelled"
  ) {
    return `${event.attemptId}:${event.seq}`;
  }
  return null;
}

function cudaHeaderChip(
  cuda: CudaView,
  latestEvent: Envelope | null,
  finished: EnsureOutcomeView | null,
  noNvidiaGpu: boolean,
  cancelled: boolean,
): { label: string; tone: StatusTone; shape?: StatusShape } {
  if (noNvidiaGpu) {
    return { label: "No NVIDIA GPU", tone: "muted" };
  }
  if (latestEvent?.payload.kind === "cudaProgress") {
    return { label: STAGE_LABELS[latestEvent.payload.progress.stage], tone: "muted" };
  }
  if (finished !== null) {
    if (finished.kind === "ready") {
      return cuda.restartNeeded
        ? { label: "Restart needed", tone: "warn" }
        : { label: "Ready", tone: "ok" };
    }
    return { label: "Using CPU", tone: "warn" };
  }
  if (cuda.consent === "declined") {
    return { label: "Declined", tone: "muted" };
  }
  if (cancelled) {
    return { label: "Cancelled", tone: "muted", shape: "slashed-ring" };
  }
  if (cuda.installed) {
    return cuda.restartNeeded
      ? { label: "Restart needed", tone: "warn" }
      : { label: "Installed", tone: "ok" };
  }
  if (cuda.agreements.length === 0 && cuda.otherComponents.length === 0) {
    return { label: "Not available", tone: "muted" };
  }
  if (cuda.consent === "accepted") {
    return { label: "Accepted", tone: "ok" };
  }
  return { label: "Not set up", tone: "muted" };
}

interface GroupedAgreement {
  agreement: string;
  url: string;
  firstIndex: number;
  components: string[];
}

function groupAgreements(agreements: CudaView["agreements"]): GroupedAgreement[] {
  const groups: GroupedAgreement[] = [];
  const byKey = new Map<string, GroupedAgreement>();
  agreements.forEach((item, index) => {
    const key = `${item.agreement}\0${item.url}`;
    const existing = byKey.get(key);
    if (existing) {
      existing.components.push(item.component);
    } else {
      const next: GroupedAgreement = {
        agreement: item.agreement,
        url: item.url,
        firstIndex: index,
        components: [item.component],
      };
      byKey.set(key, next);
      groups.push(next);
    }
  });
  return groups;
}

export function NvidiaSetupView({
  cuda,
  device,
  latestEvent,
  initialDismissedCancelKey = null,
  anyRunRunning = false,
  onSetConsent,
  onStartDownload,
  onCancelDownload,
  onOpenAgreement,
  onOpenLicenses,
  onRestartApp,
  onBack,
}: NvidiaSetupViewProps) {
  const noNvidiaGpu = device !== undefined && !device.nvidiaGpu;
  const [busy, setBusy] = useState(false);
  const [cancelling, setCancelling] = useState(false);
  const [restarting, setRestarting] = useState(false);
  const [actionError, setActionError] = useState<SetupCommandError | null>(null);
  const [dismissedCancelKey, setDismissedCancelKey] = useState<string | null>(
    initialDismissedCancelKey,
  );
  const cancelBtnRef = useRef<HTMLButtonElement | null>(null);
  const cancellingChipRef = useRef<HTMLSpanElement | null>(null);
  const acceptBtnRef = useRef<HTMLButtonElement | null>(null);
  const restartBtnRef = useRef<HTMLButtonElement | null>(null);
  const resultHeadingRef = useRef<HTMLHeadingElement | null>(null);
  const wasProgressOpenRef = useRef(false);
  const wasResultOpenRef = useRef(false);
  const wasCancellingRef = useRef(false);
  const wasRestartNeededRef = useRef(cuda.restartNeeded);

  const progress =
    latestEvent?.payload.kind === "cudaProgress"
      ? latestEvent.payload.progress
      : null;
  const rawFinished =
    latestEvent?.payload.kind === "cudaFinished"
      ? latestEvent.payload.outcome
      : null;
  // An old finished event counts only while the stored view still
  // backs it. A ready result needs accepted consent and a present
  // install. A declined reason needs declined consent. The stored
  // view wins each contradiction.
  const finished =
    rawFinished !== null &&
    (rawFinished.kind === "ready"
      ? cuda.consent === "accepted" && cuda.installed
      : rawFinished.reason === "declined"
        ? cuda.consent === "declined"
        : true)
      ? rawFinished
      : null;
  const rawStreamError =
    latestEvent?.payload.kind === "failed" ? latestEvent.payload.error : null;
  const currentCancelKey = cancelEventKey(latestEvent);
  const streamError =
    rawStreamError !== null && rawStreamError.code !== "cancelled"
      ? rawStreamError
      : null;

  const isProgressOpen = progress !== null;
  const isResultOpen = progress === null && finished !== null;
  const isCancelled =
    currentCancelKey !== null &&
    currentCancelKey !== dismissedCancelKey &&
    !noNvidiaGpu &&
    progress === null &&
    finished === null &&
    cuda.consent !== "declined";

  useEffect(() => {
    if (isProgressOpen && !wasProgressOpenRef.current) {
      restoreFocus(cancelBtnRef.current);
    } else if (!isProgressOpen && wasProgressOpenRef.current && finished === null) {
      restoreFocus(acceptBtnRef.current);
    }
    wasProgressOpenRef.current = isProgressOpen;
  }, [isProgressOpen, finished]);

  useEffect(() => {
    if (isResultOpen && !wasResultOpenRef.current) {
      restoreFocus(resultHeadingRef.current);
    }
    wasResultOpenRef.current = isResultOpen;
  }, [isResultOpen]);

  useLayoutEffect(() => {
    if (cancelling) {
      restoreFocusIfLost(cancellingChipRef.current, "#heading-nvidia-setup");
    } else if (wasCancellingRef.current) {
      restoreFocusIfLost(cancelBtnRef.current, "#heading-nvidia-setup");
    }
    wasCancellingRef.current = cancelling;
  }, [cancelling]);

  useLayoutEffect(() => {
    if (wasRestartNeededRef.current && !cuda.restartNeeded) {
      restoreFocusIfLost(null, "#heading-nvidia-setup");
    }
    wasRestartNeededRef.current = cuda.restartNeeded;
  }, [cuda.restartNeeded]);

  const stageAnnouncement =
    progress !== null
      ? STAGE_LABELS[progress.stage]
      : finished !== null
        ? finished.kind === "ready"
          ? cuda.restartNeeded
            ? "Restart needed"
            : "Ready"
          : "Using CPU"
        : isCancelled
          ? "Cancelled"
          : "";

  const chip = cudaHeaderChip(
    cuda,
    latestEvent,
    finished,
    noNvidiaGpu,
    isCancelled,
  );
  const hasByteProgress = progress !== null && progress.stage === "downloading";
  const progressPercent =
    hasByteProgress && progress.bytesTotal > 0
      ? Math.round((progress.bytesDone / progress.bytesTotal) * 100)
      : null;

  const dismissCurrentCancel = () => {
    if (currentCancelKey !== null) {
      setDismissedCancelKey(currentCancelKey);
    }
  };

  const handleAccept = async () => {
    if (busy || noNvidiaGpu || cuda.installed || cuda.agreements.length === 0) {
      return;
    }
    setBusy(true);
    setCancelling(false);
    dismissCurrentCancel();
    setActionError(null);
    try {
      await onSetConsent(true);
      await onStartDownload();
    } catch (caught: unknown) {
      setActionError(
        toSetupError(caught, "Melomae could not start the GPU download. Try again."),
      );
    } finally {
      setBusy(false);
    }
  };

  const handleDecline = async () => {
    if (busy) {
      return;
    }
    setBusy(true);
    dismissCurrentCancel();
    setActionError(null);
    try {
      await onSetConsent(false);
    } catch (caught: unknown) {
      setActionError(
        toSetupError(caught, "Melomae could not save your choice. Try again."),
      );
    } finally {
      setBusy(false);
    }
  };

  const handleCancel = async () => {
    if (cancelling) {
      return;
    }
    setCancelling(true);
    setActionError(null);
    try {
      await onCancelDownload();
    } catch (caught: unknown) {
      setCancelling(false);
      setActionError(
        toSetupError(caught, "Melomae could not cancel the download. Try again."),
      );
    }
  };

  const handleOpenAgreement = async (index: number) => {
    setActionError(null);
    try {
      await onOpenAgreement(index);
    } catch (caught: unknown) {
      setActionError(
        toSetupError(
          caught,
          "Melomae could not open that agreement. Check that a browser is installed, and try again.",
        ),
      );
    }
  };

  const handleOpenLicenses = async () => {
    setActionError(null);
    try {
      await onOpenLicenses();
    } catch (caught: unknown) {
      setActionError(
        toSetupError(
          caught,
          "Melomae could not open the licenses folder. Install the GPU libraries again, or reinstall Melomae.",
        ),
      );
    }
  };

  const handleRestart = async () => {
    if (restarting || anyRunRunning || !onRestartApp) {
      return;
    }
    setRestarting(true);
    setActionError(null);
    try {
      await onRestartApp();
    } catch (caught: unknown) {
      setActionError(restartFailure(caught));
    } finally {
      setRestarting(false);
      restoreFocusIfLost(restartBtnRef.current, "#heading-nvidia-setup");
    }
  };

  const visibleActionError =
    actionError !== null && actionError.code !== "cancelled"
      ? actionError
      : null;
  const activeError = visibleActionError ?? streamError;
  const sizeParts: string[] = [];
  if (
    !cuda.installed &&
    typeof cuda.downloadBytes === "number" &&
    Number.isFinite(cuda.downloadBytes) &&
    cuda.downloadBytes > 0
  ) {
    sizeParts.push(`Download ${formatBytes(cuda.downloadBytes)}`);
  }
  if (
    typeof cuda.freeDiskBytes === "number" &&
    Number.isFinite(cuda.freeDiskBytes) &&
    cuda.freeDiskBytes >= 0
  ) {
    sizeParts.push(`Free ${formatBytes(cuda.freeDiskBytes)}`);
  }

  return (
    <section className="screen" aria-labelledby="heading-nvidia-setup">
      <div className="sr-only" role="status" aria-live="polite">
        {stageAnnouncement}
      </div>

      <div className="back-row">
        <button type="button" className="link-btn" onClick={onBack}>
          Back to Settings
        </button>
      </div>

      <header className="screen-header">
        <h1 id="heading-nvidia-setup" className="screen-title" tabIndex={-1}>
          NVIDIA GPU setup
        </h1>
        <div className="screen-header-status">
          <StatusChip tone={chip.tone} shape={chip.shape} label={chip.label} />
        </div>
      </header>

      {activeError !== null ? <ErrorAlert error={activeError} /> : null}

      <section className="panel" aria-labelledby="sec-nvidia-agreements">
        <h2 id="sec-nvidia-agreements" className="section-title">
          Agreements
        </h2>
        {cuda.agreements.length > 0 ? (
          <p className="body-text">
            Melomae downloads these files from NVIDIA and Microsoft. Accepting agrees to each linked license.
          </p>
        ) : null}
        {cuda.agreements.length === 0 && cuda.otherComponents.length === 0 ? (
          <p className="muted-text">Not available on this system.</p>
        ) : null}
        {cuda.agreements.length > 0 || cuda.otherComponents.length > 0 ? (
          <div className="nvidia-agreement-list">
            {groupAgreements(cuda.agreements).map((group) => (
              <div
                key={`${group.agreement}-${group.firstIndex}`}
                className="nvidia-agreement-row"
              >
                <div className="nvidia-agreement-meta">
                  <span className="field-label">{group.agreement}</span>
                  <span className="muted-text">
                    {group.components.join(", ")}
                  </span>
                </div>
                <button
                  type="button"
                  className="link-btn"
                  onClick={() => void handleOpenAgreement(group.firstIndex)}
                >
                  View agreement
                </button>
              </div>
            ))}
            {cuda.otherComponents.map((component) => {
              const title = [component.name, component.version]
                .filter((part) => part.length > 0)
                .join(" ");
              const line =
                component.license.length > 0
                  ? `${title} (${component.license})`
                  : title;
              return (
                <div
                  key={`${component.name}-${component.version}`}
                  className="nvidia-other-component-row"
                >
                  <span className="muted-text">{line}</span>
                </div>
              );
            })}
          </div>
        ) : null}
      </section>

      {progress !== null ? (
        <section className="panel" aria-labelledby="sec-nvidia-progress">
          <h2 id="sec-nvidia-progress" className="section-title">
            {STAGE_LABELS[progress.stage]}
          </h2>
          <ProgressBar
            value={progressPercent}
            label="GPU library download"
            stage={STAGE_LABELS[progress.stage]}
          />
          <div className="nvidia-download-meta">
            <span className="muted-text tabular">
              {`Archive ${progress.archiveIndex} of ${progress.archiveCount}`}
            </span>
            {hasByteProgress ? (
              <span className="muted-text mono tabular">
                {`${formatBytes(progress.bytesDone)} / ${formatBytes(progress.bytesTotal)}`}
              </span>
            ) : null}
          </div>
          <div className="nvidia-actions">
            {cancelling ? (
              <span ref={cancellingChipRef} tabIndex={-1}>
                <StatusChip tone="muted" shape="open-dot" label="Cancelling" />
              </span>
            ) : (
              <button
                ref={cancelBtnRef}
                type="button"
                className="btn"
                onClick={() => void handleCancel()}
              >
                Cancel
              </button>
            )}
          </div>
        </section>
      ) : null}

      {progress === null && finished !== null ? (
        <section className="panel" aria-labelledby="sec-nvidia-result">
          <h2
            ref={resultHeadingRef}
            id="sec-nvidia-result"
            className="section-title"
            tabIndex={-1}
          >
            Result
          </h2>
          <div className="nvidia-end-row">
            {finished.kind === "ready" ? (
              <>
                <StatusChip
                  tone={cuda.restartNeeded ? "warn" : "ok"}
                  label={cuda.restartNeeded ? "Restart needed" : "Ready"}
                />
                <div className="nvidia-end-actions">
                  {cuda.restartNeeded ? (
                    <button
                      ref={restartBtnRef}
                      type="button"
                      className="btn btn-primary"
                      aria-disabled={anyRunRunning || restarting ? "true" : undefined}
                      onClick={() => void handleRestart()}
                    >
                      Restart Melomae
                    </button>
                  ) : null}
                  <button
                    type="button"
                    className="btn"
                    onClick={() => void handleOpenLicenses()}
                  >
                    Open licenses folder
                  </button>
                </div>
              </>
            ) : (
              <>
                <StatusChip tone="warn" label="Using CPU" />
                {finished.reason ? (
                  <span className="body-text">
                    {CPU_REASON_LABELS[finished.reason]}
                  </span>
                ) : null}
              </>
            )}
          </div>
        </section>
      ) : null}

      {progress === null && finished === null && cuda.installed ? (
        <section
          className="panel"
          aria-labelledby={cuda.restartNeeded ? "sec-nvidia-result" : "sec-nvidia-installed"}
        >
          {cuda.restartNeeded ? (
            <>
              <h2 id="sec-nvidia-result" className="section-title">
                Result
              </h2>
              <div className="nvidia-end-row">
                <StatusChip tone="warn" label="Restart needed" />
                <div className="nvidia-end-actions">
                  <button
                    ref={restartBtnRef}
                    type="button"
                    className="btn btn-primary"
                    aria-disabled={anyRunRunning || restarting ? "true" : undefined}
                    onClick={() => void handleRestart()}
                  >
                    Restart Melomae
                  </button>
                  <button
                    type="button"
                    className="btn"
                    onClick={() => void handleOpenLicenses()}
                  >
                    Open licenses folder
                  </button>
                </div>
              </div>
            </>
          ) : (
            <div className="nvidia-end-row">
              <h2 id="sec-nvidia-installed" className="section-title">
                Installed licenses
              </h2>
              <button
                type="button"
                className="btn"
                onClick={() => void handleOpenLicenses()}
              >
                Open licenses folder
              </button>
            </div>
          )}
        </section>
      ) : null}

      {progress === null && !noNvidiaGpu && cuda.agreements.length > 0 ? (
        <div className="nvidia-actions">
          <button
            ref={acceptBtnRef}
            type="button"
            className="btn"
            disabled={cuda.installed}
            aria-disabled={busy ? "true" : undefined}
            onClick={() => void handleAccept()}
          >
            Accept and download
          </button>
          <button
            type="button"
            className="btn"
            aria-disabled={busy ? "true" : undefined}
            onClick={() => void handleDecline()}
          >
            Use CPU
          </button>
          {sizeParts.length > 0 ? (
            <div className="nvidia-size-meta">
              {sizeParts.map((part) => (
                <span key={part} className="muted-text mono tabular">
                  {part}
                </span>
              ))}
            </div>
          ) : null}
        </div>
      ) : null}
    </section>
  );
}

export function NvidiaSetupScreen() {
  const {
    appState,
    bridge,
    setCudaConsent,
    startCudaDownload,
    cancelCudaDownload,
    openCudaAgreement,
    openCudaLicenses,
    restartApp,
    navigate,
  } = useApp();

  const latestEvent = bridge.streams["cuda"]?.latest ?? null;
  const [initialDismissedCancelKey] = useState<string | null>(() =>
    cancelEventKey(latestEvent),
  );

  if (appState === null) {
    return (
      <section className="screen" aria-labelledby="heading-nvidia-setup">
        <header className="screen-header">
          <h1 id="heading-nvidia-setup" className="screen-title" tabIndex={-1}>
            NVIDIA GPU setup
          </h1>
        </header>
        <p className="body-text">Loading</p>
      </section>
    );
  }

  return (
    <NvidiaSetupView
      cuda={appState.cuda}
      device={appState.device}
      latestEvent={latestEvent}
      initialDismissedCancelKey={initialDismissedCancelKey}
      anyRunRunning={hasRestartBlockingRun(appState.running)}
      onSetConsent={setCudaConsent}
      onStartDownload={startCudaDownload}
      onCancelDownload={cancelCudaDownload}
      onOpenAgreement={openCudaAgreement}
      onOpenLicenses={openCudaLicenses}
      onRestartApp={restartApp}
      onBack={() => navigate("settings")}
    />
  );
}
