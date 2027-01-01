//! Lane GR opener retry test (heavy slot, real files).
//!
//! A complete CUDA install waits in the cache, but its ONNX Runtime
//! library is a broken file. The consent stands accepted. A CPU restore
//! must still end well on the bundled runtime beside the exe. The
//! production opener records the GPU load failure and retries the exe
//! runtime in the same process.
//!
//! The test then starts the same test binary again as a fresh process.
//! That second start must pick the bundled runtime at once from the
//! stored failure fingerprint. It loads no runtime for the pick.
//!
//! The test skips with a message when the shared cache holds no CPU
//! runtime, no GPU install, or no model.

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use melomae_lib::bridge::{BridgeService, DeviceSetting};

use common::{
    cached_cpu_runtime, cuda_tag_dir, link_or_copy, make_gpu_install_visible, repo_root,
    restore_one, restored_outcome, runtime_name, service_in, set_device, temp_root,
};

const SECOND_START_ENV: &str = "MELOMAE_TEST_RESTORE_RETRY_SECOND_START";
const SECOND_START_ROOT_ENV: &str = "MELOMAE_TEST_RESTORE_RETRY_ROOT";
const TEST_NAME: &str =
    "broken_gpu_runtime_retries_the_bundled_runtime_and_the_next_start_picks_it";

fn same_runtime(left: &Path, right: &Path) -> bool {
    std::fs::canonicalize(left).ok() == std::fs::canonicalize(right).ok()
        && left.is_file()
        && right.is_file()
        || left == right
}

/// Make a complete GPU install visible, then replace its runtime library
/// with a broken file. The marker and the provider stay in place, so the
/// install still counts as complete.
fn make_broken_gpu_install_visible(cache_dir: &Path) {
    make_gpu_install_visible(cache_dir);
    let gpu_runtime = cache_dir
        .join(common::CUDA_TAG)
        .join("lib")
        .join(runtime_name());
    // The staged file is a hard link to the shared cache. A write without
    // this delete would break the original, so a failed delete stops here.
    std::fs::remove_file(&gpu_runtime).expect("unlink the staged GPU runtime");
    std::fs::write(&gpu_runtime, b"not an onnx runtime library")
        .expect("write the broken GPU runtime");
}

fn gpu_runtime_path(cache_dir: &Path) -> PathBuf {
    cache_dir
        .join(common::CUDA_TAG)
        .join("lib")
        .join(runtime_name())
}

/// The second app start. This code runs in a fresh child process. The
/// service opens the database from the first process. Its first runtime
/// pick must name the bundled runtime. The pick must load nothing.
fn second_start(root: &Path) {
    let exe_dir = root.join("exe");
    let cache_dir = root.join("cache");
    let input_dir = root.join("input");
    let bundled = exe_dir.join(runtime_name());
    let service = Arc::new(
        BridgeService::new(root.join("melomae.db"), exe_dir, cache_dir)
            .expect("the second start service opens"),
    );

    assert!(
        melomae_core::inference::loaded_runtime_path().is_none(),
        "the second start begins with no loaded runtime"
    );
    let pick = service.batch_runtime_path();
    assert!(
        same_runtime(&pick, &bundled),
        "the second start picks the bundled runtime at once: pick {pick:?}, want {bundled:?}"
    );
    assert!(
        melomae_core::inference::loaded_runtime_path().is_none(),
        "the pick loads no runtime"
    );

    set_device(&service, "cpu");
    let report = restore_one(&service, &input_dir, "tone2.wav");
    restored_outcome(&report, "the second start CPU restore");
    assert_eq!(
        report.outcomes[0].device,
        Some(DeviceSetting::Cpu),
        "the second start restore runs on the CPU: {:?}",
        report.outcomes[0]
    );
    let loaded = melomae_core::inference::loaded_runtime_path()
        .expect("the second start restore loads a runtime");
    assert!(
        same_runtime(&loaded, &bundled),
        "the second start ends on the bundled runtime: loaded {loaded:?}, want {bundled:?}"
    );
    println!("second start bundled pick passed: {}", pick.display());
}

#[test]
fn broken_gpu_runtime_retries_the_bundled_runtime_and_the_next_start_picks_it() {
    if std::env::var(SECOND_START_ENV).ok().as_deref() == Some("1") {
        let root = PathBuf::from(
            std::env::var(SECOND_START_ROOT_ENV)
                .expect("the second start root passes in the environment"),
        );
        second_start(&root);
        return;
    }

    let Some(cpu_runtime) = cached_cpu_runtime() else {
        eprintln!("skipping: no CPU runtime in the shared cache");
        return;
    };
    if cuda_tag_dir().is_none() {
        eprintln!("skipping: no GPU install in the shared cache");
        return;
    }
    let model = repo_root().join("models").join("apollo.onnx");
    if !model.is_file() {
        eprintln!("skipping: no model at {}", model.display());
        return;
    }

    let root = temp_root("restore-opener-broken-gpu");
    let exe_dir = root.join("exe");
    let cache_dir = root.join("cache");
    let input_dir = root.join("input");
    std::fs::create_dir_all(&exe_dir).expect("create the exe folder");
    std::fs::create_dir_all(&input_dir).expect("create the input folder");
    link_or_copy(&model, &exe_dir.join("apollo.onnx"));
    link_or_copy(&cpu_runtime, &exe_dir.join(runtime_name()));
    make_broken_gpu_install_visible(&cache_dir);

    let service = service_in(&root, &exe_dir, &cache_dir);
    service.set_cuda_consent(true).expect("accept the consent");
    set_device(&service, "cpu");

    let gpu_runtime = gpu_runtime_path(&cache_dir);
    let bundled = exe_dir.join(runtime_name());
    let first_pick = service.batch_runtime_path();
    assert!(
        same_runtime(&first_pick, &gpu_runtime),
        "the fresh pick names the broken GPU runtime: pick {first_pick:?}, want {gpu_runtime:?}"
    );
    assert!(
        melomae_core::inference::loaded_runtime_path().is_none(),
        "the pick loads no runtime"
    );

    let report = restore_one(&service, &input_dir, "tone1.wav");
    restored_outcome(&report, "the CPU restore after the broken GPU load");
    assert_eq!(
        report.outcomes[0].device,
        Some(DeviceSetting::Cpu),
        "the CPU restore ends on the CPU device: {:?}",
        report.outcomes[0]
    );
    let loaded = melomae_core::inference::loaded_runtime_path()
        .expect("the CPU restore loads the bundled runtime");
    assert!(
        same_runtime(&loaded, &bundled),
        "the process ends on the bundled runtime: loaded {loaded:?}, want {bundled:?}"
    );

    let output = Command::new(std::env::current_exe().expect("the test binary path"))
        .arg("--exact")
        .arg(TEST_NAME)
        .arg("--nocapture")
        .env(SECOND_START_ENV, "1")
        .env(SECOND_START_ROOT_ENV, root.to_string_lossy().into_owned())
        .env_remove("MELOMAE_MODEL")
        .env_remove("MELOMAE_ONNXRUNTIME")
        .output()
        .expect("the second start process runs");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "the second start process fails: status {}\nstdout:\n{stdout}\nstderr:\n{stderr}",
        output.status
    );
    assert!(
        stdout.contains("running 1 test"),
        "the second start ran this one test:\n{stdout}\n{stderr}"
    );
    assert!(
        stdout.contains("second start bundled pick passed"),
        "the second start picked the bundled runtime:\n{stdout}\n{stderr}"
    );

    let _ = std::fs::remove_dir_all(&root);
}
