// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
//! The job pipeline: decode, restore, encode, tags, provenance, and history (ticket 17).
//!
//! One worker runs the jobs one at a time. The caller owns the thread (task 18
//! spawns it). Progress, stage, ETA, and message go to a callback as typed
//! [`PipelineEvent`] values. The core knows no Tauri type.
//!
//! Durable order per job: insert the row at batch start, decode, read the tags,
//! restore, record the settings, record the provenance value and the encode
//! temporary path, stamp provenance into the tags, encode through the one
//! encode entry to that temporary path, then end the job in one store
//! transaction. The
//! history row, the error text, and the final state commit together through
//! [`Store::finish_job`]. A crash before that commit leaves an active job. The
//! startup recovery in [`recover_and_clean`] repairs a finished output, removes
//! the dead run temporary files of requeued jobs, and requeues the rest.
//!
//! A cancelled job writes no history row. The batch report counts it from the
//! outcomes. Restored, skipped, and failed counts agree with the history rows.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::decode::{decode_file_with_sha256_cancel, hash_file, DecodeErrorKind};
use crate::encode::{encode_with_temporary_and_bitrate, Bitrate, EncodeResult, OutputFormat};
use crate::inference::chunk_budget::{
    choose_chunk_for_machine, choose_gpu_chunk, host_available_bytes, FileShape,
};
use crate::inference::resume::{current_threads, describe_choice, reusable_sizes, ResumeRequest};
use crate::inference::{
    chunk_choice, restore_on_device_with_resume, BackendOpener, Device, Fallback, InferenceError,
    RestoreBackend, RestoreOutcome, RestoreProgress, RestoreSettings, ResumeContext, ResumeParts,
    CHUNK_PAD_SECONDS, OVERLAP_SECONDS, SAMPLE_RATE,
};
use crate::provenance::{stamp, Provenance, Restore as ProvRestore};
use crate::store::{
    HistoryDevice, HistoryResult, HistoryRow, JobId, JobNotes, JobState, NewJobRow, Store,
    StoreError, Verdict,
};
use crate::tag_copy::{read_tags, TagErrorKind, TagSet};

/// The batch settings that do not belong to an item.
#[derive(Debug, Clone, PartialEq)]
pub struct PipelineConfig {
    /// The folder the outputs mirror into (SRS section 8.1).
    pub output_root: PathBuf,
    /// The output format of every job (SRS section 7).
    pub format: OutputFormat,
    /// The bitrate choice of a lossy format, or `None` for the format's default or for FLAC and
    /// WAV.
    pub bitrate: Option<Bitrate>,
    /// The requested device (SRS section 6.9).
    pub device: Device,
    /// A fixed chunk in seconds, or `None` for the free memory choice (SRS section 6.4).
    pub chunk_seconds: Option<f64>,
}

/// One file of a batch, with its own input root.
#[derive(Debug, Clone, PartialEq)]
pub struct PipelineItem {
    /// The folder this item mirrors from. Items may come from several roots (task 24).
    pub input_root: PathBuf,
    /// The input file, inside `input_root` or equal to it as a single file.
    pub input_path: PathBuf,
    /// The triage verdict, recorded in the history row when the job ends.
    pub verdict: Option<Verdict>,
    /// Whether this job restores. The store holds the flag per job (SRS section 6.7).
    pub restore_enabled: bool,
}

/// A pipeline stage in one progress event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// The job started. The output existence check and the decode follow.
    Decoding,
    /// The restore runs. Progress events carry chunk counts.
    Restoring,
    /// The encode writes the stream and the tags into its temporary file.
    Encoding,
    /// The encode published the output. Only the ending transaction remains.
    Tagging,
    /// The job ended restored.
    Done,
    /// The job ended failed.
    Failed,
    /// The job ended cancelled.
    Cancelled,
    /// The job ended skipped.
    Skipped,
}

/// One typed progress event. Task 18 wraps it with its attempt and sequence envelope.
#[derive(Debug, Clone, PartialEq)]
pub struct PipelineEvent {
    /// The job this event belongs to.
    pub job_id: JobId,
    /// The stage the job is in.
    pub stage: Stage,
    /// The chunk progress, on restore progress events only.
    pub progress: Option<RestoreProgress>,
    /// The total channel count of the decoded audio, on restoring
    /// events after the decode. `None` before the decode.
    pub channels: Option<usize>,
    /// The measured ETA. `None` until a chunk measurement exists.
    pub eta: Option<Duration>,
    /// A message for the user, on stage changes and endings.
    pub message: Option<String>,
    /// The device this job opened for its restore. `None` until a
    /// backend opened. A fallback stamps `None` on its own event. The
    /// next progress event stamps the CPU device that opened instead.
    pub device: Option<Device>,
}

/// The result of one ended job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobResult {
    /// The output was written and holds its provenance.
    Restored,
    /// The output already existed, or an earlier job of the batch took the output name.
    Skipped,
    /// The job failed. The outcome error holds the reason.
    Failed,
    /// The user cancelled. No output and no history row exist for this job.
    Cancelled,
}

/// The ending of one job, as the batch report and the events carry it.
#[derive(Debug, Clone, PartialEq)]
pub struct JobOutcome {
    /// The job row of this run. A retry gets a new row and a new ID.
    pub job_id: JobId,
    /// The input file.
    pub input_path: PathBuf,
    /// The planned output file, when the job has one.
    pub output_path: Option<PathBuf>,
    /// How the job ended.
    pub result: JobResult,
    /// The failure reason, on a failed job.
    pub error: Option<String>,
    /// Why the job skipped: `exists already`, or `same output name as {input}`.
    pub skip_reason: Option<String>,
    /// Tag fields the output format could not hold (SRS section 5.5).
    pub unsupported_fields: Vec<String>,
    /// Samples the integer format clamped (SRS section 7.4).
    pub clamped: usize,
    /// The device that ran the restore, after any fallback.
    pub device: Option<Device>,
    /// The GPU failure text, when the restore fell back to the CPU (SRS section 6.3).
    pub fallback_reason: Option<String>,
    /// A tag copy warning, such as a source container with no tag reader.
    pub tag_warning: Option<String>,
}

/// A store write the batch could not record.
///
/// The batch stops at this job. No outcome or final event claims a result
/// the store does not hold. The job row stays in its last recorded state and
/// later jobs stay queued. The next start repairs or requeues through
/// [`recover_and_clean`].
#[derive(Debug, Clone, PartialEq)]
pub struct StoreFailure {
    /// The job whose store write was refused.
    pub job_id: JobId,
    /// The refusal text.
    pub error: String,
}

/// The endings of one batch. Restored, skipped, and failed counts match the history rows.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BatchReport {
    /// One outcome per job, in run order. A job the batch stopped on has none.
    pub outcomes: Vec<JobOutcome>,
    /// Why the batch stopped, when the store refused a write.
    pub store_failure: Option<StoreFailure>,
}

/// Internal stop signal: one refused store write ends the batch.
struct StopBatch {
    job_id: JobId,
    error: StoreError,
}

fn stop(spec: &JobSpec, error: StoreError) -> StopBatch {
    StopBatch {
        job_id: spec.job_id,
        error,
    }
}

/// One job ending, or the stop that ends the batch.
type JobEnd = Result<JobOutcome, StopBatch>;

impl BatchReport {
    /// How many outcomes ended with `result`.
    pub fn count(&self, result: JobResult) -> usize {
        self.outcomes
            .iter()
            .filter(|outcome| outcome.result == result)
            .count()
    }
}

/// A failure of pipeline planning or of the store. A failed job is not this error.
#[derive(Debug)]
pub enum PipelineError {
    /// The batch plan is invalid. No job row was written for the offending item.
    Plan(String),
    /// A store call failed.
    Store(StoreError),
    /// No job has the requested ID.
    JobNotFound(JobId),
    /// The job is not in a state a retry can run from.
    JobNotRetryable { job_id: JobId, state: JobState },
}

impl fmt::Display for PipelineError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Plan(message) => formatter.write_str(message),
            Self::Store(error) => write!(formatter, "{error}"),
            Self::JobNotFound(id) => write!(formatter, "no job with id {id}"),
            Self::JobNotRetryable { job_id, state } => {
                write!(formatter, "job {job_id} in state {state} cannot be retried")
            }
        }
    }
}

impl std::error::Error for PipelineError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Store(error) => Some(error),
            _ => None,
        }
    }
}

impl From<StoreError> for PipelineError {
    fn from(error: StoreError) -> Self {
        match error {
            StoreError::JobNotFound(id) => Self::JobNotFound(id),
            other => Self::Store(other),
        }
    }
}

/// The cancel flags of one batch: one for the batch, one per job.
///
/// A job token registers at batch start, before its job runs. A cancel for a
/// waiting job therefore sticks. [`BatchHandle::cancel_all`] sets the batch
/// flag and every registered job flag, so a running restore stops between
/// chunks on either request.
#[derive(Debug, Clone, Default)]
pub struct BatchHandle {
    batch_cancel: Arc<AtomicBool>,
    job_cancels: Arc<Mutex<HashMap<JobId, Arc<AtomicBool>>>>,
}

impl BatchHandle {
    /// A fresh handle with no cancel set.
    pub fn new() -> Self {
        Self::default()
    }

    /// Cancels the whole batch and every job in it, running or waiting.
    pub fn cancel_all(&self) {
        self.batch_cancel.store(true, Ordering::Relaxed);
        let jobs = self
            .job_cancels
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for flag in jobs.values() {
            flag.store(true, Ordering::Relaxed);
        }
    }

    /// Cancels one job of this batch. Every job registers before the
    /// run loop starts, so a cancel for a waiting job records on its
    /// flag. A job outside the batch has no registration. The cancel
    /// then returns `false` and records nothing. Returns `true` once
    /// the flag is set.
    pub fn cancel_job(&self, job_id: JobId) -> bool {
        let jobs = match self.job_cancels.lock() {
            Ok(jobs) => jobs,
            Err(poisoned) => poisoned.into_inner(),
        };
        let Some(flag) = jobs.get(&job_id) else {
            return false;
        };
        flag.store(true, Ordering::Relaxed);
        true
    }

    /// The cancel flag of one job, or `None` when the handle holds no such job.
    pub fn job_flag(&self, job_id: JobId) -> Option<Arc<AtomicBool>> {
        let jobs = self
            .job_cancels
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        jobs.get(&job_id).cloned()
    }

    /// The registered job ids in ascending order. A cancel-all caller
    /// uses the list to end every waiting job at once.
    pub fn registered_jobs(&self) -> Vec<JobId> {
        let jobs = self
            .job_cancels
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut ids: Vec<JobId> = jobs.keys().copied().collect();
        ids.sort_unstable();
        ids
    }

    /// Registers a job and returns its flag. A batch cancel already given marks the flag too.
    fn register_job(&self, job_id: JobId) -> Arc<AtomicBool> {
        let mut jobs = self
            .job_cancels
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let flag = jobs
            .entry(job_id)
            .or_insert_with(|| Arc::new(AtomicBool::new(false)))
            .clone();
        if self.batch_cancel.load(Ordering::Relaxed) {
            flag.store(true, Ordering::Relaxed);
        }
        flag
    }

    /// Whether the batch flag or the job flag asks this job to stop.
    fn cancelled(&self, job_id: JobId) -> bool {
        if self.batch_cancel.load(Ordering::Relaxed) {
            return true;
        }
        self.job_flag(job_id)
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
    }
}

/// The opener wrapper that loads each device backend once per batch.
///
/// The first open for a device loads it. Later jobs reuse the cached backend.
/// An eviction drops the cached backend, so the next open loads a fresh one.
/// A `ProviderStart` failure latches: later GPU opens fail with the latched
/// reason at once, and the caller runs on the CPU without a repeated failed
/// start. Any other restore failure evicts without latching, so the next file
/// tries the GPU again.
///
/// The free video memory is read once, right before a GPU session opens, and
/// that figure stays with the cached session. The chunk
/// chooser gets the snapshot for every file of the session, so its own
/// arena does not shrink the next file's chunk. An eviction or a new
/// session reads the memory again. Host memory is not part of the snapshot.
/// The pipeline reads it for each file. Residual limit: another program
/// that takes video memory during a batch leaves the snapshot too high.
/// The chosen chunk can then run out of memory on the GPU, and the retry
/// on the CPU covers the file.
struct CachedOpener<'a> {
    inner: &'a dyn BackendOpener,
    cache: Mutex<HashMap<Device, Arc<dyn RestoreBackend>>>,
    gpu_failure: Mutex<Option<String>>,
    /// The free video memory read before the current GPU session opened.
    /// `None` outside `Some` means no session has read it yet.
    gpu_free_snapshot: Mutex<Option<Option<u64>>>,
}

