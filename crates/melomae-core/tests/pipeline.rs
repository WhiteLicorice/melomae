//! The job pipeline end to end, with a fake restore backend (ticket 17).
//!
//! The decode, encode, tag, provenance, and store stages are the real ones on small
//! files. Only the restore backend is fake. The heavy real model run lives in
//! `pipeline_e2e.rs`.

mod common;
mod setup;

use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use melomae_core::decode::{decode_file_with_sha256, AudioBuffer};

/// Hash a file with no cancel flag, for the fixture assertions.
fn hash_file(path: &Path) -> Result<String, melomae_core::decode::DecodeError> {
    melomae_core::decode::hash_file(path, &AtomicBool::new(false))
}
use melomae_core::encode::{encode, OutputFormat};
use melomae_core::inference::{
    BackendOpener, ChunkedInference, Device, InferenceError, Model, RestoreBackend, RestoreOutcome,
    RestoreProgress, RestoreSettings,
};
use melomae_core::pipeline::{
    plan_batch, plan_output_path, recover_and_clean, retry_failed_job, run_batch, run_pending_jobs,
    validate_roots, BatchHandle, JobResult, PipelineConfig, PipelineError, PipelineEvent,
    PipelineItem, Stage,
};
use melomae_core::provenance::{
    parse as parse_provenance, stamp, Provenance, Restore as ProvRestore,
};
use melomae_core::store::{
    HistoryDevice, HistoryResult, JobId, JobNotes, JobState, NewJobRow, Store, Verdict,
};
use melomae_core::tag_copy::read_tags;

use common::{sine, write_wav_f32};
use setup::TempDir;

/// A temporary database file that is deleted when it drops.
struct TempDb {
    path: PathBuf,
}

impl TempDb {
    fn new(tag: &str) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::time::{SystemTime, UNIX_EPOCH};

        static COUNTER: AtomicU64 = AtomicU64::new(0);

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
        let mut path = std::env::temp_dir();
        path.push(format!(
            "melomae-pipeline-{tag}-{}-{nanos}-{sequence}.db",
            std::process::id()
        ));
        Self { path }
    }

    fn open(&self) -> Store {
        Store::open(&self.path).expect("open the temporary store")
    }
}

impl Drop for TempDb {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
        for suffix in ["-journal", "-wal", "-shm"] {
            let mut sidecar = self.path.clone().into_os_string();
            sidecar.push(suffix);
            let _ = fs::remove_file(PathBuf::from(sidecar));
        }
    }
}

/// One scripted restore of the fake backend.
#[derive(Clone)]
struct Behavior {
    progress: Vec<RestoreProgress>,
    error: Option<InferenceError>,
    side_effect: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl Behavior {
    fn ok() -> Self {
        Self {
            progress: vec![RestoreProgress {
                chunk: 0,
                chunks: 1,
                channel: 0,
            }],
            error: None,
            side_effect: None,
        }
    }

    fn fail(error: InferenceError) -> Self {
        Self {
            progress: Vec::new(),
            error: Some(error),
            side_effect: None,
        }
    }
}

/// The shared script and counters of the fake opener.
#[derive(Default)]
struct FakeState {
    cpu_opens: usize,
    gpu_opens: usize,
    gpu_open_error: Option<InferenceError>,
    cpu: VecDeque<Behavior>,
    gpu: VecDeque<Behavior>,
    vram: VecDeque<Option<u64>>,
    vram_reads: usize,
}

struct FakeBackend {
    state: Arc<Mutex<FakeState>>,
    device: Device,
}

impl RestoreBackend for FakeBackend {
    fn restore(
        &self,
        channels: &[Vec<f32>],
        _settings: &RestoreSettings,
        progress: &mut dyn FnMut(RestoreProgress),
        cancel: &AtomicBool,
    ) -> Result<RestoreOutcome, InferenceError> {
        if cancel.load(Ordering::Relaxed) {
            return Ok(RestoreOutcome::Cancelled);
        }
        let behavior = {
            let mut state = self.state.lock().expect("the fake state");
            let queue = match self.device {
                Device::Gpu | Device::Auto => &mut state.gpu,
                Device::Cpu => &mut state.cpu,
            };
            queue.pop_front().unwrap_or_else(Behavior::ok)
        };
        if let Some(side_effect) = &behavior.side_effect {
            side_effect();
        }
        for report in &behavior.progress {
            if cancel.load(Ordering::Relaxed) {
                return Ok(RestoreOutcome::Cancelled);
            }
            progress(*report);
        }
        if cancel.load(Ordering::Relaxed) {
            return Ok(RestoreOutcome::Cancelled);
        }
        if let Some(error) = &behavior.error {
            return Err(error.clone());
        }
        Ok(RestoreOutcome::Complete(channels.to_vec()))
    }
}

struct FakeOpener {
    state: Arc<Mutex<FakeState>>,
}

impl FakeOpener {
    fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(FakeState::default())),
        }
    }

    fn script(&self, device: Device, behaviors: Vec<Behavior>) {
        let mut state = self.state.lock().expect("the fake state");
        match device {
            Device::Cpu => state.cpu = behaviors.into(),
            Device::Gpu | Device::Auto => state.gpu = behaviors.into(),
        }
    }

    fn script_vram(&self, values: Vec<Option<u64>>) {
        let mut state = self.state.lock().expect("the fake state");
        state.vram = values.into();
    }

    fn vram_reads(&self) -> usize {
        self.state.lock().expect("the fake state").vram_reads
    }

    fn opens(&self, device: Device) -> usize {
        let state = self.state.lock().expect("the fake state");
        match device {
            Device::Cpu => state.cpu_opens,
            Device::Gpu | Device::Auto => state.gpu_opens,
        }
    }
}

impl BackendOpener for FakeOpener {
    fn gpu_available(&self) -> bool {
        true
    }

    fn gpu_vram_bytes(&self) -> Option<u64> {
        let mut state = self.state.lock().expect("the fake state");
        state.vram_reads += 1;
        state.vram.pop_front().unwrap_or(None)
    }

    fn open(&self, device: Device) -> Result<Box<dyn RestoreBackend>, InferenceError> {
        let mut state = self.state.lock().expect("the fake state");
        match device {
            Device::Cpu => state.cpu_opens += 1,
            Device::Gpu | Device::Auto => {
                state.gpu_opens += 1;
                if let Some(error) = &state.gpu_open_error {
                    return Err(error.clone());
                }
            }
        }
        Ok(Box::new(FakeBackend {
            state: Arc::clone(&self.state),
            device,
        }))
    }
}

/// Write a one second stereo sine WAV at `path`, with parent folders.
fn write_tone_wav(path: &Path) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create the input folder");
    }
    let left = sine(44_100, 440.0, 0.4, 44_100);
    let right = sine(44_100, 660.0, 0.4, 44_100);
    write_wav_f32(path, 44_100, &[left, right]);
}

/// Write a one second stereo sine FLAC at `path`, with the real encoder.
fn write_tone_flac(path: &Path) {
    let left = sine(44_100, 440.0, 0.4, 44_100);
    let right = sine(44_100, 660.0, 0.4, 44_100);
    let audio = AudioBuffer::new(44_100, vec![left, right]);
    let (result, _) =
        encode(&audio, path, OutputFormat::Flac, None, None).expect("encode the FLAC fixture");
    assert!(matches!(
        result,
        melomae_core::encode::EncodeResult::Complete(_)
    ));
}

/// Write a one second stereo sine MP3 at `path`, with the real encoder.
fn write_tone_mp3(path: &Path) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create the input folder");
    }
    let left = sine(44_100, 440.0, 0.4, 44_100);
    let right = sine(44_100, 660.0, 0.4, 44_100);
    let audio = AudioBuffer::new(44_100, vec![left, right]);
    let (result, _) =
        encode(&audio, path, OutputFormat::Mp3, None, None).expect("encode the MP3 fixture");
    assert!(matches!(
        result,
        melomae_core::encode::EncodeResult::Complete(_)
    ));
}

/// One pipeline item under `root` with restore on.
fn item(root: &Path, path: PathBuf) -> PipelineItem {
    PipelineItem {
        input_root: root.to_path_buf(),
        input_path: path,
        verdict: Some(Verdict::Restore),
        restore_enabled: true,
    }
}

/// The pipeline config the light tests use: FLAC out, fixed chunk, CPU.
fn config(output_root: PathBuf) -> PipelineConfig {
    PipelineConfig {
        output_root,
        format: OutputFormat::Flac,
        bitrate: None,
        device: Device::Cpu,
        chunk_seconds: Some(6.0),
    }
}

/// Run a batch and collect its events.
fn run(
    store: &Store,
    config: &PipelineConfig,
    items: &[PipelineItem],
    opener: &FakeOpener,
    handle: &BatchHandle,
) -> (melomae_core::pipeline::BatchReport, Vec<PipelineEvent>) {
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&events);
    let report = run_batch(store, config, items, opener, handle, &mut move |event| {
        sink.lock().expect("the event list").push(event)
    })
    .expect("the batch must run");
    let collected = events.lock().expect("the event list").clone();
    (report, collected)
}

/// The last provenance value of an output file, as key value pairs.
fn provenance_pairs(path: &Path) -> Vec<(String, String)> {
    let tags = read_tags(path).expect("read the output tags");
    let field = tags
        .custom()
        .iter()
        .find(|field| field.name().eq_ignore_ascii_case("MELOMAE_PROVENANCE"))
        .expect("the output holds a provenance field");
    let value = field.values().last().expect("the field holds a value");
    parse_provenance(value).expect("the provenance value parses")
}

fn pair<'a>(pairs: &'a [(String, String)], key: &str) -> &'a str {
    pairs
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.as_str())
        .expect("the key exists")
}

/// Names of the encode temporary files in `dir`, sorted.
fn temporary_files(dir: &Path) -> Vec<String> {
    let mut names = Vec::new();
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.contains(".melomae-") {
                names.push(name);
            }
        }
    }
    names.sort();
    names
}

#[test]
fn pipeline_plans_mirrored_outputs_for_nested_inputs() {
    let dir = TempDir::new("melomae-pipeline-plan");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let nested = input_root.join("a/b/song.wav");
    let planned = plan_output_path(&input_root, &output_root, &nested, OutputFormat::Flac)
        .expect("a nested input plans");
    assert_eq!(planned, output_root.join("a/b/song.flac"));

    let planned = plan_output_path(&input_root, &output_root, &input_root, OutputFormat::Wav)
        .expect("a single file root plans to its file name");
    assert_eq!(planned, output_root.join("in.wav"));
}

#[test]
fn pipeline_validate_roots_rejects_equal_and_nested_output_roots() {
    let dir = TempDir::new("melomae-pipeline-roots");
    let input_root = dir.join("in");
    fs::create_dir_all(&input_root).expect("create the input folder");

    let error = validate_roots(&input_root, &input_root).expect_err("equal roots must fail");
    assert!(matches!(error, PipelineError::Plan(_)), "{error:?}");
    assert!(
        error.to_string().contains("outside the input folder"),
        "{error}"
    );

    let inside = input_root.join("out");
    let error = validate_roots(&input_root, &inside).expect_err("a nested output must fail");
    assert!(
        error.to_string().contains("outside the input folder"),
        "{error}"
    );

    let parent = dir.path().to_path_buf();
    validate_roots(&input_root, &parent)
        .expect("an input folder inside the output folder is allowed");
}

#[test]
fn pipeline_validate_roots_sees_only_the_root_it_is_given() {
    // The defect this pins: after a route change the screen sent each
    // file parent folder as the root. An output folder inside the true
    // scan root but outside that parent folder then passed this check.
    // The check stays exact for the root it receives. The store now
    // supplies the true scan root, so the refusal fires.
    let dir = TempDir::new("melomae-pipeline-roots-given");
    let music = dir.join("Music");
    let album = music.join("AlbumA");
    let output_inside = music.join("out");
    fs::create_dir_all(&album).expect("create the album folder");
    fs::create_dir_all(&output_inside).expect("create the output folder");

    validate_roots(&album, &output_inside)
        .expect("a parent folder root misses the nested output folder");

    let error = validate_roots(&music, &output_inside)
        .expect_err("the true scan root refuses the nested output folder");
    assert!(
        error.to_string().contains("outside the input folder"),
        "{error}"
    );
}

#[test]
fn pipeline_runs_real_small_files_end_to_end_with_a_fake_restore() {
    let dir = TempDir::new("melomae-pipeline-e2e-light");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let input = input_root.join("a/b/song.wav");
    write_tone_wav(&input);
    let bytes_before = fs::read(&input).expect("read the input");
    let expected_hash = hash_file(&input).expect("hash the input");

    let db = TempDb::new("e2e");
    let store = db.open();
    let opener = FakeOpener::new();
    let handle = BatchHandle::new();
    let (report, events) = run(
        &store,
        &config(output_root.clone()),
        &[item(&input_root, input.clone())],
        &opener,
        &handle,
    );

    assert_eq!(report.count(JobResult::Restored), 1, "{report:?}");
    let outcome = &report.outcomes[0];
    let output = output_root.join("a/b/song.flac");
    assert_eq!(outcome.output_path.as_deref(), Some(output.as_path()));
    assert_eq!(outcome.device, Some(Device::Cpu));
    assert!(output.is_file(), "the mirrored FLAC must exist");
    assert_eq!(
        fs::read(&input).expect("read the input again"),
        bytes_before,
        "the input bytes must not change"
    );

    let (_, decoded_hash) = decode_file_with_sha256(&input).expect("decode the input again");
    assert_eq!(decoded_hash, expected_hash, "the hash reads must agree");

    let pairs = provenance_pairs(&output);
    assert_eq!(pair(&pairs, "model"), "apollo");
    assert_eq!(pair(&pairs, "device"), "cpu");
    assert_eq!(pair(&pairs, "chunk"), "6/1/1");
    assert_ne!(pair(&pairs, "sha256"), "none");

    let job = store.job(outcome.job_id).expect("read the job");
    assert_eq!(job.state, JobState::Done);
    assert_eq!(
        job.output_path.as_deref().map(Path::new),
        Some(output.as_path()),
        "the job row output path is the planned output path"
    );

    let history = store.history().expect("read the history");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].result, HistoryResult::Restored);
    assert_eq!(
        history[0].input_sha256.as_deref(),
        Some(expected_hash.as_str())
    );
    assert_eq!(history[0].verdict, Some(Verdict::Restore));
    assert!(history[0].provenance.is_some(), "the row holds the value");
    assert_eq!(history[0].restore_ran, Some(true), "the job ran a restore");
    assert_eq!(
        history[0].device,
        Some(HistoryDevice::Cpu),
        "the CPU produced the output"
    );

    // The report counts agree with the history rows.
    let restored_rows = history
        .iter()
        .filter(|row| row.result == HistoryResult::Restored)
        .count();
    assert_eq!(report.count(JobResult::Restored), restored_rows);

    // The stage order is decode, restore, encode, tagging, done.
    let stages: Vec<Stage> = events
        .iter()
        .filter(|event| event.job_id == outcome.job_id)
        .map(|event| event.stage)
        .collect();
    let position = |stage: Stage| stages.iter().position(|seen| *seen == stage);
    let decode_at = position(Stage::Decoding).expect("a decoding event");
    let restore_at = position(Stage::Restoring).expect("a restoring event");
    let encode_at = position(Stage::Encoding).expect("an encoding event");
    let tagging_at = position(Stage::Tagging).expect("a tagging event");
    let done_at = position(Stage::Done).expect("a done event");
    assert!(decode_at < restore_at, "{stages:?}");
    assert!(restore_at < encode_at, "{stages:?}");
    assert!(encode_at < tagging_at, "{stages:?}");
    assert!(tagging_at < done_at, "{stages:?}");
    assert!(
        events.iter().any(|event| event.progress.is_some()),
        "a restore progress event must carry the chunk counts"
    );
    assert_eq!(opener.opens(Device::Cpu), 1, "the CPU backend opens once");
}

#[test]
fn pipeline_restore_off_needs_no_backend_and_writes_model_none() {
    let dir = TempDir::new("melomae-pipeline-restore-off");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let input = input_root.join("song.wav");
    write_tone_wav(&input);

    let db = TempDb::new("restore-off");
    let store = db.open();
    let opener = FakeOpener::new();
    let handle = BatchHandle::new();
    let mut off = item(&input_root, input);
    off.restore_enabled = false;
    let (report, _) = run(
        &store,
        &config(output_root.clone()),
        &[off],
        &opener,
        &handle,
    );

    assert_eq!(report.count(JobResult::Restored), 1, "{report:?}");
    assert_eq!(opener.opens(Device::Cpu), 0, "restore off opens no backend");
    assert_eq!(opener.opens(Device::Gpu), 0, "restore off opens no backend");

    let output = output_root.join("song.flac");
    let pairs = provenance_pairs(&output);
    assert_eq!(pair(&pairs, "model"), "none");
    assert_eq!(pair(&pairs, "sha256"), "none");
    assert_eq!(pair(&pairs, "device"), "none");
    assert_eq!(pair(&pairs, "chunk"), "none");
    let history = store.history().expect("read the history");
    assert_eq!(history.len(), 1);
    assert_eq!(
        history[0].restore_ran,
        Some(false),
        "the job only encoded the file"
    );
    assert_eq!(history[0].device, None, "no device produced a restore");

    let native = melomae_core::decode::decode_file_native(&output)
        .expect("decode the output at its native rate");
    assert_eq!(
        native.sample_rate(),
        44_100,
        "the output follows SRS section 7"
    );
}

#[test]
fn pipeline_skips_an_existing_output_before_decode() {
    let dir = TempDir::new("melomae-pipeline-skip-early");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    // Garbage bytes would fail a decode. The skip must win before the decode.
    let input = input_root.join("song.wav");
    fs::create_dir_all(&input_root).expect("create the input folder");
    fs::write(&input, b"not audio at all").expect("write the garbage input");
    let output = output_root.join("song.flac");
    fs::create_dir_all(&output_root).expect("create the output folder");
    fs::write(&output, b"keep me").expect("write the existing output");
    let expected_hash = hash_file(&input).expect("hash by reading only");

    let db = TempDb::new("skip-early");
    let store = db.open();
    let opener = FakeOpener::new();
    let (report, _) = run(
        &store,
        &config(output_root.clone()),
        &[item(&input_root, input.clone())],
        &opener,
        &BatchHandle::new(),
    );

    assert_eq!(report.count(JobResult::Skipped), 1, "{report:?}");
    let outcome = &report.outcomes[0];
    assert_eq!(outcome.skip_reason.as_deref(), Some("exists already"));
    assert_eq!(fs::read(&output).expect("read the output"), b"keep me");
    let history = store.history().expect("read the history");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].result, HistoryResult::Skipped);
    assert_eq!(
        history[0].input_sha256.as_deref(),
        Some(expected_hash.as_str())
    );
    assert_eq!(
        history[0].restore_ran,
        Some(false),
        "the skip lands before any restore attempt"
    );
    assert_eq!(history[0].device, None);
    assert_eq!(
        store.job(outcome.job_id).expect("read the job").state,
        JobState::Done
    );
    assert_eq!(
        store
            .job(outcome.job_id)
            .expect("read the job")
            .skip_reason
            .as_deref(),
        Some("exists already"),
        "the stored job row keeps the skip reason for a later session"
    );
}

