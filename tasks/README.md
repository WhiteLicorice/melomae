# Task board

This board defines the build order for Melomae. The MVP task records live in `tasks/mvp`. Future-deferred work lives in `tasks/backlog`. Refactor records live in `tasks/refactor`. Proposals for the interface live in `tasks/ux`. One numbered file is one unit of work.

`docs/melomae-srs.md` defines product behavior. `docs/melomae-stack.md` defines implementation choices and records the measured baselines. If a task conflicts with either document, stop and correct the task before implementation.

## Executor protocol

When the prompt says `Continue with next task`, do exactly this:

1. Read this file.
2. Read `AGENTS.md`, `docs/melomae-srs.md`, and `docs/melomae-stack.md`. Read `PRODUCT.md` for the users, the tone, and the brand commitments. Read `DESIGN.md` for the design tokens.
3. Read the root `README.md` when it exists.
4. Run `git status --short`. Before task 00 creates the repository, record "no repository".
5. Run `git log --oneline -5` when the repository exists.
6. Select the lowest `TODO` task in `tasks/mvp` whose dependencies are all `DONE`.
7. Do not execute `BLOCKED`, `CANCELLED`, or human-owned actions.
8. Open the selected task and read every cited SRS and stack section.
9. Record the base commit, working-tree state, and current gate result in `Started`.
10. Set the task and board status to `IN PROGRESS`.
11. Write the required failing test first. Run it. Confirm that it fails for the expected reason.
12. Implement only the selected task.
13. Run every command under `Verify`.
14. Run the gate. From task 00 onward, the gate is `pnpm verify`. Before that, the gate is `python tasks/validate_board.py` and `python -m unittest discover -s tasks -p "test_*.py"`.
15. Set the task and board status to `DONE` only when all gates pass.
16. Record the result and relevant gate counts in `Outcome`.
17. Stop and report. Do not start another task unless the user asks for continued execution.

For documentation-only or one-line configuration work, record the manual check instead of a test. Do not manufacture a failing test.

If the tree contains unrelated changes, preserve them. Do not stage, revert, or edit them. If a dependency is missing, leave the task `TODO` and report the mismatch.

The former Apollo clone at `C:\Lab\Apollo` is gone. The owner deleted it on 2026-12-31. No tool uses that folder. The committed `tools/parity/golden.wav` stays the reference. It came from the stock `inference.py` at upstream commit `e84bcacc59d5455f05d86a5c97dd4aeb3c14dbb6` (`tools/export/vendor/PROVENANCE.md`).

### Spike tasks

Task 01 was a spike. A spike ends with `GO` or `NO-GO` in `Outcome`, with the measured evidence.

On `NO-GO`, do these steps:

1. Set every task that depends on the spike to `BLOCKED`.
2. Write a board amendment that names the replacement approach.
3. Stop and report to the owner. Do not start the replacement before the owner approves the amendment.

## Human-input protocol

Use this protocol when a selected task needs an unfinished item from `mvp/bootstrap-task.md`:

1. Continue all safe work that does not need the missing input.
2. Stop only when the missing input prevents further verified progress.
3. Keep the task `TODO`, or set it to `BLOCKED` if work already started.
4. Name the task number and the exact missing input.
5. Explain why the input is required now.
6. Check the provider's current official documentation and dashboard in the same turn.
7. Check the provider changelog when settings or commands can drift.
8. Give numbered steps that use the current dashboard labels and command syntax.
9. Give a recommended choice when a safe default exists.
10. Explain an alternative only when it changes cost, security, or product behavior.
11. State which values are secrets and where the owner must store them.
12. Never ask the owner to paste a secret into chat, Git, an issue, or a task file.
13. Ask for non-secret completion evidence, such as a setting name, status, or secret-store entry name.
14. State the exact task and verification step that will resume afterward.
15. Cite the official sources and the date checked.

Do not copy stale dashboard paths from an old task without verification. If the current instructions cannot be confirmed, name the failed source check. Do not guess.

If no eligible `TODO` task remains, inspect the lowest `BLOCKED` task whose code dependencies are `DONE`. Give the human-input instructions for that task. Do not mark it `IN PROGRESS` until the owner completes the required action.

After the owner reports completion, verify the resulting state without printing secret values. Mark the blocked task `DONE` only after its acceptance criteria and verification gate pass.

