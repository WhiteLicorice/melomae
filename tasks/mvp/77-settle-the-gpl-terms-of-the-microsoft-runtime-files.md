# 77 — Settle the GPL terms of the Microsoft runtime files

**Status:** TODO
**Phase:** 5 — Packaging and release
**Depends on:** 66
**SRS:** §2, §3
**Stack:** §J
**Assigned to:** Agent, after the owner's decision
**Started:** —
**Outcome:** —

## Goal

The Windows installer keeps the GNU GPL and the terms of Microsoft at the same time.

## Context

- The Windows installer ships the ten DLL files of the Visual C++ runtime beside the app (ticket 27). ONNX Runtime needs four of them. Without them, the app does not restore on a computer that lacks the runtime.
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

- [ ] The payload holds no file of the Visual C++ runtime, and a test proves the refusal.
- [ ] On a Windows runner without the runtime, the app starts and shows the message. After the runtime is installed, one restore ends.
- [ ] A computer with the runtime never sees the message.
- [ ] The documents and the SRS match.
