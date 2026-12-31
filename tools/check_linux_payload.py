#!/usr/bin/env python3
"""Fail when a built Linux package payload breaks the release rules.

This check belongs to the release path (ticket 28). It does not run
in `pnpm verify`, because the gate builds no Linux package. Run it
after `pnpm tauri build` and after an archive tool extracts the
AppImage and the .deb.

    python tools/check_linux_payload.py --deb-payload <folder> \
        --control <control-file> --source-root <repo-root>
    python tools/check_linux_payload.py --appimage-payload <folder> \
        --source-root <repo-root>
    python tools/check_linux_payload.py --write-checksum <package>

The check finds the resource folder as the folder that holds
`apollo.onnx`. It fails when a file of the Linux resource list is
missing from that folder. It fails when the hash of a resource file
differs from the source file in the source tree, or when the model
hash differs from the pin in `tools/check_installer.py`. It fails
when a file in the payload is an NVIDIA file, by the rules of
`tools/check_no_nvidia.py`. The company rule holds for every file.
One bundled system library path may hold the bare company name. It
must never hold a version block, a UTF-16 company value, or an
NVIDIA export. It fails when an icon file differs from its source
file. It fails when a build tool stands in the payload. It fails
when a file names a path of the build machine. It
fails when an ELF file needs a glibc symbol version newer than 2.35.
The version names come from the version needs section of the ELF
file. It fails when the .deb dependency list does not name a package
for a shared library that the app binary or a runtime library
needs. The .deb must name an ALSA package in all cases.

Use `--write-checksum` to write the SHA-256 checksum file beside a
package. The file name adds .sha256 to the package name. The file
holds the hash, two spaces, and the package name.

The resource list matches `src-tauri/tauri.linux.conf.json`. The
bundle configuration tests hold the two lists to the same values.
Standard library only.
"""

from __future__ import annotations

import argparse
import importlib.util
import os
import re
import struct
import sys
from pathlib import Path


def load_sibling(name: str):
    """Load one tool module from the folder of this file."""
    script = Path(__file__).resolve().parent / f"{name}.py"
    spec = importlib.util.spec_from_file_location(name, script)
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    spec.loader.exec_module(module)
    return module


_installer = load_sibling("check_installer")
_no_nvidia = load_sibling("check_no_nvidia")

# The model pin and the checksum writer come from the installer
# check. One pin must hold for both package forms.
MODEL_SHA256 = _installer.MODEL_SHA256
sha256_of = _installer.sha256_of
write_checksum = _installer.write_checksum

# The newest glibc of the baseline. SRS section 2 names glibc 2.35.
MAX_GLIBC = (2, 35)

# Every resource file of the Linux packages, relative to the
# resource folder. The list matches the resource targets of
# `src-tauri/tauri.linux.conf.json`.
RESOURCE_FILES = (
    "apollo.onnx",
    "libonnxruntime.so",
    "libonnxruntime_providers_shared.so",
    "onnxruntime/LICENSE",
    "onnxruntime/ThirdPartyNotices.txt",
    "LICENSE",
    "LICENSE-EXCEPTIONS",
    "THIRD_PARTY_NOTICES.md",
    "models/NOTICE.md",
)

# The source file of each resource target, relative to the source
# root. The build reads these files. The check compares the payload
# copies with them.
ONNX_DIR = ".cache/onnxruntime/v1.31.1/onnxruntime-linux-x64-1.31.1"
SOURCE_FILES = {
    "apollo.onnx": "models/apollo.onnx",
    "libonnxruntime.so": f"{ONNX_DIR}/lib/libonnxruntime.so",
    "libonnxruntime_providers_shared.so": (
        f"{ONNX_DIR}/lib/libonnxruntime_providers_shared.so"
    ),
    "onnxruntime/LICENSE": f"{ONNX_DIR}/LICENSE",
    "onnxruntime/ThirdPartyNotices.txt": f"{ONNX_DIR}/ThirdPartyNotices.txt",
    "LICENSE": "LICENSE",
    "LICENSE-EXCEPTIONS": "LICENSE-EXCEPTIONS",
    "THIRD_PARTY_NOTICES.md": "THIRD_PARTY_NOTICES.md",
    "models/NOTICE.md": "models/NOTICE.md",
}

