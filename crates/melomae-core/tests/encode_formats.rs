//! Encode behavior for every output format, checked against the task 03 decoder and the pinned
//! ffmpeg oracle.
//!
//! Tests that need encoded inputs build them in a temporary directory and delete them when the
//! test ends. The Opus and ffmpeg tests use the pinned ffmpeg only as an oracle, never to encode.

mod common;
mod setup;

use std::path::Path;
use std::process::Command;
use std::sync::atomic::AtomicBool;

use melomae_core::decode::{decode_file, AudioBuffer, TARGET_SAMPLE_RATE};
use melomae_core::encode::{encode, EncodeOutcome, EncodeResult, OutputFormat};
use melomae_core::tag_copy::TagSet;

use common::{log_sweep, read_f32le, sine};
use setup::TempDir;

/// The 24-bit quantization the FLAC encoder must apply: round to nearest with a 2^23 scale, then
/// clamp to the signed 24-bit range. This is an independent implementation, written from the FLAC
/// sample representation rather than from the encoder's code.
fn quantize_24(sample: f32) -> f32 {
    let scaled = (f64::from(sample) * 8_388_608.0).round();
    let clamped = scaled.clamp(-8_388_608.0, 8_388_607.0);
    (clamped as i32 as f32) / 8_388_608.0
}

/// The largest normalized cross-correlation of `test` against `reference`, over every integer lag
/// within `max_lag` samples. The two signals need not be the same length.
fn best_correlation(reference: &[f32], test: &[f32], max_lag: isize) -> f64 {
    let mut best = f64::NEG_INFINITY;
    for lag in -max_lag..=max_lag {
        let mut cross = 0.0f64;
        let mut reference_energy = 0.0f64;
        let mut test_energy = 0.0f64;
        for (index, reference_sample) in reference.iter().enumerate() {
            let shifted = index as isize + lag;
            if shifted < 0 || shifted as usize >= test.len() {
                continue;
            }
            let r = f64::from(*reference_sample);
            let t = f64::from(test[shifted as usize]);
            cross += r * t;
            reference_energy += r * r;
            test_energy += t * t;
        }
        if reference_energy == 0.0 || test_energy == 0.0 {
            continue;
        }
        let correlation = cross / (reference_energy.sqrt() * test_energy.sqrt());
        best = best.max(correlation);
    }
    best
}

/// Two distinct 44.1 kHz stereo tones, so a wrong channel order or a dropped channel is visible.
fn stereo_tone(rate: u32, frames: usize) -> Vec<Vec<f32>> {
    vec![
        sine(rate, 440.0, 0.6, frames),
        sine(rate, 660.0, 0.6, frames),
    ]
}

/// Encode with no tags and no cancel flag, and give the outcome.
///
/// The success-path tests use this helper. The error-path tests call `encode`
/// directly, so they see the error value.
fn encode_ok(source: &AudioBuffer, target: &Path, format: OutputFormat) -> EncodeOutcome {
    match encode(source, target, format, None, None) {
        Ok((EncodeResult::Complete(outcome), _)) => outcome,
        Ok((EncodeResult::Cancelled, _)) => {
            panic!("an encode with no cancel flag must not cancel")
        }
        Ok((EncodeResult::OutputExists, _)) => {
            panic!("a fresh target must not exist")
        }
        Err(error) => panic!("encode: {error}"),
    }
}

/// Decode `path` with the pinned ffmpeg to raw f32 and return the sample count.
fn ffmpeg_decodes(path: &Path, scratch: &TempDir) -> usize {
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
        "the pinned ffmpeg failed to open {}: {}\n{}",
        path.display(),
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    read_f32le(&target).len()
}

