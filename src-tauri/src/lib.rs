// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
//! The Tauri app (ticket 18): commands, events, and packaging only.
//!
//! All logic lives in [`bridge`], a plain Rust module with no Tauri type.
//! This file wires those functions to Tauri commands and Channels. Slow
//! commands run on blocking threads so the main thread never waits for a
//! scan, a batch, a download, recovery, or a model hash.

pub mod bridge;

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

use tauri::ipc::Channel;
use tauri::window::Color;
use tauri::{Manager, Runtime, State};

use melomae_core::store::{StoreError, StoreOpenFailure};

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

/// The theme last applied to the window. A save applies the theme only when
/// the choice changes.
static SHOWN_THEME: AtomicU8 = AtomicU8::new(0);

fn theme_code(theme: ThemeSetting) -> u8 {
    match theme {
        ThemeSetting::System => 0,
        ThemeSetting::Light => 1,
        ThemeSetting::Dark => 2,
    }
}

fn shown_theme() -> ThemeSetting {
    match SHOWN_THEME.load(Ordering::SeqCst) {
        1 => ThemeSetting::Light,
        2 => ThemeSetting::Dark,
        _ => ThemeSetting::System,
    }
}

fn set_shown_theme(theme: ThemeSetting) {
    SHOWN_THEME.store(theme_code(theme), Ordering::SeqCst);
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

fn canvas_for_theme_event(saved: ThemeSetting, dark: bool) -> Option<Color> {
    if saved == ThemeSetting::System {
        Some(canvas_color(dark))
    } else {
        None
    }
}

/// Apply one theme choice to the app and its window. The page reads
/// `prefers-color-scheme` from the native theme, so the CSS tokens follow
/// without a second definition of the dark colors. A System choice leaves the
/// canvas to the window ThemeChanged event, which gives the resolved system
/// color with no extra query.
fn apply_theme<R: Runtime>(app: &tauri::AppHandle<R>, theme: ThemeSetting) {
    app.set_theme(theme_to_tauri(theme));
    if let Some(window) = app.get_webview_window("main") {
        match theme {
            ThemeSetting::Dark => {
                let _ = window.set_background_color(Some(DARK_CANVAS));
            }
            ThemeSetting::Light => {
                let _ = window.set_background_color(Some(LIGHT_CANVAS));
            }
            ThemeSetting::System => {}
        }
    }
}

/// Serializes a settings write that carries a theme with the application of
/// that theme. The lock holder calls only Tauri methods that queue work to the
/// main thread without waiting for it, so the main thread never needs this
/// lock to complete a queued theme task.
static THEME_SAVE_LOCK: Mutex<()> = Mutex::new(());

fn apply_settings_save<T>(
    patch_theme: Option<ThemeSetting>,
    write: impl FnOnce() -> Result<T, CommandError>,
    apply: impl FnOnce(ThemeSetting),
) -> Result<T, CommandError> {
    let Some(theme) = patch_theme else {
        return write();
    };
    let _guard = THEME_SAVE_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let result = write()?;
    apply_theme_change(shown_theme(), theme, |next| {
        set_shown_theme(next);
        apply(next);
    });
    Ok(result)
}

fn write_settings_patch(
    service: &BridgeService,
    patch: &SettingsPatch,
    apply: impl FnOnce(ThemeSetting),
) -> Result<SettingsView, CommandError> {
    apply_settings_save(patch.theme, || service.set_settings_patch(patch), apply)
}

fn apply_theme_change(current: ThemeSetting, next: ThemeSetting, apply: impl FnOnce(ThemeSetting)) {
    if current != next {
        apply(next);
    }
}

fn startup_system_canvas_for(
    on_windows: bool,
    read_system_dark: impl FnOnce() -> bool,
) -> Option<bool> {
    if on_windows {
        Some(read_system_dark())
    } else {
        None
    }
}

fn startup_system_canvas(read_system_dark: impl FnOnce() -> bool) -> Option<bool> {
    startup_system_canvas_for(cfg!(windows), read_system_dark)
}

/// The class of a startup failure that shows a native message box.
#[derive(Debug, Clone, PartialEq, Eq)]
enum StartupFailureKind {
    DataFolder,
    DataFolderIsFile,
    DataFolderBlockedByFile(std::path::PathBuf),
    CacheFolder,
    CacheFolderIsFile,
    CacheFolderBlockedByFile(std::path::PathBuf),
    NewerDatabase,
    DamagedDatabase,
    DatabaseIsFolder,
    DatabaseInUse,
    DatabaseReadOnly,
    DatabaseDiskFull,
    DatabaseMigration,
    DatabaseOther,
}

fn startup_failure_kind(error: &StoreError) -> StartupFailureKind {
    match error.open_failure() {
        StoreOpenFailure::NewerSchema => StartupFailureKind::NewerDatabase,
        StoreOpenFailure::DamagedFile => StartupFailureKind::DamagedDatabase,
        StoreOpenFailure::InUseOrPermission => StartupFailureKind::DatabaseInUse,
        StoreOpenFailure::ReadOnly => StartupFailureKind::DatabaseReadOnly,
        StoreOpenFailure::DiskFull => StartupFailureKind::DatabaseDiskFull,
        StoreOpenFailure::Migration => StartupFailureKind::DatabaseMigration,
        StoreOpenFailure::Other => StartupFailureKind::DatabaseOther,
    }
}

fn startup_run_failure_message() -> &'static str {
    "Melomae could not start. Try again."
}

fn display_startup_path(path: &std::path::Path) -> String {
    let text = path.display().to_string();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        if rest.as_bytes().get(1) == Some(&b':') {
            rest.to_string()
        } else {
            text
        }
    } else {
        text
    }
}

fn startup_failure_message(kind: StartupFailureKind, path: &std::path::Path) -> String {
    let path = display_startup_path(path);
    let file_text = |file: &std::path::Path| display_startup_path(file);
    match kind {
        StartupFailureKind::DataFolder => format!(
            "Melomae could not open its data folder at {path}. Check that the folder exists and that Melomae can write to it, then start again."
        ),
        StartupFailureKind::DataFolderIsFile => format!(
            "Melomae could not open its data folder at {path} because a file has that name. Move or rename the file, then start again."
        ),
        StartupFailureKind::DataFolderBlockedByFile(file) => format!(
            "Melomae could not open its data folder at {path} because a file is at {}. Move or rename the file, then start again.",
            file_text(&file)
        ),
        StartupFailureKind::CacheFolder => format!(
            "Melomae could not open its cache folder at {path}. Check that the folder exists and that Melomae can write to it, then start again."
        ),
        StartupFailureKind::CacheFolderIsFile => format!(
            "Melomae could not open its cache folder at {path} because a file has that name. Move or rename the file, then start again."
        ),
        StartupFailureKind::CacheFolderBlockedByFile(file) => format!(
            "Melomae could not open its cache folder at {path} because a file is at {}. Move or rename the file, then start again.",
            file_text(&file)
        ),
        StartupFailureKind::NewerDatabase => format!(
            "Melomae could not open the database at {path} because a newer version of Melomae made it. Install that newer version and start again."
        ),
        StartupFailureKind::DamagedDatabase => format!(
            "Melomae could not open the database at {path} because the file is damaged. Restore it from a backup, or move the damaged file aside, keep it, and start again."
        ),
        StartupFailureKind::DatabaseIsFolder => format!(
            "Melomae could not open the database at {path} because a folder has that name. Move or rename the folder, then start again."
        ),
        StartupFailureKind::DatabaseInUse => format!(
            "Melomae could not open the database at {path}. Another program may be using it, Melomae may have no permission, or it may be a link to a missing folder. Close other copies of Melomae and check the file, then start again."
        ),
        StartupFailureKind::DatabaseReadOnly => format!(
            "Melomae could not open the database at {path} because the file is read-only. Check that the database file is not read-only and that the folder can be written, then start again."
        ),
        StartupFailureKind::DatabaseDiskFull => format!(
            "Melomae could not open the database at {path} because the disk is full. Free some disk space and start again."
        ),
        StartupFailureKind::DatabaseMigration => format!(
            "Melomae could not update the database at {path}. Keep the file, and report the problem on the Melomae GitHub page."
        ),
        StartupFailureKind::DatabaseOther => format!(
            "Melomae could not open the database at {path}. Check the file and try again."
        ),
    }
}

