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

Added `StoreError::open_failure` and `StoreOpenFailure` in `crates/melomae-core/src/store/mod.rs`, `BridgeService::open_store` in `src-tauri/src/bridge/mod.rs`, and the pure `startup_failure_kind` and `startup_failure_message` functions in `src-tauri/src/lib.rs`. The cases are `NewerDatabase`, `DamagedDatabase`, `DatabaseInUse`, `DatabaseOther`, `DataFolder`, and `CacheFolder`. `fail_startup` shows `rfd::MessageDialog::new().set_title("Melomae")...show()` and exits with code 1. The plugin's `blocking_show` waits on a sync channel filled by a callback queued through `run_on_main_thread` (`tauri-plugin-dialog-2.9.0/src/lib.rs:85-91`, `:372-374`, `src/desktop.rs:222`), so it deadlocks before the event loop runs. `rfd::MessageDialog::show` is synchronous (`rfd-0.18.0/src/message_dialog.rs:82-83`). On Windows it runs `TaskDialogIndirect` (`src/backend/win_cid/message_dialog.rs:71`, `:166`). On Linux it runs on the dedicated GTK thread through `GtkGlobalThread::run_blocking` (`src/backend/gtk3/message_dialog.rs:202-204`, `src/backend/gtk3/utils.rs:23-29`, `:53`). `rfd` was declared directly with default features off and the existing `common-controls-v6` feature, so `Cargo.lock` gains only `rfd` in the `melomae` dependency list and no package. The message box was not shown on a desktop because no agent starts the app. Tests: `startup_failure_messages_name_each_case_and_the_full_path`, `startup_failure_kind_maps_each_store_error_case`, and `startup_failure_keeps_each_database_file_byte_for_byte_same` failed first, then passed. Gate: Rust lib tests 244 passed, 0 failed, 3 ignored; clippy clean on `melomae` and `melomae-core`; `cargo fmt --check` clean; board valid with 158 records. Details stand in `.claygo/theme/report-startup.md`.

## Verify

```powershell
cargo test -p melomae --lib startup_failure
cargo test -p melomae --lib
cargo clippy -p melomae -p melomae-core --all-targets -- -D warnings
cargo fmt --check
python tasks/validate_board.py
```
