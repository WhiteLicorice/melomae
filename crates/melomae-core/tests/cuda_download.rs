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
    agreements, consent_from_store, download_dir, ensure_cuda_libraries,
    ensure_cuda_libraries_with_plan, free_space, record_consent, CudaConsent, CudaDevice,
    CudaDownloadError, CudaProbe, DownloadPlan, EnsureOutcome, NvidiaSmiProbe, PinnedArchive,
    ProgressStage, UseCpuReason,
};
use melomae_core::store::Store;

const RUNTIME_DLL: &str = "onnxruntime.dll";
const PROVIDER_DLL: &str = "onnxruntime_providers_cuda.dll";

/// Remove stale cache folders of one label below `base`. A folder
/// counts as ours only when its name carries the label prefix and an
/// tail of three numbers after it, the shape `TempCache::new` makes. Only
/// a folder whose last change is more than one hour old goes, because
/// a second run may be active. A failed delete is not an error.
fn sweep_old_caches(base: &Path, label: &str) {
    let prefix = format!("melomae-cuda-{label}-");
    let Ok(entries) = fs::read_dir(base) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(tail) = name.strip_prefix(&prefix) else {
            continue;
        };
        let parts: Vec<&str> = tail.split('-').collect();
        let numeric_tail = parts.len() == 3
            && parts
                .iter()
                .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()));
        if !numeric_tail {
            continue;
        }
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let stale = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .map(|modified| {
                now.duration_since(modified)
                    .is_ok_and(|age| age > std::time::Duration::from_secs(3600))
            })
            .unwrap_or(false);
        if stale {
            let _ = fs::remove_dir_all(&path);
        }
    }
}

