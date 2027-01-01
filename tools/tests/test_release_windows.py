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


def test_release_tool_has_no_vc_runtime_checks():
    tool = load_tool()
    assert not hasattr(tool, "vc_findings")
    assert not hasattr(tool, "vc_version_ok")
    assert not hasattr(tool, "parse_signature_result")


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


GOOD_APPDATA_BLOCK = """  ${If} $DeleteAppDataCheckboxState = 1
  ${AndIf} $UpdateMode <> 1
    DeleteRegKey SHCTX "${MANUPRODUCTKEY}"
    DeleteRegKey /ifempty SHCTX "${MANUKEY}"
    DeleteRegValue HKCU "${MANUPRODUCTKEY}" "Installer Language"
    DeleteRegKey /ifempty HKCU "${MANUPRODUCTKEY}"
    DeleteRegKey /ifempty HKCU "${MANUKEY}"
    SetShellVarContext current
    RmDir /r "$APPDATA\\${BUNDLEID}"
    RmDir /r "$LOCALAPPDATA\\${BUNDLEID}"
  ${EndIf}
"""


GOOD_HOOK_LINES = (
    "  !insertmacro NSIS_HOOK_PREUNINSTALL\n"
    + GOOD_APPDATA_BLOCK
    + "  !insertmacro NSIS_HOOK_POSTUNINSTALL\n"
)


def test_appdata_block_shape_check(tmp_path: Path):
    tool = load_tool()
    nsi_dir = tmp_path / "x64"
    nsi_dir.mkdir(parents=True)
    script = nsi_dir / "installer.nsi"
    script.write_text(
        "Section Uninstall\n" + GOOD_HOOK_LINES + "SectionEnd\n",
        encoding="utf-8",
    )
    assert tool.appdata_block_findings(nsi_dir) == []
    script.write_text(
        "Section Uninstall\n"
        + GOOD_HOOK_LINES.replace(
            "SetShellVarContext current",
            "SetShellVarContext current\n    DeleteRegValue HKCU \"x\" \"y\"",
        )
        + "SectionEnd\n",
        encoding="utf-8",
    )
    assert tool.appdata_block_findings(nsi_dir) != []
    # PREUNINSTALL absent fails the check.
    script.write_text(
        "Section Uninstall\n"
        + GOOD_HOOK_LINES.replace(
            "  !insertmacro NSIS_HOOK_PREUNINSTALL\n", ""
        )
        + "SectionEnd\n",
        encoding="utf-8",
    )
    assert tool.appdata_block_findings(nsi_dir) != []
    # PREUNINSTALL moved after the block fails the check.
    script.write_text(
        "Section Uninstall\n"
        + GOOD_APPDATA_BLOCK
        + "  !insertmacro NSIS_HOOK_PREUNINSTALL\n"
        + "  !insertmacro NSIS_HOOK_POSTUNINSTALL\n"
        + "SectionEnd\n",
        encoding="utf-8",
    )
    assert tool.appdata_block_findings(nsi_dir) != []
    # POSTUNINSTALL absent fails the check.
    script.write_text(
        "Section Uninstall\n"
        + GOOD_HOOK_LINES.replace(
            "  !insertmacro NSIS_HOOK_POSTUNINSTALL\n", ""
        )
        + "SectionEnd\n",
        encoding="utf-8",
    )
    assert tool.appdata_block_findings(nsi_dir) != []


def test_debug_override_name_parses_from_core_source():
    tool = load_tool()
    source = (
        REPO_ROOT
        / "crates"
        / "melomae-core"
        / "src"
        / "inference"
        / "system_runtime.rs"
    )
    assert tool.debug_override_env_name(source) == "MELOMAE_VC_RUNTIME_STATE_FILE"


def test_debug_override_scan_finds_ascii_and_utf16(tmp_path: Path):
    tool = load_tool()
    name = "MELOMAE_VC_RUNTIME_STATE_FILE"
    ascii_exe = tmp_path / "a.exe"
    ascii_exe.write_bytes(b"MZ" + name.encode("ascii") + b"\x00")
    utf16_exe = tmp_path / "b.exe"
    utf16_exe.write_bytes(b"MZ" + name.encode("utf-16le") + b"\x00")
    clean_exe = tmp_path / "c.exe"
    clean_exe.write_bytes(b"MZ clean body")
    findings = tool.debug_override_findings(
        [ascii_exe, utf16_exe, clean_exe], name
    )
    assert len(findings) == 2
    assert "a.exe" in findings[0]
    assert "b.exe" in findings[1]


