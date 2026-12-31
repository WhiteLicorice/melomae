# B-070 — Re-measure the four-minute CPU speed at the shipping chunk

**Status:** DONE
**Severity:** Future-deferred non-MVP
**Depends on:** 46, 63
**Started:** 2026-12-31 on branch `lane/measure` in worktree `.claygo/wN` (lane N, part 2 window B).
**Outcome:** Window B ran on 2026-12-31 on a quiet machine in heavy slots with idle checks on. The shipping chooser run (`b070-chooser-1`) restored the four-minute file on CPU at chunk 16 s. Wall was 684.781 s. End-to-end RTF was 2.8533. Predicted total was 10207244117 bytes. Budget was 10507286528 bytes from 21014573056 bytes available. SRS §12.2 allows 1.2 times torch CPU RTF 2.70, which is 3.24. The shipping RTF 2.8533 meets the bound. That result is confirmed for this idle run. It rests on one run. Run `b070-chooser-2` did not run. The GO rule runs it only when the first RTF lies between 2.9 and 3.6. The value 2.8533 lies below 2.9. The fixed 6 s number comes from the ignored four-minute test (`61-e2e-4min-1`). It printed wall 905.3 s and end-to-end RTF 3.7720 at chunk 6 s. Predicted total was 4792531797 bytes. Process peak was 4758593536 bytes. Error was -0.71%. The fixed-chunk RTF sits above 3.24. It is no shipping-chunk result. The test doc states that limit. Logs are in `.claygo/rep/N/measure-raw.log` and `.claygo/rep/N/window-b1-terminal.log` and `.claygo/rep/N/window-b2-terminal.log` and `.claygo/rep/N/measure-state.jsonl`. Both four-minute numbers rest on n=1. The shipping number rests on one run. The fixed 6 s number rests on one run. The chooser took chunk 16 s because the machine held about 20 GB of free RAM at job start (21014573056 bytes available). The §12.2 bound holds for this machine with this much free RAM. A machine with less free RAM takes a shorter chunk from the same chooser. A shorter chunk runs slower. The ticket 61 run shows the size of that cost. At chunk 6 s the end-to-end RTF was 3.7720 on this machine. That value sits above the bound 3.24. A low-RAM machine can therefore sit above the bound on the shipping path. This record does not hide that limit. The confirmed result covers this machine and this free RAM only. The full local gate passed on 2026-12-31 at `e83cb71` with 27 steps and no failure.

## Impact

The ignored four-minute CPU test printed end-to-end RTF 4.7268. SRS §12.2 allows at most 1.2 x torch CPU RTF 2.70 = 3.24. The test does not assert RTF, so the gate stays green while the printed number is 46 percent above the bound.

The test runs a fixed 6 s chunk, not the shipping chooser. The last shipping-chunk measurement is task 07 on 2026-10-13 at RTF 3.0868. Nobody has repeated it since task 46 fixed the test to 6 s and task 63 moved to ONNX Runtime 1.31.

## Evidence

- On 2026-12-07 at commit `9ab62e2` on branch `pr3-ort-hardening`, `cargo test -p melomae-cli --test restore_e2e -- --ignored --exact --nocapture --test-threads=1 e2e_restore_four_minutes_on_cpu` printed `four-minute restore: wall 1134.4s, audio 240s, end-to-end RTF 4.7268, chunk 6s, predicted 4538515797 bytes, peak 4752982016 bytes, error 4.73%, SRS §12.2 baseline torch CPU RTF 2.70`. Exit 0.
- `crates/melomae-cli/tests/restore_e2e.rs:39`: `TEST_CHUNK_SECONDS` is `"6"`. Line 465 passes it to the four-minute run. Task 46 set this fixed chunk so the restore tests do not read free memory.
- `crates/melomae-cli/tests/restore_e2e.rs:492-526`: the test asserts a successful exit and the output length. It does not assert the real-time factor.
- `docs/melomae-srs.md:155`: the §12.2 bound is 1.2 x the torch CPU RTF 2.70.
- `tasks/mvp/07-add-the-restore-command-line-entry.md:14`: the last four-minute run at the shipping chunk measured RTF 3.0868 at chunk 19 s, and the 3.24 bound held.
- `tasks/mvp/63-move-to-onnx-runtime-1-31-and-ort-rc-15.md:10`: a CPU RTF A/B on a loaded machine gave medians 6.49 and 6.92, with single runs from 3.5 to 9.2. Inferred, not confirmed: machine noise is large, so 4.7268 needs a repeat on an idle machine before it is called a regression.

## Why this does not block MVP

The shipping path uses the free-memory chooser, and task 07 measured that path within the bound. The ignored test now uses a small fixed chunk for memory stability, so its RTF is not the shipping RTF. No failure has been reproduced on the shipping chunk. This record re-measures that path and decides whether the bound needs a test.

## Expected behavior

An idle-machine run records the four-minute end-to-end RTF at the shipping chunk and at the fixed 6 s chunk, each with its log. The record states whether the shipping chunk meets 3.24. The ignored test then either asserts the bound at the shipping chunk or states that its printed RTF is a fixed-chunk number, not a §12.2 check.

## Promotion condition

Promote this record when the CPU performance work before release starts, when SRS §12.2 is reviewed for the release candidate, or when a user reports a slow restore.

## Acceptance criteria

- [x] A log records the four-minute end-to-end RTF on an idle machine at the shipping chunk and at the fixed 6 s chunk.
- [x] The record compares the shipping-chunk RTF with the §12.2 bound 3.24 and marks the result confirmed or not.
- [x] The ignored test either asserts the bound at the shipping chunk or documents that its printed RTF is not a §12.2 check.
- [x] `pnpm verify` passes.