# Build tools and build products. A package for a user holds none.
BUILD_TOOL_NAMES = frozenset(
    {
        "as",
        "cargo",
        "cc",
        "cc1",
        "cc1plus",
        "cmake",
        "g++",
        "gcc",
        "ld",
        "make",
        "node",
        "patchelf",
        "perl",
        "python",
        "python3",
        "rustc",
        "rustdoc",
    }
)
BUILD_TOOL_PREFIXES = ("gcc-", "g++-", "python3.", "libclang")
BUILD_TOOL_SUFFIXES = (".o", ".pdb", ".rlib")

# Paths of a build machine. A payload file must not name one.
FORBIDDEN_PATHS = (
    "/home/runner/work/",
    "/github/workspace/",
    "/Users/",
    "C:\\Users\\",
)

# Bundled system files that may hold the bare company name. The
# list holds payload relative paths only. It holds no hash. An
# Ubuntu update changes the file bytes. A listed file may hold
# the bare ASCII company name. It must never hold a version
# block, a UTF-16 company value, or an NVIDIA export. Every
# other file fails on any company hit.
COMPANY_ALLOWLIST_PATHS = frozenset(
    {
        "usr/lib/libwebkit2gtk-4.1.so.0",
    }
)

# The icon file of each payload path, with its source file in the
# source tree. The .deb installs the first three. The AppImage
# carries the root icon. A payload icon must match its source.
ICON_FILES = {
    "usr/share/icons/hicolor/32x32/apps/melomae.png": "src-tauri/icons/32x32.png",
    "usr/share/icons/hicolor/128x128/apps/melomae.png": (
        "src-tauri/icons/128x128.png"
    ),
    "usr/share/icons/hicolor/256x256@2/apps/melomae.png": (
        "src-tauri/icons/128x128@2x.png"
    ),
    "Melomae.png": "src-tauri/icons/128x128@2x.png",
}
DEB_ICON_PATHS = (
    "usr/share/icons/hicolor/32x32/apps/melomae.png",
    "usr/share/icons/hicolor/128x128/apps/melomae.png",
    "usr/share/icons/hicolor/256x256@2/apps/melomae.png",
)

# The AppImage bundler rewrites one resource library. It adds a
# RUNPATH of $ORIGIN to libonnxruntime_providers_shared.so with
# patchelf. The file grows and its hash changes. The needed
# libraries stay the same. The .deb copy keeps the source bytes.
# This pin holds the AppImage form of that one file. A bundler
# change breaks the pin on purpose, so a release run sees it.
APPIMAGE_PINNED_HASHES = {
    "libonnxruntime_providers_shared.so": (
        "4e9d0b9ec67af2c6bbe629ae3aef35d20581ca99225d342f6afa21e07113df5a"
    ),
}

# The .deb package or one of the packages that provides each shared
# library. The first entry is the Ubuntu 22.04 name. A later entry
# is a name from a newer Ubuntu line.
SONAME_PACKAGES = {
    "libc.so.6": ("libc6",),
    "libm.so.6": ("libc6",),
    "libdl.so.2": ("libc6",),
    "libpthread.so.0": ("libc6",),
    "librt.so.1": ("libc6",),
    "libgcc_s.so.1": ("libgcc-s1",),
    "libstdc++.so.6": ("libstdc++6",),
    "libwebkit2gtk-4.1.so.0": ("libwebkit2gtk-4.1-0",),
    "libjavascriptcoregtk-4.1.so.0": ("libjavascriptcoregtk-4.1-0",),
    "libgtk-3.so.0": ("libgtk-3-0",),
    "libgdk-3.so.0": ("libgtk-3-0",),
    "libsoup-3.0.so.0": ("libsoup-3.0-0", "libsoup-3.0-0t64"),
    "libayatana-appindicator3.so.1": ("libayatana-appindicator3-1",),
    "libappindicator3.so.1": ("libappindicator3-1",),
    "librsvg-2.so.2": ("librsvg2-2", "librsvg2-2t64"),
    "libasound.so.2": ("libasound2", "libasound2t64"),
    "libglib-2.0.so.0": ("libglib2.0-0", "libglib2.0-0t64"),
    "libgobject-2.0.so.0": ("libglib2.0-0", "libglib2.0-0t64"),
    "libgio-2.0.so.0": ("libglib2.0-0", "libglib2.0-0t64"),
    "libssl.so.3": ("libssl3", "libssl3t64"),
    "libcrypto.so.3": ("libssl3", "libssl3t64"),
    "libpango-1.0.so.0": ("libpango-1.0-0", "libpango-1.0-0t64"),
    "libcairo.so.2": ("libcairo2", "libcairo2t64"),
    "libgdk_pixbuf-2.0.so.0": ("libgdk-pixbuf-2.0-0", "libgdk-pixbuf-2.0-0t64"),
    "libatk-1.0.so.0": ("libatk1.0-0", "libatk1.0-0t64"),
    "libxdo.so.3": ("libxdo3",),
    "libdbus-1.so.3": ("libdbus-1-3",),
    "libgstreamer-1.0.so.0": ("libgstreamer1.0-0",),
    "libgstbase-1.0.so.0": ("libgstreamer1.0-0",),
    "ld-linux-x86-64.so.2": ("libc6",),
}

