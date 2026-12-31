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
use melomae_core::encode::{encode, OutputFormat};
use melomae_core::inference::{Device, RestoreSettings};
use melomae_core::provenance::{self, Provenance, Restore, CHECKPOINT_SHA256, FIELD, KEYS};
use melomae_core::store::{HistoryDevice, HistoryResult, HistoryRow, Store, Verdict};
use melomae_core::tag_copy::{read_tags, CustomField, TagSet};

use crate::common::sine;
use crate::setup::TempDir;

/// The output formats of SRS §7, with a file-name extension.
const OUTPUTS: [(OutputFormat, &str); 5] = [
    (OutputFormat::Flac, "flac"),
    (OutputFormat::Wav, "wav"),
    (OutputFormat::Mp3, "mp3"),
    (OutputFormat::Vorbis, "ogg"),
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
            OutputFormat::Wav | OutputFormat::Mp3 => field.name() == FIELD,
            OutputFormat::Flac | OutputFormat::Vorbis | OutputFormat::Opus => {
                field.name().eq_ignore_ascii_case(FIELD)
            }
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
    encode(&audio(), &source, OutputFormat::Flac, None, None).expect("encode the source");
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
            encode(&audio(), &output, format, Some(&tags), None).expect("encode the output");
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
        encode(&audio(), &output, format, Some(&tags), None).expect("encode the output");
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
        encode(&audio(), &plain, format, Some(&source_tags), None).expect("encode plain");
        let stamped = dir.path().join(format!("stamped.{extension}"));
        encode(&audio(), &stamped, format, Some(&tags), None).expect("encode stamped");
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
    encode(&audio(), &input, OutputFormat::Wav, Some(&tags), None).expect("encode the input");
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
            input_sha256: Some(input_sha256),
            output_path: Some(dir.path().join("out.flac").to_string_lossy().into_owned()),
            verdict: Some(Verdict::Restore),
            settings: None,
            provenance: Some(value.clone()),
            result: HistoryResult::Restored,
            recorded_at: 1_797_000_000,
            restore_ran: Some(true),
            device: Some(HistoryDevice::Gpu),
            bitrate_kbps: None,
        })
        .expect("insert the history row");
    let rows = store.history().expect("read the history");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].input_sha256.as_deref(), Some(expected.as_str()));
    assert_eq!(rows[0].provenance.as_deref(), Some(value.as_str()));
}

