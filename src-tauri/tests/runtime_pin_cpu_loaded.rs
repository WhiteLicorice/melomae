//! Lane GR main test, CPU build first (heavy slot, real files, one process).
//!
//! The process loads the CPU ONNX Runtime build with a first restore. The
//! GPU install then becomes visible and the consent stands accepted. Later
//! restores with Auto and with GPU must still end on the CPU build. Before
//! the fix each later restore failed with the already loaded error, because
//! the bridge picked the GPU build for a process that holds the CPU build.
//!
//! The test skips with a message when the shared cache holds no CPU runtime,
//! no GPU install, or no model.

mod common;

use std::sync::Arc;

use melomae_lib::bridge::{DeviceSetting, JobResultView};

use common::{
    cached_cpu_runtime, cuda_tag_dir, link_or_copy, make_gpu_install_visible, repo_root,
    restore_one, restored_outcome, runtime_name, service_in, set_device, temp_root,
};

#[test]
fn cpu_loaded_process_keeps_restoring_after_the_gpu_install_appears() {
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

    let root = temp_root("cpu-loaded");
    let exe_dir = root.join("exe");
    let cache_dir = root.join("cache");
    let input_dir = root.join("input");
    std::fs::create_dir_all(&exe_dir).expect("create the exe folder");
    std::fs::create_dir_all(&input_dir).expect("create the input folder");
    link_or_copy(&model, &exe_dir.join("apollo.onnx"));
    link_or_copy(&cpu_runtime, &exe_dir.join(runtime_name()));

    let service = service_in(&root, &exe_dir, &cache_dir);
    service.set_cuda_consent(true).expect("accept the consent");

    // The first restore loads the CPU build. Consent stands accepted, but
    // no GPU install waits in the cache yet, so the CPU build must load.
    let first = restore_one(&service, &input_dir, "tone1.wav");
    restored_outcome(&first, "the first Auto restore");
    assert_eq!(
        first.outcomes[0].device,
        Some(DeviceSetting::Cpu),
        "the first restore runs on the CPU: {:?}",
        first.outcomes[0]
    );

    // The GPU install appears in the same process run.
    make_gpu_install_visible(&cache_dir);

    let cuda = service.get_cuda_state().expect("the cuda state reads");
    let cuda_json = serde_json::to_value(&cuda).expect("the cuda state writes as JSON");
    assert_eq!(
        cuda_json["restartNeeded"],
        serde_json::json!(true),
        "the state must ask for a restart while the CPU build holds the process"
    );
    let state = service.get_app_state().expect("the app state reads");
    assert!(
        !state.device.gpu_available,
        "gpuAvailable stays false until the restart"
    );

    // The speed test runs on the loaded CPU build and shows no GPU time.
    let view = service
        .run_benchmark(Arc::new(|_| {}))
        .expect("the speed test ends well on the loaded build");
    assert_eq!(view.gpu_minutes, None, "the speed test shows no GPU time");
    assert_eq!(
        view.gpu_failed, None,
        "the speed test reports no GPU failure"
    );

    // Auto still ends on the CPU build.
    let second = restore_one(&service, &input_dir, "tone2.wav");
    restored_outcome(&second, "the second Auto restore");
    assert_eq!(
        second.outcomes[0].device,
        Some(DeviceSetting::Cpu),
        "Auto runs on the loaded CPU build: {:?}",
        second.outcomes[0]
    );

    // GPU also ends on the CPU build and keeps its fallback report.
    set_device(&service, "gpu");
    let third = restore_one(&service, &input_dir, "tone3.wav");
    restored_outcome(&third, "the GPU restore on the loaded CPU build");
    assert_eq!(
        third.outcomes[0].result,
        JobResultView::Restored,
        "the GPU restore ends well"
    );
    assert_eq!(
        third.outcomes[0].device,
        Some(DeviceSetting::Cpu),
        "GPU falls back to the loaded CPU build: {:?}",
        third.outcomes[0]
    );
    assert!(
        third.outcomes[0].fallback_reason.is_some(),
        "the GPU job report keeps its fallback message: {:?}",
        third.outcomes[0]
    );

    let _ = std::fs::remove_dir_all(&root);
}
