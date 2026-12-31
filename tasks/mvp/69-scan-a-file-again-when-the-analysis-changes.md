# 69 — Scan a file again when the analysis changes

**Status:** DONE
**Phase:** 2 — Metadata, triage, and provenance
**Depends on:** 16
**SRS:** §4
**Stack:** §D, §G
**Assigned to:** Agent
**Started:** 2026-12-30 on branch `lane/triage-version` at `b50dca1d5ed07db3e9d93722e45e8f7bfe6bf0d6`, in worktree `.claygo/wK`.
**Outcome:** (Task 70 changed some values below in the same batch. `ANALYSIS_VERSION` is now 2, the database schema is version 5, and the scan decodes at the native rate. The guard now pins the slope signals at 13546.9 Hz and 19787.1 Hz, with a bin width of 5.8594 Hz.) DONE in commits `1f92442` and `c972ae9bbf601110821641029f9fe28ed24bebf0`. Migration 4 (`MIGRATION_4` in `crates/melomae-core/src/store/mod.rs`) adds `analysis_version` with default 0, which matches no analysis version. `ANALYSIS_VERSION` in `crates/melomae-core/src/triage/mod.rs` is 1. Its comment says to raise it for a threshold change, a cutoff code change, or a decoder change that alters the decoded samples. The scan shortcut in `visit_counted` now needs the current version as well as the matching size and time. A newer stored version also reads again. Red first: `.claygo/rep/69-red.txt` shows 16 compile errors for the missing field and constant. Green runs: the triage unit tests pass 49, the store unit tests pass 16, the triage_scan binary passes 21, and store_recovery, store_regressions, and store_e2e pass 2, 5, and 1. Removing the version condition made the different-version test read 0 files. Changing `DROP_DB` from 80 to 60 moved the pinned slope signal from 13312.9 Hz to 9867.6 Hz and failed the guard. `cargo fmt --check` and clippy stay clean. The full gate is left to the orchestrator. The guard test `the_pinned_signals_match_the_analysis_version` pins three generated 48 kHz float WAV signals through `triage_file`. It pins the version number 1, each verdict, and each cutoff within 27 Hz. The guard also pins each verdict threshold one Hz on each side of its calibrated value with `verdict_for`. Each threshold message names the constant. Full band reads `lossless` at 22050 Hz. The 1500 Hz slope reads `suspect-lossless` at 13312.9 Hz. The 2200 Hz slope reads `lossless` at 19622.1 Hz. A failure message says to raise `ANALYSIS_VERSION`. The signals pass through the WAV decoder and the resampler in `decode_file`. A decoder update that affects other codecs and leaves these float samples unchanged cannot trip the guard. Residual limits stay. A plain gain change cannot trip the guard, because the cutoff scales with the spectrum peak. A cutoff code change that moves no pinned cutoff by five bins or more cannot trip it. One bin is 5.3833 Hz wide. A change to the position budget `MAX_POSITIONS` in `cutoff.rs` that only changes which positions a long file measures cannot trip the guard, because each guard signal holds about one second of audio. Such a change can move a long file cutoff by more than five bins with the guard silent. A failed migration from version 1 now keeps version 1, because the whole chain runs in one transaction. Migration tests cover schema versions 1, 2, and 3. Each opens at version 4 with its setting, job, and history rows intact. Versions 2 and 3 keep the triage row with the default 0. Version 1 loses its triage rows to migration 2, as before. A failed migration 4 keeps version 3 and every row. The mid-scan root test keeps an old version row when its root goes away. A second scan with no change reads no file, counted at entry to `triage_file_with` through `visit_counted`. Proposed sentence for SRS §4.6, which this task does not edit: "A rescan also reads a file again when the version of the analysis that produced its stored row differs from the current version, even when its size and modification time did not change." The two newer-schema store tests held a stale version 3 fixture that failed at the base. Each fixture now derives the newer version from the store, the master form the merge kept. The full local gate passed on 2026-12-31 at `e83cb71` with 27 steps and no failure.

## Goal

Read a file again at the next scan when the analysis changed, even when the file did not change.

## Evidence

- Finding F4 in `.claygo/rep/R4-review.md`: the scan takes an unchanged shortcut for any stored row that is not `unreadable` when size and modification time match. I checked the cited lines on the base code on 2026-12-30. The shortcut is at `crates/melomae-core/src/triage/mod.rs:284` at the base. The store schema holds no analysis version column (`crates/melomae-core/src/store/mod.rs:34` at the base). The struct `TriageItem` holds no version field (`crates/melomae-core/src/store/mod.rs:255` at the base).
- A change to a threshold, to the cutoff code, or to the decoder therefore leaves each old verdict in place until the file size or modification time changes. SRS §4.6 says a rescan reads only files whose size or modification time changed. It does not cover a change of the analysis itself.
- Task 21 shows the triage verdict on each job (task 21 scope item 4). Task 21 therefore depends on this task. A stale verdict would show on the job queue with no sign that the analysis changed under it.
- Review `R4-review.md` also probed a stored row with a `restore` verdict and no measured cutoff. That row took the unchanged shortcut. The review states that the current writer cannot produce that shape, because a missing cutoff gives an `unreadable` verdict. I mark that claim as reported by the review and not re-probed here.

## Scope

1. Add one version number for the analysis. Bump it when a threshold changes, when the cutoff code changes, or when the decoder changes.
2. Store the version number with each triage row.
3. Treat a row with a different version number as changed at the next scan. Read the file again and store the new row with the current version number.
4. Keep the size and modification time shortcut for a row with the current version number.

## Open point

Decided in this task. Migration 4 adds the column with default 0. No current analysis version is 0, so each old row reads again once at the next scan. No row is deleted, so no verdict disappears before its replacement exists. The delete-rows option loses each verdict until the next scan reads the file again. This task rejects that option.

## Out of scope

- A retry rule for `unreadable` rows. Task 55 holds that work.
- A check that a stored row holds the measurement fields its verdict needs. The current writer cannot produce the probed shape, as the evidence above states. A version read covers rows from older builds.

## Test-first plan

1. Store a row with an old version number for a valid file. Scan the file. The scan reads the file and stores the current version number. It fails before the change, because no version exists.
2. Store a row with the current version number, the current size, and the current modification time. Scan the file. The scan does not read the file.

## Acceptance criteria

- [x] Each triage row stores the version number of the analysis that produced it.
- [x] A scan reads a file again when the stored version number differs from the current one, even when size and modification time match.
- [x] A scan still skips a file whose row has the current version number and matching size and modification time.
- [x] The migration path for an existing database is decided, recorded, and tested.
- [x] `pnpm verify` passes.

## Verify

```powershell
cargo test -p melomae-core triage
pnpm verify
```

## Most likely wrong

One version number for the whole analysis. A decoder change that cannot affect the cutoff would still force a full rescan of every file. The cost is one rescan per release that touches the decoder, measured against the cost of stale verdicts with no signal.
