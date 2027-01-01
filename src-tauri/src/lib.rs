// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
//! The Tauri app (ticket 18): commands, events, and packaging only.
//!
//! All logic lives in [`bridge`], a plain Rust module with no Tauri type.
//! This file wires those functions to Tauri commands and Channels. Slow
//! commands run on blocking threads so the main thread never waits for a
//! scan, a batch, a download, recovery, or a model hash.

pub mod bridge;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use tauri::ipc::Channel;
use tauri::window::Color;
use tauri::{Manager, Runtime, State};

use bridge::{
    AppStateView, BatchAck, BatchItemInput, BatchPreviewView, BenchmarkStage, BenchmarkView,
    BridgeService, CommandError, CompareAttachView, CompareBlindResult, CompareBlindSlot,
    CompareEvent, CompareOpenAck, CompareSink, CompareSource, CompareSpectrogram, CompareStateView,
    CompareVersion, CudaAck, CudaView, Envelope, ErrorCode, EventSink, HistoryListView,
    HistoryPageView, HistoryRowView, JobView, LinkId, OutputFolderView, RetryAck, ScanAck,
    SettingsPatch, SettingsView, SetupStep, SetupView, ThemeSetting, TriageView,
};

/// The light and dark canvas colors of DESIGN.md.
const LIGHT_CANVAS: Color = Color(0xF4, 0xF1, 0xEC, 0xFF);
const DARK_CANVAS: Color = Color(0x17, 0x16, 0x14, 0xFF);

/// The longest wait for the system theme query before the window shows.
const SYSTEM_QUERY_LIMIT: Duration = Duration::from_millis(300);

/// The generation of the latest theme choice. A late System answer writes
/// the canvas only while its token is still current.
static THEME_GENERATION: LazyLock<Arc<AtomicU64>> = LazyLock::new(|| Arc::new(AtomicU64::new(0)));

fn wait_for_system_dark(
    limit: Duration,
    query: impl FnOnce() -> bool + Send + 'static,
) -> (Option<bool>, mpsc::Receiver<bool>) {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(query());
    });
    match receiver.recv_timeout(limit) {
        Ok(dark) => (Some(dark), receiver),
        Err(_) => (None, receiver),
    }
}

fn next_theme_token(generation: &AtomicU64) -> u64 {
    generation.fetch_add(1, Ordering::SeqCst) + 1
}

fn apply_canvas_if_current(
    generation: &AtomicU64,
    token: u64,
    dark: bool,
    apply: impl FnOnce(bool),
) {
    if generation.load(Ordering::SeqCst) == token {
        apply(dark);
    }
}

fn spawn_system_canvas_update(
    generation: Arc<AtomicU64>,
    token: u64,
    query: impl FnOnce() -> bool + Send + 'static,
    apply: impl FnOnce(bool) + Send + 'static,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let dark = query();
        apply_canvas_if_current(&generation, token, dark, apply);
    })
}

/// Show the window by `limit` at the latest. When the query answers in time,
/// the canvas takes that answer before `show`. Otherwise the light canvas
/// applies and `show` runs at the limit, and a late answer corrects the canvas
/// only while the theme generation token is current.
fn show_system_window_with_limit(
    limit: Duration,
    generation: Arc<AtomicU64>,
    token: u64,
    query: impl FnOnce() -> bool + Send + 'static,
    apply: Arc<dyn Fn(bool) + Send + Sync>,
    show: impl FnOnce() + Send + 'static,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let (early, receiver) = wait_for_system_dark(limit, query);
        let initial = early.unwrap_or(false);
        apply_canvas_if_current(&generation, token, initial, |dark| apply(dark));
        show();
        if early.is_none() {
            let generation = generation.clone();
            let apply = apply.clone();
            std::thread::spawn(move || {
                if let Ok(dark) = receiver.recv() {
                    apply_canvas_if_current(&generation, token, dark, |dark| apply(dark));
                }
            });
        }
    })
}

fn start_main_window(
    read_theme: impl FnOnce() -> Result<ThemeSetting, CommandError>,
    show: impl FnOnce(ThemeSetting),
) {
    let theme = read_theme().unwrap_or(ThemeSetting::System);
    show(theme);
}

/// The Tauri theme of one saved theme choice. `None` follows the computer.
fn theme_to_tauri(theme: ThemeSetting) -> Option<tauri::Theme> {
    match theme {
        ThemeSetting::System => None,
        ThemeSetting::Light => Some(tauri::Theme::Light),
        ThemeSetting::Dark => Some(tauri::Theme::Dark),
    }
}

fn canvas_color(dark: bool) -> Color {
    if dark {
        DARK_CANVAS
    } else {
        LIGHT_CANVAS
    }
}

