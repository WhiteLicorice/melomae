//! Task 16 scan behavior: the folder walk, the incremental rescan, the row removal, and the proof
//! that a scan never writes an input file. Task 44 adds the unreadable file and the unopenable
//! folder: one bad path must not stop the scan.
//!
//! Every input file is built in test setup and removed in teardown. Nothing is committed.

mod common;
mod setup;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use melomae_core::store::{Store, Verdict};
use melomae_core::triage::{scan_roots, triage_file, ScanProgress, ANALYSIS_VERSION};

use common::{log_sweep, sine, write_wav_f32};
use setup::{long_path_form, Calibration, TempDir};

/// A temporary database file that is deleted when it drops.
struct TempDb {
    path: PathBuf,
}

impl TempDb {
    fn new(tag: &str) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};

        static COUNTER: AtomicU64 = AtomicU64::new(0);

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
        let mut path = long_path_form(&std::env::temp_dir());
        path.push(format!(
            "melomae-triage-{tag}-{}-{nanos}-{sequence}.db",
            std::process::id()
        ));
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDb {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
        for suffix in ["-journal", "-wal", "-shm"] {
            let mut sidecar = self.path.clone().into_os_string();
            sidecar.push(suffix);
            let _ = fs::remove_file(PathBuf::from(sidecar));
        }
    }
}

/// Write a short synthesized WAV so a scan has a decodable file to read.
fn write_fixture(dir: &TempDir, name: &str, rate: u32, seconds: f64) {
    write_fixture_at(&dir.join(name), rate, seconds);
}

/// Write the synthesized WAV to one path, creating its folder.
fn write_fixture_at(path: &Path, rate: u32, seconds: f64) {
    let frames = (f64::from(rate) * seconds).round() as usize;
    let sweep = log_sweep(rate, 50.0, 15_000.0, 0.4, frames);
    let tone = sine(rate, 440.0, 0.2, frames);
    let mixed = sweep
        .iter()
        .zip(&tone)
        .map(|(a, b)| a + b)
        .collect::<Vec<f32>>();
    write_wav_f32(path, rate, &[mixed]);
}

/// Every file under `dir`, with its bytes and its modification time, keyed by path.
fn snapshot(dir: &Path) -> BTreeMap<PathBuf, (Vec<u8>, SystemTime)> {
    let mut files = BTreeMap::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(current) = pending.pop() {
        for entry in fs::read_dir(&current).expect("read the snapshot directory") {
            let path = entry.expect("read a snapshot entry").path();
            if path.is_dir() {
                pending.push(path);
            } else {
                let bytes = fs::read(&path).expect("read a snapshot file");
                let modified = fs::metadata(&path)
                    .expect("stat a snapshot file")
                    .modified()
                    .expect("read a modification time");
                files.insert(path, (bytes, modified));
            }
        }
    }
    files
}

#[test]
fn triage_scan_leaves_every_input_file_unchanged() {
    let dir = TempDir::new("melomae-triage-nowrite");
    write_fixture(&dir, "a.wav", 44_100, 1.0);
    write_fixture(&dir, "b.wav", 48_000, 0.5);
    write_fixture(&dir, "nested/c.wav", 44_100, 0.75);

    let before = snapshot(dir.path());

    let db = TempDb::new("nowrite");
    let store = Store::open(db.path()).unwrap();
    let report = scan_roots(
        &store,
        &[dir.path().to_path_buf()],
        &mut |_| {},
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(report.scanned, 3, "the walk must find all three files");

    let after = snapshot(dir.path());
    assert_eq!(
        before.keys().collect::<Vec<_>>(),
        after.keys().collect::<Vec<_>>(),
        "the scan must not add or remove files"
    );
    for (path, (bytes, modified)) in &before {
        let (after_bytes, after_modified) = after.get(path).expect("the file must still exist");
        assert_eq!(bytes, after_bytes, "{} changed its bytes", path.display());
        assert_eq!(
            modified,
            after_modified,
            "{} changed its modification time",
            path.display()
        );
    }
}

#[test]
fn triage_scan_reads_only_changed_files_on_a_rescan() {
    let dir = TempDir::new("melomae-triage-rescan");
    write_fixture(&dir, "a.wav", 44_100, 0.5);
    write_fixture(&dir, "b.wav", 44_100, 0.5);
    write_fixture(&dir, "c.wav", 44_100, 0.5);

    let db = TempDb::new("rescan");
    let store = Store::open(db.path()).unwrap();
    let roots = [dir.path().to_path_buf()];

    let first = scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false)).unwrap();
    assert_eq!(first.scanned, 3);
    assert_eq!(first.skipped, 0);

    // Change only b.wav: a new length, and a modification time one hour ahead.
    write_fixture(&dir, "b.wav", 44_100, 0.9);
    let ahead = SystemTime::now() + std::time::Duration::from_secs(3600);
    fs::File::options()
        .write(true)
        .open(dir.join("b.wav"))
        .unwrap()
        .set_modified(ahead)
        .unwrap();

    let second = scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false)).unwrap();
    assert_eq!(
        second.scanned, 1,
        "only the changed file is read on a rescan"
    );
    assert_eq!(second.skipped, 2, "the unchanged files are skipped");
    assert_eq!(second.removed, 0);
}

/// A row with an old analysis version reads again at the next scan, even with no file change.
#[test]
fn triage_scan_reads_a_file_again_when_its_stored_version_is_old() {
    let dir = TempDir::new("melomae-triage-oldversion");
    write_fixture(&dir, "a.wav", 44_100, 0.5);

    let db = TempDb::new("oldversion");
    let store = Store::open(db.path()).unwrap();
    let roots = [dir.path().to_path_buf()];

    let first = scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false)).unwrap();
    assert_eq!(first.scanned, 1);
    let path = dir.join("a.wav").to_string_lossy().into_owned();
    let current = store
        .triage_item(&path)
        .unwrap()
        .expect("the file has a row");
    assert_eq!(
        current.analysis_version, ANALYSIS_VERSION,
        "a fresh row holds the current version"
    );

    let mut old = current.clone();
    old.analysis_version = ANALYSIS_VERSION - 1;
    store.upsert_triage_item(&old).unwrap();

    let second = scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false)).unwrap();
    assert_eq!(
        second.scanned, 1,
        "an old version reads the file again with no file change"
    );
    assert_eq!(second.skipped, 0);
    let row = store
        .triage_item(&path)
        .unwrap()
        .expect("the file has a row");
    assert_eq!(
        row.analysis_version, ANALYSIS_VERSION,
        "the rescan stores the current version"
    );
    assert_eq!(row.verdict, current.verdict);

    let third = scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false)).unwrap();
    assert_eq!(
        third.scanned, 0,
        "the current version skips an unchanged file"
    );
    assert_eq!(third.skipped, 1);
}

