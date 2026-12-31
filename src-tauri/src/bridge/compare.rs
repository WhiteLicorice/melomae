//! Compare player commands (tickets 23 and 42, Rust part).
//!
//! The page opens a compare by a job ID or a history ID. It never sends
//! a path. The backend reads both paths and the recorded input hash
//! from the store. One session runs at a time. A new open ends the old
//! session. A close frees the buffers and the audio device.
//!
//! The load runs on its own thread and reports each stage on the
//! channel the page passed to the open command. A cancel and a new
//! open share one generation counter, so a stale load never replaces
//! a newer session. A ticker thread sends the state about ten times
//! per second while the position changes and stays quiet while
//! nothing changes.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use melomae_core::decode::TARGET_SAMPLE_RATE;
use melomae_core::playback::{
    DeviceError, DeviceInfo, LoadError, LoadRequest, LoadStage, Session, VersionId,
};
use melomae_core::store::{HistoryResult, JobState};
use serde::{Deserialize, Serialize};

use super::history::history_encode_only;
use super::types::{CommandError, ErrorCode, SettingsPatch};
use super::{display_path, BridgeService};

/// What the page names to open a compare. The page sends an ID only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum CompareSource {
    /// A job row ID. The job must have finished with a restore.
    Job {
        /// The job row ID.
        job_id: i64,
    },
    /// A history row ID.
    History {
        /// The history row ID.
        history_id: i64,
    },
}

/// One version of a compare pair. A is the input. B is the restored output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum CompareVersion {
    /// The decoded input file.
    A,
    /// The restored output file.
    B,
}

impl From<VersionId> for CompareVersion {
    fn from(version: VersionId) -> Self {
        match version {
            VersionId::A => CompareVersion::A,
            VersionId::B => CompareVersion::B,
        }
    }
}

impl From<CompareVersion> for VersionId {
    fn from(version: CompareVersion) -> Self {
        match version {
            CompareVersion::A => VersionId::A,
            CompareVersion::B => VersionId::B,
        }
    }
}

/// One stage of a compare load, in the order the load runs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum CompareLoadStage {
    /// Existence, hash, and header budget checks.
    CheckingFiles,
    /// Decode the input file.
    DecodingInput,
    /// Decode the output file.
    DecodingOutput,
    /// Measure the integrated loudness of both versions.
    MeasuringLoudness,
}

impl From<LoadStage> for CompareLoadStage {
    fn from(stage: LoadStage) -> Self {
        match stage {
            LoadStage::CheckingFiles => CompareLoadStage::CheckingFiles,
            LoadStage::DecodingInput => CompareLoadStage::DecodingInput,
            LoadStage::DecodingOutput => CompareLoadStage::DecodingOutput,
            LoadStage::MeasuringLoudness => CompareLoadStage::MeasuringLoudness,
        }
    }
}

/// The state of the output sound device of a compare session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum CompareDeviceState {
    /// A stream plays on the current default device.
    Ready,
    /// No stream is open. The session opened without sound or the
    /// last open of the device failed before any stream ran.
    Unavailable,
    /// The device went away or its stream failed. A play command
    /// tries the current default device again.
    Error,
}

/// The output sound device a compare session plays on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct CompareDeviceView {
    /// The device state.
    pub state: CompareDeviceState,
    /// The device sample rate in hertz, when a stream is open.
    pub sample_rate_hz: Option<u32>,
    /// The device channel count, when a stream is open.
    pub channels: Option<u16>,
    /// The device sample format name, when a stream is open.
    pub sample_format: Option<String>,
}

/// The full state of a compare session, as the page reads it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct CompareStateView {
    /// The session ID. It rises with every open in one process.
    pub session_id: i64,
    /// Whether playback runs.
    pub playing: bool,
    /// Whether playback reached the end of the longer version.
    pub ended: bool,
    /// The position on the common timeline, in milliseconds.
    pub position_ms: i64,
    /// The session length, in milliseconds. It is the longer version.
    pub length_ms: i64,
    /// The selected version.
    pub version: CompareVersion,
    /// Whether volume matching is on.
    pub volume_matching: bool,
    /// The gain the player applies to version A, in decibels. The
    /// louder version carries the negative offset while matching is
    /// on. Both values are zero while matching is off.
    pub gain_a_db: f64,
    /// The gain the player applies to version B, in decibels.
    pub gain_b_db: f64,
    /// The integrated loudness of version A in LUFS, when measured.
    pub loudness_a_db: Option<f64>,
    /// The integrated loudness of version B in LUFS, when measured.
    pub loudness_b_db: Option<f64>,
    /// The output sound device state.
    pub device: CompareDeviceView,
}

/// The acknowledgement of a compare open. The load runs on its own
/// thread. Its stages and its result arrive as events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct CompareOpenAck {
    /// The session ID of the new session.
    pub session_id: i64,
}

/// Why a compare session ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum CompareClosedReason {
    /// A new open replaced the session.
    Replaced,
    /// The page closed the session.
    Closed,
}

/// One compare event. The `kind` tag picks the variant.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, specta::Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum CompareEvent {
    /// One load stage. Stages arrive in load order.
    #[serde(rename_all = "camelCase")]
    Loading {
        /// The session ID of the loading session.
        session_id: i64,
        /// The stage that started.
        stage: CompareLoadStage,
    },
    /// The state after the load, after each command, and about ten
    /// times per second while the position changes during playback.
    #[serde(rename_all = "camelCase")]
    State {
        /// The full session state.
        state: CompareStateView,
    },
    /// The load or the device open failed. No session stays open.
    #[serde(rename_all = "camelCase")]
    Failed {
        /// The session ID that failed.
        session_id: i64,
        /// The typed command error with a short user message.
        error: CommandError,
    },
    /// The session ended. The page receives this on the channel of
    /// the session it replaced or closed.
    #[serde(rename_all = "camelCase")]
    Closed {
        /// The session ID that ended.
        session_id: i64,
        /// Why the session ended.
        reason: CompareClosedReason,
    },
}

/// Receives compare events. Production wraps a Tauri Channel. Tests collect.
pub trait CompareSink: Send + Sync {
    /// Send one event. Returns `true` while the sink stays open.
    fn send(&self, event: CompareEvent) -> bool;
}

/// A sink that collects compare events for tests.
#[derive(Debug, Default)]
pub struct CollectCompareSink {
    events: Mutex<Vec<CompareEvent>>,
}

impl CollectCompareSink {
    /// Every collected event in arrival order.
    pub fn events(&self) -> Vec<CompareEvent> {
        self.events
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Drop every collected event.
    pub fn clear(&self) {
        self.events
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
    }
}

impl CompareSink for CollectCompareSink {
    fn send(&self, event: CompareEvent) -> bool {
        self.events
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(event);
        true
    }
}

/// Opens or reopens the output device of one session. The boolean
/// asks for a reconnect on the current default device. Production
/// calls the session methods. Tests install a fake or a null sink.
pub(crate) type CompareAttachSeam =
    Arc<dyn Fn(&mut Session, bool) -> Result<DeviceInfo, DeviceError> + Send + Sync>;

/// Runs one compare load. Production calls the session load. Tests
/// install a blocking load or a small budget load.
pub(crate) type CompareLoadSeam = Arc<
    dyn Fn(&LoadRequest, &AtomicBool, &dyn Fn(LoadStage)) -> Result<Session, LoadError>
        + Send
        + Sync,
>;

/// The open compare session and its event sink.
pub(crate) struct CompareSlot {
    pub(crate) session_id: i64,
    pub(crate) session: Session,
    pub(crate) sink: Arc<dyn CompareSink>,
    pub(crate) device_state: CompareDeviceState,
    pub(crate) device_info: Option<DeviceInfo>,
}

/// One load that has not installed its session yet. The pending
/// entry names the channel the load events go to. An attach during
/// the load swaps this sink, so the load thread never keeps the
/// channel of the page that opened it.
pub(crate) struct PendingLoad {
    pub(crate) session_id: i64,
    pub(crate) sink: Arc<dyn CompareSink>,
    pub(crate) stage: Option<LoadStage>,
    pub(crate) volume_matching: bool,
}

/// The compare state one bridge service owns. One session at a time.
pub struct CompareShared {
    pub(crate) slot: Mutex<Option<CompareSlot>>,
    pub(crate) pending: Mutex<Option<PendingLoad>>,
    pub(crate) generation: AtomicI64,
    pub(crate) load_cancel: Mutex<Arc<AtomicBool>>,
    pub(crate) last_sent: Mutex<Option<StateKey>>,
    attach_seam: Mutex<Option<CompareAttachSeam>>,
    load_seam: Mutex<Option<CompareLoadSeam>>,
}

/// The parts of one state view the event dedup compares. The ticker
/// sends a state only when its key differs from the last sent key.
pub(crate) type StateKey = (
    i64,
    bool,
    bool,
    i64,
    CompareVersion,
    bool,
    CompareDeviceState,
    Option<u32>,
    Option<u16>,
    Option<String>,
);

impl CompareShared {
    /// A shared compare state with no session.
    pub fn new() -> Self {
        Self {
            slot: Mutex::new(None),
            pending: Mutex::new(None),
            generation: AtomicI64::new(0),
            load_cancel: Mutex::new(Arc::new(AtomicBool::new(false))),
            last_sent: Mutex::new(None),
            attach_seam: Mutex::new(None),
            load_seam: Mutex::new(None),
        }
    }

    pub(crate) fn is_current(&self, session_id: i64) -> bool {
        self.generation.load(Ordering::SeqCst) == session_id
    }

    /// The current sink of one generation, from the slot or from
    /// the pending load. Senders resolve the sink at send time, so
    /// an attach retargets every later event, stages included.
    pub(crate) fn resolve_sink(&self, session_id: i64) -> Option<Arc<dyn CompareSink>> {
        {
            let slot = self
                .slot
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(slot) = slot.as_ref().filter(|slot| slot.session_id == session_id) {
                return Some(slot.sink.clone());
            }
        }
        let pending = self
            .pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        pending
            .as_ref()
            .filter(|pending| pending.session_id == session_id)
            .map(|pending| pending.sink.clone())
    }

    /// Record the current load stage and return the sink it goes to.
    pub(crate) fn record_stage(
        &self,
        session_id: i64,
        stage: LoadStage,
    ) -> Option<Arc<dyn CompareSink>> {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match pending
            .as_mut()
            .filter(|pending| pending.session_id == session_id)
        {
            Some(pending) => {
                pending.stage = Some(stage);
                Some(pending.sink.clone())
            }
            None => None,
        }
    }

    /// Drop the pending load of one generation, when it is current.
    pub(crate) fn clear_pending(&self, session_id: i64) {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if pending
            .as_ref()
            .is_some_and(|pending| pending.session_id == session_id)
        {
            *pending = None;
        }
    }

    /// Take the pending load, when one waits. The caller sends its
    /// last event on the sink it held.
    pub(crate) fn take_pending(&self) -> Option<PendingLoad> {
        self.pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
    }

    pub(crate) fn attach(
        &self,
        session: &mut Session,
        reconnect: bool,
    ) -> Result<DeviceInfo, DeviceError> {
        let seam = self
            .attach_seam
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        match seam {
            Some(seam) => seam(session, reconnect),
            None if reconnect => session.reconnect_device(),
            None => session.attach_device(),
        }
    }

    pub(crate) fn load(
        &self,
        request: &LoadRequest,
        cancel: &AtomicBool,
        on_stage: &dyn Fn(LoadStage),
    ) -> Result<Session, LoadError> {
        let seam = self
            .load_seam
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        match seam {
            Some(seam) => seam(request, cancel, on_stage),
            None => Session::load(request, cancel, on_stage),
        }
    }
}

impl Default for CompareShared {
    fn default() -> Self {
        Self::new()
    }
}

/// Why a compare pair has no playable pair, from file existence and
/// the stored row only. The order of the checks is the order of the
/// variants in [`compare_block`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AvailabilityBlock {
    /// The row holds no restored version.
    NotRestored,
    /// The job only encoded the file.
    EncodeOnly,
    /// The row holds no output path, or the output file is gone.
    OutputMissing,
    /// The input file is gone.
    InputMissing,
}

