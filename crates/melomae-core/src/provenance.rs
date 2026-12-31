// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
//! The provenance field that records how each output was made (SRS §8.5 to §8.7).
//!
//! [`Provenance::value`] builds the one-line value. [`stamp`] adds it to the tag set that the
//! encoder writes into the output, after every earlier value and without a change to any other
//! field. [`parse`] reads a value back into its six keys.

use std::time::{SystemTime, UNIX_EPOCH};

use crate::encode::OutputFormat;
use crate::inference::{Device, RestoreSettings};
use crate::tag_copy::TagSet;

/// The field name: the Vorbis comment key in FLAC and Opus, and the `TXXX` description in WAV.
pub const FIELD: &str = "MELOMAE_PROVENANCE";

/// The keys of a value, in the order SRS §8.6 lists them.
pub const KEYS: [&str; 6] = ["melomae", "model", "sha256", "device", "chunk", "date"];

/// The SHA-256 of the pinned Apollo checkpoint, `JusperLee/Apollo` `pytorch_model.bin` (stack §C).
/// `tools/export` verifies this hash before it builds `apollo.onnx`.
pub const CHECKPOINT_SHA256: &str =
    "99d9af7f1ff20e63c393035513a655392818d66b4d7fc23d658175c1f15e8d76";

/// The word for a key that has no value because no model ran.
const NONE: &str = "none";

/// How one output was made.
#[derive(Debug, Clone, PartialEq)]
pub struct Provenance {
    /// The restore that ran, or `None` when restore was off (SRS §6.7).
    pub restore: Option<Restore>,
    /// When the output was made.
    pub date: SystemTime,
}

/// The restore that made an output.
#[derive(Debug, Clone, PartialEq)]
pub struct Restore {
    /// The device that ran the restore, after any fallback (SRS §6.3).
    pub device: Device,
    /// The chunk settings the restore ran with.
    pub settings: RestoreSettings,
}

impl Provenance {
    /// The value: one line of space-separated `key=value` pairs, with the keys of [`KEYS`].
    ///
    /// With restore off, `model`, `sha256`, `device`, and `chunk` are `none`. A restore with no
    /// chunking writes `none` as its chunk seconds, as in `none/1/0`.
    pub fn value(&self) -> String {
        let (model, sha256, device, chunk) = match &self.restore {
            Some(restore) => (
                "apollo",
                CHECKPOINT_SHA256,
                restore.device.label(),
                chunk_value(&restore.settings),
            ),
            None => (NONE, NONE, NONE, NONE.to_string()),
        };
        format!(
            "melomae={} model={model} sha256={sha256} device={device} chunk={chunk} date={}",
            crate::VERSION,
            utc_iso8601(self.date)
        )
    }
}

/// Add `value` to the provenance field of `tags` for an output in `format`, after every
/// earlier value (SRS §8.7).
///
/// `format` decides how the field name matches. A WAV output holds the value under the exact
/// name [`FIELD`], so a field whose name differs only in case keeps its values apart from the
/// new one. A FLAC or Opus output joins every case variant of the field into one field,
/// because Vorbis comment keys ignore case. Values under one name keep their order. The
/// names follow in the order in which they first appear. The new value comes last.
///
/// No other field changes. The encoder writes the tag set into the output.
pub fn stamp(tags: &mut TagSet, value: &str, format: OutputFormat) {
    tags.push_custom_value(FIELD, value, format);
}

/// Read a value back into its `(key, value)` pairs, in order.
///
/// The value must hold exactly the keys of [`KEYS`], in that order, each as `key=value`.
pub fn parse(value: &str) -> Result<Vec<(String, String)>, String> {
    let mut pairs = Vec::new();
    for token in value.split(' ') {
        let (key, field) = token
            .split_once('=')
            .ok_or_else(|| format!("`{token}` is not a key=value pair"))?;
        pairs.push((key.to_string(), field.to_string()));
    }
    let keys: Vec<&str> = pairs.iter().map(|(key, _)| key.as_str()).collect();
    if keys != KEYS {
        return Err(format!("the keys are {keys:?}, not {KEYS:?}"));
    }
    Ok(pairs)
}

/// The chunk, overlap, and pad seconds, as `20/1/1`.
fn chunk_value(settings: &RestoreSettings) -> String {
    let chunk = settings
        .chunk_seconds
        .map_or_else(|| NONE.to_string(), |seconds| seconds.to_string());
    format!(
        "{chunk}/{}/{}",
        settings.overlap_seconds, settings.chunk_pad_seconds
    )
}

/// A time as UTC ISO 8601 to the second, as `2026-12-11T14:40:00Z`.
///
/// A time before the Unix epoch is written as the epoch. A system clock does not report one.
pub(crate) fn utc_iso8601(time: SystemTime) -> String {
    let seconds = time
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or_default();
    let (year, month, day) = civil_from_days((seconds / 86_400) as i64);
    let second_of_day = seconds % 86_400;
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        second_of_day / 3_600,
        second_of_day % 3_600 / 60,
        second_of_day % 60
    )
}

/// The proleptic Gregorian date of a day count since 1970-01-01.
///
/// This is Howard Hinnant's `civil_from_days` algorithm
/// (<https://howardhinnant.github.io/date_algorithms.html#civil_from_days>).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month as u32, day as u32)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn at(seconds: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(seconds)
    }

    #[test]
    fn the_date_is_utc_iso_8601_across_leap_days_and_year_ends() {
        assert_eq!(utc_iso8601(at(0)), "1970-01-01T00:00:00Z");
        assert_eq!(utc_iso8601(at(951_782_400)), "2000-02-29T00:00:00Z");
        assert_eq!(utc_iso8601(at(951_868_799)), "2000-02-29T23:59:59Z");
        assert_eq!(utc_iso8601(at(1_798_761_599)), "2026-12-31T23:59:59Z");
        assert_eq!(utc_iso8601(at(1_798_761_600)), "2027-01-01T00:00:00Z");
        assert_eq!(utc_iso8601(at(4_107_542_400)), "2100-03-01T00:00:00Z");
    }

    #[test]
    fn restore_off_writes_model_none_and_parses() {
        let value = Provenance {
            restore: None,
            date: at(1_797_000_000),
        }
        .value();
        assert_eq!(
            value,
            format!(
                "melomae={} model=none sha256=none device=none chunk=none \
                 date=2026-12-11T14:40:00Z",
                crate::VERSION
            )
        );
        assert!(parse(&value).is_ok(), "{value}");
    }

    #[test]
    fn fractional_and_unchunked_settings_keep_their_seconds() {
        let settings = RestoreSettings {
            chunk_seconds: Some(7.5),
            overlap_seconds: 1.0,
            chunk_pad_seconds: 0.5,
        };
        assert_eq!(chunk_value(&settings), "7.5/1/0.5");
        assert_eq!(chunk_value(&RestoreSettings::default()), "none/1/0");
    }

    #[test]
    fn parse_rejects_a_missing_key_and_a_bare_word() {
        assert!(parse("melomae=1 model=apollo").is_err());
        assert!(parse("melomae=1 model sha256=x device=cpu chunk=1/1/1 date=x").is_err());
    }
}
