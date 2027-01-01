# 72 — Build the Broken Strings landing page

**Status:** DONE
**Phase:** 5 — Packaging and release
**Depends on:** —
**SRS:** §1.3, §1.4, §1.5
**Stack:** §I, §J
**Assigned to:** Agent
**Started:** 2026-12-31 on `lane/web` at base `08bf888ec763b9c36aa63ac43f9c6cf4708896d4`.
**Outcome:** DONE in the lane. The lane commit adds `web/` (one HTML file, one CSS file, one script, the Texturina font with its OFL licence, a favicon, and a 1200 x 630 share picture), the dispatch-only deploy workflow, and `tools/tests/test_web.py`. The orchestrator runs the full gate and closes the ticket. Records addendum: `rep/WEB-report.md` records the lane viewed all four renders at 1280 px and 390 px in both switch positions. The web test read 9 passed in that report. The red log stands at `rep/72-red.txt`. The font licence file stands at `web/fonts/OFL.txt`. The workflow triggers on workflow_dispatch only. Gate passed 2027-01-01 at `1aaee67`, with the GPU and parity tests on the RTX 3060. GitHub run 53115608398 passed on Windows and Linux at `397e875`.

## Goal

Ship the owner-approved "Broken Strings" design as a static landing page that works under `/melomae/`, with no build step and no request to another host at load.

## Evidence

- The owner chose the design "The Broken Strings". The approved file is `.claygo/pitch-landing/project/Strings.dc.html`. The pictures beside it show the page at 1280 px and 390 px.
- The owner rulings of 2026-12-31 bind the page: the bard theme, the approved words, no hedging, and no banned word for the output.
- The house scene in the approved file carries the current bard: white cape and feather, red shirt, sleeves, and hat. The princess wears a pink dress, brown hair, and a crown.

## Scope

1. One HTML file, one CSS file, and one small script in `web/`. No framework and no build step. The DC holes become plain HTML.
2. Without JavaScript the page shows all content. The switch and the strings work with mouse, touch, and keyboard. A string plays its note. The broken strings stay silent until the switch says `Restrung`. Nothing plays before a press. Reduced motion stops movement.
3. Texturina served from `web/fonts/` with its OFL licence file. Title, description, icon, and a 1200 x 630 share picture from the hero.
4. Every link is relative or points at the GitHub repository. The site works under `/melomae/`.
5. `.github/workflows/deploy-web.yml` after the Kvellum workflow, with the same pinned actions. It runs only by `workflow_dispatch`. Nobody enables GitHub Pages in this ticket and nobody runs the workflow.
6. A fast test in `tools/tests/test_web.py`: each local link and file exists, no load leaves the host, and no banned word appears.

## Out of scope

- Any change in `src`, `src-tauri`, or `crates`.
- A release. The download button points at the releases page until a release exists.

## Test-first plan

`tools/tests/test_web.py` failed first with 9 failures on the missing `web/` files. The red log is `.claygo/rep/72-red.txt`.

## Acceptance criteria

- [x] The page matches the approved pictures at 1280 px and 390 px in both switch positions. The lane viewed all four renders.
- [x] The new tests failed first for the missing page, then passed (9 passed).
- [x] Loads stay on the host. The font and its OFL licence ship in `web/fonts/`.
- [x] The workflow runs only by `workflow_dispatch`.
- [x] `pnpm verify` passes.

## Verify

```powershell
uv run --project tools pytest tools/tests/test_web.py
pnpm verify
```

## Most likely wrong

Pixel equality in a browser other than the Edge build used for the lane screenshots. Font rendering can shift line breaks in the panel rows.
