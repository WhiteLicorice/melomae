"""Tests for .github/scripts/publish_release.py against a fake gh.

The fake gh keeps release state in a JSON file. It handles the calls
the publish script makes: api tag lookup, release view/create/edit/
upload/delete-asset. A failed upload leaves a draft, never a release.
"""

from __future__ import annotations

import importlib.util
import json
import os
import subprocess
import sys
from pathlib import Path

import pytest

REPO_ROOT = Path(__file__).resolve().parents[2]
SCRIPT = REPO_ROOT / ".github" / "scripts" / "publish_release.py"

FAKE_GH = '''
import json, os, sys
state_path = os.environ["FAKE_GH_STATE"]
fail_upload = os.environ.get("FAKE_GH_FAIL_UPLOAD") == "1"
def load():
    p = state_path
    return json.load(open(p)) if os.path.exists(p) else {"releases": {}, "tags": {}}
def save(s):
    json.dump(s, open(state_path, "w"))
s = load()
args = sys.argv[1:]
def out(x):
    print(x)
if args[:1] == ["api"] and "/commits/" in args[1]:
    tag = args[1].rsplit("/", 1)[-1]
    if tag in s["tags"]:
        out(s["tags"][tag])
    else:
        sys.stderr.write("gh: HTTP 404 Not Found"); sys.exit(1)
elif args[:2] == ["release", "view"]:
    tag = args[2]
    rel = s["releases"].get(tag)
    if rel is None:
        sys.stderr.write("release not found"); sys.exit(1)
    out(json.dumps(rel))
elif args[:2] == ["release", "create"]:
    tag = args[2]
    assets = [os.path.basename(a) for a in args if a.endswith((".exe", ".deb", ".AppImage", ".txt"))]
    rel = {"tagName": tag, "isDraft": "--draft" in args,
           "isPrerelease": "--prerelease" in args,
           "targetCommitish": args[args.index("--target") + 1],
           "name": args[args.index("--title") + 1],
           "notes": open(args[args.index("--notes-file") + 1]).read(),
           "assets": [{"name": n} for n in assets]}
    s["releases"][tag] = rel
    if "--target" in args:
        s["tags"].setdefault(tag, rel["targetCommitish"])
    save(s)
elif args[:2] == ["release", "edit"]:
    rel = s["releases"][args[2]]
    if "--target" in args: rel["targetCommitish"] = args[args.index("--target") + 1]
    if "--notes-file" in args: rel["notes"] = open(args[args.index("--notes-file") + 1]).read()
    if "--title" in args: rel["name"] = args[args.index("--title") + 1]
    if "--prerelease" in args or "--prerelease=false" in args:
        rel["isPrerelease"] = "--prerelease" in args
    if "--draft=false" in args: rel["isDraft"] = False
    save(s)
elif args[:2] == ["release", "upload"]:
    if fail_upload:
        sys.stderr.write("upload failed (fake)"); sys.exit(1)
    rel = s["releases"][args[2]]
    names = [os.path.basename(a) for a in args[3:] if not a.startswith("-")]
    have = {x["name"] for x in rel["assets"]}
    have.update(names)
    rel["assets"] = [{"name": n} for n in sorted(have)]
    save(s)
elif args[:2] == ["release", "delete-asset"]:
    rel = s["releases"][args[2]]
    rel["assets"] = [x for x in rel["assets"] if x["name"] != args[3]]
    save(s)
else:
    sys.stderr.write("fake gh: unhandled " + " ".join(args)); sys.exit(9)
'''


