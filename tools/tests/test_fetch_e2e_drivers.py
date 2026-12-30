"""Tests for the pinned E2E driver fetch script.

These tests never touch the network: the download is replaced with a stub.
"""

from __future__ import annotations

import importlib.util
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parents[1] / "fetch_e2e_drivers.py"


def load_module():
    spec = importlib.util.spec_from_file_location("fetch_e2e_drivers", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    spec.loader.exec_module(module)
    return module


def test_pin_has_valid_sha256_and_https_url() -> None:
    module = load_module()
    assert module.URL.startswith("https://msedgedriver.microsoft.com/")
    assert len(module.EXPECTED_SHA256) == 64
    assert all(c in "0123456789abcdef" for c in module.EXPECTED_SHA256)


def test_checksum_mismatch_is_rejected_with_no_partial_folder(tmp_path: Path) -> None:
    module = load_module()
    install_dir = tmp_path / "msedgedriver" / module.VERSION

    with pytest.raises(module.ChecksumError):
        module.install(install_dir, url="stub", fetch=lambda _url: b"bad-payload")

    assert not install_dir.exists()
    assert list(install_dir.parent.iterdir()) == []


def test_complete_folder_is_not_downloaded_again(tmp_path: Path) -> None:
    module = load_module()
    install_dir = tmp_path / "msedgedriver" / module.VERSION
    install_dir.mkdir(parents=True)
    binary = install_dir / "msedgedriver.exe"
    binary.write_bytes(b"driver")
    (install_dir / module.COMPLETE_MARKER).write_text("done\n", encoding="utf-8")

    def fail_if_called(_url: str) -> bytes:
        raise AssertionError("a complete install must not download again")

    assert module.install(install_dir, url="stub", fetch=fail_if_called) == install_dir
    assert binary.read_bytes() == b"driver"