## Status legend

| Status | Meaning |
| --- | --- |
| `TODO` | An agent may select the task after all dependencies are `DONE`. |
| `IN PROGRESS` | An agent started the task. Inspect Git before continuing it. |
| `BLOCKED` | A person must supply an input, or a spike returned `NO-GO`. |
| `CANCELLED` | The task no longer ships. Its file records the reason. |
| `DONE` | The implementation and all verification gates passed. |

The validator rejects any other status value.

## Human-assigned work

| Task | Status | Notes |
| --- | --- | --- |
| [Bootstrap handoff](mvp/bootstrap-task.md) | DONE | The GitHub repository, the app identifier, code signing, and the name check. Items 1 and 5 were withdrawn on 2026-10-10. Agents instruct the owner but do not perform these actions. |

## Phase 0 — Foundation and go/no-go spikes

| # | Task | Status | Depends on |
| --- | --- | --- | --- |
| 00 | [Bootstrap the Tauri workspace and the verify gate](mvp/00-bootstrap-the-tauri-workspace-and-the-verify-gate.md) | DONE | — |
| 01 | [Prove the ONNX export against stock Apollo](mvp/01-prove-the-onnx-export-against-stock-apollo.md) | DONE | 00 |

## Phase 1 — Restoration engine

| # | Task | Status | Depends on |
| --- | --- | --- | --- |
| 03 | [Decode every input format to 44.1 kHz float audio](mvp/03-decode-every-input-format-to-float-audio.md) | DONE | 00 |
| 04 | [Port chunked inference to ONNX Runtime](mvp/04-port-chunked-inference-to-onnx-runtime.md) | DONE | 01, 03 |
| 05 | [Size chunks from free memory](mvp/05-size-chunks-from-free-memory.md) | DONE | 04 |
| 06 | [Encode FLAC, WAV, and Opus output](mvp/06-encode-flac-wav-and-opus-output.md) | DONE | 03 |
| 07 | [Add the restore command-line entry](mvp/07-add-the-restore-command-line-entry.md) | DONE | 04, 05, 06, 33 |
| 08 | [Add GPU execution with CPU fallback](mvp/08-add-gpu-execution-with-cpu-fallback.md) | DONE | 07 |
| 36 | [Fix the restore output when a chunk is shorter than the input](mvp/36-fix-the-restore-output-when-a-chunk-is-shorter-than-the-input.md) | DONE | 04, 05, 07 |
| 37 | [Download the CUDA runtime on demand](mvp/37-download-the-cuda-runtime-on-demand.md) | DONE | 08, 38 |
| 33 | [Load ONNX Runtime dynamically for the glibc 2.35 baseline](mvp/33-load-onnx-runtime-dynamically-on-linux.md) | DONE | 04 |
| 34 | [Make test temporary directories unique](mvp/34-make-test-temporary-directories-unique.md) | DONE | 03 |
| 45 | [Measure and stop the MP3 trim to an estimated length](mvp/45-measure-and-stop-the-mp3-trim-to-an-estimated-length.md) | DONE | 03 |
| 46 | [Stop the restore tests sizing from free memory](mvp/46-stop-the-restore-tests-sizing-from-free-memory.md) | DONE | 36 |
| 47 | [Cap the chunk-seconds override](mvp/47-cap-the-chunk-seconds-override.md) | DONE | 36 |
| 48 | [Guard the last-chunk clamp with tests](mvp/48-guard-the-last-chunk-clamp-with-tests.md) | DONE | 36 |
| 49 | [Make the Xing MP3 test detect the padding trim](mvp/49-make-the-xing-mp3-test-detect-the-padding-trim.md) | DONE | 45 |
| 50 | [Fall back to the CPU when a GPU run fails](mvp/50-fall-back-to-the-cpu-when-a-gpu-run-fails.md) | DONE | 08 |
| 51 | [Check host memory for the fixed GPU chunk](mvp/51-check-host-memory-for-the-fixed-gpu-chunk.md) | DONE | 08 |
| 52 | [Test the CUDA download script](mvp/52-test-the-cuda-download-script.md) | DONE | 08 |
| 53 | [Size the GPU chunk from free video memory](mvp/53-size-the-gpu-chunk-from-free-video-memory.md) | DONE | 08 |
| 54 | [Measure the GPU speed in a release build](mvp/54-measure-the-gpu-speed-in-a-release-build.md) | DONE | 08 |
| 55 | [Retry an unreadable file on the next scan](mvp/55-retry-an-unreadable-file-on-the-next-scan.md) | DONE | 44 |
| 56 | [Keep the rows under a folder the scan cannot stat](mvp/56-keep-the-rows-under-a-folder-the-scan-cannot-stat.md) | DONE | 44 |
| 57 | [Make the contrast test fail on a weakened row](mvp/57-make-the-contrast-test-fail-on-a-weakened-row.md) | DONE | 39 |
| 58 | [Give the progress bar a contrast token](mvp/58-give-the-progress-bar-a-contrast-token.md) | DONE | 39 |
| 59 | [Give the engine lock its real reason](mvp/59-give-the-engine-lock-its-real-reason.md) | DONE | 46 |
| 60 | [Print the chunk the fixed peak uses](mvp/60-print-the-chunk-the-fixed-peak-uses.md) | DONE | 46 |
| 61 | [Compare the four-minute peak with its total](mvp/61-compare-the-four-minute-peak-with-its-total.md) | DONE | 46 |
| 62 | [Fetch ONNX Runtime from a live source](mvp/62-fetch-onnx-runtime-from-a-live-source.md) | DONE | — |
| 63 | [Move to ONNX Runtime 1.31 and ort rc.15](mvp/63-move-to-onnx-runtime-1-31-and-ort-rc-15.md) | DONE | 62 |
| 64 | [Turn off TF32 on the CUDA provider](mvp/64-turn-off-tf32-on-the-cuda-provider.md) | DONE | 63 |
| 65 | [Choose TF32 by GPU generation](mvp/65-choose-tf32-by-gpu-generation.md) | DONE | 64 |
| 67 | [Replace the ported chunking code with an independent implementation](mvp/67-replace-the-ported-chunking-code-with-an-independent-implementation.md) | DONE | 04, 36, 48 |

