// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
//! The compare player core: play the decoded input and the restored output side by side.
//!
//! A [`Session`] holds both versions as 44.1 kHz f32 buffers. The input buffer comes from the
//! same decode path as a restore, so the ear hears what the model heard. An Opus output
//! decodes at 48 kHz and the decode path resamples it to 44.1 kHz.
//!
//! Alignment: both buffers start at sample zero of the same timeline. The decode path drops
//! encoder delay, Opus pre-skip, and trailing padding, and applies edit lists. The session
//! length is the longer version. The shorter version plays silence past its end.
//!
//! This module is the Rust part of ticket 23. A later lane adds the Tauri commands and the
//! screen. The render core needs no sound device, so tests drive it through a null sink.

mod device;
mod engine;
mod loudness;

pub use device::{DeviceError, DeviceInfo};
pub use engine::EngineCore;
pub use loudness::{integrated_loudness, loudness_match, LoudnessMatch};

use std::fmt;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

use crate::decode::{
    decode_file_with_sha256_and_cancel, AudioBuffer, DecodeError, DecodeErrorKind,
    DecodeWithHashError, TARGET_SAMPLE_RATE,
};

use device::AttachedDevice;
use engine::{Shared, CONTROL_MATCHING, CONTROL_PLAYING, CONTROL_VERSION_B};

/// One of the two versions in a session. A is the input. B is the restored output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VersionId {
    /// The decoded input file.
    A,
    /// The restored output file.
    B,
}

/// The planar channels of one decoded version at the target rate, shared with the player.
pub type SharedPlanes = Arc<Vec<Vec<f32>>>;

impl VersionId {
    /// The other version.
    pub fn other(self) -> Self {
        match self {
            VersionId::A => VersionId::B,
            VersionId::B => VersionId::A,
        }
    }
}

/// One stage of a load, in the order the load runs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadStage {
    /// Existence, hash, and header budget checks.
    CheckingFiles,
    /// Decode the input file to 44.1 kHz.
    DecodingInput,
    /// Decode the output file to 44.1 kHz.
    DecodingOutput,
    /// Measure the integrated loudness of both versions.
    MeasuringLoudness,
}

/// Why a compare session did not load. Each variant names its file where one applies.
#[derive(Debug)]
pub enum LoadError {
    /// The input file is not there.
    InputMissing { path: PathBuf },
    /// The output file is not there.
    OutputMissing { path: PathBuf },
    /// The input SHA-256 differs from the history row.
    InputChanged {
        path: PathBuf,
        expected: String,
        actual: String,
    },
    /// The pair of buffers would exceed the memory budget.
    TooLong {
        path: PathBuf,
        estimated_bytes: u64,
        budget_bytes: u64,
    },
    /// One file did not decode. The reason comes from the decoder.
    /// The stage names the side: DecodingInput or DecodingOutput.
    DecodeFailed {
        path: PathBuf,
        stage: LoadStage,
        reason: String,
    },
    /// The caller cancelled at this stage.
    Cancelled { stage: LoadStage },
    /// The request itself is invalid, without a file to blame.
    InvalidRequest { reason: String },
}

impl fmt::Display for LoadError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoadError::InputMissing { path } => {
                write!(formatter, "input file missing: {}", path.display())
            }
            LoadError::OutputMissing { path } => {
                write!(formatter, "output file missing: {}", path.display())
            }
            LoadError::InputChanged {
                path,
                expected,
                actual,
            } => write!(
                formatter,
                "input file changed: {} (expected {expected}, found {actual})",
                path.display()
            ),
            LoadError::TooLong {
                path,
                estimated_bytes,
                budget_bytes,
            } => {
                if path.as_os_str().is_empty() {
                    write!(
                        formatter,
                        "compare pair too long: {estimated_bytes} bytes over a {budget_bytes} byte budget"
                    )
                } else {
                    write!(
                        formatter,
                        "compare pair too long at {}: {estimated_bytes} bytes over a {budget_bytes} byte budget",
                        path.display()
                    )
                }
            }
            LoadError::DecodeFailed { path, reason, .. } => {
                write!(formatter, "decode failed for {}: {reason}", path.display())
            }
            LoadError::Cancelled { stage } => write!(formatter, "load cancelled at {stage:?}"),
            LoadError::InvalidRequest { reason } => write!(formatter, "invalid request: {reason}"),
        }
    }
}

