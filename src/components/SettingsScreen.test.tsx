import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import type {
  DeviceView,
  ModelView,
  SettingsPatch,
  SettingsView,
} from "../bindings";
import { SettingsScreen } from "./SettingsScreen";

const baseSettings: SettingsView = {
  outputFolder: null,
  outputFormat: "flac",
  restoreDefault: true,
  device: "auto",
  volumeMatching: true,
  invalidKeys: [],
};

const baseDevice: DeviceView = {
  configured: "auto",
  gpuAvailable: false,
};

const baseModel: ModelView = {
  state: "ready",
  path: "apollo.onnx",
  expectedSha256: "abc123",
  actualSha256: "abc123",
};

describe("SettingsScreen", () => {
  afterEach(() => {
    cleanup();
  });

  it("renders all MVP settings, device state, and model state with no theme switch", () => {
    const onSave = vi.fn(async (patch: SettingsPatch) => ({
      ...baseSettings,
      ...patch,
    } as SettingsView));

    render(
      <SettingsScreen
        settings={baseSettings}
        device={baseDevice}
        model={baseModel}
        onSave={onSave}
      />,
    );

    const heading = screen.getByRole("heading", { level: 1, name: "Settings" });
    expect(heading).toBeInTheDocument();
    expect(heading).toHaveAttribute("tabindex", "-1");
    expect(screen.getByLabelText("Default output folder")).toHaveValue("");
    expect(screen.getByLabelText("Output format")).toHaveValue("flac");
    expect(
      screen.getByRole("switch", { name: "Restore by default" }),
    ).toBeChecked();
    expect(screen.getByLabelText("Device")).toHaveValue("auto");
    expect(
      screen.getByRole("switch", { name: "Match compare volume" }),
    ).toBeChecked();

    const statusSection = screen.getByRole("region", { name: "System status" });
    expect(within(statusSection).getByText("Model ready")).toBeInTheDocument();
    expect(within(statusSection).getByText("Auto")).toBeInTheDocument();
    expect(
      within(statusSection).getByText(/No GPU/i),
    ).toBeInTheDocument();
    expect(screen.queryByLabelText(/theme/i)).not.toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Help: Default output folder" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Help: Restore by default" }),
    ).toBeInTheDocument();
    expect(screen.getByLabelText("Default output folder")).toHaveAttribute(
      "aria-describedby",
      "tip-output-folder",
    );
    expect(
      screen.getByRole("switch", { name: "Restore by default" }),
    ).toHaveAttribute("aria-describedby", "tip-restore-default");
  });

  it("persists output format, device, and switch changes through onSave", async () => {
    let current: SettingsView = { ...baseSettings };
    const onSave = vi.fn(async (patch: SettingsPatch) => {
      current = { ...current, ...patch } as SettingsView;
      return current;
    });

    render(
      <SettingsScreen
        settings={baseSettings}
        device={baseDevice}
        model={baseModel}
        onSave={onSave}
      />,
    );

    fireEvent.change(screen.getByLabelText("Output format"), {
      target: { value: "opus" },
    });
    await waitFor(() => {
      expect(onSave).toHaveBeenCalledWith({ outputFormat: "opus" });
    });
    expect(await screen.findByText("Saved")).toBeInTheDocument();

    fireEvent.click(
      screen.getByRole("switch", { name: "Match compare volume" }),
    );
    await waitFor(() => {
      expect(onSave).toHaveBeenCalledWith({ volumeMatching: false });
    });

    fireEvent.change(screen.getByLabelText("Device"), {
      target: { value: "cpu" },
    });
    await waitFor(() => {
      expect(onSave).toHaveBeenCalledWith({ device: "cpu" });
    });
  });

  it("saves a non-empty folder and sends an empty string to clear it", async () => {
    let current: SettingsView = { ...baseSettings };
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
      <SettingsScreen
        settings={baseSettings}
        device={baseDevice}
        model={baseModel}
        onSave={onSave}
      />,
    );

    const input = screen.getByLabelText("Default output folder");
    fireEvent.change(input, { target: { value: "D:\\Music\\Restored" } });
    fireEvent.click(screen.getByRole("button", { name: "Save folder" }));
    await waitFor(() => {
      expect(onSave).toHaveBeenCalledWith({
        outputFolder: "D:\\Music\\Restored",
      });
    });

    fireEvent.change(input, { target: { value: "   " } });
    fireEvent.click(screen.getByRole("button", { name: "Save folder" }));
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
      <SettingsScreen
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

    fireEvent.change(screen.getByLabelText("Output format"), {
      target: { value: "wav" },
    });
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
      <SettingsScreen
        settings={baseSettings}
        device={baseDevice}
        model={baseModel}
        onSave={onSave}
      />,
    );

    fireEvent.change(screen.getByLabelText("Output format"), {
      target: { value: "wav" },
    });

    expect(
      await screen.findByText("Melomae could not save your settings. Try again."),
    ).toBeInTheDocument();
    expect(screen.getByText("Details")).toBeInTheDocument();
    expect(screen.getByText("database is locked")).toBeInTheDocument();
    expect(screen.getByLabelText("Output format")).toHaveValue("flac");
  });

  it("labels missing and wrong-hash model states with details", () => {
    const onSave = vi.fn(async (patch: SettingsPatch) => ({
      ...baseSettings,
      ...patch,
    } as SettingsView));

    const { rerender } = render(
      <SettingsScreen
        settings={baseSettings}
        device={{ configured: "gpu", gpuAvailable: true }}
        model={{
          state: "missing",
          path: "models/apollo.onnx",
          expectedSha256: "abc123",
          actualSha256: null,
        }}
        onSave={onSave}
      />,
    );

    expect(screen.getByText("Model missing")).toBeInTheDocument();
    expect(screen.getByText(/GPU ready/i)).toBeInTheDocument();
    expect(screen.getByText(/models\/apollo\.onnx/)).toBeInTheDocument();

    rerender(
      <SettingsScreen
        settings={baseSettings}
        device={{ configured: "gpu", gpuAvailable: true }}
        model={{
          state: "wrong_hash",
          path: "models/apollo.onnx",
          expectedSha256: "abc123",
          actualSha256: "def456",
        }}
        onSave={onSave}
      />,
    );

    expect(screen.getByText("Hash mismatch")).toBeInTheDocument();
    expect(screen.getByText(/def456/)).toBeInTheDocument();
  });
});
