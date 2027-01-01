# 27 — Build and verify the Windows installer

**Status:** DONE
**Phase:** 5 — Packaging and release
**Depends on:** 25, 26, 35, 66
**SRS:** §2, §3
**Stack:** §J
**Assigned to:** Agent
**Started:** 2026-12-31, base `ebbe66ab4a3ac5e4919052bbf769a3f77614b595`, branch `lane/installer`, worktree `.claygo/wIN`, build folder `.claygo/tIN`.
**Outcome:** Built the per-user NSIS installer and proved it on a throwaway GitHub Windows runner. The executor ran no installer on this machine. The runner run is the first real install, update, and uninstall. Proof run 53013862135 (https://github.com/WhiteLicorice/melomae/actions/runs/53013862135) at commit bb1e9f0 passed both jobs. Installer `Melomae_0.1.0_x64-setup.exe` is 73132444 bytes on that run, under the 150 MB budget. The PE certificate table is empty, so the installer ships unsigned. The manifest in the installer bytes reads `requestedExecutionLevel level="asInvoker"`, the level NSIS writes for RequestExecutionLevel user. Exactly one manifest level may stand in the file. The checker fails on a decoy second value. The build job uploads the installer and its SHA-256 file as one artifact with seven days of retention. No release was published. INSTALLING.md tells the user about the Windows warning and the certutil check. The check stands before the install steps, as an optional step. Gate passed 2027-01-01 at `1aaee67`, with the GPU and parity tests on the RTX 3060. GitHub run 53115608398 passed on Windows and Linux at `397e875`.

Resources: `src-tauri/tauri.windows.conf.json` bundles the model, the two ONNX Runtime CPU libraries, their LICENSE and ThirdPartyNotices.txt, LICENSE, LICENSE-EXCEPTIONS, THIRD_PARTY_NOTICES.md, and models/NOTICE.md at the resource root. `src-tauri/tauri.linux.conf.json` holds the same list with the Linux libraries and the appimage and deb targets for ticket 28. The base config no longer builds an MSI. No NVIDIA file travels. The GPU files stay the consent download of ticket 37. The installer has no licence page, because no licence file is set for Windows. The setup code in lib.rs prefers the platform resource folder when it holds the model. That branch is the Linux path. The Windows path is the same folder as the exe folder. The installer ships no file of the Visual C++ runtime (owner decision of 2026-12-31, ticket 77). The app tells the user and opens the Microsoft download when the runtime is missing. The checker refuses a payload file with a runtime name or runtime product text. The checker reads every import table. An import must stand in the payload or be a known Windows system DLL. The four runtime names ONNX Runtime needs count as a system requirement in a named list. The first build failed that scan without the runtime copies. Machine paths stay out by remap. The release tool remaps the cargo home, the rustup home, the repository folder, and the user folder in the Rust flags and in the C flags through the CL environment. The checker fails when an exe or dll still holds the user folder path.

Content proof: `pnpm release:windows` builds, extracts, and checks in one command. It also pins the generated reinstall page shape and the generated app data block shape, and writes the checksum file. On the runner, both checkers also passed on the installed folder with the real uninstall.exe in it. The uninstaller passes as an NSIS stub under the checker rules. The checksum of the proof run installer is `333d6dac8b9f539bc970a16947ca60379b4709d45daef034fef29f04a7170a42`.

App proof on the runner: the silent install put the program, the model, the runtime, the notices, and the uninstaller per user. The registry entry stands in the installed apps list. A plain first start stayed alive. The driver then completed setup, set the output folder, and restored one short openly licensed fixture on the CPU. The model state was ready at the pin hash in the install folder. The job ended done with provenance device=cpu. The loaded modules of the running app during the restore came from the install folder for the ONNX Runtime libraries. The Visual C++ files came from System32 on that run. A later step on the same run took the runtime off the machine. The app showed the missing-runtime alert, no job row changed, and Try again in the same process restored the song after the runtime came back. The runner uninstall left the files in place, so the step moved them aside on the throwaway runner and put the originals back after the refused reinstall. The driver process ran with PATH limited to System32. The earlier local payload run stands beside this proof. It ran an e2e-config binary from an extracted payload copy in a folder with a space and non-ASCII letters, with the real app data snapshots unchanged.

Uninstall, proved on the runner with planted marker files. The Tauri 2.13.1 NSIS template deletes the app data folders only when the Delete the application data box is selected or `/DELETEAPPDATA` is passed, and never during an update. An update starts the uninstaller in place from the install folder. A normal uninstall starts a temp copy. The hook in `src-tauri/nsis/uninstall-hooks.nsh` compares the run folder with the install folder. Equal keeps the files. Unequal removes the exact GPU runtime folders and the exact resume folder beside the database. It removes a junction or symbolic link entry itself and never opens its target. With the Delete the application data box selected, the hook keeps the box state from the template rule, then removes both app folders with the same safe walk and repeats the registry deletes of the template block. It never touches the temp folder of the command line, an output folder, or an input file. Tests pin the folder comparison against the generated reinstall page. On the runner: the update uninstall and reinstall kept both markers and the database. The same installer over itself kept them. The normal uninstall removed both markers, the program, and the registry entry, and kept the database, the song file, and the output folder. The switch uninstall removed both app folders and the registry entry, and kept the song file, the output folder, and both outside markers behind junctions under the app roots. No clean VM run happened. The GitHub runner run replaces it and the owner run. Records addendum: proof runs stand at GitHub run 53013862135 and GitHub run 53064303994. The red log stands at `rep/27-red.txt` with 14 failed tests. The verify box stays open for the orchestrator.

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
7. Put the database and its `resume` folder outside the install folder, in the per-user app data folder, so an update keeps queued jobs and their resume files. The uninstaller deletes the `resume` folder beside the database. It does not touch the `melomae-resume` temp folder (ticket 71), because the desktop app never writes there. An update keeps the `resume` folder. The privacy of the resume folder follows the database folder. No extra permission code belongs to the resume store.

## Out of scope

- Auto-update (backlog B-006)

## Test-first plan

Add a build check that fails when the installer exceeds 150 MB or when `apollo.onnx` is missing from the bundle. Run it before the resources exist. It fails.

## Acceptance criteria

- [x] On a throwaway GitHub Windows runner, the app installs per user and completes a CPU restore. The driver process holds no conda, Python, ffmpeg, or pnpm on PATH. `Outcome` records the run link, steps, and times. Run 52978128311.
- [x] `Outcome` records the installer size.
- [x] The installer ships unsigned. A SHA-256 checksum for the installer stands beside it in the build artifact. The release docs name the Windows warning and the checksum check.
- [x] `python tools/check_no_nvidia.py <extracted installer payload>` passes. The payload holds no NVIDIA file by name pattern or by company name. The same check passes on the extracted payload of each GitHub release asset before it is published.
- [x] The proof passes on the installed folder with the real `uninstall.exe` in it. The uninstaller passes as an NSIS stub (firstheader uninstall flag, no data block). An extraction holds no uninstaller, so the runner install supplies the real file. The proof run stands in `Outcome`.
- [x] The uninstaller deletes the `resume` folder beside the database and the GPU runtime folders. An update keeps them and the database outside the install folder. The command line temp folder stays untouched, because the desktop app never writes there.
- [x] A clean VM run is optional and human-owned. Record whether it happened. No clean VM run happened in this lane. The GitHub runner run replaces it.
- [x] The new check failed first for the expected reason. Red run: `.claygo/rep/27-red.txt`, 14 failed, checker and platform configs missing.
- [x] `pnpm verify` passes.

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
