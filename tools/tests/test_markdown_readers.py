"""Guard: every test or tool source that names a repository Markdown file.

A reader must run in the `docs` job, or the Markdown file it reads must count
as code in `.github/scripts/changed_code.py`.
"""

from __future__ import annotations

import ast
import importlib.util
import re
import subprocess
from collections import defaultdict
from pathlib import Path, PurePosixPath

REPO_ROOT = Path(__file__).resolve().parents[2]
WORKFLOW = REPO_ROOT / ".github" / "workflows" / "verify.yml"
SCRIPT = REPO_ROOT / ".github" / "scripts" / "changed_code.py"

MARKDOWN_NAME = re.compile(r"[A-Za-z0-9_./\\-]+\.md\b")
SCAN_ROOTS = ("tests", "src", "tools", "tasks", ".github/scripts")
SUFFIXES = {".py", ".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs", ".rs"}
SKIP_DIRS = {".venv", "node_modules", "__pycache__"}

# Files that name Markdown files without reading them.
NON_READERS = {
    "tools/tests/test_changed_code.py": "test fixtures in temporary repositories",
    "tools/parity/make_golden.py": "message text only",
}


def load_changed_code():
    spec = importlib.util.spec_from_file_location("changed_code_guard", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    spec.loader.exec_module(module)
    return module


def tracked_markdown() -> list[str]:
    result = subprocess.run(
        ["git", "ls-files", "*.md"],
        cwd=REPO_ROOT,
        capture_output=True,
        text=True,
        encoding="utf-8",
    )
    assert result.returncode == 0, result.stderr
    return sorted(line.strip() for line in result.stdout.splitlines() if line.strip())


def docs_job_text() -> str:
    lines = WORKFLOW.read_text(encoding="utf-8").splitlines()
    start = next(i for i, line in enumerate(lines) if line.rstrip() == "  docs:")
    end = len(lines)
    for i in range(start + 1, len(lines)):
        if re.match(r"^  [A-Za-z0-9_-]+:\s*$", lines[i]):
            end = i
            break
    section = [
        line for line in lines[start:end] if not line.lstrip().startswith("#")
    ]
    return "\n".join(section)


def in_docs_job(reader: str, docs: str) -> bool:
    if reader in docs:
        return True
    if reader.startswith("tasks/test_") and (
        'unittest discover -s tasks -p "test_*.py"' in docs
    ):
        return True
    return False


def python_strings(source: str) -> set[str]:
    tree = ast.parse(source)
    docstrings = set()
    for node in ast.walk(tree):
        if isinstance(node, (ast.Module, ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)):
            body = getattr(node, "body", [])
            if (
                body
                and isinstance(body[0], ast.Expr)
                and isinstance(body[0].value, ast.Constant)
                and isinstance(body[0].value.value, str)
            ):
                docstrings.add(id(body[0].value))
    values = set()
    for node in ast.walk(tree):
        if (
            isinstance(node, ast.Constant)
            and isinstance(node.value, str)
            and id(node) not in docstrings
        ):
            values.update(MARKDOWN_NAME.findall(node.value))
    return values


def code_markdown_names(source: str) -> set[str]:
    source = re.sub(r"/\*.*?\*/", "", source, flags=re.DOTALL)
    source = re.sub(r"(?m)//.*$", "", source)
    return set(MARKDOWN_NAME.findall(source))


def resolve(name: str, tracked: list[str], by_basename) -> list[str]:
    raw = name.replace("\\", "/").split("?", 1)[0].split("#", 1)[0]
    while raw.startswith("../"):
        raw = raw[3:]
    if raw.startswith("./"):
        raw = raw[2:]
    if raw in tracked:
        return [raw]
    if "/" in raw:
        suffix = [path for path in tracked if path.endswith("/" + raw)]
        if suffix:
            return suffix
    return by_basename.get(PurePosixPath(raw).name, [])


def test_every_markdown_reader_is_covered():
    module = load_changed_code()
    tracked = tracked_markdown()
    by_basename = defaultdict(list)
    for path in tracked:
        by_basename[PurePosixPath(path).name].append(path)
    docs = docs_job_text()
    missing = []
    for root_name in SCAN_ROOTS:
        root = REPO_ROOT / root_name
        if not root.exists():
            continue
        for path in sorted(root.rglob("*")):
            if not path.is_file() or path.suffix not in SUFFIXES:
                continue
            if any(part in SKIP_DIRS for part in path.parts):
                continue
            relative = path.relative_to(REPO_ROOT).as_posix()
            if relative in NON_READERS:
                continue
            text = path.read_text(encoding="utf-8", errors="ignore")
            names = python_strings(text) if path.suffix == ".py" else code_markdown_names(text)
            references = set()
            for name in names:
                references.update(resolve(name, tracked, by_basename))
            if not references:
                continue
            if all(not module.is_document(target) for target in references):
                continue
            if in_docs_job(relative, docs):
                continue
            missing.append(f"{relative}: {', '.join(sorted(references))}")
    assert not missing, "Markdown readers outside the docs job and the code list:\n" + "\n".join(missing)
