// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
//! Download the CUDA runtime on demand (task 37, SRS §11.12).
//!
//! The app downloads each pinned archive from its original source. It
//! verifies the SHA-256 of every archive. It extracts the libraries into
//! one flat folder in the per-user cache. A failure or a cancel leaves no
//! partial library set. No UI lives here. Tasks 19 and 25 build the
//! consent screen and the attribution screen over this API.
//!
//! The download runs only with [`CudaConsent::Accepted`]. On
//! [`CudaConsent::Declined`] nothing downloads. The caller then runs the
//! job on the CPU. On [`CudaConsent::NotAsked`] the download refuses to
//! start. The caller shows the consent screen first.
//!
//! The pinned versions and hashes come from task 38. The ONNX Runtime pin
//! matches `tools/fetch_cuda.py`. The NVIDIA pins come from the redist
//! manifests at `developer.download.nvidia.com`. The Python script pins
//! the same component versions as wheels. The archive format differs.

use std::fmt;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(windows)]
use sha2::{Digest, Sha256};

use crate::store::{Store, StoreError};

/// The setting key that holds the consent choice in the settings store.
pub const CONSENT_SETTING_KEY: &str = "cuda_download_consent";

/// The file that marks a finished install in its tag folder.
const COMPLETE_MARKER: &str = ".complete";

/// The CUDA provider library that a finished install must hold.
const PROVIDER_NAME: &str = "onnxruntime_providers_cuda.dll";

/// The ONNX Runtime library that a finished install must hold.
const RUNTIME_NAME: &str = "onnxruntime.dll";

/// The consent state for the CUDA download (SRS §11.12).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CudaConsent {
    /// The user has not answered the consent screen yet.
    NotAsked,
    /// The user accepted the NVIDIA terms.
    Accepted,
    /// The user declined the NVIDIA terms.
    Declined,
}

impl CudaConsent {
    /// The value stored in the settings store.
    pub fn as_str(self) -> &'static str {
        match self {
            CudaConsent::NotAsked => "not-asked",
            CudaConsent::Accepted => "accepted",
            CudaConsent::Declined => "declined",
        }
    }
}

impl FromStr for CudaConsent {
    type Err = StoreError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "not-asked" => Ok(CudaConsent::NotAsked),
            "accepted" => Ok(CudaConsent::Accepted),
            "declined" => Ok(CudaConsent::Declined),
            other => Err(StoreError::UnknownValue {
                column: "cuda_download_consent",
                value: other.to_string(),
            }),
        }
    }
}

/// Read the consent choice from the settings store.
///
/// A store with no recorded choice reads as [`CudaConsent::NotAsked`].
pub fn consent_from_store(store: &Store) -> Result<CudaConsent, StoreError> {
    match store.setting(CONSENT_SETTING_KEY)? {
        Some(value) => CudaConsent::from_str(&value),
        None => Ok(CudaConsent::NotAsked),
    }
}

/// Record the consent choice in the settings store.
pub fn record_consent(store: &Store, consent: CudaConsent) -> Result<(), StoreError> {
    store.set_setting(CONSENT_SETTING_KEY, consent.as_str())
}

/// One CUDA-capable device that a probe found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CudaDevice {
    /// The device name from the driver.
    pub name: String,
    /// The driver version from the driver.
    pub driver_version: String,
    /// The compute capability as (major, minor), when the probe reads it.
    pub compute_capability: Option<(u32, u32)>,
    /// The free device memory in bytes, when the probe reads it.
    pub free_memory_bytes: Option<u64>,
}

/// Detection behind one small function (task 37 scope step 1).
///
/// The probe runs before any download. It must not load a CUDA library.
/// A query through the CUDA runtime cannot run here. The runtime is part
/// of the download. The probe therefore reads driver state only.
///
/// A probe returns the first device that passes the driver and
/// generation gate. When no device passes, it returns the first device.
/// It returns `None` only when no device exists. The engine runs on
/// CUDA device 0. It registers the provider with ONNX Runtime defaults
/// (`crates/melomae-core/src/inference/onnx.rs`, `CUDA::default()`), and
/// the default device id there is 0. The probe can therefore return a
/// device that the engine does not use. The order of devices can differ
/// between `nvidia-smi` and the CUDA runtime.
pub trait CudaProbe {
    /// The device to gate on, per the selection rule above.
    fn probe(&self) -> Option<CudaDevice>;
}

/// The default probe. It reads the name, the driver version, the compute
/// capability, and the free memory from `nvidia-smi` in one query. The
/// field names come from `nvidia-smi --help-query-gpu`. The measured
/// values on 2026-12-30 were `8.6` and `5546` MiB free on the dev
/// machine. `memory.free` counts in MiB with `nounits`.
#[derive(Debug, Clone, Copy, Default)]
pub struct NvidiaSmiProbe;

impl CudaProbe for NvidiaSmiProbe {
    fn probe(&self) -> Option<CudaDevice> {
        let mut command = Command::new("nvidia-smi");
        command.args([
            "--query-gpu=name,driver_version,compute_cap,memory.free",
            "--format=csv,noheader,nounits",
        ]);
        // A desktop app has no console. This flag also covers a console
        // parent. Without it Windows opens a console window for the child.
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
        }
        let output = command.output().ok()?;
        if !output.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let devices: Vec<CudaDevice> = text
            .lines()
            .filter(|line| !line.trim().is_empty())
            .filter_map(parse_nvidia_smi_line)
            .collect();
        select_device(devices)
    }
}

/// Whether one device passes both gates of [`ensure_cuda_libraries`].
fn passes_gate(device: &CudaDevice) -> bool {
    driver_meets_minimum(&device.driver_version, device.compute_capability)
        && device
            .compute_capability
            .is_some_and(|cc| SUPPORTED_COMPUTE_CAPABILITIES.contains(&cc))
}

/// Pick the probe result for several devices. The first device that
/// passes the gate wins. When none passes, the first device wins, so
/// the caller reports that device reason.
fn select_device(devices: Vec<CudaDevice>) -> Option<CudaDevice> {
    let mut first: Option<CudaDevice> = None;
    for device in devices {
        if first.is_none() {
            first = Some(device.clone());
        }
        if passes_gate(&device) {
            return Some(device);
        }
    }
    first
}

/// Parse one `nvidia-smi` CSV line into a device. Field order matches
/// the query in [`NvidiaSmiProbe`]. A missing or unparsable numeric
/// field stays `None`.
fn parse_nvidia_smi_line(line: &str) -> Option<CudaDevice> {
    let mut parts = line.split(',');
    let name = parts.next()?.trim().to_string();
    if name.is_empty() {
        return None;
    }
    let driver_version = parts.next().unwrap_or("").trim().to_string();
    let compute_capability = parts
        .next()
        .and_then(|field| parse_compute_capability(field.trim()));
    let free_memory_bytes = parts
        .next()
        .and_then(|field| field.trim().parse::<u64>().ok())
        .map(|mib| mib.saturating_mul(1024 * 1024));
    Some(CudaDevice {
        name,
        driver_version,
        compute_capability,
        free_memory_bytes,
    })
}

/// Parse a compute capability such as `8.6` or `12.0`.
fn parse_compute_capability(field: &str) -> Option<(u32, u32)> {
    let (major, minor) = field.split_once('.')?;
    Some((major.trim().parse().ok()?, minor.trim().parse().ok()?))
}

/// The minimum Windows driver for CUDA 12.x minor-version compatibility.
///
/// The CUDA 12.9.1 release notes (Table 2, checked 2026-12-30) state the
/// floor for CUDA 12.x on Windows x86_64 as `>=528.33`. The same notes
/// list 576.57 as the bundled Windows driver of the 12.9.1 toolkit. The
/// gate uses the documented floor. A driver at the floor runs the
/// downloaded runtime libraries.
pub const MINIMUM_WINDOWS_DRIVER: &str = "528.33";

/// The minimum Windows driver for the Blackwell generations in cuDNN
/// 9.27 for CUDA 12.x.
///
/// The cuDNN v9.27.0 support matrix row for CUDA 12.x (checked
/// 2026-12-30 at the URL in [`SUPPORTED_COMPUTE_CAPABILITIES`]) lists
/// Windows driver `>=527.41` and compute capabilities 12.1, 12.0, 10.3,
/// and 10.0 with footnote 3. Footnote 3 reads: "Requires CUDA >=12.8,
/// Linux driver >=570.26, and Windows driver >=570.65."
pub const MINIMUM_WINDOWS_DRIVER_BLACKWELL: &str = "570.65";