/// Apply one saved theme choice to the window. The page reads
/// `prefers-color-scheme` from the native theme, so the CSS tokens follow
/// without a second definition of the dark colors. The window background
/// follows the same choice so a change shows no other canvas first. The
/// System query runs on another thread, so the save answers without waiting
/// for the desktop portal, and an older answer cannot overwrite a newer choice.
fn apply_window_theme<R: Runtime>(
    window: tauri::WebviewWindow<R>,
    theme: ThemeSetting,
    token: u64,
) {
    match theme {
        ThemeSetting::Dark => {
            let _ = window.set_background_color(Some(DARK_CANVAS));
        }
        ThemeSetting::Light => {
            let _ = window.set_background_color(Some(LIGHT_CANVAS));
        }
        ThemeSetting::System => {
            let query_window = window.clone();
            let _ = spawn_system_canvas_update(
                THEME_GENERATION.clone(),
                token,
                move || {
                    query_window
                        .theme()
                        .map(|theme| theme == tauri::Theme::Dark)
                        .unwrap_or(false)
                },
                move |dark| {
                    let _ = window.set_background_color(Some(canvas_color(dark)));
                },
            );
        }
    }
}

fn apply_theme<R: Runtime>(app: &tauri::AppHandle<R>, theme: ThemeSetting) {
    app.set_theme(theme_to_tauri(theme));
    let token = next_theme_token(&THEME_GENERATION);
    if let Some(window) = app.get_webview_window("main") {
        apply_window_theme(window, theme, token);
    }
}

/// Apply the saved theme at startup, then show the main window. The window
/// starts hidden in `tauri.conf.json`, so the first frame uses the chosen
/// theme and its canvas color. A System query that does not answer within
/// `SYSTEM_QUERY_LIMIT` still shows the window with the light canvas, and a
/// late answer corrects the canvas.
fn show_main_window<R: Runtime>(app: &tauri::AppHandle<R>, theme: ThemeSetting) {
    app.set_theme(theme_to_tauri(theme));
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let token = next_theme_token(&THEME_GENERATION);
    match theme {
        ThemeSetting::Dark => {
            let _ = window.set_background_color(Some(DARK_CANVAS));
            let _ = window.show();
        }
        ThemeSetting::Light => {
            let _ = window.set_background_color(Some(LIGHT_CANVAS));
            let _ = window.show();
        }
        ThemeSetting::System => {
            let query_window = window.clone();
            let apply_window = window.clone();
            let show_window = window;
            let _ = show_system_window_with_limit(
                SYSTEM_QUERY_LIMIT,
                THEME_GENERATION.clone(),
                token,
                move || {
                    query_window
                        .theme()
                        .map(|theme| theme == tauri::Theme::Dark)
                        .unwrap_or(false)
                },
                Arc::new(move |dark| {
                    let _ = apply_window.set_background_color(Some(canvas_color(dark)));
                }),
                move || {
                    let _ = show_window.show();
                },
            );
        }
    }
}

/// The managed bridge service. One instance serves every window.
pub struct AppBridge(pub Arc<BridgeService>);

/// Forwards bridge envelopes to one Tauri Channel.
struct ChannelSink {
    channel: Channel<Envelope>,
}

impl EventSink for ChannelSink {
    fn send(&self, event: Envelope) -> bool {
        self.channel.send(event).is_ok()
    }
}

fn channel_sink(channel: Channel<Envelope>) -> Arc<dyn EventSink> {
    Arc::new(ChannelSink { channel })
}

/// Forwards compare events to one Tauri Channel.
struct CompareChannelSink {
    channel: Channel<CompareEvent>,
}

impl CompareSink for CompareChannelSink {
    fn send(&self, event: CompareEvent) -> bool {
        self.channel.send(event).is_ok()
    }
}

fn compare_sink(channel: Channel<CompareEvent>) -> Arc<dyn CompareSink> {
    Arc::new(CompareChannelSink { channel })
}

/// Opens links and notice files through the Tauri opener plugin.
struct TauriLinkOpener {
    app: tauri::AppHandle,
}

impl bridge::setup::LinkOpener for TauriLinkOpener {
    fn open_url(&self, url: &str) -> Result<(), String> {
        use tauri_plugin_opener::OpenerExt;
        self.app
            .opener()
            .open_url(url, None::<&str>)
            .map_err(|error| error.to_string())
    }

    fn open_path(&self, path: &std::path::Path) -> Result<(), String> {
        use tauri_plugin_opener::OpenerExt;
        self.app
            .opener()
            .open_path(path.to_string_lossy().into_owned(), None::<&str>)
            .map_err(|error| error.to_string())
    }
}

