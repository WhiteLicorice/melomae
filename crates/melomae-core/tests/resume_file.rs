//! Continue a stopped restore inside the file (ticket 71).
//!
//! A fake model counts its calls and transforms every sample, so a resumed run proves
//! both halves of the ticket claim: the model sees only the chunks after the stop, and
//! the output equals the uninterrupted output bit for bit.

mod common;
mod setup;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use melomae_core::inference::chunk_budget::{
    choose_chunk, file_reserve_bytes, predicted_peak_bytes, FileShape,
};
use melomae_core::inference::{
    chunk_offsets, restore_on_device_with_resume, BackendOpener, ChunkedInference, Device,
    InferenceError, Model, RestoreBackend, RestoreOutcome, RestoreProgress, RestoreSettings,
    ResumeContext, ResumeParts, ResumeRequest,
};

use setup::TempDir;

/// A model that counts calls, transforms each sample, and sets the shared cancel flag
/// during one chosen call. The engine discards that call's chunk, as it does for a
/// cancel that lands inside a chunk.
struct CountingModel {
    calls: Arc<AtomicUsize>,
    flag: Arc<AtomicBool>,
    cancel_at: Option<usize>,
}

impl Model for CountingModel {
    fn infer(&mut self, samples: &[f32]) -> Result<Vec<f32>, InferenceError> {
        let call = self.calls.fetch_add(1, Ordering::Relaxed);
        if self.cancel_at == Some(call) {
            self.flag.store(true, Ordering::Relaxed);
        }
        Ok(samples.iter().map(|sample| sample * 1.5 + 0.125).collect())
    }
}

/// One restore run and what a test needs from it.
struct Run {
    channels: Option<Vec<Vec<f32>>>,
    calls: usize,
    progress: Vec<RestoreProgress>,
}

/// Run one restore over a fresh counting model.
fn run_with(
    channels: &[Vec<f32>],
    settings: &RestoreSettings,
    context: Option<&ResumeContext>,
    cancel_at: Option<usize>,
) -> Run {
    let calls = Arc::new(AtomicUsize::new(0));
    let flag = Arc::new(AtomicBool::new(false));
    let backend = ChunkedInference::new(CountingModel {
        calls: Arc::clone(&calls),
        flag: Arc::clone(&flag),
        cancel_at,
    });
    let mut progress = Vec::new();
    let outcome = backend
        .restore_with_resume(
            channels,
            settings,
            &mut |report| progress.push(report),
            &flag,
            context,
        )
        .expect("the restore must run");
    let channels = match outcome {
        RestoreOutcome::Complete(channels) => Some(channels),
        RestoreOutcome::Cancelled => None,
    };
    Run {
        channels,
        calls: calls.load(Ordering::Relaxed),
        progress,
    }
}

/// The base resume context for `file`. Tests mutate one field per case.
fn context(file: &Path) -> ResumeContext {
    ResumeContext {
        file: file.to_path_buf(),
        input_sha256: "input-hash".to_string(),
        parts: ResumeParts {
            model_sha256: "model-hash".to_string(),
            ort_version: "1.31.1".to_string(),
            ep_options: "cpu-default".to_string(),
        },
        device: Device::Cpu,
        threads: 8,
        sample_rate: 44_100,
    }
}

/// Settings from sample counts, so the conversion round-trips exactly.
fn settings(chunk: usize, overlap: usize, pad: usize) -> RestoreSettings {
    RestoreSettings {
        chunk_seconds: Some(chunk as f64 / 44_100.0),
        overlap_seconds: overlap as f64 / 44_100.0,
        chunk_pad_seconds: pad as f64 / 44_100.0,
    }
}

/// Two unlike channels of 80 000 samples. The base chunking makes five chunks a channel.
fn stereo() -> Vec<Vec<f32>> {
    let first: Vec<f32> = (0..80_000).map(|i| i as f32 / 80_000.0 - 0.5).collect();
    let second: Vec<f32> = (0..80_000).map(|i| 0.25 - i as f32 / 160_000.0).collect();
    vec![first, second]
}

