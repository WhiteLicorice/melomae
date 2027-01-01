#!/usr/bin/env python3
"""Build the Windows installer and run the release checks.

Run from the repository root:

    pnpm release:windows

The tool does six things. It builds with `pnpm tauri build` and
builds the CLI binary. The build carries remap flags for the
cargo home, the rustup home, the repository folder, and the user
folder, so panic locations in the exe hold no machine path. It
extracts the installer with 7-Zip into the target folder and sets
the installer plugin files aside. It checks the generated
reinstall page and the generated app data block for the shapes
the uninstall hook relies on. It runs the content check and the
NVIDIA check on the extracted payload. It scans the app and CLI
binaries for the debug override variable name. It writes the
SHA-256 checksum file beside the installer.

The build uses the cargo cache of the ONNX Runtime package. Run
`python tools/fetch_onnxruntime.py` first when the cache folder
`.cache/onnxruntime` is empty. The tool starts no installer and
no uninstaller. It reads bytes only. Standard library only, plus
pnpm and 7-Zip on PATH or in the usual folder.
"""

from __future__ import annotations

import argparse
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[1]
TOOLS_DIR = Path(__file__).resolve().parent

def rustflags_list(existing: str, remaps: list[tuple[str, str]]) -> list[str]:
    """The existing flags plus each remap flag once, as a list.

    Existing flags stay in front. A remap flag that already stands
    in the flags is not added a second time.
    """
    parts = existing.split()
    present = set(parts)
    for source, target in remaps:
        flag = f"--remap-path-prefix={source}={target}"
        if flag not in present:
            parts.append(flag)
            present.add(flag)
    return parts


def compose_rustflags(existing: str, remaps: list[tuple[str, str]]) -> str:
    """The flags as one string. A source path with a space gets
    quotes."""
    parts = []
    for flag in rustflags_list(existing, remaps):
        if flag.startswith("--remap-path-prefix=") and " " in flag.split("=", 1)[1]:
            head, tail = flag.split("=", 1)
            source, _, target = tail.rpartition("=")
            flag = f'{head}="{source}"={target}'
        parts.append(flag)
    return " ".join(parts)


def compose_encoded_rustflags(
    existing: str, remaps: list[tuple[str, str]]
) -> str:
    """The flags for CARGO_ENCODED_RUSTFLAGS.

    Cargo splits the plain RUSTFLAGS value on spaces and breaks a
    remap source that holds a space. The encoded form separates
    the flags with the 0x1F character and needs no quoting.
    """
    return "\x1f".join(rustflags_list(existing, remaps))


def encoded_rustflags_error(env: dict) -> str | None:
    """An error text when CARGO_ENCODED_RUSTFLAGS stands in the env.

    The release build writes its own encoded value. An existing
    value would get lost without a word. The caller fails then.
    """
    if "CARGO_ENCODED_RUSTFLAGS" in env:
        return (
            "CARGO_ENCODED_RUSTFLAGS is set. Unset it before the "
            "release build. This tool writes its own encoded flags "
            "and would drop the ones it finds."
        )
    return None


def c_pathmap_flags(remaps: list[tuple[str, str]]) -> str:
    """The MSVC flags that remap source paths in C and C++ builds.

    Rust remap flags do not reach build scripts that compile C
    code. The vendored Opus library holds its source file paths in
    assertion strings in the exe. MSVC rewrites those paths with
    /pathmap, under /experimental:deterministic. A source path
    with a space gets quotes.
    """
    parts = ["/experimental:deterministic"]
    for source, target in remaps:
        flag = f"/pathmap:{source}={target}"
        if " " in flag:
            flag = f'"{flag}"'
        parts.append(flag)
    return " ".join(parts)


def remap_prefixes(root: Path) -> list[tuple[str, str]]:
    """The build machine prefixes the release build remaps.

    The specific homes come first. The user folder comes last as
    the catch for every other path under it.
    """
    home = Path.home()
    cargo_home = Path(os.environ.get("CARGO_HOME") or str(home / ".cargo"))
    rustup_home = Path(os.environ.get("RUSTUP_HOME") or str(home / ".rustup"))
    return [
        (str(cargo_home), "/cargo-home"),
        (str(rustup_home), "/rustup-home"),
        (str(root), "/melomae"),
        (str(home), "/home"),
    ]


