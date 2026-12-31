// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
//! The Microsoft Visual C++ runtime check for ONNX Runtime (ticket 77).
//!
//! ONNX Runtime 1.31.1 needs four Microsoft Visual C++ runtime files:
//! `msvcp140.dll`, `msvcp140_1.dll`, `vcruntime140.dll`, and
//! `vcruntime140_1.dll`. Melomae ships no copy of them. On Windows the check
//! finds the file that the Windows loader would load, reads its version
//! resource without loading the library, and compares it with the floor of
//! 14.40.0.0. A present file with an unreadable version counts as present. A
//! path whose metadata lookup fails counts as absent in that folder, and the
//! search continues.
//!
//! Off Windows the check always answers present, so Linux behavior does not
//! change. The pure [`check_system_runtime_with`] function takes the search
//! folders and a version probe, so tests can drive every state without a
//! system file.

use std::path::{Path, PathBuf};

/// The four Microsoft Visual C++ runtime files ONNX Runtime 1.31.1 needs.
pub const VC_RUNTIME_FILES: [&str; 4] = [
    "msvcp140.dll",
    "msvcp140_1.dll",
    "vcruntime140.dll",
    "vcruntime140_1.dll",
];

/// The Microsoft download address for the x64 Visual C++ Redistributable.
pub const VC_REDIST_URL: &str = "https://aka.ms/vc14/vc_redist.x64.exe";

/// A four-part Windows file version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct RuntimeVersion {
    parts: [u16; 4],
}

impl RuntimeVersion {
    /// Build a version from its four parts.
    pub const fn new(major: u16, minor: u16, build: u16, revision: u16) -> Self {
        Self {
            parts: [major, minor, build, revision],
        }
    }

    /// The version parts in order: major, minor, build, revision.
    pub const fn parts(self) -> [u16; 4] {
        self.parts
    }
}

impl std::fmt::Display for RuntimeVersion {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{}.{}.{}.{}",
            self.parts[0], self.parts[1], self.parts[2], self.parts[3]
        )
    }
}

/// The oldest Microsoft Visual C++ runtime version ONNX Runtime 1.31.1 accepts.
///
/// ONNX Runtime 1.21.0 release notes, "Runtime Requirements": "All the
/// prebuilt Windows packages now require VC++ Runtime version >= 14.40
/// (instead of 14.38)." The 1.31.0 and 1.31.1 notes announce no lower floor.
/// https://github.com/microsoft/onnxruntime/releases/tag/v1.21.0
pub const VC_RUNTIME_MIN_VERSION: RuntimeVersion = RuntimeVersion::new(14, 40, 0, 0);

/// What the probe found for one candidate file path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeFileState {
    /// No file exists at this path.
    Missing,
    /// A file exists, but it carries no readable file version.
    WithoutVersion,
    /// A file exists with this file version.
    Version(RuntimeVersion),
}

/// The answer of the Visual C++ runtime check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemRuntimeState {
    /// All four files are present at the floor or later.
    Present,
    /// At least one required file is not in the search folders.
    Missing,
    /// All four files exist, but at least one is surely older than the floor.
    TooOld,
}

/// One complete answer of the check, with a technical detail text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemRuntimeCheck {
    /// Present, missing, or too old.
    pub state: SystemRuntimeState,
    /// Technical text for the Details disclosure and the command line detail.
    pub detail: String,
}

impl SystemRuntimeCheck {
    /// The clean answer for a computer with the runtime.
    pub fn present() -> Self {
        Self {
            state: SystemRuntimeState::Present,
            detail: String::new(),
        }
    }

    /// Whether the runtime is present at the floor or later.
    pub fn is_present(&self) -> bool {
        self.state == SystemRuntimeState::Present
    }
}

fn folder_list(search_folders: &[PathBuf]) -> String {
    if search_folders.is_empty() {
        return "none".to_string();
    }
    search_folders
        .iter()
        .map(|folder| folder.display().to_string())
        .collect::<Vec<_>>()
        .join("; ")
}

