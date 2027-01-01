use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use lofty::config::{ParseOptions, WriteOptions};
use lofty::file::AudioFile;
use lofty::id3::v2::{
    CommentFrame, Frame, FrameId, Id3v2Tag, TextInformationFrame, UnsynchronizedTextFrame,
    UrlLinkFrame,
};
use lofty::mp4::{Atom, AtomData, AtomIdent, DataType, Ilst, Mp4File};
use lofty::ogg::tag::VorbisComments;
use lofty::ogg::OggPictureStorage;
use lofty::picture::{MimeType, Picture, PictureType};
use lofty::prelude::TagExt;
use lofty::tag::items::UNKNOWN_LANGUAGE;
use lofty::tag::{ItemKey, ItemValue, Tag, TagItem, TagType};
use lofty::TextEncoding;

use melomae_core::decode::{decode_file, AudioBuffer};
use melomae_core::encode::{encode, EncodeResult, OutputFormat};
use melomae_core::tag_copy::{read_tags, TagSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SourceFormat {
    Flac,
    Mp3,
    Wav,
    Vorbis,
    Opus,
    M4a,
}

impl SourceFormat {
    const ALL: [SourceFormat; 6] = [
        SourceFormat::Flac,
        SourceFormat::Mp3,
        SourceFormat::Wav,
        SourceFormat::Vorbis,
        SourceFormat::Opus,
        SourceFormat::M4a,
    ];

    fn ext(self) -> &'static str {
        match self {
            SourceFormat::Flac => "flac",
            SourceFormat::Mp3 => "mp3",
            SourceFormat::Wav => "wav",
            SourceFormat::Vorbis => "ogg",
            SourceFormat::Opus => "opus",
            SourceFormat::M4a => "m4a",
        }
    }

    fn name(self) -> &'static str {
        match self {
            SourceFormat::Flac => "flac",
            SourceFormat::Mp3 => "mp3",
            SourceFormat::Wav => "wav",
            SourceFormat::Vorbis => "ogg",
            SourceFormat::Opus => "opus",
            SourceFormat::M4a => "m4a",
        }
    }

    fn family(self) -> Family {
        match self {
            SourceFormat::Mp3 | SourceFormat::Wav => Family::Id3,
            SourceFormat::Flac | SourceFormat::Vorbis | SourceFormat::Opus => Family::Vorbis,
            SourceFormat::M4a => Family::Mp4,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Family {
    Id3,
    Vorbis,
    Mp4,
}

fn output_family(format: OutputFormat) -> Family {
    match format {
        OutputFormat::Mp3 | OutputFormat::Wav => Family::Id3,
        OutputFormat::Flac | OutputFormat::Vorbis | OutputFormat::Opus => Family::Vorbis,
    }
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn range(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn chance(&mut self, percent: usize) -> bool {
        self.range(100) < percent
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.range(items.len())]
    }
}

fn fixed_audio() -> AudioBuffer {
    let rate = 44_100usize;
    let samples: Vec<f32> = (0..4410)
        .map(|i| (2.0 * std::f32::consts::PI * 440.0 * i as f32 / rate as f32).sin() * 0.2)
        .collect();
    AudioBuffer::new(rate as u32, vec![samples.clone(), samples])
}

fn random_ascii(rng: &mut Rng, len: usize) -> String {
    let alphabet: &[u8] =
        b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789 _-.:/()[]{}!?@#%&*+";
    (0..len)
        .map(|_| alphabet[rng.range(alphabet.len())] as char)
        .collect()
}

fn random_text(rng: &mut Rng) -> String {
    match rng.range(100) {
        0..=24 => {
            let len = 1 + rng.range(40);
            random_ascii(rng, len)
        }
        25..=30 => String::new(),
        31..=40 => {
            let choices = [
                "\u{1}\u{2}\u{1f}",
                "tab\tkey",
                "line\nbreak",
                "cr\r\nlf",
                "bell\u{7}",
                "del\u{7f}",
                "a\u{0}b",
                "end\n",
                "\nstart",
            ];
            rng.pick(&choices).to_string()
        }
        41..=48 => {
            let choices = [
                "日本語",
                "Ελληνικά",
                "Кириллица",
                "العربية",
                "café",
                "naïve",
                "🎵🎶",
                "e\u{301}",
                "中文测试",
                "한국어",
            ];
            rng.pick(&choices).to_string()
        }
        49..=52 => {
            let len = if rng.chance(20) { 100_000 } else { 20_000 };
            random_ascii(rng, len)
        }
        53..=66 => {
            let choices = [
                "not-a-date",
                "2020-13-99",
                "abc",
                "-1",
                "999999999999",
                "NaN",
                "true",
                "TRUE",
                "false",
                "17",
                "(17)",
                "99",
                "(17)Rock",
                "RX",
                "CR",
                "1/12",
                "01",
                "0",
                "not-a-number",
                "null",
                "{}",
                "[]",
                "2020-04-27T12:34:56",
                "2020-04-27 12:34:56",
                "20200427",
                "2020",
            ];
            rng.pick(&choices).to_string()
        }
        67..=78 => {
            let choices = [
                "line one\nline two\nline three",
                "a\r\nb",
                "trailing\n",
                "\nleading",
                "quote \" apostrophe ' backslash \\",
                "nul\u{0}separated",
            ];
            rng.pick(&choices).to_string()
        }
        79..=88 => {
            let choices = ["x", " ", "\t", "0", "é", "🎵", "\u{1}", "-"];
            rng.pick(&choices).to_string()
        }
        _ => {
            let len = 1 + rng.range(80);
            random_ascii(rng, len)
        }
    }
}

fn random_value_for(key: ItemKey, rng: &mut Rng) -> String {
    match key {
        ItemKey::RecordingDate | ItemKey::OriginalReleaseDate => {
            let choices = [
                "2020-04-27",
                "20200427",
                "2020-04-27T12:34:56",
                "2020-04-27 12:34:56",
                "2020-04-27T12:34",
                "2020-04-27T12",
                "2020",
                "2020-01-01",
                "not-a-date",
                "2020-13-99",
                "",
                "2020.04.27",
            ];
            rng.pick(&choices).to_string()
        }
        ItemKey::TrackNumber | ItemKey::TrackTotal | ItemKey::DiscNumber | ItemKey::DiscTotal => {
            let choices = [
                "1",
                "01",
                "1/12",
                "12",
                "0",
                "abc",
                "-1",
                "999999999999",
                " 3 ",
                "",
            ];
            rng.pick(&choices).to_string()
        }
        ItemKey::Genre => {
            let choices = [
                "Rock",
                "17",
                "(17)",
                "99",
                "(17)Rock",
                "RX",
                "CR",
                "Jazz",
                "",
                "not-a-genre",
            ];
            rng.pick(&choices).to_string()
        }
        ItemKey::FlagCompilation => {
            let choices = ["true", "false", "1", "0", "TRUE", "FALSE", "yes", ""];
            rng.pick(&choices).to_string()
        }
        ItemKey::IntegerBpm => {
            let choices = ["120", "-3", "fast", "12.5", "0", "", "999999999999"];
            rng.pick(&choices).to_string()
        }
        _ => random_text(rng),
    }
}

const STANDARD_KEYS: &[ItemKey] = &[
    ItemKey::TrackTitle,
    ItemKey::TrackArtist,
    ItemKey::AlbumTitle,
    ItemKey::AlbumArtist,
    ItemKey::RecordingDate,
    ItemKey::OriginalReleaseDate,
    ItemKey::TrackNumber,
    ItemKey::TrackTotal,
    ItemKey::DiscNumber,
    ItemKey::DiscTotal,
    ItemKey::Genre,
    ItemKey::Comment,
    ItemKey::UnsyncLyrics,
    ItemKey::IntegerBpm,
    ItemKey::InitialKey,
    ItemKey::ComposerSortOrder,
    ItemKey::Writer,
    ItemKey::Work,
    ItemKey::TrackArtists,
    ItemKey::Script,
    ItemKey::EncoderSettings,
    ItemKey::EncoderSoftware,
    ItemKey::Label,
    ItemKey::CopyrightUrl,
    ItemKey::TrackArtistUrl,
    ItemKey::License,
    ItemKey::FlagCompilation,
    ItemKey::MusicBrainzRecordingId,
    ItemKey::Barcode,
    ItemKey::CatalogNumber,
    ItemKey::Isrc,
    ItemKey::Language,
    ItemKey::Mood,
    ItemKey::Description,
    ItemKey::OriginalFileName,
    ItemKey::Composer,
    ItemKey::Lyricist,
    ItemKey::Publisher,
];

struct PicardDef {
    portable: &'static str,
    id3: Option<&'static str>,
    id3_user_text: bool,
    mp4: Option<&'static str>,
}

const PICARD_DEFS: &[PicardDef] = &[
    PicardDef {
        portable: "LABEL",
        id3: Some("TPUB"),
        id3_user_text: false,
        mp4: Some("LABEL"),
    },
    PicardDef {
        portable: "WEBSITE",
        id3: Some("WOAR"),
        id3_user_text: false,
        mp4: None,
    },
    PicardDef {
        portable: "LICENSE",
        id3: Some("WCOP"),
        id3_user_text: false,
        mp4: None,
    },
    PicardDef {
        portable: "ARTISTS",
        id3: Some("Artists"),
        id3_user_text: true,
        mp4: Some("ARTISTS"),
    },
    PicardDef {
        portable: "SCRIPT",
        id3: Some("SCRIPT"),
        id3_user_text: true,
        mp4: Some("SCRIPT"),
    },
    PicardDef {
        portable: "RELEASESTATUS",
        id3: Some("MusicBrainz Album Status"),
        id3_user_text: true,
        mp4: Some("MusicBrainz Album Status"),
    },
    PicardDef {
        portable: "ORIGINALYEAR",
        id3: None,
        id3_user_text: false,
        mp4: None,
    },
    PicardDef {
        portable: "ENCODERSETTINGS",
        id3: Some("TSSE"),
        id3_user_text: false,
        mp4: None,
    },
    PicardDef {
        portable: "LYRICS",
        id3: Some("USLT"),
        id3_user_text: false,
        mp4: Some("©lyr"),
    },
    PicardDef {
        portable: "KEY",
        id3: Some("TKEY"),
        id3_user_text: false,
        mp4: Some("initialkey"),
    },
    PicardDef {
        portable: "BPM",
        id3: Some("TBPM"),
        id3_user_text: false,
        mp4: Some("tmpo"),
    },
    PicardDef {
        portable: "COMPOSERSORT",
        id3: Some("TSOC"),
        id3_user_text: false,
        mp4: Some("soco"),
    },
    PicardDef {
        portable: "WRITER",
        id3: Some("Writer"),
        id3_user_text: true,
        mp4: None,
    },
    PicardDef {
        portable: "WORK",
        id3: Some("WORK"),
        id3_user_text: true,
        mp4: Some("©wrk"),
    },
    PicardDef {
        portable: "ORIGINALFILENAME",
        id3: Some("TOFN"),
        id3_user_text: false,
        mp4: None,
    },
    PicardDef {
        portable: "MUSICBRAINZ_COMPOSERID",
        id3: Some("MusicBrainz Composer Id"),
        id3_user_text: true,
        mp4: Some("MusicBrainz Composer Id"),
    },
    PicardDef {
        portable: "MUSICBRAINZ_DISCID",
        id3: Some("MusicBrainz Disc Id"),
        id3_user_text: true,
        mp4: Some("MusicBrainz Disc Id"),
    },
    PicardDef {
        portable: "MUSICBRAINZ_ORIGINALARTISTID",
        id3: Some("MusicBrainz Original Artist Id"),
        id3_user_text: true,
        mp4: Some("MusicBrainz Original Artist Id"),
    },
    PicardDef {
        portable: "MUSICBRAINZ_ORIGINALALBUMID",
        id3: Some("MusicBrainz Original Album Id"),
        id3_user_text: true,
        mp4: Some("MusicBrainz Original Album Id"),
    },
    PicardDef {
        portable: "MUSICBRAINZ_TRMID",
        id3: Some("MusicBrainz TRM Id"),
        id3_user_text: true,
        mp4: Some("MusicBrainz TRM Id"),
    },
    PicardDef {
        portable: "MUSICIP_PUID",
        id3: Some("MusicIP PUID"),
        id3_user_text: true,
        mp4: Some("MusicIP PUID"),
    },
];

const CUSTOM_NAMES: &[&str] = &[
    "DESCRIPTION",
    "description",
    "synopsis",
    "SYNOPSIS",
    "notes",
    "pictureblock",
    "A_CUSTOM",
    "x-custom",
    "SPACE NAME",
    "123",
    "TXXX",
    "MusicMagic Fingerprint",
    "MusicIP Fingerprint",
    "café",
    "BAD=KEY",
    "tilde~key",
    "line\nbreak",
    "tab\tkey",
    "emoji🎵",
    "日本語",
    "",
];

fn valid_vorbis_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .bytes()
            .all(|byte| (0x20..=0x7D).contains(&byte) && byte != b'=')
}

fn standard_name(key: ItemKey) -> String {
    match key {
        ItemKey::TrackArtistUrl => "WEBSITE".to_string(),
        ItemKey::CopyrightUrl | ItemKey::License => "LICENSE".to_string(),
        ItemKey::TrackArtists => "ARTISTS".to_string(),
        ItemKey::Script => "SCRIPT".to_string(),
        ItemKey::EncoderSettings => "ENCODERSETTINGS".to_string(),
        ItemKey::UnsyncLyrics => "LYRICS".to_string(),
        ItemKey::InitialKey => "KEY".to_string(),
        ItemKey::IntegerBpm => "BPM".to_string(),
        ItemKey::ComposerSortOrder => "COMPOSERSORT".to_string(),
        ItemKey::Writer => "WRITER".to_string(),
        ItemKey::Work => "WORK".to_string(),
        ItemKey::OriginalFileName => "ORIGINALFILENAME".to_string(),
        _ => key
            .map_key(TagType::VorbisComments)
            .map(str::to_string)
            .unwrap_or_else(|| format!("{key:?}")),
    }
}

fn standard_vorbis_key(key: ItemKey) -> String {
    standard_name(key)
}

fn canonical_date(value: &str) -> Option<String> {
    fn number(text: &str) -> Option<u32> {
        if text.is_empty() || text.len() > 2 || !text.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        text.parse::<u32>().ok()
    }
    let text = value.trim();
    if text.is_empty() || !text.is_ascii() {
        return None;
    }
    let (date_part, time_part) = match text.split_once('T') {
        Some((date, time)) => (date, Some(time)),
        None => (text, None),
    };
    let separated_date = date_part.contains('-') || date_part.contains('.');
    let (year, month, day) = if separated_date {
        let pieces: Vec<&str> = date_part.split(['-', '.']).collect();
        if pieces.is_empty() || pieces.len() > 3 || pieces[0].len() != 4 {
            return None;
        }
        if !pieces[0].bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        let year = pieces[0].parse::<u32>().ok()?;
        let month = match pieces.get(1) {
            Some(part) => Some(number(part)?),
            None => None,
        };
        let day = match pieces.get(2) {
            Some(part) => Some(number(part)?),
            None => None,
        };
        (year, month, day)
    } else {
        if !date_part.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        match date_part.len() {
            4 => (date_part.parse::<u32>().ok()?, None, None),
            6 => (
                date_part[..4].parse::<u32>().ok()?,
                Some(date_part[4..6].parse::<u32>().ok()?),
                None,
            ),
            8 => (
                date_part[..4].parse::<u32>().ok()?,
                Some(date_part[4..6].parse::<u32>().ok()?),
                Some(date_part[6..8].parse::<u32>().ok()?),
            ),
            _ => return None,
        }
    };
    let (hour, minute, second) = match time_part {
        None => (None, None, None),
        Some(time) => {
            day?;
            if separated_date {
                let pieces: Vec<&str> = time.split(':').collect();
                if pieces.is_empty() || pieces.len() > 3 {
                    return None;
                }
                let hour = number(pieces[0])?;
                let minute = match pieces.get(1) {
                    Some(part) => Some(number(part)?),
                    None => None,
                };
                let second = match pieces.get(2) {
                    Some(part) => Some(number(part)?),
                    None => None,
                };
                (Some(hour), minute, second)
            } else {
                if !time.bytes().all(|byte| byte.is_ascii_digit()) {
                    return None;
                }
                match time.len() {
                    2 => (Some(time.parse::<u32>().ok()?), None, None),
                    4 => (
                        Some(time[..2].parse::<u32>().ok()?),
                        Some(time[2..4].parse::<u32>().ok()?),
                        None,
                    ),
                    6 => (
                        Some(time[..2].parse::<u32>().ok()?),
                        Some(time[2..4].parse::<u32>().ok()?),
                        Some(time[4..6].parse::<u32>().ok()?),
                    ),
                    _ => return None,
                }
            }
        }
    };
    if year > 9999 {
        return None;
    }
    if let Some(month) = month {
        if !(1..=12).contains(&month) {
            return None;
        }
    }
    if let Some(day) = day {
        if !(1..=31).contains(&day) {
            return None;
        }
    }
    if let Some(hour) = hour {
        if hour > 23 {
            return None;
        }
    }
    if let Some(minute) = minute {
        if minute > 59 {
            return None;
        }
    }
    if let Some(second) = second {
        if second > 59 {
            return None;
        }
    }
    let mut canonical = format!("{year:04}");
    if let Some(month) = month {
        canonical.push_str(&format!("-{month:02}"));
        if let Some(day) = day {
            canonical.push_str(&format!("-{day:02}"));
            if let Some(hour) = hour {
                canonical.push_str(&format!("T{hour:02}"));
                if let Some(minute) = minute {
                    canonical.push_str(&format!(":{minute:02}"));
                    if let Some(second) = second {
                        canonical.push_str(&format!(":{second:02}"));
                    }
                }
            }
        }
    }
    Some(canonical)
}

fn canonical_genre(value: &str) -> String {
    let trimmed = value.trim();
    let numeric = trimmed
        .strip_prefix('(')
        .and_then(|rest| rest.strip_suffix(')'))
        .map(str::trim)
        .unwrap_or(trimmed);
    if let Ok(id) = numeric.parse::<usize>() {
        if let Some(name) = lofty::id3::v1::GENRES.get(id) {
            return (*name).to_string();
        }
    }
    match trimmed {
        "RX" => "Remix".to_string(),
        "CR" => "Cover".to_string(),
        _ => value.to_string(),
    }
}

fn canonical_field_value(name: &str, value: &str, family: Family) -> String {
    match name {
        "DATE" | "ORIGINALDATE" | "RELEASEDATE" | "ORIGINALYEAR" | "YEAR" => {
            if let Some(date) = canonical_date(value) {
                return date;
            }
        }
        "TRACKNUMBER" | "TRACKTOTAL" | "DISCNUMBER" | "DISCTOTAL" => {
            if let Ok(number) = value.trim().parse::<u32>() {
                return number.to_string();
            }
        }
        "GENRE" if family == Family::Id3 => return canonical_genre(value),
        "COMPILATION" => match value {
            "true" => return "1".to_string(),
            "false" => return "0".to_string(),
            _ => {}
        },
        _ => {}
    }
    value.to_string()
}

fn movement_tokens(numbers: &[String], totals: &[String]) -> Vec<String> {
    let mut tokens = Vec::new();
    for (index, number) in numbers.iter().enumerate() {
        if number.contains('/') {
            tokens.push(number.clone());
        } else if let Some(total) = totals.get(index) {
            tokens.push(format!("{number}/{total}"));
        } else {
            tokens.push(number.clone());
        }
    }
    for total in totals.iter().skip(numbers.len()) {
        tokens.push(format!("?/{total}"));
    }
    tokens
}

fn portable_values(tags: &TagSet) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    for item in tags.standard() {
        let value = item
            .value()
            .text()
            .or_else(|| item.value().locator())
            .unwrap_or_default()
            .to_string();
        pairs.push((standard_name(item.key()), value));
    }
    for field in tags.custom() {
        for value in field.values() {
            pairs.push((field.name().to_string(), value.clone()));
        }
    }
    pairs
}

