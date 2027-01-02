//! The compare player core (task 23, Rust part).
//!
//! A null sink records every block the render core produces. No test in this file needs a sound
//! device. The one real-device smoke test at the end is ignored and plays silence buffers only.

mod common;
mod setup;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// A counting allocator for the allocation tests. It counts only on a thread that enabled
/// it, so parallel tests on other threads stay invisible to the count.
struct CountingAllocator;

thread_local! {
    static COUNTING_ENABLED: Cell<bool> = const { Cell::new(false) };
}

static ALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);
static ALLOC_CURRENT: AtomicUsize = AtomicUsize::new(0);
static ALLOC_PEAK: AtomicUsize = AtomicUsize::new(0);
static ALLOC_REALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);

fn counting_on() -> bool {
    COUNTING_ENABLED
        .try_with(|cell| cell.get())
        .unwrap_or(false)
}

fn prime_counting() {
    let _ = counting_on();
}

static COUNTING_LOCK: Mutex<()> = Mutex::new(());

thread_local! {
    static COUNTING_GUARD: std::cell::RefCell<Option<std::sync::MutexGuard<'static, ()>>> =
        const { std::cell::RefCell::new(None) };
}

/// Hold the counting lock for one counting window. The counters are global, so two
/// counting tests on different threads would otherwise add their allocations into
/// each other's windows.
fn lock_counting() {
    let held = COUNTING_GUARD.with(|slot| slot.borrow().is_some());
    if !held {
        let guard = COUNTING_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        COUNTING_GUARD.with(|slot| *slot.borrow_mut() = Some(guard));
    }
}

fn unlock_counting() {
    COUNTING_GUARD.with(|slot| slot.borrow_mut().take());
}

fn reset_counters() {
    lock_counting();
    ALLOC_COUNT.store(0, Ordering::Relaxed);
    ALLOC_CURRENT.store(0, Ordering::Relaxed);
    ALLOC_PEAK.store(0, Ordering::Relaxed);
    ALLOC_REALLOC_COUNT.store(0, Ordering::Relaxed);
}

fn set_counting(on: bool) {
    if on {
        lock_counting();
        COUNTING_ENABLED.with(|cell| cell.set(on));
    } else {
        COUNTING_ENABLED.with(|cell| cell.set(on));
        unlock_counting();
    }
}

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if counting_on() {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            let now = ALLOC_CURRENT.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
            ALLOC_PEAK.fetch_max(now, Ordering::Relaxed);
        }
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if counting_on() {
            // An allocation made before the counting started frees inside the window.
            // Saturate so its free cannot wrap the counter.
            let size = layout.size();
            ALLOC_CURRENT
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
                    Some(current.saturating_sub(size))
                })
                .ok();
        }
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if !counting_on() {
            return unsafe { System.realloc(ptr, layout, new_size) };
        }
        ALLOC_REALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        let Ok(new_layout) = Layout::from_size_align(new_size, layout.align()) else {
            return std::ptr::null_mut();
        };
        let new_ptr = unsafe { self.alloc(new_layout) };
        if new_ptr.is_null() {
            return new_ptr;
        }
        unsafe {
            std::ptr::copy_nonoverlapping(ptr, new_ptr, layout.size().min(new_size));
            self.dealloc(ptr, layout);
        }
        new_ptr
    }
}

#[global_allocator]
static GLOBAL: CountingAllocator = CountingAllocator;

use melomae_core::decode::{
    decode_file, decode_file_with_sha256, decode_file_with_sha256_and_cancel, AudioBuffer,
    DecodeErrorKind, TARGET_SAMPLE_RATE,
};
use melomae_core::encode::{encode, EncodeResult, OutputFormat};
use melomae_core::playback::{
    integrated_loudness, loudness_match, BufferOptions, EngineCore, LoadError, LoadRequest,
    LoadStage, Session, State, VersionId,
};

use common::{rms, sine, write_wav_f32};
use setup::{ffmpeg, TempDir};

/// A sink that records what the render core hands it, block by block.
#[derive(Default)]
struct NullSink {
    samples: Mutex<Vec<f32>>,
}

impl NullSink {
    fn push(&self, block: &[f32]) {
        self.samples.lock().unwrap().extend_from_slice(block);
    }

    fn take(&self) -> Vec<f32> {
        std::mem::take(&mut *self.samples.lock().unwrap())
    }
}

/// Render `frames` device frames through the null sink and return only the new samples.
fn render_frames(
    engine: &mut EngineCore,
    sink: &NullSink,
    frames: usize,
    channels: usize,
) -> Vec<f32> {
    let mut left = frames;
    while left > 0 {
        let now = left.min(512);
        let mut block = vec![0f32; now * channels];
        engine.render(&mut block);
        sink.push(&block);
        left -= now;
    }
    sink.take()
}

/// A stereo buffer of one constant value per channel.
fn dc_stereo(left: f32, right: f32, frames: usize) -> AudioBuffer {
    AudioBuffer::new(
        TARGET_SAMPLE_RATE,
        vec![vec![left; frames], vec![right; frames]],
    )
}

/// A stereo sine buffer at 44.1 kHz.
fn sine_stereo(frequency: f64, amplitude: f64, frames: usize) -> AudioBuffer {
    let signal = sine(TARGET_SAMPLE_RATE, frequency, amplitude, frames);
    AudioBuffer::new(TARGET_SAMPLE_RATE, vec![signal.clone(), signal])
}

/// Deterministic broadband noise, so a cross-correlation has one sharp peak.
fn noise_stereo(frames: usize, seed: u64) -> AudioBuffer {
    let mut state = seed;
    let mut next = move || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((state >> 40) as f32 / (1u32 << 24) as f32) - 0.5
    };
    let left: Vec<f32> = (0..frames).map(|_| next() * 0.8).collect();
    let right: Vec<f32> = (0..frames).map(|_| next() * 0.8).collect();
    AudioBuffer::new(TARGET_SAMPLE_RATE, vec![left, right])
}

/// The largest step between two neighbouring samples.
fn max_step(samples: &[f32]) -> f32 {
    samples
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).abs())
        .fold(0.0, f32::max)
}

/// The lag of `test` against `reference` on channel 0, by cross-correlation over `segment`.
fn best_lag(reference: &[f32], test: &[f32], segment: usize, search: i64) -> i64 {
    let mut best_lag = 0i64;
    let mut best_value = f64::NEG_INFINITY;
    for lag in -search..=search {
        let mut acc = 0.0f64;
        for (frame, reference_sample) in reference.iter().enumerate().take(segment) {
            let test_index = frame as i64 + lag;
            if test_index < 0 || test_index as usize >= test.len() {
                continue;
            }
            acc += f64::from(*reference_sample) * f64::from(test[test_index as usize]);
        }
        if acc > best_value {
            best_value = acc;
            best_lag = lag;
        }
    }
    best_lag
}

/// The SHA-256 of a file, through the decode path that records it.
fn sha256_of(path: &Path) -> String {
    decode_file_with_sha256(path)
        .map(|(_, hash)| hash)
        .unwrap_or_else(|error| panic!("hash {path:?}: {error}"))
}

#[test]
fn a_switch_keeps_the_sample_index_and_first_change_is_immediate() {
    let session = Session::from_buffers(
        dc_stereo(0.8, 0.8, 44_100),
        dc_stereo(-0.8, -0.8, 44_100),
        BufferOptions::default(),
    )
    .expect("build the session");
    let sink = NullSink::default();
    let mut engine = session.engine_for(TARGET_SAMPLE_RATE, 2);
    session.play().expect("play");
    let settled = render_frames(&mut engine, &sink, 2_000, 2);
    assert!(
        (settled[settled.len() - 1] - 0.8).abs() < 1e-4,
        "version A must settle"
    );

    let at_switch = session.state().position_frames;
    session.switch_to(VersionId::B);
    // The switch itself reads the same index. It must not move the position.
    assert_eq!(session.state().position_frames, at_switch);

    let start = Instant::now();
    let after = render_frames(&mut engine, &sink, 512, 2);
    let elapsed = start.elapsed();
    let first_changed = after
        .iter()
        .position(|sample| (*sample - 0.8).abs() > 1e-6)
        .expect("the first block after the switch must already change");
    let changed_ms = (first_changed / 2) as f64 * 1000.0 / f64::from(TARGET_SAMPLE_RATE);
    eprintln!("switch first changed frame {first_changed}, call {elapsed:?}");
    assert!(
        changed_ms <= 50.0 && elapsed.as_millis() <= 50,
        "first change at {changed_ms} ms of audio, call took {elapsed:?}"
    );

    let done = render_frames(&mut engine, &sink, 2_000, 2);
    assert!(
        (done[done.len() - 1] + 0.8).abs() < 1e-4,
        "version B must take over at the same index"
    );
}

