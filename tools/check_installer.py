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
reads the requestedExecutionLevel values from the installer bytes.
Exactly one value must stand in the file. A decoy second value
fails the check. A per user installer carries the level asInvoker.
NSIS writes that spelling for RequestExecutionLevel user.

The check reads the import table of every exe and dll in the
payload. An imported DLL must stand in the payload or be a known
Windows system DLL. The installer ships no Visual C++ runtime
file. The four runtime names that ONNX Runtime imports count as
a system requirement for the two ONNX Runtime files only. Any
other payload file that imports one fails the check. Without the
Microsoft runtime on the machine, the app fails until the user
installs it. The check also fails when a payload file holds a
runtime name or the product text of a runtime file. It also
fails when an exe or dll holds a machine path of the build
machine. The release build remaps the build paths. This scan
stays as the guard when a build forgets the remap.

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
import os
import re
import struct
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

# The Visual C++ runtime file names. The installer ships no file
# of the Visual C++ runtime (owner decision of 2026-12-31, ticket
# 77). The check refuses a payload file with one of these names.
FORBIDDEN_VC_RUNTIME_FILES = (
    "concrt140.dll",
    "msvcp140.dll",
    "msvcp140_1.dll",
    "msvcp140_2.dll",
    "msvcp140_atomic_wait.dll",
    "msvcp140_codecvt_ids.dll",
    "vccorlib140.dll",
    "vcruntime140.dll",
    "vcruntime140_1.dll",
    "vcruntime140_threads.dll",
)

# The version text of the Visual C++ runtime files. The check
# refuses a payload file that holds one of these descriptions.
# The list covers the file descriptions of all ten runtime files:
# the C runtime family, the concurrency runtime, and the WinRT
# core library. No other text counts.
FORBIDDEN_VC_RUNTIME_TEXT = (
    "C Runtime Library",
    "Concurrency Runtime Library",
    "VC WinRT core library",
)

# The only payload files that may import the four runtime names.
# ONNX Runtime imports them and loads them from the system.
VC_RUNTIME_IMPORTERS = {
    "onnxruntime.dll",
    "onnxruntime_providers_shared.dll",
}

# The Visual C++ runtime names the ONNX Runtime libraries import.
# The installer ships none of them. The import scan treats these
# four as a known requirement of the system, so the app can load
# them from the system folders after the user installs the
# Microsoft runtime.
VC_RUNTIME_SYSTEM_DLLS = {
    "msvcp140.dll",
    "msvcp140_1.dll",
    "vcruntime140.dll",
    "vcruntime140_1.dll",
}

# Windows system DLLs the loader finds in the system folders. An
# import of one of these needs no payload file. The api-ms-win and
# ext-ms-win prefixes count as system DLLs too. The Visual C++
# runtime names stand in VC_RUNTIME_SYSTEM_DLLS instead.
SYSTEM_DLLS = {
    "advapi32.dll",
    "bcrypt.dll",
    "bcryptprimitives.dll",
    "dbghelp.dll",
    "dxgi.dll",
    "mmdevapi.dll",
    "msimg32.dll",
    "pdh.dll",
    "comctl32.dll",
    "comdlg32.dll",
    "crypt32.dll",
    "dwmapi.dll",
    "gdi32.dll",
    "imm32.dll",
    "iphlpapi.dll",
    "kernel32.dll",
    "msi.dll",
    "ntdll.dll",
    "ole32.dll",
    "oleaut32.dll",
    "powrprof.dll",
    "propsys.dll",
    "psapi.dll",
    "rpcrt4.dll",
    "secur32.dll",
    "setupapi.dll",
    "shell32.dll",
    "shlwapi.dll",
    "user32.dll",
    "userenv.dll",
    "uxtheme.dll",
    "version.dll",
    "winmm.dll",
    "ws2_32.dll",
    "wtsapi32.dll",
}