## Phase 2 — Metadata, triage, and provenance

| # | Task | Status | Depends on |
| --- | --- | --- | --- |
| 15 | [Preserve tags and pictures across formats](mvp/15-preserve-tags-and-pictures-across-formats.md) | DONE | 06 |
| 16 | [Triage input files for restoration](mvp/16-triage-input-files-for-restoration.md) | DONE | 03, 14 |
| 31 | [Record restore provenance in tags and history](mvp/31-record-restore-provenance-in-tags-and-history.md) | DONE | 14, 15 |
| 43 | [Copy tags and pictures on the CLI restore path](mvp/43-copy-tags-and-pictures-on-the-cli-restore-path.md) | DONE | 07, 15 |
| 44 | [Keep the triage scan running when a file or folder cannot be read](mvp/44-keep-the-triage-scan-running-when-a-file-or-folder-cannot-be-read.md) | DONE | 16 |
| 68 | [Keep the provenance field name and the input hash of a failed file](mvp/68-keep-the-provenance-field-name-and-the-input-hash-of-a-failed-file.md) | DONE | 31 |
| 69 | [Scan a file again when the analysis changes](mvp/69-scan-a-file-again-when-the-analysis-changes.md) | DONE | 16 |
| 70 | [Scan a file without resampling all of it](mvp/70-scan-a-file-without-resampling-all-of-it.md) | DONE | 69 |

## Phase 3 — Jobs and pipeline

| # | Task | Status | Depends on |
| --- | --- | --- | --- |
| 14 | [Persist jobs and settings in SQLite](mvp/14-persist-jobs-and-settings-in-sqlite.md) | DONE | 00 |
| 17 | [Run the job pipeline end to end](mvp/17-run-the-job-pipeline-end-to-end.md) | DONE | 07, 14, 15, 16, 31, 68 |
| 71 | [Continue a stopped restore inside the file](mvp/71-continue-a-stopped-restore-inside-the-file.md) | DONE | 17 |

Task numbers record creation order. The executor still selects the lowest eligible `TODO`. Task 14 sits in Phase 3 but tasks 16 and 31 need it first.

## Phase 4 — Desktop UI

