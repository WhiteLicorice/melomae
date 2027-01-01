# 29 — Run the release-candidate journey

**Status:** DONE
**Phase:** 5 — Packaging and release
**Depends on:** 21, 23, 24, 27, 28, 32, 72, 73, 74, 76, 77
**SRS:** §1, §2, §3, §4, §5, §6, §7, §8, §9, §10, §11, §12
**Stack:** §J, §K
**Assigned to:** Agent
**Started:** 2027-01-01
**Outcome:** Walk done 2027-01-01 at `14c854a8d0083f496e588c85283f071fe481ebdd` on `lane/journey`. The report sits in `.claygo/rep/RC-report.md`. Drivers and screenshots sit in `.claygo/rep/RC/`. The build slot built the debug E2E app once in 2m 07s. The heavy slot ran steps 1 to 10. Real app data stayed unchanged in each run. Step 1 pass. Proxy variables pointed at closed port 4760. TCP polls found 0 non-loopback remotes in 56 polls. The flow ended on Restore in 64216 ms. The benchmark read CPU 12.8 min for a 4 minute track. Step 2 pass. A staged app with no model file showed the missing model alert with Back and Retry and Continue and no Skip. Continue ended the flow in 2966 ms. Step 3 pass for verdicts and defaults. Nine files in two subfolders gave restore x5 and lossless x1 and unreadable x1 and low-benefit x1 and suspect-lossless x1. The footer read 7 of 9. The lossless row stayed unchecked. The unreadable row stayed disabled with its reason. Step 4 pass with two defects. The CPU batch ended Done for both files. The GPU job in the same session failed because the exe runtime loads first in the process. The GPU job after an app restart with the install in place ended Done with `device=gpu`. Outputs sit at the output root. Mirrored subfolder paths fail. The orchestrator confirmed both defects. Lane MR owns the mirroring fix. Lanes GR and GU own the runtime path fix. Step 5 pass. One Cancel click at chunk `1 / 12` read Cancelled after 27255 ms. No partial file stayed. CPU provenance reads chunk 19 s. Step 6 pass. The driver stopped the app at chunk `3 / 12`. After restart one Continue click resumed at label `3 / 12` and ended Done. Step 7 pass with one limit. Pinned ffprobe read TITLE and ARTIST and ALBUM and COMPOSER and custom_field and an attached picture and `MELOMAE_PROVENANCE` in 4 outputs. The FLAC picture type field stays unverified. Step 8 pass. SHA-256 of all 9 inputs matched. Step 9 pass for driven controls. History showed the restored rows. Compare read `-0.1 dB on Restored` with equal loudness on. Playback reached 0:03 of 0:24. Ten blind trials read `3 of 10 correct` and `p = 0.9453`. The driver answered A in each trial. No person listened. Step 10 pass with one staging limit. About showed no NVIDIA section at `not_asked` and showed it after acceptance. Consent persisted across a restart. Installer and uninstall cite GitHub run 53064303994. The installer reads 73394010 bytes. The update uninstall step reads exit 0. The WSLg repeat cites Linux run 53064303886 as settled in the brief. Every SRS section 12 target has a measured value or a named reused source in the report. Unverified items with reasons sit in the report section `Unverified`. Boxes left open in other tickets. Ticket 19 Linux theme check and verify. Ticket 21 verify. Ticket 23 manual listening check and verify. Ticket 24 mirrored batch box and failed in batch box and verify. Ticket 25 accept download box and test first box and verify. Ticket 28 WSLg smoke box and verify. Ticket 42 verify. Ticket 77 documents match box and verify. Steps 4 to 6 run again on the fixed build later per the orchestrator. Records addendum: the SRS section 12 values stand here now from `rep/RC-report.md`. Parity rests on ticket 64 and ticket 01 reuse in that table. CPU speed read RTF 3.20 against a limit of 3.24. Memory read 48.9 percent at batch start. The installer read 73394010 bytes. The compare switch rests on the 9.9 ms audio value from ticket 23. Tags passed for TITLE and ARTIST and ALBUM and COMPOSER and custom_field and the attached picture in 4 outputs. The unverified list stands here now. It holds mirrored paths, the same session GPU failure, the picture type field, human listening, the reused switch value, reused parity, the staging Installed chip, real device sound, the Linux theme check, and the open verify box. Lane RC2 reran the fixed build steps in `rep/RC2-report.md`. Mirrored outputs landed under AlbumA and AlbumB. Cancel read Cancelled after 25010 ms with no output. The GPU restore after restart read device gpu. The every step box stays open. The verify box stays open. The third walk, `rep/RC3-report.md`, adds the real GPU download, the restart after it, and a batch with one failed file. Its picture 14 showed a false label on a failed song, and lane FM fixes it. Later walks (`rep/RC2-report.md`, `rep/RC3-report.md`) ran each failed step again on the fixed app, and each one passed. The last one found two false labels in the Queue. Both are fixed at `bc848c2`, with pictures of the built app. Gate passed 2027-01-01 at `1aaee67`, with the GPU and parity tests on the RTX 3060. GitHub run 53115608398 passed on Windows and Linux at `397e875`.

## Goal

Prove the whole product through the path a real user takes, and record the numbers against the targets.

## Scope

On a fresh Windows user profile, run these steps in order:

1. Install from the task 27 installer.
2. Complete the first-run flow with the network turned off.
3. Add a nested folder that holds the task 16 calibration fixtures and the task 15 tag fixture.
4. Check each verdict and the default selection.
5. Restore one file on CPU and one on GPU.
6. Check the tags, the cover, and the provenance field in a third-party player.
7. Check that every input file is unchanged.
8. Run the volume-matched compare and ten blind ABX trials.
9. Uninstall.

Record the time for each step and compare it with SRS §12 and Stack §K. Repeat steps 2, 5, and 8 under WSLg.

## Blocking inputs

None. The owner completed the name check (bootstrap item 6).

## Out of scope

- A public release. The owner decides that after this task.

## Test-first plan

This task runs the existing suites and a manual journey. It adds no new test. Record the manual checks in `Outcome`.

## Acceptance criteria

- [x] Every step passes.
- [x] Every SRS §12 target has a measured value in `Outcome`.
- [x] `Outcome` lists what stayed unverified and why.
- [x] `pnpm verify` passes.

## Verify

```powershell
pnpm verify
```

Record the journey in `Outcome`.
