# Playbook

Lessons and conventions of this repository that the code does not show. `AGENTS.md` says how to work in general. `tasks/README.md` defines the board. This file holds what a run in this repository taught us. Each entry gives its date or its evidence. Correct an entry when a new measurement contradicts it.

## Gate

- The gate is `pnpm verify`. It stops at the first failed step, so one early failure hides the state of every later step.
- Set `UV_PYTHON=3.14`. CI also runs Python 3.14, through `actions/setup-python`. With Python 3.15, pytest cannot start, because the locked `onnxruntime` 1.30.0 has no wheel for it (task 64).
- `verify.yml` runs a `changes` job first. A change that touches only `.md` files (except `THIRD_PARTY_NOTICES.md` and `models/`) or only `web/` skips the long `verify` jobs and runs the small `docs` job.
- For a push, `changes` compares against the newest ancestor with a successful `verify` push run. A red commit in that range still runs the full check, and a lookup failure fails open to the full check.
- The `docs` job runs `tasks/validate_board.py`, the `tasks` unit tests, `pnpm exec eslint web`, `pnpm exec vitest run tests/design.test.ts tests/stylesheet.test.ts`, `tools/tests/test_web.py`, and the README test of `tools/tests/test_license_exception.py`.
- Remove `NODE_ENV` from the shell before Vitest. `NODE_ENV=production` fails with `React.act is not a function` (B-014).
- `cargo test` stops at the first failed test target, and it skips every later target. After a failure, run the skipped targets with `--no-fail-fast` before you report a result.
- A short temp root breaks path lookups. The GitHub Windows runner sets `TEMP` to an 8.3 path such as `RUNNER~1`, and the scan stores the long path form, so a temp helper must return the long form. Set `TEMP` and `TMP` to `(New-Object -ComObject Scripting.FileSystemObject).GetFolder($long).ShortPath` for a folder with a long name, and run the tests with `--no-fail-fast` to prove it.
- `pnpm verify` runs Clippy without `--all-targets`, so a warning in a test passes the gate. Also run `cargo clippy --workspace --all-targets -- -D warnings`.
- Run that Clippy command on Linux in WSL (Ubuntu, rustup) under a build slot. Windows-only code can be dead on Linux and pass every local gate. `src-tauri` needs system libraries such as `libsoup-3.0` that WSL lacks, so run the other packages there.
- `node_modules` must be complete before the gate starts. If it is not, `tsc`, `eslint`, `vitest`, and `vite` fail in less than one second with `not recognized as an internal or external command`.
- Run `tsc` after each merge. Git can join two lanes without a conflict and keep the same property twice (2027-01-01).
- The gate takes longer than one command may run. Split it into groups, and run the model tests alone. Light tests beside model tests ran out of memory on this machine (2027-01-01).

## Memory and time

Measured on a machine with 8 cores, 32 GB of RAM, and an RTX 3060 Laptop GPU with 6 GB.

| Step | Peak memory | Rule |
| --- | --- | --- |
| pytest in `tools/export/tests/test_parity.py` (torch) | about 21 GB of private memory (2026-12-30) | Run it alone. Start no build beside it. |
| `restore_e2e`, the golden case with a 17 s chunk | 9.91 GB, which is 9.23 GiB (task 46) | One restore test binary at a time. |
| The ignored GPU out-of-memory test in `inference_gpu` | 17.2 GB in 86 s (2026-12-31) | Run it alone on an idle machine. |
| Other restore tests with a fixed 6 s chunk | about 4.5 GiB for each CLI (written as 4.50 GB in task 46) | One restore test binary at a time. |
| A debug Cargo target folder | 7 to 12 GB of disk (2026-11-18) | One for each worktree. Delete it when the work merges. |

- A build that fails with `STATUS_DLL_INIT_FAILED` (0xc0000142) or `bad allocation` ran out of memory. It is not a code fault. Run it again with less beside it.
- Never share one Cargo target or build folder between worktrees. Cargo compares file times, so a test can run the binary of another branch (2026-11-18).

