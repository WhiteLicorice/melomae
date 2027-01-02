// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
//! The UI bridge logic (ticket 18): typed views, errors, settings, and workers.
//!
//! This module holds no Tauri type. `lib.rs` wires these functions to Tauri
//! commands and Channels. Tests at the bottom of this file call this logic
//! without a Tauri runtime.

pub mod batch;
pub mod compare;
pub mod cuda;
pub mod history;
pub mod hub;
pub mod scan;
pub mod settings;
pub mod setup;
pub mod types;

pub use self::batch::batch_report_view;
pub use self::compare::{
    CompareAttachView, CompareBlindResult, CompareBlindSlot, CompareBlindView, CompareClosedReason,
    CompareDeviceState, CompareDeviceView, CompareEvent, CompareLoadStage, CompareOpenAck,
    CompareShared, CompareSink, CompareSource, CompareSpectrogram, CompareStateView,
    CompareVersion,
};
#[cfg(test)]
use self::cuda::{cuda_final_outcome, decline_sets_cancel};
pub use self::history::{CompareUnavailableReason, HistoryListView, HistoryRowView};
pub use self::hub::{CollectSink, EventHub, EventSink, RecoveryGate};
pub use self::types::*;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use melomae_core::decode::hash_file;
use melomae_core::inference::{
    BackendOpener, Device, InferenceError, OnnxOpener, RestoreBackend, ResumeParts,
};
use melomae_core::pipeline::{recover_and_clean, BatchHandle, PipelineItem};
use melomae_core::store::{HistoryResult, Job, JobState, Store, StoreError, TriageItem, Verdict};

/// Parse one path text from the page. Empty text, NUL bytes, and
/// relative paths fail for that file. A relative path would resolve
/// against the process folder, which depends on how the app started.
/// Verbatim and device namespace texts also fail, in every slash
/// form and with or without the separator after the prefix: the page
/// sends plain paths, and the bridge turns a validated plain path
/// into the form the core needs. A plain network path
/// (`\\server\share\...`) is a normal case and passes.
/// The bridge never lossy-converts a path into another path.
pub fn parse_bridge_path(text: &str) -> Result<PathBuf, CommandError> {
    // A namespace prefix is two separators (either slash, mixed
    // included) plus `?` or `.`, with or without a separator after it.
    // The separatorless forms (`\\?C:\...`) read as network paths to
    // `Path::is_absolute`, so the check must not require the separator.
    // A plain network path (`\\server\share\...`) starts with a letter
    // at the third character and passes.
    let mut chars = text.chars();
    let namespace_form = matches!(chars.next(), Some('\\' | '/'))
        && matches!(chars.next(), Some('\\' | '/'))
        && matches!(chars.next(), Some('?' | '.'));
    if namespace_form {
        return Err(CommandError::new(
            ErrorCode::InvalidPath,
            format!("path text uses a namespace prefix: {text}"),
        ));
    }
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
    let path = PathBuf::from(text);
    if !path.is_absolute() {
        return Err(CommandError::new(
            ErrorCode::InvalidPath,
            format!("path text is not absolute: {text}"),
        ));
    }
    Ok(path)
}

fn map_reason(reason: melomae_core::output_folder::OutputFolderReason) -> OutputFolderReason {
    match reason {
        melomae_core::output_folder::OutputFolderReason::Missing => OutputFolderReason::Missing,
        melomae_core::output_folder::OutputFolderReason::NotAFolder => {
            OutputFolderReason::NotAFolder
        }
        melomae_core::output_folder::OutputFolderReason::NoWriteAccess => {
            OutputFolderReason::NoWriteAccess
        }
        melomae_core::output_folder::OutputFolderReason::DriveMissing => {
            OutputFolderReason::DriveMissing
        }
        melomae_core::output_folder::OutputFolderReason::DiskFull => OutputFolderReason::DiskFull,
        melomae_core::output_folder::OutputFolderReason::CleanupFailed => {
            OutputFolderReason::CleanupFailed
        }
    }
}

fn core_reason(reason: OutputFolderReason) -> melomae_core::output_folder::OutputFolderReason {
    match reason {
        OutputFolderReason::Missing => melomae_core::output_folder::OutputFolderReason::Missing,
        OutputFolderReason::NotAFolder => {
            melomae_core::output_folder::OutputFolderReason::NotAFolder
        }
        OutputFolderReason::NoWriteAccess => {
            melomae_core::output_folder::OutputFolderReason::NoWriteAccess
        }
        OutputFolderReason::DriveMissing => {
            melomae_core::output_folder::OutputFolderReason::DriveMissing
        }
        OutputFolderReason::DiskFull => melomae_core::output_folder::OutputFolderReason::DiskFull,
        OutputFolderReason::CleanupFailed => {
            melomae_core::output_folder::OutputFolderReason::CleanupFailed
        }
    }
}

fn folder_check_message(
    path: &Path,
    reason: Option<OutputFolderReason>,
    probe_name: &str,
    waiting: bool,
) -> String {
    let folder = path.display();
    let sentence = match reason {
        None => return format!("Melomae can write in {folder}."),
        Some(OutputFolderReason::Missing) => {
            format!("The output folder {folder} does not exist.")
        }
        Some(OutputFolderReason::NotAFolder) => {
            format!("The output folder {folder} is a file, not a folder.")
        }
        Some(OutputFolderReason::NoWriteAccess) => {
            format!("Melomae cannot write in the output folder {folder}.")
        }
        Some(OutputFolderReason::DriveMissing) => {
            format!("The drive for the output folder {folder} is not there.")
        }
        Some(OutputFolderReason::DiskFull) => {
            format!("The disk that holds the output folder {folder} is full.")
        }
        Some(OutputFolderReason::CleanupFailed) => {
            format!("Melomae could not remove its test file {probe_name} from the output folder {folder}.")
        }
    };
    format!(
        "{sentence} {}",
        melomae_core::output_folder::folder_check_action(reason.map(core_reason), waiting)
    )
}

fn folder_view(
    path: &Path,
    reason: Option<OutputFolderReason>,
    probe_name: &str,
    waiting: bool,
) -> OutputFolderView {
    OutputFolderView {
        path: display_path(path),
        ok: reason.is_none(),
        reason,
        message: folder_check_message(path, reason, probe_name, waiting),
    }
}

/// Check one output folder by writing one probe file and deleting it.
/// The check lives in the core. This wrapper adds the page message.
/// The check leaves no file in the folder, also after an error on the
/// write. The check never creates the folder. A missing folder fails
/// with missing, also below an existing folder. Attributes of the
/// folder never decide the answer; the probe write does. Ticket 41
/// reuses this one check in settings, setup, and the batch start.
pub fn check_output_folder(path: &Path) -> OutputFolderView {
    check_folder_with_system(path, false).0
}

/// Check the output root of a waiting job. The answer carries the
/// try-again endings, because the job keeps its folder.
pub fn check_waiting_output_folder(path: &Path) -> OutputFolderView {
    check_folder_with_system(path, true).0
}

/// Run the core check and build the page view with it. The second
/// value is the system text for a refusal detail. It stands empty
/// when the system words say nothing past the typed message.
fn check_folder_with_system(path: &Path, waiting: bool) -> (OutputFolderView, String) {
    let checked = melomae_core::output_folder::check_output_folder(path);
    let view = folder_view(
        path,
        checked.reason.map(map_reason),
        &checked.probe_name,
        waiting,
    );
    (view, checked.system_text)
}

/// The text form of a path for views. The result is exact when the path
/// holds valid Unicode. A path that is not valid Unicode becomes lossy
/// text with replacement characters. This text is for display only. The
/// bridge never opens a file by this text. It opens files by the path
/// values that come from the page and from the store rows.
fn display_path(path: &Path) -> String {
    match path.to_str() {
        Some(text) => plain_namespace_text(text),
        None => path.to_string_lossy().into_owned(),
    }
}

/// The plain form of a verbatim namespace text. `\\?\C:\a` becomes
/// `C:\a`. `\\?\UNC\server\share\a` becomes `\\server\share\a`. Other
/// texts pass through unchanged. The page sends plain texts back, and
/// [`parse_bridge_path`] refuses the namespace forms.
#[cfg(windows)]
fn plain_namespace_text(text: &str) -> String {
    if let Some(rest) = text.strip_prefix("\\\\?\\UNC\\") {
        format!("\\\\{rest}")
    } else if let Some(rest) = text.strip_prefix("\\\\?\\") {
        rest.to_string()
    } else {
        text.to_string()
    }
}

#[cfg(not(windows))]
fn plain_namespace_text(text: &str) -> String {
    text.to_string()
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
    model_path_with_override(exe_dir, env_override("MELOMAE_MODEL").as_deref())
}

/// The model path for one override value. Tests pass the value as an
/// argument. No test changes the process environment.
fn model_path_with_override(exe_dir: &Path, override_path: Option<&Path>) -> PathBuf {
    match override_path {
        Some(path) => path.to_path_buf(),
        None => exe_dir.join("apollo.onnx"),
    }
}

/// The runtime path beside the executable. A debug build reads the
/// `MELOMAE_ONNXRUNTIME` override first. A release build ignores it.
pub fn resolve_runtime_path(exe_dir: &Path) -> PathBuf {
    runtime_path_with_override(exe_dir, env_override("MELOMAE_ONNXRUNTIME").as_deref())
}

/// The runtime path for one override value.
fn runtime_path_with_override(exe_dir: &Path, override_path: Option<&Path>) -> PathBuf {
    match override_path {
        Some(path) => path.to_path_buf(),
        None => exe_dir.join(runtime_library_name()),
    }
}

fn env_override(name: &str) -> Option<PathBuf> {
    #[cfg(debug_assertions)]
    {
        if let Ok(value) = std::env::var(name) {
            if !value.is_empty() {
                return Some(PathBuf::from(value));
            }
        }
    }
    #[cfg(not(debug_assertions))]
    let _ = name;
    None
}

/// Pick the runtime library for a new batch. A finished CUDA install in
/// `cuda_lib_dir` wins when it holds the runtime library. A running batch
/// never re-picks: it keeps the opener it started with.
/// Whether two library paths name the same file. Canonical paths decide
/// when both resolve. A path that does not resolve falls back to text.
pub(crate) fn same_library_path(left: &Path, right: &Path) -> bool {
    match (std::fs::canonicalize(left), std::fs::canonicalize(right)) {
        (Ok(left), Ok(right)) => left == right,
        _ => left == right,
    }
}

/// The store setting that remembers a GPU runtime build which failed
/// to load. The value holds the path, the size, and the modification
/// time of the failed file. A repaired file changes the fingerprint
/// and the pick tries the GPU build again.
const GPU_RUNTIME_FAILED_SETTING: &str = "gpu_runtime_failed";

/// The failure fingerprint of one runtime file: display path, size, and
/// modification time in nanoseconds under the Unix epoch.
fn gpu_failure_fingerprint(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    let nanos = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|span| span.as_nanos())?;
    Some(format!("{}\n{}\n{}", display_path(path), meta.len(), nanos))
}

/// Remember a failed GPU runtime load in the store at `db_path`.
fn record_gpu_failure_at(db_path: &Path, runtime: &Path) {
    let Some(fingerprint) = gpu_failure_fingerprint(runtime) else {
        return;
    };
    if let Ok(store) = Store::open(db_path) {
        let _ = store.set_setting(GPU_RUNTIME_FAILED_SETTING, &fingerprint);
    }
}

/// Whether the stored consent at `db_path` stands accepted. A store
/// failure reads as not accepted, so the GPU stays off.
fn consent_accepted_at(db_path: &Path) -> bool {
    match Store::open(db_path) {
        Ok(store) => matches!(
            melomae_core::cuda_download::consent_from_store(&store),
            Ok(melomae_core::cuda_download::CudaConsent::Accepted)
        ),
        Err(_) => false,
    }
}

/// An opener that holds the GPU back while the consent is withdrawn.
///
/// The process may hold the GPU runtime build from before the
/// withdrawal. Jobs then run on that build, but no job opens the GPU
/// while the stored consent says declined. A GPU open reports a
/// provider start failure, so the pipeline falls back to the CPU and
/// keeps its fallback report. Resume parts and the VRAM figure pass
/// through from the inner opener unchanged.
pub(crate) struct ConsentGateOpener<I: BackendOpener> {
    inner: I,
    db_path: PathBuf,
    runtime: PathBuf,
}

impl<I: BackendOpener> ConsentGateOpener<I> {
    pub(crate) fn new(inner: I, db_path: PathBuf, runtime: PathBuf) -> Self {
        Self {
            inner,
            db_path,
            runtime,
        }
    }
}

impl<I: BackendOpener> BackendOpener for ConsentGateOpener<I> {
    fn gpu_available(&self) -> bool {
        consent_accepted_at(&self.db_path) && self.inner.gpu_available()
    }

    fn open(&self, device: Device) -> Result<Box<dyn RestoreBackend>, InferenceError> {
        if device == Device::Gpu && !consent_accepted_at(&self.db_path) {
            return Err(InferenceError::ProviderStart(
                "the GPU is not used after the consent was withdrawn".to_string(),
            ));
        }
        match self.inner.open(device) {
            Ok(backend) => Ok(backend),
            Err(error) => {
                if matches!(error, InferenceError::Runtime(_))
                    && melomae_core::inference::failed_runtime_path()
                        .is_some_and(|failed| same_library_path(&failed, &self.runtime))
                {
                    record_gpu_failure_at(&self.db_path, &self.runtime);
                }
                Err(error)
            }
        }
    }

    fn gpu_vram_bytes(&self) -> Option<u64> {
        self.inner.gpu_vram_bytes()
    }

    fn resume_parts(&self) -> ResumeParts {
        self.inner.resume_parts()
    }
}

/// Map a runtime load failure to a command error for a batch start.
fn runtime_failure_error(error: InferenceError) -> CommandError {
    CommandError::new(ErrorCode::Internal, error.to_string())
}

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

fn worker_failed_error(panic: Box<dyn std::any::Any + Send>, kind: RunKind) -> CommandError {
    CommandError::new(worker_failure_code(kind), panic_detail(panic))
}

/// The raw panic text for the detail field of a failure.
fn panic_detail(panic: Box<dyn std::any::Any + Send>) -> String {
    if let Some(text) = panic.downcast_ref::<&str>() {
        format!("worker thread panicked: {text}")
    } else if let Some(text) = panic.downcast_ref::<String>() {
        format!("worker thread panicked: {text}")
    } else {
        "worker thread panicked".to_string()
    }
}

/// The failure code of one run kind. Its message names that kind.
fn worker_failure_code(kind: RunKind) -> ErrorCode {
    match kind {
        RunKind::Batch => ErrorCode::WorkerFailed,
        RunKind::Scan => ErrorCode::ScanFailed,
        RunKind::Cuda => ErrorCode::CudaFailed,
        RunKind::Benchmark => ErrorCode::BenchmarkFailed,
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

fn job_view(job: &Job) -> JobView {
    let output_format = self::history::output_format_of(job.output_path.as_deref());
    JobView {
        id: job.id,
        input_path: job.input_path.clone(),
        output_path: job.output_path.clone(),
        output_format,
        bitrate_kbps: self::history::bitrate_for_format(output_format, job.bitrate_kbps),
        restore_enabled: job.restore_enabled,
        state: job_state_view(job.state),
        error: job.error.clone(),
        created_at: job.created_at,
        verdict: job.verdict.map(verdict_view),
        settings: job.settings.clone(),
        provenance: job.provenance.clone(),
        skip_reason: job.skip_reason.clone(),
        unsupported_fields: job.unsupported_fields.clone(),
        clamped: job.clamped,
    }
}

fn triage_view(item: &TriageItem) -> TriageView {
    TriageView {
        path: item.path.clone(),
        scan_root: item
            .scan_root
            .as_deref()
            .map(|root| display_path(Path::new(root))),
        size_bytes: item.size_bytes,
        modified_at: item.modified_at,
        container: item.container.clone(),
        codec: item.codec.clone(),
        bitrate_kbps: item.bitrate_kbps,
        sample_rate_hz: item.sample_rate_hz,
        bit_depth: item.bit_depth,
        duration_seconds: item.duration_seconds,
        spectral_cutoff_hz: item.spectral_cutoff_hz,
        verdict: verdict_view(item.verdict),
        reason: item.reason.clone(),
        scanned_at: item.scanned_at,
    }
}

fn verdict_view(verdict: Verdict) -> VerdictView {
    match verdict {
        Verdict::Restore => VerdictView::Restore,
        Verdict::LowBenefit => VerdictView::LowBenefit,
        Verdict::SuspectLossless => VerdictView::SuspectLossless,
        Verdict::Lossless => VerdictView::Lossless,
        Verdict::Unreadable => VerdictView::Unreadable,
    }
}

fn job_state_view(state: JobState) -> JobStateView {
    match state {
        JobState::Queued => JobStateView::Queued,
        JobState::Restoring => JobStateView::Restoring,
        JobState::Encoding => JobStateView::Encoding,
        JobState::Tagging => JobStateView::Tagging,
        JobState::Done => JobStateView::Done,
        JobState::Failed => JobStateView::Failed,
        JobState::Cancelled => JobStateView::Cancelled,
    }
}

fn history_result_view(result: HistoryResult) -> HistoryResultView {
    match result {
        HistoryResult::Restored => HistoryResultView::Restored,
        HistoryResult::Skipped => HistoryResultView::Skipped,
        HistoryResult::Failed => HistoryResultView::Failed,
    }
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
    /// The startup instance lock file. Startup holds it for the life of
    /// the service. `None` stands outside the app startup path, where
    /// tests open services freely. The file drops with the service, and
    /// the operating system frees the lock then, crash included.
    instance_lock: Mutex<Option<std::fs::File>>,
    process_start_id: i64,
    next_attempt: AtomicI64,
    recovery_gate: RecoveryGate,
    recovery_seam: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    gpu_availability_seam: Mutex<Option<Arc<dyn Fn() -> bool + Send + Sync>>>,
    batch_slot: Arc<Mutex<Option<RunningBatch>>>,
    scan_slot: Mutex<Option<RunningScan>>,
    cuda_slot: Mutex<Option<RunningCuda>>,
    last_batch_hub: Mutex<Option<(i64, Arc<EventHub>)>>,
    last_scan_hub: Mutex<Option<(i64, Arc<EventHub>)>>,
    last_cuda_hub: Mutex<Option<(i64, Arc<EventHub>)>>,
    model_cache: Mutex<Option<LastLoadedModel>>,
    gpu_cache: Mutex<Option<GpuCacheEntry>>,
    reveal_opener: Mutex<Arc<RevealOpener>>,
    restart_hook: Mutex<Option<Arc<RestartHook>>>,
    #[cfg(test)]
    loaded_runtime_seam: Mutex<Option<Option<PathBuf>>>,
    benchmark_slot: Mutex<Option<setup::RunningBenchmark>>,
    link_opener: Mutex<Option<Arc<dyn setup::LinkOpener + Send + Sync>>>,
    compare: Arc<compare::CompareShared>,
    #[cfg(test)]
    notice_root_for_test: Mutex<Option<PathBuf>>,
    run_claim: Mutex<Option<(i64, ClaimKind)>>,
    setup_steps_lock: Mutex<()>,
    #[cfg(test)]
    test_chunk_seconds: Mutex<Option<f64>>,
    #[cfg(test)]
    test_prereq_hook: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    #[cfg(test)]
    test_nvidia_gpu: Mutex<Option<bool>>,
    #[cfg(test)]
    folder_check_seam: Mutex<Option<FolderCheckSeam>>,
    #[cfg(test)]
    system_runtime_seam: Mutex<Option<melomae_core::inference::SystemRuntimeCheck>>,
}

/// Shows one file in the file manager. Production wires the opener
/// plugin. Tests install a recording seam.
type RevealOpener = dyn Fn(&Path) -> Result<(), CommandError> + Send + Sync;

/// The process restart hook. Production wires the Tauri app restart.
/// Tests install a recording hook. The hook never returns in production.
type RestartHook = dyn Fn() + Send + Sync;

/// The output folder check seam for tests.
#[cfg(test)]
type FolderCheckSeam = Arc<dyn Fn(&Path) + Send + Sync>;

fn default_reveal_opener() -> Arc<RevealOpener> {
    Arc::new(|_| Ok(()))
}

/// The kind of run that holds the single run claim.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClaimKind {
    Batch,
    Scan,
    Cuda,
    Benchmark,
    Restart,
}

/// The busy error of the run that holds the claim. The code and the
/// message name the holding kind, so the user waits for or cancels the
/// run that really is active.
fn run_busy_error(holder: i64, kind: ClaimKind) -> CommandError {
    let code = match kind {
        ClaimKind::Batch => ErrorCode::BatchAlreadyRunning,
        ClaimKind::Benchmark => ErrorCode::BenchmarkRunning,
        ClaimKind::Scan => ErrorCode::ScanAlreadyRunning,
        ClaimKind::Cuda => ErrorCode::CudaAlreadyRunning,
        ClaimKind::Restart => ErrorCode::RestartRunning,
    };
    CommandError::new(code, format!("run attempt {holder} is running"))
}

/// The model state cache entry: the fingerprint (mtime, size) it was
/// loaded at, and the loaded state.
type LastLoadedModel = (Option<(SystemTime, u64)>, ModelView);

/// The GPU probe cache entry. The answer belongs to the model file and
/// the runtime file it was made with: their paths and fingerprints.
/// The path belongs in the key because a consent change swaps the
/// runtime path and two runtime files can share a size and a time.
#[derive(Debug, Clone, PartialEq)]
struct GpuCacheEntry {
    model: (PathBuf, Option<(SystemTime, u64)>),
    runtime: (PathBuf, Option<(SystemTime, u64)>),
    available: bool,
}

fn file_fingerprint(path: &Path) -> Option<(SystemTime, u64)> {
    fs::metadata(path)
        .ok()
        .and_then(|meta| meta.modified().ok().map(|mtime| (mtime, meta.len())))
}

/// A held run claim with a release on drop. Every starter holds
/// one from its claim until its worker thread takes the run. An
/// early return, a refusal, and a panic all drop the guard and
/// release. `disarm` stands only at the handover to a worker, so
/// the worker alone releases at its end.
pub(crate) struct RunClaimGuard<'a> {
    service: &'a BridgeService,
    attempt_id: i64,
    armed: bool,
}

impl RunClaimGuard<'_> {
    /// Hand the claim to the worker that releases it at its end.
    pub(crate) fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for RunClaimGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.service.release_run(self.attempt_id);
        }
    }
}

impl BridgeService {
    /// Open the service on one database file. The parent folder is created.
    pub fn new(
        db_path: PathBuf,
        exe_dir: PathBuf,
        cache_dir: PathBuf,
    ) -> Result<Self, CommandError> {
        Self::open_store(db_path, exe_dir, cache_dir).map_err(CommandError::from_store)
    }

