"""Tests for the installer content check (ticket 27).

The check reads the built installer and its extracted payload. It
fails when the installer is over the size budget. It fails when a
listed file is missing from the payload. It fails when an unlisted
file is present. It fails when the hash of the model or a runtime
library differs from its pin. It fails when the installer manifest
asks for administrator rights.

These tests plant fake payloads in a temporary folder. They also
read the bundle configuration, so the resource list and the check
cannot drift apart.
"""

from __future__ import annotations

import hashlib
import importlib.util
import json
import os
import subprocess
import sys
from pathlib import Path

import pytest

REPO_ROOT = Path(__file__).resolve().parents[2]
SCRIPT = Path(__file__).resolve().parents[1] / "check_installer.py"
NO_NVIDIA_SCRIPT = Path(__file__).resolve().parents[1] / "check_no_nvidia.py"


def load_module(name: str, script: Path):
    spec = importlib.util.spec_from_file_location(name, script)
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    spec.loader.exec_module(module)
    return module


def load_checker():
    return load_module("check_installer", SCRIPT)


def bundle_conf(name: str) -> dict:
    path = REPO_ROOT / "src-tauri" / name
    return json.loads(path.read_text(encoding="utf-8"))


def resource_targets(conf: dict) -> set[str]:
    resources = conf["bundle"]["resources"]
    assert isinstance(resources, dict)
    return set(resources.values())


def test_windows_config_bundles_the_checker_list():
    checker = load_checker()
    conf = bundle_conf("tauri.windows.conf.json")
    listed = set(checker.PAYLOAD_FILES) - {"melomae.exe", "uninstall.exe"}
    assert resource_targets(conf) == listed


def test_windows_config_ships_no_vc_runtime():
    conf = bundle_conf("tauri.windows.conf.json")
    assert not conf["bundle"]["windows"].get("bundleVCRuntime", False)


def test_windows_config_uses_nsis_per_user_and_the_bootstrapper():
    conf = bundle_conf("tauri.windows.conf.json")
    bundle = conf["bundle"]
    assert bundle["targets"] == ["nsis"]
    assert bundle["windows"]["webviewInstallMode"]["type"] == "downloadBootstrapper"
    assert bundle["windows"]["nsis"]["installMode"] == "currentUser"
    assert bundle["windows"]["nsis"]["installerHooks"] == "nsis/uninstall-hooks.nsh"


def test_linux_config_targets_appimage_and_deb():
    conf = bundle_conf("tauri.linux.conf.json")
    assert conf["bundle"]["targets"] == ["appimage", "deb"]
    targets = resource_targets(conf)
    assert "apollo.onnx" in targets
    assert "THIRD_PARTY_NOTICES.md" in targets
    assert "models/NOTICE.md" in targets
    assert "LICENSE-EXCEPTIONS" in targets
    assert "LICENSE" in targets
    assert any(name.startswith("libonnxruntime.so") for name in targets)


EXACT_UNINSTALL_PATHS = (
    "$APPDATA\\io.github.whitelicorice.melomae\\resume",
    "$LOCALAPPDATA\\io.github.whitelicorice.melomae\\v1.31.1-cuda12",
    "$LOCALAPPDATA\\io.github.whitelicorice.melomae\\downloads\\v1.31.1-cuda12",
    "$APPDATA\\io.github.whitelicorice.melomae",
    "$LOCALAPPDATA\\io.github.whitelicorice.melomae",
)


def repo_text(relative: str) -> str:
    return (REPO_ROOT / relative).read_text(encoding="utf-8")


def test_uninstall_hook_pins_exact_folder_paths():
    hook = repo_text("src-tauri/nsis/uninstall-hooks.nsh")
    for exact in EXACT_UNINSTALL_PATHS:
        assert exact in hook
    assert "$UpdateMode" in hook
    assert "RMDir /r" not in hook
    for line in hook.splitlines():
        text = line.strip()
        if text.startswith("!insertmacro MelomaeRemoveExactFolder"):
            assert any(exact in text for exact in EXACT_UNINSTALL_PATHS), text


def find_makensis() -> Path | None:
    folder = Path(os.environ.get("LOCALAPPDATA", "")) / "tauri"
    return next(iter(sorted(folder.glob("NSIS*/makensis.exe"))), None)