/// The minimum Windows driver for one compute capability.
///
/// The Blackwell and Blackwell-Ultra capabilities of the cuDNN 9.27
/// CUDA 12.x row carry footnote 3. They need the higher floor. Every
/// other capability, and an unknown one, needs the base floor.
fn minimum_driver(compute_capability: Option<(u32, u32)>) -> &'static str {
    match compute_capability {
        Some((12, 1)) | Some((12, 0)) | Some((10, 3)) | Some((10, 0)) => {
            MINIMUM_WINDOWS_DRIVER_BLACKWELL
        }
        _ => MINIMUM_WINDOWS_DRIVER,
    }
}

/// The compute capabilities that cuDNN 9.27.0 for CUDA 12.x supports.
///
/// The cuDNN backend support matrix for v9.27.0 at
/// `https://docs.nvidia.com/deeplearning/cudnn/backend/v9.27.0/reference/support-matrix.html`
/// (checked 2026-12-30)
/// lists 12.1, 12.0, 10.3, 10.0, 9.0, 8.9, 8.6, 8.0, and 7.5 for the
/// CUDA 12.x build. It names Blackwell, Blackwell-Ultra, Hopper, Ada,
/// Ampere, and Turing. Volta (7.0) and older are absent.
pub const SUPPORTED_COMPUTE_CAPABILITIES: &[(u32, u32)] = &[
    (12, 1),
    (12, 0),
    (10, 3),
    (10, 0),
    (9, 0),
    (8, 9),
    (8, 6),
    (8, 0),
    (7, 5),
];

/// Whether a dotted driver version meets the minimum. An unparsable
/// version does not meet it.
fn driver_meets_minimum(version: &str, compute_capability: Option<(u32, u32)>) -> bool {
    fn parse(version: &str) -> Option<(u64, u64)> {
        let mut parts = version.trim().split('.');
        let major: u64 = parts.next()?.parse().ok()?;
        let minor: u64 = parts.next().unwrap_or("0").parse().ok()?;
        Some((major, minor))
    }
    match (parse(version), parse(minimum_driver(compute_capability))) {
        (Some(found), Some(minimum)) => found >= minimum,
        _ => false,
    }
}

/// One NVIDIA agreement for the consent screen (SRS §11.12).
///
/// The screen shows this data as given. Tasks 19 and 25 build that screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CudaAgreement {
    /// The downloaded components that this agreement covers.
    pub component: &'static str,
    /// The agreement name as the license file states it.
    pub agreement: &'static str,
    /// A link to the agreement text.
    pub url: &'static str,
}

/// The NVIDIA agreements that the consent screen names.
///
/// One entry per pinned NVIDIA archive. The links open these texts,
/// read on 2026-12-30:
///
/// - cudart, cuBLAS, and cuFFT link the CUDA 12.9.1 EULA page of the
///   release that the pins name. It reads "Last updated: January 7,
///   2025". Their archives hold a license text of January 12, 2025.
///   The older redist `LICENSE.txt` files of January 12, 2024 do not
///   match the archive texts.
/// - cuRAND links the redist `LICENSE.txt` named by the manifest. Its
///   text equals the archive text after line-end normalization. Both
///   read January 12, 2024.
/// - cuDNN links the redist `LICENSE.txt` named by the manifest. Its
///   text differs from the archive text after line-end normalization
///   in quote glyphs only. Both texts share 305 lines and read
///   v. February 22, 2022. It is the same agreement text in a
///   different quote encoding, so the redist link stays for cuDNN.
///
/// The exact license text of each archive also stays beside the
/// installed libraries, at `licenses/<component>-LICENSE.txt`. No
/// license text is stored in this module. This doc states facts about
/// the texts. It states no legal conclusion.
pub fn agreements() -> &'static [CudaAgreement] {
    const EULA_12_9_1: &str = "https://docs.nvidia.com/cuda/archive/12.9.1/eula/index.html";
    &[
        CudaAgreement {
            component: "CUDA Runtime 12.9.79 (cudart)",
            agreement: "NVIDIA Software License Agreement and CUDA Supplement (Last updated: January 7, 2025)",
            url: EULA_12_9_1,
        },
        CudaAgreement {
            component: "CUDA cuBLAS 12.9.1.4",
            agreement: "NVIDIA Software License Agreement and CUDA Supplement (Last updated: January 7, 2025)",
            url: EULA_12_9_1,
        },
        CudaAgreement {
            component: "CUDA cuFFT 11.4.1.4",
            agreement: "NVIDIA Software License Agreement and CUDA Supplement (Last updated: January 7, 2025)",
            url: EULA_12_9_1,
        },
        CudaAgreement {
            component: "CUDA cuRAND 10.3.10.19",
            agreement: "NVIDIA Software License Agreement and CUDA Supplement (Last updated: January 12, 2024)",
            url: "https://developer.download.nvidia.com/compute/cuda/redist/libcurand/LICENSE.txt",
        },
        CudaAgreement {
            component: "cuDNN 9.27.0.42 (cuda12)",
            agreement: "NVIDIA Software Development Kit License Agreement and cuDNN Supplement (v. February 22, 2022)",
            url: "https://developer.download.nvidia.com/compute/cudnn/redist/cudnn/LICENSE.txt",
        },
    ]
}

/// One pinned archive to download (task 38 component table).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedArchive {
    /// The component name for a message.
    pub component: String,
    /// The archive file name at the download URL.
    pub file_name: String,
    /// The full download URL at the original source.
    pub url: String,
    /// The expected hex SHA-256 of the archive bytes.
    pub sha256: String,
    /// The expected archive size in bytes.
    pub size: u64,
    /// The bytes this archive extracts into the install folder. These
    /// values, measured from the pinned archives, count the libraries
    /// and the kept license file.
    pub extracted_size: u64,
}

/// One download plan. The tag names the cache folder of a finished
/// install. The archives list the pins in download order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadPlan {
    /// The cache folder name for this pin set.
    pub tag: String,
    /// The pinned archives.
    pub archives: Vec<PinnedArchive>,
    /// How long a download may go without a new byte before it fails.
    /// An attempt that adds bytes restarts this span. Tests lower it.
    pub stall_limit: std::time::Duration,
}

/// The production pin set for this platform.
///
/// Task 38 records the source of each pin. The ONNX Runtime pin matches
/// `tools/fetch_cuda.py`. The NVIDIA pins come from the redist manifests
/// `redistrib_12.9.1.json` and `redistrib_9.27.0.json`.
#[cfg(windows)]
pub fn default_plan() -> DownloadPlan {
    const REDIST_CUDA: &str = "https://developer.download.nvidia.com/compute/cuda/redist/";
    const REDIST_CUDNN: &str = "https://developer.download.nvidia.com/compute/cudnn/redist/";
    let pinned = [
        (
            "ONNX Runtime 1.31.1 (CUDA 12)",
            "microsoft.ml.onnxruntime.gpu.windows.1.31.1.nupkg",
            "https://aiinfra.pkgs.visualstudio.com/PublicPackages/_packaging/\
             onnxruntime-cuda-12/nuget/v3/flat2/microsoft.ml.onnxruntime.gpu.windows/\
             1.31.1/microsoft.ml.onnxruntime.gpu.windows.1.31.1.nupkg",
            "bf578833d5e15f593ce54dd504abcd2195d44b0761da0ff47cd249984c034a7f",
            250_515_952,
            385_137_327,
        ),
        (
            "CUDA Runtime 12.9.79",
            "cuda_cudart-windows-x86_64-12.9.79-archive.zip",
            "cuda_cudart/windows-x86_64/cuda_cudart-windows-x86_64-12.9.79-archive.zip",
            "179e9c43b0735ffe67207b3da556eb5a0c50f3047961882b7657d3b822d34ef8",
            3_521_238,
            647_202,
        ),
        (
            "CUDA cuBLAS 12.9.1.4",
            "libcublas-windows-x86_64-12.9.1.4-archive.zip",
            "libcublas/windows-x86_64/libcublas-windows-x86_64-12.9.1.4-archive.zip",
            "d534d98b0b453a98914dbf3adf47d7e84b55037abf02f87466439e1dcef581ed",
            549_755_186,
            771_590_948,
        ),
        (
            "CUDA cuFFT 11.4.1.4",
            "libcufft-windows-x86_64-11.4.1.4-archive.zip",
            "libcufft/windows-x86_64/libcufft-windows-x86_64-11.4.1.4-archive.zip",
            "f26f80bb9abff3269c548e1559e8c2b4ba58ccb8acc6095bbc6404fc962d4b80",
            198_361_265,
            287_367_972,
        ),
        (
            "CUDA cuRAND 10.3.10.19",
            "libcurand-windows-x86_64-10.3.10.19-archive.zip",
            "libcurand/windows-x86_64/libcurand-windows-x86_64-10.3.10.19-archive.zip",
            "d0411f0b8c07e90d0fb6e01bfa7a54c9cb80f2ddf67e4ded2d96a50e19aadad6",
            67_904_600,
            79_279_017,
        ),
        (
            "cuDNN 9.27.0.42 (cuda12)",
            "cudnn-windows-x86_64-9.27.0.42_cuda12-archive.zip",
            "cudnn/windows-x86_64/cudnn-windows-x86_64-9.27.0.42_cuda12-archive.zip",
            "93949680d6499ad0f17fc1abb131825c9dd41b460844513f608e840e0c8ce72b",
            1_924_314_965,
            1_148_591_590,
        ),
    ];
    DownloadPlan {
        tag: "v1.31.1-cuda12".to_string(),
        stall_limit: std::time::Duration::from_secs(60),
        archives: pinned
            .into_iter()
            .map(
                |(component, file_name, path, sha256, size, extracted_size)| {
                    let url = if path.starts_with("https://") {
                        path.to_string()
                    } else if path.starts_with("cudnn/") {
                        format!("{REDIST_CUDNN}{path}")
                    } else {
                        format!("{REDIST_CUDA}{path}")
                    };
                    PinnedArchive {
                        component: component.to_string(),
                        file_name: file_name.to_string(),
                        url,
                        sha256: sha256.to_string(),
                        size,
                        extracted_size,
                    }
                },
            )
            .collect(),
    }
}

