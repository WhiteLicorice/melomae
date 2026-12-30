//! The UI bridge logic (ticket 18): typed views, errors, settings, and workers.
//!
//! This module holds no Tauri type. `lib.rs` wires these functions to Tauri
//! commands and Channels. Tests at the bottom of this file call this logic
//! without a Tauri runtime.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use melomae_core::cuda_download::{
    agreements as cuda_agreements, consent_from_store, default_plan, ensure_cuda_libraries,
    record_consent, CudaConsent, CudaDownloadError, CudaProbe, DownloadProgress, EnsureOutcome,
    NvidiaSmiProbe, ProgressStage, UseCpuReason,
};
use melomae_core::decode::hash_file;
use melomae_core::encode::OutputFormat;
use melomae_core::inference::{BackendOpener, Device, OnnxOpener};
use melomae_core::pipeline::{
    plan_batch, recover_and_clean, retry_failed_job, run_batch, run_pending_jobs, validate_roots,
    BatchHandle, BatchReport, JobResult, PipelineConfig, PipelineError, PipelineEvent,
    PipelineItem, Stage,
};
use melomae_core::store::{Job, JobState, Store, StoreError, TriageItem, Verdict};
use melomae_core::triage::{scan_roots, ScanProgress, ScanReport, TriageError};
use serde::{Deserialize, Serialize};

/// The machine code of one command error. The page switches on this value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// A batch already runs. One batch at a time runs in this process.
    BatchAlreadyRunning,
    /// A scan already runs.
    ScanAlreadyRunning,
    /// A CUDA download already runs.
    CudaAlreadyRunning,
    /// The CUDA download has no stored acceptance.
    CudaConsentRequired,
    /// The CUDA download failed for a download reason.
    CudaFailed,
    /// A path text is empty, holds a NUL byte, or names no existing file.
    InvalidPath,
    /// A settings key is unknown, or a value has the wrong type or word.
    InvalidSettings,
    /// The output folder is missing or is not a folder.
    OutputFolderInvalid,
    /// Melomae cannot write a probe file in the output folder.
    OutputFolderUnusable,
    /// No job has the requested ID, or that job is not running.
    JobNotFound,
    /// The job is not in a state a retry can run from.
    JobNotRetryable,
    /// The batch plan breaks a folder rule from the core.
    PlanInvalid,
    /// A store call failed. The raw text is in the detail field only.
    StoreError,
    /// The core stopped a finished batch because one store write failed.
    BatchStoreFailed,
    /// The scan failed before it could finish.
    ScanFailed,
    /// The Apollo model file is missing.
    ModelMissing,
    /// The ONNX Runtime library is missing.
    RuntimeMissing,
    /// A worker thread panicked. The next start recovers first.
    WorkerFailed,
    /// The user cancelled this operation. Events carry this code only.
    Cancelled,
    /// An unexpected failure with no narrower code.
    Internal,
}

fn message_for(code: ErrorCode) -> &'static str {
    match code {
        ErrorCode::BatchAlreadyRunning => {
            "A batch is already running. Wait for it to finish or cancel it first."
        }
        ErrorCode::ScanAlreadyRunning => {
            "A scan is already running. Wait for it to finish or cancel it first."
        }
        ErrorCode::CudaAlreadyRunning => {
            "The CUDA setup is already running. Wait for it to finish or cancel it first."
        }
        ErrorCode::CudaConsentRequired => {
            "Melomae needs your answer on the NVIDIA terms first. Open the setup screen to accept or decline."
        }
        ErrorCode::CudaFailed => {
            "The CUDA setup did not finish. Check your connection and try again."
        }
        ErrorCode::InvalidPath => {
            "Melomae cannot use that path. Choose a file or folder on this computer again."
        }
        ErrorCode::InvalidSettings => {
            "That setting value is not valid. Choose another value and try again."
        }
        ErrorCode::OutputFolderInvalid => {
            "That output folder is not usable. Pick a different folder."
        }
        ErrorCode::OutputFolderUnusable => {
            "Melomae cannot write to that output folder. Pick a folder Melomae can write to."
        }
        ErrorCode::JobNotFound => {
            "Melomae cannot find that job. Refresh the queue and try again."
        }
        ErrorCode::JobNotRetryable => {
            "That job cannot run again. Start a new batch for the file."
        }
        ErrorCode::PlanInvalid => {
            "Melomae cannot plan that batch. Fix the folders and try again."
        }
        ErrorCode::StoreError => {
            "Melomae could not save to its database. Close other copies of Melomae and try again."
        }
        ErrorCode::BatchStoreFailed => {
            "Melomae could not save one batch result, so the batch stopped. Start the batch again to repair the rest."
        }
        ErrorCode::ScanFailed => {
            "The scan did not finish. Check the folders and try again."
        }
        ErrorCode::ModelMissing => {
            "The Apollo model file is missing. Reinstall Melomae to restore it."
        }
        ErrorCode::RuntimeMissing => {
            "The ONNX Runtime file is missing. Reinstall Melomae to restore it."
        }
        ErrorCode::WorkerFailed => {
            "Part of Melomae stopped unexpectedly. Start the batch again."
        }
        ErrorCode::Cancelled => "The operation was cancelled.",
        ErrorCode::Internal => "Something went wrong in Melomae. Try again.",
    }
}

/// The one error type of every command. The message is for the user. The
/// detail holds the raw technical text and no screen shows it as the message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct CommandError {
    /// The machine code from [`ErrorCode`].
    pub code: ErrorCode,
    /// One or two short sentences for the user: what happened, then what to do.
    pub message: String,
    /// The raw technical text, for a details disclosure only.
    pub detail: String,
}

impl CommandError {
    /// An error with the plain message of its code and the given detail.
    pub fn new(code: ErrorCode, detail: impl Into<String>) -> Self {
        Self {
            code,
            message: message_for(code).to_string(),
            detail: detail.into(),
        }
    }

    /// A store failure. The raw store text goes only in the detail.
    pub fn from_store(error: StoreError) -> Self {
        match error {
            StoreError::JobNotFound(id) => {
                Self::new(ErrorCode::JobNotFound, format!("no job with id {id}"))
            }
            other => Self::new(ErrorCode::StoreError, other.to_string()),
        }
    }

    /// A pipeline failure with the same code split as the core error.
    pub fn from_pipeline(error: PipelineError) -> Self {
        match error {
            PipelineError::Plan(text) => Self::new(ErrorCode::PlanInvalid, text),
            PipelineError::Store(store_error) => Self::from_store(store_error),
            PipelineError::JobNotFound(id) => {
                Self::new(ErrorCode::JobNotFound, format!("no job with id {id}"))
            }
            PipelineError::JobNotRetryable { job_id, state } => Self::new(
                ErrorCode::JobNotRetryable,
                format!("job {job_id} is in state {state}"),
            ),
        }
    }
}

impl std::fmt::Display for CommandError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.message, self.detail)
    }
}

impl std::error::Error for CommandError {}


/// The saved settings as the page reads them. Numbers and words only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct SettingsView {
    /// The default output folder as text, or null before the first run sets one.
    pub output_folder: Option<String>,
    /// One of flac, wav, or opus. The default is flac.
    pub output_format: String,
    /// Whether a new batch restores by default. The default is true.
    pub restore_default: bool,
    /// One of auto, cpu, or gpu. The default is auto.
    pub device: String,
    /// Whether the compare player matches volume by default. The default is true.
    pub volume_matching: bool,
}

/// The result of one output folder check. A failed check is a command error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct OutputFolderView {
    /// The folder text the user picked.
    pub path: String,
    /// True when Melomae can write in the folder. A failed check returns an error.
    pub ok: bool,
}

/// One job row as the queue screen reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct JobView {
    /// The job row ID. A retry gets a new row and a new ID.
    pub id: i64,
    /// The input path text.
    pub input_path: String,
    /// The planned or written output path text, when the job has one.
    pub output_path: Option<String>,
    /// Whether this job restores.
    pub restore_enabled: bool,
    /// The job state word from the store, such as queued or restoring.
    pub state: String,
    /// The failure text of a failed job, when the store holds one.
    pub error: Option<String>,
    /// Seconds since the Unix epoch when the job row was created.
    pub created_at: i64,
    /// The triage verdict word from the stored row, when the job carries one.
    pub verdict: Option<String>,
    /// The chunk budget text the pipeline recorded, when it holds one.
    pub settings: Option<String>,
    /// The provenance value stamped into the output, when recorded.
    pub provenance: Option<String>,
}

/// One triage row as the restore screen reads it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct TriageView {
    /// The stored path text of the file.
    pub path: String,
    /// The file size in bytes.
    pub size_bytes: i64,
    /// The file modification time in nanoseconds since the Unix epoch.
    pub modified_at: i64,
    /// The container word, when the probe read one.
    pub container: Option<String>,
    /// The codec word, when the probe read one.
    pub codec: Option<String>,
    /// The bitrate in kilobits per second, when known.
    pub bitrate_kbps: Option<i64>,
    /// The sample rate in hertz, when known.
    pub sample_rate_hz: Option<i64>,
    /// The bit depth, when known.
    pub bit_depth: Option<i64>,
    /// The duration in seconds, when measured.
    pub duration_seconds: Option<f64>,
    /// The measured spectral cutoff in hertz, when measured.
    pub spectral_cutoff_hz: Option<f64>,
    /// The verdict word. The page maps it to a plain label (task 24).
    pub verdict: String,
    /// The unreadable reason, on an unreadable row only.
    pub reason: Option<String>,
    /// Seconds since the Unix epoch when the row was scanned.
    pub scanned_at: i64,
}

/// One history row as the history screen reads it (task 42).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct HistoryView {
    /// The input path text.
    pub input_path: String,
    /// The SHA-256 hex of the input, or null on a failed row with no readable hash.
    pub input_sha256: Option<String>,
    /// The output path text, when the job has one.
    pub output_path: Option<String>,
    /// The verdict word from the job, when it carries one.
    pub verdict: Option<String>,
    /// The settings text the pipeline recorded.
    pub settings: Option<String>,
    /// The provenance value of the output.
    pub provenance: Option<String>,
    /// One of restored, skipped, or failed.
    pub result: String,
    /// Seconds since the Unix epoch when the row was recorded.
    pub recorded_at: i64,
}

/// One newest-first page of history with the full row count.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct HistoryPageView {
    /// The rows of this page, newest first.
    pub rows: Vec<HistoryView>,
    /// The total number of history rows.
    pub total: i64,
}

/// One file the page sends to a batch. The page sends paths and the restore
/// choice only. The verdict comes from the stored triage row in the bridge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct BatchItemInput {
    /// The input folder this file mirrors from, as text.
    pub input_root: String,
    /// The input file path, as text.
    pub input_path: String,
    /// Whether this job restores.
    pub restore_enabled: bool,
}

/// One planned output of a batch preview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct PlannedView {
    /// The input path text.
    pub input_path: String,
    /// The mirrored output path text.
    pub output_path: String,
}

/// A batch plan with no job row written. Errors cover folder rules and items.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct BatchPreviewView {
    /// The planned outputs in item order. Empty when `errors` is not empty.
    pub planned: Vec<PlannedView>,
    /// Every folder or item error the preview found.
    pub errors: Vec<CommandError>,
}

/// The acknowledgement of a scan start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ScanAck {
    /// The attempt ID of this scan. It rises within one process.
    pub attempt_id: i64,
}

/// The acknowledgement of a batch start or resume.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct BatchAck {
    /// The attempt ID of this batch run. It rises within one process.
    pub attempt_id: i64,
}

/// The acknowledgement of a retry. The retry runs as a new job row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct RetryAck {
    /// The attempt ID of this retry run. It rises within one process.
    pub attempt_id: i64,
    /// The job row ID the user asked to retry.
    pub old_job_id: i64,
}

/// The acknowledgement of a CUDA download start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct CudaAck {
    /// The attempt ID of this download. It rises within one process.
    pub attempt_id: i64,
}

/// The configured device and whether a GPU provider can start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct DeviceView {
    /// One of auto, cpu, or gpu, from the settings.
    pub configured: String,
    /// True when the runtime in use reports a CUDA provider.
    pub gpu_available: bool,
}

/// The model file state: ready, missing, or wrong hash.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum ModelState {
    /// The file exists and its SHA-256 equals the pin.
    Ready,
    /// No file exists at the model path.
    Missing,
    /// A file exists but its SHA-256 differs from the pin.
    WrongHash,
}

/// The Apollo model file and its hash state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ModelView {
    /// The hash state of the model file.
    pub state: ModelState,
    /// The model path text, when resolved.
    pub path: Option<String>,
    /// The pinned SHA-256 hex from `models/apollo.onnx.sha256`.
    pub expected_sha256: String,
    /// The SHA-256 hex of the file, when it was hashed.
    pub actual_sha256: Option<String>,
}

/// One NVIDIA agreement the consent screen names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct CudaAgreementView {
    /// The downloaded component this agreement covers.
    pub component: String,
    /// The agreement name as the license file states it.
    pub agreement: String,
    /// A link to the agreement text.
    pub url: String,
}

