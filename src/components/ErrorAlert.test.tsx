import { cleanup, fireEvent, render, screen } from "@testing-library/react";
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
});
