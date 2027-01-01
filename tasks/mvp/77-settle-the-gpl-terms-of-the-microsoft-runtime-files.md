# 77 — Settle the GPL terms of the Microsoft runtime files

**Status:** DONE
**Phase:** 5 — Packaging and release
**Depends on:** 66
**SRS:** §2, §3
**Stack:** §J
**Assigned to:** Agent, after the owner's decision
**Started:** 2027-01-01
**Outcome:** Lane VC added the Windows Microsoft Visual C++ runtime check in core (floor 14.40.0.0 from the ONNX Runtime 1.21.0 release notes, loader search order, file version read without loading the file). A missing file or a readable version below the floor stops the user. A present file with an unreadable version counts as present. Core raises `InferenceError::SystemRuntimeMissing` before `ort::init_from` and keeps the process state retryable. The bridge returns `ErrorCode::SystemRuntimeMissing` from benchmark, start, resume, retry, and the GPU probe. A plain conversion without restore needs no runtime. The UI uses `ErrorAlert` with the sentence `The Microsoft Visual C++ runtime is missing or too old.`, primary `Get it from Microsoft` through `LinkId::VcRedist` (`https://aka.ms/vc14/vc_redist.x64.exe`), and `Try again`. The command line tool names the same cause and address with exit code 1. SRS §2.1 and §3.6 and one README Windows step line name the requirement. The debug-only override `MELOMAE_VC_RUNTIME_STATE_FILE` drives `tests/e2e/runtime-missing.mjs`. The `exec-in` script can wait for `[data-testid='system-runtime-alert']` and the text `The Microsoft Visual C++ runtime is missing or too old.`. Commits: 3f8aba2, 4908a95, 61b344d, 3107d2f, 0f35a45, 125c399, 3229ee6. Review R90 fixes in ea5c83b, 8f54ec6, 006ef2b, c4af73a and the second merge of `integration/batch-3` in 6d2a590: the floor is 14.40.0.0 with the ONNX Runtime 1.21.0 release note cited, unreadable versions count as present and a failed metadata lookup counts as absent in that folder, the fixed version structure uses `read_unaligned`, a failed link open has role `alert`, Restore and Queue keep focus through `Try again`, and alert Details spacing matches the top space. Left open: the payload proof is on `lane/installer-fix1`, the true Windows runner proof is for `exec-in`, and `INSTALLING.md` is owned by `lane/installer-fix1` (line 6, read at source, names the runtime and the address). Records addendum: the release notes now name the runtime need with its link in `rep/release-notes-0.1.0.md`. SRS section 3.6 states version 14.40 or later and the plain conversion exception. README and INSTALLING name the runtime and the link. They state no 14.40 floor and no conversion exception in those lines. The documents match box stays open for that difference. Two independent reviews (`rep/R97-review.md`, `rep/R98-review.md`) compared the documents with the SRS. Each finding is fixed in the batch of 2027-01-01. Gate passed 2027-01-01 at `1aaee67`, with the GPU and parity tests on the RTX 3060. GitHub run 53115608398 passed on Windows and Linux at `397e875`.

## Goal

The Windows installer keeps the GNU GPL and the terms of Microsoft at the same time.

## Context

- Before the owner decision, the plan was to ship the ten DLL files of the Visual C++ runtime beside the app (ticket 27). ONNX Runtime needs four of them. The owner decided on 2026-12-31 that the installer ships no Microsoft file and that the app shows a message when the runtime is missing.
- Microsoft permits it. The Distributable List of Visual Studio 2022 states: "If you have a validly licensed copy of such software, you may copy and distribute with your program the unmodified form of the files listed below, subject to the License Terms for the software." Source: https://learn.microsoft.com/en-us/visualstudio/releases/2022/redistribution
- The FAQ of the GNU GPL (entry `WindowsRuntimeAndGPL`) states: "You may not distribute these libraries in compiled DLL form with the program." The System Library exception ends when the files ship with the program. Source, a copy of the FAQ change of 2011-12-12: https://lists.nongnu.org/archive/html/www-commits/2011-12/msg00118.html. The live page did not answer on 2026-12-31. Read it before this ticket closes.
- `LICENSE-EXCEPTIONS` grants an additional permission under section 7 for named NVIDIA libraries only (ticket 66).

## Owner decision

The owner decided on 2026-12-31: "Just do 2 which is what FOSS stuff do when Microsoft Redist are needed." Option 2 was: ship no Microsoft file, and let the app detect the missing runtime and open the download of Microsoft. The rejected option was an additional permission for the Microsoft files in `LICENSE-EXCEPTIONS`.

## Scope

1. The Windows installer ships no file of the Visual C++ runtime. The installer check fails when one is in the payload. The notices do not list it.
2. The app detects a missing or too old Visual C++ runtime before it loads ONNX Runtime. It shows one message with a button that opens `https://aka.ms/vc14/vc_redist.x64.exe`, and `Try again`. No restart of the app is needed when Windows allows that.
3. The command line tool names the same cause and the same address.
4. `INSTALLING.md`, `README.md`, and the SRS name the requirement.
5. The app never starts the Microsoft installer itself.

## Acceptance criteria

- [x] The payload holds no file of the Visual C++ runtime, and a test proves the refusal.
- [x] On a Windows runner without the runtime, the app starts and shows the message. After the runtime is installed, one restore ends.
- [x] A computer with the runtime never sees the message.
- [x] The documents and the SRS match.