struct CachedBackend(Arc<dyn RestoreBackend>);

impl RestoreBackend for CachedBackend {
    fn restore(
        &self,
        channels: &[Vec<f32>],
        settings: &RestoreSettings,
        progress: &mut dyn FnMut(RestoreProgress),
        cancel: &AtomicBool,
    ) -> Result<RestoreOutcome, InferenceError> {
        self.0.restore(channels, settings, progress, cancel)
    }

    fn restore_with_resume(
        &self,
        channels: &[Vec<f32>],
        settings: &RestoreSettings,
        progress: &mut dyn FnMut(RestoreProgress),
        cancel: &AtomicBool,
        resume: Option<&ResumeContext>,
    ) -> Result<RestoreOutcome, InferenceError> {
        self.0
            .restore_with_resume(channels, settings, progress, cancel, resume)
    }
}

impl<'a> CachedOpener<'a> {
    fn new(inner: &'a dyn BackendOpener) -> Self {
        Self {
            inner,
            cache: Mutex::new(HashMap::new()),
            gpu_failure: Mutex::new(None),
            gpu_free_snapshot: Mutex::new(None),
        }
    }

    fn evict(&self, device: Device) {
        self.cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&device);
        if device == Device::Gpu {
            // The snapshot belongs to the session. A dropped session takes
            // its figure with it, so the next open reads the memory again.
            *self
                .gpu_free_snapshot
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        }
    }

    fn latch_from(&self, error: &InferenceError) {
        if matches!(error, InferenceError::ProviderStart(_)) {
            let mut failure = self
                .gpu_failure
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if failure.is_none() {
                *failure = Some(error.to_string());
            }
            self.evict(Device::Gpu);
        }
    }
}

impl BackendOpener for CachedOpener<'_> {
    fn gpu_available(&self) -> bool {
        self.inner.gpu_available()
    }

    fn gpu_vram_bytes(&self) -> Option<u64> {
        let snapshot = *self
            .gpu_free_snapshot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match snapshot {
            Some(value) => value,
            None => self.inner.gpu_vram_bytes(),
        }
    }

    fn resume_parts(&self) -> ResumeParts {
        self.inner.resume_parts()
    }

    fn open(&self, device: Device) -> Result<Box<dyn RestoreBackend>, InferenceError> {
        if device == Device::Gpu {
            let failure = self
                .gpu_failure
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(reason) = failure.as_deref() {
                return Err(InferenceError::ProviderStart(reason.to_string()));
            }
        }
        let cached = {
            let cache = self
                .cache
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            cache.get(&device).cloned()
        };
        if let Some(backend) = cached {
            return Ok(Box::new(CachedBackend(backend)));
        }
        if device == Device::Gpu {
            // Read the free video memory right before the session opens.
            // The figure stays with this session until it is evicted.
            let free = self.inner.gpu_vram_bytes();
            *self
                .gpu_free_snapshot
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(free);
        }
        let backend = match self.inner.open(device) {
            Ok(backend) => backend,
            Err(error) => {
                if device == Device::Gpu {
                    // No session opened, so no snapshot stays behind.
                    self.evict(Device::Gpu);
                    self.latch_from(&error);
                }
                return Err(error);
            }
        };
        let shared: Arc<dyn RestoreBackend> = Arc::from(backend);
        self.cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(device, Arc::clone(&shared));
        Ok(Box::new(CachedBackend(shared)))
    }
}

/// The measured ETA clock of one restore attempt.
///
/// The first progress report starts the clock. The ETA stays `None` until a
/// report shows completed chunks. A fallback resets the tracker, so the CPU
/// attempt measures from its own first chunk.
struct EtaTracker {
    started: Option<Instant>,
    channels: usize,
    basis: usize,
    baselined: bool,
    expect_replay: bool,
    previous: Option<RestoreProgress>,
}

impl EtaTracker {
    fn new(channels: usize) -> Self {
        Self {
            started: None,
            channels: channels.max(1),
            basis: 0,
            baselined: false,
            expect_replay: false,
            previous: None,
        }
    }

    fn reset(&mut self) {
        self.started = None;
        self.basis = 0;
        self.baselined = false;
        self.previous = None;
    }

    fn on_progress(&mut self, report: RestoreProgress, now: Instant) -> Option<Duration> {
        // The total covers every channel of the file from the first report.
        // Counting only the channels seen so far would leave the later
        // channels out of the first channel estimate.
        let completed = report.channel * report.chunks + report.chunk;
        let total = report.chunks * self.channels;
        if self.started.is_none() && self.expect_replay {
            // Before the clock starts, a resumed run sends replay reports
            // only. Each one updates the baseline and starts no clock. The
            // first live report starts the clock with the baseline at its
            // own completed count, so only chunks this run computes count
            // as measured work. The engine sends a live report in three
            // shapes here. It repeats the replay report of the same chunk
            // at once. It opens the next channel at chunk zero after the
            // end report of a full channel. It opens the file at chunk
            // zero when nothing replayed. A one chunk channel at chunk
            // zero can still be the end report of a full channel, so that
            // shape waits for the next report. The pipeline sets
            // expect_replay only when a resume file is present, so a fresh
            // run never enters this branch.
            let live = self.previous.is_some_and(|previous| previous == report)
                || self.previous.is_some_and(|previous| {
                    report.channel > previous.channel
                        && report.chunk == 0
                        && previous.chunk + 1 == previous.chunks
                })
                || (self.previous.is_none()
                    && report.channel == 0
                    && report.chunk == 0
                    && report.chunks > 1);
            self.previous = Some(report);
            self.basis = completed;
            if live {
                self.started = Some(now);
                self.baselined = true;
            } else {
                return None;
            }
        }
        if self.started.is_none() {
            self.started = Some(now);
            // A fresh run measures from chunk zero, so its basis stays zero. A
            // resumed run already set the basis at its replay report.
            self.baselined = true;
        }
        let started = self.started.expect("the clock was just set");
        let done_this_run = completed.saturating_sub(self.basis);
        eta_for(
            started,
            done_this_run,
            total.saturating_sub(self.basis),
            now,
        )
    }
}

/// The ETA from one measurement: elapsed time scaled by the work still open.
fn eta_for(started: Instant, completed: usize, total: usize, now: Instant) -> Option<Duration> {
    if completed == 0 || total == 0 {
        return None;
    }
    if completed >= total {
        return Some(Duration::ZERO);
    }
    let elapsed = now.duration_since(started);
    Some(elapsed.mul_f64((total - completed) as f64 / completed as f64))
}

/// The resolved form of `path`.
///
/// The nearest existing ancestor goes through `canonicalize`, which returns
/// the real letter case on Windows. The remaining names join back on. A path
/// with no parent component resolves against the current folder.
fn resolved_path(path: &Path) -> PathBuf {
    let mut current = if path
        .parent()
        .is_some_and(|parent| parent.as_os_str().is_empty())
        && path.file_name().is_some()
    {
        PathBuf::from(".").join(path)
    } else {
        path.to_path_buf()
    };
    let mut suffix: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if let Ok(canonical) = current.canonicalize() {
            let mut resolved = canonical;
            for part in suffix.iter().rev() {
                resolved.push(part);
            }
            return resolved;
        }
        match (current.parent(), current.file_name()) {
            (Some(parent), Some(name)) if !parent.as_os_str().is_empty() => {
                suffix.push(name.to_os_string());
                current = parent.to_path_buf();
            }
            _ => return current,
        }
    }
}

/// One component as comparison text. Letter case folds on Windows only.
fn component_key(component: Component<'_>) -> String {
    let text = component.as_os_str().to_string_lossy().into_owned();
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text
    }
}

/// The comparison components of an already resolved path.
fn component_keys(resolved: &Path) -> Vec<String> {
    resolved.components().map(component_key).collect()
}

/// The comparison components of a path, resolved first.
fn key_components(path: &Path) -> Vec<String> {
    component_keys(&resolved_path(path))
}

/// Whether comparison components `child` sit strictly inside `parent`.
///
/// Components decide, on both platforms. A backslash is a legal name
/// character on Linux, so no text splitting happens here.
fn components_are_inside(child: &[String], parent: &[String]) -> bool {
    child.len() > parent.len() && child[..parent.len()] == parent[..]
}

/// The part of `resolved` below `resolved_root`, by components.
///
/// The comparison folds letter case on Windows only. The returned names keep
/// the case of `resolved`, which `canonicalize` read from the file system.
/// Equal paths give an empty relative path.
fn strip_relative(resolved: &Path, resolved_root: &Path) -> Option<PathBuf> {
    let root_keys = component_keys(resolved_root);
    let parts: Vec<Component<'_>> = resolved.components().collect();
    if parts.len() < root_keys.len() {
        return None;
    }
    if parts[..root_keys.len()]
        .iter()
        .map(|part| component_key(*part))
        .collect::<Vec<String>>()
        != root_keys
    {
        return None;
    }
    let mut relative = PathBuf::new();
    for part in &parts[root_keys.len()..] {
        relative.push(part.as_os_str());
    }
    Some(relative)
}

/// Validates one input root against the output root (SRS sections 8.1 to 8.4).
///
/// Equal roots fail. An output root inside the input root fails, because its
/// outputs would enter the next triage scan as inputs. An input root inside
/// the output root passes. The batch plan still rejects any planned output
/// that resolves to any input file. Task 41 reuses this one check for its
/// settings screen.
pub fn validate_roots(input_root: &Path, output_root: &Path) -> Result<(), PipelineError> {
    let input_key = key_components(input_root);
    let output_key = key_components(output_root);
    if input_key == output_key {
        return Err(PipelineError::Plan(format!(
            "the output folder `{}` is the input folder. \
             Choose an output folder outside the input folder.",
            output_root.display()
        )));
    }
    if components_are_inside(&output_key, &input_key) {
        return Err(PipelineError::Plan(format!(
            "the output folder `{}` sits inside the input folder `{}`. \
             Choose an output folder outside the input folder.",
            output_root.display(),
            input_root.display()
        )));
    }
    Ok(())
}

/// The written relative path of `input` under `input_root`, by components.
///
/// The prefix test compares components with letter case folded on Windows
/// only. The rest keeps the spelling of the input path. A rest with a `..`
/// component gives `None`. So does a prefix that does not share. An empty
/// rest (the input is the root file itself) gives the file name.
fn written_relative(input_root: &Path, input: &Path) -> Option<PathBuf> {
    let root_parts: Vec<Component<'_>> = input_root.components().collect();
    let input_parts: Vec<Component<'_>> = input.components().collect();
    if input_parts.len() < root_parts.len() {
        return None;
    }
    if input_parts[..root_parts.len()]
        .iter()
        .map(|part| component_key(*part))
        .collect::<Vec<String>>()
        != root_parts
            .iter()
            .map(|part| component_key(*part))
            .collect::<Vec<String>>()
    {
        return None;
    }
    let rest = &input_parts[root_parts.len()..];
    if rest.iter().any(|part| matches!(part, Component::ParentDir)) {
        return None;
    }
    if rest.is_empty() {
        return input.file_name().map(PathBuf::from);
    }
    let mut relative = PathBuf::new();
    for part in rest {
        relative.push(part.as_os_str());
    }
    Some(relative)
}

