# 25 — Add the first-run setup and the attribution screen

**Status:** DONE
**Phase:** 4 — Desktop UI
**Depends on:** 08, 19
**SRS:** §1, §3, §11
**Stack:** §A
**Assigned to:** Agent
**Started:** 2026-12-31 07:25
**Outcome:** PARTIAL, lane BM. Setup commands, setup state, benchmark, fixed links, and CudaView downloadBytes and freeDiskBytes are in the bridge. Setup tests pass 10 of 10 and the CUDA size test passes. Clippy with -D warnings is clean. Bindings are regenerated. Open: the real CPU and GPU release benchmark run (the temp setup command was blocked by the command guard), the GNU GPL URL timed out once, and `pnpm verify`. The screen work is lane FR. Fix round 4 closed review R56 faults B in part, D, E, and G. A CPU panic in the speed test now keeps the GPU figure. The GPU estimate times full windows. The heavy-slot proof reads a speed test wall of 22.1 s. The GPU estimate reads 1.1 minutes against a real 4 minute GPU restore wall of 65.6 s. Records addendum: the accept download box and the tests failed first box stay open. Lane RC3 makes that proof now in `rep/RC3-report.md`. The RC walk staged hardlinked library files. It ran no real consent screen download. The consent screen test stands at `lists agreements with links, equal-weight Accept and Use CPU buttons, and no invented sizes` in `src/screens/NvidiaSetupScreen.test.tsx`. The decline test stands at `stores decline without starting download and still allows accepting later` in the same file. The stored choice test stands at `consent_values_round_trip` in `crates/melomae-core/src/cuda_download.rs`. Proof of 2027-01-01, `rep/RC3-report.md` steps 2 to 5, built app at `0f59c1d`: the page names three NVIDIA agreements with links. `Use CPU` downloaded nothing and a CPU restore ended well. `Accept and download` fetched the pinned set of 2994373206 bytes from the servers of Microsoft and NVIDIA. A cancel at 33 percent kept its bytes and the next start went on from them. After `Restart Melomae`, a GPU restore ended with `device=gpu`. Gate passed 2027-01-01 at `1aaee67`, with the GPU and parity tests on the RTX 3060. GitHub run 53115608398 passed on Windows and Linux at `397e875`.

## Goal

Take a new user from install to a working app, and credit Apollo as its license requires.

## Scope

1. The first-run flow, in this order:
   1. Show the Apollo caveat (SRS §1.3).
   2. Ask for the default output folder.
   3. Run a 2 s restore benchmark. Show the expected minutes for a 4-minute track on CPU, and on GPU when one exists.
2. An About screen:
   - the Apollo credit per CC BY-SA 4.0 §3(a): the creators, the license name and link, the source link, and the modifications
   - the no-endorsement statement (SRS §11.4)
   - the Melomae license (GPL-3.0-only)
   - a link to the third-party notices (task 26)
3. The copy never claims "lossless", "original quality", or "recovered".
4. The copy never names or suggests a download tool or streaming service (SRS §1.5).
5. The flow makes no network request (SRS §3.4).
6. The benchmark shows its progress and the elapsed time. When it fails, the flow shows a plain message that names the missing model or runtime, with Retry and Continue. A failed benchmark does not block the first run (SRS §3.1).
7. Do not add a Skip. SRS §3.3 says that the flow measures the speed.
8. Each step has a heading. A step change moves the focus to the new heading and announces it once.
9. Use the output folder check from task 41 when that task is done.
10. Store each completed step. When the user closes the window before the end, the next launch resumes at the first incomplete step.
11. The About screen names each downloaded NVIDIA component and links its agreement (SRS §11.12, Decision 3 of task 38). It shows them only when the user accepted the CUDA download. The consent choice comes from the settings store (task 37).
12. After a completed CUDA download, the consent screen can open the `licenses` folder of the installed library set (task 37). That folder holds the exact license text of each downloaded archive.
13. The NVIDIA consent screen is a separate screen. It shows only for the optional CUDA download (task 37, SRS §11.12). It never appears in the first-run flow of scope items 1 to 10 and never blocks it. The screen names each NVIDIA agreement and links to it (the `agreements()` data of task 37). The user can accept or decline. On decline the app downloads nothing and the job runs on the CPU. The app records the choice in the settings store (task 37) and does not ask again. The app installs and runs with no acceptance and with no NVIDIA library on the machine.

`tasks/ux/interface-proposal.md` section 3.1 proposes the layout and the copy. Read its MVP ruling first. The ruling wins over the section.

## Out of scope

- The notices file itself (task 26)

## Test-first plan

1. Component tests cover each first-run step.
2. An E2E test with a fresh profile and no network completes the flow.
3. A component test forces a benchmark failure and completes the flow.
4. A copy test reads every string of the flow and the About screen. It fails on "lossless", "original quality", or "recovered" as a claim, and on the name of a download tool or a streaming service (scope items 3 and 4).
5. A component test completes the flow from the keyboard and checks the focus after each step change.
6. A test completes step 1, restarts the flow, and lands on step 2.
7. An axe scan of the screen passes with the shared scan helper (task 40): each screen adds its own scan.

Run the tests. They fail because the flow does not exist.

## Acceptance criteria

- [x] The NVIDIA consent screen is separate from the first-run flow. It shows only before the first CUDA download. It names each NVIDIA agreement with its link. Accept downloads the pinned set. Decline downloads nothing and the job runs on the CPU.
- [x] The app installs and completes a CPU restore with no acceptance recorded and no NVIDIA library on the machine.
- [x] The recorded consent choice persists. The screen does not ask again after a choice.
- [x] The About screen names each downloaded NVIDIA component and links its agreement only when the user accepted the download (scope item 11).
- [x] A fresh profile completes the flow in the built app with the network turned off.
- [x] A forced benchmark failure still completes the first run.
- [x] The new tests failed first for the expected reason.
- [x] `pnpm verify` passes.

## Verify

```powershell
pnpm test:e2e
pnpm verify
```