#[test]
fn a_seek_ramps_instead_of_jumping() {
    let mut plane = vec![0.9f32; 44_100];
    plane.extend(vec![-0.9f32; 44_100]);
    let signal = AudioBuffer::new(TARGET_SAMPLE_RATE, vec![plane.clone(), plane]);
    let session = Session::from_buffers(signal.clone(), signal, BufferOptions::default())
        .expect("build the session");
    let sink = NullSink::default();
    let mut engine = session.engine_for(TARGET_SAMPLE_RATE, 2);
    session.play().expect("play");
    let before_seek = render_frames(&mut engine, &sink, 2_000, 2);
    let last_before_seek = before_seek[before_seek.len() - 2];

    session.seek_to(60_000);
    let after = render_frames(&mut engine, &sink, 2_000, 2);
    eprintln!("seek largest step: {}", max_step(&after));
    assert!(
        (after[0] - last_before_seek).abs() < 0.05,
        "the first sample after a seek must stay near the last sample before it: {last_before_seek} then {}",
        after[0]
    );
    assert!(
        max_step(&after) < 0.05,
        "a seek must ramp, largest step was {}",
        max_step(&after)
    );
    assert!(
        (after[after.len() - 1] + 0.9).abs() < 1e-4,
        "the seek target must take over"
    );
    let position = session.state().position_frames;
    assert!(
        (62_000..=62_100).contains(&position),
        "position after the seek render: {position}"
    );
}

#[test]
fn a_pause_ramps_to_silence_and_resume_keeps_the_position() {
    let session = Session::from_buffers(
        dc_stereo(0.8, 0.8, 44_100 * 2),
        dc_stereo(0.8, 0.8, 44_100 * 2),
        BufferOptions::default(),
    )
    .expect("build the session");
    let sink = NullSink::default();
    let mut engine = session.engine_for(TARGET_SAMPLE_RATE, 2);
    session.play().expect("play");
    let before_pause = render_frames(&mut engine, &sink, 2_000, 2);
    let last_before_pause = before_pause[before_pause.len() - 2];
    let position_at_pause = session.state().position_frames;

    session.pause().expect("pause");
    assert_eq!(
        session.state().position_frames,
        position_at_pause,
        "the state position at the pause call"
    );
    let fading = render_frames(&mut engine, &sink, 2_000, 2);
    eprintln!("pause largest step: {}", max_step(&fading));
    assert!(
        (fading[0] - last_before_pause).abs() < 0.05,
        "the first sample after a pause must stay near the last sample before it"
    );
    assert!(max_step(&fading) < 0.05, "a pause must ramp down");
    assert_eq!(fading[fading.len() - 1], 0.0, "a pause must reach silence");
    let nonzero = fading.iter().filter(|sample| **sample != 0.0).count();
    assert!(
        (400..=460).contains(&nonzero),
        "a 5 ms pause ramp at 44.1 kHz stereo holds about 440 nonzero samples, got {nonzero}"
    );
    let left_samples: Vec<f32> = fading.iter().step_by(2).copied().collect();
    assert!(
        left_samples
            .windows(2)
            .all(|pair| pair[1] <= pair[0] + 1e-6),
        "the pause envelope must fall without a rise"
    );
    let at_pause = session.state().position_frames;
    assert_eq!(
        at_pause, position_at_pause,
        "the ramp must not move the position"
    );
    assert!(!session.state().playing);

    let silent = render_frames(&mut engine, &sink, 1_024, 2);
    assert!(silent.iter().all(|sample| *sample == 0.0));
    assert_eq!(
        session.state().position_frames,
        at_pause,
        "the position must freeze while paused"
    );

    session.play().expect("resume");
    let resumed = render_frames(&mut engine, &sink, 2_000, 2);
    assert!(
        (resumed[resumed.len() - 1] - 0.8).abs() < 1e-4,
        "resume must fade back in at the frozen position"
    );
    assert!(session.state().position_frames > at_pause);
}

#[test]
fn volume_matching_puts_the_negative_offset_on_the_louder_version_only() {
    let frames = TARGET_SAMPLE_RATE as usize * 3;
    let loud = sine_stereo(440.0, 0.5, frames);
    let quiet = sine_stereo(440.0, 0.25, frames);
    let matched = loudness_match(integrated_loudness(&loud), integrated_loudness(&quiet));
    assert!(
        matched.offset_db < -5.8 && matched.offset_db > -6.3,
        "offset for a 2:1 level pair: {}",
        matched.offset_db
    );
    assert!(
        (matched.gain_a - 0.5).abs() < 0.02,
        "the louder version is A here"
    );
    assert_eq!(matched.gain_b, 1.0, "the quieter version keeps unity gain");

    let session =
        Session::from_buffers(loud, quiet, BufferOptions::default()).expect("build the session");
    assert!(session.state().volume_matching, "matching is on by default");
    assert!(
        (session.state().offset_db - matched.offset_db).abs() < 0.05,
        "the screen offset must be the measured offset"
    );

    let sink = NullSink::default();
    let mut engine = session.engine_for(TARGET_SAMPLE_RATE, 2);
    session.play().expect("play");
    let render_rms = |engine: &mut EngineCore| {
        let settled = render_frames(engine, &sink, 8_000, 2);
        let tail = &settled[settled.len() - 8_000..];
        rms(&tail.iter().step_by(2).copied().collect::<Vec<f32>>())
    };
    let a_rms = render_rms(&mut engine);
    session.switch_to(VersionId::B);
    let b_rms = render_rms(&mut engine);
    assert!(
        (a_rms - b_rms).abs() / a_rms < 0.03,
        "matched versions must play at one loudness: {a_rms} vs {b_rms}"
    );

    session.set_volume_matching(false);
    session.switch_to(VersionId::A);
    let unmatched = render_rms(&mut engine);
    assert!(
        unmatched / b_rms > 1.8,
        "turning matching off during playback must restore the louder level in A: {unmatched}"
    );
    assert_eq!(session.state().offset_db, 0.0);
    assert!(!session.state().volume_matching);
}

#[test]
fn silence_and_very_short_files_have_no_loudness_and_no_offset() {
    let silence = sine_stereo(440.0, 0.0, TARGET_SAMPLE_RATE as usize * 3);
    let short = sine_stereo(440.0, 0.5, 100);
    assert_eq!(integrated_loudness(&silence), None);
    assert_eq!(integrated_loudness(&short), None);

    let matched = loudness_match(
        None,
        integrated_loudness(&sine_stereo(440.0, 0.5, 44_100 * 3)),
    );
    assert_eq!(matched.gain_a, 1.0);
    assert_eq!(matched.gain_b, 1.0);
    assert_eq!(matched.offset_db, 0.0);
    assert!(matched.offset_db.is_finite());

    let session =
        Session::from_buffers(silence, short, BufferOptions::default()).expect("build the session");
    let state = session.state();
    assert_eq!(state.loudness_a_db, None);
    assert_eq!(state.offset_db, 0.0);
}

#[test]
fn integrated_loudness_matches_the_pinned_ffmpeg_within_a_tenth_of_a_lu() {
    let dir = TempDir::new("melomae-playback-loudness");
    let cases: Vec<(&str, AudioBuffer)> = vec![
        ("tone", sine_stereo(1000.0, 0.4, 44_100 * 4)),
        ("noise", noise_stereo(44_100 * 4, 0x1234_5678)),
    ];
    for (name, buffer) in &cases {
        let path = dir.join(&format!("{name}.wav"));
        write_wav_f32(&path, TARGET_SAMPLE_RATE, buffer.channels());
        let decoded = decode_file(&path).expect("decode the fixture");
        let ours = integrated_loudness(&decoded).expect("the fixture must measure");
        let theirs = ffmpeg_ebur128_integrated(&path);
        eprintln!("loudness {name}: ours {ours:.2} LUFS, ffmpeg {theirs:.2} LUFS");
        assert!(
            (ours - theirs).abs() <= 0.1,
            "{name}: ours {ours} LUFS, ffmpeg {theirs} LUFS"
        );
    }
}

/// The integrated loudness of one file from the pinned ffmpeg `ebur128` filter.
fn ffmpeg_ebur128_integrated(path: &Path) -> f64 {
    let output = Command::new(ffmpeg())
        .args(["-hide_banner", "-y", "-i"])
        .arg(path)
        .args(["-vn", "-af", "ebur128=framelog=verbose", "-f", "null", "-"])
        .output()
        .expect("run the pinned ffmpeg");
    let stderr = String::from_utf8_lossy(&output.stderr);
    let mut integrated = None;
    let mut seen_summary = false;
    for line in stderr.lines() {
        if line.contains("Integrated loudness:") {
            seen_summary = true;
            continue;
        }
        if seen_summary {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("I:") {
                let value: f64 = rest
                    .split_whitespace()
                    .next()
                    .expect("the summary holds a value")
                    .parse()
                    .expect("the summary value is a number");
                integrated = Some(value);
                break;
            }
        }
    }
    integrated.expect("ffmpeg must print an integrated loudness summary")
}

