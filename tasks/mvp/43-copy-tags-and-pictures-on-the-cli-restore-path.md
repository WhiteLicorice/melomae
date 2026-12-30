# 43 — Copy tags and pictures on the CLI restore path

**Status:** TODO
**Phase:** 2 — Metadata, triage, and provenance
**Depends on:** 07, 15
**SRS:** §5
**Stack:** §G
**Assigned to:** Agent
**Started:** 2026-12-30. Base `a31614c691b4584f54da9e4a29331d5272c44e7b` on branch `lane/cli-restore`.
**Outcome:** DONE, apart from `pnpm verify`. The orchestrator gate owns that box. `encode` in `crates/melomae-core/src/encode/mod.rs` is now the one encode entry. It takes `Option<&TagSet>` and `Option<&AtomicBool>` and returns `(EncodeResult, Vec<String>)`. The old `encode_with_tags` and `encode_with_cancel` entries are gone. Callers with no tags or no cancel flag pass `None`. The tests in `tag_copy.rs`, `provenance.rs`, and `encode_formats.rs` call the new entry. The CLI reads the source tags with `read_tags` after the decode. It passes the tags and the cancel flag to `encode`. It prints one stderr line per field in the returned list. A source with unreadable tags fails with a `read the tags` message that names the file and the reason. It writes no output. A container with no tag reader in this stack gives an empty tag set. WebM is that container today. The restored WebM fixture in `restore_e2e` proves the point. The CLI does not write the provenance field in this ticket. Red first in `43-red.txt` at the base: the tag test found no title in the output, the WAV test found no field name on stderr, and the unreadable-tags run exited 0. Green in the build slot: `encode_formats` 16 passed, `provenance` 4 passed, and `tag_copy` 38 passed. Green in the heavy slot: `restore_tags` 4 passed, `restore_e2e` 5 passed and 1 ignored, and `restore_signals` 3 passed. The cancel tests prove that a cancel with tags leaves no target and no temporary file. Clippy with `-D warnings` and `cargo fmt --check` pass. Fix round in lane D fix1: `read_tags` now determines the container from the content of the file. It returns `TagErrorKind::NoReader` for a container with no reader in this stack and `TagErrorKind::Unreadable` for a known container with damaged tags. The CLI extension list is gone. A WebM restore runs and prints one line that says its tags were not copied. A damaged tag under an unlisted extension stops the run before the model loads. Red first in `43-red-2.txt`: a FLAC file under a wrong extension and an Ogg file named `.oga` failed to read. Green: `tag_copy` 44 passed in the build slot. The damaged-extension CLI test passes in the build slot with a dummy model file. One heavy CLI run passes for the WebM line in `43-green-2.txt`. Fix round 2 from review R12: the content type gets the first try and the name type gets the second try in `read_tags`. An Ogg or Matroska file with a false frame sync reads as NoReader, so the restore runs with its notice line. Red first in `43-red-3.txt`. Green: `tag_copy` 49 passed, `encode_formats` 16 passed, and `provenance` 4 passed in the build slot. One heavy CLI run passes for WebM in `43-green-3.txt`. F3 has no test. No test covers the cancel check after the tag write in `encode/mod.rs`. A deterministic test needs a new hook in that path. A thread that races the write would depend on time. The mutation run in `43-mut.txt` shows that `encode_formats` still passes 16 of 16 with that check removed.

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
- [ ] `pnpm verify` passes.

## Verify

```powershell
cargo test -p melomae-cli
pnpm verify
```