/// The path of `input` relative to its root, for mirroring, with its resolved keys.
///
/// The written path comes first. If the input path
/// starts with the root path by components and the rest holds no `..`, the
/// rest is the relative path with its own spelling. A junction inside the
/// root, or one that points out of it, keeps its written place. The scan
/// stores these written paths, and SRS section 8 keeps the relative path as
/// the user sees it. Only when the written paths do not share the prefix, or
/// the rest holds a `..`, does the resolved fallback apply: the parent
/// resolves through `canonicalize`, the resolved root leaves by components,
/// and the file name of the input itself joins last. The safety checks keep
/// the resolved comparison either way. The second value holds the resolved
/// comparison components of the input.
fn relative_mirror(
    input_root: &Path,
    resolved_root: &Path,
    input: &Path,
) -> Result<(PathBuf, Vec<String>), PipelineError> {
    if let Some(relative) = written_relative(input_root, input) {
        return Ok((relative, key_components(input)));
    }
    let resolved_input = resolved_path(input);
    let input_key = component_keys(&resolved_input);
    if component_keys(resolved_root) == input_key {
        let name = input.file_name().ok_or_else(|| {
            PipelineError::Plan(format!(
                "the input `{}` has no file name to mirror",
                input.display()
            ))
        })?;
        return Ok((PathBuf::from(name), input_key));
    }
    let Some(file_name) = input.file_name() else {
        return Err(PipelineError::Plan(format!(
            "the input `{}` has no file name to mirror",
            input.display()
        )));
    };
    let resolved_parent = resolved_input.parent().ok_or_else(|| {
        PipelineError::Plan(format!(
            "the input `{}` is not inside its input folder `{}`. \
             Choose the folder that holds the input as its input folder.",
            input.display(),
            input_root.display()
        ))
    })?;
    let Some(mut relative) = strip_relative(resolved_parent, resolved_root) else {
        return Err(PipelineError::Plan(format!(
            "the input `{}` is not inside its input folder `{}`. \
             Choose the folder that holds the input as its input folder.",
            input.display(),
            input_root.display()
        )));
    };
    relative.push(file_name);
    Ok((relative, input_key))
}

/// Plans the mirrored output of one input (SRS sections 8.1 and 8.2).
///
/// The output keeps the input relative path and file name. Only the extension
/// changes to the output format. A plan whose output resolves to the input
/// file itself fails. The root check of [`validate_roots`] runs first.
pub fn plan_output_path(
    input_root: &Path,
    output_root: &Path,
    input: &Path,
    format: OutputFormat,
) -> Result<PathBuf, PipelineError> {
    validate_roots(input_root, output_root)?;
    let resolved_root = resolved_path(input_root);
    Ok(plan_one(input_root, &resolved_root, output_root, input, format)?.path)
}

/// One planned output with the resolved keys the batch cross check reuses.
struct PlannedOutput {
    path: PathBuf,
    input_key: Vec<String>,
    output_key: Vec<String>,
}

/// Plans one output without the root check. The caller validated the roots
/// and resolved the input root once for the batch.
fn plan_one(
    input_root: &Path,
    resolved_root: &Path,
    output_root: &Path,
    input: &Path,
    format: OutputFormat,
) -> Result<PlannedOutput, PipelineError> {
    let (relative, input_key) = relative_mirror(input_root, resolved_root, input)?;
    let mut output = output_root.join(relative);
    output.set_extension(format.extension());
    let output_key = key_components(&output);
    if output_key == input_key {
        return Err(PipelineError::Plan(format!(
            "the output `{}` is the input file. Melomae never writes to an input file. \
             Choose an output folder outside the input folder.",
            output.display()
        )));
    }
    Ok(PlannedOutput {
        path: output,
        input_key,
        output_key,
    })
}

/// Plans the outputs of a batch in item order, in one pass over the items.
///
/// Each distinct input root is validated once. Each input path resolves once
/// into a key set. Each planned output then looks its key up in that set, so
/// the cross check costs one resolution per file and not one per pair. Task
/// 41 reuses this planner for its batch preview.
pub fn plan_batch(
    items: &[PipelineItem],
    output_root: &Path,
    format: OutputFormat,
) -> Result<Vec<PathBuf>, PipelineError> {
    let mut planned: Vec<PlannedOutput> = Vec::with_capacity(items.len());
    let mut resolved_roots: HashMap<PathBuf, PathBuf> = HashMap::new();
    for item in items {
        // The store keeps paths as text. A path with no exact Unicode text
        // would be stored lossily and could name a different file, so the
        // plan refuses it.
        if item.input_path.to_str().is_none() {
            return Err(PipelineError::Plan(format!(
                "the input path `{}` is not valid Unicode text. Melomae stores paths as text \
                 and cannot name this file exactly. Rename the file to a Unicode name.",
                item.input_path.display()
            )));
        }
        let resolved_root = match resolved_roots.get(&item.input_root) {
            Some(resolved) => resolved.clone(),
            None => {
                validate_roots(&item.input_root, output_root)?;
                let resolved = resolved_path(&item.input_root);
                resolved_roots.insert(item.input_root.clone(), resolved.clone());
                resolved
            }
        };
        planned.push(plan_one(
            &item.input_root,
            &resolved_root,
            output_root,
            &item.input_path,
            format,
        )?);
        if planned
            .last()
            .expect("one planned output")
            .path
            .to_str()
            .is_none()
        {
            return Err(PipelineError::Plan(format!(
                "the output path `{}` is not valid Unicode text. Melomae stores paths as text \
                 and cannot name this file exactly. Choose an output folder with a Unicode name.",
                planned.last().expect("one planned output").path.display()
            )));
        }
    }
    let input_by_key: HashMap<Vec<String>, &Path> = items
        .iter()
        .zip(planned.iter())
        .map(|(item, planned)| (planned.input_key.clone(), item.input_path.as_path()))
        .collect();
    for planned_one in &planned {
        if let Some(input) = input_by_key.get(&planned_one.output_key) {
            return Err(PipelineError::Plan(format!(
                "the output `{}` is the input file `{}`. Melomae never writes to an input file. \
                 Choose an output folder outside the input folder.",
                planned_one.path.display(),
                input.display()
            )));
        }
    }
    Ok(planned.into_iter().map(|planned| planned.path).collect())
}

/// The output format a recorded output path names, from its extension.
///
/// A resumed or retried job takes its format from this extension, never from
/// the current config. A config format change between the batch start and the
/// resume must not write new data into the old file name.
fn format_from_output_path(path: &Path) -> Option<OutputFormat> {
    let extension = path.extension()?.to_str()?;
    [
        OutputFormat::Flac,
        OutputFormat::Wav,
        OutputFormat::Mp3,
        OutputFormat::Vorbis,
        OutputFormat::Opus,
    ]
    .into_iter()
    .find(|format| format.extension().eq_ignore_ascii_case(extension))
}

/// Resolve the bitrate choice of one job from its format and its recorded choice.
///
/// A stored choice must still be one the format accepts. `None` selects the format's default, so
/// an older Opus job without a stored bitrate keeps 256 kb/s. FLAC and WAV resolve to `None`.
fn resolve_job_bitrate(
    format: OutputFormat,
    stored_kbps: Option<u32>,
) -> Result<Option<Bitrate>, String> {
    let requested =
        match stored_kbps {
            Some(kbps) => Some(Bitrate::from_kbps(kbps).ok_or_else(|| {
                format!("the recorded bitrate {kbps} kb/s is not a bitrate choice")
            })?),
            None => None,
        };
    format.resolve_bitrate(requested)
}

/// One job to run: a fresh row from a batch, a pending row, or a retry row.
struct JobSpec {
    job_id: JobId,
    input_path: PathBuf,
    output_path: Option<PathBuf>,
    verdict: Option<Verdict>,
    restore_enabled: bool,
    bitrate_kbps: Option<u32>,
}

/// The folder that holds the resume files of the jobs in `store`.
fn resume_dir_for(store: &Store) -> PathBuf {
    let parent = store
        .path()
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    parent.join("resume")
}

/// The resume file of one job (ticket 71). The name carries the job ID, so recovery
/// finds the file, and a retry under a new ID starts from zero.
fn resume_file_for(store: &Store, job_id: JobId) -> PathBuf {
    resume_file_for_db(store.path(), job_id)
}

/// The resume file of one job for a database path (ticket 71). The
/// folder beside the database holds it, as in `resume_file_for`. A
/// caller outside the pipeline (the bridge cancel claim) computes the
/// same path to remove the file when the claim ends the job.
pub fn resume_file_for_db(db_path: &Path, job_id: JobId) -> PathBuf {
    let parent = db_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    parent.join("resume").join(format!("job-{job_id}.bin"))
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or_default()
}

fn emit(
    events: &mut dyn FnMut(PipelineEvent),
    job_id: JobId,
    stage: Stage,
    progress: Option<RestoreProgress>,
    eta: Option<Duration>,
    message: Option<String>,
    device: Option<Device>,
) {
    events(PipelineEvent {
        job_id,
        stage,
        progress,
        channels: None,
        eta,
        message,
        device,
    });
}

fn history_row(
    spec: &JobSpec,
    hash: Option<String>,
    settings: Option<String>,
    provenance: Option<String>,
    result: HistoryResult,
    restore_ran: Option<bool>,
    device: Option<HistoryDevice>,
) -> HistoryRow {
    HistoryRow {
        input_path: spec.input_path.to_string_lossy().into_owned(),
        input_sha256: hash,
        output_path: spec
            .output_path
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned()),
        verdict: spec.verdict,
        settings,
        provenance,
        result,
        recorded_at: now_unix(),
        restore_ran,
        device,
        bitrate_kbps: spec.bitrate_kbps,
    }
}

/// The history device of one completing device. Auto completes no
/// restore, so it records no device.
fn history_device_of(device: Device) -> Option<HistoryDevice> {
    match device {
        Device::Cpu => Some(HistoryDevice::Cpu),
        Device::Gpu => Some(HistoryDevice::Gpu),
        Device::Auto => None,
    }
}

/// The history device of one recorded settings text. Recovery reads
/// the job settings the completing attempt wrote: a video memory
/// line ran on the GPU, a predicted inference peak line ran on the
/// CPU.
fn history_device_of_settings(settings: Option<&str>) -> Option<HistoryDevice> {
    let settings = settings?;
    if settings.contains("video memory") {
        Some(HistoryDevice::Gpu)
    } else if settings.contains("predicted inference peak") {
        Some(HistoryDevice::Cpu)
    } else {
        None
    }
}

/// Ends a job through `finish` and settles its recorded temporary path.
///
/// The temporary sweep runs first, behind the form check. The finish then
/// writes the settle in its own transaction: it clears the column when the
/// temporary is gone, and keeps the path when the temporary still exists,
/// so the row keeps naming that one file and the next start sweeps and
/// reports it. No second write can split the ending from the record.
/// Every other terminal row stops naming a path, and no later start stats
/// a finished row again.
fn finish_and_sweep_temp(
    store: &Store,
    job_id: JobId,
    finish: impl FnOnce(Option<&str>) -> Result<(), crate::store::StoreError>,
) -> Result<(), crate::store::StoreError> {
    let before = store.job(job_id)?;
    let gone = sweep_recorded_temp(&before, &mut Vec::new(), &mut Vec::new());
    finish(if gone {
        None
    } else {
        before.temp_path.as_deref()
    })
}

/// Ends a job failed in one transaction and builds its outcome.
/// `restore_attempted` records whether a restore attempt ran before
/// the failure. A decode failure before the attempt reads false.
///
/// A refused write stops the batch instead. No failed outcome or final
/// event exists then, because the store holds neither. One refusal
/// stands down quietly: the store already holds the cancelled ending,
/// because a cancel claim ended the queued job and emitted its event.
/// The loop then returns the cancelled outcome for the count and emits
/// nothing more, as in `finish_cancelled`.
#[allow(clippy::too_many_arguments)]
fn finish_failed(
    store: &Store,
    spec: &JobSpec,
    hash: Option<String>,
    settings: Option<String>,
    reason: String,
    restore_attempted: bool,
    events: &mut dyn FnMut(PipelineEvent),
    base: &JobOutcome,
) -> JobEnd {
    let row = history_row(
        spec,
        hash,
        settings,
        None,
        HistoryResult::Failed,
        Some(spec.restore_enabled && restore_attempted),
        None,
    );
    match finish_and_sweep_temp(store, spec.job_id, |keep| {
        store.finish_job(
            spec.job_id,
            Some(&row),
            JobState::Failed,
            Some(&reason),
            keep,
            None,
            &JobNotes::default(),
        )
    }) {
        Ok(()) => {
            emit(
                events,
                spec.job_id,
                Stage::Failed,
                None,
                None,
                Some(reason.clone()),
                base.device,
            );
            Ok(JobOutcome {
                error: Some(reason),
                result: JobResult::Failed,
                ..base.clone()
            })
        }
        Err(StoreError::IllegalTransition {
            from: JobState::Cancelled,
            ..
        }) => Ok(JobOutcome {
            result: JobResult::Cancelled,
            ..base.clone()
        }),
        Err(error) => Err(stop(spec, error)),
    }
}