/// Check the runtime with caller-given search folders and a file probe.
///
/// The folders are in Windows loader search order. For each required file,
/// the first folder whose probe does not answer [`RuntimeFileState::Missing`]
/// decides which file the loader would load. A missing file wins over an old
/// file in the overall state when both exist.
pub fn check_system_runtime_with(
    search_folders: &[PathBuf],
    probe: &dyn Fn(&Path) -> RuntimeFileState,
) -> SystemRuntimeCheck {
    let mut missing: Vec<String> = Vec::new();
    let mut old: Vec<String> = Vec::new();
    for name in VC_RUNTIME_FILES {
        let mut chosen: Option<(PathBuf, RuntimeFileState)> = None;
        for folder in search_folders {
            let candidate = folder.join(name);
            let state = probe(&candidate);
            if state != RuntimeFileState::Missing {
                chosen = Some((candidate, state));
                break;
            }
        }
        match chosen {
            None => missing.push(name.to_string()),
            // A file that exists with an unreadable version (long path, held by
            // another program, or no version resource) counts as present. ONNX
            // Runtime then decides, and its own error shows.
            Some((_, RuntimeFileState::WithoutVersion)) => {}
            Some((path, RuntimeFileState::Version(version))) => {
                if version < VC_RUNTIME_MIN_VERSION {
                    old.push(format!(
                        "{name} {version} at {} is older than {VC_RUNTIME_MIN_VERSION}",
                        path.display()
                    ));
                }
            }
            Some((_, RuntimeFileState::Missing)) => {}
        }
    }
    let searched = folder_list(search_folders);
    if !missing.is_empty() {
        let mut detail = format!(
            "Microsoft Visual C++ runtime {VC_RUNTIME_MIN_VERSION} or later is required. \
             Missing files: {}.",
            missing.join(", ")
        );
        if !old.is_empty() {
            detail.push_str(&format!(" Older files: {}.", old.join("; ")));
        }
        detail.push_str(&format!(" Searched folders: {searched}."));
        return SystemRuntimeCheck {
            state: SystemRuntimeState::Missing,
            detail,
        };
    }
    if !old.is_empty() {
        return SystemRuntimeCheck {
            state: SystemRuntimeState::TooOld,
            detail: format!(
                "Microsoft Visual C++ runtime {VC_RUNTIME_MIN_VERSION} or later is required. \
                 {}. Searched folders: {searched}.",
                old.join("; ")
            ),
        };
    }
    SystemRuntimeCheck::present()
}

/// The folders the Windows loader searches, in order: the application
/// folder, System32, the Windows folder, the current folder, then `PATH`.
#[cfg(windows)]
fn real_search_folders() -> Vec<PathBuf> {
    fn path_key(path: &Path) -> String {
        path.to_string_lossy()
            .trim_end_matches(['\\', '/'])
            .to_ascii_lowercase()
    }

    fn push_unique(folders: &mut Vec<PathBuf>, folder: PathBuf) {
        if folder.as_os_str().is_empty() {
            return;
        }
        let key = path_key(&folder);
        if !folders.iter().any(|existing| path_key(existing) == key) {
            folders.push(folder);
        }
    }

    let mut folders = Vec::new();
    if let Some(folder) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
    {
        push_unique(&mut folders, folder);
    }
    if let Some(folder) = system_directory() {
        push_unique(&mut folders, folder);
    }
    if let Some(folder) = windows_directory() {
        push_unique(&mut folders, folder);
    }
    if let Ok(folder) = std::env::current_dir() {
        push_unique(&mut folders, folder);
    }
    if let Some(path) = std::env::var_os("PATH") {
        for folder in std::env::split_paths(&path) {
            push_unique(&mut folders, folder);
        }
    }
    folders
}

#[cfg(windows)]
fn system_directory() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;

    extern "system" {
        fn GetSystemDirectoryW(buffer: *mut u16, size: u32) -> u32;
    }

    let needed = unsafe { GetSystemDirectoryW(std::ptr::null_mut(), 0) };
    if needed == 0 {
        return None;
    }
    let mut buffer = vec![0u16; needed as usize];
    let written = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), needed) };
    if written == 0 || written >= needed {
        return None;
    }
    buffer.truncate(written as usize);
    Some(PathBuf::from(std::ffi::OsString::from_wide(&buffer)))
}

#[cfg(windows)]
fn windows_directory() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;

    extern "system" {
        fn GetWindowsDirectoryW(buffer: *mut u16, size: u32) -> u32;
    }

    let needed = unsafe { GetWindowsDirectoryW(std::ptr::null_mut(), 0) };
    if needed == 0 {
        return None;
    }
    let mut buffer = vec![0u16; needed as usize];
    let written = unsafe { GetWindowsDirectoryW(buffer.as_mut_ptr(), needed) };
    if written == 0 || written >= needed {
        return None;
    }
    buffer.truncate(written as usize);
    Some(PathBuf::from(std::ffi::OsString::from_wide(&buffer)))
}

