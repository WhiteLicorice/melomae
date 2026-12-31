// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
function isDisabledControl(el: HTMLElement): boolean {
  return (
    ("disabled" in el && Boolean((el as HTMLButtonElement).disabled)) ||
    el.getAttribute("aria-disabled") === "true"
  );
}

function findFallbackFocusTarget(fallbackSelector?: string): HTMLElement | null {
  if (fallbackSelector) {
    const chosen = document.querySelector<HTMLElement>(fallbackSelector);
    if (chosen && chosen.isConnected && !isDisabledControl(chosen)) {
      return chosen;
    }
  }
  const heading = document.querySelector<HTMLElement>("h1[tabindex='-1']");
  if (heading && heading.isConnected && !isDisabledControl(heading)) {
    return heading;
  }
  const main = document.getElementById("main-content");
  if (main && main.isConnected && !isDisabledControl(main)) {
    return main;
  }
  return null;
}

/**
 * Return true when keyboard focus is on nothing (no active element, page body,
 * or a detached element) and no modal dialog is open.
 */
export function isFocusLost(): boolean {
  if (document.querySelector("dialog[open]") !== null) {
    return false;
  }
  const active = document.activeElement;
  return (
    !active ||
    active === document.body ||
    active === document.documentElement ||
    !active.isConnected
  );
}

/**
 * Focus `target` (or fallback) only when keyboard focus is currently lost and
 * no modal dialog is open. Use after async commands or stream events so focus
 * is never stolen from another control or an open dialog.
 */
export function restoreFocusIfLost(
  target: HTMLElement | null | undefined,
  fallbackSelector?: string,
): HTMLElement | null {
  if (!isFocusLost()) {
    return null;
  }
  return restoreFocus(target, fallbackSelector);
}

/**
 * Focus `target` when it is connected and enabled. When `target` is missing,
 * detached, disabled, or refuses focus, move focus to the fallback element so
 * keyboard focus never falls to `document.body`.
 */
export function restoreFocus(
  target: HTMLElement | null | undefined,
  fallbackSelector?: string,
): HTMLElement | null {
  if (
    target &&
    target !== document.body &&
    target !== document.documentElement &&
    target.isConnected &&
    !isDisabledControl(target)
  ) {
    target.focus();
    if (document.activeElement === target) {
      return target;
    }
  }
  const fallback = findFallbackFocusTarget(fallbackSelector);
  if (fallback) {
    fallback.focus();
    return fallback;
  }
  return null;
}