/// The public scan reports both phases and stops between files on a cancel.
#[test]
fn triage_scan_reports_progress_and_cancels_between_files() {
    let dir = TempDir::new("melomae-triage-progress");
    write_fixture(&dir, "a.wav", 44_100, 0.5);
    write_fixture(&dir, "b.wav", 44_100, 0.5);
    write_fixture(&dir, "c.wav", 44_100, 0.5);

    let db = TempDb::new("progress");
    let store = Store::open(db.path()).unwrap();
    let roots = [dir.path().to_path_buf()];

    let events = RefCell::new(Vec::new());
    let cancel = AtomicBool::new(false);
    let report = scan_roots(
        &store,
        &roots,
        &mut |event| {
            let stop = matches!(event, ScanProgress::Visiting { done: 1, .. });
            events.borrow_mut().push(event);
            if stop {
                cancel.store(true, Ordering::Relaxed);
            }
        },
        &cancel,
    )
    .unwrap();

    assert!(report.cancelled);
    assert_eq!(report.scanned, 1);
    assert_eq!(report.removed, 0);
    let events = events.borrow();
    assert_eq!(
        events.last(),
        Some(&ScanProgress::Visiting { done: 1, total: 3 }),
        "events: {events:?}"
    );
    assert!(
        events.contains(&ScanProgress::Found(3)),
        "the walk reports the total: {events:?}"
    );
    drop(events);

    let repair = scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false)).unwrap();
    assert!(!repair.cancelled);
    assert_eq!(repair.scanned, 2);
    assert_eq!(repair.skipped, 1);
}

#[test]
fn triage_scan_removes_rows_for_deleted_files() {
    let dir = TempDir::new("melomae-triage-remove");
    write_fixture(&dir, "keep.wav", 44_100, 0.4);
    write_fixture(&dir, "gone.wav", 44_100, 0.4);

    let db = TempDb::new("remove");
    let store = Store::open(db.path()).unwrap();
    let roots = [dir.path().to_path_buf()];
    scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false)).unwrap();

    fs::remove_file(dir.join("gone.wav")).unwrap();
    let report = scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false)).unwrap();

    assert_eq!(report.removed, 1);
    assert_eq!(report.scanned, 0);
    assert_eq!(report.skipped, 1);
    assert!(store
        .triage_item(&dir.join("gone.wav").to_string_lossy())
        .unwrap()
        .is_none());
    assert!(store
        .triage_item(&dir.join("keep.wav").to_string_lossy())
        .unwrap()
        .is_some());
}