def run_uninstall_hook(tmp_path: Path, delete_app_data: bool) -> None:
    """Compile the real hook as a plain program and run it on test folders."""
    makensis = find_makensis()
    if sys.platform != "win32" or makensis is None:
        pytest.skip("NSIS of the Tauri bundler is not on this computer")
    hook = repo_text("src-tauri/nsis/uninstall-hooks.nsh")
    hook = hook.replace("Function un.", "Function ").replace("Call un.", "Call ")
    hook = hook.replace("$LOCALAPPDATA", "$TestLocal").replace("$APPDATA", "$TestRoaming")
    assert "APPDATA\\" not in hook
    (tmp_path / "hook.nsh").write_text(hook, encoding="utf-8")
    (tmp_path / "probe.nsi").write_text(
        "\n".join(
            [
                "Unicode true",
                "RequestExecutionLevel user",
                "SilentInstall silent",
                f'OutFile "{tmp_path / "probe.exe"}"',
                f'InstallDir "{tmp_path / "program"}"',
                "!include LogicLib.nsh",
                '!define MANUKEY "Software\\melomae-hook-test"',
                '!define MANUPRODUCTKEY "Software\\melomae-hook-test\\app"',
                "Var TestLocal",
                "Var TestRoaming",
                "Var UpdateMode",
                "Var DeleteAppDataCheckboxState",
                '!include "hook.nsh"',
                "Section",
                f'  StrCpy $TestLocal "{tmp_path / "local"}"',
                f'  StrCpy $TestRoaming "{tmp_path / "roaming"}"',
                '  StrCpy $UpdateMode "0"',
                f'  StrCpy $DeleteAppDataCheckboxState "{int(delete_app_data)}"',
                "  !insertmacro NSIS_HOOK_PREUNINSTALL",
                "  !insertmacro NSIS_HOOK_POSTUNINSTALL",
                "SectionEnd",
            ]
        ),
        encoding="utf-8",
    )
    subprocess.run(
        [str(makensis), "/V2", str(tmp_path / "probe.nsi")], check=True, timeout=60
    )
    subprocess.run([str(tmp_path / "probe.exe")], check=True, timeout=60)


APP_FOLDER = "io.github.whitelicorice.melomae"


def make_file(path: Path) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("data", encoding="utf-8")
    return path


def make_junction(link: Path, target: Path) -> None:
    link.parent.mkdir(parents=True, exist_ok=True)
    subprocess.run(
        ["cmd", "/c", "mklink", "/J", str(link), str(target)],
        check=True,
        capture_output=True,
        timeout=30,
    )


def test_hook_removes_only_its_own_folders(tmp_path: Path):
    local = tmp_path / "local" / APP_FOLDER
    roaming = tmp_path / "roaming" / APP_FOLDER
    gone = [
        make_file(local / "v1.31.1-cuda12" / "lib" / "a.dll"),
        make_file(local / "downloads" / "v1.31.1-cuda12" / "a.zip"),
        make_file(roaming / "resume" / "job" / "part.bin"),
    ]
    kept = [make_file(roaming / "melomae.db"), make_file(local / "logs" / "a.log")]
    run_uninstall_hook(tmp_path, delete_app_data=False)
    assert not [path for path in gone if path.exists()]
    assert all(path.exists() for path in kept)


@pytest.mark.parametrize("delete_app_data", [False, True])
def test_hook_never_follows_a_linked_app_folder(tmp_path: Path, delete_app_data: bool):
    kept = [
        make_file(tmp_path / "mine" / "resume" / "cv.txt"),
        make_file(tmp_path / "other" / "v1.31.1-cuda12" / "b.txt"),
        make_file(tmp_path / "other" / "downloads" / "v1.31.1-cuda12" / "c.txt"),
    ]
    if sys.platform != "win32":
        pytest.skip("a junction exists on Windows only")
    make_junction(tmp_path / "roaming" / APP_FOLDER, tmp_path / "mine")
    make_junction(tmp_path / "local" / APP_FOLDER, tmp_path / "other")
    run_uninstall_hook(tmp_path, delete_app_data)
    assert [path for path in kept if not path.exists()] == []
    assert (tmp_path / "roaming" / APP_FOLDER).exists() != delete_app_data


def test_hook_never_follows_a_linked_downloads_folder(tmp_path: Path):
    kept = make_file(tmp_path / "other" / "v1.31.1-cuda12" / "c.txt")
    if sys.platform != "win32":
        pytest.skip("a junction exists on Windows only")
    make_junction(tmp_path / "local" / APP_FOLDER / "downloads", tmp_path / "other")
    run_uninstall_hook(tmp_path, delete_app_data=False)
    assert kept.exists()