def reinstall_shape_findings(nsi_dir: Path) -> list[str]:
    """Findings when the generated reinstall page changes its shape.

    The uninstall hook decides update against uninstall from the
    folder the uninstaller runs in. That decision stands when the
    reinstall page appends _?=$PreviousInstallDir to every
    uninstall command and appends /UPDATE only under the update
    mode. A Tauri update that changes this shape fails here.
    """
    page = nsi_dir / "pages" / "reinstall.nsh"
    if not page.is_file():
        return [f"{page}: generated reinstall page missing"]
    text = page.read_text(encoding="utf-8", errors="ignore")
    findings: list[str] = []
    if "_?=$PreviousInstallDir" not in text:
        findings.append(
            "reinstall page: no _?=$PreviousInstallDir append found"
        )
    for line in text.splitlines():
        if "/UPDATE" in line and "$UpdateMode" not in line:
            findings.append(
                f"reinstall page: /UPDATE outside the update mode: {line.strip()}"
            )
    return findings


EXPECTED_APPDATA_BLOCK = [
    "${If} $DeleteAppDataCheckboxState = 1",
    "${AndIf} $UpdateMode <> 1",
    'DeleteRegKey SHCTX "${MANUPRODUCTKEY}"',
    'DeleteRegKey /ifempty SHCTX "${MANUKEY}"',
    'DeleteRegValue HKCU "${MANUPRODUCTKEY}" "Installer Language"',
    'DeleteRegKey /ifempty HKCU "${MANUPRODUCTKEY}"',
    'DeleteRegKey /ifempty HKCU "${MANUKEY}"',
    "SetShellVarContext current",
    'RmDir /r "$APPDATA\\${BUNDLEID}"',
    'RmDir /r "$LOCALAPPDATA\\${BUNDLEID}"',
    "${EndIf}",
]


def appdata_block_findings(nsi_dir: Path) -> list[str]:
    """Findings when the generated app data block changes its shape.

    The uninstall hook repeats the registry deletes of this block
    and removes the app folders with its safe walk. That stands
    only while the template block holds exactly these lines. A
    Tauri update that changes the block fails here, so no new
    template line goes unrepeated.
    """
    script = nsi_dir / "installer.nsi"
    if not script.is_file():
        return [f"{script}: generated installer script missing"]
    lines = script.read_text(encoding="utf-8", errors="ignore").splitlines()
    start = None
    for index, line in enumerate(lines):
        if line.strip() == EXPECTED_APPDATA_BLOCK[0]:
            start = index
            break
    if start is None:
        return ["app data block: start line not found in the generated script"]
    block: list[str] = []
    end = None
    for index in range(start, len(lines)):
        text = lines[index].strip()
        if text.startswith(";") or text == "":
            continue
        block.append(text)
        if text == "${EndIf}":
            end = index
            break
    findings: list[str] = []
    if block != EXPECTED_APPDATA_BLOCK:
        findings.append("app data block changed. Found: " + " | ".join(block))
    stripped = [line.strip() for line in lines]
    pre = (
        stripped.index("!insertmacro NSIS_HOOK_PREUNINSTALL")
        if "!insertmacro NSIS_HOOK_PREUNINSTALL" in stripped
        else None
    )
    if pre is None:
        findings.append("NSIS_HOOK_PREUNINSTALL missing in the generated script")
    elif pre >= start:
        findings.append("NSIS_HOOK_PREUNINSTALL stands after the app data block start")
    post = (
        stripped.index("!insertmacro NSIS_HOOK_POSTUNINSTALL")
        if "!insertmacro NSIS_HOOK_POSTUNINSTALL" in stripped
        else None
    )
    if post is None:
        findings.append("NSIS_HOOK_POSTUNINSTALL missing in the generated script")
    elif end is not None and post <= end:
        findings.append("NSIS_HOOK_POSTUNINSTALL stands before the app data block end")
    return findings


def debug_override_env_name(source: Path) -> str | None:
    """The debug override variable name from the core source.

    The name stands in system_runtime.rs behind a debug-only
    gate. The release build must not carry it. This reads the
    one constant the scan searches for.
    """
    if not source.is_file():
        return None
    match = re.search(
        r'DEBUG_STATE_FILE_ENV\s*:\s*&str\s*=\s*"([^"]+)"',
        source.read_text(encoding="utf-8", errors="ignore"),
    )
    if match is None:
        return None
    return match.group(1)