ALSA_PACKAGES = SONAME_PACKAGES["libasound.so.2"]

# The dependency list of the .deb. The list matches the deb
# depends of `src-tauri/tauri.linux.conf.json`. The bundler writes
# only the WebKitGTK and GTK packages without this list. The app
# needs the ALSA library and the other libraries of its binary
# directly, so the .deb must name them all. Libraries that newer
# Ubuntu lines renamed with a t64 suffix carry both names as
# alternatives. Apt picks the name that exists on the system.
DEB_DEPENDS = (
    "libc6",
    "libgcc-s1",
    "libstdc++6",
    "libdbus-1-3",
    "libglib2.0-0 | libglib2.0-0t64",
    "libcairo2 | libcairo2t64",
    "libgdk-pixbuf-2.0-0 | libgdk-pixbuf-2.0-0t64",
    "libsoup-3.0-0 | libsoup-3.0-0t64",
    "libjavascriptcoregtk-4.1-0",
    "libgstreamer1.0-0",
    "libasound2 | libasound2t64",
)


def _string_at(data: bytes, offset: int) -> str:
    """The null ended string at one offset of an ELF string table."""
    end = data.find(b"\x00", offset)
    if end < 0:
        raise ValueError("unterminated ELF string")
    return data[offset:end].decode("utf-8", errors="strict")


def _elf_sections(data: bytes) -> list[dict]:
    """The section headers of one little endian ELF64 file.

    The function raises a ValueError for a file that is not a
    little endian ELF64 file. A file without sections gives an
    empty list.
    """
    if len(data) < 64 or data[:4] != b"\x7fELF":
        raise ValueError("not an ELF file")
    if data[4] != 2 or data[5] != 1:
        raise ValueError("not a little endian ELF64 file")
    shoff = struct.unpack_from("<Q", data, 0x28)[0]
    shentsize = struct.unpack_from("<H", data, 0x3A)[0]
    shnum = struct.unpack_from("<H", data, 0x3C)[0]
    if shoff == 0 or shnum == 0 or shentsize < 64:
        return []
    sections = []
    for index in range(shnum):
        start = shoff + index * shentsize
        fields = struct.unpack_from("<IIQQQQIIQQ", data, start)
        sections.append(
            {
                "type": fields[1],
                "offset": fields[4],
                "size": fields[5],
                "link": fields[6],
                "entsize": fields[9],
            }
        )
    return sections


def elf_info(data: bytes) -> tuple[list[str], set[tuple[int, int]]]:
    """The needed libraries and glibc versions of one ELF64 file.

    The needed libraries come from the dynamic section. The glibc
    versions come from the version needs section. The function
    raises a ValueError for a file that is not a little endian
    ELF64 file.
    """
    sections = _elf_sections(data)
    if not sections:
        return [], set()

    def linked_strings(section) -> bytes:
        linked = sections[section["link"]]
        start = linked["offset"]
        return data[start : start + linked["size"]]

    needed: list[str] = []
    glibc: set[tuple[int, int]] = set()
    for section in sections:
        if section["type"] == 6:
            strings = linked_strings(section)
            size = section["entsize"] or 16
            for pos in range(
                section["offset"], section["offset"] + section["size"], size
            ):
                tag, value = struct.unpack_from("<qQ", data, pos)
                if tag == 0:
                    break
                if tag == 1:
                    needed.append(_string_at(strings, value))
        elif section["type"] == 0x6FFFFFFE:
            strings = linked_strings(section)
            pos = section["offset"]
            end = pos + section["size"]
            while pos + 16 <= end:
                _ver, _cnt, _file, aux, following = struct.unpack_from(
                    "<HHIII", data, pos
                )
                aux_pos = pos + aux
                while aux_pos + 16 <= end:
                    _hash, _flags, _other, name_off, aux_next = (
                        struct.unpack_from("<IHHII", data, aux_pos)
                    )
                    name = _string_at(strings, name_off)
                    match = re.fullmatch(r"GLIBC_(\d+)\.(\d+)(?:\.\d+)?", name)
                    if match:
                        glibc.add((int(match.group(1)), int(match.group(2))))
                    if aux_next == 0:
                        break
                    aux_pos += aux_next
                if following == 0:
                    break
                pos += following
    return needed, glibc


