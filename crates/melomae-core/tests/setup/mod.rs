//! Build the decode test inputs in a temporary directory, and remove them when the test ends.
//!
//! The inputs are synthesized in Rust and encoded with the pinned ffmpeg, so nothing is committed
//! and nothing is read from outside the repository. ffmpeg is development and CI only: the
//! decoder never runs it. `python tools/fetch_ffmpeg.py` installs the pinned build; when it is
//! missing, the tests that need it fail with that command. A green run therefore means every
//! format was decoded.

#![allow(dead_code)]

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use crate::common::{log_sweep, read_f32le, sine, write_wav_f32};

/// The number of seconds of audio in every synthesized source.
const SOURCE_SECONDS: f64 = 6.0;

/// The swr settings the owner's old pipeline used (`C:\Lab\Apollo\inference2.py:39`).
const SWR_FILTER: &str = "aresample=resampler=swr:filter_size=256:phase_shift=24:cutoff=0.98";

/// The inputs to encode, the source rate each is encoded from, and its channel count.
pub const INPUTS: &[(&str, u32, usize)] = &[
    ("wav_44100.wav", 44_100, 2),
    ("aiff_44100.aiff", 44_100, 2),
    ("flac_44100.flac", 44_100, 2),
    ("mp3_44100.mp3", 44_100, 2),
    ("aac_44100.m4a", 44_100, 2),
    ("alac_44100.m4a", 44_100, 2),
    ("vorbis_44100.ogg", 44_100, 2),
    ("opus_48000.opus", 48_000, 2),
    ("opus_48000.webm", 48_000, 2),
];

/// Encoded inputs that re-use an Opus or FLAC encode under an awkward file name.
pub const AWKWARD_NAMES: &[(&str, &str)] = &[
    ("Florida!!!.opus", "opus_48000.opus"),
    ("Habits (Stay High).opus", "opus_48000.opus"),
    ("Sigur Rós.flac", "flac_44100.flac"),
];

/// The long path form of a path, on Windows.
///
/// `GetLongPathNameW` expands an 8.3 short name in each component to its long name. A path the
/// call cannot expand keeps its spelling. The scan stores paths in the long form, so a helper
/// that returns a short temp path makes a test look up a row under the short spelling and find
/// none. One test builds a short root from the long form on purpose. It stays meaningful.
#[cfg(windows)]
pub fn long_path_form(path: &Path) -> PathBuf {
    use std::os::windows::ffi::OsStrExt;

    extern "system" {
        fn GetLongPathNameW(path: *const u16, buffer: *mut u16, buffer_len: u32) -> u32;
    }

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let needed = unsafe { GetLongPathNameW(wide.as_ptr(), std::ptr::null_mut(), 0) };
    if needed == 0 {
        return path.to_path_buf();
    }
    let mut buffer = vec![0u16; needed as usize];
    let written = unsafe { GetLongPathNameW(wide.as_ptr(), buffer.as_mut_ptr(), needed) };
    if written == 0 || written >= needed {
        return path.to_path_buf();
    }
    buffer.truncate(written as usize);
    match String::from_utf16(&buffer) {
        Ok(text) => PathBuf::from(text),
        Err(_) => path.to_path_buf(),
    }
}

/// The long path form of a path, off Windows: the path as written.
#[cfg(not(windows))]
pub fn long_path_form(path: &Path) -> PathBuf {
    path.to_path_buf()
}

