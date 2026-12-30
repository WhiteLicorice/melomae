# B-072 — Scan a file without resampling all of it

**Status:** TODO
**Severity:** Future-deferred non-MVP
**Depends on:** 69

## Impact

A folder scan is slow for files that are not at 44.1 kHz. A one-hour file at 48 kHz takes about one minute. At the same rate a library of 1000 songs of four minutes at 48 kHz takes about 70 minutes for its first scan. That second figure is computed and not measured. A file at 44.1 kHz does not pay this cost.

## Evidence

The executor of task 69 measured one stereo 16-bit WAV file of 3600 seconds at 48 kHz on 2026-12-31, with a release build:

- Native decode: 1.2 s.
- Resample to 44.1 kHz: 62.1 s.
- Cutoff measurement: 5 ms.
- `triage_file` in total: 70.9 s in the first run and 54.5 s in the second run.

`triage_file` in `crates/melomae-core/src/triage/mod.rs` calls `decode_file`, which resamples the whole file. `averaged_spectrum` in `crates/melomae-core/src/triage/cutoff.rs` then reads a capped number of short windows.

## Why this does not block MVP

The scan gives the right verdict. It shows its progress, it can be cancelled, and it reads an unchanged file only once.

## Expected behavior

The scan resamples only the audio around the windows that it measures, or it measures the cutoff at the native rate. Both need a check of the calibration in `crates/melomae-core/tests/triage_calibration.rs`. A change of a stored verdict or cutoff also needs a higher `ANALYSIS_VERSION`.

## Promotion condition

Promote this task when a user reports a slow scan, or when a scan of a real library takes more than ten minutes for each 1000 songs.

## Acceptance criteria

- [ ] The one-hour file at 48 kHz scans in less than 10 s on the machine of the first measurement.
- [ ] The calibration fixtures keep their verdicts.
- [ ] The record states each file whose cutoff moved, and by how much.
- [ ] A test fails before the change and passes after it.