def debug_override_findings(exe_paths: list[Path], env_name: str) -> list[str]:
    """Findings when a release binary holds the debug override name.

    The name stands in the binary as ASCII and as UTF-16LE. A
    release binary that holds it can take the debug state file
    instead of the real runtime check. That fails the release.
    """
    needles = [env_name.encode("ascii"), env_name.encode("utf-16le")]
    findings: list[str] = []
    for path in exe_paths:
        try:
            data = path.read_bytes()
        except OSError:
            findings.append(f"{path}: cannot read this file")
            continue
        if any(needle in data for needle in needles):
            findings.append(
                f"{path.name}: holds the debug override variable name {env_name}"
            )
    return findings


def find_generated_nsi_dir(target_dir: Path) -> Path | None:
    """The generated NSIS folder of the newest build, if present."""
    base = target_dir / "release" / "nsis"
    candidates = sorted(
        (path.parent.parent for path in base.glob("*/pages/reinstall.nsh")),
        key=lambda path: path.stat().st_mtime,
    )
    if not candidates:
        return None
    return candidates[-1]


def newest_installer(target_dir: Path) -> Path | None:
    """The newest NSIS installer of the bundle folder, if present."""
    folder = target_dir / "release" / "bundle" / "nsis"
    candidates = sorted(
        folder.glob("*.exe"), key=lambda path: path.stat().st_mtime
    )
    if not candidates:
        return None
    return candidates[-1]


def locate_7z() -> str | None:
    for candidate in ("7z", "7zz"):
        found = shutil.which(candidate)
        if found:
            return found
    usual = Path(r"C:\Program Files\7-Zip\7z.exe")
    if usual.is_file():
        return str(usual)
    return None


def locate_pnpm() -> str | None:
    for candidate in ("pnpm.cmd", "pnpm"):
        found = shutil.which(candidate)
        if found:
            return found
    return None


