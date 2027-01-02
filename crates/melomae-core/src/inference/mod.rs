// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
//! Chunked inference for audio restore.
//!
//! This module turns duration settings into sample counts.
//! It runs the model on one channel at a time in chunks.
//! It pads each chunk, discards the pad, and blends overlaps.
//! It mirrors one second of audio at both channel ends before the model
//! runs. It drops the mirror parts after the blend. It checks each chunk
//! against its input below 5 kHz, the first chunk and a whole file run
//! included. An early chunk runs again with its start three and then six
//! samples earlier. The best run wins.
//! [`RestoreBackend`] is the file level entry the pipeline calls.
//! The exported model graph holds the STFT and the iSTFT.
//! This module therefore holds no DSP code.
//! [`OnnxBackend`] is the only production implementation of [`RestoreBackend`].
//!
//! The engine loads ONNX Runtime at run time from a library path the caller
//! gives. [`init_runtime`] does that once per process, so the engine keeps the
//! glibc 2.35 baseline of SRS section 2. [`load_onnx_backend`] loads the model
//! after the runtime is up.

pub mod chunk_budget;
mod device;
mod onnx;
pub mod opener;
pub mod resume;
mod system_runtime;

#[cfg(test)]
mod chunk_tests;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

pub use device::{
    restore_on_device, restore_on_device_with_resume, BackendOpener, Device, DeviceReport, Fallback,
};
pub use onnx::{
    cuda_device_info, cuda_device_name, cuda_driver_version, cudnn_version, nvidia_gpu_present,
    runtime_version, CudaDeviceInfo, OnnxModel, OnnxOptions,
};
pub use opener::{
    chunk_choice, chunk_override_error, chunk_settings, vram_bytes, ChunkChoice, OnnxOpener,
    CHUNK_PAD_SECONDS, OVERLAP_SECONDS,
};
pub use resume::{ResumeContext, ResumeParts, ResumeRequest};
pub use system_runtime::{
    check_system_runtime, check_system_runtime_with, RuntimeFileState, RuntimeVersion,
    SystemRuntimeCheck, SystemRuntimeState, VC_REDIST_URL, VC_RUNTIME_FILES,
    VC_RUNTIME_MIN_VERSION,
};

/// The production restore backend: the chunked engine over the ONNX model.
///
/// The engine runs one channel at a time (Stack §C).
pub type OnnxBackend = ChunkedInference<OnnxModel>;

/// The sample rate Apollo expects.
pub const SAMPLE_RATE: u32 = 44_100;

/// Mirrored samples at each channel end, one second at the model rate.
///
/// The decode step resamples every accepted input rate to 44.1 kHz before
/// this backend sees the channels. The pipeline and the CLI both decode
/// first. Every count in this module therefore belongs to the model rate.
/// No count scales with the rate of the source file.
pub(crate) const MIRROR_SAMPLES: usize = SAMPLE_RATE as usize;

/// The early shift of the stock Apollo weights, in model rate samples.
const MP3_SHIFT_SAMPLES: usize = 1105;

/// The segment starts a rerun tries, in model rate samples.
///
/// The first entry keeps the first run. The other entries move the segment
/// start earlier by three and six samples.
const SHIFT_RERUN_MOVES: [usize; 3] = [0, 3, 6];

/// Samples of mirrored audio before the first run segment at the left end.
///
/// The source channel mirrors this many samples more at the left end
/// than a first run segment uses. A segment at the old mirrored start
/// can then move earlier by the largest rerun move. A first run reads
/// the same samples as a channel with no room, so a chunk with no
/// rerun keeps the same model output.
const SHIFT_ROOM_SAMPLES: usize = SHIFT_RERUN_MOVES[SHIFT_RERUN_MOVES.len() - 1];

/// The check window length, one tenth of a second at the model rate.
const TENTH_SAMPLES: usize = (SAMPLE_RATE / 10) as usize;

/// The model input tensor name, from the task 01 export.
pub const MODEL_INPUT: &str = "audio";

/// The model output tensor name, from the task 01 export.
pub const MODEL_OUTPUT: &str = "audio_out";

/// Chunk durations in samples, from [`chunk_sizes`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChunkSizes {
    /// The length of one chunk, in samples.
    pub chunk: usize,
    /// The crossfade length between adjacent chunks, in samples.
    pub overlap: usize,
    /// The audio inferred beyond each chunk edge and then discarded, in samples.
    pub pad: usize,
}

/// The chunk settings of one restore, in seconds.
///
/// [`Default`] uses overlap one second, no padding, and no chunking.
#[derive(Debug, Clone, PartialEq)]
pub struct RestoreSettings {
    /// The chunk duration in seconds. `None` disables chunking.
    pub chunk_seconds: Option<f64>,
    /// The crossfade duration in seconds.
    pub overlap_seconds: f64,
    /// The pad duration in seconds.
    pub chunk_pad_seconds: f64,
}

impl Default for RestoreSettings {
    fn default() -> Self {
        Self {
            chunk_seconds: None,
            overlap_seconds: 1.0,
            chunk_pad_seconds: 0.0,
        }
    }
}

impl RestoreSettings {
    /// Resolve these settings to sample counts.
    ///
    /// Returns `None` when chunking is off, which callers treat as one
    /// whole-file model call per channel.
    pub fn chunk_sizes(&self) -> Result<Option<ChunkSizes>, InferenceError> {
        chunk_sizes(
            self.chunk_seconds,
            self.overlap_seconds,
            self.chunk_pad_seconds,
        )
    }
}

/// One progress report, for one chunk of one channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RestoreProgress {
    /// The zero-based index of the chunk.
    pub chunk: usize,
    /// The number of chunks in the channel.
    pub chunks: usize,
    /// The zero-based index of the channel.
    pub channel: usize,
}

/// The result of a whole-file restore.
#[derive(Debug, Clone, PartialEq)]
pub enum RestoreOutcome {
    /// The restored channels, in the input channel order.
    Complete(Vec<Vec<f32>>),
    /// The caller cancelled the run. No channel is returned.
    Cancelled,
}

/// An error from settings validation, the model, or the overlap-add.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InferenceError {
    /// The chunk settings are invalid.
    Settings(String),
    /// The model output is shorter than the segment it was given.
    ShortOutput {
        /// The required output length in samples.
        expected: usize,
        /// The length the model returned.
        got: usize,
    },
    /// The retained output holds a sample that is not finite.
    NonFinite {
        /// The channel of the bad sample.
        channel: usize,
        /// The sample index in the channel.
        index: usize,
    },
    /// The overlap-add left at least one output sample with no weight.
    UncoveredOutput,
    /// Even the smallest chunk does not fit the memory budget.
    InsufficientMemory {
        /// The total the restore needs: the whole-file reserve plus the peak of
        /// the smallest chunk, in bytes.
        needed: u64,
        /// The memory the restore may use: half of the available memory, in
        /// bytes.
        budget: u64,
        /// The memory available at job start, in bytes.
        available: u64,
    },
    /// The model failed.
    Model(String),
    /// The inference run failed in ONNX Runtime.
    Run(String),
    /// A file operation failed.
    Io(String),
    /// The ONNX Runtime shared library failed to load.
    Runtime(String),
    /// The Microsoft Visual C++ runtime that ONNX Runtime needs is missing or too old.
    SystemRuntimeMissing(String),
    /// The requested execution provider is not present or failed to start.
    ProviderStart(String),
    /// A run ran out of memory.
    OutOfMemory(String),
    /// Both the GPU attempt and the CPU retry failed.
    BothFailed {
        /// The GPU attempt error. Its kind stays readable for a caller.
        gpu: Box<InferenceError>,
        /// The CPU retry error. Its kind stays readable for a caller.
        cpu: Box<InferenceError>,
    },
}

impl std::fmt::Display for InferenceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Settings(reason) => write!(f, "{reason}"),
            Self::ShortOutput { expected, got } => write!(
                f,
                "the model output is shorter than the corresponding input segment: \
                 expected at least {expected} samples, got {got}"
            ),
            Self::NonFinite { channel, index } => write!(
                f,
                "channel {channel} has a non-finite sample at index {index}"
            ),
            Self::UncoveredOutput => {
                write!(f, "the chunk overlap-add left uncovered output samples")
            }
            Self::InsufficientMemory {
                needed,
                budget,
                available,
            } => write!(
                f,
                "the restore needs at least {needed} bytes, more than the {budget}-byte budget, \
                 which is half of the {available} bytes available"
            ),
            Self::Model(reason) => write!(f, "the model failed: {reason}"),
            Self::Run(reason) => write!(f, "the inference run failed: {reason}"),
            Self::Io(reason) => write!(f, "{reason}"),
            Self::Runtime(reason) => {
                write!(f, "the ONNX Runtime library failed to load: {reason}")
            }
            Self::SystemRuntimeMissing(reason) => {
                write!(
                    f,
                    "the Microsoft Visual C++ runtime is missing or too old: {reason}"
                )
            }
            Self::ProviderStart(reason) => {
                write!(f, "the GPU execution provider failed to start: {reason}")
            }
            Self::OutOfMemory(reason) => write!(f, "out of memory: {reason}"),
            Self::BothFailed { gpu, cpu } => {
                write!(
                    f,
                    "the GPU attempt failed: {gpu}, and the CPU run also failed: {cpu}"
                )
            }
        }
    }
}

impl std::error::Error for InferenceError {}

impl InferenceError {
    /// Whether a repeated run can recover on the CPU (SRS §6.3).
    ///
    /// A provider that fails to start, a run that fails during inference, a
    /// run that runs out of memory, a run that returns a non-finite output,
    /// and a settings refusal for host memory are the failures that
    /// [`restore_on_device`] retries on the CPU (SRS 6.3). A non-finite output
    /// describes a run result only, so the retry can avoid it. The GPU host
    /// refusal comes from the GPU chooser at the settings stage. The CPU
    /// chooser has its own budget, so the retry can still fit there. A short
    /// output stays out, because it names a model mismatch and the CPU run
    /// hits the same mismatch. Every other error is returned unchanged. The
    /// retry runs once, so a CPU failure of the same kinds stays a job error
    /// inside [`BothFailed`](Self::BothFailed), which names both reasons.
    /// [`BothFailed`](Self::BothFailed) never falls back, because both
    /// attempts already ran.
    pub fn falls_back_to_cpu(&self) -> bool {
        matches!(
            self,
            Self::ProviderStart(_)
                | Self::OutOfMemory(_)
                | Self::Run(_)
                | Self::NonFinite { .. }
                | Self::InsufficientMemory { .. }
        )
    }

    /// Whether this error, or either side of a both-failed error, means the
    /// Microsoft Visual C++ runtime is missing or too old.
    pub fn is_system_runtime_missing(&self) -> bool {
        match self {
            Self::SystemRuntimeMissing(_) => true,
            Self::BothFailed { gpu, cpu } => {
                gpu.is_system_runtime_missing() || cpu.is_system_runtime_missing()
            }
            _ => false,
        }
    }
}

/// A model that restores one channel of samples.
///
/// The engine calls this with one chunk of one channel at a time, so a
/// test can substitute a fake. The output must be at least as long as the
/// input.
pub trait Model {
    /// Restore one channel of samples. The output keeps the input length.
    fn infer(&mut self, samples: &[f32]) -> Result<Vec<f32>, InferenceError>;
}

