# 54 — Measure the GPU speed in a release build

**Status:** DONE
**Phase:** 1 — Restoration engine
**Depends on:** 08
**SRS:** §6
**Stack:** §C
**Assigned to:** Agent
**Started:** 2026-12-30 on branch `lane/measure` at base `2376a72a9a5b4d6afada41472c8169c7cbf7b1f0`, in worktree `.claygo/wN` (lane N). Part 2 step 1 ran on 2026-12-31.
**Outcome:** Step 1 accuracy run done. Times are not valid. The machine held other lane work and the idle check stayed off by instruction. The release `inference_gpu` binary ran the parity test once (run `54-parity-1-cold`, exit 0). GPU against CPU gave max abs 4.910529e-4 and 5.491078e-4 with RMSE 5.707183e-5 and 5.674876e-5. GPU against golden gave max abs 5.943924e-4 and 6.750226e-4 with RMSE 6.199955e-5 and 6.015545e-5. Both comparisons meet SRS §12.1. The GPU is an NVIDIA GeForce RTX 3060 Laptop GPU at compute capability 8.6 with driver 621.47. Logs are in `.claygo/rep/N/measure-raw.log` and `.claygo/rep/N/step1a-terminal.log` and `.claygo/rep/N/measure-state.jsonl`. The parity test time is no result this ticket needs. Runs `54-parity-2` and `54-parity-3` are dropped. GPU speed runs on the 6 s fixture and the four-minute file follow in window A. The task 08 Outcome holds the correction. Window A ran on 2026-12-31 in one heavy slot with idle checks on. The release CLI with `--device gpu` and no chunk flag ran on the 6 s fixture (file `fixtures/ori_wav.wav`). Runs gave walls 3.406 s, 3.110 s and 2.938 s. The first run is the cold run. Median wall is 3.110 s with range 2.938 s to 3.406 s. Median end-to-end RTF is 0.5183. The chooser picked chunk 6 s in all three runs. The four-minute file gave walls 67.266 s, 67.328 s and 67.359 s. Median wall is 67.328 s with range 67.266 s to 67.359 s. Median end-to-end RTF is 0.2805. The chooser picked chunk 6 s in all three runs. The video memory budget printed 4580179968 bytes. Free video memory printed 5234491392 bytes in the warm runs. Logs are in `.claygo/rep/N/measure-raw.log` and `.claygo/rep/N/window-a-terminal.log` and `.claygo/rep/N/measure-state.jsonl`. All numbers come from the release binaries in `.claygo/rep/N/bin/`. The full local gate passed on 2026-12-31 at `e83cb71` with 27 steps and no failure.

## Goal

Record the GPU real-time factor and the GPU parity numbers from a release build, each with its log.

## Evidence

- The author ruled on 2026-10-14 that the release-build measurement is MVP on Windows. Task 08 measured only debug builds.
- The task 08 review (findings 4 and 8) found that the parity numbers in the task 08 Outcome come only from a log built in the withdrawn shared Cargo folder, and that RTF 0.5785 has no log. The only valid CLI run shows RTF 0.883 on a 6 s fixture (`08-cli-device.txt`).

## Scope

1. Run `cargo test -p melomae-core --test inference_gpu gpu_restore_matches -- --nocapture` in its own target folder, and save the printed parity lines.
2. Run the release CLI with `--device gpu` on the 6 s fixture and on a longer one, and save each log.
3. Correct the task 08 Outcome to quote these numbers with their logs.

## Acceptance criteria

- [x] Each number in the task 08 Outcome cites a log made in its own target folder.
- [x] `pnpm verify` passes.
