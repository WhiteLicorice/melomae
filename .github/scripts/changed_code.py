#!/usr/bin/env python3
"""Choose between the full `verify` jobs and the small `docs` job.

The script writes one output value, `code=true` or `code=false`, to
`GITHUB_OUTPUT`. It fails open, so every doubt gives `code=true`.

A change is a code change when at least one changed path is not a document.
A document is a path that ends in `.md`. The generator output
`THIRD_PARTY_NOTICES.md` and everything below `models/` is code. Everything
below `web/` is a document because the docs job runs the landing page tests.
A path with a file mode other than `000000`, `100644`, or `100755` on either
side is code, so a symbolic link or submodule with a `.md` name runs the full
check.

For a push, the base is the newest ancestor of the pushed commit that has a
successful push run of `verify.yml`. A skipped `verify` job still leaves a
successful run. A red commit after that base stays inside the range, so its
code runs the full check. For a pull request, the base is the merge base of
the pull request and its head.

Only the standard library is used.
"""

from __future__ import annotations

import json
import os
import re
import subprocess
import sys

SHA_PATTERN = re.compile(r"^[0-9a-fA-F]{40}$")
MAX_PAGES = 50
PAGE_SIZE = 100
ALLOWED_MODES = frozenset({"000000", "100644", "100755"})


class ApiError(RuntimeError):
    """The run list could not be read."""


def valid_sha(value: object) -> bool:
    return isinstance(value, str) and bool(SHA_PATTERN.fullmatch(value))


def is_document(path: str) -> bool:
    if path.startswith("web/"):
        return True
    if path == "THIRD_PARTY_NOTICES.md":
        return False
    if path.startswith("models/"):
        return False
    return path.endswith(".md")


def git(repo: str, args: list[str]) -> subprocess.CompletedProcess[bytes]:
    return subprocess.run(
        ["git", *args],
        cwd=repo,
        capture_output=True,
    )


def commit_exists(repo: str, sha: str) -> bool:
    if not valid_sha(sha):
        return False
    result = git(repo, ["cat-file", "-e", f"{sha}^{{commit}}"])
    return result.returncode == 0


def newest_successful_ancestor(repo: str, head: str, success_shas: list[str]) -> str | None:
    if not commit_exists(repo, head):
        return None
    success = {sha for sha in success_shas if valid_sha(sha)}
    if not success:
        return None
    result = git(repo, ["rev-list", head])
    if result.returncode != 0:
        return None
    for line in result.stdout.decode("ascii", "replace").splitlines():
        sha = line.strip()
        if sha in success:
            return sha
    return None


def merge_base(repo: str, base: str, head: str) -> str | None:
    if not commit_exists(repo, base) or not commit_exists(repo, head):
        return None
    result = git(repo, ["merge-base", base, head])
    if result.returncode != 0:
        return None
    sha = result.stdout.decode("ascii", "replace").strip()
    return sha if valid_sha(sha) else None


def changed_entries(repo: str, base: str, head: str) -> list[tuple[str, str, str]] | None:
    if not commit_exists(repo, base) or not commit_exists(repo, head):
        return None
    result = git(
        repo,
        [
            "-c",
            "core.quotepath=false",
            "diff",
            "--raw",
            "--no-renames",
            "--no-abbrev",
            "-z",
            base,
            head,
            "--",
        ],
    )
    if result.returncode != 0:
        return None
    tokens = result.stdout.split(b"\0")
    if tokens and tokens[-1] == b"":
        tokens.pop()
    if len(tokens) % 2 != 0:
        return None
    entries: list[tuple[str, str, str]] = []
    for index in range(0, len(tokens), 2):
        header = tokens[index].decode("ascii", "replace")
        path = tokens[index + 1].decode("utf-8", "surrogateescape")
        if not header.startswith(":"):
            return None
        fields = header[1:].split(" ")
        if len(fields) != 5:
            return None
        entries.append((path, fields[0], fields[1]))
    return entries


