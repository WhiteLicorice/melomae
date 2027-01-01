// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import {
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type ReactNode,
} from "react";

import {
  toSetupError,
  type LinkId,
  type SetupCommandError,
} from "../bridge/setupClient";
import { ErrorAlert } from "./ErrorAlert";

export type PrimaryRouteId = "restore" | "queue" | "history" | "settings";
export type RouteId = PrimaryRouteId | "nvidia-setup" | "about" | "compare";

const NAV_ITEMS: ReadonlyArray<{ id: PrimaryRouteId; label: string }> = [
  { id: "restore", label: "Restore" },
  { id: "queue", label: "Queue" },
  { id: "history", label: "History" },
  { id: "settings", label: "Settings" },
];

const TOOLTIP_MARGIN = 8;
const TOOLTIP_GAP = 6;

function navForRoute(
  route: RouteId,
  activeOrigin?: "queue" | "history",
): PrimaryRouteId {
  if (route === "nvidia-setup" || route === "about") {
    return "settings";
  }
  if (route === "compare") {
    return activeOrigin ?? "queue";
  }
  return route;
}

function LuteIcon() {
  return (
    <svg
      className="rail-icon-svg rail-icon-lute"
      viewBox="0 0 512 512"
      aria-hidden="true"
      focusable="false"
    >
      <rect width="512" height="512" rx="104" fill="#F4B942" />
      <path d="M222 100L290 100L376 52L346 4z" fill="#2A120A" />
      <path
        d="M256 150C206 206 96 240 96 346C96 440 170 490 256 490C342 490 416 440 416 346C416 240 306 206 256 150z"
        fill="#A8371B"
      />
      <path d="M222 80H290V240H222z" fill="#2A120A" />
      <circle cx="256" cy="334" r="74" fill="#2A120A" />
      <path d="M256 100V452" stroke="#FBF0D2" strokeWidth="22" />
    </svg>
  );
}

function GitHubIcon() {
  return (
    <svg
      className="rail-icon-svg rail-icon-github"
      viewBox="0 0 16 16"
      fill="currentColor"
      aria-hidden="true"
      focusable="false"
    >
      <path d="M6.766 11.328c-2.063-.25-3.516-1.734-3.516-3.656 0-.781.281-1.625.75-2.188-.203-.515-.172-1.609.063-2.062.625-.078 1.468.25 1.968.703.594-.187 1.219-.281 1.985-.281.765 0 1.39.094 1.953.265.484-.437 1.344-.765 1.969-.687.218.422.25 1.515.046 2.047.5.593.766 1.39.766 2.203 0 1.922-1.453 3.375-3.547 3.64.531.344.89 1.094.89 1.954v1.625c0 .468.391.734.86.547C13.781 14.359 16 11.53 16 8.03 16 3.61 12.406 0 7.984 0 3.563 0 0 3.61 0 8.031a7.88 7.88 0 0 0 5.172 7.422c.422.156.828-.125.828-.547v-1.25c-.219.094-.5.156-.75.156-1.031 0-1.64-.562-2.078-1.609-.172-.422-.36-.672-.719-.719-.187-.015-.25-.093-.25-.187 0-.188.313-.328.625-.328.453 0 .844.281 1.25.86.313.452.64.655 1.031.655s.641-.14 1-.5c.266-.265.47-.5.657-.656" />
    </svg>
  );
}

interface ShellIconLinkProps {
  id: string;
  label: string;
  link: LinkId;
  onOpenLink: (link: LinkId) => Promise<void>;
  children: ReactNode;
}