/// The whole-file restore entry the pipeline calls.
///
/// The implementation runs one channel at a time and reports progress for each
/// chunk. It checks `cancel` between chunks. On cancel it returns
/// [`RestoreOutcome::Cancelled`] and no channels.
pub trait RestoreBackend {
    /// Restore one file's 44.1 kHz float channels.
    fn restore(
        &self,
        channels: &[Vec<f32>],
        settings: &RestoreSettings,
        progress: &mut dyn FnMut(RestoreProgress),
        cancel: &AtomicBool,
    ) -> Result<RestoreOutcome, InferenceError>;

    /// Restore one file with an optional chunk store (ticket 71). The default keeps
    /// no chunks and ignores the context, so a backend without store support runs as
    /// [`restore`](RestoreBackend::restore) does.
    fn restore_with_resume(
        &self,
        channels: &[Vec<f32>],
        settings: &RestoreSettings,
        progress: &mut dyn FnMut(RestoreProgress),
        cancel: &AtomicBool,
        resume: Option<&ResumeContext>,
    ) -> Result<RestoreOutcome, InferenceError> {
        let _ = resume;
        self.restore(channels, settings, progress, cancel)
    }
}

/// Convert chunk durations in seconds to sample counts at the sample rate.
///
/// A missing chunk duration disables chunking and skips validation of the
/// other durations, so a caller can preset overlap and pad without effect.
/// Counts round to the nearest sample with ties to even, which makes
/// counts built as samples divided by the sample rate round-trip exactly.
/// A chunk that rounds to zero samples is rejected because windows could
/// never advance, and overlap above half the chunk is rejected because
/// one sample would then join more than two windows.
pub fn chunk_sizes(
    chunk_seconds: Option<f64>,
    overlap_seconds: f64,
    chunk_pad_seconds: f64,
) -> Result<Option<ChunkSizes>, InferenceError> {
    let Some(chunk_seconds) = chunk_seconds else {
        return Ok(None);
    };
    if !chunk_seconds.is_finite() || chunk_seconds <= 0.0 {
        return Err(InferenceError::Settings(
            "Chunk size must be a positive finite number of seconds.".to_string(),
        ));
    }
    if !overlap_seconds.is_finite() || overlap_seconds < 0.0 {
        return Err(InferenceError::Settings(
            "Overlap must be a non-negative finite number of seconds.".to_string(),
        ));
    }
    if !chunk_pad_seconds.is_finite() || chunk_pad_seconds < 0.0 {
        return Err(InferenceError::Settings(
            "Pad must be a non-negative finite number of seconds.".to_string(),
        ));
    }
    let chunk = samples_from_seconds(chunk_seconds);
    let overlap = samples_from_seconds(overlap_seconds);
    let pad = samples_from_seconds(chunk_pad_seconds);
    if chunk == 0 {
        return Err(InferenceError::Settings(
            "Chunk size is shorter than one sample and rounds to zero samples.".to_string(),
        ));
    }
    // The rule `2 * overlap > chunk` equals `overlap > chunk / 2`.
    // The second form cannot overflow.
    if overlap > chunk / 2 {
        return Err(InferenceError::Settings(
            "Overlap must not exceed half the chunk length in samples.".to_string(),
        ));
    }
    Ok(Some(ChunkSizes {
        chunk,
        overlap,
        pad,
    }))
}

/// Convert seconds to samples, rounding ties to even.
///
/// The cast to `usize` saturates, so a huge finite duration yields the
/// largest count instead of wrapping.
fn samples_from_seconds(seconds: f64) -> usize {
    (seconds * f64::from(SAMPLE_RATE)).round_ties_even() as usize
}

/// Return the start sample of every chunk in a channel of `total` samples.
///
/// Starts step by `chunk - overlap` and stop at the first start whose
/// chunk reaches the channel end, so the final chunk covers the tail
/// with no redundant window after it. A channel that fits in one chunk
/// returns `[0]`. If the channel is longer than a chunk and overlap
/// reaches the chunk length, the step cannot advance and the call panics.
pub fn chunk_offsets(total: usize, chunk: usize, overlap: usize) -> Vec<usize> {
    if total <= chunk {
        return vec![0];
    }
    if overlap >= chunk {
        panic!("step must be positive: chunk {chunk}, overlap {overlap}");
    }
    let step = chunk - overlap;
    let mut starts = vec![0];
    let mut current: usize = 0;
    while current < total - chunk {
        current += step;
        starts.push(current);
    }
    starts
}

/// Return blend weights for `length` kept samples.
///
/// In an overlap the tail of one chunk and the head of the next use
/// complementary ramps that sum to one, so the crossfade holds the level
/// steady across the join. When the kept length is shorter than both
/// fades together, the fade out values win in the shared region. Length
/// zero returns no weights.
pub fn blend_weights(length: usize, overlap: usize, fade_in: bool, fade_out: bool) -> Vec<f32> {
    if length == 0 {
        return Vec::new();
    }
    let fade = overlap.min(length);
    let mut weights = vec![1.0f32; length];
    if fade == 0 {
        return weights;
    }
    // A fade of length one has the single ramp value zero.
    let ramp_at = |position: usize| -> f32 {
        if fade <= 1 {
            0.0
        } else {
            position as f32 / (fade - 1) as f32
        }
    };
    if fade_in {
        for (position, weight) in weights.iter_mut().enumerate().take(fade) {
            *weight = ramp_at(position);
        }
    }
    if fade_out {
        for (index, weight) in weights[length - fade..].iter_mut().enumerate() {
            *weight = ramp_at(fade - 1 - index);
        }
    }
    weights
}

/// A [`RestoreBackend`] over any [`Model`].
///
/// The production engine is [`OnnxBackend`], which is this type over
/// [`onnx::OnnxModel`]. Tests build it over a fake model.
pub struct ChunkedInference<M: Model> {
    model: Mutex<M>,
}

/// The lazy store slot of one restore. The outer `None` means no chunked channel has
/// asked yet, so a whole-file restore never creates a resume file.
type StoreSlot = Option<Option<resume::ChunkStore>>;

/// What a chunked restore needs to open its store once: the slot and the pending ask.
struct StoreState<'a> {
    slot: &'a mut StoreSlot,
    pending: &'a Option<(ResumeContext, ChunkSizes, u64)>,
}

impl StoreState<'_> {
    /// Open the store on first use. A failed open stays in the slot as `None`, so
    /// later chunks do not retry the folder and file work for every chunk.
    fn store(&mut self) -> Option<&mut resume::ChunkStore> {
        if self.slot.is_none() {
            *self.slot = Some(
                self.pending
                    .as_ref()
                    .and_then(|(context, sizes, expected)| {
                        resume::ChunkStore::open(context, *sizes, *expected)
                    }),
            );
        }
        self.slot.as_mut().and_then(|held| held.as_mut())
    }
}

/// The payload bytes a full store of `channels` needs, with room for record headers.
///
/// Stored chunks cover the mirrored channels. An empty channel stores
/// nothing. Each other channel adds two mirror ends of samples.
fn expected_store_bytes(channels: &[Vec<f32>]) -> u64 {
    let samples: u64 = channels
        .iter()
        .map(|channel| {
            if channel.is_empty() {
                0
            } else {
                channel.len() as u64 + 2 * MIRROR_SAMPLES as u64
            }
        })
        .sum();
    samples.saturating_mul(4).saturating_add(samples / 8 + 4096)
}

impl<M: Model> ChunkedInference<M> {
    /// Wrap a model into a restore backend.
    pub fn new(model: M) -> Self {
        Self {
            model: Mutex::new(model),
        }
    }

    /// Restore all channels in the input order, with an optional chunk store.
    ///
    /// Settings resolve first, and a poisoned model lock fails next as a typed model
    /// error. Both outcomes win over a cancel flag that the caller already set. The
    /// flag is read again after the last channel, so a cancel also covers a call with
    /// no channels. The store opens lazily at the first chunked channel. A whole-file
    /// run never touches it.
    fn restore_inner(
        &self,
        channels: &[Vec<f32>],
        settings: &RestoreSettings,
        progress: &mut dyn FnMut(RestoreProgress),
        cancel: &AtomicBool,
        resume: Option<&ResumeContext>,
    ) -> Result<RestoreOutcome, InferenceError> {
        let sizes = settings.chunk_sizes()?;
        let mut model = match self.model.lock() {
            Ok(guard) => guard,
            Err(_) => {
                return Err(InferenceError::Model(
                    "the model lock was poisoned".to_string(),
                ));
            }
        };
        let pending = resume.and_then(|context| {
            sizes.map(|chunk_sizes| {
                // The engine stamps the true dimensions and its own app version, so
                // a caller slip cannot store chunks under a wrong key. The
                // caller values still drive the settings peek, where the pipeline
                // and the CLI pass the same truths.
                let mut stamped = context.clone();
                stamped.channels = channels.len() as u32;
                stamped.frames = channels
                    .iter()
                    .map(|channel| channel.len() as u64)
                    .collect();
                stamped.app_version = crate::VERSION.to_string();
                (stamped, chunk_sizes, expected_store_bytes(channels))
            })
        });
        let mut slot: StoreSlot = None;
        let mut state = StoreState {
            slot: &mut slot,
            pending: &pending,
        };
        let mut restored: Vec<Vec<f32>> = Vec::with_capacity(channels.len());
        for (channel, input) in channels.iter().enumerate() {
            match restore_channel(
                &mut *model,
                input,
                channel,
                sizes,
                progress,
                cancel,
                &mut state,
            )? {
                Some(done) => restored.push(done),
                None => return Ok(RestoreOutcome::Cancelled),
            }
        }
        if cancel.load(Ordering::Relaxed) {
            return Ok(RestoreOutcome::Cancelled);
        }
        Ok(RestoreOutcome::Complete(restored))
    }
}

impl<M: Model> RestoreBackend for ChunkedInference<M> {
    fn restore(
        &self,
        channels: &[Vec<f32>],
        settings: &RestoreSettings,
        progress: &mut dyn FnMut(RestoreProgress),
        cancel: &AtomicBool,
    ) -> Result<RestoreOutcome, InferenceError> {
        self.restore_inner(channels, settings, progress, cancel, None)
    }

    fn restore_with_resume(
        &self,
        channels: &[Vec<f32>],
        settings: &RestoreSettings,
        progress: &mut dyn FnMut(RestoreProgress),
        cancel: &AtomicBool,
        resume: Option<&ResumeContext>,
    ) -> Result<RestoreOutcome, InferenceError> {
        self.restore_inner(channels, settings, progress, cancel, resume)
    }
}

/// One chunk together with the segment sent to the model for it.
///
/// The segment extends the chunk by the pad on each side the file can
/// supply, and only the keep range enters the output. The discarded pad
/// pushes the model output errors near a segment edge away from the
/// kept audio.
struct Window {
    segment_start: usize,
    segment_end: usize,
    keep_start: usize,
    keep_end: usize,
    fade_in: bool,
    fade_out: bool,
}

