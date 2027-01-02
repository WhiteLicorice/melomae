#!/usr/bin/env python3
"""Hold the one version in every file that carries it.

Run from the repository root:

    python tools/set_version.py 1.2.3          # set every holder
    python tools/set_version.py --check 1.2.3  # fail unless all equal 1.2.3
    python tools/set_version.py --check        # fail unless all agree
    python tools/set_version.py --read         # print the common version
    python tools/set_version.py --deb-version 0.1.1-nightly.20270108

The version is semantic versioning 2.0.0 without a leading ``v``.
Holders: the workspace version in ``Cargo.toml``, the package version
in ``src-tauri/Cargo.toml``, ``package.json``, the Tauri config, and
the two tools project files. The crates inherit the workspace
version, so they hold no literal of their own.

A nightly version sorts below its stable form in semantic order. A
Debian version sorts the other way, so the deb form replaces the
first hyphen with a tilde: ``0.1.1~nightly.20270108`` is older than
``0.1.1`` for apt and for dpkg.

Standard library only.
"""

from __future__ import annotations

import argparse
import hashlib
import re
import sys
from dataclasses import dataclass
from datetime import date
from pathlib import Path

SEMVER = re.compile(
    r"^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)"
    r"(?:-((?:0|[1-9]\d*|\d*[a-zA-Z-][0-9a-zA-Z-]*)(?:\.(?:0|[1-9]\d*|\d*[a-zA-Z-][0-9a-zA-Z-]*))*))?"
    r"(?:\+([0-9a-zA-Z-]+(?:\.[0-9a-zA-Z-]+)*))?$"
)

# (path, section) for toml holders; section is None for JSON holders.
TOML_HOLDERS = (
    ("Cargo.toml", "workspace.package"),
    ("src-tauri/Cargo.toml", "package"),
    ("tools/pyproject.toml", "project"),
    ("tools/oldtorch/pyproject.toml", "project"),
)
JSON_HOLDERS = ("package.json", "src-tauri/tauri.conf.json")
VERSION_HOLDERS = tuple(p for p, _ in TOML_HOLDERS) + JSON_HOLDERS


@dataclass(frozen=True)
class SemVer:
    major: int
    minor: int
    patch: int
    prerelease: tuple[str, ...] = ()
    build: str = ""

    def core(self) -> str:
        return f"{self.major}.{self.minor}.{self.patch}"

    def __str__(self) -> str:
        text = self.core()
        if self.prerelease:
            text += "-" + ".".join(self.prerelease)
        if self.build:
            text += "+" + self.build
        return text


def parse_semver(text: str) -> SemVer:
    match = SEMVER.fullmatch(text or "")
    if not match:
        raise ValueError(f"not a semantic version 2.0.0 value: {text!r}")
    prerelease = tuple(match.group(4).split(".")) if match.group(4) else ()
    return SemVer(int(match.group(1)), int(match.group(2)), int(match.group(3)),
                  prerelease, match.group(5) or "")


def is_valid_semver(text: str) -> bool:
    return bool(SEMVER.fullmatch(text or ""))


def parse_tag(tag: str) -> str:
    if not tag.startswith("v"):
        raise ValueError(f"tag {tag!r} has no leading v")
    version = tag[1:]
    parse_semver(version)
    return version


def is_prerelease_version(version: str) -> bool:
    return bool(parse_semver(version).prerelease)


def _cmp(a: int, b: int) -> int:
    return (a > b) - (a < b)


def compare_semver(left: str, right: str) -> int:
    a, b = parse_semver(left), parse_semver(right)
    for x, y in ((a.major, b.major), (a.minor, b.minor), (a.patch, b.patch)):
        if x != y:
            return _cmp(x, y)
    if not a.prerelease and not b.prerelease:
        return 0
    if not a.prerelease:
        return 1
    if not b.prerelease:
        return -1
    for x, y in zip(a.prerelease, b.prerelease):
        if x == y:
            continue
        x_num, y_num = x.isdigit(), y.isdigit()
        if x_num and y_num:
            return _cmp(int(x), int(y))
        if x_num:
            return -1
        if y_num:
            return 1
        return _cmp(0, 1) if x < y else -1
    return _cmp(len(a.prerelease), len(b.prerelease))


