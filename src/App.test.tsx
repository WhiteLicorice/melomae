import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import App from "./App";

const invokeMock = vi.hoisted(() => vi.fn());

vi.mock("@tauri-apps/api/core", () => ({
  invoke: invokeMock,
  Channel: class {
    onmessage: unknown = null;
  },
}));

const readyState = {
  processStartId: 42,
  recovery: null,
  recoveryPending: false,
  pendingJobs: [],
  running: null,
  settings: {
    outputFolder: null,
    outputFormat: "flac",
    restoreDefault: true,
    device: "auto",
    volumeMatching: true,
  },
  device: { configured: "auto", gpuAvailable: false },
  model: {
    state: "ready",
    path: "apollo.onnx",
    expectedSha256: "pin",
    actualSha256: "pin",
  },
  cuda: {
    consent: "not_asked",
    agreements: [],
    installed: false,
    libDir: null,
  },
};

describe("App", () => {
  afterEach(() => {
    cleanup();
  });

  beforeEach(() => {
    invokeMock.mockReset();
    window.location.hash = "";
  });

  it("loads the app state from get_app_state and opens Restore by default", async () => {
    invokeMock.mockResolvedValue(readyState);
    render(<App />);

    expect(
      await screen.findByRole("heading", { level: 1, name: "Restore" }),
    ).toBeInTheDocument();
    expect(invokeMock).toHaveBeenCalledWith(
      "get_app_state",
      undefined,
      undefined,
    );
  });

  it("replaces the screen with an error state and Try again action on failed first load", async () => {
    invokeMock
      .mockRejectedValueOnce({
        code: "store_error",
        message: "Melomae could not save to its database. Try again.",
        detail: "database is locked (raw detail)",
      })
      .mockResolvedValueOnce(readyState);
    render(<App />);

    expect(
      await screen.findByText(
        "Melomae could not save to its database. Try again.",
      ),
    ).toBeInTheDocument();
    expect(screen.getByText("Details")).toBeInTheDocument();
    expect(
      screen.getByText("database is locked (raw detail)"),
    ).toBeInTheDocument();
    expect(screen.queryByText(/not ready yet/i)).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Try again" }));

    expect(
      await screen.findByRole("heading", { level: 1, name: "Restore" }),
    ).toBeInTheDocument();
    expect(screen.getByText(/not ready yet/i)).toBeInTheDocument();
  });
});
