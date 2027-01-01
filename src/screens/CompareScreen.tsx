// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import {
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type CSSProperties,
  type ChangeEvent,
  type KeyboardEvent as ReactKeyboardEvent,
} from "react";

import type {
  CommandError,
  CompareBlindResult,
  CompareBlindSlot,
  CompareLoadStage,
  CompareStateView,
  CompareVersion,
} from "../bindings";
import { useApp } from "../bridge/AppStateProvider";
import { ErrorAlert } from "../components/ErrorAlert";
import { restoreFocusIfLost } from "../components/focus";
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
  formatBlindResultSummary,
  formatBlindVersionLabel,
  formatCompareDate,
  formatSliderValueText,
  formatTimeMs,
  formatVolumeOffset,
  type CompareMeta,
  type CompareOrigin,
  type CompareStatus,
} from "./compare/compareModel";
import { CompareSpectrograms } from "./compare/CompareSpectrograms";
import type { CompareSpectrogram } from "./compare/spectrogram";
import "./CompareScreen.css";

const VERSION_OPTIONS: ReadonlyArray<SegmentedOption<CompareVersion>> = [
  { value: "a", label: "Source" },
  { value: "b", label: "Restored" },
];

const BLIND_SLOT_OPTIONS: ReadonlyArray<SegmentedOption<CompareBlindSlot>> = [
  { value: "a", label: "A" },
  { value: "b", label: "B" },
  { value: "x", label: "X" },
];

