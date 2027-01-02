# B-074 — Keep the tag and peak notes of a finished song after a restart

**Status:** TODO
**Severity:** Future-deferred non-MVP
**Depends on:** 21

## Impact

The Queue shows a chip on a finished song when the output format cannot hold some tags, and one when loud samples were limited. After a restart of the app, both chips and their `Details` button are gone. `job_view` in `src-tauri/src/bridge/mod.rs` sends an empty tag list and a count of 0 for each stored job. The review of 2027-01-01 found this.

## Why this does not block MVP

The user sees both notes in the session that restores the song. After a restart no wrong text stands on the screen, and the output file is the same.

## Expected behavior

The app stores both notes with the job when the job ends. The Queue shows the same chips and the same `Details` button after a restart.

## Promotion condition

Promote this task when another change adds a field to the `jobs` table, or when a user asks for the notes.

## Acceptance criteria

- [x] A song with a dropped tag and limited samples shows both chips before and after a restart.
- [x] A database from an older version opens, and its jobs show no chip.
- [x] A new run of the same song starts with no old note.

**Outcome:** ALREADY FIXED on this base. Commit `1c35c85` added migration 10 (`unsupported_fields`, `clamped`), the same-transaction write in `finish_job`, the stored read in `job_view`, and the bridge types. Proof tests pass here: `finish_job_stores_the_dropped_fields_and_clamp_count` (write, reopen, refused ending writes no note), `pipeline_runs_a_song_whose_source_tags_cannot_be_read_and_names_all_tags` (run stores the note on the row), `job_view_sends_the_stored_skip_reason` and `job_view_carries_the_outcome_fields_after_a_restart` (restart read), `migration_10_keeps_rows_and_old_jobs_read_no_note` (version 9 database opens at version 10, old jobs read no note). A retry inserts a new job row (`pipeline_retry_runs_a_failed_job_as_a_new_job`), so the new run reads empty notes. The schema stays at version 10. No code change in this lane.
