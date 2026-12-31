//! The Microsoft Visual C++ runtime check, driven through its folder and
//! version seam (ticket 77).

use std::path::{Path, PathBuf};

use melomae_core::inference::{
    check_system_runtime_with, RuntimeFileState, RuntimeVersion, SystemRuntimeCheck,
    SystemRuntimeState, VC_RUNTIME_FILES, VC_RUNTIME_MIN_VERSION,
};

fn app_folder() -> PathBuf {
    PathBuf::from("app")
}

fn system_folder() -> PathBuf {
    PathBuf::from("system")
}

fn version(major: u16, minor: u16, build: u16, revision: u16) -> RuntimeVersion {
    RuntimeVersion::new(major, minor, build, revision)
}

fn newer() -> RuntimeVersion {
    version(14, 52, 37029, 0)
}

fn too_old() -> RuntimeVersion {
    version(14, 39, 9999, 0)
}

/// A probe from a closure over the file name and folder name.
fn probe(
    folders: &[PathBuf],
    answer: impl Fn(&str, &str) -> RuntimeFileState,
) -> SystemRuntimeCheck {
    check_system_runtime_with(folders, &|path: &Path| {
        let folder = path
            .parent()
            .and_then(Path::file_name)
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        let file = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        answer(folder, file)
    })
}

fn every_version(value: RuntimeVersion) -> SystemRuntimeCheck {
    let folders = vec![app_folder(), system_folder()];
    probe(&folders, |_, _| RuntimeFileState::Version(value))
}

#[test]
fn the_floor_matches_the_installer_lane_floor() {
    assert_eq!(
        VC_RUNTIME_MIN_VERSION,
        version(14, 40, 0, 0),
        "ONNX Runtime 1.21.0 and later need the Visual C++ runtime 14.40.0.0 or later"
    );
    assert_eq!(
        VC_RUNTIME_FILES,
        [
            "msvcp140.dll",
            "msvcp140_1.dll",
            "vcruntime140.dll",
            "vcruntime140_1.dll"
        ]
    );
}

#[test]
fn the_old_1438_floor_is_too_old() {
    let check = every_version(version(14, 38, 0, 0));
    assert_eq!(
        check.state,
        SystemRuntimeState::TooOld,
        "14.38.0.0 is below the 14.40.0.0 floor"
    );
}

#[test]
fn no_file_in_any_folder_is_missing() {
    let folders = vec![app_folder(), system_folder()];
    let check = probe(&folders, |_, _| RuntimeFileState::Missing);
    assert_eq!(check.state, SystemRuntimeState::Missing);
    assert!(!check.is_present());
    assert!(
        check.detail.contains("msvcp140.dll")
            && check.detail.contains("msvcp140_1.dll")
            && check.detail.contains("vcruntime140.dll")
            && check.detail.contains("vcruntime140_1.dll"),
        "the detail names every missing file: {}",
        check.detail
    );
    assert!(
        check.detail.contains("app") && check.detail.contains("system"),
        "the detail names the searched folders: {}",
        check.detail
    );
}

#[test]
fn one_missing_file_out_of_the_four_is_missing() {
    let folders = vec![app_folder(), system_folder()];
    for missing in VC_RUNTIME_FILES {
        let check = probe(&folders, |_, file| {
            if file == missing {
                RuntimeFileState::Missing
            } else {
                RuntimeFileState::Version(newer())
            }
        });
        assert_eq!(
            check.state,
            SystemRuntimeState::Missing,
            "when {missing} is missing"
        );
        assert!(
            check.detail.contains(missing),
            "the detail names {missing}: {}",
            check.detail
        );
    }
}

#[test]
fn an_older_file_is_too_old() {
    let check = every_version(too_old());
    assert_eq!(check.state, SystemRuntimeState::TooOld);
    assert!(!check.is_present());
    assert!(
        check.detail.contains("14.39.9999.0"),
        "the detail names the version found: {}",
        check.detail
    );
    assert!(
        check.detail.contains("14.40.0.0"),
        "the detail names the floor: {}",
        check.detail
    );
}

