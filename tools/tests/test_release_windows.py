"""Tests for the Windows release tool helpers (ticket 27, R75).

The full release runs through `pnpm release:windows`. These tests
cover the pure helpers. They plant no build and start no process.
"""

from __future__ import annotations

import importlib.util
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
SCRIPT = Path(__file__).resolve().parents[1] / "release_windows.py"


def load_tool():
    spec = importlib.util.spec_from_file_location("release_windows", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    spec.loader.exec_module(module)
    return module


def test_remap_flags_keep_existing_flags():
    tool = load_tool()
    remaps = [("C:\\Users\\x\\.cargo", "/cargo"), ("C:\\work", "/melomae")]
    flags = tool.compose_rustflags(" -Cdebuginfo=2 ", remaps)
    assert "-Cdebuginfo=2" in flags
    assert "--remap-path-prefix=C:\\Users\\x\\.cargo=/cargo" in flags
    assert "--remap-path-prefix=C:\\work=/melomae" in flags


def test_remap_flags_do_not_duplicate():
    tool = load_tool()
    remaps = [("C:\\work", "/melomae")]
    once = tool.compose_rustflags("", remaps)
    twice = tool.compose_rustflags(once, remaps)
    assert twice.count("--remap-path-prefix=C:\\work=/melomae") == 1


def test_c_pathmap_flags_remap_and_quote():
    tool = load_tool()
    flags = tool.c_pathmap_flags(
        [("C:\\Users\\x\\.cargo", "/cargo"), ("D:\\A B", "/melomae")]
    )
    assert "/experimental:deterministic" in flags
    assert "/pathmap:C:\\Users\\x\\.cargo=/cargo" in flags
    assert '"/pathmap:D:\\A B=/melomae"' in flags


def test_vc_version_floor():
    tool = load_tool()
    assert tool.vc_version_ok("14.44.35211.0")
    assert tool.vc_version_ok(tool.VC_REDIST_MINIMUM)
    assert not tool.vc_version_ok("14.30.30705.0")
    assert not tool.vc_version_ok("not a version")


GOOD_SIGNATURE_JSON = (
    '{"Status": "Valid", "Signer": "CN=Microsoft Windows, '
    'O=Microsoft Corporation, L=Redmond, S=Washington, C=US"}'
)
BAD_SIGNATURE_JSON = (
    '{"Status": "NotSigned", "Signer": ""}'
)


def test_signature_result_parse():
    tool = load_tool()
    status, signer = tool.parse_signature_result(GOOD_SIGNATURE_JSON)
    assert status == "Valid"
    assert signer.startswith("CN=Microsoft Windows")
    status, signer = tool.parse_signature_result(BAD_SIGNATURE_JSON)
    assert status == "NotSigned"
    assert signer == ""


def test_reinstall_shape_check(tmp_path: Path):
    tool = load_tool()
    pages = tmp_path / "pages"
    pages.mkdir()
    page = pages / "reinstall.nsh"
    page.write_text(
        'StrCpy $UninstallCommand "$UninstallCommand _?=$PreviousInstallDir"\n'
        "${IfThen} $UpdateMode = 1 ${|} "
        'StrCpy $UninstallCommand "$UninstallCommand /UPDATE" ${|}\n',
        encoding="utf-8",
    )
    assert tool.reinstall_shape_findings(tmp_path) == []
    page.write_text("ExecWait '$UninstallCommand'\n", encoding="utf-8")
    assert tool.reinstall_shape_findings(tmp_path) != []


def test_encoded_rustflags_present_is_an_error():
    tool = load_tool()
    message = tool.encoded_rustflags_error({"CARGO_ENCODED_RUSTFLAGS": "-Cfoo"})
    assert message is not None
    assert "CARGO_ENCODED_RUSTFLAGS" in message
    assert tool.encoded_rustflags_error({}) is None
