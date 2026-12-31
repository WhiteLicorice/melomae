// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
//! Resampling to the target sample rate with rubato's high-quality sinc resampler.

use std::f64::consts::PI;
use std::sync::atomic::{AtomicBool, Ordering};

use rubato::audioadapter::{Adapter, AdapterMut};
use rubato::audioadapter_buffers::direct::SequentialSliceOfVecs;
use rubato::audioadapter_buffers::owned::InterleavedOwned;
use rubato::{
    Async, FixedAsync, Indexing, Resampler, SincInterpolationParameters, SincInterpolationType,
    WindowFunction,
};

/// The sinc filter length. 256 taps with the Blackman-Harris window is rubato's high-quality
/// setting and matches the `filter_size=256` of the ffmpeg swr reference.
pub(crate) const SINC_LEN: usize = 256;

/// The number of precomputed sinc phases between two input samples.
pub(crate) const OVERSAMPLING_FACTOR: usize = 256;

/// The near-Nyquist cutoff the owner's old pipeline used (`cutoff=0.98`).
pub(crate) const CUTOFF: f32 = 0.98;

/// The largest ratio change the resampler may make between chunks. The ratio is fixed here, so
/// the value only sets the construction range.
pub(crate) const MAX_RATIO_RELATIVE: f64 = 1.1;

/// The number of frames the resampler processes per chunk.
pub(crate) const CHUNK_FRAMES: usize = 1024;

/// The half-length of the fractional-delay correction filter, in samples.
pub(crate) const CORRECTION_HALF_LEN: i64 = 64;

