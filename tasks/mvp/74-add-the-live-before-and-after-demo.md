# 74 — Add the live before-and-after demo

**Status:** DONE
**Phase:** 5 — Packaging and release
**Depends on:** 72
**SRS:** §1.3, §1.4, §10
**Stack:** §I, §J
**Assigned to:** Agent
**Started:** 2026-12-31 on `lane/web` at base `41e9e434a50b3243318d35f5254eb21ed227fe41`.
**Outcome:** DONE in the lane. The lane commit adds the hear section to `web/`, eight AAC clips and eight sound pictures in `web/audio/` with `LICENSES.md`, the README sound picture and licence rows, and the wider Share picture gap in `web/og-image.png`. The orchestrator runs the full gate and closes the ticket. Records addendum: `rep/WEB-report.md` records the demo runs in full. The audio folder read 6304932 bytes under 8 MB. The first drift reading read 0.11 s over 2.89 s. Fix round 3 in the same report corrected the audio clock drift to 0.0203 s over ten switches. The red log stands at `rep/WEB-demo-red.txt`. The web test read 35 passed with the licence test in review R97. Gate passed 2027-01-01 at `1aaee67`, with the GPU and parity tests on the RTX 3060. GitHub run 53115608398 passed on Windows and Linux at `397e875`.

## Goal

Let a visitor hear a 64 kb/s MP3 and the Melomae version of the same 25 seconds, switch between them mid-song with no gap, and see the sound picture change.

## Evidence

- The method is the owner's test page at `.claygo/demo/page/index.html`, with two versions only. Both sources start together, loop, and crossfade by gain. Clicking the picture seeks. Arrow keys seek when the picture has focus.
- Sources sit in `.claygo/demo` (`in`, `out`, `orig`). The clips were made with the pinned FFmpeg build in `.cache/ffmpeg` (`autobuild-2026-08-31-13-27`, ffmpeg `N-126342-gf88b741dbf-win64-gpl`), using its AAC encoder at 224 kb/s. The build follows the pack method: measured lag was 0 for every song, levels matched below 8 kHz against the original excerpt, and one peak normalisation served both versions. Both versions encode from raw samples with the same settings, so the encoder delay is equal and no tags ride along.
- The 16 to 20 kHz band of each restored clip, measured against the restored FLAC before encoding, moved by -0.20 dB (Tell My Ma), -0.19 dB (Karjala), -0.17 dB (La Barthelasse), and -0.20 dB (The Willow Tree). The bound is 3 dB.
- Licences were confirmed on each source page before any clip was committed:

| Song | Artist | Licence | Source |
| --- | --- | --- | --- |
| Tell My Ma | Hanging Stones | CC BY-SA 3.0 | <https://archive.org/details/HangingStonesDemoCuts> |
| Karjala | Valkyrend Variete | CC BY-SA 3.0 | <https://archive.org/details/Karjala> |
| La Barthelasse | Stefano Baldan | CC BY 4.0 | <https://archive.org/details/stefano-baldan-lalba> |
| The Willow Tree | Fern Vale | CC BY-SA 4.0 | <https://archive.org/details/fern-vale-the-willow-tree-english> |

## Scope

1. A hear section under the hero. A picker for the four songs, a sound picture for the playing version, Play, and a switch labelled `As it is` with `64 kb/s MP3` and `Restrung` with `Melomae`.
2. Short AAC clips in `web/audio/`. The whole folder stays under 8 MB.
3. `web/audio/LICENSES.md` with one entry per song. The README licence table names the sound clips.
4. The section works with no foreign host. The hero strings stay independent of the player.
5. A sound picture at the top of `README.md`, linked to the hear section, with a short credit line.

## Out of scope

- Any change in `src`, `src-tauri`, or `crates`.
- The compare player in the app (SRS §10). This demo lives on the web page only.

## Test-first plan

`tools/tests/test_web.py` checks the clips, their licence entries, the README rows, and that no audio loads at page load. It failed first with 4 failures. The red log is `.claygo/rep/WEB-demo-red.txt`. The lane also ran the player in a browser and counted loads, switches, keys, and the failure path.

## Acceptance criteria

- [x] No audio loads at page load. One press loads one song (both versions of Tell My Ma: 2 requests, 1 AudioContext).
- [x] Ten fast switches move the position by 0.11 s of drift over 2.89 s, with no page error. The gain log shows one version at 1 and the other at 0 after each switch.
- [x] Keyboard: picker, switch, and picture slider respond to Tab, Enter, Space, arrows, and Home.
- [x] A failed load says "The song did not load. Press Play to try again." The second press loads the song.
- [x] The section reads at 1280 px and 390 px in both switch positions.
- [x] Each clip has a licence entry. Nothing labels a clip GPL.
- [x] `pnpm verify` passes.

## Verify

```powershell
uv run --project tools pytest tools/tests/test_web.py
pnpm verify
```

## Most likely wrong

Browser AAC decoder delay differing between the two clips on a browser the lane did not test. Both clips take the same encoder path, so the delay should stay equal.