#[test]
fn each_output_format_lines_up_at_sample_zero_by_correlation() {
    let dir = TempDir::new("melomae-playback-align");
    let frames = TARGET_SAMPLE_RATE as usize * 3;
    let source = noise_stereo(frames, 0x9e37_79b9);
    let source_path = dir.join("source.wav");
    write_wav_f32(&source_path, TARGET_SAMPLE_RATE, source.channels());

    for format in [
        OutputFormat::Wav,
        OutputFormat::Flac,
        OutputFormat::Mp3,
        OutputFormat::Vorbis,
        OutputFormat::Opus,
    ] {
        let target = dir.join(&format!("out.{}", format.extension()));
        let (result, _) = encode(&source, &target, format, None, None)
            .unwrap_or_else(|error| panic!("encode {}: {error}", format.extension()));
        assert!(
            matches!(result, EncodeResult::Complete(_)),
            "encode {} must complete",
            format.extension()
        );
        let reference = decode_file(&source_path).expect("decode the source");
        let decoded = decode_file(&target).expect("decode the output");
        let lag = best_lag(
            &reference.channel(0).unwrap()[10_000..10_000 + 20_000],
            &decoded.channel(0).unwrap()[10_000..],
            20_000,
            2_000,
        );
        eprintln!(
            "alignment {}: lag {lag}, source {} frames, decoded {} frames",
            format.extension(),
            reference.frames(),
            decoded.frames()
        );
        assert_eq!(
            lag,
            0,
            "{}: lag {lag} samples, frames {} vs {}",
            format.extension(),
            reference.frames(),
            decoded.frames()
        );
        assert_eq!(
            decoded.frames(),
            reference.frames(),
            "{}",
            format.extension()
        );
    }
}

#[test]
fn the_shorter_version_plays_silence_past_its_end_and_the_longer_one_sets_the_length() {
    let session = Session::from_buffers(
        dc_stereo(0.8, 0.8, 44_100),
        dc_stereo(-0.8, -0.8, 22_050),
        BufferOptions::default(),
    )
    .expect("build the session");
    assert_eq!(session.lengths(), (44_100, 22_050));
    assert_eq!(session.state().length_frames, 44_100);

    let sink = NullSink::default();
    let mut engine = session.engine_for(TARGET_SAMPLE_RATE, 2);
    session.switch_to(VersionId::B);
    session.play().expect("play");
    let past_end = render_frames(&mut engine, &sink, 30_000, 2);
    assert_eq!(
        past_end[past_end.len() - 1],
        0.0,
        "past the B end must be silence"
    );
    assert!(
        session.state().position_frames > 22_050,
        "the position runs on"
    );

    session.switch_to(VersionId::A);
    let back = render_frames(&mut engine, &sink, 2_000, 2);
    assert!(
        (back[back.len() - 1] - 0.8).abs() < 1e-4,
        "A at the same index past the B end must still sound"
    );

    let _rest = render_frames(&mut engine, &sink, 20_000, 2);
    let tail = render_frames(&mut engine, &sink, 2_000, 2);
    assert!(
        tail.iter().all(|sample| *sample == 0.0),
        "after the end ramp comes silence"
    );
    let state = session.state();
    assert!(state.ended && !state.playing);
    assert_eq!(state.position_frames, 44_100);
}

/// Write a stereo WAV input and a WAV output in `dir` and return their paths.
fn wav_pair(dir: &TempDir) -> (PathBuf, PathBuf) {
    let input = dir.join("input.wav");
    let output = dir.join("output.wav");
    write_wav_f32(
        &input,
        TARGET_SAMPLE_RATE,
        &sine_stereo(440.0, 0.4, 44_100 * 2).into_channels(),
    );
    write_wav_f32(
        &output,
        TARGET_SAMPLE_RATE,
        &sine_stereo(440.0, 0.3, 44_100 * 2).into_channels(),
    );
    (input, output)
}

#[test]
fn load_reports_each_stage_and_never_changes_a_file() {
    let dir = TempDir::new("melomae-playback-load");
    let (input, output) = wav_pair(&dir);
    let before = (sha256_of(&input), sha256_of(&output));

    let stages: Mutex<Vec<LoadStage>> = Mutex::new(Vec::new());
    let cancel = AtomicBool::new(false);
    let mut request = LoadRequest::new(input.clone(), output.clone());
    request.expected_input_sha256 = Some(before.0.clone());
    let session = Session::load(&request, &cancel, &|stage| {
        stages.lock().unwrap().push(stage)
    })
    .expect("load the pair");
    assert_eq!(
        stages.lock().unwrap().as_slice(),
        &[
            LoadStage::CheckingFiles,
            LoadStage::DecodingInput,
            LoadStage::DecodingOutput,
            LoadStage::MeasuringLoudness,
        ]
    );
    assert_eq!(session.lengths().0, 88_200);
    assert_eq!(
        (sha256_of(&input), sha256_of(&output)),
        before,
        "a load must not change either file"
    );
}

#[test]
fn load_refuses_each_unavailable_case_with_its_typed_reason() {
    let dir = TempDir::new("melomae-playback-errors");
    let (input, output) = wav_pair(&dir);
    let cancel = AtomicBool::new(false);
    let no_stage = |_: LoadStage| {};
    let wrong = "00".repeat(32);

    let missing_input = LoadRequest::new(dir.join("gone.wav"), output.clone());
    let error = Session::load(&missing_input, &cancel, &no_stage).expect_err("missing input");
    assert!(matches!(error, LoadError::InputMissing { .. }), "{error}");

    let missing_output = LoadRequest::new(input.clone(), dir.join("gone.wav"));
    let error = Session::load(&missing_output, &cancel, &no_stage).expect_err("missing output");
    assert!(matches!(error, LoadError::OutputMissing { .. }), "{error}");

    let mut changed_input = LoadRequest::new(input.clone(), output.clone());
    changed_input.expected_input_sha256 = Some(wrong.clone());
    let error = Session::load(&changed_input, &cancel, &no_stage).expect_err("changed input");
    assert!(matches!(error, LoadError::InputChanged { .. }), "{error}");

    // A changed output plays as it is. The user may edit its tags,
    // so no hash refusal stands between the row and the file.
    write_wav_f32(
        &output,
        TARGET_SAMPLE_RATE,
        &sine_stereo(440.0, 0.1, 44_100 * 2).into_channels(),
    );
    let changed_output = LoadRequest::new(input.clone(), output.clone());
    let session =
        Session::load(&changed_output, &cancel, &no_stage).expect("a changed output still loads");
    assert_eq!(session.lengths().1, 88_200);

    let bad_input = dir.join("bad.wav");
    fs::write(&bad_input, b"this is not audio").expect("write the bad fixture");
    let bad = LoadRequest::new(bad_input.clone(), output.clone());
    let error = Session::load(&bad, &cancel, &no_stage).expect_err("undecodable input");
    match &error {
        LoadError::DecodeFailed { path, .. } => assert_eq!(path, &bad_input),
        other => panic!("expected DecodeFailed with the file name, got {other}"),
    }
    assert!(error.to_string().contains("bad.wav"), "{error}");
}

#[test]
fn load_refuses_a_file_past_the_budget_from_its_header_before_decode() {
    let dir = TempDir::new("melomae-playback-toolong");
    let (input, output) = wav_pair(&dir);
    // Claim ten stereo seconds in the data chunk header over a two-second file.
    let mut bytes = fs::read(&input).expect("read the fixture");
    let claimed = (44_100u32 * 10 * 2 * 4).to_le_bytes();
    let data_at = bytes
        .windows(4)
        .position(|window| window == b"data")
        .expect("the data chunk exists")
        + 4;
    bytes[data_at..data_at + 4].copy_from_slice(&claimed);
    bytes[4..8].copy_from_slice(&(36u32 + 44_100 * 10 * 2 * 4).to_le_bytes());
    fs::write(&input, bytes).expect("rewrite the header");

    let mut request = LoadRequest::new(input, output);
    request.memory_budget_bytes = Some(1_000_000);
    let cancel = AtomicBool::new(false);
    let stages: Mutex<Vec<LoadStage>> = Mutex::new(Vec::new());
    let error = Session::load(&request, &cancel, &|stage| {
        stages.lock().unwrap().push(stage)
    })
    .expect_err("the header alone is over budget");
    assert_eq!(
        stages.lock().unwrap().as_slice(),
        &[LoadStage::CheckingFiles],
        "a stated-length refusal must land before any decode stage"
    );
    match &error {
        LoadError::TooLong {
            estimated_bytes,
            budget_bytes,
            ..
        } => {
            assert!(*estimated_bytes > *budget_bytes, "{error}");
        }
        other => panic!("expected TooLong from the header, got {other}"),
    }
}

#[test]
fn a_load_honours_the_cancel_flag() {
    let dir = TempDir::new("melomae-playback-cancel");
    let (input, output) = wav_pair(&dir);
    let request = LoadRequest::new(input, output);
    let cancel = AtomicBool::new(true);
    let error = Session::load(&request, &cancel, &|_| {}).expect_err("a set flag must cancel");
    assert!(matches!(error, LoadError::Cancelled { .. }), "{error}");
    assert!(cancel.load(Ordering::Relaxed));
}

#[test]
fn start_stream_leaves_the_playing_bit_for_mark_playing() {
    let session = Session::from_buffers(
        dc_stereo(0.5, 0.5, 4_410),
        dc_stereo(0.5, 0.5, 4_410),
        BufferOptions::default(),
    )
    .expect("build the session");
    session.start_stream().expect("start with no device");
    assert!(!session.state().playing, "the start alone sounds nothing");
    session.mark_playing();
    assert!(session.state().playing);
}