/// The production pin set off Windows. The CUDA path is Windows-only
/// today. A later Linux plan reads the same manifests.
#[cfg(not(windows))]
pub fn default_plan() -> DownloadPlan {
    DownloadPlan {
        tag: "v1.31.1-cuda12".to_string(),
        stall_limit: std::time::Duration::from_secs(60),
        archives: Vec::new(),
    }
}

/// The stage of the download work that reported progress.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgressStage {
    /// An archive streams from the network to a staging file.
    Downloading,
    /// The SHA-256 and the size of a finished download get checked.
    Verifying,
    /// A verified archive extracts into the staging library folder.
    Extracting,
}

/// One progress report for the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DownloadProgress {
    /// The stage that reported.
    pub stage: ProgressStage,
    /// The one-based index of the archive in the plan.
    pub archive_index: usize,
    /// The number of archives in the plan.
    pub archive_count: usize,
    /// The bytes done in the current stage for this archive.
    pub bytes_done: u64,
    /// The total bytes of this archive.
    pub bytes_total: u64,
}

/// Why a job runs on the CPU instead of the GPU after this call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UseCpuReason {
    /// The user declined the NVIDIA terms.
    Declined,
    /// No CUDA-capable device exists on this machine.
    NoCudaDevice,
    /// The driver is older than the minimum for CUDA 12.x.
    DriverTooOld {
        /// The driver version the probe found.
        found: String,
        /// The minimum version that runs the libraries.
        minimum: &'static str,
    },
    /// The device generation is not in the cuDNN 9.27 support list.
    UnsupportedComputeCapability {
        /// The compute capability the probe found. `None` means the
        /// probe could not read it.
        found: Option<(u32, u32)>,
    },
}

/// The result of [`ensure_cuda_libraries`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnsureOutcome {
    /// The library set is in the cache. `lib_dir` holds the flat folder
    /// of libraries that the GPU engine takes.
    Ready {
        /// The folder with every library of the set.
        lib_dir: PathBuf,
    },
    /// Nothing downloaded. The job runs on the CPU.
    UseCpu {
        /// Why the GPU path does not run.
        reason: UseCpuReason,
    },
}

/// A failure of the download, verification, extraction, or cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CudaDownloadError {
    /// Consent is `not-asked`. The caller shows the consent screen first.
    ConsentRequired,
    /// The caller set the cancel flag.
    Cancelled,
    /// The archive bytes do not match the pinned SHA-256.
    HashMismatch {
        /// The archive file name.
        file_name: String,
        /// The pinned hex SHA-256.
        expected: String,
        /// The hex SHA-256 of the downloaded bytes.
        got: String,
    },
    /// The archive byte count differs from the pinned size.
    SizeMismatch {
        /// The archive file name.
        file_name: String,
        /// The pinned size in bytes.
        expected: u64,
        /// The downloaded byte count.
        got: u64,
    },
    /// The download failed at the network level.
    Download(String),
    /// A file operation in the cache failed.
    Io(String),
    /// An archive did not extract into the expected libraries.
    Extract(String),
    /// The free disk space does not hold the archives and the libraries.
    OutOfDiskSpace {
        /// The bytes the download and the extraction need together.
        needed: u64,
        /// The free bytes on the cache volume.
        free: u64,
    },
    /// Another process already writes this cache downloads folder.
    DownloadLocked,
}

impl fmt::Display for CudaDownloadError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CudaDownloadError::ConsentRequired => {
                write!(formatter, "the CUDA download needs an accepted consent")
            }
            CudaDownloadError::Cancelled => write!(formatter, "the CUDA download was cancelled"),
            CudaDownloadError::HashMismatch {
                file_name,
                expected,
                got,
            } => write!(
                formatter,
                "{file_name}: sha256 {got} does not match the pinned {expected}"
            ),
            CudaDownloadError::SizeMismatch {
                file_name,
                expected,
                got,
            } => write!(
                formatter,
                "{file_name}: {got} bytes downloaded, the pin expects {expected} bytes"
            ),
            CudaDownloadError::Download(message) => {
                write!(formatter, "the CUDA download failed: {message}")
            }
            CudaDownloadError::Io(message) => write!(formatter, "{message}"),
            CudaDownloadError::Extract(message) => {
                write!(formatter, "the CUDA extraction failed: {message}")
            }
            CudaDownloadError::OutOfDiskSpace { needed, free } => write!(
                formatter,
                "the CUDA download needs {needed} bytes but only {free} bytes are free"
            ),
            CudaDownloadError::DownloadLocked => {
                write!(formatter, "another CUDA download is already running")
            }
        }
    }
}

impl std::error::Error for CudaDownloadError {}

impl From<io::Error> for CudaDownloadError {
    fn from(error: io::Error) -> Self {
        CudaDownloadError::Io(error.to_string())
    }
}

/// Make the pinned CUDA library set available in `cache_dir`.
///
/// The function checks consent first. It refuses a download without
/// [`CudaConsent::Accepted`]. A decline reports the CPU outcome and
/// downloads nothing. A missing CUDA device does the same. A finished
/// install in the cache returns at once with no network use. Any other
/// outcome installs into a staging folder first. The finished folder
/// replaces the tag folder in one move. A failure or a cancel removes
/// the staging folder. No partial library set remains.
pub fn ensure_cuda_libraries(
    cache_dir: &Path,
    consent: CudaConsent,
    probe: &dyn CudaProbe,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(DownloadProgress),
) -> Result<EnsureOutcome, CudaDownloadError> {
    let plan = default_plan();
    ensure_cuda_libraries_with_plan(cache_dir, consent, probe, &plan, cancel, progress)
}

/// The folder that keeps downloaded archives across calls.
///
/// It sits apart from the install staging folder. A cut, a cancel, or a
/// closed app keeps every finished byte here. A complete install deletes
/// the folder.
pub fn download_dir(cache_dir: &Path, tag: &str) -> PathBuf {
    cache_dir.join("downloads").join(tag)
}

/// The free bytes on the volume that holds `path`, when the volume list
/// names it. The path need not exist. The nearest existing ancestor
/// decides the volume. A relative path resolves against the process
/// folder. A verbatim Windows path matches its plain mount.
pub fn free_space(path: &Path) -> Option<u64> {
    let mut probe = absolutize(path);
    let mut suffix: Vec<std::ffi::OsString> = Vec::new();
    while !probe.exists() {
        match probe.file_name().map(|name| name.to_os_string()) {
            Some(name) => suffix.push(name),
            None => break,
        }
        if !probe.pop() {
            break;
        }
    }
    if let Ok(canonical) = probe.canonicalize() {
        probe = canonical;
    }
    for part in suffix.iter().rev() {
        probe.push(part);
    }
    let probe = mount_match_path(&probe);
    let disks = sysinfo::Disks::new_with_refreshed_list();
    let mut best: Option<(usize, u64)> = None;
    for disk in disks.list() {
        let mount = disk.mount_point();
        if probe.starts_with(mount) {
            let depth = mount.components().count();
            if best.is_none_or(|(known, _)| depth > known) {
                best = Some((depth, disk.available_space()));
            }
        }
    }
    best.map(|(_, free)| free)
}

