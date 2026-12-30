//! The CUDA download core (task 37, SRS §11.12).
//!
//! A local server on `127.0.0.1` serves synthetic pinned archives. Each
//! failure case must leave no library set in the cache. The decline case
//! must make no request at all. The two real cases at the end stay ignored.
//! One case downloads the pinned archives into an empty cache. The next
//! case runs a GPU restore from that cache.

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use melomae_core::cuda_download::{
    agreements, consent_from_store, ensure_cuda_libraries, ensure_cuda_libraries_with_plan,
    record_consent, CudaConsent, CudaDevice, CudaDownloadError, CudaProbe, DownloadPlan,
    EnsureOutcome, NvidiaSmiProbe, PinnedArchive, ProgressStage, UseCpuReason,
};
use melomae_core::store::Store;

const RUNTIME_DLL: &str = "onnxruntime.dll";
const PROVIDER_DLL: &str = "onnxruntime_providers_cuda.dll";

/// A unique temporary directory that removes itself on drop.
struct TempCache {
    path: PathBuf,
}

impl TempCache {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("the clock")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "melomae-cuda-{label}-{}-{nanos}-{n}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create the temp cache");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempCache {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// One reply the local server can send for an archive.
#[derive(Clone)]
enum Reply {
    Full(Vec<u8>),
    /// Send fewer bytes than the declared content length, then close.
    Truncated(Vec<u8>, u64),
}

/// A one-connection-at-a-time HTTP server on `127.0.0.1`.
struct LocalServer {
    base_url: String,
    hits: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl LocalServer {
    fn start(routes: HashMap<String, Reply>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind the local server");
        listener.set_nonblocking(true).expect("set nonblocking");
        let port = listener.local_addr().expect("the server address").port();
        let hits = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let thread_hits = Arc::clone(&hits);
        let thread_stop = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            while !thread_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        thread_hits.fetch_add(1, Ordering::SeqCst);
                        serve_one(&mut stream, &routes);
                    }
                    Err(ref error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            base_url: format!("http://127.0.0.1:{port}"),
            hits,
            stop,
            handle: Some(handle),
        }
    }

    fn hits(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }
}

impl Drop for LocalServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// Read one request, then write the routed reply.
fn serve_one(stream: &mut std::net::TcpStream, routes: &HashMap<String, Reply>) {
    // An accepted socket can inherit the listener non-blocking mode.
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(10)));
    let mut request = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                request.extend_from_slice(&buf[..n]);
                if request.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    let text = String::from_utf8_lossy(&request);
    let raw_path = text.split_whitespace().nth(1).unwrap_or("/").to_string();
    // A proxy environment can make the client send the absolute URI form.
    let path = match raw_path.split("://").nth(1) {
        Some(rest) => match rest.find('/') {
            Some(pos) => rest[pos..].to_string(),
            None => "/".to_string(),
        },
        None => raw_path.clone(),
    };
    let name = path.trim_start_matches('/').to_string();
    if !routes.contains_key(&name) {
        eprintln!("local server: no route for {raw_path:?} (parsed {name:?})");
    }
    match routes.get(&name) {
        Some(Reply::Full(body)) => {
            let mut response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .into_bytes();
            response.extend_from_slice(body);
            let _ = stream.write_all(&response);
            let _ = stream.flush();
        }
        Some(Reply::Truncated(body, declared)) => {
            let mut response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {declared}\r\nConnection: close\r\n\r\n"
            )
            .into_bytes();
            response.extend_from_slice(body);
            let _ = stream.write_all(&response);
            let _ = stream.flush();
        }
        None => {
            let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
        }
    }
    // Close the write side, then drain until the client closes. A plain
    // drop can send a reset on Windows and abort the client read.
    let _ = stream.shutdown(std::net::Shutdown::Write);
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_millis(200)));
    let mut drain = [0u8; 4096];
    loop {
        match stream.read(&mut drain) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
    }
}

/// The CRC-32 of `data`, for the stored zip writer below.
fn crc32(data: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (i, entry) in table.iter_mut().enumerate() {
        let mut crc = i as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                0xedb88320 ^ (crc >> 1)
            } else {
                crc >> 1
            };
        }
        *entry = crc;
    }
    let mut crc = 0xffff_ffffu32;
    for byte in data {
        crc = table[((crc ^ u32::from(*byte)) & 0xff) as usize] ^ (crc >> 8);
    }
    crc ^ 0xffff_ffff
}