#[test]
fn a_cancel_at_the_first_stage_check_stops_the_load_before_any_decode() {
    let dir = TempDir::new("melomae-playback-cancel-first-stage");
    let (input, output) = wav_pair(&dir);
    let request = LoadRequest::new(input, output);
    let cancel = AtomicBool::new(false);
    let stages = std::sync::Mutex::new(Vec::new());
    let error = Session::load(&request, &cancel, &|stage| {
        if stage == LoadStage::CheckingFiles {
            cancel.store(true, Ordering::Relaxed);
        }
        if let Ok(mut seen) = stages.lock() {
            seen.push(stage);
        }
    })
    .expect_err("a cancel at the first stage check must stop the load");
    assert!(
        matches!(
            error,
            LoadError::Cancelled {
                stage: LoadStage::CheckingFiles
            }
        ),
        "{error}"
    );
    assert_eq!(
        *stages.lock().expect("stage list"),
        vec![LoadStage::CheckingFiles],
        "no later stage may start"
    );
}

#[test]
fn buffer_options_carry_the_budget_labels_and_the_x_room() {
    let options = BufferOptions {
        label_a: Some("one".to_string()),
        label_b: Some("two".to_string()),
        x_version: Some(VersionId::B),
        ..BufferOptions::default()
    };
    let session = Session::from_buffers(
        dc_stereo(0.5, 0.5, 4_410),
        dc_stereo(0.5, 0.5, 4_410),
        options,
    )
    .expect("build the session");
    assert_eq!(session.labels(), ("one", "two"));
    assert_eq!(session.x_version(), Some(VersionId::B));
    assert_eq!(session.x_version().unwrap().other(), VersionId::A);

    let tight = BufferOptions {
        memory_budget_bytes: Some(1_000),
        ..BufferOptions::default()
    };
    let error = Session::from_buffers(
        dc_stereo(0.5, 0.5, 44_100),
        dc_stereo(0.5, 0.5, 44_100),
        tight,
    )
    .expect_err("the pair is past a 1 kB budget");
    assert!(matches!(error, LoadError::TooLong { .. }), "{error}");

    let empty = AudioBuffer::new(TARGET_SAMPLE_RATE, vec![Vec::new(), Vec::new()]);
    let error = Session::from_buffers(empty, dc_stereo(0.5, 0.5, 100), BufferOptions::default())
        .expect_err("an empty version must refuse");
    assert!(matches!(error, LoadError::InvalidRequest { .. }), "{error}");
}

#[test]
fn a_buffer_at_another_rate_is_resampled_to_the_session_rate() {
    let input = AudioBuffer::new(48_000, vec![vec![0.5f32; 48_000], vec![0.5f32; 48_000]]);
    let session =
        Session::from_buffers(input, dc_stereo(0.5, 0.5, 44_100), BufferOptions::default())
            .expect("build the session");
    let frames = session.lengths().0;
    assert!(
        (44_098..=44_102).contains(&frames),
        "one 48 kHz second must land on about 44100 frames, got {frames}"
    );
}

#[test]
fn the_render_core_converts_rate_and_channels_for_the_device() {
    let session = Session::from_buffers(
        dc_stereo(0.8, -0.4, 44_100),
        dc_stereo(0.8, -0.4, 44_100),
        BufferOptions::default(),
    )
    .expect("build the session");
    let sink = NullSink::default();

    let mut fast = session.engine_for(48_000, 2);
    session.play().expect("play");
    let rendered = render_frames(&mut fast, &sink, 4_800, 2);
    assert!(
        (rendered[rendered.len() - 2] - 0.8).abs() < 0.02,
        "a 48 kHz device must still carry the signal"
    );
    let position = session.state().position_frames;
    let wanted = 4_800.0 * f64::from(TARGET_SAMPLE_RATE) / 48_000.0;
    assert!(
        (position as f64 - wanted).abs() <= 2.0,
        "position {position} for {wanted} source frames"
    );

    let mut mono = session.engine_for(48_000, 1);
    let down = render_frames(&mut mono, &sink, 2_000, 1);
    assert!(
        (down[down.len() - 1] - 0.2).abs() < 0.02,
        "a mono device gets the mean of the channels, got {}",
        down[down.len() - 1]
    );
}

#[test]
fn the_state_snapshot_is_one_cheap_call() {
    let session = Session::from_buffers(
        sine_stereo(440.0, 0.5, 44_100),
        sine_stereo(440.0, 0.25, 44_100),
        BufferOptions::default(),
    )
    .expect("build the session");
    session.seek_by(1_000);
    let state = session.state();
    assert_eq!(state.length_frames, 44_100);
    assert_eq!(state.sample_rate, TARGET_SAMPLE_RATE);
    assert_eq!(state.active_version, VersionId::A);
    assert!(!state.playing && !state.ended && !state.device_error);
    assert!(state.loudness_a_db.is_some() && state.loudness_b_db.is_some());
    assert!(state.offset_db < -5.8 && state.offset_db > -6.3);

    let start = Instant::now();
    for _ in 0..10_000 {
        assert_eq!(session.state().length_frames, 44_100);
    }
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "10k snapshots took {:?}",
        start.elapsed()
    );
}

/// A manual smoke run on the real device of this machine. The buffers hold silence, so the
/// device gets silence at any volume. Run with `--ignored --nocapture`.
#[test]
#[ignore = "manual real-device run with silent buffers"]
fn real_device_smoke_with_silent_buffers() {
    let silent = |_| dc_stereo(0.0, 0.0, 44_100 * 2);
    let mut session =
        Session::from_buffers(silent(0), silent(1), BufferOptions::default()).expect("build");
    match session.attach_device() {
        Ok(info) => eprintln!(
            "device at {} Hz, {} channels",
            info.sample_rate, info.channels
        ),
        Err(error) => {
            eprintln!("no device to smoke: {error}");
            return;
        }
    }
    session.play().expect("play");
    std::thread::sleep(Duration::from_millis(300));
    let before = session.callback_count();
    assert!(before > 0, "the device callback must have run");
    let start = Instant::now();
    session.switch_to(VersionId::B);
    while session.callback_count() == before && start.elapsed() < Duration::from_secs(1) {
        std::thread::sleep(Duration::from_millis(1));
    }
    let latency = start.elapsed();
    eprintln!("callbacks {before}, switch visible after {latency:?}");
    assert!(
        latency < Duration::from_millis(50),
        "switch took {latency:?}"
    );
    session.pause().expect("pause");
    session.detach_device();
}

#[test]
fn fast_switches_never_click_at_either_device_rate() {
    for rate in [44_100u32, 48_000] {
        let session = Session::from_buffers(
            dc_stereo(0.99, 0.99, 44_100 * 2),
            dc_stereo(-0.99, -0.99, 44_100 * 2),
            BufferOptions::default(),
        )
        .expect("build the session");
        let sink = NullSink::default();
        let mut engine = session.engine_for(rate, 2);
        session.play().expect("play");
        render_frames(&mut engine, &sink, 2_000, 2);

        let mut all = Vec::new();
        for _ in 0..10 {
            session.switch();
            all.extend(render_frames(&mut engine, &sink, 64, 2));
        }
        let worst = max_step(&all);
        eprintln!("fast switches at {rate} Hz: largest step {worst}");
        assert!(worst < 0.02, "at {rate} Hz a fast switch stepped {worst}");
    }
}

#[test]
fn a_play_press_at_the_end_moment_wins_over_the_block_end() {
    let mut plane = vec![0.9f32; 44_100];
    plane.extend(vec![-0.9f32; 44_100]);
    let signal = AudioBuffer::new(TARGET_SAMPLE_RATE, vec![plane.clone(), plane]);
    let session =
        Session::from_buffers(signal.clone(), signal, BufferOptions::default()).expect("build");
    let mut engine = session.engine_for(TARGET_SAMPLE_RATE, 2);
    session.seek_to(86_200);
    session.play().expect("play");

    let render_thread = std::thread::spawn(move || {
        let mut block = vec![0f32; 2_000_000 * 2];
        engine.render(&mut block);
        block
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    while !session.state().ended {
        assert!(Instant::now() < deadline, "the end flag never showed");
        std::hint::spin_loop();
    }
    session.play().expect("play at the end moment");
    let _ = render_thread.join().expect("render thread");

    // Render the press result on a fresh core and require playback from zero.
    let sink2 = NullSink::default();
    let mut engine2 = session.engine_for(TARGET_SAMPLE_RATE, 2);
    let first = render_frames(&mut engine2, &sink2, 2_000, 2);
    let state = session.state();
    assert!(state.playing, "the press was lost: {state:?}");
    assert!(!state.ended, "the press was lost: {state:?}");
    assert!(
        (first[first.len() - 1] - 0.9).abs() < 1e-4,
        "playback must restart at frame zero with the first segment"
    );
    assert!(
        state.position_frames < 4_000,
        "restarted near zero: {}",
        state.position_frames
    );
}

#[test]
fn new_engines_created_while_switching_settle_on_the_state_version() {
    use std::sync::Arc;
    let session = Arc::new(
        Session::from_buffers(
            dc_stereo(0.8, 0.8, 44_100),
            dc_stereo(-0.8, -0.8, 44_100),
            BufferOptions::default(),
        )
        .expect("build the session"),
    );
    let stop = Arc::new(AtomicBool::new(false));
    let toggler = {
        let shared = session.clone();
        let stop = stop.clone();
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                shared.switch();
            }
        })
    };
    let sink = NullSink::default();
    for _ in 0..200 {
        let mut engine = session.engine_for(TARGET_SAMPLE_RATE, 2);
        render_frames(&mut engine, &sink, 64, 2);
    }
    stop.store(true, Ordering::Relaxed);
    toggler.join().expect("toggler");

    let state = session.state();
    let mut engine = session.engine_for(TARGET_SAMPLE_RATE, 2);
    session.play().expect("play");
    let settled = render_frames(&mut engine, &sink, 2_000, 2);
    let wanted = if state.active_version == VersionId::A {
        0.8
    } else {
        -0.8
    };
    assert!(
        (settled[settled.len() - 1] - wanted).abs() < 1e-4,
        "a new engine settled off the state version {:?} with {}",
        state.active_version,
        settled[settled.len() - 1]
    );
}

