// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import type { CommandError, OutputFolderView } from "../bindings";

export function isOutputFolderError(error: CommandError): boolean {
  return (
    error.code === "output_folder_invalid" ||
    error.code === "output_folder_unusable"
  );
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
    detail: "",
  };
}