#[cfg(test)]
thread_local! {
    /// The count of real resamples on this thread. A test seam for the triage scan.
    static RESAMPLE_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The count of real resamples on this thread. Test seam only.
#[cfg(test)]
pub(crate) fn resample_calls_for_test() -> usize {
    RESAMPLE_CALLS.with(|calls| calls.get())
}

/// The exact output frame count for one resample: the ceiling of frames times the rate ratio.
fn expected_output_len(frames: usize, from_rate: u32, to_rate: u32) -> usize {
    ((frames as u128 * u128::from(to_rate)).div_ceil(u128::from(from_rate))) as usize
}

/// Resample planar channels from `from_rate` to `to_rate`.
///
/// The output is aligned to the input timeline, so output frame `n` holds the input at time
/// `n / to_rate`. rubato's `process_all` removes only the integer part of its own filter delay,
/// so the remaining fraction is measured and removed here. Without that, every resampled file
/// would carry a constant sub-sample offset.
pub(crate) fn planar(input: &[Vec<f32>], from_rate: u32, to_rate: u32) -> Vec<Vec<f32>> {
    planar_with_cancel(input, from_rate, to_rate, &AtomicBool::new(false))
        .expect("resampling with a clear flag cannot return none")
}

/// Resample planar channels, unless `cancel` is set between chunks.
///
/// The chunk loop repeats the calls that rubato's `process_all_into_buffer` makes, so a clear
/// flag gives the same samples as [`planar`]. Each chunk holds `CHUNK_FRAMES` input frames.
/// A set flag returns `None` at the next chunk boundary.
pub(crate) fn planar_with_cancel(
    input: &[Vec<f32>],
    from_rate: u32,
    to_rate: u32,
    cancel: &AtomicBool,
) -> Option<Vec<Vec<f32>>> {
    #[cfg(test)]
    RESAMPLE_CALLS.with(|calls| calls.set(calls.get() + 1));
    let channels = input.len();
    let frames = input.first().map_or(0, Vec::len);
    let ratio = f64::from(to_rate) / f64::from(from_rate);

    let parameters = SincInterpolationParameters::new(SINC_LEN, WindowFunction::BlackmanHarris2)
        .f_cutoff(CUTOFF)
        .oversampling_factor(OVERSAMPLING_FACTOR)
        .interpolation(SincInterpolationType::Cubic);

    let mut resampler = Async::<f32>::new_sinc(
        ratio,
        MAX_RATIO_RELATIVE,
        &parameters,
        CHUNK_FRAMES,
        channels,
        FixedAsync::Input,
    )
    .expect("the sinc resampler parameters are valid constants");

    let residual = residual_delay(&mut resampler, ratio, channels);
    resampler.reset();

    let input_adapter = SequentialSliceOfVecs::new(input, channels, frames)
        .expect("the input planes match the channel and frame counts");
    let needed_len = resampler.process_all_needed_output_len(frames);
    let mut output = InterleavedOwned::<f32>::new(0.0, channels, needed_len);
    let expected_output_len = expected_output_len(frames, from_rate, to_rate);

    let mut indexing = Indexing {
        input_offset: 0,
        output_offset: 0,
        active_channels_mask: None,
        partial_len: None,
    };
    let mut frames_left = frames;
    let mut output_len = 0usize;
    let mut frames_to_trim = resampler.output_delay();
    let next_nbr_input_frames = resampler.input_frames_next();
    while frames_left > next_nbr_input_frames {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let (nbr_in, nbr_out) = resampler
            .process_into_buffer(&input_adapter, &mut output, Some(&indexing))
            .expect("resampling a whole clip cannot fail");
        frames_left -= nbr_in;
        output_len += nbr_out;
        indexing.input_offset += nbr_in;
        indexing.output_offset += nbr_out;
        trim_startup_delay(
            &mut output,
            &mut indexing,
            &mut output_len,
            &mut frames_to_trim,
        );
    }
    if frames_left > 0 {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        indexing.partial_len = Some(frames_left);
        let (_nbr_in, nbr_out) = resampler
            .process_into_buffer(&input_adapter, &mut output, Some(&indexing))
            .expect("resampling a whole clip cannot fail");
        output_len += nbr_out;
        indexing.output_offset += nbr_out;
        trim_startup_delay(
            &mut output,
            &mut indexing,
            &mut output_len,
            &mut frames_to_trim,
        );
    }
    indexing.partial_len = Some(0);
    while output_len < expected_output_len + frames_to_trim {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let (_nbr_in, nbr_out) = resampler
            .process_into_buffer(&input_adapter, &mut output, Some(&indexing))
            .expect("resampling a whole clip cannot fail");
        output_len += nbr_out;
        indexing.output_offset += nbr_out;
        trim_startup_delay(
            &mut output,
            &mut indexing,
            &mut output_len,
            &mut frames_to_trim,
        );
    }

    let mut data = output.take_data();
    data.truncate(expected_output_len * channels);
    let output_frames = expected_output_len;
    let mut planes = vec![vec![0f32; output_frames]; channels];
    for (index, sample) in data.into_iter().enumerate() {
        planes[index % channels][index / channels] = sample;
    }

    if residual.abs() > 1e-7 {
        for plane in &mut planes {
            *plane = shift(plane, -residual);
        }
    }
    Some(planes)
}

/// Drop the resampler startup delay from the front of the output buffer.
///
/// The helper repeats rubato's own trim step from its whole-clip loop.
fn trim_startup_delay(
    buffer_out: &mut InterleavedOwned<f32>,
    indexing: &mut Indexing,
    output_len: &mut usize,
    frames_to_trim: &mut usize,
) {
    if *frames_to_trim == 0 || *output_len <= *frames_to_trim {
        return;
    }
    buffer_out.copy_frames_within(*frames_to_trim, 0, *output_len - *frames_to_trim);
    *output_len -= *frames_to_trim;
    indexing.output_offset -= *frames_to_trim;
    *frames_to_trim = 0;
}

/// Measure the sub-sample part of the resampler's delay by locating a resampled impulse.
fn residual_delay(resampler: &mut Async<f32>, ratio: f64, channels: usize) -> f64 {
    const FRAMES: usize = 4096;
    let at = FRAMES / 2;

    let mut impulse = vec![vec![0f32; FRAMES]; channels];
    for plane in &mut impulse {
        plane[at] = 1.0;
    }

    let adapter = SequentialSliceOfVecs::new(&impulse, channels, FRAMES)
        .expect("the calibration input matches the channel count");
    let Ok(output) = resampler.process_all(&adapter, FRAMES, None) else {
        return 0.0;
    };

    let ideal = at as f64 * ratio;
    let centre = ideal.round() as i64;
    // The impulse response of a `SINC_LEN`-tap filter spans about `SINC_LEN * ratio` output
    // samples, so the moment window must cover all of it.
    let half_window = SINC_LEN as i64 + 16;
    let (mut moment, mut mass) = (0.0f64, 0.0f64);
    for n in (centre - half_window)..=(centre + half_window) {
        if n < 0 || n as usize >= output.frames() {
            continue;
        }
        let value = f64::from(output.read_sample(0, n as usize).unwrap_or(0.0));
        moment += n as f64 * value;
        mass += value;
    }
    if mass == 0.0 {
        0.0
    } else {
        moment / mass - ideal
    }
}

/// Shift `input` by `delay` samples (positive delays) with a windowed-sinc fractional-delay filter.
fn shift(input: &[f32], delay: f64) -> Vec<f32> {
    let taps: Vec<f64> = (-CORRECTION_HALF_LEN..=CORRECTION_HALF_LEN)
        .map(|k| kernel(k as f64 - delay))
        .collect();
    let sum: f64 = taps.iter().sum();
    let taps: Vec<f64> = taps.iter().map(|tap| tap / sum).collect();

    let mut out = vec![0f32; input.len()];
    for (n, value) in out.iter_mut().enumerate() {
        let mut acc = 0.0f64;
        for (index, tap) in taps.iter().enumerate() {
            let k = index as i64 - CORRECTION_HALF_LEN;
            let source = n as i64 - k;
            if source < 0 || source as usize >= input.len() {
                continue;
            }
            acc += f64::from(input[source as usize]) * tap;
        }
        *value = acc as f32;
    }
    out
}

/// A Blackman-Harris windowed sinc tap at sample offset `x`.
fn kernel(x: f64) -> f64 {
    let half = CORRECTION_HALF_LEN as f64;
    if x.abs() > half {
        return 0.0;
    }
    let sinc = if x.abs() < f64::EPSILON {
        1.0
    } else {
        (PI * x).sin() / (PI * x)
    };
    let u = x / half;
    let window = 0.35875
        + 0.48829 * (PI * u).cos()
        + 0.14128 * (2.0 * PI * u).cos()
        + 0.01168 * (3.0 * PI * u).cos();
    sinc * window
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_zero_delay_shift_keeps_the_signal() {
        let input: Vec<f32> = (0..512).map(|n| ((n as f64) * 0.1).sin() as f32).collect();
        let output = shift(&input, 0.0);
        for (a, b) in input.iter().zip(&output) {
            assert!((a - b).abs() < 1e-6, "{a} vs {b}");
        }
    }

    #[test]
    fn a_fractional_shift_keeps_a_constant_signal() {
        let input = vec![0.5f32; 512];
        let output = shift(&input, 0.375);
        for value in &output[64..448] {
            assert!((value - 0.5).abs() < 1e-6, "dc gain is not one: {value}");
        }
    }

    /// One oracle resampler for a rate pair and channel count, with its measured residual.
    ///
    /// The old whole-clip body, as an oracle. It calls rubato `process_all` and shares only
    /// the delay helpers with the code under test. One resampler serves each length, because
    /// `process_all` resets it. Construction then costs once per rate pair, not once per case.
    fn oracle_resampler(from_rate: u32, to_rate: u32, channels: usize) -> (Async<f32>, f64) {
        let ratio = f64::from(to_rate) / f64::from(from_rate);
        let parameters =
            SincInterpolationParameters::new(SINC_LEN, WindowFunction::BlackmanHarris2)
                .f_cutoff(CUTOFF)
                .oversampling_factor(OVERSAMPLING_FACTOR)
                .interpolation(SincInterpolationType::Cubic);
        let mut resampler = Async::<f32>::new_sinc(
            ratio,
            MAX_RATIO_RELATIVE,
            &parameters,
            CHUNK_FRAMES,
            channels,
            FixedAsync::Input,
        )
        .expect("the sinc resampler parameters are valid constants");
        let residual = residual_delay(&mut resampler, ratio, channels);
        (resampler, residual)
    }

    /// Run the oracle on one input. `process_all` resets the resampler first.
    fn oracle_run(resampler: &mut Async<f32>, residual: f64, input: &[Vec<f32>]) -> Vec<Vec<f32>> {
        let channels = input.len();
        let frames = input.first().map_or(0, Vec::len);
        let input_adapter = SequentialSliceOfVecs::new(input, channels, frames)
            .expect("the input planes match the channel and frame counts");
        let output = resampler
            .process_all(&input_adapter, frames, None)
            .expect("resampling a whole clip cannot fail");

        let output_frames = output.frames();
        let mut planes = vec![vec![0f32; output_frames]; channels];
        for (index, sample) in output.take_data().into_iter().enumerate() {
            planes[index % channels][index / channels] = sample;
        }

        if residual.abs() > 1e-7 {
            for plane in &mut planes {
                *plane = shift(plane, -residual);
            }
        }
        planes
    }

    #[test]
    fn the_chunked_loop_matches_rubato_process_all_bit_for_bit() {
        let mut case = 0u64;
        for from_rate in [8_000u32, 44_100, 48_000, 192_000] {
            for to_rate in [44_100u32, 48_000] {
                for channels in [1usize, 6] {
                    let (mut oracle, residual) = oracle_resampler(from_rate, to_rate, channels);
                    for frames in [1usize, 1024, 1025] {
                        case += 1;
                        let mut state = 0x9E37_79B9u64 ^ case.wrapping_mul(0x2545_F491);
                        let mut next = move || {
                            state = state
                                .wrapping_mul(6_364_136_223_846_793_005)
                                .wrapping_add(1_442_695_040_888_963_407);
                            (((state >> 40) as f32 / (1u32 << 24) as f32) - 0.5) * 1.6
                        };
                        let input: Vec<Vec<f32>> = (0..channels)
                            .map(|_| (0..frames).map(|_| next()).collect())
                            .collect();

                        let expected = oracle_run(&mut oracle, residual, &input);
                        let actual =
                            planar_with_cancel(&input, from_rate, to_rate, &AtomicBool::new(false))
                                .expect("a clear flag resamples");

                        let expected_frames = expected_output_len(frames, from_rate, to_rate);
                        assert_eq!(
                            actual.len(),
                            channels,
                            "planes for {from_rate} to {to_rate}, {channels} channels, {frames} frames"
                        );
                        assert_eq!(
                            actual.first().map_or(0, Vec::len),
                            expected_frames,
                            "frame count for {from_rate} to {to_rate}, {channels} channels, {frames} frames"
                        );
                        assert_eq!(
                            actual.len(),
                            expected.len(),
                            "oracle planes for {from_rate} to {to_rate}, {channels} channels, {frames} frames"
                        );
                        for (plane, oracle_plane) in actual.iter().zip(&expected) {
                            assert_eq!(
                                plane.len(),
                                oracle_plane.len(),
                                "oracle frames for {from_rate} to {to_rate}, {channels} channels, {frames} frames"
                            );
                            for (sample, oracle_sample) in plane.iter().zip(oracle_plane) {
                                assert_eq!(
                                    sample.to_bits(),
                                    oracle_sample.to_bits(),
                                    "sample for {from_rate} to {to_rate}, {channels} channels, {frames} frames"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_kernel_sums_to_one_across_the_fraction() {
        for step in 0..8 {
            let delay = f64::from(step) / 8.0;
            let sum: f64 = (-CORRECTION_HALF_LEN..=CORRECTION_HALF_LEN)
                .map(|k| kernel(k as f64 - delay))
                .sum();
            assert!((sum - 1.0).abs() < 1e-3, "delay {delay}: sum {sum}");
        }
    }

    #[test]
    fn expected_output_len_is_exact_for_the_opus_rate_pair_and_long_clips() {
        let exact = |frames: usize, from: u32, to: u32| -> usize {
            ((frames as u128 * to as u128).div_ceil(from as u128)) as usize
        };
        let wrong_44_to_48 = (1usize..=500_000)
            .filter(|&frames| {
                expected_output_len(frames, 44_100, 48_000) != exact(frames, 44_100, 48_000)
            })
            .count();
        let wrong_48_to_44 = (1usize..=500_000)
            .filter(|&frames| {
                expected_output_len(frames, 48_000, 44_100) != exact(frames, 48_000, 44_100)
            })
            .count();
        assert_eq!(wrong_44_to_48, 0, "44.1 kHz to 48 kHz wrong lengths");
        assert_eq!(wrong_48_to_44, 0, "48 kHz to 44.1 kHz wrong lengths");

        for (frames, from, to, want) in [
            (1usize, 44_100u32, 48_000u32, 2usize),
            (1, 48_000, 44_100, 1),
            (1_151, 44_100, 48_000, 1_253),
            (44_100, 44_100, 48_000, 48_000),
            (88_200, 44_100, 48_000, 96_000),
            (52_920_000, 44_100, 48_000, 57_600_000),
            (48_000, 48_000, 44_100, 44_100),
            (96_000, 48_000, 44_100, 88_200),
        ] {
            assert_eq!(
                expected_output_len(frames, from, to),
                want,
                "{frames} frames at {from} -> {to}"
            );
            assert_eq!(want, exact(frames, from, to));
        }
    }
}