#[test]
fn an_over_budget_refusal_allocates_nothing_before_the_check() {
    let input = dc_stereo(0.5, 0.5, 44_100);
    let output = dc_stereo(0.5, 0.5, 44_100);
    let options = BufferOptions {
        memory_budget_bytes: Some(1_000),
        ..BufferOptions::default()
    };
    prime_counting();
    reset_counters();
    set_counting(true);
    let error = Session::from_buffers(input, output, options).expect_err("over budget");
    set_counting(false);
    assert!(matches!(error, LoadError::TooLong { .. }), "{error}");
    assert_eq!(
        ALLOC_COUNT.load(Ordering::Relaxed),
        0,
        "the refusal allocated {} times before the budget check",
        ALLOC_COUNT.load(Ordering::Relaxed)
    );
}

#[test]
fn a_same_rate_capped_pair_loads_with_a_peak_near_one_budget() {
    let dir = TempDir::new("melomae-playback-peak");
    let input = dir.join("one.wav");
    write_wav_f32(
        &input,
        TARGET_SAMPLE_RATE,
        &sine_stereo(440.0, 0.4, 44_100 * 6).into_channels(),
    );
    let mut request = LoadRequest::new(input.clone(), input);
    request.memory_budget_bytes = Some(4_500_000);
    let cancel = AtomicBool::new(false);
    prime_counting();
    reset_counters();
    set_counting(true);
    let session = Session::load(&request, &cancel, &|_| {}).expect("the pair fits the budget");
    let peak = ALLOC_PEAK.load(Ordering::Relaxed);
    set_counting(false);
    let _ = session;
    eprintln!("same-rate capped pair peak: {peak} bytes against a 4500000 budget");
    // Slack covers packet overshoot, the loudness buffers, and plane growth inside the
    // decoder. The pre-fix peak for this fixture was 6602176 bytes.
    assert!(
        peak <= 4_500_000 + 1_200_000,
        "peak {peak} passes one budget by more than the growth slack"
    );
}

/// Segment signal for the mixed-action test: one second per segment, alternating signs.
fn segment_stereo(amplitude: f32, segments: usize) -> AudioBuffer {
    let per = TARGET_SAMPLE_RATE as usize;
    let mut plane = Vec::with_capacity(per * segments);
    for segment in 0..segments {
        let value = if segment % 2 == 0 {
            amplitude
        } else {
            -amplitude
        };
        plane.extend(std::iter::repeat_n(value, per));
    }
    AudioBuffer::new(TARGET_SAMPLE_RATE, vec![plane.clone(), plane])
}

#[test]
fn mixed_actions_inside_one_fade_never_click_and_the_final_state_sounds() {
    for rate in [44_100u32, 48_000] {
        for block_frames in [16usize, 64] {
            let a = segment_stereo(0.9, 4);
            let b = segment_stereo(-0.45, 4);
            let session =
                Session::from_buffers(a, b, BufferOptions::default()).expect("build the session");
            let sink = NullSink::default();
            let mut engine = session.engine_for(rate, 2);
            session.play().expect("play");
            render_frames(&mut engine, &sink, 3_000, 2);

            let second = TARGET_SAMPLE_RATE as u64;
            enum Action {
                Switch,
                Seek(u64),
                Matching(bool),
            }
            let actions = [
                Action::Switch,
                Action::Seek(second + 500),
                Action::Switch,
                Action::Seek(2 * second + 500),
                Action::Matching(false),
                Action::Switch,
                Action::Seek(500),
                Action::Matching(true),
                Action::Switch,
                Action::Seek(second + 500),
                Action::Switch,
                Action::Seek(2 * second + 500),
                Action::Matching(false),
                Action::Switch,
            ];
            let mut all = Vec::new();
            let mut rendered_source = 0f64;
            let mut last_seek: Option<(u64, f64)> = None;
            for action in &actions {
                match action {
                    Action::Switch => session.switch(),
                    Action::Seek(frame) => {
                        session.seek_to(*frame);
                        last_seek = Some((*frame, rendered_source));
                    }
                    Action::Matching(on) => session.set_volume_matching(*on),
                }
                all.extend(render_frames(&mut engine, &sink, block_frames, 2));
                rendered_source +=
                    block_frames as f64 * f64::from(TARGET_SAMPLE_RATE) / rate as f64;
            }
            let settled = render_frames(&mut engine, &sink, 6_000, 2);
            rendered_source += 6_000f64 * f64::from(TARGET_SAMPLE_RATE) / rate as f64;
            all.extend(settled.iter().copied());
            let worst = max_step(&all);
            eprintln!("mixed actions at {rate} Hz block {block_frames}: largest step {worst}");
            assert!(
                worst < 0.02,
                "at {rate} Hz block {block_frames} a step of {worst} clicked"
            );

            // The expected position comes from the last seek target in this test plus the
            // source frames rendered after it. It never reads the reported position.
            let (seek_target, rendered_at_seek) = last_seek.expect("the sequence seeks");
            let expected_position = seek_target as f64 + (rendered_source - rendered_at_seek);
            let state = session.state();
            assert!(
                (state.position_frames as f64 - expected_position).abs() <= 3.0,
                "at {rate} Hz block {block_frames}: position {} against computed {expected_position}",
                state.position_frames
            );
            let segment = (expected_position.floor() as u64 / second) as usize;
            let base = match state.active_version {
                VersionId::A => {
                    if segment.is_multiple_of(2) {
                        0.9
                    } else {
                        -0.9
                    }
                }
                VersionId::B => {
                    if segment.is_multiple_of(2) {
                        -0.45
                    } else {
                        0.45
                    }
                }
            };
            let gain = if state.volume_matching && state.active_version == VersionId::A {
                0.5012
            } else {
                1.0
            };
            let tail = settled[settled.len() - 2];
            assert!(
                (tail - base * gain).abs() < 0.02,
                "final state {:?} matching {} segment {segment}: tail {tail}, want {}",
                state.active_version,
                state.volume_matching,
                base * gain
            );
        }
    }
}

#[test]
fn a_pause_in_the_last_block_settles_ended_at_the_length() {
    let mut plane = vec![0.9f32; 44_100];
    plane.extend(vec![-0.9f32; 44_100]);
    let signal = AudioBuffer::new(TARGET_SAMPLE_RATE, vec![plane.clone(), plane]);
    for attempt in 0..40u32 {
        let session =
            Session::from_buffers(signal.clone(), signal.clone(), BufferOptions::default())
                .expect("build the session");
        let mut engine = session.engine_for(TARGET_SAMPLE_RATE, 2);
        session.seek_to(86_200);
        session.play().expect("play");
        let render_thread = std::thread::spawn(move || {
            let mut block = vec![0f32; 2_000_000 * 2];
            engine.render(&mut block);
            engine
        });
        // Stagger the pause so some attempt lands after the block sync and before its
        // end frame at 2000 frames in.
        for _ in 0..attempt * 2_000 {
            std::thread::yield_now();
        }
        session.pause().expect("pause");
        let mut engine = render_thread.join().expect("render thread");
        let sink = NullSink::default();
        render_frames(&mut engine, &sink, 4_000, 2);
        let state = session.state();
        if state.position_frames == state.length_frames {
            assert!(!state.playing, "paused: {state:?}");
            assert!(
                state.ended,
                "playback reached the length but ended reads false: {state:?}"
            );
            return;
        }
    }
    panic!("no attempt landed the pause in the last block before the end frame");
}