/// A temporary directory that is removed when it is dropped, including during an unwind.
pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    /// Create a fresh unique temporary directory.
    ///
    /// The name carries the process id, the time stamp, and a process-wide counter. The counter
    /// makes every call distinct, even when two tests read the clock in the same 100 ns step. The
    /// directory is created with `create_dir`, so a repeated name fails instead of reusing a
    /// directory that another test will remove.
    pub fn new(prefix: &str) -> TempDir {
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::time::{SystemTime, UNIX_EPOCH};

        static COUNTER: AtomicU64 = AtomicU64::new(0);

        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = long_path_form(&std::env::temp_dir()).join(format!(
            "{prefix}-{}-{stamp}-{sequence}",
            std::process::id()
        ));
        fs::create_dir(&path).expect("create the temporary directory");
        TempDir { path }
    }

    /// The directory path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The path to a file inside the directory.
    pub fn join(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// The standard fixture set, in a temporary directory that is removed when the guard drops.
pub struct Fixtures {
    dir: TempDir,
}

impl Fixtures {
    /// Build the standard fixture set: every encoded input and its reference decode.
    pub fn build() -> Fixtures {
        let fixtures = Fixtures {
            dir: TempDir::new("melomae-decode"),
        };
        fixtures.encode_all();
        fixtures
    }

    /// The fixture directory.
    pub fn dir(&self) -> &Path {
        self.dir.path()
    }

    /// The absolute path to a fixture.
    pub fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// The raw little-endian f32 reference decode for an input.
    pub fn reference(&self, name: &str) -> Vec<f32> {
        read_f32le(&self.path(&format!("{name}.ref.f32")))
    }

    /// Synthesize a stereo log sweep, write it, and return its path.
    pub fn sweep_wav(&self, rate: u32, seconds: f64, start: f64, end: f64) -> PathBuf {
        let path = self.dir.join(&format!("sweep_{rate}.wav"));
        let frames = (f64::from(rate) * seconds).round() as usize;
        let sweep = log_sweep(rate, start, end, 0.5, frames);
        write_wav_f32(&path, rate, &[sweep.clone(), sweep]);
        path
    }

    /// Resample `source` with the ffmpeg swr settings, as a raw f32 reference.
    pub fn swr_reference(&self, source: &Path, rate: u32, channels: usize) -> Vec<f32> {
        let target = self.dir.join("swr.reference.f32");
        run(&[
            "-i",
            &source.display().to_string(),
            "-af",
            SWR_FILTER,
            "-ar",
            &rate.to_string(),
            "-ac",
            &channels.to_string(),
            "-f",
            "f32le",
            "-c:a",
            "pcm_f32le",
            &target.display().to_string(),
        ]);
        read_f32le(&target)
    }

    /// The raw little-endian f32 reference for one file, decoded by ffmpeg's first audio track.
    ///
    /// The decoder selects `-map 0:a:0`, so this is the oracle for the selected track. Pass
    /// `Some("libopus")` to decode Opus with libopus, matching the task's reference decoder.
    pub fn reference_for(
        &self,
        source: &Path,
        rate: u32,
        channels: usize,
        decoder: Option<&str>,
    ) -> Vec<f32> {
        let target = self.dir.join("selected.reference.f32");
        decode_reference(source, &target, rate, channels, decoder);
        read_f32le(&target)
    }

    /// A two-track WebM. `low_delay` is the output index that is encoded in low-delay mode, so the
    /// other track is ordinary. The first output track is the default one the decoder selects.
    pub fn two_track_webm(&self, source: &Path, low_delay: u32) -> PathBuf {
        let target = self.dir.join(&format!("two-tracks-{low_delay}.webm"));
        run(&[
            "-i",
            &source.display().to_string(),
            "-map",
            "0:a:0",
            "-map",
            "0:a:0",
            "-c:a",
            "libopus",
            &format!("-application:a:{low_delay}"),
            "lowdelay",
            &target.display().to_string(),
        ]);
        target
    }

    /// The tones of the six-channel fixture, one per channel, in the source WAV's channel order.
    /// Six well-separated tones let the decoder's output channels be matched to the oracle's.
    pub const MULTICHANNEL_TONES: [f64; 6] = [220.0, 330.0, 440.0, 550.0, 660.0, 770.0];

    /// Encode a six-channel WAV with a distinct tone per channel into an Opus file. The WAV has no
    /// channel mask, so ffmpeg reads its six channels as 5.1 and libopus writes a mapping family 1
    /// stream with four streams, two of them coupled. The tone amplitude keeps the peak below full
    /// scale after a +6 dB output gain, so a gain comparison against the oracle does not clip.
    pub fn multichannel_opus(&self) -> PathBuf {
        let rate = 48_000;
        let frames = rate as usize;
        let planes: Vec<Vec<f32>> = Self::MULTICHANNEL_TONES
            .iter()
            .map(|frequency| sine(rate, *frequency, 0.4, frames))
            .collect();
        let wav = self.dir.join("multichannel.wav");
        write_wav_f32(&wav, rate, &planes);

        let target = self.dir.join("multichannel.opus");
        run(&[
            "-i",
            &wav.display().to_string(),
            "-c:a",
            "libopus",
            "-b:a",
            "256k",
            &target.display().to_string(),
        ]);
        target
    }

    /// A quiet two-channel Opus file, so an applied output gain does not reach full scale. Two
    /// tones at amplitude 0.4 keep the peak at 0.8 after +6 dB.
    pub fn quiet_stereo_opus(&self) -> PathBuf {
        let rate = 48_000;
        let frames = rate as usize;
        let planes = vec![
            sine(rate, 440.0, 0.4, frames),
            sine(rate, 660.0, 0.4, frames),
        ];
        let wav = self.dir.join("quiet-stereo.wav");
        write_wav_f32(&wav, rate, &planes);

        let target = self.dir.join("quiet-stereo.opus");
        run(&[
            "-i",
            &wav.display().to_string(),
            "-c:a",
            "libopus",
            "-b:a",
            "256k",
            &target.display().to_string(),
        ]);
        target
    }

    /// Encode `source` as an MP3 that carries no Xing, Info, or VBRI header, so the container
    /// states no frame count and a reader has to estimate the length.
    ///
    /// `rate_args` selects the bitrate mode: `["-b:a", "128k"]` for constant bitrate, or
    /// `["-q:a", "4"]` for variable. ffmpeg still writes a leading ID3v2 tag, which every reader
    /// skips before the audio. The source must make a variable bitrate vary, or the estimate is
    /// right by construction.
    pub fn headerless_mp3(&self, name: &str, source: &Path, rate_args: &[&str]) -> PathBuf {
        let target = self.dir.join(name);
        let mut args: Vec<String> = vec!["-i".to_string(), source.display().to_string()];
        args.extend(rate_args.iter().map(|arg| (*arg).to_owned()));
        args.extend([
            "-c:a".to_string(),
            "libmp3lame".to_string(),
            "-write_xing".to_string(),
            "0".to_string(),
            target.display().to_string(),
        ]);
        let borrowed: Vec<&str> = args.iter().map(String::as_str).collect();
        run(&borrowed);
        target
    }

    /// A WebM written with the live muxer option, so its clusters have unknown size.
    pub fn live_webm(&self, source: &Path) -> PathBuf {
        let target = self.dir.join("live.webm");
        run(&[
            "-i",
            &source.display().to_string(),
            "-c:a",
            "libopus",
            "-live",
            "1",
            &target.display().to_string(),
        ]);
        target
    }

    fn encode_all(&self) {
        for (name, rate, channels) in INPUTS {
            let source = self.source_wav(*rate);
            encode(&source, &self.path(name), encoder_args(name));
            self.write_reference(name, *rate, *channels);
        }
        for (name, from) in AWKWARD_NAMES {
            fs::copy(self.path(from), self.path(name)).expect("copy the awkward-named input");
            let rate = if name.ends_with(".opus") {
                48_000
            } else {
                44_100
            };
            self.write_reference(name, rate, 2);
        }
    }

    /// Synthesize (once per rate) and write the stereo source WAV.
    fn source_wav(&self, rate: u32) -> PathBuf {
        let path = self.dir.join(&format!("source_{rate}.wav"));
        if !path.is_file() {
            let planes = source(rate, SOURCE_SECONDS);
            write_wav_f32(&path, rate, &planes);
        }
        path
    }

    fn write_reference(&self, name: &str, rate: u32, channels: usize) {
        let decoder = if name.ends_with(".opus") {
            Some("libopus")
        } else {
            None
        };
        decode_reference(
            &self.path(name),
            &self.path(&format!("{name}.ref.f32")),
            rate,
            channels,
            decoder,
        );
    }
}

// --- Builders for the task 16 triage calibration set (author ruling, 2026-10-11) ----------------

/// The name of the copied calibration source inside the calibration directory.
pub const CALIBRATION_SOURCE: &str = "cal_source.wav";

/// The committed full-band calibration audio, relative to the repository root.
const REPO_CALIBRATION_WAV: &str = "fixtures/ori_wav.wav";

/// The sidecar file that holds the calibration audio's expected SHA-256.
const REPO_CALIBRATION_SHA256: &str = "fixtures/ori_wav.sha256";

/// The calibration fixtures: a file name, a source, and the ffmpeg encoder arguments.
///
/// The source is [`CALIBRATION_SOURCE`] for the codec encodes, or the name of an earlier fixture
/// for the FLAC transcoded from the 128 kb/s MP3. `cal_flac_lossless.flac` is the lossless control:
/// it copies the source through FLAC, so it must not get `suspect-lossless`.
pub const CALIBRATION_FIXTURES: &[(&str, &str, &[&str])] = &[
    (
        "cal_mp3_64.mp3",
        CALIBRATION_SOURCE,
        &["-c:a", "libmp3lame", "-b:a", "64k"],
    ),
    (
        "cal_mp3_128.mp3",
        CALIBRATION_SOURCE,
        &["-c:a", "libmp3lame", "-b:a", "128k"],
    ),
    (
        "cal_mp3_192.mp3",
        CALIBRATION_SOURCE,
        &["-c:a", "libmp3lame", "-b:a", "192k"],
    ),
    (
        "cal_mp3_320.mp3",
        CALIBRATION_SOURCE,
        &["-c:a", "libmp3lame", "-b:a", "320k"],
    ),
    (
        "cal_aac_128.m4a",
        CALIBRATION_SOURCE,
        &["-c:a", "aac", "-b:a", "128k"],
    ),
    (
        "cal_aac_256.m4a",
        CALIBRATION_SOURCE,
        &["-c:a", "aac", "-b:a", "256k"],
    ),
    (
        "cal_flac_from_mp3_128.flac",
        "cal_mp3_128.mp3",
        &["-c:a", "flac"],
    ),
    (
        "cal_flac_lossless.flac",
        CALIBRATION_SOURCE,
        &["-c:a", "flac"],
    ),
];

/// The task 16 calibration set, in a temporary directory that is removed when the guard drops.
pub struct Calibration {
    dir: TempDir,
}

impl Calibration {
    /// Copy the committed source and build every calibration fixture with the pinned ffmpeg.
    pub fn build() -> Calibration {
        let calibration = Calibration {
            dir: TempDir::new("melomae-calibration"),
        };
        fs::copy(
            calibration_source_path(),
            calibration.path(CALIBRATION_SOURCE),
        )
        .expect("copy the calibration source");
        for (name, source, args) in CALIBRATION_FIXTURES {
            encode(
                &calibration.path(source),
                &calibration.path(name),
                args.to_vec(),
            );
        }
        calibration
    }

    /// The fixture directory.
    pub fn dir(&self) -> &Path {
        self.dir.path()
    }

    /// The absolute path to a fixture.
    pub fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }
}