def fetch_successful_push_shas(repo_slug: str, runner=None) -> list[str]:
    if not repo_slug:
        raise ApiError("GITHUB_REPOSITORY is empty")
    if runner is None:
        runner = subprocess.run
    shas: list[str] = []
    page = 1
    while True:
        if page > MAX_PAGES:
            raise ApiError(f"more than {MAX_PAGES} pages of runs")
        url = (
            f"repos/{repo_slug}/actions/workflows/verify.yml/runs"
            f"?event=push&status=success&per_page={PAGE_SIZE}&page={page}"
        )
        try:
            result = runner(
                ["gh", "api", url],
                capture_output=True,
                text=True,
                encoding="utf-8",
            )
        except OSError as exc:
            raise ApiError(str(exc)) from exc
        if result.returncode != 0:
            message = (result.stderr or "").strip() or f"gh api exited {result.returncode}"
            raise ApiError(message)
        try:
            data = json.loads(result.stdout)
        except (TypeError, ValueError) as exc:
            raise ApiError(f"invalid JSON: {exc}") from exc
        if not isinstance(data, dict) or not isinstance(data.get("workflow_runs"), list):
            raise ApiError("unexpected API answer")
        runs = data["workflow_runs"]
        for run in runs:
            if isinstance(run, dict):
                sha = run.get("head_sha")
                if valid_sha(sha):
                    shas.append(sha)
        if len(runs) < PAGE_SIZE:
            break
        page += 1
    return shas


def decide(
    repo: str,
    event_name: str,
    head_sha: str,
    pr_base_sha: str = "",
    success_shas_provider=None,
) -> bool:
    """Return True when the full check must run."""
    if event_name == "push":
        if success_shas_provider is None:
            print("No run provider. Run the full check.")
            return True
        try:
            success_shas = success_shas_provider()
        except Exception as exc:
            print(f"Run lookup failed: {exc}. Run the full check.")
            return True
        if not isinstance(success_shas, (list, tuple, set)) or not success_shas:
            print("No successful push run. Run the full check.")
            return True
        base = newest_successful_ancestor(repo, head_sha, list(success_shas))
    elif event_name == "pull_request":
        base = merge_base(repo, pr_base_sha, head_sha)
    else:
        print(f"Unknown event: {event_name!r}. Run the full check.")
        return True

    if not base:
        print("No usable base. Run the full check.")
        return True

    entries = changed_entries(repo, base, head_sha)
    if entries is None:
        print("The diff failed. Run the full check.")
        return True
    if not entries:
        print("The diff is empty. Run the full check.")
        return True

    for path, old_mode, new_mode in entries:
        if old_mode not in ALLOWED_MODES or new_mode not in ALLOWED_MODES:
            print(f"Code path changed: {path}")
            return True

    for path, _old_mode, _new_mode in entries:
        if not is_document(path):
            print(f"Code path changed: {path}")
            return True

    print(f"Only documents changed ({len(entries)} paths). Run the docs job.")
    return False


def main() -> int:
    repo = os.environ.get("GITHUB_WORKSPACE") or os.getcwd()
    event_name = os.environ.get("EVENT_NAME", "")
    head_sha = os.environ.get("HEAD_SHA", "")
    pr_base_sha = os.environ.get("PR_BASE_SHA", "")
    repo_slug = os.environ.get("GITHUB_REPOSITORY", "")

    try:
        code = decide(
            repo,
            event_name,
            head_sha,
            pr_base_sha,
            lambda: fetch_successful_push_shas(repo_slug),
        )
    except Exception as exc:
        print(f"Unexpected error: {exc}. Run the full check.")
        code = True
    line = f"code={'true' if code else 'false'}\n"
    output_path = os.environ.get("GITHUB_OUTPUT")
    if output_path:
        with open(output_path, "a", encoding="utf-8") as handle:
            handle.write(line)
    print(line, end="")
    return 0


if __name__ == "__main__":
    sys.exit(main())