#[test]
fn an_he_aac_file_stores_the_container_rate() {
    use std::process::Command;

    let dir = TempDir::new("melomae-heaac");
    let rate = 24_000u32;
    let frames = (rate * 4) as usize;
    let sweep = log_sweep(rate, 20.0, 8_000.0, 0.4, frames);
    let source = dir.join("core24.wav");
    write_wav_f32(&source, rate, &[sweep.clone(), sweep]);
    let target = dir.join("core24.m4a");
    let output = Command::new(setup::ffmpeg())
        .args(["-hide_banner", "-loglevel", "error", "-y"])
        .args(["-i", &source.display().to_string()])
        .args(["-c:a", "aac", "-b:a", "64k"])
        .arg(&target)
        .output()
        .expect("run ffmpeg");
    assert!(
        output.status.success(),
        "ffmpeg failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    // Stand in for implicit HE-AAC signaling. The decoder keeps the 24 kHz core
    // rate. The container sample entry then carries twice that rate, as an
    // SBR stream signals it.
    let mut bytes = fs::read(&target).expect("read the AAC file");
    let mp4a = bytes
        .windows(4)
        .position(|window| window == b"mp4a")
        .expect("find the mp4a sample entry");
    let core_rate_field: [u8; 4] = [0x5D, 0xC0, 0x00, 0x00];
    let at = bytes[mp4a..]
        .windows(4)
        .position(|window| window == core_rate_field)
        .map(|index| index + mp4a)
        .expect("find the sample-rate field");
    bytes[at..at + 4].copy_from_slice(&[0xBB, 0x80, 0x00, 0x00]);
    fs::write(&target, &bytes).expect("write the patched AAC file");

    let item = triage_file(&target).expect("triage the stand-in");
    assert_eq!(item.sample_rate_hz, Some(48_000));
    let duration = item.duration_seconds.expect("a duration");
    assert!(
        (duration - 4.0).abs() < 0.1,
        "duration {duration} s comes from the decoded frames"
    );
}

#[test]
fn e2e_triage_scan_a_folder_into_the_store() {
    let calibration = Calibration::build();
    let db = TempDb::new("e2e");
    let store = Store::open(db.path()).unwrap();

    let report = scan_roots(
        &store,
        &[calibration.dir().to_path_buf()],
        &mut |_| {},
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(
        report.scanned, 9,
        "the folder holds the source and the eight fixtures"
    );
    assert_eq!(report.skipped, 0);

    let mut rows = store.triage_items().unwrap();
    rows.sort_by(|a, b| a.path.cmp(&b.path));
    assert_eq!(rows.len(), 9);

    for row in &rows {
        assert!(
            row.spectral_cutoff_hz.is_some(),
            "{} must have a measured cutoff",
            row.path
        );
        assert!(row.duration_seconds.is_some());
        assert!(row.sample_rate_hz.is_some());
    }

    let mp3_320 = rows
        .iter()
        .find(|row| row.path.ends_with("cal_mp3_320.mp3"))
        .expect("the 320 kb/s MP3 row");
    assert_eq!(mp3_320.verdict, Verdict::LowBenefit);

    let flac_from_mp3 = rows
        .iter()
        .find(|row| row.path.ends_with("cal_flac_from_mp3_128.flac"))
        .expect("the FLAC-from-MP3 row");
    assert_eq!(flac_from_mp3.verdict, Verdict::SuspectLossless);

    let lossless = rows
        .iter()
        .find(|row| row.path.ends_with("cal_flac_lossless.flac"))
        .expect("the lossless FLAC row");
    assert_eq!(lossless.verdict, Verdict::Lossless);

    let source = rows
        .iter()
        .find(|row| row.path.ends_with("cal_source.wav"))
        .expect("the source WAV row");
    assert_eq!(source.verdict, Verdict::Lossless);

    // The stored row matches a direct triage of the same file. The scan time differs by design.
    // A direct triage holds no scan root. The scan writes the added folder on the row.
    let mut direct = triage_file(&calibration.path("cal_mp3_320.mp3")).unwrap();
    direct.scanned_at = mp3_320.scanned_at;
    assert_eq!(mp3_320.scan_root, stored_scan_root(calibration.dir()));
    direct.scan_root = mp3_320.scan_root.clone();
    assert_eq!(&direct, mp3_320);
}

#[test]
fn triage_scan_of_1000_files_scans_and_stores_each_file() {
    let dir = TempDir::new("melomae-triage-1000");
    for index in 0..1000 {
        write_fixture(&dir, &format!("f{index:04}.wav"), 44_100, 0.2);
    }

    let db = TempDb::new("1000");
    let store = Store::open(db.path()).unwrap();

    let started = Instant::now();
    let report = scan_roots(
        &store,
        &[dir.path().to_path_buf()],
        &mut |_| {},
        &AtomicBool::new(false),
    )
    .unwrap();
    let elapsed = started.elapsed();

    eprintln!(
        "1000-file scan: {:?} for {} files ({:.1} files/s)",
        elapsed,
        report.scanned,
        report.scanned as f64 / elapsed.as_secs_f64()
    );

    assert_eq!(report.scanned, 1000);
    assert_eq!(store.triage_items().unwrap().len(), 1000);
}

// --- Task 44: one unreadable file or folder must not stop the scan ---------------------------

/// A deny on one permission of a temporary path, removed when the guard drops.
///
/// The scan runs in the test process, so the deny names the account that runs the test. Windows
/// denies the right with `icacls`: `(RD)` stops a folder listing and `(R)` stops a file read. Unix
/// clears the mode bits. A root user ignores both, so the tests skip there.
mod deny {
    use std::path::{Path, PathBuf};

    pub struct DeniedPath {
        path: PathBuf,
        #[cfg(windows)]
        account: String,
        #[cfg(unix)]
        mode: u32,
    }

    #[cfg(windows)]
    impl DeniedPath {
        /// Stop the process from listing the folder.
        pub fn listing(dir: &Path) -> DeniedPath {
            DeniedPath::apply(dir, "RD")
        }

        /// Stop the process from reading the file's data.
        pub fn read(file: &Path) -> DeniedPath {
            DeniedPath::apply(file, "R")
        }

        fn apply(path: &Path, right: &str) -> DeniedPath {
            use std::process::Command;

            let account = account();
            let status = Command::new("icacls")
                .arg(path)
                .arg("/deny")
                .arg(format!("{account}:({right})"))
                .status()
                .expect("run icacls to deny a right");
            assert!(
                status.success(),
                "icacls must deny ({right}) on {}",
                path.display()
            );
            DeniedPath {
                path: path.to_path_buf(),
                account,
            }
        }
    }

    #[cfg(windows)]
    impl Drop for DeniedPath {
        fn drop(&mut self) {
            use std::process::Command;

            let _ = Command::new("icacls")
                .arg(&self.path)
                .arg("/remove:d")
                .arg(&self.account)
                .status();
        }
    }

    /// The account that runs the test, in the `domain\user` form that `icacls` accepts.
    #[cfg(windows)]
    fn account() -> String {
        use std::process::Command;

        let output = Command::new("whoami").output().expect("run whoami");
        assert!(output.status.success(), "whoami must report the account");
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    /// Whether a deny stops this user. Windows always denies.
    #[cfg(windows)]
    pub fn deny_blocks_this_user() -> bool {
        true
    }

    #[cfg(unix)]
    impl DeniedPath {
        /// Keep a folder listable but not traversable.
        ///
        /// Mode `0400` lets the process read the folder's names but refuses `stat` on each entry,
        /// which is the shape that lost every file inside it (B1).
        pub fn traversal(dir: &Path) -> DeniedPath {
            DeniedPath::apply_mode(dir, 0o400)
        }

        /// Stop the process from listing the folder.
        pub fn listing(dir: &Path) -> DeniedPath {
            DeniedPath::apply_mode(dir, 0o000)
        }

        /// Stop the process from reading the file's data.
        pub fn read(file: &Path) -> DeniedPath {
            DeniedPath::apply_mode(file, 0o000)
        }

        fn apply_mode(path: &Path, bits: u32) -> DeniedPath {
            use std::fs;
            use std::os::unix::fs::PermissionsExt;

            let mode = fs::metadata(path)
                .expect("stat the path to deny")
                .permissions()
                .mode();
            fs::set_permissions(path, fs::Permissions::from_mode(bits)).expect("set the mode bits");
            DeniedPath {
                path: path.to_path_buf(),
                mode,
            }
        }
    }

    #[cfg(unix)]
    impl Drop for DeniedPath {
        fn drop(&mut self) {
            use std::fs;
            use std::os::unix::fs::PermissionsExt;

            let _ = fs::set_permissions(&self.path, fs::Permissions::from_mode(self.mode));
        }
    }

    /// Whether a deny stops this user. A root user reads and lists anything.
    #[cfg(unix)]
    pub fn deny_blocks_this_user() -> bool {
        use std::process::Command;

        Command::new("id")
            .arg("-u")
            .output()
            .map(|output| String::from_utf8_lossy(&output.stdout).trim() != "0")
            .unwrap_or(false)
    }
}

#[test]
fn triage_scan_gives_a_corrupt_file_an_unreadable_row() {
    let dir = TempDir::new("melomae-triage-corrupt");
    write_fixture(&dir, "good.wav", 44_100, 0.4);
    fs::write(dir.join("broken.mp3"), b"this is not an MP3 stream").unwrap();

    let db = TempDb::new("corrupt");
    let store = Store::open(db.path()).unwrap();
    let report = scan_roots(
        &store,
        &[dir.path().to_path_buf()],
        &mut |_| {},
        &AtomicBool::new(false),
    )
    .expect("the scan must not fail");

    assert_eq!(report.scanned, 2, "both files get a row");
    assert_eq!(
        report.unreadable, 1,
        "the corrupt file is the unreadable one"
    );

    let broken = store
        .triage_item(&dir.join("broken.mp3").to_string_lossy())
        .unwrap()
        .expect("the corrupt file has a row");
    assert_eq!(broken.verdict, Verdict::Unreadable);
    assert!(
        broken.reason.is_some_and(|reason| !reason.is_empty()),
        "the row carries the reason"
    );

    let good = store
        .triage_item(&dir.join("good.wav").to_string_lossy())
        .unwrap()
        .expect("the good file has a row");
    assert_ne!(good.verdict, Verdict::Unreadable);
}

#[test]
fn triage_scan_gives_an_unopenable_file_an_unreadable_row() {
    if !deny::deny_blocks_this_user() {
        eprintln!("skip: this user ignores a deny, so the file stays readable");
        return;
    }
    let dir = TempDir::new("melomae-triage-noread");
    write_fixture(&dir, "good.wav", 44_100, 0.4);
    write_fixture(&dir, "locked.wav", 44_100, 0.4);
    let _denied = deny::DeniedPath::read(&dir.join("locked.wav"));

    let db = TempDb::new("noread");
    let store = Store::open(db.path()).unwrap();
    let report = scan_roots(
        &store,
        &[dir.path().to_path_buf()],
        &mut |_| {},
        &AtomicBool::new(false),
    )
    .expect("the scan must not fail");

    assert_eq!(report.scanned, 2, "both files get a row");
    assert_eq!(
        report.unreadable, 1,
        "the denied file is the unreadable one"
    );

    let locked = store
        .triage_item(&dir.join("locked.wav").to_string_lossy())
        .unwrap()
        .expect("the file that cannot be opened has a row");
    assert_eq!(locked.verdict, Verdict::Unreadable);
    assert!(locked.reason.is_some(), "the row carries the reason");
}

#[test]
fn triage_scan_retries_a_file_that_is_readable_again() {
    if !deny::deny_blocks_this_user() {
        eprintln!("skip: this user ignores a deny, so the file stays readable");
        return;
    }
    let dir = TempDir::new("melomae-triage-retry");
    write_fixture(&dir, "locked.wav", 44_100, 0.4);
    let locked = dir.join("locked.wav");

    let db = TempDb::new("retry");
    let store = Store::open(db.path()).unwrap();
    let roots = [dir.path().to_path_buf()];

    // The guard drops on unwind, so a failed assert still lifts the deny.
    let denied = deny::DeniedPath::read(&locked);
    let first = scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false))
        .expect("the first scan must not fail");
    assert_eq!(first.scanned, 1, "the denied file gets a row");
    assert_eq!(first.unreadable, 1, "the denied file is unreadable");
    let row = store
        .triage_item(&locked.to_string_lossy())
        .unwrap()
        .expect("the denied file has a row");
    assert_eq!(row.verdict, Verdict::Unreadable);

    drop(denied);
    let second = scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false))
        .expect("the second scan must not fail");
    assert_eq!(
        second.scanned, 1,
        "a file that is readable again is read on the next scan"
    );
    assert_eq!(second.unreadable, 0, "the file decodes on the next scan");
    let row = store
        .triage_item(&locked.to_string_lossy())
        .unwrap()
        .expect("the file keeps its row");
    assert_ne!(
        row.verdict,
        Verdict::Unreadable,
        "the readable file gets a real verdict"
    );
}