/// The uninterrupted output for `channels` and `settings`, with no resume file.
fn reference(channels: &[Vec<f32>], settings: &RestoreSettings) -> Vec<Vec<f32>> {
    run_with(channels, settings, None, None)
        .channels
        .expect("the reference run completes")
}

/// Bit-exact channel equality, stricter than `f32` equality for signed zeros.
fn assert_bits_eq(got: &[Vec<f32>], expected: &[Vec<f32>]) {
    let bits = |channels: &[Vec<f32>]| -> Vec<u32> {
        channels
            .iter()
            .flat_map(|channel| channel.iter().map(|sample| sample.to_bits()))
            .collect()
    };
    assert_eq!(
        bits(got),
        bits(expected),
        "the outputs must match bit for bit"
    );
}

/// Run `settings` to a stop during call `cancel_at` and return the resume file bytes.
/// The file then holds the chunks before that call.
fn partial_file(
    dir: &TempDir,
    tag: &str,
    channels: &[Vec<f32>],
    settings: &RestoreSettings,
    cancel_at: usize,
) -> (PathBuf, Vec<u8>) {
    let file = dir.join(&format!("{tag}.bin"));
    let stopped = run_with(channels, settings, Some(&context(&file)), Some(cancel_at));
    assert!(
        stopped.channels.is_none(),
        "the stopped run must cancel, not complete"
    );
    let bytes = fs::read(&file).expect("the stopped run must leave a resume file");
    assert!(!bytes.is_empty(), "the resume file must hold records");
    (file, bytes)
}

#[test]
fn resume_continues_after_the_third_chunk_and_matches_the_uninterrupted_output() {
    let dir = TempDir::new("melomae-resume-stop3");
    let channels = stereo();
    let settings = settings(22_050, 4_410, 2_205);
    let expected = reference(&channels[..1], &settings);

    let (file, _) = partial_file(&dir, "stop3", &channels[..1], &settings, 2);
    let resumed = run_with(&channels[..1], &settings, Some(&context(&file)), None);

    assert_eq!(
        resumed.calls, 3,
        "chunks 0 and 1 come from the file, chunks 2 to 4 call the model"
    );
    assert_bits_eq(
        &resumed.channels.expect("the resumed run completes"),
        &expected,
    );
    let reported: Vec<usize> = resumed.progress.iter().map(|report| report.chunk).collect();
    assert_eq!(
        reported,
        vec![2, 3, 4],
        "progress starts at the first unstored chunk"
    );
}

#[test]
fn resume_after_a_stop_in_the_first_chunk_calls_every_chunk() {
    let dir = TempDir::new("melomae-resume-stop0");
    let channels = stereo();
    let settings = settings(22_050, 4_410, 2_205);
    let expected = reference(&channels[..1], &settings);

    let (file, _) = partial_file(&dir, "stop0", &channels[..1], &settings, 0);
    let resumed = run_with(&channels[..1], &settings, Some(&context(&file)), None);

    assert_eq!(resumed.calls, 5, "no chunk was stored, so every chunk runs");
    assert_bits_eq(
        &resumed.channels.expect("the resumed run completes"),
        &expected,
    );
    assert_eq!(
        resumed.progress[0].chunk, 0,
        "progress starts at chunk zero"
    );
}

#[test]
fn resume_after_a_stop_between_channels_replays_the_first_channel() {
    let dir = TempDir::new("melomae-resume-between");
    let channels = stereo();
    let settings = settings(22_050, 4_410, 2_205);
    let expected = reference(&channels, &settings);

    // Calls 0 to 3 store channel 0 chunks 0 to 3. Call 4 is channel 0 chunk 4.
    let (file, _) = partial_file(&dir, "between", &channels, &settings, 4);
    let resumed = run_with(&channels, &settings, Some(&context(&file)), None);

    assert_eq!(
        resumed.calls, 6,
        "channel 0 replays four chunks and calls once, channel 1 calls five times"
    );
    assert_bits_eq(
        &resumed.channels.expect("the resumed run completes"),
        &expected,
    );
    let first = resumed.progress[0];
    assert_eq!(
        (first.channel, first.chunk),
        (0, 4),
        "progress resumes inside channel 0"
    );
}