fn absolutize(path: &Path) -> PathBuf {
    if path.is_absolute() {
        return path.to_path_buf();
    }
    match std::env::current_dir() {
        Ok(dir) => dir.join(path),
        Err(_) => path.to_path_buf(),
    }
}

/// The same path in the plain form the volume list uses. A verbatim
/// Windows prefix (`\\?\C:\...` or `\\?\UNC\server\share\...`) becomes
/// the plain drive or UNC form. Other paths pass through unchanged.
#[cfg(windows)]
fn mount_match_path(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut plain = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => {
                let text = prefix.as_os_str().to_string_lossy();
                if let Some(rest) = text.strip_prefix(r"\\?\") {
                    if let Some(unc) = rest.strip_prefix("UNC\\") {
                        plain.push(format!(r"\\{}\", unc));
                    } else {
                        plain.push(format!(r"{}\", rest));
                    }
                } else {
                    plain.push(prefix.as_os_str());
                }
            }
            _ => plain.push(component.as_os_str()),
        }
    }
    plain
}

#[cfg(not(windows))]
fn mount_match_path(path: &Path) -> PathBuf {
    path.to_path_buf()
}

/// Fail with [`CudaDownloadError::OutOfDiskSpace`] when `free` bytes do
/// not cover `needed`. An unknown free amount passes. The download then
/// fails at the first write that has no space.
fn check_disk_space(free: Option<u64>, needed: u64) -> Result<(), CudaDownloadError> {
    match free {
        Some(free) if free < needed => Err(CudaDownloadError::OutOfDiskSpace { needed, free }),
        _ => Ok(()),
    }
}

/// The bytes a download and extraction still need together.
///
/// Kept archive bytes in `downloads` count as already present. A user
/// with most of an archive downloaded does not need the full archive
/// size again.
fn needed_space(plan: &DownloadPlan, downloads: &Path) -> u64 {
    plan.archives.iter().fold(0u64, |total, archive| {
        let kept = file_len(&downloads.join(&archive.file_name)).min(archive.size);
        total
            .saturating_add(archive.size - kept)
            .saturating_add(archive.extracted_size)
    })
}

/// Delete the downloads folders of other tags.
///
/// A pin change renames the tag. The partial files of the old tag would
/// otherwise stay forever, up to the full download size. This runs only
/// while the lock of the current tag is held. It deletes only a direct
/// child folder of `cache/downloads`, never a path outside that folder.
/// It skips the current tag. It skips a folder whose lock another
/// process holds.
fn clean_stale_downloads(cache_dir: &Path, current_tag: &str) {
    use fs2::FileExt;
    let root = cache_dir.join("downloads");
    let Ok(entries) = fs::read_dir(&root) else {
        return;
    };
    let Ok(root_canon) = fs::canonicalize(&root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if entry.file_name() == current_tag || !path.is_dir() {
            continue;
        }
        let Ok(canon) = fs::canonicalize(&path) else {
            continue;
        };
        if canon.parent() != Some(root_canon.as_path()) {
            continue;
        }
        let lock_path = path.join(".lock");
        let Ok(lock_file) = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)
        else {
            continue;
        };
        if lock_file.try_lock_exclusive().is_err() {
            continue;
        }
        if let Ok(sub_entries) = fs::read_dir(&path) {
            for sub in sub_entries.flatten() {
                let sub_path = sub.path();
                if sub.file_name() == ".lock" {
                    continue;
                }
                if sub_path.is_dir() {
                    let _ = fs::remove_dir_all(&sub_path);
                } else {
                    let _ = fs::remove_file(&sub_path);
                }
            }
        }
        drop(lock_file);
        let _ = fs::remove_file(&lock_path);
        let _ = fs::remove_dir(&path);
    }
}

/// The trash sibling path for one replace of `tag`.
fn trash_path(cache_dir: &Path, tag: &str) -> PathBuf {
    static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    cache_dir.join(format!(".trash-{tag}-{}-{nanos}-{n}", std::process::id()))
}

/// Remove leftover trash siblings of `tag` in the cache folder.
///
/// A loaded library in the old set blocks deletion of the trash folder.
/// The next run removes it while it holds the lock, once no process
/// holds the library loaded. Only direct children with a `.trash-`
/// name for this tag go. The name after the tag must hold exactly
/// three numeric parts (pid, nanos, counter), as [`trash_path`]
/// writes them. A tag that extends this tag never matches, so its
/// trash sibling stays for its own run.
fn sweep_trash(cache_dir: &Path, tag: &str) {
    let Ok(entries) = fs::read_dir(cache_dir) else {
        return;
    };
    let Ok(root_canon) = fs::canonicalize(cache_dir) else {
        return;
    };
    let prefix = format!(".trash-{tag}-");
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let name = file_name.to_string_lossy();
        let Some(rest) = name.strip_prefix(&prefix) else {
            continue;
        };
        let parts: Vec<&str> = rest.split('-').collect();
        let own = parts.len() == 3
            && parts
                .iter()
                .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()));
        if !own {
            continue;
        }
        let path = entry.path();
        let Ok(canon) = fs::canonicalize(&path) else {
            continue;
        };
        if canon.parent() != Some(root_canon.as_path()) {
            continue;
        }
        if path.is_dir() {
            let _ = fs::remove_dir_all(&path);
        } else {
            let _ = fs::remove_file(&path);
        }
    }
}

/// Move a finished install into `tag_dir` over any old set.
///
/// The old folder renames to a trash sibling first. Windows renames a
/// folder that holds a loaded DLL. It only refuses the delete. So the
/// swap works with a loaded old set, and the trash delete is best
/// effort. When the first rename fails, nothing changes. The old set
/// and its marker stay whole. When the second rename fails, the old
/// folder renames back.
fn replace_installed(
    tag_dir: &Path,
    content: &Path,
    cache_dir: &Path,
    tag: &str,
) -> Result<(), CudaDownloadError> {
    let trash = trash_path(cache_dir, tag);
    let mut trashed = false;
    if tag_dir.exists() {
        fs::rename(tag_dir, &trash).map_err(|error| {
            CudaDownloadError::Io(format!(
                "could not replace the old CUDA libraries at {}: {error}. \
                 Close other Melomae windows and try again",
                tag_dir.display()
            ))
        })?;
        trashed = true;
    }
    if let Err(error) = fs::rename(content, tag_dir) {
        if trashed {
            let _ = fs::rename(&trash, tag_dir);
        }
        return Err(CudaDownloadError::Io(format!(
            "could not install the CUDA libraries into {}: {error}",
            tag_dir.display()
        )));
    }
    if trashed {
        let _ = fs::remove_dir_all(&trash);
    }
    Ok(())
}

/// An exclusive lock on the downloads folder of one cache.
///
/// The lock lives in an open file handle. The operating system releases
/// it when the holder exits, crash included. A second writer gets
/// [`CudaDownloadError::DownloadLocked`] at once.
struct DownloadLock {
    _file: std::fs::File,
}

impl DownloadLock {
    fn acquire(dir: &Path) -> Result<Self, CudaDownloadError> {
        use fs2::FileExt;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join(".lock"))?;
        file.try_lock_exclusive()
            .map_err(|_| CudaDownloadError::DownloadLocked)?;
        Ok(Self { _file: file })
    }
}

/// Reject a tag or archive file name that is not exactly one normal
/// path component. Reject a plan that mixes `http` and `https` archive
/// URLs. Runs before any file or network access. The plan type is
/// public. A caller could otherwise join a traversing name outside the
/// cache downloads folder, or weaken the https-only client for every
/// archive with one plain http URL. All-https plans and all-http plans
/// keep working.
fn validate_plan(plan: &DownloadPlan) -> Result<(), CudaDownloadError> {
    for value in std::iter::once(&plan.tag).chain(plan.archives.iter().map(|a| &a.file_name)) {
        let mut components = Path::new(value).components();
        let valid = matches!(components.next(), Some(std::path::Component::Normal(_)))
            && components.next().is_none();
        if !valid {
            return Err(CudaDownloadError::Download(format!(
                "invalid CUDA plan name: {value:?}"
            )));
        }
    }
    let any_http = plan.archives.iter().any(|a| a.url.starts_with("http://"));
    let any_https = plan.archives.iter().any(|a| a.url.starts_with("https://"));
    if any_http && any_https {
        return Err(CudaDownloadError::Download(
            "the CUDA plan has mixed http and https URLs".to_string(),
        ));
    }
    Ok(())
}