/// Ends a job cancelled. No history row is written for a cancelled job.
///
/// A refused write stops the batch instead, with no cancelled or failed
/// outcome and no final event. One refusal stands down quietly: the
/// store already holds the cancelled ending, because a cancel claim
/// ended the queued job and emitted its event. The loop then returns
/// the cancelled outcome for the count and emits nothing more, so the
/// job ends in one state with one event.
fn finish_cancelled(
    store: &Store,
    spec: &JobSpec,
    events: &mut dyn FnMut(PipelineEvent),
    base: &JobOutcome,
) -> JobEnd {
    match finish_and_sweep_temp(store, spec.job_id, |keep| {
        store.finish_job(
            spec.job_id,
            None,
            JobState::Cancelled,
            None,
            keep,
            None,
            &JobNotes::default(),
        )
    }) {
        Ok(()) => {
            emit(
                events,
                spec.job_id,
                Stage::Cancelled,
                None,
                None,
                None,
                base.device,
            );
            Ok(JobOutcome {
                result: JobResult::Cancelled,
                ..base.clone()
            })
        }
        Err(StoreError::IllegalTransition {
            from: JobState::Cancelled,
            ..
        }) => Ok(JobOutcome {
            result: JobResult::Cancelled,
            ..base.clone()
        }),
        Err(error) => Err(stop(spec, error)),
    }
}

/// Ends a job skipped in one transaction, with its reason on the outcome.
/// `restore_attempted` records whether a restore attempt ran before
/// the skip. A skip before the decode reads false.
///
/// A refused write stops the batch instead. One refusal stands down
/// quietly on a claimed cancel, as in `finish_cancelled`: the
/// cancelled outcome, and no second event.
fn finish_skipped(
    store: &Store,
    spec: &JobSpec,
    hash: String,
    reason: String,
    restore_attempted: bool,
    events: &mut dyn FnMut(PipelineEvent),
    base: &JobOutcome,
) -> JobEnd {
    let row = history_row(
        spec,
        Some(hash),
        None,
        None,
        HistoryResult::Skipped,
        Some(spec.restore_enabled && restore_attempted),
        None,
    );
    match finish_and_sweep_temp(store, spec.job_id, |keep| {
        store.finish_job(
            spec.job_id,
            Some(&row),
            JobState::Done,
            None,
            keep,
            Some(reason.as_str()),
            &JobNotes::default(),
        )
    }) {
        Ok(()) => {
            emit(
                events,
                spec.job_id,
                Stage::Skipped,
                None,
                None,
                Some(reason.clone()),
                base.device,
            );
            Ok(JobOutcome {
                result: JobResult::Skipped,
                skip_reason: Some(reason),
                ..base.clone()
            })
        }
        Err(StoreError::IllegalTransition {
            from: JobState::Cancelled,
            ..
        }) => Ok(JobOutcome {
            result: JobResult::Cancelled,
            ..base.clone()
        }),
        Err(error) => Err(stop(spec, error)),
    }
}

/// Runs one job and deletes its resume file at every terminal ending (ticket 71
/// scope 7). A refused store write keeps the file, because the job stays active in
/// its last recorded state and the next start resumes the same job row.
fn run_one_job(
    store: &Store,
    config: &PipelineConfig,
    spec: &JobSpec,
    opener: &CachedOpener<'_>,
    handle: &BatchHandle,
    winners: &mut HashMap<Vec<String>, PathBuf>,
    events: &mut dyn FnMut(PipelineEvent),
) -> JobEnd {
    let end = run_one_job_inner(store, config, spec, opener, handle, winners, events);
    if end.is_ok() {
        let _ = fs::remove_file(resume_file_for(store, spec.job_id));
    }
    end
}

/// Runs one job from its first check to its ending transaction.
fn run_one_job_inner(
    store: &Store,
    config: &PipelineConfig,
    spec: &JobSpec,
    opener: &CachedOpener<'_>,
    handle: &BatchHandle,
    winners: &mut HashMap<Vec<String>, PathBuf>,
    events: &mut dyn FnMut(PipelineEvent),
) -> JobEnd {
    let base = JobOutcome {
        job_id: spec.job_id,
        input_path: spec.input_path.clone(),
        output_path: spec.output_path.clone(),
        result: JobResult::Failed,
        error: None,
        skip_reason: None,
        unsupported_fields: Vec::new(),
        clamped: 0,
        device: None,
        fallback_reason: None,
        tag_warning: None,
    };
    // A cancel claim ends a waiting job at once, in the store and on
    // the page, while an earlier job still runs. When the loop reaches
    // such a job it counts the cancelled outcome and emits nothing:
    // the job never starts and its one event already went out.
    match store.job(spec.job_id) {
        Ok(job) if job.state == JobState::Cancelled => {
            return Ok(JobOutcome {
                result: JobResult::Cancelled,
                ..base.clone()
            });
        }
        Ok(_) => {}
        Err(error) => return Err(stop(spec, error)),
    }
    emit(events, spec.job_id, Stage::Decoding, None, None, None, None);

    let Some(output) = spec.output_path.clone() else {
        return finish_failed(
            store,
            spec,
            None,
            None,
            "the job has no recorded output path. Start the batch again.".to_string(),
            false,
            events,
            &base,
        );
    };

    // The recorded path decides the format. The config format serves only a
    // fresh batch, whose planned paths already carry it.
    let Some(format) = format_from_output_path(&output) else {
        return finish_failed(
            store,
            spec,
            None,
            None,
            format!(
                "the recorded output path `{}` has an extension no output format has. \
                 The job stops here instead of writing the wrong data into it.",
                output.display()
            ),
            false,
            events,
            &base,
        );
    };
    let bitrate = match resolve_job_bitrate(format, spec.bitrate_kbps) {
        Ok(bitrate) => bitrate,
        Err(reason) => {
            return finish_failed(store, spec, None, None, reason, false, events, &base);
        }
    };

    // Skip before the decode. A winner of this batch owns the output name.
    // A file already on disk wins over the decode too. The history row needs
    // the hash, so a skip reads the file for the hash only. A failed hash
    // read fails the job.
    let output_key = key_components(&output);
    let skip_reason = match winners.get(&output_key) {
        Some(winner) => Some(format!("same output name as {}", winner.display())),
        None if output.exists() => Some("exists already".to_string()),
        None => None,
    };
    let job_token = handle.register_job(spec.job_id);
    if let Some(reason) = skip_reason {
        if handle.cancelled(spec.job_id) {
            return finish_cancelled(store, spec, events, &base);
        }
        return match hash_file(&spec.input_path, &job_token) {
            Ok(hash) => finish_skipped(store, spec, hash, reason, false, events, &base),
            Err(error) if error.kind() == DecodeErrorKind::Cancelled => {
                finish_cancelled(store, spec, events, &base)
            }
            Err(error) => finish_failed(
                store,
                spec,
                None,
                None,
                format!("read the input for its hash: {error}"),
                false,
                events,
                &base,
            ),
        };
    }
    if handle.cancelled(spec.job_id) {
        return finish_cancelled(store, spec, events, &base);
    }

    let (audio, hash) = match decode_file_with_sha256_cancel(&spec.input_path, &job_token) {
        Ok(decoded) => decoded,
        Err(error) => {
            let (decode_error, hash) = error.into_parts();
            if decode_error.kind() == DecodeErrorKind::Cancelled || handle.cancelled(spec.job_id) {
                return finish_cancelled(store, spec, events, &base);
            }
            return finish_failed(
                store,
                spec,
                hash,
                None,
                decode_error.to_string(),
                false,
                events,
                &base,
            );
        }
    };
    if handle.cancelled(spec.job_id) {
        return finish_cancelled(store, spec, events, &base);
    }

    let mut tags = match read_tags(&spec.input_path) {
        Ok(tags) => tags,
        Err(error) if error.kind() == TagErrorKind::NoReader => {
            let mut warned = base.clone();
            warned.tag_warning = Some(format!(
                "the tags of {} were not copied, because Melomae cannot read tags from this kind of file",
                spec.input_path.display()
            ));
            return run_restored(
                store,
                config,
                format,
                bitrate,
                spec,
                opener,
                handle,
                winners,
                events,
                &warned,
                audio,
                hash,
                TagSet::default(),
            );
        }
        Err(error) if !error.is_disk_error() => {
            // The source tags cannot be read: keep the audio and name every tag as lost.
            return run_restored(
                store,
                config,
                format,
                bitrate,
                spec,
                opener,
                handle,
                winners,
                events,
                &base,
                audio,
                hash,
                TagSet::unreadable(),
            );
        }
        Err(error) => {
            return finish_failed(
                store,
                spec,
                Some(hash),
                None,
                format!("read the tags: {error}"),
                false,
                events,
                &base,
            );
        }
    };
    if handle.cancelled(spec.job_id) {
        return finish_cancelled(store, spec, events, &base);
    }
    run_restored(
        store,
        config,
        format,
        bitrate,
        spec,
        opener,
        handle,
        winners,
        events,
        &base,
        audio,
        hash,
        std::mem::take(&mut tags),
    )
}