/// The nearest path that exists as a file on the way to `path`, if one blocks its folder.
fn file_blocking_folder(path: &std::path::Path) -> Option<std::path::PathBuf> {
    for ancestor in path.ancestors() {
        match std::fs::metadata(ancestor) {
            Ok(metadata) => {
                return if metadata.is_dir() {
                    None
                } else {
                    Some(ancestor.to_path_buf())
                };
            }
            Err(_) => continue,
        }
    }
    None
}

fn folder_failure(
    path: &std::path::Path,
    folder: StartupFailureKind,
    is_file: StartupFailureKind,
    blocked_by_file: impl FnOnce(std::path::PathBuf) -> StartupFailureKind,
) -> (StartupFailureKind, std::path::PathBuf) {
    let kind = match file_blocking_folder(path) {
        Some(file) if file == path => is_file,
        Some(file) => blocked_by_file(file),
        None => folder,
    };
    (kind, path.to_path_buf())
}

/// How long a start waits for a held instance lock to free. A close
/// or a restart starts the new process before the old one ends. The
/// wait covers that handover. A start that still finds the lock held
/// after the wait belongs to a running instance.
const INSTANCE_LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// The result of the one-instance lock decision for one data folder.
/// The caller keeps each `File` for the life of the service. The
/// operating system frees the lock at process exit, crash included.
enum InstanceLockDecision {
    /// This process took the lock at once.
    Free(std::fs::File),
    /// This process took the lock after a wait. The holder before it
    /// was on its way out.
    BecameFree(std::fs::File),
    /// A running instance still holds the lock after the wait.
    StillHeld,
    /// The lock file cannot open or lock. The caller logs the fault
    /// inside the decision and starts with no lock, as the app did
    /// before the lock existed.
    Error,
}