def test_hook_does_nothing_without_the_app_data_variables():
    hook = repo_text("src-tauri/nsis/uninstall-hooks.nsh")
    body = hook[hook.index("!macro NSIS_HOOK_POSTUNINSTALL") :]
    guards = {"$LOCALAPPDATA": 0, "$APPDATA": 0}
    open_guard = None
    for line in body.splitlines():
        text = line.strip()
        for name in guards:
            if text == f'${{If}} {name} != ""':
                open_guard = name
                guards[name] += 1
        if text.startswith("!insertmacro Melomae"):
            assert open_guard is not None and f" {open_guard}\\" in text, text
    assert guards == {"$LOCALAPPDATA": 2, "$APPDATA": 2}


def test_hook_removes_no_resume_temp_folder():
    hook = repo_text("src-tauri/nsis/uninstall-hooks.nsh")
    assert "$TEMP\\melomae-resume" not in hook


def test_cuda_tag_matches_the_download_code():
    core = repo_text("crates/melomae-core/src/cuda_download.rs")
    assert '"v1.31.1-cuda12"' in core
    hook = repo_text("src-tauri/nsis/uninstall-hooks.nsh")
    assert "v1.31.1-cuda12" in hook


def test_hook_folder_root_matches_the_app_identifier():
    conf = json.loads(repo_text("src-tauri/tauri.conf.json"))
    hook = repo_text("src-tauri/nsis/uninstall-hooks.nsh")
    for exact in EXACT_UNINSTALL_PATHS:
        assert conf["identifier"] in exact
    assert conf["identifier"] in hook


def test_no_listed_file_matches_the_nvidia_name_rule():
    checker = load_checker()
    no_nvidia = load_module("check_no_nvidia", NO_NVIDIA_SCRIPT)
    for relative in checker.PAYLOAD_FILES:
        assert not no_nvidia.name_hit(Path(relative)), relative


def make_payload(root: Path, checker) -> dict[str, bytes]:
    bodies: dict[str, bytes] = {}
    for relative in checker.PAYLOAD_FILES:
        body = f"fake {relative}\n".encode()
        bodies[relative] = body
        target = root / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(body)
    return bodies


def pin_payload_hashes(root: Path, checker, bodies: dict[str, bytes]) -> None:
    checker.MODEL_SHA256 = hashlib.sha256(bodies["apollo.onnx"]).hexdigest()
    checker.ONNX_SHA256 = hashlib.sha256(bodies["onnxruntime.dll"]).hexdigest()
    checker.ONNX_SHARED_SHA256 = hashlib.sha256(
        bodies["onnxruntime_providers_shared.dll"]
    ).hexdigest()


def test_clean_payload_passes(tmp_path: Path):
    checker = load_checker()
    bodies = make_payload(tmp_path, checker)
    pin_payload_hashes(tmp_path, checker, bodies)
    assert checker.payload_findings(tmp_path) == []


def test_missing_file_fails(tmp_path: Path):
    checker = load_checker()
    bodies = make_payload(tmp_path, checker)
    pin_payload_hashes(tmp_path, checker, bodies)
    (tmp_path / "apollo.onnx").unlink()
    findings = checker.payload_findings(tmp_path)
    assert any("apollo.onnx" in item and "missing" in item for item in findings)


def test_unlisted_file_fails(tmp_path: Path):
    checker = load_checker()
    bodies = make_payload(tmp_path, checker)
    pin_payload_hashes(tmp_path, checker, bodies)
    (tmp_path / "extra.txt").write_text("extra")
    findings = checker.payload_findings(tmp_path)
    assert any("extra.txt" in item and "unlisted" in item for item in findings)


def test_wrong_model_hash_fails(tmp_path: Path):
    checker = load_checker()
    bodies = make_payload(tmp_path, checker)
    pin_payload_hashes(tmp_path, checker, bodies)
    (tmp_path / "apollo.onnx").write_bytes(b"changed")
    findings = checker.payload_findings(tmp_path)
    assert any("apollo.onnx" in item and "hash" in item for item in findings)


def test_wrong_library_hash_fails(tmp_path: Path):
    checker = load_checker()
    bodies = make_payload(tmp_path, checker)
    pin_payload_hashes(tmp_path, checker, bodies)
    (tmp_path / "onnxruntime.dll").write_bytes(b"changed")
    findings = checker.payload_findings(tmp_path)
    assert any("onnxruntime.dll" in item and "hash" in item for item in findings)


def manifest_bytes(level: str, encoding: str) -> bytes:
    text = (
        '<requestedExecutionLevel level="'
        + level
        + '" uiAccess="false"/>'
    )
    return text.encode(encoding)


def test_execution_level_reads_utf16_and_utf8():
    checker = load_checker()
    assert checker.execution_level(manifest_bytes("user", "utf-16le")) == "user"
    assert checker.execution_level(manifest_bytes("highestAvailable", "utf-8")) == (
        "highestavailable"
    )
    assert checker.execution_level(b"no manifest here") is None