/// The absolute path to the committed full-band calibration source.
///
/// Panics with `git lfs pull` guidance when the file is absent or is a Git LFS pointer. Panics when
/// its SHA-256 differs from the sidecar file.
pub fn calibration_source_path() -> PathBuf {
    let path = repo_root().join(REPO_CALIBRATION_WAV);
    let bytes = fs::read(&path).unwrap_or_else(|error| {
        panic!(
            "the calibration source is missing: {}\nRun: git lfs pull\n  {error}",
            path.display()
        )
    });
    if bytes.starts_with(b"version https://git-lfs.github.com/spec/v1") {
        panic!(
            "the calibration source is a Git LFS pointer, not the audio: {}\nRun: git lfs pull",
            path.display()
        );
    }

    let sidecar = repo_root().join(REPO_CALIBRATION_SHA256);
    let expected = fs::read_to_string(&sidecar)
        .unwrap_or_else(|error| panic!("read {}: {error}", sidecar.display()));
    let expected = expected
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    assert_eq!(
        sha256_hex(&bytes),
        expected,
        "the calibration source SHA-256 differs from {}",
        sidecar.display()
    );
    path
}

/// The lowercase hex SHA-256 of `bytes`.
fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};

    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// The encoder arguments for an input, keyed by its file name.
fn encoder_args(name: &str) -> Vec<&'static str> {
    match name {
        "wav_44100.wav" => vec!["-c:a", "pcm_f32le"],
        "aiff_44100.aiff" => vec!["-c:a", "pcm_s24be"],
        "flac_44100.flac" => vec!["-c:a", "flac"],
        "mp3_44100.mp3" => vec!["-c:a", "libmp3lame", "-b:a", "320k"],
        "aac_44100.m4a" => vec!["-c:a", "aac", "-b:a", "256k"],
        "alac_44100.m4a" => vec!["-c:a", "alac"],
        "vorbis_44100.ogg" => vec!["-c:a", "libvorbis", "-q:a", "6"],
        "opus_48000.opus" | "opus_48000.webm" => vec!["-c:a", "libopus", "-b:a", "256k"],
        other => panic!("no encoder is registered for {other}"),
    }
}

