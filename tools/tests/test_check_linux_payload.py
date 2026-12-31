"""Tests for the Linux payload check (ticket 28).

The check reads an extracted AppImage payload and an extracted .deb
payload. It fails when a resource file of the Linux bundle list is
missing. It fails when a resource hash differs from the source file
or from the model pin. It fails when a build tool stands in the
payload. It fails when a file names a path of the build machine. It
fails when an ELF file needs a glibc symbol version newer than 2.35.
It fails when the .deb dependency list does not name a package for a
shared library that the binary or a runtime library needs.

These tests plant fake payloads in a temporary folder. The fake ELF
files hold a dynamic section and a version needs section, so the
parser reads real symbol version names from them.
"""

from __future__ import annotations

import hashlib
import importlib.util
import json
import struct
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
SCRIPT = Path(__file__).resolve().parents[1] / "check_linux_payload.py"


def load_checker():
    spec = importlib.util.spec_from_file_location("check_linux_payload", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    spec.loader.exec_module(module)
    return module


def make_elf(
    needed: list[str],
    glibc: list[tuple[int, int]],
    exports: list[str] | None = None,
    soname: str | None = None,
) -> bytes:
    """One minimal ELF64 file with needed libraries and version needs."""
    strings: dict[str, int] = {}

    def intern(text: str) -> int:
        if text not in strings:
            strings[text] = sum(len(item) + 1 for item in strings) + 1
        return strings[text]

    for name in needed:
        intern(name)
    intern("libc.so.6")
    version_names = [f"GLIBC_{major}.{minor}" for major, minor in glibc]
    for name in version_names:
        intern(name)
    export_names = list(exports or [])
    for name in export_names:
        intern(name)
    if soname:
        intern(soname)
    dynstr = b"\x00" + b"".join(
        name.encode() + b"\x00" for name in strings
    )

    dynamic = b"".join(
        struct.pack("<qQ", 1, strings[name]) for name in needed
    )
    if soname:
        dynamic += struct.pack("<qQ", 14, strings[soname])
    dynamic += struct.pack("<qQ", 0, 0)

    verneed = struct.pack(
        "<HHIII", 1, len(version_names), strings["libc.so.6"], 16, 0
    )
    for index, name in enumerate(version_names):
        following = 16 if index + 1 < len(version_names) else 0
        verneed += struct.pack("<IHHII", 0, 0, 1, strings[name], following)

    dynsym = bytes(24) + b"".join(
        struct.pack("<IBBHQQ", strings[name], 0x12, 0, 0, 0, 0)
        for name in export_names
    )

    shstrtab = b"\x00.dynstr\x00.dynamic\x00.gnu.version_r\x00.dynsym\x00.shstrtab\x00"
    header_size = 64
    dynstr_off = header_size
    dynamic_off = dynstr_off + len(dynstr)
    verneed_off = dynamic_off + len(dynamic)
    dynsym_off = verneed_off + len(verneed)
    shstrtab_off = dynsym_off + len(dynsym)
    shoff = shstrtab_off + len(shstrtab)
    if shoff % 8:
        shstrtab_off += 8 - (shoff % 8)
        shoff = shstrtab_off + len(shstrtab)

    def section(name_off, kind, offset, size, link, entsize):
        return struct.pack(
            "<IIQQQQIIQQ", name_off, kind, 0, 0, offset, size, link, 0, 1, entsize
        )

    name_dynstr = shstrtab.index(b".dynstr")
    name_dynamic = shstrtab.index(b".dynamic")
    name_verneed = shstrtab.index(b".gnu.version_r")
    name_dynsym = shstrtab.index(b".dynsym")
    name_shstrtab = shstrtab.index(b".shstrtab")
    section_list = [
        bytes(64),
        section(name_dynstr, 3, dynstr_off, len(dynstr), 0, 0),
        section(name_dynamic, 6, dynamic_off, len(dynamic), 1, 16),
        section(name_verneed, 0x6FFFFFFE, verneed_off, len(verneed), 1, 16),
    ]
    if export_names:
        section_list.append(
            section(name_dynsym, 11, dynsym_off, len(dynsym), 1, 24)
        )
    section_list.append(
        section(name_shstrtab, 3, shstrtab_off, len(shstrtab), 0, 0)
    )
    sections = b"".join(section_list)
    shnum = len(section_list)
    shstrndx = shnum - 1

    ident = b"\x7fELF" + bytes([2, 1, 1, 0]) + bytes(8)
    header = ident + struct.pack(
        "<HHIQQQIHHHHHH",
        2, 0x3E, 1, 0, 0, shoff, 0, 64, 0, 0, 64, shnum, shstrndx,
    )
    body = header + dynstr + dynamic + verneed + dynsym
    body += bytes(shstrtab_off - len(body))
    body += shstrtab
    assert len(body) == shoff
    return body + sections


CONTROL = (
    "Package: melomae\n"
    "Version: 0.1.0\n"
    "Depends: libc6 (>= 2.35), libstdc++6, libwebkit2gtk-4.1-0,\n"
    " libgtk-3-0, libasound2, libglib2.0-0\n"
)


def make_payload(root: Path, checker, *, glibc=((2, 28),)):
    """One fake .deb payload and its matching source tree."""
    source = root / "source"
    payload = root / "payload"
    binary = make_elf(
        [
            "libc.so.6",
            "libm.so.6",
            "libasound.so.2",
            "libwebkit2gtk-4.1.so.0",
            "libgtk-3.so.0",
            "libglib-2.0.so.0",
        ],
        list(glibc),
    )
    runtime = make_elf(["libc.so.6", "libstdc++.so.6"], list(glibc))
    bodies: dict[str, bytes] = {
        "apollo.onnx": b"fake model\n",
        "libonnxruntime.so": runtime,
        "libonnxruntime_providers_shared.so": make_elf(["libc.so.6"], list(glibc)),
        "onnxruntime/LICENSE": b"onnx license\n",
        "onnxruntime/ThirdPartyNotices.txt": b"onnx notices\n",
        "LICENSE": b"gpl text\n",
        "LICENSE-EXCEPTIONS": b"exceptions text\n",
        "THIRD_PARTY_NOTICES.md": b"notices text\n",
        "models/NOTICE.md": b"model notice\n",
    }
    resource_dir = payload / "usr" / "lib" / "melomae"
    for relative, body in bodies.items():
        target = resource_dir / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(body)
        source_body = source / checker.SOURCE_FILES[relative]
        source_body.parent.mkdir(parents=True, exist_ok=True)
        source_body.write_bytes(body)
    binary_path = payload / "usr" / "bin" / "melomae"
    binary_path.parent.mkdir(parents=True, exist_ok=True)
    binary_path.write_bytes(binary)
    icon_bodies = {
        "usr/share/icons/hicolor/32x32/apps/melomae.png": b"icon 32\n",
        "usr/share/icons/hicolor/128x128/apps/melomae.png": b"icon 128\n",
        "usr/share/icons/hicolor/256x256@2/apps/melomae.png": b"icon 256\n",
        "Melomae.png": b"icon 256\n",
    }
    for relative, body in icon_bodies.items():
        target = payload / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(body)
        source_body = source / checker.ICON_FILES[relative]
        source_body.parent.mkdir(parents=True, exist_ok=True)
        source_body.write_bytes(body)
    control = root / "control"
    control.write_text(CONTROL, encoding="utf-8")
    checker.MODEL_SHA256 = hashlib.sha256(bodies["apollo.onnx"]).hexdigest()
    return payload, source, control


def findings_for(root: Path, checker, **kwargs):
    payload, source, control = make_payload(root, checker, **kwargs)
    return checker.payload_findings(payload, source_root=source, control=control)


def test_linux_config_matches_checker_resources():
    checker = load_checker()
    conf = json.loads(
        (REPO_ROOT / "src-tauri" / "tauri.linux.conf.json").read_text(
            encoding="utf-8"
        )
    )
    resources = conf["bundle"]["resources"]
    assert set(resources.values()) == set(checker.RESOURCE_FILES)
    assert set(resources.values()) == set(checker.SOURCE_FILES)


def test_linux_config_matches_checker_deb_depends():
    checker = load_checker()
    conf = json.loads(
        (REPO_ROOT / "src-tauri" / "tauri.linux.conf.json").read_text(
            encoding="utf-8"
        )
    )
    assert conf["bundle"]["linux"]["deb"]["depends"] == list(checker.DEB_DEPENDS)
    assert any(
        entry.startswith("libasound2") for entry in checker.DEB_DEPENDS
    )


def test_elf_parser_reads_needed_and_glibc_versions():
    checker = load_checker()
    data = make_elf(["libasound.so.2"], [(2, 17), (2, 34)])
    needed, glibc = checker.elf_info(data)
    assert needed == ["libasound.so.2"]
    assert glibc == {(2, 17), (2, 34)}


def test_deb_depends_parsing():
    checker = load_checker()
    assert checker.deb_depends(CONTROL) == [
        "libc6",
        "libstdc++6",
        "libwebkit2gtk-4.1-0",
        "libgtk-3-0",
        "libasound2",
        "libglib2.0-0",
    ]


def test_clean_deb_payload_passes(tmp_path: Path):
    checker = load_checker()
    assert findings_for(tmp_path, checker) == []


def test_glibc_235_boundary_passes(tmp_path: Path):
    checker = load_checker()
    assert findings_for(tmp_path, checker, glibc=((2, 35),)) == []


def test_missing_resource_fails(tmp_path: Path):
    checker = load_checker()
    payload, source, control = make_payload(tmp_path, checker)
    (payload / "usr" / "lib" / "melomae" / "THIRD_PARTY_NOTICES.md").unlink()
    findings = checker.payload_findings(payload, source_root=source, control=control)
    assert any("THIRD_PARTY_NOTICES.md" in item and "missing" in item for item in findings)


def test_wrong_model_hash_fails(tmp_path: Path):
    checker = load_checker()
    payload, source, control = make_payload(tmp_path, checker)
    target = payload / "usr" / "lib" / "melomae" / "apollo.onnx"
    target.write_bytes(b"changed model\n")
    findings = checker.payload_findings(payload, source_root=source, control=control)
    assert any("apollo.onnx" in item and "hash" in item for item in findings)


def test_resource_hash_differs_from_source_fails(tmp_path: Path):
    checker = load_checker()
    payload, source, control = make_payload(tmp_path, checker)
    target = payload / "usr" / "lib" / "melomae" / "onnxruntime" / "LICENSE"
    target.write_bytes(b"changed license\n")
    findings = checker.payload_findings(payload, source_root=source, control=control)
    assert any("onnxruntime/LICENSE" in item and "hash" in item for item in findings)


def test_pinned_hash_replaces_the_source_hash(tmp_path: Path):
    checker = load_checker()
    payload, source, control = make_payload(tmp_path, checker)
    target = payload / "usr" / "lib" / "melomae" / "libonnxruntime_providers_shared.so"
    body = b"bundler rewritten library\n"
    target.write_bytes(body)
    pin = hashlib.sha256(body).hexdigest()
    findings = checker.payload_findings(
        payload,
        source_root=source,
        control=control,
        pinned_hashes={"libonnxruntime_providers_shared.so": pin},
    )
    assert not any("providers_shared" in item for item in findings)
    findings = checker.payload_findings(payload, source_root=source, control=control)
    assert any("providers_shared" in item and "hash" in item for item in findings)


def test_nvidia_name_fails(tmp_path: Path):
    checker = load_checker()
    payload, source, control = make_payload(tmp_path, checker)
    (payload / "usr" / "lib" / "melomae" / "libcudart.so.12").write_bytes(b"fake\n")
    findings = checker.payload_findings(payload, source_root=source, control=control)
    assert any("libcudart" in item for item in findings)


def test_build_tool_fails(tmp_path: Path):
    checker = load_checker()
    payload, source, control = make_payload(tmp_path, checker)
    (payload / "usr" / "lib" / "melomae" / "cargo").write_bytes(b"fake\n")
    findings = checker.payload_findings(payload, source_root=source, control=control)
    assert any("cargo" in item and "build tool" in item for item in findings)


def test_build_machine_path_fails(tmp_path: Path):
    checker = load_checker()
    payload, source, control = make_payload(tmp_path, checker)
    target = payload / "usr" / "lib" / "melomae" / "LICENSE"
    target.write_bytes(b"built in /home/runner/work/melomae/melomae\n")
    findings = checker.payload_findings(
        payload, source_root=source, control=control, check_source_hashes=False
    )
    assert any("build machine path" in item for item in findings)


def test_newer_glibc_fails(tmp_path: Path):
    checker = load_checker()
    findings = findings_for(tmp_path, checker, glibc=((2, 38),))
    assert any("glibc" in item.lower() and "2.38" in item for item in findings)


def test_deb_without_alsa_fails(tmp_path: Path):
    checker = load_checker()
    payload, source, control = make_payload(tmp_path, checker)
    control.write_text(CONTROL.replace("libasound2, ", ""), encoding="utf-8")
    findings = checker.payload_findings(payload, source_root=source, control=control)
    assert any("libasound" in item for item in findings)


def test_deb_without_webkit_package_fails(tmp_path: Path):
    checker = load_checker()
    payload, source, control = make_payload(tmp_path, checker)
    control.write_text(
        CONTROL.replace("libwebkit2gtk-4.1-0,\n", ""), encoding="utf-8"
    )
    findings = checker.payload_findings(payload, source_root=source, control=control)
    assert any("libwebkit2gtk-4.1.so.0" in item for item in findings)


def test_unknown_needed_library_fails(tmp_path: Path):
    checker = load_checker()
    payload, source, control = make_payload(tmp_path, checker)
    binary = payload / "usr" / "bin" / "melomae"
    binary.write_bytes(make_elf(["libfoo.so.9"], [(2, 28)]))
    findings = checker.payload_findings(payload, source_root=source, control=control)
    assert any("libfoo.so.9" in item for item in findings)


def test_deb_depends_reads_a_bare_value():
    checker = load_checker()
    bare = "libc6 (>= 2.35), libasound2,\n libgtk-3-0\n"
    assert checker.deb_depends(bare) == ["libc6", "libasound2", "libgtk-3-0"]


def test_deb_depends_reads_alternatives():
    checker = load_checker()
    text = "Depends: libasound2 | libasound2t64, libc6\n"
    assert checker.deb_depends(text) == ["libasound2", "libasound2t64", "libc6"]


def test_static_loader_archive_is_not_a_build_tool(tmp_path: Path):
    checker = load_checker()
    payload, source, control = make_payload(tmp_path, checker)
    loader = payload / "usr" / "lib" / "gdk-pixbuf-2.0" / "loaders" / "io-wmf.a"
    loader.parent.mkdir(parents=True, exist_ok=True)
    loader.write_bytes(b"fake archive\n")
    findings = checker.payload_findings(payload, source_root=source, control=control)
    assert not any("build tool" in item for item in findings)


def test_renamed_company_library_fails_outside_the_allowlist(tmp_path: Path):
    checker = load_checker()
    payload, source, control = make_payload(tmp_path, checker)
    planted = payload / "usr" / "lib" / "x86_64-linux-gnu" / "libneutral.so"
    planted.parent.mkdir(parents=True, exist_ok=True)
    planted.write_bytes(
        make_elf(["libc.so.6"], [(2, 28)]) + b"NVIDIA Corporation\n"
    )
    findings = checker.payload_findings(payload, source_root=source, control=control)
    assert any(
        "libneutral.so" in item and "NVIDIA company name" in item
        for item in findings
    )


def test_allowlisted_system_library_with_version_block_fails(tmp_path: Path):
    checker = load_checker()
    payload, source, control = make_payload(tmp_path, checker)
    planted = payload / "usr" / "lib" / "libwebkit2gtk-4.1.so.0"
    planted.write_bytes(
        make_elf(["libc.so.6"], [(2, 28)]) + b"NVIDIA Corporation 510.47.03\n"
    )
    findings = checker.payload_findings(payload, source_root=source, control=control)
    assert any("libwebkit2gtk-4.1.so.0" in item and "version" in item for item in findings)


def test_allowlisted_system_library_with_nvidia_export_fails(tmp_path: Path):
    checker = load_checker()
    payload, source, control = make_payload(tmp_path, checker)
    planted = payload / "usr" / "lib" / "libwebkit2gtk-4.1.so.0"
    planted.write_bytes(
        make_elf(
            ["libc.so.6"],
            [(2, 28)],
            exports=["nvidia_driver_entry"],
        )
        + b"NVIDIA Corporation\n"
    )
    findings = checker.payload_findings(payload, source_root=source, control=control)
    assert any("libwebkit2gtk-4.1.so.0" in item and "export" in item for item in findings)


def test_duplicate_depends_name_fails(tmp_path: Path):
    checker = load_checker()
    payload, source, control = make_payload(tmp_path, checker)
    control.write_text(
        CONTROL.replace("libgtk-3-0,", "libgtk-3-0, libgtk-3-0,"),
        encoding="utf-8",
    )
    findings = checker.payload_findings(payload, source_root=source, control=control)
    assert any("duplicate" in item for item in findings)


def test_wrong_icon_hash_fails(tmp_path: Path):
    checker = load_checker()
    payload, source, control = make_payload(tmp_path, checker)
    icon = (
        payload
        / "usr/share/icons/hicolor/128x128/apps/melomae.png"
    )
    icon.write_bytes(b"stale icon\n")
    findings = checker.payload_findings(payload, source_root=source, control=control)
    assert any("128x128/apps/melomae.png" in item and "icon" in item for item in findings)


def test_allowlisted_webkit_library_with_soname_passes(tmp_path: Path):
    checker = load_checker()
    payload, source, control = make_payload(tmp_path, checker)
    planted = payload / "usr" / "lib" / "libwebkit2gtk-4.1.so.0"
    planted.write_bytes(
        make_elf(
            ["libc.so.6"],
            [(2, 28)],
            soname="libwebkit2gtk-4.1.so.0",
        )
        + b"NVIDIA Corporation\n"
    )
    findings = checker.payload_findings(payload, source_root=source, control=control)
    assert not any("NVIDIA" in item for item in findings), findings


def test_allowlisted_wrong_soname_fails(tmp_path: Path):
    checker = load_checker()
    payload, source, control = make_payload(tmp_path, checker)
    planted = payload / "usr" / "lib" / "libwebkit2gtk-4.1.so.0"
    planted.write_bytes(
        make_elf(["libc.so.6"], [(2, 28)], soname="libneutral.so.1")
        + b"NVIDIA Corporation\n"
    )
    findings = checker.payload_findings(payload, source_root=source, control=control)
    assert any(
        "libwebkit2gtk-4.1.so.0" in item and "SONAME" in item for item in findings
    )


def test_allowlisted_non_elf_company_key_fails(tmp_path: Path):
    checker = load_checker()
    payload, source, control = make_payload(tmp_path, checker)
    planted = payload / "usr" / "lib" / "libwebkit2gtk-4.1.so.0"
    body = (
        b"MZ fake pe "
        + "CompanyName".encode("utf-16le")
        + b"\x00\x00"
        + "NVIDIA CUDA Runtime".encode("utf-16le")
    )
    planted.write_bytes(body)
    findings = checker.payload_findings(payload, source_root=source, control=control)
    assert any(
        "libwebkit2gtk-4.1.so.0" in item and "version block" in item
        for item in findings
    ), findings


def test_zip_at_allowlisted_path_fails(tmp_path: Path):
    import io
    import zipfile

    checker = load_checker()
    payload, source, control = make_payload(tmp_path, checker)
    member = (
        make_elf(["libc.so.6"], [(2, 28)]) + b"NVIDIA Corporation\n"
    )
    buffer = io.BytesIO()
    with zipfile.ZipFile(buffer, "w", zipfile.ZIP_DEFLATED) as archive:
        archive.writestr("libneutral.so", member)
    planted = payload / "usr" / "lib" / "libwebkit2gtk-4.1.so.0"
    planted.write_bytes(buffer.getvalue())
    findings = checker.payload_findings(payload, source_root=source, control=control)
    assert any("libwebkit2gtk-4.1.so.0" in item for item in findings), findings


def make_link(target: Path | str, link: Path):
    import os

    try:
        os.symlink(target, link)
    except (OSError, NotImplementedError) as error:
        import pytest

        pytest.skip(f"cannot create a symbolic link here: {error}")


def test_dangling_link_at_allowlisted_path_fails(tmp_path: Path):
    checker = load_checker()
    payload, source, control = make_payload(tmp_path, checker)
    planted = payload / "usr" / "lib" / "libwebkit2gtk-4.1.so.0"
    make_link("missing-target.so", planted)
    findings = checker.payload_findings(payload, source_root=source, control=control)
    assert any(
        "libwebkit2gtk-4.1.so.0" in item and "symbolic link" in item
        for item in findings
    ), findings


def test_link_to_outside_clean_elf_at_allowlisted_path_fails(tmp_path: Path):
    checker = load_checker()
    payload, source, control = make_payload(tmp_path, checker)
    outside = tmp_path / "outside.so"
    outside.write_bytes(
        make_elf(
            ["libc.so.6"],
            [(2, 28)],
            soname="libwebkit2gtk-4.1.so.0",
        )
        + b"NVIDIA Corporation\n"
    )
    planted = payload / "usr" / "lib" / "libwebkit2gtk-4.1.so.0"
    make_link(outside, planted)
    findings = checker.payload_findings(payload, source_root=source, control=control)
    assert any(
        "libwebkit2gtk-4.1.so.0" in item and "symbolic link" in item
        for item in findings
    ), findings


def test_relative_link_inside_payload_is_allowed(tmp_path: Path):
    checker = load_checker()
    payload, source, control = make_payload(tmp_path, checker)
    real = payload / "usr" / "lib" / "libreal.so.1"
    real.write_bytes(make_elf(["libc.so.6"], [(2, 28)]))
    link = payload / "usr" / "lib" / "liblink.so"
    make_link("libreal.so.1", link)
    findings = checker.payload_findings(payload, source_root=source, control=control)
    assert not any(
        "liblink.so" in item and "symbolic link" in item for item in findings
    ), findings


def test_absolute_link_inside_payload_fails(tmp_path: Path):
    checker = load_checker()
    payload, source, control = make_payload(tmp_path, checker)
    real = payload / "usr" / "lib" / "libreal.so.1"
    real.write_bytes(make_elf(["libc.so.6"], [(2, 28)]))
    link = payload / "usr" / "lib" / "libabs.so"
    make_link(real, link)
    findings = checker.payload_findings(payload, source_root=source, control=control)
    assert any(
        "libabs.so" in item and "symbolic link" in item for item in findings
    ), findings


def test_relative_link_outside_payload_fails(tmp_path: Path):
    checker = load_checker()
    payload, source, control = make_payload(tmp_path, checker)
    outside = tmp_path / "outside.so"
    outside.write_bytes(make_elf(["libc.so.6"], [(2, 28)]))
    link = payload / "usr" / "lib" / "libevil.so"
    make_link("../../outside.so", link)
    findings = checker.payload_findings(payload, source_root=source, control=control)
    assert any(
        "libevil.so" in item and "symbolic link" in item for item in findings
    ), findings


def test_allowlisted_driver_api_export_fails(tmp_path: Path):
    checker = load_checker()
    payload, source, control = make_payload(tmp_path, checker)
    planted = payload / "usr" / "lib" / "libwebkit2gtk-4.1.so.0"
    planted.write_bytes(
        make_elf(
            ["libc.so.6"],
            [(2, 28)],
            exports=["cuInit"],
            soname="libwebkit2gtk-4.1.so.0",
        )
        + b"NVIDIA Corporation\n"
    )
    findings = checker.payload_findings(payload, source_root=source, control=control)
    assert any("cuInit" in item for item in findings), findings


def test_appended_zip_member_finding_at_allowlisted_path(tmp_path: Path):
    import io
    import zipfile

    checker = load_checker()
    payload, source, control = make_payload(tmp_path, checker)
    elf = (
        make_elf(
            ["libc.so.6"],
            [(2, 28)],
            soname="libwebkit2gtk-4.1.so.0",
        )
        + b"NVIDIA Corporation\n"
    )
    buffer = io.BytesIO()
    with zipfile.ZipFile(buffer, "w", zipfile.ZIP_DEFLATED) as archive:
        archive.writestr("member.so", elf)
    planted = payload / "usr" / "lib" / "libwebkit2gtk-4.1.so.0"
    planted.write_bytes(elf + buffer.getvalue())
    findings = checker.payload_findings(payload, source_root=source, control=control)
    assert (
        "usr/lib/libwebkit2gtk-4.1.so.0!member.so: NVIDIA company name"
        in findings
    ), findings


def test_link_with_nvidia_name_fails(tmp_path: Path):
    checker = load_checker()
    payload, source, control = make_payload(tmp_path, checker)
    clean = payload / "usr" / "lib" / "clean.so"
    clean.write_bytes(b"clean")
    make_link("clean.so", payload / "usr" / "lib" / "libcudart.so.12")
    findings = checker.payload_findings(payload, source_root=source, control=control)
    assert "usr/lib/libcudart.so.12: NVIDIA file name" in findings, findings


def test_link_with_build_tool_name_fails(tmp_path: Path):
    checker = load_checker()
    payload, source, control = make_payload(tmp_path, checker)
    clean = payload / "usr" / "lib" / "clean"
    clean.write_bytes(b"clean")
    make_link("clean", payload / "usr" / "lib" / "python3")
    findings = checker.payload_findings(payload, source_root=source, control=control)
    assert "usr/lib/python3: build tool in the payload" in findings, findings


def test_link_loop_of_two_gives_a_finding(tmp_path: Path):
    checker = load_checker()
    payload, source, control = make_payload(tmp_path, checker)
    make_link("b.so", payload / "usr" / "lib" / "a.so")
    make_link("a.so", payload / "usr" / "lib" / "b.so")
    findings = checker.payload_findings(payload, source_root=source, control=control)
    assert "usr/lib/a.so: symbolic link loop" in findings, findings
    assert "usr/lib/b.so: symbolic link loop" in findings, findings


def test_self_link_gives_a_finding(tmp_path: Path):
    checker = load_checker()
    payload, source, control = make_payload(tmp_path, checker)
    make_link("a.so", payload / "usr" / "lib" / "a.so")
    findings = checker.payload_findings(payload, source_root=source, control=control)
    assert "usr/lib/a.so: symbolic link loop" in findings, findings


def test_real_appimage_link_shapes_pass(tmp_path: Path):
    checker = load_checker()
    payload, source, control = make_payload(tmp_path, checker)

    def plant_file(relative: str):
        target = payload / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(b"clean")
        return target

    def plant_link(relative: str, target: str):
        link = payload / relative
        link.parent.mkdir(parents=True, exist_ok=True)
        make_link(target, link)

    plant_link(".DirIcon", "melomae.png")
    plant_file("usr/share/applications/Melomae.desktop")
    plant_link("Melomae.desktop", "usr/share/applications/Melomae.desktop")
    plant_file("usr/share/icons/hicolor/128x128/apps/melomae.png")
    # The fixture holds a regular root icon. The real
    # payload holds a link at this name instead.
    (payload / "Melomae.png").unlink(missing_ok=True)
    plant_link("melomae.png", "usr/share/icons/hicolor/128x128/apps/melomae.png")
    plant_file("usr/lib/gtk-3.0/3.0.0/immodules/im-a.so")
    plant_link("usr/lib/im-a.so", "gtk-3.0/3.0.0/immodules/im-a.so")
    plant_file("usr/lib/gdk-pixbuf-2.0/2.10.0/loaders/libpixbufloader-a.so")
    plant_link(
        "usr/lib/libpixbufloader-a.so",
        "gdk-pixbuf-2.0/2.10.0/loaders/libpixbufloader-a.so",
    )
    plant_file("usr/lib/gtk-3.0/3.0.0/printbackends/libprintbackend-a.so")
    plant_link(
        "usr/lib/libprintbackend-a.so",
        "gtk-3.0/3.0.0/printbackends/libprintbackend-a.so",
    )
    findings = checker.payload_findings(payload, source_root=source, control=control)
    link_named = [
        item
        for item in findings
        if "symbolic link" in item
        or "NVIDIA file name" in item
        or "build tool" in item
    ]
    assert link_named == [], findings


def test_bundled_system_library_company_string_passes(tmp_path: Path):
    checker = load_checker()
    payload, source, control = make_payload(tmp_path, checker)
    bundled = payload / "usr" / "lib" / "libwebkit2gtk-4.1.so.0"
    bundled.write_bytes(b"\x7fELF fake NVIDIA Corporation string\n")
    findings = checker.payload_findings(payload, source_root=source, control=control)
    assert not any("NVIDIA" in item for item in findings)


def test_own_file_company_name_fails(tmp_path: Path):
    checker = load_checker()
    payload, source, control = make_payload(tmp_path, checker)
    own = payload / "usr" / "lib" / "melomae" / "evil.so"
    own.write_bytes(b"\x7fELF fake NVIDIA Corporation string\n")
    findings = checker.payload_findings(payload, source_root=source, control=control)
    assert any("evil.so" in item and "NVIDIA" in item for item in findings)


def test_checksum_file_holds_hash_and_name(tmp_path: Path):
    checker = load_checker()
    package = tmp_path / "Melomae_0.1.0_amd64.deb"
    package.write_bytes(b"fake deb\n")
    written = checker.write_checksum(package)
    assert written.name == "Melomae_0.1.0_amd64.deb.sha256"
    digest = hashlib.sha256(b"fake deb\n").hexdigest()
    assert written.read_text(encoding="utf-8") == f"{digest}  {package.name}\n"
