// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
//! Build the spectrogram grid of the compare player.
//!
//! The grid has a fixed size: [`COLUMNS`] time slices over the whole song and [`ROWS`]
//! linear frequency bands from 0 to [`MAX_HZ`]. A byte holds the level of one cell from
//! -100 dBFS (byte 0) to 0 dBFS (byte 255), straight in decibels between them.
//!
//! Each column covers its whole time slice. The slice gets one or more Hann-windowed
//! frames, and the power spectra of all frames and channels are averaged. Each row takes
//! the mean power of the FFT bins in its band. A 0 dBFS sine reads 0 dB in its row.

use realfft::num_complex::Complex;
use realfft::RealFftPlanner;

use crate::decode::AudioBuffer;

/// The number of time slices in the grid.
pub const COLUMNS: usize = 600;

/// The number of frequency bands in the grid.
pub const ROWS: usize = 160;

/// The top of the frequency axis in Hertz.
pub const MAX_HZ: u32 = 22_050;

/// The floor of the byte scale in decibels relative to full scale.
const FLOOR_DB: f64 = -100.0;

/// The frame length at the reference rate. [`window_for_rate`] scales it to other rates.
const WINDOW: usize = 4096;

/// The rate the frame length is stated at.
const REFERENCE_RATE_HZ: f64 = 44_100.0;

/// The shortest frame length.
const MIN_WINDOW: usize = 64;

/// The longest frame length.
const MAX_WINDOW: usize = 32_768;

/// One spectrogram grid in the layout of the compare contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpectrogramGrid {
    /// The number of time slices.
    pub columns: usize,
    /// The number of frequency bands.
    pub rows: usize,
    /// The top of the frequency axis in Hertz.
    pub max_hz: u32,
    /// `columns * rows` bytes, column by column, lowest band first.
    pub bytes: Vec<u8>,
}

/// Build the grid of one decoded buffer.
pub fn spectrogram_grid(audio: &AudioBuffer) -> SpectrogramGrid {
    spectrogram_grid_planes(audio.sample_rate(), audio.channels(), audio.frames())
}

/// Build the grid from planar channels at one sample rate, without copying the audio.
///
/// `total_frames` is the shared timeline length: the longer of the two files in a
/// compare pair. Every column maps time over that length. Samples past the end of a
/// shorter file read as zero, so time past its end stays empty.
pub fn spectrogram_grid_planes(
    sample_rate: u32,
    channels: &[Vec<f32>],
    total_frames: usize,
) -> SpectrogramGrid {
    spectrogram_grid_planes_while(sample_rate, channels, total_frames, || true)
        .expect("an always-running grid completes")
}

