// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type {
  DeviceView,
  ModelView,
  SettingsPatch,
  SettingsView,
} from "../bindings";
import type { Envelope } from "../bindings";
import { AppStateProvider } from "../bridge/AppStateProvider";
import { SettingsForm, SettingsScreen } from "./SettingsScreen";

const invokeMock = vi.hoisted(() => vi.fn());
const createdChannels = vi.hoisted(
  () => [] as Array<{ onmessage: ((e: Envelope) => void) | null }>,
);

vi.mock("@tauri-apps/api/core", () => ({
  invoke: invokeMock,
  Channel: class {
    onmessage: ((e: Envelope) => void) | null = null;
    constructor() {
      createdChannels.push(this);
    }
  },
}));

const mockOpenDialog = vi.hoisted(() => vi.fn());

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: (...args: unknown[]) => mockOpenDialog(...args),
}));

const baseSettings: SettingsView = {
  outputFolder: null,
  outputFormat: "flac",
  mp3Bitrate: 320,
  oggBitrate: 320,
  opusBitrate: 256,
  restoreDefault: true,
  device: "auto",
  volumeMatching: true,
  theme: "system",
  invalidKeys: [],
};

const baseDevice: DeviceView = {
  configured: "auto",
  gpuAvailable: false,
  nvidiaGpu: true,
};

const baseModel: ModelView = {
  state: "ready",
  path: "apollo.onnx",
  expectedSha256: "abc123",
  actualSha256: "abc123",
};