/// The CUDA setup state: consent, agreements, and the installed library set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct CudaView {
    /// One of not_asked, accepted, or declined.
    pub consent: String,
    /// The agreement names and links of the pinned download.
    pub agreements: Vec<CudaAgreementView>,
    /// True when a finished library set sits in the cache.
    pub installed: bool,
    /// The library folder text, when a finished set is installed.
    pub lib_dir: Option<String>,
}

/// What startup recovery did. The page shows counts, never temp paths as actions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryView {
    /// Jobs moved from an active state back to queued.
    pub requeued: i64,
    /// Jobs whose finished output recovery repaired into a restored ending.
    pub repaired: i64,
    /// Temporary files of the dead run that recovery removed, as text.
    pub removed_temporaries: Vec<String>,
}

/// A running worker the page can reattach to after a reload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct RunningView {
    /// One of batch, scan, or cuda.
    pub kind: String,
    /// The attempt ID of the running work. It rises within one process.
    pub attempt_id: i64,
    /// The last sequence number the bridge sent for this attempt.
    pub last_seq: i64,
}

/// The full app state at the start. A reload reads this again and loses no
/// running batch. A changed `process_start_id` means a restarted core, so
/// the page resets its reducer state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct AppStateView {
    /// A random ID minted at process start. It fits a JavaScript number.
    pub process_start_id: i64,
    /// The last recovery result, or null before recovery runs.
    pub recovery: Option<RecoveryView>,
    /// True when a panic left active rows and recovery has not run since.
    pub recovery_pending: bool,
    /// Jobs in the queued state, in insertion order.
    pub pending_jobs: Vec<JobView>,
    /// The running worker, when one runs.
    pub running: Option<RunningView>,
    /// The saved settings with defaults filled in.
    pub settings: SettingsView,
    /// The configured device and the GPU provider state.
    pub device: DeviceView,
    /// The model file state.
    pub model: ModelView,
    /// The CUDA setup state.
    pub cuda: CudaView,
}
/// One pipeline progress report as the queue screen reads it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct PipelineEventView {
    /// The job row ID this report belongs to.
    pub job_id: i64,
    /// The stage word, such as restoring or encoding.
    pub stage: String,
    /// The zero-based chunk index, on restore reports only.
    pub chunk: Option<usize>,
    /// The chunk count of the channel, on restore reports only.
    pub chunks: Option<usize>,
    /// The zero-based channel index, on restore reports only.
    pub channel: Option<usize>,
    /// The measured ETA in seconds, when a measurement exists.
    pub eta_seconds: Option<f64>,
    /// A short message for the user, on stage changes and endings.
    pub message: Option<String>,
}

/// One ended job as the batch report reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct JobOutcomeView {
    /// The job row ID of this run. A retry has a new ID.
    pub job_id: i64,
    /// The input path text.
    pub input_path: String,
    /// The planned output path text, when the job has one.
    pub output_path: Option<String>,
    /// One of restored, skipped, failed, or cancelled.
    pub result: String,
    /// The failure text, on a failed job. This is detail text, not the message.
    pub error: Option<String>,
    /// Why the job skipped, when it skipped.
    pub skip_reason: Option<String>,
    /// Tag fields the output format could not hold.
    pub unsupported_fields: Vec<String>,
    /// Samples the integer format clamped.
    pub clamped: usize,
    /// The device word that ran the restore, after any fallback.
    pub device: Option<String>,
    /// The GPU failure text, when the restore fell back to the CPU.
    pub fallback_reason: Option<String>,
    /// A tag copy warning, when the source held one.
    pub tag_warning: Option<String>,
}

/// The endings of one batch. A store failure rides in its own field with
/// code `batch_store_failed`, so the page never loses that ending.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct BatchReportView {
    /// One outcome per ended job, in run order.
    pub outcomes: Vec<JobOutcomeView>,
    /// The store failure that stopped the batch, when the core stopped it.
    pub store_failure: Option<CommandError>,
}

/// One scan progress report. The core reports found counts, then done and total.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ScanProgressView {
    /// One of found or visiting.
    pub kind: String,
    /// The audio files found so far, on a found report.
    pub found: Option<usize>,
    /// The files visited so far, on a visiting report.
    pub done: Option<usize>,
    /// The files the walk found, on a visiting report.
    pub total: Option<usize>,
}

/// One path a scan could not open, with the reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ScanSkipView {
    /// The folder or root text that could not be opened.
    pub path: String,
    /// The reason from the operating system.
    pub reason: String,
    /// Whether the path was absent when the scan tried to open it.
    pub not_found: bool,
}

/// What one scan did, including every skip.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ScanReportView {
    /// The files read and triaged in this scan.
    pub scanned: usize,
    /// The files whose stored row was current, so they were not read.
    pub skipped: usize,
    /// The stored rows removed because their file no longer exists.
    pub removed: usize,
    /// Of scanned, the files that did not decode or could not be read.
    pub unreadable: usize,
    /// The paths the walk could not open, with the reason.
    pub skips: Vec<ScanSkipView>,
    /// Whether the caller cancelled the scan.
    pub cancelled: bool,
}

/// One download progress report for the CUDA setup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct DownloadProgressView {
    /// One of downloading, verifying, or extracting.
    pub stage: String,
    /// The one-based archive index in the plan.
    pub archive_index: usize,
    /// The number of archives in the plan.
    pub archive_count: usize,
    /// The bytes done in the current stage for this archive.
    pub bytes_done: u64,
    /// The total bytes of this archive.
    pub bytes_total: u64,
}

/// The ending of one CUDA setup run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct EnsureOutcomeView {
    /// One of ready or use_cpu.
    pub kind: String,
    /// The library folder text, on a ready outcome.
    pub lib_dir: Option<String>,
    /// Why the job runs on the CPU, on a use_cpu outcome.
    pub reason: Option<String>,
}

/// The payload of one progress envelope. The `kind` tag picks the variant.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, specta::Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum BridgeEventPayload {
    /// One pipeline progress report.
    BatchProgress {
        /// The typed pipeline event.
        event: PipelineEventView,
    },
    /// The batch report. It is the last event of a batch run.
    BatchFinished {
        /// The batch outcomes and any store failure.
        report: BatchReportView,
    },
    /// One scan progress report.
    ScanProgress {
        /// The found or visiting counts.
        progress: ScanProgressView,
    },
    /// The scan report with its skips. It is the last event of a scan.
    ScanFinished {
        /// The scan counts and skips.
        report: ScanReportView,
    },
    /// One download progress report.
    CudaProgress {
        /// The stage and byte counts.
        progress: DownloadProgressView,
    },
    /// The CUDA outcome. It is the last event of a download run.
    CudaFinished {
        /// Ready with a library folder, or use_cpu with a reason word.
        outcome: EnsureOutcomeView,
    },
    /// A failed run. The error carries a code, a user message, and a detail.
    Failed {
        /// The typed command error of the failed run.
        error: CommandError,
    },
}

/// The one envelope of every progress event.
///
/// Attempt IDs are numbers that rise within one process. The reducer needs
/// that order: it drops events of an older attempt and events whose
/// sequence number is not newer than the last applied one. A scan mints one
/// attempt per start. A batch run (start, resume, retry) mints one attempt
/// for all of its jobs, and a retry runs under a fresh attempt and a fresh
/// job row ID. A download mints one attempt per start. Sequence numbers
/// rise in emission order within one attempt and need not be contiguous.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct Envelope {
    /// The job row ID, or null for a scan or a download.
    pub job_id: Option<i64>,
    /// The attempt ID. Numbers rise within one process.
    pub attempt_id: i64,
    /// The sequence number within this attempt. It only rises.
    pub seq: i64,
    /// The stage word of this event, such as restoring or finished.
    pub stage: String,
    /// The typed payload of this event.
    pub payload: BridgeEventPayload,
}

/// Receives bridge events. Production wraps a Tauri Channel. Tests collect.
pub trait EventSink: Send + Sync {
    /// Send one envelope to the page. A closed sink drops the event.
    fn send(&self, event: Envelope);
}

/// A sink that collects events for tests.
#[derive(Debug, Default)]
pub struct CollectSink {
    events: Mutex<Vec<Envelope>>,
}

impl CollectSink {
    /// Every collected envelope in arrival order.
    pub fn events(&self) -> Vec<Envelope> {
        self.events
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

impl EventSink for CollectSink {
    fn send(&self, event: Envelope) {
        self.events
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(event);
    }
}

/// The event hub of one attempt. It owns the sequence numbers, the rate
/// bound, and the last event of each stage for attach replay.
///
/// Rate bound: progress events go out at most 10 per second per job (100
/// ms). Stage changes and terminal events always go out at once and flush
/// the held progress event first. The hub keeps only the last event of
/// each stage per job, so a slow page never builds a queue.
pub struct EventHub {
    attempt_id: i64,
    seq: AtomicI64,
    sinks: Mutex<Vec<Arc<dyn EventSink>>>,
    latest: Mutex<HashMap<(Option<i64>, String), Envelope>>,
    last_progress_at: Mutex<HashMap<i64, Instant>>,
    last_progress_stage: Mutex<HashMap<i64, String>>,
    held: Mutex<HashMap<i64, Envelope>>,
}

impl EventHub {
    /// A hub for one attempt with no sink yet.
    pub fn new(attempt_id: i64) -> Self {
        Self {
            attempt_id,
            seq: AtomicI64::new(0),
            sinks: Mutex::new(Vec::new()),
            latest: Mutex::new(HashMap::new()),
            last_progress_at: Mutex::new(HashMap::new()),
            last_progress_stage: Mutex::new(HashMap::new()),
            held: Mutex::new(HashMap::new()),
        }
    }

    /// The attempt ID of this hub.
    pub fn attempt_id(&self) -> i64 {
        self.attempt_id
    }

    /// The last sequence number sent for this attempt.
    pub fn last_seq(&self) -> i64 {
        self.seq.load(Ordering::SeqCst)
    }

    /// Register a sink and replay the latest event of each stage to it.
    pub fn add_sink(&self, sink: Arc<dyn EventSink>) {
        {
            let mut sinks = self.sinks.lock().unwrap_or_else(|p| p.into_inner());
            sinks.push(sink.clone());
        }
        let mut replay: Vec<Envelope> = self
            .latest
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .cloned()
            .collect();
        replay.sort_by_key(|event| event.seq);
        for event in replay {
            sink.send(event);
        }
    }

    /// Emit one event under the rate bound. Terminal events flush held
    /// progress first.
    pub fn emit(&self, job_id: Option<i64>, stage: &str, payload: BridgeEventPayload) {
        let is_progress = matches!(
            payload,
            BridgeEventPayload::BatchProgress { .. }
                | BridgeEventPayload::ScanProgress { .. }
                | BridgeEventPayload::CudaProgress { .. }
        );
        if !is_progress {
            self.flush_all();
            self.send_now(job_id, stage, payload);
            return;
        }
        let key = job_id.unwrap_or(0);
        let now = Instant::now();
        let throttled = {
            let last_at = self
                .last_progress_at
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            let last_stage = self
                .last_progress_stage
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            last_at.get(&key).is_some_and(|t| now.duration_since(*t) < Duration::from_millis(100))
                && last_stage.get(&key).map(|s| s.as_str()) == Some(stage)
        };
        if throttled {
            let held = Envelope {
                job_id,
                attempt_id: self.attempt_id,
                seq: 0,
                stage: stage.to_string(),
                payload,
            };
            self.held.lock().unwrap_or_else(|p| p.into_inner()).insert(key, held);
            return;
        }
        self.flush_held(key);
        self.send_now(job_id, stage, payload);
        self.last_progress_at
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(key, Instant::now());
        self.last_progress_stage
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(key, stage.to_string());
    }

    /// Send every held progress event, oldest stage first. Held events get
    /// fresh sequence numbers at send time, so order never breaks.
    pub fn flush_all(&self) {
        let keys: Vec<i64> = self
            .held
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .keys()
            .copied()
            .collect();
        for key in keys {
            self.flush_held(key);
        }
    }

    fn flush_held(&self, key: i64) {
        let held = self
            .held
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&key);
        if let Some(event) = held {
            self.send_now(event.job_id, &event.stage.clone(), event.payload);
        }
    }

    fn send_now(&self, job_id: Option<i64>, stage: &str, payload: BridgeEventPayload) {
        let seq = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        let event = Envelope {
            job_id,
            attempt_id: self.attempt_id,
            seq,
            stage: stage.to_string(),
            payload,
        };
        self.latest
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert((job_id, stage.to_string()), event.clone());
        let sinks = self.sinks.lock().unwrap_or_else(|p| p.into_inner()).clone();
        for sink in sinks {
            sink.send(event.clone());
        }
    }
}
enum RecoveryGateState {
    Pending,
    Running,
    Done(Result<RecoveryView, CommandError>),
}

struct RecoveryGateInner {
    state: Mutex<RecoveryGateState>,
    settled: Condvar,
}

/// Runs startup recovery once. Concurrent callers wait for the same result.
#[derive(Clone)]
pub struct RecoveryGate {
    inner: Arc<RecoveryGateInner>,
}

impl RecoveryGate {
    /// A gate that has not run recovery yet.
    pub fn new() -> Self {
        Self {
            inner: Arc::new(RecoveryGateInner {
                state: Mutex::new(RecoveryGateState::Pending),
                settled: Condvar::new(),
            }),
        }
    }

