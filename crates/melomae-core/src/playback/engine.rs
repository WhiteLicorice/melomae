//! The device-free render core of the compare player.
//!
//! One [`EngineCore`] turns the two session buffers into interleaved f32 blocks at a device
//! rate and channel count. A null sink in tests calls it directly. The cpal backend in
//! `device` calls it from the audio callback.
//!
//! The callback side never locks, allocates, or logs. Control calls write atomics and bump a
//! generation counter. The render side reads those atomics once per block and crossfades to
//! the latest request. Positions live on the 44.1 kHz timeline of the buffers. The step to
//! device frames is `44100 / device_rate`.
//!
//! A switch, a seek, and a volume-matching change all become one crossfade between two
//! sources. Each source is a version, a position, and a gain. The fade runs over 5 ms of
//! device frames. A pause fades one envelope to zero and freezes the position. Playback
//! stops at the end of the longer version. The shorter version reads as silence past its end.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;

use crate::playback::VersionId;

/// The number of sinc taps in the interpolation kernel.
const TAPS: usize = 64;

/// The number of fractional phases in the kernel table.
const PHASES: usize = 256;

/// The crossfade and pause ramp length in milliseconds of device time.
const RAMP_MS: u32 = 5;

/// The channel values one frame renders at most. Extra source channels read as the first ones.
const MAX_CHANNELS: usize = 64;

/// State shared between the control side and the render side. Loads store atomics only.
pub(crate) struct Shared {
    pub(crate) version_a: Arc<Vec<Vec<f32>>>,
    pub(crate) version_b: Arc<Vec<Vec<f32>>>,
    pub(crate) frames_a: u64,
    pub(crate) frames_b: u64,
    pub(crate) length_frames: u64,
    pub(crate) loudness_a_db: Option<f64>,
    pub(crate) loudness_b_db: Option<f64>,
    pub(crate) matched_gain_a: f32,
    pub(crate) matched_gain_b: f32,
    pub(crate) offset_db: f64,
    pub(crate) playing: AtomicBool,
    pub(crate) ended: AtomicBool,
    pub(crate) device_error: AtomicBool,
    pub(crate) selected: AtomicU8,
    pub(crate) matching: AtomicBool,
    pub(crate) gain_a_bits: AtomicU32,
    pub(crate) gain_b_bits: AtomicU32,
    pub(crate) seek_pos_bits: AtomicU64,
    pub(crate) seek_pending: AtomicBool,
    pub(crate) request_gen: AtomicU64,
    pub(crate) position_frames: AtomicU64,
    pub(crate) callback_count: AtomicU64,
}

impl Shared {
    /// The planes of one version.
    pub(crate) fn planes(&self, version: VersionId) -> &Arc<Vec<Vec<f32>>> {
        match version {
            VersionId::A => &self.version_a,
            VersionId::B => &self.version_b,
        }
    }

    /// The gain the render side applies to one version now.
    pub(crate) fn gain_for(&self, version: VersionId) -> f32 {
        let bits = match version {
            VersionId::A => self.gain_a_bits.load(Ordering::Relaxed),
            VersionId::B => self.gain_b_bits.load(Ordering::Relaxed),
        };
        f32::from_bits(bits)
    }

    /// Store the gains that match the switch, and wake the render side.
    pub(crate) fn apply_matching(&self, on: bool) {
        self.matching.store(on, Ordering::Relaxed);
        let (gain_a, gain_b) = if on {
            (self.matched_gain_a, self.matched_gain_b)
        } else {
            (1.0, 1.0)
        };
        self.gain_a_bits.store(gain_a.to_bits(), Ordering::Relaxed);
        self.gain_b_bits.store(gain_b.to_bits(), Ordering::Relaxed);
        self.bump_request();
    }

    /// Publish one control request to the render side.
    pub(crate) fn bump_request(&self) {
        self.request_gen.fetch_add(1, Ordering::AcqRel);
    }

    /// The number of render blocks a device has run. Zero-drive counters stay zero.
    pub(crate) fn bump_callbacks(&self) {
        self.callback_count.fetch_add(1, Ordering::Relaxed);
    }
}

/// One crossfade source: a version at a position with a gain.
#[derive(Clone, Copy)]
struct Source {
    version: VersionId,
    pos: f64,
    gain: f32,
}

/// The crossfade the render side is inside, if any.
struct Fade {
    from: Source,
    to: Source,
    done: u32,
    total: u32,
}

/// The render core. One instance drives one sink (a null sink or one device stream).
pub struct EngineCore {
    shared: Arc<Shared>,
    kernel: Vec<f32>,
    device_channels: usize,
    step: f64,
    ramp_frames: u32,
    pos: f64,
    version: VersionId,
    gain: f32,
    envelope: f32,
    fade: Option<Fade>,
    seen_gen: u64,
    ended_local: bool,
}

