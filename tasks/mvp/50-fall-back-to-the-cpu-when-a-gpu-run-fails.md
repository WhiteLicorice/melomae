# 50 — Fall back to the CPU when a GPU run fails

**Status:** DONE
**Phase:** 1 — Restoration engine
**Depends on:** 08
**SRS:** §6
**Stack:** §C
**Assigned to:** Agent
**Started:** 2026-12-30
**Outcome:** DONE. `classify_run_error` maps a `session.run` failure to `OutOfMemory` for the measured BFC arena allocation text and for the plain `out of memory` text read in the CUDA runtime library. It maps every other run failure to `Run`. It also maps output extraction failures. `classify_load_error` maps a GPU `commit_from_file` failure by device and code. File codes keep Model. Allocation text becomes OutOfMemory. Other GPU load failures become ProviderStart. CPU and Auto loads keep Model. `falls_back_to_cpu` includes ProviderStart, Run, OutOfMemory, NonFinite, and InsufficientMemory for a GPU host memory refusal at the settings stage. ShortOutput stays a job error. `restore_on_device` retries once on the CPU. A CPU failure after a fallback returns `BothFailed`, which names both reasons with both kinds readable. A cancel in any run stays a cancel. Green: 87 inference unit tests passed. The damaged model test passed on GPU and CPU paths. The missing model test passed on the GPU path. Both tests run when the pinned CUDA build is installed, with or without a GPU. They fail naming the fetch command when a GPU is present without the build. They skip with a message when neither exists. The tiny int64 model test passed at extraction. The heavy GPU test took 86.02 s with a 17241157632 byte (17.2 GB) process peak on the 32 GB dev machine. Inferred cause: host staging of the GPU attempt. `cargo fmt --check` and clippy passed. History: the first round red run for the new Run variant was a compile failure, because the variant did not exist yet. Batch gate on 2026-12-31, on the RTX 3060 Laptop machine, in two runs. The steps of `pnpm verify` ran on `b50dca1`: every step passed except `cargo test`, which stopped at `store_recovery`, because two tests used schema version 3 as a future version. Commit `a0432ab` corrected these two tests. The test targets from `store_recovery` on then passed on `e77a60d`, which differs from `b50dca1` only in those tests and in ticket text. Counts: board 145 records, unittest 12 passed, Vitest 35 passed, cargo 477 passed, 0 failed, 10 ignored, pytest 65 passed.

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
- [x] `pnpm verify` passes.
