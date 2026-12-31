"""Tests for the static landing page in `web/` (ticket 72).

The page is one HTML file, one CSS file, and one script. It loads no
file from another host. Every local file it names exists. No banned
word describes the output.
"""

from __future__ import annotations

import json
import re
import struct
import zlib
from html.parser import HTMLParser
from pathlib import Path
from xml.etree import ElementTree

REPO_ROOT = Path(__file__).resolve().parents[2]
WEB = REPO_ROOT / "web"
INDEX = WEB / "index.html"
STYLE = WEB / "style.css"
SCRIPT = WEB / "script.js"
FONT_DIR = WEB / "fonts"
OG_IMAGE = WEB / "og-image.png"
SITEMAP = WEB / "sitemap.xml"
WORKFLOW = REPO_ROOT / ".github" / "workflows" / "deploy-web.yml"
README = REPO_ROOT / "README.md"

REPO_URL = "https://github.com/WhiteLicorice/melomae"
PAGE_URL = "https://whitelicorice.github.io/melomae/"
OG_IMAGE_URL = PAGE_URL + "og-image.png"
TAGLINE = "Melomae puts them back, in lossless FLAC."
END_LEDE = "Your songs come back in lossless FLAC."
README_MACHINE = "It all happens on your own machine. No audio leaves the house."
META_DESCRIPTION = (
    "Turn old MP3s into lossless FLACs with the missing highs filled back in. "
    "Free, offline music restoration for Windows and Linux."
)
OLD_HOOK = "Brighter, fuller versions of the songs you already own"
BANNED = [
    re.compile(pattern, re.IGNORECASE)
    for pattern in (
        r"\blossless[\s-]+(?:quality|sound|audio|restoration)\b",
        r"\boriginal quality\b",
        r"\brecovered\b",
        r"\bAI\b",
    )
]
LOSSLESS_BAN = BANNED[0]


class PageParser(HTMLParser):
    def __init__(self) -> None:
        super().__init__()
        self.loads: list[str] = []
        self.anchors: list[str] = []
        self.string_buttons = 0
        self.string_labels: list[str] = []
        self.switches: list[dict[str, str]] = []
        self.meta: dict[str, str] = {}
        self.canonical: list[str] = []
        self.icons: list[dict[str, str]] = []
        self.json_ld: list[str] = []
        self._json_ld: list[str] | None = None

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        values = {name: (value or "") for name, value in attrs}
        if tag == "link" and values.get("href"):
            rels = values.get("rel", "").split()
            if "canonical" in rels:
                self.canonical.append(values["href"])
            if "icon" in rels or "apple-touch-icon" in rels:
                self.icons.append(values)
            if "canonical" not in rels:
                self.loads.append(values["href"])
        elif tag == "script" and values.get("type") == "application/ld+json":
            self._json_ld = []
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

    def handle_data(self, data: str) -> None:
        if self._json_ld is not None:
            self._json_ld.append(data)

    def handle_endtag(self, tag: str) -> None:
        if tag == "script" and self._json_ld is not None:
            self.json_ld.append("".join(self._json_ld))
            self._json_ld = None


def parse_page() -> PageParser:
    parser = PageParser()
    parser.feed(INDEX.read_text(encoding="utf-8"))
    return parser


def png_dimensions(path: Path) -> tuple[int, int]:
    data = path.read_bytes()
    assert data[:8] == b"\x89PNG\r\n\x1a\n", f"not a PNG: {path.name}"
    return struct.unpack(">II", data[16:24])


