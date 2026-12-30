# 57 — Make the contrast test fail on a weakened row

**Status:** DONE
**Phase:** 4 — Desktop UI
**Depends on:** 39
**SRS:** §1, §3
**Stack:** §A
**Assigned to:** Agent
**Started:** 2026-12-30. Base `a31614c691b4584f54da9e4a29331d5272c44e7b` on `lane/design-contrast` in worktree `wF`.
**Outcome:** DONE. `tests/design.test.ts` now pins each row minimum. Text pairs must require at least 4.5. The `control-edge` and `focus` pairs must require at least 3. A row that does not split into 4 columns throws a malformed row error. The `control-edge` and `focus` pairs each need a `canvas` row and a `surface` row. A valid inline table passes. Three inline weakened tables fail. Each one fails by its own message. The lowered table lowers a text minimum to 1 and a control edge minimum to 1 in turn. The malformed table drops a trailing pipe. The missing table drops the `focus` surface row. Red first in `.claygo/rep/57-red.txt`. The run had 6 passed and 3 failed. Each failure shows that the checker returned pairs and did not throw. Green after the fix. The design file had 10 passed and 0 failed. Typecheck and lint passed on the changed file. Batch gate on 2026-12-31, on the RTX 3060 Laptop machine, in two runs. The steps of `pnpm verify` ran on `b50dca1`: every step passed except `cargo test`, which stopped at `store_recovery`, because two tests used schema version 3 as a future version. Commit `a0432ab` corrected these two tests. The test targets from `store_recovery` on then passed on `e77a60d`, which differs from `b50dca1` only in those tests and in ticket text. Counts: board 145 records, unittest 12 passed, Vitest 35 passed, cargo 477 passed, 0 failed, 10 ignored, pytest 65 passed.
**Outcome, fix round 1:** DONE 2026-12-30. The scope line now says four columns. A valid row splits into six parts. Four cells plus two outer empty parts make six. The review found four silent passes. A malformed or duplicate color token passed. A deleted text row passed. A duplicate row passed. An indented row passed. The test now throws on each case. The token parser throws on a malformed or duplicate token line. The required pair list covers all 21 rows exactly once. The table parser throws on a duplicate pair and on an indented row. Red first in `.claygo/rep/57-red-2.txt`. The run had 15 passed and 6 failed. Green after the fix. The design file had 21 passed and 0 failed. Typecheck and lint passed on the changed file.

**Outcome, fix round 2:** DONE 2026-12-30. The readers now accept one exact format. Exactly one colors block and exactly one contrast heading may stand in the file. The colors block ends only at the next bare top-level key. Every other non-blank line in the block must be a valid token line. The first pipe line in the contrast section must be the exact header. The second pipe line must be the exact separator. Every other line with a pipe must be a valid row. A second contrast header after the section throws. Other tables elsewhere stay legal. Every color token base name now needs a contrast row as a foreground or a background. The border token has a named exemption with a reason. Red first in `.claygo/rep/57-red-3.txt`. The run had 23 passed and 9 failed. Green after the fix. The design file had 32 passed and 0 failed. Typecheck and lint passed on the changed file.

## Goal

Make `tests/design.test.ts` fail when a row of the `DESIGN.md` contrast table lowers its own minimum or loses a cell.

## Evidence

- The task 39 review (2026-11-18, `.claygo/mt-evidence/reports/39-review.md` findings 1 and 2) changed the body-text row's minimum from 4.5 to 1. The suite stayed green, 5 of 5. Only the 3:1 floor is pinned (`tests/design.test.ts:117`). Text pairs check against their own row (`:138-142`).
- Removing a trailing pipe from a row drops that pair from both themes with no error (`:54-60`). The presence check needs `control-edge` only once (`:121-123`), so the surface row can disappear.

## Scope

1. Require a minimum of 4.5 for every text pair, and of 3 for `control-edge` and `focus`.
2. Fail on a table line that does not split into four columns.
3. Require a `canvas` row and a `surface` row for `control-edge` and for `focus`.

## Test-first plan

1. Each of the three changes above fails on a weakened copy of the table before the fix.

## Acceptance criteria

- [x] A lowered minimum, a malformed row, and a missing background row each fail the test.
- [x] The new checks failed first.
- [x] `pnpm verify` passes.
