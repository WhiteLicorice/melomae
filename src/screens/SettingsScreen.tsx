import { useRef, useState, type FormEvent, type KeyboardEvent } from "react";

import { version } from "../../package.json";
import type {
  CommandError,
  CudaView,
  DeviceSetting,
  DeviceView,
  ModelState,
  ModelView,
  OutputFormatView,
  SettingsPatch,
  SettingsView,
} from "../bindings";
import { useApp } from "../bridge/AppStateProvider";
import { hasExtraErrorDetail } from "../bridge/errors";
import { NO_NVIDIA_GPU_MESSAGE } from "../bridge/setupClient";
import { ErrorAlert } from "../components/ErrorAlert";
import { HelpTip } from "../components/HelpTip";
import {
  SegmentedControl,
  type SegmentedOption,
} from "../components/SegmentedControl";
import { StatusChip, type StatusTone } from "../components/StatusChip";
import { pickOutputFolder } from "./restore/triageModel";
import "./SettingsScreen.css";

interface SettingsFormProps {
  settings: SettingsView;
  device: DeviceView;
  model: ModelView;
  cuda?: CudaView;
  onSave: (patch: SettingsPatch) => Promise<SettingsView>;
  onOpenNvidiaSetup?: () => void;
  onOpenAbout?: () => void;
  outputFolderStatusError?: CommandError | null;
  outputFolderCheckVisible?: boolean;
  onClearOutputFolderError?: () => void;
}

type SettingsFieldKey =
  | "outputFolder"
  | "outputFormat"
  | "restoreDefault"
  | "device"
  | "volumeMatching";

type FieldSaveStatus =
  | { kind: "idle" }
  | { kind: "saving" }
  | { kind: "saved" }
  | { kind: "failed"; error: CommandError; retryPatch: SettingsPatch };

type PickerErrorState = CommandError | null;

const INVALID_KEY_LABELS: Record<string, string> = {
  output_folder: "Default output folder",
  output_format: "Output format",
  restore_default: "Restore by default",
  device: "Device",
  volume_matching: "Equal loudness when comparing",
};

const FORMAT_OPTIONS: ReadonlyArray<SegmentedOption<OutputFormatView>> = [
  { value: "flac", label: "FLAC" },
  { value: "wav", label: "WAV" },
  { value: "opus", label: "Opus" },
];

const FORMAT_DETAILS: Record<OutputFormatView, string> = {
  flac: "24-bit, 44.1 kHz",
  wav: "32-bit float, 44.1 kHz",
  opus: "Ogg, 48 kHz, 256 kb/s",
};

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
  if (cuda.installed) {
    return { label: "Installed", tone: "ok" };
  }
  if (cuda.consent === "declined") {
    return { label: "Declined", tone: "muted" };
  }
  if (cuda.consent === "accepted") {
    return { label: "Accepted", tone: "ok" };
  }
  return { label: "Not set up", tone: "muted" };
}

