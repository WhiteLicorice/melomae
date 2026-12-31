// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
//! Measure the spectral cutoff of decoded audio.
//!
//! A lossy codec removes the top band with a low-pass filter. The cutoff is the highest frequency
//! that still carries signal, so it tells a lossy source from a lossless one, and a heavily
//! compressed source from a lightly compressed one.
//!
//! The method is Welch's method. The spectrum is averaged over Hann-windowed frames. The frames are
//! taken at start positions that always include the first, a central, and the last valid start, plus
//! an evenly spread grid, and every channel is analyzed at every selected position. The average is
//! smoothed, and the peak bin in the measured band is the reference. Only bins in the measured
//! band take part. The cutoff is the highest frequency in that band that is the top of a run of
//! bins within [`DROP_DB`] of the reference. The run length is at least [`MIN_BAND_HZ`]
//! wide, so a single spectral spike does not count as signal.

use realfft::num_complex::Complex;
use realfft::RealFftPlanner;

use crate::decode::AudioBuffer;

/// The frame length at the reference rate. 8192 samples at 44.1 kHz is 186 ms.
/// [`window_for_rate`] scales it to other rates. The frame then spans about the
/// same time at every rate.
const WINDOW: usize = 8192;

/// The shortest signal the measurement trusts, at the reference rate. A file with
/// fewer frames returns a cutoff of zero. [`min_frames_for_rate`] scales it to
/// other rates.
const MIN_FRAMES: usize = 1024;

/// The rate the frame length and the frame floor are stated at.
const REFERENCE_RATE_HZ: f64 = 44_100.0;

/// The largest frame length. Rates to 384 kHz keep the scaled length. A higher
/// rate keeps this cap, so a header rate cannot force a huge FFT.
const MAX_WINDOW: usize = 65_536;

/// The largest frame floor. Rates to 384 kHz keep the scaled floor. A higher
/// rate keeps this cap.
const MAX_MIN_FRAMES: usize = 16_384;

/// The shortest FFT the measurement trusts, in samples. The scaled frame floor
/// keeps real files far above it.
const MIN_WINDOW: usize = 64;

/// The top of the measured band, in Hertz.
///
/// A file at 44.1 kHz holds nothing above 22050 Hz. The stored cutoff keeps that
/// meaning at every native rate. Bins above the band take no part in the peak, the
/// threshold, or the search. Ultrasonic content cannot move the measured cutoff.
/// The reference peak is the largest smoothed bin at or below this top, and at or
/// below Nyquist for a lower rate.
const MEASURED_BAND_TOP_HZ: f64 = 22_050.0;

/// The most analysis positions spread over the file. The cost is the position count times the
/// channel count, so the budget caps positions and not windows per channel.
const MAX_POSITIONS: usize = 128;

/// The smoothing radius, in bins. The moving average spans `2 * (SMOOTH_BINS / 2) + 1` bins, so this
/// value spans five bins.
const SMOOTH_BINS: usize = 4;

/// A band within this many decibels of the spectrum peak counts as signal.
///
/// The value comes from the task 16 calibration on `fixtures/ori_wav.wav` (recorded in the task
/// `Outcome`). A shallower drop, such as 60 dB, follows the source's own high-frequency rolloff: the
/// real source sits at -60 dB by 16 kHz, so a 60 dB drop measures the source and not the codec. At
/// 80 dB the lossless source reaches 22 kHz and each lossy low-pass still reads its own corner. The
/// number is fixed for every file; it is not tuned to one.
const DROP_DB: f64 = 80.0;

/// The in-band peak under a constant-only signal sits at the f32 rounding floor,
/// far under its DC power. Measured peak-to-DC ratios in power: constants read
/// -144 to -168 dB at 8, 44.1, 48, 96, and 192 kHz. DC plus the quietest test
/// noise reads -89 to -101 dB. A peak under this ratio of the DC power holds no
/// alternating signal and reads a cutoff of zero.
const DC_FLOOR_RATIO: f64 = 1e-12;

/// The shortest run of above-threshold bins that counts as a signal band.
const MIN_BAND_HZ: f64 = 200.0;

/// The spectral cutoff of `audio` in Hertz, using the production threshold.
///
/// The audio may sit at any rate. The cutoff never exceeds the measured band top.
/// At a lower rate it also never exceeds Nyquist. Audio with too few frames
/// returns `0.0`.
pub fn measure_cutoff_hz(audio: &AudioBuffer) -> f64 {
    measure_cutoff_hz_at(audio, DROP_DB)
}