/// The block of one pair, or `None` when the cheap check passes. The
/// check reads file existence only. It reads no hash and no header,
/// so a pair can pass here and still fail the load.
pub(crate) fn compare_block(
    input_path: &Path,
    output_path: Option<&Path>,
    restored: bool,
    encode_only: bool,
) -> Option<AvailabilityBlock> {
    if !restored {
        return Some(AvailabilityBlock::NotRestored);
    }
    if encode_only {
        return Some(AvailabilityBlock::EncodeOnly);
    }
    let Some(output_path) = output_path else {
        return Some(AvailabilityBlock::OutputMissing);
    };
    if !input_path.is_file() {
        return Some(AvailabilityBlock::InputMissing);
    }
    if !output_path.is_file() {
        return Some(AvailabilityBlock::OutputMissing);
    }
    None
}

/// One resolved compare pair from the store.
pub(crate) struct ResolvedCompare {
    pub(crate) input_path: PathBuf,
    pub(crate) output_path: PathBuf,
    pub(crate) expected_input_sha256: Option<String>,
}

fn no_session() -> CommandError {
    CommandError::new(ErrorCode::CompareNoSession, "no compare session is open")
}

/// Frames to milliseconds on the 44.1 kHz timeline.
fn frames_to_ms(frames: u64) -> i64 {
    let ms = (u128::from(frames) * 1000) / u128::from(TARGET_SAMPLE_RATE);
    i64::try_from(ms).unwrap_or(i64::MAX)
}

/// Milliseconds to frames, clamped at zero.
fn ms_to_frames(ms: i64) -> u64 {
    if ms <= 0 {
        return 0;
    }
    let frames = (i128::from(ms) * i128::from(TARGET_SAMPLE_RATE)) / 1000;
    u64::try_from(frames).unwrap_or(u64::MAX)
}

/// A signed millisecond step to signed frames.
fn ms_delta_to_frames(delta_ms: i64) -> i64 {
    let frames = (i128::from(delta_ms) * i128::from(TARGET_SAMPLE_RATE)) / 1000;
    frames.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
}

/// The dedup key of one state view.
fn state_key(view: &CompareStateView) -> StateKey {
    (
        view.session_id,
        view.playing,
        view.ended,
        view.position_ms,
        view.version,
        view.volume_matching,
        view.device.state,
        view.device.sample_rate_hz,
        view.device.channels,
        view.device.sample_format.clone(),
    )
}

/// Build the page state of one session. The core device error flag
/// wins over the state the bridge last saw from an attach.
fn state_view(
    session_id: i64,
    session: &Session,
    device_state: CompareDeviceState,
    device_info: Option<&DeviceInfo>,
) -> CompareStateView {
    let state = session.state();
    let device_state = if state.device_error {
        CompareDeviceState::Error
    } else {
        device_state
    };
    let (gain_a_db, gain_b_db) = if state.volume_matching {
        match (state.loudness_a_db, state.loudness_b_db) {
            (Some(a), Some(b)) => {
                let diff = (a - b).abs();
                if a >= b {
                    (-diff, 0.0)
                } else {
                    (0.0, -diff)
                }
            }
            _ => (0.0, 0.0),
        }
    } else {
        (0.0, 0.0)
    };
    // No stream counts as open outside the ready state. The three
    // stream fields stay null there, and playback reads as stopped
    // when the device is gone, even though the core keeps its
    // playing bit until the next command.
    let stream_open = device_state == CompareDeviceState::Ready;
    let (sample_rate_hz, channels, sample_format) = match device_info {
        Some(info) if stream_open => (
            Some(info.sample_rate),
            Some(info.channels),
            Some(info.sample_format.clone()),
        ),
        _ => (None, None, None),
    };
    CompareStateView {
        session_id,
        playing: state.playing && stream_open,
        ended: state.ended,
        position_ms: frames_to_ms(state.position_frames),
        length_ms: frames_to_ms(state.length_frames),
        version: state.active_version.into(),
        volume_matching: state.volume_matching,
        gain_a_db,
        gain_b_db,
        loudness_a_db: state.loudness_a_db,
        loudness_b_db: state.loudness_b_db,
        device: CompareDeviceView {
            state: device_state,
            sample_rate_hz,
            channels,
            sample_format,
        },
    }
}

/// Map one load failure to its typed command error. The too-long
/// message names the longest compare this budget holds, computed at
/// 44.1 kHz stereo f32, the basis of ticket 23.
fn load_error_to_command(error: LoadError) -> CommandError {
    match error {
        LoadError::InputMissing { path } => CommandError::new(
            ErrorCode::CompareInputMissing,
            format!("input file missing: {}", display_path(&path)),
        ),
        LoadError::OutputMissing { path } => CommandError::new(
            ErrorCode::CompareOutputMissing,
            format!("output file missing: {}", display_path(&path)),
        ),
        LoadError::InputChanged {
            path,
            expected,
            actual,
        } => CommandError::new(
            ErrorCode::CompareInputChanged,
            format!(
                "input file changed: {} (expected {expected}, found {actual})",
                display_path(&path)
            ),
        ),
        LoadError::TooLong {
            path: _,
            estimated_bytes,
            budget_bytes,
        } => {
            let mut error = CommandError::new(
                ErrorCode::CompareTooLong,
                format!(
                    "compare pair too long: {estimated_bytes} bytes over a {budget_bytes} byte budget"
                ),
            );
            let minutes = budget_bytes / (u64::from(TARGET_SAMPLE_RATE) * 2 * 4 * 60);
            error.message = if minutes >= 1 {
                format!(
                    "That recording is too long to compare here. The longest compare is about {minutes} minutes."
                )
            } else {
                "That recording is too long to compare here. The longest compare is less than one minute."
                    .to_string()
            };
            error
        }
        LoadError::DecodeFailed { path, reason } => CommandError::new(
            ErrorCode::CompareDecodeFailed,
            format!("decode failed for {}: {reason}", display_path(&path)),
        ),
        LoadError::Cancelled { stage } => {
            CommandError::new(ErrorCode::Cancelled, format!("load cancelled at {stage:?}"))
        }
        LoadError::InvalidRequest { reason } => CommandError::new(ErrorCode::Internal, reason),
    }
}

/// Map one device failure to its typed command error.
fn device_error_to_command(error: DeviceError) -> CommandError {
    CommandError::new(ErrorCode::CompareNoDevice, error.to_string())
}

/// The typed error of one cheap availability block.
fn block_error(block: AvailabilityBlock, input_path: &Path, output_path: &Path) -> CommandError {
    match block {
        AvailabilityBlock::InputMissing => CommandError::new(
            ErrorCode::CompareInputMissing,
            format!("input file missing: {}", display_path(input_path)),
        ),
        AvailabilityBlock::OutputMissing => CommandError::new(
            ErrorCode::CompareOutputMissing,
            format!("output file missing: {}", display_path(output_path)),
        ),
        AvailabilityBlock::EncodeOnly => CommandError::new(
            ErrorCode::CompareEncodeOnly,
            "the job only encoded its file",
        ),
        AvailabilityBlock::NotRestored => CommandError::new(
            ErrorCode::CompareNotRestored,
            "the row holds no restored version",
        ),
    }
}

/// Resolve one compare source from the store. The cheap checks fail
/// here. A job that has not finished and a row that is not a
/// restored ending fail before the file checks.
fn resolve_compare_source(
    service: &BridgeService,
    source: CompareSource,
) -> Result<ResolvedCompare, CommandError> {
    match source {
        CompareSource::Job { job_id } => {
            let job = service.store_retry(|store| store.job(job_id))?;
            if job.state != JobState::Done {
                return Err(CommandError::new(
                    ErrorCode::CompareNotFinished,
                    format!("job {job_id} is in state {}", job.state),
                ));
            }
            if !job.restore_enabled {
                return Err(CommandError::new(
                    ErrorCode::CompareEncodeOnly,
                    format!("job {job_id} only encoded its file"),
                ));
            }
            let output_text = job.output_path.clone().ok_or_else(|| {
                CommandError::new(
                    ErrorCode::CompareOutputMissing,
                    format!("job {job_id} has no output path in the store"),
                )
            })?;
            let input_path = PathBuf::from(&job.input_path);
            let output_path = PathBuf::from(&output_text);
            if let Some(block) = compare_block(&input_path, Some(&output_path), true, false) {
                return Err(block_error(block, &input_path, &output_path));
            }
            Ok(ResolvedCompare {
                input_path,
                output_path,
                expected_input_sha256: job.input_sha256.clone(),
            })
        }
        CompareSource::History { history_id } => {
            let entry = service
                .store_retry(|store| store.history_entry(history_id))?
                .ok_or_else(|| {
                    CommandError::new(
                        ErrorCode::HistoryNotFound,
                        format!("no history row with id {history_id}"),
                    )
                })?;
            let row = entry.row;
            if row.result != HistoryResult::Restored {
                return Err(CommandError::new(
                    ErrorCode::CompareNotRestored,
                    format!("history row {history_id} is {}", row.result.as_str()),
                ));
            }
            if history_encode_only(&row) {
                return Err(CommandError::new(
                    ErrorCode::CompareEncodeOnly,
                    format!("history row {history_id} only encoded its file"),
                ));
            }
            let output_text = row.output_path.clone().ok_or_else(|| {
                CommandError::new(
                    ErrorCode::CompareOutputMissing,
                    format!("history row {history_id} has no output path in the store"),
                )
            })?;
            let input_path = PathBuf::from(&row.input_path);
            let output_path = PathBuf::from(&output_text);
            if let Some(block) = compare_block(&input_path, Some(&output_path), true, false) {
                return Err(block_error(block, &input_path, &output_path));
            }
            Ok(ResolvedCompare {
                input_path,
                output_path,
                expected_input_sha256: row.input_sha256.clone(),
            })
        }
    }
}

/// Send one state event. A forced send always goes out and records
/// its key. An unforced send goes out only when the key changed.
/// Returns `true` while the sink stays open.
fn send_state(shared: &CompareShared, view: &CompareStateView, force: bool) -> bool {
    let key = state_key(view);
    {
        let mut last = shared.last_sent.lock().unwrap_or_else(|p| p.into_inner());
        if !force && last.as_ref() == Some(&key) {
            return true;
        }
        *last = Some(key);
    }
    let sink = {
        let slot = shared.slot.lock().unwrap_or_else(|p| p.into_inner());
        slot.as_ref()
            .filter(|slot| slot.session_id == view.session_id)
            .map(|slot| slot.sink.clone())
    };
    match sink {
        Some(sink) => sink.send(CompareEvent::State {
            state: view.clone(),
        }),
        None => false,
    }
}

/// Drop the session of one generation, when it is still installed.
fn clear_slot(shared: &CompareShared, session_id: i64) {
    let mut slot = shared.slot.lock().unwrap_or_else(|p| p.into_inner());
    if slot
        .as_ref()
        .is_some_and(|slot| slot.session_id == session_id)
    {
        *slot = None;
    }
}

/// The current view of one generation, when it is installed.
fn snapshot_view(shared: &CompareShared, session_id: i64) -> Option<CompareStateView> {
    let slot = shared.slot.lock().unwrap_or_else(|p| p.into_inner());
    let slot = slot.as_ref()?;
    if slot.session_id != session_id {
        return None;
    }
    Some(state_view(
        slot.session_id,
        &slot.session,
        slot.device_state,
        slot.device_info.as_ref(),
    ))
}

/// Send the position about ten times per second while it changes.
/// The thread ends when the generation moves on, when the slot
/// empties, or when the sink closes. A closed sink frees the
/// session, so a page that went away holds no buffers.
fn spawn_ticker(shared: Arc<CompareShared>, session_id: i64) {
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_millis(100));
        if !shared.is_current(session_id) {
            break;
        }
        let Some(view) = snapshot_view(&shared, session_id) else {
            // The slot stands empty while a reconnect open runs with
            // the session taken out. The generation still matches,
            // so the ticker waits for the reinstall instead of dying.
            if shared.is_current(session_id) {
                continue;
            }
            break;
        };
        if !send_state(&shared, &view, false) {
            clear_slot(&shared, session_id);
            break;
        }
    });
}

/// Run one load off the main thread. A stale generation drops its
/// session without an event. A current failure sends one failed
/// event and leaves no session open. Every event resolves its sink
/// from the shared state at send time, so an attach during the load
/// retargets the stages, the end, and the failure alike.
fn run_load(
    shared: Arc<CompareShared>,
    session_id: i64,
    request: LoadRequest,
    cancel: Arc<AtomicBool>,
) {
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run_load_inner(shared.clone(), session_id, request, cancel);
    }));
    if let Err(panic) = outcome {
        let mut error = CommandError::new(ErrorCode::WorkerFailed, super::panic_detail(panic));
        error.message =
            "Melomae stopped unexpectedly while loading the compare. Open the compare again."
                .to_string();
        let sink = shared.resolve_sink(session_id);
        shared.clear_pending(session_id);
        clear_slot(&shared, session_id);
        if shared.is_current(session_id) {
            if let Some(sink) = sink {
                let _ = sink.send(CompareEvent::Failed { session_id, error });
            }
        }
    }
}

