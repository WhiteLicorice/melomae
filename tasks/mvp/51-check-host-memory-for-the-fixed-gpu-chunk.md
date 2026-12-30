# 51 — Check host memory for the fixed GPU chunk

**Status:** TODO
**Phase:** 1 — Restoration engine
**Depends on:** 08
**SRS:** §6
**Stack:** §C
**Assigned to:** Agent
**Started:** 2026-12-30 on branch `lane/gpu-query` at base `a31614c691b4584f54da9e4a29331d5272c44e7b`, in worktree `.claygo/wA`, on top of the task 53 commit.
**Outcome:** Both GPU branches in `choose_gpu_chunk` in `crates/melomae-core/src/inference/chunk_budget.rs` now check host memory. The function takes `host_available_bytes` beside the VRAM value. The CLI caller in `crates/melomae-cli/src/restore.rs` passes `host_available_bytes()` from the same module. In the unknown VRAM branch the fixed chunk runs only when the reserve plus its predicted GPU peak fits half the host memory. Otherwise the chooser returns `InsufficientMemory` with the needed total, the host budget, and the host available bytes. In the known VRAM branch the chooser picks the largest chunk that fits the video memory budget by predicted GPU peak and half the host memory by reserve plus predicted GPU peak. When the reserve plus the minimum peak exceeds the host budget, it returns the same host error. When the video memory budget sits below the minimum peak and the host check passes at the minimum chunk, it returns the minimum chunk under the task 53 rule. Red first in `.claygo/rep/51-red.txt` with 5 GPU tests passed and 3 failed. The three new tests are `gpu_chunk_rejects_a_reserve_over_the_host_budget_when_vram_is_unknown` and `gpu_chunk_rejects_a_reserve_over_the_host_budget_when_vram_is_known` and `gpu_chunk_shortens_for_the_host_budget_when_vram_is_known`. Green after the fix with chunk budget tests at 20 passed and CLI binary tests at 16 passed. A live GPU restore with ample host memory printed the chunk budget line and ran on the GPU in `.claygo/rep/51-cli-live.log`. A search with `git grep choose_gpu_chunk` shows the CLI caller and the unit tests as the only callers. All of them carry the host value now. The `inference_gpu` tests set chunk settings directly and do not call the chooser, so they stay outside this check by design. Correction before review: `ChunkBudget` now carries a kind and the host budget fields. The GPU display line names the predicted video memory peak against the video memory budget and the free video memory. It also names the host total against the host budget and the free host memory. The unknown video memory line says video memory unknown and prints no zero budget. The line ends with minimum chunk when the chooser takes the minimum chunk above the video memory budget. Correction on the host check with the new peak table: The check itself does not change. The new predicted values do change some verdicts on a machine with 8 GiB of free host memory. The host budget there is 4294967296 bytes. A 600 s stereo file has a reserve of 635040000 bytes. With unknown video memory the fixed 6 s chunk needed 4124700928 bytes under the old line and 4812566784 bytes under the new table. The old total fit the host budget and the new total does not. The unknown branch therefore refuses that job now. A 60 s stereo file still fits under both lines. The known branch at the minimum chunk still fits for the 600 s file under both lines. This lane reports the change and does not change the check. The orchestrator decides the check. The CPU display line stays byte for byte. The `total_bytes` doc now states the host sum on the GPU and the host total on the CPU. Red first in `.claygo/rep/51-red-display.txt` with 3 GPU display tests failed and 3 passed. Green after the fix with chunk budget tests at 24 passed and CLI binary tests at 16 passed and the chunk budget integration test at 1 passed. Format and clippy stay clean. A live chosen GPU run printed the new line with a minimum chunk suffix in `.claygo/rep/51-fix-live.log`. Measurement on the 60 s input under load gave a median wall of 24.985 s at chunk 4 s with a peak delta of 3190 MiB and a median wall of 20.539 s at chunk 6 s with a peak delta of 4214 MiB over three alternating runs each. The log is `.claygo/rep/51-chunk46-measure.log`. This fix does not change the chooser rule from those numbers. The orchestrator decides the rule.

## Goal

Refuse a GPU job whose whole-file reserve does not fit in host memory, as the CPU chooser already does (SRS §6.4).

## Evidence

- The task 08 review (finding 6) found that when the video memory is unknown, `choose_gpu_chunk` returns the fixed 6 s chunk without a host-memory check (`crates/melomae-core/src/inference/chunk_budget.rs:194-203`). `choose_chunk` checks `reserve_bytes + peak <= budget_bytes` and returns `InsufficientMemory` (`:231-240`).
- The shipping CLI takes that branch. `08-cli-device.txt` prints `budget 0 bytes, available 0 bytes`.

## Scope

1. In the unknown-memory branch, check the reserve and the predicted GPU peak against the host-memory budget the CPU chooser uses. Return `InsufficientMemory` when it does not fit.

## Test-first plan

1. A unit test gives a reserve larger than the budget and expects `InsufficientMemory`. It fails before the fix.

## Acceptance criteria

- [x] A GPU job that cannot fit in host memory stops with `InsufficientMemory`.
- [x] The new test failed first.
- [ ] `pnpm verify` passes.
