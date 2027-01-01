// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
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
    restartNeeded: false,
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

  it("renders the lute link before the name and the GitHub link after the menu items, both outside the nav list", async () => {
    render(<App setupClient={completedSetup} />);

    const nav = await screen.findByRole("navigation", { name: "Primary" });
    const navButtons = within(nav).getAllByRole("button");
    const website = screen.getByRole("button", { name: "Website" });
    const github = screen.getByRole("button", { name: "GitHub" });
    const main = screen.getByRole("main");

    expect(navButtons.map((button) => button.textContent)).toEqual([
      "Restore",
      "Queue",
      "History",
      "Settings",
    ]);
    expect(nav).not.toContainElement(website);
    expect(nav).not.toContainElement(github);
    expect(website.querySelector("svg")).not.toBeNull();
    expect(github.querySelector("svg")).not.toBeNull();

    const follows = (first: Element, second: Element) =>
      (first.compareDocumentPosition(second) & Node.DOCUMENT_POSITION_FOLLOWING) !== 0;
    expect(website.compareDocumentPosition(screen.getByText("Melomae")) & Node.DOCUMENT_POSITION_FOLLOWING).not.toBe(0);
    expect(follows(website, navButtons[0])).toBe(true);
    expect(follows(navButtons[3], github)).toBe(true);
    expect(follows(github, main)).toBe(true);
  });

  it("opens melomaeWebsite and melomaeSource when the icon links are activated", async () => {
    const openLink = vi.fn(async () => {});
    render(<App setupClient={{ ...completedSetup, openLink }} />);

    fireEvent.click(await screen.findByRole("button", { name: "Website" }));
    expect(openLink).toHaveBeenCalledWith("melomaeWebsite");

    fireEvent.click(screen.getByRole("button", { name: "GitHub" }));
    expect(openLink).toHaveBeenCalledWith("melomaeSource");
  });

  it("shows a tooltip on hover and focus for each icon link", async () => {
    render(<App setupClient={completedSetup} />);

    const website = await screen.findByRole("button", { name: "Website" });
    const github = screen.getByRole("button", { name: "GitHub" });
    const websiteTip = document.getElementById("tip-shell-website");
    const githubTip = document.getElementById("tip-shell-github");

    expect(websiteTip).toHaveAttribute("role", "tooltip");
    expect(websiteTip).toHaveTextContent("Website");
    expect(websiteTip).toHaveAttribute("hidden");
    expect(githubTip).toHaveAttribute("role", "tooltip");
    expect(githubTip).toHaveTextContent("GitHub");
    expect(githubTip).toHaveAttribute("hidden");

    fireEvent.mouseEnter(website);
    expect(websiteTip).not.toHaveAttribute("hidden");
    expect(website).toHaveAttribute("aria-describedby", "tip-shell-website");
    fireEvent.mouseLeave(website);
    fireEvent.blur(website);
    expect(websiteTip).toHaveAttribute("hidden");

    fireEvent.focus(github);
    expect(githubTip).not.toHaveAttribute("hidden");
    expect(github).toHaveAttribute("aria-describedby", "tip-shell-github");
    fireEvent.keyDown(document, { key: "Escape" });
    expect(githubTip).toHaveAttribute("hidden");
  });

  it("shows the shell error when a link cannot open and clears it after the next success", async () => {
    const openLink = vi
      .fn()
      .mockRejectedValueOnce({
        code: "link_unavailable",
        message:
          "That link or file is not available. Check that a browser is installed, or reinstall Melomae to restore the file.",
        detail: "opener missing",
      })
      .mockResolvedValueOnce(undefined);
    render(<App setupClient={{ ...completedSetup, openLink }} />);

    fireEvent.click(await screen.findByRole("button", { name: "Website" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "That link or file is not available. Check that a browser is installed, or reinstall Melomae to restore the file.",
    );
    expect(screen.getByText("opener missing")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "GitHub" }));
    await waitFor(() => {
      expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    });
  });

  it("shows the fallback shell error for a non-structured failure", async () => {
    const openLink = vi.fn().mockRejectedValueOnce(new Error("no browser"));
    render(<App setupClient={{ ...completedSetup, openLink }} />);

    fireEvent.click(await screen.findByRole("button", { name: "GitHub" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Melomae could not open that link. Check that a browser is installed, and try again.",
    );
    expect(screen.getByText("Error: no browser")).toBeInTheDocument();
  });

  it("keeps a late link failure from returning after a newer link succeeds", async () => {
    let rejectWebsite: (reason?: unknown) => void = () => {};
    let resolveGithub: () => void = () => {};
    const openLink = vi
      .fn()
      .mockImplementationOnce(
        () =>
          new Promise<void>((_, reject) => {
            rejectWebsite = reject;
          }),
      )
      .mockImplementationOnce(
        () =>
          new Promise<void>((resolve) => {
            resolveGithub = resolve;
          }),
      );
    render(<App setupClient={{ ...completedSetup, openLink }} />);

    fireEvent.click(await screen.findByRole("button", { name: "Website" }));
    fireEvent.click(screen.getByRole("button", { name: "GitHub" }));
    resolveGithub();
    await act(async () => {
      await Promise.resolve();
    });
    expect(openLink).toHaveBeenCalledTimes(2);
    await act(async () => {
      rejectWebsite({
        code: "link_unavailable",
        message:
          "That link or file is not available. Check that a browser is installed, or reinstall Melomae to restore the file.",
        detail: "late failure",
      });
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("keeps a newer link failure when an older link failure arrives later", async () => {
    let rejectWebsite: (reason?: unknown) => void = () => {};
    let rejectGithub: (reason?: unknown) => void = () => {};
    const openLink = vi
      .fn()
      .mockImplementationOnce(
        () =>
          new Promise<void>((_, reject) => {
            rejectWebsite = reject;
          }),
      )
      .mockImplementationOnce(
        () =>
          new Promise<void>((_, reject) => {
            rejectGithub = reject;
          }),
      );
    render(<App setupClient={{ ...completedSetup, openLink }} />);

    fireEvent.click(await screen.findByRole("button", { name: "Website" }));
    fireEvent.click(screen.getByRole("button", { name: "GitHub" }));
    await act(async () => {
      rejectGithub({
        code: "link_unavailable",
        message:
          "That link or file is not available. Check that a browser is installed, or reinstall Melomae to restore the file.",
        detail: "github failure",
      });
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "That link or file is not available. Check that a browser is installed, or reinstall Melomae to restore the file.",
    );
    expect(screen.getByText("github failure")).toBeInTheDocument();
    await act(async () => {
      rejectWebsite({
        code: "link_unavailable",
        message:
          "That link or file is not available. Check that a browser is installed, or reinstall Melomae to restore the file.",
        detail: "website failure",
      });
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(screen.getAllByRole("alert")).toHaveLength(1);
    expect(screen.getByText("github failure")).toBeInTheDocument();
    expect(screen.queryByText("website failure")).not.toBeInTheDocument();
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

  it("shows the WhiteLicorice profile link beside the GitHub icon with its visible text", async () => {
    render(<App setupClient={completedSetup} />);

    const github = await screen.findByRole("button", { name: "GitHub" });
    const profile = await screen.findByRole("link", {
      name: /GitHub profile/i,
    });

    expect(profile).toHaveTextContent(/^by WhiteLicorice$/);
    const accessibleName =
      profile.getAttribute("aria-label") ?? profile.textContent ?? "";
    expect(accessibleName).toContain("by WhiteLicorice");
    expect(accessibleName.toLowerCase()).toContain("github profile");
    expect(profile).toHaveAttribute(
      "href",
      "https://github.com/WhiteLicorice",
    );
    expect(profile.parentElement).toBe(github.parentElement);
    expect(
      github.compareDocumentPosition(profile) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).not.toBe(0);
    expect(profile).toHaveClass("rail-profile-link");
  });

  it("opens the GitHub profile and keeps the repository icon link separate", async () => {
    const openLink = vi.fn(async () => {});
    render(<App setupClient={{ ...completedSetup, openLink }} />);

    const github = await screen.findByRole("button", { name: "GitHub" });
    const profile = await screen.findByRole("link", {
      name: /GitHub profile/i,
    });

    fireEvent.click(profile);
    expect(openLink).toHaveBeenLastCalledWith("whiteLicoriceProfile");

    fireEvent.click(github);
    expect(openLink).toHaveBeenLastCalledWith("melomaeSource");
  });

  it("routes a middle click on the profile link through openLink and leaves right click alone", async () => {
    const openLink = vi.fn(async () => {});
    render(<App setupClient={{ ...completedSetup, openLink }} />);

    const profile = await screen.findByRole("link", {
      name: /GitHub profile/i,
    });

    const middle = new MouseEvent("auxclick", {
      bubbles: true,
      cancelable: true,
      button: 1,
    });
    profile.dispatchEvent(middle);
    expect(middle.defaultPrevented).toBe(true);
    expect(openLink).toHaveBeenLastCalledWith("whiteLicoriceProfile");

    openLink.mockClear();
    const right = new MouseEvent("auxclick", {
      bubbles: true,
      cancelable: true,
      button: 2,
    });
    profile.dispatchEvent(right);
    expect(right.defaultPrevented).toBe(false);
    expect(openLink).not.toHaveBeenCalled();
  });

  it("places the profile link after the GitHub icon in keyboard order and focuses it", async () => {
    render(<App setupClient={completedSetup} />);

    const github = await screen.findByRole("button", { name: "GitHub" });
    const profile = await screen.findByRole("link", {
      name: /GitHub profile/i,
    });

    const focusables = Array.from(
      document.querySelectorAll<HTMLElement>(
        'a[href], button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])',
      ),
    );
    expect(focusables.indexOf(profile)).toBe(focusables.indexOf(github) + 1);
    expect(profile).not.toBeDisabled();
    profile.focus();
    expect(profile).toHaveFocus();
  });
});
