# 59 — Give the engine lock its real reason

**Status:** TODO
**Phase:** 1 — Restoration engine
**Depends on:** 46
**SRS:** §6, §12
**Stack:** §C
**Assigned to:** Agent
**Started:** 2026-12-30. Base `0f934ae299f6fa68bb7b76e516a5ba6e56c0c4b5` on branch `lane/cli-restore`.
**Outcome:** DONE, apart from `pnpm verify`. The orchestrator gate owns that box. The comment on `engine_lock` in `crates/melomae-cli/tests/restore_e2e.rs` now states the memory reason. It names the 17 s golden chunk at about 9.9 GB as the longest case in the binary. It states that every run passes a fixed chunk, so no chooser runs here. The old chooser claim is gone. The lock itself did not change. A search for the old claim finds no hit. The test binary compiles in the build slot and `cargo fmt --check` passes. This ticket changes a comment only, so it needs no new test.

## Goal

Make the comment on the restore test engine lock state why the lock exists.

## Evidence

- The task 46 review (2026-11-18, `.claygo/mt-evidence/reports/46-review.md` non-blocking 3): `crates/melomae-cli/tests/restore_e2e.rs:78` says parallel threads would "make the chunk chooser reject a chunk that fits on an idle machine". Every restore run in that binary now passes `--chunk-seconds`, so no chooser runs.
- The lock still keeps the 17 s golden case, about 9.9 GB, alone in memory.

## Scope

1. Keep the lock. Reword its comment to the memory headroom of the golden case.

## Acceptance criteria

- [x] The comment names the memory headroom, not the chooser.
- [ ] `cargo test -p melomae-cli` passes.
