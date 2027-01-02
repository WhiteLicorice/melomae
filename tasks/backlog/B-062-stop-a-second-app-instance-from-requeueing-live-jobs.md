# B-062 — Stop a second app instance from requeueing live jobs

**Status:** DONE
**Severity:** Future-deferred non-MVP
**Depends on:** 14, 17

## Impact

A user can start the app twice. The second copy calls the recovery step and moves the running job of the first copy to `queued`. Both copies can then restore the same file.

## Evidence

The ponytail audit of 2026-11-11 read the code at `master` `23f0bcf`. It built and ran nothing. The orchestrator read each cited line again on the same day.

- `crates/melomae-core/src/store/mod.rs:358-364`: `recover_interrupted_jobs` moves every `restoring`, `encoding`, and `tagging` job to `queued`. Its comment says that the app calls it once at startup. It has no owner check.
- `src-tauri/src/lib.rs:7-14`: the app has no single-instance guard.
- The failure sequence is inferred. No worker exists yet, so nobody reproduced it.

## Why this does not block MVP

No worker runs in the app until task 17 is done.

## Expected behavior

The app holds a single-instance guard. A second start focuses the first window and exits. As an alternative, a job holds an owner lock and the recovery step moves only a job with no live owner. The guard is the smaller change.

## Promotion condition

Promote this task when task 17 is DONE and before the first release.

## Acceptance criteria

- [x] A second start of the app does not change the state of a running job.
- [x] One app instance still recovers its jobs after a crash.
- [x] A test fails before the change and passes after it.

**Outcome:** Fixed on `lane/next-queue`. The single-instance plugin stands first in the builder. It brings the main window forward, unminimizes it, and focuses it for a second start. The plugin ends the second start before the store opens. Startup also holds an `instance.lock` file lock in the data folder. A second start that reaches startup fails with `DatabaseInUse` before the store opens, so it runs no recovery. A crash frees the lock through the operating system, so the next start takes it and recovers its own jobs. The test `second_startup_on_one_data_folder_fails_and_keeps_the_running_job` fails on the base commit and passes here.

**Fix 1 (review F1 and F2):** Startup now decides the instance lock before the builder registers the plugin. A lock that became free during the 2 second wait starts this process as the first one, so a close followed at once by a new start shows its window. A lock still held after the wait registers the plugin, which brings the running window forward and ends the new process. A lock file that cannot open or lock logs the fault and the start goes on with no lock. Tests cover all four decision results, the became-free case with a second process, a folder at the lock path, and a read-only lock file.
