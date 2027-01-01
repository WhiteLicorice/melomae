//! A failed runtime load from one path must not block a good runtime at another path.
//!
//! The runtime is process-wide. This test lives in its own binary. It first
//! asks for a broken library, then asks for the real CPU library from the
//! shared cache. Before the fix the second ask returned the remembered
//! failure of the first path. A broken GPU install then took the CPU
//! restore away for the rest of the process.

mod common;
mod setup;

use std::path::{Path, PathBuf};

use melomae_core::inference::{init_runtime, InferenceError};

use setup::TempDir;

/// The repository root, from the core crate manifest directory.
fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("the crate is two levels below the repository root")
        .to_path_buf()
}

/// The broken library name on this platform.
fn runtime_name() -> &'static str {
    if cfg!(windows) {
        "onnxruntime.dll"
    } else {
        "libonnxruntime.so"
    }
}

/// Find the real CPU runtime library in the shared cache, when one waits there.
fn cached_cpu_runtime() -> Option<PathBuf> {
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
            } else if path.file_name().is_some_and(|name| {
                name == runtime_name()
                    && path.parent().is_some_and(|parent| parent.ends_with("lib"))
            }) {
                found.push(path);
            }
        }
    }
    walk(&base, 5, &mut found);
    found.sort();
    found.into_iter().next_back()
}

#[test]
fn a_failed_load_from_one_path_still_loads_the_cpu_runtime_from_another() {
    let dir = TempDir::new("melomae-ort-retry-other");
    let broken = dir.join(runtime_name());
    std::fs::write(&broken, b"not an onnx runtime library").expect("write the broken library");

    let first = init_runtime(&broken);
    assert!(
        matches!(first, Err(InferenceError::Runtime(_))),
        "the broken library must fail with a typed Runtime error, got: {first:?}"
    );
    assert_eq!(
        melomae_core::inference::loaded_runtime_path(),
        None,
        "no runtime holds the process after the failed load"
    );
    assert_eq!(
        melomae_core::inference::failed_runtime_path(),
        std::fs::canonicalize(&broken).ok(),
        "the failure remembers the broken path"
    );

    let Some(cpu) = cached_cpu_runtime() else {
        eprintln!("skipping the retry half: no CPU runtime in the shared cache");
        return;
    };
    let second = init_runtime(&cpu);
    assert!(
        second.is_ok(),
        "the CPU runtime must load after the broken one failed, got: {second:?}"
    );
    assert_eq!(
        melomae_core::inference::loaded_runtime_path(),
        std::fs::canonicalize(&cpu).ok(),
        "the process now holds the CPU runtime"
    );
    assert_eq!(
        melomae_core::inference::failed_runtime_path(),
        None,
        "a loaded runtime clears the failure"
    );

    let third = init_runtime(&broken);
    assert!(
        matches!(third, Err(InferenceError::Runtime(_))),
        "a later ask for the broken path must still fail, got: {third:?}"
    );
}
