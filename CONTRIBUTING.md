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
- `docs/melomae-srs.md` defines what the product does. `docs/melomae-stack.md` defines how it is built.
- `pnpm verify` is the gate. It must pass before a merge.
