import type { CommandError, OutputFolderView } from "../bindings";

const BRIDGE_FOLDER_MESSAGE_PREFIXES = [
  "The output folder ",
  "Melomae cannot write in the output folder ",
  "The drive for the output folder ",
  "The disk that holds the output folder ",
  "Melomae could not remove its test file ",
  "The saved output folder ",
] as const;

export function isOutputFolderError(error: CommandError): boolean {
  return (
    error.code === "output_folder_invalid" ||
    error.code === "output_folder_unusable"
  );
}

export function isBridgeOutputFolderMessage(text: string): boolean {
  return BRIDGE_FOLDER_MESSAGE_PREFIXES.some((prefix) =>
    text.startsWith(prefix),
  );
}

/**
 * Promote `detail` into `message` when `setSettings` or `startBatch` fails
 * with an output folder error whose `detail` holds the bridge message naming
 * the folder (OF-report.md section 1.2).
 */
export function normalizeOutputFolderError(error: CommandError): CommandError {
  if (isOutputFolderError(error) && isBridgeOutputFolderMessage(error.detail)) {
    return { ...error, message: error.detail };
  }
  return error;
}

export function isOutputFolderView(value: unknown): value is OutputFolderView {
  return (
    typeof value === "object" &&
    value !== null &&
    "path" in value &&
    typeof (value as { path: unknown }).path === "string" &&
    "ok" in value &&
    typeof (value as { ok: unknown }).ok === "boolean" &&
    "message" in value &&
    typeof (value as { message: unknown }).message === "string"
  );
}

export function outputFolderViewToError(view: OutputFolderView): CommandError {
  const code =
    view.reason === "no_write_access" ||
    view.reason === "disk_full" ||
    view.reason === "cleanup_failed"
      ? "output_folder_unusable"
      : "output_folder_invalid";
  return {
    code,
    message: view.message,
    detail: view.message,
  };
}