#[test]
fn pipeline_skip_with_an_unreadable_input_fails_the_job() {
    let dir = TempDir::new("melomae-pipeline-skip-unreadable");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    fs::create_dir_all(&input_root).expect("create the input folder");
    let missing = input_root.join("gone.wav");
    fs::create_dir_all(&output_root).expect("create the output folder");
    fs::write(output_root.join("gone.flac"), b"keep me").expect("write the output");

    let db = TempDb::new("skip-unreadable");
    let store = db.open();
    let opener = FakeOpener::new();
    let (report, _) = run(
        &store,
        &config(output_root),
        &[item(&input_root, missing)],
        &opener,
        &BatchHandle::new(),
    );

    assert_eq!(report.count(JobResult::Failed), 1, "{report:?}");
    let history = store.history().expect("read the history");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].result, HistoryResult::Failed);
    assert_eq!(history[0].input_sha256, None, "no hash may be invented");
}

#[test]
fn pipeline_cancel_before_decode_leaves_no_output() {
    let dir = TempDir::new("melomae-pipeline-cancel-early");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let input = input_root.join("song.wav");
    write_tone_wav(&input);

    let db = TempDb::new("cancel-early");
    let store = db.open();
    let opener = FakeOpener::new();
    let handle = BatchHandle::new();
    let cancelling = handle.clone();
    let report = run_batch(
        &store,
        &config(output_root.clone()),
        &[item(&input_root, input)],
        &opener,
        &handle,
        &mut move |event| {
            if event.stage == Stage::Decoding {
                cancelling.cancel_job(event.job_id);
            }
        },
    )
    .expect("the batch must run");

    assert_eq!(report.count(JobResult::Cancelled), 1, "{report:?}");
    assert!(!output_root.join("song.flac").exists());
    assert!(store.history().expect("read the history").is_empty());
    let job = store.job(report.outcomes[0].job_id).expect("read the job");
    assert_eq!(job.state, JobState::Cancelled);
}

#[test]
fn pipeline_cancel_during_restore_leaves_no_output_no_temp_no_history() {
    let dir = TempDir::new("melomae-pipeline-cancel-restore");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let input = input_root.join("song.wav");
    write_tone_wav(&input);

    let db = TempDb::new("cancel-restore");
    let store = db.open();
    let opener = FakeOpener::new();
    let handle = BatchHandle::new();
    let cancelling = handle.clone();
    let mut first = true;
    let report = run_batch(
        &store,
        &config(output_root.clone()),
        &[item(&input_root, input)],
        &opener,
        &handle,
        &mut move |event| {
            if first && event.stage == Stage::Restoring && event.progress.is_none() {
                first = false;
                cancelling.cancel_job(event.job_id);
            }
        },
    )
    .expect("the batch must run");

    assert_eq!(report.count(JobResult::Cancelled), 1, "{report:?}");
    assert!(!output_root.join("song.flac").exists());
    assert_eq!(
        temporary_files(&output_root),
        Vec::<String>::new(),
        "no temporary file may remain"
    );
    assert!(
        store.history().expect("read the history").is_empty(),
        "a cancelled job writes no history row"
    );
    let job = store.job(report.outcomes[0].job_id).expect("read the job");
    assert_eq!(job.state, JobState::Cancelled);
}

#[test]
fn pipeline_cancel_all_cancels_the_running_and_waiting_jobs() {
    let dir = TempDir::new("melomae-pipeline-cancel-all");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let first_input = input_root.join("a.wav");
    let second_input = input_root.join("b.wav");
    write_tone_wav(&first_input);
    write_tone_wav(&second_input);

    let db = TempDb::new("cancel-all");
    let store = db.open();
    let opener = FakeOpener::new();
    let handle = BatchHandle::new();
    let cancelling = handle.clone();
    let mut done = false;
    let report = run_batch(
        &store,
        &config(output_root.clone()),
        &[
            item(&input_root, first_input),
            item(&input_root, second_input),
        ],
        &opener,
        &handle,
        &mut move |event| {
            if !done && event.stage == Stage::Restoring && event.progress.is_none() {
                done = true;
                cancelling.cancel_all();
            }
        },
    )
    .expect("the batch must run");

    assert_eq!(report.count(JobResult::Cancelled), 2, "{report:?}");
    for outcome in &report.outcomes {
        assert_eq!(
            store.job(outcome.job_id).expect("read the job").state,
            JobState::Cancelled
        );
    }
    assert!(!output_root.join("a.flac").exists());
    assert!(!output_root.join("b.flac").exists());
    assert!(store.history().expect("read the history").is_empty());
}

#[test]
fn pipeline_a_job_claimed_cancelled_before_its_turn_is_counted_without_events() {
    let dir = TempDir::new("melomae-pipeline-claim-cancelled-waiting");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let first_input = input_root.join("a.wav");
    let second_input = input_root.join("b.wav");
    write_tone_wav(&first_input);
    write_tone_wav(&second_input);

    let db = TempDb::new("claim-cancelled-waiting");
    let store = db.open();
    let claim_store = db.open();
    let opener = FakeOpener::new();
    let handle = BatchHandle::new();
    let cancelling = handle.clone();
    let seen: Arc<Mutex<Vec<(JobId, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_in = seen.clone();
    let mut claimed = false;
    let report = run_batch(
        &store,
        &config(output_root.clone()),
        &[
            item(&input_root, first_input),
            item(&input_root, second_input),
        ],
        &opener,
        &handle,
        &mut move |event| {
            seen_in
                .lock()
                .expect("seen lock")
                .push((event.job_id, format!("{:?}", event.stage)));
            if !claimed && event.stage == Stage::Restoring && event.progress.is_none() {
                claimed = true;
                // The bridge claim, from a second connection: flag the
                // waiting job and end it cancelled in the store at once.
                let waiting = claim_store
                    .jobs()
                    .expect("read the jobs")
                    .into_iter()
                    .find(|job| job.state == JobState::Queued)
                    .expect("the second job waits");
                assert!(
                    cancelling.cancel_job(waiting.id),
                    "the waiting job registers"
                );
                assert!(
                    claim_store
                        .finish_cancelled_if_queued(waiting.id)
                        .expect("the claim writes"),
                    "the queued job takes the cancelled ending"
                );
            }
        },
    )
    .expect("the batch must run");

    assert!(report.store_failure.is_none(), "{report:?}");
    assert_eq!(report.count(JobResult::Restored), 1, "{report:?}");
    assert_eq!(report.count(JobResult::Cancelled), 1, "{report:?}");
    let waiting = report
        .outcomes
        .iter()
        .find(|outcome| outcome.result == JobResult::Cancelled)
        .expect("the waiting job outcome");
    let seen = seen.lock().expect("seen lock");
    assert!(
        seen.iter().all(|(job_id, _)| *job_id != waiting.job_id),
        "the loop emits no event for a job claimed cancelled: {seen:?}"
    );
    let job = store.job(waiting.job_id).expect("read the job");
    assert_eq!(job.state, JobState::Cancelled);
    assert_eq!(
        store.history().expect("read the history").len(),
        1,
        "a cancelled job writes no history row"
    );
    assert!(!output_root.join("b.flac").exists());
}

#[test]
fn pipeline_failure_isolation_truncated_input_fails_with_its_hash_and_batch_goes_on() {
    let dir = TempDir::new("melomae-pipeline-isolation");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let bad = input_root.join("bad.wav");
    write_tone_wav(&bad);
    let mut bytes = fs::read(&bad).expect("read the input");
    bytes.truncate(bytes.len() / 2);
    fs::write(&bad, &bytes).expect("truncate the input");
    let bad_hash = hash_file(&bad).expect("hash the truncated input");
    let good = input_root.join("good.wav");
    write_tone_wav(&good);

    let db = TempDb::new("isolation");
    let store = db.open();
    let opener = FakeOpener::new();
    let (report, _) = run(
        &store,
        &config(output_root.clone()),
        &[item(&input_root, bad.clone()), item(&input_root, good)],
        &opener,
        &BatchHandle::new(),
    );

    assert_eq!(report.count(JobResult::Failed), 1, "{report:?}");
    assert_eq!(report.count(JobResult::Restored), 1, "{report:?}");
    assert!(output_root.join("good.flac").is_file());
    assert!(!output_root.join("bad.flac").exists());
    let failed = report
        .outcomes
        .iter()
        .find(|outcome| outcome.result == JobResult::Failed)
        .expect("a failed outcome");
    assert!(failed.error.is_some(), "the failure reason is recorded");
    let history = store.history().expect("read the history");
    let bad_row = history
        .iter()
        .find(|row| row.result == HistoryResult::Failed)
        .expect("a failed row");
    assert_eq!(bad_row.input_sha256.as_deref(), Some(bad_hash.as_str()));
    assert_eq!(
        bad_row.restore_ran,
        Some(false),
        "the decode failed before any restore attempt"
    );
    assert_eq!(bad_row.device, None);
}

#[test]
fn pipeline_missing_input_writes_a_failed_row_without_a_hash() {
    let dir = TempDir::new("melomae-pipeline-missing");
    let input_root = dir.join("in");
    fs::create_dir_all(&input_root).expect("create the input folder");

    let db = TempDb::new("missing");
    let store = db.open();
    let opener = FakeOpener::new();
    let (report, _) = run(
        &store,
        &config(dir.join("out")),
        &[item(&input_root, input_root.join("gone.wav"))],
        &opener,
        &BatchHandle::new(),
    );

    assert_eq!(report.count(JobResult::Failed), 1, "{report:?}");
    let history = store.history().expect("read the history");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].result, HistoryResult::Failed);
    assert_eq!(history[0].input_sha256, None);
}

#[test]
fn pipeline_duplicate_outputs_first_in_path_order_wins() {
    let dir = TempDir::new("melomae-pipeline-duplicate");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    // Both inputs plan to out/song.flac. Path order puts a.flac first.
    let flac_input = input_root.join("song.flac");
    write_tone_flac(&flac_input);
    let wav_input = input_root.join("song.wav");
    write_tone_wav(&wav_input);

    let db = TempDb::new("duplicate");
    let store = db.open();
    let opener = FakeOpener::new();
    let (report, _) = run(
        &store,
        &config(output_root.clone()),
        &[
            item(&input_root, wav_input),
            item(&input_root, flac_input.clone()),
        ],
        &opener,
        &BatchHandle::new(),
    );

    assert_eq!(report.count(JobResult::Restored), 1, "{report:?}");
    assert_eq!(report.count(JobResult::Skipped), 1, "{report:?}");
    let skipped = report
        .outcomes
        .iter()
        .find(|outcome| outcome.result == JobResult::Skipped)
        .expect("a skipped outcome");
    let reason = skipped.skip_reason.clone().expect("a skip reason");
    assert!(
        reason.contains(&flac_input.display().to_string()),
        "the reason must name the owning input: {reason}"
    );
    assert!(reason.contains("same output name as"), "{reason}");
    let history = store.history().expect("read the history");
    assert_eq!(history.len(), 2);
    assert!(history
        .iter()
        .any(|row| row.result == HistoryResult::Restored));
    assert!(history
        .iter()
        .any(|row| row.result == HistoryResult::Skipped));
}

#[test]
fn pipeline_duplicate_takes_place_when_the_first_input_fails() {
    let dir = TempDir::new("melomae-pipeline-duplicate-fail");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    fs::create_dir_all(&input_root).expect("create the input folder");
    fs::write(input_root.join("song.flac"), b"garbage bytes").expect("write the bad flac");
    write_tone_wav(&input_root.join("song.wav"));

    let db = TempDb::new("duplicate-fail");
    let store = db.open();
    let opener = FakeOpener::new();
    let (report, _) = run(
        &store,
        &config(output_root.clone()),
        &[
            item(&input_root, input_root.join("song.wav")),
            item(&input_root, input_root.join("song.flac")),
        ],
        &opener,
        &BatchHandle::new(),
    );

    assert_eq!(report.count(JobResult::Failed), 1, "{report:?}");
    assert_eq!(report.count(JobResult::Restored), 1, "{report:?}");
    assert!(output_root.join("song.flac").is_file());
}

#[test]
fn pipeline_two_roots_with_the_same_relative_path_share_one_output() {
    let dir = TempDir::new("melomae-pipeline-two-roots");
    let output_root = dir.join("out");
    let root_one = dir.join("one");
    let root_two = dir.join("two");
    let first = root_one.join("a.wav");
    let second = root_two.join("a.wav");
    write_tone_wav(&first);
    write_tone_wav(&second);

    let db = TempDb::new("two-roots");
    let store = db.open();
    let opener = FakeOpener::new();
    let (report, _) = run(
        &store,
        &config(output_root.clone()),
        &[item(&root_two, second), item(&root_one, first)],
        &opener,
        &BatchHandle::new(),
    );

    assert_eq!(report.count(JobResult::Restored), 1, "{report:?}");
    assert_eq!(report.count(JobResult::Skipped), 1, "{report:?}");
    assert!(output_root.join("a.flac").is_file());
}

#[test]
fn pipeline_encode_failure_from_a_blocked_output_folder_fails_one_job() {
    let dir = TempDir::new("melomae-pipeline-blocked");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    write_tone_wav(&input_root.join("sub/a.wav"));
    write_tone_wav(&input_root.join("b.wav"));
    // A regular file where the output subfolder must go. The encode cannot create it.
    fs::create_dir_all(&output_root).expect("create the output folder");
    fs::write(output_root.join("sub"), b"block").expect("write the blocking file");

    let db = TempDb::new("blocked");
    let store = db.open();
    let opener = FakeOpener::new();
    let (report, _) = run(
        &store,
        &config(output_root.clone()),
        &[
            item(&input_root, input_root.join("sub/a.wav")),
            item(&input_root, input_root.join("b.wav")),
        ],
        &opener,
        &BatchHandle::new(),
    );

    assert_eq!(report.count(JobResult::Failed), 1, "{report:?}");
    assert_eq!(report.count(JobResult::Restored), 1, "{report:?}");
    assert!(output_root.join("b.flac").is_file());
    let failed = report
        .outcomes
        .iter()
        .find(|outcome| outcome.result == JobResult::Failed)
        .expect("a failed outcome");
    assert!(
        failed.error.as_deref().is_some_and(|text| !text.is_empty()),
        "the encode reason must be recorded"
    );
    assert_eq!(temporary_files(&output_root), Vec::<String>::new());
}

#[test]
fn pipeline_output_appearing_during_restore_is_not_replaced() {
    let dir = TempDir::new("melomae-pipeline-race");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let input = input_root.join("song.wav");
    write_tone_wav(&input);
    let output = output_root.join("song.flac");
    let raced = output.clone();
    let mut behavior = Behavior::ok();
    behavior.side_effect = Some(Arc::new(move || {
        fs::create_dir_all(raced.parent().expect("a parent")).expect("create the folder");
        fs::write(&raced, b"user file").expect("write the racing file");
    }));

    let db = TempDb::new("race");
    let store = db.open();
    let opener = FakeOpener::new();
    opener.script(Device::Cpu, vec![behavior]);
    let (report, _) = run(
        &store,
        &config(output_root.clone()),
        &[item(&input_root, input)],
        &opener,
        &BatchHandle::new(),
    );

    assert_eq!(report.count(JobResult::Skipped), 1, "{report:?}");
    assert_eq!(
        report.outcomes[0].device,
        Some(Device::Cpu),
        "a skip at the encode step keeps the device that ran"
    );
    assert_eq!(
        fs::read(&output).expect("read the output"),
        b"user file",
        "the racing file must survive byte for byte"
    );
    let history = store.history().expect("read the history");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].result, HistoryResult::Skipped);
    assert!(history[0].input_sha256.is_some());
}

#[test]
fn pipeline_gpu_start_failure_latches_to_cpu_for_the_batch() {
    let dir = TempDir::new("melomae-pipeline-gpu-latch");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    write_tone_wav(&input_root.join("a.wav"));
    write_tone_wav(&input_root.join("b.wav"));

    let db = TempDb::new("gpu-latch");
    let store = db.open();
    let opener = FakeOpener::new();
    opener.state.lock().expect("the fake state").gpu_open_error = Some(
        InferenceError::ProviderStart("no CUDA provider".to_string()),
    );
    let mut cfg = config(output_root.clone());
    cfg.device = Device::Gpu;
    let (report, _) = run(
        &store,
        &cfg,
        &[
            item(&input_root, input_root.join("a.wav")),
            item(&input_root, input_root.join("b.wav")),
        ],
        &opener,
        &BatchHandle::new(),
    );

    assert_eq!(report.count(JobResult::Restored), 2, "{report:?}");
    for outcome in &report.outcomes {
        assert_eq!(outcome.device, Some(Device::Cpu));
        assert!(
            outcome
                .fallback_reason
                .as_deref()
                .is_some_and(|text| text.contains("no CUDA provider")),
            "each outcome must say the GPU fell back: {outcome:?}"
        );
    }
    assert_eq!(
        opener.opens(Device::Gpu),
        1,
        "the failed GPU start must not repeat"
    );
    assert_eq!(opener.opens(Device::Cpu), 1, "the CPU backend stays loaded");
}

#[test]
fn pipeline_events_stamp_the_opened_device() {
    let dir = TempDir::new("melomae-pipeline-event-device");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    write_tone_wav(&input_root.join("a.wav"));
    write_tone_wav(&input_root.join("b.wav"));

    let db = TempDb::new("event-device");
    let store = db.open();
    let opener = FakeOpener::new();
    let mut cfg = config(output_root.clone());
    cfg.device = Device::Gpu;
    let (report, events) = run(
        &store,
        &cfg,
        &[item(&input_root, input_root.join("a.wav"))],
        &opener,
        &BatchHandle::new(),
    );
    assert_eq!(report.count(JobResult::Restored), 1, "{report:?}");
    let decoding = events
        .iter()
        .find(|event| event.stage == Stage::Decoding)
        .expect("a decoding event");
    assert_eq!(decoding.device, None, "no backend is open at decode");
    let restoring = events
        .iter()
        .filter(|event| event.stage == Stage::Restoring && event.progress.is_some())
        .collect::<Vec<_>>();
    assert!(!restoring.is_empty(), "the GPU run reports progress");
    assert!(
        restoring
            .iter()
            .all(|event| event.device == Some(Device::Gpu)),
        "progress stamps the opened GPU device: {restoring:?}"
    );
    let encoding = events
        .iter()
        .find(|event| event.stage == Stage::Encoding)
        .expect("an encoding event");
    assert_eq!(encoding.device, Some(Device::Gpu));

    // A failed GPU start falls back. Its event stamps no device. The
    // CPU progress after it stamps the CPU device that opened.
    let opener = FakeOpener::new();
    opener.state.lock().expect("the fake state").gpu_open_error = Some(
        InferenceError::ProviderStart("no CUDA provider".to_string()),
    );
    let (report, events) = run(
        &store,
        &cfg,
        &[item(&input_root, input_root.join("b.wav"))],
        &opener,
        &BatchHandle::new(),
    );
    assert_eq!(report.count(JobResult::Restored), 1, "{report:?}");
    let fallback = events
        .iter()
        .find(|event| {
            event
                .message
                .as_deref()
                .is_some_and(|text| text.contains("Falling back to the CPU"))
        })
        .expect("a fallback event");
    assert_eq!(fallback.device, None);
    let restoring = events
        .iter()
        .filter(|event| event.stage == Stage::Restoring && event.progress.is_some())
        .collect::<Vec<_>>();
    assert!(
        restoring
            .iter()
            .all(|event| event.device == Some(Device::Cpu)),
        "progress after the fallback stamps the opened CPU device: {restoring:?}"
    );
}

