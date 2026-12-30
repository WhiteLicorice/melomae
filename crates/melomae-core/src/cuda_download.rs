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
/// Lane A writes a CUDA device query for compute capability and free
/// memory on branch `lane/gpu-query`. When that query lands, its result
/// fills `compute_capability` and `free_memory_bytes` here. The default
/// probe below is the place that call goes. No second query lives here.
pub trait CudaProbe {
    /// The first CUDA-capable device, or `None` when none exists.
    fn probe(&self) -> Option<CudaDevice>;
}

/// The default probe. It reads the device name and the driver version
/// from `nvidia-smi`. It leaves the lane A fields empty until that
/// query lands.
#[derive(Debug, Clone, Copy, Default)]
pub struct NvidiaSmiProbe;

impl CudaProbe for NvidiaSmiProbe {
    fn probe(&self) -> Option<CudaDevice> {
        let output = Command::new("nvidia-smi")
            .args([
                "--query-gpu=name,driver_version",
                "--format=csv,noheader,nounits",
            ])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let line = text.lines().find(|line| !line.trim().is_empty())?;
        let mut parts = line.split(',');
        let name = parts.next()?.trim().to_string();
        let driver_version = parts.next().unwrap_or("").trim().to_string();
        if name.is_empty() {
            return None;
        }
        // Lane A: replace this return with the lane/gpu-query result. That
        // query reads compute_cap and memory.free for the same device.
        Some(CudaDevice {
            name,
            driver_version,
            compute_capability: None,
            free_memory_bytes: None,
        })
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
pub fn agreements() -> &'static [CudaAgreement] {
    &[
        CudaAgreement {
            component: "CUDA Runtime, cuBLAS, cuFFT, and cuRAND 12.9",
            agreement: "NVIDIA Software License Agreement and CUDA Supplement",
            url: "https://docs.nvidia.com/cuda/eula/",
        },
        CudaAgreement {
            component: "cuDNN 9.27",
            agreement: "NVIDIA Software Development Kit License Agreement and cuDNN Supplement",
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
}

/// One download plan. The tag names the cache folder of a finished
/// install. The archives list the pins in download order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadPlan {
    /// The cache folder name for this pin set.
    pub tag: String,
    /// The pinned archives.
    pub archives: Vec<PinnedArchive>,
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
        ),
        (
            "CUDA Runtime 12.9.79",
            "cuda_cudart-windows-x86_64-12.9.79-archive.zip",
            "cuda_cudart/windows-x86_64/cuda_cudart-windows-x86_64-12.9.79-archive.zip",
            "179e9c43b0735ffe67207b3da556eb5a0c50f3047961882b7657d3b822d34ef8",
            3_521_238,
        ),
        (
            "CUDA cuBLAS 12.9.1.4",
            "libcublas-windows-x86_64-12.9.1.4-archive.zip",
            "libcublas/windows-x86_64/libcublas-windows-x86_64-12.9.1.4-archive.zip",
            "d534d98b0b453a98914dbf3adf47d7e84b55037abf02f87466439e1dcef581ed",
            549_755_186,
        ),
        (
            "CUDA cuFFT 11.4.1.4",
            "libcufft-windows-x86_64-11.4.1.4-archive.zip",
            "libcufft/windows-x86_64/libcufft-windows-x86_64-11.4.1.4-archive.zip",
            "f26f80bb9abff3269c548e1559e8c2b4ba58ccb8acc6095bbc6404fc962d4b80",
            198_361_265,
        ),
        (
            "CUDA cuRAND 10.3.10.19",
            "libcurand-windows-x86_64-10.3.10.19-archive.zip",
            "libcurand/windows-x86_64/libcurand-windows-x86_64-10.3.10.19-archive.zip",
            "d0411f0b8c07e90d0fb6e01bfa7a54c9cb80f2ddf67e4ded2d96a50e19aadad6",
            67_904_600,
        ),
        (
            "cuDNN 9.27.0.42 (cuda12)",
            "cudnn-windows-x86_64-9.27.0.42_cuda12-archive.zip",
            "cudnn/windows-x86_64/cudnn-windows-x86_64-9.27.0.42_cuda12-archive.zip",
            "93949680d6499ad0f17fc1abb131825c9dd41b460844513f608e840e0c8ce72b",
            1_924_314_965,
        ),
    ];
    DownloadPlan {
        tag: "v1.31.1-cuda12".to_string(),
        archives: pinned
            .into_iter()
            .map(|(component, file_name, path, sha256, size)| {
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
                }
            })
            .collect(),
    }
}