impl std::error::Error for LoadError {}

/// The largest default memory budget, in bytes: 2 GiB.
pub const MAX_MEMORY_BUDGET_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// The smallest default memory budget, in bytes: 128 MiB.
pub const MIN_MEMORY_BUDGET_BYTES: u64 = 128 * 1024 * 1024;

/// The default budget for one free-memory reading.
///
/// The budget is one quarter of the free memory, clamped between
/// [`MIN_MEMORY_BUDGET_BYTES`] and [`MAX_MEMORY_BUDGET_BYTES`]. One quarter leaves room for
/// the operating system and for a restore beside the player. The cap refuses a pair of
/// 60-minute stereo signals (about 2.5 GB) as over-limit instead of paging.
pub fn default_budget_for_available(available_bytes: u64) -> u64 {
    (available_bytes / 4).clamp(MIN_MEMORY_BUDGET_BYTES, MAX_MEMORY_BUDGET_BYTES)
}

/// The default memory budget from the free memory of this machine now.
pub fn default_memory_budget_bytes() -> u64 {
    default_budget_for_available(available_memory_bytes())
}

/// The free memory of this machine now, in bytes.
pub fn available_memory_bytes() -> u64 {
    let mut system = sysinfo::System::new();
    system.refresh_memory();
    system.available_memory()
}

/// The largest compare budget beside a running batch, in bytes: 1 GiB.
pub const MAX_BESIDE_BATCH_BUDGET_BYTES: u64 = 1024 * 1024 * 1024;

/// The compare budget for one free-memory reading while a batch
/// runs. The budget is one eighth of the free memory, clamped
/// between [`MIN_MEMORY_BUDGET_BYTES`] and
/// [`MAX_BESIDE_BATCH_BUDGET_BYTES`], and never above the present
/// default rule. The batch keeps its own chunk reservation, so the
/// pair takes the smaller share.
pub fn budget_beside_batch_for_available(available_bytes: u64) -> u64 {
    let eighth =
        (available_bytes / 8).clamp(MIN_MEMORY_BUDGET_BYTES, MAX_BESIDE_BATCH_BUDGET_BYTES);
    default_budget_for_available(available_bytes).min(eighth)
}

/// The compare budget beside a running batch, from the free memory
/// of this machine now.
pub fn default_budget_beside_batch() -> u64 {
    budget_beside_batch_for_available(available_memory_bytes())
}

/// The f32 bytes one decoded buffer holds.
fn buffer_bytes(buffer: &AudioBuffer) -> u64 {
    let samples = buffer.frames() as u64 * buffer.channel_count() as u64;
    samples.saturating_mul(4)
}

/// What one load needs. The hashes come from the history row of the finished job.
#[derive(Debug, Clone)]
pub struct LoadRequest {
    /// The input file at its original path.
    pub input_path: PathBuf,
    /// The restored output file.
    pub output_path: PathBuf,
    /// The input SHA-256 from the history row. `None` skips the changed check.
    /// The output file at its path plays as it is. A changed output
    /// has no refusal, because the user may edit its tags.
    pub expected_input_sha256: Option<String>,
    /// Whether volume matching starts on.
    pub volume_matching: bool,
    /// The memory budget in bytes. `None` reads the default for this machine.
    pub memory_budget_bytes: Option<u64>,
    /// The display name of version A. Default: `Before`.
    pub label_a: Option<String>,
    /// The display name of version B. Default: `After`.
    pub label_b: Option<String>,
    /// The version ticket 32 will call X. Stored only. Blind mode is not built here.
    pub x_version: Option<VersionId>,
}

impl LoadRequest {
    /// A request for one pair, with volume matching on and no hash checks.
    pub fn new(input_path: impl Into<PathBuf>, output_path: impl Into<PathBuf>) -> Self {
        Self {
            input_path: input_path.into(),
            output_path: output_path.into(),
            expected_input_sha256: None,
            volume_matching: true,
            memory_budget_bytes: None,
            label_a: None,
            label_b: None,
            x_version: None,
        }
    }
}

