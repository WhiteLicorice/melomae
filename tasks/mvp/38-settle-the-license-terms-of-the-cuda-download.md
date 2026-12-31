# 38 — Settle the license terms of the CUDA download

**Status:** DONE
**Phase:** 5 — Packaging and release
**Depends on:** 08
**SRS:** §11
**Stack:** §C, §J
**Assigned to:** Owner
**Started:** 2026-12-30, base `a31614c691b4584f54da9e4a29331d5272c44e7b`, branch `lane/cuda-download`, clean tree.
**Outcome:** Scope steps 1, 2, 3, 5, 6, 7, and 8 are done. Step 4 is not done. The owner ruling on 2026-12-30 puts Decision 1 on hold in task 66. SRS §11.12 records Decisions 2 and 3 and states that Decision 1 is open in task 66. Task 37 and task 25 are amended. Task 66 and task 67 are filed. Tasks 27 and 28 now depend on task 66. The board validator passes. The Linux provider list is inferred. No legal conclusion is stated in this record. Batch gate on 2026-12-31, on the RTX 3060 Laptop machine, in two runs. The steps of `pnpm verify` ran on `b50dca1`: every step passed except `cargo test`, which stopped at `store_recovery`, because two tests used schema version 3 as a future version. Commit `a0432ab` corrected these two tests. The test targets from `store_recovery` on then passed on `e77a60d`, which differs from `b50dca1` only in those tests and in ticket text. Counts: board 145 records, unittest 12 passed, Vitest 35 passed, cargo 477 passed, 0 failed, 10 ignored, pytest 65 passed.

Addendum on 2026-12-31 (lane V, task 66). The owner decided that Melomae grants the Decision 1 permission. The hold is over. `LICENSE-EXCEPTIONS` now holds the permission text. SRS §11.12 records Decisions 1, 2, and 3. Tasks 27 and 28 no longer wait on task 66 for this decision. The permission is a grant from the Melomae side only. The NVIDIA agreements stay as they are. Nobody here had them reviewed by a lawyer.

## Goal

Decide, and record in the repository, the terms under which the app downloads and uses the NVIDIA CUDA libraries, so that task 37 does not ship on an open license question.

## Evidence

- The author ruled on 2026-10-14 that the app downloads CUDA automatically on a CUDA-capable device (task 37).
- The download holds NVIDIA binaries (CUDA runtime, cuBLAS, cuDNN), under NVIDIA's license terms, and the ONNX Runtime CUDA provider, under the MIT license. Task 08 `Outcome` records each component, its source URL, and its license.
- Melomae is GPL-3.0-only (SRS §11.1). The app loads the NVIDIA libraries at run time and does not bundle them in the installer.
- Research on 2026-10-18 read these live sources:
  - ONNX Runtime v1.28.3 on GitHub has two GPU builds: `onnxruntime-{win,linux}-x64-gpu_cuda13-1.28.3` and `gpu_cuda12`. The ONNX Runtime CUDA provider page lists CUDA 13.0 and cuDNN 9.x as the default for 1.28.x.
  - The `gpu_cuda13` Windows zip holds `onnxruntime.dll`, `onnxruntime_providers_cuda.dll`, `onnxruntime_providers_shared.dll`, `onnxruntime_providers_tensorrt.dll`, `LICENSE` (MIT), and `ThirdPartyNotices.txt` (331175 bytes). It holds no NVIDIA binary.
  - NVIDIA publishes the CUDA libraries at `https://developer.download.nvidia.com/compute/cuda/redist/` (manifest `redistrib_13.4.3.json`, release date 2026-10-13). It publishes cuDNN at `https://developer.download.nvidia.com/compute/cudnn/redist/` (manifest `redistrib_9.27.0.json`, release date 2026-09-29). Each manifest gives the archive path, size, SHA-256, and `license_path` for each component.
  - The `LICENSE.txt` in the CUDA archives is the CUDA Toolkit EULA, "Last updated: January 12, 2024". The web page `https://docs.nvidia.com/cuda/eula/` shows v13.4, January 26, 2026. The archive text and the web text are different versions.
  - The cuDNN `LICENSE.txt` is the NVIDIA SDK License Agreement and the cuDNN Supplement, "v. February 22, 2022". Supplement §2 makes "the runtime files .so and .dll" distributable. Supplement §4.1 licenses the SDK "only for use in systems with NVIDIA GPUs".
  - The CUDA EULA §1.2(5) and the cuDNN SLA §2.5 both say: "You may not use the SDK in any manner that would cause it to become subject to an open source software license."
  - Both NVIDIA agreements say that a person who does not accept the terms must not download or use the software. The user who downloads the files is the licensee.
  - GPLv3 §1 (`LICENSE`) excludes only "System Libraries" from the Corresponding Source. These are libraries in the normal packaging of a Major Component (kernel, window system, compiler). The CUDA runtime, cuBLAS, and cuDNN are not part of the operating system or the display driver. The GNU GPL FAQ entry `GPLIncompatibleLibs` says that a program that links a library outside that exception needs a permission from its copyright holders. It gives a GPLv3 §7 template.
  - SRS §11.1 records the owner as the only human author. `THIRD_PARTY_NOTICES.md` lists no GPL-only dependency. `r-efi` is `MIT OR Apache-2.0 OR LGPL-2.1-or-later`.
  - The archive sizes suggest that the Windows download is larger than the 1.5 GB that task 08 measured: cuDNN 9.27.0 `cuda13` is 1330 MB, cuBLAS 13.8.0.4 is 422 MB, and the ONNX Runtime `gpu_cuda13` zip is 349 MB.
