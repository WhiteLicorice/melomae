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

## Decision for the owner

1. Add the Microsoft Visual C++ runtime files to `LICENSE-EXCEPTIONS`. This is the recommendation. It uses the way of ticket 66, and the app works on each computer.
2. Ship no Microsoft file. The app detects the missing runtime and opens the download page of Microsoft. That installer asks for administrator rights.

## Scope

1. Record the decision here.
2. For option 1, name each file and its version range in `LICENSE-EXCEPTIONS`. State that the permission covers only code for which the licensor holds the rights.
3. Correct the notices, the installer checks, and `INSTALLING.md` to match.

## Acceptance criteria

- [ ] The owner's decision stands in this record.
- [ ] The live FAQ entry was read, and this record quotes it.
- [ ] The installer, the notices, and `LICENSE-EXCEPTIONS` agree.