/// The fixed prefix of `VS_FIXEDFILEINFO` that carries the file version.
#[cfg(windows)]
#[repr(C)]
#[derive(Clone, Copy)]
struct FixedFileVersion {
    signature: u32,
    struct_version: u32,
    file_version_ms: u32,
    file_version_ls: u32,
}

/// Read the file version resource of `path` without loading the library.
#[cfg(windows)]
fn read_file_version(path: &Path) -> Option<RuntimeVersion> {
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "version")]
    extern "system" {
        fn GetFileVersionInfoSizeW(filename: *const u16, handle: *mut u32) -> u32;
        fn GetFileVersionInfoW(
            filename: *const u16,
            handle: u32,
            length: u32,
            data: *mut u8,
        ) -> i32;
        fn VerQueryValueW(
            block: *const u8,
            sub_block: *const u16,
            buffer: *mut *mut u8,
            length: *mut u32,
        ) -> i32;
    }

    const FIXED_FILE_INFO_SIGNATURE: u32 = 0xFEEF_04BD;
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut handle = 0u32;
    let size = unsafe { GetFileVersionInfoSizeW(wide.as_ptr(), &mut handle) };
    if size == 0 {
        return None;
    }
    let mut data = vec![0u8; size as usize];
    if unsafe { GetFileVersionInfoW(wide.as_ptr(), 0, size, data.as_mut_ptr()) } == 0 {
        return None;
    }
    let root: Vec<u16> = "\\".encode_utf16().chain(std::iter::once(0)).collect();
    let mut value: *mut u8 = std::ptr::null_mut();
    let mut length = 0u32;
    if unsafe { VerQueryValueW(data.as_ptr(), root.as_ptr(), &mut value, &mut length) } == 0 {
        return None;
    }
    if value.is_null() || (length as usize) < std::mem::size_of::<FixedFileVersion>() {
        return None;
    }
    let info = unsafe { std::ptr::read_unaligned(value as *const FixedFileVersion) };
    if info.signature != FIXED_FILE_INFO_SIGNATURE {
        return None;
    }
    let ms = info.file_version_ms;
    let ls = info.file_version_ls;
    Some(RuntimeVersion::new(
        (ms >> 16) as u16,
        (ms & 0xFFFF) as u16,
        (ls >> 16) as u16,
        (ls & 0xFFFF) as u16,
    ))
}

#[cfg(windows)]
fn classify_probe_result(
    path: &Path,
    result: std::io::Result<std::fs::Metadata>,
) -> RuntimeFileState {
    match result {
        Ok(meta) if meta.is_file() => match read_file_version(path) {
            Some(version) => RuntimeFileState::Version(version),
            None => RuntimeFileState::WithoutVersion,
        },
        Ok(_) => RuntimeFileState::Missing,
        // A metadata failure means the Windows loader cannot open this path
        // there either. Count the file absent in this folder and continue.
        Err(_) => RuntimeFileState::Missing,
    }
}

#[cfg(windows)]
fn probe_runtime_file(path: &Path) -> RuntimeFileState {
    classify_probe_result(path, std::fs::metadata(path))
}

#[cfg(all(test, windows))]
mod probe_tests {
    use super::*;
    use std::fs;
    use std::os::windows::fs::OpenOptionsExt;
    use std::process::Command;
    use std::sync::atomic::{AtomicU32, Ordering};

