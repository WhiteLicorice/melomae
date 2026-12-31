//! Ticket 76 step 2: MP3 output, measured against the app decoder and the pinned ffmpeg oracle.

mod common;
mod setup;

use std::path::Path;
use std::process::Command;
use std::sync::atomic::AtomicBool;

use melomae_core::decode::{decode_file, AudioBuffer};
use melomae_core::encode::{encode_with_bitrate, Bitrate, EncodeResult, OutputFormat};
use setup::TempDir;

use common::{log_sweep, read_f32le, sine};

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

fn encode_mp3(source: &AudioBuffer, target: &Path, kbps: u32) -> usize {
    let bitrate = Bitrate::from_kbps(kbps).expect("a known bitrate choice");
    match encode_with_bitrate(source, target, OutputFormat::Mp3, Some(bitrate), None, None) {
        Ok((EncodeResult::Complete(outcome), _)) => outcome.clamped,
        other => panic!("encode {kbps} kb/s MP3 failed: {other:?}"),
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
fn ticket76_mp3_round_trip_lengths_align_and_hit_the_chosen_bitrate() {
    let dir = TempDir::new("melomae-mp3-basic");
    let rate = 44_100u32;
    let frames = rate as usize * 2;
    let planes = vec![
        log_sweep(rate, 100.0, 15_000.0, 0.5, frames),
        sine(rate, 440.0, 0.5, frames),
    ];
    let source = AudioBuffer::new(rate, planes.clone());
    for kbps in [128u32, 192, 256, 320] {
        let target = dir.join(&format!("out-{kbps}.mp3"));
        let clamped = encode_mp3(&source, &target, kbps);
        assert_eq!(clamped, 0, "a bounded tone clamps nothing");

        let decoded = decode_file(&target).expect("the app decoder reads the MP3");
        assert_eq!(decoded.sample_rate(), 44_100);
        assert_eq!(decoded.channel_count(), 2);
        assert_eq!(
            decoded.frames(),
            frames,
            "the app decoder returns the exact length at {kbps} kb/s"
        );
        let reference = ffmpeg_planar(&target, 2, &dir);
        assert_eq!(
            reference[0].len(),
            frames,
            "ffmpeg returns the exact length at {kbps} kb/s"
        );
        let (app_lag, app_correlation) = best_lag(&planes[0], decoded.channel(0).unwrap(), 64);
        let (ffmpeg_lag, ffmpeg_correlation) = best_lag(&planes[0], &reference[0], 64);
        println!(
            "mp3 {kbps}: app lag {app_lag} corr {app_correlation:.4}, ffmpeg lag {ffmpeg_lag} corr {ffmpeg_correlation:.4}, bytes {}",
            std::fs::metadata(&target).unwrap().len()
        );
        assert_eq!(
            app_lag, 0,
            "the app decoder aligns at sample zero at {kbps} kb/s"
        );
        assert_eq!(ffmpeg_lag, 0, "ffmpeg aligns at sample zero at {kbps} kb/s");
        assert!(app_correlation > 0.9, "{app_correlation}");
        assert!(ffmpeg_correlation > 0.9, "{ffmpeg_correlation}");

        let seconds = frames as f64 / f64::from(rate);
        let bytes = std::fs::metadata(&target).expect("encoded size").len() as f64;
        let mean_kbps = bytes * 8.0 / seconds / 1000.0;
        let error = (mean_kbps - f64::from(kbps)).abs() / f64::from(kbps);
        assert!(
            error <= 0.10,
            "MP3 at {kbps} kb/s measured {mean_kbps:.1} kb/s ({:.1}% away)",
            error * 100.0
        );
    }
}

#[test]
fn ticket76_mp3_mono_and_short_silence_inputs_keep_the_exact_length() {
    let dir = TempDir::new("melomae-mp3-edge");
    let rate = 44_100u32;
    for frames in [100usize, 1_151, 1_152, 1_153] {
        let planes = vec![sine(rate, 440.0, 0.4, frames)];
        let source = AudioBuffer::new(rate, planes);
        let target = dir.join(&format!("mono-{frames}.mp3"));
        encode_mp3(&source, &target, 128);
        let decoded = decode_file(&target).expect("decode the short mono MP3");
        assert_eq!(decoded.channel_count(), 1);
        assert_eq!(
            decoded.frames(),
            frames,
            "app length for {frames} mono frames"
        );
        let reference = ffmpeg_planar(&target, 1, &dir);
        assert_eq!(
            reference[0].len(),
            frames,
            "ffmpeg length for {frames} mono frames"
        );
    }

    let silence = AudioBuffer::new(
        rate,
        vec![vec![0.0; rate as usize], vec![0.0; rate as usize]],
    );
    let target = dir.join("silence.mp3");
    encode_mp3(&silence, &target, 320);
    let decoded = decode_file(&target).expect("decode the silence");
    assert_eq!(decoded.frames(), rate as usize);
    let peak = decoded
        .channel(0)
        .unwrap()
        .iter()
        .chain(decoded.channel(1).unwrap().iter())
        .fold(0f32, |peak, sample| peak.max(sample.abs()));
    assert!(peak < 1e-4, "silence decodes near zero, peak {peak}");
}

#[test]
fn ticket76_mp3_clamps_samples_outside_the_range_and_reports_the_count() {
    let dir = TempDir::new("melomae-mp3-clamp");
    let rate = 44_100u32;
    let frames = rate as usize;
    let mut left = sine(rate, 330.0, 0.5, frames);
    let mut right = sine(rate, 550.0, 0.5, frames);
    left[100] = 1.5;
    left[200] = -1.5;
    right[300] = 2.0;
    let source = AudioBuffer::new(rate, vec![left, right]);
    let target = dir.join("clamp.mp3");
    let clamped = encode_mp3(&source, &target, 192);
    assert_eq!(clamped, 3);
    let decoded = decode_file(&target).expect("decode the clamped MP3");
    let peak = decoded
        .channels()
        .iter()
        .flat_map(|plane| plane.iter())
        .fold(0f32, |peak, sample| peak.max(sample.abs()));
    println!("mp3 clamped decode peak {peak:.4}");
    assert!(peak <= 1.05, "the clamped MP3 decodes at peak {peak}");
}

#[test]
fn ticket76_mp3_keeps_content_up_to_the_measured_lowpass_cutoff() {
    let dir = TempDir::new("melomae-mp3-band");
    let rate = 44_100u32;
    let frames = rate as usize * 2;
    let sweep = log_sweep(rate, 20.0, 22_000.0, 0.5, frames);
    let source = AudioBuffer::new(rate, vec![sweep.clone(), sweep]);
    let bounds = [
        (128u32, 15_500.0, 18_000.0),
        (192, 17_500.0, 20_000.0),
        (256, 19_000.0, 20_500.0),
        (320, 19_500.0, 21_000.0),
    ];
    for (kbps, low, high) in bounds {
        let target = dir.join(&format!("band-{kbps}.mp3"));
        encode_mp3(&source, &target, kbps);
        let decoded = decode_file(&target).expect("decode the sweep");
        let cutoff = melomae_core::triage::measure_cutoff_hz(&decoded);
        println!("mp3 {kbps} kb/s keeps content to {cutoff:.0} Hz");
        assert!(
            (low..=high).contains(&cutoff),
            "MP3 at {kbps} kb/s keeps content to {cutoff:.0} Hz, outside {low:.0}..{high:.0} Hz"
        );
    }
}

#[test]
fn ticket76_mp3_cancel_before_start_leaves_no_file() {
    let dir = TempDir::new("melomae-mp3-cancel");
    let source = AudioBuffer::new(44_100, vec![vec![0.0; 44_100], vec![0.0; 44_100]]);
    let target = dir.join("cancel.mp3");
    let cancel = AtomicBool::new(true);
    let (result, _) = encode_with_bitrate(
        &source,
        &target,
        OutputFormat::Mp3,
        Some(Bitrate::Kbps320),
        None,
        Some(&cancel),
    )
    .expect("a cancelled encode is not an error");
    assert_eq!(result, EncodeResult::Cancelled);
    assert!(!target.exists());
}
