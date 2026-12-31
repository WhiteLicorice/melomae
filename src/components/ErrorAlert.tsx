// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import { useState } from "react";

import type { CommandError, LinkId } from "../bindings";
import { commands } from "../bridge/client";
import { hasExtraErrorDetail, toCommandError } from "../bridge/errors";
import type { SetupCommandError } from "../bridge/setupClient";

export interface ErrorAlertProps {
  error: CommandError | SetupCommandError;
  title?: string;
  titleId?: string;
  onRetry?: () => void;
  retryLabel?: string;
  retryVariant?: "primary" | "secondary" | "link";
  onOpenLink?: (link: LinkId) => Promise<void> | void;
}

export function ErrorAlert({
  error,
  title,
  titleId = "heading-error",
  onRetry,
  retryLabel = "Try again",
  retryVariant = "primary",
  onOpenLink,
}: ErrorAlertProps) {
  const [openError, setOpenError] = useState<string | null>(null);
  const showDetails = hasExtraErrorDetail(error);
  const isSystemRuntime = error.code === "system_runtime_missing";

  const openMicrosoft = () => {
    setOpenError(null);
    const open =
      onOpenLink ??
      ((link: LinkId) => commands.openLink(link));
    void Promise.resolve()
      .then(() => open("vcRedist"))
      .catch((caught: unknown) => {
        setOpenError(
          toCommandError(
            caught,
            "Melomae could not open the link. Check that a browser is installed, and try again.",
          ).message,
        );
      });
  };

  const retryClass =
    retryVariant === "link"
      ? "link-btn"
      : retryVariant === "secondary" || isSystemRuntime
        ? "btn"
        : "btn btn-primary";

  const actions =
    isSystemRuntime || onRetry !== undefined ? (
      <div className="error-actions">
        {isSystemRuntime ? (
          <button
            type="button"
            className="btn btn-primary"
            onClick={openMicrosoft}
          >
            Get it from Microsoft
          </button>
        ) : null}
        {onRetry !== undefined ? (
          <button type="button" className={retryClass} onClick={onRetry}>
            {retryLabel}
          </button>
        ) : null}
      </div>
    ) : null;

  const body = (
    <>
      {title !== undefined ? (
        <h1 id={titleId} className="screen-title" tabIndex={-1}>
          {title}
        </h1>
      ) : null}
      <p className="body-text" role="alert">
        {error.message}
      </p>
      {actions}
      {openError !== null ? (
        <p className="body-text" role="alert">
          {openError}
        </p>
      ) : null}
      {showDetails ? (
        <details className="disclosure">
          <summary className="disclosure-summary">Details</summary>
          <pre className="detail-pre mono">{error.detail}</pre>
        </details>
      ) : null}
    </>
  );

  if (title !== undefined) {
    return (
      <section
        className="panel error-banner"
        aria-labelledby={titleId}
        data-testid={isSystemRuntime ? "system-runtime-alert" : undefined}
      >
        {body}
      </section>
    );
  }

  return (
    <div
      className="panel error-banner"
      data-testid={isSystemRuntime ? "system-runtime-alert" : undefined}
    >
      {body}
    </div>
  );
}