/// The production pin set off Windows. The CUDA path is Windows-only
/// today. A later Linux plan reads the same manifests.
#[cfg(not(windows))]
pub fn default_plan() -> DownloadPlan {
    DownloadPlan {
        tag: "v1.31.1-cuda12".to_string(),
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UseCpuReason {
    /// The user declined the NVIDIA terms.
    Declined,
    /// No CUDA-capable device exists on this machine.
    NoCudaDevice,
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
    match consent {
        CudaConsent::Accepted => {}
        CudaConsent::Declined => {
            return Ok(EnsureOutcome::UseCpu {
                reason: UseCpuReason::Declined,
            })
        }
        CudaConsent::NotAsked => return Err(CudaDownloadError::ConsentRequired),
    }
    if probe.probe().is_none() {
        return Ok(EnsureOutcome::UseCpu {
            reason: UseCpuReason::NoCudaDevice,
        });
    }
    if plan.archives.is_empty() {
        return Err(CudaDownloadError::Download(
            "no pinned CUDA archives exist for this platform".to_string(),
        ));
    }
    let tag_dir = cache_dir.join(&plan.tag);
    if is_installed(&tag_dir, plan) {
        return Ok(EnsureOutcome::Ready {
            lib_dir: tag_dir.join("lib"),
        });
    }
    fs::create_dir_all(cache_dir)?;
    let staging = StagingFolder::new(cache_dir, &plan.tag);
    let result = install_into_staging(&staging.path, plan, cancel, progress);
    if result.is_ok() {
        let content = staging.path.join("content");
        if tag_dir.exists() {
            fs::remove_dir_all(&tag_dir)?;
        }
        fs::rename(&content, &tag_dir).map_err(|error| {
            CudaDownloadError::Io(format!(
                "could not install the CUDA libraries into {}: {error}",
                tag_dir.display()
            ))
        })?;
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
    fn new(cache_dir: &Path, tag: &str) -> Self {
        static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        Self {
            path: cache_dir.join(format!(".staging-{tag}-{}-{nanos}-{n}", std::process::id())),
        }
    }
}

impl Drop for StagingFolder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Download, verify, and extract every archive into `staging/content`.
fn install_into_staging(
    staging: &Path,
    plan: &DownloadPlan,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(DownloadProgress),
) -> Result<(), CudaDownloadError> {
    let content = staging.join("content");
    let lib_dir = content.join("lib");
    let downloads = staging.join("downloads");
    fs::create_dir_all(&lib_dir)?;
    fs::create_dir_all(&downloads)?;
    let mut digests: Vec<String> = Vec::with_capacity(plan.archives.len());
    for (index, archive) in plan.archives.iter().enumerate() {
        let target = downloads.join(&archive.file_name);
        let digest = download_one(archive, index, plan, &target, cancel, progress)?;
        digests.push(digest);
    }
    for (index, archive) in plan.archives.iter().enumerate() {
        report(
            progress,
            ProgressStage::Verifying,
            index,
            plan,
            archive.size,
            archive.size,
        );
        check_cancel(cancel)?;
        let got = &digests[index];
        if got != &archive.sha256 {
            return Err(CudaDownloadError::HashMismatch {
                file_name: archive.file_name.clone(),
                expected: archive.sha256.clone(),
                got: got.clone(),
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
        extract_archive(&downloads.join(&archive.file_name), &content, &lib_dir)?;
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

/// Stream one archive to `target`. The digest covers the streamed bytes.
#[cfg(windows)]
fn download_one(
    archive: &PinnedArchive,
    index: usize,
    plan: &DownloadPlan,
    target: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(DownloadProgress),
) -> Result<String, CudaDownloadError> {
    report(
        progress,
        ProgressStage::Downloading,
        index,
        plan,
        0,
        archive.size,
    );
    check_cancel(cancel)?;
    // The build uses the operating system TLS store. The default ureq
    // provider is Rustls. This build does not enable that feature.
    let tls_config = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::NativeTls)
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .build();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .tls_config(tls_config)
        .build()
        .into();
    let mut response = agent
        .get(&archive.url)
        .call()
        .map_err(|error| CudaDownloadError::Download(format!("{}: {error}", archive.file_name)))?;
    let mut reader = response.body_mut().as_reader();
    let mut file = std::fs::File::create(target)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut done: u64 = 0;
    loop {
        let read = reader.read(&mut buf).map_err(|error| {
            CudaDownloadError::Download(format!("{}: {error}", archive.file_name))
        })?;
        if read == 0 {
            break;
        }
        file.write_all(&buf[..read])?;
        hasher.update(&buf[..read]);
        done += read as u64;
        report(
            progress,
            ProgressStage::Downloading,
            index,
            plan,
            done,
            archive.size,
        );
        check_cancel(cancel)?;
    }
    file.flush()?;
    if done != archive.size {
        return Err(CudaDownloadError::SizeMismatch {
            file_name: archive.file_name.clone(),
            expected: archive.size,
            got: done,
        });
    }
    Ok(hex_digest(&hasher.finalize()))
}

/// The download client exists on Windows only. Other platforms fail
/// clean. The CUDA path is Windows-only today.
#[cfg(not(windows))]
fn download_one(
    _archive: &PinnedArchive,
    _index: usize,
    _plan: &DownloadPlan,
    _target: &Path,
    _cancel: &AtomicBool,
    _progress: &mut dyn FnMut(DownloadProgress),
) -> Result<String, CudaDownloadError> {
    Err(CudaDownloadError::Download(
        "the CUDA download is Windows-only".to_string(),
    ))
}

/// The hex form of a SHA-256 digest.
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
/// `ThirdPartyNotices.txt` lands in the install root. Every other member
/// is skipped. A member with an unsafe path fails the extraction.
fn extract_archive(
    archive_path: &Path,
    content_dir: &Path,
    lib_dir: &Path,
) -> Result<(), CudaDownloadError> {
    let file = std::fs::File::open(archive_path).map_err(|error| {
        CudaDownloadError::Extract(format!(
            "could not open {}: {error}",
            archive_path.display()
        ))
    })?;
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
        let parts: Vec<String> = enclosed
            .components()
            .filter_map(|component| match component {
                std::path::Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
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
        if parts.len() == 1 && (lower_name == "license" || lower_name == "thirdpartynotices.txt") {
            let target = content_dir.join(&file_name);
            io::copy(&mut member, &mut std::fs::File::create(&target)?)?;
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
        io::copy(&mut member, &mut std::fs::File::create(&target)?)?;
    }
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
            archives: vec![PinnedArchive {
                component: "c".to_string(),
                file_name: "a.zip".to_string(),
                url: "https://example.invalid/a.zip".to_string(),
                sha256: "ab".to_string(),
                size: 1,
            }],
        };
        assert_eq!(marker_text(&plan), "a.zip ab\n");
    }
}
