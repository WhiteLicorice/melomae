# 60 — Print the chunk the fixed peak uses

**Status:** DONE
**Phase:** 1 — Restoration engine
**Depends on:** 46
**SRS:** §6, §12
**Stack:** §C
**Assigned to:** Agent
**Started:** 2026-12-30. Base `855747597c19a20cec920dda5b35d0bc14db91ba` on branch `lane/cli-restore`.
**Outcome:** DONE. `ChunkChoice::describe` in `crates/melomae-cli/src/restore.rs` now prints the rounded whole seconds at the start of the line. It also says that the predicted peak is for that rounded chunk. It keeps the fixed value at the end of the line. At 6.5 seconds the line reads `chunk 7s: reserve ... predicted inference peak 5079987029 bytes for the 7 s chunk, ... fixed by --chunk-seconds (6.5s)`. The peak value did not change. The line now names the chunk that the value describes. Red first in `60-red.txt` at the base: the new unit test found `chunk 6.5s` with the 7-second peak beside it. Green in the build slot: the CLI unit tests pass 20 and `restore_args` passes 14. Green in the heavy slot: `e2e_restore_reports_one_progress_line_per_chunk` passes with the new line. It reads the chunk seconds from the budget line. Clippy with `-D warnings` and `cargo fmt --check` pass. Batch gate on 2026-12-31, on the RTX 3060 Laptop machine, in two runs. The steps of `pnpm verify` ran on `b50dca1`: every step passed except `cargo test`, which stopped at `store_recovery`, because two tests used schema version 3 as a future version. Commit `a0432ab` corrected these two tests. The test targets from `store_recovery` on then passed on `e77a60d`, which differs from `b50dca1` only in those tests and in ticket text. Counts: board 145 records, unittest 12 passed, Vitest 35 passed, cargo 477 passed, 0 failed, 10 ignored, pytest 65 passed.

## Goal

Make the `chunk budget:` line for a fractional `--chunk-seconds` name the chunk that its predicted peak describes.

## Evidence

- The task 46 review (non-blocking 4): `ChunkChoice::describe` (`crates/melomae-cli/src/restore.rs:229-232`) computes the peak with `seconds.round()` and prints the unrounded `{seconds}`.
- At 6.5 s the line printed `chunk 6.5s: ... predicted inference peak 5079987029 bytes`. That value is `predicted_peak_bytes(7)`. The engine runs 286650 samples (`crates/melomae-core/src/inference/mod.rs:250`).

## Scope

1. Print the whole second used for the peak, or label the peak as the rounded chunk's.

## Test-first plan

1. A unit test of `describe` at 6.5 s fails before the fix.

## Acceptance criteria

- [x] The line for a fractional chunk names the chunk its peak describes.
- [x] The new test failed first.
- [x] `cargo test -p melomae-cli` passes.
