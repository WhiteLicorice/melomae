"""Tests for tools/fix_deb_version.py with a fake dpkg-deb runner."""

from __future__ import annotations

import importlib.util
import sys
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parents[1] / "fix_deb_version.py"


def load_tool():
    spec = importlib.util.spec_from_file_location("fix_deb_version", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    sys.modules["fix_deb_version"] = module
    spec.loader.exec_module(module)
    return module


TOOL = load_tool()


def test_rewrite_control_version():
    control = "Package: melomae\nVersion: 0.1.1-nightly.20270102\nArchitecture: amd64\n"
    out = TOOL.rewrite_control(control, "0.1.1~nightly.20270102")
    assert "Version: 0.1.1~nightly.20270102" in out
    assert "Package: melomae" in out
    with pytest.raises(ValueError, match="Version"):
        TOOL.rewrite_control("Package: melomae\n", "0.1.1")


def test_renamed_deb_name():
    name = TOOL.renamed_deb_name("Melomae_0.1.1-nightly.20270102_amd64.deb",
                                 "0.1.1~nightly.20270102")
    assert name == "Melomae_0.1.1~nightly.20270102_amd64.deb"


def test_fix_deb_rebuilds_with_tilde_version(tmp_path: Path):
    deb = tmp_path / "Melomae_0.1.1-nightly.20270102_amd64.deb"
    deb.write_bytes(b"fake")
    calls: list[list[str]] = []

    def fake_runner(cmd):
        calls.append(cmd)
        if cmd[1] == "-e":
            control_dir = Path(cmd[3])
            control_dir.mkdir(parents=True, exist_ok=True)
            (control_dir / "control").write_text(
                "Package: melomae\nVersion: 0.1.1-nightly.20270102\n",
                encoding="utf-8")
        if cmd[1] == "--build":
            Path(cmd[4]).write_bytes(b"rebuilt")
        return 0, "", ""

    new_path = TOOL.fix_deb(deb, "0.1.1~nightly.20270102", runner=fake_runner)
    assert new_path.name == "Melomae_0.1.1~nightly.20270102_amd64.deb"
    assert new_path.read_bytes() == b"rebuilt"
    verbs = [c[1] for c in calls]
    assert verbs == ["-e", "-x", "--build"]


def test_fix_deb_same_name_keeps_the_rebuilt_file(tmp_path: Path):
    # A plain stable version keeps its file name. The rebuild must
    # not delete the package it just built.
    deb = tmp_path / "Melomae_0.1.0_amd64.deb"
    deb.write_bytes(b"fake")

    def fake_runner(cmd):
        if cmd[1] == "-e":
            control_dir = Path(cmd[3])
            control_dir.mkdir(parents=True, exist_ok=True)
            (control_dir / "control").write_text(
                "Package: melomae\nVersion: 0.1.0\n", encoding="utf-8")
        if cmd[1] == "--build":
            Path(cmd[4]).write_bytes(b"rebuilt")
        return 0, "", ""

    new_path = TOOL.fix_deb(deb, "0.1.0", runner=fake_runner)
    assert new_path == deb
    assert new_path.read_bytes() == b"rebuilt"


def test_fix_deb_stops_when_dpkg_deb_fails(tmp_path: Path):
    deb = tmp_path / "Melomae_0.1.1_amd64.deb"
    deb.write_bytes(b"fake")

    def fail_runner(cmd):
        return 1, "", "boom"

    with pytest.raises(RuntimeError, match="dpkg-deb"):
        TOOL.fix_deb(deb, "0.1.1~nightly.20270102", runner=fail_runner)