#[test]
fn repeated_play_through_the_last_block_settles_ended_then_restarts() {
    let mut plane = vec![0.9f32; 44_100];
    plane.extend(vec![-0.9f32; 44_100]);
    let signal = AudioBuffer::new(TARGET_SAMPLE_RATE, vec![plane.clone(), plane]);
    for _ in 0..40 {
        let session =
            Session::from_buffers(signal.clone(), signal.clone(), BufferOptions::default())
                .expect("build");
        let mut engine = session.engine_for(TARGET_SAMPLE_RATE, 2);
        session.seek_to(86_200);
        session.play().expect("play");
        let render_thread = std::thread::spawn(move || {
            let mut block = vec![0f32; 2_000_000 * 2];
            engine.render(&mut block);
            engine
        });
        for _ in 0..200_000 {
            if render_thread.is_finished() {
                break;
            }
            let _ = session.play();
        }
        let mut engine = render_thread.join().expect("render thread");
        let sink = NullSink::default();
        render_frames(&mut engine, &sink, 4_000, 2);
        let state = session.state();
        // A play that lands after the end frame restarts the song, which is correct.
        // The next attempt then tries again to land every play before the end.
        if state.playing {
            assert!(
                !state.ended && state.position_frames == 4_000,
                "a play after the end restarts from zero: {state:?}"
            );
            continue;
        }
        assert!(state.ended, "settled at the end expected: {state:?}");
        assert_eq!(state.position_frames, state.length_frames, "{state:?}");

        session.play().expect("play after the end");
        let first = render_frames(&mut engine, &sink, 2_000, 2);
        assert!(
            (first[first.len() - 1] - 0.9).abs() < 1e-4,
            "the restart must sound the first segment"
        );
        return;
    }
    panic!("no attempt landed every play before the end frame");
}

#[test]
fn pair_peaks_at_sixty_seconds_and_ten_minutes_stay_near_the_pair_bytes() {
    let measure = |seconds: usize, budget: u64| -> usize {
        let dir = TempDir::new("melomae-playback-peak-long");
        let input = dir.join("long.wav");
        let frames = TARGET_SAMPLE_RATE as usize * seconds;
        write_wav_f32(
            &input,
            TARGET_SAMPLE_RATE,
            &sine_stereo(440.0, 0.4, frames).into_channels(),
        );
        let mut request = LoadRequest::new(input.clone(), input);
        request.memory_budget_bytes = Some(budget);
        let cancel = AtomicBool::new(false);
        prime_counting();
        reset_counters();
        set_counting(true);
        let loaded = Session::load(&request, &cancel, &|_| {});
        let peak = ALLOC_PEAK.load(Ordering::Relaxed);
        set_counting(false);
        loaded.expect("the pair fits its budget");
        peak
    };
    let peak60 = measure(60, 45_000_000);
    let pair60 = 42_336_000usize;
    let peak600 = measure(600, 450_000_000);
    let pair600 = 423_360_000usize;
    eprintln!("peak 60 s: {peak60} against pair bytes {pair60}");
    eprintln!("peak 600 s: {peak600} against pair bytes {pair600}");
    assert!(
        peak60 <= pair60 * 11 / 10,
        "60 second peak {peak60} passes pair bytes {pair60} by over ten percent"
    );
    assert!(
        peak600 <= pair600 * 11 / 10,
        "10 minute peak {peak600} passes pair bytes {pair600} by over ten percent"
    );
}

#[test]
fn two_switches_inside_one_crossfade_stay_continuous() {
    let session = Session::from_buffers(
        dc_stereo(0.8, 0.8, 44_100),
        dc_stereo(-0.8, -0.8, 44_100),
        BufferOptions::default(),
    )
    .expect("build the session");
    let sink = NullSink::default();
    let mut engine = session.engine_for(TARGET_SAMPLE_RATE, 2);
    session.play().expect("play");
    render_frames(&mut engine, &sink, 2_000, 2);

    session.switch_to(VersionId::B);
    let first_leg = render_frames(&mut engine, &sink, 100, 2);
    let last_first = first_leg[first_leg.len() - 2];
    session.switch_to(VersionId::A);
    let second_leg = render_frames(&mut engine, &sink, 2_000, 2);
    assert!(
        (second_leg[0] - last_first).abs() < 0.05,
        "the second switch must start from the sounding mix {last_first}, got {}",
        second_leg[0]
    );
    assert!(
        max_step(&second_leg) < 0.05,
        "no click inside the restarted fade"
    );
    assert!(
        (second_leg[second_leg.len() - 1] - 0.8).abs() < 1e-4,
        "version A must win the restarted fade"
    );
}

#[test]
fn three_switches_inside_one_crossfade_stay_continuous() {
    let session = Session::from_buffers(
        dc_stereo(0.8, 0.8, 44_100),
        dc_stereo(-0.8, -0.8, 44_100),
        BufferOptions::default(),
    )
    .expect("build the session");
    let sink = NullSink::default();
    let mut engine = session.engine_for(TARGET_SAMPLE_RATE, 2);
    session.play().expect("play");
    render_frames(&mut engine, &sink, 2_000, 2);

    let mut previous_last = 0.8f32;
    for version in [VersionId::B, VersionId::A, VersionId::B] {
        session.switch_to(version);
        let leg = render_frames(&mut engine, &sink, 50, 2);
        assert!(
            (leg[0] - previous_last).abs() < 0.05,
            "switch to {version:?} jumped from {previous_last} to {}",
            leg[0]
        );
        assert!(max_step(&leg) < 0.05, "no click in leg to {version:?}");
        previous_last = leg[leg.len() - 2];
    }
    let settled = render_frames(&mut engine, &sink, 2_000, 2);
    assert!(
        (settled[settled.len() - 1] + 0.8).abs() < 1e-4,
        "the last switch must win"
    );
}

#[test]
fn a_seek_inside_a_switch_crossfade_stays_continuous() {
    let mut plane = vec![0.9f32; 44_100];
    plane.extend(vec![-0.9f32; 44_100]);
    let signal = AudioBuffer::new(TARGET_SAMPLE_RATE, vec![plane.clone(), plane]);
    let session =
        Session::from_buffers(signal.clone(), signal, BufferOptions::default()).expect("build");
    let sink = NullSink::default();
    let mut engine = session.engine_for(TARGET_SAMPLE_RATE, 2);
    session.play().expect("play");
    render_frames(&mut engine, &sink, 2_000, 2);

    session.switch_to(VersionId::B);
    let leg = render_frames(&mut engine, &sink, 100, 2);
    let last_leg = leg[leg.len() - 2];
    session.seek_to(60_000);
    let after = render_frames(&mut engine, &sink, 2_000, 2);
    assert!(
        (after[0] - last_leg).abs() < 0.05,
        "a seek inside a fade must start from the sounding mix {last_leg}, got {}",
        after[0]
    );
    assert!(max_step(&after) < 0.05);
    assert!(
        (after[after.len() - 1] + 0.9).abs() < 1e-4,
        "the seek target segment must take over"
    );
}

#[test]
fn switch_toggles_between_the_versions() {
    let session = Session::from_buffers(
        dc_stereo(0.8, 0.8, 44_100),
        dc_stereo(-0.8, -0.8, 44_100),
        BufferOptions::default(),
    )
    .expect("build the session");
    assert_eq!(session.state().active_version, VersionId::A);
    session.switch();
    assert_eq!(session.state().active_version, VersionId::B);
    let sink = NullSink::default();
    let mut engine = session.engine_for(TARGET_SAMPLE_RATE, 2);
    session.play().expect("play");
    let settled = render_frames(&mut engine, &sink, 2_000, 2);
    assert!((settled[settled.len() - 1] + 0.8).abs() < 1e-4);
    session.switch();
    assert_eq!(session.state().active_version, VersionId::A);
    let back = render_frames(&mut engine, &sink, 2_000, 2);
    assert!((back[back.len() - 1] - 0.8).abs() < 1e-4);
}

#[test]
fn play_after_a_seek_to_the_end_while_paused_restarts_at_zero() {
    let mut plane = vec![0.9f32; 44_100];
    plane.extend(vec![-0.9f32; 44_100]);
    let signal = AudioBuffer::new(TARGET_SAMPLE_RATE, vec![plane.clone(), plane]);
    let session =
        Session::from_buffers(signal.clone(), signal, BufferOptions::default()).expect("build");
    let sink = NullSink::default();
    let mut engine = session.engine_for(TARGET_SAMPLE_RATE, 2);

    session.seek_to(88_200);
    assert!(session.state().ended, "a seek to the length is the end");
    session.play().expect("play");
    let first = render_frames(&mut engine, &sink, 1_000, 2);
    assert!(
        (first[first.len() - 1] - 0.9).abs() < 1e-4,
        "play must restart at frame zero with the first segment"
    );
    let state = session.state();
    assert!(state.playing && !state.ended);
    assert!(
        state.position_frames < 2_000,
        "restarted near zero: {}",
        state.position_frames
    );
}

#[test]
fn concurrent_switch_and_matching_never_tears_the_settled_pair() {
    use std::sync::Arc;
    let frames = TARGET_SAMPLE_RATE as usize * 3;
    let session = Arc::new(
        Session::from_buffers(
            sine_stereo(440.0, 0.5, frames),
            sine_stereo(440.0, 0.25, frames),
            BufferOptions::default(),
        )
        .expect("build the session"),
    );
    let toggler = {
        let shared = session.clone();
        std::thread::spawn(move || {
            for _ in 0..400 {
                shared.switch();
                shared.set_volume_matching(false);
                shared.switch();
                shared.set_volume_matching(true);
            }
        })
    };
    let sink = NullSink::default();
    let mut engine = session.engine_for(TARGET_SAMPLE_RATE, 2);
    session.play().expect("play");
    while !toggler.is_finished() {
        render_frames(&mut engine, &sink, 512, 2);
    }
    toggler.join().expect("toggler");
    let _ = render_frames(&mut engine, &sink, 4_000, 2);
    let state = session.state();
    let settled = render_frames(&mut engine, &sink, 4_000, 2);
    let left: Vec<f32> = settled.iter().step_by(2).copied().collect();
    let level = rms(&left);
    let expected_rms = if state.volume_matching {
        0.25 / std::f64::consts::SQRT_2
    } else if state.active_version == VersionId::A {
        0.5 / std::f64::consts::SQRT_2
    } else {
        0.25 / std::f64::consts::SQRT_2
    };
    assert!(
        (level - expected_rms).abs() / expected_rms < 0.05,
        "settled level {level} does not match state version {:?} matching {} (want {expected_rms})",
        state.active_version,
        state.volume_matching
    );
}

