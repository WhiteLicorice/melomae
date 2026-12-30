# B-031 — Measure chunk timing medians and output parity

**Status:** TODO
**Severity:** Future-deferred non-MVP
**Depends on:** 05
**Started:** 2026-12-31 on branch `lane/measure` in worktree `.claygo/wN` (lane N, part 2 step 1).
**Outcome:** Step 1 accuracy run done. Times are not valid. Reading accepted by the orchestrator: arena timing uses the existing probe with explicit session options. Threads stay at the engine default for both configs. The test harness runs one test at a time. The 60 s comparison ran on 2026-12-31. ONNX CPU at chunk 6 s against stock torch at chunk 6 s, overlap 1 s and pad 1 s gave channel 0 max abs 4.976988e-6 with RMSE 3.651893e-7. Channel 1 gave max abs 2.056360e-6 with RMSE 2.414450e-7. Both channels meet SRS §12.1. Stock torch ran from the vendored Apollo model with the pinned checkpoint. `C:\Lab\Apollo` is missing on this machine. That missing folder is a pre-existing flaw in `tools/parity/make_golden.py:34` and `tools/export/run_stock.py:22`. No tool changed. Logs are in `.claygo/rep/N/measure-raw.log` and `.claygo/rep/N/step1b-terminal.log`. Arena timed medians follow in window A.

## Impact

Task 05 timed each configuration once, cold, so the arena-off real-time factor (+5.8%) is not a median. The 60 s acceptance compares peak memory only, not the output samples against stock Apollo. Both task 05 reviews found this (N1).

## Why this does not block MVP

The 6 s parity test already compares output samples, and the arena change is a session option.

## Expected behavior

Repeated alternating runs with fixed threads give median real-time factors for arena on and off, and the 60 s output matches stock Apollo within the parity tolerance.

## Promotion condition

Promote this task with the next performance work (task 08), or when a user reports slower restores.

## Acceptance criteria

- [ ] A measurement records at least five alternating runs per configuration with the median.
- [x] A 60 s comparison against stock Apollo passes the parity tolerance.