    /// Another handle to the same gate, for a worker thread.
    pub fn clone_gate(&self) -> Self {
        self.clone()
    }

    /// The finished result, when recovery has run. None while it has not.
    pub fn peek(&self) -> Option<Result<RecoveryView, CommandError>> {
        let state = self.inner.state.lock().unwrap_or_else(|p| p.into_inner());
        match &*state {
            RecoveryGateState::Done(result) => Some(result.clone()),
            _ => None,
        }
    }

    /// True when recovery has a finished result.
    pub fn is_done(&self) -> bool {
        self.peek().is_some()
    }

    /// Forget the finished result. The next `ensure` runs recovery again.
    pub fn invalidate(&self) {
        let mut state = self.inner.state.lock().unwrap_or_else(|p| p.into_inner());
        if matches!(*state, RecoveryGateState::Done(_)) {
            *state = RecoveryGateState::Pending;
        }
    }

    /// Run `run` once and share its result with every caller.
    pub fn ensure(
        &self,
        run: impl FnOnce() -> Result<RecoveryView, CommandError>,
    ) -> Result<RecoveryView, CommandError> {
        let mut run = Some(run);
        loop {
            let mut state = self.inner.state.lock().unwrap_or_else(|p| p.into_inner());
            match &*state {
                RecoveryGateState::Done(result) => return result.clone(),
                RecoveryGateState::Pending => {
                    *state = RecoveryGateState::Running;
                    drop(state);
                    let runner = run.take().expect("one caller runs recovery");
                    let result = runner();
                    {
                        let mut done = self.inner.state.lock().unwrap_or_else(|p| p.into_inner());
                        *done = RecoveryGateState::Done(result.clone());
                    }
                    self.inner.settled.notify_all();
                    return result;
                }
                RecoveryGateState::Running => {
                    state = self
                        .inner
                        .settled
                        .wait(state)
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                }
            }
        }
    }
}
impl Default for RecoveryGate {
    fn default() -> Self {
        Self::new()
    }
}

/// Parse one path text from the page. Empty text and NUL bytes fail for
/// that file. The bridge never lossy-converts a path into another path.
pub fn parse_bridge_path(text: &str) -> Result<PathBuf, CommandError> {
    if text.is_empty() {
        return Err(CommandError::new(
            ErrorCode::InvalidPath,
            "path text is empty",
        ));
    }
    if text.contains('\0') {
        return Err(CommandError::new(
            ErrorCode::InvalidPath,
            "path text contains a NUL byte",
        ));
    }
    Ok(PathBuf::from(text))
}

/// Check an output folder by writing one probe file and deleting it. The
/// check leaves no file in the folder. Task 41 reuses this one check.
pub fn check_output_folder(path: &Path) -> Result<OutputFolderView, CommandError> {
    if !path.is_dir() {
        return Err(CommandError::new(
            ErrorCode::OutputFolderInvalid,
            format!("not an existing folder: {}", path.display()),
        ));
    }
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let probe = path.join(format!(".melomae-write-check-{}-{stamp}", std::process::id()));
    let written = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .and_then(|mut file| {
            use std::io::Write;
            file.write_all(b"melomae")
        });
    if let Err(error) = written {
        return Err(CommandError::new(
            ErrorCode::OutputFolderUnusable,
            format!("cannot write in {}: {error}", path.display()),
        ));
    }
    if let Err(error) = fs::remove_file(&probe) {
        return Err(CommandError::new(
            ErrorCode::OutputFolderUnusable,
            format!(
                "cannot remove the probe file in {}: {error}",
                path.display()
            ),
        ));
    }
    Ok(OutputFolderView {
        path: display_path(path),
        ok: true,
    })
}

fn display_path(path: &Path) -> String {
    match path.to_str() {
        Some(text) => text.to_string(),
        None => path.to_string_lossy().into_owned(),
    }
}

/// The ONNX Runtime library file name beside the executable, as the CLI finds it.
pub fn runtime_library_name() -> &'static str {
    #[cfg(windows)]
    {
        "onnxruntime.dll"
    }
    #[cfg(not(windows))]
    {
        "libonnxruntime.so"
    }
}

/// The model path beside the executable. A debug build reads the
/// `MELOMAE_MODEL` override first. A release build ignores the variable.
pub fn resolve_model_path(exe_dir: &Path) -> PathBuf {
    #[cfg(debug_assertions)]
    if let Ok(value) = std::env::var("MELOMAE_MODEL") {
        if !value.is_empty() {
            return PathBuf::from(value);
        }
    }
    exe_dir.join("apollo.onnx")
}

/// The runtime path beside the executable. A debug build reads the
/// `MELOMAE_ONNXRUNTIME` override first. A release build ignores it.
pub fn resolve_runtime_path(exe_dir: &Path) -> PathBuf {
    #[cfg(debug_assertions)]
    if let Ok(value) = std::env::var("MELOMAE_ONNXRUNTIME") {
        if !value.is_empty() {
            return PathBuf::from(value);
        }
    }
    exe_dir.join(runtime_library_name())
}

/// Pick the runtime library for a new batch. A finished CUDA install in
/// `cuda_lib_dir` wins when it holds the runtime library. A running batch
/// never re-picks: it keeps the opener it started with.
pub fn pick_runtime_path(exe_runtime: &Path, cuda_lib_dir: Option<&Path>) -> PathBuf {
    if let Some(dir) = cuda_lib_dir {
        let candidate = dir.join(runtime_library_name());
        if candidate.is_file() {
            return candidate;
        }
    }
    exe_runtime.to_path_buf()
}

/// The pinned SHA-256 of `models/apollo.onnx` (models/apollo.onnx.sha256).
pub const EXPECTED_MODEL_SHA256: &str =
    "fdf62f6c0ba5daf3a38c1761443456e4656707218b91a19cdad41a5d4bad78b9";

/// Hash one model file and compare it with the pin.
pub fn compute_model_state(model_path: &Path) -> ModelView {
    let path_text = Some(display_path(model_path));
    if !model_path.is_file() {
        return ModelView {
            state: ModelState::Missing,
            path: path_text,
            expected_sha256: EXPECTED_MODEL_SHA256.to_string(),
            actual_sha256: None,
        };
    }
    match hash_file(model_path, &AtomicBool::new(false)) {
        Ok(hash) if hash.eq_ignore_ascii_case(EXPECTED_MODEL_SHA256) => ModelView {
            state: ModelState::Ready,
            path: path_text,
            expected_sha256: EXPECTED_MODEL_SHA256.to_string(),
            actual_sha256: Some(hash),
        },
        Ok(hash) => ModelView {
            state: ModelState::WrongHash,
            path: path_text,
            expected_sha256: EXPECTED_MODEL_SHA256.to_string(),
            actual_sha256: Some(hash),
        },
        Err(_) => ModelView {
            state: ModelState::WrongHash,
            path: path_text,
            expected_sha256: EXPECTED_MODEL_SHA256.to_string(),
            actual_sha256: None,
        },
    }
}

fn worker_failed_error(panic: Box<dyn std::any::Any + Send>) -> CommandError {
    let detail = if let Some(text) = panic.downcast_ref::<&str>() {
        format!("worker thread panicked: {text}")
    } else if let Some(text) = panic.downcast_ref::<String>() {
        format!("worker thread panicked: {text}")
    } else {
        "worker thread panicked".to_string()
    };
    CommandError::new(ErrorCode::WorkerFailed, detail)
}

fn stage_str(stage: Stage) -> &'static str {
    match stage {
        Stage::Decoding => "decoding",
        Stage::Restoring => "restoring",
        Stage::Encoding => "encoding",
        Stage::Tagging => "tagging",
        Stage::Done => "done",
        Stage::Failed => "failed",
        Stage::Cancelled => "cancelled",
        Stage::Skipped => "skipped",
    }
}

fn job_view(job: &Job) -> JobView {
    JobView {
        id: job.id,
        input_path: job.input_path.clone(),
        output_path: job.output_path.clone(),
        restore_enabled: job.restore_enabled,
        state: job.state.as_str().to_string(),
        error: job.error.clone(),
        created_at: job.created_at,
        verdict: job.verdict.map(|v| v.as_str().to_string()),
        settings: job.settings.clone(),
        provenance: job.provenance.clone(),
    }
}

fn triage_view(item: &TriageItem) -> TriageView {
    TriageView {
        path: item.path.clone(),
        size_bytes: item.size_bytes,
        modified_at: item.modified_at,
        container: item.container.clone(),
        codec: item.codec.clone(),
        bitrate_kbps: item.bitrate_kbps,
        sample_rate_hz: item.sample_rate_hz,
        bit_depth: item.bit_depth,
        duration_seconds: item.duration_seconds,
        spectral_cutoff_hz: item.spectral_cutoff_hz,
        verdict: item.verdict.as_str().to_string(),
        reason: item.reason.clone(),
        scanned_at: item.scanned_at,
    }
}

fn pipeline_event_view(event: PipelineEvent) -> PipelineEventView {
    PipelineEventView {
        job_id: event.job_id,
        stage: stage_str(event.stage).to_string(),
        chunk: event.progress.map(|p| p.chunk),
        chunks: event.progress.map(|p| p.chunks),
        channel: event.progress.map(|p| p.channel),
        eta_seconds: event.eta.map(|d| d.as_secs_f64()),
        message: event.message,
    }
}

/// Map a core batch report. A store failure keeps its own code so the
/// page shows it in the terminal event (orchestrator point 6).
pub fn batch_report_view(report: BatchReport) -> BatchReportView {
    let outcomes = report
        .outcomes
        .iter()
        .map(|outcome| JobOutcomeView {
            job_id: outcome.job_id,
            input_path: display_path(&outcome.input_path),
            output_path: outcome.output_path.as_deref().map(display_path),
            result: match outcome.result {
                JobResult::Restored => "restored".to_string(),
                JobResult::Skipped => "skipped".to_string(),
                JobResult::Failed => "failed".to_string(),
                JobResult::Cancelled => "cancelled".to_string(),
            },
            error: outcome.error.clone(),
            skip_reason: outcome.skip_reason.clone(),
            unsupported_fields: outcome.unsupported_fields.clone(),
            clamped: outcome.clamped,
            device: outcome.device.map(|d| d.label().to_string()),
            fallback_reason: outcome.fallback_reason.clone(),
            tag_warning: outcome.tag_warning.clone(),
        })
        .collect();
    let store_failure = report
        .store_failure
        .as_ref()
        .map(|failure| {
            CommandError::new(
                ErrorCode::BatchStoreFailed,
                format!("job {}: {}", failure.job_id, failure.error),
            )
        });
    BatchReportView {
        outcomes,
        store_failure,
    }
}

fn scan_progress_view(progress: ScanProgress) -> ScanProgressView {
    match progress {
        ScanProgress::Found(found) => ScanProgressView {
            kind: "found".to_string(),
            found: Some(found),
            done: None,
            total: None,
        },
        ScanProgress::Visiting { done, total } => ScanProgressView {
            kind: "visiting".to_string(),
            found: None,
            done: Some(done),
            total: Some(total),
        },
    }
}

fn scan_report_view(report: ScanReport) -> ScanReportView {
    ScanReportView {
        scanned: report.scanned,
        skipped: report.skipped,
        removed: report.removed,
        unreadable: report.unreadable,
        skips: report
            .skipped_paths
            .iter()
            .map(|skip| ScanSkipView {
                path: display_path(&skip.path),
                reason: skip.reason.clone(),
                not_found: skip.not_found,
            })
            .collect(),
        cancelled: report.cancelled,
    }
}

fn download_progress_view(progress: DownloadProgress) -> DownloadProgressView {
    DownloadProgressView {
        stage: match progress.stage {
            ProgressStage::Downloading => "downloading".to_string(),
            ProgressStage::Verifying => "verifying".to_string(),
            ProgressStage::Extracting => "extracting".to_string(),
        },
        archive_index: progress.archive_index,
        archive_count: progress.archive_count,
        bytes_done: progress.bytes_done,
        bytes_total: progress.bytes_total,
    }
}

fn ensure_outcome_view(outcome: &EnsureOutcome) -> EnsureOutcomeView {
    match outcome {
        EnsureOutcome::Ready { lib_dir } => EnsureOutcomeView {
            kind: "ready".to_string(),
            lib_dir: Some(display_path(lib_dir)),
            reason: None,
        },
        EnsureOutcome::UseCpu { reason } => EnsureOutcomeView {
            kind: "use_cpu".to_string(),
            lib_dir: None,
            reason: Some(match reason {
                UseCpuReason::Declined => "declined".to_string(),
                UseCpuReason::NoCudaDevice => "no_cuda_device".to_string(),
                UseCpuReason::DriverTooOld { .. } => "driver_too_old".to_string(),
                UseCpuReason::UnsupportedComputeCapability { .. } => {
                    "unsupported_compute_capability".to_string()
                }
            }),
        },
    }
}

fn cuda_error(error: CudaDownloadError) -> CommandError {
    match error {
        CudaDownloadError::ConsentRequired => {
            CommandError::new(ErrorCode::CudaConsentRequired, error.to_string())
        }
        CudaDownloadError::Cancelled => {
            CommandError::new(ErrorCode::Cancelled, error.to_string())
        }
        CudaDownloadError::DownloadLocked => {
            CommandError::new(ErrorCode::CudaAlreadyRunning, error.to_string())
        }
        other => CommandError::new(ErrorCode::CudaFailed, other.to_string()),
    }
}

