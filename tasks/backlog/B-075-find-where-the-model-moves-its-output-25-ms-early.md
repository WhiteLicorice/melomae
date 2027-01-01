# B-075 — Find where the model moves its output 25 ms early

**Status:** TODO
**Severity:** Future-deferred non-MVP
**Depends on:** —

## Impact

In some places, the stock Apollo weights give an output that is 1105 samples (25 ms at 44.1 kHz) early against the input. When a whole song moves, nobody hears it, and the Compare screen shows a small offset. When the move starts or ends inside a song, a listener could hear a small skip. Melomae restores one channel at a time, so one channel could also move alone. That would change the stereo image.

Nobody has reported this by ear. The owner restored songs with Melomae and with the original Apollo, and heard no skip (2027-01-02).

## Evidence

Measured on 2027-01-02 with the `restore` command built from `ab9a006`, 6 s chunks, and four openly licensed songs in 52 files. The test correlated output and input below 5 kHz in steps of 0.1 s, for each channel alone. The scripts are `tools/live-research/file_shift.py`, `shift_events.py`, and `shift_repair.py` on `lane/live-research`.

| Input | Files | Result |
|---|---|---|
| MP3, AAC, and lossless files | 24 | No change inside a song |
| Vorbis files | 4 | One file is early from 0.2 to 0.6 s |
| Real song ends with a fade or silence | 12 | No clear case |
| The same 28 lossy and lossless files, cut so that they stop while the music plays | 28 | The last 0.3 to 0.5 s is early in 51 of 56 channels |
| MP3 with no delay tag and a loud start | 4 | The first 0.4 to 0.5 s is early in all four |
| MP3 that was stored again as lossless, with a cut of 2 or 7 samples | 8 | Three files change inside the song, in one channel, for up to 10.5% of the time |

- A change takes 30 to 60 ms. It makes no click. One channel moves alone for about half a second, so the stereo image moves.
- The model causes it. The official checkpoint in torch and the exported file show the same move at the same place. They differ by about -58 dB to -61 dB.
- Read in the official training code: each training segment goes through an MP3 encode and decode with no alignment step. Inferred: the training pairs are out of line by 1105 samples (576 + 529), the usual MP3 delay.
- Measured: the start of a window modulo 9 samples decides the state for MP3 material. A normal MP3 starts on that grid, and each chunk start is a multiple of 9. This is why normal files are safe.

## Repair

1. Put 1 s of mirrored audio at both ends of the file before the model, and drop it after. This repairs the start and the end.
2. Check each chunk against its input. Run a bad chunk again 3 or 6 samples earlier. This repairs a change inside a song.

A Python copy of the chunk logic with both steps left no early part in the 12 files of its test. A normal song costs less than 1% more time. A delay correction before the crossfade is a worse choice, because it cannot repair a change inside a chunk.

## Why this does not block MVP

Normal MP3, AAC, and lossless files keep their timing inside the song. The owner heard no skip. No person has listened to the three changed files yet.

## Expected behavior

The output of a restore keeps the timing of its input from the first sample to the last, in both channels.

## Promotion condition

Promote this record when the measurement finds a move inside a file that Melomae wrote, when a user reports a skip, an echo, or an odd stereo image, or when live restore starts.

## Acceptance criteria

- [x] A map of the offset in steps of 0.1 s exists for lossy inputs in MP3, AAC, and Vorbis and for a lossless input, made with the real chunk settings of the app.
- [x] The record says whether the original model and the exported model differ on the same window.
- [ ] No output of that set changes its offset inside a song, and the two channels never differ.