def png_alpha_corners(path: Path) -> list[int | None]:
    """Return the alpha value of the four corners, or None when the PNG has no alpha."""
    data = path.read_bytes()
    assert data[:8] == b"\x89PNG\r\n\x1a\n", f"not a PNG: {path.name}"
    pos = 8
    idat = bytearray()
    width = height = bit_depth = color_type = None
    while pos < len(data):
        length = struct.unpack(">I", data[pos:pos + 4])[0]
        chunk_type = data[pos + 4:pos + 8]
        chunk = data[pos + 8:pos + 8 + length]
        pos += 12 + length
        if chunk_type == b"IHDR":
            width, height, bit_depth, color_type, _comp, _filt, interlace = struct.unpack(
                ">IIBBBBB", chunk
            )
            assert bit_depth == 8 and interlace == 0, f"{path.name}: unsupported PNG layout"
        elif chunk_type == b"IDAT":
            idat += chunk
        elif chunk_type == b"IEND":
            break
    assert color_type in (0, 2, 4, 6), f"{path.name}: unsupported color type {color_type}"
    channels = {0: 1, 2: 3, 4: 2, 6: 4}[color_type]
    raw = zlib.decompress(bytes(idat))
    stride = width * channels
    rows: list[bytes] = []
    prev = bytearray(stride)
    index = 0
    for _ in range(height):
        filter_type = raw[index]
        index += 1
        line = bytearray(raw[index:index + stride])
        index += stride
        if filter_type == 1:
            for i in range(channels, stride):
                line[i] = (line[i] + line[i - channels]) & 0xFF
        elif filter_type == 2:
            for i in range(stride):
                line[i] = (line[i] + prev[i]) & 0xFF
        elif filter_type == 3:
            for i in range(stride):
                left = line[i - channels] if i >= channels else 0
                line[i] = (line[i] + ((left + prev[i]) >> 1)) & 0xFF
        elif filter_type == 4:
            for i in range(stride):
                left = line[i - channels] if i >= channels else 0
                up = prev[i]
                up_left = prev[i - channels] if i >= channels else 0
                p = left + up - up_left
                pa, pb, pc = abs(p - left), abs(p - up), abs(p - up_left)
                pred = left if (pa <= pb and pa <= pc) else (up if pb <= pc else up_left)
                line[i] = (line[i] + pred) & 0xFF
        elif filter_type != 0:
            raise AssertionError(f"{path.name}: unsupported PNG filter {filter_type}")
        rows.append(bytes(line))
        prev = line
    if channels < 4:
        return [None, None, None, None]
    alpha = channels - 1
    return [
        rows[0][alpha],
        rows[0][(width - 1) * channels + alpha],
        rows[height - 1][alpha],
        rows[height - 1][(width - 1) * channels + alpha],
    ]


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
    for path in (INDEX, STYLE, SCRIPT, README):
        text = path.read_text(encoding="utf-8")
        for pattern in BANNED:
            match = pattern.search(text)
            assert match is None, f"{path.name}: banned word {match.group(0)!r}"


def test_lossless_ban_allows_the_file_not_the_sound() -> None:
    for phrase in (
        "lossless quality",
        "lossless sound",
        "lossless audio",
        "lossless restoration",
        "Lossless  Quality",
        "lossless-quality",
    ):
        assert LOSSLESS_BAN.search(phrase), f"ban missed {phrase!r}"
    for phrase in (
        "Melomae puts them back, in lossless FLAC.",
        "lossless FLACs",
        "Lossless files.",
        "a lossless file",
    ):
        assert LOSSLESS_BAN.search(phrase) is None, f"ban caught {phrase!r}"


def test_old_hook_is_gone_from_the_page_and_readme() -> None:
    assert "Brighter, fuller" not in INDEX.read_text(encoding="utf-8")
    assert "Brighter, fuller" not in README.read_text(encoding="utf-8")
    for path in WEB.rglob("*"):
        if path.is_file() and path.suffix in {".html", ".css", ".js", ".md", ".svg", ".xml", ".txt"}:
            assert "Brighter, fuller" not in path.read_text(encoding="utf-8"), path.name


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


def test_canonical_link_names_the_page() -> None:
    parser = parse_page()
    assert parser.canonical == [PAGE_URL], f"canonical links: {parser.canonical!r}"
    assert parser.meta.get("og:url") == PAGE_URL


def test_share_metadata_has_site_locale_size_and_alt() -> None:
    parser = parse_page()
    assert parser.meta.get("og:site_name") == "Melomae"
    assert parser.meta.get("og:locale") == "en_US"
    assert parser.meta.get("og:image:width") == "1200"
    assert parser.meta.get("og:image:height") == "630"
    alt = parser.meta.get("og:image:alt", "")
    assert alt.strip(), "og:image has no alt text"
    assert parser.meta.get("twitter:image:alt") == alt


def test_title_and_description_lengths() -> None:
    match = re.search(r"<title>(.*?)</title>", INDEX.read_text(encoding="utf-8"), re.DOTALL)
    assert match, "the page has no title"
    title = match.group(1).strip()
    assert "Your songs are missing strings" in title
    assert len(title) < 60, f"title is {len(title)} characters: {title!r}"
    parser = parse_page()
    assert parser.meta.get("og:title") == title
    assert parser.meta.get("twitter:title") == title
    description = parser.meta.get("description", "")
    assert description == META_DESCRIPTION
    assert len(description) <= 160, f"description is {len(description)} characters"
    for key in ("og:description", "twitter:description"):
        assert parser.meta.get(key) == TAGLINE, f"{key} does not carry the tagline"
    assert len(TAGLINE) <= 160
    assert f'<p class="lede">{END_LEDE}</p>' in INDEX.read_text(encoding="utf-8")


