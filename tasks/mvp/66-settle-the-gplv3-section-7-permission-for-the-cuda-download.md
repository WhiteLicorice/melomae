# 66 — Settle the GPLv3 section 7 permission for the CUDA download

**Status:** TODO
**Phase:** 5 — Packaging and release
**Depends on:** 67
**SRS:** §11
**Stack:** §C, §J
**Assigned to:** Owner
**Started:** —
**Outcome:** —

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

- [ ] The owner decision stands recorded with its reason and its sources in SRS §11.
- [ ] Each contributor agreement stands recorded, or the permission is limited to material whose holder agrees.
- [ ] `LICENSE-EXCEPTION` holds the permission that the owner decided, and `README.md` names that file. A recorded decision against a permission closes this criterion with no file.
- [ ] `pnpm verify` passes.

## Most likely wrong

The inference that a whole-Program permission would break the BY-SA Adapter's License for the ported code. Task 67 may remove the code that the inference concerns.