impl EngineCore {
    /// Build a core for one device rate and channel count. The kernel table allocates here,
    /// outside every callback.
    pub(crate) fn new(shared: Arc<Shared>, device_rate: u32, device_channels: u16) -> Self {
        let device_rate = device_rate.max(1);
        let step = f64::from(crate::decode::TARGET_SAMPLE_RATE) / f64::from(device_rate);
        let version = version_from_u8(shared.selected.load(Ordering::Relaxed));
        let gain = shared.gain_for(version);
        let pos = shared.position_frames.load(Ordering::Relaxed) as f64;
        Self {
            shared,
            kernel: build_kernel(step),
            device_channels: usize::from(device_channels.max(1)),
            step,
            ramp_frames: ((device_rate * RAMP_MS) / 1000).max(1),
            pos,
            version,
            gain,
            envelope: 0.0,
            fade: None,
            seen_gen: 0,
            ended_local: false,
        }
    }

    /// The shared state behind this core.
    pub(crate) fn shared(&self) -> &Arc<Shared> {
        &self.shared
    }

    /// Render one block of interleaved f32 at the device rate and channel count.
    ///
    /// Bytes past the last whole frame are left untouched. The method never allocates.
    pub fn render(&mut self, out: &mut [f32]) {
        let frames = out.len() / self.device_channels;
        if frames == 0 {
            return;
        }
        self.sync_requests();
        let length = self.shared.length_frames as f64;
        for frame in 0..frames {
            let playing = self.shared.playing.load(Ordering::Relaxed) && !self.ended_local;
            let target = if playing { 1.0 } else { 0.0 };
            let ramp_step = 1.0 / self.ramp_frames as f32;
            if self.envelope < target {
                self.envelope = (self.envelope + ramp_step).min(1.0);
            } else if self.envelope > target {
                self.envelope = (self.envelope - ramp_step).max(0.0);
            }
            let base = frame * self.device_channels;
            if self.envelope == 0.0 && !playing {
                if let Some(fade) = self.fade.take() {
                    self.pos = fade.to.pos;
                    self.version = fade.to.version;
                    self.gain = fade.to.gain;
                }
                out[base..base + self.device_channels].fill(0.0);
                continue;
            }
            self.render_frame(&mut out[base..base + self.device_channels]);
            // Advance every live source by one device step.
            self.pos += self.step;
            if let Some(fade) = &mut self.fade {
                fade.from.pos += self.step;
                fade.to.pos += self.step;
            }
            let at_end = match &self.fade {
                Some(fade) => fade.to.pos >= length && fade.from.pos >= length,
                None => self.pos >= length,
            };
            if at_end && !self.ended_local {
                self.ended_local = true;
                self.shared.ended.store(true, Ordering::Relaxed);
                self.shared.playing.store(false, Ordering::Relaxed);
                self.pos = self.pos.min(length);
                if let Some(fade) = &mut self.fade {
                    fade.from.pos = fade.from.pos.min(length);
                    fade.to.pos = fade.to.pos.min(length);
                }
            }
        }
        let audible = match &self.fade {
            Some(fade) => fade.to.pos,
            None => self.pos,
        };
        let position = audible.floor().clamp(0.0, length) as u64;
        self.shared
            .position_frames
            .store(position, Ordering::Relaxed);
    }

    /// Fold the latest control request into the local sources, once per block.
    fn sync_requests(&mut self) {
        let gen = self.shared.request_gen.load(Ordering::Acquire);
        if gen == self.seen_gen {
            return;
        }
        self.seen_gen = gen;
        let length = self.shared.length_frames as f64;
        let target_version = version_from_u8(self.shared.selected.load(Ordering::Relaxed));
        let seek_pending = self.shared.seek_pending.swap(false, Ordering::Relaxed);
        let current = match &self.fade {
            Some(fade) => fade.to,
            None => Source {
                version: self.version,
                pos: self.pos,
                gain: self.gain,
            },
        };
        let target = Source {
            version: target_version,
            pos: if seek_pending {
                f64::from_bits(self.shared.seek_pos_bits.load(Ordering::Relaxed)).clamp(0.0, length)
            } else {
                current.pos
            },
            gain: self.shared.gain_for(target_version),
        };
        if target.pos < length {
            self.ended_local = false;
        }
        let silent = self.envelope == 0.0 && !self.shared.playing.load(Ordering::Relaxed);
        if silent {
            self.pos = target.pos;
            self.version = target.version;
            self.gain = target.gain;
            self.fade = None;
            return;
        }
        let unchanged = !seek_pending
            && current.version == target.version
            && current.gain.to_bits() == target.gain.to_bits();
        if unchanged {
            return;
        }
        self.fade = Some(Fade {
            from: current,
            to: target,
            done: 0,
            total: self.ramp_frames.max(1),
        });
    }

