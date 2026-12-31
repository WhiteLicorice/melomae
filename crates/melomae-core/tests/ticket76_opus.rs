//! Ticket 76: Opus takes the chosen bitrate, at 48 kHz, for stereo and mono.

mod common;
mod setup;

use std::path::{Path, PathBuf};
use std::process::Command;

use melomae_core::decode::{decode_file, AudioBuffer};
use melomae_core::encode::{encode_with_bitrate, Bitrate, EncodeResult, OutputFormat};
use melomae_core::triage::measure_cutoff_hz;
use setup::TempDir;

use common::{log_sweep, read_f32le};

fn encode_opus(source: &AudioBuffer, target: &Path, kbps: u32) -> usize {
    let bitrate = Bitrate::from_kbps(kbps).expect("a known bitrate choice");
    match encode_with_bitrate(
        source,
        target,
        OutputFormat::Opus,
        Some(bitrate),
        None,
        None,
    ) {
        Ok((EncodeResult::Complete(outcome), _)) => outcome.clamped,
        other => panic!("encode {kbps} kb/s Opus failed: {other:?}"),
    }
}

fn ffmpeg_frames(path: &Path, channels: usize, scratch: &TempDir) -> usize {
    let target = scratch.join("opus-ffmpeg.f32");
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
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    read_f32le(&target).len() / channels
}

#[test]
fn ticket76_opus_takes_each_bitrate_for_stereo_and_measures_the_mean() {
    let dir = TempDir::new("melomae-opus-bitrate");
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/ori_wav.wav")
        .canonicalize()
        .expect("fixture");
    let source = decode_file(&fixture).expect("decode the fixture");
    let seconds = source.frames() as f64 / f64::from(source.sample_rate());
    for kbps in [128u32, 192, 256, 320] {
        let target = dir.join(&format!("music-{kbps}.opus"));
        let clamped = encode_opus(&source, &target, kbps);
        assert_eq!(clamped, 0);
        let decoded = decode_file(&target).expect("decode Opus");
        assert_eq!(decoded.sample_rate(), 44_100);
        assert!(decoded.frames().abs_diff(source.frames()) <= 2);
        let ff = ffmpeg_frames(&target, 2, &dir);
        let expected_48k = (source.frames() as f64 * 48_000.0 / 44_100.0).round() as usize;
        assert!(
            ff.abs_diff(expected_48k) <= 2,
            "ffmpeg {ff} vs {expected_48k}"
        );
        let bytes = std::fs::metadata(&target).expect("size").len() as f64;
        let mean_kbps = bytes * 8.0 / seconds / 1000.0;
        println!(
            "opus stereo {kbps}: bytes {bytes:.0} mean {mean_kbps:.2} kb/s cutoff {:.0} Hz",
            measure_cutoff_hz(&decoded)
        );
        let error = (mean_kbps - f64::from(kbps)).abs() / f64::from(kbps);
        assert!(
            error <= 0.100_001,
            "Opus at {kbps} kb/s measured {mean_kbps:.2} kb/s ({:.2}% away)",
            error * 100.0
        );
    }

    let sweep_frames = 44_100 * 2;
    let sweep = log_sweep(44_100, 20.0, 22_000.0, 0.5, sweep_frames);
    let sweep_source = AudioBuffer::new(44_100, vec![sweep.clone(), sweep]);
    for kbps in [128u32, 192, 256, 320] {
        let target = dir.join(&format!("sweep-{kbps}.opus"));
        encode_opus(&sweep_source, &target, kbps);
        let decoded = decode_file(&target).expect("decode Opus sweep");
        println!(
            "opus sweep {kbps}: cutoff {:.0} Hz",
            measure_cutoff_hz(&decoded)
        );
    }
}

#[test]
fn ticket76_opus_mono_takes_each_bitrate_without_a_failure_and_keeps_the_length() {
    let dir = TempDir::new("melomae-opus-mono");
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/ori_wav.wav")
        .canonicalize()
        .expect("fixture");
    let stereo = decode_file(&fixture).expect("decode the fixture");
    let mono = AudioBuffer::new(44_100, vec![stereo.channel(0).unwrap().to_vec()]);
    let seconds = mono.frames() as f64 / 44_100.0;
    for kbps in [128u32, 192, 256, 320] {
        let target = dir.join(&format!("mono-{kbps}.opus"));
        encode_opus(&mono, &target, kbps);
        let decoded = decode_file(&target).expect("decode Opus mono");
        assert_eq!(decoded.channel_count(), 1);
        assert!(decoded.frames().abs_diff(mono.frames()) <= 2);
        let ff = ffmpeg_frames(&target, 1, &dir);
        let expected_48k = (mono.frames() as f64 * 48_000.0 / 44_100.0).round() as usize;
        assert!(
            ff.abs_diff(expected_48k) <= 2,
            "ffmpeg {ff} vs {expected_48k}"
        );
        let bytes = std::fs::metadata(&target).expect("size").len() as f64;
        println!(
            "opus mono {kbps}: mean {:.1} kb/s cutoff {:.0} Hz",
            bytes * 8.0 / seconds / 1000.0,
            measure_cutoff_hz(&decoded)
        );
    }
}

#[test]
fn ticket76_opus_500_is_refused() {
    let dir = TempDir::new("melomae-opus-500");
    let source = AudioBuffer::new(44_100, vec![vec![0.0; 1000], vec![0.0; 1000]]);
    let target = dir.join("refused.opus");
    let error = encode_with_bitrate(
        &source,
        &target,
        OutputFormat::Opus,
        Some(Bitrate::Kbps500),
        None,
        None,
    )
    .expect_err("Opus refuses 500 kb/s");
    assert!(error.to_string().contains("500 kb/s"));
    assert!(!target.exists());
}