/// Options for a session built from buffers a caller already decoded.
#[derive(Debug, Clone)]
pub struct BufferOptions {
    /// Whether volume matching starts on.
    pub volume_matching: bool,
    /// The memory budget in bytes. `None` reads the default for this machine.
    pub memory_budget_bytes: Option<u64>,
    /// The display name of version A. Default: `Before`.
    pub label_a: Option<String>,
    /// The display name of version B. Default: `After`.
    pub label_b: Option<String>,
    /// The version ticket 32 will call X. Stored only. Blind mode is not built here.
    pub x_version: Option<VersionId>,
}

impl Default for BufferOptions {
    fn default() -> Self {
        Self {
            volume_matching: true,
            memory_budget_bytes: None,
            label_a: None,
            label_b: None,
            x_version: None,
        }
    }
}

impl fmt::Debug for Session {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Session")
            .field("state", &self.state())
            .field("labels", &self.labels())
            .field("x_version", &self.x_version)
            .finish()
    }
}

/// The cheap snapshot a screen polls about ten times each second.
///
/// The call reads atomics only. It takes no lock and allocates nothing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct State {
    /// The position on the 44.1 kHz timeline, in frames.
    pub position_frames: u64,
    /// The session length in frames: the longer version.
    pub length_frames: u64,
    /// Whether playback is running.
    pub playing: bool,
    /// Whether playback reached the end of the longer version.
    pub ended: bool,
    /// The selected version. A switch updates it at once.
    pub active_version: VersionId,
    /// Whether volume matching is on.
    pub volume_matching: bool,
    /// The offset in decibels on the louder version. Zero when matching is off or nothing
    /// measured. The screen shows this value. It never changes a file.
    pub offset_db: f64,
    /// The integrated loudness of version A in LUFS. `None` means no loudness.
    pub loudness_a_db: Option<f64>,
    /// The integrated loudness of version B in LUFS. `None` means no loudness.
    pub loudness_b_db: Option<f64>,
    /// Whether the device stream reported an error.
    pub device_error: bool,
    /// The buffer sample rate in Hertz. Always 44100.
    pub sample_rate: u32,
}

/// The parts of one session, before the shared state exists.
struct BuildParts {
    input: AudioBuffer,
    output: AudioBuffer,
    volume_matching: bool,
    label_a: Option<String>,
    label_b: Option<String>,
    x_version: Option<VersionId>,
    loudness_a_db: Option<f64>,
    loudness_b_db: Option<f64>,
}

/// One loaded compare pair, with playback control and an optional device stream.
///
/// Threading: control methods take `&self` and write atomics. Attach and detach take
/// `&mut self`. The render core runs on the device thread (or on a test thread through
/// [`Session::engine_for`]). One render core at a time may drive a session.
pub struct Session {
    shared: Arc<Shared>,
    device: Option<AttachedDevice>,
    label_a: String,
    label_b: String,
    x_version: Option<VersionId>,
}