fn recovery_view(report: &melomae_core::pipeline::RecoveryReport) -> RecoveryView {
    let count = |value: usize| i64::try_from(value).unwrap_or(i64::MAX);
    RecoveryView {
        requeued: count(report.requeued),
        repaired: count(report.repaired),
        removed_temporaries: report
            .removed_temporaries
            .iter()
            .map(|path| display_path(path))
            .collect(),
    }
}

fn verdict_word(verdict: Verdict) -> &'static str {
    verdict.as_str()
}
fn mint_process_start_id() -> i64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let pid = u64::from(std::process::id());
    let mixed = nanos ^ pid.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (pid << 32);
    ((mixed % (1u64 << 53)) as i64).max(1)
}

const SETTING_OUTPUT_FOLDER: &str = "output_folder";
const SETTING_OUTPUT_FORMAT: &str = "output_format";
const SETTING_RESTORE_DEFAULT: &str = "restore_default";
const SETTING_DEVICE: &str = "device";
const SETTING_VOLUME_MATCHING: &str = "volume_matching";

/// The running batch slot: its event hub, cancel handle, and attempt.
pub struct RunningBatch {
    hub: Arc<EventHub>,
    handle: BatchHandle,
    attempt_id: i64,
}

/// The running scan slot: its event hub, cancel flag, and attempt.
pub struct RunningScan {
    hub: Arc<EventHub>,
    cancel: Arc<AtomicBool>,
    attempt_id: i64,
}

/// The running CUDA download slot.
pub struct RunningCuda {
    hub: Arc<EventHub>,
    cancel: Arc<AtomicBool>,
    attempt_id: i64,
}

enum BatchKind {
    Start(Vec<PipelineItem>),
    Resume,
    Retry(i64),
}

/// The bridge service. Commands share one store connection behind a short
/// mutex. Each worker opens its own connection to the same database file
/// and owns it for the whole run. One batch, one scan, and one download
/// run at a time.
pub struct BridgeService {
    db_path: PathBuf,
    exe_dir: PathBuf,
    cache_dir: PathBuf,
    store: Mutex<Store>,
    process_start_id: i64,
    next_attempt: AtomicI64,
    recovery_gate: RecoveryGate,
    needs_recovery: AtomicBool,
    batch_slot: Mutex<Option<RunningBatch>>,
    scan_slot: Mutex<Option<RunningScan>>,
    cuda_slot: Mutex<Option<RunningCuda>>,
    model_cache: Mutex<Option<ModelView>>,
    gpu_cache: Mutex<Option<bool>>,
}