def test_oversize_installer_fails(tmp_path: Path):
    checker = load_checker()
    payload = tmp_path / "payload"
    bodies = make_payload(payload, checker)
    pin_payload_hashes(payload, checker, bodies)
    installer = tmp_path / "Melomae_0.1.0_x64-setup.exe"
    installer.write_bytes(manifest_bytes("user", "utf-16le") + b"x" * 64)
    findings = checker.installer_findings(installer, payload, max_bytes=16)
    assert any("size" in item for item in findings)


def test_admin_manifest_fails(tmp_path: Path):
    checker = load_checker()
    payload = tmp_path / "payload"
    bodies = make_payload(payload, checker)
    pin_payload_hashes(payload, checker, bodies)
    installer = tmp_path / "Melomae_0.1.0_x64-setup.exe"
    installer.write_bytes(manifest_bytes("requireAdministrator", "utf-16le"))
    findings = checker.installer_findings(installer, payload)
    assert any("requestedExecutionLevel" in item for item in findings)


def test_user_manifest_and_size_pass(tmp_path: Path):
    checker = load_checker()
    payload = tmp_path / "payload"
    bodies = make_payload(payload, checker)
    pin_payload_hashes(payload, checker, bodies)
    installer = tmp_path / "Melomae_0.1.0_x64-setup.exe"
    installer.write_bytes(manifest_bytes("user", "utf-8"))
    assert checker.installer_findings(installer, payload) == []


def test_asinvoker_manifest_passes(tmp_path: Path):
    checker = load_checker()
    payload = tmp_path / "payload"
    bodies = make_payload(payload, checker)
    pin_payload_hashes(payload, checker, bodies)
    installer = tmp_path / "Melomae_0.1.0_x64-setup.exe"
    installer.write_bytes(manifest_bytes("asInvoker", "utf-16le"))
    assert checker.installer_findings(installer, payload) == []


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


def test_no_vc_runtime_file_stands_in_the_payload_list():
    checker = load_checker()
    for name in FORBIDDEN_VC_RUNTIME_FILES:
        assert name not in checker.PAYLOAD_FILES


def test_vc_runtime_file_in_payload_fails(tmp_path: Path):
    checker = load_checker()
    bodies = make_payload(tmp_path, checker)
    pin_payload_hashes(tmp_path, checker, bodies)
    (tmp_path / "msvcp140.dll").write_bytes(b"fake runtime")
    findings = checker.payload_findings(tmp_path)
    assert any("Visual C++" in item for item in findings)


def test_vc_runtime_name_uppercase_in_subfolder_fails(tmp_path: Path):
    checker = load_checker()
    bodies = make_payload(tmp_path, checker)
    pin_payload_hashes(tmp_path, checker, bodies)
    sub = tmp_path / "sub"
    sub.mkdir()
    (sub / "MSVCP140.DLL").write_bytes(b"fake runtime")
    findings = checker.payload_findings(tmp_path)
    assert any("Visual C++" in item for item in findings)


def test_vc_runtime_text_in_a_text_file_fails(tmp_path: Path):
    checker = load_checker()
    bodies = make_payload(tmp_path, checker)
    pin_payload_hashes(tmp_path, checker, bodies)
    marker = "VC WinRT core library".encode("utf-16le")
    (tmp_path / "LICENSE").write_bytes(b"MZ" + marker + b"\x00")
    findings = checker.payload_findings(tmp_path)
    assert any("Visual C++" in item for item in findings)


def test_other_runtime_text_alone_passes(tmp_path: Path):
    checker = load_checker()
    bodies = make_payload(tmp_path, checker)
    pin_payload_hashes(tmp_path, checker, bodies)
    marker = "C/C++ Runtime Library".encode("utf-16le")
    (tmp_path / "LICENSE").write_bytes(b"MZ" + marker + b"\x00")
    assert checker.payload_findings(tmp_path) == []


def test_vc_runtime_product_text_in_payload_fails(tmp_path: Path):
    checker = load_checker()
    bodies = make_payload(tmp_path, checker)
    pin_payload_hashes(tmp_path, checker, bodies)
    marker = "Microsoft\u00ae C Runtime Library".encode("utf-16le")
    (tmp_path / "melomae.exe").write_bytes(b"MZ" + marker + b"\x00")
    findings = checker.payload_findings(tmp_path)
    assert any("Visual C++" in item for item in findings)