/// Build a zip archive with stored (uncompressed) members.
fn zip_stored(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, body) in entries {
        let crc = crc32(body);
        let offset = out.len() as u32;
        out.extend_from_slice(b"PK\x03\x04");
        out.extend_from_slice(&18u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(body);
        central.extend_from_slice(b"PK\x01\x02");
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(body.len() as u32).to_le_bytes());
        central.extend_from_slice(&(body.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let central_offset = out.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(b"PK\x05\x06");
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&central_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

/// The hex SHA-256 of `bytes`, through the core hashing helper path.
fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A probe that returns one fixed device, or none.
struct FakeProbe(Option<CudaDevice>);

impl CudaProbe for FakeProbe {
    fn probe(&self) -> Option<CudaDevice> {
        self.0.clone()
    }
}

fn gpu_present() -> FakeProbe {
    FakeProbe(Some(CudaDevice {
        name: "Fake GPU".to_string(),
        driver_version: "1.0".to_string(),
        compute_capability: None,
        free_memory_bytes: None,
    }))
}

/// The synthetic archives and their routes for one test.
fn synthetic_archives() -> Vec<(String, Vec<u8>)> {
    let ort = zip_stored(&[
        ("runtimes/win-x64/native/onnxruntime.dll", b"fake runtime"),
        (
            "runtimes/win-x64/native/onnxruntime_providers_cuda.dll",
            b"fake provider",
        ),
        (
            "runtimes/win-x64/native/onnxruntime_providers_shared.dll",
            b"fake shared",
        ),
        ("LICENSE", b"MIT License"),
        ("ThirdPartyNotices.txt", b"fake notices"),
    ]);
    let cudart = zip_stored(&[
        ("cuda_cudart/pkg/bin/cudart64_12.dll", b"fake cudart"),
        ("cuda_cudart/LICENSE", b"fake cuda license"),
    ]);
    let cudnn = zip_stored(&[
        ("cudnn/pkg/bin/cudnn64_9.dll", b"fake cudnn"),
        ("cudnn/LICENSE", b"fake cudnn license"),
    ]);
    vec![
        ("ort.zip".to_string(), ort),
        ("cudart.zip".to_string(), cudart),
        ("cudnn.zip".to_string(), cudnn),
    ]
}

/// A download plan over the local server for `archives`.
fn plan_for(base_url: &str, archives: &[(String, Vec<u8>)]) -> DownloadPlan {
    DownloadPlan {
        tag: "test-v1".to_string(),
        archives: archives
            .iter()
            .map(|(name, body)| PinnedArchive {
                component: "test".to_string(),
                file_name: name.clone(),
                url: format!("{base_url}/{name}"),
                sha256: sha256_hex(body),
                size: body.len() as u64,
            })
            .collect(),
    }
}

/// Start a server that serves every archive in full.
fn full_server(archives: &[(String, Vec<u8>)]) -> LocalServer {
    let routes: HashMap<String, Reply> = archives
        .iter()
        .map(|(name, body)| (name.clone(), Reply::Full(body.clone())))
        .collect();
    LocalServer::start(routes)
}

/// The cache tag folder a finished install occupies.
fn tag_dir(cache: &Path) -> PathBuf {
    cache.join("test-v1")
}

/// Assert that no partial install and no staging folder remain.
fn assert_no_partial_set(cache: &Path) {
    assert!(
        !tag_dir(cache).exists(),
        "no library set may remain at {}",
        tag_dir(cache).display()
    );
    if cache.exists() {
        let leftovers: Vec<PathBuf> = fs::read_dir(cache)
            .expect("read the cache")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with(".staging-"))
            })
            .collect();
        assert!(leftovers.is_empty(), "staging leftovers: {leftovers:?}");
    }
}

#[test]
fn accepted_download_installs_a_flat_library_set() {
    let archives = synthetic_archives();
    let server = full_server(&archives);
    let plan = plan_for(&server.base_url, &archives);
    let cache = TempCache::new("install");
    let cancel = AtomicBool::new(false);
    let outcome = ensure_cuda_libraries_with_plan(
        cache.path(),
        CudaConsent::Accepted,
        &gpu_present(),
        &plan,
        &cancel,
        &mut |_| {},
    )
    .expect("the accepted download must install");
    let lib_dir = match outcome {
        EnsureOutcome::Ready { lib_dir } => lib_dir,
        other => panic!("expected Ready, got {other:?}"),
    };
    assert_eq!(lib_dir, tag_dir(cache.path()).join("lib"));
    for name in [
        RUNTIME_DLL,
        PROVIDER_DLL,
        "cudart64_12.dll",
        "cudnn64_9.dll",
    ] {
        assert!(lib_dir.join(name).is_file(), "missing {name}");
    }
    assert!(tag_dir(cache.path()).join(".complete").is_file());
}

