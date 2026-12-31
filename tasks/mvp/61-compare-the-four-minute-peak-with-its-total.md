# 61 — Compare the four-minute peak with its total

**Status:** DONE
**Phase:** 1 — Restoration engine
**Depends on:** 46
**SRS:** §6, §12
**Stack:** §C
**Assigned to:** Agent
**Started:** 2026-12-30 on branch `lane/measure` at base `2376a72a9a5b4d6afada41472c8169c7cbf7b1f0`, in worktree `.claygo/wN` (lane N, part 1).
**Outcome:** Part 1 done. The four-minute test now compares like numbers. `predicted_total_from_budget_line` in `crates/melomae-cli/tests/restore_e2e.rs` parses `total ` from the `chunk budget:` line. The total is the reserve plus the predicted inference peak. `peak_error_percent` divides by that total. The printed line now reads `predicted total`. The test doc also states that the fixed 6 s chunk makes the printed RTF no shipping-chunk check of SRS §12.2 (ticket B-070). Red first in `.claygo/rep/61-red.txt`: the pure test got the inference peak 4538515797 bytes in place of the total 4792531797 bytes (exit 101). Green in `.claygo/rep/61-green.txt`: 1 passed. The sample numbers come from the B-070 record. The old parse printed error 4.73%. The corrected error on the same peak is about -0.83%. A search found no sibling with the defect. The two sites in `crates/melomae-core/tests/inference_chunk_budget.rs` already divide by `budget.total_bytes()`. The four-minute run itself stays for lane N part 2 on an idle machine. The release `restore_e2e` binary with this fix sits in `.claygo/rep/N/bin/`. Window B ran that binary on 2026-12-31 (run `61-e2e-4min-1`, exit 0). It printed wall 905.3 s, audio 240 s, end-to-end RTF 3.7720, chunk 6 s, predicted total 4792531797 bytes, peak 4758593536 bytes, error -0.71%. The printed error now compares the whole-process peak with the predicted total. The fixed-chunk number rests on n=1. Logs are in `.claygo/rep/N/measure-raw.log` and `.claygo/rep/N/window-b2-terminal.log` and `.claygo/rep/N/measure-state.jsonl`. The full local gate passed on 2026-12-31 at `e83cb71` with 27 steps and no failure.

## Goal

Make the ignored four-minute restore measurement compare like numbers.

## Evidence

- The task 46 review (non-blocking 5): `crates/melomae-cli/tests/restore_e2e.rs:502` parses `predicted inference peak`, the ONNX chunk only. The test compares it with the whole-process peak, which also holds the file reserve.
- For the 240 s stereo input the reserve is 254016000 bytes, so the printed error is about 5.6% high. The fixed line still prints `total`.

## Scope

1. Parse `total ` from the line, or add the reserve before the division.

## Acceptance criteria

- [x] The printed error compares the whole-process peak with the predicted total.
- [x] `cargo test -p melomae-cli -- --ignored` runs the four-minute test and prints the corrected error.
