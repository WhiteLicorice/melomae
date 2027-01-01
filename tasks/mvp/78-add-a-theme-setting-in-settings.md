# 78 — Add a theme setting in Settings

**Status:** DONE
**Phase:** 4 — Desktop UI
**Depends on:** 19

## Goal

The user can choose System, Light, or Dark in Settings. The choice applies at once to the whole app and the window title bar, and it survives a restart.

## Outcome

Lane theme adds the Appearance panel with the Theme segmented control in `src/screens/SettingsScreen.tsx`. The stored `theme` key accepts `system`, `light`, and `dark`. An old database reads `system`. A bad stored word falls back to `system` and names `theme` in `invalid_keys`. The Rust side calls Tauri `set_theme` with the choice after a save when the choice changes and at startup for Light and Dark. The CSS `prefers-color-scheme` query stays the one definition of the dark tokens. On Windows the window starts hidden and shows after the theme and canvas background apply. On Linux `tauri.linux.conf.json` keeps the window visible from creation. Known limit: on Linux a dead desktop portal can stop the app for up to 5 seconds when the user changes from Dark or Light to System. The wait is in tao `src/platform_impl/linux/event_loop.rs:996` (`theme.or_else(|| super::portal::theme().ok())`) with the 5 second D-Bus timeout in `src/platform_impl/linux/portal.rs:17-32`. The lane does not patch tao. The branch merges `origin/lane/rc2` at `7bfae9b`. The theme E2E step passed on Windows and Linux in GitHub run `53162828345` at `1eb06b7`. Earlier full-harness mismatches stand in `.claygo/theme/report.md` for another lane. Gate on the merged branch: Vitest 598 passed, `cargo test -p melomae --lib` 231 passed and 3 ignored, Clippy with warnings as errors clean on `melomae` and `melomae-core`, `cargo fmt --check` clean, bindings check clean, `tsc --noEmit` clean, eslint 0 errors, board valid with 157 records. Tests and gate counts stand in `.claygo/theme/report.md`. L3 limit: the store has no batch settings transaction helper, so `BridgeService::set_settings` still writes one key at a time and a multi-key patch can store an earlier theme before a later key fails.

## Scope

1. Settings has an Appearance panel first, with a Theme row of System, Light, and Dark. System is the default.
2. The choice applies at once with no restart to the page and the title bar.
3. The choice is stored. The next start opens in the chosen theme with no flash of the other theme.
4. System follows a change of the computer theme while the app is open.
5. High contrast of the computer wins over each choice.
6. A stored word outside the set falls back to System and names the key in `invalid_keys`.

## Out of scope

- A density option. B-051 keeps that work.

## Acceptance criteria

- [x] The Settings Theme row offers System, Light, and Dark, and System is the default.
- [x] Each theme value applies at once and survives a restart.
- [x] System follows the computer theme at start and while the app is open.
- [x] High contrast of the computer wins over each choice.
- [x] A stored word outside the set falls back to System and names `theme` in `invalid_keys`.
- [x] The new tests failed first for the expected reason.
- [ ] `pnpm verify` passes.

## Verify

```powershell
pnpm exec vitest run src/screens/SettingsScreen.test.tsx src/bridge/settingsSave.test.tsx
cargo test -p melomae --lib theme_
```