fn run_load_inner(
    shared: Arc<CompareShared>,
    session_id: i64,
    request: LoadRequest,
    cancel: Arc<AtomicBool>,
) {
    let stage_shared = shared.clone();
    let on_stage = move |stage: LoadStage| {
        if stage_shared.is_current(session_id) {
            if let Some(sink) = stage_shared.record_stage(session_id, stage) {
                let _ = sink.send(CompareEvent::Loading {
                    session_id,
                    stage: stage.into(),
                });
            }
        }
    };
    let mut session = match shared.load(&request, &cancel, &on_stage) {
        Ok(session) => session,
        Err(error) => {
            send_load_failure(&shared, session_id, load_error_to_command(error));
            return;
        }
    };
    if !shared.is_current(session_id) {
        return;
    }
    let info = match shared.attach(&mut session, false) {
        Ok(info) => info,
        Err(error) => {
            send_load_failure(&shared, session_id, device_error_to_command(error));
            return;
        }
    };
    if !shared.is_current(session_id) {
        return;
    }
    let view = state_view(session_id, &session, CompareDeviceState::Ready, Some(&info));
    let sink = {
        let mut slot = shared.slot.lock().unwrap_or_else(|p| p.into_inner());
        let mut pending = shared.pending.lock().unwrap_or_else(|p| p.into_inner());
        if !shared.is_current(session_id) {
            return;
        }
        let Some(pending_load) = pending
            .as_ref()
            .filter(|pending| pending.session_id == session_id)
        else {
            return;
        };
        let sink = pending_load.sink.clone();
        *pending = None;
        *slot = Some(CompareSlot {
            session_id,
            session,
            sink: sink.clone(),
            device_state: CompareDeviceState::Ready,
            device_info: Some(info),
        });
        sink
    };
    {
        let mut last = shared.last_sent.lock().unwrap_or_else(|p| p.into_inner());
        *last = Some(state_key(&view));
    }
    if !sink.send(CompareEvent::State { state: view }) {
        clear_slot(&shared, session_id);
        return;
    }
    spawn_ticker(shared, session_id);
}

/// Send the one failed event of a current load. The pending entry
/// goes first, so a state read after the event finds no compare.
fn send_load_failure(shared: &CompareShared, session_id: i64, error: CommandError) {
    let sink = shared.resolve_sink(session_id);
    shared.clear_pending(session_id);
    if !shared.is_current(session_id) {
        return;
    }
    if let Some(sink) = sink {
        let _ = sink.send(CompareEvent::Failed { session_id, error });
    }
}

impl BridgeService {
    /// Open a compare by job ID or history ID. The cheap checks fail
    /// here with a typed error and keep the current session. A passed
    /// check ends the current session, frees its buffers and device,
    /// and starts the load on its own thread. Events arrive on the
    /// sink: loading stages in order, then one state event, or one
    /// failed event.
    pub fn open_compare(
        &self,
        source: CompareSource,
        sink: Arc<dyn CompareSink>,
    ) -> Result<CompareOpenAck, CommandError> {
        let resolved = resolve_compare_source(self, source)?;
        let volume_matching = self.get_settings()?.volume_matching;
        // Beside a running batch the pair takes the smaller share.
        // With no batch the core default rule stays in charge.
        let batch_runs = self
            .batch_slot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_some();
        let memory_budget_bytes =
            batch_runs.then(melomae_core::playback::default_budget_beside_batch);
        let request = LoadRequest {
            input_path: resolved.input_path,
            output_path: resolved.output_path,
            expected_input_sha256: resolved.expected_input_sha256,
            volume_matching,
            memory_budget_bytes,
            label_a: None,
            label_b: None,
            x_version: None,
        };
        // The generation take and the cancel install share one lock.
        // Two opens at once then serialize here: the later lock wins
        // the higher generation and sets the earlier flag, so no open
        // can cancel the newest load.
        let (session_id, cancel) = {
            let mut flag = self
                .compare
                .load_cancel
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let session_id = self.compare.generation.fetch_add(1, Ordering::SeqCst) + 1;
            flag.store(true, Ordering::Relaxed);
            let fresh = Arc::new(AtomicBool::new(false));
            *flag = fresh.clone();
            (session_id, fresh)
        };
        let old = {
            let mut slot = self
                .compare
                .slot
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            slot.take()
        };
        if let Some(old) = old {
            let old_id = old.session_id;
            let old_sink = old.sink.clone();
            drop(old);
            let _ = old_sink.send(CompareEvent::Closed {
                session_id: old_id,
                reason: CompareClosedReason::Replaced,
            });
        }
        // A load that has not installed yet gets its last event on
        // the channel it opened with, unless an attach moved it.
        if let Some(old_pending) = self.compare.take_pending() {
            let old_id = old_pending.session_id;
            let old_sink = old_pending.sink.clone();
            drop(old_pending);
            let _ = old_sink.send(CompareEvent::Closed {
                session_id: old_id,
                reason: CompareClosedReason::Replaced,
            });
        }
        *self
            .compare
            .pending
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some(PendingLoad {
            session_id,
            sink: sink.clone(),
            stage: None,
            volume_matching,
        });
        *self
            .compare
            .last_sent
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        let shared = self.compare.clone();
        std::thread::spawn(move || {
            run_load(shared, session_id, request, cancel);
        });
        Ok(CompareOpenAck { session_id })
    }

    /// Close the compare session. The close cancels a running load,
    /// frees the buffers and the audio device, and sends a closed
    /// event on the session channel. A close with no session passes.
    pub fn close_compare(&self) -> Result<(), CommandError> {
        {
            let flag = self
                .compare
                .load_cancel
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            self.compare.generation.fetch_add(1, Ordering::SeqCst);
            flag.store(true, Ordering::Relaxed);
        }
        let old = {
            let mut slot = self
                .compare
                .slot
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            slot.take()
        };
        *self
            .compare
            .last_sent
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        if let Some(old) = old {
            let old_id = old.session_id;
            let old_sink = old.sink.clone();
            drop(old);
            let _ = old_sink.send(CompareEvent::Closed {
                session_id: old_id,
                reason: CompareClosedReason::Closed,
            });
        }
        // A load that has not installed yet gets its one closed
        // event here. The take makes a second close silent, and the
        // generation bump stops the load thread from sending more.
        if let Some(old_pending) = self.compare.take_pending() {
            let old_id = old_pending.session_id;
            let old_sink = old_pending.sink.clone();
            drop(old_pending);
            let _ = old_sink.send(CompareEvent::Closed {
                session_id: old_id,
                reason: CompareClosedReason::Closed,
            });
        }
        Ok(())
    }

    /// Attach a new sink after a page reload. An installed session
    /// sends its state at once. A running load sends its current
    /// stage at once, when the load has reported one, and every
    /// later event follows the new channel. Returns the session
    /// ID, or `None` when no compare runs.
    pub fn attach_compare(&self, sink: Arc<dyn CompareSink>) -> Result<Option<i64>, CommandError> {
        enum Attached {
            Installed(i64, CompareStateView),
            Loading(i64, Option<LoadStage>),
        }
        let attached = {
            let mut slot = self
                .compare
                .slot
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            match slot.as_mut() {
                Some(slot) => {
                    slot.sink = sink.clone();
                    Some(Attached::Installed(
                        slot.session_id,
                        state_view(
                            slot.session_id,
                            &slot.session,
                            slot.device_state,
                            slot.device_info.as_ref(),
                        ),
                    ))
                }
                None => {
                    let mut pending = self
                        .compare
                        .pending
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    pending.as_mut().map(|pending| {
                        pending.sink = sink.clone();
                        Attached::Loading(pending.session_id, pending.stage)
                    })
                }
            }
        };
        match attached {
            Some(Attached::Installed(session_id, view)) => {
                if sink.send(CompareEvent::State {
                    state: view.clone(),
                }) {
                    *self
                        .compare
                        .last_sent
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(state_key(&view));
                }
                Ok(Some(session_id))
            }
            Some(Attached::Loading(session_id, Some(stage))) => {
                let _ = sink.send(CompareEvent::Loading {
                    session_id,
                    stage: stage.into(),
                });
                Ok(Some(session_id))
            }
            Some(Attached::Loading(session_id, None)) => Ok(Some(session_id)),
            None => Ok(None),
        }
    }

    /// The current compare state. A running load reads as a
    /// placeholder with length zero, so a poll tells a load apart
    /// from no compare. `None` means no compare runs.
    pub fn get_compare_state(&self) -> Option<CompareStateView> {
        {
            let slot = self
                .compare
                .slot
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(slot) = slot.as_ref() {
                return Some(state_view(
                    slot.session_id,
                    &slot.session,
                    slot.device_state,
                    slot.device_info.as_ref(),
                ));
            }
        }
        let pending = self
            .compare
            .pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        pending.as_ref().map(|pending| CompareStateView {
            session_id: pending.session_id,
            playing: false,
            ended: false,
            position_ms: 0,
            length_ms: 0,
            version: CompareVersion::A,
            volume_matching: pending.volume_matching,
            gain_a_db: 0.0,
            gain_b_db: 0.0,
            loudness_a_db: None,
            loudness_b_db: None,
            device: CompareDeviceView {
                state: CompareDeviceState::Unavailable,
                sample_rate_hz: None,
                channels: None,
                sample_format: None,
            },
        })
    }

    /// Apply one command to the open session, send its state once,
    /// and return that state. A failed apply still sends the state,
    /// so a device failure reaches the page as a typed state before
    /// the typed error returns.
    fn run_session_command(
        &self,
        apply: impl FnOnce(&mut CompareSlot, &CompareShared) -> Result<(), CommandError>,
    ) -> Result<CompareStateView, CommandError> {
        let (outcome, view) = {
            let mut guard = self
                .compare
                .slot
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let slot = guard.as_mut().ok_or_else(no_session)?;
            let outcome = apply(slot, &self.compare);
            let view = state_view(
                slot.session_id,
                &slot.session,
                slot.device_state,
                slot.device_info.as_ref(),
            );
            (outcome, view)
        };
        send_state(&self.compare, &view, true);
        match outcome {
            Ok(()) => Ok(view),
            Err(error) => Err(error),
        }
    }

    /// Play the open compare. A device in the error state retries
    /// the current default device first.
    pub fn compare_play(&self) -> Result<CompareStateView, CommandError> {
        // The slot lock decides in place. A reconnect takes the slot
        // out and opens the device with no lock held, so a hanging
        // open stalls neither a close nor a state read. The pending
        // entry carries the sink while the slot is out. A close or
        // a new open takes that entry and sends the closed event.
        enum Plan {
            InPlace,
            Reconnect(CompareSlot),
        }
        let plan = {
            let mut guard = self
                .compare
                .slot
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let slot = guard.as_mut().ok_or_else(no_session)?;
            if slot.device_state == CompareDeviceState::Ready && !slot.session.state().device_error
            {
                Plan::InPlace
            } else {
                let taken = guard.take().expect("the slot holds a session");
                let session_id = taken.session_id;
                let volume_matching = taken.session.state().volume_matching;
                let mut pending = self
                    .compare
                    .pending
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                *pending = Some(PendingLoad {
                    session_id,
                    sink: taken.sink.clone(),
                    stage: None,
                    volume_matching,
                });
                Plan::Reconnect(taken)
            }
        };
        match plan {
            Plan::InPlace => self.run_session_command(|slot, _shared| match slot.session.play() {
                Ok(()) => Ok(()),
                Err(error) => {
                    slot.device_state = CompareDeviceState::Error;
                    slot.device_info = None;
                    Err(device_error_to_command(error))
                }
            }),
            Plan::Reconnect(mut taken) => {
                let mut failure: Option<CommandError> = None;
                match self.compare.attach(&mut taken.session, true) {
                    Ok(info) => {
                        taken.device_state = CompareDeviceState::Ready;
                        taken.device_info = Some(info);
                        if let Err(error) = taken.session.play() {
                            taken.device_state = CompareDeviceState::Error;
                            taken.device_info = None;
                            failure = Some(device_error_to_command(error));
                        }
                    }
                    Err(error) => {
                        taken.device_state = CompareDeviceState::Error;
                        taken.device_info = None;
                        failure = Some(device_error_to_command(error));
                    }
                }
                let session_id = taken.session_id;
                let view = {
                    let mut slot = self
                        .compare
                        .slot
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    let mut pending = self
                        .compare
                        .pending
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    if !self.compare.is_current(session_id) || slot.is_some() {
                        if pending
                            .as_ref()
                            .is_some_and(|pending| pending.session_id == session_id)
                        {
                            *pending = None;
                        }
                        drop(taken);
                        return Err(no_session());
                    }
                    if let Some(opening) = pending
                        .as_ref()
                        .filter(|pending| pending.session_id == session_id)
                    {
                        taken.sink = opening.sink.clone();
                    }
                    *pending = None;
                    let view = state_view(
                        taken.session_id,
                        &taken.session,
                        taken.device_state,
                        taken.device_info.as_ref(),
                    );
                    *slot = Some(taken);
                    view
                };
                send_state(&self.compare, &view, true);
                match failure {
                    Some(error) => Err(error),
                    None => Ok(view),
                }
            }
        }
    }

