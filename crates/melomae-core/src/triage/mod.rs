// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
//! Triage: which input files can gain from restoration (SRS §4).
//!
//! [`triage_file`] reads one file, measures its spectral cutoff, and assigns one [`Verdict`].
//! [`scan_roots`] walks files and folders and writes the results to the store. A rescan reads only
//! the files whose size or modification time changed, and the files whose stored row holds a
//! different analysis version. `scan_roots` reports progress and honours a cancel flag. On
//! Windows each root takes its long path
//! form before the walk, so a short name and its long name are one folder. A scan removes a row
//! only when it has proof that the file is gone, with one merge exception. A file found under two
//! spellings of one path keeps exactly one row, and the other spelling goes in the same scan. A
//! root that gives `NotFound`, or stops answering during the scan, keeps every row strictly under
//! it, because an unplugged drive looks the same as a deleted folder. Only the row at the missing
//! root path itself can go, and only with proof.
//!
//! Triage opens every input read-only. It never writes an input file.
//!
//! The verdict comes from the container and the spectral cutoff. These are estimates; the app says
//! so (SRS §4.4).

mod cutoff;

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use symphonia::core::codecs::audio::well_known::*;
use symphonia::core::codecs::audio::{AudioCodecId, AudioCodecParameters};
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

use crate::decode::{decode_file_native_with_cancel, DecodeErrorKind};
use crate::store::{Store, StoreError, TriageItem, Verdict};

pub use cutoff::{measure_cutoff_hz, measure_cutoff_hz_at};

/// The version of the triage analysis that produced a row.
///
/// Raise this number when a verdict threshold changes, when the cutoff code in `cutoff.rs`
/// changes, or when a decoder change alters the decoded samples. A row with a different number
/// reads again at the next scan, even when the file did not change. The test
/// `the_pinned_signals_match_the_analysis_version` pins the number to three generated signals.
pub const ANALYSIS_VERSION: i64 = 2;

/// A lossy source whose cutoff is below this value gets `restore`. A lossy source at or above it
/// gets `low-benefit` (SRS §4.3).
///
/// Measured, from the task 16 calibration on `fixtures/ori_wav.wav`, at the 80 dB threshold. The
/// value sits between the 192 kb/s MP3 (18605 Hz) and the high-cutoff lossy files (the 320 kb/s MP3
/// at 20015 Hz). The task `Outcome` records the table.
pub const HIGH_BITRATE_CUTOFF_HZ: f64 = 19_500.0;

/// A lossless container whose cutoff is below this value gets `suspect-lossless`. At or above it,
/// the container is `lossless` (SRS §4.3).
///
/// Measured, from the task 16 calibration. The value sits between the FLAC transcoded from the
/// 128 kb/s MP3 (16349 Hz) and the full-band source (22050 Hz). The task `Outcome` records the table.
pub const SUSPECT_LOSSLESS_CUTOFF_HZ: f64 = 19_500.0;

/// The file extensions a folder walk searches for (SRS §4.1).
pub const AUDIO_EXTENSIONS: &[&str] = &[
    "mp3", "m4a", "wav", "aiff", "aif", "flac", "opus", "ogg", "webm",
];

/// One progress report from a scan.
///
/// The walk reports [`ScanProgress::Found`] as it finds audio files. The visits then report
/// [`ScanProgress::Visiting`] with the done count and the total. Reports come at the first
/// item, then when 1024 items pass or 250 ms pass since the last report of that phase, and
/// once at the end of each phase. A scan of 100000 short files sends about 100 reports per
/// phase instead of 100000. The walk also ticks at the present count when 250 ms pass
/// at an entry with no audio file, so a walk through audio-free folders never stands
/// silent for its whole length. One long file still reports at its end. No report fires
/// inside the triage of one file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanProgress {
    /// The walk has found this many audio files so far.
    Found(usize),
    /// The visits have finished this many files of the total found.
    Visiting {
        /// The files visited so far.
        done: usize,
        /// The files the walk found.
        total: usize,
    },
}

/// The item count between progress reports after the first item.
const PROGRESS_EVERY: usize = 1024;

/// The time between progress reports after the first item.
///
/// The walk consults the timer at each entry it visits. The visits consult it at each
/// file. One long file still reports at its end, because no report fires inside the
/// triage of one file.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(250);

/// The walk timer and the last reported found count.
struct ProgressState {
    last_report: Instant,
    last_found: Option<usize>,
}

impl ProgressState {
    fn new() -> Self {
        Self {
            last_report: Instant::now(),
            last_found: None,
        }
    }

    /// Report the found count when the count rule or the time rule asks for it.
    ///
    /// `elapsed` stands in for the time since the last report, so a test drives the
    /// decision with values and no clock.
    fn maybe_report_found(
        &mut self,
        count: usize,
        elapsed: Duration,
        progress: &mut dyn FnMut(ScanProgress),
    ) {
        if progress_due(count, elapsed) {
            progress(ScanProgress::Found(count));
            self.last_found = Some(count);
            self.last_report = Instant::now();
        }
    }
}

/// Whether a progress report is due at `count` items, `elapsed` after the last report.
fn progress_due(count: usize, elapsed: Duration) -> bool {
    count == 1
        || (count > 0 && count.is_multiple_of(PROGRESS_EVERY))
        || elapsed >= PROGRESS_INTERVAL
}

/// A failure from triage.
#[derive(Debug)]
pub enum TriageError {
    /// The caller cancelled the scan in the middle of one file.
    Cancelled,
    /// A store call failed.
    Store(StoreError),
    /// A file could not be read.
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}

impl fmt::Display for TriageError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TriageError::Cancelled => write!(formatter, "scan cancelled"),
            TriageError::Store(error) => write!(formatter, "{error}"),
            TriageError::Io { path, source } => {
                write!(formatter, "{}: {source}", path.display())
            }
        }
    }
}

impl std::error::Error for TriageError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            TriageError::Cancelled => None,
            TriageError::Store(error) => Some(error),
            TriageError::Io { source, .. } => Some(source),
        }
    }
}

impl From<StoreError> for TriageError {
    fn from(error: StoreError) -> Self {
        TriageError::Store(error)
    }
}

/// A path that a scan could not open, and the reason the operating system gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanSkip {
    /// The folder or root that could not be opened.
    pub path: PathBuf,
    /// The reason from the operating system.
    pub reason: String,
    /// Whether the path was absent when the scan tried to open it.
    ///
    /// An absent root keeps every row strictly under it. Only the row at the path itself may go,
    /// and only with proof that the file is gone. The merge of a duplicate spelling is the one
    /// removal with no proof step.
    pub not_found: bool,
}

/// The reason a scan gives for a name that is not valid Unicode.
pub(crate) const INVALID_NAME_REASON: &str =
    "The name of this file is not valid Unicode. Rename it and scan again.";

/// The skip for a path whose name is not valid Unicode.
///
/// The path holds the lossy spelling for display only. No row ever stores it. A
/// stored lossy row could name a different file, so the scan stores no changed path.
fn invalid_unicode_skip(path: &Path) -> ScanSkip {
    ScanSkip {
        path: PathBuf::from(path.to_string_lossy().into_owned()),
        reason: INVALID_NAME_REASON.to_string(),
        not_found: false,
    }
}

/// What one scan did.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ScanReport {
    /// The files read and triaged in this scan.
    pub scanned: usize,
    /// The files whose size, modification time, and analysis version were unchanged, so they
    /// were not read.
    pub skipped: usize,
    /// The stored rows removed because their file no longer exists.
    pub removed: usize,
    /// Of `scanned`, the files that did not decode or could not be read.
    pub unreadable: usize,
    /// The paths the walk could not open, with the reason. The scan continues past each one.
    /// A file or folder whose name is not valid Unicode stands here too. It gets no row.
    ///
    /// The skips of a cancelled scan are not complete. A cancel caught in the candidate
    /// pass or before the held writes returns before the root check, so a root that went
    /// away can stand missing from this list. The next scan derives the skip again.
    pub skipped_paths: Vec<ScanSkip>,
    /// Whether the caller cancelled the scan. A cancelled scan keeps each row it wrote and
    /// deletes no row.
    pub cancelled: bool,
}

/// Triage one file and return its row. The file is opened read-only.
pub fn triage_file(path: &Path) -> Result<TriageItem, TriageError> {
    triage_file_with(path, &AtomicBool::new(false), None)
}