#[test]
fn second_run_reuses_the_cache_without_requests() {
    let archives = synthetic_archives();
    let server = full_server(&archives);
    let plan = plan_for(&server.base_url, &archives);
    let cache = TempCache::new("reuse");
    let cancel = AtomicBool::new(false);
    ensure_cuda_libraries_with_plan(
        cache.path(),
        CudaConsent::Accepted,
        &gpu_present(),
        &plan,
        &cancel,
        &mut |_| {},
    )
    .expect("the first run must install");
    let hits_after_first = server.hits();
    assert!(hits_after_first > 0, "the first run must download");
    let outcome = ensure_cuda_libraries_with_plan(
        cache.path(),
        CudaConsent::Accepted,
        &gpu_present(),
        &plan,
        &cancel,
        &mut |_| {},
    )
    .expect("the second run must reuse the cache");
    assert!(matches!(outcome, EnsureOutcome::Ready { .. }));
    assert_eq!(
        server.hits(),
        hits_after_first,
        "the second run made requests"
    );
}

#[test]
fn wrong_hash_leaves_no_library_set() {
    let archives = synthetic_archives();
    let server = full_server(&archives);
    let mut plan = plan_for(&server.base_url, &archives);
    plan.archives[1].sha256 = "0".repeat(64);
    let cache = TempCache::new("wrong-hash");
    let cancel = AtomicBool::new(false);
    let error = ensure_cuda_libraries_with_plan(
        cache.path(),
        CudaConsent::Accepted,
        &gpu_present(),
        &plan,
        &cancel,
        &mut |_| {},
    )
    .expect_err("a wrong hash must fail");
    assert!(
        matches!(error, CudaDownloadError::HashMismatch { .. }),
        "{error}"
    );
    assert_no_partial_set(cache.path());
}

#[test]
fn cut_connection_leaves_no_library_set() {
    let archives = synthetic_archives();
    let mut routes: HashMap<String, Reply> = archives
        .iter()
        .map(|(name, body)| (name.clone(), Reply::Full(body.clone())))
        .collect();
    let (name, body) = &archives[0];
    routes.insert(
        name.clone(),
        Reply::Truncated(body.clone(), body.len() as u64 + 4096),
    );
    let server = LocalServer::start(routes);
    let plan = plan_for(&server.base_url, &archives);
    let cache = TempCache::new("cut");
    let cancel = AtomicBool::new(false);
    let result = ensure_cuda_libraries_with_plan(
        cache.path(),
        CudaConsent::Accepted,
        &gpu_present(),
        &plan,
        &cancel,
        &mut |_| {},
    );
    assert!(result.is_err(), "a cut connection must fail");
    assert_no_partial_set(cache.path());
}

#[test]
fn cancel_during_download_leaves_no_library_set() {
    let archives = synthetic_archives();
    let server = full_server(&archives);
    let plan = plan_for(&server.base_url, &archives);
    let cache = TempCache::new("cancel-download");
    let cancel = AtomicBool::new(false);
    let error = ensure_cuda_libraries_with_plan(
        cache.path(),
        CudaConsent::Accepted,
        &gpu_present(),
        &plan,
        &cancel,
        &mut |progress| {
            if progress.stage == ProgressStage::Downloading && progress.bytes_done > 0 {
                cancel.store(true, Ordering::SeqCst);
            }
        },
    )
    .expect_err("a cancel during download must fail");
    assert!(matches!(error, CudaDownloadError::Cancelled), "{error}");
    assert_no_partial_set(cache.path());
}

#[test]
fn cancel_at_verify_leaves_no_library_set() {
    let archives = synthetic_archives();
    let server = full_server(&archives);
    let plan = plan_for(&server.base_url, &archives);
    let cache = TempCache::new("cancel-verify");
    let cancel = AtomicBool::new(false);
    let error = ensure_cuda_libraries_with_plan(
        cache.path(),
        CudaConsent::Accepted,
        &gpu_present(),
        &plan,
        &cancel,
        &mut |progress| {
            if progress.stage == ProgressStage::Verifying {
                cancel.store(true, Ordering::SeqCst);
            }
        },
    )
    .expect_err("a cancel at verify must fail");
    assert!(matches!(error, CudaDownloadError::Cancelled), "{error}");
    assert_no_partial_set(cache.path());
}

