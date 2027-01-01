// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import {
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type FormEvent,
  type KeyboardEvent,
} from "react";

import { version } from "../../package.json";
import type {
  CommandError,
  CudaView,
  DeviceSetting,
  DeviceView,
  ErrorCode,
  ModelState,
  ModelView,
  OutputFolderView,
  OutputFormatView,
  SettingsPatch,
  SettingsView,
  ThemeSetting,
} from "../bindings";
import { useApp } from "../bridge/AppStateProvider";
import { hasRestartBlockingRun } from "../bridge/reducer";
import { commands } from "../bridge/client";
import { hasExtraErrorDetail } from "../bridge/errors";
import { NO_NVIDIA_GPU_MESSAGE } from "../bridge/setupClient";
import { ErrorAlert } from "../components/ErrorAlert";
import { restoreFocusIfLost } from "../components/focus";
import { HelpTip } from "../components/HelpTip";
import {
  SegmentedControl,
  type SegmentedOption,
} from "../components/SegmentedControl";
import { StatusChip, type StatusTone } from "../components/StatusChip";
import {
  BITRATE_CHOICES,
  FORMAT_DETAILS,
  FORMAT_LABEL,
  bitrateForFormat,
  bitrateChoiceAriaLabel,
  bitrateChoiceLabel,
  bitratePatch,
  isLossyFormat,
  type LossyFormat,
} from "./outputFormat";
import { pickOutputFolder } from "./restore/triageModel";
import "./SettingsScreen.css";

interface SettingsFormProps {
  settings: SettingsView;
  device: DeviceView;
  model: ModelView;
  cuda?: CudaView;
  anyRunRunning?: boolean;
  onSave: (patch: SettingsPatch) => Promise<SettingsView>;
  onOpenNvidiaSetup?: () => void;
  onRestartApp?: () => Promise<void>;
  onOpenAbout?: () => void;
  outputFolderStatusError?: CommandError | null;
  outputFolderCheckVisible?: boolean;
  onClearOutputFolderError?: () => void;
  onValidateOutputFolder?: (path: string) => Promise<OutputFolderView>;
}

type SettingsFieldKey =
  | "theme"
  | "outputFolder"
  | "outputFormat"
  | "bitrate"
  | "restoreDefault"
  | "device"
  | "volumeMatching";

type FieldSaveStatus =
  | { kind: "idle" }
  | { kind: "saving"; retryError?: CommandError; retryPatch?: SettingsPatch }
  | { kind: "saved" }
  | { kind: "failed"; error: CommandError; retryPatch: SettingsPatch };

interface ApplyPatchOptions {
  fromRetry?: boolean;
  retryError?: CommandError;
}

type PickerErrorState = CommandError | null;

const INVALID_KEY_LABELS: Record<string, string> = {
  theme: "Theme",
  output_folder: "Default output folder",
  output_format: "Output format",
  mp3_bitrate: "MP3 bitrate",
  ogg_bitrate: "Ogg bitrate",
  opus_bitrate: "Opus bitrate",
  restore_default: "Restore by default",
  device: "Device",
  volume_matching: "Equal loudness when comparing",
};

const FIELD_ERROR_IDS: Record<SettingsFieldKey, string> = {
  theme: "error-theme",
  outputFolder: "error-output-folder",
  outputFormat: "error-output-format",
  bitrate: "error-bitrate",
  restoreDefault: "error-restore-default",
  device: "error-device",
  volumeMatching: "error-volume-matching",
};

const THEME_OPTIONS: ReadonlyArray<SegmentedOption<ThemeSetting>> = [
  { value: "system", label: "System" },
  { value: "light", label: "Light" },
  { value: "dark", label: "Dark" },
];

const FORMAT_OPTIONS: ReadonlyArray<SegmentedOption<OutputFormatView>> = (
  ["flac", "mp3", "ogg", "opus", "wav"] as const
).map((value) => ({ value, label: FORMAT_LABEL[value] }));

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