/// Triage one file, unless `cancel` is set during the read.
///
/// The file decodes at its native rate. The scan resamples nothing. The flag
/// reaches the decode packet loops. A set flag returns [`TriageError::Cancelled`]
/// and no row. The cutoff measurement holds at most 128 positions, so it needs no
/// check of its own.
fn triage_file_with(
    path: &Path,
    cancel: &AtomicBool,
    reads: Option<&AtomicUsize>,
) -> Result<TriageItem, TriageError> {
    if let Some(reads) = reads {
        reads.fetch_add(1, Ordering::Relaxed);
    }
    let metadata = fs::metadata(path).map_err(|source| TriageError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let size_bytes = i64::try_from(metadata.len()).unwrap_or(i64::MAX);
    let modified_at = modified_at_nanos(&metadata);
    let scanned_at = now_unix();
    if path.to_str().is_none() {
        return Err(TriageError::Io {
            path: path.to_path_buf(),
            source: std::io::Error::new(std::io::ErrorKind::InvalidData, INVALID_NAME_REASON),
        });
    }
    let path_string = path
        .to_str()
        .expect("the invalid-name check above passed")
        .to_owned();

    let source = probe_source(path);

    Ok(match decode_file_native_with_cancel(path, cancel) {
        Ok(audio) => {
            if cancel.load(Ordering::Relaxed) {
                return Err(TriageError::Cancelled);
            }
            let spectral_cutoff_hz = measure_cutoff_hz(&audio);
            let duration_seconds = duration_seconds(&audio);
            TriageItem {
                path: path_string,
                scan_root: None,
                size_bytes,
                modified_at,
                container: source.as_ref().and_then(|s| s.container.clone()),
                codec: source.as_ref().and_then(|s| s.codec.clone()),
                bitrate_kbps: bitrate_kbps(size_bytes, duration_seconds),
                // The stored rate is the higher of the decoded rate and the container
                // rate. HE-AAC decodes at its core rate under a container rate twice as
                // high. A 96 kHz AAC track probes low while it decodes at 96 kHz. The
                // duration and the measurement use the decoded rate.
                sample_rate_hz: Some(match source.as_ref().and_then(|s| s.sample_rate_hz) {
                    Some(probe_rate) => i64::from(audio.sample_rate()).max(probe_rate),
                    None => i64::from(audio.sample_rate()),
                }),
                bit_depth: source.as_ref().and_then(|s| s.bit_depth),
                duration_seconds,
                spectral_cutoff_hz: Some(spectral_cutoff_hz),
                verdict: verdict_for(
                    source.as_ref().and_then(|s| s.lossless),
                    Some(spectral_cutoff_hz),
                ),
                reason: None,
                scanned_at,
                analysis_version: ANALYSIS_VERSION,
            }
        }
        Err(error) if error.kind() == DecodeErrorKind::Cancelled => {
            return Err(TriageError::Cancelled);
        }
        Err(error) => TriageItem {
            path: path_string,
            scan_root: None,
            size_bytes,
            modified_at,
            container: source.as_ref().and_then(|s| s.container.clone()),
            codec: source.as_ref().and_then(|s| s.codec.clone()),
            bitrate_kbps: None,
            sample_rate_hz: source.as_ref().and_then(|s| s.sample_rate_hz),
            bit_depth: source.as_ref().and_then(|s| s.bit_depth),
            duration_seconds: None,
            spectral_cutoff_hz: None,
            verdict: Verdict::Unreadable,
            reason: Some(error.reason().to_string()),
            scanned_at,
            analysis_version: ANALYSIS_VERSION,
        },
    })
}

/// Walk `roots` and triage every audio file into `store`.
///
/// `progress` receives the walk count and then the visit count. `cancel` stops the scan at
/// the next root, folder entry, file visit, candidate row, held write, or
/// decode packet. A cancelled
/// scan returns a [`ScanReport`] with `cancelled` set, not an error. It keeps each row it
/// already wrote. It writes no held row and deletes no row, so the next scan finishes the
/// work and skips each file with a current row. A panic in `progress` unwinds the scan. Each
/// row written before the panic stands complete, and the next scan repairs the rest.
///
/// Each row holds the outermost added root that holds its file as its scan root, in the store.
/// A root that is a file is triaged whatever its extension. A root that is a folder is searched
/// recursively for [`AUDIO_EXTENSIONS`]. A file is read only when its size or modification time
/// differs from the stored row, or when the stored row holds a different analysis version. On
/// Windows a root takes its long path form before the walk. A
/// stored row goes only when the scan has proof that its file is gone, except a duplicate spelling
/// of a file that keeps one row. Rows under a root that gives `NotFound` stay, except the row at
/// the root path itself. The scan visits the files and collects the rows that can go. It then asks
/// each root once, writes each held unreadable row whose root still answers, and deletes the rest
/// in one transaction. A root that no longer answers keeps its rows and adds a skip.
///
/// One file that cannot be read gets an `unreadable` row, and one folder that cannot be opened is
/// a recorded skip. Either way the scan continues (SRS §4.3). A file or folder whose name is
/// not valid Unicode gets no row and a recorded skip. The scan returns an error only when
/// no root can be opened. Known limit: a mount or share below a root that goes away during the
/// visits can leave unreadable rows over good rows, and the next scan after it comes back repairs
/// them.
pub fn scan_roots(
    store: &Store,
    roots: &[PathBuf],
    progress: &mut dyn FnMut(ScanProgress),
    cancel: &AtomicBool,
) -> Result<ScanReport, TriageError> {
    scan_roots_with_hooks(
        store,
        roots,
        |path, stored| visit_with_cancel(path, stored, cancel),
        has_proof_gone,
        progress,
        cancel,
        |item| store.upsert_triage_item(item),
    )
}

/// The scan, with the per-path check supplied by the caller.
///
/// The seam exists so a test can make one path vanish between the walk and the read. The tests
/// call it, with no progress reports and no cancel flag.
#[cfg(test)]
fn scan_roots_with(
    store: &Store,
    roots: &[PathBuf],
    visit: impl Fn(&Path, Option<&TriageItem>) -> Visit,
) -> Result<ScanReport, TriageError> {
    let never = AtomicBool::new(false);
    let mut sink = |_: ScanProgress| {};
    scan_roots_with_hooks(
        store,
        roots,
        visit,
        has_proof_gone,
        &mut sink,
        &never,
        |item| store.upsert_triage_item(item),
    )
}

/// The scan, with the proof question and the held-row write supplied by the caller.
///
/// The proof seam exists so a test can take a root away during the candidate pass. The write
/// seam exists so a test can set the cancel flag inside a held write. Nothing but
/// [`scan_roots_with`] and the tests calls it.
fn scan_roots_with_hooks(
    store: &Store,
    roots: &[PathBuf],
    visit: impl Fn(&Path, Option<&TriageItem>) -> Visit,
    proof: impl Fn(&Path) -> bool,
    progress: &mut dyn FnMut(ScanProgress),
    cancel: &AtomicBool,
    write_held: impl Fn(&TriageItem) -> Result<(), StoreError>,
) -> Result<ScanReport, TriageError> {
    // Each root takes its long path form before the walk. A short name and its long name then
    // collect the same file paths and share one row. A root that does not answer keeps its
    // spelling, so the walk reports it as a skip with the path the caller wrote.
    let roots: Vec<PathBuf> = roots.iter().map(|root| long_path_form(root)).collect();
    let collected = collect_files(&roots, progress, cancel)?;
    let stored = store.triage_items()?;
    // One path key serves the stored lookup, `present`, and both prefix checks. On Windows the
    // key ignores case and separator style. On every platform it compares by component, so a key
    // for `C:\Music` never covers `C:\Music2`. The stored path string stays as it is for storage
    // and for opening.
    let stored_by_path: HashMap<Vec<String>, &TriageItem> = stored
        .iter()
        .map(|item| (path_key(Path::new(&item.path)), item))
        .collect();
    let root_keys: Vec<Vec<String>> = roots.iter().map(|root| path_key(root)).collect();

    let mut report = ScanReport {
        skipped_paths: collected.skipped,
        cancelled: collected.cancelled,
        ..ScanReport::default()
    };
    if collected.cancelled {
        return Ok(report);
    }
    let total = collected.files.len();
    // `present` maps a path key to the one stored spelling that stays for it. A path the scan
    // read, found unchanged, or holds as unreadable has a winner. A path that returned `Gone`
    // has none, so the candidate pass below applies the proof rule to its row.
    let mut present: HashMap<Vec<String>, String> = HashMap::new();
    let mut visited: HashSet<Vec<String>> = HashSet::new();
    let mut held: Vec<TriageItem> = Vec::new();
    let mut done = 0usize;
    let mut last_report = Instant::now();
    let mut last_done_reported = 0usize;
    for path in &collected.files {
        if cancel.load(Ordering::Relaxed) {
            report.cancelled = true;
            return Ok(report);
        }
        let key = path_key(path);
        if !visited.insert(key.clone()) {
            done += 1;
            if progress_due(done, last_report.elapsed()) {
                progress(ScanProgress::Visiting { done, total });
                last_done_reported = done;
                last_report = Instant::now();
            }
            continue;
        }
        let stored_item = stored_by_path.get(&key).copied();
        let effective_root = effective_scan_root(path, &key, &roots, &root_keys, stored_item);
        match visit(path, stored_item) {
            Visit::Gone => {}
            Visit::Cancelled => {
                report.cancelled = true;
                return Ok(report);
            }
            Visit::Unchanged => {
                if let Some(existing) = stored_item {
                    if existing.scan_root.as_deref() != Some(effective_root.as_str()) {
                        let mut updated = existing.clone();
                        updated.scan_root = Some(effective_root.clone());
                        store.upsert_triage_item(&updated)?;
                    }
                }
                let winner = stored_item
                    .map(|item| item.path.clone())
                    .unwrap_or_else(|| path.to_string_lossy().into_owned());
                present.insert(key, winner);
                report.skipped += 1;
            }
            Visit::Row(mut item) => {
                item.scan_root = Some(effective_root);
                if item.verdict == Verdict::Unreadable {
                    // Hold the row until the one root check after the candidate pass. A drive
                    // that went away can fail every call without `NotFound`, so the row alone
                    // proves nothing about the file. The root check decides whether the row is
                    // written. The key and the spelling go into `present` at once, so the
                    // candidate pass sees the file as present.
                    present.insert(key, item.path.clone());
                    held.push(*item);
                } else {
                    let winner = item.path.clone();
                    store.upsert_triage_item(&item)?;
                    present.insert(key, winner);
                    report.scanned += 1;
                }
            }
        }
        done += 1;
        if progress_due(done, last_report.elapsed()) {
            progress(ScanProgress::Visiting { done, total });
            last_done_reported = done;
            last_report = Instant::now();
        }
    }
    if last_done_reported != total || total == 0 {
        progress(ScanProgress::Visiting { done: total, total });
    }
    if cancel.load(Ordering::Relaxed) {
        report.cancelled = true;
        return Ok(report);
    }

    // A skip that is not `NotFound` holds back the rows at and under its path. The scan does not
    // ask again whether the path is a folder, because the same failure that made the skip also
    // fails that question (N1, task 56). A skip that is `NotFound` holds back only the rows
    // strictly under its path. An unplugged drive and a deleted folder look the same, so a stale
    // row stays and costs less than a lost library. Only the row at the missing path itself can
    // go, and the proof rule below decides for it. A name that is not valid Unicode holds back
    // no row. The scan saw that file. The proof rule below decides an old row under it. A lossy
    // row goes away unless a real file has that name.
    let protected: Vec<Vec<String>> = report
        .skipped_paths
        .iter()
        .filter(|skip| !skip.not_found)
        .map(|skip| path_key(&skip.path))
        .filter(|key| !collected.invalid_names.contains(key))
        .collect();
    let missing: Vec<Vec<String>> = report
        .skipped_paths
        .iter()
        .filter(|skip| skip.not_found)
        .map(|skip| path_key(&skip.path))
        .collect();
    // Collect every row that goes first. No row goes in this pass. The deletion runs after the
    // root check below, in one transaction.
    let mut to_remove: Vec<String> = Vec::new();
    let mut duplicates: Vec<String> = Vec::new();
    for item in &stored {
        if cancel.load(Ordering::Relaxed) {
            report.cancelled = true;
            return Ok(report);
        }
        let path = Path::new(&item.path);
        let key = path_key(path);
        if let Some(winner) = present.get(&key) {
            if winner == &item.path {
                continue;
            }
            // Another spelling of this file won the row. Exactly one row stays for the file, so
            // this duplicate goes even though the file itself still exists. The duplicate list
            // keeps its own dead root rule below, because this branch asks for no proof.
            duplicates.push(item.path.clone());
            continue;
        }
        if protected.iter().any(|prefix| key_starts_with(&key, prefix)) {
            continue;
        }
        if missing
            .iter()
            .any(|prefix| key != *prefix && key_starts_with(&key, prefix))
        {
            continue;
        }
        if !root_keys.iter().any(|root| key_starts_with(&key, root)) {
            continue;
        }
        // One rule for every row that is about to go. The row goes only when the path gives
        // `NotFound` and no entry stands at the path. Any other answer keeps the row.
        if proof(path) {
            to_remove.push(item.path.clone());
        }
    }

    // A cancel that landed in the candidate pass stops here, before the root check and the
    // held writes. The report counts hold only what the visits wrote.
    if cancel.load(Ordering::Relaxed) {
        report.cancelled = true;
        return Ok(report);
    }

    // Ask each root once, after the candidate pass. This check is the last question before the
    // store changes. A root that went away during the candidate pass (or at any earlier point)
    // answers here with an error, and its candidates drop below. A root that no longer answers
    // gains a skip. This check also covers a root whose walk returned an error, because it does
    // not rely on what the walk recorded. A skip the walk already recorded for the root stays
    // the only skip for that root.
    let mut dead_roots: Vec<Vec<String>> = Vec::new();
    for root in &roots {
        if let Err(source) = fs::metadata(root) {
            let root_key = path_key(root);
            dead_roots.push(root_key.clone());
            let already_skipped = report
                .skipped_paths
                .iter()
                .any(|skip| path_key(&skip.path) == root_key);
            if !already_skipped {
                let not_found = source.kind() == std::io::ErrorKind::NotFound;
                let error = TriageError::Io {
                    path: root.clone(),
                    source,
                };
                report.skipped_paths.push(ScanSkip {
                    path: root.clone(),
                    reason: error.to_string(),
                    not_found,
                });
            }
        }
    }

    // Write each held row only when no dead root stands at or above its path. A stored row under
    // a dead root survives, and a new path there gets no row. The skip for that root already
    // stands in the report. The counts move only for a row that was written.
    for item in held {
        if cancel.load(Ordering::Relaxed) {
            report.cancelled = true;
            return Ok(report);
        }
        let key = path_key(Path::new(&item.path));
        if dead_roots.iter().any(|root| key_starts_with(&key, root)) {
            continue;
        }
        write_held(&item)?;
        report.scanned += 1;
        report.unreadable += 1;
    }

    // A dead root keeps every duplicate candidate at or under it, equal keys included. The
    // duplicate asked for no proof, so a lost file root must not take the only row with it.
    // Proof candidates keep the stricter rule. A dead root keeps them only strictly under it.
    // The row at the root path itself still goes only with proof, as the candidate pass decided.
    if !dead_roots.is_empty() {
        duplicates.retain(|path| {
            let key = path_key(Path::new(path));
            !dead_roots.iter().any(|root| key_starts_with(&key, root))
        });
        to_remove.retain(|path| {
            let key = path_key(Path::new(path));
            !dead_roots
                .iter()
                .any(|root| key != *root && key_starts_with(&key, root))
        });
    }
    to_remove.extend(duplicates);

    if cancel.load(Ordering::Relaxed) {
        report.cancelled = true;
        return Ok(report);
    }
    store.delete_triage_items(&to_remove)?;
    report.removed = to_remove.len();

    Ok(report)
}

/// What a scan does with one collected path.
enum Visit {
    /// The path gave `NotFound` at the read. The removal pass still asks for proof before it
    /// drops the stored row, because a dangling link at the path is not proof either.
    Gone,
    /// The size and modification time match the stored row and its version is the current
    /// version, so the scan did not read the file.
    Unchanged,
    /// The scan read the file, or tried to, and this is its row.
    Row(Box<TriageItem>),
    /// The caller cancelled the scan in the middle of this file. No row stands for it.
    Cancelled,
}

/// Check one collected path against its stored row, then triage it.
///
/// One rule decides gone against unreadable inside this function. A `metadata` failure with kind
/// `NotFound` is gone. Any other `metadata` or read failure is also gone when
/// `symlink_metadata` gives `NotFound`, so no entry stands at the path. A file that was really
/// deleted has that shape. Its row goes in the removal pass, and no unreadable row stands behind
/// it. A dangling link also gives `NotFound` at `metadata`, so it is gone here, and the proof
/// rule in the removal pass keeps its row. Any other failure yields [`Visit::Row`] with
/// `unreadable` and the error text (SRS §4.3), so one bad file cannot stop the scan. That row
/// proves nothing on its own. A drive or a network share that goes away can fail both calls with
/// an error other than `NotFound`, for example a device that is not ready. The scan therefore
/// holds every unreadable row until the one root check after the candidate pass. That check is
/// the last question before the store changes. A root at or above the path that no longer
/// answers drops the held row, and the stored row under it survives.
#[cfg(test)]
fn visit(path: &Path, stored: Option<&TriageItem>) -> Visit {
    visit_counted(path, stored, &AtomicBool::new(false), None)
}

/// Check one collected path against its stored row, then triage it, unless `cancel` is set.
fn visit_with_cancel(path: &Path, stored: Option<&TriageItem>, cancel: &AtomicBool) -> Visit {
    visit_counted(path, stored, cancel, None)
}

/// Check one path, then triage it, unless `cancel` is set.
///
/// A `reads` counter counts each entry to the file read. The shortcut returns before the
/// counter moves, so an unchanged file counts no read. A failed `metadata` call also counts
/// no read, because no file opens on that path.
fn visit_counted(
    path: &Path,
    stored: Option<&TriageItem>,
    cancel: &AtomicBool,
    reads: Option<&AtomicUsize>,
) -> Visit {
    // A name that is not valid Unicode gets no row. The collect pass filters these paths.
    // This guard covers a rename between the collect pass and the visit. The candidate pass
    // then decides any old row by the proof rule.
    if path.to_str().is_none() {
        return Visit::Gone;
    }
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(source) => {
            let kind = source.kind();
            let absent = kind != std::io::ErrorKind::NotFound && path_is_absent(path);
            if is_gone(Some(kind), absent) {
                return Visit::Gone;
            }
            let error = TriageError::Io {
                path: path.to_path_buf(),
                source,
            };
            return Visit::Row(Box::new(unreadable_row(path, 0, 0, error)));
        }
    };
    let size_bytes = i64::try_from(metadata.len()).unwrap_or(i64::MAX);
    let modified_at = modified_at_nanos(&metadata);

    // An `unreadable` row never takes the shortcut. The file may be readable again with the same
    // size and time, so each scan reads it until a real verdict replaces the `unreadable` row.
    // A row with a different analysis version never takes the shortcut either. The analysis may
    // have changed under a file that did not change, and a newer version differs too.
    if let Some(existing) = stored {
        if existing.verdict != Verdict::Unreadable
            && existing.analysis_version == ANALYSIS_VERSION
            && existing.size_bytes == size_bytes
            && existing.modified_at == modified_at
        {
            return Visit::Unchanged;
        }
    }

    match triage_file_with(path, cancel, reads) {
        Ok(item) => {
            // A decode failure after the drive went away must not overwrite the good row. The
            // file holds no entry at this point, so it is gone, not unreadable.
            if item.verdict == Verdict::Unreadable && is_gone(None, path_is_absent(path)) {
                return Visit::Gone;
            }
            Visit::Row(Box::new(item))
        }
        Err(TriageError::Cancelled) => Visit::Cancelled,
        Err(TriageError::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => {
            Visit::Gone
        }
        Err(error) => {
            let kind = match &error {
                TriageError::Io { source, .. } => Some(source.kind()),
                TriageError::Store(_) | TriageError::Cancelled => None,
            };
            if is_gone(kind, path_is_absent(path)) {
                Visit::Gone
            } else {
                Visit::Row(Box::new(unreadable_row(
                    path,
                    size_bytes,
                    modified_at,
                    error,
                )))
            }
        }
    }
}

/// The row for a path that could not be read.
///
/// The row keeps the file in the store with an `unreadable` verdict and the reason (SRS §4.3). A
/// row with no size and no time is written again at each scan, which is right: the scan cannot
/// tell whether such a file changed.
fn unreadable_row(
    path: &Path,
    size_bytes: i64,
    modified_at: i64,
    error: TriageError,
) -> TriageItem {
    TriageItem {
        path: path.to_string_lossy().into_owned(),
        scan_root: None,
        size_bytes,
        modified_at,
        container: None,
        codec: None,
        bitrate_kbps: None,
        sample_rate_hz: None,
        bit_depth: None,
        duration_seconds: None,
        spectral_cutoff_hz: None,
        verdict: Verdict::Unreadable,
        reason: Some(reason_text(&error)),
        scanned_at: now_unix(),
        analysis_version: ANALYSIS_VERSION,
    }
}

/// The reason without the path, for a row that already names the path.
fn reason_text(error: &TriageError) -> String {
    match error {
        TriageError::Cancelled => "cancelled".to_string(),
        TriageError::Io { source, .. } => source.to_string(),
        TriageError::Store(error) => error.to_string(),
    }
}

/// The container and codec facts triage reads without decoding the audio.
struct SourceMetadata {
    container: Option<String>,
    codec: Option<String>,
    sample_rate_hz: Option<i64>,
    bit_depth: Option<i64>,
    /// `Some(true)` for a lossless codec, `Some(false)` for a lossy codec, `None` when unknown.
    lossless: Option<bool>,
}

/// Probe a file for its container, codec, sample rate, and bit depth.
///
/// The probe reads headers only. It returns `None` when the container is unknown or the file has no
/// audio track.
fn probe_source(path: &Path) -> Option<SourceMetadata> {
    let file = File::open(path).ok()?;
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(extension) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(extension);
    }
    let format = symphonia::default::get_probe()
        .probe(
            &hint,
            stream,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .ok()?;
    let container = format.format_info().short_name.to_string();
    let track = format.default_track(TrackType::Audio)?;
    let params = track.codec_params.as_ref()?.audio()?;

    Some(SourceMetadata {
        container: Some(container),
        codec: codec_name(params.codec).map(str::to_string),
        sample_rate_hz: params.sample_rate.map(i64::from),
        bit_depth: bit_depth(params),
        lossless: is_lossless(params.codec, path),
    })
}

/// The verdict for a source, given whether its container is lossless and its measured cutoff.
fn verdict_for(lossless: Option<bool>, cutoff_hz: Option<f64>) -> Verdict {
    let Some(cutoff) = cutoff_hz else {
        return Verdict::Unreadable;
    };
    if lossless == Some(true) {
        if cutoff < SUSPECT_LOSSLESS_CUTOFF_HZ {
            Verdict::SuspectLossless
        } else {
            Verdict::Lossless
        }
    } else if cutoff < HIGH_BITRATE_CUTOFF_HZ {
        Verdict::Restore
    } else {
        Verdict::LowBenefit
    }
}

/// The short name of a known codec id.
fn codec_name(id: AudioCodecId) -> Option<&'static str> {
    Some(match id {
        CODEC_ID_MP1 => "mp1",
        CODEC_ID_MP2 => "mp2",
        CODEC_ID_MP3 => "mp3",
        CODEC_ID_AAC => "aac",
        CODEC_ID_FLAC => "flac",
        CODEC_ID_ALAC => "alac",
        CODEC_ID_VORBIS => "vorbis",
        CODEC_ID_OPUS => "opus",
        CODEC_ID_AC3 => "ac3",
        CODEC_ID_EAC3 => "eac3",
        CODEC_ID_WAVPACK => "wavpack",
        CODEC_ID_MONKEYS_AUDIO => "ape",
        CODEC_ID_TRUEHD => "truehd",
        CODEC_ID_TTA => "tta",
        CODEC_ID_RALF => "ralf",
        _ if is_pcm(id) => "pcm",
        _ => return None,
    })
}

