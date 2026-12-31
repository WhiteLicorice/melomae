// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
//! The device-free render core of the compare player.
//!
//! One [`EngineCore`] turns the two session buffers into interleaved f32 blocks at a device
//! rate and channel count. A null sink in tests calls it directly. The cpal backend in
//! `device` calls it from the audio callback.
//!
//! The callback side never locks, allocates, or logs. Control calls write atomics and bump
//! a generation counter. The render side reads those atomics once per block and crossfades
//! to the latest request. Positions live on the 44.1 kHz timeline of the buffers. The step
//! to device frames is `44100 / device_rate`.
//!
//! One fade runs at a time, between exactly two sources. A request that arrives during a
//! fade waits as the newest pending target. When the fade ends, the next fade starts to
//! that target. States between are skipped. The added delay is at most one fade (5 ms).
//! A seek that waits keeps its own advancing position apart from the fade position. Later
//! requests rebuild the pending target at that position, and the song end inside a fade
//! does not win over a waiting seek.
//! A switch still changes its first sample at once and completes within 10 ms, inside the
//! 50 ms the SRS allows. Each source is a version, a position, and a gain. A pause fades
//! one envelope to zero without moving the position. Playback stops at the end of the
//! longer version. The shorter version reads as silence past its end.
//!
//! Version, matching, playing, and the request generation live in one `AtomicU64` control
//! word. The gains never change after the load, so the render side derives the gain for a
//! version from the word and the fixed matched gains. No reader can see a torn pair.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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

/// Control word bit: the selected version is B.
pub(crate) const CONTROL_VERSION_B: u64 = 1;
/// Control word bit: volume matching is on.
pub(crate) const CONTROL_MATCHING: u64 = 2;
/// Control word bit: playback is running.
pub(crate) const CONTROL_PLAYING: u64 = 4;

/// The request generation inside the control word: the high 32 bits.
fn generation_of(word: u64) -> u32 {
    (word >> 32) as u32
}

/// One control word with the given low bits kept or set, and the generation bumped by one.
fn bumped(word: u64, set: u64, clear: u64) -> u64 {
    let generation = generation_of(word).wrapping_add(1);
    ((word & !clear | set) & 0xFFFF_FFFF) | (u64::from(generation) << 32)
}

/// State shared between the control side and the render side. Loads store atomics only.
///
/// Publish order for one control request: the seek position bits first, then the seek
/// generation, then the shared end flag and position, then the control word last. Every
/// control word store bumps the generation inside the same word in one `fetch_update`.
/// Read order in `sync_requests`: the control word, then the seek generation, then the
/// seek position. A render core that sees a new generation therefore also sees every
/// store that request published before it. The block end guards read the generation from
/// the same word again before they store, so a press that lands mid-block always wins.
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
    pub(crate) ended: AtomicBool,
    pub(crate) device_error: AtomicBool,
    pub(crate) control: AtomicU64,
    pub(crate) seek_pos_bits: AtomicU64,
    pub(crate) seek_gen: AtomicU64,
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

    /// The control word: version, matching, playing, and generation in one atomic read.
    pub(crate) fn control_word(&self) -> u64 {
        self.control.load(Ordering::Relaxed)
    }

    /// Set or clear one control bit and bump the generation in the same word.
    pub(crate) fn set_control_bit(&self, bit: u64, on: bool) {
        self.control
            .fetch_update(Ordering::AcqRel, Ordering::Relaxed, |word| {
                Some(bumped(
                    word,
                    if on { bit } else { 0 },
                    if on { 0 } else { bit },
                ))
            })
            .ok();
    }

    /// Bump only the generation. A seek publishes through this last.
    pub(crate) fn bump_gen(&self) {
        self.control
            .fetch_update(Ordering::AcqRel, Ordering::Relaxed, |word| {
                Some(bumped(word, 0, 0))
            })
            .ok();
    }

    /// The gain for one version under one matching state. The matched gains never change.
    pub(crate) fn gain_for(&self, version: VersionId, matching: bool) -> f32 {
        if !matching {
            return 1.0;
        }
        match version {
            VersionId::A => self.matched_gain_a,
            VersionId::B => self.matched_gain_b,
        }
    }

    /// Store the matching switch and wake the render side.
    pub(crate) fn apply_matching(&self, on: bool) {
        self.set_control_bit(CONTROL_MATCHING, on);
    }

    /// Clear the playing bit with one compare-and-swap that fails on any newer request.
    ///
    /// The render side calls this at a natural end. The swap installs the cleared bit and
    /// the next generation together. A request that landed since `gen` changes the word,
    /// the swap fails, and the press keeps its playing bit.
    pub(crate) fn clear_playing_if_gen(&self, gen: u32) -> bool {
        let mut current = self.control.load(Ordering::Acquire);
        loop {
            if generation_of(current) != gen {
                return false;
            }
            let desired = bumped(current, 0, CONTROL_PLAYING);
            match self.control.compare_exchange_weak(
                current,
                desired,
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => return true,
                Err(actual) => current = actual,
            }
        }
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

impl Source {
    /// Whether two sources name the same sounding state.
    fn same_state(self, other: Source) -> bool {
        self.version == other.version
            && self.gain.to_bits() == other.gain.to_bits()
            && self.pos == other.pos
    }
}

/// The one crossfade the render side runs at a time, if any.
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
    pending: Option<Source>,
    seek_pending_pos: Option<f64>,
    seen_gen: u32,
    seen_seek_gen: u64,
    playing_cached: bool,
    ended_local: bool,
}

