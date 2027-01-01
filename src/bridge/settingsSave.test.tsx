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

import App from "../App";
import type {
  AppStateView,
  CommandError,
  SettingsPatch,
  SettingsView,
  TriageView,
} from "../bindings";
import type { SetupClient } from "./setupClient";

const invokeMock = vi.hoisted(() => vi.fn());
const mockOpenDialog = vi.hoisted(() => vi.fn());
const mockOnDragDropEvent = vi.hoisted(() => vi.fn());

vi.mock("@tauri-apps/api/core", () => ({
  invoke: invokeMock,
  Channel: class {
    onmessage: ((msg: unknown) => void) | null = null;
  },
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: (...args: unknown[]) => mockOpenDialog(...args),
}));

vi.mock("@tauri-apps/api/webview", () => ({
  getCurrentWebview: () => ({
    onDragDropEvent: (...args: unknown[]) => mockOnDragDropEvent(...args),
  }),
}));

const setupClient: SetupClient = {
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

const TRIAGE_ROW: TriageView = {
  path: "D:\\Music\\a.mp3",
  scanRoot: "D:\\Music",
  sizeBytes: 4_000_000,
  modifiedAt: 1_700_000_000,
  container: "mp3",
  codec: "mp3",
  bitrateKbps: 128,
  sampleRateHz: 44100,
  bitDepth: null,
  durationSeconds: 185,
  spectralCutoffHz: 16200,
  verdict: "restore",
  reason: null,
  scannedAt: 1_700_000_100,
};

function makeSettings(overrides: Partial<SettingsView> = {}): SettingsView {
  return {
    outputFolder: "D:\\Output",
    outputFormat: "flac",
    mp3Bitrate: 320,
    oggBitrate: 320,
    opusBitrate: 256,
    restoreDefault: true,
    device: "auto",
    volumeMatching: true,
    theme: "system",
    invalidKeys: [],
    ...overrides,
  };
}

function makeAppState(settings: SettingsView): AppStateView {
  return {
    processStartId: 42,
    recovery: null,
    recoveryPending: false,
    pendingJobs: [],
    running: [],
    settings,
    device: {
      configured: settings.device,
      gpuAvailable: false,
      nvidiaGpu: true,
    },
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
}

interface PendingSave {
  patch: SettingsPatch;
  resolve: (value: SettingsView) => void;
  reject: (reason: unknown) => void;
}

class FakeBackend {
  settings: SettingsView;
  calls: SettingsPatch[] = [];
  pending: PendingSave[] = [];
  defer = false;
  refuse: CommandError | null = null;

  constructor(initial: Partial<SettingsView> = {}) {
    this.settings = makeSettings(initial);
  }

  install() {
    invokeMock.mockImplementation((command: string, args?: unknown) => {
      if (command === "get_app_state") {
        return Promise.resolve(makeAppState({ ...this.settings }));
      }
      if (command === "list_jobs") {
        return Promise.resolve([]);
      }
      if (command === "list_triage_items") {
        return Promise.resolve([TRIAGE_ROW]);
      }
      if (command === "get_output_folder_status") {
        return Promise.resolve(null);
      }
      if (command === "validate_output_folder") {
        return Promise.resolve({
          path: (args as { path?: string } | undefined)?.path ?? "",
          ok: true,
          reason: null,
          message: "ok",
        });
      }
      if (command === "set_settings") {
        const patch = (args as { patch: SettingsPatch }).patch;
        this.calls.push(patch);
        if (this.refuse !== null) {
          return Promise.reject(this.refuse);
        }
        if (this.defer) {
          return new Promise<SettingsView>((resolve, reject) => {
            this.pending.push({ patch, resolve, reject });
          });
        }
        return Promise.resolve(this.apply(patch));
      }
      return Promise.reject(new Error(`Unexpected command: ${command}`));
    });
  }

  private apply(patch: SettingsPatch): SettingsView {
    this.settings = { ...this.settings, ...patch } as SettingsView;
    return { ...this.settings, invalidKeys: [...this.settings.invalidKeys] };
  }

  async resolve(index = 0) {
    const item = this.pending.splice(index, 1)[0];
    if (!item) {
      throw new Error(`No pending save at index ${index}`);
    }
    const snapshot = this.apply(item.patch);
    await act(async () => {
      item.resolve(snapshot);
      await Promise.resolve();
    });
  }

  async reject(index = 0, reason?: unknown) {
    const item = this.pending.splice(index, 1)[0];
    if (!item) {
      throw new Error(`No pending save at index ${index}`);
    }
    await act(async () => {
      item.reject(reason);
      await Promise.resolve();
    });
  }
}

function openScreen(route: "settings" | "restore") {
  window.location.hash = `#/${route}`;
  render(<App setupClient={setupClient} />);
}

function primaryNav() {
  return screen.findByRole("navigation", { name: "Primary" });
}

async function visitAndReturn(screenLabel: "Settings" | "Restore") {
  const nav = await primaryNav();
  fireEvent.click(within(nav).getByRole("button", { name: "Queue" }));
  expect(
    await screen.findByRole("heading", { level: 1, name: "Queue" }),
  ).toBeInTheDocument();
  fireEvent.click(within(nav).getByRole("button", { name: screenLabel }));
  expect(
    await screen.findByRole("heading", { level: 1, name: screenLabel }),
  ).toBeInTheDocument();
}

const FORMAT_CASES = [
  { format: "mp3", initial: 128, next: 320, label: "320" },
  { format: "ogg", initial: 320, next: 500, label: "about 500 kb/s" },
  { format: "opus", initial: 128, next: 320, label: "320" },
] as const;

describe("settings bitrate through AppStateProvider", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    mockOpenDialog.mockReset();
    mockOnDragDropEvent.mockReset();
    mockOnDragDropEvent.mockResolvedValue(() => {});
    window.location.hash = "";
  });

  afterEach(() => {
    cleanup();
  });

  for (const item of FORMAT_CASES) {
    it(`Settings keeps the chosen ${item.format} bitrate after save and after another screen`, async () => {
      const backend = new FakeBackend({
        outputFormat: item.format,
        mp3Bitrate: item.format === "mp3" ? item.initial : 320,
        oggBitrate: item.format === "ogg" ? item.initial : 320,
        opusBitrate: item.format === "opus" ? item.initial : 256,
      });
      backend.install();
      openScreen("settings");

      await screen.findByRole("heading", { level: 1, name: "Settings" });
      const group = await screen.findByRole("radiogroup", {
        name: "Bitrate kb/s",
      });
      const oldChoice = within(group).getByRole("radio", {
        name: item.format === "ogg" ? `about ${item.initial} kb/s` : String(item.initial),
      });
      expect(oldChoice).toHaveAttribute("aria-checked", "true");

      fireEvent.click(within(group).getByRole("radio", { name: item.label }));
      await waitFor(() => expect(backend.calls.length).toBe(1));
      expect(backend.calls[0]).toEqual({
        [`${item.format}Bitrate`]: item.next,
      });

      await waitFor(() => {
        expect(
          within(screen.getByRole("radiogroup", { name: "Bitrate kb/s" })).getByRole(
            "radio",
            { name: item.label },
          ),
        ).toHaveAttribute("aria-checked", "true");
      });

      await visitAndReturn("Settings");
      const groupAfter = await screen.findByRole("radiogroup", {
        name: "Bitrate kb/s",
      });
      expect(
        within(groupAfter).getByRole("radio", { name: item.label }),
      ).toHaveAttribute("aria-checked", "true");
    });

    it(`Restore keeps the chosen ${item.format} bitrate after save and after another screen`, async () => {
      const backend = new FakeBackend({
        outputFormat: item.format,
        mp3Bitrate: item.format === "mp3" ? item.initial : 320,
        oggBitrate: item.format === "ogg" ? item.initial : 320,
        opusBitrate: item.format === "opus" ? item.initial : 256,
      });
      backend.install();
      openScreen("restore");

      await screen.findByRole("heading", { level: 1, name: "Restore" });
      const bitrate = (await screen.findByRole("combobox", {
        name: "Bitrate kb/s",
      })) as HTMLSelectElement;
      expect(bitrate).toHaveValue(String(item.initial));

      fireEvent.change(bitrate, { target: { value: String(item.next) } });
      await waitFor(() => expect(backend.calls.length).toBe(1));
      expect(backend.calls[0]).toEqual({
        [`${item.format}Bitrate`]: item.next,
      });

      await waitFor(() => {
        expect(screen.getByRole("combobox", { name: "Bitrate kb/s" })).toHaveValue(
          String(item.next),
        );
      });

      await visitAndReturn("Restore");
      expect(
        await screen.findByRole("combobox", { name: "Bitrate kb/s" }),
      ).toHaveValue(String(item.next));
    });
  }

  it("Settings keeps the first of two fast bitrate clicks after its save", async () => {
    const backend = new FakeBackend({
      outputFormat: "ogg",
      oggBitrate: 320,
    });
    backend.defer = true;
    backend.install();
    openScreen("settings");

    await screen.findByRole("heading", { level: 1, name: "Settings" });
    const group = await screen.findByRole("radiogroup", {
      name: "Bitrate kb/s",
    });
    fireEvent.click(
      within(group).getByRole("radio", { name: "about 500 kb/s" }),
    );
    fireEvent.click(
      within(group).getByRole("radio", { name: "about 256 kb/s" }),
    );
    await waitFor(() => expect(backend.calls.length).toBe(1));
    expect(backend.calls).toEqual([{ oggBitrate: 500 }]);

    await backend.resolve(0);
    await waitFor(() => {
      expect(
        within(screen.getByRole("radiogroup", { name: "Bitrate kb/s" })).getByRole(
          "radio",
          { name: "about 500 kb/s" },
        ),
      ).toHaveAttribute("aria-checked", "true");
    });
  });

  it("Restore lets the last of two fast bitrate clicks win in the store and on the screen", async () => {
    const backend = new FakeBackend({
      outputFormat: "ogg",
      oggBitrate: 320,
    });
    backend.defer = true;
    backend.install();
    openScreen("restore");

    await screen.findByRole("heading", { level: 1, name: "Restore" });
    const bitrate = (await screen.findByRole("combobox", {
      name: "Bitrate kb/s",
    })) as HTMLSelectElement;
    fireEvent.change(bitrate, { target: { value: "500" } });
    fireEvent.change(bitrate, { target: { value: "256" } });
    await waitFor(() => expect(backend.calls.length).toBe(1));
    expect(backend.calls).toEqual([{ oggBitrate: 500 }]);

    await backend.resolve(0);
    await waitFor(() => expect(backend.calls.length).toBe(2));
    expect(backend.calls[1]).toEqual({ oggBitrate: 256 });
    await backend.resolve(0);

    await waitFor(() => {
      expect(screen.getByRole("combobox", { name: "Bitrate kb/s" })).toHaveValue(
        "256",
      );
    });
    expect(backend.settings.oggBitrate).toBe(256);
  });

  it("Settings keeps both bitrates when the format changes between two bitrate saves", async () => {
    const backend = new FakeBackend({
      outputFormat: "ogg",
      mp3Bitrate: 320,
      oggBitrate: 320,
    });
    backend.defer = true;
    backend.install();
    openScreen("settings");

    await screen.findByRole("heading", { level: 1, name: "Settings" });
    const formatGroup = await screen.findByRole("radiogroup", {
      name: "Output format",
    });
    const bitrateGroup = await screen.findByRole("radiogroup", {
      name: "Bitrate kb/s",
    });

    fireEvent.click(
      within(bitrateGroup).getByRole("radio", { name: "about 500 kb/s" }),
    );
    await waitFor(() => expect(backend.calls.length).toBe(1));
    expect(backend.calls).toEqual([{ oggBitrate: 500 }]);

    fireEvent.click(within(formatGroup).getByRole("radio", { name: "MP3" }));
    await waitFor(() => expect(backend.calls.length).toBe(2));
    expect(backend.calls[1]).toEqual({ outputFormat: "mp3" });
    await backend.resolve(1);

    const mp3Group = await screen.findByRole("radiogroup", {
      name: "Bitrate kb/s",
    });
    await waitFor(() => {
      expect(
        within(mp3Group).getByRole("radio", { name: "320" }),
      ).toHaveAttribute("aria-checked", "true");
    });

    fireEvent.click(within(mp3Group).getByRole("radio", { name: "256" }));
    await waitFor(() => expect(backend.calls.length).toBe(3));
    expect(backend.calls[2]).toEqual({ mp3Bitrate: 256 });
    await backend.resolve(1);

    await waitFor(() => {
      expect(
        within(screen.getByRole("radiogroup", { name: "Bitrate kb/s" })).getByRole(
          "radio",
          { name: "256" },
        ),
      ).toHaveAttribute("aria-checked", "true");
    });

    await backend.resolve(0);
    await waitFor(() => expect(backend.pending).toHaveLength(0));

    const finalFormat = screen.getByRole("radiogroup", {
      name: "Output format",
    });
    expect(
      within(finalFormat).getByRole("radio", { name: "MP3" }),
    ).toHaveAttribute("aria-checked", "true");
    expect(
      within(screen.getByRole("radiogroup", { name: "Bitrate kb/s" })).getByRole(
        "radio",
        { name: "256" },
      ),
    ).toHaveAttribute("aria-checked", "true");
    expect(backend.settings.outputFormat).toBe("mp3");
    expect(backend.settings.mp3Bitrate).toBe(256);
    expect(backend.settings.oggBitrate).toBe(500);

    await visitAndReturn("Settings");
    expect(
      within(
        await screen.findByRole("radiogroup", { name: "Bitrate kb/s" }),
      ).getByRole("radio", { name: "256" }),
    ).toHaveAttribute("aria-checked", "true");
  });

  it("Settings keeps the old bitrate and shows the error when the save is refused", async () => {
    const backend = new FakeBackend({
      outputFormat: "ogg",
      oggBitrate: 320,
    });
    backend.refuse = {
      code: "invalid_settings",
      message: "500 kb/s is not available for Ogg.",
      detail: "",
    };
    backend.install();
    openScreen("settings");

    await screen.findByRole("heading", { level: 1, name: "Settings" });
    const group = await screen.findByRole("radiogroup", {
      name: "Bitrate kb/s",
    });
    fireEvent.click(
      within(group).getByRole("radio", { name: "about 500 kb/s" }),
    );

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "500 kb/s is not available for Ogg.",
    );
    expect(
      within(screen.getByRole("radiogroup", { name: "Bitrate kb/s" })).getByRole(
        "radio",
        { name: "about 320 kb/s" },
      ),
    ).toHaveAttribute("aria-checked", "true");
    expect(backend.settings.oggBitrate).toBe(320);
  });

  it("Restore reverts the bitrate and shows the error when the save is refused", async () => {
    const backend = new FakeBackend({
      outputFormat: "ogg",
      oggBitrate: 320,
    });
    backend.refuse = {
      code: "invalid_settings",
      message: "500 kb/s is not available for Ogg.",
      detail: "",
    };
    backend.install();
    openScreen("restore");

    await screen.findByRole("heading", { level: 1, name: "Restore" });
    const bitrate = (await screen.findByRole("combobox", {
      name: "Bitrate kb/s",
    })) as HTMLSelectElement;
    fireEvent.change(bitrate, { target: { value: "500" } });

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "500 kb/s is not available for Ogg.",
    );
    expect(screen.getByRole("combobox", { name: "Bitrate kb/s" })).toHaveValue(
      "320",
    );
    expect(backend.settings.oggBitrate).toBe(320);
  });

  it("Settings keeps the chosen theme after save and after another screen", async () => {
    const backend = new FakeBackend();
    backend.install();
    openScreen("settings");

    await screen.findByRole("heading", { level: 1, name: "Settings" });
    const group = await screen.findByRole("radiogroup", { name: "Theme" });
    expect(within(group).getByRole("radio", { name: "System" })).toHaveAttribute(
      "aria-checked",
      "true",
    );

    fireEvent.click(within(group).getByRole("radio", { name: "Dark" }));
    await waitFor(() => expect(backend.calls.length).toBe(1));
    expect(backend.calls[0]).toEqual({ theme: "dark" });
    await waitFor(() => {
      expect(
        within(screen.getByRole("radiogroup", { name: "Theme" })).getByRole(
          "radio",
          { name: "Dark" },
        ),
      ).toHaveAttribute("aria-checked", "true");
    });
    const row = group.closest(".setting-row-block") as HTMLElement;
    expect(await within(row).findByText("Saved")).toBeInTheDocument();

    await visitAndReturn("Settings");
    expect(
      within(
        await screen.findByRole("radiogroup", { name: "Theme" }),
      ).getByRole("radio", { name: "Dark" }),
    ).toHaveAttribute("aria-checked", "true");
    expect(backend.settings.theme).toBe("dark");
  });

  it("Settings returns to the old theme choice and old theme when the save is refused", async () => {
    const backend = new FakeBackend();
    backend.refuse = {
      code: "invalid_settings",
      message: "That setting value is not valid. Choose another value and try again.",
      detail: "",
    };
    backend.install();
    openScreen("settings");

    await screen.findByRole("heading", { level: 1, name: "Settings" });
    const group = await screen.findByRole("radiogroup", { name: "Theme" });
    fireEvent.click(within(group).getByRole("radio", { name: "Dark" }));

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "That setting value is not valid. Choose another value and try again.",
    );
    expect(
      within(screen.getByRole("radiogroup", { name: "Theme" })).getByRole(
        "radio",
        { name: "System" },
      ),
    ).toHaveAttribute("aria-checked", "true");
    expect(
      within(screen.getByRole("radiogroup", { name: "Theme" })).getByRole(
        "radio",
        { name: "Dark" },
      ),
    ).toHaveAttribute("aria-checked", "false");
    expect(backend.settings.theme).toBe("system");
    expect(backend.calls).toEqual([{ theme: "dark" }]);
  });
});
