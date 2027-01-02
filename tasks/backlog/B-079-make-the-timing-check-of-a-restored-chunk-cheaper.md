# B-079 — Make the timing check of a restored chunk cheaper

**Status:** TODO
**Severity:** Future-deferred non-MVP
**Depends on:** —

## Impact

The repair of B-075 makes a restore of a four-minute song on the GPU about 7 seconds longer, which is 8.0 to 8.8 percent. The goal of that repair was less than 2 percent.

## Evidence

The review of `lane/shift` on 2027-01-02 measured the pair before and after on a GeForce GPU. The lane had reported 0.18 percent, and that number did not reproduce. On the processor, the same check is lost in the noise, because the model takes nearly all of the time.

- The mirror copy reads each sample through a reflection index with a division (`crates/melomae-core/src/inference/mod.rs`).
- The checker runs three lowpass passes and two correlations for each tenth of a second and each run. This is the reading of the review. No profile exists.

## Why this does not block MVP

The restored song is right. Only the time grows.

## Expected behavior

A four-minute song on the GPU takes at most 2 percent longer than without the check, and each output sample stays the same.

## Promotion condition

Promote this record when a release works on restore speed.

## Acceptance criteria

- [ ] A profile names the part that costs the time.
- [ ] The output of the proof files is bit-identical before and after the change.
- [ ] The growth against a build without the check is at most 2 percent, as the median of five alternating pairs.
- [ ] The golden tests leave out 0.5 seconds at each end in place of 1 second.
