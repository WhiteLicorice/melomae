# 65 — Choose TF32 by GPU generation

**Status:** DONE
**Phase:** 1 — Restoration engine
**Depends on:** 64
**SRS:** §6, §12
**Stack:** §C
**Assigned to:** Agent
**Started:** 2026-12-30 on branch `lane/gpu-query` at base `a31614c691b4584f54da9e4a29331d5272c44e7b`, in worktree `.claygo/wA`.
**Outcome:** TF32 is on only for compute capability 8.6. `load_on_device` in `crates/melomae-core/src/inference/onnx.rs` now reads device 0 through `cuda_device_info` from the CUDA runtime library in the folder the provider preloads, and it passes the result to `tf32_enabled`. The runtime applies `CUDA_VISIBLE_DEVICES`, so the query reads the same device 0 that the provider uses. A failed query gives TF32 off. Blackwell at 12.0, 8.9, and every untested value give TF32 off. Red first in `.claygo/rep/65-red.txt`. The unit test `tf32_is_on_only_for_compute_capability_8_6` failed with an assertion on the stub choice, and it passes with the list. The unit test for a missing runtime library also passes. Stack §C holds the new TF32 line. Measured on 2026-12-30 on an NVIDIA GeForce RTX 3060 Laptop GPU at compute capability 8.6 with driver 621.47. `nvidia-smi` showed no compute process before each run. Only desktop processes used the GPU. Other lanes used the CPU at the same time, so the speed evidence compares the time per chunk on the 60 s input. The speed numbers come from a machine under load. The orchestrator repeats them on an idle machine later. Parity with TF32 on gave GPU against CPU max abs 4.910529e-4 and 5.491078e-4 with RMSE 5.707187e-5 and 5.674877e-5. GPU against golden gave max abs 5.943924e-4 and 6.750226e-4 with RMSE 6.199955e-5 and 6.015552e-5. Parity with TF32 off gave GPU against CPU max abs 6.937236e-5 and 4.007667e-5 with RMSE 4.327733e-6 and 3.489174e-6. GPU against golden gave max abs 3.366172e-4 and 3.070235e-4 with RMSE 2.233397e-5 and 1.877613e-5. Both settings pass §12.1 in the `inference_gpu` test. The shipped setting on this GPU gave the TF32 on numbers in a full `inference_gpu` run with 2 passed and 1 ignored. The log is `.claygo/rep/65-parity-shipped.log`. The two release CLIs differ by proof, not by name. The proof numbers follow in this Outcome and their prove logs hold them. On the 6 s fixture with the GPU against the CPU, TF32 on gave max abs 5.565509e-4 and 5.308688e-4 with RMSE 6.912121e-5 and 7.061010e-5. TF32 off gave max abs 1.370907e-6 and 1.341105e-6 with RMSE 1.632616e-7 and 1.767812e-7. Alternating release runs gave a 6 s median wall of 5.272 s with TF32 on and 4.249 s with TF32 off. The 6 s ranges overlap under load. The 60 s median wall was 19.319 s with TF32 on and 23.279 s with TF32 off. The time per chunk unit in the log is the median 60 s wall divided by 12. It was 1.610 s with TF32 on and 1.940 s with TF32 off, so TF32 on was faster per chunk here. Logs are in `.claygo/rep/65-speed-tf32.log` and `.claygo/rep/65-prove-on-vs-cpu.log` and `.claygo/rep/65-prove-off-vs-cpu.log`. Three more TF32 on comparisons against the CPU passed. A loud dense 18 s stereo input peaked at 0.949982 or -0.45 dBFS with RMS 0.220668 or -13.13 dBFS (levels in `.claygo/rep/65-input-levels.log`). It gave max abs 4.341006e-4 and 4.926026e-4 with RMSE 7.789004e-5 and 7.867579e-5. The loud input holds the smallest margin in this record at an RMSE of 7.87e-5 against the limit of 1e-4. A quiet 18 s stereo input peaked at -53.92 dBFS. It gave max abs 1.245324e-6 and 1.291686e-6 with RMSE 1.890291e-7 and 1.903628e-7. The ori fixture in FLAC at 18 s gave max abs 5.650148e-4 and 5.483627e-4 with RMSE 6.871876e-5 and 7.044209e-5. Logs are in `.claygo/rep/65-extra-loud18.log` and `.claygo/rep/65-extra-quiet18.log` and `.claygo/rep/65-extra-ori18flac.log`. To add a GPU to the list, a person runs the `gpu_restore_matches_the_cpu_restore_and_the_golden_within_srs_12_1` test in `crates/melomae-core/tests/inference_gpu.rs` with TF32 on for that GPU. The person also compares GPU against CPU with TF32 on for inputs with different content and level. The record then holds the GPU name, the compute capability, and the driver. It holds max abs and RMSE for every channel against the CPU and, for the golden test, against the golden. Every value must meet §12.1. The person then adds the pair to `tf32_enabled` in `crates/melomae-core/src/inference/onnx.rs` and extends its unit test. For 8.9, the owner named an RTX 4060 pass in task 63, but no numbers exist in that record. This lane made no run on an RTX 5050 or an RTX 4060. It ran them on the RTX 3060 named above. TF32 stays off for a card until its owner runs the test by the steps in this record. Batch gate on 2026-12-31, on the RTX 3060 Laptop machine, in two runs. The steps of `pnpm verify` ran on `b50dca1`: every step passed except `cargo test`, which stopped at `store_recovery`, because two tests used schema version 3 as a future version. Commit `a0432ab` corrected these two tests. The test targets from `store_recovery` on then passed on `e77a60d`, which differs from `b50dca1` only in those tests and in ticket text. Counts: board 145 records, unittest 12 passed, Vitest 35 passed, cargo 477 passed, 0 failed, 10 ignored, pytest 65 passed. Lane N part 2 reading, accepted by the orchestrator: TF32 speed uses the shipped CLI as TF32 on and a proof CLI as TF32 off. No public option exists. Step 1 proof on 2026-12-31, accuracy only with times not valid, on the 6 s fixture: TF32 on against CPU gave max abs 5.565509e-4 and 5.308688e-4 with RMSE 6.912125e-5 and 7.061010e-5. TF32 off against CPU gave max abs 1.370907e-6 and 1.341105e-6 with RMSE 1.632786e-7 and 1.768290e-7. TF32 on against TF32 off gave max abs 5.566105e-4 and 5.305409e-4 with RMSE 6.912312e-5 and 7.061170e-5. Logs are in `.claygo/rep/N/measure-raw.log` and `.claygo/rep/N/step1a-terminal.log`. Timed TF32 runs follow in window A. Window A ran on 2026-12-31 on the 60 s file at fixed chunk 6 s with five alternating runs each. TF32 on gave walls 17.781 s, 17.906 s, 17.875 s, 18.094 s and 18.171 s. Median wall is 17.906 s with range 17.781 s to 18.171 s. Median RTF is 0.2984. TF32 off gave walls 20.750 s, 20.750 s, 20.829 s, 20.781 s and 21.062 s. Median wall is 20.781 s with range 20.750 s to 21.062 s. Median RTF is 0.3464. The ranges do not overlap. TF32 on is faster here by 13.8% of median wall. Logs are in `.claygo/rep/N/measure-raw.log` and `.claygo/rep/N/window-a-terminal.log`.