/// Test-first plan item 1: a FLAC round trip through the task 03 decoder equals the 24-bit
/// quantized input exactly.
#[test]
fn e2e_encode_flac_round_trip_equals_the_24_bit_quantized_input() {
    let dir = TempDir::new("melomae-encode-flac");
    let rate = 44_100;
    let frames = 44_100;
    let planes = stereo_tone(rate, frames);
    let source = AudioBuffer::new(rate, planes.clone());
    let target = dir.join("restored.flac");

    let outcome = encode_ok(&source, &target, OutputFormat::Flac);

    assert_eq!(outcome.clamped, 0, "a bounded tone must not clamp");
    let decoded = decode_file(&target).expect("decode the FLAC we wrote");
    assert_eq!(decoded.sample_rate(), TARGET_SAMPLE_RATE);
    assert_eq!(decoded.channel_count(), 2);
    assert_eq!(decoded.frames(), frames, "the FLAC length must be exact");
    for (channel, plane) in planes.iter().enumerate() {
        let decoded_channel = decoded.channel(channel).unwrap();
        for (frame, sample) in plane.iter().enumerate() {
            let expected = quantize_24(*sample);
            let actual = decoded_channel[frame];
            assert_eq!(
                actual, expected,
                "channel {channel} frame {frame}: decoded {actual} != quantized {expected}"
            );
        }
    }
}

/// Test-first plan item 2: a WAV round trip is bit-exact, including samples outside +/-1.0, which
/// the float format must carry unchanged and must not count as clamps.
#[test]
fn e2e_encode_wav_round_trip_is_bit_exact() {
    let dir = TempDir::new("melomae-encode-wav");
    let rate = 44_100;
    let frames = 4_096;
    let mut left = sine(rate, 300.0, 0.5, frames);
    let right = sine(rate, 700.0, 1.4, frames);
    // Two samples outside the integer range, to prove the float path keeps them and clamps nothing.
    left[10] = 1.75;
    left[11] = -2.5;
    let planes = vec![left, right];
    let source = AudioBuffer::new(rate, planes.clone());
    let target = dir.join("restored.wav");

    let outcome = encode_ok(&source, &target, OutputFormat::Wav);

    assert_eq!(outcome.clamped, 0, "the WAV float format clamps nothing");
    let decoded = decode_file(&target).expect("decode the WAV we wrote");
    assert_eq!(decoded.sample_rate(), TARGET_SAMPLE_RATE);
    assert_eq!(decoded.channel_count(), 2);
    assert_eq!(decoded.frames(), frames);
    for (channel, plane) in planes.iter().enumerate() {
        let decoded_channel = decoded.channel(channel).unwrap();
        for (frame, sample) in plane.iter().enumerate() {
            assert_eq!(
                decoded_channel[frame].to_bits(),
                sample.to_bits(),
                "channel {channel} frame {frame} is not bit-exact"
            );
        }
    }
}

/// Test-first plan item 3: an Opus output decodes, its length matches within 1 ms, and its aligned
/// correlation with the input is at least 0.95.
#[test]
fn e2e_encode_opus_decodes_and_correlates_with_the_input() {
    let dir = TempDir::new("melomae-encode-opus");
    let rate = 44_100;
    let frames = 44_100;
    let sweep = log_sweep(rate, 60.0, 15_000.0, 0.6, frames);
    let planes = vec![sweep.clone(), sine(rate, 440.0, 0.6, frames)];
    let source = AudioBuffer::new(rate, planes.clone());
    let target = dir.join("restored.opus");

    let outcome = encode_ok(&source, &target, OutputFormat::Opus);

    assert_eq!(outcome.clamped, 0, "the Opus path clamps nothing");
    let decoded = decode_file(&target).expect("decode the Opus we wrote");
    assert_eq!(decoded.sample_rate(), TARGET_SAMPLE_RATE);

    // 1 ms at the target rate.
    let tolerance = TARGET_SAMPLE_RATE as usize / 1_000;
    let delta = decoded.frames().abs_diff(frames);
    assert!(
        delta <= tolerance,
        "Opus length {} is off the input {frames} by {delta}, more than {tolerance} frames",
        decoded.frames()
    );

    let correlation = best_correlation(&planes[0], decoded.channel(0).unwrap(), 200);
    assert!(
        correlation >= 0.95,
        "the decoded Opus correlates {correlation:.4} with the input, below 0.95"
    );
}