describe("SettingsForm", () => {
  afterEach(() => {
    cleanup();
    mockOpenDialog.mockReset();
  });

  it("renders single-row settings with segmented controls, GPU state beside Device, Model row, and no System status panel", () => {
    const onSave = vi.fn(async (patch: SettingsPatch) => ({
      ...baseSettings,
      ...patch,
    } as SettingsView));

    render(
      <SettingsForm
        settings={baseSettings}
        device={baseDevice}
        model={baseModel}
        onSave={onSave}
      />,
    );

    const heading = screen.getByRole("heading", { level: 1, name: "Settings" });
    expect(heading).toBeInTheDocument();
    expect(heading).toHaveAttribute("tabindex", "-1");
    expect(screen.queryByRole("region", { name: "System status" })).not.toBeInTheDocument();
    expect(screen.getByLabelText("Default output folder")).toHaveValue("");

    const formatGroup = screen.getByRole("radiogroup", { name: "Output format" });
    expect(within(formatGroup).getByRole("radio", { name: "FLAC" })).toHaveAttribute(
      "aria-checked",
      "true",
    );
    expect(within(formatGroup).getByRole("radio", { name: "WAV" })).toBeInTheDocument();
    expect(within(formatGroup).getByRole("radio", { name: "Opus" })).toBeInTheDocument();
    expect(screen.getByText("24-bit, 44.1 kHz")).toBeInTheDocument();

    expect(
      screen.getByRole("switch", { name: "Restore by default" }),
    ).toBeChecked();

    const deviceGroup = screen.getByRole("radiogroup", { name: "Device" });
    expect(within(deviceGroup).getByRole("radio", { name: "Auto" })).toHaveAttribute(
      "aria-checked",
      "true",
    );
    expect(within(deviceGroup).getByRole("radio", { name: "CPU" })).toBeEnabled();
    expect(within(deviceGroup).getByRole("radio", { name: "GPU" })).toBeDisabled();
    expect(screen.queryByText("No GPU")).not.toBeInTheDocument();
    expect(screen.queryByText("GPU ready")).not.toBeInTheDocument();

    expect(screen.getByText("Ready")).toBeInTheDocument();
    expect(screen.queryByText("Model ready")).not.toBeInTheDocument();
    expect(
      screen.getByRole("switch", { name: "Equal loudness when comparing" }),
    ).toBeChecked();
    expect(screen.getByRole("radiogroup", { name: "Theme" })).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Help: Default output folder" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Help: Restore by default" }),
    ).toBeInTheDocument();
    expect(
      document.getElementById("tip-restore-default"),
    ).toHaveTextContent(
      "If off, lets Melomae act as a music converter. No restoration step.",
    );
    expect(screen.getByLabelText("Default output folder")).toHaveAttribute(
      "aria-describedby",
      "tip-output-folder",
    );
    expect(
      screen.getByRole("switch", { name: "Restore by default" }),
    ).toHaveAttribute("aria-describedby", "tip-restore-default");

    // Save folder is secondary and disabled when nothing changed.
    const saveBtn = screen.getByRole("button", { name: "Save folder" });
    expect(saveBtn).toHaveClass("btn");
    expect(saveBtn).not.toHaveClass("btn-primary");
    expect(saveBtn).toHaveAttribute("aria-disabled", "true");
  });

  it("offers five formats in the agreed order and shows the bitrate row only for lossy formats", async () => {
    let current: SettingsView = { ...baseSettings };
    const onSave = vi.fn(async (patch: SettingsPatch) => {
      current = { ...current, ...patch } as SettingsView;
      return current;
    });
    render(
      <SettingsForm
        settings={baseSettings}
        device={baseDevice}
        model={baseModel}
        onSave={onSave}
      />,
    );
    const formatGroup = screen.getByRole("radiogroup", { name: "Output format" });
    expect(
      within(formatGroup)
        .getAllByRole("radio")
        .map((radio) => radio.textContent),
    ).toEqual(["FLAC", "MP3", "Ogg", "Opus", "WAV"]);
    expect(
      within(formatGroup).getByRole("radio", { name: "FLAC" }),
    ).toHaveAttribute("aria-checked", "true");
    expect(screen.queryByRole("radiogroup", { name: "Bitrate kb/s" })).toBeNull();

    fireEvent.click(within(formatGroup).getByRole("radio", { name: "MP3" }));
    await waitFor(() => {
      expect(onSave).toHaveBeenCalledWith({ outputFormat: "mp3" });
    });
    const mp3Bitrate = await screen.findByRole("radiogroup", { name: "Bitrate kb/s" });
    expect(
      within(mp3Bitrate)
        .getAllByRole("radio")
        .map((radio) => radio.textContent),
    ).toEqual(["128", "192", "256", "320"]);
    expect(
      within(mp3Bitrate).getByRole("radio", { name: "320" }),
    ).toHaveAttribute("aria-checked", "true");

    fireEvent.click(within(formatGroup).getByRole("radio", { name: "Ogg" }));
    await waitFor(() => {
      expect(onSave).toHaveBeenCalledWith({ outputFormat: "ogg" });
    });
    const oggBitrate = await screen.findByRole("radiogroup", {
      name: "Bitrate kb/s",
    });
    expect(
      within(oggBitrate)
        .getAllByRole("radio")
        .map((radio) => radio.textContent),
    ).toEqual(["~128", "~192", "~256", "~320", "~500"]);
    expect(
      within(oggBitrate).getByRole("radio", { name: "about 320 kb/s" }),
    ).toHaveAttribute("aria-checked", "true");
    expect(
      within(oggBitrate).getByRole("radio", { name: "about 500 kb/s" }),
    ).toHaveTextContent("~500");

    fireEvent.click(within(formatGroup).getByRole("radio", { name: "Opus" }));
    await waitFor(() => {
      expect(onSave).toHaveBeenCalledWith({ outputFormat: "opus" });
    });
    const opusBitrate = await screen.findByRole("radiogroup", { name: "Bitrate kb/s" });
    expect(
      within(opusBitrate).getByRole("radio", { name: "256" }),
    ).toHaveAttribute("aria-checked", "true");
    expect(within(opusBitrate).queryByRole("radio", { name: "500" })).toBeNull();

    fireEvent.click(within(formatGroup).getByRole("radio", { name: "FLAC" }));
    await waitFor(() => {
      expect(screen.queryByRole("radiogroup", { name: "Bitrate kb/s" })).toBeNull();
    });
  });

  it("remembers the bitrate for each lossy format and saves it with its own state", async () => {
    const settings: SettingsView = {
      ...baseSettings,
      outputFormat: "ogg",
      mp3Bitrate: 192,
      oggBitrate: 500,
      opusBitrate: 256,
    };
    const onSave = vi.fn(async (patch: SettingsPatch) => ({
      ...settings,
      ...patch,
    } as SettingsView));
    render(
      <SettingsForm
        settings={settings}
        device={baseDevice}
        model={baseModel}
        onSave={onSave}
      />,
    );
    const bitrateGroup = screen.getByRole("radiogroup", { name: "Bitrate kb/s" });
    expect(
      within(bitrateGroup).getByRole("radio", { name: "about 500 kb/s" }),
    ).toHaveAttribute("aria-checked", "true");

    // A bitrate save carries the explicit format field and its own row status.
    fireEvent.click(
      within(bitrateGroup).getByRole("radio", { name: "about 256 kb/s" }),
    );
    expect(onSave).toHaveBeenCalledWith({ oggBitrate: 256 });
    const bitrateRow = bitrateGroup.closest(".setting-row-block") as HTMLElement;
    expect(await within(bitrateRow).findByText("Saved")).toBeInTheDocument();
  });

  it("names the bitrate control with its unit and lets the keys move it like the format control", async () => {
    let current: SettingsView = {
      ...baseSettings,
      outputFormat: "ogg",
      mp3Bitrate: 192,
      oggBitrate: 320,
      opusBitrate: 256,
    };
    const onSave = vi.fn(async (patch: SettingsPatch) => {
      current = { ...current, ...patch } as SettingsView;
      return current;
    });
    render(
      <SettingsForm
        settings={current}
        device={baseDevice}
        model={baseModel}
        onSave={onSave}
      />,
    );
    const group = screen.getByRole("radiogroup", { name: "Bitrate kb/s" });
    const press = (key: string) => {
      fireEvent.keyDown(document.activeElement!, { key });
    };
    const selected = (value: string) =>
      within(group).getByRole("radio", { name: `about ${value} kb/s` });

    selected("320").focus();
    press("ArrowRight");
    await waitFor(() => expect(onSave).toHaveBeenCalledWith({ oggBitrate: 500 }));
    await waitFor(() =>
      expect(selected("500")).toHaveAttribute("aria-checked", "true"),
    );
    expect(document.activeElement).toBe(selected("500"));

    press("ArrowLeft");
    await waitFor(() => expect(onSave).toHaveBeenCalledWith({ oggBitrate: 320 }));
    await waitFor(() =>
      expect(selected("320")).toHaveAttribute("aria-checked", "true"),
    );
    expect(document.activeElement).toBe(selected("320"));

    press("Home");
    await waitFor(() => expect(onSave).toHaveBeenCalledWith({ oggBitrate: 128 }));
    await waitFor(() =>
      expect(selected("128")).toHaveAttribute("aria-checked", "true"),
    );
    expect(document.activeElement).toBe(selected("128"));

    press("End");
    await waitFor(() => expect(onSave).toHaveBeenCalledWith({ oggBitrate: 500 }));
    await waitFor(() =>
      expect(selected("500")).toHaveAttribute("aria-checked", "true"),
    );
    expect(document.activeElement).toBe(selected("500"));
  });

  it("shows each format's own remembered bitrate when the format changes", () => {
    const settings: SettingsView = {
      ...baseSettings,
      outputFormat: "mp3",
      mp3Bitrate: 192,
      oggBitrate: 500,
      opusBitrate: 256,
    };
    render(
      <SettingsForm
        settings={settings}
        device={baseDevice}
        model={baseModel}
        onSave={vi.fn(async (patch: SettingsPatch) => ({
          ...settings,
          ...patch,
        } as SettingsView))}
      />,
    );
    const mp3Bitrates = screen.getByRole("radiogroup", { name: "Bitrate kb/s" });
    expect(
      within(mp3Bitrates).getByRole("radio", { name: "192" }),
    ).toHaveAttribute("aria-checked", "true");
    expect(within(mp3Bitrates).queryByRole("radio", { name: "500" })).toBeNull();
  });

  it("persists format, device, and switch changes and shows Saved in the header", async () => {
    let current: SettingsView = { ...baseSettings };
    const onSave = vi.fn(async (patch: SettingsPatch) => {
      current = { ...current, ...patch } as SettingsView;
      return current;
    });

    render(
      <SettingsForm
        settings={baseSettings}
        device={baseDevice}
        model={baseModel}
        onSave={onSave}
      />,
    );

    const formatGroup = screen.getByRole("radiogroup", { name: "Output format" });
    fireEvent.click(within(formatGroup).getByRole("radio", { name: "Opus" }));
    await waitFor(() => {
      expect(onSave).toHaveBeenCalledWith({ outputFormat: "opus" });
    });
    const formatRow = formatGroup.closest(".setting-row-block") as HTMLElement;
    expect(await within(formatRow).findByText("Saved")).toBeInTheDocument();
    expect(screen.getByText("Ogg, 48 kHz")).toBeInTheDocument();
    const bitrateGroup = screen.getByRole("radiogroup", { name: "Bitrate kb/s" });
    expect(
      within(bitrateGroup).getByRole("radio", { name: "256" }),
    ).toHaveAttribute("aria-checked", "true");
    expect(screen.getByText("kb/s")).toBeInTheDocument();

    fireEvent.click(
      screen.getByRole("switch", { name: "Equal loudness when comparing" }),
    );
    await waitFor(() => {
      expect(onSave).toHaveBeenCalledWith({ volumeMatching: false });
    });

    const deviceGroup = screen.getByRole("radiogroup", { name: "Device" });
    fireEvent.click(within(deviceGroup).getByRole("radio", { name: "CPU" }));
    await waitFor(() => {
      expect(onSave).toHaveBeenCalledWith({ device: "cpu" });
    });

    // Disabled GPU must not trigger onSave.
    fireEvent.click(within(deviceGroup).getByRole("radio", { name: "GPU" }));
    expect(onSave).toHaveBeenCalledTimes(3);
  });

  it("enables Save folder only after a change, saves on Enter, restores on Escape, and clears with empty string", async () => {
    let current: SettingsView = { ...baseSettings, outputFolder: "D:\\Music\\Initial" };
    const onSave = vi.fn(async (patch: SettingsPatch) => {
      const nextFolder =
        typeof patch.outputFolder === "string"
          ? patch.outputFolder === ""
            ? null
            : patch.outputFolder
          : current.outputFolder;
      current = { ...current, outputFolder: nextFolder };
      return current;
    });

    render(
      <SettingsForm
        settings={current}
        device={baseDevice}
        model={baseModel}
        onSave={onSave}
      />,
    );

    const input = screen.getByLabelText("Default output folder");
    const saveBtn = screen.getByRole("button", { name: "Save folder" });
    expect(input).toHaveValue("D:\\Music\\Initial");
    expect(saveBtn).toHaveAttribute("aria-disabled", "true");

    // Edit then press Escape to restore old value without saving.
    fireEvent.change(input, { target: { value: "D:\\Music\\Temp" } });
    expect(saveBtn).not.toHaveAttribute("aria-disabled");
    fireEvent.keyDown(input, { key: "Escape" });
    expect(input).toHaveValue("D:\\Music\\Initial");
    expect(saveBtn).toHaveAttribute("aria-disabled", "true");
    expect(onSave).not.toHaveBeenCalled();

    // Edit then press Enter to save.
    fireEvent.change(input, { target: { value: "D:\\Music\\Restored" } });
    expect(saveBtn).not.toHaveAttribute("aria-disabled");
    fireEvent.submit(input.closest("form")!);
    await waitFor(() => {
      expect(onSave).toHaveBeenCalledWith({
        outputFolder: "D:\\Music\\Restored",
      });
    });
    expect(saveBtn).toHaveAttribute("aria-disabled", "true");

    // Clear with whitespace and click Save folder.
    fireEvent.change(input, { target: { value: "   " } });
    expect(saveBtn).not.toHaveAttribute("aria-disabled");
    fireEvent.click(saveBtn);
    await waitFor(() => {
      expect(onSave).toHaveBeenCalledWith({ outputFolder: "" });
    });
  });

  it("shows a plain warning for bad stored keys until a save clears them", async () => {
    const onSave = vi.fn(async (patch: SettingsPatch) => ({
      ...baseSettings,
      ...patch,
      invalidKeys: [],
    } as SettingsView));

    render(
      <SettingsForm
        settings={{
          ...baseSettings,
          invalidKeys: ["output_format", "device"],
        }}
        device={baseDevice}
        model={baseModel}
        onSave={onSave}
      />,
    );

    expect(screen.getByText(/Stored value invalid/i)).toBeInTheDocument();
    expect(screen.getByText(/Output format, Device/)).toBeInTheDocument();

    const formatGroup = screen.getByRole("radiogroup", { name: "Output format" });
    fireEvent.click(within(formatGroup).getByRole("radio", { name: "WAV" }));
    expect(await screen.findByText("Saved")).toBeInTheDocument();
    expect(screen.queryByText(/Stored value invalid/i)).not.toBeInTheDocument();
  });

  it("shows a plain error and detail disclosure when saving fails", async () => {
    const onSave = vi.fn(async () => {
      throw {
        code: "store_error",
        message: "Melomae could not save your settings. Try again.",
        detail: "database is locked",
      };
    });

    render(
      <SettingsForm
        settings={baseSettings}
        device={baseDevice}
        model={baseModel}
        onSave={onSave}
      />,
    );

    const formatGroup = screen.getByRole("radiogroup", { name: "Output format" });
    fireEvent.click(within(formatGroup).getByRole("radio", { name: "WAV" }));

    expect(
      await screen.findByText("Melomae could not save your settings. Try again."),
    ).toBeInTheDocument();
    expect(screen.getByText("Details")).toBeInTheDocument();
    expect(screen.getByText("database is locked")).toBeInTheDocument();
    expect(within(formatGroup).getByRole("radio", { name: "FLAC" })).toHaveAttribute(
      "aria-checked",
      "true",
    );
  });

  it("labels ready GPU, missing model, and wrong-hash model states with details", () => {
    const onSave = vi.fn(async (patch: SettingsPatch) => ({
      ...baseSettings,
      ...patch,
    } as SettingsView));

    const { rerender } = render(
      <SettingsForm
        settings={baseSettings}
        device={{ configured: "gpu", gpuAvailable: true, nvidiaGpu: true }}
        model={{
          state: "missing",
          path: "models/apollo.onnx",
          expectedSha256: "abc123",
          actualSha256: null,
        }}
        onSave={onSave}
      />,
    );

    const deviceGroup = screen.getByRole("radiogroup", { name: "Device" });
    expect(within(deviceGroup).getByRole("radio", { name: "GPU" })).toBeEnabled();
    expect(screen.getByText("Missing")).toBeInTheDocument();
    expect(screen.getByText("GPU ready")).toBeInTheDocument();
    expect(screen.queryByText(/models\/apollo\.onnx/)).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Details" }));
    expect(screen.getByText(/models\/apollo\.onnx/)).toBeInTheDocument();

    rerender(
      <SettingsForm
        settings={baseSettings}
        device={{ configured: "gpu", gpuAvailable: true, nvidiaGpu: true }}
        model={{
          state: "wrong_hash",
          path: "models/apollo.onnx",
          expectedSha256: "abc123",
          actualSha256: "def456",
        }}
        onSave={onSave}
      />,
    );

    expect(screen.getByText("Damaged")).toBeInTheDocument();
    expect(screen.queryByText("Wrong file")).not.toBeInTheDocument();
    expect(screen.getByText(/def456/)).toBeInTheDocument();
  });

  it("shows GPU chip states and hides Set up GPU when no NVIDIA card is present", () => {
    const onSave = vi.fn(async (patch: SettingsPatch) => ({
      ...baseSettings,
      ...patch,
    } as SettingsView));
    const onOpenNvidiaSetup = vi.fn();
    const cuda = {
      consent: "not_asked" as const,
      agreements: [
        {
          component: "CUDA Runtime 12.9.79 (cudart)",
          agreement: "NVIDIA Software License Agreement and CUDA Supplement",
          url: "https://docs.nvidia.com/cuda/archive/12.9.1/eula/index.html",
        },
      ],
      otherComponents: [],
      installed: false,
      libDir: null,
      restartNeeded: false,
    };

    // Card present, setup still open -> Device row has no chip, GPU setup shows Not set up + button.
    const { rerender } = render(
      <SettingsForm
        settings={baseSettings}
        device={{ configured: "auto", gpuAvailable: false, nvidiaGpu: true }}
        model={baseModel}
        cuda={cuda}
        onSave={onSave}
        onOpenNvidiaSetup={onOpenNvidiaSetup}
      />,
    );
    expect(screen.queryByText("No NVIDIA GPU")).not.toBeInTheDocument();
    expect(screen.queryByText("GPU ready")).not.toBeInTheDocument();
    expect(screen.getByText("Not set up")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Set up GPU" })).toBeInTheDocument();

    // No NVIDIA card -> both Device and GPU setup show No NVIDIA GPU, and Set up GPU button is hidden.
    rerender(
      <SettingsForm
        settings={baseSettings}
        device={{ configured: "auto", gpuAvailable: false, nvidiaGpu: false }}
        model={baseModel}
        cuda={cuda}
        onSave={onSave}
        onOpenNvidiaSetup={onOpenNvidiaSetup}
      />,
    );
    expect(screen.getAllByText("No NVIDIA GPU")).toHaveLength(2);
    expect(screen.queryByRole("button", { name: "Set up GPU" })).not.toBeInTheDocument();

    // GPU works -> Device row shows GPU ready.
    rerender(
      <SettingsForm
        settings={baseSettings}
        device={{ configured: "auto", gpuAvailable: true, nvidiaGpu: true }}
        model={baseModel}
        cuda={cuda}
        onSave={onSave}
        onOpenNvidiaSetup={onOpenNvidiaSetup}
      />,
    );
    expect(screen.getByText("GPU ready")).toBeInTheDocument();
  });

  it("picks an output folder with Browse, saves at once, and ignores cancelled dialog", async () => {
    const onSave = vi.fn(async (patch: SettingsPatch) => ({
      ...baseSettings,
      outputFolder: patch.outputFolder ?? "D:\\Music\\Initial",
    } as SettingsView));

    render(
      <SettingsForm
        settings={{ ...baseSettings, outputFolder: "D:\\Music\\Initial" }}
        device={baseDevice}
        model={baseModel}
        onSave={onSave}
      />,
    );

    const input = screen.getByLabelText("Default output folder");
    expect(
      screen.getByRole("button", { name: "Save folder" }),
    ).toHaveAttribute("aria-disabled", "true");

    mockOpenDialog.mockResolvedValueOnce(null);
    fireEvent.click(screen.getByRole("button", { name: "Browse" }));
    await waitFor(() => {
      expect(mockOpenDialog).toHaveBeenCalledTimes(1);
    });
    expect(onSave).not.toHaveBeenCalled();
    expect(input).toHaveValue("D:\\Music\\Initial");

    mockOpenDialog.mockResolvedValueOnce("E:\\Picked");
    fireEvent.click(screen.getByRole("button", { name: "Browse" }));
    await waitFor(() => {
      expect(onSave).toHaveBeenCalledWith({ outputFolder: "E:\\Picked" });
    });
    expect(input).toHaveValue("E:\\Picked");
    expect(screen.getByText("Saved")).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Saved" }),
    ).toHaveAttribute("aria-disabled", "true");
  });

  it("shows the folder save state in the Save folder button with no chip slot and keeps focus and the live announcement", async () => {
    let resolveSave!: (value: SettingsView) => void;
    const onSave = vi.fn(
      () =>
        new Promise<SettingsView>((resolve) => {
          resolveSave = resolve;
        }),
    );

    render(
      <SettingsForm
        settings={{ ...baseSettings, outputFolder: "D:\\Music\\Initial" }}
        device={baseDevice}
        model={baseModel}
        onSave={onSave}
      />,
    );

    const input = screen.getByLabelText("Default output folder");
    const folderRow = input.closest(".setting-row-block") as HTMLElement;
    const saveBtn = within(folderRow).getByRole("button", { name: "Save folder" });
    expect(folderRow.querySelector(".setting-chip-slot")).toBeNull();
    expect(saveBtn).toHaveClass("setting-folder-save");
    expect(saveBtn).toHaveAttribute("aria-live", "polite");

    fireEvent.change(input, { target: { value: "D:\\Music\\Next" } });
    saveBtn.focus();
    fireEvent.click(saveBtn);
    expect(saveBtn).toHaveTextContent("Saving");
    expect(saveBtn).toHaveAttribute("aria-disabled", "true");
    expect(saveBtn).toHaveFocus();

    resolveSave({ ...baseSettings, outputFolder: "D:\\Music\\Next" });
    await waitFor(() => expect(saveBtn).toHaveTextContent("Saved"));
    expect(within(folderRow).getByRole("button", { name: "Saved" })).toBe(saveBtn);
    expect(saveBtn).toHaveAttribute("aria-live", "polite");
    expect(saveBtn).toHaveFocus();
    expect(folderRow.querySelector(".setting-chip-slot")).toBeNull();
    expect(folderRow.querySelector(".status-chip")).toBeNull();
  });

  it("returns the Save folder button to Save folder after a failed save and keeps the error line", async () => {
    const refusedMsg =
      "Melomae cannot write in the output folder D:\\ReadOnly. Pick a folder Melomae can write to, or fix the folder permissions.";
    const onSave = vi.fn().mockRejectedValueOnce({
      code: "output_folder_unusable",
      message: refusedMsg,
      detail: "Access is denied. (os error 5)",
    });

    render(
      <SettingsForm
        settings={{ ...baseSettings, outputFolder: "D:\\Good" }}
        device={baseDevice}
        model={baseModel}
        onSave={onSave}
      />,
    );

    const input = screen.getByLabelText("Default output folder");
    const folderRow = input.closest(".setting-row-block") as HTMLElement;
    fireEvent.change(input, { target: { value: "D:\\ReadOnly" } });
    fireEvent.click(within(folderRow).getByRole("button", { name: "Save folder" }));

    expect(await within(folderRow).findByRole("alert")).toHaveTextContent(refusedMsg);
    await waitFor(() => {
      expect(within(folderRow).getByRole("button", { name: "Save folder" })).toHaveAttribute(
        "aria-live",
        "polite",
      );
    });
    expect(within(folderRow).queryByText("Failed")).not.toBeInTheDocument();
    expect(folderRow.querySelector(".setting-chip-slot")).toBeNull();
    expect(within(folderRow).getByRole("button", { name: "Try again" })).toBeInTheDocument();
    expect(input).toHaveValue("D:\\Good");
  });

  it("gives the folder field a title with the full path only when the text overflows and no title exists", () => {
    render(
      <SettingsForm
        settings={{ ...baseSettings, outputFolder: "D:\\Music\\Initial" }}
        device={baseDevice}
        model={baseModel}
        onSave={vi.fn()}
      />,
    );

    const input = screen.getByLabelText("Default output folder") as HTMLInputElement;
    let scrollWidth = 300;
    const clientWidth = 100;
    Object.defineProperty(input, "scrollWidth", {
      configurable: true,
      get: () => scrollWidth,
    });
    Object.defineProperty(input, "clientWidth", {
      configurable: true,
      get: () => clientWidth,
    });

    fireEvent.change(input, {
      target: { value: "D:\\Music\\A very long path that does not fit" },
    });
    expect(input).toHaveAttribute(
      "title",
      "D:\\Music\\A very long path that does not fit",
    );

    scrollWidth = 50;
    fireEvent.change(input, { target: { value: "D:\\Music\\Short" } });
    expect(input).not.toHaveAttribute("title");

    input.title = "Keep me";
    scrollWidth = 300;
    fireEvent.change(input, {
      target: { value: "D:\\Music\\Another very long path" },
    });
    expect(input).toHaveAttribute("title", "Keep me");
  });

  it("ignores a second click on Browse while the dialog is open", async () => {
    let resolveDialog!: (value: string | null) => void;
    mockOpenDialog.mockImplementationOnce(
      () =>
        new Promise<string | null>((resolve) => {
          resolveDialog = resolve;
        }),
    );
    const onSave = vi.fn(async (patch: SettingsPatch) => ({
      ...baseSettings,
      outputFolder: patch.outputFolder ?? "D:\\Music\\Initial",
    } as SettingsView));

    render(
      <SettingsForm
        settings={{ ...baseSettings, outputFolder: "D:\\Music\\Initial" }}
        device={baseDevice}
        model={baseModel}
        onSave={onSave}
      />,
    );

    const browseBtn = screen.getByRole("button", { name: "Browse" });
    fireEvent.click(browseBtn);
    fireEvent.click(browseBtn);

    expect(mockOpenDialog).toHaveBeenCalledTimes(1);

    resolveDialog("E:\\Picked");
    await waitFor(() => {
      expect(onSave).toHaveBeenCalledWith({ outputFolder: "E:\\Picked" });
    });
  });

  it("does not mark the folder input aria-invalid on Browse dialog error and keeps newer typed text", async () => {
    const onSave = vi.fn(async (patch: SettingsPatch) => ({
      ...baseSettings,
      outputFolder: patch.outputFolder ?? "D:\\Music\\Initial",
    } as SettingsView));

    render(
      <SettingsForm
        settings={{ ...baseSettings, outputFolder: "D:\\Music\\Initial" }}
        device={baseDevice}
        model={baseModel}
        onSave={onSave}
      />,
    );

    const input = screen.getByLabelText("Default output folder");

    // Unchanged draft: dialog error appears in top alert, not on the folder input.
    mockOpenDialog.mockRejectedValueOnce(new Error("dialog failed"));
    fireEvent.click(screen.getByRole("button", { name: "Browse" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Melomae could not open the folder picker. Try again.",
    );
    expect(input).not.toHaveAttribute("aria-invalid");

    // Newer typed text while dialog is pending: keep text and do not mark invalid.
    let rejectDialog!: (error: unknown) => void;
    mockOpenDialog.mockImplementationOnce(
      () =>
        new Promise<string | null>((_, reject) => {
          rejectDialog = reject;
        }),
    );
    fireEvent.click(screen.getByRole("button", { name: "Browse" }));
    fireEvent.change(input, { target: { value: "E:\\NewDraft" } });
    rejectDialog(new Error("late dialog error"));

    await waitFor(() => {
      expect(mockOpenDialog).toHaveBeenCalledTimes(2);
    });
    expect(input).toHaveValue("E:\\NewDraft");
    expect(input).not.toHaveAttribute("aria-invalid");
  });

  it("renders GPU setup and About entry buttons with CUDA status chips", () => {
    const onSave = vi.fn(async (patch: SettingsPatch) => ({
      ...baseSettings,
      ...patch,
    } as SettingsView));
    const onOpenNvidiaSetup = vi.fn();
    const onOpenAbout = vi.fn();
    const cudaAgreements = [
      {
        component: "CUDA Runtime 12.9.79 (cudart)",
        agreement: "NVIDIA Software License Agreement and CUDA Supplement",
        url: "https://docs.nvidia.com/cuda/archive/12.9.1/eula/index.html",
      },
    ];

    const { rerender } = render(
      <SettingsForm
        settings={baseSettings}
        device={baseDevice}
        model={baseModel}
        cuda={{ consent: "not_asked", agreements: cudaAgreements, otherComponents: [], installed: false, libDir: null, restartNeeded: false }}
        onSave={onSave}
        onOpenNvidiaSetup={onOpenNvidiaSetup}
        onOpenAbout={onOpenAbout}
      />,
    );

    expect(screen.getByText("Not set up")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Set up GPU" }));
    expect(onOpenNvidiaSetup).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByRole("button", { name: "About" }));
    expect(onOpenAbout).toHaveBeenCalledTimes(1);

    rerender(
      <SettingsForm
        settings={baseSettings}
        device={baseDevice}
        model={baseModel}
        cuda={{ consent: "declined", agreements: cudaAgreements, otherComponents: [], installed: false, libDir: null, restartNeeded: false }}
        onSave={onSave}
        onOpenNvidiaSetup={onOpenNvidiaSetup}
        onOpenAbout={onOpenAbout}
      />,
    );
    expect(screen.getByText("Declined")).toBeInTheDocument();

    rerender(
      <SettingsForm
        settings={baseSettings}
        device={baseDevice}
        model={baseModel}
        cuda={{ consent: "accepted", agreements: cudaAgreements, otherComponents: [], installed: true, libDir: "C:\\cuda", restartNeeded: false }}
        onSave={onSave}
        onOpenNvidiaSetup={onOpenNvidiaSetup}
        onOpenAbout={onOpenAbout}
      />,
    );
    expect(screen.getByText("Installed")).toBeInTheDocument();

    // No archive on this system (Linux until B-071): Not available, no button.
    rerender(
      <SettingsForm
        settings={baseSettings}
        device={baseDevice}
        model={baseModel}
        cuda={{ consent: "not_asked", agreements: [], otherComponents: [], installed: false, libDir: null, restartNeeded: false }}
        onSave={onSave}
        onOpenNvidiaSetup={onOpenNvidiaSetup}
        onOpenAbout={onOpenAbout}
      />,
    );
    expect(screen.getByText("Not available")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Set up GPU" })).not.toBeInTheDocument();
  });

  it("restores the saved output folder value and shows an inline field error with aria-invalid and focus", async () => {
    const onSave = vi.fn(async () => {
      throw {
        code: "output_folder_unusable",
        message: "Melomae cannot write to this folder. Choose another folder.",
        detail: "Permission denied (os error 5)",
      };
    });

    render(
      <SettingsForm
        settings={{ ...baseSettings, outputFolder: "D:\\Music\\Initial" }}
        device={baseDevice}
        model={baseModel}
        onSave={onSave}
      />,
    );

    const input = screen.getByLabelText("Default output folder");
    fireEvent.change(input, { target: { value: "D:\\Music\\Rejected" } });
    fireEvent.click(screen.getByRole("button", { name: "Save folder" }));

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(
      "Melomae cannot write to this folder. Choose another folder.",
    );
    expect(screen.getByText("Permission denied (os error 5)")).toBeInTheDocument();
    expect(input).toHaveValue("D:\\Music\\Initial");
    expect(input).toHaveAttribute("aria-invalid", "true");
    expect(input.getAttribute("aria-describedby")).toContain("error-output-folder");
    expect(input.closest("section")).toContainElement(alert);
    expect(input).toHaveFocus();
  });

  it("keeps newer folder text typed while an earlier folder save is still running", async () => {
    let resolveFirst!: (value: SettingsView) => void;
    const onSave = vi.fn(
      () =>
        new Promise<SettingsView>((resolve) => {
          resolveFirst = resolve;
        }),
    );

    render(
      <SettingsForm
        settings={{ ...baseSettings, outputFolder: "D:\\Music\\Initial" }}
        device={baseDevice}
        model={baseModel}
        onSave={onSave}
      />,
    );

    const input = screen.getByLabelText("Default output folder");
    fireEvent.change(input, { target: { value: "D:\\Music\\First" } });
    fireEvent.click(screen.getByRole("button", { name: "Save folder" }));
    expect(onSave).toHaveBeenCalledWith({ outputFolder: "D:\\Music\\First" });

    fireEvent.change(input, { target: { value: "D:\\Music\\Second" } });

    resolveFirst({
      ...baseSettings,
      outputFolder: "D:\\Music\\First",
    });

    expect(await screen.findByText("Saved")).toBeInTheDocument();
    expect(input).toHaveValue("D:\\Music\\Second");
  });

  it("does not mark the field invalid or steal focus when an earlier failed folder save resolves after newer typing", async () => {
    let rejectFirst!: (err: unknown) => void;
    const onSave = vi.fn(
      () =>
        new Promise<SettingsView>((_resolve, reject) => {
          rejectFirst = reject;
        }),
    );

    render(
      <SettingsForm
        settings={{ ...baseSettings, outputFolder: "D:\\Music\\Initial" }}
        device={baseDevice}
        model={baseModel}
        onSave={onSave}
      />,
    );

    const input = screen.getByLabelText("Default output folder");
    fireEvent.change(input, { target: { value: "D:\\Music\\First" } });
    fireEvent.click(screen.getByRole("button", { name: "Save folder" }));
    expect(onSave).toHaveBeenCalledWith({ outputFolder: "D:\\Music\\First" });

    // User types newer text and moves focus away before the first save fails.
    fireEvent.change(input, { target: { value: "D:\\Music\\Second" } });
    const volumeSwitch = screen.getByRole("switch", {
      name: "Equal loudness when comparing",
    });
    volumeSwitch.focus();

    rejectFirst({
      code: "output_folder_unusable",
      message: "Melomae cannot write to this folder. Choose another folder.",
      detail: "Permission denied (os error 5)",
    });

    await waitFor(() => {
      expect(screen.queryByText("Saving")).not.toBeInTheDocument();
    });
    expect(input).toHaveValue("D:\\Music\\Second");
    expect(input).not.toHaveAttribute("aria-invalid");
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    expect(volumeSwitch).toHaveFocus();
  });

  it("uses aria-disabled instead of disabled while saving so focused controls keep focus", async () => {
    let resolveSave!: (value: SettingsView) => void;
    const onSave = vi.fn(
      () =>
        new Promise<SettingsView>((resolve) => {
          resolveSave = resolve;
        }),
    );

    render(
      <SettingsForm
        settings={baseSettings}
        device={baseDevice}
        model={baseModel}
        onSave={onSave}
      />,
    );

    const formatGroup = screen.getByRole("radiogroup", { name: "Output format" });
    const opusRadio = within(formatGroup).getByRole("radio", { name: "Opus" });
    const wavRadio = within(formatGroup).getByRole("radio", { name: "WAV" });
    const volumeSwitch = screen.getByRole("switch", {
      name: "Equal loudness when comparing",
    });

    opusRadio.focus();
    fireEvent.click(opusRadio);

    expect(opusRadio).not.toBeDisabled();
    expect(opusRadio).toHaveAttribute("aria-disabled", "true");
    expect(wavRadio).toHaveAttribute("aria-disabled", "true");
    expect(volumeSwitch).not.toBeDisabled();
    expect(volumeSwitch).not.toHaveAttribute("aria-disabled", "true");

    // Guard blocks a second save on the same field while it is in flight.
    fireEvent.click(wavRadio);
    expect(onSave).toHaveBeenCalledTimes(1);

    resolveSave({ ...baseSettings, outputFormat: "opus" });
    expect(await screen.findByText("Saved")).toBeInTheDocument();
    expect(opusRadio).not.toHaveAttribute("aria-disabled", "true");
    expect(wavRadio).not.toHaveAttribute("aria-disabled", "true");
  });

  it("keeps focus on Save folder after a save with aria-disabled and the dirty guard, and keeps a user who moved away in place", async () => {
    let resolveSave!: (value: SettingsView) => void;
    const onSave = vi.fn(
      () =>
        new Promise<SettingsView>((resolve) => {
          resolveSave = resolve;
        }),
    );

    render(
      <SettingsForm
        settings={{ ...baseSettings, outputFolder: "D:\\Music\\Initial" }}
        device={baseDevice}
        model={baseModel}
        onSave={onSave}
      />,
    );

    const input = screen.getByLabelText("Default output folder");
    const saveBtn = screen.getByRole("button", { name: "Save folder" });
    expect(saveBtn).toHaveAttribute("aria-disabled", "true");
    expect(saveBtn).not.toBeDisabled();

    // A second activation while not dirty does nothing.
    fireEvent.click(saveBtn);
    expect(onSave).not.toHaveBeenCalled();

    fireEvent.change(input, { target: { value: "D:\\Music\\Next" } });
    expect(saveBtn).not.toHaveAttribute("aria-disabled");
    saveBtn.focus();
    fireEvent.click(saveBtn);
    // Saving marks the button busy, not disabled, so focus stays on it.
    expect(saveBtn).toHaveAttribute("aria-disabled", "true");
    expect(saveBtn).not.toBeDisabled();
    expect(saveBtn).toHaveFocus();

    resolveSave({ ...baseSettings, outputFolder: "D:\\Music\\Next" });
    expect(await screen.findByText("Saved")).toBeInTheDocument();
    expect(saveBtn).toHaveAttribute("aria-disabled", "true");
    expect(saveBtn).not.toBeDisabled();
    expect(saveBtn).toHaveFocus();
    expect(document.activeElement).not.toBe(document.body);

    // A user who already tabbed elsewhere keeps their place.
    fireEvent.change(input, { target: { value: "D:\\Music\\Third" } });
    const volumeSwitch = screen.getByRole("switch", {
      name: "Equal loudness when comparing",
    });
    volumeSwitch.focus();
    fireEvent.click(saveBtn);
    resolveSave({ ...baseSettings, outputFolder: "D:\\Music\\Third" });
    await waitFor(() =>
      expect(
        within(saveBtn.closest(".setting-row-block") as HTMLElement).getByText("Saved"),
      ).toBeInTheDocument(),
    );
    expect(volumeSwitch).toHaveFocus();
  });

  it("syncs with updated settings props without overwriting a dirty folder draft", () => {
    const onSave = vi.fn(async (patch: SettingsPatch) => ({
      ...baseSettings,
      ...patch,
    } as SettingsView));

    const { rerender } = render(
      <SettingsForm
        settings={{ ...baseSettings, outputFolder: "D:\\Music\\Old", outputFormat: "flac" }}
        device={baseDevice}
        model={baseModel}
        onSave={onSave}
      />,
    );

    // Not dirty: both format and folder update when props change.
    rerender(
      <SettingsForm
        settings={{ ...baseSettings, outputFolder: "E:\\Other", outputFormat: "opus" }}
        device={baseDevice}
        model={baseModel}
        onSave={onSave}
      />,
    );

    const formatGroup = screen.getByRole("radiogroup", { name: "Output format" });
    expect(within(formatGroup).getByRole("radio", { name: "Opus" })).toHaveAttribute(
      "aria-checked",
      "true",
    );
    expect(screen.getByLabelText("Default output folder")).toHaveValue("E:\\Other");

    // Dirty folder draft: format still updates from props, but user's typed draft stays.
    const input = screen.getByLabelText("Default output folder");
    fireEvent.change(input, { target: { value: "F:\\Typing" } });
    rerender(
      <SettingsForm
        settings={{ ...baseSettings, outputFolder: "G:\\Remote", outputFormat: "wav" }}
        device={baseDevice}
        model={baseModel}
        onSave={onSave}
      />,
    );

    expect(within(formatGroup).getByRole("radio", { name: "WAV" })).toHaveAttribute(
      "aria-checked",
      "true",
    );
    expect(input).toHaveValue("F:\\Typing");
  });

  it("shows per-field Saving, Saved, and Failed with Try again retry on other settings rows", async () => {
    let rejectFormat!: (err: unknown) => void;
    const onSave = vi
      .fn()
      .mockImplementationOnce(
        () =>
          new Promise<SettingsView>((_resolve, reject) => {
            rejectFormat = reject;
          }),
      )
      .mockResolvedValueOnce({ ...baseSettings, outputFormat: "wav" });

    render(
      <SettingsForm
        settings={baseSettings}
        device={baseDevice}
        model={baseModel}
        onSave={onSave}
      />,
    );

    const formatRow = screen
      .getByRole("radiogroup", { name: "Output format" })
      .closest(".setting-row-block") as HTMLElement;
    fireEvent.click(within(formatRow).getByRole("radio", { name: "WAV" }));
    expect(within(formatRow).getByText("Saving")).toBeInTheDocument();

    rejectFormat({
      code: "store_error",
      message: "Melomae could not save your settings. Try again.",
      detail: "locked",
    });

    const retryBtn = await within(formatRow).findByRole("button", { name: "Try again" });
    expect(within(formatRow).getByText("Failed")).toBeInTheDocument();

    fireEvent.click(retryBtn);
    await waitFor(() => {
      expect(onSave).toHaveBeenCalledTimes(2);
      expect(onSave).toHaveBeenLastCalledWith({ outputFormat: "wav" });
    });
    expect(await within(formatRow).findByText("Saved")).toBeInTheDocument();
  });

  it("shows the bridge folder-naming message below the folder field and hides Details when detail is empty or duplicate", async () => {
    const bridgeMsg =
      "Melomae cannot write in the output folder D:\\ReadOnly. Pick a folder Melomae can write to, or fix the folder permissions.";
    const onSave = vi
      .fn()
      .mockRejectedValueOnce({
        code: "output_folder_unusable",
        message: bridgeMsg,
        detail: "",
      })
      .mockRejectedValueOnce({
        code: "output_folder_unusable",
        message: bridgeMsg,
        detail: "os error 5",
      });

    render(
      <SettingsForm
        settings={{ ...baseSettings, outputFolder: "D:\\Good" }}
        device={baseDevice}
        model={baseModel}
        onSave={onSave}
      />,
    );

    const input = screen.getByLabelText("Default output folder");
    mockOpenDialog.mockResolvedValueOnce("D:\\ReadOnly");
    fireEvent.click(screen.getByRole("button", { name: "Browse" }));

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(bridgeMsg);
    expect(input).toHaveValue("D:\\Good");
    expect(input).toHaveAttribute("aria-invalid", "true");
    expect(screen.queryByText("Details")).not.toBeInTheDocument();

    mockOpenDialog.mockResolvedValueOnce("D:\\ReadOnly");
    fireEvent.click(screen.getByRole("button", { name: "Browse" }));
    expect(await screen.findByText("os error 5")).toBeInTheDocument();
    expect(screen.getByText("Details")).toBeInTheDocument();
  });

  it("saves a second field change while the first field is still saving and blocks only the same field", async () => {
    let resolveFormat!: (value: SettingsView) => void;
    let resolveVolume!: (value: SettingsView) => void;
    const onSave = vi.fn((patch: SettingsPatch) => {
      if ("outputFormat" in patch) {
        return new Promise<SettingsView>((resolve) => {
          resolveFormat = resolve;
        });
      }
      return new Promise<SettingsView>((resolve) => {
        resolveVolume = resolve;
      });
    });

    render(
      <SettingsForm
        settings={baseSettings}
        device={baseDevice}
        model={baseModel}
        onSave={onSave}
      />,
    );

    const formatGroup = screen.getByRole("radiogroup", { name: "Output format" });
    const formatRow = formatGroup.closest(".setting-row-block") as HTMLElement;
    const wavRadio = within(formatGroup).getByRole("radio", { name: "WAV" });
    const opusRadio = within(formatGroup).getByRole("radio", { name: "Opus" });
    const volumeSwitch = screen.getByRole("switch", {
      name: "Equal loudness when comparing",
    });
    const volumeRow = volumeSwitch.closest(".setting-row-block") as HTMLElement;

    fireEvent.click(wavRadio);
    expect(onSave).toHaveBeenCalledTimes(1);
    expect(onSave).toHaveBeenNthCalledWith(1, { outputFormat: "wav" });
    expect(within(formatRow).getByText("Saving")).toBeInTheDocument();
    expect(opusRadio).toHaveAttribute("aria-disabled", "true");
    expect(volumeSwitch).not.toHaveAttribute("aria-disabled", "true");

    // Same field stays blocked while saving.
    fireEvent.click(opusRadio);
    expect(onSave).toHaveBeenCalledTimes(1);

    // Different field saves immediately while Output format is still saving.
    fireEvent.click(volumeSwitch);
    expect(onSave).toHaveBeenCalledTimes(2);
    expect(onSave).toHaveBeenNthCalledWith(2, { volumeMatching: false });
    expect(within(volumeRow).getByText("Saving")).toBeInTheDocument();
    expect(volumeSwitch).toHaveAttribute("aria-disabled", "true");

    // Resolve out of order: second finishes first, then first finishes.
    resolveVolume({ ...baseSettings, volumeMatching: false });
    expect(await within(volumeRow).findByText("Saved")).toBeInTheDocument();
    expect(volumeSwitch).not.toBeChecked();

    resolveFormat({ ...baseSettings, outputFormat: "wav" });
    expect(await within(formatRow).findByText("Saved")).toBeInTheDocument();
    expect(wavRadio).toHaveAttribute("aria-checked", "true");
    expect(volumeSwitch).not.toBeChecked();
  });

  it("shows Failed and Try again on the output folder row and retries the refused folder while keeping the last good folder", async () => {
    const refusedMsg =
      "Melomae cannot write in the output folder D:\\ReadOnly. Pick a folder Melomae can write to, or fix the folder permissions.";
    const onSave = vi
      .fn()
      .mockRejectedValueOnce({
        code: "output_folder_unusable",
        message: refusedMsg,
        detail: "Access is denied. (os error 5)",
      })
      .mockRejectedValueOnce({
        code: "output_folder_unusable",
        message: refusedMsg,
        detail: "Access is denied. (os error 5)",
      })
      .mockResolvedValueOnce({
        ...baseSettings,
        outputFolder: "D:\\ReadOnly",
      });

    render(
      <SettingsForm
        settings={{ ...baseSettings, outputFolder: "D:\\Good" }}
        device={baseDevice}
        model={baseModel}
        onSave={onSave}
      />,
    );

    const input = screen.getByLabelText("Default output folder");
    const folderRow = input.closest(".setting-row-block") as HTMLElement;
    fireEvent.change(input, { target: { value: "D:\\ReadOnly" } });
    fireEvent.click(screen.getByRole("button", { name: "Save folder" }));

    expect(await within(folderRow).findByRole("alert")).toHaveTextContent(refusedMsg);
    expect(input).toHaveValue("D:\\Good");
    expect(within(folderRow).getByRole("button", { name: "Save folder" })).toBeInTheDocument();
    const retryBtn = within(folderRow).getByRole("button", { name: "Try again" });
    expect(retryBtn).toBeInTheDocument();

    // First retry fails again: must keep the error line and Try again for the refused folder.
    fireEvent.click(retryBtn);
    await waitFor(() => {
      expect(onSave).toHaveBeenCalledTimes(2);
      expect(onSave).toHaveBeenLastCalledWith({ outputFolder: "D:\\ReadOnly" });
    });
    expect(await within(folderRow).findByRole("alert")).toHaveTextContent(refusedMsg);
    expect(input).toHaveValue("D:\\Good");
    expect(within(folderRow).getByRole("button", { name: "Save folder" })).toBeInTheDocument();
    expect(within(folderRow).getByRole("button", { name: "Try again" })).toBeInTheDocument();

    // Second retry succeeds: saves D:\ReadOnly and shows Saved.
    fireEvent.click(within(folderRow).getByRole("button", { name: "Try again" }));
    await waitFor(() => {
      expect(onSave).toHaveBeenCalledTimes(3);
      expect(onSave).toHaveBeenLastCalledWith({ outputFolder: "D:\\ReadOnly" });
    });
    expect(await within(folderRow).findByText("Saved")).toBeInTheDocument();
    expect(input).toHaveValue("D:\\ReadOnly");
    expect(within(folderRow).queryByRole("button", { name: "Try again" })).not.toBeInTheDocument();
  });

  it("shows Failed and Try again when the stored output folder status check reports an error", async () => {
    const statusErr = {
      code: "output_folder_invalid" as const,
      message: "The output folder D:\\Missing does not exist.",
      detail: "",
    };
    const onSave = vi.fn().mockResolvedValueOnce({
      ...baseSettings,
      outputFolder: "D:\\Missing",
    });
    const onClear = vi.fn();

    const { rerender } = render(
      <SettingsForm
        settings={{ ...baseSettings, outputFolder: "D:\\Missing" }}
        device={baseDevice}
        model={baseModel}
        outputFolderStatusError={statusErr}
        onClearOutputFolderError={onClear}
        onSave={onSave}
      />,
    );

    const input = screen.getByLabelText("Default output folder");
    const folderRow = input.closest(".setting-row-block") as HTMLElement;
    expect(within(folderRow).getByRole("alert")).toHaveTextContent(statusErr.message);
    expect(within(folderRow).getByRole("button", { name: "Save folder" })).toBeInTheDocument();
    const retryBtn = within(folderRow).getByRole("button", { name: "Try again" });
    fireEvent.click(retryBtn);

    await waitFor(() => {
      expect(onSave).toHaveBeenCalledWith({ outputFolder: "D:\\Missing" });
      expect(onClear).toHaveBeenCalledTimes(1);
    });
    rerender(
      <SettingsForm
        settings={{ ...baseSettings, outputFolder: "D:\\Missing" }}
        device={baseDevice}
        model={baseModel}
        outputFolderStatusError={null}
        onClearOutputFolderError={onClear}
        onSave={onSave}
      />,
    );
    expect(await within(folderRow).findByText("Saved")).toBeInTheDocument();
    expect(within(folderRow).queryByRole("alert")).not.toBeInTheDocument();
  });

  it("clears a Settings folder error on window focus once the refused folder works again and ignores stale slow checks", async () => {
    const refusedMsg = "Melomae cannot write in D:\\Fixed.";
    const onSave = vi
      .fn()
      .mockRejectedValueOnce({
        code: "output_folder_unusable",
        message: refusedMsg,
        detail: "",
      })
      .mockRejectedValueOnce({
        code: "output_folder_unusable",
        message: refusedMsg,
        detail: "",
      })
      .mockResolvedValueOnce({
        ...baseSettings,
        outputFolder: "D:\\Other",
      });
    let resolveSlow!: (view: { path: string; ok: boolean; reason: null; message: string }) => void;
    const onValidateOutputFolder = vi
      .fn()
      .mockResolvedValueOnce({
        path: "D:\\Fixed",
        ok: false,
        reason: "no_write_access",
        message: refusedMsg,
      })
      .mockResolvedValueOnce({
        path: "D:\\Fixed",
        ok: true,
        reason: null,
        message: "Melomae can write in D:\\Fixed.",
      })
      .mockImplementationOnce(
        () =>
          new Promise((resolve) => {
            resolveSlow = resolve;
          }),
      );

    render(
      <SettingsForm
        settings={{ ...baseSettings, outputFolder: "D:\\Good" }}
        device={baseDevice}
        model={baseModel}
        onSave={onSave}
        onValidateOutputFolder={onValidateOutputFolder}
      />,
    );

    const input = screen.getByLabelText("Default output folder");
    const folderRow = input.closest(".setting-row-block") as HTMLElement;

    // Save refused folder.
    fireEvent.change(input, { target: { value: "D:\\Fixed" } });
    fireEvent.click(screen.getByRole("button", { name: "Save folder" }));
    expect(await within(folderRow).findByRole("alert")).toHaveTextContent(refusedMsg);

    // Focus while still broken: error stays.
    fireEvent.focus(window);
    await waitFor(() => expect(onValidateOutputFolder).toHaveBeenCalledTimes(1));
    expect(onValidateOutputFolder).toHaveBeenLastCalledWith("D:\\Fixed");
    expect(within(folderRow).getByRole("alert")).toHaveTextContent(refusedMsg);

    // Focus once fixed: error clears and focus is never lost to body.
    const retryBtn = within(folderRow).getByRole("button", { name: "Try again" });
    retryBtn.focus();
    fireEvent.focus(window);
    await waitFor(() => {
      expect(within(folderRow).queryByRole("alert")).not.toBeInTheDocument();
    });
    expect(input).not.toHaveAttribute("aria-invalid");
    await waitFor(() => {
      expect(document.activeElement).not.toBe(document.body);
      expect(folderRow.contains(document.activeElement)).toBe(true);
    });

    // Slow check race: fail again, start slow focus check, save another folder, then resolve slow check.
    fireEvent.change(input, { target: { value: "D:\\Fixed" } });
    fireEvent.click(screen.getByRole("button", { name: "Save folder" }));
    expect(await within(folderRow).findByRole("alert")).toHaveTextContent(refusedMsg);

    fireEvent.focus(window);
    await waitFor(() => expect(onValidateOutputFolder).toHaveBeenCalledTimes(3));

    // User already chose another folder while slow check is still pending.
    fireEvent.change(input, { target: { value: "D:\\Other" } });
    fireEvent.click(screen.getByRole("button", { name: "Save folder" }));
    await waitFor(() => expect(onSave).toHaveBeenLastCalledWith({ outputFolder: "D:\\Other" }));

    resolveSlow({
      path: "D:\\Fixed",
      ok: true,
      reason: null,
      message: "Melomae can write in D:\\Fixed.",
    });
    await waitFor(() => {
      expect(within(folderRow).queryByRole("alert")).not.toBeInTheDocument();
    });
    expect(within(folderRow).getByText("Saved")).toBeInTheDocument();
    expect(input).toHaveValue("D:\\Other");
  });

  it("keeps focus inside the row during and after Try again and never loses focus to document.body", async () => {
    let rejectFormat!: (err: unknown) => void;
    let resolveRetry!: (value: SettingsView) => void;
    const onSave = vi
      .fn()
      .mockImplementationOnce(
        () =>
          new Promise<SettingsView>((_resolve, reject) => {
            rejectFormat = reject;
          }),
      )
      .mockImplementationOnce(
        () =>
          new Promise<SettingsView>((resolve) => {
            resolveRetry = resolve;
          }),
      );

    render(
      <SettingsForm
        settings={baseSettings}
        device={baseDevice}
        model={baseModel}
        onSave={onSave}
      />,
    );

    const formatRow = screen
      .getByRole("radiogroup", { name: "Output format" })
      .closest(".setting-row-block") as HTMLElement;
    fireEvent.click(within(formatRow).getByRole("radio", { name: "WAV" }));
    rejectFormat({
      code: "store_error",
      message: "Melomae could not save your settings. Try again.",
      detail: "locked",
    });

    const retryBtn = await within(formatRow).findByRole("button", { name: "Try again" });
    retryBtn.focus();
    fireEvent.click(retryBtn);

    // While saving after Try again, focus must stay inside the row (not document.body).
    expect(within(formatRow).getByText("Saving")).toBeInTheDocument();
    expect(document.activeElement).not.toBe(document.body);
    expect(formatRow.contains(document.activeElement)).toBe(true);

    // After retry succeeds, focus must stay inside the row (restored to control, not document.body).
    resolveRetry({ ...baseSettings, outputFormat: "wav" });
    expect(await within(formatRow).findByText("Saved")).toBeInTheDocument();
    await waitFor(() => {
      expect(document.activeElement).not.toBe(document.body);
      expect(formatRow.contains(document.activeElement)).toBe(true);
    });
  });

  it("shows Restart needed chip and Restart Melomae beside Set up GPU when restartNeeded is true", () => {
    const onSave = vi.fn(async (patch: SettingsPatch) => ({
      ...baseSettings,
      ...patch,
    } as SettingsView));
    const onOpenNvidiaSetup = vi.fn();
    const onRestartApp = vi.fn(async () => {});
    const cuda = {
      consent: "accepted" as const,
      agreements: [
        {
          component: "CUDA Runtime 12.9.79 (cudart)",
          agreement: "NVIDIA Software License Agreement and CUDA Supplement",
          url: "https://docs.nvidia.com/cuda/archive/12.9.1/eula/index.html",
        },
      ],
      otherComponents: [],
      installed: true,
      libDir: "C:\\cuda",
      restartNeeded: true,
    };

    render(
      <SettingsForm
        settings={baseSettings}
        device={baseDevice}
        model={baseModel}
        cuda={cuda}
        onSave={onSave}
        onOpenNvidiaSetup={onOpenNvidiaSetup}
        onRestartApp={onRestartApp}
      />,
    );

    const gpuRow = screen.getByText("GPU setup").closest(".setting-row") as HTMLElement;
    expect(within(gpuRow).getByText("Restart needed")).toBeInTheDocument();
    expect(within(gpuRow).queryByText("Installed")).not.toBeInTheDocument();
    const restartBtn = within(gpuRow).getByRole("button", { name: "Restart Melomae" });
    expect(restartBtn).toHaveClass("btn-primary");
    expect(within(gpuRow).getByRole("button", { name: "Set up GPU" })).toBeInTheDocument();

    fireEvent.click(restartBtn);
    expect(onRestartApp).toHaveBeenCalledTimes(1);
  });

  it("guards Restart Melomae during a batch, shows busy error in ErrorAlert, and keeps focus off body", async () => {
    const busyError = {
      code: "batch_already_running",
      message: "A batch is already running.",
      detail: "batch 7 active",
    };
    const onSave = vi.fn(async (patch: SettingsPatch) => ({
      ...baseSettings,
      ...patch,
    } as SettingsView));
    const onOpenNvidiaSetup = vi.fn();
    const onRestartApp = vi.fn().mockRejectedValue(busyError);
    const cuda = {
      consent: "accepted" as const,
      agreements: [
        {
          component: "CUDA Runtime 12.9.79 (cudart)",
          agreement: "NVIDIA Software License Agreement and CUDA Supplement",
          url: "https://docs.nvidia.com/cuda/archive/12.9.1/eula/index.html",
        },
      ],
      otherComponents: [],
      installed: true,
      libDir: "C:\\cuda",
      restartNeeded: true,
    };

    const { rerender } = render(
      <SettingsForm
        settings={baseSettings}
        device={baseDevice}
        model={baseModel}
        cuda={cuda}
        anyRunRunning={true}
        onSave={onSave}
        onOpenNvidiaSetup={onOpenNvidiaSetup}
        onRestartApp={onRestartApp}
      />,
    );

    const restartBtn = screen.getByRole("button", { name: "Restart Melomae" });
    expect(restartBtn).toHaveAttribute("aria-disabled", "true");
    expect(restartBtn).not.toBeDisabled();
    restartBtn.focus();
    fireEvent.click(restartBtn);
    expect(onRestartApp).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(restartBtn);

    rerender(
      <SettingsForm
        settings={baseSettings}
        device={baseDevice}
        model={baseModel}
        cuda={cuda}
        anyRunRunning={false}
        onSave={onSave}
        onOpenNvidiaSetup={onOpenNvidiaSetup}
        onRestartApp={onRestartApp}
      />,
    );
    fireEvent.click(restartBtn);
    expect(await screen.findByRole("alert")).toHaveTextContent(busyError.message);
    expect(screen.getByText(busyError.detail)).toBeInTheDocument();
    expect(document.activeElement).not.toBe(document.body);

    // Removing the button when restartNeeded clears must not leave focus on body.
    restartBtn.focus();
    rerender(
      <SettingsForm
        settings={baseSettings}
        device={baseDevice}
        model={baseModel}
        cuda={{ ...cuda, restartNeeded: false }}
        anyRunRunning={false}
        onSave={onSave}
        onOpenNvidiaSetup={onOpenNvidiaSetup}
        onRestartApp={onRestartApp}
      />,
    );
    await waitFor(() => {
      expect(screen.queryByRole("button", { name: "Restart Melomae" })).not.toBeInTheDocument();
      expect(document.activeElement).not.toBe(document.body);
    });
  });

  describe("full container restart guard", () => {
    beforeEach(() => {
      invokeMock.mockReset();
      createdChannels.length = 0;
      window.location.hash = "";
    });

    it("keeps Restart Melomae inactive while a scan runs in the snapshot", async () => {
      invokeMock.mockImplementation((command: string) => {
        if (command === "get_app_state") {
          return Promise.resolve({
            processStartId: 1,
            recovery: null,
            recoveryPending: false,
            pendingJobs: [],
            running: [{ kind: "scan", attemptId: 5, lastSeq: 0 }],
            settings: baseSettings,
            device: baseDevice,
            model: baseModel,
            cuda: {
              consent: "accepted",
              agreements: [],
              otherComponents: [],
              installed: true,
              libDir: "C:\\cuda\\lib",
              restartNeeded: true,
            },
          });
        }
        if (command === "list_jobs") return Promise.resolve([]);
        if (command === "list_triage_items") return Promise.resolve([]);
        if (command === "attach_scan") return Promise.resolve(null);
        return Promise.reject(new Error(`Unexpected command: ${command}`));
      });

      render(
        <AppStateProvider>
          <SettingsScreen />
        </AppStateProvider>,
      );

      const btn = await screen.findByRole("button", {
        name: "Restart Melomae",
      });
      expect(btn).toHaveAttribute("aria-disabled", "true");
    });
  });

  it("guards Restart Melomae while any run runs and shows the true busy text for a bare busy code", async () => {
    const onSave = vi.fn(async (patch: SettingsPatch) => ({
      ...baseSettings,
      ...patch,
    } as SettingsView));
    const onOpenNvidiaSetup = vi.fn();
    const onRestartApp = vi.fn().mockRejectedValue({ code: "benchmark_running" });
    const cuda = {
      consent: "accepted" as const,
      agreements: [
        {
          component: "CUDA Runtime 12.9.79 (cudart)",
          agreement: "NVIDIA Software License Agreement and CUDA Supplement",
          url: "https://docs.nvidia.com/cuda/archive/12.9.1/eula/index.html",
        },
      ],
      otherComponents: [],
      installed: true,
      libDir: "C:\\cuda",
      restartNeeded: true,
    };

    const { rerender } = render(
      <SettingsForm
        settings={baseSettings}
        device={baseDevice}
        model={baseModel}
        cuda={cuda}
        anyRunRunning={true}
        onSave={onSave}
        onOpenNvidiaSetup={onOpenNvidiaSetup}
        onRestartApp={onRestartApp}
      />,
    );

    const restartBtn = screen.getByRole("button", { name: "Restart Melomae" });
    expect(restartBtn).toHaveAttribute("aria-disabled", "true");
    expect(restartBtn).not.toBeDisabled();
    restartBtn.focus();
    fireEvent.click(restartBtn);
    expect(onRestartApp).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(restartBtn);

    rerender(
      <SettingsForm
        settings={baseSettings}
        device={baseDevice}
        model={baseModel}
        cuda={cuda}
        anyRunRunning={false}
        onSave={onSave}
        onOpenNvidiaSetup={onOpenNvidiaSetup}
        onRestartApp={onRestartApp}
      />,
    );
    fireEvent.click(restartBtn);
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "The speed test is already running. Wait for it to finish or cancel it first.",
    );
    expect(screen.queryByText(/could not restart/i)).not.toBeInTheDocument();
    expect(document.activeElement).not.toBe(document.body);
  });

  it("shows Theme in the first Appearance panel with System selected and no help tip", () => {
    const onSave = vi.fn(async (patch: SettingsPatch) => ({
      ...baseSettings,
      ...patch,
    } as SettingsView));
    render(
      <SettingsForm
        settings={baseSettings}
        device={baseDevice}
        model={baseModel}
        onSave={onSave}
      />,
    );

    const appearanceHeading = screen.getByRole("heading", {
      level: 2,
      name: "Appearance",
    });
    const outputHeading = screen.getByRole("heading", {
      level: 2,
      name: "Output",
    });
    expect(
      appearanceHeading.compareDocumentPosition(outputHeading) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();

    const group = screen.getByRole("radiogroup", { name: "Theme" });
    expect(
      within(group)
        .getAllByRole("radio")
        .map((radio) => radio.textContent),
    ).toEqual(["System", "Light", "Dark"]);
    expect(within(group).getByRole("radio", { name: "System" })).toHaveAttribute(
      "aria-checked",
      "true",
    );
    const appearancePanel = appearanceHeading.closest(".settings-panel") as HTMLElement;
    expect(
      within(appearancePanel).queryByRole("button", { name: /^Help:/ }),
    ).not.toBeInTheDocument();
  });

  it("chooses a theme by mouse and shows Saved in the Theme row", async () => {
    let current: SettingsView = { ...baseSettings, theme: "system" };
    const onSave = vi.fn(async (patch: SettingsPatch) => {
      current = { ...current, ...patch } as SettingsView;
      return current;
    });
    render(
      <SettingsForm
        settings={baseSettings}
        device={baseDevice}
        model={baseModel}
        onSave={onSave}
      />,
    );

    const group = screen.getByRole("radiogroup", { name: "Theme" });
    fireEvent.click(within(group).getByRole("radio", { name: "Dark" }));
    await waitFor(() => expect(onSave).toHaveBeenCalledWith({ theme: "dark" }));
    await waitFor(() =>
      expect(
        within(screen.getByRole("radiogroup", { name: "Theme" })).getByRole(
          "radio",
          { name: "Dark" },
        ),
      ).toHaveAttribute("aria-checked", "true"),
    );
    const row = group.closest(".setting-row-block") as HTMLElement;
    expect(await within(row).findByText("Saved")).toBeInTheDocument();
  });

  it("moves the theme choice with arrow keys, Home, and End", async () => {
    let current: SettingsView = { ...baseSettings, theme: "system" };
    const onSave = vi.fn(async (patch: SettingsPatch) => {
      current = { ...current, ...patch } as SettingsView;
      return current;
    });
    render(
      <SettingsForm
        settings={baseSettings}
        device={baseDevice}
        model={baseModel}
        onSave={onSave}
      />,
    );

    const group = screen.getByRole("radiogroup", { name: "Theme" });
    const radio = (name: string) => within(group).getByRole("radio", { name });
    const press = (key: string) => {
      fireEvent.keyDown(document.activeElement!, { key });
    };

    radio("System").focus();
    press("ArrowRight");
    await waitFor(() => expect(onSave).toHaveBeenCalledWith({ theme: "light" }));
    await waitFor(() =>
      expect(radio("Light")).toHaveAttribute("aria-checked", "true"),
    );
    expect(document.activeElement).toBe(radio("Light"));

    press("ArrowRight");
    await waitFor(() => expect(onSave).toHaveBeenCalledWith({ theme: "dark" }));
    await waitFor(() =>
      expect(radio("Dark")).toHaveAttribute("aria-checked", "true"),
    );

    press("ArrowLeft");
    await waitFor(() => expect(onSave).toHaveBeenCalledWith({ theme: "light" }));
    await waitFor(() =>
      expect(radio("Light")).toHaveAttribute("aria-checked", "true"),
    );

    press("Home");
    await waitFor(() => expect(onSave).toHaveBeenCalledWith({ theme: "system" }));
    await waitFor(() =>
      expect(radio("System")).toHaveAttribute("aria-checked", "true"),
    );

    press("End");
    await waitFor(() => expect(onSave).toHaveBeenCalledWith({ theme: "dark" }));
    await waitFor(() =>
      expect(radio("Dark")).toHaveAttribute("aria-checked", "true"),
    );
  });

  it("returns to the old theme choice and shows the error when the theme save fails", async () => {
    const onSave = vi.fn(async () => {
      throw {
        code: "store_error",
        message: "Melomae could not save your settings. Try again.",
        detail: "",
      };
    });
    render(
      <SettingsForm
        settings={{ ...baseSettings, theme: "system" }}
        device={baseDevice}
        model={baseModel}
        onSave={onSave}
      />,
    );

    const group = screen.getByRole("radiogroup", { name: "Theme" });
    fireEvent.click(within(group).getByRole("radio", { name: "Dark" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Melomae could not save your settings. Try again.",
    );
    expect(within(group).getByRole("radio", { name: "System" })).toHaveAttribute(
      "aria-checked",
      "true",
    );
    expect(within(group).getByRole("radio", { name: "Dark" })).toHaveAttribute(
      "aria-checked",
      "false",
    );
    const row = group.closest(".setting-row-block") as HTMLElement;
    expect(within(row).getByText("Failed")).toBeInTheDocument();
    expect(within(row).queryByText("Saved")).not.toBeInTheDocument();
  });
});
