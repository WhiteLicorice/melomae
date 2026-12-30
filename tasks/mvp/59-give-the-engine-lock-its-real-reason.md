# 59 — Give the engine lock its real reason

**Status:** DONE
**Phase:** 1 — Restoration engine
**Depends on:** 46
**SRS:** §6, §12
**Stack:** §C
**Assigned to:** Agent
**Started:** 2026-12-30. Base `0f934ae299f6fa68bb7b76e516a5ba6e56c0c4b5` on branch `lane/cli-restore`.
**Outcome:** DONE. The comment on `engine_lock` in `crates/melomae-cli/tests/restore_e2e.rs` now states the memory reason. It names the 17 s golden chunk at about 9.9 GB as the longest case in the binary. It states that every run passes a fixed chunk, so no chooser runs here. The old chooser claim is gone. The lock itself did not change. A search for the old claim finds no hit. The test binary compiles in the build slot and `cargo fmt --check` passes. This ticket changes a comment only, so it needs no new test. Batch gate on 2026-12-31, on the RTX 3060 Laptop machine, in two runs. The steps of `pnpm verify` ran on `b50dca1`: every step passed except `cargo test`, which stopped at `store_recovery`, because two tests used schema version 3 as a future version. Commit `a0432ab` corrected these two tests. The test targets from `store_recovery` on then passed on `e77a60d`, which differs from `b50dca1` only in those tests and in ticket text. Counts: board 145 records, unittest 12 passed, Vitest 35 passed, cargo 477 passed, 0 failed, 10 ignored, pytest 65 passed.

## Goal

Make the comment on the restore test engine lock state why the lock exists.

## Evidence

- The task 46 review (2026-11-18, `.claygo/mt-evidence/reports/46-review.md` non-blocking 3): `crates/melomae-cli/tests/restore_e2e.rs:78` says parallel threads would "make the chunk chooser reject a chunk that fits on an idle machine". Every restore run in that binary now passes `--chunk-seconds`, so no chooser runs.
- The lock still keeps the 17 s golden case, about 9.9 GB, alone in memory.

## Scope

1. Keep the lock. Reword its comment to the memory headroom of the golden case.

## Acceptance criteria

- [x] The comment names the memory headroom, not the chooser.
- [x] `cargo test -p melomae-cli` passes.
