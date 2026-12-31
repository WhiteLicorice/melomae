// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { ConfirmDialog } from "./ConfirmDialog";

describe("ConfirmDialog", () => {
  afterEach(() => {
    cleanup();
  });

  it("renders nothing when closed", () => {
    render(
      <ConfirmDialog
        open={false}
        title="Cancel batch?"
        description="Running work stops."
        confirmLabel="Cancel batch"
        onConfirm={vi.fn()}
        onCancel={vi.fn()}
      />,
    );
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("renders an accessible modal dialog and handles confirm, cancel, and Escape", () => {
    const onConfirm = vi.fn();
    const onCancel = vi.fn();
    render(
      <ConfirmDialog
        open
        title="Cancel batch?"
        description="Running work stops. Finished files stay on disk."
        confirmLabel="Stop batch"
        tone="danger"
        onConfirm={onConfirm}
        onCancel={onCancel}
      />,
    );

    const dialog = screen.getByRole("dialog", { name: "Cancel batch?" });
    expect(dialog).toHaveAttribute("aria-modal", "true");
    expect(dialog).toHaveAccessibleDescription(
      "Running work stops. Finished files stay on disk.",
    );
    expect(document.activeElement).toBe(
      screen.getByRole("button", { name: "Cancel" }),
    );

    fireEvent.click(screen.getByRole("button", { name: "Stop batch" }));
    expect(onConfirm).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(onCancel).toHaveBeenCalledTimes(1);

    fireEvent.keyDown(document, { key: "Escape" });
    expect(onCancel).toHaveBeenCalledTimes(2);
  });

  it("uses a native dialog element and traps Tab and Shift+Tab inside", () => {
    render(
      <div>
        <button type="button">Behind modal</button>
        <ConfirmDialog
          open
          title="Cancel batch?"
          description="Running work stops."
          confirmLabel="Stop batch"
          onConfirm={vi.fn()}
          onCancel={vi.fn()}
        />
      </div>,
    );

    const dialog = screen.getByRole("dialog", { name: "Cancel batch?" });
    expect(dialog.tagName).toBe("DIALOG");
    const cancelBtn = screen.getByRole("button", { name: "Cancel" });
    const confirmBtn = screen.getByRole("button", { name: "Stop batch" });

    cancelBtn.focus();
    fireEvent.keyDown(dialog, { key: "Tab", shiftKey: true });
    expect(document.activeElement).toBe(confirmBtn);

    fireEvent.keyDown(dialog, { key: "Tab" });
    expect(document.activeElement).toBe(cancelBtn);
  });

  it("falls back to the screen heading when the opener is disabled on close", () => {
    const { rerender } = render(
      <div>
        <h1 id="heading-queue" tabIndex={-1}>Queue</h1>
        <button type="button">Cancel all</button>
        <ConfirmDialog
          open={false}
          title="Cancel batch?"
          description="Running work stops."
          confirmLabel="Stop batch"
          onConfirm={vi.fn()}
          onCancel={vi.fn()}
        />
      </div>,
    );

    const opener = screen.getByRole("button", { name: "Cancel all" });
    opener.focus();
    rerender(
      <div>
        <h1 id="heading-queue" tabIndex={-1}>Queue</h1>
        <button type="button">Cancel all</button>
        <ConfirmDialog
          open
          title="Cancel batch?"
          description="Running work stops."
          confirmLabel="Stop batch"
          onConfirm={vi.fn()}
          onCancel={vi.fn()}
        />
      </div>,
    );

    rerender(
      <div>
        <h1 id="heading-queue" tabIndex={-1}>Queue</h1>
        <button type="button" disabled>Cancel all</button>
        <ConfirmDialog
          open={false}
          title="Cancel batch?"
          description="Running work stops."
          confirmLabel="Stop batch"
          onConfirm={vi.fn()}
          onCancel={vi.fn()}
        />
      </div>,
    );

    expect(document.activeElement).toBe(document.getElementById("heading-queue"));
  });

  it("falls back to the screen heading when the opener is gone on close", () => {
    const { rerender } = render(
      <div>
        <h1 id="heading-queue" tabIndex={-1}>Queue</h1>
        <button type="button">Open dialog</button>
        <ConfirmDialog
          open={false}
          title="Cancel batch?"
          description="Running work stops."
          confirmLabel="Stop batch"
          onConfirm={vi.fn()}
          onCancel={vi.fn()}
        />
      </div>,
    );

    const opener = screen.getByRole("button", { name: "Open dialog" });
    opener.focus();
    rerender(
      <div>
        <h1 id="heading-queue" tabIndex={-1}>Queue</h1>
        <button type="button">Open dialog</button>
        <ConfirmDialog
          open
          title="Cancel batch?"
          description="Running work stops."
          confirmLabel="Stop batch"
          onConfirm={vi.fn()}
          onCancel={vi.fn()}
        />
      </div>,
    );

    rerender(
      <div>
        <h1 id="heading-queue" tabIndex={-1}>Queue</h1>
        <ConfirmDialog
          open={false}
          title="Cancel batch?"
          description="Running work stops."
          confirmLabel="Stop batch"
          onConfirm={vi.fn()}
          onCancel={vi.fn()}
        />
      </div>,
    );

    expect(document.activeElement).toBe(document.getElementById("heading-queue"));
  });

  it("keeps focus and avoids closing on rerender with a new onCancel identity", () => {
    const firstCancel = vi.fn();
    const secondCancel = vi.fn();
    const { rerender } = render(
      <ConfirmDialog
        open
        title="Cancel batch?"
        description="Running work stops."
        confirmLabel="Stop batch"
        onConfirm={vi.fn()}
        onCancel={firstCancel}
      />,
    );

    const confirmBtn = screen.getByRole("button", { name: "Stop batch" });
    confirmBtn.focus();
    expect(document.activeElement).toBe(confirmBtn);

    rerender(
      <ConfirmDialog
        open
        title="Cancel batch?"
        description="Running work stops."
        confirmLabel="Stop batch"
        onConfirm={vi.fn()}
        onCancel={secondCancel}
      />,
    );

    expect(document.activeElement).toBe(confirmBtn);
    fireEvent.keyDown(document, { key: "Escape" });
    expect(firstCancel).not.toHaveBeenCalled();
    expect(secondCancel).toHaveBeenCalledTimes(1);
  });

  it("falls back to the screen heading when opened with focus on body", () => {
    const { rerender } = render(
      <div>
        <h1 id="heading-queue" tabIndex={-1}>Queue</h1>
        <ConfirmDialog
          open
          title="Cancel batch?"
          description="Running work stops."
          confirmLabel="Stop batch"
          onConfirm={vi.fn()}
          onCancel={vi.fn()}
        />
      </div>,
    );

    rerender(
      <div>
        <h1 id="heading-queue" tabIndex={-1}>Queue</h1>
        <ConfirmDialog
          open={false}
          title="Cancel batch?"
          description="Running work stops."
          confirmLabel="Stop batch"
          onConfirm={vi.fn()}
          onCancel={vi.fn()}
        />
      </div>,
    );

    expect(document.activeElement).toBe(document.getElementById("heading-queue"));
  });
});