impl Session {
    /// Load one pair from files. `on_stage` hears each stage. `cancel` stops the load.
    ///
    /// The header probe reads the container length before any full decode and refuses a
    /// stated length past the budget there. A container that states no length skips that
    /// refusal. Its decode then stops at a frame cap from the budget, and a post-decode
    /// check covers the pair sum in every case. The SHA-256 of each file comes from the
    /// bytes its decode reads, so a file swapped after any check still reports changed.
    pub fn load(
        request: &LoadRequest,
        cancel: &AtomicBool,
        on_stage: &dyn Fn(LoadStage),
    ) -> Result<Self, LoadError> {
        let budget = request
            .memory_budget_bytes
            .unwrap_or_else(default_memory_budget_bytes);

        on_stage(LoadStage::CheckingFiles);
        check_cancel(cancel, LoadStage::CheckingFiles)?;
        if !request.input_path.is_file() {
            return Err(LoadError::InputMissing {
                path: request.input_path.clone(),
            });
        }
        if !request.output_path.is_file() {
            return Err(LoadError::OutputMissing {
                path: request.output_path.clone(),
            });
        }
        let input_probe = probe_header(&request.input_path);
        let output_probe = probe_header(&request.output_path);
        let mut estimated_total = 0u64;
        for (path, probe) in [
            (&request.input_path, &input_probe),
            (&request.output_path, &output_probe),
        ] {
            if let Some(estimated) = probe.as_ref().and_then(|probe| probe.stated_bytes) {
                if estimated > budget {
                    return Err(LoadError::TooLong {
                        path: path.clone(),
                        estimated_bytes: estimated,
                        budget_bytes: budget,
                    });
                }
                estimated_total = estimated_total.saturating_add(estimated);
            }
        }
        if estimated_total > budget {
            return Err(LoadError::TooLong {
                path: request.input_path.clone(),
                estimated_bytes: estimated_total,
                budget_bytes: budget,
            });
        }
        let input_channels = input_probe.map_or(2, |probe| probe.channels.max(1));
        let output_channels = output_probe.map_or(2, |probe| probe.channels.max(1));

        on_stage(LoadStage::DecodingInput);
        check_cancel(cancel, LoadStage::DecodingInput)?;
        let input = decode_one(DecodeOne {
            path: &request.input_path,
            cancel,
            stage: LoadStage::DecodingInput,
            expected_sha256: request.expected_input_sha256.as_deref(),
            frame_limit: frame_limit_for_budget(budget, input_channels),
            channels: input_channels,
            budget_bytes: budget,
        })?;

        on_stage(LoadStage::DecodingOutput);
        check_cancel(cancel, LoadStage::DecodingOutput)?;
        // The output gets only the budget the input left. The input buffer stays alive
        // through this decode, so a full second budget here would triple the pair peak.
        let remaining = budget.saturating_sub(buffer_bytes(&input));
        let output = decode_one(DecodeOne {
            path: &request.output_path,
            cancel,
            stage: LoadStage::DecodingOutput,
            expected_sha256: None,
            frame_limit: frame_limit_for_budget(remaining, output_channels),
            channels: output_channels,
            budget_bytes: budget,
        })?;

        let decoded_bytes = buffer_bytes(&input).saturating_add(buffer_bytes(&output));
        if decoded_bytes > budget {
            return Err(LoadError::TooLong {
                path: request.input_path.clone(),
                estimated_bytes: decoded_bytes,
                budget_bytes: budget,
            });
        }

        on_stage(LoadStage::MeasuringLoudness);
        check_cancel(cancel, LoadStage::MeasuringLoudness)?;
        let loudness_a =
            loudness::integrated_loudness_with_cancel(&input, cancel).map_err(|_| {
                LoadError::Cancelled {
                    stage: LoadStage::MeasuringLoudness,
                }
            })?;
        let loudness_b =
            loudness::integrated_loudness_with_cancel(&output, cancel).map_err(|_| {
                LoadError::Cancelled {
                    stage: LoadStage::MeasuringLoudness,
                }
            })?;

        Ok(Self::build(BuildParts {
            input,
            output,
            volume_matching: request.volume_matching,
            label_a: request.label_a.clone(),
            label_b: request.label_b.clone(),
            x_version: request.x_version,
            loudness_a_db: loudness_a,
            loudness_b_db: loudness_b,
        }))
    }

    /// Build a session from buffers a caller already decoded.
    ///
    /// A buffer at another rate is resampled to 44.1 kHz through the decode resampler. An
    /// empty version refuses. A pair past the budget refuses as [`LoadError::TooLong`].
    pub fn from_buffers(
        input: AudioBuffer,
        output: AudioBuffer,
        options: BufferOptions,
    ) -> Result<Self, LoadError> {
        if input.frames() == 0 || output.frames() == 0 {
            return Err(LoadError::InvalidRequest {
                reason: "a compare version holds no frames".to_string(),
            });
        }
        let budget = options
            .memory_budget_bytes
            .unwrap_or_else(default_memory_budget_bytes);
        // Judge the budget from the frame counts before any resample copy exists.
        let decoded_bytes =
            estimated_buffer_bytes(&input).saturating_add(estimated_buffer_bytes(&output));
        if decoded_bytes > budget {
            return Err(LoadError::TooLong {
                path: PathBuf::new(),
                estimated_bytes: decoded_bytes,
                budget_bytes: budget,
            });
        }
        let input = if input.sample_rate() == TARGET_SAMPLE_RATE {
            input
        } else {
            input.resample_to(TARGET_SAMPLE_RATE)
        };
        let output = if output.sample_rate() == TARGET_SAMPLE_RATE {
            output
        } else {
            output.resample_to(TARGET_SAMPLE_RATE)
        };
        let never = AtomicBool::new(false);
        let loudness_a = loudness::integrated_loudness_with_cancel(&input, &never).unwrap_or(None);
        let loudness_b = loudness::integrated_loudness_with_cancel(&output, &never).unwrap_or(None);
        Ok(Self::build(BuildParts {
            input,
            output,
            volume_matching: options.volume_matching,
            label_a: options.label_a,
            label_b: options.label_b,
            x_version: options.x_version,
            loudness_a_db: loudness_a,
            loudness_b_db: loudness_b,
        }))
    }

