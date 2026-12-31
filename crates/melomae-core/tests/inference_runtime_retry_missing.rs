//! A failed Microsoft Visual C++ runtime check must not poison the process.
//!
//! The runtime is process-wide, so this test lives in its own binary. It asks
//! for the ONNX Runtime library once while the debug state override says the
//! Microsoft runtime is missing, then changes the state to present and asks
//! again in the same process. A cached failed check or a failed ONNX Runtime
//! load would break the second call. `ort` 2.0.0-rc.15 stores the loaded
//! library with `OnceLock::get_or_try_init` (`ort-2.0.0-rc.15/src/lib.rs:176`),
//! so a failed load is not retained. The engine stores a failure only after a
//! real load fails, and the check runs before ONNX Runtime is touched.

#![cfg(windows)]

mod common;
mod setup;

use melomae_core::inference::{init_runtime, InferenceError};

use setup::TempDir;

#[test]
fn a_missing_system_runtime_check_clears_after_present_in_the_same_process() {
    let dir = TempDir::new("melomae-vc-retry");
    let state_file = dir.join("vc-state.txt");
    std::fs::write(&state_file, "missing").expect("write missing state");
    std::env::set_var("MELOMAE_VC_RUNTIME_STATE_FILE", &state_file);

    let first = init_runtime(setup::ort_library()).expect_err("missing runtime must fail");
    assert!(
        matches!(first, InferenceError::SystemRuntimeMissing(_)),
        "the missing check must return the typed error, got: {first}"
    );

    std::fs::write(&state_file, "present").expect("write present state");
    let second = init_runtime(setup::ort_library());
    std::env::remove_var("MELOMAE_VC_RUNTIME_STATE_FILE");
    assert!(
        second.is_ok(),
        "after the state turns present, ONNX Runtime must load in the same process: {:?}",
        second.err()
    );
}