def elf_exports(data: bytes) -> list[str]:
    """The exported symbol names of one ELF64 file.

    The names come from the dynamic symbol table. The function
    raises a ValueError for a file that is not a little endian
    ELF64 file.
    """
    sections = _elf_sections(data)
    names: list[str] = []
    for section in sections:
        if section["type"] != 11:
            continue
        linked = sections[section["link"]]
        strings = data[linked["offset"] : linked["offset"] + linked["size"]]
        size = section["entsize"] or 24
        for pos in range(
            section["offset"], section["offset"] + section["size"], size
        ):
            name_off = struct.unpack_from("<I", data, pos)[0]
            if name_off:
                names.append(_string_at(strings, name_off))
    return names


def elf_soname(data: bytes) -> str | None:
    """The SONAME of one ELF64 file, or None when it has none.

    The function raises a ValueError for a file that is not a
    little endian ELF64 file.
    """
    sections = _elf_sections(data)
    for section in sections:
        if section["type"] != 6:
            continue
        linked = sections[section["link"]]
        strings = data[linked["offset"] : linked["offset"] + linked["size"]]
        size = section["entsize"] or 16
        for pos in range(
            section["offset"], section["offset"] + section["size"], size
        ):
            tag, value = struct.unpack_from("<qQ", data, pos)
            if tag == 0:
                break
            if tag == 14:
                return _string_at(strings, value)
    return None


def deb_depends(control_text: str) -> list[str]:
    """The package names of the Depends field of a control file.

    The text may be a full control file. It may also be the bare
    field value, as one field print gives it.
    """
    lines: list[str] = []
    collecting = False
    saw_field = False
    for raw in control_text.splitlines():
        if raw.startswith("Depends:"):
            saw_field = True
            lines.append(raw[len("Depends:") :])
            collecting = True
        elif collecting and raw[:1] in (" ", "\t"):
            lines.append(raw)
        elif collecting:
            break
    if not saw_field:
        lines = control_text.splitlines()
    names: list[str] = []
    for entry in " ".join(lines).split(","):
        entry = entry.strip()
        if not entry:
            continue
        # One entry can name alternatives. Newer Ubuntu lines
        # renamed some libraries with a t64 suffix. The entry
        # then reads libasound2 | libasound2t64. Both names count.
        for alternative in entry.split("|"):
            name = re.split(r"[\s(:]", alternative.strip(), maxsplit=1)[0].strip()
            if name:
                names.append(name)
    return names


def is_build_tool(path: Path) -> bool:
    """True when a file name is a build tool or a build product."""
    lower = path.name.lower()
    if lower in BUILD_TOOL_NAMES:
        return True
    if any(lower.startswith(prefix) for prefix in BUILD_TOOL_PREFIXES):
        return True
    return any(lower.endswith(suffix) for suffix in BUILD_TOOL_SUFFIXES)


VERSION_BLOCK_PATTERN = re.compile(rb"NVIDIA[^0-9]{0,24}\d+\.\d+", re.IGNORECASE)


