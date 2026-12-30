import { useEffect, useLayoutEffect, useRef, useState } from "react";

import { VERDICT_META, VERDICT_ORDER } from "./triageModel";
import { VerdictShape } from "./VerdictShape";

const VIEWPORT_MARGIN = 8;
const TRIGGER_GAP = 6;

/**
 * The single legend tooltip of the Restore screen. Attached to the Estimate
 * column header and follows the shared HelpTip focus, hover, click, Esc, and
 * 8 px viewport clamping rules.
 */
export function EstimateLegendTip() {
  const [hovered, setHovered] = useState(false);
  const [focused, setFocused] = useState(false);
  const [pinned, setPinned] = useState(false);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const popupRef = useRef<HTMLDivElement | null>(null);
  const dismissedOnFocusRef = useRef(false);

  const open = hovered || focused || pinned;
  const id = "tip-estimate-legend";

  useLayoutEffect(() => {
    if (!open || !triggerRef.current || !popupRef.current) {
      return;
    }
    popupRef.current.style.left = "0px";
    popupRef.current.style.top = "0px";
    const triggerRect = triggerRef.current.getBoundingClientRect();
    const popupRect = popupRef.current.getBoundingClientRect();
    const maxLeft = Math.max(
      VIEWPORT_MARGIN,
      window.innerWidth - popupRect.width - VIEWPORT_MARGIN,
    );
    const left = Math.min(Math.max(VIEWPORT_MARGIN, triggerRect.left), maxLeft);
    const belowTop = triggerRect.bottom + TRIGGER_GAP;
    const fitsBelow =
      belowTop + popupRect.height + VIEWPORT_MARGIN <= window.innerHeight;
    const aboveTop = triggerRect.top - popupRect.height - TRIGGER_GAP;
    const top = fitsBelow ? belowTop : Math.max(VIEWPORT_MARGIN, aboveTop);

    popupRef.current.style.left = `${left}px`;
    popupRef.current.style.top = `${top}px`;
  }, [open]);

  useEffect(() => {
    if (!open) {
      return;
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        dismissedOnFocusRef.current = true;
        setHovered(false);
        setFocused(false);
        setPinned(false);
      }
    };
    const onMouseDown = (event: MouseEvent) => {
      const target = event.target as Node | null;
      if (
        pinned &&
        target !== null &&
        !triggerRef.current?.contains(target) &&
        !popupRef.current?.contains(target)
      ) {
        setPinned(false);
      }
    };
    const onViewportChange = () => {
      setHovered(false);
      setPinned(false);
    };

    document.addEventListener("keydown", onKeyDown);
    document.addEventListener("mousedown", onMouseDown);
    window.addEventListener("resize", onViewportChange);
    window.addEventListener("scroll", onViewportChange, true);
    return () => {
      document.removeEventListener("keydown", onKeyDown);
      document.removeEventListener("mousedown", onMouseDown);
      window.removeEventListener("resize", onViewportChange);
      window.removeEventListener("scroll", onViewportChange, true);
    };
  }, [open, pinned]);

  return (
    <span className="help-tip">
      <button
        ref={triggerRef}
        type="button"
        className="help-tip-trigger"
        aria-label="Help: Estimate"
        aria-expanded={open}
        aria-controls={id}
        onMouseEnter={() => setHovered(true)}
        onMouseLeave={() => setHovered(false)}
        onFocus={() => {
          if (!dismissedOnFocusRef.current) {
            setFocused(true);
          }
        }}
        onBlur={() => {
          dismissedOnFocusRef.current = false;
          setFocused(false);
          setPinned(false);
        }}
        onClick={() => {
          dismissedOnFocusRef.current = false;
          setPinned((prev) => !prev);
        }}
      >
        <span aria-hidden="true">?</span>
      </button>
      <div
        ref={popupRef}
        id={id}
        role="tooltip"
        className="help-tip-popup restore-legend-popup"
        hidden={!open}
      >
        <ul className="restore-legend-list">
          {VERDICT_ORDER.map((verdict) => {
            const meta = VERDICT_META[verdict];
            return (
              <li key={verdict} className="restore-legend-item">
                <span className={`restore-legend-label restore-tone-${meta.tone}`}>
                  <VerdictShape verdict={verdict} />
                  <span>{meta.label}</span>
                </span>
                <span className="restore-legend-text">{meta.explanation}</span>
              </li>
            );
          })}
        </ul>
      </div>
    </span>
  );
}