def run_step(command: list[str], cwd: Path, env: dict[str, str]) -> int:
    """Run one release step and show its output."""
    print(f"+ {' '.join(command)}", flush=True)
    completed = subprocess.run(command, cwd=str(cwd), env=env)
    return completed.returncode


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--target-dir",
        help="cargo target folder (default CARGO_TARGET_DIR or target/)",
    )
    parser.add_argument(
        "--skip-build",
        action="store_true",
        help="reuse the newest installer instead of building",
    )
    args = parser.parse_args(argv)

    if os.name != "nt":
        print("release_windows.py runs on Windows only")
        return 1
    root = REPO_ROOT
    target_dir = Path(
        args.target_dir or os.environ.get("CARGO_TARGET_DIR") or str(root / "target")
    )
    target_dir.mkdir(parents=True, exist_ok=True)

    sys.path.insert(0, str(TOOLS_DIR))
    import check_installer  # noqa: E402

    assets = check_installer.installer_asset_findings(
        Path(__file__).resolve().parents[1] / "src-tauri"
    )
    for finding in assets:
        print(finding)
    if assets:
        print(f"installer asset check failed with {len(assets)} finding(s)")
        return 1

    env = dict(os.environ)
    encoded_error = encoded_rustflags_error(env)
    if encoded_error is not None:
        print(encoded_error)
        return 1
    existing_flags = env.pop("RUSTFLAGS", "")
    env.pop("CARGO_ENCODED_RUSTFLAGS", None)
    prefixes = remap_prefixes(root)
    env["CARGO_ENCODED_RUSTFLAGS"] = compose_encoded_rustflags(
        existing_flags, prefixes
    )
    c_flags = c_pathmap_flags(prefixes)
    for name in ("CFLAGS", "CXXFLAGS", "CL"):
        # CL reaches every cl.exe call, also the CMake build of the
        # vendored Opus library. The cmake crate sets its own
        # CMAKE_C_FLAGS and never reads the CFLAGS environment.
        current = env.get(name, "").strip()
        env[name] = f"{current} {c_flags}".strip()
    link_flags = env.get("LINK", "").strip()
    env["LINK"] = f"{link_flags} /PDBALTPATH:%_PDB%".strip()
    env.setdefault("CARGO_TARGET_DIR", str(target_dir))
    print(f"RUSTFLAGS: {compose_rustflags(existing_flags, remap_prefixes(root))}")

    if not args.skip_build:
        pnpm = locate_pnpm()
        if pnpm is None:
            print("pnpm not found on PATH")
            return 1
        code = run_step([pnpm, "tauri", "build"], root, env)
        if code != 0:
            print(f"tauri build failed with exit code {code}")
            return code
        cargo = shutil.which("cargo") or str(
            Path.home() / ".cargo" / "bin" / "cargo.exe"
        )
        code = run_step(
            [cargo, "build", "--release", "-p", "melomae-cli"], root, env
        )
        if code != 0:
            print(f"cli build failed with exit code {code}")
            return code

    installer = newest_installer(target_dir)
    if installer is None:
        print(f"no installer found under {target_dir / 'release' / 'bundle' / 'nsis'}")
        return 1
    print(f"installer: {installer} ({installer.stat().st_size} bytes)")

    nsi_dir = find_generated_nsi_dir(target_dir)
    if nsi_dir is None:
        print("generated NSIS folder not found")
        return 1
    shape = reinstall_shape_findings(nsi_dir)
    for finding in shape:
        print(finding)
    if shape:
        print("reinstall page shape check failed")
        return 1
    appdata = appdata_block_findings(nsi_dir)
    for finding in appdata:
        print(finding)
    if appdata:
        print("app data block shape check failed")
        return 1
    probe = subprocess.run(
        [sys.executable, "-c", "import pytest"], capture_output=True
    )
    if probe.returncode == 0:
        env_shape = dict(env)
        env_shape["MELOMAE_NSI_DIR"] = str(nsi_dir)
        shape_test = run_step(
            [
                sys.executable,
                "-m",
                "pytest",
                "tools/tests/test_check_installer.py::test_reinstall_page_shape",
                "-q",
            ],
            root,
            env_shape,
        )
        if shape_test != 0:
            print("reinstall page shape test failed")
            return 1
    else:
        print("note: pytest absent, inline shape check stands")

    ziptool = locate_7z()
    if ziptool is None:
        print("7-Zip not found (PATH or C:\\Program Files\\7-Zip\\7z.exe)")
        return 1
    payload = target_dir / "release-payload"
    plugins = target_dir / "release-plugins"
    if payload.exists():
        shutil.rmtree(payload)
    if plugins.exists():
        shutil.rmtree(plugins)
    payload.mkdir(parents=True)
    code = run_step([ziptool, "x", str(installer), f"-o{payload}", "-y"], root, env)
    if code != 0:
        print(f"extraction failed with exit code {code}")
        return code
    plugin_dir = payload / "$PLUGINSDIR"
    if plugin_dir.is_dir():
        shutil.move(str(plugin_dir), str(plugins))
        print(f"installer plugins set aside: {plugins}")

    findings = check_installer.installer_findings(installer, payload)
    blocking: list[str] = []
    for finding in findings:
        if finding.startswith("uninstall.exe: missing from the payload"):
            print(
                "note: uninstall.exe missing (an extraction holds none; "
                "the installer writes it at install time)"
            )
        else:
            blocking.append(finding)
    for finding in blocking:
        print(finding)
    if blocking:
        print(f"content check failed with {len(blocking)} finding(s)")
        return 1

    code = run_step(
        [sys.executable, str(TOOLS_DIR / "check_no_nvidia.py"), str(payload)],
        root,
        env,
    )
    if code != 0:
        print("nvidia check failed")
        return code

    env_name = debug_override_env_name(
        root
        / "crates"
        / "melomae-core"
        / "src"
        / "inference"
        / "system_runtime.rs"
    )
    if env_name is None:
        print("debug override variable name not found in the core source")
        return 1
    cli_exe = target_dir / "release" / "melomae-cli.exe"
    override = debug_override_findings(
        [payload / "melomae.exe", cli_exe], env_name
    )
    for finding in override:
        print(finding)
    if override:
        print("debug override scan failed")
        return 1
    print("no debug override name in melomae.exe or melomae-cli.exe")

    written = check_installer.write_checksum(installer)
    digest = check_installer.sha256_of(installer)
    print(f"checksum written: {written}")
    print(f"installer sha256: {digest}")
    print("release windows ok")
    return 0


if __name__ == "__main__":
    sys.exit(main())
