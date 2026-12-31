# 27 — Build and verify the Windows installer

**Status:** TODO
**Phase:** 5 — Packaging and release
**Depends on:** 25, 26, 35, 66
**SRS:** §2, §3
**Stack:** §J
**Assigned to:** Agent
**Started:** —
**Outcome:** —

## Goal

Produce a Windows installer that a non-technical user can run, and prove it works on a machine state that lacks the dev tools.

## Evidence

- The dev machine runs Windows 11 Home. Home has no Windows Sandbox and no Hyper-V.
- WebView2 153.0 is installed on the dev machine.
- Bootstrap items 3 (the app identifier) and 4 (code signing) apply.
- Bootstrap item 4 stands decided on 2026-12-31. Code signing comes later. The first Windows release ships unsigned.

## Scope

1. Build a per-user NSIS installer that needs no admin rights.
2. Use the WebView2 download bootstrapper.
3. Bundle the ONNX Runtime libraries, the chosen GPU provider files (task 08), `apollo.onnx`, `THIRD_PARTY_NOTICES.md`, and `models/NOTICE.md` as resources. Task 26 leaves the resources list empty.
4. Build `apollo.onnx` in the release path from the pinned checkpoint with `tools/export`. Verify the checkpoint SHA-256.
5. Keep the installer at 150 MB or less.
6. Ship the first Windows release unsigned (bootstrap item 4, decided 2026-12-31). Publish a SHA-256 checksum for the installer beside the download. The release docs tell the user that Windows shows a warning for an unsigned installer and how to verify the checksum before they continue.
7. Put the database and its `resume` folder outside the install folder, in the per-user app data folder, so an update keeps queued jobs and their resume files. The uninstaller deletes the `resume` folder beside the database and the `melomae-resume` temp folder (ticket 71). An update keeps both folders. The privacy of the resume folder follows the database folder. No extra permission code belongs to the resume store.

## Out of scope

- Auto-update (backlog B-006)

## Test-first plan

Add a build check that fails when the installer exceeds 150 MB or when `apollo.onnx` is missing from the bundle. Run it before the resources exist. It fails.

## Acceptance criteria

- [ ] Under a fresh local standard user account, with no conda, Python, or ffmpeg on PATH, the app installs and completes a CPU restore. `Outcome` records the steps and times.
- [ ] `Outcome` records the installer size.
- [ ] The installer ships unsigned. A SHA-256 checksum for the installer stands published beside the download. The release docs name the Windows warning and the checksum check.
- [ ] `python tools/check_no_nvidia.py <extracted installer payload>` passes. The payload holds no NVIDIA file by name pattern or by company name. The same check passes on the extracted payload of each GitHub release asset before it is published.
- [ ] The proof on the extracted NSIS payload passes with the real `uninstall.exe` in it. The uninstaller passes as an NSIS stub (firstheader uninstall flag, no data block). The proof reads extracted bytes only. It starts no installer and no uninstaller. This proof stays open until the real installer exists.
- [ ] The uninstaller deletes the `resume` folder beside the database and the `melomae-resume` temp folder. An update keeps both folders and the database outside the install folder.
- [ ] A clean VM run is optional and human-owned. Record whether it happened.
- [ ] The new check failed first for the expected reason.
- [ ] `pnpm verify` passes.

## Verify

```powershell
pnpm tauri build
pnpm verify
```

Record the manual journey in `Outcome`.

## Bundle resources (from R42 F10)

The bundle must ship the notice files the setup screen opens, so a
shipped build can open them: `THIRD_PARTY_NOTICES.md`,
`models/NOTICE.md`, and `LICENSE-EXCEPTIONS` at the bundle resources
root beside the executable folder the bridge reads. The model file
`models/apollo.onnx` ships with them. Until this ticket adds the
bundle resources list, those links return a typed error in a shipped
build. The debug build reads the same files from the repository root.
