# 37 — Download the CUDA runtime on demand

**Status:** TODO
**Phase:** 1 — Restoration engine
**Depends on:** 08, 38
**SRS:** §6
**Stack:** §C, §J
**Assigned to:** Agent
**Started:** 2026-12-30, base `c8ed8e699774cdd09221fd1da82887b11b0b2b43` (task 38 commit), branch `lane/cuda-download`.
**Outcome:** The core module `crates/melomae-core/src/cuda_download.rs` detects, downloads, verifies, extracts, and caches the pinned set under the consent gate of SRS §11.12. The settings store keeps the consent choice. The API refuses a download without `accepted`. On decline nothing downloads and the outcome reports the CPU. The module exposes the agreement names and links as data for tasks 19 and 25. No UI exists yet. Crate choice: `ureq` 3 with `native-tls-no-default` and the platform root store, plus `zip` 2 with the `deflate` feature only. Reason: the core is synchronous with an `AtomicBool` cancel flag, so a blocking client that streams the body as `Read` fits the restore pipeline. `reqwest` blocking would pull tokio, hyper, and tower into `melomae-core`. The default Rustls setup pulls `webpki-root-certs` under CDLA-Permissive-2.0. That license fails `cargo deny check licenses`, and no allow-list entry was added. Native TLS uses SChannel and the Windows certificate store. The download dependency is Windows-only. The CUDA path is Windows-only today. Red first: the new tests failed with `unresolved import melomae_core::cuda_download` (`.claygo/rep/37-red.txt`). Green at the fix round 4 head: 43 local-server tests pass, 9 lib tests pass, and 5 cases stay ignored (the probe and the real downloads). `cargo deny check licenses` passes. `tools/generate_notices.py` ran and its output is committed. Detection sits behind `CudaProbe`. The default `NvidiaSmiProbe` fills name and driver version today. The lane A query on `lane/gpu-query` goes in that probe. It must fill `compute_capability` and `free_memory_bytes` for the same device. No second query was written. Real proof on 2026-12-30: `real_download_into_empty_cache` downloaded the six pinned archives (2994373206 bytes in total) into an empty cache at `.claygo/dl/real-cache-g1` and installed 21 libraries. The full cuDNN archive hash matches the task 38 pin. `real_gpu_restore_from_downloaded_cache` then ran a GPU restore on the parity fixture from that cache in a `heavy` slot. It passed. Fix round on 2026-12-30: downloads now persist in `cache/downloads/<tag>` and resume with range requests. A 200 answer restarts an archive. A 416 answer deletes the kept bytes and restarts. Verification runs right after each archive. A wrong hash deletes that archive. An oversized body stops at once. Timeouts bound stalls. A dropped connection retries up to 3 attempts. The disk gate names the needed and free bytes. The probe reads driver, compute capability, and free memory from `nvidia-smi` with no console window. A driver under 528.33 or a compute capability outside the cuDNN 9.27 list reports a typed CPU reason and downloads nothing. Extraction checks the cancel flag between copy chunks. The duplicate `sha2` dev-dependency is gone. The tests compile without it. Fix round 3 on 2026-12-30: the driver gate uses 570.65 for the Blackwell capabilities and 528.33 otherwise. The probe returns the first passing GPU. Agreements link the manifest license text of each pinned archive, with its date in the name. Staging sits inside the locked downloads folder and leftovers sweep at the start. Install replaces by rename to a trash sibling, so a loaded old library does not block it. Tag and file names must be one path component. The client is https-only for the production plan. Fix round 4 on 2026-12-31: extraction keeps the exact license text of each archive at `licenses/<component>-LICENSE.txt` beside the installed libraries. An archive with no license file fails extraction. Agreement links open the CUDA 12.9.1 EULA page for cudart, cuBLAS, and cuFFT, and the manifest text for cuRAND and cuDNN. The cuDNN redist text differs from its archive text in quote glyphs only. Both read v. February 22, 2022 over 305 lines. Task 38 records the text comparisons. The `pnpm verify` box stays open for the orchestrator gate.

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
- [ ] `pnpm verify` passes.
