# 52 — Test the CUDA download script

**Status:** TODO
**Phase:** 1 — Restoration engine
**Depends on:** 08
**SRS:** §6
**Stack:** §C
**Assigned to:** Agent
**Started:** 2026-12-30 at `a31614c`, clean tree. The file `tools/tests/test_fetch_cuda.py` already existed at that commit with archive level tests. The install level cases were missing. The fix round from review R9 started on 2026-12-30 at `0b126638eaf64c6321e5294d72de995c51ba3543`.
**Outcome:** Round one added five install level tests. A matching archive is reused with an exploding fetch stub. The files land flat in `lib/` and the marker holds the name and hash. A wrong hash raises `ChecksumError` and leaves no tag folder, no staging folder, and no archive. A complete install returns without a download. Extraction skips a library for `runtimes/win-arm64` and `runtimes/linux-x64`. Extraction skips a member with `..` parts. The fix round changed the wrong hash test. The test now replaces `extract_libraries` with a stub that raises `AssertionError`. The remnant checks for the tag folder, the staging folder, and the archive stay in the test. The fix round added a test for a library outside `lib`, `bin`, and `native`. The audit of the rest of the module found more unguarded checks. It added guards for the marker clause and the runtime clause of `is_complete`. It added a test for the required provider check in `install_all`. It added a test for replacement of an incomplete tag folder. It added tests for the `assets` list and for `main` on a non Windows platform. Existing extraction tests now cover a directory entry. They cover a `runtimes` member without a rid. They cover upper case parent folders and an upper case suffix. Each guard failed with its defect put in the script by edit. The script was restored by edit after each run (`52-red.txt` in the run records, 19 runs). Green: `pytest tools/tests/test_fetch_cuda.py tools/tests/test_fetch_onnxruntime.py` in a build slot gave 25 passed. The CUDA file holds 15 tests. The production script is unchanged.

## Goal

Cover `tools/fetch_cuda.py` with tests, as the ffmpeg and ONNX Runtime fetchers already are.

## Evidence

- The task 08 review (finding 7) found no `tools/tests/test_fetch_cuda.py`. Only `test_fetch_ffmpeg.py` and `test_fetch_onnxruntime.py` exist.
- The checksum check (`tools/fetch_cuda.py:132-149`) ran only on its first real download.

## Scope

1. Add `tools/tests/test_fetch_cuda.py`, with the injected fetch and a temporary folder: a matching hash reuses the archive, a wrong hash raises `ChecksumError` and extracts nothing, and the `.complete` marker skips the work.

## Acceptance criteria

- [x] The three cases pass, and a wrong hash fails before any extraction.
- [ ] `pnpm verify` passes.
