# B-075 — Find where the model moves its output 25 ms early

**Status:** TODO
**Severity:** Future-deferred non-MVP
**Depends on:** —

## Impact

In some places, the stock Apollo weights give an output that is 1105 samples (25 ms at 44.1 kHz) early against the input. When a whole song moves, nobody hears it, and the Compare screen shows a small offset. When the move starts or ends inside a song, a listener could hear a small skip. Melomae restores one channel at a time, so one channel could also move alone. That would change the stereo image.

Nobody has reported this by ear. The owner restored songs with Melomae and with the original Apollo, and heard no skip (2027-01-02).

## Evidence

- Found on 2027-01-02 in the research for live restore. The test correlated output and input below 5 kHz in steps of 0.1 s, at an offset of 0 and of 1105 samples.
- The early part appeared near the end of a model window. In some songs it also appeared in the middle of a window.
- The researcher saw it in the stock torch model too. So the cause is probably the weights and not the ONNX export. The numbers of that comparison are not in this record yet.
- Inferred, not confirmed: 1105 samples is the usual delay of an MP3 encoder plus decoder (576 + 529). The training pairs could have been out of line by that delay.
- Not measured yet: whether a file that Melomae writes holds such a move. The chunks of the app have padding and a crossfade, and these can remove the end of each window.

## Why this does not block MVP

No listener has heard it. A measurement with the restore path of 0.1.0 is under way. If it finds a move inside a written song, the owner decides again.

## Expected behavior

The output of a restore keeps the timing of its input from the first sample to the last, in both channels.

## Promotion condition

Promote this record when the measurement finds a move inside a file that Melomae wrote, when a user reports a skip, an echo, or an odd stereo image, or when live restore starts.

## Acceptance criteria

- [ ] A map of the offset in steps of 0.1 s exists for lossy inputs in MP3, AAC, and Vorbis and for a lossless input, made with the real chunk settings of the app.
- [ ] The record says whether the original model and the exported model differ on the same window.
- [ ] No output of that set changes its offset inside a song, and the two channels never differ.
