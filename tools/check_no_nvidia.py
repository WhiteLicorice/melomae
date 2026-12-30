#!/usr/bin/env python3
"""Fail when an installer payload holds an NVIDIA file (tasks 27 and 28).

Melomae never bundles, mirrors, or hosts an NVIDIA file. The CUDA
libraries come from NVIDIA at run time, after the consent screen
(SRS section 11.12). This check enforces that rule for a payload
folder, for example an extracted NSIS installer, an AppImage mount,
or a .deb contents folder. It also accepts a single file.

A file fails when either test hits:

- the file name matches an NVIDIA library name pattern, or
- the file is a PE or ELF binary and its company name names NVIDIA.

The company test reads the VERSIONINFO `CompanyName` value of a PE
file. It accepts the UTF-16LE text `NVIDIA Corporation` in that
value. It also accepts the same text in an ELF file. Our own binaries
name NVIDIA in ordinary program strings (the download URLs and the
probe command). Those strings are not UTF-16LE company values, so
they do not fail this check.

The check fails closed on containers that it cannot look into.
When a target file is a 7z, cab, MSI, NSIS, deb, AppImage, squashfs,
tar, gz, xz, or zst file, the check prints a finding that names the
file and says "Extract it first". It then exits 1. The kind comes
from the first bytes of the file, not only from its name. An NSIS
installer is a PE file with a Nullsoft header inside it. The check
searches the head of a PE file for that signature. A zip file is the
one container that this check opens. It applies both tests to each
member.

Limit: a file with a neutral name and without its company text
passes. A stripped or renamed NVIDIA binary with no company text
passes on that path. The SHA-256 values in this repository pin
whole download archives. They do not pin single library files. This
check does not compare file hashes.

Usage:

    python tools/check_no_nvidia.py <folder-or-file> [...]

Exit code 0 means clean. Exit code 1 means at least one finding.
Findings print one per line unless `--quiet` is given. Standard
library only.
"""

from __future__ import annotations

import argparse
import io
import re
import sys
import zipfile
from pathlib import Path

# File name fragments of the NVIDIA libraries that Melomae loads at run
# time (`preload_library_names` in `crates/melomae-core/src/inference/
# onnx.rs`, the import table of `onnxruntime_providers_cuda.dll`, and
# the download folder of task 37), on Windows and on Linux. A payload
# file whose name holds one fragment is an NVIDIA file.
NAME_FRAGMENTS = (
    "cudart",
    "cublas",
    "cudnn",
    "cufft",
    "curand",
    "nvrtc",
    "nvblas",
    "nvcuda",
    "nvjitlink",
    "nvinfer",
    "nvonnxparser",
    "nvidia",
)

# The driver library on Linux is `libcuda.so.1`. The fragment `cuda`
# alone would also match our own file names, so it stays out. The
# exact soname stem matches here.
NAME_PATTERN = re.compile(r"(^|[^a-z0-9])libcuda($|[^a-z0-9])")

COMPANY_ASCII = b"NVIDIA Corporation"
COMPANY_UTF16 = "NVIDIA Corporation".encode("utf-16le")
COMPANY_KEY_UTF16 = "CompanyName".encode("utf-16le")


def name_hit(path: Path) -> bool:
    """True when the file name matches an NVIDIA library pattern."""
    lower = path.name.lower()
    if any(fragment in lower for fragment in NAME_FRAGMENTS):
        return True
    stem = Path(lower).stem
    return bool(NAME_PATTERN.search(stem))


def company_hit_data(data: bytes) -> bool:
    """True when PE or ELF bytes name NVIDIA as the company."""
    is_pe = data[:2] == b"MZ"
    is_elf = data[:4] == b"\x7fELF"
    if not (is_pe or is_elf):
        return False
    if COMPANY_UTF16 in data:
        return True
    index = data.find(COMPANY_KEY_UTF16)
    if index >= 0:
        window = data[index : index + 1024]
        text = window.decode("utf-16le", errors="ignore")
        if "NVIDIA" in text:
            return True
    if is_elf and COMPANY_ASCII in data:
        return True
    return False


