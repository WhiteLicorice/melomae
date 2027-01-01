# 42 — Build the history screen

**Status:** DONE
**Phase:** 4 — Desktop UI
**Depends on:** 19, 23, 31
**SRS:** §8, §10
**Stack:** §A
**Assigned to:** Agent
**Started:** 2026-12-31
**Outcome:** Lane CC added the store page query and the history commands on 2026-12-31. `Store::history_page` reads newest-first pages by cursor. The name filter runs in the query. It ignores upper and lower case, also for `Ä`, `%`, and `_`. The cursor stays stable when a new row arrives between two pages. `Store::history` keeps serving the tests. The commands `list_history_page` and `get_history_detail` carry the date, the file name, the verdict, the output format, the device, the result, both paths, the input hash, the settings, and the provenance value. Each row says whether a compare is possible. The check reads file existence only. Lane PH added the History screen (`src/screens/HistoryScreen.tsx`, `src/screens/HistoryScreen.css`, `src/screens/history/historyModel.ts`, `src/screens/history/HistoryDetailPanel.tsx`), unit tests, axe scans, copy checks, and `tests/e2e/history.mjs` on 2026-12-31. Rows use fixed uniform heights per container width (`36 px` wide, `68 px` compact, `88 px` narrow) and `top` offsets so `prefers-reduced-motion` (`transform: none !important`) does not collapse them. The search field uses `type="search"` with label `Find` and a clear button. The count shows `N songs` or `M of N` when filtered. In Fix round 1, the list Compare cell shows one item only (`Compare` button when possible, plain short reason otherwise), the details panel holds the disabled `Compare` button linked to its full reason, compact rows hide empty `-` cells visually while keeping screen-reader labels, the file name column widened by `84 px`, and `lane/compare-page` (`d2f7285`) merged in. In Fix round 2 (R69 findings F1 to F9, `Encoded only`, and mutation 5), lane PH coalesced overlapping refreshes with synchronous `rowsRef` updates, fetched filtered denominator alongside the page, implemented O(N) `End` jump in pages of `500` (`236 ms` on 5,000 rows, `3,740 ms` on 50,000 rows) with cancel on key/scroll/filter, persisted History view metadata in `sessionStorage` across Compare reloads and cleared it on other routes, handled breakpoint-crossing resize returns (`1100 -> 400` and `400 -> 1100`), added `Space` to open details, made the covered table `inert` at overlay widths with focus moved into details and restored on `Escape`, unified the wide/compact/tiny breakpoint in `historyModel.ts` (full 67-width sweep `640..1300 px` step `10 px`, 0 clipped cells), added the missing axe scans, and unified `Encoded only` in History and Queue. Pre-existing flaw found during built-app reload test: commit `11be0ce` hand-stubbed `src/bindings.ts:102` (`attachCompare` returning `{ sessionId, source } | null`) while Rust (`src-tauri/src/lib.rs:285`, `src-tauri/src/bridge/compare.rs:1109`) still returns `Option<i64>`, causing `TypeError` on `ack.source.kind` on `#/compare` reload. `cancelled` does not exist in `HistoryResultView`. Full neural restore arrival and `pnpm verify` stay open. Records addendum: the built app E2E stands in `tests/e2e/history.mjs`. Red logs stand at `rep/42-red.txt` and `rep/42-fix-red.txt`. The store page query and the history commands stand in the Outcome above. The verify box stays open for the orchestrator. Gate passed 2027-01-01 at `1aaee67`, with the GPU and parity tests on the RTX 3060. GitHub run 53115608398 passed on Windows and Linux at `397e875`.

## Goal

Let the user find a past restore, read what Melomae did to the file, and open the compare player from it.

## Evidence

- SRS §8.8 keeps a history row for each restore (`docs/melomae-srs.md:89`).
- Task 31 writes the row. Its out-of-scope list names the history screen and points at tasks 19 and 23.
- Task 19 adds the History entry to the sidebar. Task 18 exposes a history command.
- A search of `tasks/mvp` on 2026-11-11 found no record that builds the screen.

## Scope

1. A table of the history rows, newest first: date, file name, verdict, output format, device, and result.
2. Virtualize the table with TanStack Virtual (Stack §A). Read the rows in pages, newest first. `Store::history` reads every row in insertion order with no limit (`crates/melomae-core/src/store/mod.rs:551-559`). Add a page query with a limit and a cursor, and keep `history` for the tests.
3. A text field filters the rows by file name.
4. A row opens its details: the input path, the output path, the input SHA-256, the settings, and the provenance value. The provenance value has a copy action.
5. A row with a finished restore has a Compare action. It opens the task 23 player. The action is disabled, with the reason, when SRS §10.8 makes the compare unavailable.
6. Show an empty state with a link to the Restore screen. Show a loading state and an error state with a retry.
7. Use the verdict labels from task 24 when that task is done. Do not show an internal verdict name.

`tasks/ux/interface-proposal.md` section 3.5 holds the layout. Its MVP ruling removes the other filters.

## Out of scope

- Filters by date, result, verdict, or format
- Deleting or exporting history rows

## Test-first plan

1. Component tests cover the empty state, the loading state, and the error state.
2. A component test with a 5,000-row fixture renders only the visible rows.
3. A component test filters by a file name and sees only the matching rows.
4. A component test opens a row and copies the provenance value.
5. A component test with a missing input file finds the Compare action disabled and reads the reason.
6. An axe scan of the screen passes with the shared scan helper (task 40): each screen adds its own scan.
7. A store test reads two pages and finds that they equal the newest rows of the full list, in order.

Run the tests. They fail because the screen does not exist.

## Acceptance criteria

- [x] After one restore in the built app, the History screen shows its row.
- [x] The Compare action opens the player for that row.
- [x] The new tests failed first for the expected reason.
- [x] `pnpm verify` passes.

## Verify

```powershell
pnpm test
pnpm test:e2e
pnpm verify
```
