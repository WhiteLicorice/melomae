# 66 — Settle the GPLv3 section 7 permission for the CUDA download

**Status:** TODO
**Phase:** 5 — Packaging and release
**Depends on:** 67
**SRS:** §11
**Stack:** §C, §J
**Assigned to:** Owner
**Started:** 2026-12-31, base `93935b7b78a7a9e2370599f3815e48dd82979cea` (`integration/batch-2`), branch `lane/gpl-exception`, worktree `.claygo/wV`.
**Outcome:** The owner decided on 2026-12-31 that Melomae grants the permission. The earlier hold is over. `LICENSE-EXCEPTIONS` at the repository root states the permission. The notice at the top of `LICENSE` names that file. `README.md`, `CONTRIBUTING.md`, and the `Cargo.toml` license note name it too. The SPDX identifier stays `GPL-3.0-only`. No source file has a license header yet. `tools/add_license_headers.py` prepares the two-line header as a dry run (32 files). Open step (R37 F1): the orchestrator runs `python tools/add_license_headers.py --apply` at the end of the batch, when no lane edits those files, and commits the changed files. The permission covers only Melomae code that the project holds or has the right to license under `CLA.md`. It does not cover `tools/export/real_dsp.py`. The permission is a grant from the Melomae side only. The NVIDIA agreements stay as they are. Nobody here had them reviewed by a lawyer. This record states no legal conclusion of its own.

Audit (2026-12-31, lane V). No third-party GPL-only component stands in any binary. The full evidence is in `rep/V-report.md`. Short form: `cargo tree --edges normal` for `x86_64-pc-windows-msvc` and for `x86_64-unknown-linux-gnu` shows MPL-2.0 crates only (symphonia and its subcrates, cssparser and cssparser-macros, selectors, option-ext, dtoa-short) next to the workspace crates. Their source files carry the Exhibit A notice with no Exhibit B notice attached. `r-efi` (MIT OR Apache-2.0 OR LGPL-2.1-or-later) stands in neither target tree. The vendored C code is SQLite (public domain, `libsqlite3-sys` bundled amalgamation) and Opus (BSD-3-Clause, `opusic-sys`). `libdbus-sys` runs with `vendored` off. `ort` runs with `load-dynamic`, so ONNX Runtime loads at run time. The import tables of the built `melomae-cli.exe` and `melomae.exe` list Windows system libraries and the VC runtime only. The desktop shell does not link `melomae-core` yet (`src-tauri/src/lib.rs` holds the template `greet` command only). Production npm packages are MIT or Apache-2.0 OR MIT. The ONNX Runtime notices file contains no GPL-only component. Mbed TLS stands there under Apache-2.0. `tools/export/real_dsp.py` stands in no binary. Task 67 left no translated upstream code in the crates. The old function names stand in no Rust source file.

Contributor agreement. Eusef Karl Blancada (`evolto06`) signed CLA version 1.0 on 2026-12-30 (`CLA.md` signature table). Pull request 5 merged at `c7826572e7f39d7c08c3e9520611b2315d08c6c8`. CLA section 2 grants the owner the right to license a contribution with section 7 additional permissions. Two author identities stand in the history. `git shortlog -sn` shows them. No other human contributor stands in the history.

Sources, read live on 2026-12-31. The GNU GPL FAQ entry `GPLIncompatibleLibs` and GPLv3 section 7 at gnu.org. The FAQ template keeps its Corresponding Source sentence in braces. The FAQ says to remove that sentence when not everybody can distribute source for the libraries. NVIDIA libraries have no distributable source for the user. The permission therefore states the opposite sentence. The permission file says that the Corresponding Source does not include the listed libraries. Prior art, each read live on 2026-12-31: MuMax3 (`mumax/3`, `LICENSE` on `master`) uses the FSF template sentence with the CUDA Toolkit named in general terms and no Corresponding Source sentence. DiffRG (`satfra/DiFfRG`, `LICENSE.exceptions`) names the Toolkit, the runtime and driver libraries, CCCL, and the math libraries. Its normative text still requires the source of the NVIDIA parts in the Corresponding Source. That text does not match the owner plan. zako (`LazyGreed/zako`, `LICENSE-CUDA-EXCEPTION`) names `libcudart`, `libcuda`, `libcublas`, and `libcublasLt`. Its Corresponding Source sentence excludes the NVIDIA libraries. Nebula (`keepvaibin/nebula`, `NOTICE`) scopes its permission to code its holder holds. It states that the GPL does not extend to the listed libraries and that the Corresponding Source does not include their source. Nebula lists graphics libraries, not CUDA libraries. This lane copies no prior-art sentence. It follows the FSF template and the owner plan. The driver library stands in the permission because DiffRG and zako name it. The agreement name for the driver stays open. No driver version is pinned. The installed driver carries its own agreement. SPDX check: the SPDX exception index (read 2026-12-31) lists 86 exception identifiers and none for CUDA or NVIDIA. `GPL-3.0-only` therefore stays in the manifests. `cargo`, `cargo-deny`, and `tools/generate_notices.py` need no change for the identifier.