    static NEXT_TEMP: AtomicU32 = AtomicU32::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(tag: &str) -> Self {
            let id = NEXT_TEMP.fetch_add(1, Ordering::SeqCst);
            let path =
                std::env::temp_dir().join(format!("melomae-vc4-{tag}-{}-{id}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create temp folder");
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    struct DeniedFolder {
        path: PathBuf,
        restored: bool,
    }

    impl DeniedFolder {
        fn deny(path: &Path) -> Self {
            let status = Command::new("icacls")
                .arg(path)
                .arg("/deny")
                .arg("*S-1-1-0:(OI)(CI)(RX)")
                .status()
                .expect("run icacls deny");
            assert!(
                status.success(),
                "icacls deny failed for {}",
                path.display()
            );
            Self {
                path: path.to_path_buf(),
                restored: false,
            }
        }

        fn restore(&mut self) -> bool {
            if self.restored {
                return true;
            }
            let status = Command::new("icacls")
                .arg(&self.path)
                .arg("/remove:d")
                .arg("*S-1-1-0")
                .status()
                .expect("run icacls remove deny");
            self.restored = status.success();
            self.restored
        }
    }

    impl Drop for DeniedFolder {
        fn drop(&mut self) {
            if !self.restored {
                let _ = Command::new("icacls")
                    .arg(&self.path)
                    .arg("/remove:d")
                    .arg("*S-1-1-0")
                    .status();
            }
        }
    }

    fn write_runtime_files(folder: &Path) {
        for name in VC_RUNTIME_FILES {
            fs::write(folder.join(name), b"not a runtime library").expect("write test file");
        }
    }

    fn check_folders(folders: &[PathBuf]) -> SystemRuntimeCheck {
        check_system_runtime_with(folders, &probe_runtime_file)
    }

    fn empty_folder(root: &Path) -> PathBuf {
        let empty = root.join("empty");
        fs::create_dir_all(&empty).expect("create empty folder");
        empty
    }

    fn missing_drive_folder() -> PathBuf {
        for letter in [
            'Q', 'R', 'S', 'T', 'U', 'V', 'W', 'X', 'Y', 'Z', 'O', 'N', 'M', 'L', 'K', 'J', 'I',
            'H', 'F', 'E',
        ] {
            if !Path::new(&format!("{letter}:\\")).exists() {
                return PathBuf::from(format!("{letter}:\\melomae-vc4-no-drive"));
            }
        }
        panic!("no unused drive letter found");
    }

    #[test]
    fn a_missing_file_error_is_surely_absent() {
        let error = std::io::Error::from(std::io::ErrorKind::NotFound);
        assert_eq!(
            classify_probe_result(Path::new("missing.dll"), Err(error)),
            RuntimeFileState::Missing
        );
    }

    #[test]
    fn a_folder_access_error_is_absent() {
        let error = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        assert_eq!(
            classify_probe_result(Path::new("locked\\vcruntime140.dll"), Err(error)),
            RuntimeFileState::Missing
        );
    }

    #[test]
    fn an_unreadable_folder_entry_counts_as_absent() {
        let root = TempDir::new("unreadable");
        let unreadable = root.path().join("unreadable");
        fs::create_dir_all(&unreadable).expect("create unreadable folder");
        write_runtime_files(&unreadable);
        let mut denied = DeniedFolder::deny(&unreadable);
        assert!(
            fs::metadata(unreadable.join("vcruntime140.dll")).is_err(),
            "the denied folder must refuse metadata"
        );
        let empty = empty_folder(root.path());
        let check = check_folders(&[unreadable.clone(), empty]);
        assert_eq!(
            check.state,
            SystemRuntimeState::Missing,
            "an unreadable folder must not count as present: {}",
            check.detail
        );
        assert!(denied.restore(), "restore the folder rights");
    }

    #[test]
    fn a_quoted_folder_entry_counts_as_absent() {
        let root = TempDir::new("quoted");
        let empty = empty_folder(root.path());
        let quoted = PathBuf::from(format!("\"{}\"", empty.display()));
        let check = check_folders(&[quoted, empty]);
        assert_eq!(
            check.state,
            SystemRuntimeState::Missing,
            "a quoted path entry must not count as present: {}",
            check.detail
        );
    }

    #[test]
    fn a_missing_drive_entry_counts_as_absent() {
        let root = TempDir::new("missing-drive");
        let empty = empty_folder(root.path());
        let check = check_folders(&[missing_drive_folder(), empty]);
        assert_eq!(
            check.state,
            SystemRuntimeState::Missing,
            "a missing drive entry must not count as present: {}",
            check.detail
        );
    }

    #[test]
    fn a_file_entry_counts_as_absent() {
        let root = TempDir::new("file-entry");
        let empty = empty_folder(root.path());
        let file_entry = root.path().join("not-a-folder");
        fs::write(&file_entry, b"not a folder").expect("write file entry");
        let check = check_folders(&[file_entry, empty]);
        assert_eq!(
            check.state,
            SystemRuntimeState::Missing,
            "a file used as a folder must not count as present: {}",
            check.detail
        );
    }

    #[test]
    fn the_bad_path_list_is_missing_and_a_good_folder_at_the_end_is_present() {
        let root = TempDir::new("path-list");
        let unreadable = root.path().join("unreadable");
        fs::create_dir_all(&unreadable).expect("create unreadable folder");
        write_runtime_files(&unreadable);
        let mut denied = DeniedFolder::deny(&unreadable);
        let empty = empty_folder(root.path());
        let quoted = PathBuf::from(format!("\"{}\"", empty.display()));
        let file_entry = root.path().join("not-a-folder");
        fs::write(&file_entry, b"not a folder").expect("write file entry");
        let folders = vec![
            unreadable.clone(),
            quoted,
            missing_drive_folder(),
            file_entry,
            empty,
        ];
        assert_eq!(
            check_folders(&folders).state,
            SystemRuntimeState::Missing,
            "no runtime file exists in a usable folder"
        );
        let good = root.path().join("good");
        fs::create_dir_all(&good).expect("create good folder");
        write_runtime_files(&good);
        let mut with_good = folders.clone();
        with_good.push(good);
        assert_eq!(
            check_folders(&with_good).state,
            SystemRuntimeState::Present,
            "the search must reach the good folder at the end"
        );
        assert!(denied.restore(), "restore the folder rights");
    }

    #[test]
    fn a_held_runtime_file_still_answers_metadata() {
        let root = TempDir::new("held");
        let folder = root.path().join("runtime");
        fs::create_dir_all(&folder).expect("create runtime folder");
        write_runtime_files(&folder);
        let held_path = folder.join("vcruntime140.dll");
        let _held = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&held_path)
            .expect("hold the file with FileShare.None");
        assert!(
            fs::metadata(&held_path).is_ok(),
            "metadata must still answer while another handle holds the file"
        );
        assert_eq!(
            probe_runtime_file(&held_path),
            RuntimeFileState::WithoutVersion
        );
        let check = check_folders(&[folder]);
        assert_eq!(
            check.state,
            SystemRuntimeState::Present,
            "a held runtime file counts as present: {}",
            check.detail
        );
    }

    #[test]
    fn a_real_long_runtime_path_is_never_too_old() {
        let root = TempDir::new("long-path");
        let mut long_folder = root.path().to_path_buf();
        for index in 0..9 {
            long_folder.push(format!("long-runtime-folder-{index:02}-abcdefghij"));
        }
        assert!(
            long_folder.as_os_str().len() > 260,
            "the test path must exceed MAX_PATH, got {}",
            long_folder.as_os_str().len()
        );
        fs::create_dir_all(&long_folder).expect("create long path folder");
        write_runtime_files(&long_folder);
        let check = check_folders(&[long_folder]);
        eprintln!(
            "long runtime path answer: {:?}; {}",
            check.state, check.detail
        );
        assert_ne!(
            check.state,
            SystemRuntimeState::TooOld,
            "a real long path must never answer TooOld: {}",
            check.detail
        );
    }
}

/// The debug-only state override used by the E2E script. The variable names
/// a file that holds `missing`, `too_old`, or `present`. A release build
/// ignores the variable.
#[cfg(all(windows, debug_assertions))]
const DEBUG_STATE_FILE_ENV: &str = "MELOMAE_VC_RUNTIME_STATE_FILE";

#[cfg(all(windows, debug_assertions))]
fn debug_override() -> Option<SystemRuntimeCheck> {
    let path = std::env::var_os(DEBUG_STATE_FILE_ENV)?;
    if path.is_empty() {
        return None;
    }
    let state = std::fs::read_to_string(path).ok()?;
    match state.trim() {
        "missing" => Some(SystemRuntimeCheck {
            state: SystemRuntimeState::Missing,
            detail: format!(
                "Debug override ({DEBUG_STATE_FILE_ENV}): Microsoft Visual C++ runtime files are missing."
            ),
        }),
        "too_old" => Some(SystemRuntimeCheck {
            state: SystemRuntimeState::TooOld,
            detail: format!(
                "Debug override ({DEBUG_STATE_FILE_ENV}): Microsoft Visual C++ runtime is older than {VC_RUNTIME_MIN_VERSION}."
            ),
        }),
        "present" => Some(SystemRuntimeCheck::present()),
        _ => None,
    }
}

/// Check the Microsoft Visual C++ runtime on this computer.
///
/// On Windows this searches the places the Windows loader searches, in the
/// same order: the folder of the running executable, the System32 folder, the
/// Windows folder, the current folder, and the folders on `PATH`. It reads
/// the file version from the first existing candidate for each required file
/// and never loads the file. Off Windows it always answers present.
pub fn check_system_runtime() -> SystemRuntimeCheck {
    #[cfg(windows)]
    {
        #[cfg(debug_assertions)]
        if let Some(check) = debug_override() {
            return check;
        }
        let folders = real_search_folders();
        check_system_runtime_with(&folders, &probe_runtime_file)
    }
    #[cfg(not(windows))]
    {
        SystemRuntimeCheck::present()
    }
}