# Every file the Windows installer may install, relative to the
# install folder. The bundler adds the exe and the uninstaller.
# The rest come from the bundle resources. The app reads the
# model and the runtime library beside the executable. It reads
# the notices from the resource folder beside the executable.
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


def execution_levels(data: bytes) -> list[str]:
    """Every requestedExecutionLevel level in a PE manifest.

    The manifest text stands in the bytes as plain text or as
    UTF-16LE text. The search reads both forms and counts every
    value. A decoy second value counts too.
    """
    pattern = re.compile(r'requestedExecutionLevel[^>]*level\s*=\s*"([^"]+)"')
    levels: list[str] = []
    for encoding in ("utf-8", "utf-16le"):
        text = data.decode(encoding, errors="ignore")
        levels.extend(match.group(1).lower() for match in pattern.finditer(text))
    return levels


def execution_level(data: bytes) -> str | None:
    """The one requestedExecutionLevel level, or None when the
    count differs from one."""
    levels = execution_levels(data)
    if len(levels) == 1:
        return levels[0]
    return None


def parse_imports(data: bytes) -> list[str]:
    """The DLL names of the import and delay-import tables.

    Returns an empty list for bytes that are no PE file. The
    parser reads the section table and maps RVA values to file
    offsets. It follows the import descriptors and the delay-load
    descriptors.
    """
    if len(data) < 0x40 or data[0:2] != b"MZ":
        return []
    pe_offset = struct.unpack_from("<I", data, 0x3C)[0]
    if pe_offset + 24 > len(data) or data[pe_offset : pe_offset + 4] != b"PE\x00\x00":
        return []
    coff = pe_offset + 4
    section_count = struct.unpack_from("<H", data, coff + 2)[0]
    optional_size = struct.unpack_from("<H", data, coff + 16)[0]
    optional = coff + 20
    if optional + 2 > len(data):
        return []
    magic = struct.unpack_from("<H", data, optional)[0]
    if magic == 0x10B:
        directories_at = optional + 96
    elif magic == 0x20B:
        directories_at = optional + 112
    else:
        return []
    sections: list[tuple[int, int, int]] = []
    section_at = optional + optional_size
    for index in range(section_count):
        at = section_at + index * 40
        if at + 40 > len(data):
            break
        virtual_size, virtual_address, raw_size, raw_at = struct.unpack_from(
            "<IIII", data, at + 8
        )
        sections.append((virtual_address, max(virtual_size, raw_size), raw_at))

    def offset_of(rva: int) -> int | None:
        for virtual_address, span, raw_at in sections:
            if virtual_address <= rva < virtual_address + span:
                return raw_at + (rva - virtual_address)
        if rva < len(data):
            return rva
        return None

    def name_at(rva: int) -> str | None:
        at = offset_of(rva)
        if at is None or at >= len(data):
            return None
        end = data.find(b"\x00", at)
        if end < 0:
            return None
        return data[at:end].decode("ascii", errors="ignore")

    def directory(index: int) -> int:
        at = directories_at + index * 8
        if at + 8 > len(data):
            return 0
        return struct.unpack_from("<I", data, at)[0]

    names: list[str] = []
    import_at = offset_of(directory(1)) if directory(1) else None
    if import_at is not None:
        for step in range(512):
            at = import_at + step * 20
            if at + 20 > len(data):
                break
            name_rva = struct.unpack_from("<I", data, at + 12)[0]
            thunk, stamp, forwarder = struct.unpack_from("<III", data, at)
            if name_rva == 0 and thunk == 0 and stamp == 0 and forwarder == 0:
                break
            name = name_at(name_rva)
            if name:
                names.append(name)
    delay_at = offset_of(directory(13)) if directory(13) else None
    if delay_at is not None:
        for step in range(512):
            at = delay_at + step * 32
            if at + 32 > len(data):
                break
            name_rva = struct.unpack_from("<I", data, at + 4)[0]
            if name_rva == 0:
                break
            name = name_at(name_rva)
            if name:
                names.append(name)
    return names