Installer and download checks. `tools/check_no_nvidia.py` fails on an NVIDIA file by name pattern or by company name. A planted copy of the real `cudart64_12.dll` under the name `payload.dll` failed the check by company name. Tasks 27 and 28 carry the check as an acceptance criterion, for the payload and for GitHub release assets. Each pinned download URL answered once on 2026-12-31 with a range request and no login. The five NVIDIA archives answered 206 with no redirect. The Microsoft feed answered 303 to its blob store and then 206. No NVIDIA gate stands in front of any URL. The graceful failures stand proved by tests. The empty folder case is `a_missing_preload_library_names_the_missing_file`. Lane V added `a_nonexistent_preload_folder_names_the_missing_file` and `a_single_missing_preload_library_names_that_file`. The declined consent case is `decline_downloads_nothing_and_reports_the_cpu` in `crates/melomae-core/tests/cuda_download.rs`.

Review R34 fixes (2026-12-31, lane V). A scan of every pinned DLL in `.cache/cuda/v1.31.1-cuda12/lib/` found the run time load names in the binaries. The provider, `cublasLt64_12.dll`, `cufft64_11.dll`, and `cudnn_engines_precompiled64_9.dll` load `nvrtc64_120_0.dll` by name. No pinned download provides that Windows file. The load comes from the machine. `cufft64_11.dll` loads `nvJitLink_120_0.dll` by name. No pinned download provides that file either. The Linux soname `libnvJitLink.so.12` stands confirmed in the member list of the CUDA 12.9.1 redist archive `libnvjitlink-linux-x86_64-12.9.86-archive.tar.xz` (manifest component `libnvjitlink` 12.9.86, read 2026-12-31). The Linux driver soname `libcuda.so.1` stands as a string in the Windows provider binary. Its use as the Linux load name stays inferred. No Linux binary was read. Each other NVIDIA name found in the scan stands either in `LICENSE-EXCEPTIONS` or out for a stated reason. The full list stands in `rep/V-report.md`. The guard test now reads the preload names from `onnx.rs` and the cuDNN names from the `ort` crate source. It failed on the pre-fix head for the missing nvrtc and nvJitLink names (`rep/R34-red.txt`).

Review R37 fixes (2026-12-31, lane V, option A for F7). The permission now names cuFFTW 11.4.1.4 (`cufftw64_11.dll`) and NVBLAS 12.9.1.4 (`nvblas64_12.dll`). Both files stand in the pinned extraction. No code path loads them by name. The sentence before the list now says downloads or loads. The version limit now covers modified versions of downloaded libraries and of non-downloaded libraries. SRS §11.12 states the same meaning. Linux names for cuFFTW and NVBLAS stay out. No recorded Linux archive member list in this ticket proves `libcufftw` or `libnvblas`. The Linux cuDNN names `libcudnn_ext.so.9` and `libcudnn_engines_tensor_ir.so.9` also stay out for the same reason. The guard test now fails when a new NVIDIA DLL stands in the extracted folder without an entry. The checker finds a zip by its end record. Text suffixes stay out of the name rule. A directory symlink or junction under the target fails by itself.

## Goal

Decide, and record in the repository, whether Melomae grants a GPLv3 section 7 additional permission for conveyance combined with the NVIDIA CUDA libraries. No installer ships before the owner decides. Tasks 27 and 28 depend on this task.

## Evidence

