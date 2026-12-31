// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
//! Integrated EBU R128 loudness of one buffer, and the gain match for a pair (SRS section 10.4).

use std::sync::atomic::{AtomicBool, Ordering};

use ebur128::{EbuR128, Mode};

use crate::decode::AudioBuffer;

/// The shortest buffer that can hold one 400 ms gating block at 44.1 kHz.
///
/// EBU R128 builds the integrated value from 400 ms blocks. A shorter buffer holds no
/// complete block, so it has no loudness.
pub(crate) const MIN_LOUDNESS_FRAMES: usize = 44_100 * 2 / 5;

/// How many frames one measurement step feeds to the analyser.
const FEED_FRAMES: usize = 44_100;

/// The gain match for a pair of versions.
///
/// `offset_db` is the negative offset on the louder version. It is zero when either version
/// has no loudness, and it is also zero when both versions measure the same. The gains are
/// linear multipliers for playback only. Nothing here changes a file.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LoudnessMatch {
    /// The multiplier for version A.
    pub gain_a: f64,
    /// The multiplier for version B.
    pub gain_b: f64,
    /// The offset in decibels on the louder version. Zero means no offset.
    pub offset_db: f64,
}

/// The integrated loudness of `buffer` in LUFS, or `None` when it has none.
///
/// Silence and buffers shorter than one gating block have no loudness. The result is never
/// NaN and never infinite: a non-finite measurement reads as `None`.
pub fn integrated_loudness(buffer: &AudioBuffer) -> Option<f64> {
    integrated_loudness_with_cancel(buffer, &AtomicBool::new(false))
        .ok()
        .flatten()
}

/// The integrated loudness of `buffer`, unless `cancel` is set between feed steps.
///
/// A set flag returns `Err(())`. The caller names the stage in its own error.
pub(crate) fn integrated_loudness_with_cancel(
    buffer: &AudioBuffer,
    cancel: &AtomicBool,
) -> Result<Option<f64>, ()> {
    if cancel.load(Ordering::Relaxed) {
        return Err(());
    }
    if buffer.frames() < MIN_LOUDNESS_FRAMES || buffer.channel_count() == 0 {
        return Ok(None);
    }
    let channels = u32::try_from(buffer.channel_count()).map_err(|_| ())?;
    let mut analyser =
        EbuR128::new(channels, buffer.sample_rate(), Mode::I | Mode::HISTOGRAM).map_err(|_| ())?;
    let planes: Vec<&[f32]> = buffer.channels().iter().map(Vec::as_slice).collect();
    // Feed one second at a time so a cancel lands between steps. The planes have one length.
    let mut start = 0usize;
    while start < buffer.frames() {
        if cancel.load(Ordering::Relaxed) {
            return Err(());
        }
        let end = (start + FEED_FRAMES).min(buffer.frames());
        let slice: Vec<&[f32]> = planes.iter().map(|plane| &plane[start..end]).collect();
        analyser.add_frames_planar_f32(&slice).map_err(|_| ())?;
        start = end;
    }
    match analyser.loudness_global() {
        Ok(value) if value.is_finite() => Ok(Some(value)),
        _ => Ok(None),
    }
}

/// The gain match for one measured pair.
///
/// The louder version gets the negative offset. The quieter version keeps unity gain. When
/// either version has no loudness, both keep unity gain and the offset is zero.
pub fn loudness_match(a_db: Option<f64>, b_db: Option<f64>) -> LoudnessMatch {
    let unity = LoudnessMatch {
        gain_a: 1.0,
        gain_b: 1.0,
        offset_db: 0.0,
    };
    let (Some(a), Some(b)) = (a_db, b_db) else {
        return unity;
    };
    if !a.is_finite() || !b.is_finite() {
        return unity;
    }
    let diff = (a - b).abs();
    if diff == 0.0 {
        return unity;
    }
    let offset_db = -diff;
    let louder_gain = 10f64.powf(offset_db / 20.0);
    if a > b {
        LoudnessMatch {
            gain_a: louder_gain,
            gain_b: 1.0,
            offset_db,
        }
    } else {
        LoudnessMatch {
            gain_a: 1.0,
            gain_b: louder_gain,
            offset_db,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::TARGET_SAMPLE_RATE;

    fn tone(amplitude: f32, frames: usize) -> AudioBuffer {
        let signal: Vec<f32> = (0..frames)
            .map(|n| amplitude * (2.0 * std::f64::consts::PI * 440.0 * n as f64 / 44_100.0) as f32)
            .collect();
        AudioBuffer::new(TARGET_SAMPLE_RATE, vec![signal.clone(), signal])
    }

    #[test]
    fn a_two_to_one_pair_offsets_the_louder_by_about_six_decibels() {
        let matched = loudness_match(
            integrated_loudness(&tone(0.5, 44_100 * 3)),
            integrated_loudness(&tone(0.25, 44_100 * 3)),
        );
        assert!(
            (matched.offset_db + 6.02).abs() < 0.15,
            "{}",
            matched.offset_db
        );
        assert!((matched.gain_a - 0.5).abs() < 0.02);
        assert_eq!(matched.gain_b, 1.0);
    }

    #[test]
    fn a_set_cancel_flag_wins_over_the_short_file_return() {
        let short = tone(0.5, 100);
        assert_eq!(
            integrated_loudness_with_cancel(&short, &AtomicBool::new(true)),
            Err(())
        );
        assert_eq!(
            integrated_loudness_with_cancel(&short, &AtomicBool::new(false)),
            Ok(None)
        );
    }

    #[test]
    fn equal_loudness_is_no_offset() {
        let value = integrated_loudness(&tone(0.4, 44_100 * 2));
        assert_eq!(loudness_match(value, value).offset_db, 0.0);
    }
}
