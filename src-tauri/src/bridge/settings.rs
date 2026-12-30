//! Settings read, write, and validation (ticket 18).

use super::types::{CommandError, ErrorCode, OutputFolderView, SettingsView};
use super::{check_output_folder, parse_bridge_path, BridgeService};

const SETTING_OUTPUT_FOLDER: &str = "output_folder";
const SETTING_OUTPUT_FORMAT: &str = "output_format";
const SETTING_RESTORE_DEFAULT: &str = "restore_default";
const SETTING_DEVICE: &str = "device";
const SETTING_VOLUME_MATCHING: &str = "volume_matching";

impl BridgeService {
    fn read_settings_raw(&self) -> Result<Vec<Option<String>>, CommandError> {
        let keys = [
            SETTING_OUTPUT_FOLDER,
            SETTING_OUTPUT_FORMAT,
            SETTING_RESTORE_DEFAULT,
            SETTING_DEVICE,
            SETTING_VOLUME_MATCHING,
        ];
        self.store_retry(|store| {
            let mut values = Vec::with_capacity(keys.len());
            for key in keys {
                values.push(store.setting(key)?);
            }
            Ok(values)
        })
    }

    /// Read the saved settings with task 19 defaults filled in.
    pub fn get_settings(&self) -> Result<SettingsView, CommandError> {
        let values = self.read_settings_raw()?;
        let stored =
            |index: usize| -> Result<Option<String>, CommandError> { Ok(values[index].clone()) };
        let output_folder = stored(0)?.filter(|text| !text.is_empty());
        let output_format = match stored(1)?.as_deref() {
            None => "flac".to_string(),
            Some(word @ ("flac" | "wav" | "opus")) => word.to_string(),
            Some(other) => {
                return Err(CommandError::new(
                    ErrorCode::InvalidSettings,
                    format!("stored output_format is `{other}`, not flac, wav, or opus"),
                ));
            }
        };
        let flag = |index: usize, key: &str, default: bool| -> Result<bool, CommandError> {
            match stored(index)?.as_deref() {
                None => Ok(default),
                Some("true") => Ok(true),
                Some("false") => Ok(false),
                Some(other) => Err(CommandError::new(
                    ErrorCode::InvalidSettings,
                    format!("stored {key} is `{other}`, not true or false"),
                )),
            }
        };
        let device = match stored(3)?.as_deref() {
            None => "auto".to_string(),
            Some(word @ ("auto" | "cpu" | "gpu")) => word.to_string(),
            Some(other) => {
                return Err(CommandError::new(
                    ErrorCode::InvalidSettings,
                    format!("stored device is `{other}`, not auto, cpu, or gpu"),
                ));
            }
        };
        Ok(SettingsView {
            output_folder,
            output_format,
            restore_default: flag(2, SETTING_RESTORE_DEFAULT, true)?,
            device,
            volume_matching: flag(4, SETTING_VOLUME_MATCHING, true)?,
            invalid_keys: Vec::new(),
        })
    }

    /// Write settings. Every key and value is validated before any write.
    /// An unknown key or a bad value fails with `invalid_settings` and
    /// writes nothing.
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
                        parse_bridge_path(text)?;
                    }
                    writes.push((SETTING_OUTPUT_FOLDER, text.to_string()));
                }
                SETTING_OUTPUT_FORMAT => {
                    let word = value.as_str().ok_or_else(|| {
                        CommandError::new(
                            ErrorCode::InvalidSettings,
                            "output_format must be flac, wav, or opus",
                        )
                    })?;
                    if !matches!(word, "flac" | "wav" | "opus") {
                        return Err(CommandError::new(
                            ErrorCode::InvalidSettings,
                            format!("output_format `{word}` is not flac, wav, or opus"),
                        ));
                    }
                    writes.push((SETTING_OUTPUT_FORMAT, word.to_string()));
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
    pub fn validate_output_folder(&self, text: &str) -> Result<OutputFolderView, CommandError> {
        let path = parse_bridge_path(text)?;
        let mut view = check_output_folder(&path)?;
        view.path = text.to_string();
        Ok(view)
    }
}