/// Run one bridge call on a blocking thread. Every command goes through
/// this helper. Tauri runs a command without `async` on the main thread,
/// and the main thread must never wait for bridge work.
async fn blocking<T>(
    work: impl FnOnce() -> Result<T, CommandError> + Send + 'static,
) -> Result<T, CommandError>
where
    T: Send + 'static,
{
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|error| CommandError::new(ErrorCode::Internal, format!("task failed: {error}")))?
}

/// Read the full app state. The first read runs recovery and hashes the
/// model file, so it runs on a blocking thread like every command.
#[tauri::command]
async fn get_app_state(state: State<'_, AppBridge>) -> Result<AppStateView, CommandError> {
    let service = state.0.clone();
    blocking(move || service.get_app_state()).await
}

/// Every job row in insertion order.
#[tauri::command]
async fn list_jobs(state: State<'_, AppBridge>) -> Result<Vec<JobView>, CommandError> {
    let service = state.0.clone();
    blocking(move || service.list_jobs()).await
}

/// Every triage row in insertion order.
#[tauri::command]
async fn list_triage_items(state: State<'_, AppBridge>) -> Result<Vec<TriageView>, CommandError> {
    let service = state.0.clone();
    blocking(move || service.list_triage_items()).await
}

/// One newest-first history page.
#[tauri::command]
async fn list_history(
    state: State<'_, AppBridge>,
    limit: i64,
    offset: i64,
) -> Result<HistoryPageView, CommandError> {
    let service = state.0.clone();
    blocking(move || service.list_history(limit, offset)).await
}

/// Read the saved settings with defaults.
#[tauri::command]
async fn get_settings(state: State<'_, AppBridge>) -> Result<SettingsView, CommandError> {
    let service = state.0.clone();
    blocking(move || service.get_settings()).await
}

/// Write settings from the typed patch. Unknown keys and bad values fail
/// with a typed `invalid_settings` error in the bridge.
#[tauri::command]
async fn set_settings<R: Runtime>(
    app: tauri::AppHandle<R>,
    state: State<'_, AppBridge>,
    patch: SettingsPatch,
) -> Result<SettingsView, CommandError> {
    let service = state.0.clone();
    let view = blocking(move || service.set_settings_patch(&patch)).await?;
    apply_theme(&app, view.theme);
    Ok(view)
}

/// Check one output folder without saving it.
#[tauri::command]
async fn validate_output_folder(
    state: State<'_, AppBridge>,
    path: String,
) -> Result<OutputFolderView, CommandError> {
    let service = state.0.clone();
    blocking(move || service.validate_output_folder(&path)).await
}

/// Check the stored output folder again. Null means no folder is
/// stored. The page reads this at launch, with no new save.
#[tauri::command]
async fn get_output_folder_status(
    state: State<'_, AppBridge>,
) -> Result<Option<OutputFolderView>, CommandError> {
    let service = state.0.clone();
    blocking(move || service.output_folder_status()).await
}

/// Start a triage scan on a worker thread. Progress arrives on the Channel.
#[tauri::command]
async fn start_scan(
    state: State<'_, AppBridge>,
    roots: Vec<String>,
    on_event: Channel<Envelope>,
) -> Result<ScanAck, CommandError> {
    let service = state.0.clone();
    blocking(move || service.start_scan(roots, channel_sink(on_event))).await
}

/// Cancel the running scan.
#[tauri::command]
async fn cancel_scan(state: State<'_, AppBridge>) -> Result<(), CommandError> {
    let service = state.0.clone();
    blocking(move || service.cancel_scan()).await
}

/// Attach a new Channel to the running scan after a page reload. Returns
/// the running attempt ID, or null when no scan runs.
#[tauri::command]
async fn attach_scan(
    state: State<'_, AppBridge>,
    on_event: Channel<Envelope>,
) -> Result<Option<i64>, CommandError> {
    let service = state.0.clone();
    blocking(move || service.attach_scan(channel_sink(on_event))).await
}

/// Plan a batch with no job row written. Planning resolves path
/// spellings on disk, so it runs on a blocking thread.
#[tauri::command]
async fn preview_batch(
    state: State<'_, AppBridge>,
    items: Vec<BatchItemInput>,
) -> Result<BatchPreviewView, CommandError> {
    let service = state.0.clone();
    blocking(move || service.preview_batch(&items)).await
}

/// Start a batch on a worker thread. One batch runs at a time. Progress
/// arrives on the Channel.
#[tauri::command]
async fn start_batch(
    state: State<'_, AppBridge>,
    items: Vec<BatchItemInput>,
    on_event: Channel<Envelope>,
) -> Result<BatchAck, CommandError> {
    let service = state.0.clone();
    blocking(move || service.start_batch(items, channel_sink(on_event))).await
}