    /// Assemble the shared state both sides read.
    fn build(parts: BuildParts) -> Self {
        let BuildParts {
            input,
            output,
            volume_matching,
            label_a,
            label_b,
            x_version,
            loudness_a_db,
            loudness_b_db,
        } = parts;
        let matched = loudness_match(loudness_a_db, loudness_b_db);
        let planes_a = Arc::new(input.into_channels());
        let planes_b = Arc::new(output.into_channels());
        let frames_a = planes_a.first().map_or(0, Vec::len) as u64;
        let frames_b = planes_b.first().map_or(0, Vec::len) as u64;
        let shared = Arc::new(Shared {
            version_a: planes_a,
            version_b: planes_b,
            frames_a,
            frames_b,
            length_frames: frames_a.max(frames_b),
            loudness_a_db,
            loudness_b_db,
            matched_gain_a: matched.gain_a as f32,
            matched_gain_b: matched.gain_b as f32,
            offset_db: matched.offset_db,
            ended: AtomicBool::new(false),
            device_error: AtomicBool::new(false),
            control: std::sync::atomic::AtomicU64::new(if volume_matching {
                CONTROL_MATCHING
            } else {
                0
            }),
            seek_pos_bits: std::sync::atomic::AtomicU64::new(0.0f64.to_bits()),
            seek_gen: std::sync::atomic::AtomicU64::new(0),
            position_frames: std::sync::atomic::AtomicU64::new(0),
            callback_count: std::sync::atomic::AtomicU64::new(0),
        });
        Self {
            shared,
            device: None,
            label_a: label_a.unwrap_or_else(|| "Before".to_string()),
            label_b: label_b.unwrap_or_else(|| "After".to_string()),
            x_version,
        }
    }
}

impl Session {
    /// Start playback. At the end, playback restarts from zero.
    ///
    /// With no device stream attached this only sets the render state. Call
    /// [`Session::attach_device`] for sound. A stream start failure returns
    /// [`DeviceError::StartFailed`] and sets the device error flag in the state.
    pub fn play(&self) -> Result<(), DeviceError> {
        self.mark_playing();
        self.start_stream()
    }

    /// Start the attached stream with no motion of the playing bit.
    /// The stream renders silence while the bit reads paused, so a
    /// caller can start early and set the bit later, in one lock hold
    /// with its own state check.
    pub fn start_stream(&self) -> Result<(), DeviceError> {
        if let Some(device) = &self.device {
            if let Err(error) = device.start_if_needed() {
                self.shared.device_error.store(true, Ordering::Relaxed);
                return Err(error);
            }
        }
        Ok(())
    }

    /// Set the playing bit with no device call. A session at its end
    /// restarts at zero first, as in [`Session::play`].
    pub fn mark_playing(&self) {
        if self.shared.ended.load(Ordering::Relaxed)
            || self.shared.position_frames.load(Ordering::Relaxed) >= self.shared.length_frames
        {
            self.seek_to(0);
        }
        self.shared.set_control_bit(CONTROL_PLAYING, true);
    }

    /// Pause playback. The render core ramps to silence over 5 ms at the paused position.
    pub fn pause(&self) -> Result<(), DeviceError> {
        self.shared.set_control_bit(CONTROL_PLAYING, false);
        Ok(())
    }