## Goal

Keep TF32 off on Blackwell GPUs, and turn it on only for GPU generations that pass SRS §12.1 with it.

## Evidence

- Task 64 turned TF32 off for every GPU: `.with_tf32(false)` in `load_on_device` (`crates/melomae-core/src/inference/onnx.rs`).
- RTX 5050 Laptop (Blackwell, compute capability 12.0): the GPU parity test fails with TF32 on, with a max abs of 2.631911e-1 against the limit of 1e-3. It passes with TF32 off, with a max abs of 6.935745e-5.
- The cost of TF32 off on that GPU is 0.773 s in place of 0.605 s for each 6 s chunk, about 28% (task 64, `Measured speed`).
- RTX 4060 Laptop (Ada, compute capability 8.9): the parity test passed in task 63 with the runtime default, which is TF32 on. The owner named that GPU on 2026-12-20. Task 63 holds no parity numbers for that GPU. It records only that the test passed. An entry in the TF32 list needs parity numbers from a named GPU in a task record, so 8.9 stays off the list.
- No run has measured the speed of TF32 on and off on an Ada GPU. The gain there is unknown.
- No run has tested any other GPU generation. The cause of the failure on Blackwell is not confirmed.
- Amendment on 2026-12-30: this run measured compute capability 8.6 on an RTX 3060 Laptop GPU with driver 621.47. That result replaces the earlier line in the test plan that kept 8.6 off because nobody had tested it. The `Outcome` holds every number and every log.
- The engine does not read the GPU generation today. `vram_bytes()` in `crates/melomae-cli/src/restore.rs` returns `None`, and only the tests call `nvidia-smi`.
- `nvidia-smi --query-gpu=name,compute_cap --format=csv,noheader` prints `NVIDIA GeForce RTX 5050 Laptop GPU, 12.0` on the RTX 5050 machine (2026-12-22).

