"""Tests for the GPLv3 section 7 permission file (task 66).

The license notice at the top of `LICENSE` names `LICENSE-EXCEPTIONS`.
The permission file names each pinned NVIDIA component of the CUDA
download (`crates/melomae-core/src/cuda_download.rs`). A pin change
without an update to the permission file fails these tests.
"""

from __future__ import annotations

import re
from pathlib import Path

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


def test_exceptions_file_covers_each_runtime_load_name():
    text = EXCEPTIONS.read_text(encoding="utf-8")
    for name in RUNTIME_LOAD_NAMES:
        assert name in text, f"runtime load name {name} missing from LICENSE-EXCEPTIONS"


def test_exceptions_file_names_the_agreements_and_the_scope():
    text = " ".join(EXCEPTIONS.read_text(encoding="utf-8").split())
    assert "CUDA Supplement" in text
    assert "cuDNN Supplement" in text
    assert "Corresponding Source" in text
    assert "does not include" in text
    assert "real_dsp.py" in text
