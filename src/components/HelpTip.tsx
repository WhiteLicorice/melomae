// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type ReactNode,
} from "react";

interface HelpTipProps {
  id: string;
  label: string;
  text?: string;
  children?: ReactNode;
  popupClassName?: string;
}

const VIEWPORT_MARGIN = 8;
const TRIGGER_GAP = 6;
const HOVER_CLOSE_DELAY_MS = 150;

export function HelpTip({
  id,
  label,
  text,
  children,
  popupClassName,
}: HelpTipProps) {
  const [hovered, setHovered] = useState(false);
  const [focused, setFocused] = useState(false);
  const [pinned, setPinned] = useState(false);
  const [dismissed, setDismissed] = useState(false);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const popupRef = useRef<HTMLSpanElement | null>(null);
  const closeTimerRef = useRef<number | null>(null);
  const focusedRef = useRef(false);

  const clearCloseTimer = useCallback(() => {
    if (closeTimerRef.current !== null) {
      window.clearTimeout(closeTimerRef.current);
      closeTimerRef.current = null;
    }
  }, []);

  const scheduleHoverClose = useCallback(() => {
    clearCloseTimer();
    closeTimerRef.current = window.setTimeout(() => {
      closeTimerRef.current = null;
      setHovered(false);
      if (!focusedRef.current) {
        setDismissed(false);
      }
    }, HOVER_CLOSE_DELAY_MS);
  }, [clearCloseTimer]);

  useEffect(() => clearCloseTimer, [clearCloseTimer]);

  const open = !dismissed && (hovered || focused || pinned);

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
    const top = fitsBelow
      ? belowTop
      : Math.max(VIEWPORT_MARGIN, aboveTop);

    popupRef.current.style.left = `${left}px`;
    popupRef.current.style.top = `${top}px`;
  }, [open, text, children]);

  useEffect(() => {
    if (!open) {
      return;
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        clearCloseTimer();
        setHovered(false);
        setPinned(false);
        setDismissed(true);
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
        clearCloseTimer();
        setHovered(false);
        setPinned(false);
      }
    };
    const onViewportChange = () => {
      clearCloseTimer();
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
  }, [open, pinned, clearCloseTimer]);

  const handlePointerEnter = () => {
    clearCloseTimer();
    setHovered(true);
  };

  const handlePointerLeave = () => {
    scheduleHoverClose();
  };

  const handleClick = () => {
    clearCloseTimer();
    if (pinned) {
      setPinned(false);
      setDismissed(true);
    } else {
      setDismissed(false);
      setPinned(true);
    }
  };

  return (
    <span className="help-tip">
      <button
        ref={triggerRef}
        type="button"
        className="help-tip-trigger"
        aria-label={`Help: ${label}`}
        aria-expanded={open}
        aria-controls={id}
        aria-describedby={open ? id : undefined}
        onMouseEnter={handlePointerEnter}
        onMouseLeave={handlePointerLeave}
        onFocus={() => {
          focusedRef.current = true;
          setDismissed(false);
          setFocused(true);
        }}
        onBlur={() => {
          focusedRef.current = false;
          setFocused(false);
          setPinned(false);
          setDismissed(false);
        }}
        onClick={handleClick}
      >
        <span aria-hidden="true">?</span>
      </button>
      <span
        ref={popupRef}
        id={id}
        role="tooltip"
        className={
          popupClassName
            ? `help-tip-popup ${popupClassName}`
            : "help-tip-popup"
        }
        hidden={!open}
        onMouseEnter={handlePointerEnter}
        onMouseLeave={handlePointerLeave}
      >
        {children ?? text}
      </span>
    </span>
  );
}
