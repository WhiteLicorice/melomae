//! Restore provenance in every output and the input hash of the history row (task 31).
//!
//! SRS §8.5 and §8.6 define the field and its value. SRS §8.7 keeps earlier values and every other
//! field. SRS §8.8 defines the history row, whose input SHA-256 the decoder computes while it reads
//! the input.

mod common;
mod setup;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use lofty::config::WriteOptions;
use lofty::ogg::tag::VorbisComments;
use lofty::prelude::TagExt;
use sha2::{Digest, Sha256};

use melomae_core::decode::{decode_file_with_sha256, AudioBuffer};
use melomae_core::encode::{encode, encode_with_tags, OutputFormat};
use melomae_core::inference::{Device, RestoreSettings};
use melomae_core::provenance::{self, Provenance, Restore, CHECKPOINT_SHA256, FIELD, KEYS};
use melomae_core::store::{HistoryResult, HistoryRow, Store, Verdict};
use melomae_core::tag_copy::{read_tags, TagSet};

use crate::common::sine;
use crate::setup::TempDir;

/// The output formats of SRS §7, with a file-name extension.
const OUTPUTS: [(OutputFormat, &str); 3] = [
    (OutputFormat::Flac, "flac"),
    (OutputFormat::Wav, "wav"),
    (OutputFormat::Opus, "opus"),
];

/// A provenance value from an earlier restore. Made up, like the other fixture values.
const EARLIER: &str = "melomae=0.0.1 model=apollo sha256=99d9af7f1ff20e63c393035513a655392818d66b4d7fc23d658175c1f15e8d76 device=gpu chunk=10/1/1 date=2026-01-02T03:04:05Z";

/// A user comment in the source. It must reach the output unchanged.
const USER_COMMENT: &str = "Ripped from my own CD; keep this note";

/// A title in the source.
const TITLE: &str = "Fixture Title";

/// Half a second of stereo sine at 44.1 kHz.
fn audio() -> AudioBuffer {
    let plane = sine(44_100, 440.0, 0.25, 22_050);
    AudioBuffer::new(44_100, vec![plane.clone(), plane])
}

/// A restore on the CPU at the shipping chunk settings, dated 2026-12-11 14:40:00 UTC.
fn restored() -> Provenance {
    Provenance {
        restore: Some(Restore {
            device: Device::Cpu,
            settings: RestoreSettings {
                chunk_seconds: Some(20.0),
                overlap_seconds: 1.0,
                chunk_pad_seconds: 1.0,
            },
        }),
        date: UNIX_EPOCH + Duration::from_secs(1_797_000_000),
    }
}

/// Every provenance value in a file, in order.
fn provenance_values(path: &Path) -> Vec<String> {
    let tags = read_tags(path).expect("read the output tags");
    provenance_values_of(&tags)
}

/// Every provenance value in a tag set, in order.
fn provenance_values_of(tags: &TagSet) -> Vec<String> {
    tags.custom()
        .iter()
        .filter(|field| field.name().eq_ignore_ascii_case(FIELD))
        .flat_map(|field| field.values().to_vec())
        .collect()
}

/// Every field of a tag set except the provenance field, as sorted `(name, value)` pairs.
fn other_fields(tags: &TagSet) -> Vec<(String, String)> {
    let mut pairs: Vec<(String, String)> = Vec::new();
    for item in tags.standard() {
        let value = item
            .value()
            .text()
            .or_else(|| item.value().locator())
            .unwrap_or_default();
        pairs.push((format!("{:?}", item.key()), value.to_string()));
    }
    for field in tags.custom() {
        if field.name().eq_ignore_ascii_case(FIELD) {
            continue;
        }
        for value in field.values() {
            pairs.push((field.name().to_string(), value.clone()));
        }
    }
    pairs.sort();
    pairs
}

/// A FLAC source with one earlier provenance value, a user comment, and a title, written with
/// lofty's own Vorbis writer, so the fixture does not depend on the code under test.
fn source_with_history(dir: &Path) -> PathBuf {
    let source = dir.join("source.flac");
    encode(&audio(), &source, OutputFormat::Flac).expect("encode the source");
    let mut comments = VorbisComments::new();
    comments.push("TITLE".to_string(), TITLE.to_string());
    comments.push("COMMENT".to_string(), USER_COMMENT.to_string());
    comments.push(FIELD.to_string(), EARLIER.to_string());
    comments
        .save_to_path(&source, WriteOptions::default())
        .expect("write the source tags");
    source
}

#[test]
fn provenance_reads_back_and_parses_in_every_output_format() {
    let dir = TempDir::new("melomae-provenance-formats");
    let value = restored().value();
    for (format, extension) in OUTPUTS {
        let mut tags = TagSet::default();
        provenance::stamp(&mut tags, &value);
        let output = dir.path().join(format!("out.{extension}"));
        let (_, unsupported) =
            encode_with_tags(&audio(), &output, format, Some(&tags)).expect("encode the output");
        assert!(
            unsupported.is_empty(),
            "{extension}: the provenance field must fit: {unsupported:?}"
        );

        let values = provenance_values(&output);
        assert_eq!(values, vec![value.clone()], "{extension}: one value");

        let parsed = provenance::parse(&values[0]).expect("the value parses");
        let keys: Vec<&str> = parsed.iter().map(|(key, _)| key.as_str()).collect();
        assert_eq!(keys, KEYS, "{extension}: the six keys in order");
        let get = |key: &str| {
            parsed
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value.as_str())
                .unwrap()
        };
        assert_eq!(get("melomae"), melomae_core::VERSION);
        assert_eq!(get("model"), "apollo");
        assert_eq!(get("sha256"), CHECKPOINT_SHA256);
        assert_eq!(get("device"), "cpu");
        assert_eq!(get("chunk"), "20/1/1");
        assert_eq!(get("date"), "2026-12-11T14:40:00Z");
    }
}