impl BridgeService {
    /// Open the service on one database file. The parent folder is created.
    pub fn new(db_path: PathBuf, exe_dir: PathBuf, cache_dir: PathBuf) -> Result<Self, CommandError> {
        if let Some(parent) = db_path.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = fs::create_dir_all(parent);
            }
        }
        let _ = fs::create_dir_all(&cache_dir);
        let store = Store::open(&db_path).map_err(CommandError::from_store)?;
        Ok(Self {
            db_path,
            exe_dir,
            cache_dir,
            store: Mutex::new(store),
            process_start_id: mint_process_start_id(),
            next_attempt: AtomicI64::new(0),
            recovery_gate: RecoveryGate::new(),
            needs_recovery: AtomicBool::new(true),
            batch_slot: Mutex::new(None),
            scan_slot: Mutex::new(None),
            cuda_slot: Mutex::new(None),
            model_cache: Mutex::new(None),
            gpu_cache: Mutex::new(None),
        })
    }

    /// The ID minted at process start. A change means a restarted core.
    pub fn process_start_id(&self) -> i64 {
        self.process_start_id
    }

    fn mint_attempt(&self) -> i64 {
        self.next_attempt.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn lock_store(&self) -> std::sync::MutexGuard<'_, Store> {
        self.store.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn store_retry<T>(
        &self,
        mut op: impl FnMut(&Store) -> Result<T, StoreError>,
    ) -> Result<T, CommandError> {
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut backoff = Duration::from_millis(2);
        loop {
            let result = {
                let store = self.lock_store();
                op(&store)
            };
            match result {
                Ok(value) => return Ok(value),
                Err(error) => {
                    let text = error.to_string();
                    let busy = text.contains("busy") || text.contains("locked");
                    if busy && Instant::now() < deadline {
                        std::thread::sleep(backoff);
                        backoff = (backoff * 2).min(Duration::from_millis(100));
                        continue;
                    }
                    return Err(CommandError::from_store(error));
                }
            }
        }
    }

    fn read_settings_raw(
        &self,
    ) -> Result<Vec<Option<String>>, CommandError> {
        let keys = [
            SETTING_OUTPUT_FOLDER,
            SETTING_OUTPUT_FORMAT,
            SETTING_RESTORE_DEFAULT,
            SETTING_DEVICE,
            SETTING_VOLUME_MATCHING,
        ];
        self.store_retry(|store| {
            let mut values = Vec::with_capacity(keys.len());
            for key in keys {
                values.push(store.setting(key)?);
            }
            Ok(values)
        })
    }

    /// Read the saved settings with task 19 defaults filled in.
    pub fn get_settings(&self) -> Result<SettingsView, CommandError> {
        let values = self.read_settings_raw()?;
        let stored =
            |index: usize| -> Result<Option<String>, CommandError> { Ok(values[index].clone()) };
        let output_folder = stored(0)?.filter(|text| !text.is_empty());
        let output_format = match stored(1)?.as_deref() {
            None => "flac".to_string(),
            Some(word @ ("flac" | "wav" | "opus")) => word.to_string(),
            Some(other) => {
                return Err(CommandError::new(
                    ErrorCode::InvalidSettings,
                    format!("stored output_format is `{other}`, not flac, wav, or opus"),
                ));
            }
        };
        let flag = |index: usize, key: &str, default: bool| -> Result<bool, CommandError> {
            match stored(index)?.as_deref() {
                None => Ok(default),
                Some("true") => Ok(true),
                Some("false") => Ok(false),
                Some(other) => Err(CommandError::new(
                    ErrorCode::InvalidSettings,
                    format!("stored {key} is `{other}`, not true or false"),
                )),
            }
        };
        let device = match stored(3)?.as_deref() {
            None => "auto".to_string(),
            Some(word @ ("auto" | "cpu" | "gpu")) => word.to_string(),
            Some(other) => {
                return Err(CommandError::new(
                    ErrorCode::InvalidSettings,
                    format!("stored device is `{other}`, not auto, cpu, or gpu"),
                ));
            }
        };
        Ok(SettingsView {
            output_folder,
            output_format,
            restore_default: flag(2, SETTING_RESTORE_DEFAULT, true)?,
            device,
            volume_matching: flag(4, SETTING_VOLUME_MATCHING, true)?,
        })
    }

    /// Write settings. Every key and value is validated before any write.
    /// An unknown key or a bad value fails with `invalid_settings` and
    /// writes nothing.
    pub fn set_settings(
        &self,
        patch: &serde_json::Map<String, serde_json::Value>,
    ) -> Result<SettingsView, CommandError> {
        let mut writes: Vec<(&'static str, String)> = Vec::new();
        for (key, value) in patch {
            match key.as_str() {
                SETTING_OUTPUT_FOLDER => {
                    let text = value.as_str().ok_or_else(|| {
                        CommandError::new(
                            ErrorCode::InvalidSettings,
                            "output_folder must be a path string",
                        )
                    })?;
                    if !text.is_empty() {
                        parse_bridge_path(text)?;
                    }
                    writes.push((SETTING_OUTPUT_FOLDER, text.to_string()));
                }
                SETTING_OUTPUT_FORMAT => {
                    let word = value.as_str().ok_or_else(|| {
                        CommandError::new(
                            ErrorCode::InvalidSettings,
                            "output_format must be flac, wav, or opus",
                        )
                    })?;
                    if !matches!(word, "flac" | "wav" | "opus") {
                        return Err(CommandError::new(
                            ErrorCode::InvalidSettings,
                            format!("output_format `{word}` is not flac, wav, or opus"),
                        ));
                    }
                    writes.push((SETTING_OUTPUT_FORMAT, word.to_string()));
                }
                SETTING_RESTORE_DEFAULT => {
                    let flag = value.as_bool().ok_or_else(|| {
                        CommandError::new(
                            ErrorCode::InvalidSettings,
                            "restore_default must be true or false",
                        )
                    })?;
                    writes.push((SETTING_RESTORE_DEFAULT, flag.to_string()));
                }
                SETTING_DEVICE => {
                    let word = value.as_str().ok_or_else(|| {
                        CommandError::new(
                            ErrorCode::InvalidSettings,
                            "device must be auto, cpu, or gpu",
                        )
                    })?;
                    if !matches!(word, "auto" | "cpu" | "gpu") {
                        return Err(CommandError::new(
                            ErrorCode::InvalidSettings,
                            format!("device `{word}` is not auto, cpu, or gpu"),
                        ));
                    }
                    writes.push((SETTING_DEVICE, word.to_string()));
                }
                SETTING_VOLUME_MATCHING => {
                    let flag = value.as_bool().ok_or_else(|| {
                        CommandError::new(
                            ErrorCode::InvalidSettings,
                            "volume_matching must be true or false",
                        )
                    })?;
                    writes.push((SETTING_VOLUME_MATCHING, flag.to_string()));
                }
                other => {
                    return Err(CommandError::new(
                        ErrorCode::InvalidSettings,
                        format!("unknown setting `{other}`"),
                    ));
                }
            }
        }
        for (key, value) in writes {
            self.store_retry(|store| store.set_setting(key, &value))?;
        }
        self.get_settings()
    }

    /// Check one output folder text. The folder text round-trips unchanged.
    pub fn validate_output_folder(&self, text: &str) -> Result<OutputFolderView, CommandError> {
        let path = parse_bridge_path(text)?;
        let mut view = check_output_folder(&path)?;
        view.path = text.to_string();
        Ok(view)
    }

    /// Every job row in insertion order.
    pub fn list_jobs(&self) -> Result<Vec<JobView>, CommandError> {
        let jobs = self.store_retry(|store| store.jobs())?;
        Ok(jobs.iter().map(job_view).collect())
    }

    /// Every triage row in insertion order, for a page reload.
    pub fn list_triage_items(&self) -> Result<Vec<TriageView>, CommandError> {
        let items = self.store_retry(|store| store.triage_items())?;
        Ok(items.iter().map(triage_view).collect())
    }

    /// One newest-first history page. Paging is by offset because
    /// `HistoryRow` exposes no row ID for a cursor. Ticket 42 adds the
    /// store page query. The limit clamps to 1 to 500 rows.
    pub fn list_history(&self, limit: i64, offset: i64) -> Result<HistoryPageView, CommandError> {
        let rows = self.store_retry(|store| store.history())?;
        let total = i64::try_from(rows.len()).unwrap_or(i64::MAX);
        let take = usize::try_from(limit.clamp(1, 500)).unwrap_or(500);
        let skip = usize::try_from(offset.max(0)).unwrap_or(usize::MAX);
        let page = rows
            .iter()
            .rev()
            .skip(skip)
            .take(take)
            .map(|row| HistoryView {
                input_path: row.input_path.clone(),
                input_sha256: row.input_sha256.clone(),
                output_path: row.output_path.clone(),
                verdict: row.verdict.map(verdict_word).map(str::to_string),
                settings: row.settings.clone(),
                provenance: row.provenance.clone(),
                result: row.result.as_str().to_string(),
                recorded_at: row.recorded_at,
            })
            .collect();
        Ok(HistoryPageView { rows: page, total })
    }

    /// Prepare batch items. The page sends paths and the restore choice.
    /// The verdict comes from the stored triage row for that exact path
    /// text. A text path with no existing file fails here, before any row.
    pub fn prepare_batch_items(
        &self,
        items: &[BatchItemInput],
    ) -> Result<Vec<PipelineItem>, CommandError> {
        let mut prepared = Vec::with_capacity(items.len());
        for item in items {
            let input_root = parse_bridge_path(&item.input_root)?;
            let input_path = parse_bridge_path(&item.input_path)?;
            if !input_path.is_file() {
                return Err(CommandError::new(
                    ErrorCode::InvalidPath,
                    format!("input file does not exist: {}", item.input_path),
                ));
            }
            let verdict = {
                let store = self.lock_store();
                store
                    .triage_item(&item.input_path)
                    .map_err(CommandError::from_store)?
                    .map(|row| row.verdict)
            };
            prepared.push(PipelineItem {
                input_root,
                input_path,
                verdict,
                restore_enabled: item.restore_enabled,
            });
        }
        Ok(prepared)
    }

    fn pipeline_config(&self, require_output: bool) -> Result<PipelineConfig, CommandError> {
        let settings = self.get_settings()?;
        let output_root = match &settings.output_folder {
            Some(text) => parse_bridge_path(text)?,
            None => {
                if require_output {
                    return Err(CommandError::new(
                        ErrorCode::OutputFolderInvalid,
                        "no output folder is saved in the settings",
                    ));
                }
                self.exe_dir.clone()
            }
        };
        let format = match settings.output_format.as_str() {
            "wav" => OutputFormat::Wav,
            "opus" => OutputFormat::Opus,
            _ => OutputFormat::Flac,
        };
        let device = match settings.device.as_str() {
            "cpu" => Device::Cpu,
            "gpu" => Device::Gpu,
            _ => Device::Auto,
        };
        Ok(PipelineConfig {
            output_root,
            format,
            device,
            chunk_seconds: None,
        })
    }

    /// Plan a batch with no job row written. Folder rule errors from
    /// `validate_roots` and the plan come back in `errors`.
    pub fn preview_batch(&self, items: &[BatchItemInput]) -> Result<BatchPreviewView, CommandError> {
        let mut errors: Vec<CommandError> = Vec::new();
        let prepared = match self.prepare_batch_items(items) {
            Ok(prepared) => prepared,
            Err(error) => {
                errors.push(error);
                Vec::new()
            }
        };
        let settings = self.get_settings()?;
        let Some(output_text) = settings.output_folder.clone() else {
            errors.push(CommandError::new(
                ErrorCode::OutputFolderInvalid,
                "no output folder is saved in the settings",
            ));
            return Ok(BatchPreviewView {
                planned: Vec::new(),
                errors,
            });
        };
        let output_root = parse_bridge_path(&output_text)?;
        if prepared.is_empty() {
            return Ok(BatchPreviewView {
                planned: Vec::new(),
                errors,
            });
        }
        let mut roots: Vec<PathBuf> = Vec::new();
        for item in &prepared {
            if !roots.contains(&item.input_root) {
                roots.push(item.input_root.clone());
            }
        }
        for root in &roots {
            if let Err(error) = validate_roots(root, &output_root) {
                errors.push(CommandError::from_pipeline(error));
            }
        }
        if !errors.is_empty() {
            return Ok(BatchPreviewView {
                planned: Vec::new(),
                errors,
            });
        }
        let format = match settings.output_format.as_str() {
            "wav" => OutputFormat::Wav,
            "opus" => OutputFormat::Opus,
            _ => OutputFormat::Flac,
        };
        match plan_batch(&prepared, &output_root, format) {
            Ok(planned) => Ok(BatchPreviewView {
                planned: prepared
                    .iter()
                    .zip(planned.iter())
                    .map(|(item, output)| PlannedView {
                        input_path: display_path(&item.input_path),
                        output_path: display_path(output),
                    })
                    .collect(),
                errors,
            }),
            Err(error) => {
                errors.push(CommandError::from_pipeline(error));
                Ok(BatchPreviewView {
                    planned: Vec::new(),
                    errors,
                })
            }
        }
    }
}
impl BridgeService {
    /// The model path for this service. Debug builds honor `MELOMAE_MODEL`.
    pub fn resolve_model_path(&self) -> PathBuf {
        resolve_model_path(&self.exe_dir)
    }

    /// The runtime path beside the executable for this service.
    pub fn resolve_runtime_path(&self) -> PathBuf {
        resolve_runtime_path(&self.exe_dir)
    }

    fn installed_cuda_lib_dir(&self) -> Option<PathBuf> {
        let lib_dir = self.cache_dir.join(default_plan().tag).join("lib");
        if lib_dir.join(runtime_library_name()).is_file() {
            Some(lib_dir)
        } else {
            None
        }
    }

    /// The runtime library a new batch opener loads. A finished CUDA
    /// install wins. A running batch keeps the opener it started with, so
    /// a download that finishes mid-batch affects only the next batch.
    pub fn batch_runtime_path(&self) -> PathBuf {
        pick_runtime_path(
            &self.resolve_runtime_path(),
            self.installed_cuda_lib_dir().as_deref(),
        )
    }

    fn gpu_available(&self) -> bool {
        if let Some(value) = *self.gpu_cache.lock().unwrap_or_else(|p| p.into_inner()) {
            return value;
        }
        let runtime = self.batch_runtime_path();
        let available = runtime.is_file()
            && OnnxOpener {
                runtime,
                model: self.resolve_model_path(),
            }
            .gpu_available();
        *self.gpu_cache.lock().unwrap_or_else(|p| p.into_inner()) = Some(available);
        available
    }

    fn model_state(&self) -> ModelView {
        if let Some(view) = self.model_cache.lock().unwrap_or_else(|p| p.into_inner()).clone() {
            return view;
        }
        let view = compute_model_state(&self.resolve_model_path());
        *self.model_cache.lock().unwrap_or_else(|p| p.into_inner()) = Some(view.clone());
        view
    }

    fn recover_with(&self, store: &Store) -> Result<RecoveryView, CommandError> {
        if self.needs_recovery.load(Ordering::SeqCst) {
            self.recovery_gate.invalidate();
        }
        let result = self.recovery_gate.ensure(|| {
            recover_and_clean(store)
                .map_err(CommandError::from_pipeline)
                .map(|report| recovery_view(&report))
        });
        if result.is_ok() {
            self.needs_recovery.store(false, Ordering::SeqCst);
        }
        result
    }

    /// Run startup recovery once. After a worker panic this runs again
    /// before the next batch may start, not only at the next launch.
    pub fn ensure_recovery(&self) -> Result<RecoveryView, CommandError> {
        if !self.needs_recovery.load(Ordering::SeqCst) {
            if let Some(result) = self.recovery_gate.peek() {
                return result;
            }
        }
        let store = self.lock_store();
        self.recover_with(&store)
    }

    fn running_view(&self) -> Option<RunningView> {
        if let Some(slot) = self.batch_slot.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
            return Some(RunningView {
                kind: "batch".to_string(),
                attempt_id: slot.attempt_id,
                last_seq: slot.hub.last_seq(),
            });
        }
        if let Some(slot) = self.scan_slot.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
            return Some(RunningView {
                kind: "scan".to_string(),
                attempt_id: slot.attempt_id,
                last_seq: slot.hub.last_seq(),
            });
        }
        if let Some(slot) = self.cuda_slot.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
            return Some(RunningView {
                kind: "cuda".to_string(),
                attempt_id: slot.attempt_id,
                last_seq: slot.hub.last_seq(),
            });
        }
        None
    }

    /// The full state for a page load or a reload. Pending recovery runs
    /// first, on this call. Heavy probes (model hash, GPU check) run on
    /// the calling thread, so the Tauri layer calls this off the main
    /// thread.
    pub fn get_app_state(&self) -> Result<AppStateView, CommandError> {
        let _ = self.ensure_recovery();
        let recovery = self
            .recovery_gate
            .peek()
            .and_then(|result| result.ok());
        let recovery_pending =
            self.needs_recovery.load(Ordering::SeqCst) || !self.recovery_gate.is_done();
        let settings = self.get_settings()?;
        let pending_jobs: Vec<JobView> = self
            .list_jobs()?
            .into_iter()
            .filter(|job| job.state == JobState::Queued.as_str())
            .collect();
        Ok(AppStateView {
            process_start_id: self.process_start_id,
            recovery,
            recovery_pending,
            pending_jobs,
            running: self.running_view(),
            device: DeviceView {
                gpu_available: self.gpu_available(),
                configured: settings.device.clone(),
            },
            model: self.model_state(),
            settings,
            cuda: self.get_cuda_state()?,
        })
    }

    /// The CUDA consent, agreements, and installed state.
    pub fn get_cuda_state(&self) -> Result<CudaView, CommandError> {
        let consent = self.store_retry(consent_from_store)?;
        let lib_dir = self.installed_cuda_lib_dir();
        Ok(CudaView {
            consent: match consent {
                CudaConsent::NotAsked => "not_asked".to_string(),
                CudaConsent::Accepted => "accepted".to_string(),
                CudaConsent::Declined => "declined".to_string(),
            },
            agreements: cuda_agreements()
                .iter()
                .map(|agreement| CudaAgreementView {
                    component: agreement.component.to_string(),
                    agreement: agreement.agreement.to_string(),
                    url: agreement.url.to_string(),
                })
                .collect(),
            installed: lib_dir.is_some(),
            lib_dir: lib_dir.as_deref().map(display_path),
        })
    }

    /// Record the consent choice. Decline means the CPU and no download.
    pub fn set_cuda_consent(&self, accepted: bool) -> Result<CudaView, CommandError> {
        let consent = if accepted {
            CudaConsent::Accepted
        } else {
            CudaConsent::Declined
        };
        self.store_retry(|store| record_consent(store, consent))?;
        self.get_cuda_state()
    }

    fn check_batch_files(&self) -> Result<(), CommandError> {
        let model = self.resolve_model_path();
        if !model.is_file() {
            return Err(CommandError::new(
                ErrorCode::ModelMissing,
                format!("model file does not exist: {}", model.display()),
            ));
        }
        let runtime = self.batch_runtime_path();
        if !runtime.is_file() {
            return Err(CommandError::new(
                ErrorCode::RuntimeMissing,
                format!("runtime library does not exist: {}", runtime.display()),
            ));
        }
        Ok(())
    }

    fn production_opener(&self) -> Arc<dyn BackendOpener + Send + Sync> {
        Arc::new(OnnxOpener {
            runtime: self.batch_runtime_path(),
            model: self.resolve_model_path(),
        })
    }

    fn clear_batch_slot(&self, attempt_id: i64) {
        let mut slot = self.batch_slot.lock().unwrap_or_else(|p| p.into_inner());
        if slot.as_ref().is_some_and(|run| run.attempt_id == attempt_id) {
            *slot = None;
        }
    }

    fn clear_scan_slot(&self, attempt_id: i64) {
        let mut slot = self.scan_slot.lock().unwrap_or_else(|p| p.into_inner());
        if slot.as_ref().is_some_and(|run| run.attempt_id == attempt_id) {
            *slot = None;
        }
    }

    fn clear_cuda_slot(&self, attempt_id: i64) {
        let mut slot = self.cuda_slot.lock().unwrap_or_else(|p| p.into_inner());
        if slot.as_ref().is_some_and(|run| run.attempt_id == attempt_id) {
            *slot = None;
        }
    }
}
fn spawn_named(
    name: &'static str,
    body: impl FnOnce() + Send + 'static,
) -> Result<(), CommandError> {
    std::thread::Builder::new()
        .name(name.to_string())
        .spawn(body)
        .map(|_| ())
        .map_err(|error| {
            CommandError::new(
                ErrorCode::WorkerFailed,
                format!("cannot start worker thread: {error}"),
            )
        })
}

fn run_scan_worker(
    service: Arc<BridgeService>,
    hub: Arc<EventHub>,
    cancel: Arc<AtomicBool>,
    roots: Vec<PathBuf>,
    attempt_id: i64,
) {
    let service_in = service.clone();
    let hub_in = hub.clone();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let store = Store::open(&service_in.db_path).map_err(TriageError::Store)?;
        let hub = hub_in.clone();
        scan_roots(
            &store,
            &roots,
            &mut |progress| {
                hub.emit(
                    None,
                    "scanning",
                    BridgeEventPayload::ScanProgress {
                        progress: scan_progress_view(progress),
                    },
                );
            },
            &cancel,
        )
    }));
    match outcome {
        Ok(Ok(report)) => hub.emit(
            None,
            "finished",
            BridgeEventPayload::ScanFinished {
                report: scan_report_view(report),
            },
        ),
        Ok(Err(TriageError::Cancelled)) => hub.emit(
            None,
            "failed",
            BridgeEventPayload::Failed {
                error: CommandError::new(ErrorCode::Cancelled, "scan cancelled"),
            },
        ),
        Ok(Err(error)) => {
            let code = if matches!(error, TriageError::Store(_)) {
                ErrorCode::StoreError
            } else {
                ErrorCode::ScanFailed
            };
            hub.emit(
                None,
                "failed",
                BridgeEventPayload::Failed {
                    error: CommandError::new(code, error.to_string()),
                },
            );
        }
        Err(panic) => hub.emit(
            None,
            "failed",
            BridgeEventPayload::Failed {
                error: worker_failed_error(panic),
            },
        ),
    }
    service.clear_scan_slot(attempt_id);
}

fn run_batch_worker(
    service: Arc<BridgeService>,
    hub: Arc<EventHub>,
    handle: BatchHandle,
    kind: BatchKind,
    config: PipelineConfig,
    opener: Arc<dyn BackendOpener + Send + Sync>,
    attempt_id: i64,
) {
    let service_in = service.clone();
    let hub_in = hub.clone();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let store = Store::open(&service_in.db_path).map_err(CommandError::from_store)?;
        service_in.recover_with(&store)?;
        let hub = hub_in.clone();
        let mut events = |event: PipelineEvent| {
            let stage = stage_str(event.stage);
            hub.emit(
                Some(event.job_id),
                stage,
                BridgeEventPayload::BatchProgress {
                    event: pipeline_event_view(event),
                },
            );
        };
        let result = match kind {
            BatchKind::Start(items) => {
                run_batch(&store, &config, &items, opener.as_ref(), &handle, &mut events)
            }
            BatchKind::Resume => {
                run_pending_jobs(&store, &config, opener.as_ref(), &handle, &mut events)
            }
            BatchKind::Retry(old_id) => retry_failed_job(
                &store,
                &config,
                old_id,
                opener.as_ref(),
                &handle,
                &mut events,
            )
            .map(|one| BatchReport {
                outcomes: vec![one],
                store_failure: None,
            }),
        };
        result.map_err(CommandError::from_pipeline)
    }));
    match outcome {
        Ok(Ok(report)) => hub.emit(
            None,
            "finished",
            BridgeEventPayload::BatchFinished {
                report: batch_report_view(report),
            },
        ),
        Ok(Err(error)) => hub.emit(
            None,
            "failed",
            BridgeEventPayload::Failed { error },
        ),
        Err(panic) => {
            service.needs_recovery.store(true, Ordering::SeqCst);
            service.recovery_gate.invalidate();
            hub.emit(
                None,
                "failed",
                BridgeEventPayload::Failed {
                    error: worker_failed_error(panic),
                },
            );
        }
    }
    service.clear_batch_slot(attempt_id);
}

