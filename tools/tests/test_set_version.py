"""Tests for tools/set_version.py: semver, holders, assets, checksums."""

from __future__ import annotations

import importlib.util
from pathlib import Path

import pytest

REPO_ROOT = Path(__file__).resolve().parents[2]
SCRIPT = Path(__file__).resolve().parents[1] / "set_version.py"


def load_tool():
    spec = importlib.util.spec_from_file_location("set_version", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    import sys
    sys.modules[module.__name__] = module
    spec.loader.exec_module(module)
    return module


TOOL = load_tool()


@pytest.mark.parametrize(
    "text",
    ["0.1.0", "1.2.3", "1.0.0-rc.1", "0.1.1-nightly.20270108", "2.0.0+build.5"],
)
def test_valid_semver(text):
    assert TOOL.is_valid_semver(text)


@pytest.mark.parametrize(
    "text",
    ["", "v1.2.3", "1.2", "1.2.3.4", "01.2.3", "1.02.3", "1.2.3-", "1.2.3-rc..1",
     "1.2.3-rc.01", "a.b.c", "1.2.x", "1.2.3 "],
)
def test_invalid_semver(text):
    assert not TOOL.is_valid_semver(text)


def test_parse_tag_requires_v_and_semver():
    assert TOOL.parse_tag("v1.2.3") == "1.2.3"
    assert TOOL.parse_tag("v1.0.0-rc.1") == "1.0.0-rc.1"
    for bad in ["1.2.3", "v1.2", "release-1.2.3", "v01.2.3", ""]:
        with pytest.raises(ValueError):
            TOOL.parse_tag(bad)


def test_semver_ordering_nightly_between_stables():
    assert TOOL.compare_semver("0.1.0", "0.1.1-nightly.20270108") == -1
    assert TOOL.compare_semver("0.1.1-nightly.20270108", "0.1.1") == -1
    assert TOOL.compare_semver("0.1.1-nightly.20270108", "0.2.0") == -1
    assert TOOL.compare_semver("1.0.0-rc.1", "1.0.0") == -1
    assert TOOL.compare_semver("1.0.0", "1.0.0+build") == 0
    assert TOOL.compare_semver("0.1.1", "0.1.0") == 1
    # String parts compare lexically: nightly < rc.
    assert TOOL.compare_semver("1.0.0-nightly.1", "1.0.0-rc.1") == -1
    assert TOOL.compare_semver("1.0.0-rc.1", "1.0.0-nightly.1") == 1


def test_bump():
    assert TOOL.bump_semver("0.1.0", "patch") == "0.1.1"
    assert TOOL.bump_semver("0.1.9", "minor") == "0.2.0"
    assert TOOL.bump_semver("1.9.9", "major") == "2.0.0"
    with pytest.raises(ValueError):
        TOOL.bump_semver("0.1.1-nightly.20270108", "patch")
    with pytest.raises(ValueError):
        TOOL.bump_semver("0.1.0", "date")


def test_nightly_exact_form_only():
    assert TOOL.is_nightly_version("0.1.1-nightly.20270108")
    assert TOOL.is_nightly_tag("v0.1.1-nightly.20270108")
    for bad in [
        "0.1.1-nightly.2027018", "0.1.1-nightly.20271301", "0.1.1-nightly.20270230",
        "0.1.1-Nightly.20270108", "0.1.1-nightly.20270108.1", "0.1.1-nightly",
        "0.1.1-rc.1", "0.1.1",
    ]:
        assert not TOOL.is_nightly_version(bad), bad
    for bad in ["v0.1.1", "0.1.1-nightly.20270108", "v0.1.1-nightly.20271301"]:
        assert not TOOL.is_nightly_tag(bad), bad


def test_deb_version_tilde_sorts_below_release():
    assert TOOL.deb_version("0.1.1") == "0.1.1"
    assert TOOL.deb_version("0.1.1-nightly.20270108") == "0.1.1~nightly.20270108"
    assert TOOL.deb_version("1.0.0-rc.1") == "1.0.0~rc.1"
    assert TOOL.deb_version("1.0.0-x-y.2") == "1.0.0~x.y.2"


def test_asset_names_carry_version_and_platform():
    names = TOOL.asset_names("0.1.0")
    assert names["windows"] == "Melomae_0.1.0_x64-setup.exe"
    assert names["deb"] == "Melomae_0.1.0_amd64.deb"
    assert names["appimage"] == "Melomae_0.1.0_amd64.AppImage"
    assert names["sums"] == "SHA256SUMS.txt"
    nightly = TOOL.asset_names("0.1.1-nightly.20270108")
    assert nightly["deb"] == "Melomae_0.1.1~nightly.20270108_amd64.deb"
    assert nightly["windows"] == "Melomae_0.1.1-nightly.20270108_x64-setup.exe"
    assert set(TOOL.asset_filenames("0.1.0")) == {
        "Melomae_0.1.0_x64-setup.exe", "Melomae_0.1.0_amd64.deb",
        "Melomae_0.1.0_amd64.AppImage", "SHA256SUMS.txt",
    }


def make_tree(root: Path, version: str = "0.1.0") -> None:
    (root / "src-tauri").mkdir(parents=True)
    (root / "tools").mkdir(parents=True)
    (root / "Cargo.toml").write_text(
        '[workspace.package]\nversion = "0.1.0"\n\n[dependencies]\nserde = "1"\n',
        encoding="utf-8",
    )
    (root / "src-tauri" / "Cargo.toml").write_text(
        '[package]\nname = "melomae"\nversion = "0.1.0"\n\n[dependencies]\ntauri = { version = "2.13.1" }\n',
        encoding="utf-8",
    )
    (root / "package.json").write_text(
        '{\n  "version": "0.1.0",\n  "dependencies": { "react": "^19.1.0" }\n}\n',
        encoding="utf-8",
    )
    (root / "src-tauri" / "tauri.conf.json").write_text(
        '{\n  "productName": "Melomae",\n  "version": "0.1.0"\n}\n', encoding="utf-8"
    )
    for rel in ("tools/pyproject.toml", "tools/oldtorch/pyproject.toml"):
        path = root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text('[project]\nname = "x"\nversion = "0.1.0"\n', encoding="utf-8")


def test_holders_agree_in_repo():
    assert TOOL.check_agreement(REPO_ROOT) == []
    versions = TOOL.read_holder_versions(REPO_ROOT)
    assert set(versions.values()) == {"0.1.0"}


def test_check_names_file_and_both_values(tmp_path: Path):
    make_tree(tmp_path)
    pkg = tmp_path / "package.json"
    pkg.write_text(pkg.read_text().replace('"0.1.0"', '"0.2.0"'), encoding="utf-8")
    findings = TOOL.check_agreement(tmp_path)
    assert findings, "disagreement must be reported"
    joined = "\n".join(findings)
    assert "package.json" in joined and "0.2.0" in joined and "0.1.0" in joined
    vs_tag = TOOL.check_agreement(tmp_path, expected="0.1.0")
    assert any("package.json" in f and "0.2.0" in f for f in vs_tag)


def test_set_versions_rewrites_every_holder(tmp_path: Path):
    make_tree(tmp_path)
    TOOL.set_holder_versions(tmp_path, "1.2.3-rc.1")
    assert TOOL.check_agreement(tmp_path, expected="1.2.3-rc.1") == []
    # Dependency versions stay untouched.
    assert '"2.13.1"' in (tmp_path / "src-tauri" / "Cargo.toml").read_text()
    assert 'serde = "1"' in (tmp_path / "Cargo.toml").read_text()
    with pytest.raises(ValueError):
        TOOL.set_holder_versions(tmp_path, "not-a-version")


def test_write_sha256sums_sorted_and_checkable(tmp_path: Path):
    a = tmp_path / "Melomae_0.1.0_amd64.deb"
    b = tmp_path / "Melomae_0.1.0_x64-setup.exe"
    a.write_bytes(b"deb-bytes")
    b.write_bytes(b"exe-bytes")
    out = tmp_path / "SHA256SUMS.txt"
    TOOL.write_sha256sums([b, a], out)
    lines = out.read_text(encoding="utf-8").splitlines()
    assert [line.split()[-1] for line in lines] == [a.name, b.name]
    assert TOOL.verify_sha256sums(tmp_path, out) == []
    a.write_bytes(b"tampered")
    findings = TOOL.verify_sha256sums(tmp_path, out)
    assert findings and a.name in findings[0]
