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


def test_cli_reports_a_planted_file(tmp_path: Path):
    module = load_module()
    (tmp_path / "cublas64_12.dll").write_bytes(b"planted")
    assert module.main([str(tmp_path)]) == 1
    assert module.main([str(tmp_path), "--quiet"]) == 1
