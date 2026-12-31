// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { HelpTip } from "./HelpTip";

describe("HelpTip", () => {
  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  it("links the tooltip id with aria-describedby and opens on hover, focus, and click", () => {
    vi.useFakeTimers();
    try {
      render(
        <div>
          <input aria-label="Folder" aria-describedby="tip-folder" />
          <HelpTip
            id="tip-folder"
            label="Folder"
            text="Mirrors the input folder tree."
          />
        </div>,
      );

      const input = screen.getByLabelText("Folder");
      expect(input).toHaveAttribute("aria-describedby", "tip-folder");

      const trigger = screen.getByRole("button", { name: "Help: Folder" });
      const tooltip = document.getElementById("tip-folder");
      expect(tooltip).toHaveAttribute("role", "tooltip");
      expect(tooltip).toHaveAttribute("hidden");

      fireEvent.mouseEnter(trigger);
      expect(tooltip).not.toHaveAttribute("hidden");
      fireEvent.mouseLeave(trigger);
      act(() => {
        vi.advanceTimersByTime(200);
      });
      expect(tooltip).toHaveAttribute("hidden");

      fireEvent.focus(trigger);
      expect(tooltip).not.toHaveAttribute("hidden");
      fireEvent.blur(trigger);
      expect(tooltip).toHaveAttribute("hidden");

      fireEvent.click(trigger);
      expect(tooltip).not.toHaveAttribute("hidden");
      expect(trigger).toHaveAttribute("aria-expanded", "true");
      expect(trigger).toHaveAttribute("aria-describedby", "tip-folder");

      fireEvent.keyDown(document, { key: "Escape" });
      expect(tooltip).toHaveAttribute("hidden");
      expect(trigger).toHaveAttribute("aria-expanded", "false");
      expect(trigger).not.toHaveAttribute("aria-describedby");
    } finally {
      vi.useRealTimers();
    }
  });

  it("stays open when the pointer moves from the trigger onto the tooltip", () => {
    vi.useFakeTimers();
    try {
      render(
        <HelpTip
          id="tip-hover"
          label="Hover"
          text="You can hover this text."
        />,
      );

      const trigger = screen.getByRole("button", { name: "Help: Hover" });
      const tooltip = document.getElementById("tip-hover")!;

      fireEvent.mouseEnter(trigger);
      expect(tooltip).not.toHaveAttribute("hidden");

      // Pointer crosses the gap from trigger into popup.
      fireEvent.mouseLeave(trigger);
      act(() => {
        vi.advanceTimersByTime(50);
      });
      fireEvent.mouseEnter(tooltip);
      act(() => {
        vi.advanceTimersByTime(300);
      });
      expect(tooltip).not.toHaveAttribute("hidden");

      // Leaving the popup closes it after the grace delay.
      fireEvent.mouseLeave(tooltip);
      act(() => {
        vi.advanceTimersByTime(250);
      });
      expect(tooltip).toHaveAttribute("hidden");
    } finally {
      vi.useRealTimers();
    }
  });

  it("closes on a second click even when the trigger keeps focus", () => {
    render(
      <HelpTip
        id="tip-toggle"
        label="Toggle"
        text="Click again to close."
      />,
    );

    const trigger = screen.getByRole("button", { name: "Help: Toggle" });
    const tooltip = document.getElementById("tip-toggle")!;

    fireEvent.mouseEnter(trigger);
    fireEvent.focus(trigger);
    fireEvent.click(trigger);
    expect(tooltip).not.toHaveAttribute("hidden");
    expect(trigger).toHaveAttribute("aria-expanded", "true");

    // Second click while focused and hovered must close the tooltip.
    fireEvent.click(trigger);
    expect(tooltip).toHaveAttribute("hidden");
    expect(trigger).toHaveAttribute("aria-expanded", "false");

    // Third click while still focused re-opens it.
    fireEvent.click(trigger);
    expect(tooltip).not.toHaveAttribute("hidden");
    expect(trigger).toHaveAttribute("aria-expanded", "true");
  });

  it("closes on outside click when pinned open", () => {
    render(
      <div>
        <button type="button">Outside</button>
        <HelpTip id="tip-pin" label="Pin" text="Stays open until dismissed." />
      </div>,
    );

    const trigger = screen.getByRole("button", { name: "Help: Pin" });
    const tooltip = document.getElementById("tip-pin");
    fireEvent.click(trigger);
    expect(tooltip).not.toHaveAttribute("hidden");

    fireEvent.mouseDown(screen.getByRole("button", { name: "Outside" }));
    expect(tooltip).toHaveAttribute("hidden");
  });

  it("clamps popup position inside the viewport near right and bottom edges", () => {
    Object.defineProperty(window, "innerWidth", {
      configurable: true,
      value: 400,
    });
    Object.defineProperty(window, "innerHeight", {
      configurable: true,
      value: 300,
    });

    render(
      <HelpTip
        id="tip-edge"
        label="Edge"
        text="Stays inside narrow windows."
      />,
    );

    const trigger = screen.getByRole("button", { name: "Help: Edge" });
    const tooltip = document.getElementById("tip-edge")!;

    vi.spyOn(trigger, "getBoundingClientRect").mockReturnValue({
      top: 260,
      bottom: 280,
      left: 370,
      right: 390,
      width: 20,
      height: 20,
      x: 370,
      y: 260,
      toJSON: () => ({}),
    });
    vi.spyOn(tooltip, "getBoundingClientRect").mockReturnValue({
      top: 0,
      bottom: 60,
      left: 0,
      right: 240,
      width: 240,
      height: 60,
      x: 0,
      y: 0,
      toJSON: () => ({}),
    });

    fireEvent.click(trigger);

    const left = Number.parseFloat(tooltip.style.left);
    const top = Number.parseFloat(tooltip.style.top);
    expect(left).toBe(152); // 400 - 240 - 8
    expect(top).toBe(194); // 260 - 60 - 6
  });

  it("renders optional rich children with popupClassName and keeps aria-describedby wiring", () => {
    render(
      <HelpTip
        id="tip-rich"
        label="Rich"
        popupClassName="custom-rich-popup"
      >
        <span data-testid="rich-body">Formatted content</span>
      </HelpTip>,
    );

    const trigger = screen.getByRole("button", { name: "Help: Rich" });
    const tooltip = document.getElementById("tip-rich")!;
    expect(tooltip).toHaveClass("help-tip-popup", "custom-rich-popup");

    fireEvent.click(trigger);
    expect(trigger).toHaveAttribute("aria-describedby", "tip-rich");
    expect(screen.getByTestId("rich-body")).toHaveTextContent("Formatted content");
  });
});