/// Whether a codec id is uncompressed PCM.
fn is_pcm(id: AudioCodecId) -> bool {
    id >= CODEC_ID_PCM_S32LE && id <= CODEC_ID_PCM_MULAW
}

/// Whether a codec id is lossless (`Some(true)`), lossy (`Some(false)`), or unknown (`None`).
fn codec_kind(id: AudioCodecId) -> Option<bool> {
    if is_pcm(id)
        || matches!(
            id,
            CODEC_ID_FLAC
                | CODEC_ID_ALAC
                | CODEC_ID_WAVPACK
                | CODEC_ID_MONKEYS_AUDIO
                | CODEC_ID_TRUEHD
                | CODEC_ID_TTA
                | CODEC_ID_RALF
        )
    {
        return Some(true);
    }
    if matches!(
        id,
        CODEC_ID_MP1 | CODEC_ID_MP2 | CODEC_ID_MP3 | CODEC_ID_AAC | CODEC_ID_VORBIS | CODEC_ID_OPUS
    ) {
        return Some(false);
    }
    None
}

/// Whether a codec is lossless (`Some(true)`), lossy (`Some(false)`), or unknown (`None`).
///
/// A codec outside the known sets falls back to the file extension. `.m4a` is ambiguous, so an
/// unknown `.m4a` codec counts as lossy.
fn is_lossless(id: AudioCodecId, path: &Path) -> Option<bool> {
    codec_kind(id).or_else(|| {
        match path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("flac" | "wav" | "aiff" | "aif") => Some(true),
            Some("mp3" | "m4a" | "ogg" | "opus" | "webm") => Some(false),
            _ => None,
        }
    })
}

/// The bit depth of a lossless source, when the container or the codec states it, or `None`.
///
/// Symphonia leaves `bits_per_sample` empty for an ordinary IEEE float WAV although the codec id is
/// F32 or F64, so the depth comes from the codec there. Symphonia also leaves it empty for ALAC,
/// whose magic cookie carries the depth. A lossy codec reports no depth: no container field holds a
/// recording depth for one, and a displayed depth would mislead.
fn bit_depth(params: &AudioCodecParameters) -> Option<i64> {
    if codec_kind(params.codec) == Some(false) {
        return None;
    }
    if let Some(bits) = params.bits_per_sample {
        return Some(i64::from(bits));
    }
    match params.codec {
        CODEC_ID_PCM_F32LE
        | CODEC_ID_PCM_F32BE
        | CODEC_ID_PCM_F32LE_PLANAR
        | CODEC_ID_PCM_F32BE_PLANAR => Some(32),
        CODEC_ID_PCM_F64LE
        | CODEC_ID_PCM_F64BE
        | CODEC_ID_PCM_F64LE_PLANAR
        | CODEC_ID_PCM_F64BE_PLANAR => Some(64),
        CODEC_ID_ALAC => alac_bit_depth(params.extra_data.as_deref()),
        _ => None,
    }
}

/// The ALAC bit depth from its magic cookie.
///
/// The cookie layout is `frame_length` (u32), `compatible_version` (u8), `bit_depth` (u8), `pb`
/// (u8), `mb` (u8), `kb` (u8), `num_channels` (u8), then the remaining fields. The depth is at byte
/// 5, in the range 1 to 32. Symphonia parses the cookie for the channels and the rate but does not
/// copy the depth into `bits_per_sample`.
fn alac_bit_depth(extra_data: Option<&[u8]>) -> Option<i64> {
    let bits = *extra_data?.get(5)?;
    (1..=32).contains(&bits).then(|| i64::from(bits))
}

/// The comparison key for a path, one entry per component.
///
/// On Windows each component is lowercased, so case and separator style do not matter. The
/// `components` iterator already treats both separators the same and drops a trailing separator.
/// On Linux each component stays exact. The key serves comparison only. Storage and opening keep
/// the path as the caller wrote it.
fn path_key(path: &Path) -> Vec<String> {
    path.components()
        .map(|component| component_key(component.as_os_str()))
        .collect()
}

/// One path component under the platform rule for [`path_key`].
#[cfg(windows)]
fn component_key(part: &std::ffi::OsStr) -> String {
    part.to_string_lossy().to_lowercase()
}

/// One path component under the platform rule for [`path_key`].
#[cfg(not(windows))]
fn component_key(part: &std::ffi::OsStr) -> String {
    part.to_string_lossy().into_owned()
}

/// The scan root one collected file takes from the roots of this scan.
///
/// The outermost root wins, so a file under two added folders takes the
/// wider folder in either order. A file root holds the file itself. It
/// loses to each folder root that holds the file. The first root stands
/// among roots of one depth, as the page root match did before the store
/// held the root.
fn scan_candidate_root(
    file_key: &[String],
    roots: &[PathBuf],
    root_keys: &[Vec<String>],
) -> Option<PathBuf> {
    let mut best: Option<(usize, PathBuf)> = None;
    for (root, root_key) in roots.iter().zip(root_keys) {
        if key_starts_with(file_key, root_key) {
            let depth = root_key.len();
            if best
                .as_ref()
                .is_none_or(|(best_depth, _)| depth < *best_depth)
            {
                best = Some((depth, root.clone()));
            }
        }
    }
    best.map(|(_, root)| root)
}

/// The root a row for `path` holds after this scan.
///
/// The outermost of the scan root and the stored root wins. A second scan
/// with a wider folder widens the row, with no second read of the file. A
/// scan with a narrower folder keeps the wider stored root. A stored root
/// that no longer holds the file counts for nothing.
fn effective_scan_root(
    path: &Path,
    file_key: &[String],
    roots: &[PathBuf],
    root_keys: &[Vec<String>],
    stored: Option<&TriageItem>,
) -> String {
    let scan_root =
        scan_candidate_root(file_key, roots, root_keys).unwrap_or_else(|| path.to_path_buf());
    let scan_key = path_key(&scan_root);
    if let Some(existing) = stored.and_then(|item| item.scan_root.as_deref()) {
        let existing_key = path_key(Path::new(existing));
        if key_starts_with(file_key, &existing_key) && existing_key.len() < scan_key.len() {
            return existing.to_string();
        }
    }
    scan_root.to_string_lossy().into_owned()
}

/// Whether `key` starts with every component of `prefix`.
///
/// The test compares whole components, so a key for `Music` never covers a key for `Music2`.
fn key_starts_with(key: &[String], prefix: &[String]) -> bool {
    key.len() >= prefix.len() && key[..prefix.len()] == prefix[..]
}

/// Whether no entry stands at the path.
///
/// `symlink_metadata` looks at the entry itself and does not follow a link. It gives `NotFound`
/// only when no entry stands at the path. A dangling link still stands there, so it is not absent.
fn path_is_absent(path: &Path) -> bool {
    fs::symlink_metadata(path).is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
}

/// Whether one failed read counts as gone, not unreadable.
///
/// Gone needs one of two answers. The error kind is `NotFound`, or no entry stands at the path,
/// which the caller passes as `absent` from [`path_is_absent`]. A decode failure carries no
/// metadata kind, so its caller passes `None` and only `absent` decides. Callers keep the
/// `path_is_absent` call lazy where the kind alone already decides, so no call asks the file
/// system more often than the branches asked before.
fn is_gone(kind: Option<std::io::ErrorKind>, absent: bool) -> bool {
    kind == Some(std::io::ErrorKind::NotFound) || absent
}

/// Whether the path proves that its file is gone.
///
/// The proof needs two answers. `metadata` must give `NotFound`, and `symlink_metadata` must give
/// `NotFound` as well. A dangling link fails the first call and passes the second one, so a link
/// is never proof. Any other answer also keeps the row.
fn has_proof_gone(path: &Path) -> bool {
    match fs::metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            match fs::symlink_metadata(path) {
                Err(link_error) => link_error.kind() == std::io::ErrorKind::NotFound,
                Ok(_) => false,
            }
        }
        _ => false,
    }
}

/// The long path form of a root, on Windows.
///
/// `GetLongPathNameW` expands an 8.3 short name in each component to its long name and touches no
/// other part of the path. It does not resolve links or mapped drives, so the path the user sees
/// stays the path the scan walks. The workspace holds no Windows API crate, and this call needs
/// none. It links from `kernel32` through one extern block. A path the call cannot expand keeps
/// its spelling. A root that does not answer has that shape, so the walk reports the skip with
/// the spelling the caller wrote.
#[cfg(windows)]
fn long_path_form(path: &Path) -> PathBuf {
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

/// The long path form of a root, off Windows: the path as written.
#[cfg(not(windows))]
fn long_path_form(path: &Path) -> PathBuf {
    path.to_path_buf()
}

/// Whether a path has one of the extensions a folder walk searches for.
fn has_audio_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|extension| {
            AUDIO_EXTENSIONS
                .iter()
                .any(|known| known.eq_ignore_ascii_case(extension))
        })
}

/// The files a scan collected, and the paths it could not open.
struct Collected {
    files: Vec<PathBuf>,
    skipped: Vec<ScanSkip>,
    /// Path keys of names that are not valid Unicode. Their skips hold back no row.
    invalid_names: Vec<Vec<String>>,
    /// Whether the caller cancelled the walk. The file list is partial then.
    cancelled: bool,
}

/// Record one root whose name is not valid Unicode. The root opens no file and holds no row.
/// A sole such root fails the collect pass, like a root that does not answer.
fn invalid_root_failure(
    root: &Path,
    skipped: &mut Vec<ScanSkip>,
    invalid_names: &mut Vec<Vec<String>>,
    first_failure: &mut Option<TriageError>,
) {
    skipped.push(invalid_unicode_skip(root));
    invalid_names.push(path_key(root));
    first_failure.get_or_insert_with(|| TriageError::Io {
        path: root.to_path_buf(),
        source: std::io::Error::new(std::io::ErrorKind::InvalidData, INVALID_NAME_REASON),
    });
}

/// Collect the files under `roots`, deduplicated and sorted.
///
/// A root that cannot be opened is recorded in `skipped`, and the walk continues with the other
/// roots. An error comes back only when no root can be opened. A set `cancel` flag stops the
/// walk at the next root or entry and marks the result cancelled. Progress reports the found
/// count at the first file, then by count or elapsed time, and once at the end.
fn collect_files(
    roots: &[PathBuf],
    progress: &mut dyn FnMut(ScanProgress),
    cancel: &AtomicBool,
) -> Result<Collected, TriageError> {
    let mut files = Vec::new();
    let mut skipped = Vec::new();
    let mut invalid_names: Vec<Vec<String>> = Vec::new();
    let mut seen = HashSet::new();
    let mut opened = 0usize;
    let mut first_failure: Option<TriageError> = None;
    let mut cancelled = false;
    let mut state = ProgressState::new();
    for root in roots {
        if cancel.load(Ordering::Relaxed) {
            cancelled = true;
            break;
        }
        match fs::metadata(root) {
            Ok(metadata) if metadata.is_file() => {
                if root.to_str().is_none() {
                    invalid_root_failure(
                        root,
                        &mut skipped,
                        &mut invalid_names,
                        &mut first_failure,
                    );
                } else {
                    opened += 1;
                    if seen.insert(root.clone()) {
                        files.push(root.clone());
                        let elapsed = state.last_report.elapsed();
                        state.maybe_report_found(files.len(), elapsed, progress);
                    }
                }
            }
            Ok(metadata) if metadata.is_dir() => {
                if root.to_str().is_none() {
                    invalid_root_failure(
                        root,
                        &mut skipped,
                        &mut invalid_names,
                        &mut first_failure,
                    );
                } else {
                    match walk(
                        root,
                        &mut files,
                        &mut seen,
                        &mut skipped,
                        progress,
                        cancel,
                        &mut state,
                    ) {
                        Ok(walk_invalid_names) => {
                            invalid_names.extend(walk_invalid_names);
                            opened += 1;
                        }
                        Err(error) => {
                            first_failure.get_or_insert(error);
                        }
                    }
                    if cancel.load(Ordering::Relaxed) {
                        cancelled = true;
                        break;
                    }
                }
            }
            // A reachable path that is neither a file nor a folder holds no audio.
            Ok(_) => opened += 1,
            Err(source) => {
                let not_found = source.kind() == std::io::ErrorKind::NotFound;
                let error = TriageError::Io {
                    path: root.clone(),
                    source,
                };
                skipped.push(ScanSkip {
                    path: root.clone(),
                    reason: error.to_string(),
                    not_found,
                });
                first_failure.get_or_insert(error);
            }
        }
    }
    if cancelled {
        return Ok(Collected {
            files,
            invalid_names,
            skipped,
            cancelled: true,
        });
    }
    if opened == 0 && !roots.is_empty() {
        return Err(first_failure.expect("an unopened root states its error"));
    }
    files.sort();
    if state.last_found != Some(files.len()) {
        progress(ScanProgress::Found(files.len()));
    }
    if cancel.load(Ordering::Relaxed) {
        return Ok(Collected {
            files,
            invalid_names,
            skipped,
            cancelled: true,
        });
    }
    Ok(Collected {
        files,
        invalid_names,
        skipped,
        cancelled: false,
    })
}