/// A unique temporary directory below the cargo target temp folder
/// that removes itself on drop. The folder then stays on the target
/// drive instead of the user temp folder. A test that loads a library
/// from the cache keeps its files locked until the process ends, so
/// the drop delete can fail; the next run sweeps folders older than
/// one hour.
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
        let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
        sweep_old_caches(&base, label);
        let path = base.join(format!(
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
    /// Honor a `Range` request with 206 and the rest of the body.
    RangeAware(Vec<u8>),
    /// Ignore `Range` and send the full body with 200.
    RangeIgnored(Vec<u8>),
    /// Answer 416 to a `Range` request and 200 otherwise.
    RangeUnsatisfiable(Vec<u8>),
    /// Close the first connection without a reply, then serve in full.
    DropOnce(Vec<u8>, Arc<AtomicBool>),
    /// Send headers and a prefix, then send nothing for a while.
    StallAfter(Vec<u8>, usize),
    /// Accept the connection and send nothing for a while.
    StallSilent,
    /// Cut the connection after some bytes, a counted number of times.
    CutNTimes(Vec<u8>, Arc<AtomicUsize>),
    /// Answer with this status code and no body.
    Status(u16),
    /// Answer with this status code once, then serve the body in full.
    StatusThenFull(u16, Vec<u8>, Arc<AtomicBool>),
    /// Answer a range request with a wrong Content-Range start.
    WrongRange(Vec<u8>),
    /// Always answer 206, with or without a range request.
    Always206(Vec<u8>),
}

/// A one-connection-at-a-time HTTP server on `127.0.0.1`.
struct LocalServer {
    base_url: String,
    hits: Arc<AtomicUsize>,
    name_hits: Arc<Mutex<HashMap<String, usize>>>,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl LocalServer {
    fn start(routes: HashMap<String, Reply>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind the local server");
        listener.set_nonblocking(true).expect("set nonblocking");
        let port = listener.local_addr().expect("the server address").port();
        let hits = Arc::new(AtomicUsize::new(0));
        let name_hits = Arc::new(Mutex::new(HashMap::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let thread_hits = Arc::clone(&hits);
        let thread_name_hits = Arc::clone(&name_hits);
        let thread_stop = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            while !thread_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        thread_hits.fetch_add(1, Ordering::SeqCst);
                        serve_one(&mut stream, &routes, &thread_name_hits);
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
            name_hits,
            stop,
            handle: Some(handle),
        }
    }

    fn hits(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }

    fn hits_for(&self, name: &str) -> usize {
        self.name_hits
            .lock()
            .expect("the name hits lock")
            .get(name)
            .copied()
            .unwrap_or(0)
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

/// The start byte of a `Range: bytes=N-` header, or 0.
fn range_start(range: &Option<String>) -> usize {
    range
        .as_deref()
        .and_then(|value| value.strip_prefix("bytes="))
        .and_then(|value| value.trim_end_matches('-').parse::<usize>().ok())
        .unwrap_or(0)
}

/// A complete 200 response for `body`.
fn ok_response(body: &[u8]) -> Vec<u8> {
    let mut response = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    response.extend_from_slice(body);
    response
}

/// Read one request, then write the routed reply.
fn serve_one(
    stream: &mut std::net::TcpStream,
    routes: &HashMap<String, Reply>,
    name_hits: &Arc<Mutex<HashMap<String, usize>>>,
) {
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
    *name_hits
        .lock()
        .expect("the name hits lock")
        .entry(name.clone())
        .or_insert(0) += 1;
    let range_header = text.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.trim()
            .eq_ignore_ascii_case("range")
            .then(|| value.trim().to_string())
    });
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
        Some(Reply::RangeAware(body)) => {
            let start = range_header
                .as_deref()
                .and_then(|value| value.strip_prefix("bytes="))
                .and_then(|value| value.trim_end_matches('-').parse::<usize>().ok())
                .unwrap_or(0);
            if start == 0 || start > body.len() {
                let _ = stream.write_all(&ok_response(body));
            } else {
                let rest = &body[start..];
                let mut response = format!(
                    "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {start}-{}/{}\r\nConnection: close\r\n\r\n",
                    rest.len(),
                    body.len() - 1,
                    body.len()
                )
                .into_bytes();
                response.extend_from_slice(rest);
                let _ = stream.write_all(&response);
                let _ = stream.flush();
            }
        }
        Some(Reply::RangeIgnored(body)) => {
            let _ = stream.write_all(&ok_response(body));
        }
        Some(Reply::RangeUnsatisfiable(body)) => {
            if range_header.is_some() {
                let _ = stream.write_all(
                    b"HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
            } else {
                let _ = stream.write_all(&ok_response(body));
            }
            let _ = stream.flush();
        }
        Some(Reply::DropOnce(body, dropped)) => {
            if dropped.swap(true, Ordering::SeqCst) {
                let _ = stream.write_all(&ok_response(body));
                let _ = stream.flush();
            }
        }
        Some(Reply::StallAfter(body, prefix)) => {
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body[..(*prefix).min(body.len())]);
            let _ = stream.flush();
            std::thread::sleep(std::time::Duration::from_secs(6));
        }
        Some(Reply::StallSilent) => {
            std::thread::sleep(std::time::Duration::from_secs(6));
        }
        Some(Reply::CutNTimes(body, remaining)) => {
            let start = range_start(&range_header);
            if remaining.load(Ordering::SeqCst) > 0 {
                remaining.fetch_sub(1, Ordering::SeqCst);
                let end = (start + 64).min(body.len());
                let chunk = &body[start..end];
                let head = if start > 0 {
                    format!("HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {start}-{}/{}\r\nConnection: close\r\n\r\n", chunk.len(), body.len().saturating_sub(1), body.len())
                } else {
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    )
                };
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(chunk);
                let _ = stream.flush();
            } else if start > 0 && start < body.len() {
                let rest = &body[start..];
                let mut response = format!("HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {start}-{}/{}\r\nConnection: close\r\n\r\n", rest.len(), body.len() - 1, body.len()).into_bytes();
                response.extend_from_slice(rest);
                let _ = stream.write_all(&response);
                let _ = stream.flush();
            } else {
                let _ = stream.write_all(&ok_response(body));
                let _ = stream.flush();
            }
        }
        Some(Reply::Status(code)) => {
            let _ = stream.write_all(
                format!("HTTP/1.1 {code} X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .as_bytes(),
            );
            let _ = stream.flush();
        }
        Some(Reply::StatusThenFull(code, body, responded)) => {
            if responded.swap(true, Ordering::SeqCst) {
                let _ = stream.write_all(&ok_response(body));
            } else {
                let _ = stream.write_all(
                    format!("HTTP/1.1 {code} X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .as_bytes(),
                );
            }
            let _ = stream.flush();
        }
        Some(Reply::Always206(body)) => {
            let start = range_start(&range_header);
            let rest = &body[start.min(body.len())..];
            let mut response = format!("HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {start}-{}/{}\r\nConnection: close\r\n\r\n", rest.len(), body.len().saturating_sub(1), body.len()).into_bytes();
            response.extend_from_slice(rest);
            let _ = stream.write_all(&response);
            let _ = stream.flush();
        }
        Some(Reply::WrongRange(body)) => {
            if range_header.is_some() {
                let start = range_start(&range_header);
                let rest = &body[start.min(body.len())..];
                let mut response = format!("HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes 0-{}/{}\r\nConnection: close\r\n\r\n", rest.len(), body.len().saturating_sub(1), body.len()).into_bytes();
                response.extend_from_slice(rest);
                let _ = stream.write_all(&response);
            } else {
                let _ = stream.write_all(&ok_response(body));
            }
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
        driver_version: "576.57".to_string(),
        compute_capability: Some((8, 6)),
        free_memory_bytes: Some(6 * 1024 * 1024 * 1024),
    }))
}

fn gpu_with(driver: &str, compute_capability: Option<(u32, u32)>) -> FakeProbe {
    FakeProbe(Some(CudaDevice {
        name: "Fake GPU".to_string(),
        driver_version: driver.to_string(),
        compute_capability,
        free_memory_bytes: Some(6 * 1024 * 1024 * 1024),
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
        stall_limit: std::time::Duration::from_secs(60),
        archives: archives
            .iter()
            .map(|(name, body)| PinnedArchive {
                component: name.trim_end_matches(".zip").to_string(),
                file_name: name.clone(),
                url: format!("{base_url}/{name}"),
                sha256: sha256_hex(body),
                size: body.len() as u64,
                extracted_size: body.len() as u64,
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
#[cfg_attr(not(windows), ignore = "the CUDA download is Windows-only until B-071")]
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

/// Off Windows the download refuses at once. It makes no request and installs nothing. This stub contract holds until B-071.
#[cfg(not(windows))]
#[test]
fn an_accepted_download_off_windows_refuses_without_a_request() {
    let archives = synthetic_archives();
    let server = full_server(&archives);
    let plan = plan_for(&server.base_url, &archives);
    let cache = TempCache::new("stub");
    let cancel = AtomicBool::new(false);
    let outcome = ensure_cuda_libraries_with_plan(
        cache.path(),
        CudaConsent::Accepted,
        &gpu_present(),
        &plan,
        &cancel,
        &mut |_| {},
    );
    assert_eq!(
        outcome,
        Err(CudaDownloadError::Download(
            "the CUDA download is Windows-only".to_string()
        ))
    );
    assert_eq!(server.hits(), 0, "the stub must not make a request");
    assert_no_partial_set(cache.path());
}

#[test]
#[cfg_attr(not(windows), ignore = "the CUDA download is Windows-only until B-071")]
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
#[cfg_attr(not(windows), ignore = "the CUDA download is Windows-only until B-071")]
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
    // Send half of the archive, then close. The declared length stays
    // the full length, so the client sees a cut connection.
    routes.insert(
        name.clone(),
        Reply::Truncated(body[..body.len() / 2].to_vec(), body.len() as u64),
    );
    let server = LocalServer::start(routes);
    let mut plan = plan_for(&server.base_url, &archives);
    plan.stall_limit = std::time::Duration::from_secs(2);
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
#[cfg_attr(not(windows), ignore = "the CUDA download is Windows-only until B-071")]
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
#[cfg_attr(not(windows), ignore = "the CUDA download is Windows-only until B-071")]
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
#[cfg_attr(not(windows), ignore = "the CUDA download is Windows-only until B-071")]
fn cancel_before_the_installed_shortcut_returns_cancelled() {
    let archives = synthetic_archives();
    let server = full_server(&archives);
    let plan = plan_for(&server.base_url, &archives);
    let cache = TempCache::new("cancel-shortcut");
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

    cancel.store(true, Ordering::SeqCst);
    let error = ensure_cuda_libraries_with_plan(
        cache.path(),
        CudaConsent::Accepted,
        &gpu_present(),
        &plan,
        &cancel,
        &mut |_| {},
    )
    .expect_err("a cancel before the shortcut must fail");
    assert!(matches!(error, CudaDownloadError::Cancelled), "{error}");
    assert_eq!(
        server.hits(),
        hits_after_first,
        "no request may follow the cancel"
    );
}

#[test]
#[cfg_attr(not(windows), ignore = "the CUDA download is Windows-only until B-071")]
fn cancel_at_the_last_extract_report_installs_nothing() {
    let archives = synthetic_archives();
    let server = full_server(&archives);
    let plan = plan_for(&server.base_url, &archives);
    let last = plan.archives.len();
    let cache = TempCache::new("cancel-last-extract");
    let cancel = AtomicBool::new(false);
    let error = ensure_cuda_libraries_with_plan(
        cache.path(),
        CudaConsent::Accepted,
        &gpu_present(),
        &plan,
        &cancel,
        &mut |progress| {
            if progress.stage == ProgressStage::Extracting && progress.archive_index == last {
                cancel.store(true, Ordering::SeqCst);
            }
        },
    )
    .expect_err("a cancel at the last extract must fail");
    assert!(matches!(error, CudaDownloadError::Cancelled), "{error}");
    assert_no_partial_set(cache.path());
    assert_eq!(
        server.hits(),
        last,
        "each archive downloaded once, nothing after the cancel"
    );
}

#[test]
#[cfg_attr(not(windows), ignore = "the CUDA download is Windows-only until B-071")]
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
        list.iter().any(|a| a.component.contains("cuRAND")),
        "the cuRAND agreement must be named"
    );
    assert!(
        list.iter().any(|a| a.component.contains("cuBLAS")),
        "the cuBLAS agreement must be named"
    );
    assert!(
        list.iter().any(|a| a.component.contains("cuFFT")),
        "the cuFFT agreement must be named"
    );
    assert!(
        list.iter().any(|a| a.agreement.contains("cuDNN")),
        "the cuDNN agreement must be named"
    );
    for agreement in list {
        assert!(
            agreement.agreement.contains("2024")
                || agreement.agreement.contains("2025")
                || agreement.agreement.contains("2022"),
            "the agreement name must show its date: {}",
            agreement.agreement
        );
    }
    let eula_page = "https://docs.nvidia.com/cuda/archive/12.9.1/eula/index.html";
    for part in ["Runtime", "cuBLAS", "cuFFT"] {
        let entry = list
            .iter()
            .find(|a| a.component.contains(part))
            .unwrap_or_else(|| panic!("no agreement for {part}"));
        assert_eq!(
            entry.url, eula_page,
            "the {part} link must open the 12.9.1 page"
        );
        assert!(
            entry.agreement.contains("January 7, 2025"),
            "the {part} name must show the page date: {}",
            entry.agreement
        );
    }
    let curand = list
        .iter()
        .find(|a| a.component.contains("cuRAND"))
        .expect("the cuRAND agreement");
    assert_eq!(
        curand.url,
        "https://developer.download.nvidia.com/compute/cuda/redist/libcurand/LICENSE.txt",
        "the cuRAND link keeps the manifest text"
    );
    let cudnn = list
        .iter()
        .find(|a| a.component.contains("cuDNN"))
        .expect("the cuDNN agreement");
    assert_eq!(
        cudnn.url, "https://developer.download.nvidia.com/compute/cudnn/redist/cudnn/LICENSE.txt",
        "the cuDNN link keeps the manifest text"
    );
    assert!(
        cudnn.agreement.contains("v. February 22, 2022"),
        "the cuDNN name must show its version: {}",
        cudnn.agreement
    );
}

/// Run `ensure` on a thread that sets the cancel flag after a delay.
/// Returns the outcome and the elapsed time.
fn run_with_delayed_cancel(
    cache: PathBuf,
    plan: DownloadPlan,
    delay_ms: u64,
) -> (
    Result<EnsureOutcome, CudaDownloadError>,
    std::time::Duration,
) {
    let cancel = Arc::new(AtomicBool::new(false));
    let thread_cancel = Arc::clone(&cancel);
    let started = std::time::Instant::now();
    let handle = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(delay_ms));
        thread_cancel.store(true, Ordering::SeqCst);
    });
    let probe = gpu_present();
    let result = ensure_cuda_libraries_with_plan(
        &cache,
        CudaConsent::Accepted,
        &probe,
        &plan,
        &cancel,
        &mut |_| {},
    );
    let _ = handle.join();
    (result, started.elapsed())
}

#[test]
#[cfg_attr(not(windows), ignore = "the CUDA download is Windows-only until B-071")]
fn stall_mid_body_cancel_ends_promptly() {
    let archives = synthetic_archives();
    let mut routes: HashMap<String, Reply> = HashMap::new();
    routes.insert(
        "ort.zip".to_string(),
        Reply::StallAfter(archives[0].1.clone(), 16),
    );
    let server = LocalServer::start(routes);
    let mut plan = plan_for(&server.base_url, &archives);
    plan.archives.truncate(1);
    let cache = TempCache::new("stall-mid");
    let (result, elapsed) = run_with_delayed_cancel(cache.path().to_path_buf(), plan, 200);
    let error = result.expect_err("a stalled download must end on cancel");
    assert!(matches!(error, CudaDownloadError::Cancelled), "{error}");
    assert!(
        elapsed < std::time::Duration::from_secs(30),
        "the cancel took {elapsed:?}"
    );
}

#[test]
#[cfg_attr(not(windows), ignore = "the CUDA download is Windows-only until B-071")]
fn stall_no_response_cancel_ends_promptly() {
    let archives = synthetic_archives();
    let mut routes: HashMap<String, Reply> = HashMap::new();
    routes.insert("ort.zip".to_string(), Reply::StallSilent);
    let server = LocalServer::start(routes);
    let mut plan = plan_for(&server.base_url, &archives);
    plan.archives.truncate(1);
    let cache = TempCache::new("stall-silent");
    let (result, elapsed) = run_with_delayed_cancel(cache.path().to_path_buf(), plan, 200);
    let error = result.expect_err("a silent stall must end on cancel");
    assert!(matches!(error, CudaDownloadError::Cancelled), "{error}");
    assert!(
        elapsed < std::time::Duration::from_secs(30),
        "the cancel took {elapsed:?}"
    );
}

#[test]
#[cfg_attr(not(windows), ignore = "the CUDA download is Windows-only until B-071")]
fn dropped_connection_is_retried_and_succeeds() {
    let archives = synthetic_archives();
    let mut routes: HashMap<String, Reply> = HashMap::new();
    for (name, body) in &archives {
        routes.insert(name.clone(), Reply::Full(body.clone()));
    }
    routes.insert(
        "ort.zip".to_string(),
        Reply::DropOnce(archives[0].1.clone(), Arc::new(AtomicBool::new(false))),
    );
    let server = LocalServer::start(routes);
    let plan = plan_for(&server.base_url, &archives);
    let cache = TempCache::new("drop-retry");
    let cancel = AtomicBool::new(false);
    let outcome = ensure_cuda_libraries_with_plan(
        cache.path(),
        CudaConsent::Accepted,
        &gpu_present(),
        &plan,
        &cancel,
        &mut |_| {},
    )
    .expect("a dropped connection must be retried");
    assert!(matches!(outcome, EnsureOutcome::Ready { .. }));
    assert!(
        server.hits_for("ort.zip") >= 2,
        "the first archive must be requested again"
    );
}

#[test]
fn insufficient_disk_space_refuses_before_any_request() {
    let archives = synthetic_archives();
    let server = full_server(&archives);
    let mut plan = plan_for(&server.base_url, &archives);
    let cache = TempCache::new("disk-full");
    let free = free_space(cache.path()).expect("the temp volume free space");
    plan.archives[0].size = free + 4_000_000_000;
    plan.stall_limit = std::time::Duration::from_millis(1500);
    let cancel = AtomicBool::new(false);
    let error = ensure_cuda_libraries_with_plan(
        cache.path(),
        CudaConsent::Accepted,
        &gpu_present(),
        &plan,
        &cancel,
        &mut |_| {},
    )
    .expect_err("a full disk must refuse the download");
    match error {
        CudaDownloadError::OutOfDiskSpace {
            needed,
            free: named_free,
        } => {
            assert!(
                needed > named_free,
                "needed {needed} must exceed free {named_free}"
            );
            // This test reads free space once. The code under
            // test reads it again. The named value can drift
            // when another process writes or frees space between
            // the reads. The exact naming promise stands in the
            // seam test with given numbers in src/cuda_download.rs.
            // The 4 GB margin over the one read keeps a drift in
            // the refusal. No second read stands here.
        }
        other => panic!("expected OutOfDiskSpace, got {other:?}"),
    }
    assert_eq!(server.hits(), 0, "no request may be made");
}

#[test]
fn old_driver_reports_a_typed_reason_and_downloads_nothing() {
    let archives = synthetic_archives();
    let server = full_server(&archives);
    let plan = plan_for(&server.base_url, &archives);
    let cache = TempCache::new("old-driver");
    let cancel = AtomicBool::new(false);
    let outcome = ensure_cuda_libraries_with_plan(
        cache.path(),
        CudaConsent::Accepted,
        &gpu_with("520.00", Some((8, 6))),
        &plan,
        &cancel,
        &mut |_| {},
    )
    .expect("an old driver must report the CPU outcome");
    assert!(
        matches!(
            outcome,
            EnsureOutcome::UseCpu {
                reason: UseCpuReason::DriverTooOld { .. }
            }
        ),
        "{outcome:?}"
    );
    assert_eq!(server.hits(), 0, "no request may be made");
}

#[test]
fn unsupported_compute_capability_reports_a_typed_reason() {
    let archives = synthetic_archives();
    let server = full_server(&archives);
    let plan = plan_for(&server.base_url, &archives);
    for cc in [Some((6, 1)), Some((7, 0)), None] {
        let cache = TempCache::new("old-cc");
        let cancel = AtomicBool::new(false);
        let outcome = ensure_cuda_libraries_with_plan(
            cache.path(),
            CudaConsent::Accepted,
            &gpu_with("576.57", cc),
            &plan,
            &cancel,
            &mut |_| {},
        )
        .expect("an unsupported device must report the CPU outcome");
        assert!(
            matches!(
                outcome,
                EnsureOutcome::UseCpu {
                    reason: UseCpuReason::UnsupportedComputeCapability { .. }
                }
            ),
            "{outcome:?} for {cc:?}"
        );
    }
    assert_eq!(server.hits(), 0, "no request may be made");
}

#[test]
#[cfg_attr(not(windows), ignore = "the CUDA download is Windows-only until B-071")]
fn a_second_writer_is_refused_while_a_download_runs() {
    let archives = synthetic_archives();
    let mut routes: HashMap<String, Reply> = HashMap::new();
    routes.insert(
        "ort.zip".to_string(),
        Reply::StallAfter(archives[0].1.clone(), 16),
    );
    let server = LocalServer::start(routes);
    let mut plan = plan_for(&server.base_url, &archives);
    plan.archives.truncate(1);
    let cache = TempCache::new("locked");
    let cache_path = cache.path().to_path_buf();
    let plan_for_thread = plan.clone();
    let cancel = Arc::new(AtomicBool::new(false));
    let thread_cancel = Arc::clone(&cancel);
    let handle = std::thread::spawn(move || {
        let probe = gpu_present();
        ensure_cuda_libraries_with_plan(
            &cache_path,
            CudaConsent::Accepted,
            &probe,
            &plan_for_thread,
            &thread_cancel,
            &mut |_| {},
        )
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while server.hits() == 0 && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(server.hits() > 0, "the first download never started");
    let hits_before = server.hits();
    let probe = gpu_present();
    let cancel2 = AtomicBool::new(false);
    let error = ensure_cuda_libraries_with_plan(
        cache.path(),
        CudaConsent::Accepted,
        &probe,
        &plan,
        &cancel2,
        &mut |_| {},
    )
    .expect_err("a second writer must be refused");
    assert!(
        matches!(error, CudaDownloadError::DownloadLocked),
        "{error}"
    );
    assert_eq!(
        server.hits(),
        hits_before,
        "the second writer made a request"
    );
    cancel.store(true, Ordering::SeqCst);
    let first = handle.join().expect("the first thread");
    assert!(matches!(first, Err(CudaDownloadError::Cancelled)));
}

#[test]
#[cfg_attr(not(windows), ignore = "the CUDA download is Windows-only until B-071")]
fn cancel_mid_extract_of_a_large_member_leaves_no_library_set() {
    let small = synthetic_archives();
    let big_body = vec![7u8; 512 * 1024 * 1024];
    let big_zip = zip_stored(&[
        ("pkg/bin/cudart64_12.dll", &big_body),
        ("pkg/LICENSE", b"fake license"),
    ]);
    let archives = vec![
        ("ort.zip".to_string(), small[0].1.clone()),
        ("big.zip".to_string(), big_zip),
    ];
    let server = full_server(&archives);
    let plan = plan_for(&server.base_url, &archives);
    let cache = TempCache::new("cancel-mid-extract");
    // Cancel from a thread that watches the staging library file. The
    // flag lands while the copy runs, not during the download.
    let cancel = Arc::new(AtomicBool::new(false));
    let watch_cancel = Arc::clone(&cancel);
    let watch_dir = download_dir(cache.path(), "test-v1");
    let watcher = std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        loop {
            if let Ok(tags) = fs::read_dir(&watch_dir) {
                for tag in tags.flatten() {
                    // Any child folder that holds a content folder.
                    let candidate = tag.path().join("content/lib/cudart64_12.dll");
                    if let Ok(meta) = fs::metadata(&candidate) {
                        if meta.len() > 1024 * 1024 {
                            watch_cancel.store(true, Ordering::SeqCst);
                            return;
                        }
                    }
                }
            }
            if std::time::Instant::now() > deadline {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    });
    let probe = gpu_present();
    let result = ensure_cuda_libraries_with_plan(
        cache.path(),
        CudaConsent::Accepted,
        &probe,
        &plan,
        &cancel,
        &mut |_| {},
    );
    let _ = watcher.join();
    let error = result.expect_err("a mid-extract cancel must fail");
    assert!(matches!(error, CudaDownloadError::Cancelled), "{error}");
    assert_no_partial_set(cache.path());
}

#[test]
#[cfg_attr(not(windows), ignore = "the CUDA download is Windows-only until B-071")]
fn cuts_with_bytes_each_time_eventually_succeed() {
    let archives = synthetic_archives();
    let mut routes: HashMap<String, Reply> = archives
        .iter()
        .map(|(name, body)| (name.clone(), Reply::Full(body.clone())))
        .collect();
    routes.insert(
        "ort.zip".to_string(),
        Reply::CutNTimes(archives[0].1.clone(), Arc::new(AtomicUsize::new(10))),
    );
    let server = LocalServer::start(routes);
    let mut plan = plan_for(&server.base_url, &archives);
    plan.stall_limit = std::time::Duration::from_secs(2);
    let cache = TempCache::new("ten-cuts");
    let cancel = AtomicBool::new(false);
    let outcome = ensure_cuda_libraries_with_plan(
        cache.path(),
        CudaConsent::Accepted,
        &gpu_present(),
        &plan,
        &cancel,
        &mut |_| {},
    )
    .expect("progress on each attempt must reset the attempt count");
    assert!(matches!(outcome, EnsureOutcome::Ready { .. }));
    assert!(
        server.hits_for("ort.zip") >= 11,
        "each cut must be retried by range"
    );
}

#[test]
fn never_answers_fails_after_the_stall_limit() {
    let archives = synthetic_archives();
    let mut routes: HashMap<String, Reply> = HashMap::new();
    routes.insert("ort.zip".to_string(), Reply::StallSilent);
    let server = LocalServer::start(routes);
    let mut plan = plan_for(&server.base_url, &archives);
    plan.archives.truncate(1);
    plan.stall_limit = std::time::Duration::from_millis(1200);
    let cache = TempCache::new("never-answers");
    let started = std::time::Instant::now();
    let cancel = AtomicBool::new(false);
    let result = ensure_cuda_libraries_with_plan(
        cache.path(),
        CudaConsent::Accepted,
        &gpu_present(),
        &plan,
        &cancel,
        &mut |_| {},
    );
    let elapsed = started.elapsed();
    let error = result.expect_err("a silent server must fail at the stall limit");
    assert!(matches!(error, CudaDownloadError::Download(_)), "{error}");
    assert!(
        elapsed < std::time::Duration::from_secs(25),
        "took {elapsed:?}"
    );
}

#[test]
#[cfg_attr(not(windows), ignore = "the CUDA download is Windows-only until B-071")]
fn fatal_status_fails_without_a_long_wait() {
    let archives = synthetic_archives();
    let mut routes: HashMap<String, Reply> = HashMap::new();
    routes.insert("ort.zip".to_string(), Reply::Status(404));
    let server = LocalServer::start(routes);
    let mut plan = plan_for(&server.base_url, &archives);
    plan.archives.truncate(1);
    plan.stall_limit = std::time::Duration::from_millis(800);
    let cache = TempCache::new("fatal-404");
    let started = std::time::Instant::now();
    let cancel = AtomicBool::new(false);
    let result = ensure_cuda_libraries_with_plan(
        cache.path(),
        CudaConsent::Accepted,
        &gpu_present(),
        &plan,
        &cancel,
        &mut |_| {},
    );
    let elapsed = started.elapsed();
    let error = result.expect_err("a 404 must fail");
    assert!(format!("{error}").contains("404"), "{error}");
    assert!(
        elapsed < std::time::Duration::from_secs(10),
        "took {elapsed:?}"
    );
    assert_eq!(
        server.hits_for("ort.zip"),
        1,
        "a fatal status must not retry"
    );
}

#[test]
#[cfg_attr(not(windows), ignore = "the CUDA download is Windows-only until B-071")]
fn server_error_status_is_retried() {
    let archives = synthetic_archives();
    let mut routes: HashMap<String, Reply> = archives
        .iter()
        .map(|(name, body)| (name.clone(), Reply::Full(body.clone())))
        .collect();
    routes.insert(
        "ort.zip".to_string(),
        Reply::StatusThenFull(503, archives[0].1.clone(), Arc::new(AtomicBool::new(false))),
    );
    let server = LocalServer::start(routes);
    let plan = plan_for(&server.base_url, &archives);
    let cache = TempCache::new("retry-503");
    let cancel = AtomicBool::new(false);
    let outcome = ensure_cuda_libraries_with_plan(
        cache.path(),
        CudaConsent::Accepted,
        &gpu_present(),
        &plan,
        &cancel,
        &mut |_| {},
    )
    .expect("a 503 must be retried");
    assert!(matches!(outcome, EnsureOutcome::Ready { .. }));
    assert!(server.hits_for("ort.zip") >= 2);
}

#[test]
#[cfg_attr(not(windows), ignore = "the CUDA download is Windows-only until B-071")]
fn wrong_content_range_restarts_the_archive() {
    let archives = synthetic_archives();
    let mut routes: HashMap<String, Reply> = archives
        .iter()
        .map(|(name, body)| (name.clone(), Reply::Full(body.clone())))
        .collect();
    routes.insert(
        "ort.zip".to_string(),
        Reply::WrongRange(archives[0].1.clone()),
    );
    let server = LocalServer::start(routes);
    let plan = plan_for(&server.base_url, &archives);
    let cache = TempCache::new("wrong-range");
    seed_partial(cache.path(), "ort.zip", &archives[0].1[..100]);
    let cancel = AtomicBool::new(false);
    let outcome = ensure_cuda_libraries_with_plan(
        cache.path(),
        CudaConsent::Accepted,
        &gpu_present(),
        &plan,
        &cancel,
        &mut |_| {},
    )
    .expect("a wrong content range must restart the archive");
    assert!(matches!(outcome, EnsureOutcome::Ready { .. }));
    assert_eq!(server.hits_for("ort.zip"), 2);
}

#[test]
#[cfg_attr(not(windows), ignore = "the CUDA download is Windows-only until B-071")]
fn stale_tag_downloads_are_cleaned_but_locked_ones_stay() {
    use fs2::FileExt;
    let archives = synthetic_archives();
    let server = full_server(&archives);
    let plan = plan_for(&server.base_url, &archives);
    let cache = TempCache::new("stale-tags");
    let root = cache.path().join("downloads");
    let old_dir = root.join("old-tag");
    fs::create_dir_all(&old_dir).expect("create the old tag folder");
    fs::write(old_dir.join("junk.bin"), b"junk").expect("write junk");
    let locked_dir = root.join("old-locked");
    fs::create_dir_all(&locked_dir).expect("create the locked tag folder");
    fs::write(locked_dir.join("junk.bin"), b"junk").expect("write junk");
    // Hold the old lock from another thread. A same-thread second lock
    // can succeed on Windows. Another thread cannot.
    let locked = Arc::new(AtomicBool::new(false));
    let release = Arc::new(AtomicBool::new(false));
    let holder = {
        let locked = Arc::clone(&locked);
        let release = Arc::clone(&release);
        let lock_path = locked_dir.join(".lock");
        std::thread::spawn(move || {
            let file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(&lock_path)
                .expect("open the old lock file");
            file.try_lock_exclusive().expect("hold the old lock");
            locked.store(true, Ordering::SeqCst);
            while !release.load(Ordering::SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        })
    };
    while !locked.load(Ordering::SeqCst) {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    fs::write(cache.path().join("outside-keep.txt"), b"keep").expect("write outside");
    let cancel = AtomicBool::new(false);
    let outcome = ensure_cuda_libraries_with_plan(
        cache.path(),
        CudaConsent::Accepted,
        &gpu_present(),
        &plan,
        &cancel,
        &mut |_| {},
    )
    .expect("the install must succeed");
    assert!(matches!(outcome, EnsureOutcome::Ready { .. }));
    assert!(!old_dir.exists(), "the stale tag folder must be gone");
    assert!(locked_dir.exists(), "a locked tag folder must stay");
    assert!(
        cache.path().join("outside-keep.txt").exists(),
        "files outside downloads must stay"
    );
    release.store(true, Ordering::SeqCst);
    holder.join().expect("the lock holder thread");
}

#[test]
fn blackwell_on_an_old_driver_reports_the_blackwell_minimum() {
    let archives = synthetic_archives();
    let server = full_server(&archives);
    let plan = plan_for(&server.base_url, &archives);
    let cache = TempCache::new("blackwell-old");
    let cancel = AtomicBool::new(false);
    let outcome = ensure_cuda_libraries_with_plan(
        cache.path(),
        CudaConsent::Accepted,
        &gpu_with("551.61", Some((12, 0))),
        &plan,
        &cancel,
        &mut |_| {},
    )
    .expect("an old Blackwell driver must report the CPU outcome");
    assert!(
        matches!(
            outcome,
            EnsureOutcome::UseCpu {
                reason: UseCpuReason::DriverTooOld {
                    minimum: "570.65",
                    ..
                }
            }
        ),
        "{outcome:?}"
    );
    assert_eq!(server.hits(), 0, "no request may be made");
}

#[test]
#[cfg_attr(not(windows), ignore = "the CUDA download is Windows-only until B-071")]
fn blackwell_on_the_new_driver_downloads() {
    let archives = synthetic_archives();
    let server = full_server(&archives);
    let plan = plan_for(&server.base_url, &archives);
    let cache = TempCache::new("blackwell-new");
    let cancel = AtomicBool::new(false);
    let outcome = ensure_cuda_libraries_with_plan(
        cache.path(),
        CudaConsent::Accepted,
        &gpu_with("570.65", Some((12, 0))),
        &plan,
        &cancel,
        &mut |_| {},
    )
    .expect("a current Blackwell driver must download");
    assert!(matches!(outcome, EnsureOutcome::Ready { .. }));
}

#[test]
#[cfg_attr(not(windows), ignore = "the CUDA download is Windows-only until B-071")]
fn unsolicited_206_on_a_fresh_download_installs() {
    let archives = synthetic_archives();
    let mut routes: HashMap<String, Reply> = archives
        .iter()
        .map(|(name, body)| (name.clone(), Reply::Always206(body.clone())))
        .collect();
    let _ = &mut routes;
    let server = LocalServer::start(routes);
    let plan = plan_for(&server.base_url, &archives);
    let cache = TempCache::new("always-206");
    let cancel = AtomicBool::new(false);
    let outcome = ensure_cuda_libraries_with_plan(
        cache.path(),
        CudaConsent::Accepted,
        &gpu_present(),
        &plan,
        &cancel,
        &mut |_| {},
    )
    .expect("a 206 answer without a range request must install");
    assert!(matches!(outcome, EnsureOutcome::Ready { .. }));
}

#[test]
fn leftover_staging_is_swept_on_the_next_run() {
    let archives = synthetic_archives();
    let server = full_server(&archives);
    let mut plan = plan_for(&server.base_url, &archives);
    plan.archives[1].sha256 = "0".repeat(64);
    let cache = TempCache::new("staging-sweep");
    let dir = download_dir(cache.path(), "test-v1");
    let leftover = dir.join(".staging-old/junk.bin");
    fs::create_dir_all(leftover.parent().expect("the parent")).expect("create leftover");
    fs::write(&leftover, b"junk").expect("write leftover junk");
    let cancel = AtomicBool::new(false);
    let result = ensure_cuda_libraries_with_plan(
        cache.path(),
        CudaConsent::Accepted,
        &gpu_present(),
        &plan,
        &cancel,
        &mut |_| {},
    );
    assert!(result.is_err(), "the wrong hash must fail the run");
    assert!(
        !leftover.parent().expect("the parent").exists(),
        "the leftover staging folder must be swept at the start"
    );
}

#[test]
#[cfg_attr(not(windows), ignore = "the CUDA download is Windows-only until B-071")]
fn replace_installs_over_a_seeded_old_set() {
    let archives = synthetic_archives();
    let server = full_server(&archives);
    let plan = plan_for(&server.base_url, &archives);
    let cache = TempCache::new("replace-old");
    let old_lib = tag_dir(cache.path()).join("lib");
    fs::create_dir_all(&old_lib).expect("create the old lib");
    fs::write(tag_dir(cache.path()).join(".complete"), b"old\n").expect("old marker");
    fs::write(old_lib.join("oldjunk.dll"), b"old").expect("old library");
    let cancel = AtomicBool::new(false);
    let outcome = ensure_cuda_libraries_with_plan(
        cache.path(),
        CudaConsent::Accepted,
        &gpu_present(),
        &plan,
        &cancel,
        &mut |_| {},
    )
    .expect("the replace must install");
    assert!(matches!(outcome, EnsureOutcome::Ready { .. }));
    assert!(
        old_lib.join(RUNTIME_DLL).is_file(),
        "the new runtime is in place"
    );
    assert!(
        !old_lib.join("oldjunk.dll").exists(),
        "the old junk is gone"
    );
    let trash_left: Vec<PathBuf> = fs::read_dir(cache.path())
        .expect("read the cache")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with(".trash-"))
        })
        .collect();
    assert!(trash_left.is_empty(), "trash leftovers: {trash_left:?}");
}

#[test]
fn replace_with_a_loaded_library_in_the_old_set_installs() {
    use melomae_core::inference::init_runtime;
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("the repository root");
    let src_dir = root.join(".cache/onnxruntime/v1.31.1/onnxruntime-win-x64-1.31.1/lib");
    if !src_dir.join("onnxruntime.dll").is_file() {
        eprintln!("skip: the CPU runtime cache is absent");
        return;
    }
    let archives = synthetic_archives();
    let server = full_server(&archives);
    let plan = plan_for(&server.base_url, &archives);
    let cache = TempCache::new("replace-loaded");
    let old_lib = tag_dir(cache.path()).join("lib");
    fs::create_dir_all(&old_lib).expect("create the old lib");
    fs::write(tag_dir(cache.path()).join(".complete"), b"old\n").expect("old marker");
    for name in ["onnxruntime.dll", "onnxruntime_providers_shared.dll"] {
        fs::copy(src_dir.join(name), old_lib.join(name)).expect("copy the runtime");
    }
    init_runtime(&old_lib.join("onnxruntime.dll")).expect("load the old runtime");
    let cancel = AtomicBool::new(false);
    let outcome = ensure_cuda_libraries_with_plan(
        cache.path(),
        CudaConsent::Accepted,
        &gpu_present(),
        &plan,
        &cancel,
        &mut |_| {},
    )
    .expect("the replace must install past a loaded library");
    assert!(matches!(outcome, EnsureOutcome::Ready { .. }));
    assert!(
        old_lib.join(RUNTIME_DLL).is_file(),
        "the new runtime is in place"
    );
    let marker =
        fs::read_to_string(tag_dir(cache.path()).join(".complete")).expect("read the new marker");
    assert!(marker.contains("ort.zip"), "the new marker names the pins");
}

#[test]
#[cfg_attr(not(windows), ignore = "the CUDA download is Windows-only until B-071")]
fn traversing_tag_and_file_names_are_rejected() {
    let archives = synthetic_archives();
    let server = full_server(&archives);
    let base_plan = plan_for(&server.base_url, &archives);
    for bad_tag in ["../x", "..", "", "a/b", "a\\b"] {
        let mut plan = base_plan.clone();
        plan.tag = bad_tag.to_string();
        let cache = TempCache::new("bad-tag");
        let cache_dir = cache.path().join("not-created");
        let cancel = AtomicBool::new(false);
        let error = ensure_cuda_libraries_with_plan(
            &cache_dir,
            CudaConsent::Accepted,
            &gpu_present(),
            &plan,
            &cancel,
            &mut |_| {},
        )
        .expect_err("a traversing tag must be rejected");
        assert!(
            matches!(error, CudaDownloadError::Download(ref m) if m.contains("invalid CUDA plan name")),
            "tag {bad_tag:?}: {error}"
        );
        assert!(!cache_dir.exists(), "no cache folder may be created");
    }
    for bad_name in ["../x.zip", "a/b.zip", "", "/abs.zip", "C:\\evil.zip"] {
        let mut plan = base_plan.clone();
        plan.archives[0].file_name = bad_name.to_string();
        let cache = TempCache::new("bad-name");
        let cache_dir = cache.path().join("not-created");
        let cancel = AtomicBool::new(false);
        let error = ensure_cuda_libraries_with_plan(
            &cache_dir,
            CudaConsent::Accepted,
            &gpu_present(),
            &plan,
            &cancel,
            &mut |_| {},
        )
        .expect_err("a traversing file name must be rejected");
        assert!(
            matches!(error, CudaDownloadError::Download(_)),
            "name {bad_name:?}: {error}"
        );
        assert!(!cache_dir.exists(), "no cache folder may be created");
    }
    assert_eq!(server.hits(), 0, "no request may be made");
}

#[test]
#[cfg_attr(not(windows), ignore = "the CUDA download is Windows-only until B-071")]
fn trash_sweep_keeps_a_prefix_colliding_tag_sibling() {
    let archives = synthetic_archives();
    let server = full_server(&archives);
    let plan = plan_for(&server.base_url, &archives);
    let cache = TempCache::new("trash-prefix");
    let own_trash = cache.path().join(".trash-test-v1-111-222-3");
    let colliding = cache.path().join(".trash-test-v1-cuda12-999-1-0");
    let digit_colliding = cache.path().join(".trash-test-v1-999-111-1-0");
    for (dir, bytes) in [
        (&own_trash, b"own trash".as_slice()),
        (&colliding, b"other tag trash".as_slice()),
        (&digit_colliding, b"digit tag trash".as_slice()),
    ] {
        fs::create_dir_all(dir).expect("seed the trash sibling");
        fs::write(dir.join("keep.txt"), bytes).expect("seed the trash file");
    }
    let cancel = AtomicBool::new(false);
    let outcome = ensure_cuda_libraries_with_plan(
        cache.path(),
        CudaConsent::Accepted,
        &gpu_present(),
        &plan,
        &cancel,
        &mut |_| {},
    )
    .expect("the install must succeed");
    assert!(matches!(outcome, EnsureOutcome::Ready { .. }));
    assert!(!own_trash.exists(), "the own trash sibling sweeps");
    assert_eq!(
        fs::read(colliding.join("keep.txt")).expect("the colliding sibling stays"),
        b"other tag trash",
        "a tag that extends this tag keeps its trash sibling"
    );
    assert_eq!(
        fs::read(digit_colliding.join("keep.txt")).expect("the digit sibling stays"),
        b"digit tag trash",
        "a numeric extension of this tag keeps its trash sibling"
    );
}

#[test]
fn mixed_scheme_plan_is_rejected_before_any_request() {
    let archives = synthetic_archives();
    let server = full_server(&archives);
    let mut plan = plan_for(&server.base_url, &archives);
    plan.archives[0].url = "https://127.0.0.1:9/x.zip".to_string();
    plan.stall_limit = std::time::Duration::from_secs(2);
    let cache = TempCache::new("mixed-scheme");
    let cache_dir = cache.path().join("not-created");
    let cancel = AtomicBool::new(false);
    let error = ensure_cuda_libraries_with_plan(
        &cache_dir,
        CudaConsent::Accepted,
        &gpu_present(),
        &plan,
        &cancel,
        &mut |_| {},
    )
    .expect_err("a plan that mixes http and https must be rejected");
    assert!(
        matches!(error, CudaDownloadError::Download(ref m) if m.contains("mixed")),
        "the error must name the mixed plan: {error}"
    );
    assert_eq!(server.hits(), 0, "no request may be made");
    assert!(!cache_dir.exists(), "no cache folder may be created");
}

#[test]
#[cfg_attr(not(windows), ignore = "the CUDA download is Windows-only until B-071")]
fn archive_license_texts_stay_beside_the_libraries() {
    let archives = synthetic_archives();
    let server = full_server(&archives);
    let plan = plan_for(&server.base_url, &archives);
    let cache = TempCache::new("kept-licenses");
    let cancel = AtomicBool::new(false);
    let outcome = ensure_cuda_libraries_with_plan(
        cache.path(),
        CudaConsent::Accepted,
        &gpu_present(),
        &plan,
        &cancel,
        &mut |_| {},
    )
    .expect("the install must succeed");
    assert!(matches!(outcome, EnsureOutcome::Ready { .. }));
    let root = tag_dir(cache.path());
    assert_eq!(
        fs::read(root.join("licenses/cudart-LICENSE.txt")).expect("the cudart license"),
        b"fake cuda license"
    );
    assert_eq!(
        fs::read(root.join("licenses/cudnn-LICENSE.txt")).expect("the cudnn license"),
        b"fake cudnn license"
    );
    assert_eq!(
        fs::read(root.join("LICENSE")).expect("the root license"),
        b"MIT License"
    );
}

#[test]
#[cfg_attr(not(windows), ignore = "the CUDA download is Windows-only until B-071")]
fn archive_without_a_license_file_is_an_extraction_error() {
    let zip = zip_stored(&[
        ("runtimes/win-x64/native/onnxruntime.dll", b"fake runtime"),
        (
            "runtimes/win-x64/native/onnxruntime_providers_cuda.dll",
            b"fake provider",
        ),
    ]);
    let archives = vec![("nolicense.zip".to_string(), zip)];
    let server = full_server(&archives);
    let plan = plan_for(&server.base_url, &archives);
    let cache = TempCache::new("no-license");
    let cancel = AtomicBool::new(false);
    let error = ensure_cuda_libraries_with_plan(
        cache.path(),
        CudaConsent::Accepted,
        &gpu_present(),
        &plan,
        &cancel,
        &mut |_| {},
    )
    .expect_err("an archive without a license file must fail extraction");
    assert!(
        matches!(error, CudaDownloadError::Extract(ref m) if m.contains("license")),
        "{error}"
    );
    assert_no_partial_set(cache.path());
}

/// Write the first `prefix` bytes of an archive into the downloads folder.
fn seed_partial(cache: &Path, file_name: &str, prefix: &[u8]) {
    let dir = download_dir(cache, "test-v1");
    fs::create_dir_all(&dir).expect("create the downloads folder");
    fs::write(dir.join(file_name), prefix).expect("seed the partial archive");
}

#[test]
#[cfg_attr(not(windows), ignore = "the CUDA download is Windows-only until B-071")]
fn resume_continues_a_partial_archive_with_range() {
    let archives = synthetic_archives();
    let mut routes: HashMap<String, Reply> = HashMap::new();
    for (name, body) in &archives {
        routes.insert(name.clone(), Reply::RangeAware(body.clone()));
    }
    let server = LocalServer::start(routes);
    let plan = plan_for(&server.base_url, &archives);
    let cache = TempCache::new("resume-206");
    seed_partial(cache.path(), "ort.zip", &archives[0].1[..100]);
    let cancel = AtomicBool::new(false);
    let outcome = ensure_cuda_libraries_with_plan(
        cache.path(),
        CudaConsent::Accepted,
        &gpu_present(),
        &plan,
        &cancel,
        &mut |_| {},
    )
    .expect("the resumed download must install");
    assert!(matches!(outcome, EnsureOutcome::Ready { .. }));
    assert_eq!(
        server.hits_for("ort.zip"),
        1,
        "the partial archive must continue with one range request"
    );
    assert!(
        !download_dir(cache.path(), "test-v1").exists(),
        "the downloads folder must be gone after a complete install"
    );
}

#[test]
#[cfg_attr(not(windows), ignore = "the CUDA download is Windows-only until B-071")]
fn resume_restarts_when_the_server_ignores_range() {
    let archives = synthetic_archives();
    let mut routes: HashMap<String, Reply> = HashMap::new();
    for (name, body) in &archives {
        routes.insert(name.clone(), Reply::RangeIgnored(body.clone()));
    }
    let server = LocalServer::start(routes);
    let plan = plan_for(&server.base_url, &archives);
    let cache = TempCache::new("resume-200");
    seed_partial(cache.path(), "ort.zip", &archives[0].1[..100]);
    let cancel = AtomicBool::new(false);
    let outcome = ensure_cuda_libraries_with_plan(
        cache.path(),
        CudaConsent::Accepted,
        &gpu_present(),
        &plan,
        &cancel,
        &mut |_| {},
    )
    .expect("a 200 answer must restart the archive and install");
    assert!(matches!(outcome, EnsureOutcome::Ready { .. }));
}

#[test]
#[cfg_attr(not(windows), ignore = "the CUDA download is Windows-only until B-071")]
fn resume_recovers_from_a_416_answer() {
    let archives = synthetic_archives();
    let mut routes: HashMap<String, Reply> = HashMap::new();
    for (name, body) in &archives {
        routes.insert(name.clone(), Reply::RangeUnsatisfiable(body.clone()));
    }
    let server = LocalServer::start(routes);
    let plan = plan_for(&server.base_url, &archives);
    let cache = TempCache::new("resume-416");
    seed_partial(cache.path(), "ort.zip", &archives[0].1[..100]);
    let cancel = AtomicBool::new(false);
    let outcome = ensure_cuda_libraries_with_plan(
        cache.path(),
        CudaConsent::Accepted,
        &gpu_present(),
        &plan,
        &cancel,
        &mut |_| {},
    )
    .expect("a 416 answer must restart the archive and install");
    assert!(matches!(outcome, EnsureOutcome::Ready { .. }));
}

#[test]
#[cfg_attr(not(windows), ignore = "the CUDA download is Windows-only until B-071")]
fn cancel_keeps_progress_and_the_rerun_skips_verified_archives() {
    let archives = synthetic_archives();
    let server = full_server(&archives);
    let plan = plan_for(&server.base_url, &archives);
    let cache = TempCache::new("keep-progress");
    let cancel = AtomicBool::new(false);
    let error = ensure_cuda_libraries_with_plan(
        cache.path(),
        CudaConsent::Accepted,
        &gpu_present(),
        &plan,
        &cancel,
        &mut |progress| {
            if progress.stage == ProgressStage::Downloading
                && progress.archive_index == 2
                && progress.bytes_done > 0
            {
                cancel.store(true, Ordering::SeqCst);
            }
        },
    )
    .expect_err("the cancel must stop the second archive");
    assert!(matches!(error, CudaDownloadError::Cancelled), "{error}");
    let dir = download_dir(cache.path(), "test-v1");
    assert!(
        dir.join("ort.zip").is_file(),
        "the verified first archive must stay"
    );
    let ort_hits = server.hits_for("ort.zip");
    let cancel = AtomicBool::new(false);
    let outcome = ensure_cuda_libraries_with_plan(
        cache.path(),
        CudaConsent::Accepted,
        &gpu_present(),
        &plan,
        &cancel,
        &mut |_| {},
    )
    .expect("the rerun must finish");
    assert!(matches!(outcome, EnsureOutcome::Ready { .. }));
    assert_eq!(
        server.hits_for("ort.zip"),
        ort_hits,
        "a verified archive must not be requested again"
    );
}

#[test]
#[cfg_attr(not(windows), ignore = "the CUDA download is Windows-only until B-071")]
fn wrong_hash_first_archive_stops_before_the_second() {
    let archives = synthetic_archives();
    let server = full_server(&archives);
    let mut plan = plan_for(&server.base_url, &archives);
    plan.archives[0].sha256 = "0".repeat(64);
    let cache = TempCache::new("wrong-first");
    let cancel = AtomicBool::new(false);
    let error = ensure_cuda_libraries_with_plan(
        cache.path(),
        CudaConsent::Accepted,
        &gpu_present(),
        &plan,
        &cancel,
        &mut |_| {},
    )
    .expect_err("a wrong first hash must fail at once");
    assert!(
        matches!(error, CudaDownloadError::HashMismatch { .. }),
        "{error}"
    );
    assert_eq!(
        server.hits_for("cudart.zip"),
        0,
        "the second archive was requested"
    );
    assert!(
        !download_dir(cache.path(), "test-v1")
            .join("ort.zip")
            .exists(),
        "a wrong-hash archive must be deleted"
    );
    assert_no_partial_set(cache.path());
}

#[test]
#[cfg_attr(not(windows), ignore = "the CUDA download is Windows-only until B-071")]
fn oversized_body_stops_at_once() {
    let archives = synthetic_archives();
    let server = full_server(&archives);
    let mut plan = plan_for(&server.base_url, &archives);
    plan.archives[0].size -= 1;
    let cache = TempCache::new("oversized");
    let cancel = AtomicBool::new(false);
    let error = ensure_cuda_libraries_with_plan(
        cache.path(),
        CudaConsent::Accepted,
        &gpu_present(),
        &plan,
        &cancel,
        &mut |_| {},
    )
    .expect_err("an oversized body must fail");
    assert!(
        matches!(error, CudaDownloadError::SizeMismatch { .. }),
        "{error}"
    );
    assert_eq!(
        server.hits_for("cudart.zip"),
        0,
        "the second archive was requested"
    );
}

/// Prove resume on the real servers with the two small archives.
/// Phase `seed` cancels mid-download and keeps the partial files.
/// Phase `resume` finishes them with range requests.
/// Run the compiled test binary directly, with no slot, for both phases.
#[test]
#[ignore]
fn real_resume_from_partial() {
    use melomae_core::cuda_download::default_plan;
    let cache = real_cache();
    let mut plan = default_plan();
    plan.tag = "resume-test".to_string();
    plan.archives.retain(|a| {
        a.file_name.contains("onnxruntime")
            || a.file_name.contains("cudart")
            || a.file_name.contains("curand")
    });
    assert_eq!(
        plan.archives.len(),
        3,
        "the runtime and the two small archives"
    );
    let phase = std::env::var("MELOMAE_CUDA_RESUME_PHASE")
        .expect("set MELOMAE_CUDA_RESUME_PHASE to seed or resume");
    let cancel = AtomicBool::new(false);
    if phase == "seed" {
        let result = ensure_cuda_libraries_with_plan(
            &cache,
            CudaConsent::Accepted,
            &NvidiaSmiProbe,
            &plan,
            &cancel,
            &mut |progress| {
                if progress.stage == ProgressStage::Downloading && progress.bytes_done > 0 {
                    cancel.store(true, Ordering::SeqCst);
                }
            },
        );
        assert!(
            matches!(result, Err(CudaDownloadError::Cancelled)),
            "the seed phase must cancel: {result:?}"
        );
        let dir = download_dir(&cache, "resume-test");
        let kept: Vec<PathBuf> = fs::read_dir(&dir)
            .expect("the downloads folder")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| path.is_file())
            .collect();
        eprintln!("kept partials: {kept:?}");
        assert!(!kept.is_empty(), "a partial archive must stay");
    } else {
        assert_eq!(phase, "resume");
        let outcome = ensure_cuda_libraries_with_plan(
            &cache,
            CudaConsent::Accepted,
            &NvidiaSmiProbe,
            &plan,
            &cancel,
            &mut |progress| {
                if progress.bytes_done > 0 && progress.archive_index == 1 {
                    eprintln!("resumed at {} bytes", progress.bytes_done);
                }
            },
        )
        .expect("the resume phase must install");
        assert!(matches!(outcome, EnsureOutcome::Ready { .. }));
        assert!(
            !download_dir(&cache, "resume-test").exists(),
            "the downloads folder must be gone after the install"
        );
    }
}

/// Probe for whether Windows renames a
/// folder that holds a loaded DLL. Always passes. The printed result
/// goes into the lane report.
#[test]
#[ignore]
fn probe_rename_folder_with_loaded_dll() {
    use melomae_core::inference::init_runtime;
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("the repository root");
    let src_dir = root.join(".cache/onnxruntime/v1.31.1/onnxruntime-win-x64-1.31.1/lib");
    let holder = TempCache::new("rename-probe");
    let tag = holder.path().join("v1-tag");
    let lib = tag.join("lib");
    fs::create_dir_all(&lib).expect("create the probe lib folder");
    for name in ["onnxruntime.dll", "onnxruntime_providers_shared.dll"] {
        fs::copy(src_dir.join(name), lib.join(name)).expect("copy the runtime");
    }
    let dll = lib.join("onnxruntime.dll");
    init_runtime(&dll).expect("load the copied runtime");
    let sibling = holder.path().join("v1-tag-renamed");
    let rename_result = fs::rename(&tag, &sibling);
    eprintln!("PROBE rename loaded folder: {rename_result:?}");
    let remove_result = fs::remove_dir_all(&sibling);
    eprintln!("PROBE remove renamed folder: {remove_result:?}");
    let remove_file_result = fs::remove_file(sibling.join("lib/onnxruntime.dll"));
    eprintln!("PROBE remove loaded dll file: {remove_file_result:?}");
}

/// A finished install in the cache reads as ready. No download runs.
/// After the swap rewrite, the cache that the first real
/// download filled must still be accepted as installed.
#[test]
#[ignore]
fn real_installed_cache_is_accepted() {
    let cache = real_cache();
    let marker = cache.join("v1.31.1-cuda12/.complete");
    let before = fs::read(&marker).expect("the finished marker");
    let cancel = AtomicBool::new(false);
    let outcome = ensure_cuda_libraries(
        &cache,
        CudaConsent::Accepted,
        &NvidiaSmiProbe,
        &cancel,
        &mut |_| {},
    )
    .expect("the finished cache must be accepted");
    let lib_dir = match outcome {
        EnsureOutcome::Ready { lib_dir } => lib_dir,
        other => panic!("expected Ready, got {other:?}"),
    };
    assert_eq!(lib_dir, cache.join("v1.31.1-cuda12/lib"));
    let after = fs::read(&marker).expect("the marker after");
    assert_eq!(
        before, after,
        "the accepted run must not rewrite the install"
    );
    eprintln!("accepted installed cache: {}", lib_dir.display());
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