/// Resume the pending (queued) jobs.
#[tauri::command]
async fn resume_batch(
    state: State<'_, AppBridge>,
    on_event: Channel<Envelope>,
) -> Result<BatchAck, CommandError> {
    let service = state.0.clone();
    blocking(move || service.resume_batch(channel_sink(on_event))).await
}

/// Retry one failed or cancelled job as a new job row.
#[tauri::command]
async fn retry_job(
    state: State<'_, AppBridge>,
    job_id: i64,
    on_event: Channel<Envelope>,
) -> Result<RetryAck, CommandError> {
    let service = state.0.clone();
    blocking(move || service.retry_job(job_id, channel_sink(on_event))).await
}

/// Cancel one running job.
#[tauri::command]
async fn cancel_job(state: State<'_, AppBridge>, job_id: i64) -> Result<(), CommandError> {
    let service = state.0.clone();
    blocking(move || service.cancel_job(job_id)).await
}

/// Show the output file of one job in the file manager. The page sends
/// only the job ID. The bridge reads the path from the store.
#[tauri::command]
async fn reveal_job_output(state: State<'_, AppBridge>, job_id: i64) -> Result<(), CommandError> {
    let service = state.0.clone();
    blocking(move || service.reveal_job_output(job_id)).await
}

/// Cancel the whole running batch.
#[tauri::command]
async fn cancel_batch(state: State<'_, AppBridge>) -> Result<(), CommandError> {
    let service = state.0.clone();
    blocking(move || service.cancel_batch()).await
}

/// Attach a new Channel to the running batch after a page reload.
#[tauri::command]
async fn attach_batch(
    state: State<'_, AppBridge>,
    on_event: Channel<Envelope>,
) -> Result<Option<i64>, CommandError> {
    let service = state.0.clone();
    blocking(move || service.attach_batch(channel_sink(on_event))).await
}

/// Open a compare by job ID or history ID. The page sends an ID
/// only. The load runs on a bridge thread and reports its stages
/// and its state on the Channel.
#[tauri::command]
async fn open_compare(
    state: State<'_, AppBridge>,
    source: CompareSource,
    on_event: Channel<CompareEvent>,
) -> Result<CompareOpenAck, CommandError> {
    let service = state.0.clone();
    blocking(move || service.open_compare(source, compare_sink(on_event))).await
}

/// Close the compare session and free its buffers and device.
#[tauri::command]
async fn close_compare(state: State<'_, AppBridge>) -> Result<(), CommandError> {
    let service = state.0.clone();
    blocking(move || service.close_compare()).await
}

/// Attach a new Channel to the open compare after a page reload.
/// Returns the session ID with its source, or null when no
/// compare is open.
#[tauri::command]
async fn attach_compare(
    state: State<'_, AppBridge>,
    on_event: Channel<CompareEvent>,
) -> Result<Option<CompareAttachView>, CommandError> {
    let service = state.0.clone();
    blocking(move || service.attach_compare(compare_sink(on_event))).await
}

/// The current compare state, or null when no compare is open.
#[tauri::command]
async fn get_compare_state(
    state: State<'_, AppBridge>,
) -> Result<Option<CompareStateView>, CommandError> {
    let service = state.0.clone();
    blocking(move || -> Result<Option<CompareStateView>, CommandError> {
        Ok(service.get_compare_state())
    })
    .await
}

/// The spectrogram pair of the open compare session. A blind
/// session refuses the data.
#[tauri::command]
async fn get_compare_spectrogram(
    state: State<'_, AppBridge>,
) -> Result<CompareSpectrogram, CommandError> {
    let service = state.0.clone();
    blocking(move || service.get_compare_spectrogram()).await
}

/// Play the open compare.
#[tauri::command]
async fn compare_play(state: State<'_, AppBridge>) -> Result<CompareStateView, CommandError> {
    let service = state.0.clone();
    blocking(move || service.compare_play()).await
}

/// Pause the open compare.
#[tauri::command]
async fn compare_pause(state: State<'_, AppBridge>) -> Result<CompareStateView, CommandError> {
    let service = state.0.clone();
    blocking(move || service.compare_pause()).await
}

/// Seek the open compare to a position in milliseconds.
#[tauri::command]
async fn compare_seek_to(
    state: State<'_, AppBridge>,
    position_ms: i64,
) -> Result<CompareStateView, CommandError> {
    let service = state.0.clone();
    blocking(move || service.compare_seek_to(position_ms)).await
}

