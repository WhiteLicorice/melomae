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

- [ ] A song with a dropped tag and limited samples shows both chips before and after a restart.
- [ ] A database from an older version opens, and its jobs show no chip.
- [ ] A new run of the same song starts with no old note.