/// The pinned BtbN monthly-archive tag. Keep this in step with `tools/fetch_ffmpeg.py`.
pub const FFMPEG_TAG: &str = "autobuild-2026-08-31-13-27";

/// The build id inside that archive, checked against `ffmpeg -version`.
pub const FFMPEG_BUILD: &str = "N-126342-gf88b741dbf";

/// The repository root, from the core crate's manifest directory.
fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("the crate is two levels below the repository root")
        .to_path_buf()
}

/// The ffmpeg the tests use: the pinned build fetched into `.cache/ffmpeg/<tag>/`.
///
/// The tests never read `PATH` or `MELOMAE_FFMPEG`. When the pinned build is missing they fail
/// with the command that fetches it.
pub fn ffmpeg() -> &'static Path {
    static FFMPEG: OnceLock<PathBuf> = OnceLock::new();
    FFMPEG.get_or_init(|| {
        let tag_dir = repo_root().join(".cache").join("ffmpeg").join(FFMPEG_TAG);
        let binary = find_binary(&tag_dir).unwrap_or_else(|| {
            panic!(
                "the pinned ffmpeg is not installed at {}.\nRun: python tools/fetch_ffmpeg.py",
                tag_dir.display()
            )
        });

        let output = Command::new(&binary)
            .arg("-version")
            .output()
            .unwrap_or_else(|e| panic!("run {}: {e}", binary.display()));
        assert!(output.status.success(), "{} -version failed with {}", binary.display(), output.status);

        let version = String::from_utf8_lossy(&output.stdout);
        let first_line = version.lines().next().unwrap_or_default();
        assert!(
            first_line.contains(FFMPEG_BUILD),
            "the fetched ffmpeg is not the pinned build.\n  found:    {first_line}\n  expected: {FFMPEG_BUILD}\n\
             Delete .cache/ffmpeg and run: python tools/fetch_ffmpeg.py"
        );

        binary
    })
}

