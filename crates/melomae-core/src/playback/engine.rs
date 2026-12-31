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
//! A switch, a seek, and a volume-matching change all become one crossfade. Each source is
//! a version, a position, and a gain. A new request inside a running crossfade starts from
//! the blend that sounds at that moment, so the output stays continuous. The fade runs over
//! 5 ms of device frames. A pause fades one envelope to zero without moving the position.
//! Playback stops at the end of the longer version. The shorter version reads as silence
//! past its end.
//!
//! Version, matching, and playing live in the bits of one atomic control word. The gains
//! never change after the load, so the render side derives the gain for a version from the
//! word and the fixed matched gains. No reader can see a torn version and matching pair.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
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

/// The sources one crossfade blend holds at most.
const MAX_BLEND_SOURCES: usize = 4;

/// Control word bit: the selected version is B.
pub(crate) const CONTROL_VERSION_B: u32 = 1;
/// Control word bit: volume matching is on.
pub(crate) const CONTROL_MATCHING: u32 = 2;
/// Control word bit: playback is running.
pub(crate) const CONTROL_PLAYING: u32 = 4;

/// State shared between the control side and the render side. Loads store atomics only.
///
/// Publish order for one control request: the seek position bits first, then the seek
/// generation, then the request generation last (an AcqRel bump). A control word change
/// (version, matching, playing) stores through `fetch_update` and bumps the request
/// generation the same way. Read order in `sync_requests`: the request generation first
/// (Acquire), then the control word, then the seek generation, then the seek position.
/// A render core that sees a new request generation therefore also sees every store that
/// request published before it. The block end guards below read the request generation
/// again before they store, so a press that lands mid-block always wins.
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
    pub(crate) control: AtomicU32,
    pub(crate) seek_pos_bits: AtomicU64,
    pub(crate) seek_gen: AtomicU64,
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

    /// The control word: version, matching, and playing in one atomic read.
    pub(crate) fn control_word(&self) -> u32 {
        self.control.load(Ordering::Relaxed)
    }

    /// Set or clear one control bit and wake the render side.
    pub(crate) fn set_control_bit(&self, bit: u32, on: bool) {
        self.control
            .fetch_update(Ordering::AcqRel, Ordering::Relaxed, |word| {
                Some(if on { word | bit } else { word & !bit })
            })
            .ok();
        self.bump_request();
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

    /// Clear the playing bit only while the request generation still equals `gen`.
    ///
    /// The render side calls this at a natural end. A press that landed since `gen` aborts
    /// the clear inside the update, so the press keeps its playing bit.
    pub(crate) fn clear_playing_if_gen(&self, gen: u64) -> bool {
        let cleared = self
            .control
            .fetch_update(Ordering::AcqRel, Ordering::Relaxed, |word| {
                if self.request_gen.load(Ordering::Relaxed) == gen {
                    Some(word & !CONTROL_PLAYING)
                } else {
                    None
                }
            })
            .is_ok();
        if cleared {
            self.bump_request();
        }
        cleared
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

/// A weighted set of sources that together sound as one signal now.
#[derive(Clone, Copy)]
struct Blend {
    sources: [Source; MAX_BLEND_SOURCES],
    weights: [f32; MAX_BLEND_SOURCES],
    count: u8,
}

impl Blend {
    /// One source at full weight.
    fn single(source: Source) -> Self {
        Self {
            sources: [source; MAX_BLEND_SOURCES],
            weights: [1.0, 0.0, 0.0, 0.0],
            count: 1,
        }
    }

    /// Add one source with a weight, then renormalize so the weights sum to one.
    ///
    /// A source with the same version, gain, and position merges into its slot first. Pure
    /// switches keep every source at one position, so two versions need at most two slots.
    /// A full blend folds the weight into the largest surviving source of the same version
    /// and gain. Only with no such survivor does the smallest weight give way.
    fn add(&mut self, source: Source, weight: f32) {
        if weight <= 0.0 {
            return;
        }
        for slot in 0..self.count as usize {
            let existing = self.sources[slot];
            if existing.version == source.version
                && existing.gain.to_bits() == source.gain.to_bits()
                && existing.pos == source.pos
            {
                self.weights[slot] += weight;
                self.renormalize();
                return;
            }
        }
        if (self.count as usize) < MAX_BLEND_SOURCES {
            let slot = self.count as usize;
            self.sources[slot] = source;
            self.weights[slot] = weight;
            self.count += 1;
        } else if let Some(slot) = self.largest_same_version_slot(source) {
            self.weights[slot] += weight;
        } else {
            let mut smallest = 0usize;
            for index in 1..MAX_BLEND_SOURCES {
                if self.weights[index] < self.weights[smallest] {
                    smallest = index;
                }
            }
            if weight > self.weights[smallest] {
                self.sources[smallest] = source;
                self.weights[smallest] = weight;
            }
        }
        self.renormalize();
    }

    /// The largest-weight slot with the same version and gain as `source`, if any.
    fn largest_same_version_slot(&self, source: Source) -> Option<usize> {
        let mut best: Option<usize> = None;
        for slot in 0..self.count as usize {
            let existing = self.sources[slot];
            if existing.version == source.version
                && existing.gain.to_bits() == source.gain.to_bits()
                && best.is_none_or(|current| self.weights[slot] > self.weights[current])
            {
                best = Some(slot);
            }
        }
        best
    }

    /// Scale the weights so they sum to one.
    fn renormalize(&mut self) {
        let sum: f32 = self.weights[..self.count as usize].iter().sum();
        if sum > 0.0 {
            for slot in 0..self.count as usize {
                self.weights[slot] /= sum;
            }
        }
    }
}

/// The crossfade the render side is inside, if any.
struct Fade {
    from: Blend,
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
    seen_seek_gen: u64,
    playing_cached: bool,
    ended_local: bool,
}

impl EngineCore {
    /// Build a core for one device rate and channel count. The kernel table allocates here,
    /// outside every callback.
    pub(crate) fn new(shared: Arc<Shared>, device_rate: u32, device_channels: u16) -> Self {
        let device_rate = device_rate.max(1);
        let step = f64::from(crate::decode::TARGET_SAMPLE_RATE) / f64::from(device_rate);
        // Snapshot loop: generations first, then the state, then the generations again.
        // A request that lands during the reads changes a generation, and the retry reads
        // the state it published. Without the retry the new core could mark that request
        // seen without ever applying it.
        let (word, pos, seen_gen, seen_seek_gen) = loop {
            let gen_before = shared.request_gen.load(Ordering::Acquire);
            let seek_before = shared.seek_gen.load(Ordering::Relaxed);
            let word = shared.control_word();
            let pos = shared.position_frames.load(Ordering::Relaxed) as f64;
            let gen_after = shared.request_gen.load(Ordering::Acquire);
            let seek_after = shared.seek_gen.load(Ordering::Relaxed);
            if gen_before == gen_after && seek_before == seek_after {
                break (word, pos, gen_after, seek_after);
            }
        };
        let version = version_from_bit(word);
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
            seen_gen,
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
        let gen_at_start = self.shared.request_gen.load(Ordering::Acquire);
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
                if let Some(fade) = self.fade.take() {
                    self.pos = fade.to.pos;
                    self.version = fade.to.version;
                    self.gain = fade.to.gain;
                }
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
            let mut completed: Option<Source> = None;
            if let Some(fade) = &mut self.fade {
                for slot in 0..fade.from.count as usize {
                    fade.from.sources[slot].pos += self.step;
                }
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
            }
            let at_end = match &self.fade {
                Some(fade) => fade.to.pos >= length,
                None => self.pos >= length,
            };
            if at_end
                && !self.ended_local
                && self.shared.request_gen.load(Ordering::Acquire) == gen_at_start
            {
                self.ended_local = true;
                ended_now = true;
                self.shared.ended.store(true, Ordering::Relaxed);
                self.pos = self.pos.min(length);
                if let Some(fade) = &mut self.fade {
                    for slot in 0..fade.from.count as usize {
                        fade.from.sources[slot].pos = fade.from.sources[slot].pos.min(length);
                    }
                    fade.to.pos = fade.to.pos.min(length);
                }
            }
        }
        // A request that landed after the block started wins over both stores here. The
        // next block applies it. Without this guard a Play press at the end moment would
        // lose its playing bit and its seek to zero to this block end.
        let request_landed = self.shared.request_gen.load(Ordering::Acquire) != gen_at_start;
        if ended_now && !request_landed && self.shared.clear_playing_if_gen(gen_at_start) {
            self.playing_cached = false;
        }
        if !request_landed {
            let audible = match &self.fade {
                Some(fade) => fade.to.pos,
                None => self.pos,
            };
            let position = audible.floor().clamp(0.0, length) as u64;
            self.shared
                .position_frames
                .store(position, Ordering::Relaxed);
        }
    }

    /// The blend that sounds right now: the live fade mix, or the settled source.
    fn current_blend(&self) -> Blend {
        match &self.fade {
            Some(fade) => {
                let t = fade.done as f32 / fade.total.max(1) as f32;
                let mut blend = fade.from;
                for slot in 0..blend.count as usize {
                    blend.weights[slot] *= 1.0 - t;
                }
                blend.add(fade.to, t);
                blend
            }
            None => Blend::single(Source {
                version: self.version,
                pos: self.pos,
                gain: self.gain,
            }),
        }
    }

    /// Fold the latest control request into the local sources, once per block.
    fn sync_requests(&mut self) {
        let gen = self.shared.request_gen.load(Ordering::Acquire);
        if gen == self.seen_gen {
            return;
        }
        self.seen_gen = gen;
        let word = self.shared.control_word();
        self.playing_cached = word & CONTROL_PLAYING != 0;
        let length = self.shared.length_frames as f64;
        let target_version = version_from_bit(word);
        let matching = word & CONTROL_MATCHING != 0;
        let seek_gen = self.shared.seek_gen.load(Ordering::Relaxed);
        let seek_changed = seek_gen != self.seen_seek_gen;
        self.seen_seek_gen = seek_gen;
        let current_pos = match &self.fade {
            Some(fade) => fade.to.pos,
            None => self.pos,
        };
        let target = Source {
            version: target_version,
            pos: if seek_changed {
                f64::from_bits(self.shared.seek_pos_bits.load(Ordering::Relaxed)).clamp(0.0, length)
            } else {
                current_pos
            },
            gain: self.shared.gain_for(target_version, matching),
        };
        if target.pos < length {
            self.ended_local = false;
            self.shared.ended.store(false, Ordering::Relaxed);
        }
        let silent = self.envelope == 0.0 && !self.playing_cached;
        if silent {
            self.pos = target.pos;
            self.version = target.version;
            self.gain = target.gain;
            self.fade = None;
            self.ended_local = target.pos >= length;
            return;
        }
        let unchanged = match &self.fade {
            Some(fade) => {
                !seek_changed
                    && fade.to.version == target.version
                    && fade.to.gain.to_bits() == target.gain.to_bits()
                    && fade.to.pos == target.pos
            }
            None => {
                !seek_changed
                    && self.version == target.version
                    && self.gain.to_bits() == target.gain.to_bits()
            }
        };
        if unchanged {
            return;
        }
        self.fade = Some(Fade {
            from: self.current_blend(),
            to: target,
            done: 0,
            total: self.ramp_frames.max(1),
        });
    }

    /// Render one device frame into `frame`, which holds exactly the device channels.
    fn render_frame(&mut self, frame: &mut [f32]) {
        if let Some(fade) = &self.fade {
            let t = ((fade.done + 1) as f32 / fade.total as f32).min(1.0);
            let mut mixed = [0f32; MAX_CHANNELS];
            for slot in 0..fade.from.count as usize {
                let source = fade.from.sources[slot];
                let mut values = [0f32; MAX_CHANNELS];
                let count = self.sample_at(source.version, source.pos, &mut values);
                let weight = fade.from.weights[slot] * source.gain * (1.0 - t);
                for (index, value) in mixed.iter_mut().enumerate() {
                    *value += weight * channel_value(&values, count, index, self.device_channels);
                }
            }
            let mut to_values = [0f32; MAX_CHANNELS];
            let to_count = self.sample_at(fade.to.version, fade.to.pos, &mut to_values);
            for (index, slot) in frame.iter_mut().enumerate() {
                let b =
                    channel_value(&to_values, to_count, index, self.device_channels) * fade.to.gain;
                let from_value = if index < MAX_CHANNELS {
                    mixed[index]
                } else {
                    0.0
                };
                *slot = (from_value + b * t) * self.envelope;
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
fn version_from_bit(word: u32) -> VersionId {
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
