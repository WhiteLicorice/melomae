//! The pipeline with the real Apollo model on the real tag fixture (ticket 17).
//!
//! The tag fixture MP3 goes into a nested input folder. The pipeline restores it
//! through the moved ONNX opener. The types are loaded through the same public
//! entry the app uses. The GPU builds through the pinned CUDA cache when a GPU
//! and that cache exist. Other runs use the pinned CPU ONNX Runtime build.

#![allow(dead_code)]

mod common;
mod setup;

#[path = "setup/tag_fixtures.rs"]
mod tag_fixtures;

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use melomae_core::decode::hash_file;
use melomae_core::encode::OutputFormat;
use melomae_core::inference::{Device, OnnxOpener};
use melomae_core::pipeline::{run_batch, BatchHandle, PipelineConfig, PipelineItem};
use melomae_core::provenance::parse as parse_provenance;
use melomae_core::store::{HistoryResult, JobState, Store, Verdict};
use melomae_core::tag_copy::read_tags;

use setup::TempDir;
use tag_fixtures::{expected_manifest, native_pairs, NativeKind, Source, TagFixtures};

/// The repository root, from the core crate manifest directory.
fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("the crate is two levels below the repository root")
        .to_path_buf()
}

/// The Apollo model path, from `MELOMAE_APOLLO_ONNX` or the committed artifact.
fn model_path() -> PathBuf {
    let path = env::var_os("MELOMAE_APOLLO_ONNX")
        .map(PathBuf::from)
        .unwrap_or_else(|| repo_root().join("models").join("apollo.onnx"));
    let checked = fs::read(&path).unwrap_or_else(|error| {
        panic!(
            "cannot read the model at {} ({error}). Run: git lfs pull",
            path.display()
        )
    });
    assert!(
        !checked.starts_with(b"version https://git-lfs.github.com/spec/v1"),
        "{} is a Git LFS pointer, not the model. Run: git lfs pull",
        path.display()
    );
    path
}

/// Whether an NVIDIA GPU answers through `nvidia-smi`.
fn nvidia_gpu_present() -> bool {
    Command::new("nvidia-smi")
        .arg("-L")
        .output()
        .map(|output| output.status.success() && !output.stdout.is_empty())
        .unwrap_or(false)
}

/// The ONNX Runtime library for the heavy run. The GPU build wins when a GPU
/// and the pinned CUDA cache exist. The pinned CPU build is the fallback.
fn runtime_path() -> PathBuf {
    if nvidia_gpu_present() {
        let cuda_lib = repo_root()
            .join(".cache")
            .join("cuda")
            .join("v1.31.1-cuda12")
            .join("lib");
        for name in ["onnxruntime.dll", "libonnxruntime.so"] {
            let candidate = cuda_lib.join(name);
            if candidate.is_file() {
                eprintln!("pipeline e2e runtime: CUDA build at {candidate:?}");
                return candidate;
            }
        }
        eprintln!("pipeline e2e runtime: no CUDA build cached, using the CPU build");
    } else {
        eprintln!("pipeline e2e runtime: no NVIDIA GPU seen, using the CPU build");
    }
    setup::ort_library().to_path_buf()
}

/// A temporary database file that is deleted when it drops.
struct TempDb {
    path: PathBuf,
}

impl TempDb {
    fn new(tag: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
        let mut path = std::env::temp_dir();
        path.push(format!(
            "melomae-pipeline-e2e-{tag}-{}-{nanos}-{sequence}.db",
            std::process::id()
        ));
        Self { path }
    }
}

impl Drop for TempDb {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
        for suffix in ["-journal", "-wal", "-shm"] {
            let mut sidecar = self.path.clone().into_os_string();
            sidecar.push(suffix);
            let _ = fs::remove_file(PathBuf::from(sidecar));
        }
    }
}