export interface CompareScreenViewProps {
  origin: CompareOrigin;
  meta: CompareMeta | null;
  status: CompareStatus;
  stage: CompareLoadStage | null;
  state: CompareStateView | null;
  spectrogram?: CompareSpectrogram | null;
  error: CommandError | null;
  commandError: CommandError | null;
  canRetry: boolean;
  blindResult?: CompareBlindResult | null;
  blindPending?: boolean;
  blindRecordedTrial?: number | null;
  onBack: () => void;
  onRetry: () => void;
  onPlay: () => void;
  onPause: () => void;
  onSeekTo: (positionMs: number) => Promise<number | null> | void;
  onSeekBy: (deltaMs: number) => void;
  onSelectVersion: (version: CompareVersion) => void;
  onSetVolumeMatching: (on: boolean) => void;
  onBlindStart?: () => void;
  onBlindSelect?: (slot: CompareBlindSlot) => void;
  onBlindAnswer?: (slot: "a" | "b") => void;
  onBlindEnd?: () => void;
  onBlindCloseResult?: () => void;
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
  spectrogram = null,
  error,
  commandError,
  canRetry,
  blindResult = null,
  blindPending = false,
  blindRecordedTrial = null,
  onBack,
  onRetry,
  onPlay,
  onPause,
  onSeekTo,
  onSeekBy,
  onSelectVersion,
  onSetVolumeMatching,
  onBlindStart,
  onBlindSelect,
  onBlindAnswer,
  onBlindEnd,
  onBlindCloseResult,
}: CompareScreenViewProps) {
  const blind = status === "ready" && state !== null ? (state.blind ?? null) : null;
  const isBlind = blind !== null;
  const showBlindResult = !isBlind && blindResult !== null;
  const localBlindLockRef = useRef(false);
  const [localBlindLocked, setLocalBlindLocked] = useState(false);
  const blindResetKey = `${blindPending}:${blind?.trial ?? "none"}:${isBlind}:${commandError?.code ?? ""}:${commandError?.message ?? ""}`;
  const [prevBlindResetKey, setPrevBlindResetKey] = useState(blindResetKey);
  if (blindResetKey !== prevBlindResetKey) {
    setPrevBlindResetKey(blindResetKey);
    if (!blindPending) {
      setLocalBlindLocked(false);
    }
  }
  const isBlindBusy = blindPending || localBlindLocked;
  // A layout effect: the buttons must take a click as soon as they show as ready.
  useLayoutEffect(() => {
    if (!blindPending) {
      localBlindLockRef.current = false;
    }
  }, [blindPending, blind?.trial, isBlind, commandError]);
  const [dragMs, setDragMs] = useState<number | null>(null);
  const [hold, setHold] = useState<{
    ms: number;
    seekId: number;
    afterRevision: number | null;
  } | null>(null);
  if (
    hold !== null &&
    hold.afterRevision !== null &&
    state !== null &&
    state.revision > hold.afterRevision
  ) {
    setHold(null);
  }
  const [liveStatus, setLiveStatus] = useState("");
  const [prevRecordedTrial, setPrevRecordedTrial] = useState<number | null>(blindRecordedTrial);
  if (blindRecordedTrial !== prevRecordedTrial) {
    setPrevRecordedTrial(blindRecordedTrial);
    if (blindRecordedTrial !== null) {
      setLiveStatus(`Trial ${blindRecordedTrial} recorded.`);
    }
  }
  const [prevTrack, setPrevTrack] = useState<{
    status: CompareStatus;
    stage: CompareLoadStage | null;
    showBlindResult: boolean;
  }>({ status, stage, showBlindResult });
  if (
    prevTrack.status !== status ||
    prevTrack.stage !== stage ||
    prevTrack.showBlindResult !== showBlindResult
  ) {
    const prevStatus = prevTrack.status;
    const prevResult = prevTrack.showBlindResult;
    setPrevTrack({ status, stage, showBlindResult });
    if (status === "loading") {
      setLiveStatus(stage ? LOAD_STAGE_LABELS[stage] : "Checking files");
    } else if (status === "replaced") {
      setLiveStatus("Another compare replaced this one.");
    } else if (status === "failed" && (prevStatus === "loading" || prevStatus === "ready")) {
      setLiveStatus("Compare failed.");
    } else if (status === "ready" && prevStatus === "loading") {
      setLiveStatus("Compare ready.");
    } else if (showBlindResult && !prevResult) {
      setLiveStatus("Blind test ended.");
    } else if (prevStatus === "loading") {
      setLiveStatus("");
    }
  }
  const screenRef = useRef<HTMLElement | null>(null);
  const reopenBtnRef = useRef<HTMLButtonElement | null>(null);
  const prevStatusRef = useRef<CompareStatus>(status);
  useEffect(() => {
    if (prevStatusRef.current === status) {
      return;
    }
    prevStatusRef.current = status;
    if (status === "replaced") {
      restoreFocusIfLost(reopenBtnRef.current, "#heading-compare");
    } else if (status === "failed") {
      const retryBtn =
        screenRef.current?.querySelector<HTMLElement>(
          ".error-banner .error-actions button",
        ) ?? null;
      restoreFocusIfLost(retryBtn, "#heading-compare");
    } else if (status === "empty" || status === "loading" || status === "ready") {
      restoreFocusIfLost(null, "#heading-compare");
    }
  }, [status, canRetry]);
  const blindMode: "normal" | "blind" | "result" = showBlindResult
    ? "result"
    : isBlind
      ? "blind"
      : "normal";
  const prevBlindModeRef = useRef<"normal" | "blind" | "result">(blindMode);
  useEffect(() => {
    const prevMode = prevBlindModeRef.current;
    if (prevMode === blindMode) {
      return;
    }
    prevBlindModeRef.current = blindMode;
    if (blindMode === "result") {
      document.getElementById("compare-blind-result-heading")?.focus();
      return;
    }
    restoreFocusIfLost(null, "#heading-compare");
  }, [blindMode]);
  const sliderRef = useRef<HTMLInputElement | null>(null);
  const dragRef = useRef<{
    active: boolean;
    pointerId: number | null;
    preDragMs: number;
    valueMs: number | null;
    pendingMs: number | null;
    lastSentMs: number | null;
    lastSeekId: number;
    sentDuringDrag: boolean;
  }>({
    active: false,
    pointerId: null,
    preDragMs: 0,
    valueMs: null,
    pendingMs: null,
    lastSentMs: null,
    lastSeekId: 0,
    sentDuringDrag: false,
  });
  const lastSeekSentAtRef = useRef(0);
  const seekTimerRef = useRef<number | null>(null);
  const seekCounterRef = useRef(0);
  const lastSeekResultRef = useRef<{
    id: number;
    status: "pending" | "ok" | "error";
    revision: number | null;
  }>({ id: 0, status: "ok", revision: null });
  const windowListenersRef = useRef<{
    up: ((e: PointerEvent) => void) | null;
    cancel: ((e: PointerEvent) => void) | null;
  }>({ up: null, cancel: null });

  const triggerBlindAnswer = (slot: "a" | "b") => {
    if (blind === null || !onBlindAnswer || blindPending || localBlindLockRef.current) {
      return;
    }
    localBlindLockRef.current = true;
    setLocalBlindLocked(true);
    onBlindAnswer(slot);
  };

  const triggerBlindEnd = () => {
    if (!onBlindEnd || blindPending || localBlindLockRef.current) {
      return;
    }
    localBlindLockRef.current = true;
    setLocalBlindLocked(true);
    onBlindEnd();
  };

  const actionsRef = useRef({
    status,
    state,
    isBlind,
    showBlindResult,
    blindPending,
    onPlay,
    onPause,
    onSeekTo,
    onSeekBy,
    onSelectVersion,
    onBlindStart,
    onBlindSelect,
    onBlindAnswer: triggerBlindAnswer,
  });

  useEffect(() => {
    actionsRef.current = {
      status,
      state,
      isBlind,
      showBlindResult,
      blindPending,
      onPlay,
      onPause,
      onSeekTo,
      onSeekBy,
      onSelectVersion,
      onBlindStart,
      onBlindSelect,
      onBlindAnswer: triggerBlindAnswer,
    };
  });

  const removeWindowDragListeners = () => {
    if (windowListenersRef.current.up) {
      window.removeEventListener("pointerup", windowListenersRef.current.up);
      windowListenersRef.current.up = null;
    }
    if (windowListenersRef.current.cancel) {
      window.removeEventListener("pointercancel", windowListenersRef.current.cancel);
      windowListenersRef.current.cancel = null;
    }
  };

  useEffect(() => {
    return () => {
      if (seekTimerRef.current !== null) {
        window.clearTimeout(seekTimerRef.current);
        seekTimerRef.current = null;
      }
      removeWindowDragListeners();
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

      if (actionsRef.current.showBlindResult) {
        if (event.code === "Space" || event.key === " ") {
          if (isSpaceNativeControl(target)) {
            return;
          }
          event.preventDefault();
        }
        return;
      }

      if (event.code === "Space" || event.key === " ") {
        if (isSpaceNativeControl(target)) {
          return;
        }
        event.preventDefault();
        if (actionsRef.current.blindPending) {
          return;
        }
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
      if (actionsRef.current.isBlind) {
        if (key === "a" || key === "b" || key === "x") {
          event.preventDefault();
          actionsRef.current.onBlindSelect?.(key);
        } else if (key === "1") {
          event.preventDefault();
          actionsRef.current.onBlindAnswer("a");
        } else if (key === "2") {
          event.preventDefault();
          actionsRef.current.onBlindAnswer("b");
        }
        return;
      }

      if (key === "a") {
        event.preventDefault();
        actionsRef.current.onSelectVersion("a");
      } else if (key === "b") {
        event.preventDefault();
        actionsRef.current.onSelectVersion("b");
      } else if (key === "m") {
        event.preventDefault();
        actionsRef.current.onBlindStart?.();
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

  const releaseCaptureIfHeld = (pointerId: number | null) => {
    const slider = sliderRef.current;
    if (!slider || pointerId === null) {
      return;
    }
    try {
      if (
        typeof slider.hasPointerCapture === "function" &&
        slider.hasPointerCapture(pointerId) &&
        typeof slider.releasePointerCapture === "function"
      ) {
        slider.releasePointerCapture(pointerId);
      }
    } catch {
      // Capture may already be released.
    }
  };

  const dispatchSeek = (ms: number): number => {
    const seekId = ++seekCounterRef.current;
    const startRev = actionsRef.current.state?.revision ?? 0;
    lastSeekResultRef.current = { id: seekId, status: "pending", revision: null };
    const result = actionsRef.current.onSeekTo(ms);
    if (result && typeof (result as Promise<number | null>).then === "function") {
      void (result as Promise<number | null>).then(
        (answerRev) => {
          if (typeof answerRev === "number" && Number.isFinite(answerRev)) {
            if (lastSeekResultRef.current.id === seekId) {
              lastSeekResultRef.current = {
                id: seekId,
                status: "ok",
                revision: answerRev,
              };
            }
            setHold((prev) => {
              if (!prev || prev.seekId !== seekId) {
                return prev;
              }
              const curRev = actionsRef.current.state?.revision ?? -1;
              if (curRev > answerRev) {
                return null;
              }
              return { ...prev, afterRevision: answerRev };
            });
          } else {
            if (lastSeekResultRef.current.id === seekId) {
              lastSeekResultRef.current = { id: seekId, status: "error", revision: null };
            }
            setHold((prev) => (prev && prev.seekId === seekId ? null : prev));
          }
        },
        () => {
          if (lastSeekResultRef.current.id === seekId) {
            lastSeekResultRef.current = { id: seekId, status: "error", revision: null };
          }
          setHold((prev) => (prev && prev.seekId === seekId ? null : prev));
        },
      );
    } else {
      lastSeekResultRef.current = { id: seekId, status: "ok", revision: startRev };
    }
    return seekId;
  };

  const endDragRelease = (pointerId?: number) => {
    const drag = dragRef.current;
    if (!drag.active) {
      return;
    }
    if (
      pointerId !== undefined &&
      drag.pointerId !== null &&
      pointerId !== drag.pointerId
    ) {
      return;
    }
    const capturedId = drag.pointerId;
    drag.active = false;
    drag.pointerId = null;
    clearSeekTimer();
    removeWindowDragListeners();
    releaseCaptureIfHeld(capturedId);

    const finalMs = drag.pendingMs ?? drag.valueMs;
    const prevLastSentMs = drag.lastSentMs;
    let holdSeekId = drag.lastSeekId;
    drag.pendingMs = null;
    drag.valueMs = null;
    setDragMs(null);

    if (finalMs !== null && Number.isFinite(finalMs)) {
      if (finalMs !== prevLastSentMs) {
        lastSeekSentAtRef.current = Date.now();
        drag.lastSentMs = finalMs;
        drag.sentDuringDrag = true;
        holdSeekId = dispatchSeek(finalMs);
        drag.lastSeekId = holdSeekId;
      }
      if (holdSeekId > 0) {
        const res = lastSeekResultRef.current;
        if (res.id === holdSeekId && res.status === "error") {
          setHold(null);
        } else if (
          res.id === holdSeekId &&
          res.status === "ok" &&
          res.revision !== null
        ) {
          const curRev = actionsRef.current.state?.revision ?? -1;
          setHold(
            curRev > res.revision
              ? null
              : { ms: finalMs, seekId: holdSeekId, afterRevision: res.revision },
          );
        } else {
          setHold({ ms: finalMs, seekId: holdSeekId, afterRevision: null });
        }
      } else {
        setHold(null);
      }
    } else {
      setHold(null);
    }
  };

  const endDragCancel = (pointerId?: number) => {
    const drag = dragRef.current;
    if (!drag.active) {
      return;
    }
    if (
      pointerId !== undefined &&
      drag.pointerId !== null &&
      pointerId !== drag.pointerId
    ) {
      return;
    }
    const capturedId = drag.pointerId;
    const shouldRevert = drag.sentDuringDrag;
    const preDragMs = drag.preDragMs;
    drag.active = false;
    drag.pointerId = null;
    drag.pendingMs = null;
    drag.valueMs = null;
    drag.lastSentMs = null;
    drag.sentDuringDrag = false;
    clearSeekTimer();
    removeWindowDragListeners();
    releaseCaptureIfHeld(capturedId);
    setDragMs(null);
    setHold(null);

    if (shouldRevert) {
      lastSeekSentAtRef.current = Date.now();
      dispatchSeek(preDragMs);
    }
  };

  const handleSliderPointerDown = (event: React.PointerEvent<HTMLInputElement>) => {
    const pointerId = event.pointerId;
    dragRef.current = {
      active: true,
      pointerId,
      preDragMs: state?.positionMs ?? 0,
      valueMs: null,
      pendingMs: null,
      lastSentMs: null,
      lastSeekId: 0,
      sentDuringDrag: false,
    };
    setHold(null);
    try {
      if (typeof event.currentTarget.setPointerCapture === "function") {
        event.currentTarget.setPointerCapture(pointerId);
      }
    } catch {
      // Fall back to window pointer listeners when capture is unavailable.
    }
    removeWindowDragListeners();
    const onWinUp = (e: PointerEvent) => endDragRelease(e.pointerId);
    const onWinCancel = (e: PointerEvent) => endDragCancel(e.pointerId);
    windowListenersRef.current = { up: onWinUp, cancel: onWinCancel };
    window.addEventListener("pointerup", onWinUp);
    window.addEventListener("pointercancel", onWinCancel);
  };

  const handleSliderChange = (event: ChangeEvent<HTMLInputElement>) => {
    const nextMs = Number(event.target.value);
    if (!Number.isFinite(nextMs)) {
      return;
    }
    const drag = dragRef.current;
    if (!drag.active) {
      setHold(null);
      dispatchSeek(nextMs);
      return;
    }

    drag.valueMs = nextMs;
    setDragMs(nextMs);

    const now = Date.now();
    const elapsed = now - lastSeekSentAtRef.current;
    if (elapsed >= SEEK_THROTTLE_MS && seekTimerRef.current === null) {
      lastSeekSentAtRef.current = now;
      drag.pendingMs = null;
      drag.lastSentMs = nextMs;
      drag.sentDuringDrag = true;
      drag.lastSeekId = dispatchSeek(nextMs);
      return;
    }

    drag.pendingMs = nextMs;
    if (seekTimerRef.current === null) {
      const waitMs = Math.max(0, SEEK_THROTTLE_MS - elapsed);
      seekTimerRef.current = window.setTimeout(() => {
        seekTimerRef.current = null;
        const activeDrag = dragRef.current;
        if (!activeDrag.active) {
          return;
        }
        const pending = activeDrag.pendingMs;
        if (pending !== null && pending !== activeDrag.lastSentMs) {
          activeDrag.pendingMs = null;
          lastSeekSentAtRef.current = Date.now();
          activeDrag.lastSentMs = pending;
          activeDrag.sentDuringDrag = true;
          activeDrag.lastSeekId = dispatchSeek(pending);
        }
      }, waitMs);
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
      setHold(null);
      onSeekBy(-SEEK_STEP_MS);
    } else if (event.key === "ArrowRight" || event.key === "ArrowUp") {
      event.preventDefault();
      event.stopPropagation();
      if (event.repeat) {
        return;
      }
      setHold(null);
      onSeekBy(SEEK_STEP_MS);
    } else if (event.key === "Home") {
      event.preventDefault();
      event.stopPropagation();
      if (event.repeat) {
        return;
      }
      setHold(null);
      onSeekTo(0);
    } else if (event.key === "End") {
      event.preventDefault();
      event.stopPropagation();
      if (event.repeat) {
        return;
      }
      setHold(null);
      onSeekTo(state.lengthMs);
    }
  };

  const backLabel = origin === "history" ? "Back to History" : "Back to Queue";
  const songTitle = isBlind ? "Blind test" : meta?.fileName || "Compare";
  const dateLabel = !isBlind && meta ? formatCompareDate(meta.recordedAt) : null;
  const metaItems = isBlind
    ? []
    : [meta?.outputFormat, meta?.device, dateLabel].filter(
        (item): item is string => Boolean(item),
      );
  const hasPaths = !isBlind && Boolean(meta?.inputPath || meta?.outputPath);

  const displayPositionMs =
    state !== null ? (dragMs ?? hold?.ms ?? Math.min(state.positionMs, state.lengthMs)) : 0;
  const sliderMaxMs = state !== null ? Math.max(0, state.lengthMs) : 0;
  const progressPct =
    sliderMaxMs > 0
      ? Math.min(100, Math.max(0, (displayPositionMs / sliderMaxMs) * 100))
      : 0;
  const offsetText = !isBlind && state !== null ? formatVolumeOffset(state) : null;

  const deviceUnavailable = state?.device.state === "unavailable";
  const deviceLost = state?.device.state === "error";
  const showDeviceBanner = deviceUnavailable || deviceLost;

  return (
    <section
      ref={screenRef}
      className="screen compare-screen"
      aria-labelledby="heading-compare"
    >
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
        <section className="panel compare-status-panel">
          <p className="body-text">Another compare replaced this one.</p>
          <div className="error-actions">
            {canRetry ? (
              <button
                ref={reopenBtnRef}
                type="button"
                className="btn btn-primary"
                onClick={onRetry}
              >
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

          <section
            className="panel compare-player"
            aria-label={isBlind ? "Blind test player" : showBlindResult ? "Blind test result" : "Compare player"}
          >
            {showBlindResult && blindResult !== null ? (
              <div className="compare-blind-result">
                <h2 id="compare-blind-result-heading" className="section-title" tabIndex={-1}>
                  Blind test result
                </h2>
                {blindResult.trials === 0 ? (
                  <p className="compare-blind-score">No trials completed</p>
                ) : (
                  <>
                    <p className="compare-blind-score tabular">
                      {blindResult.correct} of {blindResult.trials} correct
                    </p>
                    <div className="compare-result-marks" role="list" aria-label="Trial outcomes">
                      {blindResult.outcomes.map((ok, idx) => (
                        <span
                          key={idx}
                          role="listitem"
                          className={
                            ok
                              ? "compare-result-mark compare-result-mark-ok"
                              : "compare-result-mark compare-result-mark-miss"
                          }
                          aria-label={`Trial ${idx + 1}: ${ok ? "correct" : "incorrect"}`}
                        >
                          {ok ? "✓" : "✕"}
                        </span>
                      ))}
                    </div>
                    {blindResult.pValue != null
                      ? (() => {
                          const summary = formatBlindResultSummary(blindResult.pValue);
                          return (
                            <>
                              <p className="body-text">{summary.sentence}</p>
                              <p className="muted-text mono tabular">
                                {`p = ${summary.pText}`}
                              </p>
                            </>
                          );
                        })()
                      : null}
                  </>
                )}
                <p className="body-text">
                  {`A was ${formatBlindVersionLabel(blindResult.a)}`}
                </p>
                <div className="error-actions">
                  {onBlindStart ? (
                    <button
                      type="button"
                      className="btn btn-primary"
                      onClick={() => onBlindStart()}
                    >
                      Test again
                    </button>
                  ) : null}
                  {onBlindCloseResult ? (
                    <button
                      type="button"
                      className="btn"
                      onClick={() => onBlindCloseResult()}
                    >
                      Back to compare
                    </button>
                  ) : null}
                </div>
              </div>
            ) : isBlind && blind !== null ? (
              <>
                <div className="compare-blind-header">
                  <div className="compare-blind-title-group">
                    <span className="section-title tabular">{`Trial ${blind.trial}`}</span>
                    {blindRecordedTrial !== null ? (
                      <StatusChip
                        tone="muted"
                        shape="open-dot"
                        label={`Trial ${blindRecordedTrial} recorded`}
                      />
                    ) : null}
                  </div>
                  <button
                    type="button"
                    className="btn"
                    aria-disabled={isBlindBusy ? "true" : undefined}
                    onClick={triggerBlindEnd}
                  >
                    End test
                  </button>
                </div>

                <div className="compare-switch-group compare-blind-switch">
                  <SegmentedControl
                    id="compare-blind-slot"
                    ariaLabel="Listening slot"
                    options={BLIND_SLOT_OPTIONS}
                    value={blind.slot}
                    onChange={(slot) => onBlindSelect?.(slot)}
                  />
                </div>

                <div className="compare-blind-answer">
                  <span className="field-label">Which is X?</span>
                  <div className="compare-blind-answer-buttons">
                    <button
                      type="button"
                      className="btn"
                      aria-disabled={isBlindBusy ? "true" : undefined}
                      onClick={() => triggerBlindAnswer("a")}
                    >
                      Answer A
                    </button>
                    <button
                      type="button"
                      className="btn"
                      aria-disabled={isBlindBusy ? "true" : undefined}
                      onClick={() => triggerBlindAnswer("b")}
                    >
                      Answer B
                    </button>
                  </div>
                </div>
              </>
            ) : (
              <div className="compare-ab-grid">
                <span className="compare-spec-unit" aria-hidden="true">
                  Hz
                </span>
                <SegmentedControl
                  id="compare-version-switch"
                  ariaLabel="Version"
                  ariaDescribedBy="compare-generated-label"
                  options={VERSION_OPTIONS}
                  value={state.version ?? "a"}
                  onChange={onSelectVersion}
                />
                <CompareSpectrograms
                  spectrogram={spectrogram}
                  progressRatio={progressPct / 100}
                />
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
            )}

            {!showBlindResult ? (
              <>
                <div className="compare-transport">
                  <button
                    type="button"
                    className="btn btn-primary compare-play-btn"
                    aria-disabled={isBlindBusy ? "true" : undefined}
                    onClick={() => {
                      if (isBlindBusy) {
                        return;
                      }
                      if (state.playing) {
                        onPause();
                      } else {
                        onPlay();
                      }
                    }}
                  >
                    {state.playing ? "Pause" : "Play"}
                  </button>

                  <div className="compare-timeline">
                    <span className="compare-time tabular" aria-hidden="true">
                      {formatTimeMs(displayPositionMs)}
                    </span>
                    <input
                      ref={sliderRef}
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
                      onChange={handleSliderChange}
                      onPointerUp={(e) => endDragRelease(e.pointerId)}
                      onPointerCancel={(e) => endDragCancel(e.pointerId)}
                      onLostPointerCapture={(e) => endDragRelease(e.pointerId)}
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
                      checked={isBlind ? true : state.volumeMatching}
                      disabled={isBlind}
                      aria-describedby="tip-compare-volume-matching"
                      onChange={(event) => {
                        if (!isBlind) {
                          onSetVolumeMatching(event.target.checked);
                        }
                      }}
                    />
                    {!isBlind && onBlindStart ? (
                      <button
                        type="button"
                        className="btn"
                        onClick={() => onBlindStart()}
                      >
                        Blind test
                      </button>
                    ) : null}
                  </div>
                </div>

                {isBlind ? (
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
                      <kbd className="compare-kbd">B</kbd>
                      <kbd className="compare-kbd">X</kbd>
                      <span>Listen</span>
                    </span>
                    <span className="compare-key-item">
                      <kbd className="compare-kbd">1</kbd>
                      <span>Answer A</span>
                    </span>
                    <span className="compare-key-item">
                      <kbd className="compare-kbd">2</kbd>
                      <span>Answer B</span>
                    </span>
                  </div>
                ) : (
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
                    {onBlindStart ? (
                      <span className="compare-key-item">
                        <kbd className="compare-kbd">M</kbd>
                        <span>Blind test</span>
                      </span>
                    ) : null}
                  </div>
                )}
              </>
            ) : null}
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
    compareBlindStart,
    compareBlindSelect,
    compareBlindAnswer,
    compareBlindEnd,
    clearCompareBlindResult,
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
      spectrogram={compare.spectrogram}
      error={compare.error}
      commandError={compare.commandError}
      canRetry={canRetry}
      blindResult={compare.blindResult}
      blindPending={compare.blindPending}
      blindRecordedTrial={compare.blindRecordedTrial}
      onBack={closeCompareAndBack}
      onRetry={() => void retryCompare()}
      onPlay={() => void comparePlay()}
      onPause={() => void comparePause()}
      onSeekTo={(ms) => compareSeekTo(ms)}
      onSeekBy={(delta) => void compareSeekBy(delta)}
      onSelectVersion={(version) => void compareSelectVersion(version)}
      onSetVolumeMatching={(on) => void compareSetVolumeMatching(on)}
      onBlindStart={() => void compareBlindStart()}
      onBlindSelect={(slot) => void compareBlindSelect(slot)}
      onBlindAnswer={(slot) => void compareBlindAnswer(slot)}
      onBlindEnd={() => void compareBlindEnd()}
      onBlindCloseResult={clearCompareBlindResult}
    />
  );
}
