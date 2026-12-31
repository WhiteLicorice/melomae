import type { CommandError } from "../bindings";
import { hasExtraErrorDetail } from "../bridge/errors";
import type { SetupCommandError } from "../bridge/setupClient";

export interface ErrorAlertProps {
  error: CommandError | SetupCommandError;
  title?: string;
  titleId?: string;
  onRetry?: () => void;
  retryLabel?: string;
  retryVariant?: "primary" | "secondary" | "link";
}

export function ErrorAlert({
  error,
  title,
  titleId = "heading-error",
  onRetry,
  retryLabel = "Try again",
  retryVariant = "primary",
}: ErrorAlertProps) {
  const showDetails = hasExtraErrorDetail(error);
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
      {onRetry !== undefined ? (
        <div className="error-actions">
          <button
            type="button"
            className={
              retryVariant === "link"
                ? "link-btn"
                : retryVariant === "secondary"
                  ? "btn"
                  : "btn btn-primary"
            }
            onClick={onRetry}
          >
            {retryLabel}
          </button>
        </div>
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
      <section className="panel error-banner" aria-labelledby={titleId}>
        {body}
      </section>
    );
  }

  return <div className="panel error-banner">{body}</div>;
}
