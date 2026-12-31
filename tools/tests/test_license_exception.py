"""Tests for the GPLv3 section 7 permission file (task 66).

The license notice at the top of `LICENSE` names `LICENSE-EXCEPTIONS`.
The permission file names each pinned NVIDIA component of the CUDA
download (`crates/melomae-core/src/cuda_download.rs`). A pin change
without an update to the permission file fails these tests.
"""

from __future__ import annotations

import re
from pathlib import Path

import pytest

REPO_ROOT = Path(__file__).resolve().parents[2]
LICENSE = REPO_ROOT / "LICENSE"
EXCEPTIONS = REPO_ROOT / "LICENSE-EXCEPTIONS"
README = REPO_ROOT / "README.md"
CUDA_DOWNLOAD = REPO_ROOT / "crates/melomae-core/src/cuda_download.rs"
ONNX_RS = REPO_ROOT / "crates/melomae-core/src/inference/onnx.rs"

# Runtime load names that the preload lists in `onnx.rs` do not hold.
# The pinned Windows binaries name them as strings (the provider and
# cuBLAS load `nvrtc64_120_0.dll` at run time. cuFFT loads
# `nvJitLink_120_0.dll`). The Linux sonames come from the `ort` crate
# constants and the CUDA 12.9.1 redist archive of nvJitLink.
RUNTIME_LOAD_NAMES = [
    "nvrtc64_120_0.dll",
    "libnvrtc.so.12",
    "nvJitLink_120_0.dll",
    "libnvJitLink.so.12",
    "nvcuda.dll",
    "libcuda.so.1",
    # Windows archive files that `ort` does not preload. The cuDNN
    # frontend loads the tensor IR library by name at run time.
    "cudnn_engines_tensor_ir64_9.dll",
    "cudnn_ext64_9.dll",
    # Downloaded and extracted by the pinned archives. No code path
    # loads them by name. The permission lists them anyway (R37 F7).
    "cufftw64_11.dll",
    "nvblas64_12.dll",
]


def pinned_agreement_components() -> list[tuple[str, str]]:
    """The `(component, version)` pairs of `cuda_download::agreements`."""
    text = CUDA_DOWNLOAD.read_text(encoding="utf-8")
    pairs = []
    for component in re.findall(r'component:\s*"([^"]+)"', text):
        match = re.search(r"\d+\.\d+\.\d+(?:\.\d+)?", component)
        if match:
            pairs.append((component, match.group(0)))
    return pairs


def test_license_top_notice_names_the_exceptions_file():
    head = "\n".join(LICENSE.read_text(encoding="utf-8").splitlines()[:8])
    assert "LICENSE-EXCEPTIONS" in head


def test_readme_license_section_names_the_exceptions_file():
    text = README.read_text(encoding="utf-8")
    license_section = text.split("## License", 1)[1].split("## Attribution", 1)[0]
    assert "LICENSE-EXCEPTIONS" in license_section


def test_exceptions_file_covers_each_pinned_component():
    text = EXCEPTIONS.read_text(encoding="utf-8")
    pairs = pinned_agreement_components()
    assert pairs, "the agreement list in cuda_download.rs must stay parseable"
    for component, version in pairs:
        assert version in text, f"{component}: version {version} missing from LICENSE-EXCEPTIONS"


def preload_names_from_code() -> list[str]:
    """The quoted library names of both `CUDA_DYLIBS` lists in `onnx.rs`."""
    text = ONNX_RS.read_text(encoding="utf-8")
    blocks = re.findall(r"pub\(crate\) const CUDA_DYLIBS[^\[]*\[(.*?)\];", text, re.S)
    assert blocks, "the CUDA_DYLIBS lists in onnx.rs must stay parseable"
    names: list[str] = []
    for block in blocks:
        names.extend(re.findall(r'"([^"]+\.(?:dll|so[0-9.]*))"', block))
    return names


def test_exceptions_file_covers_each_preload_name():
    text = EXCEPTIONS.read_text(encoding="utf-8")
    names = preload_names_from_code()
    assert names, "the preload lists in onnx.rs must stay parseable"
    for name in names:
        assert name in text, f"preload name {name} missing from LICENSE-EXCEPTIONS"


def cudnn_names_from_ort() -> list[str]:
    """The `CUDNN_DYLIBS` names of the pinned `ort` crate source."""
    pattern = Path.home() / ".cargo/registry/src/*/ort-2.0.0-rc.15/src/ep/cuda.rs"
    sources = sorted(Path.home().glob(str(pattern.relative_to(Path.home()))))
    assert sources, "the ort 2.0.0-rc.15 crate source must stand in the cargo registry"
    text = sources[0].read_text(encoding="utf-8")
    blocks = re.findall(r"pub const CUDNN_DYLIBS[^\[]*\[(.*?)\];", text, re.S)
    assert blocks, "the CUDNN_DYLIBS lists in the ort source must stay parseable"
    names: list[str] = []
    for block in blocks:
        names.extend(re.findall(r'"([^"]+)"', block))
    return names


def test_exceptions_file_covers_each_cudnn_name():
    text = EXCEPTIONS.read_text(encoding="utf-8")
    names = cudnn_names_from_ort()
    assert names, "the CUDNN_DYLIBS lists must stay parseable"
    for name in names:
        assert name in text, f"cuDNN name {name} missing from LICENSE-EXCEPTIONS"


def test_exceptions_file_covers_each_extracted_archive_member():
    """Each NVIDIA DLL of the pinned extraction stands in the file.

    The download extracts every DLL of the pinned archives into one
    folder. A new file in that folder without an entry turns this
    test red. The ONNX Runtime files are Microsoft files and stay
    out. The folder stands in the cache only after the fetch step.
    """
    lib_dir = REPO_ROOT / ".cache/cuda/v1.31.1-cuda12/lib"
    if not lib_dir.is_dir():
        pytest.skip("the pinned CUDA cache is not fetched here")
    text = EXCEPTIONS.read_text(encoding="utf-8")
    members = [p for p in sorted(lib_dir.glob("*.dll")) if not p.name.startswith("onnxruntime")]
    assert members, "the extracted library folder must hold files"
    for member in members:
        assert member.name in text, f"extracted file {member.name} missing from LICENSE-EXCEPTIONS"


def test_exceptions_file_covers_each_runtime_load_name():
    text = EXCEPTIONS.read_text(encoding="utf-8")
    for name in RUNTIME_LOAD_NAMES:
        assert name in text, f"runtime load name {name} missing from LICENSE-EXCEPTIONS"


def test_exceptions_file_limit_and_agreement_sentences():
    """The four R41 sentences stand in the permission, word for word.

    Each assertion uses the whitespace-normalized text. A mutation
    of any one sentence turns this test red.
    """
    text = " ".join(EXCEPTIONS.read_text(encoding="utf-8").split())
    assert "downloads or loads at run time" in text
    assert "and modified versions of them" in text
    assert "whatever its version, and modified versions of it" in text
    assert "cuBLAS, NVBLAS, cuFFT and cuFFTW libraries are part of CUDA 12.9.1" in text


def test_exceptions_file_names_the_agreements_and_the_scope():
    text = " ".join(EXCEPTIONS.read_text(encoding="utf-8").split())
    assert "CUDA Supplement" in text
    assert "cuDNN Supplement" in text
    assert "Corresponding Source" in text
    assert "does not include" in text
    assert "real_dsp.py" in text