def load_tool():
    spec = importlib.util.spec_from_file_location("publish_release", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    import sys
    sys.modules[module.__name__] = module
    spec.loader.exec_module(module)
    return module


PUBLISH = load_tool()
COMMIT = "a" * 40


def make_assets(tmp_path: Path, version: str = "0.1.0") -> Path:
    assets = tmp_path / "release-assets"
    assets.mkdir(exist_ok=True)
    (tmp_path / "release-notes.md").write_text("notes\n", encoding="utf-8")
    bodies = {
        f"Melomae_{version}_x64-setup.exe": b"exe",
        f"Melomae_{version}_amd64.deb": b"deb",
        f"Melomae_{version}_amd64.AppImage": b"appimage",
    }
    for name, data in bodies.items():
        (assets / name).write_bytes(data)
    sv = load_sv()
    sv.write_sha256sums([assets / n for n in bodies], assets / "SHA256SUMS.txt")
    return assets


def load_sv():
    path = REPO_ROOT / "tools" / "set_version.py"
    spec = importlib.util.spec_from_file_location("set_version", path)
    module = importlib.util.module_from_spec(spec)
    import sys
    sys.modules[module.__name__] = module
    spec.loader.exec_module(module)
    return module


@pytest.fixture
def fake_gh(tmp_path: Path) -> Path:
    path = tmp_path / "fake_gh.py"
    path.write_text(FAKE_GH, encoding="utf-8")
    return path


def run_publish(tmp_path, fake_gh, assets, *, tag="v0.1.0", commit=COMMIT,
                prerelease="false", fail_upload=False):
    state = tmp_path / "gh-state.json"
    env = {
        "GH_BIN": str(fake_gh), "GH_REPO": "x/y", "TAG": tag, "COMMIT": commit,
        "PRERELEASE": prerelease, "ASSET_DIR": str(assets),
        "NOTES_FILE": str(tmp_path / "release-notes.md"),
        "FAKE_GH_STATE": str(state),
        "FAKE_GH_FAIL_UPLOAD": "1" if fail_upload else "0",
    }
    code = PUBLISH.main([], env=env)
    saved = json.loads(state.read_text()) if state.exists() else {"releases": {}}
    return code, saved


def asset_names_of(saved, tag="v0.1.0"):
    return {a["name"] for a in saved["releases"][tag]["assets"]}


def test_new_release_creates_draft(tmp_path, fake_gh):
    assets = make_assets(tmp_path)
    code, saved = run_publish(tmp_path, fake_gh, assets)
    assert code == 0
    rel = saved["releases"]["v0.1.0"]
    assert rel["isDraft"] is True
    assert rel["targetCommitish"] == COMMIT
    assert asset_names_of(saved) == {
        "Melomae_0.1.0_x64-setup.exe", "Melomae_0.1.0_amd64.deb",
        "Melomae_0.1.0_amd64.AppImage", "SHA256SUMS.txt"}


def test_existing_draft_old_files_replaced(tmp_path, fake_gh):
    assets = make_assets(tmp_path)
    state = tmp_path / "gh-state.json"
    old = {
        "releases": {"v0.1.0": {
            "tagName": "v0.1.0", "isDraft": True, "isPrerelease": False,
            "targetCommitish": "0" * 40, "name": "Melomae 0.1.0", "notes": "old",
            "assets": [{"name": n} for n in [
                "Melomae_0.1.0_x64-setup.exe", "Melomae_0.1.0_x64-setup.exe.sha256",
                "Melomae_0.1.0_amd64.deb.sha256", "Melomae_0.1.0_amd64.AppImage",
                "stale-file.zip"]]}},
        "tags": {"v0.1.0": COMMIT}}
    state.write_text(json.dumps(old), encoding="utf-8")
    code, saved = run_publish(tmp_path, fake_gh, assets)
    assert code == 0
    assert saved["releases"]["v0.1.0"]["targetCommitish"] == COMMIT
    assert asset_names_of(saved) == {
        "Melomae_0.1.0_x64-setup.exe", "Melomae_0.1.0_amd64.deb",
        "Melomae_0.1.0_amd64.AppImage", "SHA256SUMS.txt"}


def test_failed_upload_leaves_draft_second_run_repairs(tmp_path, fake_gh):
    assets = make_assets(tmp_path)
    code, saved = run_publish(tmp_path, fake_gh, assets, fail_upload=True)
    # New release path creates then uploads inside gh create; simulate the
    # draft-leftover path instead: create first, then fail the clobber run.
    if code == 0:
        code, saved = run_publish(tmp_path, fake_gh, assets, fail_upload=True)
    assert code != 0
    assert saved["releases"]["v0.1.0"]["isDraft"] is True
    code, saved = run_publish(tmp_path, fake_gh, assets)
    assert code == 0
    assert saved["releases"]["v0.1.0"]["isDraft"] is True  # publish step is separate
    assert len(asset_names_of(saved)) == 4


def test_published_release_is_never_touched(tmp_path, fake_gh):
    assets = make_assets(tmp_path)
    state = tmp_path / "gh-state.json"
    state.write_text(json.dumps({
        "releases": {"v0.1.0": {"tagName": "v0.1.0", "isDraft": False,
                                 "isPrerelease": False, "targetCommitish": COMMIT,
                                 "name": "x", "notes": "n", "assets": []}},
        "tags": {"v0.1.0": COMMIT}}), encoding="utf-8")
    code, saved = run_publish(tmp_path, fake_gh, assets)
    assert code != 0
    assert saved["releases"]["v0.1.0"]["isDraft"] is False


def test_tag_pointing_elsewhere_stops(tmp_path, fake_gh):
    assets = make_assets(tmp_path)
    state = tmp_path / "gh-state.json"
    state.write_text(json.dumps(
        {"releases": {}, "tags": {"v0.1.0": "9" * 40}}), encoding="utf-8")
    code, saved = run_publish(tmp_path, fake_gh, assets)
    assert code != 0
    assert saved["releases"] == {}


def test_checksum_mismatch_stops_before_gh(tmp_path, fake_gh):
    assets = make_assets(tmp_path)
    (assets / "Melomae_0.1.0_amd64.deb").write_bytes(b"other")
    code, saved = run_publish(tmp_path, fake_gh, assets)
    assert code != 0
    assert saved["releases"] == {}


def test_prepare_assets_from_downloads(tmp_path):
    downloads = tmp_path / "downloads"
    (downloads / "win").mkdir(parents=True)
    (downloads / "lin").mkdir()
    (downloads / "win" / "Melomae_0.1.0_x64-setup.exe").write_bytes(b"exe")
    (downloads / "win" / "Melomae_0.1.0_x64-setup.exe.sha256").write_text("x")
    (downloads / "lin" / "Melomae_0.1.0_amd64.deb").write_bytes(b"deb")
    (downloads / "lin" / "Melomae_0.1.0_amd64.AppImage").write_bytes(b"img")
    out = tmp_path / "release-assets"
    code = PUBLISH.prepare_assets(downloads, out, "0.1.0")
    assert code == 0
    assert {p.name for p in out.iterdir()} == {
        "Melomae_0.1.0_x64-setup.exe", "Melomae_0.1.0_amd64.deb",
        "Melomae_0.1.0_amd64.AppImage", "SHA256SUMS.txt"}
    sv = load_sv()
    assert sv.verify_sha256sums(out, out / "SHA256SUMS.txt") == []
    # A second exe is an error, never a guess.
    (downloads / "win" / "extra.exe").write_bytes(b"x")
    assert PUBLISH.prepare_assets(downloads, tmp_path / "o2", "0.1.0") != 0


def test_notes_generation_and_curated_precedence(tmp_path):
    nightly = PUBLISH.generate_notes("nightly", "0.1.1-nightly.20270108",
                                     ["fix timing (abc1234)"])
    assert "0.1.1-nightly.20270108" in nightly
    assert "fix timing" in nightly
    stable = PUBLISH.generate_notes("stable", "0.1.1", ["add thing (def5678)"],
                                    prev_tag="v0.1.0")
    assert "v0.1.0" in stable and "add thing" in stable
    notes_dir = tmp_path / "docs" / "releases"
    notes_dir.mkdir(parents=True)
    (notes_dir / "v0.1.0.md").write_text("curated\n", encoding="utf-8")
    assert PUBLISH.choose_notes(tmp_path, "v0.1.0", "generated") == "curated\n"
    assert "Nightly" in PUBLISH.choose_notes(tmp_path, "v9.9.9", "Nightly x")