def bump_semver(version: str, part: str) -> str:
    parsed = parse_semver(version)
    if parsed.prerelease or parsed.build:
        raise ValueError(f"cannot bump a pre-release or build version: {version!r}")
    if part == "major":
        return f"{parsed.major + 1}.0.0"
    if part == "minor":
        return f"{parsed.major}.{parsed.minor + 1}.0"
    if part == "patch":
        return f"{parsed.major}.{parsed.minor}.{parsed.patch + 1}"
    raise ValueError(f"unknown bump part {part!r}; use patch, minor, or major")


def is_nightly_version(version: str) -> bool:
    try:
        parsed = parse_semver(version)
    except ValueError:
        return False
    if len(parsed.prerelease) != 2 or parsed.prerelease[0] != "nightly":
        return False
    digits = parsed.prerelease[1]
    if len(digits) != 8 or not digits.isdigit():
        return False
    try:
        date(int(digits[:4]), int(digits[4:6]), int(digits[6:8]))
    except ValueError:
        return False
    return True


def is_nightly_tag(tag: str) -> bool:
    return tag.startswith("v") and is_nightly_version(tag[1:])


def deb_version(version: str) -> str:
    parsed = parse_semver(version)
    if not parsed.prerelease:
        return parsed.core()
    tail = ".".join(parsed.prerelease).replace("-", ".")
    return f"{parsed.core()}~{tail}"


def asset_names(version: str) -> dict[str, str]:
    parse_semver(version)
    deb = deb_version(version)
    return {
        "windows": f"Melomae_{version}_x64-setup.exe",
        "deb": f"Melomae_{deb}_amd64.deb",
        "appimage": f"Melomae_{deb}_amd64.AppImage",
        "sums": "SHA256SUMS.txt",
    }


def asset_filenames(version: str) -> list[str]:
    names = asset_names(version)
    return [names["windows"], names["deb"], names["appimage"], names["sums"]]


def _toml_section_span(lines: list[str], section: str) -> tuple[int, int]:
    start = None
    for index, line in enumerate(lines):
        header = re.match(r"\s*\[([^\]]+)\]\s*(?:#.*)?$", line)
        if header and header.group(1).strip() == section:
            start = index + 1
            break
    if start is None:
        raise ValueError(f"section [{section}] not found")
    end = len(lines)
    for index in range(start, len(lines)):
        if re.match(r"\s*\[", lines[index]):
            end = index
            break
    return start, end


def _read_toml_holder(path: Path, section: str) -> str:
    lines = path.read_text(encoding="utf-8").splitlines()
    start, end = _toml_section_span(lines, section)
    for line in lines[start:end]:
        match = re.match(r'\s*version\s*=\s*"([^"]+)"', line)
        if match:
            return match.group(1)
    raise ValueError(f"no version line in section [{section}]")


def _write_toml_holder(path: Path, section: str, version: str) -> None:
    text = path.read_text(encoding="utf-8")
    lines = text.splitlines(keepends=True)
    start, end = _toml_section_span(lines, section)
    for index in range(start, end):
        match = re.match(r'(\s*version\s*=\s*")[^"]+(")', lines[index])
        if match:
            ending = "\r\n" if lines[index].endswith("\r\n") else "\n"
            body = lines[index].rstrip("\r\n")
            lines[index] = match.group(1) + version + match.group(2) + body[match.end():] + ending
            path.write_text("".join(lines), encoding="utf-8")
            return
    raise ValueError(f"no version line in section [{section}] in {path}")


_JSON_VERSION = re.compile(r'("version"\s*:\s*")[^"]+(")')


def _read_json_holder(path: Path) -> str:
    match = _JSON_VERSION.search(path.read_text(encoding="utf-8"))
    if not match:
        raise ValueError("no version value found")
    return match.group(0).split('"')[3]