#[test]
fn triage_scan_records_an_unopenable_folder_and_continues() {
    if !deny::deny_blocks_this_user() {
        eprintln!("skip: this user ignores a deny, so the folder stays readable");
        return;
    }
    let dir = TempDir::new("melomae-triage-nolist");
    write_fixture(&dir, "ok.wav", 44_100, 0.4);
    write_fixture_at(&dir.path().join("locked").join("hidden.wav"), 44_100, 0.4);
    let _denied = deny::DeniedPath::listing(&dir.join("locked"));

    let db = TempDb::new("nolist");
    let store = Store::open(db.path()).unwrap();
    let report = scan_roots(
        &store,
        &[dir.path().to_path_buf()],
        &mut |_| {},
        &AtomicBool::new(false),
    )
    .expect("the scan must not fail");

    assert_eq!(report.scanned, 1, "the readable file is still triaged");
    assert_eq!(
        report.skipped_paths.len(),
        1,
        "the folder is one recorded skip"
    );
    assert_eq!(report.skipped_paths[0].path, dir.join("locked"));
    assert!(
        !report.skipped_paths[0].reason.is_empty(),
        "the skip carries the reason"
    );
    let ok = store
        .triage_item(&dir.join("ok.wav").to_string_lossy())
        .unwrap()
        .expect("the readable file has a row");
    assert_ne!(ok.verdict, Verdict::Unreadable);
}