/// Recursively collect the audio files under `dir`.
///
/// A folder that cannot be opened is one recorded skip: this function records it and returns the
/// error, so the caller decides whether the failure is fatal. A subfolder that cannot be opened is
/// recorded too, and the walk continues with the other entries. The return holds the path
/// keys of the invalid names in this subtree.
fn walk(
    dir: &Path,
    files: &mut Vec<PathBuf>,
    seen: &mut HashSet<PathBuf>,
    skipped: &mut Vec<ScanSkip>,
    progress: &mut dyn FnMut(ScanProgress),
    cancel: &AtomicBool,
    state: &mut ProgressState,
) -> Result<Vec<Vec<String>>, TriageError> {
    let mut invalid_names: Vec<Vec<String>> = Vec::new();
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(source) => {
            let not_found = source.kind() == std::io::ErrorKind::NotFound;
            let error = TriageError::Io {
                path: dir.to_path_buf(),
                source,
            };
            skipped.push(ScanSkip {
                path: dir.to_path_buf(),
                reason: error.to_string(),
                not_found,
            });
            return Err(error);
        }
    };
    for entry in entries {
        if cancel.load(Ordering::Relaxed) {
            return Ok(invalid_names);
        }
        let entry = match entry {
            Ok(entry) => entry,
            Err(source) => {
                let not_found = source.kind() == std::io::ErrorKind::NotFound;
                let error = TriageError::Io {
                    path: dir.to_path_buf(),
                    source,
                };
                skipped.push(ScanSkip {
                    path: dir.to_path_buf(),
                    reason: error.to_string(),
                    not_found,
                });
                continue;
            }
        };
        let path = entry.path();
        // `file_type` answers from the directory entry on the file systems that report a type
        // there. It needs no `stat` call, so it still tells a folder from a file when a parent
        // folder refuses every `stat`. One `metadata` call then decides the rest. `Path::is_dir`
        // and `Path::is_file` answer `false` to every error, which drops a file the process may
        // not `stat` without a row and without a skip, and lets the removal pass delete its stored
        // row (B1).
        let entry_is_dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
        if path.to_str().is_none() {
            // A folder with an invalid name holds no reachable valid path. A file with an
            // invalid name stores no row. Both report here and the walk goes on. A file with
            // no audio extension makes no row in any case, so it passes in silence.
            if entry_is_dir || has_audio_extension(&path) {
                skipped.push(invalid_unicode_skip(&path));
                invalid_names.push(path_key(&path));
            }
            continue;
        }
        match fs::metadata(&path) {
            Ok(metadata) if metadata.is_dir() => {
                // A subfolder that cannot be opened is one recorded skip. The walk continues.
                if let Ok(child_keys) = walk(&path, files, seen, skipped, progress, cancel, state) {
                    invalid_names.extend(child_keys);
                }
            }
            Ok(metadata) if metadata.is_file() => {
                if has_audio_extension(&path) && seen.insert(path.clone()) {
                    files.push(path);
                    let elapsed = state.last_report.elapsed();
                    state.maybe_report_found(files.len(), elapsed, progress);
                }
            }
            // A reachable path that is neither a file nor a folder holds no audio.
            Ok(_) => {}
            // A path that is gone between the listing and the `metadata` is not a failure. A
            // dangling link is still an entry, so it gets a skip that keeps its row and shows the
            // link in the report. Only an entry that no call can see is gone.
            Err(source) if source.kind() == std::io::ErrorKind::NotFound => {
                if fs::symlink_metadata(&path)
                    .is_ok_and(|metadata| metadata.file_type().is_symlink())
                {
                    let error = TriageError::Io {
                        path: path.clone(),
                        source,
                    };
                    skipped.push(ScanSkip {
                        path,
                        reason: error.to_string(),
                        not_found: false,
                    });
                }
            }
            Err(source) => {
                let not_found = source.kind() == std::io::ErrorKind::NotFound;
                let error = TriageError::Io {
                    path: path.clone(),
                    source,
                };
                if entry_is_dir {
                    // The entry is a folder. It gets the skip and no row of its own. The skip
                    // holds back the rows under it until a scan can stat it again.
                    skipped.push(ScanSkip {
                        path,
                        reason: error.to_string(),
                        not_found,
                    });
                } else if has_audio_extension(&path) {
                    // `visit` cannot `stat` it either, so it writes the `unreadable` row with
                    // size 0 and time 0. Collecting the path also keeps the row it already has.
                    // The skip holds back the rows under the path until a scan can stat it.
                    skipped.push(ScanSkip {
                        path: path.clone(),
                        reason: error.to_string(),
                        not_found,
                    });
                    if seen.insert(path.clone()) {
                        files.push(path);
                        let elapsed = state.last_report.elapsed();
                        state.maybe_report_found(files.len(), elapsed, progress);
                    }
                } else {
                    skipped.push(ScanSkip {
                        path,
                        reason: error.to_string(),
                        not_found,
                    });
                }
            }
        }
        // One tick per entry visits the timer even when the entry held no audio file.
        // The time rule alone gates this call, so the count rule cannot repeat the
        // report a push just made at the same count.
        let elapsed = state.last_report.elapsed();
        if elapsed >= PROGRESS_INTERVAL {
            state.maybe_report_found(files.len(), elapsed, progress);
        }
    }
    Ok(invalid_names)
}

/// The duration of decoded audio in seconds.
fn duration_seconds(audio: &crate::decode::AudioBuffer) -> Option<f64> {
    let rate = audio.sample_rate();
    if rate == 0 {
        return None;
    }
    Some(audio.frames() as f64 / f64::from(rate))
}

/// The average bitrate in kb/s, from the file size and the decoded duration.
///
/// This is the average rate of the whole file. Tags and cover art are part of the file, so they
/// raise it, and a large cover can raise it a lot. It is not the encoded audio rate. It is the only
/// rate available for every codec.
fn bitrate_kbps(size_bytes: i64, duration_seconds: Option<f64>) -> Option<i64> {
    let duration = duration_seconds?;
    if duration <= 0.0 {
        return None;
    }
    Some(((size_bytes as f64 * 8.0) / duration / 1000.0).round() as i64)
}

/// The nanoseconds since the Unix epoch.
///
/// Nanoseconds keep a fast same-size edit visible. Whole seconds would round two nearby edits to
/// the same value and hide the change. Store schema version 2 holds this value.
fn modified_at_nanos(metadata: &fs::Metadata) -> i64 {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .and_then(|elapsed| i64::try_from(elapsed.as_nanos()).ok())
        .unwrap_or_default()
}