/// Test-first plan item 4: an input with samples above 1.0 reports the correct clamp count, for an
/// integer format.
#[test]
fn e2e_encode_reports_the_clamp_count_from_an_overflowing_input() {
    let dir = TempDir::new("melomae-encode-clamp");
    let samples = vec![1.5f32, -1.5, 0.5, 1.0, -1.0, 0.0, 3.0];
    let source = AudioBuffer::new(44_100, vec![samples.clone()]);
    let target = dir.join("restored.flac");

    let outcome: EncodeOutcome = encode_ok(&source, &target, OutputFormat::Flac);

    assert_eq!(outcome.clamped, 3, "1.5, -1.5, and 3.0 are outside +/-1.0");
    let decoded = decode_file(&target).expect("decode the FLAC we wrote");
    let channel = decoded.channel(0).unwrap();
    assert_eq!(
        channel[0],
        8_388_607.0 / 8_388_608.0,
        "1.5 must clamp to the rail"
    );
    assert_eq!(channel[1], -1.0, "-1.5 must clamp to the rail");
    assert_eq!(channel[2], quantize_24(0.5));
    assert_eq!(
        channel[6],
        8_388_607.0 / 8_388_608.0,
        "3.0 must clamp to the rail"
    );
}

/// Acceptance: every output opens in the pinned ffmpeg and decodes to samples.
#[test]
fn e2e_encode_every_output_decodes_in_the_pinned_ffmpeg() {
    let dir = TempDir::new("melomae-encode-ffmpeg");
    let rate = 44_100;
    let frames = 44_100;
    let source = AudioBuffer::new(rate, stereo_tone(rate, frames));

    for (format, name) in [
        (OutputFormat::Flac, "restored.flac"),
        (OutputFormat::Wav, "restored.wav"),
        (OutputFormat::Opus, "restored.opus"),
    ] {
        let target = dir.join(name);
        encode_ok(&source, &target, format);
        let samples = ffmpeg_decodes(&target, &dir);
        assert!(
            samples > 0,
            "the pinned ffmpeg decoded no samples from {name}"
        );
    }
}

/// Scope item 5: the encoder writes a temporary file and renames it only when the file is complete.
/// A finished encode leaves the target and no leftover temporary file.
#[test]
fn e2e_encode_leaves_only_the_target_behind() {
    let dir = TempDir::new("melomae-encode-atomic");
    let source = AudioBuffer::new(44_100, stereo_tone(44_100, 4_096));
    let target = dir.join("restored.flac");

    encode_ok(&source, &target, OutputFormat::Flac);

    let entries: Vec<String> = std::fs::read_dir(dir.path())
        .expect("read the output directory")
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries, vec!["restored.flac".to_string()]);
}

/// The sorted file names in a directory.
fn directory_entries(path: &Path) -> Vec<String> {
    let mut entries: Vec<String> = std::fs::read_dir(path)
        .expect("read the directory")
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    entries.sort();
    entries
}

/// A normal stereo tone with one chosen sample value at the given channel and frame.
fn tone_with(channel: usize, frame: usize, value: f32) -> AudioBuffer {
    let mut planes = stereo_tone(44_100, 4_410);
    planes[channel][frame] = value;
    AudioBuffer::new(44_100, planes)
}

/// Fix round 1, B1: a NaN sample must be rejected with a named error, for every format.
#[test]
fn e2e_encode_rejects_a_nan_sample_in_every_format() {
    let dir = TempDir::new("melomae-encode-nan");
    for (format, name) in [
        (OutputFormat::Flac, "nan.flac"),
        (OutputFormat::Wav, "nan.wav"),
        (OutputFormat::Opus, "nan.opus"),
    ] {
        let target = dir.join(name);
        let error = encode(&tone_with(1, 10, f32::NAN), &target, format, None, None)
            .expect_err("a NaN sample must be rejected");
        let message = error.to_string();
        assert!(message.contains("channel 1"), "{name}: {message}");
        assert!(message.contains("frame 10"), "{name}: {message}");
        assert!(
            !target.exists(),
            "{name}: a rejected encode must not create the target"
        );
    }
    assert!(
        directory_entries(dir.path()).is_empty(),
        "no file may remain"
    );
}

/// Fix round 1, B1: either infinity sign must be rejected. FLAC carries the positive sign and Opus
/// the negative sign.
#[test]
fn e2e_encode_rejects_infinities() {
    let dir = TempDir::new("melomae-encode-infinity");

    let error = encode(
        &tone_with(1, 5, f32::INFINITY),
        &dir.join("infinity.flac"),
        OutputFormat::Flac,
        None,
        None,
    )
    .expect_err("positive infinity must be rejected");
    assert!(error.to_string().contains("frame 5"), "{error}");

    let error = encode(
        &tone_with(0, 7, f32::NEG_INFINITY),
        &dir.join("negative.opus"),
        OutputFormat::Opus,
        None,
        None,
    )
    .expect_err("negative infinity must be rejected");
    assert!(error.to_string().contains("frame 7"), "{error}");

    assert!(
        directory_entries(dir.path()).is_empty(),
        "no file may remain"
    );
}

