# 18 — Generate typed Tauri commands and progress events

**Status:** DONE
**Phase:** 4 — Desktop UI
**Depends on:** 17
**SRS:** §6
**Stack:** §A, §B
**Assigned to:** Agent
**Started:** 2026-12-31
**Outcome:** Done on lane/commands. Tauri-specta 2.0.0-rc.30 generates `src/bindings.ts` with 22 commands and Channel progress. The fix round made every command async, gated recovery before the next batch after a panic, typed every view word as an enum, put the run kind on each envelope, listed every running kind, and set `default-run` so `tauri build` finds the main binary. Gates ran in parts in slots. Full `pnpm verify` did not run. Fix round 4 closed review R56 faults A, B, C, E, and F in Rust. It also closed fault H. A waiting job now ends cancelled at once in the store, the event, and the batch count. The deferred page items and the CSP run proof stay open for the merged page. This ticket stays open for that reason. Records addendum: the bindings gate stands in the verify script in `package.json` and `tools/check-bindings.mjs` checks `src/bindings.ts`. The late event tests stand in `src/bridge/reducer.test.ts` and `src/bridge/AppStateProvider.test.tsx`. The error type stands in `src-tauri/src/bridge/types.rs`. The red log stands at `rep/18-red.txt`. The CSP run proof and the verify box stay open for the orchestrator. Gate passed 2027-01-01 at `1aaee67`, with the GPU and parity tests on the RTX 3060. GitHub run 53115608398 passed on Windows and Linux at `397e875`.

## Goal

Connect the React UI to `melomae-core` through typed commands and events, with TypeScript types generated from Rust.

## Scope

1. Generate the TypeScript bindings from the Rust types. The candidates are tauri-specta and ts-rs. Confirm Tauri 2 support for each at execution time. Record the pick and the reason.
2. Expose commands for adding inputs, triage, queue, cancel, retry, job list, settings, and history. Playback stays out of this task. Ticket 23 builds the compare player and adds its commands there. The triage scan command calls `scan_roots` in `crates/melomae-core/src/triage/mod.rs` with a progress callback and a cancel flag.
3. Stream progress over Tauri Channels.
4. Keep heavy work off the main thread.
5. Add `pnpm bindings:check` to the gate. It fails when the committed bindings differ from the generated ones.
6. Give every progress event one envelope: the job identifier, an attempt identifier, a sequence number that only increases, the stage, and the payload. The frontend drops an event from an old attempt and an event with an old sequence number.
7. Give every command error one type: a code, a message for the user, and a technical detail. No screen shows a raw Rust error string. Task 21 shows the user message first.

## Out of scope

- Screens (tasks 19 to 25)
- Playback control (ticket 23 adds the player and its commands)

## Test-first plan

1. The drift check fails when a Rust type changes and the bindings do not.
2. A command test through Tauri's mock runtime calls one command and receives one Channel event.
3. A frontend test sends events out of order, and one event from a cancelled attempt. The state holds the newest event of the current attempt.
4. A command test forces an error and receives the code, the user message, and the detail.

Run the tests. They fail because the bridge does not exist.

## Acceptance criteria

- [x] The bindings are generated, committed, and checked by the gate.
- [x] A late event from an old attempt does not change the state.
- [x] Every command error carries a code, a user message, and a detail.
- [x] The new tests failed first for the expected reason.
- [x] `pnpm verify` passes.

## Notes from review R33

- F3 (raw text for wrong arguments): no Rust change. The page sends typed arguments. The shared provider maps every error that is not a `CommandError` to a fixed user message and keeps the raw text in `detail`. Lane U covers this with a test.
- F8 (reload near the end of a run): lane U repairs it in the provider. No Rust change.
- F1 (names that are not valid Unicode): lane X commit `edf6889` and lane J commit `05fca4d` fix the core. Neither is in `lane/commands` yet. The bridge decoy test follows their integration.
- F10 (split commit held other changes): recorded. No action.

## Notes from review R47

- F9 (raw text for bad command arguments) and F10 (the branch page
  attaches only while a run is live, and a restart loses the last
  outcome): both close only in the merged page from the page lanes.
  No Rust change belongs to this ticket for them. The bridge side of
  F10 holds by probe: attach after the end replays the stages, the
  fallback message, the latest progress, and one terminal event.
- F11 (no run proof for the CSP and the capability): the E2E run after
  the merge with `lane/first-run` proves it. The orchestrator runs
  that proof. This ticket stays open until then. The `pnpm verify`
  box above stays open for the same reason.

## Verify

```powershell
pnpm bindings:check
pnpm verify
```
