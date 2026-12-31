#!/usr/bin/env python3
"""Fail when an installer payload holds an NVIDIA file (tasks 27 and 28).

Melomae never bundles, mirrors, or hosts an NVIDIA file. The CUDA
libraries come from NVIDIA at run time, after the consent screen
(SRS section 11.12). This check enforces that rule for a payload
folder, for example an extracted NSIS installer, an AppImage mount,
or a .deb contents folder. It also accepts a single file.

A file fails when either test hits:

- the file name matches an NVIDIA library name pattern (text file
  suffixes stay out of this rule), or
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
reads that firstheader. Its flags field marks an uninstaller stub.
Its length fields bound the compressed header and the data block.
A stub uninstaller with no data block is a program, not a container
of files. It passes this check. An NSIS file with a data block
fails closed. A zip file is the one container that this check
opens. Each member gets the same treatment as a file. Members
inside a nested zip get the same treatment again, to a depth
limit. A zip nested past the limit fails closed. A target that
does not exist, an empty folder, and a file that the check cannot
read all fail.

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
import os
import re
import struct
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


# Text suffixes stay out of the name rule. A clean note file with an
# NVIDIA word in its name is not a library. The content rules still
# apply to text files. A library name with a version suffix, as in
# `libcudart.so.12`, stands outside this set and still fails.
TEXT_SUFFIXES = (
    ".txt",
    ".md",
    ".rst",
    ".json",
    ".toml",
    ".yaml",
    ".yml",
    ".html",
    ".css",
    ".js",
    ".ts",
    ".map",
    ".svg",
    ".png",
    ".ico",
)


def name_hit(path: Path) -> bool:
    """True when the file name matches an NVIDIA library pattern."""
    if path.suffix.lower() in TEXT_SUFFIXES:
        return False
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
    ("bz2", b"BZh"),
    ("cpio", b"07070"),
)

NSIS_MARKERS = (b"Nullsoft Install System", b"NullsoftInst")
NSIS_SIG = bytes.fromhex("efbeadde") + b"NullsoftInst"
FH_SIZE = 28
FH_FLAGS_UNINSTALL = 1
FH_FLAGS_MASK = 0xF


def find_firstheader(data: bytes) -> tuple[int, int, int] | None:
    """The `(flags, length_of_header, length_of_all)` of an NSIS file.

    The layout comes from `exehead/fileform.h` in the NSIS source.
    The struct holds flags, siginfo (0xDEADBEEF), the three FH_INT
    values ("Null", "soft", "Inst"), length_of_header, and
    length_of_all_following_data. The last field counts from the
    flags field to the end of the file, CRC included. A candidate
    counts only when that count lands exactly at the end of file.
    """
    head = data[: 2 * 1024 * 1024]
    index = 0
    while True:
        match = head.find(NSIS_SIG, index)
        if match < 0:
            return None
        start = match - 4
        if start >= 0 and match + 24 <= len(data):
            flags = struct.unpack_from("<i", data, start)[0]
            length_header, length_all = struct.unpack_from("<ii", data, match + 16)
            if (
                flags & ~FH_FLAGS_MASK == 0
                and length_header >= 0
                and length_all >= FH_SIZE
                and start + length_all == len(data)
            ):
                return flags, length_header, length_all
        index = match + 1


def nsis_is_container(data: bytes) -> bool:
    """True when an NSIS file holds a data block of files.

    An uninstaller stub carries FH_FLAGS_UNINSTALL and no data block
    past its compressed header. It is a program, not a container.
    An NSIS marker with no valid firstheader fails closed.
    """
    found = find_firstheader(data)
    if found is None:
        head = data[: 2 * 1024 * 1024]
        if any(marker in head for marker in NSIS_MARKERS):
            return True
        return bytes.fromhex("efbeadde") in head and b"Nullsoft" in head
    flags, length_header, length_all = found
    if flags & FH_FLAGS_UNINSTALL and length_all <= FH_SIZE + length_header + 4:
        return False
    return True


def closed_kind(data: bytes) -> str | None:
    """The container kind from the first bytes, or None for a plain file."""
    if data[:8] == b"!<thin>\n":
        # A thin archive names external files. The bytes of the
        # members stand outside the archive. No check can see
        # them here. The archive fails closed.
        return "thin ar"
    if data[:8] == b"!<arch>\n":
        # A .deb and a static library archive share the ar form.
        # The first member name separates them. A .deb starts
        # with the debian-binary member. A static archive starts
        # with a symbol table or an object member. The check
        # opens static archives member by member. It never
        # treats one as a plain file.
        first = data[8:24].decode("ascii", errors="ignore").strip().rstrip("/")
        return "deb" if first == "debian-binary" else "ar"
    for kind, signature in CLOSED_SIGNATURES:
        if kind == "deb":
            continue
        if data[: len(signature)] == signature:
            return kind
    if len(data) >= 262 and data[257:262] == b"ustar":
        return "tar"
    if data[:4] == b"\x7fELF" and data[8:10] == b"AI":
        return "AppImage"
    if data[:2] == b"MZ" and nsis_is_container(data):
        return "NSIS"
    return None


def is_zip_data(data: bytes) -> bool:
    """True for zip bytes, by first bytes or by the end record.

    A prefix or a PE program in front of the zip hides the first
    bytes. `zipfile.is_zipfile` finds the end-of-central-directory
    record in both forms. A broken zip keeps its first bytes and
    then fails to open. That path fails closed in the caller.
    """
    if data[:4] in (b"PK\x03\x04", b"PK\x05\x06", b"PK\x07\x08"):
        return True
    return zipfile.is_zipfile(io.BytesIO(data))


MAX_ZIP_DEPTH = 4


def ar_member_findings(label: str, data: bytes, depth: int) -> list[str]:
    """The findings for the members of a static ar archive.

    A malformed member table fails closed. Each member gets file
    treatment, as with zip members.
    """
    fail = [f"{label}: cannot look inside this ar archive. Extract it first"]
    if depth >= MAX_ZIP_DEPTH:
        return fail
    raw_members: list[tuple[str, bytes]] = []
    offset = 8
    while offset < len(data):
        if offset + 60 > len(data) or data[offset + 58 : offset + 60] != b"`\n":
            return fail
        raw_name = data[offset : offset + 16].decode("ascii", errors="ignore")
        try:
            size = int(data[offset + 48 : offset + 58].decode("ascii").strip())
        except (UnicodeDecodeError, ValueError):
            return fail
        body_start = offset + 60
        body = data[body_start : body_start + size]
        if len(body) < size:
            return fail
        if size % 2 and body_start + size >= len(data):
            # An odd member at the end needs its pad byte. A cut
            # file that lacks it fails closed.
            return fail
        raw_members.append((raw_name.strip(), body))
        offset = body_start + size + (size % 2)
    long_names = b""
    for name, body in raw_members:
        if name == "//":
            long_names = body
            break
    findings = []
    for name, body in raw_members:
        display = name.rstrip("/")
        if name.startswith("/") and name[1:].isdigit():
            start = int(name[1:])
            end = long_names.find(b"/\n", start)
            if end < 0:
                end = long_names.find(b"\n", start)
            if end < 0:
                end = long_names.find(b"/", start)
            if end < 0:
                end = len(long_names)
            display = long_names[start:end].decode("ascii", errors="ignore")
        elif name.startswith("#1/"):
            try:
                name_len = int(name[3:])
            except ValueError:
                return fail
            display = body[:name_len].decode("ascii", errors="ignore")
            body = body[name_len:]
        member_label = f"{label}!{display}"
        if name_hit(Path(display)):
            findings.append(f"{member_label}: NVIDIA file name")
        findings.extend(check_bytes(member_label, body, depth + 1))
    return findings


def check_bytes(label: str, data: bytes, depth: int) -> list[str]:
    """The content findings for one byte string under a label."""
    if is_zip_data(data):
        if depth >= MAX_ZIP_DEPTH:
            return [f"{label}: zip archive nested too deep. Extract it first"]
        return zip_member_findings(label, data, depth)
    kind = closed_kind(data)
    if kind == "ar":
        return ar_member_findings(label, data, depth)
    if kind is not None:
        return [f"{label}: cannot look inside this {kind} archive or installer. Extract it first"]
    if company_hit_data(data):
        return [f"{label}: NVIDIA company name"]
    return []


def zip_member_findings(label: str, data: bytes, depth: int) -> list[str]:
    """The findings for the members of a zip file. Members get file treatment."""
    try:
        archive = zipfile.ZipFile(io.BytesIO(data))
    except zipfile.BadZipFile:
        return [f"{label}: cannot look inside this zip archive. Extract it first"]
    findings = []
    for info in archive.infolist():
        if info.is_dir():
            continue
        member = Path(info.filename)
        member_label = f"{label}!{info.filename}"
        if name_hit(member):
            findings.append(f"{member_label}: NVIDIA file name")
        try:
            body = archive.read(info)
        except (zipfile.BadZipFile, OSError, RuntimeError):
            findings.append(f"{label}: cannot look inside this zip archive. Extract it first")
            continue
        findings.extend(check_bytes(member_label, body, depth + 1))
    return findings


def payload_file_findings(path: Path, label: str) -> list[str]:
    """The findings for one payload file under one label.

    Other payload checks share this code. The label names the file
    in the findings. The path gives the name and the content.
    """
    findings = []
    if name_hit(path):
        findings.append(f"{label}: NVIDIA file name")
    try:
        data = path.read_bytes()
    except OSError:
        findings.append(f"{label}: cannot read this file")
        return findings
    findings.extend(check_bytes(label, data, 0))
    return findings


def check_file(path: Path) -> list[str]:
    """The findings for one file. An empty list means clean."""
    return payload_file_findings(path, str(path))


def is_link(path: Path) -> bool:
    """True for a symbolic link or a junction."""
    if path.is_symlink():
        return True
    is_junction = getattr(path, "is_junction", None)
    return bool(is_junction and is_junction())


def find_nvidia_files(root: Path) -> list[str]:
    """Every NVIDIA finding under a folder, or for one file."""
    if not root.exists():
        return [f"{root}: path does not exist"]
    if root.is_file():
        return check_file(root)
    findings: list[str] = []
    if is_link(root):
        findings.append(f"{root}: symbolic link or junction. Extract it first")
        return findings
    saw_file = False
    for dirpath, dirnames, filenames in os.walk(root, followlinks=False):
        kept = []
        for name in dirnames:
            entry = Path(dirpath) / name
            if is_link(entry):
                findings.append(f"{entry}: symbolic link or junction. Extract it first")
            else:
                kept.append(name)
        dirnames[:] = kept
        for name in sorted(filenames):
            saw_file = True
            findings.extend(check_file(Path(dirpath) / name))
    if not saw_file and not findings:
        return [f"{root}: empty folder. Nothing was checked"]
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