def test_hook_keeps_files_for_an_installer_started_uninstall():
    hook = repo_text("src-tauri/nsis/uninstall-hooks.nsh")
    assert "$EXEDIR" in hook
    assert "$INSTDIR" in hook
    assert "MelomaeKeepFiles" in hook
    assert 'StrCpy $MelomaeKeepFiles "1"' in hook


def test_hook_enumerates_and_skips_reparse_entries():
    hook = repo_text("src-tauri/nsis/uninstall-hooks.nsh")
    assert "FindFirst" in hook
    assert "GetFileAttributesW" in hook
    assert "1024" in hook
    assert "RMDir /r" not in hook


def test_execution_level_decoy_fails(tmp_path: Path):
    checker = load_checker()
    payload = tmp_path / "payload"
    bodies = make_payload(payload, checker)
    pin_payload_hashes(payload, checker, bodies)
    installer = tmp_path / "Melomae_0.1.0_x64-setup.exe"
    decoy = manifest_bytes("user", "utf-8") + manifest_bytes(
        "requireAdministrator", "utf-16le"
    )
    installer.write_bytes(decoy)
    findings = checker.installer_findings(installer, payload)
    assert any("exactly one" in item for item in findings)
    assert len(checker.execution_levels(decoy)) == 2


def make_pe(imports: list[str]) -> bytes:
    """A minimal PE32 file with one import descriptor per name."""
    import struct

    dos = bytearray(0x80)
    dos[0:2] = b"MZ"
    struct.pack_into("<I", dos, 0x3C, 0x80)
    coff = struct.pack("<HHIIIHH", 0x14C, 1, 0, 0, 0, 96 + 8 * 16, 0)
    offset = 0x200
    name_offsets = []
    cursor = offset + 20 * (len(imports) + 1)
    for name in imports:
        name_offsets.append(cursor)
        cursor += len(name) + 1
    descriptors = bytearray()
    for name_offset in name_offsets:
        descriptors += struct.pack("<IIIII", 0, 0, 0, name_offset, 0)
    descriptors += b"\x00" * 20
    optional = bytearray(96 + 8 * 16)
    struct.pack_into("<H", optional, 0, 0x10B)
    struct.pack_into("<II", optional, 96 + 8, offset, 20 * (len(imports) + 1))
    section = struct.pack(
        "<8sIIIIIIHHI",
        b".idata\x00\x00",
        cursor - offset,
        offset,
        cursor - offset,
        offset,
        0,
        0,
        0,
        0,
        0x40000040,
    )
    headers = bytes(dos) + b"PE\x00\x00" + coff + bytes(optional) + section
    body = headers.ljust(offset, b"\x00") + bytes(descriptors)
    for name in imports:
        body += name.encode("ascii") + b"\x00"
    return body.ljust(0x300, b"\x00")


def test_parse_imports_reads_a_minimal_pe():
    checker = load_checker()
    data = make_pe(["KERNEL32.dll", "MSVCP140.dll"])
    assert checker.parse_imports(data) == ["KERNEL32.dll", "MSVCP140.dll"]


def test_import_scan_finds_a_missing_dll(tmp_path: Path):
    checker = load_checker()
    bodies = make_payload(tmp_path, checker)
    pin_payload_hashes(tmp_path, checker, bodies)
    (tmp_path / "melomae.exe").write_bytes(make_pe(["CONCRT140.dll"]))
    findings = checker.payload_findings(tmp_path)
    assert any("concrt140.dll" in item.lower() and "import" in item for item in findings)


FOUR_SYSTEM_VC_NAMES = (
    "MSVCP140.dll",
    "MSVCP140_1.dll",
    "VCRUNTIME140.dll",
    "VCRUNTIME140_1.dll",
)


def test_onnx_runtime_may_import_the_four_system_vc_names(tmp_path: Path):
    checker = load_checker()
    bodies = make_payload(tmp_path, checker)
    pin_payload_hashes(tmp_path, checker, bodies)
    (tmp_path / "onnxruntime.dll").write_bytes(
        make_pe(list(FOUR_SYSTEM_VC_NAMES))
    )
    checker.ONNX_SHA256 = hashlib.sha256(
        (tmp_path / "onnxruntime.dll").read_bytes()
    ).hexdigest()
    assert checker.payload_findings(tmp_path) == []


def test_melomae_exe_import_of_a_system_vc_name_fails(tmp_path: Path):
    checker = load_checker()
    for name in FOUR_SYSTEM_VC_NAMES:
        bodies = make_payload(tmp_path, checker)
        pin_payload_hashes(tmp_path, checker, bodies)
        (tmp_path / "melomae.exe").write_bytes(make_pe([name]))
        findings = checker.payload_findings(tmp_path)
        assert any(
            "melomae.exe" in item
            and "Visual C++ runtime DLL" in item
            and name.lower() in item.lower()
            for item in findings
        ), name


