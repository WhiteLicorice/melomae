# B-082 — Tidy the Restore list and hide the browser menu

**Status:** DONE
**Severity:** Release blocker for 0.1.0
**Depends on:** —

## Impact

The owner tested the 0.1.0 installer on 2027-01-02 and found no way to remove a song from the Restore list. A right-click on the list showed the webview menu with Back, Refresh, Save as, Print, and More tools. Finished songs also came back ticked after a restart. The owner called the list part a release blocker.

## Evidence

The owner wrote on 2027-01-02 that a Remove on each row and a red Remove all button next to Restore are needed, with a warning dialog and a tick that clears when a job finishes. The owner also wrote that right-click should show nothing. The two private pictures of the installed app stay outside Git.

At base `def4942`, `src/screens/RestoreScreen.tsx` had no row action, `delete_triage_items` had no command, ticks lived only in `AppStateProvider.tsx`, and `tauri.conf.json` left `browserAcceleratorKeys` at its true default. Tauri 2.13.1 exposes `browser_accelerator_keys` for WebView2, and it exposes no builder or config setting for `AreDefaultContextMenusEnabled`.

## Expected behavior

1. Each row ends with a small Remove button whose accessible name holds the file name. Delete on a focused row does the same. Focus moves to the next row, then the previous row, then Add files.
2. Remove all sits left of Restore with a 20 px gap and uses the danger button. It opens a confirm dialog with the full row count, including rows hidden by a filter. The dialog says the files stay on disk. An empty list shows no Remove all button.
3. Removal deletes only the stored triage row. No file on disk, job row, or history row changes. A removed song that is scanned again starts as a new row with the default tick.
4. A job that ends well clears its row tick one by one, also while another screen is open. Failed and cancelled jobs keep their tick. A finished song starts cleared after a restart.
5. Remove buttons are disabled while a scan runs or a batch start waits. A queued or running job, Resume, and Retry keep working after a remove.
6. The webview shows no browser context menu outside a text field. Browser keys do nothing. Text field menus, Ctrl+C, and the app's own keys still work.

## Why this does not block MVP

It blocks release 0.1.0. The release list cannot be tidied and the webview menu ships without this record.

## Promotion condition

Promoted and finished in `lane/remove` for release 0.1.0.

## Acceptance criteria

- [x] Remove on a row and Delete on a focused row remove the row, with no question, and move focus as named.
- [x] Remove all confirms, cancels cleanly, counts hidden rows, and removes every stored triage row.
- [x] Files on disk stay byte for byte the same and keep their modification time.
- [x] A finished job clears its row tick one by one on any screen. Failed and cancelled jobs keep their tick. A hand tick stays until a restart, and a finished song starts cleared after a restart.
- [x] Remove buttons disable during a scan and a pending start. Running jobs, queued jobs, Resume, and Retry keep working after a remove.
- [x] The webview context menu and browser keys do nothing outside a text field on Windows and Linux.
- [x] `python tasks/validate_board.py` passes.

**Outcome:** Added the `remove_triage_items` command in `src-tauri/src/lib.rs` and `BridgeService::remove_triage_items` in `src-tauri/src/bridge/mod.rs`. It refuses while a scan holds the scan slot and otherwise calls the existing store transaction. The page calls it from a 24 px trash button at the end of each row and from the danger Remove all button and confirm dialog. The selection holder clears removed paths and untick a finished path on each batch progress ending of stage done or skipped. The restart default comes from the job rows: a path is finished when a job row with state done has the same input path and a `created_at` at or after the triage row `scanned_at`, so a re-added row is new. The page installs a context menu and key guard in `src/browserMenuGuard.ts`. `tauri.conf.json` and `tauri.linux.conf.json` set `browserAcceleratorKeys` and `zoomHotkeysEnabled` to false. Tauri 2.13.1 has no `AreDefaultContextMenusEnabled` setting, and turning it off would also remove the text field copy and paste menu, so the page guard keeps the menu only in text fields on both WebView2 and WebKitGTK. Tests: Rust bridge tests cover file safety, restart persistence, scan refusal, running job, queued job with Resume, Retry with its bitrate and verdict, and the mock IPC command. Vitest covers the row action, Delete, focus order, Remove all cancel and confirm with hidden rows, error alert, disabled states, finished default tick, provider removal with a stale list read, one-by-one untick with failed and cancelled kept, and the browser guard. The accessibility scan includes the Remove all dialog. `tests/e2e/remove.mjs` drives add, remove one, Remove all cancel and confirm, browser guard, file bytes, and a real app restart. Shots at 1280x720 and 800x600 in light and dark with 0, 1, 5, and 300 songs and the open dialog are in `.claygo/remove/shots/`.
