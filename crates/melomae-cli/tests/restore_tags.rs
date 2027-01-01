//! End-to-end tag tests for `melomae-cli restore`, through the real binary.
//!
//! The tests reuse the task 15 tag fixtures, so they build with the pinned ffmpeg
//! and read the output with the core tag reader. Apollo and ONNX Runtime are the
//! committed model and the fetched pinned release. These tests load the model, so
//! they run in the `heavy` slot only.

#![allow(dead_code)]

#[path = "../../melomae-core/tests/common/mod.rs"]
mod common;
#[path = "../../melomae-core/tests/setup/mod.rs"]
mod setup;
#[path = "../../melomae-core/tests/setup/tag_fixtures.rs"]
mod tag_fixtures;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Mutex, MutexGuard};

use lofty::picture::PictureType;
use lofty::tag::ItemKey;
use melomae_core::decode::decode_file;
use melomae_core::tag_copy::{read_tags, TagSet};

use common::{sine, write_wav_f32};
use setup::TempDir;
use tag_fixtures::{Source, TagFixtures};

/// The fixed chunk every restore test in this binary runs with, in seconds.
const TEST_CHUNK_SECONDS: &str = "6";

/// The repository root, from the CLI crate's manifest directory.
fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("the crate is two levels below the repository root")
        .to_path_buf()
}

/// The committed task 01 Apollo ONNX model.
fn model_path() -> PathBuf {
    repo_root().join("models").join("apollo.onnx")
}

/// The CLI binary under test.
fn cli() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_melomae-cli"))
}

/// Stop with `git lfs pull` guidance when a committed file is missing or is an LFS pointer.
fn require_lfs(path: &Path) {
    let bytes = fs::read(path).unwrap_or_else(|error| {
        panic!(
            "cannot read {} ({error}). Run: git lfs pull",
            path.display()
        )
    });
    assert!(
        !bytes.starts_with(b"version https://git-lfs.github.com/spec/v1"),
        "{} is a Git LFS pointer, not the data. Run: git lfs pull",
        path.display()
    );
}

/// Hold the one heavy restore at a time.
///
/// A restore uses several GB of memory. The lock keeps one model run at a time in
/// this binary, so the parallel tests cannot exhaust the machine together.
fn engine_lock() -> MutexGuard<'static, ()> {
    static ENGINE: Mutex<()> = Mutex::new(());
    ENGINE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Run `melomae-cli restore` at the fixed test chunk, with explicit model and runtime paths.
fn run_restore(input: &Path, output: &Path, format: &str) -> Output {
    Command::new(cli())
        .arg("restore")
        .arg(input)
        .arg(output)
        .args(["--format", format, "--device", "cpu"])
        .args(["--chunk-seconds", TEST_CHUNK_SECONDS])
        .arg("--model")
        .arg(model_path())
        .arg("--onnxruntime")
        .arg(setup::ort_library())
        .output()
        .expect("run the CLI")
}

