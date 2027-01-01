// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import { useState, type KeyboardEvent } from "react";

import { HelpTip } from "../../components/HelpTip";
import { StatusChip } from "../../components/StatusChip";
import { VerdictShape } from "../restore/VerdictShape";
import { verdictDisplay, type QueueJobItem } from "./queueModel";
import { useCopyFeedback } from "./useCopyFeedback";

interface LocationErrorView {
  message: string;
  detail: string;
}

interface QueueJobRowProps {
  item: QueueJobItem;
  isLast?: boolean;
  isBusy?: boolean;
  rowTabIndex?: number;
  onRowKeyDown?: (event: KeyboardEvent<HTMLElement>) => void;
  onRowFocus?: () => void;
  onCancel: (jobId: number) => void;
  onRetry: (jobId: number) => void;
  onOpenLocation: (jobId: number) => void;
  onCompare?: (jobId: number) => void;
  locationError: LocationErrorView | null;
}

export function QueueJobRow({
  item,
  isLast = false,
  isBusy = false,
  rowTabIndex = -1,
  onRowKeyDown,
  onRowFocus,
  onCancel,
  onRetry,
  onOpenLocation,
  onCompare,
  locationError,
}: QueueJobRowProps) {
  const [detailsOpen, setDetailsOpen] = useState(false);
  const { label: copyLabel, copy } = useCopyFeedback();
  const verdict = item.verdict ? verdictDisplay(item.verdict) : null;
  const fallbackDetail = item.deviceChip?.fallbackDetail ?? null;
  const technicalDetail = item.errorDetail ?? locationError?.detail ?? fallbackDetail;
  const detailsId = `queue-details-${item.id}`;

  const isFailed = item.bucket === "failed";
  const isWaiting = item.bucket === "waiting";
  const isCancelled = item.bucket === "cancelled";
  const skipReason = item.stageKey === "skipped" ? item.skipReason : null;
  const hasSecondary =
    (isFailed && Boolean(item.errorMessage)) ||
    Boolean(skipReason) ||
    item.clamped > 0 ||
    item.unsupportedFields.length > 0 ||
    Boolean(locationError);

  const isMultiline = hasSecondary || detailsOpen;
  const rowClasses = ["queue-row"];
  if (isFailed) rowClasses.push("queue-row-failed");
  if (isWaiting) rowClasses.push("queue-row-waiting");
  if (isMultiline) rowClasses.push("queue-row-multiline");

  return (
    <article
      className={rowClasses.join(" ")}
      data-job-id={item.id}
      data-virtual-job=""
      data-last-row={isLast ? "true" : undefined}
      tabIndex={rowTabIndex}
      onKeyDown={onRowKeyDown}
      onFocus={onRowFocus}
      aria-label={item.fileName}
    >
      <span className="queue-row-name" title={item.fileName}>
        {item.fileName}
      </span>

      <div className="queue-row-meta-group">
        <div className="queue-row-col queue-row-col-status">
          <StatusChip tone={item.tone} shape={item.shape} label={item.stageLabel} />
        </div>

        <div className="queue-row-col queue-row-col-device">
          {item.deviceChip && !isWaiting ? (
            <StatusChip
              tone={item.deviceChip.tone}
              shape={item.deviceChip.shape}
              label={item.deviceChip.label}
            />
          ) : null}
        </div>

        <div className="queue-row-col queue-row-col-verdict">
          {verdict && item.verdict ? (
            <span className="queue-meta-text queue-verdict-text queue-verdict-chip" title={verdict.label}>
              <VerdictShape verdict={item.verdict} />
              <span className="queue-verdict-label">{verdict.label}</span>
            </span>
          ) : null}
        </div>

        <div className="queue-row-col queue-row-col-format">
          {item.formatLabel ? (
            <span className="queue-meta-text tabular">{item.formatLabel}</span>
          ) : null}
        </div>
      </div>

      {hasSecondary ? (
        <div className="queue-row-message">
          {isFailed && item.errorMessage ? (
            <p className="body-text queue-error-msg" role="alert">
              {item.errorMessage}
            </p>
          ) : null}
          {skipReason ? <p className="body-text">{skipReason}</p> : null}
          {item.clamped > 0 || item.unsupportedFields.length > 0 ? (
            <div className="queue-row-notes">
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
          ) : null}
          {locationError ? (
            <p className="queue-inline-error" role="alert">
              {locationError.message}
            </p>
          ) : null}
        </div>
      ) : null}

      <div className="queue-row-actions">
        {isCancelled || isFailed ? (
          <button
            type="button"
            className="btn"
            aria-disabled={isBusy ? "true" : undefined}
            onClick={() => {
              if (!isBusy) {
                onRetry(item.id);
              }
            }}
          >
            Retry
          </button>
        ) : null}
        {isWaiting ? (
          <button
            type="button"
            className="btn"
            aria-disabled={isBusy ? "true" : undefined}
            onClick={() => {
              if (!isBusy) {
                onCancel(item.id);
              }
            }}
          >
            Cancel
          </button>
        ) : null}
        {item.bucket === "done" && item.hasOutput && item.restoreEnabled && onCompare ? (
          <button
            type="button"
            className="btn"
            data-compare-source={`job:${item.id}`}
            aria-disabled={isBusy ? "true" : undefined}
            onClick={() => {
              if (!isBusy) {
                onCompare(item.id);
              }
            }}
          >
            Compare
          </button>
        ) : null}
        {item.bucket === "done" && item.hasOutput ? (
          <button
            type="button"
            className="btn"
            aria-disabled={isBusy ? "true" : undefined}
            onClick={() => {
              if (!isBusy) {
                onOpenLocation(item.id);
              }
            }}
          >
            Open location
          </button>
        ) : null}
        {technicalDetail ? (
          <button
            type="button"
            className="btn"
            aria-expanded={detailsOpen}
            aria-controls={detailsId}
            onClick={() => setDetailsOpen((open) => !open)}
          >
            <span className="disclosure-caret" aria-hidden="true">
              {detailsOpen ? "▾" : "▸"}
            </span>
            Details
          </button>
        ) : null}
      </div>

      {detailsOpen && technicalDetail ? (
        <div id={detailsId} className="queue-row-details" role="region" aria-label="Technical details">
          <pre className="detail-pre mono">{technicalDetail}</pre>
          <div>
            <button type="button" className="btn" onClick={() => copy(technicalDetail)}>
              {copyLabel}
            </button>
          </div>
        </div>
      ) : null}
    </article>
  );
}