fn run_cuda_worker(
    service: Arc<BridgeService>,
    hub: Arc<EventHub>,
    cancel: Arc<AtomicBool>,
    probe: Arc<dyn CudaProbe + Send + Sync>,
    attempt_id: i64,
) {
    let service_in = service.clone();
    let hub_in = hub.clone();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let hub = hub_in.clone();
        ensure_cuda_libraries(
            &service_in.cache_dir,
            CudaConsent::Accepted,
            probe.as_ref(),
            &cancel,
            &mut |progress| {
                hub.emit(
                    None,
                    "downloading",
                    BridgeEventPayload::CudaProgress {
                        progress: download_progress_view(progress),
                    },
                );
            },
        )
    }));
    match outcome {
        Ok(Ok(outcome)) => hub.emit(
            None,
            "finished",
            BridgeEventPayload::CudaFinished {
                outcome: ensure_outcome_view(&outcome),
            },
        ),
        Ok(Err(error)) => hub.emit(
            None,
            "failed",
            BridgeEventPayload::Failed {
                error: cuda_error(error),
            },
        ),
        Err(panic) => hub.emit(
            None,
            "failed",
            BridgeEventPayload::Failed {
                error: worker_failed_error(panic),
            },
        ),
    }
    service.clear_cuda_slot(attempt_id);
}

impl BridgeService {
    /// Start a scan on a worker thread. One scan runs at a time.
    pub fn start_scan(
        self: &Arc<Self>,
        roots_text: Vec<String>,
        sink: Arc<dyn EventSink>,
    ) -> Result<ScanAck, CommandError> {
        let mut roots = Vec::with_capacity(roots_text.len());
        for text in &roots_text {
            roots.push(parse_bridge_path(text)?);
        }
        if roots.is_empty() {
            return Err(CommandError::new(
                ErrorCode::InvalidPath,
                "at least one folder or file is needed",
            ));
        }
        let attempt_id = self.mint_attempt();
        let hub = Arc::new(EventHub::new(attempt_id));
        hub.add_sink(sink);
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let mut slot = self.scan_slot.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(running) = slot.as_ref() {
                return Err(CommandError::new(
                    ErrorCode::ScanAlreadyRunning,
                    format!("scan attempt {} is running", running.attempt_id),
                ));
            }
            *slot = Some(RunningScan {
                hub: hub.clone(),
                cancel: cancel.clone(),
                attempt_id,
            });
        }
        let service = self.clone();
        let hub_worker = hub.clone();
        if let Err(error) = spawn_named("melomae-scan", move || {
            run_scan_worker(service, hub_worker, cancel, roots, attempt_id);
        }) {
            self.clear_scan_slot(attempt_id);
            return Err(error);
        }
        Ok(ScanAck { attempt_id })
    }

    /// Cancel the running scan. With no scan running this succeeds as a no-op.
    pub fn cancel_scan(&self) -> Result<(), CommandError> {
        let slot = self.scan_slot.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(running) = slot.as_ref() {
            running.cancel.store(true, Ordering::SeqCst);
        }
        Ok(())
    }

    /// Attach a new sink to the running scan and replay its latest events.
    pub fn attach_scan(&self, sink: Arc<dyn EventSink>) -> Result<Option<i64>, CommandError> {
        let slot = self.scan_slot.lock().unwrap_or_else(|p| p.into_inner());
        match slot.as_ref() {
            Some(running) => {
                running.hub.add_sink(sink);
                Ok(Some(running.attempt_id))
            }
            None => Ok(None),
        }
    }

    fn start_batch_inner(
        self: &Arc<Self>,
        items: Vec<BatchItemInput>,
        opener: Arc<dyn BackendOpener + Send + Sync>,
        sink: Arc<dyn EventSink>,
        resume: bool,
        retry: Option<i64>,
    ) -> Result<i64, CommandError> {
        {
            let slot = self.batch_slot.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(running) = slot.as_ref() {
                return Err(CommandError::new(
                    ErrorCode::BatchAlreadyRunning,
                    format!("batch attempt {} is running", running.attempt_id),
                ));
            }
        }
        let require_output = !resume && retry.is_none();
        let config = self.pipeline_config(require_output)?;
        let kind = if resume {
            BatchKind::Resume
        } else if let Some(old_id) = retry {
            BatchKind::Retry(old_id)
        } else {
            BatchKind::Start(self.prepare_batch_items(&items)?)
        };
        let attempt_id = self.mint_attempt();
        let hub = Arc::new(EventHub::new(attempt_id));
        hub.add_sink(sink);
        let handle = BatchHandle::new();
        {
            let mut slot = self.batch_slot.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(running) = slot.as_ref() {
                return Err(CommandError::new(
                    ErrorCode::BatchAlreadyRunning,
                    format!("batch attempt {} is running", running.attempt_id),
                ));
            }
            *slot = Some(RunningBatch {
                hub: hub.clone(),
                handle: handle.clone(),
                attempt_id,
            });
        }
        let service = self.clone();
        let hub_worker = hub.clone();
        if let Err(error) = spawn_named("melomae-batch", move || {
            run_batch_worker(service, hub_worker, handle, kind, config, opener, attempt_id);
        }) {
            self.clear_batch_slot(attempt_id);
            return Err(error);
        }
        Ok(attempt_id)
    }

    /// Start a batch with the production opener. The model and runtime
    /// files must exist before any worker starts.
    pub fn start_batch(
        self: &Arc<Self>,
        items: Vec<BatchItemInput>,
        sink: Arc<dyn EventSink>,
    ) -> Result<BatchAck, CommandError> {
        self.check_batch_files()?;
        let opener = self.production_opener();
        let attempt_id = self.start_batch_inner(items, opener, sink, false, None)?;
        Ok(BatchAck { attempt_id })
    }

    /// Start a batch with a caller opener. Tests pass fake backends here.
    pub fn start_batch_with_opener(
        self: &Arc<Self>,
        items: Vec<BatchItemInput>,
        opener: Arc<dyn BackendOpener + Send + Sync>,
        sink: Arc<dyn EventSink>,
    ) -> Result<BatchAck, CommandError> {
        let attempt_id = self.start_batch_inner(items, opener, sink, false, None)?;
        Ok(BatchAck { attempt_id })
    }

    /// Resume the pending (queued) jobs on their existing rows.
    pub fn resume_batch(
        self: &Arc<Self>,
        sink: Arc<dyn EventSink>,
    ) -> Result<BatchAck, CommandError> {
        self.check_batch_files()?;
        let opener = self.production_opener();
        let attempt_id = self.start_batch_inner(Vec::new(), opener, sink, true, None)?;
        Ok(BatchAck { attempt_id })
    }

    /// Resume the pending jobs with a caller opener. Tests use this seam.
    pub fn resume_batch_with_opener(
        self: &Arc<Self>,
        opener: Arc<dyn BackendOpener + Send + Sync>,
        sink: Arc<dyn EventSink>,
    ) -> Result<BatchAck, CommandError> {
        let attempt_id = self.start_batch_inner(Vec::new(), opener, sink, true, None)?;
        Ok(BatchAck { attempt_id })
    }

    /// Retry one failed or cancelled job as a new job row.
    pub fn retry_job(
        self: &Arc<Self>,
        job_id: i64,
        sink: Arc<dyn EventSink>,
    ) -> Result<RetryAck, CommandError> {
        self.check_batch_files()?;
        let opener = self.production_opener();
        let attempt_id = self.start_batch_inner(Vec::new(), opener, sink, false, Some(job_id))?;
        Ok(RetryAck {
            attempt_id,
            old_job_id: job_id,
        })
    }

    /// Retry one job with a caller opener. Tests use this seam.
    pub fn retry_job_with_opener(
        self: &Arc<Self>,
        job_id: i64,
        opener: Arc<dyn BackendOpener + Send + Sync>,
        sink: Arc<dyn EventSink>,
    ) -> Result<RetryAck, CommandError> {
        let attempt_id = self.start_batch_inner(Vec::new(), opener, sink, false, Some(job_id))?;
        Ok(RetryAck {
            attempt_id,
            old_job_id: job_id,
        })
    }

    /// Cancel one running job. It stops within one chunk.
    pub fn cancel_job(&self, job_id: i64) -> Result<(), CommandError> {
        self.store_retry(|store| store.job(job_id).map(|_| ()))?;
        let handle = {
            let slot = self.batch_slot.lock().unwrap_or_else(|p| p.into_inner());
            slot.as_ref().map(|running| running.handle.clone())
        };
        match handle {
            Some(handle) if handle.cancel_job(job_id) => Ok(()),
            _ => Err(CommandError::new(
                ErrorCode::JobNotFound,
                format!("job {job_id} is not running in the current batch"),
            )),
        }
    }

    /// Cancel every waiting and running job of the current batch.
    pub fn cancel_batch(&self) -> Result<(), CommandError> {
        let slot = self.batch_slot.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(running) = slot.as_ref() {
            running.handle.cancel_all();
        }
        Ok(())
    }

    /// Attach a new sink to the running batch and replay its latest events.
    pub fn attach_batch(&self, sink: Arc<dyn EventSink>) -> Result<Option<i64>, CommandError> {
        let slot = self.batch_slot.lock().unwrap_or_else(|p| p.into_inner());
        match slot.as_ref() {
            Some(running) => {
                running.hub.add_sink(sink);
                Ok(Some(running.attempt_id))
            }
            None => Ok(None),
        }
    }

    /// Start the CUDA download. No download starts before the stored
    /// acceptance. One download runs at a time.
    pub fn start_cuda_download(
        self: &Arc<Self>,
        sink: Arc<dyn EventSink>,
    ) -> Result<CudaAck, CommandError> {
        self.start_cuda_download_with_probe(sink, Arc::new(NvidiaSmiProbe))
    }

    /// Start the CUDA download with a caller probe. Tests pass a fake that
    /// finds no device, so no network runs.
    pub fn start_cuda_download_with_probe(
        self: &Arc<Self>,
        sink: Arc<dyn EventSink>,
        probe: Arc<dyn CudaProbe + Send + Sync>,
    ) -> Result<CudaAck, CommandError> {
        {
            let slot = self.cuda_slot.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(running) = slot.as_ref() {
                return Err(CommandError::new(
                    ErrorCode::CudaAlreadyRunning,
                    format!("cuda download attempt {} is running", running.attempt_id),
                ));
            }
        }
        let consent = self.store_retry(consent_from_store)?;
        if consent != CudaConsent::Accepted {
            let word = match consent {
                CudaConsent::NotAsked => "not_asked",
                CudaConsent::Accepted => "accepted",
                CudaConsent::Declined => "declined",
            };
            return Err(CommandError::new(
                ErrorCode::CudaConsentRequired,
                format!("stored consent is {word}"),
            ));
        }
        let attempt_id = self.mint_attempt();
        let hub = Arc::new(EventHub::new(attempt_id));
        hub.add_sink(sink);
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let mut slot = self.cuda_slot.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(running) = slot.as_ref() {
                return Err(CommandError::new(
                    ErrorCode::CudaAlreadyRunning,
                    format!("cuda download attempt {} is running", running.attempt_id),
                ));
            }
            *slot = Some(RunningCuda {
                hub: hub.clone(),
                cancel: cancel.clone(),
                attempt_id,
            });
        }
        let service = self.clone();
        let hub_worker = hub.clone();
        if let Err(error) = spawn_named("melomae-cuda", move || {
            run_cuda_worker(service, hub_worker, cancel, probe, attempt_id);
        }) {
            self.clear_cuda_slot(attempt_id);
            return Err(error);
        }
        Ok(CudaAck { attempt_id })
    }

    /// Cancel the running CUDA download.
    pub fn cancel_cuda_download(&self) -> Result<(), CommandError> {
        let slot = self.cuda_slot.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(running) = slot.as_ref() {
            running.cancel.store(true, Ordering::SeqCst);
        }
        Ok(())
    }

    /// Attach a new sink to the running download and replay its latest events.
    pub fn attach_cuda_download(
        &self,
        sink: Arc<dyn EventSink>,
    ) -> Result<Option<i64>, CommandError> {
        let slot = self.cuda_slot.lock().unwrap_or_else(|p| p.into_inner());
        match slot.as_ref() {
            Some(running) => {
                running.hub.add_sink(sink);
                Ok(Some(running.attempt_id))
            }
            None => Ok(None),
        }
    }
}