    /// Pause the open compare.
    pub fn compare_pause(&self) -> Result<CompareStateView, CommandError> {
        self.run_session_command(|slot, _shared| {
            slot.session
                .pause()
                .map_err(|error| CommandError::new(ErrorCode::Internal, error.to_string()))
        })
    }

    /// Seek to a position in milliseconds. The position clamps to
    /// the session length.
    pub fn compare_seek_to(&self, position_ms: i64) -> Result<CompareStateView, CommandError> {
        self.run_session_command(|slot, _shared| {
            slot.session.seek_to(ms_to_frames(position_ms));
            Ok(())
        })
    }

    /// Seek by a signed step in milliseconds. The position clamps to
    /// the session length.
    pub fn compare_seek_by(&self, delta_ms: i64) -> Result<CompareStateView, CommandError> {
        self.run_session_command(|slot, _shared| {
            slot.session.seek_by(ms_delta_to_frames(delta_ms));
            Ok(())
        })
    }

    /// Select one version at the current position.
    pub fn compare_select_version(
        &self,
        version: CompareVersion,
    ) -> Result<CompareStateView, CommandError> {
        self.run_session_command(|slot, _shared| {
            slot.session.switch_to(version.into());
            Ok(())
        })
    }

    /// Turn volume matching on or off. The value persists through
    /// the setting of ticket 19 and applies to the open session.
    pub fn compare_set_volume_matching(&self, on: bool) -> Result<CompareStateView, CommandError> {
        if self.get_compare_state().is_none() {
            return Err(no_session());
        }
        let patch = SettingsPatch {
            output_folder: None,
            output_format: None,
            restore_default: None,
            device: None,
            volume_matching: Some(on),
            extra: serde_json::Map::new(),
        };
        self.set_settings_patch(&patch)?;
        self.run_session_command(|slot, _shared| {
            slot.session.set_volume_matching(on);
            Ok(())
        })
    }

    /// Install a device seam for tests.
    #[cfg(test)]
    pub fn set_compare_attach_seam(&self, seam: Option<CompareAttachSeam>) {
        *self
            .compare
            .attach_seam
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = seam;
    }

    /// Install a load seam for tests.
    #[cfg(test)]
    pub fn set_compare_load_seam(&self, seam: Option<CompareLoadSeam>) {
        *self
            .compare
            .load_seam
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = seam;
    }
}

/// Shared helpers for the bridge tests of this lane.
#[cfg(test)]
pub(crate) mod test_support {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use melomae_core::playback::{DeviceInfo, Session};
    use melomae_core::store::{HistoryDevice, HistoryResult, HistoryRow, JobState, Verdict};

    use super::{CollectCompareSink, CompareAttachSeam, CompareEvent, CompareStateView};
    use crate::bridge::BridgeService;

    /// A temporary workspace that deletes itself on drop.
    pub(crate) struct TestWorkspace {
        pub(crate) root: PathBuf,
    }