#[test]
fn resume_after_the_last_chunk_needs_no_model_call() {
    let dir = TempDir::new("melomae-resume-last");
    let channels = stereo();
    let settings = settings(22_050, 4_410, 2_205);
    let expected = reference(&channels[..1], &settings);

    let file = dir.join("done.bin");
    let whole = run_with(&channels[..1], &settings, Some(&context(&file)), None);
    assert_eq!(whole.calls, 5);
    assert!(file.is_file(), "a completed chunked run leaves its records");

    let resumed = run_with(&channels[..1], &settings, Some(&context(&file)), None);
    assert_eq!(resumed.calls, 0, "every chunk comes from the file");
    assert_bits_eq(
        &resumed.channels.expect("the resumed run completes"),
        &expected,
    );
    assert!(
        resumed.progress.is_empty(),
        "no unstored chunk means no progress report"
    );
}

#[test]
fn whole_file_path_does_not_create_a_resume_file() {
    let dir = TempDir::new("melomae-resume-whole");
    let channels = vec![vec![0.1f32; 1_000]];
    let settings = settings(22_050, 4_410, 0);
    let file = dir.join("whole.bin");

    let run = run_with(&channels, &settings, Some(&context(&file)), None);

    assert_eq!(run.calls, 1, "one short channel takes the whole file path");
    assert!(
        !file.exists(),
        "the whole file path stores no chunks, so it creates no file"
    );
}

#[test]
fn each_header_change_starts_from_zero() {
    let dir = TempDir::new("melomae-resume-header");
    let channels = stereo();
    let base_settings = settings(22_050, 4_410, 2_205);
    // The stop during call 3 stores chunks 0, 1, and 2 of channel 0.
    let (_, saved) = partial_file(&dir, "saved", &channels, &base_settings, 3);

    // Each case mutates one key value. The run must call the model for every chunk
    // the case settings make, and still produce that case uninterrupted output.
    let mut cases: Vec<(String, ResumeContext, RestoreSettings)> = Vec::new();
    let mut case = |tag: &str, mutate: &dyn Fn(&mut ResumeContext, &mut RestoreSettings)| {
        let file = dir.join(&format!("{tag}.bin"));
        fs::write(&file, &saved).expect("copy the saved resume file");
        let mut changed = context(&file);
        let mut changed_settings = base_settings.clone();
        mutate(&mut changed, &mut changed_settings);
        cases.push((tag.to_string(), changed, changed_settings));
    };
    case("changed-input", &|changed, _| {
        changed.input_sha256 = "other-input".to_string();
    });
    case("changed-model", &|changed, _| {
        changed.parts.model_sha256 = "other-model".to_string();
    });
    case("changed-ort", &|changed, _| {
        changed.parts.ort_version = "1.30.0".to_string();
    });
    case("changed-ep", &|changed, _| {
        changed.parts.ep_options = "tf32-on".to_string();
    });
    case("changed-device", &|changed, _| {
        changed.device = Device::Gpu;
    });
    case("changed-threads", &|changed, _| {
        changed.threads = 4;
    });
    case("changed-rate", &|changed, _| {
        changed.sample_rate = 48_000;
    });
    case("changed-chunk", &|_, changed_settings| {
        *changed_settings = settings(11_025, 4_410, 2_205);
    });
    case("changed-overlap", &|_, changed_settings| {
        *changed_settings = settings(22_050, 2_205, 2_205);
    });
    case("changed-pad", &|_, changed_settings| {
        *changed_settings = settings(22_050, 4_410, 4_410);
    });

    for (tag, changed, changed_settings) in cases {
        let sizes = changed_settings
            .chunk_sizes()
            .expect("the case settings resolve")
            .expect("the case settings chunk");
        let expected_calls = chunk_offsets(channels[0].len(), sizes.chunk, sizes.overlap).len();
        let expected = reference(&channels[..1], &changed_settings);
        let resumed = run_with(&channels[..1], &changed_settings, Some(&changed), None);
        assert_eq!(
            resumed.calls, expected_calls,
            "case {tag} must start from zero"
        );
        assert_bits_eq(
            &resumed.channels.expect("the case run completes"),
            &expected,
        );
    }
}