/// Seek the open compare by a signed step in milliseconds.
#[tauri::command]
async fn compare_seek_by(
    state: State<'_, AppBridge>,
    delta_ms: i64,
) -> Result<CompareStateView, CommandError> {
    let service = state.0.clone();
    blocking(move || service.compare_seek_by(delta_ms)).await
}

/// Select one version of the open compare.
#[tauri::command]
async fn compare_select_version(
    state: State<'_, AppBridge>,
    version: CompareVersion,
) -> Result<CompareStateView, CommandError> {
    let service = state.0.clone();
    blocking(move || service.compare_select_version(version)).await
}

/// Turn volume matching of the open compare on or off. The value
/// persists through the settings.
#[tauri::command]
async fn compare_set_volume_matching(
    state: State<'_, AppBridge>,
    on: bool,
) -> Result<CompareStateView, CommandError> {
    let service = state.0.clone();
    blocking(move || service.compare_set_volume_matching(on)).await
}

/// Start a blind listening session on the open compare. The slot
/// starts at X. The position and the play state stay.
#[tauri::command]
async fn compare_blind_start(
    state: State<'_, AppBridge>,
) -> Result<CompareStateView, CommandError> {
    let service = state.0.clone();
    blocking(move || service.compare_blind_start()).await
}

/// Play one blind slot at the current position.
#[tauri::command]
async fn compare_blind_select(
    state: State<'_, AppBridge>,
    slot: CompareBlindSlot,
) -> Result<CompareStateView, CommandError> {
    let service = state.0.clone();
    blocking(move || service.compare_blind_select(slot)).await
}

/// Answer the current blind trial with slot A or slot B.
#[tauri::command]
async fn compare_blind_answer(
    state: State<'_, AppBridge>,
    slot: CompareBlindSlot,
) -> Result<CompareStateView, CommandError> {
    let service = state.0.clone();
    blocking(move || service.compare_blind_answer(slot)).await
}

/// End the blind session and read its result.
#[tauri::command]
async fn compare_blind_end(
    state: State<'_, AppBridge>,
) -> Result<CompareBlindResult, CommandError> {
    let service = state.0.clone();
    blocking(move || service.compare_blind_end()).await
}

/// One newest-first history page by cursor, with an optional name
/// filter. The old offset page stays in `list_history`.
#[tauri::command]
async fn list_history_page(
    state: State<'_, AppBridge>,
    limit: i64,
    cursor: Option<i64>,
    name_filter: Option<String>,
) -> Result<HistoryListView, CommandError> {
    let service = state.0.clone();
    blocking(move || service.list_history_page(limit, cursor, name_filter)).await
}

/// One history row with its detail fields and compare availability.
#[tauri::command]
async fn get_history_detail(
    state: State<'_, AppBridge>,
    history_id: i64,
) -> Result<HistoryRowView, CommandError> {
    let service = state.0.clone();
    blocking(move || service.get_history_detail(history_id)).await
}

/// Read the CUDA consent, agreements, and installed state.
#[tauri::command]
async fn get_cuda_state(state: State<'_, AppBridge>) -> Result<CudaView, CommandError> {
    let service = state.0.clone();
    blocking(move || service.get_cuda_state()).await
}

/// Record the CUDA consent choice. Decline means the CPU.
#[tauri::command]
async fn set_cuda_consent(
    state: State<'_, AppBridge>,
    accepted: bool,
) -> Result<CudaView, CommandError> {
    let service = state.0.clone();
    blocking(move || service.set_cuda_consent(accepted)).await
}

/// Restart the app so a finished GPU setup or a consent change takes
/// effect. A running batch, scan, download, or speed test refuses with
/// its busy error. Stopped restores stay resumable after the restart.
#[tauri::command]
async fn restart_app(state: State<'_, AppBridge>) -> Result<(), CommandError> {
    let service = state.0.clone();
    blocking(move || service.restart_app()).await
}

/// Start the CUDA download on a worker thread. No download starts before
/// the stored acceptance.
#[tauri::command]
async fn start_cuda_download(
    state: State<'_, AppBridge>,
    on_event: Channel<Envelope>,
) -> Result<CudaAck, CommandError> {
    let service = state.0.clone();
    blocking(move || service.start_cuda_download(channel_sink(on_event))).await
}

/// Cancel the running CUDA download.
#[tauri::command]
async fn cancel_cuda_download(state: State<'_, AppBridge>) -> Result<(), CommandError> {
    let service = state.0.clone();
    blocking(move || service.cancel_cuda_download()).await
}

/// Attach a new Channel to the running download after a page reload.
#[tauri::command]
async fn attach_cuda_download(
    state: State<'_, AppBridge>,
    on_event: Channel<Envelope>,
) -> Result<Option<i64>, CommandError> {
    let service = state.0.clone();
    blocking(move || service.attach_cuda_download(channel_sink(on_event))).await
}