#[test]
fn triage_scan_keeps_the_rows_of_an_unopenable_folder() {
    if !deny::deny_blocks_this_user() {
        eprintln!("skip: this user ignores a deny, so the folder stays readable");
        return;
    }
    let dir = TempDir::new("melomae-triage-keep-rows");
    write_fixture(&dir, "ok.wav", 44_100, 0.4);
    write_fixture_at(&dir.path().join("locked").join("hidden.wav"), 44_100, 0.4);

    let db = TempDb::new("keep-rows");
    let store = Store::open(db.path()).unwrap();
    let roots = [dir.path().to_path_buf()];

    let first = scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false))
        .expect("the first scan must not fail");
    assert_eq!(
        first.scanned, 2,
        "both files are triaged while the folder opens"
    );

    let _denied = deny::DeniedPath::listing(&dir.join("locked"));
    let second = scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false))
        .expect("the second scan must not fail");

    assert_eq!(second.scanned, 0, "the readable file is unchanged");
    assert_eq!(second.skipped, 1);
    assert_eq!(
        second.removed, 0,
        "a folder that cannot be opened is not a deletion"
    );
    let hidden = store
        .triage_item(
            &dir.path()
                .join("locked")
                .join("hidden.wav")
                .to_string_lossy(),
        )
        .unwrap();
    assert!(
        hidden.is_some(),
        "the row of the file inside the unopened folder stays"
    );
}

#[test]
fn triage_scan_fails_when_no_root_opens() {
    let dir = TempDir::new("melomae-triage-no-root");
    let db = TempDb::new("no-root");
    let store = Store::open(db.path()).unwrap();

    let error = scan_roots(
        &store,
        &[dir.join("absent")],
        &mut |_| {},
        &AtomicBool::new(false),
    )
    .expect_err("a scan with no openable root must fail");
    assert!(
        error.to_string().contains("absent"),
        "the error names the root: {error}"
    );
}

#[test]
fn triage_scan_records_a_missing_root_beside_a_readable_one() {
    let dir = TempDir::new("melomae-triage-one-root");
    write_fixture(&dir, "ok.wav", 44_100, 0.4);

    let db = TempDb::new("one-root");
    let store = Store::open(db.path()).unwrap();
    let missing = dir.join("absent");

    let report = scan_roots(
        &store,
        &[dir.path().to_path_buf(), missing.clone()],
        &mut |_| {},
        &AtomicBool::new(false),
    )
    .expect("one openable root is enough");

    assert_eq!(report.scanned, 1, "the readable root is still triaged");
    assert_eq!(report.skipped_paths.len(), 1);
    assert_eq!(report.skipped_paths[0].path, missing);
    assert!(
        report.skipped_paths[0].not_found,
        "a missing root is absent, so it protects no rows"
    );
}

// --- Round 2: B1 and N1 ----------------------------------------------------------------------

/// A folder whose names can be listed but whose entries cannot be `stat`ed.
///
/// Mode `0400` on a folder grants the read bit and not the execute bit, so `read_dir` returns the
/// names while `fs::metadata` on each entry fails with `PermissionDenied`. `Path::is_file` and
/// `Path::is_dir` both answer `false` to that failure, which is how the walk lost every file the
/// folder holds (B1). A root user ignores the mode, so the test skips there.
#[cfg(unix)]
#[test]
fn triage_scan_reports_the_files_of_a_folder_it_cannot_traverse() {
    if !deny::deny_blocks_this_user() {
        eprintln!("skip: this user ignores a mode, so the folder stays traversable");
        return;
    }
    let dir = TempDir::new("melomae-triage-notraverse");
    write_fixture(&dir, "ok.wav", 44_100, 0.4);
    write_fixture_at(&dir.path().join("locked").join("hidden.wav"), 44_100, 0.4);
    let hidden = dir.path().join("locked").join("hidden.wav");

    let db = TempDb::new("notraverse");
    let store = Store::open(db.path()).unwrap();
    let roots = [dir.path().to_path_buf()];

    let first = scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false))
        .expect("the first scan must not fail");
    assert_eq!(
        first.scanned, 2,
        "both files are triaged while the folder opens"
    );

    let _denied = deny::DeniedPath::traversal(&dir.join("locked"));
    let second = scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false))
        .expect("the scan must not fail");

    assert_eq!(
        second.removed, 0,
        "a folder whose entries cannot be stat'ed is not a deletion"
    );
    let row = store
        .triage_item(&hidden.to_string_lossy())
        .unwrap()
        .expect("the row of a file in the untraversable folder stays");
    assert_eq!(
        row.verdict,
        Verdict::Unreadable,
        "the scan reports the file it cannot stat as unreadable"
    );
    assert!(
        row.reason.is_some_and(|reason| !reason.is_empty()),
        "the row carries the operating system's reason"
    );
}

/// Rows under a folder whose entries cannot be `stat`ed stay in the store.
///
/// The outer folder has mode `0400`. The scan can list its names, but `metadata` fails on each
/// entry with `PermissionDenied`. One entry is a plain subfolder and one entry is a subfolder with
/// an audio extension in its name. Neither entry is a deletion, so the rows below both stay. The
/// mode guard restores the mode when it drops, also on a failed assert.
#[cfg(unix)]
#[test]
fn triage_scan_keeps_rows_under_a_folder_it_cannot_stat() {
    if !deny::deny_blocks_this_user() {
        eprintln!("skip: this user ignores a mode, so the folder stays traversable");
        return;
    }
    let dir = TempDir::new("melomae-triage-nostat");
    write_fixture(&dir, "ok.wav", 44_100, 0.4);
    write_fixture_at(
        &dir.path().join("locked").join("sub").join("deep.wav"),
        44_100,
        0.4,
    );
    write_fixture_at(
        &dir.path().join("locked").join("pack.mp3").join("inner.wav"),
        44_100,
        0.4,
    );
    write_fixture_at(&dir.path().join("locked").join("hidden.wav"), 44_100, 0.4);
    let deep = dir.path().join("locked").join("sub").join("deep.wav");
    let inner = dir.path().join("locked").join("pack.mp3").join("inner.wav");

    let db = TempDb::new("nostat");
    let store = Store::open(db.path()).unwrap();
    let roots = [dir.path().to_path_buf()];

    let first = scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false))
        .expect("the first scan must not fail");
    assert_eq!(
        first.scanned, 4,
        "every file is triaged while the folder opens"
    );

    let _denied = deny::DeniedPath::traversal(&dir.join("locked"));
    let second = scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false))
        .expect("the second scan must not fail");

    assert_eq!(
        second.removed, 0,
        "a folder whose entries cannot be stat'ed is not a deletion"
    );
    assert!(
        store
            .triage_item(&deep.to_string_lossy())
            .unwrap()
            .is_some(),
        "the row under the plain subfolder stays"
    );
    assert!(
        store
            .triage_item(&inner.to_string_lossy())
            .unwrap()
            .is_some(),
        "the row under the audio-named subfolder stays"
    );
    assert!(
        store
            .triage_item(&dir.path().join("locked").join("pack.mp3").to_string_lossy())
            .unwrap()
            .is_none(),
        "a folder gets no triage row of its own"
    );
}

