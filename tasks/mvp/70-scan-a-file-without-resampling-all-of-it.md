# 70 — Scan a file without resampling all of it

**Status:** DONE
**Phase:** 2 — Metadata, triage, and provenance
**Depends on:** 69
**SRS:** §4
**Stack:** §D, §G
**Assigned to:** Agent
**Started:** 2026-12-31 on branch `lane/native-scan` at `93935b7b78a7a9e2370599f3815e48dd82979cea`, in worktree `.claygo/wX`.
**Outcome:** DONE. The scan decodes at the native rate and resamples nothing. `triage_file_with` calls the new `decode_file_native_with_cancel`. The cutoff code caps the measured band at 22050 Hz. The reference peak is the largest smoothed bin at or below the band top, and at or below Nyquist for a lower rate. Bins above the band take no part in the peak, the threshold, or the search. The frame length follows the rate. It is the power of two nearest to 8192 samples scaled by rate/44100. The frame floor follows the rate too. It is 1024 frames at 44.1 kHz, scaled by rate. `ANALYSIS_VERSION` is 2. A version 1 row reads again at the next scan. The stored sample rate is the higher one of the decoded rate and the container rate. An unreadable row stores the container rate. The restore path keeps `decode_file_with_cancel`. The diff holds no change to the restore decode or resample bodies. SRS section 4 and the stack document hold no sentence that this change makes wrong. The resample sentences still describe the restore path. This task edits no SRS or stack sentence. The full local gate passed on 2026-12-31 at `e83cb71` with 27 steps and no failure.

Red first: `.claygo/rep/70-red.txt` shows the new tests failing for the named reasons. The scan resampled (counter 1 against 0). The version stayed 1. A short 8 kHz signal measured 0 Hz. Full-band 48 kHz noise measured 24000 Hz. A 35 kHz tone at 96 kHz measured 35203 Hz. Green runs: the triage and resample unit tests pass 66. Decode e2e passes 4. The calibration test passes 2. The scan integration tests pass 21. `cargo fmt --check` and clippy stay clean. The full gate stays with the orchestrator.

Calibration, old against new. Old means the resampled decode plus the measurement. New means `triage_file`. At 44.1 kHz each cutoff stays bit-identical to the task 16 re-run table. At 48 kHz each verdict holds. The moves are source WAV 21539 to 22049 Hz (+510), MP3 64 11536 to 11549 (+12), MP3 128 16204 to 16213 (+9), MP3 192 18750 to 18750 (0), MP3 320 20274 to 20279 (+6), AAC 128 20257 to 20262 (+4), AAC 256 21539 to 21756 (+217), FLAC from MP3 128 16204 to 16213 (+9), and FLAC lossless 21539 to 22049 (+510). At 96 kHz each verdict holds. MP3 holds no 96 kHz rate. The moves are source WAV 21555 to 22049 (+494), AAC 128 20871 to 20994 (+123), AAC 256 21522 to 22049 (+526), FLAC from MP3 128 16204 to 16213 (+9), and FLAC lossless 21555 to 22049 (+494). The full-band moves come from the resampler rolloff near 22050 Hz. The old path lost about 500 Hz there. The window choice: a fixed 8192-sample window also kept each verdict at 96 kHz. The scaled window stays. The same FLAC content measures 16213 Hz at both 48 kHz and 96 kHz under scaling. It measures 16195 Hz at 96 kHz under a fixed window. Scaling also holds the bin width near 5.4 to 5.9 Hz at each rate.

Real Opus: the shipped encode API fixes Opus at 256 kb/s VBR. The probe encodes the 48 kHz source with the pinned ffmpeg libopus at 64, 128, and 256 kb/s. Old against new: 20069 to 20068 Hz, 20031 to 20027 Hz, and 20026 to 20027 Hz. Each verdict stays low-benefit on both paths.

