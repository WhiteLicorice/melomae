//! Ticket 76 step 4: Ogg Vorbis output, measured against the app decoder and the pinned ffmpeg.

mod common;
mod setup;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;

use melomae_core::decode::{decode_file, AudioBuffer};
use melomae_core::encode::{encode_with_bitrate, Bitrate, EncodeResult, OutputFormat};
use melomae_core::triage::measure_cutoff_hz;
use setup::TempDir;

use common::{log_sweep, read_f32le, sine, write_wav_f32};

fn ffmpeg_planar(path: &Path, channels: usize, scratch: &TempDir) -> Vec<Vec<f32>> {
    let target = scratch.join("ffmpeg.f32");
    let output = Command::new(setup::ffmpeg())
        .args(["-hide_banner", "-loglevel", "error", "-y"])
        .arg("-i")
        .arg(path)
        .args(["-f", "f32le", "-c:a", "pcm_f32le"])
        .arg(&target)
        .output()
        .expect("run the pinned ffmpeg");
    assert!(
        output.status.success(),
        "ffmpeg failed on {}: {}",
        path.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    let interleaved = read_f32le(&target);
    common::planar_from_interleaved(&interleaved, channels)
}

fn last_granule(path: &Path) -> u64 {
    let bytes = std::fs::read(path).expect("read the Ogg file");
    let mut offset = 0usize;
    let mut granule = 0u64;
    while offset + 27 <= bytes.len() && &bytes[offset..offset + 4] == b"OggS" {
        granule = u64::from_le_bytes(bytes[offset + 6..offset + 14].try_into().unwrap());
        let segments = bytes[offset + 26] as usize;
        let body: usize = bytes[offset + 27..offset + 27 + segments]
            .iter()
            .map(|value| *value as usize)
            .sum();
        offset += 27 + segments + body;
    }
    granule
}

fn encode_ogg(source: &AudioBuffer, target: &Path, kbps: u32) -> usize {
    let bitrate = Bitrate::from_kbps(kbps).expect("a known bitrate choice");
    match encode_with_bitrate(
        source,
        target,
        OutputFormat::Vorbis,
        Some(bitrate),
        None,
        None,
    ) {
        Ok((EncodeResult::Complete(outcome), _)) => outcome.clamped,
        other => panic!("encode {kbps} kb/s Ogg Vorbis failed: {other:?}"),
    }
}

fn best_lag(reference: &[f32], decoded: &[f32], max_lag: isize) -> (isize, f64) {
    let mut best = (0isize, f64::NEG_INFINITY);
    for lag in -max_lag..=max_lag {
        let mut cross = 0.0f64;
        let mut reference_energy = 0.0f64;
        let mut decoded_energy = 0.0f64;
        for (index, value) in reference.iter().enumerate() {
            let shifted = index as isize + lag;
            if shifted < 0 || shifted as usize >= decoded.len() {
                continue;
            }
            let r = f64::from(*value);
            let d = f64::from(decoded[shifted as usize]);
            cross += r * d;
            reference_energy += r * r;
            decoded_energy += d * d;
        }
        if reference_energy == 0.0 || decoded_energy == 0.0 {
            continue;
        }
        let correlation = cross / (reference_energy.sqrt() * decoded_energy.sqrt());
        if correlation > best.1 {
            best = (lag, correlation);
        }
    }
    best
}

#[test]
fn ticket76_vorbis_round_trip_lengths_align_and_keep_every_choice() {
    let dir = TempDir::new("melomae-vorbis-basic");
    let rate = 44_100u32;
    let frames = rate as usize * 2;
    let planes = vec![
        log_sweep(rate, 100.0, 15_000.0, 0.5, frames),
        sine(rate, 440.0, 0.5, frames),
    ];
    let source = AudioBuffer::new(rate, planes.clone());
    for kbps in [128u32, 192, 256, 320, 500] {
        let target = dir.join(&format!("out-{kbps}.ogg"));
        let clamped = encode_ogg(&source, &target, kbps);
        assert_eq!(
            clamped, 0,
            "Vorbis is a floating point format and clamps nothing"
        );
        let decoded = decode_file(&target).expect("the app decoder reads the Ogg Vorbis");
        assert_eq!(decoded.sample_rate(), 44_100);
        assert_eq!(decoded.channel_count(), 2);
        assert_eq!(
            decoded.frames(),
            frames,
            "app decoder exact length at {kbps}"
        );
        let reference = ffmpeg_planar(&target, 2, &dir);
        assert_eq!(reference[0].len(), frames, "ffmpeg exact length at {kbps}");
        let (app_lag, app_correlation) = best_lag(&planes[0], decoded.channel(0).unwrap(), 64);
        let (ffmpeg_lag, ffmpeg_correlation) = best_lag(&planes[0], &reference[0], 64);
        println!(
            "vorbis {kbps}: app lag {app_lag} corr {app_correlation:.4}, ffmpeg lag {ffmpeg_lag} corr {ffmpeg_correlation:.4}"
        );
        assert_eq!(
            app_lag, 0,
            "the app decoder aligns at sample zero at {kbps}"
        );
        assert_eq!(ffmpeg_lag, 0, "ffmpeg aligns at sample zero at {kbps}");
        assert!(app_correlation > 0.9, "{app_correlation}");
        assert!(ffmpeg_correlation > 0.9, "{ffmpeg_correlation}");
    }
}

#[test]
fn ticket76_vorbis_mean_bitrate_on_the_synthetic_fixture_stays_near_the_choice() {
    let dir = TempDir::new("melomae-vorbis-bitrate");
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/ori_wav.wav")
        .canonicalize()
        .expect("fixture");
    let source = decode_file(&fixture).expect("decode the fixture");
    let seconds = source.frames() as f64 / f64::from(source.sample_rate());
    for kbps in [128u32, 192, 256, 320, 500] {
        let target = dir.join(&format!("music-{kbps}.ogg"));
        encode_ogg(&source, &target, kbps);
        let bytes = std::fs::metadata(&target).expect("file size").len() as f64;
        let mean_kbps = bytes * 8.0 / seconds / 1000.0;
        println!("vorbis {kbps} fixture mean {mean_kbps:.1} kb/s");
        let error = (mean_kbps - f64::from(kbps)).abs() / f64::from(kbps);
        assert!(
            error <= 0.10,
            "Ogg Vorbis at about {kbps} kb/s measured {mean_kbps:.1} kb/s on the synthetic fixture ({:.1}% away)",
            error * 100.0
        );
    }
}

#[test]
fn ticket76_vorbis_mono_takes_every_choice_and_keeps_the_exact_length() {
    let dir = TempDir::new("melomae-vorbis-mono");
    let rate = 44_100u32;
    let frames = rate as usize;
    let plane = sine(rate, 440.0, 0.4, frames);
    let source = AudioBuffer::new(rate, vec![plane.clone()]);
    for kbps in [128u32, 192, 256, 320, 500] {
        let target = dir.join(&format!("mono-{kbps}.ogg"));
        encode_ogg(&source, &target, kbps);
        let decoded = decode_file(&target).expect("decode the mono Ogg Vorbis");
        assert_eq!(decoded.channel_count(), 1);
        assert_eq!(decoded.frames(), frames, "mono app length at {kbps}");
        assert_eq!(
            last_granule(&target),
            frames as u64,
            "the final Ogg granule is the exact source length at {kbps}"
        );
        let reference = ffmpeg_planar(&target, 1, &dir);
        let (lag, correlation) = best_lag(&plane, &reference[0], 64);
        println!(
            "vorbis mono {kbps}: app frames {frames}, ffmpeg frames {}, lag {lag}, corr {correlation:.4}",
            reference[0].len()
        );
        assert_eq!(
            lag, 0,
            "ffmpeg starts the mono Vorbis stream at sample zero"
        );
        assert!(correlation > 0.9, "{correlation}");
    }
}

#[test]
fn ticket76_vorbis_short_silence_and_clamped_samples() {
    let dir = TempDir::new("melomae-vorbis-edge");
    let rate = 44_100u32;
    for frames in [100usize, 1_151, 1_152, 1_153] {
        let source = AudioBuffer::new(rate, vec![sine(rate, 440.0, 0.4, frames)]);
        let target = dir.join(&format!("short-{frames}.ogg"));
        encode_ogg(&source, &target, 320);
        let decoded = decode_file(&target).expect("decode the short Vorbis");
        assert_eq!(decoded.frames(), frames, "app length for {frames} frames");
        assert_eq!(
            last_granule(&target),
            frames as u64,
            "the final Ogg granule for {frames} frames"
        );
        let reference = ffmpeg_planar(&target, 1, &dir);
        println!(
            "vorbis short {frames}: app {frames} frames, ffmpeg {} frames",
            reference[0].len()
        );
    }

    let silence = AudioBuffer::new(
        rate,
        vec![vec![0.0; rate as usize], vec![0.0; rate as usize]],
    );
    let target = dir.join("silence.ogg");
    encode_ogg(&silence, &target, 500);
    let decoded = decode_file(&target).expect("decode silence");
    assert_eq!(decoded.frames(), rate as usize);
    let peak = decoded
        .channels()
        .iter()
        .flat_map(|plane| plane.iter())
        .fold(0f32, |peak, sample| peak.max(sample.abs()));
    assert!(peak < 1e-4, "silence stays near zero, peak {peak}");

    let mut left = sine(rate, 330.0, 0.5, rate as usize);
    let mut right = sine(rate, 550.0, 0.5, rate as usize);
    left[100] = 1.5;
    left[200] = -1.5;
    right[300] = 2.0;
    let source = AudioBuffer::new(rate, vec![left, right]);
    let target = dir.join("over-range.ogg");
    let clamped = encode_ogg(&source, &target, 192);
    assert_eq!(clamped, 0, "Vorbis does not clamp samples");
    let decoded = decode_file(&target).expect("decode the over-range Vorbis");
    let peak = decoded
        .channels()
        .iter()
        .flat_map(|plane| plane.iter())
        .fold(0f32, |peak, sample| peak.max(sample.abs()));
    println!("vorbis over-range decode peak {peak:.4}");
    assert!(
        peak > 1.0,
        "Vorbis carries float samples above 1.0, peak {peak}"
    );
}

#[test]
fn ticket76_vorbis_keeps_content_up_to_the_measured_cutoff() {
    let dir = TempDir::new("melomae-vorbis-band");
    let rate = 44_100u32;
    let frames = rate as usize * 2;
    let sweep = log_sweep(rate, 20.0, 22_000.0, 0.5, frames);
    let source = AudioBuffer::new(rate, vec![sweep.clone(), sweep]);
    for kbps in [128u32, 192, 256, 320, 500] {
        let target = dir.join(&format!("band-{kbps}.ogg"));
        encode_ogg(&source, &target, kbps);
        let decoded = decode_file(&target).expect("decode the sweep");
        let cutoff = measure_cutoff_hz(&decoded);
        println!("vorbis {kbps} kb/s keeps content to {cutoff:.0} Hz");
        if kbps == 128 {
            assert!(
                (17_500.0..=19_500.0).contains(&cutoff),
                "128 kb/s cutoff {cutoff}"
            );
        } else {
            assert!(
                cutoff >= 20_500.0,
                "{kbps} kb/s keeps the top band, cutoff {cutoff}"
            );
        }
    }
}

#[test]
fn ticket76_vorbis_accepts_a_48_khz_input_after_decode_resamples_it() {
    let dir = TempDir::new("melomae-vorbis-48k");
    let rate = 48_000u32;
    let frames = rate as usize;
    let left = sine(rate, 330.0, 0.4, frames);
    let right = sine(rate, 550.0, 0.4, frames);
    let input = dir.join("48k.wav");
    write_wav_f32(&input, rate, &[left, right]);
    let decoded_input = decode_file(&input).expect("decode the 48 kHz input");
    assert_eq!(decoded_input.sample_rate(), 44_100);
    let target = dir.join("48k.ogg");
    encode_ogg(&decoded_input, &target, 192);
    let decoded = decode_file(&target).expect("decode the Vorbis output");
    assert_eq!(decoded.frames(), decoded_input.frames());
}

#[test]
fn ticket76_vorbis_cancel_before_start_leaves_no_file() {
    let dir = TempDir::new("melomae-vorbis-cancel");
    let source = AudioBuffer::new(44_100, vec![vec![0.0; 44_100], vec![0.0; 44_100]]);
    let target = dir.join("cancel.ogg");
    let cancel = AtomicBool::new(true);
    let (result, _) = encode_with_bitrate(
        &source,
        &target,
        OutputFormat::Vorbis,
        Some(Bitrate::Kbps500),
        None,
        Some(&cancel),
    )
    .expect("a cancelled encode is not an error");
    assert_eq!(result, EncodeResult::Cancelled);
    assert!(!target.exists());
}
