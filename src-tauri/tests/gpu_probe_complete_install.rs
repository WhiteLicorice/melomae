//! Lane MR4 opposite case: a complete install at the start (heavy slot,
//! real files, one process).
//!
//! Fresh process. The CUDA install already waits complete in the cache
//! and the consent stands accepted. The first app state read must load
//! the GPU build and report the GPU as available on a machine with a
//! CUDA device. No restart mark stands.
//!
//! The test skips with a message when the shared cache holds no GPU
//! install or no model.

mod common;

use melomae_lib::bridge::DeviceSetting;

use common::{
    cuda_tag_dir, link_or_copy, make_gpu_install_visible, repo_root, restore_one, restored_outcome,
    runtime_name, service_in, set_device, temp_root,
};

#[test]
fn app_state_read_with_a_complete_install_loads_the_gpu_build() {
    if cuda_tag_dir().is_none() {
        eprintln!("skipping: no GPU install in the shared cache");
        return;
    }
    let model = repo_root().join("models").join("apollo.onnx");
    if !model.is_file() {
        eprintln!("skipping: no model at {}", model.display());
        return;
    }

    let root = temp_root("probe-complete-install");
    let exe_dir = root.join("exe");
    let cache_dir = root.join("cache");
    let input_dir = root.join("input");
    std::fs::create_dir_all(&exe_dir).expect("create the exe folder");
    std::fs::create_dir_all(&input_dir).expect("create the input folder");
    link_or_copy(&model, &exe_dir.join("apollo.onnx"));
    make_gpu_install_visible(&cache_dir);
    // A real download installs the companion libraries beside the GPU
    // runtime. The probe preloads them before it loads the build.
    let shared_lib = cuda_tag_dir().expect("the shared CUDA install").join("lib");
    let lib_dir = cache_dir.join(common::CUDA_TAG).join("lib");
    for entry in std::fs::read_dir(&shared_lib)
        .expect("the shared lib reads")
        .flatten()
    {
        link_or_copy(&entry.path(), &lib_dir.join(entry.file_name()));
    }

    let service = service_in(&root, &exe_dir, &cache_dir);
    service.set_cuda_consent(true).expect("accept the consent");

    let state = service.get_app_state().expect("the app state reads");
    let gpu_runtime = cache_dir
        .join(common::CUDA_TAG)
        .join("lib")
        .join(runtime_name());
    let loaded =
        melomae_core::inference::loaded_runtime_path().expect("the read loads the GPU build first");
    let same = std::fs::canonicalize(&loaded).ok() == std::fs::canonicalize(&gpu_runtime).ok()
        || loaded == gpu_runtime;
    assert!(
        same,
        "the loaded build is the GPU build: loaded {loaded:?}, want {gpu_runtime:?}"
    );
    assert!(
        !state.cuda.restart_needed,
        "no restart mark stands with a complete install at the start"
    );

    if state.device.gpu_available {
        set_device(&service, "gpu");
        let report = restore_one(&service, &input_dir, "tone1.wav");
        restored_outcome(&report, "the GPU restore on the loaded GPU build");
        assert_eq!(
            report.outcomes[0].device,
            Some(DeviceSetting::Gpu),
            "the GPU restore ends on the GPU build: {:?}",
            report.outcomes[0]
        );
    } else {
        eprintln!("note: this machine reports no CUDA device available");
    }

    let _ = std::fs::remove_dir_all(&root);
}
