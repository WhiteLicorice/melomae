#!/usr/bin/env python3
"""Add the two-line license header for the GPLv3 section 7 permission.

GPLv3 section 7 asks for a statement of the additional terms in the
relevant source files. No Melomae source file carries a license header
yet (task 66). This script prepares that mechanical change. It is a
dry run by default: it prints the files that would change and writes
nothing. Pass `--apply` to write the headers.

Each changed file gets this header at its top:

    // SPDX-License-Identifier: GPL-3.0-only
    // Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS

Python files under `tools/` are not in this batch. They are not part of
a binary. Add them in a later batch only if the owner asks for it.

A byte order mark stays first. A shebang line (`#!` that is not the
Rust inner attribute) stays first. The generated file
`src/bindings.ts` (ticket 18) stays out. Each other file gets the
header at its top.

    python tools/add_license_headers.py
    python tools/add_license_headers.py --apply

Standard library only.
"""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[1]

# The source folders of the shipped code: the core library, the CLI,
# the desktop shell, and the frontend.
ROOTS = [
    REPO_ROOT / "crates/melomae-core/src",
    REPO_ROOT / "crates/melomae-cli/src",
    REPO_ROOT / "src-tauri/src",
    REPO_ROOT / "src",
]

EXTENSIONS = (".rs", ".ts", ".tsx")

SLASH_HEADER = (
    "// SPDX-License-Identifier: GPL-3.0-only\n"
    "// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS\n"
)

BOM = b"\xef\xbb\xbf"

# Generated files stay out. Ticket 18 generates `src/bindings.ts`.
# A header in it would vanish at the next generation.
GENERATED_TAIL = ("src", "bindings.ts")


def is_excluded(path: Path) -> bool:
    """True for the generated frontend bindings file."""
    return path.parts[-2:] == GENERATED_TAIL


def insert_header(raw: bytes) -> bytes:
    """The file bytes with the header in the right place.

    A byte order mark stays first. A shebang line stays first. The
    Rust inner attribute form is not a shebang. The header
    then stands before it. CRLF files get a CRLF header.
    """
    prefix = b""
    rest = raw
    if rest.startswith(BOM):
        prefix = BOM
        rest = rest[len(BOM) :]
    header = SLASH_HEADER.replace("\n", "\r\n") if b"\r\n" in raw else SLASH_HEADER
    header_bytes = header.encode("utf-8")
    if rest.startswith(b"#!") and not rest.startswith(b"#!["):
        newline = rest.find(b"\n")
        if newline >= 0:
            return prefix + rest[: newline + 1] + header_bytes + rest[newline + 1 :]
        return prefix + rest + b"\n" + header_bytes
    return prefix + header_bytes + rest


def needs_header(path: Path) -> bool:
    """True when the file has no SPDX license identifier yet."""
    text = path.read_text(encoding="utf-8", errors="replace")
    return "SPDX-License-Identifier" not in text


def target_files() -> list[Path]:
    """Every source file that the header batch covers, sorted."""
    files: list[Path] = []
    for root in ROOTS:
        if root.is_dir():
            files.extend(
                path
                for path in sorted(root.rglob("*"))
                if path.is_file() and path.suffix in EXTENSIONS and not is_excluded(path)
            )
    return files


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--apply", action="store_true", help="write the headers (default: dry run)"
    )
    args = parser.parse_args(argv)

    changed = [path for path in target_files() if needs_header(path)]
    mode = "apply" if args.apply else "dry run"
    print(f"{mode}: {len(changed)} file(s) need the header")
    for path in changed:
        try:
            label = path.relative_to(REPO_ROOT).as_posix()
        except ValueError:
            label = str(path)
        print(f"  {label}")
        if args.apply:
            path.write_bytes(insert_header(path.read_bytes()))
    return 0


if __name__ == "__main__":
    sys.exit(main())