#[test]
fn pipeline_gpu_run_failure_falls_back_and_next_file_retries_gpu() {
    let dir = TempDir::new("melomae-pipeline-gpu-retry");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    write_tone_wav(&input_root.join("a.wav"));
    write_tone_wav(&input_root.join("b.wav"));

    let db = TempDb::new("gpu-retry");
    let store = db.open();
    let opener = FakeOpener::new();
    opener.script(
        Device::Gpu,
        vec![
            Behavior::fail(InferenceError::OutOfMemory("VRAM full".to_string())),
            Behavior::ok(),
        ],
    );
    let mut cfg = config(output_root.clone());
    cfg.device = Device::Gpu;
    let (report, _) = run(
        &store,
        &cfg,
        &[
            item(&input_root, input_root.join("a.wav")),
            item(&input_root, input_root.join("b.wav")),
        ],
        &opener,
        &BatchHandle::new(),
    );

    assert_eq!(report.count(JobResult::Restored), 2, "{report:?}");
    let by_file = |name: &str| {
        report
            .outcomes
            .iter()
            .find(|outcome| outcome.input_path.ends_with(name))
            .expect("an outcome per file")
    };
    assert_eq!(by_file("a.wav").device, Some(Device::Cpu));
    assert!(by_file("a.wav").fallback_reason.is_some());
    assert_eq!(by_file("b.wav").device, Some(Device::Gpu));
    assert_eq!(by_file("b.wav").fallback_reason, None);
    assert_eq!(
        opener.opens(Device::Gpu),
        2,
        "the GPU reopens after a run failure"
    );
    assert_eq!(opener.opens(Device::Cpu), 1, "the CPU backend stays loaded");
}

#[test]
fn pipeline_loads_each_device_backend_once_per_batch() {
    let dir = TempDir::new("melomae-pipeline-load-once");
    let input_root = dir.join("in");
    write_tone_wav(&input_root.join("a.wav"));
    write_tone_wav(&input_root.join("b.wav"));

    let db = TempDb::new("load-once");
    let store = db.open();
    let opener = FakeOpener::new();
    let (report, _) = run(
        &store,
        &config(dir.join("out")),
        &[
            item(&input_root, input_root.join("a.wav")),
            item(&input_root, input_root.join("b.wav")),
        ],
        &opener,
        &BatchHandle::new(),
    );

    assert_eq!(report.count(JobResult::Restored), 2, "{report:?}");
    assert_eq!(opener.opens(Device::Cpu), 1);
}

#[test]
fn pipeline_eta_resets_after_a_fallback() {
    let dir = TempDir::new("melomae-pipeline-eta");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    write_tone_wav(&input_root.join("a.wav"));

    let db = TempDb::new("eta");
    let store = db.open();
    let opener = FakeOpener::new();
    opener.script(
        Device::Gpu,
        vec![Behavior {
            progress: vec![RestoreProgress {
                chunk: 0,
                chunks: 2,
                channel: 0,
            }],
            error: Some(InferenceError::OutOfMemory("VRAM full".to_string())),
            side_effect: None,
        }],
    );
    opener.script(
        Device::Cpu,
        vec![Behavior {
            progress: vec![
                RestoreProgress {
                    chunk: 0,
                    chunks: 2,
                    channel: 0,
                },
                RestoreProgress {
                    chunk: 1,
                    chunks: 2,
                    channel: 0,
                },
            ],
            error: None,
            side_effect: None,
        }],
    );
    let mut cfg = config(output_root);
    cfg.device = Device::Gpu;
    let (report, events) = run(
        &store,
        &cfg,
        &[item(&input_root, input_root.join("a.wav"))],
        &opener,
        &BatchHandle::new(),
    );

    assert_eq!(report.count(JobResult::Restored), 1, "{report:?}");
    let etas: Vec<Option<std::time::Duration>> = events
        .iter()
        .filter(|event| event.stage == Stage::Restoring && event.progress.is_some())
        .map(|event| event.eta)
        .collect();
    assert_eq!(etas.len(), 3, "one GPU and two CPU progress events");
    assert_eq!(etas[0], None, "no ETA before the first measurement");
    assert_eq!(etas[1], None, "the fallback resets the ETA clock");
    assert!(etas[2].is_some(), "a measured ETA exists after a chunk");
}

#[test]
fn pipeline_eta_resets_after_the_gpu_completes_a_chunk_then_fails() {
    let dir = TempDir::new("melomae-pipeline-eta-gpu-chunk");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    write_tone_wav(&input_root.join("a.wav"));

    let db = TempDb::new("eta-gpu-chunk");
    let store = db.open();
    let opener = FakeOpener::new();
    // The GPU completes its second chunk report, so the ETA is measured,
    // and only then fails.
    opener.script(
        Device::Gpu,
        vec![Behavior {
            progress: vec![RestoreProgress {
                chunk: 1,
                chunks: 2,
                channel: 0,
            }],
            error: Some(InferenceError::OutOfMemory("VRAM full".to_string())),
            side_effect: None,
        }],
    );
    opener.script(
        Device::Cpu,
        vec![Behavior {
            progress: vec![
                RestoreProgress {
                    chunk: 0,
                    chunks: 2,
                    channel: 0,
                },
                RestoreProgress {
                    chunk: 1,
                    chunks: 2,
                    channel: 0,
                },
            ],
            error: None,
            side_effect: None,
        }],
    );
    let mut cfg = config(output_root);
    cfg.device = Device::Gpu;
    let (report, events) = run(
        &store,
        &cfg,
        &[item(&input_root, input_root.join("a.wav"))],
        &opener,
        &BatchHandle::new(),
    );

    assert_eq!(report.count(JobResult::Restored), 1, "{report:?}");
    let etas: Vec<Option<std::time::Duration>> = events
        .iter()
        .filter(|event| event.stage == Stage::Restoring && event.progress.is_some())
        .map(|event| event.eta)
        .collect();
    assert_eq!(etas.len(), 3, "one GPU and two CPU progress events");
    assert!(
        etas[0].is_some(),
        "the GPU measured an ETA after a completed chunk"
    );
    assert_eq!(
        etas[1], None,
        "the fallback resets the ETA clock even after a measured GPU ETA"
    );
    assert!(etas[2].is_some(), "a measured ETA exists after a CPU chunk");
}

/// Write a FLAC at `path` with one stamped provenance value.
fn write_stamped_flac(path: &Path, value: &str) {
    let left = sine(44_100, 440.0, 0.4, 44_100);
    let right = sine(44_100, 660.0, 0.4, 44_100);
    let audio = AudioBuffer::new(44_100, vec![left, right]);
    let mut tags = melomae_core::tag_copy::TagSet::default();
    stamp(&mut tags, value, OutputFormat::Flac);
    let (result, _) = encode(&audio, path, OutputFormat::Flac, Some(&tags), None)
        .expect("encode the stamped fixture");
    assert!(matches!(
        result,
        melomae_core::encode::EncodeResult::Complete(_)
    ));
}

/// A provenance value for a restore on the CPU at `date`, or restore off.
fn stamped_value(restore: bool, date: SystemTime) -> String {
    Provenance {
        restore: restore.then_some(ProvRestore {
            device: Device::Cpu,
            settings: RestoreSettings {
                chunk_seconds: Some(6.0),
                overlap_seconds: 1.0,
                chunk_pad_seconds: 1.0,
            },
        }),
        date,
    }
    .value()
}

#[test]
fn pipeline_recovers_a_crashed_job_and_removes_only_its_temporary_files() {
    let dir = TempDir::new("melomae-pipeline-recover");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let input = input_root.join("song.wav");
    write_tone_wav(&input);
    let output = output_root.join("song.flac");
    fs::create_dir_all(&output_root).expect("create the output folder");

    let db = TempDb::new("recover");
    let store = db.open();
    let job_id = store
        .insert_job(&input.to_string_lossy(), true)
        .expect("insert the crashed job");
    store
        .set_job_output_path(job_id, &output.to_string_lossy())
        .expect("record the output path");
    store
        .transition_job(job_id, JobState::Restoring)
        .expect("move to restoring");
    store
        .transition_job(job_id, JobState::Encoding)
        .expect("move to encoding");
    // The dead run temp recorded in the job row, plus files that must stay.
    let recorded_temp = output_root.join(".song.flac.melomae-999-1.tmp");
    store
        .set_job_provenance_temp(
            job_id,
            "recorded value",
            &recorded_temp.to_string_lossy(),
            "recorded-hash",
        )
        .expect("record provenance and temp path");
    fs::write(&recorded_temp, b"x").expect("write temp");
    fs::write(output_root.join("keep.tmp"), b"x").expect("write unrelated");
    fs::write(output_root.join(".other.flac.melomae-999-1.tmp"), b"x").expect("write other");

    let recovery = recover_and_clean(&store).expect("recover");
    assert_eq!(recovery.requeued, 1, "{recovery:?}");
    assert_eq!(recovery.repaired, 0, "{recovery:?}");
    assert_eq!(recovery.removed_temporaries, vec![recorded_temp.clone()]);
    assert!(!recorded_temp.exists());
    assert!(
        output_root.join("keep.tmp").exists(),
        "unrelated files stay"
    );
    assert!(
        output_root.join(".other.flac.melomae-999-1.tmp").exists(),
        "a temp of another target stays"
    );
    assert_eq!(
        store.job(job_id).expect("read the job").state,
        JobState::Queued
    );

    let opener = FakeOpener::new();
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&events);
    let report = run_pending_jobs(
        &store,
        &config(output_root.clone()),
        &opener,
        &BatchHandle::new(),
        &mut move |event| sink.lock().expect("the event list").push(event),
    )
    .expect("run the pending jobs");
    assert_eq!(report.count(JobResult::Restored), 1, "{report:?}");
    assert_eq!(
        report.outcomes[0].job_id, job_id,
        "the same job row resumes"
    );
    assert!(output.is_file());
    assert_eq!(
        store.job(job_id).expect("read the job").state,
        JobState::Done
    );
}

#[test]
fn pipeline_recovery_repairs_a_finished_output_after_a_crash() {
    let dir = TempDir::new("melomae-pipeline-repair");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let input = input_root.join("song.wav");
    write_tone_wav(&input);
    let output = output_root.join("song.flac");
    let expected_hash = hash_file(&input).expect("hash the input");

    // The job row comes first, as in a live batch. It carries the verdict
    // from its insert, the settings from the chunk choice, and the exact
    // provenance value and temp path recorded before the encode.
    let db = TempDb::new("repair");
    let store = db.open();
    let job_id = store
        .insert_jobs(&[(
            input.to_string_lossy().into_owned(),
            true,
            Some(output.to_string_lossy().into_owned()),
            Some(Verdict::Restore),
        )])
        .expect("insert the crashed job")[0];
    store
        .transition_job(job_id, JobState::Restoring)
        .expect("move to restoring");
    store
        .transition_job(job_id, JobState::Encoding)
        .expect("move to encoding");
    store
        .set_job_settings(job_id, Some("chunk 6s: reserve 1 bytes, predicted inference peak 2 bytes for the 6 s chunk, total 3 bytes, fixed by --chunk-seconds (6s)"))
        .expect("record the settings");
    let value = stamped_value(true, SystemTime::now());
    let temp_path = output_root.join(".song.flac.melomae-999-1.tmp");
    store
        .set_job_provenance_temp(job_id, &value, &temp_path.to_string_lossy(), &expected_hash)
        .expect("record provenance and temp path");
    write_stamped_flac(&output, &value);
    // The input changes after the encode. The repaired row must carry the
    // hash recorded before the encode, not a fresh hash of the new bytes.
    fs::write(&input, b"changed after the crash").expect("change the input");

    let recovery = recover_and_clean(&store).expect("recover");
    assert_eq!(recovery.repaired, 1, "{recovery:?}");
    assert_eq!(recovery.requeued, 0, "{recovery:?}");
    assert_eq!(
        store.job(job_id).expect("read the job").state,
        JobState::Done
    );

    let history = store.history().expect("read the history");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].result, HistoryResult::Restored);
    assert_eq!(history[0].verdict, Some(Verdict::Restore));
    assert!(
        history[0].settings.is_some(),
        "the repaired row carries the settings from the job row"
    );
    assert_eq!(history[0].provenance.as_deref(), Some(value.as_str()));
    assert_eq!(
        history[0].input_sha256.as_deref(),
        Some(expected_hash.as_str())
    );
    assert_eq!(history[0].restore_ran, Some(true), "the job ran a restore");
    assert_eq!(
        history[0].device,
        Some(HistoryDevice::Cpu),
        "the settings line names the CPU"
    );
}

#[test]
fn pipeline_recovery_treats_a_foreign_output_as_a_skip() {
    let dir = TempDir::new("melomae-pipeline-foreign");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let input = input_root.join("song.wav");
    write_tone_wav(&input);
    let output = output_root.join("song.flac");
    // The output stamp says restore was off. The job row recorded a restore
    // value. The exact values differ, so the file cannot be its own.
    let value = stamped_value(false, SystemTime::now());
    write_stamped_flac(&output, &value);
    let recorded = stamped_value(true, SystemTime::now());
    let foreign_bytes = fs::read(&output).expect("read the foreign output");

    let db = TempDb::new("foreign");
    let store = db.open();
    let job_id = store
        .insert_job(&input.to_string_lossy(), true)
        .expect("insert the crashed job");
    store
        .set_job_output_path(job_id, &output.to_string_lossy())
        .expect("record the output path");
    store
        .transition_job(job_id, JobState::Restoring)
        .expect("restoring");
    store
        .transition_job(job_id, JobState::Encoding)
        .expect("encoding");
    let temp_path = output_root.join(".song.flac.melomae-999-1.tmp");
    store
        .set_job_provenance_temp(
            job_id,
            &recorded,
            &temp_path.to_string_lossy(),
            "recorded-hash",
        )
        .expect("record provenance and temp path");

    let recovery = recover_and_clean(&store).expect("recover");
    assert_eq!(recovery.repaired, 0, "{recovery:?}");
    assert_eq!(recovery.requeued, 1, "{recovery:?}");
    assert_eq!(
        fs::read(&output).expect("read the output again"),
        foreign_bytes,
        "the foreign file stays untouched"
    );

    let opener = FakeOpener::new();
    let report = run_pending_jobs(
        &store,
        &config(output_root.clone()),
        &opener,
        &BatchHandle::new(),
        &mut |_| {},
    )
    .expect("run the pending jobs");
    assert_eq!(report.count(JobResult::Skipped), 1, "{report:?}");
    assert_eq!(
        report.outcomes[0].skip_reason.as_deref(),
        Some("exists already")
    );
    assert_eq!(
        fs::read(&output).expect("read the output last"),
        foreign_bytes
    );
}

/// A crashed encoding job whose output and recorded values are in place.
fn crashed_job(
    store: &Store,
    input: &Path,
    output: &Path,
    temp_path: &Path,
    value: &str,
    hash: &str,
) -> JobId {
    let job_id = store
        .insert_jobs(&[(
            input.to_string_lossy().into_owned(),
            true,
            Some(output.to_string_lossy().into_owned()),
            Some(Verdict::Restore),
        )])
        .expect("insert the crashed job")[0];
    store
        .transition_job(job_id, JobState::Restoring)
        .expect("restoring");
    store
        .transition_job(job_id, JobState::Encoding)
        .expect("encoding");
    store
        .set_job_provenance_temp(job_id, value, &temp_path.to_string_lossy(), hash)
        .expect("record provenance, temp path, and hash");
    job_id
}

#[test]
fn pipeline_recovery_removes_the_temporary_of_a_repaired_job() {
    let dir = TempDir::new("melomae-pipeline-repair-temp");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let input = input_root.join("song.wav");
    write_tone_wav(&input);
    let output = output_root.join("song.flac");
    fs::create_dir_all(&output_root).expect("create the output folder");
    let value = stamped_value(true, SystemTime::now());
    let temp_path = output_root.join(".song.flac.melomae-999-1.tmp");
    write_stamped_flac(&output, &value);
    fs::write(&temp_path, b"the hard link window leftover").expect("write the temporary file");

    let db = TempDb::new("repair-temp");
    let store = db.open();
    let job_id = crashed_job(&store, &input, &output, &temp_path, &value, "recorded-hash");

    let recovery = recover_and_clean(&store).expect("recover");
    assert_eq!(recovery.repaired, 1, "{recovery:?}");
    assert_eq!(
        store.job(job_id).expect("read the job").state,
        JobState::Done
    );
    assert!(
        !temp_path.exists(),
        "the repaired job loses its temporary name"
    );
    assert_eq!(recovery.removed_temporaries, vec![temp_path]);
    assert!(recovery.left_temporaries.is_empty(), "{recovery:?}");
}

#[test]
fn pipeline_recovery_leaves_a_recorded_path_outside_the_output_folder() {
    let dir = TempDir::new("melomae-pipeline-repair-outside");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let elsewhere = dir.join("elsewhere");
    let input = input_root.join("song.wav");
    write_tone_wav(&input);
    let output = output_root.join("song.flac");
    fs::create_dir_all(&output_root).expect("create the output folder");
    fs::create_dir_all(&elsewhere).expect("create the other folder");
    let value = stamped_value(true, SystemTime::now());
    let outside = elsewhere.join(".song.flac.melomae-999-1.tmp");
    write_stamped_flac(&output, &value);
    fs::write(&outside, b"not a temporary of this job").expect("write the outside file");

    let db = TempDb::new("repair-outside");
    let store = db.open();
    crashed_job(&store, &input, &output, &outside, &value, "recorded-hash");

    let recovery = recover_and_clean(&store).expect("recover");
    assert_eq!(recovery.repaired, 1, "{recovery:?}");
    assert!(outside.is_file(), "a path outside the output folder stays");
    assert_eq!(recovery.left_temporaries, vec![outside]);
    assert!(recovery.removed_temporaries.is_empty(), "{recovery:?}");
}

