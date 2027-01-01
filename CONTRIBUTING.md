# Contributing

## Sign the contributor agreement

Before a pull request can merge, its author signs the [Contributor License Agreement](CLA.md). You sign once, with a small pull request that adds your name to the table in that file. The steps are in its section "How to sign".

You keep the copyright in your work. The agreement lets the project owner license your work as part of Melomae, also under other terms than today's GPL-3.0-only.

If you contributed before the agreement existed, the same signature covers your earlier work.

The agreement also lets the owner license your contribution with the additional permission in `LICENSE-EXCEPTIONS` (GPLv3 section 7, for the NVIDIA libraries that Melomae loads at run time). That permission covers your contribution once you sign the agreement. It covers no other code.

## Do the work

- `tasks/README.md` is the task board and explains how to pick a task and how to finish it.
- `AGENTS.md` holds the working rules, for people and for coding agents.
- `PLAYBOOK.md` holds the practical lessons of this repository, such as the memory that the tests need.
- `VOICE.md` is a guide for contributors. Read it before you change any text a user sees.
- `docs/melomae-srs.md` defines what the product does. `docs/melomae-stack.md` defines how it is built.
- `pnpm verify` is the gate. It must pass before a merge.

## Prerequisites

- Node.js 24 and pnpm 12.6.0. The `packageManager` field pins pnpm.
- Rust 1.95 or later. On Windows, use the MSVC toolchain.
- Python 3.10 or later.
- uv 0.12 or later.
- On Linux, the WebKitGTK 4.1 development packages.

## Setup

```powershell
pnpm install
```

## Development commands

| Command | Purpose |
| --- | --- |
| `pnpm dev` | Run the Vite dev server. |
| `pnpm tauri dev` | Run the desktop app in development. |
| `pnpm build` | Typecheck and build the frontend. |
| `pnpm typecheck` | Typecheck the frontend. |
| `pnpm lint` | Lint the frontend. |
| `pnpm test` | Run the frontend tests. |
| `pnpm verify` | Run the full gate. |
| `pnpm tauri build` | Build the desktop installer. |
| `pnpm release:windows` | Build the Windows installer and run its checks. |

## The verify gate

`pnpm verify` runs these checks in order:

1. `python tools/fetch_ffmpeg.py` and `python tools/fetch_onnxruntime.py`
2. `python tasks/validate_board.py`
3. `python -m unittest discover -s tasks -p "test_*.py"`
4. Frontend typecheck, lint, Vitest, and build
5. `pnpm bindings:check`
6. `cargo fmt --check`
7. `cargo clippy --workspace -- -D warnings`
8. `cargo test --workspace --no-fail-fast`
9. `python tools/generate_notices.py --check`
10. `python tools/cargo_deny.py check licenses`
11. `uv run --project tools pytest`

The gate builds no installer. Build the Windows installer and run its checks with `pnpm release:windows`. The command builds, extracts the payload, runs both checkers, refuses a Microsoft runtime file, and writes the SHA-256 file beside the installer. It starts no installer.

## Repository layout

| Path | Contents |
| --- | --- |
| `crates/melomae-core` | The pipeline. It must not depend on any `tauri` crate. |
| `crates/melomae-cli` | A headless command line over the core. |
| `src` | The React frontend. |
| `src-tauri` | The Tauri app. It holds commands, events, and packaging only. |
| `tools` | The uv Python project. |
| `docs` | The product requirements and the stack. |
| `tasks` | The task board. |
| `.vendored` | The pinned agent skills and their sync scripts. |
| `.agents/skills`, `.claude/skills` | The installed copies of those skills. |

## Agent skills

The repository pins two agent skills as shallow git submodules under `.vendored`:

| Skill | Submodule | Upstream | Use |
| --- | --- | --- | --- |
| impeccable | `.vendored/impeccable` | <https://github.com/pbakaus/impeccable> | Design work and UI audits. |
| ponytail | `.vendored/ponytail` | <https://github.com/DietrichGebert/ponytail> | The smallest change that solves the task, and code audits. |

The installed copies are in `.agents/skills` and `.claude/skills`. Both are
committed, so a clone without submodules still has the skills. Do not edit a
copy by hand.

Each skill has its own sync script next to its submodule. The script replaces
that skill's folders in `.agents/skills` and `.claude/skills` with the pinned
upstream files. Impeccable ships a separate Claude build, and the script copies
that build to `.claude/skills`.

Copy the pinned commit again:

```powershell
git submodule update --init --depth 1 .vendored/ponytail
pwsh -File .vendored/ponytail-sync.ps1
```

Move the pin to the upstream tip and copy:

```powershell
pwsh -File .vendored/ponytail-sync.ps1 -Update
```

Use `impeccable` in place of `ponytail` for the other skill. On Linux or macOS,
run `bash .vendored/ponytail-sync.sh`, with `--update` to move the pin. Read the
diff, then commit the submodule pointer and both copies in one commit.

Keep `--depth 1`. A full clone of impeccable downloads more than 850 MB.
