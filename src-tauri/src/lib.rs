//! The Tauri app (ticket 18): commands, events, and packaging only.
//!
//! All logic lives in [`bridge`], a plain Rust module with no Tauri type.
//! This file wires those functions to Tauri commands and Channels. Slow
//! commands run on blocking threads so the main thread never waits for a
//! scan, a batch, a download, recovery, or a model hash.

pub mod bridge;

use std::sync::Arc;

use tauri::ipc::Channel;
use tauri::State;

use bridge::{
    AppStateView, BatchAck, BatchItemInput, BatchPreviewView, BridgeService, CommandError, CudaAck,
    CudaView, Envelope, ErrorCode, EventSink, HistoryPageView, JobView, OutputFolderView, RetryAck,
    ScanAck, SettingsView, TriageView,
};

/// The managed bridge service. One instance serves every window.
pub struct AppBridge(pub Arc<BridgeService>);

/// Forwards bridge envelopes to one Tauri Channel.
struct ChannelSink {
    channel: Channel<Envelope>,
}

impl EventSink for ChannelSink {
    fn send(&self, event: Envelope) {
        let _ = self.channel.send(event);
    }
}

fn channel_sink(channel: Channel<Envelope>) -> Arc<dyn EventSink> {
    Arc::new(ChannelSink { channel })
}

/// Read the full app state. Runs off the main thread because the first
/// read runs recovery and hashes the model file.
#[tauri::command]
async fn get_app_state(state: State<'_, AppBridge>) -> Result<AppStateView, CommandError> {
    let service = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || service.get_app_state())
        .await
        .map_err(|error| {
            CommandError::new(ErrorCode::Internal, format!("state task failed: {error}"))
        })?
}

/// Every job row in insertion order.
#[tauri::command]
fn list_jobs(state: State<'_, AppBridge>) -> Result<Vec<JobView>, CommandError> {
    state.0.list_jobs()
}

/// Every triage row in insertion order.
#[tauri::command]
fn list_triage_items(state: State<'_, AppBridge>) -> Result<Vec<TriageView>, CommandError> {
    state.0.list_triage_items()
}

/// One newest-first history page.
#[tauri::command]
fn list_history(
    state: State<'_, AppBridge>,
    limit: i64,
    offset: i64,
) -> Result<HistoryPageView, CommandError> {
    state.0.list_history(limit, offset)
}

/// Read the saved settings with defaults.
#[tauri::command]
fn get_settings(state: State<'_, AppBridge>) -> Result<SettingsView, CommandError> {
    state.0.get_settings()
}

/// Write settings from a JSON object. Unknown keys and bad values fail
/// with a typed `invalid_settings` error in the bridge.
#[tauri::command]
fn set_settings(
    state: State<'_, AppBridge>,
    patch: serde_json::Map<String, serde_json::Value>,
) -> Result<SettingsView, CommandError> {
    state.0.set_settings(&patch)
}

/// Check one output folder without saving it.
#[tauri::command]
async fn validate_output_folder(
    state: State<'_, AppBridge>,
    path: String,
) -> Result<OutputFolderView, CommandError> {
    let service = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || service.validate_output_folder(&path))
        .await
        .map_err(|error| {
            CommandError::new(
                ErrorCode::Internal,
                format!("folder check task failed: {error}"),
            )
        })?
}

/// Start a triage scan on a worker thread. Progress arrives on the Channel.
#[tauri::command]
fn start_scan(
    state: State<'_, AppBridge>,
    roots: Vec<String>,
    on_event: Channel<Envelope>,
) -> Result<ScanAck, CommandError> {
    let service = state.0.clone();
    service.start_scan(roots, channel_sink(on_event))
}

/// Cancel the running scan.
#[tauri::command]
fn cancel_scan(state: State<'_, AppBridge>) -> Result<(), CommandError> {
    state.0.cancel_scan()
}

