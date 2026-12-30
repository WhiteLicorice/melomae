# 56 — Keep the rows under a folder the scan cannot stat

**Status:** DONE
**Phase:** 2 — Metadata, triage, and provenance
**Depends on:** 44
**SRS:** §4
**Stack:** §D
**Assigned to:** Agent
**Started:** 2026-12-30 on branch `lane/triage` at `89f3993`, in worktree `.claygo/wE`.
**Outcome:** DONE. A stored row goes only when `metadata` and `symlink_metadata` both give `NotFound` at its path, so no entry stands there. One merge exception stands beside that rule. A file found under two spellings of one path keeps exactly one row, and the other spelling goes in the same scan. A duplicate candidate under a dead root stays, equal keys included. A root that gives `NotFound` at the listing, or no longer answers at the one root check after the candidate pass, keeps every row strictly under it. Only the row at the root path itself can go, and only with proof. An unreadable row waits until that root check. A dead root at or above its path drops the held row, keeps the stored row, and lets a new path get no row. A root that answers writes the held row. The order is visits, candidate pass, the one root check, held writes, then one batch deletion. On Windows each root takes its long path form before the walk, so a short name and its long name are one folder. One path key compares whole components for the stored lookup, for `present`, and for both prefix checks. It ignores case and separator style on Windows and stays exact on Linux. `scanned` and `unreadable` count only a row that was written. `removed` counts the rows in the batch deletion. `skipped` counts unchanged files only. Known limit: a drive letter that answers while other media is in the drive looks like deleted files under the root `E:\`. Known limit: a mount or share below a root that goes away during the visits can leave unreadable rows over good rows, and the next scan after it comes back repairs them. Dated evidence: the unix behavior test `triage_scan_keeps_rows_under_a_folder_it_cannot_stat` in `crates/melomae-core/tests/triage_scan.rs` holds this rule in the merged tree, and it ran and failed first on a Linux machine in the lane round. Batch gate on 2026-12-31, on the RTX 3060 Laptop machine, in two runs. The steps of `pnpm verify` ran on `b50dca1`: every step passed except `cargo test`, which stopped at `store_recovery`, because two tests used schema version 3 as a future version. Commit `a0432ab` corrected these two tests. The test targets from `store_recovery` on then passed on `e77a60d`, which differs from `b50dca1` only in those tests and in ticket text. Counts: board 145 records, unittest 12 passed, Vitest 35 passed, cargo 477 passed, 0 failed, 10 ignored, pytest 65 passed.

## Goal

Keep the stored rows under a folder whose `metadata` call fails, because the folder still exists.

## Evidence

- The task 44 round 2 review (finding 2): the removal pass protects a skipped path only while `path.is_dir()` succeeds (`crates/melomae-core/src/triage/mod.rs:232`). A folder inside a listable but untraversable folder fails `metadata`, becomes a `ScanSkip` (`:644-649`), fails `is_dir()`, and loses every stored row under it.
- A WSL probe as uid 1000 with a real `0400` folder removed `locked/sub/deep.wav` while the file still existed (`C:\mt\probe44-r2-review.sh`).

## Scope

1. Record on `ScanSkip` whether the path was `NotFound`, from the error kind in `collect_files`.
2. Protect the rows under every skip that is not `NotFound`, in place of the `is_dir()` test.

## Test-first plan

1. A `#[cfg(unix)]` test builds the nested `0400` shape and expects the deep row to stay. It fails before the fix.
2. `triage_scan_removes_the_row_of_a_deleted_file_root` still passes.

## Acceptance criteria

- [x] The rows under an unstattable folder stay, and the rows of a deleted root go.
- [x] The unix test ran and failed first on a Linux machine.
- [x] `pnpm verify` passes.
