import pytest

pytest.importorskip("torch")

from export.measure import peak_working_set_bytes  # noqa: E402


def test_peak_working_set_reports_a_real_value():
    # The Python process alone holds more than 1 MiB. A zero means the
    # platform call failed silently.
    assert peak_working_set_bytes() > 1 << 20


def test_measure_uses_the_repo_input_with_the_recorded_hash():
    from pathlib import Path

    from export import measure

    repo_root = Path(__file__).resolve().parents[3]
    expected = repo_root / "tools" / "parity" / "input_wav.wav"
    assert measure.WAV == expected
    assert measure.INPUT_SHA256 == "3c9a053913c3016b493ddc0b92e21a4e682e8fb5f872dafc945154155bddf771"
    assert measure.sha256_file(measure.WAV) == measure.INPUT_SHA256


def test_run_stock_checks_the_input_before_the_checkpoint(tmp_path, monkeypatch):
    from export import run_stock

    wrong = tmp_path / "input_wav.wav"
    wrong.write_bytes(b"not the recorded input")
    monkeypatch.setattr(run_stock, "WAV", wrong)

    def checkpoint_reached():
        raise AssertionError("the checkpoint was reached before the input check")

    monkeypatch.setattr("export.export.ensure_checkpoint", checkpoint_reached)

    with pytest.raises(ValueError, match="SHA-256"):
        run_stock.run(tmp_path / "out.npy")


def test_measure_main_checks_the_input_before_the_checkpoint(tmp_path, monkeypatch):
    import sys

    from export import measure

    wrong = tmp_path / "input_wav.wav"
    wrong.write_bytes(b"not the recorded input")
    monkeypatch.setattr(measure, "WAV", wrong)
    monkeypatch.setattr(sys, "argv", ["measure.py"])

    def checkpoint_reached():
        raise AssertionError("the checkpoint was reached before the input check")

    monkeypatch.setattr(measure, "ensure_checkpoint", checkpoint_reached)

    with pytest.raises(ValueError, match="SHA-256"):
        measure.main()


def test_load_segment_rejects_an_input_with_a_wrong_hash(tmp_path, monkeypatch):
    from export import measure

    wrong = tmp_path / "input_wav.wav"
    wrong.write_bytes(b"not the recorded input")
    monkeypatch.setattr(measure, "WAV", wrong)

    with pytest.raises(ValueError, match="SHA-256"):
        measure.load_segment(1.0)