#[test]
fn pipeline_recovery_repairs_at_most_one_job_per_output() {
    let dir = TempDir::new("melomae-pipeline-repair-twice");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let input = input_root.join("song.wav");
    write_tone_wav(&input);
    let output = output_root.join("song.flac");
    fs::create_dir_all(output_root.join("sub")).expect("create the output folder");
    let value = stamped_value(true, SystemTime::now());
    write_stamped_flac(&output, &value);
    let alias = output_root.join("sub").join("..").join("song.flac");
    let temp_path = output_root.join(".song.flac.melomae-999-1.tmp");

    let db = TempDb::new("repair-twice");
    let store = db.open();
    let first = crashed_job(&store, &input, &output, &temp_path, &value, "recorded-hash");
    let second = crashed_job(&store, &input, &alias, &temp_path, &value, "recorded-hash");

    let recovery = recover_and_clean(&store).expect("recover");
    assert_eq!(recovery.repaired, 1, "{recovery:?}");
    assert_eq!(recovery.requeued, 1, "{recovery:?}");
    assert_eq!(store.history().expect("read the history").len(), 1);
    let states: Vec<JobState> = [first, second]
        .iter()
        .map(|id| store.job(*id).expect("read the job").state)
        .collect();
    assert!(
        states.contains(&JobState::Done) && states.contains(&JobState::Queued),
        "{states:?}"
    );
}

#[test]
fn pipeline_recovery_stops_at_a_refused_repair() {
    let dir = TempDir::new("melomae-pipeline-repair-refused");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let input = input_root.join("song.wav");
    write_tone_wav(&input);
    let output = output_root.join("song.flac");
    fs::create_dir_all(&output_root).expect("create the output folder");
    let value = stamped_value(true, SystemTime::now());
    let temp_path = output_root.join(".song.flac.melomae-999-1.tmp");
    write_stamped_flac(&output, &value);
    fs::write(&temp_path, b"leftover").expect("write the temporary file");

    let db = TempDb::new("repair-refused");
    let store = db.open();
    let job_id = crashed_job(&store, &input, &output, &temp_path, &value, "recorded-hash");
    install_trigger(
        &db,
        "CREATE TRIGGER probe_repair BEFORE INSERT ON history BEGIN
             SELECT RAISE(ABORT, 'probe repair refused');
         END;",
    );

    let error = recover_and_clean(&store).expect_err("a refused repair stops recovery");
    assert!(matches!(error, PipelineError::Store(_)), "{error:?}");
    let job = store.job(job_id).expect("read the job");
    assert_eq!(job.state, JobState::Encoding, "the job stays where it was");
    assert_eq!(job.provenance.as_deref(), Some(value.as_str()));
    assert!(
        !temp_path.exists(),
        "the sweep before the refused finish took the temporary. The output stays for the retry"
    );
    assert!(store.history().expect("read the history").is_empty());
}

/// A job repaired before a later refusal still loses its temporary
/// in the same recovery. The refused job keeps its own temporary.
#[test]
fn pipeline_recovery_sweeps_a_repaired_temp_before_a_later_refusal() {
    let dir = TempDir::new("melomae-pipeline-repair-refused-second");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let first_input = input_root.join("a-song.wav");
    let second_input = input_root.join("b-song.wav");
    write_tone_wav(&first_input);
    write_tone_wav(&second_input);
    let first_output = output_root.join("a-song.flac");
    let second_output = output_root.join("b-song.flac");
    fs::create_dir_all(&output_root).expect("create the output folder");
    let value = stamped_value(true, SystemTime::now());
    let first_temp = output_root.join(".a-song.flac.melomae-999-1.tmp");
    let second_temp = output_root.join(".b-song.flac.melomae-999-2.tmp");
    write_stamped_flac(&first_output, &value);
    write_stamped_flac(&second_output, &value);
    fs::write(&first_temp, b"leftover one").expect("write the first temporary");
    fs::write(&second_temp, b"leftover two").expect("write the second temporary");

    let db = TempDb::new("repair-refused-second");
    let store = db.open();
    let first = crashed_job(
        &store,
        &first_input,
        &first_output,
        &first_temp,
        &value,
        "hash-one",
    );
    let second = crashed_job(
        &store,
        &second_input,
        &second_output,
        &second_temp,
        &value,
        "hash-two",
    );
    install_trigger(
        &db,
        &format!(
            "CREATE TRIGGER probe_second BEFORE INSERT ON history
             WHEN NEW.input_path = '{}'
             BEGIN SELECT RAISE(ABORT, 'probe second refused'); END;",
            second_input.to_string_lossy()
        ),
    );

    let error = recover_and_clean(&store).expect_err("the second repair is refused");
    assert!(matches!(error, PipelineError::Store(_)), "{error:?}");
    assert_eq!(
        store.job(first).expect("read the first job").state,
        JobState::Done,
        "the first repair stands"
    );
    assert!(
        !first_temp.exists(),
        "the repaired job loses its temporary at once"
    );
    assert_eq!(
        store.job(second).expect("read the second job").state,
        JobState::Encoding,
        "the refused job stays encoding"
    );
    assert!(
        !second_temp.exists(),
        "the sweep before the refused finish took the second temporary. Its output stays"
    );
    assert_eq!(store.history().expect("read the history").len(), 1);
}

/// A recorded temporary of a job that is not
/// active (Done or Queued) is swept at the next start.
#[test]
fn pipeline_recovery_sweeps_stale_temporaries_of_finished_and_queued_jobs() {
    let dir = TempDir::new("melomae-pipeline-stale-temp");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let input = input_root.join("song.wav");
    write_tone_wav(&input);
    let done_output = output_root.join("done.flac");
    let queued_output = output_root.join("queued.flac");
    fs::create_dir_all(&output_root).expect("create the output folder");
    let done_temp = output_root.join(".done.flac.melomae-999-1.tmp");
    let queued_temp = output_root.join(".queued.flac.melomae-999-2.tmp");
    fs::write(&done_temp, b"stale done").expect("write the done temporary");
    fs::write(&queued_temp, b"stale queued").expect("write the queued temporary");

    let db = TempDb::new("stale-temp");
    let store = db.open();
    let done_id = store
        .insert_jobs(&[(
            input.to_string_lossy().into_owned(),
            true,
            Some(done_output.to_string_lossy().into_owned()),
            Some(Verdict::Restore),
        )])
        .expect("insert the done job")[0];
    store
        .set_job_provenance_temp(done_id, "value", &done_temp.to_string_lossy(), "hash")
        .expect("record the done job");
    store
        .transition_job(done_id, JobState::Restoring)
        .expect("restoring");
    store
        .transition_job(done_id, JobState::Encoding)
        .expect("encoding");
    store
        .transition_job(done_id, JobState::Tagging)
        .expect("tagging");
    store.transition_job(done_id, JobState::Done).expect("done");
    let queued_id = store
        .insert_jobs(&[(
            input.to_string_lossy().into_owned(),
            true,
            Some(queued_output.to_string_lossy().into_owned()),
            Some(Verdict::Restore),
        )])
        .expect("insert the queued job")[0];
    store
        .set_job_provenance_temp(queued_id, "value", &queued_temp.to_string_lossy(), "hash")
        .expect("record the queued job");

    let recovery = recover_and_clean(&store).expect("recover");
    assert_eq!(recovery.repaired, 0, "{recovery:?}");
    assert!(
        !done_temp.exists(),
        "the finished job loses its stale temporary"
    );
    assert!(
        !queued_temp.exists(),
        "the queued job loses its stale temporary"
    );
    assert_eq!(recovery.removed_temporaries.len(), 2, "{recovery:?}");
    assert_eq!(
        store.job(done_id).expect("read the done job").state,
        JobState::Done
    );
    assert_eq!(
        store.job(queued_id).expect("read the queued job").state,
        JobState::Queued
    );
}

/// Every terminal ending clears the recorded temp path, and
/// recovery then touches no path of a finished row. A temporary that
/// cannot be removed stays recorded, so the next start still knows it.
#[test]
fn pipeline_terminal_endings_clear_the_recorded_temp_path() {
    let dir = TempDir::new("melomae-pipeline-temp-clear");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let restored_input = input_root.join("restored.wav");
    let cancelled_input = input_root.join("cancelled.wav");
    let skipped_input = input_root.join("skipped.wav");
    let failed_input = input_root.join("failed.wav");
    write_tone_wav(&restored_input);
    write_tone_wav(&cancelled_input);
    write_tone_wav(&skipped_input);
    // A NaN sample passes decode and the fake restore, then fails the
    // encoder input check. The temp path is already recorded by then, and
    // no temp file was created, so the failed ending clears the column.
    write_wav_f32(&failed_input, 48_000, &[vec![0.0, f32::NAN, 0.0, 0.0]]);
    let restored_output = output_root.join("restored.flac");
    let skipped_output = output_root.join("skipped.flac");
    fs::create_dir_all(&output_root).expect("create the output folder");
    fs::write(&skipped_output, b"foreign bytes").expect("plant the foreign output");

    let db = TempDb::new("temp-clear");
    let store = db.open();
    let opener = FakeOpener::new();
    let handle = BatchHandle::new();
    let items = [
        item(&input_root, restored_input.clone()),
        item(&input_root, cancelled_input.clone()),
        item(&input_root, skipped_input.clone()),
        item(&input_root, failed_input.clone()),
    ];
    let planned = melomae_core::pipeline::plan_batch(
        &items,
        &output_root,
        melomae_core::encode::OutputFormat::Flac,
    )
    .expect("plan the batch");
    let jobs = store.jobs().expect("read the empty store");
    assert!(jobs.is_empty());
    let rows: Vec<(String, bool, Option<String>, Option<Verdict>)> = items
        .iter()
        .zip(planned.iter())
        .map(|(item, output)| {
            (
                item.input_path.to_string_lossy().into_owned(),
                item.restore_enabled,
                Some(output.to_string_lossy().into_owned()),
                item.verdict,
            )
        })
        .collect();
    let ids = store.insert_jobs(&rows).expect("insert the jobs");
    let cancelled_id = ids[1];
    let cancelling = handle.clone();
    let report = run_pending_jobs(
        &store,
        &config(output_root.clone()),
        &opener,
        &handle,
        &mut move |event| {
            if event.stage == Stage::Encoding && event.job_id == cancelled_id {
                cancelling.cancel_job(event.job_id);
            }
        },
    )
    .expect("run the batch");

    assert_eq!(report.count(JobResult::Restored), 1, "{report:?}");
    assert_eq!(report.count(JobResult::Cancelled), 1, "{report:?}");
    assert_eq!(report.count(JobResult::Skipped), 1, "{report:?}");
    assert_eq!(report.count(JobResult::Failed), 1, "{report:?}");
    for job in store.jobs().expect("read the jobs") {
        assert_eq!(
            job.temp_path, None,
            "job {} ({:?}) keeps no temp path after its ending",
            job.id, job.state
        );
    }

    // Recovery touches no path of a finished row: a file planted at the
    // former temporary path of the restored job stays and is not reported.
    let former_temp = melomae_core::encode::temporary_path_for(&restored_output);
    fs::write(&former_temp, b"planted after the finish").expect("plant at the former temp path");
    let recovery = recover_and_clean(&store).expect("recover");
    assert!(former_temp.is_file(), "the planted file stays");
    assert!(
        !recovery.removed_temporaries.contains(&former_temp)
            && !recovery.left_temporaries.contains(&former_temp),
        "{recovery:?}"
    );
}

/// When the recorded temporary cannot be removed
/// (a directory sits there), the finished row keeps the path so the next
/// start still knows and reports it. The directory lands at the recorded
/// path from the Tagging event, after the publish freed the name.
#[test]
fn pipeline_a_failed_temp_removal_keeps_the_path_recorded() {
    let dir = TempDir::new("melomae-pipeline-temp-kept");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let input = input_root.join("song.wav");
    write_tone_wav(&input);
    fs::create_dir_all(&output_root).expect("create the output folder");

    let db = TempDb::new("temp-kept");
    let store = db.open();
    let opener = FakeOpener::new();
    let mut planted: Option<PathBuf> = None;
    let report = run_batch(
        &store,
        &config(output_root.clone()),
        &[item(&input_root, input)],
        &opener,
        &BatchHandle::new(),
        &mut |event| {
            if event.stage == Stage::Tagging && planted.is_none() {
                let recorded = store
                    .job(event.job_id)
                    .expect("read the job at tagging")
                    .temp_path
                    .expect("the temp path is recorded before the encode");
                let path = PathBuf::from(recorded);
                fs::create_dir_all(&path).expect("plant a directory at the temp path");
                planted = Some(path);
            }
        },
    )
    .expect("run the batch");
    let temp_dir = planted.expect("the event planted the directory");

    assert_eq!(report.count(JobResult::Restored), 1, "{report:?}");
    let job = store.job(report.outcomes[0].job_id).expect("read the job");
    assert_eq!(
        job.temp_path.as_deref(),
        Some(temp_dir.to_string_lossy().as_ref()),
        "the unremovable temporary stays known"
    );
    let recovery = recover_and_clean(&store).expect("recover");
    assert!(temp_dir.is_dir(), "the directory stays");
    assert_eq!(recovery.left_temporaries, vec![temp_dir], "{recovery:?}");
}

/// A directory at the recorded temporary path
/// passes the form check, stays, and is reported left.
#[test]
fn pipeline_recovery_reports_a_directory_at_the_temporary_path_as_left() {
    let dir = TempDir::new("melomae-pipeline-temp-dir");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let input = input_root.join("song.wav");
    write_tone_wav(&input);
    let output = output_root.join("song.flac");
    fs::create_dir_all(&output_root).expect("create the output folder");
    let temp_dir = output_root.join(".song.flac.melomae-999-1.tmp");
    fs::create_dir_all(&temp_dir).expect("create the directory at the temp path");
    fs::write(temp_dir.join("keep.txt"), b"keep").expect("write inside the directory");

    let db = TempDb::new("temp-dir");
    let store = db.open();
    crashed_job(&store, &input, &output, &temp_dir, "value", "hash");

    let recovery = recover_and_clean(&store).expect("recover");
    assert!(
        temp_dir.join("keep.txt").is_file(),
        "the directory stays untouched"
    );
    assert_eq!(recovery.left_temporaries, vec![temp_dir], "{recovery:?}");
    assert!(recovery.removed_temporaries.is_empty(), "{recovery:?}");
}

/// A path with no exact Unicode text is refused in
/// the plan, because the store keeps paths as text and a lossy text can
/// name a different file.
#[cfg(windows)]
#[test]
fn pipeline_plan_refuses_a_non_unicode_input_or_output_path() {
    use std::os::windows::ffi::OsStringExt;

    let dir = TempDir::new("melomae-pipeline-unicode");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    fs::create_dir_all(&input_root).expect("create the input folder");
    fs::create_dir_all(&output_root).expect("create the output folder");

    let bad_input = input_root.join(std::ffi::OsString::from_wide(&[
        0xD800, 0x002E, 0x0077, 0x0061, 0x0076,
    ]));
    let error = plan_batch(
        &[PipelineItem {
            input_root: input_root.clone(),
            input_path: bad_input,
            verdict: Some(Verdict::Restore),
            restore_enabled: true,
        }],
        &output_root,
        OutputFormat::Flac,
    )
    .expect_err("a non-Unicode input path is refused");
    assert!(matches!(error, PipelineError::Plan(_)), "{error:?}");
    assert!(error.to_string().contains("Unicode"), "{error}");

    let bad_output_root = output_root.join(std::ffi::OsString::from_wide(&[0xD800, 0x006F]));
    let good_input = input_root.join("song.wav");
    let error = plan_batch(
        &[PipelineItem {
            input_root: input_root.clone(),
            input_path: good_input,
            verdict: Some(Verdict::Restore),
            restore_enabled: true,
        }],
        &bad_output_root,
        OutputFormat::Flac,
    )
    .expect_err("a non-Unicode output path is refused");
    assert!(matches!(error, PipelineError::Plan(_)), "{error:?}");
    assert!(error.to_string().contains("Unicode"), "{error}");

    // A bad input root with a plain file name plans a
    // valid output path, so only the input check can refuse it.
    let bad_root = dir
        .path()
        .join(std::ffi::OsString::from_wide(&[0xD800, 0x0062]));
    let error = plan_batch(
        &[PipelineItem {
            input_root: bad_root.clone(),
            input_path: bad_root.join("song.wav"),
            verdict: Some(Verdict::Restore),
            restore_enabled: true,
        }],
        &output_root,
        OutputFormat::Flac,
    )
    .expect_err("a non-Unicode input root is refused");
    assert!(matches!(error, PipelineError::Plan(_)), "{error:?}");
    assert!(error.to_string().contains("input path"), "{error}");
}

#[test]
fn pipeline_retry_runs_a_failed_job_as_a_new_job() {
    let dir = TempDir::new("melomae-pipeline-retry");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let input = input_root.join("bad.wav");
    write_tone_wav(&input);
    let mut bytes = fs::read(&input).expect("read the input");
    bytes.truncate(16);
    fs::write(&input, &bytes).expect("truncate the input");

    let db = TempDb::new("retry");
    let store = db.open();
    let opener = FakeOpener::new();
    let cfg = config(output_root.clone());
    let (report, _) = run(
        &store,
        &cfg,
        &[item(&input_root, input.clone())],
        &opener,
        &BatchHandle::new(),
    );
    assert_eq!(report.count(JobResult::Failed), 1, "{report:?}");
    let failed_id = report.outcomes[0].job_id;

    // The user fixes the file. The retry runs it as a new job row.
    write_tone_wav(&input);
    let outcome = retry_failed_job(
        &store,
        &cfg,
        failed_id,
        &opener,
        &BatchHandle::new(),
        &mut |_| {},
    )
    .expect("retry the failed job");
    assert_eq!(outcome.result, JobResult::Restored);
    assert_ne!(outcome.job_id, failed_id);
    assert_eq!(
        store.job(failed_id).expect("read the old job").state,
        JobState::Failed
    );
    assert_eq!(
        store.job(outcome.job_id).expect("read the new job").state,
        JobState::Done
    );
    assert!(output_root.join("bad.flac").is_file());

    let input_rows: Vec<HistoryResult> = store
        .history()
        .expect("read the history")
        .iter()
        .filter(|row| row.input_path == input.to_string_lossy())
        .map(|row| row.result)
        .collect();
    assert_eq!(
        input_rows,
        vec![HistoryResult::Failed, HistoryResult::Restored],
        "one row per ended run"
    );

    let error = retry_failed_job(
        &store,
        &cfg,
        outcome.job_id,
        &opener,
        &BatchHandle::new(),
        &mut |_| {},
    )
    .expect_err("a done job cannot be retried");
    assert!(
        matches!(error, PipelineError::JobNotRetryable { .. }),
        "{error:?}"
    );
}

