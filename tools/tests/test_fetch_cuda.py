"""Tests for the CUDA ONNX Runtime fetch script.

These tests never touch the network. The install tests point the module
folders at a temporary folder and replace the download with a stub.
"""

from __future__ import annotations

import hashlib
import importlib.util
import io
import sys
import zipfile
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parents[1] / "fetch_cuda.py"


def load_module():
    spec = importlib.util.spec_from_file_location("fetch_cuda", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    spec.loader.exec_module(module)
    return module


def test_the_pin_names_the_microsoft_cuda_12_gpu_nuget_package() -> None:
    module = load_module()
    version = module.ORT_TAG.lstrip("v")
    assert module.ORT_ASSET == f"microsoft.ml.onnxruntime.gpu.windows.{version}.nupkg"
    # From 1.27 the nuget.org GPU package is a CUDA 13 build. The CUDA 12 build that
    # the pinned NVIDIA wheels and `ort`'s CUDA 12 preload match is on Microsoft's
    # `onnxruntime-cuda-12` feed (task 62).
    assert module.ORT_URL == (
        "https://aiinfra.pkgs.visualstudio.com/PublicPackages/_packaging/onnxruntime-cuda-12/"
        f"nuget/v3/flat2/microsoft.ml.onnxruntime.gpu.windows/{version}/{module.ORT_ASSET}"
    )
    assert version.startswith("1.31")
    assert module.CUDA_MAJOR == 12


def test_the_win_x64_libraries_of_a_nuget_package_are_flattened(tmp_path: Path) -> None:
    module = load_module()
    package = tmp_path / "package.nupkg"
    with zipfile.ZipFile(package, "w") as handle:
        handle.writestr("runtimes/win-x64/native/onnxruntime.dll", "x64 runtime")
        handle.writestr("runtimes/win-x64/native/onnxruntime_providers_cuda.dll", "x64 cuda")
        handle.writestr("runtimes/win-x64/native/onnxruntime.lib", "import library")
        handle.writestr("runtimes/win-arm64/native/onnxruntime.dll", "arm64 runtime")
    dest = tmp_path / "lib"
    dest.mkdir()

    module.extract_libraries(package, dest)

    assert sorted(path.name for path in dest.iterdir()) == [
        "onnxruntime.dll",
        "onnxruntime_providers_cuda.dll",
    ]
    # Another platform's library of the same name must never replace the x64 one.
    assert (dest / "onnxruntime.dll").read_text(encoding="utf-8") == "x64 runtime"


def test_extract_libraries_skips_other_platforms_regardless_of_case_or_separators(
    tmp_path: Path,
) -> None:
    module = load_module()
    package = tmp_path / "package.nupkg"
    with zipfile.ZipFile(package, "w") as handle:
        handle.writestr("runtimes/win-x64/native/onnxruntime.dll", "x64 runtime")
        handle.writestr("Runtimes/win-arm64/native/onnxruntime.dll", "arm64 mixed case")
        handle.writestr("runtimes\\win-arm64\\native\\onnxruntime.dll", "arm64 backslash")
        handle.writestr("nested/runtimes/win-arm64/native/onnxruntime.dll", "arm64 nested")
        handle.writestr("runtimes/win-x64/native/..\\escaped.dll", "traversal")
        handle.writestr("Runtimes/Win-X64/NATIVE/SHARED.DLL", "x64 shared upper case")
    dest = tmp_path / "lib"
    dest.mkdir()

    module.extract_libraries(package, dest)

    assert sorted(path.name for path in dest.iterdir()) == ["SHARED.DLL", "onnxruntime.dll"]
    assert (dest / "onnxruntime.dll").read_text(encoding="utf-8") == "x64 runtime"
    assert (dest / "SHARED.DLL").read_text(encoding="utf-8") == "x64 shared upper case"
    assert not any(path.name == "escaped.dll" for path in tmp_path.rglob("*"))


def test_is_complete_requires_the_marker_the_runtime_and_the_cuda_provider(
    tmp_path: Path,
) -> None:
    module = load_module()
    tag_dir = tmp_path / "cuda" / module.TAG
    lib_dir = tag_dir / "lib"
    lib_dir.mkdir(parents=True)
    (lib_dir / module.RUNTIME_NAME).write_bytes(b"runtime")
    (lib_dir / module.PROVIDER_NAME).write_bytes(b"provider")

    assert not module.is_complete(tag_dir), "a cache without the marker must not be complete"

    (tag_dir / module.COMPLETE_MARKER).write_text("done\n", encoding="utf-8")
    (lib_dir / module.RUNTIME_NAME).unlink()
    assert not module.is_complete(tag_dir), "a cache missing the runtime must not be complete"

    (lib_dir / module.RUNTIME_NAME).write_bytes(b"runtime")
    (lib_dir / module.PROVIDER_NAME).unlink()
    assert not module.is_complete(tag_dir), "a cache missing the CUDA provider must not be complete"

    (lib_dir / module.PROVIDER_NAME).write_bytes(b"provider")
    assert module.is_complete(tag_dir)


def test_fetch_archive_reuses_matching_cache_and_rejects_mismatch_without_replacing(
    tmp_path: Path, monkeypatch
) -> None:
    import hashlib
    import pytest

    module = load_module()
    archives = tmp_path / "archives"
    monkeypatch.setattr(module, "ARCHIVE_DIR", archives)

    payload = b"valid archive bytes"
    digest = hashlib.sha256(payload).hexdigest()
    cached = module.fetch_archive("pkg.nupkg", "stub", digest, fetch=lambda url: payload)
    assert cached == archives / "pkg.nupkg"
    assert cached.read_bytes() == payload

    # Matching cached archive is reused without calling fetch again.
    def explode(url: str) -> bytes:
        raise AssertionError("a matching cached archive must not download again")

    assert module.fetch_archive("pkg.nupkg", "stub", digest, fetch=explode) == cached

    # A mismatch against a new file leaves no archive or staging file behind.
    with pytest.raises(module.ChecksumError):
        module.fetch_archive("bad.nupkg", "stub", "0" * 64, fetch=lambda url: b"corrupt")
    assert sorted(path.name for path in archives.iterdir()) == ["pkg.nupkg"]

    # A mismatch against a stale existing file leaves the previous file untouched instead of
    # overwriting or deleting it before the new download is verified.
    with pytest.raises(module.ChecksumError):
        module.fetch_archive("pkg.nupkg", "stub", "f" * 64, fetch=lambda url: b"corrupt")
    assert sorted(path.name for path in archives.iterdir()) == ["pkg.nupkg"]
    assert cached.read_bytes() == payload


def load_isolated_module(tmp_path: Path):
    module = load_module()
    module.TAG_DIR = tmp_path / "cuda" / module.TAG
    module.ARCHIVE_DIR = tmp_path / "archives"
    return module


def archive_bytes() -> bytes:
    buffer = io.BytesIO()
    with zipfile.ZipFile(buffer, "w") as handle:
        handle.writestr("runtimes/win-x64/native/onnxruntime.dll", b"win-x64 runtime")
        handle.writestr(
            "runtimes/win-x64/native/onnxruntime_providers_cuda.dll", b"win-x64 provider"
        )
        handle.writestr(
            "runtimes/win-x64/native/onnxruntime_providers_shared.dll", b"win-x64 shared"
        )
        handle.writestr("nvidia/cudart/bin/cudart64_12.dll", b"cudart")
    return buffer.getvalue()


def write_archive(path: Path, members: list[tuple[str, bytes]]) -> None:
    with zipfile.ZipFile(path, "w") as handle:
        for name, content in members:
            handle.writestr(name, content)


def test_a_matching_archive_is_reused_without_a_download(tmp_path: Path) -> None:
    module = load_isolated_module(tmp_path)
    payload = archive_bytes()
    digest = hashlib.sha256(payload).hexdigest()
    module.ARCHIVE_DIR.mkdir(parents=True)
    (module.ARCHIVE_DIR / "package.nupkg").write_bytes(payload)

    def explode(url: str) -> bytes:
        raise AssertionError("a matching archive must not download again")

    result = module.install_all(
        [("package.nupkg", "stub", digest, "onnxruntime")], fetch=explode
    )

    assert result == module.TAG_DIR
    lib = module.TAG_DIR / "lib"
    assert (lib / "onnxruntime.dll").read_bytes() == b"win-x64 runtime"
    assert (lib / "onnxruntime_providers_cuda.dll").read_bytes() == b"win-x64 provider"
    assert (lib / "cudart64_12.dll").read_bytes() == b"cudart"
    marker = module.TAG_DIR / module.COMPLETE_MARKER
    assert marker.read_text(encoding="utf-8") == f"package.nupkg {digest}\n"
    assert module.is_complete(module.TAG_DIR)


def test_a_wrong_hash_raises_and_extracts_nothing(tmp_path: Path, monkeypatch) -> None:
    module = load_isolated_module(tmp_path)
    payload = archive_bytes()

    def explode_extract(archive, dest) -> None:
        raise AssertionError("a wrong hash must fail before any extraction")

    monkeypatch.setattr(module, "extract_libraries", explode_extract)

    with pytest.raises(module.ChecksumError):
        module.install_all(
            [("package.nupkg", "stub", "0" * 64, "onnxruntime")],
            fetch=lambda url: payload,
        )

    assert not module.TAG_DIR.exists(), "a failed install must leave no tag folder"
    assert list(module.TAG_DIR.parent.iterdir()) == [], "a failed install must leave no staging folder"
    assert not (module.ARCHIVE_DIR / "package.nupkg").exists()


def test_a_complete_install_is_not_downloaded_again(tmp_path: Path) -> None:
    module = load_isolated_module(tmp_path)
    lib = module.TAG_DIR / "lib"
    lib.mkdir(parents=True)
    (lib / module.RUNTIME_NAME).write_bytes(b"runtime")
    (lib / module.PROVIDER_NAME).write_bytes(b"provider")
    (module.TAG_DIR / module.COMPLETE_MARKER).write_text("done\n", encoding="utf-8")

    def explode(url: str) -> bytes:
        raise AssertionError("a complete install must not download again")

    result = module.install_all(
        [("package.nupkg", "stub", "0" * 64, "onnxruntime")], fetch=explode
    )

    assert result == module.TAG_DIR
    assert (lib / module.RUNTIME_NAME).read_bytes() == b"runtime"


def test_extract_skips_a_library_for_another_rid(tmp_path: Path) -> None:
    module = load_isolated_module(tmp_path)
    package = tmp_path / "package.nupkg"
    write_archive(
        package,
        [
            ("runtimes/win-x64/native/onnxruntime.dll", b"win-x64 runtime"),
            ("runtimes/win-arm64/native/onnxruntime.dll", b"other rid runtime"),
            ("runtimes/linux-x64/native/onnxruntime.dll", b"linux runtime"),
            ("runtimes/native/extra.dll", b"no rid after runtimes"),
            ("native/runtimes/extra.dll", b"runtimes is the last parent"),
        ],
    )
    dest = tmp_path / "unpacked"
    dest.mkdir()

    module.extract_libraries(package, dest)

    assert (dest / "onnxruntime.dll").read_bytes() == b"win-x64 runtime"
    assert not (dest / "extra.dll").exists()


def test_extract_skips_a_traversal_member(tmp_path: Path) -> None:
    module = load_isolated_module(tmp_path)
    package = tmp_path / "package.nupkg"
    write_archive(
        package,
        [
            ("runtimes/win-x64/native/onnxruntime.dll", b"win-x64 runtime"),
            ("runtimes/win-x64/native/../../evil.dll", b"traversal payload"),
        ],
    )
    dest = tmp_path / "unpacked"
    dest.mkdir()

    module.extract_libraries(package, dest)

    assert (dest / "onnxruntime.dll").read_bytes() == b"win-x64 runtime"
    assert not (dest / "evil.dll").exists()
    assert not any(path.name == "evil.dll" for path in tmp_path.rglob("*"))


def test_extract_skips_a_library_outside_lib_bin_and_native(tmp_path: Path) -> None:
    module = load_isolated_module(tmp_path)
    package = tmp_path / "package.nupkg"
    write_archive(
        package,
        [
            ("runtimes/win-x64/native/onnxruntime.dll", b"win-x64 runtime"),
            ("metadata/onnxruntime.dll", b"metadata runtime"),
            ("docs/readme.dll", b"docs payload"),
            ("readme.dll", b"root payload"),
            (".", b""),
            ("native/fake.dll/", b""),
            ("nvidia/cudart/bin/cudart64_12.dll", b"cudart"),
        ],
    )
    dest = tmp_path / "unpacked"
    dest.mkdir()

    module.extract_libraries(package, dest)

    assert sorted(path.name for path in dest.iterdir()) == [
        "cudart64_12.dll",
        "onnxruntime.dll",
    ]
    assert (dest / "onnxruntime.dll").read_bytes() == b"win-x64 runtime"


def test_an_install_missing_the_cuda_provider_is_rejected(tmp_path: Path) -> None:
    module = load_isolated_module(tmp_path)
    buffer = io.BytesIO()
    with zipfile.ZipFile(buffer, "w") as handle:
        handle.writestr("runtimes/win-x64/native/onnxruntime.dll", b"win-x64 runtime")
    payload = buffer.getvalue()
    digest = hashlib.sha256(payload).hexdigest()

    with pytest.raises(RuntimeError, match="did not provide onnxruntime_providers_cuda"):
        module.install_all(
            [("package.nupkg", "stub", digest, "onnxruntime")],
            fetch=lambda url: payload,
        )

    assert not module.TAG_DIR.exists(), "a failed install must leave no tag folder"
    assert list(module.TAG_DIR.parent.iterdir()) == [], "a failed install must leave no staging folder"


def test_an_incomplete_tag_folder_is_replaced_by_a_new_install(tmp_path: Path) -> None:
    module = load_isolated_module(tmp_path)
    payload = archive_bytes()
    digest = hashlib.sha256(payload).hexdigest()
    lib = module.TAG_DIR / "lib"
    lib.mkdir(parents=True)
    (lib / "stale.dll").write_bytes(b"stale")

    result = module.install_all(
        [("package.nupkg", "stub", digest, "onnxruntime")],
        fetch=lambda url: payload,
    )

    assert result == module.TAG_DIR
    assert not (lib / "stale.dll").exists()
    assert (lib / "onnxruntime.dll").read_bytes() == b"win-x64 runtime"
    assert module.is_complete(module.TAG_DIR)


def test_the_pinned_assets_list_the_ort_package_first_then_the_nvidia_wheels() -> None:
    module = load_module()

    entries = module.assets()

    assert entries[0] == (module.ORT_ASSET, module.ORT_URL, module.ORT_SHA256, "onnxruntime")
    assert entries[1:] == [
        (name, url, sha, "nvidia") for name, url, sha in module.NVIDIA_WHEELS
    ]


def test_main_rejects_a_non_windows_platform_without_installing(monkeypatch) -> None:
    module = load_module()
    monkeypatch.setattr(sys, "platform", "linux")

    def explode_install(archives, *, fetch=None) -> None:
        raise AssertionError("main must not install on a non Windows platform")

    monkeypatch.setattr(module, "install_all", explode_install)

    with pytest.raises(SystemExit):
        module.main()