| # | Task | Status | Depends on |
| --- | --- | --- | --- |
| 18 | [Generate typed Tauri commands and progress events](mvp/18-generate-typed-tauri-commands-and-progress-events.md) | DONE | 17 |
| 19 | [Build the app shell, theme, settings, and E2E harness](mvp/19-build-the-app-shell-theme-settings-and-e2e-harness.md) | DONE | 18, 39 |
| 21 | [Show the job queue with progress, ETA, and cancel](mvp/21-show-the-job-queue-with-progress-eta-and-cancel.md) | DONE | 19, 69 |
| 23 | [Compare before and after audio](mvp/23-compare-before-and-after-audio.md) | TODO | 21 |
| 24 | [Add folders and review the triage](mvp/24-add-folders-and-review-the-triage.md) | DONE | 07, 16, 21, 69 |
| 25 | [Add the first-run setup and the attribution screen](mvp/25-add-the-first-run-setup-and-the-attribution-screen.md) | DONE | 08, 19 |
| 32 | [Add a blind ABX mode to the compare player](mvp/32-add-a-blind-abx-mode-to-the-compare-player.md) | DONE | 23 |
| 39 | [Record the product and design context](mvp/39-record-the-product-and-design-context.md) | DONE | — |
| 40 | [Add an accessibility gate to the UI tests](mvp/40-add-an-accessibility-gate-to-the-ui-tests.md) | DONE | 19 |
| 41 | [Validate the output folder in Settings](mvp/41-validate-the-output-folder-in-settings.md) | DONE | 19 |
| 42 | [Build the history screen](mvp/42-build-the-history-screen.md) | DONE | 19, 23, 31 |
| 78 | [Add a theme setting in Settings](mvp/78-add-a-theme-setting-in-settings.md) | DONE | 19 |
| 79 | [Show a message when Melomae cannot start](mvp/79-show-a-message-when-melomae-cannot-start.md) | DONE | 18 |

Tasks 39 to 42 come from the impeccable audit of 2026-11-11 at `master` `0220b19`. The same audit added scope, tests, and acceptance criteria to tasks 18, 19, 21, 23, 24, 25, and 32. The audit read the source and the records. It did not run the app. The MVP ruling in `tasks/ux/interface-proposal.md` decides which parts of the proposal these tasks build.

## Phase 5 — Packaging and release

| # | Task | Status | Depends on |
| --- | --- | --- | --- |
| 26 | [Publish third-party notices and the model attribution](mvp/26-publish-third-party-notices-and-the-model-attribution.md) | DONE | 03, 04, 06 |
| 27 | [Build and verify the Windows installer](mvp/27-build-and-verify-the-windows-installer.md) | DONE | 25, 26, 35, 66 |
| 28 | [Build and verify the Linux packages](mvp/28-build-and-verify-the-linux-packages.md) | DONE | 25, 26, 35, 66 |
| 35 | [Settle the license terms of the shipped app](mvp/35-settle-the-license-terms-of-the-shipped-app.md) | DONE | 26 |
| 38 | [Settle the license terms of the CUDA download](mvp/38-settle-the-license-terms-of-the-cuda-download.md) | DONE | 08 |
| 66 | [Settle the GPLv3 section 7 permission for the CUDA download](mvp/66-settle-the-gplv3-section-7-permission-for-the-cuda-download.md) | DONE | 67 |
| 29 | [Run the release-candidate journey](mvp/29-run-the-release-candidate-journey.md) | DONE | 21, 23, 24, 27, 28, 32, 72, 73, 74, 76, 77 |
| 72 | [Build the Broken Strings landing page](mvp/72-build-the-broken-strings-landing-page.md) | DONE | — |
| 73 | [Write the voice, features, and README pitch](mvp/73-write-the-voice-features-and-readme-pitch.md) | DONE | 72 |
| 74 | [Add the live before-and-after demo](mvp/74-add-the-live-before-and-after-demo.md) | DONE | 72 |
| 75 | [Publish the first release](mvp/75-publish-the-first-release.md) | IN PROGRESS | 29 |
| 76 | [Choose the bitrate of MP3, Ogg, and Opus files](mvp/76-choose-the-bitrate-of-mp3-ogg-and-opus-files.md) | DONE | 06, 07, 08 |
| 77 | [Settle the GPL terms of the Microsoft runtime files](mvp/77-settle-the-gpl-terms-of-the-microsoft-runtime-files.md) | DONE | 66 |