#[test]
fn pipeline_mixed_batch_report_counts_match_the_history_rows() {
    let dir = TempDir::new("melomae-pipeline-mixed");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    write_tone_wav(&input_root.join("a.wav"));
    write_tone_wav(&input_root.join("b.wav"));
    write_tone_wav(&input_root.join("c.wav"));
    let mut truncated = fs::read(input_root.join("c.wav")).expect("read c");
    truncated.truncate(20);
    fs::write(input_root.join("c.wav"), truncated).expect("truncate c");
    write_tone_wav(&input_root.join("d.wav"));
    fs::create_dir_all(&output_root).expect("create the output folder");
    fs::write(output_root.join("b.flac"), b"taken").expect("write the taken output");

    let db = TempDb::new("mixed");
    let store = db.open();
    let opener = FakeOpener::new();
    let handle = BatchHandle::new();
    let cancelling = handle.clone();
    let mut decoding_seen = 0usize;
    let report = run_batch(
        &store,
        &config(output_root.clone()),
        &[
            item(&input_root, input_root.join("a.wav")),
            item(&input_root, input_root.join("b.wav")),
            item(&input_root, input_root.join("c.wav")),
            item(&input_root, input_root.join("d.wav")),
        ],
        &opener,
        &handle,
        &mut move |event| {
            // Jobs run in path order. The fourth decoding event is d.wav.
            if event.stage == Stage::Decoding {
                decoding_seen += 1;
                if decoding_seen == 4 {
                    cancelling.cancel_job(event.job_id);
                }
            }
        },
    )
    .expect("the batch must run");

    assert_eq!(report.count(JobResult::Restored), 1, "{report:?}");
    assert_eq!(report.count(JobResult::Skipped), 1, "{report:?}");
    assert_eq!(report.count(JobResult::Failed), 1, "{report:?}");
    assert_eq!(report.count(JobResult::Cancelled), 1, "{report:?}");

    let history = store.history().expect("read the history");
    let count = |result: HistoryResult| history.iter().filter(|row| row.result == result).count();
    assert_eq!(
        report.count(JobResult::Restored),
        count(HistoryResult::Restored)
    );
    assert_eq!(
        report.count(JobResult::Skipped),
        count(HistoryResult::Skipped)
    );
    assert_eq!(
        report.count(JobResult::Failed),
        count(HistoryResult::Failed)
    );
    assert!(
        history.iter().all(|row| !row.input_path.ends_with("d.wav")),
        "the cancelled job has no row"
    );
}

#[test]
fn pipeline_cancel_during_decode_stops_without_output_or_history() {
    let dir = TempDir::new("melomae-pipeline-cancel-decode");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let input = input_root.join("long.wav");
    fs::create_dir_all(&input_root).expect("create the input folder");
    // Two minutes at 48 kHz, so a broken cancel cannot pass unnoticed. The
    // cancel itself is set before the first packet, not from a timed thread.
    let frames = 48_000 * 120;
    write_wav_f32(
        &input,
        48_000,
        &[
            sine(48_000, 440.0, 0.4, frames),
            sine(48_000, 660.0, 0.4, frames),
        ],
    );

    let db = TempDb::new("cancel-decode");
    let store = db.open();
    let opener = FakeOpener::new();
    let handle = BatchHandle::new();
    let cancelling = handle.clone();
    let started = std::time::Instant::now();
    // Deterministic: the Decoding event fires before
    // the first packet read, so cancelling in the callback sets the flag
    // before any block runs. No block can complete, which the recorded
    // values prove below.
    let report = run_batch(
        &store,
        &config(output_root.clone()),
        &[item(&input_root, input)],
        &opener,
        &handle,
        &mut move |event| {
            if event.stage == Stage::Decoding {
                cancelling.cancel_job(event.job_id);
            }
        },
    )
    .expect("the batch must run");
    let elapsed = started.elapsed();
    eprintln!("DECODE_CANCEL elapsed={elapsed:?}");
    assert!(
        elapsed < std::time::Duration::from_secs(20),
        "safety net only: the batch ran {elapsed:?}"
    );

    assert_eq!(report.count(JobResult::Cancelled), 1, "{report:?}");
    assert!(!output_root.join("long.flac").exists());
    assert!(
        store.history().expect("read the history").is_empty(),
        "a decode cancelled job writes no history row"
    );
    let job = store.job(report.outcomes[0].job_id).expect("read the job");
    assert_eq!(job.state, JobState::Cancelled);
    assert_eq!(
        job.input_sha256, None,
        "no block completed, so no decode hash was recorded"
    );
    assert_eq!(job.provenance, None, "no encode was reached");
}

/// Installs an abort trigger on the test database.
fn install_trigger(db: &TempDb, sql: &str) {
    let connection = rusqlite::Connection::open(&db.path).expect("open the raw database");
    connection.execute_batch(sql).expect("install the trigger");
}

#[test]
fn pipeline_store_refusal_of_the_history_insert_stops_the_batch() {
    let dir = TempDir::new("melomae-pipeline-store-s1");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let first = input_root.join("a-song.wav");
    let second = input_root.join("b-song.wav");
    write_tone_wav(&first);
    write_tone_wav(&second);

    let db = TempDb::new("store-s1");
    let store = db.open();
    install_trigger(
        &db,
        "CREATE TRIGGER probe_history BEFORE INSERT ON history BEGIN
             SELECT RAISE(ABORT, 'probe history refused');
         END;",
    );
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&events);
    let report = run_batch(
        &store,
        &config(output_root.clone()),
        &[item(&input_root, first.clone()), item(&input_root, second)],
        &FakeOpener::new(),
        &BatchHandle::new(),
        &mut move |event| sink.lock().expect("the event list").push(event),
    )
    .expect("the batch returns a report");

    let jobs = store.jobs().expect("read the jobs");
    let first_id = jobs[0].id;
    let failure = report
        .store_failure
        .clone()
        .expect("the batch stopped on the refusal");
    assert_eq!(failure.job_id, first_id);
    assert!(
        failure.error.contains("probe history refused"),
        "{}",
        failure.error
    );
    assert!(report.outcomes.is_empty(), "{report:?}");
    assert_eq!(report.count(JobResult::Restored), 0);
    assert_eq!(report.count(JobResult::Failed), 0);
    assert!(store.history().expect("read the history").is_empty());
    assert_eq!(
        jobs[0].state,
        JobState::Encoding,
        "the stopped job keeps its state"
    );
    assert_eq!(
        jobs[1].state,
        JobState::Queued,
        "the later job never started"
    );
    assert!(
        output_root.join("a-song.flac").is_file(),
        "the encode finished on disk"
    );
    let stopped_events = events.lock().expect("read the events");
    assert!(
        !stopped_events.iter().any(|event| {
            event.job_id == first_id
                && matches!(event.stage, Stage::Failed | Stage::Done | Stage::Cancelled)
        }),
        "no final event claims an ending the store does not hold"
    );
    drop(stopped_events);

    // The next start repairs the finished output once the refusal is gone.
    install_trigger(&db, "DROP TRIGGER probe_history;");
    let recovery = recover_and_clean(&store).expect("recover");
    assert_eq!(recovery.repaired, 1, "{recovery:?}");
    assert_eq!(
        store.job(first_id).expect("read the job").state,
        JobState::Done
    );
    assert_eq!(store.history().expect("read the history").len(), 1);
}

#[test]
fn pipeline_store_refusal_of_a_restored_row_stops_the_batch() {
    let dir = TempDir::new("melomae-pipeline-store-s2");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let first = input_root.join("a-song.wav");
    write_tone_wav(&first);

    let db = TempDb::new("store-s2");
    let store = db.open();
    install_trigger(
        &db,
        "CREATE TRIGGER probe_restored BEFORE INSERT ON history
             WHEN NEW.result = 'restored' BEGIN
             SELECT RAISE(ABORT, 'probe restored refused');
         END;",
    );
    let report = run_batch(
        &store,
        &config(output_root.clone()),
        &[item(&input_root, first)],
        &FakeOpener::new(),
        &BatchHandle::new(),
        &mut |_| {},
    )
    .expect("the batch returns a report");

    let failure = report
        .store_failure
        .clone()
        .expect("the batch stopped on the refusal");
    assert!(
        failure.error.contains("probe restored refused"),
        "{}",
        failure.error
    );
    assert!(report.outcomes.is_empty(), "{report:?}");
    assert!(
        store.history().expect("read the history").is_empty(),
        "no failed row stands in for the refused restored row"
    );
    let job = store.job(failure.job_id).expect("read the job");
    assert_eq!(job.state, JobState::Encoding);
}

#[test]
fn pipeline_store_refusal_of_a_cancel_stops_the_batch() {
    let dir = TempDir::new("melomae-pipeline-store-s3");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let input = input_root.join("song.wav");
    write_tone_wav(&input);

    let db = TempDb::new("store-s3");
    let store = db.open();
    install_trigger(
        &db,
        "CREATE TRIGGER probe_cancel BEFORE UPDATE OF state ON jobs
             WHEN NEW.state = 'cancelled' BEGIN
             SELECT RAISE(ABORT, 'probe cancel refused');
         END;",
    );
    let handle = BatchHandle::new();
    let cancelling = handle.clone();
    let mut cancelled_once = false;
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&events);
    let report = run_batch(
        &store,
        &config(output_root.clone()),
        &[item(&input_root, input)],
        &FakeOpener::new(),
        &handle,
        &mut move |event| {
            if !cancelled_once && event.stage == Stage::Restoring {
                cancelled_once = true;
                cancelling.cancel_job(event.job_id);
            }
            sink.lock().expect("the event list").push(event);
        },
    )
    .expect("the batch returns a report");

    let failure = report
        .store_failure
        .clone()
        .expect("the batch stopped on the refusal");
    assert!(
        failure.error.contains("probe cancel refused"),
        "{}",
        failure.error
    );
    assert!(report.outcomes.is_empty(), "{report:?}");
    assert!(store.history().expect("read the history").is_empty());
    assert!(!output_root.join("song.flac").exists());
    let job = store.job(failure.job_id).expect("read the job");
    assert_eq!(
        job.state,
        JobState::Restoring,
        "the job keeps its recorded state"
    );
    let events = events.lock().expect("read the events");
    assert!(
        !events
            .iter()
            .any(|event| { matches!(event.stage, Stage::Failed | Stage::Done | Stage::Cancelled) }),
        "no final event claims an ending the store does not hold"
    );
}

#[test]
fn pipeline_finish_job_writes_history_state_and_error_together() {
    let db = TempDb::new("finish-job");
    let store = db.open();
    let job_id = store
        .insert_job("/music/a.wav", true)
        .expect("insert the job");

    // A restored row with no hash is refused, and nothing is written.
    let bad = melomae_core::store::HistoryRow {
        input_path: "/music/a.wav".to_string(),
        input_sha256: None,
        output_path: Some("/music/out/a.flac".to_string()),
        verdict: None,
        settings: None,
        provenance: None,
        result: HistoryResult::Restored,
        recorded_at: 1,
        restore_ran: Some(true),
        device: Some(melomae_core::store::HistoryDevice::Cpu),
        bitrate_kbps: None,
    };
    let error = store
        .finish_job(
            job_id,
            Some(&bad),
            JobState::Done,
            None,
            None,
            None,
            &JobNotes::default(),
        )
        .expect_err("a restored row needs a hash");
    assert!(matches!(
        error,
        melomae_core::store::StoreError::MissingInputHash { .. }
    ));
    assert_eq!(
        store.job(job_id).expect("read the job").state,
        JobState::Queued
    );
    assert!(store.history().expect("read the history").is_empty());

    // A non terminal final state is refused.
    let good = melomae_core::store::HistoryRow {
        input_sha256: Some("abc".to_string()),
        ..bad
    };
    assert!(
        store
            .finish_job(
                job_id,
                Some(&good),
                JobState::Encoding,
                None,
                None,
                None,
                &JobNotes::default(),
            )
            .is_err(),
        "the final state must be terminal"
    );
    assert_eq!(
        store.job(job_id).expect("read the job").state,
        JobState::Queued
    );

    // The walk from queued to done lands with its row in one step.
    store
        .finish_job(
            job_id,
            Some(&good),
            JobState::Done,
            None,
            None,
            None,
            &JobNotes::default(),
        )
        .expect("finish the job");
    let job = store.job(job_id).expect("read the job");
    assert_eq!(job.state, JobState::Done);
    assert_eq!(job.error, None);
    let history = store.history().expect("read the history");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].result, HistoryResult::Restored);
}

#[test]
fn pipeline_pending_job_takes_its_format_from_its_recorded_path() {
    let dir = TempDir::new("melomae-pipeline-pending-format");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let input = input_root.join("song.wav");
    write_tone_wav(&input);
    let output = output_root.join("song.flac");
    fs::create_dir_all(&output_root).expect("create the output folder");

    let db = TempDb::new("pending-format");
    let store = db.open();
    let job_id = store
        .insert_job(&input.to_string_lossy(), true)
        .expect("insert the job");
    store
        .set_job_output_path(job_id, &output.to_string_lossy())
        .expect("record the output path");

    // The current config says Opus. The recorded path says FLAC. FLAC must win.
    let mut cfg = config(output_root.clone());
    cfg.format = melomae_core::encode::OutputFormat::Opus;
    let opener = FakeOpener::new();
    let report = run_pending_jobs(&store, &cfg, &opener, &BatchHandle::new(), &mut |_| {})
        .expect("run the pending job");

    assert_eq!(report.count(JobResult::Restored), 1, "{report:?}");
    let bytes = fs::read(&output).expect("read the output");
    assert_eq!(&bytes[..4], b"fLaC", "the .flac file must hold FLAC data");
}

/// A resumed job takes its verdict from its row.
/// The history row must carry the recorded verdict, not a fresh guess.
#[test]
fn pipeline_pending_job_takes_its_verdict_from_its_row() {
    let dir = TempDir::new("melomae-pipeline-pending-verdict");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let input = input_root.join("song.wav");
    write_tone_wav(&input);
    let output = output_root.join("song.flac");
    fs::create_dir_all(&output_root).expect("create the output folder");

    let db = TempDb::new("pending-verdict");
    let store = db.open();
    let job_id = store
        .insert_jobs(&[(
            input.to_string_lossy().into_owned(),
            true,
            Some(output.to_string_lossy().into_owned()),
            Some(Verdict::Lossless),
        )])
        .expect("insert the job")[0];

    let opener = FakeOpener::new();
    let report = run_pending_jobs(
        &store,
        &config(output_root.clone()),
        &opener,
        &BatchHandle::new(),
        &mut |_| {},
    )
    .expect("run the pending job");

    assert_eq!(report.count(JobResult::Restored), 1, "{report:?}");
    let history = store.history().expect("read the history");
    assert_eq!(history.len(), 1, "{history:?}");
    assert_eq!(
        history[0].verdict,
        Some(Verdict::Lossless),
        "the resumed path records the verdict from the job row"
    );
    assert_eq!(
        store.job(job_id).expect("read the job").verdict,
        Some(Verdict::Lossless)
    );
}

#[test]
fn ticket76_a_resumed_job_keeps_its_recorded_bitrate_after_the_setting_changes() {
    let dir = TempDir::new("melomae-pipeline-pending-bitrate");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let input = input_root.join("song.wav");
    write_tone_wav(&input);
    let output = output_root.join("song.opus");
    fs::create_dir_all(&output_root).expect("create the output folder");

    let db = TempDb::new("pending-bitrate");
    let store = db.open();
    let job_id = store
        .insert_jobs(&[NewJobRow {
            input_path: input.to_string_lossy().into_owned(),
            restore_enabled: false,
            output_path: Some(output.to_string_lossy().into_owned()),
            verdict: None,
            bitrate_kbps: Some(192),
        }])
        .expect("insert the job")[0];

    // The config now says 320 kb/s. The recorded 192 kb/s must win.
    let mut cfg = config(output_root.clone());
    cfg.format = OutputFormat::Opus;
    cfg.bitrate = Some(melomae_core::encode::Bitrate::Kbps320);
    let opener = FakeOpener::new();
    let report = run_pending_jobs(&store, &cfg, &opener, &BatchHandle::new(), &mut |_| {})
        .expect("run the pending job");

    assert_eq!(report.count(JobResult::Restored), 1, "{report:?}");
    assert_eq!(store.job(job_id).unwrap().bitrate_kbps, Some(192));
    let history = store.history().unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(
        history[0].bitrate_kbps,
        Some(192),
        "the resumed job keeps its recorded bitrate"
    );
}

#[test]
fn ticket76_a_retried_job_keeps_its_recorded_bitrate() {
    let dir = TempDir::new("melomae-pipeline-retry-bitrate");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let input = input_root.join("song.wav");
    write_tone_wav(&input);
    let output = output_root.join("song.opus");
    fs::create_dir_all(&output_root).expect("create the output folder");

    let db = TempDb::new("retry-bitrate");
    let store = db.open();
    let job_id = store
        .insert_jobs(&[NewJobRow {
            input_path: input.to_string_lossy().into_owned(),
            restore_enabled: false,
            output_path: Some(output.to_string_lossy().into_owned()),
            verdict: None,
            bitrate_kbps: Some(128),
        }])
        .expect("insert the job")[0];
    store
        .finish_job(
            job_id,
            None,
            JobState::Cancelled,
            None,
            None,
            None,
            &JobNotes::default(),
        )
        .expect("cancel the old job");

    let mut cfg = config(output_root.clone());
    cfg.format = OutputFormat::Opus;
    cfg.bitrate = Some(melomae_core::encode::Bitrate::Kbps320);
    let opener = FakeOpener::new();
    let outcome = retry_failed_job(
        &store,
        &cfg,
        job_id,
        &opener,
        &BatchHandle::new(),
        &mut |_| {},
    )
    .expect("retry the job");
    assert_eq!(outcome.result, JobResult::Restored);
    let new_job = store.job(outcome.job_id).unwrap();
    assert_eq!(new_job.bitrate_kbps, Some(128));
    let history = store.history().unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(
        history[0].bitrate_kbps,
        Some(128),
        "the retry keeps the recorded bitrate"
    );
}

