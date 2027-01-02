"""Form tests for the release workflows and the download documents.

These tests read the workflow files as text. They hold the shape the
brief requires: starts, job order, one writer, pinned actions, no input
text inside a shell line, the two channels, and the stable links.
"""

from __future__ import annotations

import re
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
WORKFLOWS = REPO_ROOT / ".github" / "workflows"
RELEASE = WORKFLOWS / "release.yml"
NIGHTLY = WORKFLOWS / "nightly-release.yml"
WEEKLY = WORKFLOWS / "weekly-release.yml"
WINDOWS = WORKFLOWS / "windows-installer.yml"
LINUX = WORKFLOWS / "linux-packages.yml"


def text(path: Path) -> str:
    return path.read_text(encoding="utf-8")


def job_block(body: str, name: str) -> str:
    match = re.search(rf"(?ms)^  {name}:\n(.*?)(?=^  [A-Za-z0-9_-]+:\n|\Z)", body)
    assert match, f"missing job {name}"
    return match.group(1)


def hash_pins(body: str) -> list[str]:
    return re.findall(r"uses:\s*([^\s#]+)", body)


def test_release_starts_and_job_order():
    body = text(RELEASE)
    assert re.search(r"tags:\s*\n\s*-\s*'v\*'", body)
    assert "workflow_dispatch:" in body
    assert "workflow_call:" in body
    assert '"build/release-**"' in body
    jobs = body.split("\njobs:\n", 1)[1]
    order = []
    for name in ("resolve", "gate", "windows", "linux", "publish"):
        match = re.search(rf"^  {name}:\n", jobs, re.MULTILINE)
        assert match, name
        order.append(match.start())
    assert order == sorted(order), "resolve, gate, builds, publish order"


def test_release_calls_the_long_workflows_never_copies_them():
    body = text(RELEASE)
    assert "uses: ./.github/workflows/windows-installer.yml" in body
    assert "uses: ./.github/workflows/linux-packages.yml" in body
    assert "pnpm release:windows" not in body
    assert "tauri build" not in body


def test_only_publish_job_writes():
    body = text(RELEASE)
    head = body.split("jobs:")[0]
    assert re.search(r"^permissions:\s*\n\s*contents: read$", head, re.MULTILINE)
    for name in ("resolve", "gate", "windows", "linux"):
        assert "contents: write" not in job_block(body, name), name
    publish = job_block(body, "publish")
    assert "contents: write" in publish
    assert "publish_release.py" in publish
    assert "--draft=false" in publish


def test_every_action_pinned_by_full_sha():
    for path in (RELEASE, NIGHTLY, WEEKLY, WINDOWS, LINUX):
        for ref in hash_pins(text(path)):
            if ref.startswith("./"):
                continue
            assert re.search(r"@[0-9a-f]{40}$", ref), f"{path.name}: {ref}"


def run_block_lines(body: str) -> list[str]:
    lines = body.splitlines()
    collected = []
    index = 0
    while index < len(lines):
        line = lines[index]
        stripped = line.lstrip()
        if stripped.startswith("run:") and stripped.rstrip().endswith("|"):
            indent = len(line) - len(stripped)
            index += 1
            while index < len(lines):
                nxt = lines[index]
                if nxt.strip() and (len(nxt) - len(nxt.lstrip())) <= indent:
                    break
                collected.append(nxt)
                index += 1
            continue
        if stripped.startswith("run:"):
            collected.append(line)
        index += 1
    return collected


def test_no_workflow_expression_inside_any_run_block():
    for path in (RELEASE, NIGHTLY, WEEKLY, WINDOWS, LINUX):
        for line in run_block_lines(text(path)):
            assert "${{" not in line, f"{path.name}: {line.strip()}"


def test_no_workflow_expression_inside_run_lines():
    for path in (RELEASE, NIGHTLY, WEEKLY):
        for line in text(path).splitlines():
            stripped = line.strip()
            if stripped.startswith("run:") and "${{" in stripped:
                raise AssertionError(f"{path.name}: expression in run line: {line}")
            if "${{" in stripped and stripped.endswith("|"):
                raise AssertionError(f"{path.name}: expression in run block: {line}")
    # Inputs reach shell steps through env blocks.
    assert "env:" in text(RELEASE)


def test_long_workflows_are_callable_and_keep_their_starts():
    for path, branch in ((WINDOWS, "build/windows-**"), (LINUX, "build/linux-**")):
        body = text(path)
        assert "workflow_call:" in body, path.name
        assert "workflow_dispatch:" in body, path.name
        assert branch in body, path.name
        call = body.split("workflow_call:")[1].split("push:")[0]
        assert "version:" in call, path.name
    assert "set_version.py" in text(WINDOWS)
    assert "set_version.py" in text(LINUX)


def top_group(body: str) -> str | None:
    head = body.split("\njobs:\n", 1)[0]
    match = re.search(r"^concurrency:\s*\n\s*group:\s*(\S+)", head, re.MULTILINE)
    return match.group(1) if match else None


def test_no_called_workflow_holds_its_callers_group():
    # A called run that asks for the group its caller holds deadlocks:
    # GitHub cancels it. The channel files share one group. The
    # release workflow holds no workflow group. Its publish job
    # holds one group per tag.
    nightly, weekly, release = text(NIGHTLY), text(WEEKLY), text(RELEASE)
    assert top_group(nightly) == "melomae-release"
    assert top_group(weekly) == "melomae-release"
    assert top_group(release) is None
    assert top_group(text(WINDOWS)) is None
    assert top_group(text(LINUX)) is None
    for caller, callee in ((nightly, release), (weekly, release),
                           (release, text(WINDOWS)), (release, text(LINUX))):
        assert top_group(caller) != top_group(callee) or top_group(callee) is None