/// The spectral cutoff of `audio` in Hertz, with an explicit threshold in decibels below the
/// spectrum peak. [`measure_cutoff_hz`] calls this with the production [`DROP_DB`].
///
/// The calibration test uses this to record how the measured cutoff moves with the threshold, so
/// the chosen [`DROP_DB`] has recorded evidence.
pub fn measure_cutoff_hz_at(audio: &AudioBuffer, drop_db: f64) -> f64 {
    let Some(spectrum) = averaged_spectrum(audio) else {
        return 0.0;
    };
    let top_bin = spectrum.top_bin();
    if top_bin < 2 {
        return 0.0;
    }
    // Bins 0 and 1 hold DC under the periodic Hann window. They sit out of the
    // peak fold, so an offset cannot become the reference.
    let peak = spectrum.smoothed[2..=top_bin]
        .iter()
        .copied()
        .fold(0.0f64, f64::max);
    if peak <= spectrum.dc_power * DC_FLOOR_RATIO {
        return 0.0;
    }
    if peak <= 0.0 {
        return 0.0;
    }
    let threshold = peak * 10f64.powf(-drop_db / 10.0);
    let run_bins = spectrum.min_band_bins();

    let mut run = 0usize;
    for bin in (1..=top_bin).rev() {
        if spectrum.smoothed[bin] >= threshold {
            run += 1;
            if run >= run_bins {
                let top = bin + run - 1;
                return (top as f64 * spectrum.bin_width).min(spectrum.band_top_hz);
            }
        } else {
            run = 0;
        }
    }
    0.0
}

/// An averaged, smoothed power spectrum.
struct Spectrum {
    smoothed: Vec<f64>,
    bin_width: f64,
    band_top_hz: f64,
    dc_power: f64,
}

impl Spectrum {
    /// The number of bins in a run that spans at least [`MIN_BAND_HZ`].
    fn min_band_bins(&self) -> usize {
        ((MIN_BAND_HZ / self.bin_width).ceil() as usize).max(2)
    }

    /// The highest bin index inside the measured band.
    fn top_bin(&self) -> usize {
        let at_band = (self.band_top_hz / self.bin_width).floor() as usize;
        at_band.min(self.smoothed.len() - 1)
    }
}

/// Average the magnitude-squared spectrum of `audio` over Hann-windowed frames, and smooth it.
///
/// The frames are taken at the start positions of [`analysis_starts`]. That selection always
/// includes the first valid start, the last valid start, and a central start at half the span, so a
/// silent or narrow-band opening cannot hide the rest of the file and the final audio is always
/// measured. Every channel is analyzed at every selected position, so a silent channel cannot hide
/// the others. The position count is capped, so the cost is positions times channels.
///
/// Returns `None` when the audio is too short to window.
fn averaged_spectrum(audio: &AudioBuffer) -> Option<Spectrum> {
    let rate = f64::from(audio.sample_rate());
    let frames = audio.frames();
    if rate <= 0.0 || frames < min_frames_for_rate(audio.sample_rate()) {
        return None;
    }
    let window = window_for_rate(audio.sample_rate()).min(highest_power_of_two(frames));
    if window < MIN_WINDOW {
        return None;
    }
    let bins = window / 2 + 1;
    let hann: Vec<f32> = (0..window)
        .map(|index| {
            let phase = std::f64::consts::PI * index as f64 / window as f64;
            (phase.sin().powi(2)) as f32
        })
        .collect();

    let mut planner = RealFftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(window);
    let mut input = vec![0f32; window];
    let mut spectrum = vec![Complex::default(); bins];
    let mut power = vec![0f64; bins];

    let mut turns = 0usize;
    for start in analysis_starts(frames, window) {
        for channel in audio.channels() {
            for index in 0..window {
                input[index] = channel[start + index] * hann[index];
            }
            fft.process(&mut input, &mut spectrum)
                .expect("the real FFT of a fixed-size window cannot fail");
            for (bin, value) in power.iter_mut().zip(&spectrum) {
                *bin += f64::from(value.re) * f64::from(value.re)
                    + f64::from(value.im) * f64::from(value.im);
            }
            turns += 1;
        }
    }

    if turns == 0 {
        return None;
    }
    for bin in &mut power {
        *bin /= turns as f64;
    }
    let bin_width = rate / window as f64;
    let band_top_hz = MEASURED_BAND_TOP_HZ.min(rate / 2.0);
    let top_bin = ((band_top_hz / bin_width).floor() as usize).min(bins - 1);
    // DC sits in bins 0 and 1 under the periodic Hann window. Zero both before
    // smoothing, so an offset cannot become the peak or lift the bins beside it.
    let dc_power = power[0] + power.get(1).copied().unwrap_or(0.0);
    power[0] = 0.0;
    if power.len() > 1 {
        power[1] = 0.0;
    }
    Some(Spectrum {
        dc_power,
        // Only in-band bins enter the smoothing. Nothing above the band can lift
        // the peak or the threshold at the band edge.
        smoothed: moving_average(&power[..=top_bin], SMOOTH_BINS),
        bin_width,
        band_top_hz,
    })
}