impl EngineCore {
    /// Build a core for one device rate and channel count. The kernel table allocates here,
    /// outside every callback.
    pub(crate) fn new(shared: Arc<Shared>, device_rate: u32, device_channels: u16) -> Self {
        Self::with_hook(shared, device_rate, device_channels, &|_| {})
    }

    /// Build a core, calling `hook` between the snapshot reads. Tests use the hook to land
    /// a request between the reads. Production passes a no-op.
    pub(crate) fn with_hook(
        shared: Arc<Shared>,
        device_rate: u32,
        device_channels: u16,
        hook: &dyn Fn(&Shared),
    ) -> Self {
        let device_rate = device_rate.max(1);
        let step = f64::from(crate::decode::TARGET_SAMPLE_RATE) / f64::from(device_rate);
        // One snapshot, right by the publish order. The control word read is the commit
        // point: every store a request published before its word bump is visible after
        // it. The seek generation and the position read after it can only be newer, and
        // a newer seek stores its position before its own word bump, so the position
        // read here already carries it. A seek that lands after the position read bumps
        // the seek generation past `seen_seek_gen` and the next sync applies it.
        let word = shared.control_word();
        hook(&shared);
        let seen_seek_gen = shared.seek_gen.load(Ordering::Relaxed);
        let pos = shared.position_frames.load(Ordering::Relaxed) as f64;
        let version = version_from_word(word);
        let gain = shared.gain_for(version, word & CONTROL_MATCHING != 0);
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
            pending: None,
            seek_pending_pos: None,
            seen_gen: generation_of(word),
            seen_seek_gen,
            playing_cached: word & CONTROL_PLAYING != 0,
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
        let gen_at_start = generation_of(self.shared.control_word());
        self.sync_requests();
        let length = self.shared.length_frames as f64;
        let mut ended_now = false;
        for frame in 0..frames {
            let playing = self.playing_cached && !self.ended_local;
            let target = if playing { 1.0 } else { 0.0 };
            let ramp_step = 1.0 / self.ramp_frames as f32;
            if self.envelope < target {
                self.envelope = (self.envelope + ramp_step).min(1.0);
            } else if self.envelope > target {
                self.envelope = (self.envelope - ramp_step).max(0.0);
            }
            let base = frame * self.device_channels;
            if self.envelope == 0.0 && !playing {
                // Snap silently to the newest target: the pending one when a fade was
                // running, else the fade target, else the settled source already set.
                let settled = self
                    .pending
                    .take()
                    .or_else(|| self.fade.take().map(|fade| fade.to));
                if let Some(source) = settled {
                    self.pos = source.pos;
                    self.version = source.version;
                    self.gain = source.gain;
                }
                self.seek_pending_pos = None;
                self.fade = None;
                out[base..base + self.device_channels].fill(0.0);
                continue;
            }
            self.render_frame(&mut out[base..base + self.device_channels]);
            if !playing {
                // The pause ramp reads on at a frozen position and a frozen fade phase.
                continue;
            }
            // Advance every live source by one device step.
            self.pos += self.step;
            if let Some(pending) = &mut self.pending {
                pending.pos += self.step;
            }
            if let Some(waiting) = &mut self.seek_pending_pos {
                *waiting += self.step;
            }
            let mut completed: Option<Source> = None;
            if let Some(fade) = &mut self.fade {
                fade.from.pos += self.step;
                fade.to.pos += self.step;
                fade.done += 1;
                if fade.done >= fade.total {
                    completed = Some(fade.to);
                }
            }
            if let Some(to) = completed {
                self.fade = None;
                self.pos = to.pos;
                self.version = to.version;
                self.gain = to.gain;
                // Start the queued fade at once, if the newest target still differs.
                if let Some(next) = self.pending.take() {
                    // The waiting seek now sounds as the fade target. It no longer waits.
                    self.seek_pending_pos = None;
                    if !next.same_state(to) {
                        self.fade = Some(Fade {
                            from: to,
                            to: next,
                            done: 0,
                            total: self.ramp_frames.max(1),
                        });
                    }
                }
            }
            let at_end = match &self.fade {
                Some(fade) => fade.to.pos >= length,
                None => self.pos >= length,
            };
            // A waiting seek wins over the end of the running fade timeline. Skip the end
            // handling while one waits, so nothing clamps, ends, or stops playback.
            if at_end && !self.ended_local && self.seek_pending_pos.is_none() {
                self.ended_local = true;
                self.pos = self.pos.min(length);
                if let Some(fade) = &mut self.fade {
                    fade.from.pos = fade.from.pos.min(length);
                    fade.to.pos = fade.to.pos.min(length);
                }
                if let Some(pending) = &mut self.pending {
                    pending.pos = pending.pos.min(length);
                }
                if generation_of(self.shared.control_word()) == gen_at_start {
                    ended_now = true;
                    self.shared.ended.store(true, Ordering::Relaxed);
                }
            }
        }
        // A request that landed after the block started wins over both stores here. The
        // next block applies it and sets the shared end flag from its target.
        let request_landed = generation_of(self.shared.control_word()) != gen_at_start;
        if ended_now && !request_landed && self.shared.clear_playing_if_gen(gen_at_start) {
            self.playing_cached = false;
        }
        if !request_landed {
            // While a seek waits, report its advancing position. A replacement core then
            // starts at the seek, not back on the running fade timeline.
            let audible = match self.seek_pending_pos {
                Some(waiting) => waiting,
                None => match &self.fade {
                    Some(fade) => fade.to.pos,
                    None => self.pos,
                },
            };
            let position = audible.floor().clamp(0.0, length) as u64;
            self.shared
                .position_frames
                .store(position, Ordering::Relaxed);
        }
    }