/// The ffmpeg binary inside an extracted tag directory, if the fetch has run.
fn find_binary(tag_dir: &Path) -> Option<PathBuf> {
    for entry in fs::read_dir(tag_dir).ok()?.flatten() {
        for name in ["ffmpeg.exe", "ffmpeg"] {
            let candidate = entry.path().join("bin").join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// The pinned Microsoft ONNX Runtime release. Keep this in step with `tools/fetch_onnxruntime.py`.
pub const ORT_TAG: &str = "v1.31.1";

/// The ONNX Runtime shared library the tests load: the pinned release fetched into
/// `.cache/onnxruntime/<tag>/`.
///
/// The engine loads ONNX Runtime at run time from a caller-given library path, so every test
/// that loads a real model must pass this path. When the pinned build is missing the test
/// fails with the command that fetches it.
pub fn ort_library() -> &'static Path {
    static ORT: OnceLock<PathBuf> = OnceLock::new();
    ORT.get_or_init(|| {
        let tag_dir = repo_root().join(".cache").join("onnxruntime").join(ORT_TAG);
        find_ort_library(&tag_dir).unwrap_or_else(|| {
            panic!(
                "the pinned ONNX Runtime is not installed at {}.\n\
                 Run: python tools/fetch_onnxruntime.py",
                tag_dir.display()
            )
        })
    })
}

/// The ONNX Runtime shared library inside an extracted tag directory, if the fetch has run.
fn find_ort_library(tag_dir: &Path) -> Option<PathBuf> {
    for entry in fs::read_dir(tag_dir).ok()?.flatten() {
        let lib = entry.path().join("lib");
        for name in ["onnxruntime.dll", "libonnxruntime.so"] {
            let candidate = lib.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        // On Linux the archive may carry only the versioned name plus symlinks.
        if let Ok(entries) = fs::read_dir(&lib) {
            let mut versioned: Vec<PathBuf> = entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| {
                    path.file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| name.starts_with("libonnxruntime.so."))
                })
                .collect();
            versioned.sort();
            if let Some(path) = versioned.into_iter().next() {
                return Some(path);
            }
        }
    }
    None
}

/// Run ffmpeg, failing the test when it exits non-zero.
fn run(args: &[&str]) {
    let output = Command::new(ffmpeg())
        .args(["-hide_banner", "-loglevel", "error", "-y"])
        .args(args)
        .output()
        .expect("run ffmpeg");
    assert!(
        output.status.success(),
        "ffmpeg {args:?} failed with {}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Encode `source` into `target` with the given encoder arguments.
fn encode(source: &Path, target: &Path, args: Vec<&'static str>) {
    let mut full = vec!["-i".to_string(), source.display().to_string()];
    full.extend(args.iter().map(|a| a.to_string()));
    full.push(target.display().to_string());
    let borrowed: Vec<&str> = full.iter().map(String::as_str).collect();
    run(&borrowed);
}

/// Decode `source` into a raw little-endian f32 reference at the given rate and channel count.
fn decode_reference(
    source: &Path,
    target: &Path,
    rate: u32,
    channels: usize,
    decoder: Option<&str>,
) {
    let mut full: Vec<String> = Vec::new();
    if let Some(decoder) = decoder {
        full.extend(["-c:a".to_string(), decoder.to_string()]);
    }
    full.extend([
        "-i".to_string(),
        source.display().to_string(),
        "-map".to_string(),
        "0:a:0".to_string(),
        "-ar".to_string(),
        rate.to_string(),
        "-ac".to_string(),
        channels.to_string(),
        "-f".to_string(),
        "f32le".to_string(),
        "-c:a".to_string(),
        "pcm_f32le".to_string(),
        target.display().to_string(),
    ]);
    let borrowed: Vec<&str> = full.iter().map(String::as_str).collect();
    run(&borrowed);
}

// --- Builders for the hostile and edge-case WebM inputs of the task 03 container checks ---------------

/// How to rewrite a WebM's `SimpleBlock`s into padded `BlockGroup`s.
#[derive(Clone, Copy)]
pub enum Padding {
    /// Every `SimpleBlock` becomes a `BlockGroup` whose `DiscardPadding` is `i64::MAX`
    /// nanoseconds, the hostile input from `rev03_inputs.py`.
    Hostile,
    /// The first block of the first cluster becomes a `BlockGroup` with this padding, in
    /// nanoseconds; every other block keeps its form.
    Interior(i64),
}

/// Append a terminal APEv2 tag carrying one title to an MP3.
///
/// The tag is a 32-byte header, one item, and a 32-byte footer, written after the last frame, the
/// way a tag editor writes one. A reader that measures the file's physical length from the first
/// frame to the end of the file therefore counts the tag as audio. The CLI tests compile this
/// module too and do not link lofty, so the tag is built here byte for byte.
pub fn write_apev2_tag(path: &Path) {
    const VERSION: u32 = 2000;
    const HAS_HEADER: u32 = 0x8000_0000;
    const IS_HEADER: u32 = 0x2000_0000;

    let mut item = Vec::new();
    item.extend_from_slice(&(b"Headerless VBR".len() as u32).to_le_bytes());
    item.extend_from_slice(&0u32.to_le_bytes());
    item.extend_from_slice(b"Title\0");
    item.extend_from_slice(b"Headerless VBR");

    // The tag size counts the items and the footer, not the header.
    let tag_size = (item.len() + 32) as u32;
    let mut footer = Vec::new();
    footer.extend_from_slice(b"APETAGEX");
    footer.extend_from_slice(&VERSION.to_le_bytes());
    footer.extend_from_slice(&tag_size.to_le_bytes());
    footer.extend_from_slice(&1u32.to_le_bytes());
    footer.extend_from_slice(&HAS_HEADER.to_le_bytes());
    footer.extend_from_slice(&[0u8; 8]);
    let mut header = footer.clone();
    header[20..24].copy_from_slice(&(HAS_HEADER | IS_HEADER).to_le_bytes());

    let mut file = fs::OpenOptions::new()
        .append(true)
        .open(path)
        .expect("open the MP3 to tag");
    file.write_all(&header).expect("write the APEv2 header");
    file.write_all(&item).expect("write the APEv2 item");
    file.write_all(&footer).expect("write the APEv2 footer");
}

/// Rewrite `source` into `target`, porting the reviewer's `rev03_inputs.py` packing: the EBML
/// header, the Segment's metadata elements, the rewritten clusters, and an empty Cues element.
///
/// ffmpeg writes ordinary audio as `SimpleBlock`s, which carry no padding, so a hostile or
/// interior `DiscardPadding` has to be inserted by rewriting the block into a `BlockGroup`.
pub fn rewrite_webm_padding(source: &Path, target: &Path, padding: Padding) {
    let data = fs::read(source).expect("read the source WebM");
    let top = ebml_elements(&data);
    let header = element_body(&top, 0x1A45_DFA3);
    let segment = element_body(&top, 0x1853_8067);

    let mut metadata: Vec<(u64, Vec<u8>)> = Vec::new();
    let mut clusters: Vec<Vec<u8>> = Vec::new();
    for (id, body) in ebml_elements(&segment) {
        if id == 0x1F43_B675 {
            clusters.push(rewrite_cluster(&body, padding, clusters.is_empty()));
        } else if id != 0x114D_9B74 && id != 0x1C53_BB6B {
            metadata.push((id, body));
        }
    }

    let mut body = Vec::new();
    for (id, element) in &metadata {
        body.extend_from_slice(&encode_element(*id, element));
    }
    for cluster in &clusters {
        body.extend_from_slice(&encode_element(0x1F43_B675, cluster));
    }
    body.extend_from_slice(&encode_element(0x1C53_BB6B, &[]));

    let mut out = encode_element(0x1A45_DFA3, &header);
    out.extend_from_slice(&encode_element(0x1853_8067, &body));
    fs::write(target, out).expect("write the rewritten WebM");
}

/// Rewrite the `SimpleBlock`s of one cluster. `Padding::Hostile` rewrites every block;
/// `Padding::Interior` rewrites only the first block of the first cluster.
fn rewrite_cluster(cluster: &[u8], padding: Padding, first_cluster: bool) -> Vec<u8> {
    let mut out = Vec::new();
    let mut applied = false;
    for (id, body) in ebml_elements(cluster) {
        let rewrite = id == 0xA3
            && match padding {
                Padding::Hostile => true,
                Padding::Interior(_) => first_cluster && !applied,
            };
        if rewrite {
            let value = match padding {
                Padding::Hostile => i64::MAX,
                Padding::Interior(nanoseconds) => nanoseconds,
            };
            let mut group = encode_element(0xA1, &body);
            group.extend_from_slice(&encode_element(0x75A2, &value.to_be_bytes()));
            out.extend_from_slice(&encode_element(0xA0, &group));
            applied = true;
        } else {
            out.extend_from_slice(&encode_element(id, &body));
        }
    }
    out
}

/// Parse an EBML document into its (element id, body) pairs.
fn ebml_elements(data: &[u8]) -> Vec<(u64, Vec<u8>)> {
    let mut elements = Vec::new();
    let mut pos = 0usize;
    while pos < data.len() {
        let Some(id) = read_vint(data, &mut pos) else {
            break;
        };
        let Some((size, unknown)) = read_vint_size(data, &mut pos) else {
            break;
        };
        // An unknown size runs to the end of the containing data.
        let size = if unknown || size == 0 {
            data.len().saturating_sub(pos)
        } else {
            match usize::try_from(size) {
                Ok(size) => size,
                Err(_) => break,
            }
        };
        let Some(end) = pos.checked_add(size) else {
            break;
        };
        let Some(body) = data.get(pos..end) else {
            break;
        };
        elements.push((id, body.to_vec()));
        pos = end;
    }
    elements
}

/// The body of the first element with `id`.
fn element_body(elements: &[(u64, Vec<u8>)], id: u64) -> Vec<u8> {
    elements
        .iter()
        .find(|(element_id, _)| *element_id == id)
        .expect("the element is present")
        .1
        .clone()
}

/// Read an EBML element id, marker included.
fn read_vint(data: &[u8], pos: &mut usize) -> Option<u64> {
    let first = *data.get(*pos)?;
    if first == 0 {
        return None;
    }
    let len = first.leading_zeros() as usize + 1;
    let mut value = 0u64;
    for offset in 0..len {
        value = (value << 8) | u64::from(*data.get(*pos + offset)?);
    }
    *pos += len;
    Some(value)
}

/// Read an EBML element size, with the marker bits removed. The flag reports the unknown-size
/// marker (every value bit set), which means "to the end of the containing data".
fn read_vint_size(data: &[u8], pos: &mut usize) -> Option<(u64, bool)> {
    let first = *data.get(*pos)?;
    if first == 0 {
        return None;
    }
    let len = first.leading_zeros() as usize + 1;
    if len > 8 {
        return None;
    }
    let marker = (1u16 << (8 - len)) - 1;
    let mut value = u64::from(first) & u64::from(marker as u8);
    let mut all_ones = value == u64::from(marker as u8);
    for offset in 1..len {
        let byte = *data.get(*pos + offset)?;
        value = (value << 8) | u64::from(byte);
        if byte != 0xFF {
            all_ones = false;
        }
    }
    *pos += len;
    Some((value, all_ones))
}

/// Encode an EBML element id.
fn encode_id(id: u64) -> Vec<u8> {
    let bytes = id.to_be_bytes();
    let first = bytes.iter().position(|byte| *byte != 0).unwrap_or(7);
    bytes[first..].to_vec()
}

/// Encode an EBML element size with the shortest vint that fits.
fn encode_size(len: usize) -> Vec<u8> {
    for width in 1..=8u32 {
        let max = (1u128 << (7 * width)) - 1;
        if (len as u128) < max {
            let value = (1u128 << (7 * width)) | len as u128;
            return value.to_be_bytes()[(16 - width as usize)..].to_vec();
        }
    }
    panic!("the element is too large to encode");
}

/// Encode an EBML element with a known size.
fn encode_element(id: u64, body: &[u8]) -> Vec<u8> {
    let mut out = encode_id(id);
    out.extend_from_slice(&encode_size(body.len()));
    out.extend_from_slice(body);
    out
}

/// Rewrite an Ogg Opus file's `OpusHead` output gain and channel mapping family.
///
/// The `OpusHead` packet is the first packet of the first Ogg page. Its output gain is the signed
/// little-endian Q7.8 field at bytes 16 and 17; its channel mapping family is byte 18. The first
/// page's CRC is recomputed after the edit.
pub fn rewrite_opus_head(source: &Path, target: &Path, gain_q78: Option<i16>, family: Option<u8>) {
    let mut bytes = fs::read(source).expect("read the source Opus file");
    let segments = bytes[26] as usize;
    let page_len = 27
        + segments
        + bytes[27..27 + segments]
            .iter()
            .map(|v| *v as usize)
            .sum::<usize>();
    let head = 27 + segments;
    assert_eq!(
        &bytes[head..head + 8],
        b"OpusHead",
        "the first Ogg packet must be an OpusHead"
    );
    if let Some(gain) = gain_q78 {
        bytes[head + 16..head + 18].copy_from_slice(&gain.to_le_bytes());
    }
    if let Some(family) = family {
        bytes[head + 18] = family;
    }
    rewrite_ogg_page_crc(&mut bytes, page_len);
    fs::write(target, bytes).expect("write the rewritten Opus file");
}

/// Recompute the CRC of the first Ogg page over `page_len` bytes, with the checksum field zeroed.
fn rewrite_ogg_page_crc(bytes: &mut [u8], page_len: usize) {
    bytes[22..26].fill(0);
    let mut crc = 0u32;
    for byte in &bytes[..page_len] {
        crc ^= u32::from(*byte) << 24;
        for _ in 0..8 {
            crc = if crc & 0x8000_0000 != 0 {
                (crc << 1) ^ 0x04c1_1db7
            } else {
                crc << 1
            };
        }
    }
    bytes[22..26].copy_from_slice(&crc.to_le_bytes());
}

/// Prepend an empty edit (`media_time = -1`) to the audio track's edit list, as the reviewer's
/// `rev03_inputs.py` does. The fixture puts `moov` at the end of the file, so media offsets do not
/// move, and the box sizes only grow.
pub fn prepend_empty_edit(source: &Path, target: &Path) {
    let data = fs::read(source).expect("read the source MP4");
    fs::write(target, prepend_empty_edit_boxes(&data)).expect("write the empty-edit MP4");
}

/// Rebuild the box tree with an empty edit prepended to every `elst`.
fn prepend_empty_edit_boxes(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos + 8 <= data.len() {
        let size = u32::from_be_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
        if size < 8 || pos + size > data.len() {
            break;
        }
        let kind = &data[pos + 4..pos + 8];
        let body = &data[pos + 8..pos + size];
        let new_body = match kind {
            b"moov" | b"trak" | b"edts" => prepend_empty_edit_boxes(body),
            b"elst" => elst_with_empty_edit(body),
            _ => body.to_vec(),
        };
        out.extend_from_slice(&((new_body.len() + 8) as u32).to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(&new_body);
        pos += size;
    }
    out
}

/// A version-0 `elst` body with one empty edit inserted before the existing entries.
fn elst_with_empty_edit(body: &[u8]) -> Vec<u8> {
    let count = u32::from_be_bytes(body[4..8].try_into().unwrap());
    let mut out = Vec::new();
    out.extend_from_slice(&body[0..4]);
    out.extend_from_slice(&(count + 1).to_be_bytes());
    out.extend_from_slice(&1_000u32.to_be_bytes());
    out.extend_from_slice(&(-1i32).to_be_bytes());
    out.extend_from_slice(&1u16.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&body[8..]);
    out
}

/// Low-level noise from a fixed seed, so the source is deterministic. Amplitude is +/-0.01.
fn noise(frames: usize, seed: u64) -> Vec<f32> {
    let mut state = seed;
    (0..frames)
        .map(|_| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (((state >> 40) as f32 / (1u32 << 24) as f32) - 0.5) * 0.02
        })
        .collect()
}

/// A deterministic stereo source: a tone and a log sweep per channel, plus low-level noise.
fn source(rate: u32, seconds: f64) -> Vec<Vec<f32>> {
    let frames = (f64::from(rate) * seconds).round() as usize;
    let left = sine(rate, 440.0, 0.4, frames);
    let right = sine(rate, 554.37, 0.4, frames);
    let sweep = log_sweep(rate, 50.0, 15_000.0, 0.3, frames);
    let left_noise = noise(frames, 0x1234_5678);
    let right_noise = noise(frames, 0x9abc_def0);
    let mix = |tone: &[f32], noise: &[f32]| -> Vec<f32> {
        (0..frames).map(|i| tone[i] + sweep[i] + noise[i]).collect()
    };
    vec![mix(&left, &left_noise), mix(&right, &right_noise)]
}
