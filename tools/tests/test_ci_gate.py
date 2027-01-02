"""Tests for .github/scripts/ci_gate.py with a fake run-list runner."""

from __future__ import annotations

import importlib.util
import json
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
SCRIPT = REPO_ROOT / ".github" / "scripts" / "ci_gate.py"


def load_tool():
    spec = importlib.util.spec_from_file_location("ci_gate", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    import sys
    sys.modules[module.__name__] = module
    spec.loader.exec_module(module)
    return module


GATE = load_tool()
COMMIT = "a" * 40


def runner_from(sequence):
    calls = []

    def run(cmd):
        calls.append(cmd)
        item = sequence[min(len(calls) - 1, len(sequence) - 1)]
        if isinstance(item, Exception):
            raise item
        if isinstance(item, tuple):
            return item
        body = json.dumps(item)
        return 0, body, ""

    return run, calls


def wait(sequence, max_seconds=90):
    run, calls = runner_from(sequence)
    sleeps = []
    ok, reason = GATE.wait_for_ci(
        COMMIT, run, max_seconds=max_seconds, poll_seconds=30,
        sleep=lambda s: sleeps.append(s),
        clock=iter(range(0, 100000, 30)).__next__,
    )
    return ok, reason, calls, sleeps


def test_success_goes_on():
    ok, reason, calls, _ = wait([[{"status": "completed", "conclusion": "success"}]])
    assert ok and "success" in reason
    assert "verify.yml" in " ".join(calls[0]) and COMMIT in " ".join(calls[0])


def test_docs_only_run_conclusion_success_goes_on():
    # A documentation-only commit skips the verify job. The run still
    # concludes success through the docs job. The gate reads the run.
    ok, _, _, _ = wait([[{"status": "completed", "conclusion": "success"}]])
    assert ok


def test_completed_failure_stops_at_once():
    ok, reason, _, sleeps = wait([[{"status": "completed", "conclusion": "failure"}]])
    assert not ok and "failure" in reason and sleeps == []


def test_running_then_success_waits_within_limit():
    ok, _, _, sleeps = wait([
        [{"status": "in_progress", "conclusion": None}],
        [{"status": "completed", "conclusion": "success"}],
    ])
    assert ok and sleeps == [30]


def test_missing_then_timeout_stops():
    ok, reason, _, _ = wait([[]], max_seconds=60)
    assert not ok and ("missing" in reason or "not success" in reason)


def test_gh_error_stops():
    ok, reason, _, _ = wait([(1, "", "boom")])
    assert not ok and "unknown" in reason


def test_cancelled_stops():
    ok, reason, _, sleeps = wait([[{"status": "completed", "conclusion": "cancelled"}]])
    assert not ok and sleeps == []
