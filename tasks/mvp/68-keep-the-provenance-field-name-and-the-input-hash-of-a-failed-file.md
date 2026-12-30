# 68 — Keep the provenance field name and the input hash of a failed file

**Status:** DONE
**Phase:** 2 — Metadata, triage, and provenance
**Depends on:** 31
**SRS:** §8
**Stack:** §F, §G
**Assigned to:** Agent
**Started:** 2026-12-30. Base `4fa81a7003156aa3a672ff4e9f8fc43ac504aca9` on `lane/provenance`, a clean tree. Pull request 4 merged task 31 as its author wrote it. Review `R1-review.md` found the defects below. No shipped path reaches them yet, because task 17 makes the first call. Task 17 depends on this task.
**Outcome:** Lane H implemented the fixes below and the fix round from review R10. The provenance integration tests pass 8 tests. The library tests pass 4 provenance tests, 56 decode tests, and 7 tag copy tests. Mutation M8 from `R1-review.md` now fails 3 tests. The store tests cover migration 3 and the hashless failed row. The red log is `.claygo/rep/68-red-2.txt`. Batch gate on 2026-12-31, on the RTX 3060 Laptop machine, in two runs. The steps of `pnpm verify` ran on `b50dca1`: every step passed except `cargo test`, which stopped at `store_recovery`, because two tests used schema version 3 as a future version. Commit `a0432ab` corrected these two tests. The test targets from `store_recovery` on then passed on `e77a60d`, which differs from `b50dca1` only in those tests and in ticket text. Counts: board 145 records, unittest 12 passed, Vitest 35 passed, cargo 477 passed, 0 failed, 10 ignored, pytest 65 passed.

## Goal

Keep the WAV provenance field under its exact name in every output. Keep the input hash when a decode fails, so a failed job can write its history row with no second read.

## Evidence

- Finding F1 in `R1-review.md`: `push_custom_value` matched a custom field ignoring ASCII case (`crates/melomae-core/src/tag_copy/mod.rs:93` at the base). `write_id3` writes each custom field under its own name as the ID3 `TXXX` description (`crates/melomae-core/src/tag_copy/mod.rs:1187` at the base). A WAV source with `TXXX:melomae_provenance` therefore received the new value under the lowercase description. SRS §8.5 requires the field `TXXX:MELOMAE_PROVENANCE` for WAV. I confirmed the line anchors against the base code on 2026-12-30.
- Finding F2 in `R1-review.md`: `decode_file_with_sha256` returned before `hash.finish()` on a decode error (`crates/melomae-core/src/decode/mod.rs:189` at the base). A truncated WAV returned a decode error and no hash. SRS §8.8 requires each history row to hold the input SHA-256. The column `input_sha256` is `NOT NULL` (`crates/melomae-core/src/store/mod.rs:54` at the base). A failed job could not write its history row without a second read.
- Finding F3 in `R1-review.md`: mutation M6 showed the integration hash test does not prove that decoder reads feed the hash. The unit test `the_decoder_reads_feed_the_hash_and_finish_reads_only_the_tail` covers that path (`crates/melomae-core/src/decode/hash.rs:156` at the base).
- Finding F4 in `R1-review.md`: mutation M8 showed no test asserted that the stamped value lands in one field with the canonical name. The helper `provenance_values_of` flattened every matching field, so a second field still read back as the right list.
- Findings F5 and F6 in `R1-review.md`: the task 64 record overstated its gate run and cited the wrong line for the Stack §K GPU row.

## Scope

1. Match the provenance field name by the target container. A WAV output matches the name `MELOMAE_PROVENANCE` exactly. A FLAC or Opus output matches the name ignoring case, because Vorbis comment keys ignore case. Give the stamp function the target format. Check every caller. A FLAC or Opus output joins every case variant into one field. Values under one name keep their order. The names follow in the order in which they first appear. The new value comes last.
2. Return the input hash with a decode error when the file was read to its end. Use one small error type that holds the `DecodeError` and an optional hash. A file that cannot be opened or read to its end carries no hash. Add migration 3 for the history row with no hash.
3. Assert in the tests that exactly one field holds the canonical name and holds the earlier value and then the new one. Mutation M8 must fail.
4. Correct the integration test comment that claimed more than the test checks. Add no function that only a test uses.
5. Correct the task 64 record. Fix the GPU row line anchor. Rewrite the acceptance line so it says what happened.

## Out of scope

- The job pipeline that calls the stamp and writes failed history rows. Task 17 does that work.
- The store schema beyond migration 3. Migration 3 only makes `input_sha256` nullable for `failed` rows. It keeps every row and id.

## Decisions