    /// Open the service and keep the raw store error for startup messages.
    pub(crate) fn open_store(
        db_path: PathBuf,
        exe_dir: PathBuf,
        cache_dir: PathBuf,
    ) -> Result<Self, StoreError> {
        if let Some(parent) = db_path.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = fs::create_dir_all(parent);
            }
        }
        let _ = fs::create_dir_all(&cache_dir);
        let store = Store::open(&db_path)?;
        let batch_slot = Arc::new(Mutex::new(None));
        Ok(Self {
            db_path,
            exe_dir,
            cache_dir,
            store: Mutex::new(store),
            instance_lock: Mutex::new(None),
            process_start_id: mint_process_start_id(),
            next_attempt: AtomicI64::new(0),
            recovery_gate: RecoveryGate::new(),
            recovery_seam: Mutex::new(None),
            gpu_availability_seam: Mutex::new(None),
            batch_slot: batch_slot.clone(),
            scan_slot: Mutex::new(None),
            cuda_slot: Mutex::new(None),
            last_batch_hub: Mutex::new(None),
            last_scan_hub: Mutex::new(None),
            last_cuda_hub: Mutex::new(None),
            model_cache: Mutex::new(None),
            gpu_cache: Mutex::new(None),
            reveal_opener: Mutex::new(default_reveal_opener()),
            restart_hook: Mutex::new(None),
            #[cfg(test)]
            loaded_runtime_seam: Mutex::new(None),
            benchmark_slot: Mutex::new(None),
            link_opener: Mutex::new(None),
            compare: Arc::new(compare::CompareShared::new(batch_slot)),
            #[cfg(test)]
            notice_root_for_test: Mutex::new(None),
            run_claim: Mutex::new(None),
            setup_steps_lock: Mutex::new(()),
            #[cfg(test)]
            test_chunk_seconds: Mutex::new(None),
            #[cfg(test)]
            test_prereq_hook: Mutex::new(None),
            #[cfg(test)]
            test_nvidia_gpu: Mutex::new(None),
            #[cfg(test)]
            folder_check_seam: Mutex::new(None),
            #[cfg(test)]
            system_runtime_seam: Mutex::new(None),
        })
    }

    /// Hold the locked instance file startup took. One lock stands at
    /// a time. A later call replaces the earlier file and frees it.
    pub(crate) fn hold_instance_lock(&self, file: std::fs::File) {
        *self
            .instance_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(file);
    }

    /// The ID minted at process start. A change means a restarted core.
    pub fn process_start_id(&self) -> i64 {
        self.process_start_id
    }

    /// Install the file manager opener. Tests use this seam in place of
    /// the real file manager.
    pub fn set_reveal_opener(&self, opener: Arc<RevealOpener>) {
        *self.reveal_opener.lock().unwrap_or_else(|p| p.into_inner()) = opener;
    }

    fn mint_attempt(&self) -> i64 {
        self.next_attempt.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Install the test chunk size. Restore tests pass a small chunk
    /// by argument, so no test reads the host free memory to size a
    /// restore. Production builds have no override.
    #[cfg(test)]
    pub fn set_test_chunk_seconds(&self, seconds: f64) {
        *self
            .test_chunk_seconds
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(seconds);
    }

    /// Install the prerequisite hook. It runs inside the benchmark
    /// gate, before the prerequisite checks. Tests use it to cancel
    /// during those checks.
    #[cfg(test)]
    pub fn set_test_prereq_hook(&self, hook: Arc<dyn Fn() + Send + Sync>) {
        *self
            .test_prereq_hook
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(hook);
    }

    /// Run the installed prerequisite hook, when one waits.
    #[cfg(test)]
    pub(crate) fn run_prereq_hook_for_test(&self) {
        let hook = self
            .test_prereq_hook
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if let Some(hook) = hook {
            hook();
        }
    }

    /// Install the test answer for the NVIDIA driver check. Tests
    /// pass true or false by argument, so no test depends on the
    /// host driver. Production builds read the real driver.
    #[cfg(test)]
    pub fn set_test_nvidia_gpu(&self, present: bool) {
        *self
            .test_nvidia_gpu
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(present);
    }

    /// Whether the NVIDIA driver reports at least one CUDA device.
    /// The answer caches in the core for the process.
    pub(crate) fn nvidia_gpu_present(&self) -> bool {
        #[cfg(test)]
        if let Some(present) = *self
            .test_nvidia_gpu
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
        {
            return present;
        }
        melomae_core::inference::nvidia_gpu_present()
    }

    /// The chunk size for auto sizing. `None` sizes from the machine.
    /// Tests install a fixed size by [`Self::set_test_chunk_seconds`].
    fn chunk_seconds_override(&self) -> Option<f64> {
        #[cfg(test)]
        {
            *self
                .test_chunk_seconds
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
        }
        #[cfg(not(test))]
        {
            None
        }
    }

    /// Claim the single run slot for `attempt_id`. A batch, a retry,
    /// a scan, a CUDA setup, and the setup benchmark exclude each
    /// other. The check and the claim share one lock hold, so no gap
    /// lets two starters pass together.
    fn claim_run(&self, attempt_id: i64, kind: ClaimKind) -> Result<(), CommandError> {
        let mut held = self.run_claim.lock().unwrap_or_else(|p| p.into_inner());
        if let Some((holder, holder_kind)) = *held {
            return Err(run_busy_error(holder, holder_kind));
        }
        *held = Some((attempt_id, kind));
        Ok(())
    }

    /// Claim the run slot and bind its release to a guard. The
    /// guard releases on drop, panic included. It disarms only
    /// when a worker thread took the run and releases the claim
    /// at its own end. No early return can forget the release.
    fn claim_run_guarded(
        &self,
        attempt_id: i64,
        kind: ClaimKind,
    ) -> Result<RunClaimGuard<'_>, CommandError> {
        self.claim_run(attempt_id, kind)?;
        Ok(RunClaimGuard {
            service: self,
            attempt_id,
            armed: true,
        })
    }

    /// Release the run claim of `attempt_id` when it still holds it.
    fn release_run(&self, attempt_id: i64) {
        let mut held = self.run_claim.lock().unwrap_or_else(|p| p.into_inner());
        if held.as_ref().is_some_and(|(id, _)| *id == attempt_id) {
            *held = None;
        }
    }

    /// Run the output folder check for one command path. The seam
    /// hook, when a test sets one, runs before the probe.
    fn folder_check(&self, path: &Path, waiting: bool) -> (OutputFolderView, String) {
        #[cfg(test)]
        self.folder_check_hook(path);
        check_folder_with_system(path, waiting)
    }

    /// Install the output folder check seam for tests. The hook
    /// runs at the start of every folder check of this service.
    #[cfg(test)]
    pub fn set_folder_check_seam(&self, seam: Option<FolderCheckSeam>) {
        *self
            .folder_check_seam
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = seam;
    }

    #[cfg(test)]
    fn folder_check_hook(&self, path: &Path) {
        let seam = self
            .folder_check_seam
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if let Some(seam) = seam {
            seam(path);
        }
    }

    fn lock_store(&self) -> std::sync::MutexGuard<'_, Store> {
        self.store.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn store_retry<T>(
        &self,
        op: impl FnMut(&Store) -> Result<T, StoreError>,
    ) -> Result<T, CommandError> {
        self.store_retry_with(op, CommandError::from_store)
    }

    /// Run one read against the store with the busy retry. A
    /// failure maps to the read text.
    fn store_read_retry<T>(
        &self,
        op: impl FnMut(&Store) -> Result<T, StoreError>,
    ) -> Result<T, CommandError> {
        self.store_retry_with(op, CommandError::from_store_read)
    }

    fn store_retry_with<T>(
        &self,
        mut op: impl FnMut(&Store) -> Result<T, StoreError>,
        map: fn(StoreError) -> CommandError,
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
                    return Err(map(error));
                }
            }
        }
    }

    /// Every job row in insertion order.
    pub fn list_jobs(&self) -> Result<Vec<JobView>, CommandError> {
        let jobs = self.store_read_retry(|store| store.jobs())?;
        Ok(jobs.iter().map(job_view).collect())
    }

    /// Every triage row in insertion order, for a page reload.
    pub fn list_triage_items(&self) -> Result<Vec<TriageView>, CommandError> {
        let items = self.store_read_retry(|store| store.triage_items())?;
        Ok(items.iter().map(triage_view).collect())
    }

    /// Removes the stored triage rows for `paths` in one transaction.
    ///
    /// Only the triage table changes. No file on disk, job row, or
    /// history row is touched. A running scan reads and writes triage
    /// rows from its own snapshot, so a removal during a scan is refused
    /// and the page disables the buttons there.
    pub fn remove_triage_items(&self, paths: &[String]) -> Result<(), CommandError> {
        {
            let slot = self.scan_slot.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(running) = slot.as_ref() {
                let holder = running.attempt_id;
                return Err(CommandError::new(
                    ErrorCode::ScanAlreadyRunning,
                    format!("scan attempt {holder} is running"),
                ));
            }
        }
        self.store_retry(|store| store.delete_triage_items(paths))
    }

    /// One newest-first history page. Paging is by offset because
    /// `HistoryRow` exposes no row ID for a cursor. Ticket 42 adds the
    /// store page query. The limit clamps to 1 to 500 rows.
    pub fn list_history(&self, limit: i64, offset: i64) -> Result<HistoryPageView, CommandError> {
        let rows = self.store_read_retry(|store| store.history())?;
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
                verdict: row.verdict.map(verdict_view),
                settings: row.settings.clone(),
                provenance: row.provenance.clone(),
                result: history_result_view(row.result),
                recorded_at: row.recorded_at,
            })
            .collect();
        Ok(HistoryPageView { rows: page, total })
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

    /// The runtime build this process holds, when a load succeeded.
    /// The core tells the bridge. Tests install the seam instead.
    pub(crate) fn loaded_runtime_path(&self) -> Option<PathBuf> {
        // Unit tests never load a real runtime through fakes. An unset
        // seam reads as no load, so picks stay hermetic when one test
        // process runs many cases.
        #[cfg(test)]
        if let Some(seam) = self
            .loaded_runtime_seam
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
        {
            return seam;
        }
        #[cfg(test)]
        {
            None
        }
        #[cfg(not(test))]
        {
            melomae_core::inference::loaded_runtime_path()
        }
    }

    /// Install the loaded runtime seam for tests. Production reads the
    /// core state. `Some(None)` in the seam storage means no seam.
    #[cfg(test)]
    pub fn set_loaded_runtime_for_test(&self, loaded: Option<PathBuf>) {
        *self
            .loaded_runtime_seam
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(loaded);
    }

    /// Install the process restart hook. Production wires the Tauri
    /// app restart. Tests install a recording hook.
    pub fn set_restart_hook(&self, hook: Arc<RestartHook>) {
        *self.restart_hook.lock().unwrap_or_else(|p| p.into_inner()) = Some(hook);
    }

    /// Restart the app through the installed hook. The restart takes
    /// the run claim first. No run can start after the claim lands.
    /// A refusal names the run that holds the claim. The guard
    /// releases the claim when the hook returns, so a hook that
    /// returns leaves the app usable. The hook never returns in
    /// production. Stopped restores stay resumable.
    pub fn restart_app(&self) -> Result<(), CommandError> {
        let attempt_id = self.mint_attempt();
        let _guard = self.claim_run_guarded(attempt_id, ClaimKind::Restart)?;
        let hook = self
            .restart_hook
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        match hook {
            Some(hook) => {
                hook();
                Ok(())
            }
            None => Err(CommandError::new(
                ErrorCode::Internal,
                "the restart hook is not set",
            )),
        }
    }

    /// The runtime library a new load uses. A loaded build wins over
    /// every other pick. The process never loads a second runtime.
    /// Without a loaded build, a finished CUDA install wins while the
    /// stored consent is accepted. A GPU build with a remembered load
    /// failure picks the exe runtime instead. A running batch keeps
    /// the opener it started with.
    pub fn batch_runtime_path(&self) -> PathBuf {
        if let Some(loaded) = self.loaded_runtime_path() {
            return loaded;
        }
        let accepted = self.consent_accepted();
        let cuda_dir = if accepted {
            self.installed_cuda_lib_dir()
        } else {
            None
        };
        let exe_runtime = self.resolve_runtime_path();
        let candidate = pick_runtime_path(&exe_runtime, cuda_dir.as_deref());
        if cuda_dir.is_some() && self.gpu_runtime_failed(&candidate) {
            return exe_runtime;
        }
        candidate
    }

    /// Whether the stored consent stands accepted.
    fn consent_accepted(&self) -> bool {
        matches!(
            self.store_read_retry(melomae_core::cuda_download::consent_from_store),
            Ok(melomae_core::cuda_download::CudaConsent::Accepted)
        )
    }

    /// Whether this GPU runtime file carries a remembered load failure,
    /// in this process or in an earlier one.
    fn gpu_runtime_failed(&self, runtime: &Path) -> bool {
        if melomae_core::inference::failed_runtime_path()
            .is_some_and(|failed| same_library_path(&failed, runtime))
        {
            return true;
        }
        let Some(expected) = gpu_failure_fingerprint(runtime) else {
            return false;
        };
        matches!(
            self.store_read_retry(|store| store.setting(GPU_RUNTIME_FAILED_SETTING)),
            Ok(Some(recorded)) if recorded == expected
        )
    }

    /// Remember that this GPU runtime file failed to load. Later picks
    /// in this run and in the next run use the exe runtime until the
    /// file changes.
    pub(crate) fn record_gpu_runtime_failure(&self, runtime: &Path) {
        let Some(fingerprint) = gpu_failure_fingerprint(runtime) else {
            return;
        };
        let _ =
            self.store_retry(|store| store.set_setting(GPU_RUNTIME_FAILED_SETTING, &fingerprint));
    }

    /// The production opener for a restore load. The pick loads first.
    /// A GPU pick that fails to load records the failure and loads the
    /// exe runtime instead, so one broken GPU install takes no CPU
    /// restore away. The opener gates the GPU device by the consent.
    pub(crate) fn restore_opener(
        &self,
    ) -> Result<Arc<dyn BackendOpener + Send + Sync>, CommandError> {
        let mut runtime = self.batch_runtime_path();
        let exe_runtime = self.resolve_runtime_path();
        let gpu_pick = self
            .installed_cuda_lib_dir()
            .map(|dir| dir.join(runtime_library_name()));
        let is_gpu_pick = gpu_pick
            .as_ref()
            .is_some_and(|gpu| same_library_path(&runtime, gpu));
        match melomae_core::inference::init_runtime(&runtime) {
            Ok(()) => {}
            Err(InferenceError::SystemRuntimeMissing(detail)) => {
                return Err(CommandError::new(ErrorCode::SystemRuntimeMissing, detail));
            }
            Err(error) => {
                if is_gpu_pick {
                    self.record_gpu_runtime_failure(&runtime);
                    runtime = exe_runtime;
                    melomae_core::inference::init_runtime(&runtime)
                        .map_err(runtime_failure_error)?;
                } else {
                    return Err(runtime_failure_error(error));
                }
            }
        }
        let inner = OnnxOpener::new(runtime.clone(), self.resolve_model_path());
        Ok(Arc::new(ConsentGateOpener::new(
            inner,
            self.db_path.clone(),
            runtime,
        )))
    }

    /// Install the GPU availability seam for tests. Production calls
    /// never set it.
    pub fn set_gpu_availability_for_test(&self, seam: Arc<dyn Fn() -> bool + Send + Sync>) {
        *self
            .gpu_availability_seam
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some(seam);
    }

    /// Install the system runtime check seam for tests. Production calls
    /// read the real files.
    #[cfg(test)]
    pub fn set_system_runtime_for_test(&self, check: melomae_core::inference::SystemRuntimeCheck) {
        *self
            .system_runtime_seam
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some(check);
    }

    /// The Microsoft Visual C++ runtime state of this computer.
    pub(crate) fn system_runtime_check(&self) -> melomae_core::inference::SystemRuntimeCheck {
        #[cfg(test)]
        if let Some(check) = self
            .system_runtime_seam
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
        {
            return check;
        }
        melomae_core::inference::check_system_runtime()
    }

    /// Refuse work that loads ONNX Runtime when the Microsoft Visual C++
    /// runtime is missing or too old. The detail carries the technical check
    /// text for the Details disclosure.
    pub(crate) fn ensure_system_runtime(&self) -> Result<(), CommandError> {
        let check = self.system_runtime_check();
        if check.is_present() {
            return Ok(());
        }
        Err(CommandError::new(
            ErrorCode::SystemRuntimeMissing,
            check.detail,
        ))
    }

    fn gpu_available(&self) -> bool {
        let seam = self
            .gpu_availability_seam
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        if let Some(seam) = seam {
            return seam();
        }
        if let Some(cached) = self.cached_gpu_answer() {
            return cached;
        }
        if !self.consent_accepted() {
            // Cache the gated answer under the current pick. A consent
            // change clears the cache, and a new install changes the
            // pick, so no stale answer serves.
            let runtime = self.batch_runtime_path();
            self.cache_gpu_answer(&runtime, false);
            return false;
        }
        let runtime = self.batch_runtime_path();
        if self.loaded_runtime_path().is_none()
            && self.installed_cuda_lib_dir().is_none()
            && env_override("MELOMAE_ONNXRUNTIME").is_none()
            && same_library_path(&runtime, &self.resolve_runtime_path())
        {
            // No finished CUDA install waits and no build holds the
            // process. The pick is the bundled CPU runtime. Probing it
            // would load and pin that build here. A later download
            // could then never load the GPU build in this run, and the
            // state would ask for a restart before any restore ran.
            // Answer false with no load. The cache key holds the pick,
            // so a finished install changes the key and the next read
            // probes the GPU build again. A debug runtime override
            // keeps the old probe: the override names the build every
            // batch will load anyway.
            self.cache_gpu_answer(&runtime, false);
            return false;
        }
        let available =
            self.gpu_available_with(&OnnxOpener::new(runtime.clone(), self.resolve_model_path()));
        if !available
            && melomae_core::inference::failed_runtime_path()
                .is_some_and(|failed| same_library_path(&failed, &runtime))
        {
            self.record_gpu_runtime_failure(&runtime);
        }
        available
    }

    /// Cache one GPU probe answer under the model and runtime keys of
    /// the current pick.
    fn cache_gpu_answer(&self, runtime: &Path, available: bool) {
        let model_path = self.resolve_model_path();
        *self.gpu_cache.lock().unwrap_or_else(|p| p.into_inner()) = Some(GpuCacheEntry {
            model: (model_path.clone(), file_fingerprint(&model_path)),
            runtime: (runtime.to_path_buf(), file_fingerprint(runtime)),
            available,
        });
    }

    /// The cached GPU probe answer for the current pick, when one stands.
    fn cached_gpu_answer(&self) -> Option<bool> {
        let model_path = self.resolve_model_path();
        let model_key = (model_path.clone(), file_fingerprint(&model_path));
        let runtime = self.batch_runtime_path();
        let runtime_key = (runtime.clone(), file_fingerprint(&runtime));
        let cached = self.gpu_cache.lock().unwrap_or_else(|p| p.into_inner());
        cached
            .as_ref()
            .filter(|entry| entry.model == model_key && entry.runtime == runtime_key)
            .map(|entry| entry.available)
    }

    /// The GPU probe answer for one opener, cached under the model and
    /// runtime paths and fingerprints. Tests pass a fake opener seam.
    fn gpu_available_with(&self, opener: &dyn BackendOpener) -> bool {
        if !self.system_runtime_check().is_present() {
            return false;
        }
        let model_path = self.resolve_model_path();
        let model_key = (model_path.clone(), file_fingerprint(&model_path));
        let runtime = self.batch_runtime_path();
        let runtime_key = (runtime.clone(), file_fingerprint(&runtime));
        {
            let cached = self.gpu_cache.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(entry) = cached.as_ref() {
                if entry.model == model_key && entry.runtime == runtime_key {
                    return entry.available;
                }
            }
        }
        let available = runtime.is_file() && opener.gpu_available();
        *self.gpu_cache.lock().unwrap_or_else(|p| p.into_inner()) = Some(GpuCacheEntry {
            model: model_key,
            runtime: runtime_key,
            available,
        });
        available
    }

    fn model_state(&self) -> ModelView {
        let model_path = self.resolve_model_path();
        let key = fs::metadata(&model_path)
            .ok()
            .and_then(|meta| meta.modified().ok().map(|mtime| (mtime, meta.len())));
        if let Some((cached_key, view)) = self
            .model_cache
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
        {
            if cached_key == key {
                return view;
            }
        }
        let view = compute_model_state(&model_path);
        *self.model_cache.lock().unwrap_or_else(|p| p.into_inner()) = Some((key, view.clone()));
        view
    }

    /// Forget the cached GPU probe result. The CUDA worker calls this at
    /// the end of a download, so the next state read probes again.
    pub(crate) fn clear_gpu_cache(&self) {
        *self.gpu_cache.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }

    /// Install the recovery test seam. The seam runs inside recovery,
    /// before the core call. Tests hold it to prove that no command waits
    /// on recovery. Test builds only.
    #[cfg(test)]
    pub fn set_recovery_seam_for_test(&self, seam: Arc<dyn Fn() + Send + Sync>) {
        *self.recovery_seam.lock().unwrap_or_else(|p| p.into_inner()) = Some(seam);
    }

    fn run_recovery(&self, store: &Store) -> Result<RecoveryView, CommandError> {
        let seam = self
            .recovery_seam
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        if let Some(seam) = seam {
            seam();
        }
        recover_and_clean(store)
            .map_err(CommandError::from_pipeline)
            .map(|report| recovery_view(&report))
    }

    fn batch_running(&self) -> bool {
        self.batch_slot
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_some()
    }

    /// Run recovery on one store connection when recovery is stale. A
    /// command caller never runs recovery beside a live batch. The batch
    /// worker calls this first, with `allow_during_batch` set, before it
    /// plans or runs any job.
    fn recover_with(
        &self,
        store: &Store,
        allow_during_batch: bool,
    ) -> Result<RecoveryView, CommandError> {
        if !allow_during_batch && self.batch_running() {
            match self.recovery_gate.peek() {
                Some(result) if !self.recovery_gate.is_stale() => return result,
                _ => {
                    return Err(CommandError::new(
                        ErrorCode::Internal,
                        "recovery waits until the running batch ends; the next batch start recovers first",
                    ));
                }
            }
        }
        self.recovery_gate.ensure(|| self.run_recovery(store))
    }

    /// Run startup recovery once on a fresh connection of its own, never
    /// on the shared command store. After a worker panic this runs again
    /// before the next batch may start, not only at the next launch.
    pub fn ensure_recovery(&self) -> Result<RecoveryView, CommandError> {
        if !self.recovery_gate.is_stale() {
            if let Some(result) = self.recovery_gate.peek() {
                return result;
            }
        }
        let store = Store::open(&self.db_path).map_err(CommandError::from_store)?;
        self.recover_with(&store, false)
    }

    fn running_views(&self) -> Vec<RunningView> {
        let mut running = Vec::new();
        if let Some(slot) = self
            .batch_slot
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
        {
            running.push(RunningView {
                kind: RunKind::Batch,
                attempt_id: slot.attempt_id,
                last_seq: slot.hub.last_seq(),
            });
        }
        if let Some(slot) = self
            .scan_slot
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
        {
            running.push(RunningView {
                kind: RunKind::Scan,
                attempt_id: slot.attempt_id,
                last_seq: slot.hub.last_seq(),
            });
        }
        if let Some(slot) = self
            .cuda_slot
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
        {
            running.push(RunningView {
                kind: RunKind::Cuda,
                attempt_id: slot.attempt_id,
                last_seq: slot.hub.last_seq(),
            });
        }
        if let Some(slot) = self
            .benchmark_slot
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
        {
            running.push(RunningView {
                kind: RunKind::Benchmark,
                attempt_id: slot.attempt_id,
                last_seq: 0,
            });
        }
        running
    }

    /// The full state for a page load or a reload. Pending recovery runs
    /// first, on this call. Heavy probes (model hash, GPU check) run on
    /// the calling thread, so the Tauri layer calls this off the main
    /// thread.
    pub fn get_app_state(&self) -> Result<AppStateView, CommandError> {
        let _ = self.ensure_recovery();
        let recovery = self.recovery_gate.peek().and_then(|result| result.ok());
        let recovery_pending = self.recovery_gate.is_stale() || !self.recovery_gate.is_done();
        let settings = self.get_settings()?;
        let pending_jobs: Vec<JobView> = self
            .list_jobs()?
            .into_iter()
            .filter(|job| job.state == JobStateView::Queued)
            .collect();
        Ok(AppStateView {
            process_start_id: self.process_start_id,
            recovery,
            recovery_pending,
            pending_jobs,
            running: self.running_views(),
            device: DeviceView {
                gpu_available: self.gpu_available(),
                configured: settings.device,
                nvidia_gpu: self.nvidia_gpu_present(),
            },
            model: self.model_state(),
            settings,
            cuda: self.get_cuda_state()?,
        })
    }
}

