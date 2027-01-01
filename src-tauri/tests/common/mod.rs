//! Shared helpers for the real-file runtime pin tests (lane GR).
#![allow(dead_code)]
//!
//! Each test binary loads one real ONNX Runtime build and restores a short
//! tone in one process. The tests skip with a message when the shared cache
//! files wait nowhere, so a machine without them still passes.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use melomae_lib::bridge::{
    BatchItemInput, BatchReportView, BridgeEventPayload, BridgeService, CollectSink, JobResultView,
    ScanReportView,
};

/// The CUDA tag. Keep this in step with `tools/fetch_cuda.py`.
pub const CUDA_TAG: &str = "v1.31.1-cuda12";

/// The repository root, from the src-tauri crate manifest directory.
pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("the crate sits one level below the repository root")
        .to_path_buf()
}

/// The runtime library file name beside the executable.
pub fn runtime_name() -> &'static str {
    melomae_lib::bridge::runtime_library_name()
}

/// The long path form of a folder that exists. The scan stores long
/// forms. A short TEMP folder (8.3 names on the gate runners) would
/// otherwise turn every stored path this helper compares false.
fn long_form(path: &Path) -> PathBuf {
    match std::fs::canonicalize(path) {
        Ok(canon) => {
            let text = canon.to_string_lossy();
            let stripped = text
                .strip_prefix(r"\\?\UNC\")
                .map(|rest| format!("\\\\{rest}"))
                .or_else(|| text.strip_prefix("\\\\?\\").map(str::to_string))
                .unwrap_or_else(|| text.into_owned());
            PathBuf::from(stripped)
        }
        Err(_) => path.to_path_buf(),
    }
}

/// Remove stale roots of one label below `base`. A root counts as ours
/// only when its name carries the label prefix and numeric tail pairs
/// after it, the shape `temp_root` makes. Only a folder whose last
/// change is more than one hour old goes, because a second run may be
/// active. A failed delete is not an error: a locked library from a
/// finished run can hold a folder past the hour, and the next run
/// tries again.
fn sweep_old_roots(base: &Path, label: &str) {
    let prefix = format!("melomae-gr-{label}-");
    let Ok(entries) = std::fs::read_dir(base) else {
        return;
    };
    let now = std::time::SystemTime::now();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(tail) = name.strip_prefix(&prefix) else {
            continue;
        };
        let numeric_tail = tail.rsplit_once('-').is_some_and(|(pid, stamp)| {
            !pid.is_empty()
                && pid.bytes().all(|byte| byte.is_ascii_digit())
                && !stamp.is_empty()
                && stamp.bytes().all(|byte| byte.is_ascii_digit())
        });
        if !numeric_tail {
            continue;
        }
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let stale = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .map(|modified| {
                now.duration_since(modified)
                    .is_ok_and(|age| age > std::time::Duration::from_secs(3600))
            })
            .unwrap_or(false);
        if stale {
            let _ = std::fs::remove_dir_all(&path);
        }
    }
}

/// A fresh temp root for one test process, below the cargo target temp
/// folder. The root then sits on the same drive as the pinned cache,
/// so `link_or_copy` hard-links instead of copying gigabytes into the
/// user temp folder. The path prints for the record. A loaded library
/// stays locked until the process ends, so cleanup in the test is
/// best effort only; the next run sweeps roots older than one hour.
pub fn temp_root(label: &str) -> PathBuf {
    let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    sweep_old_roots(&base, label);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|span| span.as_nanos())
        .unwrap_or(0);
    let root = base.join(format!("melomae-gr-{label}-{}-{stamp}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create the temp root");
    let root = long_form(&root);
    println!("GR-HEAVY-ROOT {label} {}", root.display());
    root
}

/// Link `src` to `dst`, or copy when a link fails (another volume).
pub fn link_or_copy(src: &Path, dst: &Path) {
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent).expect("create the parent folder");
    }
    let _ = std::fs::remove_file(dst);
    if std::fs::hard_link(src, dst).is_err() {
        std::fs::copy(src, dst).expect("copy the shared file");
    }
}

/// Find the real CPU runtime library in the shared cache.
pub fn cached_cpu_runtime() -> Option<PathBuf> {
    let base = repo_root().join(".cache").join("onnxruntime");
    let mut found: Vec<PathBuf> = Vec::new();
    fn walk(dir: &Path, depth: usize, found: &mut Vec<PathBuf>) {
        if depth == 0 {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, depth - 1, found);
            } else if path.file_name().is_some_and(|name| name == runtime_name())
                && path.parent().is_some_and(|parent| parent.ends_with("lib"))
            {
                found.push(path);
            }
        }
    }
    walk(&base, 5, &mut found);
    found.sort();
    found.into_iter().next_back()
}

/// The shared CUDA tag folder, when the cache holds it.
pub fn cuda_tag_dir() -> Option<PathBuf> {
    let dir = repo_root().join(".cache").join("cuda").join(CUDA_TAG);
    if dir.join("lib").join(runtime_name()).is_file() {
        Some(dir)
    } else {
        None
    }
}