    /// Render one device frame into `frame`, which holds exactly the device channels.
    fn render_frame(&mut self, frame: &mut [f32]) {
        if let Some(mut fade) = self.fade.take() {
            let t = ((fade.done + 1) as f32 / fade.total as f32).min(1.0);
            let mut from = [0f32; MAX_CHANNELS];
            let mut to = [0f32; MAX_CHANNELS];
            let from_count = self.sample_at(fade.from.version, fade.from.pos, &mut from);
            let to_count = self.sample_at(fade.to.version, fade.to.pos, &mut to);
            for (index, slot) in frame.iter_mut().enumerate() {
                let a =
                    channel_value(&from, from_count, index, self.device_channels) * fade.from.gain;
                let b = channel_value(&to, to_count, index, self.device_channels) * fade.to.gain;
                *slot = (a * (1.0 - t) + b * t) * self.envelope;
            }
            fade.done += 1;
            if fade.done >= fade.total {
                self.pos = fade.to.pos;
                self.version = fade.to.version;
                self.gain = fade.to.gain;
            } else {
                self.fade = Some(fade);
            }
            return;
        }
        let mut values = [0f32; MAX_CHANNELS];
        let count = self.sample_at(self.version, self.pos, &mut values);
        for (index, slot) in frame.iter_mut().enumerate() {
            *slot = channel_value(&values, count, index, self.device_channels)
                * self.gain
                * self.envelope;
        }
    }

    /// The source channel values of one version at one 44.1 kHz position.
    ///
    /// Positions outside the buffer read as silence. The count written is the channel count
    /// of the version, capped at the stack size.
    fn sample_at(&self, version: VersionId, pos: f64, out: &mut [f32; MAX_CHANNELS]) -> usize {
        let planes = self.shared.planes(version);
        let count = planes.len().min(MAX_CHANNELS);
        if count == 0 || !pos.is_finite() || pos < 0.0 {
            return 0;
        }
        let mut base = pos.floor() as i64;
        let frac = pos - base as f64;
        let mut phase = (frac * PHASES as f64).round() as i64;
        if phase >= PHASES as i64 {
            base += 1;
            phase = 0;
        }
        let kernel = &self.kernel[phase as usize * TAPS..(phase as usize + 1) * TAPS];
        for (channel, slot) in out.iter_mut().enumerate().take(count) {
            let plane = &planes[channel];
            let mut acc = 0.0f32;
            for (tap, weight) in kernel.iter().enumerate() {
                let index = base + tap as i64 - (TAPS as i64 / 2);
                if index >= 0 && (index as usize) < plane.len() {
                    acc += weight * plane[index as usize];
                }
            }
            *slot = acc;
        }
        count
    }
}

/// The version an atomic byte names. Anything else reads as A.
fn version_from_u8(value: u8) -> VersionId {
    if value == 1 {
        VersionId::B
    } else {
        VersionId::A
    }
}

/// One device channel from the rendered source values.
///
/// Mono devices get the mean. One source channel fills every device channel. Two or more
/// source channels map to the first device channels, and the rest stay silent.
fn channel_value(
    values: &[f32; MAX_CHANNELS],
    count: usize,
    index: usize,
    device_channels: usize,
) -> f32 {
    if count == 0 {
        return 0.0;
    }
    if device_channels == 1 {
        return values[..count].iter().sum::<f32>() / count as f32;
    }
    if count == 1 {
        return values[0];
    }
    if index < count {
        values[index]
    } else {
        0.0
    }
}

/// Build the normalized windowed-sinc kernel table for one device step.
///
/// Table entry `phase * TAPS + tap` serves a fractional offset of `phase / PHASES`. Tap `j`
/// reads source sample `base + j - 32`. A zero fraction puts all weight on the centre tap, so
/// a 44.1 kHz device renders bit-exact samples. A step above one (a slower device) widens the
/// kernel by the cutoff factor, which prevents aliasing.
fn build_kernel(step: f64) -> Vec<f32> {
    let cutoff = if step > 1.0 { 1.0 / step } else { 1.0 };
    let half = TAPS as f64 / 2.0;
    let mut kernel = vec![0f32; PHASES * TAPS];
    for phase in 0..PHASES {
        let frac = phase as f64 / PHASES as f64;
        let mut weights = [0f64; TAPS];
        let mut sum = 0.0f64;
        for (tap, weight) in weights.iter_mut().enumerate() {
            let offset = tap as f64 - half;
            let stretched = (offset - frac) * cutoff;
            let window_arg = (offset - frac) / half;
            let value = sinc(stretched) * blackman_harris(window_arg);
            *weight = value;
            sum += value;
        }
        if sum != 0.0 {
            for (tap, weight) in weights.iter().enumerate() {
                kernel[phase * TAPS + tap] = (weight / sum) as f32;
            }
        }
    }
    kernel
}

