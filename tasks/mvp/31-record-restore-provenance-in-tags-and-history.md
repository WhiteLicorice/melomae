# 31 — Record restore provenance in tags and history

**Status:** DONE
**Phase:** 2 — Metadata, triage, and provenance
**Depends on:** 14, 15
**SRS:** §8
**Stack:** §F, §G
**Assigned to:** Agent
**Started:** 2026-12-20. Base `3827c67` on `master`, a clean tree. Gate at the base: `pnpm verify` exit 101 on 2026-12-20, because the GPU parity test failed with TF32 on. Task 64 holds the counts and the fix. The branch was rebased onto task 64 on 2026-12-22.
**Outcome:** DONE for the value, the tag stamp, and the input hash. Task 17 will call them from the job pipeline. Until then, the app and the CLI do not write the field. `crates/melomae-core/src/provenance.rs` builds the one-line value of SRS §8.6, adds it to the tag set after every earlier value (SRS §8.7), and parses it back. `decode_file_with_sha256` in `crates/melomae-core/src/decode/mod.rs` hashes the input while the decoder reads it. Only the bytes that the decoder never read are read at the end. The side scans of MP4, Matroska, and MP3 still open the file separately, as before. `Store::insert_history` already existed (task 14), and test 4 writes the hash and the value through it. Red first: the tests did not compile, because `provenance` and `decode_file_with_sha256` did not exist. Then the 4 planned tests passed, with 4 unit tests for the value and 3 for the hash. The hash tests also failed when the hashing in `read` was turned off. The first gate run on 2026-12-22 exited 101. The guard `decode_source_never_spawns_a_process` rejected `std::process::id()` in a test helper of `decode/hash.rs`. Commit `accc26f` names the file from the clock, and the guard is unchanged. Gate `pnpm verify` on the code of `accc26f` exit 0 in 28.1 min on the RTX 5050 machine, with `UV_PYTHON=3.13`: board 141 records, unittest 12 passed, Vitest 6 passed, cargo 319 passed, 0 failed, 5 ignored, pytest 55 passed, 1 warning.

## Goal

Let a user and the app tell how each output was made.

## Scope

1. Write the provenance field in SRS §8.5 and §8.6 into every output.
2. Keep earlier `MELOMAE_PROVENANCE` values from the source. Add the new value as another value of the same field (SRS §8.7).
3. Never change any other field.
4. Write the history row in SRS §8.8. Compute the input SHA-256 while the input is read for decode, so the file is not read twice.

## Out of scope

- The history screen (task 19 adds the sidebar entry, task 23 uses the history)

## Test-first plan

1. For FLAC, WAV, and Opus, the provenance value reads back and parses into the six keys.
2. A source with one earlier provenance value gives an output with two values.
3. A source with a user comment keeps the comment unchanged.
4. A history row holds the input SHA-256 that matches a separate hash of the input.

Run the tests. They fail because the writer does not exist.

## Acceptance criteria

- [x] All four tests pass.
- [x] The new tests failed first for the expected reason.
- [x] `pnpm verify` passes.

## Decisions

- `sha256` is the hash of the pinned PyTorch checkpoint, because SRS §8.6 says "the model checkpoint hash". It is not the hash of `apollo.onnx`.
- With restore off, `model`, `sha256`, `device`, and `chunk` are all `none`. SRS §8.6 states this for `model` only.
- `device` is the device that ran the restore, after a fallback.
- Test 3 compares a stamped output with an unstamped one, not with the source, because the tag writer replaces the Vorbis vendor string by design (task 15).
- The format of the history `settings` column is still undefined. Task 17 must choose it.

## Verify

```powershell
cargo test -p melomae-core provenance
pnpm verify
```
