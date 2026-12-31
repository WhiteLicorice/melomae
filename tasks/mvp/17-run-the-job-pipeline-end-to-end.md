# 17 — Run the job pipeline end to end

**Status:** DONE
**Phase:** 3 — Jobs and pipeline
**Depends on:** 07, 14, 15, 16, 31, 68
**SRS:** §6, §7, §8, §9
**Stack:** §B, §G
**Assigned to:** Agent
**Started:** 2026-12-31. Base `b50dca1d5ed07db3e9d93722e45e8f7bfe6bf0d6` on `lane/pipeline`, a clean tree.
**Outcome:** DONE in the lane. `crates/melomae-core/src/pipeline.rs` runs decode with hash, restore through `RestoreBackend` and `restore_on_device` unless restore is off, one encode call with tags and a stamped provenance value, and one ending transaction per job. The red run (`17-red.txt` in the lane reports) failed with 9 compile errors because the pipeline module, `hash_file`, `finish_job`, and `set_job_output_path` did not exist. Green runs: 26 light pipeline tests with a fake restore backend on real small files, 2 ETA unit tests, 17 encode format tests, 17 store library tests, and 21 CLI unit tests. The heavy run restored the real tag fixture MP3 from a nested folder with the real model on the GPU in 2.49 s with no fallback. The mirrored FLAC read back every fixture field, the front cover, and a parsing provenance value with `model=apollo`. The input stayed byte identical. Clippy and format are clean. The `pnpm verify` box stays open for the orchestrator gate. Fix round 1 after the orchestrator review: a resumed or retried job takes its format from its recorded path extension, batch planning resolves each input once and inserts the batch in one transaction (10 000 items plan and insert in 8.36 s in a debug build, against 14.0 s to 15.6 s for a 250 item pre-cancelled batch before the change), the inside check compares path components so a drive root input works, the mirror keeps input case, the ETA covers every channel, encode endings keep device and fallback facts, and `cancel_all` recovers from a poisoned lock. A 441 character path restores on this machine, so the Windows limit rejects nothing here. Only the last provenance value counts at recovery, now covered by a test with two values. Fix round 3 after review R26: a cancel lands inside decode, the hash read, and the FLAC encode (golden hashes prove the FLAC bytes stay identical). Migration 5 records verdict, settings, provenance, and temp path on the job row. Recovery repairs only on a byte-equal recorded provenance and removes only the recorded temp file. A refused store write stops the batch with a `store_failure` report field and no claimed outcome. The publish is a no-replace rename (MoveFileExW on Windows, renameat2 on Linux). `finish_job` refuses a history row that contradicts the final state. A cancel after a fallback names its device. Gates: 243 library tests, 45 pipeline tests, 19 encode format tests, the store targets, 21 CLI unit and 14 CLI argument tests, and the heavy pipeline and CLI tests on the GPU. Q8 measurement, run 1: in one GPU batch of three one-minute files the first file takes a 6 s chunk in 22.0 s. The cached session then holds about 4.42 GB, so files two and three take the 4 s minimum chunk in 25.1 s and 25.4 s. Batch time 72.6 s. Fix round 4: the caching opener reads free video memory once, right before a GPU session opens. That figure stays with the session. Every file of the session chooses with it. An eviction or a new session reads again. Host memory is still read for each file. The chooser and its 7/8 rule did not change. Q8 measurement, run 2 with the rule: all three files take the 6 s chunk with the snapshot figure 5379194880 bytes, in 24.0 s, 23.8 s, and 23.1 s. Batch time 70.9 s. Residual limit: another program that takes video memory during a batch leaves the snapshot too high. The chosen chunk can then run out of memory on the GPU, and the CPU retry covers the file. Fix round 4 also puts the Windows publish in verbatim path form, so a finished restore no longer fails at its last step over the classic path limit. Fix round 5 (head `572f49cf8d7f713aba56f655278fe757fee8afe3`): the job row records the decode hash before the encode and recovery writes that hash with no second input read. A database in a lane folder that already has version 5 without the new column opens without error. Every job read on it then fails with a SQLite missing-column error, so recovery and resume cannot run on it at all. Nothing reads back with an empty hash. Such a database exists only in lane folders and never shipped. Delete the lane-folder database. Recovery now sweeps a repaired temporary right after each repair and stale temporaries of finished and queued rows at the start, so a later refusal in the same recovery strands nothing. Every terminal ending clears `temp_path` in its finish transaction after a form-checked sweep. A temporary that cannot be removed keeps its path recorded, so the next start still knows and reports that one file. No later start stats a finished row again. Rows that finished before this fix keep the column in lane-folder databases only and clear at the first start that sweeps them. The settle now commits inside the finish transaction, so no second write splits the ending from the record. The FLAC golden test compares against the plain writer on the same machine, the decoded samples, and the header MD5 on every system. Its recorded hashes run on Windows only, because the encoder window uses the system cos. A full disk inside a FLAC frame returns the write error instead of panicking, and an encoder thread panic becomes a job error with its payload text. Recovery removes a repaired job temporary only after a form check, repairs at most one job per resolved output, and stops at the first refused repair. FLAC writes as a stream frame by frame with a seek-patched header. The peak for one hour of stereo noise fell from 6310424576 bytes to a measured 1286201344 bytes. The time grew from 36.973 s to 123.5 s and breaks the 25 percent bound. Runs of 32 consecutive frames per scoped thread then measured 15.1 s at one hour in an alternating slot against the old writer at ten minutes (new 3.444 s and 2.918 s, old 1.630 s and 2.357 s). Persistent workers measured closer at ten minutes and were reverted on the orchestrator ruling, because a restore takes minutes and the rest of the bound is not worth more code. The kept writer peaks at 1317294080 bytes for one hour, inside 64 MB over the audio buffer. Opus and the input scan cancel inside their whole-buffer work. A cancelled decode skips the hash finish. The plan refuses input and output paths with no exact Unicode text. A verbatim target normalizes once at the encode entry. Linux error 39 maps to the exists outcome, inferred. The timing tests decide by work counts. The report section in `rep\J-report.md` carries the per-point evidence, the memory by stage, and the insufficient-memory outcome. The full local gate passed on 2026-12-31 at `e83cb71` with 27 steps and no failure.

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
- [x] `pnpm verify` passes.

## Verify

```powershell
cargo test -p melomae-core pipeline
pnpm verify
```