    /// Seek to one frame on the 44.1 kHz timeline. The target clamps to the length.
    ///
    /// A seek to the length is the end. Play after it restarts at zero.
    pub fn seek_to(&self, frame: u64) {
        let target = frame.min(self.shared.length_frames);
        self.shared
            .seek_pos_bits
            .store((target as f64).to_bits(), Ordering::Relaxed);
        self.shared.seek_gen.fetch_add(1, Ordering::AcqRel);
        self.shared
            .ended
            .store(target >= self.shared.length_frames, Ordering::Relaxed);
        self.shared.position_frames.store(target, Ordering::Relaxed);
        // The generation bump in the control word publishes this seek last.
        self.shared.bump_gen();
    }

    /// Seek by a signed frame delta from the shown position. The result clamps.
    pub fn seek_by(&self, delta_frames: i64) {
        let current = self.shared.position_frames.load(Ordering::Relaxed);
        let target =
            (current as i128 + delta_frames as i128).clamp(0, self.shared.length_frames as i128);
        self.seek_to(target as u64);
    }

    /// Select one version at the same sample index. The first changed sample lands in the
    /// next render block. A 512-frame device buffer bounds that block to about 12 ms.
    pub fn switch_to(&self, version: VersionId) {
        let want_b = version == VersionId::B;
        let is_b = self.shared.control_word() & CONTROL_VERSION_B != 0;
        if want_b != is_b {
            self.shared.set_control_bit(CONTROL_VERSION_B, want_b);
        }
    }

    /// Select the other version.
    pub fn switch(&self) {
        let current = self.state().active_version;
        self.switch_to(current.other());
    }

    /// Turn volume matching on or off. The change ramps during playback.
    pub fn set_volume_matching(&self, on: bool) {
        self.shared.apply_matching(on);
    }

    /// The cheap state snapshot for a screen. Reads atomics only.
    pub fn state(&self) -> State {
        let word = self.shared.control_word();
        let matching = word & CONTROL_MATCHING != 0;
        State {
            position_frames: self
                .shared
                .position_frames
                .load(Ordering::Relaxed)
                .min(self.shared.length_frames),
            length_frames: self.shared.length_frames,
            playing: word & CONTROL_PLAYING != 0,
            ended: self.shared.ended.load(Ordering::Relaxed),
            active_version: if word & CONTROL_VERSION_B != 0 {
                VersionId::B
            } else {
                VersionId::A
            },
            volume_matching: matching,
            offset_db: if matching { self.shared.offset_db } else { 0.0 },
            loudness_a_db: self.shared.loudness_a_db,
            loudness_b_db: self.shared.loudness_b_db,
            device_error: self.shared.device_error.load(Ordering::Relaxed),
            sample_rate: TARGET_SAMPLE_RATE,
        }
    }

    /// A render core for one sink. Tests drive it with a null sink. The device stream owns
    /// its own core.
    pub fn engine_for(&self, device_rate: u32, device_channels: u16) -> EngineCore {
        EngineCore::new(self.shared.clone(), device_rate, device_channels)
    }

    /// The frame counts of both versions: input first, output second.
    pub fn lengths(&self) -> (u64, u64) {
        (self.shared.frames_a, self.shared.frames_b)
    }

    /// The display names of both versions.
    pub fn labels(&self) -> (&str, &str) {
        (&self.label_a, &self.label_b)
    }

    /// The two planar buffers at the target rate, shared without a copy.
    /// The handles keep the audio alive after a close.
    pub fn spectrogram_planes(&self) -> (SharedPlanes, SharedPlanes) {
        (self.shared.version_a.clone(), self.shared.version_b.clone())
    }

    /// The version a blind-mode caller named X, when it named one. Ticket 32 builds the mode.
    pub fn x_version(&self) -> Option<VersionId> {
        self.x_version
    }

    /// How many device callbacks ran. Tests and the manual smoke run read it. Null-sink
    /// renders do not count.
    pub fn callback_count(&self) -> u64 {
        self.shared.callback_count.load(Ordering::Relaxed)
    }
}

