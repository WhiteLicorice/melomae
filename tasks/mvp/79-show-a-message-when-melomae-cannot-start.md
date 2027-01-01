# 79 — Show a message when Melomae cannot start

**Status:** DONE
**Phase:** 4 - Desktop UI
**Depends on:** 18

## Goal

When Melomae cannot open its data folder, cache folder, or database at startup, the user sees one native message box with the full path and the next step, and the process ends with a non-zero code.

## Context

The fault is older than the theme lane. `setup` returned an error from the data folder, cache folder, or database open. Tauri panicked and the process ended. A Windows release has no console, so a double-click did nothing.

## Scope

1. The startup failure shows one native message box titled `Melomae` while the window is hidden and before the event loop runs.
2. The text names what could not open with its full path, and what to do.
3. The store cases are a database from a newer Melomae, a damaged database, and a file in use or with no permission.
4. The app never deletes, moves, or rewrites the database file.
5. The process exits with code 1 after the user closes the box, and no panic text shows.
6. No new crate is added. `rfd` 0.18.0 was already in the lock file through `tauri-plugin-dialog`.

## Acceptance criteria

- [x] The pure function picks each store case and builds its text.
- [x] Tests failed first for the missing text, case, and startup open helper.
- [x] A damaged database and a newer-schema database are byte for byte the same after a failed start.
- [x] Data folder and cache folder failures name their full path.
- [x] The startup path calls the blocking `rfd::MessageDialog::show` on the calling thread, not the plugin path that queues to the main thread.
- [x] `python tasks/validate_board.py` passes.

## Outcome

Added `StoreError::open_failure` and `StoreOpenFailure` in `crates/melomae-core/src/store/mod.rs`, `BridgeService::open_store` in `src-tauri/src/bridge/mod.rs`, and the pure `startup_failure_kind` and `startup_failure_message` functions in `src-tauri/src/lib.rs`. The cases are `NewerDatabase`, `DamagedDatabase`, `DatabaseInUse`, `DatabaseReadOnly`, `DatabaseDiskFull`, `DatabaseMigration`, `DatabaseOther`, `DataFolder`, and `CacheFolder`. `fail_startup` shows the message box and exits with code 1. On Windows it uses `rfd::MessageDialog::new().set_title("Melomae")...show()`, which runs `TaskDialogIndirect` synchronously (`rfd-0.18.0/src/backend/win_cid/message_dialog.rs:71`, `:166`). On Linux it calls `gtk_message_dialog_new`, `gtk_window_set_title`, `gtk_dialog_run`, and `gtk_widget_destroy` on the main thread where GTK already runs, using `gtk-sys` 0.19.0 which was already in `Cargo.lock` through `rfd`. The plugin's `blocking_show` waits on a sync channel filled by a callback queued through `run_on_main_thread` (`tauri-plugin-dialog-2.9.0/src/lib.rs:85-91`, `:372-374`, `src/desktop.rs:222`), so it deadlocks before the event loop runs. `rfd` was declared directly with default features off and the existing `common-controls-v6` feature, and `gtk-sys` with the `v3_24` feature, so `Cargo.lock` gains only those names in the `melomae` dependency list and no package. The message box was not shown on this computer. Tests: `startup_failure_messages_name_each_case_and_the_full_path`, `startup_failure_kind_maps_each_store_error_case`, and `startup_failure_keeps_each_database_file_byte_for_byte_same` failed first, then passed. GitHub E2E startup mode run `53190373655` passed on `windows-latest` and `ubuntu-22.04` at `4e406fe` (earlier run `53186352141` at `272e16a`): the damaged database and the file in place of the data folder each showed title `Melomae`, the full path and case in the text, one `OK` button, closed through the button, exit code 1, no app process left, and unchanged file bytes. Screenshots are in `.claygo/theme/pictures/startup/`. F2: `StoreError::Migration` wraps failed schema migrations, `StoreOpenFailure` adds `ReadOnly`, `DiskFull`, and `Migration`, and the messages give disk full its own sentence, name the read-only file and folder permissions, say `Melomae could not update the database at {path}. Keep the file, and report the problem on the Melomae GitHub page.` for a failed update, and no longer assume a lock in the generic text. F5: `.run(...).expect` is replaced by explicit result handling and a startup panic hook scoped until the setup hook starts; a short `Melomae could not start. Try again.` shows the same native box and exits with code 1 for plugin, window, or WebView2 startup errors. On Linux the GTK dialog runs only when the current thread owns the GLib default main context, else the text goes to stderr. Tests for disk full, failed migration through `open_startup_service`, a read-only old-schema file, and the run error text failed first, then passed. Gate: Rust lib tests 246 passed, 0 failed, 3 ignored; clippy clean on `melomae` and `melomae-core`; `cargo fmt --check` clean; board valid with 158 records. Details stand in `.claygo/theme/report-startup.md`. Later fixes: a folder at the `melomae.db` path gets the text `Melomae could not open the database at {path} because a folder has that name. Move or rename the folder, then start again.` A file at the data or cache folder path gets the text `Melomae could not open its data folder at {path} because a file has that name. Move or rename the file, then start again.` with `cache folder` for the cache. When a parent of the folder is a file, the text names the folder path and the file path: `because a file is at {file}`. The damaged-database text now ends with `Restore it from a backup, or move the damaged file aside, keep it, and start again.` Tests cover each case through `open_startup_service`.

Known limits:

- F4: `Store::open` opens read-write before checking the schema, so a WAL-mode database can change `-wal` or `-shm` on a failed start; normal databases use the default journal.
- F6: `exit(1)` skips the WebView2 controller close, and the E2E checks only `melomae` processes, not `msedgewebview2.exe`.
- F7: On Linux the window is visible from creation, so a failed start can show a blank window behind the dialog.
- F8: A non-UTF8 path is shown with U+FFFD; there is no reversible Unix byte escaping yet.
- F9: Path resolution errors show `(unknown path)` instead of naming the folder or the Tauri error detail.

## Verify

```powershell
cargo test -p melomae --lib startup_failure
cargo test -p melomae --lib
cargo clippy -p melomae -p melomae-core --all-targets -- -D warnings
cargo fmt --check
python tasks/validate_board.py
```