#[test]
fn provenance_keeps_an_earlier_value_and_adds_the_new_one() {
    let dir = TempDir::new("melomae-provenance-earlier");
    let source = source_with_history(dir.path());
    let source_tags = read_tags(&source).expect("read the source tags");
    assert_eq!(
        provenance_values_of(&source_tags),
        vec![EARLIER.to_string()],
        "the fixture holds one earlier value"
    );

    let value = restored().value();
    for (format, extension) in OUTPUTS {
        let mut tags = source_tags.clone();
        provenance::stamp(&mut tags, &value);
        let output = dir.path().join(format!("out.{extension}"));
        encode_with_tags(&audio(), &output, format, Some(&tags)).expect("encode the output");
        assert_eq!(
            provenance_values(&output),
            vec![EARLIER.to_string(), value.clone()],
            "{extension}: the earlier value, then the new one"
        );
    }
}

#[test]
fn provenance_never_changes_a_user_comment_or_any_other_field() {
    let dir = TempDir::new("melomae-provenance-comment");
    let source = source_with_history(dir.path());
    let source_tags = read_tags(&source).expect("read the source tags");
    let expected = other_fields(&source_tags);
    assert!(
        expected
            .iter()
            .any(|(name, value)| name == "Comment" && value == USER_COMMENT),
        "the fixture holds the user comment: {expected:?}"
    );

    // The tag copier itself transforms some fields, such as the Vorbis vendor string. So the
    // stamped output is compared with an output of the same tags without the stamp.
    let value = restored().value();
    for (format, extension) in OUTPUTS {
        let mut tags = source_tags.clone();
        provenance::stamp(&mut tags, &value);
        assert_eq!(
            other_fields(&tags),
            expected,
            "{extension}: the stamp changes only the provenance field"
        );
        let plain = dir.path().join(format!("plain.{extension}"));
        encode_with_tags(&audio(), &plain, format, Some(&source_tags)).expect("encode plain");
        let stamped = dir.path().join(format!("stamped.{extension}"));
        encode_with_tags(&audio(), &stamped, format, Some(&tags)).expect("encode stamped");
        let written = other_fields(&read_tags(&stamped).expect("read the stamped tags"));
        assert_eq!(
            written,
            other_fields(&read_tags(&plain).expect("read the plain tags")),
            "{extension}: every other field reads back as it does without the stamp"
        );
        assert!(
            written
                .iter()
                .any(|(name, value)| name == "Comment" && value == USER_COMMENT),
            "{extension}: the user comment reads back unchanged: {written:?}"
        );
    }
}

#[test]
fn provenance_history_row_holds_the_input_sha256() {
    let dir = TempDir::new("melomae-provenance-history");

    // A WAV input whose ID3 chunk follows the audio. The decoder stops at the end of the `data`
    // chunk, so the hash must also cover the bytes the decoder never reads.
    let input = dir.path().join("input.wav");
    let mut tags = TagSet::default();
    provenance::stamp(&mut tags, EARLIER);
    encode_with_tags(&audio(), &input, OutputFormat::Wav, Some(&tags)).expect("encode the input");
    let bytes = fs::read(&input).expect("read the input");
    let data = bytes
        .windows(4)
        .position(|window| window == b"data")
        .expect("the input has a data chunk");
    let data_len = u32::from_le_bytes(bytes[data + 4..data + 8].try_into().unwrap()) as usize;
    assert!(
        data + 8 + data_len < bytes.len(),
        "the fixture must hold bytes after the audio"
    );
    let expected = format!("{:x}", Sha256::digest(&bytes));

    let (decoded, input_sha256) = decode_file_with_sha256(&input).expect("decode the input");
    assert_eq!(decoded.channel_count(), 2);
    assert_eq!(
        input_sha256, expected,
        "the decode hash matches a separate hash"
    );

    let store = Store::open(dir.path().join("history.db")).expect("open the store");
    let value = restored().value();
    store
        .insert_history(&HistoryRow {
            input_path: input.to_string_lossy().into_owned(),
            input_sha256,
            output_path: Some(dir.path().join("out.flac").to_string_lossy().into_owned()),
            verdict: Some(Verdict::Restore),
            settings: None,
            provenance: Some(value.clone()),
            result: HistoryResult::Restored,
            recorded_at: 1_797_000_000,
        })
        .expect("insert the history row");
    let rows = store.history().expect("read the history");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].input_sha256, expected);
    assert_eq!(rows[0].provenance.as_deref(), Some(value.as_str()));
}