#[test]
fn cancel_at_extract_leaves_no_library_set() {
    let archives = synthetic_archives();
    let server = full_server(&archives);
    let plan = plan_for(&server.base_url, &archives);
    let cache = TempCache::new("cancel-extract");
    let cancel = AtomicBool::new(false);
    let error = ensure_cuda_libraries_with_plan(
        cache.path(),
        CudaConsent::Accepted,
        &gpu_present(),
        &plan,
        &cancel,
        &mut |progress| {
            if progress.stage == ProgressStage::Extracting {
                cancel.store(true, Ordering::SeqCst);
            }
        },
    )
    .expect_err("a cancel at extract must fail");
    assert!(matches!(error, CudaDownloadError::Cancelled), "{error}");
    assert_no_partial_set(cache.path());
}

#[test]
fn unwritable_cache_folder_fails_without_a_partial_set() {
    let archives = synthetic_archives();
    let server = full_server(&archives);
    let plan = plan_for(&server.base_url, &archives);
    let holder = TempCache::new("unwritable");
    let blocker = holder.path().join("blocker.bin");
    fs::write(&blocker, b"a file, not a folder").expect("write the blocker file");
    let cache = blocker.join("cache");
    let cancel = AtomicBool::new(false);
    let result = ensure_cuda_libraries_with_plan(
        &cache,
        CudaConsent::Accepted,
        &gpu_present(),
        &plan,
        &cancel,
        &mut |_| {},
    );
    assert!(result.is_err(), "an unwritable cache must fail");
    assert_eq!(
        fs::read(&blocker).expect("read the blocker back"),
        b"a file, not a folder"
    );
}

#[test]
fn decline_downloads_nothing_and_reports_the_cpu() {
    let archives = synthetic_archives();
    let server = full_server(&archives);
    let plan = plan_for(&server.base_url, &archives);
    let cache = TempCache::new("decline");
    let cache_dir = cache.path().join("not-created");
    let cancel = AtomicBool::new(false);
    let outcome = ensure_cuda_libraries_with_plan(
        &cache_dir,
        CudaConsent::Declined,
        &gpu_present(),
        &plan,
        &cancel,
        &mut |_| {},
    )
    .expect("a decline must report the CPU outcome");
    assert!(
        matches!(
            outcome,
            EnsureOutcome::UseCpu {
                reason: UseCpuReason::Declined
            }
        ),
        "{outcome:?}"
    );
    assert_eq!(server.hits(), 0, "a decline must make no request");
    assert!(!cache_dir.exists(), "a decline must create no cache folder");
}

#[test]
fn not_asked_refuses_to_download() {
    let archives = synthetic_archives();
    let server = full_server(&archives);
    let plan = plan_for(&server.base_url, &archives);
    let cache = TempCache::new("not-asked");
    let cancel = AtomicBool::new(false);
    let error = ensure_cuda_libraries_with_plan(
        cache.path(),
        CudaConsent::NotAsked,
        &gpu_present(),
        &plan,
        &cancel,
        &mut |_| {},
    )
    .expect_err("no accepted consent must refuse the download");
    assert!(
        matches!(error, CudaDownloadError::ConsentRequired),
        "{error}"
    );
    assert_eq!(server.hits(), 0, "a refusal must make no request");
    assert_no_partial_set(cache.path());
}

#[test]
fn no_gpu_downloads_nothing() {
    let archives = synthetic_archives();
    let server = full_server(&archives);
    let plan = plan_for(&server.base_url, &archives);
    let cache = TempCache::new("no-gpu");
    let cancel = AtomicBool::new(false);
    let outcome = ensure_cuda_libraries_with_plan(
        cache.path(),
        CudaConsent::Accepted,
        &FakeProbe(None),
        &plan,
        &cancel,
        &mut |_| {},
    )
    .expect("no GPU must report the CPU outcome");
    assert!(
        matches!(
            outcome,
            EnsureOutcome::UseCpu {
                reason: UseCpuReason::NoCudaDevice
            }
        ),
        "{outcome:?}"
    );
    assert_eq!(server.hits(), 0, "no GPU must make no request");
}

#[test]
fn consent_persists_in_the_settings_store() {
    let holder = TempCache::new("consent-store");
    let db = holder.path().join("settings.db");
    {
        let store = Store::open(&db).expect("open the store");
        assert_eq!(
            consent_from_store(&store).expect("read the default consent"),
            CudaConsent::NotAsked
        );
        record_consent(&store, CudaConsent::Accepted).expect("record the consent");
    }
    let store = Store::open(&db).expect("reopen the store");
    assert_eq!(
        consent_from_store(&store).expect("read the stored consent"),
        CudaConsent::Accepted
    );
    record_consent(&store, CudaConsent::Declined).expect("record the decline");
    assert_eq!(
        consent_from_store(&store).expect("read the decline"),
        CudaConsent::Declined
    );
}

