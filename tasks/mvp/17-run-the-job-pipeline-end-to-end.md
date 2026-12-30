# 17 — Run the job pipeline end to end

**Status:** TODO
**Phase:** 3 — Jobs and pipeline
**Depends on:** 07, 14, 15, 16, 31, 68
**SRS:** §6, §7, §8, §9
**Stack:** §B, §G
**Assigned to:** Agent
**Started:** 2026-12-31. Base `b50dca1d5ed07db3e9d93722e45e8f7bfe6bf0d6` on `lane/pipeline`, a clean tree.
**Outcome:** DONE in the lane. `crates/melomae-core/src/pipeline.rs` runs decode with hash, restore through `RestoreBackend` and `restore_on_device` unless restore is off, one encode call with tags and a stamped provenance value, and one ending transaction per job. The red run (`17-red.txt` in the lane reports) failed with 9 compile errors because the pipeline module, `hash_file`, `finish_job`, and `set_job_output_path` did not exist. Green runs: 26 light pipeline tests with a fake restore backend on real small files, 2 ETA unit tests, 17 encode format tests, 17 store library tests, and 21 CLI unit tests. The heavy run restored the real tag fixture MP3 from a nested folder with the real model on the GPU in 2.49 s with no fallback. The mirrored FLAC read back every fixture field, the front cover, and a parsing provenance value with `model=apollo`. The input stayed byte identical. Clippy and format are clean. The `pnpm verify` box stays open for the orchestrator gate. Fix round 1 after the orchestrator review: a resumed or retried job takes its format from its recorded path extension, batch planning resolves each input once and inserts the batch in one transaction (10 000 items plan and insert in 8.36 s in a debug build, against 14.0 s to 15.6 s for a 250 item pre-cancelled batch before the change), the inside check compares path components so a drive root input works, the mirror keeps input case, the ETA covers every channel, encode endings keep device and fallback facts, and `cancel_all` recovers from a poisoned lock. A 441 character path restores on this machine, so the Windows limit rejects nothing here. Only the last provenance value counts at recovery, now covered by a test with two values.

## Goal

Run each selected file through every stage, from input to mirrored output, with a durable state and a typed event stream.

## Scope

1. Run the stages in this order for each job:
   1. decode (task 03)
   2. restore through `RestoreBackend` (tasks 04 and 05) and `restore_on_device` for the CPU fallback (task 50), unless the job has restore turned off
   3. encode (task 06)
   4. copy tags and pictures (task 15) through the same `encode` call, which writes the tags into its temporary file before the rename
   5. write provenance and the history row (task 31)
   6. move the output into its mirrored path atomically (SRS §8.1 to §8.3)
2. Run one restore worker at a time.
3. Emit typed events: job ID, stage, progress, ETA, and message.
4. Isolate failures. One failed job does not stop the batch. A failed job can be retried.
5. Remove each job's temporary files when it ends.
6. Never write to an input file.
7. At the end of a batch, build the batch report (SRS §9.5).
8. For a file with no readable hash, write a `failed` history row with no input hash. Invent no hash. Store no empty string in its place.

## Out of scope

- UI (Phase 4)

## Test-first plan

1. Fake-stage orchestration tests: stage order, a cancel during a stage, failure isolation, and resume after restart.
2. A real run on the task 15 tag fixture inside a nested input folder produces a restored FLAC at the mirrored output path. Every fixture tag, the front cover, and the provenance field read back.
3. A run with restore off writes `model=none` in the provenance field.
4. Every input file is byte-identical after the run.

Run the tests. They fail because the orchestrator does not exist.

## Acceptance criteria

- [x] The real run produces a tagged, restored FLAC at the mirrored path.
- [x] The new tests failed first for the expected reason.
- [ ] `pnpm verify` passes.

## Verify

```powershell
cargo test -p melomae-core pipeline
pnpm verify
```
