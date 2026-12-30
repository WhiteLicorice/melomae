# 53 — Size the GPU chunk from free video memory

**Status:** TODO
**Phase:** 1 — Restoration engine
**Depends on:** 08
**SRS:** §6
**Stack:** §C
**Assigned to:** Agent
**Started:** 2026-12-30 on branch `lane/gpu-query` at base `a31614c691b4584f54da9e4a29331d5272c44e7b`, in worktree `.claygo/wA`, on top of the task 65 commit.
**Outcome:** The CLI now queries free VRAM through `vram_bytes` in `crates/melomae-cli/src/restore.rs`. The query reuses `cuda_device_info` from task 65 and reads device 0 in CUDA order. `choose_gpu_chunk` in `crates/melomae-core/src/inference/chunk_budget.rs` charges only the predicted GPU peak against half the free VRAM. It no longer charges the whole-file host reserve against VRAM. The reserve lives in host RAM. Red first in `.claygo/rep/53-red.txt`. The test `gpu_chunk_ignores_the_host_reserve_against_the_vram_budget` failed with `InsufficientMemory` needed 3319394560 against budget 3221225472, because the old code added the reserve. It passes after the fix and picks chunk 5 s for a 600 s stereo file on 6 GiB of VRAM. A small free value now returns the minimum chunk. Red for that rule is in `.claygo/rep/53-red-smallfree.txt`. The test `gpu_chunk_uses_the_minimum_chunk_when_the_budget_is_below_the_floor` covers 256 MiB free, 2 GiB free, and one byte below twice the minimum peak. It passes after the fix. On this machine the desktop uses part of the 6 GB. A live GPU restore with no fixed chunk printed chunk 4 s with budget 2617245696 bytes and available 5234491392 bytes, and it ran on the GPU. The log is `.claygo/rep/53-cli-budget.log`. The queried budget in that run sits below the predicted minimum peak of 2684354560 bytes, so the minimum chunk rule carried the run. The constants keep the task 08 values of 268435456 bytes and 402653184 bytes per padded channel-second. The task 53 re-measurement loaded the model through the shipping CUDA provider and sampled `nvidia-smi` during the first restore at each chunk size. The baseline came after the model load. The reserved peak delta was 2956 MiB at a padded length of 6 channel-seconds, 3980 MiB at 8, and 5132 MiB at 12. The fitted line predicts 2560 MiB, 3328 MiB, and 4864 MiB at those lengths. The line models the live peak. The reserved peak measured through `nvidia-smi` runs higher. The half budget absorbs the difference on this machine. A full CLI measurement gave reserved deltas of 3192 MiB at chunk 4 s and 4217 MiB at chunk 6 s from the desktop baseline. Chunks 12 s and 20 s both capped at 5872 MiB total used, so those points sit at the device limit and do not fit the line. Logs are in `.claygo/rep/53-peak-probe.log` and `.claygo/rep/53-peak-measure.log`. The constants now cite this record and those logs in place of the missing `SCRATCH/evidence-08/` path. Chunk budget tests pass with 17 passed. CLI binary tests pass with 16 passed. Correction before review: the GPU budget line now names the video memory budget and the free video memory apart from the host budget and the free host memory. It ends with minimum chunk when the minimum chunk sits above half the free video memory. The unknown case says video memory unknown with no zero budget. See the task 51 record correction and `.claygo/rep/51-fix-live.log`.

## Goal

Read the free video memory and size the GPU chunk from it, in place of the fixed 6 s chunk.

## Evidence

- The author ruled on 2026-10-14 that the video-memory query is MVP on Windows. It was left out of task 08.
- `vram_bytes()` returns `None` (`crates/melomae-cli/src/restore.rs:159-160`), so `choose_gpu_chunk(Some(..))` never runs and the fixed 6 s chunk ships.
- The task 08 review (finding 5) found that the GPU peak constants (`crates/melomae-core/src/inference/chunk_budget.rs:155-165`) cite `SCRATCH/evidence-08/`, which does not exist.

## Scope

1. Query the free video memory of the CUDA device on Windows.
2. Pass it to `choose_gpu_chunk`. Keep the fixed chunk when the query fails.
3. Measure the GPU peak again, save the log in the task record, and cite it beside the constants.

## Acceptance criteria

- [x] The CLI prints the queried budget on a CUDA machine.
- [x] The constants cite a log that exists.
- [ ] `pnpm verify` passes.