## Cancelled by the 2026-10-10 pivot

Melomae does not acquire audio and uses no online metadata service (SRS §1.5, §5.6). `docs/evidence/2026-10-10-pivot.md` records the reasons. The files stay for the record.

| # | Task | Status | Depends on |
| --- | --- | --- | --- |
| 02 | [Prove YouTube Music search and download through yt-dlp](mvp/02-prove-youtube-music-search-and-download-through-yt-dlp.md) | CANCELLED | 00 |
| 09 | [Add the MusicBrainz client with a shared rate limiter](mvp/09-add-the-musicbrainz-client-with-a-shared-rate-limiter.md) | CANCELLED | 00 |
| 10 | [Fetch cover art from the Cover Art Archive](mvp/10-fetch-cover-art-from-the-cover-art-archive.md) | CANCELLED | 09 |
| 11 | [Manage the yt-dlp and Deno binaries](mvp/11-manage-the-yt-dlp-and-deno-binaries.md) | CANCELLED | 02, 30 |
| 12 | [Match MusicBrainz tracks to YouTube Music candidates](mvp/12-match-musicbrainz-tracks-to-youtube-music-candidates.md) | CANCELLED | 02, 09, 11, 30 |
| 13 | [Download the best audio stream](mvp/13-download-the-best-audio-stream.md) | CANCELLED | 11, 12, 30 |
| 20 | [Browse MusicBrainz and enqueue releases](mvp/20-browse-musicbrainz-and-enqueue-releases.md) | CANCELLED | 16, 19 |
| 22 | [Review uncertain matches](mvp/22-review-uncertain-matches.md) | CANCELLED | 12, 21 |
| 30 | [Define the stream source interface](mvp/30-define-the-stream-source-interface.md) | CANCELLED | 00, 03 |

## Blocked tasks

| Task | Human input that clears it |
| --- | --- |
| — | No task is blocked. Tasks 27, 28, and 29 need bootstrap items before they can finish. |

After a board edit, run `python tasks/validate_board.py`. The task file and its board row must agree on the title, the status, and the dependencies. Every dependency must name a task that exists.

## Deferred backlog