fn canonical_values(
    tags: &TagSet,
    case_insensitive: bool,
    family: Family,
) -> BTreeMap<String, (String, Vec<String>)> {
    let mut numbers = Vec::new();
    let mut totals = Vec::new();
    let mut fields: BTreeMap<String, (String, Vec<String>)> = BTreeMap::new();
    for (name, value) in portable_values(tags) {
        let key = if case_insensitive {
            name.to_ascii_uppercase()
        } else {
            name.clone()
        };
        for part in value.split('\0') {
            let part = canonical_field_value(&key, part, family);
            match key.as_str() {
                "MOVEMENT" => numbers.push(part),
                "MOVEMENTTOTAL" => totals.push(part),
                _ => {
                    let entry = fields
                        .entry(key.clone())
                        .or_insert_with(|| (name.clone(), Vec::new()));
                    entry.1.push(part);
                }
            }
        }
    }
    for token in movement_tokens(&numbers, &totals) {
        let entry = fields
            .entry("MOVEMENT".to_string())
            .or_insert_with(|| ("MOVEMENT".to_string(), Vec::new()));
        entry.1.push(token);
    }
    for (_, values) in fields.values_mut() {
        values.sort();
    }
    fields
}

fn multiset_holds(written: &[String], expected: &[String]) -> bool {
    let mut available = written.to_vec();
    for value in expected {
        let Some(position) = available.iter().position(|candidate| candidate == value) else {
            return false;
        };
        available.remove(position);
    }
    true
}