/// Build the grid from planar channels, calling `keep_going` before each column.
///
/// Returns `None` as soon as `keep_going` returns false, so a caller can let go of the
/// audio buffers between columns.
pub fn spectrogram_grid_planes_while(
    sample_rate: u32,
    channels: &[Vec<f32>],
    total_frames: usize,
    mut keep_going: impl FnMut() -> bool,
) -> Option<SpectrogramGrid> {
    let mut bytes = vec![0u8; COLUMNS * ROWS];
    if sample_rate == 0 || channels.is_empty() {
        return Some(empty_grid());
    }
    let frames = channels[0].len();
    if frames == 0 {
        return Some(empty_grid());
    }
    let total_frames = total_frames.max(frames);

    let window = window_for_rate(sample_rate);
    let bins = window / 2 + 1;
    let mut hann = vec![0f32; window];
    let mut sum_w2 = 0f64;
    for (index, value) in hann.iter_mut().enumerate() {
        let phase = std::f64::consts::PI * index as f64 / window as f64;
        let weight = phase.sin().powi(2);
        *value = weight as f32;
        let weight_f64 = f64::from(*value);
        sum_w2 += weight_f64 * weight_f64;
    }
    let scale = 1.0 / (window as f64 * sum_w2);

    let mut bin_row = vec![None; bins];
    let mut weights = vec![2f64; bins];
    weights[0] = 1.0;
    weights[bins - 1] = 1.0;
    let mut band_bins = vec![0usize; ROWS];
    for (bin, slot) in bin_row.iter_mut().enumerate() {
        let numerator = bin as u128 * u128::from(sample_rate) * ROWS as u128;
        let denominator = window as u128 * u128::from(MAX_HZ);
        let in_band = (bin as u64) * u64::from(sample_rate) < u64::from(MAX_HZ) * window as u64;
        if in_band {
            let row = (numerator / denominator) as usize;
            if row < ROWS {
                *slot = Some(row);
                band_bins[row] += 1;
            }
        }
    }

    let mut planner = RealFftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(window);
    let mut input = vec![0f32; window];
    let mut spectrum = vec![Complex::default(); bins];
    let mut accum = vec![0f64; bins];
    let mut band_sum = vec![0f64; ROWS];
    let mut starts = Vec::new();

    for column in 0..COLUMNS {
        if !keep_going() {
            return None;
        }
        let slice_start = (column as u128 * total_frames as u128 / COLUMNS as u128) as usize;
        let slice_end = ((column + 1) as u128 * total_frames as u128 / COLUMNS as u128) as usize;
        let slice_len = slice_end.saturating_sub(slice_start);
        if slice_len == 0 || slice_start >= frames {
            continue;
        }
        window_starts(slice_start, slice_len, total_frames, window, &mut starts);
        accum.fill(0.0);
        let mut turns = 0usize;
        for &start in &starts {
            let start = start as i64;
            for channel in channels {
                for (offset, slot) in input.iter_mut().enumerate() {
                    let index = start + offset as i64;
                    let value = if index >= frames as i64 {
                        0.0
                    } else {
                        channel[mirror_index(index, frames)]
                    };
                    *slot = value * hann[offset];
                }
                fft.process(&mut input, &mut spectrum)
                    .expect("the real FFT of a fixed-size window cannot fail");
                for (bin, value) in accum.iter_mut().zip(&spectrum) {
                    let re = f64::from(value.re);
                    let im = f64::from(value.im);
                    *bin += (re * re + im * im) * scale;
                }
                turns += 1;
            }
        }
        if turns == 0 {
            continue;
        }
        let inv_turns = 1.0 / turns as f64;
        band_sum.fill(0.0);
        for (bin, row) in bin_row.iter().enumerate() {
            if let Some(row) = row {
                band_sum[*row] += accum[bin] * weights[bin] * inv_turns;
            }
        }
        for row in 0..ROWS {
            let count = band_bins[row];
            if count == 0 {
                continue;
            }
            let mean_power = band_sum[row] / count as f64;
            if mean_power <= 0.0 {
                continue;
            }
            // A 0 dBFS sine holds power 0.5 across its band, so its mean power
            // in one bin of a band with `count` bins is 0.5 / count.
            let reference = 0.5 / count as f64;
            let db = 10.0 * (mean_power / reference).log10();
            bytes[column * ROWS + row] = db_to_byte(db);
        }
    }
    Some(SpectrogramGrid {
        columns: COLUMNS,
        rows: ROWS,
        max_hz: MAX_HZ,
        bytes,
    })
}

/// A grid of the contract size with every cell at byte 0.
fn empty_grid() -> SpectrogramGrid {
    SpectrogramGrid {
        columns: COLUMNS,
        rows: ROWS,
        max_hz: MAX_HZ,
        bytes: vec![0u8; COLUMNS * ROWS],
    }
}

/// Map one sample index past the song edge back into the song.
///
/// The samples mirror about each song edge, so an edge window holds a full frame with no
/// step at the boundary. A short song repeats its mirrored pattern.
fn mirror_index(index: i64, frames: usize) -> usize {
    if frames <= 1 {
        return 0;
    }
    let period = 2 * frames as i64;
    let folded = index.rem_euclid(period);
    if folded < frames as i64 {
        folded as usize
    } else {
        (period - 1 - folded) as usize
    }
}