/// Decide the instance lock for `data_dir`. The lock file is
/// `instance.lock` in that folder. A held lock answers `WouldBlock`.
/// This function polls for `wait` before it answers `StillHeld`.
/// Each open or lock fault answers `Error` and writes one log line.
fn decide_instance_lock(
    data_dir: &std::path::Path,
    wait: std::time::Duration,
) -> InstanceLockDecision {
    if let Err(error) = std::fs::create_dir_all(data_dir) {
        eprintln!(
            "Melomae: could not create the data folder for the instance lock: {error}. Starting without the instance lock."
        );
        return InstanceLockDecision::Error;
    }
    let lock_path = data_dir.join("instance.lock");
    let file = match std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
    {
        Ok(file) => file,
        Err(error) => {
            eprintln!(
                "Melomae: could not open the instance lock file at {}: {error}. Starting without the instance lock.",
                lock_path.display()
            );
            return InstanceLockDecision::Error;
        }
    };
    match file.try_lock() {
        Ok(()) => InstanceLockDecision::Free(file),
        Err(std::fs::TryLockError::Error(error)) => {
            eprintln!(
                "Melomae: could not lock the instance lock file at {}: {error}. Starting without the instance lock.",
                lock_path.display()
            );
            InstanceLockDecision::Error
        }
        Err(std::fs::TryLockError::WouldBlock) => {
            let deadline = std::time::Instant::now() + wait;
            loop {
                if std::time::Instant::now() >= deadline {
                    return InstanceLockDecision::StillHeld;
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
                match file.try_lock() {
                    Ok(()) => return InstanceLockDecision::BecameFree(file),
                    Err(std::fs::TryLockError::WouldBlock) => {}
                    Err(std::fs::TryLockError::Error(error)) => {
                        eprintln!(
                            "Melomae: could not lock the instance lock file at {}: {error}. Starting without the instance lock.",
                            lock_path.display()
                        );
                        return InstanceLockDecision::Error;
                    }
                }
            }
        }
    }
}

/// The data folder for the compiled config, resolved before the Tauri
/// builder exists. This function mirrors the app path resolver. A
/// config override wins over the platform default. A relative
/// override resolves against the binary folder. A `$DATA` style
/// variable resolves against its base folder. An app directory
/// variable, an unknown variable, or a root-relative path answers
/// `None`. Startup then resolves the folder in setup, as before.
fn startup_data_dir(config: &tauri::utils::config::Config) -> Option<std::path::PathBuf> {
    use tauri::utils::config::AppDirectoriesOverride;
    match &config.app.app_directories_override {
        Some(AppDirectoriesOverride::Root(root)) => resolve_startup_override(root),
        Some(AppDirectoriesOverride::Directories(directories)) => match &directories.data {
            Some(path) => resolve_startup_override(path),
            None => default_startup_data_dir(&config.identifier),
        },
        None => default_startup_data_dir(&config.identifier),
    }
}

fn default_startup_data_dir(identifier: &str) -> Option<std::path::PathBuf> {
    dirs::data_dir().map(|dir| dir.join(identifier))
}

fn resolve_startup_override(path: &std::path::Path) -> Option<std::path::PathBuf> {
    use std::path::Component;
    let mut components = path.components();
    if let Some(Component::Normal(first)) = components.next() {
        if let Some(variable) = first.to_str().filter(|text| text.starts_with('$')) {
            let base = startup_base_dir(variable)?;
            return Some(normalize_startup_path(&base.join(components.as_path())));
        }
    }
    if path.is_absolute() {
        return Some(normalize_startup_path(path));
    }
    if path.has_root() || matches!(path.components().next(), Some(Component::Prefix(_))) {
        return None;
    }
    Some(normalize_startup_path(&app_binary_dir()?.join(path)))
}

fn startup_base_dir(variable: &str) -> Option<std::path::PathBuf> {
    match variable {
        "$AUDIO" => dirs::audio_dir(),
        "$CACHE" => dirs::cache_dir(),
        "$CONFIG" => dirs::config_dir(),
        "$DATA" => dirs::data_dir(),
        "$LOCALDATA" => dirs::data_local_dir(),
        "$DOCUMENT" => dirs::document_dir(),
        "$DOWNLOAD" => dirs::download_dir(),
        "$PICTURE" => dirs::picture_dir(),
        "$PUBLIC" => dirs::public_dir(),
        "$VIDEO" => dirs::video_dir(),
        "$HOME" => dirs::home_dir(),
        "$DESKTOP" => dirs::desktop_dir(),
        "$FONT" => dirs::font_dir(),
        "$RUNTIME" => dirs::runtime_dir(),
        "$TEMPLATE" => dirs::template_dir(),
        "$EXE" => app_binary_dir(),
        "$TEMP" => Some(std::env::temp_dir()),
        // App directory variables and `$RESOURCE` need a running app.
        // The override that names one fails in setup, as before.
        _ => None,
    }
}

fn app_binary_dir() -> Option<std::path::PathBuf> {
    let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    #[cfg(target_os = "macos")]
    if let Some(parent) = macos_bundle_parent(&dir) {
        return Some(parent);
    }
    Some(dir)
}

#[cfg(target_os = "macos")]
fn macos_bundle_parent(dir: &std::path::Path) -> Option<std::path::PathBuf> {
    if dir.file_name()?.to_str()? != "MacOS" {
        return None;
    }
    let contents_dir = dir.parent()?;
    if contents_dir.file_name()?.to_str()? != "Contents" {
        return None;
    }
    let bundle = contents_dir.parent()?;
    if bundle.extension()?.to_str()? != "app" {
        return None;
    }
    bundle.parent().map(|parent| parent.to_path_buf())
}

fn normalize_startup_path(path: &std::path::Path) -> std::path::PathBuf {
    path.components().collect()
}

#[cfg(test)]
fn open_startup_service(
    data_dir: &std::path::Path,
    cache_dir: &std::path::Path,
    bundle_dir: std::path::PathBuf,
) -> Result<Arc<BridgeService>, (StartupFailureKind, std::path::PathBuf)> {
    open_startup_service_with_lock(data_dir, cache_dir, bundle_dir, None)
}

fn open_startup_service_with_lock(
    data_dir: &std::path::Path,
    cache_dir: &std::path::Path,
    bundle_dir: std::path::PathBuf,
    pre_decision: Option<InstanceLockDecision>,
) -> Result<Arc<BridgeService>, (StartupFailureKind, std::path::PathBuf)> {
    if std::fs::create_dir_all(data_dir).is_err() {
        return Err(folder_failure(
            data_dir,
            StartupFailureKind::DataFolder,
            StartupFailureKind::DataFolderIsFile,
            StartupFailureKind::DataFolderBlockedByFile,
        ));
    }
    if std::fs::create_dir_all(cache_dir).is_err() {
        return Err(folder_failure(
            cache_dir,
            StartupFailureKind::CacheFolder,
            StartupFailureKind::CacheFolderIsFile,
            StartupFailureKind::CacheFolderBlockedByFile,
        ));
    }
    let db_path = data_dir.join("melomae.db");
    if db_path.is_dir() {
        return Err((StartupFailureKind::DatabaseIsFolder, db_path));
    }
    // One app instance holds the data folder. The app startup path
    // decides the lock before the builder registers the plugin. A
    // start that still finds the lock held registers the plugin,
    // which brings the running window forward and ends the new
    // process. This path then runs only when the plugin cannot end
    // the start, such as a Linux desktop with no session bus. It
    // fails here, before the store opens, so it runs no recovery and
    // leaves the running jobs alone. A lock fault (`Error`) holds no
    // lock and the start goes on, as it did before the lock existed.
    let decision = match pre_decision {
        Some(decision) => decision,
        None => decide_instance_lock(data_dir, INSTANCE_LOCK_WAIT),
    };
    let lock_file = match decision {
        InstanceLockDecision::Free(file) | InstanceLockDecision::BecameFree(file) => Some(file),
        InstanceLockDecision::StillHeld => {
            return Err((StartupFailureKind::DatabaseInUse, db_path));
        }
        InstanceLockDecision::Error => None,
    };
    let service = BridgeService::open_store(db_path.clone(), bundle_dir, cache_dir.to_path_buf())
        .map(Arc::new)
        .map_err(|error| (startup_failure_kind(&error), db_path))?;
    if let Some(file) = lock_file {
        service.hold_instance_lock(file);
    }
    Ok(service)
}

#[cfg(not(target_os = "linux"))]
fn show_startup_dialog(message: &str) {
    let _ = rfd::MessageDialog::new()
        .set_title("Melomae")
        .set_description(message)
        .set_level(rfd::MessageLevel::Error)
        .set_buttons(rfd::MessageButtons::Ok)
        .show();
}

#[cfg(target_os = "linux")]
fn gtk_is_running() -> bool {
    unsafe {
        let context = glib_sys::g_main_context_default();
        !context.is_null() && glib_sys::g_main_context_is_owner(context) != 0
    }
}

#[cfg(target_os = "linux")]
fn show_startup_dialog(message: &str) {
    use std::ffi::CString;
    use std::os::raw::c_char;

    if !gtk_is_running() {
        eprintln!("Melomae: {message}");
        return;
    }
    let title = CString::new("Melomae").expect("title has no NUL");
    let format = CString::new("%s").expect("format has no NUL");
    let text = CString::new(message).expect("message has no NUL");
    unsafe {
        let dialog = gtk_sys::gtk_message_dialog_new(
            std::ptr::null_mut(),
            gtk_sys::GTK_DIALOG_MODAL,
            gtk_sys::GTK_MESSAGE_ERROR,
            gtk_sys::GTK_BUTTONS_OK,
            format.as_ptr(),
            text.as_ptr() as *const c_char,
        );
        if dialog.is_null() {
            return;
        }
        gtk_sys::gtk_window_set_title(dialog as *mut gtk_sys::GtkWindow, title.as_ptr());
        let _ = gtk_sys::gtk_dialog_run(dialog as *mut gtk_sys::GtkDialog);
        gtk_sys::gtk_widget_destroy(dialog);
    }
}

fn fail_startup(kind: StartupFailureKind, path: &std::path::Path) -> ! {
    let message = startup_failure_message(kind, path);
    show_startup_dialog(&message);
    std::process::exit(1);
}

fn fail_run_startup() -> ! {
    show_startup_dialog(startup_run_failure_message());
    std::process::exit(1);
}

/// Apply the saved theme at startup, then show the main window. The Linux
/// platform config keeps the window visible from creation. The Windows
/// platform config keeps it hidden until the theme and canvas apply. A saved
/// System calls no `set_theme`, because the window already follows the
/// computer. On Windows it reads the system color in place. On Linux it
/// keeps the configured canvas and lets the ThemeChanged handler update a
/// later change.
fn show_main_window<R: Runtime>(app: &tauri::AppHandle<R>, theme: ThemeSetting) {
    set_shown_theme(theme);
    let Some(window) = app.get_webview_window("main") else {
        eprintln!("Melomae: the main window is missing");
        return;
    };
    let canvas = match theme {
        ThemeSetting::System => startup_system_canvas(|| {
            window
                .theme()
                .map(|theme| theme == tauri::Theme::Dark)
                .unwrap_or(false)
        }),
        ThemeSetting::Light => {
            app.set_theme(theme_to_tauri(theme));
            Some(false)
        }
        ThemeSetting::Dark => {
            app.set_theme(theme_to_tauri(theme));
            Some(true)
        }
    };
    if let Some(dark) = canvas {
        let _ = window.set_background_color(Some(canvas_color(dark)));
    }
    let _ = window.show();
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

/// Remove the stored triage rows for these paths. No file changes.
#[tauri::command]
async fn remove_triage_items(
    state: State<'_, AppBridge>,
    paths: Vec<String>,
) -> Result<(), CommandError> {
    let service = state.0.clone();
    blocking(move || service.remove_triage_items(&paths)).await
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
    blocking(move || write_settings_patch(&service, &patch, |theme| apply_theme(&app, theme))).await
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
            remove_triage_items,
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
    std::panic::set_hook(Box::new(|info| {
        eprintln!("{info}");
        fail_run_startup();
    }));
    let context: tauri::Context<tauri::Wry> = tauri::generate_context!();
    // Decide the instance lock before the builder registers the
    // plugin. The plugin ends a second process in its setup, before
    // any app code runs again. A start during the old process exit
    // must not reach that setup while the old plugin lock still
    // stands. The wait in the decision covers the exit handover. In
    // the old process the plugin lock frees before the lock file
    // closes. A lock that became free therefore has no plugin lock
    // behind it, and this process registers the plugin as the first
    // one. A lock still held after the wait means a running instance.
    // This process then registers the plugin, which brings the other
    // window forward and ends this process.
    let startup_dir = startup_data_dir(context.config());
    let pre_decision = startup_dir
        .as_deref()
        .map(|dir| decide_instance_lock(dir, INSTANCE_LOCK_WAIT));
    let builder = specta_builder::<tauri::Wry>();
    let result = tauri::Builder::default()
        // The single-instance plugin stands first. It ends a second
        // start before this process opens the store, and it calls
        // this callback in the first window. The callback shows the
        // main window and gives it focus. A second start then leaves
        // the running jobs of the first window alone.
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.show();
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
        }))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .setup(move |app| {
            let _ = std::panic::take_hook();
            let data_dir = match app.path().app_data_dir() {
                Ok(path) => path,
                Err(_) => fail_startup(
                    StartupFailureKind::DataFolder,
                    std::path::Path::new("(unknown path)"),
                ),
            };
            let cache_dir = match app.path().app_cache_dir() {
                Ok(path) => path,
                Err(_) => fail_startup(
                    StartupFailureKind::CacheFolder,
                    std::path::Path::new("(unknown path)"),
                ),
            };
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
            // The pre-builder decision counts only for the folder
            // setup resolved. A mismatch drops it, and the startup
            // open decides again for the resolved folder.
            let lock_decision = match (&startup_dir, pre_decision) {
                (Some(dir), Some(decision))
                    if normalize_startup_path(dir) == normalize_startup_path(&data_dir) =>
                {
                    Some(decision)
                }
                _ => None,
            };
            let service = match open_startup_service_with_lock(
                &data_dir,
                &cache_dir,
                bundle_dir,
                lock_decision,
            ) {
                Ok(service) => service,
                Err((kind, path)) => fail_startup(kind, &path),
            };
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
            if let Some(window) = app.get_webview_window("main") {
                let event_window = window.clone();
                window.on_window_event(move |event| {
                    if let tauri::WindowEvent::ThemeChanged(theme) = event {
                        if let Some(color) =
                            canvas_for_theme_event(shown_theme(), *theme == tauri::Theme::Dark)
                        {
                            let _ = event_window.set_background_color(Some(color));
                        }
                    }
                });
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
        .run(context);
    if result.is_err() {
        fail_run_startup();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::mpsc;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    static THEME_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn theme_patch(theme: Option<ThemeSetting>) -> SettingsPatch {
        SettingsPatch {
            output_folder: None,
            output_format: None,
            mp3_bitrate: None,
            ogg_bitrate: None,
            opus_bitrate: None,
            restore_default: None,
            device: None,
            volume_matching: None,
            theme,
            extra: serde_json::Map::new(),
        }
    }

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
    fn mock_runtime_removes_triage_rows_through_the_command() {
        let (app, root) = mock_app_with_service("remove-ipc");
        let webview = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        let db = root.join("melomae.db");
        let path = "D:/Music/Your Bed.mp3".to_string();
        {
            let store = melomae_core::store::Store::open(&db).expect("store opens");
            store
                .upsert_triage_item(&melomae_core::store::TriageItem {
                    path: path.clone(),
                    scan_root: Some("D:/Music".to_string()),
                    size_bytes: 4,
                    modified_at: 1,
                    analysis_version: 1,
                    container: Some("mp3".to_string()),
                    codec: Some("mp3".to_string()),
                    bitrate_kbps: Some(128),
                    sample_rate_hz: Some(44100),
                    bit_depth: None,
                    duration_seconds: Some(180.0),
                    spectral_cutoff_hz: Some(16000.0),
                    verdict: melomae_core::store::Verdict::Restore,
                    reason: None,
                    scanned_at: 1,
                })
                .expect("triage row seeds");
        }

        tauri::test::assert_ipc_response(
            &webview,
            invoke_request(
                "remove_triage_items",
                serde_json::json!({ "paths": [path.clone()] }),
            ),
            Ok(()),
        );
        let store = melomae_core::store::Store::open(&db).expect("store reopens");
        assert!(store.triage_items().expect("rows read").is_empty());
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
    fn theme_linux_config_matches_windows_except_visible() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let base: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("tauri.conf.json")).unwrap())
                .unwrap();
        let linux: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(dir.join("tauri.linux.conf.json")).unwrap(),
        )
        .unwrap();
        let base_windows = base["app"]["windows"].as_array().expect("base windows");
        let linux_windows = linux["app"]["windows"].as_array().expect("linux windows");
        assert_eq!(base_windows.len(), 1);
        assert_eq!(linux_windows.len(), 1);
        let mut expected = base_windows[0].clone();
        assert_eq!(expected["visible"], serde_json::Value::Bool(false));
        expected["visible"] = serde_json::Value::Bool(true);
        assert_eq!(linux_windows[0], expected);
    }

    #[test]
    fn theme_system_startup_does_not_set_the_native_theme() {
        let _guard = THEME_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        set_shown_theme(ThemeSetting::Dark);
        let (app, root) = mock_app_with_service("theme-startup-system");
        let _webview = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        show_main_window(app.handle(), ThemeSetting::System);
        assert_eq!(shown_theme(), ThemeSetting::System);
        drop(app);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn theme_startup_missing_window_records_saved_theme() {
        let _guard = THEME_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        set_shown_theme(ThemeSetting::System);
        let app = tauri::test::mock_builder()
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .expect("mock app builds");
        show_main_window(app.handle(), ThemeSetting::Dark);
        assert_eq!(shown_theme(), ThemeSetting::Dark);
        drop(app);
    }

    #[test]
    fn startup_failure_messages_name_each_case_and_the_full_path() {
        let path = std::path::Path::new("D:/Users/Ada/AppData/Roaming/Melomae/melomae.db");
        let cases = [
            (StartupFailureKind::DataFolder, "data folder"),
            (
                StartupFailureKind::DataFolderIsFile,
                "because a file has that name",
            ),
            (
                StartupFailureKind::CacheFolderIsFile,
                "because a file has that name",
            ),
            (
                StartupFailureKind::DataFolderBlockedByFile(PathBuf::from("D:/Users/Ada/blocker")),
                "a file is at D:/Users/Ada/blocker",
            ),
            (
                StartupFailureKind::CacheFolderBlockedByFile(PathBuf::from("D:/Users/Ada/blocker")),
                "a file is at D:/Users/Ada/blocker",
            ),
            (StartupFailureKind::CacheFolder, "cache folder"),
            (StartupFailureKind::NewerDatabase, "newer version"),
            (StartupFailureKind::DamagedDatabase, "damaged"),
            (
                StartupFailureKind::DatabaseIsFolder,
                "because a folder has that name",
            ),
            (
                StartupFailureKind::DatabaseInUse,
                "Another program may be using it",
            ),
            (StartupFailureKind::DatabaseReadOnly, "read-only"),
            (StartupFailureKind::DatabaseDiskFull, "disk is full"),
            (
                StartupFailureKind::DatabaseMigration,
                "could not update the database",
            ),
            (StartupFailureKind::DatabaseOther, "could not open"),
        ];
        for (kind, phrase) in cases {
            let message = startup_failure_message(kind.clone(), path);
            assert!(
                message.contains("D:/Users/Ada/AppData/Roaming/Melomae/melomae.db"),
                "{kind:?} must name the full path: {message}"
            );
            assert!(
                message.contains(phrase),
                "{kind:?} must name its case with {phrase}: {message}"
            );
            assert!(
                message.matches(". ").count() <= 2,
                "{kind:?} must use three short sentences at most: {message}"
            );
        }
        assert_eq!(
            startup_failure_message(StartupFailureKind::DatabaseInUse, path),
            "Melomae could not open the database at D:/Users/Ada/AppData/Roaming/Melomae/melomae.db. Another program may be using it, Melomae may have no permission, or it may be a link to a missing folder. Close other copies of Melomae and check the file, then start again."
        );
        assert_eq!(
            startup_failure_message(StartupFailureKind::DatabaseMigration, path),
            "Melomae could not update the database at D:/Users/Ada/AppData/Roaming/Melomae/melomae.db. Keep the file, and report the problem on the Melomae GitHub page."
        );
        let migration = startup_failure_message(StartupFailureKind::DatabaseMigration, path);
        assert!(!migration.contains("move"));
        assert!(!migration.contains("Restore"));
        let read_only = startup_failure_message(StartupFailureKind::DatabaseReadOnly, path);
        assert!(read_only.contains("file is read-only"));
        assert!(read_only.contains("folder can be written"));
        assert_eq!(
            startup_failure_message(StartupFailureKind::DatabaseDiskFull, path),
            "Melomae could not open the database at D:/Users/Ada/AppData/Roaming/Melomae/melomae.db because the disk is full. Free some disk space and start again."
        );
    }

    #[test]
    fn startup_run_failure_message_is_short() {
        assert_eq!(
            startup_run_failure_message(),
            "Melomae could not start. Try again."
        );
    }

    #[test]
    fn startup_failure_kind_maps_each_store_error_case() {
        let damaged = |code: i32| {
            melomae_core::store::StoreError::Database(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(code),
                Some("sqlite".to_string()),
            ))
        };
        assert_eq!(
            startup_failure_kind(&melomae_core::store::StoreError::UnsupportedSchema {
                found: 11,
                supported: 10,
            }),
            StartupFailureKind::NewerDatabase
        );
        assert_eq!(
            startup_failure_kind(&damaged(11)),
            StartupFailureKind::DamagedDatabase
        );
        assert_eq!(
            startup_failure_kind(&damaged(26)),
            StartupFailureKind::DamagedDatabase
        );
        for code in [5, 6, 3, 14] {
            assert_eq!(
                startup_failure_kind(&damaged(code)),
                StartupFailureKind::DatabaseInUse
            );
        }
        assert_eq!(
            startup_failure_kind(&damaged(8)),
            StartupFailureKind::DatabaseReadOnly
        );
        assert_eq!(
            startup_failure_kind(&damaged(13)),
            StartupFailureKind::DatabaseDiskFull
        );
        assert_eq!(
            startup_failure_kind(&melomae_core::store::StoreError::Migration),
            StartupFailureKind::DatabaseMigration
        );
        assert_eq!(
            startup_failure_kind(&melomae_core::store::StoreError::JobNotFound(1)),
            StartupFailureKind::DatabaseOther
        );
    }

    #[test]
    fn startup_failure_classifies_failed_migration_and_read_only_file() {
        let root = temp_root("startup-f2");
        let exe_dir = root.join("exe");
        std::fs::create_dir_all(&exe_dir).expect("exe dir");

        let migration_data = root.join("migration-data");
        std::fs::create_dir_all(&migration_data).expect("migration data dir");
        let migration_db = migration_data.join("melomae.db");
        drop(melomae_core::store::Store::open(&migration_db).expect("store opens"));
        {
            let connection = rusqlite::Connection::open(&migration_db).expect("raw opens");
            connection
                .execute_batch("PRAGMA user_version = 1;")
                .expect("old version writes");
        }
        let before = std::fs::read(&migration_db).expect("migration db reads");
        let result = open_startup_service(
            &migration_data,
            &root.join("migration-cache"),
            exe_dir.clone(),
        );
        assert!(matches!(
            result,
            Err((StartupFailureKind::DatabaseMigration, ref path)) if path == &migration_db
        ));
        assert_eq!(
            std::fs::read(&migration_db).expect("migration db reads after"),
            before
        );

        let read_only_data = root.join("readonly-data");
        std::fs::create_dir_all(&read_only_data).expect("readonly data dir");
        let read_only_db = read_only_data.join("melomae.db");
        drop(melomae_core::store::Store::open(&read_only_db).expect("store opens"));
        {
            let connection = rusqlite::Connection::open(&read_only_db).expect("raw opens");
            connection
                .execute_batch("PRAGMA user_version = 1;")
                .expect("old version writes");
        }
        let original = std::fs::metadata(&read_only_db)
            .expect("metadata reads")
            .permissions();
        let mut read_only = original.clone();
        read_only.set_readonly(true);
        std::fs::set_permissions(&read_only_db, read_only).expect("readonly set");
        let result = open_startup_service(&read_only_data, &root.join("readonly-cache"), exe_dir);
        std::fs::set_permissions(&read_only_db, original).expect("readonly cleared");
        assert!(matches!(
            result,
            Err((StartupFailureKind::DatabaseReadOnly, ref path)) if path == &read_only_db
        ));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn startup_failure_names_a_folder_at_the_database_path() {
        let root = temp_root("startup-f1");
        let exe_dir = root.join("exe");
        std::fs::create_dir_all(&exe_dir).expect("exe dir");
        let data_dir = root.join("folder-data");
        let db_path = data_dir.join("melomae.db");
        std::fs::create_dir_all(&db_path).expect("folder at db path");
        let result = open_startup_service(&data_dir, &root.join("folder-cache"), exe_dir);
        match result {
            Err((kind, path)) => {
                assert_eq!(path, db_path);
                let message = startup_failure_message(kind, &path);
                assert_eq!(
                    message,
                    format!(
                        "Melomae could not open the database at {} because a folder has that name. Move or rename the folder, then start again.",
                        db_path.display()
                    )
                );
            }
            Ok(_) => panic!("a folder at the database path must fail startup"),
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn second_startup_on_one_data_folder_fails_and_keeps_the_running_job() {
        let root = temp_root("second-startup");
        let exe_dir = root.join("exe");
        std::fs::create_dir_all(&exe_dir).expect("exe dir");
        let data_dir = root.join("data");
        let cache_dir = root.join("cache");
        let first = open_startup_service(&data_dir, &cache_dir, exe_dir.clone())
            .expect("the first start opens");
        // The first window has one job in flight. A second start must
        // leave that job in its state. It must not run recovery on it.
        let db_path = data_dir.join("melomae.db");
        let job_id = {
            let store = melomae_core::store::Store::open(&db_path).expect("the store opens");
            let id = store
                .insert_job("/music/a.wav", true)
                .expect("the job inserts");
            store
                .transition_job(id, melomae_core::store::JobState::Restoring)
                .expect("the job starts restoring");
            id
        };
        let second = open_startup_service(&data_dir, &cache_dir, exe_dir);
        match second {
            Err((kind, path)) => {
                assert_eq!(kind, StartupFailureKind::DatabaseInUse);
                assert_eq!(path, db_path);
            }
            Ok(_) => panic!("a second start on the same data folder must fail"),
        }
        let store = melomae_core::store::Store::open(&db_path).expect("the store opens again");
        assert_eq!(
            store.job(job_id).expect("the job reads").state,
            melomae_core::store::JobState::Restoring,
            "the second start leaves the running job alone"
        );
        drop(first);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_folder_at_the_instance_lock_path_does_not_block_startup() {
        let root = temp_root("lock-folder");
        let exe_dir = root.join("exe");
        std::fs::create_dir_all(&exe_dir).expect("exe dir");
        let data_dir = root.join("data");
        std::fs::create_dir_all(data_dir.join("instance.lock")).expect("lock folder");
        let service = open_startup_service(&data_dir, &root.join("cache"), exe_dir)
            .expect("a lock file that cannot open must not stop the start");
        assert!(
            data_dir.join("melomae.db").is_file(),
            "the start opens the store as it did before the lock existed"
        );
        drop(service);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_read_only_instance_lock_file_does_not_block_startup() {
        let root = temp_root("lock-readonly");
        let exe_dir = root.join("exe");
        std::fs::create_dir_all(&exe_dir).expect("exe dir");
        let data_dir = root.join("data");
        std::fs::create_dir_all(&data_dir).expect("data dir");
        let lock_path = data_dir.join("instance.lock");
        std::fs::write(&lock_path, b"").expect("lock file");
        let original = std::fs::metadata(&lock_path)
            .expect("lock metadata")
            .permissions();
        let mut read_only = original.clone();
        read_only.set_readonly(true);
        std::fs::set_permissions(&lock_path, read_only).expect("lock read-only set");
        let result = open_startup_service(&data_dir, &root.join("cache"), exe_dir);
        std::fs::set_permissions(&lock_path, original).expect("lock read-only cleared");
        let service = result.expect("a read-only lock file must not stop the start");
        assert!(
            data_dir.join("melomae.db").is_file(),
            "the start opens the store as it did before the lock existed"
        );
        drop(service);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn instance_lock_decision_is_free_on_an_empty_folder() {
        let root = temp_root("lock-decision-free");
        let data_dir = root.join("data");
        let held = match decide_instance_lock(&data_dir, Duration::ZERO) {
            InstanceLockDecision::Free(file) => file,
            _ => panic!("an empty data folder must give a free lock"),
        };
        // The taken lock then reads as held for a zero wait.
        match decide_instance_lock(&data_dir, Duration::ZERO) {
            InstanceLockDecision::StillHeld => {}
            _ => panic!("a folder whose lock this process holds must read still held"),
        }
        drop(held);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn instance_lock_decision_is_still_held_after_the_wait() {
        let root = temp_root("lock-decision-held");
        let data_dir = root.join("data");
        let held = match decide_instance_lock(&data_dir, Duration::ZERO) {
            InstanceLockDecision::Free(file) => file,
            _ => panic!("the first decision must take the lock"),
        };
        match decide_instance_lock(&data_dir, Duration::from_millis(200)) {
            InstanceLockDecision::StillHeld => {}
            _ => panic!("a held lock must stay held after the wait"),
        }
        drop(held);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn instance_lock_decision_is_error_for_a_folder_at_the_lock_path() {
        let root = temp_root("lock-decision-folder");
        let data_dir = root.join("data");
        std::fs::create_dir_all(data_dir.join("instance.lock")).expect("lock folder");
        match decide_instance_lock(&data_dir, Duration::ZERO) {
            InstanceLockDecision::Error => {}
            _ => panic!("a folder at the lock path must give the error result"),
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn instance_lock_decision_is_error_for_a_read_only_lock_file() {
        let root = temp_root("lock-decision-readonly");
        let data_dir = root.join("data");
        std::fs::create_dir_all(&data_dir).expect("data dir");
        let lock_path = data_dir.join("instance.lock");
        std::fs::write(&lock_path, b"").expect("lock file");
        let original = std::fs::metadata(&lock_path)
            .expect("lock metadata")
            .permissions();
        let mut read_only = original.clone();
        read_only.set_readonly(true);
        std::fs::set_permissions(&lock_path, read_only).expect("lock read-only set");
        let decision = decide_instance_lock(&data_dir, Duration::ZERO);
        std::fs::set_permissions(&lock_path, original).expect("lock read-only cleared");
        match decision {
            InstanceLockDecision::Error => {}
            _ => panic!("a read-only lock file must give the error result"),
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Holder process for `instance_lock_became_free_when_the_holder_process_ends`.
    /// A normal test run carries no lock environment and returns at once.
    /// The parent test runs this test alone in a child process. The child
    /// takes the lock, writes the ready marker, and waits for the release
    /// marker. It then drops the lock and ends.
    #[test]
    fn instance_lock_holder_child() {
        let Ok(dir_text) = std::env::var("MELOMAE_TEST_LOCK_DIR") else {
            return;
        };
        let ready = std::env::var("MELOMAE_TEST_LOCK_READY").expect("ready marker path");
        let release = std::env::var("MELOMAE_TEST_LOCK_RELEASE").expect("release marker path");
        let dir = PathBuf::from(dir_text);
        let held = match decide_instance_lock(&dir, Duration::ZERO) {
            InstanceLockDecision::Free(file) => file,
            _ => panic!("the holder child must take the lock"),
        };
        std::fs::write(&ready, "").expect("ready marker");
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        while !std::path::Path::new(&release).exists() {
            assert!(
                std::time::Instant::now() < deadline,
                "the parent never released the holder"
            );
            std::thread::sleep(Duration::from_millis(25));
        }
        drop(held);
    }

    #[test]
    fn instance_lock_became_free_when_the_holder_process_ends() {
        let root = temp_root("lock-became-free");
        let data_dir = root.join("data");
        std::fs::create_dir_all(&data_dir).expect("data dir");
        let ready = root.join("ready");
        let release = root.join("release");
        let exe = std::env::current_exe().expect("test exe");
        let mut child = std::process::Command::new(exe)
            .args([
                "--exact",
                "tests::instance_lock_holder_child",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("MELOMAE_TEST_LOCK_DIR", &data_dir)
            .env("MELOMAE_TEST_LOCK_READY", &ready)
            .env("MELOMAE_TEST_LOCK_RELEASE", &release)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("the holder child starts");
        let ready_deadline = std::time::Instant::now() + Duration::from_secs(20);
        while !ready.exists() {
            assert!(
                std::time::Instant::now() < ready_deadline,
                "the holder child never took the lock"
            );
            std::thread::sleep(Duration::from_millis(25));
        }
        let release_path = release.clone();
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            let _ = std::fs::write(&release_path, "");
        });
        let decision = decide_instance_lock(&data_dir, Duration::from_secs(10));
        releaser.join().expect("releaser thread");
        match decision {
            InstanceLockDecision::BecameFree(_) => {}
            _ => panic!("a lock freed by the exiting holder must read became free"),
        }
        let status = child.wait().expect("the holder child ends");
        assert!(status.success(), "the holder child exits clean: {status}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn startup_failure_names_a_file_at_a_folder_path_and_a_file_parent() {
        let root = temp_root("startup-f2");
        let exe_dir = root.join("exe");
        std::fs::create_dir_all(&exe_dir).expect("exe dir");

        let data_file = root.join("data-file");
        std::fs::write(&data_file, b"file").expect("data file");
        let result = open_startup_service(&data_file, &root.join("cache-ok"), exe_dir.clone());
        match result {
            Err((kind, path)) => {
                assert_eq!(path, data_file);
                let message = startup_failure_message(kind, &path);
                assert_eq!(
                    message,
                    format!(
                        "Melomae could not open its data folder at {} because a file has that name. Move or rename the file, then start again.",
                        data_file.display()
                    )
                );
            }
            Ok(_) => panic!("a file at the data folder path must fail startup"),
        }

        let cache_file = root.join("cache-file");
        std::fs::write(&cache_file, b"file").expect("cache file");
        let result = open_startup_service(&root.join("data-ok"), &cache_file, exe_dir.clone());
        match result {
            Err((kind, path)) => {
                assert_eq!(path, cache_file);
                let message = startup_failure_message(kind, &path);
                assert_eq!(
                    message,
                    format!(
                        "Melomae could not open its cache folder at {} because a file has that name. Move or rename the file, then start again.",
                        cache_file.display()
                    )
                );
            }
            Ok(_) => panic!("a file at the cache folder path must fail startup"),
        }

        let blocker = root.join("blocker");
        std::fs::write(&blocker, b"file").expect("blocking file");
        let blocked_data = blocker.join("data");
        let result = open_startup_service(&blocked_data, &root.join("cache-ok-2"), exe_dir.clone());
        match result {
            Err((kind, path)) => {
                assert_eq!(path, blocked_data);
                let message = startup_failure_message(kind, &path);
                assert_eq!(
                    message,
                    format!(
                        "Melomae could not open its data folder at {} because a file is at {}. Move or rename the file, then start again.",
                        blocked_data.display(),
                        blocker.display()
                    )
                );
            }
            Ok(_) => panic!("a file parent of the data folder must fail startup"),
        }

        let blocked_cache = blocker.join("cache");
        let result = open_startup_service(&root.join("data-ok-2"), &blocked_cache, exe_dir);
        match result {
            Err((kind, path)) => {
                assert_eq!(path, blocked_cache);
                let message = startup_failure_message(kind, &path);
                assert_eq!(
                    message,
                    format!(
                        "Melomae could not open its cache folder at {} because a file is at {}. Move or rename the file, then start again.",
                        blocked_cache.display(),
                        blocker.display()
                    )
                );
            }
            Ok(_) => panic!("a file parent of the cache folder must fail startup"),
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn startup_failure_message_prints_verbatim_paths_correctly() {
        let unc = std::path::Path::new(r"\\?\UNC\server\share\data");
        assert_eq!(
            startup_failure_message(StartupFailureKind::DataFolder, unc),
            r"Melomae could not open its data folder at \\server\share\data. Check that the folder exists and that Melomae can write to it, then start again."
        );
        let drive = std::path::Path::new(r"\\?\C:\x");
        assert_eq!(
            startup_failure_message(StartupFailureKind::DataFolder, drive),
            r"Melomae could not open its data folder at C:\x. Check that the folder exists and that Melomae can write to it, then start again."
        );
        let volume = std::path::Path::new(r"\\?\Volume{11111111-2222-3333-4444-555555555555}\x");
        assert_eq!(
            startup_failure_message(StartupFailureKind::DataFolder, volume),
            r"Melomae could not open its data folder at \\?\Volume{11111111-2222-3333-4444-555555555555}\x. Check that the folder exists and that Melomae can write to it, then start again."
        );
        for (path, file, shown_path, shown_file) in [
            (
                unc,
                PathBuf::from(r"\\?\UNC\server\share\blocker"),
                r"\\server\share\data",
                r"\\server\share\blocker",
            ),
            (
                drive,
                PathBuf::from(r"\\?\C:\blocker"),
                r"C:\x",
                r"C:\blocker",
            ),
            (
                volume,
                PathBuf::from(r"\\?\Volume{11111111-2222-3333-4444-555555555555}\blocker"),
                r"\\?\Volume{11111111-2222-3333-4444-555555555555}\x",
                r"\\?\Volume{11111111-2222-3333-4444-555555555555}\blocker",
            ),
        ] {
            assert_eq!(
                startup_failure_message(StartupFailureKind::DataFolderBlockedByFile(file), path),
                format!(
                    "Melomae could not open its data folder at {shown_path} because a file is at {shown_file}. Move or rename the file, then start again."
                )
            );
        }
    }

    #[test]
    fn startup_failure_damaged_message_says_to_keep_the_moved_file() {
        let path = std::path::Path::new("D:/Users/Ada/AppData/Roaming/Melomae/melomae.db");
        assert_eq!(
            startup_failure_message(StartupFailureKind::DamagedDatabase, path),
            "Melomae could not open the database at D:/Users/Ada/AppData/Roaming/Melomae/melomae.db because the file is damaged. Restore it from a backup, or move the damaged file aside, keep it, and start again."
        );
    }

    #[test]
    fn startup_failure_keeps_each_database_file_byte_for_byte_same() {
        let root = temp_root("startup-bytes");
        let exe_dir = root.join("exe");
        std::fs::create_dir_all(&exe_dir).expect("exe dir");

        let damaged_data = root.join("damaged-data");
        let damaged_cache = root.join("damaged-cache");
        std::fs::create_dir_all(&damaged_data).expect("damaged data dir");
        let damaged_db = damaged_data.join("melomae.db");
        std::fs::write(&damaged_db, b"not a sqlite database").expect("damaged db writes");
        let damaged_before = std::fs::read(&damaged_db).expect("damaged db reads");
        let result = open_startup_service(&damaged_data, &damaged_cache, exe_dir.clone());
        assert!(matches!(
            result,
            Err((StartupFailureKind::DamagedDatabase, ref path)) if path == &damaged_db
        ));
        assert_eq!(
            std::fs::read(&damaged_db).expect("damaged db reads after"),
            damaged_before
        );

        let newer_data = root.join("newer-data");
        let newer_cache = root.join("newer-cache");
        std::fs::create_dir_all(&newer_data).expect("newer data dir");
        let newer_db = newer_data.join("melomae.db");
        drop(melomae_core::store::Store::open(&newer_db).expect("newer store opens"));
        {
            let connection = rusqlite::Connection::open(&newer_db).expect("raw connection opens");
            connection
                .execute_batch("PRAGMA user_version = 11;")
                .expect("newer version writes");
        }
        let newer_before = std::fs::read(&newer_db).expect("newer db reads");
        let result = open_startup_service(&newer_data, &newer_cache, exe_dir.clone());
        assert!(matches!(
            result,
            Err((StartupFailureKind::NewerDatabase, ref path)) if path == &newer_db
        ));
        assert_eq!(
            std::fs::read(&newer_db).expect("newer db reads after"),
            newer_before
        );

        let file_in_place = root.join("not-a-folder");
        std::fs::write(&file_in_place, b"file").expect("blocking file writes");
        let result = open_startup_service(&file_in_place, &root.join("cache-ok"), exe_dir.clone());
        assert!(matches!(
            result,
            Err((StartupFailureKind::DataFolderIsFile, ref path)) if path == &file_in_place
        ));
        let result = open_startup_service(&root.join("data-ok"), &file_in_place, exe_dir);
        assert!(matches!(
            result,
            Err((StartupFailureKind::CacheFolderIsFile, ref path)) if path == &file_in_place
        ));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn theme_system_startup_canvas_query_is_windows_only() {
        let called = std::sync::atomic::AtomicBool::new(false);
        let canvas = startup_system_canvas_for(false, || {
            called.store(true, Ordering::SeqCst);
            true
        });
        assert_eq!(canvas, None);
        assert!(!called.load(Ordering::SeqCst));
        assert_eq!(startup_system_canvas_for(true, || true), Some(true));
        assert_eq!(startup_system_canvas_for(true, || false), Some(false));
    }

    #[test]
    fn theme_save_without_a_theme_does_not_apply_one() {
        let _guard = THEME_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let root = temp_root("theme-save-without-theme");
        let exe_dir = root.join("exe");
        std::fs::create_dir_all(&exe_dir).expect("exe dir");
        let service = BridgeService::new(root.join("melomae.db"), exe_dir, root.join("cache"))
            .expect("service opens");
        service
            .set_settings_patch(&theme_patch(Some(ThemeSetting::Dark)))
            .expect("stored theme writes");
        set_shown_theme(ThemeSetting::System);
        let mut applied = Vec::new();
        write_settings_patch(
            &service,
            &SettingsPatch {
                output_format: Some(bridge::OutputFormatView::Mp3),
                ..theme_patch(None)
            },
            |theme| applied.push(theme),
        )
        .expect("save succeeds");
        assert!(
            applied.is_empty(),
            "a save without a theme must not apply a theme"
        );
        assert_eq!(shown_theme(), ThemeSetting::System);
        drop(service);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn theme_concurrent_saves_keep_stored_and_shown_equal() {
        let _guard = THEME_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let root = temp_root("theme-concurrent-saves");
        let exe_dir = root.join("exe");
        std::fs::create_dir_all(&exe_dir).expect("exe dir");
        let service = Arc::new(
            BridgeService::new(root.join("melomae.db"), exe_dir, root.join("cache"))
                .expect("service opens"),
        );
        let mut rng: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut next_rand = move || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng
        };
        let themes = [
            ThemeSetting::Dark,
            ThemeSetting::Light,
            ThemeSetting::System,
        ];
        let delays = [0_u64, 1, 2, 5, 10];
        for iteration in 0..60 {
            service
                .set_settings_patch(&theme_patch(Some(ThemeSetting::System)))
                .expect("reset stored theme");
            set_shown_theme(ThemeSetting::System);
            let count = if iteration % 2 == 0 { 2 } else { 3 };
            let mut patches = Vec::with_capacity(count);
            let first = themes[(next_rand() % themes.len() as u64) as usize];
            patches.push(theme_patch(Some(first)));
            for _ in 1..count {
                let choice = next_rand() % 5;
                let patch = match choice {
                    0 => theme_patch(Some(ThemeSetting::Dark)),
                    1 => theme_patch(Some(ThemeSetting::Light)),
                    2 => theme_patch(Some(ThemeSetting::System)),
                    3 => SettingsPatch {
                        output_format: Some(bridge::OutputFormatView::Mp3),
                        ..theme_patch(None)
                    },
                    _ => SettingsPatch {
                        volume_matching: Some(false),
                        ..theme_patch(None)
                    },
                };
                patches.push(patch);
            }
            let last_applied = Arc::new(std::sync::Mutex::new(ThemeSetting::System));
            let barrier = Arc::new(std::sync::Barrier::new(count));
            let mut handles = Vec::with_capacity(count);
            for patch in patches {
                let service = service.clone();
                let barrier = barrier.clone();
                let last_applied = last_applied.clone();
                let start_delay = delays[(next_rand() % delays.len() as u64) as usize];
                let view_delay = delays[(next_rand() % delays.len() as u64) as usize];
                let apply_delay = delays[(next_rand() % delays.len() as u64) as usize];
                handles.push(std::thread::spawn(move || {
                    barrier.wait();
                    std::thread::sleep(Duration::from_millis(start_delay));
                    apply_settings_save(
                        patch.theme,
                        || {
                            let view = service.set_settings_patch(&patch)?;
                            std::thread::sleep(Duration::from_millis(view_delay));
                            Ok(view)
                        },
                        |theme| {
                            std::thread::sleep(Duration::from_millis(apply_delay));
                            *last_applied.lock().expect("applied lock") = theme;
                        },
                    )
                    .expect("save succeeds");
                }));
            }
            for handle in handles {
                handle.join().expect("save thread joins");
            }
            let stored = service.get_settings().expect("settings read").theme;
            let shown = shown_theme();
            let applied = *last_applied.lock().expect("applied lock");
            assert_eq!(
                stored, shown,
                "iteration {iteration}: stored theme and shown theme differ"
            );
            assert_eq!(
                stored, applied,
                "iteration {iteration}: stored theme and last applied theme differ"
            );
        }
        drop(service);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn theme_startup_with_50000_jobs_time_to_show() {
        let _guard = THEME_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let root = temp_root("theme-startup-50k");
        let exe_dir = root.join("exe");
        std::fs::create_dir_all(&exe_dir).expect("exe dir");
        {
            let store =
                melomae_core::store::Store::open(root.join("melomae.db")).expect("store opens");
            let items: Vec<(
                String,
                bool,
                Option<String>,
                Option<melomae_core::store::Verdict>,
            )> = (0..50_000)
                .map(|index| (format!("in-{index}.wav"), false, None, None))
                .collect();
            store.insert_jobs(&items).expect("50,000 jobs insert");
        }
        let app = tauri::test::mock_builder()
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .expect("mock app builds");
        let _webview = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        let started = std::time::Instant::now();
        let service = Arc::new(
            BridgeService::new(root.join("melomae.db"), exe_dir, root.join("cache"))
                .expect("service opens"),
        );
        start_main_window(
            || service.get_settings().map(|settings| settings.theme),
            |theme| show_main_window(app.handle(), theme),
        );
        let elapsed = started.elapsed();
        println!(
            "theme startup to show with 50000 jobs: {:.2} ms",
            elapsed.as_secs_f64() * 1000.0
        );
        assert!(
            elapsed < Duration::from_secs(10),
            "startup to show took {elapsed:?}"
        );
        drop(service);
        drop(app);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn theme_changed_event_updates_canvas_only_for_system() {
        assert_eq!(
            canvas_for_theme_event(ThemeSetting::System, true),
            Some(DARK_CANVAS)
        );
        assert_eq!(
            canvas_for_theme_event(ThemeSetting::System, false),
            Some(LIGHT_CANVAS)
        );
        assert_eq!(canvas_for_theme_event(ThemeSetting::Dark, false), None);
        assert_eq!(canvas_for_theme_event(ThemeSetting::Light, true), None);
    }

    #[test]
    fn theme_save_applies_only_when_the_choice_changes() {
        let mut applied = Vec::new();
        apply_theme_change(ThemeSetting::Dark, ThemeSetting::Dark, |theme| {
            applied.push(theme);
        });
        assert!(applied.is_empty(), "the same theme must not apply again");
        apply_theme_change(ThemeSetting::Dark, ThemeSetting::Light, |theme| {
            applied.push(theme);
        });
        assert_eq!(applied, vec![ThemeSetting::Light]);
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
