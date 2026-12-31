// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { ErrorAlert } from "./ErrorAlert";

describe("ErrorAlert", () => {
  afterEach(() => {
    cleanup();
  });

  it("renders message, Details disclosure, and optional retry action", () => {
    const onRetry = vi.fn();
    render(
      <ErrorAlert
        error={{
          code: "store_error",
          message: "Melomae could not read the queue. Try again.",
          detail: "sqlite busy",
        }}
        onRetry={onRetry}
      />,
    );

    const alert = screen.getByRole("alert");
    expect(alert).toHaveTextContent(
      "Melomae could not read the queue. Try again.",
    );
    expect(alert).not.toHaveTextContent("sqlite busy");
    expect(screen.getByText("Details")).toBeInTheDocument();
    expect(screen.getByText("sqlite busy")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(onRetry).toHaveBeenCalledTimes(1);
  });

  it("renders an accessible heading when title is provided", () => {
    render(
      <ErrorAlert
        title="Could not load"
        error={{
          code: "internal",
          message: "Melomae could not load. Try again.",
          detail: "raw error",
        }}
      />,
    );

    const heading = screen.getByRole("heading", {
      level: 1,
      name: "Could not load",
    });
    expect(heading).toHaveAttribute("tabindex", "-1");
    expect(screen.getByRole("region", { name: "Could not load" })).toHaveAttribute(
      "aria-labelledby",
      "heading-error",
    );
    expect(screen.getByRole("alert")).toHaveTextContent(
      "Melomae could not load. Try again.",
    );
    expect(screen.getByRole("alert")).not.toHaveTextContent("raw error");
    expect(screen.queryByRole("button", { name: "Try again" })).not.toBeInTheDocument();
  });

  it("hides Details when detail is empty, blank, or duplicates message", () => {
    const message = "The output folder D:\\Missing does not exist.";
    const { rerender } = render(
      <ErrorAlert
        error={{ code: "output_folder_invalid", message, detail: "" }}
      />,
    );
    expect(screen.queryByText("Details")).not.toBeInTheDocument();

    rerender(
      <ErrorAlert
        error={{ code: "output_folder_invalid", message, detail: "   " }}
      />,
    );
    expect(screen.queryByText("Details")).not.toBeInTheDocument();

    rerender(
      <ErrorAlert
        error={{
          code: "output_folder_invalid",
          message,
          detail: `  ${message}  `,
        }}
      />,
    );
    expect(screen.queryByText("Details")).not.toBeInTheDocument();
  });

  it("renders a plain outlined button when retryVariant is secondary", () => {
    render(
      <ErrorAlert
        error={{
          code: "output_folder_invalid",
          message: "The output folder D:\\Missing does not exist.",
          detail: "",
        }}
        onRetry={vi.fn()}
        retryVariant="secondary"
      />,
    );
    const btn = screen.getByRole("button", { name: "Try again" });
    expect(btn).toHaveClass("btn");
    expect(btn).not.toHaveClass("btn-primary");
  });

  it("shows the system runtime sentence, Microsoft primary button, and Try again with Details", async () => {
    const message =
      "The Microsoft Visual C++ runtime is missing or too old.";
    const detail =
      "Missing Microsoft Visual C++ runtime files: vcruntime140.dll at C:\\Windows\\System32";
    const onRetry = vi.fn();
    const onOpenLink = vi.fn(async () => {});
    render(
      <ErrorAlert
        error={{ code: "system_runtime_missing", message, detail }}
        onRetry={onRetry}
        onOpenLink={onOpenLink}
      />,
    );

    const alertPanel = screen.getByTestId("system-runtime-alert");
    expect(alertPanel).toHaveClass("error-banner");
    const announcement = screen.getByRole("alert");
    expect(announcement).toHaveTextContent(message);
    expect(announcement).not.toHaveTextContent("vcruntime140.dll");
    expect(screen.getByText("Details")).toBeInTheDocument();
    expect(screen.getByText(detail)).toBeInTheDocument();

    const microsoft = screen.getByRole("button", {
      name: "Get it from Microsoft",
    });
    const tryAgain = screen.getByRole("button", { name: "Try again" });
    expect(microsoft).toHaveClass("btn", "btn-primary");
    expect(tryAgain).toHaveClass("btn");
    expect(tryAgain).not.toHaveClass("btn-primary");
    expect(microsoft.tabIndex).toBe(0);
    expect(tryAgain.tabIndex).toBe(0);
    expect(
      microsoft.compareDocumentPosition(tryAgain) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    microsoft.focus();
    expect(document.activeElement).toBe(microsoft);
    tryAgain.focus();
    expect(document.activeElement).toBe(tryAgain);

    fireEvent.click(microsoft);
    await waitFor(() => expect(onOpenLink).toHaveBeenCalledWith("vcRedist"));
    fireEvent.click(tryAgain);
    expect(onRetry).toHaveBeenCalledTimes(1);
  });

  it("hides Try again when a system runtime error has no retry action", () => {
    render(
      <ErrorAlert
        error={{
          code: "system_runtime_missing",
          message: "The Microsoft Visual C++ runtime is missing or too old.",
          detail: "missing",
        }}
        onOpenLink={vi.fn(async () => {})}
      />,
    );
    expect(
      screen.getByRole("button", { name: "Get it from Microsoft" }),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Try again" }),
    ).not.toBeInTheDocument();
  });

  it("announces a rejected link open and keeps focus on the primary button", async () => {
    const onOpenLink = vi.fn(async () => {
      throw new Error("no browser");
    });
    render(
      <ErrorAlert
        error={{
          code: "system_runtime_missing",
          message: "The Microsoft Visual C++ runtime is missing or too old.",
          detail: "missing",
        }}
        onOpenLink={onOpenLink}
      />,
    );
    const microsoft = screen.getByRole("button", {
      name: "Get it from Microsoft",
    });
    microsoft.focus();
    fireEvent.click(microsoft);

    await waitFor(() => expect(onOpenLink).toHaveBeenCalledWith("vcRedist"));
    const openFailure = await screen.findByText(
      "Melomae could not open the link. Check that a browser is installed, and try again.",
    );
    expect(openFailure).toHaveAttribute("role", "alert");
    expect(document.activeElement).toBe(microsoft);
  });
});