Speed, release build in a heavy slot, three alternating runs each. One-hour stereo WAV at 48 kHz: old 81.0, 69.0, and 76.3 s (mean 75.4 s). New 1.8, 1.6, and 1.9 s (mean 1.8 s). One-hour Opus: old 65.1, 66.1, and 111.0 s (mean 80.8 s). New 5.9, 8.0, and 7.7 s (mean 7.2 s). The Opus native decode alone took 8.6 s in its single timed run. It stays under the 10 s ticket limit. The 1000-song figures are computed, not measured. Linear scaling from the one-hour means gives old 5028 s (83.8 min) and new 118 s (2.0 min) for WAV, and old 5384 s (89.7 min) and new 481 s (8.0 min) for Opus. The generated one-hour files stood in `bench70/` during the runs. The executor deleted them after. The probe and bench sources stood in the tree during the runs. The executor deleted them before the commit. The logs stand in `.claygo/rep/` as 70-red.txt, 70-probe-scaled.txt, 70-probe-fixed.txt, 70-probe-final.txt, and 70-bench.txt.

Adjacent defect found and fixed in the same files. The stored sample rate came from the probe first. A 96 kHz AAC track probes at 48 kHz. The row stored 48 kHz for 96 kHz audio. The row now stores the higher one of the two rates. The final probe run stores 96000 Hz for each 96 kHz fixture.

Follow-up on invalid Unicode names (R33 F1). The scan stores no changed path. A file or folder whose name is not valid Unicode gets no row. The scan records a skip for the path with the reason "The name of this file is not valid Unicode. Rename it and scan again." The skip shows the lossy name for display only. The scan goes on with the other files. An old row that an earlier scan stored under the lossy spelling goes away by the proof rule, like a deleted file. It stands only when a real file has that name. The same guard covers the library entry `triage_file` and a rename between the collect pass and the visit. SRS section 4 gains item 8 for this rule. The audit of lossy conversions, with a verdict for each hit, and the red and green runs stand in `.claygo/rep/X-report.md` (addendum) and `.claygo/rep/70-unicode-red.txt`.

Fix round 2 on R35 findings F1 to F5. F1 smooths in-band bins only, so nothing above the band enters the peak or the threshold. F2 takes DC bins 0 and 1 out before smoothing and out of the peak fold. F3 stores the higher of the decoded rate and the container rate. The duration and the measurement keep the decoded rate. F4 caps the window at 65536 samples and the frame floor at 16384 frames. Rates to 384 kHz keep the scaled values. The marker change returns invalid-name keys from the collect pass. No reason text carries behavior now. The probe after the fixes (`.claygo/rep/70-probe-fix2.txt`) matches each round 1 cutoff to the printed decimal. No verdict flips. F5 ruling: no code change. A content end 20 Hz below the 19500 Hz low-benefit line sits inside the resolution of the method. The bin width is 5.4 to 5.9 Hz. The Hann window edge and the smoothing reach about four bins more. Both paths measure such a file about 20 Hz too high, and they differ by 1.7 Hz. The verdict at that exact edge reads as resolution noise. The app already calls each verdict an estimate (SRS section 4 item 4). Residual edge note for F1: at the production 80 dB drop, leakage from a tone just above 22050 Hz can still form a run at the band top inside in-band raw bins. The 20 dB F1 test proves the peak isolation. The fixture set holds no such tone. F7 folds Windows case per wide character and keeps invalid units. Case variants of one invalid name compare equal. A different invalid unit stays distinct. The output preflight holds two more protections when a name comparison fails. Same-file identity catches an existing output. The existing-output check rejects a case variant of the input because the input exists. F6 re-measure: the one-hour Opus new scan reads 7.4, 7.3, and 7.0 s in a heavy slot behind two other heavy jobs. Each run stays under the 10 s limit.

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

- [x] The one-hour file at 48 kHz scans in less than 10 s on the machine of the first measurement.
- [x] The calibration fixtures keep their verdicts.
- [x] The record states each file whose cutoff moved, and by how much.
- [x] A test fails before the change and passes after it.
- [x] A stored row with analysis version 1 is read again at the next scan.
- [x] The restore path still gives Apollo 44.1 kHz, bit for bit as before.
- [x] A file or folder whose name is not valid Unicode gets no row, and an old lossy row goes away by proof.