/// [`ensure_cuda_libraries`] over a caller-given plan. Tests use this
/// plan to point the pins at a local server.
pub fn ensure_cuda_libraries_with_plan(
    cache_dir: &Path,
    consent: CudaConsent,
    probe: &dyn CudaProbe,
    plan: &DownloadPlan,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(DownloadProgress),
) -> Result<EnsureOutcome, CudaDownloadError> {
    validate_plan(plan)?;
    match consent {
        CudaConsent::Accepted => {}
        CudaConsent::Declined => {
            return Ok(EnsureOutcome::UseCpu {
                reason: UseCpuReason::Declined,
            })
        }
        CudaConsent::NotAsked => return Err(CudaDownloadError::ConsentRequired),
    }
    let Some(device) = probe.probe() else {
        return Ok(EnsureOutcome::UseCpu {
            reason: UseCpuReason::NoCudaDevice,
        });
    };
    if !driver_meets_minimum(&device.driver_version, device.compute_capability) {
        return Ok(EnsureOutcome::UseCpu {
            reason: UseCpuReason::DriverTooOld {
                found: device.driver_version.clone(),
                minimum: minimum_driver(device.compute_capability),
            },
        });
    }
    if !device
        .compute_capability
        .is_some_and(|cc| SUPPORTED_COMPUTE_CAPABILITIES.contains(&cc))
    {
        return Ok(EnsureOutcome::UseCpu {
            reason: UseCpuReason::UnsupportedComputeCapability {
                found: device.compute_capability,
            },
        });
    }
    if plan.archives.is_empty() {
        return Err(CudaDownloadError::Download(
            "no pinned CUDA archives exist for this platform".to_string(),
        ));
    }
    let tag_dir = cache_dir.join(&plan.tag);
    if is_installed(&tag_dir, plan) {
        check_cancel(cancel)?;
        return Ok(EnsureOutcome::Ready {
            lib_dir: tag_dir.join("lib"),
        });
    }
    let downloads = download_dir(cache_dir, &plan.tag);
    check_disk_space(free_space(cache_dir), needed_space(plan, &downloads))?;
    fs::create_dir_all(cache_dir)?;
    fs::create_dir_all(&downloads)?;
    let _lock = DownloadLock::acquire(&downloads)?;
    clean_stale_downloads(cache_dir, &plan.tag);
    sweep_trash(cache_dir, &plan.tag);
    let staging = StagingFolder::new(&downloads, &plan.tag);
    let result = install_into_staging(&staging.path, &downloads, plan, cancel, progress);
    if result.is_ok() {
        check_cancel(cancel)?;
        let content = staging.path.join("content");
        replace_installed(&tag_dir, &content, cache_dir, &plan.tag)?;
        // Best effort. A kept folder only wastes space. The next run
        // verifies each kept archive and skips the download.
        let _ = fs::remove_dir_all(&downloads);
    }
    result?;
    Ok(EnsureOutcome::Ready {
        lib_dir: tag_dir.join("lib"),
    })
}

/// A staging folder that removes itself on drop.
struct StagingFolder {
    path: PathBuf,
}

impl StagingFolder {
    /// A staging folder inside the locked downloads folder of the tag.
    /// A killed run cannot drop its folder. The next run of the same
    /// tag sweeps it there. The final rename stays on one volume,
    /// because the downloads folder sits inside the cache folder.
    fn new(downloads: &Path, tag: &str) -> Self {
        static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        Self {
            path: downloads.join(format!(".staging-{tag}-{}-{nanos}-{n}", std::process::id())),
        }
    }
}

impl Drop for StagingFolder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Remove leftover staging folders in `downloads`.
///
/// A killed run cannot run its staging drop. Each leftover sits in the
/// locked downloads folder of its tag. This runs while that lock is
/// held, so no live staging folder is touched. Only direct children
/// with a `.staging-` name go.
fn sweep_staging(downloads: &Path) {
    let Ok(entries) = fs::read_dir(downloads) else {
        return;
    };
    let Ok(root_canon) = fs::canonicalize(downloads) else {
        return;
    };
    for entry in entries.flatten() {
        if !entry.file_name().to_string_lossy().starts_with(".staging-") {
            continue;
        }
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Ok(canon) = fs::canonicalize(&path) else {
            continue;
        };
        if canon.parent() != Some(root_canon.as_path()) {
            continue;
        }
        let _ = fs::remove_dir_all(&path);
    }
}

/// Download and verify each archive into `downloads`, then extract
/// every archive into `staging/content`.
///
/// Verification runs right after each archive finishes. A wrong hash
/// deletes that archive and stops the run. Later archives then get no
/// request. Finished archives stay in `downloads` across calls.
fn install_into_staging(
    staging: &Path,
    downloads: &Path,
    plan: &DownloadPlan,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(DownloadProgress),
) -> Result<(), CudaDownloadError> {
    sweep_staging(downloads);
    let content = staging.join("content");
    let lib_dir = content.join("lib");
    fs::create_dir_all(&lib_dir)?;
    #[cfg(windows)]
    let agent = download_agent(plan);
    for (index, archive) in plan.archives.iter().enumerate() {
        #[cfg(windows)]
        let digest = download_archive(&agent, archive, index, plan, downloads, cancel, progress)?;
        #[cfg(not(windows))]
        let digest = download_archive(archive, index, plan, downloads, cancel, progress)?;
        report(
            progress,
            ProgressStage::Verifying,
            index,
            plan,
            archive.size,
            archive.size,
        );
        check_cancel(cancel)?;
        if digest != archive.sha256 {
            let _ = fs::remove_file(downloads.join(&archive.file_name));
            return Err(CudaDownloadError::HashMismatch {
                file_name: archive.file_name.clone(),
                expected: archive.sha256.clone(),
                got: digest,
            });
        }
    }
    for (index, archive) in plan.archives.iter().enumerate() {
        report(
            progress,
            ProgressStage::Extracting,
            index,
            plan,
            0,
            archive.size,
        );
        check_cancel(cancel)?;
        extract_archive(
            &downloads.join(&archive.file_name),
            &content,
            &lib_dir,
            &archive.component,
            cancel,
        )?;
    }
    for required in [RUNTIME_NAME, PROVIDER_NAME] {
        if !lib_dir.join(required).is_file() {
            return Err(CudaDownloadError::Extract(format!(
                "the pinned archives did not provide {required}"
            )));
        }
    }
    fs::write(content.join(COMPLETE_MARKER), marker_text(plan))?;
    Ok(())
}

/// One failed download attempt.
///
/// `Retryable` carries the file length the attempt reached. A later
/// attempt can resume from there. `Fatal` repeats will not fix. File
/// errors and HTTP 4xx answers other than 429 and 416 are fatal.
#[cfg(windows)]
enum AttemptFail {
    Retryable(CudaDownloadError, u64),
    Fatal(CudaDownloadError),
}

/// Download one archive into `downloads`, with resume and retries.
///
/// A kept partial file continues with a `Range` request. A 200 answer
/// restarts the file. A 416 answer deletes the kept bytes and restarts.
/// A body larger than the pin stops at once. The returned digest covers
/// the whole file, kept prefix included.
///
/// Retries follow `plan.stall_limit`. An attempt that leaves more bytes
/// than every attempt before it resets the span. Without a new byte,
/// attempts keep trying with a growing pause until the span since the
/// last new byte runs out. The pause sleeps in slices, so a cancel ends
/// each wait within a few hundred milliseconds.
#[cfg(windows)]
fn download_archive(
    agent: &ureq::Agent,
    archive: &PinnedArchive,
    index: usize,
    plan: &DownloadPlan,
    downloads: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(DownloadProgress),
) -> Result<String, CudaDownloadError> {
    let target = downloads.join(&archive.file_name);
    let mut high_water = file_len(&target);
    let mut last_byte_at = std::time::Instant::now();
    let mut failures_without_progress: u32 = 0;
    loop {
        match download_attempt(agent, archive, index, plan, &target, cancel, progress) {
            Ok((digest, _written)) => return Ok(digest),
            Err(AttemptFail::Fatal(error)) => return Err(error),
            Err(AttemptFail::Retryable(error, _written)) => {
                check_cancel(cancel)?;
                let now_len = file_len(&target);
                if now_len > high_water {
                    high_water = now_len;
                    last_byte_at = std::time::Instant::now();
                    failures_without_progress = 0;
                } else {
                    failures_without_progress = failures_without_progress.saturating_add(1);
                }
                let deadline = last_byte_at + plan.stall_limit;
                let now = std::time::Instant::now();
                if now >= deadline {
                    return Err(error);
                }
                let pause_ms = 250u64
                    .checked_shl(failures_without_progress.min(4))
                    .unwrap_or(4000)
                    .min(4000);
                let pause = std::time::Duration::from_millis(pause_ms).min(deadline - now);
                sleep_sliced(pause, cancel)?;
            }
        }
    }
}

