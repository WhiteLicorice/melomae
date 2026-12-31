import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import App from "./App";
import type { SetupClient } from "./bridge/setupClient";

const completedSetup: SetupClient = {
  getSetup: async () => ({
    completedSteps: ["caveat", "outputFolder", "benchmark"],
    benchmark: null,
  }),
  completeSetupStep: async () => ({
    completedSteps: ["caveat", "outputFolder", "benchmark"],
    benchmark: null,
  }),
  runBenchmark: async () => ({
    cpuMinutes: 12.0,
    gpuMinutes: null,
    gpuFailed: null,
    measuredAt: "2026-12-31T00:00:00Z",
  }),
  cancelBenchmark: async () => {},
  openLink: async () => {},
  openCudaAgreement: async () => {},
  openCudaLicenses: async () => {},
};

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
  device: { configured: "auto", gpuAvailable: false, nvidiaGpu: true },
  model: {
    state: "ready",
    path: "apollo.onnx",
    expectedSha256: "pin",
    actualSha256: "pin",
  },
  cuda: {
    consent: "not_asked",
    agreements: [],
    otherComponents: [],
    installed: false,
    libDir: null,
  },
};

describe("App shell", () => {
  afterEach(() => {
    cleanup();
  });

  beforeEach(() => {
    invokeMock.mockReset();
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_app_state") return Promise.resolve(readyState);
      if (command === "list_jobs" || command === "list_triage_items") {
        return Promise.resolve([]);
      }
      if (command === "list_history_page") {
        return Promise.resolve({ rows: [], nextCursor: null, total: 0 });
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });
    window.location.hash = "";
  });

  it("renders a named nav landmark with the four destinations and no footer", async () => {
    render(<App setupClient={completedSetup} />);

    const nav = await screen.findByRole("navigation", { name: "Primary" });
    const buttons = within(nav).getAllByRole("button");
    expect(buttons.map((b) => b.textContent)).toEqual([
      "Restore",
      "Queue",
      "History",
      "Settings",
    ]);
    expect(within(nav).queryByText("Model ready")).not.toBeInTheDocument();
  });

  it("marks the active destination with aria-current='page' and switches screens", async () => {
    render(<App setupClient={completedSetup} />);

    const nav = await screen.findByRole("navigation", { name: "Primary" });
    const restoreBtn = within(nav).getByRole("button", { name: "Restore" });
    expect(restoreBtn).toHaveAttribute("aria-current", "page");
    expect(
      screen.getByRole("heading", { level: 1, name: "Restore" }),
    ).toBeInTheDocument();

    const queueBtn = within(nav).getByRole("button", { name: "Queue" });
    fireEvent.click(queueBtn);
    expect(queueBtn).toHaveAttribute("aria-current", "page");
    expect(restoreBtn).not.toHaveAttribute("aria-current");
    expect(
      screen.getByRole("heading", { level: 1, name: "Queue" }),
    ).toBeInTheDocument();

    const historyBtn = within(nav).getByRole("button", { name: "History" });
    fireEvent.click(historyBtn);
    expect(historyBtn).toHaveAttribute("aria-current", "page");
    expect(
      screen.getByRole("heading", { level: 1, name: "History" }),
    ).toBeInTheDocument();

    const settingsBtn = within(nav).getByRole("button", { name: "Settings" });
    fireEvent.click(settingsBtn);
    expect(settingsBtn).toHaveAttribute("aria-current", "page");
    expect(
      screen.getByRole("heading", { level: 1, name: "Settings" }),
    ).toBeInTheDocument();
  });

  it("makes the skip link the first focusable element targeting main content", async () => {
    render(<App setupClient={completedSetup} />);

    await screen.findByRole("navigation", { name: "Primary" });
    const skipLink = screen.getByRole("link", { name: "Skip to content" });
    expect(skipLink).toHaveAttribute("href", "#main-content");

    const focusables = document.querySelectorAll(
      'a[href], button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])',
    );
    expect(focusables[0]).toBe(skipLink);

    const main = screen.getByRole("main");
    expect(main).toHaveAttribute("id", "main-content");
  });

  it("shows empty states on Restore and History with no fake data", async () => {
    render(<App setupClient={completedSetup} />);

    const nav = await screen.findByRole("navigation", { name: "Primary" });
    fireEvent.click(within(nav).getByRole("button", { name: "Restore" }));
    expect(screen.getByRole("main")).toHaveTextContent("Drop music here");
    fireEvent.click(within(nav).getByRole("button", { name: "History" }));
    expect(await screen.findByText("No restores yet.")).toBeInTheDocument();
    expect(screen.getByRole("main")).not.toHaveTextContent(/not ready yet/i);
  });

  it("keeps the user on Settings and moves focus to main when activating the skip link", async () => {
    render(<App setupClient={completedSetup} />);

    const nav = await screen.findByRole("navigation", { name: "Primary" });
    const settingsBtn = within(nav).getByRole("button", { name: "Settings" });
    fireEvent.click(settingsBtn);
    expect(settingsBtn).toHaveAttribute("aria-current", "page");

    const skipLink = screen.getByRole("link", { name: "Skip to content" });
    fireEvent.click(skipLink);
    window.location.hash = "#main-content";
    fireEvent(window, new HashChangeEvent("hashchange"));

    expect(settingsBtn).toHaveAttribute("aria-current", "page");
    expect(
      screen.getByRole("heading", { level: 1, name: "Settings" }),
    ).toBeInTheDocument();
    expect(document.activeElement).toBe(screen.getByRole("main"));
  });

  it("updates the window title and moves focus to the screen heading on navigation", async () => {
    render(<App setupClient={completedSetup} />);

    const nav = await screen.findByRole("navigation", { name: "Primary" });
    expect(document.title).toBe("Restore - Melomae");

    fireEvent.click(within(nav).getByRole("button", { name: "Queue" }));
    expect(document.title).toBe("Queue - Melomae");
    expect(document.activeElement).toBe(
      screen.getByRole("heading", { level: 1, name: "Queue" }),
    );

    fireEvent.click(within(nav).getByRole("button", { name: "History" }));
    expect(document.title).toBe("History - Melomae");
    expect(document.activeElement).toBe(
      screen.getByRole("heading", { level: 1, name: "History" }),
    );
  });
});