/// Attach a new Channel to the running scan after a page reload. Returns
/// the running attempt ID, or null when no scan runs.
#[tauri::command]
fn attach_scan(
    state: State<'_, AppBridge>,
    on_event: Channel<Envelope>,
) -> Result<Option<i64>, CommandError> {
    state.0.attach_scan(channel_sink(on_event))
}

/// Plan a batch with no job row written. Runs off the main thread because
/// planning resolves path spellings on disk.
#[tauri::command]
async fn preview_batch(
    state: State<'_, AppBridge>,
    items: Vec<BatchItemInput>,
) -> Result<BatchPreviewView, CommandError> {
    let service = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || service.preview_batch(&items))
        .await
        .map_err(|error| {
            CommandError::new(ErrorCode::Internal, format!("preview task failed: {error}"))
        })?
}

/// Start a batch on a worker thread. One batch runs at a time. Progress
/// arrives on the Channel.
#[tauri::command]
fn start_batch(
    state: State<'_, AppBridge>,
    items: Vec<BatchItemInput>,
    on_event: Channel<Envelope>,
) -> Result<BatchAck, CommandError> {
    let service = state.0.clone();
    service.start_batch(items, channel_sink(on_event))
}

/// Resume the pending (queued) jobs.
#[tauri::command]
fn resume_batch(
    state: State<'_, AppBridge>,
    on_event: Channel<Envelope>,
) -> Result<BatchAck, CommandError> {
    let service = state.0.clone();
    service.resume_batch(channel_sink(on_event))
}

/// Retry one failed or cancelled job as a new job row.
#[tauri::command]
fn retry_job(
    state: State<'_, AppBridge>,
    job_id: i64,
    on_event: Channel<Envelope>,
) -> Result<RetryAck, CommandError> {
    let service = state.0.clone();
    service.retry_job(job_id, channel_sink(on_event))
}

/// Cancel one running job.
#[tauri::command]
fn cancel_job(state: State<'_, AppBridge>, job_id: i64) -> Result<(), CommandError> {
    state.0.cancel_job(job_id)
}

/// Cancel the whole running batch.
#[tauri::command]
fn cancel_batch(state: State<'_, AppBridge>) -> Result<(), CommandError> {
    state.0.cancel_batch()
}

/// Attach a new Channel to the running batch after a page reload.
#[tauri::command]
fn attach_batch(
    state: State<'_, AppBridge>,
    on_event: Channel<Envelope>,
) -> Result<Option<i64>, CommandError> {
    state.0.attach_batch(channel_sink(on_event))
}

/// Read the CUDA consent, agreements, and installed state.
#[tauri::command]
fn get_cuda_state(state: State<'_, AppBridge>) -> Result<CudaView, CommandError> {
    state.0.get_cuda_state()
}

/// Record the CUDA consent choice. Decline means the CPU.
#[tauri::command]
fn set_cuda_consent(state: State<'_, AppBridge>, accepted: bool) -> Result<CudaView, CommandError> {
    state.0.set_cuda_consent(accepted)
}

/// Start the CUDA download on a worker thread. No download starts before
/// the stored acceptance.
#[tauri::command]
fn start_cuda_download(
    state: State<'_, AppBridge>,
    on_event: Channel<Envelope>,
) -> Result<CudaAck, CommandError> {
    let service = state.0.clone();
    service.start_cuda_download(channel_sink(on_event))
}

/// Cancel the running CUDA download.
#[tauri::command]
fn cancel_cuda_download(state: State<'_, AppBridge>) -> Result<(), CommandError> {
    state.0.cancel_cuda_download()
}

/// Attach a new Channel to the running download after a page reload.
#[tauri::command]
fn attach_cuda_download(
    state: State<'_, AppBridge>,
    on_event: Channel<Envelope>,
) -> Result<Option<i64>, CommandError> {
    state.0.attach_cuda_download(channel_sink(on_event))
}

