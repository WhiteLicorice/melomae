#!/usr/bin/env python3
"""Resolve one release run: tag, version, commit, publish or not.

Modes:
- a pushed tag: publish. The tag must be semantic versioning with a
  leading v, the files must carry that version, the commit must
  stand on master, and a stable tag must stand above the last
  stable. A pre-release part makes a pre-release. A nightly part
  makes the nightly channel.
- workflow_call from a scheduler: the caller gives the version,
  the commit, and the channel. The files must agree with each
  other. The build sets the version at run time.
- workflow_dispatch on release.yml: a dry run by default. It
  builds and checks only. The owner sets publish on for a manual
  first stable. A publish start must run on master.
- a push to build/release-**: a proof run. It builds the file
  version and never publishes.

Usage: python3 .github/scripts/release_resolve.py
"""

from __future__ import annotations

import importlib.util
import json
import os
import subprocess
import sys
from pathlib import Path

ROOT = Path(os.environ.get("GITHUB_WORKSPACE") or Path.cwd()).resolve()


def _load(name: str, path: Path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


SV = _load("set_version", ROOT / "tools" / "set_version.py")


class ResolveError(RuntimeError):
    pass


def _holder_findings(holders: dict[str, str], expected: str | None) -> list[str]:
    findings = []
    reference = expected or holders.get("Cargo.toml", "")
    for rel, value in holders.items():
        if value != reference:
            if expected is not None:
                findings.append(
                    f"{rel}: version {value} does not equal tag version {expected}")
            else:
                findings.append(
                    f"{rel}: version {value} does not equal Cargo.toml version {reference}")
    return findings


def resolve(state: dict) -> dict:
    holders: dict[str, str] = state.get("holders", {})
    event = state.get("event_name", "")
    ref_type = state.get("ref_type", "")
    ref_name = state.get("ref_name", "")
    publish = "false"
    channel = "stable"
    version = ""
    commit = state.get("sha", "")
    last_stable = state.get("last_stable")

    def agree(expected: str | None = None) -> None:
        findings = _holder_findings(holders, expected)
        if findings:
            raise ResolveError("; ".join(findings))

    if event == "workflow_call":
        version = state.get("input_version", "")
        commit = state.get("input_commit", "")
        channel = state.get("input_channel", "")
        publish = "true" if state.get("input_publish") == "true" else "false"
        try:
            parsed = SV.parse_semver(version)
        except ValueError as exc:
            raise ResolveError(str(exc)) from exc
        if channel == "nightly" and not SV.is_nightly_version(version):
            raise ResolveError(
                f"nightly channel needs a nightly version, got {version}")
        if channel == "stable" and parsed.prerelease:
            raise ResolveError(
                f"stable channel needs a plain version, got {version}")
        if channel not in ("stable", "nightly"):
            raise ResolveError(f"unknown channel {channel!r}")
        if len(commit) != 40:
            raise ResolveError(f"caller commit must be a full SHA, got {commit!r}")
        agree(None)
    elif event == "push" and ref_type == "tag":
        tag = ref_name
        try:
            version = SV.parse_tag(tag)
        except ValueError as exc:
            raise ResolveError(f"tag {tag!r}: {exc}") from exc
        publish = "true"
        channel = "nightly" if SV.is_nightly_version(version) else "stable"
        agree(version)
        if not state.get("on_master", False):
            raise ResolveError(
                f"tag {tag} commit {commit} is not on master. "
                "Move the tag to a master commit.")
        if channel == "stable" and last_stable:
            if SV.compare_semver(version, last_stable["version"]) <= 0:
                raise ResolveError(
                    f"tag {tag} must be higher than the last stable "
                    f"{last_stable['tag']} ({last_stable['version']}).")
    elif event == "workflow_dispatch":
        publish = "true" if state.get("input_publish") == "true" else "false"
        if publish == "true" and ref_name != "master":
            raise ResolveError(
                f"a publish start must run on master, got branch {ref_name!r}")
        agree(None)
        given = state.get("input_version", "")
        if given:
            try:
                SV.parse_semver(given)
            except ValueError as exc:
                raise ResolveError(str(exc)) from exc
            version = given
        elif last_stable:
            version = SV.bump_semver(last_stable["version"],
                                     state.get("input_bump") or "patch")
        else:
            version = SV.bump_semver(holders.get("Cargo.toml", ""),
                                     state.get("input_bump") or "patch")
        channel = "nightly" if SV.is_nightly_version(version) else "stable"
    elif event == "push":
        agree(None)
        version = holders.get("Cargo.toml", "")
        channel = "nightly" if SV.is_nightly_version(version) else "stable"
    else:
        raise ResolveError(f"unknown event {event!r}")

    parsed = SV.parse_semver(version)
    if parsed.build:
        raise ResolveError(
            f"version {version} carries build metadata. "
            "A release version has no build metadata.")
    if publish == "true":
        # One order check for every publish path: the version must
        # stand above every published release, by semantic version.
        # Before the first stable release nothing stands in the way.
        published = state.get("published_versions")
        if published is None:
            published = [last_stable["version"]] if last_stable else []
        for other in published:
            if SV.compare_semver(version, other) <= 0:
                raise ResolveError(
                    f"version {version} must be higher than every published "
                    f"release. Published version {other} stands higher or equal.")
        if not state.get("on_master", False):
            raise ResolveError(
                f"publish commit {commit} is not on master. "
                "A publish run builds a master commit only.")
    return {
        "tag": "v" + version,
        "version": version,
        "deb_version": SV.deb_version(version),
        "commit": commit,
        "publish": publish,
        "prerelease": "true" if parsed.prerelease else "false",
        "channel": channel,
        "prev_stable_tag": last_stable["tag"] if last_stable else "",
        "prev_stable_sha": last_stable["sha"] if last_stable else "",
    }


def default_runner(cmd: list[str]) -> tuple[int, str, str]:
    result = subprocess.run(cmd, capture_output=True, text=True, cwd=str(ROOT))
    return result.returncode, result.stdout, result.stderr


def gather(runner) -> dict:
    env = os.environ
    # The releases API carries target_commitish. The release list
    # command has no such field. With --paginate and --jq '.[] | ...'
    # gh prints one JSON object per line across all pages.
    repo = env.get("GITHUB_REPOSITORY", "")
    rc, out, err = runner([
        "gh", "api", "--paginate", f"repos/{repo}/releases", "--jq",
        ".[] | {tagName: .tag_name, isDraft: .draft, "
        "isPrerelease: .prerelease, targetCommitish: .target_commitish, "
        "createdAt: .created_at}"])
    if rc != 0:
        raise ResolveError(f"gh api releases failed: {err.strip()}")
    text = (out or "").strip()
    if text.startswith("["):
        releases = json.loads(text)
    else:
        releases = [json.loads(line) for line in text.splitlines() if line.strip()]
    current_tag = env.get("REF_NAME", "") if env.get("REF_TYPE") == "tag" else ""
    # The last stable is the highest stable by semantic version,
    # not the newest by creation date.
    published_versions: list[str] = []
    last_stable = None
    for release in releases:
        if release.get("isDraft"):
            continue
        try:
            version = SV.parse_tag(release.get("tagName", ""))
        except ValueError:
            continue
        published_versions.append(version)
    stable = []
    for r in releases:
        if r.get("isDraft") or r.get("isPrerelease"):
            continue
        if r.get("tagName") == current_tag:
            continue
        try:
            SV.parse_tag(r.get("tagName", ""))
        except ValueError:
            continue
        stable.append(r)
    if stable:
        import functools

        newest = max(
            stable,
            key=functools.cmp_to_key(lambda a, b: SV.compare_semver(
                SV.parse_tag(a["tagName"]), SV.parse_tag(b["tagName"]))))
        try:
            last_stable = {"tag": newest["tagName"],
                           "version": SV.parse_tag(newest["tagName"]),
                           "sha": newest.get("targetCommitish", "")}
        except ValueError:
            last_stable = None
    # The ancestry check names the commit this run would publish:
    # the called commit when present, else the run commit.
    target_commit = env.get("INPUT_COMMIT") or env.get("SHA", "")
    rc, _, _ = runner(["git", "merge-base", "--is-ancestor",
                       target_commit, "origin/master"])
    holders = {}
    try:
        holders = SV.read_holder_versions(ROOT)
    except (OSError, ValueError) as exc:
        raise ResolveError(f"cannot read version holders: {exc}") from exc
    return {
        "event_name": env.get("EVENT_NAME", ""),
        "ref_type": env.get("REF_TYPE", ""),
        "ref_name": env.get("REF_NAME", ""),
        "sha": env.get("SHA", ""),
        "input_version": env.get("INPUT_VERSION", ""),
        "input_commit": env.get("INPUT_COMMIT", ""),
        "input_channel": env.get("INPUT_CHANNEL", ""),
        "input_publish": env.get("INPUT_PUBLISH", ""),
        "input_bump": env.get("INPUT_BUMP", "patch"),
        "last_stable": last_stable,
        "published_versions": published_versions,
        "holders": holders,
        "on_master": rc == 0,
    }


def main() -> int:
    try:
        result = resolve(gather(default_runner))
    except ResolveError as exc:
        print(f"::error::{exc}")
        return 1
    for key, value in result.items():
        print(f"{key}={value}")
    out_path = os.environ.get("GITHUB_OUTPUT")
    if out_path:
        with open(out_path, "a", encoding="utf-8") as handle:
            for key, value in result.items():
                handle.write(f"{key}={value}\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
