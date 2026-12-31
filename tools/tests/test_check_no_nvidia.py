"""Tests for the installer NVIDIA check (tasks 27 and 28).

The check takes a payload folder and fails on any NVIDIA file, by file
name pattern or by the company name in the file. These tests plant
such files in a temporary folder and prove that the check catches
them. They also prove that a clean folder passes.
"""

from __future__ import annotations

import importlib.util
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
SCRIPT = Path(__file__).resolve().parents[1] / "check_no_nvidia.py"


def load_module():
    spec = importlib.util.spec_from_file_location("check_no_nvidia", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    spec.loader.exec_module(module)
    return module


def fake_pe_with_nvidia_company(path: Path) -> Path:
    """A minimal file with an MZ header and a VERSIONINFO company string."""
    company = "NVIDIA Corporation".encode("utf-16le")
    key = "CompanyName".encode("utf-16le")
    payload = b"MZ" + b"\x00" * 128 + key + b"\x00\x00" + company + b"\x00\x00"
    path.write_bytes(payload)
    return path


def test_clean_folder_passes(tmp_path: Path):
    module = load_module()
    (tmp_path / "melomae.exe").write_bytes(b"MZ" + b"\x00" * 64)
    (tmp_path / "THIRD_PARTY_NOTICES.md").write_text("notices")
    assert module.find_nvidia_files(tmp_path) == []


def test_a_planted_nvidia_name_fails(tmp_path: Path):
    module = load_module()
    (tmp_path / "melomae.exe").write_bytes(b"MZ" + b"\x00" * 64)
    (tmp_path / "cudart64_12.dll").write_bytes(b"planted")
    findings = module.find_nvidia_files(tmp_path)
    assert len(findings) == 1
    assert "cudart64_12.dll" in findings[0]
    assert "name" in findings[0]


def test_a_planted_nvidia_company_fails(tmp_path: Path):
    module = load_module()
    fake_pe_with_nvidia_company(tmp_path / "innocent.dll")
    findings = module.find_nvidia_files(tmp_path)
    assert len(findings) == 1
    assert "innocent.dll" in findings[0]
    assert "company" in findings[0]


def test_a_nested_planted_linux_library_fails(tmp_path: Path):
    module = load_module()
    nested = tmp_path / "lib"
    nested.mkdir()
    (nested / "libcudnn.so.9").write_bytes(b"planted")
    findings = module.find_nvidia_files(tmp_path)
    assert len(findings) == 1
    assert "libcudnn.so.9" in findings[0]


def closed_bytes(kind: str) -> bytes:
    """First-bytes forms of archives and installers that stay closed."""
    if kind == "7z":
        return bytes.fromhex("377abcaf271c") + b"\x00" * 64
    if kind == "cab":
        return b"MSCF" + b"\x00" * 64
    if kind == "msi":
        return bytes.fromhex("d0cf11e0a1b11ae1") + b"\x00" * 64
    if kind == "nsis":
        return b"MZ" + b"\x00" * 128 + b"Nullsoft Install System v3 forgotten bytes"
    if kind == "deb":
        return b"!<arch>\n" + b"debian-binary/  " + b"\x00" * 64
    if kind == "appimage":
        return b"\x7fELF" + b"\x02\x01\x01\x00" + b"AI\x02" + b"\x00" * 64
    if kind == "squashfs":
        return b"hsqs" + b"\x00" * 64
    if kind == "tar":
        data = bytearray(600)
        data[257:262] = b"ustar"
        return bytes(data)
    if kind == "gz":
        return b"\x1f\x8b\x08" + b"\x00" * 64
    if kind == "xz":
        return bytes.fromhex("fd377a585a00") + b"\x00" * 64
    if kind == "zst":
        return bytes.fromhex("28b52ffd") + b"\x00" * 64
    if kind == "bz2":
        return b"BZh9" + b"\x00" * 64
    if kind == "cpio":
        return b"070701" + b"\x00" * 64
    raise AssertionError(kind)


def test_closed_formats_fail_closed(tmp_path: Path):
    module = load_module()
    for kind in ["7z", "cab", "msi", "nsis", "deb", "appimage", "squashfs", "tar", "gz", "xz", "zst", "bz2", "cpio"]:
        planted = tmp_path / f"neutral-{kind}.bin"
        planted.write_bytes(closed_bytes(kind))
        findings = module.find_nvidia_files(tmp_path)
        hit = [f for f in findings if planted.name in f]
        assert hit, f"{kind}: no finding for the planted closed file"
        assert "Extract it first" in hit[0], f"{kind}: finding must say Extract it first: {hit[0]}"
        planted.unlink()


def ar_member(name: bytes, body: bytes) -> bytes:
    header = name.ljust(16, b" ")[:16]
    header += b"0           "[:12].ljust(12, b" ")
    header += b"0     "[:6].ljust(6, b" ")
    header += b"0     "[:6].ljust(6, b" ")
    header += b"100644  "[:8].ljust(8, b" ")
    header += str(len(body)).encode().ljust(10, b" ")
    header += b"`\n"
    assert len(header) == 60
    padded = body + (b"\n" if len(body) % 2 else b"")
    return header + padded


def test_clean_static_archive_passes(tmp_path: Path):
    module = load_module()
    planted = tmp_path / "io-wmf.a"
    planted.write_bytes(
        b"!<arch>\n" + ar_member(b"io-wmf.o/", b"\x7fELF clean object\n")
    )
    findings = module.find_nvidia_files(tmp_path)
    assert findings == [], findings


def test_thin_archive_fails_closed(tmp_path: Path):
    module = load_module()
    planted = tmp_path / "thin.a"
    planted.write_bytes(
        b"!<thin>\n" + ar_member(b"libcudart.so.12/", b"\x00" * 8)
    )
    findings = module.find_nvidia_files(tmp_path)
    assert any("Extract it first" in item for item in findings), findings


def test_odd_archive_without_pad_byte_fails_closed(tmp_path: Path):
    module = load_module()
    planted = tmp_path / "odd.a"
    body = b"x" * 7
    planted.write_bytes(b"!<arch>\n" + ar_member(b"clean.o/", body)[:-1])
    findings = module.find_nvidia_files(tmp_path)
    assert any("Extract it first" in item for item in findings), findings


def test_gnu_long_member_path_name_fails(tmp_path: Path):
    module = load_module()
    planted = tmp_path / "long.a"
    table = b"very/long/path/libcudart.so.12/\n"
    planted.write_bytes(
        b"!<arch>\n"
        + ar_member(b"//", table)
        + ar_member(b"/0", b"\x00" * 8)
    )
    findings = module.find_nvidia_files(tmp_path)
    assert any("NVIDIA file name" in item for item in findings), findings


def test_static_archive_with_company_member_fails(tmp_path: Path):
    module = load_module()
    planted = tmp_path / "libneutral.a"
    body = b"\x7fELF fake NVIDIA Corporation string\n"
    planted.write_bytes(b"!<arch>\n" + ar_member(b"libneutral.o/", body))
    findings = module.find_nvidia_files(tmp_path)
    assert any("NVIDIA" in item for item in findings), findings


def test_a_zip_with_a_planted_member_fails(tmp_path: Path):
    import zipfile

    module = load_module()
    archive = tmp_path / "neutral.zip"
    with zipfile.ZipFile(archive, "w") as handle:
        handle.writestr("cudart64_12.dll", b"planted")
        handle.writestr("readme.txt", b"text")
    findings = module.find_nvidia_files(tmp_path)
    assert any("cudart64_12.dll" in f for f in findings), findings


def test_a_clean_zip_passes(tmp_path: Path):
    import zipfile

    module = load_module()
    archive = tmp_path / "clean.zip"
    with zipfile.ZipFile(archive, "w") as handle:
        handle.writestr("readme.txt", b"text")
    assert module.find_nvidia_files(tmp_path) == []


def test_new_name_fragments_fail(tmp_path: Path):
    module = load_module()
    for name in ["nvJitLink_120_0.dll", "nvinfer_10.dll", "nvonnxparser_10.dll"]:
        (tmp_path / name).write_bytes(b"planted")
    findings = module.find_nvidia_files(tmp_path)
    found = " ".join(findings)
    for name in ["nvJitLink_120_0.dll", "nvinfer_10.dll", "nvonnxparser_10.dll"]:
        assert name in found, f"{name} missing from findings: {findings}"


def test_a_zip_member_msi_fails_closed(tmp_path: Path):
    import zipfile

    module = load_module()
    archive = tmp_path / "clean.zip"
    with zipfile.ZipFile(archive, "w") as handle:
        handle.writestr("payload.msi", closed_bytes("msi"))
    findings = module.find_nvidia_files(tmp_path)
    assert any("payload.msi" in f and "Extract it first" in f for f in findings), findings


def test_a_zip_in_a_zip_is_opened(tmp_path: Path):
    import io
    import zipfile

    module = load_module()
    inner = io.BytesIO()
    with zipfile.ZipFile(inner, "w") as handle:
        handle.writestr("cudart64_12.dll", b"planted")
    archive = tmp_path / "outer.zip"
    with zipfile.ZipFile(archive, "w") as handle:
        handle.writestr("inner.zip", inner.getvalue())
    findings = module.find_nvidia_files(tmp_path)
    assert any("cudart64_12.dll" in f for f in findings), findings


def test_deeply_nested_zips_fail_closed(tmp_path: Path):
    import io
    import zipfile

    module = load_module()
    payload = b"text"
    for _ in range(7):
        buffer = io.BytesIO()
        with zipfile.ZipFile(buffer, "w") as handle:
            handle.writestr("layer.zip" if payload[:2] == b"PK" else "readme.txt", payload)
        payload = buffer.getvalue()
    archive = tmp_path / "deep.zip"
    archive.write_bytes(payload)
    findings = module.find_nvidia_files(tmp_path)
    assert any("Extract it first" in f or "depth" in f.lower() for f in findings), findings


def test_a_missing_target_fails(tmp_path: Path):
    module = load_module()
    missing = tmp_path / "no-such-payload"
    assert module.find_nvidia_files(missing) != []
    assert module.main([str(missing), "--quiet"]) == 1


def test_an_empty_folder_fails(tmp_path: Path):
    module = load_module()
    empty = tmp_path / "empty"
    empty.mkdir()
    assert module.find_nvidia_files(empty) != []
    assert module.main([str(empty), "--quiet"]) == 1


def test_an_unreadable_file_fails(tmp_path: Path, monkeypatch):
    module = load_module()
    target = tmp_path / "locked.dll"
    target.write_bytes(b"MZ" + b"\x00" * 32)

    def denied(self):
        raise OSError("denied")

    monkeypatch.setattr(Path, "read_bytes", denied)
    findings = module.check_file(target)
    assert findings != []
    assert any("cannot read" in f.lower() for f in findings), findings


def nsis_bytes(flags: int, header_len: int, datablock_len: int) -> bytes:
    """A PE file with a documented NSIS firstheader (fileform.h).

    Layout: flags, siginfo 0xDEADBEEF, "NullsoftInst", length_of_header,
    length_of_all_following_data. The last field counts the 28-byte
    firstheader, the compressed header, the data block, and the CRC.
    """
    import struct

    crc = 0 if flags & 4 else 4
    length_all = 28 + header_len + datablock_len + crc
    firstheader = (
        struct.pack("<i", flags)
        + bytes.fromhex("efbeadde")
        + b"NullsoftInst"
        + struct.pack("<ii", header_len, length_all)
    )
    return b"MZ" + b"\x00" * 124 + firstheader + b"\x00" * (header_len + datablock_len + crc)


def test_an_nsis_installer_with_a_data_block_fails(tmp_path: Path):
    module = load_module()
    (tmp_path / "setup.exe").write_bytes(nsis_bytes(flags=0, header_len=100, datablock_len=50))
    findings = module.find_nvidia_files(tmp_path)
    assert any("Extract it first" in f for f in findings), findings


def test_an_nsis_uninstaller_stub_passes(tmp_path: Path):
    module = load_module()
    (tmp_path / "uninstall.exe").write_bytes(nsis_bytes(flags=1, header_len=100, datablock_len=0))
    assert module.find_nvidia_files(tmp_path) == []


def test_an_nsis_uninstaller_with_a_data_block_fails(tmp_path: Path):
    module = load_module()
    (tmp_path / "uninstall.exe").write_bytes(nsis_bytes(flags=1, header_len=100, datablock_len=50))
    findings = module.find_nvidia_files(tmp_path)
    assert any("Extract it first" in f for f in findings), findings


def zip_bytes_with_cudart() -> bytes:
    import io
    import zipfile

    buffer = io.BytesIO()
    with zipfile.ZipFile(buffer, "w") as handle:
        handle.writestr("cudart64_12.dll", b"planted")
    return buffer.getvalue()


def test_a_prefixed_zip_is_opened(tmp_path: Path):
    module = load_module()
    (tmp_path / "setup.dat").write_bytes(b"PREFIXDATA" + zip_bytes_with_cudart())
    findings = module.find_nvidia_files(tmp_path)
    assert any("cudart64_12.dll" in f for f in findings), findings


def test_a_zip_appended_to_a_pe_is_opened(tmp_path: Path):
    module = load_module()
    (tmp_path / "fake.exe").write_bytes(b"MZ" + b"\x00" * 64 + zip_bytes_with_cudart())
    findings = module.find_nvidia_files(tmp_path)
    assert any("cudart64_12.dll" in f for f in findings), findings


def test_a_broken_zip_fails_closed(tmp_path: Path):
    module = load_module()
    (tmp_path / "broken.zip").write_bytes(b"PK\x03\x04" + b"\x00" * 32)
    findings = module.find_nvidia_files(tmp_path)
    assert any("broken.zip" in f and "Extract it first" in f for f in findings), findings
    assert module.main([str(tmp_path), "--quiet"]) == 1


def test_a_password_flagged_zip_fails_closed(tmp_path: Path):
    import io
    import zipfile

    module = load_module()
    buffer = io.BytesIO()
    with zipfile.ZipFile(buffer, "w") as handle:
        handle.writestr("readme.txt", "text")
    data = bytearray(buffer.getvalue())
    assert data[:4] == b"PK\x03\x04"
    data[6] |= 1
    central = data.find(b"PK\x01\x02")
    assert central > 0
    data[central + 8] |= 1
    (tmp_path / "locked.zip").write_bytes(bytes(data))
    findings = module.find_nvidia_files(tmp_path)
    assert any("locked.zip" in f and "Extract it first" in f for f in findings), findings


def test_clean_text_names_pass(tmp_path: Path):
    module = load_module()
    (tmp_path / "NVIDIA-README.txt").write_text("This is a clean text file.\n")
    (tmp_path / "cudnn-notes.txt").write_text("This is a clean text file.\n")
    assert module.find_nvidia_files(tmp_path) == []


def test_library_names_still_fail(tmp_path: Path):
    module = load_module()
    for name in ["cudart64_12.dll", "libcudart.so.12"]:
        (tmp_path / name).write_bytes(b"planted")
    findings = module.find_nvidia_files(tmp_path)
    joined = " ".join(findings)
    assert "cudart64_12.dll" in joined, findings
    assert "libcudart.so.12" in joined, findings


def test_a_directory_symlink_fails(tmp_path: Path):
    import pytest

    module = load_module()
    target = tmp_path / "real-lib"
    target.mkdir()
    (target / "cudart64_12.dll").write_bytes(b"planted")
    payload = tmp_path / "payload"
    payload.mkdir()
    (payload / "readme.txt").write_text("clean text\n")
    try:
        (payload / "lib").symlink_to(target, target_is_directory=True)
    except OSError:
        pytest.skip("directory symlink creation is not permitted here")
    findings = module.find_nvidia_files(payload)
    assert any(
        "lib" in f and ("symbolic link" in f.lower() or "junction" in f.lower())
        for f in findings
    ), findings


def test_cli_reports_a_planted_file(tmp_path: Path):
    module = load_module()
    (tmp_path / "cublas64_12.dll").write_bytes(b"planted")
    assert module.main([str(tmp_path)]) == 1
    assert module.main([str(tmp_path), "--quiet"]) == 1
