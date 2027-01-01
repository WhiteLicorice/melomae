// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
//! Bridge types and errors (ticket 18).

use melomae_core::pipeline::PipelineError;
use melomae_core::store::StoreError;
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
    /// A batch file has no triage row from a scan.
    NotScanned,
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
    /// The job exists but does not run now.
    JobNotRunning,
    /// The job has no output path in the store.
    JobNoOutput,
    /// The output path of the job names no existing file.
    JobOutputGone,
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
    /// The Microsoft Visual C++ runtime that ONNX Runtime needs is missing or too old.
    SystemRuntimeMissing,
    /// A worker thread panicked. The next start recovers first.
    WorkerFailed,
    /// The user cancelled this operation. Events carry this code only.
    Cancelled,
    /// The setup speed benchmark did not finish.
    BenchmarkFailed,
    /// The model file does not match the pinned hash.
    ModelHashMismatch,
    /// The setup speed benchmark already runs.
    BenchmarkRunning,
    /// Melomae is restarting now.
    RestartRunning,
    /// The link or the notice file is not available.
    LinkUnavailable,
    /// No NVIDIA GPU reports a CUDA device on this computer.
    NoNvidiaGpu,
    /// An unexpected failure with no narrower code.
    Internal,
    /// The input file of a compare is missing.
    CompareInputMissing,
    /// The input file changed since the restore the compare belongs to.
    CompareInputChanged,
    /// The output file of a compare is missing.
    CompareOutputMissing,
    /// The compare pair is too long for the memory budget. The message
    /// names the longest compare this machine holds.
    CompareTooLong,
    /// One file of a compare pair cannot be decoded.
    CompareDecodeFailed,
    /// The job only encoded the file. It holds no restored version.
    CompareEncodeOnly,
    /// The job of a compare has not finished.
    CompareNotFinished,
    /// The history row of a compare holds no restored version.
    CompareNotRestored,
    /// No output sound device is available for the compare player.
    CompareNoDevice,
    /// No compare session is open.
    CompareNoSession,
    /// A blind listening session is running. The normal version
    /// select and the volume matching switch stay off until it ends.
    CompareBlindActive,
    /// No blind listening session is running.
    CompareNotBlind,
    /// No history row has the requested ID.
    HistoryNotFound,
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
        ErrorCode::CudaFailed => "The CUDA setup did not finish. Try the setup again.",
        ErrorCode::NotScanned => {
            "That file has not been scanned yet. Scan its folder first, then start the batch again."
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
        ErrorCode::JobNotRunning => {
            "That job is not running now. Refresh the queue to see its state."
        }
        ErrorCode::JobNoOutput => {
            "That job has no output file. Start a new batch for the file."
        }
        ErrorCode::JobOutputGone => {
            "The output file of that job is gone. Start the batch again to write it again."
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
        ErrorCode::ScanFailed => "The scan did not finish. Start the scan again.",
        ErrorCode::ModelMissing => {
            "The Apollo model file is missing. Reinstall Melomae to restore it."
        }
        ErrorCode::RuntimeMissing => {
            "The ONNX Runtime file is missing. Reinstall Melomae to restore it."
        }
        ErrorCode::SystemRuntimeMissing => {
            "The Microsoft Visual C++ runtime is missing or too old."
        }
        ErrorCode::WorkerFailed => {
            "Part of Melomae stopped unexpectedly. Start the batch again."
        }
        ErrorCode::Cancelled => "The operation was cancelled.",
        ErrorCode::BenchmarkFailed => {
            "The speed benchmark did not finish. Try again, or continue with the setup."
        }
        ErrorCode::BenchmarkRunning => {
            "The speed benchmark is already running. Wait for it to finish or cancel it first."
        }
        ErrorCode::RestartRunning => "Melomae is restarting. Wait a moment.",
        ErrorCode::ModelHashMismatch => {
            "The model file does not match the pinned version. Download the model again, or reinstall Melomae."
        }
        ErrorCode::NoNvidiaGpu => {
            "No NVIDIA GPU was found on this computer. Melomae cannot use the CUDA download here."
        }
        ErrorCode::LinkUnavailable => {
            "That link or file is not available. Check that a browser is installed, or reinstall Melomae to restore the file."
        }
        ErrorCode::Internal => "Something went wrong in Melomae. Try again.",
        ErrorCode::CompareInputMissing => {
            "The source file of that restore is gone. Melomae cannot play a compare without it."
        }
        ErrorCode::CompareInputChanged => {
            "The source file changed since that restore. Melomae cannot compare against a different file."
        }
        ErrorCode::CompareOutputMissing => {
            "The restored file of that restore is gone. Run the restore again to compare."
        }
        ErrorCode::CompareTooLong => "That recording is too long to compare here.",
        ErrorCode::CompareDecodeFailed => {
            "Melomae cannot read one of those files. Open the file in another player to check it."
        }
        ErrorCode::CompareEncodeOnly => {
            "That job only converted the file. It has no restored version to compare."
        }
        ErrorCode::CompareNotFinished => {
            "That restore has not finished. A compare is possible after it finishes."
        }
        ErrorCode::CompareNotRestored => {
            "That restore did not finish. There is no restored version to compare."
        }
        ErrorCode::CompareNoDevice => {
            "No output sound device is available. Connect a speaker or headphones and try again."
        }
        ErrorCode::CompareNoSession => "No compare is open. Open a compare first.",
        ErrorCode::CompareBlindActive => {
            "A blind test is running. End the blind test first."
        }
        ErrorCode::CompareNotBlind => "No blind test is running. Start a blind test first.",
        ErrorCode::HistoryNotFound => {
            "Melomae cannot find that history row. Refresh the history and try again."
        }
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

    /// A refused output folder. The message holds the folder text
    /// that names the folder and says what to do. The detail holds
    /// the system text only when it says more than the message.
    /// Empty or repeated text holds no detail, so the page shows
    /// no Details disclosure for it. Ticket 41.
    pub fn folder_refusal(code: ErrorCode, message: impl Into<String>, system_text: &str) -> Self {
        let message = message.into();
        let detail = if system_text.trim().is_empty() || system_text == message {
            String::new()
        } else {
            system_text.to_string()
        };
        Self {
            code,
            message,
            detail,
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

    /// A store failure on a command that only reads. The code and
    /// the detail stay as in [`CommandError::from_store`]. A generic
    /// store failure reads as a failed read, not a failed save.
    pub fn from_store_read(error: StoreError) -> Self {
        let mut mapped = Self::from_store(error);
        if mapped.code == ErrorCode::StoreError {
            mapped.message =
                "Melomae could not read its database. Close other copies of Melomae and try again."
                    .to_string();
        }
        mapped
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

/// Which kind of run one envelope belongs to. Every hub stamps its kind
/// on every envelope it sends, so the reducer never guesses a stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum RunKind {
    /// A triage scan.
    Scan,
    /// A job batch.
    Batch,
    /// A CUDA download.
    Cuda,
    /// The setup speed test.
    Benchmark,
}

/// The stage word of one event. Pipeline stages and run endings share
/// this one type. Terminal events use finished or failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum EventStage {
    /// Reading the source file.
    Decoding,
    /// Running the Apollo model.
    Restoring,
    /// Writing the output file.
    Encoding,
    /// Copying tags.
    Tagging,
    /// The job ended well.
    Done,
    /// The job or run failed.
    Failed,
    /// The job or run was cancelled.
    Cancelled,
    /// The job skipped.
    Skipped,
    /// The run ended. The payload carries the report or the outcome.
    Finished,
    /// The scan walks folders.
    Scanning,
    /// The CUDA download runs.
    Downloading,
}

impl EventStage {
    /// The snake_case word of this stage, for hub keys.
    pub fn as_str(&self) -> &'static str {
        match self {
            EventStage::Decoding => "decoding",
            EventStage::Restoring => "restoring",
            EventStage::Encoding => "encoding",
            EventStage::Tagging => "tagging",
            EventStage::Done => "done",
            EventStage::Failed => "failed",
            EventStage::Cancelled => "cancelled",
            EventStage::Skipped => "skipped",
            EventStage::Finished => "finished",
            EventStage::Scanning => "scanning",
            EventStage::Downloading => "downloading",
        }
    }
}

/// The output format word of the settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum OutputFormatView {
    /// FLAC files.
    Flac,
    /// WAV files.
    Wav,
    /// MP3 files.
    Mp3,
    /// Ogg Vorbis files.
    Ogg,
    /// Opus files.
    Opus,
}

impl OutputFormatView {
    /// The stored word of this format.
    pub fn as_str(&self) -> &'static str {
        match self {
            OutputFormatView::Flac => "flac",
            OutputFormatView::Wav => "wav",
            OutputFormatView::Mp3 => "mp3",
            OutputFormatView::Ogg => "ogg",
            OutputFormatView::Opus => "opus",
        }
    }

    /// The core output format.
    pub fn as_core(&self) -> melomae_core::encode::OutputFormat {
        match self {
            OutputFormatView::Flac => melomae_core::encode::OutputFormat::Flac,
            OutputFormatView::Wav => melomae_core::encode::OutputFormat::Wav,
            OutputFormatView::Mp3 => melomae_core::encode::OutputFormat::Mp3,
            OutputFormatView::Ogg => melomae_core::encode::OutputFormat::Vorbis,
            OutputFormatView::Opus => melomae_core::encode::OutputFormat::Opus,
        }
    }
}

