# B-031 — Measure chunk timing medians and output parity

**Status:** DONE
**Severity:** Future-deferred non-MVP
**Depends on:** 05
**Started:** 2026-12-31 on branch `lane/measure` in worktree `.claygo/wN` (lane N, part 2 step 1).
**Outcome:** Step 1 accuracy run done. Times are not valid. Reading accepted by the orchestrator: arena timing uses the existing probe with explicit session options. Threads stay at the engine default for both configs. The test harness runs one test at a time. The 60 s comparison ran on 2026-12-31. ONNX CPU at chunk 6 s against stock torch at chunk 6 s, overlap 1 s and pad 1 s gave channel 0 max abs 4.976988e-6 with RMSE 3.651893e-7. Channel 1 gave max abs 2.056360e-6 with RMSE 2.414450e-7. Both channels meet SRS §12.1. Stock torch ran from the vendored Apollo model with the pinned checkpoint. `C:\Lab\Apollo` is missing on this machine. That missing folder was a flaw in `tools/parity/make_golden.py` and `tools/export/run_stock.py` during this run. Commit `d15a933` removed the folder from both tools later. Logs are in `.claygo/rep/N/measure-raw.log` and `.claygo/rep/N/step1b-terminal.log`. Arena timed medians follow in window A. Window A ran on 2026-12-31 with five alternating runs each on the 6 s parity input through the probe. Arena off gave process walls 15.375 s, 14.500 s, 14.593 s, 14.328 s and 14.484 s. Median wall is 14.500 s with range 14.328 s to 15.375 s. Median process RTF is 2.4167. Probe RTF values were 2.4040, 2.2822, 2.3021, 2.2581 and 2.2858. Median probe RTF is 2.2858. Arena on gave process walls 14.688 s, 14.547 s, 14.453 s, 14.188 s and 14.312 s. Median wall is 14.453 s with range 14.188 s to 14.688 s. Median process RTF is 2.4088. Probe RTF values were 2.2754, 2.2511, 2.2388, 2.1921 and 2.2160. Median probe RTF is 2.2388. The wall ranges overlap. The probe RTF ranges overlap at 2.2581 to 2.2754. No arena difference counts as real under the overlap rule. Logs are in `.claygo/rep/N/measure-raw.log` and `.claygo/rep/N/window-a-terminal.log`. The full local gate passed on 2026-12-31 at `e83cb71` with 27 steps and no failure.

## Impact

Task 05 timed each configuration once, cold, so the arena-off real-time factor (+5.8%) is not a median. The 60 s acceptance compares peak memory only, not the output samples against stock Apollo. Both task 05 reviews found this (N1).

## Why this does not block MVP

The 6 s parity test already compares output samples, and the arena change is a session option.

## Expected behavior

Repeated alternating runs with fixed threads give median real-time factors for arena on and off, and the 60 s output matches stock Apollo within the parity tolerance.

## Promotion condition

Promote this task with the next performance work (task 08), or when a user reports slower restores.

## Acceptance criteria

- [x] A measurement records at least five alternating runs per configuration with the median.
- [x] A 60 s comparison against stock Apollo passes the parity tolerance.