/// A file root that was deleted is a deletion, not a folder that could not be opened.
///
/// The stored row used to survive forever: `collect_files` records the missing root as a skip, and
/// the removal pass read every skip as an unopened folder (N1).
#[test]
fn triage_scan_removes_the_row_of_a_deleted_file_root() {
    let dir = TempDir::new("melomae-triage-gone-root");
    write_fixture(&dir, "one.wav", 44_100, 0.4);
    write_fixture(&dir, "ok.wav", 44_100, 0.4);
    let gone = dir.join("one.wav");
    let ok = dir.join("ok.wav");

    let db = TempDb::new("gone-root");
    let store = Store::open(db.path()).unwrap();
    let roots = [gone.clone(), ok.clone()];

    let first = scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false))
        .expect("the first scan must not fail");
    assert_eq!(first.scanned, 2);

    fs::remove_file(&gone).unwrap();
    let second = scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false))
        .expect("one readable root is enough");

    assert_eq!(
        second.removed, 1,
        "the deleted file root's row is a deletion"
    );
    assert!(
        store
            .triage_item(&gone.to_string_lossy())
            .unwrap()
            .is_none(),
        "the deleted file root's row is gone"
    );
    assert!(
        store.triage_item(&ok.to_string_lossy()).unwrap().is_some(),
        "the readable file keeps its row"
    );
}

// --- A row goes only with proof that the file is gone ----------

/// Rows under a folder root that gives `NotFound` stay.
///
/// A missing folder root looks the same as an unplugged drive. The scan records the skip, but it
/// holds back every row strictly under the root. Only a row at the root path itself can go.
#[test]
fn triage_scan_keeps_rows_under_a_missing_folder_root() {
    let dir = TempDir::new("melomae-triage-missing-root");
    write_fixture(&dir, "music/song.wav", 44_100, 0.4);
    write_fixture(&dir, "other/ok.wav", 44_100, 0.4);
    let music = dir.join("music");
    let other = dir.join("other");
    let song = music.join("song.wav");

    let db = TempDb::new("missing-root");
    let store = Store::open(db.path()).unwrap();
    let first = scan_roots(
        &store,
        &[music.clone(), other.clone()],
        &mut |_| {},
        &AtomicBool::new(false),
    )
    .expect("the first scan");
    assert_eq!(first.scanned, 2);

    fs::rename(&music, dir.join("music-moved")).unwrap();
    assert_eq!(
        fs::metadata(&music).unwrap_err().kind(),
        std::io::ErrorKind::NotFound,
        "the moved root gives NotFound"
    );

    let second = scan_roots(
        &store,
        &[music.clone(), other.clone()],
        &mut |_| {},
        &AtomicBool::new(false),
    )
    .expect("one readable root is enough");
    assert_eq!(
        second.removed, 0,
        "a missing folder root is not proof that the files under it are gone"
    );
    assert!(
        second
            .skipped_paths
            .iter()
            .any(|skip| skip.path == music && skip.not_found),
        "the missing root is still reported as a skip: {:?}",
        second.skipped_paths
    );
    assert!(
        store
            .triage_item(&song.to_string_lossy())
            .unwrap()
            .is_some(),
        "the row under the missing root stays"
    );
}

/// Rows under a drive root that gives `NotFound` stay.
#[cfg(windows)]
#[test]
fn triage_scan_keeps_rows_under_a_missing_drive_root() {
    use melomae_core::store::TriageItem;
    use std::time::{SystemTime, UNIX_EPOCH};

    let dir = TempDir::new("melomae-triage-missing-drive");
    write_fixture(&dir, "ok.wav", 44_100, 0.4);

    let mut drive = None;
    for letter in ['Q', 'R', 'W', 'X', 'Y', 'Z', 'P', 'O', 'N', 'M'] {
        let root = PathBuf::from(format!("{letter}:\\"));
        if let Err(error) = fs::metadata(&root) {
            if error.kind() == std::io::ErrorKind::NotFound {
                drive = Some(root);
                break;
            }
        }
    }
    let Some(drive) = drive else {
        eprintln!("skip: no unused drive letter on this machine");
        return;
    };

    let db = TempDb::new("missing-drive");
    let store = Store::open(db.path()).unwrap();
    let fake_path = format!("{}music\\song.wav", drive.display());
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    store
        .upsert_triage_item(&TriageItem {
            path: fake_path.clone(),
            scan_root: None,
            size_bytes: 1000,
            modified_at: 1,
            container: Some("wav".into()),
            codec: Some("pcm".into()),
            bitrate_kbps: Some(100),
            sample_rate_hz: Some(44_100),
            bit_depth: Some(16),
            duration_seconds: Some(1.0),
            spectral_cutoff_hz: Some(20_000.0),
            verdict: Verdict::Restore,
            reason: None,
            scanned_at: now,
            analysis_version: 0,
        })
        .unwrap();

    let report = scan_roots(
        &store,
        &[dir.path().to_path_buf(), drive],
        &mut |_| {},
        &AtomicBool::new(false),
    )
    .expect("one readable root is enough");
    assert_eq!(
        report.removed, 0,
        "a missing drive root deletes no row under it"
    );
    assert!(
        store.triage_item(&fake_path).unwrap().is_some(),
        "the row under the missing drive stays"
    );
}