| # | Task | Status | Depends on |
| --- | --- | --- | --- |
| B-001 | [Assess the macOS target](backlog/B-001-assess-the-macos-target.md) | TODO | 04 |
| B-002 | [Run the Android feasibility spike](backlog/B-002-run-the-android-feasibility-spike.md) | TODO | 01, 04 |
| B-003 | [Add a spectrogram view to the compare player](backlog/B-003-add-a-spectrogram-view-to-the-compare-player.md) | DONE | 23 |
| B-004 | [Offer a faster reduced-precision model](backlog/B-004-offer-a-faster-reduced-precision-model.md) | TODO | 01, 04 |
| B-005 | [Stream decoding and encoding for very long inputs](backlog/B-005-stream-decoding-and-encoding-for-very-long-inputs.md) | TODO | 04, 05 |
| B-006 | [Add signed in-app updates](backlog/B-006-add-signed-in-app-updates.md) | TODO | 27, 28 |
| B-007 | [Use MusicBrainz streaming links as the first match source](backlog/B-007-use-musicbrainz-streaming-links-as-the-first-match-source.md) | CANCELLED | 12, 30 |
| B-008 | [Trim non-music sections with SponsorBlock](backlog/B-008-trim-non-music-sections-with-sponsorblock.md) | CANCELLED | 02, 12, 13 |
| B-009 | [Add a Bandcamp source](backlog/B-009-add-a-bandcamp-source.md) | CANCELLED | 30, 17 |
| B-010 | [Add a SoundCloud source](backlog/B-010-add-a-soundcloud-source.md) | CANCELLED | 30, 17 |
| B-011 | [Identify files with an online metadata service](backlog/B-011-identify-files-with-an-online-metadata-service.md) | TODO | 15 |
| B-012 | [Offer optional hosted restore](backlog/B-012-offer-optional-hosted-restore.md) | TODO | 17 |
| B-013 | [Check the losing error in the competing-transition test](backlog/B-013-check-the-losing-error-in-the-competing-transition-test.md) | TODO | 14 |
| B-014 | [Make the gate independent of NODE_ENV](backlog/B-014-make-the-gate-independent-of-node-env.md) | TODO | 00 |
| B-015 | [Test padded audio in laced Matroska blocks](backlog/B-015-test-padded-audio-in-laced-matroska-blocks.md) | TODO | 03 |
| B-016 | [Detect truncated MP3 files without a frame-count header](backlog/B-016-detect-truncated-mp3-files-without-a-frame-count-header.md) | TODO | 03 |
| B-017 | [Support Opus mapping family 255 and unassigned channels](backlog/B-017-support-opus-mapping-family-255-and-unassigned-channels.md) | TODO | 03 |
| B-018 | [Terminate Matroska masters at root and new-document boundaries](backlog/B-018-terminate-matroska-masters-at-root-and-new-document-boundaries.md) | TODO | 03 |
| B-019 | [Test packet loss and decoder error paths](backlog/B-019-test-packet-loss-and-decoder-error-paths.md) | TODO | 03 |
| B-020 | [Measure the upper band at high input rates](backlog/B-020-measure-the-upper-band-at-high-input-rates.md) | TODO | 03 |
| B-021 | [Let the user choose the default triage selection](backlog/B-021-let-the-user-choose-the-default-triage-selection.md) | TODO | 24 |
| B-022 | [Test the encoder error-cleanup paths](backlog/B-022-test-the-encoder-error-cleanup-paths.md) | TODO | 06 |
| B-023 | [Reject unrepresentable chunk settings](backlog/B-023-reject-unrepresentable-chunk-settings.md) | TODO | 04 |
| B-024 | [Bound triage memory on long files](backlog/B-024-bound-triage-memory-on-long-files.md) | TODO | 16 |
| B-025 | [Explain a zero cutoff in triage](backlog/B-025-explain-a-zero-cutoff-in-triage.md) | TODO | 16 |
| B-026 | [Handle directory cycles in the triage scan](backlog/B-026-handle-directory-cycles-in-the-triage-scan.md) | TODO | 16 |
| B-027 | [Verify a cached ONNX Runtime library](backlog/B-027-verify-a-cached-onnx-runtime-library.md) | TODO | 33 |
| B-028 | [Make the encode temporary file name unique](backlog/B-028-make-the-encode-temporary-file-name-unique.md) | TODO | 03 |
| B-029 | [Isolate the MP4 decode test files](backlog/B-029-isolate-the-mp4-decode-test-files.md) | TODO | 34 |
| B-030 | [Harden test temporary paths](backlog/B-030-harden-test-temporary-paths.md) | TODO | 34 |
| B-031 | [Measure chunk timing medians and output parity](backlog/B-031-measure-chunk-timing-medians-and-output-parity.md) | DONE | 05 |
| B-032 | [Check the chunk budget arithmetic for overflow](backlog/B-032-check-the-chunk-budget-arithmetic-for-overflow.md) | TODO | 05 |
| B-033 | [Correct the chunk budget record anchors](backlog/B-033-correct-the-chunk-budget-record-anchors.md) | TODO | 05 |
| B-034 | [Verify a cached cargo-deny binary again](backlog/B-034-verify-a-cached-cargo-deny-binary-again.md) | TODO | 26 |
| B-035 | [Tie the nested-notice exclusions to the resolved features](backlog/B-035-tie-the-nested-notice-exclusions-to-the-resolved-features.md) | TODO | 26 |
| B-036 | [Label GPL license files by their real version](backlog/B-036-label-gpl-license-files-by-their-real-version.md) | TODO | 26 |
| B-037 | [Cover every cancel stage in the restore tests](backlog/B-037-cover-every-cancel-stage-in-the-restore-tests.md) | TODO | 07 |
| B-038 | [Cover awkward names, multichannel input, and Opus output in the CLI tests](backlog/B-038-cover-awkward-names-multichannel-input-and-opus-output-in-the-cli-tests.md) | TODO | 07 |
| B-039 | [Compare the restore against the golden at the reference settings](backlog/B-039-compare-the-restore-against-the-golden-at-the-reference-settings.md) | TODO | 07 |
| B-040 | [Publish the restore output exclusively](backlog/B-040-publish-the-restore-output-exclusively.md) | TODO | 07 |
| B-041 | [Report a failed temporary file removal](backlog/B-041-report-a-failed-temporary-file-removal.md) | TODO | 06 |
| B-042 | [Compare complete pictures in the tag write check](backlog/B-042-compare-complete-pictures-in-the-tag-write-check.md) | TODO | 15 |
| B-043 | [Honor the ID3v2.4 extended header in the raw frame count](backlog/B-043-honor-the-id3v2-4-extended-header-in-the-raw-frame-count.md) | TODO | 15 |
| B-044 | [Keep equal described and plain comments apart](backlog/B-044-keep-equal-described-and-plain-comments-apart.md) | TODO | 15 |
| B-045 | [Make the Group B assertions match their messages](backlog/B-045-make-the-group-b-assertions-match-their-messages.md) | TODO | 15 |
| B-046 | [Map the Group B tag frames](backlog/B-046-map-the-group-b-tag-frames.md) | TODO | 15 |
| B-047 | [Report a value that fails numeric conversion](backlog/B-047-report-a-value-that-fails-numeric-conversion.md) | TODO | 15 |
| B-048 | [Carry the payloads of mapped frames](backlog/B-048-carry-the-payloads-of-mapped-frames.md) | TODO | 15 |
| B-049 | [Split ID3v2.3 slash values when confirmed](backlog/B-049-split-id3v2-3-slash-values-when-confirmed.md) | TODO | 15 |
| B-050 | [Write repeated WOAR frames in WAV](backlog/B-050-write-repeated-woar-frames-in-wav.md) | TODO | 15 |
| B-051 | [Add a density option](backlog/B-051-add-a-density-option.md) | TODO | 19 |
| B-052 | [Add a sources pane and a file inspector to the Restore screen](backlog/B-052-add-a-sources-pane-and-a-file-inspector-to-the-restore-screen.md) | TODO | 24 |
| B-053 | [Decide the scope of live system-audio restore](backlog/B-053-decide-the-scope-of-live-system-audio-restore.md) | TODO | — |
| B-054 | [Blind-test the restore on a streamed source with matched loudness](backlog/B-054-blind-test-the-restore-on-a-streamed-source-with-matched-loudness.md) | TODO | 07 |
| B-055 | [Test whether Windows process loopback captures a muted app](backlog/B-055-test-whether-windows-process-loopback-captures-a-muted-app.md) | TODO | — |
| B-056 | [Measure the time receptive field of the stock model](backlog/B-056-measure-the-time-receptive-field-of-the-stock-model.md) | TODO | 01 |
| B-057 | [Export a stateful streaming model](backlog/B-057-export-a-stateful-streaming-model.md) | TODO | B-056 |
| B-058 | [Measure live restore speed on the GPU](backlog/B-058-measure-live-restore-speed-on-the-gpu.md) | TODO | B-057, 08 |
| B-059 | [Prototype live restore through a virtual cable on Windows](backlog/B-059-prototype-live-restore-through-a-virtual-cable-on-windows.md) | TODO | B-058 |
| B-060 | [Choose the shipped Windows capture path](backlog/B-060-choose-the-shipped-windows-capture-path.md) | TODO | B-055, B-059 |
| B-061 | [Stop the buffer copy when the sample rate already matches](backlog/B-061-stop-the-buffer-copy-when-the-sample-rate-already-matches.md) | TODO | 03, 05 |
| B-062 | [Stop a second app instance from requeueing live jobs](backlog/B-062-stop-a-second-app-instance-from-requeueing-live-jobs.md) | DONE | 14, 17 |
| B-063 | [Reject chunk settings that the crossfade cannot hold](backlog/B-063-reject-chunk-settings-that-the-crossfade-cannot-hold.md) | TODO | 04 |
| B-064 | [Keep the real path when a file name is not valid Unicode](backlog/B-064-keep-the-real-path-when-a-file-name-is-not-valid-unicode.md) | TODO | 16 |
| B-065 | [Treat mu-law and A-law WAV files as lossy](backlog/B-065-treat-mu-law-and-a-law-wav-files-as-lossy.md) | TODO | 16 |
| B-066 | [Count the FLAC encoder buffer in the memory reserve](backlog/B-066-count-the-flac-encoder-buffer-in-the-memory-reserve.md) | TODO | 05, 06 |
| B-067 | [Typecheck the Vite configuration files in the gate](backlog/B-067-typecheck-the-vite-configuration-files-in-the-gate.md) | TODO | 00 |
| B-068 | [Put a timeout on the pinned downloads](backlog/B-068-put-a-timeout-on-the-pinned-downloads.md) | TODO | 00 |
| B-069 | [Run the GPU path on Linux](backlog/B-069-run-the-gpu-path-on-linux.md) | TODO | 08 |
| B-070 | [Re-measure the four-minute CPU speed at the shipping chunk](backlog/B-070-re-measure-the-four-minute-cpu-speed-at-the-shipping-chunk.md) | DONE | 46, 63 |
| B-071 | [Download the CUDA runtime on Linux on demand](backlog/B-071-download-the-cuda-runtime-on-linux-on-demand.md) | TODO | B-069, 37, 38 |
| B-073 | [Offer ID3v2.3 tags for old MP3 players](backlog/B-073-offer-id3v2-3-tags-for-old-mp3-players.md) | TODO | 76 |
| B-074 | [Keep the tag and peak notes of a finished song after a restart](backlog/B-074-keep-the-tag-and-peak-notes-of-a-finished-song-after-a-restart.md) | DONE | 21 |
| B-075 | [Find where the model moves its output 25 ms early](backlog/B-075-find-where-the-model-moves-its-output-25-ms-early.md) | DONE | — |
| B-079 | [Make the timing check of a restored chunk cheaper](backlog/B-079-make-the-timing-check-of-a-restored-chunk-cheaper.md) | TODO | — |
| B-080 | [Keep the end of a short clip on time when every run is early](backlog/B-080-keep-the-end-of-a-short-clip-on-time-when-every-run-is-early.md) | TODO | B-075 |
| B-081 | [Put the release job and its two channels under test](backlog/B-081-put-the-release-job-and-its-two-channels-under-test.md) | DONE | — |
| B-082 | [Tidy the Restore list and hide the browser menu](backlog/B-082-tidy-the-restore-list-and-hide-the-browser-menu.md) | DONE | — |