/// The window start positions, in samples relative to the song start, for one slice.
///
/// A slice that fits one window gets a window centered on the slice, clamped inside the
/// shared timeline so the frame stays full. A longer slice gets enough evenly spaced
/// windows to cover the whole slice with no gap. Samples past a shorter file's end read
/// as zero in the caller.
fn window_starts(
    slice_start: usize,
    slice_len: usize,
    timeline_frames: usize,
    window: usize,
    out: &mut Vec<isize>,
) {
    out.clear();
    if slice_len <= window {
        let center = slice_start + slice_len / 2;
        let raw = center as i64 - (window / 2) as i64;
        let start = if timeline_frames >= window {
            let max_start = (timeline_frames - window) as i64;
            raw.clamp(0, max_start)
        } else {
            raw
        };
        out.push(start as isize);
        return;
    }
    let span = slice_len - window;
    let hop = (window / 2).max(1);
    let intervals = span.div_ceil(hop).max(1);
    for index in 0..=intervals {
        let offset = if index == intervals {
            span
        } else {
            (span as u128 * index as u128 / intervals as u128) as usize
        };
        out.push((slice_start + offset) as isize);
    }
}

/// Map one decibel value to its byte on the fixed -100 to 0 dBFS scale.
fn db_to_byte(db: f64) -> u8 {
    if db.is_nan() {
        return 0;
    }
    let scaled = (db - FLOOR_DB) / -FLOOR_DB * 255.0;
    scaled.round().clamp(0.0, 255.0) as u8
}

/// The frame length for `rate`, in samples.
fn window_for_rate(rate: u32) -> usize {
    let ideal = f64::from(rate) * WINDOW as f64 / REFERENCE_RATE_HZ;
    if ideal < 1.0 {
        return MIN_WINDOW;
    }
    let exponent = ideal.log2().round();
    let window = 1usize << (exponent as u32);
    window.clamp(MIN_WINDOW, MAX_WINDOW)
}

#[cfg(test)]
mod tests {
    use super::*;
    use realfft::num_complex::Complex;
    use realfft::RealFftPlanner;
    use std::f64::consts::PI;

    fn sine(rate: u32, frames: usize, hz: f64, amplitude: f32) -> Vec<f32> {
        (0..frames)
            .map(|index| (2.0 * PI * hz * index as f64 / f64::from(rate)).sin() as f32 * amplitude)
            .collect()
    }

    fn row_for(hz: f64) -> usize {
        (hz * ROWS as f64 / f64::from(MAX_HZ)).floor() as usize
    }

    fn byte_at(grid: &SpectrogramGrid, column: usize, row: usize) -> u8 {
        grid.bytes[column * grid.rows + row]
    }

    fn max_row(grid: &SpectrogramGrid, column: usize) -> (usize, u8) {
        let mut best_row = 0;
        let mut best = 0;
        for row in 0..grid.rows {
            let value = byte_at(grid, column, row);
            if value > best {
                best = value;
                best_row = row;
            }
        }
        (best_row, best)
    }

    #[test]
    fn a_one_khz_sine_lights_its_row_and_no_far_row() {
        let rate = 44_100;
        let samples = sine(rate, rate as usize * 2, 1000.0, 1.0);
        let grid = spectrogram_grid(&AudioBuffer::new(rate, vec![samples]));
        assert_eq!(grid.columns, 600);
        assert_eq!(grid.rows, 160);
        assert_eq!(grid.max_hz, 22_050);
        assert_eq!(grid.bytes.len(), 600 * 160);

        let row = row_for(1000.0);
        assert_eq!(row, 7);
        for column in [0, 300, 599] {
            let lit = byte_at(&grid, column, row);
            assert!(
                lit >= 252,
                "column {column}: row {row} reads {lit}, not within 1 dB of full scale"
            );
            let (top_row, top) = max_row(&grid, column);
            assert_eq!(
                (top_row, top),
                (row, lit),
                "column {column}: the tone row must be the top row"
            );
            for far in [0, 40, 80, 108, 159] {
                let value = byte_at(&grid, column, far);
                assert!(
                    value <= 1,
                    "column {column}: far row {far} reads {value} for a 1 kHz sine"
                );
            }
        }
    }

