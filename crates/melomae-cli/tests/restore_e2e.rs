//! End-to-end tests for `melomae-cli restore`, through the real binary.
//!
//! The tests reuse the core test builders (`setup` and `common`) so the fixtures are
//! built the same way everywhere: synthesized in Rust, encoded with the pinned ffmpeg,
//! and removed when the test ends. Apollo is the committed task 01 model and ONNX
//! Runtime is the fetched pinned release, so these tests fail, and do not skip, when
//! either is missing.

#[path = "../../melomae-core/tests/common/mod.rs"]
mod common;
#[path = "../../melomae-core/tests/setup/mod.rs"]
mod setup;

use std::env;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use melomae_core::decode::decode_file;
use melomae_core::inference::{chunk_offsets, SAMPLE_RATE};

use common::{max_abs_diff, sine, write_wav_f32};
use setup::TempDir;

/// The SRS §12.1 parity limit on the maximum absolute difference.
const MAX_ABS_LIMIT: f32 = 1e-3;

/// The SRS §12.1 parity limit on the root-mean-square error.
const RMSE_LIMIT: f64 = 1e-4;

/// The fixed chunk every restore test in this binary runs with, in seconds.
///
/// A fixed chunk keeps the free-memory chooser out of the tests: a run holds the same
/// memory on a loaded machine as on an idle one (task 46). 6 s is the core parity
/// setting, and it peaks at about 4.5 GB per CLI.
const TEST_CHUNK_SECONDS: &str = "6";

/// The repository root, from the CLI crate's manifest directory.
fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("the crate is two levels below the repository root")
        .to_path_buf()
}

/// The committed task 01 Apollo ONNX model.
fn model_path() -> PathBuf {
    repo_root().join("models").join("apollo.onnx")
}

/// The CLI binary under test.
fn cli() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_melomae-cli"))
}

/// Stop with `git lfs pull` guidance when a committed file is missing or is an LFS pointer.
fn require_lfs(path: &Path) {
    let bytes = std::fs::read(path).unwrap_or_else(|error| {
        panic!(
            "cannot read {} ({error}). Run: git lfs pull",
            path.display()
        )
    });
    assert!(
        !bytes.starts_with(b"version https://git-lfs.github.com/spec/v1"),
        "{} is a Git LFS pointer, not the data. Run: git lfs pull",
        path.display()
    );
}

/// Hold the one heavy restore at a time.
///
/// The lock keeps one model run at a time in this binary. The longest case is
/// the 17 s golden chunk. It peaks at about 9.9 GB. A second restore beside it
/// can exhaust the memory of the machine. Every run in this binary passes a
/// fixed chunk, so no chooser runs here. The reason for the lock is the memory
/// headroom.
fn engine_lock() -> MutexGuard<'static, ()> {
    static ENGINE: Mutex<()> = Mutex::new(());
    ENGINE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The peak working set of another process, in bytes.
///
/// This is `PeakWorkingSetSize`, the counter task 05 read in-process, read through
/// `K32GetProcessMemoryInfo` for the child. A failed read returns 0, so the caller keeps
/// the highest value it saw.
#[cfg(windows)]
fn process_peak_working_set_bytes(pid: u32) -> u64 {
    use std::mem;

    #[repr(C)]
    #[allow(dead_code, non_snake_case)]
    struct ProcessMemoryCounters {
        cb: u32,
        PageFaultCount: u32,
        PeakWorkingSetSize: usize,
        WorkingSetSize: usize,
        QuotaPeakPagedPoolUsage: usize,
        QuotaPagedPoolUsage: usize,
        QuotaPeakNonPagedPoolUsage: usize,
        QuotaNonPagedPoolUsage: usize,
        PagefileUsage: usize,
        PeakPagefileUsage: usize,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut core::ffi::c_void;
        fn K32GetProcessMemoryInfo(
            process: *mut core::ffi::c_void,
            counters: *mut ProcessMemoryCounters,
            size: u32,
        ) -> i32;
        fn CloseHandle(handle: *mut core::ffi::c_void) -> i32;
    }

    /// `PROCESS_QUERY_LIMITED_INFORMATION` and `PROCESS_VM_READ`, the access
    /// `GetProcessMemoryInfo` needs.
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const PROCESS_VM_READ: u32 = 0x0010;

    let handle =
        unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ, 0, pid) };
    if handle.is_null() {
        return 0;
    }
    let mut counters: ProcessMemoryCounters = unsafe { mem::zeroed() };
    counters.cb = mem::size_of::<ProcessMemoryCounters>() as u32;
    let ok = unsafe { K32GetProcessMemoryInfo(handle, &mut counters, counters.cb) };
    unsafe { CloseHandle(handle) };
    if ok == 0 {
        0
    } else {
        counters.PeakWorkingSetSize as u64
    }
}

