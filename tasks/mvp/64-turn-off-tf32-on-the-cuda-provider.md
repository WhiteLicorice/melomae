# 64 — Turn off TF32 on the CUDA provider

**Status:** DONE
**Phase:** 1 — Restoration engine
**Depends on:** 63
**SRS:** §6, §12
**Stack:** §C
**Assigned to:** Agent
**Started:** 2026-12-20. Base `3827c67` on `master` plus the record commit `6974853`, a clean tree. Gate at the base: `pnpm verify` exit 101 on 2026-12-20 (board 139 records; unittest 12 passed; Vitest 6 passed; tsc, eslint, vite build, fmt, and clippy passed; cargo stopped at `inference_gpu`: 1 passed, 1 failed (`gpu_restore_matches_the_cpu_restore_and_the_golden_within_srs_12_1`), 1 ignored; the later cargo targets, the notices check, `cargo deny`, and pytest did not run).
**Outcome:** DONE. The CUDA provider registers with `.with_tf32(false)` in `load_on_device` (`crates/melomae-core/src/inference/onnx.rs`, commit `9c03d89`). Task 65 replaced the unconditional off with the compute capability 8.6 gate. `error_on_failure` and every other option are unchanged. Stack §C has the note. Red first on the RTX 5050 on 2026-12-20: `GPU vs CPU channel 0: max abs 2.631911e-1, RMSE 1.712537e-2, limits 1e-3 and 1e-4`. Green on 2026-12-22 with the change: 2 `inference_gpu` tests passed, 0 failed, 1 ignored. GPU vs CPU gave max abs 6.935745e-5 and 4.011020e-5, RMSE 4.326719e-6 and 3.488743e-6. GPU vs golden gave max abs 3.365576e-4 and 3.070235e-4, RMSE 2.233396e-5 and 1.877611e-5. The real-time factor (RTF) was measured on 2026-12-22 with two release CLIs, one built without the change (TF32 on by the runtime default) and one with it. The command was `melomae-cli restore <input> <output> --format wav --device gpu`, with the CUDA 12 build of ONNX Runtime 1.31.1. The time is the wall time of the whole process, so it includes startup and the model load. The runs alternated the two builds, and every run reported `ran on device gpu`. `Measured speed` below holds the numbers and the log lines. The restore work is about 28% slower per chunk with TF32 off. The owner closed the task on 2026-12-22 after seeing that cost. Gate on 2026-12-22: `pnpm verify` ran on this change and exited 2 after 24.3 min, at its last step only. Board 140 records, unittest 12 passed, Vitest 6 passed, and tsc, eslint, vite build, fmt, clippy, the notices check, and the license check passed. Cargo gave 308 passed, 0 failed, 5 ignored. `uv` selected Python 3.15, and the locked `onnxruntime` 1.30.0 has no wheel for it, so pytest did not start. The same pytest command then ran alone with `UV_PYTHON=3.13` and exited 0: 55 passed, 1 warning. Every gate step therefore passed on this change, but no single `pnpm verify` run on this branch exited 0. CI uses Python 3.14. A later `pnpm verify` on 2026-12-22 exited 0 in one run on task 31, which sits on this change (see the task 31 `Outcome`).

## Goal

Make a GPU restore match the CPU restore and the golden within SRS §12.1 on every NVIDIA GPU, including GPUs with TF32 tensor cores.

## Evidence