- The author ruled on 2026-10-18:
  - Decision 1: add a GPLv3 §7 additional permission for the NVIDIA CUDA libraries.
  - Decision 2: the app downloads each component from its original source. Before the first download, the app shows the NVIDIA terms one time. If the user declines, the job runs on CPU.
- The owner ruled on 2026-12-30 to build the download by Decision 2. Decision 3 follows from it. Decision 1 stays on hold in task 66. No permission text was written. No `LICENSE-EXCEPTION` file was written.
- Live reading on 2026-12-30:
  - Scope step 1. The command `dumpbin /dependents` on `.cache/cuda/v1.31.1-cuda12/lib/onnxruntime_providers_cuda.dll` lists these NVIDIA dependencies: `cublasLt64_12.dll`, `cublas64_12.dll`, `cudart64_12.dll`, and `nvcuda.dll`. The last file comes from the display driver. No download provides it. The same command on `onnxruntime_providers_tensorrt.dll` lists `cublas64_12.dll`, `cudart64_12.dll`, and `cudnn64_9.dll` as its NVIDIA dependencies. That provider does not run in Melomae. It is recorded here for completeness only.
  - Scope step 1, Linux. No Linux provider library exists in this Windows worktree. The Linux list in this record is inferred from the engine preload list at `crates/melomae-core/src/inference/onnx.rs:134-141`. That inference is marked as such. A Linux `readelf -d` reading stays open work.
  - Scope step 2. The pinned provider is the CUDA 12 build. The feed name is `onnxruntime-cuda-12`. The import table lists CUDA 12 library names. Task 08 pinned CUDA 12.9 wheels for that reason. The cuDNN variant for the pin is `cuda12`, not `cuda13`.
  - Scope step 3. The table below records each component. The SHA-256 and the size come from the manifest or the package. Each full download on 2026-12-30 re-hashed to the recorded SHA-256, except the cuDNN archive. The cuDNN license text comes from a range read of the first 8 MiB of the archive. The full-archive hash check stays with the task 37 real download.
  - Scope step 8. The GPU package `ThirdPartyNotices.txt` is 344457 bytes with SHA-256 `c53a76501ef60db6f865f20599f220761201ac4057683acefdab37d861b86622`. The CPU file in `.cache/onnxruntime/v1.31.1/` has the same size and the same hash. The two `LICENSE` files are also identical at 1094 bytes with SHA-256 `c250d6278f0b47a6439fb7592b08b58a55eb9f535aa49a1db63211c3f982b674`. The notices file keeps the CPU copy. No change is needed.
  - Addendum on 2026-12-31 (fix round 4). The agreement links open these texts. cudart, cuBLAS, and cuFFT link `https://docs.nvidia.com/cuda/archive/12.9.1/eula/index.html`. That page answers 200 and reads "Last updated: January 7, 2025". Their redist `LICENSE.txt` files read January 12, 2024 and do not match the archive texts of January 12, 2025. cuRAND links its redist `LICENSE.txt`. Its text equals the archive text after line-end normalization. Both read January 12, 2024. cuDNN links its redist `LICENSE.txt`. Its text differs from the archive text after line-end normalization in quote glyphs only. Both texts share 305 lines and read v. February 22, 2022. It is the same agreement text in a different quote encoding, so the redist link stays for cuDNN. The CUDA EULA page is a different agreement and does not link for cuDNN. The download keeps the exact license text of each archive in a `licenses` folder beside the installed libraries (task 37). This addendum states facts about the texts. It states no legal conclusion.