/// See the Windows branch. The peak resident set of the child, in bytes.
#[cfg(not(windows))]
fn process_peak_working_set_bytes(pid: u32) -> u64 {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default();
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmHWM:") {
            if let Ok(kib) = rest.split_whitespace().next().unwrap_or("0").parse::<u64>() {
                return kib * 1024;
            }
        }
    }
    0
}

/// The first integer after `marker` in `text`.
fn number_after(text: &str, marker: &str) -> Option<u64> {
    let rest = &text[text.find(marker)? + marker.len()..];
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// The predicted total in a `chunk budget:` line: the reserve plus the peak.
///
/// The whole-process peak holds the whole-file reserve, so the prediction it
/// faces is the total, not the inference peak alone (ticket 61).
fn predicted_total_from_budget_line(budget_line: &str) -> u64 {
    number_after(budget_line, "total ").unwrap_or(0)
}

/// The peak error in percent against the predicted total.
///
/// A zero prediction gives NaN, as the printed line has always shown.
fn peak_error_percent(peak_bytes: u64, predicted_total_bytes: u64) -> f64 {
    if predicted_total_bytes == 0 {
        f64::NAN
    } else {
        (peak_bytes as f64 - predicted_total_bytes as f64) / predicted_total_bytes as f64 * 100.0
    }
}

/// Ticket 61: the printed error compares whole-process peak with predicted total.
///
/// The sample line carries the task B-070 numbers for the 240 s stereo input.
/// The reserve is 254016000 bytes. The old parse took the inference peak
/// 4538515797 bytes as the prediction and printed an error about 5.6% high.
#[test]
fn predicted_total_and_peak_error_compare_like_numbers() {
    let line = "melomae-cli: chunk budget: chunk 6s: reserve 254016000 bytes, \
                predicted inference peak 4538515797 bytes for the 6 s chunk, \
                total 4792531797 bytes, budget 0 bytes, available 0 bytes, \
                fixed by --chunk-seconds";
    let predicted_total = predicted_total_from_budget_line(line);
    assert_eq!(
        predicted_total, 4_792_531_797,
        "the prediction must be the total, reserve plus inference peak"
    );
    let peak = 4_752_982_016u64;
    let error = peak_error_percent(peak, predicted_total);
    let want = (peak as f64 - predicted_total as f64) / predicted_total as f64 * 100.0;
    assert!(
        (error - want).abs() < 1e-9,
        "the error must divide by the predicted total: {error}"
    );
    assert!(
        error.abs() < 1.0,
        "the corrected error is about -0.83%, not the old 4.73%: {error}"
    );
    assert!(peak_error_percent(peak, 0).is_nan());
    assert_eq!(predicted_total_from_budget_line("no budget line"), 0);
}

/// Run `melomae-cli restore` at the fixed test chunk, with explicit model and runtime paths.
fn run_restore(input: &Path, output: &Path, format: &str) -> Output {
    run_restore_at_chunk(input, output, format, TEST_CHUNK_SECONDS)
}

/// Run `melomae-cli restore` at a fixed chunk length, with explicit model and runtime paths.
fn run_restore_at_chunk(input: &Path, output: &Path, format: &str, seconds: &str) -> Output {
    Command::new(cli())
        .arg("restore")
        .arg(input)
        .arg(output)
        .args(["--format", format, "--device", "cpu"])
        .args(["--chunk-seconds", seconds])
        .arg("--model")
        .arg(model_path())
        .arg("--onnxruntime")
        .arg(setup::ort_library())
        .output()
        .expect("run the CLI")
}

/// Assert that a CLI run succeeded, with its stderr in the failure message.
fn assert_success(output: &Output) {
    assert!(
        output.status.success(),
        "the restore failed with {}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Build `tiles` copies of the committed 6 s parity input, keeping the first `channels` channels,
/// as one WAV in the temp dir.
fn build_tiled_input(dir: &TempDir, tiles: usize, channels: usize, name: &str) -> PathBuf {
    let source_path = repo_root()
        .join("tools")
        .join("parity")
        .join("input_wav.wav");
    let source = decode_file(&source_path).expect("decode the committed input WAV");
    let tiled: Vec<Vec<f32>> = source
        .channels()
        .iter()
        .take(channels)
        .map(|channel| {
            let mut out = Vec::with_capacity(channel.len() * tiles);
            for _ in 0..tiles {
                out.extend_from_slice(channel);
            }
            out
        })
        .collect();
    let path = dir.join(name);
    write_wav_f32(&path, SAMPLE_RATE, &tiled);
    path
}

/// The root-mean-square error between two equally long buffers.
fn rmse(a: &[f32], b: &[f32]) -> f64 {
    assert_eq!(a.len(), b.len(), "buffers must be the same length");
    let sum: f64 = a
        .iter()
        .zip(b)
        .map(|(x, y)| {
            let diff = f64::from(*x) - f64::from(*y);
            diff * diff
        })
        .sum();
    (sum / a.len() as f64).sqrt()
}

/// Parse a `chunk n/m elapsed S.Ss` line into `(n, m)`.
fn parse_progress(line: &str) -> (usize, usize) {
    let parts: Vec<&str> = line.split_whitespace().collect();
    assert_eq!(parts[0], "chunk", "progress line: {line}");
    assert_eq!(parts[2], "elapsed", "progress line: {line}");
    assert!(parts[3].ends_with('s'), "progress line: {line}");
    split_pair(parts[1])
}

/// Split a `a/b` progress token.
fn split_pair(token: &str) -> (usize, usize) {
    let (a, b) = token.split_once('/').expect("a/b progress token");
    (
        a.parse().expect("the numerator is a number"),
        b.parse().expect("the denominator is a number"),
    )
}

/// Test-first plan item 1: every task 03 fixture restores, and each output decodes.
#[test]
fn e2e_restore_each_task03_fixture_decodes() {
    require_lfs(&model_path());
    let _engine = engine_lock();
    let fixtures = setup::Fixtures::build();
    for (name, _rate, channels) in setup::INPUTS {
        let input = fixtures.path(name);
        let output = fixtures.path(&format!("restored-{name}.flac"));
        let result = run_restore(&input, &output, "flac");
        assert_success(&result);
        let decoded = decode_file(&output)
            .unwrap_or_else(|error| panic!("decode the restored {name}: {error}"));
        assert_eq!(decoded.sample_rate(), SAMPLE_RATE, "{name}");
        assert_eq!(decoded.channel_count(), *channels, "{name}");
        assert!(decoded.frames() > 0, "{name}: the output must hold audio");
    }
}

/// Test-first plan item 2: the 44.1 kHz WAV output matches the task 04 golden within
/// the §12.1 tolerances at fixed chunk settings.
///
/// Task 36 scope 3: the chunk is fixed, so free memory cannot move it, and the 17 s chunk
/// that failed on 2026-10-14 runs beside the golden's 6 s.
#[test]
fn e2e_restore_wav_matches_golden() {
    let input_path = repo_root()
        .join("tools")
        .join("parity")
        .join("input_wav.wav");
    let golden_path = repo_root().join("tools").join("parity").join("golden.wav");
    require_lfs(&input_path);
    require_lfs(&golden_path);
    require_lfs(&model_path());

    let _engine = engine_lock();
    let dir = TempDir::new("melomae-cli-golden");
    let input = build_tiled_input(&dir, 3, 2, "input_18s.wav");

    for chunk in ["6", "17"] {
        let output = dir.join(&format!("restored-{chunk}s.wav"));
        let result = run_restore_at_chunk(&input, &output, "wav", chunk);
        assert_success(&result);

        let restored = decode_file(&output).expect("decode the restored WAV");
        let golden = decode_file(&golden_path).expect("decode the golden");
        assert_eq!(restored.sample_rate(), SAMPLE_RATE);
        assert_eq!(restored.channel_count(), golden.channel_count());
        for (channel, (got, want)) in restored
            .channels()
            .iter()
            .zip(golden.channels())
            .enumerate()
        {
            assert_eq!(got.len(), want.len(), "channel {channel} length");
            // The stock golden holds the degraded edges at the file ends.
            // The mirror repair changes the first and last half second on
            // purpose.
            let end = SAMPLE_RATE as usize / 2;
            let got = &got[end..got.len() - end];
            let want = &want[end..want.len() - end];
            let max_abs = max_abs_diff(got, want);
            let error = rmse(got, want);
            println!(
                "{chunk} s chunk, channel {channel}: max abs {max_abs:.6e}, RMSE {error:.6e}, \
                 limits {MAX_ABS_LIMIT:.0e} and {RMSE_LIMIT:.0e}"
            );
            assert!(
                max_abs <= MAX_ABS_LIMIT,
                "{chunk} s chunk, channel {channel} max abs {max_abs:e} exceeds {MAX_ABS_LIMIT:e}"
            );
            assert!(
                error <= RMSE_LIMIT,
                "{chunk} s chunk, channel {channel} RMSE {error:e} exceeds {RMSE_LIMIT:e}"
            );
        }
    }
}

/// Scope item 2: one progress line per temporal chunk, on stderr, naming the chunk index, the
/// chunk count, and the elapsed time. Stdout stays empty.
///
/// The input is 18 s, three tiles of the 6 s parity input, so the fixed 6 s chunk runs more
/// than one chunk on any machine. The expected line count is computed from the decoded frame
/// count, the fixed chunk, and the core `chunk_offsets` helper, not read from the output's own
/// denominator. Both a mono and a stereo input are checked.
#[test]
fn e2e_restore_reports_one_progress_line_per_chunk() {
    require_lfs(&model_path());
    let _engine = engine_lock();
    for (channels, name) in [(1usize, "input_18s_mono.wav"), (2, "input_18s_stereo.wav")] {
        let dir = TempDir::new("melomae-cli-progress");
        let input = build_tiled_input(&dir, 3, channels, name);
        let output = dir.join("restored.flac");

        let result = run_restore(&input, &output, "flac");
        assert_success(&result);
        assert!(
            result.stdout.is_empty(),
            "progress goes to stderr, so stdout stays empty: {:?}",
            String::from_utf8_lossy(&result.stdout)
        );

        let stderr = String::from_utf8_lossy(&result.stderr);
        let lines: Vec<&str> = stderr
            .lines()
            .filter(|line| line.starts_with("chunk "))
            .collect();
        assert!(
            !lines.is_empty(),
            "the restore must report progress: {stderr}"
        );

        // The chunk the run used, from the budget line, and the expected chunk count.
        let budget = stderr
            .lines()
            .find(|line| line.contains("chunk budget"))
            .unwrap_or_default();
        let chunk_seconds =
            number_after(budget, "chunk budget: chunk ").expect("the budget line names the chunk");
        let decoded = decode_file(&input).expect("decode the input");
        let chunk = (chunk_seconds as f64 * f64::from(SAMPLE_RATE)).round_ties_even() as usize;
        let overlap = SAMPLE_RATE as usize;
        let expected = chunk_offsets(decoded.frames(), chunk, overlap).len();
        assert!(
            expected > 1,
            "the fixture must take more than one chunk: {channels} channels"
        );

        assert_eq!(
            lines.len(),
            expected,
            "one line per temporal chunk for {channels} channels: {stderr}"
        );
        let indices: Vec<usize> = lines.iter().map(|line| parse_progress(line).0).collect();
        assert_eq!(
            indices,
            (1..=expected).collect::<Vec<_>>(),
            "the chunk index must run 1..=m in order for {channels} channels: {stderr}"
        );
        for line in &lines {
            assert_eq!(parse_progress(line).1, expected, "{line}");
        }
    }
}

/// Task 08: `--device gpu` with no working GPU provider is the CPU fallback, not a usage error.
///
/// The run is given the pinned CPU-only ONNX Runtime, so no GPU execution provider can start on
/// any machine, and the run is deterministic. It must exit 0, print the fallback and the device
/// that ran on stderr, and write an output that decodes.
#[test]
fn e2e_restore_device_gpu_falls_back_to_cpu() {
    require_lfs(&model_path());
    let _engine = engine_lock();
    let dir = TempDir::new("melomae-cli-gpu-fallback");
    let frames = SAMPLE_RATE as usize;
    let input = dir.join("tone.wav");
    write_wav_f32(
        &input,
        SAMPLE_RATE,
        &[sine(SAMPLE_RATE, 220.0, 0.4, frames)],
    );
    let output = dir.join("restored.flac");

    let result = Command::new(cli())
        .arg("restore")
        .arg(&input)
        .arg(&output)
        .args(["--format", "flac", "--device", "gpu"])
        .args(["--chunk-seconds", TEST_CHUNK_SECONDS])
        .arg("--model")
        .arg(model_path())
        .arg("--onnxruntime")
        .arg(setup::ort_library())
        .output()
        .expect("run the CLI");
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(
        result.status.success(),
        "a `--device gpu` run without a working GPU must exit 0, got {}\n{stderr}",
        result.status
    );
    assert!(
        stderr.contains("falling back to the CPU"),
        "the fallback must be reported on stderr: {stderr}"
    );
    assert!(
        stderr.contains("ran on device cpu"),
        "the device that ran must be reported on stderr: {stderr}"
    );
    let decoded = decode_file(&output).expect("decode the restored output");
    assert_eq!(decoded.sample_rate(), SAMPLE_RATE);
    assert_eq!(decoded.channel_count(), 1);
    assert!(decoded.frames() > 0, "the output must hold audio");
}

/// Acceptance item 1: a four-minute input restores on the CPU.
///
/// It runs the real model for minutes and uses several GB, so it is ignored by default.
/// Run it while holding the gate slot (`cargo test --release -p melomae-cli -- --ignored`).
/// The printed line carries the wall time, the end-to-end RTF, the fixed chunk, the
/// predicted total memory of that chunk, and the process peak, read the way task 05 read it
/// (`PeakWorkingSetSize`). The chunk is fixed at 6 s, so the printed RTF is not a
/// shipping-chunk check of SRS §12.2 (ticket B-070).
#[test]
#[ignore = "runs the real model for minutes and several GB; run in the gate slot"]
fn e2e_restore_four_minutes_on_cpu() {
    require_lfs(&model_path());
    let _engine = engine_lock();
    let dir = TempDir::new("melomae-cli-four-minute");
    let input = build_tiled_input(&dir, 40, 2, "input_240s.wav");
    let output = dir.join("restored.flac");

    let mut command = Command::new(cli());
    command
        .arg("restore")
        .arg(&input)
        .arg(&output)
        .args(["--format", "flac", "--device", "cpu"])
        .args(["--chunk-seconds", TEST_CHUNK_SECONDS])
        .arg("--model")
        .arg(model_path())
        .arg("--onnxruntime")
        .arg(setup::ort_library())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut child = command.spawn().expect("spawn the CLI");
    let pid = child.id();

    // Sample the child's peak working set until it exits.
    let started = Instant::now();
    let mut peak = 0u64;
    let status = loop {
        if let Some(status) = child.try_wait().expect("poll the CLI") {
            break status;
        }
        peak = peak.max(process_peak_working_set_bytes(pid));
        thread::sleep(Duration::from_millis(200));
    };
    let elapsed = started.elapsed();

    let mut stderr = String::new();
    if let Some(mut pipe) = child.stderr.take() {
        let _ = pipe.read_to_string(&mut stderr);
    }
    assert!(
        status.success(),
        "the four-minute restore failed with {status}\n{stderr}"
    );

    let budget = stderr
        .lines()
        .find(|line| line.contains("chunk budget"))
        .unwrap_or_default();
    let chunk = number_after(budget, "chunk budget: chunk ").unwrap_or(0);
    let predicted_total = predicted_total_from_budget_line(budget);
    let audio_seconds = 40.0 * 6.0;
    let error_percent = peak_error_percent(peak, predicted_total);
    println!(
        "four-minute restore: wall {:.1}s, audio {audio_seconds}s, end-to-end RTF {:.4}, \
         chunk {chunk}s, predicted total {predicted_total} bytes, peak {peak} bytes, \
         error {error_percent:.2}%, SRS §12.2 baseline torch CPU RTF 2.70",
        elapsed.as_secs_f64(),
        elapsed.as_secs_f64() / audio_seconds
    );

    let decoded = decode_file(&output).expect("decode the restored FLAC");
    assert_eq!(decoded.sample_rate(), SAMPLE_RATE);
    assert_eq!(decoded.channel_count(), 2);
    let expected = (f64::from(SAMPLE_RATE) * audio_seconds).round() as usize;
    assert!(
        decoded.frames().abs_diff(expected) <= (SAMPLE_RATE as usize / 1000) * 10,
        "the four-minute output length {} is off {expected}",
        decoded.frames()
    );
}

/// SRS §7.4 requires the job to report how many samples it clamped. An over-range
/// input restores with samples outside +/-1.0, so the FLAC run must print the actual count on
/// stderr. The WAV output carries the restored floats exactly, so its count is the reference for
/// the FLAC count; neither format writes to stdout.
#[test]
fn e2e_restore_reports_the_flac_clamp_count() {
    require_lfs(&model_path());
    let _engine = engine_lock();
    let dir = TempDir::new("melomae-cli-clamp");
    // A finite tone at amplitude 10.0, so the model output exceeds +/-1.0
    // after restoration.
    let frames = SAMPLE_RATE as usize;
    let input = dir.join("loud.wav");
    write_wav_f32(
        &input,
        SAMPLE_RATE,
        &[sine(SAMPLE_RATE, 220.0, 10.0, frames)],
    );

    // The WAV output keeps the floats, so count the restored samples outside +/-1.0.
    let wav = dir.join("restored.wav");
    let wav_result = run_restore(&input, &wav, "wav");
    assert_success(&wav_result);
    assert!(wav_result.stdout.is_empty(), "stdout stays empty");
    let restored = decode_file(&wav).expect("decode the restored WAV");
    let outside = restored
        .channels()
        .iter()
        .flat_map(|channel| channel.iter())
        .filter(|sample| !(-1.0..=1.0).contains(&**sample))
        .count();
    assert!(
        outside > 0,
        "the loud fixture must restore samples outside +/-1.0"
    );

    // The FLAC run reports the same count.
    let flac = dir.join("restored.flac");
    let flac_result = run_restore(&input, &flac, "flac");
    assert_success(&flac_result);
    assert!(flac_result.stdout.is_empty(), "stdout stays empty");
    let stderr = String::from_utf8_lossy(&flac_result.stderr);
    let reported = number_after(&stderr, "clamped ")
        .unwrap_or_else(|| panic!("the FLAC run must report the clamped sample count: {stderr}"));
    assert_eq!(
        reported as usize, outside,
        "the FLAC clamp count must be the actual count: {stderr}"
    );
}