/// Read the stored first-run setup state.
#[tauri::command]
async fn get_setup(state: State<'_, AppBridge>) -> Result<SetupView, CommandError> {
    let service = state.0.clone();
    blocking(move || service.get_setup()).await
}

/// Store one completed setup step and return the setup state.
#[tauri::command]
async fn complete_setup_step(
    state: State<'_, AppBridge>,
    step: SetupStep,
) -> Result<SetupView, CommandError> {
    let service = state.0.clone();
    blocking(move || service.complete_setup_step(step)).await
}

/// Run the 2 s restore benchmark and send each stage on the Channel.
#[tauri::command]
async fn run_benchmark(
    state: State<'_, AppBridge>,
    channel: Channel<BenchmarkStage>,
) -> Result<BenchmarkView, CommandError> {
    let service = state.0.clone();
    blocking(move || {
        let on_stage = Arc::new(move |stage: BenchmarkStage| {
            let _ = channel.send(stage);
        });
        service.run_benchmark(on_stage)
    })
    .await
}

/// Cancel the running benchmark at its next chunk.
#[tauri::command]
async fn cancel_benchmark(state: State<'_, AppBridge>) -> Result<(), CommandError> {
    let service = state.0.clone();
    blocking(move || service.cancel_benchmark()).await
}

/// Open one fixed link or notice file.
#[tauri::command]
async fn open_link(state: State<'_, AppBridge>, link: LinkId) -> Result<(), CommandError> {
    let service = state.0.clone();
    blocking(move || service.open_link(link)).await
}

/// Open one NVIDIA agreement link.
#[tauri::command]
async fn open_cuda_agreement(
    state: State<'_, AppBridge>,
    index: usize,
) -> Result<(), CommandError> {
    let service = state.0.clone();
    blocking(move || service.open_cuda_agreement(index)).await
}

/// Open the licenses folder of the installed CUDA library set.
#[tauri::command]
async fn open_cuda_licenses(state: State<'_, AppBridge>) -> Result<(), CommandError> {
    let service = state.0.clone();
    blocking(move || service.open_cuda_licenses()).await
}

