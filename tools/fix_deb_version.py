#!/usr/bin/env python3
"""Give a built .deb its tilde version and its tilde file name.

Tauri accepts only a semantic version in its config. A nightly
semantic version sorts above its stable form inside a Debian
package, which is wrong for apt. The deb form uses a tilde:
``0.1.1~nightly.20270102`` sorts below ``0.1.1``.

Run on the Linux build runner after the Tauri build:

    python tools/fix_deb_version.py <deb> <deb-version> [<appimage>]

The tool extracts the control file with dpkg-deb, rewrites the
Version line, rebuilds the package, and renames the file. An
AppImage takes only the rename. Data files stay untouched.

Standard library plus dpkg-deb.
"""

from __future__ import annotations

import re
import subprocess
import sys
import tempfile
from pathlib import Path


def default_runner(cmd: list[str]) -> tuple[int, str, str]:
    result = subprocess.run(cmd, capture_output=True, text=True)
    return result.returncode, result.stdout, result.stderr


def rewrite_control(control: str, version: str) -> str:
    lines = control.splitlines(keepends=True)
    for index, line in enumerate(lines):
        if line.startswith("Version:"):
            ending = "\r\n" if line.endswith("\r\n") else "\n"
            lines[index] = f"Version: {version}{ending}"
            return "".join(lines)
    raise ValueError("control file has no Version line")


def renamed_deb_name(filename: str, version: str) -> str:
    match = re.match(r"^(.*_)[^_]+(_.*)$", filename)
    if not match:
        raise ValueError(f"cannot read a version from {filename!r}")
    return f"{match.group(1)}{version}{match.group(2)}"


def rename_appimage(path: Path, version: str) -> Path:
    target = path.with_name(renamed_deb_name(path.name, version))
    path.rename(target)
    return target


def fix_deb(deb: Path, version: str, runner=default_runner) -> Path:
    deb = Path(deb)
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp) / "root"
        root.mkdir()

        def run(cmd: list[str]) -> None:
            rc, out, err = runner(cmd)
            if rc != 0:
                raise RuntimeError(
                    f"dpkg-deb {' '.join(cmd[1:2])} failed: {(out + err).strip()}")

        # -e puts the control files in the named directory itself.
        (root / "DEBIAN").mkdir(parents=True, exist_ok=True)
        run(["dpkg-deb", "-e", str(deb), str(root / "DEBIAN")])
        run(["dpkg-deb", "-x", str(deb), str(root)])
        control_path = root / "DEBIAN" / "control"
        control = control_path.read_text(encoding="utf-8")
        control_path.write_text(rewrite_control(control, version),
                                encoding="utf-8")
        target = deb.with_name(renamed_deb_name(deb.name, version))
        # Build beside the original, then replace. A plain stable
        # version keeps its file name, so the target can be the
        # deb path itself. Deleting the original after the build
        # would delete the new package too.
        built = deb.with_name(deb.name + ".rebuilt")
        run(["dpkg-deb", "--build", "--root-owner-group", str(root), str(built)])
        built.replace(target)
        if deb != target:
            deb.unlink(missing_ok=True)
    return target


def main(argv: list[str] | None = None) -> int:
    args = list(sys.argv[1:] if argv is None else argv)
    if len(args) not in (2, 3):
        print("usage: fix_deb_version.py <deb> <deb-version> [<appimage>]")
        return 1
    try:
        new_path = fix_deb(Path(args[0]), args[1])
        print(f"deb rewritten: {new_path}")
        if len(args) == 3:
            image = rename_appimage(Path(args[2]), args[1])
            print(f"appimage renamed: {image}")
    except (RuntimeError, ValueError, OSError) as exc:
        print(f"::error::{exc}")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
