# 67 — Replace the ported chunking code with an independent implementation

**Status:** DONE
**Phase:** 1 — Restoration engine
**Depends on:** 04, 36, 48
**SRS:** §11
**Stack:** §C
**Assigned to:** Agent
**Started:** 2026-12-30
**Outcome:** The code is replaced. Three agents did the work, and each one had its own session. The full local gate passed on 2026-12-31 at `e83cb71` with 27 steps and no failure.

- `melomae-spec67` wrote the specification `docs/chunked-inference.md` and the tests in `crates/melomae-core/src/inference/chunk_tests.rs` from the behavior. That agent read the old functions. It passed the new tests on the old code first.
- `melomae-impl67` wrote the new code. It worked in a separate folder with its own Git repository. The folder held the specification, the tests, and the rest of the crate. It held no old function and no history. The agent lists every file that it opened, and reports that it did not know the upstream file.
- `melomae-rev25` compared the old code and the new code. Sizes, starts, and weights agree in about 9 000 cases, the weights bit for bit. Whole restores agree in every sample, progress call, and model call. The review found one difference: a restore after a panic in the model gave a panic and not a typed error. The specification lacked that rule. The rule went into the specification, and `melomae-impl67` changed the code.

The functions have new names: `chunk_sizes`, `chunk_offsets`, and `blend_weights`. The settings messages have new wording. A direct call of `chunk_offsets` with a step of zero panics, where the old function did not end. The parity numbers did not change: worst absolute error 3.611147e-4 and worst RMSE 2.271771e-5.

**Limit:** the record shows which files the agents opened. Nobody can check what the training data of a model holds. This ticket draws no legal conclusion. The owner decides in task 66.

## Goal

Replace the four ported functions in `crates/melomae-core/src/inference/mod.rs` with an independent implementation. The behavior stays the same. The tests that pin the behavior keep their expected values.

## Evidence

- The owner chose on 2026-12-30 to replace the ported inference code. The owner's words: "Option 3 is correct, since the code is trivial." Option 3 was an independent implementation for the four ported functions.
- When this ticket started, SRS §11.11 recorded that `crates/melomae-core/src/inference/mod.rs` translated `resolve_chunking`, `chunk_starts`, `crossfade_weights`, and `run_model` from the upstream `inference.py`. It recorded the upstream contributors for those functions.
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

- [x] The behavior specification holds no code and no names from the upstream file.
- [x] The implementing agent read none of the old functions, their Git history, the upstream repository, or `C:\Lab\Apollo`. The record names the agent and the session.
- [x] The parity and golden tests stay unchanged and pass. The unit tests keep their expected values. They call the new names, and they reach the engine through the public restore entry.
- [x] SRS §11.11 states what changed, and when. The header of `mod.rs` describes the present code only.
- [x] `pnpm verify` passes.

## Most likely wrong

The claim that the code is trivial. An edge case in the tests may force a behavior decision that the specification cannot settle alone.