/// Plan every window of one channel.
///
/// Segments extend the chunk by the pad where the file has audio. With
/// a pad, the last window moves its segment start left so the segment
/// ends at the file end at full padded length with real channel audio.
/// Inventing silence past the last sample would recreate a degraded
/// segment edge at the file tail, the very artifact the pad keeps away
/// from kept audio.
fn windows_for(length: usize, sizes: ChunkSizes) -> Vec<Window> {
    let starts = chunk_offsets(length, sizes.chunk, sizes.overlap);
    let padded = sizes.chunk.saturating_add(sizes.pad.saturating_mul(2));
    let count = starts.len();
    starts
        .iter()
        .enumerate()
        .map(|(index, &start)| {
            let keep_end = start.saturating_add(sizes.chunk).min(length);
            let segment_start = if sizes.pad > 0 && keep_end == length {
                length.saturating_sub(padded)
            } else {
                start.saturating_sub(sizes.pad)
            };
            let segment_end = segment_start.saturating_add(padded).min(length);
            Window {
                segment_start,
                segment_end,
                keep_start: start,
                keep_end,
                fade_in: index > 0,
                fade_out: index + 1 < count,
            }
        })
        .collect()
}

/// The index that reflection at both ends gives for one position.
///
/// Reflection repeats with period `2 * (length - 1)`. Position `-1` gives
/// index `1`. Position `length` gives index `length - 2`. A one sample
/// channel reflects to itself at every position. The caller holds a
/// non-empty channel.
fn reflected_index(position: i64, length: usize) -> usize {
    if length == 1 {
        return 0;
    }
    let last = length as i64 - 1;
    let period = 2 * last;
    let mut folded = position.rem_euclid(period);
    if folded > last {
        folded = period - folded;
    }
    folded as usize
}

/// Mirror `left_edge` samples at the left end and `right_edge` at the
/// right end of one channel.
///
/// For a channel longer than the mirrors, the left part reads the
/// channel backwards from index `left_edge` down to index `1`. The
/// right part reads it backwards from index `length - 2` down. For a
/// shorter channel the reflection repeats. A one sample channel
/// becomes a constant channel. An empty channel stays empty. The
/// output keeps the input order and timing in its middle part.
fn mirror_channel(input: &[f32], left_edge: usize, right_edge: usize) -> Vec<f32> {
    if input.is_empty() || (left_edge == 0 && right_edge == 0) {
        return input.to_vec();
    }
    let length = input.len() as i64;
    let left_edge = left_edge as i64;
    let right_edge = right_edge as i64;
    (-left_edge..length + right_edge)
        .map(|position| input[reflected_index(position, input.len())])
        .collect()
}

/// One moving average pass of width nine with reflection at both ends.
///
/// A sliding sum keeps one pass linear in time with no extra allocation
/// past the output slice. The sum runs in `f64`. The check reads the
/// result only through correlations.
fn box_pass_into(input: &[f32], output: &mut [f32]) {
    debug_assert_eq!(input.len(), output.len());
    let length = input.len();
    if length == 0 {
        return;
    }
    let mut sum = 0.0f64;
    for position in -4i64..=4 {
        sum += f64::from(input[reflected_index(position, length)]);
    }
    for (index, slot) in output.iter_mut().enumerate() {
        *slot = (sum / 9.0) as f32;
        let remove = index as i64 - 4;
        let add = index as i64 + 5;
        let remove_index = if remove < 0 {
            reflected_index(remove, length)
        } else {
            remove as usize
        };
        let add_index = if add >= length as i64 {
            reflected_index(add, length)
        } else {
            add as usize
        };
        sum -= f64::from(input[remove_index]);
        sum += f64::from(input[add_index]);
    }
}

/// A zero phase lowpass for the alignment check.
///
/// Three moving average passes of width nine samples give one symmetric
/// kernel. The first null of one pass sits near 4.9 kHz. The same filter
/// runs on the output part and on the input reference. Equal filtering on
/// both sides keeps the lag comparison fair. The caller owns the output
/// and scratch slices and reuses them across runs of one chunk.
fn lowpass_into(samples: &[f32], out: &mut [f32], scratch: &mut [f32]) {
    debug_assert_eq!(samples.len(), out.len());
    debug_assert_eq!(samples.len(), scratch.len());
    if samples.is_empty() {
        return;
    }
    box_pass_into(samples, out);
    box_pass_into(out, scratch);
    box_pass_into(scratch, out);
}

/// The Pearson correlation of two equal length parts, or `None` when one
/// part has no spread.
fn pearson(left: &[f32], right: &[f32]) -> Option<f64> {
    let count = left.len() as f64;
    if count == 0.0 || left.len() != right.len() {
        return None;
    }
    let mean_left: f64 = left.iter().map(|value| f64::from(*value)).sum::<f64>() / count;
    let mean_right: f64 = right.iter().map(|value| f64::from(*value)).sum::<f64>() / count;
    let mut numerator = 0.0f64;
    let mut spread_left = 0.0f64;
    let mut spread_right = 0.0f64;
    for (a, b) in left.iter().zip(right) {
        let da = f64::from(*a) - mean_left;
        let db = f64::from(*b) - mean_right;
        numerator += da * db;
        spread_left += da * da;
        spread_right += db * db;
    }
    if spread_left <= 0.0 || spread_right <= 0.0 {
        return None;
    }
    Some(numerator / (spread_left * spread_right).sqrt())
}

/// Count the tenths of a second that sit early in one output part.
///
/// `low_source` holds the lowpassed input from the part start. It extends
/// [`MP3_SHIFT_SAMPLES`] past the part end. A tenth counts as early only
/// when the early correlation reaches 0.8 and beats the aligned
/// correlation by at least 0.15. Silence and low level parts below an RMS
/// of 1e-4 skip. A part with no spread or with a weak best correlation
/// decides nothing. The caller keeps the first run in every such case.
fn early_tenths(
    output: &[f32],
    low_source: &[f32],
    low_output: &mut [f32],
    scratch: &mut [f32],
) -> usize {
    lowpass_into(output, low_output, scratch);
    let mut count = 0usize;
    let mut start = 0usize;
    while start + TENTH_SAMPLES <= low_output.len()
        && start + TENTH_SAMPLES + MP3_SHIFT_SAMPLES <= low_source.len()
    {
        let here = &low_output[start..start + TENTH_SAMPLES];
        let energy: f64 = here.iter().map(|value| f64::from(*value).powi(2)).sum();
        let rms = (energy / TENTH_SAMPLES as f64).sqrt();
        if rms >= 1.0e-4 {
            let aligned = pearson(here, &low_source[start..start + TENTH_SAMPLES]);
            let early = pearson(
                here,
                &low_source[start + MP3_SHIFT_SAMPLES..start + MP3_SHIFT_SAMPLES + TENTH_SAMPLES],
            );
            if let (Some(aligned), Some(early)) = (aligned, early) {
                if early >= 0.8 && early - aligned >= 0.15 {
                    count += 1;
                }
            }
        }
        start += TENTH_SAMPLES;
    }
    count
}

/// Restore one channel on the path that chunk sizes select for its length.
///
/// The channel first gains one second of mirrored audio at both ends,
/// plus room for a rerun at the left end. An empty channel gains
/// nothing and takes no room. The path choice reads the mirrored
/// length without the room. Only a mirrored channel longer than one
/// chunk needs windows. Everything else takes the whole file path.
/// Both paths return exactly the input length. `None` signals a cancel
/// to the caller.
fn restore_channel<M: Model>(
    model: &mut M,
    input: &[f32],
    channel: usize,
    sizes: Option<ChunkSizes>,
    progress: &mut dyn FnMut(RestoreProgress),
    cancel: &AtomicBool,
    state: &mut StoreState<'_>,
) -> Result<Option<Vec<f32>>, InferenceError> {
    let edge = if input.is_empty() { 0 } else { MIRROR_SAMPLES };
    let room = if input.is_empty() {
        0
    } else {
        SHIFT_ROOM_SAMPLES
    };
    let source = mirror_channel(input, edge + room, edge);
    let input_start = edge + room;
    match sizes {
        Some(sizes) if source.len() - room > sizes.chunk => restore_chunked(
            model,
            &source,
            room,
            input.len(),
            input_start,
            channel,
            sizes,
            progress,
            cancel,
            state,
        ),
        _ => restore_whole_file(
            model,
            &source,
            room,
            input.len(),
            input_start,
            channel,
            progress,
            cancel,
        ),
    }
}

/// Add one kept chunk into the overlap-add accumulators.
///
/// The samples start at `crop` in the buffer, because a live chunk keeps only the
/// center of its segment output. A stored chunk holds the kept part alone, so its
/// crop is zero. A non-finite kept sample fails the restore in both cases.
fn blend_kept(
    output: &mut [f32],
    weight_sum: &mut [f32],
    keep_start: usize,
    weights: &[f32],
    samples: &[f32],
    crop: usize,
    channel: usize,
) -> Result<(), InferenceError> {
    for (offset, &weight) in weights.iter().enumerate() {
        let index = keep_start + offset;
        let sample = samples[crop + offset];
        if !sample.is_finite() {
            return Err(InferenceError::NonFinite { channel, index });
        }
        output[index] += weight * sample;
        weight_sum[index] += weight;
    }
    Ok(())
}

/// Run one segment with the early check and the reruns. Both restore
/// paths share this loop.
///
/// The caller holds the source channel with room before the first run
/// segment. The first run starts at `segment_start` and reads the same
/// samples as the segment without room. A rerun moves the segment
/// start earlier and keeps the segment end fixed, so the segment grows
/// by the move. The kept part holds samples from `keep_start` to
/// `keep_end` in source coordinates. The checked part holds the part
/// of the kept part that lies in the input. `None` signals a cancel.
///
/// The first run is unconditional. The caller checks the cancel flag
/// and reports progress before the call, as both paths did before this
/// loop existed. The cancel check after each call wins over the short
/// output check. A rerun replaces the best run only when it counts
/// fewer early tenths. A tie keeps the earlier run. When every run
/// stays early, the best run stays.
#[allow(clippy::too_many_arguments)]
fn infer_checked<M: Model>(
    model: &mut M,
    source: &[f32],
    segment_start: usize,
    segment_end: usize,
    keep_start: usize,
    keep_end: usize,
    checked_start: usize,
    checked_end: usize,
    cancel: &AtomicBool,
) -> Result<Option<Vec<f32>>, InferenceError> {
    let kept = keep_end - keep_start;
    let crop = keep_start - segment_start;
    let checked_len = checked_end.saturating_sub(checked_start);
    let mut checked: Option<(Vec<f32>, Vec<f32>, Vec<f32>)> = if checked_len > 0 {
        let reference_end = (checked_end + MP3_SHIFT_SAMPLES).min(source.len());
        let reference = &source[checked_start..reference_end];
        let mut low_source = vec![0.0f32; reference.len()];
        let mut low_scratch = vec![0.0f32; reference.len()];
        lowpass_into(reference, &mut low_source, &mut low_scratch);
        Some((
            low_source,
            vec![0.0f32; checked_len],
            vec![0.0f32; checked_len],
        ))
    } else {
        None
    };
    let mut best: Option<Vec<f32>> = None;
    let mut best_bad = usize::MAX;
    let mut tried_move: Option<usize> = None;
    for move_samples in SHIFT_RERUN_MOVES {
        let actual = move_samples.min(segment_start);
        if tried_move == Some(actual) {
            continue;
        }
        tried_move = Some(actual);
        let run_start = segment_start - actual;
        let segment = &source[run_start..segment_end];
        let rendered = model.infer(segment)?;
        if cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        if rendered.len() < segment.len() {
            return Err(InferenceError::ShortOutput {
                expected: segment.len(),
                got: rendered.len(),
            });
        }
        let candidate_start = crop + actual;
        let candidate = &rendered[candidate_start..candidate_start + kept];
        let bad = match &mut checked {
            Some((low_source, low_candidate, scratch)) => {
                let offset = checked_start - keep_start;
                early_tenths(
                    &candidate[offset..offset + checked_len],
                    low_source,
                    low_candidate,
                    scratch,
                )
            }
            None => 0,
        };
        if bad < best_bad {
            best = Some(candidate.to_vec());
            best_bad = bad;
        }
        if bad == 0 {
            break;
        }
    }
    Ok(Some(
        best.expect("the first run always fills the best slot"),
    ))
}

