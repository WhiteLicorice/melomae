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