fn consume_values(written: &mut Vec<String>, values: &[String]) {
    for value in values {
        if let Some(position) = written.iter().position(|candidate| candidate == value) {
            written.remove(position);
        }
    }
}

fn consume_across(
    remaining: &mut BTreeMap<String, Vec<String>>,
    name: &str,
    alias: &str,
    values: &[String],
) {
    for value in values {
        for key in [name, alias] {
            if let Some(written) = remaining.get_mut(key) {
                if let Some(position) = written.iter().position(|candidate| candidate == value) {
                    written.remove(position);
                    break;
                }
            }
        }
    }
}

fn standard_item(key: ItemKey, value: &str) -> TagItem {
    TagItem::new(key, ItemValue::Text(value.to_string()))
}

fn random_picture(rng: &mut Rng) -> Picture {
    let data = if rng.chance(15) {
        Vec::new()
    } else {
        let len = 1 + rng.range(48);
        (0..len).map(|_| (rng.next() & 0xff) as u8).collect()
    };
    let mut builder = Picture::unchecked(data).pic_type(*rng.pick(&[
        PictureType::Other,
        PictureType::CoverFront,
        PictureType::CoverBack,
        PictureType::Icon,
    ]));
    match rng.range(5) {
        0 => builder = builder.mime_type(MimeType::Jpeg),
        1 => builder = builder.mime_type(MimeType::Png),
        2 => builder = builder.mime_type(MimeType::Unknown("image/x-broken".to_string())),
        3 => builder = builder.mime_type(MimeType::Unknown(String::new())),
        _ => {}
    }
    if rng.chance(50) {
        builder = builder.description(random_text(rng));
    }
    builder.build()
}

