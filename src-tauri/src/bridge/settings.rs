// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
//! Settings read, write, and validation (ticket 18).

use super::types::{
    CommandError, DeviceSetting, ErrorCode, OutputFolderReason, OutputFolderView, OutputFormatView,
    SettingsPatch, SettingsView, ThemeSetting,
};
use super::{parse_bridge_path, BridgeService};

const SETTING_OUTPUT_FOLDER: &str = "output_folder";
const SETTING_OUTPUT_FORMAT: &str = "output_format";
const SETTING_BITRATE_MP3: &str = "mp3_bitrate";
const SETTING_BITRATE_OGG: &str = "ogg_bitrate";
const SETTING_BITRATE_OPUS: &str = "opus_bitrate";
const SETTING_RESTORE_DEFAULT: &str = "restore_default";
const SETTING_DEVICE: &str = "device";
const SETTING_VOLUME_MATCHING: &str = "volume_matching";
const SETTING_THEME: &str = "theme";

const DEFAULT_MP3_BITRATE: u32 = 320;
const DEFAULT_OGG_BITRATE: u32 = 320;
const DEFAULT_OPUS_BITRATE: u32 = 256;

/// Read a stored bitrate choice. An unset or invalid value falls back to the default and names
/// the setting key in `invalid_keys`.
fn parse_stored_bitrate(
    stored: &Option<String>,
    format: OutputFormatView,
    default: u32,
    key: &str,
    invalid_keys: &mut Vec<String>,
) -> u32 {
    match stored {
        None => default,
        Some(text) => match text.parse::<u32>() {
            Ok(kbps)
                if format
                    .as_core()
                    .allowed_bitrates()
                    .iter()
                    .any(|choice| choice.kbps() == kbps) =>
            {
                kbps
            }
            Ok(_) => {
                invalid_keys.push(key.to_string());
                default
            }
            Err(_) => {
                invalid_keys.push(key.to_string());
                default
            }
        },
    }
}

/// A refusal for a bitrate choice with a clear message the page shows directly.
fn bitrate_refusal(format: OutputFormatView, kbps: u32) -> CommandError {
    let message = format
        .as_core()
        .resolve_bitrate_kbps(Some(kbps))
        .err()
        .unwrap_or_else(|| {
            format!(
                "{kbps} kb/s is not available for {}.",
                format.as_core().label()
            )
        });
    CommandError {
        code: ErrorCode::InvalidSettings,
        message,
        detail: String::new(),
    }
}

/// Parse a bitrate patch value: an integer number of kb/s.
fn parse_bitrate_value(
    value: &serde_json::Value,
    format: OutputFormatView,
    key: &str,
) -> Result<u32, CommandError> {
    let kbps = value
        .as_u64()
        .and_then(|number| u32::try_from(number).ok())
        .ok_or_else(|| {
            CommandError::new(
                ErrorCode::InvalidSettings,
                format!("{key} must be a whole number in kb/s"),
            )
        })?;
    if format
        .as_core()
        .allowed_bitrates()
        .iter()
        .any(|choice| choice.kbps() == kbps)
    {
        Ok(kbps)
    } else {
        Err(bitrate_refusal(format, kbps))
    }
}

fn parse_stored_flag(
    stored: &Option<String>,
    key: &str,
    default: bool,
    invalid_keys: &mut Vec<String>,
) -> bool {
    match stored.as_deref() {
        None => default,
        Some("true") => true,
        Some("false") => false,
        Some(_) => {
            invalid_keys.push(key.to_string());
            default
        }
    }
}

impl BridgeService {
    fn read_settings_raw(&self) -> Result<Vec<Option<String>>, CommandError> {
        let keys = [
            SETTING_OUTPUT_FOLDER,
            SETTING_OUTPUT_FORMAT,
            SETTING_BITRATE_MP3,
            SETTING_BITRATE_OGG,
            SETTING_BITRATE_OPUS,
            SETTING_RESTORE_DEFAULT,
            SETTING_DEVICE,
            SETTING_VOLUME_MATCHING,
            SETTING_THEME,
        ];
        self.store_read_retry(|store| {
            let mut values = Vec::with_capacity(keys.len());
            for key in keys {
                values.push(store.setting(key)?);
            }
            Ok(values)
        })
    }