Each backlog record states why it does not block the MVP. Each record also states its promotion condition.

B-053 to B-060 are one group: live restore of the audio that the machine plays. B-053 is the owner's scope decision, and it comes first. B-054 and B-055 are cheap tests that can run at any time. The group comes from a research handoff of 2026-10-30. Each record marks its unverified claims.

Tasks 43 to 45, B-061 to B-068, and R-002 to R-005 come from the ponytail audit of 2026-11-11 at `master` `23f0bcf`. The audit read the code and ran nothing. Each record marks the claims that nobody measured.

## Refactor records

Refactor records describe a structural change with no confirmed visible defect. They live in `tasks/refactor`. They use the backlog template and replace "Why this does not block MVP" with "Why this is a refactor". The executor does not select them. The owner promotes one to a numbered task first.

| # | Task | Status | Depends on |
| --- | --- | --- | --- |
| R-001 | [Remove the Vite and Tauri starter leftovers](refactor/R-001-remove-the-vite-and-tauri-starter-leftovers.md) | TODO | — |
| R-002 | [Give the store and triage tests one temporary-database helper](refactor/R-002-give-the-store-and-triage-tests-one-temporary-database-helper.md) | TODO | 34 |
| R-003 | [Merge the three pinned-download scripts](refactor/R-003-merge-the-three-pinned-download-scripts.md) | TODO | 00 |
| R-004 | [Read the job row once in transition_job](refactor/R-004-read-the-job-row-once-in-transition-job.md) | TODO | 14 |
| R-005 | [Remove the unused melomae_core::VERSION constant](refactor/R-005-remove-the-unused-melomae-core-version-constant.md) | TODO | 00 |

## Proposals

A proposal is a design document that is not yet work. Interface proposals live in `tasks/ux`. A proposal has no identifier and no board row, and the validator does not read it. When the owner accepts one, its work goes into numbered records that link back to it.

| Proposal | Owner decision |
| --- | --- |
| [Interface proposal](ux/interface-proposal.md) | Accepted with the MVP ruling on 2026-11-11. |