    impl TestWorkspace {
        pub(crate) fn new(label: &str) -> Self {
            use std::sync::atomic::AtomicUsize;
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let root = std::env::temp_dir().join(format!(
                "melomae-cc-{label}-{}-{stamp}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).expect("create test workspace");
            Self { root }
        }

        pub(crate) fn dir(&self, name: &str) -> PathBuf {
            let path = self.root.join(name);
            fs::create_dir_all(&path).expect("create test dir");
            path
        }

        pub(crate) fn db_path(&self) -> PathBuf {
            self.root.join("melomae.db")
        }
    }

    impl Drop for TestWorkspace {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    /// A bridge service on the workspace database.
    pub(crate) fn test_service(work: &TestWorkspace) -> Arc<BridgeService> {
        Arc::new(
            BridgeService::new(work.db_path(), work.dir("exe"), work.dir("cache"))
                .expect("service opens"),
        )
    }

    /// Write one stereo PCM16 WAV file at 44.1 kHz with one sine tone.
    pub(crate) fn write_stereo_wav(path: &Path, seconds: f64, amplitude: f32) {
        let frames = (seconds * 44_100.0) as u64;
        let mut data = Vec::with_capacity((frames * 4) as usize);
        for index in 0..frames {
            let phase = 2.0 * std::f32::consts::PI * 440.0 * index as f32 / 44_100.0;
            let value = phase.sin() * amplitude;
            let sample = (value * 32_767.0).round().clamp(-32_768.0, 32_767.0) as i16;
            data.extend_from_slice(&sample.to_le_bytes());
            data.extend_from_slice(&sample.to_le_bytes());
        }
        let mut bytes = Vec::with_capacity(44 + data.len());
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&((36 + data.len()) as u32).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&44_100u32.to_le_bytes());
        bytes.extend_from_slice(&(44_100u32 * 4).to_le_bytes());
        bytes.extend_from_slice(&4u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&(data.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&data);
        fs::write(path, bytes).expect("write wav");
    }

    /// Seed one finished job and its history row. Returns the job ID
    /// and the history row ID.
    pub(crate) fn seed_finished_job(
        service: &BridgeService,
        input: &Path,
        output: &Path,
        restore_enabled: bool,
        settings: Option<&str>,
    ) -> (i64, i64) {
        let hash = super::super::hash_file(input, &AtomicBool::new(false))
            .expect("hash the input fixture");
        let input_text = input.to_string_lossy().into_owned();
        let output_text = output.to_string_lossy().into_owned();
        let settings_owned = settings.map(str::to_string);
        let job_id = service
            .store_retry(|store| {
                let ids = store.insert_jobs(&[(
                    input_text.clone(),
                    restore_enabled,
                    Some(output_text.clone()),
                    Some(Verdict::Restore),
                )])?;
                let id = ids[0];
                store.set_job_provenance_temp(id, "melomae=1", "tmp", &hash)?;
                store.set_job_settings(id, settings_owned.as_deref())?;
                let row = HistoryRow {
                    input_path: input_text.clone(),
                    input_sha256: Some(hash.clone()),
                    output_path: Some(output_text.clone()),
                    verdict: Some(Verdict::Restore),
                    settings: settings_owned.clone(),
                    provenance: Some("melomae=1".to_string()),
                    result: HistoryResult::Restored,
                    recorded_at: 1_700_000_000,
                    restore_ran: Some(restore_enabled),
                    device: if restore_enabled {
                        match settings_owned.as_deref() {
                            Some(text) if text.contains("video memory") => Some(HistoryDevice::Gpu),
                            Some(text) if text.contains("predicted inference peak") => {
                                Some(HistoryDevice::Cpu)
                            }
                            _ => None,
                        }
                    } else {
                        None
                    },
                };
                store.finish_job(id, Some(&row), JobState::Done, None, None)?;
                Ok(id)
            })
            .expect("seed the finished job");
        let history_id = service
            .store_retry(|store| store.history_page(1, None, None))
            .expect("read the history page")
            .entries[0]
            .id;
        (job_id, history_id)
    }

    /// Insert one history row and return its ID.
    pub(crate) fn seed_history_row(service: &BridgeService, row: &HistoryRow) -> i64 {
        service
            .store_retry(|store| store.insert_history(row))
            .expect("seed the history row")
    }

    /// Poll a condition until it holds or the deadline passes.
    pub(crate) fn wait_until(label: &str, condition: impl Fn() -> bool) {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(15) {
            if condition() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("timed out waiting for {label}");
    }

    /// A device seam that opens no stream and reports one device.
    pub(crate) fn null_attach_seam() -> CompareAttachSeam {
        Arc::new(|_session: &mut Session, _reconnect: bool| {
            Ok(DeviceInfo {
                sample_rate: 44_100,
                channels: 2,
                sample_format: "F32".to_string(),
            })
        })
    }

    /// Wait for the state event of one session and return its state.
    pub(crate) fn wait_for_state(sink: &CollectCompareSink, session_id: i64) -> CompareStateView {
        let start = Instant::now();
        loop {
            for event in sink.events() {
                if let CompareEvent::State { state } = event {
                    if state.session_id == session_id {
                        return state;
                    }
                }
            }
            assert!(
                start.elapsed() < Duration::from_secs(15),
                "timed out waiting for a state event of session {session_id}; events: {:?}",
                sink.events()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Wait for the failed event of one session and return its error.
    pub(crate) fn wait_for_failed(
        sink: &CollectCompareSink,
        session_id: i64,
    ) -> super::super::CommandError {
        let start = Instant::now();
        loop {
            for event in sink.events() {
                if let CompareEvent::Failed {
                    session_id: id,
                    error,
                } = event
                {
                    if id == session_id {
                        return error;
                    }
                }
            }
            assert!(
                start.elapsed() < Duration::from_secs(15),
                "timed out waiting for a failed event of session {session_id}; events: {:?}",
                sink.events()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The state events of one sink in arrival order.
    pub(crate) fn state_events(sink: &CollectCompareSink) -> Vec<CompareStateView> {
        sink.events()
            .into_iter()
            .filter_map(|event| match event {
                CompareEvent::State { state } => Some(state),
                _ => None,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::{Duration, Instant};

    use melomae_core::playback::{DeviceError, LoadError, LoadRequest, LoadStage, Session};
    use melomae_core::store::{HistoryResult, HistoryRow};

    use super::test_support::*;
    use super::*;
    use crate::bridge::types::ErrorCode;

    const CPU_LINE: &str =
        "chunk 8s: reserve 1 bytes, predicted inference peak 2 bytes, total 3 bytes";

    fn pair_files(
        work: &TestWorkspace,
        name: &str,
        amplitude: f32,
    ) -> (std::path::PathBuf, std::path::PathBuf) {
        let dir = work.dir(name);
        let input = dir.join("song.wav");
        let output = dir.join("song_restored.wav");
        write_stereo_wav(&input, 2.0, amplitude);
        write_stereo_wav(&output, 2.0, amplitude);
        (input, output)
    }

    #[test]
    fn compare_open_by_job_reports_stages_then_the_state() {
        let work = TestWorkspace::new("open-job");
        let service = test_service(&work);
        service.set_compare_attach_seam(Some(null_attach_seam()));
        let (input, output) = pair_files(&work, "pair", 0.5);
        let (job_id, _history_id) =
            seed_finished_job(&service, &input, &output, true, Some(CPU_LINE));

        let sink = Arc::new(CollectCompareSink::default());
        let ack = service
            .open_compare(CompareSource::Job { job_id }, sink.clone())
            .expect("open by job");
        assert!(ack.session_id > 0);
        let state = wait_for_state(&sink, ack.session_id);

        let stages: Vec<CompareLoadStage> = sink
            .events()
            .iter()
            .filter_map(|event| match event {
                CompareEvent::Loading { stage, .. } => Some(*stage),
                _ => None,
            })
            .collect();
        assert_eq!(
            stages,
            vec![
                CompareLoadStage::CheckingFiles,
                CompareLoadStage::DecodingInput,
                CompareLoadStage::DecodingOutput,
                CompareLoadStage::MeasuringLoudness,
            ]
        );
        assert!(!state.playing);
        assert_eq!(state.version, CompareVersion::A);
        assert!(state.volume_matching);
        assert!(
            (1900..=2100).contains(&state.length_ms),
            "length {}",
            state.length_ms
        );
        assert_eq!(state.position_ms, 0);
        assert_eq!(state.device.state, CompareDeviceState::Ready);
        assert_eq!(state.device.sample_rate_hz, Some(44_100));
        assert_eq!(state.gain_a_db, 0.0);
        assert_eq!(state.gain_b_db, 0.0);
        service.close_compare().expect("close");
    }

    #[test]
    fn compare_open_by_history_works_and_unknown_ids_fail_typed() {
        let work = TestWorkspace::new("open-history");
        let service = test_service(&work);
        service.set_compare_attach_seam(Some(null_attach_seam()));
        let (input, output) = pair_files(&work, "pair", 0.5);
        let (_job_id, history_id) =
            seed_finished_job(&service, &input, &output, true, Some(CPU_LINE));

        let sink = Arc::new(CollectCompareSink::default());
        let ack = service
            .open_compare(CompareSource::History { history_id }, sink.clone())
            .expect("open by history");
        let state = wait_for_state(&sink, ack.session_id);
        assert_eq!(state.session_id, ack.session_id);

        let missing_job = service
            .open_compare(
                CompareSource::Job { job_id: 999_999 },
                Arc::new(CollectCompareSink::default()),
            )
            .expect_err("an unknown job fails");
        assert_eq!(missing_job.code, ErrorCode::JobNotFound);

        let missing_history = service
            .open_compare(
                CompareSource::History {
                    history_id: 999_999,
                },
                Arc::new(CollectCompareSink::default()),
            )
            .expect_err("an unknown history row fails");
        assert_eq!(missing_history.code, ErrorCode::HistoryNotFound);

        // A failed open keeps the session that is open.
        let still = service.get_compare_state().expect("the session stays open");
        assert_eq!(still.session_id, ack.session_id);
        service.close_compare().expect("close");
    }

    #[test]
    fn compare_open_rejects_unavailable_pairs_with_typed_reasons() {
        let work = TestWorkspace::new("open-unavailable");
        let service = test_service(&work);
        service.set_compare_attach_seam(Some(null_attach_seam()));
        let (input, output) = pair_files(&work, "pair", 0.5);
        let (job_id, _history_id) =
            seed_finished_job(&service, &input, &output, true, Some(CPU_LINE));
        let sink = Arc::new(CollectCompareSink::default());

        // Input missing.
        std::fs::remove_file(&input).expect("remove the input");
        let error = service
            .open_compare(CompareSource::Job { job_id }, sink.clone())
            .expect_err("a missing input refuses");
        assert_eq!(error.code, ErrorCode::CompareInputMissing);
        write_stereo_wav(&input, 2.0, 0.5);

        // Output missing.
        std::fs::remove_file(&output).expect("remove the output");
        let error = service
            .open_compare(CompareSource::Job { job_id }, sink.clone())
            .expect_err("a missing output refuses");
        assert_eq!(error.code, ErrorCode::CompareOutputMissing);
        write_stereo_wav(&output, 2.0, 0.5);

        // Input changed since the restore.
        write_stereo_wav(&input, 2.0, 0.25);
        let ack = service
            .open_compare(CompareSource::Job { job_id }, sink.clone())
            .expect("the load starts");
        let failed = wait_for_failed(&sink, ack.session_id);
        assert_eq!(failed.code, ErrorCode::CompareInputChanged);
        assert!(service.get_compare_state().is_none());

        // Encode-only job.
        write_stereo_wav(&input, 2.0, 0.5);
        let (encode_job, _h) = seed_finished_job(&service, &input, &output, false, None);
        let error = service
            .open_compare(
                CompareSource::Job { job_id: encode_job },
                Arc::new(CollectCompareSink::default()),
            )
            .expect_err("an encode-only job refuses");
        assert_eq!(error.code, ErrorCode::CompareEncodeOnly);

        // A job that has not finished.
        let queued = service
            .store_retry(|store| {
                store.insert_jobs(&[(
                    input.to_string_lossy().into_owned(),
                    true,
                    Some(output.to_string_lossy().into_owned()),
                    None,
                )])
            })
            .expect("seed a queued job")[0];
        let error = service
            .open_compare(
                CompareSource::Job { job_id: queued },
                Arc::new(CollectCompareSink::default()),
            )
            .expect_err("an unfinished job refuses");
        assert_eq!(error.code, ErrorCode::CompareNotFinished);

        // A skipped history row.
        let skipped = HistoryRow {
            input_path: input.to_string_lossy().into_owned(),
            input_sha256: Some("hash".to_string()),
            output_path: Some(output.to_string_lossy().into_owned()),
            verdict: Some(melomae_core::store::Verdict::Restore),
            settings: Some(CPU_LINE.to_string()),
            provenance: None,
            result: HistoryResult::Skipped,
            recorded_at: 1_700_000_000,
            restore_ran: Some(true),
            device: None,
        };
        let skipped_id = seed_history_row(&service, &skipped);
        let error = service
            .open_compare(
                CompareSource::History {
                    history_id: skipped_id,
                },
                Arc::new(CollectCompareSink::default()),
            )
            .expect_err("a skipped row refuses");
        assert_eq!(error.code, ErrorCode::CompareNotRestored);
    }

    #[test]
    fn compare_plays_a_changed_output_as_it_is() {
        let work = TestWorkspace::new("changed-output");
        let service = test_service(&work);
        service.set_compare_attach_seam(Some(null_attach_seam()));
        let (input, output) = pair_files(&work, "pair", 0.5);
        let (job_id, _history_id) =
            seed_finished_job(&service, &input, &output, true, Some(CPU_LINE));
        // The user retagged or replaced the output after the restore.
        // The compare plays the file at the output path as it is.
        write_stereo_wav(&output, 2.0, 0.25);
        let sink = Arc::new(CollectCompareSink::default());
        let ack = service
            .open_compare(CompareSource::Job { job_id }, sink.clone())
            .expect("open with a changed output");
        let state = wait_for_state(&sink, ack.session_id);
        assert!(
            (1900..=2100).contains(&state.length_ms),
            "length {}",
            state.length_ms
        );
        service.close_compare().expect("close");
    }

    #[test]
    fn compare_load_failures_arrive_as_typed_failed_events() {
        let work = TestWorkspace::new("load-failures");
        let service = test_service(&work);
        service.set_compare_attach_seam(Some(null_attach_seam()));
        let (input, output) = pair_files(&work, "pair", 0.5);
        let (job_id, _history_id) =
            seed_finished_job(&service, &input, &output, true, Some(CPU_LINE));

        // A file that cannot be read as audio.
        std::fs::write(&output, b"not audio at all").expect("corrupt the output");
        let sink = Arc::new(CollectCompareSink::default());
        let ack = service
            .open_compare(CompareSource::Job { job_id }, sink.clone())
            .expect("the load starts");
        let failed = wait_for_failed(&sink, ack.session_id);
        assert_eq!(failed.code, ErrorCode::CompareDecodeFailed);
        assert!(service.get_compare_state().is_none());
        write_stereo_wav(&output, 2.0, 0.5);

        // A pair past a small budget. The message names the longest compare.
        service.set_compare_load_seam(Some(Arc::new(
            |request: &LoadRequest, cancel: &AtomicBool, on_stage: &dyn Fn(LoadStage)| {
                let mut small = request.clone();
                small.memory_budget_bytes = Some(1024);
                Session::load(&small, cancel, on_stage)
            },
        )));
        let sink2 = Arc::new(CollectCompareSink::default());
        let ack = service
            .open_compare(CompareSource::Job { job_id }, sink2.clone())
            .expect("the load starts");
        let failed = wait_for_failed(&sink2, ack.session_id);
        assert_eq!(failed.code, ErrorCode::CompareTooLong);
        assert!(
            failed.message.contains("minute"),
            "message: {}",
            failed.message
        );
        service.set_compare_load_seam(None);

        // No output device.
        service.set_compare_attach_seam(Some(Arc::new(
            |_session: &mut Session, _reconnect: bool| Err(DeviceError::NoDevice),
        )));
        let sink3 = Arc::new(CollectCompareSink::default());
        let ack = service
            .open_compare(CompareSource::Job { job_id }, sink3.clone())
            .expect("the load starts");
        let failed = wait_for_failed(&sink3, ack.session_id);
        assert_eq!(failed.code, ErrorCode::CompareNoDevice);
        assert!(service.get_compare_state().is_none());
    }

    #[test]
    fn compare_transport_commands_drive_the_state_and_the_events() {
        let work = TestWorkspace::new("transport");
        let service = test_service(&work);
        service.set_compare_attach_seam(Some(null_attach_seam()));
        let (input, output) = pair_files(&work, "pair", 0.5);
        let (job_id, _history_id) =
            seed_finished_job(&service, &input, &output, true, Some(CPU_LINE));
        let sink = Arc::new(CollectCompareSink::default());
        let ack = service
            .open_compare(CompareSource::Job { job_id }, sink.clone())
            .expect("open");
        wait_for_state(&sink, ack.session_id);
        sink.clear();

        let playing = service.compare_play().expect("play");
        assert!(playing.playing);
        assert_eq!(state_events(&sink).len(), 1);

        let paused = service.compare_pause().expect("pause");
        assert!(!paused.playing);
        assert_eq!(state_events(&sink).len(), 2);

        let sought = service.compare_seek_to(500).expect("seek to");
        assert!(
            (480..=520).contains(&sought.position_ms),
            "position {}",
            sought.position_ms
        );

        let clamped_low = service
            .compare_seek_by(-10_000)
            .expect("seek by clamps low");
        assert_eq!(clamped_low.position_ms, 0);

        let clamped_high = service
            .compare_seek_by(60_000)
            .expect("seek by clamps high");
        assert!(
            (1900..=2100).contains(&clamped_high.position_ms),
            "position {}",
            clamped_high.position_ms
        );

        service.compare_seek_to(500).expect("seek back");
        let switched = service
            .compare_select_version(CompareVersion::B)
            .expect("select B");
        assert_eq!(switched.version, CompareVersion::B);
        assert!((480..=520).contains(&switched.position_ms));
        service.close_compare().expect("close");
    }

    #[test]
    fn compare_volume_matching_reports_gains_and_persists_the_switch() {
        let work = TestWorkspace::new("matching");
        let service = test_service(&work);
        service.set_compare_attach_seam(Some(null_attach_seam()));
        let dir = work.dir("pair");
        let input = dir.join("loud.wav");
        let output = dir.join("quiet.wav");
        write_stereo_wav(&input, 2.0, 0.8);
        write_stereo_wav(&output, 2.0, 0.2);
        let (job_id, _history_id) =
            seed_finished_job(&service, &input, &output, true, Some(CPU_LINE));
        let sink = Arc::new(CollectCompareSink::default());
        let ack = service
            .open_compare(CompareSource::Job { job_id }, sink.clone())
            .expect("open");
        let state = wait_for_state(&sink, ack.session_id);
        let loud_a = state.loudness_a_db.expect("loudness of A");
        let loud_b = state.loudness_b_db.expect("loudness of B");
        assert!(loud_a > loud_b + 5.0, "loudness {loud_a} vs {loud_b}");
        assert!(
            (state.gain_a_db + 12.04).abs() < 1.5,
            "gain A {}",
            state.gain_a_db
        );
        assert_eq!(state.gain_b_db, 0.0);

        let off = service
            .compare_set_volume_matching(false)
            .expect("matching off");
        assert!(!off.volume_matching);
        assert_eq!(off.gain_a_db, 0.0);
        assert_eq!(off.gain_b_db, 0.0);

        let second = test_service(&work);
        assert!(!second.get_settings().expect("settings").volume_matching);

        second.set_compare_attach_seam(Some(null_attach_seam()));
        let sink2 = Arc::new(CollectCompareSink::default());
        let ack2 = second
            .open_compare(CompareSource::Job { job_id }, sink2.clone())
            .expect("open after restart");
        let reopened = wait_for_state(&sink2, ack2.session_id);
        assert!(!reopened.volume_matching);
        second.close_compare().expect("close");
    }

    #[test]
    fn compare_commands_without_a_session_fail_typed() {
        let work = TestWorkspace::new("no-session");
        let service = test_service(&work);
        assert!(service.get_compare_state().is_none());
        assert_eq!(
            service.compare_play().expect_err("play").code,
            ErrorCode::CompareNoSession
        );
        assert_eq!(
            service.compare_pause().expect_err("pause").code,
            ErrorCode::CompareNoSession
        );
        assert_eq!(
            service.compare_seek_to(0).expect_err("seek").code,
            ErrorCode::CompareNoSession
        );
        assert_eq!(
            service
                .compare_select_version(CompareVersion::B)
                .expect_err("select")
                .code,
            ErrorCode::CompareNoSession
        );
        assert_eq!(
            service
                .compare_set_volume_matching(false)
                .expect_err("matching")
                .code,
            ErrorCode::CompareNoSession
        );
        service
            .close_compare()
            .expect("a close with no session passes");
        service.close_compare().expect("a second close also passes");
    }

    #[test]
    fn compare_new_open_replaces_the_old_session() {
        let work = TestWorkspace::new("replace");
        let service = test_service(&work);
        service.set_compare_attach_seam(Some(null_attach_seam()));
        let (input1, output1) = pair_files(&work, "pair1", 0.5);
        let (job1, _h1) = seed_finished_job(&service, &input1, &output1, true, Some(CPU_LINE));
        let (input2, output2) = pair_files(&work, "pair2", 0.5);
        let (job2, _h2) = seed_finished_job(&service, &input2, &output2, true, Some(CPU_LINE));

        let sink1 = Arc::new(CollectCompareSink::default());
        let ack1 = service
            .open_compare(CompareSource::Job { job_id: job1 }, sink1.clone())
            .expect("open first");
        wait_for_state(&sink1, ack1.session_id);

        let sink2 = Arc::new(CollectCompareSink::default());
        let ack2 = service
            .open_compare(CompareSource::Job { job_id: job2 }, sink2.clone())
            .expect("open second");
        wait_for_state(&sink2, ack2.session_id);

        wait_until("closed event for the first session", || {
            sink1.events().iter().any(|event| {
                matches!(
                    event,
                    CompareEvent::Closed { session_id, reason }
                        if *session_id == ack1.session_id && *reason == CompareClosedReason::Replaced
                )
            })
        });
        let current = service.get_compare_state().expect("a session is open");
        assert_eq!(current.session_id, ack2.session_id);
        service.close_compare().expect("close");
        assert!(service.get_compare_state().is_none());
    }

    /// A load gate for the cancel and stale tests. The seam signals
    /// entry and waits for the release.
    struct LoadGate {
        entered: AtomicBool,
        released: Mutex<bool>,
        condvar: Condvar,
    }

    impl LoadGate {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                entered: AtomicBool::new(false),
                released: Mutex::new(false),
                condvar: Condvar::new(),
            })
        }

        fn release(&self) {
            *self.released.lock().expect("gate lock") = true;
            self.condvar.notify_all();
        }

        fn wait(&self) {
            self.entered.store(true, Ordering::Relaxed);
            let mut released = self.released.lock().expect("gate lock");
            while !*released {
                released = self.condvar.wait(released).expect("gate wait");
            }
        }
    }

    #[test]
    fn compare_cancel_during_the_load_leaves_no_session() {
        let work = TestWorkspace::new("cancel-load");
        let service = test_service(&work);
        service.set_compare_attach_seam(Some(null_attach_seam()));
        let (input, output) = pair_files(&work, "pair", 0.5);
        let (job_id, _history_id) =
            seed_finished_job(&service, &input, &output, true, Some(CPU_LINE));
        let gate = LoadGate::new();
        let seam_gate = gate.clone();
        service.set_compare_load_seam(Some(Arc::new(
            move |request: &LoadRequest, cancel: &AtomicBool, on_stage: &dyn Fn(LoadStage)| {
                seam_gate.wait();
                if cancel.load(Ordering::Relaxed) {
                    return Err(LoadError::Cancelled {
                        stage: LoadStage::DecodingInput,
                    });
                }
                Session::load(request, cancel, on_stage)
            },
        )));
        let sink = Arc::new(CollectCompareSink::default());
        let ack = service
            .open_compare(CompareSource::Job { job_id }, sink.clone())
            .expect("the load starts");
        wait_until("the load entered the seam", || {
            gate.entered.load(Ordering::Relaxed)
        });
        service.close_compare().expect("close cancels the load");
        gate.release();
        std::thread::sleep(Duration::from_millis(400));
        assert!(service.get_compare_state().is_none());
        assert!(
            !sink.events().iter().any(|event| matches!(
                event,
                CompareEvent::State { .. } | CompareEvent::Failed { .. }
            )),
            "events after the cancel: {:?}",
            sink.events()
        );
        let _ = ack;
    }

    #[test]
    fn compare_close_sets_the_load_cancel_flag_before_the_gate_releases() {
        let work = TestWorkspace::new("close-sets-flag");
        let service = test_service(&work);
        service.set_compare_attach_seam(Some(null_attach_seam()));
        let (input, output) = pair_files(&work, "pair", 0.5);
        let (job_id, _history_id) =
            seed_finished_job(&service, &input, &output, true, Some(CPU_LINE));
        let entered = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let saw_cancel = Arc::new(AtomicBool::new(false));
        let seam_entered = entered.clone();
        let seam_release = release.clone();
        let seam_saw = saw_cancel.clone();
        service.set_compare_load_seam(Some(Arc::new(
            move |request: &LoadRequest, cancel: &AtomicBool, on_stage: &dyn Fn(LoadStage)| {
                seam_entered.store(true, Ordering::Relaxed);
                while !seam_release.load(Ordering::Relaxed) {
                    if cancel.load(Ordering::Relaxed) {
                        seam_saw.store(true, Ordering::Relaxed);
                        return Err(LoadError::Cancelled {
                            stage: LoadStage::DecodingInput,
                        });
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                Session::load(request, cancel, on_stage)
            },
        )));
        let sink = Arc::new(CollectCompareSink::default());
        let ack = service
            .open_compare(CompareSource::Job { job_id }, sink.clone())
            .expect("the load starts");
        wait_until("the load entered the seam", || {
            entered.load(Ordering::Relaxed)
        });
        service.close_compare().expect("close during the load");
        let start = Instant::now();
        while !saw_cancel.load(Ordering::Relaxed) && start.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            saw_cancel.load(Ordering::Relaxed),
            "the load seam never saw the cancel flag while the gate stayed shut"
        );
        assert!(
            !release.load(Ordering::Relaxed),
            "the seam stopped on the flag, not on the gate"
        );
        release.store(true, Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(300));
        assert!(
            !sink.events().iter().any(|event| matches!(
                event,
                CompareEvent::State { .. } | CompareEvent::Failed { .. }
            )),
            "events after the cancel: {:?}",
            sink.events()
        );
        assert_eq!(
            sink.events()
                .iter()
                .filter(|event| matches!(
                    event,
                    CompareEvent::Closed { session_id, .. } if *session_id == ack.session_id
                ))
                .count(),
            1,
            "events: {:?}",
            sink.events()
        );
    }

    #[test]
    fn compare_close_during_the_load_sends_one_closed_event() {
        let work = TestWorkspace::new("close-during-load");
        let service = test_service(&work);
        service.set_compare_attach_seam(Some(null_attach_seam()));
        let (input, output) = pair_files(&work, "pair", 0.5);
        let (job_id, _history_id) =
            seed_finished_job(&service, &input, &output, true, Some(CPU_LINE));
        let gate = LoadGate::new();
        let seam_gate = gate.clone();
        service.set_compare_load_seam(Some(Arc::new(
            move |request: &LoadRequest, cancel: &AtomicBool, on_stage: &dyn Fn(LoadStage)| {
                seam_gate.wait();
                if cancel.load(Ordering::Relaxed) {
                    return Err(LoadError::Cancelled {
                        stage: LoadStage::DecodingInput,
                    });
                }
                Session::load(request, cancel, on_stage)
            },
        )));
        let sink = Arc::new(CollectCompareSink::default());
        let ack = service
            .open_compare(CompareSource::Job { job_id }, sink.clone())
            .expect("the load starts");
        wait_until("the load entered the seam", || {
            gate.entered.load(Ordering::Relaxed)
        });
        service.close_compare().expect("close during the load");
        let closed_count = |sink: &CollectCompareSink| {
            sink.events()
                .iter()
                .filter(|event| {
                    matches!(
                        event,
                        CompareEvent::Closed { session_id, reason }
                            if *session_id == ack.session_id && *reason == CompareClosedReason::Closed
                    )
                })
                .count()
        };
        let start = Instant::now();
        while closed_count(&sink) == 0 && start.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(closed_count(&sink), 1, "events: {:?}", sink.events());
        gate.release();
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(closed_count(&sink), 1, "events: {:?}", sink.events());
        service.close_compare().expect("a second close passes");
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(closed_count(&sink), 1, "events: {:?}", sink.events());
    }

    #[test]
    fn compare_attach_during_the_load_moves_the_events_to_the_new_channel() {
        let work = TestWorkspace::new("attach-during-load");
        let service = test_service(&work);
        service.set_compare_attach_seam(Some(null_attach_seam()));
        let (input, output) = pair_files(&work, "pair", 0.5);
        let (job_id, _history_id) =
            seed_finished_job(&service, &input, &output, true, Some(CPU_LINE));
        assert!(service
            .attach_compare(Arc::new(CollectCompareSink::default()))
            .expect("attach with no compare")
            .is_none());
        let gate = LoadGate::new();
        let seam_gate = gate.clone();
        service.set_compare_load_seam(Some(Arc::new(
            move |request: &LoadRequest, cancel: &AtomicBool, on_stage: &dyn Fn(LoadStage)| {
                on_stage(LoadStage::DecodingInput);
                seam_gate.wait();
                Session::load(request, cancel, on_stage)
            },
        )));
        let old_sink = Arc::new(CollectCompareSink::default());
        let ack = service
            .open_compare(CompareSource::Job { job_id }, old_sink.clone())
            .expect("the load starts");
        wait_until("the load entered the seam", || {
            gate.entered.load(Ordering::Relaxed)
        });

        // A running load reads apart from no compare.
        let during = service
            .get_compare_state()
            .expect("a running load has a placeholder state");
        assert_eq!(during.session_id, ack.session_id);
        assert_eq!(during.length_ms, 0);
        assert!(!during.playing);

        let new_sink = Arc::new(CollectCompareSink::default());
        let attached = service
            .attach_compare(new_sink.clone())
            .expect("attach during the load");
        assert_eq!(attached, Some(ack.session_id));
        assert_eq!(
            new_sink.events(),
            vec![CompareEvent::Loading {
                session_id: ack.session_id,
                stage: CompareLoadStage::DecodingInput,
            }],
            "the current stage arrives at once"
        );
        let old_count = old_sink.events().len();

        gate.release();
        wait_for_state(&new_sink, ack.session_id);
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(
            old_sink.events().len(),
            old_count,
            "the old channel keeps nothing after the attach: {:?}",
            old_sink.events()
        );
        assert!(
            !old_sink
                .events()
                .iter()
                .any(|event| matches!(event, CompareEvent::State { .. })),
            "the finished session must not arrive on the old channel"
        );
        service.close_compare().expect("close");
    }

    #[test]
    fn compare_a_panic_in_the_load_thread_sends_one_failed_event() {
        let work = TestWorkspace::new("load-panic");
        let service = test_service(&work);
        service.set_compare_attach_seam(Some(null_attach_seam()));
        let (input, output) = pair_files(&work, "pair", 0.5);
        let (job_id, _history_id) =
            seed_finished_job(&service, &input, &output, true, Some(CPU_LINE));
        service.set_compare_load_seam(Some(Arc::new(
            move |_request: &LoadRequest, _cancel: &AtomicBool, _on_stage: &dyn Fn(LoadStage)| {
                panic!("fake load panic for compare")
            },
        )));
        let sink = Arc::new(CollectCompareSink::default());
        let ack = service
            .open_compare(CompareSource::Job { job_id }, sink.clone())
            .expect("the load starts");
        let start = Instant::now();
        let mut failed = None;
        while start.elapsed() < Duration::from_secs(3) {
            for event in sink.events() {
                if let CompareEvent::Failed { session_id, error } = event {
                    if session_id == ack.session_id {
                        failed = Some(error);
                    }
                }
            }
            if failed.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let failed = failed.expect("one failed event arrives");
        assert_eq!(failed.code, ErrorCode::WorkerFailed);
        assert!(
            failed.detail.contains("fake load panic for compare"),
            "detail: {}",
            failed.detail
        );
        assert!(service.get_compare_state().is_none());
        let failed_count = sink
            .events()
            .iter()
            .filter(|event| matches!(event, CompareEvent::Failed { .. }))
            .count();
        assert_eq!(failed_count, 1, "events: {:?}", sink.events());
    }

    #[test]
    fn compare_a_stale_load_never_replaces_a_newer_session() {
        let work = TestWorkspace::new("stale-load");
        let service = test_service(&work);
        service.set_compare_attach_seam(Some(null_attach_seam()));
        let (input1, output1) = pair_files(&work, "pair1", 0.5);
        let (job1, _h1) = seed_finished_job(&service, &input1, &output1, true, Some(CPU_LINE));
        let (input2, output2) = pair_files(&work, "pair2", 0.5);
        let (job2, _h2) = seed_finished_job(&service, &input2, &output2, true, Some(CPU_LINE));
        let gate = LoadGate::new();
        let calls = Arc::new(AtomicI64::new(0));
        let seam_gate = gate.clone();
        let seam_calls = calls.clone();
        service.set_compare_load_seam(Some(Arc::new(
            move |request: &LoadRequest, cancel: &AtomicBool, on_stage: &dyn Fn(LoadStage)| {
                if seam_calls.fetch_add(1, Ordering::Relaxed) == 0 {
                    seam_gate.wait();
                }
                Session::load(request, cancel, on_stage)
            },
        )));
        let sink1 = Arc::new(CollectCompareSink::default());
        let ack1 = service
            .open_compare(CompareSource::Job { job_id: job1 }, sink1.clone())
            .expect("open first");
        wait_until("the first load entered the seam", || {
            gate.entered.load(Ordering::Relaxed)
        });
        let sink2 = Arc::new(CollectCompareSink::default());
        let ack2 = service
            .open_compare(CompareSource::Job { job_id: job2 }, sink2.clone())
            .expect("open second");
        wait_for_state(&sink2, ack2.session_id);

        gate.release();
        std::thread::sleep(Duration::from_millis(500));
        let current = service
            .get_compare_state()
            .expect("the newer session is open");
        assert_eq!(current.session_id, ack2.session_id);
        assert!(
            !sink1
                .events()
                .iter()
                .any(|event| matches!(event, CompareEvent::State { .. })),
            "the stale load sent a state: {:?}",
            sink1.events()
        );
        let _ = ack1;
        service.close_compare().expect("close");
    }

    #[test]
    fn compare_ticker_sends_positions_while_playing_and_stays_quiet_while_paused() {
        let work = TestWorkspace::new("ticker");
        let service = test_service(&work);
        let stop = Arc::new(AtomicBool::new(false));
        struct StopGuard(Arc<AtomicBool>);
        impl Drop for StopGuard {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Relaxed);
            }
        }
        let _guard = StopGuard(stop.clone());
        let seam_stop = stop.clone();
        service.set_compare_attach_seam(Some(Arc::new(
            move |session: &mut Session, _reconnect: bool| {
                let mut engine = session.engine_for(44_100, 2);
                let stop = seam_stop.clone();
                std::thread::spawn(move || {
                    let mut buffer = vec![0f32; 8192];
                    while !stop.load(Ordering::Relaxed) {
                        engine.render(&mut buffer);
                    }
                });
                Ok(melomae_core::playback::DeviceInfo {
                    sample_rate: 44_100,
                    channels: 2,
                    sample_format: "F32".to_string(),
                })
            },
        )));
        let (input, output) = pair_files(&work, "pair", 0.5);
        let (job_id, _history_id) =
            seed_finished_job(&service, &input, &output, true, Some(CPU_LINE));
        let sink = Arc::new(CollectCompareSink::default());
        let ack = service
            .open_compare(CompareSource::Job { job_id }, sink.clone())
            .expect("open");
        wait_for_state(&sink, ack.session_id);
        sink.clear();

        service.compare_play().expect("play");
        wait_until("three advancing positions", || {
            let states = state_events(&sink);
            states.len() >= 3
                && states.windows(3).any(|w| {
                    w[0].position_ms < w[1].position_ms && w[1].position_ms < w[2].position_ms
                })
        });

        service.compare_pause().expect("pause");
        std::thread::sleep(Duration::from_millis(350));
        let settled = sink.events().len();
        std::thread::sleep(Duration::from_millis(350));
        assert_eq!(
            sink.events().len(),
            settled,
            "events while paused must not grow"
        );
        service.close_compare().expect("close");
    }

    #[test]
    fn compare_play_retries_the_default_device_after_a_failure() {
        let work = TestWorkspace::new("device-retry");
        let service = test_service(&work);
        let fail_reconnect = Arc::new(AtomicBool::new(false));
        let saw_reconnect = Arc::new(AtomicBool::new(false));
        let seam_fail = fail_reconnect.clone();
        let seam_saw = saw_reconnect.clone();
        service.set_compare_attach_seam(Some(Arc::new(
            move |_session: &mut Session, reconnect: bool| {
                if reconnect {
                    seam_saw.store(true, Ordering::Relaxed);
                    if seam_fail.load(Ordering::Relaxed) {
                        return Err(DeviceError::StartFailed("device gone".to_string()));
                    }
                }
                Ok(melomae_core::playback::DeviceInfo {
                    sample_rate: 44_100,
                    channels: 2,
                    sample_format: "F32".to_string(),
                })
            },
        )));
        let (input, output) = pair_files(&work, "pair", 0.5);
        let (job_id, _history_id) =
            seed_finished_job(&service, &input, &output, true, Some(CPU_LINE));
        let sink = Arc::new(CollectCompareSink::default());
        let ack = service
            .open_compare(CompareSource::Job { job_id }, sink.clone())
            .expect("open");
        wait_for_state(&sink, ack.session_id);
        sink.clear();

        // Mark the device gone, as the core flags it after a stream error.
        {
            let mut slot = service.compare.slot.lock().expect("slot lock");
            let slot = slot.as_mut().expect("session open");
            slot.device_state = CompareDeviceState::Error;
        }
        fail_reconnect.store(true, Ordering::Relaxed);
        let error = service.compare_play().expect_err("play with a gone device");
        assert_eq!(error.code, ErrorCode::CompareNoDevice);
        assert!(saw_reconnect.load(Ordering::Relaxed));
        let states = state_events(&sink);
        assert_eq!(
            states.last().expect("a state event").device.state,
            CompareDeviceState::Error
        );
        assert_eq!(
            service.get_compare_state().expect("state").device.state,
            CompareDeviceState::Error
        );

        fail_reconnect.store(false, Ordering::Relaxed);
        let played = service
            .compare_play()
            .expect("play retries the default device");
        assert!(played.playing);
        assert_eq!(played.device.state, CompareDeviceState::Ready);
        service.close_compare().expect("close");
    }

    #[test]
    fn compare_error_state_shows_no_stream_fields_and_not_playing() {
        let work = TestWorkspace::new("device-error-view");
        let service = test_service(&work);
        let fail_reconnect = Arc::new(AtomicBool::new(false));
        let seam_fail = fail_reconnect.clone();
        service.set_compare_attach_seam(Some(Arc::new(
            move |_session: &mut Session, reconnect: bool| {
                if reconnect && seam_fail.load(Ordering::Relaxed) {
                    return Err(DeviceError::StartFailed("device gone".to_string()));
                }
                Ok(melomae_core::playback::DeviceInfo {
                    sample_rate: 44_100,
                    channels: 2,
                    sample_format: "F32".to_string(),
                })
            },
        )));
        let (input, output) = pair_files(&work, "pair", 0.5);
        let (job_id, _history_id) =
            seed_finished_job(&service, &input, &output, true, Some(CPU_LINE));
        let sink = Arc::new(CollectCompareSink::default());
        let ack = service
            .open_compare(CompareSource::Job { job_id }, sink.clone())
            .expect("open");
        wait_for_state(&sink, ack.session_id);
        let playing = service.compare_play().expect("play");
        assert!(playing.playing);

        {
            let mut slot = service.compare.slot.lock().expect("slot lock");
            slot.as_mut().expect("session open").device_state = CompareDeviceState::Error;
        }
        let gone = service.get_compare_state().expect("state");
        assert!(
            !gone.playing,
            "playing must read false when the device is gone"
        );
        assert_eq!(gone.device.state, CompareDeviceState::Error);
        assert_eq!(gone.device.sample_rate_hz, None);
        assert_eq!(gone.device.channels, None);
        assert_eq!(gone.device.sample_format, None);

        fail_reconnect.store(true, Ordering::Relaxed);
        let error = service.compare_play().expect_err("play with a gone device");
        assert_eq!(error.code, ErrorCode::CompareNoDevice);
        let after = service
            .get_compare_state()
            .expect("state after the failed play");
        assert!(!after.playing);
        assert_eq!(after.device.sample_rate_hz, None);
        assert_eq!(after.device.channels, None);
        assert_eq!(after.device.sample_format, None);
        service.close_compare().expect("close");
    }

    #[test]
    fn compare_close_and_state_do_not_wait_for_a_hanging_device_open() {
        let work = TestWorkspace::new("hanging-open");
        let service = test_service(&work);
        let entered = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let seam_entered = entered.clone();
        let seam_release = release.clone();
        service.set_compare_attach_seam(Some(Arc::new(
            move |_session: &mut Session, reconnect: bool| {
                if reconnect {
                    seam_entered.store(true, Ordering::Relaxed);
                    while !seam_release.load(Ordering::Relaxed) {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                }
                Ok(melomae_core::playback::DeviceInfo {
                    sample_rate: 44_100,
                    channels: 2,
                    sample_format: "F32".to_string(),
                })
            },
        )));
        let (input, output) = pair_files(&work, "pair", 0.5);
        let (job_id, _history_id) =
            seed_finished_job(&service, &input, &output, true, Some(CPU_LINE));
        let sink = Arc::new(CollectCompareSink::default());
        let ack = service
            .open_compare(CompareSource::Job { job_id }, sink.clone())
            .expect("open");
        wait_for_state(&sink, ack.session_id);
        {
            let mut slot = service.compare.slot.lock().expect("slot lock");
            slot.as_mut().expect("session open").device_state = CompareDeviceState::Error;
        }

        let (play_tx, play_rx) = std::sync::mpsc::channel();
        let play_service = service.clone();
        std::thread::spawn(move || {
            let _ = play_tx.send(play_service.compare_play());
        });
        wait_until("the device open entered the seam", || {
            entered.load(Ordering::Relaxed)
        });

        let (state_tx, state_rx) = std::sync::mpsc::channel();
        let state_service = service.clone();
        std::thread::spawn(move || {
            let _ = state_tx.send(state_service.get_compare_state());
        });
        let state_prompt = state_rx.recv_timeout(Duration::from_secs(2)).is_ok();

        let (close_tx, close_rx) = std::sync::mpsc::channel();
        let close_service = service.clone();
        std::thread::spawn(move || {
            let _ = close_tx.send(close_service.close_compare());
        });
        let close_prompt = close_rx.recv_timeout(Duration::from_secs(2)).is_ok();

        release.store(true, Ordering::Relaxed);
        let play_outcome = play_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("play ends");
        let _ = state_rx.recv_timeout(Duration::from_secs(2));
        let _ = close_rx.recv_timeout(Duration::from_secs(2));

        assert!(state_prompt, "get_compare_state waited for the device open");
        assert!(close_prompt, "close waited for the device open");
        let error = play_outcome.expect_err("the close superseded the play");
        assert_eq!(error.code, ErrorCode::CompareNoSession);
    }

    /// The gate of the fake batch backend. The first restore holds
    /// the batch worker until the test releases it. Peaks record the
    /// restore calls in order, so the test proves job order.
    struct BatchGate {
        entered: AtomicBool,
        release: AtomicBool,
        peaks: Mutex<Vec<f32>>,
    }

    struct BatchGateBackend {
        gate: Arc<BatchGate>,
    }

    impl melomae_core::inference::RestoreBackend for BatchGateBackend {
        fn restore(
            &self,
            channels: &[Vec<f32>],
            _settings: &melomae_core::inference::RestoreSettings,
            progress: &mut dyn FnMut(melomae_core::inference::RestoreProgress),
            cancel: &AtomicBool,
        ) -> Result<melomae_core::inference::RestoreOutcome, melomae_core::inference::InferenceError>
        {
            progress(melomae_core::inference::RestoreProgress {
                chunk: 0,
                chunks: 1,
                channel: 0,
            });
            let peak = channels
                .iter()
                .flat_map(|channel| channel.iter())
                .fold(0.0f32, |loudest, sample| loudest.max(sample.abs()));
            self.gate.peaks.lock().expect("peak list").push(peak);
            self.gate.entered.store(true, Ordering::SeqCst);
            while !self.gate.release.load(Ordering::Relaxed) {
                if cancel.load(Ordering::Relaxed) {
                    return Ok(melomae_core::inference::RestoreOutcome::Cancelled);
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            Ok(melomae_core::inference::RestoreOutcome::Complete(
                channels.to_vec(),
            ))
        }
    }

    struct BatchGateOpener {
        gate: Arc<BatchGate>,
    }

    impl melomae_core::inference::BackendOpener for BatchGateOpener {
        fn gpu_available(&self) -> bool {
            false
        }

        fn open(
            &self,
            _device: melomae_core::inference::Device,
        ) -> Result<
            Box<dyn melomae_core::inference::RestoreBackend>,
            melomae_core::inference::InferenceError,
        > {
            Ok(Box::new(BatchGateBackend {
                gate: self.gate.clone(),
            }))
        }
    }

    #[test]
    fn compare_open_beside_a_running_batch_worker_completes_both_in_order() {
        let work = TestWorkspace::new("during-batch-worker");
        let service = test_service(&work);
        service.set_test_chunk_seconds(4.0);
        service.set_compare_attach_seam(Some(null_attach_seam()));
        let batch_dir = work.dir("batch-in");
        let output_dir = work.dir("batch-out");
        let batch1 = batch_dir.join("batch1.wav");
        let batch2 = batch_dir.join("batch2.wav");
        write_stereo_wav(&batch1, 2.0, 0.8);
        write_stereo_wav(&batch2, 2.0, 0.2);
        let patch =
            serde_json::json!({ "output_folder": output_dir.to_string_lossy().into_owned() });
        service
            .set_settings(patch.as_object().expect("object"))
            .expect("output folder saves");
        let batch_item = |path: &std::path::Path| {
            let text = path.to_string_lossy().into_owned();
            let meta = std::fs::metadata(path).expect("batch input metadata");
            let modified_at = meta
                .modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|span| i64::try_from(span.as_secs()).unwrap_or(0))
                .unwrap_or(0);
            service
                .store_retry(|store| {
                    store.upsert_triage_item(&melomae_core::store::TriageItem {
                        path: text.clone(),
                        size_bytes: i64::try_from(meta.len()).unwrap_or(0),
                        modified_at,
                        analysis_version: 1,
                        container: None,
                        codec: None,
                        bitrate_kbps: None,
                        sample_rate_hz: None,
                        bit_depth: None,
                        duration_seconds: None,
                        spectral_cutoff_hz: None,
                        verdict: melomae_core::store::Verdict::Restore,
                        reason: None,
                        scanned_at: 0,
                    })
                })
                .expect("triage row seeds");
            crate::bridge::BatchItemInput {
                input_root: batch_dir.to_string_lossy().into_owned(),
                input_path: text,
                restore_enabled: true,
            }
        };
        let gate = Arc::new(BatchGate {
            entered: AtomicBool::new(false),
            release: AtomicBool::new(false),
            peaks: Mutex::new(Vec::new()),
        });
        let batch_sink = Arc::new(crate::bridge::CollectSink::default());
        service
            .start_batch_with_opener(
                vec![batch_item(&batch1), batch_item(&batch2)],
                Arc::new(BatchGateOpener { gate: gate.clone() }),
                batch_sink.clone(),
            )
            .expect("batch starts");
        wait_until("the batch worker entered the restore", || {
            gate.entered.load(Ordering::Relaxed)
        });

        let recorded_budget = Arc::new(Mutex::new(None::<u64>));
        let recorded_available = Arc::new(Mutex::new(0u64));
        let seam_budget = recorded_budget.clone();
        let seam_available = recorded_available.clone();
        service.set_compare_load_seam(Some(Arc::new(
            move |request: &LoadRequest, cancel: &AtomicBool, on_stage: &dyn Fn(LoadStage)| {
                let mut system = sysinfo::System::new();
                system.refresh_memory();
                *seam_available.lock().expect("available slot") = system.available_memory();
                *seam_budget.lock().expect("budget slot") = request.memory_budget_bytes;
                Session::load(request, cancel, on_stage)
            },
        )));
        let (input, output) = pair_files(&work, "pair", 0.5);
        let (job_id, _history_id) =
            seed_finished_job(&service, &input, &output, true, Some(CPU_LINE));
        let sink = Arc::new(CollectCompareSink::default());
        let ack = service
            .open_compare(CompareSource::Job { job_id }, sink.clone())
            .expect("open beside the batch");
        wait_for_state(&sink, ack.session_id);

        let budget = recorded_budget
            .lock()
            .expect("budget slot")
            .expect("beside a batch the bridge passes a budget");
        let available = *recorded_available.lock().expect("available slot");
        assert!(
            budget <= 1024 * 1024 * 1024,
            "budget {budget} passes 1 GiB beside a batch"
        );
        let default_now = melomae_core::playback::default_budget_for_available(available);
        let bound = (default_now / 2).max(melomae_core::playback::MIN_MEMORY_BUDGET_BYTES)
            + 64 * 1024 * 1024;
        assert!(
            budget <= bound,
            "budget {budget} beside a default of {default_now} at {available} free bytes"
        );
        {
            let slot = service.batch_slot.lock().expect("batch slot lock");
            assert!(slot.is_some(), "the batch worker still runs");
        }
        assert_eq!(
            gate.peaks.lock().expect("peak list").len(),
            1,
            "the second batch job waits for the first"
        );

        gate.release.store(true, Ordering::Relaxed);
        wait_until("the batch finished event", || {
            batch_sink.events().iter().any(|event| {
                matches!(
                    event.payload,
                    crate::bridge::BridgeEventPayload::BatchFinished { .. }
                )
            })
        });
        let peaks = gate.peaks.lock().expect("peak list").clone();
        assert_eq!(peaks.len(), 2, "both batch jobs ran a restore");
        assert!(peaks[0] > 0.7, "first job peak {}", peaks[0]);
        assert!(peaks[1] < 0.3, "second job peak {}", peaks[1]);
        let jobs = service
            .store_retry(|store| store.jobs())
            .expect("jobs list");
        for name in ["batch1.wav", "batch2.wav"] {
            let job = jobs
                .iter()
                .find(|job| job.input_path.ends_with(name))
                .expect("the batch job row");
            assert_eq!(job.state, melomae_core::store::JobState::Done, "{name}");
        }
        let current = service
            .get_compare_state()
            .expect("the compare stays open beside the batch");
        assert_eq!(current.session_id, ack.session_id);
        assert!(current.length_ms > 0);
        service.close_compare().expect("close");
    }

    #[test]
    fn compare_concurrent_opens_install_only_the_highest_generation() {
        let work = TestWorkspace::new("concurrent-opens");
        let service = test_service(&work);
        service.set_compare_attach_seam(Some(null_attach_seam()));
        let (input, output) = pair_files(&work, "pair", 0.5);
        let (job_id, _history_id) =
            seed_finished_job(&service, &input, &output, true, Some(CPU_LINE));
        const OPENS: usize = 12;
        let barrier = Arc::new(std::sync::Barrier::new(OPENS));
        let seam_barrier = barrier.clone();
        service.set_compare_load_seam(Some(Arc::new(
            move |request: &LoadRequest, cancel: &AtomicBool, on_stage: &dyn Fn(LoadStage)| {
                seam_barrier.wait();
                Session::load(request, cancel, on_stage)
            },
        )));
        let sinks: Vec<Arc<CollectCompareSink>> = (0..OPENS)
            .map(|_| Arc::new(CollectCompareSink::default()))
            .collect();
        let mut handles = Vec::new();
        for sink in &sinks {
            let service = service.clone();
            let sink = sink.clone();
            handles.push(std::thread::spawn(move || {
                service
                    .open_compare(CompareSource::Job { job_id }, sink)
                    .expect("open")
                    .session_id
            }));
        }
        let ids: Vec<i64> = handles
            .into_iter()
            .map(|handle| handle.join().expect("open thread"))
            .collect();
        let highest = *ids.iter().max().expect("an open ran");
        wait_until("the highest generation installs", || {
            service
                .get_compare_state()
                .is_some_and(|state| state.session_id == highest && state.length_ms > 0)
        });
        for (sink, id) in sinks.iter().zip(&ids) {
            if *id == highest {
                continue;
            }
            wait_until("each older channel gets its last event", || {
                sink.events().iter().any(|event| {
                    matches!(
                        event,
                        CompareEvent::Closed { session_id, reason }
                            if *session_id == *id && *reason == CompareClosedReason::Replaced
                    )
                })
            });
        }
        let current = service.get_compare_state().expect("a session is open");
        assert_eq!(current.session_id, highest);
        service.close_compare().expect("close");
    }

    fn process_rss_bytes() -> u64 {
        let mut system = sysinfo::System::new();
        system.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
        let pid = sysinfo::Pid::from_u32(std::process::id());
        system
            .process(pid)
            .map(|process| process.memory())
            .unwrap_or(0)
    }

    #[test]
    fn compare_close_returns_the_buffer_memory() {
        let work = TestWorkspace::new("memory");
        let service = test_service(&work);
        service.set_compare_attach_seam(Some(null_attach_seam()));
        let dir = work.dir("pair");
        let input = dir.join("long.wav");
        let output = dir.join("long_restored.wav");
        // One minute of stereo audio holds 42,336,000 bytes as a pair.
        write_stereo_wav(&input, 60.0, 0.5);
        write_stereo_wav(&output, 60.0, 0.5);
        let (job_id, _history_id) =
            seed_finished_job(&service, &input, &output, true, Some(CPU_LINE));

        let before = process_rss_bytes();
        let sink = Arc::new(CollectCompareSink::default());
        let ack = service
            .open_compare(CompareSource::Job { job_id }, sink.clone())
            .expect("open a one-minute pair");
        let state = wait_for_state(&sink, ack.session_id);
        assert!(
            (59_000..=61_000).contains(&state.length_ms),
            "length {}",
            state.length_ms
        );
        let during = process_rss_bytes();
        service.close_compare().expect("close");
        let mut after = process_rss_bytes();
        let deadline = Instant::now() + Duration::from_secs(5);
        while during.saturating_sub(after) < 10_000_000 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(100));
            after = process_rss_bytes();
        }
        eprintln!("rss before {before}, during {during}, after {after}");
        assert!(service.get_compare_state().is_none());
        assert!(
            during.saturating_sub(after) >= 10_000_000,
            "rss during {during} after {after}: the buffers did not come back"
        );
    }

    /// The one silent smoke run on the real device of this machine.
    /// The buffers hold silence, so no sound plays at any volume.
    /// Run with `--ignored --nocapture`.
    #[test]
    #[ignore = "manual real-device run with silent buffers"]
    fn compare_real_device_smoke_with_silent_buffers() {
        let work = TestWorkspace::new("device-smoke");
        let service = test_service(&work);
        let dir = work.dir("pair");
        let input = dir.join("silent.wav");
        let output = dir.join("silent_restored.wav");
        write_stereo_wav(&input, 2.0, 0.0);
        write_stereo_wav(&output, 2.0, 0.0);
        let (job_id, _history_id) =
            seed_finished_job(&service, &input, &output, true, Some(CPU_LINE));
        let sink = Arc::new(CollectCompareSink::default());
        let ack = service
            .open_compare(CompareSource::Job { job_id }, sink.clone())
            .expect("open");
        let start = Instant::now();
        let mut failed: Option<CommandError> = None;
        while start.elapsed() < Duration::from_secs(10) {
            if let Some(state) = state_events(&sink)
                .into_iter()
                .find(|state| state.session_id == ack.session_id)
            {
                assert_eq!(state.device.state, CompareDeviceState::Ready);
                service.compare_play().expect("play on the real device");
                std::thread::sleep(Duration::from_millis(400));
                let callbacks = {
                    let slot = service.compare.slot.lock().expect("slot lock");
                    slot.as_ref()
                        .expect("session open")
                        .session
                        .callback_count()
                };
                assert!(callbacks > 0, "the device callback must have run");
                service.compare_pause().expect("pause");
                service.close_compare().expect("close");
                return;
            }
            for event in sink.events() {
                if let CompareEvent::Failed { error, .. } = event {
                    failed = Some(error);
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        eprintln!("no device to smoke: {failed:?}");
    }
}