/// Sleep in short slices. A cancel ends the wait at once.
#[cfg(windows)]
fn sleep_sliced(pause: std::time::Duration, cancel: &AtomicBool) -> Result<(), CudaDownloadError> {
    let deadline = std::time::Instant::now() + pause;
    loop {
        check_cancel(cancel)?;
        let now = std::time::Instant::now();
        if now >= deadline {
            return Ok(());
        }
        let slice = (deadline - now).min(std::time::Duration::from_millis(100));
        std::thread::sleep(slice);
    }
}

/// Parse a `Content-Range` header of the form `bytes <start>-<end>/<total>`.
/// The pair is (start, total). A `*` total or a malformed value gives `None`.
#[cfg(windows)]
fn parse_content_range(header: &str) -> Option<(u64, u64)> {
    let range = header.trim().strip_prefix("bytes ")?.trim();
    let (first_last, total) = range.split_once('/')?;
    let (start, _end) = first_last.split_once('-')?;
    Some((start.trim().parse().ok()?, total.trim().parse().ok()?))
}

/// One download attempt for one archive. See [`download_archive`].
/// The returned count is the bytes this attempt wrote.
#[cfg(windows)]
fn download_attempt(
    agent: &ureq::Agent,
    archive: &PinnedArchive,
    index: usize,
    plan: &DownloadPlan,
    target: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(DownloadProgress),
) -> Result<(String, u64), AttemptFail> {
    fn fatal(error: CudaDownloadError) -> AttemptFail {
        AttemptFail::Fatal(error)
    }
    fn io_fatal(error: io::Error) -> AttemptFail {
        AttemptFail::Fatal(CudaDownloadError::Io(error.to_string()))
    }
    check_cancel(cancel).map_err(fatal)?;
    let mut have = file_len(target);
    if have > archive.size {
        fs::remove_file(target).map_err(io_fatal)?;
        have = 0;
    }
    if have == archive.size && have > 0 {
        report(
            progress,
            ProgressStage::Downloading,
            index,
            plan,
            have,
            archive.size,
        );
        check_cancel(cancel).map_err(fatal)?;
        let digest = hash_file(target, cancel).map_err(fatal)?;
        return Ok((digest, 0));
    }
    let mut hasher = Sha256::new();
    if have > 0 {
        hash_prefix(target, &mut hasher, cancel).map_err(fatal)?;
    }
    report(
        progress,
        ProgressStage::Downloading,
        index,
        plan,
        have,
        archive.size,
    );
    check_cancel(cancel).map_err(fatal)?;
    loop {
        let mut request = agent.get(&archive.url);
        if have > 0 {
            request = request.header("Range", format!("bytes={have}-"));
        }
        let mut response = match request.call() {
            Ok(response) => response,
            // ureq reports a 416 answer as an error, not a response.
            Err(ureq::Error::StatusCode(416)) if have > 0 => {
                fs::remove_file(target).map_err(io_fatal)?;
                have = 0;
                hasher = Sha256::new();
                continue;
            }
            Err(ureq::Error::StatusCode(code)) => {
                check_cancel(cancel).map_err(fatal)?;
                let error = CudaDownloadError::Download(format!(
                    "{}: http status {code}",
                    archive.file_name
                ));
                if code == 429 || code >= 500 {
                    return Err(AttemptFail::Retryable(error, 0));
                }
                return Err(AttemptFail::Fatal(error));
            }
            Err(error) => {
                check_cancel(cancel).map_err(fatal)?;
                return Err(AttemptFail::Retryable(
                    CudaDownloadError::Download(format!("{}: {error}", archive.file_name)),
                    0,
                ));
            }
        };
        match response.status().as_u16() {
            200 => {
                // The server ignored the range. The body starts at byte
                // zero, so the kept prefix and its hash do not count.
                let file = std::fs::File::create(target).map_err(io_fatal)?;
                return stream_body(
                    &mut response,
                    file,
                    target,
                    archive,
                    index,
                    plan,
                    0,
                    Sha256::new(),
                    cancel,
                    progress,
                );
            }
            206 => {
                if have > 0 {
                    let range_ok = response
                        .headers()
                        .get("Content-Range")
                        .and_then(|value| value.to_str().ok())
                        .and_then(parse_content_range)
                        .is_some_and(|(start, total)| start == have && total == archive.size);
                    if !range_ok {
                        // A wrong offset would waste the whole archive
                        // at the hash. Drop the kept bytes and restart.
                        fs::remove_file(target).map_err(io_fatal)?;
                        have = 0;
                        hasher = Sha256::new();
                        continue;
                    }
                }
                let file = std::fs::OpenOptions::new()
                    .append(true)
                    .create(true)
                    .truncate(false)
                    .open(target)
                    .map_err(io_fatal)?;
                return stream_body(
                    &mut response,
                    file,
                    target,
                    archive,
                    index,
                    plan,
                    have,
                    hasher,
                    cancel,
                    progress,
                );
            }
            416 => {
                // Unreachable. ureq reports 416 as an error. The call
                // error arm above restarts the archive instead.
                return Err(AttemptFail::Fatal(CudaDownloadError::Download(format!(
                    "{}: http status 416",
                    archive.file_name
                ))));
            }
            status => {
                check_cancel(cancel).map_err(fatal)?;
                let error = CudaDownloadError::Download(format!(
                    "{}: http status {status}",
                    archive.file_name
                ));
                if status == 429 || status >= 500 {
                    return Err(AttemptFail::Retryable(error, 0));
                }
                return Err(AttemptFail::Fatal(error));
            }
        }
    }
}

/// Stream a response body into `file` from byte offset `start`.
/// `start` counts the kept prefix bytes already in the hash.
#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
fn stream_body(
    response: &mut ureq::http::Response<ureq::Body>,
    mut file: std::fs::File,
    target: &Path,
    archive: &PinnedArchive,
    index: usize,
    plan: &DownloadPlan,
    start: u64,
    mut hasher: Sha256,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(DownloadProgress),
) -> Result<(String, u64), AttemptFail> {
    let mut reader = response.body_mut().as_reader();
    let mut buf = [0u8; 64 * 1024];
    let mut done = start;
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(read) => {
                file.write_all(&buf[..read])
                    .map_err(|e| AttemptFail::Fatal(CudaDownloadError::Io(e.to_string())))?;
                hasher.update(&buf[..read]);
                done += read as u64;
                if done > archive.size {
                    drop(file);
                    let _ = fs::remove_file(target);
                    return Err(AttemptFail::Fatal(CudaDownloadError::SizeMismatch {
                        file_name: archive.file_name.clone(),
                        expected: archive.size,
                        got: done,
                    }));
                }
                report(
                    progress,
                    ProgressStage::Downloading,
                    index,
                    plan,
                    done,
                    archive.size,
                );
                check_cancel(cancel).map_err(AttemptFail::Fatal)?;
            }
            Err(error) => {
                if cancel.load(Ordering::Relaxed) {
                    return Err(AttemptFail::Fatal(CudaDownloadError::Cancelled));
                }
                return Err(AttemptFail::Retryable(
                    CudaDownloadError::Download(format!("{}: {error}", archive.file_name)),
                    done - start,
                ));
            }
        }
    }
    file.flush()
        .map_err(|e| AttemptFail::Fatal(CudaDownloadError::Io(e.to_string())))?;
    if done != archive.size {
        return Err(AttemptFail::Retryable(
            CudaDownloadError::Download(format!(
                "{}: connection ended at {done} of {} bytes",
                archive.file_name, archive.size
            )),
            done - start,
        ));
    }
    Ok((hex_digest(&hasher.finalize()), done - start))
}

/// The length of a file, or 0 when it does not exist.
fn file_len(path: &Path) -> u64 {
    fs::metadata(path).map(|meta| meta.len()).unwrap_or(0)
}