/// The start positions, in samples, of the analysis windows in a file of `frames` frames.
///
/// `window` is the frame length, so `span = frames - window` is the highest valid start. When `span`
/// is zero there is one start, at 0. Otherwise the selection always includes the first start (0),
/// the last start (`span`), and the central start `span / 2`. It also includes an evenly spread grid
/// of up to `MAX_POSITIONS - 1` starts, which reserves one slot for the central start. The total is
/// therefore at most [`MAX_POSITIONS`]. Duplicate starts are removed and the result is sorted.
fn analysis_starts(frames: usize, window: usize) -> Vec<usize> {
    let span = frames.saturating_sub(window);
    if span == 0 {
        return vec![0];
    }

    let hop = (window / 2).max(1);
    let grid = (MAX_POSITIONS - 1).min(span / hop + 1);
    let mut starts: Vec<usize> = (0..grid)
        .map(|index| {
            if grid == 1 {
                0
            } else {
                span * index / (grid - 1)
            }
        })
        .collect();
    starts.push(0);
    starts.push(span / 2);
    starts.push(span);
    starts.sort_unstable();
    starts.dedup();
    starts
}

/// The frame length for `rate`, in samples.
///
/// The length is the power of two nearest to the reference length scaled by the
/// rate. The frame spans about 186 ms at every rate. The bin width, the smoothing
/// span in Hertz, and the minimum band in bins then stay near their 44.1 kHz
/// values at every rate. A fixed sample count would halve the time at 96 kHz and
/// double the bin width. The length stops at [`MAX_WINDOW`]. A rate past 384 kHz
/// keeps the cap, so a header rate cannot force a huge FFT.
fn window_for_rate(rate: u32) -> usize {
    let ideal = f64::from(rate) * WINDOW as f64 / REFERENCE_RATE_HZ;
    if ideal < 1.0 {
        return MIN_WINDOW;
    }
    let exponent = ideal.log2().round();
    let window = 1usize << (exponent as u32);
    window.clamp(MIN_WINDOW, MAX_WINDOW)
}

/// The fewest frames the measurement trusts at `rate`.
///
/// The floor scales with the rate. It spans about 23 ms at every rate. That
/// matches the old path, which resampled first and counted frames at 44.1 kHz.
/// The floor stops at [`MAX_MIN_FRAMES`] for the same reason as the window cap.
fn min_frames_for_rate(rate: u32) -> usize {
    let scaled = f64::from(rate) * MIN_FRAMES as f64 / REFERENCE_RATE_HZ;
    (scaled.ceil() as usize).clamp(1, MAX_MIN_FRAMES)
}

/// The largest power of two that is no greater than `value`.
fn highest_power_of_two(value: usize) -> usize {
    if value == 0 {
        return 0;
    }
    1usize << (usize::BITS - 1 - value.leading_zeros())
}

