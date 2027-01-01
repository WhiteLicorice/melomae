# 32 — Add a blind ABX mode to the compare player

**Status:** DONE
**Phase:** 4 — Desktop UI
**Depends on:** 23
**SRS:** §10
**Stack:** §H
**Assigned to:** Agent
**Started:** 2026-12-31
**Outcome:** Lane BR (bridge): the blind commands run in the bridge and keep the secret. The slot mapping and the per-trial X slot are drawn at session start and per trial from a seedable source (`fastrand`, already in the lock file). The state view masks the version, the gains, and the loudness in a blind session. The volume match is on for the session and the stored setting is not written. Nothing is saved to the history. Measured switch time in blind mode, from `compare_blind_switch_stays_under_50_ms` in a debug build on this machine: select 3.4 µs, answer 6 µs. Both sit far under the 50 ms target of SRS §12.5. The switch itself is the core session version swap at the same position, as in ticket 23. The p-value checks: 9 of 10 gives 0.0107, 5 of 10 gives 0.623, 0 of 5 gives 1, and 1,000 trials stay finite. Lane BP (page): added blind ABX UI, key separation (`A`/`B`/`X` listen, `1`/`2` answer, `M` start outside blind mode), unmounted version/format/offset/loudness/Generated detail elements during blind trials, disabled checked equal-loudness switch, neutral `Trial N recorded` chip, result panel with proposal sentences (`A result this good by guessing alone is unlikely.` for `p < 0.05`), zero-trial panel (`No trials completed` with no p-value), focus restoration across blind mode transitions, `compareLastRevisionRef` reset on leave/open, and optional `pValue != null` guard. Red run saved in `rep/32-bp-red.txt`. Merged lane BR at `7b042c8` (contract) and this merge (behavior), built `tPC/debug/melomae.exe` with `tauri.e2e.conf.json`, and passed `tests/e2e/blind.mjs` (silent WAV: start via `M`, listen `A`/`B`/`X`, 5 trials, reload at Trial 6, leak scan, result, zero trials, leave/return, history unchanged 1 -> 1, real-app light/dark screenshots) and `tests/e2e/compare.mjs`. R76 findings F1 and F2 are no leak: the switch crossfade is linear on aligned samples, so a listener hears only the true difference between the versions. Records addendum: the 3.4 µs and 6 µs values count bridge command times from test `compare_blind_switch_stays_under_50_ms`. The audio path switch uses the same session swap as ticket 23. Ticket 23 recorded 9.9 ms on a real device in `rep/RC-report.md`. No blind audio switch measurement stands apart from that value. Gate passed 2027-01-01 at `1aaee67`, with the GPU and parity tests on the RTX 3060. GitHub run 53115608398 passed on Windows and Linux at `397e875`.

## Goal

Let the user test whether they can hear the restoration, without knowing which version plays.

## Scope

1. Add a blind mode to the task 23 player per SRS §10.6 and §10.7.
2. Hide the labels and the gain offset during the trials. Remove them from the page during a trial. A label that is only invisible still reaches a screen reader, and then the test is not blind.
3. Choose X with a random source that the test can seed.
4. After the user ends the session, show the correct count, the trial count, and the one-sided binomial p-value with p = 0.5.
5. The A, B, and X switch keeps the playback position and takes 50 ms or less (SRS §12.5).
6. A session that ends with zero trials shows "No trials completed" and no p-value.

`tasks/ux/interface-proposal.md` section 3.4 proposes the trial strip and the result copy. Read its MVP ruling first. The ruling wins over the section.

## Out of scope

- Saving ABX results to the history

## Test-first plan

1. With a fixed seed, the X sequence is reproducible.
2. The p-value function matches known values: 9 of 10 gives about 0.0107, and 5 of 10 gives about 0.623.
3. Volume matching stays on in blind mode, and the toggle is disabled.
4. A component test runs three trials and checks the result screen.
5. During a trial, a component test reads the accessible name of every element and finds no version identity and no gain offset.
6. A component test ends a session at zero trials and finds no p-value.
7. An axe scan of the screen passes with the shared scan helper (task 40): each screen adds its own scan.

Run the tests. They fail because the mode does not exist.

## Acceptance criteria

- [x] `Outcome` records the measured switch time in blind mode.
- [x] The new tests failed first for the expected reason.
- [x] `pnpm verify` passes.

## Verify

```powershell
cargo test -p melomae-core playback
pnpm test
pnpm verify
```
