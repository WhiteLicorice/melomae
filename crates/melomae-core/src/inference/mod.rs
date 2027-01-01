// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
//! Chunked inference for audio restore.
//!
//! This module turns duration settings into sample counts.
//! It runs the model on one channel at a time in chunks.
//! It pads each chunk, discards the pad, and blends overlaps.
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
fn expected_store_bytes(channels: &[Vec<f32>]) -> u64 {
    let samples: u64 = channels.iter().map(|channel| channel.len() as u64).sum();
    samples * 4 + samples / 8 + 4096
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

/// Restore one channel on the path that chunk sizes select for its length.
///
/// Only a channel longer than one chunk needs windows. Everything else
/// takes the whole file path, including an empty channel. `None`
/// signals a cancel to the caller.
fn restore_channel<M: Model>(
    model: &mut M,
    input: &[f32],
    channel: usize,
    sizes: Option<ChunkSizes>,
    progress: &mut dyn FnMut(RestoreProgress),
    cancel: &AtomicBool,
    state: &mut StoreState<'_>,
) -> Result<Option<Vec<f32>>, InferenceError> {
    match sizes {
        Some(sizes) if input.len() > sizes.chunk => {
            restore_chunked(model, input, channel, sizes, progress, cancel, state)
        }
        _ => restore_whole_file(model, input, channel, progress, cancel),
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

/// Restore one channel with one model call on the full channel.
///
/// The model may return extra samples past the channel end, and this
/// path keeps them. Finiteness therefore covers the whole returned
/// buffer, extra tail included.
fn restore_whole_file<M: Model>(
    model: &mut M,
    input: &[f32],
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
    let output = model.infer(input)?;
    if cancel.load(Ordering::Relaxed) {
        return Ok(None);
    }
    if output.len() < input.len() {
        return Err(InferenceError::ShortOutput {
            expected: input.len(),
            got: output.len(),
        });
    }
    for (index, sample) in output.iter().enumerate() {
        if !sample.is_finite() {
            return Err(InferenceError::NonFinite { channel, index });
        }
    }
    Ok(Some(output))
}

/// Restore one channel window by window, keeping only each chunk part.
///
/// Windows add weight times sample into shared accumulators, and
/// dividing each output sample by its weight sum makes the level
/// continuous at the joins. Without that division a sample whose fades
/// sum below one would come out quieter than its neighbors. A sample
/// no window covers has weight sum zero and fails instead of passing
/// out as silence.
fn restore_chunked<M: Model>(
    model: &mut M,
    input: &[f32],
    channel: usize,
    sizes: ChunkSizes,
    progress: &mut dyn FnMut(RestoreProgress),
    cancel: &AtomicBool,
    state: &mut StoreState<'_>,
) -> Result<Option<Vec<f32>>, InferenceError> {
    let windows = windows_for(input.len(), sizes);
    let count = windows.len();
    let mut output = vec![0.0f32; input.len()];
    let mut weight_sum = vec![0.0f32; input.len()];
    let mut store = state.store();
    let mut replayed = 0usize;
    let mut replay_reported = false;
    for (index, window) in windows.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let kept = window.keep_end - window.keep_start;
        let weights = blend_weights(kept, sizes.overlap, window.fade_in, window.fade_out);
        let crop = window.keep_start - window.segment_start;
        // A stored chunk skips the model call. When the stored prefix of this
        // channel ends, one progress report carries the stored position, so a bar
        // derived from the indices jumps there at once and never shows an empty
        // bar after a restart. The live report for the same chunk
        // follows it.
        if let Some(stored) = store
            .as_deref_mut()
            .and_then(|held| held.stored(channel, index, kept))
        {
            blend_kept(
                &mut output,
                &mut weight_sum,
                window.keep_start,
                &weights,
                &stored,
                0,
                channel,
            )?;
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
        let segment = &input[window.segment_start..window.segment_end];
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
        blend_kept(
            &mut output,
            &mut weight_sum,
            window.keep_start,
            &weights,
            &rendered,
            crop,
            channel,
        )?;
        if let Some(held) = store.as_deref_mut() {
            held.append(channel, index, &rendered[crop..crop + kept]);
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
        let samples = ramp(800);
        let lengths = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let backend = ChunkedInference::new(RecordingModel {
            identity: IdentityModel,
            lengths: std::sync::Arc::clone(&lengths),
        });
        let outcome = restore_one(
            &backend,
            &samples,
            &settings(1000, 0, 0),
            &AtomicBool::new(false),
            &mut |_| {},
        );
        assert_eq!(
            *lengths.lock().unwrap(),
            vec![800],
            "one call with the whole file"
        );
        match outcome {
            RestoreOutcome::Complete(channels) => assert_eq!(channels, vec![samples]),
            RestoreOutcome::Cancelled => panic!("the run must not cancel"),
        }
    }

    #[test]
    fn the_last_segment_never_pads_past_the_file_end() {
        // 1000 samples with 600-sample chunks and 300 samples of pad: the padded
        // chunk is 1200, longer than the file, so the last segment must stop at
        // the file end instead of padding with silence.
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
        assert_eq!(
            *lengths.lock().unwrap(),
            vec![1_000, 1_000],
            "no segment may run past the file end"
        );
        match outcome {
            RestoreOutcome::Complete(channels) => assert_close(&channels[0], &samples, 1e-6),
            RestoreOutcome::Cancelled => panic!("the run must not cancel"),
        }
    }

    #[test]
    fn a_chunk_before_the_last_stops_at_the_file_end() {
        // Task 48: 850 samples with 400-sample chunks, 100 samples of overlap,
        // and 200 samples of pad. The padded chunk is 800 samples. The chunk
        // before the last starts at 300, so its padded segment would run to
        // sample 900. The segment must stop at the file end instead. The
        // first and last segments keep the full padded length, so this case
        // isolates the clamp on the chunk before the last.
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
        assert_eq!(
            *lengths.lock().unwrap(),
            vec![800, 750, 800],
            "the segment of the chunk before the last must stop at the file end"
        );
        match outcome {
            RestoreOutcome::Complete(channels) => assert_close(&channels[0], &samples, 1e-6),
            RestoreOutcome::Cancelled => panic!("the run must not cancel"),
        }
    }

    #[test]
    fn the_last_segment_stops_at_the_file_end_when_pad_is_zero() {
        // Task 48: 1000 samples with 600-sample chunks, 100 samples of
        // overlap, and no pad. The last chunk starts at 500 and holds 500
        // valid samples. Its segment is those 500 samples. No zero fill may
        // extend it to the 600 sample chunk length.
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
        assert_eq!(
            *lengths.lock().unwrap(),
            vec![600, 500],
            "with no pad the last segment must stop at the file end"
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