## Scope

1. On the RTX 4060, run the parity test and time the release CLI with TF32 on and with TF32 off. Use the method in the task 64 `Outcome`. Save the logs in this record. Correction: this lane ran no test on an RTX 4060 or an RTX 5050. It measured on the RTX 3060 named in the `Outcome`. TF32 stays off for those cards, as on `master`, until the owner of such a card runs the test by the steps in this record.
2. Report the speed gain to the owner. If the owner decides that the gain is too small, close this task with no code change.
3. Read the compute capability of the CUDA device that runs the restore.
4. Turn TF32 on only for a compute capability that passed the parity test with TF32 on. That list starts with 8.6 only. Keep TF32 off for Blackwell, for 8.9, for every untested generation, and when the query fails.
5. Update the comment in `load_on_device` and the TF32 line in stack §C.

## Decisions

- The choice is automatic. A user setting lost, because it would let a user select output that misses SRS §12.1, and most users cannot judge that choice.
- The rule is a list of tested generations, not a list of bad ones. An untested GPU then loses some speed and keeps correct output.

## Out of scope

- A TF32 option in the app or the CLI
- The cause of the TF32 error on Blackwell
- The chunk size from free video memory (task 53). That task also queries the CUDA device. The task that lands second reuses the query of the first.

## Test-first plan

1. Write a unit test for the choice. Compute capability 8.6 gives TF32 on. 12.0, 8.9, and an unknown value give TF32 off. It fails, because the choice does not exist. Amendment on 2026-12-30: the run measured 8.6 in this record, and task 63 holds no parity numbers for 8.9, so the mapping changed from the first form of this plan.
2. Add the choice. The test passes.
3. Run the `inference_gpu` tests on the RTX 5050 and on the RTX 4060. Both pass within SRS §12.1. Correction: this lane ran the tests on the RTX 3060 with the shipped setting, and they pass there. It made no run on the RTX 5050 or the RTX 4060.

## Acceptance criteria

- [x] This record holds the RTX 3060 parity and speed numbers with TF32 on and off, each with its log.
- [x] A GPU with a compute capability of 12.0, an untested value, or an unknown value runs with TF32 off.
- [x] The `inference_gpu` tests pass on the RTX 3060 with the shipped setting.
- [x] `pnpm verify` passes.

## Verify

```powershell
cargo test -p melomae-core --test inference_gpu -- --nocapture
pnpm verify
```

## Most likely wrong

The assumption that Ada gains enough speed from TF32 to justify this code. It is not measured, and the task needs access to an RTX 4060.

A second risk is a machine with more than one NVIDIA GPU. `nvidia-smi` and CUDA can list the GPUs in a different order, so the query must read the same device that the provider uses.
