# B-070 — Re-measure the four-minute CPU speed at the shipping chunk

**Status:** TODO
**Severity:** Future-deferred non-MVP
**Depends on:** 46, 63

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

- [ ] A log records the four-minute end-to-end RTF on an idle machine at the shipping chunk and at the fixed 6 s chunk.
- [ ] The record compares the shipping-chunk RTF with the §12.2 bound 3.24 and marks the result confirmed or not.
- [ ] The ignored test either asserts the bound at the shipping chunk or documents that its printed RTF is not a §12.2 check.
- [ ] `pnpm verify` passes.
