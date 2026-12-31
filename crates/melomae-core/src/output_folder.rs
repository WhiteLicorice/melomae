// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
//! The output folder writability check. One probe file proves a
//! folder usable. The app and the command line share this check.
//!
//! The typed reason says what failed. The system text carries the
//! operating system error words when they say more than the typed
//! reason. Callers keep the typed message and show the system text
//! as the detail.

use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Why one output folder check failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputFolderReason {
    /// The folder does not exist.
    Missing,
    /// The path stands, but it is a file.
    NotAFolder,
    /// The folder stands, but a write inside it fails.
    NoWriteAccess,
    /// No ancestor of the folder stands. The drive is gone.
    DriveMissing,
    /// A write inside the folder ran out of disk space.
    DiskFull,
    /// The probe file left behind could not be removed.
    CleanupFailed,
}

/// The result of one output folder check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputFolderCheck {
    /// Whether the folder is usable.
    pub ok: bool,
    /// Why the check failed. None when usable.
    pub reason: Option<OutputFolderReason>,
    /// The operating system error text, when it says more than the
    /// reason. Empty otherwise.
    pub system_text: String,
    /// The probe file name of this check, for the cleanup message.
    pub probe_name: String,
}

static PROBE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// True when the drive or network share of the path is there. A
/// relative path has no drive. It counts as there, so the answer for
/// it stays `missing`.
fn drive_root_exists(path: &Path) -> bool {
    let mut root = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => root.push(prefix.as_os_str()),
            Component::RootDir => root.push(component.as_os_str()),
            _ => break,
        }
    }
    root.as_os_str().is_empty() || root.exists()
}

/// The typed reason for a missing path: the drive is gone, or only
/// the folder is gone.
fn missing_reason(path: &Path) -> OutputFolderReason {
    if drive_root_exists(path) {
        OutputFolderReason::Missing
    } else {
        OutputFolderReason::DriveMissing
    }
}

/// Map one probe write error to its typed reason.
fn write_error_reason(error: &std::io::Error, path: &Path) -> OutputFolderReason {
    match error.kind() {
        std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded => {
            OutputFolderReason::DiskFull
        }
        std::io::ErrorKind::NotFound => missing_reason(path),
        _ => OutputFolderReason::NoWriteAccess,
    }
}

/// The action sentence for one check reason. The app message and
/// the command line text share these words. A waiting job keeps its
/// folder, so its sentence ends with `then try again`. Nothing there
/// can be picked.
pub fn folder_check_action(reason: Option<OutputFolderReason>, waiting: bool) -> &'static str {
    match reason {
        None => "",
        Some(OutputFolderReason::Missing) => {
            if waiting {
                "Create the folder, then try again."
            } else {
                "Create the folder, or pick an existing folder."
            }
        }
        Some(OutputFolderReason::NotAFolder) => {
            if waiting {
                "Remove the file and create the folder, then try again."
            } else {
                "Pick a folder."
            }
        }
        Some(OutputFolderReason::NoWriteAccess) => {
            if waiting {
                "Fix the folder permissions, then try again."
            } else {
                "Pick a folder Melomae can write to, or fix the folder permissions."
            }
        }
        Some(OutputFolderReason::DriveMissing) => {
            if waiting {
                "Connect the drive, then try again."
            } else {
                "Connect the drive, or pick a folder on a drive that exists."
            }
        }
        Some(OutputFolderReason::DiskFull) => {
            if waiting {
                "Free space on the disk, then try again."
            } else {
                "Free space on the disk, or pick a folder on another disk."
            }
        }
        Some(OutputFolderReason::CleanupFailed) => "Remove that file by hand, then try again.",
    }
}

fn failed(reason: OutputFolderReason, system_text: String, probe_name: &str) -> OutputFolderCheck {
    OutputFolderCheck {
        ok: false,
        reason: Some(reason),
        system_text,
        probe_name: probe_name.to_string(),
    }
}

