# 76 — Choose the bitrate of MP3, Ogg, and Opus files

**Status:** DONE
**Phase:** 3 — Restore pipeline
**Depends on:** 06, 07, 08
**SRS:** §7, §8, §9, §11
**Stack:** §D
**Assigned to:** Agent
**Started:** 2026-12-31 on `lane/bitrates` at base `4e9083e` in `.claygo/wMP` (from `rep/MP-report.md`).
**Outcome:** Done on lane bitrates. The encoders and the bitrate contract stand in `rep/MP-report.md`. MP3 and Opus take 128 and 192 and 256 and 320 kb/s. Ogg Vorbis also takes 500 kb/s as a quality preset shown as about. Defaults read 320 for MP3 and Ogg Vorbis and 256 for Opus. Tests `ticket76_the_bitrate_choices_and_defaults_match_the_contract` and `ticket76_500_is_refused_for_mp3_and_opus_with_a_clear_text` pin the contract. Format tests stand in `ticket76_mp3.rs` and `ticket76_opus.rs` and `ticket76_vorbis.rs` and `encode_formats.rs`. Compare stands in `playback.rs`. The store migration tests pin the saved bitrate and the older database open. The notices gate stands in `tools/tests/test_generate_notices.py` at 21 passed in `rep/MP-report.md`. Red logs stand at `rep/MP-red.txt`. Scope item 8 differs from the code and the SRS. The scope text says the output folder can be the folder of the input. `crates/melomae-core/src/pipeline.rs` refuses equal roots and an output inside the input. FEATURES and SRS section 8 state the same refusal. The reason stands clear. A same folder output risks the input file and same name collisions. Tests `ticket76_bridge_refuses_the_input_folder_for_song_mp3_before_start` and `ticket76_bridge_single_file_root_never_plans_the_input_as_output` pin the refusal. The criterion text stays unchanged. The verify box stays open for the orchestrator. Gate passed 2027-01-01 at `1aaee67`, with the GPU and parity tests on the RTX 3060. GitHub run 53115608398 passed on Windows and Linux at `397e875`.

## Goal

The user can choose MP3, Ogg Vorbis, or Opus as the output format, and the bitrate of the file. Every tag and picture of the source goes with it.

## Blocking inputs

- None. The owner decided on 2026-12-31 that MP3 output and a bitrate choice for each lossy format are part of the MVP. The owner uses them often, and users of audio tools expect a format and a quality choice.

## Scope

1. Add two formats: MP3, and Vorbis in Ogg. Both write 44.1 kHz. Opus stays at 48 kHz.
2. Add a bitrate choice of 128, 192, 256, and 320 kb/s for MP3, Ogg, and Opus. Ogg also offers 500 kb/s, the top quality of the Vorbis encoder. MP3 and Ogg start at 320. Opus starts at 256, as before. FLAC and WAV have no bitrate choice.
3. Remember the bitrate for each format. A job keeps the format and the bitrate that it started with, also after a stop or a retry.
4. Compile the encoders from source into the app on Windows and Linux. The app loads no extra library and needs no download.
5. Write each file so that a player keeps the exact length.
6. Write tags and all pictures with the same rules as the other formats. Report each field that a format cannot hold. Write the provenance field.
7. Support the formats and the bitrates in the app settings, the Restore screen, the first run, History, Compare, the queue, and the command line tool.
8. Keep the input safe. An MP3 input with an MP3 output has the same file name, so the output folder can be the folder of the input.
9. Add the encoders to the third-party notices and to the license gate.
10. Update SRS §7 and §8, the stack document, `README.md`, `FEATURES.md`, and `INSTALLING.md` where they list the formats.

## Out of scope

- A free number for the bitrate, and an expert menu for the encoders.
- AAC in M4A. The common free encoder has a license that does not fit GPL-3.0-only.

## Test-first plan

Write one failing test for each item: the format, the bitrate, and the sample rate of the file, the exact length after decode, the tags and pictures after a round trip, the provenance field, the stored bitrate of each format, the bitrate of a resumed job, the input that stays unchanged when the folders are the same, and a cancel in the middle of an encode.

## Acceptance criteria

- [x] An independent decoder reads each format at each bitrate, with the exact number of samples of the source. Opus always runs at 48 kHz, so its length is rounded up to the next 48 kHz sample.
- [x] The decoded file is aligned with the restored audio to the sample.
- [x] The mean bitrate of a music fixture is within 10 percent of the choice, or the report states why the encoder needs less. The report states the reason: Ogg Vorbis is variable bitrate quality mode, and its choices are shown as approximate (about 128 to 500 kb/s). The measured real-music table is in the report.
- [x] Every tag and picture of the fixtures survives, or the job report names it.
- [x] No setting makes Melomae change, replace, or delete an input file.
- [x] A stopped job continues with its own format and bitrate, and a cancel leaves no partial file.
- [x] Compare plays each format in step with its source.
- [x] A database of an older version opens with its settings unchanged.
- [x] The license gate passes, and the notices name each encoder with its full license text.

## Verify

```powershell
cargo test --workspace
pnpm test
python tools/cargo_deny.py check
python tools/generate_notices.py --check
python tasks/validate_board.py
```
