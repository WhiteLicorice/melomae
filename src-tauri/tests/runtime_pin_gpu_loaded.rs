//! Lane GR main test, GPU build first (heavy slot, real files, one process).
//!
//! The process loads the GPU ONNX Runtime build. The user then withdraws
//! the consent. No later job may use the GPU. CPU jobs run with the loaded
//! GPU build. Before the fix the bridge picked the exe runtime after the
//! withdrawal, and a process that holds the GPU build failed every restore.
//!
//! The test skips with a message when the shared cache holds no GPU install
//! or no model.

mod common;

use melomae_lib::bridge::{DeviceSetting, JobResultView};

use common::{
    cuda_tag_dir, link_or_copy, make_gpu_install_visible, repo_root, restore_one, restored_outcome,
    service_in, set_device, temp_root,
};

#[test]
fn gpu_loaded_process_runs_no_gpu_job_after_the_consent_is_withdrawn() {
    let Some(shared) = cuda_tag_dir() else {
        eprintln!("skipping: no GPU install in the shared cache");
        return;
    };
    let _ = shared;
    let model = repo_root().join("models").join("apollo.onnx");
    if !model.is_file() {
        eprintln!("skipping: no model at {}", model.display());
        return;
    }

    let root = temp_root("gpu-loaded");
    let exe_dir = root.join("exe");
    let cache_dir = root.join("cache");
    let input_dir = root.join("input");
    std::fs::create_dir_all(&exe_dir).expect("create the exe folder");
    std::fs::create_dir_all(&input_dir).expect("create the input folder");
    // No CPU runtime beside the exe. Only the GPU build can load first.
    link_or_copy(&model, &exe_dir.join("apollo.onnx"));
    make_gpu_install_visible(&cache_dir);

    let service = service_in(&root, &exe_dir, &cache_dir);
    service.set_cuda_consent(true).expect("accept the consent");
    set_device(&service, "cpu");

    // The first restore loads the GPU build and runs a CPU job on it.
    let first = restore_one(&service, &input_dir, "tone1.wav");
    restored_outcome(&first, "the first CPU restore on the GPU build");
    assert_eq!(
        first.outcomes[0].device,
        Some(DeviceSetting::Cpu),
        "the CPU job runs on the CPU: {:?}",
        first.outcomes[0]
    );

    // The consent is withdrawn in the same process run.
    service.set_cuda_consent(false).expect("decline records");

    let cuda = service.get_cuda_state().expect("the cuda state reads");
    let cuda_json = serde_json::to_value(&cuda).expect("the cuda state writes as JSON");
    assert_eq!(
        cuda_json["restartNeeded"],
        serde_json::json!(false),
        "no restart mark stands after a withdrawal"
    );
    let state = service.get_app_state().expect("the app state reads");
    assert!(
        !state.device.gpu_available,
        "gpuAvailable is false after the withdrawal"
    );

    // Auto now runs on the CPU with the loaded build. No GPU attempt runs.
    set_device(&service, "auto");
    let second = restore_one(&service, &input_dir, "tone2.wav");
    restored_outcome(&second, "the Auto restore after the withdrawal");
    assert_eq!(
        second.outcomes[0].device,
        Some(DeviceSetting::Cpu),
        "Auto runs on the CPU after the withdrawal: {:?}",
        second.outcomes[0]
    );
    assert_eq!(
        second.outcomes[0].fallback_reason, None,
        "Auto makes no GPU attempt after the withdrawal: {:?}",
        second.outcomes[0]
    );

    // GPU also ends on the CPU and keeps its fallback report.
    set_device(&service, "gpu");
    let third = restore_one(&service, &input_dir, "tone3.wav");
    restored_outcome(&third, "the GPU restore after the withdrawal");
    assert_eq!(
        third.outcomes[0].result,
        JobResultView::Restored,
        "the GPU restore ends well on the CPU"
    );
    assert_eq!(
        third.outcomes[0].device,
        Some(DeviceSetting::Cpu),
        "GPU falls back to the CPU: {:?}",
        third.outcomes[0]
    );
    assert!(
        third.outcomes[0].fallback_reason.is_some(),
        "the GPU job report keeps its fallback message: {:?}",
        third.outcomes[0]
    );

    let _ = std::fs::remove_dir_all(&root);
}
