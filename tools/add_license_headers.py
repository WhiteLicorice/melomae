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
                if path.is_file() and path.suffix in EXTENSIONS
            )
    return files


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--apply", action="store_true", help="write the headers (default: dry run)"
    )
    args = parser.parse_args()

    changed = [path for path in target_files() if needs_header(path)]
    mode = "apply" if args.apply else "dry run"
    print(f"{mode}: {len(changed)} file(s) need the header")
    for path in changed:
        print(f"  {path.relative_to(REPO_ROOT).as_posix()}")
        if args.apply:
            raw = path.read_bytes()
            header = SLASH_HEADER.replace("\n", "\r\n") if b"\r\n" in raw else SLASH_HEADER
            path.write_bytes(header.encode("utf-8") + raw)
    return 0


if __name__ == "__main__":
    sys.exit(main())