/// Restore one channel with model calls on the full source channel.
///
/// The first run segment starts after the room samples and reads the
/// full mirrored channel, as a whole file run did with no room. The
/// model may return extra samples past the source end. This path drops
/// them with the mirror parts. The result holds exactly the input
/// samples. Finiteness covers the retained part only. A non-finite
/// index names the input position.
#[allow(clippy::too_many_arguments)]
fn restore_whole_file<M: Model>(
    model: &mut M,
    source: &[f32],
    room: usize,
    original_len: usize,
    input_start: usize,
    channel: usize,
    progress: &mut dyn FnMut(RestoreProgress),
    cancel: &AtomicBool,
) -> Result<Option<Vec<f32>>, InferenceError> {
    if cancel.load(Ordering::Relaxed) {
        return Ok(None);
    }
    progress(RestoreProgress {
        chunk: 0,
        chunks: 1,
        channel,
    });
    let retained = match infer_checked(
        model,
        source,
        room,
        source.len(),
        input_start,
        input_start + original_len,
        input_start,
        input_start + original_len,
        cancel,
    )? {
        Some(retained) => retained,
        None => return Ok(None),
    };
    for (index, sample) in retained.iter().enumerate() {
        if !sample.is_finite() {
            return Err(InferenceError::NonFinite { channel, index });
        }
    }
    Ok(Some(retained))
}

/// Restore one source channel window by window.
///
/// Windows are planned over the mirrored length without the room, so
/// chunk starts and first run segments keep their samples. The room
/// then shifts every window coordinate into source coordinates. The
/// accumulators read input coordinates. Only the part of a kept chunk
/// that lies in the input range enters the blend and the store. The
/// mirror parts fall away sample by sample. Windows add weight times
/// sample into shared accumulators. Dividing each output sample by its
/// weight sum makes the level continuous at the joins. Without that
/// division a sample whose fades sum below one would come out quieter
/// than its neighbors. A sample no window covers has weight sum zero
/// and fails instead of passing out as silence.
///
/// Each window reports progress once, before its first run. A rerun
/// reports nothing. The chunk index therefore never jumps back. A
/// cancel lands after every model call, a rerun call included. A
/// rerun replaces the best run only when it counts fewer early tenths.
#[allow(clippy::too_many_arguments)]
fn restore_chunked<M: Model>(
    model: &mut M,
    source: &[f32],
    room: usize,
    original_len: usize,
    input_start: usize,
    channel: usize,
    sizes: ChunkSizes,
    progress: &mut dyn FnMut(RestoreProgress),
    cancel: &AtomicBool,
    state: &mut StoreState<'_>,
) -> Result<Option<Vec<f32>>, InferenceError> {
    let mut windows = windows_for(source.len() - room, sizes);
    for window in &mut windows {
        window.segment_start += room;
        window.segment_end += room;
        window.keep_start += room;
        window.keep_end += room;
    }
    // The shift-left rule can give the last window the same segment as
    // the window before it. When the last input part also sits inside
    // the previous input part, one call on that segment serves both.
    // The blend division keeps the samples unchanged.
    if windows.len() >= 2 {
        let last = windows.len() - 1;
        let blend_start = |window: &Window| window.keep_start.max(input_start);
        let blend_end = |window: &Window| window.keep_end.min(input_start + original_len);
        if windows[last].segment_start == windows[last - 1].segment_start
            && windows[last].segment_end == windows[last - 1].segment_end
            && blend_start(&windows[last]) >= blend_start(&windows[last - 1])
            && blend_end(&windows[last]) <= blend_end(&windows[last - 1])
        {
            windows.pop();
            // The previous window now ends the channel. Its fade-out
            // would leave its last sample with no weight.
            if let Some(previous) = windows.last_mut() {
                previous.fade_out = false;
            }
        }
    }
    let count = windows.len();
    let mut output = vec![0.0f32; original_len];
    let mut weight_sum = vec![0.0f32; original_len];
    let mut store = state.store();
    let mut replayed = 0usize;
    let mut replay_reported = false;
    for (index, window) in windows.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let kept = window.keep_end - window.keep_start;
        let weights = blend_weights(kept, sizes.overlap, window.fade_in, window.fade_out);
        // The blend range in source coordinates, clipped to the input.
        // `blend_offset` counts from the kept chunk start to that range.
        let blend_start = window.keep_start.max(input_start);
        let blend_end = window.keep_end.min(input_start + original_len);
        let blend_len = blend_end.saturating_sub(blend_start);
        let blend_offset = if blend_len > 0 {
            blend_start - window.keep_start
        } else {
            0
        };
        // A stored chunk skips the model call. When the stored prefix of this
        // channel ends, one progress report carries the stored position, so a bar
        // derived from the indices jumps there at once and never shows an empty
        // bar after a restart. The live report for the same chunk
        // follows it.
        if let Some(stored) = store
            .as_deref_mut()
            .and_then(|held| held.stored(channel, index, blend_len))
        {
            if blend_len > 0 {
                blend_kept(
                    &mut output,
                    &mut weight_sum,
                    blend_start - input_start,
                    &weights[blend_offset..blend_offset + blend_len],
                    &stored,
                    0,
                    channel,
                )?;
            }
            replayed += 1;
            continue;
        }
        if replayed > 0 && !replay_reported {
            progress(RestoreProgress {
                chunk: index,
                chunks: count,
                channel,
            });
            replay_reported = true;
        }
        progress(RestoreProgress {
            chunk: index,
            chunks: count,
            channel,
        });
        // The checked range holds the part of this chunk that lies in the
        // input. The mirror parts never enter the count. Every chunk
        // enters the count, the first chunk included. The room before
        // its segment lets a rerun move that segment earlier.
        let checked_start = window.keep_start.max(input_start);
        let checked_end = window.keep_end.min(input_start + original_len);
        let best = match infer_checked(
            model,
            source,
            window.segment_start,
            window.segment_end,
            window.keep_start,
            window.keep_end,
            checked_start,
            checked_end,
            cancel,
        )? {
            Some(best) => best,
            None => return Ok(None),
        };
        if blend_len > 0 {
            blend_kept(
                &mut output,
                &mut weight_sum,
                blend_start - input_start,
                &weights[blend_offset..blend_offset + blend_len],
                &best,
                blend_offset,
                channel,
            )?;
        }
        if let Some(held) = store.as_deref_mut() {
            held.append(
                channel,
                index,
                &best[blend_offset..blend_offset + blend_len],
            );
        }
    }
    if replayed == count && count > 0 {
        // Every chunk of this channel came from the store. Report the stored
        // position once more at the last chunk, so the bar reaches the end of the
        // channel even though no model call ran.
        progress(RestoreProgress {
            chunk: count - 1,
            chunks: count,
            channel,
        });
    }
    for (sample, sum) in output.iter_mut().zip(weight_sum.iter()) {
        if *sum <= 0.0 {
            return Err(InferenceError::UncoveredOutput);
        }
        *sample /= *sum;
    }
    Ok(Some(output))
}

/// The one-time ONNX Runtime state of this process.
enum RuntimeState {
    /// No load has been attempted.
    NotTried,
    /// The runtime loaded from this resolved library path.
    Loaded {
        /// The resolved library path.
        path: PathBuf,
        /// The process's one ONNX Runtime environment. `ort` 2.0.0-rc.15 builds at most one
        /// environment per process, and every session needs it, so it lives here for the
        /// rest of the process.
        environment: ort::environment::Environment,
    },
    /// The runtime failed to load from this resolved path, with the error text.
    Failed {
        /// The resolved path that failed.
        path: PathBuf,
        /// The error text ONNX Runtime reported.
        message: String,
        /// True when the library load itself failed. `ort` keeps no
        /// loaded library after that failure, so a later load from
        /// another path may still run. False after a loaded library
        /// failed to build its environment. The process then holds
        /// that library and no other path may load.
        retry_other: bool,
    },
}

/// The one-time ONNX Runtime state of this process.
static RUNTIME_STATE: Mutex<RuntimeState> = Mutex::new(RuntimeState::NotTried);

/// The resolved library path this process holds, when a load succeeded.
///
/// A process loads ONNX Runtime once. Callers that pick a runtime library
/// for the next load read this path first. While it holds a path, each
/// load must use that path. A later load from another path fails.
pub fn loaded_runtime_path() -> Option<PathBuf> {
    let state = RUNTIME_STATE.lock().ok()?;
    match &*state {
        RuntimeState::Loaded { path, .. } => Some(path.clone()),
        _ => None,
    }
}

/// The resolved library path whose load failed, when a failure stands.
///
/// The path names the build that failed to load. No runtime holds the
/// process in that state, so a later load from another path may still run.
/// A load from the failed path itself returns the remembered error.
pub fn failed_runtime_path() -> Option<PathBuf> {
    let state = RUNTIME_STATE.lock().ok()?;
    match &*state {
        RuntimeState::Failed { path, .. } => Some(path.clone()),
        _ => None,
    }
}

/// Initialize the ONNX Runtime once per process from an explicit library path.
///
/// The engine loads ONNX Runtime at run time, so it never links the runtime. The
/// caller gives the shared library: `onnxruntime.dll` on Windows, and
/// `libonnxruntime.so` on Linux. Call this before any other engine call.
///
/// The runtime loads once per process. The function resolves the library to a
/// canonical path and records it. It never unloads or replaces a loaded runtime.
/// A later call with the same resolved path returns `Ok`. A later call with a
/// different path, or with a path that does not exist, returns
/// [`InferenceError::Runtime`] and names the loaded path and the requested path.
///
/// A path that is not a file returns [`InferenceError::Runtime`] before ONNX
/// Runtime is touched, so the caller can correct it. When the Microsoft Visual
/// C++ runtime check fails, the call returns
/// [`InferenceError::SystemRuntimeMissing`] before ONNX Runtime is touched and
/// keeps the process state untouched, so a later call in the same process can
/// load after the runtime is installed. After the library load itself
/// fails, the failure is remembered for that path. A later call with the
/// same path returns the same [`InferenceError::Runtime`] without
/// re-entering the load. A later call with another path may load that
/// path, because `ort` keeps no loaded library after a load failure. A
/// broken GPU build then takes no CPU restore away in the same process.
/// After a loaded library fails to build its environment, the failure
/// stands for the rest of the process. Restart the process to retry.
pub fn init_runtime(library: &Path) -> Result<(), InferenceError> {
    runtime_environment(library).map(|_| ())
}

