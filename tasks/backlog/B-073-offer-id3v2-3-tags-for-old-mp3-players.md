# B-073 — Offer ID3v2.3 tags for old MP3 players

**Status:** TODO
**Severity:** Future-deferred non-MVP
**Depends on:** 76

## Impact

Melomae writes ID3v2.4 tags into MP3 files. Some old car stereos and MP3 players may read only ID3v2.3. Such a player may show no title or artist. No device was tested.

## Why this does not block MVP

The owner does not play the files on an old car stereo or player, and moved this work to the backlog on 2026-12-31. ID3v2.4 keeps several artists or genres as separate values. ID3v2.3 has no such list for these fields.

## Expected behavior

The user can choose ID3v2.3 for MP3 files. ID3v2.4 stays the default. The writer joins repeated values into one text for ID3v2.3, and a name such as AC/DC stays unchanged.

## Promotion condition

Promote this task when a user reports a player that does not show the tags of an MP3 file from Melomae.

## Acceptance criteria

- [ ] An MP3 file with ID3v2.3 tags keeps the title, artist, album, track number, and cover.
- [ ] A test covers a song with two artists and a song by AC/DC.
- [ ] The default stays ID3v2.4.
