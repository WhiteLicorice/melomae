# 43 — Copy tags and pictures on the CLI restore path

**Status:** DONE
**Phase:** 2 — Metadata, triage, and provenance
**Depends on:** 07, 15
**SRS:** §5
**Stack:** §G
**Assigned to:** Agent
**Started:** 2026-12-30. Base `a31614c691b4584f54da9e4a29331d5272c44e7b` on branch `lane/cli-restore`.
**Outcome:** DONE. `encode` in `crates/melomae-core/src/encode/mod.rs` is the one encode entry. It takes `Option<&TagSet>` and `Option<&AtomicBool>` and returns `(EncodeResult, Vec<String>)`. The CLI reads the source tags with `read_tags` after the decode. It passes the tags and the cancel flag to `encode`. It prints one stderr line per field in the returned list. `read_tags` tries the type from the content first and the type from the name second. It gives `TagErrorKind::NoReader` when no tag reader can read tags from this kind of file. It gives `TagErrorKind::Unreadable` when a type was tried and no try worked. The reason comes from the content try. An Ogg file with no Vorbis, Opus, or Speex reader and a Matroska file give NoReader. A damaged Vorbis or Opus comment gives Unreadable. The CLI stops on Unreadable with a `read the tags` message and writes no output. The CLI runs on NoReader with an empty tag set and one stderr line that says Melomae cannot read tags from this kind of file. The CLI does not write the provenance field in this ticket. No test covers the cancel check after the tag write in `encode/mod.rs`. A deterministic test needs a new hook in that path. Present counts at this head: `tag_copy` 50 passed, `encode_formats` 16 passed, `provenance` 8 passed, the CLI unit tests 21 passed, and `restore_args` 14 passed in the build slot. The WebM and Ogg FLAC notice tests pass 2 tests in the heavy slot. The order test fails with the tries swapped (`43-mut-3.txt`). Red first in `43-red-3.txt`. Clippy with `-D warnings` and `cargo fmt --check` pass. Batch gate on 2026-12-31, on the RTX 3060 Laptop machine, in two runs. The steps of `pnpm verify` ran on `b50dca1`: every step passed except `cargo test`, which stopped at `store_recovery`, because two tests used schema version 3 as a future version. Commit `a0432ab` corrected these two tests. The test targets from `store_recovery` on then passed on `e77a60d`, which differs from `b50dca1` only in those tests and in ticket text. Counts: board 145 records, unittest 12 passed, Vitest 35 passed, cargo 477 passed, 0 failed, 10 ignored, pytest 65 passed.

## Goal

Make a command-line restore keep the tags and the pictures of its source, and report each field that the output format cannot hold.

## Evidence

The ponytail audit of 2026-11-11 read the code at `master` `23f0bcf`. It built and ran nothing. The orchestrator read each cited line again on the same day.

- `crates/melomae-cli/src/restore.rs:224` calls `encode_with_cancel`.
- `crates/melomae-core/src/encode/mod.rs:203-210`: `encode_with_cancel` passes `None` for the tags.
- `crates/melomae-core/src/encode/mod.rs:183-189`: `encode_with_tags` takes the tags, and it uses `NEVER_CANCELLED`. No entry takes the tags and a cancel flag together.
- A search of `crates` and `src-tauri` found no caller of `encode_with_tags` outside `crates/melomae-core/tests`.
- Task 07 put tags out of scope on purpose, and task 15 came later. No record joined the two.
- SRS §5.1 requires every tag to reach the output (`docs/melomae-srs.md:51`). SRS §5.5 forbids a silent drop (`docs/melomae-srs.md:55`).

## Scope

1. Add one encode entry that takes the tags and the cancel flag. Task 17 needs the same entry for the app pipeline.
2. In the CLI, read the source tags with `tag_copy::read_tags` and pass them to that entry.
3. Print each field that the output format cannot hold on stderr.
4. A source with unreadable tags fails with a typed message. It does not write an untagged output.

## Out of scope

- The job pipeline of the app (task 17)
- Provenance tags (task 31)

## Test-first plan

1. A CLI test restores the task 15 tag fixture to FLAC and reads the standard fields, one custom field, and the front cover from the output.
2. A CLI test restores a source with a field that WAV cannot hold, and finds the field name on stderr.
3. A CLI test cancels during the encode and finds no output file.

Run the tests. They fail because the CLI writes no tags.

## Acceptance criteria

- [x] A CLI restore of the tag fixture keeps its standard fields, its custom fields, and its front cover.
- [x] The run prints each field that the output format could not hold.
- [x] The new tests failed first for the expected reason, or `Outcome` says why not.
- [x] `pnpm verify` passes.

## Verify

```powershell
cargo test -p melomae-cli
pnpm verify
```