/// The Specta builder with every command. The export binary and the app
/// share this one list, so the generated bindings cannot drift from the
/// registered handler.
pub fn specta_builder<R: tauri::Runtime>() -> tauri_specta::Builder<R> {
    tauri_specta::Builder::<R>::new()
        .dangerously_cast_bigints_to_number()
        .commands(tauri_specta::collect_commands![
            get_app_state,
            list_jobs,
            list_triage_items,
            list_history,
            get_settings,
            set_settings,
            validate_output_folder,
            start_scan,
            cancel_scan,
            attach_scan,
            preview_batch,
            start_batch,
            resume_batch,
            retry_job,
            cancel_job,
            cancel_batch,
            attach_batch,
            get_cuda_state,
            set_cuda_consent,
            start_cuda_download,
            cancel_cuda_download,
            attach_cuda_download
        ])
}

/// The TypeScript export settings. Integers export as JavaScript numbers
/// by `dangerously_cast_bigints_to_number` on the builder:
/// every ID and byte count here stays exact under 2^53.
pub fn typescript_config() -> specta_typescript::Typescript {
    specta_typescript::Typescript::default()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = specta_builder::<tauri::Wry>();
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            use tauri::Manager;
            let data_dir = app
                .path()
                .app_data_dir()
                .map_err(|error| -> Box<dyn std::error::Error> { Box::new(error) })?;
            std::fs::create_dir_all(&data_dir)?;
            let cache_dir = app
                .path()
                .app_cache_dir()
                .map_err(|error| -> Box<dyn std::error::Error> { Box::new(error) })?;
            std::fs::create_dir_all(&cache_dir)?;
            let exe_dir = std::env::current_exe()
                .ok()
                .and_then(|path| path.parent().map(|dir| dir.to_path_buf()))
                .unwrap_or_default();
            let service = Arc::new(
                BridgeService::new(data_dir.join("melomae.db"), exe_dir, cache_dir)
                    .map_err(|error| -> Box<dyn std::error::Error> { Box::new(error) })?,
            );
            app.manage(AppBridge(service.clone()));
            std::thread::spawn(move || {
                let _ = service.ensure_recovery();
            });
            Ok(())
        })
        .invoke_handler(builder.invoke_handler())
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::mpsc;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    fn temp_root(label: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!(
            "melomae-t-mock-{label}-{}-{stamp}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create temp root");
        root
    }

    fn mock_app_with_service(label: &str) -> (tauri::App<tauri::test::MockRuntime>, PathBuf) {
        let root = temp_root(label);
        let exe_dir = root.join("exe");
        std::fs::create_dir_all(&exe_dir).expect("exe dir");
        let service = Arc::new(
            BridgeService::new(root.join("melomae.db"), exe_dir, root.join("cache"))
                .expect("service opens"),
        );
        let app = tauri::test::mock_builder()
            .manage(AppBridge(service))
            .invoke_handler(specta_builder::<tauri::test::MockRuntime>().invoke_handler())
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .expect("mock app builds");
        (app, root)
    }

    fn invoke_request(cmd: &str, body: serde_json::Value) -> tauri::webview::InvokeRequest {
        tauri::webview::InvokeRequest {
            cmd: cmd.to_string(),
            callback: tauri::ipc::CallbackFn(0),
            error: tauri::ipc::CallbackFn(1),
            url: if cfg!(any(windows, target_os = "android")) {
                "http://tauri.localhost"
            } else {
                "tauri://localhost"
            }
            .parse()
            .unwrap(),
            body: tauri::ipc::InvokeBody::Json(body),
            headers: Default::default(),
            invoke_key: tauri::test::INVOKE_KEY.to_string(),
        }
    }

    #[test]
    fn mock_runtime_returns_typed_settings_and_a_typed_error() {
        let (app, root) = mock_app_with_service("invoke");
        let webview = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();

        tauri::test::assert_ipc_response(
            &webview,
            invoke_request("get_settings", serde_json::Value::Null),
            Ok(bridge::SettingsView {
                output_folder: None,
                output_format: "flac".to_string(),
                restore_default: true,
                device: "auto".to_string(),
                volume_matching: true,
            }),
        );

        let expected = CommandError::new(
            bridge::ErrorCode::InvalidSettings,
            "unknown setting `bogus_key`",
        );
        tauri::test::assert_ipc_response(
            &webview,
            invoke_request(
                "set_settings",
                serde_json::json!({ "patch": { "bogus_key": 1 } }),
            ),
            Err(expected),
        );
        drop(webview);
        drop(app);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn mock_channel_receives_the_scan_finished_event() {
        use tauri::Manager;
        let (app, root) = mock_app_with_service("channel");
        let empty_dir = root.join("music");
        std::fs::create_dir_all(&empty_dir).expect("music dir");

        let (tx, rx) = mpsc::channel::<String>();
        let channel = Channel::new(move |body: tauri::ipc::InvokeResponseBody| {
            if let tauri::ipc::InvokeResponseBody::Json(text) = body {
                let _ = tx.send(text);
            }
            Ok(())
        });
        let state: State<'_, AppBridge> = app.state();
        let ack = start_scan(
            state,
            vec![empty_dir.to_string_lossy().into_owned()],
            channel,
        )
        .expect("scan starts through the command");
        assert!(ack.attempt_id >= 1);

        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        let mut saw_finished = false;
        while std::time::Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(text) => {
                    let value: serde_json::Value =
                        serde_json::from_str(&text).expect("event is JSON");
                    if value["payload"]["kind"] == "scanFinished" {
                        saw_finished = true;
                        break;
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        assert!(
            saw_finished,
            "scanFinished event must arrive on the Channel"
        );
        drop(app);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn mock_settings_command_answers_while_recovery_is_held() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let root = temp_root("held-recovery-ipc");
        let exe_dir = root.join("exe");
        std::fs::create_dir_all(&exe_dir).expect("exe dir");
        let service = Arc::new(
            BridgeService::new(root.join("melomae.db"), exe_dir, root.join("cache"))
                .expect("service opens"),
        );
        let (entered_tx, entered_rx) = mpsc::channel::<()>();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let release_rx = Arc::new(std::sync::Mutex::new(release_rx));
        let blocked_once = Arc::new(AtomicBool::new(false));
        service.set_recovery_seam_for_test(Arc::new(move || {
            if blocked_once.swap(true, Ordering::Relaxed) {
                return;
            }
            let _ = entered_tx.send(());
            if let Ok(rx) = release_rx.lock() {
                let _ = rx.recv_timeout(Duration::from_secs(10));
            }
        }));
        let app = tauri::test::mock_builder()
            .manage(AppBridge(service.clone()))
            .invoke_handler(specta_builder::<tauri::test::MockRuntime>().invoke_handler())
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .expect("mock app builds");
        let webview = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();

        let recovery_service = service.clone();
        let recovery_thread = std::thread::spawn(move || recovery_service.ensure_recovery());
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("recovery seam is held");

        let (done_tx, done_rx) = mpsc::channel::<serde_json::Value>();
        let ipc_thread = std::thread::spawn(move || {
            let response = tauri::test::get_ipc_response(
                &webview,
                invoke_request("get_settings", serde_json::Value::Null),
            );
            let value = match response {
                Ok(tauri::ipc::InvokeResponse::Ok(body)) => match body {
                    tauri::ipc::InvokeResponseBody::Json(text) => {
                        serde_json::from_str(&text).unwrap_or(serde_json::Value::Null)
                    }
                    tauri::ipc::InvokeResponseBody::Raw(_) => serde_json::Value::Null,
                },
                _ => serde_json::Value::Null,
            };
            let _ = done_tx.send(value);
        });
        let value = done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("get_settings answers while recovery is held");
        assert_eq!(value["outputFormat"], "flac");
        let _ = release_tx.send(());
        recovery_thread
            .join()
            .expect("recovery thread")
            .expect("recovery finishes");
        ipc_thread.join().expect("ipc thread");
        drop(app);
        let _ = std::fs::remove_dir_all(&root);
    }
}
