#!/usr/bin/env python3
"""Create or fill the draft release of a tag, then stop.

The workflow publishes the draft in a separate step. This script
never publishes and never deletes a release. It deletes draft
assets whose names the new build does not carry, so no old file
stays on the draft. It sets the draft target and notes again, so
a draft of an earlier run never publishes new files under an old
commit. A failed upload leaves the draft unpublished. A second
run fills the same draft.

Usage:
    python3 .github/scripts/publish_release.py            # publish step
    python3 .github/scripts/publish_release.py --prepare-assets \
        --downloads downloads --asset-dir release-assets --version 0.1.0
    python3 .github/scripts/publish_release.py --write-notes \
        --tag v0.1.1 --channel stable --prev-tag v0.1.0 \
        --compare-json compare.json --out release-notes.md

Environment for the publish step: GH_REPO, TAG, COMMIT, PRERELEASE,
ASSET_DIR, NOTES_FILE. GH_BIN overrides the gh program (tests).
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import subprocess
import sys
from pathlib import Path

ROOT = Path(os.environ.get("GITHUB_WORKSPACE") or Path.cwd()).resolve()


def _load_sv():
    spec = importlib.util.spec_from_file_location(
        "set_version", ROOT / "tools" / "set_version.py")
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    sys.modules["set_version"] = module
    spec.loader.exec_module(module)
    return module


SV = _load_sv()


def real_runner(env: dict):
    gh_bin = env.get("GH_BIN", "gh")

    def run(args: list[str]) -> tuple[int, str, str]:
        cmd = [gh_bin, *args]
        if gh_bin.endswith(".py"):
            cmd = [sys.executable, gh_bin, *args]
        result = subprocess.run(cmd, capture_output=True, text=True,
                                cwd=str(ROOT),
                                env={**os.environ, **env})
        return result.returncode, result.stdout, result.stderr

    return run


def generate_notes(channel: str, version: str, commits: list[str],
                   prev_tag: str = "") -> str:
    lines: list[str] = []
    if channel == "nightly":
        lines.append(f"Nightly build of Melomae {version}. "
                     "Use the latest stable release for daily use.")
    else:
        lines.append(f"# Melomae v{version}")
        lines.append("")
        if prev_tag:
            lines.append(f"## What changed since {prev_tag}")
        else:
            lines.append("## What changed")
    if prev_tag:
        lines.append("")
        lines.append(f"Commits since {prev_tag}:")
    if commits:
        lines.append("")
        for commit in commits:
            lines.append(f"- {commit}")
    lines.append("")
    return "\n".join(lines)


def choose_notes(root: Path, tag: str, generated: str) -> str:
    curated = root / "docs" / "releases" / f"{tag}.md"
    if curated.is_file():
        return curated.read_text(encoding="utf-8")
    return generated


def commits_from_compare(payload: dict) -> list[str]:
    commits = []
    for entry in payload.get("commits", []):
        message = (entry.get("commit") or {}).get("message", "").splitlines()
        subject = message[0].strip() if message else ""
        sha = str(entry.get("sha", ""))[:7]
        if subject:
            commits.append(f"{subject} ({sha})" if sha else subject)
    return commits


def prepare_assets(downloads: Path, asset_dir: Path, version: str) -> int:
    names = SV.asset_names(version)
    found: dict[str, Path] = {}
    problems: list[str] = []
    patterns = {
        "windows": ("*.exe", names["windows"]),
        "deb": ("*.deb", names["deb"]),
        "appimage": ("*.AppImage", names["appimage"]),
    }
    for key, (pattern, wanted) in patterns.items():
        hits = sorted(p for p in downloads.rglob(pattern) if p.is_file())
        if len(hits) != 1:
            problems.append(
                f"expected one {pattern} under {downloads}, found {len(hits)}")
            continue
        found[key] = hits[0]
        if hits[0].name != wanted:
            problems.append(
                f"{key} file is {hits[0].name}, but version {version} "
                f"needs {wanted}")
    if problems:
        for problem in problems:
            print(f"::error::{problem}")
        return 1
    asset_dir.mkdir(parents=True, exist_ok=True)
    copied = []
    for key, source in found.items():
        target = asset_dir / names[key]
        target.write_bytes(source.read_bytes())
        copied.append(target)
        print(f"asset {target.name} ({target.stat().st_size} bytes)")
    sums = SV.write_sha256sums(copied, asset_dir / names["sums"])
    print(sums, end="")
    return 0


def publish(env: dict, runner) -> int:
    tag = env.get("TAG", "")
    commit = env.get("COMMIT", "")
    repo = env.get("GH_REPO", "")
    prerelease = env.get("PRERELEASE", "false") == "true"
    notes_file = env.get("NOTES_FILE", "release-notes.md")
    asset_dir = Path(env.get("ASSET_DIR", "release-assets"))
    if not tag.startswith("v"):
        print(f"::error::TAG must start with v, got {tag!r}")
        return 1
    version = tag[1:]
    try:
        expected = SV.asset_filenames(version)
    except ValueError as exc:
        print(f"::error::{exc}")
        return 1
    paths = [asset_dir / name for name in expected]
    missing = [str(p) for p in paths if not p.is_file()]
    if missing:
        print(f"::error::missing assets: {', '.join(missing)}. "
              "Nothing was published.")
        return 1
    sums_problems = SV.verify_sha256sums(asset_dir, asset_dir / "SHA256SUMS.txt")
    if sums_problems:
        for problem in sums_problems:
            print(f"::error::{problem}. Nothing was published.")
        return 1

    rc, out, err = runner([
        "api", f"repos/{repo}/commits/{tag}", "--jq", ".sha"])
    if rc == 0:
        if out.strip() != commit:
            print(f"::error::tag {tag} points at {out.strip()}, not at "
                  f"{commit}. Nothing was published.")
            return 1
    elif "HTTP 404" not in (out + err) and "No commit found" not in (out + err):
        print(f"::error::could not check tag {tag}: {(out + err).strip()}. "
              "Nothing was published.")
        return 1

    rc, out, err = runner([
        "release", "view", tag, "--json",
        "isDraft,isPrerelease,targetCommitish,assets"])
    release = None
    if rc == 0:
        try:
            release = json.loads(out)
        except json.JSONDecodeError:
            release = None
    if release is not None and not release.get("isDraft"):
        print(f"::error::release {tag} is already published. Nothing to do.")
        return 1

    asset_args = [str(p) for p in paths]
    if release is not None:
        print(f"::notice::filling the draft release {tag}")
        old_names = {a.get("name", "") for a in release.get("assets", [])}
        for name in sorted(old_names - set(expected)):
            rc, out, err = runner([
                "release", "delete-asset", tag, name, "--yes"])
            if rc != 0:
                print(f"::error::could not delete old draft asset {name}: "
                      f"{(out + err).strip()}. Nothing was published.")
                return 1
            print(f"deleted old draft asset {name}")
        edit = ["release", "edit", tag, "--target", commit,
                "--title", f"Melomae {version}",
                "--notes-file", notes_file,
                "--prerelease=" + ("true" if prerelease else "false")]
        rc, out, err = runner(edit)
        if rc != 0:
            print(f"::error::could not set draft {tag}: {(out + err).strip()}")
            return 1
        rc, out, err = runner(
            ["release", "upload", tag, "--clobber", *asset_args])
        if rc != 0:
            print(f"::error::upload to draft {tag} failed: "
                  f"{(out + err).strip()}. The draft stays unpublished; "
                  "run the job again to repair it.")
            return 1
    else:
        create = ["release", "create", tag, "--title", f"Melomae {version}",
                  "--notes-file", notes_file, "--target", commit, "--draft"]
        if prerelease:
            create.append("--prerelease")
        rc, out, err = runner([*create, *asset_args])
        if rc != 0:
            print(f"::error::could not create draft {tag}: "
                  f"{(out + err).strip()}. Run the job again to repair it.")
            return 1
    print(f"draft {tag} at {commit} holds {len(expected)} files; "
          "the workflow publishes it next")
    return 0


def main(argv: list[str] | None = None, env: dict | None = None) -> int:
    env = dict(os.environ if env is None else env)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--prepare-assets", action="store_true")
    parser.add_argument("--write-notes", action="store_true")
    parser.add_argument("--downloads", default="downloads")
    parser.add_argument("--asset-dir", default="release-assets")
    parser.add_argument("--version", default="")
    parser.add_argument("--tag", default="")
    parser.add_argument("--channel", default="stable")
    parser.add_argument("--prev-tag", default="")
    parser.add_argument("--compare-json", default="")
    parser.add_argument("--out", default="release-notes.md")
    args = parser.parse_args(argv)
    if args.prepare_assets:
        return prepare_assets(Path(args.downloads), Path(args.asset_dir),
                                args.version)
    if args.write_notes:
        commits: list[str] = []
        if args.compare_json and Path(args.compare_json).is_file():
            payload = json.loads(Path(args.compare_json).read_text(encoding="utf-8"))
            commits = commits_from_compare(payload)
        version = args.version or (args.tag[1:] if args.tag.startswith("v") else "")
        generated = generate_notes(args.channel, version, commits,
                                   prev_tag=args.prev_tag)
        text = choose_notes(ROOT, args.tag, generated)
        Path(args.out).write_text(text, encoding="utf-8")
        print(f"notes written to {args.out} ({len(text)} bytes)")
        return 0
    return publish(env, real_runner(env))


if __name__ == "__main__":
    sys.exit(main())