| Component | Version | Archive URL | Size | SHA-256 | License_path (manifest) | License read inside the archive |
|---|---|---|---|---|---|---|
| ONNX Runtime GPU build (Microsoft) | 1.31.1 | `https://aiinfra.pkgs.visualstudio.com/PublicPackages/_packaging/onnxruntime-cuda-12/nuget/v3/flat2/microsoft.ml.onnxruntime.gpu.windows/1.31.1/microsoft.ml.onnxruntime.gpu.windows.1.31.1.nupkg` | 250515952 | `bf578833d5e15f593ce54dd504abcd2195d44b0761da0ff47cd249984c034a7f` | none (feed package) | `LICENSE`, MIT License, 1094 bytes |
| CUDA Runtime (cudart) | 12.9.79 | `https://developer.download.nvidia.com/compute/cuda/redist/cuda_cudart/windows-x86_64/cuda_cudart-windows-x86_64-12.9.79-archive.zip` | 3521238 | `179e9c43b0735ffe67207b3da556eb5a0c50f3047961882b7657d3b822d34ef8` | `cuda_cudart/LICENSE.txt` | `cuda_cudart-windows-x86_64-12.9.79-archive/LICENSE`, NVIDIA Software License Agreement and CUDA Supplement, Last updated: January 12, 2025 |
| CUDA cuBLAS | 12.9.1.4 | `https://developer.download.nvidia.com/compute/cuda/redist/libcublas/windows-x86_64/libcublas-windows-x86_64-12.9.1.4-archive.zip` | 549755186 | `d534d98b0b453a98914dbf3adf47d7e84b55037abf02f87466439e1dcef581ed` | `libcublas/LICENSE.txt` | `libcublas-windows-x86_64-12.9.1.4-archive/LICENSE`, NVIDIA Software License Agreement and CUDA Supplement, Last updated: January 12, 2025 |
| CUDA cuFFT | 11.4.1.4 | `https://developer.download.nvidia.com/compute/cuda/redist/libcufft/windows-x86_64/libcufft-windows-x86_64-11.4.1.4-archive.zip` | 198361265 | `f26f80bb9abff3269c548e1559e8c2b4ba58ccb8acc6095bbc6404fc962d4b80` | `libcufft/LICENSE.txt` | `libcufft-windows-x86_64-11.4.1.4-archive/LICENSE`, NVIDIA Software License Agreement and CUDA Supplement, Last updated: January 12, 2025 |
| CUDA cuRAND | 10.3.10.19 | `https://developer.download.nvidia.com/compute/cuda/redist/libcurand/windows-x86_64/libcurand-windows-x86_64-10.3.10.19-archive.zip` | 67904600 | `d0411f0b8c07e90d0fb6e01bfa7a54c9cb80f2ddf67e4ded2d96a50e19aadad6` | `libcurand/LICENSE.txt` | `libcurand-windows-x86_64-10.3.10.19-archive/LICENSE`, NVIDIA Software License Agreement and CUDA Supplement, Last updated: January 12, 2024 |
| cuDNN (`cuda12` variant) | 9.27.0.42 | `https://developer.download.nvidia.com/compute/cudnn/redist/cudnn/windows-x86_64/cudnn-windows-x86_64-9.27.0.42_cuda12-archive.zip` | 1924314965 | `93949680d6499ad0f17fc1abb131825c9dd41b460844513f608e840e0c8ce72b` | `cudnn/LICENSE.txt` | `cudnn-windows-x86_64-9.27.0.42_cuda12-archive/LICENSE`, LICENSE AGREEMENT FOR NVIDIA SOFTWARE DEVELOPMENT KITS, v. February 22, 2022 |

The CUDA manifest is `redistrib_12.9.1.json` with release date 2025-06-05. The cuDNN manifest is `redistrib_9.27.0.json` with release date 2026-09-29. The manifest `license_path` values name a path at the redist root. The archive member that holds the license text has a different path. The table records both paths.

The Microsoft GitHub repository returned 404 in task 62. A check on 2026-12-30 returned 200 for `https://github.com/microsoft/onnxruntime`. The same check returned 200 for the `v1.31.1` asset `onnxruntime-win-x64-gpu_cuda12-1.31.1.zip` at 392924457 bytes. The pin stays on the Azure Artifacts feed. That feed is the source that `tools/fetch_cuda.py` pins. The recorded SHA-256 matches that pin.

## Decisions

1. **Additional permission.** On hold per the owner ruling on 2026-12-30. Task 66 holds this decision, its evidence, and its open risk. Decision 1 proposes that Melomae grant a GPLv3 §7 additional permission. The proposal would let a person convey Melomae combined with the NVIDIA CUDA runtime, cuBLAS, cuBLASLt, cuDNN, and any other NVIDIA library that the ONNX Runtime CUDA provider loads. The GPL does not apply to those NVIDIA libraries. Whether such a grant would satisfy CUDA EULA §1.2(5) and cuDNN SLA §2.5 is an open question for task 66. This lane states no legal conclusion.
   - Rejected: no permission, on the argument that the user makes the combination in private use (GPLv3 §2). The FSF treats a program designed for a library as a combined work, and a fork or distribution that conveys Melomae would have no clear permission.
