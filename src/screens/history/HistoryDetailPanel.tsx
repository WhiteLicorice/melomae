// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import type { RefObject } from "react";

import type { CommandError, HistoryRowView } from "../../bindings";
import { ErrorAlert } from "../../components/ErrorAlert";
import { useCopyFeedback } from "../queue/useCopyFeedback";
import { VERDICT_META } from "../restore/triageModel";
import { BatchResultShape, VerdictShape } from "../restore/VerdictShape";
import {
  compareReasonMessage,
  formatDevice,
  formatOutputFormat,
  formatRecordedAt,
  historyResultMeta,
  type HistoryResultMeta,
} from "./historyModel";

export function HistoryResultShape({ meta }: { meta: HistoryResultMeta }) {
  if (meta.kind === "encode-only") {
    return (
      <svg
        className="restore-shape"
        width="12"
        height="12"
        viewBox="0 0 12 12"
        aria-hidden="true"
      >
        <circle
          cx="6"
          cy="6"
          r="4"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.4"
        />
      </svg>
    );
  }
  return <BatchResultShape result={meta.kind} />;
}

function EmptyValue({ label }: { label: string }) {
  return (
    <>
      <span aria-hidden="true">-</span>
      <span className="sr-only">{label}</span>
    </>
  );
}

function ProvenanceCopyControl({ text }: { text: string }) {
  const { label, copy } = useCopyFeedback();
  return (
    <button
      type="button"
      className="btn history-copy-btn"
      aria-label={label === "Copy" ? "Copy provenance" : `${label} provenance`}
      onClick={() => copy(text)}
    >
      {label}
    </button>
  );
}

export interface HistoryDetailPanelProps {
  row: HistoryRowView;
  headingRef: RefObject<HTMLHeadingElement | null>;
  detailError: CommandError | null;
  onRetryDetail: () => void;
  onClose: () => void;
}

export function HistoryDetailPanel({
  row,
  headingRef,
  detailError,
  onRetryDetail,
  onClose,
}: HistoryDetailPanelProps) {
  const resultMeta = historyResultMeta(row);
  const verdictMeta = row.verdict ? VERDICT_META[row.verdict] : null;
  const formatLabel = formatOutputFormat(row.outputFormat, row.bitrateKbps);
  const deviceLabel = formatDevice(row.device);
  const dateText = formatRecordedAt(row.recordedAt);

  return (
    <aside
      className="history-detail-panel"
      role="region"
      aria-label={`Details for ${row.fileName}`}
      onKeyDown={(event) => {
        if (event.key === "Escape") {
          event.preventDefault();
          event.stopPropagation();
          onClose();
        }
      }}
    >
      <div className="history-detail-header">
        <h2
          ref={headingRef}
          className="section-title history-detail-title"
          tabIndex={-1}
        >
          {row.fileName}
        </h2>
        <button
          type="button"
          className="btn history-detail-close"
          aria-label="Close details"
          onClick={onClose}
        >
          Close
        </button>
      </div>

      {detailError !== null ? (
        <ErrorAlert error={detailError} onRetry={onRetryDetail} />
      ) : null}

      <dl className="history-detail-list">
        <div className="history-detail-item">
          <dt className="label-text">Date</dt>
          <dd className="body-text tabular">{dateText}</dd>
        </div>

        <div className="history-detail-item">
          <dt className="label-text">Verdict</dt>
          <dd className="body-text">
            {verdictMeta && row.verdict ? (
              <span className={`history-state-inline restore-tone-${verdictMeta.tone}`}>
                <VerdictShape verdict={row.verdict} />
                <span>{verdictMeta.label}</span>
              </span>
            ) : (
              <EmptyValue label="No verdict" />
            )}
          </dd>
        </div>

        <div className="history-detail-item">
          <dt className="label-text">Format</dt>
          <dd className="body-text">
            {formatLabel ?? <EmptyValue label="No format" />}
          </dd>
        </div>

        <div className="history-detail-item">
          <dt className="label-text">Device</dt>
          <dd className="body-text">
            {deviceLabel ?? <EmptyValue label="No device" />}
          </dd>
        </div>

        <div className="history-detail-item">
          <dt className="label-text">Result</dt>
          <dd className="body-text">
            <span className={`history-state-inline restore-tone-${resultMeta.tone}`}>
              <HistoryResultShape meta={resultMeta} />
              <span>{resultMeta.label}</span>
            </span>
          </dd>
        </div>

        {!row.comparePossible ? (
          <div className="history-detail-item">
            <dt className="label-text">Compare</dt>
            <dd className="body-text history-detail-compare-blocked">
              <button
                type="button"
                className="btn history-compare-btn"
                aria-label={`Compare ${row.fileName}`}
                aria-disabled="true"
                aria-describedby={`history-detail-compare-reason-${row.id}`}
                onClick={(event) => {
                  event.preventDefault();
                }}
              >
                Compare
              </button>
              <span
                id={`history-detail-compare-reason-${row.id}`}
                className="muted-text"
              >
                {compareReasonMessage(row.compareReason)}
              </span>
            </dd>
          </div>
        ) : null}

        <div className="history-detail-item">
          <dt className="label-text">Input path</dt>
          <dd className="mono history-detail-mono">{row.inputPath}</dd>
        </div>

        <div className="history-detail-item">
          <dt className="label-text">Output path</dt>
          <dd className="mono history-detail-mono">
            {row.outputPath ?? <EmptyValue label="No output path" />}
          </dd>
        </div>

        <div className="history-detail-item">
          <dt className="label-text">Input SHA-256</dt>
          <dd className="mono history-detail-mono">
            {row.inputSha256 ?? <EmptyValue label="No hash" />}
          </dd>
        </div>

        <div className="history-detail-item">
          <dt className="label-text">Settings</dt>
          <dd className="mono history-detail-mono">
            {row.settings ?? <EmptyValue label="No settings" />}
          </dd>
        </div>

        <div className="history-detail-item">
          <dt className="label-text">Provenance</dt>
          <dd className="history-detail-provenance">
            {row.provenance ? (
              <>
                <span className="mono history-detail-mono">
                  {row.provenance}
                </span>
                <ProvenanceCopyControl key={row.id} text={row.provenance} />
              </>
            ) : (
              <span className="mono history-detail-mono">
                <EmptyValue label="No provenance" />
              </span>
            )}
          </dd>
        </div>
      </dl>
    </aside>
  );
}
