// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";

import { StatusChip } from "./StatusChip";

describe("StatusChip", () => {
  afterEach(() => {
    cleanup();
  });

  it("renders word, default shape glyph, and tone class", () => {
    const { rerender } = render(<StatusChip tone="ok" label="Saved" />);
    const okChip = screen.getByText("Saved");
    expect(okChip).toHaveClass("status-chip", "status-chip-ok");
    expect(okChip.textContent).toContain("●");

    rerender(<StatusChip tone="warn" label="Stored value invalid" />);
    expect(screen.getByText("Stored value invalid")).toHaveClass("status-chip-warn");
    expect(screen.getByText("Stored value invalid").textContent).toContain("▲");

    rerender(<StatusChip tone="danger" label="Model missing" />);
    expect(screen.getByText("Model missing")).toHaveClass("status-chip-danger");
    expect(screen.getByText("Model missing").textContent).toContain("✕");

    rerender(<StatusChip tone="muted" label="No GPU" />);
    expect(screen.getByText("No GPU")).toHaveClass("status-chip-muted");
    expect(screen.getByText("No GPU").textContent).toContain("○");
  });

  it("allows an explicit shape override and hides the glyph from screen readers", () => {
    render(<StatusChip tone="muted" shape="open-dot" label="Saving" />);
    const chip = screen.getByText("Saving");
    const glyph = chip.querySelector("span[aria-hidden='true']");
    expect(glyph).toHaveTextContent("◌");
  });
});