def _allowlist_findings(relative: str, data: bytes) -> list[str]:
    """The findings for one allowlisted system file.

    The bare ASCII company name passes. A UTF-16 company value
    is a version block and fails. A version number near the
    company name fails. An exported symbol with an NVIDIA
    library fragment in its name fails.
    """
    findings: list[str] = []
    is_elf = (
        len(data) >= 64
        and data[:4] == b"\x7fELF"
        and data[4] == 2
        and data[5] == 1
    )
    if not is_elf:
        findings.append(f"{relative}: allowlisted path holds no ELF library")
    else:
        try:
            soname = elf_soname(data)
        except (ValueError, struct.error):
            soname = None
        if soname != "libwebkit2gtk-4.1.so.0":
            findings.append(
                f"{relative}: allowlisted path is not the WebKitGTK"
                f" library (SONAME {soname!r})"
            )
        try:
            exports = elf_exports(data)
        except (ValueError, struct.error):
            exports = []
        for name in exports:
            lower = name.lower()
            if (
                any(fragment in lower for fragment in _no_nvidia.NAME_FRAGMENTS)
                or _no_nvidia.NAME_PATTERN.search(lower)
                or re.fullmatch(r"cu[A-Z][A-Za-z0-9_]*", name)
            ):
                findings.append(
                    f"{relative}: NVIDIA export {name} in an"
                    " allowlisted system file"
                )
                break
    if _no_nvidia.COMPANY_UTF16 in data or _no_nvidia.COMPANY_KEY_UTF16 in data:
        findings.append(
            f"{relative}: NVIDIA company name in a version block"
        )
    if VERSION_BLOCK_PATTERN.search(data):
        findings.append(
            f"{relative}: NVIDIA version block in an allowlisted system file"
        )
    return findings


def _link_findings(
    path: Path, relative: str, payload_resolved: Path
) -> list[str]:
    """The findings for one symbolic link entry in the payload.

    A link belongs to the payload when its target stands
    inside the payload. The target file then gets scanned at
    its own path. A missing target, an absolute target, a
    target outside the payload, and every link at the
    excused system library path fail. The excused path must
    hold a regular file.
    """
    findings: list[str] = []
    if relative in COMPANY_ALLOWLIST_PATHS:
        findings.append(f"{relative}: symbolic link at the excused path")
    try:
        target = os.readlink(path)
    except OSError:
        findings.append(f"{relative}: cannot read this symbolic link target")
        return findings
    if Path(target).is_absolute():
        findings.append(f"{relative}: symbolic link with an absolute target")
        return findings
    if _link_target_loops(path, target):
        findings.append(f"{relative}: symbolic link loop")
        return findings
    try:
        resolved = (path.parent / target).resolve()
        exists = resolved.exists()
    except (RuntimeError, OSError):
        findings.append(f"{relative}: symbolic link loop")
        return findings
    if not exists:
        findings.append(f"{relative}: symbolic link to a missing target")
    elif not resolved.is_relative_to(payload_resolved):
        findings.append(f"{relative}: symbolic link outside the payload")
    return findings


def _link_target_loops(path: Path, target: str) -> bool:
    """True when the link chain from path returns to a seen link.

    The walk follows relative targets link by link. A repeat
    of a normalized absolute path means a loop. Some
    platforms raise on resolve instead. The caller catches
    that case too.
    """
    seen = {os.path.normpath(os.path.abspath(path))}
    parent = path.parent
    current = target
    for _ in range(40):
        candidate = Path(os.path.normpath(os.path.abspath(parent / current)))
        key = os.path.normpath(os.path.abspath(candidate))
        if key in seen:
            return True
        seen.add(key)
        if not candidate.is_symlink():
            return False
        try:
            current = os.readlink(candidate)
        except OSError:
            return False
        if Path(current).is_absolute():
            return False
        parent = candidate.parent
    return True


def _entry_name_findings(path: Path, relative: str) -> list[str]:
    """The name rule findings for one payload entry.

    The rules read the entry name only. They hold for a
    regular file and for a symbolic link alike. One piece
    of code serves both kinds of entry.
    """
    findings: list[str] = []
    if is_build_tool(path):
        findings.append(f"{relative}: build tool in the payload")
    if _no_nvidia.name_hit(path):
        findings.append(f"{relative}: NVIDIA file name")
    return findings


