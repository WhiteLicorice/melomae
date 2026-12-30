# B-033 — Correct the chunk budget record anchors

**Status:** TODO
**Severity:** Future-deferred non-MVP
**Depends on:** 05

## Impact

The task 05 `Outcome` uses (prediction - measurement) / measurement for the fit rows and (measurement - prediction) / prediction for the acceptance rows without naming the change. The second task 05 review found this (N3).

The finding also named wrong line numbers in the doc comment of `file_reserve_bytes`. Task 67 rewrote that comment without line numbers on 2026-12-31, so that part is done.

## Why this does not block MVP

The numbers and the fitted constants are correct. Only the sign convention is unclear.

## Expected behavior

The record names one error convention.

## Promotion condition

Promote this task with the next change to `chunk_budget.rs`.

## Acceptance criteria

- [ ] The task record uses one stated convention.