/// The configured device word. Auto picks the GPU when one can start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum DeviceSetting {
    /// GPU when available, else CPU.
    Auto,
    /// CPU only.
    Cpu,
    /// GPU with CPU fallback per file.
    Gpu,
}

impl DeviceSetting {
    /// The stored word of this device setting.
    pub fn as_str(&self) -> &'static str {
        match self {
            DeviceSetting::Auto => "auto",
            DeviceSetting::Cpu => "cpu",
            DeviceSetting::Gpu => "gpu",
        }
    }
}

/// The configured theme word. System follows the computer theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum ThemeSetting {
    /// Follow the computer theme.
    System,
    /// Always use the light theme.
    Light,
    /// Always use the dark theme.
    Dark,
}

impl ThemeSetting {
    /// The stored word of this theme setting.
    pub fn as_str(&self) -> &'static str {
        match self {
            ThemeSetting::System => "system",
            ThemeSetting::Light => "light",
            ThemeSetting::Dark => "dark",
        }
    }
}

/// The triage verdict word. Task 24 maps each word to a plain label.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "kebab-case")]
pub enum VerdictView {
    /// Below the high-bitrate cutoff. Restore gains the most.
    Restore,
    /// At or above the high-bitrate cutoff. Restore gains little.
    LowBenefit,
    /// Below the suspect cutoff in a lossless file. The source may
    /// already hold restored audio.
    SuspectLossless,
    /// At or above the suspect cutoff in a lossless file. Nothing to restore.
    Lossless,
    /// The probe could not read the file.
    Unreadable,
}

