# 69 — Scan a file again when the analysis changes

**Status:** TODO
**Phase:** 2 — Metadata, triage, and provenance
**Depends on:** 16
**SRS:** §4
**Stack:** §D, §G
**Assigned to:** Agent
**Started:** —
**Outcome:** —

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

How does an existing database get the new column. Two options stand:

- Add the column with a default that no current analysis version matches. Each old row then reads again once, at the next scan. No row is lost.
- Delete the triage rows, as migration 2 did for the modification time unit change. Each file then reads again at the next scan, and no column default is needed. The verdict history in the cache is lost, and the cache is derived data.
- Migration 3 now holds the `history` change from task 68. The next migration number is 4.

The implementation task decides between these options and records the decision here.

## Out of scope

- A retry rule for `unreadable` rows. Task 55 holds that work.
- A check that a stored row holds the measurement fields its verdict needs. The current writer cannot produce the probed shape, as the evidence above states. A version read covers rows from older builds.

## Test-first plan

1. Store a row with an old version number for a valid file. Scan the file. The scan reads the file and stores the current version number. It fails before the change, because no version exists.
2. Store a row with the current version number, the current size, and the current modification time. Scan the file. The scan does not read the file.

## Acceptance criteria

- [ ] Each triage row stores the version number of the analysis that produced it.
- [ ] A scan reads a file again when the stored version number differs from the current one, even when size and modification time match.
- [ ] A scan still skips a file whose row has the current version number and matching size and modification time.
- [ ] The migration path for an existing database is decided, recorded, and tested.
- [ ] `pnpm verify` passes.

## Verify

```powershell
cargo test -p melomae-core triage
pnpm verify
```

## Most likely wrong

One version number for the whole analysis. A decoder change that cannot affect the cutoff would still force a full rescan of every file. The cost is one rescan per release that touches the decoder, measured against the cost of stale verdicts with no signal.