def company_hit(path: Path) -> bool:
    """True when a PE or ELF file names NVIDIA as its company."""
    try:
        data = path.read_bytes()
    except OSError:
        return False
    return company_hit_data(data)


# First-bytes signatures of containers that this check does not open.
# A zip file is not in this list. The check opens zip files itself.
CLOSED_SIGNATURES = (
    ("7z", bytes.fromhex("377abcaf271c")),
    ("cab", b"MSCF"),
    ("msi", bytes.fromhex("d0cf11e0a1b11ae1")),
    ("deb", b"!<arch>\n"),
    ("squashfs", b"hsqs"),
    ("squashfs", b"sqsh"),
    ("gz", b"\x1f\x8b"),
    ("xz", bytes.fromhex("fd377a585a00")),
    ("zst", bytes.fromhex("28b52ffd")),
)

NSIS_MARKERS = (b"Nullsoft Install System", b"NullsoftInst")


def closed_kind(data: bytes) -> str | None:
    """The container kind from the first bytes, or None for a plain file."""
    for kind, signature in CLOSED_SIGNATURES:
        if data[: len(signature)] == signature:
            return kind
    if len(data) >= 262 and data[257:262] == b"ustar":
        return "tar"
    if data[:4] == b"\x7fELF" and data[8:10] == b"AI":
        return "AppImage"
    if data[:2] == b"MZ":
        head = data[: 2 * 1024 * 1024]
        if any(marker in head for marker in NSIS_MARKERS):
            return "NSIS"
        if bytes.fromhex("efbeadde") in head and b"Nullsoft" in head:
            return "NSIS"
    return None


def is_zip_data(data: bytes) -> bool:
    return data[:4] in (b"PK\x03\x04", b"PK\x05\x06", b"PK\x07\x08")


def zip_member_findings(path: Path, data: bytes) -> list[str]:
    """The findings for the members of a zip file."""
    try:
        archive = zipfile.ZipFile(io.BytesIO(data))
    except zipfile.BadZipFile:
        return [f"{path}: cannot look inside this zip archive. Extract it first"]
    findings = []
    for info in archive.infolist():
        if info.is_dir():
            continue
        member = Path(info.filename)
        label = f"{path}!{info.filename}"
        if name_hit(member):
            findings.append(f"{label}: NVIDIA file name")
        try:
            body = archive.read(info)
        except (zipfile.BadZipFile, OSError, RuntimeError):
            findings.append(f"{path}: cannot look inside this zip archive. Extract it first")
            continue
        if company_hit_data(body):
            findings.append(f"{label}: NVIDIA company name")
    return findings


def check_file(path: Path) -> list[str]:
    """The findings for one file. An empty list means clean."""
    findings = []
    if name_hit(path):
        findings.append(f"{path}: NVIDIA file name")
    try:
        data = path.read_bytes()
    except OSError:
        return findings
    if is_zip_data(data):
        findings.extend(zip_member_findings(path, data))
        return findings
    kind = closed_kind(data)
    if kind is not None:
        findings.append(
            f"{path}: cannot look inside this {kind} archive or installer. Extract it first"
        )
        return findings
    if company_hit_data(data):
        findings.append(f"{path}: NVIDIA company name")
    return findings


def find_nvidia_files(root: Path) -> list[str]:
    """Every NVIDIA finding under a folder, or for one file."""
    if root.is_file():
        return check_file(root)
    findings: list[str] = []
    for path in sorted(root.rglob("*")):
        if path.is_file():
            findings.extend(check_file(path))
    return findings


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("paths", nargs="+", help="payload folders or files to check")
    parser.add_argument("--quiet", action="store_true", help="print nothing")
    args = parser.parse_args(argv)

    findings: list[str] = []
    for raw in args.paths:
        path = Path(raw)
        if not path.exists():
            findings.append(f"{path}: path does not exist")
            continue
        findings.extend(find_nvidia_files(path))

    if findings and not args.quiet:
        for finding in findings:
            print(finding)
    if findings and not args.quiet:
        print(f"check_no_nvidia: {len(findings)} NVIDIA file(s) in the payload")
    return 1 if findings else 0


if __name__ == "__main__":
    sys.exit(main())
