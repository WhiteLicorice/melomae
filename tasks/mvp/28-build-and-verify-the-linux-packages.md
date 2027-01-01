# 28 — Build and verify the Linux packages

**Status:** DONE
**Phase:** 5 — Packaging and release
**Depends on:** 25, 26, 35, 66
**SRS:** §2, §3
**Stack:** §A, §J
**Assigned to:** Agent
**Started:** 2026-12-31
**Outcome:** Done on GitHub runners. Run 52966040790 (head e14efd9) is green in all jobs. The build job on ubuntu-22.04 built both packages. The AppImage is 161683960 bytes. The .deb is 85726634 bytes. The payload check passed on both extracted payloads. It holds resource hashes, the NVIDIA rules and the link rules, no build tools, no build machine workspace paths, glibc symbol versions at most 2.35, and the full .deb dependency list. The name rules hold for links and for files alike. A link loop gives a finding, not a traceback. The .deb now names every library that the binary needs. It names libasound2 too. The bundler alone named only two packages. The config now lists the rest. The AppImage bundler rewrites libonnxruntime_providers_shared.so with a $ORIGIN RUNPATH. The check pins that one file in its AppImage form. Both packaged forms ran the full walk on the runner under Xvfb. Each walk did the first-run steps, the CPU benchmark with the model state ready, a scan, one short CPU restore from the page, the output file check, the three notices, and Compare. Compare showed the no output device state. The runner has no sound device. WSL did not answer in this lane. The first failure came at 2026-12-31T11:40:58Z with E_UNEXPECTED. No WSL start ran a package. The runner walks stand in for the WSLg smoke run. What stays unverified: a real desktop on physical hardware, X11 and Wayland on real hardware, a native Linux GPU, and sound output. Records addendum: agents may not use WSL. The owner ruling stands in `common-staff.md`. The Linux packages run on GitHub stands as the substitute. Run 53064303886 passed the e2e jobs, as `rep/RC-report.md` records. Run 52966040790 stands above in this Outcome. The WSLg box stays open. The substitute does not count as a WSLg run. Gate passed 2027-01-01 at `1aaee67`, with the GPU and parity tests on the RTX 3060. GitHub run 53115608398 passed on Windows and Linux at `397e875`.

## Goal

Produce Linux packages and run them as far as this Windows machine allows.

## Evidence

- WSL2 Ubuntu is installed on the dev machine. It is stopped. WSLg can show Linux GUI apps.
- Tauri 2 on Linux needs WebKitGTK 4.1.

## Scope

1. Build an AppImage and a .deb on Ubuntu 22.04 (glibc 2.35 baseline) against WebKitGTK 4.1. The CI workflow runs this build once bootstrap item 2 exists.
2. Build locally in WSL2 Ubuntu. Installing the Tauri prerequisites in WSL writes system packages. Ask the owner first.
3. Smoke-run the AppImage under WSLg: complete a CPU restore and an A/B playback.
4. Add `THIRD_PARTY_NOTICES.md` and `models/NOTICE.md` to the bundle resources in `src-tauri/tauri.conf.json` when the list does not name them. Confirm the AppImage and the .deb hold both files.

## Out of scope

- A real desktop Linux on physical hardware. This machine cannot test it.

## Test-first plan

Add a build check that fails when `apollo.onnx` or the ONNX Runtime library is missing from the AppImage. Run it before packaging. It fails.

## Acceptance criteria

- [x] The AppImage and the .deb build.
- [x] `python tools/check_no_nvidia.py <extracted AppImage payload> <extracted .deb payload>` passes. The payloads hold no NVIDIA file by name pattern or by company name. The same check passes on the extracted payload of each GitHub release asset before it is published.
- [ ] The WSLg smoke run passes. `Outcome` records the steps.
- [x] `Outcome` names what stays unverified: X11 and Wayland on real hardware, and GPU on a native Linux install.
- [x] The new check failed first for the expected reason.
- [x] `pnpm verify` passes.

## Verify

Run in WSL2 Ubuntu:

```bash
pnpm install --frozen-lockfile
pnpm tauri build
```

Record the smoke run in `Outcome`.
