"""Tests for the static landing page in `web/` (ticket 72).

The page is one HTML file, one CSS file, and one script. It loads no
file from another host. Every local file it names exists. No banned
word describes the output.
"""

from __future__ import annotations

import re
import struct
from html.parser import HTMLParser
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
WEB = REPO_ROOT / "web"
INDEX = WEB / "index.html"
STYLE = WEB / "style.css"
SCRIPT = WEB / "script.js"
FONT_DIR = WEB / "fonts"
OG_IMAGE = WEB / "og-image.png"
WORKFLOW = REPO_ROOT / ".github" / "workflows" / "deploy-web.yml"

REPO_URL = "https://github.com/WhiteLicorice/melomae"
BANNED = [
    re.compile(pattern, re.IGNORECASE)
    for pattern in (r"\blossless\b", r"\boriginal quality\b", r"\brecovered\b", r"\bAI\b")
]


class PageParser(HTMLParser):
    def __init__(self) -> None:
        super().__init__()
        self.loads: list[str] = []
        self.anchors: list[str] = []
        self.string_buttons = 0
        self.string_labels: list[str] = []
        self.switches: list[dict[str, str]] = []
        self.meta: dict[str, str] = {}

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        values = {name: (value or "") for name, value in attrs}
        if tag == "link" and values.get("href"):
            self.loads.append(values["href"])
        elif tag == "script" and values.get("src"):
            self.loads.append(values["src"])
        elif tag == "img" and values.get("src"):
            self.loads.append(values["src"])
        elif tag == "a" and values.get("href"):
            self.anchors.append(values["href"])
        if tag == "meta" and values.get("property") and values.get("content"):
            self.meta[values["property"]] = values["content"]
        if tag == "meta" and values.get("name") and values.get("content"):
            self.meta[values["name"]] = values["content"]
        if tag == "button" and "string" in values.get("class", "").split():
            self.string_buttons += 1
            self.string_labels.append(values.get("aria-label", ""))
        if tag == "button" and "data-strings-state" in values:
            self.switches.append(values)


def parse_page() -> PageParser:
    parser = PageParser()
    parser.feed(INDEX.read_text(encoding="utf-8"))
    return parser


def test_page_files_exist() -> None:
    for path in (INDEX, STYLE, SCRIPT, OG_IMAGE, WORKFLOW):
        assert path.is_file(), f"missing file: {path.relative_to(REPO_ROOT)}"
    assert FONT_DIR.is_dir(), "missing folder: web/fonts"
    font_files = [p for p in FONT_DIR.iterdir() if p.suffix == ".woff2"]
    assert font_files, "web/fonts holds no WOFF2 font file"
    licences = [p for p in FONT_DIR.iterdir() if p.name.upper().startswith("OFL")]
    assert licences, "web/fonts holds no OFL licence file"


def test_local_loads_exist_and_stay_local() -> None:
    parser = parse_page()
    assert parser.loads, "the page loads its stylesheet and script"
    for reference in parser.loads:
        assert not reference.startswith(("http://", "https://", "//")), (
            f"load from another host: {reference}"
        )
        target = (WEB / reference.split("#")[0].split("?")[0]).resolve()
        assert target.is_file(), f"local load does not exist: {reference}"


def test_css_urls_exist_and_stay_local() -> None:
    css = STYLE.read_text(encoding="utf-8")
    for reference in re.findall(r"url\(\s*['\"]?([^'\")]+)['\"]?\s*\)", css):
        assert not reference.startswith(("http://", "https://", "//", "data:")), (
            f"css load from another host: {reference}"
        )
        target = (WEB / reference).resolve()
        assert target.is_file(), f"css load does not exist: {reference}"
    assert "@font-face" in css


CREDIT_HOSTS = (
    "https://archive.org/",
    "https://creativecommons.org/",
)


def test_anchors_stay_relative_or_credit_the_repository() -> None:
    parser = parse_page()
    assert parser.anchors, "the page has links"
    for reference in parser.anchors:
        if reference.startswith(("http://", "https://")):
            allowed = (
                reference == REPO_URL
                or reference.startswith(REPO_URL + "/")
                or reference.startswith(CREDIT_HOSTS)
            )
            assert allowed, f"link leaves the allowed hosts: {reference}"


def test_no_banned_word_in_text_files() -> None:
    for path in (INDEX, STYLE, SCRIPT):
        text = path.read_text(encoding="utf-8")
        for pattern in BANNED:
            match = pattern.search(text)
            assert match is None, f"{path.name}: banned word {match.group(0)!r}"


def test_content_stands_without_javascript() -> None:
    parser = parse_page()
    assert parser.string_buttons == 8
    assert len(parser.switches) == 2
    pressed = [s["aria-pressed"] for s in parser.switches]
    assert pressed.count("true") == 1
    assert parser.string_labels[:3] == [
        "Broken string, 21 kHz",
        "Broken string, 19 kHz",
        "Broken string, 17 kHz",
    ]