#[test]
fn torn_last_record_keeps_the_good_prefix() {
    let dir = TempDir::new("melomae-resume-torn");
    let channels = stereo();
    let settings = settings(22_050, 4_410, 2_205);
    let expected = reference(&channels[..1], &settings);

    // The stop during call 3 stores chunks 0, 1, and 2. Cut seven bytes off the end,
    // inside the payload of the last record.
    let (file, saved) = partial_file(&dir, "torn", &channels[..1], &settings, 3);
    let torn = &saved[..saved.len() - 7];
    fs::write(&file, torn).expect("write the torn file");

    let resumed = run_with(&channels[..1], &settings, Some(&context(&file)), None);
    assert_eq!(
        resumed.calls, 3,
        "chunks 0 and 1 survive, chunks 2 to 4 call the model"
    );
    assert_bits_eq(
        &resumed.channels.expect("the resumed run completes"),
        &expected,
    );
}

#[test]
fn corrupt_byte_in_an_earlier_record_keeps_only_the_records_before_it() {
    let dir = TempDir::new("melomae-resume-corrupt");
    let channels = stereo();
    let settings = settings(22_050, 4_410, 2_205);
    let expected = reference(&channels[..1], &settings);

    // The stop during call 3 stores chunks 0, 1, and 2, each a full kept chunk of
    // 22 050 samples. Each record header is 16 bytes (channel, chunk, length, CRC).
    // The last payload byte of record 1 sits one header plus one payload before the
    // end of the file. One flipped byte there must drop record 1 and everything after.
    let (file, saved) = partial_file(&dir, "corrupt", &channels[..1], &settings, 3);
    let mut damaged = saved.clone();
    let at = damaged.len() - 22_050 * 4 - 16 - 1;
    damaged[at] ^= 0xFF;
    fs::write(&file, &damaged).expect("write the damaged file");

    let resumed = run_with(&channels[..1], &settings, Some(&context(&file)), None);
    assert_eq!(
        resumed.calls, 4,
        "only chunk 0 survives, chunks 1 to 4 call the model"
    );
    assert_bits_eq(
        &resumed.channels.expect("the resumed run completes"),
        &expected,
    );
}

#[test]
fn unwritable_resume_location_does_not_fail_the_restore() {
    let dir = TempDir::new("melomae-resume-blocked");
    let channels = stereo();
    let settings = settings(22_050, 4_410, 2_205);
    let expected = reference(&channels[..1], &settings);

    // The resume path sits under a regular file, so no folder or file can form there.
    let blocker = dir.join("blocker");
    fs::write(&blocker, b"not a folder").expect("write the blocker file");
    let file = blocker.join("job-1.bin");

    let run = run_with(&channels[..1], &settings, Some(&context(&file)), None);
    assert_eq!(run.calls, 5, "every chunk runs, with no stored help");
    assert_bits_eq(&run.channels.expect("the run completes"), &expected);
}

#[test]
fn resume_path_that_is_a_directory_does_not_fail_the_restore() {
    let dir = TempDir::new("melomae-resume-isdir");
    let channels = stereo();
    let settings = settings(22_050, 4_410, 2_205);
    let expected = reference(&channels[..1], &settings);

    let file = dir.join("a-directory");
    fs::create_dir(&file).expect("create the directory");

    let run = run_with(&channels[..1], &settings, Some(&context(&file)), None);
    assert_eq!(run.calls, 5, "every chunk runs, with no stored help");
    assert_bits_eq(&run.channels.expect("the run completes"), &expected);
}

/// A model whose every call fails as a run error, so the GPU attempt falls back.
struct FailModel;

impl Model for FailModel {
    fn infer(&mut self, _samples: &[f32]) -> Result<Vec<f32>, InferenceError> {
        Err(InferenceError::Run("gpu boom".to_string()))
    }
}