#[test]
fn a_file_swapped_after_the_hash_check_is_input_changed() {
    let dir = TempDir::new("melomae-playback-toctou");
    let (input, output) = wav_pair(&dir);
    let expected = sha256_of(&input);
    let swapped = dir.join("swapped.wav");
    write_wav_f32(
        &swapped,
        TARGET_SAMPLE_RATE,
        &sine_stereo(440.0, 0.95, 44_100 * 2).into_channels(),
    );
    let did_swap = AtomicBool::new(false);
    let mut request = LoadRequest::new(input.clone(), output.clone());
    request.expected_input_sha256 = Some(expected);
    let cancel = AtomicBool::new(false);
    let error = Session::load(&request, &cancel, &|stage| {
        if stage == LoadStage::DecodingInput && !did_swap.swap(true, Ordering::Relaxed) {
            fs::copy(&swapped, &input).expect("swap the input file");
        }
    })
    .expect_err("the decoded bytes are not the hashed bytes");
    match &error {
        LoadError::InputChanged { path, .. } => assert_eq!(path, &input),
        other => panic!("expected InputChanged, got {other}"),
    }
}

#[test]
fn cancel_at_the_loudness_stage_stops_a_short_load() {
    let dir = TempDir::new("melomae-playback-cancel-short");
    let input = dir.join("short-in.wav");
    let output = dir.join("short-out.wav");
    write_wav_f32(
        &input,
        TARGET_SAMPLE_RATE,
        &dc_stereo(0.5, 0.5, 100).into_channels(),
    );
    write_wav_f32(
        &output,
        TARGET_SAMPLE_RATE,
        &dc_stereo(0.5, 0.5, 100).into_channels(),
    );
    let request = LoadRequest::new(input, output);
    let cancel = AtomicBool::new(false);
    let error = Session::load(&request, &cancel, &|stage| {
        if stage == LoadStage::MeasuringLoudness {
            cancel.store(true, Ordering::Relaxed);
        }
    })
    .expect_err("a cancel at the last stage must stop the load");
    assert!(
        matches!(
            error,
            LoadError::Cancelled {
                stage: LoadStage::MeasuringLoudness
            }
        ),
        "{error}"
    );
}

#[test]
fn a_headerless_pair_that_fits_loads_and_a_tiny_budget_stops_in_decode() {
    let dir = TempDir::new("melomae-playback-headerless");
    let source = dir.join("source.wav");
    write_wav_f32(
        &source,
        TARGET_SAMPLE_RATE,
        &sine_stereo(440.0, 0.4, 44_100 * 10).into_channels(),
    );
    let input = dir.join("live.webm");
    let run = Command::new(ffmpeg())
        .args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
        .arg(&source)
        .args(["-c:a", "libopus", "-live", "1"])
        .arg(&input)
        .output()
        .expect("encode the live webm");
    assert!(
        run.status.success(),
        "ffmpeg: {}",
        String::from_utf8_lossy(&run.stderr)
    );

    let cancel = AtomicBool::new(false);
    let mut roomy = LoadRequest::new(input.clone(), input.clone());
    roomy.memory_budget_bytes = Some(8_000_000);
    let session = Session::load(&roomy, &cancel, &|_| {}).expect("the decoded pair fits 8 MB");
    assert!(
        session.lengths().0 > 44_100 * 9,
        "about ten seconds decoded: {:?}",
        session.lengths()
    );

    let stages: Mutex<Vec<LoadStage>> = Mutex::new(Vec::new());
    let mut tiny = LoadRequest::new(input.clone(), input);
    tiny.memory_budget_bytes = Some(1_000_000);
    let error = Session::load(&tiny, &cancel, &|stage| stages.lock().unwrap().push(stage))
        .expect_err("a 1 MB budget must stop the decode itself");
    assert!(matches!(error, LoadError::TooLong { .. }), "{error}");
    assert!(
        stages.lock().unwrap().contains(&LoadStage::DecodingInput),
        "the cap must land inside the decode, stages: {:?}",
        stages.lock().unwrap()
    );
}

enum WaitingSeek {
    PauseThenPlay,
    SwitchBackAndForth,
    MatchingOff,
    EngineReplaced,
    SongEndDuringFade,
}

/// Run one waiting-seek case and return the last settled sample and the final state.
///
/// Every case starts a switch fade, lands a seek while the fade runs so the seek waits as
/// the pending target, then applies its variant. Version B segment 1 sounds at +0.45 with
/// matching off, so a tail near +0.45 proves the seek landed. Any other tail means the
/// playback stayed on the old timeline.
fn waiting_seek_tail(rate: u32, block_frames: usize, variant: WaitingSeek) -> (f32, State) {
    let second = u64::from(TARGET_SAMPLE_RATE);
    let seek_target = second + 20_000;
    let session = Session::from_buffers(
        segment_stereo(0.9, 4),
        segment_stereo(-0.45, 4),
        BufferOptions {
            volume_matching: false,
            ..BufferOptions::default()
        },
    )
    .expect("build the session");
    let sink = NullSink::default();
    let mut engine = session.engine_for(rate, 2);

    if matches!(variant, WaitingSeek::SongEndDuringFade) {
        // Put the playhead near the end, start a fade there, and land the seek while the
        // fade target crosses the song length long before the fade completes.
        session.seek_to(4 * second - 150);
        session.play().expect("play");
        render_frames(&mut engine, &sink, block_frames, 2);
        session.switch();
        render_frames(&mut engine, &sink, block_frames, 2);
        session.seek_to(seek_target);
        let tail = render_frames(&mut engine, &sink, 16_000, 2);
        return (tail[tail.len() - 2], session.state());
    }

    session.play().expect("play");
    render_frames(&mut engine, &sink, 2_000, 2);
    session.switch();
    render_frames(&mut engine, &sink, block_frames, 2);
    session.seek_to(seek_target);
    render_frames(&mut engine, &sink, block_frames, 2);
    match variant {
        WaitingSeek::PauseThenPlay => {
            session.pause().expect("pause");
            render_frames(&mut engine, &sink, 2_000, 2);
            session.play().expect("play");
        }
        WaitingSeek::SwitchBackAndForth => {
            session.switch();
            session.switch();
        }
        WaitingSeek::MatchingOff => session.set_volume_matching(false),
        WaitingSeek::EngineReplaced => {
            drop(engine);
            engine = session.engine_for(rate, 2);
        }
        WaitingSeek::SongEndDuringFade => unreachable!(),
    }
    let tail = render_frames(&mut engine, &sink, 16_000, 2);
    (tail[tail.len() - 2], session.state())
}

fn assert_waiting_seek(rate: u32, block_frames: usize, variant: WaitingSeek) {
    let label = match variant {
        WaitingSeek::PauseThenPlay => "pause then Play",
        WaitingSeek::SwitchBackAndForth => "switch back and forth",
        WaitingSeek::MatchingOff => "matching off",
        WaitingSeek::EngineReplaced => "engine replaced",
        WaitingSeek::SongEndDuringFade => "song end inside the fade",
    };
    let (tail, state) = waiting_seek_tail(rate, block_frames, variant);
    assert!(
        (tail - 0.45).abs() < 0.01,
        "at {rate} Hz block {block_frames}, {label}: tail {tail} is not version B segment 1"
    );
    assert!(
        state.position_frames >= u64::from(TARGET_SAMPLE_RATE) + 20_000,
        "at {rate} Hz block {block_frames}, {label}: position {} fell back below the seek target",
        state.position_frames
    );
    if matches!(label, "song end inside the fade") {
        assert!(
            state.playing && !state.ended,
            "at {rate} Hz block {block_frames}, {label}: the song end won over the waiting seek"
        );
    }
}

#[test]
fn a_waiting_seek_survives_pause_play_switch_and_matching() {
    for rate in [44_100u32, 48_000] {
        for block_frames in [16usize, 64] {
            for variant in [
                WaitingSeek::PauseThenPlay,
                WaitingSeek::SwitchBackAndForth,
                WaitingSeek::MatchingOff,
            ] {
                assert_waiting_seek(rate, block_frames, variant);
            }
        }
    }
}

#[test]
fn a_waiting_seek_survives_engine_replacement() {
    for rate in [44_100u32, 48_000] {
        for block_frames in [16usize, 64] {
            assert_waiting_seek(rate, block_frames, WaitingSeek::EngineReplaced);
        }
    }
}

