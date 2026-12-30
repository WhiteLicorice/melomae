# 70 — Scan a file without resampling all of it

**Status:** TODO
**Phase:** 2 — Metadata, triage, and provenance
**Depends on:** 69
**SRS:** §4
**Stack:** §D, §G
**Assigned to:** Agent
**Started:** 2026-12-31 on branch `lane/native-scan` at `93935b7b78a7a9e2370599f3815e48dd82979cea`, in worktree `.claygo/wX`.
**Outcome:**

## Impact

A folder scan is slow for files that are not at 44.1 kHz. A one-hour file at 48 kHz takes about one minute. At the same rate a library of 1000 songs of four minutes at 48 kHz takes about 70 minutes for its first scan. That second figure is computed and not measured. A file at 44.1 kHz does not pay this cost.

## Evidence

The executor of task 69 measured one stereo 16-bit WAV file of 3600 seconds at 48 kHz on 2026-12-31, with a release build:

- Native decode: 1.2 s.
- Resample to 44.1 kHz: 62.1 s.
- Cutoff measurement: 5 ms.
- `triage_file` in total: 70.9 s in the first run and 54.5 s in the second run.

`triage_file` in `crates/melomae-core/src/triage/mod.rs` calls `decode_file`, which resamples the whole file. `averaged_spectrum` in `crates/melomae-core/src/triage/cutoff.rs` then reads a capped number of short windows.

## Promotion

Promoted from backlog B-072 on 2026-12-31. The owner said: "We do need to handle 48 kHz then." The owner's library holds `.opus` files (`tasks/mvp/03-decode-every-input-format-to-float-audio.md` records this), and Opus always decodes at 48 kHz. The backlog promotion condition was a slow scan of a real library. A scan of every 48 kHz file pays the resample cost on each file, so this task moves into the MVP.

## Expected behavior

The scan decodes at the native rate and does not resample. It measures the cutoff at the native rate, limited to the band that a 44.1 kHz file can hold, at most 22050 Hz. The reference peak comes from the bins inside that band only. A change of a stored verdict or cutoff needs a higher `ANALYSIS_VERSION`, so task 69 reads each old row again.

## Acceptance criteria

- [ ] The one-hour file at 48 kHz scans in less than 10 s on the machine of the first measurement.
- [ ] The calibration fixtures keep their verdicts.
- [ ] The record states each file whose cutoff moved, and by how much.
- [ ] A test fails before the change and passes after it.
- [ ] A stored row with analysis version 1 is read again at the next scan.
- [ ] The restore path still gives Apollo 44.1 kHz, bit for bit as before.
