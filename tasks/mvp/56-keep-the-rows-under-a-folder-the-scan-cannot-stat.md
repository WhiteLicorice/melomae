# 56 — Keep the rows under a folder the scan cannot stat

**Status:** TODO
**Phase:** 2 — Metadata, triage, and provenance
**Depends on:** 44
**SRS:** §4
**Stack:** §D
**Assigned to:** Agent
**Started:** 2026-12-30 on branch `lane/triage` at `89f3993`, in worktree `.claygo/wE`.
**Outcome:** DONE in commits `29bf841` and `d8287e6` (formatting). `ScanSkip` in `crates/melomae-core/src/triage/mod.rs` now records `not_found` from the error kind at each construction site in `collect_files` and `walk`. The removal pass protects the rows under every skip with `not_found` false, in place of the `is_dir()` test. The walk also records a skip for an audio-named path it cannot stat, so the rows under a folder with an audio extension in its name stay too. The new test `triage_scan_keeps_rows_under_a_folder_it_cannot_stat` builds `locked/sub/deep.wav` and `locked/pack.mp3/inner.wav`, sets mode `0400` on `locked`, and expects both rows to stay. The mode guard restores the mode on drop. Red first on Linux: `.claygo/rep/56-red.txt` shows `assertion left == right failed: a folder whose entries cannot be stat'ed is not a deletion, left: 2, right: 0`. Linux ran in WSL `Ubuntu` as user `ren` (uid 1000). The WSL home had no `cargo` at the first check, so rustup stable 1.101.0 was installed for that user without sudo. The build clone is `/home/ren/melomae-e/wE`. The clone came from the repository through `/mnt/d` with branch `lane/triage` checked out, because the linked worktree `.claygo/wE` holds a Windows `gitdir` path that git in WSL cannot read. Green on Linux after the fix: the new test passes, `triage_scan_removes_the_row_of_a_deleted_file_root` passes, `triage_scan_reports_the_files_of_a_folder_it_cannot_traverse` passes, and the full `triage_scan` binary passes 15 tests. Git LFS does not run in that WSL home, so the real `fixtures/ori_wav.wav` was copied from the worktree into the clone and `tools/fetch_ffmpeg.py` fetched the pinned Linux ffmpeg into the clone. Green on Windows: the full `triage_scan` binary passes 13 tests. `cargo fmt --check` and `cargo clippy --workspace --all-targets -- -D warnings` pass. The full gate is left to the orchestrator.

**Outcome, fix round 1:** DONE in commit `797e9a5` after review R4 found five older defects beside the ticket 56 fix. The scan now removes a row only when it has proof that the file is gone. The proof needs `metadata` and `symlink_metadata` to both give `NotFound` at the row path. A missing folder or drive root keeps every row strictly under it, and only the row at the root path itself can go. The module doc and the `scan_roots` doc state the rule. A non-audio file root keeps its row on a folder scan and loses it once the file is deleted. Path comparison uses one component key for the stored lookup, for `present`, and for both prefix checks. On Windows the key ignores case and separator style. On Linux the key stays exact. The original path stays for storage and for opening, and exactly one row stays for a file found under another spelling. A dangling link gets a skip with `not_found` false, so its row stays and the report shows the link. The walk reads `DirEntry::file_type` before it stats an entry, so a folder with an audio extension in its name gets only the skip and no triage row. Red first on both systems: `.claygo/rep/56-red-2.txt` holds the Windows run (13 passed, 5 failed) and the Linux run (14 passed, 4 failed), and each failure names its defect. Green after the fix: the full `triage_scan` binary passes 18 tests on Windows and 18 tests on Linux, and the `triage::` unit tests pass 16 on each system. `cargo fmt --check` and `cargo clippy --workspace --all-targets -- -D warnings` pass. F4 from review R4 is not in this lane, because it needs a store schema change. The full gate is left to the orchestrator.

**Outcome, fix round 2:** DONE in commit `78b5d3d` after review R8. The scan collects the rows to remove first and asks each root again right before the deletion. A root that no longer answers keeps every row strictly under it and adds one skip. This check also covers a root whose walk returned an error. A path with no entry standing at it is gone, not unreadable, so a good row survives a drive that goes away and a really deleted file leaves no unreadable row. `Store::delete_triage_items` in `crates/melomae-core/src/store/mod.rs` sits next to `delete_triage_item` and deletes the collected rows in one transaction, with no migration change. The 10 000 row removal case takes 0.8 s on Windows and 0.24 s on Linux in a debug build, against 57.9 s and 198.6 s in review R8. On Windows each root takes its long path form with `GetLongPathNameW` before the walk, so a short name and its long name are one folder. A root that does not answer keeps its spelling. The module doc, the `ScanSkip.not_found` doc, and the `scan_roots` doc state the removal rule with the duplicate spelling merge. Red first on both systems: `.claygo/rep/56-red-3.txt` holds the runs, and each failure names its defect. Green after the fix: `triage_scan` passes 19 tests on Windows and 18 tests on Linux, the `triage::` unit tests pass 19 on each system, the `store::` unit tests pass 9 on each system, and `store_e2e` passes 1 on each system. `cargo fmt --check`, workspace clippy with all targets, and `python tasks/validate_board.py` pass on Windows. Linux clippy passes for the library target. The full gate is left to the orchestrator.

**Outcome, fix round 3:** DONE in commit `49b7193` after the reviewer notes. An unreadable row now waits in `scan_roots_with` until the one root check after the visits. A root at or above the path that no longer answers drops the held row, writes nothing for that path, and keeps the stored row. A new path under such a root gets no row. A root that answers writes the row as before, and `scanned` and `unreadable` count only a row that was written. The same root check decides the deletions after it, so the scan asks each root once. The `visit` doc no longer claims that a drive that went away always gives `NotFound`. `Store::delete_triage_item` is removed, because the batch delete replaced its last call. Known limit: a drive letter that answers while other media is in the drive looks like deleted files under the root `E:\`. Red first on both systems: `.claygo/rep/56-red-4.txt` holds the runs (3 failed and 1 passed on each system, and each failure names the defect). Green after the fix: `triage_scan` passes 19 tests on Windows and 18 tests on Linux, the `triage::` unit tests pass 23 on each system, the `store::` unit tests pass 9 on each system, and `store_e2e` passes 1 on each system. `cargo fmt --check` and workspace clippy with all targets pass on Windows. Linux clippy passes for the library target. The full gate is left to the orchestrator.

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
- [x] The unix test ran and failed first on a Linux machine, with the log in the task record.
- [ ] `pnpm verify` passes.