def test_import_scan_accepts_system_dlls(tmp_path: Path):
    checker = load_checker()
    bodies = make_payload(tmp_path, checker)
    pin_payload_hashes(tmp_path, checker, bodies)
    (tmp_path / "melomae.exe").write_bytes(
        make_pe(["KERNEL32.dll", "api-ms-win-core-file-l1-1-0.dll"])
    )
    assert checker.payload_findings(tmp_path) == []


def test_machine_path_in_the_exe_fails(tmp_path: Path):
    checker = load_checker()
    bodies = make_payload(tmp_path, checker)
    pin_payload_hashes(tmp_path, checker, bodies)
    home = str(Path.home())
    (tmp_path / "melomae.exe").write_bytes(b"MZ" + home.encode("utf-8") + b"\x00")
    findings = checker.payload_findings(tmp_path)
    assert any("user folder" in item for item in findings)


def test_reinstall_page_shape():
    nsi_dir = os.environ.get("MELOMAE_NSI_DIR")
    if not nsi_dir:
        pytest.skip("MELOMAE_NSI_DIR not set; the release tool sets it")
    page = Path(nsi_dir) / "pages" / "reinstall.nsh"
    text = page.read_text(encoding="utf-8", errors="ignore")
    assert "_?=$PreviousInstallDir" in text
    update_lines = [line for line in text.splitlines() if "/UPDATE" in line]
    assert update_lines and all("$UpdateMode" in line for line in update_lines)


def test_checksum_file_holds_hash_and_name(tmp_path: Path):
    checker = load_checker()
    installer = tmp_path / "Melomae_0.1.0_x64-setup.exe"
    installer.write_bytes(b"installer bodies")
    written = checker.write_checksum(installer)
    assert written.name == "Melomae_0.1.0_x64-setup.exe.sha256"
    text = written.read_text(encoding="utf-8")
    digest = hashlib.sha256(b"installer bodies").hexdigest()
    assert text == f"{digest}  Melomae_0.1.0_x64-setup.exe\n"
    assert b"\r" not in written.read_bytes(), "sha256sum -c on Linux reads a CR as part of the name"


def hook_code_lines() -> list[str]:
    """Executable hook lines with full-line comments stripped."""
    lines = []
    for line in repo_text("src-tauri/nsis/uninstall-hooks.nsh").splitlines():
        if line.lstrip().startswith(";"):
            continue
        lines.append(line.strip())
    return lines


def test_hook_keep_decision_lines_are_pinned():
    lines = hook_code_lines()
    assert 'StrCpy $MelomaeKeepFiles "1"' in lines
    assert lines.count('StrCpy $MelomaeKeepFiles "0"') == 1


def test_hook_reparse_mask_line_is_pinned():
    lines = hook_code_lines()
    assert "IntOp $4 $3 & 1024" in lines


def test_hook_preuninstall_saves_and_clears_the_checkbox_state():
    lines = hook_code_lines()
    assert "!macro NSIS_HOOK_PREUNINSTALL" in lines
    assert "StrCpy $MelomaeDeleteAppData $DeleteAppDataCheckboxState" in lines
    assert 'StrCpy $DeleteAppDataCheckboxState "0"' in lines


def test_hook_delete_app_data_block_guards_the_update_mode():
    lines = hook_code_lines()
    assert "${If} $MelomaeDeleteAppData = 1" in lines
    assert "${AndIf} $UpdateMode <> 1" in lines


def test_hook_removes_a_reparse_entry_itself():
    lines = hook_code_lines()
    assert 'RMDir "$R0\\$R2"' in lines
    assert 'RMDir "${path}"' in lines


def test_hook_has_no_lowercase_helper():
    code = "\n".join(hook_code_lines())
    assert "MelomaeLower" not in code
    assert code.count("${If} $R0 != $R1") == 1


def test_model_pin_matches_the_sha_file():
    checker = load_checker()
    pinned = (REPO_ROOT / "models" / "apollo.onnx.sha256").read_text(
        encoding="utf-8"
    ).split()[0]
    assert checker.MODEL_SHA256 == pinned


