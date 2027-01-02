"""Tests for .github/scripts/release_resolve.py pure core."""

from __future__ import annotations

import importlib.util
from pathlib import Path

import pytest

REPO_ROOT = Path(__file__).resolve().parents[2]
SCRIPT = REPO_ROOT / ".github" / "scripts" / "release_resolve.py"

SHA = "a" * 40
LAST = {"tag": "v0.1.0", "version": "0.1.0", "sha": "b" * 40}


def load_tool():
    spec = importlib.util.spec_from_file_location("release_resolve", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    import sys
    sys.modules[module.__name__] = module
    spec.loader.exec_module(module)
    return module


RESOLVE = load_tool()


def state(**over):
    base = {
        "event_name": "push", "ref_type": "tag", "ref_name": "v0.1.0",
        "sha": SHA, "input_version": "", "input_commit": "", "input_channel": "",
        "input_publish": "", "input_bump": "patch",
        "last_stable": LAST, "holders": {}, "on_master": True,
    }
    base.update(over)
    return base


def holders(version="0.1.0"):
    return {"Cargo.toml": version, "package.json": version}


def test_gather_uses_releases_api_for_target_commit():
    calls = []

    def runner(cmd):
        calls.append(cmd)
        if "releases" in " ".join(cmd):
            return 0, '{"tagName":"v0.1.0","isDraft":false,"isPrerelease":false,' \
                      '"targetCommitish":"' + "b" * 40 + '","createdAt":"2027-01-02T00:00:00Z"}', ""
        return 0, "", ""

    import os

    old = {k: os.environ.get(k) for k in
           ("GITHUB_REPOSITORY", "EVENT_NAME", "REF_TYPE", "REF_NAME", "SHA")}
    os.environ.update(GITHUB_REPOSITORY="x/y", EVENT_NAME="push",
                      REF_TYPE="branch", REF_NAME="build/release-proof", SHA=SHA)
    try:
        state = RESOLVE.gather(runner)
    finally:
        for key, value in old.items():
            if value is None:
                os.environ.pop(key, None)
            else:
                os.environ[key] = value
    assert state["last_stable"]["version"] == "0.1.0"
    assert "target_commitish" in " ".join(calls[0])
    assert "--paginate" in " ".join(calls[0])


def test_publish_paths_check_version_order_and_master():
    published = ["0.1.0", "0.1.1-nightly.20270108"]
    # Manual publish with a backwards version stops in resolve.
    with pytest.raises(RESOLVE.ResolveError, match="higher"):
        RESOLVE.resolve(state(
            event_name="workflow_dispatch", ref_type="branch",
            ref_name="master", input_version="0.0.1", input_publish="true",
            holders=holders(), last_stable=LAST,
            published_versions=published))
    # A called publish run checks the same order.
    with pytest.raises(RESOLVE.ResolveError, match="higher"):
        RESOLVE.resolve(state(
            event_name="workflow_call", ref_type="branch", ref_name="master",
            input_version="0.1.0", input_commit=SHA, input_channel="stable",
            input_publish="true", holders=holders(), last_stable=LAST,
            published_versions=published))
    # Build-only runs carry no order check.
    out = RESOLVE.resolve(state(
        event_name="workflow_call", ref_type="branch", ref_name="master",
        input_version="0.0.1", input_commit=SHA, input_channel="stable",
        input_publish="false", holders=holders(), last_stable=LAST,
        published_versions=published))
    assert out["publish"] == "false"
    # A called publish run off master stops.
    with pytest.raises(RESOLVE.ResolveError, match="master"):
        RESOLVE.resolve(state(
            event_name="workflow_call", ref_type="branch", ref_name="master",
            input_version="0.1.2", input_commit=SHA, input_channel="stable",
            input_publish="true", holders=holders(), last_stable=LAST,
            published_versions=published, on_master=False))
    # Before the first stable release nothing stands in the way.
    out = RESOLVE.resolve(state(
        event_name="workflow_call", ref_type="branch", ref_name="master",
        input_version="0.1.0", input_commit=SHA, input_channel="stable",
        input_publish="true", holders=holders(), last_stable=None,
        published_versions=[]))
    assert out["publish"] == "true"
    # A nightly publish after its stable stands published stops.
    with pytest.raises(RESOLVE.ResolveError, match="higher"):
        RESOLVE.resolve(state(
            event_name="workflow_call", ref_type="branch", ref_name="master",
            input_version="0.1.1-nightly.20270109", input_commit=SHA,
            input_channel="nightly", input_publish="true",
            holders=holders(), last_stable=LAST,
            published_versions=["0.1.1"]))


def test_release_version_refuses_build_metadata():
    with pytest.raises(RESOLVE.ResolveError, match="build metadata"):
        RESOLVE.resolve(state(
            event_name="workflow_dispatch", ref_type="branch",
            ref_name="master", input_version="0.1.0+build.5",
            holders=holders(), last_stable=LAST, published_versions=[]))


def test_tag_push_requires_files_equal_and_master():
    out = RESOLVE.resolve(state(holders=holders(), last_stable=None))
    assert out["version"] == "0.1.0" and out["publish"] == "true"
    assert out["commit"] == SHA and out["prerelease"] == "false"
    with pytest.raises(RESOLVE.ResolveError) as err:
        RESOLVE.resolve(state(holders=holders("0.2.0"), last_stable=None))
    msg = str(err.value)
    assert "package.json" in msg and "0.2.0" in msg and "0.1.0" in msg
    with pytest.raises(RESOLVE.ResolveError, match="master"):
        RESOLVE.resolve(state(holders=holders(), last_stable=None, on_master=False))


def test_tag_push_refuses_non_semver_and_backwards():
    with pytest.raises(RESOLVE.ResolveError):
        RESOLVE.resolve(state(ref_name="v1.2", holders=holders(), last_stable=None))
    with pytest.raises(RESOLVE.ResolveError, match="higher"):
        RESOLVE.resolve(state(ref_name="v0.1.0", holders=holders()))
    out = RESOLVE.resolve(state(ref_name="v1.0.0-rc.1", holders=holders("1.0.0-rc.1")))
    assert out["prerelease"] == "true" and out["channel"] == "stable"
    nightly = RESOLVE.resolve(state(
        ref_name="v0.1.1-nightly.20270108",
        holders=holders("0.1.1-nightly.20270108")))
    assert nightly["channel"] == "nightly" and nightly["prerelease"] == "true"
    assert nightly["deb_version"] == "0.1.1~nightly.20270108"


def test_proof_push_builds_files_version_without_publish():
    out = RESOLVE.resolve(state(
        event_name="push", ref_type="branch", ref_name="build/release-proof",
        holders=holders("0.1.0"), last_stable=LAST))
    assert out["publish"] == "false" and out["version"] == "0.1.0"


def test_workflow_call_from_scheduler():
    out = RESOLVE.resolve(state(
        event_name="workflow_call", ref_type="branch", ref_name="master",
        input_version="0.1.1-nightly.20270108", input_commit=SHA,
        input_channel="nightly", input_publish="true",
        holders=holders("0.1.0"), last_stable=LAST))
    assert out["publish"] == "true" and out["channel"] == "nightly"
    assert out["tag"] == "v0.1.1-nightly.20270108"
    with pytest.raises(RESOLVE.ResolveError):
        RESOLVE.resolve(state(
            event_name="workflow_call", ref_type="branch", ref_name="master",
            input_version="0.1.2", input_commit=SHA, input_channel="nightly",
            input_publish="true", holders=holders(), last_stable=LAST))


def test_manual_dispatch_defaults_to_dry_run_and_bumps():
    out = RESOLVE.resolve(state(
        event_name="workflow_dispatch", ref_type="branch", ref_name="master",
        input_bump="minor", holders=holders(), last_stable=LAST))
    assert out["publish"] == "false" and out["version"] == "0.2.0"
    explicit = RESOLVE.resolve(state(
        event_name="workflow_dispatch", ref_type="branch", ref_name="master",
        input_version="0.1.1-nightly.20270108", holders=holders(),
        last_stable=LAST))
    assert explicit["channel"] == "nightly" and explicit["publish"] == "false"
    publish = RESOLVE.resolve(state(
        event_name="workflow_dispatch", ref_type="branch", ref_name="master",
        input_publish="true", holders=holders(), last_stable=None))
    assert publish["publish"] == "true" and publish["version"] == "0.1.1"
    with pytest.raises(RESOLVE.ResolveError, match="master"):
        RESOLVE.resolve(state(
            event_name="workflow_dispatch", ref_type="branch",
            ref_name="build/release-proof", input_publish="true",
            holders=holders(), last_stable=None))


def test_holders_must_agree_each_other_in_call_modes():
    bad = {"Cargo.toml": "0.1.0", "package.json": "0.2.0"}
    with pytest.raises(RESOLVE.ResolveError) as err:
        RESOLVE.resolve(state(
            event_name="workflow_call", ref_type="branch", ref_name="master",
            input_version="0.1.1", input_commit=SHA, input_channel="stable",
            input_publish="true", holders=bad, last_stable=LAST))
    assert "package.json" in str(err.value)
