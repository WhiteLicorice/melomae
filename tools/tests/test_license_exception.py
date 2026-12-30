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


def test_exceptions_file_names_the_agreements_and_the_scope():
    text = " ".join(EXCEPTIONS.read_text(encoding="utf-8").split())
    assert "CUDA Supplement" in text
    assert "cuDNN Supplement" in text
    assert "Corresponding Source" in text
    assert "does not include" in text
    assert "real_dsp.py" in text