#[test]
fn ticket76_a_fresh_batch_keeps_192_through_a_stop_a_changed_setting_and_a_resume() {
    struct PanicBackend;
    impl RestoreBackend for PanicBackend {
        fn restore(
            &self,
            _channels: &[Vec<f32>],
            _settings: &RestoreSettings,
            _progress: &mut dyn FnMut(RestoreProgress),
            _cancel: &AtomicBool,
        ) -> Result<RestoreOutcome, InferenceError> {
            panic!("simulated process stop inside the restore");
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

    for (format, extension) in [(OutputFormat::Mp3, "mp3"), (OutputFormat::Vorbis, "ogg")] {
        let dir = TempDir::new(&format!("melomae-pipeline-fresh-{}", extension));
        let input_root = dir.join("in");
        let output_root = dir.join("out");
        let input = input_root.join("song.wav");
        write_tone_wav(&input);
        let output = output_root.join(format!("song.{extension}"));
        fs::create_dir_all(&output_root).expect("create the output folder");

        let db = TempDb::new(&format!("fresh-bitrate-{}", extension));
        let store = db.open();
        let mut cfg = config(output_root.clone());
        cfg.format = format;
        cfg.bitrate = Some(melomae_core::encode::Bitrate::Kbps192);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run_batch(
                &store,
                &cfg,
                &[item(&input_root, input.clone())],
                &PanicOpener,
                &BatchHandle::new(),
                &mut |_| {},
            )
        }));
        assert!(
            result.is_err(),
            "the simulated stop unwinds out of run_batch"
        );

        // The fresh batch row written by run_batch carries the chosen bitrate, and the stop
        // leaves the job active rather than done.
        let jobs = store.jobs().expect("read the jobs");
        assert_eq!(jobs.len(), 1);
        let job_id = jobs[0].id;
        assert_eq!(
            jobs[0].bitrate_kbps,
            Some(192),
            "{extension}: the fresh row records the chosen bitrate"
        );
        assert_eq!(jobs[0].state, JobState::Restoring);

        // Restart recovery requeues the active job. The setting now says 320 kb/s; the job must
        // resume with its own recorded 192 kb/s.
        let recovery = recover_and_clean(&store).expect("recover the stopped batch");
        assert_eq!(recovery.requeued, 1);
        assert_eq!(store.job(job_id).unwrap().state, JobState::Queued);
        cfg.bitrate = Some(melomae_core::encode::Bitrate::Kbps320);
        let report = run_pending_jobs(
            &store,
            &cfg,
            &FakeOpener::new(),
            &BatchHandle::new(),
            &mut |_| {},
        )
        .expect("resume the job");
        assert_eq!(report.count(JobResult::Restored), 1, "{report:?}");
        let history = store.history().expect("read the history");
        assert_eq!(history.len(), 1);
        assert_eq!(
            history[0].bitrate_kbps,
            Some(192),
            "{extension}: the resumed history row keeps 192 kb/s"
        );
        assert_eq!(store.job(job_id).unwrap().bitrate_kbps, Some(192));

        // The written file itself keeps the 192 kb/s setting, not the changed 320 kb/s setting.
        let decoded = melomae_core::decode::decode_file(&output).expect("decode the output");
        assert_eq!(decoded.frames(), 44_100);
        if format == OutputFormat::Mp3 {
            let bytes = fs::metadata(&output).expect("size").len() as f64;
            let mean_kbps = bytes * 8.0 / 1.0 / 1000.0;
            assert!(
                (170.0..=230.0).contains(&mean_kbps),
                "MP3 resumed output measured {mean_kbps:.1} kb/s, not about 192"
            );
        } else {
            let bytes = fs::read(&output).expect("read the Ogg output");
            let start = bytes
                .windows(7)
                .position(|window| window == b"\x01vorbis")
                .expect("the Vorbis identification header");
            let nominal = i32::from_le_bytes(
                bytes[start + 20..start + 24]
                    .try_into()
                    .expect("nominal bitrate bytes"),
            );
            assert!(
                (185_000..=199_000).contains(&nominal),
                "Vorbis resumed output nominal bitrate {nominal} B/s, not about 192 kb/s"
            );
        }
    }
}

#[test]
fn ticket76_a_batch_with_500_for_mp3_is_refused_before_any_job() {
    let dir = TempDir::new("melomae-pipeline-mp3-500");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let input = input_root.join("song.wav");
    write_tone_wav(&input);
    fs::create_dir_all(&output_root).expect("create the output folder");

    let db = TempDb::new("mp3-500");
    let store = db.open();
    let mut cfg = config(output_root);
    cfg.format = OutputFormat::Mp3;
    cfg.bitrate = Some(melomae_core::encode::Bitrate::Kbps500);
    let error = run_batch(
        &store,
        &cfg,
        &[item(&input_root, input)],
        &FakeOpener::new(),
        &BatchHandle::new(),
        &mut |_| {},
    )
    .expect_err("500 kb/s is refused for MP3");
    assert!(error.to_string().contains("500 kb/s"), "{error}");
    assert!(error.to_string().contains("MP3"), "{error}");
    assert!(store.jobs().unwrap().is_empty());
    assert!(store.history().unwrap().is_empty());
}

#[test]
fn ticket76_no_format_plans_the_input_file_as_its_own_output() {
    let dir = TempDir::new("melomae-pipeline-safe-output");
    let folder = dir.join("music");
    fs::create_dir_all(&folder).expect("create the folder");
    for (format, extension) in [
        (OutputFormat::Wav, "wav"),
        (OutputFormat::Flac, "flac"),
        (OutputFormat::Mp3, "mp3"),
        (OutputFormat::Vorbis, "ogg"),
        (OutputFormat::Opus, "opus"),
    ] {
        let input = folder.join(format!("song.{extension}"));
        fs::write(&input, b"input bytes").expect("write the input placeholder");

        // A single-file input root with the output folder as its parent would mirror onto the
        // input itself. The plan refuses it with the existing text.
        let error = plan_output_path(&input, &folder, &input, format)
            .expect_err("the planned output equals the input");
        assert!(matches!(error, PipelineError::Plan(_)), "{error:?}");
        assert!(
            error.to_string().contains("is the input file")
                && error.to_string().contains("never writes to an input file"),
            "{extension}: {error}"
        );

        // The same folder on both sides is refused for every format with the existing text.
        let error = validate_roots(&folder, &folder).expect_err("equal roots fail");
        assert!(
            error.to_string().contains("is the input folder")
                && error.to_string().contains("outside the input folder"),
            "{extension}: {error}"
        );
        assert_eq!(fs::read(&input).expect("input stays"), b"input bytes");
    }

    // On Windows the extension change keeps the same casefolded name: Song.mp3 is Song.MP3.
    #[cfg(windows)]
    {
        let upper = folder.join("Song.MP3");
        fs::write(&upper, b"upper input").expect("write the upper-case input");
        let error = plan_output_path(&upper, &folder, &upper, OutputFormat::Mp3)
            .expect_err("Song.MP3 must not become Song.mp3 when that is the input");
        assert!(error.to_string().contains("is the input file"), "{error}");
        assert_eq!(fs::read(&upper).expect("input stays"), b"upper input");
    }
}

#[test]
fn ticket76_a_hard_link_at_the_output_path_is_skipped_and_the_input_stays() {
    let dir = TempDir::new("melomae-pipeline-hardlink");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let input = input_root.join("song.mp3");
    write_tone_mp3(&input);
    fs::create_dir_all(&output_root).expect("create the output folder");
    let linked = output_root.join("song.mp3");
    fs::hard_link(&input, &linked).expect("create a hard link at the output path");
    let before = fs::read(&input).expect("read the input before");

    let db = TempDb::new("hardlink");
    let store = db.open();
    let mut off = item(&input_root, input.clone());
    off.restore_enabled = false;
    let mut cfg = config(output_root);
    cfg.format = OutputFormat::Mp3;
    cfg.bitrate = Some(melomae_core::encode::Bitrate::Kbps192);
    let report = run_batch(
        &store,
        &cfg,
        &[off],
        &FakeOpener::new(),
        &BatchHandle::new(),
        &mut |_| {},
    )
    .expect("run the batch");
    assert_eq!(report.count(JobResult::Skipped), 1, "{report:?}");
    assert_eq!(
        report.outcomes[0].skip_reason.as_deref(),
        Some("exists already")
    );
    assert_eq!(fs::read(&input).expect("input stays"), before);
    assert_eq!(fs::read(&linked).expect("hard link stays"), before);
}

#[test]
fn ticket76_a_folder_reached_by_two_paths_is_refused_as_the_input_folder() {
    let dir = TempDir::new("melomae-pipeline-two-paths");
    let real = dir.join("real");
    fs::create_dir_all(&real).expect("create the real folder");
    let link = dir.join("link");
    make_link(&link, &real);
    let error = validate_roots(&real, &link).expect_err("the two paths name one folder");
    assert!(error.to_string().contains("is the input folder"), "{error}");
    let input = real.join("song.mp3");
    fs::write(&input, b"input bytes").expect("write the input");
    let error = plan_output_path(&real, &link, &input, OutputFormat::Mp3)
        .expect_err("the two paths name one folder");
    assert!(error.to_string().contains("is the input folder"), "{error}");
}

#[test]
fn ticket76_a_same_named_mp3_and_flac_both_plan_to_mp3_and_the_second_skips() {
    let dir = TempDir::new("melomae-pipeline-same-output");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let flac = input_root.join("a.flac");
    let mp3 = input_root.join("a.mp3");
    write_tone_flac(&flac);
    write_tone_mp3(&mp3);
    let mp3_before = fs::read(&mp3).expect("read the mp3 input");

    let db = TempDb::new("same-output");
    let store = db.open();
    let mut first = item(&input_root, flac.clone());
    first.restore_enabled = false;
    let mut second = item(&input_root, mp3.clone());
    second.restore_enabled = false;
    let mut cfg = config(output_root.clone());
    cfg.format = OutputFormat::Mp3;
    cfg.bitrate = Some(melomae_core::encode::Bitrate::Kbps192);
    let report = run_batch(
        &store,
        &cfg,
        &[second, first],
        &FakeOpener::new(),
        &BatchHandle::new(),
        &mut |_| {},
    )
    .expect("run the batch");
    assert_eq!(report.count(JobResult::Restored), 1, "{report:?}");
    assert_eq!(report.count(JobResult::Skipped), 1, "{report:?}");
    let skipped = report
        .outcomes
        .iter()
        .find(|outcome| outcome.result == JobResult::Skipped)
        .expect("one skipped outcome");
    assert!(
        skipped
            .skip_reason
            .as_deref()
            .is_some_and(|reason| reason.contains("same output name as")),
        "{:?}",
        skipped.skip_reason
    );
    assert_eq!(fs::read(&mp3).expect("the mp3 input stays"), mp3_before);
    let output = output_root.join("a.mp3");
    let decoded = melomae_core::decode::decode_file(&output).expect("the output is an MP3");
    assert_eq!(decoded.frames(), 44_100);
    let history = store.history().expect("read history");
    assert_eq!(history.len(), 2);
    assert!(history.iter().all(|row| row.bitrate_kbps == Some(192)));
}

#[test]
fn ticket76_restore_off_encodes_ogg_vorbis_at_500() {
    let dir = TempDir::new("melomae-pipeline-ogg-off");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let input = input_root.join("song.wav");
    write_tone_wav(&input);
    fs::create_dir_all(&output_root).expect("create the output folder");
    let db = TempDb::new("ogg-off");
    let store = db.open();
    let mut off = item(&input_root, input.clone());
    off.restore_enabled = false;
    let mut cfg = config(output_root.clone());
    cfg.format = OutputFormat::Vorbis;
    cfg.bitrate = Some(melomae_core::encode::Bitrate::Kbps500);
    let report = run_batch(
        &store,
        &cfg,
        &[off],
        &FakeOpener::new(),
        &BatchHandle::new(),
        &mut |_| {},
    )
    .expect("run the batch");
    assert_eq!(report.count(JobResult::Restored), 1, "{report:?}");
    let output = output_root.join("song.ogg");
    let decoded = melomae_core::decode::decode_file(&output).expect("decode the Ogg output");
    assert_eq!(decoded.frames(), 44_100);
    let history = store.history().expect("read history");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].bitrate_kbps, Some(500));
    assert_eq!(history[0].restore_ran, Some(false));
}

#[test]
fn pipeline_pending_job_with_an_unknown_output_extension_fails() {
    let dir = TempDir::new("melomae-pipeline-pending-ext");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let input = input_root.join("song.wav");
    write_tone_wav(&input);
    let output = output_root.join("song.xyz");
    fs::create_dir_all(&output_root).expect("create the output folder");

    let db = TempDb::new("pending-ext");
    let store = db.open();
    let job_id = store
        .insert_job(&input.to_string_lossy(), true)
        .expect("insert the job");
    store
        .set_job_output_path(job_id, &output.to_string_lossy())
        .expect("record the output path");

    let opener = FakeOpener::new();
    let report = run_pending_jobs(
        &store,
        &config(output_root.clone()),
        &opener,
        &BatchHandle::new(),
        &mut |_| {},
    )
    .expect("run the pending job");

    assert_eq!(report.count(JobResult::Failed), 1, "{report:?}");
    let error = report.outcomes[0].error.clone().expect("a failure reason");
    assert!(error.contains("extension"), "{error}");
    assert!(
        !output.exists(),
        "no file may be written to the unknown path"
    );
}

#[test]
fn pipeline_plan_keeps_the_input_case_through_a_dotdot_root() {
    let dir = TempDir::new("melomae-pipeline-case");
    let real_root = dir.join("RealCase/Sub");
    let input = real_root.join("Song.WAV");
    fs::create_dir_all(&real_root).expect("create the real root");
    fs::write(&input, b"x").expect("write the input placeholder");
    // Linux resolves a dotdot only through a folder that exists.
    fs::create_dir_all(dir.join("RealCase/other")).expect("create the neighbor folder");
    // The same folder spelled with a dotdot segment. The lexical strip fails.
    let spelled_root = dir.join("RealCase/other/../Sub");
    let output_root = dir.join("Out");

    let planned = plan_output_path(&spelled_root, &output_root, &input, OutputFormat::Flac)
        .expect("plan through the dotdot root");
    assert_eq!(
        planned,
        output_root.join("Song.flac"),
        "the output keeps the input file name case"
    );
}

#[test]
fn pipeline_encode_failure_keeps_device_and_fallback_facts() {
    let dir = TempDir::new("melomae-pipeline-encode-facts");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    write_tone_wav(&input_root.join("sub/a.wav"));
    fs::create_dir_all(&output_root).expect("create the output folder");
    fs::write(output_root.join("sub"), b"block").expect("write the blocking file");

    let db = TempDb::new("encode-facts");
    let store = db.open();
    let opener = FakeOpener::new();
    opener.script(
        Device::Gpu,
        vec![Behavior::fail(InferenceError::OutOfMemory(
            "VRAM full".to_string(),
        ))],
    );
    let mut cfg = config(output_root.clone());
    cfg.device = Device::Gpu;
    let (report, _) = run(
        &store,
        &cfg,
        &[item(&input_root, input_root.join("sub/a.wav"))],
        &opener,
        &BatchHandle::new(),
    );

    assert_eq!(report.count(JobResult::Failed), 1, "{report:?}");
    let outcome = &report.outcomes[0];
    assert_eq!(outcome.device, Some(Device::Cpu), "the CPU ran the restore");
    assert!(
        outcome
            .fallback_reason
            .as_deref()
            .is_some_and(|text| text.contains("VRAM full")),
        "the fallback reason survives the encode failure: {outcome:?}"
    );
    let history = store.history().expect("read the history");
    let failed_row = history
        .iter()
        .find(|row| row.result == HistoryResult::Failed)
        .expect("a failed row");
    assert_eq!(
        failed_row.restore_ran,
        Some(true),
        "the restore attempt ran before the encode failed"
    );
    assert_eq!(failed_row.device, None, "a failed row has no device");
}

#[test]
fn pipeline_cancel_after_a_fallback_names_the_device() {
    let dir = TempDir::new("melomae-pipeline-cancel-device");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let input = input_root.join("song.wav");
    write_tone_wav(&input);

    let db = TempDb::new("cancel-device");
    let store = db.open();
    let opener = FakeOpener::new();
    opener.script(
        Device::Gpu,
        vec![Behavior::fail(InferenceError::OutOfMemory(
            "VRAM full".to_string(),
        ))],
    );
    opener.script(
        Device::Cpu,
        vec![Behavior {
            progress: vec![
                RestoreProgress {
                    chunk: 0,
                    chunks: 2,
                    channel: 0,
                },
                RestoreProgress {
                    chunk: 1,
                    chunks: 2,
                    channel: 0,
                },
            ],
            error: None,
            side_effect: None,
        }],
    );
    let mut cfg = config(output_root.clone());
    cfg.device = Device::Gpu;
    let handle = BatchHandle::new();
    let cancelling = handle.clone();
    let mut cancelled_once = false;
    let report = run_batch(
        &store,
        &cfg,
        &[item(&input_root, input)],
        &opener,
        &handle,
        &mut move |event| {
            // The GPU script fails with no progress. The first progress
            // event is therefore the CPU attempt after the fallback.
            if !cancelled_once && event.progress.is_some() {
                cancelled_once = true;
                cancelling.cancel_job(event.job_id);
            }
        },
    )
    .expect("run the batch");

    assert_eq!(report.count(JobResult::Cancelled), 1, "{report:?}");
    let outcome = &report.outcomes[0];
    assert_eq!(
        outcome.device,
        Some(Device::Cpu),
        "a cancel after the fallback names the device that ran: {outcome:?}"
    );
    assert!(
        outcome.fallback_reason.is_some(),
        "the fallback reason survives the cancel: {outcome:?}"
    );
}

#[test]
fn pipeline_second_file_reuses_the_video_memory_snapshot_of_the_session() {
    let dir = TempDir::new("melomae-pipeline-vram-snapshot");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let first = input_root.join("a-song.wav");
    let second = input_root.join("b-song.wav");
    write_tone_wav(&first);
    write_tone_wav(&second);

    let db = TempDb::new("vram-snapshot");
    let store = db.open();
    let opener = FakeOpener::new();
    // The live free memory drops after the first file, as it does while the
    // cached session holds its arena. The pipeline must not read it again.
    opener.script_vram(vec![Some(6_000_000_000), Some(1_000_000_000)]);
    let mut cfg = config(output_root);
    cfg.device = Device::Gpu;
    cfg.chunk_seconds = None;
    let report = run_batch(
        &store,
        &cfg,
        &[item(&input_root, first), item(&input_root, second)],
        &opener,
        &BatchHandle::new(),
        &mut |_| {},
    )
    .expect("run the batch");

    assert_eq!(report.count(JobResult::Restored), 2, "{report:?}");
    assert_eq!(
        opener.opens(Device::Gpu),
        1,
        "one cached session for the batch"
    );
    assert_eq!(
        opener.vram_reads(),
        1,
        "free video memory is read once, right before the session opens"
    );
    let history = store.history().expect("read the history");
    assert_eq!(history.len(), 2);
    for row in &history {
        let settings = row.settings.as_deref().expect("a settings line");
        assert!(
            settings.contains("free video memory 6000000000 bytes"),
            "both files choose with the snapshot figure: {settings}"
        );
        assert!(
            settings.contains("free host memory"),
            "host memory is read for each file: {settings}"
        );
    }
}

