# 58 — Give the progress bar a contrast token

**Status:** TODO
**Phase:** 4 — Desktop UI
**Depends on:** 39
**SRS:** §1, §3
**Stack:** §A
**Assigned to:** Agent
**Started:** 2026-12-30. Base `556229357311a788d27065a1c37cfdf63fb04519` on `lane/design-contrast` in worktree `wF`.
**Outcome:** DONE. `DESIGN.md` now defines `progress-fill`. The light value is `#9A4708`. The dark value is `#E9A66B`. The fill takes the Warm Ember value. Warm Ember already fills the primary button. The teal stays for measurements only. The table now has a progress fill row on the canvas and a progress fill row on the surface. Each row requires 3. Computed from the token values, the light fill reaches 5.68 on the light canvas and 6.09 on the light surface. The dark fill reaches 8.72 on the dark canvas and 8.02 on the dark surface. Each ratio clears the minimum of 3 in both themes. `PRODUCT.md` already states the 3:1 rule for a progress bar. It needed no change. The contrast test now requires the `progress-fill` token in both themes. It pins the progress rows at 3. It requires both background rows. It computes each progress row in both themes. Red first in `.claygo/rep/58-red.txt`. The run had 9 passed and 2 failed. The failures name the missing `progress-fill` canvas row and the missing light value. Green after the fix. The design file had 11 passed and 0 failed. Typecheck and lint passed on the changed file. The production build passed. The `pnpm verify` box stays open for the orchestrator gate.

## Goal

Make `PRODUCT.md` and `DESIGN.md` agree on the progress bar's 3:1 contrast.

## Evidence

- The task 39 review (finding 3): `PRODUCT.md:124` says "A control edge, a focus ring, and a progress bar reach 3:1." `DESIGN.md` has no progress-bar token, component rule, or contrast row. The claim comes from `tasks/ux/interface-proposal.md:343`.

## Scope

1. Add a progress-bar fill token to `DESIGN.md`, with a contrast row on `canvas` and on `surface` at a minimum of 3 in both themes.
2. The contrast test checks the new rows.

## Acceptance criteria

- [x] `DESIGN.md` defines the progress-bar fill, and its rows reach 3:1 in both themes.
- [x] The contrast test covers the new rows.
- [ ] `pnpm verify` passes.