/// The f32 bytes one buffer holds after the resample to the target rate.
fn estimated_buffer_bytes(buffer: &AudioBuffer) -> u64 {
    let frames = frames_at_target_rate(buffer.frames() as u64, buffer.sample_rate());
    frames
        .saturating_mul(buffer.channel_count() as u64)
        .saturating_mul(4)
}

/// The frame count at the target rate for one native frame count, rounded up.
fn frames_at_target_rate(frames: u64, sample_rate: u32) -> u64 {
    let rate = u128::from(sample_rate.max(1));
    let target = u128::from(TARGET_SAMPLE_RATE);
    let scaled = (u128::from(frames) * target).div_ceil(rate);
    u64::try_from(scaled).unwrap_or(u64::MAX)
}

/// The per-file frame cap a byte budget allows for one channel count.
fn frame_limit_for_budget(budget_bytes: u64, channels: usize) -> u64 {
    budget_bytes / (4 * channels.max(1) as u64)
}

/// The cancelled error for one load stage.
fn check_cancel(cancel: &AtomicBool, stage: LoadStage) -> Result<(), LoadError> {
    if cancel.load(Ordering::Relaxed) {
        Err(LoadError::Cancelled { stage })
    } else {
        Ok(())
    }
}

/// One file decode with its hash check and its frame cap.
struct DecodeOne<'a> {
    path: &'a Path,
    cancel: &'a AtomicBool,
    stage: LoadStage,
    expected_sha256: Option<&'a str>,
    frame_limit: u64,
    channels: usize,
    budget_bytes: u64,
}

/// Decode one file through the restore decode path.
///
/// The hash covers the bytes this decode reads. A mismatch against the expected hash reads
/// as the changed error for this file. A frame limit stop reads as [`LoadError::TooLong`].
fn decode_one(task: DecodeOne) -> Result<AudioBuffer, LoadError> {
    let (buffer, actual) =
        decode_file_with_sha256_and_cancel(task.path, task.cancel, Some(task.frame_limit))
            .map_err(|error: DecodeWithHashError| {
                map_decode_error(
                    task.path,
                    error.error(),
                    task.stage,
                    task.channels,
                    task.budget_bytes,
                )
            })?;
    // The decode refuses a zero-frame result. Guard the load as well, so a silent pair can
    // never reach a session through any decode path.
    if buffer.frames() == 0 {
        return Err(LoadError::DecodeFailed {
            path: task.path.to_path_buf(),
            stage: task.stage,
            reason: "the file decodes to no audio frames".to_string(),
        });
    }
    if let Some(expected) = task.expected_sha256 {
        if !actual.eq_ignore_ascii_case(expected) {
            return Err(LoadError::InputChanged {
                path: task.path.to_path_buf(),
                expected: expected.to_string(),
                actual,
            });
        }
    }
    Ok(buffer)
}

/// Map one decode failure to the load error for its stage.
fn map_decode_error(
    path: &Path,
    error: &DecodeError,
    stage: LoadStage,
    channels: usize,
    budget_bytes: u64,
) -> LoadError {
    match error.kind() {
        DecodeErrorKind::Cancelled => LoadError::Cancelled { stage },
        DecodeErrorKind::FrameLimit => {
            let seen = error.frames_seen_at_target_rate().unwrap_or(0);
            let estimated = seen
                .saturating_mul(channels as u64)
                .saturating_mul(4)
                .max(budget_bytes.saturating_add(1));
            LoadError::TooLong {
                path: path.to_path_buf(),
                estimated_bytes: estimated,
                budget_bytes,
            }
        }
        _ => LoadError::DecodeFailed {
            path: path.to_path_buf(),
            stage,
            reason: error.reason().to_string(),
        },
    }
}

/// What one container header states about its first audio track.
struct HeaderProbe {
    /// The channel count the header names.
    channels: usize,
    /// The f32 bytes at 44.1 kHz when the container states a length. `None` when it does not.
    stated_bytes: Option<u64>,
}