2. **Original sources and a consent screen.** The app downloads the NVIDIA archives from `developer.download.nvidia.com` and the ONNX Runtime GPU build from the Microsoft GitHub release. Live note on 2026-12-30: the pin uses Microsoft's `onnxruntime-cuda-12` Azure Artifacts feed for the ONNX Runtime build. The evidence above gives the reason. Melomae does not host or mirror any NVIDIA file. Before the first download, the app shows one screen that names each NVIDIA agreement and links to it. The user accepts or declines. On decline, the app downloads nothing and the job runs on CPU. The app records the choice and does not ask again.
   - Rejected: a silent download with the terms on the attribution screen only, because the user would accept terms that the user never saw.
   - Rejected: Melomae hosts the files under the redistribution grant. CUDA EULA §1.1.2(5) then requires Melomae's terms to be consistent with NVIDIA's terms. Melomae would also have to host the measured 3.0 GB for each release (2994373206 bytes). One connection took 88 minutes at about 0.57 MB/s on 2026-12-30.
3. **Notices.** Melomae does not distribute the NVIDIA files, so `THIRD_PARTY_NOTICES.md` does not list them (SRS §11.6 covers bundled components). The attribution screen (task 25) names each downloaded NVIDIA component and links its agreement.

## Scope

1. List the NVIDIA libraries that the pinned ONNX Runtime CUDA provider loads. Read the import table of `onnxruntime_providers_cuda.dll` (`dumpbin /dependents`) and of `libonnxruntime_providers_cuda.so` (`readelf -d`). Do not guess the list from the documentation. The documentation does not give it for 1.20 and later.
2. Confirm that the CUDA major version pinned in task 08 matches the ONNX Runtime GPU build (`gpu_cuda13` or `gpu_cuda12`). Use the matching cuDNN variant from the manifest. If task 08 pinned CUDA 12, record why.
3. For each component, record the name, version, archive URL, SHA-256, license name, and license version. Read the license version from the `LICENSE.txt` inside the pinned archive, not from the web page. Record the date of the reading.
4. Write the §7 additional permission from the FSF template. Put it in a `LICENSE-EXCEPTION` file at the repository root, and name that file in `README.md` and in the `license` notes of `Cargo.toml`. Do not change the SPDX identifier `GPL-3.0-only` without a ruling.
5. Record Decisions 1 to 3 in `docs/melomae-srs.md` §11 as §11.12, in the form of §11.7 to §11.11: the decision, the sources, and the rejected options.
6. Amend task 37: replace "with no action from the user" with the consent screen of Decision 2, and add a test for the decline path.
7. Amend task 25: add the NVIDIA components to the attribution screen, shown only when the download is accepted.
8. Compare the GPU `ThirdPartyNotices.txt` with the CPU one that `THIRD_PARTY_NOTICES.md` reproduces. If they are different, decide which file the notices must carry and record the decision.

## Out of scope

- The download, verification, and cache code (task 37).
- The consent screen UI (task 37 and task 19).

## Open risk

- This risk now stands in task 66. Task 67 replaces the ported functions in `crates/melomae-core/src/inference/mod.rs`. The text below is the original risk record from task 38.
- The §7 permission must also cover the ported Apollo code (SRS §11.11). That code uses GPL-3.0-only as its CC BY-SA 4.0 Adapter's License. GPLv3 §7 says that a permission for the whole Program is "treated as though [it was] included in this License", and any person who conveys the work can remove it. So the permission should keep the license a BY-SA Compatible License. This is an inference. The owner must confirm it before step 4, or limit the permission to the files that the owner wrote.

## Acceptance criteria

- [x] Each downloaded component has a recorded license, license version, source URL, SHA-256, and decision.
- [x] The provider's NVIDIA dependencies come from its import tables, and the record names the command.
- [x] SRS §11.12 records Decisions 1 to 3 and the open risk. The owner ruling on 2026-12-30 changes this form. §11.12 records Decisions 2 and 3. Task 66 holds Decision 1 and the open risk. Lane V note on 2026-12-31: the owner decided Decision 1. §11.12 now records all three decisions. Task 66 records the audit and the permission text.
- [x] `LICENSE-EXCEPTION` holds the §7 additional permission, and `README.md` names it. Scope step 4 is not done per the owner ruling on 2026-12-30. Lane V note on 2026-12-31: step 4 stands done. The file name is `LICENSE-EXCEPTIONS` (plural) per the lane V brief.
- [x] Task 37 and task 25 are amended to match Decision 2 and Decision 3.
- [x] `pnpm verify` passes.
