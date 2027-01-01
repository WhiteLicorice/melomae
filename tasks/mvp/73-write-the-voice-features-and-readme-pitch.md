# 73 — Write the voice, features, and README pitch

**Status:** DONE
**Phase:** 5 — Packaging and release
**Depends on:** 72
**SRS:** §1, §11
**Stack:** §I
**Assigned to:** Agent
**Started:** 2026-12-31 on `lane/web` at base `08bf888ec763b9c36aa63ac43f9c6cf4708896d4`.
**Outcome:** DONE in the lane. `VOICE.md`, `FEATURES.md`, and the rewritten `README.md` are in the lane commit, with the developer parts moved to `CONTRIBUTING.md`. The orchestrator runs the full gate and closes the ticket. Records addendum: the lane counts in the boxes belong to the lane commit in `rep/WEB-report.md`. DOC measured HEAD again after the DOC edits. README holds 336 tokens before the License heading. The aim of 350 or fewer still holds. VOICE holds 867 tokens. Half of 1765 is 882.5 so that aim still holds. FEATURES now states the generated notes in two sentences at line 70. It states the claim once. Gate passed 2027-01-01 at `1aaee67`, with the GPU and parity tests on the RTX 3060. GitHub run 53115608398 passed on Windows and Linux at `397e875`.

## Goal

Give Melomae the public words in the bard voice: a voice contract, a feature narrative that follows one song, and a README that sells in 350 words or fewer before the licence part.

## Evidence

- The model is Kvellum at `D:\Creative Corner\Projects\Software\kvellum`: `README.md`, `FEATURES.md`, `VOICE.md`, and `.github/workflows/deploy-web.yml` (read only).
- `PRODUCT.md` and the SRS win over the voice. The words "lossless", "original quality", "recovered", and "AI" never describe the output.
- `PLAYBOOK.md` section "Screens" binds app screens: labels, status, and errors only. The voice file adds no sentence to a screen.

## Scope

1. `VOICE.md` after the Kvellum structure at half its length or less: the bard voice, surface kinds with tone, before and after samples from real strings in this repository, and house rules. Errors, settings, consent, and legal text stay plain.
2. `README.md`: the hook, one picture from the page, at most six short reasons, install, and links. Developer parts move to `CONTRIBUTING.md` without loss. The licence table and the Apollo attribution stay complete.
3. `FEATURES.md`: follow one song from the folder to the finished file. Each step holds short bullets. Tables cover formats, systems, privacy, and limits. One plain sentence states that the new high notes are generated. Claims rest only on `master` or the reviewed branches `lane/resume-file`, `lane/screens`, `lane/commands`, and `lane/playback`.
4. The humanifier prose linter runs over each file. A writer reads each hit.

## Out of scope

- The compare player, blind mode, and the history screen. None is built yet. The lane report lists them as excluded.
- Any change in `src`, `src-tauri`, or `crates`.

## Test-first plan

Documentation work. The lane ran manual checks instead of a new test: word counts, a verbatim comparison of the moved developer parts and the licence part, a banned word scan, and the prose linter.

## Acceptance criteria

- [x] `README.md` holds 217 words before the licence part (aim: at most 350).
- [x] The developer parts in `CONTRIBUTING.md` match the old `README.md` text word for word. The licence table and Apollo attribution match too.
- [x] `VOICE.md` runs 797 words, under half of the Kvellum file (1765 words).
- [x] `FEATURES.md` states the generated high notes in one sentence, once.
- [x] The prose linter ran over `VOICE.md`, `FEATURES.md`, `README.md`, and `CONTRIBUTING.md`. The lane report lists each hit and its disposition.
- [x] `pnpm verify` passes.

## Verify

```powershell
python tasks/validate_board.py
python tools/tests/test_license_exception.py
pnpm verify
```

## Most likely wrong

A `FEATURES.md` sentence that reads true on a reviewed branch and turns false when that branch merges with changes. The lane report marks each branch-dependent sentence.
