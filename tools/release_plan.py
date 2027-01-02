#!/usr/bin/env python3
"""Plan one nightly or stable release. Pure logic plus a gh gather.

The scheduled workflows write no version commit. The plan reads the
published releases and the tags of the default branch, then prints
``action=build`` with a version and a tag, or ``action=skip`` with one
reason line. A schedule stops in the plan until a first stable
release stands published. A manual start may pass that guard,
because the owner asked for that one run by hand.

Philippine time is UTC+8 with no daylight saving change. The nightly
date is the Philippine date of the run.

Run from the repository root:

    python tools/release_plan.py --channel nightly
    python tools/release_plan.py --channel stable --bump minor
    python tools/release_plan.py --retention-only

State for tests: ``--state state.json`` reads head_sha, date_ph,
releases, and tags from the file instead of calling gh.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import subprocess
import sys
from datetime import date, datetime, timedelta, timezone
from pathlib import Path

HERE = Path(__file__).resolve().parent


def _load_set_version():
    spec = importlib.util.spec_from_file_location("set_version", HERE / "set_version.py")
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    sys.modules["set_version"] = module
    spec.loader.exec_module(module)
    return module


SV = _load_set_version()


def philippine_date(moment: datetime) -> date:
    if moment.tzinfo is None:
        moment = moment.replace(tzinfo=timezone.utc)
    return (moment.astimezone(timezone.utc) + timedelta(hours=8)).date()


def nightly_version(last_stable_version: str, ph_date: date) -> str:
    base = SV.bump_semver(last_stable_version, "patch")
    return f"{base}-nightly.{ph_date.strftime('%Y%m%d')}"


def next_stable_version(last_stable_version: str, part: str = "patch") -> str:
    return SV.bump_semver(last_stable_version, part)


def _skip(channel: str, reason: str) -> dict:
    return {"action": "skip", "channel": channel, "version": "", "tag": "",
            "reason": reason}


def _build(channel: str, version: str) -> dict:
    return {"action": "build", "channel": channel, "version": version,
            "tag": "v" + version, "reason": ""}


def plan(channel: str, *, head_sha: str, ph_date: date, last_stable: dict | None,
         last_nightly: dict | None, nightly_tag_shas: dict[str, str],
         bump: str = "patch", scheduled: bool = True,
         fallback_version: str | None = None,
         stable_tag_shas: dict[str, str] | None = None) -> dict:
    if channel not in ("stable", "nightly"):
        raise ValueError(f"unknown channel {channel!r}")
    if last_stable is None:
        if scheduled:
            return _skip(channel, "no stable release yet; schedules stop until "
                                  "the first stable release is published")
        # A manual nightly build before the first stable takes the
        # file version as its base. It publishes only on an explicit
        # publish start, so the guard for schedules still holds.
        base = fallback_version if channel == "nightly" else None
    else:
        base = last_stable["version"]
    if channel == "stable":
        if base is None:
            # Manual first stable: handled by resolve, not by this plan.
            return _skip(channel, "no stable release yet")
        # Step over a stable tag with no release at an older commit.
        # The base is the higher of the newest published stable and
        # the newest stable git tag. An orphan tag at the head
        # repairs at its own version.
        base_version, base_sha, base_kind = base, last_stable["sha"], "published"
        for tag, sha in (stable_tag_shas or {}).items():
            try:
                tag_version = SV.parse_tag(tag)
            except ValueError:
                continue
            if SV.compare_semver(tag_version, base_version) > 0:
                base_version, base_sha, base_kind = tag_version, sha, "tag"
        if base_kind == "published" and head_sha == base_sha:
            return _skip(channel, "nothing changed since the last stable release")
        if base_kind == "tag" and head_sha == base_sha:
            return _build(channel, base_version)
        return _build(channel, next_stable_version(base_version, bump))
    # Nightly.
    if base is None:
        return _skip(channel, "no stable release yet")
    if last_stable and head_sha == last_stable["sha"]:
        return _skip(channel, "nothing changed since the last stable release")
    if last_nightly and head_sha == last_nightly["sha"]:
        return _skip(channel, "nothing changed since the last nightly release")
    version = nightly_version(base, ph_date)
    tag = "v" + version
    existing = nightly_tag_shas.get(tag)
    if existing is not None and existing != head_sha:
        return _skip(channel, f"nightly tag {tag} already exists for this date")
    return _build(channel, version)


def _published(releases: list[dict]) -> list[dict]:
    return [r for r in releases if not r.get("isDraft")]


def _newest(releases: list[dict]) -> dict | None:
    if not releases:
        return None
    return max(releases, key=lambda r: (r.get("createdAt", ""), r.get("tagName", "")))


def _entry(release: dict) -> dict:
    tag = release["tagName"]
    return {"tag": tag, "version": SV.parse_tag(tag),
            "sha": release.get("targetCommitish", "")}


def derive_last_stable(releases: list[dict]) -> dict | None:
    # The highest stable by semantic version, not the newest by
    # creation date. A later-created lower release must not move
    # the base backwards.
    candidates = []
    for release in _published(releases):
        if release.get("isPrerelease"):
            continue
        try:
            version = SV.parse_tag(release.get("tagName", ""))
        except ValueError:
            continue
        candidates.append((version, release))
    if not candidates:
        return None
    import functools

    version, release = max(
        candidates,
        key=functools.cmp_to_key(lambda a, b: SV.compare_semver(a[0], b[0])))
    return _entry(release)


def derive_last_nightly(releases: list[dict]) -> dict | None:
    candidates = [r for r in _published(releases)
                  if SV.is_nightly_tag(r.get("tagName", ""))]
    newest = _newest(candidates)
    return _entry(newest) if newest else None


def select_retention_deletions(candidates: list[dict], keep: int = 7) -> list[str]:
    # Drafts never count toward the keep count and never delete.
    nightly = [c for c in candidates
               if not c.get("isDraft") and SV.is_nightly_tag(c.get("tagName", ""))]
    nightly.sort(key=lambda c: (c.get("createdAt", ""), c.get("tagName", "")),
                 reverse=True)
    return [c["tagName"] for c in nightly[keep:]]


def default_runner(cmd: list[str]) -> tuple[int, str, str]:
    result = subprocess.run(cmd, capture_output=True, text=True)
    return result.returncode, result.stdout, result.stderr


def _ndjson(out: str) -> list:
    text = (out or "").strip()
    if not text:
        return []
    if text.startswith("["):
        return json.loads(text)
    return [json.loads(line) for line in text.splitlines() if line.strip()]


def gather_state(runner, repo: str, head_sha: str) -> dict:
    # The releases API carries target_commitish. The release list
    # command has no such field. With --paginate and --jq '.[] | ...'
    # gh prints one JSON object per line across all pages.
    rc, out, err = runner([
        "gh", "api", "--paginate", f"repos/{repo}/releases", "--jq",
        ".[] | {tagName: .tag_name, isDraft: .draft, "
        "isPrerelease: .prerelease, targetCommitish: .target_commitish, "
        "createdAt: .created_at}"])
    if rc != 0:
        raise RuntimeError(f"gh api releases failed: {err.strip()}")
    releases = _ndjson(out)
    rc, out, err = runner([
        "gh", "api", "--paginate", f"repos/{repo}/tags", "--jq",
        ".[] | {name: .name, sha: .commit.sha}"])
    if rc != 0:
        raise RuntimeError(f"gh api tags failed: {err.strip()}")
    tags = _ndjson(out)
    return {"head_sha": head_sha, "releases": releases, "tags": tags}


def plan_from_state(channel: str, state: dict, bump: str = "patch",
                    scheduled: bool = True,
                    fallback_version: str | None = None) -> dict:
    if state.get("date_ph"):
        digits = str(state["date_ph"])
        ph_date = date(int(digits[:4]), int(digits[4:6]), int(digits[6:8]))
    elif state.get("now_utc"):
        moment = datetime.fromisoformat(str(state["now_utc"]).replace("Z", "+00:00"))
        ph_date = philippine_date(moment)
    else:
        ph_date = philippine_date(datetime.now(timezone.utc))
    releases = state.get("releases", [])
    nightly_tag_shas = {
        t["name"]: t.get("sha", "") for t in state.get("tags", [])
        if SV.is_nightly_tag(t.get("name", ""))
    }
    stable_tag_shas = {}
    for entry in state.get("tags", []):
        name = entry.get("name", "")
        try:
            version_text = SV.parse_tag(name)
        except ValueError:
            continue
        if not SV.is_prerelease_version(version_text):
            stable_tag_shas[name] = entry.get("sha", "")
    # A published nightly at the head is excluded from the tag collision
    # rule by the nothing-changed rule in plan().
    return plan(channel, head_sha=state.get("head_sha", ""), ph_date=ph_date,
                last_stable=derive_last_stable(releases),
                last_nightly=derive_last_nightly(releases),
                nightly_tag_shas=nightly_tag_shas, bump=bump,
                scheduled=scheduled, stable_tag_shas=stable_tag_shas,
                fallback_version=fallback_version or state.get("file_version"))


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--channel", choices=("stable", "nightly"))
    parser.add_argument("--bump", default="patch", choices=("patch", "minor", "major"))
    parser.add_argument("--state", help="read state JSON instead of gh")
    parser.add_argument("--retention-only", action="store_true")
    parser.add_argument("--retention-check", metavar="TAG",
                        help="exit 0 only for a tag of the exact nightly form")
    parser.add_argument("--scheduled", action="store_true",
                        help="apply the first-stable guard (the schedules)")
    args = parser.parse_args(argv)
    if args.retention_check:
        if SV.is_nightly_tag(args.retention_check):
            print(f"{args.retention_check} is a nightly tag")
            return 0
        print(f"::error::{args.retention_check} is not a nightly tag. "
              "The retention step deletes nothing.")
        return 1
    try:
        if args.state:
            state = json.loads(Path(args.state).read_text(encoding="utf-8"))
        else:
            repo = os.environ.get("GH_REPO") or os.environ.get("GITHUB_REPOSITORY", "")
            head = os.environ.get("HEAD_SHA") or os.environ.get("GITHUB_SHA", "")
            state = gather_state(default_runner, repo, head)
        if args.retention_only:
            for tag in select_retention_deletions(state.get("releases", [])):
                print(tag)
            return 0
        if not args.channel:
            parser.error("--channel is required")
        scheduled = args.scheduled or (
            os.environ.get("EVENT_NAME") != "workflow_dispatch")
        fallback = state.get("file_version")
        if not fallback:
            try:
                fallback = SV.common_version(Path.cwd())
            except ValueError:
                fallback = None
        result = plan_from_state(args.channel, state, bump=args.bump,
                                 scheduled=scheduled, fallback_version=fallback)
        outputs = {
            "action": result["action"], "version": result.get("version", ""),
            "tag": result.get("tag", ""), "channel": args.channel,
            "reason": " ".join(result.get("reason", "").split()),
        }
        line = " ".join(f"{k}={v}" for k, v in outputs.items() if v)
        print(line if result["action"] == "build" else
              f"skip: {outputs['reason']}")
        out_path = os.environ.get("GITHUB_OUTPUT")
        if out_path:
            with open(out_path, "a", encoding="utf-8") as handle:
                for key, value in outputs.items():
                    handle.write(f"{key}={value}\n")
        return 0
    except (RuntimeError, ValueError, json.JSONDecodeError) as exc:
        print(f"::error::{exc}")
        return 1


if __name__ == "__main__":
    sys.exit(main())
