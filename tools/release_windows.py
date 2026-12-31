#!/usr/bin/env python3
"""Build the Windows installer and run the release checks.

Run from the repository root:

    pnpm release:windows

The tool does six things. It builds with `pnpm tauri build`. The
build carries remap flags for the cargo home, the rustup home,
the repository folder, and the user folder, so panic locations in
the exe hold no machine path. It extracts the installer with
7-Zip into the target folder and sets the installer plugin files
aside. It checks the generated reinstall page for the command
shape the uninstall hook relies on. It runs the content check and
the NVIDIA check on the extracted payload. It verifies the file
version and the Microsoft signature of every shipped Visual C++
runtime file. It writes the SHA-256 checksum file beside the
installer.

The build uses the cargo cache of the ONNX Runtime package. Run
`python tools/fetch_onnxruntime.py` first when the cache folder
`.cache/onnxruntime` is empty. The tool starts no installer and
no uninstaller. It reads bytes only. Standard library only, plus
pnpm, 7-Zip, and PowerShell on PATH or in the usual folder.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[1]
TOOLS_DIR = Path(__file__).resolve().parent

# The oldest redistributable version the release accepts. ONNX
# Runtime 1.20 and later need the Visual C++ runtime 14.38 or
# newer. The folder on the build machine holds a newer version.
VC_REDIST_MINIMUM = "14.38.0.0"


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


def vc_version_ok(version: str) -> bool:
    """True when a redistributable file version meets the floor."""
    def parts(text: str) -> tuple[int, ...] | None:
        bits = text.strip().split(".")
        if not all(bit.isdigit() for bit in bits):
            return None
        return tuple(int(bit) for bit in bits)

    have = parts(version)
    floor = parts(VC_REDIST_MINIMUM)
    if have is None or floor is None:
        return False
    width = max(len(have), len(floor))
    have = have + (0,) * (width - len(have))
    floor = floor + (0,) * (width - len(floor))
    return have >= floor


def parse_signature_result(text: str) -> tuple[str, str]:
    """The status and signer of one Get-AuthenticodeSignature JSON.

    The release check asks PowerShell for a JSON object with the
    keys Status and Signer. A parse failure reads as no signature.
    """
    try:
        record = json.loads(text)
    except (ValueError, TypeError):
        return ("", "")
    if not isinstance(record, dict):
        return ("", "")
    status = str(record.get("Status") or "")
    signer = str(record.get("Signer") or "")
    return (status, signer)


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


def locate_powershell() -> str | None:
    for candidate in ("pwsh", "powershell"):
        found = shutil.which(candidate)
        if found:
            return found
    usual = Path(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe")
    if usual.is_file():
        return str(usual)
    return None


def run_step(command: list[str], cwd: Path, env: dict[str, str]) -> int:
    """Run one release step and show its output."""
    print(f"+ {' '.join(command)}", flush=True)
    completed = subprocess.run(command, cwd=str(cwd), env=env)
    return completed.returncode


def powershell_json(power: str, script: str) -> str:
    completed = subprocess.run(
        [power, "-NoProfile", "-Command", script],
        capture_output=True,
        text=True,
    )
    if completed.returncode != 0:
        raise RuntimeError(
            f"powershell failed ({completed.returncode}): "
            f"{completed.stderr.strip()[:300]}"
        )
    return completed.stdout


def vc_findings(payload: Path, vc_files: tuple[str, ...]) -> list[str]:
    """Findings for version and signature of the runtime files.

    Each shipped runtime file must carry a valid
    Microsoft signature and a version at or over the floor. The
    check asks PowerShell for both facts. It prints each file with
    its version and signer, so the release log holds the numbers.
    """
    power = locate_powershell()
    if power is None:
        return ["powershell not found for the runtime signature check"]
    quoted = ", ".join("'" + str(payload / name).replace("'", "''") + "'" for name in vc_files)
    version_script = (
        f"$files = @({quoted}); $files | ForEach-Object "
        "{ [pscustomobject]@{ Path = $_; "
        "Version = (Get-Item $_).VersionInfo.FileVersion } } | ConvertTo-Json -Compress"
    )
    try:
        versions = json.loads(powershell_json(power, version_script))
    except (RuntimeError, ValueError) as error:
        return [f"runtime version check failed: {error}"]
    if isinstance(versions, dict):
        versions = [versions]
    by_name = {Path(row["Path"]).name.lower(): row for row in versions}
    findings: list[str] = []
    for name in vc_files:
        row = by_name.get(name.lower())
        if row is None:
            findings.append(f"{name}: no version row from powershell")
            continue
        version = str(row.get("Version") or "")
        print(f"vc runtime {name}: version {version}")
        if not vc_version_ok(version):
            findings.append(
                f"{name}: version {version!r} is under {VC_REDIST_MINIMUM}"
            )
        single = "'" + str(payload / name).replace("'", "''") + "'"
        sig_script = (
            f"$sig = Get-AuthenticodeSignature {single}; "
            "[pscustomobject]@{ Status = [string]$sig.Status; "
            "Signer = $sig.SignerCertificate.Subject } | ConvertTo-Json -Compress"
        )
        try:
            status, signer = parse_signature_result(powershell_json(power, sig_script))
        except RuntimeError as error:
            findings.append(f"{name}: signature check failed: {error}")
            continue
        print(f"vc runtime {name}: signature {status} signer {signer}")
        if status != "Valid" or "Microsoft" not in signer:
            findings.append(
                f"{name}: signature {status!r} signer {signer!r} is not a valid Microsoft signature"
            )
    return findings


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

    vc_files = tuple(
        name for name in check_installer.VC_RUNTIME_FILES
    )
    runtime_findings = vc_findings(payload, vc_files)
    for finding in runtime_findings:
        print(finding)
    if runtime_findings:
        print("runtime check failed")
        return 1

    written = check_installer.write_checksum(installer)
    digest = check_installer.sha256_of(installer)
    print(f"checksum written: {written}")
    print(f"installer sha256: {digest}")
    print("release windows ok")
    return 0


if __name__ == "__main__":
    sys.exit(main())