def test_onnx_pins_match_the_fetched_cache():
    checker = load_checker()
    fetch = load_module("fetch_onnxruntime", REPO_ROOT / "tools" / "fetch_onnxruntime.py")
    tag_dir = fetch.TAG_DIR
    main_lib = fetch.library(tag_dir)
    if main_lib is None or not fetch.is_complete(tag_dir):
        pytest.skip("no complete ONNX Runtime cache in this checkout")
    if main_lib.name != "onnxruntime.dll":
        pytest.skip(
            "the Windows ONNX Runtime archive is not in this cache; "
            "the shared provider DLL is a Windows-only payload file"
        )
    shared_lib = main_lib.parent / "onnxruntime_providers_shared.dll"
    assert shared_lib.is_file()
    assert hash_text(main_lib) == checker.ONNX_SHA256
    assert hash_text(shared_lib) == checker.ONNX_SHARED_SHA256


def hash_text(path: Path) -> str:
    digest = hashlib.sha256()
    digest.update(path.read_bytes())
    return digest.hexdigest()


def test_installer_at_the_size_limit_passes(tmp_path: Path):
    checker = load_checker()
    payload = tmp_path / "payload"
    bodies = make_payload(payload, checker)
    pin_payload_hashes(payload, checker, bodies)
    installer = tmp_path / "Melomae_0.1.0_x64-setup.exe"
    head = manifest_bytes("user", "utf-8")
    limit = 1024
    installer.write_bytes(head + b"x" * (limit - len(head)))
    assert installer.stat().st_size == limit
    assert checker.installer_findings(installer, payload, max_bytes=limit) == []


def make_pe_delay(names: list[str]) -> bytes:
    """A minimal PE32 file with a delay-load directory of given names."""
    import struct

    dos = bytearray(0x80)
    dos[0:2] = b"MZ"
    struct.pack_into("<I", dos, 0x3C, 0x80)
    coff = struct.pack("<HHIIIHH", 0x14C, 1, 0, 0, 0, 96 + 8 * 16, 0)
    offset = 0x200
    cursor = offset + 32 * (len(names) + 1)
    name_offsets = []
    for name in names:
        name_offsets.append(cursor)
        cursor += len(name) + 1
    descriptors = bytearray()
    for name_offset in name_offsets:
        descriptors += struct.pack("<IIIIIIII", 0, name_offset, 0, 0, 0, 0, 0, 0)
    descriptors += b"\x00" * 32
    optional = bytearray(96 + 8 * 16)
    struct.pack_into("<H", optional, 0, 0x10B)
    struct.pack_into("<II", optional, 96 + 8 * 13, offset, 32 * (len(names) + 1))
    section = struct.pack(
        "<8sIIIIIIHHI",
        b".idata\x00\x00",
        cursor - offset,
        offset,
        cursor - offset,
        offset,
        0,
        0,
        0,
        0,
        0x40000040,
    )
    headers = bytes(dos) + b"PE\x00\x00" + coff + bytes(optional) + section
    body = headers.ljust(offset, b"\x00") + bytes(descriptors)
    for name in names:
        body += name.encode("ascii") + b"\x00"
    return body.ljust(0x300, b"\x00")


def test_parse_imports_finds_delay_loaded_dlls():
    checker = load_checker()
    data = make_pe_delay(["SHELL32.dll"])
    assert checker.parse_imports(data) == ["SHELL32.dll"]


def test_wrong_shared_library_hash_fails(tmp_path: Path):
    checker = load_checker()
    bodies = make_payload(tmp_path, checker)
    pin_payload_hashes(tmp_path, checker, bodies)
    (tmp_path / "onnxruntime_providers_shared.dll").write_bytes(b"changed")
    findings = checker.payload_findings(tmp_path)
    assert any(
        "onnxruntime_providers_shared.dll" in item and "hash" in item
        for item in findings
    )


def test_runtime_loaded_onnxruntime_name_is_in_the_payload(tmp_path: Path):
    checker = load_checker()
    assert "onnxruntime.dll" in checker.PAYLOAD_FILES
    assert '"onnxruntime.dll"' in repo_text("src-tauri/src/bridge/mod.rs")
    bodies = make_payload(tmp_path, checker)
    pin_payload_hashes(tmp_path, checker, bodies)
    (tmp_path / "onnxruntime.dll").unlink()
    findings = checker.payload_findings(tmp_path)
    assert any("onnxruntime.dll" in item and "missing" in item for item in findings)


def test_machine_path_needles_cover_the_repo_root(monkeypatch):
    checker = load_checker()
    needles = checker.machine_path_needles()
    assert str(REPO_ROOT).encode("utf-16le") in needles
    assert str(REPO_ROOT).encode("utf-8") in needles
    monkeypatch.setenv("CARGO_HOME", r"C:\custom-cargo-home")
    needles = checker.machine_path_needles()
    assert r"C:\custom-cargo-home".encode("utf-16le") in needles


