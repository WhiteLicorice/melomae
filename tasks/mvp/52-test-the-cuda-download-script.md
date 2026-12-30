# 52 — Test the CUDA download script

**Status:** TODO
**Phase:** 1 — Restoration engine
**Depends on:** 08
**SRS:** §6
**Stack:** §C
**Assigned to:** Agent
**Started:** 2026-12-30 at `a31614c`, clean tree. The file `tools/tests/test_fetch_cuda.py` already existed at that commit with archive level tests. The install level cases were missing.
**Outcome:** Added five install level tests to `tools/tests/test_fetch_cuda.py`. A matching archive is reused with an exploding fetch stub. The files land flat in `lib/` and the marker holds the name and hash. A wrong hash raises `ChecksumError` and leaves no tag folder, no staging folder, and no archive. A complete install returns without a download. Extraction skips a library for `runtimes/win-arm64` and `runtimes/linux-x64`. Extraction skips a member with `..` parts. Each new test failed with its defect put in (`52-red.txt` in the run records). The checksum test failed with DID NOT RAISE. The reuse and complete tests failed in the exploding stub. The other rid test took the linux bytes. The traversal test found `evil.dll` in the destination. Green: `pytest tools/tests/test_fetch_cuda.py tools/tests/test_fetch_onnxruntime.py` in a build slot gave 20 passed. The production script is unchanged.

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
