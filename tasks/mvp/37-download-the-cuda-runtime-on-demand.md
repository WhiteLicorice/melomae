# 37 — Download the CUDA runtime on demand

**Status:** DONE
**Phase:** 1 — Restoration engine
**Depends on:** 08, 38
**SRS:** §6
**Stack:** §C, §J
**Assigned to:** Agent
**Started:** 2026-12-30, base `c8ed8e699774cdd09221fd1da82887b11b0b2b43` (task 38 commit), branch `lane/cuda-download`.
**Outcome:** The core module `crates/melomae-core/src/cuda_download.rs` detects, downloads, verifies, extracts, and caches the pinned set under the consent gate of SRS §11.12. The settings store keeps the consent choice. The API refuses a download without `accepted`. On decline nothing downloads and the outcome reports the CPU. The module exposes the agreement names and links as data for tasks 19 and 25. No UI exists yet. Crate choice: `ureq` 3 with `native-tls-no-default` and the platform root store, plus `zip` 2 with the `deflate` feature only. Reason: the core is synchronous with an `AtomicBool` cancel flag, so a blocking client that streams the body as `Read` fits the restore pipeline. `reqwest` blocking would pull tokio, hyper, and tower into `melomae-core`. The default Rustls setup pulls `webpki-root-certs` under CDLA-Permissive-2.0. That license fails `cargo deny check licenses`, and no allow-list entry was added. Native TLS uses SChannel and the Windows certificate store. The download dependency is Windows-only. The CUDA path is Windows-only today. Tests at this head: 45 local-server tests pass, 9 lib tests pass, and 5 cases stay ignored (the probe and the real downloads). `cargo deny check licenses` passes. `tools/generate_notices.py` output is committed. The duplicate `sha2` dev-dependency is gone. The tests compile without it. Detection sits behind `CudaProbe`. The default `NvidiaSmiProbe` queries name, driver version, compute capability, and free memory from `nvidia-smi` with no console window. Device selection returns the first GPU that passes the gate. The driver gate uses 570.65 for compute capabilities 12.1, 12.0, 10.3, and 10.0 and 528.33 for every other capability. A driver under the floor or a compute capability outside the cuDNN 9.27 list reports a typed CPU reason and downloads nothing. Real proof on 2026-12-30: `real_download_into_empty_cache` downloaded the six pinned archives (2994373206 bytes in total) into an empty cache at `.claygo/dl/real-cache-g1` and installed 21 libraries. The full cuDNN archive hash matches the task 38 pin. `real_gpu_restore_from_downloaded_cache` then ran a GPU restore on the parity fixture from that cache in a `heavy` slot. It passed. Downloads persist in `cache/downloads/<tag>` and resume with range requests. A 200 answer restarts an archive. A 416 answer deletes the kept bytes and restarts. Verification runs right after each archive. A wrong hash deletes that archive. An oversized body stops at once. Stall timeouts bound the wait for bytes. A dropped connection retries until the stall span expires. Each received chunk resets the stall deadline. The disk gate names the needed and free bytes and subtracts the kept archive bytes. Cancel ends a download promptly and stops the extraction copy between chunks. A failed or cancelled run leaves no partial library set. Staging sits inside the locked downloads folder on the same volume. Leftovers sweep at the start of the next locked run. The trash sweep matches only trash names with the three numeric parts that `trash_path` writes, so a sibling of a tag that extends this tag stays for its own run. Install replaces the old set by a rename swap through a trash sibling, so a loaded old library does not block it. Tag and file names must be one path component each. Plan validation runs first, before consent, probe, disk, and network. A plan that mixes http and https URLs fails validation with no request made. All-https plans and all-http plans keep working. The client is https-only for the production plan, whose URLs are all https. Extraction keeps the exact license text of each archive at `licenses/<component>-LICENSE.txt` beside the installed libraries. The first nested `LICENSE` or `LICENSE.txt` member wins and stays unchanged. An archive with no license file fails extraction. The `extracted_size` pins count the libraries and the kept license file. An existing install with a matching marker stays valid without a licenses folder. Agreement links open the CUDA 12.9.1 EULA page for cudart, cuBLAS, and cuFFT. They open the redist manifest text for cuRAND and cuDNN. The agreement names show the date of each linked text. The cuDNN redist text differs from its archive text in quote glyphs only over the same 305 lines. Both read v. February 22, 2022. Task 38 records the text comparisons. Batch gate on 2026-12-31, on the RTX 3060 Laptop machine, in two runs. The steps of `pnpm verify` ran on `b50dca1`: every step passed except `cargo test`, which stopped at `store_recovery`, because two tests used schema version 3 as a future version. Commit `a0432ab` corrected these two tests. The test targets from `store_recovery` on then passed on `e77a60d`, which differs from `b50dca1` only in those tests and in ticket text. Counts: board 145 records, unittest 12 passed, Vitest 35 passed, cargo 477 passed, 0 failed, 10 ignored, pytest 65 passed.

