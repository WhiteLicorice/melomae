"""Tests for the header script forms (task 66, review R34 finding F9).

The script in `tools/add_license_headers.py` prepares the two-line
license header for the shipped sources. It must keep a byte order
mark first and a shebang line first. It must leave the generated
`src/bindings.ts` (ticket 18) out. The shebang and BOM Rust probes
must compile after the insert when `rustc` stands on the machine.
"""

from __future__ import annotations

import importlib.util
import shutil
import subprocess
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
SCRIPT = Path(__file__).resolve().parents[1] / "add_license_headers.py"

HEADER = (
    b"// SPDX-License-Identifier: GPL-3.0-only\n"
    b"// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS\n"
)


def load_module():
    spec = importlib.util.spec_from_file_location("add_license_headers", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    spec.loader.exec_module(module)
    return module


def test_plain_header_insert():
    module = load_module()
    out = module.insert_header(b"fn main() {}\n")
    assert out == HEADER + b"fn main() {}\n"


def test_bom_stays_first():
    module = load_module()
    out = module.insert_header(b"\xef\xbb\xbffn main() {}\n")
    assert out == b"\xef\xbb\xbf" + HEADER + b"fn main() {}\n"


def test_shebang_stays_first():
    module = load_module()
    source = b"#!/usr/bin/env rustx\nfn main() {}\n"
    out = module.insert_header(source)
    assert out == b"#!/usr/bin/env rustx\n" + HEADER + b"fn main() {}\n"


def test_shebang_without_line_end_gets_one():
    module = load_module()
    out = module.insert_header(b"#!/usr/bin/env rustx")
    assert out == b"#!/usr/bin/env rustx\n" + HEADER


def test_inner_attribute_is_not_a_shebang():
    module = load_module()
    source = b"#![cfg_attr(not(debug_assertions), windows_subsystem = \"windows\")]\n"
    out = module.insert_header(source)
    assert out == HEADER + source


def test_crlf_header_form():
    module = load_module()
    out = module.insert_header(b"fn main() {}\r\n")
    assert out == HEADER.replace(b"\n", b"\r\n") + b"fn main() {}\r\n"


def compile_probe(tmp_path: Path, name: str, raw: bytes):
    module = load_module()
    rustc = shutil.which("rustc")
    if rustc is None:
        return
    source = tmp_path / name
    source.write_bytes(module.insert_header(raw))
    result = subprocess.run(
        [rustc, str(source), "-o", str(tmp_path / (name + ".exe"))],
        capture_output=True,
    )
    assert result.returncode == 0, result.stderr.decode("utf-8", "replace")


def test_shebang_rust_probe_compiles(tmp_path: Path):
    compile_probe(tmp_path, "probe_shebang.rs", b"#!/usr/bin/env rustx\nfn main() {}\n")


def test_bom_rust_probe_compiles(tmp_path: Path):
    compile_probe(tmp_path, "probe_bom.rs", b"\xef\xbb\xbffn main() {}\n")


def test_generated_bindings_file_stays_out(tmp_path: Path, monkeypatch):
    module = load_module()
    src = tmp_path / "src"
    src.mkdir()
    (src / "bindings.ts").write_text("export const generated = 1;\n")
    (src / "main.ts").write_text("export const mine = 1;\n")
    monkeypatch.setattr(module, "ROOTS", [src])
    targets = [path.name for path in module.target_files()]
    assert targets == ["main.ts"]


def test_apply_is_idempotent(tmp_path: Path, monkeypatch):
    module = load_module()
    src = tmp_path / "src"
    src.mkdir()
    target = src / "main.ts"
    target.write_text("export const mine = 1;\n")
    monkeypatch.setattr(module, "ROOTS", [src])
    assert module.main(["--apply"]) == 0
    once = target.read_bytes()
    assert module.main(["--apply"]) == 0
    assert target.read_bytes() == once
    assert once.count(b"SPDX-License-Identifier") == 1
