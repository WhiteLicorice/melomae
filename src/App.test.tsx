import { cleanup, render, screen } from "@testing-library/react";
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
  });

  it("renders the Melomae title", async () => {
    invokeMock.mockResolvedValue(readyState);
    render(<App />);

    expect(
      await screen.findByRole("heading", { name: "Melomae" }),
    ).toBeInTheDocument();
  });

  it("shows the app state from the get_app_state command", async () => {
    invokeMock.mockResolvedValue(readyState);
    render(<App />);

    expect(await screen.findByText("Model ready")).toBeInTheDocument();
    expect(screen.getByText("Device: auto")).toBeInTheDocument();
    expect(screen.getByText("Output format: flac")).toBeInTheDocument();
    expect(invokeMock).toHaveBeenCalledWith(
      "get_app_state",
      undefined,
      undefined,
    );
  });

  it("shows the plain message first and the detail behind it", async () => {
    invokeMock.mockRejectedValue({
      code: "store_error",
      message: "Melomae could not save to its database. Try again.",
      detail: "database is locked (raw detail)",
    });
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
  });
});
