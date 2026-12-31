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
import { SettingsForm } from "./SettingsScreen";

const mockOpenDialog = vi.hoisted(() => vi.fn());

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: (...args: unknown[]) => mockOpenDialog(...args),
}));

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

    // Save folder is secondary and disabled when nothing changed.
    const saveBtn = screen.getByRole("button", { name: "Save folder" });
    expect(saveBtn).toHaveClass("btn");
    expect(saveBtn).not.toHaveClass("btn-primary");
    expect(saveBtn).toBeDisabled();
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
    expect(screen.getByText("Ogg, 48 kHz, 256 kb/s")).toBeInTheDocument();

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
    expect(saveBtn).toBeDisabled();

    // Edit then press Escape to restore old value without saving.
    fireEvent.change(input, { target: { value: "D:\\Music\\Temp" } });
    expect(saveBtn).toBeEnabled();
    fireEvent.keyDown(input, { key: "Escape" });
    expect(input).toHaveValue("D:\\Music\\Initial");
    expect(saveBtn).toBeDisabled();
    expect(onSave).not.toHaveBeenCalled();

    // Edit then press Enter to save.
    fireEvent.change(input, { target: { value: "D:\\Music\\Restored" } });
    expect(saveBtn).toBeEnabled();
    fireEvent.submit(input.closest("form")!);
    await waitFor(() => {
      expect(onSave).toHaveBeenCalledWith({
        outputFolder: "D:\\Music\\Restored",
      });
    });
    expect(saveBtn).toBeDisabled();

    // Clear with whitespace and click Save folder.
    fireEvent.change(input, { target: { value: "   " } });
    expect(saveBtn).toBeEnabled();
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
    const cuda = { consent: "not_asked" as const, agreements: [], otherComponents: [], installed: false, libDir: null };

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
    expect(screen.getByRole("button", { name: "Save folder" })).toBeDisabled();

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
    expect(await screen.findByText("Saved")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Save folder" })).toBeDisabled();
  });

  it("ignores a second click on Browse while the dialog is open (R58 F3)", async () => {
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

  it("does not mark the folder input aria-invalid on Browse dialog error and keeps newer typed text (R58 F4)", async () => {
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

    const { rerender } = render(
      <SettingsForm
        settings={baseSettings}
        device={baseDevice}
        model={baseModel}
        cuda={{ consent: "not_asked", agreements: [], otherComponents: [], installed: false, libDir: null }}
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
        cuda={{ consent: "declined", agreements: [], otherComponents: [], installed: false, libDir: null }}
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
        cuda={{ consent: "accepted", agreements: [], otherComponents: [], installed: true, libDir: "C:\\cuda" }}
        onSave={onSave}
        onOpenNvidiaSetup={onOpenNvidiaSetup}
        onOpenAbout={onOpenAbout}
      />,
    );
    expect(screen.getByText("Installed")).toBeInTheDocument();
  });

  it("restores the saved output folder value and shows an inline field error with aria-invalid and focus (F1, F7)", async () => {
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

  it("keeps newer folder text typed while an earlier folder save is still running (F6)", async () => {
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

  it("does not mark the field invalid or steal focus when an earlier failed folder save resolves after newer typing (R36 F6)", async () => {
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

  it("uses aria-disabled instead of disabled while saving so focused controls keep focus (F8)", async () => {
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
    const volumeSwitch = screen.getByRole("switch", {
      name: "Equal loudness when comparing",
    });

    opusRadio.focus();
    fireEvent.click(opusRadio);

    expect(opusRadio).not.toBeDisabled();
    expect(opusRadio).toHaveAttribute("aria-disabled", "true");
    expect(volumeSwitch).not.toBeDisabled();
    expect(volumeSwitch).toHaveAttribute("aria-disabled", "true");

    // Guard blocks a second save while the first is in flight.
    fireEvent.click(volumeSwitch);
    expect(onSave).toHaveBeenCalledTimes(1);

    resolveSave({ ...baseSettings, outputFormat: "opus" });
    expect(await screen.findByText("Saved")).toBeInTheDocument();
    expect(opusRadio).not.toHaveAttribute("aria-disabled", "true");
    expect(volumeSwitch).not.toHaveAttribute("aria-disabled", "true");
  });

  it("syncs with updated settings props without overwriting a dirty folder draft (F2)", () => {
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
});
