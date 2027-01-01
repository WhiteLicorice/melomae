# 23 — Compare before and after audio

**Status:** TODO
**Phase:** 4 — Desktop UI
**Depends on:** 21
**SRS:** §10
**Stack:** §H
**Assigned to:** Agent
**Started:** 2026-12-31
**Outcome:** Lane PL finished the Rust core on 2026-12-31. The `playback` module in melomae-core loads both versions at 44.1 kHz, plays and switches at one sample index, ramps seeks and pauses, converts rate and channels for a cpal device, and measures EBU R128 loudness with the ebur128 crate. The null-sink switch changes the first sample of the next block. Correlation puts WAV, FLAC, and Opus outputs at lag zero. Loudness stays within 0.05 LU of the pinned ffmpeg filter on the test fixtures. A silent real-device smoke run on this machine showed the switch 2.7 ms after the call at 44100 Hz stereo. The load refuses a pair past the memory cap. The cap is 2 GiB at most and one quarter of free memory at load. A stated container length refuses before decode. A container with no stated length stops inside the decode at the cap. At the target rate the native buffer moves with no clone, so a same-rate pair peaks near one budget plus one packet. At 48 kHz one file peaks at native plus resampled bytes, under twice its byte share, because the native frame count never passes the target count. A 10-minute stereo pair computes to 423 MB and fits the cap. One minute of a stereo pair at 44.1 kHz is 42,336,000 bytes (44100 frames x 60 x 2 channels x 4 bytes x 2 versions). The 2 GiB cap holds 50 minutes at 2,116,800,000 bytes. A 51-minute pair needs 2,159,136,000 bytes and passes the cap. On the same equal-pair basis the cap holds 46.6 minutes at 48,000 Hz, 23.3 minutes at 96,000 Hz, and 11.6 minutes at 192,000 Hz. A container with no stated length, or with a stated length too small, grows under the cap in steps of one sixteenth of the frame limit (at least one packet, never past the limit) and shrinks before the next file. Each plane copies about 16 times per song, and at most 31 times when the limit is below 32 packets. The limit counts decoded frames before the trim of the codec padding, because the plane holds those frames too. The load can therefore refuse an Opus or AAC song whose length is within about 0.4 seconds of the limit. The retained growth adds at most one step per channel. A reallocation that cannot grow in place holds the old block of one plane beside the new block, at most the frame limit in frames for that channel. The load peak stays inside the retained pair bytes plus that one plane copy. In the worst case it can pass the byte budget by that copy (computed: up to 1.5 times the budget for a stereo pair). The budget itself is unchanged. A packet that passes the limit refuses before growth, so the refusal spends no doubling copy. Growth under the cap copies each plane about 16 times per song instead of once per packet, so the capped load time stays near the uncapped time. A seek that waits for a fade to end now survives a later pause, Play, switch, matching change, engine replacement, and the end of the song. The reported position follows the waiting seek while it waits. A stated length that lies small no longer raises the capped peak past the unstated bound. A decode result with zero frames now refuses in decode and in the load with a typed error. Lane CC added the Rust commands and the generated bindings on 2026-12-31. The page opens a compare by job ID or history ID and never sends a path. One session runs at a time. A new open ends the old session. A close frees the buffers and the audio device. The load runs on its own thread, reports its stages, and obeys a cancel. A stale load never replaces a newer session. The matching switch reads and writes the setting of task 19, so its value survives a restart. Measured on this machine with a one-minute stereo pair: the process memory rose from 12,886,016 bytes to 57,380,864 bytes during the open and fell to 15,065,088 bytes after the close. The pair holds 42,336,000 bytes. A ten-minute pair holds 423,360,000 bytes and fits the limit. The limit is one quarter of the free memory at the load, clamped between 128 MiB and 2 GiB. The command tests failed first against stubs. Their red log is `23-cc-red.txt` in the run folder. Lane PC finished the compare screen on 2026-12-31. Route `compare` opens from a finished restored job in Queue or from History via `openCompare(source, origin)`, keeps the origin marked in the sidebar, stays out of the sidebar, closes on leave, returns focus to the opener, attaches again with `attachCompare` on page reload, and opens once and closes once under React strict mode. Encode-only finished jobs show no Compare button. The A/B switch (`Source` and `Restored`) leads the screen with `Generated detail` and its tooltip beside `Restored`, transport controls include a progress-filled `role="slider"` timeline with minutes-and-seconds value text and throttled dragging, keyboard keys (`Space`, `ArrowLeft`, `ArrowRight`, `A`, `B`) avoid double action on focused controls, and `Equal loudness when comparing` shows the measured offset only when on. All loading, error, too-long, missing, changed, no-device, device-lost, and replaced states render the bridge message verbatim, with stepped loading progress and polite live-region announcements for stages and completion. Shared disclosure markers render on `Paths`, `ErrorAlert` details, and Queue `Details`. Measurements cited from `.claygo/rep/PL-report.md`: null-sink switch changes frame 0 of the next block, silent real-device switch measured 9.9 ms (3.7 ms in an earlier run and 4.05 ms after the batch-2 merge) at 44100 Hz stereo with 1 ms poll granularity, 60-second pair peak 42,634,552 bytes (pair bytes 42,336,000), 600-second pair peak 423,658,552 bytes (pair bytes 423,360,000), and 2 GiB cap holds 50 minutes at 44.1 kHz, 46.6 minutes at 48 kHz, 23.3 minutes at 96 kHz, and 11.6 minutes at 192 kHz (beside a running batch, one eighth of free memory and 1 GiB at most per `.claygo/rep/CC-report.md`). Component tests failed first in `.claygo/rep/23-pc-red.txt`. Built-app E2E (`tests/e2e/compare.mjs`) passed on silent WAV files with keyboard switching, 5 s seek, and focus return. The manual listening check on Windows and under WSLg belongs to the owner and stays open. Records addendum: the manual listening check was not done. No person listened on Windows or under WSLg. The owner ruled that no test install by the owner stands before the release. Users test the sound after the release. The box stays open for that reason.

