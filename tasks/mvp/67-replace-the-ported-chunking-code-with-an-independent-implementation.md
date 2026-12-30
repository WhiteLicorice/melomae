# 67 — Replace the ported chunking code with an independent implementation

**Status:** TODO
**Phase:** 1 — Restoration engine
**Depends on:** 04, 36, 48
**SRS:** §11
**Stack:** §C
**Assigned to:** Agent
**Started:** —
**Outcome:** —

## Goal

Replace the four ported functions in `crates/melomae-core/src/inference/mod.rs` with an independent implementation. The behavior stays the same. The tests that pin the behavior stay unchanged.

## Evidence

- The owner chose on 2026-12-30 to replace the ported inference code. The owner's words: "Option 3 is correct, since the code is trivial." Option 3 was an independent implementation for the four ported functions.
- SRS §11.11 records that `crates/melomae-core/src/inference/mod.rs` translates `resolve_chunking`, `chunk_starts`, `crossfade_weights`, and `run_model` from the upstream `inference.py`. It records the upstream contributors for those functions.
- The current parity, golden, and unit tests pin the behavior of those functions. Task 36 and task 48 hold tests for the last-chunk clamp and for the chunk clamp guard.
- `tools/export/real_dsp.py` stays as it is. It is an export tool, and it keeps its attribution under SRS §11.11.

## Scope

1. One agent writes a behavior specification from the tests and the SRS. The specification states the inputs, the outputs, the formulas, the edge cases, and the tolerances. It holds no code and no names from the upstream file.
2. A different agent implements the specification in `crates/melomae-core/src/inference/mod.rs`. That agent never reads the old functions, their Git history, the upstream repository, or `C:\Lab\Apollo`.
3. The current parity, golden, and unit tests stay unchanged. They must pass on the new implementation.
4. The header of `mod.rs` and SRS §11.11 state what changed, and when.

## Out of scope

- `tools/export/real_dsp.py`. That file stays as it is, with its attribution.
- A behavior change. Any behavior change belongs in its own task.

## Test-first plan

1. Run the parity, golden, and unit tests on the current code. Record the counts.
2. Write the behavior specification from the tests and the SRS.
3. Implement from the specification in a separate session.
4. Run the same tests again. The counts must not change.

## Acceptance criteria

- [ ] The behavior specification holds no code and no names from the upstream file.
- [ ] The implementing agent read none of the old functions, their Git history, the upstream repository, or `C:\Lab\Apollo`. The record names the agent and the session.
- [ ] The parity, golden, and unit tests stay unchanged and pass.
- [ ] The header of `mod.rs` and SRS §11.11 state what changed, and when.
- [ ] `pnpm verify` passes.

## Most likely wrong

The claim that the code is trivial. An edge case in the tests may force a behavior decision that the specification cannot settle alone.