    /// Read the saved settings with task 19 defaults filled in. A stored
    /// word outside its set falls back to the default for that key and
    /// names the key in `invalid_keys`. One bad key never blocks the app.
    pub fn get_settings(&self) -> Result<SettingsView, CommandError> {
        let values = self.read_settings_raw()?;
        let mut invalid_keys: Vec<String> = Vec::new();
        let output_folder = values[0].clone().filter(|text| !text.is_empty());
        let output_format = match values[1].as_deref() {
            None => OutputFormatView::Flac,
            Some("flac") => OutputFormatView::Flac,
            Some("wav") => OutputFormatView::Wav,
            Some("mp3") => OutputFormatView::Mp3,
            Some("ogg") => OutputFormatView::Ogg,
            Some("opus") => OutputFormatView::Opus,
            Some(_) => {
                invalid_keys.push(SETTING_OUTPUT_FORMAT.to_string());
                OutputFormatView::Flac
            }
        };
        let mp3_bitrate = parse_stored_bitrate(
            &values[2],
            OutputFormatView::Mp3,
            DEFAULT_MP3_BITRATE,
            SETTING_BITRATE_MP3,
            &mut invalid_keys,
        );
        let ogg_bitrate = parse_stored_bitrate(
            &values[3],
            OutputFormatView::Ogg,
            DEFAULT_OGG_BITRATE,
            SETTING_BITRATE_OGG,
            &mut invalid_keys,
        );
        let opus_bitrate = parse_stored_bitrate(
            &values[4],
            OutputFormatView::Opus,
            DEFAULT_OPUS_BITRATE,
            SETTING_BITRATE_OPUS,
            &mut invalid_keys,
        );
        let restore_default =
            parse_stored_flag(&values[5], SETTING_RESTORE_DEFAULT, true, &mut invalid_keys);
        let device = match values[6].as_deref() {
            None => DeviceSetting::Auto,
            Some("cpu") => DeviceSetting::Cpu,
            Some("gpu") => DeviceSetting::Gpu,
            Some("auto") => DeviceSetting::Auto,
            Some(_) => {
                invalid_keys.push(SETTING_DEVICE.to_string());
                DeviceSetting::Auto
            }
        };
        let volume_matching =
            parse_stored_flag(&values[7], SETTING_VOLUME_MATCHING, true, &mut invalid_keys);
        let theme = match values[8].as_deref() {
            None => ThemeSetting::System,
            Some("system") => ThemeSetting::System,
            Some("light") => ThemeSetting::Light,
            Some("dark") => ThemeSetting::Dark,
            Some(_) => {
                invalid_keys.push(SETTING_THEME.to_string());
                ThemeSetting::System
            }
        };
        Ok(SettingsView {
            output_folder,
            output_format,
            mp3_bitrate,
            ogg_bitrate,
            opus_bitrate,
            restore_default,
            device,
            volume_matching,
            theme,
            invalid_keys,
        })
    }

    /// Write settings from the typed patch. Unknown keys captured in
    /// `extra` fail with `invalid_settings` before any write. The typed
    /// fields then go through the same validation as the map form.
    pub fn set_settings_patch(&self, patch: &SettingsPatch) -> Result<SettingsView, CommandError> {
        let mut map = serde_json::Map::new();
        if let Some(value) = &patch.output_folder {
            map.insert(
                SETTING_OUTPUT_FOLDER.to_string(),
                serde_json::Value::String(value.clone()),
            );
        }
        if let Some(value) = &patch.output_format {
            map.insert(
                SETTING_OUTPUT_FORMAT.to_string(),
                serde_json::Value::String(value.as_str().to_string()),
            );
        }
        if let Some(value) = patch.mp3_bitrate {
            map.insert(SETTING_BITRATE_MP3.to_string(), serde_json::json!(value));
        }
        if let Some(value) = patch.ogg_bitrate {
            map.insert(SETTING_BITRATE_OGG.to_string(), serde_json::json!(value));
        }
        if let Some(value) = patch.opus_bitrate {
            map.insert(SETTING_BITRATE_OPUS.to_string(), serde_json::json!(value));
        }
        if let Some(value) = patch.restore_default {
            map.insert(
                SETTING_RESTORE_DEFAULT.to_string(),
                serde_json::Value::Bool(value),
            );
        }
        if let Some(value) = &patch.device {
            map.insert(
                SETTING_DEVICE.to_string(),
                serde_json::Value::String(value.as_str().to_string()),
            );
        }
        if let Some(value) = patch.volume_matching {
            map.insert(
                SETTING_VOLUME_MATCHING.to_string(),
                serde_json::Value::Bool(value),
            );
        }
        if let Some(value) = &patch.theme {
            map.insert(
                SETTING_THEME.to_string(),
                serde_json::Value::String(value.as_str().to_string()),
            );
        }
        for (key, value) in &patch.extra {
            map.insert(key.clone(), value.clone());
        }
        self.set_settings(&map)
    }