#[derive(Clone)]
enum FieldKind {
    Standard(ItemKey),
    Picard(usize),
    Custom(String),
}

#[derive(Clone)]
struct ChosenField {
    kind: FieldKind,
    value: String,
}

fn choose_fields(rng: &mut Rng, source: SourceFormat, count: usize) -> Vec<ChosenField> {
    let mut used: BTreeSet<String> = BTreeSet::new();
    let mut fields = Vec::new();
    let mut guard = 0;
    while fields.len() < count && guard < 500 {
        guard += 1;
        let category = rng.range(100);
        let candidate = if category < 45 {
            let key = *rng.pick(STANDARD_KEYS);
            ChosenField {
                kind: FieldKind::Standard(key),
                value: random_value_for(key, rng),
            }
        } else if category < 75 {
            let index = rng.range(PICARD_DEFS.len());
            ChosenField {
                kind: FieldKind::Picard(index),
                value: random_text(rng),
            }
        } else {
            let name = rng.pick(CUSTOM_NAMES).to_string();
            if matches!(
                source,
                SourceFormat::Flac | SourceFormat::Vorbis | SourceFormat::Opus
            ) && !valid_vorbis_key(&name)
            {
                continue;
            }
            ChosenField {
                kind: FieldKind::Custom(name),
                value: random_text(rng),
            }
        };
        let identity = match &candidate.kind {
            FieldKind::Standard(key) => format!("std:{key:?}"),
            FieldKind::Picard(index) => format!("pic:{}", PICARD_DEFS[*index].portable),
            FieldKind::Custom(name) => format!("cus:{name}"),
        };
        if used.insert(identity) {
            fields.push(candidate);
        }
    }
    fields
}

fn source_path(dir: &Path, index: usize, source: SourceFormat) -> PathBuf {
    dir.join(format!("src-{index}.{}", source.ext()))
}

fn base_path(dir: &Path, source: SourceFormat) -> PathBuf {
    dir.join(format!("base.{}", source.ext()))
}

