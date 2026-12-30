# B-023 — Reject unrepresentable chunk settings

**Status:** TODO
**Severity:** Future-deferred non-MVP
**Depends on:** 04

## Impact

`chunk_sizes` in `crates/melomae-core/src/inference/mod.rs` converts seconds to samples with a saturating float cast. An extreme chunk or pad, such as 1e300 seconds, becomes `usize::MAX` samples and gives no error. The first task 04 review found this (N3).

Task 67 replaced the code on 2026-12-31. The check of the overlap no longer multiplies, so an extreme overlap gives a typed settings error and no panic. The planner of the chunks uses saturating arithmetic for the padded length. The silent saturation of the chunk and the pad stays.

## Why this does not block MVP

No ordinary setting reaches the overflow. Task 05 sizes chunks automatically from free memory.

## Expected behavior

Chunk, overlap, and pad settings whose sample counts cannot be represented return a typed error. The padded sizes use checked arithmetic.

## Promotion condition

Promote this task when the app exposes chunk settings to the user, or with the next change to `chunk_sizes`.

## Acceptance criteria

- [ ] A test with an extreme chunk and an extreme pad returns a typed error, and fails before the change.
- [ ] Every duration-derived addition and multiplication in the chunking code is checked.
