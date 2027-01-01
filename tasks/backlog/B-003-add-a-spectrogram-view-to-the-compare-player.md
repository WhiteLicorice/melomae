# B-003 — Add a spectrogram view to the compare player

**Status:** DONE
**Severity:** Future-deferred non-MVP
**Depends on:** 23
**Started:** 2027-01-01 on `lane/spectrum-join` at base `671d170`.
**Outcome:** DONE 2027-01-01. The core and screen lanes joined on `lane/rc2`. Removed `installSpectrogramStub`. The tests route through the generated `commands.getCompareSpectrogram` and the mocked invoke. Built the real pair from the licensed demo clips `tellmyma-mp3.m4a` and `tellmyma-melomae.m4a` in `web/audio`. Wrote the grid with the real `spectrogram.rs` through the ignored test `write_real_demo_grid` to `.claygo/spectrum/real-grid.json`. Average byte of the band 16 to 20 kHz: source 0.000, restored 52.364. The first screen mapping under -100 to 0 dBFS made the restored top pale. Changed only the byte-to-color mapping: one LUT per pair, ceiling at the loudest byte of the pair (240), gamma 0.6, and both pictures share it. Before and after pictures stand in `.claygo/spectrum/pictures-real/`. Pictures light and dark at 1100x720 and 800x600 were captured in headless Chromium from Vite on 127.0.0.1:4184. The gate passed: Vitest 8 files and 185 passed, tsc exit 0, eslint clean on the changed files, clippy and fmt clean on the changed Rust, and `python tasks/validate_board.py` valid. The 4-minute timing stays at 0.253 s from the core lane.

## Impact

Apollo works mostly above the frequency cutoff of lossy codecs. A spectrogram shows that change. Listening alone does not always show it.

## Why this does not block MVP

SRS §10 needs an audible A/B switch. It does not need a picture.

## Expected behavior

The compare player shows the source and the restored spectrograms side by side on one frequency axis. It marks the playback position.

## Promotion condition

Promote this task when users ask how to see what restoration changed.

## Acceptance criteria

- [x] Both spectrograms render for a 4-minute track in 2 s or less.
- [x] The marked position stays in sync with the A/B player.