fn build_m4a_base(dir: &Path, wav: &Path) -> Result<(), String> {
    let ffmpeg = crate::setup::ffmpeg();
    let output = Command::new(ffmpeg)
        .arg("-y")
        .arg("-i")
        .arg(wav)
        .arg("-c:a")
        .arg("aac")
        .arg("-b:a")
        .arg("64k")
        .arg(base_path(dir, SourceFormat::M4a))
        .output()
        .map_err(|error| format!("run ffmpeg {}: {error}", ffmpeg.display()))?;
    if !output.status.success() {
        return Err(format!(
            "ffmpeg failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(())
}

struct SourceBuild {
    tags: TagSet,
    allowed_notes: BTreeSet<String>,
}

fn text_frame(id: &str, value: String) -> Frame<'static> {
    Frame::Text(TextInformationFrame::new(
        FrameId::Valid(id.to_string().into()),
        TextEncoding::UTF8,
        value,
    ))
}

fn write_source(
    source: SourceFormat,
    path: &Path,
    fields: &[ChosenField],
    pictures: &[Picture],
    rng: &mut Rng,
) -> Result<(Vec<u8>, bool), String> {
    // Returns the saved bytes and whether a broken-language COMM was planted.
    match source {
        SourceFormat::Flac | SourceFormat::Vorbis | SourceFormat::Opus => {
            let mut comments = VorbisComments::new();
            for field in fields {
                let key = match &field.kind {
                    FieldKind::Standard(key) => standard_vorbis_key(*key),
                    FieldKind::Picard(index) => PICARD_DEFS[*index].portable.to_string(),
                    FieldKind::Custom(name) => name.clone(),
                };
                comments.push(key, field.value.clone());
            }
            for picture in pictures {
                if comments.insert_picture(picture.clone(), None).is_err() {
                    // A picture the source writer refuses is not part of the source.
                }
            }
            comments
                .save_to_path(path, WriteOptions::default())
                .map_err(|error| format!("save source tags: {error}"))?;
            Ok((fs::read(path).map_err(|e| e.to_string())?, false))
        }
        SourceFormat::Mp3 | SourceFormat::Wav => {
            let mut tag = Tag::new(TagType::Id3v2);
            let mut extra_frames: Vec<Frame<'static>> = Vec::new();
            for field in fields {
                match &field.kind {
                    FieldKind::Standard(key) => {
                        tag.push(standard_item(*key, &field.value));
                    }
                    FieldKind::Picard(index) => {
                        let def = &PICARD_DEFS[*index];
                        if def.id3_user_text {
                            let native = def.id3.unwrap_or(def.portable);
                            let mut user_text = lofty::id3::v2::Id3v2Tag::new();
                            user_text.insert_user_text(native.to_string(), field.value.clone());
                            for frame in user_text.iter() {
                                extra_frames.push(frame.clone());
                            }
                        } else if let Some(native) = def.id3 {
                            match native {
                                "USLT" => extra_frames.push(Frame::UnsynchronizedText(
                                    UnsynchronizedTextFrame::new(
                                        TextEncoding::UTF8,
                                        UNKNOWN_LANGUAGE,
                                        "",
                                        field.value.clone(),
                                    ),
                                )),
                                id if id.starts_with('W') => {
                                    extra_frames.push(Frame::Url(UrlLinkFrame::new(
                                        FrameId::Valid(id.to_string().into()),
                                        field.value.clone(),
                                    )))
                                }
                                id => extra_frames.push(text_frame(id, field.value.clone())),
                            }
                        } else {
                            let mut user_text = lofty::id3::v2::Id3v2Tag::new();
                            user_text
                                .insert_user_text(def.portable.to_string(), field.value.clone());
                            for frame in user_text.iter() {
                                extra_frames.push(frame.clone());
                            }
                        }
                    }
                    FieldKind::Custom(name) => {
                        let mut user_text = lofty::id3::v2::Id3v2Tag::new();
                        user_text.insert_user_text(name.clone(), field.value.clone());
                        for frame in user_text.iter() {
                            extra_frames.push(frame.clone());
                        }
                    }
                }
            }
            for picture in pictures {
                tag.push_picture(picture.clone());
            }
            let mut id3 = Id3v2Tag::from(tag);
            for frame in extra_frames {
                id3.insert(frame);
            }
            // Carried frames: a described COMM, and sometimes a malformed MVIN.
            let mut broken_language: Option<String> = None;
            if rng.chance(30) {
                let desc = format!("carried-{}", rng.range(1000));
                let content = random_text(rng);
                id3.insert(Frame::Comment(CommentFrame::new(
                    TextEncoding::UTF8,
                    UNKNOWN_LANGUAGE,
                    desc.clone(),
                    content,
                )));
                if rng.chance(15) {
                    broken_language = Some(desc);
                }
            }
            if rng.chance(15) {
                id3.insert(text_frame("MVIN", "abc".to_string()));
            }
            id3.save_to_path(path, WriteOptions::default())
                .map_err(|error| format!("save source id3: {error}"))?;
            let mut bytes = fs::read(path).map_err(|e| e.to_string())?;
            if let Some(ref desc) = broken_language {
                // Locate the described COMM frame: description bytes follow the 10-byte header,
                // 1 encoding byte, and 3 language bytes.
                if let Some(pos) = bytes
                    .windows(desc.len())
                    .position(|window| window == desc.as_bytes())
                {
                    if pos >= 14 {
                        let lang_at = pos - 4;
                        bytes[lang_at..lang_at + 3].copy_from_slice(&[0, 0, 0]);
                        fs::write(path, &bytes).map_err(|e| e.to_string())?;
                    }
                }
            }
            Ok((bytes, broken_language.is_some()))
        }
        SourceFormat::M4a => {
            let mut file = fs::File::open(path).map_err(|e| e.to_string())?;
            let mp4 = Mp4File::read_from(&mut file, ParseOptions::new())
                .map_err(|error| format!("read m4a base: {error}"))?;
            drop(file);
            let mut ilst = mp4.ilst().cloned().unwrap_or_else(Ilst::new);
            let _ = ilst.remove(&AtomIdent::Fourcc(*b"\xa9too"));
            ilst.remove_pictures();
            let mut standard_tag = Tag::new(TagType::Mp4Ilst);
            let mut custom_atoms: Vec<Atom<'static>> = Vec::new();
            for field in fields {
                match &field.kind {
                    FieldKind::Standard(key) => {
                        standard_tag.push(standard_item(*key, &field.value));
                    }
                    FieldKind::Picard(index) => {
                        let def = &PICARD_DEFS[*index];
                        let name = def.mp4.unwrap_or(def.portable).to_string();
                        let data = if rng.chance(25) {
                            AtomData::UTF16(field.value.clone())
                        } else {
                            AtomData::UTF8(field.value.clone())
                        };
                        custom_atoms.push(Atom::new(
                            AtomIdent::Freeform {
                                mean: "com.apple.iTunes".into(),
                                name: name.into(),
                            },
                            data,
                        ));
                    }
                    FieldKind::Custom(name) => {
                        let data = match rng.range(10) {
                            0 => AtomData::SignedInteger(42),
                            1 => AtomData::Unknown {
                                code: DataType::Reserved,
                                data: vec![1, 2, 3],
                            },
                            2 => AtomData::UTF16(field.value.clone()),
                            _ => AtomData::UTF8(field.value.clone()),
                        };
                        custom_atoms.push(Atom::new(
                            AtomIdent::Freeform {
                                mean: "com.apple.iTunes".into(),
                                name: name.clone().into(),
                            },
                            data,
                        ));
                    }
                }
            }
            for atom in Ilst::from(standard_tag) {
                ilst.insert(atom);
            }
            for atom in custom_atoms {
                ilst.insert(atom);
            }
            for picture in pictures {
                ilst.insert_picture(picture.clone());
            }
            ilst.save_to_path(path, WriteOptions::default())
                .map_err(|error| format!("save source m4a tags: {error}"))?;
            Ok((fs::read(path).map_err(|e| e.to_string())?, false))
        }
    }
}

struct Violations {
    copy_failures: Vec<String>,
    open_failures: Vec<String>,
    audio_failures: Vec<String>,
    missing_notes: Vec<String>,
    false_notes: Vec<String>,
    unknown_notes: Vec<String>,
    picture_losses: Vec<String>,
}

impl Violations {
    fn new() -> Self {
        Self {
            copy_failures: Vec::new(),
            open_failures: Vec::new(),
            audio_failures: Vec::new(),
            missing_notes: Vec::new(),
            false_notes: Vec::new(),
            unknown_notes: Vec::new(),
            picture_losses: Vec::new(),
        }
    }

    fn note(bucket: &mut Vec<String>, text: String) {
        bucket.push(text);
    }

    fn total(&self) -> usize {
        self.copy_failures.len()
            + self.open_failures.len()
            + self.audio_failures.len()
            + self.missing_notes.len()
            + self.false_notes.len()
            + self.unknown_notes.len()
            + self.picture_losses.len()
    }
}

fn escape_summary(text: &str) -> String {
    let mut out = String::new();
    for (index, ch) in text.chars().enumerate() {
        if index >= 60 {
            out.push_str(&format!("...({} chars)", text.chars().count()));
            break;
        }
        match ch {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || c == '\u{7f}' => {
                out.push_str(&format!("\\u{{{:x}}}", c as u32))
            }
            c => out.push(c),
        }
    }
    out
}

fn summarize_tags(tags: &TagSet) -> String {
    let mut parts = Vec::new();
    for item in tags.standard() {
        let value = item
            .value()
            .text()
            .or_else(|| item.value().locator())
            .unwrap_or_default();
        parts.push(format!(
            "std:{:?}={:?} desc={:?}",
            item.key(),
            escape_summary(value),
            item.description()
        ));
    }
    for field in tags.custom() {
        let values: Vec<String> = field
            .values()
            .iter()
            .map(|value| escape_summary(value))
            .collect();
        parts.push(format!("cus:{:?}={:?}", field.name(), values));
    }
    let pictures: Vec<String> = tags
        .pictures()
        .iter()
        .map(|picture| {
            format!(
                "len={} mime={:?} type={:?} desc={:?}",
                picture.data().len(),
                picture.mime_type(),
                picture.pic_type(),
                picture.description().map(escape_summary)
            )
        })
        .collect();
    format!("fields={:?} pictures={:?}", parts, pictures)
}

#[allow(clippy::too_many_arguments)]
fn check_oracle(
    source: &SourceBuild,
    written: &TagSet,
    report: &[String],
    source_name: &str,
    output_name: &str,
    format: OutputFormat,
    source_family: Family,
    violations: &mut Violations,
) {
    let case_insensitive = output_family(format) == Family::Vorbis;
    let expected = canonical_values(&source.tags, case_insensitive, source_family);
    let produced = canonical_values(written, case_insensitive, output_family(format));
    let mut remaining: BTreeMap<String, Vec<String>> = produced
        .iter()
        .map(|(name, (_, values))| (name.clone(), values.clone()))
        .collect();
    let mut survived: BTreeMap<String, bool> = BTreeMap::new();
    let mut pending: Vec<(&String, &String, &Vec<String>)> = Vec::new();
    for (name, (display, values)) in &expected {
        let holds = remaining
            .get(name)
            .is_some_and(|written| multiset_holds(written, values));
        if holds {
            consume_values(remaining.get_mut(name).expect("checked above"), values);
            survived.insert(name.clone(), true);
        } else {
            pending.push((name, display, values));
        }
    }
    for (name, _display, values) in pending {
        let holds = match name.as_str() {
            "ENCODER" | "ENCODERSETTINGS" => {
                let alias = if name == "ENCODER" {
                    "ENCODERSETTINGS"
                } else {
                    "ENCODER"
                };
                let mut combined = remaining.get(name).cloned().unwrap_or_default();
                combined.extend(remaining.get(alias).cloned().unwrap_or_default());
                if multiset_holds(&combined, values) {
                    consume_across(&mut remaining, name, alias, values);
                    true
                } else {
                    false
                }
            }
            _ => false,
        };
        survived.insert(name.clone(), holds);
    }
    for (name, (display, _)) in &expected {
        let did_survive = *survived.get(name).unwrap_or(&false);
        let named = report.iter().any(|note| note == display);
        if did_survive && named {
            let text = format!(
                "FALSE_NOTE {source_name}->{output_name} field={display:?} report={report:?}"
            );
            Violations::note(&mut violations.false_notes, text);
        }
        if !did_survive && !named {
            let text = format!(
                "MISSING_NOTE {source_name}->{output_name} field={display:?} report={report:?}"
            );
            Violations::note(&mut violations.missing_notes, text);
        }
    }
    for note in report {
        let known = expected.values().any(|(display, _)| display == note)
            || source.allowed_notes.contains(note)
            || source.tags.unsupported_for(format).contains(note);
        if !known {
            let text = format!(
                "UNKNOWN_NOTE {source_name}->{output_name} note={note:?} report={report:?} source={}",
                summarize_tags(&source.tags)
            );
            Violations::note(&mut violations.unknown_notes, text);
        }
    }
    // Pictures: every source picture's data must appear in the output.
    let mut output_pictures: Vec<Vec<u8>> = written
        .pictures()
        .iter()
        .map(|picture| picture.data().to_vec())
        .collect();
    for picture in source.tags.pictures() {
        let data = picture.data().to_vec();
        if let Some(position) = output_pictures
            .iter()
            .position(|candidate| candidate == &data)
        {
            output_pictures.remove(position);
        } else {
            let source_pictures: Vec<String> = source
                .tags
                .pictures()
                .iter()
                .map(|picture| {
                    format!(
                        "len={} mime={:?} type={:?} desc={:?}",
                        picture.data().len(),
                        picture.mime_type(),
                        picture.pic_type(),
                        picture.description()
                    )
                })
                .collect();
            let written_pictures: Vec<String> = written
                .pictures()
                .iter()
                .map(|picture| {
                    format!(
                        "len={} mime={:?} type={:?} desc={:?}",
                        picture.data().len(),
                        picture.mime_type(),
                        picture.pic_type(),
                        picture.description()
                    )
                })
                .collect();
            let text = format!(
                "PICTURE_LOST {source_name}->{output_name} len={} source_pictures={} output_pictures={} report={report:?} source={source_pictures:?} written={written_pictures:?}",
                data.len(),
                source.tags.pictures().len(),
                written.pictures().len()
            );
            Violations::note(&mut violations.picture_losses, text);
        }
    }
}

#[test]
fn random_tag_copy_never_breaks_a_rule() {
    let temp = crate::setup::TempDir::new("melomae-random-tag");
    let base = temp.path().to_path_buf();
    let iterations: usize = std::env::var("MELOMAE_RANDOM_SOURCES")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(12);
    let dir = base.join("random");
    let _ = fs::create_dir_all(&dir);
    let audio = fixed_audio();

    // Bare reference outputs and their decoded audio.
    let output_formats = [
        (OutputFormat::Mp3, "mp3"),
        (OutputFormat::Wav, "wav"),
        (OutputFormat::Flac, "flac"),
        (OutputFormat::Vorbis, "ogg"),
        (OutputFormat::Opus, "opus"),
    ];
    let mut references: HashMap<OutputFormat, AudioBuffer> = HashMap::new();
    for (format, ext) in output_formats {
        let path = dir.join(format!("ref.{ext}"));
        let _ = fs::remove_file(&path);
        let (result, _) = encode(&audio, &path, format, None, None).expect("bare reference");
        assert!(matches!(result, EncodeResult::Complete(_)));
        let decoded = decode_file(&path).expect("decode reference");
        references.insert(format, decoded);
    }

    // Base source files without tags.
    for source in SourceFormat::ALL {
        let path = base_path(&dir, source);
        let _ = fs::remove_file(&path);
        if source == SourceFormat::M4a {
            let wav = dir.join("m4a-source.wav");
            let _ = fs::remove_file(&wav);
            let (result, _) =
                encode(&audio, &wav, OutputFormat::Wav, None, None).expect("base wav");
            assert!(matches!(result, EncodeResult::Complete(_)));
            build_m4a_base(&dir, &wav).expect("m4a base");
        } else {
            let format = match source {
                SourceFormat::Flac => OutputFormat::Flac,
                SourceFormat::Mp3 => OutputFormat::Mp3,
                SourceFormat::Wav => OutputFormat::Wav,
                SourceFormat::Vorbis => OutputFormat::Vorbis,
                SourceFormat::Opus => OutputFormat::Opus,
                SourceFormat::M4a => unreachable!(),
            };
            let (result, _) = encode(&audio, &path, format, None, None).expect("base source");
            assert!(matches!(result, EncodeResult::Complete(_)));
        }
    }

    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let mut violations = Violations::new();
    let mut sources_done = 0usize;
    let mut copies_done = 0usize;
    let mut attempts = 0usize;
    let mut source_retries = 0usize;
    let mut per_source_counts: BTreeMap<&'static str, usize> = BTreeMap::new();
    let mut per_output_counts: BTreeMap<&'static str, usize> = BTreeMap::new();
    let mut broken_language_sources = 0usize;
    let max_attempts = iterations * 10;

    while sources_done < iterations && attempts < max_attempts {
        attempts += 1;
        let source_format = SourceFormat::ALL[sources_done % SourceFormat::ALL.len()];
        let index = sources_done;
        let path = source_path(&dir, index, source_format);
        let _ = fs::remove_file(&path);
        fs::copy(base_path(&dir, source_format), &path).expect("copy base source");
        let count = 5 + rng.range(16);
        let fields = choose_fields(&mut rng, source_format, count);
        let picture_count = if rng.chance(30) { 1 + rng.range(2) } else { 0 };
        let pictures: Vec<Picture> = (0..picture_count)
            .map(|_| random_picture(&mut rng))
            .collect();
        let mut allowed_notes: BTreeSet<String> = BTreeSet::new();
        let write_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            write_source(source_format, &path, &fields, &pictures, &mut rng)
        }))
        .unwrap_or_else(|_| Err("panic during source write".to_string()));
        let (bytes, broken_language) = match write_result {
            Ok(value) => value,
            Err(error) => {
                source_retries += 1;
                if source_retries <= 5 {
                    println!(
                        "SOURCE_WRITE_SKIP attempt={attempts} source={} error={error}",
                        source_format.name()
                    );
                }
                let _ = fs::remove_file(&path);
                continue;
            }
        };
        if broken_language {
            broken_language_sources += 1;
            println!("BROKEN_LANGUAGE source={}#{}", source_format.name(), index);
        }
        let tags = match read_tags(&path) {
            Ok(tags) => tags,
            Err(error) => {
                source_retries += 1;
                if source_retries <= 5 {
                    println!(
                        "SOURCE_READ_SKIP attempt={attempts} source={} error={error}",
                        source_format.name()
                    );
                }
                let _ = fs::remove_file(&path);
                continue;
            }
        };
        let field_names: BTreeSet<String> =
            portable_values(&tags).into_iter().map(|(n, _)| n).collect();
        if field_names.len() < 5 {
            source_retries += 1;
            let _ = fs::remove_file(&path);
            continue;
        }
        // Recover the carried names we planted in the source tags by looking at what the
        // source format would carry. These are the names the report may legitimately use.
        if matches!(source_format, SourceFormat::Mp3 | SourceFormat::Wav) {
            if broken_language {
                // Find the planted description by reading the raw ID3 tag bytes.
                if let Some(desc) = find_carried_comm_description(&bytes) {
                    allowed_notes.insert(format!("COMM:{desc}"));
                }
            } else {
                for name in find_carried_comm_descriptions(&bytes) {
                    allowed_notes.insert(format!("COMM:{name}"));
                }
            }
            if bytes.windows(4).any(|window| window == b"MVIN") {
                // Only a malformed MVIN is carried; the read-back standard field check below
                // decides whether it was malformed.
                allowed_notes.insert("MVIN".to_string());
            }
        }
        let source_build = SourceBuild {
            tags,
            allowed_notes,
        };
        let source_name = format!("{}#{}", source_format.name(), index);
        per_source_counts
            .entry(source_format.name())
            .and_modify(|value| *value += 1)
            .or_insert(1);

        for (format, ext) in output_formats {
            let target = dir.join(format!("out-{index}.{ext}"));
            let _ = fs::remove_file(&target);
            let output_name = format!("{}#{}->{}", source_format.name(), index, ext);
            per_output_counts
                .entry(ext)
                .and_modify(|value| *value += 1)
                .or_insert(1);
            copies_done += 1;
            let outcome = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                encode(&audio, &target, format, Some(&source_build.tags), None)
            })) {
                Ok(Ok(value)) => Ok(value),
                Ok(Err(error)) => Err(error.to_string()),
                Err(_) => Err("panic during encode".to_string()),
            };
            let (result, report) = match outcome {
                Ok(value) => value,
                Err(error) => {
                    let text = format!(
                        "COPY_FAILED {output_name} {} error={error}",
                        summarize_tags(&source_build.tags)
                    );
                    Violations::note(&mut violations.copy_failures, text);
                    continue;
                }
            };
            if !matches!(result, EncodeResult::Complete(_)) {
                let text = format!("COPY_NOT_COMPLETE {output_name} result={result:?}");
                Violations::note(&mut violations.copy_failures, text);
                continue;
            }
            let written = match read_tags(&target) {
                Ok(tags) => tags,
                Err(error) => {
                    let text = format!("OUTPUT_UNREADABLE {output_name} error={error}");
                    Violations::note(&mut violations.open_failures, text);
                    let _ = fs::remove_file(&target);
                    continue;
                }
            };
            let decoded = match decode_file(&target) {
                Ok(decoded) => decoded,
                Err(error) => {
                    let text = format!("OUTPUT_UNDECODABLE {output_name} error={error}");
                    Violations::note(&mut violations.open_failures, text);
                    let _ = fs::remove_file(&target);
                    continue;
                }
            };
            let reference = references.get(&format).expect("reference exists");
            if decoded.sample_rate() != reference.sample_rate()
                || decoded.channel_count() != reference.channel_count()
                || decoded.channels() != reference.channels()
            {
                let text = format!(
                    "AUDIO_CHANGED {output_name} decoded frames={} ref_frames={}",
                    decoded.frames(),
                    reference.frames()
                );
                Violations::note(&mut violations.audio_failures, text);
            }
            check_oracle(
                &source_build,
                &written,
                &report,
                &source_name,
                &output_name,
                format,
                source_format.family(),
                &mut violations,
            );
            let _ = fs::remove_file(&target);
        }
        if std::env::var("RANDOM_KEEP").is_err() {
            let _ = fs::remove_file(&path);
        }
        sources_done += 1;
    }

    println!(
        "RANDOM_SUMMARY sources={sources_done} attempts={attempts} source_retries={source_retries} copies={copies_done} broken_language_sources={broken_language_sources}"
    );
    println!("PER_SOURCE {:?}", per_source_counts);
    println!("PER_OUTPUT {:?}", per_output_counts);
    println!(
        "VIOLATION_COUNTS copy_failed={} open_failed={} audio_changed={} missing_note={} false_note={} unknown_note={} picture_lost={}",
        violations.copy_failures.len(),
        violations.open_failures.len(),
        violations.audio_failures.len(),
        violations.missing_notes.len(),
        violations.false_notes.len(),
        violations.unknown_notes.len(),
        violations.picture_losses.len()
    );
    for (label, bucket) in [
        ("COPY_FAILED", &violations.copy_failures),
        ("OPEN_FAILED", &violations.open_failures),
        ("AUDIO_CHANGED", &violations.audio_failures),
        ("MISSING_NOTE", &violations.missing_notes),
        ("FALSE_NOTE", &violations.false_notes),
        ("UNKNOWN_NOTE", &violations.unknown_notes),
        ("PICTURE_LOST", &violations.picture_losses),
    ] {
        for line in bucket.iter().take(15) {
            println!("{label} {line}");
        }
    }
    if violations.total() > 0 {
        let mut details = Vec::new();
        for (label, bucket) in [
            ("COPY_FAILED", &violations.copy_failures),
            ("OPEN_FAILED", &violations.open_failures),
            ("AUDIO_CHANGED", &violations.audio_failures),
            ("MISSING_NOTE", &violations.missing_notes),
            ("FALSE_NOTE", &violations.false_notes),
            ("UNKNOWN_NOTE", &violations.unknown_notes),
            ("PICTURE_LOST", &violations.picture_losses),
        ] {
            for line in bucket.iter().take(15) {
                details.push(format!("{label} {line}"));
            }
        }
        panic!(
            "the random tag copy broke {} rules\n{}",
            violations.total(),
            details.join("\n")
        );
    }
}

