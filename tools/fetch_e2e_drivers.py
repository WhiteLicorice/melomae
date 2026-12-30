#!/usr/bin/env python3
"""Download the pinned Microsoft Edge WebDriver into `.cache/msedgedriver/<version>/`.

The E2E harness (`pnpm test:e2e`) uses `msedgedriver.exe` through `tauri-driver` on
Windows to drive the built WebView2 app. This script checks the SHA-256 before it
extracts, and it never writes outside `.cache/msedgedriver`. Standard library only.
"""

from __future__ import annotations

import hashlib
import shutil
import sys
import tempfile
import urllib.request
import zipfile
from pathlib import Path

VERSION = "159.0.4402.78"
ASSET_NAME = "edgedriver_win64.zip"
EXPECTED_SHA256 = "b68f19d1ca877faf2bb917b0e7031bb55f406f607986f227f8de9bb8dccfbe26"
URL = f"https://msedgedriver.microsoft.com/{VERSION}/{ASSET_NAME}"

REPO_ROOT = Path(__file__).resolve().parents[1]
INSTALL_DIR = REPO_ROOT / ".cache" / "msedgedriver" / VERSION
COMPLETE_MARKER = ".complete"


class ChecksumError(RuntimeError):
    """The downloaded archive does not match the pinned SHA-256."""


def sha256_of(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for block in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def driver_binary(install_dir: Path) -> Path | None:
    candidate = install_dir / "msedgedriver.exe"
    return candidate if candidate.is_file() else None


def is_complete(install_dir: Path) -> bool:
    return (install_dir / COMPLETE_MARKER).is_file() and driver_binary(install_dir) is not None


def download(url: str) -> bytes:
    with urllib.request.urlopen(url) as response:  # noqa: S310 - pinned https URL
        return response.read()


def install(install_dir: Path, *, url: str = URL, fetch=download) -> Path:
    if is_complete(install_dir):
        return install_dir

    install_dir.parent.mkdir(parents=True, exist_ok=True)
    staging = Path(tempfile.mkdtemp(prefix=f"{install_dir.name}-", dir=install_dir.parent))
    try:
        archive = staging / ASSET_NAME
        archive.write_bytes(fetch(url))
        digest = sha256_of(archive)
        if digest != EXPECTED_SHA256:
            raise ChecksumError(f"{ASSET_NAME}: sha256 {digest} does not match {EXPECTED_SHA256}")

        unpacked = staging / "unpacked"
        unpacked.mkdir()
        with zipfile.ZipFile(archive) as handle:
            handle.extractall(unpacked)
        if driver_binary(unpacked) is None:
            raise RuntimeError(f"{ASSET_NAME} did not contain msedgedriver.exe")
        (unpacked / COMPLETE_MARKER).write_text(f"{ASSET_NAME}\n{EXPECTED_SHA256}\n", encoding="utf-8")

        if install_dir.exists():
            shutil.rmtree(install_dir)
        shutil.move(str(unpacked), str(install_dir))
    finally:
        shutil.rmtree(staging, ignore_errors=True)

    return install_dir


def main() -> int:
    if not sys.platform.startswith("win"):
        print("msedgedriver is Windows-only; Linux uses WebKitWebDriver from the OS.")
        return 0
    install_dir = install(INSTALL_DIR)
    print(f"msedgedriver ready: {driver_binary(install_dir)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
