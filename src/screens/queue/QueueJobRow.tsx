import { useState } from "react";

import { HelpTip } from "../../components/HelpTip";
import { StatusChip } from "../../components/StatusChip";
import { verdictDisplay, type QueueJobItem } from "./queueModel";

interface QueueJobRowProps {
  item: QueueJobItem;
  onCancel: (jobId: number) => void;
  onRetry: (jobId: number) => void;
  onOpenLocation: (jobId: number, path: string) => void;
  locationError: string | null;
}

export function QueueJobRow({
  item,
  onCancel,
  onRetry,
  onOpenLocation,
  locationError,
}: QueueJobRowProps) {
  const [copied, setCopied] = useState(false);
  const verdict = item.verdict ? verdictDisplay(item.verdict) : null;
  const fallbackDetail = item.deviceChip?.fallbackDetail ?? null;
  const technicalDetail = item.errorDetail ?? fallbackDetail;

  const handleCopy = () => {
    if (!technicalDetail || !navigator.clipboard?.writeText) {
      return;
    }
    void navigator.clipboard.writeText(technicalDetail).then(() => {
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1500);
    });
  };

  const isFailed = item.bucket === "failed";
  const isWaiting = item.bucket === "waiting";
  const isCancelled = item.bucket === "cancelled";

  return (
    <article
      className={
        isFailed
          ? "queue-row queue-row-failed"
          : isWaiting
            ? "queue-row queue-row-waiting"
            : "queue-row"
      }
      data-job-id={item.id}
      data-virtual-job=""
      tabIndex={-1}
      aria-label={item.fileName}
    >
      <div className="queue-row-main">
        <div className="queue-row-primary">
          <span className="queue-row-name" title={item.fileName}>
            {item.fileName}
          </span>
          <div className="queue-row-meta">
            {isCancelled ? (
              <span className="status-chip status-chip-muted">
                <span aria-hidden="true">⊘</span> {item.stageLabel}
              </span>
            ) : (
              <StatusChip tone={item.tone} shape={item.shape} label={item.stageLabel} />
            )}
            {item.deviceChip && !isWaiting ? (
              <StatusChip
                tone={item.deviceChip.tone}
                shape={item.deviceChip.shape}
                label={item.deviceChip.label}
              />
            ) : null}
            {item.formatLabel ? (
              <span className="queue-meta-text tabular">{item.formatLabel}</span>
            ) : null}
            {verdict ? (
              <span className="queue-meta-text">
                <span aria-hidden="true">{verdict.shape}</span> {verdict.label}
              </span>
            ) : null}
            {item.clamped > 0 ? (
              <span className="label-with-tip">
                <StatusChip
                  tone="warn"
                  shape="triangle"
                  label={`${item.clamped.toLocaleString()} clamped`}
                />
                <HelpTip
                  id={`tip-clamped-${item.id}`}
                  label="Clamped samples"
                  text="Samples outside ±1.0 were limited to fit the integer output format."
                />
              </span>
            ) : null}
            {item.unsupportedFields.length > 0 ? (
              <span className="label-with-tip">
                <StatusChip
                  tone="warn"
                  shape="triangle"
                  label={`${item.unsupportedFields.length} tag fields`}
                />
                <HelpTip
                  id={`tip-tags-${item.id}`}
                  label="Unsupported tag fields"
                  text={`Output format cannot store: ${item.unsupportedFields.join(", ")}.`}
                />
              </span>
            ) : null}
          </div>
        </div>

        <div className="queue-row-actions">
          {isCancelled ? (
            <button type="button" className="btn" onClick={() => onRetry(item.id)}>
              Retry
            </button>
          ) : null}
          {isWaiting ? (
            <button type="button" className="btn" onClick={() => onCancel(item.id)}>
              Cancel
            </button>
          ) : null}
          {!isWaiting && !isFailed ? (
            <button
              type="button"
              className="btn"
              disabled={!item.revealPath}
              onClick={() => {
                if (item.revealPath) {
                  onOpenLocation(item.id, item.revealPath);
                }
              }}
            >
              Open location
            </button>
          ) : null}
        </div>
      </div>

      {isFailed && item.errorMessage ? (
        <div className="queue-row-error-block">
          <p className="body-text queue-error-msg" role="alert">
            {item.errorMessage}
          </p>
          <div className="queue-row-error-actions">
            <button type="button" className="btn btn-primary" onClick={() => onRetry(item.id)}>
              Retry
            </button>
            {technicalDetail ? (
              <details className="disclosure">
                <summary className="disclosure-summary">Details</summary>
                <pre className="detail-pre mono">{technicalDetail}</pre>
                <div>
                  <button type="button" className="btn" onClick={handleCopy}>
                    {copied ? "Copied" : "Copy"}
                  </button>
                </div>
              </details>
            ) : null}
          </div>
        </div>
      ) : null}

      {!isFailed && fallbackDetail ? (
        <details className="disclosure">
          <summary className="disclosure-summary">Details</summary>
          <pre className="detail-pre mono">{fallbackDetail}</pre>
          <div>
            <button type="button" className="btn" onClick={handleCopy}>
              {copied ? "Copied" : "Copy"}
            </button>
          </div>
        </details>
      ) : null}

      {locationError ? (
        <p className="queue-inline-error" role="alert">
          {locationError}
        </p>
      ) : null}
    </article>
  );
}
