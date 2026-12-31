#!/usr/bin/env python3
"""Fail when a built installer or its payload breaks the release rules.

This check belongs to the release path (ticket 27). It does not run
in `pnpm verify`, because the gate builds no installer. Run it after
`pnpm tauri build` and after an archive tool extracts the installer.

    python tools/check_installer.py <installer.exe> <payload-folder>
    python tools/check_installer.py --write-checksum <installer.exe>

The check fails when the installer is larger than 150 MB. It fails
when a listed file is missing from the payload. It fails when a
file is present that nobody listed. It fails when the hash of the
model or a runtime library differs from its pin. It fails when the
installer manifest asks for administrator rights. The manifest test
reads the requestedExecutionLevel value from the installer bytes.
A per user installer carries the level asInvoker. NSIS writes
that spelling for RequestExecutionLevel user.

Use `--write-checksum` to write the SHA-256 checksum file beside
the installer. The file name adds .sha256 to the installer name.
The file holds the hash, two spaces, and the installer name.

The payload list names every file the installer may install. The
bundle configuration tests hold the installer resources to the
same list. Standard library only.
"""

from __future__ import annotations

import argparse
import hashlib
import re
import sys
from pathlib import Path

# The size budget of SRS section 3 and Stack section J. The value
# counts binary megabytes.
MAX_INSTALLER_BYTES = 150 * 1024 * 1024

# The pin of `models/apollo.onnx`. The file
# `models/apollo.onnx.sha256` holds the same value.
MODEL_SHA256 = "fdf62f6c0ba5daf3a38c1761443456e4656707218b91a19cdad41a5d4bad78b9"

# The pins of the ONNX Runtime libraries of the pinned package.
# `tools/fetch_onnxruntime.py` pins the package file. These values
# pin the library files inside the package.
ONNX_SHA256 = "cb2fa518b18356617f6f9f460c012501da2819ec7e5c1d80bd8f5de20492db0c"
ONNX_SHARED_SHA256 = "8cea20be64259950cda8643af0ed42c2a424400fc3bb9bb29f9a35cee6b3419f"

# Every file the Windows installer may install, relative to the
# install folder. The first two files come from the bundler. The
# rest come from the bundle resources. The app reads the model and
# the runtime library beside the executable. It reads the notices
# from the resource folder beside the executable.
PAYLOAD_FILES = (
    "melomae.exe",
    "uninstall.exe",
    "apollo.onnx",
    "onnxruntime.dll",
    "onnxruntime_providers_shared.dll",
    "LICENSE",
    "LICENSE-EXCEPTIONS",
    "THIRD_PARTY_NOTICES.md",
    "models/NOTICE.md",
    "onnxruntime/LICENSE",
    "onnxruntime/ThirdPartyNotices.txt",
)

def pinned_files() -> dict[str, str]:
    """The hash pin of each payload file that has one."""
    return {
        "apollo.onnx": MODEL_SHA256,
        "onnxruntime.dll": ONNX_SHA256,
        "onnxruntime_providers_shared.dll": ONNX_SHARED_SHA256,
    }


def sha256_of(path: Path) -> str:
    """The hex SHA-256 of a file."""
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for block in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def execution_level(data: bytes) -> str | None:
    """The requestedExecutionLevel level of a PE manifest, or None.

    The manifest text stands in the bytes as plain text or as
    UTF-16LE text. The search reads both forms.
    """
    pattern = re.compile(r'requestedExecutionLevel[^>]*level\s*=\s*"([^"]+)"')
    text = data.decode("utf-8", errors="ignore")
    match = pattern.search(text)
    if match:
        return match.group(1).lower()
    text16 = data.decode("utf-16le", errors="ignore")
    match = pattern.search(text16)
    if match:
        return match.group(1).lower()
    return None


def payload_findings(payload: Path) -> list[str]:
    """Every content finding for one extracted payload folder."""
    if not payload.is_dir():
        return [f"{payload}: payload folder does not exist"]
    findings: list[str] = []
    actual: set[str] = set()
    for path in sorted(payload.rglob("*")):
        if path.is_symlink():
            findings.append(f"{path}: symbolic link or junction")
            continue
        if path.is_file():
            actual.add(path.relative_to(payload).as_posix())
    listed = set(PAYLOAD_FILES)
    for relative in sorted(listed - actual):
        findings.append(f"{relative}: missing from the payload")
    for relative in sorted(actual - listed):
        findings.append(f"{relative}: unlisted file in the payload")
    for relative, pin in sorted(pinned_files().items()):
        target = payload / relative
        if target.is_file():
            digest = sha256_of(target)
            if digest != pin:
                findings.append(
                    f"{relative}: hash {digest} differs from the pin {pin}"
                )
    return findings


def installer_findings(
    installer: Path,
    payload: Path,
    *,
    max_bytes: int = MAX_INSTALLER_BYTES,
) -> list[str]:
    """Every finding for one installer and its extracted payload."""
    if not installer.is_file():
        return [f"{installer}: installer does not exist"]
    findings: list[str] = []
    size = installer.stat().st_size
    if size > max_bytes:
        findings.append(
            f"{installer}: size {size} bytes exceeds the limit {max_bytes} bytes"
        )
    try:
        data = installer.read_bytes()
    except OSError:
        findings.append(f"{installer}: cannot read this file")
        return findings
    level = execution_level(data)
    # NSIS writes the level "asInvoker" for RequestExecutionLevel
    # user. Both spellings mean the installer runs as the current
    # user with no administrator rights.
    if level not in ("user", "asinvoker"):
        findings.append(
            f"{installer}: requestedExecutionLevel is {level!r}, not user"
        )
    findings.extend(payload_findings(payload))
    return findings


def write_checksum(installer: Path) -> Path:
    """Write the SHA-256 checksum file beside the installer."""
    digest = sha256_of(installer)
    written = installer.with_name(installer.name + ".sha256")
    written.write_text(f"{digest}  {installer.name}\n", encoding="utf-8")
    return written


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("installer", help="the built NSIS installer")
    parser.add_argument(
        "payload",
        nargs="?",
        help="the extracted installer payload folder",
    )
    parser.add_argument(
        "--write-checksum",
        action="store_true",
        help="write the SHA-256 checksum file beside the installer",
    )
    args = parser.parse_args(argv)

    installer = Path(args.installer)
    if args.write_checksum:
        if not installer.is_file():
            print(f"{installer}: installer does not exist")
            return 1
        written = write_checksum(installer)
        print(f"checksum written: {written}")
        return 0
    if args.payload is None:
        parser.error("payload folder is required without --write-checksum")
    findings = installer_findings(installer, Path(args.payload))
    for finding in findings:
        print(finding)
    if findings:
        print(f"check_installer: {len(findings)} finding(s)")
        return 1
    print(
        f"check_installer: ok, installer {installer.stat().st_size} bytes,"
        f" payload {len(PAYLOAD_FILES)} files"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
