# 53 — Size the GPU chunk from free video memory

**Status:** DONE
**Phase:** 1 — Restoration engine
**Depends on:** 08
**SRS:** §6
**Stack:** §C
**Assigned to:** Agent
**Started:** 2026-12-30 on branch `lane/gpu-query` at base `a31614c691b4584f54da9e4a29331d5272c44e7b`, in worktree `.claygo/wA`, on top of the task 65 commit.
**Outcome:** The CLI queries free video memory through `vram_bytes` in `crates/melomae-cli/src/restore.rs` with the task 65 device query. `choose_gpu_chunk` in `crates/melomae-core/src/inference/chunk_budget.rs` charges only the predicted GPU peak against seven eighths of the free video memory. It does not charge the whole-file host reserve against video memory. The reserve lives in host RAM. When the video memory budget cannot fit the minimum chunk and the host check passes, the chooser returns the minimum chunk. Red first for the reserve charge in `.claygo/rep/53-red.txt` and for the small free value in `.claygo/rep/53-red-smallfree.txt`. GPU tests give chunk 8 s on 6 GiB for a 600 s stereo file, the minimum chunk at 256 MiB and 2 GiB and at one byte below the free value 3542389321 bytes whose seven eighths budget just falls below the minimum peak, chunk 6 s at the free value 5234491392 bytes with a budget of 4580179968 bytes, and the boundary neighbors 8 s and 9 s at the extrapolated boundary. `predicted_gpu_peak_bytes` returns the measured additional reserved value for 4 s to 8 s and a line above 8 s. The measured values on an RTX 3060 Laptop GPU at 8.6 with driver 621.47 are 3099590656 bytes at 4 s, 4177526784 bytes at 5 s and 6 s, and 5247074304 bytes at 7 s and 8 s. The method took free memory from `cudaMemGetInfo` right after the session load and the peak from `nvidia-smi` sampling in a fresh process per chunk on the 60 s stereo input. The log is `.claygo/rep/53-reserved-after-load.log`. Above 8 s the line adds 1077936128 bytes per chunk second. That part is an extrapolation. No run measured above 8 s for this table. A superseded version charged the reserve against a share of one half and picked chunk 4 s on this machine. A live chosen run printed chunk 6 s with a video memory budget of 4580179968 bytes and free video memory of 5234491392 bytes and ran on the GPU (live run at the lane head). Chunk budget tests pass with 32 passed. CLI binary tests pass with 21 passed. Batch gate on 2026-12-31, on the RTX 3060 Laptop machine, in two runs. The steps of `pnpm verify` ran on `b50dca1`: every step passed except `cargo test`, which stopped at `store_recovery`, because two tests used schema version 3 as a future version. Commit `a0432ab` corrected these two tests. The test targets from `store_recovery` on then passed on `e77a60d`, which differs from `b50dca1` only in those tests and in ticket text. Counts: board 145 records, unittest 12 passed, Vitest 35 passed, cargo 477 passed, 0 failed, 10 ignored, pytest 65 passed. Lane N part 2 reading, accepted by the orchestrator: timing uses the 60 s file. Smaller chunks are 5 s and 4 s below the chosen chunk. Timed runs follow in window A. Window A ran on 2026-12-31 on the 60 s file with three runs each in rotation. The chosen run omits `--chunk-seconds`. It picked chunk 6 s in all three runs. It gave walls 18.125 s, 17.735 s and 17.734 s. Median wall is 17.735 s with range 17.734 s to 18.125 s. Median RTF is 0.2956. Chunk 5 s gave walls 18.813 s, 19.047 s and 18.875 s. Median wall is 18.875 s with range 18.813 s to 19.047 s. Median RTF is 0.3146. Chunk 4 s gave walls 22.047 s, 21.860 s and 22.422 s. Median wall is 22.047 s with range 21.860 s to 22.422 s. Median RTF is 0.3675. The three ranges do not overlap. Chunk 5 s costs 6.4% of median wall over the chosen chunk. Chunk 4 s costs 24.3%. Logs are in `.claygo/rep/N/measure-raw.log` and `.claygo/rep/N/window-a-terminal.log`.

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
- [x] The constants cite a log that exists, and the chunk budget tests in `crates/melomae-core/src/inference/chunk_budget.rs` hold the same table values.
- [x] `pnpm verify` passes.