/// The job state word of the store.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum JobStateView {
    /// Waiting to run.
    Queued,
    /// The restore runs.
    Restoring,
    /// The encode runs.
    Encoding,
    /// Tags copy.
    Tagging,
    /// Ended well.
    Done,
    /// Ended with a failure.
    Failed,
    /// Cancelled by the user.
    Cancelled,
}

/// The ending word of one history row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum HistoryResultView {
    /// The output file was written.
    Restored,
    /// The job skipped by rule.
    Skipped,
    /// The job failed.
    Failed,
}

/// The ending word of one job outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum JobResultView {
    /// The output file was written.
    Restored,
    /// The job skipped by rule.
    Skipped,
    /// The job failed.
    Failed,
    /// The user cancelled the job.
    Cancelled,
}

/// The CUDA consent word of the store.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum ConsentView {
    /// No answer recorded yet.
    NotAsked,
    /// The user accepted the NVIDIA terms.
    Accepted,
    /// The user declined. The CPU runs and nothing downloads.
    Declined,
}

/// The ending kind of one CUDA setup run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum EnsureKindView {
    /// Libraries are installed.
    Ready,
    /// Jobs run on the CPU.
    UseCpu,
}

/// Why a CUDA setup run ended on the CPU.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum UseCpuReasonView {
    /// The user declined the NVIDIA terms.
    Declined,
    /// No CUDA GPU responded.
    NoCudaDevice,
    /// The driver is older than the pinned build needs.
    DriverTooOld,
    /// The GPU compute capability is too old.
    UnsupportedComputeCapability,
}

