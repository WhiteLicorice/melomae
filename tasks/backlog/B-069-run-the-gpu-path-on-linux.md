# B-069 — Run the GPU path on Linux

**Status:** TODO
**Severity:** Future-deferred non-MVP
**Depends on:** 08
**Started:** 2026-12-31, base `2376a72a9a5b4d6afada41472c8169c7cbf7b1f0`, branch `lane/linux-gpu`.
**Outcome:** On Linux, `--device gpu` and `--device auto` use the CUDA execution provider when the libraries preload. `preload_cuda_dylibs` now loads each library on Unix with `RTLD_NOW | RTLD_GLOBAL` in dependency order before ONNX Runtime loads its provider. No `LD_LIBRARY_PATH` entry is needed. A missing library, a provider that cannot start, and a run with no visible GPU all fall back to the CPU and say so (SRS §6.3). The Windows preload keeps its behavior.
WSL2 is not a native Linux system. The tests ran in WSL2 (Ubuntu, glibc 2.39, RTX 3060 Laptop 6 GB, driver 621.47, compute capability 8.6, rustc 1.101.0). The native driver path, the native `nvidia-smi` path, and the glibc 2.35 baseline of Ubuntu 22.04 stay untested.
The GPU parity test passed within the SRS §12.1 limits (1e-3 max abs, 1e-4 RMSE). GPU against CPU gave max abs 4.904866e-4 and 5.388260e-4 with RMSE 5.701748e-5 and 5.679926e-5. GPU against golden gave max abs 5.943924e-4 and 6.750226e-4 with RMSE 6.199942e-5 and 6.015578e-5. The CLI runs on the 6 s fixture reported `ran on device gpu` with `--device gpu` and with `--device auto`. The sampler read a peak of 3570 MiB of used video memory for each CLI run. No speed number is a result in this record.
The library folder came from a developer assembly in WSL2. The NVIDIA archives came from the manifests `redistrib_12.9.1.json` and `redistrib_9.27.0.json` under `linux-x86_64`. Each download matched its manifest SHA-256. The ONNX Runtime build came from the GitHub `v1.31.1` `gpu_cuda12` Linux asset with its API digest. The user-facing Linux download needs more than platform names and archive names. B-071 holds the missing pieces.
Clippy 1.101 on Linux rejected `chunks_exact` with a constant size in test code. The three sites now use `as_chunks`. The verify gate runs clippy without `--all-targets`, so CI does not lint the test targets and does not see that lint.
The parity numbers in this record come from the run at `609ab0a894df51ebb593c35a5179213ae97f7ea3`. No engine behavior changed after that run. The preload change after that run is a doc comment and one unit test in `preload_cuda_dylibs`. The test change after that run is the `as_chunks` form from `fix/ci` in `read_float_wav`. A parity rerun at `d69464f325793139e6b49f84c09c509ff174dd73` gave no result. The WSL service failed during that rerun with `E_UNEXPECTED`. The orchestrator waived a further parity rerun in WSL2.
The first acceptance box stays open until a native Linux run proves it. The `pnpm verify` box stays open for the orchestrator gate. Red runs are in `.claygo/rep/B-069-red.txt`.

## Impact

On Linux, `--device gpu` has no CUDA path. A Linux user with an NVIDIA GPU runs on the CPU.

## Evidence

- The author moved the Linux GPU path to the backlog on 2026-10-14. Task 08 built and measured only the Windows CUDA path.
- WSL2 can serve as a partial test bed. The 2026-10-14 probe installed `onnxruntime-gpu` 1.28.0 in a user-space venv, but the Rust GPU path was never built there.

## Why this does not block MVP

The MVP GPU target is Windows. Linux keeps the CPU path, which task 08 proves as the fallback.

## Expected behavior

`--device gpu` on Linux with CUDA uses the CUDA provider and falls back to the CPU as on Windows.

## Promotion condition

A Linux release is planned, or a Linux user reports the CPU speed as a problem.

## Acceptance criteria

- [ ] The Linux CUDA path builds and passes the GPU parity test on a Linux CUDA machine.
- [ ] `pnpm verify` passes.