/// Runs the restore (unless off) and the encode of a decoded job.
#[allow(clippy::too_many_arguments)]
fn run_restored(
    store: &Store,
    config: &PipelineConfig,
    format: OutputFormat,
    bitrate: Option<Bitrate>,
    spec: &JobSpec,
    opener: &CachedOpener<'_>,
    handle: &BatchHandle,
    winners: &mut HashMap<Vec<String>, PathBuf>,
    events: &mut dyn FnMut(PipelineEvent),
    base: &JobOutcome,
    audio: crate::decode::AudioBuffer,
    hash: String,
    mut tags: TagSet,
) -> JobEnd {
    let output = spec
        .output_path
        .clone()
        .expect("the caller checked the output");
    let job_token = handle.register_job(spec.job_id);
    let mut device_used: Option<Device> = None;
    let mut settings_used: Option<RestoreSettings> = None;
    let mut budget_line: Option<String> = None;
    let mut fallback_reason: Option<String> = None;

    let restored_audio = if spec.restore_enabled {
        // A cancel claim that lands before this transition already
        // ended the job. Stand down through the cancelled ending:
        // it emits nothing more and keeps the one event.
        if let Err(error) = store.transition_job(spec.job_id, JobState::Restoring) {
            return match error {
                StoreError::IllegalTransition {
                    from: JobState::Cancelled,
                    ..
                } => finish_cancelled(store, spec, events, base),
                other => Err(stop(spec, other)),
            };
        }
        emit(
            events,
            spec.job_id,
            Stage::Restoring,
            None,
            None,
            None,
            None,
        );
        if handle.cancelled(spec.job_id) {
            return finish_cancelled(store, spec, events, base);
        }

        let shape = FileShape {
            frames: audio.frames() as u64,
            channels: audio.channel_count() as u64,
        };
        let chosen_settings = std::cell::Cell::new(None::<RestoreSettings>);
        let chosen_line = std::cell::Cell::new(None::<String>);
        // The resume request of this job (ticket 71). The file name carries the job
        // ID, so a retry under a new ID starts from zero on its own.
        let resume_request = Some(ResumeRequest {
            file: resume_file_for(store, spec.job_id),
            input_sha256: hash.clone(),
            parts: opener.resume_parts(),
            threads: current_threads(),
            sample_rate: audio.sample_rate(),
            channels: audio.channels().len() as u32,
            frames: audio
                .channels()
                .iter()
                .map(|channel| channel.len() as u64)
                .collect(),
            app_version: crate::VERSION.to_string(),
        });
        // The settings text lands in the job row when the choice is made. A
        // refusal is stashed and stops the batch after the restore call.
        let settings_write_error = std::cell::RefCell::new(None::<StoreError>);
        // The device of the attempt whose backend opened. The opener
        // opens before settings are chosen, so this cell holds the
        // opened device while its progress reports run.
        let opened_device = std::rc::Rc::new(std::cell::RefCell::new(None::<Device>));
        let opened_for_settings = std::rc::Rc::clone(&opened_device);
        let settings_for = |device: Device| -> Result<RestoreSettings, InferenceError> {
            *opened_for_settings.borrow_mut() = Some(device);
            let choice = chunk_choice(config.chunk_seconds, || match device {
                Device::Gpu => {
                    choose_gpu_chunk(opener.gpu_vram_bytes(), host_available_bytes(), shape)
                }
                _ => choose_chunk_for_machine(shape),
            })?;
            let mut settings = RestoreSettings {
                chunk_seconds: Some(choice.seconds()),
                overlap_seconds: OVERLAP_SECONDS,
                chunk_pad_seconds: CHUNK_PAD_SECONDS,
            };
            let mut line: Option<String> = None;
            // A recorded chunk stands when it still fits (ticket 71 scope 4). The
            // reuse needs the free memory choice, so a fixed chunk skips this step
            // and the header match alone decides at store open.
            if config.chunk_seconds.is_none() {
                if let Some(request) = &resume_request {
                    let fresh = settings.chunk_sizes()?.expect("the choice chunks");
                    if let Some(recorded) = reusable_sizes(request, device, fresh, &choice) {
                        if recorded != fresh {
                            settings.chunk_seconds =
                                Some(recorded.chunk as f64 / f64::from(SAMPLE_RATE));
                            line = Some(describe_choice(shape, device, choice, recorded));
                        }
                    }
                }
            }
            let line = line.unwrap_or_else(|| choice.describe(shape, device));
            if let Err(error) = store.set_job_settings(spec.job_id, Some(&line)) {
                *settings_write_error.borrow_mut() = Some(error);
            }
            chosen_line.set(Some(line));
            chosen_settings.set(Some(settings.clone()));
            Ok(settings)
        };
        // The progress and fallback callbacks share the event sink, the ETA
        // tracker, and the fallback reason. Each callback borrows them one at
        // a time, so the sink stays ordered: progress, fallback, progress.
        let sink = std::cell::RefCell::new(&mut *events);
        let channel_count = audio.channel_count();
        let mut eta_tracker = EtaTracker::new(channel_count);
        // A resume file on disk means this run may open with a replay report.
        // The tracker then baselines on it instead of starting its clock.
        eta_tracker.expect_replay = resume_request
            .as_ref()
            .is_some_and(|request| request.file.is_file());
        let tracker = std::rc::Rc::new(std::cell::RefCell::new(eta_tracker));
        let fallback_cell = std::rc::Rc::new(std::cell::RefCell::new(None::<String>));
        let job_id = spec.job_id;
        let progress_sink = &sink;
        let progress_tracker = std::rc::Rc::clone(&tracker);
        let progress_device = std::rc::Rc::clone(&opened_device);
        let mut progress = move |report: RestoreProgress| {
            let eta = progress_tracker
                .borrow_mut()
                .on_progress(report, Instant::now());
            let mut slot = progress_sink.borrow_mut();
            let sink_fn: &mut dyn FnMut(PipelineEvent) = &mut **slot;
            sink_fn(PipelineEvent {
                job_id,
                stage: Stage::Restoring,
                progress: Some(report),
                channels: Some(channel_count),
                eta,
                message: None,
                device: *progress_device.borrow(),
            });
        };
        let fallback_tracker = std::rc::Rc::clone(&tracker);
        let fallback_reason_cell = std::rc::Rc::clone(&fallback_cell);
        let mut on_fallback = |fallback: &Fallback| {
            fallback_tracker.borrow_mut().reset();
            *fallback_reason_cell.borrow_mut() = Some(fallback.reason.to_string());
            opener.latch_from(&fallback.reason);
            opener.evict(Device::Gpu);
            let mut slot = sink.borrow_mut();
            let sink_fn: &mut dyn FnMut(PipelineEvent) = &mut **slot;
            sink_fn(PipelineEvent {
                job_id,
                stage: Stage::Restoring,
                progress: None,
                channels: Some(channel_count),
                eta: None,
                message: Some(format!(
                    "the GPU restore failed: {}. Falling back to the CPU.",
                    fallback.reason
                )),
                device: None,
            });
        };
        let report = restore_on_device_with_resume(
            opener,
            config.device,
            audio.channels(),
            &settings_for,
            &mut progress,
            &mut on_fallback,
            &job_token,
            resume_request.as_ref(),
        );
        settings_used = chosen_settings.take();
        budget_line = chosen_line.take();
        if fallback_reason.is_none() {
            fallback_reason = fallback_cell.borrow_mut().take();
        }
        if let Some(error) = settings_write_error.borrow_mut().take() {
            return Err(stop(spec, error));
        }
        let report = match report {
            Ok(report) => report,
            Err(error) => {
                opener.latch_from(&error);
                if let InferenceError::BothFailed { gpu, cpu: _ } = &error {
                    opener.latch_from(gpu);
                }
                opener.evict(Device::Gpu);
                opener.evict(Device::Cpu);
                let mut failed_base = base.clone();
                failed_base.fallback_reason = fallback_reason.clone();
                return finish_failed(
                    store,
                    spec,
                    Some(hash),
                    budget_line,
                    error.to_string(),
                    true,
                    events,
                    &failed_base,
                );
            }
        };
        if let Some(fallback) = &report.fallback {
            fallback_reason = Some(fallback.reason.to_string());
        }
        let channels = match report.outcome {
            RestoreOutcome::Cancelled => {
                let mut cancelled_base = base.clone();
                cancelled_base.device = Some(report.device);
                cancelled_base.fallback_reason = fallback_reason.clone();
                return finish_cancelled(store, spec, events, &cancelled_base);
            }
            RestoreOutcome::Complete(channels) => channels,
        };
        device_used = Some(report.device);
        crate::decode::AudioBuffer::new(audio.sample_rate(), channels)
    } else {
        audio
    };

    // Every ending from here on knows the device that ran and any fallback.
    let mut encode_base = base.clone();
    encode_base.device = device_used;
    encode_base.fallback_reason = fallback_reason.clone();

    if let Err(error) = store.transition_job(spec.job_id, JobState::Encoding) {
        return match error {
            StoreError::IllegalTransition {
                from: JobState::Cancelled,
                ..
            } => finish_cancelled(store, spec, events, &encode_base),
            other => Err(stop(spec, other)),
        };
    }
    emit(
        events,
        spec.job_id,
        Stage::Encoding,
        None,
        None,
        None,
        device_used,
    );
    if handle.cancelled(spec.job_id) {
        return finish_cancelled(store, spec, events, &encode_base);
    }

    let provenance = Provenance {
        restore: if spec.restore_enabled {
            Some(ProvRestore {
                device: device_used.unwrap_or(Device::Cpu),
                settings: settings_used.clone().unwrap_or_default(),
            })
        } else {
            None
        },
        date: SystemTime::now(),
    };
    let value = provenance.value();
    stamp(&mut tags, &value, format);

    // The provenance value and the temporary path land in the job row before
    // the encode starts. Recovery after a crash pairs the output with this
    // job by that exact value and removes only that temporary file.
    let temporary = crate::encode::temporary_path_for(&output);
    if let Err(error) =
        store.set_job_provenance_temp(spec.job_id, &value, &temporary.to_string_lossy(), &hash)
    {
        return Err(stop(spec, error));
    }

    let (result, unsupported) = match encode_with_temporary_and_bitrate(
        &restored_audio,
        &output,
        format,
        bitrate,
        Some(&tags),
        Some(&job_token),
        Some(&temporary),
    ) {
        Ok(encoded) => encoded,
        Err(error) => {
            return finish_failed(
                store,
                spec,
                Some(hash),
                budget_line,
                error.to_string(),
                true,
                events,
                &encode_base,
            );
        }
    };
    match result {
        EncodeResult::Cancelled => finish_cancelled(store, spec, events, &encode_base),
        EncodeResult::OutputExists => finish_skipped(
            store,
            spec,
            hash,
            "exists already".to_string(),
            true,
            events,
            &encode_base,
        ),
        EncodeResult::Complete(encode_outcome) => {
            // The publish inside the encode is the completion boundary. A
            // cancel set after it does not undo the file. The job finishes.
            emit(
                events,
                spec.job_id,
                Stage::Tagging,
                None,
                None,
                None,
                device_used,
            );
            winners.insert(key_components(&output), spec.input_path.clone());
            let row = history_row(
                spec,
                Some(hash),
                budget_line,
                Some(value),
                HistoryResult::Restored,
                Some(spec.restore_enabled),
                device_used.and_then(history_device_of),
            );
            let notes = JobNotes {
                unsupported_fields: unsupported.clone(),
                clamped: encode_outcome.clamped,
            };
            match finish_and_sweep_temp(store, spec.job_id, |keep| {
                store.finish_job(
                    spec.job_id,
                    Some(&row),
                    JobState::Done,
                    None,
                    keep,
                    None,
                    &notes,
                )
            }) {
                Ok(()) => {
                    emit(
                        events,
                        spec.job_id,
                        Stage::Done,
                        None,
                        None,
                        None,
                        device_used,
                    );
                    Ok(JobOutcome {
                        result: JobResult::Restored,
                        unsupported_fields: unsupported,
                        clamped: encode_outcome.clamped,
                        device: device_used,
                        fallback_reason,
                        ..base.clone()
                    })
                }
                Err(error) => Err(stop(spec, error)),
            }
        }
    }
}

/// Runs the specs one at a time under one cached opener and one winner registry.
fn run_specs(
    store: &Store,
    config: &PipelineConfig,
    specs: Vec<JobSpec>,
    opener: &dyn BackendOpener,
    handle: &BatchHandle,
    events: &mut dyn FnMut(PipelineEvent),
) -> (Vec<JobOutcome>, Option<StopBatch>) {
    // A GPU start failure latches across the batch. The latch lives on the
    // cached opener, so later files fall back without a repeated failed start.
    let cached = CachedOpener::new(opener);
    let mut winners: HashMap<Vec<String>, PathBuf> = HashMap::new();
    let mut outcomes = Vec::with_capacity(specs.len());
    let mut stopped_at = None;
    for spec in &specs {
        handle.register_job(spec.job_id);
        match run_one_job(store, config, spec, &cached, handle, &mut winners, events) {
            Ok(outcome) => outcomes.push(outcome),
            Err(stopped) => {
                // One refused write stops the batch. Later jobs stay queued
                // and the stopped job keeps its last recorded state.
                stopped_at = Some(stopped);
                break;
            }
        }
    }
    (outcomes, stopped_at)
}

/// Builds the public report from the outcomes and any stop.
fn batch_report(outcomes: Vec<JobOutcome>, stopped_at: Option<StopBatch>) -> BatchReport {
    BatchReport {
        outcomes,
        store_failure: stopped_at.map(|stopped| StoreFailure {
            job_id: stopped.job_id,
            error: stopped.error.to_string(),
        }),
    }
}

/// Plans, inserts, and runs one batch from items (SRS sections 8 and 9).
///
/// Items run in input path order, so a second run decides a shared output name
/// the same way. The first input that completes for an output owns the name.
/// A later input for the same output skips with the reason
/// `same output name as {input}` (ticket 17 Q2). When the first input fails,
/// the next one takes its place. One failed job does not stop the batch.
pub fn run_batch(
    store: &Store,
    config: &PipelineConfig,
    items: &[PipelineItem],
    opener: &dyn BackendOpener,
    handle: &BatchHandle,
    events: &mut dyn FnMut(PipelineEvent),
) -> Result<BatchReport, PipelineError> {
    let mut sorted: Vec<PipelineItem> = items.to_vec();
    sorted.sort_by(|left, right| {
        left.input_path
            .cmp(&right.input_path)
            .then_with(|| left.input_root.cmp(&right.input_root))
    });

    let bitrate = config
        .format
        .resolve_bitrate(config.bitrate)
        .map_err(PipelineError::Plan)?;
    let planned = plan_batch(&sorted, &config.output_root, config.format)?;

    // One transaction inserts the whole batch with its output paths. A crash
    // leaves no half batch and no job without a path.
    let rows: Vec<NewJobRow> = sorted
        .iter()
        .zip(planned.iter())
        .map(|(item, output)| NewJobRow {
            input_path: item.input_path.to_string_lossy().into_owned(),
            restore_enabled: item.restore_enabled,
            output_path: Some(output.to_string_lossy().into_owned()),
            verdict: item.verdict,
            bitrate_kbps: bitrate.map(Bitrate::kbps),
        })
        .collect();
    let job_ids = store.insert_jobs(&rows)?;

    let mut specs = Vec::with_capacity(sorted.len());
    for ((item, output), job_id) in sorted.iter().zip(planned.iter()).zip(job_ids.iter()) {
        handle.register_job(*job_id);
        specs.push(JobSpec {
            job_id: *job_id,
            input_path: item.input_path.clone(),
            output_path: Some(output.clone()),
            verdict: item.verdict,
            restore_enabled: item.restore_enabled,
            bitrate_kbps: bitrate.map(Bitrate::kbps),
        });
    }
    let (outcomes, stopped) = run_specs(store, config, specs, opener, handle, events);
    Ok(batch_report(outcomes, stopped))
}