- The stamp takes the target `OutputFormat`. `push_custom_value` takes the same format and matches exactly for WAV and ignoring case for FLAC and Opus. No other caller of `push_custom_value` exists. I confirmed that by search on 2026-12-30.
- A source field with the lowercase name `melomae_provenance` gives these outputs. The earlier value stays in every output, as SRS §8.7 requires:

  | Source | WAV output | FLAC or Opus output |
  | --- | --- | --- |
  | WAV with `TXXX:melomae_provenance` | Two fields. The lowercase field keeps the earlier value. The field `MELOMAE_PROVENANCE` holds the new value. | One field with the lowercase name. It holds the earlier value and then the new one. |
  | FLAC with Vorbis key `melomae_provenance` | Two fields. The lowercase field keeps the earlier value. The field `MELOMAE_PROVENANCE` holds the new value. | One field with the lowercase name. It holds the earlier value and then the new one. |

- A FLAC or Opus output keeps the name of the variant that appears first. A source with only the lowercase name therefore keeps that name. Vorbis comment keys ignore case, so the field is the provenance field under any case. The new value joins that field instead of starting a second field with the same key.
- The error type is `DecodeWithHashError`. It holds the `DecodeError` and the optional input hash. The function finishes the hash on the decode error path. A finish that fails leaves no hash, and the decode error stays the failure. An open failure and a hash setup failure carry no hash.
- Task 17 must do this with the hash. With a hash, task 17 writes the `failed` history row with that hash and reads the file no second time. With no hash, task 17 writes a `failed` history row with no input hash. Migration 3 allows the missing hash only for a `failed` row. No code invents a hash. `insert_history` refuses an empty string. The CHECK does not refuse one. Migration 3 keeps a version 2 row that holds one. No shipped code wrote such a row. The job failure also goes to the job state and the batch report.
- Migration 3 rebuilds `history`. The new table holds a CHECK that allows a NULL hash only when `result` is `failed`. The migration copies each row with its id inside one transaction. No foreign key, index, or trigger touches `history`. The store returns the typed error `MissingInputHash` for a row with no hash and another result. The row type holds `Option<String>` for the hash.
- A FLAC or Opus output joins every case variant of the provenance field into one field. The joined field keeps the first variant name. Values under one name keep their order. The names follow in the order in which they first appear. The new value comes last. A WAV output changes nothing here. No other user field joins or takes a new name.
- The task 64 GPU row anchor is now `docs/melomae-stack.md:115`. Review `R1-review.md` found line 112 at head `a31614c`. The file gained lines since that head. I confirmed line 115 on the base code on 2026-12-30 by two searches.

## Test-first plan

1. Add tests for a lowercase source field to FLAC, WAV, and Opus outputs from a WAV source and from a FLAC source. Run them against the current code. The WAV output cases fail, because the new value lands under the lowercase description. The red log is `.claygo/rep/68-red.txt`.
2. Add tests for a truncated file and a missing file against the current error type. They fail to compile, because the error carries no hash. The red log holds that run too.
3. Make the stamp match by target format. Make the decode error carry the hash. The tests pass.
4. Take the field match out. Mutation M8 fails the earlier-value test and the lowercase test.

## Acceptance criteria

- [x] A WAV output holds the new value only under the exact name `MELOMAE_PROVENANCE`. A differently cased source field keeps its values apart from the new one.
- [x] A FLAC or Opus output joins the new value to a differently cased source field. The earlier value stays first.
- [x] A failed decode returns the hash of the whole file in the error. A file that cannot be opened returns no hash.
- [x] The tests assert exactly one canonical field in the stamped tag set and in the written output. Mutation M8 fails.
- [x] The integration test comment claims only what the test checks.
- [x] The task 64 record cites the GPU row at its current line and states that no single `pnpm verify` run exited 0 for its author.
- [x] Migration 3 keeps every version 2 history row, value, and id. A `failed` row with no hash goes in and comes back. A restored row with no hash gets the typed `MissingInputHash` error.
- [x] A FLAC or Opus output joins every case variant of the provenance field into one field. Values under one name keep their order. The names follow in the order in which they first appear. The new value comes last. A WAV output keeps the variants apart.
- [x] A new database has the same `history` schema as a migrated one.
- [x] `pnpm verify` passes.

## Verify

```powershell
cargo test -p melomae-core --test provenance
cargo test -p melomae-core --lib provenance
cargo test -p melomae-core --lib decode
cargo test -p melomae-core --lib tag_copy
pnpm verify
```

## Most likely wrong

The FLAC and Opus output keeps the case of the variant that appears first. A reader that looks up the exact bytes `MELOMAE_PROVENANCE` with no case folding would miss the joined values when that variant is not the canonical name. Vorbis comment keys ignore case by specification, so a conforming reader finds them. I did not test a third-party reader against that output.
