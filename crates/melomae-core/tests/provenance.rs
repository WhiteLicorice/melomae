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

use lofty::config::{ParseOptions, WriteOptions};
use lofty::file::AudioFile;
use lofty::ogg::tag::VorbisComments;
use lofty::prelude::TagExt;
use sha2::{Digest, Sha256};

use melomae_core::decode::{decode_file_with_sha256, AudioBuffer, DecodeErrorKind};
use melomae_core::encode::{encode, encode_with_tags, OutputFormat};
use melomae_core::inference::{Device, RestoreSettings};
use melomae_core::provenance::{self, Provenance, Restore, CHECKPOINT_SHA256, FIELD, KEYS};
use melomae_core::store::{HistoryResult, HistoryRow, Store, Verdict};
use melomae_core::tag_copy::{read_tags, CustomField, TagSet};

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

/// The provenance field name in lowercase. Only case differs from [`FIELD`].
const LOWERCASE_FIELD: &str = "melomae_provenance";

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

/// Every provenance value in a tag set, in order.
fn provenance_values_of(tags: &TagSet) -> Vec<String> {
    tags.custom()
        .iter()
        .filter(|field| field.name().eq_ignore_ascii_case(FIELD))
        .flat_map(|field| field.values().to_vec())
        .collect()
}

