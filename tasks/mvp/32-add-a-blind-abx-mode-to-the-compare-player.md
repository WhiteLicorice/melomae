# 32 — Add a blind ABX mode to the compare player

**Status:** TODO
**Phase:** 4 — Desktop UI
**Depends on:** 23
**SRS:** §10
**Stack:** §H
**Assigned to:** Agent
**Started:** 2026-12-31
**Outcome:** Lane BP complete on `lane/blind-page`. Added blind ABX UI, key separation (`A`/`B`/`X` listen, `1`/`2` answer, `M` start outside blind mode), unmounted version/format/offset/loudness/Generated detail elements during blind trials, disabled checked equal-loudness switch, neutral `Trial N recorded` chip, result panel with proposal sentences (`A result this good by guessing alone is unlikely.` for `p < 0.05`), zero-trial panel (`No trials completed` with no p-value), focus restoration across blind mode transitions, and `compareLastRevisionRef` reset on leave/open. Red run saved in `rep/32-bp-red.txt`. Narrow tests pass (46/46 in `CompareScreen.test.tsx` and `a11y-scan.test.tsx`), `pnpm typecheck` passes, `pnpm lint` passes (0 errors, 1 pre-existing warning in `QueueScreen.tsx`), and `vite build` passes. Headless Edge preview screenshots captured (light, dark, 1100x720, 800x600, 400x300). Waiting for lane BR SHA to merge, build `tPC`, and run `tests/e2e/blind.mjs` with a silent file. Measured switch time belongs to lane BR.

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

- [ ] `Outcome` records the measured switch time in blind mode.
- [ ] The new tests failed first for the expected reason.
- [ ] `pnpm verify` passes.

## Verify

```powershell
cargo test -p melomae-core playback
pnpm test
pnpm verify
```
