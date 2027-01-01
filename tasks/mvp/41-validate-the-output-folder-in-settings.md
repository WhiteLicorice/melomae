# 41 — Validate the output folder in Settings

**Status:** DONE
**Phase:** 4 — Desktop UI
**Depends on:** 19
**SRS:** §3, §8
**Stack:** §A
**Assigned to:** Agent
**Started:** 2026-12-31
**Outcome:** Rust part complete on Windows. Commits `198b40c` (typed check), `fcde1b3` (save check, launch status read, batch start check), `73807a6` (bindings). The check gives a typed answer (`missing`, `not_a_folder`, `no_write_access`, `drive_missing`, `disk_full`, `cleanup_failed`) with one message per reason that names the folder. It writes one probe file with create-new and removes it, also after a write error. It never creates the chosen folder. A missing folder fails with `missing`, also below an existing folder. `validateOutputFolder` returns the typed answer and throws only for a bad path text. `setSettings` checks a non-empty folder first. On failure it writes nothing and the last good value stays. The new `getOutputFolderStatus` command rechecks the stored folder with no new save, for the Restore screen and Settings at launch. The batch start runs the same check before the first job and creates no job on failure. Commit `15ad016` extends the same check to resume and retry. Each distinct output root of the waiting jobs is checked once before the first job. A failure starts nothing and changes no job state. A Melomae-made mirror subfolder that went away is made again by the encode and is not an error. Commit `714ac73` puts the folder text of a refused save, start, resume, and retry in the error `message` field. The `detail` field stays empty for these refusals. The first-run setup stores its folder only through the checked save. Windows tests cover a folder without write permission (`icacls`, rights restored in the test), a path over 260 characters, a missing drive letter, a Unicode name, a drive root, a read-only attribute folder, and concurrent checks. Commit `6dd6104` gives resume and retry refusals their own endings. They end with an action on the kept folder and `then try again`, because a waiting job picks no folder. Save and start keep the pick advice. Page part complete on branch `lane/output-folder-page` (report: `rep/OP-report.md`). Settings shows per-field `Saving`, `Saved`, and `Failed` states with `Try again` retry on all five fields, and shows the bridge folder-naming message below `Default output folder` while keeping the last good folder. FirstRun and Restore reject `ok: false` `OutputFolderView` responses before saving. `AppStateProvider` runs `getOutputFolderStatus` once at launch, on window focus, and when opening Restore or Settings, with one check in flight at a time, a 1000 ms delayed `Checking` chip, and a sequence guard that drops late answers. Restore routes a refused `startBatch` folder error into the same banner with one `Choose folder` button, defers to shared `outputFolderError` when wired so a passing recheck clears the banner, and keeps `Restore` disabled with `Output folder invalid`. Commit `1901754` removed sentence-prefix matching, checks folder error codes only, and hides `Details` when `detail` is empty or duplicates `message`. Component tests failed first in `rep/41-page-red.txt`. Built-app E2E (`tests/e2e/output-folder.mjs`) verified a deleted folder across two starts, a file in place of a folder, an `icacls`-denied folder (rights restored), and zero leftover probe files, with 18 screenshots viewed across light/dark and 1100x720, 800x600, and 200% zoom. Vitest (`55/55` suites, `336/336` tests), `typecheck`, `lint`, `build`, and `axe` (`16/16` in `a11y-scan.test.tsx`) passed. `pnpm verify` remains open. Records addendum: `rep/OP-report.md` records Vitest at 55 of 55 suites and 338 of 338 tests. The built app E2E stands in `tests/e2e/output-folder.mjs`. It verified a deleted folder and a file in place of a folder and a denied folder with 0 leftover probe files. The axe scan stands at 16 of 16 tests in `src/screens/a11y-scan.test.tsx`. Gate passed 2027-01-01 at `1aaee67`, with the GPU and parity tests on the RTX 3060. GitHub run 53115608398 passed on Windows and Linux at `397e875`.

## Goal

Tell the user that the output folder is unusable when they choose it, and not when the first batch fails.

## Evidence

- Task 19 scope item 4 lists the default output folder as a setting. Its tests cover a successful save only.
- SRS §3.3 requires a default output folder (`docs/melomae-srs.md:30`).
- No record checks that the folder exists or accepts a write.
- The impeccable audit of 2026-11-11 at `master` `0220b19` named this gap.

## Scope

1. Check the folder when the user picks it and when the settings save. Write a temporary file in the folder and delete it.
2. On failure, show an inline error and keep the last good value.
3. Show the save state of each field: saving, saved, or failed with a retry.
4. Check the folder again at launch. A missing folder shows the error on the Restore screen and in Settings.
5. Use the same check in the first-run flow of task 25.

## Out of scope

- A free-space check

## Test-first plan

1. A core or bridge test gives a read-only folder and expects a typed error.
2. A component test shows the inline error and the unchanged stored value.
3. A component test covers the saved state and the failed state.

Run the tests. They fail because the check does not exist.

## Acceptance criteria

- [x] A read-only folder shows an inline error and is not saved.
- [x] A folder that was deleted after the save shows an error at the next launch.
- [x] The check leaves no file in the folder.
- [x] The new tests failed first for the expected reason.
- [x] `pnpm verify` passes.

## Verify

```powershell
pnpm test
pnpm verify
```