/// The stage word of one download progress report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum DownloadStageView {
    /// Bytes arrive.
    Downloading,
    /// Hashes check.
    Verifying,
    /// Archives unpack.
    Extracting,
}

/// The kind word of one scan progress report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum ScanProgressKindView {
    /// The walk found more files.
    Found,
    /// The walk visits files.
    Visiting,
}

/// One settings write from the page. Every field is optional. Unknown
/// keys land in `extra` so the bridge can refuse them with a typed error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct SettingsPatch {
    /// The default output folder as text.
    pub output_folder: Option<String>,
    /// One of flac, wav, mp3, ogg, or opus.
    pub output_format: Option<OutputFormatView>,
    /// The remembered MP3 bitrate in kb/s: 128, 192, 256, or 320.
    pub mp3_bitrate: Option<u32>,
    /// The remembered Ogg Vorbis bitrate in kb/s: 128, 192, 256, 320, or 500.
    pub ogg_bitrate: Option<u32>,
    /// The remembered Opus bitrate in kb/s: 128, 192, 256, or 320.
    pub opus_bitrate: Option<u32>,
    /// Whether a new batch restores by default.
    pub restore_default: Option<bool>,
    /// One of auto, cpu, or gpu.
    pub device: Option<DeviceSetting>,
    /// Whether the compare player matches volume by default.
    pub volume_matching: Option<bool>,
    /// One of system, light, or dark.
    pub theme: Option<ThemeSetting>,
    /// Any other key the page sent. The bridge refuses these keys.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// The saved settings as the page reads them. Numbers and words only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct SettingsView {
    /// The default output folder as text, or null before the first run sets one.
    pub output_folder: Option<String>,
    /// One of flac, wav, mp3, ogg, or opus. The default is flac.
    pub output_format: OutputFormatView,
    /// The remembered MP3 bitrate in kb/s. The default is 320.
    pub mp3_bitrate: u32,
    /// The remembered Ogg Vorbis bitrate in kb/s. The default is 320.
    pub ogg_bitrate: u32,
    /// The remembered Opus bitrate in kb/s. The default is 256.
    pub opus_bitrate: u32,
    /// Whether a new batch restores by default. The default is true.
    pub restore_default: bool,
    /// One of auto, cpu, or gpu. The default is auto.
    pub device: DeviceSetting,
    /// Whether the compare player matches volume by default. The default is true.
    pub volume_matching: bool,
    /// One of system, light, or dark. The default is system.
    pub theme: ThemeSetting,
    /// Stored keys whose saved word was not valid. The view falls back to
    /// the default for each. The settings screen shows a repair hint.
    pub invalid_keys: Vec<String>,
}

/// Why one output folder check failed. The page switches on this value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum OutputFolderReason {
    /// The folder does not exist.
    Missing,
    /// The path is a file, not a folder.
    NotAFolder,
    /// Melomae cannot write in the folder.
    NoWriteAccess,
    /// The drive of the folder is not there.
    DriveMissing,
    /// The disk is full.
    DiskFull,
    /// The probe file could not be removed.
    CleanupFailed,
}

impl OutputFolderReason {
    /// The command error code for a refused save or batch start.
    pub fn error_code(self) -> ErrorCode {
        match self {
            OutputFolderReason::Missing
            | OutputFolderReason::NotAFolder
            | OutputFolderReason::DriveMissing => ErrorCode::OutputFolderInvalid,
            OutputFolderReason::NoWriteAccess
            | OutputFolderReason::DiskFull
            | OutputFolderReason::CleanupFailed => ErrorCode::OutputFolderUnusable,
        }
    }
}