## Worktrees

- Keep worktree and target paths short, for example `.claygo/wA` and `.claygo/tA`. The vendored libopus build fails on long Windows paths.
- `.cache` is not in Git. A new worktree needs it. In Git Bash, `cp -rl .cache <worktree>/.cache` makes hard links and uses no extra disk. Never write into an existing file there, because every worktree shares it.
- A worktree that copies `.cache` hides a dead download URL. Test the fetch scripts from an empty cache (task 62).

## Linux work in WSL2

- WSL2 is not a native Linux system. This machine reports glibc 2.39, so a WSL2 run proves nothing about the glibc 2.35 baseline of SRS §2. Name the native driver path and a native `nvidia-smi` path as untested in the record (B-069).
- WSL2 here has about 7.8 GiB of RAM. Build with `-j 4`. Keep the Windows and Linux Cargo target folders apart. One target folder cannot serve both systems.
- A login shell here does not put `~/.cargo/bin` on `PATH`. Add it in the script, or source `~/.cargo/env`.
- `git lfs` is broken in WSL2 here. Clone with `GIT_LFS_SKIP_SMUDGE=1` and copy the real LFS files from Windows. Never commit audio or a model from the clone.
- The NVIDIA manifests use the platform key `linux-x86_64`. The Linux archives are `.tar.xz` files. Extraction must keep the soname symlinks.

## GPU

- ONNX Runtime turns TF32 on by default in the CUDA provider. The doc comment in `ort` 2.0.0-rc.15 says the opposite and is wrong (task 64).
- TF32 results depend on the GPU generation. An RTX 5050 Laptop (compute capability 12.0, driver 617.71) fails SRS §12.1 with TF32 on, with a max abs of 0.263 (task 64). An RTX 3060 Laptop (8.6, driver 621.47) passes at `3827c67` on 2026-12-30: the max abs is 5.49e-4 against the CPU and 6.75e-4 against the golden, and the limit is 1e-3. Name the GPU, its compute capability, and the driver with every GPU number.
- The GPU path uses CUDA 12. The package of the same name on nuget.org is a CUDA 13 build. `tools/fetch_cuda.py` holds the correct source.
- On Linux, preload each CUDA library by full path with `RTLD_GLOBAL` in dependency order before ONNX Runtime loads its provider. `LD_LIBRARY_PATH` takes effect only at process start, so a folder the caller gives at run time needs the global preload (B-069). Prove it from a clean shell with that variable unset.
- One process loads one ONNX Runtime. The first load wins until the app restarts. Code that only asks a question, such as "is there a GPU", must not load a runtime before a GPU setup can finish.
- A test that needs a broken GPU file deletes its own link first and stops if the delete fails. The link shares its data with `.cache`, so a write through it breaks the original.

## E2E

- WebKitGTK enforces the 800x600 minimum window from `tauri.conf.json`. tao 0.38.1 sets GTK `MIN_SIZE` geometry hints (`src/platform_impl/linux/util.rs:40-75`), so `setWindowSize(400, 300)` stays at 800x600 on Linux. Measured in run `53209231275`: `innerWidth` 800, `innerHeight` 600, `devicePixelRatio` 1, `(max-width: 639px)` false, rail column. Windows `SetWindowPos` bypasses the minimum, so the same call gives 400x300 there. Do not expect the narrow row rail from an under-minimum window on Linux.
- WebKitGTK WebDriver has no CDP endpoint. The full E2E run must not use `ms/cdp/execute` or `goog/cdp/execute` for `prefers-color-scheme: dark` on Linux. Select `Theme` Dark in Settings for the dark checks, then return to System.

## Tests

