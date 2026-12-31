"""Tests for `.github/scripts/changed_code.py`.

The script chooses between the full `verify` jobs and the small `docs` job.
These tests build temporary Git repositories and use a stub for the list of
successful push runs, so they never touch the network.
"""

from __future__ import annotations

import importlib.util
import json
import os
import re
import subprocess
import sys
from pathlib import Path

import pytest

REPO_ROOT = Path(__file__).resolve().parents[2]
SCRIPT = REPO_ROOT / ".github" / "scripts" / "changed_code.py"
WORKFLOW = REPO_ROOT / ".github" / "workflows" / "verify.yml"


@pytest.fixture(scope="session")
def changed_code():
    assert SCRIPT.is_file(), f"missing {SCRIPT}"
    spec = importlib.util.spec_from_file_location("changed_code", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    spec.loader.exec_module(module)
    return module


class Repo:
    """A throwaway Git repository for one test."""

    def __init__(self, path: Path):
        self.path = path
        self.git("init", "-b", "main")
        self.git("config", "user.name", "Test")
        self.git("config", "user.email", "test@example.com")
        self.git("config", "commit.gpgsign", "false")

    def git(self, *args: str) -> str:
        result = subprocess.run(
            ["git", *args],
            cwd=self.path,
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="surrogateescape",
        )
        assert result.returncode == 0, result.stderr
        return result.stdout.strip()

    def commit(self, files: dict[str, str] | None = None, delete: list[str] | None = None) -> str:
        for relative, text in (files or {}).items():
            target = self.path / relative
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text(text, encoding="utf-8")
        for relative in delete or []:
            (self.path / relative).unlink()
        self.git("add", "-A")
        self.git("commit", "--allow-empty", "-m", "test commit")
        return self.git("rev-parse", "HEAD")

    def blob(self, text: str) -> str:
        result = subprocess.run(
            ["git", "hash-object", "-w", "--stdin"],
            cwd=self.path,
            input=text.encode("utf-8"),
            capture_output=True,
        )
        assert result.returncode == 0, result.stderr.decode("utf-8", "replace")
        return result.stdout.decode("utf-8").strip()

    def commit_entry(self, path: str, mode: str, content: str) -> str:
        blob = self.blob(content)
        self.git("update-index", "--add", "--cacheinfo", mode, blob, path)
        self.git("commit", "-m", "test entry change")
        return self.git("rev-parse", "HEAD")

    def commit_gitlink(self, path: str, pointer: str) -> str:
        self.git("update-index", "--add", "--cacheinfo", "160000", pointer, path)
        self.git("commit", "-m", "test gitlink change")
        return self.git("rev-parse", "HEAD")


def decide_push(changed_code, repo: Repo, head: str, success: list[str]) -> bool:
    return changed_code.decide(repo.path, "push", head, "", lambda: success)


def test_only_documents_is_not_code(changed_code, tmp_path):
    repo = Repo(tmp_path)
    base = repo.commit({"README.md": "intro\n"})
    head = repo.commit({"README.md": "intro\nmore\n", "GUIDE.md": "guide\n", "docs/notes.md": "notes\n"})
    assert decide_push(changed_code, repo, head, [base]) is False


def test_one_code_file_among_documents_is_code(changed_code, tmp_path):
    repo = Repo(tmp_path)
    base = repo.commit({"README.md": "intro\n"})
    head = repo.commit({"README.md": "intro\nmore\n", "src/lib.rs": "pub fn f() {}\n"})
    assert decide_push(changed_code, repo, head, [base]) is True


def test_red_code_commit_then_document_commit_is_code(changed_code, tmp_path):
    repo = Repo(tmp_path)
    base = repo.commit({"README.md": "green\n"})
    repo.commit({"src/lib.rs": "pub fn broken() {}\n"})
    head = repo.commit({"README.md": "green\nred was before this\n"})
    assert decide_push(changed_code, repo, head, [base]) is True


def test_two_document_commits_after_green_is_not_code(changed_code, tmp_path):
    repo = Repo(tmp_path)
    base = repo.commit({"README.md": "green\n"})
    first_docs = repo.commit({"README.md": "first docs\n"})
    second_docs = repo.commit({"README.md": "second docs\n", "docs/more.md": "more\n"})
    assert decide_push(changed_code, repo, second_docs, [base, first_docs]) is False


def test_rename_from_rs_to_md_is_code(changed_code, tmp_path):
    repo = Repo(tmp_path)
    base = repo.commit({"src/tool.rs": "pub fn tool() {}\n"})
    repo.git("mv", "src/tool.rs", "src/tool.md")
    head = repo.commit()
    assert decide_push(changed_code, repo, head, [base]) is True


def test_models_notice_md_is_code(changed_code, tmp_path):
    repo = Repo(tmp_path)
    base = repo.commit({"models/NOTICE.md": "notice\n"})
    head = repo.commit({"models/NOTICE.md": "notice changed\n"})
    assert decide_push(changed_code, repo, head, [base]) is True


def test_third_party_notices_md_is_code(changed_code, tmp_path):
    repo = Repo(tmp_path)
    base = repo.commit({"THIRD_PARTY_NOTICES.md": "notices\n"})
    head = repo.commit({"THIRD_PARTY_NOTICES.md": "notices changed\n"})
    assert decide_push(changed_code, repo, head, [base]) is True


def test_ticket_in_tasks_is_not_code(changed_code, tmp_path):
    repo = Repo(tmp_path)
    base = repo.commit({"tasks/README.md": "board\n"})
    head = repo.commit({"tasks/mvp/999-example.md": "# 999 - example\n"})
    assert decide_push(changed_code, repo, head, [base]) is False


def test_deleted_document_is_not_code(changed_code, tmp_path):
    repo = Repo(tmp_path)
    base = repo.commit({"README.md": "intro\n", "docs/old.md": "old\n"})
    head = repo.commit(delete=["docs/old.md"])
    assert decide_push(changed_code, repo, head, [base]) is False


def test_no_green_run_is_code(changed_code, tmp_path):
    repo = Repo(tmp_path)
    repo.commit({"README.md": "intro\n"})
    head = repo.commit({"README.md": "intro changed\n"})
    assert decide_push(changed_code, repo, head, []) is True


def test_api_error_is_code(changed_code, tmp_path):
    repo = Repo(tmp_path)
    base = repo.commit({"README.md": "intro\n"})
    head = repo.commit({"README.md": "intro changed\n"})

    def fail():
        raise changed_code.ApiError("connection refused")

    assert changed_code.decide(repo.path, "push", head, "", fail) is True


def test_base_not_ancestor_force_push_is_code(changed_code, tmp_path):
    repo = Repo(tmp_path)
    repo.commit({"README.md": "base\n"})
    repo.git("checkout", "-b", "old")
    old_green = repo.commit({"README.md": "old tip\n"})
    repo.git("checkout", "main")
    head = repo.commit({"README.md": "force pushed docs\n"})
    assert decide_push(changed_code, repo, head, [old_green]) is True


def test_new_branch_is_code(changed_code, tmp_path):
    repo = Repo(tmp_path)
    green = repo.commit({"README.md": "main\n"})
    repo.git("checkout", "--orphan", "feature")
    head = repo.commit({"feature.md": "new branch\n"})
    assert decide_push(changed_code, repo, head, [green]) is True


def test_uppercase_MD_is_code(changed_code, tmp_path):
    repo = Repo(tmp_path)
    base = repo.commit({"README.MD": "intro\n"})
    head = repo.commit({"README.MD": "changed\n"})
    assert decide_push(changed_code, repo, head, [base]) is True


def test_design_md_is_not_code(changed_code, tmp_path):
    repo = Repo(tmp_path)
    base = repo.commit({"DESIGN.md": "colors:\n"})
    head = repo.commit({"DESIGN.md": "colors:\nmore:\n"})
    assert decide_push(changed_code, repo, head, [base]) is False


def test_symlink_guide_md_is_code(changed_code, tmp_path):
    repo = Repo(tmp_path)
    base = repo.commit({"README.md": "intro\n"})
    head = repo.commit_entry("guide.md", "120000", "README.md")
    assert decide_push(changed_code, repo, head, [base]) is True


def test_submodule_docs_sub_md_is_code(changed_code, tmp_path):
    repo = Repo(tmp_path)
    first = repo.commit({"README.md": "one\n"})
    second = repo.commit({"README.md": "two\n"})
    base = repo.commit_gitlink("docs/sub.md", first)
    head = repo.commit_gitlink("docs/sub.md", second)
    assert decide_push(changed_code, repo, head, [base]) is True


def test_readme_md_turns_into_symlink_is_code(changed_code, tmp_path):
    repo = Repo(tmp_path)
    base = repo.commit({"README.md": "intro\n"})
    head = repo.commit_entry("README.md", "120000", "target.md")
    assert decide_push(changed_code, repo, head, [base]) is True


def workflow_job(text: str, name: str) -> str:
    match = re.search(
        rf"(?ms)^  {name}:\n(.*?)(?=^  [A-Za-z0-9_-]+:\n|\Z)",
        text,
    )
    assert match, f"missing workflow job {name}"
    return match.group(1)


def workflow_if(text: str, name: str) -> str:
    match = re.search(r"^    if: (.+)$", workflow_job(text, name), re.MULTILINE)
    assert match, f"missing if for job {name}"
    return match.group(1).strip()


def test_verify_workflow_conditions_fail_closed():
    text = WORKFLOW.read_text(encoding="utf-8")
    assert workflow_if(text, "verify") == "needs.changes.outputs.code != 'false'"
    assert (
        workflow_if(text, "docs")
        == "needs.changes.outputs.code == 'false' && needs.changes.result == 'success'"
    )
    for name in ("verify", "docs"):
        block = workflow_job(text, name)
        assert re.search(r"^    needs: changes$", block, re.MULTILINE)
        assert "always(" not in block
        assert "failure(" not in block
        assert "cancelled(" not in block
    changes = workflow_job(text, "changes")
    assert "continue-on-error" not in changes


def test_only_web_is_not_code(changed_code, tmp_path):
    repo = Repo(tmp_path)
    base = repo.commit({"web/index.html": "<html></html>\n", "web/script.js": "console.log(1);\n"})
    head = repo.commit(
        {
            "web/index.html": "<html>new</html>\n",
            "web/script.js": "console.log(2);\n",
            "web/audio/new-clip.txt": "clip\n",
        }
    )
    assert decide_push(changed_code, repo, head, [base]) is False


def test_web_with_markdown_is_not_code(changed_code, tmp_path):
    repo = Repo(tmp_path)
    base = repo.commit({"README.md": "intro\n", "web/index.html": "<html></html>\n"})
    head = repo.commit({"README.md": "intro changed\n", "web/style.css": "body {}\n"})
    assert decide_push(changed_code, repo, head, [base]) is False


def test_web_with_one_code_file_is_code(changed_code, tmp_path):
    repo = Repo(tmp_path)
    base = repo.commit({"web/index.html": "<html></html>\n"})
    head = repo.commit({"web/index.html": "<html>new</html>\n", "src/main.tsx": "export {};\n"})
    assert decide_push(changed_code, repo, head, [base]) is True


def test_move_from_src_to_web_is_code(changed_code, tmp_path):
    repo = Repo(tmp_path)
    base = repo.commit({"src/thing.ts": "export const x = 1;\n", "web/index.html": "<html></html>\n"})
    repo.git("mv", "src/thing.ts", "web/thing.ts")
    head = repo.commit()
    assert decide_push(changed_code, repo, head, [base]) is True


def test_workflow_file_stays_code(changed_code, tmp_path):
    repo = Repo(tmp_path)
    base = repo.commit({"web/index.html": "<html></html>\n"})
    head = repo.commit(
        {
            "web/index.html": "<html>new</html>\n",
            ".github/workflows/deploy-web.yml": "name: deploy\n",
        }
    )
    assert decide_push(changed_code, repo, head, [base]) is True


def test_odd_document_name_is_not_code(changed_code, tmp_path):
    repo = Repo(tmp_path)
    base = repo.commit({"README.md": "intro\n"})
    head = repo.commit({"docs/ünïcode name (1) #draft.md": "text\n"})
    assert decide_push(changed_code, repo, head, [base]) is False


def test_odd_code_name_is_code(changed_code, tmp_path):
    repo = Repo(tmp_path)
    base = repo.commit({"README.md": "intro\n"})
    head = repo.commit({"src/çödé $(x) [1].rs": "fn main() {}\n"})
    assert decide_push(changed_code, repo, head, [base]) is True


def test_pull_request_uses_merge_base(changed_code, tmp_path):
    repo = Repo(tmp_path)
    branch_point = repo.commit({"README.md": "base\n", "src/lib.rs": "pub fn a() {}\n"})
    repo.git("checkout", "-b", "feature")
    head = repo.commit({"README.md": "docs changed\n"})
    repo.git("checkout", "main")
    base = repo.commit({"src/lib.rs": "pub fn b() {}\n"})
    assert changed_code.decide(repo.path, "pull_request", head, base, lambda: []) is False


def test_unknown_event_is_code(changed_code, tmp_path):
    repo = Repo(tmp_path)
    base = repo.commit({"README.md": "intro\n"})
    head = repo.commit({"README.md": "changed\n"})
    assert changed_code.decide(repo.path, "workflow_dispatch", head, base, lambda: []) is True


def test_empty_diff_is_code(changed_code, tmp_path):
    repo = Repo(tmp_path)
    base = repo.commit({"README.md": "intro\n"})
    assert decide_push(changed_code, repo, base, [base]) is True


def test_fetch_successful_push_shas_pages_and_reads_shas(changed_code):
    calls = []

    class Result:
        returncode = 0
        stderr = ""

        def __init__(self, stdout: str):
            self.stdout = stdout

    def runner(args, **kwargs):
        calls.append(args)
        page = 2 if "page=2" in args[-1] else 1
        runs = [{"head_sha": f"{i:040x}"} for i in range(100)] if page == 1 else [{"head_sha": "f" * 40}]
        return Result(json.dumps({"workflow_runs": runs}))

    shas = changed_code.fetch_successful_push_shas("owner/repo", runner=runner)
    assert len(shas) == 101
    assert shas[-1] == "f" * 40
    assert "event=push" in calls[0][-1]
    assert "status=success" in calls[0][-1]
    assert "verify.yml/runs" in calls[0][-1]


def test_fetch_api_error_raises(changed_code):
    class Result:
        returncode = 1
        stdout = ""
        stderr = "HTTP 500"

    with pytest.raises(changed_code.ApiError):
        changed_code.fetch_successful_push_shas("owner/repo", runner=lambda *a, **k: Result())


def test_cli_writes_code_output_for_pull_request(changed_code, tmp_path):
    repo = Repo(tmp_path)
    base = repo.commit({"README.md": "intro\n"})
    head = repo.commit({"README.md": "changed\n"})
    output = tmp_path / "github-output.txt"
    env = os.environ.copy()
    env.update(
        {
            "EVENT_NAME": "pull_request",
            "HEAD_SHA": head,
            "PR_BASE_SHA": base,
            "GITHUB_OUTPUT": str(output),
            "GITHUB_REPOSITORY": "owner/repo",
            "GITHUB_WORKSPACE": str(repo.path),
        }
    )
    result = subprocess.run(
        [sys.executable, str(SCRIPT)],
        cwd=repo.path,
        env=env,
        capture_output=True,
        text=True,
        encoding="utf-8",
    )
    assert result.returncode == 0, result.stderr
    assert output.read_text(encoding="utf-8") == "code=false\n"