export function SettingsForm({
  settings,
  device,
  model,
  cuda,
  onSave,
  onOpenNvidiaSetup,
  onOpenAbout,
  outputFolderStatusError = null,
  outputFolderCheckVisible = false,
  onClearOutputFolderError,
}: SettingsFormProps) {
  const [localOverride, setLocalOverride] = useState<{
    base: SettingsView;
    value: SettingsView;
  } | null>(null);
  const [folderEdit, setFolderEdit] = useState<{ draft: string } | null>(null);
  const [folderError, setFolderError] = useState<CommandError | null>(null);
  const [pickerError, setPickerError] = useState<PickerErrorState>(null);
  const [fieldStatuses, setFieldStatuses] = useState<
    Partial<Record<SettingsFieldKey, FieldSaveStatus>>
  >({});
  const [pickingFolder, setPickingFolder] = useState(false);
  const [modelDetailsOpen, setModelDetailsOpen] = useState(false);
  const folderInputRef = useRef<HTMLInputElement | null>(null);
  const folderEditRef = useRef<{ draft: string } | null>(null);
  const pickerOpenRef = useRef(false);

  const current =
    localOverride !== null && localOverride.base === settings
      ? localOverride.value
      : settings;
  const folderDraft =
    folderEdit !== null ? folderEdit.draft : (current.outputFolder ?? "");
  const savedFolder = (current.outputFolder ?? "").trim();
  const folderDirty = folderDraft.trim() !== savedFolder;
  const isSaving = Object.values(fieldStatuses).some(
    (entry) => entry?.kind === "saving",
  );
  const visibleFolderError =
    folderError ?? (folderDirty ? null : outputFolderStatusError);

  const setFieldStatus = (key: SettingsFieldKey, next: FieldSaveStatus) => {
    setFieldStatuses((prev) => ({ ...prev, [key]: next }));
  };

  const renderFieldChip = (key: SettingsFieldKey) => {
    const status = fieldStatuses[key];
    if (status?.kind === "saving") {
      return <StatusChip tone="muted" shape="open-dot" label="Saving" />;
    }
    if (status?.kind === "saved") {
      return <StatusChip tone="ok" label="Saved" />;
    }
    if (status?.kind === "failed") {
      return <StatusChip tone="danger" label="Failed" />;
    }
    if (
      key === "outputFolder" &&
      outputFolderCheckVisible &&
      visibleFolderError === null
    ) {
      return <StatusChip tone="muted" shape="open-dot" label="Checking" />;
    }
    return null;
  };

  const renderFieldError = (key: SettingsFieldKey) => {
    const status = fieldStatuses[key];
    if (status?.kind !== "failed") {
      return null;
    }
    return (
      <div id={`error-${key}`} className="setting-field-error">
        <div className="setting-field-error-row">
          <p className="field-error-text" role="alert">
            {status.error.message}
          </p>
          <button
            type="button"
            className="btn"
            aria-disabled={isSaving ? "true" : undefined}
            onClick={() => {
              if (!isSaving) {
                void applyPatch(status.retryPatch);
              }
            }}
          >
            Try again
          </button>
        </div>
        {hasExtraErrorDetail(status.error) ? (
          <details className="disclosure">
            <summary className="disclosure-summary">Details</summary>
            <pre className="detail-pre mono">{status.error.detail}</pre>
          </details>
        ) : null}
      </div>
    );
  };

  const updateFolderEdit = (next: { draft: string } | null) => {
    folderEditRef.current = next;
    setFolderEdit(next);
  };

  const isSubmittedDraftUnchanged = (submitted: string) =>
    folderEditRef.current !== null &&
    folderEditRef.current.draft.trim() === submitted;

  const clearSubmittedDraftIfUnchanged = (submitted: string) => {
    if (isSubmittedDraftUnchanged(submitted)) {
      updateFolderEdit(null);
    }
  };

  const patchFieldKey = (patch: SettingsPatch): SettingsFieldKey => {
    if ("outputFolder" in patch) return "outputFolder";
    if ("outputFormat" in patch) return "outputFormat";
    if ("restoreDefault" in patch) return "restoreDefault";
    if ("device" in patch) return "device";
    return "volumeMatching";
  };

  const applyPatch = async (patch: SettingsPatch): Promise<void> => {
    const fieldKey = patchFieldKey(patch);
    const isFolderPatch = fieldKey === "outputFolder";
    const submittedFolder = isFolderPatch ? (patch.outputFolder ?? "") : null;
    setPickerError(null);
    if (isFolderPatch) {
      setFolderError(null);
    }
    setFieldStatus(fieldKey, { kind: "saving" });
    try {
      const updated = await onSave(patch);
      setLocalOverride({ base: settings, value: updated });
      if (submittedFolder !== null) {
        clearSubmittedDraftIfUnchanged(submittedFolder);
        onClearOutputFolderError?.();
      }
      setFieldStatus(fieldKey, { kind: "saved" });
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
        if (isSubmittedDraftUnchanged(submittedFolder)) {
          updateFolderEdit(null);
          setFolderError(error);
          folderInputRef.current?.focus();
        }
        setFieldStatus(fieldKey, { kind: "idle" });
      } else {
        setFieldStatus(fieldKey, {
          kind: "failed",
          error,
          retryPatch: patch,
        });
      }
    }
  };

  const handleBrowseFolder = async () => {
    if (isSaving || pickerOpenRef.current) {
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
      setFolderError(null);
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
    if (!folderDirty || isSaving) {
      return;
    }
    void applyPatch({ outputFolder: folderDraft.trim() });
  };

  const handleFolderKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === "Escape") {
      event.preventDefault();
      updateFolderEdit(null);
      setFolderError(null);
    }
  };

  const deviceOptions: ReadonlyArray<SegmentedOption<DeviceSetting>> = [
    { value: "auto", label: "Auto" },
    { value: "cpu", label: "CPU" },
    { value: "gpu", label: "GPU", disabled: !device.gpuAvailable },
  ];

  const modelInfo = modelStatusInfo(model.state);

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

      <section className="panel settings-panel" aria-labelledby="sec-output">
        <h2 id="sec-output" className="section-title settings-panel-title">
          Output
        </h2>
        <div className="settings-rows">
          <div className="setting-row-block">
            <form className="setting-row" onSubmit={handleFolderSubmit}>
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
                      setFolderError(null);
                    }}
                    onKeyDown={handleFolderKeyDown}
                  />
                </span>
                <button
                  type="button"
                  className="btn"
                  aria-disabled={isSaving || pickingFolder ? "true" : undefined}
                  onClick={() => void handleBrowseFolder()}
                >
                  Browse
                </button>
                <button
                  type="submit"
                  className="btn"
                  disabled={!folderDirty}
                  aria-disabled={isSaving ? "true" : undefined}
                >
                  Save folder
                </button>
                <span aria-live="polite">{renderFieldChip("outputFolder")}</span>
              </div>
            </form>
            {visibleFolderError !== null ? (
              <div id="error-output-folder" className="setting-field-error">
                <p className="field-error-text" role="alert">
                  {visibleFolderError.message}
                </p>
                {hasExtraErrorDetail(visibleFolderError) ? (
                  <details className="disclosure">
                    <summary className="disclosure-summary">Details</summary>
                    <pre className="detail-pre mono">{visibleFolderError.detail}</pre>
                  </details>
                ) : null}
              </div>
            ) : null}
          </div>

          <div className="setting-row-block">
            <div className="setting-row">
              <span id="label-output-format" className="setting-label field-label">
                Output format
              </span>
              <div className="setting-control">
                <span id="meta-output-format" className="muted-text mono setting-meta">
                  {FORMAT_DETAILS[current.outputFormat]}
                </span>
                <SegmentedControl
                  id="setting-output-format"
                  ariaLabelledBy="label-output-format"
                  ariaDescribedBy="meta-output-format"
                  options={FORMAT_OPTIONS}
                  value={current.outputFormat}
                  busy={isSaving}
                  onChange={(next) => void applyPatch({ outputFormat: next })}
                />
                <span aria-live="polite">{renderFieldChip("outputFormat")}</span>
              </div>
            </div>
            {renderFieldError("outputFormat")}
          </div>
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
                  text="When off, Melomae only converts the file."
                />
              </div>
              <div className="setting-control">
                <span aria-live="polite">{renderFieldChip("restoreDefault")}</span>
                <input
                  id="setting-restore-default"
                  type="checkbox"
                  role="switch"
                  className="switch-input"
                  aria-describedby="tip-restore-default"
                  checked={current.restoreDefault}
                  aria-disabled={isSaving ? "true" : undefined}
                  onChange={(event) => {
                    if (!isSaving) {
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
              <div className="setting-control">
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
                  busy={isSaving}
                  onChange={(next) => void applyPatch({ device: next })}
                />
                <span aria-live="polite">{renderFieldChip("device")}</span>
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
                    <button
                      type="button"
                      className="btn"
                      onClick={onOpenNvidiaSetup}
                    >
                      Set up GPU
                    </button>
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
                <span aria-live="polite">{renderFieldChip("volumeMatching")}</span>
                <input
                  id="setting-volume-matching"
                  type="checkbox"
                  role="switch"
                  className="switch-input"
                  checked={current.volumeMatching}
                  aria-disabled={isSaving ? "true" : undefined}
                  onChange={(event) => {
                    if (!isSaving) {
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
      onSave={saveSettings}
      onOpenNvidiaSetup={() => navigate("nvidia-setup")}
      onOpenAbout={() => navigate("about")}
      outputFolderStatusError={outputFolderError}
      outputFolderCheckVisible={outputFolderCheckVisible}
      onClearOutputFolderError={clearOutputFolderError}
    />
  );
}