/// The moving average of `values` over a window of `width` bins.
fn moving_average(values: &[f64], width: usize) -> Vec<f64> {
    let half = width / 2;
    values
        .iter()
        .enumerate()
        .map(|(index, _)| {
            let low = index.saturating_sub(half);
            let high = (index + half + 1).min(values.len());
            values[low..high].iter().sum::<f64>() / (high - low) as f64
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic white noise, amplitude +/-0.3.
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

    /// White noise with every bin above `cutoff_hz` zeroed, as an exact brick-wall low-pass.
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

    #[test]
    fn a_full_band_signal_reaches_nyquist() {
        let audio = AudioBuffer::new(44_100, vec![noise(44_100, 0xabcd_ef01)]);
        let cutoff = measure_cutoff_hz(&audio);
        assert!(
            cutoff > 20_000.0,
            "full-band noise must reach the top of the band, got {cutoff}"
        );
    }

    #[test]
    fn a_brick_wall_low_pass_is_found_at_its_corner() {
        for corner in [8_000.0, 12_000.0, 16_000.0] {
            let samples = band_limited_noise(44_100, 44_100, corner);
            let audio = AudioBuffer::new(44_100, vec![samples]);
            let cutoff = measure_cutoff_hz(&audio);
            assert!(
                (cutoff - corner).abs() < 1_000.0,
                "the {corner} Hz low-pass was measured at {cutoff} Hz"
            );
        }
    }

    #[test]
    fn silence_has_no_cutoff() {
        let audio = AudioBuffer::new(44_100, vec![vec![0.0; 44_100]]);
        assert_eq!(measure_cutoff_hz(&audio), 0.0);
    }

    #[test]
    fn a_too_short_signal_has_no_cutoff() {
        let audio = AudioBuffer::new(44_100, vec![vec![0.1; 512]]);
        assert_eq!(measure_cutoff_hz(&audio), 0.0);
    }

    #[test]
    fn ultrasonic_content_does_not_move_the_cutoff_past_the_measured_band() {
        use std::f64::consts::PI;

        let mut samples = band_limited_noise(96_000, 96_000, 12_000.0);
        let clean = AudioBuffer::new(96_000, vec![samples.clone()]);
        for (index, sample) in samples.iter_mut().enumerate() {
            let t = index as f64 / 96_000.0;
            *sample += (2.0 * PI * 35_000.0 * t).sin() as f32 * 0.9;
        }
        let dirty = AudioBuffer::new(96_000, vec![samples]);
        let clean_cutoff = measure_cutoff_hz(&clean);
        let dirty_cutoff = measure_cutoff_hz(&dirty);
        assert!(
            dirty_cutoff <= 22_050.0,
            "an ultrasonic tone measured at {dirty_cutoff} Hz"
        );
        assert!(
            (dirty_cutoff - clean_cutoff).abs() < 1_000.0,
            "clean {clean_cutoff} Hz, with the tone {dirty_cutoff} Hz"
        );
    }

    #[test]
    fn a_brick_wall_low_pass_at_96k_is_found_at_its_corner() {
        for corner in [8_000.0, 16_000.0] {
            let samples = band_limited_noise(96_000, 96_000, corner);
            let audio = AudioBuffer::new(96_000, vec![samples]);
            let cutoff = measure_cutoff_hz(&audio);
            assert!(
                (cutoff - corner).abs() < 500.0,
                "the {corner} Hz low-pass at 96 kHz was measured at {cutoff} Hz"
            );
            assert!(
                cutoff <= 22_050.0,
                "the {corner} Hz low-pass at 96 kHz measured past the band at {cutoff} Hz"
            );
        }
    }

    #[test]
    fn a_full_band_signal_at_48k_reaches_the_measured_band_top() {
        let audio = AudioBuffer::new(48_000, vec![noise(48_000, 0x5eed_0005)]);
        let cutoff = measure_cutoff_hz(&audio);
        assert!(
            cutoff > 21_000.0 && cutoff <= 22_050.0,
            "full-band noise at 48 kHz measured at {cutoff} Hz"
        );
    }

    #[test]
    fn a_full_band_signal_at_a_low_rate_stays_below_its_nyquist() {
        let audio = AudioBuffer::new(8_000, vec![noise(64_000, 0x5eed_0004)]);
        let cutoff = measure_cutoff_hz(&audio);
        assert!(
            cutoff > 3_000.0 && cutoff <= 4_000.0,
            "full-band noise at 8 kHz measured at {cutoff} Hz"
        );
    }

    #[test]
    fn a_short_signal_at_a_low_rate_still_measures() {
        // 400 frames at 8 kHz is 50 ms. The old path resampled it to about
        // 2205 frames at 44.1 kHz, past the frame floor.
        let audio = AudioBuffer::new(8_000, vec![noise(400, 0x5eed_0003)]);
        let cutoff = measure_cutoff_hz(&audio);
        assert!(
            cutoff > 3_000.0 && cutoff <= 4_000.0,
            "a short 8 kHz signal measured at {cutoff} Hz"
        );
    }

    #[test]
    fn a_constant_signal_has_no_cutoff() {
        for rate in [8_000u32, 44_100, 48_000, 96_000, 192_000] {
            for level in [0.5f32, 0.001] {
                let frames = (rate * 2) as usize;
                let audio = AudioBuffer::new(rate, vec![vec![level; frames]]);
                assert_eq!(
                    measure_cutoff_hz(&audio),
                    0.0,
                    "a constant {level} at {rate} Hz reads no cutoff"
                );
            }
        }
    }

    #[test]
    fn a_three_hertz_sine_stays_under_1khz() {
        use std::f64::consts::PI;

        for rate in [8_000u32, 44_100, 48_000, 96_000, 192_000] {
            let frames = (rate * 2) as usize;
            let samples: Vec<f32> = (0..frames)
                .map(|index| (2.0 * PI * 3.0 * index as f64 / f64::from(rate)).sin() as f32 * 0.5)
                .collect();
            let audio = AudioBuffer::new(rate, vec![samples]);
            let cutoff = measure_cutoff_hz(&audio);
            assert!(
                cutoff < 1_000.0,
                "a 3 Hz sine at {rate} Hz reads {cutoff} Hz"
            );
        }
    }

    #[test]
    fn sub_bass_over_quiet_noise_keeps_the_noise_cutoff() {
        use std::f64::consts::PI;

        for rate in [44_100u32, 48_000, 96_000] {
            let frames = (rate * 2) as usize;
            // Full-band noise 45 dB under the sub-bass sine peak amplitude.
            let noise_peak = 0.7 * 10f32.powf(-45.0 / 20.0);
            let clean_samples: Vec<f32> = noise(frames, 0x5eed_0007)
                .iter()
                .map(|sample| sample * (noise_peak / 0.3))
                .collect();
            let clean = AudioBuffer::new(rate, vec![clean_samples.clone()]);
            let clean_cutoff = measure_cutoff_hz(&clean);
            let bin_width = f64::from(rate) / window_for_rate(rate) as f64;
            for freq in [35.0f64, 40.0] {
                let dirty_samples: Vec<f32> = clean_samples
                    .iter()
                    .enumerate()
                    .map(|(index, sample)| {
                        sample
                            + (2.0 * PI * freq * index as f64 / f64::from(rate)).sin() as f32 * 0.7
                    })
                    .collect();
                let dirty = AudioBuffer::new(rate, vec![dirty_samples]);
                let dirty_cutoff = measure_cutoff_hz(&dirty);
                assert!(
                    (dirty_cutoff - clean_cutoff).abs() <= 10.0 * bin_width,
                    "at {rate} Hz a {freq} Hz sine moves the cutoff from {clean_cutoff} Hz to {dirty_cutoff} Hz"
                );
            }
        }
    }

    #[test]
    fn a_tone_just_above_the_band_does_not_move_the_cutoff() {
        use std::f64::consts::PI;

        // The 20 dB drop isolates the peak. At the production 80 dB drop the tone
        // leakage inside the top edge bins can form its own run at the band top.
        // No in-band bin may lift the peak, so the 20 dB cutoff stays put.
        let clean_samples = band_limited_noise(48_000, 48_000, 16_000.0);
        let clean = AudioBuffer::new(48_000, vec![clean_samples.clone()]);
        let mut dirty_samples = clean_samples;
        for (index, sample) in dirty_samples.iter_mut().enumerate() {
            let t = index as f64 / 48_000.0;
            *sample += (2.0 * PI * 22_060.0 * t).sin() as f32 * 0.9;
        }
        let dirty = AudioBuffer::new(48_000, vec![dirty_samples]);
        let clean_cutoff = measure_cutoff_hz_at(&clean, 20.0);
        let dirty_cutoff = measure_cutoff_hz_at(&dirty, 20.0);
        assert!(
            (dirty_cutoff - clean_cutoff).abs() < 6.0,
            "clean {clean_cutoff} Hz, with a 22.06 kHz tone {dirty_cutoff} Hz"
        );
    }

    #[test]
    fn a_dc_offset_does_not_become_the_reference_peak() {
        let quiet: Vec<f32> = noise(48_000, 0x5eed_0006)
            .iter()
            .map(|sample| sample * 0.0034)
            .collect();
        let clean = AudioBuffer::new(48_000, vec![quiet.clone()]);
        let dirty: Vec<f32> = quiet.iter().map(|sample| sample + 0.5).collect();
        let dirty = AudioBuffer::new(48_000, vec![dirty]);
        let clean_cutoff = measure_cutoff_hz(&clean);
        let dirty_cutoff = measure_cutoff_hz(&dirty);
        assert!(
            clean_cutoff > 21_000.0,
            "quiet noise measured {clean_cutoff} Hz"
        );
        assert!(
            (dirty_cutoff - clean_cutoff).abs() < 1_000.0,
            "clean {clean_cutoff} Hz, with a DC offset {dirty_cutoff} Hz"
        );
    }

    #[test]
    fn the_window_and_the_frame_floor_scale_with_the_rate() {
        assert_eq!(window_for_rate(44_100), 8192);
        assert_eq!(window_for_rate(48_000), 8192);
        assert_eq!(window_for_rate(96_000), 16_384);
        assert_eq!(window_for_rate(192_000), 32_768);
        assert_eq!(window_for_rate(22_050), 4096);
        assert_eq!(window_for_rate(8_000), 2048);
        assert_eq!(min_frames_for_rate(44_100), 1024);
        assert_eq!(min_frames_for_rate(48_000), 1115);
        assert_eq!(min_frames_for_rate(96_000), 2230);
        assert_eq!(min_frames_for_rate(8_000), 186);
        // Rates to 384 kHz keep the scaled window and floor. Absurd rates stop at the caps.
        assert_eq!(window_for_rate(384_000), 65_536);
        assert_eq!(window_for_rate(4_000_000_000), 65_536);
        assert_eq!(min_frames_for_rate(384_000), 8_917);
        assert_eq!(min_frames_for_rate(4_000_000_000), 16_384);
    }

    #[test]
    fn analysis_starts_include_the_first_central_and_last_start() {
        let window = 8192usize;
        let hop = window / 2;
        for span in [0usize, hop / 2, hop, hop * 3] {
            let starts = analysis_starts(window + span, window);

            let mut sorted = starts.clone();
            sorted.sort_unstable();
            sorted.dedup();
            assert_eq!(
                sorted, starts,
                "the starts are not sorted and unique for span {span}"
            );
            assert!(
                starts.iter().all(|start| *start <= span),
                "a start is past the last valid start for span {span}"
            );

            if span == 0 {
                assert_eq!(starts, vec![0], "a zero span must use one start");
                continue;
            }
            assert!(
                starts.contains(&0),
                "the first start is missing for span {span}"
            );
            assert!(
                starts.contains(&span),
                "the last start is missing for span {span}"
            );
            assert!(
                starts.contains(&(span / 2)),
                "the central start is missing for span {span}"
            );
            assert!(starts.len() >= 3, "too few starts for span {span}");
        }
    }

    #[test]
    fn analysis_starts_stay_within_the_position_budget() {
        let window = 8192usize;
        let hop = window / 2;
        let rate = 44_100usize;

        // Short spans, spans around the grid cap, and three ordinary track lengths.
        let mut cases = vec![
            window,
            window + hop / 2,
            window + hop,
            window + 3 * hop,
            window + (MAX_POSITIONS - 2) * hop,
            window + (MAX_POSITIONS - 1) * hop,
            window + MAX_POSITIONS * hop,
            window + (MAX_POSITIONS + 1) * hop,
        ];
        for seconds in [12usize, 30, 240] {
            cases.push(rate * seconds);
        }

        for frames in cases {
            let span = frames - window;
            let starts = analysis_starts(frames, window);

            let mut sorted = starts.clone();
            sorted.sort_unstable();
            sorted.dedup();
            assert_eq!(
                sorted, starts,
                "the starts are not sorted and unique for {frames} frames"
            );
            assert!(
                starts.iter().all(|start| *start <= span),
                "a start is past the last valid start for {frames} frames"
            );
            assert!(
                starts.len() <= MAX_POSITIONS,
                "{frames} frames: {} starts exceeds the {MAX_POSITIONS} budget",
                starts.len()
            );

            if span == 0 {
                assert_eq!(starts, vec![0], "a zero span must use one start");
                continue;
            }
            assert!(
                starts.contains(&0),
                "the first start is missing for {frames} frames"
            );
            assert!(
                starts.contains(&span),
                "the last start is missing for {frames} frames"
            );
            assert!(
                starts.contains(&(span / 2)),
                "the central start is missing for {frames} frames"
            );
        }
    }
}