- The owner ruled on 2026-12-30 that Decision 1 of task 38 stays on hold. This task holds the evidence and the open risk that task 38 held for Decision 1. Lane G wrote no permission text for this decision. Lane G changed no license text, no license line in `README.md`, and no SPDX identifier.
- Melomae code is GPL-3.0-only (SRS §11.1). The app loads the NVIDIA libraries at run time. It does not bundle them in the installer. Task 37 downloads them on demand under Decision 2 of task 38.
- The CUDA EULA §1.2(5) and the cuDNN SLA §2.5 each say: "You may not use the SDK in any manner that would cause it to become subject to an open source software license." Task 38 records the sources for that quote.
- GPLv3 §1 (`LICENSE`) excludes only "System Libraries" from the Corresponding Source. The GNU GPL FAQ entry `GPLIncompatibleLibs` says that a program that links a library outside that exception needs a permission from its copyright holders. It gives a GPLv3 §7 template. Task 38 records that reading.
- Decision 1 of task 38 reads: Decision 1 proposes that Melomae grant a GPLv3 §7 additional permission. The proposal would let a person convey Melomae combined with the NVIDIA CUDA runtime, cuBLAS, cuBLASLt, cuDNN, and any other NVIDIA library that the ONNX Runtime CUDA provider loads. The GPL does not apply to those NVIDIA libraries. Whether such a grant would satisfy CUDA EULA §1.2(5) and cuDNN SLA §2.5 is an open question in this task. No permission exists today. This lane states no legal conclusion.
- The rejected option in task 38 reads: no permission, on the argument that the user makes the combination in private use (GPLv3 §2). The FSF treats a program designed for a library as a combined work. A fork or distribution that conveys Melomae would then have no clear permission.
- A permission can cover only material whose holder agrees. GPLv3 §7 says a person may place additional permissions on material "for which you have or can give appropriate copyright permission" (`LICENSE:365-367`).
- SRS §11.1 stated on an earlier date that git history shows the owner as the only human author. That statement is no longer true. `git shortlog -sn` at the base of this task shows a second contributor with 13 commits next to the owner with 261 commits. SRS §11.1 now states that fact. This task draws no legal conclusion from it.
- The owner also needs the agreement of each contributor whose material a permission must cover.

## Open risk

- The §7 permission must also cover the ported Apollo code (SRS §11.11). That code uses GPL-3.0-only as its CC BY-SA 4.0 Adapter's License. GPLv3 §7 says that a permission for the whole Program is "treated as though [it was] included in this License", and any person who conveys the work can remove it. So the permission should keep the license a BY-SA Compatible License. This is an inference from task 38. The owner must confirm it before any permission text is written, or limit the permission to the files that the owner wrote.
- Task 67 replaces the four ported functions in `crates/melomae-core/src/inference/mod.rs` with an independent implementation. After task 67, that file holds no translated code from the upstream file. `tools/export/real_dsp.py` stays as it is. It is an export tool, and it keeps its attribution. Whether the inference in the bullet above still applies after task 67 is not settled. That question stays open for the owner.
- Resolution on 2026-12-31 (lane V). Task 67 stands done in the base history. The header of `mod.rs` describes the present code only. The permission therefore covers the crates as project code. It excludes `tools/export/real_dsp.py` by name. No legal conclusion stands in this record. Task 67 recorded the same limit.

## Scope

1. Decide whether Melomae grants the §7 additional permission in Decision 1 of task 38. Record the decision and its reason.
2. Record the agreement of each contributor whose material the permission must cover. Each record names the contributor and the material.
3. Confirm the open risk above, or limit the permission to the files that the owner wrote.
4. Write the §7 additional permission from the FSF template only after the decision and the agreements. Put it in a `LICENSE-EXCEPTION` file at the repository root. Name that file in `README.md` and in the `license` notes of `Cargo.toml`. Do not change the SPDX identifier `GPL-3.0-only` without a ruling.
5. Record the decision in `docs/melomae-srs.md` §11.

## Out of scope

- The download, verification, and cache code (task 37).
- The consent screen UI (tasks 19 and 25).
- Legal advice. The owner may consult a lawyer. The task records the decision and its sources.

## Acceptance criteria

- [x] The owner decision stands recorded with its reason and its sources in SRS §11.
- [x] Each contributor agreement stands recorded, or the permission is limited to material whose holder agrees.
- [x] `LICENSE-EXCEPTION` holds the permission that the owner decided, and `README.md` names that file. A recorded decision against a permission closes this criterion with no file. Lane V note: the file name is `LICENSE-EXCEPTIONS` (plural) per the lane V brief. The scope text above uses the singular form.
- [ ] `pnpm verify` passes.

## Most likely wrong

The inference that a whole-Program permission would break the BY-SA Adapter's License for the ported code. Task 67 may remove the code that the inference concerns.