#[test]
fn agreements_name_each_nvidia_agreement_with_a_link() {
    let list = agreements();
    assert!(!list.is_empty());
    for agreement in list {
        assert!(
            !agreement.component.is_empty(),
            "a component name is required"
        );
        assert!(
            !agreement.agreement.is_empty(),
            "an agreement name is required"
        );
        assert!(
            agreement.url.starts_with("https://"),
            "an agreement link must be https: {}",
            agreement.url
        );
    }
    assert!(
        list.iter()
            .any(|a| a.url.contains("docs.nvidia.com/cuda/eula")),
        "the CUDA agreement link must be present"
    );
    assert!(
        list.iter().any(|a| a.agreement.contains("cuDNN")),
        "the cuDNN agreement must be named"
    );
}

/// The cache folder for a real run, from `MELOMAE_CUDA_REAL_CACHE`.
fn real_cache() -> PathBuf {
    std::env::var_os("MELOMAE_CUDA_REAL_CACHE")
        .map(PathBuf::from)
        .expect("set MELOMAE_CUDA_REAL_CACHE to an empty folder under .claygo/dl first")
}

/// Download the pinned archives into an empty cache (task 37 acceptance 1).
/// Run with: `cargo test -p melomae-core --test cuda_download real_download --ignore --nocapture`
#[test]
#[ignore]
fn real_download_into_empty_cache() {
    let cache = real_cache();
    assert!(
        !cache.join("v1.31.1-cuda12").exists(),
        "the real cache must start empty: {}",
        cache.display()
    );
    let cancel = AtomicBool::new(false);
    let seen = Arc::new(Mutex::new(ProgressStage::Downloading));
    let outcome = ensure_cuda_libraries(
        &cache,
        CudaConsent::Accepted,
        &NvidiaSmiProbe,
        &cancel,
        &mut |progress| {
            let mut stage = seen.lock().expect("the stage lock");
            if *stage != progress.stage {
                *stage = progress.stage;
                eprintln!(
                    "stage {:?} archive {}/{}",
                    progress.stage, progress.archive_index, progress.archive_count
                );
            }
        },
    )
    .expect("the real download must install");
    match outcome {
        EnsureOutcome::Ready { lib_dir } => {
            assert!(
                lib_dir.join(RUNTIME_DLL).is_file(),
                "the runtime is missing"
            );
            assert!(
                lib_dir.join(PROVIDER_DLL).is_file(),
                "the provider is missing"
            );
            eprintln!("ready: {}", lib_dir.display());
        }
        other => panic!("expected Ready, got {other:?}"),
    }
}

/// Run one GPU restore from the cache that the real download filled.
/// Run in a `heavy` slot with the same `MELOMAE_CUDA_REAL_CACHE` value.
#[test]
#[ignore]
fn real_gpu_restore_from_downloaded_cache() {
    use melomae_core::decode::decode_file;
    use melomae_core::inference::{
        gpu_provider_available, load_onnx_backend_on_device, Device, RestoreBackend,
        RestoreOutcome, RestoreSettings,
    };
    let cache = real_cache();
    let lib_dir = cache.join("v1.31.1-cuda12").join("lib");
    let runtime = lib_dir.join(RUNTIME_DLL);
    assert!(
        runtime.is_file(),
        "run real_download_into_empty_cache first. Missing: {}",
        runtime.display()
    );
    assert!(
        gpu_provider_available(&runtime, &lib_dir),
        "the CUDA provider must be available from the downloaded cache"
    );
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("the repository root");
    let model = root.join("models").join("apollo.onnx");
    let backend = load_onnx_backend_on_device(&runtime, &model, Device::Gpu, Some(&lib_dir))
        .expect("the GPU backend must open from the downloaded cache");
    let input = root.join("tools").join("parity").join("input_wav.wav");
    let decoded = decode_file(&input).expect("decode the parity fixture");
    let channels = decoded.channels().to_vec();
    let settings = RestoreSettings {
        chunk_seconds: None,
        overlap_seconds: 1.0,
        chunk_pad_seconds: 1.0,
    };
    let outcome = backend
        .restore(&channels, &settings, &mut |_| {}, &AtomicBool::new(false))
        .expect("the GPU restore must complete");
    let restored = match outcome {
        RestoreOutcome::Complete(channels) => channels,
        RestoreOutcome::Cancelled => panic!("the GPU restore must not cancel"),
    };
    assert_eq!(restored.len(), channels.len());
    for (got, want) in restored.iter().zip(channels.iter()) {
        assert_eq!(got.len(), want.len());
        assert!(
            got.iter().all(|v| v.is_finite()),
            "the output must be finite"
        );
    }
    eprintln!("gpu restore ok: {} channels", restored.len());
}