/// Load the runtime as [`init_runtime`] does, and return the process's environment.
fn runtime_environment(library: &Path) -> Result<ort::environment::Environment, InferenceError> {
    let mut state = RUNTIME_STATE
        .lock()
        .map_err(|_| InferenceError::Runtime("the runtime lock was poisoned".to_string()))?;
    match &*state {
        RuntimeState::Loaded {
            path: loaded,
            environment,
        } => {
            if std::fs::canonicalize(library).ok().as_deref() == Some(loaded.as_path()) {
                return Ok(environment.clone());
            }
            return Err(InferenceError::Runtime(format!(
                "ONNX Runtime is already loaded from `{}`, so the requested library `{}` is not used",
                loaded.display(),
                library.display()
            )));
        }
        RuntimeState::Failed {
            path,
            message,
            retry_other,
        } => {
            let retry_other_path = *retry_other
                && library.is_file()
                && std::fs::canonicalize(library).ok().as_deref() != Some(path.as_path());
            if !retry_other_path {
                return Err(InferenceError::Runtime(format!(
                    "ONNX Runtime failed to load from `{}`: {message}",
                    path.display()
                )));
            }
        }
        RuntimeState::NotTried => {}
    }
    if !library.is_file() {
        return Err(InferenceError::Runtime(format!(
            "the ONNX Runtime library does not exist: {}",
            library.display()
        )));
    }
    let resolved = std::fs::canonicalize(library).map_err(|error| {
        InferenceError::Runtime(format!(
            "could not resolve the ONNX Runtime library `{}`: {error}",
            library.display()
        ))
    })?;
    // Check the Microsoft Visual C++ runtime before ONNX Runtime is touched.
    // The process state stays NotTried on this failure, so a later Try again
    // after the runtime install runs the check again and can load for real.
    let system_runtime = check_system_runtime();
    if !system_runtime.is_present() {
        return Err(InferenceError::SystemRuntimeMissing(system_runtime.detail));
    }
    // The load stage and the build stage fail apart. A load failure
    // keeps no library in `ort`, so another path may retry. A build
    // failure after a good load leaves that library loaded in `ort`.
    let builder = match ort::init_from(&resolved).map_err(|error| error.to_string()) {
        Ok(builder) => builder,
        Err(message) => {
            let failure = InferenceError::Runtime(format!(
                "ONNX Runtime failed to load from `{}`: {message}",
                resolved.display()
            ));
            *state = RuntimeState::Failed {
                path: resolved,
                message,
                retry_other: true,
            };
            return Err(failure);
        }
    };
    match builder.build().map_err(|error| error.to_string()) {
        Ok(environment) => {
            *state = RuntimeState::Loaded {
                path: resolved,
                environment: environment.clone(),
            };
            Ok(environment)
        }
        Err(message) => {
            let failure = InferenceError::Runtime(format!(
                "ONNX Runtime failed to load from `{}`: {message}",
                resolved.display()
            ));
            *state = RuntimeState::Failed {
                path: resolved,
                message,
                retry_other: false,
            };
            Err(failure)
        }
    }
}

/// Load the Apollo ONNX model from a caller-given runtime library and model path.
///
/// The caller passes the runtime library and the resource path of the shipped app.
/// [`init_runtime`] runs first, so the process loads ONNX Runtime once.
pub fn load_onnx_backend(
    runtime_library: &Path,
    model: &Path,
) -> Result<OnnxBackend, InferenceError> {
    load_onnx_backend_with_options(runtime_library, model, OnnxOptions::default())
}

/// Load the Apollo ONNX model from a caller-given runtime library and model path
/// with explicit session options.
///
/// A measurement uses this to compare the CPU memory arena on and off.
/// [`init_runtime`] runs first, so the process loads ONNX Runtime once.
pub fn load_onnx_backend_with_options(
    runtime_library: &Path,
    model: &Path,
    options: OnnxOptions,
) -> Result<OnnxBackend, InferenceError> {
    let environment = runtime_environment(runtime_library)?;
    Ok(ChunkedInference::new(onnx::OnnxModel::load_with_options(
        &environment,
        model,
        options,
    )?))
}

/// Whether a CUDA session can start from this runtime and CUDA folder (task 08).
///
/// The check preloads the CUDA and cuDNN libraries from `cuda_folder`, loads ONNX
/// Runtime from `runtime_library`, and asks the runtime whether it carries the CUDA
/// execution provider. `runtime_library` must be the GPU build: the CPU build does
/// not advertise CUDA. A `false` result means the cheap checks failed, so
/// [`Device::Auto`] runs on the CPU. A `true` result means `Auto` may try the GPU;
/// [`load_onnx_backend_on_device`] then decides for real, and the CPU fallback stays
/// behind it (SRS §6.3).
pub fn gpu_provider_available(runtime_library: &Path, cuda_folder: &Path) -> bool {
    use ort::ep::ExecutionProvider;
    if onnx::preload_cuda_dylibs(cuda_folder).is_err() {
        return false;
    }
    if init_runtime(runtime_library).is_err() {
        return false;
    }
    ort::ep::CUDA::is_available().unwrap_or(false)
}