pub(crate) fn spawn_named(
    name: &'static str,
    kind: RunKind,
    body: impl FnOnce() + Send + 'static,
) -> Result<(), CommandError> {
    std::thread::Builder::new()
        .name(name.to_string())
        .spawn(body)
        .map(|_| ())
        .map_err(|error| {
            CommandError::new(
                worker_failure_code(kind),
                format!("cannot start worker thread: {error}"),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use melomae_core::inference::{
        BackendOpener, Device, InferenceError, RestoreBackend, RestoreOutcome, RestoreProgress,
        RestoreSettings, SystemRuntimeCheck, SystemRuntimeState,
    };
    use melomae_core::pipeline::resume_file_for_db;
    use melomae_core::store::{HistoryResult, HistoryRow, Store, TriageItem, Verdict};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    /// The long path form of a folder that exists. The scan stores long
    /// forms. A short TEMP folder (8.3 names on the gate runners) would
    /// otherwise turn every path comparison in these tests false.
    fn long_form(path: &Path) -> PathBuf {
        match fs::canonicalize(path) {
            Ok(canon) => {
                let text = canon.to_string_lossy();
                let stripped = text
                    .strip_prefix(r"\\?\UNC\")
                    .map(|rest| format!("\\\\{rest}"))
                    .or_else(|| text.strip_prefix("\\\\?\\").map(str::to_string))
                    .unwrap_or_else(|| text.into_owned());
                PathBuf::from(stripped)
            }
            Err(_) => path.to_path_buf(),
        }
    }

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
            Self {
                root: long_form(&root),
            }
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
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../fixtures/ori_wav.wav")
            .canonicalize()
            .expect("fixture wav exists")
    }

    fn service_in(work: &TempWorkspace) -> Arc<BridgeService> {
        let service = Arc::new(
            BridgeService::new(work.db_path(), work.dir("exe"), work.dir("cache"))
                .expect("service opens"),
        );
        service.set_test_chunk_seconds(4.0);
        service.set_test_nvidia_gpu(true);
        service
    }

    /// Put the two Melomae files in the exe folder, so the file existence
    /// checks pass and the system runtime check is reached.
    fn seed_prerequisite_files(service: &BridgeService) {
        fs::write(service.resolve_model_path(), b"model placeholder")
            .expect("model placeholder writes");
        fs::write(service.resolve_runtime_path(), b"runtime placeholder")
            .expect("runtime placeholder writes");
    }

    fn missing_system_runtime(detail: &str) -> SystemRuntimeCheck {
        SystemRuntimeCheck {
            state: SystemRuntimeState::Missing,
            detail: detail.to_string(),
        }
    }

    fn slow_channels(
        channels: &[Vec<f32>],
        delay: Duration,
        cancel: &AtomicBool,
    ) -> Result<RestoreOutcome, InferenceError> {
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
            progress(RestoreProgress {
                chunk: 0,
                chunks: 1,
                channel: 0,
            });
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

    /// A backend that holds the batch inside the restore until the
    /// test releases it. No wall clock decides any assertion.
    struct BlockingBackend {
        entered: Arc<AtomicBool>,
        release: Arc<AtomicBool>,
    }

    impl RestoreBackend for BlockingBackend {
        fn restore(
            &self,
            channels: &[Vec<f32>],
            _settings: &RestoreSettings,
            progress: &mut dyn FnMut(RestoreProgress),
            cancel: &AtomicBool,
        ) -> Result<RestoreOutcome, InferenceError> {
            progress(RestoreProgress {
                chunk: 0,
                chunks: 1,
                channel: 0,
            });
            self.entered.store(true, Ordering::SeqCst);
            while !self.release.load(Ordering::Relaxed) {
                if cancel.load(Ordering::Relaxed) {
                    return Ok(RestoreOutcome::Cancelled);
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            Ok(RestoreOutcome::Complete(channels.to_vec()))
        }
    }

    struct BlockingOpener {
        entered: Arc<AtomicBool>,
        release: Arc<AtomicBool>,
    }

    impl BackendOpener for BlockingOpener {
        fn gpu_available(&self) -> bool {
            false
        }
        fn open(&self, _device: Device) -> Result<Box<dyn RestoreBackend>, InferenceError> {
            Ok(Box::new(BlockingBackend {
                entered: self.entered.clone(),
                release: self.release.clone(),
            }))
        }
    }

    /// A backend that holds until the test releases it and ignores
    /// the cancel token. It proves a waiting job ends while the
    /// running job still cannot end.
    struct HeldBackend {
        entered: Arc<AtomicBool>,
        release: Arc<AtomicBool>,
    }

    impl RestoreBackend for HeldBackend {
        fn restore(
            &self,
            channels: &[Vec<f32>],
            _settings: &RestoreSettings,
            progress: &mut dyn FnMut(RestoreProgress),
            _cancel: &AtomicBool,
        ) -> Result<RestoreOutcome, InferenceError> {
            progress(RestoreProgress {
                chunk: 0,
                chunks: 1,
                channel: 0,
            });
            self.entered.store(true, Ordering::SeqCst);
            while !self.release.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(1));
            }
            Ok(RestoreOutcome::Complete(channels.to_vec()))
        }
    }

    struct HeldOpener {
        entered: Arc<AtomicBool>,
        release: Arc<AtomicBool>,
    }

    impl BackendOpener for HeldOpener {
        fn gpu_available(&self) -> bool {
            false
        }

        fn open(&self, _device: Device) -> Result<Box<dyn RestoreBackend>, InferenceError> {
            Ok(Box::new(HeldBackend {
                entered: self.entered.clone(),
                release: self.release.clone(),
            }))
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
            panic!("fake backend panic");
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

    /// Whether this process runs as the root user. A root user ignores a
    /// folder mode, so a test that denies write access by mode must skip.
    #[cfg(unix)]
    fn unix_runs_as_root() -> bool {
        std::process::Command::new("id")
            .arg("-u")
            .output()
            .map(|output| String::from_utf8_lossy(&output.stdout).trim() == "0")
            .unwrap_or(false)
    }

    fn batch_item(service: &BridgeService, input_dir: &Path, input_path: &Path) -> BatchItemInput {
        let path_text = input_path.to_string_lossy().into_owned();
        let (size_bytes, modified_at) = match fs::metadata(input_path) {
            Ok(meta) => (
                i64::try_from(meta.len()).unwrap_or(0),
                meta.modified()
                    .ok()
                    .and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok())
                    .map(|span| i64::try_from(span.as_secs()).unwrap_or(0))
                    .unwrap_or(0),
            ),
            Err(_) => (0, 0),
        };
        service
            .store_retry(|store| {
                store.upsert_triage_item(&TriageItem {
                    path: path_text.clone(),
                    scan_root: Some(input_dir.to_string_lossy().into_owned()),
                    size_bytes,
                    modified_at,
                    analysis_version: 1,
                    container: None,
                    codec: None,
                    bitrate_kbps: None,
                    sample_rate_hz: None,
                    bit_depth: None,
                    duration_seconds: None,
                    spectral_cutoff_hz: None,
                    verdict: Verdict::Restore,
                    reason: None,
                    scanned_at: 0,
                })
            })
            .expect("triage row seeds");
        BatchItemInput {
            input_root: input_dir.to_string_lossy().into_owned(),
            input_path: path_text,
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
        assert!(
            error.detail.contains("bogus_key"),
            "detail: {}",
            error.detail
        );
        assert!(
            !error.message.contains("bogus_key"),
            "message must stay plain: {}",
            error.message
        );
        assert!(
            !error.message.contains("unknown field"),
            "message must not be raw serde text"
        );

        let bad_format = serde_json::json!({ "output_format": "m4a" });
        let error = service
            .set_settings(bad_format.as_object().expect("object"))
            .expect_err("bad format must fail");
        assert_eq!(error.code, ErrorCode::InvalidSettings);
        assert!(
            error.detail.contains("output_format"),
            "detail: {}",
            error.detail
        );

        let bad_type = serde_json::json!({ "restore_default": "yes" });
        let error = service
            .set_settings(bad_type.as_object().expect("object"))
            .expect_err("bad type must fail");
        assert_eq!(error.code, ErrorCode::InvalidSettings);

        let good = serde_json::json!({ "output_format": "wav", "restore_default": false });
        let view = service
            .set_settings(good.as_object().expect("object"))
            .expect("good patch applies");
        assert_eq!(view.output_format, OutputFormatView::Wav);
        assert!(!view.restore_default);
        assert_eq!(view.device, DeviceSetting::Auto);
        assert!(view.volume_matching);
        assert_eq!(view.output_folder, None);
    }

    #[test]
    fn ticket76_settings_accept_mp3_and_ogg_formats() {
        let work = TempWorkspace::new("ticket76-formats");
        let service = service_in(&work);
        for word in ["mp3", "ogg"] {
            let patch = serde_json::json!({ "output_format": word });
            let view = service
                .set_settings(patch.as_object().expect("object"))
                .unwrap_or_else(|error| panic!("{word} must be accepted: {error:?}"));
            assert_eq!(view.output_format.as_str(), word);
        }
    }

    #[test]
    fn ticket76_settings_remember_bitrate_per_format_and_refuse_500() {
        let work = TempWorkspace::new("ticket76-bitrate");
        let service = service_in(&work);
        for (key, word, expected) in [
            ("mp3_bitrate", "mp3_bitrate", 192_u32),
            ("ogg_bitrate", "ogg_bitrate", 500_u32),
            ("opus_bitrate", "opus_bitrate", 128_u32),
        ] {
            let patch = serde_json::json!({ word: expected });
            service
                .set_settings(patch.as_object().expect("object"))
                .unwrap_or_else(|error| panic!("{word} must be accepted: {error:?}"));
            let stored = {
                let store = service.store.lock().expect("store lock");
                store.setting(key).expect("read the stored setting")
            };
            assert_eq!(stored.as_deref(), Some(expected.to_string().as_str()));
        }
        for (key, name) in [("mp3_bitrate", "MP3"), ("opus_bitrate", "Opus")] {
            let patch = serde_json::json!({ key: 500 });
            let error = service
                .set_settings(patch.as_object().expect("object"))
                .expect_err("500 must be refused");
            assert_eq!(error.code, ErrorCode::InvalidSettings);
            assert!(error.message.contains("500"), "{}", error.message);
            assert!(error.message.contains(name), "{}", error.message);
        }
    }

    #[test]
    fn ticket76_old_opus_setting_reads_256_and_defaults_are_per_format() {
        let work = TempWorkspace::new("ticket76-defaults");
        let service = service_in(&work);
        {
            let store = service.store.lock().expect("store lock");
            store
                .set_setting("output_format", "opus")
                .expect("seed opus");
        }
        let view = serde_json::to_value(service.get_settings().expect("settings read"))
            .expect("serialize the settings view");
        assert_eq!(view["opusBitrate"], 256, "{view}");
        assert_eq!(view["mp3Bitrate"], 320, "{view}");
        assert_eq!(view["oggBitrate"], 320, "{view}");
    }

    #[test]
    fn ticket76_typed_settings_patch_carries_the_bitrate_fields() {
        let work = TempWorkspace::new("ticket76-typed-bitrate");
        let service = service_in(&work);
        let patch: SettingsPatch = serde_json::from_value(serde_json::json!({ "oggBitrate": 500 }))
            .expect("the typed patch carries oggBitrate");
        let view = service
            .set_settings_patch(&patch)
            .expect("the patch applies");
        let value = serde_json::to_value(&view).expect("serialize the view");
        assert_eq!(value["oggBitrate"], 500, "{value}");
        let bad: Result<SettingsPatch, _> =
            serde_json::from_value(serde_json::json!({ "mp3Bitrate": "high" }));
        assert!(bad.is_err(), "a word is not a bitrate number");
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
        assert_eq!(view.device, DeviceSetting::Cpu);
        assert!(!view.volume_matching);
    }

    #[test]
    fn theme_defaults_to_system_on_a_fresh_database() {
        let work = TempWorkspace::new("theme-default");
        let service = service_in(&work);
        let view = serde_json::to_value(service.get_settings().expect("settings read"))
            .expect("serialize the settings view");
        assert_eq!(view["theme"], "system", "{view}");
        assert_eq!(view["invalidKeys"], serde_json::json!([]), "{view}");
    }

    #[test]
    fn theme_reads_and_writes_each_word_across_restart() {
        let work = TempWorkspace::new("theme-round-trip");
        let service = service_in(&work);
        for word in ["light", "dark", "system"] {
            let patch = serde_json::json!({ "theme": word });
            let view = service
                .set_settings(patch.as_object().expect("object"))
                .unwrap_or_else(|error| panic!("theme {word} must be accepted: {error:?}"));
            let value = serde_json::to_value(&view).expect("serialize the view");
            assert_eq!(value["theme"], word, "{value}");
            let stored = {
                let store = service.store.lock().expect("store lock");
                store.setting("theme").expect("read the stored setting")
            };
            assert_eq!(stored.as_deref(), Some(word));
            let restarted = service_in(&work);
            let restarted_view =
                serde_json::to_value(restarted.get_settings().expect("settings read"))
                    .expect("serialize the restarted view");
            assert_eq!(restarted_view["theme"], word, "{restarted_view}");
        }
    }

    #[test]
    fn theme_refuses_an_unknown_word_and_writes_nothing() {
        let work = TempWorkspace::new("theme-refused");
        let service = service_in(&work);
        let dark = serde_json::json!({ "theme": "dark" });
        service
            .set_settings(dark.as_object().expect("object"))
            .expect("dark must be accepted first");
        let bad_word = serde_json::json!({ "theme": "midnight" });
        let error = service
            .set_settings(bad_word.as_object().expect("object"))
            .expect_err("a word outside the set must fail");
        assert_eq!(error.code, ErrorCode::InvalidSettings);
        assert!(
            error.detail.contains("theme") && error.detail.contains("midnight"),
            "detail must name the key and value: {}",
            error.detail
        );
        let bad_type = serde_json::json!({ "theme": true });
        let error = service
            .set_settings(bad_type.as_object().expect("object"))
            .expect_err("a non-string theme must fail");
        assert_eq!(error.code, ErrorCode::InvalidSettings);
        assert!(
            error.detail.contains("theme"),
            "detail must name the key: {}",
            error.detail
        );
        let view = serde_json::to_value(service.get_settings().expect("settings read"))
            .expect("serialize the settings view");
        assert_eq!(view["theme"], "dark", "{view}");
    }

    #[test]
    fn theme_falls_back_to_system_and_names_the_key() {
        let work = TempWorkspace::new("theme-fallback");
        let service = service_in(&work);
        {
            let store = service.store.lock().expect("store lock");
            store.set_setting("theme", "sepia").expect("seed bad theme");
        }
        let view = serde_json::to_value(service.get_settings().expect("settings read"))
            .expect("serialize the settings view");
        assert_eq!(view["theme"], "system", "{view}");
        assert_eq!(view["invalidKeys"], serde_json::json!(["theme"]), "{view}");
    }

    #[test]
    fn theme_typed_settings_patch_carries_the_theme_field() {
        let work = TempWorkspace::new("theme-typed");
        let service = service_in(&work);
        let patch: SettingsPatch = serde_json::from_value(serde_json::json!({ "theme": "dark" }))
            .expect("the typed patch carries theme");
        let view = service
            .set_settings_patch(&patch)
            .expect("the theme patch applies");
        let value = serde_json::to_value(&view).expect("serialize the view");
        assert_eq!(value["theme"], "dark", "{value}");
        let bad: Result<SettingsPatch, _> =
            serde_json::from_value(serde_json::json!({ "theme": "sepia" }));
        assert!(bad.is_err(), "a word outside the set must not parse");
    }

    #[test]
    fn output_folder_check_passes_a_usable_folder_and_leaves_no_file() {
        let work = TempWorkspace::new("outfolder");
        let folder = work.dir("out");
        let view = check_output_folder(&folder);
        assert_eq!(view.path, folder.to_string_lossy().into_owned());
        assert!(view.ok);
        assert_eq!(view.reason, None);
        assert!(
            view.message.contains(&*folder.to_string_lossy()),
            "{}",
            view.message
        );
        assert_eq!(
            fs::read_dir(&folder).expect("read dir").count(),
            0,
            "probe file must be gone"
        );
    }

    #[test]
    fn output_folder_check_reports_a_missing_folder_and_creates_nothing() {
        let work = TempWorkspace::new("outfolder-missing");
        let missing = work.root.join("missing");
        let view = check_output_folder(&missing);
        assert!(!view.ok);
        assert_eq!(view.reason, Some(OutputFolderReason::Missing));
        assert!(view.message.contains("does not exist"), "{}", view.message);
        assert!(
            view.message.contains(&*missing.to_string_lossy()),
            "{}",
            view.message
        );
        assert!(!missing.exists(), "the check must not create the folder");
    }

    #[test]
    fn output_folder_check_reports_missing_below_an_existing_folder() {
        let work = TempWorkspace::new("outfolder-nested");
        let existing = work.dir("here");
        let nested = existing.join("one").join("two");
        let view = check_output_folder(&nested);
        assert_eq!(view.reason, Some(OutputFolderReason::Missing));
        assert!(!existing.join("one").exists(), "no parent may be created");
    }

    #[test]
    fn output_folder_check_reports_a_file_path() {
        let work = TempWorkspace::new("folder-message");
        let file = work.root.join("a-file.txt");
        fs::write(&file, b"x").expect("write file");
        let view = check_output_folder(&file);
        assert!(!view.ok);
        assert_eq!(view.reason, Some(OutputFolderReason::NotAFolder));
        assert!(view.message.contains("a-file.txt"), "{}", view.message);
        assert!(view.message.contains("not a folder"), "{}", view.message);
    }

    #[test]
    fn output_folder_validate_service_returns_typed_answers() {
        let work = TempWorkspace::new("folder-validate-service");
        let service = service_in(&work);
        let folder = work.dir("out");
        let text = folder.to_string_lossy().into_owned();
        let view = service
            .validate_output_folder(&text)
            .expect("a usable folder answers");
        assert!(view.ok);
        assert_eq!(view.path, text);

        let missing_text = work.root.join("gone").to_string_lossy().into_owned();
        let view = service
            .validate_output_folder(&missing_text)
            .expect("a missing folder answers typed, not an error");
        assert!(!view.ok);
        assert_eq!(view.reason, Some(OutputFolderReason::Missing));
        assert_eq!(view.path, missing_text);

        let error = service
            .validate_output_folder("relative/out")
            .expect_err("a relative text fails path parsing");
        assert_eq!(error.code, ErrorCode::InvalidPath);
    }

    #[cfg(windows)]
    #[test]
    fn output_folder_check_reports_a_drive_that_is_not_there() {
        let letter =
            (b'A'..=b'Z').find(|byte| !Path::new(&format!("{}:\\", *byte as char)).exists());
        let Some(letter) = letter else {
            return;
        };
        let path = PathBuf::from(format!("{}:\\melomae-out", letter as char));
        let view = check_output_folder(&path);
        assert!(!view.ok);
        assert_eq!(view.reason, Some(OutputFolderReason::DriveMissing));
        assert!(view.message.contains("drive"), "{}", view.message);
        assert!(
            view.message.contains(&*path.to_string_lossy()),
            "{}",
            view.message
        );
    }

    #[cfg(windows)]
    #[test]
    fn output_folder_check_handles_a_unicode_name() {
        let work = TempWorkspace::new("outfolder-unicode");
        let folder = work.dir("音楽🎵 café");
        let view = check_output_folder(&folder);
        assert!(view.ok, "{}", view.message);
        assert_eq!(view.path, folder.to_string_lossy().into_owned());
    }

    #[cfg(windows)]
    #[test]
    fn output_folder_check_answers_for_a_drive_root_without_leaving_a_probe() {
        let work = TempWorkspace::new("outfolder-root");
        let mut root = work.root.clone();
        while let Some(parent) = root.parent() {
            root = parent.to_path_buf();
        }
        let view = check_output_folder(&root);
        if view.ok {
            assert_eq!(view.reason, None);
        } else {
            assert_eq!(view.reason, Some(OutputFolderReason::NoWriteAccess));
            assert!(
                view.message.contains(&*root.to_string_lossy()),
                "{}",
                view.message
            );
        }
        let leftovers = fs::read_dir(&root)
            .expect("read root")
            .filter_map(|entry| entry.ok())
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".melomae-write-check-")
            })
            .count();
        assert_eq!(leftovers, 0, "no probe may stay in the drive root");
    }

    #[cfg(windows)]
    #[test]
    fn output_folder_check_ignores_the_readonly_attribute() {
        let work = TempWorkspace::new("outfolder-readonly-attr");
        let folder = work.dir("out");
        let mut permissions = fs::metadata(&folder).expect("metadata reads").permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&folder, permissions).expect("set readonly attribute");
        let view = check_output_folder(&folder);
        assert!(view.ok, "the attribute is not the answer: {}", view.message);
    }

    #[cfg(windows)]
    #[test]
    fn output_folder_check_handles_a_path_longer_than_260_characters() {
        let work = TempWorkspace::new("outfolder-long");
        let segment = "melomae-long-segment-0123456789";
        let mut folder = work.root.clone();
        while folder.as_os_str().len() <= 260 {
            folder = folder.join(segment);
            let verbatim = PathBuf::from(format!(r"\\?\{folder}", folder = folder.display()));
            fs::create_dir_all(&verbatim).expect("create long segment");
        }
        assert!(folder.as_os_str().len() > 260);
        let view = check_output_folder(&folder);
        assert!(
            view.ok,
            "a long existing folder is usable: {}",
            view.message
        );
        let verbatim = PathBuf::from(format!(r"\\?\{folder}", folder = folder.display()));
        let leftovers = fs::read_dir(&verbatim)
            .expect("read long folder")
            .filter_map(|entry| entry.ok())
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".melomae-write-check-")
            })
            .count();
        assert_eq!(leftovers, 0, "no probe may stay in the long folder");
    }

    #[cfg(windows)]
    #[test]
    fn output_folder_check_reports_a_folder_without_write_permission() {
        let work = TempWorkspace::new("outfolder-denied");
        let folder = work.dir("denied");
        let deny = std::process::Command::new("icacls")
            .arg(&folder)
            .arg("/deny")
            .arg("*S-1-1-0:(OI)(CI)(W)")
            .output()
            .expect("icacls runs");
        assert!(deny.status.success(), "icacls deny must succeed");
        let view = check_output_folder(&folder);
        assert!(!view.ok);
        assert_eq!(view.reason, Some(OutputFolderReason::NoWriteAccess));
        assert!(
            view.message.contains(&*folder.to_string_lossy()),
            "{}",
            view.message
        );
        let restore = std::process::Command::new("icacls")
            .arg(&folder)
            .arg("/remove:d")
            .arg("*S-1-1-0")
            .output()
            .expect("icacls runs again");
        assert!(restore.status.success(), "icacls restore must succeed");
        let view = check_output_folder(&folder);
        assert!(view.ok, "rights are back: {}", view.message);
    }

    #[test]
    fn folder_refusal_detail_holds_the_system_text_when_it_says_more() {
        let refusal = CommandError::folder_refusal(
            ErrorCode::OutputFolderUnusable,
            "Melomae cannot write in the output folder X. Pick a folder with write access.",
            "Access is denied. (os error 5)",
        );
        assert_eq!(
            refusal.detail, "Access is denied. (os error 5)",
            "the detail holds the system text"
        );

        let same = CommandError::folder_refusal(
            ErrorCode::OutputFolderInvalid,
            "The output folder X does not exist.",
            "The output folder X does not exist.",
        );
        assert!(same.detail.is_empty(), "the same text holds no detail");

        let empty = CommandError::folder_refusal(
            ErrorCode::OutputFolderInvalid,
            "The output folder X does not exist.",
            "",
        );
        assert!(empty.detail.is_empty(), "no system text holds no detail");
    }

    #[cfg(windows)]
    #[test]
    fn output_folder_save_detail_holds_the_system_text_for_a_denied_folder() {
        let work = TempWorkspace::new("outfolder-save-denied");
        let service = service_in(&work);
        let folder = work.dir("denied");
        let deny = std::process::Command::new("icacls")
            .arg(&folder)
            .arg("/deny")
            .arg("*S-1-1-0:(OI)(CI)(W)")
            .output()
            .expect("icacls runs");
        assert!(deny.status.success(), "icacls deny must succeed");
        let patch = serde_json::json!({ "output_folder": folder.to_string_lossy().into_owned() });
        let error = service
            .set_settings(patch.as_object().expect("object"))
            .expect_err("a folder without write access refuses the save");
        let restore = std::process::Command::new("icacls")
            .arg(&folder)
            .arg("/remove:d")
            .arg("*S-1-1-0")
            .output()
            .expect("icacls runs again");
        assert!(restore.status.success(), "icacls restore must succeed");
        assert_eq!(error.code, ErrorCode::OutputFolderUnusable);
        assert!(
            error.message.contains("cannot write"),
            "the typed message stands: {}",
            error.message
        );
        assert!(
            error.detail.contains("os error"),
            "the detail holds the system text: {}",
            error.detail
        );
    }

    /// Off Windows a read-only folder mode is the deny. A root user writes into
    /// the folder whatever the mode says, so the test skips there, like the
    /// triage scan deny tests in `crates/melomae-core/tests/triage_scan.rs`.
    #[cfg(unix)]
    #[test]
    fn output_folder_save_detail_holds_the_system_text_for_a_denied_folder() {
        use std::os::unix::fs::PermissionsExt;
        if unix_runs_as_root() {
            eprintln!("skip: a root user ignores the folder mode, so the write still works");
            return;
        }
        let work = TempWorkspace::new("outfolder-save-denied");
        let service = service_in(&work);
        let folder = work.dir("denied");
        let original = fs::metadata(&folder)
            .expect("metadata reads")
            .permissions()
            .mode();
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o500))
            .expect("set the read-only mode");
        let patch = serde_json::json!({ "output_folder": folder.to_string_lossy().into_owned() });
        let error = service
            .set_settings(patch.as_object().expect("object"))
            .expect_err("a folder without write access refuses the save");
        fs::set_permissions(&folder, fs::Permissions::from_mode(original))
            .expect("restore the folder mode");
        assert_eq!(error.code, ErrorCode::OutputFolderUnusable);
        assert!(
            error.message.contains("cannot write"),
            "the typed message stands: {}",
            error.message
        );
        assert!(
            error.detail.contains("os error"),
            "the detail holds the system text: {}",
            error.detail
        );
    }

    #[test]
    fn output_folder_save_refuses_a_bad_folder_and_keeps_the_last_good_value() {
        let work = TempWorkspace::new("outfolder-save-bad");
        let service = service_in(&work);
        let good = work.dir("good");
        let good_text = good.to_string_lossy().into_owned();
        let patch = serde_json::json!({ "output_folder": good_text.clone() });
        service
            .set_settings(patch.as_object().expect("object"))
            .expect("the good folder saves");
        assert_eq!(
            service.get_settings().expect("settings read").output_folder,
            Some(good_text.clone())
        );

        let missing = work.root.join("missing");
        let missing_text = missing.to_string_lossy().into_owned();
        let patch = serde_json::json!({
            "output_folder": missing_text.clone(),
            "device": "cpu",
        });
        let error = service
            .set_settings(patch.as_object().expect("object"))
            .expect_err("a missing folder refuses the save");
        assert_eq!(error.code, ErrorCode::OutputFolderInvalid);
        assert!(
            error.message.contains("does not exist"),
            "{}",
            error.message
        );
        assert!(error.message.contains(&missing_text), "{}", error.message);
        assert!(
            error.message.contains("pick an existing folder"),
            "a save keeps the pick advice: {}",
            error.message
        );
        assert!(error.detail.is_empty(), "{}", error.detail);
        let settings = service.get_settings().expect("settings read");
        assert_eq!(settings.output_folder, Some(good_text));
        assert_eq!(
            settings.device,
            DeviceSetting::Auto,
            "no key of the refused patch is written"
        );

        let file = work.root.join("a-file.txt");
        fs::write(&file, b"x").expect("write file");
        let patch = serde_json::json!({ "output_folder": file.to_string_lossy() });
        let error = service
            .set_settings(patch.as_object().expect("object"))
            .expect_err("a file path refuses the save");
        assert_eq!(error.code, ErrorCode::OutputFolderInvalid);
        assert!(error.message.contains("not a folder"), "{}", error.message);
        assert!(error.detail.is_empty(), "{}", error.detail);
        assert_eq!(
            service.get_settings().expect("settings read").output_folder,
            Some(good.to_string_lossy().into_owned())
        );
    }

    #[test]
    fn output_folder_save_still_clears_with_an_empty_value() {
        let work = TempWorkspace::new("outfolder-save-clear");
        let service = service_in(&work);
        set_output_folder(&service, &work.dir("out"));
        let patch = serde_json::json!({ "output_folder": "" });
        service
            .set_settings(patch.as_object().expect("object"))
            .expect("an empty value clears");
        assert_eq!(
            service.get_settings().expect("settings read").output_folder,
            None
        );
    }

    #[test]
    fn output_folder_status_reads_the_stored_folder_without_a_save() {
        let work = TempWorkspace::new("outfolder-status");
        let service = service_in(&work);
        assert_eq!(
            service.output_folder_status().expect("status answers"),
            None,
            "no stored folder reads as null"
        );
        let folder = work.dir("out");
        set_output_folder(&service, &folder);
        let view = service
            .output_folder_status()
            .expect("status answers")
            .expect("a stored folder has a status");
        assert!(view.ok, "{}", view.message);
        assert_eq!(view.path, folder.to_string_lossy());

        fs::remove_dir_all(&folder).expect("delete the stored folder");
        let view = service
            .output_folder_status()
            .expect("status answers after the delete")
            .expect("a stored folder has a status");
        assert!(!view.ok);
        assert_eq!(view.reason, Some(OutputFolderReason::Missing));
        assert!(view.message.contains("does not exist"), "{}", view.message);
    }

    #[test]
    fn output_folder_status_names_a_stored_text_that_is_no_path() {
        let work = TempWorkspace::new("outfolder-status-bad-text");
        let service = service_in(&work);
        service
            .store_retry(|store| store.set_setting("output_folder", "relative/out"))
            .expect("seed stored text");
        let view = service
            .output_folder_status()
            .expect("status answers typed")
            .expect("a stored text has a status");
        assert!(!view.ok);
        assert_eq!(view.reason, Some(OutputFolderReason::Missing));
        assert_eq!(view.path, "relative/out");
        assert!(
            view.message.contains("not a valid folder path"),
            "{}",
            view.message
        );
    }

    #[test]
    fn output_folder_first_run_save_uses_the_same_check() {
        let work = TempWorkspace::new("outfolder-first-run");
        let service = service_in(&work);
        let missing = work.root.join("missing");
        let patch = serde_json::json!({ "output_folder": missing.to_string_lossy() });
        let error = service
            .set_settings(patch.as_object().expect("object"))
            .expect_err("the first run refuses a missing folder too");
        assert_eq!(error.code, ErrorCode::OutputFolderInvalid);
        assert_eq!(
            service.get_settings().expect("settings read").output_folder,
            None
        );
        let folder = work.dir("out");
        set_output_folder(&service, &folder);
        let view = service
            .complete_setup_step(SetupStep::OutputFolder)
            .expect("the step completes after a good save");
        assert!(view.completed_steps.contains(&SetupStep::OutputFolder));
    }

    #[test]
    fn batch_start_refuses_a_folder_that_went_away_and_creates_no_job() {
        let (work, input_dir, output_dir) = setup_batch_workspace("batch-folder-gone");
        let service = service_in(&work);
        set_output_folder(&service, &output_dir);
        fs::remove_dir_all(&output_dir).expect("delete the stored folder");
        let mut item = batch_item(&service, &input_dir, &input_dir.join("song.wav"));
        item.restore_enabled = false;
        let error = service
            .start_batch(vec![item], Arc::new(CollectSink::default()))
            .expect_err("the batch start refuses the gone folder");
        assert_eq!(error.code, ErrorCode::OutputFolderInvalid);
        assert!(
            error.message.contains("does not exist"),
            "{}",
            error.message
        );
        assert!(
            error.message.contains("pick an existing folder"),
            "a start keeps the pick advice: {}",
            error.message
        );
        assert!(
            error.message.contains(&*output_dir.to_string_lossy()),
            "{}",
            error.message
        );
        assert!(error.detail.is_empty(), "{}", error.detail);
        assert_eq!(
            service.list_jobs().expect("jobs list").len(),
            0,
            "no job may be created"
        );
    }

    #[test]
    fn folder_check_holds_no_run_claim_and_a_second_press_gets_the_right_answer() {
        let (work, input_dir, output_dir) = setup_batch_workspace("folder-check-claim");
        let service = service_in(&work);
        set_output_folder(&service, &output_dir);
        insert_queued_job(
            &service,
            &input_dir,
            &input_dir.join("song.wav"),
            &output_dir,
            false,
        );
        let entered = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let release = Arc::new(AtomicBool::new(false));
        let seam_entered = entered.clone();
        let seam_release = release.clone();
        service.set_folder_check_seam(Some(Arc::new(move |_path: &Path| {
            seam_entered.fetch_add(1, Ordering::SeqCst);
            while !seam_release.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(1));
            }
        })));
        let claim_is_none = |service: &Arc<BridgeService>| {
            service
                .run_claim
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .is_none()
        };
        let spawn_resume = |service: &Arc<BridgeService>| {
            let (tx, rx) = std::sync::mpsc::channel();
            let worker = service.clone();
            std::thread::spawn(move || {
                let result = worker.resume_batch_with_opener(
                    Arc::new(SlowOpener {
                        delay: Duration::ZERO,
                    }),
                    Arc::new(CollectSink::default()),
                );
                let _ = tx.send(result.map(|ack| ack.attempt_id).map_err(|e| e.code));
            });
            rx
        };
        let wait_entered = |count: u64| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while entered.load(Ordering::SeqCst) < count {
                assert!(
                    Instant::now() < deadline,
                    "the folder check seam reached {count} entries"
                );
                std::thread::sleep(Duration::from_millis(1));
            }
        };

        let first = spawn_resume(&service);
        wait_entered(1);
        assert!(
            claim_is_none(&service),
            "no run claim stands while the folder check runs"
        );
        let second = spawn_resume(&service);
        wait_entered(2);
        assert!(
            claim_is_none(&service),
            "still no run claim while both checks run"
        );

        release.store(true, Ordering::Relaxed);
        let first_result = first
            .recv_timeout(Duration::from_secs(10))
            .expect("the first press answers");
        let second_result = second
            .recv_timeout(Duration::from_secs(10))
            .expect("the second press answers");
        let results = [first_result, second_result];
        let started = results.iter().filter(|result| result.is_ok()).count();
        let refused = results
            .iter()
            .filter(|result| **result == Err(ErrorCode::BatchAlreadyRunning))
            .count();
        assert_eq!(started, 1, "one batch runs: {results:?}");
        assert_eq!(
            refused, 1,
            "the other press gets the running answer: {results:?}"
        );
    }

    #[test]
    fn resume_checks_a_new_waiting_root_that_appears_during_the_folder_check() {
        let (work, input_dir, output_dir) = setup_batch_workspace("folder-check-new-root");
        let service = service_in(&work);
        set_output_folder(&service, &output_dir);
        let first_song = input_dir.join("song.wav");
        let first_job = insert_queued_job(&service, &input_dir, &first_song, &output_dir, false);

        let second_root = work.dir("second-output");
        let second_song = input_dir.join("second.wav");
        fs::copy(fixture_wav(), &second_song).expect("copy second fixture");

        let checked = Arc::new(std::sync::Mutex::new(Vec::<PathBuf>::new()));
        let checked_in = checked.clone();
        let inserted = Arc::new(AtomicBool::new(false));
        let inserted_in = inserted.clone();
        let service_weak = Arc::downgrade(&service);
        let second_root_in = second_root.clone();
        let second_song_in = second_song.clone();
        let input_dir_in = input_dir.clone();
        service.set_folder_check_seam(Some(Arc::new(move |path: &Path| {
            checked_in
                .lock()
                .expect("checked lock")
                .push(path.to_path_buf());
            if !inserted_in.swap(true, Ordering::SeqCst) {
                let service = service_weak.upgrade().expect("service alive");
                insert_queued_job(
                    &service,
                    &input_dir_in,
                    &second_song_in,
                    &second_root_in,
                    false,
                );
            }
        })));

        let sink = Arc::new(CollectSink::default());
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = service.clone();
        let sink_worker = sink.clone();
        let handle = std::thread::spawn(move || {
            let result = worker.resume_batch_with_opener(
                Arc::new(SlowOpener {
                    delay: Duration::ZERO,
                }),
                sink_worker,
            );
            let _ = tx.send(result.map(|ack| ack.attempt_id).map_err(|error| error.code));
        });
        let started = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("the resume start returns and the loop ends")
            .expect("resume starts");
        assert!(started >= 1);
        let _ = handle.join();
        wait_for("batch finished event", || finished_batch(&sink).is_some());

        let checked_paths = checked.lock().expect("checked lock").clone();
        assert!(
            checked_paths.iter().any(|path| path == &output_dir),
            "the first root is checked: {checked_paths:?}"
        );
        assert!(
            checked_paths.iter().any(|path| path == &second_root),
            "the new waiting root is checked: {checked_paths:?}"
        );
        assert!(
            checked_paths
                .iter()
                .filter(|path| *path == &output_dir)
                .count()
                >= 2,
            "both roots are checked again after the set changes: {checked_paths:?}"
        );
        let finished_events = sink
            .events()
            .iter()
            .filter(|event| matches!(&event.payload, BridgeEventPayload::BatchFinished { .. }))
            .count();
        assert_eq!(finished_events, 1, "exactly one batch runs");
        let report = finished_batch(&sink).expect("finished report");
        assert_eq!(
            report.outcomes.len(),
            2,
            "both queued jobs run in one batch"
        );
        let job_ids: Vec<i64> = report.outcomes.iter().map(|one| one.job_id).collect();
        assert!(
            job_ids.contains(&first_job),
            "the first job is in the batch: {job_ids:?}"
        );
        assert_eq!(report.outcomes[0].result, JobResultView::Restored);
        assert_eq!(report.outcomes[1].result, JobResultView::Restored);
        assert!(output_dir.join("song.flac").is_file());
        assert!(second_root.join("second.flac").is_file());
    }

    #[test]
    fn fresh_start_keeps_the_checked_folder_when_the_setting_changes_during_the_check() {
        let (work, input_dir, output_dir) = setup_batch_workspace("folder-check-setting-change");
        let service = service_in(&work);
        set_output_folder(&service, &output_dir);
        let other_dir = work.dir("other-output");
        let input_path = input_dir.join("song.wav");
        let mut item = batch_item(&service, &input_dir, &input_path);
        item.restore_enabled = false;

        let changed = Arc::new(AtomicBool::new(false));
        let changed_in = changed.clone();
        let service_weak = Arc::downgrade(&service);
        let other_text = other_dir.to_string_lossy().into_owned();
        service.set_folder_check_seam(Some(Arc::new(move |_path: &Path| {
            if !changed_in.swap(true, Ordering::SeqCst) {
                let service = service_weak.upgrade().expect("service alive");
                let patch = serde_json::json!({ "output_folder": other_text });
                service
                    .set_settings(patch.as_object().expect("object"))
                    .expect("the folder picked during the check saves");
            }
        })));

        let sink = Arc::new(CollectSink::default());
        service
            .start_batch_with_opener(
                vec![item],
                Arc::new(SlowOpener {
                    delay: Duration::ZERO,
                }),
                sink.clone(),
            )
            .expect("the batch starts");
        wait_for("batch finished event", || finished_batch(&sink).is_some());
        let report = finished_batch(&sink).expect("finished report");
        assert_eq!(report.outcomes.len(), 1);
        assert_eq!(report.outcomes[0].result, JobResultView::Restored);
        assert_eq!(
            service.get_settings().expect("settings read").output_folder,
            Some(other_dir.to_string_lossy().into_owned()),
            "the setting change stands"
        );
        assert!(
            output_dir.join("song.flac").is_file(),
            "the output goes into the folder that was checked"
        );
        assert_eq!(
            fs::read_dir(&other_dir).expect("read other folder").count(),
            0,
            "the folder picked during the check gets no output"
        );
    }

    #[test]
    fn a_batch_that_ends_during_the_folder_check_lets_the_next_batch_start() {
        let (work, input_dir, output_dir) = setup_batch_workspace("folder-check-batch-ends");
        let service = service_in(&work);
        set_output_folder(&service, &output_dir);
        let first_song = input_dir.join("song.wav");
        let second_song = input_dir.join("second.wav");
        fs::copy(fixture_wav(), &second_song).expect("copy second fixture");

        let entered = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let first_sink = Arc::new(CollectSink::default());
        service
            .start_batch_with_opener(
                vec![batch_item(&service, &input_dir, &first_song)],
                Arc::new(BlockingOpener {
                    entered: entered.clone(),
                    release: release.clone(),
                }),
                first_sink.clone(),
            )
            .expect("the first batch starts");
        wait_for("the first batch held in restore", || {
            entered.load(Ordering::SeqCst)
        });

        let first_sink_seam = first_sink.clone();
        let release_seam = release.clone();
        let service_weak = Arc::downgrade(&service);
        let seam_entered = Arc::new(AtomicBool::new(false));
        let seam_entered_in = seam_entered.clone();
        service.set_folder_check_seam(Some(Arc::new(move |_path: &Path| {
            if !seam_entered_in.swap(true, Ordering::SeqCst) {
                release_seam.store(true, Ordering::Relaxed);
                let deadline = Instant::now() + Duration::from_secs(10);
                while finished_batch(&first_sink_seam).is_none() {
                    assert!(
                        Instant::now() < deadline,
                        "the running batch ends during the folder check"
                    );
                    std::thread::sleep(Duration::from_millis(1));
                }
                let service = service_weak.upgrade().expect("service alive");
                let slot_free = service.batch_slot.lock().expect("batch slot").is_none();
                assert!(
                    slot_free,
                    "the ended batch clears its slot during the check"
                );
            }
        })));

        let second_sink = Arc::new(CollectSink::default());
        let ack = service
            .start_batch_with_opener(
                vec![batch_item(&service, &input_dir, &second_song)],
                Arc::new(SlowOpener {
                    delay: Duration::ZERO,
                }),
                second_sink.clone(),
            )
            .expect("the next batch starts after the running one ends during its check");
        assert!(ack.attempt_id >= 1);
        wait_for("the second batch finished event", || {
            finished_batch(&second_sink).is_some()
        });
        assert_eq!(
            finished_batch(&first_sink).expect("first report").outcomes[0].result,
            JobResultView::Restored
        );
        assert_eq!(
            finished_batch(&second_sink)
                .expect("second report")
                .outcomes[0]
                .result,
            JobResultView::Restored
        );
        let claimed = service.claim_run(9800, ClaimKind::Batch);
        assert!(
            claimed.is_ok(),
            "no run claim stays after the second batch: {claimed:?}"
        );
        service.release_run(9800);
    }

    #[test]
    fn resume_refuses_when_the_stored_root_is_gone_and_keeps_every_file() {
        let (work, input_dir, output_dir) = setup_batch_workspace("resume-root-gone");
        let service = service_in(&work);
        set_output_folder(&service, &output_dir);
        let album = input_dir.join("album");
        fs::create_dir_all(&album).expect("album dir");
        fs::copy(fixture_wav(), album.join("song.wav")).expect("copy fixture");
        let job_id = insert_queued_job(
            &service,
            &input_dir,
            &album.join("song.wav"),
            &output_dir,
            false,
        );
        let output_file = output_dir.join("album").join("song.flac");
        let temp_file = output_dir.join("album").join(".song.flac.melomae-1-2.tmp");
        fs::create_dir_all(temp_file.parent().expect("temp parent")).expect("mirror dir");
        fs::write(&temp_file, b"partial").expect("temp file");
        service
            .store_retry(|store| {
                store.set_job_temp_path(job_id, Some(&temp_file.to_string_lossy()))
            })
            .expect("temp path records");
        let resume_file = resume_file_for_db(&work.db_path(), job_id);
        fs::create_dir_all(resume_file.parent().expect("resume parent")).expect("resume dir");
        fs::write(&resume_file, b"chunks").expect("resume file");

        fs::remove_dir_all(&output_dir).expect("delete the stored root");
        let error = service
            .resume_batch_with_opener(
                Arc::new(SlowOpener {
                    delay: Duration::ZERO,
                }),
                Arc::new(CollectSink::default()),
            )
            .expect_err("resume refuses the gone root");
        assert_eq!(error.code, ErrorCode::OutputFolderInvalid);
        assert!(
            error.message.contains("does not exist"),
            "{}",
            error.message
        );
        assert!(
            error.message.contains("Create the folder, then try again."),
            "a resume ends with try again: {}",
            error.message
        );
        assert!(
            !error.message.contains("pick"),
            "a resume picks nothing: {}",
            error.message
        );
        assert!(
            error.message.contains(&*output_dir.to_string_lossy()),
            "{}",
            error.message
        );
        assert!(error.detail.is_empty(), "{}", error.detail);
        let job = service
            .store_retry(|store| store.job(job_id))
            .expect("job reads");
        assert_eq!(job.state, JobState::Queued, "no job state changes");
        assert_eq!(
            fs::read(&resume_file).expect("resume file stays"),
            b"chunks"
        );

        // The root is back, only the Melomae-made mirror subfolder is
        // gone. The resume starts, and the encode makes the subfolder
        // again. That is not an error.
        fs::create_dir_all(&output_dir).expect("restore the root alone");
        let sink = Arc::new(CollectSink::default());
        service
            .resume_batch_with_opener(
                Arc::new(SlowOpener {
                    delay: Duration::ZERO,
                }),
                sink.clone(),
            )
            .expect("resume starts with the root back");
        wait_for("batch finished event", || finished_batch(&sink).is_some());
        assert!(output_file.is_file(), "the mirror subfolder was made again");
    }

    #[test]
    fn retry_refuses_when_the_recorded_root_is_gone() {
        let (work, input_dir, output_dir) = setup_batch_workspace("retry-root-gone");
        let service = service_in(&work);
        set_output_folder(&service, &output_dir);
        let job_id = insert_queued_job(
            &service,
            &input_dir,
            &input_dir.join("song.wav"),
            &output_dir,
            false,
        );
        service
            .store_retry(|store| store.transition_job(job_id, JobState::Failed))
            .expect("job fails");
        let resume_file = resume_file_for_db(&work.db_path(), job_id);
        fs::create_dir_all(resume_file.parent().expect("resume parent")).expect("resume dir");
        fs::write(&resume_file, b"chunks").expect("resume file");

        fs::remove_dir_all(&output_dir).expect("delete the stored root");
        let error = service
            .retry_job_with_opener(
                job_id,
                Arc::new(SlowOpener {
                    delay: Duration::ZERO,
                }),
                Arc::new(CollectSink::default()),
            )
            .expect_err("retry refuses the gone root");
        assert_eq!(error.code, ErrorCode::OutputFolderInvalid);
        assert!(
            error.message.contains("does not exist"),
            "{}",
            error.message
        );
        assert!(
            error.message.contains("Create the folder, then try again."),
            "a retry ends with try again: {}",
            error.message
        );
        assert!(
            !error.message.contains("pick"),
            "a retry picks nothing: {}",
            error.message
        );
        assert!(
            error.message.contains(&*output_dir.to_string_lossy()),
            "{}",
            error.message
        );
        assert!(error.detail.is_empty(), "{}", error.detail);
        let jobs = service.list_jobs().expect("jobs list");
        assert_eq!(jobs.len(), 1, "retry starts no new job row");
        let job = service
            .store_retry(|store| store.job(job_id))
            .expect("job reads");
        assert_eq!(job.state, JobState::Failed, "the old job keeps its state");
        assert_eq!(
            fs::read(&resume_file).expect("resume file stays"),
            b"chunks"
        );
    }

    #[cfg(windows)]
    #[test]
    fn resume_refuses_when_a_second_recorded_root_is_on_a_gone_drive() {
        let letter =
            (b'A'..=b'Z').find(|byte| !Path::new(&format!("{}:\\", *byte as char)).exists());
        let Some(letter) = letter else {
            return;
        };
        let (work, input_dir, output_dir) = setup_batch_workspace("resume-two-roots");
        let service = service_in(&work);
        set_output_folder(&service, &output_dir);
        let here_id = insert_queued_job(
            &service,
            &input_dir,
            &input_dir.join("song.wav"),
            &output_dir,
            false,
        );
        let gone_root = format!("{}:\\melomae-out", letter as char);
        let song_text = input_dir.join("song.wav").to_string_lossy().into_owned();
        let gone_id = service
            .store_retry(|store| {
                store.insert_jobs(&[(
                    song_text.clone(),
                    false,
                    Some(format!("{gone_root}\\song.flac")),
                    None,
                )])
            })
            .expect("second job inserts")[0];

        let error = service
            .resume_batch_with_opener(
                Arc::new(SlowOpener {
                    delay: Duration::ZERO,
                }),
                Arc::new(CollectSink::default()),
            )
            .expect_err("resume refuses the gone drive root");
        assert_eq!(error.code, ErrorCode::OutputFolderInvalid);
        assert!(error.message.contains("is not there"), "{}", error.message);
        assert!(error.message.contains(&gone_root), "{}", error.message);
        assert!(
            error.message.contains("Connect the drive, then try again."),
            "a resume ends with try again: {}",
            error.message
        );
        assert!(
            !error.message.contains("pick"),
            "a resume picks nothing: {}",
            error.message
        );
        assert!(error.detail.is_empty(), "{}", error.detail);
        for job_id in [here_id, gone_id] {
            let job = service
                .store_retry(|store| store.job(job_id))
                .expect("job reads");
            assert_eq!(job.state, JobState::Queued, "no job state changes");
        }
    }

    #[test]
    fn output_folder_checks_at_the_same_time_do_not_disturb_each_other() {
        let work = TempWorkspace::new("outfolder-concurrent");
        let folder = work.dir("out");
        let mut handles = Vec::new();
        for _ in 0..8 {
            let folder = folder.clone();
            handles.push(std::thread::spawn(move || check_output_folder(&folder)));
        }
        for handle in handles {
            let view = handle.join().expect("check thread finishes");
            assert!(view.ok, "{}", view.message);
        }
        assert_eq!(
            fs::read_dir(&folder).expect("read dir").count(),
            0,
            "no probe may stay after concurrent checks"
        );
    }

    #[test]
    fn replay_keeps_the_last_fallback_message_of_the_job() {
        let hub = EventHub::new_with_window(3, RunKind::Batch, Duration::from_secs(3600));
        let sink = Arc::new(CollectSink::default());
        hub.add_sink(sink.clone());
        hub.emit(
            Some(9),
            EventStage::Restoring,
            progress_payload(0, EventStage::Restoring),
        );
        let message_payload = match progress_payload(1, EventStage::Restoring) {
            BridgeEventPayload::BatchProgress { event } => BridgeEventPayload::BatchProgress {
                event: PipelineEventView {
                    message: Some("the GPU restore failed. Falling back to the CPU.".to_string()),
                    ..event
                },
            },
            other => other,
        };
        hub.emit(Some(9), EventStage::Restoring, message_payload);
        hub.emit(
            Some(9),
            EventStage::Restoring,
            progress_payload(2, EventStage::Restoring),
        );
        hub.flush_all();

        let late = Arc::new(CollectSink::default());
        hub.add_sink(late.clone());
        let replayed = late.events();
        assert!(
            replayed.iter().any(|event| matches!(
                &event.payload,
                BridgeEventPayload::BatchProgress { event } if event.message.is_some()
            )),
            "the fallback message must survive a reload: {replayed:?}"
        );
        assert!(
            replayed.iter().any(|event| matches!(
                &event.payload,
                BridgeEventPayload::BatchProgress { event } if event.chunk == Some(2)
            )),
            "the latest progress must still replay: {replayed:?}"
        );
    }

    #[test]
    fn replay_keeps_the_fallback_notice_behind_a_failed_ending() {
        let hub = EventHub::new_with_window(3, RunKind::Batch, Duration::from_secs(3600));
        let notice_payload = match progress_payload(1, EventStage::Restoring) {
            BridgeEventPayload::BatchProgress { event } => BridgeEventPayload::BatchProgress {
                event: PipelineEventView {
                    message: Some("the GPU restore failed. Falling back to the CPU.".to_string()),
                    chunk: None,
                    ..event
                },
            },
            other => other,
        };
        hub.emit(Some(9), EventStage::Restoring, notice_payload);
        hub.emit(
            Some(9),
            EventStage::Restoring,
            progress_payload(2, EventStage::Restoring),
        );
        hub.flush_all();
        let ending_payload = match progress_payload(0, EventStage::Failed) {
            BridgeEventPayload::BatchProgress { event } => BridgeEventPayload::BatchProgress {
                event: PipelineEventView {
                    message: Some("encode blew up".to_string()),
                    ..event
                },
            },
            other => other,
        };
        hub.emit(Some(9), EventStage::Failed, ending_payload);
        hub.flush_all();

        let late = Arc::new(CollectSink::default());
        hub.add_sink(late.clone());
        let replayed = late.events();
        assert_eq!(
            replayed.len(),
            3,
            "notice, chunk report, and ending must all replay: {replayed:?}"
        );
        let seqs: Vec<i64> = replayed.iter().map(|event| event.seq).collect();
        assert!(
            seqs.windows(2).all(|pair| pair[1] > pair[0]),
            "replay stands in seq order: {seqs:?}"
        );
        assert!(
            matches!(
                &replayed[0].payload,
                BridgeEventPayload::BatchProgress { event }
                    if event.message.as_deref() == Some("the GPU restore failed. Falling back to the CPU.")
            ),
            "the notice comes first: {replayed:?}"
        );
        assert!(
            matches!(
                &replayed[1].payload,
                BridgeEventPayload::BatchProgress { event } if event.chunk == Some(2)
            ),
            "the chunk report comes second: {replayed:?}"
        );
        assert!(
            matches!(
                &replayed[2].payload,
                BridgeEventPayload::BatchProgress { event }
                    if event.stage == EventStage::Failed
                        && event.message.as_deref() == Some("encode blew up")
            ),
            "the failed ending comes last: {replayed:?}"
        );
    }

    #[test]
    fn restoring_progress_carries_the_channel_count() {
        let (work, input_dir, output_dir) = setup_batch_workspace("progress-channels");
        let service = service_in(&work);
        set_output_folder(&service, &output_dir);
        let sink = Arc::new(CollectSink::default());
        service
            .start_batch_with_opener(
                vec![batch_item(
                    &service,
                    &input_dir,
                    &input_dir.join("song.wav"),
                )],
                Arc::new(SlowOpener {
                    delay: Duration::ZERO,
                }),
                sink.clone(),
            )
            .expect("batch starts");
        wait_for("batch finished event", || finished_batch(&sink).is_some());
        let progress_channels: Vec<usize> = sink
            .events()
            .iter()
            .filter_map(|envelope| match &envelope.payload {
                BridgeEventPayload::BatchProgress { event } => event.channels,
                _ => None,
            })
            .collect();
        assert_eq!(progress_channels, vec![2], "the screen needs the total");
    }

    #[test]
    fn job_view_carries_the_outcome_fields_after_a_restart() {
        let (work, input_dir, output_dir) = setup_batch_workspace("job-view-fields");
        let service = service_in(&work);
        set_output_folder(&service, &output_dir);
        let mut item = batch_item(&service, &input_dir, &input_dir.join("song.wav"));
        item.restore_enabled = false;
        let sink = Arc::new(CollectSink::default());
        service
            .start_batch(vec![item], sink.clone())
            .expect("batch starts");
        wait_for("batch finished event", || finished_batch(&sink).is_some());

        // A fresh service on the same database stands in for a restart.
        let restarted = service_in(&work);
        let jobs = restarted.list_jobs().expect("jobs list");
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].state, JobStateView::Done);
        assert_eq!(jobs[0].skip_reason, None);
        assert_eq!(jobs[0].clamped, 0);
        assert!(jobs[0].unsupported_fields.is_empty());
    }

    #[test]
    fn job_view_sends_the_stored_skip_reason() {
        let job = Job {
            id: 7,
            input_path: "/music/a.mp3".to_string(),
            output_path: Some("/music/out/a.flac".to_string()),
            restore_enabled: true,
            state: melomae_core::store::JobState::Done,
            error: None,
            created_at: 1_700_000_000,
            verdict: None,
            settings: None,
            provenance: None,
            temp_path: None,
            input_sha256: None,
            bitrate_kbps: None,
            skip_reason: Some("exists already".to_string()),
            unsupported_fields: vec!["DESCRIPTION".to_string(), "DATE".to_string()],
            clamped: 7,
        };
        let view = job_view(&job);
        assert_eq!(view.state, JobStateView::Done);
        assert_eq!(
            view.skip_reason.as_deref(),
            Some("exists already"),
            "the stored reason reaches the view"
        );
        assert_eq!(
            view.unsupported_fields,
            vec!["DESCRIPTION".to_string(), "DATE".to_string()],
            "the stored dropped fields reach the view"
        );
        assert_eq!(view.clamped, 7, "the stored clamp count reaches the view");
    }

    #[test]
    fn job_not_running_message_is_true_after_the_queue_refresh() {
        let error = CommandError::new(
            ErrorCode::JobNotRunning,
            "job 1 is not running in the current batch",
        );
        assert_eq!(error.message, "That job is not running now.");
    }

    #[test]
    fn every_error_message_is_fixed_text() {
        let codes = [
            ErrorCode::BatchAlreadyRunning,
            ErrorCode::ScanAlreadyRunning,
            ErrorCode::CudaAlreadyRunning,
            ErrorCode::CudaConsentRequired,
            ErrorCode::CudaFailed,
            ErrorCode::InvalidPath,
            ErrorCode::InvalidSettings,
            ErrorCode::OutputFolderInvalid,
            ErrorCode::OutputFolderUnusable,
            ErrorCode::JobNotFound,
            ErrorCode::JobNotRetryable,
            ErrorCode::JobNotRunning,
            ErrorCode::JobNoOutput,
            ErrorCode::JobOutputGone,
            ErrorCode::PlanInvalid,
            ErrorCode::StoreError,
            ErrorCode::BatchStoreFailed,
            ErrorCode::ScanFailed,
            ErrorCode::ModelMissing,
            ErrorCode::ModelHashMismatch,
            ErrorCode::NoNvidiaGpu,
            ErrorCode::NotScanned,
            ErrorCode::RuntimeMissing,
            ErrorCode::SystemRuntimeMissing,
            ErrorCode::WorkerFailed,
            ErrorCode::Cancelled,
            ErrorCode::BenchmarkRunning,
            ErrorCode::RestartRunning,
            ErrorCode::Internal,
        ];
        for code in codes {
            let error = CommandError::new(code, "SENTINEL-DETAIL-42");
            assert!(!error.message.is_empty(), "{code:?} message is empty");
            assert!(
                !error.message.contains("SENTINEL"),
                "{code:?} message leaks the detail: {}",
                error.message
            );
        }
    }

    #[test]
    fn bridge_paths_reject_empty_and_nul_text() {
        let error = parse_bridge_path("").expect_err("empty path must fail");
        assert_eq!(error.code, ErrorCode::InvalidPath);
        let error = parse_bridge_path("a\u{0}b.wav").expect_err("NUL path must fail");
        assert_eq!(error.code, ErrorCode::InvalidPath);
        let absolute = std::env::current_dir()
            .expect("current dir")
            .join("some")
            .join("song.wav");
        let ok = parse_bridge_path(&absolute.to_string_lossy()).expect("absolute path parses");
        assert_eq!(ok, absolute);
    }

    #[test]
    fn bridge_paths_reject_relative_text() {
        for text in ["some/dir/song.wav", "song.wav", "C:foo.wav", "\\foo.wav"] {
            let error = parse_bridge_path(text).expect_err("relative path must fail");
            assert_eq!(error.code, ErrorCode::InvalidPath, "text: {text}");
            assert!(
                error.detail.contains("not absolute"),
                "detail names the problem: {}",
                error.detail
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn bridge_paths_refuse_namespace_prefixes_and_accept_plain_unc() {
        for text in [
            r"\\?\D:\music\song.wav",
            r"\\.\pipe\melomae",
            r"\\?\UNC\server\share\song.wav",
            // Separatorless forms read as network paths and must fail too.
            r"\\?C:\music\song.wav",
            r"\\.C:\music\song.wav",
            r"\\?UNC\server\share\song.wav",
            // Forward slash forms, with and without the separator.
            r"//?/C:/music/song.wav",
            r"//./C:/music/song.wav",
            r"//?C:/music/song.wav",
            r"//.C:/music/song.wav",
            // Mixed slash forms.
            r"\/?C:\music\song.wav",
            r"\/.\C:\music\song.wav",
            r"/\?C:\music\song.wav",
            r"/\.C:\music\song.wav",
            r"\/?\C:\music\song.wav",
        ] {
            let error = parse_bridge_path(text).expect_err("namespace text must fail");
            assert_eq!(error.code, ErrorCode::InvalidPath, "text: {text}");
            assert!(
                error.detail.contains("namespace prefix"),
                "text {text} refuses as a namespace form: {}",
                error.detail
            );
        }
        let unc =
            parse_bridge_path(r"\\server\share\song.wav").expect("a plain network path parses");
        assert_eq!(unc, PathBuf::from(r"\\server\share\song.wav"));
        parse_bridge_path("//server/share/song.wav").expect("a plain forward network path parses");
        assert_eq!(
            display_path(Path::new(r"\\?\D:\music\song.wav")),
            r"D:\music\song.wav"
        );
        assert_eq!(
            display_path(Path::new(r"\\?\UNC\server\share\song.wav")),
            r"\\server\share\song.wav"
        );
    }

    #[test]
    fn batch_refuses_a_file_with_no_triage_row() {
        let (work, input_dir, output_dir) = setup_batch_workspace("unscanned-batch");
        let service = service_in(&work);
        set_output_folder(&service, &output_dir);
        let item = BatchItemInput {
            input_root: input_dir.to_string_lossy().into_owned(),
            input_path: input_dir.join("song.wav").to_string_lossy().into_owned(),
            restore_enabled: true,
        };
        let preview = service
            .preview_batch(std::slice::from_ref(&item))
            .expect("preview answers");
        assert!(
            preview
                .errors
                .iter()
                .any(|e| e.code == ErrorCode::NotScanned),
            "preview names the unscanned file: {:?}",
            preview.errors
        );
        let entered = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(true));
        let error = service
            .start_batch_with_opener(
                vec![item],
                Arc::new(BlockingOpener { entered, release }),
                Arc::new(CollectSink::default()),
            )
            .expect_err("an unscanned file cannot start a batch");
        assert_eq!(error.code, ErrorCode::NotScanned);
    }

    #[test]
    fn scan_then_batch_works_for_a_deep_path() {
        let work = TempWorkspace::new("deep-batch");
        let service = service_in(&work);
        let output_dir = work.dir("output");
        set_output_folder(&service, &output_dir);
        let mut deep = work.dir("input");
        while deep.to_string_lossy().len() < 280 {
            deep = deep.join("a".repeat(32));
        }
        fs::create_dir_all(&deep).expect("deep dir creates");
        let file = deep.join("song.wav");
        fs::copy(fixture_wav(), &file).expect("deep fixture copies");
        assert!(file.to_string_lossy().len() > 260, "the path is long");

        let sink = Arc::new(CollectSink::default());
        service
            .start_scan(vec![deep.to_string_lossy().into_owned()], sink.clone())
            .expect("scan starts");
        wait_for("scan finished event", || {
            sink.events()
                .iter()
                .any(|event| matches!(event.payload, BridgeEventPayload::ScanFinished { .. }))
        });
        let rows = service.list_triage_items().expect("triage rows list");
        let row = rows
            .iter()
            .find(|row| row.path.ends_with("song.wav"))
            .expect("the deep file has a row");
        assert!(
            !row.path.starts_with("\\\\?\\"),
            "the page receives a plain path: {}",
            row.path
        );
        let item = BatchItemInput {
            input_root: deep.to_string_lossy().into_owned(),
            input_path: row.path.clone(),
            restore_enabled: false,
        };
        let preview = service
            .preview_batch(std::slice::from_ref(&item))
            .expect("preview answers");
        assert!(
            preview.errors.is_empty(),
            "preview errors: {:?}",
            preview.errors
        );
        assert_eq!(preview.planned.len(), 1);

        let entered = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(true));
        let batch_sink = Arc::new(CollectSink::default());
        service
            .start_batch_with_opener(
                vec![item],
                Arc::new(BlockingOpener { entered, release }),
                batch_sink.clone(),
            )
            .expect("deep batch starts");
        wait_for("batch finished event", || {
            finished_batch(&batch_sink).is_some()
        });
        let report = finished_batch(&batch_sink).expect("finished report");
        assert_eq!(report.outcomes.len(), 1);
        assert_eq!(report.outcomes[0].result, JobResultView::Restored);
    }

    /// Run one scan to its finished event and read the triage rows back.
    fn scan_and_list(service: &Arc<BridgeService>, roots: &[PathBuf]) -> Vec<TriageView> {
        let sink = Arc::new(CollectSink::default());
        service
            .start_scan(
                roots
                    .iter()
                    .map(|root| root.to_string_lossy().into_owned())
                    .collect(),
                sink.clone(),
            )
            .expect("scan starts");
        wait_for("scan finished event", || {
            sink.events()
                .iter()
                .any(|event| matches!(event.payload, BridgeEventPayload::ScanFinished { .. }))
        });
        service.list_triage_items().expect("triage rows list")
    }

    /// Whether two path texts name one folder, by components.
    fn same_folder_text(left: &str, right: &Path) -> bool {
        let parts = |path: &Path| {
            path.components()
                .map(|part| {
                    let text = part.as_os_str().to_string_lossy().into_owned();
                    if cfg!(windows) {
                        text.to_lowercase()
                    } else {
                        text
                    }
                })
                .collect::<Vec<String>>()
        };
        parts(Path::new(left)) == parts(right)
    }

    fn assert_row_root(row: &TriageView, root: &Path) {
        let stored = row.scan_root.as_deref().expect("the row holds a scan root");
        assert!(
            same_folder_text(stored, root),
            "row {} holds root {stored}, want {}",
            row.path,
            root.display()
        );
    }

    #[test]
    fn scan_writes_the_added_folder_as_the_root_on_each_row() {
        let work = TempWorkspace::new("scan-root-rows");
        let service = service_in(&work);
        let music = work.dir("music");
        for album in ["AlbumA", "AlbumB"] {
            let dir = music.join(album);
            fs::create_dir_all(&dir).expect("album dir creates");
            fs::copy(fixture_wav(), dir.join("song.wav")).expect("song copies");
        }
        fs::write(music.join("AlbumA").join("broken.wav"), b"not audio")
            .expect("broken fixture writes");

        let rows = scan_and_list(&service, std::slice::from_ref(&music));
        assert_eq!(rows.len(), 3, "two songs and one unreadable file: {rows:?}");
        for row in &rows {
            assert_row_root(row, &music);
        }
    }

    #[test]
    fn scan_writes_a_single_file_as_its_own_root() {
        let work = TempWorkspace::new("scan-root-file");
        let service = service_in(&work);
        let music = work.dir("music");
        let album = music.join("AlbumA");
        fs::create_dir_all(&album).expect("album dir creates");
        let file = album.join("song.wav");
        fs::copy(fixture_wav(), &file).expect("song copies");

        let rows = scan_and_list(&service, std::slice::from_ref(&file));
        assert_eq!(rows.len(), 1);
        assert_row_root(&rows[0], &file);
    }

    #[test]
    fn overlapping_scans_keep_the_outermost_root_in_both_orders() {
        for outer_first in [true, false] {
            let work = TempWorkspace::new("scan-root-overlap");
            let service = service_in(&work);
            let music = work.dir("music");
            let inner = music.join("AlbumA");
            fs::create_dir_all(&inner).expect("album dir creates");
            fs::copy(fixture_wav(), inner.join("song.wav")).expect("song copies");
            let roots: Vec<PathBuf> = if outer_first {
                vec![music.clone(), inner]
            } else {
                vec![inner, music.clone()]
            };

            let rows = scan_and_list(&service, &roots);
            assert_eq!(rows.len(), 1, "outer first: {outer_first}");
            assert_row_root(&rows[0], &music);
        }
    }

    #[test]
    fn a_second_scan_widens_but_never_narrows_the_row_root() {
        let work = TempWorkspace::new("scan-root-second");
        let service = service_in(&work);
        let music = work.dir("music");
        let inner = music.join("AlbumA");
        fs::create_dir_all(&inner).expect("album dir creates");
        fs::copy(fixture_wav(), inner.join("song.wav")).expect("song copies");

        let rows = scan_and_list(&service, std::slice::from_ref(&inner));
        assert_row_root(&rows[0], &inner);

        let rows = scan_and_list(&service, std::slice::from_ref(&music));
        assert_row_root(&rows[0], &music);

        let rows = scan_and_list(&service, std::slice::from_ref(&inner));
        assert_row_root(&rows[0], &music);
    }

    #[test]
    fn a_fresh_service_batches_into_the_mirrored_folders() {
        let work = TempWorkspace::new("scan-root-fresh-batch");
        let music = work.dir("music");
        for album in ["AlbumA", "AlbumB"] {
            let dir = music.join(album);
            fs::create_dir_all(&dir).expect("album dir creates");
            fs::copy(fixture_wav(), dir.join("song.wav")).expect("song copies");
        }
        let output_dir = work.dir("output");

        let first = service_in(&work);
        let scanned = scan_and_list(&first, std::slice::from_ref(&music));
        assert_eq!(scanned.len(), 2);
        drop(first);

        // A fresh service over the same database stands in for a restart.
        // No screen state survives it. The rows must still carry the root.
        let service = service_in(&work);
        set_output_folder(&service, &output_dir);
        let rows = service.list_triage_items().expect("triage rows list");
        assert_eq!(rows.len(), 2);
        let items: Vec<BatchItemInput> = rows
            .iter()
            .map(|row| {
                assert_row_root(row, &music);
                BatchItemInput {
                    input_root: row.scan_root.clone().expect("the row holds a scan root"),
                    input_path: row.path.clone(),
                    restore_enabled: false,
                }
            })
            .collect();

        let preview = service.preview_batch(&items).expect("preview answers");
        assert!(
            preview.errors.is_empty(),
            "preview errors: {:?}",
            preview.errors
        );
        let planned: Vec<String> = preview
            .planned
            .iter()
            .map(|plan| plan.output_path.clone())
            .collect();
        for album in ["AlbumA", "AlbumB"] {
            let want = output_dir.join(album).join("song.flac");
            assert!(
                planned.iter().any(|got| same_folder_text(got, &want)),
                "planned outputs hold the {album} mirror: {planned:?}"
            );
        }

        let entered = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(true));
        let batch_sink = Arc::new(CollectSink::default());
        service
            .start_batch_with_opener(
                items,
                Arc::new(BlockingOpener { entered, release }),
                batch_sink.clone(),
            )
            .expect("batch starts");
        wait_for("batch finished event", || {
            finished_batch(&batch_sink).is_some()
        });
        let report = finished_batch(&batch_sink).expect("finished report");
        assert_eq!(report.outcomes.len(), 2);
        for album in ["AlbumA", "AlbumB"] {
            let want = output_dir.join(album).join("song.flac");
            assert!(
                want.is_file(),
                "the {album} output exists: {}",
                want.display()
            );
            assert!(
                report.outcomes.iter().any(|outcome| outcome
                    .output_path
                    .as_deref()
                    .is_some_and(|got| same_folder_text(got, &want))),
                "an outcome names the {album} output: {:?}",
                report.outcomes
            );
        }
        assert!(
            !output_dir.join("song.flac").exists(),
            "no flat output stands at the output root"
        );
    }

    #[test]
    fn an_output_inside_the_scan_root_is_refused_after_a_restart() {
        let work = TempWorkspace::new("scan-root-inside");
        let music = work.dir("music");
        let album = music.join("AlbumA");
        fs::create_dir_all(&album).expect("album dir creates");
        fs::copy(fixture_wav(), album.join("song.wav")).expect("song copies");
        let inside = work.dir("music").join("out");
        fs::create_dir_all(&inside).expect("inside dir creates");

        let first = service_in(&work);
        let scanned = scan_and_list(&first, std::slice::from_ref(&music));
        assert_eq!(scanned.len(), 1);
        drop(first);

        let service = service_in(&work);
        set_output_folder(&service, &inside);
        // The item carries the parent folder, the root a screen with no
        // stored root would send. The store root must still refuse.
        let item = BatchItemInput {
            input_root: album.to_string_lossy().into_owned(),
            input_path: scanned[0].path.clone(),
            restore_enabled: false,
        };
        let preview = service
            .preview_batch(std::slice::from_ref(&item))
            .expect("preview answers");
        assert!(
            preview.errors.iter().any(|error| {
                let text = format!("{} {}", error.message, error.detail);
                text.contains("sits inside") && text.contains("out")
            }),
            "the preview refuses the output inside the scan root: {:?}",
            preview.errors
        );
        assert!(preview.planned.is_empty());
    }

    #[test]
    fn batch_and_scan_lists_refuse_more_than_the_cap() {
        let work = TempWorkspace::new("list-caps");
        let service = service_in(&work);
        let root = work.dir("music");
        let root_text = root.to_string_lossy().into_owned();
        let song_text = root.join("song.wav").to_string_lossy().into_owned();
        let item = BatchItemInput {
            input_root: root_text.clone(),
            input_path: song_text.clone(),
            restore_enabled: true,
        };
        let over_items: Vec<BatchItemInput> = std::iter::repeat_n(item, 100_001).collect();
        let error = service
            .preview_batch(&over_items)
            .expect_err("over the item cap");
        assert_eq!(error.code, ErrorCode::InvalidPath);

        let at_cap: Vec<BatchItemInput> = std::iter::repeat_n(
            BatchItemInput {
                input_root: root_text.clone(),
                input_path: song_text,
                restore_enabled: true,
            },
            100_000,
        )
        .collect();
        let preview = service
            .preview_batch(&at_cap)
            .expect("at the cap the preview still answers");
        assert!(
            preview
                .errors
                .iter()
                .any(|e| e.code == ErrorCode::NotScanned),
            "at the cap the item check still runs: {:?}",
            preview.errors.first()
        );

        let over_roots: Vec<String> = std::iter::repeat_n(root_text, 1_001).collect();
        let error = service
            .start_scan(over_roots, Arc::new(CollectSink::default()))
            .expect_err("over the root cap");
        assert_eq!(error.code, ErrorCode::InvalidPath);
    }

    #[test]
    fn prepare_twenty_thousand_items_answers() {
        let work = TempWorkspace::new("prepare-20000");
        let service = service_in(&work);
        let input_root = work.dir("input");
        let mut items = Vec::with_capacity(20_000);
        for index in 0..20_000 {
            let path = input_root.join(format!("song{index}.wav"));
            let path_text = path.to_string_lossy().into_owned();
            service
                .store_retry(|store| {
                    store.upsert_triage_item(&TriageItem {
                        path: path_text.clone(),
                        scan_root: Some(input_root.to_string_lossy().into_owned()),
                        size_bytes: 0,
                        modified_at: 0,
                        analysis_version: 1,
                        container: None,
                        codec: None,
                        bitrate_kbps: None,
                        sample_rate_hz: None,
                        bit_depth: None,
                        duration_seconds: None,
                        spectral_cutoff_hz: None,
                        verdict: Verdict::Restore,
                        reason: None,
                        scanned_at: 0,
                    })
                })
                .expect("row seeds");
            items.push(BatchItemInput {
                input_root: input_root.to_string_lossy().into_owned(),
                input_path: path_text,
                restore_enabled: true,
            });
        }
        let started = Instant::now();
        let (prepared, errors) = service
            .prepare_batch_items(&items)
            .expect("20k items prepare");
        assert_eq!(prepared.len(), 20_000);
        assert_eq!(errors.len(), 20_000, "each missing file reports once");
        eprintln!("prepare 20000 items: {:?}", started.elapsed());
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
                        restore_ran: None,
                        device: None,
                        bitrate_kbps: None,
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
        assert_eq!(page2.rows[0].result, HistoryResultView::Restored);
        assert_eq!(page2.rows[0].verdict, Some(VerdictView::Restore));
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
        assert!(
            failure.detail.contains("database is gone"),
            "detail: {}",
            failure.detail
        );
        assert!(
            !failure.message.contains("database is gone"),
            "message stays plain"
        );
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
                    scan_root: Some(input_dir.to_string_lossy().into_owned()),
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
        let item = BatchItemInput {
            input_root: input_dir.to_string_lossy().into_owned(),
            input_path: input_path.to_string_lossy().into_owned(),
            restore_enabled: true,
        };
        let (prepared, errors) = service.prepare_batch_items(&[item]).expect("items prepare");
        assert!(errors.is_empty());
        assert_eq!(prepared[0].verdict, Some(Verdict::SuspectLossless));

        let missing_row_path = input_dir.join("other.wav");
        fs::write(&missing_row_path, b"fake").expect("write placeholder");
        let unscanned = BatchItemInput {
            input_root: input_dir.to_string_lossy().into_owned(),
            input_path: missing_row_path.to_string_lossy().into_owned(),
            restore_enabled: true,
        };
        let error = service
            .prepare_batch_items(&[unscanned])
            .expect_err("a file with no row is refused");
        assert_eq!(error.code, ErrorCode::NotScanned);
    }

    #[test]
    fn ticket76_bridge_refuses_the_input_folder_for_song_mp3_before_start() {
        for name in ["song.mp3", "Song.MP3"] {
            let work = TempWorkspace::new("ticket76-same-folder");
            let service = service_in(&work);
            let folder = work.dir("music");
            let input = folder.join(name);
            fs::write(&input, b"input mp3 bytes").expect("write the input");
            let before_bytes = fs::read(&input).expect("read input");
            let before_time = fs::metadata(&input)
                .and_then(|meta| meta.modified())
                .expect("input mtime");

            let patch = serde_json::json!({
                "output_folder": folder.to_string_lossy().into_owned(),
                "output_format": "mp3",
            });
            service
                .set_settings(patch.as_object().expect("object"))
                .expect("settings save");
            let item = batch_item(&service, &folder, &input);

            let preview = service
                .preview_batch(std::slice::from_ref(&item))
                .expect("preview answers");
            assert!(
                preview.errors.iter().any(|error| {
                    error.code == ErrorCode::PlanInvalid
                        && error.detail.contains("is the input folder")
                        && error
                            .detail
                            .contains("Choose an output folder outside the input folder.")
                }),
                "{name}: preview must show the refusal before start: {:?}",
                preview.errors
            );

            let sink = Arc::new(CollectSink::default());
            let mut offline = item.clone();
            offline.restore_enabled = false;
            let _ack = service
                .start_batch_with_opener(
                    vec![offline],
                    Arc::new(SlowOpener {
                        delay: Duration::from_millis(1),
                    }),
                    sink.clone(),
                )
                .expect("the batch starts and the worker refuses the plan");
            wait_for("batch plan refusal", || {
                sink.events().iter().any(|event| {
                    matches!(&event.payload, BridgeEventPayload::Failed { error }
                        if error.code == ErrorCode::PlanInvalid
                            && error.detail.contains("is the input folder"))
                })
            });
            assert!(
                service.list_jobs().expect("jobs read").is_empty(),
                "{name}: no job row is written for a refused plan"
            );
            assert_eq!(fs::read(&input).expect("input bytes stay"), before_bytes);
            assert_eq!(
                fs::metadata(&input)
                    .and_then(|meta| meta.modified())
                    .expect("input mtime after"),
                before_time,
                "{name}: the input time stays"
            );
        }
    }

    #[test]
    fn ticket76_bridge_single_file_root_never_plans_the_input_as_output() {
        let work = TempWorkspace::new("ticket76-single-file-root");
        let service = service_in(&work);
        let folder = work.dir("music");
        let input = folder.join("song.mp3");
        fs::write(&input, b"input mp3 bytes").expect("write the input");
        let before_bytes = fs::read(&input).expect("read input");
        let before_time = fs::metadata(&input)
            .and_then(|meta| meta.modified())
            .expect("input mtime");
        let patch = serde_json::json!({
            "output_folder": folder.to_string_lossy().into_owned(),
            "output_format": "mp3",
        });
        service
            .set_settings(patch.as_object().expect("object"))
            .expect("settings save");
        let item = batch_item(&service, &input, &input);
        let preview = service.preview_batch(&[item]).expect("preview answers");
        assert!(
            preview.errors.iter().any(|error| {
                error.code == ErrorCode::PlanInvalid
                    && error.detail.contains("is the input file")
                    && error
                        .detail
                        .contains("Melomae never writes to an input file.")
            }),
            "single file root must be refused: {:?}",
            preview.errors
        );
        assert_eq!(fs::read(&input).expect("input stays"), before_bytes);
        assert_eq!(
            fs::metadata(&input)
                .and_then(|meta| meta.modified())
                .expect("input mtime after"),
            before_time
        );

        // On Windows Song.MP3 with MP3 chosen keeps the same casefolded name as Song.mp3.
        #[cfg(windows)]
        {
            let upper = folder.join("Song.MP3");
            fs::write(&upper, b"upper input").expect("write the upper input");
            let upper_before = fs::read(&upper).expect("read upper input");
            let upper_time = fs::metadata(&upper)
                .and_then(|meta| meta.modified())
                .expect("upper mtime");
            let upper_item = batch_item(&service, &upper, &upper);
            let preview = service
                .preview_batch(&[upper_item])
                .expect("preview answers");
            assert!(
                preview.errors.iter().any(|error| {
                    error.code == ErrorCode::PlanInvalid
                        && error.detail.contains("is the input file")
                }),
                "Song.MP3 must not plan Song.mp3: {:?}",
                preview.errors
            );
            assert_eq!(fs::read(&upper).expect("upper stays"), upper_before);
            assert_eq!(
                fs::metadata(&upper)
                    .and_then(|meta| meta.modified())
                    .expect("upper mtime after"),
                upper_time
            );
        }
    }

    #[test]
    fn ticket76_bridge_hard_link_output_is_skipped_and_input_keeps_bytes_and_time() {
        let work = TempWorkspace::new("ticket76-hard-link");
        let service = service_in(&work);
        let input_dir = work.dir("in");
        let output_dir = work.dir("out");
        let input = input_dir.join("song.mp3");
        fs::copy(fixture_wav(), &input).expect("copy the fixture");
        let linked = output_dir.join("song.mp3");
        fs::hard_link(&input, &linked).expect("hard link at output");
        let before_bytes = fs::read(&input).expect("read input");
        let before_time = fs::metadata(&input)
            .and_then(|meta| meta.modified())
            .expect("input mtime");
        let patch = serde_json::json!({
            "output_folder": output_dir.to_string_lossy().into_owned(),
            "output_format": "mp3",
            "mp3_bitrate": 192,
        });
        service
            .set_settings(patch.as_object().expect("object"))
            .expect("settings save");
        let mut item = batch_item(&service, &input_dir, &input);
        item.restore_enabled = false;
        let sink = Arc::new(CollectSink::default());
        service
            .start_batch(vec![item], sink.clone())
            .expect("batch starts");
        wait_for("hard link skip finished", || {
            finished_batch(&sink).is_some()
        });
        let report = finished_batch(&sink).expect("report");
        assert_eq!(report.outcomes.len(), 1);
        assert_eq!(report.outcomes[0].result, JobResultView::Skipped);
        assert_eq!(
            report.outcomes[0].skip_reason.as_deref(),
            Some("exists already")
        );
        assert_eq!(fs::read(&input).expect("input bytes"), before_bytes);
        assert_eq!(fs::read(&linked).expect("linked bytes"), before_bytes);
        assert_eq!(
            fs::metadata(&input)
                .and_then(|meta| meta.modified())
                .expect("input mtime after"),
            before_time
        );
    }

    #[test]
    fn ticket76_bridge_same_named_mp3_and_flac_both_plan_to_mp3_and_keep_their_inputs() {
        let work = TempWorkspace::new("ticket76-a-mp3-a-flac");
        let service = service_in(&work);
        let input_dir = work.dir("in");
        let output_dir = work.dir("out");
        let flac = input_dir.join("a.flac");
        let mp3 = input_dir.join("a.mp3");
        let fixture = fixture_wav();
        let audio = melomae_core::decode::decode_file(&fixture).expect("decode fixture");
        let (_, _) = melomae_core::encode::encode(
            &audio,
            &flac,
            melomae_core::encode::OutputFormat::Flac,
            None,
            None,
        )
        .expect("encode flac input");
        let (result, _) = melomae_core::encode::encode(
            &audio,
            &mp3,
            melomae_core::encode::OutputFormat::Mp3,
            None,
            None,
        )
        .expect("encode mp3 input");
        assert!(matches!(
            result,
            melomae_core::encode::EncodeResult::Complete(_)
        ));
        let flac_bytes = fs::read(&flac).expect("read flac input");
        let mp3_bytes = fs::read(&mp3).expect("read mp3 input");
        let flac_time = fs::metadata(&flac)
            .and_then(|meta| meta.modified())
            .expect("flac mtime");
        let mp3_time = fs::metadata(&mp3)
            .and_then(|meta| meta.modified())
            .expect("mp3 mtime");
        let patch = serde_json::json!({
            "output_folder": output_dir.to_string_lossy().into_owned(),
            "output_format": "mp3",
            "mp3_bitrate": 192,
        });
        service
            .set_settings(patch.as_object().expect("object"))
            .expect("settings save");
        let mut flac_item = batch_item(&service, &input_dir, &flac);
        flac_item.restore_enabled = false;
        let mut mp3_item = batch_item(&service, &input_dir, &mp3);
        mp3_item.restore_enabled = false;

        let preview = service
            .preview_batch(&[mp3_item.clone(), flac_item.clone()])
            .expect("preview answers");
        assert!(preview.errors.is_empty(), "{:?}", preview.errors);
        let planned: Vec<String> = preview
            .planned
            .iter()
            .map(|plan| plan.output_path.clone())
            .collect();
        let expected = output_dir.join("a.mp3").to_string_lossy().into_owned();
        assert_eq!(planned, vec![expected.clone(), expected]);

        let sink = Arc::new(CollectSink::default());
        service
            .start_batch(vec![mp3_item, flac_item], sink.clone())
            .expect("batch starts");
        wait_for("same-name batch finished", || {
            finished_batch(&sink).is_some()
        });
        let report = finished_batch(&sink).expect("report");
        assert_eq!(report.outcomes.len(), 2);
        let results: Vec<JobResultView> = report
            .outcomes
            .iter()
            .map(|outcome| outcome.result)
            .collect();
        assert_eq!(
            results,
            vec![JobResultView::Restored, JobResultView::Skipped],
            "{report:?}"
        );
        assert!(report.outcomes[1]
            .skip_reason
            .as_deref()
            .is_some_and(|reason| reason.contains("same output name as")));
        assert_eq!(fs::read(&flac).expect("flac input stays"), flac_bytes);
        assert_eq!(fs::read(&mp3).expect("mp3 input stays"), mp3_bytes);
        assert_eq!(
            fs::metadata(&flac)
                .and_then(|meta| meta.modified())
                .expect("flac mtime after"),
            flac_time
        );
        assert_eq!(
            fs::metadata(&mp3)
                .and_then(|meta| meta.modified())
                .expect("mp3 mtime after"),
            mp3_time
        );
        let decoded = melomae_core::decode::decode_file(output_dir.join("a.mp3"))
            .expect("the output decodes");
        assert_eq!(decoded.frames(), audio.frames());
    }

    #[test]
    fn missing_files_fail_as_jobs_and_preview_lists_each_one() {
        let (work, input_dir, output_dir) = setup_batch_workspace("missing-items");
        let service = service_in(&work);
        set_output_folder(&service, &output_dir);
        let present = input_dir.join("song.wav");
        let ghost1 = input_dir.join("ghost1.wav");
        let ghost2 = input_dir.join("ghost2.wav");

        let preview = service
            .preview_batch(&[
                batch_item(&service, &input_dir, &present),
                batch_item(&service, &input_dir, &ghost1),
                batch_item(&service, &input_dir, &ghost2),
            ])
            .expect("preview answers with per-file errors");
        assert_eq!(preview.planned.len(), 1);
        assert_eq!(
            preview.planned[0].input_path,
            present.to_string_lossy().into_owned()
        );
        assert_eq!(preview.errors.len(), 2);
        assert!(preview
            .errors
            .iter()
            .all(|e| e.code == ErrorCode::InvalidPath));
        assert!(
            preview.errors[0].detail.contains("ghost1.wav"),
            "detail: {}",
            preview.errors[0].detail
        );
        assert!(
            preview.errors[1].detail.contains("ghost2.wav"),
            "detail: {}",
            preview.errors[1].detail
        );
        assert_eq!(
            service.list_jobs().expect("jobs read").len(),
            0,
            "preview writes no rows"
        );

        let sink = Arc::new(CollectSink::default());
        service
            .start_batch_with_opener(
                vec![
                    batch_item(&service, &input_dir, &present),
                    batch_item(&service, &input_dir, &ghost1),
                ],
                Arc::new(SlowOpener {
                    delay: Duration::from_millis(10),
                }),
                sink.clone(),
            )
            .expect("batch with one missing file still starts");
        wait_for("batch finished event", || finished_batch(&sink).is_some());
        let report = finished_batch(&sink).expect("finished report");
        assert_eq!(report.outcomes.len(), 2);
        let present_outcome = report
            .outcomes
            .iter()
            .find(|outcome| outcome.input_path.ends_with("song.wav"))
            .expect("present file outcome");
        assert_eq!(
            present_outcome.result,
            JobResultView::Restored,
            "present outcome error: {:?}",
            present_outcome.error
        );
        let missing_outcome = report
            .outcomes
            .iter()
            .find(|outcome| outcome.input_path.ends_with("ghost1.wav"))
            .expect("missing file outcome");
        assert_eq!(
            missing_outcome.result,
            JobResultView::Failed,
            "missing outcome error: {:?}",
            missing_outcome.error
        );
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
        let entered = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let ack = service
            .start_batch_with_opener(
                vec![batch_item(&service, &input_dir, &input_path)],
                Arc::new(BlockingOpener {
                    entered: entered.clone(),
                    release: release.clone(),
                }),
                sink.clone(),
            )
            .expect("batch starts");
        assert!(ack.attempt_id >= 1);
        wait_for("batch held in restore", || entered.load(Ordering::SeqCst));

        let second = service.start_batch_with_opener(
            vec![batch_item(&service, &input_dir, &input_path)],
            Arc::new(SlowOpener {
                delay: Duration::from_millis(10),
            }),
            sink.clone(),
        );
        assert_eq!(
            second.expect_err("second start must fail").code,
            ErrorCode::BatchAlreadyRunning
        );

        // The batch stays held while this write runs. A write that
        // waited for the batch could not answer here at all.
        let patch = serde_json::json!({ "output_format": "wav" });
        service
            .set_settings(patch.as_object().expect("object"))
            .expect("settings write during batch");
        assert!(
            entered.load(Ordering::SeqCst) && !release.load(Ordering::SeqCst),
            "settings answered while the batch was held"
        );
        release.store(true, Ordering::SeqCst);

        wait_for("batch finished event", || finished_batch(&sink).is_some());
        let report = finished_batch(&sink).expect("finished report");
        assert_eq!(report.outcomes.len(), 1);
        assert_eq!(report.outcomes[0].result, JobResultView::Restored);
        assert!(report.store_failure.is_none());
    }

    #[test]
    fn ticket76_a_settings_change_while_a_batch_runs_leaves_its_jobs_alone() {
        let (work, input_dir, output_dir) = setup_batch_workspace("settings-during-batch");
        let service = service_in(&work);
        set_output_folder(&service, &output_dir);
        let input_path = input_dir.join("song.wav");
        let entered = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let sink = Arc::new(CollectSink::default());
        service
            .start_batch_with_opener(
                vec![batch_item(&service, &input_dir, &input_path)],
                Arc::new(BlockingOpener {
                    entered: entered.clone(),
                    release: release.clone(),
                }),
                sink.clone(),
            )
            .expect("batch starts");
        wait_for("batch held in restore", || entered.load(Ordering::SeqCst));

        let before = service.list_jobs().expect("jobs read");
        assert_eq!(before.len(), 1);
        assert_eq!(before[0].output_format, Some(OutputFormatView::Flac));
        assert_eq!(before[0].bitrate_kbps, None);
        let planned_output = before[0]
            .output_path
            .clone()
            .expect("the planned FLAC output");
        assert!(planned_output.ends_with("song.flac"), "{planned_output}");

        let patch = serde_json::json!({ "output_format": "mp3", "mp3_bitrate": 192 });
        let settings = service
            .set_settings(patch.as_object().expect("object"))
            .expect("settings write during batch");
        assert_eq!(settings.output_format, OutputFormatView::Mp3);
        assert_eq!(settings.mp3_bitrate, 192);

        // The running batch keeps its own format and bitrate.
        let during = service.list_jobs().expect("jobs read while held");
        assert_eq!(
            during[0].output_path.as_deref(),
            Some(planned_output.as_str())
        );
        assert_eq!(during[0].output_format, Some(OutputFormatView::Flac));
        assert_eq!(during[0].bitrate_kbps, None);

        release.store(true, Ordering::SeqCst);
        wait_for("batch finished event", || finished_batch(&sink).is_some());
        let report = finished_batch(&sink).expect("finished report");
        assert_eq!(report.outcomes.len(), 1);
        assert_eq!(report.outcomes[0].result, JobResultView::Restored);

        let after = service.list_jobs().expect("jobs read after finish");
        assert_eq!(
            after[0].output_path.as_deref(),
            Some(planned_output.as_str())
        );
        assert_eq!(after[0].output_format, Some(OutputFormatView::Flac));
        assert_eq!(after[0].bitrate_kbps, None);
        let history = service.list_history(10, 0).expect("history read");
        assert_eq!(history.total, 1);
        assert_eq!(
            history.rows[0].output_path.as_deref(),
            Some(planned_output.as_str())
        );
        assert!(output_dir.join("song.flac").exists());
        assert!(!output_dir.join("song.mp3").exists());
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
                vec![batch_item(&service, &input_dir, &input_path)],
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
        assert_eq!(
            jobs[0].state,
            JobStateView::Restoring,
            "panic leaves the row active"
        );

        let state = service.get_app_state().expect("state after panic");
        assert!(!state.recovery_pending, "state read runs pending recovery");
        let pending_ids: Vec<i64> = state.pending_jobs.iter().map(|job| job.id).collect();
        assert_eq!(
            pending_ids,
            vec![panicked_job_id],
            "recovered row is queued again"
        );

        let sink2 = Arc::new(CollectSink::default());
        service
            .start_batch_with_opener(
                vec![batch_item(&service, &input_dir, &input_path)],
                Arc::new(SlowOpener {
                    delay: Duration::from_millis(30),
                }),
                sink2.clone(),
            )
            .expect("next batch starts after panic");
        wait_for("second batch finished", || finished_batch(&sink2).is_some());
        let jobs = service.list_jobs().expect("jobs read");
        let old = jobs
            .iter()
            .find(|job| job.id == panicked_job_id)
            .expect("old row kept");
        assert_eq!(old.state, JobStateView::Queued);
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
            sink.events()
                .iter()
                .any(|event| matches!(&event.payload, BridgeEventPayload::ScanFinished { .. }))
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
            let hub = Arc::new(EventHub::new(99, RunKind::Scan));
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
        assert_eq!(state.consent, ConsentView::NotAsked);
        if cfg!(windows) {
            assert!(!state.agreements.is_empty());
            assert!(state
                .agreements
                .iter()
                .all(|a| a.url.starts_with("https://")));
        } else {
            assert!(
                state.agreements.is_empty(),
                "the Linux plan holds no archive, so the view names no agreement"
            );
        }

        let error = service
            .start_cuda_download_with_probe(sink.clone(), Arc::new(NoCudaProbe))
            .expect_err("download without acceptance must fail");
        assert_eq!(error.code, ErrorCode::CudaConsentRequired);

        let declined = service.set_cuda_consent(false).expect("decline records");
        assert_eq!(declined.consent, ConsentView::Declined);
        let error = service
            .start_cuda_download_with_probe(sink.clone(), Arc::new(NoCudaProbe))
            .expect_err("declined download must fail");
        assert_eq!(error.code, ErrorCode::CudaConsentRequired);

        let accepted = service.set_cuda_consent(true).expect("accept records");
        assert_eq!(accepted.consent, ConsentView::Accepted);
        service
            .start_cuda_download_with_probe(sink.clone(), Arc::new(NoCudaProbe))
            .expect("download starts after acceptance");
        wait_for("cuda finished event", || {
            sink.events()
                .iter()
                .any(|event| matches!(&event.payload, BridgeEventPayload::CudaFinished { .. }))
        });
        let outcome = sink.events().iter().find_map(|event| match &event.payload {
            BridgeEventPayload::CudaFinished { outcome } => Some(outcome.clone()),
            _ => None,
        });
        let outcome = outcome.expect("cuda outcome");
        assert_eq!(outcome.kind, EnsureKindView::UseCpu);
        assert_eq!(outcome.reason, Some(UseCpuReasonView::NoCudaDevice));
    }

    struct BlockingProbe {
        entered: Arc<AtomicBool>,
        release: Arc<AtomicBool>,
    }

    impl melomae_core::cuda_download::CudaProbe for BlockingProbe {
        fn probe(&self) -> Option<melomae_core::cuda_download::CudaDevice> {
            self.entered.store(true, Ordering::SeqCst);
            while !self.release.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(1));
            }
            None
        }
    }

    fn finished_cuda_outcome(sink: &CollectSink) -> Option<crate::bridge::EnsureOutcomeView> {
        sink.events().iter().find_map(|event| match &event.payload {
            BridgeEventPayload::CudaFinished { outcome } => Some(outcome.clone()),
            _ => None,
        })
    }

    #[test]
    fn cuda_decline_during_the_probe_ends_as_declined() {
        let work = TempWorkspace::new("cuda-decline-probe");
        let service = service_in(&work);
        service.set_cuda_consent(true).expect("accept records");
        let entered = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let sink = Arc::new(CollectSink::default());
        service
            .start_cuda_download_with_probe(
                sink.clone(),
                Arc::new(BlockingProbe {
                    entered: entered.clone(),
                    release: release.clone(),
                }),
            )
            .expect("download starts");
        wait_for("probe entered", || entered.load(Ordering::SeqCst));
        service.set_cuda_consent(false).expect("decline records");
        release.store(true, Ordering::SeqCst);
        wait_for("cuda finished event", || {
            finished_cuda_outcome(&sink).is_some()
        });
        let outcome = finished_cuda_outcome(&sink).expect("cuda outcome");
        assert_eq!(outcome.kind, EnsureKindView::UseCpu);
        assert_eq!(outcome.reason, Some(UseCpuReasonView::Declined));
    }

    #[test]
    fn cuda_decline_wins_over_every_late_outcome() {
        use melomae_core::cuda_download::{CudaDownloadError, EnsureOutcome};
        let ready = EnsureOutcome::Ready {
            lib_dir: PathBuf::from("libs"),
        };
        let (stage, payload) = cuda_final_outcome(true, Ok(ready));
        assert_eq!(stage, EventStage::Finished);
        match payload {
            BridgeEventPayload::CudaFinished { outcome } => {
                assert_eq!(outcome.kind, EnsureKindView::UseCpu);
                assert_eq!(outcome.reason, Some(UseCpuReasonView::Declined));
            }
            other => panic!("expected the declined finish, got {other:?}"),
        }
        let (stage, payload) = cuda_final_outcome(true, Err(CudaDownloadError::Cancelled));
        assert_eq!(stage, EventStage::Finished);
        match payload {
            BridgeEventPayload::CudaFinished { outcome } => {
                assert_eq!(outcome.reason, Some(UseCpuReasonView::Declined));
            }
            other => panic!("expected the declined finish, got {other:?}"),
        }
        let (stage, _) = cuda_final_outcome(false, Err(CudaDownloadError::Cancelled));
        assert_eq!(stage, EventStage::Failed);
    }

    #[test]
    fn cuda_consent_recheck_sets_the_cancel_flag_on_decline() {
        let work = TempWorkspace::new("cuda-recheck");
        let service = service_in(&work);
        let store = Store::open(work.db_path()).expect("store opens");
        let cancel = AtomicBool::new(false);
        assert!(!decline_sets_cancel(&store, &cancel));
        assert!(!cancel.load(Ordering::SeqCst));
        service.set_cuda_consent(false).expect("decline records");
        assert!(decline_sets_cancel(&store, &cancel));
        assert!(cancel.load(Ordering::SeqCst));
    }

    #[test]
    fn cuda_view_reports_remaining_download_bytes_and_free_disk_space() {
        let work = TempWorkspace::new("cuda-sizes");
        let service = service_in(&work);
        let view = service.get_cuda_state().expect("cuda state");
        let plan = melomae_core::cuda_download::default_plan();
        let total: u64 = plan
            .archives
            .iter()
            .fold(0u64, |sum, archive| sum.saturating_add(archive.size));
        assert_eq!(view.download_bytes, Some(total));
        assert!(
            view.free_disk_bytes.is_some_and(|bytes| bytes > 0),
            "free disk bytes: {:?}",
            view.free_disk_bytes
        );
        let lib_dir = work.root.join("cache").join(&plan.tag).join("lib");
        fs::create_dir_all(&lib_dir).expect("lib dir");
        fs::write(lib_dir.join(runtime_library_name()), b"fake").expect("fake runtime");
        let view = service.get_cuda_state().expect("cuda state runtime only");
        assert!(
            !view.installed,
            "the runtime alone is not a finished install"
        );
        assert_eq!(view.download_bytes, Some(total));

        fs::write(lib_dir.join("onnxruntime_providers_cuda.dll"), b"fake").expect("fake provider");
        let marker: String = plan
            .archives
            .iter()
            .map(|archive| format!("{} {}\n", archive.file_name, archive.sha256))
            .collect();
        fs::write(
            work.root.join("cache").join(&plan.tag).join(".complete"),
            marker,
        )
        .expect("marker writes");
        let view = service.get_cuda_state().expect("cuda state installed");
        assert!(view.installed);
        assert_eq!(view.download_bytes, Some(0));
    }

    struct OkLinkOpener;

    impl setup::LinkOpener for OkLinkOpener {
        fn open_url(&self, _url: &str) -> Result<(), String> {
            Ok(())
        }

        fn open_path(&self, _path: &Path) -> Result<(), String> {
            Ok(())
        }
    }

    #[test]
    fn a_runtime_only_cuda_folder_is_not_installed_for_any_pick() {
        let work = TempWorkspace::new("cuda-runtime-only");
        let service = service_in(&work);
        let exe_runtime = service.resolve_runtime_path();
        fs::create_dir_all(exe_runtime.parent().expect("exe dir")).expect("exe dir creates");
        fs::write(&exe_runtime, b"exe runtime").expect("exe runtime writes");
        let plan = melomae_core::cuda_download::default_plan();
        let tag_dir = work.root.join("cache").join(&plan.tag);
        let lib_dir = tag_dir.join("lib");
        fs::create_dir_all(lib_dir.join("licenses")).expect("licenses dir creates");
        let cuda_runtime = lib_dir.join(runtime_library_name());
        fs::write(&cuda_runtime, b"cuda runtime").expect("cuda runtime writes");
        service.set_link_opener(Arc::new(OkLinkOpener));
        service.set_cuda_consent(true).expect("accept records");

        assert!(
            !service.get_cuda_state().expect("cuda state").installed,
            "the state view says not installed"
        );
        assert_eq!(
            service.installed_cuda_lib_dir(),
            None,
            "the installed pick says not installed"
        );
        assert_eq!(
            service.batch_runtime_path(),
            exe_runtime,
            "the batch pick uses the exe runtime"
        );
        let error = service
            .open_cuda_licenses()
            .expect_err("the licenses folder stays closed");
        assert_eq!(error.code, ErrorCode::LinkUnavailable);
        assert!(
            error.detail.contains("no installed CUDA library set"),
            "detail: {}",
            error.detail
        );

        fs::write(lib_dir.join("onnxruntime_providers_cuda.dll"), b"fake").expect("fake provider");
        let marker: String = plan
            .archives
            .iter()
            .map(|archive| format!("{} {}\n", archive.file_name, archive.sha256))
            .collect();
        fs::write(tag_dir.join(".complete"), marker).expect("marker writes");
        assert_eq!(
            service.installed_cuda_lib_dir(),
            Some(lib_dir.clone()),
            "a complete install counts as installed"
        );
        assert_eq!(
            service.batch_runtime_path(),
            cuda_runtime,
            "a complete install wins the batch pick"
        );
        service
            .open_cuda_licenses()
            .expect("the licenses folder opens for a complete install");
    }

    #[test]
    fn run_claim_guard_releases_on_drop_and_on_panic_and_stays_when_disarmed() {
        let work = TempWorkspace::new("run-claim-guard");
        let service = service_in(&work);
        let claim_free = |service: &Arc<BridgeService>| {
            let claimed = service.claim_run(9100, ClaimKind::Batch);
            if claimed.is_ok() {
                service.release_run(9100);
            }
            claimed.is_ok()
        };
        assert!(claim_free(&service), "no claim stands at the start");
        {
            let _guard = service
                .claim_run_guarded(9200, ClaimKind::Batch)
                .expect("the guard claims");
            assert!(!claim_free(&service), "the guard holds the claim");
        }
        assert!(claim_free(&service), "the drop released the claim");

        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = service
                .claim_run_guarded(9300, ClaimKind::Batch)
                .expect("the guard claims");
            panic!("guard panic probe");
        }));
        assert!(outcome.is_err());
        assert!(claim_free(&service), "the panic drop released the claim");

        {
            let mut guard = service
                .claim_run_guarded(9400, ClaimKind::Batch)
                .expect("the guard claims");
            guard.disarm();
        }
        assert!(
            !claim_free(&service),
            "a disarmed guard keeps the claim for its worker"
        );
        service.release_run(9400);
        assert!(claim_free(&service));
    }

    #[test]
    fn resume_store_read_failure_releases_the_run_claim() {
        let (work, input_dir, output_dir) = setup_batch_workspace("resume-claim-release");
        let service = service_in(&work);
        set_output_folder(&service, &output_dir);
        insert_queued_job(
            &service,
            &input_dir,
            &input_dir.join("song.wav"),
            &output_dir,
            false,
        );
        // The folder check seam drops the jobs table during the
        // check. The store read after the claim then fails.
        let dropped = Arc::new(AtomicBool::new(false));
        let seam_dropped = dropped.clone();
        let db_path = work.db_path();
        service.set_folder_check_seam(Some(Arc::new(move |_path: &Path| {
            if !seam_dropped.swap(true, Ordering::Relaxed) {
                let connection = rusqlite::Connection::open(&db_path).expect("second connection");
                connection
                    .execute_batch("DROP TABLE jobs;")
                    .expect("drop the jobs table");
            }
        })));
        let error = service
            .resume_batch_with_opener(
                Arc::new(SlowOpener {
                    delay: Duration::ZERO,
                }),
                Arc::new(CollectSink::default()),
            )
            .expect_err("the store read behind resume fails");
        assert_eq!(error.code, ErrorCode::StoreError);
        assert!(
            error.message.contains("could not read"),
            "the read text stands: {}",
            error.message
        );
        let claimed = service.claim_run(9500, ClaimKind::Batch);
        assert!(claimed.is_ok(), "no claim stays behind: {claimed:?}");
        service.release_run(9500);
    }

    #[test]
    fn batch_prepare_refusal_releases_the_run_claim() {
        let (work, input_dir, output_dir) = setup_batch_workspace("prepare-claim-release");
        let service = service_in(&work);
        set_output_folder(&service, &output_dir);
        let item = crate::bridge::BatchItemInput {
            input_root: input_dir.to_string_lossy().into_owned(),
            input_path: input_dir.join("song.wav").to_string_lossy().into_owned(),
            restore_enabled: false,
        };
        let error = service
            .start_batch_with_opener(
                vec![item],
                Arc::new(SlowOpener {
                    delay: Duration::ZERO,
                }),
                Arc::new(CollectSink::default()),
            )
            .expect_err("an unscanned item refuses the start");
        assert_eq!(error.code, ErrorCode::NotScanned);
        let claimed = service.claim_run(9600, ClaimKind::Batch);
        assert!(claimed.is_ok(), "no claim stays behind: {claimed:?}");
        service.release_run(9600);
    }

    #[test]
    fn scan_start_refusal_at_the_occupied_slot_releases_the_claim() {
        let work = TempWorkspace::new("scan-claim-release");
        let service = service_in(&work);
        {
            let mut slot = service.scan_slot.lock().expect("scan slot");
            *slot = Some(RunningScan {
                hub: Arc::new(EventHub::new(98, RunKind::Scan)),
                cancel: Arc::new(AtomicBool::new(false)),
                attempt_id: 98,
            });
        }
        let root = work.dir("library");
        let error = service
            .start_scan(
                vec![root.to_string_lossy().into_owned()],
                Arc::new(CollectSink::default()),
            )
            .expect_err("the occupied slot refuses the scan");
        assert_eq!(error.code, ErrorCode::ScanAlreadyRunning);
        let claimed = service.claim_run(9700, ClaimKind::Scan);
        assert!(claimed.is_ok(), "no claim stays behind: {claimed:?}");
        service.release_run(9700);
    }

    #[test]
    fn run_claim_excludes_every_pair_and_releases_only_for_the_holder() {
        let work = TempWorkspace::new("run-claim");
        let service = service_in(&work);
        // Every refusal names the run that holds the claim: the code is
        // the holder kind code, the message names the holder kind, and
        // the detail carries the holder attempt id. The table covers
        // all twenty cross pairs and the five same-kind pairs.
        let kinds: [(ClaimKind, ErrorCode, &str, &str); 5] = [
            (
                ClaimKind::Batch,
                ErrorCode::BatchAlreadyRunning,
                "batch",
                "batch",
            ),
            (
                ClaimKind::Benchmark,
                ErrorCode::BenchmarkRunning,
                "speed benchmark",
                "benchmark",
            ),
            (
                ClaimKind::Restart,
                ErrorCode::RestartRunning,
                "restarting",
                "restart",
            ),
            (
                ClaimKind::Scan,
                ErrorCode::ScanAlreadyRunning,
                "scan",
                "scan",
            ),
            (
                ClaimKind::Cuda,
                ErrorCode::CudaAlreadyRunning,
                "CUDA setup",
                "cuda",
            ),
        ];
        for (index, (holder, holder_code, holder_word, holder_name)) in kinds.iter().enumerate() {
            let holder_id = 100 + index as i64;
            service
                .claim_run(holder_id, *holder)
                .expect("the holder claims the free slot");
            for (asker_index, (asker, _, _, _)) in kinds.iter().enumerate() {
                let error = service
                    .claim_run(200 + asker_index as i64, *asker)
                    .expect_err("a held claim refuses every other starter");
                assert_eq!(
                    error.code, *holder_code,
                    "holder {holder_name} refuses asker index {asker_index}"
                );
                assert!(
                    error.message.contains(holder_word),
                    "the message names the holder ({holder_name}): {}",
                    error.message
                );
                assert!(
                    error
                        .detail
                        .contains(&format!("run attempt {holder_id} is running")),
                    "the detail names the holder attempt: {}",
                    error.detail
                );
            }
            service.release_run(999);
            let error = service
                .claim_run(300, *holder)
                .expect_err("a foreign release keeps the claim");
            assert_eq!(error.code, *holder_code);
            service.release_run(holder_id);
        }
        service
            .claim_run(400, ClaimKind::Scan)
            .expect("a released slot claims again");
        service.release_run(400);
    }

    #[cfg(windows)]
    #[test]
    fn cuda_view_other_components_cover_every_plan_archive() {
        let work = TempWorkspace::new("cuda-other");
        let service = service_in(&work);
        let view = service.get_cuda_state().expect("cuda state");
        let plan = melomae_core::cuda_download::default_plan();
        let agreements = melomae_core::cuda_download::agreements();
        for archive in &plan.archives {
            let in_agreements = agreements.iter().any(|agreement| {
                agreement.component == archive.component
                    || agreement
                        .component
                        .starts_with(&format!("{} (", archive.component))
            });
            let in_other = view.other_components.iter().any(|other| {
                archive.component.starts_with(&other.name)
                    && archive.component.contains(&other.version)
            });
            assert!(
                in_agreements ^ in_other,
                "archive {} is covered exactly once",
                archive.component
            );
        }
        assert_eq!(
            view.other_components.len(),
            1,
            "unexpected extra otherComponents: {:?}",
            view.other_components
        );
        let onnx = view
            .other_components
            .iter()
            .find(|other| other.name == "ONNX Runtime")
            .expect("onnx runtime is listed");
        assert_eq!(onnx.version, "1.31.1");
        assert_eq!(onnx.publisher, "Microsoft");
        assert_eq!(onnx.license, "MIT");
    }

    /// Off Windows the download plan holds no archive yet (B-071). The view
    /// must say so: no other components, no download bytes, not installed.
    #[cfg(not(windows))]
    #[test]
    fn cuda_view_on_linux_holds_no_archives_no_other_components_and_no_download_bytes() {
        let work = TempWorkspace::new("cuda-linux-view");
        let service = service_in(&work);
        let view = service.get_cuda_state().expect("cuda state");
        let plan = melomae_core::cuda_download::default_plan();
        assert!(
            plan.archives.is_empty(),
            "the Linux plan holds no archive until B-071"
        );
        assert!(
            view.other_components.is_empty(),
            "no archive means no other components: {:?}",
            view.other_components
        );
        assert!(
            view.agreements.is_empty(),
            "no archive means no agreement list: {:?}",
            view.agreements
        );
        assert_eq!(view.download_bytes, Some(0), "nothing to download");
        assert!(!view.installed, "nothing is installed");
        assert_eq!(view.lib_dir, None);
    }

    #[cfg(windows)]
    #[test]
    fn cuda_view_download_bytes_subtracts_kept_archive_bytes() {
        let work = TempWorkspace::new("cuda-kept-bytes");
        let service = service_in(&work);
        let plan = melomae_core::cuda_download::default_plan();
        let total: u64 = plan
            .archives
            .iter()
            .fold(0u64, |sum, archive| sum.saturating_add(archive.size));
        let first = &plan.archives[0];
        let kept_dir = melomae_core::cuda_download::download_dir(&work.dir("cache"), &plan.tag);
        fs::create_dir_all(&kept_dir).expect("downloads dir");
        let kept = first.size.min(1024);
        fs::write(
            kept_dir.join(&first.file_name),
            vec![7u8; usize::try_from(kept).expect("kept size fits")],
        )
        .expect("kept archive writes");
        let view = service.get_cuda_state().expect("cuda state");
        assert!(!view.installed);
        assert_eq!(view.download_bytes, Some(total - kept));
    }

    fn progress_payload(chunk: usize, stage: EventStage) -> BridgeEventPayload {
        BridgeEventPayload::BatchProgress {
            event: PipelineEventView {
                job_id: 9,
                stage,
                chunk: Some(chunk),
                chunks: Some(10),
                channel: Some(0),
                channels: None,
                eta_seconds: None,
                message: None,
                device: None,
            },
        }
    }

    #[test]
    fn coalescer_holds_progress_and_flushes_the_last_one_on_a_stage_change() {
        let hub = EventHub::new_with_window(3, RunKind::Batch, Duration::from_secs(3600));
        let sink = Arc::new(CollectSink::default());
        hub.add_sink(sink.clone());
        for chunk in 0..5 {
            hub.emit(
                Some(9),
                EventStage::Restoring,
                progress_payload(chunk, EventStage::Restoring),
            );
        }
        hub.emit(
            Some(9),
            EventStage::Encoding,
            progress_payload(5, EventStage::Encoding),
        );
        let events = sink.events();
        let chunks: Vec<Option<usize>> = events
            .iter()
            .filter_map(|event| match &event.payload {
                BridgeEventPayload::BatchProgress { event } => Some(event.chunk),
                _ => None,
            })
            .collect();
        assert_eq!(
            chunks,
            vec![Some(0), Some(4), Some(5)],
            "first, last held, then stage change"
        );
        let seqs: Vec<i64> = events.iter().map(|event| event.seq).collect();
        assert!(
            seqs.windows(2).all(|pair| pair[1] > pair[0]),
            "seq rises: {seqs:?}"
        );

        let late = Arc::new(CollectSink::default());
        hub.add_sink(late.clone());
        let replayed = late.events();
        assert!(
            !replayed.is_empty(),
            "attach replays the latest event of each stage"
        );
        assert!(replayed
            .iter()
            .any(|event| event.stage == EventStage::Encoding));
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
    fn a_panic_in_recovery_gives_an_error_and_the_next_call_retries() {
        let gate = RecoveryGate::new();
        let view = RecoveryView {
            requeued: 1,
            repaired: 0,
            removed_temporaries: Vec::new(),
        };
        let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<String>();
        let panicker_gate = gate.clone_gate();
        let panicker_tx = done_tx.clone();
        std::thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                panicker_gate.ensure(|| {
                    let _ = entered_tx.send(());
                    std::thread::sleep(Duration::from_millis(200));
                    panic!("fake recovery panic");
                })
            }));
            let text = match result {
                Ok(Ok(_)) => "panicker ok".to_string(),
                Ok(Err(error)) => format!("panicker {:?}", error.code),
                Err(_) => "panicker panicked".to_string(),
            };
            let _ = panicker_tx.send(text);
        });
        entered_rx
            .recv_timeout(Duration::from_secs(20))
            .expect("the panicking recovery starts");

        let waiter_gate = gate.clone_gate();
        let waiter_tx = done_tx.clone();
        let waiter_view = view.clone();
        let retries = Arc::new(AtomicUsize::new(0));
        let retries_in = retries.clone();
        std::thread::spawn(move || {
            let result = waiter_gate.ensure(|| {
                retries_in.fetch_add(1, Ordering::Relaxed);
                Ok(waiter_view)
            });
            let text = match result {
                Ok(_) => "waiter ok".to_string(),
                Err(error) => format!("waiter {:?}", error.code),
            };
            let _ = waiter_tx.send(text);
        });

        // Either thread can answer first: the waiter wakes on the
        // panic notify while the panicking call still returns. Read
        // both answers before asserting either one.
        let first = done_rx
            .recv_timeout(Duration::from_secs(20))
            .expect("a call answers");
        let second = done_rx
            .recv_timeout(Duration::from_secs(20))
            .expect("no waiter waits forever after the panic");
        let mut answers = vec![first, second];
        answers.sort();
        assert_eq!(
            answers,
            vec!["panicker Internal", "waiter ok"],
            "the panicking call gives the page an error and a waiting call retries recovery"
        );
        assert_eq!(retries.load(Ordering::Relaxed), 1);

        let cached = gate.ensure(|| panic!("a fresh result must not run recovery again"));
        assert_eq!(cached.expect("the cached recovery answers"), view);
    }

    #[test]
    fn a_failed_recovery_runs_again_on_the_next_ensure() {
        let gate = RecoveryGate::new();
        let calls = Arc::new(AtomicUsize::new(0));
        let failed_calls = calls.clone();
        let failed = gate.ensure(|| {
            failed_calls.fetch_add(1, Ordering::Relaxed);
            Err(CommandError::new(ErrorCode::Internal, "disk gone"))
        });
        assert!(failed.is_err(), "the failed recovery answers an error");
        assert_eq!(calls.load(Ordering::Relaxed), 1);

        let view = RecoveryView {
            requeued: 1,
            repaired: 0,
            removed_temporaries: Vec::new(),
        };
        let retry_calls = calls.clone();
        let retried_view = view.clone();
        let retried = gate.ensure(|| {
            retry_calls.fetch_add(1, Ordering::Relaxed);
            Ok(retried_view)
        });
        assert_eq!(
            retried.expect("the next ensure runs recovery again"),
            view,
            "a failed recovery does not cache its error"
        );
        assert_eq!(calls.load(Ordering::Relaxed), 2);

        let cached = gate.ensure(|| panic!("a fresh result must not run recovery again"));
        assert_eq!(cached.expect("the cached recovery answers"), view);
    }

    #[test]
    fn runtime_pick_prefers_a_finished_cuda_install() {
        let work = TempWorkspace::new("runtime-pick");
        let exe_runtime = work.root.join("exe").join(runtime_library_name());
        let cuda_lib = work.dir("cuda-lib");
        assert_eq!(
            pick_runtime_path(&exe_runtime, Some(&cuda_lib)),
            exe_runtime
        );
        fs::write(cuda_lib.join(runtime_library_name()), b"fake").expect("fake runtime");
        assert_eq!(
            pick_runtime_path(&exe_runtime, Some(&cuda_lib)),
            cuda_lib.join(runtime_library_name())
        );
    }

    #[test]
    fn model_and_runtime_overrides_come_from_the_argument() {
        let exe_dir = PathBuf::from("exe");
        let custom_model = PathBuf::from("custom").join("model.onnx");
        assert_eq!(
            model_path_with_override(&exe_dir, Some(&custom_model)),
            custom_model
        );
        assert_eq!(
            model_path_with_override(&exe_dir, None),
            exe_dir.join("apollo.onnx")
        );
        let custom_runtime = PathBuf::from("custom").join("runtime.dll");
        assert_eq!(
            runtime_path_with_override(&exe_dir, Some(&custom_runtime)),
            custom_runtime
        );
        assert_eq!(
            runtime_path_with_override(&exe_dir, None),
            exe_dir.join(runtime_library_name())
        );
    }

    #[cfg(any(windows, unix))]
    #[test]
    fn display_path_is_exact_for_valid_utf8_and_lossy_otherwise() {
        let valid = PathBuf::from("music").join("song.wav");
        let shown = display_path(&valid);
        assert_eq!(shown, valid.to_str().expect("valid utf8 path"));
        assert!(!shown.contains('\u{FFFD}'));

        let work = TempWorkspace::new("display-path");
        let music = work.dir("music");
        let original = non_unicode_wav_path(&music);
        let shown = display_path(&original);
        assert_eq!(shown, original.to_string_lossy().into_owned());
        assert!(shown.contains('\u{FFFD}'));
    }

    #[cfg(any(windows, unix))]
    #[test]
    fn scan_refuses_a_non_unicode_name_and_leaves_the_decoy_untouched() {
        // The scan gives the
        // invalid name no row and shows the reason. A decoy file at the
        // lossy spelling keeps its bytes. No path in the store names it.
        let work = TempWorkspace::new("nonunicode-decoy");
        let service = service_in(&work);
        let music = work.dir("music");
        let original = non_unicode_wav_path(&music);
        assert!(
            original.to_str().is_none(),
            "fixture name must not be valid Unicode"
        );
        fs::write(&original, b"not audio").expect("create non-Unicode file");
        let decoy = PathBuf::from(original.to_string_lossy().into_owned());
        fs::write(&decoy, b"DECOY").expect("decoy writes");
        fs::copy(fixture_wav(), music.join("good.wav")).expect("good file copies");

        let sink = Arc::new(CollectSink::default());
        service
            .start_scan(vec![music.to_string_lossy().into_owned()], sink.clone())
            .expect("scan starts");
        wait_for("scan finished event", || {
            sink.events()
                .iter()
                .any(|event| matches!(&event.payload, BridgeEventPayload::ScanFinished { .. }))
        });
        let report = sink
            .events()
            .iter()
            .find_map(|event| match &event.payload {
                BridgeEventPayload::ScanFinished { report } => Some(report.clone()),
                _ => None,
            })
            .expect("scan report");
        assert!(
            report
                .skips
                .iter()
                .any(|skip| skip.reason.contains("not valid Unicode")),
            "the user sees the refusal reason: {:?}",
            report.skips
        );

        let rows = service
            .store
            .lock()
            .expect("store lock")
            .triage_items()
            .expect("rows read");
        assert!(
            rows.iter().any(|row| row.path.ends_with("good.wav")),
            "the good file got a row: {rows:?}"
        );
        // The decoy is a real file with a valid (odd) name. It earns its
        // own unreadable row at its own size. The bad file earns none.
        let lossy_rows: Vec<_> = rows
            .iter()
            .filter(|row| row.path.contains('\u{FFFD}'))
            .collect();
        assert_eq!(lossy_rows.len(), 1, "only the decoy row: {rows:?}");
        assert_eq!(lossy_rows[0].size_bytes, 5, "the row is the decoy file");
        assert_eq!(
            fs::read(&decoy).expect("decoy reads"),
            b"DECOY",
            "the decoy file keeps its bytes"
        );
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
            sink.events()
                .iter()
                .any(|event| matches!(&event.payload, BridgeEventPayload::ScanFinished { .. }))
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

    #[test]
    fn recovery_does_not_run_while_a_batch_runs() {
        let (work, input_dir, output_dir) = setup_batch_workspace("recovery-during-batch");
        let service = service_in(&work);
        set_output_folder(&service, &output_dir);
        let runs = Arc::new(AtomicUsize::new(0));
        let counter = runs.clone();
        service.set_recovery_seam_for_test(Arc::new(move || {
            counter.fetch_add(1, Ordering::Relaxed);
        }));
        service.ensure_recovery().expect("first recovery runs");
        assert_eq!(runs.load(Ordering::Relaxed), 1);

        let sink = Arc::new(CollectSink::default());
        let entered = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        service
            .start_batch_with_opener(
                vec![batch_item(
                    &service,
                    &input_dir,
                    &input_dir.join("song.wav"),
                )],
                Arc::new(BlockingOpener {
                    entered: entered.clone(),
                    release: release.clone(),
                }),
                sink.clone(),
            )
            .expect("batch starts");
        wait_for("batch held in restore", || entered.load(Ordering::SeqCst));
        // A panic would mark recovery stale here. Force that state while
        // the batch runs, then read the app state. Recovery must not run
        // beside the live batch. The batch stays held until the release
        // below, so no clock decides this test.
        service.recovery_gate.mark_stale();
        let during = service.ensure_recovery();
        assert_eq!(
            during.expect_err("recovery waits for the batch").code,
            ErrorCode::Internal
        );
        assert_eq!(
            runs.load(Ordering::Relaxed),
            1,
            "no second recovery during the batch"
        );
        let state = service.get_app_state().expect("state reads during batch");
        assert!(state.recovery_pending);
        assert_eq!(runs.load(Ordering::Relaxed), 1);
        release.store(true, Ordering::SeqCst);

        wait_for("batch finished event", || finished_batch(&sink).is_some());
        wait_for("batch slot cleared", || {
            service
                .batch_slot
                .lock()
                .map(|slot| slot.is_none())
                .unwrap_or(false)
        });
        service
            .ensure_recovery()
            .expect("recovery runs after the batch");
        assert_eq!(runs.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn settings_answer_while_recovery_is_held() {
        let work = TempWorkspace::new("recovery-held");
        let service = service_in(&work);
        let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let release_rx = Arc::new(std::sync::Mutex::new(release_rx));
        let blocked_once = Arc::new(AtomicBool::new(false));
        service.set_recovery_seam_for_test(Arc::new(move || {
            if blocked_once.swap(true, Ordering::Relaxed) {
                return;
            }
            let _ = entered_tx.send(());
            if let Ok(rx) = release_rx.lock() {
                let _ = rx.recv_timeout(Duration::from_secs(10));
            }
        }));
        let recovery_service = service.clone();
        let recovery_thread = std::thread::spawn(move || recovery_service.ensure_recovery());
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("recovery seam is held");

        // Recovery stays held on its channel. This read returns only
        // because it never waits for recovery.
        let view = service
            .get_settings()
            .expect("settings read during recovery");
        assert_eq!(view.output_format, OutputFormatView::Flac);
        let _ = release_tx.send(());
        recovery_thread
            .join()
            .expect("recovery thread")
            .expect("recovery finishes");
    }

    #[test]
    fn message_progress_bypasses_the_rate_limit() {
        let hub = EventHub::new_with_window(3, RunKind::Batch, Duration::from_secs(3600));
        let sink = Arc::new(CollectSink::default());
        hub.add_sink(sink.clone());
        hub.emit(
            Some(9),
            EventStage::Restoring,
            progress_payload(0, EventStage::Restoring),
        );
        let message_payload = match progress_payload(1, EventStage::Restoring) {
            BridgeEventPayload::BatchProgress { event } => BridgeEventPayload::BatchProgress {
                event: PipelineEventView {
                    message: Some("the GPU restore failed. Falling back to the CPU.".to_string()),
                    ..event
                },
            },
            other => other,
        };
        hub.emit(Some(9), EventStage::Restoring, message_payload);
        hub.emit(
            Some(9),
            EventStage::Restoring,
            progress_payload(2, EventStage::Restoring),
        );
        hub.emit(
            Some(9),
            EventStage::Restoring,
            progress_payload(3, EventStage::Restoring),
        );
        hub.flush_all();
        let events = sink.events();
        let chunks: Vec<Option<usize>> = events
            .iter()
            .filter_map(|event| match &event.payload {
                BridgeEventPayload::BatchProgress { event } => Some(event.chunk),
                _ => None,
            })
            .collect();
        assert_eq!(
            chunks,
            vec![Some(0), Some(1), Some(3)],
            "message event must not be replaced"
        );
        assert!(
            events.iter().any(|event| matches!(
                &event.payload,
                BridgeEventPayload::BatchProgress { event } if event.message.is_some()
            )),
            "the message event must be delivered"
        );
    }

    struct GatingSink {
        inner: CollectSink,
        entered: std::sync::mpsc::Sender<()>,
        release: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
    }

    impl EventSink for GatingSink {
        fn send(&self, event: Envelope) -> bool {
            let finished = matches!(&event.payload, BridgeEventPayload::BatchFinished { .. });
            let open = self.inner.send(event);
            if finished {
                let _ = self.entered.send(());
                if let Ok(rx) = self.release.lock() {
                    let _ = rx.recv_timeout(Duration::from_secs(10));
                }
            }
            open
        }
    }

    struct ClosingSink {
        open: Arc<AtomicBool>,
        received: Mutex<Vec<Envelope>>,
    }

    impl EventSink for ClosingSink {
        fn send(&self, event: Envelope) -> bool {
            if !self.open.load(Ordering::SeqCst) {
                return false;
            }
            self.received
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(event);
            true
        }
    }

    #[test]
    fn a_closed_sink_leaves_the_hub_on_the_next_emit() {
        let hub = EventHub::new_with_window(9, RunKind::Batch, Duration::from_secs(3600));
        let sink = Arc::new(ClosingSink {
            open: Arc::new(AtomicBool::new(true)),
            received: Mutex::new(Vec::new()),
        });
        hub.add_sink(sink.clone());
        assert_eq!(hub.sink_count(), 1);
        hub.emit(
            None,
            EventStage::Decoding,
            BridgeEventPayload::Failed {
                error: CommandError::new(ErrorCode::Internal, "first"),
            },
        );
        assert_eq!(sink.received.lock().expect("received").len(), 1);
        sink.open.store(false, Ordering::SeqCst);
        hub.emit(
            None,
            EventStage::Finished,
            BridgeEventPayload::Failed {
                error: CommandError::new(ErrorCode::Internal, "second"),
            },
        );
        assert_eq!(hub.sink_count(), 0, "the closed sink is pruned");
        assert_eq!(
            sink.received.lock().expect("received").len(),
            1,
            "no event reaches a closed sink"
        );
    }

    /// A sink that blocks inside its first send until the test
    /// releases it. It records every event before it blocks.
    struct BlockingSink {
        inner: CollectSink,
        entered: std::sync::mpsc::Sender<()>,
        release: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
        blocked_once: AtomicBool,
    }

    impl EventSink for BlockingSink {
        fn send(&self, event: Envelope) -> bool {
            let open = self.inner.send(event);
            if self.blocked_once.swap(true, Ordering::SeqCst) {
                return open;
            }
            let _ = self.entered.send(());
            if let Ok(rx) = self.release.lock() {
                let _ = rx.recv_timeout(Duration::from_secs(10));
            }
            open
        }
    }

    #[test]
    fn a_sink_that_attaches_during_a_blocked_send_keeps_later_events() {
        let hub = Arc::new(EventHub::new_with_window(
            9,
            RunKind::Batch,
            Duration::from_secs(3600),
        ));
        let dead = Arc::new(ClosingSink {
            open: Arc::new(AtomicBool::new(false)),
            received: Mutex::new(Vec::new()),
        });
        hub.add_sink(dead.clone());
        let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let blocking = Arc::new(BlockingSink {
            inner: CollectSink::default(),
            entered: entered_tx,
            release: Mutex::new(release_rx),
            blocked_once: AtomicBool::new(false),
        });
        hub.add_sink(blocking.clone());

        let hub_emit = hub.clone();
        let emitter = std::thread::spawn(move || {
            hub_emit.emit(
                None,
                EventStage::Finished,
                BridgeEventPayload::Failed {
                    error: CommandError::new(ErrorCode::Internal, "first"),
                },
            );
        });
        entered_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("the blocking sink holds the first send");

        let late = Arc::new(CollectSink::default());
        hub.add_sink(late.clone());
        let replayed: Vec<i64> = late.events().iter().map(|event| event.seq).collect();
        assert_eq!(
            replayed,
            vec![1],
            "the late sink replays the blocked event once"
        );

        let _ = release_tx.send(());
        emitter.join().expect("the first emit finishes");

        hub.emit(
            None,
            EventStage::Finished,
            BridgeEventPayload::Failed {
                error: CommandError::new(ErrorCode::Internal, "second"),
            },
        );
        let late_seqs: Vec<i64> = late.events().iter().map(|event| event.seq).collect();
        assert_eq!(
            late_seqs,
            vec![1, 2],
            "the late sink gets the replay and every later event once, in order"
        );
        let blocking_seqs: Vec<i64> = blocking
            .inner
            .events()
            .iter()
            .map(|event| event.seq)
            .collect();
        assert_eq!(blocking_seqs, vec![1, 2]);
        assert_eq!(hub.sink_count(), 2, "only the dead sink leaves the hub");
    }

    #[test]
    fn a_sink_closed_before_attach_gets_no_replay_and_no_slot() {
        let hub = EventHub::new_with_window(9, RunKind::Batch, Duration::from_secs(3600));
        hub.emit(
            None,
            EventStage::Decoding,
            BridgeEventPayload::Failed {
                error: CommandError::new(ErrorCode::Internal, "first"),
            },
        );
        let sink = Arc::new(ClosingSink {
            open: Arc::new(AtomicBool::new(false)),
            received: Mutex::new(Vec::new()),
        });
        hub.add_sink(sink.clone());
        assert_eq!(hub.sink_count(), 0, "a closed sink does not stay");
        assert!(sink.received.lock().expect("received").is_empty());
    }

    #[test]
    fn slot_clears_before_the_terminal_event_and_attach_still_works() {
        let (work, input_dir, output_dir) = setup_batch_workspace("slot-order");
        let service = service_in(&work);
        set_output_folder(&service, &output_dir);
        let input_path = input_dir.join("song.wav");
        let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let gating = Arc::new(GatingSink {
            inner: CollectSink::default(),
            entered: entered_tx,
            release: std::sync::Mutex::new(release_rx),
        });
        let gating_dyn: Arc<dyn EventSink> = gating.clone();
        let ack = service
            .start_batch_with_opener(
                vec![batch_item(&service, &input_dir, &input_path)],
                Arc::new(SlowOpener {
                    delay: Duration::from_millis(30),
                }),
                gating_dyn,
            )
            .expect("first batch starts");
        entered_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("terminal emit is in flight");

        let attach_sink = Arc::new(CollectSink::default());
        let attached = service
            .attach_batch(attach_sink.clone())
            .expect("attach answers");
        assert_eq!(attached, Some(ack.attempt_id));
        let second_sink = Arc::new(CollectSink::default());
        let ack2 = service
            .start_batch_with_opener(
                vec![batch_item(&service, &input_dir, &input_path)],
                Arc::new(SlowOpener {
                    delay: Duration::from_millis(30),
                }),
                second_sink.clone(),
            )
            .expect("slot is already free during the terminal emit");

        let _ = release_tx.send(());
        wait_for("first batch finished", || {
            gating
                .inner
                .events()
                .iter()
                .any(|event| matches!(&event.payload, BridgeEventPayload::BatchFinished { .. }))
        });
        wait_for("attached sink got the terminal event", || {
            attach_sink
                .events()
                .iter()
                .any(|event| matches!(&event.payload, BridgeEventPayload::BatchFinished { .. }))
        });
        wait_for("second batch finished", || {
            finished_batch(&second_sink).is_some()
        });

        let late_sink = Arc::new(CollectSink::default());
        let late = service
            .attach_batch(late_sink.clone())
            .expect("late attach answers");
        assert_eq!(
            late,
            Some(ack2.attempt_id),
            "attach after the end replays the last run"
        );
        assert!(
            late_sink
                .events()
                .iter()
                .any(|event| matches!(&event.payload, BridgeEventPayload::BatchFinished { .. })),
            "late attach replays the terminal event"
        );
    }

    #[test]
    fn model_state_rechecks_the_file_after_it_changes() {
        let work = TempWorkspace::new("model-recheck");
        let exe_dir = work.dir("exe");
        let model_path = exe_dir.join("apollo.onnx");
        fs::write(&model_path, b"one").expect("write fake model");
        let service = service_in(&work);
        let first = service.get_app_state().expect("state reads").model;
        assert_eq!(first.state, ModelState::WrongHash);
        let first_hash = first.actual_sha256.clone().expect("hash recorded");
        fs::write(&model_path, b"two-two").expect("replace fake model");
        let second = service.get_app_state().expect("state reads again").model;
        assert_eq!(second.state, ModelState::WrongHash);
        assert_ne!(
            second.actual_sha256.as_deref(),
            Some(first_hash.as_str()),
            "a changed model file must be rehashed"
        );
    }

    #[test]
    fn cuda_finish_clears_the_gpu_cache() {
        let work = TempWorkspace::new("gpu-cache-clear");
        let service = service_in(&work);
        service.get_app_state().expect("state reads");
        assert_eq!(
            service
                .gpu_cache
                .lock()
                .expect("gpu cache")
                .as_ref()
                .map(|entry| entry.available),
            Some(false),
            "gpu probe result is cached"
        );
        service.set_cuda_consent(true).expect("consent records");
        let sink = Arc::new(CollectSink::default());
        service
            .start_cuda_download_with_probe(sink.clone(), Arc::new(NoCudaProbe))
            .expect("download starts");
        wait_for("cuda finished event", || {
            sink.events()
                .iter()
                .any(|event| matches!(&event.payload, BridgeEventPayload::CudaFinished { .. }))
        });
        assert_eq!(
            *service.gpu_cache.lock().expect("gpu cache"),
            None,
            "a finished CUDA setup clears the cached GPU probe"
        );
    }

    struct FlipOpener {
        available: Arc<AtomicBool>,
    }

    impl BackendOpener for FlipOpener {
        fn gpu_available(&self) -> bool {
            self.available.load(Ordering::SeqCst)
        }

        fn open(&self, _device: Device) -> Result<Box<dyn RestoreBackend>, InferenceError> {
            Err(InferenceError::ProviderStart("fake opener".to_string()))
        }
    }

    #[test]
    fn gpu_cache_reprobes_when_the_model_or_runtime_file_changes() {
        let work = TempWorkspace::new("gpu-cache-fingerprint");
        let service = service_in(&work);
        let available = Arc::new(AtomicBool::new(false));
        let fake = FlipOpener {
            available: available.clone(),
        };

        assert!(!service.gpu_available_with(&fake));
        available.store(true, Ordering::SeqCst);
        assert!(
            !service.gpu_available_with(&fake),
            "unchanged files keep the cached answer"
        );

        fs::write(service.resolve_model_path(), b"fake model").expect("model writes");
        fs::write(service.resolve_runtime_path(), b"fake runtime").expect("runtime writes");
        assert!(
            service.gpu_available_with(&fake),
            "changed files re-probe false to true"
        );

        available.store(false, Ordering::SeqCst);
        assert!(
            service.gpu_available_with(&fake),
            "unchanged files keep the cached answer"
        );
        fs::write(service.resolve_runtime_path(), b"fake runtime, longer")
            .expect("runtime rewrites");
        assert!(
            !service.gpu_available_with(&fake),
            "a changed runtime file re-probes true to false"
        );
    }

    fn install_cuda_fixture(service: &BridgeService, work: &TempWorkspace) -> PathBuf {
        let plan = melomae_core::cuda_download::default_plan();
        let tag_dir = work.dir("cache").join(&plan.tag);
        let lib_dir = tag_dir.join("lib");
        fs::create_dir_all(&lib_dir).expect("cuda lib dir creates");
        let cuda_runtime = lib_dir.join(runtime_library_name());
        fs::write(&cuda_runtime, b"cuda runtime").expect("cuda runtime writes");
        fs::write(
            lib_dir.join("onnxruntime_providers_cuda.dll"),
            b"fake provider",
        )
        .expect("fake provider writes");
        let marker: String = plan
            .archives
            .iter()
            .map(|archive| format!("{} {}\n", archive.file_name, archive.sha256))
            .collect();
        fs::write(tag_dir.join(".complete"), marker).expect("marker writes");
        let _ = service;
        cuda_runtime
    }

    #[test]
    fn batch_runtime_path_follows_consent_with_a_fixed_install() {
        let work = TempWorkspace::new("consent-runtime-pick");
        let service = service_in(&work);
        let exe_runtime = service.resolve_runtime_path();
        fs::create_dir_all(exe_runtime.parent().expect("exe dir")).expect("exe dir creates");
        fs::write(&exe_runtime, b"exe runtime").expect("exe runtime writes");
        let cuda_runtime = install_cuda_fixture(&service, &work);

        assert_eq!(
            service.batch_runtime_path(),
            exe_runtime,
            "not asked uses the exe runtime"
        );
        service.set_cuda_consent(true).expect("accept records");
        assert_eq!(
            service.batch_runtime_path(),
            cuda_runtime,
            "accepted uses the cuda runtime"
        );
        service.set_cuda_consent(false).expect("decline records");
        assert_eq!(
            service.batch_runtime_path(),
            exe_runtime,
            "declined uses the exe runtime"
        );
    }

    #[test]
    fn batch_runtime_path_stays_with_the_loaded_runtime() {
        let work = TempWorkspace::new("loaded-runtime-pick");
        let service = service_in(&work);
        let exe_runtime = service.resolve_runtime_path();
        fs::create_dir_all(exe_runtime.parent().expect("exe dir")).expect("exe dir creates");
        fs::write(&exe_runtime, b"exe runtime").expect("exe runtime writes");
        let cuda_runtime = install_cuda_fixture(&service, &work);

        service.set_loaded_runtime_for_test(Some(exe_runtime.clone()));
        service.set_cuda_consent(true).expect("accept records");
        assert_eq!(
            service.batch_runtime_path(),
            exe_runtime,
            "a loaded CPU build wins over the GPU pick"
        );

        service.set_loaded_runtime_for_test(Some(cuda_runtime.clone()));
        service.set_cuda_consent(false).expect("decline records");
        assert_eq!(
            service.batch_runtime_path(),
            cuda_runtime,
            "a loaded GPU build wins over the exe pick"
        );
    }

    #[test]
    fn batch_runtime_path_skips_a_failed_gpu_runtime_until_it_changes() {
        let work = TempWorkspace::new("failed-runtime-pick");
        let service = service_in(&work);
        let exe_runtime = service.resolve_runtime_path();
        fs::create_dir_all(exe_runtime.parent().expect("exe dir")).expect("exe dir creates");
        fs::write(&exe_runtime, b"exe runtime").expect("exe runtime writes");
        let cuda_runtime = install_cuda_fixture(&service, &work);
        service.set_cuda_consent(true).expect("accept records");
        assert_eq!(
            service.batch_runtime_path(),
            cuda_runtime,
            "accepted picks the cuda runtime before any failure"
        );

        service.record_gpu_runtime_failure(&cuda_runtime);
        assert_eq!(
            service.batch_runtime_path(),
            exe_runtime,
            "a failed GPU runtime picks the exe runtime"
        );

        fs::write(&cuda_runtime, b"cuda runtime, repaired and longer")
            .expect("cuda runtime rewrites");
        assert_eq!(
            service.batch_runtime_path(),
            cuda_runtime,
            "a changed GPU runtime tries again"
        );
    }

    #[test]
    fn restart_needed_names_only_a_loaded_other_build_with_consent_and_install() {
        let work = TempWorkspace::new("restart-needed");
        let service = service_in(&work);
        let exe_runtime = service.resolve_runtime_path();
        fs::create_dir_all(exe_runtime.parent().expect("exe dir")).expect("exe dir creates");
        fs::write(&exe_runtime, b"exe runtime").expect("exe runtime writes");
        let cuda_runtime = install_cuda_fixture(&service, &work);

        service.set_loaded_runtime_for_test(Some(exe_runtime.clone()));
        service.set_cuda_consent(true).expect("accept records");
        assert!(
            service.get_cuda_state().expect("cuda state").restart_needed,
            "consent, install, and a loaded CPU build ask for a restart"
        );

        service.set_loaded_runtime_for_test(Some(cuda_runtime));
        assert!(
            !service.get_cuda_state().expect("cuda state").restart_needed,
            "the loaded GPU build itself needs no restart"
        );

        service.set_loaded_runtime_for_test(Some(exe_runtime));
        service.set_cuda_consent(false).expect("decline records");
        assert!(
            !service.get_cuda_state().expect("cuda state").restart_needed,
            "a decline needs no restart mark"
        );
    }

    #[test]
    fn restart_needed_is_false_when_no_runtime_is_loaded_yet() {
        let work = TempWorkspace::new("restart-needed-unloaded");
        let service = service_in(&work);
        let _cuda_runtime = install_cuda_fixture(&service, &work);
        service.set_cuda_consent(true).expect("accept records");
        assert!(
            !service.get_cuda_state().expect("cuda state").restart_needed,
            "nothing loaded means the next load picks the GPU build"
        );
    }

    /// A fake opener behind the consent gate. It records the devices it
    /// opens and reports GPU availability from a flag.
    struct GateFakeOpener {
        available: bool,
        opened: Arc<std::sync::Mutex<Vec<Device>>>,
    }

    impl BackendOpener for GateFakeOpener {
        fn gpu_available(&self) -> bool {
            self.available
        }

        fn open(&self, device: Device) -> Result<Box<dyn RestoreBackend>, InferenceError> {
            self.opened.lock().expect("the opened list").push(device);
            struct IdentityBackend;
            impl RestoreBackend for IdentityBackend {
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
            Ok(Box::new(IdentityBackend))
        }

        fn gpu_vram_bytes(&self) -> Option<u64> {
            Some(42)
        }

        fn resume_parts(&self) -> melomae_core::inference::ResumeParts {
            melomae_core::inference::ResumeParts {
                ort_version: "fake-version".to_string(),
                ..melomae_core::inference::ResumeParts::default()
            }
        }
    }

    #[test]
    fn the_consent_gate_blocks_the_gpu_and_passes_the_parts_through() {
        let work = TempWorkspace::new("consent-gate");
        let db_path = work.dir("gate").join("gate.db");
        {
            let store = Store::open(&db_path).expect("the gate store opens");
            melomae_core::cuda_download::record_consent(
                &store,
                melomae_core::cuda_download::CudaConsent::Declined,
            )
            .expect("decline records");
        }
        let opened = Arc::new(std::sync::Mutex::new(Vec::new()));
        let fake = GateFakeOpener {
            available: true,
            opened: opened.clone(),
        };
        let gate = ConsentGateOpener::new(fake, db_path.clone(), PathBuf::from("fake-runtime.dll"));

        assert!(
            !gate.gpu_available(),
            "a decline hides the GPU even when the loaded build carries it"
        );
        let gpu_error = gate
            .open(Device::Gpu)
            .err()
            .expect("the GPU open must fail after a decline");
        assert!(
            matches!(gpu_error, InferenceError::ProviderStart(_)),
            "the GPU open reports a provider start failure: {gpu_error:?}"
        );
        gate.open(Device::Cpu).expect("the CPU open still works");
        assert_eq!(
            gate.resume_parts().ort_version,
            "fake-version",
            "the resume parts pass through the gate"
        );
        assert_eq!(
            gate.gpu_vram_bytes(),
            Some(42),
            "the VRAM figure passes through"
        );

        {
            let store = Store::open(&db_path).expect("the gate store reopens");
            melomae_core::cuda_download::record_consent(
                &store,
                melomae_core::cuda_download::CudaConsent::Accepted,
            )
            .expect("accept records");
        }
        assert!(gate.gpu_available(), "an accept shows the GPU again");
        gate.open(Device::Gpu)
            .expect("the GPU open works after an accept");
        assert_eq!(
            *opened.lock().expect("the opened list"),
            vec![Device::Cpu, Device::Gpu],
            "the gated GPU open never reached the inner opener"
        );
    }

    #[test]
    fn restart_app_runs_the_hook_when_idle_and_refuses_while_a_run_holds() {
        let work = TempWorkspace::new("restart-app");
        let service = service_in(&work);
        let called = Arc::new(AtomicBool::new(false));
        let called_in = called.clone();
        service.set_restart_hook(Arc::new(move || {
            called_in.store(true, Ordering::SeqCst);
        }));

        service.restart_app().expect("an idle restart runs");
        assert!(called.load(Ordering::SeqCst), "the hook ran");

        for (kind, code) in [
            (ClaimKind::Batch, ErrorCode::BatchAlreadyRunning),
            (ClaimKind::Scan, ErrorCode::ScanAlreadyRunning),
            (ClaimKind::Cuda, ErrorCode::CudaAlreadyRunning),
            (ClaimKind::Benchmark, ErrorCode::BenchmarkRunning),
        ] {
            service.claim_run(77, kind).expect("the claim takes");
            called.store(false, Ordering::SeqCst);
            let error = service
                .restart_app()
                .expect_err("a busy restart must refuse");
            assert_eq!(error.code, code, "the busy error names the holding run");
            assert!(
                !called.load(Ordering::SeqCst),
                "the hook must not run while a run holds"
            );
            service.release_run(77);
        }
    }

    #[test]
    fn restart_app_holds_the_claim_while_the_hook_runs() {
        let work = TempWorkspace::new("restart-claim-race");
        let service = service_in(&work);
        let outcome: Arc<std::sync::Mutex<Option<String>>> = Arc::new(std::sync::Mutex::new(None));
        let outcome_in = outcome.clone();
        let service_in_hook = service.clone();
        service.set_restart_hook(Arc::new(move || {
            let (sender, receiver) = std::sync::mpsc::channel();
            let rival = service_in_hook.clone();
            std::thread::spawn(move || {
                let result = rival.claim_run(99, ClaimKind::Batch);
                let text = match result {
                    Ok(()) => "claimed".to_string(),
                    Err(error) => format!("{:?}", error.code),
                };
                let _ = sender.send(text);
            });
            let text = receiver
                .recv_timeout(std::time::Duration::from_secs(10))
                .unwrap_or_else(|_| "timeout".to_string());
            *outcome_in.lock().expect("the outcome lock") = Some(text);
        }));

        service.restart_app().expect("the restart runs");
        assert_eq!(
            outcome.lock().expect("the outcome lock").as_deref(),
            Some("RestartRunning"),
            "a batch start must refuse while the restart hook runs"
        );
        service
            .claim_run(100, ClaimKind::Batch)
            .expect("the app stays usable after a hook that returns");
        service.release_run(100);
    }

    #[test]
    fn running_views_include_the_benchmark() {
        let work = TempWorkspace::new("running-benchmark");
        let service = service_in(&work);
        *service
            .benchmark_slot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(setup::RunningBenchmark {
            cancel: Arc::new(AtomicBool::new(false)),
            attempt_id: 55,
        });
        let running = service.running_views();
        assert_eq!(running.len(), 1, "one running entry: {running:?}");
        assert_eq!(running[0].kind, RunKind::Benchmark);
        assert_eq!(running[0].attempt_id, 55);
    }

    #[test]
    fn gpu_cache_answer_does_not_survive_a_decline() {
        let work = TempWorkspace::new("consent-gpu-cache");
        let service = service_in(&work);
        let _cuda_runtime = install_cuda_fixture(&service, &work);
        let fake = FlipOpener {
            available: Arc::new(AtomicBool::new(true)),
        };
        service.set_cuda_consent(true).expect("accept records");
        assert!(
            service.gpu_available_with(&fake),
            "accepted probes the cuda runtime"
        );
        service.set_cuda_consent(false).expect("decline records");
        assert!(
            !service.gpu_available_with(&fake),
            "after a decline the cached cuda answer must not serve"
        );
    }

    struct CountingOpener {
        calls: Arc<AtomicUsize>,
    }

    impl BackendOpener for CountingOpener {
        fn gpu_available(&self) -> bool {
            self.calls.fetch_add(1, Ordering::SeqCst);
            true
        }

        fn open(&self, _device: Device) -> Result<Box<dyn RestoreBackend>, InferenceError> {
            Err(InferenceError::ProviderStart("fake opener".to_string()))
        }
    }

    #[test]
    fn gpu_cache_answer_does_not_survive_a_decline_with_an_existing_exe_runtime() {
        let work = TempWorkspace::new("consent-gpu-cache-equal");
        let service = service_in(&work);
        let cuda_runtime = install_cuda_fixture(&service, &work);
        let exe_runtime = service.resolve_runtime_path();
        fs::create_dir_all(exe_runtime.parent().expect("exe dir")).expect("exe dir creates");
        // The exe runtime exists and carries the same size and the
        // same modification time as the CUDA runtime file. Only the
        // path differs, so a fingerprint-only key serves the stale
        // answer and the probe count proves it.
        fs::write(&exe_runtime, b"cuda runtime").expect("exe runtime writes");
        let cuda_stamp = fs::metadata(&cuda_runtime)
            .expect("cuda metadata")
            .modified()
            .expect("cuda mtime");
        fs::File::options()
            .write(true)
            .open(&exe_runtime)
            .expect("exe runtime opens")
            .set_modified(cuda_stamp)
            .expect("exe mtime sets");
        let calls = Arc::new(AtomicUsize::new(0));
        let fake = CountingOpener {
            calls: calls.clone(),
        };
        service.set_cuda_consent(true).expect("accept records");
        assert!(
            service.gpu_available_with(&fake),
            "accepted probes the cuda runtime"
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "the accept state probes once"
        );
        service.set_cuda_consent(false).expect("decline records");
        assert!(
            service.gpu_available_with(&fake),
            "the declined state probes the exe runtime"
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "after a decline the cached cuda answer must not serve"
        );
        service
            .set_cuda_consent(true)
            .expect("accept records again");
        assert!(
            service.gpu_available_with(&fake),
            "the accepted state probes the cuda runtime again"
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            3,
            "after an accept the cached exe answer must not serve"
        );
    }

    #[test]
    fn device_view_reports_the_driver_answer_through_the_seam() {
        let work = TempWorkspace::new("nvidia-device-view");
        let service = service_in(&work);
        service.set_test_nvidia_gpu(true);
        let state = service.get_app_state().expect("app state");
        assert!(
            state.device.nvidia_gpu,
            "the driver answer reaches the view"
        );
        assert!(
            !state.device.gpu_available,
            "no runtime in the fixture, so no provider answer yet"
        );
        service.set_test_nvidia_gpu(false);
        let state = service.get_app_state().expect("app state");
        assert!(!state.device.nvidia_gpu);
    }

    #[test]
    fn cuda_download_start_refuses_without_an_nvidia_gpu() {
        let work = TempWorkspace::new("no-nvidia-start");
        let service = service_in(&work);
        service.set_cuda_consent(true).expect("accept records");
        service.set_test_nvidia_gpu(false);
        let entered = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(true));
        let error = service
            .start_cuda_download_with_probe(
                Arc::new(CollectSink::default()),
                Arc::new(BlockingProbe {
                    entered: entered.clone(),
                    release,
                }),
            )
            .expect_err("no NVIDIA GPU, no download");
        assert_eq!(error.code, ErrorCode::NoNvidiaGpu);
        assert!(!entered.load(Ordering::SeqCst), "the probe never runs");
    }

    #[test]
    fn restore_on_start_reports_missing_system_runtime_and_creates_no_job() {
        let (work, input_dir, output_dir) = setup_batch_workspace("start-vc-missing");
        let service = service_in(&work);
        set_output_folder(&service, &output_dir);
        seed_prerequisite_files(&service);
        service.set_system_runtime_for_test(missing_system_runtime("detail: missing files"));
        let item = batch_item(&service, &input_dir, &input_dir.join("song.wav"));
        let sink = Arc::new(CollectSink::default());
        let error = service
            .start_batch(vec![item], sink.clone())
            .expect_err("restore start needs the Microsoft runtime");
        assert_eq!(error.code, ErrorCode::SystemRuntimeMissing);
        assert_eq!(
            error.message,
            "The Microsoft Visual C++ runtime is missing or too old."
        );
        assert!(error.detail.contains("detail: missing files"));
        assert!(
            !error.message.to_lowercase().contains(".dll"),
            "the message names no DLL: {}",
            error.message
        );
        let jobs = service.list_jobs().expect("jobs list");
        assert!(jobs.is_empty(), "no job row is created: {jobs:?}");
        assert!(sink.events().is_empty(), "no event is emitted");
    }

    #[test]
    fn restore_on_resume_reports_missing_system_runtime_and_keeps_the_waiting_job() {
        let (work, input_dir, output_dir) = setup_batch_workspace("resume-vc-missing");
        let service = service_in(&work);
        set_output_folder(&service, &output_dir);
        let input_path = input_dir.join("song.wav");
        let job_id = insert_queued_job(&service, &input_dir, &input_path, &output_dir, true);
        seed_prerequisite_files(&service);
        service.set_system_runtime_for_test(missing_system_runtime("resume detail"));
        let sink = Arc::new(CollectSink::default());
        let error = service
            .resume_batch(sink.clone())
            .expect_err("restore resume needs the Microsoft runtime");
        assert_eq!(error.code, ErrorCode::SystemRuntimeMissing);
        let jobs = service.list_jobs().expect("jobs list");
        assert_eq!(jobs.len(), 1, "the waiting job row stays: {jobs:?}");
        assert_eq!(jobs[0].id, job_id);
        assert_eq!(
            jobs[0].state,
            JobStateView::Queued,
            "a waiting job stays waiting"
        );
        assert!(sink.events().is_empty(), "no event is emitted");
    }

    #[test]
    fn restore_on_retry_reports_missing_system_runtime_and_leaves_the_job_rows() {
        let (work, input_dir, output_dir) = setup_batch_workspace("retry-vc-missing");
        let service = service_in(&work);
        set_output_folder(&service, &output_dir);
        let input_path = input_dir.join("song.wav");
        let job_id = insert_queued_job(&service, &input_dir, &input_path, &output_dir, true);
        service
            .store_retry(|store| store.transition_job(job_id, JobState::Failed))
            .expect("job fails");
        seed_prerequisite_files(&service);
        service.set_system_runtime_for_test(missing_system_runtime("retry detail"));
        let sink = Arc::new(CollectSink::default());
        let error = service
            .retry_job(job_id, sink.clone())
            .expect_err("restore retry needs the Microsoft runtime");
        assert_eq!(error.code, ErrorCode::SystemRuntimeMissing);
        let jobs = service.list_jobs().expect("jobs list");
        assert_eq!(jobs.len(), 1, "retry creates no new job row: {jobs:?}");
        assert_eq!(jobs[0].id, job_id);
        assert_eq!(jobs[0].state, JobStateView::Failed);
        assert!(sink.events().is_empty(), "no event is emitted");
    }

    #[test]
    fn restore_off_start_ignores_the_missing_system_runtime() {
        let (work, input_dir, output_dir) = setup_batch_workspace("restore-off-vc-missing");
        let service = service_in(&work);
        set_output_folder(&service, &output_dir);
        service.set_system_runtime_for_test(missing_system_runtime("plain conversion detail"));
        let mut item = batch_item(&service, &input_dir, &input_dir.join("song.wav"));
        item.restore_enabled = false;
        let sink = Arc::new(CollectSink::default());
        service
            .start_batch(vec![item], sink.clone())
            .expect("a plain conversion needs no Microsoft runtime");
        wait_for("batch finished event", || finished_batch(&sink).is_some());
        let report = finished_batch(&sink).expect("finished report");
        assert_eq!(report.outcomes.len(), 1);
        assert_eq!(report.outcomes[0].result, JobResultView::Restored);
    }

    #[test]
    fn the_gpu_probe_does_not_cache_a_missing_system_runtime() {
        let work = TempWorkspace::new("gpu-vc-missing");
        let service = service_in(&work);
        fs::write(service.resolve_runtime_path(), b"runtime placeholder")
            .expect("runtime placeholder writes");
        service.set_system_runtime_for_test(missing_system_runtime("gpu probe detail"));
        let calls = Arc::new(AtomicUsize::new(0));
        let fake = CountingOpener {
            calls: calls.clone(),
        };
        assert!(
            !service.gpu_available_with(&fake),
            "the GPU probe answers unavailable while the system runtime is missing"
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "the GPU probe touches no ONNX Runtime while the system runtime is missing"
        );
        assert!(
            service.gpu_cache.lock().expect("gpu cache").is_none(),
            "the unavailable answer is not cached"
        );
        service.set_system_runtime_for_test(SystemRuntimeCheck::present());
        assert!(
            service.gpu_available_with(&fake),
            "after the runtime comes present the probe runs again"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn restore_off_start_needs_no_model() {
        let (work, input_dir, output_dir) = setup_batch_workspace("restore-off-start");
        let service = service_in(&work);
        set_output_folder(&service, &output_dir);
        let mut item = batch_item(&service, &input_dir, &input_dir.join("song.wav"));
        item.restore_enabled = false;
        let sink = Arc::new(CollectSink::default());
        service
            .start_batch(vec![item], sink.clone())
            .expect("restore-off batch starts without a model file");
        wait_for("batch finished event", || finished_batch(&sink).is_some());
        let report = finished_batch(&sink).expect("finished report");
        assert_eq!(report.outcomes.len(), 1);
        assert_eq!(report.outcomes[0].result, JobResultView::Restored);
    }

    fn insert_queued_job(
        service: &BridgeService,
        input_root: &Path,
        input_path: &Path,
        output_root: &Path,
        restore_enabled: bool,
    ) -> i64 {
        let item = melomae_core::pipeline::PipelineItem {
            input_root: input_root.to_path_buf(),
            input_path: input_path.to_path_buf(),
            verdict: None,
            restore_enabled,
        };
        let planned = melomae_core::pipeline::plan_batch(
            &[item],
            output_root,
            melomae_core::encode::OutputFormat::Flac,
        )
        .expect("plan one job");
        let store = service.store.lock().expect("store lock");
        let ids = store
            .insert_jobs(&[(
                input_path.to_string_lossy().into_owned(),
                restore_enabled,
                Some(planned[0].to_string_lossy().into_owned()),
                None,
            )])
            .expect("job inserts");
        ids[0]
    }

    #[test]
    fn restore_off_resume_needs_no_model() {
        let (work, input_dir, output_dir) = setup_batch_workspace("restore-off-resume");
        let service = service_in(&work);
        set_output_folder(&service, &output_dir);
        let input_path = input_dir.join("song.wav");
        let job_id = insert_queued_job(&service, &input_dir, &input_path, &output_dir, false);
        let sink = Arc::new(CollectSink::default());
        service
            .resume_batch(sink.clone())
            .expect("restore-off resume starts without a model file");
        wait_for("batch finished event", || finished_batch(&sink).is_some());
        let report = finished_batch(&sink).expect("finished report");
        assert_eq!(report.outcomes.len(), 1);
        assert_eq!(report.outcomes[0].job_id, job_id);
        assert_eq!(report.outcomes[0].result, JobResultView::Restored);
    }

    #[test]
    fn restore_on_resume_still_needs_the_model() {
        let (work, input_dir, output_dir) = setup_batch_workspace("restore-on-resume");
        let service = service_in(&work);
        set_output_folder(&service, &output_dir);
        let input_path = input_dir.join("song.wav");
        insert_queued_job(&service, &input_dir, &input_path, &output_dir, true);
        let sink = Arc::new(CollectSink::default());
        let error = service
            .resume_batch(sink)
            .expect_err("restore resume without a model must fail");
        assert_eq!(error.code, ErrorCode::ModelMissing);
    }

    #[test]
    fn bad_stored_settings_fall_back_to_defaults_with_keys_named() {
        let work = TempWorkspace::new("bad-settings");
        let service = service_in(&work);
        {
            let store = service.store.lock().expect("store lock");
            store
                .set_setting("output_format", "m4a")
                .expect("seed bad format");
            store.set_setting("device", "tpu").expect("seed bad device");
            store
                .set_setting("restore_default", "maybe")
                .expect("seed bad flag");
        }
        let view = service.get_settings().expect("bad stored words still read");
        assert_eq!(view.output_format, OutputFormatView::Flac);
        assert_eq!(view.device, DeviceSetting::Auto);
        assert!(view.restore_default);
        assert_eq!(
            view.invalid_keys,
            vec![
                "output_format".to_string(),
                "restore_default".to_string(),
                "device".to_string()
            ]
        );
        let state = service.get_app_state().expect("app state still reads");
        assert_eq!(state.settings.invalid_keys.len(), 3);
    }

    #[test]
    fn typed_settings_patch_rejects_unknown_keys_and_applies_known_ones() {
        let work = TempWorkspace::new("typed-patch");
        let service = service_in(&work);
        let patch: SettingsPatch = serde_json::from_value(serde_json::json!({ "bogus_key": 1 }))
            .expect("patch parses with the unknown key captured");
        let error = service
            .set_settings_patch(&patch)
            .expect_err("unknown key must fail");
        assert_eq!(error.code, ErrorCode::InvalidSettings);
        assert!(
            error.detail.contains("bogus_key"),
            "detail: {}",
            error.detail
        );
        assert_eq!(
            service.get_settings().expect("settings read").output_format,
            OutputFormatView::Flac
        );

        let patch: SettingsPatch = serde_json::from_value(
            serde_json::json!({ "outputFormat": "wav", "restoreDefault": false }),
        )
        .expect("known patch parses");
        let view = service
            .set_settings_patch(&patch)
            .expect("known keys apply");
        assert_eq!(view.output_format, OutputFormatView::Wav);
        assert!(!view.restore_default);

        // A wrong word fails the typed parse itself. The page provider
        // maps that framework error to a user message.
        let bad: Result<SettingsPatch, _> =
            serde_json::from_value(serde_json::json!({ "outputFormat": "m4a" }));
        assert!(bad.is_err(), "wrong format word must not parse");
        let bad: Result<SettingsPatch, _> =
            serde_json::from_value(serde_json::json!({ "device": "tpu" }));
        assert!(bad.is_err(), "wrong device word must not parse");
    }

    #[test]
    fn app_state_lists_every_running_kind() {
        let work = TempWorkspace::new("running-list");
        let service = service_in(&work);
        {
            let mut slot = service.batch_slot.lock().expect("batch slot");
            *slot = Some(RunningBatch {
                hub: Arc::new(EventHub::new(97, RunKind::Batch)),
                handle: melomae_core::pipeline::BatchHandle::new(),
                attempt_id: 97,
            });
        }
        {
            let mut slot = service.scan_slot.lock().expect("scan slot");
            *slot = Some(RunningScan {
                hub: Arc::new(EventHub::new(98, RunKind::Scan)),
                cancel: Arc::new(AtomicBool::new(false)),
                attempt_id: 98,
            });
        }
        let state = service.get_app_state().expect("state reads");
        let kinds: Vec<RunKind> = state.running.iter().map(|run| run.kind).collect();
        assert_eq!(kinds, vec![RunKind::Batch, RunKind::Scan]);
    }

    #[test]
    fn hub_stamps_the_run_kind_on_every_envelope() {
        let hub = EventHub::new(5, RunKind::Cuda);
        let sink = Arc::new(CollectSink::default());
        hub.add_sink(sink.clone());
        hub.emit(
            None,
            EventStage::Downloading,
            BridgeEventPayload::CudaProgress {
                progress: DownloadProgressView {
                    stage: DownloadStageView::Downloading,
                    archive_index: 1,
                    archive_count: 1,
                    bytes_done: 0,
                    bytes_total: 10,
                },
            },
        );
        let events = sink.events();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].run_kind, RunKind::Cuda);
    }

    #[test]
    fn reveal_job_output_uses_the_stored_path_and_refuses_the_rest() {
        let work = TempWorkspace::new("reveal-output");
        let service = service_in(&work);
        let seen: Arc<Mutex<Vec<PathBuf>>> = Arc::new(Mutex::new(Vec::new()));
        let seen_in = seen.clone();
        service.set_reveal_opener(Arc::new(move |path: &Path| {
            seen_in.lock().expect("seen lock").push(path.to_path_buf());
            Ok(())
        }));

        let error = service
            .reveal_job_output(9999)
            .expect_err("unknown job fails");
        assert_eq!(error.code, ErrorCode::JobNotFound);
        assert!(seen.lock().expect("seen lock").is_empty());

        let output_dir = work.dir("output");
        let existing = output_dir.join("song.flac");
        fs::write(&existing, b"fake audio").expect("output file writes");
        let gone = output_dir.join("gone.flac");
        let (no_output_id, gone_id, ready_id) = {
            let store = service.store.lock().expect("store lock");
            let ids = store
                .insert_jobs(&[
                    ("in.wav".to_string(), false, None, None),
                    (
                        "in.wav".to_string(),
                        false,
                        Some(gone.to_string_lossy().into_owned()),
                        None,
                    ),
                    (
                        "in.wav".to_string(),
                        false,
                        Some(existing.to_string_lossy().into_owned()),
                        None,
                    ),
                ])
                .expect("jobs insert");
            (ids[0], ids[1], ids[2])
        };

        let error = service
            .reveal_job_output(no_output_id)
            .expect_err("no output fails");
        assert_eq!(error.code, ErrorCode::JobNoOutput);
        assert_eq!(
            error.message,
            "That job has no output file. Start a new batch for the file."
        );
        let error = service
            .reveal_job_output(gone_id)
            .expect_err("gone output fails");
        assert_eq!(error.code, ErrorCode::JobOutputGone);
        assert_eq!(
            error.message,
            "The output file of that job is gone. Start the batch again to write it again."
        );
        assert!(
            error.detail.contains("gone.flac"),
            "the path rides in detail: {}",
            error.detail
        );
        assert!(!error.message.contains("gone.flac"));
        assert!(seen.lock().expect("seen lock").is_empty());

        service
            .reveal_job_output(ready_id)
            .expect("existing output reveals");
        assert_eq!(*seen.lock().expect("seen lock"), vec![existing]);
    }

    #[test]
    fn retry_of_a_job_that_cannot_retry_fails_as_the_command_result() {
        let (work, input_dir, output_dir) = setup_batch_workspace("retry-refused");
        let service = service_in(&work);
        set_output_folder(&service, &output_dir);
        let mut item = batch_item(&service, &input_dir, &input_dir.join("song.wav"));
        item.restore_enabled = false;
        let sink = Arc::new(CollectSink::default());
        service
            .start_batch(vec![item], sink.clone())
            .expect("batch starts");
        wait_for("batch finished event", || finished_batch(&sink).is_some());
        let done_id = service.list_jobs().expect("jobs list")[0].id;
        let error = service
            .retry_job(done_id, Arc::new(CollectSink::default()))
            .expect_err("done retry refused");
        assert_eq!(error.code, ErrorCode::JobNotRetryable);

        let queued_id = insert_queued_job(
            &service,
            &input_dir,
            &input_dir.join("song.wav"),
            &output_dir,
            false,
        );
        let error = service
            .retry_job(queued_id, Arc::new(CollectSink::default()))
            .expect_err("queued retry refused");
        assert_eq!(error.code, ErrorCode::JobNotRetryable);

        let song = input_dir.join("song.wav");
        let (failed_no_output_id, failed_with_output_id) = {
            let store = service.store.lock().expect("store lock");
            let ids = store
                .insert_jobs(&[
                    (song.to_string_lossy().into_owned(), false, None, None),
                    (
                        song.to_string_lossy().into_owned(),
                        false,
                        Some(output_dir.join("song.flac").to_string_lossy().into_owned()),
                        None,
                    ),
                ])
                .expect("jobs insert");
            for id in &ids {
                store
                    .transition_job(*id, JobState::Failed)
                    .expect("job fails");
            }
            (ids[0], ids[1])
        };
        let error = service
            .retry_job(failed_no_output_id, Arc::new(CollectSink::default()))
            .expect_err("failed without output refused");
        assert_eq!(error.code, ErrorCode::JobNoOutput);
        assert_eq!(
            error.message,
            "That job has no output file. Start a new batch for the file."
        );

        let ack = service
            .retry_job_with_opener(
                failed_with_output_id,
                Arc::new(SlowOpener {
                    delay: Duration::ZERO,
                }),
                Arc::new(CollectSink::default()),
            )
            .expect("failed job with output retries");
        assert_eq!(ack.old_job_id, failed_with_output_id);
    }

    #[test]
    fn worker_failure_names_the_run_kind() {
        let scan = worker_failed_error(Box::new("boom"), RunKind::Scan);
        assert_eq!(scan.code, ErrorCode::ScanFailed);
        assert!(scan.message.contains("scan"), "{}", scan.message);
        let cuda = worker_failed_error(Box::new("boom"), RunKind::Cuda);
        assert_eq!(cuda.code, ErrorCode::CudaFailed);
        assert!(cuda.message.contains("CUDA"), "{}", cuda.message);
        let batch = worker_failed_error(Box::new("boom"), RunKind::Batch);
        assert_eq!(batch.code, ErrorCode::WorkerFailed);
        assert!(batch.message.contains("batch"), "{}", batch.message);
    }

    #[test]
    fn worker_failure_code_matches_the_run_kind() {
        assert_eq!(worker_failure_code(RunKind::Batch), ErrorCode::WorkerFailed);
        assert_eq!(worker_failure_code(RunKind::Scan), ErrorCode::ScanFailed);
        assert_eq!(worker_failure_code(RunKind::Cuda), ErrorCode::CudaFailed);
    }

    #[test]
    fn cancel_of_a_queued_job_with_no_running_batch_cancels_it() {
        let (work, input_dir, output_dir) = setup_batch_workspace("cancel-not-running");
        let service = service_in(&work);
        let job_id = insert_queued_job(
            &service,
            &input_dir,
            &input_dir.join("song.wav"),
            &output_dir,
            false,
        );
        let resume_file = resume_file_for_db(&work.db_path(), job_id);
        fs::create_dir_all(resume_file.parent().expect("resume dir")).expect("resume dir creates");
        fs::write(&resume_file, b"stored chunks").expect("resume file seeds");
        service
            .cancel_job(job_id)
            .expect("queued job with no batch cancels");
        let stored = service
            .list_jobs()
            .expect("jobs list")
            .into_iter()
            .find(|job| job.id == job_id)
            .expect("cancelled job row");
        assert_eq!(stored.state, JobStateView::Cancelled);
        assert!(
            !resume_file.exists(),
            "the resume file goes with the cancel"
        );
        let error = service
            .cancel_job(9999)
            .expect_err("unknown job cannot cancel");
        assert_eq!(error.code, ErrorCode::JobNotFound);
    }

    #[test]
    fn cancel_reaches_a_job_the_worker_has_not_reached_yet() {
        let (work, input_dir, output_dir) = setup_batch_workspace("cancel-waiting");
        let service = service_in(&work);
        set_output_folder(&service, &output_dir);
        let first = input_dir.join("song.wav");
        let second = input_dir.join("second.wav");
        fs::copy(&first, &second).expect("second fixture copies");
        let entered = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let sink = Arc::new(CollectSink::default());
        service
            .start_batch_with_opener(
                vec![
                    batch_item(&service, &input_dir, &first),
                    batch_item(&service, &input_dir, &second),
                ],
                Arc::new(BlockingOpener {
                    entered: entered.clone(),
                    release: release.clone(),
                }),
                sink.clone(),
            )
            .expect("batch starts");
        wait_for("first job held in restore", || {
            entered.load(Ordering::SeqCst)
        });
        let jobs = service.list_jobs().expect("jobs list");
        assert_eq!(jobs.len(), 2);
        let waiting_id = jobs
            .iter()
            .find(|job| job.state == JobStateView::Queued)
            .expect("second job waits")
            .id;
        service.cancel_job(waiting_id).expect("waiting job cancels");
        release.store(true, Ordering::SeqCst);
        wait_for("batch finished event", || finished_batch(&sink).is_some());
        let report = finished_batch(&sink).expect("finished report");
        let waiting = report
            .outcomes
            .iter()
            .find(|outcome| outcome.job_id == waiting_id)
            .expect("waiting job outcome");
        assert_eq!(waiting.result, JobResultView::Cancelled);
    }

    #[test]
    fn cancel_of_a_queued_job_outside_the_running_batch_cancels_it() {
        let (work, input_dir, output_dir) = setup_batch_workspace("cancel-outside-batch");
        let service = service_in(&work);
        set_output_folder(&service, &output_dir);
        let first = input_dir.join("song.wav");
        let outsider = input_dir.join("outsider.wav");
        fs::copy(&first, &outsider).expect("outsider fixture copies");
        let outsider_id = insert_queued_job(&service, &input_dir, &outsider, &output_dir, false);
        let resume_file = resume_file_for_db(&work.db_path(), outsider_id);
        fs::create_dir_all(resume_file.parent().expect("resume dir")).expect("resume dir creates");
        fs::write(&resume_file, b"stored chunks").expect("resume file seeds");
        let entered = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let sink = Arc::new(CollectSink::default());
        service
            .start_batch_with_opener(
                vec![batch_item(&service, &input_dir, &first)],
                Arc::new(BlockingOpener {
                    entered: entered.clone(),
                    release: release.clone(),
                }),
                sink.clone(),
            )
            .expect("batch starts");
        wait_for("first job held in restore", || {
            entered.load(Ordering::SeqCst)
        });
        service
            .cancel_job(outsider_id)
            .expect("a queued job outside the batch cancels");
        let stored = service
            .list_jobs()
            .expect("jobs list")
            .into_iter()
            .find(|job| job.id == outsider_id)
            .expect("outsider row");
        assert_eq!(stored.state, JobStateView::Cancelled);
        assert!(
            !resume_file.exists(),
            "the resume file goes with the cancel"
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut arrived = false;
        while Instant::now() < deadline {
            if cancelled_event_count(&sink, outsider_id) == 1 {
                arrived = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(arrived, "the outsider cancel reaches the page once");
        release.store(true, Ordering::SeqCst);
        wait_for("batch finished event", || finished_batch(&sink).is_some());
    }

    #[test]
    fn cancel_all_with_no_running_batch_cancels_every_queued_row() {
        let (work, input_dir, output_dir) = setup_batch_workspace("cancel-all-no-batch");
        let service = service_in(&work);
        let first = input_dir.join("song.wav");
        let second = input_dir.join("second.wav");
        fs::copy(&first, &second).expect("second fixture copies");
        let first_id = insert_queued_job(&service, &input_dir, &first, &output_dir, false);
        let second_id = insert_queued_job(&service, &input_dir, &second, &output_dir, false);
        let first_file = resume_file_for_db(&work.db_path(), first_id);
        let second_file = resume_file_for_db(&work.db_path(), second_id);
        fs::create_dir_all(first_file.parent().expect("resume dir")).expect("resume dir creates");
        fs::write(&first_file, b"stored chunks").expect("first resume file seeds");
        fs::write(&second_file, b"stored chunks").expect("second resume file seeds");
        service
            .cancel_batch()
            .expect("cancel all with no batch answers");
        let jobs = service.list_jobs().expect("jobs list");
        for id in [first_id, second_id] {
            let stored = jobs.iter().find(|job| job.id == id).expect("queued row");
            assert_eq!(stored.state, JobStateView::Cancelled, "job {id}");
        }
        assert!(!first_file.exists());
        assert!(!second_file.exists());
    }

    #[test]
    fn cancel_all_cancels_waiting_rows_inside_and_outside_the_running_batch() {
        let (work, input_dir, output_dir) = setup_batch_workspace("cancel-all-outside");
        let service = service_in(&work);
        set_output_folder(&service, &output_dir);
        let first = input_dir.join("song.wav");
        let second = input_dir.join("second.wav");
        let outsider = input_dir.join("outsider.wav");
        fs::copy(&first, &second).expect("second fixture copies");
        fs::copy(&first, &outsider).expect("outsider fixture copies");
        let outsider_id = insert_queued_job(&service, &input_dir, &outsider, &output_dir, false);
        let outsider_file = resume_file_for_db(&work.db_path(), outsider_id);
        fs::create_dir_all(outsider_file.parent().expect("resume dir"))
            .expect("resume dir creates");
        fs::write(&outsider_file, b"stored chunks").expect("outsider resume file seeds");
        let entered = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let sink = Arc::new(CollectSink::default());
        service
            .start_batch_with_opener(
                vec![
                    batch_item(&service, &input_dir, &first),
                    batch_item(&service, &input_dir, &second),
                ],
                Arc::new(HeldOpener {
                    entered: entered.clone(),
                    release: release.clone(),
                }),
                sink.clone(),
            )
            .expect("batch starts");
        wait_for("first job held in restore", || {
            entered.load(Ordering::SeqCst)
        });
        let jobs = service.list_jobs().expect("jobs list");
        let waiting_id = jobs
            .iter()
            .find(|job| job.state == JobStateView::Queued && job.id != outsider_id)
            .expect("second job waits")
            .id;
        service.cancel_batch().expect("cancel all answers");
        let jobs = service.list_jobs().expect("jobs list");
        for id in [waiting_id, outsider_id] {
            let stored = jobs.iter().find(|job| job.id == id).expect("waiting row");
            assert_eq!(
                stored.state,
                JobStateView::Cancelled,
                "waiting row {id} ends cancelled at once"
            );
        }
        assert!(!outsider_file.exists());
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut arrived = false;
        while Instant::now() < deadline {
            if cancelled_event_count(&sink, outsider_id) == 1 {
                arrived = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(arrived, "the outsider cancel reaches the page once");
        release.store(true, Ordering::SeqCst);
        wait_for("batch finished event", || finished_batch(&sink).is_some());
        let report = finished_batch(&sink).expect("finished report");
        for outcome in &report.outcomes {
            assert_eq!(outcome.result, JobResultView::Cancelled);
        }
        assert_eq!(cancelled_event_count(&sink, waiting_id), 1);
    }

    #[test]
    fn cancel_and_start_race_never_leaves_a_row_waiting_or_ends_it_twice() {
        let (work, input_dir, output_dir) = setup_batch_workspace("cancel-start-race");
        let service = service_in(&work);
        set_output_folder(&service, &output_dir);
        let fixture = fixture_wav();
        for round in 0..12 {
            let path = input_dir.join(format!("race-{round}.wav"));
            fs::copy(&fixture, &path).expect("race input copies");
            let job_id = insert_queued_job(&service, &input_dir, &path, &output_dir, true);
            let sink = Arc::new(CollectSink::default());
            let barrier = Arc::new(std::sync::Barrier::new(2));
            let cancel_service = service.clone();
            let cancel_barrier = barrier.clone();
            let cancel_thread = std::thread::spawn(move || {
                cancel_barrier.wait();
                cancel_service.cancel_job(job_id)
            });
            let start_service = service.clone();
            let start_sink = sink.clone();
            let start_barrier = barrier.clone();
            let start_thread = std::thread::spawn(move || {
                start_barrier.wait();
                start_service.resume_batch_with_opener(
                    Arc::new(BlockingOpener {
                        entered: Arc::new(AtomicBool::new(false)),
                        release: Arc::new(AtomicBool::new(false)),
                    }),
                    start_sink,
                )
            });
            cancel_thread
                .join()
                .expect("cancel thread joins")
                .expect("cancel of a waiting or starting row answers ok");
            start_thread
                .join()
                .expect("start thread joins")
                .expect("resume starts");
            wait_for("race batch finished", || finished_batch(&sink).is_some());
            let stored = service
                .list_jobs()
                .expect("jobs list")
                .into_iter()
                .find(|job| job.id == job_id)
                .expect("race job row");
            assert_eq!(
                stored.state,
                JobStateView::Cancelled,
                "round {round}: a cancelled row never stays waiting"
            );
            assert!(
                cancelled_event_count(&sink, job_id) <= 1,
                "round {round}: at most one cancelled event"
            );
            let report = finished_batch(&sink).expect("finished report");
            let outcomes: Vec<_> = report
                .outcomes
                .iter()
                .filter(|outcome| outcome.job_id == job_id)
                .collect();
            assert!(outcomes.len() <= 1, "round {round}: at most one outcome");
            if let Some(outcome) = outcomes.first() {
                assert_eq!(
                    outcome.result,
                    JobResultView::Cancelled,
                    "round {round}: the one outcome is cancelled"
                );
            }
        }
    }

    #[test]
    fn cancel_reaches_a_waiting_resumed_job() {
        let (work, input_dir, output_dir) = setup_batch_workspace("cancel-waiting-resume");
        let service = service_in(&work);
        set_output_folder(&service, &output_dir);
        let first = input_dir.join("song.wav");
        let second = input_dir.join("second.wav");
        fs::copy(&first, &second).expect("second fixture copies");
        let first_id = insert_queued_job(&service, &input_dir, &first, &output_dir, true);
        let second_id = insert_queued_job(&service, &input_dir, &second, &output_dir, true);
        let entered = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let sink = Arc::new(CollectSink::default());
        service
            .resume_batch_with_opener(
                Arc::new(BlockingOpener {
                    entered: entered.clone(),
                    release: release.clone(),
                }),
                sink.clone(),
            )
            .expect("resume starts");
        wait_for("first job held in restore", || {
            entered.load(Ordering::SeqCst)
        });
        service
            .cancel_job(second_id)
            .expect("waiting resumed job cancels");
        let stored = service
            .list_jobs()
            .expect("jobs list")
            .into_iter()
            .find(|job| job.id == second_id)
            .expect("resumed job row");
        assert_eq!(
            stored.state,
            JobStateView::Cancelled,
            "a waiting resumed job ends cancelled at once"
        );
        release.store(true, Ordering::SeqCst);
        wait_for("batch finished event", || finished_batch(&sink).is_some());
        let report = finished_batch(&sink).expect("finished report");
        let first_outcome = report
            .outcomes
            .iter()
            .find(|outcome| outcome.job_id == first_id)
            .expect("first job outcome");
        assert_eq!(first_outcome.result, JobResultView::Restored);
        let waiting = report
            .outcomes
            .iter()
            .find(|outcome| outcome.job_id == second_id)
            .expect("waiting job outcome");
        assert_eq!(waiting.result, JobResultView::Cancelled);
    }

    fn cancelled_event_count(sink: &CollectSink, job_id: i64) -> usize {
        sink.events()
            .iter()
            .filter(|event| {
                event.job_id == Some(job_id)
                    && matches!(
                        &event.payload,
                        BridgeEventPayload::BatchProgress { event }
                            if event.stage == EventStage::Cancelled
                    )
            })
            .count()
    }

    #[test]
    fn a_cancelled_waiting_job_is_cancelled_at_once_in_store_event_and_count() {
        let (work, input_dir, output_dir) = setup_batch_workspace("cancel-waiting-now");
        let service = service_in(&work);
        set_output_folder(&service, &output_dir);
        let first = input_dir.join("song.wav");
        let second = input_dir.join("second.wav");
        fs::copy(&first, &second).expect("second fixture copies");
        let entered = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let sink = Arc::new(CollectSink::default());
        service
            .start_batch_with_opener(
                vec![
                    batch_item(&service, &input_dir, &first),
                    batch_item(&service, &input_dir, &second),
                ],
                Arc::new(BlockingOpener {
                    entered: entered.clone(),
                    release: release.clone(),
                }),
                sink.clone(),
            )
            .expect("batch starts");
        wait_for("first job held in restore", || {
            entered.load(Ordering::SeqCst)
        });
        let waiting_id = service
            .list_jobs()
            .expect("jobs list")
            .into_iter()
            .find(|job| job.state == JobStateView::Queued)
            .expect("second job waits")
            .id;
        service.cancel_job(waiting_id).expect("waiting job cancels");

        // The first job still holds the batch. The waiting job must
        // already read cancelled in the store and on the page.
        let stored = service
            .list_jobs()
            .expect("jobs list")
            .into_iter()
            .find(|job| job.id == waiting_id)
            .expect("waiting job row");
        assert_eq!(
            stored.state,
            JobStateView::Cancelled,
            "the waiting job ends cancelled at once, not at its turn"
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut arrived = false;
        while Instant::now() < deadline {
            if cancelled_event_count(&sink, waiting_id) == 1 {
                arrived = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            arrived,
            "the cancelled event reaches the page while the first job still runs"
        );

        release.store(true, Ordering::SeqCst);
        wait_for("batch finished event", || finished_batch(&sink).is_some());
        let report = finished_batch(&sink).expect("finished report");
        let waiting = report
            .outcomes
            .iter()
            .find(|outcome| outcome.job_id == waiting_id)
            .expect("waiting job outcome");
        assert_eq!(
            waiting.result,
            JobResultView::Cancelled,
            "the batch counts the waiting job once"
        );
        assert_eq!(
            cancelled_event_count(&sink, waiting_id),
            1,
            "exactly one cancelled event for the waiting job"
        );
        let decoding_events = sink
            .events()
            .iter()
            .filter(|event| {
                event.job_id == Some(waiting_id)
                    && matches!(
                        &event.payload,
                        BridgeEventPayload::BatchProgress { event }
                            if event.stage == EventStage::Decoding
                    )
            })
            .count();
        assert_eq!(decoding_events, 0, "the waiting job never starts");
        let history = service.list_history(10, 0).expect("history reads");
        assert_eq!(history.total, 1, "only the finished job writes history");
        assert!(
            history
                .rows
                .iter()
                .all(|row| !row.input_path.contains("song.wav")),
            "a cancelled job writes no history row"
        );
    }

    #[test]
    fn cancel_all_cancels_a_waiting_job_at_once() {
        let (work, input_dir, output_dir) = setup_batch_workspace("cancel-all-now");
        let service = service_in(&work);
        set_output_folder(&service, &output_dir);
        let first = input_dir.join("song.wav");
        let second = input_dir.join("second.wav");
        fs::copy(&first, &second).expect("second fixture copies");
        let entered = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let sink = Arc::new(CollectSink::default());
        service
            .start_batch_with_opener(
                vec![
                    batch_item(&service, &input_dir, &first),
                    batch_item(&service, &input_dir, &second),
                ],
                Arc::new(HeldOpener {
                    entered: entered.clone(),
                    release: release.clone(),
                }),
                sink.clone(),
            )
            .expect("batch starts");
        wait_for("first job held in restore", || {
            entered.load(Ordering::SeqCst)
        });
        let waiting_id = service
            .list_jobs()
            .expect("jobs list")
            .into_iter()
            .find(|job| job.state == JobStateView::Queued)
            .expect("second job waits")
            .id;
        service.cancel_batch().expect("cancel all answers");

        // The running job still holds the batch and cannot end. The
        // waiting job must already read cancelled in the store and
        // on the page.
        let stored = service
            .list_jobs()
            .expect("jobs list")
            .into_iter()
            .find(|job| job.id == waiting_id)
            .expect("waiting job row");
        assert_eq!(
            stored.state,
            JobStateView::Cancelled,
            "cancel all ends the waiting job at once"
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut arrived = false;
        while Instant::now() < deadline {
            if cancelled_event_count(&sink, waiting_id) == 1 {
                arrived = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            arrived,
            "the cancelled event reaches the page while the first job still runs"
        );

        release.store(true, Ordering::SeqCst);
        wait_for("batch finished event", || finished_batch(&sink).is_some());
        let report = finished_batch(&sink).expect("finished report");
        for outcome in &report.outcomes {
            assert_eq!(
                outcome.result,
                JobResultView::Cancelled,
                "cancel all counts every job cancelled: {outcome:?}"
            );
        }
        assert_eq!(cancelled_event_count(&sink, waiting_id), 1);
    }

    #[test]
    fn a_cancelled_waiting_job_with_a_resume_file_loses_the_file_at_once() {
        let (work, input_dir, output_dir) = setup_batch_workspace("cancel-waiting-resume");
        let service = service_in(&work);
        set_output_folder(&service, &output_dir);
        let first = input_dir.join("song.wav");
        let second = input_dir.join("second.wav");
        fs::copy(&first, &second).expect("second fixture copies");
        let entered = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let sink = Arc::new(CollectSink::default());
        service
            .start_batch_with_opener(
                vec![
                    batch_item(&service, &input_dir, &first),
                    batch_item(&service, &input_dir, &second),
                ],
                Arc::new(BlockingOpener {
                    entered: entered.clone(),
                    release: release.clone(),
                }),
                sink.clone(),
            )
            .expect("batch starts");
        wait_for("first job held in restore", || {
            entered.load(Ordering::SeqCst)
        });
        let waiting_id = service
            .list_jobs()
            .expect("jobs list")
            .into_iter()
            .find(|job| job.state == JobStateView::Queued)
            .expect("second job waits")
            .id;
        let file = work
            .root
            .join("resume")
            .join(format!("job-{waiting_id}.bin"));
        fs::create_dir_all(file.parent().expect("resume dir")).expect("resume dir creates");
        fs::write(&file, b"stored chunks").expect("resume file seeds");

        service.cancel_job(waiting_id).expect("waiting job cancels");

        assert!(
            !file.exists(),
            "the resume file goes with the cancel, not at the job turn"
        );
        let stored = service
            .list_jobs()
            .expect("jobs list")
            .into_iter()
            .find(|job| job.id == waiting_id)
            .expect("waiting job row");
        assert_eq!(stored.state, JobStateView::Cancelled);

        release.store(true, Ordering::SeqCst);
        wait_for("batch finished event", || finished_batch(&sink).is_some());
        let report = finished_batch(&sink).expect("finished report");
        let waiting = report
            .outcomes
            .iter()
            .find(|outcome| outcome.job_id == waiting_id)
            .expect("waiting job outcome");
        assert_eq!(waiting.result, JobResultView::Cancelled);
        assert!(!file.exists());
    }

    #[test]
    fn cancel_all_deletes_the_resume_files_of_waiting_and_running_jobs() {
        let (work, input_dir, output_dir) = setup_batch_workspace("cancel-all-resume");
        let service = service_in(&work);
        set_output_folder(&service, &output_dir);
        let first = input_dir.join("song.wav");
        let second = input_dir.join("second.wav");
        fs::copy(&first, &second).expect("second fixture copies");
        let entered = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let sink = Arc::new(CollectSink::default());
        service
            .start_batch_with_opener(
                vec![
                    batch_item(&service, &input_dir, &first),
                    batch_item(&service, &input_dir, &second),
                ],
                Arc::new(HeldOpener {
                    entered: entered.clone(),
                    release: release.clone(),
                }),
                sink.clone(),
            )
            .expect("batch starts");
        wait_for("first job held in restore", || {
            entered.load(Ordering::SeqCst)
        });
        let jobs = service.list_jobs().expect("jobs list");
        let running_id = jobs
            .iter()
            .find(|job| job.state == JobStateView::Restoring)
            .expect("first job runs")
            .id;
        let waiting_id = jobs
            .iter()
            .find(|job| job.state == JobStateView::Queued)
            .expect("second job waits")
            .id;
        let resume_dir = work.root.join("resume");
        fs::create_dir_all(&resume_dir).expect("resume dir creates");
        let running_file = resume_dir.join(format!("job-{running_id}.bin"));
        let waiting_file = resume_dir.join(format!("job-{waiting_id}.bin"));
        fs::write(&running_file, b"stored chunks").expect("running file seeds");
        fs::write(&waiting_file, b"stored chunks").expect("waiting file seeds");

        service.cancel_batch().expect("cancel all answers");

        assert!(
            !waiting_file.exists(),
            "the waiting resume file goes with cancel all"
        );
        assert!(
            running_file.exists(),
            "the running job keeps its file until it ends"
        );

        release.store(true, Ordering::SeqCst);
        wait_for("batch finished event", || finished_batch(&sink).is_some());
        assert!(
            !running_file.exists(),
            "the running ending deletes its file"
        );
        let report = finished_batch(&sink).expect("finished report");
        for outcome in &report.outcomes {
            assert_eq!(outcome.result, JobResultView::Cancelled);
        }
    }

    /// Real GPU job through the app path: `kill` starts a 60 s batch
    /// and exits the process once stored chunks exist. `resume`
    /// opens the same app folders, recovers the job row, and resumes
    /// the batch. `reference` runs the same input to the end on a
    /// fresh app folder. Ignored by default. Run the three phases in
    /// heavy slots with `MELOMAE_MERGE_PROOF_PHASE` set.
    #[test]
    #[ignore = "needs the real model and the CUDA runtime; three phases via an env var"]
    fn real_gpu_job_killed_and_started_again_through_the_app_path() {
        let phase =
            std::env::var("MELOMAE_MERGE_PROOF_PHASE").unwrap_or_else(|_| "kill".to_string());
        let proof_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join("rep")
            .join("18-merge-proof");
        let lib_dir = std::env::var_os("MELOMAE_CUDA_LIB_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(
                    r"D:\Creative Corner\Projects\Software\melomae\.cache\cuda\v1.31.1-cuda12\lib",
                )
            });
        let runtime = lib_dir.join(runtime_library_name());
        let model = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("models")
            .join("apollo.onnx");
        let input_dir = proof_root.join("in");
        let input = input_dir.join("in60.wav");
        if !runtime.is_file() || !model.is_file() || !input.is_file() {
            eprintln!(
                "skipping merge proof: runtime {} model {} input {}",
                runtime.display(),
                model.display(),
                input.display()
            );
            return;
        }
        let (app_dir, out_dir) = if phase == "reference" {
            (proof_root.join("ref"), proof_root.join("out-ref"))
        } else {
            (proof_root.join("app"), proof_root.join("out-kill"))
        };
        let exe_dir = app_dir.join("exe");
        fs::create_dir_all(&exe_dir).expect("exe dir creates");
        if let Ok(entries) = fs::read_dir(&lib_dir) {
            for entry in entries.flatten() {
                let source = entry.path();
                if source.extension().is_some_and(|ext| ext == "dll") {
                    let _ = fs::hard_link(&source, exe_dir.join(entry.file_name()));
                }
            }
        }
        let _ = fs::hard_link(&model, exe_dir.join("apollo.onnx"));
        let service = Arc::new(
            BridgeService::new(app_dir.join("melomae.db"), exe_dir, app_dir.join("cache"))
                .expect("service opens"),
        );
        set_output_folder(&service, &out_dir);
        let patch = serde_json::json!({ "output_format": "wav" });
        service
            .set_settings(patch.as_object().expect("settings object"))
            .expect("wav output records");

        let wait_finished = |sink: &CollectSink| {
            let deadline = Instant::now() + Duration::from_secs(240);
            while Instant::now() < deadline {
                if finished_batch(sink).is_some() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            panic!("the batch never finished");
        };

        match phase.as_str() {
            "kill" => {
                let sink = Arc::new(CollectSink::default());
                service
                    .start_batch(vec![batch_item(&service, &input_dir, &input)], sink.clone())
                    .expect("batch starts");
                let deadline = Instant::now() + Duration::from_secs(180);
                loop {
                    if finished_batch(&sink).is_some() {
                        panic!("the batch ended before the kill point: {:?}", sink.events());
                    }
                    let jobs = service.list_jobs().expect("jobs list");
                    if let Some(job) = jobs.first() {
                        let file = app_dir.join("resume").join(format!("job-{}.bin", job.id));
                        let bytes = fs::metadata(&file).map_or(0, |meta| meta.len());
                        if bytes > 10_000_000 {
                            eprintln!(
                                "MERGEPROOF KILL-ME job={} state={:?} resume_bytes={bytes}",
                                job.id, job.state
                            );
                            std::process::exit(0);
                        }
                    }
                    assert!(
                        Instant::now() < deadline,
                        "stored chunks never reached the kill point"
                    );
                    std::thread::sleep(Duration::from_millis(200));
                }
            }
            "resume" => {
                let _ = service.get_app_state().expect("app state answers");
                let jobs = service.list_jobs().expect("jobs list");
                let job = jobs.first().expect("the killed job row remains");
                let file = app_dir.join("resume").join(format!("job-{}.bin", job.id));
                let bytes = fs::metadata(&file)
                    .expect("the resume file survived the kill")
                    .len();
                eprintln!(
                    "MERGEPROOF RESUME-START job={} state={:?} resume_bytes={bytes}",
                    job.id, job.state
                );
                assert!(bytes > 10_000_000);
                let sink = Arc::new(CollectSink::default());
                service.resume_batch(sink.clone()).expect("batch resumes");
                wait_finished(&sink);
                let report = finished_batch(&sink).expect("finished report");
                assert_eq!(report.outcomes.len(), 1);
                assert_eq!(report.outcomes[0].result, JobResultView::Restored);
                assert!(!file.exists(), "the restored ending deletes the file");
                assert!(
                    out_dir.join("in60.wav").is_file(),
                    "the resumed output exists"
                );
                let first_progress = sink.events().iter().find_map(|event| match &event.payload {
                    BridgeEventPayload::BatchProgress { event } => {
                        match (event.channel, event.chunk) {
                            (Some(channel), Some(chunk)) => Some((channel, chunk)),
                            _ => None,
                        }
                    }
                    _ => None,
                });
                eprintln!("MERGEPROOF FIRST-PROGRESS {first_progress:?}");
                let (channel, chunk) = first_progress.expect("the resumed run reports progress");
                assert!(
                    channel > 0 || chunk > 0,
                    "the resumed run opens past the stored chunks"
                );
            }
            "reference" => {
                let sink = Arc::new(CollectSink::default());
                service
                    .start_batch(vec![batch_item(&service, &input_dir, &input)], sink.clone())
                    .expect("batch starts");
                wait_finished(&sink);
                let report = finished_batch(&sink).expect("finished report");
                assert_eq!(report.outcomes.len(), 1);
                assert_eq!(report.outcomes[0].result, JobResultView::Restored);
                eprintln!("MERGEPROOF REFERENCE DONE");
            }
            other => panic!("unknown merge proof phase {other}"),
        }
    }

    #[cfg(windows)]
    #[test]
    fn agreement_versions_match_the_download_plan() {
        fn version_of(text: &str) -> Option<String> {
            text.split_whitespace()
                .find(|token| token.chars().next().is_some_and(|c| c.is_ascii_digit()))
                .map(str::to_string)
        }
        let plan = melomae_core::cuda_download::default_plan();
        let agreements = melomae_core::cuda_download::agreements();

        let mut agreement_versions: Vec<String> = agreements
            .iter()
            .map(|agreement| {
                version_of(agreement.component)
                    .unwrap_or_else(|| panic!("no version in {}", agreement.component))
            })
            .collect();
        let mut plan_versions: Vec<String> = plan
            .archives
            .iter()
            .filter(|archive| !archive.component.starts_with("ONNX"))
            .map(|archive| {
                version_of(&archive.component)
                    .unwrap_or_else(|| panic!("no version in {}", archive.component))
            })
            .collect();
        agreement_versions.sort();
        plan_versions.sort();
        assert_eq!(
            agreement_versions, plan_versions,
            "every pinned NVIDIA archive needs the agreement of its own version"
        );

        for agreement in agreements {
            let named = agreement
                .component
                .strip_suffix(" (cudart)")
                .unwrap_or(agreement.component);
            assert!(
                plan.archives
                    .iter()
                    .any(|archive| archive.component == named),
                "agreement names a component outside the plan: {}",
                agreement.component
            );
        }
        for archive in &plan.archives {
            if archive.component.starts_with("ONNX") {
                continue;
            }
            assert!(
                agreements.iter().any(|agreement| {
                    let named = agreement
                        .component
                        .strip_suffix(" (cudart)")
                        .unwrap_or(agreement.component);
                    named == archive.component
                }),
                "plan archive has no agreement: {}",
                archive.component
            );
        }
    }

    #[test]
    fn empty_batch_is_refused_in_start_and_preview() {
        let (work, _input_dir, output_dir) = setup_batch_workspace("empty-batch");
        let service = service_in(&work);
        set_output_folder(&service, &output_dir);
        let error = service
            .preview_batch(&[])
            .expect_err("empty preview refused");
        assert_eq!(error.code, ErrorCode::InvalidPath);
        let error = service
            .start_batch(vec![], Arc::new(CollectSink::default()))
            .expect_err("empty start refused");
        assert_eq!(error.code, ErrorCode::InvalidPath);
    }

    fn seed_triage_row(service: &BridgeService, input_dir: &Path, input_path: &Path) {
        let path_text = input_path.to_string_lossy().into_owned();
        service
            .store_retry(|store| {
                store.upsert_triage_item(&TriageItem {
                    path: path_text.clone(),
                    scan_root: Some(input_dir.to_string_lossy().into_owned()),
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
                    verdict: Verdict::Restore,
                    reason: None,
                    scanned_at: 1,
                })
            })
            .expect("triage row seeds");
    }

    #[test]
    fn remove_triage_items_deletes_only_the_chosen_rows_and_keeps_every_file() {
        let (work, input_dir, _output_dir) = setup_batch_workspace("remove-rows");
        let service = service_in(&work);
        let keep = input_dir.join("keep.wav");
        let drop_path = input_dir.join("drop.wav");
        fs::copy(fixture_wav(), &keep).expect("keep fixture copies");
        fs::copy(fixture_wav(), &drop_path).expect("drop fixture copies");
        let keep_bytes = fs::read(&keep).expect("keep bytes");
        let drop_bytes = fs::read(&drop_path).expect("drop bytes");
        let keep_time = fs::metadata(&keep)
            .and_then(|meta| meta.modified())
            .expect("keep mtime");
        let drop_time = fs::metadata(&drop_path)
            .and_then(|meta| meta.modified())
            .expect("drop mtime");
        seed_triage_row(&service, &input_dir, &keep);
        seed_triage_row(&service, &input_dir, &drop_path);

        let drop_text = drop_path.to_string_lossy().into_owned();
        service
            .remove_triage_items(std::slice::from_ref(&drop_text))
            .expect("one row removes");
        let rows = service.list_triage_items().expect("rows list");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].path, keep.to_string_lossy());
        assert_eq!(fs::read(&keep).expect("keep bytes after"), keep_bytes);
        assert_eq!(fs::read(&drop_path).expect("drop bytes after"), drop_bytes);
        assert_eq!(
            fs::metadata(&keep)
                .and_then(|meta| meta.modified())
                .expect("keep mtime after"),
            keep_time
        );
        assert_eq!(
            fs::metadata(&drop_path)
                .and_then(|meta| meta.modified())
                .expect("drop mtime after"),
            drop_time
        );

        // A new service on the same database still has the row gone.
        drop(service);
        let reopened = Arc::new(
            BridgeService::new(work.db_path(), work.dir("exe"), work.dir("cache"))
                .expect("reopened service"),
        );
        let rows = reopened.list_triage_items().expect("reopened rows");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].path, keep.to_string_lossy());

        // Removing every remaining row leaves no triage row and no file change.
        reopened
            .remove_triage_items(&[rows[0].path.clone()])
            .expect("all rows remove");
        assert!(reopened
            .list_triage_items()
            .expect("rows after all")
            .is_empty());
        assert_eq!(fs::read(&keep).expect("keep bytes final"), keep_bytes);
        assert_eq!(fs::read(&drop_path).expect("drop bytes final"), drop_bytes);
    }

    #[test]
    fn remove_triage_items_refuses_while_a_scan_holds_the_slot() {
        let (work, input_dir, _output_dir) = setup_batch_workspace("remove-scan");
        let service = service_in(&work);
        let song = input_dir.join("song.wav");
        seed_triage_row(&service, &input_dir, &song);
        {
            let mut slot = service.scan_slot.lock().expect("scan slot");
            *slot = Some(RunningScan {
                hub: Arc::new(EventHub::new(97, RunKind::Scan)),
                cancel: Arc::new(AtomicBool::new(false)),
                attempt_id: 97,
            });
        }
        let error = service
            .remove_triage_items(&[song.to_string_lossy().into_owned()])
            .expect_err("remove while scanning must be refused");
        assert_eq!(error.code, ErrorCode::ScanAlreadyRunning);
        assert_eq!(service.list_triage_items().expect("rows").len(), 1);
    }

    #[test]
    fn remove_triage_row_keeps_a_running_job_and_it_finishes() {
        let (work, input_dir, output_dir) = setup_batch_workspace("remove-running");
        let service = service_in(&work);
        set_output_folder(&service, &output_dir);
        let song = input_dir.join("song.wav");
        let song_bytes = fs::read(&song).expect("song bytes before");
        let entered = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let sink = Arc::new(CollectSink::default());
        service
            .start_batch_with_opener(
                vec![batch_item(&service, &input_dir, &song)],
                Arc::new(BlockingOpener {
                    entered: entered.clone(),
                    release: release.clone(),
                }),
                sink.clone(),
            )
            .expect("batch starts");
        wait_for("job held in restore", || entered.load(Ordering::SeqCst));
        let before = service.list_jobs().expect("jobs before");
        assert_eq!(before.len(), 1);
        assert_eq!(before[0].state, JobStateView::Restoring);

        service
            .remove_triage_items(&[song.to_string_lossy().into_owned()])
            .expect("row removes during a running job");
        assert!(service
            .list_triage_items()
            .expect("rows after remove")
            .is_empty());
        let during = service.list_jobs().expect("jobs during");
        assert_eq!(during.len(), 1);
        assert_eq!(during[0].id, before[0].id);
        assert_eq!(during[0].state, JobStateView::Restoring);

        release.store(true, Ordering::SeqCst);
        wait_for("batch finished event", || finished_batch(&sink).is_some());
        let report = finished_batch(&sink).expect("finished report");
        assert_eq!(report.outcomes.len(), 1);
        assert_eq!(report.outcomes[0].job_id, before[0].id);
        assert_eq!(report.outcomes[0].result, JobResultView::Restored);
        let after = service.list_jobs().expect("jobs after");
        assert_eq!(after[0].state, JobStateView::Done);
        assert!(output_dir.join("song.flac").is_file());
        assert_eq!(fs::read(&song).expect("song bytes after"), song_bytes);
    }

    #[test]
    fn remove_triage_row_keeps_a_queued_job_and_resume_finishes_it() {
        let (work, input_dir, output_dir) = setup_batch_workspace("remove-queued");
        let service = service_in(&work);
        set_output_folder(&service, &output_dir);
        let song = input_dir.join("song.wav");
        let job_id = insert_queued_job(&service, &input_dir, &song, &output_dir, false);
        seed_triage_row(&service, &input_dir, &song);
        service
            .remove_triage_items(&[song.to_string_lossy().into_owned()])
            .expect("row removes with a queued job");
        assert!(service
            .list_triage_items()
            .expect("rows after remove")
            .is_empty());
        let queued = service.list_jobs().expect("jobs after remove");
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].id, job_id);
        assert_eq!(queued[0].state, JobStateView::Queued);

        let sink = Arc::new(CollectSink::default());
        service
            .resume_batch(sink.clone())
            .expect("resume starts without the triage row");
        wait_for("resumed batch finished", || finished_batch(&sink).is_some());
        let report = finished_batch(&sink).expect("finished report");
        assert_eq!(report.outcomes.len(), 1);
        assert_eq!(report.outcomes[0].job_id, job_id);
        assert_eq!(report.outcomes[0].result, JobResultView::Restored);
        let after = service.list_jobs().expect("jobs after resume");
        assert_eq!(after[0].state, JobStateView::Done);
        assert!(output_dir.join("song.flac").is_file());
    }

    #[test]
    fn retry_after_remove_keeps_the_job_settings_and_tags() {
        let (work, input_dir, output_dir) = setup_batch_workspace("remove-retry");
        let service = service_in(&work);
        let patch = serde_json::json!({
            "output_folder": output_dir.to_string_lossy().into_owned(),
            "output_format": "mp3",
            "mp3_bitrate": 192,
        });
        service
            .set_settings(patch.as_object().expect("object"))
            .expect("settings save");
        let song = input_dir.join("song.wav");
        let song_bytes = fs::read(&song).expect("song bytes before");
        let output = output_dir.join("song.mp3");
        let job_id = {
            let store = service.store.lock().expect("store lock");
            let ids = store
                .insert_jobs(&[melomae_core::store::NewJobRow {
                    input_path: song.to_string_lossy().into_owned(),
                    restore_enabled: false,
                    output_path: Some(output.to_string_lossy().into_owned()),
                    verdict: Some(Verdict::Restore),
                    bitrate_kbps: Some(192),
                }])
                .expect("failed job inserts");
            store
                .transition_job(ids[0], JobState::Failed)
                .expect("job fails");
            ids[0]
        };
        seed_triage_row(&service, &input_dir, &song);
        service
            .remove_triage_items(&[song.to_string_lossy().into_owned()])
            .expect("row removes before retry");
        assert!(service
            .list_triage_items()
            .expect("rows after remove")
            .is_empty());

        let sink = Arc::new(CollectSink::default());
        let ack = service
            .retry_job(job_id, sink.clone())
            .expect("retry starts after remove");
        assert_eq!(ack.old_job_id, job_id);
        wait_for("retry batch finished", || finished_batch(&sink).is_some());
        let report = finished_batch(&sink).expect("finished report");
        assert_eq!(report.outcomes.len(), 1);
        assert_eq!(report.outcomes[0].result, JobResultView::Restored);
        let jobs = service.list_jobs().expect("jobs after retry");
        assert_eq!(jobs.len(), 2);
        let retried = jobs
            .iter()
            .find(|job| job.id == report.outcomes[0].job_id)
            .expect("retried job row");
        assert_eq!(retried.input_path, song.to_string_lossy());
        assert_eq!(
            retried.output_path,
            Some(output.to_string_lossy().into_owned())
        );
        assert!(!retried.restore_enabled);
        assert_eq!(retried.bitrate_kbps, Some(192));
        assert_eq!(retried.verdict, Some(VerdictView::Restore));
        assert_eq!(retried.state, JobStateView::Done);
        assert!(output.is_file());
        assert!(melomae_core::decode::decode_file(&output).is_ok());
        assert_eq!(fs::read(&song).expect("song bytes after"), song_bytes);
    }
}