/// The Specta builder with every command. The export binary and the app
/// share this one list, so the generated bindings cannot drift from the
/// registered handler.
pub fn specta_builder<R: tauri::Runtime>() -> tauri_specta::Builder<R> {
    tauri_specta::Builder::<R>::new()
        .dangerously_cast_bigints_to_number()
        .disable_serde_phases()
        .commands(tauri_specta::collect_commands![
            get_app_state,
            list_jobs,
            list_triage_items,
            list_history,
            get_settings,
            set_settings::<R>,
            validate_output_folder,
            get_output_folder_status,
            start_scan,
            cancel_scan,
            attach_scan,
            preview_batch,
            start_batch,
            resume_batch,
            retry_job,
            cancel_job,
            reveal_job_output,
            cancel_batch,
            attach_batch,
            get_cuda_state,
            set_cuda_consent,
            restart_app,
            start_cuda_download,
            cancel_cuda_download,
            attach_cuda_download,
            get_setup,
            complete_setup_step,
            run_benchmark,
            cancel_benchmark,
            open_link,
            open_cuda_agreement,
            open_cuda_licenses,
            open_compare,
            close_compare,
            attach_compare,
            get_compare_state,
            get_compare_spectrogram,
            compare_play,
            compare_pause,
            compare_seek_to,
            compare_seek_by,
            compare_select_version,
            compare_set_volume_matching,
            compare_blind_start,
            compare_blind_select,
            compare_blind_answer,
            compare_blind_end,
            list_history_page,
            get_history_detail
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
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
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
            // Bundle resources sit in the platform resource folder.
            // That folder is the exe folder on Windows. A Linux
            // package puts the resources in its library folder, so
            // the service reads the model, the runtime library, and
            // the notices from the resource folder when it holds
            // the model. The exe folder stays the fallback.
            let resource_dir = app
                .path()
                .resource_dir()
                .unwrap_or_else(|_| exe_dir.clone());
            let bundle_dir = if resource_dir.join("apollo.onnx").is_file() {
                resource_dir
            } else {
                exe_dir
            };
            let service = Arc::new(
                BridgeService::new(data_dir.join("melomae.db"), bundle_dir, cache_dir)
                    .map_err(|error| -> Box<dyn std::error::Error> { Box::new(error) })?,
            );
            service.set_link_opener(Arc::new(TauriLinkOpener {
                app: app.handle().clone(),
            }));
            {
                let handle = app.handle().clone();
                service.set_restart_hook(Arc::new(move || {
                    handle.restart();
                }));
            }
            app.manage(AppBridge(service.clone()));
            {
                use tauri_plugin_opener::OpenerExt;
                let handle = app.handle().clone();
                service.set_reveal_opener(Arc::new(move |path: &std::path::Path| {
                    handle
                        .opener()
                        .reveal_item_in_dir(path)
                        .map_err(|error| CommandError::new(ErrorCode::Internal, error.to_string()))
                }));
            }
            start_main_window(
                || service.get_settings().map(|settings| settings.theme),
                |theme| show_main_window(app.handle(), theme),
            );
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
                output_format: bridge::OutputFormatView::Flac,
                mp3_bitrate: 320,
                ogg_bitrate: 320,
                opus_bitrate: 256,
                restore_default: true,
                device: bridge::DeviceSetting::Auto,
                volume_matching: true,
                theme: bridge::ThemeSetting::System,
                invalid_keys: Vec::new(),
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
    fn theme_to_tauri_maps_system_light_and_dark() {
        assert_eq!(theme_to_tauri(ThemeSetting::System), None);
        assert_eq!(
            theme_to_tauri(ThemeSetting::Light),
            Some(tauri::Theme::Light)
        );
        assert_eq!(theme_to_tauri(ThemeSetting::Dark), Some(tauri::Theme::Dark));
    }

    #[test]
    fn theme_system_query_never_answers_shows_light_at_limit() {
        let (hold_tx, hold_rx) = mpsc::channel::<()>();
        let applied = Arc::new(std::sync::Mutex::new(
            Vec::<(bool, std::time::Instant)>::new(),
        ));
        let shown = Arc::new(std::sync::Mutex::new(None::<std::time::Instant>));
        let generation = Arc::new(AtomicU64::new(0));
        let token = next_theme_token(&generation);
        let started = std::time::Instant::now();
        let applied_handle = applied.clone();
        let shown_handle = shown.clone();
        let handle = show_system_window_with_limit(
            Duration::from_millis(40),
            generation,
            token,
            move || {
                let _ = hold_rx.recv();
                true
            },
            Arc::new(move |dark| {
                applied_handle
                    .lock()
                    .expect("applied lock")
                    .push((dark, std::time::Instant::now()));
            }),
            move || {
                *shown_handle.lock().expect("shown lock") = Some(std::time::Instant::now());
            },
        );
        handle.join().expect("show thread finishes");
        let applied = applied.lock().expect("applied lock").clone();
        let shown_at = shown.lock().expect("shown lock").expect("window shown");
        assert_eq!(
            applied.len(),
            1,
            "only the light fallback applies before the limit"
        );
        assert!(!applied[0].0, "the fallback canvas is light");
        assert!(
            shown_at.duration_since(started) >= Duration::from_millis(30),
            "show waits near the limit: {:?}",
            shown_at.duration_since(started)
        );
        assert!(
            shown_at.duration_since(started) < Duration::from_millis(400),
            "show is bounded by the limit: {:?}",
            shown_at.duration_since(started)
        );
        assert!(applied[0].1 <= shown_at, "canvas applies before show");
        drop(hold_tx);
    }

    #[test]
    fn theme_system_query_late_answer_corrects_canvas() {
        let applied = Arc::new(std::sync::Mutex::new(Vec::<bool>::new()));
        let shown = Arc::new(std::sync::Mutex::new(false));
        let generation = Arc::new(AtomicU64::new(0));
        let token = next_theme_token(&generation);
        let applied_handle = applied.clone();
        let shown_handle = shown.clone();
        let handle = show_system_window_with_limit(
            Duration::from_millis(20),
            generation,
            token,
            move || {
                std::thread::sleep(Duration::from_millis(80));
                true
            },
            Arc::new(move |dark| {
                applied_handle.lock().expect("applied lock").push(dark);
            }),
            move || {
                *shown_handle.lock().expect("shown lock") = true;
            },
        );
        handle.join().expect("show thread finishes");
        assert!(
            *shown.lock().expect("shown lock"),
            "window shows at the limit"
        );
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while applied.lock().expect("applied lock").len() < 2
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            *applied.lock().expect("applied lock"),
            vec![false, true],
            "light at the limit, then the late dark answer"
        );
    }

    #[test]
    fn theme_system_query_at_once_shows_with_answer() {
        let applied = Arc::new(std::sync::Mutex::new(Vec::<bool>::new()));
        let shown = Arc::new(std::sync::Mutex::new(false));
        let generation = Arc::new(AtomicU64::new(0));
        let token = next_theme_token(&generation);
        let applied_handle = applied.clone();
        let shown_handle = shown.clone();
        let started = std::time::Instant::now();
        let handle = show_system_window_with_limit(
            Duration::from_millis(500),
            generation,
            token,
            || true,
            Arc::new(move |dark| {
                applied_handle.lock().expect("applied lock").push(dark);
            }),
            move || {
                *shown_handle.lock().expect("shown lock") = true;
            },
        );
        handle.join().expect("show thread finishes");
        assert!(
            started.elapsed() < Duration::from_millis(300),
            "an immediate answer does not wait for the limit"
        );
        assert_eq!(*applied.lock().expect("applied lock"), vec![true]);
        assert!(*shown.lock().expect("shown lock"));
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(*applied.lock().expect("applied lock"), vec![true]);
    }

    #[test]
    fn theme_old_system_canvas_answer_does_not_win_after_dark() {
        let generation = Arc::new(AtomicU64::new(0));
        let system_token = next_theme_token(&generation);
        let dark_token = next_theme_token(&generation);
        let applied = Arc::new(std::sync::Mutex::new(Vec::<bool>::new()));
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let applied_handle = applied.clone();
        let handle = spawn_system_canvas_update(
            generation.clone(),
            system_token,
            move || {
                let _ = release_rx.recv();
                false
            },
            move |dark| {
                applied_handle.lock().expect("applied lock").push(dark);
            },
        );
        apply_canvas_if_current(&generation, dark_token, true, |dark| {
            applied.lock().expect("applied lock").push(dark);
        });
        let _ = release_tx.send(());
        handle.join().expect("system update thread finishes");
        assert_eq!(
            *applied.lock().expect("applied lock"),
            vec![true],
            "the late System light canvas must not replace Dark"
        );
    }

    #[test]
    fn theme_startup_shows_window_when_settings_read_fails() {
        let mut shown = Vec::new();
        start_main_window(
            || {
                Err(CommandError::new(
                    ErrorCode::Internal,
                    "settings read failed",
                ))
            },
            |theme| shown.push(theme),
        );
        assert_eq!(shown, vec![ThemeSetting::System]);

        let mut shown_ok = Vec::new();
        start_main_window(|| Ok(ThemeSetting::Dark), |theme| shown_ok.push(theme));
        assert_eq!(shown_ok, vec![ThemeSetting::Dark]);
    }

    #[test]
    fn mock_reveal_job_output_uses_the_stored_path() {
        let root = temp_root("reveal");
        let exe_dir = root.join("exe");
        std::fs::create_dir_all(&exe_dir).expect("exe dir");
        let service = Arc::new(
            BridgeService::new(root.join("melomae.db"), exe_dir, root.join("cache"))
                .expect("service opens"),
        );
        let seen: Arc<std::sync::Mutex<Vec<PathBuf>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen_in = seen.clone();
        service.set_reveal_opener(Arc::new(move |path: &std::path::Path| {
            seen_in.lock().expect("seen lock").push(path.to_path_buf());
            Ok(())
        }));
        let output_path = root.join("song.flac");
        std::fs::write(&output_path, b"fake").expect("output writes");
        let output_text = output_path.to_string_lossy().into_owned();
        {
            let store = melomae_core::store::Store::open(root.join("melomae.db"))
                .expect("second store opens");
            store
                .insert_jobs(&[("in.wav".to_string(), false, Some(output_text), None)])
                .expect("job inserts");
        }
        let app = tauri::test::mock_builder()
            .manage(AppBridge(service))
            .invoke_handler(specta_builder::<tauri::test::MockRuntime>().invoke_handler())
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .expect("mock app builds");
        let webview = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();

        tauri::test::assert_ipc_response(
            &webview,
            invoke_request("reveal_job_output", serde_json::json!({ "jobId": 1 })),
            Ok(()),
        );
        assert_eq!(*seen.lock().expect("seen lock"), vec![output_path]);

        let expected = CommandError::new(bridge::ErrorCode::JobNotFound, "no job with id 9999");
        tauri::test::assert_ipc_response(
            &webview,
            invoke_request("reveal_job_output", serde_json::json!({ "jobId": 9999 })),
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
        let ack = tauri::async_runtime::block_on(start_scan(
            state,
            vec![empty_dir.to_string_lossy().into_owned()],
            channel,
        ))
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
                Ok(tauri::ipc::InvokeResponseBody::Json(text)) => {
                    serde_json::from_str(&text).unwrap_or(serde_json::Value::Null)
                }
                _ => serde_json::Value::Null,
            };
            let _ = done_tx.send(value);
        });
        let value = done_rx
            .recv_timeout(Duration::from_secs(20))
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