/// The result of one output folder check. A folder problem is a typed
/// answer in this view, not a command error. Ticket 41.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct OutputFolderView {
    /// The folder text the user picked, or the stored folder text.
    pub path: String,
    /// True when Melomae can write in the folder.
    pub ok: bool,
    /// Why the check failed. Null exactly when `ok` is true.
    pub reason: Option<OutputFolderReason>,
    /// One short text that names the folder, says what happened, and
    /// says what to do. The page shows it as the inline error.
    pub message: String,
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
    /// The output format from the output path extension, when the extension names one.
    pub output_format: Option<OutputFormatView>,
    /// The lossy output bitrate in kb/s, when the format takes one. An older Opus job with no
    /// stored choice reads 256.
    pub bitrate_kbps: Option<u32>,
    /// Whether this job restores.
    pub restore_enabled: bool,
    /// The job state word from the store, such as queued or restoring.
    pub state: JobStateView,
    /// The failure text of a failed job, when the store holds one.
    pub error: Option<String>,
    /// Seconds since the Unix epoch when the job row was created.
    pub created_at: i64,
    /// The triage verdict word from the stored row, when the job carries one.
    pub verdict: Option<VerdictView>,
    /// The chunk budget text the pipeline recorded, when it holds one.
    pub settings: Option<String>,
    /// The provenance value stamped into the output, when recorded.
    pub provenance: Option<String>,
    /// Why the job skipped, when it skipped. Since schema 9 the store
    /// holds the reason on the job row. A restarted app reads it here.
    pub skip_reason: Option<String>,
    /// Tag fields the output format could not hold. Since schema 10 the store
    /// holds the list on the job row. A restarted app reads it here.
    pub unsupported_fields: Vec<String>,
    /// Samples the integer format clamped. Since schema 10 the store holds
    /// the count on the job row. A restarted app reads it here.
    pub clamped: usize,
}

/// One triage row as the restore screen reads it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct TriageView {
    /// The stored path text of the file.
    pub path: String,
    /// The folder or file the user added for the scan that wrote this row.
    /// `None` on a row with no stored scan root. The page mirrors outputs
    /// from this root.
    pub scan_root: Option<String>,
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
    pub verdict: VerdictView,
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
    pub verdict: Option<VerdictView>,
    /// The settings text the pipeline recorded.
    pub settings: Option<String>,
    /// The provenance value of the output.
    pub provenance: Option<String>,
    /// One of restored, skipped, or failed.
    pub result: HistoryResultView,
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
    pub configured: DeviceSetting,
    /// True when the runtime in use reports a CUDA provider.
    pub gpu_available: bool,
    /// True when the NVIDIA driver reports at least one CUDA device.
    /// It needs no downloaded library, so it answers before the CUDA
    /// setup runs.
    pub nvidia_gpu: bool,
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

/// One downloaded component that no NVIDIA agreement covers, such as
/// ONNX Runtime. The consent screen names it with its publisher and
/// license.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct OtherComponentView {
    /// The component name without its version.
    pub name: String,
    /// The component version from the download plan.
    pub version: String,
    /// The publisher of the component.
    pub publisher: String,
    /// The license name of the component.
    pub license: String,
}