fn find_carried_comm_descriptions(bytes: &[u8]) -> Vec<String> {
    let mut names = Vec::new();
    if bytes.len() < 10 || &bytes[0..3] != b"ID3" {
        return names;
    }
    let syncsafe = |window: &[u8]| -> usize {
        window.iter().fold(0usize, |total, byte| {
            (total << 7) | (usize::from(*byte) & 0x7f)
        })
    };
    let major = bytes[3];
    let end = 10 + syncsafe(&bytes[6..10]);
    let mut offset = 10;
    while offset + 10 <= end && end <= bytes.len() {
        let id = &bytes[offset..offset + 4];
        if id == [0, 0, 0, 0] {
            break;
        }
        let size = if major >= 4 {
            syncsafe(&bytes[offset + 4..offset + 8])
        } else {
            (usize::from(bytes[offset + 4]) << 24)
                | (usize::from(bytes[offset + 5]) << 16)
                | (usize::from(bytes[offset + 6]) << 8)
                | usize::from(bytes[offset + 7])
        };
        let start = offset + 10;
        let stop = start + size;
        if stop > end || stop > bytes.len() {
            break;
        }
        if id == b"COMM" && size > 4 {
            let encoding = bytes[start];
            let lang = &bytes[start + 1..start + 4];
            if lang.iter().all(u8::is_ascii_alphabetic) {
                let text = &bytes[start + 4..stop];
                let desc = decode_id3_description(encoding, text);
                if !desc.is_empty() {
                    names.push(desc);
                }
            }
        }
        offset = stop;
    }
    names
}

fn find_carried_comm_description(bytes: &[u8]) -> Option<String> {
    find_carried_comm_descriptions(bytes).into_iter().next()
}

fn decode_id3_description(encoding: u8, text: &[u8]) -> String {
    // Our writer uses UTF8 for frames, so a zero byte terminates the description.
    match encoding {
        0 => {
            let end = text.iter().position(|b| *b == 0).unwrap_or(text.len());
            text[..end].iter().map(|b| *b as char).collect()
        }
        3 => {
            let end = text.iter().position(|b| *b == 0).unwrap_or(text.len());
            String::from_utf8_lossy(&text[..end]).to_string()
        }
        _ => {
            let mut end = text.len();
            for i in (0..text.len().saturating_sub(1)).step_by(2) {
                if text[i] == 0 && text[i + 1] == 0 {
                    end = i;
                    break;
                }
            }
            String::from_utf16_lossy(
                &text[..end]
                    .chunks_exact(2)
                    .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                    .collect::<Vec<_>>(),
            )
        }
    }
}