#[test]
fn pipeline_a_whole_job_runs_over_the_windows_path_limit() {
    fn deep(base: PathBuf, wanted: usize) -> PathBuf {
        let mut dir = base;
        let mut step = 0;
        while dir.to_string_lossy().len() < wanted {
            step += 1;
            dir.push(format!("segment-{step}-{}", "x".repeat(28)));
        }
        fs::create_dir_all(&dir).expect("create the deep folders");
        dir
    }

    let dir = TempDir::new("melomae-pipeline-longjob");
    let input_root = deep(dir.join("in"), 300);
    let output_root = deep(dir.join("out"), 300);
    let input = input_root.join("song.wav");
    write_tone_wav(&input);
    assert!(
        input.to_string_lossy().len() > 300,
        "the input path is long"
    );
    let output = output_root.join("song.flac");
    assert!(
        output.to_string_lossy().len() > 300,
        "the output path is long"
    );

    let db = TempDb::new("longjob");
    let store = db.open();
    // Scan step over the long root.
    melomae_core::triage::scan_roots(
        &store,
        std::slice::from_ref(&input_root),
        &mut |_| {},
        &AtomicBool::new(false),
    )
    .expect("scan the long root");
    assert_eq!(store.triage_items().expect("read the rows").len(), 1);

    // Decode, tag read, encode, and publish over the long paths. Restore is
    // off, so no backend runs.
    let mut job_item = item(&input_root, input.clone());
    job_item.restore_enabled = false;
    let report = run_batch(
        &store,
        &config(output_root.clone()),
        &[job_item],
        &FakeOpener::new(),
        &BatchHandle::new(),
        &mut |_| {},
    )
    .expect("run the long job");
    assert_eq!(report.count(JobResult::Restored), 1, "{report:?}");
    assert!(output.is_file(), "the long output exists");
    let finished = store
        .job(report.outcomes[0].job_id)
        .expect("read the finished job");
    assert_eq!(
        finished.input_sha256.as_deref(),
        store.history().expect("read the history")[0]
            .input_sha256
            .as_deref(),
        "the job row records the decode hash before the encode"
    );

    // Recovery step: a crashed job at the long output path, repaired by the
    // exact recorded provenance value.
    let crashed_output = output_root.join("crashed.flac");
    let value = stamped_value(false, SystemTime::now());
    let temp_path = output_root.join(".crashed.flac.melomae-999-1.tmp");
    let job_id = store
        .insert_jobs(&[(
            input.to_string_lossy().into_owned(),
            false,
            Some(crashed_output.to_string_lossy().into_owned()),
            Some(Verdict::Restore),
        )])
        .expect("insert the crashed job")[0];
    store
        .transition_job(job_id, JobState::Encoding)
        .expect("encoding");
    store
        .set_job_provenance_temp(
            job_id,
            &value,
            &temp_path.to_string_lossy(),
            "recorded-hash",
        )
        .expect("record provenance and temp path");
    write_stamped_flac(&crashed_output, &value);

    let recovery = recover_and_clean(&store).expect("recover");
    assert_eq!(recovery.repaired, 1, "{recovery:?}");
    assert_eq!(
        store.job(job_id).expect("read the job").state,
        JobState::Done
    );
}

/// Write a FLAC at `path` with each provenance value in order.
fn write_stamped_flac_values(path: &Path, values: &[&str]) {
    let left = sine(44_100, 440.0, 0.4, 44_100);
    let right = sine(44_100, 660.0, 0.4, 44_100);
    let audio = AudioBuffer::new(44_100, vec![left, right]);
    let mut tags = melomae_core::tag_copy::TagSet::default();
    for value in values {
        stamp(&mut tags, value, OutputFormat::Flac);
    }
    let (result, _) = encode(&audio, path, OutputFormat::Flac, Some(&tags), None)
        .expect("encode the stamped fixture");
    assert!(matches!(
        result,
        melomae_core::encode::EncodeResult::Complete(_)
    ));
}

#[test]
fn pipeline_recovery_counts_only_the_last_provenance_value() {
    let dir = TempDir::new("melomae-pipeline-last-value");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let input = input_root.join("song.wav");
    write_tone_wav(&input);
    let output = output_root.join("song.flac");

    let db = TempDb::new("last-value");
    let store = db.open();
    let job_id = store
        .insert_job(&input.to_string_lossy(), true)
        .expect("insert the job");
    store
        .set_job_output_path(job_id, &output.to_string_lossy())
        .expect("record the output path");
    store
        .transition_job(job_id, JobState::Restoring)
        .expect("restoring");
    store
        .transition_job(job_id, JobState::Encoding)
        .expect("encoding");
    // The job row recorded the earlier value. The last value in the file
    // differs. Only the last value counts, so the file is foreign to this job.
    let fitting = stamped_value(true, SystemTime::now());
    let last = stamped_value(false, SystemTime::now());
    let temp_path = output_root.join(".song.flac.melomae-999-1.tmp");
    store
        .set_job_provenance_temp(
            job_id,
            &fitting,
            &temp_path.to_string_lossy(),
            "recorded-hash",
        )
        .expect("record provenance and temp path");
    write_stamped_flac_values(&output, &[&fitting, &last]);
    let foreign_bytes = fs::read(&output).expect("read the output");

    let recovery = recover_and_clean(&store).expect("recover");
    assert_eq!(recovery.repaired, 0, "{recovery:?}");
    assert_eq!(recovery.requeued, 1, "{recovery:?}");
    assert_eq!(fs::read(&output).expect("read again"), foreign_bytes);

    let opener = FakeOpener::new();
    let report = run_pending_jobs(
        &store,
        &config(output_root.clone()),
        &opener,
        &BatchHandle::new(),
        &mut |_| {},
    )
    .expect("run the pending job");
    assert_eq!(report.count(JobResult::Skipped), 1, "{report:?}");
    assert_eq!(fs::read(&output).expect("read last"), foreign_bytes);
}

#[test]
fn pipeline_plans_and_inserts_two_thousand_items_in_one_pass() {
    let dir = TempDir::new("melomae-pipeline-timing2000");
    let input_root = dir.join("in");
    fs::create_dir_all(&input_root).expect("create the input folder");
    let items: Vec<PipelineItem> = (0..2_000)
        .map(|index| item(&input_root, input_root.join(format!("song{index}.wav"))))
        .collect();
    let output_root = dir.join("out");

    let db = TempDb::new("timing2000");
    let store = db.open();
    let started = std::time::Instant::now();
    let planned = melomae_core::pipeline::plan_batch(&items, &output_root, OutputFormat::Flac)
        .expect("plan two thousand items");
    let rows: Vec<(String, bool, Option<String>, Option<Verdict>)> = items
        .iter()
        .zip(planned.iter())
        .map(|(item, output)| {
            (
                item.input_path.to_string_lossy().into_owned(),
                item.restore_enabled,
                Some(output.to_string_lossy().into_owned()),
                item.verdict,
            )
        })
        .collect();
    let ids = store.insert_jobs(&rows).expect("insert two thousand jobs");
    let elapsed = started.elapsed();
    eprintln!(
        "TIMING2000 elapsed={elapsed:?} planned={} ids={}",
        planned.len(),
        ids.len()
    );
    assert_eq!(planned.len(), 2_000);
    assert_eq!(ids.len(), 2_000);
    let unique: std::collections::HashSet<&PathBuf> = planned.iter().collect();
    assert_eq!(unique.len(), 2_000, "each item plans one distinct output");

    let jobs = store.jobs().expect("read the jobs");
    assert_eq!(jobs.len(), 2_000);
    assert_eq!(
        jobs[0].output_path.as_deref(),
        Some(planned[0].to_string_lossy().as_ref()),
        "each inserted job carries its planned output path"
    );
    assert_eq!(
        jobs[1_999].output_path.as_deref(),
        Some(planned[1_999].to_string_lossy().as_ref())
    );
}

#[test]
fn pipeline_a_path_over_the_windows_limit_fails_or_restores_without_damage() {
    let dir = TempDir::new("melomae-pipeline-long");
    let mut input_root = dir.join("in");
    for index in 0..6 {
        input_root.push(format!("segment{index}-{}", "x".repeat(48)));
    }
    let input = input_root.join("song.wav");
    let setup_ok = std::panic::catch_unwind(|| write_tone_wav(&input)).is_ok() && input.is_file();
    if !setup_ok {
        eprintln!("LONGPATH setup rejected by the filesystem; pipeline skipped");
        return;
    }
    let bytes_before = fs::read(&input).expect("read the input");
    let output_root = dir.join("out");
    let mut off = item(&input_root, input.clone());
    off.restore_enabled = false;

    let db = TempDb::new("longpath");
    let store = db.open();
    let opener = FakeOpener::new();
    let (report, _) = run(
        &store,
        &config(output_root.clone()),
        &[off],
        &opener,
        &BatchHandle::new(),
    );
    let outcome = &report.outcomes[0];
    eprintln!(
        "LONGPATH input_len={} result={:?} error={:?}",
        input.to_string_lossy().len(),
        outcome.result,
        outcome.error
    );
    assert_eq!(
        fs::read(&input).expect("read the input again"),
        bytes_before
    );
    match outcome.result {
        JobResult::Restored => {
            assert!(outcome.output_path.as_ref().expect("an output").is_file());
        }
        JobResult::Failed => {
            assert!(outcome.error.is_some(), "the rejection names its reason");
        }
        other => panic!("a long path must restore or fail, not {other:?}"),
    }
}

/// Makes `link` a junction (Windows) or symlink (elsewhere) to `target`.
fn make_link(link: &Path, target: &Path) {
    #[cfg(windows)]
    {
        // A junction needs no rights. PowerShell creates one without the
        // quoting trouble a Rust Command hits with cmd and mklink.
        let escape = |path: &Path| path.to_string_lossy().replace('\'', "''");
        let script = format!(
            "New-Item -ItemType Junction -Path '{}' -Target '{}'",
            escape(link),
            escape(target)
        );
        let status = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", &script])
            .status()
            .expect("run powershell");
        assert!(status.success(), "mklink must create the junction");
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).expect("create the symlink");
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = (link, target);
    }
}

#[test]
fn pipeline_plan_keeps_the_written_path_through_a_junction_inside_the_root() {
    let dir = TempDir::new("melomae-pipeline-junction");
    let base = dir.join("library");
    // The junction target sits deeper than the junction itself, inside the root.
    let target = base.join("store/deep/real");
    let real_input = target.join("sub/Song.wav");
    fs::create_dir_all(real_input.parent().expect("a parent")).expect("create the real tree");
    fs::write(&real_input, b"x").expect("write the real input");
    let link = base.join("link");
    make_link(&link, &target);
    // The user and the scan see the file through the junction name. SRS
    // section 8 keeps that written relative path.
    let via_link = link.join("sub/Song.wav");
    let output_root = dir.join("out");

    let planned = plan_output_path(&base, &output_root, &via_link, OutputFormat::Flac)
        .expect("plan through the junction");
    assert_eq!(
        planned,
        output_root.join("link/sub/Song.flac"),
        "the mirror keeps the written path through the junction"
    );
}

#[test]
fn pipeline_plan_keeps_the_written_path_through_a_junction_outside_the_root() {
    let dir = TempDir::new("melomae-pipeline-junction-out");
    let base = dir.join("library");
    // The junction in the root points at another drive folder outside the root.
    let outside = dir.join("other-drive/real");
    let real_input = outside.join("sub/Song.wav");
    fs::create_dir_all(real_input.parent().expect("a parent")).expect("create the real tree");
    fs::write(&real_input, b"x").expect("write the real input");
    fs::create_dir_all(&base).expect("create the library root");
    let link = base.join("link");
    make_link(&link, &outside);
    let via_link = link.join("sub/Song.wav");
    let output_root = dir.join("out");

    let planned = plan_output_path(&base, &output_root, &via_link, OutputFormat::Flac)
        .expect("plan through the outward junction");
    assert_eq!(
        planned,
        output_root.join("link/sub/Song.flac"),
        "an outward junction keeps its written place in the mirror"
    );
}

// Only Windows treats two letter cases of one name as the same folder.
#[cfg(windows)]
#[test]
fn pipeline_plan_keeps_input_names_when_the_root_spelling_differs_in_case() {
    let dir = TempDir::new("melomae-pipeline-root-case");
    let real_root = dir.join("RealCase");
    let input = real_root.join("Sub/Song.WAV");
    fs::create_dir_all(input.parent().expect("a parent")).expect("create the tree");
    fs::write(&input, b"x").expect("write the input placeholder");
    // The same root, spelled with different letter case than the input path.
    let spelled_root = dir.join("realcase");
    let output_root = dir.join("Out");

    let planned = plan_output_path(&spelled_root, &output_root, &input, OutputFormat::Flac)
        .expect("plan under a case-different root spelling");
    assert_eq!(
        planned,
        output_root.join("Sub/Song.flac"),
        "the mirror keeps the names of the input path"
    );
}

#[test]
fn pipeline_plan_resolves_a_dotdot_inside_the_written_rest() {
    let dir = TempDir::new("melomae-pipeline-dotdot-rest");
    let root = dir.join("library");
    let input = root.join("a/../b.wav");
    fs::create_dir_all(root.join("a")).expect("create the tree");
    fs::write(root.join("b.wav"), b"x").expect("write the real input");
    let output_root = dir.join("out");

    let planned = plan_output_path(&root, &output_root, &input, OutputFormat::Flac)
        .expect("plan a written rest with a dotdot");
    assert_eq!(
        planned,
        output_root.join("b.flac"),
        "a dotdot in the rest falls back to the resolved relative path"
    );
}

#[test]
fn pipeline_plan_refuses_an_input_outside_the_root_through_a_dotdot() {
    let dir = TempDir::new("melomae-pipeline-dotdot-out");
    let root = dir.join("library");
    fs::create_dir_all(&root).expect("create the root");
    let input = root.join("../other.wav");
    let output_root = dir.join("out");

    let error = plan_output_path(&root, &output_root, &input, OutputFormat::Flac)
        .expect_err("an input outside the root must be refused");
    assert!(error.to_string().contains("is not inside"), "{error}");
}

#[test]
fn pipeline_a_drive_root_input_rejects_an_output_inside_it() {
    // A canonical drive root already ends with a separator. The inside check
    // must still see an output folder below the root.
    #[cfg(windows)]
    let (input_root, output_root) = (PathBuf::from("C:\\"), PathBuf::from("C:\\out"));
    #[cfg(not(windows))]
    let (input_root, output_root) = (PathBuf::from("/"), PathBuf::from("/out"));
    let error = validate_roots(&input_root, &output_root)
        .expect_err("an output inside a drive root input must fail");
    assert!(
        error.to_string().contains("outside the input folder"),
        "{error}"
    );
}

// --- Continue a stopped restore inside the file (ticket 71) ---
//
// The chunked backend runs for real over a counting model, so the pipeline tests prove
// the file wiring: a crash keeps the file, recovery requeues the same job, the resumed
// run calls only the missing chunks, and every terminal ending deletes the file.

/// The shared counters and fault switches of the chunked test model.
struct ChunkState {
    calls: AtomicUsize,
    panic_at: Mutex<Option<usize>>,
    error_at: Mutex<Option<usize>>,
}

impl ChunkState {
    fn new() -> Self {
        Self {
            calls: AtomicUsize::new(0),
            panic_at: Mutex::new(None),
            error_at: Mutex::new(None),
        }
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::Relaxed)
    }
}

/// A model that transforms each sample and can crash or fail at one call.
struct ChunkModel {
    state: Arc<ChunkState>,
}

impl Model for ChunkModel {
    fn infer(&mut self, samples: &[f32]) -> Result<Vec<f32>, InferenceError> {
        let call = self.state.calls.load(Ordering::Relaxed);
        if *self.state.panic_at.lock().expect("the panic switch") == Some(call) {
            panic!("a simulated crash in the model");
        }
        if *self.state.error_at.lock().expect("the error switch") == Some(call) {
            return Err(InferenceError::Model("boom".to_string()));
        }
        self.state.calls.fetch_add(1, Ordering::Relaxed);
        Ok(samples.iter().map(|sample| sample * 1.5 + 0.125).collect())
    }
}

/// An opener that hands out the real chunked backend over the counting model.
struct ChunkOpener {
    state: Arc<ChunkState>,
}

impl BackendOpener for ChunkOpener {
    fn gpu_available(&self) -> bool {
        false
    }

    fn open(&self, _device: Device) -> Result<Box<dyn RestoreBackend>, InferenceError> {
        Ok(Box::new(ChunkedInference::new(ChunkModel {
            state: Arc::clone(&self.state),
        })))
    }
}

/// Write a ten second stereo WAV. The fixed test chunk of six seconds makes three
/// mirrored windows per channel. The final window segment duplicates the
/// previous one, so the engine runs two windows per channel.
fn write_ten_second_wav(path: &Path) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create the input folder");
    }
    let left = sine(44_100, 440.0, 0.4, 441_000);
    let right = sine(44_100, 660.0, 0.4, 441_000);
    write_wav_f32(path, 44_100, &[left, right]);
}

/// The resume file a job uses when the store sits in `dir`.
fn resume_file(dir: &Path, job_id: JobId) -> PathBuf {
    dir.join("resume").join(format!("job-{job_id}.bin"))
}

#[test]
fn pipeline_resume_continues_a_crashed_job_from_its_last_chunk() {
    let dir = TempDir::new("melomae-pipeline-resume-crash");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let input = input_root.join("song.wav");
    write_ten_second_wav(&input);
    let store = Store::open(dir.join("store.db")).expect("open the store");
    let state = Arc::new(ChunkState::new());
    *state.panic_at.lock().expect("the panic switch") = Some(2);
    let opener = ChunkOpener {
        state: Arc::clone(&state),
    };
    let handle = BatchHandle::new();

    // The crash unwinds the batch in the third model call. Channel 0 holds two
    // stored windows at that point, and the job row stays in the restoring state.
    let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run_batch(
            &store,
            &config(output_root.clone()),
            &[item(&input_root, input.clone())],
            &opener,
            &handle,
            &mut |_| {},
        )
    }));
    assert!(
        crashed.is_err(),
        "the simulated crash must unwind the batch"
    );
    let job_id = store.jobs().expect("read the jobs")[0].id;
    assert_eq!(
        store.job(job_id).expect("read the job").state,
        JobState::Restoring
    );
    let file = resume_file(dir.path(), job_id);
    assert!(file.is_file(), "the crash keeps the resume file: {file:?}");
    assert_eq!(state.calls(), 2, "two chunks finished before the crash");

    let recovery = recover_and_clean(&store).expect("recovery runs");
    assert_eq!(recovery.requeued, 1, "the crashed job returns to the queue");
    assert!(file.is_file(), "recovery keeps the file of a live job row");

    *state.panic_at.lock().expect("the panic switch") = None;
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&events);
    let report = run_pending_jobs(
        &store,
        &config(output_root.clone()),
        &opener,
        &BatchHandle::new(),
        &mut move |event| sink.lock().expect("the event list").push(event),
    )
    .expect("the pending jobs run");
    assert_eq!(report.count(JobResult::Restored), 1, "{report:?}");
    assert_eq!(
        state.calls(),
        4,
        "the resumed run replays channel 0 and calls the model only for channel 1"
    );
    let first_progress = events
        .lock()
        .expect("the event list")
        .iter()
        .find_map(|event| event.progress)
        .expect("the resumed run reports progress");
    assert_eq!(
        (first_progress.channel, first_progress.chunk),
        (0, 1),
        "the replay report carries the stored channel 0 position first"
    );
    assert!(!file.exists(), "a restored ending deletes the resume file");
    assert_eq!(
        store.history().expect("read the history").len(),
        1,
        "one restored history row exists"
    );

    // An uninterrupted run of the same input gives the same decoded samples.
    let reference_dir = TempDir::new("melomae-pipeline-resume-reference");
    let reference_store =
        Store::open(reference_dir.join("store.db")).expect("open the reference store");
    let reference_state = Arc::new(ChunkState::new());
    let reference_opener = ChunkOpener {
        state: reference_state,
    };
    let reference_out = reference_dir.join("out");
    let reference_report = run_batch(
        &reference_store,
        &config(reference_out.clone()),
        &[item(&input_root, input)],
        &reference_opener,
        &BatchHandle::new(),
        &mut |_| {},
    )
    .expect("the reference batch runs");
    assert_eq!(reference_report.count(JobResult::Restored), 1);

    let resumed_audio =
        melomae_core::decode::decode_file(output_root.join("song.flac")).expect("decode resumed");
    let reference_audio = melomae_core::decode::decode_file(reference_out.join("song.flac"))
        .expect("decode reference");
    assert_eq!(
        resumed_audio.channels(),
        reference_audio.channels(),
        "the resumed output equals the uninterrupted output"
    );
}