def test_signer_rule_refuses_wrong_subjects():
    import shutil
    import subprocess

    node = shutil.which("node")
    if node is None:
        import pytest

        pytest.skip("no node on PATH")
    script = REPO_ROOT / "tests" / "e2e" / "vc-runtime-proof.mjs"

    def accepted(status: str, subject: str) -> bool:
        run = subprocess.run(
            [node, str(script), "--check-signer", status, subject],
            capture_output=True,
            text=True,
            timeout=60,
        )
        assert run.returncode == 0, run.stderr
        return run.stdout.strip() == "true"

    good = (
        "CN=Microsoft Corporation, O=Microsoft Corporation, "
        "L=Redmond, S=Washington, C=US"
    )
    assert accepted("Valid", good)
    assert not accepted("Valid", "CN=NotMicrosoft Inc")
    assert not accepted("Valid", "CN=Microsoft Partners Ltd")
    assert not accepted("NotSigned", good)


def test_encoded_rustflags_present_is_an_error():
    tool = load_tool()
    message = tool.encoded_rustflags_error({"CARGO_ENCODED_RUSTFLAGS": "-Cfoo"})
    assert message is not None
    assert "CARGO_ENCODED_RUSTFLAGS" in message
    assert tool.encoded_rustflags_error({}) is None


def write_valid_bmp(path: Path, width: int, height: int) -> None:
    import struct

    row = (width * 3 + 3) // 4 * 4
    pixels = b"\x00" * (row * height)
    dib = struct.pack(
        "<IiiHHIIiiII", 40, width, height, 1, 24, 0, len(pixels), 0, 0, 0, 0
    )
    header = struct.pack(
        "<2sIHHI", b"BM", 14 + len(dib) + len(pixels), 0, 0, 14 + len(dib)
    )
    path.write_bytes(header + dib + pixels)


def write_release_asset_tree(
    src_tauri: Path, header_size: tuple[int, int] = (300, 114)
) -> None:
    import json
    import shutil

    (src_tauri / "nsis").mkdir(parents=True)
    (src_tauri / "icons").mkdir(parents=True)
    shutil.copy2(
        REPO_ROOT / "src-tauri" / "icons" / "icon.ico",
        src_tauri / "icons" / "icon.ico",
    )
    write_valid_bmp(src_tauri / "nsis" / "header.bmp", *header_size)
    write_valid_bmp(src_tauri / "nsis" / "sidebar.bmp", 328, 628)
    (src_tauri / "tauri.windows.conf.json").write_text(
        json.dumps(
            {
                "bundle": {
                    "windows": {
                        "nsis": {
                            "installerIcon": "icons/icon.ico",
                            "uninstallerIcon": "icons/icon.ico",
                            "headerImage": "nsis/header.bmp",
                            "uninstallerHeaderImage": "nsis/header.bmp",
                            "sidebarImage": "nsis/sidebar.bmp",
                        }
                    }
                }
            }
        ),
        encoding="utf-8",
    )


def run_release_main_with_bad_assets(
    tmp_path: Path,
    monkeypatch,
    capsys,
    *,
    header_size: tuple[int, int] = (300, 114),
    remove_header: bool = False,
) -> tuple[int, str]:
    import os

    import pytest

    if os.name != "nt":
        pytest.skip("release_windows.py runs on Windows only")
    tool = load_tool()
    src_tauri = tmp_path / "src-tauri"
    write_release_asset_tree(src_tauri, header_size)
    if remove_header:
        (src_tauri / "nsis" / "header.bmp").unlink()
    (tmp_path / "tools").mkdir()
    monkeypatch.setattr(tool, "__file__", str(tmp_path / "tools" / "release_windows.py"))

    def fail_run_step(*_args, **_kwargs):
        raise AssertionError("release build step must not run")

    monkeypatch.setattr(tool, "run_step", fail_run_step)
    code = tool.main(["--target-dir", str(tmp_path / "target")])
    out = capsys.readouterr().out
    return code, out


def test_release_main_reports_absent_installer_image(tmp_path: Path, monkeypatch, capsys):
    code, out = run_release_main_with_bad_assets(
        tmp_path, monkeypatch, capsys, remove_header=True
    )
    assert code == 1
    assert "headerImage: file nsis/header.bmp does not exist" in out


def test_release_main_reports_wrong_installer_image_size(
    tmp_path: Path, monkeypatch, capsys
):
    code, out = run_release_main_with_bad_assets(
        tmp_path, monkeypatch, capsys, header_size=(200, 114)
    )
    assert code == 1
    assert (
        "headerImage: nsis/header.bmp dimensions 200x114 do not match aspect ratio 150:57"
        in out
    )
