# B-063 — Reject chunk settings that the crossfade cannot hold

**Status:** TODO
**Severity:** Future-deferred non-MVP
**Depends on:** 04

## Impact

Two chunk settings fail in a bad way. An overlap that is not smaller than the chunk makes `chunk_offsets` panic. An overlap of one sample makes the restore fail with `UncoveredOutput`.

Task 67 replaced the code on 2026-12-31. Before that, the first case looped until memory ran out. `docs/chunked-inference.md` states the panic and the one-sample case as the present behavior.

## Evidence

The ponytail audit of 2026-11-11 read the code at `master` `23f0bcf`. It built and ran nothing. The orchestrator read each cited line again on the same day.

The names below are those of the code after task 67.

- `chunk_offsets` in `crates/melomae-core/src/inference/mod.rs` is public. It panics when the total is longer than the chunk and the overlap is not smaller than the chunk. The test `chunk_offsets_zero_step_panics` pins this.
- `blend_weights` gives the single weight zero for a fade of one sample. The fade-in and the fade-out of a one-sample overlap are then both zero, so the weights sum to zero.
- A zero weight sum returns `UncoveredOutput`.
- The restore path validates the settings first in `chunk_sizes`. An overlap longer than half the chunk gives a typed settings error there, so a restore never reaches the panic.

## Why this does not block MVP

The default settings and the automatic chunk size of task 05 give an overlap of 44,100 samples. No user path sets either bad value.

## Expected behavior

`chunk_offsets` returns an error when the overlap is not smaller than the chunk. `chunk_sizes` rejects an overlap of one sample with a typed settings error. An overlap of zero stays legal. `docs/chunked-inference.md` changes with the code.

## Promotion condition

Promote this task when a setting or an API lets a caller choose the overlap.

## Acceptance criteria

- [ ] `chunk_offsets(10_000, 1_000, 1_000)` returns an error and does not panic.
- [ ] A restore with a one-sample overlap returns a typed settings error.
- [ ] The existing chunk tests pass. Only the test of the panic changes.
- [ ] A test fails before the change and passes after it.
