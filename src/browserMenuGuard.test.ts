// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import { afterEach, describe, expect, it } from "vitest";

import { installBrowserMenuGuard } from "./browserMenuGuard";

describe("browser menu guard", () => {
  let cleanup: (() => void) | null = null;

  afterEach(() => {
    cleanup?.();
    cleanup = null;
    document.body.innerHTML = "";
  });

  function contextMenu(target: EventTarget): Event {
    const event = new MouseEvent("contextmenu", {
      bubbles: true,
      cancelable: true,
    });
    target.dispatchEvent(event);
    return event;
  }

  function keyDown(target: EventTarget, init: KeyboardEventInit): Event {
    const event = new KeyboardEvent("keydown", {
      bubbles: true,
      cancelable: true,
      ...init,
    });
    target.dispatchEvent(event);
    return event;
  }

  it("blocks the context menu outside a text field and keeps it in text fields", () => {
    cleanup = installBrowserMenuGuard(document);
    const row = document.createElement("div");
    const input = document.createElement("input");
    input.type = "text";
    const search = document.createElement("input");
    search.type = "search";
    const checkbox = document.createElement("input");
    checkbox.type = "checkbox";
    const area = document.createElement("textarea");
    const editable = document.createElement("div");
    editable.setAttribute("contenteditable", "true");
    const child = document.createElement("span");
    editable.appendChild(child);
    document.body.append(row, input, search, checkbox, area, editable);

    expect(contextMenu(row).defaultPrevented).toBe(true);
    expect(contextMenu(checkbox).defaultPrevented).toBe(true);
    expect(contextMenu(input).defaultPrevented).toBe(false);
    expect(contextMenu(search).defaultPrevented).toBe(false);
    expect(contextMenu(area).defaultPrevented).toBe(false);
    expect(contextMenu(child).defaultPrevented).toBe(false);
  });

  it("blocks the browser keys and keeps text editing and app keys", () => {
    cleanup = installBrowserMenuGuard(document);
    const target = document.createElement("div");
    document.body.appendChild(target);

    const blocked: KeyboardEventInit[] = [
      { key: "r", ctrlKey: true },
      { key: "R", ctrlKey: true, shiftKey: true },
      { key: "F5" },
      { key: "p", ctrlKey: true },
      { key: "s", ctrlKey: true },
      { key: "f", ctrlKey: true },
      { key: "g", ctrlKey: true },
      { key: "F7" },
      { key: "ArrowLeft", altKey: true },
      { key: "ArrowRight", altKey: true },
      { key: "+", ctrlKey: true },
      { key: "=", ctrlKey: true },
      { key: "-", ctrlKey: true },
      { key: "0", ctrlKey: true },
    ];
    for (const init of blocked) {
      expect(
        keyDown(target, init).defaultPrevented,
        `expected ${JSON.stringify(init)} to be blocked`,
      ).toBe(true);
    }

    const allowed: KeyboardEventInit[] = [
      { key: "c", ctrlKey: true },
      { key: "v", ctrlKey: true },
      { key: "x", ctrlKey: true },
      { key: "a", ctrlKey: true },
      { key: "z", ctrlKey: true },
      { key: "ArrowLeft" },
      { key: "ArrowRight" },
      { key: "Delete" },
      { key: " " },
    ];
    for (const init of allowed) {
      expect(
        keyDown(target, init).defaultPrevented,
        `expected ${JSON.stringify(init)} to pass`,
      ).toBe(false);
    }
  });
});