def test_windows_config_sets_installer_icons_and_images():
    conf = bundle_conf("tauri.windows.conf.json")
    nsis = conf["bundle"]["windows"]["nsis"]
    assert nsis.get("installerIcon") == "icons/icon.ico"
    assert nsis.get("uninstallerIcon") == "icons/icon.ico"
    assert nsis.get("headerImage") == "nsis/header.bmp"
    assert nsis.get("uninstallerHeaderImage") == "nsis/header.bmp"
    assert nsis.get("sidebarImage") == "nsis/sidebar.bmp"


def test_installer_assets_pass_checker():
    checker = load_checker()
    assert checker.installer_asset_findings(REPO_ROOT / "src-tauri") == []


def test_installer_asset_checker_catches_bad_bmp_and_missing_icon_size(tmp_path: Path):
    import struct

    checker = load_checker()
    nsis_dir = tmp_path / "nsis"
    icons_dir = tmp_path / "icons"
    nsis_dir.mkdir()
    icons_dir.mkdir()
    # Write a 1x1 32-bit BMP (wrong depth and wrong aspect ratio)
    pixel_data = b"\x00\x00\x00\xff"
    dib = struct.pack("<IIIHHIIIIII", 40, 1, 1, 1, 32, 0, len(pixel_data), 0, 0, 0, 0)
    hdr = struct.pack("<2sIHHI", b"BM", 14 + len(dib) + len(pixel_data), 0, 0, 14 + len(dib))
    (nsis_dir / "header.bmp").write_bytes(hdr + dib + pixel_data)
    (nsis_dir / "sidebar.bmp").write_bytes(b"not a bmp")
    # Write a minimal ICO holding only 16x16
    ico_hdr = struct.pack("<HHH", 0, 1, 1)
    ico_entry = struct.pack("<BBBBHHII", 16, 16, 0, 0, 1, 32, 4, 22)
    (icons_dir / "icon.ico").write_bytes(ico_hdr + ico_entry + b"\x89PNG")
    (tmp_path / "tauri.windows.conf.json").write_text(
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
    findings = checker.installer_asset_findings(tmp_path)
    assert any("icon.ico" in item and "256" in item for item in findings)
    assert any("header.bmp" in item and "24-bit" in item for item in findings)
    assert any("header.bmp" in item and "aspect" in item for item in findings)
    assert any("sidebar.bmp" in item and "BMP" in item for item in findings)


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


def write_installer_asset_tree(
    src_tauri: Path, header_size: tuple[int, int] = (300, 114)
) -> None:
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


def main_fixture(
    tmp_path: Path, checker, header_size: tuple[int, int] = (300, 114)
) -> tuple[Path, Path, Path]:
    payload = tmp_path / "payload"
    bodies = make_payload(payload, checker)
    pin_payload_hashes(payload, checker, bodies)
    installer = tmp_path / "Melomae_0.1.0_x64-setup.exe"
    installer.write_bytes(manifest_bytes("user", "utf-8"))
    fake_root = tmp_path / "repo"
    write_installer_asset_tree(fake_root / "src-tauri", header_size)
    (fake_root / "tools").mkdir()
    return installer, payload, fake_root / "tools" / "check_installer.py"


def test_main_reports_absent_installer_image(tmp_path: Path, monkeypatch, capsys):
    checker = load_checker()
    installer, payload, script = main_fixture(tmp_path, checker)
    (tmp_path / "repo" / "src-tauri" / "nsis" / "header.bmp").unlink()
    monkeypatch.setattr(checker, "__file__", str(script))
    assert checker.main([str(installer), str(payload)]) == 1
    out = capsys.readouterr().out
    assert "headerImage: file nsis/header.bmp does not exist" in out


def test_main_reports_wrong_installer_image_size(tmp_path: Path, monkeypatch, capsys):
    checker = load_checker()
    installer, payload, script = main_fixture(tmp_path, checker, header_size=(200, 114))
    monkeypatch.setattr(checker, "__file__", str(script))
    assert checker.main([str(installer), str(payload)]) == 1
    out = capsys.readouterr().out
    assert (
        "headerImage: nsis/header.bmp dimensions 200x114 do not match aspect ratio 150:57"
        in out
    )


def test_uninstall_hooks_set_matching_modern_ui_colors():
    lines = hook_code_lines()
    assert '!define MUI_BGCOLOR "F4F1EC"' in lines
    assert '!define MUI_TEXTCOLOR "1C1A17"' in lines
    assert "!define MUI_HEADERIMAGE_RIGHT" in lines
