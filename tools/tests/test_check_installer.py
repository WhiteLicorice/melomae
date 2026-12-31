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
from pathlib import Path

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
    "$TEMP\\melomae-resume",
)


def repo_text(relative: str) -> str:
    return (REPO_ROOT / relative).read_text(encoding="utf-8")


def test_uninstall_hook_pins_exact_folder_paths():
    hook = repo_text("src-tauri/nsis/uninstall-hooks.nsh")
    for exact in EXACT_UNINSTALL_PATHS:
        assert exact in hook
    assert "$UpdateMode" in hook
    for line in hook.splitlines():
        text = line.strip()
        if "RMDir /r" in text:
            assert text == 'RMDir /r "${path}"', text
    for line in hook.splitlines():
        text = line.strip()
        if text.startswith("!insertmacro MelomaeRemoveExactFolder"):
            assert any(exact in text for exact in EXACT_UNINSTALL_PATHS), text


def test_temp_resume_folder_name_matches_the_cli_code():
    cli = repo_text("crates/melomae-cli/src/restore.rs")
    assert 'join("melomae-resume")' in cli
    hook = repo_text("src-tauri/nsis/uninstall-hooks.nsh")
    assert "$TEMP\\melomae-resume" in hook


def test_cuda_tag_matches_the_download_code():
    core = repo_text("crates/melomae-core/src/cuda_download.rs")
    assert '"v1.31.1-cuda12"' in core
    hook = repo_text("src-tauri/nsis/uninstall-hooks.nsh")
    assert "v1.31.1-cuda12" in hook


def test_hook_folder_root_matches_the_app_identifier():
    conf = json.loads(repo_text("src-tauri/tauri.conf.json"))
    hook = repo_text("src-tauri/nsis/uninstall-hooks.nsh")
    for exact in EXACT_UNINSTALL_PATHS:
        if exact.startswith("$TEMP"):
            continue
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


def test_checksum_file_holds_hash_and_name(tmp_path: Path):
    checker = load_checker()
    installer = tmp_path / "Melomae_0.1.0_x64-setup.exe"
    installer.write_bytes(b"installer bodies")
    written = checker.write_checksum(installer)
    assert written.name == "Melomae_0.1.0_x64-setup.exe.sha256"
    text = written.read_text(encoding="utf-8")
    digest = hashlib.sha256(b"installer bodies").hexdigest()
    assert text == f"{digest}  Melomae_0.1.0_x64-setup.exe\n"
