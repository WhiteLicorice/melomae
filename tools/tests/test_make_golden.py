"""Tests for the stock inference defaults of ``make_golden.py``.

This test uses the standard library only. It runs in CI, where the export
group is not installed, so it must not import torch, numpy, or soundfile.
It makes no network call and runs no model.
"""

import hashlib
import importlib.util
from pathlib import Path

import pytest

REPO_ROOT = Path(__file__).resolve().parents[2]
SCRIPT = REPO_ROOT / "tools" / "parity" / "make_golden.py"
PINNED_COMMIT = "e84bcacc59d5455f05d86a5c97dd4aeb3c14dbb6"
INPUT_SHA256 = "3c9a053913c3016b493ddc0b92e21a4e682e8fb5f872dafc945154155bddf771"


def load_module():
    spec = importlib.util.spec_from_file_location("make_golden", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    spec.loader.exec_module(module)
    return module


def test_the_inference_argument_is_required_and_the_message_names_the_pinned_source(capsys):
    module = load_module()

    with pytest.raises(SystemExit) as raised:
        module.main([])

    assert raised.value.code == 2
    error = capsys.readouterr().err
    assert "github.com/JusperLee/Apollo" in error
    assert PINNED_COMMIT in error
    assert r"C:\Lab\Apollo" not in error


def test_the_defaults_name_no_deleted_folder():
    module = load_module()

    assert module.DEFAULT_CHECKPOINT == REPO_ROOT / "tools" / "export" / ".cache" / "pytorch_model.bin"
    assert r"C:\Lab\Apollo" not in SCRIPT.read_text(encoding="utf-8")


def test_an_explicit_inference_argument_passes_the_missing_file_validation(tmp_path, capsys):
    module = load_module()
    inference = tmp_path / "inference.py"
    inference.write_text("# stock script placeholder\n", encoding="utf-8")

    result = module.main(
        ["--inference", str(inference), "--checkpoint", str(tmp_path / "missing.bin")]
    )

    assert result == 1
    error = capsys.readouterr().err
    assert "the checkpoint is missing" in error
    assert "the inference is missing" not in error


def test_the_default_source_is_the_repo_input_with_the_recorded_hash():
    module = load_module()

    assert module.DEFAULT_SOURCE == REPO_ROOT / "tools" / "parity" / "input_wav.wav"
    actual = hashlib.sha256(module.DEFAULT_SOURCE.read_bytes()).hexdigest()
    assert actual == INPUT_SHA256
