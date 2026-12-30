# 51 — Check host memory for the fixed GPU chunk

**Status:** DONE
**Phase:** 1 — Restoration engine
**Depends on:** 08
**SRS:** §6
**Stack:** §C
**Assigned to:** Agent
**Started:** 2026-12-30 on branch `lane/gpu-query` at base `a31614c691b4584f54da9e4a29331d5272c44e7b`, in worktree `.claygo/wA`, on top of the task 53 commit.
**Outcome:** Both GPU branches of `choose_gpu_chunk` in `crates/melomae-core/src/inference/chunk_budget.rs` charge the reserve plus the measured host cost of the chunk against half the host memory. The unknown branch returns the fixed 6 s chunk only when that total fits. The known branch picks the largest chunk whose predicted GPU peak fits seven eighths of the free video memory and whose host total fits the host budget. When the reserve plus the minimum host cost exceeds the host budget, the chooser returns `InsufficientMemory` with the host numbers. `predicted_gpu_host_peak_bytes` charges 1030160768 bytes at 4 s, 1063612800 bytes at 6 s, 1097056640 bytes at 8 s, 2069639552 bytes at 10 s, 3240890752 bytes at 12 s, 5372252544 bytes at 16 s, and 8776307072 bytes at 20 s, with the next measured value between points and a line above 20 s. The values are peak working set minus the reserve on an RTX 3060 Laptop GPU. Above 8 s they charge spill on the full 6 GB card and stay an upper limit for larger GPUs. With 8 GiB free host memory a 600 s stereo file passes both branches and the known branch picks 12 s. A 3600 s stereo reserve still refuses in both branches. A GPU host refusal now falls back to the CPU, whose chooser has its own budget, and a double refusal names both reasons under `BothFailed`. Red first with the two device host refusal tests in `crates/melomae-core/src/inference/device.rs` at 2 failed, and the earlier host tests in `crates/melomae-core/src/inference/chunk_budget.rs` failed first in their lane rounds at 3 failed. Green with chunk budget tests at 32 passed and inference unit tests at 87 passed in the integration tree. Batch gate on 2026-12-31, on the RTX 3060 Laptop machine, in two runs. The steps of `pnpm verify` ran on `b50dca1`: every step passed except `cargo test`, which stopped at `store_recovery`, because two tests used schema version 3 as a future version. Commit `a0432ab` corrected these two tests. The test targets from `store_recovery` on then passed on `e77a60d`, which differs from `b50dca1` only in those tests and in ticket text. Counts: board 145 records, unittest 12 passed, Vitest 35 passed, cargo 477 passed, 0 failed, 10 ignored, pytest 65 passed.

## Goal

Refuse a GPU job whose whole-file reserve does not fit in host memory, as the CPU chooser already does (SRS §6.4).

## Evidence

- The task 08 review (finding 6) found that when the video memory is unknown, `choose_gpu_chunk` returns the fixed 6 s chunk without a host-memory check (`crates/melomae-core/src/inference/chunk_budget.rs:194-203`). `choose_chunk` checks `reserve_bytes + peak <= budget_bytes` and returns `InsufficientMemory` (`:231-240`).
- The shipping CLI takes that branch. `08-cli-device.txt` prints `budget 0 bytes, available 0 bytes`.

## Scope

1. In both GPU branches, check the reserve plus the measured host cost of the chunk against the host-memory budget the CPU chooser uses. Return `InsufficientMemory` with the host numbers when it does not fit. Correction: the first form of this scope charged the predicted GPU peak against host memory. The measured host cost replaces it. See the last correction in the `Outcome`.

## Test-first plan

1. A unit test gives a reserve larger than the budget and expects `InsufficientMemory`. It fails before the fix.

## Acceptance criteria

- [x] A GPU chooser refusal returns `InsufficientMemory` with host numbers, the job retries once on the CPU, and a double refusal names both reasons under `BothFailed`.
- [x] The new test failed first.
- [x] `pnpm verify` passes.