/// An opener with a failing GPU backend and a real counting CPU backend.
struct DeviceOpener {
    cpu_calls: Arc<AtomicUsize>,
    cpu_flag: Arc<AtomicBool>,
    cpu_cancel_at: Option<usize>,
}

impl BackendOpener for DeviceOpener {
    fn gpu_available(&self) -> bool {
        true
    }

    fn open(&self, device: Device) -> Result<Box<dyn RestoreBackend>, InferenceError> {
        match device {
            Device::Gpu => Ok(Box::new(ChunkedInference::new(FailModel))),
            _ => Ok(Box::new(ChunkedInference::new(CountingModel {
                calls: Arc::clone(&self.cpu_calls),
                flag: Arc::clone(&self.cpu_flag),
                cancel_at: self.cpu_cancel_at,
            }))),
        }
    }
}

/// One restore through the device layer with a resume request.
fn run_on_request(
    opener: &DeviceOpener,
    requested: Device,
    channels: &[Vec<f32>],
    settings: &RestoreSettings,
    request: &ResumeRequest,
    flag: &AtomicBool,
) -> (RestoreOutcome, usize, bool) {
    let chosen = settings.clone();
    let mut fell_back = false;
    let report = restore_on_device_with_resume(
        opener,
        requested,
        channels,
        &move |_| Ok(chosen.clone()),
        &mut |_| {},
        &mut |_| fell_back = true,
        flag,
        Some(request),
    )
    .expect("the device run must return a report");
    (
        report.outcome,
        opener.cpu_calls.load(Ordering::Relaxed),
        fell_back,
    )
}

#[test]
fn gpu_failure_then_cpu_chunks_restart_cleanly_and_never_mix() {
    let dir = TempDir::new("melomae-resume-gpufail");
    let channels = stereo();
    let settings = settings(22_050, 4_410, 2_205);
    let expected = reference(&channels[..1], &settings);
    let file = dir.join("gpu-fail.bin");
    let request = ResumeRequest {
        file: file.clone(),
        input_sha256: "input-hash".to_string(),
        parts: ResumeParts {
            model_sha256: "model-hash".to_string(),
            ort_version: "1.31.1".to_string(),
            ep_options: "cuda".to_string(),
        },
        threads: 8,
        sample_rate: 44_100,
    };

    // Run 1: the GPU fails, the CPU stores chunks 0 and 1, then the stop lands.
    let flag1 = Arc::new(AtomicBool::new(false));
    let opener1 = DeviceOpener {
        cpu_calls: Arc::new(AtomicUsize::new(0)),
        cpu_flag: Arc::clone(&flag1),
        cpu_cancel_at: Some(2),
    };
    let (outcome1, calls1, fell1) = run_on_request(
        &opener1,
        Device::Gpu,
        &channels[..1],
        &settings,
        &request,
        &flag1,
    );
    assert!(fell1, "run 1 must fall back to the CPU");
    assert_eq!(
        calls1, 3,
        "the CPU called for chunks 0, 1, and the stopped 2"
    );
    assert!(
        matches!(outcome1, RestoreOutcome::Cancelled),
        "run 1 ends cancelled, with CPU chunks stored"
    );
    let saved = fs::read(&file).expect("run 1 leaves the CPU resume file");

    // Run 2a: a restart that asks for the CPU resumes the stored CPU chunks.
    let cpu_file = dir.join("cpu-restart.bin");
    fs::write(&cpu_file, &saved).expect("copy the CPU resume file");
    let mut cpu_request = request.clone();
    cpu_request.file = cpu_file;
    let flag2 = AtomicBool::new(false);
    let opener2 = DeviceOpener {
        cpu_calls: Arc::new(AtomicUsize::new(0)),
        cpu_flag: Arc::new(AtomicBool::new(false)),
        cpu_cancel_at: None,
    };
    let (outcome2, calls2, _) = run_on_request(
        &opener2,
        Device::Cpu,
        &channels[..1],
        &settings,
        &cpu_request,
        &flag2,
    );
    assert_eq!(calls2, 3, "the CPU restart replays chunks 0 and 1");
    match outcome2 {
        RestoreOutcome::Complete(done) => assert_bits_eq(&done, &expected),
        RestoreOutcome::Cancelled => panic!("the CPU restart must complete"),
    }

    // Run 2b: a restart that asks for the GPU again loses the CPU chunks. The GPU
    // attempt rewrites the header for its device, so the CPU attempt starts at zero.
    // Mixed chunks never reach the blend: every chunk calls a model in this run.
    let flag3 = AtomicBool::new(false);
    let opener3 = DeviceOpener {
        cpu_calls: Arc::new(AtomicUsize::new(0)),
        cpu_flag: Arc::new(AtomicBool::new(false)),
        cpu_cancel_at: None,
    };
    let (outcome3, calls3, fell3) = run_on_request(
        &opener3,
        Device::Gpu,
        &channels[..1],
        &settings,
        &request,
        &flag3,
    );
    assert!(fell3, "run 2b must fall back to the CPU again");
    assert_eq!(
        calls3, 5,
        "the GPU restart starts at zero on the CPU, with no mixed chunks"
    );
    match outcome3 {
        RestoreOutcome::Complete(done) => assert_bits_eq(&done, &expected),
        RestoreOutcome::Cancelled => panic!("the GPU restart must complete"),
    }
}