/// A stored row of a non-audio file root stays on a folder scan, and goes once the file is gone.
#[test]
fn triage_scan_keeps_a_non_audio_file_root_row_on_a_folder_scan() {
    let dir = TempDir::new("melomae-triage-nonaudio");
    let note = dir.join("notes.txt");
    fs::write(&note, b"not audio").unwrap();

    let db = TempDb::new("nonaudio");
    let store = Store::open(db.path()).unwrap();

    let first = scan_roots(
        &store,
        std::slice::from_ref(&note),
        &mut |_| {},
        &AtomicBool::new(false),
    )
    .expect("the file root scan");
    assert_eq!(
        first.scanned, 1,
        "a file root is triaged whatever its extension"
    );
    assert!(store
        .triage_item(&note.to_string_lossy())
        .unwrap()
        .is_some());

    let second = scan_roots(
        &store,
        &[dir.path().to_path_buf()],
        &mut |_| {},
        &AtomicBool::new(false),
    )
    .expect("the folder scan");
    assert_eq!(
        second.removed, 0,
        "the walk did not collect the file only because of its extension"
    );
    assert!(
        store
            .triage_item(&note.to_string_lossy())
            .unwrap()
            .is_some(),
        "the row of the existing non-audio file stays"
    );

    fs::remove_file(&note).unwrap();
    let third = scan_roots(
        &store,
        &[dir.path().to_path_buf()],
        &mut |_| {},
        &AtomicBool::new(false),
    )
    .expect("the scan after deletion");
    assert_eq!(
        third.removed, 1,
        "the deleted file has proof, so its row goes"
    );
    assert!(store
        .triage_item(&note.to_string_lossy())
        .unwrap()
        .is_none());
}

/// A root written in another case is the same folder on Windows. One row per file stays.
#[cfg(windows)]
#[test]
fn triage_scan_treats_a_case_differing_root_as_the_same_folder() {
    let dir = TempDir::new("melomae-triage-pathcase");
    write_fixture(&dir, "song.wav", 44_100, 0.4);
    write_fixture(&dir, "locked/hidden.wav", 44_100, 0.4);

    let db = TempDb::new("pathcase");
    let store = Store::open(db.path()).unwrap();
    let original = dir.path().to_path_buf();
    let first = scan_roots(
        &store,
        std::slice::from_ref(&original),
        &mut |_| {},
        &AtomicBool::new(false),
    )
    .expect("the first scan");
    assert_eq!(first.scanned, 2);

    let upper = PathBuf::from(original.to_string_lossy().to_uppercase());
    let second = scan_roots(&store, &[upper], &mut |_| {}, &AtomicBool::new(false))
        .expect("the upper-case root scan");
    assert_eq!(
        second.skipped, 2,
        "an unchanged file keeps its row under any case"
    );
    assert_eq!(second.removed, 0);
    assert_eq!(
        store.triage_items().unwrap().len(),
        2,
        "exactly one row stays for each file"
    );
}

/// A root written with forward slashes is the same folder on Windows.
#[cfg(windows)]
#[test]
fn triage_scan_treats_a_separator_differing_root_as_the_same_folder() {
    let dir = TempDir::new("melomae-triage-pathsep");
    write_fixture(&dir, "song.wav", 44_100, 0.4);
    write_fixture(&dir, "locked/hidden.wav", 44_100, 0.4);

    let db = TempDb::new("pathsep");
    let store = Store::open(db.path()).unwrap();
    let original = dir.path().to_path_buf();
    let first = scan_roots(
        &store,
        std::slice::from_ref(&original),
        &mut |_| {},
        &AtomicBool::new(false),
    )
    .expect("the first scan");
    assert_eq!(first.scanned, 2);

    let slashes = PathBuf::from(original.to_string_lossy().replace('\\', "/"));
    let second = scan_roots(&store, &[slashes], &mut |_| {}, &AtomicBool::new(false))
        .expect("the slash root scan");
    assert_eq!(second.skipped, 2, "unchanged files are not read again");
    assert_eq!(second.removed, 0);
    assert_eq!(store.triage_items().unwrap().len(), 2);
}

/// A dangling link is reported as a skip, and its stored row stays.
#[cfg(unix)]
#[test]
fn triage_scan_reports_a_dangling_link_and_keeps_its_row() {
    use std::os::unix::fs::symlink;

    let dir = TempDir::new("melomae-triage-dangling");
    write_fixture(&dir, "real.wav", 44_100, 0.4);
    let real = dir.join("real.wav");

    let db = TempDb::new("dangling");
    let store = Store::open(db.path()).unwrap();
    let roots = [dir.path().to_path_buf()];
    let first =
        scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false)).expect("the first scan");
    assert_eq!(first.scanned, 1);

    fs::remove_file(&real).unwrap();
    symlink(dir.join("missing.wav"), &real).unwrap();
    let second =
        scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false)).expect("the second scan");
    assert_eq!(
        second.removed, 0,
        "a dangling link is not proof that the file is gone"
    );
    assert!(
        second
            .skipped_paths
            .iter()
            .any(|skip| skip.path == real && !skip.not_found),
        "the dangling link is reported: {:?}",
        second.skipped_paths
    );
    assert!(
        store
            .triage_item(&real.to_string_lossy())
            .unwrap()
            .is_some(),
        "the row at the dangling link stays"
    );
}

// --- A root that goes away during the scan, and the 8.3 short name ---

/// The 8.3 short name of `path`, from `GetShortPathNameW`.
///
/// The test cannot run on a volume with 8.3 names turned off. That case stops the test with a
/// message that says so, instead of passing in silence.
#[cfg(windows)]
fn short_name_form(path: &Path) -> PathBuf {
    use std::os::windows::ffi::OsStrExt;

    extern "system" {
        fn GetShortPathNameW(path: *const u16, buffer: *mut u16, buffer_len: u32) -> u32;
    }

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut buffer = vec![0u16; 1024];
    let len = unsafe { GetShortPathNameW(wide.as_ptr(), buffer.as_mut_ptr(), buffer.len() as u32) };
    assert!(
        len > 0 && (len as usize) < buffer.len(),
        "cannot run here: GetShortPathNameW gave no short name for {}",
        path.display()
    );
    buffer.truncate(len as usize);
    let short = PathBuf::from(String::from_utf16(&buffer).expect("the short name is valid UTF-16"));
    assert_ne!(
        short,
        path,
        "cannot run here: this volume gave no 8.3 short name for {} (8.3 names may be off)",
        path.display()
    );
    assert!(
        short.to_string_lossy().contains('~'),
        "the short name form must hold a tilde: {}",
        short.display()
    );
    short
}

