# 48 — Guard the last-chunk clamp with tests

**Status:** DONE
**Phase:** 1 — Restoration engine
**Depends on:** 36
**SRS:** §6
**Stack:** §C
**Assigned to:** Agent
**Started:** 2026-12-30 at `38de16f`, clean tree.
**Outcome:** Two fake model tests join `the_last_segment_never_pads_past_the_file_end` in `crates/melomae-core/src/inference/mod.rs`. The first uses 850 samples with 400 sample chunks, 100 samples of overlap, and 200 samples of pad. The segment lengths are 800, 750, and 800. Only the chunk before the last is clamped. The second uses 1000 samples with 600 sample chunks, 100 samples of overlap, and no pad. The segment lengths are 600 and 500. The parity matrix in `crates/melomae-core/tests/inference_parity.rs` is now 16, 16.5, 17, and 19 seconds. The 18 second length left the matrix. Red with the task 36 stop reverted to a zero filled segment (`48-red.txt` in the run records): the unit lengths were 800, 800, 800 and 600, 600. The parity failures listed only 16.5 s and 17 s, each at max abs 6.710718e-1 on channel 0. The 16 s and 19 s lengths stayed inside the limits. Green: the inference unit tests in a build slot at `38de16f` gave 20 passed in that filtered run. The parity matrix test in the heavy slot passed in 489.41 s. Every length gave max abs 3.611147e-4 and RMSE 2.271771e-5 at most. The production code is unchanged in the commit. Batch gate on 2026-12-31, on the RTX 3060 Laptop machine, in two runs. The steps of `pnpm verify` ran on `b50dca1`: every step passed except `cargo test`, which stopped at `store_recovery`, because two tests used schema version 3 as a future version. Commit `a0432ab` corrected these two tests. The test targets from `store_recovery` on then passed on `e77a60d`, which differs from `b50dca1` only in those tests and in ticket text. Counts: board 145 records, unittest 12 passed, Vitest 35 passed, cargo 477 passed, 0 failed, 10 ignored, pytest 65 passed.

## Goal

Make the regression tests for task 36's last-chunk change cover every path that the change touches, so a later edit can't break it unnoticed.

## Evidence

- The task 36 review (2026-11-18) found that only the 17 s case of the four matrix lengths (`crates/melomae-core/tests/inference_parity.rs:51`) reaches the changed code. 18 s and 19 s take `run_full_file`, and at 16 s the old zero fill had no effect. Task 36's red log (`36-red.txt:128-135`) shows 16, 18, and 19 s passing before the fix.
- The committed unit test's two chunks both see the whole 1000-sample file. Nothing covers the clamp on a chunk before the last, or the `pad = 0` case (`crates/melomae-core/src/inference/mod.rs:328`, `:411`).
- The reviewer probed both cases by hand and the code is correct. The gap is in the guard, not the fix.

## Scope

1. Add two fake-model unit cases: the clamp on a chunk before the last, and `pad = 0`. They need no model.
2. Replace one of the 18 s and 19 s matrix lengths with 16.5 s, which also reaches the changed path.

## Out of scope

- Any change to the inference code.

## Test-first plan

1. Revert task 36's clamp in a scratch copy. Each new case fails there for the reason it names.
2. With the clamp in place, they pass.

## Acceptance criteria

- [x] A fake-model test covers the clamp on a chunk before the last.
- [x] A fake-model test covers `pad = 0`.
- [x] The parity matrix has two lengths that reach the changed path.
- [x] Each new test fails with the clamp reverted.
- [x] `pnpm verify` passes.