function restartFailure(caught: unknown): CommandError {
  if (isSaveError(caught)) {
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

function isSaveError(value: unknown): value is CommandError {
  return (
    typeof value === "object" &&
    value !== null &&
    "code" in value &&
    "message" in value &&
    typeof (value as { message: unknown }).message === "string" &&
    "detail" in value &&
    typeof (value as { detail: unknown }).detail === "string"
  );
}

function modelStatusInfo(state: ModelState): {
  label: string;
  tone: StatusTone;
} {
  switch (state) {
    case "ready":
      return { label: "Ready", tone: "ok" };
    case "wrong_hash":
      return { label: "Damaged", tone: "danger" };
    case "missing":
      return { label: "Missing", tone: "danger" };
  }
}

function formatInvalidKeys(keys: string[]): string {
  return keys.map((key) => INVALID_KEY_LABELS[key] ?? key).join(", ");
}

function gpuSetupStatusInfo(cuda: CudaView): {
  label: string;
  tone: StatusTone;
} {
  if (cuda.restartNeeded) {
    return { label: "Restart needed", tone: "warn" };
  }
  if (cuda.installed) {
    return { label: "Installed", tone: "ok" };
  }
  if (cuda.consent === "declined") {
    return { label: "Declined", tone: "muted" };
  }
  if (cuda.agreements.length === 0 && cuda.otherComponents.length === 0) {
    return { label: "Not available", tone: "muted" };
  }
  if (cuda.consent === "accepted") {
    return { label: "Accepted", tone: "ok" };
  }
  return { label: "Not set up", tone: "muted" };
}

function FieldErrorBlock({
  errorId,
  error,
  hasRetry,
  saving,
  onRetry,
}: {
  errorId: string;
  error: CommandError;
  hasRetry: boolean;
  saving: boolean;
  onRetry: () => void;
}) {
  return (
    <div id={errorId} className="setting-field-error">
      <div className="setting-field-error-row">
        <p className="field-error-text" role="alert">
          {error.message}
        </p>
        {hasRetry ? (
          <button
            type="button"
            className="btn"
            aria-disabled={saving ? "true" : undefined}
            onClick={() => {
              if (!saving) {
                onRetry();
              }
            }}
          >
            Try again
          </button>
        ) : null}
      </div>
      {hasExtraErrorDetail(error) ? (
        <details className="disclosure">
          <summary className="disclosure-summary">Details</summary>
          <pre className="detail-pre mono">{error.detail}</pre>
        </details>
      ) : null}
    </div>
  );
}

export function SettingsForm({
  settings,
  device,
  model,
  cuda,
  anyRunRunning = false,
  onSave,
  onOpenNvidiaSetup,
  onRestartApp,
  onOpenAbout,
  outputFolderStatusError = null,
  outputFolderCheckVisible = false,
  onClearOutputFolderError,
  onValidateOutputFolder,
}: SettingsFormProps) {
  const [localOverride, setLocalOverride] = useState<{
    base: SettingsView;
    value: SettingsView;
  } | null>(null);
  const [folderEdit, setFolderEdit] = useState<{ draft: string } | null>(null);
  const [pickerError, setPickerError] = useState<PickerErrorState>(null);
  const [restartError, setRestartError] = useState<CommandError | null>(null);
  const [restarting, setRestarting] = useState(false);
  const [fieldStatuses, setFieldStatuses] = useState<
    Partial<Record<SettingsFieldKey, FieldSaveStatus>>
  >({});
  const [pickingFolder, setPickingFolder] = useState(false);
  const [modelDetailsOpen, setModelDetailsOpen] = useState(false);
  const aliveRef = useRef(true);
  const folderInputRef = useRef<HTMLInputElement | null>(null);
  const restartBtnRef = useRef<HTMLButtonElement | null>(null);
  const setUpGpuBtnRef = useRef<HTMLButtonElement | null>(null);
  const wasRestartNeededRef = useRef(Boolean(cuda?.restartNeeded));
  const folderEditRef = useRef<{ draft: string } | null>(null);
  const pickerOpenRef = useRef(false);
  const fieldStatusesRef = useRef(fieldStatuses);
  const saveSeqRef = useRef(0);
  const latestAppliedSeqRef = useRef(0);
  const fieldAppliedSeqRef = useRef<Partial<Record<SettingsFieldKey, number>>>({});
  const refusedCheckSeqRef = useRef(0);
  const refusedCheckInFlightRef = useRef<{
    path: string;
    promise: Promise<unknown>;
  } | null>(null);
  const pendingRetryFocusRef = useRef<SettingsFieldKey | null>(null);

  const current =
    localOverride !== null && localOverride.base === settings
      ? localOverride.value
      : settings;
  const folderDraft =
    folderEdit !== null ? folderEdit.draft : (current.outputFolder ?? "");
  const savedFolder = (current.outputFolder ?? "").trim();
  const savedFolderRef = useRef(savedFolder);
  const folderAutoTitleRef = useRef<string | null>(null);
  const folderDirty = folderDraft.trim() !== savedFolder;
  const isFieldSaving = (key: SettingsFieldKey): boolean =>
    fieldStatuses[key]?.kind === "saving";
  const folderStatus = fieldStatuses.outputFolder;
  const visibleFolderErrorState: {
    error: CommandError;
    retryPatch: SettingsPatch | null;
  } | null =
    folderStatus?.kind === "failed"
      ? { error: folderStatus.error, retryPatch: folderStatus.retryPatch }
      : folderStatus?.kind === "saving" && folderStatus.retryError !== undefined
        ? { error: folderStatus.retryError, retryPatch: folderStatus.retryPatch ?? null }
        : !folderDirty && outputFolderStatusError !== null
          ? {
              error: outputFolderStatusError,
              retryPatch:
                savedFolder.length > 0 ? { outputFolder: savedFolder } : null,
            }
          : null;
  const visibleFolderError = visibleFolderErrorState?.error ?? null;
  const folderSaveLabel = (() => {
    const status = fieldStatuses.outputFolder;
    if (status?.kind === "saving") return "Saving";
    if (status?.kind === "failed") return "Save folder";
    if (!folderDirty && outputFolderStatusError !== null) return "Save folder";
    if (status?.kind === "saved") return "Saved";
    if (outputFolderCheckVisible && visibleFolderError === null) {
      return "Checking";
    }
    return "Save folder";
  })();

  const setFieldStatus = (key: SettingsFieldKey, next: FieldSaveStatus) => {
    fieldStatusesRef.current = { ...fieldStatusesRef.current, [key]: next };
    setFieldStatuses((prev) => ({ ...prev, [key]: next }));
  };

  useEffect(() => {
    savedFolderRef.current = savedFolder;
  }, [savedFolder]);

  useEffect(() => {
    const input = folderInputRef.current;
    if (input === null) return;
    const updateTitle = () => {
      const currentTitle = input.getAttribute("title");
      const ownsTitle =
        currentTitle === null || currentTitle === folderAutoTitleRef.current;
      if (input.scrollWidth > input.clientWidth) {
        if (ownsTitle && folderDraft.length > 0) {
          input.title = folderDraft;
          folderAutoTitleRef.current = folderDraft;
        }
      } else if (ownsTitle && folderAutoTitleRef.current !== null) {
        input.removeAttribute("title");
        folderAutoTitleRef.current = null;
      }
    };
    updateTitle();
    window.addEventListener("resize", updateTitle);
    let observer: ResizeObserver | null = null;
    if (typeof ResizeObserver !== "undefined") {
      observer = new ResizeObserver(updateTitle);
      observer.observe(input);
    }
    return () => {
      window.removeEventListener("resize", updateTitle);
      observer?.disconnect();
    };
  }, [folderDraft]);

  useEffect(() => {
    fieldStatusesRef.current = fieldStatuses;
  }, [fieldStatuses]);

  useEffect(() => {
    aliveRef.current = true;
    return () => {
      aliveRef.current = false;
    };
  }, []);

  const getRowControl = (key: SettingsFieldKey): HTMLElement | null => {
    switch (key) {
      case "theme":
        return document.querySelector<HTMLElement>(
          "#setting-theme [tabindex='0']",
        );
      case "outputFolder":
        return folderInputRef.current;
      case "outputFormat":
        return document.querySelector<HTMLElement>(
          "#setting-output-format [tabindex='0']",
        );
      case "bitrate":
        return document.querySelector<HTMLElement>(
          "#setting-bitrate [tabindex='0']",
        );
      case "restoreDefault":
        return document.getElementById("setting-restore-default");
      case "device":
        return document.querySelector<HTMLElement>(
          "#setting-device [tabindex='0']",
        );
      case "volumeMatching":
        return document.getElementById("setting-volume-matching");
    }
  };

  useLayoutEffect(() => {
    const pendingKey = pendingRetryFocusRef.current;
    if (pendingKey === null) {
      return;
    }
    const status = fieldStatuses[pendingKey];
    if (status?.kind === "saved" || status?.kind === "idle") {
      pendingRetryFocusRef.current = null;
      restoreFocusIfLost(getRowControl(pendingKey), "#heading-settings");
    } else if (status?.kind === "failed") {
      pendingRetryFocusRef.current = null;
      const retryBtn = document.querySelector<HTMLElement>(
        `#${FIELD_ERROR_IDS[pendingKey]} button`,
      );
      restoreFocusIfLost(retryBtn, "#heading-settings");
    }
  }, [fieldStatuses]);

  useLayoutEffect(() => {
    const restartNeeded = Boolean(cuda?.restartNeeded);
    if (wasRestartNeededRef.current && !restartNeeded) {
      restoreFocusIfLost(setUpGpuBtnRef.current, "#heading-settings");
    }
    wasRestartNeededRef.current = restartNeeded;
  }, [cuda?.restartNeeded]);

  useEffect(() => {
    if (!onValidateOutputFolder) {
      return;
    }
    const onFocus = () => {
      const status = fieldStatusesRef.current.outputFolder;
      if (status?.kind !== "failed") {
        return;
      }
      const refusedPath = (status.retryPatch.outputFolder ?? "").trim();
      if (refusedPath.length === 0) {
        return;
      }
      if (refusedCheckInFlightRef.current?.path === refusedPath) {
        return;
      }
      const seq = ++refusedCheckSeqRef.current;
      const task = onValidateOutputFolder(refusedPath)
        .then((view) => {
          if (!aliveRef.current || seq !== refusedCheckSeqRef.current) {
            return;
          }
          const latest = fieldStatusesRef.current.outputFolder;
          if (
            latest?.kind !== "failed" ||
            (latest.retryPatch.outputFolder ?? "").trim() !== refusedPath
          ) {
            return;
          }
          if (view.ok) {
            pendingRetryFocusRef.current = "outputFolder";
            setFieldStatus("outputFolder", { kind: "idle" });
            if (refusedPath === savedFolderRef.current) {
              onClearOutputFolderError?.();
            }
          }
        })
        .catch(() => undefined)
        .finally(() => {
          if (refusedCheckInFlightRef.current?.promise === task) {
            refusedCheckInFlightRef.current = null;
          }
        });
      refusedCheckInFlightRef.current = { path: refusedPath, promise: task };
    };
    window.addEventListener("focus", onFocus);
    return () => {
      window.removeEventListener("focus", onFocus);
    };
  }, [onClearOutputFolderError, onValidateOutputFolder]);

  const renderFieldChip = (key: SettingsFieldKey) => {
    const status = fieldStatuses[key];
    if (status?.kind === "saving") {
      return <StatusChip tone="muted" shape="open-dot" label="Saving" />;
    }
    if (status?.kind === "failed") {
      return <StatusChip tone="danger" label="Failed" />;
    }
    if (status?.kind === "saved") {
      return <StatusChip tone="ok" label="Saved" />;
    }
    return null;
  };

  const updateFolderEdit = (next: { draft: string } | null) => {
    folderEditRef.current = next;
    setFolderEdit(next);
  };

  const clearFolderFailureIfIdle = () => {
    refusedCheckSeqRef.current += 1;
    if (fieldStatusesRef.current.outputFolder?.kind === "failed") {
      setFieldStatus("outputFolder", { kind: "idle" });
    }
  };

  const isSubmittedDraftUnchanged = (submitted: string) =>
    folderEditRef.current !== null &&
    folderEditRef.current.draft.trim() === submitted;

  const clearSubmittedDraftIfUnchanged = (submitted: string) => {
    if (isSubmittedDraftUnchanged(submitted)) {
      updateFolderEdit(null);
    }
  };

  const isBitratePatch = (patch: SettingsPatch): boolean =>
    "mp3Bitrate" in patch ||
    "oggBitrate" in patch ||
    "opusBitrate" in patch;

  const patchFieldKey = (patch: SettingsPatch): SettingsFieldKey => {
    if ("theme" in patch) return "theme";
    if ("outputFolder" in patch) return "outputFolder";
    if ("outputFormat" in patch) return "outputFormat";
    if (isBitratePatch(patch)) return "bitrate";
    if ("restoreDefault" in patch) return "restoreDefault";
    if ("device" in patch) return "device";
    return "volumeMatching";
  };

  const applyUpdatedSettings = (
    fieldKey: SettingsFieldKey,
    patch: SettingsPatch,
    updated: SettingsView,
    seq: number,
  ) => {
    if (seq < (fieldAppliedSeqRef.current[fieldKey] ?? 0)) {
      return;
    }
    fieldAppliedSeqRef.current[fieldKey] = seq;
    setLocalOverride((prev) => {
      if (seq >= latestAppliedSeqRef.current) {
        latestAppliedSeqRef.current = seq;
        return { base: settings, value: updated };
      }
      const baseVal =
        prev !== null && prev.base === settings ? prev.value : settings;
      const nextVal: SettingsView = { ...baseVal };
      if ("theme" in patch) nextVal.theme = updated.theme;
      if ("outputFolder" in patch) nextVal.outputFolder = updated.outputFolder;
      if ("outputFormat" in patch) nextVal.outputFormat = updated.outputFormat;
      if (isBitratePatch(patch)) {
        nextVal.mp3Bitrate = updated.mp3Bitrate;
        nextVal.oggBitrate = updated.oggBitrate;
        nextVal.opusBitrate = updated.opusBitrate;
      }
      if ("restoreDefault" in patch) nextVal.restoreDefault = updated.restoreDefault;
      if ("device" in patch) nextVal.device = updated.device;
      if ("volumeMatching" in patch) nextVal.volumeMatching = updated.volumeMatching;
      return { base: settings, value: nextVal };
    });
  };

  const applyPatch = async (
    patch: SettingsPatch,
    options: ApplyPatchOptions = {},
  ): Promise<void> => {
    const fieldKey = patchFieldKey(patch);
    if (fieldStatusesRef.current[fieldKey]?.kind === "saving") {
      return;
    }
    const isFolderPatch = fieldKey === "outputFolder";
    const fromRetry = options.fromRetry === true;
    const submittedFolder = isFolderPatch ? (patch.outputFolder ?? "") : null;
    const seq = ++saveSeqRef.current;
    if (fromRetry) {
      pendingRetryFocusRef.current = fieldKey;
    }
    setPickerError(null);
    if (isFolderPatch) {
      refusedCheckSeqRef.current += 1;
    }
    setFieldStatus(
      fieldKey,
      fromRetry
        ? { kind: "saving", retryError: options.retryError, retryPatch: patch }
        : { kind: "saving" },
    );
    try {
      const updated = await onSave(patch);
      applyUpdatedSettings(fieldKey, patch, updated, seq);
      if (submittedFolder !== null) {
        if (!fromRetry) {
          clearSubmittedDraftIfUnchanged(submittedFolder);
        }
        onClearOutputFolderError?.();
      }
      setFieldStatus(fieldKey, { kind: "saved" });
      if ("outputFormat" in patch) {
        setFieldStatus("bitrate", { kind: "idle" });
      }
    } catch (caught: unknown) {
      const rawError: CommandError = isSaveError(caught)
        ? caught
        : {
            code: "internal",
            message: "Melomae could not save your settings. Try again.",
            detail: String(caught),
          };
      const error: CommandError =
        rawError.code === "no_nvidia_gpu"
          ? { ...rawError, message: NO_NVIDIA_GPU_MESSAGE }
          : rawError;
      if (submittedFolder !== null) {
        const draftUnchanged = fromRetry
          ? folderEditRef.current === null
          : isSubmittedDraftUnchanged(submittedFolder);
        if (draftUnchanged) {
          if (!fromRetry) {
            updateFolderEdit(null);
          }
          setFieldStatus(fieldKey, {
            kind: "failed",
            error,
            retryPatch: { outputFolder: submittedFolder },
          });
          if (!fromRetry) {
            folderInputRef.current?.focus();
          }
        } else {
          setFieldStatus(fieldKey, { kind: "idle" });
        }
      } else {
        setFieldStatus(fieldKey, {
          kind: "failed",
          error,
          retryPatch: patch,
        });
      }
    }
  };

  const getFieldErrorState = (
    key: SettingsFieldKey,
  ): { error: CommandError; retryPatch: SettingsPatch | null } | null => {
    const status = fieldStatuses[key];
    if (status?.kind === "failed") {
      return { error: status.error, retryPatch: status.retryPatch };
    }
    if (status?.kind === "saving" && status.retryError !== undefined) {
      return { error: status.retryError, retryPatch: status.retryPatch ?? null };
    }
    return null;
  };

  const renderFieldError = (key: SettingsFieldKey) => {
    const state = getFieldErrorState(key);
    if (state === null) {
      return null;
    }
    const { error, retryPatch } = state;
    return (
      <FieldErrorBlock
        errorId={FIELD_ERROR_IDS[key]}
        error={error}
        hasRetry={retryPatch !== null}
        saving={isFieldSaving(key)}
        onRetry={() => {
          if (retryPatch !== null) {
            void applyPatch(retryPatch, { fromRetry: true, retryError: error });
          }
        }}
      />
    );
  };

  const handleBrowseFolder = async () => {
    if (
      fieldStatusesRef.current.outputFolder?.kind === "saving" ||
      pickerOpenRef.current
    ) {
      return;
    }
    pickerOpenRef.current = true;
    setPickingFolder(true);
    setPickerError(null);
    const draftAtOpen = folderEditRef.current?.draft ?? null;
    try {
      const picked = await pickOutputFolder(folderDraft.trim() || null);
      if (picked === null) {
        return;
      }
      updateFolderEdit({ draft: picked });
      clearFolderFailureIfIdle();
      void applyPatch({ outputFolder: picked });
    } catch (caught: unknown) {
      if ((folderEditRef.current?.draft ?? null) === draftAtOpen) {
        const error: CommandError = isSaveError(caught)
          ? caught
          : {
              code: "internal",
              message: "Melomae could not open the folder picker. Try again.",
              detail: String(caught),
            };
        setPickerError(error);
      }
    } finally {
      pickerOpenRef.current = false;
      setPickingFolder(false);
    }
  };

  const handleFolderSubmit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (!folderDirty || fieldStatusesRef.current.outputFolder?.kind === "saving") {
      return;
    }
    void applyPatch({ outputFolder: folderDraft.trim() });
  };

  const handleFolderKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === "Escape") {
      event.preventDefault();
      updateFolderEdit(null);
      clearFolderFailureIfIdle();
    }
  };

  const handleRestart = async () => {
    if (restarting || anyRunRunning || !onRestartApp) {
      return;
    }
    setRestarting(true);
    setRestartError(null);
    try {
      await onRestartApp();
    } catch (caught: unknown) {
      setRestartError(restartFailure(caught));
    } finally {
      setRestarting(false);
      restoreFocusIfLost(restartBtnRef.current, "#heading-settings");
    }
  };

  const deviceOptions: ReadonlyArray<SegmentedOption<DeviceSetting>> = [
    { value: "auto", label: "Auto" },
    { value: "cpu", label: "CPU" },
    { value: "gpu", label: "GPU", disabled: !device.gpuAvailable },
  ];

  const modelInfo = modelStatusInfo(model.state);
  const showBitrate = isLossyFormat(current.outputFormat);
  const currentBitrate = bitrateForFormat(current, current.outputFormat);
  const bitrateOptions: ReadonlyArray<SegmentedOption<string>> =
    isLossyFormat(current.outputFormat)
      ? BITRATE_CHOICES[current.outputFormat].map((kbps) => ({
          value: String(kbps),
          label: bitrateChoiceLabel(current.outputFormat as LossyFormat, kbps),
          ariaLabel: bitrateChoiceAriaLabel(
            current.outputFormat as LossyFormat,
            kbps,
          ),
        }))
      : [];

  return (
    <section className="screen" aria-labelledby="heading-settings">
      <header className="screen-header">
        <h1 id="heading-settings" className="screen-title" tabIndex={-1}>
          Settings
        </h1>
      </header>

      {current.invalidKeys.length > 0 ? (
        <div className="panel warn-banner" role="status">
          <div className="setting-meta-row">
            <StatusChip tone="warn" label="Stored value invalid" />
          </div>
          <p className="body-text">
            Defaults active: {formatInvalidKeys(current.invalidKeys)}
          </p>
        </div>
      ) : null}

      {pickerError !== null ? (
        <ErrorAlert error={pickerError} />
      ) : null}

      {restartError !== null ? (
        <ErrorAlert error={restartError} />
      ) : null}

      <section className="panel settings-panel" aria-labelledby="sec-appearance">
        <h2 id="sec-appearance" className="section-title settings-panel-title">
          Appearance
        </h2>
        <div className="settings-rows">
          <div className="setting-row-block">
            <div className="setting-row">
              <span id="label-theme" className="setting-label field-label">
                Theme
              </span>
              <div className="setting-control setting-control-theme">
                <span className="setting-chip-slot" aria-live="polite">
                  {renderFieldChip("theme")}
                </span>
                <SegmentedControl
                  id="setting-theme"
                  ariaLabelledBy="label-theme"
                  options={THEME_OPTIONS}
                  value={current.theme}
                  busy={isFieldSaving("theme")}
                  onChange={(next) => void applyPatch({ theme: next })}
                />
              </div>
            </div>
            {renderFieldError("theme")}
          </div>
        </div>
      </section>

      <section className="panel settings-panel" aria-labelledby="sec-output">
        <h2 id="sec-output" className="section-title settings-panel-title">
          Output
        </h2>
        <div className="settings-rows">
          <div className="setting-row-block">
            <form className="setting-row setting-folder-row" onSubmit={handleFolderSubmit}>
              <div className="setting-label label-with-tip">
                <label htmlFor="setting-output-folder" className="field-label">
                  Default output folder
                </label>
                <HelpTip
                  id="tip-output-folder"
                  label="Default output folder"
                  text="Mirrors the input folder tree. Input files stay unchanged."
                />
              </div>
              <div className="setting-control setting-folder-control">
                <span
                  className="setting-input-wrap"
                  onClick={() => folderInputRef.current?.focus()}
                >
                  <input
                    ref={folderInputRef}
                    id="setting-output-folder"
                    type="text"
                    className="field-input setting-folder-input mono"
                    aria-invalid={visibleFolderError !== null ? "true" : undefined}
                    aria-describedby={
                      visibleFolderError !== null
                        ? "tip-output-folder error-output-folder"
                        : "tip-output-folder"
                    }
                    value={folderDraft}
                    placeholder="Not set"
                    onChange={(event) => {
                      updateFolderEdit({ draft: event.target.value });
                      clearFolderFailureIfIdle();
                    }}
                    onKeyDown={handleFolderKeyDown}
                  />
                </span>
                <button
                  type="button"
                  className="btn"
                  aria-disabled={
                    isFieldSaving("outputFolder") || pickingFolder
                      ? "true"
                      : undefined
                  }
                  onClick={() => void handleBrowseFolder()}
                >
                  Browse
                </button>
                <button
                  type="submit"
                  className="btn setting-folder-save"
                  aria-live="polite"
                  aria-disabled={
                    !folderDirty || isFieldSaving("outputFolder")
                      ? "true"
                      : undefined
                  }
                >
                  {folderSaveLabel}
                </button>
              </div>
            </form>
            {visibleFolderErrorState !== null ? (
              <FieldErrorBlock
                errorId={FIELD_ERROR_IDS.outputFolder}
                error={visibleFolderErrorState.error}
                hasRetry={visibleFolderErrorState.retryPatch !== null}
                saving={isFieldSaving("outputFolder")}
                onRetry={() => {
                  if (visibleFolderErrorState.retryPatch !== null) {
                    void applyPatch(visibleFolderErrorState.retryPatch, {
                      fromRetry: true,
                      retryError: visibleFolderErrorState.error,
                    });
                  }
                }}
              />
            ) : null}
          </div>

          <div className="setting-row-block">
            <div className="setting-row">
              <span id="label-output-format" className="setting-label field-label">
                Output format
              </span>
              <div className="setting-control setting-control-format">
                <span className="setting-chip-slot" aria-live="polite">
                  {renderFieldChip("outputFormat")}
                </span>
                <span id="meta-output-format" className="muted-text mono setting-meta setting-format-meta">
                  {FORMAT_DETAILS[current.outputFormat]}
                </span>
                <SegmentedControl
                  id="setting-output-format"
                  ariaLabelledBy="label-output-format"
                  ariaDescribedBy="meta-output-format"
                  options={FORMAT_OPTIONS}
                  value={current.outputFormat}
                  busy={isFieldSaving("outputFormat")}
                  onChange={(next) => void applyPatch({ outputFormat: next })}
                />
              </div>
            </div>
            {renderFieldError("outputFormat")}
          </div>

          {showBitrate && currentBitrate !== null ? (
            <div className="setting-row-block">
              <div className="setting-row">
                <span id="label-bitrate" className="setting-label field-label">
                  Bitrate
                </span>
                <div className="setting-control setting-control-bitrate">
                  <span className="setting-chip-slot" aria-live="polite">
                    {renderFieldChip("bitrate")}
                  </span>
                  <SegmentedControl
                    id="setting-bitrate"
                    ariaLabelledBy="label-bitrate setting-bitrate-unit"
                    options={bitrateOptions}
                    value={String(currentBitrate)}
                    busy={isFieldSaving("bitrate")}
                    onChange={(next) => {
                      if (isLossyFormat(current.outputFormat)) {
                        void applyPatch(
                          bitratePatch(current.outputFormat, Number(next)),
                        );
                      }
                    }}
                  />
                  <span
                    id="setting-bitrate-unit"
                    className="muted-text mono setting-meta setting-bitrate-unit"
                  >
                    kb/s
                  </span>
                </div>
              </div>
              {renderFieldError("bitrate")}
            </div>
          ) : null}
        </div>
      </section>

      <section className="panel settings-panel" aria-labelledby="sec-restore">
        <h2 id="sec-restore" className="section-title settings-panel-title">
          Restore
        </h2>
        <div className="settings-rows">
          <div className="setting-row-block">
            <div className="setting-row">
              <div className="setting-label label-with-tip">
                <label htmlFor="setting-restore-default" className="field-label">
                  Restore by default
                </label>
                <HelpTip
                  id="tip-restore-default"
                  label="Restore by default"
                  text="If off, lets Melomae act as a music converter. No restoration step."
                />
              </div>
              <div className="setting-control">
                <span className="setting-chip-slot" aria-live="polite">
                  {renderFieldChip("restoreDefault")}
                </span>
                <input
                  id="setting-restore-default"
                  type="checkbox"
                  role="switch"
                  className="switch-input"
                  aria-describedby="tip-restore-default"
                  checked={current.restoreDefault}
                  aria-disabled={isFieldSaving("restoreDefault") ? "true" : undefined}
                  onChange={(event) => {
                    if (!isFieldSaving("restoreDefault")) {
                      void applyPatch({ restoreDefault: event.target.checked });
                    }
                  }}
                />
              </div>
            </div>
            {renderFieldError("restoreDefault")}
          </div>

          <div className="setting-row-block">
            <div className="setting-row">
              <span id="label-device" className="setting-label field-label">
                Device
              </span>
              <div className="setting-control setting-control-device">
                <span className="setting-chip-slot" aria-live="polite">
                  {renderFieldChip("device")}
                </span>
                {device.gpuAvailable ? (
                  <StatusChip tone="ok" label="GPU ready" />
                ) : !device.nvidiaGpu ? (
                  <StatusChip tone="muted" label="No NVIDIA GPU" />
                ) : null}
                <SegmentedControl
                  id="setting-device"
                  ariaLabelledBy="label-device"
                  options={deviceOptions}
                  value={current.device}
                  busy={isFieldSaving("device")}
                  onChange={(next) => void applyPatch({ device: next })}
                />
              </div>
            </div>
            {renderFieldError("device")}
          </div>

          <div className="setting-row-block">
            <div className="setting-row">
              <span className="setting-label field-label">Model</span>
              <div className="setting-control">
                {model.state !== "ready" ? (
                  <button
                    type="button"
                    className="disclosure-inline-btn"
                    aria-expanded={modelDetailsOpen}
                    aria-controls="model-details"
                    onClick={() => setModelDetailsOpen((open) => !open)}
                  >
                    Details
                  </button>
                ) : null}
                <StatusChip tone={modelInfo.tone} label={modelInfo.label} />
              </div>
            </div>
            {model.state !== "ready" && modelDetailsOpen ? (
              <pre id="model-details" className="detail-pre mono setting-detail-pre">
                {[
                  model.path ? `Path: ${model.path}` : null,
                  `Expected SHA-256: ${model.expectedSha256}`,
                  model.actualSha256
                    ? `Actual SHA-256: ${model.actualSha256}`
                    : null,
                ]
                  .filter((line): line is string => line !== null)
                  .join("\n")}
              </pre>
            ) : null}
          </div>

          {onOpenNvidiaSetup ? (
            <div className="setting-row">
              <span className="setting-label field-label">GPU setup</span>
              <div className="setting-control">
                {!device.nvidiaGpu ? (
                  <StatusChip tone="muted" label="No NVIDIA GPU" />
                ) : (
                  <>
                    {cuda ? (
                      <StatusChip
                        tone={gpuSetupStatusInfo(cuda).tone}
                        label={gpuSetupStatusInfo(cuda).label}
                      />
                    ) : null}
                    {cuda?.restartNeeded ? (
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
                    {cuda && cuda.agreements.length === 0 && cuda.otherComponents.length === 0 ? null : (
                      <button
                        ref={setUpGpuBtnRef}
                        type="button"
                        className="btn"
                        onClick={onOpenNvidiaSetup}
                      >
                        Set up GPU
                      </button>
                    )}
                  </>
                )}
              </div>
            </div>
          ) : null}
        </div>
      </section>

      <section className="panel settings-panel" aria-labelledby="sec-playback">
        <h2 id="sec-playback" className="section-title settings-panel-title">
          Playback
        </h2>
        <div className="settings-rows">
          <div className="setting-row-block">
            <div className="setting-row">
              <label htmlFor="setting-volume-matching" className="setting-label field-label">
                Equal loudness when comparing
              </label>
              <div className="setting-control">
                <span className="setting-chip-slot" aria-live="polite">
                  {renderFieldChip("volumeMatching")}
                </span>
                <input
                  id="setting-volume-matching"
                  type="checkbox"
                  role="switch"
                  className="switch-input"
                  checked={current.volumeMatching}
                  aria-disabled={isFieldSaving("volumeMatching") ? "true" : undefined}
                  onChange={(event) => {
                    if (!isFieldSaving("volumeMatching")) {
                      void applyPatch({ volumeMatching: event.target.checked });
                    }
                  }}
                />
              </div>
            </div>
            {renderFieldError("volumeMatching")}
          </div>
        </div>
      </section>

      {onOpenAbout ? (
        <section className="panel settings-panel" aria-labelledby="sec-about">
          <h2 id="sec-about" className="section-title settings-panel-title">
            About
          </h2>
          <div className="settings-rows">
            <div className="setting-row">
              <span className="setting-label field-label">Melomae</span>
              <div className="setting-control">
                <span className="muted-text mono tabular setting-meta">
                  {version}
                </span>
                <button
                  type="button"
                  className="btn"
                  onClick={onOpenAbout}
                >
                  About
                </button>
              </div>
            </div>
          </div>
        </section>
      ) : null}
    </section>
  );
}

export function SettingsScreen() {
  const {
    appState,
    saveSettings,
    navigate,
    outputFolderError,
    outputFolderCheckVisible,
    clearOutputFolderError,
    restartApp,
  } = useApp();
  if (appState === null) {
    return (
      <section className="screen" aria-labelledby="heading-settings">
        <header className="screen-header">
          <h1 id="heading-settings" className="screen-title" tabIndex={-1}>
            Settings
          </h1>
        </header>
        <p className="body-text">Loading</p>
      </section>
    );
  }
  return (
    <SettingsForm
      settings={appState.settings}
      device={appState.device}
      model={appState.model}
      cuda={appState.cuda}
      anyRunRunning={hasRestartBlockingRun(appState.running)}
      onSave={saveSettings}
      onOpenNvidiaSetup={() => navigate("nvidia-setup")}
      onRestartApp={restartApp}
      onOpenAbout={() => navigate("about")}
      outputFolderStatusError={outputFolderError}
      outputFolderCheckVisible={outputFolderCheckVisible}
      onClearOutputFolderError={clearOutputFolderError}
      onValidateOutputFolder={(path) => commands.validateOutputFolder(path)}
    />
  );
}
