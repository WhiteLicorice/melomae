# 50 — Fall back to the CPU when a GPU run fails

**Status:** TODO
**Phase:** 1 — Restoration engine
**Depends on:** 08
**SRS:** §6
**Stack:** §C
**Assigned to:** Agent
**Started:** 2026-12-30
**Outcome:** DONE. `classify_run_error` in `crates/melomae-core/src/inference/onnx.rs` maps a `session.run` failure to `InferenceError::OutOfMemory` for the measured BFC arena allocation text. It maps every other run failure to the new `InferenceError::Run`. `falls_back_to_cpu` in `inference/mod.rs` includes `Run`. `restore_on_device` in `inference/device.rs` retries a GPU run failure, a GPU out-of-memory failure, and a provider start failure on the CPU exactly once. A cancel that races a run error stays a cancel and never falls back. The fallback notice reaches the caller before the CPU run. The GPU backend drops before the CPU settings are chosen. The CPU progress restarts at chunk one with the CPU chunk count after the notice. The CLI resets its elapsed clock at the notice. Red first: `a_cancel_during_a_gpu_run_never_falls_back` failed because the run completed on the CPU (`.claygo/rep/50-red.txt`). The probe forced a real CUDA allocation failure at 48 s on the 6 GB GPU. The code was `GenericFailure` and the text named the BFC arena allocation (`.claygo/rep/50-oom-probe.txt`). Green: 54 inference unit tests passed. The heavy run passed the new GPU out-of-memory fallback test and the CLI GPU fallback e2e test (`.claygo/rep/50-heavy.txt`). `cargo fmt --check` passed. Clippy passed with `-D warnings`. Follow-up before the review: `classify_load_error` maps a GPU `commit_from_file` failure. A file code keeps Model. An allocation failure becomes OutOfMemory. Any other GPU load failure becomes ProviderStart. A CPU or Auto load keeps Model. Output extraction uses `classify_run_error`. The OutOfMemory message no longer names the GPU. Red first: the message test failed with the old GPU text. The load classifier tests did not compile. Green: 58 inference unit tests passed. The damaged and missing model tests passed on GPU and CPU. The heavy run passed both fallback tests. Last change before the review: the heavy GPU test uses the 6 s CPU chunk again. It cancels at the third CPU chunk. It asserts the device, the reason, one notice, at least two CPU chunks, and Cancelled with the fallback in the report. The time is 86.02 s. The test process peak working set is 17241157632 bytes (17.1 GB) on this 32 GB machine. Inferred cause: host staging of the GPU attempt. The CLI fallback test still proves the complete CPU result.

## Goal

Retry a job on the CPU when the GPU fails during inference, not only when the provider fails to start, as SRS §6.3 says.

## Evidence

- The task 08 review (2026-11-18, `.claygo/mt-evidence/reports/08-review.md` findings 1 and 2) found that every `session.run` error becomes `InferenceError::Model` (`crates/melomae-core/src/inference/onnx.rs:199-201`, `:217-219`). `falls_back_to_cpu` matches only `ProviderStart` and `OutOfMemory` (`inference/mod.rs:212-214`).
- With the CUDA DLL-path fix removed, the GPU e2e test fails at the first `ConvTranspose` with `Model("... CUDNN_STATUS_SUBLIBRARY_LOADING_FAILED")`. The job exits and does not retry on the CPU.
- Production never constructs `OutOfMemory`. Only two test fakes do (`inference/device.rs:328`, `:452`). So the out-of-memory retry in task 08 scope 4 never runs.

## Scope

1. Classify a GPU `session.run` failure into a fallback-eligible error. Classify an ONNX Runtime allocation failure into `OutOfMemory`.
2. Include both in `falls_back_to_cpu`. The job tells the user that it retried on the CPU.

## Out of scope

- A CPU run failure. It stays a job error.

## Test-first plan

1. A device test injects a GPU run failure. It fails before the fix because the error is returned.
2. An e2e test injects a run failure on `--device gpu` and expects the CPU result and the fallback report.

## Acceptance criteria

- [x] A GPU run failure and a GPU out-of-memory failure both retry on the CPU and report it.
- [x] The new tests failed first for the expected reason.
- [ ] `pnpm verify` passes.