## Goal

When the machine has a CUDA-capable NVIDIA GPU, the app downloads the CUDA runtime that the GPU path needs, verifies it, and caches it, after the user accepts the NVIDIA terms on the consent screen (SRS §11.12). On decline, the app downloads nothing and the job runs on the CPU. The app records the choice and does not ask again.

## Evidence

- The author ruled on 2026-10-14: "Just download CUDA automatically if device is CUDA compatible. 1.5gb is nothing on modern systems." DirectML failed on the model's `ConvTranspose` node, and WinML is not reachable from the `ort` session builder (task 08 `Outcome`).
- The CUDA provider and its libraries do not fit the 150 MB installer budget (Stack §J). Task 08 measured about 1.5 GB: the ONNX Runtime CUDA provider, cuDNN 9, and cuBLAS.
- Task 08 adds `tools/fetch_cuda.py`, which fetches pinned archives with SHA-256 checks for the tests. This task gives the app the same behavior at run time.
- Driver floors, read on 2026-12-30. The CUDA 12.9.1 release notes, Table 2 (minor-version compatibility), state the Windows x86_64 floor for CUDA 12.x as `>=528.33`. The cuDNN v9.27.0 support matrix row "cuDNN 9.27.0 for CUDA 12.x" at `https://docs.nvidia.com/deeplearning/cudnn/backend/v9.27.0/reference/support-matrix.html` states Windows driver `>=527.41` and compute capabilities 12.1, 12.0, 10.3, and 10.0 with footnote 3. Footnote 3 reads: "Requires CUDA >=12.8, Linux driver >=570.26, and Windows driver >=570.65." The gate uses 570.65 for those four capabilities and 528.33 for every other capability.

## Scope

1. Detect a CUDA-capable NVIDIA GPU and its driver version.
2. Download the pinned archives from task 08, verify each SHA-256, and extract the libraries into the per-user app data folder.
3. Show progress and allow cancel. A failed or cancelled download leaves no partial library set, and the job runs on CPU.
4. Point the GPU device at the cached folder (the task 08 engine takes that folder).
5. Use the download only under SRS §11.12. Decision 1 of task 38 stays open in task 66. No installer ships before the owner decides task 66. Tasks 27 and 28 depend on task 66.

## Out of scope

- The device picker UI (task 19).

## Test-first plan

1. A test with a local file server serves the archives. A wrong hash, a cut connection, and a cancel each leave no library set and fall back to CPU.
2. A decline test sets the consent choice to declined in the settings store. The server counts its requests. The download makes no request, leaves no library set, and reports the CPU outcome.
3. A test with no accepted consent refuses to download. No request reaches the server.

## Acceptance criteria

- [x] A CUDA-capable machine with an empty cache runs a GPU restore after the accepted download.
- [x] A declined consent downloads nothing and the job runs on the CPU.
- [x] A machine with no NVIDIA GPU downloads nothing.
- [x] The new tests failed first for the expected reason.
- [x] `pnpm verify` passes.