    /// Write settings. Every key and value is validated before any write.
    /// An unknown key or a bad value fails with `invalid_settings` and
    /// writes nothing. A non-empty output folder passes the folder
    /// check of ticket 41, or nothing is written. Valid writes commit
    /// per key through the store.
    /// A crash between two keys leaves the earlier keys applied and the
    /// rest at their old values. Keys are independent and defaults fill
    /// gaps, so the settings stay consistent.
    pub fn set_settings(
        &self,
        patch: &serde_json::Map<String, serde_json::Value>,
    ) -> Result<SettingsView, CommandError> {
        let mut writes: Vec<(&'static str, String)> = Vec::new();
        for (key, value) in patch {
            match key.as_str() {
                SETTING_OUTPUT_FOLDER => {
                    let text = value.as_str().ok_or_else(|| {
                        CommandError::new(
                            ErrorCode::InvalidSettings,
                            "output_folder must be a path string",
                        )
                    })?;
                    if !text.is_empty() {
                        let path = parse_bridge_path(text)?;
                        let (view, system_text) = self.folder_check(&path, false);
                        if !view.ok {
                            let reason = view.reason.expect("a failed check carries its reason");
                            return Err(CommandError::folder_refusal(
                                reason.error_code(),
                                view.message,
                                &system_text,
                            ));
                        }
                    }
                    writes.push((SETTING_OUTPUT_FOLDER, text.to_string()));
                }
                SETTING_OUTPUT_FORMAT => {
                    let word = value.as_str().ok_or_else(|| {
                        CommandError::new(
                            ErrorCode::InvalidSettings,
                            "output_format must be flac, wav, mp3, ogg, or opus",
                        )
                    })?;
                    if !matches!(word, "flac" | "wav" | "mp3" | "ogg" | "opus") {
                        return Err(CommandError::new(
                            ErrorCode::InvalidSettings,
                            format!("output_format `{word}` is not flac, wav, mp3, ogg, or opus"),
                        ));
                    }
                    writes.push((SETTING_OUTPUT_FORMAT, word.to_string()));
                }
                SETTING_BITRATE_MP3 => {
                    let kbps =
                        parse_bitrate_value(value, OutputFormatView::Mp3, SETTING_BITRATE_MP3)?;
                    writes.push((SETTING_BITRATE_MP3, kbps.to_string()));
                }
                SETTING_BITRATE_OGG => {
                    let kbps =
                        parse_bitrate_value(value, OutputFormatView::Ogg, SETTING_BITRATE_OGG)?;
                    writes.push((SETTING_BITRATE_OGG, kbps.to_string()));
                }
                SETTING_BITRATE_OPUS => {
                    let kbps =
                        parse_bitrate_value(value, OutputFormatView::Opus, SETTING_BITRATE_OPUS)?;
                    writes.push((SETTING_BITRATE_OPUS, kbps.to_string()));
                }
                SETTING_RESTORE_DEFAULT => {
                    let flag = value.as_bool().ok_or_else(|| {
                        CommandError::new(
                            ErrorCode::InvalidSettings,
                            "restore_default must be true or false",
                        )
                    })?;
                    writes.push((SETTING_RESTORE_DEFAULT, flag.to_string()));
                }
                SETTING_DEVICE => {
                    let word = value.as_str().ok_or_else(|| {
                        CommandError::new(
                            ErrorCode::InvalidSettings,
                            "device must be auto, cpu, or gpu",
                        )
                    })?;
                    if !matches!(word, "auto" | "cpu" | "gpu") {
                        return Err(CommandError::new(
                            ErrorCode::InvalidSettings,
                            format!("device `{word}` is not auto, cpu, or gpu"),
                        ));
                    }
                    writes.push((SETTING_DEVICE, word.to_string()));
                }
                SETTING_VOLUME_MATCHING => {
                    let flag = value.as_bool().ok_or_else(|| {
                        CommandError::new(
                            ErrorCode::InvalidSettings,
                            "volume_matching must be true or false",
                        )
                    })?;
                    writes.push((SETTING_VOLUME_MATCHING, flag.to_string()));
                }
                SETTING_THEME => {
                    let word = value.as_str().ok_or_else(|| {
                        CommandError::new(
                            ErrorCode::InvalidSettings,
                            "theme must be system, light, or dark",
                        )
                    })?;
                    if !matches!(word, "system" | "light" | "dark") {
                        return Err(CommandError::new(
                            ErrorCode::InvalidSettings,
                            format!("theme `{word}` is not system, light, or dark"),
                        ));
                    }
                    writes.push((SETTING_THEME, word.to_string()));
                }
                other => {
                    return Err(CommandError::new(
                        ErrorCode::InvalidSettings,
                        format!("unknown setting `{other}`"),
                    ));
                }
            }
        }
        for (key, value) in writes {
            self.store_retry(|store| store.set_setting(key, &value))?;
        }
        self.get_settings()
    }

    /// Check one output folder text. The folder text round-trips unchanged.
    /// A folder problem is a typed answer in the view. Only a bad path
    /// text fails here. Ticket 41.
    pub fn validate_output_folder(&self, text: &str) -> Result<OutputFolderView, CommandError> {
        let path = parse_bridge_path(text)?;
        let mut view = self.folder_check(&path, false).0;
        view.path = text.to_string();
        Ok(view)
    }

    /// Check the stored output folder again, with no save. Null means
    /// no folder is stored. The page reads this at launch and on the
    /// Restore and Settings screens. Ticket 41.
    pub fn output_folder_status(&self) -> Result<Option<OutputFolderView>, CommandError> {
        let settings = self.get_settings()?;
        let Some(text) = settings.output_folder else {
            return Ok(None);
        };
        match parse_bridge_path(&text) {
            Ok(path) => {
                let mut view = self.folder_check(&path, false).0;
                view.path = text;
                Ok(Some(view))
            }
            Err(_) => Ok(Some(OutputFolderView {
                path: text.clone(),
                ok: false,
                reason: Some(OutputFolderReason::Missing),
                message: format!(
                    "The saved output folder {text} is not a valid folder path. Pick a new output folder in Settings."
                ),
            })),
        }
    }
}