/// A root spelled with its 8.3 short name is the same folder as the long name.
///
/// The first scan stores one row under the long name. The second scan uses the short root. It
/// must find the row unchanged, decode nothing, and leave exactly one row.
#[cfg(windows)]
#[test]
fn triage_scan_treats_a_short_name_root_as_the_same_folder() {
    let dir = TempDir::new("melomae-triage-shortname");
    write_fixture(&dir, "long folder name/song.wav", 44_100, 0.4);
    let long_root = dir.join("long folder name");
    let short_root = short_name_form(&long_root);

    let db = TempDb::new("shortname");
    let store = Store::open(db.path()).unwrap();
    let first = scan_roots(
        &store,
        std::slice::from_ref(&long_root),
        &mut |_| {},
        &AtomicBool::new(false),
    )
    .expect("the first scan");
    assert_eq!(first.scanned, 1);

    let second = scan_roots(&store, &[short_root], &mut |_| {}, &AtomicBool::new(false))
        .expect("the second scan");
    assert_eq!(
        second.scanned, 0,
        "the short-name root must not decode again"
    );
    assert_eq!(
        second.skipped, 1,
        "the file is unchanged under the short root"
    );
    assert_eq!(second.removed, 0);
    let rows = store.triage_items().unwrap();
    assert_eq!(rows.len(), 1, "one file holds exactly one row: {rows:?}");
    assert_eq!(
        rows[0].path,
        long_root.join("song.wav").to_string_lossy().into_owned()
    );
}

/// The scan root text a row holds for `root`, in the long path form the scan walks.
fn stored_scan_root(root: &Path) -> Option<String> {
    Some(long_path_form(root).to_string_lossy().into_owned())
}

#[test]
fn scan_stores_the_added_folder_as_the_scan_root_of_each_row() {
    let dir = TempDir::new("melomae-triage-scanroot-folder");
    write_fixture_at(&dir.join("AlbumA/song.wav"), 44_100, 1.0);
    write_fixture_at(&dir.join("AlbumB/song.wav"), 44_100, 1.0);
    fs::write(dir.join("AlbumA/broken.wav"), b"not audio").expect("broken fixture writes");

    let db = TempDb::new("scanroot-folder");
    let store = Store::open(db.path()).unwrap();
    let report = scan_roots(
        &store,
        &[dir.path().to_path_buf()],
        &mut |_| {},
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(report.scanned, 3, "two songs and one unreadable file scan");

    let rows = store.triage_items().unwrap();
    assert_eq!(rows.len(), 3);
    for row in &rows {
        assert_eq!(
            row.scan_root,
            stored_scan_root(dir.path()),
            "row {} holds the added folder as its scan root",
            row.path
        );
    }
    let broken = rows
        .iter()
        .find(|row| row.path.ends_with("broken.wav"))
        .expect("the unreadable file holds a row");
    assert_eq!(broken.verdict, Verdict::Unreadable);
}

#[test]
fn scan_stores_a_single_file_as_its_own_scan_root() {
    let dir = TempDir::new("melomae-triage-scanroot-file");
    write_fixture_at(&dir.join("AlbumA/song.wav"), 44_100, 1.0);
    let file = dir.join("AlbumA/song.wav");

    let db = TempDb::new("scanroot-file");
    let store = Store::open(db.path()).unwrap();
    scan_roots(
        &store,
        std::slice::from_ref(&file),
        &mut |_| {},
        &AtomicBool::new(false),
    )
    .unwrap();

    let rows = store.triage_items().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].scan_root, stored_scan_root(&file));
}

#[test]
fn scan_keeps_the_outermost_root_for_a_file_under_two_added_folders() {
    for outer_first in [true, false] {
        let dir = TempDir::new("melomae-triage-scanroot-overlap");
        write_fixture_at(&dir.join("AlbumA/song.wav"), 44_100, 1.0);
        let outer = dir.path().to_path_buf();
        let inner = dir.join("AlbumA");
        let roots: Vec<PathBuf> = if outer_first {
            vec![outer.clone(), inner]
        } else {
            vec![inner, outer.clone()]
        };

        let db = TempDb::new("scanroot-overlap");
        let store = Store::open(db.path()).unwrap();
        scan_roots(&store, &roots, &mut |_| {}, &AtomicBool::new(false)).unwrap();

        let rows = store.triage_items().unwrap();
        assert_eq!(rows.len(), 1, "outer first: {outer_first}");
        assert_eq!(
            rows[0].scan_root,
            stored_scan_root(&outer),
            "outer first: {outer_first}"
        );
    }
}

#[test]
fn a_second_scan_never_narrows_the_scan_root() {
    let dir = TempDir::new("melomae-triage-scanroot-second");
    write_fixture_at(&dir.join("AlbumA/song.wav"), 44_100, 1.0);
    let outer = dir.path().to_path_buf();
    let inner = dir.join("AlbumA");

    let db = TempDb::new("scanroot-second");
    let store = Store::open(db.path()).unwrap();

    scan_roots(
        &store,
        std::slice::from_ref(&inner),
        &mut |_| {},
        &AtomicBool::new(false),
    )
    .unwrap();
    let rows = store.triage_items().unwrap();
    assert_eq!(rows[0].scan_root, stored_scan_root(&inner));

    let widened = scan_roots(
        &store,
        std::slice::from_ref(&outer),
        &mut |_| {},
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(widened.skipped, 1, "the unchanged file is not read again");
    let rows = store.triage_items().unwrap();
    assert_eq!(
        rows[0].scan_root,
        stored_scan_root(&outer),
        "the outer scan widens the stored root with no second read"
    );

    scan_roots(
        &store,
        std::slice::from_ref(&inner),
        &mut |_| {},
        &AtomicBool::new(false),
    )
    .unwrap();
    let rows = store.triage_items().unwrap();
    assert_eq!(
        rows[0].scan_root,
        stored_scan_root(&outer),
        "the inner scan keeps the outer root"
    );
}