/// The sinc function, `sin(pi x) / (pi x)`.
fn sinc(x: f64) -> f64 {
    if x.abs() < f64::EPSILON {
        1.0
    } else {
        (std::f64::consts::PI * x).sin() / (std::f64::consts::PI * x)
    }
}

/// The Blackman-Harris window at a normalized position in `[-1, 1]`.
fn blackman_harris(u: f64) -> f64 {
    use std::f64::consts::PI;
    if u.abs() >= 1.0 {
        0.0
    } else {
        0.35875
            + 0.48829 * (PI * u).cos()
            + 0.14128 * (2.0 * PI * u).cos()
            + 0.01168 * (3.0 * PI * u).cos()
    }
}

/// Convert one f32 sample to i16 with clamping.
pub(crate) fn f32_to_i16(sample: f32) -> i16 {
    (sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)).round() as i16
}

/// Convert one f32 sample to i32 with clamping.
pub(crate) fn f32_to_i32(sample: f32) -> i32 {
    (f64::from(sample.clamp(-1.0, 1.0)) * f64::from(i32::MAX)).round() as i32
}

/// Convert one f32 sample to i64 with clamping.
pub(crate) fn f32_to_i64(sample: f32) -> i64 {
    (f64::from(sample.clamp(-1.0, 1.0)) * i64::MAX as f64).round() as i64
}

/// Convert one f32 sample to u16 with clamping.
pub(crate) fn f32_to_u16(sample: f32) -> u16 {
    let scaled = (f64::from(sample.clamp(-1.0, 1.0)) * 0.5 + 0.5) * f64::from(u16::MAX);
    scaled.round().clamp(0.0, f64::from(u16::MAX)) as u16
}

/// Convert one f32 sample to u32 with clamping.
pub(crate) fn f32_to_u32(sample: f32) -> u32 {
    let scaled = (f64::from(sample.clamp(-1.0, 1.0)) * 0.5 + 0.5) * f64::from(u32::MAX);
    scaled.round().clamp(0.0, f64::from(u32::MAX)) as u32
}

/// Convert one f32 sample to u64 with clamping.
pub(crate) fn f32_to_u64(sample: f32) -> u64 {
    let scaled = (f64::from(sample.clamp(-1.0, 1.0)) * 0.5 + 0.5) * u64::MAX as f64;
    scaled.round().clamp(0.0, u64::MAX as f64) as u64
}

/// Convert one f32 sample to i8 with clamping.
pub(crate) fn f32_to_i8(sample: f32) -> i8 {
    (sample.clamp(-1.0, 1.0) * f32::from(i8::MAX)).round() as i8
}

/// Convert one f32 sample to u8 with clamping.
pub(crate) fn f32_to_u8(sample: f32) -> u8 {
    let scaled = (f64::from(sample.clamp(-1.0, 1.0)) * 0.5 + 0.5) * f64::from(u8::MAX);
    scaled.round().clamp(0.0, f64::from(u8::MAX)) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_kernel_is_identity_at_a_zero_fraction() {
        let kernel = build_kernel(1.0);
        for (tap, value) in kernel.iter().enumerate().take(TAPS) {
            let expected = if tap == TAPS / 2 { 1.0 } else { 0.0 };
            assert!(
                (value - expected).abs() < 1e-6,
                "tap {tap}: {value} vs {expected}"
            );
        }
    }

    #[test]
    fn every_phase_sums_to_one_so_dc_survives_resampling() {
        for step in [0.5f64, 44100.0 / 48000.0, 1.0, 44100.0 / 8000.0] {
            let kernel = build_kernel(step);
            for phase in 0..PHASES {
                let sum: f32 = kernel[phase * TAPS..(phase + 1) * TAPS].iter().sum();
                assert!(
                    (sum - 1.0).abs() < 1e-4,
                    "step {step} phase {phase}: sum {sum}"
                );
            }
        }
    }

    #[test]
    fn conversions_clamp_and_hit_their_anchors() {
        assert_eq!(f32_to_i16(0.0), 0);
        assert_eq!(f32_to_i16(1.0), i16::MAX);
        assert_eq!(f32_to_i16(2.0), i16::MAX);
        assert_eq!(f32_to_i16(-2.0), -i16::MAX);
        assert_eq!(f32_to_u16(0.0), 32768);
        assert_eq!(f32_to_u16(-1.0), 0);
        assert_eq!(f32_to_u16(1.0), u16::MAX);
        assert_eq!(f32_to_i8(1.0), i8::MAX);
        assert_eq!(f32_to_u8(0.0), 128);
    }
}