/// The values of the one canonical provenance field of a tag set for `format`.
///
/// A WAV output matches the field name exactly, because an ID3 `TXXX` description is case
/// sensitive. A FLAC or Opus output matches without case, because Vorbis comment keys ignore
/// case. The assertion fails when no field matches or when two fields match, so a second field
/// with the canonical name cannot hide behind a flattened list of values.
fn canonical_values(tags: &TagSet, format: OutputFormat) -> Vec<String> {
    let canonical: Vec<&CustomField> = tags
        .custom()
        .iter()
        .filter(|field| match format {
            OutputFormat::Wav => field.name() == FIELD,
            OutputFormat::Flac | OutputFormat::Opus => field.name().eq_ignore_ascii_case(FIELD),
        })
        .collect();
    let names: Vec<&str> = tags.custom().iter().map(|field| field.name()).collect();
    assert_eq!(
        canonical.len(),
        1,
        "exactly one canonical provenance field for {format:?}: {names:?}"
    );
    canonical[0].values().to_vec()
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
        provenance::stamp(&mut tags, &value, format);
        let output = dir.path().join(format!("out.{extension}"));
        let (_, unsupported) =
            encode_with_tags(&audio(), &output, format, Some(&tags)).expect("encode the output");
        assert!(
            unsupported.is_empty(),
            "{extension}: the provenance field must fit: {unsupported:?}"
        );

        let written = read_tags(&output).expect("read the output tags");
        assert_eq!(
            canonical_values(&written, format),
            vec![value.clone()],
            "{extension}: exactly one canonical field holds the value"
        );
        let values = provenance_values_of(&written);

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
        provenance::stamp(&mut tags, &value, format);
        assert_eq!(
            canonical_values(&tags, format),
            vec![EARLIER.to_string(), value.clone()],
            "{extension}: the stamp puts both values in the one canonical field"
        );
        let output = dir.path().join(format!("out.{extension}"));
        encode_with_tags(&audio(), &output, format, Some(&tags)).expect("encode the output");
        let written = read_tags(&output).expect("read the output tags");
        assert_eq!(
            canonical_values(&written, format),
            vec![EARLIER.to_string(), value.clone()],
            "{extension}: one canonical field holds the earlier value, then the new one"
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
        provenance::stamp(&mut tags, &value, format);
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
    // chunk, so this test proves the hash covers the bytes after the audio too. That the bytes
    // the decoder reads feed the hash is covered by the unit test in `decode/hash.rs`.
    let input = dir.path().join("input.wav");
    let mut tags = TagSet::default();
    provenance::stamp(&mut tags, EARLIER, OutputFormat::Wav);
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

/// A WAV source whose only provenance field has the lowercase name, written with lofty's own
/// ID3 writer, so the fixture does not depend on the code under test.
fn wav_source_with_lowercase_field(dir: &Path) -> PathBuf {
    let source = dir.join("lowercase.wav");
    encode(&audio(), &source, OutputFormat::Wav).expect("encode the source");
    let mut file = fs::File::open(&source).expect("open the WAV source");
    let wav = lofty::iff::wav::WavFile::read_from(&mut file, ParseOptions::new())
        .expect("read the WAV source");
    let mut id3 = wav.id3v2().cloned().unwrap_or_default();
    id3.insert_user_text(LOWERCASE_FIELD.to_string(), EARLIER.to_string());
    id3.save_to_path(&source, WriteOptions::default())
        .expect("write the lowercase field");
    source
}

/// A FLAC source whose only provenance field has the lowercase name, written with lofty's own
/// Vorbis writer, so the fixture does not depend on the code under test.
fn flac_source_with_lowercase_field(dir: &Path) -> PathBuf {
    let source = dir.join("lowercase.flac");
    encode(&audio(), &source, OutputFormat::Flac).expect("encode the source");
    let mut comments = VorbisComments::new();
    comments.push(LOWERCASE_FIELD.to_string(), EARLIER.to_string());
    comments
        .save_to_path(&source, WriteOptions::default())
        .expect("write the source tags");
    source
}

/// Every field whose name matches the provenance field without case, as `(name, values)` pairs
/// sorted by name.
fn provenance_fields(tags: &TagSet) -> Vec<(String, Vec<String>)> {
    let mut fields: Vec<(String, Vec<String>)> = tags
        .custom()
        .iter()
        .filter(|field| field.name().eq_ignore_ascii_case(FIELD))
        .map(|field| (field.name().to_string(), field.values().to_vec()))
        .collect();
    fields.sort();
    fields
}

#[test]
fn a_failed_decode_carries_the_input_hash() {
    let dir = TempDir::new("melomae-provenance-failed-hash");
    let input = dir.path().join("truncated.wav");
    encode(&audio(), &input, OutputFormat::Wav).expect("encode the input");
    let bytes = fs::read(&input).expect("read the input");
    let truncated = &bytes[..bytes.len() / 2];
    fs::write(&input, truncated).expect("truncate the input");
    let expected = format!("{:x}", Sha256::digest(truncated));

    let error = decode_file_with_sha256(&input).expect_err("a truncated file must fail");
    assert_eq!(
        error.input_sha256(),
        Some(expected.as_str()),
        "the error carries the hash of the whole file"
    );
    assert_eq!(error.error().path(), input.as_path());
}

#[test]
fn an_unopenable_file_carries_no_hash() {
    let dir = TempDir::new("melomae-provenance-no-hash");
    let missing = dir.path().join("missing.wav");

    let error = decode_file_with_sha256(&missing).expect_err("a missing file must fail");
    assert_eq!(
        error.input_sha256(),
        None,
        "a file that cannot be opened has no hash"
    );
    assert_eq!(error.error().kind(), DecodeErrorKind::Io);
}

#[test]
fn provenance_lowercase_field_keeps_an_earlier_value_in_every_output() {
    let dir = TempDir::new("melomae-provenance-lowercase");
    let value = restored().value();
    let sources = [
        (
            "wav",
            read_tags(&wav_source_with_lowercase_field(dir.path())).expect("read the WAV source"),
        ),
        (
            "flac",
            read_tags(&flac_source_with_lowercase_field(dir.path())).expect("read the FLAC source"),
        ),
    ];
    for (source_name, tags) in &sources {
        assert_eq!(
            provenance_fields(tags),
            vec![(LOWERCASE_FIELD.to_string(), vec![EARLIER.to_string()])],
            "{source_name}: the fixture holds one lowercase value"
        );
    }

    // A WAV output keeps the lowercase field apart and holds the new value under the canonical
    // name, because a `TXXX` description is case sensitive. A FLAC or Opus output matches
    // without case, so the new value joins the lowercase field. SRS section 8.7 keeps the
    // earlier value in every output.
    let joined = vec![(
        LOWERCASE_FIELD.to_string(),
        vec![EARLIER.to_string(), value.clone()],
    )];
    let split = vec![
        (FIELD.to_string(), vec![value.clone()]),
        (LOWERCASE_FIELD.to_string(), vec![EARLIER.to_string()]),
    ];
    for (source_name, source_tags) in &sources {
        for (format, extension) in OUTPUTS {
            let mut tags = source_tags.clone();
            provenance::stamp(&mut tags, &value, format);
            let output = dir
                .path()
                .join(format!("{source_name}-to-{extension}.{extension}"));
            encode_with_tags(&audio(), &output, format, Some(&tags)).expect("encode the output");
            let written = read_tags(&output).expect("read the output tags");
            let expected = if format == OutputFormat::Wav {
                &split
            } else {
                &joined
            };
            assert_eq!(
                &provenance_fields(&written),
                expected,
                "{source_name} to {extension}"
            );
        }
    }
}