def _write_json_holder(path: Path, version: str) -> None:
    text = path.read_text(encoding="utf-8")
    new, count = _JSON_VERSION.subn(
        lambda m: m.group(1) + version + m.group(2), text, count=1)
    if not count:
        raise ValueError(f"no version value found in {path}")
    path.write_text(new, encoding="utf-8")


def read_holder_versions(root: Path) -> dict[str, str]:
    values: dict[str, str] = {}
    for rel, section in TOML_HOLDERS:
        values[rel] = _read_toml_holder(root / rel, section)
    for rel in JSON_HOLDERS:
        values[rel] = _read_json_holder(root / rel)
    return values


def check_agreement(root: Path, expected: str | None = None) -> list[str]:
    findings: list[str] = []
    try:
        values = read_holder_versions(root)
    except (OSError, ValueError) as exc:
        return [f"cannot read a version holder: {exc}"]
    reference = expected
    if reference is None:
        reference = values.get("Cargo.toml", "")
    for rel in VERSION_HOLDERS:
        value = values.get(rel, "")
        if expected is not None and value != expected:
            findings.append(
                f"{rel}: version {value} does not equal expected version {expected}")
        elif expected is None and value != reference:
            findings.append(
                f"{rel}: version {value} does not equal Cargo.toml version {reference}")
    return findings


def common_version(root: Path) -> str:
    findings = check_agreement(root)
    if findings:
        raise ValueError("; ".join(findings))
    return read_holder_versions(root)["Cargo.toml"]


def set_holder_versions(root: Path, version: str) -> list[str]:
    parse_semver(version)
    for rel, section in TOML_HOLDERS:
        _write_toml_holder(root / rel, section, version)
    for rel in JSON_HOLDERS:
        _write_json_holder(root / rel, version)
    return list(VERSION_HOLDERS)


def sha256_of(path: Path) -> str:
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def write_sha256sums(paths: list[Path], out: Path) -> str:
    lines = []
    for path in sorted(paths, key=lambda p: p.name):
        lines.append(f"{sha256_of(path)}  {path.name}\n")
    out.write_text("".join(lines), encoding="utf-8")
    return out.read_text(encoding="utf-8")


def verify_sha256sums(folder: Path, sums: Path) -> list[str]:
    findings: list[str] = []
    for line in sums.read_text(encoding="utf-8").splitlines():
        if not line.strip():
            continue
        parts = line.split()
        if len(parts) != 2:
            findings.append(f"{sums.name}: malformed line {line!r}")
            continue
        want, name = parts
        target = folder / name
        if not target.is_file():
            findings.append(f"{name}: file missing beside SHA256SUMS.txt")
        elif sha256_of(target) != want.lower():
            findings.append(f"{name}: sha256 differs from SHA256SUMS.txt")
    return findings


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("set", nargs="?", help="version to set in every holder")
    group.add_argument("--check", nargs="?", const="", help="version to check")
    group.add_argument("--read", action="store_true", help="print the common version")
    group.add_argument("--deb-version", metavar="VERSION", help="print the deb form")
    parser.add_argument("--write-deb-override", metavar="PATH",
                        help="with --deb-version, write a Tauri config override")
    args = parser.parse_args(argv)
    root = Path.cwd()
    try:
        if args.set:
            for rel in set_holder_versions(root, args.set):
                print(f"set {rel} to {args.set}")
            return 0
        if args.deb_version:
            value = deb_version(args.deb_version)
            if args.write_deb_override:
                import json

                Path(args.write_deb_override).write_text(
                    json.dumps({"version": value}, indent=2) + "\n",
                    encoding="utf-8")
                print(f"deb override written to {args.write_deb_override}: {value}")
            else:
                print(value)
            return 0
        if args.read:
            print(common_version(root))
            return 0
        expected = args.check or None
        findings = check_agreement(root, expected)
    except ValueError as exc:
        print(f"::error::{exc}")
        return 1
    if findings:
        for finding in findings:
            print(f"::error::{finding}")
        return 1
    print("all version holders agree")
    return 0


if __name__ == "__main__":
    sys.exit(main())