#[cfg(test)]
mod tests {
    use super::*;
    use melomae_core::inference::{
        BackendOpener, Device, InferenceError, RestoreBackend, RestoreOutcome, RestoreProgress,
        RestoreSettings,
    };
    use melomae_core::store::{HistoryResult, HistoryRow, Store, TriageItem, Verdict};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    struct TempWorkspace {
        root: PathBuf,
    }

    impl TempWorkspace {
        fn new(label: &str) -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let root = std::env::temp_dir().join(format!(
                "melomae-t-{label}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).expect("create temp workspace");
            Self { root }
        }

        fn dir(&self, name: &str) -> PathBuf {
            let path = self.root.join(name);
            fs::create_dir_all(&path).expect("create temp dir");
            path
        }

        fn db_path(&self) -> PathBuf {
            self.root.join("melomae.db")
        }
    }

    impl Drop for TempWorkspace {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn fixture_wav() -> PathBuf {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/ori_wav.wav");
        let canonical = path.canonicalize().expect("fixture wav exists");
        canonical
    }

    fn service_in(work: &TempWorkspace) -> Arc<BridgeService> {
        Arc::new(
            BridgeService::new(
                work.db_path(),
                work.dir("exe"),
                work.dir("cache"),
            )
            .expect("service opens"),
        )
    }