def machine_path_needles() -> list[bytes]:
    """The machine folder spellings a build can leave in a binary.

    Rust panic locations hold the cargo registry path under the
    home folder. The release build remaps the same prefixes
    (`remap_prefixes` in release_windows.py): the cargo home, the
    rustup home, the repository folder, and the user folder. This
    scan fails the check when a remap is missing.
    """
    home = Path.home()
    prefixes = [
        str(Path(os.environ.get("CARGO_HOME") or str(home / ".cargo"))),
        str(Path(os.environ.get("RUSTUP_HOME") or str(home / ".rustup"))),
        str(Path(__file__).resolve().parents[1]),
        str(home),
    ]
    variants: set[str] = set()
    for prefix in prefixes:
        variants.add(prefix)
        variants.add(prefix.replace("\\", "/"))
    needles: list[bytes] = []
    for variant in variants:
        needles.append(variant.encode("utf-8"))
        needles.append(variant.encode("utf-16le"))
    return needles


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
    for relative in sorted(actual):
        if relative.rsplit("/", 1)[-1].lower() in FORBIDDEN_VC_RUNTIME_FILES:
            findings.append(
                f"{relative}: ships a Visual C++ runtime file"
            )
    for relative, pin in sorted(pinned_files().items()):
        target = payload / relative
        if target.is_file():
            digest = sha256_of(target)
            if digest != pin:
                findings.append(
                    f"{relative}: hash {digest} differs from the pin {pin}"
                )
    payload_names = {
        entry.rsplit("/", 1)[-1].lower() for entry in actual
    }
    needles = machine_path_needles()
    vc_texts = [
        text.encode(encoding)
        for text in FORBIDDEN_VC_RUNTIME_TEXT
        for encoding in ("utf-8", "utf-16le")
    ]
    for relative in sorted(actual):
        target = payload / relative
        try:
            data = target.read_bytes()
        except OSError:
            findings.append(f"{relative}: cannot read this file")
            continue
        if any(needle in data for needle in vc_texts):
            findings.append(
                f"{relative}: holds the product text of a Visual C++ runtime file"
            )
        if not relative.lower().endswith((".exe", ".dll")):
            continue
        if any(needle in data for needle in needles):
            findings.append(
                f"{relative}: holds the user folder path of the build machine"
            )
        seen: set[str] = set()
        for imported in parse_imports(data):
            lowered = imported.lower()
            if lowered in seen:
                continue
            seen.add(lowered)
            if lowered in payload_names:
                continue
            if lowered in SYSTEM_DLLS:
                continue
            if lowered in VC_RUNTIME_SYSTEM_DLLS:
                basename = relative.rsplit("/", 1)[-1].lower()
                if basename in VC_RUNTIME_IMPORTERS:
                    continue
                findings.append(
                    f"{relative}: imports the Visual C++ runtime DLL {imported}"
                )
                continue
            if lowered.startswith(("api-ms-win-", "ext-ms-win-")):
                continue
            findings.append(
                f"{relative}: import {imported} has no file in the payload"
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
    levels = execution_levels(data)
    # NSIS writes the level "asInvoker" for RequestExecutionLevel
    # user. Both spellings mean the installer runs as the current
    # user with no administrator rights. Exactly one value may
    # stand in the file. A second value, even a decoy after the
    # real manifest, fails the check.
    if len(levels) != 1:
        findings.append(
            f"{installer}: exactly one requestedExecutionLevel is required,"
            f" found {len(levels)}"
        )
    elif levels[0] not in ("user", "asinvoker"):
        findings.append(
            f"{installer}: requestedExecutionLevel is {levels[0]!r}, not user"
        )
    findings.extend(payload_findings(payload))
    return findings


def write_checksum(installer: Path) -> Path:
    """Write the SHA-256 checksum file beside the installer."""
    digest = sha256_of(installer)
    written = installer.with_name(installer.name + ".sha256")
    written.write_text(f"{digest}  {installer.name}\n", encoding="utf-8", newline="\n")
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
