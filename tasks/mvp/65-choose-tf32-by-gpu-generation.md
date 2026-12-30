# 65 — Choose TF32 by GPU generation

**Status:** TODO
**Phase:** 1 — Restoration engine
**Depends on:** 64
**SRS:** §6, §12
**Stack:** §C
**Assigned to:** Agent
**Started:** —
**Outcome:** —

## Goal

Keep TF32 off on Blackwell GPUs, and turn it on only for GPU generations that pass SRS §12.1 with it.

## Evidence

- Task 64 turned TF32 off for every GPU: `.with_tf32(false)` in `load_on_device` (`crates/melomae-core/src/inference/onnx.rs`).
- RTX 5050 Laptop (Blackwell, compute capability 12.0): the GPU parity test fails with TF32 on, with a max abs of 2.631911e-1 against the limit of 1e-3. It passes with TF32 off, with a max abs of 6.935745e-5.
- The cost of TF32 off on that GPU is 0.773 s in place of 0.605 s for each 6 s chunk, about 28% (task 64, `Measured speed`).
- RTX 4060 Laptop (Ada, compute capability 8.9): the parity test passed in task 63 with the runtime default, which is TF32 on. The owner named that GPU on 2026-12-20.
- No run has measured the speed of TF32 on and off on an Ada GPU. The gain there is unknown.
- No run has tested any other GPU generation. The cause of the failure on Blackwell is not confirmed.
- The engine does not read the GPU generation today. `vram_bytes()` in `crates/melomae-cli/src/restore.rs` returns `None`, and only the tests call `nvidia-smi`.
- `nvidia-smi --query-gpu=name,compute_cap --format=csv,noheader` prints `NVIDIA GeForce RTX 5050 Laptop GPU, 12.0` on the RTX 5050 machine (2026-12-22).

## Scope

1. On the RTX 4060, run the parity test and time the release CLI with TF32 on and with TF32 off. Use the method in the task 64 `Outcome`. Save the logs in this record.
2. Report the speed gain to the owner. If the owner decides that the gain is too small, close this task with no code change.
3. Read the compute capability of the CUDA device that runs the restore.
4. Turn TF32 on only for a compute capability that passed the parity test with TF32 on. That list starts with 8.9 only. Keep TF32 off for Blackwell, for every untested generation, and when the query fails.
5. Update the comment in `load_on_device` and the TF32 line in stack §C.

## Decisions

- The choice is automatic. A user setting lost, because it would let a user select output that misses SRS §12.1, and most users cannot judge that choice.
- The rule is a list of tested generations, not a list of bad ones. An untested GPU then loses some speed and keeps correct output.

## Out of scope

- A TF32 option in the app or the CLI
- The cause of the TF32 error on Blackwell
- The chunk size from free video memory (task 53). That task also queries the CUDA device. The task that lands second reuses the query of the first.

## Test-first plan

1. Write a unit test for the choice. Compute capability 8.9 gives TF32 on. 12.0, 8.6, and an unknown value give TF32 off. It fails, because the choice does not exist.
2. Add the choice. The test passes.
3. Run the `inference_gpu` tests on the RTX 5050 and on the RTX 4060. Both pass within SRS §12.1.

## Acceptance criteria

- [ ] This record holds the RTX 4060 parity and speed numbers with TF32 on and off, each with its log.
- [ ] A GPU with a compute capability of 12.0, an untested value, or an unknown value runs with TF32 off.
- [ ] The `inference_gpu` tests pass on the RTX 5050 and on the RTX 4060.
- [ ] `pnpm verify` passes.

## Verify

```powershell
cargo test -p melomae-core --test inference_gpu -- --nocapture
pnpm verify
```

## Most likely wrong

The assumption that Ada gains enough speed from TF32 to justify this code. It is not measured, and the task needs access to an RTX 4060.

A second risk is a machine with more than one NVIDIA GPU. `nvidia-smi` and CUDA can list the GPUs in a different order, so the query must read the same device that the provider uses.