/// Hash a whole file. The cancel flag stops the read between chunks.
#[cfg(windows)]
fn hash_file(path: &Path, cancel: &AtomicBool) -> Result<String, CudaDownloadError> {
    let mut hasher = Sha256::new();
    hash_into(path, &mut hasher, cancel)?;
    Ok(hex_digest(&hasher.finalize()))
}

/// Hash the kept prefix of a partial archive into `hasher`.
#[cfg(windows)]
fn hash_prefix(
    path: &Path,
    hasher: &mut Sha256,
    cancel: &AtomicBool,
) -> Result<(), CudaDownloadError> {
    hash_into(path, hasher, cancel)
}

/// Stream a file into `hasher` in chunks.
#[cfg(windows)]
fn hash_into(
    path: &Path,
    hasher: &mut Sha256,
    cancel: &AtomicBool,
) -> Result<(), CudaDownloadError> {
    let mut file = std::fs::File::open(path)?;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buf)?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
        check_cancel(cancel)?;
    }
    Ok(())
}

/// Build the download client. Native TLS with the operating system root
/// store. A response takes at most 10 seconds to start. A read stalls
/// out after 3 seconds without bytes. A shorter `stall_limit` in the
/// plan lowers both bounds. The stall timeout only bounds silence. It
/// does not bound the total download time.
#[cfg(windows)]
fn download_agent(plan: &DownloadPlan) -> ureq::Agent {
    let tls_config = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::NativeTls)
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .build();
    let recv_response = if plan.stall_limit.is_zero() {
        std::time::Duration::from_secs(10)
    } else {
        plan.stall_limit.min(std::time::Duration::from_secs(10))
    };
    let per_read = if plan.stall_limit.is_zero() {
        std::time::Duration::from_secs(3)
    } else {
        plan.stall_limit.min(std::time::Duration::from_secs(3))
    };
    ureq::Agent::config_builder()
        .tls_config(tls_config)
        .https_only(
            !plan.archives.is_empty()
                && plan
                    .archives
                    .iter()
                    .all(|archive| archive.url.starts_with("https://")),
        )
        .timeout_connect(Some(std::time::Duration::from_secs(10)))
        .timeout_resolve(Some(std::time::Duration::from_secs(10)))
        .timeout_recv_response(Some(recv_response))
        .timeout_per_read(Some(per_read))
        .build()
        .into()
}

/// The download client exists on Windows only. Other platforms fail
/// clean. The CUDA path is Windows-only today.
#[cfg(not(windows))]
fn download_archive(
    _archive: &PinnedArchive,
    _index: usize,
    _plan: &DownloadPlan,
    _downloads: &Path,
    _cancel: &AtomicBool,
    _progress: &mut dyn FnMut(DownloadProgress),
) -> Result<String, CudaDownloadError> {
    Err(CudaDownloadError::Download(
        "the CUDA download is Windows-only".to_string(),
    ))
}

/// The hex form of a SHA-256 digest.
#[cfg(windows)]
fn hex_digest(digest: &[u8]) -> String {
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Send one progress report.
fn report(
    progress: &mut dyn FnMut(DownloadProgress),
    stage: ProgressStage,
    index: usize,
    plan: &DownloadPlan,
    bytes_done: u64,
    bytes_total: u64,
) {
    progress(DownloadProgress {
        stage,
        archive_index: index + 1,
        archive_count: plan.archives.len(),
        bytes_done,
        bytes_total,
    });
}

/// Fail with [`CudaDownloadError::Cancelled`] when the flag is set.
fn check_cancel(cancel: &AtomicBool) -> Result<(), CudaDownloadError> {
    if cancel.load(Ordering::Relaxed) {
        Err(CudaDownloadError::Cancelled)
    } else {
        Ok(())
    }
}

/// The marker text of a finished install for `plan`.
fn marker_text(plan: &DownloadPlan) -> String {
    plan.archives
        .iter()
        .map(|archive| format!("{} {}\n", archive.file_name, archive.sha256))
        .collect()
}

/// Whether `tag_dir` holds a finished install for `plan`.
fn is_installed(tag_dir: &Path, plan: &DownloadPlan) -> bool {
    let marker = match fs::read_to_string(tag_dir.join(COMPLETE_MARKER)) {
        Ok(text) => text,
        Err(_) => return false,
    };
    if marker != marker_text(plan) {
        return false;
    }
    let lib_dir = tag_dir.join("lib");
    lib_dir.join(RUNTIME_NAME).is_file() && lib_dir.join(PROVIDER_NAME).is_file()
}

/// Extract the libraries of one archive into the flat `lib_dir`.
///
/// The rule matches `tools/fetch_cuda.py`. A library member under a
/// `lib`, `bin`, or `native` folder lands in `lib_dir` by its bare file
/// name. A member under `runtimes/<rid>/` lands only for this platform
/// (`win-x64` on Windows). A package-root `LICENSE` or
/// `ThirdPartyNotices.txt` lands in the install root. The first nested
/// license file lands unchanged at `licenses/<component>-LICENSE.txt`,
/// beside the installed libraries. An archive with no license file at
/// all fails the extraction. Every other member is skipped. A member
/// with an unsafe path fails the extraction.
fn extract_archive(
    archive_path: &Path,
    content_dir: &Path,
    lib_dir: &Path,
    component: &str,
    cancel: &AtomicBool,
) -> Result<(), CudaDownloadError> {
    check_cancel(cancel)?;
    let file = std::fs::File::open(archive_path).map_err(|error| {
        CudaDownloadError::Extract(format!(
            "could not open {}: {error}",
            archive_path.display()
        ))
    })?;
    let mut found_license = false;
    let mut kept_nested_license = false;
    let mut archive = zip::ZipArchive::new(file).map_err(|error| {
        CudaDownloadError::Extract(format!(
            "could not read {} as a zip archive: {error}",
            archive_path.display()
        ))
    })?;
    for index in 0..archive.len() {
        let mut member = archive.by_index(index).map_err(|error| {
            CudaDownloadError::Extract(format!(
                "could not read a member of {}: {error}",
                archive_path.display()
            ))
        })?;
        if member.is_dir() {
            continue;
        }
        let Some(enclosed) = member.enclosed_name().map(|p| p.to_path_buf()) else {
            return Err(CudaDownloadError::Extract(format!(
                "unsafe member path in {}",
                archive_path.display()
            )));
        };
        // A part that is not valid UTF-8 drops out here. The count check below
        // rejects the member, so no lossy name reaches a file path.
        let parts: Vec<String> = enclosed
            .components()
            .filter_map(|component| match component {
                std::path::Component::Normal(part) => part.to_str().map(str::to_owned),
                _ => None,
            })
            .collect();
        if parts.len() != enclosed.components().count() {
            return Err(CudaDownloadError::Extract(format!(
                "unsafe member path in {}",
                archive_path.display()
            )));
        }
        let Some(file_name) = parts.last().cloned() else {
            continue;
        };
        let parents = &parts[..parts.len() - 1];
        let lower_name = file_name.to_lowercase();
        let lower_parents: Vec<String> = parents.iter().map(|p| p.to_lowercase()).collect();
        let is_license_name = lower_name == "license" || lower_name == "license.txt";
        if parts.len() == 1 && (is_license_name || lower_name == "thirdpartynotices.txt") {
            if is_license_name {
                found_license = true;
            }
            let target = content_dir.join(&file_name);
            copy_with_cancel(&mut member, &mut std::fs::File::create(&target)?, cancel)?;
            continue;
        }
        if parts.len() >= 2 && is_license_name {
            found_license = true;
            if !kept_nested_license {
                let licenses_dir = content_dir.join("licenses");
                fs::create_dir_all(&licenses_dir)?;
                let target = licenses_dir.join(format!("{}-LICENSE.txt", license_slug(component)));
                copy_with_cancel(&mut member, &mut std::fs::File::create(&target)?, cancel)?;
                kept_nested_license = true;
            }
            continue;
        }
        if !lower_name.ends_with(".dll") {
            continue;
        }
        if !lower_parents
            .iter()
            .any(|part| matches!(part.as_str(), "lib" | "bin" | "native"))
        {
            continue;
        }
        if let Some(position) = lower_parents.iter().position(|part| part == "runtimes") {
            let rid = lower_parents.get(position + 1).map(|s| s.as_str());
            if rid != Some(platform_rid()) {
                continue;
            }
        }
        let target = lib_dir.join(&file_name);
        copy_with_cancel(&mut member, &mut std::fs::File::create(&target)?, cancel)?;
    }
    if !found_license {
        return Err(CudaDownloadError::Extract(format!(
            "the archive {} holds no license file",
            archive_path.display()
        )));
    }
    Ok(())
}

/// A file-name-safe form of a component name for a kept license file.
/// Each character outside `[A-Za-z0-9._-]` becomes a hyphen.
fn license_slug(component: &str) -> String {
    component
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .collect()
}

/// Copy a member to its file in chunks. The cancel flag stops the copy
/// between chunks, so a large member does not run to its end first.
fn copy_with_cancel(
    reader: &mut dyn Read,
    writer: &mut dyn Write,
    cancel: &AtomicBool,
) -> Result<(), CudaDownloadError> {
    let mut buf = [0u8; 64 * 1024];
    loop {
        let read = reader.read(&mut buf)?;
        if read == 0 {
            break;
        }
        writer.write_all(&buf[..read])?;
        check_cancel(cancel)?;
    }
    writer.flush()?;
    Ok(())
}

/// The NuGet runtime identifier of this platform.
#[cfg(windows)]
fn platform_rid() -> &'static str {
    "win-x64"
}

