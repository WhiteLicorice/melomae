import {
  useEffect,
  useRef,
  useState,
  type CSSProperties,
  type ChangeEvent,
  type KeyboardEvent as ReactKeyboardEvent,
} from "react";

import type {
  CommandError,
  CompareLoadStage,
  CompareStateView,
  CompareVersion,
} from "../bindings";
import { useApp } from "../bridge/AppStateProvider";
import { ErrorAlert } from "../components/ErrorAlert";
import { HelpTip } from "../components/HelpTip";
import { ProgressBar } from "../components/ProgressBar";
import {
  SegmentedControl,
  type SegmentedOption,
} from "../components/SegmentedControl";
import { StatusChip } from "../components/StatusChip";
import {
  EQUAL_LOUDNESS_LABEL,
  GENERATED_DETAIL_HELP,
  LOADING_DELAY_MS,
  LOAD_STAGE_LABELS,
  LOAD_STAGE_PERCENT,
  SEEK_STEP_MS,
  SEEK_THROTTLE_MS,
  VOLUME_MATCHING_HELP,
  canRetryCompareError,
  formatCompareDate,
  formatSliderValueText,
  formatTimeMs,
  formatVolumeOffset,
  type CompareMeta,
  type CompareOrigin,
  type CompareStatus,
} from "./compare/compareModel";
import "./CompareScreen.css";

const VERSION_OPTIONS: ReadonlyArray<SegmentedOption<CompareVersion>> = [
  { value: "a", label: "Source" },
  { value: "b", label: "Restored" },
];

export interface CompareScreenViewProps {
  origin: CompareOrigin;
  meta: CompareMeta | null;
  status: CompareStatus;
  stage: CompareLoadStage | null;
  state: CompareStateView | null;
  error: CommandError | null;
  commandError: CommandError | null;
  canRetry: boolean;
  onBack: () => void;
  onRetry: () => void;
  onPlay: () => void;
  onPause: () => void;
  onSeekTo: (positionMs: number) => void;
  onSeekBy: (deltaMs: number) => void;
  onSelectVersion: (version: CompareVersion) => void;
  onSetVolumeMatching: (on: boolean) => void;
}

function CompareLoadingPanel({ stage }: { stage: CompareLoadStage | null }) {
  const [elapsed, setElapsed] = useState(false);

  useEffect(() => {
    const timer = window.setTimeout(() => {
      setElapsed(true);
    }, LOADING_DELAY_MS);
    return () => window.clearTimeout(timer);
  }, []);

  if (!elapsed) {
    return <div className="compare-loading-hold" aria-busy="true" />;
  }

  const stageLabel = stage ? LOAD_STAGE_LABELS[stage] : "Checking files";
  const stagePercent = stage ? LOAD_STAGE_PERCENT[stage] : null;

  return (
    <section className="panel compare-loading" aria-busy="true" aria-label="Preparing compare">
      <div className="compare-loading-header">
        <span className="label-text compare-loading-stage">{stageLabel}</span>
      </div>
      <ProgressBar
        value={stagePercent}
        stage={stageLabel}
        showStageText={stagePercent === null}
        label="Preparing compare"
      />
    </section>
  );
}

function isEditableElement(target: HTMLElement | null): boolean {
  if (!target) {
    return false;
  }
  const tag = target.tagName;
  if (tag === "TEXTAREA" || tag === "SELECT") {
    return true;
  }
  if (tag === "INPUT") {
    const type = (target as HTMLInputElement).type;
    return type !== "range" && type !== "checkbox" && type !== "radio" && type !== "button";
  }
  return target.isContentEditable;
}

function isSpaceNativeControl(target: HTMLElement | null): boolean {
  if (!target) {
    return false;
  }
  const radio = target.closest('[role="radio"]');
  if (radio) {
    return radio.getAttribute("aria-checked") !== "true";
  }
  return Boolean(
    target.closest(
      'button, a[href], summary, [role="button"], [role="switch"], [role="checkbox"], input[type="checkbox"], input[type="radio"]',
    ),
  );
}

