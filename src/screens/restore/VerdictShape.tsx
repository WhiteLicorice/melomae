// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import type { JobResultView, VerdictView } from "../../bindings";

/** Crisp 12x12 inline SVG shapes so state never depends on color or font glyphs. */
export function VerdictShape({ verdict }: { verdict: VerdictView }) {
  switch (verdict) {
    case "restore":
      return (
        <svg
          className="restore-shape"
          width="12"
          height="12"
          viewBox="0 0 12 12"
          aria-hidden="true"
        >
          <circle cx="6" cy="6" r="4" fill="currentColor" />
        </svg>
      );
    case "low-benefit":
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
          <path d="M6 2 A4 4 0 0 0 6 10 Z" fill="currentColor" />
        </svg>
      );
    case "suspect-lossless":
      return (
        <svg
          className="restore-shape"
          width="12"
          height="12"
          viewBox="0 0 12 12"
          aria-hidden="true"
        >
          <polygon
            points="6,1.5 10.5,6 6,10.5 1.5,6"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.5"
          />
        </svg>
      );
    case "lossless":
      return (
        <svg
          className="restore-shape"
          width="12"
          height="12"
          viewBox="0 0 12 12"
          aria-hidden="true"
        >
          <rect x="2.2" y="2.2" width="7.6" height="7.6" fill="currentColor" />
        </svg>
      );
    case "unreadable":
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
            r="4.2"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.4"
          />
          <line
            x1="3.4"
            y1="3.4"
            x2="8.6"
            y2="8.6"
            stroke="currentColor"
            strokeWidth="1.4"
          />
          <line
            x1="8.6"
            y1="3.4"
            x2="3.4"
            y2="8.6"
            stroke="currentColor"
            strokeWidth="1.4"
          />
        </svg>
      );
  }
}

export function BatchResultShape({ result }: { result: JobResultView }) {
  switch (result) {
    case "restored":
      return (
        <svg
          className="restore-shape"
          width="12"
          height="12"
          viewBox="0 0 12 12"
          aria-hidden="true"
        >
          <circle cx="6" cy="6" r="4.2" fill="currentColor" />
          <path
            d="M4 6.1 L5.4 7.5 L8.2 4.6"
            fill="none"
            stroke="var(--color-surface)"
            strokeWidth="1.5"
            strokeLinecap="round"
            strokeLinejoin="round"
          />
        </svg>
      );
    case "skipped":
      return (
        <svg
          className="restore-shape"
          width="12"
          height="12"
          viewBox="0 0 12 12"
          aria-hidden="true"
        >
          <polygon points="6,1.8 10.6,9.8 1.4,9.8" fill="currentColor" />
        </svg>
      );
    case "failed":
      return <VerdictShape verdict="unreadable" />;
    case "cancelled":
      return (
        <svg
          className="restore-shape"
          width="12"
          height="12"
          viewBox="0 0 12 12"
          aria-hidden="true"
        >
          <rect
            x="2.2"
            y="2.2"
            width="7.6"
            height="7.6"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.4"
          />
          <line
            x1="3.6"
            y1="6"
            x2="8.4"
            y2="6"
            stroke="currentColor"
            strokeWidth="1.4"
          />
        </svg>
      );
  }
}