/// Probe one container header before any full decode.
///
/// `stated_bytes` holds a value only when the container states a duration or a frame count.
/// A container that states no length gives `None` there. The capped decode enforces the
/// budget for that case. A probe failure returns `None` as a whole, and the decode that
/// follows then reports its own typed error.
fn probe_header(path: &Path) -> Option<HeaderProbe> {
    let file = File::open(path).ok()?;
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(extension) = path.extension().and_then(|value| value.to_str()) {
        hint.with_extension(extension);
    }
    let format = symphonia::default::get_probe()
        .probe(
            &hint,
            stream,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .ok()?;
    let track = format.default_track(TrackType::Audio)?;
    let params = track.codec_params.as_ref()?;
    let audio = params.audio()?;
    let channels = audio.channels.as_ref().map_or(0, |value| value.count());
    if channels == 0 {
        return None;
    }
    let factor = track
        .time_base
        .map(|base| f64::from(base.numer.get()) / f64::from(base.denom.get()));
    let stated_seconds = match (track.duration, factor) {
        (Some(duration), Some(factor)) => Some(duration.get() as f64 * factor),
        _ => match (track.num_frames, factor) {
            (Some(frames), Some(factor)) => Some(frames as f64 * factor),
            _ => None,
        },
    };
    let stated_bytes = stated_seconds.and_then(|seconds| {
        if !seconds.is_finite() || seconds < 0.0 {
            return None;
        }
        let bytes = seconds * f64::from(TARGET_SAMPLE_RATE) * channels as f64 * 4.0;
        Some(if bytes >= u64::MAX as f64 {
            u64::MAX
        } else {
            bytes.ceil() as u64
        })
    });
    Some(HeaderProbe {
        channels,
        stated_bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_beside_batch_budget_is_one_eighth_capped_at_one_gib() {
        let gib = 1024 * 1024 * 1024;
        assert_eq!(
            budget_beside_batch_for_available(32 * gib),
            gib,
            "the cap wins on a large machine"
        );
        assert_eq!(
            budget_beside_batch_for_available(8 * gib),
            gib,
            "one eighth of 8 GiB is the cap"
        );
        assert_eq!(
            budget_beside_batch_for_available(4 * gib),
            512 * 1024 * 1024,
            "one eighth of 4 GiB"
        );
        assert_eq!(
            budget_beside_batch_for_available(0),
            MIN_MEMORY_BUDGET_BYTES,
            "the floor wins on a tiny reading"
        );
        for available in [0, gib / 2, 2 * gib, 16 * gib, 64 * gib] {
            assert!(
                budget_beside_batch_for_available(available)
                    <= default_budget_for_available(available),
                "beside batch never passes the present rule at {available}"
            );
        }
    }

    #[test]
    fn the_budget_clamps_to_its_whole_range() {
        assert_eq!(default_budget_for_available(0), MIN_MEMORY_BUDGET_BYTES);
        assert_eq!(
            default_budget_for_available(4 * MIN_MEMORY_BUDGET_BYTES),
            MIN_MEMORY_BUDGET_BYTES
        );
        assert_eq!(
            default_budget_for_available(8 * 1024 * 1024 * 1024),
            2 * 1024 * 1024 * 1024
        );
        assert_eq!(
            default_budget_for_available(64 * 1024 * 1024 * 1024),
            MAX_MEMORY_BUDGET_BYTES
        );
    }

    #[test]
    fn a_probe_reads_a_wav_header_length() {
        let dir = std::env::temp_dir().join(format!("melomae-probe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("one.wav");
        let signal = [vec![0.25f32; 44_100], vec![0.25f32; 44_100]];
        let interleaved: Vec<f32> = signal[0]
            .iter()
            .zip(&signal[1])
            .flat_map(|(a, b)| [*a, *b])
            .collect();
        let data_len = (interleaved.len() * 4) as u32;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        for field in [16u32, 3 | (2 << 16), 44_100, 44_100 * 8, 8 | (32 << 16)] {
            bytes.extend_from_slice(&field.to_le_bytes());
        }
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        for sample in &interleaved {
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
        std::fs::write(&path, &bytes).unwrap();
        let probe = probe_header(&path).expect("the header probes");
        assert_eq!(probe.channels, 2);
        let estimated = probe.stated_bytes.expect("the header states one second");
        assert!(
            (44_100u64 * 2 * 4..=44_100u64 * 2 * 4 + 8).contains(&estimated),
            "{estimated}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
