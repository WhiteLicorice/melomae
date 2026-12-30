//! The compare player core (task 23, Rust part).
//!
//! A null sink records every block the render core produces. No test in this file needs a sound
//! device. The one real-device smoke test at the end is ignored and plays silence buffers only.

mod common;
mod setup;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use melomae_core::decode::{decode_file, decode_file_with_sha256, AudioBuffer, TARGET_SAMPLE_RATE};
use melomae_core::encode::{encode, EncodeResult, OutputFormat};
use melomae_core::playback::{
    integrated_loudness, loudness_match, BufferOptions, EngineCore, LoadError, LoadRequest,
    LoadStage, Session, VersionId,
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
    render_frames(&mut engine, &sink, 2_000, 2);

    session.seek_to(60_000);
    let after = render_frames(&mut engine, &sink, 2_000, 2);
    eprintln!("seek largest step: {}", max_step(&after));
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
    render_frames(&mut engine, &sink, 2_000, 2);

    session.pause().expect("pause");
    let fading = render_frames(&mut engine, &sink, 2_000, 2);
    eprintln!("pause largest step: {}", max_step(&fading));
    assert!(max_step(&fading) < 0.05, "a pause must ramp down");
    assert_eq!(fading[fading.len() - 1], 0.0, "a pause must reach silence");
    let at_pause = session.state().position_frames;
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

    for format in [OutputFormat::Wav, OutputFormat::Flac, OutputFormat::Opus] {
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
        let tolerance = if format == OutputFormat::Opus { 1 } else { 0 };
        assert!(
            lag.abs() <= tolerance,
            "{}: lag {lag} samples, frames {} vs {}",
            format.extension(),
            reference.frames(),
            decoded.frames()
        );
        if format != OutputFormat::Opus {
            assert_eq!(
                decoded.frames(),
                reference.frames(),
                "{}",
                format.extension()
            );
        } else {
            let drift = (decoded.frames() as i64 - reference.frames() as i64).abs();
            assert!(drift <= 2, "opus frame drift {drift}");
        }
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
    request.expected_output_sha256 = Some(before.1.clone());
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

    let mut changed_output = LoadRequest::new(input.clone(), output.clone());
    changed_output.expected_output_sha256 = Some(wrong);
    let error = Session::load(&changed_output, &cancel, &no_stage).expect_err("changed output");
    assert!(matches!(error, LoadError::OutputChanged { .. }), "{error}");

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
    let error =
        Session::load(&request, &cancel, &|_| {}).expect_err("the header alone is over budget");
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