/// Runs the jobs a previous batch left queued, on their existing rows.
///
/// This is the resume path after [`recover_and_clean`]. A resumed job keeps
/// its recorded verdict from the job row. The output path comes from the job
/// row too. A changed output folder in
/// `config` does not move a resumed job. It keeps its recorded path, and the
/// format comes from that path extension.
pub fn run_pending_jobs(
    store: &Store,
    config: &PipelineConfig,
    opener: &dyn BackendOpener,
    handle: &BatchHandle,
    events: &mut dyn FnMut(PipelineEvent),
) -> Result<BatchReport, PipelineError> {
    let specs: Vec<JobSpec> = store
        .jobs()?
        .into_iter()
        .filter(|job| job.state == JobState::Queued)
        .map(|job| JobSpec {
            job_id: job.id,
            input_path: PathBuf::from(&job.input_path),
            output_path: job.output_path.as_deref().map(PathBuf::from),
            verdict: job.verdict,
            restore_enabled: job.restore_enabled,
            bitrate_kbps: job.bitrate_kbps,
        })
        .collect();
    for spec in &specs {
        handle.register_job(spec.job_id);
    }
    let (outcomes, stopped) = run_specs(store, config, specs, opener, handle, events);
    Ok(batch_report(outcomes, stopped))
}

/// Retries a failed or cancelled job as a new job row (ticket 17 Q4).
///
/// The old row keeps its state and its history row. The retry gets a new ID,
/// a new history row when it ends, and the recorded output path of the old
/// job. A changed output folder or format in `config` does not move a retry.
/// It keeps the recorded path and its extension format. A job in any other
/// state returns
/// [`PipelineError::JobNotRetryable`].
pub fn retry_failed_job(
    store: &Store,
    config: &PipelineConfig,
    job_id: JobId,
    opener: &dyn BackendOpener,
    handle: &BatchHandle,
    events: &mut dyn FnMut(PipelineEvent),
) -> Result<JobOutcome, PipelineError> {
    let job = match store.job(job_id) {
        Ok(job) => job,
        Err(StoreError::JobNotFound(id)) => return Err(PipelineError::JobNotFound(id)),
        Err(error) => return Err(PipelineError::Store(error)),
    };
    if !matches!(job.state, JobState::Failed | JobState::Cancelled) {
        return Err(PipelineError::JobNotRetryable {
            job_id,
            state: job.state,
        });
    }
    let Some(output) = job.output_path.clone() else {
        return Err(PipelineError::Plan(format!(
            "job {job_id} has no recorded output path, so it cannot be retried. \
             Start the batch again."
        )));
    };
    let new_ids = store.insert_jobs(&[NewJobRow {
        input_path: job.input_path.clone(),
        restore_enabled: job.restore_enabled,
        output_path: Some(output.clone()),
        verdict: job.verdict,
        bitrate_kbps: job.bitrate_kbps,
    }])?;
    let new_id = new_ids[0];
    handle.register_job(new_id);
    let spec = JobSpec {
        job_id: new_id,
        input_path: PathBuf::from(&job.input_path),
        output_path: Some(PathBuf::from(&output)),
        verdict: job.verdict,
        restore_enabled: job.restore_enabled,
        bitrate_kbps: job.bitrate_kbps,
    };
    let (mut outcomes, stopped) = run_specs(store, config, vec![spec], opener, handle, events);
    if let Some(stopped) = stopped {
        return Err(PipelineError::Store(stopped.error));
    }
    Ok(outcomes.remove(0))
}

/// What startup recovery did.
#[derive(Debug, Clone, PartialEq)]
pub struct RecoveryReport {
    /// Jobs moved from an active state back to `queued`.
    pub requeued: usize,
    /// Jobs whose finished output recovery repaired into a restored ending.
    pub repaired: usize,
    /// Temporary files of the dead run that recovery removed.
    pub removed_temporaries: Vec<PathBuf>,
    /// Recorded temporary paths recovery left in place. The path fails the
    /// form check against its job output, so recovery does not touch it.
    pub left_temporaries: Vec<PathBuf>,
}

/// Whether `temp` has the form of the encoder temporary for `output`.
///
/// The encoder names its temporaries `.{output name}.melomae-{pid}-{stamp}.tmp`
/// beside the output. Recovery removes a recorded path only when it sits in
/// the output folder and carries that form. Anything else stays, and the
/// report names it.
fn recorded_temp_is_ours(temp: &Path, output: &Path) -> bool {
    if temp.parent() != output.parent() {
        return false;
    }
    let (Some(temp_name), Some(output_name)) = (
        temp.file_name()
            .map(|name| name.to_string_lossy().into_owned()),
        output
            .file_name()
            .map(|name| name.to_string_lossy().into_owned()),
    ) else {
        return false;
    };
    let Some(middle) = temp_name
        .strip_prefix(&format!(".{output_name}.melomae-"))
        .and_then(|rest| rest.strip_suffix(".tmp"))
    else {
        return false;
    };
    let mut stamp = middle.split('-');
    matches!(
        (stamp.next(), stamp.next(), stamp.next()),
        (Some(pid), Some(value), None)
            if !pid.is_empty()
                && pid.bytes().all(|byte| byte.is_ascii_digit())
                && !value.is_empty()
                && value.bytes().all(|byte| byte.is_ascii_digit())
    )
}

/// The last provenance value stamped into `output`, else `None`.
///
/// Recovery compares it byte for byte with the value the job row recorded
/// before the encode. Only the last value counts.
fn last_provenance_value(output: &Path) -> Option<String> {
    let tags = read_tags(output).ok()?;
    let field = tags
        .custom()
        .iter()
        .find(|field| field.name().eq_ignore_ascii_case("MELOMAE_PROVENANCE"))?;
    field.values().last().cloned()
}
/// Sweep one recorded temporary path.
///
/// The path goes only when it passes the form check against the job output
/// and names a regular file. A path that exists and stays, for either
/// reason, lands in `left`. A path that does not exist lands nowhere.
/// Returns whether the path is gone afterwards (removed, absent, or never
/// recorded), which decides whether the row may stop naming it.
fn sweep_recorded_temp(
    job: &crate::store::Job,
    removed: &mut Vec<PathBuf>,
    left: &mut Vec<PathBuf>,
) -> bool {
    let Some(temp_path) = job.temp_path.as_deref() else {
        return true;
    };
    let path = PathBuf::from(temp_path);
    let ours = job
        .output_path
        .as_deref()
        .is_some_and(|output_text| recorded_temp_is_ours(&path, Path::new(output_text)));
    if ours && path.is_file() && fs::remove_file(&path).is_ok() {
        removed.push(path);
        return true;
    }
    if path.symlink_metadata().is_ok() {
        left.push(path);
        return false;
    }
    true
}