function ShellIconLink({
  id,
  label,
  link,
  onOpenLink,
  children,
}: ShellIconLinkProps) {
  const [hovered, setHovered] = useState(false);
  const [focused, setFocused] = useState(false);
  const [dismissed, setDismissed] = useState(false);
  const buttonRef = useRef<HTMLButtonElement | null>(null);
  const popupRef = useRef<HTMLSpanElement | null>(null);
  const open = !dismissed && (hovered || focused);

  useLayoutEffect(() => {
    if (!open || !buttonRef.current || !popupRef.current) {
      return;
    }
    popupRef.current.style.left = "0px";
    popupRef.current.style.top = "0px";
    const triggerRect = buttonRef.current.getBoundingClientRect();
    const popupRect = popupRef.current.getBoundingClientRect();
    const maxLeft = Math.max(
      TOOLTIP_MARGIN,
      window.innerWidth - popupRect.width - TOOLTIP_MARGIN,
    );
    const left = Math.min(
      Math.max(TOOLTIP_MARGIN, triggerRect.left),
      maxLeft,
    );
    const belowTop = triggerRect.bottom + TOOLTIP_GAP;
    const fitsBelow =
      belowTop + popupRect.height + TOOLTIP_MARGIN <= window.innerHeight;
    const aboveTop = triggerRect.top - popupRect.height - TOOLTIP_GAP;
    const top = fitsBelow
      ? belowTop
      : Math.max(TOOLTIP_MARGIN, aboveTop);

    popupRef.current.style.left = `${left}px`;
    popupRef.current.style.top = `${top}px`;
  }, [open, label]);

  useEffect(() => {
    if (!open) {
      return;
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setDismissed(true);
      }
    };
    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
  }, [open]);

  return (
    <>
      <button
        ref={buttonRef}
        type="button"
        className="rail-icon-link"
        aria-label={label}
        aria-describedby={open ? id : undefined}
        onMouseEnter={() => {
          setDismissed(false);
          setHovered(true);
        }}
        onMouseLeave={() => {
          setHovered(false);
          if (!focused) {
            setDismissed(false);
          }
        }}
        onFocus={() => {
          setDismissed(false);
          setFocused(true);
        }}
        onBlur={() => {
          setFocused(false);
          setHovered(false);
          setDismissed(false);
        }}
        onClick={() => {
          setDismissed(true);
          void onOpenLink(link);
        }}
      >
        {children}
      </button>
      <span
        ref={popupRef}
        id={id}
        role="tooltip"
        className="help-tip-popup rail-icon-tooltip"
        hidden={!open}
      >
        {label}
      </span>
    </>
  );
}

interface AppShellProps {
  route: RouteId;
  activeOrigin?: "queue" | "history";
  onNavigate: (route: RouteId) => void;
  onOpenLink?: (link: LinkId) => Promise<void>;
  children: ReactNode;
}

export function AppShell({
  route,
  activeOrigin,
  onNavigate,
  onOpenLink,
  children,
}: AppShellProps) {
  const activeNav = navForRoute(route, activeOrigin);
  const [linkError, setLinkError] = useState<SetupCommandError | null>(null);
  const linkRequestRef = useRef(0);

  const handleOpenLink = async (link: LinkId) => {
    const request = ++linkRequestRef.current;
    setLinkError(null);
    if (onOpenLink === undefined) {
      return;
    }
    try {
      await onOpenLink(link);
      if (linkRequestRef.current === request) {
        setLinkError(null);
      }
    } catch (caught: unknown) {
      if (linkRequestRef.current === request) {
        setLinkError(
          toSetupError(
            caught,
            "Melomae could not open that link. Check that a browser is installed, and try again.",
          ),
        );
      }
    }
  };

  return (
    <div className="app-frame">
      <a
        className="skip-link"
        href="#main-content"
        onClick={(event) => {
          event.preventDefault();
          const main = document.getElementById("main-content");
          if (main) {
            main.focus();
          }
        }}
      >
        Skip to content
      </a>
      <aside className="app-rail">
        <div className="rail-brand">
          <ShellIconLink
            id="tip-shell-website"
            label="Website"
            link="melomaeWebsite"
            onOpenLink={handleOpenLink}
          >
            <LuteIcon />
          </ShellIconLink>
          <span className="rail-title">Melomae</span>
        </div>
        <nav aria-label="Primary" className="rail-nav">
          <ul className="rail-list">
            {NAV_ITEMS.map((item) => {
              const active = item.id === activeNav;
              return (
                <li key={item.id}>
                  <button
                    type="button"
                    className={active ? "rail-item rail-item-active" : "rail-item"}
                    aria-current={active ? "page" : undefined}
                    onClick={() => onNavigate(item.id)}
                  >
                    {item.label}
                  </button>
                </li>
              );
            })}
          </ul>
        </nav>
        <div className="rail-links">
          <ShellIconLink
            id="tip-shell-github"
            label="GitHub"
            link="melomaeSource"
            onOpenLink={handleOpenLink}
          >
            <GitHubIcon />
          </ShellIconLink>
          <a
            className="rail-profile-link"
            href="https://github.com/WhiteLicorice"
            aria-label="Open the GitHub profile by WhiteLicorice"
            onClick={(event) => {
              event.preventDefault();
              void handleOpenLink("whiteLicoriceProfile");
            }}
            onAuxClick={(event) => {
              if (event.button !== 1) {
                return;
              }
              event.preventDefault();
              void handleOpenLink("whiteLicoriceProfile");
            }}
          >
            by WhiteLicorice
          </a>
        </div>
      </aside>
      <main id="main-content" className="app-main" tabIndex={-1}>
        <div className="work-area">
          {linkError !== null ? <ErrorAlert error={linkError} /> : null}
          {children}
        </div>
      </main>
    </div>
  );
}