/// The whole seconds since the Unix epoch, now.
fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lossy_source_uses_the_high_bitrate_threshold() {
        assert_eq!(verdict_for(Some(false), Some(16_000.0)), Verdict::Restore);
        assert_eq!(
            verdict_for(Some(false), Some(HIGH_BITRATE_CUTOFF_HZ)),
            Verdict::LowBenefit
        );
        assert_eq!(
            verdict_for(Some(false), Some(HIGH_BITRATE_CUTOFF_HZ - 1.0)),
            Verdict::Restore
        );
        assert_eq!(verdict_for(None, Some(16_000.0)), Verdict::Restore);
    }

    #[test]
    fn a_lossless_container_uses_the_suspect_threshold() {
        assert_eq!(
            verdict_for(Some(true), Some(16_000.0)),
            Verdict::SuspectLossless
        );
        assert_eq!(
            verdict_for(Some(true), Some(SUSPECT_LOSSLESS_CUTOFF_HZ)),
            Verdict::Lossless
        );
    }

    #[test]
    fn a_missing_cutoff_is_unreadable() {
        assert_eq!(verdict_for(Some(false), None), Verdict::Unreadable);
    }

    #[test]
    fn the_walk_searches_only_the_listed_extensions() {
        for name in [
            "song.mp3",
            "song.M4A",
            "song.wav",
            "song.aiff",
            "song.aif",
            "song.flac",
            "song.opus",
            "song.ogg",
            "song.webm",
        ] {
            assert!(has_audio_extension(Path::new(name)), "{name}");
        }
        for name in ["song.txt", "song.jpg", "song", "song.mp4"] {
            assert!(!has_audio_extension(Path::new(name)), "{name}");
        }
    }

    #[test]
    fn triage_reports_a_missing_file_with_a_named_error() {
        let error = triage_file(Path::new("does-not-exist.mp3")).expect_err("a missing file");
        assert!(error.to_string().contains("does-not-exist.mp3"));
    }

    #[test]
    fn triage_skips_a_gone_file_not_stores_it() {
        assert!(matches!(
            visit(Path::new("does-not-exist.mp3"), None),
            Visit::Gone
        ));
    }

    /// A temporary folder that removes itself on drop.
    ///
    /// Tests declare this guard before the store. The store drops first and closes its
    /// database, then this guard drops and removes the folder. An explicit removal during
    /// a test can still fail on Windows while the database stands open. It stays harmless.
    /// A failed removal on drop stays silent, so it never hides a test failure.
    struct TestDir(PathBuf);

    impl std::ops::Deref for TestDir {
        type Target = PathBuf;

        fn deref(&self) -> &PathBuf {
            &self.0
        }
    }

    impl AsRef<Path> for TestDir {
        fn as_ref(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            // A just-closed database can hold its file lock for a moment on
            // Windows. Retry briefly. A removal that still fails stays silent,
            // so it never hides a test failure.
            for _ in 0..20 {
                if fs::remove_dir_all(&self.0).is_ok() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
        }
    }

    /// A temporary folder that the test removes when it ends.
    ///
    /// The folder has the long path form. The scan stores paths in that form, so a helper that
    /// returns a short temp path makes a lookup miss the stored row on a short temp root.
    fn temp_dir(tag: &str) -> TestDir {
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::time::{SystemTime, UNIX_EPOCH};

        static COUNTER: AtomicU64 = AtomicU64::new(0);

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or_default();
        let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = long_path_form(&std::env::temp_dir()).join(format!(
            "melomae-triage-{tag}-{}-{nanos}-{sequence}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create the temporary folder");
        TestDir(path)
    }

    /// Write a short tone WAV that triage decodes to a real verdict.
    fn write_tone_wav(path: &Path) {
        let rate = 44_100u32;
        let frames = 17_640usize;
        let data_len = (frames * 2) as u32;
        let mut out = Vec::with_capacity(44 + frames * 2);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_len).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&rate.to_le_bytes());
        out.extend_from_slice(&(rate * 2).to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_len.to_le_bytes());
        for n in 0..frames {
            let t = f64::from(n as u32) / f64::from(rate);
            let sample = (0.2 * (2.0 * std::f64::consts::PI * 440.0 * t).sin() * 32767.0) as i16;
            out.extend_from_slice(&sample.to_le_bytes());
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create the folder");
        }
        fs::write(path, out).expect("write the tone WAV");
    }

    /// A root over the classic Windows path limit.
    ///
    /// `GetLongPathNameW` gets the path as written. Over the limit it cannot
    /// answer, so `long_path_form` keeps the spelling, and the walk still
    /// finds the file through the standard library.
    #[cfg(windows)]
    #[test]
    fn a_root_over_the_windows_path_limit_keeps_its_spelling_and_scans() {
        let base = temp_dir("longroot");
        let mut deep = base.clone();
        let mut step = 0;
        while deep.to_string_lossy().len() < 300 {
            step += 1;
            deep.push(format!("segment-{step}-{}", "x".repeat(28)));
        }
        write_tone_wav(&deep.join("song.wav"));
        assert!(deep.to_string_lossy().len() > 300, "the root is long");

        assert_eq!(
            long_path_form(&deep),
            deep,
            "over the limit the helper keeps the written spelling"
        );

        let store = Store::open(base.join("rows.db")).expect("open the store");
        let report = scan_roots(
            &store,
            &[deep.clone()],
            &mut |_| {},
            &AtomicBool::new(false),
        )
        .expect("the scan runs over the long root");
        assert!(report.skipped_paths.is_empty(), "{report:?}");
        assert_eq!(store.triage_items().expect("read the rows").len(), 1);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn a_root_renamed_at_the_first_visit_keeps_its_rows() {
        let dir = temp_dir("rootvanishfirst");
        let drive = dir.join("a-drive");
        let other = dir.join("b-drive");
        write_tone_wav(&drive.join("one.wav"));
        write_tone_wav(&drive.join("sub").join("two.wav"));
        write_tone_wav(&other.join("ok.wav"));
        write_tone_wav(&other.join("deleted.wav"));
        let store = Store::open(dir.join("rows.db")).expect("open the store");
        let roots = vec![drive.clone(), other.clone()];

        let first = scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false))
            .expect("the first scan stores the rows");
        assert_eq!(first.scanned, 4);
        let one = drive.join("one.wav");
        let two = drive.join("sub").join("two.wav");
        let one_before = store
            .triage_item(&one.to_string_lossy())
            .expect("read the row")
            .expect("the first file has a row");
        assert_ne!(one_before.verdict, Verdict::Unreadable);
        assert!(one_before.spectral_cutoff_hz.is_some());
        let two_before = store
            .triage_item(&two.to_string_lossy())
            .expect("read the row")
            .expect("the second file has a row");
        let deleted = other.join("deleted.wav");
        let moved = dir.join("a-drive-moved");

        use std::cell::Cell;
        let renamed = Cell::new(false);
        let second = scan_roots_with(&store, &roots, |path, stored| {
            if !renamed.get() {
                renamed.set(true);
                assert!(
                    path.starts_with(&drive),
                    "the first visit is under the first root: {}",
                    path.display()
                );
                fs::rename(&drive, &moved).expect("rename the root at the first visit");
                fs::remove_file(&deleted).expect("delete the other file");
            }
            visit(path, stored)
        })
        .expect("the second scan");

        assert_eq!(
            second.removed, 1,
            "only the really deleted file under the answering root loses its row"
        );
        assert_eq!(
            second.unreadable, 0,
            "an absent path is not an unreadable file"
        );
        assert_eq!(
            second.skipped_paths.len(),
            1,
            "one skip reports the vanished root: {:?}",
            second.skipped_paths
        );
        assert_eq!(second.skipped_paths[0].path, drive);
        assert!(second.skipped_paths[0].not_found);
        assert_eq!(
            store
                .triage_item(&one.to_string_lossy())
                .expect("read the row"),
            Some(one_before),
            "the good row survives the root that went away"
        );
        assert_eq!(
            store
                .triage_item(&two.to_string_lossy())
                .expect("read the row"),
            Some(two_before),
            "the good row under the subfolder survives too"
        );
        assert!(
            store
                .triage_item(&deleted.to_string_lossy())
                .expect("read the row")
                .is_none(),
            "the really deleted file loses its row"
        );
        assert!(moved.join("one.wav").exists(), "the rename really happened");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_root_renamed_after_the_last_visit_is_reported_once() {
        let dir = temp_dir("rootvanishlast");
        let drive = dir.join("a-drive");
        let other = dir.join("b-drive");
        write_tone_wav(&drive.join("one.wav"));
        write_tone_wav(&other.join("ok.wav"));
        let store = Store::open(dir.join("rows.db")).expect("open the store");
        let roots = vec![drive.clone(), other.clone()];

        let first = scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false))
            .expect("the first scan stores the rows");
        assert_eq!(first.scanned, 2);
        let one = drive.join("one.wav");
        let one_before = store
            .triage_item(&one.to_string_lossy())
            .expect("read the row")
            .expect("the file has a row");
        let moved = dir.join("a-drive-moved");

        use std::cell::Cell;
        let visits = Cell::new(0usize);
        let second = scan_roots_with(&store, &roots, |path, stored| {
            let result = visit(path, stored);
            let count = visits.get() + 1;
            visits.set(count);
            if count == 2 {
                fs::rename(&drive, &moved).expect("rename the root after the last visit");
            }
            result
        })
        .expect("the second scan");

        assert_eq!(second.removed, 0, "no file is gone, so no row goes");
        assert_eq!(
            second.skipped_paths.len(),
            1,
            "one skip reports the root that stopped answering: {:?}",
            second.skipped_paths
        );
        assert_eq!(second.skipped_paths[0].path, drive);
        assert!(second.skipped_paths[0].not_found);
        assert_eq!(
            store
                .triage_item(&one.to_string_lossy())
                .expect("read the row"),
            Some(one_before),
            "the row under the vanished root stays"
        );
        assert!(moved.join("one.wav").exists(), "the rename really happened");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_deleted_between_the_listing_and_the_visit_leaves_no_unreadable_row() {
        let dir = temp_dir("deletedatvisit");
        let keep = dir.join("keep.wav");
        let gone = dir.join("gone.wav");
        write_tone_wav(&keep);
        write_tone_wav(&gone);
        let store = Store::open(dir.join("rows.db")).expect("open the store");
        let roots = vec![dir.clone()];

        let first = scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false))
            .expect("the first scan stores the rows");
        assert_eq!(first.scanned, 2);
        let keep_before = store
            .triage_item(&keep.to_string_lossy())
            .expect("read the row")
            .expect("the kept file has a row");

        let second = scan_roots_with(&store, &roots, |path, stored| {
            if path == gone {
                fs::remove_file(path).expect("delete the file before its visit reads it");
            }
            visit(path, stored)
        })
        .expect("the second scan");

        assert_eq!(
            second.removed, 1,
            "the deleted file loses its row in this scan"
        );
        assert_eq!(
            second.unreadable, 0,
            "a deleted file gets no unreadable row"
        );
        assert!(
            store
                .triage_item(&gone.to_string_lossy())
                .expect("read the row")
                .is_none(),
            "no row stands behind for the deleted file"
        );
        assert_eq!(
            store
                .triage_item(&keep.to_string_lossy())
                .expect("read the row"),
            Some(keep_before),
            "the kept file keeps its good row"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// An unreadable visit for a path, as a drive that stops answering can produce it.
    fn device_not_ready_visit(path: &Path) -> Visit {
        let source = std::io::Error::other("device not ready");
        let error = TriageError::Io {
            path: path.to_path_buf(),
            source,
        };
        Visit::Row(Box::new(unreadable_row(path, 0, 0, error)))
    }

    #[test]
    fn an_unreadable_row_waits_for_the_root_check_and_the_good_row_survives() {
        let dir = temp_dir("heldgood");
        let drive = dir.join("a-drive");
        let target = drive.join("target.wav");
        write_tone_wav(&target);
        write_tone_wav(&drive.join("keep.wav"));
        let store = Store::open(dir.join("rows.db")).expect("open the store");
        let roots = vec![drive.clone()];

        let first = scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false))
            .expect("the first scan stores the rows");
        assert_eq!(first.scanned, 2);
        let before = store
            .triage_item(&target.to_string_lossy())
            .expect("read the row")
            .expect("the target has a row");
        assert_ne!(before.verdict, Verdict::Unreadable);
        let moved = dir.join("a-drive-moved");

        let second = scan_roots_with(&store, &roots, |path, stored| {
            if path == target {
                fs::rename(&drive, &moved).expect("take the root away");
                return device_not_ready_visit(path);
            }
            visit(path, stored)
        })
        .expect("the second scan");

        assert_eq!(
            store
                .triage_item(&target.to_string_lossy())
                .expect("read the row"),
            Some(before),
            "the good row survives a root that stopped answering"
        );
        assert_eq!(
            second.scanned, 0,
            "a held row that was not written is not counted"
        );
        assert_eq!(
            second.unreadable, 0,
            "a held row that was not written is not counted"
        );
        assert_eq!(second.removed, 0);
        assert_eq!(
            second.skipped_paths.len(),
            1,
            "one skip reports the root: {:?}",
            second.skipped_paths
        );
        assert_eq!(second.skipped_paths[0].path, drive);
        assert!(
            moved.join("target.wav").exists(),
            "the rename really happened"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_new_unreadable_path_under_a_gone_root_gets_no_row() {
        let dir = temp_dir("heldnew");
        let drive = dir.join("a-drive");
        let keep = drive.join("keep.wav");
        write_tone_wav(&keep);
        let store = Store::open(dir.join("rows.db")).expect("open the store");
        let roots = vec![drive.clone()];

        let first = scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false))
            .expect("the first scan stores the row");
        assert_eq!(first.scanned, 1);
        let fresh = drive.join("new.wav");
        write_tone_wav(&fresh);
        let moved = dir.join("a-drive-moved");

        let second = scan_roots_with(&store, &roots, |path, stored| {
            if path == fresh {
                fs::rename(&drive, &moved).expect("take the root away");
                return device_not_ready_visit(path);
            }
            visit(path, stored)
        })
        .expect("the second scan");

        assert!(
            store
                .triage_item(&fresh.to_string_lossy())
                .expect("read the row")
                .is_none(),
            "a new path under a gone root gets no row"
        );
        assert!(store
            .triage_item(&keep.to_string_lossy())
            .expect("read the row")
            .is_some());
        assert_eq!(
            second.scanned, 0,
            "a held row that was not written is not counted"
        );
        assert_eq!(
            second.unreadable, 0,
            "a held row that was not written is not counted"
        );
        assert_eq!(second.removed, 0);
        assert_eq!(
            second.skipped_paths.len(),
            1,
            "one skip reports the root: {:?}",
            second.skipped_paths
        );
        assert_eq!(second.skipped_paths[0].path, drive);
        assert!(moved.join("new.wav").exists(), "the rename really happened");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unreadable_row_is_written_when_the_root_still_answers() {
        let dir = temp_dir("heldwritten");
        let drive = dir.join("a-drive");
        let target = drive.join("target.wav");
        write_tone_wav(&target);
        let store = Store::open(dir.join("rows.db")).expect("open the store");
        let roots = vec![drive.clone()];

        let first = scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false))
            .expect("the first scan stores the row");
        assert_eq!(first.scanned, 1);

        let second = scan_roots_with(&store, &roots, |path, stored| {
            if path == target {
                return device_not_ready_visit(path);
            }
            visit(path, stored)
        })
        .expect("the second scan");

        let row = store
            .triage_item(&target.to_string_lossy())
            .expect("read the row")
            .expect("the unreadable row was written");
        assert_eq!(row.verdict, Verdict::Unreadable);
        assert_eq!(second.scanned, 1, "a written row counts as scanned");
        assert_eq!(second.unreadable, 1, "a written row counts as unreadable");
        assert_eq!(second.removed, 0);
        assert!(
            second.skipped_paths.is_empty(),
            "{:?}",
            second.skipped_paths
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn held_rows_follow_their_own_root_when_one_root_goes_away() {
        let dir = temp_dir("heldtwo");
        let first_root = dir.join("a-drive");
        let second_root = dir.join("b-drive");
        let first_target = first_root.join("target.wav");
        let second_target = second_root.join("target.wav");
        write_tone_wav(&first_target);
        write_tone_wav(&second_target);
        let store = Store::open(dir.join("rows.db")).expect("open the store");
        let roots = vec![first_root.clone(), second_root.clone()];

        let first = scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false))
            .expect("the first scan stores the rows");
        assert_eq!(first.scanned, 2);
        let first_before = store
            .triage_item(&first_target.to_string_lossy())
            .expect("read the row")
            .expect("the first target has a row");
        let moved = dir.join("a-drive-moved");

        let second = scan_roots_with(&store, &roots, |path, stored| {
            if path == first_target {
                fs::rename(&first_root, &moved).expect("take the first root away");
                return device_not_ready_visit(path);
            }
            if path == second_target {
                return device_not_ready_visit(path);
            }
            visit(path, stored)
        })
        .expect("the second scan");

        assert_eq!(
            store
                .triage_item(&first_target.to_string_lossy())
                .expect("read the row"),
            Some(first_before),
            "the good row under the gone root survives"
        );
        let second_row = store
            .triage_item(&second_target.to_string_lossy())
            .expect("read the row")
            .expect("the second target has a row");
        assert_eq!(
            second_row.verdict,
            Verdict::Unreadable,
            "the row under the answering root was written"
        );
        assert_eq!(second.scanned, 1, "only the written row counts as scanned");
        assert_eq!(
            second.unreadable, 1,
            "only the written row counts as unreadable"
        );
        assert_eq!(second.removed, 0);
        assert_eq!(
            second.skipped_paths.len(),
            1,
            "one skip reports the gone root: {:?}",
            second.skipped_paths
        );
        assert_eq!(second.skipped_paths[0].path, first_root);
        assert!(
            moved.join("target.wav").exists(),
            "the rename really happened"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_root_held_row_keeps_the_stored_row_when_the_root_goes_away() {
        let dir = temp_dir("heldfileroot");
        let target = dir.join("target.wav");
        write_tone_wav(&target);
        let store = Store::open(dir.join("rows.db")).expect("open the store");
        let roots = vec![target.clone()];

        let first = scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false))
            .expect("the first scan stores the row");
        assert_eq!(first.scanned, 1);
        let before = store
            .triage_item(&target.to_string_lossy())
            .expect("read the row")
            .expect("the target has a row");
        assert_ne!(before.verdict, Verdict::Unreadable);
        let moved = dir.join("target-moved.wav");

        let second = scan_roots_with(&store, &roots, |path, _stored| {
            fs::rename(&target, &moved).expect("take the file root away");
            device_not_ready_visit(path)
        })
        .expect("the second scan");

        assert_eq!(
            store
                .triage_item(&target.to_string_lossy())
                .expect("read the row"),
            Some(before),
            "the stored row at the file root stays"
        );
        assert_eq!(
            second.scanned, 0,
            "a held row that was not written is not counted"
        );
        assert_eq!(
            second.unreadable, 0,
            "a held row that was not written is not counted"
        );
        assert_eq!(second.removed, 0);
        assert_eq!(
            second.skipped_paths.len(),
            1,
            "one skip reports the root: {:?}",
            second.skipped_paths
        );
        assert_eq!(second.skipped_paths[0].path, target);
        assert!(second.skipped_paths[0].not_found);
        assert!(moved.exists(), "the rename really happened");
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn a_held_row_with_two_spellings_keeps_both_rows_when_the_root_goes_away() {
        let dir = temp_dir("heldspellingdead");
        let drive = dir.join("a-drive");
        let target = drive.join("target.wav");
        write_tone_wav(&target);
        let store = Store::open(dir.join("rows.db")).expect("open the store");
        let roots = vec![drive.clone()];

        let first = scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false))
            .expect("the first scan stores the row");
        assert_eq!(first.scanned, 1);
        let before = store
            .triage_item(&target.to_string_lossy())
            .expect("read the row")
            .expect("the target has a row");
        let upper_path = target.to_string_lossy().to_uppercase();
        let mut duplicate = before.clone();
        duplicate.path = upper_path.clone();
        store
            .upsert_triage_item(&duplicate)
            .expect("store the second spelling");
        let moved = dir.join("a-drive-moved");

        let second = scan_roots_with(&store, &roots, |path, _stored| {
            fs::rename(&drive, &moved).expect("take the root away");
            device_not_ready_visit(path)
        })
        .expect("the second scan");

        assert_eq!(
            store
                .triage_item(&target.to_string_lossy())
                .expect("read the row"),
            Some(before),
            "the good row survives"
        );
        assert!(
            store
                .triage_item(&upper_path)
                .expect("read the row")
                .is_some(),
            "the second spelling stays too"
        );
        assert_eq!(
            second.scanned, 0,
            "a held row that was not written is not counted"
        );
        assert_eq!(
            second.unreadable, 0,
            "a held row that was not written is not counted"
        );
        assert_eq!(second.removed, 0);
        assert_eq!(second.skipped_paths.len(), 1, "{:?}", second.skipped_paths);
        assert!(
            moved.join("target.wav").exists(),
            "the rename really happened"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn a_held_row_with_two_spellings_leaves_one_row_when_the_root_answers() {
        let dir = temp_dir("heldspellingalive");
        let drive = dir.join("a-drive");
        let target = drive.join("target.wav");
        write_tone_wav(&target);
        let store = Store::open(dir.join("rows.db")).expect("open the store");
        let roots = vec![drive.clone()];

        let first = scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false))
            .expect("the first scan stores the row");
        assert_eq!(first.scanned, 1);
        let before = store
            .triage_item(&target.to_string_lossy())
            .expect("read the row")
            .expect("the target has a row");
        let upper_path = target.to_string_lossy().to_uppercase();
        let mut duplicate = before;
        duplicate.path = upper_path.clone();
        store
            .upsert_triage_item(&duplicate)
            .expect("store the second spelling");

        let second = scan_roots_with(&store, &roots, |path, _stored| device_not_ready_visit(path))
            .expect("the second scan");

        let rows = store.triage_items().expect("read the rows");
        assert_eq!(rows.len(), 1, "one file holds exactly one row: {rows:?}");
        assert_eq!(rows[0].path, target.to_string_lossy().into_owned());
        assert_eq!(
            rows[0].verdict,
            Verdict::Unreadable,
            "the held row was written"
        );
        assert_eq!(second.scanned, 1, "the written row counts as scanned");
        assert_eq!(second.unreadable, 1, "the written row counts as unreadable");
        assert_eq!(
            second.removed, 1,
            "the second spelling goes in the same scan"
        );
        assert!(
            second.skipped_paths.is_empty(),
            "{:?}",
            second.skipped_paths
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_root_lost_during_the_candidate_pass_keeps_every_row() {
        let dir = temp_dir("rootlostcandidates");
        let drive = dir.join("a-drive");
        let one = drive.join("one.wav");
        let two = drive.join("sub").join("two.wav");
        write_tone_wav(&one);
        write_tone_wav(&two);
        let store = Store::open(dir.join("rows.db")).expect("open the store");
        let roots = vec![drive.clone()];

        let first = scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false))
            .expect("the first scan stores the rows");
        assert_eq!(first.scanned, 2);
        let one_before = store
            .triage_item(&one.to_string_lossy())
            .expect("read the row")
            .expect("the first file has a row");
        let two_before = store
            .triage_item(&two.to_string_lossy())
            .expect("read the row")
            .expect("the second file has a row");
        let moved = dir.join("a-drive-moved");

        use std::cell::Cell;
        let taken = Cell::new(false);
        let second = scan_roots_with_hooks(
            &store,
            &roots,
            |_path, _stored| Visit::Gone,
            |path| {
                if !taken.get() {
                    taken.set(true);
                    fs::rename(&drive, &moved)
                        .expect("take the root away during the candidate pass");
                }
                has_proof_gone(path)
            },
            &mut |_| {},
            &AtomicBool::new(false),
            production_write(&store),
        )
        .expect("the second scan");

        assert_eq!(
            second.removed, 0,
            "no row goes under a root lost during the candidate pass"
        );
        assert_eq!(
            store
                .triage_item(&one.to_string_lossy())
                .expect("read the row"),
            Some(one_before),
            "the first good row survives"
        );
        assert_eq!(
            store
                .triage_item(&two.to_string_lossy())
                .expect("read the row"),
            Some(two_before),
            "the second good row survives"
        );
        assert_eq!(
            second.skipped_paths.len(),
            1,
            "one skip reports the root: {:?}",
            second.skipped_paths
        );
        assert_eq!(second.skipped_paths[0].path, drive);
        assert!(second.skipped_paths[0].not_found);
        assert!(moved.join("one.wav").exists(), "the rename really happened");
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn a_file_root_with_one_row_under_a_second_spelling_keeps_it_when_the_root_goes_away() {
        let dir = temp_dir("heldfilerootspelling");
        let target = dir.join("target.wav");
        write_tone_wav(&target);
        let store = Store::open(dir.join("rows.db")).expect("open the store");
        let roots = vec![target.clone()];

        let first = scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false))
            .expect("the first scan stores the row");
        assert_eq!(first.scanned, 1);
        let before = store
            .triage_item(&target.to_string_lossy())
            .expect("read the row")
            .expect("the target has a row");
        let upper_path = target.to_string_lossy().to_uppercase();
        let mut only = before;
        only.path = upper_path.clone();
        store
            .delete_triage_items(&[target.to_string_lossy().into_owned()])
            .expect("remove the first spelling");
        store
            .upsert_triage_item(&only)
            .expect("store the second spelling as the only row");
        let moved = dir.join("target-moved.wav");

        let second = scan_roots_with(&store, &roots, |path, _stored| {
            fs::rename(&target, &moved).expect("take the file root away");
            device_not_ready_visit(path)
        })
        .expect("the second scan");

        assert_eq!(
            store.triage_item(&upper_path).expect("read the row"),
            Some(only),
            "the only row stays under its spelling"
        );
        assert_eq!(store.triage_items().expect("read the rows").len(), 1);
        assert_eq!(
            second.removed, 0,
            "no duplicate candidate goes under a dead root"
        );
        assert_eq!(
            second.scanned, 0,
            "a held row that was not written is not counted"
        );
        assert_eq!(
            second.unreadable, 0,
            "a held row that was not written is not counted"
        );
        assert_eq!(
            second.skipped_paths.len(),
            1,
            "one skip reports the root: {:?}",
            second.skipped_paths
        );
        assert!(moved.exists(), "the rename really happened");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_second_scan_with_no_change_reads_no_file() {
        let dir = temp_dir("versionsecondscan");
        write_tone_wav(&dir.join("one.wav"));
        write_tone_wav(&dir.join("two.wav"));
        let store = Store::open(dir.join("rows.db")).expect("open the store");
        let roots = vec![dir.clone()];

        use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
        let reads = AtomicUsize::new(0);
        let first = scan_roots_with(&store, &roots, |path, stored| {
            visit_counted(path, stored, &AtomicBool::new(false), Some(&reads))
        })
        .expect("the first scan");
        assert_eq!(
            reads.load(AtomicOrdering::Relaxed),
            2,
            "the first scan reads both files"
        );
        assert_eq!(first.scanned, 2);
        for row in store.triage_items().expect("read the rows") {
            assert_eq!(
                row.analysis_version, ANALYSIS_VERSION,
                "the first scan stamps the current version"
            );
        }

        let reads = AtomicUsize::new(0);
        let second = scan_roots_with(&store, &roots, |path, stored| {
            visit_counted(path, stored, &AtomicBool::new(false), Some(&reads))
        })
        .expect("the second scan");
        assert_eq!(
            reads.load(AtomicOrdering::Relaxed),
            0,
            "a scan with no change reads no file"
        );
        assert_eq!(second.scanned, 0);
        assert_eq!(second.skipped, 2);
        assert_eq!(second.removed, 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_row_with_a_different_version_is_read_again() {
        let dir = temp_dir("versionstale");
        let file = dir.join("one.wav");
        write_tone_wav(&file);
        let store = Store::open(dir.join("rows.db")).expect("open the store");
        let roots = vec![dir.clone()];

        let first = scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false))
            .expect("the first scan");
        assert_eq!(first.scanned, 1);
        let current = store
            .triage_item(&file.to_string_lossy())
            .expect("read the row")
            .expect("the file has a row");

        use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
        for stale in [ANALYSIS_VERSION - 1, ANALYSIS_VERSION + 1] {
            let mut old = current.clone();
            old.analysis_version = stale;
            store
                .upsert_triage_item(&old)
                .expect("store the row with a different version");

            let reads = AtomicUsize::new(0);
            let report = scan_roots_with(&store, &roots, |path, stored| {
                visit_counted(path, stored, &AtomicBool::new(false), Some(&reads))
            })
            .expect("the rescan");
            assert_eq!(
                reads.load(AtomicOrdering::Relaxed),
                1,
                "version {stale} reads the file again"
            );
            assert_eq!(report.scanned, 1, "version {stale}");
            assert_eq!(report.skipped, 0, "version {stale}");
            let row = store
                .triage_item(&file.to_string_lossy())
                .expect("read the row")
                .expect("the file has a row");
            assert_eq!(
                row.analysis_version, ANALYSIS_VERSION,
                "version {stale} gets the current version"
            );
            assert_eq!(row.verdict, current.verdict, "version {stale}");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_scan_does_not_resample_a_file_at_48k() {
        let dir = temp_dir("nativeresample");
        let path = dir.join("noise48.wav");
        // 48001 frames make the native duration differ from the resampled duration.
        write_guard_wav(&path, &guard_noise(48_001, 0x5eed_0001));
        let before = crate::decode::resample_calls_for_test();
        let item =
            triage_file_with(&path, &AtomicBool::new(false), None).expect("triage the 48 kHz file");
        assert_eq!(
            crate::decode::resample_calls_for_test(),
            before,
            "the scan resampled the file"
        );
        assert_eq!(
            item.duration_seconds,
            Some(48_001.0 / 48_000.0),
            "duration comes from the native frames"
        );
        assert_eq!(item.sample_rate_hz, Some(48_000));
        // Control: the counter moves when a resample really runs.
        let _ = crate::decode::decode_file(&path).expect("decode with a resample");
        assert!(
            crate::decode::resample_calls_for_test() > before,
            "the counter missed a real resample"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_preset_cancel_stops_the_native_decode() {
        let dir = temp_dir("nativecancel");
        let path = dir.join("noise48.wav");
        write_guard_wav(&path, &guard_noise(48_000, 0x5eed_0002));
        let error =
            triage_file_with(&path, &AtomicBool::new(true), None).expect_err("a cancelled scan");
        assert!(matches!(error, TriageError::Cancelled), "got {error}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_row_with_version_1_is_read_again() {
        assert_eq!(ANALYSIS_VERSION, 2, "the native scan writes version 2");
        let dir = temp_dir("version1row");
        let file = dir.join("one.wav");
        write_tone_wav(&file);
        let store = Store::open(dir.join("rows.db")).expect("open the store");
        let roots = vec![dir.clone()];
        scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false)).expect("the first scan");
        let mut old = store
            .triage_item(&file.to_string_lossy())
            .expect("read the row")
            .expect("the file has a row");
        old.analysis_version = 1;
        store
            .upsert_triage_item(&old)
            .expect("store the version 1 row");
        use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
        let reads = AtomicUsize::new(0);
        let report = scan_roots_with(&store, &roots, |path, stored| {
            visit_counted(path, stored, &AtomicBool::new(false), Some(&reads))
        })
        .expect("the rescan");
        assert_eq!(
            reads.load(AtomicOrdering::Relaxed),
            1,
            "a version 1 row reads again"
        );
        assert_eq!(report.scanned, 1);
        let row = store
            .triage_item(&file.to_string_lossy())
            .expect("read the row")
            .expect("the file has a row");
        assert_eq!(row.analysis_version, ANALYSIS_VERSION);
        let _ = fs::remove_dir_all(&dir);
    }

    /// A file name that is not valid Unicode, with `suffix` on it.
    #[cfg(any(windows, unix))]
    fn invalid_unicode_name(suffix: &str) -> std::ffi::OsString {
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStringExt;
            let mut name = std::ffi::OsString::from_wide(&[0xD800]);
            name.push(suffix);
            name
        }
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            let mut name = std::ffi::OsString::from_vec(vec![0xFF]);
            name.push(suffix);
            name
        }
    }

    /// The bytes of one tone WAV, written and read back, then removed.
    #[cfg(any(windows, unix))]
    fn tone_bytes(dir: &Path) -> Vec<u8> {
        let tone = dir.join("tone-source.wav");
        write_tone_wav(&tone);
        let bytes = fs::read(&tone).expect("read the tone");
        let _ = fs::remove_file(&tone);
        bytes
    }

    /// An old row for the invalid-name file, as an earlier scan stored it. Its
    /// stored path is the lossy spelling. Size and time match the real file.
    #[cfg(any(windows, unix))]
    fn store_old_lossy_row(store: &Store, file: &Path) {
        let metadata = fs::metadata(file).expect("stat the file");
        store
            .upsert_triage_item(&TriageItem {
                path: file.to_string_lossy().into_owned(),
                scan_root: None,
                size_bytes: i64::try_from(metadata.len()).unwrap_or(i64::MAX),
                modified_at: modified_at_nanos(&metadata),
                container: None,
                codec: None,
                bitrate_kbps: None,
                sample_rate_hz: None,
                bit_depth: None,
                duration_seconds: None,
                spectral_cutoff_hz: None,
                verdict: Verdict::SuspectLossless,
                reason: None,
                scanned_at: 0,
                analysis_version: ANALYSIS_VERSION,
            })
            .expect("store the old row");
    }

    #[cfg(any(windows, unix))]
    #[test]
    fn an_invalid_unicode_file_gets_no_row_and_reports_a_skip() {
        let dir = temp_dir("invalidname");
        let invalid = dir.join(invalid_unicode_name(".wav"));
        let neighbour = dir.join("\u{FFFD}.wav");
        fs::write(&invalid, tone_bytes(&dir)).expect("write the invalid-name file");
        fs::write(&neighbour, b"not audio").expect("write the neighbour file");
        let store = Store::open(dir.join("rows.db")).expect("open the store");
        store_old_lossy_row(&store, &invalid);

        assert!(
            matches!(triage_file(&invalid), Err(TriageError::Io { .. })),
            "direct triage of an invalid name makes no row"
        );
        let report = scan_roots(
            &store,
            std::slice::from_ref(&dir),
            &mut |_| {},
            &AtomicBool::new(false),
        )
        .expect("the scan");
        assert_eq!(
            report.skipped_paths.len(),
            1,
            "one skip: {:?}",
            report.skipped_paths
        );
        assert_eq!(
            report.skipped_paths[0].reason,
            "The name of this file is not valid Unicode. Rename it and scan again."
        );
        assert_eq!(
            report.skipped_paths[0].path, neighbour,
            "the skip shows the lossy name"
        );
        let row = store
            .triage_item(&neighbour.to_string_lossy())
            .expect("read the row")
            .expect("the neighbour row stands");
        assert_eq!(
            row.verdict,
            Verdict::Unreadable,
            "the row now describes the neighbour file"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(any(windows, unix))]
    #[test]
    fn an_old_row_for_an_invalid_unicode_file_goes_by_proof() {
        let dir = temp_dir("invalidalone");
        let invalid = dir.join(invalid_unicode_name(".wav"));
        fs::write(&invalid, tone_bytes(&dir)).expect("write the invalid-name file");
        let store = Store::open(dir.join("rows.db")).expect("open the store");
        store_old_lossy_row(&store, &invalid);

        let report = scan_roots(
            &store,
            std::slice::from_ref(&dir),
            &mut |_| {},
            &AtomicBool::new(false),
        )
        .expect("the scan");
        assert_eq!(
            report.skipped_paths.len(),
            1,
            "one skip: {:?}",
            report.skipped_paths
        );
        assert_eq!(
            store
                .triage_item(&invalid.to_string_lossy())
                .expect("read the row"),
            None,
            "the old lossy row goes away"
        );
        assert_eq!(report.removed, 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(any(windows, unix))]
    #[test]
    fn an_invalid_unicode_folder_gets_no_rows_and_its_old_row_goes() {
        let dir = temp_dir("invalidfolder");
        let folder = dir.join(invalid_unicode_name(""));
        fs::create_dir_all(&folder).expect("create the invalid-name folder");
        let file = folder.join("tone.wav");
        fs::write(&file, tone_bytes(&dir)).expect("write the file in the folder");
        let store = Store::open(dir.join("rows.db")).expect("open the store");
        store_old_lossy_row(&store, &file);

        let report = scan_roots(
            &store,
            std::slice::from_ref(&dir),
            &mut |_| {},
            &AtomicBool::new(false),
        )
        .expect("the scan");
        assert_eq!(
            report.skipped_paths.len(),
            1,
            "one skip: {:?}",
            report.skipped_paths
        );
        assert_eq!(report.skipped_paths[0].path, dir.join("\u{FFFD}"));
        assert_eq!(
            store
                .triage_item(&file.to_string_lossy())
                .expect("read the row"),
            None,
            "the old lossy row goes away"
        );
        assert_eq!(report.removed, 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_old_version_row_survives_when_its_root_goes_away_mid_scan() {
        let dir = temp_dir("versiondeadroot");
        let drive = dir.join("a-drive");
        let target = drive.join("target.wav");
        write_tone_wav(&target);
        let store = Store::open(dir.join("rows.db")).expect("open the store");
        let roots = vec![drive.clone()];

        let first = scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false))
            .expect("the first scan");
        assert_eq!(first.scanned, 1);
        let mut old = store
            .triage_item(&target.to_string_lossy())
            .expect("read the row")
            .expect("the file has a row");
        old.analysis_version = ANALYSIS_VERSION - 1;
        store
            .upsert_triage_item(&old)
            .expect("store the row with the old version");
        let moved = dir.join("a-drive-moved");

        let second = scan_roots_with(&store, &roots, |path, stored| {
            if path == target {
                fs::rename(&drive, &moved).expect("take the root away mid scan");
            }
            visit(path, stored)
        })
        .expect("the second scan");

        assert_eq!(
            store
                .triage_item(&target.to_string_lossy())
                .expect("read the row"),
            Some(old),
            "an old row must not disappear only because its version is old"
        );
        assert_eq!(second.removed, 0);
        assert_eq!(second.scanned, 0);
        assert_eq!(second.unreadable, 0);
        assert_eq!(
            second.skipped_paths.len(),
            1,
            "one skip reports the root: {:?}",
            second.skipped_paths
        );
        assert_eq!(second.skipped_paths[0].path, drive);
        assert!(
            moved.join("target.wav").exists(),
            "the rename really happened"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// Deterministic white noise, amplitude plus or minus 0.3.
    fn guard_noise(frames: usize, seed: u64) -> Vec<f32> {
        let mut state = seed;
        (0..frames)
            .map(|_| {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                (((state >> 40) as f32 / (1u32 << 24) as f32) - 0.5) * 0.6
            })
            .collect()
    }

    /// A generated signal at 48 kHz. `tau` is the spectral decay in Hz, and `None` is full band.
    fn guard_signal(frames: usize, seed: u64, tau: Option<f64>) -> Vec<f32> {
        use realfft::num_complex::Complex;
        use realfft::RealFftPlanner;

        let mut planner = RealFftPlanner::<f32>::new();
        let forward = planner.plan_fft_forward(frames);
        let inverse = planner.plan_fft_inverse(frames);
        let mut input = guard_noise(frames, seed);
        let mut spectrum = vec![Complex::default(); frames / 2 + 1];
        forward.process(&mut input, &mut spectrum).unwrap();
        if let Some(tau) = tau {
            for (bin, value) in spectrum.iter_mut().enumerate() {
                let hz = bin as f64 * 48_000.0 / frames as f64;
                *value *= (-hz / tau).exp() as f32;
            }
        }
        let mut output = vec![0f32; frames];
        inverse.process(&mut spectrum, &mut output).unwrap();
        let peak = output
            .iter()
            .fold(0.0f32, |top, sample| top.max(sample.abs()));
        if peak > 0.0 {
            for sample in &mut output {
                *sample *= 0.5 / peak;
            }
        }
        output
    }

    /// Write mono float WAV at 48 kHz, so triage measures it at its native rate.
    fn write_guard_wav(path: &Path, samples: &[f32]) {
        let rate = 48_000u32;
        let data_len = (samples.len() * 4) as u32;
        let mut out = Vec::with_capacity(44 + data_len as usize);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_len).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&3u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&rate.to_le_bytes());
        out.extend_from_slice(&(rate * 4).to_le_bytes());
        out.extend_from_slice(&4u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_len.to_le_bytes());
        for sample in samples {
            out.extend_from_slice(&sample.to_le_bytes());
        }
        fs::write(path, out).expect("write the pinned signal");
    }

    #[test]
    fn the_pinned_signals_match_the_analysis_version() {
        assert_eq!(
            ANALYSIS_VERSION, 2,
            "update the three pins in this test when the version number rises"
        );
        // Each verdict threshold stands one Hz on each side of its pinned value. The pinned
        // values are the calibrated constants. A change to a value or to the branch in
        // `verdict_for` fails here. Each message names the constant.
        assert_eq!(
            verdict_for(Some(false), Some(19_499.0)),
            Verdict::Restore,
            "HIGH_BITRATE_CUTOFF_HZ moved from 19500 Hz or its branch changed. Raise ANALYSIS_VERSION in triage/mod.rs and update this pin."
        );
        assert_eq!(
            verdict_for(Some(false), Some(19_500.0)),
            Verdict::LowBenefit,
            "HIGH_BITRATE_CUTOFF_HZ moved from 19500 Hz or its branch changed. Raise ANALYSIS_VERSION in triage/mod.rs and update this pin."
        );
        assert_eq!(
            verdict_for(Some(true), Some(19_499.0)),
            Verdict::SuspectLossless,
            "SUSPECT_LOSSLESS_CUTOFF_HZ moved from 19500 Hz or its branch changed. Raise ANALYSIS_VERSION in triage/mod.rs and update this pin."
        );
        assert_eq!(
            verdict_for(Some(true), Some(19_500.0)),
            Verdict::Lossless,
            "SUSPECT_LOSSLESS_CUTOFF_HZ moved from 19500 Hz or its branch changed. Raise ANALYSIS_VERSION in triage/mod.rs and update this pin."
        );
        let dir = temp_dir("versionpins");
        let cases: [(&str, Option<f64>, Verdict, f64); 3] = [
            ("full.wav", None, Verdict::Lossless, 22_050.0),
            (
                "slope1500.wav",
                Some(1_500.0),
                Verdict::SuspectLossless,
                13_546.9,
            ),
            ("slope2200.wav", Some(2_200.0), Verdict::Lossless, 19_787.1),
        ];
        for (name, tau, verdict, cutoff) in cases {
            let path = dir.join(name);
            write_guard_wav(&path, &guard_signal(48_000, 0x1234_5678, tau));
            let item = triage_file(&path).expect("triage the pinned signal");
            assert_eq!(
                item.verdict, verdict,
                "{name} verdict changed. Raise ANALYSIS_VERSION in triage/mod.rs and update this pin."
            );
            let measured = item.spectral_cutoff_hz.expect("a cutoff");
            // The window holds 8192 samples at the native 48 kHz, so one bin is 5.8594 Hz wide.
            // The tolerance admits five bins of platform drift.
            assert!(
                (measured - cutoff).abs() < 30.0,
                "{name} cutoff measured {measured} Hz, pinned {cutoff} Hz. Raise ANALYSIS_VERSION in triage/mod.rs and update this pin."
            );
            assert_eq!(
                item.analysis_version, ANALYSIS_VERSION,
                "{name} row holds the current version"
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_walk_timer_reports_the_present_count_when_the_interval_passes() {
        use std::time::Duration;
        let mut state = ProgressState::new();
        let mut events = Vec::new();

        state.maybe_report_found(5, Duration::ZERO, &mut |event| events.push(event));
        assert!(
            events.is_empty(),
            "no report before the interval: {events:?}"
        );
        state.maybe_report_found(5, Duration::from_millis(249), &mut |event| {
            events.push(event)
        });
        assert!(events.is_empty(), "no report at 249 ms: {events:?}");

        // The count stands still while the walk visits entries with no audio. The time
        // rule still reports the present count.
        state.maybe_report_found(5, Duration::from_millis(250), &mut |event| {
            events.push(event)
        });
        assert_eq!(events, vec![ScanProgress::Found(5)]);

        state.maybe_report_found(5, Duration::ZERO, &mut |event| events.push(event));
        assert_eq!(events.len(), 1, "the timer resets at each report");
        state.maybe_report_found(5, Duration::from_millis(250), &mut |event| {
            events.push(event)
        });
        assert_eq!(
            events,
            vec![ScanProgress::Found(5), ScanProgress::Found(5)],
            "the walk ticks again at the same count"
        );
    }

    #[test]
    fn the_walk_ticks_at_an_entry_with_no_audio_after_the_interval() {
        let dir = temp_dir("walktick");
        fs::create_dir(dir.join("empty-subfolder")).expect("make an empty subfolder");
        fs::write(dir.join("note.txt"), b"not audio").expect("write a text file");
        let mut state = ProgressState {
            last_report: Instant::now()
                .checked_sub(Duration::from_secs(1))
                .expect("one second ago"),
            last_found: None,
        };
        let mut files = Vec::new();
        let mut seen = HashSet::new();
        let mut skipped = Vec::new();
        let mut events = Vec::new();

        walk(
            &dir,
            &mut files,
            &mut seen,
            &mut skipped,
            &mut |event| events.push(event),
            &AtomicBool::new(false),
            &mut state,
        )
        .expect("walk the folder");

        assert!(files.is_empty(), "no audio file stands collected");
        assert_eq!(
            events,
            vec![ScanProgress::Found(0)],
            "the aged timer ticks at the first entry with no audio"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn progress_reports_by_count_or_elapsed_time() {
        use std::time::Duration;
        assert!(progress_due(1, Duration::ZERO));
        assert!(!progress_due(0, Duration::ZERO));
        assert!(!progress_due(2, Duration::ZERO));
        assert!(!progress_due(2, Duration::from_millis(249)));
        assert!(progress_due(2, Duration::from_millis(250)));
        assert!(progress_due(3, Duration::from_secs(5)));
        assert!(!progress_due(1023, Duration::ZERO));
        assert!(progress_due(1024, Duration::ZERO));
        assert!(!progress_due(1025, Duration::from_millis(249)));
        assert!(progress_due(1025, Duration::from_millis(250)));
        assert!(progress_due(2048, Duration::ZERO));
    }

    #[test]
    fn a_scan_of_slow_files_reports_between_the_first_and_the_last() {
        let dir = temp_dir("progressslow");
        for name in ["a.wav", "b.wav", "c.wav"] {
            write_tone_wav(&dir.join(name));
        }
        let store = Store::open(dir.join("rows.db")).expect("open the store");
        let roots = vec![dir.clone()];

        use std::cell::RefCell;
        let events = RefCell::new(Vec::new());
        // Each visit sleeps past the 250 ms interval. The sleep length does not depend on
        // decode speed, so the middle report cannot lose a race on a fast machine.
        let report = scan_roots_with_hooks(
            &store,
            &roots,
            |path, stored| {
                std::thread::sleep(Duration::from_millis(300));
                visit(path, stored)
            },
            has_proof_gone,
            &mut |event| events.borrow_mut().push(event),
            &AtomicBool::new(false),
            production_write(&store),
        )
        .expect("the scan");
        assert_eq!(report.scanned, 3);

        let visiting: Vec<(usize, usize)> = events
            .borrow()
            .iter()
            .filter_map(|event| match event {
                ScanProgress::Visiting { done, total } => Some((*done, *total)),
                ScanProgress::Found(_) => None,
            })
            .collect();
        assert!(
            visiting.contains(&(2, 3)),
            "a report between the first and the last file: {visiting:?}"
        );
        assert_eq!(visiting.last(), Some(&(3, 3)));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_scan_reports_found_and_visiting_counts() {
        let dir = temp_dir("progresscounts");
        write_tone_wav(&dir.join("one.wav"));
        write_tone_wav(&dir.join("three.wav"));
        write_tone_wav(&dir.join("two.wav"));
        let store = Store::open(dir.join("rows.db")).expect("open the store");
        let roots = vec![dir.clone()];

        use std::cell::RefCell;
        let events = RefCell::new(Vec::new());
        let report = scan_roots(
            &store,
            &roots,
            &mut |event| events.borrow_mut().push(event),
            &AtomicBool::new(false),
        )
        .expect("the scan");

        assert!(!report.cancelled);
        assert_eq!(report.scanned, 3);
        let events = events.borrow();
        let found: Vec<usize> = events
            .iter()
            .filter_map(|event| match event {
                ScanProgress::Found(found) => Some(*found),
                ScanProgress::Visiting { .. } => None,
            })
            .collect();
        // The reports between the first and the last depend on the clock.
        // A slow machine sends more of them.
        assert_eq!(found.first(), Some(&1), "walk events: {events:?}");
        assert_eq!(found.last(), Some(&3), "walk events: {events:?}");
        assert!(found.is_sorted_by(|a, b| a < b), "walk events: {events:?}");
        let visiting: Vec<(usize, usize)> = events
            .iter()
            .filter_map(|event| match event {
                ScanProgress::Visiting { done, total } => Some((*done, *total)),
                ScanProgress::Found(_) => None,
            })
            .collect();
        assert_eq!(visiting.first(), Some(&(1, 3)), "visit events: {events:?}");
        assert_eq!(visiting.last(), Some(&(3, 3)), "visit events: {events:?}");
        assert!(
            visiting.is_sorted_by(|a, b| a.0 < b.0 && a.1 == b.1),
            "visit events: {events:?}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_cancel_in_the_walk_writes_no_row() {
        let dir = temp_dir("cancelwalk");
        write_tone_wav(&dir.join("one.wav"));
        write_tone_wav(&dir.join("sub").join("two.wav"));
        write_tone_wav(&dir.join("three.wav"));
        let store = Store::open(dir.join("rows.db")).expect("open the store");
        let roots = vec![dir.clone()];

        let cancel = AtomicBool::new(false);
        let report = scan_roots(
            &store,
            &roots,
            &mut |event| {
                if event == ScanProgress::Found(1) {
                    cancel.store(true, Ordering::Relaxed);
                }
            },
            &cancel,
        )
        .expect("a cancelled scan returns a report");

        assert!(report.cancelled);
        assert_eq!(report.scanned, 0);
        assert_eq!(report.skipped, 0);
        assert_eq!(report.removed, 0);
        assert!(
            store.triage_items().expect("read the rows").is_empty(),
            "no visit ran, so no row stands"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_cancel_before_the_first_file_writes_no_row() {
        let dir = temp_dir("cancelbefore");
        write_tone_wav(&dir.join("one.wav"));
        write_tone_wav(&dir.join("two.wav"));
        let store = Store::open(dir.join("rows.db")).expect("open the store");
        let roots = vec![dir.clone()];

        let report = scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(true))
            .expect("a cancelled scan returns a report");

        assert!(report.cancelled);
        assert_eq!(report.scanned, 0);
        assert_eq!(report.skipped, 0);
        assert_eq!(report.removed, 0);
        assert!(store.triage_items().expect("read the rows").is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_cancel_between_files_keeps_written_rows_and_the_next_scan_repairs() {
        let dir = temp_dir("cancelbetween");
        write_tone_wav(&dir.join("a.wav"));
        write_tone_wav(&dir.join("b.wav"));
        write_tone_wav(&dir.join("c.wav"));
        let store = Store::open(dir.join("rows.db")).expect("open the store");
        let roots = vec![dir.clone()];

        let cancel = AtomicBool::new(false);
        let report = scan_roots(
            &store,
            &roots,
            &mut |event| {
                if matches!(event, ScanProgress::Visiting { done: 1, .. }) {
                    cancel.store(true, Ordering::Relaxed);
                }
            },
            &cancel,
        )
        .expect("a cancelled scan returns a report");

        assert!(report.cancelled);
        assert_eq!(report.scanned, 1, "one file was read and written");
        assert_eq!(report.skipped, 0);
        assert_eq!(report.removed, 0);
        assert!(
            store
                .triage_item(&dir.join("a.wav").to_string_lossy())
                .expect("read the row")
                .is_some(),
            "the written row stands"
        );
        assert!(
            store
                .triage_item(&dir.join("b.wav").to_string_lossy())
                .expect("read the row")
                .is_none(),
            "the next file was not read"
        );

        let repair = scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false))
            .expect("the repair scan");
        assert!(!repair.cancelled);
        assert_eq!(repair.scanned, 2, "the next scan finishes the work");
        assert_eq!(repair.skipped, 1, "the written file is skipped");
        assert_eq!(store.triage_items().expect("read the rows").len(), 3);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_cancel_after_the_last_file_deletes_no_row_and_writes_no_held_row() {
        let dir = temp_dir("cancellast");
        let keep = dir.join("keep.wav");
        let gone = dir.join("gone.wav");
        write_tone_wav(&keep);
        write_tone_wav(&gone);
        let store = Store::open(dir.join("rows.db")).expect("open the store");
        let roots = vec![dir.clone()];

        let first = scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false))
            .expect("the first scan");
        assert_eq!(first.scanned, 2);
        let keep_before = store
            .triage_item(&keep.to_string_lossy())
            .expect("read the row")
            .expect("the kept file has a row");
        fs::remove_file(&gone).expect("delete one file for real");
        let corrupt = dir.join("corrupt.wav");
        fs::write(&corrupt, b"not an audio stream").expect("write a corrupt file");

        let cancel = AtomicBool::new(false);
        let second = scan_roots(
            &store,
            &roots,
            &mut |event| {
                if matches!(event, ScanProgress::Visiting { done, total } if done == total) {
                    cancel.store(true, Ordering::Relaxed);
                }
            },
            &cancel,
        )
        .expect("a cancelled scan returns a report");

        assert!(second.cancelled, "the cancel landed after the last file");
        assert_eq!(second.removed, 0, "a cancelled scan deletes no row");
        assert_eq!(second.scanned, 0, "the held row was not written");
        assert_eq!(second.unreadable, 0);
        assert_eq!(second.skipped, 1, "the kept file was unchanged");
        assert_eq!(
            store
                .triage_item(&gone.to_string_lossy())
                .expect("read the row")
                .map(|row| row.path),
            Some(gone.to_string_lossy().into_owned()),
            "the really deleted file keeps its row after a cancel"
        );
        assert!(
            store
                .triage_item(&corrupt.to_string_lossy())
                .expect("read the row")
                .is_none(),
            "the held unreadable row was not written"
        );
        assert_eq!(
            store
                .triage_item(&keep.to_string_lossy())
                .expect("read the row"),
            Some(keep_before)
        );

        let third = scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false))
            .expect("the repair scan");
        assert!(!third.cancelled);
        assert_eq!(third.removed, 1, "the repair scan removes the deleted file");
        let corrupt_row = store
            .triage_item(&corrupt.to_string_lossy())
            .expect("read the row")
            .expect("the repair scan writes the held row");
        assert_eq!(corrupt_row.verdict, Verdict::Unreadable);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_root_lost_mid_scan_with_a_cancel_keeps_every_row() {
        let dir = temp_dir("cancelrootloss");
        let drive = dir.join("a-drive");
        let target = drive.join("target.wav");
        let keep = drive.join("keep.wav");
        let other = dir.join("b-drive");
        let ok = other.join("ok.wav");
        write_tone_wav(&target);
        write_tone_wav(&keep);
        write_tone_wav(&ok);
        let store = Store::open(dir.join("rows.db")).expect("open the store");
        let roots = vec![drive.clone(), other.clone()];

        let first = scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false))
            .expect("the first scan");
        assert_eq!(first.scanned, 3);
        let before = store.triage_items().expect("read the rows");
        let moved = dir.join("a-drive-moved");
        let cancel = AtomicBool::new(false);

        let second = scan_roots_with_hooks(
            &store,
            &roots,
            |path, stored| {
                if path == target {
                    fs::rename(&drive, &moved).expect("take the root away mid scan");
                    cancel.store(true, Ordering::Relaxed);
                }
                visit(path, stored)
            },
            has_proof_gone,
            &mut |_| {},
            &cancel,
            production_write(&store),
        )
        .expect("a cancelled scan returns a report");

        assert!(second.cancelled);
        assert_eq!(second.removed, 0, "no row goes after a cancel");
        assert_eq!(
            store.triage_items().expect("read the rows"),
            before,
            "every row under the lost root and beside it stands"
        );
        assert!(
            moved.join("target.wav").exists(),
            "the rename really happened"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_panicking_progress_callback_leaves_a_repairable_store() {
        let dir = temp_dir("cancelpanic");
        write_tone_wav(&dir.join("a.wav"));
        write_tone_wav(&dir.join("b.wav"));
        write_tone_wav(&dir.join("c.wav"));
        let store = Store::open(dir.join("rows.db")).expect("open the store");
        let roots = vec![dir.clone()];

        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            scan_roots(
                &store,
                &roots,
                &mut |event| {
                    if matches!(event, ScanProgress::Visiting { done: 1, .. }) {
                        panic!("the callback stops here");
                    }
                },
                &AtomicBool::new(false),
            )
        }));
        assert!(outcome.is_err(), "the panic unwinds the scan");

        let first_row = store
            .triage_item(&dir.join("a.wav").to_string_lossy())
            .expect("read the row")
            .expect("the written row stands complete");
        assert_eq!(first_row.analysis_version, ANALYSIS_VERSION);
        assert_ne!(first_row.verdict, Verdict::Unreadable);
        assert!(
            store
                .triage_item(&dir.join("b.wav").to_string_lossy())
                .expect("read the row")
                .is_none(),
            "the panic stopped the scan before this file"
        );

        let repair = scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false))
            .expect("the repair scan");
        assert_eq!(repair.scanned, 2);
        assert_eq!(repair.skipped, 1);
        assert_eq!(store.triage_items().expect("read the rows").len(), 3);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_cancel_in_the_candidate_pass_deletes_no_row() {
        let dir = temp_dir("cancelcandidate");
        let keep = dir.join("keep.wav");
        let gone1 = dir.join("gone1.wav");
        let gone2 = dir.join("gone2.wav");
        write_tone_wav(&keep);
        write_tone_wav(&gone1);
        write_tone_wav(&gone2);
        let store = Store::open(dir.join("rows.db")).expect("open the store");
        let roots = vec![dir.clone()];

        let first = scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false))
            .expect("the first scan");
        assert_eq!(first.scanned, 3);
        fs::remove_file(&gone1).expect("delete the first file");
        fs::remove_file(&gone2).expect("delete the second file");

        use std::cell::Cell;
        let proof_calls = Cell::new(0usize);
        let cancel = AtomicBool::new(false);
        let second = scan_roots_with_hooks(
            &store,
            &roots,
            visit,
            |path| {
                proof_calls.set(proof_calls.get() + 1);
                if path == gone1 {
                    cancel.store(true, Ordering::Relaxed);
                }
                has_proof_gone(path)
            },
            &mut |_| {},
            &cancel,
            production_write(&store),
        )
        .expect("a cancelled scan returns a report");

        assert!(second.cancelled, "the cancel landed in the candidate pass");
        assert_eq!(
            proof_calls.get(),
            1,
            "the candidate check stops before the second proof call"
        );
        assert_eq!(second.removed, 0, "a cancelled scan deletes no row");
        assert_eq!(second.unreadable, 0);
        for gone in [&gone1, &gone2] {
            assert!(
                store
                    .triage_item(&gone.to_string_lossy())
                    .expect("read the row")
                    .is_some(),
                "the deleted file keeps its row"
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_cancel_before_the_held_writes_writes_no_held_row() {
        let dir = temp_dir("cancelbeforeheld");
        let drive = dir.join("a-drive");
        let keep = drive.join("keep.wav");
        // The deleted file sorts last, so the candidate loop ends right after its proof.
        // Only the before-held check can catch the flag it sets.
        let gone = drive.join("z-gone.wav");
        write_tone_wav(&keep);
        write_tone_wav(&gone);
        let store = Store::open(dir.join("rows.db")).expect("open the store");
        let roots = vec![drive.clone()];

        let first = scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false))
            .expect("the first scan");
        assert_eq!(first.scanned, 2);
        fs::remove_file(&gone).expect("delete one file");
        let corrupt = drive.join("corrupt.wav");
        fs::write(&corrupt, b"not an audio stream").expect("write a corrupt file");
        let moved = dir.join("a-drive-moved");

        let cancel = AtomicBool::new(false);
        let second = scan_roots_with_hooks(
            &store,
            &roots,
            visit,
            |path| {
                if path == gone {
                    fs::rename(&drive, &moved).expect("take the root away in the proof");
                    cancel.store(true, Ordering::Relaxed);
                }
                has_proof_gone(path)
            },
            &mut |_| {},
            &cancel,
            production_write(&store),
        )
        .expect("a cancelled scan returns a report");

        assert!(second.cancelled, "the cancel landed before the held writes");
        assert_eq!(second.removed, 0);
        assert_eq!(second.unreadable, 0, "no held row was written");
        assert!(
            store
                .triage_item(&gone.to_string_lossy())
                .expect("read the row")
                .is_some(),
            "the deleted file keeps its row"
        );
        assert!(
            store
                .triage_item(&corrupt.to_string_lossy())
                .expect("read the row")
                .is_none(),
            "the held row was not written"
        );
        assert!(
            !second
                .skipped_paths
                .iter()
                .any(|skip| path_key(&skip.path) == path_key(&drive)),
            "the before-held check stops before the root check adds its skip"
        );
        assert!(
            moved.join("corrupt.wav").exists(),
            "the rename really happened"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// The production held-row write, for the seam in tests that do not drive it.
    fn production_write<'a>(
        store: &'a Store,
    ) -> impl Fn(&TriageItem) -> Result<(), crate::store::StoreError> + 'a {
        move |item| store.upsert_triage_item(item)
    }

    #[test]
    fn a_cancel_in_the_held_writes_stops_with_true_counts() {
        let dir = temp_dir("cancelheldloop");
        for name in ["c1.wav", "c2.wav", "c3.wav"] {
            fs::write(dir.join(name), b"not audio").expect("write a corrupt file");
        }
        let store = Store::open(dir.join("rows.db")).expect("open the store");
        let roots = vec![dir.clone()];

        use std::cell::Cell;
        let writes = Cell::new(0usize);
        let cancel = AtomicBool::new(false);
        let report = scan_roots_with_hooks(
            &store,
            &roots,
            visit,
            has_proof_gone,
            &mut |_| {},
            &cancel,
            |item| {
                let result = store.upsert_triage_item(item);
                if result.is_ok() {
                    let count = writes.get() + 1;
                    writes.set(count);
                    if count == 2 {
                        cancel.store(true, Ordering::Relaxed);
                    }
                }
                result
            },
        )
        .expect("a cancelled scan returns a report");

        assert!(report.cancelled, "the cancel landed in the held writes");
        assert_eq!(report.removed, 0);
        assert_eq!(report.unreadable, 2, "the count holds only written rows");
        assert_eq!(writes.get(), 2);
        for name in ["c1.wav", "c2.wav"] {
            let row = store
                .triage_item(&dir.join(name).to_string_lossy())
                .expect("read the row")
                .expect("a written held row stands");
            assert_eq!(row.verdict, Verdict::Unreadable);
        }
        assert!(
            store
                .triage_item(&dir.join("c3.wav").to_string_lossy())
                .expect("read the row")
                .is_none(),
            "the third held row was not written"
        );

        let repair = scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false))
            .expect("the repair scan");
        assert!(!repair.cancelled);
        assert_eq!(repair.unreadable, 3, "the repair scan writes each held row");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_cancel_at_the_last_held_write_deletes_no_row() {
        let dir = temp_dir("cancelbeforedelete");
        let keep = dir.join("keep.wav");
        let gone = dir.join("gone.wav");
        write_tone_wav(&keep);
        write_tone_wav(&gone);
        let store = Store::open(dir.join("rows.db")).expect("open the store");
        let roots = vec![dir.clone()];

        let first = scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false))
            .expect("the first scan");
        assert_eq!(first.scanned, 2);
        fs::remove_file(&gone).expect("delete one file");
        let corrupt_a = dir.join("a-corrupt.wav");
        let corrupt_b = dir.join("b-corrupt.wav");
        fs::write(&corrupt_a, b"not audio").expect("write a corrupt file");
        fs::write(&corrupt_b, b"not audio").expect("write a corrupt file");

        let cancel = AtomicBool::new(false);
        let report = scan_roots_with_hooks(
            &store,
            &roots,
            visit,
            has_proof_gone,
            &mut |_| {},
            &cancel,
            |item| {
                let result = store.upsert_triage_item(item);
                if result.is_ok() && item.path.contains("b-corrupt") {
                    cancel.store(true, Ordering::Relaxed);
                }
                result
            },
        )
        .expect("a cancelled scan returns a report");

        assert!(report.cancelled, "the cancel landed at the last held write");
        assert_eq!(report.removed, 0, "the delete never ran");
        assert_eq!(report.unreadable, 2, "each held row stands written");
        assert!(
            store
                .triage_item(&gone.to_string_lossy())
                .expect("read the row")
                .is_some(),
            "the deleted file keeps its row"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn is_gone_decides_by_kind_or_absence() {
        use std::io::ErrorKind;

        assert!(is_gone(Some(ErrorKind::NotFound), false));
        assert!(is_gone(Some(ErrorKind::NotFound), true));
        assert!(is_gone(Some(ErrorKind::PermissionDenied), true));
        assert!(!is_gone(Some(ErrorKind::PermissionDenied), false));
        assert!(!is_gone(Some(ErrorKind::Other), false));
        assert!(is_gone(None, true));
        assert!(!is_gone(None, false));
    }

    #[test]
    fn a_path_that_vanishes_mid_scan_loses_its_row_in_the_same_scan() {
        let dir = temp_dir("vanished");
        let file = dir.join("a.wav");
        fs::write(&file, b"not an audio stream").expect("write the file");
        let store = Store::open(dir.join("rows.db")).expect("open the store");
        let roots = vec![dir.clone()];

        let first = scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false))
            .expect("the first scan stores the row");
        assert_eq!(first.scanned, 1);

        // The walk still collects the file, but the read finds it gone. The seam removes the file
        // before it answers `Gone`, so the removal pass sees the same proof a real vanished file
        // gives. A file that still exists keeps its row under the proof rule.
        let second = scan_roots_with(&store, &roots, |path, _| {
            let _ = fs::remove_file(path);
            Visit::Gone
        })
        .expect("the second scan");

        assert_eq!(
            second.removed, 1,
            "the row of a path that returned Gone must go in this scan, not the next"
        );
        assert!(store
            .triage_item(&file.to_string_lossy())
            .expect("read the row")
            .is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn path_keys_compare_by_component_on_every_platform() {
        let music = path_key(Path::new("Music"));
        assert!(key_starts_with(
            &path_key(Path::new("Music/song.wav")),
            &music
        ));
        assert!(!key_starts_with(
            &path_key(Path::new("Music2/song.wav")),
            &music
        ));
        assert!(!key_starts_with(
            &music,
            &path_key(Path::new("Music/song.wav"))
        ));
    }

    #[cfg(windows)]
    #[test]
    fn path_keys_ignore_case_and_separators_on_windows() {
        assert_eq!(
            path_key(Path::new("C:\\Music\\Song.WAV")),
            path_key(Path::new("c:/music/song.wav"))
        );
        assert_eq!(
            path_key(Path::new("C:\\Music")),
            path_key(Path::new("C:\\Music\\"))
        );
    }

    #[cfg(unix)]
    #[test]
    fn path_keys_stay_exact_on_unix() {
        assert_ne!(
            path_key(Path::new("/Music/song.wav")),
            path_key(Path::new("/music/song.wav"))
        );
        assert_eq!(
            path_key(Path::new("/Music/song.wav")),
            path_key(Path::new("/Music/song.wav"))
        );
    }

    #[test]
    fn known_lossless_and_lossy_codecs_are_classified() {
        assert_eq!(is_lossless(CODEC_ID_FLAC, Path::new("x")), Some(true));
        assert_eq!(is_lossless(CODEC_ID_ALAC, Path::new("x")), Some(true));
        assert_eq!(is_lossless(CODEC_ID_PCM_S16LE, Path::new("x")), Some(true));
        assert_eq!(is_lossless(CODEC_ID_MP3, Path::new("x")), Some(false));
        assert_eq!(is_lossless(CODEC_ID_OPUS, Path::new("x")), Some(false));
    }
}