/// Startup recovery: repair finished outputs, requeue the rest, clean dead temps.
///
/// Call once at startup, before any worker runs. A job left in `encoding` or
/// `tagging` whose output carries the exact provenance value its row recorded
/// before the encode ends as restored, with the verdict and settings from
/// its row. At most one job repairs per resolved output path. A refused
/// repair write stops recovery at once: the job stays in its state with its
/// recorded values and its output file, and the next start tries again. Every
/// other active job returns to `queued` through
/// [`Store::recover_interrupted_jobs`]. Recovery removes the recorded
/// temporary file of repaired and requeued jobs alike, but only when the
/// path passes the form check of [`recorded_temp_is_ours`]. A path that
/// fails the check stays and lands in `left_temporaries`. The sweep runs
/// immediately after each repair, and once at the start over the rows that
/// are not active, so a refusal or a crash between the requeue and the
/// sweep cannot strand a repaired or requeued temporary. The
/// refused job itself is never swept before its retry.
pub fn recover_and_clean(store: &Store) -> Result<RecoveryReport, PipelineError> {
    let all_jobs = store.jobs()?;
    let active: Vec<crate::store::Job> = all_jobs
        .iter()
        .filter(|job| {
            matches!(
                job.state,
                JobState::Restoring | JobState::Encoding | JobState::Tagging
            )
        })
        .cloned()
        .collect();

    // Delete the resume file of every job whose row is gone or terminal (ticket 71
    // scope 7). The sweep runs here, ahead of every repair write, so a
    // refused repair cannot strand an orphan resume file. A file of a queued or
    // active row stays, because the requeued job resumes from it.
    let known: HashSet<JobId> = all_jobs
        .iter()
        .filter(|job| {
            matches!(
                job.state,
                JobState::Queued | JobState::Restoring | JobState::Encoding | JobState::Tagging
            )
        })
        .map(|job| job.id)
        .collect();
    sweep_resume_files(store, &known);

    let mut removed_temporaries: Vec<PathBuf> = Vec::new();
    let mut left_temporaries: Vec<PathBuf> = Vec::new();
    let mut swept: HashSet<JobId> = HashSet::new();
    for job in &all_jobs {
        if !matches!(
            job.state,
            JobState::Restoring | JobState::Encoding | JobState::Tagging
        ) {
            let gone = sweep_recorded_temp(job, &mut removed_temporaries, &mut left_temporaries);
            if gone {
                store.set_job_temp_path(job.id, None)?;
            }
            swept.insert(job.id);
        }
    }

    let mut repaired_ids: HashSet<JobId> = HashSet::new();
    let mut repaired_outputs: HashSet<PathBuf> = HashSet::new();
    for job in &active {
        if !matches!(job.state, JobState::Encoding | JobState::Tagging) {
            continue;
        }
        let Some(output_text) = job.output_path.as_deref() else {
            continue;
        };
        let output = PathBuf::from(output_text);
        if !output.is_file() {
            continue;
        }
        // One output repairs at most one job. A second active row for the
        // same resolved path goes back to the queue instead.
        let resolved = fs::canonicalize(&output).unwrap_or_else(|_| output.clone());
        if repaired_outputs.contains(&resolved) {
            continue;
        }
        let Some(recorded) = job.provenance.as_deref() else {
            continue;
        };
        if last_provenance_value(&output).as_deref() != Some(recorded) {
            continue;
        }
        // The recorded hash is the input this job decoded. Recovery never
        // reads the input again, so a changed or vanished input cannot
        // enter the row. A job with no recorded hash cannot repair.
        let Some(recorded_hash) = job.input_sha256.as_deref() else {
            continue;
        };
        let row = HistoryRow {
            input_path: job.input_path.clone(),
            input_sha256: Some(recorded_hash.to_string()),
            output_path: Some(output_text.to_string()),
            verdict: job.verdict,
            settings: job.settings.clone(),
            provenance: Some(recorded.to_string()),
            result: HistoryResult::Restored,
            recorded_at: now_unix(),
            restore_ran: Some(job.restore_enabled),
            device: job
                .restore_enabled
                .then(|| history_device_of_settings(job.settings.as_deref()))
                .flatten(),
            bitrate_kbps: job.bitrate_kbps,
        };
        // Sweep first, then settle in the finish transaction. A
        // later refusal must not strand this repaired temporary.
        // A refused finish writes nothing: the job keeps its state and its
        // recorded values, and its output file stays for the next start.
        // Its recorded path names a swept temporary at worst.
        let gone = sweep_recorded_temp(job, &mut removed_temporaries, &mut left_temporaries);
        store
            .finish_job(
                job.id,
                Some(&row),
                JobState::Done,
                None,
                if gone { None } else { job.temp_path.as_deref() },
                None,
                &JobNotes::default(),
            )
            .map_err(PipelineError::Store)?;
        // The repair ends the job as done outside the job runner, so it removes
        // the resume file itself. The sweep above already ran and keeps
        // files of rows that were active at the read.
        let _ = fs::remove_file(resume_file_for(store, job.id));
        repaired_outputs.insert(resolved);
        repaired_ids.insert(job.id);
        swept.insert(job.id);
    }
    let repaired = repaired_ids.len();

    let requeued = store.recover_interrupted_jobs()?;

    for job in &active {
        if swept.contains(&job.id) {
            continue;
        }
        let gone = sweep_recorded_temp(job, &mut removed_temporaries, &mut left_temporaries);
        if gone {
            store.set_job_temp_path(job.id, None)?;
        }
    }
    removed_temporaries.sort();
    removed_temporaries.dedup();
    left_temporaries.sort();
    left_temporaries.dedup();

    /// Delete resume files whose job ID has no row in `known` (ticket 71 scope 7).
    /// Every failure stays silent, because the sweep must never stop recovery.
    fn sweep_resume_files(store: &Store, known: &HashSet<JobId>) {
        let resume_dir = resume_dir_for(store);
        if !resume_dir.is_dir() {
            return;
        }
        let Ok(entries) = fs::read_dir(&resume_dir) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(id_text) = name
                .strip_prefix("job-")
                .and_then(|rest| rest.strip_suffix(".bin"))
            else {
                continue;
            };
            if let Ok(job_id) = id_text.parse::<JobId>() {
                if !known.contains(&job_id) {
                    let _ = fs::remove_file(entry.path());
                }
            }
        }
    }

    Ok(RecoveryReport {
        requeued,
        repaired,
        removed_temporaries,
        left_temporaries,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    struct UnusedOpener;

    impl BackendOpener for UnusedOpener {
        fn gpu_available(&self) -> bool {
            false
        }
        fn open(&self, _device: Device) -> Result<Box<dyn RestoreBackend>, InferenceError> {
            Err(InferenceError::Model(
                "the test encodes with restore off".to_string(),
            ))
        }
    }

    #[test]
    fn a_panic_inside_the_mp3_or_vorbis_writer_leaves_no_output_and_recovery_removes_the_temp() {
        use std::sync::atomic::AtomicU64;
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "melomae-writer-panic-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).expect("create the test folder");
        let input_dir = dir.join("in");
        let input = input_dir.join("song.wav");
        let audio = crate::decode::AudioBuffer::new(
            44_100,
            vec![vec![0.05f32; 4_410], vec![0.05f32; 4_410]],
        );
        crate::encode::encode(&audio, &input, OutputFormat::Wav, None, None)
            .expect("write the test input");
        for format in [OutputFormat::Mp3, OutputFormat::Vorbis] {
            let extension = format.extension();
            let output_root = dir.join(format!("out-{extension}"));
            let store = Store::open(dir.join(format!("{extension}.db"))).expect("open the store");
            let config = PipelineConfig {
                output_root: output_root.clone(),
                format,
                bitrate: Some(Bitrate::Kbps320),
                device: Device::Cpu,
                chunk_seconds: None,
            };
            let item = PipelineItem {
                input_root: input_dir.clone(),
                input_path: input.clone(),
                verdict: None,
                restore_enabled: false,
            };
            crate::encode::panic_next_writer_for_test(format);
            let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run_batch(
                    &store,
                    &config,
                    &[item],
                    &UnusedOpener,
                    &BatchHandle::new(),
                    &mut |_| {},
                )
            }));
            assert!(crashed.is_err(), "{extension}: the writer panic unwinds");
            let output = output_root.join(format!("song.{extension}"));
            assert!(
                !output.exists(),
                "{extension}: no output file under the final name"
            );
            let jobs = store.jobs().expect("read the job row");
            assert_eq!(jobs.len(), 1);
            let job = &jobs[0];
            let temp_path = PathBuf::from(
                job.temp_path
                    .as_deref()
                    .expect("the temporary path was recorded before the encode"),
            );
            assert!(
                temp_path.exists(),
                "{extension}: the partial temporary file is present after the panic"
            );
            let recovery = recover_and_clean(&store).expect("recover after the writer panic");
            assert_eq!(recovery.requeued, 1, "{extension}: {recovery:?}");
            assert!(
                !temp_path.exists(),
                "{extension}: recovery removes the recorded temporary file"
            );
            assert!(
                !output.exists(),
                "{extension}: recovery never publishes the output"
            );
            assert_eq!(
                store.job(job.id).expect("read the recovered job").state,
                JobState::Queued,
                "{extension}: the job is ready to resume"
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ticket76_an_old_opus_job_with_no_stored_bitrate_resolves_to_256() {
        assert_eq!(
            resolve_job_bitrate(OutputFormat::Opus, None),
            Ok(Some(Bitrate::Kbps256))
        );
        assert_eq!(
            resolve_job_bitrate(OutputFormat::Mp3, None),
            Ok(Some(Bitrate::Kbps320))
        );
        assert_eq!(
            resolve_job_bitrate(OutputFormat::Vorbis, None),
            Ok(Some(Bitrate::Kbps320))
        );
        assert_eq!(resolve_job_bitrate(OutputFormat::Flac, None), Ok(None));
        assert_eq!(
            resolve_job_bitrate(OutputFormat::Vorbis, Some(500)),
            Ok(Some(Bitrate::Kbps500))
        );
        let refused = resolve_job_bitrate(OutputFormat::Mp3, Some(500))
            .expect_err("500 kb/s is refused for MP3");
        assert!(
            refused.contains("500 kb/s") && refused.contains("MP3"),
            "{refused}"
        );
        let unknown = resolve_job_bitrate(OutputFormat::Opus, Some(999))
            .expect_err("999 kb/s is not a choice");
        assert!(unknown.contains("999"), "{unknown}");
    }

    #[test]
    fn pipeline_eta_is_none_before_a_measurement_and_scales_after_it() {
        let start = Instant::now();
        let later = start + Duration::from_secs(10);
        assert_eq!(eta_for(start, 0, 4, later), None);
        assert_eq!(eta_for(start, 2, 0, later), None);
        assert_eq!(eta_for(start, 4, 4, later), Some(Duration::ZERO));
        assert_eq!(
            eta_for(start, 1, 4, later),
            Some(Duration::from_secs(30)),
            "one chunk done of four leaves three times the elapsed time"
        );
        assert_eq!(
            eta_for(start, 3, 4, later),
            Some(Duration::from_secs(10) / 3),
            "three chunks done of four leaves a third of the elapsed time"
        );
    }

    #[test]
    fn pipeline_key_inside_compares_components_not_text() {
        // A canonical drive root is one component. A text prefix test with
        // a separator would miss the inside case.
        let inside = |child: &[&str], parent: &[&str]| {
            let child: Vec<String> = child.iter().map(|part| part.to_string()).collect();
            let parent: Vec<String> = parent.iter().map(|part| part.to_string()).collect();
            components_are_inside(&child, &parent)
        };
        assert!(inside(&["d:", "out"], &["d:"]));
        assert!(inside(&["/", "out"], &["/"]));
        assert!(inside(&["d:", "a", "b"], &["d:", "a"]));
        assert!(!inside(&["d:", "a"], &["d:", "a"]));
        assert!(!inside(&["d:", "ab"], &["d:", "a"]));
        assert!(!inside(&["d:", "out"], &["c:"]));
        // A backslash is a legal name character on Linux. It is one
        // component there, never a separator.
        assert!(!inside(&["/", "a\\b"], &["/", "a"]));
        assert!(inside(&["/", "a\\b"], &["/"]));
    }

    #[test]
    fn pipeline_eta_covers_every_channel_from_the_first_measurement() {
        let mut tracker = EtaTracker::new(2);
        let start = Instant::now();
        let at = |secs: u64| start + Duration::from_secs(secs);
        assert_eq!(
            tracker.on_progress(
                RestoreProgress {
                    chunk: 0,
                    chunks: 2,
                    channel: 0,
                },
                start,
            ),
            None
        );
        assert_eq!(
            tracker.on_progress(
                RestoreProgress {
                    chunk: 1,
                    chunks: 2,
                    channel: 0,
                },
                at(4),
            ),
            Some(Duration::from_secs(12)),
            "one of four chunks done leaves three times the elapsed time"
        );
        assert_eq!(
            tracker.on_progress(
                RestoreProgress {
                    chunk: 0,
                    chunks: 2,
                    channel: 1,
                },
                at(8),
            ),
            Some(Duration::from_secs(8)),
            "two of four chunks done leaves the elapsed time once"
        );
    }

    #[test]
    fn pipeline_eta_after_a_resume_counts_only_the_chunks_this_run_computed() {
        // A resumed run first sends a replay report at channel 1 chunk 0 with
        // three chunks per channel. It sets the baseline without starting the
        // clock. The live report for the same chunk starts the clock, and only
        // the chunks this run computes count as measured work.
        let mut tracker = EtaTracker::new(2);
        tracker.expect_replay = true;
        let start = Instant::now();
        let at = |secs: u64| start + Duration::from_secs(secs);
        let report = |chunk: usize| RestoreProgress {
            chunk,
            chunks: 3,
            channel: 1,
        };
        assert_eq!(
            tracker.on_progress(report(0), start),
            None,
            "the replay report starts no clock and no measurement"
        );
        assert_eq!(
            tracker.on_progress(report(0), start),
            None,
            "the first live report has no computed chunk yet"
        );
        assert_eq!(
            tracker.on_progress(report(1), at(10)),
            Some(Duration::from_secs(20)),
            "one chunk computed in ten seconds leaves two chunks at twenty seconds"
        );
    }

    #[test]
    fn pipeline_eta_after_a_full_first_channel_replay_counts_only_computed_chunks() {
        // The real engine sequence when channel 0 replayed in full and
        // channel 1 stored chunk 0 (inference/mod.rs: one end report at the
        // last chunk of a full channel, then a replay report and its live
        // twin at the first unstored chunk). Five chunks per channel, ten
        // seconds per computed chunk.
        let mut tracker = EtaTracker::new(2);
        tracker.expect_replay = true;
        let start = Instant::now();
        let at = |secs: u64| start + Duration::from_secs(secs);
        let report = |channel: usize, chunk: usize| RestoreProgress {
            chunk,
            chunks: 5,
            channel,
        };
        assert_eq!(tracker.on_progress(report(0, 4), start), None);
        assert_eq!(tracker.on_progress(report(1, 1), start), None);
        assert_eq!(
            tracker.on_progress(report(1, 1), start),
            None,
            "the live twin starts the clock with no computed chunk yet"
        );
        assert_eq!(
            tracker.on_progress(report(1, 2), at(10)),
            Some(Duration::from_secs(30)),
            "three chunks left at ten seconds each"
        );
        assert_eq!(
            tracker.on_progress(report(1, 3), at(20)),
            Some(Duration::from_secs(20))
        );
        assert_eq!(
            tracker.on_progress(report(1, 4), at(30)),
            Some(Duration::from_secs(10))
        );
    }

    #[test]
    fn pipeline_eta_after_a_full_first_channel_and_an_unstored_second_counts_only_computed_chunks()
    {
        // The real engine sequence when channel 0 replayed in full and
        // channel 1 stored nothing: the channel 0 end report, then live
        // reports from channel 1 chunk 0. Five chunks per channel, ten
        // seconds per computed chunk.
        let mut tracker = EtaTracker::new(2);
        tracker.expect_replay = true;
        let start = Instant::now();
        let at = |secs: u64| start + Duration::from_secs(secs);
        let report = |channel: usize, chunk: usize| RestoreProgress {
            chunk,
            chunks: 5,
            channel,
        };
        assert_eq!(tracker.on_progress(report(0, 4), start), None);
        assert_eq!(
            tracker.on_progress(report(1, 0), start),
            None,
            "the first live report of channel 1 starts the clock"
        );
        assert_eq!(
            tracker.on_progress(report(1, 1), at(10)),
            Some(Duration::from_secs(40))
        );
        assert_eq!(
            tracker.on_progress(report(1, 2), at(20)),
            Some(Duration::from_secs(30))
        );
        assert_eq!(
            tracker.on_progress(report(1, 3), at(30)),
            Some(Duration::from_secs(20))
        );
        assert_eq!(
            tracker.on_progress(report(1, 4), at(40)),
            Some(Duration::from_secs(10))
        );
    }

    #[test]
    fn pipeline_cancel_all_recovers_from_a_poisoned_lock() {
        let handle = BatchHandle::new();
        let flag = handle.register_job(7);
        let poisoned = handle.clone();
        let thread = std::thread::spawn(move || {
            let _guard = poisoned
                .job_cancels
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            panic!("poison the cancel lock");
        });
        assert!(thread.join().is_err());
        handle.cancel_all();
        assert!(
            flag.load(std::sync::atomic::Ordering::Relaxed),
            "cancel_all must set the job flags even with a poisoned lock"
        );
        assert!(handle.cancelled(7), "the job reads as cancelled");
        assert!(
            handle.cancel_job(7),
            "cancel_job also recovers from the poison"
        );
    }

    #[test]
    fn pipeline_cancel_job_refuses_an_unregistered_job() {
        let handle = BatchHandle::new();
        assert!(!handle.cancel_job(7), "no registration, no cancel");
        assert!(
            handle.job_flag(7).is_none(),
            "a refused cancel leaves no entry"
        );
        let flag = handle.register_job(7);
        assert!(handle.cancel_job(7), "a registered job cancels");
        assert!(
            flag.load(std::sync::atomic::Ordering::Relaxed),
            "the registered flag is set"
        );
    }

    #[test]
    fn pipeline_eta_tracker_resets_on_a_fallback() {
        let mut tracker = EtaTracker::new(1);
        let start = Instant::now();
        let first = tracker.on_progress(
            RestoreProgress {
                chunk: 0,
                chunks: 2,
                channel: 0,
            },
            start,
        );
        assert_eq!(first, None);
        let second = tracker.on_progress(
            RestoreProgress {
                chunk: 1,
                chunks: 2,
                channel: 0,
            },
            start + Duration::from_secs(4),
        );
        assert_eq!(second, Some(Duration::from_secs(4)));
        tracker.reset();
        let restarted = tracker.on_progress(
            RestoreProgress {
                chunk: 0,
                chunks: 2,
                channel: 0,
            },
            start + Duration::from_secs(9),
        );
        assert_eq!(restarted, None, "the clock starts again after a fallback");
    }

    /// A backend that completes at once, for the snapshot tests.
    struct OkBackend;

    impl RestoreBackend for OkBackend {
        fn restore(
            &self,
            channels: &[Vec<f32>],
            _settings: &RestoreSettings,
            _progress: &mut dyn FnMut(RestoreProgress),
            _cancel: &AtomicBool,
        ) -> Result<RestoreOutcome, InferenceError> {
            Ok(RestoreOutcome::Complete(channels.to_vec()))
        }
    }

    /// An opener with a scripted free-VRAM sequence.
    struct VramFake {
        vram: Mutex<std::collections::VecDeque<Option<u64>>>,
        reads: Mutex<usize>,
        opens: Mutex<Vec<Device>>,
        gpu_open_error: Mutex<Option<InferenceError>>,
    }

    impl VramFake {
        fn new(values: Vec<Option<u64>>) -> Self {
            Self {
                vram: Mutex::new(values.into()),
                reads: Mutex::new(0),
                opens: Mutex::new(Vec::new()),
                gpu_open_error: Mutex::new(None),
            }
        }

        fn read_count(&self) -> usize {
            *self.reads.lock().expect("the read count")
        }
    }

    impl BackendOpener for VramFake {
        fn gpu_available(&self) -> bool {
            true
        }

        fn open(&self, device: Device) -> Result<Box<dyn RestoreBackend>, InferenceError> {
            self.opens.lock().expect("the open list").push(device);
            if device == Device::Gpu {
                if let Some(error) = self.gpu_open_error.lock().expect("the open error").clone() {
                    return Err(error);
                }
            }
            Ok(Box::new(OkBackend))
        }

        fn gpu_vram_bytes(&self) -> Option<u64> {
            *self.reads.lock().expect("the read count") += 1;
            self.vram
                .lock()
                .expect("the vram script")
                .pop_front()
                .unwrap_or(None)
        }
    }

    #[test]
    fn gpu_vram_snapshot_stays_with_the_cached_session() {
        let fake = VramFake::new(vec![Some(100), Some(50)]);
        let cached = CachedOpener::new(&fake);

        cached.open(Device::Gpu).expect("open the session");
        assert_eq!(cached.gpu_vram_bytes(), Some(100));
        cached.open(Device::Gpu).expect("reuse the session");
        assert_eq!(
            cached.gpu_vram_bytes(),
            Some(100),
            "the second file reads the snapshot, not the live value"
        );
        assert_eq!(fake.read_count(), 1, "memory is read once, before the open");
        assert_eq!(
            *fake.opens.lock().expect("the open list"),
            vec![Device::Gpu]
        );
    }

    #[test]
    fn gpu_vram_is_read_again_for_a_new_session() {
        let fake = VramFake::new(vec![Some(100), Some(60)]);
        let cached = CachedOpener::new(&fake);

        cached.open(Device::Gpu).expect("open the first session");
        assert_eq!(cached.gpu_vram_bytes(), Some(100));
        cached.evict(Device::Gpu);
        cached.open(Device::Gpu).expect("open the new session");
        assert_eq!(cached.gpu_vram_bytes(), Some(60));
        assert_eq!(fake.read_count(), 2);
    }

    #[test]
    fn a_cpu_eviction_keeps_the_gpu_snapshot() {
        let fake = VramFake::new(vec![Some(100)]);
        let cached = CachedOpener::new(&fake);

        cached.open(Device::Gpu).expect("open the session");
        cached.evict(Device::Cpu);
        assert_eq!(cached.gpu_vram_bytes(), Some(100));
        assert_eq!(fake.read_count(), 1);
    }

    #[test]
    fn a_failed_gpu_open_leaves_no_snapshot() {
        let fake = VramFake::new(vec![Some(100), Some(70)]);
        *fake.gpu_open_error.lock().expect("the open error") =
            Some(InferenceError::ProviderStart("no provider".to_string()));
        let cached = CachedOpener::new(&fake);

        assert!(cached.open(Device::Gpu).is_err());
        assert_eq!(
            cached.gpu_vram_bytes(),
            Some(70),
            "with no session the value is read live again"
        );
        assert_eq!(fake.read_count(), 2);
    }

    #[test]
    fn finish_skipped_and_failed_stand_down_on_a_claimed_cancel() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let db_path = std::env::temp_dir().join(format!(
            "melomae-fix5-probe-{}-{nanos}.db",
            std::process::id()
        ));
        let store = Store::open(&db_path).expect("open probe store");
        let ids = store
            .insert_jobs(&[
                (
                    "C:\\music\\a.wav".to_string(),
                    true,
                    Some("C:\\out\\a.flac".to_string()),
                    None,
                ),
                (
                    "C:\\music\\b.wav".to_string(),
                    true,
                    Some("C:\\out\\b.flac".to_string()),
                    None,
                ),
            ])
            .expect("insert probe jobs");
        let base = JobOutcome {
            job_id: ids[0],
            input_path: PathBuf::from("C:\\music\\a.wav"),
            output_path: Some(PathBuf::from("C:\\out\\a.flac")),
            result: JobResult::Failed,
            error: None,
            skip_reason: None,
            unsupported_fields: Vec::new(),
            clamped: 0,
            device: None,
            fallback_reason: None,
            tag_warning: None,
        };
        let mut event_count = 0usize;
        let mut events = |_: PipelineEvent| {
            event_count += 1;
        };
        assert!(
            store.finish_cancelled_if_queued(ids[0]).expect("claim one"),
            "the claim writes the cancelled ending"
        );
        let spec1 = JobSpec {
            job_id: ids[0],
            input_path: PathBuf::from("C:\\music\\a.wav"),
            output_path: Some(PathBuf::from("C:\\out\\a.flac")),
            verdict: None,
            restore_enabled: true,
            bitrate_kbps: None,
        };
        let skipped = finish_skipped(
            &store,
            &spec1,
            "abc123".to_string(),
            "exists already".to_string(),
            false,
            &mut events,
            &base,
        );
        let skipped_ok = matches!(
            &skipped,
            Ok(outcome) if outcome.result == JobResult::Cancelled
        );
        assert!(
            store.finish_cancelled_if_queued(ids[1]).expect("claim two"),
            "the claim writes the cancelled ending"
        );
        let spec2 = JobSpec {
            job_id: ids[1],
            input_path: PathBuf::from("C:\\music\\b.wav"),
            output_path: Some(PathBuf::from("C:\\out\\b.flac")),
            verdict: None,
            restore_enabled: true,
            bitrate_kbps: None,
        };
        let failed = finish_failed(
            &store,
            &spec2,
            Some("abc123".to_string()),
            None,
            "decode broke".to_string(),
            false,
            &mut events,
            &base,
        );
        let failed_ok = matches!(
            &failed,
            Ok(outcome) if outcome.result == JobResult::Cancelled
        );
        let _ = std::fs::remove_file(&db_path);
        let skipped_text = match &skipped {
            Ok(outcome) => format!("Ok({:?})", outcome.result),
            Err(_) => "Err(stop)".to_string(),
        };
        let failed_text = match &failed {
            Ok(outcome) => format!("Ok({:?})", outcome.result),
            Err(_) => "Err(stop)".to_string(),
        };
        assert!(
            skipped_ok && failed_ok,
            "both endings stand down on a claimed cancel: skipped={skipped_text} failed={failed_text}"
        );
        assert_eq!(event_count, 0, "a stood-down ending emits no second event");
    }

    #[test]
    fn finish_skipped_stores_its_reason_and_a_claimed_cancel_stores_none() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let db_path = std::env::temp_dir().join(format!(
            "melomae-sk-probe-{}-{nanos}.db",
            std::process::id()
        ));
        let store = Store::open(&db_path).expect("open probe store");
        let ids = store
            .insert_jobs(&[
                (
                    "C:\\music\\a.wav".to_string(),
                    true,
                    Some("C:\\out\\a.flac".to_string()),
                    None,
                ),
                (
                    "C:\\music\\b.wav".to_string(),
                    true,
                    Some("C:\\out\\b.flac".to_string()),
                    None,
                ),
            ])
            .expect("insert probe jobs");
        let spec = |job_id: JobId, input: &str, output: &str| JobSpec {
            job_id,
            input_path: PathBuf::from(input),
            output_path: Some(PathBuf::from(output)),
            verdict: None,
            restore_enabled: true,
            bitrate_kbps: None,
        };
        let base = |job_id: JobId, input: &str, output: &str| JobOutcome {
            job_id,
            input_path: PathBuf::from(input),
            output_path: Some(PathBuf::from(output)),
            result: JobResult::Failed,
            error: None,
            skip_reason: None,
            unsupported_fields: Vec::new(),
            clamped: 0,
            device: None,
            fallback_reason: None,
            tag_warning: None,
        };
        let mut events = |_: PipelineEvent| {};

        let skipped = match finish_skipped(
            &store,
            &spec(ids[0], "C:\\music\\a.wav", "C:\\out\\a.flac"),
            "abc123".to_string(),
            "exists already".to_string(),
            false,
            &mut events,
            &base(ids[0], "C:\\music\\a.wav", "C:\\out\\a.flac"),
        ) {
            Ok(outcome) => outcome,
            Err(_) => panic!("skip ending stands down"),
        };
        assert_eq!(skipped.result, JobResult::Skipped);
        let stored = store.job(ids[0]).expect("read the skipped job");
        assert_eq!(stored.state, JobState::Done);
        assert_eq!(
            stored.skip_reason.as_deref(),
            Some("exists already"),
            "the ending write stores the skip reason on the job row"
        );

        assert!(
            store.finish_cancelled_if_queued(ids[1]).expect("claim two"),
            "the claim writes the cancelled ending"
        );
        let stood_down = match finish_skipped(
            &store,
            &spec(ids[1], "C:\\music\\b.wav", "C:\\out\\b.flac"),
            "abc123".to_string(),
            "exists already".to_string(),
            false,
            &mut events,
            &base(ids[1], "C:\\music\\b.wav", "C:\\out\\b.flac"),
        ) {
            Ok(outcome) => outcome,
            Err(_) => panic!("stood-down ending stands down"),
        };
        assert_eq!(stood_down.result, JobResult::Cancelled);
        let claimed = store.job(ids[1]).expect("read the cancelled job");
        assert_eq!(claimed.state, JobState::Cancelled);
        assert_eq!(
            claimed.skip_reason, None,
            "a claimed cancel stores no skip reason"
        );
        let _ = std::fs::remove_file(&db_path);
    }
}