def test_share_links_are_absolute() -> None:
    parser = parse_page()
    image = "https://whitelicorice.github.io/melomae/og-image.png"
    assert parser.meta.get("og:image") == image
    assert parser.meta.get("twitter:image") == image
    assert parser.meta.get("og:url") == "https://whitelicorice.github.io/melomae/"


def test_reduced_motion_is_in_the_stylesheet() -> None:
    css = STYLE.read_text(encoding="utf-8")
    assert "prefers-reduced-motion" in css


def test_share_picture_is_1200_by_630() -> None:
    data = OG_IMAGE.read_bytes()
    assert data[:8] == b"\x89PNG\r\n\x1a\n"
    width, height = struct.unpack(">II", data[16:24])
    assert (width, height) == (1200, 630)


AUDIO_DIR = WEB / "audio"
README = REPO_ROOT / "README.md"
SONGS = (
    ("tellmyma", "Tell My Ma", "Hanging Stones", "https://creativecommons.org/licenses/by-sa/3.0/"),
    ("karjala", "Karjala", "Valkyrend Variete", "https://creativecommons.org/licenses/by-sa/3.0/"),
    ("barthelasse", "La Barthelasse", "Stefano Baldan", "https://creativecommons.org/licenses/by/4.0/"),
    ("willow", "The Willow Tree", "Fern Vale", "https://creativecommons.org/licenses/by-sa/4.0/"),
)


def test_clips_exist_and_fit_under_eight_megabytes() -> None:
    total = 0
    for slug, _title, _artist, _deed in SONGS:
        for version in ("mp3", "melomae"):
            clip = AUDIO_DIR / f"{slug}-{version}.m4a"
            assert clip.is_file(), f"missing clip: {clip.relative_to(REPO_ROOT)}"
            assert clip.stat().st_size > 0
    for path in AUDIO_DIR.iterdir():
        if path.is_file():
            total += path.stat().st_size
    assert total < 8_000_000, f"web/audio holds {total} bytes"


def test_each_clip_has_a_licence_entry() -> None:
    licences = (AUDIO_DIR / "LICENSES.md").read_text(encoding="utf-8")
    for slug, title, artist, deed in SONGS:
        assert title in licences, f"{slug}: title missing from LICENSES.md"
        assert artist in licences, f"{slug}: artist missing from LICENSES.md"
        assert deed in licences, f"{slug}: licence link missing from LICENSES.md"
        assert f"{slug}-mp3.m4a" in licences, f"{slug}: mp3 clip missing from LICENSES.md"
        assert f"{slug}-melomae.m4a" in licences, f"{slug}: melomae clip missing from LICENSES.md"


def test_no_audio_loads_at_page_load() -> None:
    text = INDEX.read_text(encoding="utf-8")
    parser = parse_page()
    assert all(".m4a" not in reference for reference in parser.loads)
    assert "<audio" not in text.lower()
    assert 'id="hear"' in text
    assert "Hear the missing strings" in text
    assert "Tell My Ma" in text
    assert "Hanging Stones" in text


def test_readme_licence_table_lists_the_clips() -> None:
    licence = README.read_text(encoding="utf-8").split("## License", 1)[1].split("## Attribution", 1)[0]
    assert "web/audio" in licence
    assert "CC BY-SA 3.0" in licence
    assert "CC BY 4.0" in licence
    assert "CC BY-SA 4.0" in licence


def test_one_main_wraps_the_sections() -> None:
    text = INDEX.read_text(encoding="utf-8")
    assert text.count("<main") == 1
    main_open = text.index("<main")
    main_close = text.index("</main>")
    assert text.index("<nav") < main_open
    assert text.index("<header") < main_open
    assert text.index("<footer") > main_close
    for section in ("section-hear", "section-songs", "section-home", "section-end"):
        assert main_open < text.index(section) < main_close, section


def test_forced_colors_distinguish_pressed_controls() -> None:
    css = STYLE.read_text(encoding="utf-8")
    assert "@media (forced-colors: active)" in css
    block = css.split("@media (forced-colors: active)", 1)[1]
    pressed_rule = block.split("}", 1)[0]
    assert '[aria-pressed="true"]' in pressed_rule
    assert "forced-color-adjust" in pressed_rule
    assert "Highlight" in pressed_rule
    assert "outline" not in pressed_rule


def test_audio_context_failure_is_handled() -> None:
    script = SCRIPT.read_text(encoding="utf-8")
    hero, hear = script.split("// The hear section", 1)
    assert "try" in hero and "catch" in hero
    hear_start = hear.split("function start(", 1)[1]
    assert "try" in hear_start.split("function pause(", 1)[0]


def test_workflow_runs_only_when_dispatched() -> None:
    text = WORKFLOW.read_text(encoding="utf-8")
    assert "workflow_dispatch:" in text
    assert "push:" not in text
    assert "pull_request:" not in text
