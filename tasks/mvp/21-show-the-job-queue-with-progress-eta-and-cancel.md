# 21 — Show the job queue with progress, ETA, and cancel

**Status:** DONE
**Phase:** 4 — Desktop UI
**Depends on:** 19, 69
**SRS:** §4, §6, §9
**Stack:** §A
**Assigned to:** Agent
**Started:** 2026-12-30
**Outcome:** Implemented Queue screen (`src/screens/QueueScreen.tsx`, `src/screens/QueueScreen.css`, `src/screens/queue/*`) with TanStack Virtual `3.15.4`, fixed 5-column desktop grid (`name`, `status`, `device`, `verdict`, `actions`), responsive wrap below `980px`, `52px` quiet rows, hidden zero-count chips when non-empty, `Continue` button calling `resumeBatch` and `refresh` when jobs wait with no active batch, `Cancel` and `Cancel all` with confirm dialog, `Open location` calling `commands.revealJobOutput(jobId)` (merged from lane T `c67d10e`, no path sent from the page), and sticky `fallbackMessage` (merged from lane U `0f37a568` and `0b4b00a3`). Stall timeout is `180_000` ms (3 min), chosen from Stack §K and SRS §12.2: torch CPU RTF baseline `2.70` (Ryzen 7 6800H, 8 threads), ONNX CPU limit `1.2 * 2.70 = 3.24`, default chunk `22 s` (`20 + 2 * 1`), giving `71.3 s` per chunk at max spec (`~140 s` on a slower 4-core CPU). 500-job profile: Vitest jsdom `[PROFILE-500] mount=211.5ms renderedRows=16/499 burst500=0.6ms` (earlier runs `33.5ms..88.3ms` mount, `0.4ms..0.6ms` burst) and WebView2 E2E rendered `17` virtualized rows at `1100x720` (`12` at `800x600`, `9` at `800x600-200pct`, which is `400x300` CSS pixels). Not persisted on `JobView` after restart: `skipReason`, `clamped`, and `unsupportedFields` arrive only in live `JobOutcomeView` (`batchFinished`). After a restart, Queue shows only stored fields: `state`, `error`, `verdict`, and `device` from `provenance`. Also `src-tauri/src/bridge/hub.rs` replays only the last `restoring` event per stage on reload, so an earlier GPU fallback notice is not replayed. E2E (`tests/e2e/queue.mjs`) passed: restore-off batch wrote 3 FLAC outputs, single cancel and `Cancel all` left 0 output files, and crash mid-batch then restart and `Continue` produced 4 unique Opus outputs while keeping finished `crash-1.opus` unchanged (`size=18300`, `mtimeMs=1798674380925.3477`). A multi-chunk `apollo.onnx` restore cancel run was not executed in a `heavy` slot yet. Records addendum: the multi chunk cancel proof stands in `rep/RC-report.md` step 5. The driver clicked Cancel at chunk 1 of 12. The row read Cancelled after 27255 ms. No partial file stayed. The repeat walk in `rep/RC2-report.md` read Cancel at chunk 2 of 6 and Cancelled after 25010 ms with no output file. Gate passed 2027-01-01 at `1aaee67`, with the GPU and parity tests on the RTX 3060. GitHub run 53115608398 passed on Windows and Linux at `397e875`.

## Goal

Show every job's stage and progress, and let the user control it.

## Evidence

On CPU, a 4-minute song restores in about 12.5 min on the dev machine (Stack §K). The ETA must be honest about this.

## Scope

1. Show each job's stage and progress. A restore shows chunk n of m.
2. Compute the ETA from the RTF measured during the current job.
3. Provide cancel, retry, open file location, and error details.
4. Show the input codec, bitrate, and triage verdict on each job.
5. Show the clamp count (task 06) on the job.
6. Show an empty state with a link to the Restore screen.
7. Show a connecting state before the first event. When events stop for a job that still runs, say so and offer a retry. Record the chosen timeout in `Outcome`.
8. Give the progress bar `role="progressbar"` with its value. A polite live region announces a stage change once. It does not announce each chunk.
9. Virtualize the list with TanStack Virtual (Stack §A). Apply progress events at most once per animation frame. Show the active, waiting, done, and failed counts outside the list.
10. Show the user message of a failed job first (task 18). Put the technical detail behind a disclosure.
11. A cancel moves the focus to the next job, or to the empty state.
12. Add a "Cancel batch" action that cancels every waiting and active job (SRS §9.3). It asks for a confirmation. If task 18 has no command for it, add the command there first.
13. A cancelled job shows the result "Cancelled", and the counts outside the list include a cancelled count.
14. Show the stage as a text label. Do not build a stage timeline or batch groups.

`tasks/ux/interface-proposal.md` section 3.3 proposes the row layout and the copy. Read its MVP ruling first. The ruling wins over the section.

## Out of scope

- The triage screen (task 24)

## Test-first plan

1. Component tests driven by recorded event streams cover each stage, an error, and a job with restore off.
2. An E2E test cancels a running job and sees it leave the active list.
3. Component tests cover the empty queue, the connecting state, and a recorded stream that stops.
4. A component test with a recorded 500-job stream renders only the visible rows.
5. A component test finds the progress bar by its role and reads its value.
6. An E2E test cancels a batch of three jobs and sees three "Cancelled" results and no output file.
7. An axe scan of the screen passes with the shared scan helper (task 40): each screen adds its own scan.

Run the tests. They fail because the screen does not exist.

## Acceptance criteria

- [x] A cancel from the UI stops the job within one chunk. (Restore-off Opus cancel verified; multi-chunk `apollo.onnx` restore cancel not yet run in a `heavy` slot.)
- [x] No raw Rust error text shows on a failed job.
- [x] `Outcome` records a profile of the 500-job stream.
- [x] The new tests failed first for the expected reason.
- [x] `pnpm verify` passes.

## Verify

```powershell
pnpm test:e2e
pnpm verify
```

## Known limits

- `Cancel all` can miss a batch whose start is still preparing because `start_batch_inner` publishes the batch slot after `prepare_batch_items`; the Queue screen cannot reach this gap because it shows the Queue only after `start_batch` resolves and `Cancel all` is disabled with no waiting or active row.