def payload_findings(
    payload: Path,
    *,
    source_root: Path | None = None,
    control: Path | None = None,
    check_source_hashes: bool = True,
    extra_forbidden: tuple[str, ...] = (),
    pinned_hashes: dict[str, str] | None = None,
) -> list[str]:
    """Every finding for one extracted package payload folder."""
    if not payload.is_dir():
        return [f"{payload}: payload folder does not exist"]
    findings: list[str] = []
    payload_resolved = payload.resolve()
    files: list[Path] = []
    entries: list[Path] = []
    for root, dirnames, filenames in os.walk(payload):
        for entry_name in dirnames + filenames:
            entries.append(Path(root) / entry_name)
    for path in sorted(entries):
        relative = path.relative_to(payload).as_posix()
        if path.is_symlink():
            findings.extend(_entry_name_findings(path, relative))
            findings.extend(_link_findings(path, relative, payload_resolved))
            continue
        if path.is_file():
            findings.extend(_entry_name_findings(path, relative))
            files.append(path)

    models = [path for path in files if path.name == "apollo.onnx"]
    resource_dir: Path | None = None
    if not models:
        findings.append("apollo.onnx: missing from the payload")
    else:
        resource_dir = models[0].parent
        for relative in RESOURCE_FILES:
            target = resource_dir / relative
            if not target.is_file():
                findings.append(f"{relative}: missing from the payload")
                continue
            digest = sha256_of(target)
            if relative == "apollo.onnx" and digest != MODEL_SHA256:
                findings.append(
                    f"{relative}: hash {digest} differs from the pin {MODEL_SHA256}"
                )
            pinned = (pinned_hashes or {}).get(relative)
            if pinned is not None:
                if digest != pinned:
                    findings.append(
                        f"{relative}: hash {digest} differs from the"
                        f" pinned hash {pinned}"
                    )
            elif check_source_hashes and source_root is not None:
                source_file = source_root / SOURCE_FILES[relative]
                if not source_file.is_file():
                    findings.append(f"{source_file}: source file does not exist")
                elif digest != sha256_of(source_file):
                    findings.append(
                        f"{relative}: hash {digest} differs from the"
                        f" source file {source_file}"
                    )

    forbidden = tuple(item.encode() for item in FORBIDDEN_PATHS + extra_forbidden)
    needed_by_file: dict[Path, list[str]] = {}
    for path in files:
        relative = path.relative_to(payload).as_posix()
        # The company name rule holds for every file. One
        # bundled system library may hold the bare name. The
        # path list above names it. A listed file still fails on
        # a version block or an NVIDIA export. The checks after
        # the read hold those two rules.
        allowlisted = relative in COMPANY_ALLOWLIST_PATHS
        for finding in _no_nvidia.payload_file_findings(path, relative):
            # The enumeration loop already reported the name
            # rules for this entry. One shared piece serves
            # files and links.
            if finding == f"{relative}: NVIDIA file name":
                continue
            # The list excuses one exact finding only. A member
            # finding from a nested archive keeps its own label
            # and never matches this line.
            if allowlisted and finding == f"{relative}: NVIDIA company name":
                continue
            findings.append(finding)
        try:
            data = path.read_bytes()
        except OSError:
            findings.append(f"{relative}: cannot read this file")
            continue
        if allowlisted:
            findings.extend(_allowlist_findings(relative, data))
        for marker in forbidden:
            if marker in data:
                findings.append(
                    f"{relative}: build machine path {marker.decode(errors='replace')}"
                    " in the file"
                )
                break
        if data[:4] == b"\x7fELF":
            try:
                needed, glibc = elf_info(data)
            except (ValueError, struct.error) as error:
                findings.append(f"{relative}: cannot read the ELF file ({error})")
                continue
            needed_by_file[path] = needed
            newer = sorted(v for v in glibc if v > MAX_GLIBC)
            if newer:
                listing = ", ".join(f"{a}.{b}" for a, b in newer)
                findings.append(
                    f"{relative}: glibc version {listing} is newer than"
                    f" {MAX_GLIBC[0]}.{MAX_GLIBC[1]}"
                )

    if check_source_hashes and source_root is not None:
        findings.extend(_icon_findings(payload, source_root))

    if control is not None:
        findings.extend(_deb_findings(payload, control, needed_by_file))
    return findings


