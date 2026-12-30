# 55 — Retry an unreadable file on the next scan

**Status:** DONE
**Phase:** 2 — Metadata, triage, and provenance
**Depends on:** 44
**SRS:** §4
**Stack:** §D
**Assigned to:** Agent
**Started:** 2026-12-30 on branch `lane/triage` at `a31614c691b4584f54da9e4a29331d5272c44e7b`, in worktree `.claygo/wE`.
**Outcome:** DONE in commit `89f3993`. The `visit` shortcut in `crates/melomae-core/src/triage/mod.rs` now skips the `Unchanged` return when the stored verdict is `Unreadable`, so each scan reads the file again. The new test `triage_scan_retries_a_file_that_is_readable_again` in `crates/melomae-core/tests/triage_scan.rs` denies `(R)` with `icacls`, scans, drops the guard to lift the deny, and scans again. The guard also drops on unwind, so a failed assert lifts the deny in teardown. Red first on Windows: `.claygo/rep/55-red.txt` shows `assertion left == right failed: a file that is readable again is read on the next scan, left: 0, right: 1` at `triage_scan.rs:509`, with 0 passed and 1 failed. Green after the fix: the new test passes alone, the full `triage_scan` binary passes 13 tests on Windows, and the `triage::` unit tests pass 14. The full gate is left to the orchestrator. Batch gate on 2026-12-31, on the RTX 3060 Laptop machine, in two runs. The steps of `pnpm verify` ran on `b50dca1`: every step passed except `cargo test`, which stopped at `store_recovery`, because two tests used schema version 3 as a future version. Commit `a0432ab` corrected these two tests. The test targets from `store_recovery` on then passed on `e77a60d`, which differs from `b50dca1` only in those tests and in ticket text. Counts: board 145 records, unittest 12 passed, Vitest 35 passed, cargo 477 passed, 0 failed, 10 ignored, pytest 65 passed.

## Goal

Give a verdict to a file that was unreadable and is readable again, on the next scan.

## Evidence

- The task 44 round 2 review (2026-11-18, `.claygo/mt-evidence/reports/44-review.md` finding 1): a read failure stores an unreadable row with the file's real size and time (`crates/melomae-core/src/triage/mod.rs:295-300`). The next scan sees the same size and time and returns `Unchanged` (`:284-288`) without a read.
- A scratch test denied `(R)`, scanned, lifted the deny, and scanned again. The verdict stayed `Unreadable`, with `scanned=0 skipped=1`.

## Scope

1. Skip the `Unchanged` shortcut when the stored verdict is `Unreadable`, so each scan reads the file again.

## Test-first plan

1. A Windows test denies `(R)`, scans, lifts the deny, and scans. It expects a real verdict. It fails before the fix.

## Acceptance criteria

- [x] A file that is readable again gets a real verdict on the next scan.
- [x] The new test failed first.
- [x] `pnpm verify` passes.