/// Load the Apollo ONNX model on a device from a caller-given runtime library.
///
/// [`Device::Gpu`] needs `cuda_folder`: the folder that holds the CUDA and cuDNN
/// libraries, and the GPU ONNX Runtime build whose `onnxruntime_providers_cuda.dll`
/// uses them. [`Device::Cpu`] and [`Device::Auto`] ignore `cuda_folder`. For the GPU
/// device the function registers the CUDA execution provider; when it cannot start
/// it returns [`InferenceError::ProviderStart`], and the caller runs the job again
/// on the CPU (SRS §6.3). [`init_runtime`] runs first, so the process loads ONNX
/// Runtime once.
pub fn load_onnx_backend_on_device(
    runtime_library: &Path,
    model: &Path,
    device: Device,
    cuda_folder: Option<&Path>,
) -> Result<OnnxBackend, InferenceError> {
    let environment = runtime_environment(runtime_library)?;
    Ok(ChunkedInference::new(onnx::OnnxModel::load_on_device(
        &environment,
        model,
        OnnxOptions::default(),
        device,
        cuda_folder,
    )?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    /// A model that returns its input unchanged.
    struct IdentityModel;

    impl Model for IdentityModel {
        fn infer(&mut self, samples: &[f32]) -> Result<Vec<f32>, InferenceError> {
            Ok(samples.to_vec())
        }
    }

    /// A model that returns one sample less than its input.
    struct ShortOutputModel;

    impl Model for ShortOutputModel {
        fn infer(&mut self, samples: &[f32]) -> Result<Vec<f32>, InferenceError> {
            Ok(samples[..samples.len() - 1].to_vec())
        }
    }

    /// A model that marks this many samples at each edge as a large finite
    /// value. It mimics the real model, whose output near an input edge is
    /// wrong. The marker is finite, because the engine now rejects a
    /// non-finite retained sample, and the file's own edges are retained.
    struct DegradedEdgesModel {
        degraded: usize,
    }

    impl Model for DegradedEdgesModel {
        fn infer(&mut self, samples: &[f32]) -> Result<Vec<f32>, InferenceError> {
            const MARKER: f32 = 1.0e6;
            let mut output = samples.to_vec();
            let degraded = self.degraded.min(output.len());
            let length = output.len();
            for sample in &mut output[..degraded] {
                *sample = MARKER;
            }
            for sample in &mut output[length - degraded..] {
                *sample = MARKER;
            }
            Ok(output)
        }
    }

    /// A model that records the length of every input it sees.
    struct RecordingModel {
        identity: IdentityModel,
        lengths: std::sync::Arc<std::sync::Mutex<Vec<usize>>>,
    }

    impl Model for RecordingModel {
        fn infer(&mut self, samples: &[f32]) -> Result<Vec<f32>, InferenceError> {
            self.lengths.lock().unwrap().push(samples.len());
            self.identity.infer(samples)
        }
    }

    /// An identity model that counts its calls, so a test can prove how many
    /// chunks ran. The counter is shared, because the backend owns the model.
    struct CountingModel {
        calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    }

    impl Model for CountingModel {
        fn infer(&mut self, samples: &[f32]) -> Result<Vec<f32>, InferenceError> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            Ok(samples.to_vec())
        }
    }

    /// A deterministic ramp, so the round-trip is not trivially zero.
    fn ramp(length: usize) -> Vec<f32> {
        (0..length)
            .map(|index| (index as f32 / length as f32) - 0.5)
            .collect()
    }

    /// Run one channel through a backend and return the outcome.
    fn restore_one<M: Model>(
        backend: &ChunkedInference<M>,
        samples: &[f32],
        settings: &RestoreSettings,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(RestoreProgress),
    ) -> RestoreOutcome {
        backend
            .restore(
                std::slice::from_ref(&samples.to_vec()),
                settings,
                progress,
                cancel,
            )
            .expect("the restore must succeed")
    }

    /// Build settings from sample counts, so the test never depends on rounding.
    fn settings(chunk: usize, overlap: usize, pad: usize) -> RestoreSettings {
        let rate = f64::from(SAMPLE_RATE);
        RestoreSettings {
            chunk_seconds: Some(chunk as f64 / rate),
            overlap_seconds: overlap as f64 / rate,
            chunk_pad_seconds: pad as f64 / rate,
        }
    }

    /// Assert that two buffers agree within `tolerance`.
    fn assert_close(a: &[f32], b: &[f32], tolerance: f32) {
        assert_eq!(a.len(), b.len(), "buffers must be the same length");
        for (index, (x, y)) in a.iter().zip(b).enumerate() {
            assert!(
                (x - y).abs() <= tolerance,
                "index {index}: {x} and {y} differ by more than {tolerance}"
            );
        }
    }

    #[test]
    fn an_identity_model_reproduces_the_input() {
        let samples = ramp(9_000);
        let backend = ChunkedInference::new(IdentityModel);
        let outcome = restore_one(
            &backend,
            &samples,
            &settings(3_000, 1_000, 500),
            &AtomicBool::new(false),
            &mut |_| {},
        );
        match outcome {
            RestoreOutcome::Complete(channels) => assert_close(&channels[0], &samples, 1e-6),
            RestoreOutcome::Cancelled => panic!("the run must not cancel"),
        }
    }

    #[test]
    fn padding_wider_than_the_hop_reproduces_the_input() {
        // Regression: the segment start must clamp at the file start when
        // the pad exceeds the step.
        let samples = ramp(80_000);
        let backend = ChunkedInference::new(IdentityModel);
        let outcome = restore_one(
            &backend,
            &samples,
            &settings(22_050, 4_410, 22_050),
            &AtomicBool::new(false),
            &mut |_| {},
        );
        match outcome {
            RestoreOutcome::Complete(channels) => assert_close(&channels[0], &samples, 1e-6),
            RestoreOutcome::Cancelled => panic!("the run must not cancel"),
        }
    }

    #[test]
    fn a_degraded_edges_model_is_discarded_by_the_pad() {
        let degraded = (0.05 * f64::from(SAMPLE_RATE)) as usize;
        let samples = ramp(80_000);
        let backend = ChunkedInference::new(DegradedEdgesModel { degraded });
        let outcome = restore_one(
            &backend,
            &samples,
            &settings(22_050, 4_410, degraded),
            &AtomicBool::new(false),
            &mut |_| {},
        );
        let channels = match outcome {
            RestoreOutcome::Complete(channels) => channels,
            RestoreOutcome::Cancelled => panic!("the run must not cancel"),
        };
        let restored = &channels[0];
        // The file's own first and last degraded samples have nothing outside
        // the file to pad with, so they stay wrong. The check starts after
        // them, as the Python test does.
        let interior = &restored[degraded..restored.len() - degraded];
        assert!(
            interior.iter().all(|sample| *sample < 1.0e6),
            "no degraded marker may reach the interior of the output"
        );
        assert_close(interior, &samples[degraded..samples.len() - degraded], 1e-6);
    }

    #[test]
    fn a_short_model_output_is_an_error() {
        let samples = ramp(100);
        let backend = ChunkedInference::new(ShortOutputModel);
        let error = backend
            .restore(
                std::slice::from_ref(&samples),
                &settings(60, 10, 0),
                &mut |_| {},
                &AtomicBool::new(false),
            )
            .expect_err("a short output must fail");
        assert!(
            error.to_string().contains("shorter"),
            "the error must name the short output, got: {error}"
        );
    }

    #[test]
    fn only_the_provider_run_memory_non_finite_and_host_refusal_errors_fall_back_to_the_cpu() {
        assert!(InferenceError::ProviderStart("x".to_string()).falls_back_to_cpu());
        assert!(InferenceError::Run("x".to_string()).falls_back_to_cpu());
        assert!(InferenceError::OutOfMemory("x".to_string()).falls_back_to_cpu());
        assert!(InferenceError::NonFinite {
            channel: 0,
            index: 0
        }
        .falls_back_to_cpu());
        assert!(InferenceError::InsufficientMemory {
            needed: 4812566784,
            budget: 4294967296,
            available: 8589934592,
        }
        .falls_back_to_cpu());
        assert!(!InferenceError::Model("x".to_string()).falls_back_to_cpu());
        assert!(!InferenceError::ShortOutput {
            expected: 1,
            got: 0
        }
        .falls_back_to_cpu());
        assert!(!InferenceError::Runtime("x".to_string()).falls_back_to_cpu());
        assert!(!InferenceError::Io("x".to_string()).falls_back_to_cpu());
        assert!(!InferenceError::UncoveredOutput.falls_back_to_cpu());
        assert!(!InferenceError::BothFailed {
            gpu: Box::new(InferenceError::ProviderStart("x".to_string())),
            cpu: Box::new(InferenceError::Model("x".to_string())),
        }
        .falls_back_to_cpu());
    }

    #[test]
    fn the_run_and_out_of_memory_messages_name_the_reason_in_plain_words() {
        let run = InferenceError::Run("CUDNN_STATUS_SUBLIBRARY_LOADING_FAILED".to_string());
        assert_eq!(
            run.to_string(),
            "the inference run failed: CUDNN_STATUS_SUBLIBRARY_LOADING_FAILED"
        );
        let memory = InferenceError::OutOfMemory("CUDA out of memory".to_string());
        assert_eq!(memory.to_string(), "out of memory: CUDA out of memory");
    }

    #[test]
    fn an_input_no_longer_than_one_chunk_takes_the_full_file_path() {
        // The chunk must exceed the mirrored length. 800 input samples
        // gain 88200 mirror samples, so the one call sees 89000 samples.
        let samples = ramp(800);
        let lengths = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let backend = ChunkedInference::new(RecordingModel {
            identity: IdentityModel,
            lengths: std::sync::Arc::clone(&lengths),
        });
        let outcome = restore_one(
            &backend,
            &samples,
            &settings(100_000, 0, 0),
            &AtomicBool::new(false),
            &mut |_| {},
        );
        assert_eq!(
            *lengths.lock().unwrap(),
            vec![89_000],
            "one call with the whole mirrored channel"
        );
        match outcome {
            RestoreOutcome::Complete(channels) => assert_eq!(channels, vec![samples]),
            RestoreOutcome::Cancelled => panic!("the run must not cancel"),
        }
    }

    #[test]
    fn the_last_segment_never_pads_past_the_mirrored_end() {
        // 1000 input samples become a 89200 sample mirrored channel. The
        // padded chunk is 1200 samples. No segment runs past the mirrored
        // end. The chunk before the last stops short there. The last
        // segment shifts left and keeps the full padded length.
        let samples = ramp(1_000);
        let lengths = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let backend = ChunkedInference::new(RecordingModel {
            identity: IdentityModel,
            lengths: std::sync::Arc::clone(&lengths),
        });
        let outcome = restore_one(
            &backend,
            &samples,
            &settings(600, 100, 300),
            &AtomicBool::new(false),
            &mut |_| {},
        );
        let windows = super::chunk_offsets(1_000 + 88_200, 600, 100).len();
        let mut expected = vec![1_200; windows - 2];
        expected.push(1_000);
        expected.push(1_200);
        assert_eq!(
            *lengths.lock().unwrap(),
            expected,
            "no segment may run past the mirrored end"
        );
        match outcome {
            RestoreOutcome::Complete(channels) => assert_close(&channels[0], &samples, 1e-6),
            RestoreOutcome::Cancelled => panic!("the run must not cancel"),
        }
    }

    #[test]
    fn a_chunk_before_the_last_stops_at_the_mirrored_end() {
        // Task 48 in mirrored coordinates: 850 input samples become an
        // 89050 sample mirrored channel. The padded chunk is 800 samples.
        // The chunk before the last would run past the mirrored end, so
        // its segment stops there at 750 samples. The first and last
        // segments keep the full padded length.
        let samples = ramp(850);
        let lengths = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let backend = ChunkedInference::new(RecordingModel {
            identity: IdentityModel,
            lengths: std::sync::Arc::clone(&lengths),
        });
        let outcome = restore_one(
            &backend,
            &samples,
            &settings(400, 100, 200),
            &AtomicBool::new(false),
            &mut |_| {},
        );
        let windows = super::chunk_offsets(850 + 88_200, 400, 100).len();
        let mut expected = vec![800; windows - 2];
        expected.push(750);
        expected.push(800);
        assert_eq!(
            *lengths.lock().unwrap(),
            expected,
            "the segment of the chunk before the last must stop at the mirrored end"
        );
        match outcome {
            RestoreOutcome::Complete(channels) => assert_close(&channels[0], &samples, 1e-6),
            RestoreOutcome::Cancelled => panic!("the run must not cancel"),
        }
    }

    #[test]
    fn the_last_segment_stops_at_the_mirrored_end_when_pad_is_zero() {
        // Task 48 in mirrored coordinates: 1000 input samples become a
        // 89200 sample mirrored channel. With no pad the last segment
        // holds the 200 samples left to the mirrored end. No zero fill
        // may extend it to the 600 sample chunk length.
        let samples = ramp(1_000);
        let lengths = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let backend = ChunkedInference::new(RecordingModel {
            identity: IdentityModel,
            lengths: std::sync::Arc::clone(&lengths),
        });
        let outcome = restore_one(
            &backend,
            &samples,
            &settings(600, 100, 0),
            &AtomicBool::new(false),
            &mut |_| {},
        );
        let windows = super::chunk_offsets(1_000 + 88_200, 600, 100).len();
        let mut expected = vec![600; windows - 1];
        expected.push(200);
        assert_eq!(
            *lengths.lock().unwrap(),
            expected,
            "with no pad the last segment must stop at the mirrored end"
        );
        match outcome {
            RestoreOutcome::Complete(channels) => assert_close(&channels[0], &samples, 1e-6),
            RestoreOutcome::Cancelled => panic!("the run must not cancel"),
        }
    }

    #[test]
    fn cancel_during_chunk_two_stops_the_run() {
        let samples = ramp(80_000);
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let backend = ChunkedInference::new(CountingModel {
            calls: std::sync::Arc::clone(&calls),
        });
        let settings = settings(22_050, 4_410, 0);
        let cancel = AtomicBool::new(false);
        let mut seen = Vec::new();
        let outcome = backend
            .restore(
                std::slice::from_ref(&samples),
                &settings,
                &mut |progress| {
                    seen.push(progress.chunk);
                    if progress.chunk == 2 {
                        cancel.store(true, Ordering::Relaxed);
                    }
                },
                &cancel,
            )
            .expect("the restore must not fail");
        assert_eq!(outcome, RestoreOutcome::Cancelled);
        assert_eq!(seen, vec![0, 1, 2], "the run stops during chunk 2");
        assert_eq!(
            calls.load(Ordering::Relaxed),
            3,
            "the model runs once per chunk and stops within one chunk"
        );
    }

    #[test]
    fn progress_reports_chunk_n_of_m_for_each_channel() {
        let channels = vec![ramp(80_000), ramp(80_000)];
        let backend = ChunkedInference::new(IdentityModel);
        let settings = settings(22_050, 4_410, 0);
        let mut seen = Vec::new();
        let outcome = backend
            .restore(
                &channels,
                &settings,
                &mut |progress| seen.push(progress),
                &AtomicBool::new(false),
            )
            .expect("the restore must succeed");
        assert!(matches!(outcome, RestoreOutcome::Complete(_)));
        let chunks = seen.iter().filter(|progress| progress.channel == 0).count();
        assert!(chunks > 1, "the fixture must have more than one chunk");
        for channel in 0..2 {
            let reports: Vec<_> = seen
                .iter()
                .filter(|progress| progress.channel == channel)
                .collect();
            assert_eq!(reports.len(), chunks);
            for (index, progress) in reports.iter().enumerate() {
                assert_eq!(progress.chunk, index);
                assert_eq!(progress.chunks, chunks);
            }
        }
    }

    /// A hand-written fake backend. It proves the pipeline can drive
    /// [`RestoreBackend`] without ONNX Runtime.
    struct FakeBackend;

    impl RestoreBackend for FakeBackend {
        fn restore(
            &self,
            channels: &[Vec<f32>],
            _settings: &RestoreSettings,
            progress: &mut dyn FnMut(RestoreProgress),
            cancel: &AtomicBool,
        ) -> Result<RestoreOutcome, InferenceError> {
            let chunks = channels.first().map_or(0, Vec::len).div_ceil(1_000);
            for (channel, samples) in channels.iter().enumerate() {
                for chunk in 0..chunks {
                    if cancel.load(Ordering::Relaxed) {
                        return Ok(RestoreOutcome::Cancelled);
                    }
                    progress(RestoreProgress {
                        chunk,
                        chunks,
                        channel,
                    });
                    let _ = samples;
                }
            }
            Ok(RestoreOutcome::Complete(channels.to_vec()))
        }
    }

    #[test]
    fn a_fake_restore_backend_drives_one_file_through_the_trait() {
        let channels = vec![vec![0.0f32; 2_500], vec![0.0f32; 2_500]];
        let mut seen = Vec::new();
        let outcome = FakeBackend
            .restore(
                &channels,
                &RestoreSettings::default(),
                &mut |progress| seen.push(progress),
                &AtomicBool::new(false),
            )
            .expect("the fake must not fail");
        assert_eq!(outcome, RestoreOutcome::Complete(channels));
        assert_eq!(seen.len(), 6, "three chunks on each of two channels");
        assert_eq!(
            seen[0],
            RestoreProgress {
                chunk: 0,
                chunks: 3,
                channel: 0
            }
        );
        assert_eq!(
            seen[5],
            RestoreProgress {
                chunk: 2,
                chunks: 3,
                channel: 1
            }
        );
    }

    #[test]
    fn chunk_offsets_cover_the_signal_without_a_redundant_final_chunk() {
        // 18 s at 44.1 kHz with six second chunks and one second of overlap.
        let total = 793_800;
        let starts = chunk_offsets(total, 264_600, 44_100);
        assert_eq!(starts, vec![0, 220_500, 441_000, 661_500]);
        assert!(starts[starts.len() - 1] + 264_600 >= total);
        assert!(starts[starts.len() - 2] + 264_600 < total);

        // An input that fits in one chunk starts at zero only.
        assert_eq!(chunk_offsets(1_000, 2_000, 100), vec![0]);
    }

    #[test]
    fn blend_weights_are_linear_ramps_at_the_edges() {
        let fade = 4;
        let head = blend_weights(10, fade, true, false);
        let tail = blend_weights(10, fade, false, true);
        assert_eq!(&head[..fade], &[0.0, 1.0 / 3.0, 2.0 / 3.0, 1.0]);
        assert_eq!(&head[fade..], &[1.0; 6]);
        assert_eq!(&tail[..10 - fade], &[1.0; 6]);
        assert_eq!(&tail[10 - fade..], &[1.0, 2.0 / 3.0, 1.0 / 3.0, 0.0]);
        // Adjacent chunks place `ramp[t]` against `ramp[fade - 1 - t]`, and the
        // pair sums to one at every overlap position.
        let ramp = blend_weights(fade, fade, true, false);
        for index in 0..fade {
            assert!((ramp[index] + ramp[fade - 1 - index] - 1.0).abs() < 1e-6);
        }
    }

    #[test]
    fn chunk_settings_reject_invalid_durations() {
        let rate = f64::from(SAMPLE_RATE);
        let cases: [(Option<f64>, f64, f64, &str); 6] = [
            (Some(0.0), 0.0, 0.0, "positive finite"),
            (Some(f64::INFINITY), 0.0, 0.0, "positive finite"),
            (Some(1.0), -0.1, 0.0, "non-negative finite"),
            (Some(1.0), f64::NAN, 0.0, "non-negative finite"),
            (Some(1.0), 0.0, -1.0, "non-negative finite"),
            (Some(1.0), 0.6, 0.0, "half the chunk"),
        ];
        for (chunk_seconds, overlap_seconds, pad_seconds, message) in cases {
            let error = chunk_sizes(chunk_seconds, overlap_seconds, pad_seconds)
                .expect_err("the settings must fail");
            assert!(
                error.to_string().contains(message),
                "expected {message:?}, got {error}"
            );
        }
        // A chunk shorter than one sample fails after the conversion.
        let error =
            chunk_sizes(Some(0.4 / rate), 0.0, 0.0).expect_err("a sub-sample chunk must fail");
        assert!(error.to_string().contains("shorter than one sample"));
        // No chunking is valid.
        assert_eq!(chunk_sizes(None, 1.0, 1.0).unwrap(), None);
    }

    /// A model that sets a shared cancel flag on its chosen call.
    struct CancellingModel {
        cancel: std::sync::Arc<AtomicBool>,
        at: usize,
        calls: usize,
    }

    impl Model for CancellingModel {
        fn infer(&mut self, samples: &[f32]) -> Result<Vec<f32>, InferenceError> {
            self.calls += 1;
            if self.calls == self.at {
                self.cancel.store(true, Ordering::Relaxed);
            }
            Ok(samples.to_vec())
        }
    }

    /// A model whose every output sample is NaN.
    struct AllNaNModel;

    impl Model for AllNaNModel {
        fn infer(&mut self, samples: &[f32]) -> Result<Vec<f32>, InferenceError> {
            Ok(vec![f32::NAN; samples.len()])
        }
    }

    /// A model that marks NaN from `from` onward on its first call only, so
    /// the NaN lands where the crop discards it.
    struct PadNaNModel {
        from: usize,
        calls: usize,
    }

    impl Model for PadNaNModel {
        fn infer(&mut self, samples: &[f32]) -> Result<Vec<f32>, InferenceError> {
            let mut output = samples.to_vec();
            if self.calls == 0 {
                for sample in &mut output[self.from..] {
                    *sample = f32::NAN;
                }
            }
            self.calls += 1;
            Ok(output)
        }
    }

    #[test]
    fn a_cancel_in_the_last_chunk_returns_cancelled() {
        // 1 s with 0.5 s chunks and 0.1 s overlap gives three chunks. The flag
        // is set inside the last model call, so only a post-call check sees it.
        let samples = ramp(44_100);
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let backend = ChunkedInference::new(CancellingModel {
            cancel: std::sync::Arc::clone(&cancel),
            at: 3,
            calls: 0,
        });
        let outcome = backend
            .restore(
                std::slice::from_ref(&samples),
                &settings(22_050, 4_410, 0),
                &mut |_| {},
                &cancel,
            )
            .expect("the restore must not fail");
        assert_eq!(outcome, RestoreOutcome::Cancelled);
    }

    #[test]
    fn a_cancel_in_the_full_file_call_returns_cancelled() {
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let backend = ChunkedInference::new(CancellingModel {
            cancel: std::sync::Arc::clone(&cancel),
            at: 1,
            calls: 0,
        });
        let outcome = backend
            .restore(
                &[vec![0.1; 1_000]],
                &RestoreSettings::default(),
                &mut |_| {},
                &cancel,
            )
            .expect("the restore must not fail");
        assert_eq!(outcome, RestoreOutcome::Cancelled);
    }

    #[test]
    fn a_cancel_in_the_last_channel_returns_cancelled() {
        let channels = vec![vec![0.1; 1_000], vec![0.1; 1_000]];
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let backend = ChunkedInference::new(CancellingModel {
            cancel: std::sync::Arc::clone(&cancel),
            at: 2,
            calls: 0,
        });
        let outcome = backend
            .restore(&channels, &RestoreSettings::default(), &mut |_| {}, &cancel)
            .expect("the restore must not fail");
        assert_eq!(outcome, RestoreOutcome::Cancelled);
    }

    #[test]
    fn a_short_full_file_output_is_an_error() {
        let error = ChunkedInference::new(ShortOutputModel)
            .restore(
                &[vec![0.1; 1_000]],
                &RestoreSettings::default(),
                &mut |_| {},
                &AtomicBool::new(false),
            )
            .expect_err("a short full-file output must fail");
        assert!(error.to_string().contains("shorter"), "{error}");
    }

    #[test]
    fn a_non_finite_retained_sample_is_an_error() {
        for case in [settings(600, 100, 0), RestoreSettings::default()] {
            let error = ChunkedInference::new(AllNaNModel)
                .restore(
                    &[vec![0.1; 1_000]],
                    &case,
                    &mut |_| {},
                    &AtomicBool::new(false),
                )
                .expect_err("a non-finite sample must fail");
            let message = error.to_string();
            assert!(
                message.contains("channel 0") && message.contains("index"),
                "the error must name the channel and the index: {message}"
            );
        }
    }

    /// One period of the test pattern. The period length is a multiple of
    /// nine, so a segment start shows its residue modulo nine in the offset
    /// of its first samples inside the period.
    fn pattern_at(index: usize) -> f32 {
        let slot = (index % 4410) as u32;
        let mut value = slot.wrapping_mul(2654435761);
        value ^= value >> 13;
        value = value.wrapping_mul(2246822519);
        value ^= value >> 16;
        ((value % 2000) as f32 / 1000.0) - 1.0
    }

    fn pattern_signal(length: usize, offset: usize) -> Vec<f32> {
        (0..length)
            .map(|index| pattern_at(index + offset))
            .collect()
    }

    /// A false model that moves its output 1105 samples early, unless the
    /// segment start is a multiple of nine samples. It finds the start from
    /// the pattern in the samples themselves.
    struct ShiftModel {
        calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        cancel: Option<std::sync::Arc<AtomicBool>>,
        cancel_at_call: Option<usize>,
    }

    impl Model for ShiftModel {
        fn infer(&mut self, samples: &[f32]) -> Result<Vec<f32>, InferenceError> {
            let call = self.calls.fetch_add(1, Ordering::Relaxed);
            if self.cancel_at_call == Some(call) {
                if let Some(flag) = &self.cancel {
                    flag.store(true, Ordering::Relaxed);
                }
            }
            if samples.len() < 64 {
                return Ok(samples.to_vec());
            }
            // A segment in the left mirror reads the pattern backwards.
            // Its first sample still names the start residue modulo nine,
            // because the mirror length is a multiple of nine.
            let offset = (0..4410)
                .find(|&start| (0..64).all(|step| samples[step] == pattern_at(start + step)))
                .or_else(|| {
                    (0..4410).find(|&start| {
                        (0..64)
                            .all(|step| samples[step] == pattern_at((start + 4410 - step) % 4410))
                    })
                });
            let Some(offset) = offset else {
                return Ok(samples.to_vec());
            };
            if offset % 9 == 0 {
                return Ok(samples.to_vec());
            }
            Ok((0..samples.len())
                .map(|index| {
                    if index + 1105 < samples.len() {
                        samples[index + 1105]
                    } else {
                        0.0
                    }
                })
                .collect())
        }
    }

    #[test]
    fn mirrored_ends_keep_degraded_segment_edges_out_of_the_output() {
        // The degraded model marks the first and last 0.5 s of every segment.
        // With 1 s of mirrored audio at both file ends, the marks land in the
        // dropped mirror parts. The file ends themselves stay clean.
        let samples = ramp(441_000);
        let backend = ChunkedInference::new(DegradedEdgesModel { degraded: 22_050 });
        let outcome = restore_one(
            &backend,
            &samples,
            &settings(132_300, 44_100, 44_100),
            &AtomicBool::new(false),
            &mut |_| {},
        );
        match outcome {
            RestoreOutcome::Complete(channels) => assert_close(&channels[0], &samples, 1e-6),
            RestoreOutcome::Cancelled => panic!("the run must not cancel"),
        }
    }

    #[test]
    fn an_early_chunk_runs_again_and_the_aligned_run_wins() {
        // Segment starts cycle through residues 0, 3, and 6 modulo nine, so
        // the reruns three and then six samples earlier reach an aligned
        // start for every early chunk that covers the song itself.
        let samples = pattern_signal(70_000, 0);
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let backend = ChunkedInference::new(ShiftModel {
            calls: std::sync::Arc::clone(&calls),
            cancel: None,
            cancel_at_call: None,
        });
        let mut seen = Vec::new();
        let outcome = backend
            .restore(
                std::slice::from_ref(&samples),
                &settings(20_000, 5_000, 3_000),
                &mut |progress| seen.push(progress),
                &AtomicBool::new(false),
            )
            .expect("the restore must succeed");
        match outcome {
            RestoreOutcome::Complete(channels) => assert_close(&channels[0], &samples, 1e-5),
            RestoreOutcome::Cancelled => panic!("the run must not cancel"),
        }
        let windows = super::chunk_offsets(70_000 + 2 * 44_100, 20_000, 5_000).len();
        assert!(
            calls.load(Ordering::Relaxed) > windows,
            "an early chunk must run again"
        );
        let reported: Vec<usize> = seen.iter().map(|progress| progress.chunk).collect();
        assert_eq!(reported, (0..windows).collect::<Vec<_>>());
        assert!(seen.iter().all(|progress| progress.chunks == windows));
    }

    #[test]
    fn shift_repair_works_for_one_channel_and_for_two() {
        // The second channel pattern starts 1233 samples in. That offset is
        // a multiple of nine, so both channels meet the same residues.
        let mono = vec![pattern_signal(70_000, 0)];
        let stereo = vec![pattern_signal(70_000, 0), pattern_signal(70_000, 1233)];
        for channels in [&mono, &stereo] {
            let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let backend = ChunkedInference::new(ShiftModel {
                calls,
                cancel: None,
                cancel_at_call: None,
            });
            let outcome = backend
                .restore(
                    channels,
                    &settings(20_000, 5_000, 3_000),
                    &mut |_| {},
                    &AtomicBool::new(false),
                )
                .expect("the restore must succeed");
            match outcome {
                RestoreOutcome::Complete(restored) => {
                    assert_eq!(restored.len(), channels.len());
                    for (got, want) in restored.iter().zip(channels) {
                        assert_close(got, want, 1e-5);
                    }
                }
                RestoreOutcome::Cancelled => panic!("the run must not cancel"),
            }
        }
    }

    #[test]
    fn short_and_boundary_lengths_keep_their_length_with_identity() {
        // Lengths: empty, one sample, under one second, exactly one chunk,
        // and one sample more than one chunk. The mirror still adds 44100
        // samples per side for every non-empty input. The trim drops them.
        for length in [0usize, 1, 2, 1000, 20_000, 20_001] {
            let samples = pattern_signal(length, 7);
            let backend = ChunkedInference::new(IdentityModel);
            let outcome = restore_one(
                &backend,
                &samples,
                &settings(20_000, 5_000, 3_000),
                &AtomicBool::new(false),
                &mut |_| {},
            );
            match outcome {
                RestoreOutcome::Complete(channels) => {
                    assert_eq!(channels[0].len(), length, "length {length}");
                    assert_close(&channels[0], &samples, 1e-6);
                }
                RestoreOutcome::Cancelled => panic!("the run must not cancel"),
            }
        }
    }

    #[test]
    fn silence_tone_fade_and_low_noise_do_not_start_a_rerun() {
        let length = 70_000;
        let tone: Vec<f32> = (0..length)
            .map(|index| {
                0.5 * (2.0 * std::f64::consts::PI * 440.0 * index as f64 / 44_100.0).sin() as f32
            })
            .collect();
        let fade: Vec<f32> = tone
            .iter()
            .enumerate()
            .map(|(index, sample)| sample * (1.0 - index as f32 / length as f32))
            .collect();
        let cases: Vec<Vec<f32>> = vec![
            vec![0.0; length],
            tone,
            fade,
            pattern_signal(length, 3)
                .iter()
                .map(|sample| sample * 1.0e-5)
                .collect(),
        ];
        let windows = super::chunk_offsets(length + 2 * 44_100, 20_000, 5_000).len();
        for samples in cases {
            let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let backend = ChunkedInference::new(CountingModel {
                calls: std::sync::Arc::clone(&calls),
            });
            let outcome = restore_one(
                &backend,
                &samples,
                &settings(20_000, 5_000, 3_000),
                &AtomicBool::new(false),
                &mut |_| {},
            );
            assert!(matches!(outcome, RestoreOutcome::Complete(_)));
            assert_eq!(
                calls.load(Ordering::Relaxed),
                windows,
                "the check must not start a rerun for this signal"
            );
        }
    }

    #[test]
    fn cancel_during_a_rerun_stops_the_run() {
        // Calls: chunk 0, chunk 1, and chunk 2 run once each. Chunk 3 runs
        // early, then runs again three samples earlier. That rerun is call
        // four (zero based) and sets the cancel flag inside the model.
        let samples = pattern_signal(70_000, 0);
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let backend = ChunkedInference::new(ShiftModel {
            calls: std::sync::Arc::clone(&calls),
            cancel: Some(std::sync::Arc::clone(&cancel)),
            cancel_at_call: Some(4),
        });
        let mut seen = Vec::new();
        let outcome = backend
            .restore(
                std::slice::from_ref(&samples),
                &settings(20_000, 5_000, 3_000),
                &mut |progress| seen.push(progress),
                &cancel,
            )
            .expect("the restore must not fail");
        assert_eq!(outcome, RestoreOutcome::Cancelled);
        assert_eq!(calls.load(Ordering::Relaxed), 5);
        let reported: Vec<usize> = seen.iter().map(|progress| progress.chunk).collect();
        assert_eq!(reported, vec![0, 1, 2, 3]);
        assert!(seen.iter().all(|progress| progress.chunks == 11));
    }

    #[test]
    fn a_rerun_of_the_last_window_stays_inside_the_segment() {
        // The last mirrored window ends at the mirrored end. Its segment
        // start residue makes every run early, so the chunk reruns twice.
        // The segment end stays fixed and the kept part stays inside.
        let samples = pattern_signal(120_000, 0);
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let backend = ChunkedInference::new(ShiftModel {
            calls,
            cancel: None,
            cancel_at_call: None,
        });
        let outcome = restore_one(
            &backend,
            &samples,
            &settings(60_000, 30_000, 10_000),
            &AtomicBool::new(false),
            &mut |_| {},
        );
        match outcome {
            RestoreOutcome::Complete(channels) => {
                assert_eq!(channels[0].len(), samples.len());
            }
            RestoreOutcome::Cancelled => panic!("the run must not cancel"),
        }
    }

    #[test]
    fn a_shifted_whole_file_run_runs_again_and_the_aligned_run_wins() {
        // The whole file path takes no window. Its one segment starts at
        // the mirrored start, so the early check must cover it too. The
        // pattern offset makes the first two runs early. The mirrored
        // samples run backwards, so each move steps the residue the
        // other way and the run six samples earlier aligns.
        let samples = pattern_signal(70_000, 3);
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let backend = ChunkedInference::new(ShiftModel {
            calls: std::sync::Arc::clone(&calls),
            cancel: None,
            cancel_at_call: None,
        });
        let mut seen = Vec::new();
        let outcome = backend
            .restore(
                std::slice::from_ref(&samples),
                &RestoreSettings::default(),
                &mut |progress| seen.push(progress),
                &AtomicBool::new(false),
            )
            .expect("the restore must succeed");
        match outcome {
            RestoreOutcome::Complete(channels) => assert_close(&channels[0], &samples, 1e-5),
            RestoreOutcome::Cancelled => panic!("the run must not cancel"),
        }
        assert_eq!(
            calls.load(Ordering::Relaxed),
            3,
            "the early whole file run must run again until the aligned run"
        );
        assert_eq!(
            seen,
            vec![RestoreProgress {
                chunk: 0,
                chunks: 1,
                channel: 0,
            }]
        );
    }

    #[test]
    fn an_early_first_chunk_of_a_long_input_runs_again() {
        // The first chunk is wider than the one second mirror, so its
        // kept part holds song samples while its segment still starts
        // at the mirrored start. The step and the pad keep every
        // segment start a multiple of nine samples. The pattern offset
        // makes each first run sit three residues early, and the run
        // three samples earlier aligns.
        let samples = pattern_signal(200_000, 3);
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let backend = ChunkedInference::new(ShiftModel {
            calls: std::sync::Arc::clone(&calls),
            cancel: None,
            cancel_at_call: None,
        });
        let mut seen = Vec::new();
        let outcome = backend
            .restore(
                std::slice::from_ref(&samples),
                &settings(60_000, 15_000, 9_000),
                &mut |progress| seen.push(progress),
                &AtomicBool::new(false),
            )
            .expect("the restore must succeed");
        match outcome {
            RestoreOutcome::Complete(channels) => assert_close(&channels[0], &samples, 1e-5),
            RestoreOutcome::Cancelled => panic!("the run must not cancel"),
        }
        let windows = super::chunk_offsets(200_000 + 2 * 44_100, 60_000, 15_000).len();
        assert!(
            calls.load(Ordering::Relaxed) > windows,
            "an early first chunk must run again"
        );
        let reported: Vec<usize> = seen.iter().map(|progress| progress.chunk).collect();
        assert_eq!(reported, (0..windows).collect::<Vec<_>>());
        assert!(seen.iter().all(|progress| progress.chunks == windows));
    }

    #[test]
    fn a_short_input_with_every_segment_at_the_start_runs_again() {
        // The padded segment covers the whole mirrored channel, so
        // every window starts its segment at the mirrored start. The
        // duplicate final segment runs once. The pattern offset makes
        // that run early and the run three samples earlier aligned.
        let samples = pattern_signal(30_000, 8);
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let backend = ChunkedInference::new(ShiftModel {
            calls: std::sync::Arc::clone(&calls),
            cancel: None,
            cancel_at_call: None,
        });
        let outcome = restore_one(
            &backend,
            &samples,
            &settings(100_000, 20_000, 30_000),
            &AtomicBool::new(false),
            &mut |_| {},
        );
        match outcome {
            RestoreOutcome::Complete(channels) => assert_close(&channels[0], &samples, 1e-5),
            RestoreOutcome::Cancelled => panic!("the run must not cancel"),
        }
        assert_eq!(
            calls.load(Ordering::Relaxed),
            2,
            "the early short input run must run again three samples earlier"
        );
    }

    #[test]
    fn a_shared_segment_with_wider_last_keep_runs_both_windows() {
        // A six second channel at six second chunks mirrors to two
        // windows over one shared whole segment. The last kept part
        // reaches past the previous kept part, so both windows run.
        let samples = pattern_signal(264_600, 0);
        let lengths = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let backend = ChunkedInference::new(RecordingModel {
            identity: IdentityModel,
            lengths: std::sync::Arc::clone(&lengths),
        });
        let outcome = restore_one(
            &backend,
            &samples,
            &settings(264_600, 44_100, 44_100),
            &AtomicBool::new(false),
            &mut |_| {},
        );
        assert_eq!(*lengths.lock().unwrap(), vec![352_800, 352_800]);
        match outcome {
            RestoreOutcome::Complete(channels) => assert_close(&channels[0], &samples, 1e-6),
            RestoreOutcome::Cancelled => panic!("the run must not cancel"),
        }
    }

    #[test]
    fn a_duplicate_final_segment_runs_once() {
        // A four minute channel at six second chunks gains one mirrored
        // window. Its segment duplicates the previous segment. The engine
        // calls the model once for the shared segment.
        let samples = ramp(240 * 44_100);
        let lengths = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let backend = ChunkedInference::new(RecordingModel {
            identity: IdentityModel,
            lengths: std::sync::Arc::clone(&lengths),
        });
        let outcome = restore_one(
            &backend,
            &samples,
            &settings(264_600, 44_100, 44_100),
            &AtomicBool::new(false),
            &mut |_| {},
        );
        let recorded = lengths.lock().unwrap();
        assert_eq!(recorded.len(), 48);
        assert!(recorded.iter().all(|length| *length == 352_800));
        drop(recorded);
        match outcome {
            RestoreOutcome::Complete(channels) => assert_close(&channels[0], &samples, 1e-6),
            RestoreOutcome::Cancelled => panic!("the run must not cancel"),
        }
    }

    #[test]
    fn a_non_finite_sample_outside_the_crop_is_not_an_error() {
        // Chunk 0 is 600 samples long with 100 samples of pad. Its segment is
        // 800 samples, and the last 200 are discarded. A NaN there does not
        // reach the output.
        let backend = ChunkedInference::new(PadNaNModel {
            from: 600,
            calls: 0,
        });
        let outcome = backend
            .restore(
                &[vec![0.1; 1_000]],
                &settings(600, 100, 100),
                &mut |_| {},
                &AtomicBool::new(false),
            )
            .expect("a discarded NaN must not fail");
        assert!(matches!(outcome, RestoreOutcome::Complete(_)));
    }
}