/// Fix round 1, B1: a rejected encode must not touch an older target and must leave no temporary
/// file.
#[test]
fn e2e_encode_rejects_without_touching_an_older_target() {
    let dir = TempDir::new("melomae-encode-older-target");
    let target = dir.join("restored.flac");
    let older = b"an older restored file".to_vec();
    std::fs::write(&target, &older).expect("write the older target");

    encode(
        &tone_with(0, 3, f32::NAN),
        &target,
        OutputFormat::Flac,
        None,
        None,
    )
    .expect_err("a NaN sample must be rejected");

    assert_eq!(
        std::fs::read(&target).expect("read the older target"),
        older,
        "the older target must stay byte-identical"
    );
    assert_eq!(
        directory_entries(dir.path()),
        vec!["restored.flac".to_string()],
        "no temporary file may remain"
    );
}

/// Fix round 1, B1: a rejected encode must not create the output folder.
#[test]
fn e2e_encode_creates_no_folder_for_a_rejected_input() {
    let dir = TempDir::new("melomae-encode-no-folder");
    let missing = dir.path().join("missing");
    let target = missing.join("restored.wav");

    encode(
        &tone_with(0, 1, f32::NAN),
        &target,
        OutputFormat::Wav,
        None,
        None,
    )
    .expect_err("a NaN sample must be rejected");

    assert!(!missing.exists(), "a rejected encode must create no folder");
}

/// Fix round 1, N1: a sample rate other than 44100 Hz must be rejected before any file is written.
#[test]
fn e2e_encode_rejects_an_unsupported_sample_rate() {
    let dir = TempDir::new("melomae-encode-rate");
    for rate in [0u32, 48_000] {
        for (format, name) in [
            (OutputFormat::Flac, "rate.flac"),
            (OutputFormat::Wav, "rate.wav"),
            (OutputFormat::Opus, "rate.opus"),
        ] {
            let target = dir.join(&format!("{rate}-{name}"));
            let source = AudioBuffer::new(rate, stereo_tone(44_100, 1_024));
            let error = encode(&source, &target, format, None, None)
                .expect_err("a rate other than 44100 must be rejected");
            assert!(error.to_string().contains("44100"), "rate {rate}: {error}");
            assert!(!target.exists(), "rate {rate}: no target may remain");
        }
    }
    assert!(
        directory_entries(dir.path()).is_empty(),
        "no file may remain"
    );
}

/// Fix round 1, N2: an empty buffer must be rejected for every format.
#[test]
fn e2e_encode_rejects_an_empty_buffer() {
    let dir = TempDir::new("melomae-encode-empty");
    for (format, name) in [
        (OutputFormat::Flac, "empty.flac"),
        (OutputFormat::Wav, "empty.wav"),
        (OutputFormat::Opus, "empty.opus"),
    ] {
        let target = dir.join(name);
        let source = AudioBuffer::new(44_100, vec![Vec::new(), Vec::new()]);
        let error = encode(&source, &target, format, None, None)
            .expect_err("an empty buffer must be rejected");
        assert!(error.to_string().contains("no frames"), "{name}: {error}");
        assert!(
            !target.exists(),
            "{name}: a rejected encode must not create the target"
        );
    }
    assert!(
        directory_entries(dir.path()).is_empty(),
        "no file may remain"
    );
}

/// Fix round 1, B2: a cancelled encode publishes nothing and removes its temporary file, for every
/// format.
#[test]
fn e2e_encode_cancel_publishes_nothing_for_every_format() {
    let dir = TempDir::new("melomae-encode-cancel");
    let source = AudioBuffer::new(44_100, stereo_tone(44_100, 44_100));
    let cancel = AtomicBool::new(true);
    for (format, name) in [
        (OutputFormat::Flac, "cancelled.flac"),
        (OutputFormat::Wav, "cancelled.wav"),
        (OutputFormat::Opus, "cancelled.opus"),
    ] {
        let target = dir.join(name);
        let (result, unsupported) = encode(&source, &target, format, None, Some(&cancel))
            .unwrap_or_else(|error| panic!("encode {name}: {error}"));
        assert_eq!(result, EncodeResult::Cancelled, "{name}");
        assert!(
            unsupported.is_empty(),
            "{name}: a cancel reports no lost field"
        );
        assert!(
            !target.exists(),
            "{name}: a cancelled encode publishes no target"
        );
    }
    assert!(
        directory_entries(dir.path()).is_empty(),
        "a cancelled encode leaves no temporary file"
    );
}