#[test]
fn little_memory_change_keeps_the_recorded_chunk_until_the_choice_drops() {
    let dir = TempDir::new("melomae-resume-little-memory");
    // One channel of 600 000 samples. A 12 second chunk with a 1 second overlap
    // makes two chunks, so a stop in the second call stores the first chunk.
    let channels = vec![(0..600_000)
        .map(|i| i as f32 / 600_000.0 - 0.5)
        .collect::<Vec<f32>>()];
    let recorded = settings(12 * 44_100, 44_100, 44_100);
    let (_, saved) = partial_file(&dir, "little", &channels, &recorded, 1);

    let shape = FileShape {
        frames: 600_000,
        channels: 1,
    };
    let reserve = file_reserve_bytes(shape);
    // The available memory whose half budget exactly fits the recorded 12 seconds.
    let exact = 2 * (reserve + predicted_peak_bytes(12));

    // A little more free memory (1 KiB) leaves the choice at 12 seconds. The
    // recorded chunk stands, and the restart replays the stored chunk.
    let kept_choice = choose_chunk(exact + 1024, shape).expect("the kept case fits");
    assert_eq!(
        kept_choice.chunk_seconds, 12,
        "the choice holds at a little more"
    );
    let kept_file = dir.join("kept.bin");
    fs::write(&kept_file, &saved).expect("copy the saved resume file");
    let kept_settings = settings(kept_choice.chunk_seconds as usize * 44_100, 44_100, 44_100);
    let kept = run_with(&channels, &kept_settings, Some(&context(&kept_file)), None);
    assert_eq!(kept.calls, 1, "only the second chunk calls the model");

    // One byte less free memory drops the half budget below the 12 second peak, so
    // the choice falls to 11 seconds. The recorded chunk no longer fits, and the
    // restart starts the file again (ticket scope 4). Both chunks call the model.
    let dropped_choice = choose_chunk(exact - 1, shape).expect("the dropped case fits");
    assert_eq!(
        dropped_choice.chunk_seconds, 11,
        "one byte drops the choice a second"
    );
    let dropped_file = dir.join("dropped.bin");
    fs::write(&dropped_file, &saved).expect("copy the saved resume file");
    let dropped_settings = settings(
        dropped_choice.chunk_seconds as usize * 44_100,
        44_100,
        44_100,
    );
    let dropped = run_with(
        &channels,
        &dropped_settings,
        Some(&context(&dropped_file)),
        None,
    );
    assert_eq!(
        dropped.calls, 2,
        "the smaller choice restarts the file at zero"
    );
    let expected = reference(&channels, &dropped_settings);
    assert_bits_eq(
        &dropped.channels.expect("the dropped run completes"),
        &expected,
    );
}