- The engine registers the CUDA execution provider with no options: `ort::ep::CUDA::default().build().error_on_failure()` (`crates/melomae-core/src/inference/onnx.rs:85`). ONNX Runtime then uses its own defaults.
- The ONNX Runtime CUDA execution provider page (<https://onnxruntime.ai/docs/execution-providers/CUDA-ExecutionProvider.html>, read on 2026-12-20) gives `use_tf32` "Default value: 1". It says that TF32 rounds float32 inputs to 10 bits of mantissa. It also gives `cudnn_conv_algo_search` the default `EXHAUSTIVE`.
- The `ort` 2.0.0-rc.15 doc comment for `with_tf32` says that the option is disabled by default (`ort-2.0.0-rc.15/src/ep/cuda.rs:252`). That statement is wrong for ONNX Runtime 1.31.1, because `CUDA::default()` sets no option and the runtime default is on.
- Measured on 2026-12-20 on an NVIDIA GeForce RTX 5050 Laptop GPU (compute capability 12.0, driver 617.71), at base `3827c67`, with `python tools/fetch_cuda.py` installed:
  - `cargo test -p melomae-core --test inference_gpu gpu_restore_matches` failed in `pnpm verify` and again when run alone. Both runs gave `GPU vs CPU channel 0: max abs 2.631911e-1, RMSE 1.712537e-2, limits 1e-3 and 1e-4`.
  - The same test with `.with_tf32(false)` added at `onnx.rs:85` passed. GPU vs CPU: max abs 6.935745e-5 and 4.011020e-5, RMSE 4.326720e-6 and 3.488743e-6. GPU vs golden: max abs 3.365576e-4 and 3.070235e-4, RMSE 2.233395e-5 and 1.877611e-5.
- Task 63 recorded a pass of the same test on the owner's earlier machine. The owner stated on 2026-12-20 that its GPU was an RTX 4060 Laptop (Ada, compute capability 8.9). Ada has TF32 tensor cores, and the provider default was the same, so TF32 was on in that pass too. The failure therefore depends on the GPU generation, not on TF32 support alone. The cause on Blackwell is not confirmed.
- Stack §K (`docs/melomae-stack.md:115`) names an RTX 3060 Laptop for its 2026-09-24 measurements. That differs from the owner's statement. This task does not settle which record is right.
- Because of this failure, `pnpm verify` cannot pass on this machine, so task 31 cannot finish here.

## Scope

1. Register the CUDA execution provider with TF32 turned off (`with_tf32(false)`) at `onnx.rs:85`. Keep `error_on_failure` and every other option unchanged.
2. Write the reason beside the call. Cite the ONNX Runtime default and the wrong `ort` doc comment.
3. Add one line to `docs/melomae-stack.md` §C: the CUDA provider runs with TF32 off, so that a GPU restore stays within SRS §12.1.
4. Measure the GPU real-time factor of the release CLI on the 6 s fixture, with TF32 on and with TF32 off. Record both numbers with their logs in `Outcome`.

## Out of scope

- `cudnn_conv_algo_search`. The parity test passed with the default `EXHAUSTIVE` once TF32 was off.
- A move to CUDA 13 (task 63 owner decision 3)
- A reduced-precision model (B-004)
- The full GPU speed record (task 54)

## Test-first plan

1. Run `cargo test -p melomae-core --test inference_gpu gpu_restore_matches -- --nocapture` on the RTX 5050. It fails, because the GPU output differs from the CPU output by more than 1e-3. Record the printed line.
2. Make the change. Run the same test. It passes within SRS §12.1.

The red step needs a GPU on which the test fails with TF32 on. The RTX 5050 fails. The RTX 4060 passed, so it cannot show red.

## Acceptance criteria

- [x] The GPU parity test fails first on the RTX 5050, and passes after the change.
- [x] `Outcome` records the GPU real-time factor with TF32 on and off, each with its log.
- [x] Every step of the gate passed on the RTX 3060 machine on 2026-12-30 at pull request head `a31614c`, in separate commands: 319 Rust tests, 6 Vitest tests, and 55 pytest tests. No single `pnpm verify` run exited 0 for the author of this change.

## Measured speed

Measured on 2026-12-22 on the RTX 5050 Laptop GPU, driver 617.71. RTF is the wall time divided by the audio duration. The 6 s input is `fixtures/ori_wav.wav`. The 60 s input is the same file repeated ten times, with 12 chunks of 6 s.

| Measure | Runs per build | TF32 on | TF32 off |
|---|---|---|---|
| 6 s input, median wall time | 5 | 2.955 s, RTF 0.493 | 3.092 s, RTF 0.515 |
| 6 s input, wall time range | 5 | 2.914 s to 2.996 s | 3.066 s to 3.140 s |
| 60 s input, median wall time | 2 | 16.625 s, RTF 0.277 | 20.045 s, RTF 0.334 |
| 60 s input, time per chunk | 2 | 0.605 s | 0.773 s |

Startup hides most of the difference on the 6 s input. The 60 s input is not in the scope. It was added because it shows the restore speed better.

The log line of each run. `wall` and `per_chunk` are in seconds:

```text
round 1 tf32=on input=6s exit=0 gpu=True wall=2.996 rtf=0.4994
round 2 tf32=on input=6s exit=0 gpu=True wall=2.966 rtf=0.4943
round 3 tf32=on input=6s exit=0 gpu=True wall=2.955 rtf=0.4926
round 4 tf32=on input=6s exit=0 gpu=True wall=2.914 rtf=0.4857
round 5 tf32=on input=6s exit=0 gpu=True wall=2.934 rtf=0.489
round 1 tf32=on input=60s exit=0 gpu=True wall=16.616 rtf=0.2769 per_chunk=0.6
round 2 tf32=on input=60s exit=0 gpu=True wall=16.634 rtf=0.2772 per_chunk=0.609
round 1 tf32=off input=6s exit=0 gpu=True wall=3.14 rtf=0.5233
round 2 tf32=off input=6s exit=0 gpu=True wall=3.066 rtf=0.511
round 3 tf32=off input=6s exit=0 gpu=True wall=3.091 rtf=0.5152
round 4 tf32=off input=6s exit=0 gpu=True wall=3.092 rtf=0.5153
round 5 tf32=off input=6s exit=0 gpu=True wall=3.095 rtf=0.5158
round 1 tf32=off input=60s exit=0 gpu=True wall=20.01 rtf=0.3335 per_chunk=0.773
round 2 tf32=off input=60s exit=0 gpu=True wall=20.081 rtf=0.3347 per_chunk=0.773
```

## Verify

```powershell
cargo test -p melomae-core --test inference_gpu -- --nocapture
pnpm verify
```

## Most likely wrong

The cause on Blackwell. The evidence shows that TF32 off removes the error on one RTX 5050. It does not show whether the TF32 kernels of this CUDA 12 build are wrong on Blackwell, or whether Apollo is only more sensitive to TF32 rounding there.