/// A WAV source whose only provenance field has the lowercase name, written with lofty's own
/// ID3 writer, so the fixture does not depend on the code under test.
fn wav_source_with_lowercase_field(dir: &Path) -> PathBuf {
    let source = dir.join("lowercase.wav");
    encode(&audio(), &source, OutputFormat::Wav, None, None).expect("encode the source");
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
    encode(&audio(), &source, OutputFormat::Flac, None, None).expect("encode the source");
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
    encode(&audio(), &input, OutputFormat::Wav, None, None).expect("encode the input");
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
            encode(&audio(), &output, format, Some(&tags), None).expect("encode the output");
            let written = read_tags(&output).expect("read the output tags");
            let expected = if matches!(format, OutputFormat::Wav | OutputFormat::Mp3) {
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

/// A second earlier provenance value. It differs from [`EARLIER`] and from the new value.
const SECOND: &str =
    "melomae=0.0.0 model=none sha256=none device=none chunk=none date=2025-01-01T00:00:00Z";

/// The values of a user field that holds one value under each of two cases.
/// The stamp must never merge or rename this field.
const KEEP_UPPER: (&str, &str) = ("X-KEEP", "keep-upper");
const KEEP_LOWER: (&str, &str) = ("x-keep", "keep-lower");

/// Every field whose name matches `name` without case, as `(name, values)` pairs sorted by name.
fn fields_named(tags: &TagSet, name: &str) -> Vec<(String, Vec<String>)> {
    let mut fields: Vec<(String, Vec<String>)> = tags
        .custom()
        .iter()
        .filter(|field| field.name().eq_ignore_ascii_case(name))
        .map(|field| (field.name().to_string(), field.values().to_vec()))
        .collect();
    fields.sort();
    fields
}

/// A WAV source with the provenance field under the lowercase name first and the canonical name
/// second, written with lofty's own ID3 writer.
fn wav_source_with_both_case_fields(dir: &Path) -> PathBuf {
    let source = dir.join("both-cases.wav");
    encode(&audio(), &source, OutputFormat::Wav, None, None).expect("encode the source");
    let mut file = fs::File::open(&source).expect("open the WAV source");
    let wav = lofty::iff::wav::WavFile::read_from(&mut file, ParseOptions::new())
        .expect("read the WAV source");
    let mut id3 = wav.id3v2().cloned().unwrap_or_default();
    id3.insert_user_text(LOWERCASE_FIELD.to_string(), EARLIER.to_string());
    id3.insert_user_text(FIELD.to_string(), SECOND.to_string());
    id3.insert_user_text(KEEP_UPPER.0.to_string(), KEEP_UPPER.1.to_string());
    id3.insert_user_text(KEEP_LOWER.0.to_string(), KEEP_LOWER.1.to_string());
    id3.save_to_path(&source, WriteOptions::default())
        .expect("write the source fields");
    source
}

/// A FLAC source with the provenance field under the canonical name first and the lowercase
/// name second, written with lofty's own Vorbis writer.
fn flac_source_with_both_case_fields(dir: &Path) -> PathBuf {
    let source = dir.join("both-cases.flac");
    encode(&audio(), &source, OutputFormat::Flac, None, None).expect("encode the source");
    let mut comments = VorbisComments::new();
    comments.push(FIELD.to_string(), EARLIER.to_string());
    comments.push(LOWERCASE_FIELD.to_string(), SECOND.to_string());
    comments.push(KEEP_UPPER.0.to_string(), KEEP_UPPER.1.to_string());
    comments.push(KEEP_LOWER.0.to_string(), KEEP_LOWER.1.to_string());
    comments
        .save_to_path(&source, WriteOptions::default())
        .expect("write the source fields");
    source
}

/// The `(key, value)` pairs of one Vorbis comment block body, in file order.
fn vorbis_block_pairs(body: &[u8]) -> Vec<(String, String)> {
    let vendor_len = u32::from_le_bytes(body[0..4].try_into().unwrap()) as usize;
    let mut pos = 4 + vendor_len;
    let count = u32::from_le_bytes(body[pos..pos + 4].try_into().unwrap()) as usize;
    pos += 4;
    let mut pairs = Vec::new();
    for _ in 0..count {
        let len = u32::from_le_bytes(body[pos..pos + 4].try_into().unwrap()) as usize;
        pos += 4;
        let entry = std::str::from_utf8(&body[pos..pos + len]).expect("comment text");
        pos += len;
        let (key, value) = entry.split_once('=').expect("the comment holds key=value");
        pairs.push((key.to_string(), value.to_string()));
    }
    pairs
}

/// The raw provenance pairs of a FLAC or Opus file, read from the file bytes.
///
/// A Vorbis reader merges keys that differ only in case, so the merged view
/// cannot show two raw keys. This reader takes the keys as the file holds
/// them.
fn raw_provenance_pairs(bytes: &[u8], format: OutputFormat) -> Vec<(String, String)> {
    let pairs = match format {
        OutputFormat::Flac => {
            assert_eq!(&bytes[0..4], b"fLaC", "the FLAC signature");
            let mut pos = 4;
            loop {
                let block_type = bytes[pos] & 0x7F;
                let len = ((bytes[pos + 1] as usize) << 16)
                    | ((bytes[pos + 2] as usize) << 8)
                    | bytes[pos + 3] as usize;
                if block_type == 4 {
                    break vorbis_block_pairs(&bytes[pos + 4..pos + 4 + len]);
                }
                pos += 4 + len;
            }
        }
        OutputFormat::Opus => {
            let start = bytes
                .windows(8)
                .position(|window| window == b"OpusTags".as_slice())
                .expect("the OpusTags packet")
                + 8;
            vorbis_block_pairs(&bytes[start..])
        }
        OutputFormat::Wav | OutputFormat::Mp3 => panic!("an ID3 file holds no Vorbis block"),
        OutputFormat::Vorbis => {
            let start = bytes
                .windows(24)
                .position(|window| &window[..7] == b"\x03vorbis")
                .expect("the Vorbis comment header")
                + 7;
            vorbis_block_pairs(&bytes[start..])
        }
    };
    pairs
        .into_iter()
        .filter(|(key, _)| key.eq_ignore_ascii_case(FIELD))
        .collect()
}

#[test]
fn provenance_joins_every_case_variant_for_a_vorbis_output() {
    let dir = TempDir::new("melomae-provenance-both-cases");
    let value = restored().value();
    let expected_other = vec![
        (KEEP_UPPER.0.to_string(), vec![KEEP_UPPER.1.to_string()]),
        (KEEP_LOWER.0.to_string(), vec![KEEP_LOWER.1.to_string()]),
    ];
    // Each source holds both case variants. The WAV source holds the lowercase
    // variant first. The FLAC source holds the canonical variant first. The
    // joined field keeps the first variant name. Values under one name keep
    // their order. The names follow in the order in which they first appear.
    // The new value comes last.
    let sources = [
        (
            "wav",
            read_tags(&wav_source_with_both_case_fields(dir.path())).expect("read the WAV source"),
            LOWERCASE_FIELD,
            vec![
                (FIELD.to_string(), vec![SECOND.to_string()]),
                (LOWERCASE_FIELD.to_string(), vec![EARLIER.to_string()]),
            ],
        ),
        (
            "flac",
            read_tags(&flac_source_with_both_case_fields(dir.path()))
                .expect("read the FLAC source"),
            FIELD,
            vec![
                (FIELD.to_string(), vec![EARLIER.to_string()]),
                (LOWERCASE_FIELD.to_string(), vec![SECOND.to_string()]),
            ],
        ),
    ];
    for (source_name, tags, _, fixture) in &sources {
        assert_eq!(
            &provenance_fields(tags),
            fixture,
            "{source_name}: the fixture holds both case variants"
        );
        assert_eq!(
            &fields_named(tags, KEEP_UPPER.0),
            &expected_other,
            "{source_name}: the fixture holds both cases of the user field"
        );
    }

    let earlier = [EARLIER.to_string(), SECOND.to_string()];
    for (source_name, source_tags, merged_name, _) in &sources {
        let mut merged = earlier.to_vec();
        merged.push(value.clone());
        for format in [OutputFormat::Flac, OutputFormat::Opus] {
            let extension = match format {
                OutputFormat::Flac => "flac",
                OutputFormat::Opus => "opus",
                OutputFormat::Vorbis => "ogg",
                OutputFormat::Wav | OutputFormat::Mp3 => {
                    unreachable!("the loop holds Vorbis formats only")
                }
            };
            let mut tags = source_tags.clone();
            provenance::stamp(&mut tags, &value, format);
            assert_eq!(
                provenance_fields(&tags),
                vec![((*merged_name).to_string(), merged.clone())],
                "{source_name} to {extension}: the stamp joins both variants in one field"
            );
            assert_eq!(
                fields_named(&tags, KEEP_UPPER.0),
                expected_other,
                "{source_name} to {extension}: the stamp leaves the user field apart"
            );

            let output = dir
                .path()
                .join(format!("{source_name}-both-to-{extension}.{extension}"));
            encode(&audio(), &output, format, Some(&tags), None).expect("encode the output");
            let written = read_tags(&output).expect("read the output tags");
            assert_eq!(
                provenance_fields(&written),
                vec![((*merged_name).to_string(), merged.clone())],
                "{source_name} to {extension}: one field holds every value"
            );
            assert_eq!(
                fields_named(&written, KEEP_UPPER.0),
                expected_other,
                "{source_name} to {extension}: the user field reads back apart"
            );

            let bytes = fs::read(&output).expect("read the output bytes");
            let raw = raw_provenance_pairs(&bytes, format);
            assert!(
                raw.iter().all(|(key, _)| key == merged_name),
                "{source_name} to {extension}: one raw key case: {raw:?}"
            );
            let raw_values: Vec<&str> = raw.iter().map(|(_, value)| value.as_str()).collect();
            assert_eq!(
                raw_values,
                merged.iter().map(String::as_str).collect::<Vec<_>>(),
                "{source_name} to {extension}: raw values grouped by name, new value last"
            );
        }
    }
}