    /// Fold the latest control request into the local sources, once per block.
    ///
    /// With no fade running, a differing target starts the one fade. During a fade the
    /// target waits as `pending`. The newest target wins. The shared end flag always
    /// follows the target: true at or past the length, false below it.
    fn sync_requests(&mut self) {
        let word = self.shared.control_word();
        let gen = generation_of(word);
        if gen == self.seen_gen {
            return;
        }
        self.seen_gen = gen;
        self.playing_cached = word & CONTROL_PLAYING != 0;
        let length = self.shared.length_frames as f64;
        let target_version = version_from_word(word);
        let matching = word & CONTROL_MATCHING != 0;
        let seek_gen = self.shared.seek_gen.load(Ordering::Relaxed);
        let seek_changed = seek_gen != self.seen_seek_gen;
        self.seen_seek_gen = seek_gen;
        let current_pos = match &self.fade {
            Some(fade) => fade.to.pos,
            None => self.pos,
        };
        // A seek that changed positions the target. A later request with no new seek keeps
        // a waiting seek apart: it rebuilds the target at the waiting position and changes
        // only the version, the gain, and the play state around it.
        let target_pos = if seek_changed {
            f64::from_bits(self.shared.seek_pos_bits.load(Ordering::Relaxed)).clamp(0.0, length)
        } else if let Some(waiting) = self.seek_pending_pos {
            waiting.clamp(0.0, length)
        } else {
            current_pos.clamp(0.0, length)
        };
        let target = Source {
            version: target_version,
            pos: target_pos,
            gain: self.shared.gain_for(target_version, matching),
        };
        self.shared
            .ended
            .store(target.pos >= length, Ordering::Relaxed);
        if target.pos >= length && self.playing_cached {
            // The target is the end. Stop the word here with the generation just read.
            // A press after this read changes the word and wins its compare-and-swap.
            if self.shared.clear_playing_if_gen(gen) {
                self.playing_cached = false;
            }
        }
        if target.pos < length {
            self.ended_local = false;
        }
        let silent = self.envelope == 0.0 && !self.playing_cached;
        if silent {
            self.pos = target.pos;
            self.version = target.version;
            self.gain = target.gain;
            self.fade = None;
            self.pending = None;
            self.seek_pending_pos = None;
            self.ended_local = target.pos >= length;
            return;
        }
        if self.fade.is_some() {
            self.pending = Some(target);
            if seek_changed {
                self.seek_pending_pos = Some(target.pos);
            }
            return;
        }
        // No fade runs, so the target sounds next. A seek in it is no longer waiting.
        self.seek_pending_pos = None;
        let settled = Source {
            version: self.version,
            pos: self.pos,
            gain: self.gain,
        };
        if !seek_changed && target.same_state(settled) {
            return;
        }
        self.fade = Some(Fade {
            from: settled,
            to: target,
            done: 0,
            total: self.ramp_frames.max(1),
        });
    }

    /// Render one device frame into `frame`, which holds exactly the device channels.
    fn render_frame(&mut self, frame: &mut [f32]) {
        if let Some(fade) = &self.fade {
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

/// The version a control word names.
fn version_from_word(word: u64) -> VersionId {
    if word & CONTROL_VERSION_B != 0 {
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
    use crate::decode::AudioBuffer;
    use crate::playback::{BufferOptions, Session};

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

    #[test]
    fn a_request_between_the_snapshot_reads_applies_on_the_next_render() {
        let dc =
            |value: f32| AudioBuffer::new(44_100, vec![vec![value; 44_100], vec![value; 44_100]]);
        let session = Session::from_buffers(dc(0.8), dc(-0.8), BufferOptions::default())
            .expect("build the session");
        let shared = session.shared.clone();
        let mut engine = EngineCore::with_hook(shared, 44_100, 2, &|shared| {
            shared.set_control_bit(CONTROL_VERSION_B, true);
        });
        session.play().expect("play");
        let mut block = vec![0f32; 4_000];
        engine.render(&mut block);
        assert!(
            (block[block.len() - 1] + 0.8).abs() < 1e-4,
            "the mid-snapshot switch must apply, tail {}",
            block[block.len() - 1]
        );
    }
}
