// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
/**
 * Hides the webview's browser context menu and blocks the browser keys
 * that the system webview handles itself. Text fields keep their menu and
 * the editing keys stay free.
 */

const TEXT_INPUT_TYPES = new Set([
  "text",
  "search",
  "url",
  "tel",
  "email",
  "password",
  "number",
]);

function isTextEntry(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) {
    return false;
  }
  if (target.isContentEditable) {
    return true;
  }
  if (target.closest('[contenteditable=""], [contenteditable="true"], [contenteditable="plaintext-only"]')) {
    return true;
  }
  if (target instanceof HTMLTextAreaElement) {
    return true;
  }
  if (target instanceof HTMLInputElement) {
    const type = (target.getAttribute("type") ?? "text").toLowerCase();
    return TEXT_INPUT_TYPES.has(type);
  }
  return false;
}

function isBlockedKey(event: KeyboardEvent): boolean {
  const key = event.key.length === 1 ? event.key.toLowerCase() : event.key;
  if (key === "F5" || key === "F7" || event.code === "F5" || event.code === "F7") {
    return true;
  }
  if (event.altKey && (key === "ArrowLeft" || key === "ArrowRight")) {
    return true;
  }
  if (event.ctrlKey || event.metaKey) {
    if (["r", "p", "s", "f", "g"].includes(key)) {
      return true;
    }
    if (["+", "=", "-", "_", "0"].includes(key)) {
      return true;
    }
    if (event.code === "NumpadAdd" || event.code === "NumpadSubtract") {
      return true;
    }
  }
  return false;
}

export function installBrowserMenuGuard(doc: Document = document): () => void {
  const onContextMenu = (event: MouseEvent) => {
    if (!isTextEntry(event.target)) {
      event.preventDefault();
    }
  };
  const onKeyDown = (event: KeyboardEvent) => {
    if (isBlockedKey(event)) {
      event.preventDefault();
    }
  };
  doc.addEventListener("contextmenu", onContextMenu, true);
  doc.addEventListener("keydown", onKeyDown, true);
  return () => {
    doc.removeEventListener("contextmenu", onContextMenu, true);
    doc.removeEventListener("keydown", onKeyDown, true);
  };
}