    #[test]
    fn a_fifteen_khz_sine_lights_its_row_and_no_far_row() {
        let rate = 44_100;
        let samples = sine(rate, rate as usize * 2, 15_000.0, 1.0);
        let grid = spectrogram_grid(&AudioBuffer::new(rate, vec![samples]));
        let row = row_for(15_000.0);
        assert_eq!(row, 108);
        for column in [0, 300, 599] {
            let lit = byte_at(&grid, column, row);
            assert!(
                lit >= 252,
                "column {column}: row {row} reads {lit}, not within 1 dB of full scale"
            );
            let (top_row, top) = max_row(&grid, column);
            assert_eq!(
                (top_row, top),
                (row, lit),
                "column {column}: the tone row must be the top row"
            );
            for far in [0, 7, 40, 159] {
                let value = byte_at(&grid, column, far);
                assert!(
                    value <= 1,
                    "column {column}: far row {far} reads {value} for a 15 kHz sine"
                );
            }
        }
    }

    #[test]
    fn silence_is_all_zero() {
        let rate = 44_100;
        let silent = vec![0.0f32; rate as usize * 2];
        let grid = spectrogram_grid(&AudioBuffer::new(rate, vec![silent.clone(), silent]));
        assert_eq!(grid.columns, 600);
        assert_eq!(grid.rows, 160);
        assert_eq!(grid.bytes.len(), 600 * 160);
        assert!(
            grid.bytes.iter().all(|byte| *byte == 0),
            "silence must read byte 0 in every cell"
        );
    }

    fn noise(frames: usize, seed: u64) -> Vec<f32> {
        let mut state = seed;
        (0..frames)
            .map(|_| {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                (((state >> 40) as f32 / (1u32 << 24) as f32) - 0.5) * 0.6
            })
            .collect()
    }

    fn band_limited_noise(frames: usize, rate: u32, cutoff_hz: f64) -> Vec<f32> {
        let mut planner = RealFftPlanner::<f32>::new();
        let forward = planner.plan_fft_forward(frames);
        let inverse = planner.plan_fft_inverse(frames);
        let mut input = noise(frames, 0x1234_5678);
        let mut spectrum = vec![Complex::default(); frames / 2 + 1];
        forward.process(&mut input, &mut spectrum).unwrap();
        let bin_width = f64::from(rate) / frames as f64;
        for (index, value) in spectrum.iter_mut().enumerate() {
            if index as f64 * bin_width > cutoff_hz {
                *value = Complex::default();
            }
        }
        let mut output = vec![0f32; frames];
        inverse.process(&mut spectrum, &mut output).unwrap();
        let scale = 1.0 / frames as f32;
        for sample in &mut output {
            *sample *= scale;
        }
        output
    }

    fn mean_byte_in_rows(grid: &SpectrogramGrid, low_row: usize, high_row: usize) -> f64 {
        let mut sum = 0u64;
        let mut count = 0u64;
        for column in 0..grid.columns {
            for row in low_row..high_row {
                sum += u64::from(byte_at(grid, column, row));
                count += 1;
            }
        }
        sum as f64 / count as f64
    }

    #[test]
    fn a_low_passed_noise_is_dark_above_the_cutoff_while_full_noise_is_not() {
        let rate = 44_100;
        let frames = 65_536;
        let cutoff = 8_000.0;
        let low = band_limited_noise(frames, rate, cutoff);
        let full = noise(frames, 0xabcd_ef01);
        let low_grid = spectrogram_grid(&AudioBuffer::new(rate, vec![low]));
        let full_grid = spectrogram_grid(&AudioBuffer::new(rate, vec![full]));

        let cutoff_row = row_for(cutoff);
        let above_low = mean_byte_in_rows(&low_grid, cutoff_row + 12, ROWS);
        let above_full = mean_byte_in_rows(&full_grid, cutoff_row + 12, ROWS);
        let below_low = mean_byte_in_rows(&low_grid, 10, cutoff_row - 5);
        let below_full = mean_byte_in_rows(&full_grid, 10, cutoff_row - 5);
        assert!(
            above_low < 0.5,
            "low-passed noise above the cutoff reads {above_low}"
        );
        assert!(
            above_full > 50.0,
            "full-band noise above the cutoff reads {above_full}"
        );
        assert!(
            below_low > 50.0,
            "low-passed noise below the cutoff reads {below_low}"
        );
        assert!(
            below_full > 50.0,
            "full-band noise below the cutoff reads {below_full}"
        );
    }

