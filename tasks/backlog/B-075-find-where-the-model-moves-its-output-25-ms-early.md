# B-075 — Find where the model moves its output 25 ms early

**Status:** DONE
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
- [x] No output of that set changes its offset inside a song, and the two channels never differ.

**Outcome:** The engine mirrors one second at both channel ends and drops the mirror parts after the blend. It checks each chunk below 5 kHz and runs an early chunk again three and six samples earlier. The best run wins only with fewer early tenths. Resume format version 3 does not use chunks that an older build stored. The command line tool, built from `3e8c854`, restored 21 songs on the GPU: MP3, AAC, Ogg Vorbis and lossless input, one song at 48 kHz and one in mono. The 19 songs with an old output had 149 early tenths of a second before the repair. All 21 have none after it. In the last half second of the songs with the fault, the old output was as far from the input as the input is loud (+3.7 dB to -1.4 dB below 5 kHz). The repaired output is as close there as in the middle of the song (-20 dB to -25 dB). The stock golden file holds the old ends, so the golden tests compare the interior only. Limit: a shift of sound that has energy only above about 13 kHz stays unseen. A four-minute song needs about 8 percent more time on the GPU (B-079).

**Outcome (follow-up, 2027-01-02):** The first repair left two paths with no check. A chunk whose segment started at the mirrored start skipped the count. The whole file path had no check at all. A 6.0 s clip came back with its last three tenths 1105 samples early in both channels. Correlation at its own place was about 0 there, and 0.7 to 0.92 at 1105 samples early. The source channel now mirrors six samples more at the left end than a first run segment uses. Chunk starts and first run segments keep their samples. Every chunk now enters the count. The whole file path shares the same checked run. A rerun reads up to six samples more at the left end. The best run still wins. A chunk that stays early in every run keeps its best run. The resume format is now version 4. Version 3 chunks came from unchecked runs. A version 3 file under the same app version would otherwise replay an early chunk with no check. No release holds version 3. An interrupted job pays one recompute. The golden tests now compare from the first half second. The stock golden holds the degraded edges only there. Measured on the failed run, the first quarter second differs by at most 0.180 and the second quarter second by at most 0.0157. Each later quarter second to 5.5 s differs by at most 0.00037. The check now covers the first chunk and the whole file path too. The last three tenths of the six-second parity clip still stay early in every run tried, and the best run stays there (B-080).