- A restore test passes its own `--chunk-seconds`. A test that sizes its chunk from free memory gives a result that depends on the machine load (task 46).
- A guard test proves its worth only when it fails with the defect in place. Record that red run.
- Never edit a migration that has run. Add a new migration with a higher number. The store test pins migrations 1 to 9 by SHA-256 (2027-01-01).
- A change to the database schema can break tests in other files. Run `store_recovery`, `store_regressions`, and `store_e2e` beside the unit tests of the store. A test for a newer schema takes its number from `Store::schema_version`, and never from a fixed number.
- A test never pins the exact number of events that a clock sends. A slow GitHub runner sent a third scan report on 2026-12-31, and the test expected two. Check the first event, the last event, and the order. Test the time rule itself with a given duration, not with the real clock.
- Walk through the built app as a user before a release. Change the page, come back, and restart the app between two steps. That walk found lost folder paths and lost selections that every screen test missed (2027-01-01).
- When `appState.running` gets a new kind, search for each place that reads the list. Two screens took a speed test for a download (2027-01-01).
- Two commands that store a choice run one after the other. The last click must win in the store, not only on the page (`enqueueChain` in `AppStateProvider.tsx`).
- A test never changes a setting of the computer, such as the Windows theme, also not with a later restore.

## Screens

No blurbs. The owner set this rule on 2026-12-31: people prefer visual language and an intuitive design over text that explains. It binds every screen, every UI task, and every UI review. It wins over the copy in `tasks/ux/interface-proposal.md`.

- No sentence that explains stays visible. That excludes a subtitle under a page title, a paragraph under a setting, and a hint that repeats its label.
- Show it first. Try these in order: a better label, the layout, the value itself, an icon with its label, a state with a color and a shape, a bar or a small picture of the data. A picture carries data or a state. Decoration is out.
- A tooltip is the last step. Put a circled `?` beside the label, with one or two short sentences. It opens on hover, on focus, and on click. Esc closes it. If most rows of a screen need a `?`, change the design.
- This text may stay visible: labels, values, units, status words, results, errors with their next step, one line in an empty screen, the consequence in a confirm dialog, and safety or legal text.
- A status does not repeat its label. Beside `Model`, write `Missing`, not `Model missing`.
- Never hide what a user needs to decide. A failure, a fallback to the CPU, and a cost stay visible in a few words. The technical detail goes behind `Details`.
- Text that the SRS requires stays. The label `Generated detail` is visible on every restored version. Its explanation goes behind the `?`.
- A reviewer lists every visible sentence and names the line above that allows it. A sentence with no line is a finding.

- Do not give a button a fixed pixel width that fits its label only in Windows fonts. In run `53210376093`, `.setting-folder-save` was 93px wide and `Save folder` wrapped to two lines on Linux, so the button was 46px tall beside 32px controls. Use `min-width`, `white-space: nowrap`, and `flex: 0 0 auto`.

## Records

- When one person or agent does one task, steps 10 and 15 of the executor protocol in `tasks/README.md` hold. When several lanes run at the same time, a lane leaves `**Status:** TODO` and `tasks/README.md` alone, and the person who integrates changes both after the full gate. Parallel lanes then do not conflict on the board.
- A question that blocks a release becomes an owner task on the MVP board. It does not stay in an `Outcome` or in the backlog.
- Commits are short Conventional Commits with no trailer.

## Installer assets

1. Render `web/icon.svg` at 512x512 in headless Edge onto `#F4F1EC` (for the header) and `#FBF9F6` (for the sidebar).
2. With Pillow and `C:\Windows\Fonts\seguisb.ttf`, build `src-tauri/nsis/header.bmp` (300x114: 64px icon, 16px gap, 34px `Melomae` in `#1C1A17`, 28px right margin on `#F4F1EC`) and `src-tauri/nsis/sidebar.bmp` (328x628: 152px icon, 28px gap, 42px `Melomae` in `#1C1A17`, optical top 44%, 2px `#D8D2C8` right edge on `#FBF9F6`).
3. Save both with Pillow `format="BMP"` (24-bit `BI_RGB`, 40-byte header, no alpha, no color profile), then run `tools/tests/test_check_installer.py`.
