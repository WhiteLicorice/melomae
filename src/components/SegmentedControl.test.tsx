// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { SegmentedControl } from "./SegmentedControl";

describe("SegmentedControl", () => {
  afterEach(() => {
    cleanup();
  });

  it("renders a radiogroup with roving tabindex and calls onChange on click", () => {
    const onChange = vi.fn();
    render(
      <SegmentedControl
        ariaLabel="Format"
        value="flac"
        options={[
          { value: "flac", label: "FLAC" },
          { value: "wav", label: "WAV" },
          { value: "opus", label: "Opus" },
        ]}
        onChange={onChange}
      />,
    );

    expect(screen.getByRole("radiogroup", { name: "Format" })).toBeInTheDocument();
    const flac = screen.getByRole("radio", { name: "FLAC" });
    const wav = screen.getByRole("radio", { name: "WAV" });
    expect(flac).toHaveAttribute("aria-checked", "true");
    expect(flac).toHaveAttribute("tabindex", "0");
    expect(wav).toHaveAttribute("aria-checked", "false");
    expect(wav).toHaveAttribute("tabindex", "-1");

    fireEvent.click(wav);
    expect(onChange).toHaveBeenCalledWith("wav");
  });

  it("moves focus and selection with arrow keys, Home, and End while skipping disabled options", () => {
    const onChange = vi.fn();
    render(
      <SegmentedControl
        ariaLabel="Device"
        value="auto"
        options={[
          { value: "auto", label: "Auto" },
          { value: "cpu", label: "CPU" },
          { value: "gpu", label: "GPU", disabled: true },
        ]}
        onChange={onChange}
      />,
    );

    const group = screen.getByRole("radiogroup", { name: "Device" });
    const auto = screen.getByRole("radio", { name: "Auto" });
    const cpu = screen.getByRole("radio", { name: "CPU" });
    const gpu = screen.getByRole("radio", { name: "GPU" });
    expect(gpu).toBeDisabled();

    auto.focus();
    fireEvent.keyDown(group, { key: "ArrowRight" });
    expect(document.activeElement).toBe(cpu);
    expect(onChange).toHaveBeenCalledWith("cpu");

    fireEvent.keyDown(group, { key: "ArrowRight" });
    expect(document.activeElement).toBe(auto);

    fireEvent.keyDown(group, { key: "End" });
    expect(document.activeElement).toBe(cpu);

    fireEvent.keyDown(group, { key: "Home" });
    expect(document.activeElement).toBe(auto);
  });

  it("ignores repeated key presses while a key is held", () => {
    const onChange = vi.fn();
    render(
      <SegmentedControl
        ariaLabel="Version"
        value="a"
        options={[
          { value: "a", label: "Source" },
          { value: "b", label: "Restored" },
        ]}
        onChange={onChange}
      />,
    );

    const group = screen.getByRole("radiogroup", { name: "Version" });
    const source = screen.getByRole("radio", { name: "Source" });
    source.focus();

    fireEvent.keyDown(group, { key: "ArrowRight", repeat: true });
    expect(onChange).not.toHaveBeenCalled();

    fireEvent.keyDown(group, { key: "ArrowRight", repeat: false });
    expect(onChange).toHaveBeenCalledTimes(1);
    expect(onChange).toHaveBeenCalledWith("b");
  });
});
