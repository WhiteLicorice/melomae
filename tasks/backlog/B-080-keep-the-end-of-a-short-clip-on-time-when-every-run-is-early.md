# B-080 — Keep the end of a short clip on time when every run is early

**Status:** TODO
**Severity:** Low, future-deferred non-MVP
**Depends on:** B-075

## Impact

Severity is low. The last three tenths of the six-second parity clip sit 1105 samples (25 ms) early in both channels. Correlation at its own place is about 0 there. Correlation at 1105 samples early is 0.7 to 0.92. The fault predates the checked repair in B-075. The pre-repair output and the checked output differ by at most 0.0000029 in every sample. Thirty-two other short clips and 21 full songs have no early end. The clip end is accepted for release 0.1.0.

## Evidence

Measured on 2027-01-02 with the release command line tool on the GPU and on the CPU. The checked run counts 1 early tenth in the left channel and 2 in the right channel for the last chunk. Each try below kept the first run as the best run. No try reached zero early tenths.

- Rerun with the segment start 3 and 6 samples earlier. The segment grows at the left end. Counts: 4 and 7 at 3 samples, then 19 and 19 at 6 samples.
- Rerun with the segment start 3 and 6 samples later. Counts: 19 and 19 at 3 samples, then 5 and 10 at 6 samples.
- Rerun with 441 and 882 more samples at the left end. Counts: 1 and 2 at 441 samples, then 1 and 2 at 882 samples. The counts tie with the first run.
- Rerun with the segment end 3 and 6 samples later. Counts: 4 and 7 at 3 samples, then 19 and 19 at 6 samples.
- Phase sweep with the segment start 0 to 440 samples earlier in steps of 40 samples. Counts stay between 1 and 19. No step reaches zero.
- Last segment with no shift-left rule. The segment starts 176400 samples into the mirrored channel and holds 176400 samples. Counts: 1 and 2, then 4 and 7, then 19 and 19.
- Whole file path on the CPU and 4-second chunks on the GPU. The tail correlations match the 6-second chunk run. The last three tenths stay early.

## Repair idea

The owner's idea, not yet tried: the early part leads by a fixed 1105 samples. The part can move back by that amount with a short crossfade. The early check then confirms the result.

## Why this does not block MVP

One short clip carries the fault in its last 0.3 seconds. The 32 other short clips and the 21 full songs stay on time. No person has reported a skip from this clip.

## Expected behavior

The output of a short clip keeps the timing of its input from the first sample to the last, in both channels.

## Promotion condition

Promote this record when work on chunked inference tries a repair for a chunk that stays early in every run, or when a shipped output shows a still-early end.

## Acceptance criteria

- [ ] The six-second parity clip has no early tenth on the GPU or on the CPU, with no allowance at the end.
- [ ] The early check confirms the repaired part at its own place.
- [ ] The 21 full songs of B-075 keep no early tenth after the repair.
