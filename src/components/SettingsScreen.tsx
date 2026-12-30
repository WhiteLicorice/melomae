import { useState, type FormEvent } from "react";

import type {
  CommandError,
  DeviceSetting,
  DeviceView,
  ModelState,
  ModelView,
  OutputFormatView,
  SettingsPatch,
  SettingsView,
} from "../bindings";
import { HelpTip } from "./HelpTip";

interface SettingsScreenProps {
  settings: SettingsView;
  device: DeviceView;
  model: ModelView;
  onSave: (patch: SettingsPatch) => Promise<SettingsView>;
}

type SaveStatus =
  | { kind: "idle" }
  | { kind: "saving" }
  | { kind: "saved" }
  | { kind: "failed"; error: CommandError };

const INVALID_KEY_LABELS: Record<string, string> = {
  output_folder: "Default output folder",
  output_format: "Output format",
  restore_default: "Restore by default",
  device: "Device",
  volume_matching: "Match compare volume",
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

function deviceLabel(device: DeviceSetting): string {
  switch (device) {
    case "auto":
      return "Auto";
    case "cpu":
      return "CPU";
    case "gpu":
      return "GPU";
  }
}

function modelStatusInfo(state: ModelState): {
  label: string;
  symbol: string;
  tone: "ok" | "danger";
} {
  switch (state) {
    case "ready":
      return { label: "Model ready", symbol: "●", tone: "ok" };
    case "wrong_hash":
      return { label: "Hash mismatch", symbol: "✕", tone: "danger" };
    case "missing":
      return { label: "Model missing", symbol: "✕", tone: "danger" };
  }
}

function formatInvalidKeys(keys: string[]): string {
  return keys.map((key) => INVALID_KEY_LABELS[key] ?? key).join(", ");
}

export function SettingsScreen({
  settings,
  device,
  model,
  onSave,
}: SettingsScreenProps) {
  const [current, setCurrent] = useState<SettingsView>(settings);
  const [folderDraft, setFolderDraft] = useState(settings.outputFolder ?? "");
  const [saveStatus, setSaveStatus] = useState<SaveStatus>({ kind: "idle" });

  const applyPatch = async (patch: SettingsPatch): Promise<void> => {
    setSaveStatus({ kind: "saving" });
    try {
      const updated = await onSave(patch);
      setCurrent(updated);
      setFolderDraft(updated.outputFolder ?? "");
      setSaveStatus({ kind: "saved" });
    } catch (caught: unknown) {
      const error: CommandError = isSaveError(caught)
        ? caught
        : {
            code: "internal",
            message: "Melomae could not save your settings. Try again.",
            detail: String(caught),
          };
      setSaveStatus({ kind: "failed", error });
    }
  };

  const handleFolderSubmit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const trimmed = folderDraft.trim();
    void applyPatch({ outputFolder: trimmed });
  };

  const modelInfo = modelStatusInfo(model.state);

  return (
    <section className="screen" aria-labelledby="heading-settings">
      <header className="screen-header">
        <h1 id="heading-settings" className="screen-title" tabIndex={-1}>
          Settings
        </h1>
      </header>

      <div className="settings-status-row" aria-live="polite">
        {saveStatus.kind === "saving" ? (
          <span className="status-chip status-chip-muted">
            <span aria-hidden="true">◌</span> Saving
          </span>
        ) : saveStatus.kind === "saved" ? (
          <span className="status-chip status-chip-ok">
            <span aria-hidden="true">●</span> Saved
          </span>
        ) : null}
      </div>

      {current.invalidKeys.length > 0 ? (
        <div className="panel warn-banner" role="status">
          <div className="status-value">
            <span className="status-chip status-chip-warn">
              <span aria-hidden="true">▲</span> Stored value invalid
            </span>
          </div>
          <p className="body-text">
            Defaults active: {formatInvalidKeys(current.invalidKeys)}
          </p>
        </div>
      ) : null}

      {saveStatus.kind === "failed" ? (
        <div className="panel error-banner" role="alert">
          <p className="body-text">{saveStatus.error.message}</p>
          <details className="disclosure">
            <summary className="disclosure-summary">Details</summary>
            <pre className="detail-pre mono">{saveStatus.error.detail}</pre>
          </details>
        </div>
      ) : null}

      <section className="panel settings-section" aria-labelledby="sec-output">
        <h2 id="sec-output" className="section-title">
          Output
        </h2>
        <form className="field-group" onSubmit={handleFolderSubmit}>
          <div className="label-with-tip">
            <label htmlFor="setting-output-folder" className="field-label">
              Default output folder
            </label>
            <HelpTip
              id="tip-output-folder"
              label="Default output folder"
              text="Mirrors the input folder tree. Input files stay unchanged."
            />
          </div>
          <div className="field-row">
            <input
              id="setting-output-folder"
              type="text"
              className="field-input field-input-grow mono"
              aria-describedby="tip-output-folder"
              value={folderDraft}
              placeholder="Not set"
              onChange={(event) => setFolderDraft(event.target.value)}
            />
            <button
              type="submit"
              className="btn btn-primary"
              disabled={saveStatus.kind === "saving"}
            >
              Save folder
            </button>
          </div>
        </form>

        <div className="field-group">
          <label htmlFor="setting-output-format" className="field-label">
            Output format
          </label>
          <select
            id="setting-output-format"
            className="field-select"
            value={current.outputFormat}
            disabled={saveStatus.kind === "saving"}
            onChange={(event) =>
              void applyPatch({
                outputFormat: event.target.value as OutputFormatView,
              })
            }
          >
            <option value="flac">FLAC (24-bit, 44.1 kHz)</option>
            <option value="wav">WAV (32-bit float, 44.1 kHz)</option>
            <option value="opus">Opus (Ogg, 48 kHz, 256 kb/s)</option>
          </select>
        </div>
      </section>

      <section className="panel settings-section" aria-labelledby="sec-restore">
        <h2 id="sec-restore" className="section-title">
          Restore
        </h2>
        <div className="switch-row">
          <div className="label-with-tip">
            <label htmlFor="setting-restore-default" className="field-label">
              Restore by default
            </label>
            <HelpTip
              id="tip-restore-default"
              label="Restore by default"
              text="Off encodes and keeps tags without generated detail."
            />
          </div>
          <input
            id="setting-restore-default"
            type="checkbox"
            role="switch"
            className="switch-input"
            aria-describedby="tip-restore-default"
            checked={current.restoreDefault}
            disabled={saveStatus.kind === "saving"}
            onChange={(event) =>
              void applyPatch({ restoreDefault: event.target.checked })
            }
          />
        </div>

        <div className="field-group">
          <label htmlFor="setting-device" className="field-label">
            Device
          </label>
          <select
            id="setting-device"
            className="field-select"
            value={current.device}
            disabled={saveStatus.kind === "saving"}
            onChange={(event) =>
              void applyPatch({ device: event.target.value as DeviceSetting })
            }
          >
            <option value="auto">Auto</option>
            <option value="cpu">CPU</option>
            <option value="gpu">GPU</option>
          </select>
        </div>
      </section>

      <section className="panel settings-section" aria-labelledby="sec-playback">
        <h2 id="sec-playback" className="section-title">
          Playback
        </h2>
        <div className="switch-row">
          <label htmlFor="setting-volume-matching" className="field-label">
            Match compare volume
          </label>
          <input
            id="setting-volume-matching"
            type="checkbox"
            role="switch"
            className="switch-input"
            checked={current.volumeMatching}
            disabled={saveStatus.kind === "saving"}
            onChange={(event) =>
              void applyPatch({ volumeMatching: event.target.checked })
            }
          />
        </div>
      </section>

      <section className="panel settings-section" aria-labelledby="sec-status">
        <h2 id="sec-status" className="section-title">
          System status
        </h2>
        <dl className="status-list">
          <div className="status-item">
            <dt className="label-text">Device</dt>
            <dd className="status-value">
              <span className="body-text">{deviceLabel(device.configured)}</span>
              <span
                className={
                  device.gpuAvailable
                    ? "status-chip status-chip-ok"
                    : "status-chip status-chip-muted"
                }
              >
                <span aria-hidden="true">
                  {device.gpuAvailable ? "●" : "○"}
                </span>{" "}
                {device.gpuAvailable ? "GPU ready" : "No GPU"}
              </span>
            </dd>
          </div>
          <div className="status-item">
            <dt className="label-text">Model</dt>
            <dd className="status-value">
              <span
                className={
                  modelInfo.tone === "ok"
                    ? "status-chip status-chip-ok"
                    : "status-chip status-chip-danger"
                }
              >
                <span aria-hidden="true">{modelInfo.symbol}</span>{" "}
                {modelInfo.label}
              </span>
            </dd>
            {model.state !== "ready" ? (
              <dd className="muted-text">
                <details className="disclosure">
                  <summary className="disclosure-summary">Details</summary>
                  <pre className="detail-pre mono">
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
                </details>
              </dd>
            ) : null}
          </div>
        </dl>
      </section>
    </section>
  );
}
