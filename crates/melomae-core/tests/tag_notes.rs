#![allow(dead_code)]

//! Tag note tests with synthetic tags. Every value is made up.

mod common;
mod setup;

#[path = "setup/tag_fixtures.rs"]
mod tag_fixtures;

use std::path::Path;

use lofty::config::WriteOptions;
use lofty::ogg::tag::VorbisComments;
use lofty::prelude::TagExt;

use melomae_core::decode::decode_file;
use melomae_core::encode::{encode, OutputFormat};
use melomae_core::tag_copy::read_tags;

use crate::tag_fixtures::{native_pairs, NativeKind};

/// Replace the Vorbis comments of an existing FLAC or Opus file with the given fields.
fn write_vorbis(path: &Path, items: &[(&str, &str)]) {
    let mut comments = VorbisComments::new();
    for (key, value) in items {
        comments.push((*key).to_string(), (*value).to_string());
    }
    comments
        .save_to_path(path, WriteOptions::default())
        .expect("write the Vorbis comments");
}

/// A one-second stereo Opus file with no tags.
fn bare_opus(path: &Path) {
    let audio = melomae_core::decode::AudioBuffer::new(
        44_100,
        vec![
            common::sine(44_100, 440.0, 0.4, 44_100),
            common::sine(44_100, 660.0, 0.4, 44_100),
        ],
    );
    let (result, _) = encode(&audio, path, OutputFormat::Opus, None, None).expect("encode Opus");
    assert!(matches!(
        result,
        melomae_core::encode::EncodeResult::Complete(_)
    ));
}

/// A text field with no ID3 frame of its own goes into TXXX with its portable name in MP3 and
/// WAV. Both DESCRIPTION values survive in order, and reading the MP3 back gives DESCRIPTION
/// back to FLAC and Opus with no double entry.
#[test]
fn synthetic_description_survives_in_mp3_wav_and_comes_back_once() {
    let dir = setup::TempDir::new("melomae-tag-description");
    let opus = dir.join("source.opus");
    bare_opus(&opus);
    let description_text = "Fixture line one\nFixture line two";
    let description_address = "https://example.invalid/fixture-address";
    write_vorbis(
        &opus,
        &[
            ("language", "eng"),
            ("encoder", "FixtureEncoder 1.0"),
            ("title", "Fixture Title"),
            ("date", "20200427"),
            ("description", description_text),
            ("synopsis", "Fixture synopsis text"),
            ("purl", "https://example.invalid/fixture-purl"),
            ("DESCRIPTION", description_address),
            ("artist", "Fixture Artist"),
            ("genre", "Music"),
            ("album", "Fixture Album"),
        ],
    );
    let tags = read_tags(&opus).expect("read the synthetic Opus tags");
    let audio = decode_file(&opus).expect("decode the synthetic Opus");

    for (format, kind, extension) in [
        (OutputFormat::Mp3, NativeKind::Mp3, "mp3"),
        (OutputFormat::Wav, NativeKind::Wav, "wav"),
    ] {
        let target = dir.join(&format!("described.{extension}"));
        let (_, report) = encode(&audio, &target, format, Some(&tags), None)
            .unwrap_or_else(|error| panic!("-> {extension}: {error}"));
        assert!(
            report.is_empty(),
            "{extension}: no field is lost, got {report:?}"
        );
        let pairs = native_pairs(&target, kind);
        assert!(
            pairs.contains(&("TSSE".to_string(), "FixtureEncoder 1.0".to_string())),
            "{extension}: encoder must stay TSSE, got {pairs:?}"
        );
        assert!(
            pairs.contains(&("TDRC".to_string(), "2020-04-27".to_string())),
            "{extension}: date must stay TDRC, got {pairs:?}"
        );
        let description = pairs
            .iter()
            .find(|(key, _)| key == "TXXX:DESCRIPTION")
            .map(|(_, value)| value.split('\0').collect::<Vec<_>>());
        assert_eq!(
            description,
            Some(vec![description_text, description_address]),
            "{extension}: both DESCRIPTION values must survive in order"
        );

        let written = read_tags(&target).expect("read the described output");
        let description_field = written
            .custom()
            .iter()
            .find(|field| field.name() == "DESCRIPTION")
            .expect("the output holds a DESCRIPTION custom field");
        assert_eq!(
            description_field.values(),
            &[
                description_text.to_string(),
                description_address.to_string()
            ],
            "{extension}: both DESCRIPTION values stay in order"
        );
    }

    // Read the MP3 back and restore it to FLAC and Opus: DESCRIPTION comes back once with both
    // values, and is not duplicated by the standard and custom paths.
    let mp3 = dir.join("described.mp3");
    let mp3_tags = read_tags(&mp3).expect("read the MP3 tags back");
    let mp3_audio = decode_file(&mp3).expect("decode the MP3");
    for (format, kind, extension) in [
        (OutputFormat::Flac, NativeKind::Flac, "flac"),
        (OutputFormat::Opus, NativeKind::Opus, "opus"),
    ] {
        let target = dir.join(&format!("restored.{extension}"));
        let (_, report) = encode(&mp3_audio, &target, format, Some(&mp3_tags), None)
            .unwrap_or_else(|error| panic!("-> {extension}: {error}"));
        assert!(report.is_empty(), "{extension}: got {report:?}");
        let pairs = native_pairs(&target, kind);
        let values: Vec<&str> = pairs
            .iter()
            .filter(|(key, _)| key.eq_ignore_ascii_case("DESCRIPTION"))
            .map(|(_, value)| value.as_str())
            .collect();
        assert_eq!(
            values,
            vec![description_text, description_address],
            "{extension}: DESCRIPTION must come back once with both values in order"
        );
        let written = read_tags(&target).expect("read the restored output");
        let description_values: Vec<&str> = written
            .standard()
            .iter()
            .filter(|item| item.key() == lofty::tag::ItemKey::Description)
            .filter_map(|item| item.value().text())
            .collect();
        assert_eq!(
            description_values,
            vec![description_text, description_address],
            "{extension}: the restored DESCRIPTION values stay in order"
        );
        assert!(
            !written
                .custom()
                .iter()
                .any(|field| field.name().eq_ignore_ascii_case("DESCRIPTION")),
            "{extension}: DESCRIPTION must not appear twice"
        );
    }
}