function isSliderElement(target: HTMLElement | null): boolean {
  if (!target) {
    return false;
  }
  return Boolean(target.closest('[role="slider"], input[type="range"]'));
}

export function CompareScreenView({
  origin,
  meta,
  status,
  stage,
  state,
  error,
  commandError,
  canRetry,
  onBack,
  onRetry,
  onPlay,
  onPause,
  onSeekTo,
  onSeekBy,
  onSelectVersion,
  onSetVolumeMatching,
}: CompareScreenViewProps) {
  const [dragMs, setDragMs] = useState<number | null>(null);
  const [liveStatus, setLiveStatus] = useState("");
  const [prevTrack, setPrevTrack] = useState<{
    status: CompareStatus;
    stage: CompareLoadStage | null;
  }>({ status, stage });
  if (prevTrack.status !== status || prevTrack.stage !== stage) {
    const wasLoading = prevTrack.status === "loading";
    setPrevTrack({ status, stage });
    if (status === "loading") {
      setLiveStatus(stage ? LOAD_STAGE_LABELS[stage] : "Checking files");
    } else if (wasLoading) {
      if (status === "ready") {
        setLiveStatus("Compare ready.");
      } else if (status === "failed") {
        setLiveStatus("Compare failed.");
      } else if (status === "replaced") {
        setLiveStatus("Another compare replaced this one.");
      } else {
        setLiveStatus("");
      }
    }
  }
  const isDraggingRef = useRef(false);
  const dragValueRef = useRef<number | null>(null);
  const pendingSeekMsRef = useRef<number | null>(null);
  const lastSeekSentAtRef = useRef(0);
  const seekTimerRef = useRef<number | null>(null);

  const actionsRef = useRef({
    status,
    state,
    onPlay,
    onPause,
    onSeekBy,
    onSelectVersion,
  });

  useEffect(() => {
    actionsRef.current = {
      status,
      state,
      onPlay,
      onPause,
      onSeekBy,
      onSelectVersion,
    };
  }, [status, state, onPlay, onPause, onSeekBy, onSelectVersion]);

  useEffect(() => {
    return () => {
      if (seekTimerRef.current !== null) {
        window.clearTimeout(seekTimerRef.current);
        seekTimerRef.current = null;
      }
    };
  }, []);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (
        event.defaultPrevented ||
        event.repeat ||
        event.ctrlKey ||
        event.metaKey ||
        event.altKey
      ) {
        return;
      }
      const { status: currentStatus, state: currentState } = actionsRef.current;
      if (currentStatus !== "ready" || currentState === null) {
        return;
      }
      if (document.querySelector("dialog[open]") !== null) {
        return;
      }
      const target = event.target instanceof HTMLElement ? event.target : null;
      if (isEditableElement(target)) {
        return;
      }

      if (event.code === "Space" || event.key === " ") {
        if (isSpaceNativeControl(target)) {
          return;
        }
        event.preventDefault();
        if (currentState.playing) {
          actionsRef.current.onPause();
        } else {
          actionsRef.current.onPlay();
        }
        return;
      }

      if (event.key === "ArrowLeft" || event.key === "ArrowRight") {
        if (isSliderElement(target) || target?.closest('[role="radiogroup"]')) {
          return;
        }
        event.preventDefault();
        actionsRef.current.onSeekBy(
          event.key === "ArrowRight" ? SEEK_STEP_MS : -SEEK_STEP_MS,
        );
        return;
      }

      const key = event.key.toLowerCase();
      if (key === "a") {
        event.preventDefault();
        actionsRef.current.onSelectVersion("a");
      } else if (key === "b") {
        event.preventDefault();
        actionsRef.current.onSelectVersion("b");
      }
    };

    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  const clearSeekTimer = () => {
    if (seekTimerRef.current !== null) {
      window.clearTimeout(seekTimerRef.current);
      seekTimerRef.current = null;
    }
  };

  const handleSliderPointerDown = () => {
    isDraggingRef.current = true;
    dragValueRef.current = state?.positionMs ?? 0;
  };

  const handleSliderChange = (event: ChangeEvent<HTMLInputElement>) => {
    const nextMs = Number(event.target.value);
    if (!Number.isFinite(nextMs)) {
      return;
    }
    if (!isDraggingRef.current) {
      onSeekTo(nextMs);
      return;
    }

    dragValueRef.current = nextMs;
    setDragMs(nextMs);

    const now = Date.now();
    const elapsed = now - lastSeekSentAtRef.current;
    if (elapsed >= SEEK_THROTTLE_MS && seekTimerRef.current === null) {
      lastSeekSentAtRef.current = now;
      pendingSeekMsRef.current = null;
      onSeekTo(nextMs);
      return;
    }

    pendingSeekMsRef.current = nextMs;
    if (seekTimerRef.current === null) {
      const waitMs = Math.max(0, SEEK_THROTTLE_MS - elapsed);
      seekTimerRef.current = window.setTimeout(() => {
        seekTimerRef.current = null;
        const pending = pendingSeekMsRef.current;
        if (pending !== null) {
          pendingSeekMsRef.current = null;
          lastSeekSentAtRef.current = Date.now();
          onSeekTo(pending);
        }
      }, waitMs);
    }
  };

  const finishDrag = () => {
    if (!isDraggingRef.current) {
      return;
    }
    isDraggingRef.current = false;
    clearSeekTimer();
    const finalMs = pendingSeekMsRef.current ?? dragValueRef.current;
    pendingSeekMsRef.current = null;
    dragValueRef.current = null;
    setDragMs(null);
    if (finalMs !== null && Number.isFinite(finalMs)) {
      lastSeekSentAtRef.current = Date.now();
      onSeekTo(finalMs);
    }
  };

  const handleSliderKeyDown = (event: ReactKeyboardEvent<HTMLInputElement>) => {
    if (!state) {
      return;
    }
    if (event.key === "ArrowLeft" || event.key === "ArrowDown") {
      event.preventDefault();
      event.stopPropagation();
      if (event.repeat) {
        return;
      }
      onSeekBy(-SEEK_STEP_MS);
    } else if (event.key === "ArrowRight" || event.key === "ArrowUp") {
      event.preventDefault();
      event.stopPropagation();
      if (event.repeat) {
        return;
      }
      onSeekBy(SEEK_STEP_MS);
    } else if (event.key === "Home") {
      event.preventDefault();
      event.stopPropagation();
      if (event.repeat) {
        return;
      }
      onSeekTo(0);
    } else if (event.key === "End") {
      event.preventDefault();
      event.stopPropagation();
      if (event.repeat) {
        return;
      }
      onSeekTo(state.lengthMs);
    }
  };

  const backLabel = origin === "history" ? "Back to History" : "Back to Queue";
  const songTitle = meta?.fileName || "Compare";
  const dateLabel = meta ? formatCompareDate(meta.recordedAt) : null;
  const metaItems = [meta?.outputFormat, meta?.device, dateLabel].filter(
    (item): item is string => Boolean(item),
  );
  const hasPaths = Boolean(meta?.inputPath || meta?.outputPath);

  const displayPositionMs =
    state !== null ? (dragMs ?? Math.min(state.positionMs, state.lengthMs)) : 0;
  const sliderMaxMs = state !== null ? Math.max(0, state.lengthMs) : 0;
  const progressPct =
    sliderMaxMs > 0
      ? Math.min(100, Math.max(0, (displayPositionMs / sliderMaxMs) * 100))
      : 0;
  const offsetText = state !== null ? formatVolumeOffset(state) : null;

  const deviceUnavailable = state?.device.state === "unavailable";
  const deviceLost = state?.device.state === "error";
  const showDeviceBanner = deviceUnavailable || deviceLost;

  return (
    <section className="screen compare-screen" aria-labelledby="heading-compare">
      <div className="back-row">
        <button type="button" className="link-btn" onClick={onBack}>
          {backLabel}
        </button>
      </div>

      <header className="compare-header">
        <div className="compare-header-top">
          <h1
            id="heading-compare"
            className="screen-title compare-title"
            tabIndex={-1}
            title={songTitle}
          >
            {songTitle}
          </h1>
          {metaItems.length > 0 ? (
            <div className="compare-meta" aria-label="File details">
              {metaItems.map((item) => (
                <span key={item} className="compare-meta-item tabular">
                  {item}
                </span>
              ))}
            </div>
          ) : null}
        </div>

        {hasPaths ? (
          <details className="disclosure compare-paths">
            <summary className="disclosure-summary">Paths</summary>
            <div className="compare-paths-body">
              {meta?.inputPath ? (
                <div className="compare-path-entry">
                  <span className="label-text">Source</span>
                  <pre className="detail-pre mono">{meta.inputPath}</pre>
                </div>
              ) : null}
              {meta?.outputPath ? (
                <div className="compare-path-entry">
                  <span className="label-text">Restored</span>
                  <pre className="detail-pre mono">{meta.outputPath}</pre>
                </div>
              ) : null}
            </div>
          </details>
        ) : null}
      </header>

      {status === "loading" ? (
        <CompareLoadingPanel stage={stage} />
      ) : null}

      <div className="sr-only" role="status" aria-live="polite" aria-atomic="true">
        {liveStatus}
      </div>

      {status === "failed" && error !== null ? (
        <ErrorAlert
          error={error}
          onRetry={canRetry ? onRetry : undefined}
        />
      ) : null}

      {status === "replaced" ? (
        <section className="panel compare-status-panel" role="status" aria-live="polite">
          <p className="body-text">Another compare replaced this one.</p>
          <div className="error-actions">
            {canRetry ? (
              <button type="button" className="btn btn-primary" onClick={onRetry}>
                Reopen
              </button>
            ) : null}
            <button type="button" className="btn" onClick={onBack}>
              {backLabel}
            </button>
          </div>
        </section>
      ) : null}

      {(status === "empty" || status === "idle") && state === null ? (
        <section className="panel compare-status-panel">
          <p className="body-text">No compare is open.</p>
          <div className="error-actions">
            <button type="button" className="btn btn-primary" onClick={onBack}>
              {backLabel}
            </button>
          </div>
        </section>
      ) : null}

      {status === "ready" && state !== null ? (
        <>
          {showDeviceBanner ? (
            <div
              className={deviceLost ? "panel error-banner compare-device-banner" : "panel warn-banner compare-device-banner"}
            >
              <div className="compare-device-row">
                <StatusChip
                  tone={deviceLost ? "danger" : "warn"}
                  shape={deviceLost ? "cross" : "triangle"}
                  label={deviceLost ? "Sound device lost" : "No sound device"}
                />
                <button type="button" className="btn btn-primary" onClick={onPlay}>
                  Try again
                </button>
              </div>
              <p className="body-text" role="alert">
                {commandError?.message ??
                  (deviceLost
                    ? "The sound device stopped. Connect a speaker or headphones and try again."
                    : "No output sound device is available. Connect a speaker or headphones and try again.")}
              </p>
            </div>
          ) : commandError !== null ? (
            <ErrorAlert error={commandError} />
          ) : null}

          <section className="panel compare-player" aria-label="Compare player">
            <div className="compare-switch-group">
              <SegmentedControl
                id="compare-version-switch"
                ariaLabel="Version"
                ariaDescribedBy="compare-generated-label"
                options={VERSION_OPTIONS}
                value={state.version}
                onChange={onSelectVersion}
              />
              <div className="compare-side-labels">
                <div className="compare-side-slot compare-side-source" aria-hidden="true" />
                <div className="compare-side-slot compare-side-restored">
                  <span id="compare-generated-label" className="label-with-tip compare-generated-tag">
                    <span className="label-text">Generated detail</span>
                    <HelpTip
                      id="tip-compare-generated-detail"
                      label="Generated detail"
                      text={GENERATED_DETAIL_HELP}
                    />
                  </span>
                </div>
              </div>
            </div>

            <div className="compare-transport">
              <button
                type="button"
                className="btn btn-primary compare-play-btn"
                onClick={state.playing ? onPause : onPlay}
              >
                {state.playing ? "Pause" : "Play"}
              </button>

              <div className="compare-timeline">
                <span className="compare-time tabular" aria-hidden="true">
                  {formatTimeMs(displayPositionMs)}
                </span>
                <input
                  id="compare-position-slider"
                  type="range"
                  role="slider"
                  className="compare-slider"
                  style={{ "--compare-progress": `${progressPct}%` } as CSSProperties}
                  aria-label="Position"
                  min={0}
                  max={sliderMaxMs}
                  step={100}
                  value={Math.min(displayPositionMs, sliderMaxMs)}
                  aria-valuemin={0}
                  aria-valuemax={sliderMaxMs}
                  aria-valuenow={Math.round(displayPositionMs)}
                  aria-valuetext={formatSliderValueText(displayPositionMs, sliderMaxMs)}
                  disabled={sliderMaxMs <= 0}
                  onPointerDown={handleSliderPointerDown}
                  onMouseDown={handleSliderPointerDown}
                  onTouchStart={handleSliderPointerDown}
                  onChange={handleSliderChange}
                  onPointerUp={finishDrag}
                  onMouseUp={finishDrag}
                  onTouchEnd={finishDrag}
                  onPointerCancel={finishDrag}
                  onKeyDown={handleSliderKeyDown}
                />
                <span className="compare-time tabular" aria-hidden="true">
                  {formatTimeMs(sliderMaxMs)}
                </span>
              </div>
            </div>

            <div className="setting-row compare-matching-row">
              <div className="setting-label compare-matching-label">
                <span className="label-with-tip">
                  <label htmlFor="compare-volume-matching" className="field-label">
                    {EQUAL_LOUDNESS_LABEL}
                  </label>
                  <HelpTip
                    id="tip-compare-volume-matching"
                    label={EQUAL_LOUDNESS_LABEL}
                    text={VOLUME_MATCHING_HELP}
                  />
                </span>
              </div>
              <div className="setting-control compare-matching-control">
                {offsetText !== null ? (
                  <span className="compare-offset tabular">{offsetText}</span>
                ) : null}
                <input
                  id="compare-volume-matching"
                  type="checkbox"
                  role="switch"
                  className="switch-input"
                  checked={state.volumeMatching}
                  aria-describedby="tip-compare-volume-matching"
                  onChange={(event) => onSetVolumeMatching(event.target.checked)}
                />
              </div>
            </div>

            <div className="compare-keys" aria-label="Keyboard shortcuts">
              <span className="compare-key-item">
                <kbd className="compare-kbd">Space</kbd>
                <span>Play/pause</span>
              </span>
              <span className="compare-key-item">
                <kbd className="compare-kbd" aria-label="Left arrow">←</kbd>
                <kbd className="compare-kbd" aria-label="Right arrow">→</kbd>
                <span className="tabular">5 s</span>
              </span>
              <span className="compare-key-item">
                <kbd className="compare-kbd">A</kbd>
                <span>Source</span>
              </span>
              <span className="compare-key-item">
                <kbd className="compare-kbd">B</kbd>
                <span>Restored</span>
              </span>
            </div>
          </section>
        </>
      ) : null}
    </section>
  );
}

export function CompareScreen() {
  const {
    compare,
    closeCompareAndBack,
    retryCompare,
    comparePlay,
    comparePause,
    compareSeekTo,
    compareSeekBy,
    compareSelectVersion,
    compareSetVolumeMatching,
  } = useApp();

  const canRetry =
    compare.source !== null &&
    (compare.status === "replaced" ||
      (compare.error !== null && canRetryCompareError(compare.error.code)));

  return (
    <CompareScreenView
      origin={compare.origin}
      meta={compare.meta}
      status={compare.status}
      stage={compare.stage}
      state={compare.state}
      error={compare.error}
      commandError={compare.commandError}
      canRetry={canRetry}
      onBack={closeCompareAndBack}
      onRetry={() => void retryCompare()}
      onPlay={() => void comparePlay()}
      onPause={() => void comparePause()}
      onSeekTo={(ms) => void compareSeekTo(ms)}
      onSeekBy={(delta) => void compareSeekBy(delta)}
      onSelectVersion={(version) => void compareSelectVersion(version)}
      onSetVolumeMatching={(on) => void compareSetVolumeMatching(on)}
    />
  );
}
