import {
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import App from "../App";
import { AppShell } from "../components/AppShell";
import { ConfirmDialog } from "../components/ConfirmDialog";
import { scanScreen } from "../test/a11y";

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
  running: [],
  settings: {
    outputFolder: null,
    outputFormat: "flac",
    restoreDefault: true,
    device: "auto",
    volumeMatching: true,
    invalidKeys: [],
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

function mockReadyInvoke() {
  invokeMock.mockImplementation((command: string) => {
    if (command === "get_app_state") {
      return Promise.resolve(readyState);
    }
    if (command === "list_jobs" || command === "list_triage_items") {
      return Promise.resolve([]);
    }
    if (command === "set_settings") {
      return Promise.resolve(readyState.settings);
    }
    return Promise.reject(new Error(`Unexpected command: ${command}`));
  });
}

describe("accessibility scans of the shell and Settings", () => {
  afterEach(() => {
    cleanup();
  });

  beforeEach(() => {
    invokeMock.mockReset();
    window.location.hash = "";
    mockReadyInvoke();
  });

  it("scans the shell and every destination in the ready state", async () => {
    render(<App />);
    const nav = await screen.findByRole("navigation", { name: "Primary" });

    for (const label of ["Restore", "Queue", "History", "Settings"] as const) {
      fireEvent.click(within(nav).getByRole("button", { name: label }));
      expect(
        await screen.findByRole("heading", { level: 1, name: label }),
      ).toBeInTheDocument();
      await scanScreen(document.body);
    }
  });

  it("scans Settings with a tooltip open", async () => {
    render(<App />);
    const nav = await screen.findByRole("navigation", { name: "Primary" });
    fireEvent.click(within(nav).getByRole("button", { name: "Settings" }));
    await screen.findByRole("heading", { level: 1, name: "Settings" });

    const trigger = screen.getByRole("button", {
      name: "Help: Default output folder",
    });
    fireEvent.click(trigger);
    expect(trigger).toHaveAttribute("aria-expanded", "true");
    expect(document.getElementById("tip-output-folder")).not.toHaveAttribute("hidden");

    await scanScreen(document.body);
  });

  it("scans Settings with a save error shown", async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") {
        return Promise.resolve(readyState);
      }
      if (command === "list_jobs" || command === "list_triage_items") {
        return Promise.resolve([]);
      }
      if (command === "set_settings") {
        return Promise.reject({
          code: "store_error",
          message: "Melomae could not save your settings. Try again.",
          detail: "database is locked",
        });
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });

    render(<App />);
    const nav = await screen.findByRole("navigation", { name: "Primary" });
    fireEvent.click(within(nav).getByRole("button", { name: "Settings" }));
    const formatGroup = await screen.findByRole("radiogroup", {
      name: "Output format",
    });
    fireEvent.click(within(formatGroup).getByRole("radio", { name: "Opus" }));

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Melomae could not save your settings. Try again.",
    );
    await scanScreen(document.body);
  });

  it("scans the first-load error state", async () => {
    invokeMock.mockRejectedValueOnce({
      code: "store_error",
      message: "Melomae could not save to its database. Try again.",
      detail: "database is locked (raw detail)",
    });
    render(<App />);
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Melomae could not save to its database. Try again.",
    );

    await scanScreen(document.body);
  });

  it("scans an open confirm dialog inside the shell", async () => {
    render(
      <AppShell route="settings" onNavigate={() => {}}>
        <ConfirmDialog
          open
          title="Cancel batch?"
          description="Running work stops. Finished files stay on disk."
          confirmLabel="Stop batch"
          tone="danger"
          onConfirm={vi.fn()}
          onCancel={vi.fn()}
        />
      </AppShell>,
    );

    expect(screen.getByRole("dialog", { name: "Cancel batch?" })).toBeInTheDocument();
    await scanScreen(document.body);
  });
});