    #[test]
    fn one_silent_channel_keeps_the_other_channel_signal() {
        let rate = 44_100;
        let frames = rate as usize * 2;
        let tone = sine(rate, frames, 1000.0, 1.0);
        let silent = vec![0.0f32; frames];
        let mono = spectrogram_grid(&AudioBuffer::new(rate, vec![tone.clone()]));
        let stereo = spectrogram_grid(&AudioBuffer::new(rate, vec![tone, silent]));
        let row = row_for(1000.0);
        let mono_byte = byte_at(&mono, 300, row);
        let stereo_byte = byte_at(&stereo, 300, row);
        assert!(
            mono_byte >= 252,
            "the mono tone reads {mono_byte}, not full scale"
        );
        assert!(
            (244..=250).contains(&stereo_byte),
            "one silent channel must lower the power by 3 dB, read {stereo_byte}"
        );
        let drop = i32::from(mono_byte) - i32::from(stereo_byte);
        assert!(
            (6..=9).contains(&drop),
            "one silent channel drops the byte by {drop}, not about 3 dB"
        );
    }

    #[test]
    fn a_song_shorter_than_600_windows_keeps_600_columns() {
        let rate = 44_100;
        let frames = rate as usize * 2;
        assert!(frames < 600 * WINDOW);
        let samples = sine(rate, frames, 1000.0, 1.0);
        let grid = spectrogram_grid(&AudioBuffer::new(rate, vec![samples]));
        assert_eq!(grid.columns, 600);
        assert_eq!(grid.bytes.len(), 600 * 160);
        let row = row_for(1000.0);
        for column in 0..grid.columns {
            let value = byte_at(&grid, column, row);
            assert!(
                value >= 252,
                "short song column {column} reads {value}, not full scale"
            );
        }
    }

    fn burst(rate: u32, frames: usize, hz: f64, start_s: f64, duration_s: f64) -> Vec<f32> {
        let start = (f64::from(rate) * start_s) as usize;
        let end = ((f64::from(rate) * (start_s + duration_s)) as usize).min(frames);
        (0..frames)
            .map(|index| {
                if index >= start && index < end {
                    (2.0 * PI * hz * index as f64 / f64::from(rate)).sin() as f32
                } else {
                    0.0
                }
            })
            .collect()
    }

    fn peak_column_in_row(grid: &SpectrogramGrid, row: usize) -> (usize, u8) {
        let mut best_column = 0;
        let mut best = 0;
        for column in 0..grid.columns {
            let value = byte_at(grid, column, row);
            if value > best {
                best = value;
                best_column = column;
            }
        }
        (best_column, best)
    }

    #[test]
    fn unlike_lengths_share_one_time_axis_and_the_shorter_file_ends_empty() {
        let rate = 44_100;
        let short_frames = rate as usize * 2;
        let long_frames = rate as usize * 4;
        let total_frames = long_frames;
        let short = burst(rate, short_frames, 1000.0, 0.95, 0.1);
        let long = burst(rate, long_frames, 1000.0, 0.95, 0.1);
        let row = row_for(1000.0);
        let expected_column = COLUMNS / 4;

        let short_grid = spectrogram_grid_planes(rate, std::slice::from_ref(&short), total_frames);
        let long_grid = spectrogram_grid_planes(rate, std::slice::from_ref(&long), total_frames);
        let (short_column, short_byte) = peak_column_in_row(&short_grid, row);
        let (long_column, long_byte) = peak_column_in_row(&long_grid, row);
        assert!(
            short_byte > 100 && long_byte > 100,
            "both bursts must be visible: short {short_byte}, long {long_byte}"
        );
        assert_eq!(
            short_column, long_column,
            "a burst at 1.0 s must land on the same column in a 2 s and a 4 s picture"
        );
        assert!(
            (short_column as isize - expected_column as isize).abs() <= 10,
            "the 1.0 s burst must sit at the playhead column {expected_column}, got {short_column}"
        );
        for column in 300..COLUMNS {
            for check_row in 0..ROWS {
                assert_eq!(
                    byte_at(&short_grid, column, check_row),
                    0,
                    "time past the end of the 2 s file must be empty at column {column} row {check_row}"
                );
            }
        }

        let reverse_source = spectrogram_grid_planes(rate, &[long], total_frames);
        let reverse_output = spectrogram_grid_planes(rate, &[short], total_frames);
        let (source_column, source_byte) = peak_column_in_row(&reverse_source, row);
        let (output_column, output_byte) = peak_column_in_row(&reverse_output, row);
        assert!(
            source_byte > 100 && output_byte > 100,
            "both bursts must be visible in reverse: source {source_byte}, output {output_byte}"
        );
        assert_eq!(
            source_column, output_column,
            "a burst at 1.0 s must land on the same column with a 4 s source and a 2 s output"
        );
        assert!(
            (output_column as isize - expected_column as isize).abs() <= 10,
            "the 1.0 s burst must sit at the playhead column {expected_column}, got {output_column}"
        );
        for column in 300..COLUMNS {
            for check_row in 0..ROWS {
                assert_eq!(
                    byte_at(&reverse_output, column, check_row),
                    0,
                    "time past the end of the 2 s output must be empty at column {column} row {check_row}"
                );
            }
        }
    }