/// Fix round 1, B2: a cancelled encode must not delete or replace an older target.
#[test]
fn e2e_encode_cancel_keeps_an_older_target() {
    let dir = TempDir::new("melomae-encode-cancel-older");
    let target = dir.join("restored.flac");
    let older = b"an older restored file".to_vec();
    std::fs::write(&target, &older).expect("write the older target");

    let source = AudioBuffer::new(44_100, stereo_tone(44_100, 44_100));
    let cancel = AtomicBool::new(true);
    let (result, _) = encode(&source, &target, OutputFormat::Flac, None, Some(&cancel))
        .expect("a cancelled encode is not an error");

    assert_eq!(result, EncodeResult::Cancelled);
    assert_eq!(
        std::fs::read(&target).expect("read the older target"),
        older,
        "the older target must stay byte-identical"
    );
    assert_eq!(
        directory_entries(dir.path()),
        vec!["restored.flac".to_string()],
        "no temporary file may remain"
    );
}

/// The 24-bit quantization the expected-sample comparison uses.
fn quantize24(sample: f32) -> i32 {
    let scaled = (f64::from(sample) * 8_388_608.0).round();
    scaled.clamp(-8_388_608.0, 8_388_607.0) as i32
}

/// The plain in-memory flacenc writer: the whole-stream form the streaming
/// writer replaced. It quantizes every sample, encodes with the fixed block
/// size, restores the fixed block declaration, and writes through a byte sink.
fn plain_flac_bytes(audio: &AudioBuffer) -> Vec<u8> {
    use flacenc::bitsink::ByteSink;
    use flacenc::component::BitRepr;
    use flacenc::error::Verify;

    let channels = audio.channel_count();
    let frames = audio.frames();
    let mut samples = Vec::with_capacity(frames * channels);
    for frame in 0..frames {
        for plane in audio.channels() {
            samples.push(quantize24(plane[frame]));
        }
    }
    let config = flacenc::config::Encoder::default()
        .into_verified()
        .expect("the plain writer config verifies");
    let block_size = config.block_size;
    let source = flacenc::source::MemSource::from_samples(
        &samples,
        channels,
        24,
        audio.sample_rate() as usize,
    );
    let mut stream = flacenc::encode_with_fixed_block_size(&config, source, block_size)
        .expect("the plain writer encodes");
    stream
        .stream_info_mut()
        .set_block_sizes(block_size, block_size)
        .expect("set the fixed block sizes");
    let mut sink = ByteSink::new();
    stream.write(&mut sink).expect("the plain writer writes");
    sink.as_slice().to_vec()
}

