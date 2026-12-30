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
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use sha2::{Digest, Sha256};
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

use crate::decode::{decode_file_with_cancel, AudioBuffer, DecodeErrorKind, TARGET_SAMPLE_RATE};

use device::AttachedDevice;
use engine::Shared;

/// One of the two versions in a session. A is the input. B is the restored output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VersionId {
    /// The decoded input file.
    A,
    /// The restored output file.
    B,
}

impl VersionId {
    /// The other version.
    pub fn other(self) -> Self {
        match self {
            VersionId::A => VersionId::B,
            VersionId::B => VersionId::A,
        }
    }

    /// The atomic byte that names this version.
    pub(crate) fn as_u8(self) -> u8 {
        match self {
            VersionId::A => 0,
            VersionId::B => 1,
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
    /// The output SHA-256 differs from the hash the caller supplied.
    ///
    /// The history row holds no output hash today. This variant fires only when a caller
    /// supplies one to prove the output with.
    OutputChanged {
        path: PathBuf,
        expected: String,
        actual: String,
    },
    /// The pair of buffers would pass the memory budget.
    TooLong {
        path: PathBuf,
        estimated_bytes: u64,
        budget_bytes: u64,
    },
    /// One file did not decode. The reason comes from the decoder.
    DecodeFailed { path: PathBuf, reason: String },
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
            LoadError::OutputChanged {
                path,
                expected,
                actual,
            } => write!(
                formatter,
                "output file changed: {} (expected {expected}, found {actual})",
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
            LoadError::DecodeFailed { path, reason } => {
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
    let mut system = sysinfo::System::new();
    system.refresh_memory();
    default_budget_for_available(system.available_memory())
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
    pub expected_input_sha256: Option<String>,
    /// The output SHA-256, when a caller can prove one. `None` skips the changed check.
    pub expected_output_sha256: Option<String>,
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
            expected_output_sha256: None,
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
    /// pair past the budget there. A post-decode check covers containers that state no
    /// length.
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
        if let Some(expected) = &request.expected_input_sha256 {
            let actual = hash_file(&request.input_path, cancel, LoadStage::CheckingFiles)?;
            if !actual.eq_ignore_ascii_case(expected) {
                return Err(LoadError::InputChanged {
                    path: request.input_path.clone(),
                    expected: expected.clone(),
                    actual,
                });
            }
        }
        if let Some(expected) = &request.expected_output_sha256 {
            let actual = hash_file(&request.output_path, cancel, LoadStage::CheckingFiles)?;
            if !actual.eq_ignore_ascii_case(expected) {
                return Err(LoadError::OutputChanged {
                    path: request.output_path.clone(),
                    expected: expected.clone(),
                    actual,
                });
            }
        }
        let mut estimated_total = 0u64;
        for path in [&request.input_path, &request.output_path] {
            if let Some(estimated) = probe_estimated_bytes(path) {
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

        on_stage(LoadStage::DecodingInput);
        check_cancel(cancel, LoadStage::DecodingInput)?;
        let input = decode_one(&request.input_path, cancel, LoadStage::DecodingInput)?;

        on_stage(LoadStage::DecodingOutput);
        check_cancel(cancel, LoadStage::DecodingOutput)?;
        let output = decode_one(&request.output_path, cancel, LoadStage::DecodingOutput)?;

        let decoded_bytes = buffer_bytes(&input).saturating_add(buffer_bytes(&output));
        if decoded_bytes > budget {
            return Err(LoadError::TooLong {
                path: request.input_path.clone(),
                estimated_bytes: decoded_bytes,
                budget_bytes: budget,
            });
        }

        on_stage(LoadStage::MeasuringLoudness);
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
        let input = input.resample_to(TARGET_SAMPLE_RATE);
        let output = output.resample_to(TARGET_SAMPLE_RATE);
        let budget = options
            .memory_budget_bytes
            .unwrap_or_else(default_memory_budget_bytes);
        let decoded_bytes = buffer_bytes(&input).saturating_add(buffer_bytes(&output));
        if decoded_bytes > budget {
            return Err(LoadError::TooLong {
                path: PathBuf::new(),
                estimated_bytes: decoded_bytes,
                budget_bytes: budget,
            });
        }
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
        let (gain_a, gain_b) = if volume_matching {
            (matched.gain_a as f32, matched.gain_b as f32)
        } else {
            (1.0f32, 1.0f32)
        };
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
            playing: AtomicBool::new(false),
            ended: AtomicBool::new(false),
            device_error: AtomicBool::new(false),
            selected: std::sync::atomic::AtomicU8::new(VersionId::A.as_u8()),
            matching: AtomicBool::new(volume_matching),
            gain_a_bits: std::sync::atomic::AtomicU32::new(gain_a.to_bits()),
            gain_b_bits: std::sync::atomic::AtomicU32::new(gain_b.to_bits()),
            seek_pos_bits: std::sync::atomic::AtomicU64::new(0.0f64.to_bits()),
            seek_pending: AtomicBool::new(false),
            request_gen: std::sync::atomic::AtomicU64::new(0),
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
        if self.shared.ended.load(Ordering::Relaxed) {
            self.seek_to(0);
        }
        self.shared.playing.store(true, Ordering::Relaxed);
        if let Some(device) = &self.device {
            if let Err(error) = device.start_if_needed() {
                self.shared.device_error.store(true, Ordering::Relaxed);
                return Err(error);
            }
        }
        Ok(())
    }

    /// Pause playback. The render core ramps to silence over 5 ms and freezes the position.
    pub fn pause(&self) -> Result<(), DeviceError> {
        self.shared.playing.store(false, Ordering::Relaxed);
        Ok(())
    }

    /// Seek to one frame on the 44.1 kHz timeline. The target clamps to the length.
    pub fn seek_to(&self, frame: u64) {
        let target = frame.min(self.shared.length_frames);
        self.shared
            .seek_pos_bits
            .store((target as f64).to_bits(), Ordering::Relaxed);
        self.shared.seek_pending.store(true, Ordering::Relaxed);
        if target < self.shared.length_frames {
            self.shared.ended.store(false, Ordering::Relaxed);
        }
        self.shared.position_frames.store(target, Ordering::Relaxed);
        self.shared.bump_request();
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
        let previous = self
            .shared
            .selected
            .swap(version.as_u8(), Ordering::Relaxed);
        if previous != version.as_u8() {
            self.shared.bump_request();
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
        let matching = self.shared.matching.load(Ordering::Relaxed);
        State {
            position_frames: self
                .shared
                .position_frames
                .load(Ordering::Relaxed)
                .min(self.shared.length_frames),
            length_frames: self.shared.length_frames,
            playing: self.shared.playing.load(Ordering::Relaxed),
            ended: self.shared.ended.load(Ordering::Relaxed),
            active_version: version_from_byte(self.shared.selected.load(Ordering::Relaxed)),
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

/// The version an atomic byte names.
fn version_from_byte(value: u8) -> VersionId {
    if value == 1 {
        VersionId::B
    } else {
        VersionId::A
    }
}

/// The cancelled error for one load stage.
fn check_cancel(cancel: &AtomicBool, stage: LoadStage) -> Result<(), LoadError> {
    if cancel.load(Ordering::Relaxed) {
        Err(LoadError::Cancelled { stage })
    } else {
        Ok(())
    }
}

/// Decode one file through the restore decode path, with the stage on a cancel.
fn decode_one(
    path: &Path,
    cancel: &AtomicBool,
    stage: LoadStage,
) -> Result<AudioBuffer, LoadError> {
    decode_file_with_cancel(path, cancel).map_err(|error| {
        if error.kind() == DecodeErrorKind::Cancelled {
            LoadError::Cancelled { stage }
        } else {
            LoadError::DecodeFailed {
                path: error.path().to_path_buf(),
                reason: error.reason().to_string(),
            }
        }
    })
}

/// The lowercase hex SHA-256 of one file, unless the caller cancels.
fn hash_file(path: &Path, cancel: &AtomicBool, stage: LoadStage) -> Result<String, LoadError> {
    let mut file = File::open(path).map_err(|error| LoadError::DecodeFailed {
        path: path.to_path_buf(),
        reason: format!("read for the hash check: {error}"),
    })?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        check_cancel(cancel, stage)?;
        let read = file
            .read(&mut buffer)
            .map_err(|error| LoadError::DecodeFailed {
                path: path.to_path_buf(),
                reason: format!("read for the hash check: {error}"),
            })?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// The f32 bytes one container header implies at 44.1 kHz, before any full decode.
///
/// The probe reads the first audio track length from the container. A container that states
/// no length falls back to a file-size bound at 16 kbit/s, the lowest common audio bitrate.
/// A probe failure returns `None`. The decode that follows then reports its own typed error.
fn probe_estimated_bytes(path: &Path) -> Option<u64> {
    let file = File::open(path).ok()?;
    let file_len = file.metadata().ok()?.len();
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
    let channels = audio.channels.as_ref().map_or(0, |value| value.count()) as u64;
    if channels == 0 {
        return None;
    }
    let factor = track
        .time_base
        .map(|base| f64::from(base.numer.get()) / f64::from(base.denom.get()));
    let seconds = match (track.duration, factor) {
        (Some(duration), Some(factor)) => duration.get() as f64 * factor,
        _ => match (track.num_frames, factor) {
            (Some(frames), Some(factor)) => frames as f64 * factor,
            _ => file_len as f64 / 2000.0,
        },
    };
    if !seconds.is_finite() || seconds < 0.0 {
        return None;
    }
    let frames = seconds * f64::from(TARGET_SAMPLE_RATE);
    let bytes = frames * channels as f64 * 4.0;
    if bytes >= u64::MAX as f64 {
        Some(u64::MAX)
    } else {
        Some(bytes.ceil() as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let estimated = probe_estimated_bytes(&path).expect("the header states one second");
        assert!(
            (44_100u64 * 2 * 4..=44_100u64 * 2 * 4 + 8).contains(&estimated),
            "{estimated}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