/// Make the shared GPU install visible in `cache_dir`: the runtime and the
/// CUDA provider beside it, plus the install marker text.
pub fn make_gpu_install_visible(cache_dir: &Path) {
    let shared = cuda_tag_dir().expect("the shared CUDA install waits in the cache");
    let tag_dir = cache_dir.join(CUDA_TAG);
    let lib_dir = tag_dir.join("lib");
    for name in [runtime_name(), "onnxruntime_providers_cuda.dll"] {
        let src = shared.join("lib").join(name);
        if src.is_file() {
            link_or_copy(&src, &lib_dir.join(name));
        }
    }
    // The bridge counts an install by the plan marker text. The shared
    // cache marker names the fetch script archives instead, so this
    // helper writes the plan marker over the visible library folder.
    let plan = melomae_core::cuda_download::default_plan();
    let marker: String = plan
        .archives
        .iter()
        .map(|archive| format!("{} {}\n", archive.file_name, archive.sha256))
        .collect();
    std::fs::create_dir_all(&tag_dir).expect("create the tag folder");
    std::fs::write(tag_dir.join(".complete"), marker).expect("write the marker");
}

/// Write a one second 440 Hz sine tone as 16-bit PCM WAV.
pub fn write_tone(path: &Path) {
    let sample_rate: u32 = 22050;
    let frames: u32 = sample_rate;
    let mut data: Vec<u8> = Vec::with_capacity(frames as usize * 2);
    for index in 0..frames {
        let t = index as f64 / sample_rate as f64;
        let sample = (t * 440.0 * std::f64::consts::TAU).sin() * 0.25;
        data.extend_from_slice(&((sample * i16::MAX as f64) as i16).to_le_bytes());
    }
    let mut wav: Vec<u8> = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&((36 + data.len()) as u32).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(data.len() as u32).to_le_bytes());
    wav.extend_from_slice(&data);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create the tone parent");
    }
    std::fs::write(path, wav).expect("write the tone");
}

/// Open a service on the temp root and save the output folder.
pub fn service_in(root: &Path, exe_dir: &Path, cache_dir: &Path) -> Arc<BridgeService> {
    let _ = root;
    let service = Arc::new(
        BridgeService::new(
            root.join("melomae.db"),
            exe_dir.to_path_buf(),
            cache_dir.to_path_buf(),
        )
        .expect("the service opens"),
    );
    let output = root.join("output");
    std::fs::create_dir_all(&output).expect("create the output folder");
    let patch: serde_json::Map<String, serde_json::Value> = serde_json::json!({
        "output_folder": output.to_string_lossy().into_owned()
    })
    .as_object()
    .expect("the patch is an object")
    .clone();
    service
        .set_settings(&patch)
        .expect("the output folder saves");
    service
}

/// Save the configured device word.
pub fn set_device(service: &BridgeService, word: &str) {
    let patch: serde_json::Map<String, serde_json::Value> = serde_json::json!({ "device": word })
        .as_object()
        .expect("the patch is an object")
        .clone();
    service.set_settings(&patch).expect("the device saves");
}

fn wait_until<F: FnMut() -> bool>(what: &str, timeout: Duration, mut done: F) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if done() {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("timed out waiting for {what}");
}

/// Scan the input folder until the scan finishes.
pub fn scan(service: &Arc<BridgeService>, input_dir: &Path) {
    let sink = Arc::new(CollectSink::default());
    service
        .start_scan(vec![input_dir.to_string_lossy().into_owned()], sink.clone())
        .expect("the scan starts");
    wait_until("the scan to finish", Duration::from_secs(300), || {
        sink.events()
            .iter()
            .any(|event| matches!(event.payload, BridgeEventPayload::ScanFinished { .. }))
    });
    let report: Option<ScanReportView> =
        sink.events().iter().find_map(|event| match &event.payload {
            BridgeEventPayload::ScanFinished { report } => Some(report.clone()),
            _ => None,
        });
    let report = report.expect("the scan report");
    assert!(
        report.unreadable == 0,
        "the tone must scan clean: {report:?}"
    );
}

/// Restore one file with the production opener and return the report.
pub fn restore_one(
    service: &Arc<BridgeService>,
    input_dir: &Path,
    file_name: &str,
) -> BatchReportView {
    let path = input_dir.join(file_name);
    write_tone(&path);
    scan(service, input_dir);
    // Batch from the stored row. The scan keeps the long form of each
    // path, and the batch takes file paths as stored.
    let rows = service.list_triage_items().expect("the triage rows list");
    let row = rows
        .iter()
        .find(|row| {
            Path::new(&row.path)
                .file_name()
                .is_some_and(|name| name == file_name)
        })
        .expect("the scanned row stands");
    let sink = Arc::new(CollectSink::default());
    let item = BatchItemInput {
        input_root: row
            .scan_root
            .clone()
            .unwrap_or_else(|| input_dir.to_string_lossy().into_owned()),
        input_path: row.path.clone(),
        restore_enabled: true,
    };
    service
        .start_batch(vec![item], sink.clone())
        .expect("the batch starts");
    wait_until("the batch to finish", Duration::from_secs(1200), || {
        sink.events()
            .iter()
            .any(|event| matches!(event.payload, BridgeEventPayload::BatchFinished { .. }))
    });
    sink.events()
        .iter()
        .find_map(|event| match &event.payload {
            BridgeEventPayload::BatchFinished { report } => Some(report.clone()),
            _ => None,
        })
        .expect("the batch report")
}

/// The one outcome of a one job report. The job must end restored.
pub fn restored_outcome(report: &BatchReportView, what: &str) {
    assert_eq!(report.outcomes.len(), 1, "{what}: one outcome: {report:?}");
    let outcome = &report.outcomes[0];
    assert_eq!(
        outcome.result,
        JobResultView::Restored,
        "{what}: the job must end restored, error: {:?}",
        outcome.error
    );
}
