# 40 — Add an accessibility gate to the UI tests

**Status:** DONE
**Phase:** 4 — Desktop UI
**Depends on:** 19
**SRS:** §3
**Stack:** §A, §I
**Assigned to:** Agent
**Started:** 2026-12-31
**Outcome:** DONE on `lane/a11y-screens` (lane AX2). Both the component gate and the built-app accessibility gate pass across all merged screens. Gate passed 2027-01-01 at `1aaee67`, with the GPU and parity tests on the RTX 3060. GitHub run 53115608398 passed on Windows and Linux at `397e875`.

Package pick (confirmed live on registry.npmjs.org on 2026-12-31): `axe-core` 4.14.1, MPL-2.0, released 2026-11-16. `vitest-axe` 0.1.0, MIT, released 2022-10-21, peer `vitest >=0.16.0`, tested against vitest 0.17: too old for Vitest 5.0.1. `@axe-core/webdriverio` 4.14.1, MPL-2.0, released 2026-11-24, peer `webdriverio ^5 || ^6 || ^7 || ^8 || ^9`: does not declare WebdriverIO 10.2.0. Pick: exact `axe-core` 4.14.1 devDependency with one helper per test layer.

Component gate: `src/test/a11y.ts` exports `scanScreen`, which fails on an empty page, on serious and critical findings, and on `landmark-*` structure findings, and prints the rule, element, and reason. `JSDOM_UNCHECKED_RULES` records `color-contrast` and `target-size`, which need layout and are checked by the built-app E2E scan. `src/test/a11y.test.tsx` proves the scan fails a nameless button (`button-name`), an image with no alt text (`image-alt`), two main landmarks (`landmark-no-duplicate-main`), an invalid role (`aria-roles`), and an empty page. `src/screens/a11y-scan.test.tsx` scans all merged screens and states: shell and all 4 destinations, Restore (empty, list with 5 verdicts, scan in progress, error, row Details open), Queue (empty, active, mixed, Cancel all dialog open), First run (steps 1 to 3 and failed speed test), GPU setup (not set up, download in progress, no NVIDIA GPU, failed), Settings (ready, tooltip open, save error, model Details open), About (before and after NVIDIA acceptance), History, the Loading page, the first-load error state, and an open `ConfirmDialog`. `pnpm verify` runs the component scan through its `vitest run` step.

E2E gate: `pnpm test:e2e:a11y` runs `tests/e2e/a11y.mjs`, and `pnpm test:e2e` runs `tests/e2e/run.mjs` and then `tests/e2e/a11y.mjs`. It supports `E2E_A11Y_PART=shell|work|all` so two isolated runs can execute in parallel with separate binaries, ports, and `e2e-data` folders. The built-app scan needs a desktop session, so it stays in `pnpm test:e2e` rather than `pnpm verify`.

Built-app scan results (confirmed on rebuilt `tFR-e2e/debug/melomae.exe`): 86 scans passed with 0 serious, critical, or landmark violations (60 in `shell`, 26 in `work`), with `color-contrast` and `target-size` enabled on every scan. Coverage in both themes at 1100x720, 800x600, and 400x300 (800x600 at 200% zoom): First run steps 1 to 3 (step 3 with failed speed test), Restore empty/list/Details, Queue empty/mixed-active/Cancel all dialog, History, Settings, About, and GPU setup, plus Settings tooltip (1100x720 and 400x300), Settings save error (1100x720), and Queue mixed done+cancelled (1100x720). All four built-app failure probes failed red as expected: empty page (`empty`), broken label (`button-name`), broken contrast (`color-contrast`), and broken role (`aria-roles`).

Fault found and fixed: `.restore-output-btn` in `src/screens/RestoreScreen.tsx:1804` had visible text `Output: <dir>` with `aria-label="Output folder: <full path>"`, which failed `label-content-name-mismatch` (WCAG 2.5.3, serious) in `work` scans (`rep/AX2-work-red.txt`). Changed `aria-label` to `` `${outputFolderLabel}, ${outputFolder}` `` so the accessible name begins with the exact visible text while keeping the full path. Updated `src/screens/RestoreScreen.test.tsx`. Rebuilt the app and confirmed all 86 scans pass.

Keyboard-only E2E journey (confirmed green): real Tab, Shift+Tab, Enter, Escape, ArrowLeft, ArrowRight, and Space keys pass skip link, all 4 sidebar destinations, all Settings controls (including focus retention during save on Output format, Device, Restore by default, and Equal loudness), About and GPU setup `Back to Settings`, and no-trap exit from Settings. Focus stayed visible with a 2 px outline at 2 px offset and never fell to `document.body`. Both the Restore list and the Queue list have exactly 1 tab stop (`tabindex="0"` count is 1).

Red first: `.claygo/rep/40-red.txt` (no scan module), `.claygo/rep/40-red-e2e-contrast.txt` (E2E contrast probe), `.claygo/rep/AX2-empty-red.txt` (empty page check passed silently before the guard), and `.claygo/rep/AX2-work-red.txt` (`label-content-name-mismatch` on `.restore-output-btn`). Records addendum: the built app scans read 86 scans passed with 0 serious or critical findings in `rep/AX2-report.md`. The count splits as 60 shell scans and 26 work scans. Red logs stand at `rep/40-red.txt` and `rep/AX2-work-red.txt`. The component scan stands in `src/screens/a11y-scan.test.tsx`.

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
- [x] `pnpm verify` runs the component scan. The built-app scan needs a desktop session, so it stays in `pnpm test:e2e`.
- [x] The new tests failed first for the expected reason.

## Verify

```powershell
pnpm test
pnpm test:e2e
pnpm verify
```