#[test]
fn the_song_end_inside_a_seek_fade_does_not_win() {
    for rate in [44_100u32, 48_000] {
        for block_frames in [16usize, 64] {
            assert_waiting_seek(rate, block_frames, WaitingSeek::SongEndDuringFade);
        }
    }
}

#[test]
fn a_lying_flac_total_stays_inside_the_unstated_peak_bound() {
    let dir = TempDir::new("melomae-playback-flac-lie");
    let path = dir.join("minute.flac");
    let buffer = sine_stereo(440.0, 0.4, 44_100 * 60);
    let (result, _) =
        encode(&buffer, &path, OutputFormat::Flac, None, None).expect("the flac encodes");
    assert!(
        matches!(result, EncodeResult::Complete(_)),
        "encode must complete: {result:?}"
    );
    let mut bytes = fs::read(&path).expect("the flac reads back");
    assert_eq!(&bytes[0..4], b"fLaC");
    // STREAMINFO total samples: a 36-bit big-endian field at byte 18. Patch it small.
    let raw = u64::from_be_bytes(bytes[18..26].try_into().unwrap());
    assert_eq!(raw & ((1u64 << 36) - 1), 44_100 * 60);
    let patched = raw & !((1u64 << 36) - 1) | 4_410;
    bytes[18..26].copy_from_slice(&patched.to_be_bytes());
    fs::write(&path, &bytes).expect("the patched flac writes back");

    let mut request = LoadRequest::new(path.clone(), path);
    request.memory_budget_bytes = Some(45_000_000);
    let cancel = AtomicBool::new(false);
    prime_counting();
    reset_counters();
    set_counting(true);
    let loaded = Session::load(&request, &cancel, &|_| {});
    let peak = ALLOC_PEAK.load(Ordering::Relaxed);
    set_counting(false);
    let session = loaded.expect("the pair loads");
    assert_eq!(session.lengths(), (4_410, 4_410));
    eprintln!("lying total pair peak: {peak} bytes retained or allocated");
    // One growth step is one sixteenth of the 5,625,000-frame limit: 351,562 frames, or
    // 1,406,248 bytes per channel. The peak holds one step per channel for the file under
    // decode, plus the shrunk pair and decoder slack. It stays far inside the budget.
    assert!(
        peak <= 4_500_000,
        "a pair holding 70,560 bytes peaked at {peak} retained or allocated bytes"
    );
}

#[test]
fn a_zero_count_mp3_refuses_in_decode_and_in_load() {
    let dir = TempDir::new("melomae-playback-zero-mp3");
    let wav = dir.join("two.wav");
    let path = dir.join("two.mp3");
    write_wav_f32(
        &wav,
        TARGET_SAMPLE_RATE,
        sine_stereo(440.0, 0.4, 44_100 * 2).channels(),
    );
    let run = Command::new(ffmpeg())
        .args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
        .arg(&wav)
        .args(["-codec:a", "libmp3lame"])
        .arg(&path)
        .output()
        .expect("encode the mp3");
    assert!(
        run.status.success(),
        "ffmpeg: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    let mut bytes = fs::read(&path).expect("the mp3 reads back");
    // A constant bit rate encode carries an Info header. A variable bit rate encode carries
    // Xing. Both lay the frame count out at the same offset.
    let xing = bytes
        .windows(4)
        .position(|window| window == b"Xing" || window == b"Info")
        .expect("the encoder writes a Xing or Info header");
    let flags = u32::from_be_bytes(bytes[xing + 4..xing + 8].try_into().unwrap());
    assert!(
        flags & 1 != 0,
        "the Xing header must carry a frame count field, flags {flags:#x}"
    );
    bytes[xing + 8..xing + 12].copy_from_slice(&0u32.to_be_bytes());
    fs::write(&path, &bytes).expect("the patched mp3 writes back");

    let decoded = decode_file(&path);
    assert!(
        decoded.is_err(),
        "a zero-count mp3 decoded to {} frames and must refuse",
        decoded.map(|buffer| buffer.frames()).unwrap_or(0)
    );
    let mut request = LoadRequest::new(path.clone(), path);
    request.memory_budget_bytes = Some(45_000_000);
    let cancel = AtomicBool::new(false);
    let error =
        Session::load(&request, &cancel, &|_| {}).expect_err("the load refuses the silent pair");
    assert!(
        matches!(error, LoadError::DecodeFailed { .. }),
        "the load error is {error:?}"
    );
}

#[test]
fn capped_growth_copies_stay_in_steps_for_opus_and_headerless_mp3() {
    let dir = TempDir::new("melomae-playback-growth-steps");
    let buffer = sine_stereo(440.0, 0.4, 44_100 * 60);

    let opus = dir.join("minute.opus");
    let (result, _) =
        encode(&buffer, &opus, OutputFormat::Opus, None, None).expect("encode the opus");
    assert!(
        matches!(result, EncodeResult::Complete(_)),
        "encode must complete: {result:?}"
    );

    let wav = dir.join("minute.wav");
    write_wav_f32(&wav, TARGET_SAMPLE_RATE, buffer.channels());
    let mp3 = dir.join("minute.mp3");
    let run = Command::new(ffmpeg())
        .args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
        .arg(&wav)
        .args(["-codec:a", "libmp3lame", "-write_xing", "0"])
        .arg(&mp3)
        .output()
        .expect("encode the mp3");
    assert!(
        run.status.success(),
        "ffmpeg: {}",
        String::from_utf8_lossy(&run.stderr)
    );

    let cancel = AtomicBool::new(false);
    for (path, limit, label) in [
        (opus, 60 * 48_000 + 48_000, "opus"),
        (mp3, 60 * 44_100 + 44_100, "headerless mp3"),
    ] {
        prime_counting();
        reset_counters();
        set_counting(true);
        let decoded = decode_file_with_sha256_and_cancel(&path, &cancel, Some(limit));
        let reallocs = ALLOC_REALLOC_COUNT.load(Ordering::Relaxed);
        set_counting(false);
        decoded.expect("the capped decode finishes");
        eprintln!("{label} capped growth reallocations: {reallocs}");
        // The planes themselves copy at most 16 times each. The rest of the count is growth
        // inside the decoder and the resampler. The per-packet exact growth this bound
        // replaces reallocates thousands of times on these fixtures.
        assert!(
            reallocs <= 512,
            "{label} reallocated growing buffers {reallocs} times in one capped decode"
        );
    }
}

#[test]
fn a_packet_past_the_limit_refuses_inside_the_bound_and_the_exact_limit_loads() {
    let dir = TempDir::new("melomae-playback-limit-packet");
    let buffer = sine_stereo(440.0, 0.4, 44_100 * 60);

    let opus = dir.join("minute.opus");
    let (result, _) =
        encode(&buffer, &opus, OutputFormat::Opus, None, None).expect("encode the opus");
    assert!(
        matches!(result, EncodeResult::Complete(_)),
        "encode must complete: {result:?}"
    );

    let wav = dir.join("minute.wav");
    write_wav_f32(&wav, TARGET_SAMPLE_RATE, buffer.channels());
    let mp3 = dir.join("minute.mp3");
    let run = Command::new(ffmpeg())
        .args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
        .arg(&wav)
        .args(["-codec:a", "libmp3lame", "-write_xing", "0"])
        .arg(&mp3)
        .output()
        .expect("encode the mp3");
    assert!(
        run.status.success(),
        "ffmpeg: {}",
        String::from_utf8_lossy(&run.stderr)
    );

    let cancel = AtomicBool::new(false);
    // Both fixtures are stereo. The Opus packet holds 960 frames at 48 kHz. The MP3 packet
    // holds 1,152 frames at 44.1 kHz. The exact limit is the decoded packet count times
    // the packet size, so the exact-limit decode fills the allowance to the frame.
    for (path, exact_limit, packet, label) in [
        (opus, 2_880_960u64, 960u64, "opus"),
        (mp3, 2_647_296, 1_152, "headerless mp3"),
    ] {
        let loaded = decode_file_with_sha256_and_cancel(&path, &cancel, Some(exact_limit));
        assert!(
            loaded.is_ok(),
            "{label} at the exact limit must load, got {:?}",
            loaded.err().map(|error| error.error().kind())
        );

        let over = exact_limit - packet;
        prime_counting();
        reset_counters();
        set_counting(true);
        let refused = decode_file_with_sha256_and_cancel(&path, &cancel, Some(over));
        let peak = ALLOC_PEAK.load(Ordering::Relaxed);
        set_counting(false);
        let error = match refused {
            Ok(_) => panic!("{label} one packet past the limit must refuse"),
            Err(error) => error,
        };
        assert!(
            matches!(error.error().kind(), DecodeErrorKind::FrameLimit),
            "{label}: the refusal kind is {:?}",
            error.error().kind()
        );
        // The allowance is the limit on both channels. The bound adds one plane copy at
        // the limit (the old block held beside the new one during one reallocation) and
        // slack for packet planes and decoder buffers.
        let allowance = over * 2 * 4;
        let bound = allowance + over * 4 + 2_000_000;
        eprintln!(
            "{label} over-limit peak {peak} against allowance {allowance} plus bound {bound}"
        );
        assert!(
            peak as u64 <= bound,
            "{label} peaked at {peak}, past its allowance {allowance} plus one plane copy"
        );
    }
}