/// Fix round 3 (F1) plus the Linux golden fix. On every system the streamed
/// bytes equal the plain in-memory writer on the same machine, the decoded
/// samples equal the input as 24-bit integers, and the header MD5 matches
/// the input. The recorded hashes stay Windows only: flacenc builds its LPC
/// window with the system cos, so coded bytes differ per OS while the
/// samples stay the same.
#[test]
fn e2e_flac_streaming_writer_keeps_the_golden_bytes() {
    use flacenc::source::{Context, Fill};

    let dir = TempDir::new("melomae-flac-golden");
    let cases: [(usize, usize); 12] = [
        (1, 4095),
        (1, 4096),
        (1, 4097),
        (1, 10000),
        (2, 4095),
        (2, 4096),
        (2, 4097),
        (2, 10000),
        (6, 4095),
        (6, 4096),
        (6, 4097),
        (6, 10000),
    ];
    #[cfg(windows)]
    let expected_hashes: [&str; 12] = [
        "9eaab221d43db71750846468bbc14c8dc3aa20e9db98ded9c748495d8cf2cb9e",
        "121b2c28360a98a83ee7acab0a8bda0c37d01f4c1b0d790cf71b007c8cc34796",
        "80975a9356ede10faf3e9fd51ec15a24e60b0cabaadb71c833f492151eafe94b",
        "9720635820cd0fbef4c76e7ae19388aadb9bfe53e7858f49fe3eb967fd86f09b",
        "2935583fa2e5e1ca33dc8d5078ee69f9d8575df399c32904d4223bed91686b40",
        "962d0267925b53582895675657f4c37e6970a13f5ad078a37b45000e99e0f6db",
        "3b82307dd4e47a63ccd7357fcc8a76209a8fcbae04b87e1d48367a62c5cdf912",
        "c228778c1be72df1af4c8ce58806de15010e0e767e6411a9a62f2d6682669172",
        "693e728123f9096d90369e95e7569dd05c73bef7288eb91cf3503482bc0f270b",
        "aec3ea23a1ae99c653c8c3b1085f6b667d52d1380ec9005ceb32b38211ee2f04",
        "a5fc9a61f4bd4b1f4bb1d083af138d479ba148de56c285e7f07e1bb8b4e81e94",
        "1ced3c77654e7e67cc3b9062b64faa1c9e06fad4a18d1ad11b41f5bcbbb7eafe",
    ];
    for (case, &(channels, frames)) in cases.iter().enumerate() {
        let planes: Vec<Vec<f32>> = (0..channels)
            .map(|channel| sine(44_100, 220.0 + 110.0 * channel as f64, 0.4, frames))
            .collect();
        let audio = AudioBuffer::new(44_100, planes);
        let name = format!("g{channels}-{frames}.flac");
        let target = dir.join(&name);
        let (result, _) = encode(&audio, &target, OutputFormat::Flac, None, None)
            .expect("encode the golden buffer");
        assert!(matches!(result, EncodeResult::Complete(_)));
        let bytes = std::fs::read(&target).expect("read the golden output");

        // (1) Same-machine oracle: the plain in-memory writer on this system.
        assert_eq!(
            bytes,
            plain_flac_bytes(&audio),
            "channels={channels} frames={frames}",
        );

        // (3) Recorded hashes, Windows only. See the test doc comment.
        #[cfg(not(windows))]
        let _ = case;
        #[cfg(windows)]
        {
            use sha2::{Digest, Sha256};
            let mut hasher = Sha256::new();
            hasher.update(&bytes);
            let hash = hasher.finalize();
            let hex: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();
            assert_eq!(
                hex, expected_hashes[case],
                "channels={channels} frames={frames}"
            );
        }

        // (2a) The decoded samples equal the input as 24-bit integers.
        let expected: Vec<Vec<i32>> = audio
            .channels()
            .iter()
            .map(|plane| plane.iter().map(|sample| quantize24(*sample)).collect())
            .collect();
        let decoded =
            melomae_core::decode::decode_file_native(&target).expect("decode the golden output");
        assert_eq!(decoded.channel_count(), channels);
        assert_eq!(decoded.frames(), frames);
        for (channel, (plane, want_plane)) in
            decoded.channels().iter().zip(expected.iter()).enumerate()
        {
            for (frame, (sample, want)) in plane.iter().zip(want_plane.iter()).enumerate() {
                assert_eq!(
                    quantize24(*sample),
                    *want,
                    "channels={channels} frames={frames} channel={channel} frame={frame}",
                );
            }
        }

        // (2b) The header MD5 is the digest of the interleaved input samples.
        let mut interleaved = Vec::with_capacity(frames * channels);
        let mut channel_iters: Vec<std::slice::Iter<'_, i32>> =
            expected.iter().map(|plane| plane.iter()).collect();
        for _ in 0..frames {
            for plane_iter in &mut channel_iters {
                interleaved.push(*plane_iter.next().expect("the frame count matches"));
            }
        }
        let mut context = Context::new(24, channels);
        context
            .fill_interleaved(&interleaved)
            .expect("fill the md5 context");
        assert_eq!(
            &bytes[26..42],
            context.md5_digest().as_slice(),
            "channels={channels} frames={frames} header md5",
        );
    }
}

