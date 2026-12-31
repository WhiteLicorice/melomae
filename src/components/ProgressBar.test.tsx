// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";

import { ProgressBar } from "./ProgressBar";

describe("ProgressBar", () => {
  afterEach(() => {
    cleanup();
  });

  it("renders percent width and tabular value when progress is known", () => {
    render(<ProgressBar label="Batch progress" value={64} />);
    const bar = screen.getByRole("progressbar", { name: "Batch progress" });
    expect(bar).toHaveAttribute("aria-valuenow", "64");
    expect(bar).toHaveAttribute("aria-valuetext", "64%");
    const fill = bar.querySelector(".progress-fill") as HTMLElement;
    expect(fill.style.width).toBe("64%");
    expect(screen.getByText("64%")).toHaveClass("tabular");
  });

  it("leaves track empty and shows the stage word when value is unknown", () => {
    render(<ProgressBar label="Scan progress" value={null} stage="Scanning" />);
    const bar = screen.getByRole("progressbar", { name: "Scan progress" });
    expect(bar).not.toHaveAttribute("aria-valuenow");
    expect(bar).toHaveAttribute("aria-valuetext", "Scanning");
    const fill = bar.querySelector(".progress-fill") as HTMLElement;
    expect(fill.style.width).toBe("0%");
    expect(screen.getByText("Scanning")).toBeInTheDocument();
  });

  it("hides visible stage text when showStageText is false while keeping aria-valuetext", () => {
    render(<ProgressBar label="Active progress" value={null} stage="Reading" showStageText={false} />);
    const bar = screen.getByRole("progressbar", { name: "Active progress" });
    expect(bar).not.toHaveAttribute("aria-valuenow");
    expect(bar).toHaveAttribute("aria-valuetext", "Reading");
    expect(screen.queryByText("Reading")).not.toBeInTheDocument();
  });

  it("clamps out-of-range values to 0..100", () => {
    const { rerender } = render(<ProgressBar label="Job" value={-10} />);
    expect(screen.getByRole("progressbar")).toHaveAttribute("aria-valuenow", "0");
    rerender(<ProgressBar label="Job" value={140} />);
    expect(screen.getByRole("progressbar")).toHaveAttribute("aria-valuenow", "100");
  });
});
