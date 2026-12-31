// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import { useCallback, useEffect, useRef, useState } from "react";

type CopyState = "idle" | "copied" | "failed";

const COPY_FEEDBACK_MS = 1500;

export function useCopyFeedback() {
  const [copyState, setCopyState] = useState<CopyState>("idle");
  const timerRef = useRef<number | null>(null);

  const showTransient = useCallback((next: "copied" | "failed") => {
    if (timerRef.current !== null) {
      window.clearTimeout(timerRef.current);
    }
    setCopyState(next);
    timerRef.current = window.setTimeout(() => {
      timerRef.current = null;
      setCopyState("idle");
    }, COPY_FEEDBACK_MS);
  }, []);

  useEffect(() => {
    return () => {
      if (timerRef.current !== null) {
        window.clearTimeout(timerRef.current);
      }
    };
  }, []);

  const copy = useCallback(
    (text: string | null) => {
      if (!text) {
        return;
      }
      if (!navigator.clipboard?.writeText) {
        showTransient("failed");
        return;
      }
      try {
        void navigator.clipboard.writeText(text).then(
          () => showTransient("copied"),
          () => showTransient("failed"),
        );
      } catch {
        showTransient("failed");
      }
    },
    [showTransient],
  );

  const label =
    copyState === "copied"
      ? "Copied"
      : copyState === "failed"
        ? "Copy failed"
        : "Copy";

  return { label, copy };
}