    #[test]
    fn an_empty_buffer_is_all_zero() {
        let grid = spectrogram_grid(&AudioBuffer::new(44_100, vec![Vec::new()]));
        assert_eq!(grid.columns, 600);
        assert_eq!(grid.rows, 160);
        assert_eq!(grid.max_hz, 22_050);
        assert_eq!(grid.bytes.len(), 600 * 160);
        assert!(grid.bytes.iter().all(|byte| *byte == 0));
    }

    #[test]
    fn a_forty_eight_khz_input_maps_to_the_same_rows() {
        let rate = 48_000;
        let frames = rate as usize * 2;
        for (hz, row) in [(1000.0, 7), (15_000.0, 108)] {
            let samples = sine(rate, frames, hz, 1.0);
            let grid = spectrogram_grid(&AudioBuffer::new(rate, vec![samples]));
            assert_eq!(row_for(hz), row);
            let lit = byte_at(&grid, 300, row);
            assert!(
                lit >= 252,
                "{hz} Hz at 48 kHz reads {lit} in row {row}, not full scale"
            );
            for far in [0, 40, 159] {
                if far != row {
                    let value = byte_at(&grid, 300, far);
                    assert!(value <= 1, "{hz} Hz at 48 kHz: far row {far} reads {value}");
                }
            }
        }
    }

    #[test]
    fn a_rate_under_forty_four_khz_reads_byte_zero_above_its_nyquist() {
        let rate = 22_050;
        let frames = 65_536;
        let samples = noise(frames, 0x5eed_0009);
        let grid = spectrogram_grid(&AudioBuffer::new(rate, vec![samples]));
        let nyquist_row = row_for(f64::from(rate) / 2.0);
        for column in 0..grid.columns {
            for row in (nyquist_row + 1)..ROWS {
                let value = byte_at(&grid, column, row);
                assert_eq!(
                    value, 0,
                    "column {column} row {row} sits above the {rate} Hz limit"
                );
            }
        }
        let below = mean_byte_in_rows(&grid, 10, nyquist_row - 5);
        assert!(
            below > 20.0,
            "the noise below the limit reads {below}, not visible"
        );
    }

    #[test]
    #[ignore = "release timing run: both pictures of a 4-minute stereo song"]
    fn both_pictures_of_a_four_minute_stereo_song_finish_within_two_seconds() {
        let rate = 44_100;
        let frames = rate as usize * 4 * 60;
        let left = sine(rate, frames, 440.0, 0.5);
        let right = sine(rate, frames, 1000.0, 0.5);
        let start = std::time::Instant::now();
        let source = spectrogram_grid_planes(rate, &[left.clone(), right.clone()], frames);
        let restored = spectrogram_grid_planes(rate, &[left, right], frames);
        let elapsed = start.elapsed();
        eprintln!("both pictures took {:.3} s", elapsed.as_secs_f64());
        assert_eq!(source.bytes.len(), 600 * 160);
        assert_eq!(restored.bytes.len(), 600 * 160);
        assert!(
            elapsed.as_secs_f64() <= 2.0,
            "both pictures took {:.3} s",
            elapsed.as_secs_f64()
        );
    }
}