/// Fix round 3 (F1): a cancel during the FLAC stream stops the encode promptly. It does
/// not wait for the whole stream to encode first.
#[test]
fn e2e_flac_encode_stops_promptly_on_cancel() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    let dir = TempDir::new("melomae-flac-cancel-latency");
    let target = dir.join("restored.flac");
    let frames = 44_100 * 120;
    let planes = vec![
        sine(44_100, 440.0, 0.4, frames),
        sine(44_100, 660.0, 0.4, frames),
    ];
    let audio = AudioBuffer::new(44_100, planes);
    let flag = Arc::new(AtomicBool::new(false));
    let canceller = Arc::clone(&flag);
    let target_in_thread = target.clone();
    let started = Instant::now();
    let worker = std::thread::spawn(move || {
        encode(
            &audio,
            &target_in_thread,
            OutputFormat::Flac,
            None,
            Some(&canceller),
        )
    });
    std::thread::sleep(Duration::from_millis(200));
    let flag_set = Instant::now();
    flag.store(true, Ordering::Relaxed);
    let (result, _) = worker
        .join()
        .expect("join the encode thread")
        .expect("encode");
    let elapsed = flag_set.elapsed();
    eprintln!(
        "FLAC_CANCEL from_flag={elapsed:?} from_start={:?}",
        started.elapsed()
    );
    assert_eq!(result, EncodeResult::Cancelled);
    assert!(!target.exists(), "a cancelled encode publishes nothing");
    assert!(
        elapsed < Duration::from_millis(500),
        "the cancel took {elapsed:?} from the flag for a 120 second stream"
    );
}

/// Fix round 5 (point 2): a cancel during the Opus resample stops promptly.
/// The resample runs over the whole buffer before the first write.
#[test]
fn e2e_opus_encode_stops_promptly_on_cancel() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    let dir = TempDir::new("melomae-opus-cancel-latency");
    let target = dir.join("restored.opus");
    let frames = 44_100 * 120;
    let planes = vec![
        sine(44_100, 440.0, 0.4, frames),
        sine(44_100, 660.0, 0.4, frames),
    ];
    let audio = AudioBuffer::new(44_100, planes);
    let flag = Arc::new(AtomicBool::new(false));
    let canceller = Arc::clone(&flag);
    let target_in_thread = target.clone();
    let started = Instant::now();
    let worker = std::thread::spawn(move || {
        encode(
            &audio,
            &target_in_thread,
            OutputFormat::Opus,
            None,
            Some(&canceller),
        )
    });
    std::thread::sleep(Duration::from_millis(200));
    let flag_set = Instant::now();
    flag.store(true, Ordering::Relaxed);
    let (result, _) = worker
        .join()
        .expect("join the encode thread")
        .expect("encode");
    let elapsed = flag_set.elapsed();
    eprintln!(
        "OPUS_CANCEL from_flag={elapsed:?} from_start={:?}",
        started.elapsed()
    );
    assert_eq!(result, EncodeResult::Cancelled);
    assert!(!target.exists(), "a cancelled encode publishes nothing");
    assert!(
        elapsed < Duration::from_millis(500),
        "the cancel took {elapsed:?} from the flag for a 120 second stream"
    );
}

/// Fix round 5 (point 7): a verbatim-prefixed target encodes normally. The
/// parent folder creation and the publish both see the resolved plain path.
#[cfg(windows)]
#[test]
fn e2e_encode_to_a_verbatim_prefixed_target() {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::PathBuf;

    let dir = TempDir::new("melomae-verbatim-target");
    let audio = AudioBuffer::new(44_100, vec![vec![0.25; 512]]);
    let plain_parent = dir.path().join("made").join("deep");
    let mut wide: Vec<u16> = Vec::new();
    wide.extend([0x5C, 0x5C, 0x3F, 0x5C]);
    wide.extend(
        plain_parent
            .join("song.wav")
            .as_os_str()
            .encode_wide()
            .collect::<Vec<u16>>(),
    );
    let target = PathBuf::from(std::ffi::OsString::from_wide(&wide));

    let (result, _) = encode(&audio, &target, OutputFormat::Wav, None, None)
        .expect("encode to a verbatim target");
    assert!(matches!(result, EncodeResult::Complete(_)), "{result:?}");
    assert!(plain_parent.join("song.wav").is_file(), "the output lands");
}

