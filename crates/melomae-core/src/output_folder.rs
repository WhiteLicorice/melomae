//! The output folder writability check. One probe file proves a
//! folder usable. The app and the command line share this check.
//!
//! The typed reason says what failed. The system text carries the
//! operating system error words when they say more than the typed
//! reason. Callers keep the typed message and show the system text
//! as the detail.

use std::fs;
use std::path::{Path, PathBuf};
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

/// The folder a probe writes into. A drive root keeps its root.
#[cfg(windows)]
fn probe_base(path: &Path) -> PathBuf {
    if path.as_os_str().is_empty() {
        return PathBuf::from(".");
    }
    if path.parent().is_none() {
        return path.to_path_buf();
    }
    path.to_path_buf()
}

/// The folder a probe writes into. An empty path means the current
/// folder.
#[cfg(not(windows))]
fn probe_base(path: &Path) -> PathBuf {
    if path.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        path.to_path_buf()
    }
}

/// Whether the drive root of one path still answers. A missing
/// drive reads as a failed metadata call on the root.
#[cfg(windows)]
fn drive_root_exists(path: &Path) -> bool {
    fn root_of(path: &Path) -> Option<PathBuf> {
        use std::path::Component;
        let mut root = PathBuf::new();
        for component in path.components() {
            match component {
                Component::Prefix(prefix) => root.push(prefix.as_os_str()),
                Component::RootDir => root.push(std::path::MAIN_SEPARATOR.to_string()),
                _ => {}
            }
            if !root.as_os_str().is_empty() {
                break;
            }
        }
        (!root.as_os_str().is_empty()).then_some(root)
    }
    match root_of(path) {
        Some(root) => {
            let separator = std::path::MAIN_SEPARATOR.to_string();
            let root = if root.as_os_str() == std::ffi::OsStr::new(&separator) {
                PathBuf::from(format!(
                    "{}{}",
                    std::env::current_dir()
                        .ok()
                        .and_then(|cwd| cwd.components().next().map(|c| c.as_os_str().to_owned()))
                        .unwrap_or_default()
                        .to_string_lossy(),
                    std::path::MAIN_SEPARATOR
                ))
            } else {
                root
            };
            fs::metadata(&root).is_ok()
        }
        None => true,
    }
}

#[cfg(not(windows))]
fn drive_root_exists(_path: &Path) -> bool {
    true
}

fn missing_reason(path: &Path) -> OutputFolderReason {
    if drive_root_exists(path) {
        OutputFolderReason::Missing
    } else {
        OutputFolderReason::DriveMissing
    }
}

/// Map one write failure to its typed reason. A probe path under a
/// file reads as a missing folder. Permission failures read as no
/// write access.
pub fn write_error_reason(error: &std::io::Error, path: &Path) -> OutputFolderReason {
    use std::io::ErrorKind;
    match error.kind() {
        ErrorKind::StorageFull => OutputFolderReason::DiskFull,
        ErrorKind::PermissionDenied => OutputFolderReason::NoWriteAccess,
        ErrorKind::NotFound | ErrorKind::NotADirectory => {
            // The probe path includes the folder. A missing folder and
            // a file standing in its place fail the same way here.
            // Metadata answered above, so only a race lands here.
            match fs::metadata(path) {
                Ok(meta) if meta.is_dir() => OutputFolderReason::NoWriteAccess,
                Ok(_) => OutputFolderReason::NotAFolder,
                Err(_) => missing_reason(path),
            }
        }
        _ => OutputFolderReason::NoWriteAccess,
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

/// Check one output folder. A usable folder takes one small probe
/// file. The probe writes and removes again before this returns.
pub fn check_output_folder(path: &Path) -> OutputFolderCheck {
    let base = probe_base(path);
    match fs::metadata(&base) {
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
    let probe = base.join(&probe_name);
    // A kill between this create and the remove below leaves the
    // 7-byte probe file in the folder. Sweeping by the name pattern
    // would delete user files that merely match it. The leftover
    // is the smaller risk, so no sweep runs.
    let probe_result = fs::write(&probe, b"ok\n").and_then(|()| {
        let meta = fs::metadata(&probe)?;
        if meta.is_dir() {
            Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "the write check path is a folder",
            ))
        } else {
            Ok(())
        }
    });
    if let Err(error) = probe_result {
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