#[test]
fn pipeline_cancel_deletes_the_resume_file() {
    let dir = TempDir::new("melomae-pipeline-resume-cancel");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let input = input_root.join("song.wav");
    write_ten_second_wav(&input);
    let store = Store::open(dir.join("store.db")).expect("open the store");
    let opener = ChunkOpener {
        state: Arc::new(ChunkState::new()),
    };
    let handle = BatchHandle::new();
    let cancelling = handle.clone();
    let existed_during = Arc::new(Mutex::new(false));
    let seen = Arc::clone(&existed_during);
    let base = dir.path().to_path_buf();
    let report = run_batch(
        &store,
        &config(output_root.clone()),
        &[item(&input_root, input)],
        &opener,
        &handle,
        &mut move |event| {
            if let Some(progress) = event.progress {
                if progress.channel == 0 && progress.chunk == 1 {
                    *seen.lock().expect("the seen flag") =
                        resume_file(&base, event.job_id).is_file();
                    cancelling.cancel_job(event.job_id);
                }
            }
        },
    )
    .expect("the batch runs");

    assert_eq!(report.count(JobResult::Cancelled), 1, "{report:?}");
    assert!(
        *existed_during.lock().expect("the seen flag"),
        "the resume file exists while the restore runs"
    );
    let job_id = report.outcomes[0].job_id;
    assert!(
        !resume_file(dir.path(), job_id).exists(),
        "a user cancel deletes the resume file"
    );
}

/// An opener over the counting chunk model that records the device
/// of every open. It stands in for the two runtime picks a consent
/// change makes: the CUDA runtime while consent stands, the exe
/// runtime after a decline.
struct DeviceChunkOpener {
    state: Arc<ChunkState>,
    gpu: bool,
    devices: Arc<Mutex<Vec<Device>>>,
}

impl BackendOpener for DeviceChunkOpener {
    fn gpu_available(&self) -> bool {
        self.gpu
    }

    fn open(&self, device: Device) -> Result<Box<dyn RestoreBackend>, InferenceError> {
        self.devices.lock().expect("device list").push(device);
        Ok(Box::new(ChunkedInference::new(ChunkModel {
            state: Arc::clone(&self.state),
        })))
    }
}

#[test]
fn pipeline_a_job_stopped_on_the_gpu_restarts_from_zero_on_the_cpu() {
    let dir = TempDir::new("melomae-pipeline-resume-device-change");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let input = input_root.join("song.wav");
    write_ten_second_wav(&input);
    let store = Store::open(dir.join("store.db")).expect("open the store");
    let state = Arc::new(ChunkState::new());
    *state.panic_at.lock().expect("the panic switch") = Some(2);
    let gpu_devices = Arc::new(Mutex::new(Vec::new()));
    let gpu_opener = DeviceChunkOpener {
        state: Arc::clone(&state),
        gpu: true,
        devices: Arc::clone(&gpu_devices),
    };

    let mut gpu_config = config(output_root.clone());
    gpu_config.device = Device::Auto;
    let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run_batch(
            &store,
            &gpu_config,
            &[item(&input_root, input)],
            &gpu_opener,
            &BatchHandle::new(),
            &mut |_| {},
        )
    }));
    assert!(
        crashed.is_err(),
        "the simulated crash must unwind the batch"
    );
    assert_eq!(
        gpu_devices.lock().expect("device list").as_slice(),
        [Device::Gpu],
        "the stopped run used the GPU"
    );
    let job_id = store.jobs().expect("read the jobs")[0].id;
    let file = resume_file(dir.path(), job_id);
    assert!(file.is_file(), "the crash keeps the GPU resume file");
    assert_eq!(state.calls(), 2, "two chunks finished before the crash");

    let recovery = recover_and_clean(&store).expect("recovery runs");
    assert_eq!(recovery.requeued, 1, "the crashed job returns to the queue");
    assert!(file.is_file(), "recovery keeps the file of a live job row");

    // The consent decline between the stop and the start makes the
    // bridge pick the exe (CPU) runtime. The CPU attempt stamps its
    // own device, so the stored GPU chunks do not match and the job
    // starts from zero. No GPU chunk is used.
    *state.panic_at.lock().expect("the panic switch") = None;
    let cpu_devices = Arc::new(Mutex::new(Vec::new()));
    let cpu_opener = DeviceChunkOpener {
        state: Arc::clone(&state),
        gpu: false,
        devices: Arc::clone(&cpu_devices),
    };
    let report = run_pending_jobs(
        &store,
        &config(output_root.clone()),
        &cpu_opener,
        &BatchHandle::new(),
        &mut |_| {},
    )
    .expect("the pending jobs run");

    assert_eq!(report.count(JobResult::Restored), 1, "{report:?}");
    assert_eq!(
        cpu_devices.lock().expect("device list").as_slice(),
        [Device::Cpu],
        "the restarted run opens only the CPU"
    );
    assert_eq!(
        state.calls(),
        6,
        "the CPU run computes every chunk from zero (2 before the crash, 4 after)"
    );
    assert!(
        !file.exists(),
        "the restored ending deletes the resume file"
    );
}

#[test]
fn pipeline_a_claim_in_the_decode_error_window_counts_cancelled_and_the_batch_goes_on() {
    let dir = TempDir::new("melomae-pipeline-claim-decode-window");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let first = input_root.join("a.wav");
    let second = input_root.join("b.wav");
    let third = input_root.join("c.wav");
    write_tone_wav(&first);
    write_tone_wav(&third);
    if let Some(parent) = second.parent() {
        fs::create_dir_all(parent).expect("create the input folder");
    }
    fs::write(&second, b"this is not audio at all").expect("write the corrupt input");

    let db = TempDb::new("claim-decode-window");
    let store = db.open();
    let claim_store = db.open();
    let opener = FakeOpener::new();
    let handle = BatchHandle::new();
    let seen: Arc<Mutex<Vec<(JobId, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_in = seen.clone();
    let claimed = Arc::new(AtomicBool::new(false));
    let claimed_in = claimed.clone();
    let report = run_batch(
        &store,
        &config(output_root.clone()),
        &[
            item(&input_root, first.clone()),
            item(&input_root, second.clone()),
            item(&input_root, third.clone()),
        ],
        &opener,
        &handle,
        &mut move |event| {
            seen_in
                .lock()
                .expect("seen lock")
                .push((event.job_id, format!("{:?}", event.stage)));
            // The claim lands in the window after the last cancel flag
            // check and before the failed ending write: the store write
            // alone, with no flag set, is that interleaving compressed.
            // The decode of the corrupt input then fails in that window.
            if !claimed_in.load(Ordering::Relaxed) && event.stage == Stage::Decoding {
                let waiting = claim_store
                    .jobs()
                    .expect("read the jobs")
                    .into_iter()
                    .filter(|job| job.state == JobState::Queued)
                    .min_by_key(|job| job.id)
                    .expect("a queued job waits");
                if waiting.input_path.ends_with("b.wav") {
                    claimed_in.store(true, Ordering::Relaxed);
                    assert!(
                        claim_store
                            .finish_cancelled_if_queued(waiting.id)
                            .expect("the claim writes"),
                        "the claim writes the cancelled ending"
                    );
                }
            }
        },
    )
    .expect("the batch runs");

    assert!(
        claimed.load(Ordering::Relaxed),
        "the claim ran in the decode window"
    );
    assert!(report.store_failure.is_none(), "{report:?}");
    assert_eq!(report.count(JobResult::Restored), 2, "{report:?}");
    assert_eq!(report.count(JobResult::Cancelled), 1, "{report:?}");
    assert_eq!(report.count(JobResult::Failed), 0, "{report:?}");
    let second_outcome = report
        .outcomes
        .iter()
        .find(|outcome| outcome.input_path.ends_with("b.wav"))
        .expect("the claimed job outcome");
    assert_eq!(second_outcome.result, JobResult::Cancelled);
    let third_outcome = report
        .outcomes
        .iter()
        .find(|outcome| outcome.input_path.ends_with("c.wav"))
        .expect("the third job outcome");
    assert_eq!(
        third_outcome.result,
        JobResult::Restored,
        "the third job still runs after the claimed ending"
    );
    let job = store.job(second_outcome.job_id).expect("read the job");
    assert_eq!(job.state, JobState::Cancelled);
    let seen = seen.lock().expect("seen lock");
    let second_events: Vec<&String> = seen
        .iter()
        .filter(|(job_id, _)| *job_id == second_outcome.job_id)
        .map(|(_, stage)| stage)
        .collect();
    assert_eq!(
        second_events,
        vec!["Decoding"],
        "the stood-down ending emits no second event: {second_events:?}"
    );
    let history = store.history().expect("read the history");
    assert_eq!(history.len(), 2, "only the restored jobs write history");
    assert!(
        history.iter().all(|row| !row.input_path.ends_with("b.wav")),
        "the claimed job writes no history row"
    );
    assert!(output_root.join("a.flac").exists());
    assert!(output_root.join("c.flac").exists());
    assert!(!output_root.join("b.flac").exists());
}

#[test]
fn pipeline_failed_job_deletes_the_resume_file() {
    let dir = TempDir::new("melomae-pipeline-resume-failed");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let input = input_root.join("song.wav");
    write_ten_second_wav(&input);
    let store = Store::open(dir.join("store.db")).expect("open the store");
    let state = Arc::new(ChunkState::new());
    *state.error_at.lock().expect("the error switch") = Some(2);
    let opener = ChunkOpener {
        state: Arc::clone(&state),
    };
    let existed_during = Arc::new(Mutex::new(false));
    let seen = Arc::clone(&existed_during);
    let base = dir.path().to_path_buf();
    let report = run_batch(
        &store,
        &config(output_root.clone()),
        &[item(&input_root, input)],
        &opener,
        &BatchHandle::new(),
        &mut move |event| {
            if event.progress.is_some() {
                let exists = resume_file(&base, event.job_id).is_file();
                let mut seen = seen.lock().expect("the seen flag");
                *seen = *seen || exists;
            }
        },
    )
    .expect("the batch runs");

    assert_eq!(report.count(JobResult::Failed), 1, "{report:?}");
    assert!(
        *existed_during.lock().expect("the seen flag"),
        "the resume file exists while the restore runs"
    );
    let job_id = report.outcomes[0].job_id;
    assert!(
        !resume_file(dir.path(), job_id).exists(),
        "a failed ending deletes the resume file"
    );
}

#[test]
fn pipeline_recovery_deletes_resume_files_without_a_job_row() {
    let dir = TempDir::new("melomae-pipeline-resume-sweep");
    let store = Store::open(dir.join("store.db")).expect("open the store");
    let ids = store
        .insert_jobs(&[(
            dir.join("song.wav").to_string_lossy().into_owned(),
            true,
            Some(dir.join("song.flac").to_string_lossy().into_owned()),
            None,
        )])
        .expect("insert one job");
    let live = resume_file(dir.path(), ids[0]);
    let orphan = resume_file(dir.path(), 424_242);
    fs::create_dir_all(live.parent().expect("the resume folder")).expect("create the folder");
    fs::write(&live, b"live").expect("write the live file");
    fs::write(&orphan, b"orphan").expect("write the orphan file");

    recover_and_clean(&store).expect("recovery runs");

    assert!(live.is_file(), "the file of a present job row stays");
    assert!(!orphan.exists(), "the file without a job row goes");
}

/// The resume sweep runs ahead of the repair writes, so a refused repair cannot
/// strand an orphan resume file. The final pipeline sweeps the recorded temporary
/// before the finish write, so the temporary goes even though the finish was
/// refused. The refused job keeps its own resume file, as its row stays active
/// for the next start.
#[test]
fn pipeline_recovery_sweeps_resume_files_before_a_refused_repair() {
    let dir = TempDir::new("melomae-pipeline-resume-refused");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let input = input_root.join("song.wav");
    write_tone_wav(&input);
    let output = output_root.join("song.flac");
    fs::create_dir_all(&output_root).expect("create the output folder");
    let value = stamped_value(true, SystemTime::now());
    let temp_path = output_root.join(".song.flac.melomae-999-1.tmp");
    write_stamped_flac(&output, &value);
    fs::write(&temp_path, b"leftover").expect("write the temporary file");

    let db_path = dir.join("store.db");
    let store = Store::open(&db_path).expect("open the store");
    let job_id = crashed_job(&store, &input, &output, &temp_path, &value, "recorded-hash");
    let live = resume_file(dir.path(), job_id);
    let orphan = resume_file(dir.path(), 424_242);
    fs::create_dir_all(live.parent().expect("the resume folder")).expect("create the folder");
    fs::write(&live, b"live").expect("write the live file");
    fs::write(&orphan, b"orphan").expect("write the orphan file");
    let connection = rusqlite::Connection::open(&db_path).expect("open the raw database");
    connection
        .execute_batch(
            "CREATE TRIGGER probe_repair_resume BEFORE INSERT ON history BEGIN
             SELECT RAISE(ABORT, 'probe repair refused');
         END;",
        )
        .expect("install the refusal trigger");
    drop(connection);

    let error = recover_and_clean(&store).expect_err("a refused repair stops recovery");
    assert!(matches!(error, PipelineError::Store(_)), "{error:?}");
    assert!(
        !orphan.exists(),
        "the orphan resume file goes before the refusal"
    );
    assert!(live.is_file(), "the active job keeps its resume file");
    assert!(
        !temp_path.exists(),
        "the temporary sweep runs before the refused finish"
    );
}

/// A recovery repair ends the job as done outside the job runner, so the repair
/// branch removes the resume file itself. The sweep also deletes the file of a
/// row that already stands in a terminal state.
#[test]
fn pipeline_recovery_repair_and_terminal_rows_lose_their_resume_files() {
    let dir = TempDir::new("melomae-pipeline-resume-repair");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let input = input_root.join("song.wav");
    write_tone_wav(&input);
    let output = output_root.join("song.flac");
    fs::create_dir_all(&output_root).expect("create the output folder");
    let value = stamped_value(true, SystemTime::now());
    let temp_path = output_root.join(".song.flac.melomae-999-1.tmp");
    write_stamped_flac(&output, &value);
    fs::write(&temp_path, b"leftover").expect("write the temporary file");

    let store = Store::open(dir.join("store.db")).expect("open the store");
    let job_id = crashed_job(&store, &input, &output, &temp_path, &value, "recorded-hash");
    let repaired_file = resume_file(dir.path(), job_id);
    fs::create_dir_all(repaired_file.parent().expect("the resume folder"))
        .expect("create the folder");
    fs::write(&repaired_file, b"chunks").expect("write the resume file");

    // A second row already done, with a resume file the next sweep must delete.
    let done_ids = store
        .insert_jobs(&[(
            dir.join("done.wav").to_string_lossy().into_owned(),
            true,
            Some(dir.join("done.flac").to_string_lossy().into_owned()),
            None,
        )])
        .expect("insert the done job");
    let connection =
        rusqlite::Connection::open(dir.join("store.db")).expect("open the raw database");
    connection
        .execute(
            "UPDATE jobs SET state = 'done' WHERE id = ?1",
            rusqlite::params![done_ids[0]],
        )
        .expect("mark the row done");
    drop(connection);
    let done_file = resume_file(dir.path(), done_ids[0]);
    fs::write(&done_file, b"chunks").expect("write the done resume file");

    let report = recover_and_clean(&store).expect("recovery runs");
    assert_eq!(report.repaired, 1, "the crashed job repairs");
    assert_eq!(
        store.job(job_id).expect("read the job").state,
        JobState::Done
    );
    assert!(
        !repaired_file.exists(),
        "the repair removes the resume file of the job it ends"
    );
    assert!(
        !done_file.exists(),
        "the sweep deletes the resume file of a terminal row"
    );
}

/// Write a WAV that decodes but whose ID3 chunk no tag reader can parse.
fn write_wav_with_unreadable_tags(path: &Path) {
    let plain = path.with_extension("plain.wav");
    write_wav_f32(&plain, 44_100, &[sine(44_100, 220.0, 0.4, 44_100)]);
    let wav = fs::read(&plain).expect("read the plain WAV");
    assert!(wav.starts_with(b"RIFF"));
    let mut id3 = Vec::new();
    id3.extend_from_slice(b"ID3");
    id3.extend_from_slice(&[0xff, 0xff, 0x00]);
    id3.extend_from_slice(&[0x00, 0x00, 0x00, 0x00]);
    let mut corrupt = Vec::new();
    corrupt.extend_from_slice(&wav[..12]);
    corrupt.extend_from_slice(b"ID3 ");
    corrupt.extend_from_slice(&(id3.len() as u32).to_le_bytes());
    corrupt.extend_from_slice(&id3);
    if id3.len() % 2 == 1 {
        corrupt.push(0);
    }
    corrupt.extend_from_slice(&wav[12..]);
    let riff_size = (corrupt.len() - 8) as u32;
    corrupt[4..8].copy_from_slice(&riff_size.to_le_bytes());
    fs::write(path, &corrupt).expect("write the WAV with unreadable tags");
}

#[test]
fn pipeline_runs_a_song_whose_source_tags_cannot_be_read_and_names_all_tags() {
    let dir = TempDir::new("melomae-pipeline-unreadable-tags");
    let input_root = dir.join("in");
    let output_root = dir.join("out");
    let input = input_root.join("corrupt.wav");
    write_wav_with_unreadable_tags(&input);

    let db = TempDb::new("unreadable-tags");
    let store = db.open();
    let opener = FakeOpener::new();
    let handle = BatchHandle::new();
    let mut off = item(&input_root, input);
    off.restore_enabled = false;
    let (report, _) = run(
        &store,
        &config(output_root.clone()),
        &[off],
        &opener,
        &handle,
    );

    assert_eq!(report.count(JobResult::Restored), 1, "{report:?}");
    let outcome = &report.outcomes[0];
    assert_eq!(
        outcome.unsupported_fields,
        vec!["All tags".to_string()],
        "the one note names every tag as lost"
    );
    assert_eq!(outcome.tag_warning, None, "one note only");
    let output = output_root.join("corrupt.flac");
    assert!(output.is_file(), "the song must write its output");
    let decoded = melomae_core::decode::decode_file(&output).expect("decode the output");
    assert!(decoded.frames() > 0, "the output must hold audio");
    let tags = read_tags(&output).expect("read the output tags");
    assert!(
        tags.standard()
            .iter()
            .all(|item| item.key() == lofty::tag::ItemKey::EncoderSoftware),
        "no source standard tag survives, got {:?}",
        tags.standard()
    );
    assert!(tags.pictures().is_empty(), "no source picture survives");
    assert!(
        tags.custom()
            .iter()
            .all(|field| field.name() == "MELOMAE_PROVENANCE"),
        "only the provenance field may remain, got {:?}",
        tags.custom()
    );
    let job = store.job(outcome.job_id).expect("read the job row");
    assert_eq!(
        job.unsupported_fields,
        vec!["All tags".to_string()],
        "the stored note names all tags"
    );
}