/// The CUDA setup state: consent, agreements, and the installed library set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct CudaView {
    /// One of not_asked, accepted, or declined.
    pub consent: ConsentView,
    /// The agreement names and links of the pinned download.
    pub agreements: Vec<CudaAgreementView>,
    /// The plan components outside the agreements, with publisher and
    /// license. Built from the download plan.
    pub other_components: Vec<OtherComponentView>,
    /// True when a finished library set sits in the cache.
    pub installed: bool,
    /// The library folder text, when a finished set is installed.
    pub lib_dir: Option<String>,
    /// Sum of the pinned archive sizes not installed yet, in bytes.
    pub download_bytes: Option<u64>,
    /// Free bytes on the drive that holds the CUDA cache folder.
    pub free_disk_bytes: Option<u64>,
    /// True when the consent is accepted, the install is complete, and
    /// this process holds another runtime build than the installed GPU
    /// build. The GPU works after a restart. Otherwise false.
    pub restart_needed: bool,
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
    pub kind: RunKind,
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
    pub running: Vec<RunningView>,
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
    pub stage: EventStage,
    /// The zero-based chunk index, on restore reports only.
    pub chunk: Option<usize>,
    /// The chunk count of the channel, on restore reports only.
    pub chunks: Option<usize>,
    /// The zero-based channel index, on restore reports only.
    pub channel: Option<usize>,
    /// The total channel count of the decoded audio, on restoring
    /// reports after the decode. The screen needs it to compute the
    /// whole file from one channel report.
    pub channels: Option<usize>,
    /// The measured ETA in seconds, when a measurement exists.
    pub eta_seconds: Option<f64>,
    /// A short message for the user, on stage changes and endings.
    pub message: Option<String>,
    /// The device this job opened for its restore. Null until a
    /// backend opened. A fallback event reads null. The next CPU
    /// progress event reads cpu.
    pub device: Option<DeviceSetting>,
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
    pub result: JobResultView,
    /// The failure text, on a failed job. This is detail text, not the message.
    pub error: Option<String>,
    /// Why the job skipped, when it skipped.
    pub skip_reason: Option<String>,
    /// Tag fields the output format could not hold.
    pub unsupported_fields: Vec<String>,
    /// Samples the integer format clamped.
    pub clamped: usize,
    /// The device word that ran the restore, after any fallback.
    pub device: Option<DeviceSetting>,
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
    pub kind: ScanProgressKindView,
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
    pub stage: DownloadStageView,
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
    pub kind: EnsureKindView,
    /// The library folder text, on a ready outcome.
    pub lib_dir: Option<String>,
    /// Why the job runs on the CPU, on a use_cpu outcome.
    pub reason: Option<UseCpuReasonView>,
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

/// One step of the first-run setup, in flow order.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub enum SetupStep {
    /// The Apollo caveat screen.
    Caveat,
    /// The default output folder choice.
    OutputFolder,
    /// The 2 s restore speed benchmark.
    Benchmark,
}

/// The measured restore speed for a 4-minute track, in minutes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct BenchmarkView {
    /// Expected minutes for a 4-minute track on the CPU, one decimal.
    pub cpu_minutes: f64,
    /// Expected minutes for a 4-minute track on the GPU, or null when no GPU can be used.
    pub gpu_minutes: Option<f64>,
    /// A fixed user message when the GPU try failed.
    pub gpu_failed: Option<String>,
    /// A fixed user message when the CPU try failed. Null in stored
    /// results from before this field existed.
    #[serde(default)]
    pub cpu_failed: Option<String>,
    /// ISO 8601 time of the measurement.
    pub measured_at: String,
}

/// One stage of the running benchmark, sent on the command channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub enum BenchmarkStage {
    /// Sessions are opening.
    Opening,
    /// The CPU restore runs.
    Cpu,
    /// The GPU restore runs.
    Gpu,
}

/// The first-run setup state as the page reads it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct SetupView {
    /// Completed setup steps, in flow order.
    pub completed_steps: Vec<SetupStep>,
    /// The last stored benchmark, or null before one finishes.
    pub benchmark: Option<BenchmarkView>,
}

/// One fixed link the setup and About screens open. The page sends no URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub enum LinkId {
    /// The Apollo source repository.
    ApolloSource,
    /// The Apollo model page.
    ApolloModel,
    /// The CC BY-SA 4.0 license text.
    CcBySa4,
    /// The Melomae source repository.
    MelomaeSource,
    /// The Melomae website.
    MelomaeWebsite,
    /// The WhiteLicorice GitHub profile.
    WhiteLicoriceProfile,
    /// The GNU GPL version 3 license text.
    Gpl3,
    /// The Microsoft Visual C++ Redistributable x64 download.
    VcRedist,
    /// The third-party notices file.
    ThirdPartyNotices,
    /// The Apollo model notice file.
    ModelNotice,
    /// The GPL version 3 additional permission file.
    LicenseExceptions,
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
    /// Which kind of run sent this event: scan, batch, or cuda.
    pub run_kind: RunKind,
    /// The attempt ID. Numbers rise within one process.
    pub attempt_id: i64,
    /// The sequence number within this attempt. It only rises.
    pub seq: i64,
    /// The stage word of this event, such as restoring or finished.
    pub stage: EventStage,
    /// The typed payload of this event.
    pub payload: BridgeEventPayload,
}
