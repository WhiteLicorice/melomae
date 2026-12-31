//! Ticket 76 contract: the output formats and bitrate choices in the core.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use melomae_core::decode::AudioBuffer;
use melomae_core::encode::{encode_with_bitrate, Bitrate, OutputFormat};

fn scratch(name: &str) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|span| span.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "melomae-ticket76-{name}-{}-{stamp}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("create the test folder");
    dir
}

#[test]
fn ticket76_formats_report_the_extension_and_clamping() {
    assert_eq!(OutputFormat::Flac.extension(), "flac");
    assert_eq!(OutputFormat::Wav.extension(), "wav");
    assert_eq!(OutputFormat::Mp3.extension(), "mp3");
    assert_eq!(OutputFormat::Vorbis.extension(), "ogg");
    assert_eq!(OutputFormat::Opus.extension(), "opus");
    assert!(OutputFormat::Flac.is_integer());
    assert!(!OutputFormat::Wav.is_integer());
    assert!(OutputFormat::Mp3.is_integer());
    assert!(!OutputFormat::Vorbis.is_integer(), "Vorbis stores floats");
    assert!(!OutputFormat::Opus.is_integer());
    assert_eq!(OutputFormat::Flac.label(), "FLAC");
    assert_eq!(OutputFormat::Mp3.label(), "MP3");
    assert_eq!(OutputFormat::Vorbis.label(), "Ogg");
    assert_eq!(OutputFormat::Opus.label(), "Opus");
}

#[test]
fn ticket76_the_bitrate_choices_and_defaults_match_the_contract() {
    assert!(!OutputFormat::Flac.supports_bitrate());
    assert!(!OutputFormat::Wav.supports_bitrate());
    assert!(OutputFormat::Mp3.supports_bitrate());
    assert!(OutputFormat::Vorbis.supports_bitrate());
    assert!(OutputFormat::Opus.supports_bitrate());
    assert_eq!(OutputFormat::Flac.default_bitrate(), None);
    assert_eq!(OutputFormat::Wav.default_bitrate(), None);
    assert_eq!(OutputFormat::Mp3.default_bitrate(), Some(Bitrate::Kbps320));
    assert_eq!(
        OutputFormat::Vorbis.default_bitrate(),
        Some(Bitrate::Kbps320)
    );
    assert_eq!(OutputFormat::Opus.default_bitrate(), Some(Bitrate::Kbps256));
    assert_eq!(
        OutputFormat::Mp3.allowed_bitrates(),
        &[
            Bitrate::Kbps128,
            Bitrate::Kbps192,
            Bitrate::Kbps256,
            Bitrate::Kbps320
        ]
    );
    assert_eq!(
        OutputFormat::Opus.allowed_bitrates(),
        &[
            Bitrate::Kbps128,
            Bitrate::Kbps192,
            Bitrate::Kbps256,
            Bitrate::Kbps320
        ]
    );
    assert_eq!(
        OutputFormat::Vorbis.allowed_bitrates(),
        &[
            Bitrate::Kbps128,
            Bitrate::Kbps192,
            Bitrate::Kbps256,
            Bitrate::Kbps320,
            Bitrate::Kbps500
        ]
    );
    for (kbps, bitrate) in [
        (128, Bitrate::Kbps128),
        (192, Bitrate::Kbps192),
        (256, Bitrate::Kbps256),
        (320, Bitrate::Kbps320),
        (500, Bitrate::Kbps500),
    ] {
        assert_eq!(Bitrate::from_kbps(kbps), Some(bitrate));
        assert_eq!(bitrate.kbps(), kbps);
    }
    assert_eq!(Bitrate::from_kbps(100), None);
    assert_eq!(Bitrate::from_kbps(0), None);
}

#[test]
fn ticket76_500_is_refused_for_mp3_and_opus_with_a_clear_text() {
    for (format, name) in [(OutputFormat::Mp3, "MP3"), (OutputFormat::Opus, "Opus")] {
        let error = format
            .resolve_bitrate(Some(Bitrate::Kbps500))
            .expect_err("500 kb/s is refused for MP3 and Opus");
        assert!(error.contains("500 kb/s"), "{format:?}: {error}");
        assert!(error.contains(name), "{format:?}: {error}");
        assert!(
            error.contains("128, 192, 256, or 320"),
            "{format:?}: {error}"
        );
    }
    assert_eq!(
        OutputFormat::Vorbis.resolve_bitrate(Some(Bitrate::Kbps500)),
        Ok(Some(Bitrate::Kbps500))
    );
    assert_eq!(
        OutputFormat::Mp3.resolve_bitrate(None),
        Ok(Some(Bitrate::Kbps320))
    );
    assert_eq!(
        OutputFormat::Vorbis.resolve_bitrate(None),
        Ok(Some(Bitrate::Kbps320))
    );
    assert_eq!(
        OutputFormat::Opus.resolve_bitrate(None),
        Ok(Some(Bitrate::Kbps256))
    );
    for format in [OutputFormat::Flac, OutputFormat::Wav] {
        let error = format
            .resolve_bitrate(Some(Bitrate::Kbps320))
            .expect_err("FLAC and WAV have no bitrate");
        assert!(error.contains("no bitrate choice"), "{format:?}: {error}");
        assert_eq!(format.resolve_bitrate(None), Ok(None));
    }
}

#[test]
fn ticket76_an_invalid_bitrate_fails_before_the_output_exists() {
    let dir = scratch("invalid");
    let audio = AudioBuffer::new(44_100, vec![vec![0.0; 64], vec![0.0; 64]]);
    for (format, target) in [
        (OutputFormat::Mp3, dir.join("out.mp3")),
        (OutputFormat::Opus, dir.join("out.opus")),
    ] {
        let error =
            encode_with_bitrate(&audio, &target, format, Some(Bitrate::Kbps500), None, None)
                .expect_err("500 kb/s is refused for MP3 and Opus");
        assert!(error.to_string().contains("500 kb/s"), "{error}");
        assert!(!target.exists(), "a refused encode writes no file");
    }
    let flac = dir.join("out.flac");
    let error = encode_with_bitrate(
        &audio,
        &flac,
        OutputFormat::Flac,
        Some(Bitrate::Kbps320),
        None,
        None,
    )
    .expect_err("FLAC has no bitrate choice");
    assert!(error.to_string().contains("no bitrate choice"), "{error}");
    assert!(!flac.exists());
    let _ = std::fs::remove_dir_all(&dir);
}
