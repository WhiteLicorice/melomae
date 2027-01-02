#!/usr/bin/env python3
"""Wait for the verify run of one commit. Green goes on; red stops.

Usage: python3 .github/scripts/ci_gate.py <commit>

Environment: GH_TOKEN, GITHUB_REPOSITORY, GATE_MAX_SECONDS (default
1800), GATE_POLL_SECONDS (default 30).

The gate reads the newest push run of verify.yml for the exact
commit. A documentation-only commit skips the long verify job and
runs the docs job instead. The run still concludes success, and
this gate reads the run conclusion, so that case goes on. A commit
on a build/** branch has no verify push run by design. The release
gate runs only on a publish run, and a publish commit stands on
master, where verify ran.
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
import time


def default_runner(cmd: list[str]) -> tuple[int, str, str]:
    result = subprocess.run(cmd, capture_output=True, text=True)
    return result.returncode, result.stdout, result.stderr


def wait_for_ci(commit: str, runner, *, max_seconds: int = 1800,
                poll_seconds: int = 30, sleep=time.sleep,
                clock=time.monotonic) -> tuple[bool, str]:
    deadline = clock() + max_seconds
    while True:
        rc, out, err = runner([
            "gh", "run", "list", "--workflow=verify.yml", "--event", "push",
            f"--commit={commit}", "--limit", "1", "--json",
            "status,conclusion"])
        if rc != 0:
            return False, f"gh run list failed; the verify result for {commit} is unknown"
        try:
            runs = json.loads(out or "[]")
        except json.JSONDecodeError:
            runs = []
        if runs:
            status = runs[0].get("status", "")
            conclusion = runs[0].get("conclusion") or ""
            if status == "completed":
                if conclusion == "success":
                    return True, f"verify for {commit} concluded success"
                return False, f"verify for {commit} is {conclusion or 'not success'}"
            label = status or "running"
        else:
            label = "missing"
        if clock() >= deadline:
            return False, (f"verify for {commit} is {label} after "
                           f"{max_seconds} seconds, not success")
        print(f"verify for {commit} is {label}. Waiting {poll_seconds} seconds.")
        sleep(poll_seconds)


def main(argv: list[str]) -> int:
    if len(argv) != 1:
        print("::error::ci_gate.py needs a commit")
        return 1
    if not os.environ.get("GH_TOKEN"):
        print("::error::GH_TOKEN is required to read the verify result")
        return 1
    max_seconds = int(os.environ.get("GATE_MAX_SECONDS", "1800"))
    poll_seconds = int(os.environ.get("GATE_POLL_SECONDS", "30"))
    ok, reason = wait_for_ci(argv[0], default_runner, max_seconds=max_seconds,
                             poll_seconds=poll_seconds)
    print(("::notice::" if ok else "::error::") + reason)
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
