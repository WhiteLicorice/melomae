"""Tests for tools/release_plan.py: the two channels, retention, resolve."""

from __future__ import annotations

import importlib.util
from datetime import datetime, timezone
from pathlib import Path

import pytest

SCRIPT_DIR = Path(__file__).resolve().parents[1]
REPO_ROOT = Path(__file__).resolve().parents[2]


def load(name: str, path: Path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    import sys
    sys.modules[module.__name__] = module
    spec.loader.exec_module(module)
    return module


PLAN = load("release_plan", SCRIPT_DIR / "release_plan.py")

HEAD = "a" * 40
NEWER = "b" * 40
STABLE = {"tag": "v0.1.0", "version": "0.1.0", "sha": HEAD}
DATE = PLAN.philippine_date(datetime(2027, 1, 7, 18, 0, tzinfo=timezone.utc))


def test_philippine_date_boundaries():
    assert DATE.isoformat() == "2027-01-08"
    before = datetime(2027, 1, 7, 15, 59, tzinfo=timezone.utc)  # 23:59 PH
    after = datetime(2027, 1, 7, 16, 1, tzinfo=timezone.utc)  # 00:01 PH next day
    assert PLAN.philippine_date(before).isoformat() == "2027-01-07"
    assert PLAN.philippine_date(after).isoformat() == "2027-01-08"
    year = datetime(2027, 12, 31, 16, 0, tzinfo=timezone.utc)
    assert PLAN.philippine_date(year).isoformat() == "2028-01-01"


def test_no_stable_yet_schedules_stop():
    for channel in ("stable", "nightly"):
        out = PLAN.plan(channel, head_sha=NEWER, ph_date=DATE, last_stable=None,
                        last_nightly=None, nightly_tag_shas={})
        assert out["action"] == "skip"
        assert "first stable" in out["reason"]


def test_manual_nightly_before_first_stable_uses_file_version():
    out = PLAN.plan("nightly", head_sha=NEWER, ph_date=DATE, last_stable=None,
                    last_nightly=None, nightly_tag_shas={}, scheduled=False,
                    fallback_version="0.1.0")
    assert out["action"] == "build"
    assert out["version"] == "0.1.1-nightly.20270108"
    # The schedule still stops without a stable release.
    out = PLAN.plan("nightly", head_sha=NEWER, ph_date=DATE, last_stable=None,
                    last_nightly=None, nightly_tag_shas={}, scheduled=True,
                    fallback_version="0.1.0")
    assert out["action"] == "skip"


def test_nightly_base_is_newest_published_stable_never_a_bare_tag():
    # v0.1.0 published. v0.1.1 tagged, run failed, no release. One
    # more commit. The nightly base is the published 0.1.0, so the
    # nightly is 0.1.1-nightly.DATE and v0.1.1 can still publish.
    releases = [{"tagName": "v0.1.0", "isDraft": False, "isPrerelease": False,
                 "targetCommitish": HEAD, "createdAt": "2027-01-02T00:00:00Z"}]
    state = {
        "head_sha": NEWER, "date_ph": "20270108", "releases": releases,
        "tags": [{"name": "v0.1.0", "sha": HEAD},
                 {"name": "v0.1.1", "sha": "d" * 40}],
    }
    out = PLAN.plan_from_state("nightly", state)
    assert out["action"] == "build"
    assert out["version"] == "0.1.1-nightly.20270108"


def test_stable_plan_with_failed_tag_ahead():
    # Superseded by M1: the weekly plan steps over the orphan tag.
    out = PLAN.plan("stable", head_sha=NEWER, ph_date=DATE, last_stable=STABLE,
                    last_nightly=None, nightly_tag_shas={},
                    stable_tag_shas={"v0.1.1": "d" * 40})
    assert out["action"] == "build" and out["version"] == "0.1.2"


def test_weekly_steps_over_orphan_tag_two_weeks():
    # Week 1: v0.1.0 published, v0.1.1 orphan tag behind the head.
    # The weekly plan builds v0.1.2. Week 2: v0.1.2 published, the
    # orphan still stands. The weekly plan builds v0.1.3.
    orphan = "d" * 40
    tags = [{"name": "v0.1.0", "sha": HEAD}, {"name": "v0.1.1", "sha": orphan}]
    week1 = {"head_sha": NEWER, "date_ph": "20270108",
             "releases": [{"tagName": "v0.1.0", "isDraft": False,
                           "isPrerelease": False, "targetCommitish": HEAD,
                           "createdAt": "2027-01-02T00:00:00Z"}],
             "tags": tags}
    out = PLAN.plan_from_state("stable", week1)
    assert out["action"] == "build" and out["version"] == "0.1.2"
    week2_tags = tags + [{"name": "v0.1.2", "sha": NEWER}]
    week2 = {"head_sha": "c" * 40, "date_ph": "20270115",
             "releases": week1["releases"] + [
                 {"tagName": "v0.1.2", "isDraft": False, "isPrerelease": False,
                  "targetCommitish": NEWER, "createdAt": "2027-01-09T00:00:00Z"}],
             "tags": week2_tags}
    out = PLAN.plan_from_state("stable", week2)
    assert out["action"] == "build" and out["version"] == "0.1.3"
    # The nightly base stays on the published releases throughout.
    out = PLAN.plan_from_state("nightly", week2)
    assert out["version"] == "0.1.3-nightly.20270115"


def test_weekly_repairs_orphan_tag_at_head():
    orphan = "d" * 40
    state = {"head_sha": orphan, "date_ph": "20270108",
             "releases": [{"tagName": "v0.1.0", "isDraft": False,
                           "isPrerelease": False, "targetCommitish": HEAD,
                           "createdAt": "2027-01-02T00:00:00Z"}],
             "tags": [{"name": "v0.1.0", "sha": HEAD},
                      {"name": "v0.1.1", "sha": orphan}]}
    out = PLAN.plan_from_state("stable", state)
    assert out["action"] == "build" and out["version"] == "0.1.1"


def test_derive_last_stable_by_semver_not_creation_date():
    releases = [
        {"tagName": "v0.2.0", "isDraft": False, "isPrerelease": False,
         "targetCommitish": "e" * 40, "createdAt": "2027-01-02T00:00:00Z"},
        {"tagName": "v0.1.1", "isDraft": False, "isPrerelease": False,
         "targetCommitish": HEAD, "createdAt": "2027-01-09T00:00:00Z"},
    ]
    assert PLAN.derive_last_stable(releases)["version"] == "0.2.0"


def test_stable_nothing_changed_then_patch():
    same = PLAN.plan("stable", head_sha=HEAD, ph_date=DATE, last_stable=STABLE,
                     last_nightly=None, nightly_tag_shas={})
    assert same["action"] == "skip"
    out = PLAN.plan("stable", head_sha=NEWER, ph_date=DATE, last_stable=STABLE,
                    last_nightly=None, nightly_tag_shas={})
    assert out == {**out, "action": "build", "version": "0.1.1", "tag": "v0.1.1",
                   "channel": "stable"}


def test_stable_same_week_as_hand_tag():
    hand = {"tag": "v0.1.1", "version": "0.1.1", "sha": NEWER}
    out = PLAN.plan("stable", head_sha=NEWER, ph_date=DATE, last_stable=hand,
                    last_nightly=None, nightly_tag_shas={})
    assert out["action"] == "skip"
    out = PLAN.plan("stable", head_sha="c" * 40, ph_date=DATE, last_stable=hand,
                    last_nightly=None, nightly_tag_shas={})
    assert out["version"] == "0.1.2"


def test_nightly_after_stable_and_nothing_changed():
    out = PLAN.plan("nightly", head_sha=NEWER, ph_date=DATE, last_stable=STABLE,
                    last_nightly=None, nightly_tag_shas={})
    assert out["action"] == "build"
    assert out["version"] == "0.1.1-nightly.20270108"
    assert out["tag"] == "v0.1.1-nightly.20270108"
    same_as_stable = PLAN.plan("nightly", head_sha=HEAD, ph_date=DATE,
                               last_stable=STABLE, last_nightly=None,
                               nightly_tag_shas={})
    assert same_as_stable["action"] == "skip"
    night = {"tag": "v0.1.1-nightly.20270108", "version": "0.1.1-nightly.20270108",
             "sha": NEWER}
    same_as_night = PLAN.plan("nightly", head_sha=NEWER, ph_date=DATE,
                              last_stable=STABLE, last_nightly=night,
                              nightly_tag_shas={night["tag"]: NEWER})
    assert same_as_night["action"] == "skip"


def test_two_nights_one_day():
    # A published nightly tag for today at a different commit: skip today.
    tags = {"v0.1.1-nightly.20270108": "d" * 40}
    out = PLAN.plan("nightly", head_sha=NEWER, ph_date=DATE, last_stable=STABLE,
                    last_nightly=None, nightly_tag_shas=tags)
    assert out["action"] == "skip"
    assert "already exists" in out["reason"]
    # The same tag at the head commit but unpublished (failed run): repair.
    tags = {"v0.1.1-nightly.20270108": NEWER}
    out = PLAN.plan("nightly", head_sha=NEWER, ph_date=DATE, last_stable=STABLE,
                    last_nightly=None, nightly_tag_shas=tags)
    assert out["action"] == "build"
    assert out["version"] == "0.1.1-nightly.20270108"


def test_nightly_year_change():
    date = PLAN.philippine_date(datetime(2027, 12, 31, 16, 0, tzinfo=timezone.utc))
    out = PLAN.plan("nightly", head_sha=NEWER, ph_date=date, last_stable=STABLE,
                    last_nightly=None, nightly_tag_shas={})
    assert out["version"] == "0.1.1-nightly.20280101"


def test_derive_last_stable_and_nightly():
    releases = [
        {"tagName": "v0.1.1-nightly.20270108", "isDraft": False, "isPrerelease": True,
         "targetCommitish": NEWER, "createdAt": "2027-01-07T18:00:00Z"},
        {"tagName": "v0.1.0", "isDraft": False, "isPrerelease": False,
         "targetCommitish": HEAD, "createdAt": "2027-01-02T00:00:00Z"},
        {"tagName": "v0.2.0", "isDraft": True, "isPrerelease": False,
         "targetCommitish": "e" * 40, "createdAt": "2027-01-09T00:00:00Z"},
    ]
    assert PLAN.derive_last_stable(releases)["tag"] == "v0.1.0"
    assert PLAN.derive_last_nightly(releases)["tag"] == "v0.1.1-nightly.20270108"
    assert PLAN.derive_last_stable(releases[2:]) is None


def test_gather_uses_releases_api_for_target_commit():
    calls = []

    def runner(cmd):
        calls.append(cmd)
        if "releases" in " ".join(cmd):
            return 0, '{"tagName":"v0.1.0","isDraft":false,"isPrerelease":false,' \
                      '"targetCommitish":"' + HEAD + '","createdAt":"2027-01-02T00:00:00Z"}', ""
        return 0, "", ""

    state = PLAN.gather_state(runner, "x/y", NEWER)
    assert state["head_sha"] == NEWER
    assert state["releases"][0]["targetCommitish"] == HEAD
    joined = " ".join(calls[0])
    assert "repos/x/y/releases" in joined and "target_commitish" in joined
    assert "--paginate" in joined and "per_page" not in joined
    assert "release list" not in joined


def test_retention_deletes_only_exact_nightly_beyond_seven():
    candidates = []
    for day in range(1, 11):
        tag = f"v0.1.1-nightly.202701{day:02d}"
        candidates.append({"tagName": tag, "createdAt": f"2027-01-{day:02d}T18:00:00Z"})
    for tag in ["v0.1.1", "v1.0.0-rc.1", "v0.1.1-nightly.20271301",
                "v0.1.1-nightly.20270108.1", "v0.1.1-Nightly.20270109"]:
        candidates.append({"tagName": tag, "createdAt": "2027-02-01T00:00:00Z"})
    # A draft nightly never counts toward the keep count.
    candidates.append({"tagName": "v0.1.1-nightly.20270111", "isDraft": True,
                       "createdAt": "2027-01-11T18:00:00Z"})
    delete = PLAN.select_retention_deletions(candidates, keep=7)
    assert delete == ["v0.1.1-nightly.20270103", "v0.1.1-nightly.20270102",
                      "v0.1.1-nightly.20270101"]
    assert PLAN.select_retention_deletions(candidates, keep=10) == []
