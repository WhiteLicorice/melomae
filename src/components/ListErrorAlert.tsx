// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import type { CommandError } from "../bindings";
import { ErrorAlert } from "./ErrorAlert";

export interface ListErrorAlertProps {
  error: CommandError | null;
  onRetry: () => void;
  retryLabel?: string;
}

/**
 * Shared alert for list read errors (`jobsError` in Queue, `triageError` in Restore).
 * Renders nothing when `error` is null.
 */
export function ListErrorAlert({
  error,
  onRetry,
  retryLabel = "Try again",
}: ListErrorAlertProps) {
  if (error === null) {
    return null;
  }
  return (
    <ErrorAlert error={error} onRetry={onRetry} retryLabel={retryLabel} />
  );
}