/// The NuGet runtime identifier of this platform.
#[cfg(not(windows))]
fn platform_rid() -> &'static str {
    "linux-x64"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_space_resolves_a_relative_path() {
        // The test runner works inside this crate. A relative folder
        // that exists there names the same volume as its absolute form.
        let relative = Path::new("tests");
        if relative.exists() {
            assert!(
                free_space(relative).is_some(),
                "a relative cache path still gets a free size"
            );
        }
        let nested_missing = Path::new("tests").join("no-such-folder").join("deep");
        assert!(
            free_space(&nested_missing).is_some(),
            "a missing folder under a relative path resolves its volume"
        );
    }

    #[cfg(windows)]
    #[test]
    fn free_space_resolves_a_verbatim_path() {
        let cwd = std::env::current_dir().expect("current dir");
        let verbatim = PathBuf::from(format!(r"\\?\{}{}", cwd.display(), r"\tests"));
        assert!(
            free_space(&verbatim).is_some(),
            "a verbatim cache path still gets a free size"
        );
    }

    #[test]
    fn consent_values_round_trip() {
        for consent in [
            CudaConsent::NotAsked,
            CudaConsent::Accepted,
            CudaConsent::Declined,
        ] {
            assert_eq!(
                CudaConsent::from_str(consent.as_str()).expect("a known consent value"),
                consent
            );
        }
        assert!(CudaConsent::from_str("maybe").is_err());
    }

    #[test]
    fn marker_text_names_every_archive() {
        let plan = DownloadPlan {
            tag: "t".to_string(),
            stall_limit: std::time::Duration::from_secs(60),
            archives: vec![PinnedArchive {
                component: "c".to_string(),
                file_name: "a.zip".to_string(),
                url: "https://example.invalid/a.zip".to_string(),
                sha256: "ab".to_string(),
                size: 1,
                extracted_size: 2,
            }],
        };
        assert_eq!(marker_text(&plan), "a.zip ab\n");
    }

    #[test]
    fn nvidia_smi_line_parses_all_four_fields() {
        let device = parse_nvidia_smi_line("NVIDIA GeForce RTX 3060 Laptop GPU, 621.47, 8.6, 5546")
            .expect("a full query line");
        assert_eq!(device.name, "NVIDIA GeForce RTX 3060 Laptop GPU");
        assert_eq!(device.driver_version, "621.47");
        assert_eq!(device.compute_capability, Some((8, 6)));
        assert_eq!(device.free_memory_bytes, Some(5546 * 1024 * 1024));
    }

    #[test]
    fn driver_floor_compares_dotted_versions() {
        let ampere = Some((8, 6));
        assert!(driver_meets_minimum("528.33", ampere));
        assert!(driver_meets_minimum("576.57", ampere));
        assert!(driver_meets_minimum("621.47", ampere));
        assert!(!driver_meets_minimum("520.00", ampere));
        assert!(!driver_meets_minimum("528.32", ampere));
        assert!(!driver_meets_minimum("unknown", ampere));
        let blackwell = Some((12, 0));
        assert!(!driver_meets_minimum("551.61", blackwell));
        assert!(!driver_meets_minimum("570.64", blackwell));
        assert!(driver_meets_minimum("570.65", blackwell));
        assert!(driver_meets_minimum("621.47", blackwell));
    }

    #[test]
    fn select_device_takes_the_first_passing_or_the_first() {
        let device = |name: &str, driver: &str, cc: Option<(u32, u32)>| CudaDevice {
            name: name.to_string(),
            driver_version: driver.to_string(),
            compute_capability: cc,
            free_memory_bytes: None,
        };
        let old = device("Old", "520.00", Some((6, 1)));
        let good = device("Good", "576.57", Some((8, 6)));
        let better = device("Better", "621.47", Some((8, 9)));
        assert_eq!(
            select_device(vec![old.clone(), good.clone()]),
            Some(good.clone())
        );
        assert_eq!(
            select_device(vec![good.clone(), better.clone()]),
            Some(good.clone()),
            "the first passing device wins"
        );
        let older = device("Older", "400.00", Some((6, 0)));
        assert_eq!(
            select_device(vec![old.clone(), older]),
            Some(old.clone()),
            "with no passing device the first device wins"
        );
        assert_eq!(select_device(vec![old.clone()]), Some(old));
        assert_eq!(select_device(vec![]), None);
    }

    #[cfg(windows)]
    #[test]
    fn content_range_parses_start_and_total() {
        assert_eq!(
            parse_content_range("bytes 100-199/3521238"),
            Some((100, 3521238))
        );
        assert_eq!(parse_content_range("bytes */3521238"), None);
        assert_eq!(parse_content_range("bytes 100-199/*"), None);
        assert_eq!(parse_content_range("nonsense"), None);
    }

    #[test]
    fn needed_space_subtracts_kept_bytes() {
        let dir = std::env::temp_dir().join(format!(
            "melomae-needed-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("the clock")
                .as_nanos()
        ));
        fs::create_dir_all(&dir).expect("create the downloads folder");
        fs::write(dir.join("a.zip"), vec![0u8; 400]).expect("write kept bytes");
        let plan = DownloadPlan {
            tag: "t".to_string(),
            stall_limit: std::time::Duration::from_secs(60),
            archives: vec![PinnedArchive {
                component: "c".to_string(),
                file_name: "a.zip".to_string(),
                url: "https://example.invalid/a.zip".to_string(),
                sha256: "ab".to_string(),
                size: 1000,
                extracted_size: 300,
            }],
        };
        // 1000 - 400 kept + 300 extracted.
        assert_eq!(needed_space(&plan, &dir), 900);
        // The space check with given numbers. One byte under the
        // need refuses and names both values. The exact need
        // passes. No disk read stands in this test.
        match check_disk_space(Some(899), needed_space(&plan, &dir)) {
            Err(CudaDownloadError::OutOfDiskSpace { needed, free }) => {
                assert_eq!((needed, free), (900, 899));
            }
            other => panic!("expected OutOfDiskSpace, got {other:?}"),
        }
        assert!(check_disk_space(Some(900), needed_space(&plan, &dir)).is_ok());
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn agent_https_only_follows_the_plan_urls() {
        let https_plan = default_plan();
        assert!(
            download_agent(&https_plan).config().https_only(),
            "the production plan is all https"
        );
        let mut http_plan = default_plan();
        http_plan.archives[0].url = "http://127.0.0.1:9/x".to_string();
        assert!(
            !download_agent(&http_plan).config().https_only(),
            "a local http plan keeps plain http"
        );
    }

    #[test]
    fn disk_space_check_names_needed_and_free() {
        assert!(check_disk_space(Some(100), 100).is_ok());
        assert!(check_disk_space(None, u64::MAX).is_ok());
        match check_disk_space(Some(50), 100) {
            Err(error @ CudaDownloadError::OutOfDiskSpace { needed, free }) => {
                assert_eq!((needed, free), (100, 50));
                // The refusal text the user reads. One live read
                // test in the integration file keeps the real
                // disk path. This assert holds the wording here
                // with given numbers and no disk read.
                assert_eq!(
                    error.to_string(),
                    "the CUDA download needs 100 bytes but only 50 bytes are free"
                );
            }
            other => panic!("expected OutOfDiskSpace, got {other:?}"),
        }
    }
}