#[cfg(test)]
thread_local! {
    /// Test seam: fail the next probe write after the probe file exists.
    static PROBE_WRITE_FAILS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Make the next probe write on this thread fail after the create. Test seam only.
#[cfg(test)]
fn fail_next_probe_write() {
    PROBE_WRITE_FAILS.with(|flag| flag.set(true));
}

#[cfg(test)]
fn take_probe_write_failure() -> bool {
    PROBE_WRITE_FAILS.with(|flag| flag.replace(false))
}

fn write_probe(probe: &Path) -> std::io::Result<()> {
    use std::io::Write;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(probe)?;
    #[cfg(test)]
    if take_probe_write_failure() {
        return Err(std::io::Error::other("probe write seam failure"));
    }
    file.write_all(b"melomae")
}

/// Check one output folder. A usable folder takes one small probe
/// file. The probe writes and removes again before this returns.
pub fn check_output_folder(path: &Path) -> OutputFolderCheck {
    match fs::metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
            return failed(OutputFolderReason::NoWriteAccess, error.to_string(), "");
        }
        Err(_) => return failed(missing_reason(path), String::new(), ""),
        Ok(meta) if !meta.is_dir() => {
            return failed(OutputFolderReason::NotAFolder, String::new(), "");
        }
        Ok(_) => {}
    }
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|span| span.as_nanos())
        .unwrap_or_default();
    let counter = PROBE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let probe_name = format!(
        ".melomae-write-check-{}-{stamp}-{counter}",
        std::process::id()
    );
    let probe = path.join(&probe_name);
    // A kill between this create and the remove below leaves the
    // 7-byte probe file in the folder. Sweeping by the name pattern
    // would delete user files that merely match it. The leftover
    // is the smaller risk, so no sweep runs.
    if let Err(error) = write_probe(&probe) {
        let _ = fs::remove_file(&probe);
        let reason = write_error_reason(&error, path);
        return failed(reason, error.to_string(), &probe_name);
    }
    match fs::remove_file(&probe) {
        Ok(()) => OutputFolderCheck {
            ok: true,
            reason: None,
            system_text: String::new(),
            probe_name,
        },
        Err(error) => failed(
            OutputFolderReason::CleanupFailed,
            error.to_string(),
            &probe_name,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(label: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "melomae-core-output-folder-{label}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("test root");
        root
    }

    #[test]
    fn probe_file_does_not_stay_after_a_failed_write() {
        let root = temp_root("probe-fail");
        fail_next_probe_write();
        let check = check_output_folder(&root);
        assert!(!check.ok, "a failed probe write refuses the folder");
        assert_eq!(check.reason, Some(OutputFolderReason::NoWriteAccess));
        assert!(
            !check.system_text.is_empty(),
            "the seam failure carries its system text"
        );
        let leftovers: Vec<_> = fs::read_dir(&root)
            .expect("read test root")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name())
            .collect();
        let _ = fs::remove_dir_all(&root);
        assert!(
            leftovers.is_empty(),
            "the probe file must be removed after a failed write: {leftovers:?}"
        );
    }

    #[test]
    fn write_error_reason_matches_the_old_mapping() {
        let root = temp_root("write-reason");
        let folder = root.join("out");
        fs::create_dir_all(&folder).expect("test folder");
        let full = std::io::Error::new(std::io::ErrorKind::StorageFull, "full");
        assert_eq!(
            write_error_reason(&full, &folder),
            OutputFolderReason::DiskFull
        );
        let quota = std::io::Error::new(std::io::ErrorKind::QuotaExceeded, "quota");
        assert_eq!(
            write_error_reason(&quota, &folder),
            OutputFolderReason::DiskFull
        );
        let gone = std::io::Error::new(std::io::ErrorKind::NotFound, "gone");
        assert_eq!(
            write_error_reason(&gone, &folder),
            OutputFolderReason::Missing,
            "a NotFound on an existing folder is the old missing answer"
        );
        let denied = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "denied");
        assert_eq!(
            write_error_reason(&denied, &folder),
            OutputFolderReason::NoWriteAccess
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn empty_path_is_missing() {
        assert_eq!(
            check_output_folder(Path::new("")).reason,
            Some(OutputFolderReason::Missing)
        );
    }
}