## Goal

Let the user hear the source and the restored file, and switch between them at the same position.

## Evidence

Linux WebKitGTK plays audio through GStreamer, and its codec support depends on the installed plugins. Native playback avoids that difference (Stack §H).

## Scope

1. Play audio natively in Rust with cpal or rodio. Do not play audio in the webview.
2. Hold both signals as 44.1 kHz buffers: the decoded input file and the restored output.
3. Switch between A and B at the same sample index in 50 ms or less.
4. Provide seek, play, and pause.
5. Add the compare player to a finished job in the queue. Task 42 adds it to the history.
6. Match the volume per SRS §10.4 and §10.5. Pick the EBU R128 crate (Stack §H). Show the gain offset in dB.
7. Read the input from its original path. When the file is missing or its SHA-256 differs from the history, show why the compare is unavailable (SRS §10.8).
8. Add the volume-matching switch. It is on by default, and the user can turn it off (SRS §10.5). Read and store the value through the setting from task 19. Task 32 disables the switch in blind mode.
9. Show a loading state while both buffers decode and the loudness is measured. Show an error state with the file name and a retry when a decode fails.
10. Make the player work from the keyboard: Space plays and pauses, Left and Right seek, and one key selects each version. The position control has `role="slider"` and reports minutes and seconds.
11. State a maximum compare length or a memory budget. Two 4-minute stereo signals as 32-bit float at 44.1 kHz need about 169 MB. A 60-minute input needs about 2.5 GB. These numbers are computed from the sample format and not measured. A file over the limit shows a clear unavailable state. Streamed playback is a later task.
12. Show the label "Generated detail" next to the restored version, with the two-sentence explanation from section 9 of the proposal (SRS §1.4).
13. Do not build the measured cutoff view or a "Locate source" action. The MVP ruling cut both.

`tasks/ux/interface-proposal.md` section 3.4 proposes the layout and the keys. Read its MVP ruling first. The ruling wins over the section.

## Out of scope

- A spectrogram view (backlog B-003)

## Test-first plan

1. Write Rust tests with a null audio sink. A switch keeps the sample index. A seek moves both buffers.
2. The integrated loudness of each fixture is within 0.1 LU of the conda ffmpeg `ebur128` filter. This threshold is inferred. Revise it with recorded evidence if the measurement shows that it is wrong.
3. With volume matching on, the louder version plays with the measured negative offset. The output file is unchanged.
4. A changed input file makes the compare unavailable with a reason.
5. With volume matching off, both versions play with no offset. The stored value survives a restart.
6. A component test covers the loading state, the decode error state, and the over-limit state.
7. A component test drives play, seek, and the switch from the keyboard, and reads the slider value text.
8. An axe scan of the screen passes with the shared scan helper (task 40): each screen adds its own scan.

Run the tests. They fail because the player does not exist.

## Acceptance criteria

- [ ] `Outcome` records a manual listening check on Windows and under WSLg.
- [x] `Outcome` records the measured switch time.
- [x] `Outcome` records the peak buffer memory for a 10-minute input, and the limit that the task chose.
- [x] `Outcome` records the new tests failed first for the expected reason. The red log is `.claygo/rep/23-red.txt` in the run folder of lane PL.
- [ ] `pnpm verify` passes.

## Verify

```powershell
cargo test -p melomae-core playback
pnpm verify
```
