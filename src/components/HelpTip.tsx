import { useEffect, useLayoutEffect, useRef, useState } from "react";

interface HelpTipProps {
  id: string;
  label: string;
  text: string;
}

const VIEWPORT_MARGIN = 8;
const TRIGGER_GAP = 6;

export function HelpTip({ id, label, text }: HelpTipProps) {
  const [hovered, setHovered] = useState(false);
  const [focused, setFocused] = useState(false);
  const [pinned, setPinned] = useState(false);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const popupRef = useRef<HTMLSpanElement | null>(null);

  const open = hovered || focused || pinned;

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
  }, [open, text]);

  useEffect(() => {
    if (!open) {
      return;
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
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
        aria-label={`Help: ${label}`}
        aria-expanded={open}
        aria-controls={id}
        onMouseEnter={() => setHovered(true)}
        onMouseLeave={() => setHovered(false)}
        onFocus={() => setFocused(true)}
        onBlur={() => {
          setFocused(false);
          setPinned(false);
        }}
        onClick={() => setPinned((prev) => !prev)}
      >
        <span aria-hidden="true">?</span>
      </button>
      <span
        ref={popupRef}
        id={id}
        role="tooltip"
        className="help-tip-popup"
        hidden={!open}
      >
        {text}
      </span>
    </span>
  );
}