def test_retention_rechecks_nightly_form_in_delete_step():
    nightly = text(NIGHTLY)
    check_at = nightly.index("--retention-check")
    delete_at = nightly.index("gh release delete")
    assert check_at < delete_at


def test_channel_schedules_and_concurrency():
    nightly, weekly, release = text(NIGHTLY), text(WEEKLY), text(RELEASE)
    assert "'0 18 * * *'" in nightly  # 02:00 Philippine next day
    assert "Philippine" in nightly
    assert "'0 16 * * 4'" in weekly  # Friday 00:00 Philippine
    assert "Philippine" in weekly
    group = "group: melomae-release"
    assert group in nightly and group in weekly
    publish = job_block(release, "publish")
    assert "cancel-in-progress: false" in publish
    assert "melomae-release-publish-" in publish


def test_schedulers_call_release_and_retention_is_nightly_only():
    for body in (text(NIGHTLY), text(WEEKLY)):
        assert "uses: ./.github/workflows/release.yml" in body
        assert "release_plan.py" in body
        # A called workflow can only downgrade token permissions.
        # The caller grants write so the publish job inside
        # release.yml can use it. The publish job stays the only
        # job in release.yml with write.
        caller = job_block(body, "release")
        assert "contents: write" in caller and "actions: read" in caller
        # gh needs a token in Actions. The plan step reads releases.
        assert "GH_TOKEN: ${{ github.token }}" in job_block(body, "plan")
    nightly = text(NIGHTLY)
    assert "select_retention_deletions" not in nightly  # the script holds it
    assert "--retention-only" in nightly
    assert "gh release delete" in nightly
    assert "--cleanup-tag" in nightly and "--delete-tag" not in nightly
    assert "contents: write" in job_block(nightly, "retention")


def test_download_documents_point_to_stable_latest():
    latest = "https://github.com/WhiteLicorice/melomae/releases/latest"
    for path in (REPO_ROOT / "README.md", REPO_ROOT / "web" / "index.html",
                 REPO_ROOT / "INSTALLING.md"):
        assert latest in text(path), str(path)
    installing = text(REPO_ROOT / "INSTALLING.md")
    assert "SHA256SUMS.txt" in installing
    assert "its `.sha256` file" not in installing
    assert "sha256sum -c SHA256SUMS.txt" in installing
    readme = text(REPO_ROOT / "README.md")
    nightly_lines = [ln for ln in readme.splitlines() if "nightly" in ln.lower()]
    assert len(nightly_lines) <= 1


def job_needs(block: str) -> set[str]:
    match = re.search(r"^    needs:\s*(.+)$", block, re.MULTILINE)
    if not match:
        return set()
    raw = match.group(1).strip()
    if raw.startswith("["):
        # A bracket list can span lines.
        tail = block[match.end():]
        while "]" not in raw:
            nxt = re.match(r"^\s*(.+)$", tail, re.MULTILINE)
            if not nxt:
                break
            raw += " " + nxt.group(1).strip()
            tail = tail[nxt.end():]
        raw = raw[: raw.index("]")]
        return {name.strip(" []") for name in raw.split(",") if name.strip(" []")}
    return {raw}


def test_each_job_needs_every_job_whose_output_it_reads():
    for path in (RELEASE, NIGHTLY, WEEKLY, WINDOWS, LINUX):
        body = text(path)
        jobs_at = body.index("\njobs:\n")
        for name in re.findall(r"^  ([A-Za-z0-9_-]+):\n", body[jobs_at:], re.MULTILINE):
            block = job_block(body, name)
            read = set(re.findall(r"needs\.([A-Za-z0-9_-]+)\.(?:outputs|result)", block))
            missing = read - job_needs(block)
            assert not missing, f"{path.name} job {name} reads {missing} without needs"


def test_linux_build_fixes_deb_version_after_tauri_build():
    body = text(LINUX)
    assert "fix_deb_version.py" in body
    assert "tauri.release-override" not in body
    # Tauri bundles land in the cargo target directory at the
    # repository root, not under src-tauri/target. The tilde step
    # searches from the root, like the checksum step does.
    step = body.split("Give the deb its tilde version", 1)[1]
    step = step.split("\n      - name:", 1)[0]
    assert "src-tauri/target" not in step
    assert "find ." in step
    # find-to-head dies on SIGPIPE under pipefail. -quit stops clean.
    assert "-print -quit" in step
    checksum = body.split("Write the checksum files", 1)[1]
    checksum = checksum.split("\n      - name:", 1)[0]
    assert "-print -quit" in checksum


def test_tauri_driver_cache_key_names_the_ubuntu_version():
    # A driver built on Ubuntu 24.04 needs GLIBC_2.39. The 22.04 jobs
    # must never restore it. Each cache key names its Ubuntu version.
    body = text(LINUX)
    assert "key: tauri-driver-2.2.0-linux\n" not in body
    assert body.count("tauri-driver-2.2.0-linux-") >= 2


def test_releasing_doc_and_v010_notes():
    doc = text(REPO_ROOT / "docs" / "releasing.md")
    # The manual first release stands first in the document.
    assert doc.index("First stable release") < doc.index("## The two channels")
    assert "Type `0.1.0`" in doc
    assert "publish on before the first stable" in doc
    for needle in ("set_version.py", "git tag", "nightly", "SHA256SUMS.txt",
                   "first stable"):
        assert needle.lower() in doc.lower(), needle
    notes = text(REPO_ROOT / "docs" / "releases" / "v0.1.0.md")
    for needle in ("Melomae_0.1.0_x64-setup.exe", "Melomae_0.1.0_amd64.deb",
                   "Melomae_0.1.0_amd64.AppImage", "SHA256SUMS.txt"):
        assert needle in notes, needle