/// Assert that a CLI run succeeded, with its stderr in the failure message.
fn assert_success(output: &Output) {
    assert!(
        output.status.success(),
        "the restore failed with {}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

/// The text values of one standard field in a tag set.
fn standard_values(tags: &TagSet, key: ItemKey) -> Vec<String> {
    tags.standard()
        .iter()
        .filter(|item| item.key() == key)
        .filter_map(|item| item.value().text().map(str::to_string))
        .collect()
}

/// Ticket 43 item 1: a CLI restore keeps the standard fields, the custom field,
/// and the front cover of the tag fixture in each output format.
#[test]
fn e2e_restore_keeps_tags_and_cover_in_every_format() {
    require_lfs(&model_path());
    let _engine = engine_lock();
    let fixtures = TagFixtures::build();
    let source = fixtures.path(Source::Flac);
    let dir = TempDir::new("melomae-cli-tags");

    for format in ["flac", "wav", "opus"] {
        let output = dir.join(&format!("restored.{format}"));
        let result = run_restore(&source, &output, format);
        assert_success(&result);

        let tags = read_tags(&output)
            .unwrap_or_else(|error| panic!("read the {format} output tags: {error}"));
        assert_eq!(
            standard_values(&tags, ItemKey::TrackTitle),
            vec![tag_fixtures::TITLE],
            "{format}: the title must survive"
        );
        assert_eq!(
            standard_values(&tags, ItemKey::Composer),
            tag_fixtures::COMPOSERS.to_vec(),
            "{format}: both composer values must survive"
        );
        let custom_values: Vec<&str> = tags
            .custom()
            .iter()
            .filter(|field| field.name() == tag_fixtures::CUSTOM_NAME)
            .flat_map(|field| field.values().iter().map(String::as_str))
            .collect();
        assert_eq!(
            custom_values,
            vec![tag_fixtures::CUSTOM_VALUE],
            "{format}: the custom field must survive"
        );
        assert!(
            tags.pictures()
                .iter()
                .any(|picture| picture.pic_type() == PictureType::CoverFront),
            "{format}: the front cover must survive, got {:?}",
            tags.pictures()
                .iter()
                .map(|picture| picture.pic_type())
                .collect::<Vec<_>>()
        );
    }
}

/// A CLI restore to WAV keeps the original year in a TXXX frame and names no loss on stderr.
#[test]
fn e2e_restore_keeps_the_field_wav_has_no_native_frame_for() {
    require_lfs(&model_path());
    let _engine = engine_lock();
    let fixtures = TagFixtures::build();
    let source = fixtures.path(Source::Flac);
    let dir = TempDir::new("melomae-cli-tags-wav-loss");
    let output = dir.join("restored.wav");

    let result = run_restore(&source, &output, "wav");
    assert_success(&result);
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(
        !stderr.contains("ORIGINALYEAR"),
        "the original year fits a WAV TXXX frame and must not be named as lost: {stderr}"
    );
    let tags = read_tags(&output).expect("read the WAV output tags");
    let original_year: Vec<&str> = tags
        .custom()
        .iter()
        .filter(|field| field.name() == tag_fixtures::ORIGINAL_YEAR_NAME)
        .flat_map(|field| field.values().iter().map(String::as_str))
        .collect();
    assert_eq!(
        original_year,
        vec![tag_fixtures::ORIGINAL_YEAR],
        "the original year must survive in the WAV TXXX frame"
    );
}

/// A source with no tags restores without error. The output holds no tags.
#[test]
fn e2e_restore_without_tags_succeeds() {
    require_lfs(&model_path());
    let _engine = engine_lock();
    let dir = TempDir::new("melomae-cli-tags-none");
    let input = dir.join("plain.wav");
    write_wav_f32(&input, 44_100, &[sine(44_100, 220.0, 0.4, 44_100)]);
    let output = dir.join("restored.flac");

    let result = run_restore(&input, &output, "flac");
    assert_success(&result);
    let tags = read_tags(&output).expect("read the output tags");
    assert!(
        tags.standard().is_empty() && tags.custom().is_empty() && tags.pictures().is_empty(),
        "an untagged source must give an untagged output: standard {:?} custom {:?} pictures {}",
        tags.standard(),
        tags.custom(),
        tags.pictures().len()
    );
}

/// Write a WAV that decodes but whose ID3 chunk no tag reader can parse.
///
/// The chunk holds an ID3v2 header with an invalid version. The WAV reader
/// skips the chunk by its size, so the audio still decodes. The tag reader
/// rejects the header.
fn write_wav_with_unreadable_tags(path: &Path) {
    let plain = path.with_extension("plain.wav");
    write_wav_f32(&plain, 44_100, &[sine(44_100, 220.0, 0.4, 44_100)]);
    let wav = fs::read(&plain).expect("read the plain WAV");
    assert!(
        wav.starts_with(b"RIFF"),
        "the plain WAV must start with RIFF"
    );

    let mut id3 = Vec::new();
    id3.extend_from_slice(b"ID3");
    id3.extend_from_slice(&[0xff, 0xff, 0x00]);
    id3.extend_from_slice(&[0x00, 0x00, 0x00, 0x00]);

    let mut corrupt = Vec::new();
    corrupt.extend_from_slice(&wav[..12]);
    corrupt.extend_from_slice(b"ID3 ");
    corrupt.extend_from_slice(&(id3.len() as u32).to_le_bytes());
    corrupt.extend_from_slice(&id3);
    if id3.len() % 2 == 1 {
        corrupt.push(0);
    }
    corrupt.extend_from_slice(&wav[12..]);
    let riff_size = (corrupt.len() - 8) as u32;
    corrupt[4..8].copy_from_slice(&riff_size.to_le_bytes());
    fs::write(path, &corrupt).expect("write the WAV with unreadable tags");
}

/// Ticket 43 item 4: a source with unreadable tags fails with a typed message.
/// It writes no output, tagged or untagged.
#[test]
fn e2e_restore_with_unreadable_tags_fails_without_output() {
    require_lfs(&model_path());
    let _engine = engine_lock();
    let dir = TempDir::new("melomae-cli-tags-unreadable");
    let input = dir.join("corrupt.wav");
    write_wav_with_unreadable_tags(&input);
    let output = dir.join("restored.flac");

    let result = run_restore(&input, &output, "flac");
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert_eq!(
        result.status.code(),
        Some(1),
        "unreadable tags must fail the run: {stderr}"
    );
    assert!(
        stderr.contains("tags") && stderr.contains("corrupt.wav"),
        "the message must name the tags and the file: {stderr}"
    );
    assert!(!output.exists(), "a failed tag read must write no output");
}

/// Ticket 43 fix: a WebM source has no tag reader in this stack. The restore
/// still runs. One stderr line says that its tags were not copied.
#[test]
fn e2e_restore_webm_runs_and_reports_the_tags_it_did_not_copy() {
    require_lfs(&model_path());
    let _engine = engine_lock();
    let fixtures = setup::Fixtures::build();
    let source = fixtures.path("opus_48000.webm");
    let dir = TempDir::new("melomae-cli-tags-webm");
    let output = dir.join("restored.flac");

    let result = run_restore(&source, &output, "flac");
    assert_success(&result);
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(
        stderr.contains("were not copied")
            && stderr.contains("opus_48000.webm")
            && stderr.contains("Melomae cannot read tags from this kind of file"),
        "the run must report the tags it did not copy and why: {stderr}"
    );
    let decoded = decode_file(&output).expect("decode the restored WebM output");
    assert_eq!(decoded.sample_rate(), 44_100);
    assert!(decoded.frames() > 0, "the output must hold audio");
}

/// An Ogg FLAC source has no tag reader
/// for the stream inside the Ogg container. The restore still runs.
/// One stderr line says that its tags were not copied.
/// The line uses words that are true for an Ogg file.
#[test]
fn e2e_restore_ogg_flac_runs_and_reports_the_tags_it_did_not_copy() {
    require_lfs(&model_path());
    let _engine = engine_lock();
    let dir = TempDir::new("melomae-cli-tags-ogg-flac");
    let source = dir.join("tone.ogg");
    let ffmpeg = std::process::Command::new(setup::ffmpeg())
        .args(["-hide_banner", "-loglevel", "error", "-y"])
        .args([
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=44100:duration=1",
        ])
        .args(["-metadata", "title=ProbeTitle"])
        .args(["-f", "ogg", "-c:a", "flac"])
        .arg(&source)
        .output()
        .expect("run the pinned ffmpeg");
    assert!(
        ffmpeg.status.success(),
        "ffmpeg failed: {}",
        String::from_utf8_lossy(&ffmpeg.stderr)
    );
    let output = dir.join("restored.flac");

    let result = run_restore(&source, &output, "flac");
    assert_success(&result);
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(
        stderr.contains("were not copied")
            && stderr.contains("tone.ogg")
            && stderr.contains("Melomae cannot read tags from this kind of file"),
        "the run must report the tags it did not copy and why: {stderr}"
    );
    let decoded = decode_file(&output).expect("decode the restored Ogg FLAC output");
    assert_eq!(decoded.sample_rate(), 44_100);
    assert!(decoded.frames() > 0, "the output must hold audio");
}

/// Ticket 43 fix: a damaged tag in a known container fails before the model
/// loads, even under an unlisted extension. The model path holds a dummy
/// file, so this test never loads Apollo. A pass proves the stop came first.
#[test]
fn e2e_restore_with_damaged_tags_under_an_unlisted_extension_fails_before_the_model() {
    let dir = TempDir::new("melomae-cli-tags-damaged-bin");
    let input = dir.join("corrupt.bin");
    write_wav_with_unreadable_tags(&input);
    let output = dir.join("restored.flac");
    let dummy = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");

    let result = Command::new(cli())
        .arg("restore")
        .arg(&input)
        .arg(&output)
        .args(["--format", "flac", "--device", "cpu"])
        .args(["--chunk-seconds", TEST_CHUNK_SECONDS])
        .arg("--model")
        .arg(&dummy)
        .arg("--onnxruntime")
        .arg(&dummy)
        .output()
        .expect("run the CLI");
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert_eq!(
        result.status.code(),
        Some(1),
        "damaged tags must fail the run: {stderr}"
    );
    assert!(
        stderr.contains("read the tags") && stderr.contains("corrupt.bin"),
        "the message must name the tags and the file: {stderr}"
    );
    assert!(
        !stderr.contains("chunk budget"),
        "the run must stop before the model stage: {stderr}"
    );
    assert!(!output.exists(), "a failed tag read must write no output");
}
