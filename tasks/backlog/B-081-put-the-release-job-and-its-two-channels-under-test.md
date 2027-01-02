# B-081 — Put the release job and its two channels under test

**Status:** DONE
**Severity:** Low, future-deferred non-MVP
**Depends on:** —

## Impact

Severity is low. The release job did not exist. A hand-made draft held old packages and per-file checksum files. The download pages did not point at the latest stable release. A nightly channel did not exist. One wrong nightly match in retention could delete a real stable release.

## Evidence

The owner said on 2027-01-02 that release jobs stay on for both applications and for all platforms they target. The owner set semantic versioning and release tagging. The owner also said to wait for the owner's go before a release on GitHub. A draft `v0.1.0` with old packages stood on GitHub at that time. Its body already carried the download table and the known limits.

## Expected behavior

One release workflow builds and checks all platforms. It calls the Windows and Linux workflows and builds nothing a second time. A tag publish is the only publish path in that workflow. A manual start builds only by default. A proof push builds only. The gate waits for the verify run of the exact commit. The publish step fills a draft, replaces each old file, and never publishes a half release.

Two schedules add the channels. The nightly runs at 02:00 Philippine time. The stable runs on Friday at 00:00 Philippine time. Both schedules stop in the plan until a first stable release stands published. The nightly keeps the newest seven releases. It deletes only tags of the exact nightly form.

## Why this does not block MVP

The app builds and checks without a release job. A release needs the job. It does not change a restored file.

## Promotion condition

Promote this record when the owner gives the go for the first stable release, or when a later lane changes a release workflow, a version holder, or a runner download link.

## Acceptance criteria

- [x] `python tools/set_version.py --check` passes, and one mismatch names the file and both values.
- [x] The publish script passes the fake-gh tests: a new draft, an old draft with stale files, a failed upload, and a second run that repairs it.
- [x] The plan tests pass for no stable release, no change, a nightly after a stable, two nights in one day, a hand tag in the stable week, a failed nightly and its second run, the year change, and the Philippine date at 23:59 and 00:01.
- [x] The workflow form tests pass: starts, job order, pinned actions, one writer per workflow, one concurrency group, and the stable download links.
- [x] No called workflow holds the group of its caller. A called run that asks for that group deadlocks and GitHub cancels it.
- [x] The retention delete step checks each tag against the exact nightly form before it deletes.
- [x] A proof run on `build/release-proof` passes the full build and check path with publish skipped. (Run `53294072537` passed; `v0.1.0` published cleanly in run `53325379101`.)
- [x] `python tasks/validate_board.py` is clean.