#[cfg(windows)]
#[test]
fn e2e_encode_to_a_verbatim_target_with_dotdot_and_slashes() {
    use std::fs;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::PathBuf;

    let dir = TempDir::new("melomae-verbatim-dotdot");
    fs::create_dir_all(dir.path().join("sub")).expect("create sub");
    let audio = AudioBuffer::new(44_100, vec![vec![0.25; 512]]);
    let dotted = dir.path().join("sub").join("..").join("song.wav");
    let mut wide: Vec<u16> = vec![0x5C, 0x5C, 0x3F, 0x5C];
    wide.extend(dotted.as_os_str().encode_wide().collect::<Vec<u16>>());
    let target = PathBuf::from(std::ffi::OsString::from_wide(&wide));

    let (result, _) = encode(&audio, &target, OutputFormat::Wav, None, None)
        .expect("encode through a verbatim dot-dot target");
    assert!(matches!(result, EncodeResult::Complete(_)), "{result:?}");
    assert!(
        dir.path().join("song.wav").is_file(),
        "the output lands resolved"
    );

    // Mixed slashes after the prefix.
    let slashed_text = format!("\\\\?\\{}", dotted.display().to_string().replace('\\', "/"));
    let slashed_target = PathBuf::from(slashed_text.replace("song.wav", "slashes.wav"));
    let (result, _) = encode(&audio, &slashed_target, OutputFormat::Wav, None, None)
        .expect("encode to a verbatim target with forward slashes");
    assert!(matches!(result, EncodeResult::Complete(_)), "{result:?}");
    assert!(
        dir.path().join("slashes.wav").is_file(),
        "the slashed output lands"
    );
}

/// Ticket 17: an encode never replaces a file that already sits at the target. The publish
/// reports the appeared file and removes its temporary file.
#[test]
fn e2e_encode_reports_an_existing_target_without_replacing_it() {
    let dir = TempDir::new("melomae-encode-exists");
    let target = dir.join("restored.flac");
    let sitting = b"a file the user already has".to_vec();
    std::fs::write(&target, &sitting).expect("write the sitting target");

    let source = AudioBuffer::new(44_100, stereo_tone(44_100, 4_096));
    let (result, unsupported) =
        encode(&source, &target, OutputFormat::Flac, None, None).expect("encode FLAC");

    assert_eq!(result, EncodeResult::OutputExists);
    assert!(unsupported.is_empty());
    assert_eq!(
        std::fs::read(&target).expect("read the sitting target"),
        sitting,
        "the sitting file must stay byte-identical"
    );
    assert_eq!(
        directory_entries(dir.path()),
        vec!["restored.flac".to_string()],
        "no temporary file may remain"
    );
}

/// Fix round 1, B2: an uncancelled encode still completes and publishes the target.
#[test]
fn e2e_encode_without_cancel_publishes_the_target() {
    let dir = TempDir::new("melomae-encode-no-cancel");
    let source = AudioBuffer::new(44_100, stereo_tone(44_100, 4_096));
    let target = dir.join("restored.wav");
    let cancel = AtomicBool::new(false);

    let (result, _) =
        encode(&source, &target, OutputFormat::Wav, None, Some(&cancel)).expect("encode WAV");

    assert!(matches!(result, EncodeResult::Complete(_)), "{result:?}");
    assert!(target.exists(), "a completed encode publishes the target");
    assert_eq!(
        directory_entries(dir.path()),
        vec!["restored.wav".to_string()]
    );
}

/// Ticket 43: a cancel with tags publishes nothing and leaves no file.
#[test]
fn e2e_encode_with_a_cancel_flag_and_tags_publishes_nothing() {
    let dir = TempDir::new("melomae-encode-tags-cancel");
    let source = AudioBuffer::new(44_100, stereo_tone(44_100, 4_096));
    let cancel = AtomicBool::new(true);
    let tags = TagSet::default();
    for (format, name) in [
        (OutputFormat::Flac, "cancelled.flac"),
        (OutputFormat::Wav, "cancelled.wav"),
        (OutputFormat::Opus, "cancelled.opus"),
    ] {
        let target = dir.join(name);
        let (result, unsupported) = encode(&source, &target, format, Some(&tags), Some(&cancel))
            .expect("a cancelled encode is not an error");
        assert_eq!(result, EncodeResult::Cancelled, "{name}");
        assert!(
            unsupported.is_empty(),
            "{name}: a cancel reports no lost field"
        );
        assert!(
            !target.exists(),
            "{name}: a cancelled encode publishes no target"
        );
    }
    assert!(
        directory_entries(dir.path()).is_empty(),
        "a cancelled encode leaves no temporary file"
    );
}
