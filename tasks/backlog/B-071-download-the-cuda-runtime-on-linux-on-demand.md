# B-071 — Download the CUDA runtime on Linux on demand

**Status:** TODO
**Severity:** Future-deferred non-MVP
**Depends on:** B-069, 37, 38

## Impact

A Linux user gets no CUDA download from the app. The GPU engine path works on Linux when a developer points it at a library folder (B-069). The consent-gated download that fills that folder exists for Windows only.

## Evidence

- `default_plan` in `crates/melomae-core/src/cuda_download.rs` returns an empty archive list off Windows. `download_archive` off Windows returns a Windows-only error. The hash helpers carry `cfg(windows)` gates.
- The `RUNTIME_NAME` and `PROVIDER_NAME` constants in `crates/melomae-core/src/cuda_download.rs` fix the runtime and provider names to `.dll` names. Extraction in `extract_archive` accepts `.dll` members only.
- The `[target.'cfg(windows)'.dependencies]` table in `crates/melomae-core/Cargo.toml` enables the download client on Windows only. The same file pins `zip` with the `deflate` feature only.
- The NVIDIA CUDA manifest `redistrib_12.9.1.json` (read 2026-12-31) serves each component under the platform key `linux-x86_64`, not `linux-x64`. Each entry gives a relative path, a SHA-256, and a size. The Linux archives are `.tar.xz` files.
- The NVIDIA cuDNN manifest `redistrib_9.27.0.json` (read 2026-12-31) gives a `cuda12` variant under `linux-x86_64` with a SHA-256 and a size. Its archive is also `.tar.xz`.
- The Microsoft GitHub release `v1.31.1` assets include `onnxruntime-linux-x64-gpu_cuda12-1.31.1.tgz`. The release API digest for that asset reads `57cd51f677eca19a269cdba31b0c16c15d73a8feea41f170aa8b750447ab1f70`.
- The `onnxruntime-cuda-12` Azure feed answers a range request for the `microsoft.ml.onnxruntime.gpu.linux` 1.31.1 package with a redirect (checked 2026-12-31). That feed publishes no hash in a manifest.
- The Windows driver floors in `cuda_download.rs` name Windows drivers. No Linux driver floor exists in code. Task 37 records one cuDNN footnote value for Linux drivers. The base CUDA 12.x Linux floor has no reading in a task record yet.
- The WSL2 run for B-069 assembled one flat folder from the manifest archives and the GitHub ORT archive. The folder held the versioned libraries and their soname symlinks. The GPU parity test passed from that folder with no preload of `libnvJitLink.so.12`.
- One marked test carries its mark for path rules and not for the download. `traversing_tag_and_file_names_are_rejected` in `crates/melomae-core/tests/cuda_download.rs` holds the Windows-only mark. `validate_plan_names` in `crates/melomae-core/src/cuda_download.rs` splits names with `Path::components`. That split follows the host separator only. On Linux the tag `a\b` and the file name `C:\evil.zip` each hold one normal path component. `validate_plan_names` accepts both names on Linux. The mark text names the download as the reason. The reason gap is path semantics.
- Two unmarked tests pass on Linux through the stub error only. `cut_connection_leaves_no_library_set` asserts an error result and no partial library set. `never_answers_fails_after_the_stall_limit` asserts a download error and a bounded wait. The off-Windows download stub returns a download error before any server contact. Both tests pass on Linux without a cut connection and without a stall. Their Linux pass proves error-ness only. Their Windows pass exercises the server paths.

## Why this does not block MVP

The MVP GPU target is Windows (task 08). A Linux user keeps the CPU path today. B-069 gives a developer path that needs no download code.

## Expected behavior

With accepted consent, the app downloads the pinned Linux archives from their original sources, checks each SHA-256 against the official manifest, extracts the libraries with their soname links, and points the GPU engine at the folder. On decline, the app downloads nothing and the job runs on the CPU. When the Linux download exists, remove every `cfg_attr(not(windows), ignore = "the CUDA download is Windows-only until B-071")` mark from `crates/melomae-core/tests/cuda_download.rs`.

## What the Linux download still needs

- A source choice for the ORT GPU Linux build with a manifest hash. The GitHub asset has an API digest. The Azure feed package has no manifest hash.
- `tar.xz` extraction with symlink handling. The current extraction code reads zip archives and writes regular files only.
- A Linux TLS choice for the download client. The webpki root store failed the license check for Windows in task 37.
- Linux driver floors for the probe gate, read from the live CUDA and cuDNN documents.
- Measured extracted sizes for each Linux archive under the chosen extraction rule.
- A decision on the `libnvjitlink` archive. The B-069 folder held the file and the parity run passed with no preload of it.
- A separator rule in `validate_plan_names`. The rule refuses both path separators and drive letters on every system. It refuses a backslash name and a drive-letter name on Linux and on Windows. `traversing_tag_and_file_names_are_rejected` then runs unmarked on both systems. This rule needs no download and can land before the Linux download.

## Promotion condition

A Linux release is planned (task 28), or a Linux user needs the download instead of a developer folder.

## Acceptance criteria

- [ ] A Linux machine with an empty cache runs a GPU restore after the accepted download.
- [ ] A declined consent downloads nothing and the job runs on the CPU.
- [ ] Each archive hash matches the official manifest or release digest in the plan.
- [ ] `validate_plan_names` refuses both separators and drive letters on every system. `traversing_tag_and_file_names_are_rejected` runs unmarked on Linux and Windows.
- [ ] `pnpm verify` passes.