#[test]
fn pipeline_e2e_real_tag_fixture_restores_to_the_mirrored_flac() {
    let fixtures = TagFixtures::build();
    let dir = TempDir::new("melomae-pipeline-e2e");
    let input_root = dir.join("library");
    let nested = input_root.join("artist/album");
    fs::create_dir_all(&nested).expect("create the nested input folder");
    let input = nested.join("tags.mp3");
    fs::copy(fixtures.path(Source::Mp3), &input).expect("copy the fixture into the tree");
    let bytes_before = fs::read(&input).expect("read the fixture bytes");
    let expected_hash =
        hash_file(&input, &std::sync::atomic::AtomicBool::new(false)).expect("hash the fixture");

    let db = TempDb::new("e2e");
    let store = Store::open(&db.path).expect("open the store");
    let output_root = dir.join("restored");
    let config = PipelineConfig {
        output_root: output_root.clone(),
        format: OutputFormat::Flac,
        device: Device::Auto,
        chunk_seconds: Some(6.0),
    };
    let opener = OnnxOpener {
        runtime: runtime_path(),
        model: model_path(),
    };
    let report = run_batch(
        &store,
        &config,
        &[PipelineItem {
            input_root: input_root.clone(),
            input_path: input.clone(),
            verdict: Some(Verdict::Restore),
            restore_enabled: true,
        }],
        &opener,
        &BatchHandle::new(),
        &mut |event| {
            if let Some(progress) = event.progress {
                eprintln!(
                    "pipeline job {} chunk {}/{} channel {}",
                    event.job_id,
                    progress.chunk + 1,
                    progress.chunks,
                    progress.channel
                );
            }
        },
    )
    .expect("run the heavy pipeline");

    assert_eq!(report.outcomes.len(), 1, "{report:?}");
    let outcome = &report.outcomes[0];
    assert_eq!(
        outcome.result,
        melomae_core::pipeline::JobResult::Restored,
        "{report:?}"
    );
    assert_eq!(outcome.error, None);
    eprintln!(
        "pipeline e2e device {:?} fallback {:?}",
        outcome.device, outcome.fallback_reason
    );

    let output = output_root.join("artist/album/tags.flac");
    assert_eq!(outcome.output_path.as_deref(), Some(output.as_path()));
    assert!(
        output.is_file(),
        "the mirrored FLAC must exist at {output:?}"
    );
    assert_eq!(
        fs::read(&input).expect("read the fixture bytes again"),
        bytes_before,
        "the input file must stay byte identical"
    );

    // Every fixture field reads back on the FLAC output, or the outcome named it.
    let written = native_pairs(&output, NativeKind::Flac);
    for (name, value) in expected_manifest(Source::Mp3) {
        let pair = (name.to_string(), value.to_string());
        assert!(
            written.contains(&pair) || outcome.unsupported_fields.contains(&name.to_string()),
            "{name}={value:?} is missing from the output and from the unsupported list"
        );
    }

    // The front cover survives with its bytes and type.
    let source_tags = read_tags(&input).expect("read the source tags");
    let output_tags = read_tags(&output).expect("read the output tags");
    assert_eq!(
        output_tags.pictures().len(),
        1,
        "the output holds one cover"
    );
    assert_eq!(
        output_tags.pictures()[0].data(),
        source_tags.pictures()[0].data()
    );
    assert_eq!(
        output_tags.pictures()[0].pic_type(),
        source_tags.pictures()[0].pic_type()
    );

    // The provenance value stamped by the pipeline parses and names the model.
    let field = output_tags
        .custom()
        .iter()
        .find(|field| field.name().eq_ignore_ascii_case("MELOMAE_PROVENANCE"))
        .expect("the output holds the provenance field");
    let value = field.values().last().expect("the field holds a value");
    let pairs = parse_provenance(value).expect("the provenance value parses");
    let get = |key: &str| {
        pairs
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, found)| found.as_str())
            .expect("the key exists")
    };
    assert_eq!(get("model"), "apollo");
    assert_eq!(
        get("device"),
        outcome.device.expect("a device ran").label(),
        "the provenance device matches the run device"
    );

    // The job row and the single history row agree with the report.
    let job = store.job(outcome.job_id).expect("read the job");
    assert_eq!(job.state, JobState::Done);
    let history = store.history().expect("read the history");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].result, HistoryResult::Restored);
    assert_eq!(
        history[0].input_sha256.as_deref(),
        Some(expected_hash.as_str())
    );
    assert_eq!(history[0].provenance.as_deref(), Some(value.as_str()));
    assert_eq!(history[0].verdict, Some(Verdict::Restore));
}
