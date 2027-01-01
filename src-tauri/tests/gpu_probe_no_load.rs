//! Lane MR4 test: a question about the GPU must not load the CPU runtime
//! (heavy slot, real files, one process).
//!
//! Fresh process. Consent stands accepted. No CUDA install waits in the
//! cache. An app state read answers the device question. Before the fix
//! the probe loaded the bundled CPU runtime to answer, and a process
//! loads one runtime only. When the CUDA install then appears, the state
//! asks for a restart, and every later restore needs that restart too.
//! After the fix the first read answers false with no load. The install
//! then shows no restart mark, and a GPU restore ends on the GPU build.
//!
//! The test skips with a message when the shared cache holds no CPU
//! runtime, no GPU install, or no model.

mod common;

use melomae_lib::bridge::DeviceSetting;

use common::{
    cached_cpu_runtime, cuda_tag_dir, link_or_copy, make_gpu_install_visible, repo_root,
    restore_one, restored_outcome, runtime_name, service_in, set_device, temp_root,
};

#[test]
fn app_state_read_before_the_install_loads_no_runtime() {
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

    let root = temp_root("probe-no-load");
    let exe_dir = root.join("exe");
    let cache_dir = root.join("cache");
    let input_dir = root.join("input");
    std::fs::create_dir_all(&exe_dir).expect("create the exe folder");
    std::fs::create_dir_all(&input_dir).expect("create the input folder");
    link_or_copy(&model, &exe_dir.join("apollo.onnx"));
    link_or_copy(&cpu_runtime, &exe_dir.join(runtime_name()));
    // The packaged app carries the CUDA companion libraries beside the
    // CPU runtime. The probe preloads them, so it reaches the load.
    let shared_lib = cuda_tag_dir().expect("the shared CUDA install").join("lib");
    for entry in std::fs::read_dir(&shared_lib)
        .expect("the shared lib reads")
        .flatten()
    {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name == runtime_name() || name == "onnxruntime_providers_cuda.dll" {
            continue;
        }
        link_or_copy(&entry.path(), &exe_dir.join(name.as_ref()));
    }

    let service = service_in(&root, &exe_dir, &cache_dir);
    service.set_cuda_consent(true).expect("accept the consent");

    // No speed test and no restore ran. This read must not load the
    // CPU runtime build.
    let first = service.get_app_state().expect("the app state reads");
    assert!(
        !first.device.gpu_available,
        "no GPU build waits, so the GPU answer reads false"
    );
    assert!(
        melomae_core::inference::loaded_runtime_path().is_none(),
        "the read loaded no runtime build"
    );

    // The CUDA install appears in the same process run.
    make_gpu_install_visible(&cache_dir);
    // A real download installs the companion libraries beside the GPU
    // runtime. The probe preloads them before it loads the build.
    let cache_lib = cache_dir.join(common::CUDA_TAG).join("lib");
    for entry in std::fs::read_dir(&shared_lib)
        .expect("the shared lib reads")
        .flatten()
    {
        link_or_copy(&entry.path(), &cache_lib.join(entry.file_name()));
    }

    let state = service.get_app_state().expect("the app state reads again");
    assert!(
        !state.cuda.restart_needed,
        "no restart mark stands when the read loaded nothing"
    );

    // A GPU restore ends on the GPU build with no restart, on a machine
    // that reports a CUDA device. Other machines end on the CPU build
    // with the usual fallback report.
    set_device(&service, "gpu");
    let report = restore_one(&service, &input_dir, "tone1.wav");
    restored_outcome(&report, "the GPU restore after the install appears");
    if state.device.gpu_available {
        assert_eq!(
            report.outcomes[0].device,
            Some(DeviceSetting::Gpu),
            "the GPU restore ends on the GPU build: {:?}",
            report.outcomes[0]
        );
    } else {
        eprintln!(
            "note: this machine reports no CUDA device; the restore ends on \
             device {:?} with fallback {:?}",
            report.outcomes[0].device, report.outcomes[0].fallback_reason
        );
    }

    let _ = std::fs::remove_dir_all(&root);
}
