# 58 — Give the progress bar a contrast token

**Status:** TODO
**Phase:** 4 — Desktop UI
**Depends on:** 39
**SRS:** §1, §3
**Stack:** §A
**Assigned to:** Agent
**Started:** 2026-12-30. Base `556229357311a788d27065a1c37cfdf63fb04519` on `lane/design-contrast` in worktree `wF`.
**Outcome:** DONE. `DESIGN.md` now defines `progress-fill`. The light value is `#9A4708`. The dark value is `#E9A66B`. The fill takes the Warm Ember value. Warm Ember already fills the primary button. The teal stays for measurements only. The table now has a progress fill row on the canvas and a progress fill row on the surface. Each row requires 3. Computed from the token values, the light fill reaches 5.68 on the light canvas and 6.09 on the light surface. The dark fill reaches 8.72 on the dark canvas and 8.02 on the dark surface. Each ratio clears the minimum of 3 in both themes. `PRODUCT.md` already states the 3:1 rule for a progress bar. It needed no change. The contrast test now requires the `progress-fill` token in both themes. It pins the progress rows at 3. It requires both background rows. It computes each progress row in both themes. Red first in `.claygo/rep/58-red.txt`. The run had 9 passed and 2 failed. The failures name the missing `progress-fill` canvas row and the missing light value. Green after the fix. The design file had 11 passed and 0 failed. Typecheck and lint passed on the changed file. The production build passed. The `pnpm verify` box stays open for the orchestrator gate.
**Outcome, fix round 1:** DONE 2026-12-30. This round supersedes the values and ratios in the first outcome. The owner wrote on 2026-12-30: "Separate color is warranted since a progress bar on top of an action button that's same color doesn't look nice." The fill now uses olive bronze. The light value is `#4B4A1E`. The dark value is `#E3DCAC`. Computed from the token values, the light fill reaches 8.11 on the light canvas and 8.70 on the light surface. The dark fill reaches 13.00 on the dark canvas and 11.96 on the dark surface. Each ratio clears the minimum of 3. Against the accent, the light fill reaches 1.43 and the dark fill reaches 1.49. No color reaches 3:1 against the dark accent and the dark surface at the same time. The dark surface needs a luminance of at least 0.1394. The dark accent allows a luminance of at most 0.1189. No luminance meets both bounds. In light, only a luminance of at most 0.0046 reaches 3:1 against the accent and both light backgrounds. The Components rule now puts the fill inside a surface track with a 1 px `control-edge` outline. The fill never touches an accent fill directly. The percent text and the track shape carry the state with the color. Lightness separates the fill from the accent by 1.43 in light and by 1.49 in dark. Hue never carries the state alone. Candidate A walnut chestnut used `#4A2C17` and `#E0BE8F`. Its ratios were 11.20 and 12.01 in light and 1.97 against the light accent. Its dark ratios were 10.27 and 9.45 and 1.18 against the dark accent. Candidate B olive bronze is the committed color. Its ratios stand in the paragraph above. Candidate C smoked plum used `#5C2E3E` and `#EFC3D4`. Its ratios were 9.73 and 10.43 in light and 1.71 against the light accent. Its dark ratios were 11.56 and 10.63 and 1.33 against the dark accent. The candidate page is `.claygo/rep/58-progress/index.html`. The capture is `.claygo/rep/58-progress/58-progress.png`. Each candidate shows the bar on the canvas and on the surface. Each candidate shows the bar beside a primary button and on top of a primary button. Each candidate also shows the track rule and a grayscale check. The new distinctness test failed first in `.claygo/rep/58-red-2.txt`. The run had 21 passed and 1 failed. The failure reports progress-fill-light equals accent-light. Green after the fix. The design file had 22 passed and 0 failed. Typecheck and lint passed on the changed file. The `pnpm verify` box stays open for the orchestrator gate.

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
