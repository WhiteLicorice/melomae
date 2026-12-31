"""Tests for the deleted-folder defaults of the export tools.

This module runs only with the export group. It makes no network call and
loads no model.
"""

import hashlib
import importlib.util
from pathlib import Path

import pytest

pytest.importorskip("torch")

REPO_ROOT = Path(__file__).resolve().parents[3]
TOOLS = REPO_ROOT / "tools"
INPUT_SHA256 = "3c9a053913c3016b493ddc0b92e21a4e682e8fb5f872dafc945154155bddf771"
REPO_INPUT = TOOLS / "parity" / "input_wav.wav"


def load_run_stock():
    script = TOOLS / "export" / "run_stock.py"
    spec = importlib.util.spec_from_file_location("run_stock", script)
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    spec.loader.exec_module(module)
    return module


def test_run_stock_uses_the_repo_input_with_the_recorded_hash():
    module = load_run_stock()

    assert module.WAV == REPO_INPUT
    assert module.INPUT_SHA256 == INPUT_SHA256
    assert hashlib.sha256(module.WAV.read_bytes()).hexdigest() == INPUT_SHA256


def test_no_tool_names_the_deleted_folder():
    for relative in (
        "export/export.py",
        "export/measure.py",
        "export/run_stock.py",
        "parity/make_golden.py",
    ):
        text = (TOOLS / relative).read_text(encoding="utf-8")
        assert r"C:\Lab\Apollo" not in text, relative


def test_export_keeps_its_other_checkpoint_sources():
    text = (TOOLS / "export" / "export.py").read_text(encoding="utf-8")

    assert 'os.environ.get("MELOMAE_APOLLO_CHECKPOINT")' in text
    assert "CACHE / CHECKPOINT_NAME" in text
    assert "hf_hub_download" in text