def test_json_ld_is_a_software_application() -> None:
    parser = parse_page()
    assert len(parser.json_ld) == 1, "the page has one JSON-LD block"
    raw = parser.json_ld[0]
    for pattern in BANNED:
        match = pattern.search(raw)
        assert match is None, f"json-ld holds banned word {match.group(0)!r}"
    assert "download" not in raw.lower(), "json-ld holds a download link"
    assert "/releases" not in raw.lower(), "json-ld holds a download link"
    data = json.loads(raw)
    assert data["@context"] == "https://schema.org"
    assert data["@type"] == "SoftwareApplication"
    assert data["name"] == "Melomae"
    description = data["description"]
    assert description == META_DESCRIPTION
    assert len(description) <= 160, f"json-ld description is {len(description)} characters"
    assert "Windows" in data["operatingSystem"]
    assert "Linux" in data["operatingSystem"]
    assert data["applicationCategory"] == "MultimediaApplication"
    assert data["offers"]["@type"] == "Offer"
    assert data["offers"]["price"] == 0
    assert data["license"] == REPO_URL + "/blob/master/LICENSE"
    assert data["url"] == PAGE_URL
    assert data["sameAs"] == REPO_URL
    assert data["image"] == OG_IMAGE_URL
    for absent in (
        "aggregateRating",
        "review",
        "softwareVersion",
        "version",
        "installUrl",
        "downloadUrl",
    ):
        assert absent not in data, f"json-ld states {absent} while no release exists"


def test_sitemap_names_the_canonical_address() -> None:
    assert SITEMAP.is_file(), "missing file: web/sitemap.xml"
    root = ElementTree.fromstring(SITEMAP.read_text(encoding="utf-8"))
    namespace = {"sitemap": "http://www.sitemaps.org/schemas/sitemap/0.9"}
    locs = [loc.text for loc in root.findall("sitemap:url/sitemap:loc", namespace)]
    assert locs == [PAGE_URL], f"sitemap locations: {locs!r}"
    assert locs == parse_page().canonical


def test_head_icons_exist_with_their_stated_sizes() -> None:
    parser = parse_page()
    by_rel: dict[str, list[dict[str, str]]] = {}
    for icon in parser.icons:
        by_rel.setdefault(icon.get("rel", ""), []).append(icon)
    assert "icon" in by_rel, "the head names an icon"
    assert "apple-touch-icon" in by_rel, "the head names an apple-touch-icon"
    svg_icons = [icon for icon in by_rel["icon"] if icon.get("type") == "image/svg+xml"]
    png_icons = [icon for icon in by_rel["icon"] if icon.get("type") == "image/png"]
    assert svg_icons, "the head names an SVG icon"
    assert all(icon.get("sizes") == "any" for icon in svg_icons), (
        "the SVG icon link states sizes=any"
    )
    assert png_icons, "the head names a PNG icon"
    assert any(
        icon.get("href") == "icon-192.png"
        and icon.get("sizes") == "192x192"
        for icon in png_icons
    ), "the head names icon-192.png at 192x192"
    assert any(
        icon.get("href") == "apple-touch-icon.png"
        and icon.get("sizes") == "180x180"
        for icon in by_rel["apple-touch-icon"]
    ), "the head names apple-touch-icon.png at 180x180"
    for icon in parser.icons:
        href = icon.get("href", "")
        target = (WEB / href).resolve()
        assert target.is_file(), f"icon does not exist: {href}"
        sizes = icon.get("sizes")
        if target.suffix == ".png":
            assert sizes, f"{href} states no size"
            width, height = sizes.split("x")
            assert png_dimensions(target) == (int(width), int(height)), (
                f"{href} is not {sizes}"
            )
        else:
            assert target.suffix == ".svg", f"unknown icon type: {href}"
    touch = WEB / "apple-touch-icon.png"
    alpha = png_alpha_corners(touch)
    assert all(value in (None, 255) for value in alpha), (
        f"apple-touch-icon.png has transparent corners: {alpha!r}"
    )


AUDIO_DIR = WEB / "audio"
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


def test_readme_hero_puts_the_icon_first() -> None:
    readme = README.read_text(encoding="utf-8")
    hero = readme.split("## Why you want it", 1)[0]
    assert '<div align="center">' in hero
    assert 'src="https://whitelicorice.github.io/melomae/icon.svg"' in hero
    assert 'width="96"' in hero and 'height="96"' in hero
    assert 'alt="Melomae app icon"' in hero
    assert "<h1>Melomae</h1>" in hero
    assert "<strong>Your songs are missing strings.</strong>" in hero
    for line in (
        TAGLINE,
        README_MACHINE,
        "“Tell My Ma” by Hanging Stones",
    ):
        assert line in hero, f"README hero lost: {line}"
    assert "- **Lossless files.** Your songs come out as 24-bit FLAC, with new highs where the old file went quiet." in readme
    for href in (
        "https://github.com/WhiteLicorice/melomae/releases",
        "https://whitelicorice.github.io/melomae/#hear",
        "FEATURES.md",
        "CONTRIBUTING.md",
    ):
        assert f'href="{href}"' in hero, f"README hero link missing: {href}"
    assert 'src="docs/images/sound.jpg"' in hero
    icon_at = hero.index("icon.svg")
    name_at = hero.index("<h1>Melomae</h1>")
    picture_at = hero.index("docs/images/sound.jpg")
    click_at = hero.index("Click this. Go on.")
    credit_at = hero.index("“Tell My Ma” by Hanging Stones")
    assert icon_at < name_at < picture_at < click_at < credit_at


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
