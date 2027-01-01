# 19 — Build the app shell, theme, settings, and E2E harness

**Status:** DONE
**Phase:** 4 — Desktop UI
**Depends on:** 18, 39
**SRS:** §2, §6, §7
**Stack:** §A, §I
**Assigned to:** Agent
**Started:** 2026-12-30
**Outcome:** Complete on Windows. Shared app base added at `28815804646ccd3e0d365ec43a5aba537af0afc0` (`AppStateProvider`, `useApp`, route screens under `src/screens/`, `src/styles/shared.css`, `StatusChip`, `SegmentedControl`, `ProgressBar`, `ConfirmDialog`). Base and provider fixes landed at `b4825b66e6367f3f32ea3e687868ee8416f62579` (keep live run on refused start, rAF event batching with sync end flush, per-list errors and loaded flags, stale reply guard, remove `attachAll`), `0f37a5680be947ae03390736dbeef4fc7a8c031e` (sticky `fallbackMessage` on `TrackedStream`), and `0b4b00a3a1c886a8e9667b3b44c906754e9e9f55` (wrap non-`CommandError` load/refresh rejections via `toCommandError`, read jobs/triage after first load, re-read all when attach returns `null`). Settings redesigned at `ad4107444d94438e88a73a83183af56e811da3e8` and polished at `5bc65f9e7c005807e4176d32621ab756c756216e` with single-line rows, title-row save status, segmented controls for format and device (GPU disabled with `No GPU` chip), `Model` row with inline `Details` left of concise status (`Ready`, `Missing`, `Wrong file`) and full-width expanded text, uniform 32 px visible box heights with 44 px hit areas, secondary `Save folder` button active only when dirty (Enter saves, Esc restores), `Equal loudness when comparing`, and `Restore by default` tooltip `"When off, Melomae only converts the file."`. `HelpTip` stays open across the 6 px pointer gap (150 ms grace delay, WCAG 1.4.13) and toggles closed on a second click while focused. Built-app E2E (`src-tauri/tauri.e2e.conf.json`, isolated `e2e-data` folder) passed with real app data folders unchanged. Settings has `hasVerticalScroll: false` at both `1100x720` (`720/720`) and `800x600` (`600/600`) in light and dark. Hit-area check across 13 Settings controls reports 0 undersized (44 to 46 px tall), 0 overlaps, and `boxHeights: [32]`. Focus rings (`2px solid`, `2px` offset) verified for sidebar, input, button, segmented radio, and switch in both themes. Both tooltips at `400x300` stay inside an 8 px margin. Output format `opus` persisted across a full restart (`ariaChecked: "true"`, meta `"Ogg, 48 kHz, 256 kb/s"`). Linux WebKitGTK theme check is open because WSL returned an error on this machine. CI needs `tauri-driver 2.2.0`, matching `msedgedriver` (Windows) or `WebKitWebDriver` plus `xvfb` (Linux), an E2E binary built with `src-tauri/tauri.e2e.conf.json`, and `pnpm test:e2e` as a separate job outside `pnpm verify`. Records addendum: the contrast record stands here now. The base tokens measure at 5.64 to 1 or higher in `rep/AX2-report.md`. The measured pairs in that report read from 5.64 to 1 to 16.52 to 1 in light and dark. The built app scans read 86 scans with 0 serious or critical findings in `rep/AX2-report.md`. The Linux theme box stays open. The Linux e2e jobs in GitHub run 53064303886 passed in `rep/RC-report.md`. No separate Linux theme reading stands in that run. Gate passed 2027-01-01 at `1aaee67`, with the GPU and parity tests on the RTX 3060. GitHub run 53115608398 passed on Windows and Linux at `397e875`.

## Goal

Give the app its navigation, theme, settings screen, and an end-to-end test harness that drives the real built app.

## Evidence

The impeccable audit of 2026-11-11 at `master` `0220b19` read the starter stylesheet that this task replaces:

- `src/App.css:89-92` sets `outline: none` on every input and button. The file has no `:focus` or `:focus-visible` rule.
- `src/App.css:51`: the link color `#646cff` computes to 3.79:1 on the light background `#f6f6f6` and to 3.27:1 on the dark background `#2f2f2f`. WCAG 2.2 AA needs 4.5:1. The dark block at `:98-116` changes only the hover color.
- `src/App.css:66` and `:74`: a control has a transparent border and a weak shadow. Its edge is below 3:1.
- The file has no `color-scheme` property and no `prefers-reduced-motion` block.
- `src-tauri/tauri.conf.json:13-18`: the window is 800 x 600 with no minimum size and no background color.
- `src/main.tsx:5-9`: the root render has no error boundary. A render error leaves a blank window.

The ratios are computed from the declared colors. Nobody measured a rendered pixel.

`tasks/ux/interface-proposal.md` sections 2, 3.6, and 8 propose the frame, the Settings sections, and the keyboard contract. Read its MVP ruling first. The ruling wins over the section.

## Scope

1. A sidebar with Restore, Queue, History, and Settings. The sidebar is a named `nav` landmark, the active item has `aria-current="page"`, and a skip link to the main content is the first focusable element.
2. Light and dark themes that follow the OS setting. Every text pair meets WCAG 2.2 AA contrast.
3. Full keyboard navigation with a visible focus ring.
4. Settings: default output folder, output format (default FLAC), restore default (on), device (Auto), and volume matching (on).
5. An E2E harness with tauri-driver and WebdriverIO on Windows and Linux. Confirm current tauri-driver support at execution time.
6. Replace the starter stylesheet with the tokens from `DESIGN.md` (task 39). Remove the `outline: none` rule. Every control gets one `:focus-visible` ring.
7. Every control edge, the focus ring, and the progress track reach 3:1 against the adjacent color. A status never uses color alone. It has a text label.
8. Set `color-scheme: light dark` on `:root`, and set the window background color. Confirm at execution time that Linux WebKitGTK reports the OS theme. This behavior is inferred and not confirmed.
9. Set the window to 1100 x 720 by default, with `minWidth` 800 and `minHeight` 600. The shell works at the minimum size and at 200% zoom. The sidebar has one fixed width and does not collapse.
10. Follow the reduced-motion policy in `DESIGN.md`: no movement, and state changes still show.
11. Put an error boundary around the app: a plain message, a Reload action, and a detail that the user can copy.
12. Settings shows the device state and the model state.
13. The theme follows the OS only. If the Linux check of item 8 fails, record it in `Outcome` and promote B-051.

## Out of scope

- The feature screens (tasks 20 to 25)

## Test-first plan

1. Vitest component tests: a settings change persists through the bridge.
2. One E2E test launches the built app, opens Settings, and changes the output format.
3. A test reads the stylesheet and fails when an `outline: none` rule exists with no `:focus-visible` rule. jsdom does not apply the stylesheet, so the E2E test also reads the computed outline of a focused control in the built app.
4. A component test checks the `nav` landmark, `aria-current`, and that the skip link takes the first Tab.
5. A component test throws in a child and sees the error boundary message and the Reload action.
6. The E2E test runs at the minimum window size.

Run the tests. They fail because the shell does not exist.

## Acceptance criteria

- [x] The E2E test passes against the built app, not the dev server.
- [x] `Outcome` records a contrast check for both themes.
- [x] A focused control shows a ring in the built app, in both themes.
- [x] The window cannot go below the minimum size, and no text clips there at 200% zoom.
- [ ] `Outcome` records the Linux theme check.
- [x] The new tests failed first for the expected reason.
- [x] `pnpm verify` passes.

## Verify

```powershell
pnpm test:e2e
pnpm verify
```

### Updating the pinned Edge WebDriver (Windows)

When WebView2 updates automatically, `pnpm test:e2e` stops before launch and prints the mismatched major versions.

1. Read the installed WebView2 version from the error message (or registry `HKLM\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}` value `pv`).
2. Download `https://msedgedriver.microsoft.com/<version>/edgedriver_win64.zip` and compute its SHA-256 hash.
3. Update `VERSION` and `EXPECTED_SHA256` in `tools/fetch_e2e_drivers.py` and `PINNED_EDGE_DRIVER_VERSION` in `tests/e2e/run.mjs`.
4. Run `python tools/fetch_e2e_drivers.py` and then run `pnpm test:e2e`.
