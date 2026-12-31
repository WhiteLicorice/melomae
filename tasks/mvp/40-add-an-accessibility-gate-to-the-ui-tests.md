# 40 — Add an accessibility gate to the UI tests

**Status:** TODO
**Phase:** 4 — Desktop UI
**Depends on:** 19
**SRS:** §3
**Stack:** §A, §I
**Assigned to:** Agent
**Started:** 2026-12-31
**Outcome:** DONE for the component gate and built-app scan. Keyboard-only E2E has one open step in lane U files.

Package pick (confirmed live on registry.npmjs.org on 2026-12-31): `axe-core` 4.14.1, MPL-2.0, released 2026-11-16. `vitest-axe` 0.1.0, MIT, released 2022-10-21, peer `vitest >=0.16.0`, tested against vitest 0.17: too old for Vitest 5.0.1. `@axe-core/webdriverio` 4.14.1, MPL-2.0, released 2026-11-24, peer `webdriverio ^5 || ^6 || ^7 || ^8 || ^9`: does not declare WebdriverIO 10.2.0. Pick: exact `axe-core` 4.14.1 devDependency with one helper per test layer.

Component gate: `src/test/a11y.ts` exports `scanScreen`, which runs axe in jsdom, fails on serious and critical findings and on `landmark-*` structure findings, and prints the rule, element, and reason. `JSDOM_UNCHECKED_RULES` records `color-contrast` and `target-size`, which need layout and are checked by the E2E scan. `src/test/a11y.test.tsx` proves the scan fails a nameless button (`button-name`), an image with no alt text (`image-alt`), and two main landmarks (`landmark-no-duplicate-main`), and passes clean markup. `src/screens/a11y-scan.test.tsx` scans the shell, each destination, Settings with a tooltip open, Settings with a save error shown, the first-load error state, and an open confirm dialog inside the shell. `pnpm verify` runs this component scan through its existing `vitest run` step. E2E scan: `pnpm test:e2e:a11y` runs `tests/e2e/a11y.mjs`; `pnpm test:e2e` now runs `tests/e2e/run.mjs` and then `tests/e2e/a11y.mjs`. No release check or CI workflow calls the E2E harness today, and `pnpm verify` stays independent of a desktop session.

Built-app scan (confirmed, `tests/e2e/a11y.mjs` against `tAX/debug/melomae.exe` built with `tauri.e2e.conf.json`): 30 scans passed with 0 serious, critical, or landmark violations. Coverage: Restore, Queue, History, Settings in light and dark at 1100x720, 800x600, and 400x300 (800x600 at 200% zoom), Settings with a tooltip open at 1100x720 and 400x300 in both themes, and Settings with a save error shown in both themes. `color-contrast` and `target-size` were enabled and checked in every scan. The contrast probe failed the scan with `color-contrast` (1:1 probe was incomplete, so the probe uses 30/30 on 0/0). Confirm dialog open is covered by the component scan because the built app has no confirm dialog trigger yet.

Keyboard-only E2E (`tests/e2e/a11y.mjs`): confirmed by real Tab, Shift+Tab, Enter, Escape, ArrowLeft, ArrowRight, and Space keys that the skip link reaches main content, and Restore, Queue, History, and Settings are each reached from the sidebar with focus rings visible at each stop. Tooltips on Settings open on focus and on Enter, and close on Escape. Open step: pressing ArrowRight on the focused output format radio changes FLAC to WAV and saves, then focus falls to `document.body` because `isSaving` disables the focused radio in `src/components/SegmentedControl.tsx` from `src/screens/SettingsScreen.tsx:236` and `:290`. The same pattern is on switches at `:268` and `:347`. Lane AX does not edit lane U files. Sent to lane U (`melomae-exec-u3` was not found by herdr). The remaining Settings controls and the exit-from-Settings trap check are not yet reached by the run.

Red first: `.claygo/rep/40-red.txt` shows the component tests fail because no scan module exists. `.claygo/rep/40-red-e2e-contrast.txt` shows the E2E contrast probe failing because the scan does not report `color-contrast`. Green component run: 2 files, 11 tests passed. Green E2E scan: 30 scans, 0 violations. `tsc --noEmit`, `eslint .`, `python tasks/validate_board.py`, `python tools/generate_notices.py --check`, and `python tools/cargo_deny.py check licenses` pass. `pnpm verify` left to the orchestrator.

Test-first plan lines added to tickets 21, 23, 24, 25, 32, and 42: each screen adds its own axe scan.

## Goal

Make the gate fail when a screen ships an unlabeled control, a missing landmark, or a missing role.

## Evidence

- `src/App.test.tsx:6-13` is the only UI test. It queries one heading.
- `package.json:7-16` has no accessibility script.
- Task 19 adds the E2E harness and records a manual contrast check. A contrast record does not find a missing label or role.
- The impeccable audit of 2026-11-11 at `master` `0220b19` named this gap.

## Scope

1. Add an axe scan to the Vitest component tests. The candidate is `vitest-axe`. Confirm its support for the installed Vitest version at execution time. Record the pick.
2. Add an axe scan to the E2E harness of task 19. The candidate is `@axe-core/webdriverio`. Confirm it at execution time.
3. Fail on serious and critical violations.
4. Scan the shell and the Settings screen now.
5. Add one line to the test-first plan of tasks 21, 23, 24, 25, and 32: each screen adds its own scan.
6. Add one keyboard-only E2E run that reaches each sidebar destination.

## Out of scope

- A manual screen-reader test
- The screens of tasks 21 to 25

## Test-first plan

1. A component test renders a button with no accessible name and expects the scan to report it.
2. The shell scan runs. Record its result before any fix.

Run the tests. They fail because no scan exists.

## Acceptance criteria

- [x] A deliberately unlabeled button fails the component scan.
- [x] The shell and Settings pass the scan in the built app.
- [ ] `pnpm verify` runs both scans.
- [x] The new tests failed first for the expected reason.

## Verify

```powershell
pnpm test
pnpm test:e2e
pnpm verify
```