    fn slow_channels(channels: &[Vec<f32>], delay: Duration, cancel: &AtomicBool) -> Result<RestoreOutcome, InferenceError> {
        let deadline = Instant::now() + delay;
        while Instant::now() < deadline {
            if cancel.load(Ordering::Relaxed) {
                return Ok(RestoreOutcome::Cancelled);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        if cancel.load(Ordering::Relaxed) {
            return Ok(RestoreOutcome::Cancelled);
        }
        Ok(RestoreOutcome::Complete(channels.to_vec()))
    }

    #[derive(Clone)]
    struct SlowBackend {
        delay: Duration,
    }

    impl RestoreBackend for SlowBackend {
        fn restore(
            &self,
            channels: &[Vec<f32>],
            _settings: &RestoreSettings,
            progress: &mut dyn FnMut(RestoreProgress),
            cancel: &AtomicBool,
        ) -> Result<RestoreOutcome, InferenceError> {
            progress(RestoreProgress { chunk: 0, chunks: 1, channel: 0 });
            slow_channels(channels, self.delay, cancel)
        }
    }

    struct SlowOpener {
        delay: Duration,
    }

    impl BackendOpener for SlowOpener {
        fn gpu_available(&self) -> bool {
            false
        }
        fn open(&self, _device: Device) -> Result<Box<dyn RestoreBackend>, InferenceError> {
            Ok(Box::new(SlowBackend { delay: self.delay }))
        }
    }

    struct PanicBackend;

    impl RestoreBackend for PanicBackend {
        fn restore(
            &self,
            _channels: &[Vec<f32>],
            _settings: &RestoreSettings,
            _progress: &mut dyn FnMut(RestoreProgress),
            _cancel: &AtomicBool,
        ) -> Result<RestoreOutcome, InferenceError> {
            panic!("fake backend panic for lane T");
        }
    }

    struct PanicOpener;

    impl BackendOpener for PanicOpener {
        fn gpu_available(&self) -> bool {
            false
        }
        fn open(&self, _device: Device) -> Result<Box<dyn RestoreBackend>, InferenceError> {
            Ok(Box::new(PanicBackend))
        }
    }

    fn wait_for<F: FnMut() -> bool>(what: &str, mut done: F) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            if done() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("timed out waiting for {what}");
    }

    fn batch_item(input_dir: &Path, input_path: &Path) -> BatchItemInput {
        BatchItemInput {
            input_root: input_dir.to_string_lossy().into_owned(),
            input_path: input_path.to_string_lossy().into_owned(),
            restore_enabled: true,
        }
    }

    fn setup_batch_workspace(label: &str) -> (TempWorkspace, PathBuf, PathBuf) {
        let work = TempWorkspace::new(label);
        let input_dir = work.dir("input");
        let output_dir = work.dir("output");
        fs::copy(fixture_wav(), input_dir.join("song.wav")).expect("copy fixture");
        (work, input_dir, output_dir)
    }

    #[test]
    fn settings_reject_unknown_keys_and_bad_values_with_a_typed_error() {
        let work = TempWorkspace::new("settings");
        let service = service_in(&work);

        let unknown = serde_json::json!({ "bogus_key": 1 });
        let error = service
            .set_settings(unknown.as_object().expect("object"))
            .expect_err("unknown key must fail");
        assert_eq!(error.code, ErrorCode::InvalidSettings);
        assert!(!error.message.is_empty());
        assert!(error.detail.contains("bogus_key"), "detail: {}", error.detail);
        assert!(!error.message.contains("bogus_key"), "message must stay plain: {}", error.message);
        assert!(!error.message.contains("unknown field"), "message must not be raw serde text");

        let bad_format = serde_json::json!({ "output_format": "mp3" });
        let error = service
            .set_settings(bad_format.as_object().expect("object"))
            .expect_err("bad format must fail");
        assert_eq!(error.code, ErrorCode::InvalidSettings);
        assert!(error.detail.contains("output_format"), "detail: {}", error.detail);

        let bad_type = serde_json::json!({ "restore_default": "yes" });
        let error = service
            .set_settings(bad_type.as_object().expect("object"))
            .expect_err("bad type must fail");
        assert_eq!(error.code, ErrorCode::InvalidSettings);

        let good = serde_json::json!({ "output_format": "wav", "restore_default": false });
        let view = service
            .set_settings(good.as_object().expect("object"))
            .expect("good patch applies");
        assert_eq!(view.output_format, "wav");
        assert!(!view.restore_default);
        assert_eq!(view.device, "auto");
        assert!(view.volume_matching);
        assert_eq!(view.output_folder, None);
    }

    #[test]
    fn settings_survive_a_new_service_on_the_same_database() {
        let work = TempWorkspace::new("settings-persist");
        let first = service_in(&work);
        let patch = serde_json::json!({ "device": "cpu", "volume_matching": false });
        first
            .set_settings(patch.as_object().expect("object"))
            .expect("patch applies");
        let second = service_in(&work);
        let view = second.get_settings().expect("settings read");
        assert_eq!(view.device, "cpu");
        assert!(!view.volume_matching);
    }

    #[test]
    fn output_folder_check_passes_a_usable_folder_and_leaves_no_file() {
        let work = TempWorkspace::new("outfolder");
        let folder = work.dir("out");
        let view = check_output_folder(&folder).expect("usable folder passes");
        assert_eq!(view.path, folder.to_string_lossy().into_owned());
        assert!(view.ok);
        assert_eq!(fs::read_dir(&folder).expect("read dir").count(), 0, "probe file must be gone");
    }

    #[test]
    fn output_folder_check_rejects_missing_and_file_paths() {
        let work = TempWorkspace::new("outfolder-bad");
        let missing = work.root.join("missing");
        let error = check_output_folder(&missing).expect_err("missing folder must fail");
        assert_eq!(error.code, ErrorCode::OutputFolderInvalid);

        let file = work.root.join("a-file.txt");
        fs::write(&file, b"x").expect("write file");
        let error = check_output_folder(&file).expect_err("file path must fail");
        assert_eq!(error.code, ErrorCode::OutputFolderInvalid);
    }

    #[test]
    fn bridge_paths_reject_empty_and_nul_text() {
        let error = parse_bridge_path("").expect_err("empty path must fail");
        assert_eq!(error.code, ErrorCode::InvalidPath);
        let error = parse_bridge_path("a\u{0}b.wav").expect_err("NUL path must fail");
        assert_eq!(error.code, ErrorCode::InvalidPath);
        let ok = parse_bridge_path("some/dir/song.wav").expect("normal path parses");
        assert_eq!(ok, PathBuf::from("some/dir/song.wav"));
    }

    #[test]
    fn history_pages_read_newest_first_with_a_total() {
        let work = TempWorkspace::new("history");
        {
            let store = Store::open(work.db_path()).expect("store opens");
            for index in 1..=3 {
                store
                    .insert_history(&HistoryRow {
                        input_path: format!("in{index}.wav"),
                        input_sha256: Some(format!("hash{index}")),
                        output_path: Some(format!("out{index}.flac")),
                        verdict: Some(Verdict::Restore),
                        settings: None,
                        provenance: None,
                        result: HistoryResult::Restored,
                        recorded_at: 100 + index,
                    })
                    .expect("history row inserts");
            }
        }
        let service = service_in(&work);
        let page = service.list_history(2, 0).expect("first page");
        assert_eq!(page.total, 3);
        assert_eq!(page.rows.len(), 2);
        assert_eq!(page.rows[0].input_path, "in3.wav");
        assert_eq!(page.rows[1].input_path, "in2.wav");
        let page2 = service.list_history(2, 2).expect("second page");
        assert_eq!(page2.rows.len(), 1);
        assert_eq!(page2.rows[0].input_path, "in1.wav");
        assert_eq!(page2.rows[0].result, "restored");
        assert_eq!(page2.rows[0].verdict.as_deref(), Some("restore"));
    }

    #[test]
    fn batch_store_failure_maps_to_its_own_code() {
        let report = melomae_core::pipeline::BatchReport {
            outcomes: Vec::new(),
            store_failure: Some(melomae_core::pipeline::StoreFailure {
                job_id: 7,
                error: "database is gone".to_string(),
            }),
        };
        let view = batch_report_view(report);
        let failure = view.store_failure.expect("store failure reaches the page");
        assert_eq!(failure.code, ErrorCode::BatchStoreFailed);
        assert!(failure.detail.contains('7'), "detail: {}", failure.detail);
        assert!(failure.detail.contains("database is gone"), "detail: {}", failure.detail);
        assert!(!failure.message.contains("database is gone"), "message stays plain");
    }

    #[test]
    fn verdict_comes_from_the_stored_triage_row_only() {
        let work = TempWorkspace::new("verdict");
        let input_dir = work.dir("input");
        let input_path = input_dir.join("song.wav");
        fs::write(&input_path, b"fake").expect("write placeholder");
        let service = service_in(&work);
        {
            let store = service.store.lock().expect("store lock");
            store
                .upsert_triage_item(&TriageItem {
                    path: input_path.to_string_lossy().into_owned(),
                    size_bytes: 4,
                    modified_at: 1,
                    analysis_version: 1,
                    container: None,
                    codec: None,
                    bitrate_kbps: None,
                    sample_rate_hz: None,
                    bit_depth: None,
                    duration_seconds: None,
                    spectral_cutoff_hz: None,
                    verdict: Verdict::SuspectLossless,
                    reason: None,
                    scanned_at: 1,
                })
                .expect("triage row inserts");
        }
        let prepared = service
            .prepare_batch_items(&[batch_item(&input_dir, &input_path)])
            .expect("items prepare");
        assert_eq!(prepared[0].verdict, Some(Verdict::SuspectLossless));

        let missing_row_path = input_dir.join("other.wav");
        fs::write(&missing_row_path, b"fake").expect("write placeholder");
        let prepared = service
            .prepare_batch_items(&[batch_item(&input_dir, &missing_row_path)])
            .expect("items prepare without a row");
        assert_eq!(prepared[0].verdict, None);
    }

    #[test]
    fn batch_item_with_a_missing_file_fails_before_any_row() {
        let work = TempWorkspace::new("missing-item");
        let input_dir = work.dir("input");
        let service = service_in(&work);
        let ghost = input_dir.join("ghost.wav");
        let error = service
            .prepare_batch_items(&[batch_item(&input_dir, &ghost)])
            .expect_err("missing input must fail in the bridge");
        assert_eq!(error.code, ErrorCode::InvalidPath);
        assert_eq!(service.list_jobs().expect("jobs read").len(), 0);
    }

    fn set_output_folder(service: &BridgeService, folder: &Path) {
        let patch = serde_json::json!({ "output_folder": folder.to_string_lossy().into_owned() });
        service
            .set_settings(patch.as_object().expect("object"))
            .expect("output folder saves");
    }

    fn finished_batch(sink: &CollectSink) -> Option<BatchReportView> {
        let events = sink.events();
        events.iter().find_map(|event| match &event.payload {
            BridgeEventPayload::BatchFinished { report } => Some(report.clone()),
            _ => None,
        })
    }

    #[test]
    fn settings_write_answers_fast_during_a_slow_batch_and_second_start_fails() {
        let (work, input_dir, output_dir) = setup_batch_workspace("slow-batch");
        let service = service_in(&work);
        set_output_folder(&service, &output_dir);
        let sink = Arc::new(CollectSink::default());
        let input_path = input_dir.join("song.wav");
        let ack = service
            .start_batch_with_opener(
                vec![batch_item(&input_dir, &input_path)],
                Arc::new(SlowOpener { delay: Duration::from_millis(1500) }),
                sink.clone(),
            )
            .expect("batch starts");
        assert!(ack.attempt_id >= 1);

        let second = service.start_batch_with_opener(
            vec![batch_item(&input_dir, &input_path)],
            Arc::new(SlowOpener { delay: Duration::from_millis(10) }),
            sink.clone(),
        );
        assert_eq!(
            second.expect_err("second start must fail").code,
            ErrorCode::BatchAlreadyRunning
        );

        let patch = serde_json::json!({ "output_format": "wav" });
        let started = Instant::now();
        service
            .set_settings(patch.as_object().expect("object"))
            .expect("settings write during batch");
        let elapsed = started.elapsed();
        assert!(elapsed < Duration::from_millis(100), "settings write took {elapsed:?}");

        wait_for("batch finished event", || finished_batch(&sink).is_some());
        let report = finished_batch(&sink).expect("finished report");
        assert_eq!(report.outcomes.len(), 1);
        assert_eq!(report.outcomes[0].result, "restored");
        assert!(report.store_failure.is_none());
    }

    #[test]
    fn worker_panic_frees_the_slot_and_the_next_start_recovers_the_row() {
        let (work, input_dir, output_dir) = setup_batch_workspace("panic-batch");
        let service = service_in(&work);
        set_output_folder(&service, &output_dir);
        let input_path = input_dir.join("song.wav");

        let sink = Arc::new(CollectSink::default());
        service
            .start_batch_with_opener(
                vec![batch_item(&input_dir, &input_path)],
                Arc::new(PanicOpener),
                sink.clone(),
            )
            .expect("batch starts");
        wait_for("worker failed event", || {
            sink.events().iter().any(|event| {
                matches!(&event.payload, BridgeEventPayload::Failed { error } if error.code == ErrorCode::WorkerFailed)
            })
        });
        let jobs = service.list_jobs().expect("jobs read");
        assert_eq!(jobs.len(), 1);
        let panicked_job_id = jobs[0].id;
        assert_eq!(jobs[0].state, "restoring", "panic leaves the row active");

        let state = service.get_app_state().expect("state after panic");
        assert!(!state.recovery_pending, "state read runs pending recovery");
        let pending_ids: Vec<i64> = state.pending_jobs.iter().map(|job| job.id).collect();
        assert_eq!(pending_ids, vec![panicked_job_id], "recovered row is queued again");

        let sink2 = Arc::new(CollectSink::default());
        service
            .start_batch_with_opener(
                vec![batch_item(&input_dir, &input_path)],
                Arc::new(SlowOpener { delay: Duration::from_millis(30) }),
                sink2.clone(),
            )
            .expect("next batch starts after panic");
        wait_for("second batch finished", || finished_batch(&sink2).is_some());
        let jobs = service.list_jobs().expect("jobs read");
        let old = jobs.iter().find(|job| job.id == panicked_job_id).expect("old row kept");
        assert_eq!(old.state, "queued");
    }

    #[test]
    fn scan_runs_on_a_worker_and_reports_the_empty_folder() {
        let work = TempWorkspace::new("scan");
        let empty = work.dir("music");
        let service = service_in(&work);
        let sink = Arc::new(CollectSink::default());
        let ack = service
            .start_scan(vec![empty.to_string_lossy().into_owned()], sink.clone())
            .expect("scan starts");
        assert!(ack.attempt_id >= 1);
        wait_for("scan finished event", || {
            sink.events().iter().any(|event| {
                matches!(&event.payload, BridgeEventPayload::ScanFinished { .. })
            })
        });
        let report = sink.events().iter().find_map(|event| match &event.payload {
            BridgeEventPayload::ScanFinished { report } => Some(report.clone()),
            _ => None,
        });
        let report = report.expect("scan report");
        assert_eq!(report.scanned, 0);
        assert!(!report.cancelled);
    }

    #[test]
    fn second_scan_start_fails_while_a_scan_holds_the_slot() {
        let work = TempWorkspace::new("scan-slot");
        let service = service_in(&work);
        let folder = work.dir("music");
        {
            let mut slot = service.scan_slot.lock().expect("scan slot");
            let hub = Arc::new(EventHub::new(99));
            *slot = Some(RunningScan {
                hub,
                cancel: Arc::new(AtomicBool::new(false)),
                attempt_id: 99,
            });
        }
        let sink = Arc::new(CollectSink::default());
        let error = service
            .start_scan(vec![folder.to_string_lossy().into_owned()], sink)
            .expect_err("second scan must fail");
        assert_eq!(error.code, ErrorCode::ScanAlreadyRunning);
    }

    struct NoCudaProbe;

    impl melomae_core::cuda_download::CudaProbe for NoCudaProbe {
        fn probe(&self) -> Option<melomae_core::cuda_download::CudaDevice> {
            None
        }
    }

    #[test]
    fn cuda_download_needs_stored_acceptance_and_a_declined_choice_means_cpu() {
        let work = TempWorkspace::new("cuda");
        let service = service_in(&work);
        let sink = Arc::new(CollectSink::default());

        let state = service.get_cuda_state().expect("cuda state");
        assert_eq!(state.consent, "not_asked");
        assert!(!state.agreements.is_empty());
        assert!(state.agreements.iter().all(|a| a.url.starts_with("https://")));

        let error = service
            .start_cuda_download_with_probe(sink.clone(), Arc::new(NoCudaProbe))
            .expect_err("download without acceptance must fail");
        assert_eq!(error.code, ErrorCode::CudaConsentRequired);

        let declined = service.set_cuda_consent(false).expect("decline records");
        assert_eq!(declined.consent, "declined");
        let error = service
            .start_cuda_download_with_probe(sink.clone(), Arc::new(NoCudaProbe))
            .expect_err("declined download must fail");
        assert_eq!(error.code, ErrorCode::CudaConsentRequired);

        let accepted = service.set_cuda_consent(true).expect("accept records");
        assert_eq!(accepted.consent, "accepted");
        service
            .start_cuda_download_with_probe(sink.clone(), Arc::new(NoCudaProbe))
            .expect("download starts after acceptance");
        wait_for("cuda finished event", || {
            sink.events().iter().any(|event| {
                matches!(&event.payload, BridgeEventPayload::CudaFinished { .. })
            })
        });
        let outcome = sink.events().iter().find_map(|event| match &event.payload {
            BridgeEventPayload::CudaFinished { outcome } => Some(outcome.clone()),
            _ => None,
        });
        let outcome = outcome.expect("cuda outcome");
        assert_eq!(outcome.kind, "use_cpu");
        assert_eq!(outcome.reason.as_deref(), Some("no_cuda_device"));
    }

    fn progress_payload(chunk: usize, stage: &str) -> BridgeEventPayload {
        BridgeEventPayload::BatchProgress {
            event: PipelineEventView {
                job_id: 9,
                stage: stage.to_string(),
                chunk: Some(chunk),
                chunks: Some(10),
                channel: Some(0),
                eta_seconds: None,
                message: None,
            },
        }
    }

    #[test]
    fn coalescer_holds_progress_and_flushes_the_last_one_on_a_stage_change() {
        let hub = EventHub::new(3);
        let sink = Arc::new(CollectSink::default());
        hub.add_sink(sink.clone());
        for chunk in 0..5 {
            hub.emit(Some(9), "restoring", progress_payload(chunk, "restoring"));
        }
        hub.emit(Some(9), "encoding", progress_payload(5, "encoding"));
        let events = sink.events();
        let chunks: Vec<Option<usize>> = events
            .iter()
            .filter_map(|event| match &event.payload {
                BridgeEventPayload::BatchProgress { event } => Some(event.chunk),
                _ => None,
            })
            .collect();
        assert_eq!(chunks, vec![Some(0), Some(4), Some(5)], "first, last held, then stage change");
        let seqs: Vec<i64> = events.iter().map(|event| event.seq).collect();
        assert!(seqs.windows(2).all(|pair| pair[1] > pair[0]), "seq rises: {seqs:?}");

        let late = Arc::new(CollectSink::default());
        hub.add_sink(late.clone());
        let replayed = late.events();
        assert!(!replayed.is_empty(), "attach replays the latest event of each stage");
        assert!(replayed.iter().any(|event| event.stage == "encoding"));
    }

    #[test]
    fn recovery_gate_runs_the_recovery_once_for_many_callers() {
        let gate = RecoveryGate::new();
        let calls = Arc::new(AtomicUsize::new(0));
        let view = RecoveryView {
            requeued: 2,
            repaired: 1,
            removed_temporaries: Vec::new(),
        };
        let mut handles = Vec::new();
        for _ in 0..4 {
            let gate = gate.clone_gate();
            let calls = calls.clone();
            let view = view.clone();
            handles.push(std::thread::spawn(move || {
                gate.ensure(|| {
                    calls.fetch_add(1, Ordering::Relaxed);
                    std::thread::sleep(Duration::from_millis(50));
                    Ok(view)
                })
                .expect("recovery succeeds")
            }));
        }
        for handle in handles {
            handle.join().expect("caller thread");
        }
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn runtime_pick_prefers_a_finished_cuda_install() {
        let work = TempWorkspace::new("runtime-pick");
        let exe_runtime = work.root.join("exe").join(runtime_library_name());
        let cuda_lib = work.dir("cuda-lib");
        assert_eq!(pick_runtime_path(&exe_runtime, Some(&cuda_lib)), exe_runtime);
        fs::write(cuda_lib.join(runtime_library_name()), b"fake").expect("fake runtime");
        assert_eq!(
            pick_runtime_path(&exe_runtime, Some(&cuda_lib)),
            cuda_lib.join(runtime_library_name())
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    fn model_override_from_the_environment_works_in_debug_builds() {
        let work = TempWorkspace::new("env-model");
        let overridden = work.root.join("custom-model.onnx");
        fs::write(&overridden, b"fake").expect("write fake model");
        std::env::set_var("MELOMAE_MODEL", &overridden);
        let resolved = resolve_model_path(&work.dir("exe"));
        std::env::remove_var("MELOMAE_MODEL");
        assert_eq!(resolved, overridden);
    }

    #[cfg(any(windows, unix))]
    #[test]
    fn core_scan_stores_a_lossy_path_for_a_non_unicode_name() {
        // Characterization proof for lane T point 7. The core stores
        // to_string_lossy text (triage/mod.rs:197), so a file whose name is
        // not valid Unicode gets a row with a different path. The bridge
        // must not edit the core for this. It only refuses whole batch
        // items whose text path is not an existing file.
        let work = TempWorkspace::new("nonunicode");
        let music = work.dir("music");
        let original = non_unicode_wav_path(&music);
        assert!(original.to_str().is_none(), "fixture name must not be valid Unicode");
        fs::write(&original, b"not audio").expect("create non-Unicode file");

        let store = Store::open(work.db_path()).expect("store opens");
        let cancelled = AtomicBool::new(false);
        let mut sink = |_: melomae_core::triage::ScanProgress| {};
        let report = melomae_core::triage::scan_roots(
            &store,
            &[music.clone()],
            &mut sink,
            &cancelled,
        )
        .expect("scan completes");
        assert_eq!(report.scanned, 1);
        let rows = store.triage_items().expect("rows read");
        assert_eq!(rows.len(), 1);
        assert!(
            rows[0].path.contains('\u{FFFD}'),
            "stored path must show the lossy replacement: {:?}",
            rows[0].path
        );
        assert_ne!(Path::new(&rows[0].path), original.as_path());
        assert!(!Path::new(&rows[0].path).exists(), "the stored path is a different path");
    }

    #[cfg(windows)]
    fn non_unicode_wav_path(dir: &Path) -> PathBuf {
        use std::ffi::OsString;
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        let mut wide: Vec<u16> = dir.as_os_str().encode_wide().collect();
        if !wide.ends_with(&[u16::from(b'\\')]) {
            wide.push(u16::from(b'\\'));
        }
        wide.push(0xD800);
        wide.extend(".wav".encode_utf16());
        PathBuf::from(OsString::from_wide(&wide))
    }

    #[cfg(unix)]
    fn non_unicode_wav_path(dir: &Path) -> PathBuf {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;
        let mut bytes = dir.as_os_str().as_encoded_bytes().to_vec();
        bytes.push(u16::from(b'/') as u8);
        bytes.extend_from_slice(b"bad\xff.wav");
        PathBuf::from(OsString::from_vec(bytes))
    }

    #[test]
    fn process_start_id_is_stable_within_one_service() {
        let work = TempWorkspace::new("process-id");
        let service = service_in(&work);
        let first = service.process_start_id();
        assert!(first > 0);
        assert_eq!(first, service.process_start_id());
        let state = service.get_app_state().expect("state reads");
        assert_eq!(state.process_start_id, first);
    }

    #[test]
    fn attempt_ids_rise_within_one_process() {
        let work = TempWorkspace::new("attempts");
        let folder = work.dir("music");
        let service = service_in(&work);
        let sink = Arc::new(CollectSink::default());
        let first = service
            .start_scan(vec![folder.to_string_lossy().into_owned()], sink.clone())
            .expect("first scan");
        wait_for("first scan finished", || {
            sink.events().iter().any(|event| matches!(&event.payload, BridgeEventPayload::ScanFinished { .. }))
        });
        let second = service
            .start_scan(vec![folder.to_string_lossy().into_owned()], sink.clone())
            .expect("second scan");
        assert!(second.attempt_id > first.attempt_id);
        wait_for("second scan finished", || {
            sink.events()
                .iter()
                .filter(|event| matches!(&event.payload, BridgeEventPayload::ScanFinished { .. }))
                .count()
                >= 2
        });
    }
}


