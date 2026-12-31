# 27 — Build and verify the Windows installer

**Status:** TODO
**Phase:** 5 — Packaging and release
**Depends on:** 25, 26, 35, 66
**SRS:** §2, §3
**Stack:** §J
**Assigned to:** Agent
**Started:** 2026-12-31, base `ebbe66ab4a3ac5e4919052bbf769a3f77614b595`, branch `lane/installer`, worktree `.claygo/wIN`, build folder `.claygo/tIN`.
**Outcome:** Built the per-user NSIS installer and proved its content from extracted bytes. The executor ran no installer and no uninstaller. Installer `Melomae_0.1.0_x64-setup.exe` is 73054079 bytes (69.67 MiB), under the 150 MB budget. The PE certificate table is empty, so the installer ships unsigned. The manifest in the installer bytes reads `requestedExecutionLevel level="asInvoker"`, the level NSIS writes for RequestExecutionLevel user. A SHA-256 checksum file stands beside the installer in the build output, written by `tools/check_installer.py --write-checksum` (value `a29c8e04382b61b131e3978d53f23329a4a1bf594c9db63683deba0daa7e0241`, confirmed by python and by certutil). Publish that file with the installer at release. The README now tells the user about the Windows warning and the certutil check.

Resources: `src-tauri/tauri.windows.conf.json` bundles the model, the two ONNX Runtime CPU libraries, their LICENSE and ThirdPartyNotices.txt, LICENSE, LICENSE-EXCEPTIONS, THIRD_PARTY_NOTICES.md, and models/NOTICE.md at the resource root. `src-tauri/tauri.linux.conf.json` holds the same list with the Linux libraries and the appimage and deb targets for ticket 28. The base config no longer builds an MSI. No NVIDIA file travels. The GPU files stay the consent download of ticket 37. The installer has no licence page, because no licence file is set for Windows. The setup code in lib.rs prefers the platform resource folder when it holds the model. That branch is the Linux path. The Windows path is the same folder as the exe folder.

Content proof: 7-Zip extracted the installer. The payload holds the ten resource and program files of the checker list. `python tools/check_no_nvidia.py <payload>` exits 0. `python tools/check_installer.py <installer> <payload>` reports one finding only. An extraction holds no uninstall.exe. NSIS writes the uninstaller at install time from the embedded stub. The owner steps in `.claygo/rep/IN-owner-steps.md` copy the installed uninstall.exe as bytes and run the same check on it. That box stays open until that run. The checker itself passes on a complete payload in its unit tests, including the size, hash, manifest, missing file, and unlisted file cases.

App proof: the shipped binary carries no e2e-data override, so the E2E preflight refuses it by design. The established override build (`--config src-tauri/tauri.e2e.conf.json`, no bundle) puts the data folder beside the exe. A copy of the extracted payload in a folder with a space and non-ASCII letters, with that binary in place of the shipped one, completed a CPU restore of a short openly licensed fixture through the E2E driver. The driver process ran with PATH limited to System32. The model state was ready at the pin hash. The job ended done with provenance device=cpu, restore poll window 28.1 seconds, output written. Snapshots of the real app data folders before and after are equal. No window stayed open. What stays unproved: the shipped binary itself under a fresh standard account, start to finish. The owner steps file holds that journey. The e2e release binary differs from the shipped binary by the embedded override config only, as the marker search in the report shows.

Uninstall: the Tauri 2.13.1 NSIS template deletes the app data folders only when the Delete the application data box is selected or `/DELETEAPPDATA` is passed, and never during an update (the template guards on the update mode from the `/UPDATE` switch). An interactive uninstall starts with the box unchecked, as the generated page file shows. Our hook in `src-tauri/nsis/uninstall-hooks.nsh` also removes, in every non-update uninstall, the exact GPU runtime folders and the exact stopped-restore folders. It keeps the database, the settings, and the rest of the app folders. With the box selected, the template removes the whole app folders and the hook removals are already done. The hook checks each exact path for the reparse point bit before any recursive removal. Tests pin the temp folder name, the CUDA tag, and the identifier against the app code. The makensis compile proves the hook script. The uninstall behavior run belongs to the owner steps. No clean VM run happened. It stays optional and human-owned.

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
- [x] `Outcome` records the installer size.
- [ ] The installer ships unsigned. A SHA-256 checksum for the installer stands published beside the download. The release docs name the Windows warning and the checksum check.
- [x] `python tools/check_no_nvidia.py <extracted installer payload>` passes. The payload holds no NVIDIA file by name pattern or by company name. The same check passes on the extracted payload of each GitHub release asset before it is published.
- [ ] The proof on the extracted NSIS payload passes with the real `uninstall.exe` in it. The uninstaller passes as an NSIS stub (firstheader uninstall flag, no data block). The proof reads extracted bytes only. It starts no installer and no uninstaller. This proof stays open until the real installer exists.
- [ ] The uninstaller deletes the `resume` folder beside the database and the `melomae-resume` temp folder. An update keeps both folders and the database outside the install folder.
- [x] A clean VM run is optional and human-owned. Record whether it happened. No clean VM run happened in this lane.
- [x] The new check failed first for the expected reason. Red run: `.claygo/rep/27-red.txt`, 14 failed, checker and platform configs missing.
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