#[test]
fn the_exact_floor_is_present() {
    let check = every_version(version(14, 40, 0, 0));
    assert_eq!(check.state, SystemRuntimeState::Present);
    assert!(check.is_present());
    assert!(check.detail.is_empty());
}

#[test]
fn a_newer_version_is_present() {
    let check = every_version(newer());
    assert_eq!(check.state, SystemRuntimeState::Present);
    assert!(check.is_present());
}

#[test]
fn a_file_beside_the_app_counts_before_the_system_folder() {
    let folders = vec![app_folder(), system_folder()];
    let check = probe(&folders, |folder, _| match folder {
        "app" => RuntimeFileState::Version(newer()),
        _ => RuntimeFileState::Missing,
    });
    assert_eq!(
        check.state,
        SystemRuntimeState::Present,
        "files in the application folder satisfy the loader search order"
    );

    // The loader picks the first candidate. An old file beside the app is
    // the file that would load, even when the system folder holds a newer one.
    let shadowed = probe(&folders, |folder, file| match (folder, file) {
        ("app", "vcruntime140.dll") => RuntimeFileState::Version(too_old()),
        ("app", _) => RuntimeFileState::Missing,
        ("system", _) => RuntimeFileState::Version(newer()),
        _ => RuntimeFileState::Missing,
    });
    assert_eq!(
        shadowed.state,
        SystemRuntimeState::TooOld,
        "the old file beside the app is the first candidate"
    );
}

#[test]
fn a_file_without_a_version_counts_as_present() {
    let folders = vec![app_folder(), system_folder()];
    let check = probe(&folders, |_, file| {
        if file == "vcruntime140_1.dll" {
            RuntimeFileState::WithoutVersion
        } else {
            RuntimeFileState::Version(newer())
        }
    });
    assert_eq!(
        check.state,
        SystemRuntimeState::Present,
        "an unreadable version on an existing file counts as present"
    );
    assert!(check.is_present());
}

#[test]
fn an_unreadable_file_on_a_long_path_counts_as_present() {
    let folders = vec![
        PathBuf::from(
            "C:\\a-very-long-folder-name\\"
                .repeat(12)
                .trim_end_matches('\\'),
        ),
        system_folder(),
    ];
    let check = probe(&folders, |_, _| RuntimeFileState::WithoutVersion);
    assert_eq!(check.state, SystemRuntimeState::Present);
    assert!(check.is_present());
}

#[test]
fn files_resolve_per_name_across_the_folders_in_order() {
    let folders = vec![app_folder(), system_folder()];
    let check = probe(&folders, |folder, file| match (folder, file) {
        ("app", "msvcp140.dll") | ("app", "msvcp140_1.dll") => RuntimeFileState::Version(newer()),
        ("app", _) => RuntimeFileState::Missing,
        ("system", "vcruntime140.dll") | ("system", "vcruntime140_1.dll") => {
            RuntimeFileState::Version(RuntimeVersion::new(14, 40, 0, 0))
        }
        _ => RuntimeFileState::Missing,
    });
    assert_eq!(check.state, SystemRuntimeState::Present);
}

#[test]
fn a_missing_file_wins_over_an_old_file_and_the_detail_names_both() {
    let folders = vec![app_folder(), system_folder()];
    let check = probe(&folders, |_, file| match file {
        "msvcp140.dll" => RuntimeFileState::Version(too_old()),
        "msvcp140_1.dll" => RuntimeFileState::WithoutVersion,
        "vcruntime140.dll" => RuntimeFileState::Version(newer()),
        _ => RuntimeFileState::Missing,
    });
    assert_eq!(check.state, SystemRuntimeState::Missing);
    assert!(
        check.detail.contains("vcruntime140_1.dll"),
        "the detail names the missing file: {}",
        check.detail
    );
    assert!(
        check.detail.contains("msvcp140.dll") && check.detail.contains("14.39.9999.0"),
        "the detail also names the old file: {}",
        check.detail
    );
}
