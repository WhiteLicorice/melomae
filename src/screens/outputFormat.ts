import type {
  OutputFormatView,
  SettingsPatch,
  SettingsView,
} from "../bindings";

export type LossyFormat = "mp3" | "ogg" | "opus";
export type BitrateSettingKey = "mp3Bitrate" | "oggBitrate" | "opusBitrate";

export const FORMAT_LABEL: Record<OutputFormatView, string> = {
  flac: "FLAC",
  mp3: "MP3",
  ogg: "Ogg",
  opus: "Opus",
  wav: "WAV",
};

export const FORMAT_DETAILS: Record<OutputFormatView, string> = {
  flac: "24-bit, 44.1 kHz",
  wav: "32-bit float, 44.1 kHz",
  mp3: "44.1 kHz",
  ogg: "44.1 kHz",
  opus: "Ogg, 48 kHz",
};

export const BITRATE_CHOICES: Record<LossyFormat, readonly number[]> = {
  mp3: [128, 192, 256, 320],
  ogg: [128, 192, 256, 320, 500],
  opus: [128, 192, 256, 320],
};

export function isLossyFormat(
  format: OutputFormatView | null | undefined,
): format is LossyFormat {
  return format === "mp3" || format === "ogg" || format === "opus";
}

export function bitrateSettingKey(format: LossyFormat): BitrateSettingKey {
  switch (format) {
    case "mp3":
      return "mp3Bitrate";
    case "ogg":
      return "oggBitrate";
    case "opus":
      return "opusBitrate";
  }
}

export function bitrateForFormat(
  settings: Pick<SettingsView, "mp3Bitrate" | "oggBitrate" | "opusBitrate">,
  format: OutputFormatView,
): number | null {
  if (!isLossyFormat(format)) {
    return null;
  }
  return settings[bitrateSettingKey(format)];
}

export function bitratePatch(
  format: LossyFormat,
  kbps: number,
): SettingsPatch {
  return { [bitrateSettingKey(format)]: kbps };
}

export function formatWithBitrate(
  format: OutputFormatView | string | null | undefined,
  bitrateKbps: number | null | undefined,
): string | null {
  if (!format) {
    return null;
  }
  const label = FORMAT_LABEL[format as OutputFormatView];
  if (!label) {
    return null;
  }
  if (isLossyFormat(format as OutputFormatView)) {
    const clean =
      typeof bitrateKbps === "number" &&
      Number.isFinite(bitrateKbps) &&
      bitrateKbps > 0
        ? String(Math.round(bitrateKbps))
        : null;
    return clean !== null ? `${label} ${clean}` : label;
  }
  return label;
}