def _icon_findings(payload: Path, source_root: Path) -> list[str]:
    """The findings for the icon files of one payload.

    A payload with any .deb icon must carry all three .deb
    icons. Each icon that stands in the payload must match the
    hash of its source file. The AppImage root icon follows
    the same rule.
    """
    findings: list[str] = []
    present = {
        relative: payload / relative
        for relative in ICON_FILES
        if (payload / relative).is_file()
    }
    if any(relative in present for relative in DEB_ICON_PATHS):
        for relative in DEB_ICON_PATHS:
            if relative not in present:
                findings.append(f"{relative}: icon missing from the payload")
    for relative, target in sorted(present.items()):
        source_file = source_root / ICON_FILES[relative]
        if not source_file.is_file():
            findings.append(f"{source_file}: icon source file does not exist")
        elif sha256_of(target) != sha256_of(source_file):
            findings.append(
                f"{relative}: icon hash differs from the source file"
                f" {source_file}"
            )
    return findings


def _deb_findings(payload, control, needed_by_file) -> list[str]:
    """The findings for the dependency list of one .deb payload."""
    if not control.is_file():
        return [f"{control}: control file does not exist"]
    depends = deb_depends(control.read_text(encoding="utf-8"))
    named = set(depends)
    findings: list[str] = []
    seen: set[str] = set()
    reported: set[str] = set()
    for name in depends:
        if name in seen and name not in reported:
            findings.append(f"{name}: duplicate name in Depends")
            reported.add(name)
        seen.add(name)
    if not any(name in named for name in ALSA_PACKAGES):
        findings.append(
            "Depends: no ALSA package ("
            + " or ".join(ALSA_PACKAGES)
            + ") in the dependency list"
        )
    checked: set[str] = set()
    for path, needed in sorted(needed_by_file.items()):
        if path.name == "melomae" or path.suffix == ".so":
            for soname in needed:
                if soname in checked:
                    continue
                checked.add(soname)
                packages = SONAME_PACKAGES.get(soname)
                if packages is None:
                    findings.append(
                        f"{soname}: no package mapping for this needed library"
                    )
                elif not any(name in named for name in packages):
                    findings.append(
                        f"{soname}: needed by {path.name}, but no package for it"
                        f" ({', '.join(packages)}) is in Depends"
                    )
    return findings


def package_findings(
    *,
    appimage_payload: Path | None = None,
    deb_payload: Path | None = None,
    control: Path | None = None,
    source_root: Path | None = None,
    extra_forbidden: tuple[str, ...] = (),
) -> list[str]:
    """Every finding for the package payloads that were given."""
    findings: list[str] = []
    if appimage_payload is not None:
        for finding in payload_findings(
            appimage_payload,
            source_root=source_root,
            extra_forbidden=extra_forbidden,
            pinned_hashes=APPIMAGE_PINNED_HASHES,
        ):
            findings.append(f"appimage: {finding}")
    if deb_payload is not None:
        for finding in payload_findings(
            deb_payload,
            source_root=source_root,
            control=control,
            extra_forbidden=extra_forbidden,
        ):
            findings.append(f"deb: {finding}")
    return findings


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--appimage-payload", help="the extracted AppImage folder")
    parser.add_argument("--deb-payload", help="the extracted .deb folder")
    parser.add_argument("--control", help="the DEBIAN/control file of the .deb")
    parser.add_argument(
        "--source-root",
        help="the source tree for the resource hash comparison",
    )
    parser.add_argument(
        "--forbid-path",
        action="append",
        default=[],
        help="one more build machine path prefix. Repeat for each path.",
    )
    parser.add_argument(
        "--write-checksum",
        metavar="PACKAGE",
        help="write the SHA-256 checksum file beside this package",
    )
    args = parser.parse_args(argv)

    if args.write_checksum:
        package = Path(args.write_checksum)
        if not package.is_file():
            print(f"{package}: package does not exist")
            return 1
        written = write_checksum(package)
        print(f"checksum written: {written}")
        return 0

    if args.appimage_payload is None and args.deb_payload is None:
        parser.error("one payload folder is required")

    source_root = Path(args.source_root) if args.source_root else None
    control = Path(args.control) if args.control else None
    findings = package_findings(
        appimage_payload=(
            Path(args.appimage_payload) if args.appimage_payload else None
        ),
        deb_payload=Path(args.deb_payload) if args.deb_payload else None,
        control=control,
        source_root=source_root,
        extra_forbidden=tuple(args.forbid_path),
    )
    for finding in findings:
        print(finding)
    if findings:
        print(f"check_linux_payload: {len(findings)} finding(s)")
        return 1
    print("check_linux_payload: ok")
    return 0


if __name__ == "__main__":
    sys.exit(main())
