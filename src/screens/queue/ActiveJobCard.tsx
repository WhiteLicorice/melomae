// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import { useState } from "react";

import { HelpTip } from "../../components/HelpTip";
import { ProgressBar } from "../../components/ProgressBar";
import { StatusChip } from "../../components/StatusChip";
import { VerdictShape } from "../restore/VerdictShape";
import { verdictDisplay, type QueueJobItem } from "./queueModel";
import { useCopyFeedback } from "./useCopyFeedback";

interface LocationErrorView {
  message: string;
  detail: string;
}

interface ActiveJobCardProps {
  item: QueueJobItem;
  isConnecting: boolean;
  isBusy?: boolean;
  isCancelling?: boolean;
  onCancel: (jobId: number) => void;
  onReconnect: () => void;
  onOpenLocation: (jobId: number) => void;
  locationError: LocationErrorView | null;
}

export function ActiveJobCard({
  item,
  isConnecting,
  isBusy = false,
  isCancelling = false,
  onCancel,
  onReconnect,
  onOpenLocation,
  locationError,
}: ActiveJobCardProps) {
  const [detailsOpen, setDetailsOpen] = useState(false);
  const { label: copyLabel, copy } = useCopyFeedback();
  const verdict = item.verdict ? verdictDisplay(item.verdict) : null;
  const fallbackDetail = item.deviceChip?.fallbackDetail ?? null;
  const technicalDetail = locationError?.detail ?? fallbackDetail;
  const detailsId = `queue-active-details-${item.id}`;

  return (
    <article
      className="panel queue-active-card"
      data-job-id={item.id}
      tabIndex={-1}
      aria-label={item.fileName}
    >
      <div className="queue-active-head">
        <div className="queue-active-title-wrap">
          <h2 className="section-title queue-filename" title={item.fileName}>
            {item.fileName}
          </h2>
          <div className="queue-meta-row">
            <StatusChip tone={item.tone} shape={item.shape} label={item.stageLabel} />
            {item.deviceChip ? (
              <StatusChip
                tone={item.deviceChip.tone}
                shape={item.deviceChip.shape}
                label={item.deviceChip.label}
              />
            ) : null}
            {technicalDetail ? (
              <button
                type="button"
                className="btn queue-meta-details-btn"
                aria-expanded={detailsOpen}
                aria-controls={detailsId}
                onClick={() => setDetailsOpen((open) => !open)}
              >
                Details
              </button>
            ) : null}
            {item.formatLabel ? (
              <span className="queue-meta-text tabular">{item.formatLabel}</span>
            ) : null}
            {verdict && item.verdict ? (
              <span className="queue-meta-text queue-verdict-chip">
                <VerdictShape verdict={item.verdict} />
                <span className="queue-verdict-label">{verdict.label}</span>
              </span>
            ) : null}
            {isConnecting ? (
              <StatusChip tone="muted" shape="open-dot" label="Connecting" />
            ) : isCancelling ? (
              <StatusChip tone="muted" shape="open-dot" label="Cancelling" />
            ) : null}
          </div>
        </div>
        <div className="queue-active-actions">
          {item.hasOutput ? (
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
          <button
            type="button"
            className="btn btn-danger"
            aria-disabled={isBusy || isCancelling ? "true" : undefined}
            onClick={() => {
              if (!isBusy && !isCancelling) {
                onCancel(item.id);
              }
            }}
          >
            Cancel
          </button>
        </div>
      </div>

      <div className="queue-active-progress">
        <ProgressBar
          label={`${item.fileName} progress`}
          value={item.percent}
          stage={item.stageLabel}
          showStageText={false}
        />
        <div className="queue-active-metrics">
          {item.chunkLabel ? (
            <span className="queue-metric tabular">{item.chunkLabel}</span>
          ) : null}
          <span className="queue-metric tabular" aria-label="Time left">
            {item.etaText}
          </span>
        </div>
      </div>

      {item.isStalled ? (
        <div className="queue-stall-row" role="status">
          <StatusChip tone="warn" shape="triangle" label="No updates (3 min)" />
          <button type="button" className="btn" onClick={onReconnect}>
            Reconnect
          </button>
        </div>
      ) : null}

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

      {item.clamped > 0 || item.unsupportedFields.length > 0 ? (
        <div className="queue-meta-row">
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
    </article>
  );
}
