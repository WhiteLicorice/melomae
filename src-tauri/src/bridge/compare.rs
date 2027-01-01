// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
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
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;
use melomae_core::decode::TARGET_SAMPLE_RATE;
use melomae_core::playback::{
    DeviceError, DeviceInfo, LoadError, LoadRequest, LoadStage, Session, VersionId,
};
use melomae_core::spectrogram::{spectrogram_grid_planes_while, COLUMNS, MAX_HZ, ROWS};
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

/// One blind listening session. The bridge keeps the secret: the
/// slot mapping, the per-trial X slot, and the outcomes stand only
/// here. No view, event, answer, or error reads them out before
/// `compareBlindEnd` builds the result.
struct BlindSession {
    /// What slot A holds in this session.
    slot_a: VersionId,
    /// The slot X matches in the current trial. A or B only.
    x_slot: CompareBlindSlot,
    /// The slot that plays now, as the page sees it.
    playing: CompareBlindSlot,
    /// The current trial. The first trial is 1.
    trial: i64,
    /// One outcome per answered trial, in order.
    outcomes: Vec<bool>,
    /// The draw source of this session.
    rng: fastrand::Rng,
}

impl BlindSession {
    /// Start a session. One draw maps the slots. One draw per
    /// trial picks the slot X matches.
    fn starting(mut rng: fastrand::Rng) -> Self {
        let slot_a = if rng.bool() {
            VersionId::A
        } else {
            VersionId::B
        };
        let mut session = Self {
            slot_a,
            x_slot: CompareBlindSlot::A,
            playing: CompareBlindSlot::X,
            trial: 1,
            outcomes: Vec::new(),
            rng,
        };
        session.draw_x();
        session
    }

    /// Draw the slot X matches for one trial, A or B with the same
    /// chance.
    fn draw_x(&mut self) {
        self.x_slot = if self.rng.bool() {
            CompareBlindSlot::A
        } else {
            CompareBlindSlot::B
        };
    }

    /// The version one slot holds. X holds the version of the slot
    /// it matches this trial.
    fn version_of(&self, slot: CompareBlindSlot) -> VersionId {
        match slot {
            CompareBlindSlot::A => self.slot_a,
            CompareBlindSlot::B => other_version(self.slot_a),
            CompareBlindSlot::X => self.version_of(self.x_slot),
        }
    }

    /// The page view of this session. It names no version.
    fn view(&self) -> CompareBlindView {
        CompareBlindView {
            trial: self.trial,
            slot: self.playing,
        }
    }
}

fn other_version(version: VersionId) -> VersionId {
    match version {
        VersionId::A => VersionId::B,
        VersionId::B => VersionId::A,
    }
}

/// The one-sided p-value `P(X >= correct)` for `trials` trials at
/// one half. Terms anchor at the mode with value 1, so no term
/// overflows or underflows at 1,000 trials. Both sums share the
/// anchor, so their ratio needs no binomial coefficient.
fn blind_p_value(correct: i64, trials: i64) -> f64 {
    if trials <= 0 {
        return 1.0;
    }
    let n = usize::try_from(trials).unwrap_or(usize::MAX);
    let k = usize::try_from(correct.clamp(0, trials)).unwrap_or(0);
    let mode = n.div_ceil(2);
    let mut terms = vec![0.0; n + 1];
    terms[mode] = 1.0;
    for i in (0..mode).rev() {
        terms[i] = terms[i + 1] * ((i + 1) as f64) / ((n - i) as f64);
    }
    for i in (mode + 1)..=n {
        terms[i] = terms[i - 1] * ((n - i + 1) as f64) / (i as f64);
    }
    let total: f64 = terms.iter().sum();
    let tail: f64 = terms[k..].iter().sum();
    (tail / total).clamp(0.0, 1.0)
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
    /// The order number of this view. It rises over all sessions
    /// of the process. The event a command causes shares the
    /// number of its answer. Drop a state with a lower number
    /// than the last one you used.
    pub revision: i64,
    /// Whether playback runs.
    pub playing: bool,
    /// Whether playback reached the end of the longer version.
    pub ended: bool,
    /// The position on the common timeline, in milliseconds.
    pub position_ms: i64,
    /// The session length, in milliseconds. It is the longer version.
    pub length_ms: i64,
    /// The selected version. Null in a blind session. The bridge
    /// keeps the secret: no blind answer names a version.
    pub version: Option<CompareVersion>,
    /// Whether volume matching is on. True in a blind session.
    pub volume_matching: bool,
    /// The gain the player applies to version A, in decibels. The
    /// louder version carries the negative offset while matching is
    /// on. Both values are zero while matching is off. Null in a
    /// blind session.
    pub gain_a_db: Option<f64>,
    /// The gain the player applies to version B, in decibels. Null
    /// in a blind session.
    pub gain_b_db: Option<f64>,
    /// The integrated loudness of version A in LUFS, when measured.
    /// Null in a blind session.
    pub loudness_a_db: Option<f64>,
    /// The integrated loudness of version B in LUFS, when measured.
    /// Null in a blind session.
    pub loudness_b_db: Option<f64>,
    /// The output sound device state.
    pub device: CompareDeviceView,
    /// The blind session state. Null outside a blind session.
    pub blind: Option<CompareBlindView>,
}

/// One slot of a blind session. A and B are the two versions behind
/// the slots. X is the slot that plays until the listener picks A
/// or B to hear. The page never learns which version a slot holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum CompareBlindSlot {
    /// Slot A.
    A,
    /// Slot B.
    B,
    /// The slot that plays now. One random draw per trial picks it.
    X,
}

/// The blind session state in one answer or event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct CompareBlindView {
    /// The current trial. The first trial is 1.
    pub trial: i64,
    /// The slot that plays now.
    pub slot: CompareBlindSlot,
}

/// The result of one blind session, from `compareBlindEnd` only.
/// Nothing before the end tells the page any outcome or mapping.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct CompareBlindResult {
    /// The number of trials whose answer matched the slot that held X.
    pub correct: i64,
    /// The trials answered. An unanswered trial does not count.
    pub trials: i64,
    /// The one-sided p-value, `P(X >= correct)` for `trials` trials
    /// at one half. Null with no answered trial.
    pub p_value: Option<f64>,
    /// One outcome per answered trial, in order. True is correct.
    pub outcomes: Vec<bool>,
    /// What slot A was in this session.
    pub a: CompareVersion,
}

/// The acknowledgement of a compare open. The load runs on its own
/// thread. Its stages and its result arrive as events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct CompareOpenAck {
    /// The session ID of the new session.
    pub session_id: i64,
}

/// One spectrogram pair of the open compare session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct CompareSpectrogram {
    /// The number of time slices over the whole song.
    pub columns: usize,
    /// The number of frequency bands from 0 to `max_hz`.
    pub rows: usize,
    /// The top of the frequency axis in Hertz.
    pub max_hz: u32,
    /// Base64 of `columns * rows` bytes for the source, column by column, lowest band first.
    pub source: String,
    /// The same layout for the restored version.
    pub restored: String,
}

/// The answer of `attachCompare`: the session ID and the source
/// the session opened with. The page reads the name and format
/// from the source after a reload.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct CompareAttachView {
    /// The session ID.
    pub session_id: i64,
    /// The source `openCompare` got for this session.
    pub source: CompareSource,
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

/// A sink for the forced-interleaving probes. While armed, a state
/// send blocks until the test releases it and then reports the
/// channel closed. Other events pass through and collect.
#[cfg(test)]
pub(crate) struct BlockingCompareSink {
    events: Mutex<Vec<CompareEvent>>,
    armed: std::sync::atomic::AtomicBool,
    entered: std::sync::atomic::AtomicBool,
    release: std::sync::atomic::AtomicBool,
}

#[cfg(test)]
impl BlockingCompareSink {
    pub(crate) fn new(armed: bool) -> Self {
        Self {
            events: Mutex::new(Vec::new()),
            armed: std::sync::atomic::AtomicBool::new(armed),
            entered: std::sync::atomic::AtomicBool::new(false),
            release: std::sync::atomic::AtomicBool::new(false),
        }
    }
}

#[cfg(test)]
impl CompareSink for BlockingCompareSink {
    fn send(&self, event: CompareEvent) -> bool {
        use std::sync::atomic::Ordering;
        if self.armed.load(Ordering::Relaxed) && matches!(event, CompareEvent::State { .. }) {
            self.entered.store(true, Ordering::Relaxed);
            while !self.release.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(1));
            }
            self.events
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(event);
            return false;
        }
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

/// Runs one stream start. Production calls the session start.
pub(crate) type CompareStartSeam =
    Arc<dyn Fn(&mut Session) -> Result<(), DeviceError> + Send + Sync>;

/// One sink behind its send gate, in the hub pattern. Every event
/// takes a number in the state lock hold that decides it. The gate
/// holds its lock across the send, drops an event whose number is
/// not higher than the last delivered one, and reports a dropped
/// event as delivered. Nothing arrives after `closed` on a channel,
/// and numbers rise on each channel.
pub(crate) struct SinkGate {
    inner: Arc<dyn CompareSink>,
    delivered: Mutex<u64>,
}

impl SinkGate {
    fn new(inner: Arc<dyn CompareSink>) -> Self {
        Self {
            inner,
            delivered: Mutex::new(0),
        }
    }

    fn send(&self, seq: u64, event: CompareEvent) -> bool {
        let mut delivered = self
            .delivered
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if seq <= *delivered {
            return true;
        }
        let open = self.inner.send(event);
        if open {
            *delivered = seq;
        }
        open
    }
}

/// The phase of the one compare state. The session field of the
/// state holds a session only in `Ready`. During `Opening` and
/// `Starting` the play thread owns the taken-out session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ComparePhase {
    Empty,
    Loading,
    Ready,
    Opening,
    Starting,
}

/// The one compare state. Every transition checks the generation in
/// the same lock hold. No device call, file call, or sink send runs
/// under this lock.
struct CompareState {
    generation: i64,
    source: Option<CompareSource>,
    phase: ComparePhase,
    stage: Option<LoadStage>,
    cancel: Arc<AtomicBool>,
    volume_matching: bool,
    blind: Option<BlindSession>,
    sink: Option<Arc<SinkGate>>,
    session: Option<Session>,
    device_state: CompareDeviceState,
    device_info: Option<DeviceInfo>,
    last_view: Option<CompareStateView>,
    last_sent_key: Option<StateKey>,
    next_seq: u64,
    spectrogram: Option<Arc<CompareSpectrogram>>,
}

impl CompareState {
    fn fresh() -> Self {
        Self {
            generation: 0,
            source: None,
            phase: ComparePhase::Empty,
            stage: None,
            cancel: Arc::new(AtomicBool::new(false)),
            volume_matching: false,
            blind: None,
            sink: None,
            session: None,
            device_state: CompareDeviceState::Unavailable,
            device_info: None,
            last_view: None,
            last_sent_key: None,
            next_seq: 0,
            spectrogram: None,
        }
    }

    fn take_seq(&mut self) -> u64 {
        self.next_seq += 1;
        self.next_seq
    }

    /// The view of this state. `Ready` builds a live view and
    /// records it as the last view. `Opening` and `Starting` return
    /// the last real view. `Loading` returns the placeholder.
    fn view(&mut self) -> Option<CompareStateView> {
        match self.phase {
            ComparePhase::Empty => None,
            ComparePhase::Loading => Some(CompareStateView {
                session_id: self.generation,
                revision: i64::try_from(self.take_seq()).unwrap_or(i64::MAX),
                playing: false,
                ended: false,
                position_ms: 0,
                length_ms: 0,
                version: Some(CompareVersion::A),
                volume_matching: self.volume_matching,
                gain_a_db: Some(0.0),
                gain_b_db: Some(0.0),
                loudness_a_db: None,
                loudness_b_db: None,
                device: CompareDeviceView {
                    state: CompareDeviceState::Unavailable,
                    sample_rate_hz: None,
                    channels: None,
                    sample_format: None,
                },
                blind: None,
            }),
            ComparePhase::Ready => {
                let revision = i64::try_from(self.take_seq()).unwrap_or(i64::MAX);
                let session = self.session.as_ref().expect("ready holds a session");
                let blind_view = self.blind.as_ref().map(BlindSession::view);
                let view = state_view(
                    self.generation,
                    revision,
                    session,
                    self.device_state,
                    self.device_info.as_ref(),
                    blind_view,
                );
                self.last_view = Some(view.clone());
                Some(view)
            }
            ComparePhase::Opening | ComparePhase::Starting => self.last_view.clone(),
        }
    }

    /// Stand empty and hand out the sink with a fresh number for the
    /// closing or failed event. The caller sends after the lock.
    fn take_closing(&mut self) -> Option<(Arc<SinkGate>, u64)> {
        let gate = self.sink.take()?;
        self.source = None;
        self.blind = None;
        self.phase = ComparePhase::Empty;
        self.stage = None;
        self.last_view = None;
        self.last_sent_key = None;
        self.spectrogram = None;
        let seq = self.take_seq();
        Some((gate, seq))
    }
}

/// Runs at the start of a load thread, before the budget read.
/// Production holds no hook. Tests gate the load start with it.
pub(crate) type CompareLoadStartSeam = Arc<dyn Fn() + Send + Sync>;

/// Runs at the start of a spectrogram compute, after the state lock is
/// released. Production holds no hook. Tests gate the compute with it.
pub(crate) type CompareSpectrogramStartSeam = Arc<dyn Fn() + Send + Sync>;

/// Runs before each spectrogram column. Production holds no hook. Tests
/// gate the compute between columns with it.
pub(crate) type CompareSpectrogramColumnSeam = Arc<dyn Fn() + Send + Sync>;

/// The compare state one bridge service owns. One session at a time.
pub struct CompareShared {
    state: Mutex<CompareState>,
    changed: Condvar,
    batch_slot: Arc<Mutex<Option<super::RunningBatch>>>,
    attach_seam: Mutex<Option<CompareAttachSeam>>,
    load_seam: Mutex<Option<CompareLoadSeam>>,
    load_start_seam: Mutex<Option<CompareLoadStartSeam>>,
    start_seam: Mutex<Option<CompareStartSeam>>,
    blind_seed: Mutex<Option<u64>>,
    spectrogram_start_seam: Mutex<Option<CompareSpectrogramStartSeam>>,
    spectrogram_column_seam: Mutex<Option<CompareSpectrogramColumnSeam>>,
}

/// The parts of one state view the event dedup compares. The ticker
/// sends a state only when its key differs from the last sent key.
pub(crate) type StateKey = (
    i64,
    bool,
    bool,
    i64,
    Option<CompareVersion>,
    bool,
    CompareDeviceState,
    Option<u32>,
    Option<u16>,
    Option<String>,
);

impl CompareShared {
    /// A shared compare state with no session. The batch slot is
    /// the service slot, held by arc so the load thread can read
    /// the batch state at the start of the load.
    pub fn new(batch_slot: Arc<Mutex<Option<super::RunningBatch>>>) -> Self {
        Self {
            state: Mutex::new(CompareState::fresh()),
            changed: Condvar::new(),
            batch_slot,
            attach_seam: Mutex::new(None),
            load_seam: Mutex::new(None),
            load_start_seam: Mutex::new(None),
            start_seam: Mutex::new(None),
            blind_seed: Mutex::new(None),
            spectrogram_start_seam: Mutex::new(None),
            spectrogram_column_seam: Mutex::new(None),
        }
    }

    /// The draw source for one blind session. A test seed makes the
    /// whole session reproducible. Production draws a fresh source.
    pub(crate) fn blind_rng(&self) -> fastrand::Rng {
        let seeded = *self
            .blind_seed
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match seeded {
            // Tests only. Production holds no seed.
            Some(seed) => fastrand::Rng::with_seed(seed),
            None => fastrand::Rng::new(),
        }
    }

    /// Run the load start hook, when a test set one.
    pub(crate) fn load_start_hook(&self) {
        let seam = self
            .load_start_seam
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if let Some(seam) = seam {
            seam();
        }
    }

    /// Run the spectrogram start hook, when a test set one.
    pub(crate) fn run_spectrogram_start_hook(&self) {
        let seam = self
            .spectrogram_start_seam
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if let Some(seam) = seam {
            seam();
        }
    }

    /// The spectrogram column hook, when a test set one.
    pub(crate) fn spectrogram_column_seam(&self) -> Option<CompareSpectrogramColumnSeam> {
        self.spectrogram_column_seam
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// The memory budget beside a running batch, read now. With
    /// no batch the load takes no budget from the bridge, and the
    /// core default rule stands.
    pub(crate) fn budget_beside_batch_if_running(&self) -> Option<u64> {
        let batch_runs = self
            .batch_slot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_some();
        batch_runs.then(melomae_core::playback::default_budget_beside_batch)
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, CompareState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(crate) fn is_current(&self, session_id: i64) -> bool {
        self.lock_state().generation == session_id
    }

    /// Record the current load stage. Returns the event number and
    /// the sink gate the stage goes to, when the load still runs.
    pub(crate) fn record_stage(
        &self,
        session_id: i64,
        stage: LoadStage,
    ) -> Option<(u64, Arc<SinkGate>)> {
        let mut state = self.lock_state();
        if state.generation != session_id || state.phase != ComparePhase::Loading {
            return None;
        }
        state.stage = Some(stage);
        let seq = state.take_seq();
        state.sink.clone().map(|gate| (seq, gate))
    }

    /// End the session after a failed send, only when the state
    /// still holds that same sink. Returns the taken-out session.
    /// The caller drops it after this call, with no lock held.
    pub(crate) fn end_if_same_sink(
        &self,
        session_id: i64,
        gate: &Arc<SinkGate>,
    ) -> Option<Session> {
        let taken = {
            let mut state = self.lock_state();
            if state.generation != session_id
                || !state
                    .sink
                    .as_ref()
                    .is_some_and(|held| Arc::ptr_eq(held, gate))
            {
                return None;
            }
            state.cancel.store(true, Ordering::Relaxed);
            let taken = state.session.take();
            state.sink = None;
            state.source = None;
            state.blind = None;
            state.phase = ComparePhase::Empty;
            state.stage = None;
            state.last_view = None;
            state.last_sent_key = None;
            state.spectrogram = None;
            taken
        };
        self.changed.notify_all();
        taken
    }

    /// Send one state event for one generation. A forced send always
    /// goes out and records its key. An unforced send goes out only
    /// when the key changed. The sink resolves from the state in the
    /// lock hold that takes the event number. A failed send ends the
    /// session only when that same sink still stands.
    pub(crate) fn emit_state(&self, session_id: i64, view: &CompareStateView, force: bool) -> bool {
        let key = state_key(view);
        let planned = {
            let mut state = self.lock_state();
            if state.generation != session_id {
                return false;
            }
            if !force && state.last_sent_key.as_ref() == Some(&key) {
                return true;
            }
            state.last_sent_key = Some(key);
            let seq = u64::try_from(view.revision).unwrap_or(u64::MAX);
            state.sink.clone().map(|gate| (seq, gate))
        };
        let Some((seq, gate)) = planned else {
            return false;
        };
        if gate.send(
            seq,
            CompareEvent::State {
                state: view.clone(),
            },
        ) {
            return true;
        }
        let taken = self.end_if_same_sink(session_id, &gate);
        drop_taken_session(taken);
        false
    }

    /// Send the one failed event of a current load or a panicked
    /// load thread. The state stands empty before the send, so a
    /// state read after the event finds no compare.
    pub(crate) fn fail_current(&self, session_id: i64, error: CommandError) {
        let (closing, taken) = {
            let mut state = self.lock_state();
            if state.generation != session_id || state.phase == ComparePhase::Empty {
                (None, None)
            } else {
                state.cancel.store(true, Ordering::Relaxed);
                let taken = state.session.take();
                let closing = state.take_closing();
                (closing, taken)
            }
        };
        self.changed.notify_all();
        if let Some((gate, seq)) = closing {
            let _ = gate.send(seq, CompareEvent::Failed { session_id, error });
        }
        drop_taken_session(taken);
    }

    /// Wait until a session stands ready. Commands wait here while
    /// a device open or a stream start runs. Every transition wakes
    /// the waiters. A close or a new open wakes them with no session.
    pub(crate) fn wait_ready(&self) -> Result<i64, CommandError> {
        let mut state = self.lock_state();
        loop {
            match state.phase {
                ComparePhase::Ready => return Ok(state.generation),
                ComparePhase::Opening | ComparePhase::Starting => {
                    state = self
                        .changed
                        .wait(state)
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                }
                ComparePhase::Empty | ComparePhase::Loading => return Err(no_session()),
            }
        }
    }

    /// The view of one generation for the ticker, when it stands.
    pub(crate) fn ticker_view(&self, session_id: i64) -> Option<CompareStateView> {
        let mut state = self.lock_state();
        if state.generation != session_id {
            return None;
        }
        state.view()
    }

    /// Install a device state for tests that stand in for a core
    /// device failure.
    #[cfg(test)]
    pub(crate) fn set_device_state_for_test(&self, device_state: CompareDeviceState) {
        let mut state = self.lock_state();
        if state.session.is_some() {
            state.device_state = device_state;
        }
    }

    /// Seek the open session for tests that drive the ticker with
    /// no device rendering.
    #[cfg(test)]
    pub(crate) fn seek_for_test(&self, frames: u64) {
        let mut state = self.lock_state();
        if let Some(session) = state.session.as_mut() {
            session.seek_to(frames);
        }
    }

    /// The device callback count of the open session, for tests.
    #[cfg(test)]
    pub(crate) fn callback_count_for_test(&self) -> u64 {
        let state = self.lock_state();
        state
            .session
            .as_ref()
            .expect("session open")
            .callback_count()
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

    /// Start the stream of one taken-out session. The playing bit
    /// stays clear, so the start sounds nothing.
    pub(crate) fn start_stream(&self, session: &mut Session) -> Result<(), DeviceError> {
        let seam = self
            .start_seam
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        match seam {
            Some(seam) => seam(session),
            None => session.start_stream(),
        }
    }
}

impl Default for CompareShared {
    fn default() -> Self {
        Self::new(Arc::new(Mutex::new(None)))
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

fn not_blind() -> CommandError {
    CommandError::new(ErrorCode::CompareNotBlind, "no blind session is running")
}

fn blind_active() -> CommandError {
    CommandError::new(ErrorCode::CompareBlindActive, "a blind session is running")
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
    revision: i64,
    session: &Session,
    device_state: CompareDeviceState,
    device_info: Option<&DeviceInfo>,
    blind: Option<CompareBlindView>,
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
        revision,
        playing: state.playing && stream_open,
        ended: state.ended,
        position_ms: frames_to_ms(state.position_frames),
        length_ms: frames_to_ms(state.length_frames),
        // A blind session masks every version trace. The bridge
        // holds the secret, so no field here can carry it out.
        version: if blind.is_some() {
            None
        } else {
            Some(state.active_version.into())
        },
        volume_matching: blind.is_some() || state.volume_matching,
        gain_a_db: if blind.is_some() {
            None
        } else {
            Some(gain_a_db)
        },
        gain_b_db: if blind.is_some() {
            None
        } else {
            Some(gain_b_db)
        },
        loudness_a_db: if blind.is_some() {
            None
        } else {
            state.loudness_a_db
        },
        loudness_b_db: if blind.is_some() {
            None
        } else {
            state.loudness_b_db
        },
        device: CompareDeviceView {
            state: device_state,
            sample_rate_hz,
            channels,
            sample_format,
        },
        blind,
    }
}

/// Map one load failure to its typed command error. The too-long
/// message names the longest compare this budget holds, computed at
/// 44.1 kHz stereo f32, the basis of ticket 23.
/// The file name of one path, for a user message. A path with no
/// file name keeps its full text.
fn file_name_of(path: &Path) -> String {
    match path.file_name() {
        Some(name) => name.to_string_lossy().into_owned(),
        None => path.to_string_lossy().into_owned(),
    }
}

/// Give one typed error the fixed text that names its file. The
/// code and the detail stay as built.
fn with_file_message(mut error: CommandError, message: String) -> CommandError {
    error.message = message;
    error
}

fn load_error_to_command(error: LoadError) -> CommandError {
    match error {
        LoadError::InputMissing { path } => with_file_message(
            CommandError::new(
                ErrorCode::CompareInputMissing,
                format!("input file missing: {}", display_path(&path)),
            ),
            format!(
                "Melomae cannot find the original file \"{}\". Put the file back, then try again.",
                file_name_of(&path)
            ),
        ),
        LoadError::OutputMissing { path } => with_file_message(
            CommandError::new(
                ErrorCode::CompareOutputMissing,
                format!("output file missing: {}", display_path(&path)),
            ),
            format!(
                "Melomae cannot find the restored file \"{}\". Run the restore again to compare.",
                file_name_of(&path)
            ),
        ),
        LoadError::InputChanged {
            path,
            expected,
            actual,
        } => with_file_message(
            CommandError::new(
                ErrorCode::CompareInputChanged,
                format!(
                    "input file changed: {} (expected {expected}, found {actual})",
                    display_path(&path)
                ),
            ),
            format!(
                "The original file \"{}\" changed since that restore. Run the restore again to compare.",
                file_name_of(&path)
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
        LoadError::DecodeFailed {
            path,
            stage,
            reason,
        } => {
            let side = if stage == LoadStage::DecodingOutput {
                "restored"
            } else {
                "original"
            };
            with_file_message(
                CommandError::new(
                    ErrorCode::CompareDecodeFailed,
                    format!("decode failed for {}: {reason}", display_path(&path)),
                ),
                format!(
                    "Melomae cannot read the {side} file \"{}\". Open the file in another player to check it.",
                    file_name_of(&path)
                ),
            )
        }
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
        AvailabilityBlock::InputMissing => with_file_message(
            CommandError::new(
                ErrorCode::CompareInputMissing,
                format!("input file missing: {}", display_path(input_path)),
            ),
            format!(
                "Melomae cannot find the original file \"{}\". Put the file back, then try again.",
                file_name_of(input_path)
            ),
        ),
        AvailabilityBlock::OutputMissing => with_file_message(
            CommandError::new(
                ErrorCode::CompareOutputMissing,
                format!("output file missing: {}", display_path(output_path)),
            ),
            format!(
                "Melomae cannot find the restored file \"{}\". Run the restore again to compare.",
                file_name_of(output_path)
            ),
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
            let job = service.store_read_retry(|store| store.job(job_id))?;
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
                .store_read_retry(|store| store.history_entry(history_id))?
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

/// Send the position about ten times per second while it changes.
/// The thread ends when the generation moves on or the state stands
/// empty. A failed send ends the session only when the same sink
/// still stands, inside `emit_state`.
fn spawn_ticker(shared: Arc<CompareShared>, session_id: i64) {
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_millis(100));
        let Some(view) = shared.ticker_view(session_id) else {
            break;
        };
        let _ = shared.emit_state(session_id, &view, false);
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
        shared.fail_current(session_id, error);
    }
}

fn run_load_inner(
    shared: Arc<CompareShared>,
    session_id: i64,
    mut request: LoadRequest,
    cancel: Arc<AtomicBool>,
) {
    // The batch state and the budget read here, at the start of
    // the load. A batch that starts after this is accepted: it
    // sizes itself from the free memory of its own start moment.
    shared.load_start_hook();
    request.memory_budget_bytes = shared.budget_beside_batch_if_running();
    let stage_shared = shared.clone();
    let on_stage = move |stage: LoadStage| {
        if let Some((seq, gate)) = stage_shared.record_stage(session_id, stage) {
            if !gate.send(
                seq,
                CompareEvent::Loading {
                    session_id,
                    stage: stage.into(),
                },
            ) {
                let taken = stage_shared.end_if_same_sink(session_id, &gate);
                drop_taken_session(taken);
            }
        }
    };
    let mut session = match shared.load(&request, &cancel, &on_stage) {
        Ok(session) => session,
        Err(error) => {
            shared.fail_current(session_id, load_error_to_command(error));
            return;
        }
    };
    if !shared.is_current(session_id) {
        return;
    }
    let info = match shared.attach(&mut session, false) {
        Ok(info) => info,
        Err(error) => {
            shared.fail_current(session_id, device_error_to_command(error));
            return;
        }
    };
    let view = {
        let mut state = shared.lock_state();
        if state.generation != session_id || state.phase != ComparePhase::Loading {
            return;
        }
        state.session = Some(session);
        state.device_state = CompareDeviceState::Ready;
        state.device_info = Some(info);
        state.phase = ComparePhase::Ready;
        state.stage = None;
        state.view().expect("ready builds a view")
    };
    shared.changed.notify_all();
    shared.emit_state(session_id, &view, true);
    spawn_ticker(shared, session_id);
}

/// Drop the session taken out of the compare state, outside every
/// lock. The caller sends Closed first, so no drop can stand ahead
/// of it. A panic in the drop (a device stream drop can panic) is
/// caught here. It reaches no caller and loses no event.
fn drop_taken_session(session: Option<Session>) {
    if let Some(taken) = session {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || drop(taken)));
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
        let attach_source = source;
        let resolved = resolve_compare_source(self, source)?;
        let volume_matching = self.get_settings()?.volume_matching;
        // The budget beside a batch is read on the load thread at
        // the start of the load, not here.
        let request = LoadRequest {
            input_path: resolved.input_path,
            output_path: resolved.output_path,
            expected_input_sha256: resolved.expected_input_sha256,
            volume_matching,
            memory_budget_bytes: None,
            label_a: None,
            label_b: None,
            x_version: None,
        };
        // One lock hold takes the generation, sets the old cancel
        // flag, and installs the loading state with its sink. Two
        // opens at once serialize here. The later hold wins the
        // higher generation, so no open can strand a newer one.
        let (session_id, cancel, closing, old_session) = {
            let mut state = self.compare.lock_state();
            let old_generation = state.generation;
            state.generation += 1;
            let session_id = state.generation;
            state.cancel.store(true, Ordering::Relaxed);
            let fresh = Arc::new(AtomicBool::new(false));
            let closing = state
                .sink
                .as_ref()
                .map(|gate| (gate.clone(), old_generation));
            let closing = closing.map(|(gate, old_id)| {
                let seq = state.take_seq();
                (gate, seq, old_id)
            });
            let old_session = state.session.take();
            state.phase = ComparePhase::Loading;
            state.blind = None;
            state.source = Some(attach_source);
            state.stage = None;
            state.cancel = fresh.clone();
            state.volume_matching = volume_matching;
            state.sink = Some(Arc::new(SinkGate::new(sink.clone())));
            state.device_state = CompareDeviceState::Unavailable;
            state.device_info = None;
            state.last_view = None;
            state.last_sent_key = None;
            state.spectrogram = None;
            (session_id, fresh, closing, old_session)
        };
        self.compare.changed.notify_all();
        if let Some((gate, seq, old_id)) = closing {
            let _ = gate.send(
                seq,
                CompareEvent::Closed {
                    session_id: old_id,
                    reason: CompareClosedReason::Replaced,
                },
            );
        }
        drop_taken_session(old_session);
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
        let (closing, old_session) = {
            let mut state = self.compare.lock_state();
            let old_id = state.generation;
            state.generation += 1;
            state.cancel.store(true, Ordering::Relaxed);
            let closing = state.take_closing().map(|(gate, seq)| (gate, seq, old_id));
            let old_session = state.session.take();
            state.device_state = CompareDeviceState::Unavailable;
            state.device_info = None;
            (closing, old_session)
        };
        self.compare.changed.notify_all();
        if let Some((gate, seq, old_id)) = closing {
            let _ = gate.send(
                seq,
                CompareEvent::Closed {
                    session_id: old_id,
                    reason: CompareClosedReason::Closed,
                },
            );
        }
        drop_taken_session(old_session);
        Ok(())
    }

    /// Attach a new sink after a page reload. An installed session
    /// sends its state at once. A running load sends its current
    /// stage at once, when the load has reported one, and every
    /// later event follows the new channel. During a device open or
    /// a stream start the last real view goes out at once. Returns
    /// the session ID, or `None` when no compare runs.
    pub fn attach_compare(
        &self,
        sink: Arc<dyn CompareSink>,
    ) -> Result<Option<CompareAttachView>, CommandError> {
        enum Attached {
            State(CompareAttachView, Arc<SinkGate>, CompareStateView),
            Loading(CompareAttachView, u64, Arc<SinkGate>, Option<LoadStage>),
        }
        let attached = {
            let mut state = self.compare.lock_state();
            if state.phase == ComparePhase::Empty {
                None
            } else {
                let gate = Arc::new(SinkGate::new(sink));
                state.sink = Some(gate.clone());
                let answer = CompareAttachView {
                    session_id: state.generation,
                    source: state.source.expect("a live phase has a source"),
                };
                match state.phase {
                    ComparePhase::Loading => {
                        let seq = state.take_seq();
                        Some(Attached::Loading(answer, seq, gate, state.stage))
                    }
                    ComparePhase::Opening | ComparePhase::Starting => {
                        let mut view = state.view().expect("a live phase has a view");
                        view.revision = i64::try_from(state.take_seq()).unwrap_or(i64::MAX);
                        state.last_view = Some(view.clone());
                        state.last_sent_key = Some(state_key(&view));
                        Some(Attached::State(answer, gate, view))
                    }
                    _ => {
                        let view = state.view().expect("a live phase has a view");
                        state.last_sent_key = Some(state_key(&view));
                        Some(Attached::State(answer, gate, view))
                    }
                }
            }
        };
        match attached {
            Some(Attached::State(answer, gate, view)) => {
                let session_id = answer.session_id;
                let seq = u64::try_from(view.revision).unwrap_or(u64::MAX);
                if !gate.send(seq, CompareEvent::State { state: view }) {
                    let taken = self.compare.end_if_same_sink(session_id, &gate);
                    drop_taken_session(taken);
                }
                Ok(Some(answer))
            }
            Some(Attached::Loading(answer, seq, gate, Some(stage))) => {
                let session_id = answer.session_id;
                if !gate.send(
                    seq,
                    CompareEvent::Loading {
                        session_id,
                        stage: stage.into(),
                    },
                ) {
                    let taken = self.compare.end_if_same_sink(session_id, &gate);
                    drop_taken_session(taken);
                }
                Ok(Some(answer))
            }
            Some(Attached::Loading(answer, _, _, None)) => Ok(Some(answer)),
            None => Ok(None),
        }
    }

    /// The current compare state. A running load reads as a
    /// placeholder with length zero, so a poll tells a load apart
    /// from no compare. During a device open or a stream start the
    /// last real view stands. `None` means no compare runs.
    pub fn get_compare_state(&self) -> Option<CompareStateView> {
        self.compare.lock_state().view()
    }

    /// The spectrogram pair of the ready compare session. The first
    /// call computes it from the buffers the session holds and keeps
    /// it for the session. A blind session returns `compare_blind_active`
    /// and no data. No state lock stands while the compute runs.
    pub fn get_compare_spectrogram(&self) -> Result<CompareSpectrogram, CommandError> {
        let generation = self.compare.wait_ready()?;
        let (source_planes, restored_planes, total_frames, cancel) = {
            let state = self.compare.lock_state();
            if state.generation != generation
                || state.phase != ComparePhase::Ready
                || state.session.is_none()
            {
                return Err(no_session());
            }
            if state.blind.is_some() {
                return Err(blind_active());
            }
            let kept = state.spectrogram.clone();
            if let Some(kept) = kept {
                drop(state);
                return Ok(kept.as_ref().clone());
            }
            let session = state.session.as_ref().expect("ready holds a session");
            let (frames_a, frames_b) = session.lengths();
            let total_frames = usize::try_from(frames_a.max(frames_b)).unwrap_or(usize::MAX);
            let (source_planes, restored_planes) = session.spectrogram_planes();
            (
                source_planes,
                restored_planes,
                total_frames,
                state.cancel.clone(),
            )
        };
        self.compare.run_spectrogram_start_hook();
        let column_seam = self.compare.spectrogram_column_seam();
        let mut keep_going = || {
            if cancel.load(Ordering::Relaxed) {
                return false;
            }
            if let Some(seam) = &column_seam {
                seam();
            }
            true
        };
        let source = match spectrogram_grid_planes_while(
            TARGET_SAMPLE_RATE,
            &source_planes,
            total_frames,
            &mut keep_going,
        ) {
            Some(grid) => grid,
            None => return Err(no_session()),
        };
        let restored = match spectrogram_grid_planes_while(
            TARGET_SAMPLE_RATE,
            &restored_planes,
            total_frames,
            &mut keep_going,
        ) {
            Some(grid) => grid,
            None => return Err(no_session()),
        };
        let result = CompareSpectrogram {
            columns: COLUMNS,
            rows: ROWS,
            max_hz: MAX_HZ,
            source: BASE64_STANDARD.encode(&source.bytes),
            restored: BASE64_STANDARD.encode(&restored.bytes),
        };
        let mut state = self.compare.lock_state();
        if state.generation != generation
            || state.phase != ComparePhase::Ready
            || state.session.is_none()
        {
            return Err(no_session());
        }
        let stored = Arc::new(result.clone());
        state.spectrogram = Some(stored);
        if state.blind.is_some() {
            return Err(blind_active());
        }
        Ok(result)
    }

    /// Apply one command to the open session, send its state once,
    /// and return that state. A failed apply still sends the state,
    /// so a device failure reaches the page as a typed state before
    /// the typed error returns. The apply runs pure session work
    /// with the lock held. A command that arrives during a device
    /// open or a stream start waits for the ready state.
    fn run_session_command(
        &self,
        apply: impl FnOnce(
            &mut Session,
            &mut CompareDeviceState,
            &mut Option<DeviceInfo>,
        ) -> Result<(), CommandError>,
    ) -> Result<CompareStateView, CommandError> {
        let generation = self.compare.wait_ready()?;
        let (outcome, view) = {
            let mut state = self.compare.lock_state();
            if state.generation != generation || state.phase != ComparePhase::Ready {
                return Err(no_session());
            }
            let CompareState {
                session: session_field,
                device_state,
                device_info,
                ..
            } = &mut *state;
            let session = session_field.as_mut().expect("ready holds a session");
            let outcome = apply(session, device_state, device_info);
            let view = state.view().expect("ready builds a view");
            (outcome, view)
        };
        self.compare.emit_state(generation, &view, true);
        match outcome {
            Ok(()) => Ok(view),
            Err(error) => Err(error),
        }
    }

    /// Play the open compare. A device in the error state retries
    /// the current default device first.
    pub fn compare_play(&self) -> Result<CompareStateView, CommandError> {
        // Play always takes the session out. The device open and
        // the stream start run on the taken-out session with no
        // lock held, so neither stalls a close or a state read.
        // The playing bit clears at take-out and sets in the lock
        // hold of the reinstall, after the generation check passes.
        // A close during the open or the start drops the silent
        // session without a sound.
        let generation = self.compare.wait_ready()?;
        let (mut taken, needs_reconnect, taken_device_state, taken_device_info) = {
            let mut state = self.compare.lock_state();
            if state.generation != generation || state.phase != ComparePhase::Ready {
                return Err(no_session());
            }
            let session = state.session.as_ref().expect("ready holds a session");
            let needs_reconnect =
                state.device_state != CompareDeviceState::Ready || session.state().device_error;
            state.phase = if needs_reconnect {
                ComparePhase::Opening
            } else {
                ComparePhase::Starting
            };
            let taken = state.session.take().expect("ready holds a session");
            let device_state = state.device_state;
            let device_info = state.device_info.take();
            (taken, needs_reconnect, device_state, device_info)
        };
        self.compare.changed.notify_all();
        // The device work runs under a panic guard, as the load
        // does. A panic in the open or the start must not strand
        // the taken-out session: the waiters on the condvar would
        // wait for a reinstall that never comes. The guard turns
        // the panic into the device failure below. The reinstall
        // then stands the session as Ready with the device in
        // error, wakes the waiters, and sends its one state. A
        // close or a new open in the same moment still wins,
        // because the reinstall checks the generation first.
        let device_work = std::panic::AssertUnwindSafe(|| {
            let _ = taken.pause();
            let mut failure: Option<CommandError> = None;
            let mut device_state = taken_device_state;
            let mut device_info = taken_device_info;
            if needs_reconnect {
                match self.compare.attach(&mut taken, true) {
                    Ok(info) => {
                        device_state = CompareDeviceState::Ready;
                        device_info = Some(info);
                    }
                    Err(error) => {
                        device_state = CompareDeviceState::Error;
                        device_info = None;
                        failure = Some(device_error_to_command(error));
                    }
                }
            }
            if failure.is_none() {
                if let Err(error) = self.compare.start_stream(&mut taken) {
                    device_state = CompareDeviceState::Error;
                    device_info = None;
                    failure = Some(device_error_to_command(error));
                }
            }
            (device_state, device_info, failure)
        });
        let (device_state, device_info, failure) = match std::panic::catch_unwind(device_work) {
            Ok(done) => done,
            Err(_) => {
                // The code keeps the batch-shaped default text. This
                // is a compare, so the message speaks of playback.
                let mut error = CommandError::new(
                    ErrorCode::WorkerFailed,
                    "the device open or stream start panicked",
                );
                error.message =
                    "Melomae stopped unexpectedly while starting playback. Press Play again."
                        .to_string();
                (CompareDeviceState::Error, None, Some(error))
            }
        };
        let view = {
            let mut state = self.compare.lock_state();
            if state.generation != generation
                || (state.phase != ComparePhase::Opening && state.phase != ComparePhase::Starting)
                || state.session.is_some()
            {
                None
            } else {
                state.session = Some(taken);
                state.device_state = device_state;
                state.device_info = device_info;
                if failure.is_none() {
                    state
                        .session
                        .as_ref()
                        .expect("the reinstall holds the session")
                        .mark_playing();
                }
                state.phase = ComparePhase::Ready;
                state.view()
            }
        };
        self.compare.changed.notify_all();
        let Some(view) = view else {
            return Err(no_session());
        };
        self.compare.emit_state(generation, &view, true);
        match failure {
            Some(error) => Err(error),
            None => Ok(view),
        }
    }

    /// Pause the open compare.
    pub fn compare_pause(&self) -> Result<CompareStateView, CommandError> {
        self.run_session_command(|session, _state, _info| {
            session
                .pause()
                .map_err(|error| CommandError::new(ErrorCode::Internal, error.to_string()))
        })
    }

    /// Seek to a position in milliseconds. The position clamps to
    /// the session length.
    pub fn compare_seek_to(&self, position_ms: i64) -> Result<CompareStateView, CommandError> {
        self.run_session_command(|session, _state, _info| {
            session.seek_to(ms_to_frames(position_ms));
            Ok(())
        })
    }

    /// Seek by a signed step in milliseconds. The position clamps to
    /// the session length.
    pub fn compare_seek_by(&self, delta_ms: i64) -> Result<CompareStateView, CommandError> {
        self.run_session_command(|session, _state, _info| {
            session.seek_by(ms_delta_to_frames(delta_ms));
            Ok(())
        })
    }

    /// Select one version at the current position. A blind
    /// session answers `compare_blind_active` and changes nothing.
    pub fn compare_select_version(
        &self,
        version: CompareVersion,
    ) -> Result<CompareStateView, CommandError> {
        let generation = self.compare.wait_ready()?;
        let (outcome, view) = {
            let mut state = self.compare.lock_state();
            if state.generation != generation || state.phase != ComparePhase::Ready {
                return Err(no_session());
            }
            let outcome = if state.blind.is_some() {
                Err(blind_active())
            } else {
                state
                    .session
                    .as_mut()
                    .expect("ready holds a session")
                    .switch_to(version.into());
                Ok(())
            };
            let view = state.view().expect("ready builds a view");
            (outcome, view)
        };
        self.compare.emit_state(generation, &view, true);
        outcome.map(|()| view)
    }

    /// Turn volume matching on or off. The value persists through
    /// the setting of ticket 19 and applies to the open session.
    /// With no ready session the command returns
    /// `compare_no_session` and writes nothing.
    pub fn compare_set_volume_matching(&self, on: bool) -> Result<CompareStateView, CommandError> {
        {
            let state = self.compare.lock_state();
            if state.blind.is_some() {
                return Err(blind_active());
            }
            if state.phase != ComparePhase::Ready || state.session.is_none() {
                return Err(no_session());
            }
        }
        let patch = SettingsPatch {
            output_folder: None,
            output_format: None,
            mp3_bitrate: None,
            ogg_bitrate: None,
            opus_bitrate: None,
            restore_default: None,
            device: None,
            volume_matching: Some(on),
            theme: None,
            extra: serde_json::Map::new(),
        };
        self.set_settings_patch(&patch)?;
        self.run_session_command(|session, _state, _info| {
            session.set_volume_matching(on);
            Ok(())
        })
    }

    /// Start a blind listening session on the ready compare. The
    /// slot starts at X. The position and the play state stay. A
    /// second call returns the present state and changes nothing.
    /// Volume matching turns on for the session. The stored
    /// setting stays as it is.
    pub fn compare_blind_start(&self) -> Result<CompareStateView, CommandError> {
        let generation = self.compare.wait_ready()?;
        let rng = self.compare.blind_rng();
        let (outcome, view) = {
            let mut state = self.compare.lock_state();
            if state.generation != generation || state.phase != ComparePhase::Ready {
                return Err(no_session());
            }
            if state.blind.is_none() {
                let session = BlindSession::starting(rng);
                let first_version = session.version_of(CompareBlindSlot::X);
                state.blind = Some(session);
                state.volume_matching = true;
                let core = state.session.as_mut().expect("ready holds a session");
                core.set_volume_matching(true);
                core.switch_to(first_version);
            }
            let view = state.view().expect("ready builds a view");
            (Ok(()), view)
        };
        self.compare.emit_state(generation, &view, true);
        outcome.map(|()| view)
    }

    /// Play one blind slot at the current position. The switch
    /// keeps the position.
    pub fn compare_blind_select(
        &self,
        slot: CompareBlindSlot,
    ) -> Result<CompareStateView, CommandError> {
        let generation = self.compare.wait_ready()?;
        let (outcome, view) = {
            let mut state = self.compare.lock_state();
            if state.generation != generation || state.phase != ComparePhase::Ready {
                return Err(no_session());
            }
            let outcome = match state.blind.as_mut() {
                Some(blind) => {
                    let version = blind.version_of(slot);
                    blind.playing = slot;
                    state
                        .session
                        .as_mut()
                        .expect("ready holds a session")
                        .switch_to(version);
                    Ok(())
                }
                None => Err(not_blind()),
            };
            let view = state.view().expect("ready builds a view");
            (outcome, view)
        };
        self.compare.emit_state(generation, &view, true);
        outcome.map(|()| view)
    }

    /// Answer the current blind trial with slot A or slot B. The
    /// outcome stays in the bridge. The answer moves to the next
    /// trial and the slot goes back to X. An answer with slot X
    /// records nothing and returns the present state.
    pub fn compare_blind_answer(
        &self,
        slot: CompareBlindSlot,
    ) -> Result<CompareStateView, CommandError> {
        let generation = self.compare.wait_ready()?;
        let (outcome, view) = {
            let mut state = self.compare.lock_state();
            if state.generation != generation || state.phase != ComparePhase::Ready {
                return Err(no_session());
            }
            let outcome = match state.blind.as_mut() {
                Some(blind) => {
                    if slot != CompareBlindSlot::X {
                        let correct = slot == blind.x_slot;
                        blind.outcomes.push(correct);
                        blind.trial += 1;
                        blind.draw_x();
                        blind.playing = CompareBlindSlot::X;
                        let version = blind.version_of(CompareBlindSlot::X);
                        state
                            .session
                            .as_mut()
                            .expect("ready holds a session")
                            .switch_to(version);
                    }
                    Ok(())
                }
                None => Err(not_blind()),
            };
            let view = state.view().expect("ready builds a view");
            (outcome, view)
        };
        self.compare.emit_state(generation, &view, true);
        outcome.map(|()| view)
    }

    /// End the blind session and read its result. An unanswered
    /// trial does not count. The state goes back to the stored
    /// volume matching setting. The state event after the end has
    /// no blind session.
    pub fn compare_blind_end(&self) -> Result<CompareBlindResult, CommandError> {
        // Read the stored setting before the compare lock. The
        // store lock never stands inside the compare lock.
        let setting = self
            .get_settings()
            .map(|settings| settings.volume_matching)
            .unwrap_or(true);
        let generation = self.compare.wait_ready()?;
        let (outcome, view) = {
            let mut state = self.compare.lock_state();
            if state.generation != generation || state.phase != ComparePhase::Ready {
                return Err(no_session());
            }
            let outcome = match state.blind.take() {
                Some(finished) => {
                    state.volume_matching = setting;
                    let core = state.session.as_mut().expect("ready holds a session");
                    // Pause in this same lock hold, before the view
                    // builds. The emitted end state then stands
                    // paused for every play timing: a play that
                    // landed before the end, and a page pause that
                    // failed or never ran. No sound stands behind
                    // the result panel.
                    let _ = core.pause();
                    core.set_volume_matching(setting);
                    let trials = i64::try_from(finished.outcomes.len()).unwrap_or(i64::MAX);
                    let correct =
                        i64::try_from(finished.outcomes.iter().filter(|done| **done).count())
                            .unwrap_or(i64::MAX);
                    Ok(CompareBlindResult {
                        correct,
                        trials,
                        p_value: (trials > 0).then(|| blind_p_value(correct, trials)),
                        outcomes: finished.outcomes,
                        a: finished.slot_a.into(),
                    })
                }
                None => Err(not_blind()),
            };
            let view = state.view().expect("ready builds a view");
            (outcome, view)
        };
        self.compare.emit_state(generation, &view, true);
        outcome
    }

    /// Install the blind draw seed for tests. One seed gives the
    /// same mapping and the same X sequence in every start.
    #[cfg(test)]
    pub fn set_compare_blind_seed(&self, seed: Option<u64>) {
        *self
            .compare
            .blind_seed
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = seed;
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

    /// Install a load start hook seam for tests.
    #[cfg(test)]
    pub fn set_compare_load_start_seam(&self, seam: Option<CompareLoadStartSeam>) {
        *self
            .compare
            .load_start_seam
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = seam;
    }

    /// Install a stream start seam for tests.
    #[cfg(test)]
    pub fn set_compare_start_seam(&self, seam: Option<CompareStartSeam>) {
        *self
            .compare
            .start_seam
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = seam;
    }

    /// Install a spectrogram compute start hook seam for tests.
    #[cfg(test)]
    pub fn set_compare_spectrogram_start_seam(&self, seam: Option<CompareSpectrogramStartSeam>) {
        *self
            .compare
            .spectrogram_start_seam
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = seam;
    }

    /// Install a spectrogram column hook seam for tests.
    #[cfg(test)]
    pub fn set_compare_spectrogram_column_seam(&self, seam: Option<CompareSpectrogramColumnSeam>) {
        *self
            .compare
            .spectrogram_column_seam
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
                    bitrate_kbps: None,
                };
                store.finish_job(
                    id,
                    Some(&row),
                    JobState::Done,
                    None,
                    None,
                    None,
                    &melomae_core::store::JobNotes::default(),
                )?;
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

    /// A device seam whose stream handle panics when the session
    /// drops it.
    pub(crate) fn drop_panicking_attach_seam() -> CompareAttachSeam {
        Arc::new(|session: &mut Session, _reconnect: bool| {
            session.attach_drop_panicking_device_for_test();
            Ok(DeviceInfo {
                sample_rate: 44_100,
                channels: 2,
                sample_format: "F32".to_string(),
            })
        })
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
        assert_eq!(state.version, Some(CompareVersion::A));
        assert!(state.volume_matching);
        assert!(
            (1900..=2100).contains(&state.length_ms),
            "length {}",
            state.length_ms
        );
        assert_eq!(state.position_ms, 0);
        assert_eq!(state.device.state, CompareDeviceState::Ready);
        assert_eq!(state.device.sample_rate_hz, Some(44_100));
        assert_eq!(state.gain_a_db, Some(0.0));
        assert_eq!(state.gain_b_db, Some(0.0));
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
            bitrate_kbps: None,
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
    fn compare_errors_name_the_file() {
        let work = TestWorkspace::new("errors-name-file");
        let service = test_service(&work);
        service.set_compare_attach_seam(Some(null_attach_seam()));

        // A missing input fails the cheap check at open.
        let (input, output) = pair_files(&work, "missing-input", 0.5);
        let (job_id, _history_id) =
            seed_finished_job(&service, &input, &output, true, Some(CPU_LINE));
        std::fs::remove_file(&input).expect("remove the input");
        let error = service
            .open_compare(
                CompareSource::Job { job_id },
                Arc::new(CollectCompareSink::default()),
            )
            .expect_err("a missing input refuses at open");
        assert_eq!(error.code, ErrorCode::CompareInputMissing);
        assert!(
            error.message.contains("song.wav"),
            "message names the input file: {}",
            error.message
        );
        assert!(
            error.message.contains("Put the file back, then try again."),
            "message says what to do: {}",
            error.message
        );

        // An unreadable output fails the load.
        let (input2, output2) = pair_files(&work, "bad-output", 0.5);
        let (job_id2, _history_id2) =
            seed_finished_job(&service, &input2, &output2, true, Some(CPU_LINE));
        std::fs::write(&output2, b"not audio").expect("corrupt the output");
        let sink = Arc::new(CollectCompareSink::default());
        let ack = service
            .open_compare(CompareSource::Job { job_id: job_id2 }, sink.clone())
            .expect("the load starts");
        let failed = wait_for_failed(&sink, ack.session_id);
        assert_eq!(failed.code, ErrorCode::CompareDecodeFailed);
        assert!(
            failed
                .message
                .contains("restored file \"song_restored.wav\""),
            "message names the restored file: {}",
            failed.message
        );
        assert!(
            failed
                .message
                .contains("Open the file in another player to check it."),
            "message says what to do: {}",
            failed.message
        );

        // An unreadable input fails the load on its side.
        let (input3, output3) = pair_files(&work, "bad-input", 0.5);
        let (job_id3, _history_id3) =
            seed_finished_job(&service, &input3, &output3, true, Some(CPU_LINE));
        std::fs::write(&input3, b"not audio").expect("corrupt the input");
        let sink3 = Arc::new(CollectCompareSink::default());
        let ack3 = service
            .open_compare(CompareSource::Job { job_id: job_id3 }, sink3.clone())
            .expect("the load starts");
        let failed3 = wait_for_failed(&sink3, ack3.session_id);
        assert_eq!(failed3.code, ErrorCode::CompareDecodeFailed);
        assert!(
            failed3.message.contains("original file \"song.wav\""),
            "message names the original file: {}",
            failed3.message
        );
        assert!(
            failed3
                .message
                .contains("Open the file in another player to check it."),
            "message says what to do: {}",
            failed3.message
        );

        // A missing output fails the cheap check at open.
        let (input4, output4) = pair_files(&work, "missing-output", 0.5);
        let (job_id4, _history_id4) =
            seed_finished_job(&service, &input4, &output4, true, Some(CPU_LINE));
        std::fs::remove_file(&output4).expect("remove the output");
        let error4 = service
            .open_compare(
                CompareSource::Job { job_id: job_id4 },
                Arc::new(CollectCompareSink::default()),
            )
            .expect_err("a missing output refuses at open");
        assert_eq!(error4.code, ErrorCode::CompareOutputMissing);
        assert!(
            error4
                .message
                .contains("restored file \"song_restored.wav\""),
            "message names the restored file: {}",
            error4.message
        );
        assert!(
            error4.message.contains("Run the restore again to compare."),
            "message says what to do: {}",
            error4.message
        );

        // A changed input fails the load with its next step.
        let (input5, output5) = pair_files(&work, "changed-input", 0.5);
        let (job_id5, _history_id5) =
            seed_finished_job(&service, &input5, &output5, true, Some(CPU_LINE));
        write_stereo_wav(&input5, 2.0, 0.7);
        let sink5 = Arc::new(CollectCompareSink::default());
        let ack5 = service
            .open_compare(CompareSource::Job { job_id: job_id5 }, sink5.clone())
            .expect("the load starts");
        let failed5 = wait_for_failed(&sink5, ack5.session_id);
        assert_eq!(failed5.code, ErrorCode::CompareInputChanged);
        assert!(
            failed5.message.contains("original file \"song.wav\""),
            "message names the original file: {}",
            failed5.message
        );
        assert!(
            failed5
                .message
                .contains("Run the restore again to compare."),
            "message says what to do: {}",
            failed5.message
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
        assert_eq!(switched.version, Some(CompareVersion::B));
        assert!((480..=520).contains(&switched.position_ms));
        service.close_compare().expect("close");
    }

    #[test]
    fn compare_blind_session_masks_versions_and_records_outcomes() {
        let work = TestWorkspace::new("blind-session");
        let service = test_service(&work);
        service.set_compare_attach_seam(Some(null_attach_seam()));
        let (input, output) = pair_files(&work, "pair", 0.5);
        let (job_id, _history_id) =
            seed_finished_job(&service, &input, &output, true, Some(CPU_LINE));
        let sink = Arc::new(CollectCompareSink::default());
        let ack = service
            .open_compare(CompareSource::Job { job_id }, sink.clone())
            .expect("open");
        let normal = wait_for_state(&sink, ack.session_id);
        assert!(
            normal.version.is_some(),
            "the normal player names a version"
        );
        let setting_before = service.get_settings().expect("settings").volume_matching;

        let started = service.compare_blind_start().expect("blind starts");
        assert_eq!(
            started.blind,
            Some(CompareBlindView {
                trial: 1,
                slot: CompareBlindSlot::X,
            })
        );
        assert_eq!(started.version, None, "no version in a blind session");
        assert_eq!(started.gain_a_db, None);
        assert_eq!(started.gain_b_db, None);
        assert_eq!(started.loudness_a_db, None);
        assert_eq!(started.loudness_b_db, None);
        assert!(started.volume_matching, "volume matching stays on");

        let again = service
            .compare_blind_start()
            .expect("a second start returns the present state");
        assert_eq!(again.blind, started.blind);

        let select_error = service
            .compare_select_version(CompareVersion::A)
            .expect_err("the normal select stays off in a blind session");
        assert_eq!(select_error.code, ErrorCode::CompareBlindActive);
        let volume_error = service
            .compare_set_volume_matching(!started.volume_matching)
            .expect_err("the volume switch stays off in a blind session");
        assert_eq!(volume_error.code, ErrorCode::CompareBlindActive);
        assert_eq!(
            service.get_settings().expect("settings").volume_matching,
            setting_before,
            "the blind session writes no setting"
        );

        let slot_a = service
            .compare_blind_select(CompareBlindSlot::A)
            .expect("select slot A");
        assert_eq!(
            slot_a.blind,
            Some(CompareBlindView {
                trial: 1,
                slot: CompareBlindSlot::A,
            })
        );
        assert_eq!(slot_a.version, None);
        let slot_x = service
            .compare_blind_select(CompareBlindSlot::X)
            .expect("select slot X");
        assert_eq!(
            slot_x.blind,
            Some(CompareBlindView {
                trial: 1,
                slot: CompareBlindSlot::X,
            })
        );

        let answered = service
            .compare_blind_answer(CompareBlindSlot::B)
            .expect("answer slot B");
        assert_eq!(
            answered.blind,
            Some(CompareBlindView {
                trial: 2,
                slot: CompareBlindSlot::X,
            })
        );
        assert_eq!(answered.version, None);

        let result = service.compare_blind_end().expect("the blind session ends");
        assert_eq!(result.trials, 1);
        assert_eq!(result.outcomes.len(), 1);
        assert_eq!(
            result.correct,
            i64::from(result.outcomes[0]),
            "the correct count matches the outcomes"
        );
        let p_value = result.p_value.expect("one trial has a p-value");
        if result.outcomes[0] {
            assert!((p_value - 0.5).abs() < 1e-12, "p {p_value}");
        } else {
            assert!((p_value - 1.0).abs() < 1e-12, "p {p_value}");
        }

        let after = service
            .get_compare_state()
            .expect("the compare stays open after the end");
        assert_eq!(after.blind, None, "the state after the end is normal");
        assert!(after.version.is_some(), "the normal player names a version");
        assert_eq!(
            after.volume_matching, setting_before,
            "the state goes back to the stored setting after the end"
        );

        let select_again = service
            .compare_blind_select(CompareBlindSlot::A)
            .expect_err("no blind session runs now");
        assert_eq!(select_again.code, ErrorCode::CompareNotBlind);
        let answer_again = service
            .compare_blind_answer(CompareBlindSlot::A)
            .expect_err("no blind session runs now");
        assert_eq!(answer_again.code, ErrorCode::CompareNotBlind);
        let end_again = service
            .compare_blind_end()
            .expect_err("no blind session runs now");
        assert_eq!(end_again.code, ErrorCode::CompareNotBlind);
        service.close_compare().expect("close");
    }

    #[test]
    fn compare_blind_switch_stays_under_50_ms() {
        let work = TestWorkspace::new("blind-switch-timing");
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
        service.compare_blind_start().expect("blind starts");
        service.compare_seek_to(500).expect("seek");
        service.compare_play().expect("play");
        let started = Instant::now();
        service
            .compare_blind_select(CompareBlindSlot::B)
            .expect("blind select while playing");
        let select_elapsed = started.elapsed();
        let started = Instant::now();
        service
            .compare_blind_answer(CompareBlindSlot::A)
            .expect("blind answer while playing");
        let answer_elapsed = started.elapsed();
        eprintln!("blind switch timings: select {select_elapsed:?}, answer {answer_elapsed:?}");
        assert!(
            select_elapsed < Duration::from_millis(50),
            "blind select took {select_elapsed:?}"
        );
        assert!(
            answer_elapsed < Duration::from_millis(50),
            "blind answer took {answer_elapsed:?}"
        );
        service.compare_blind_end().expect("end");
        service.close_compare().expect("close");
    }

    #[test]
    fn blind_p_value_matches_known_values_and_stays_finite_at_1000_trials() {
        assert!((blind_p_value(9, 10) - 11.0 / 1024.0).abs() < 1e-12);
        assert!((blind_p_value(5, 10) - 638.0 / 1024.0).abs() < 1e-12);
        assert!((blind_p_value(0, 5) - 1.0).abs() < 1e-12);
        assert!((blind_p_value(1, 1) - 0.5).abs() < 1e-12);
        assert!((blind_p_value(0, 1) - 1.0).abs() < 1e-12);
        let middle = blind_p_value(500, 1000);
        assert!(
            middle.is_finite() && (0.50..0.55).contains(&middle),
            "{middle}"
        );
        let extreme = blind_p_value(1000, 1000);
        assert!(
            extreme.is_finite() && extreme > 0.0 && extreme < 1e-300,
            "{extreme}"
        );
        assert!((blind_p_value(0, 1000) - 1.0).abs() < 1e-12);
    }

    #[test]
    fn blind_draws_match_the_mapping_and_x_draws_about_as_often() {
        let mut slot_a_is_version_a = 0;
        for seed in 0..4000 {
            let session = BlindSession::starting(fastrand::Rng::with_seed(seed));
            if session.slot_a == VersionId::A {
                slot_a_is_version_a += 1;
            }
        }
        assert!(
            (1800..=2200).contains(&slot_a_is_version_a),
            "slot A held version A {slot_a_is_version_a} times in 4000 starts"
        );
        let mut x_slots = BlindSession::starting(fastrand::Rng::with_seed(7));
        let mut x_is_a = 0;
        for _ in 0..10_000 {
            x_slots.draw_x();
            if x_slots.x_slot == CompareBlindSlot::A {
                x_is_a += 1;
            }
        }
        assert!(
            (4500..=5500).contains(&x_is_a),
            "X was slot A {x_is_a} times in 10000 draws"
        );
    }

    #[test]
    fn blind_seed_reproduces_the_same_session() {
        let run = |name: &str| {
            let work = TestWorkspace::new(name);
            let service = test_service(&work);
            service.set_compare_attach_seam(Some(null_attach_seam()));
            service.set_compare_blind_seed(Some(12345));
            let (input, output) = pair_files(&work, "pair", 0.5);
            let (job_id, _history_id) =
                seed_finished_job(&service, &input, &output, true, Some(CPU_LINE));
            let sink = Arc::new(CollectCompareSink::default());
            let ack = service
                .open_compare(CompareSource::Job { job_id }, sink.clone())
                .expect("open");
            wait_for_state(&sink, ack.session_id);
            service.compare_blind_start().expect("blind starts");
            for _ in 0..10 {
                service
                    .compare_blind_answer(CompareBlindSlot::A)
                    .expect("answer A");
            }
            let result = service.compare_blind_end().expect("end");
            service.close_compare().expect("close");
            result
        };
        let first = run("blind-seed-a");
        let second = run("blind-seed-b");
        assert_eq!(first, second, "one seed gives the same session each time");
        assert_eq!(first.trials, 10);
    }

    #[test]
    fn blind_session_leaks_no_version_in_any_answer_event_or_error() {
        // Find one seed per mapping by probing the same start path
        // the commands use.
        let mut seed_a_version = None;
        let mut seed_b_version = None;
        for seed in 0..100 {
            let probe = BlindSession::starting(fastrand::Rng::with_seed(seed));
            match probe.slot_a {
                VersionId::A if seed_a_version.is_none() => seed_a_version = Some(seed),
                VersionId::B if seed_b_version.is_none() => seed_b_version = Some(seed),
                _ => {}
            }
            if seed_a_version.is_some() && seed_b_version.is_some() {
                break;
            }
        }
        let seed_a_version = seed_a_version.expect("a seed with A as version A");
        let seed_b_version = seed_b_version.expect("a seed with A as version B");

        let script = |work_name: &str, sub: &str, seed: u64| {
            let work = TestWorkspace::new(work_name);
            let service = test_service(&work);
            service.set_compare_attach_seam(Some(null_attach_seam()));
            service.set_compare_blind_seed(Some(seed));
            let (input, output) = pair_files(&work, sub, 0.5);
            let (job_id, _history_id) =
                seed_finished_job(&service, &input, &output, true, Some(CPU_LINE));
            let sink = Arc::new(CollectCompareSink::default());
            let ack = service
                .open_compare(CompareSource::Job { job_id }, sink.clone())
                .expect("open");
            wait_for_state(&sink, ack.session_id);
            service.compare_seek_to(500).expect("seek");
            let baseline = sink.events().len();
            let mut artifacts: Vec<String> = Vec::new();
            let started = service.compare_blind_start().expect("blind starts");
            artifacts.push(serde_json::to_string(&started).expect("json"));
            let sel_a = service
                .compare_blind_select(CompareBlindSlot::A)
                .expect("select A");
            artifacts.push(serde_json::to_string(&sel_a).expect("json"));
            let sel_b = service
                .compare_blind_select(CompareBlindSlot::B)
                .expect("select B");
            artifacts.push(serde_json::to_string(&sel_b).expect("json"));
            let sel_x = service
                .compare_blind_select(CompareBlindSlot::X)
                .expect("select X");
            artifacts.push(serde_json::to_string(&sel_x).expect("json"));
            let answered = service
                .compare_blind_answer(CompareBlindSlot::A)
                .expect("answer A");
            artifacts.push(serde_json::to_string(&answered).expect("json"));
            let select_error = service
                .compare_select_version(CompareVersion::A)
                .expect_err("normal select off");
            artifacts.push(serde_json::to_string(&select_error).expect("json"));
            let volume_error = service
                .compare_set_volume_matching(false)
                .expect_err("volume switch off");
            artifacts.push(serde_json::to_string(&volume_error).expect("json"));
            let current = service.get_compare_state().expect("current");
            artifacts.push(serde_json::to_string(&current).expect("json"));
            for event in sink.events().into_iter().skip(baseline) {
                artifacts.push(serde_json::to_string(&event).expect("json"));
            }
            let result = service.compare_blind_end().expect("end");
            // Sanity: the two mappings really differ.
            artifacts.push(format!("probe-a-is-{}", result.a == CompareVersion::A));
            service.close_compare().expect("close");
            artifacts
        };

        let normalize = |artifact: &str| {
            let mut out = String::new();
            let bytes = artifact.as_bytes();
            let mut i = 0;
            while i < bytes.len() {
                if artifact[i..].starts_with("\"revision\":") {
                    out.push_str("\"revision\":0");
                    i += "\"revision\":".len();
                    while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'-') {
                        i += 1;
                    }
                } else if artifact[i..].starts_with("\"positionMs\":") {
                    out.push_str("\"positionMs\":0");
                    i += "\"positionMs\":".len();
                    while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'-') {
                        i += 1;
                    }
                } else {
                    out.push(bytes[i] as char);
                    i += 1;
                }
            }
            out
        };

        let with_a = script("blind-leak-a", "pair-a", seed_a_version);
        let with_b = script("blind-leak-b", "pair-b", seed_b_version);
        assert_ne!(
            with_a.last(),
            with_b.last(),
            "the probe seeds hold opposite mappings"
        );
        let joined_a: Vec<String> = with_a[..with_a.len() - 1]
            .iter()
            .map(|s| normalize(s))
            .collect();
        let joined_b: Vec<String> = with_b[..with_b.len() - 1]
            .iter()
            .map(|s| normalize(s))
            .collect();
        assert_eq!(
            joined_a, joined_b,
            "opposite mappings give the same bytes apart from order numbers and positions"
        );
        for artifact in &joined_a {
            assert!(!artifact.contains("\"version\":\"a\""), "{artifact}");
            assert!(!artifact.contains("\"version\":\"b\""), "{artifact}");
            assert!(!artifact.contains("\"gainADb\":0"), "{artifact}");
            assert!(
                !artifact.contains("\"loudnessADb\":-"),
                "a loudness value stands in a blind artifact: {artifact}"
            );
        }
    }

    #[test]
    fn blind_session_survives_a_reload_and_a_close_drops_it() {
        let work = TestWorkspace::new("blind-reload");
        let service = test_service(&work);
        service.set_compare_attach_seam(Some(null_attach_seam()));
        service.set_compare_blind_seed(Some(99));
        let (input, output) = pair_files(&work, "pair", 0.5);
        let (job_id, _history_id) =
            seed_finished_job(&service, &input, &output, true, Some(CPU_LINE));
        let sink = Arc::new(CollectCompareSink::default());
        let ack = service
            .open_compare(CompareSource::Job { job_id }, sink.clone())
            .expect("open");
        wait_for_state(&sink, ack.session_id);
        service.compare_blind_start().expect("blind starts");

        let reloaded_sink = Arc::new(CollectCompareSink::default());
        let answer = service
            .attach_compare(reloaded_sink.clone())
            .expect("attach");
        assert_eq!(answer.map(|view| view.session_id), Some(ack.session_id));
        let resent = wait_for_state(&reloaded_sink, ack.session_id);
        assert_eq!(
            resent.blind,
            Some(CompareBlindView {
                trial: 1,
                slot: CompareBlindSlot::X,
            }),
            "the reload keeps the blind session"
        );
        assert_eq!(resent.version, None);

        let zero = service.compare_blind_end().expect("end at zero trials");
        assert_eq!(zero.trials, 0);
        assert!(zero.outcomes.is_empty());
        assert_eq!(zero.correct, 0);
        assert_eq!(zero.p_value, None, "no p-value with no trial");

        service.compare_blind_start().expect("blind starts again");
        service.close_compare().expect("close");
        let no_session_select = service
            .compare_blind_select(CompareBlindSlot::A)
            .expect_err("a close drops the blind session");
        assert_eq!(no_session_select.code, ErrorCode::CompareNoSession);
    }

    #[test]
    fn blind_end_pauses_the_player_in_the_emitted_state() {
        let work = TestWorkspace::new("blind-end-pauses");
        let service = test_service(&work);
        service.set_compare_attach_seam(Some(null_attach_seam()));
        service.set_compare_blind_seed(Some(99));
        let (input, output) = pair_files(&work, "pair", 0.5);
        let (job_id, _history_id) =
            seed_finished_job(&service, &input, &output, true, Some(CPU_LINE));
        let sink = Arc::new(CollectCompareSink::default());
        let ack = service
            .open_compare(CompareSource::Job { job_id }, sink.clone())
            .expect("open");
        wait_for_state(&sink, ack.session_id);
        service.compare_blind_start().expect("blind starts");
        let playing = service.compare_play().expect("play in the blind session");
        assert!(playing.playing, "the player runs before the end");

        service.compare_blind_end().expect("the blind session ends");
        let emitted = sink
            .events()
            .into_iter()
            .rev()
            .find_map(|event| match event {
                CompareEvent::State { state } => Some(state),
                _ => None,
            })
            .expect("the end emits one state");
        assert_eq!(emitted.blind, None, "the emitted state ends the session");
        assert!(!emitted.playing, "no sound stands behind the result panel");
        let current = service.get_compare_state().expect("state after the end");
        assert!(!current.playing);
        let again = service
            .compare_play()
            .expect("play after the blind end starts the sound again");
        assert!(again.playing, "Back to compare plays again on a press");
        assert!(
            service
                .get_compare_state()
                .expect("state after the new play")
                .playing,
            "the new play stands in the compare state"
        );
        service.close_compare().expect("close");
    }

    #[test]
    fn close_sends_closed_before_a_panicking_session_drop() {
        let work = TestWorkspace::new("close-drop-panic");
        let service = test_service(&work);
        service.set_compare_attach_seam(Some(drop_panicking_attach_seam()));
        let (input, output) = pair_files(&work, "pair", 0.5);
        let (job_id, _history_id) =
            seed_finished_job(&service, &input, &output, true, Some(CPU_LINE));
        let sink = Arc::new(CollectCompareSink::default());
        let ack = service
            .open_compare(CompareSource::Job { job_id }, sink.clone())
            .expect("open");
        wait_for_state(&sink, ack.session_id);
        service
            .compare_play()
            .expect("play installs the stream whose drop panics");

        service
            .close_compare()
            .expect("a panicking drop reaches no caller");
        let closed: Vec<(i64, CompareClosedReason)> = sink
            .events()
            .into_iter()
            .filter_map(|event| match event {
                CompareEvent::Closed { session_id, reason } => Some((session_id, reason)),
                _ => None,
            })
            .collect();
        assert_eq!(
            closed,
            vec![(ack.session_id, CompareClosedReason::Closed)],
            "one Closed event stands before the drop"
        );
        assert!(
            service.get_compare_state().is_none(),
            "no session stands after the close"
        );
    }

    #[test]
    fn open_sends_closed_before_a_panicking_session_drop() {
        let work = TestWorkspace::new("open-drop-panic");
        let service = test_service(&work);
        service.set_compare_attach_seam(Some(drop_panicking_attach_seam()));
        let (input, output) = pair_files(&work, "pair", 0.5);
        let (job_id, _history_id) =
            seed_finished_job(&service, &input, &output, true, Some(CPU_LINE));
        let first_sink = Arc::new(CollectCompareSink::default());
        let first = service
            .open_compare(CompareSource::Job { job_id }, first_sink.clone())
            .expect("open");
        wait_for_state(&first_sink, first.session_id);
        service
            .compare_play()
            .expect("play installs the stream whose drop panics");

        let second_sink = Arc::new(CollectCompareSink::default());
        let second = service
            .open_compare(CompareSource::Job { job_id }, second_sink.clone())
            .expect("a panicking drop reaches no caller");
        let closed: Vec<(i64, CompareClosedReason)> = first_sink
            .events()
            .into_iter()
            .filter_map(|event| match event {
                CompareEvent::Closed { session_id, reason } => Some((session_id, reason)),
                _ => None,
            })
            .collect();
        assert_eq!(
            closed,
            vec![(first.session_id, CompareClosedReason::Replaced)],
            "one Closed event stands before the drop"
        );
        wait_for_state(&second_sink, second.session_id);
        service.close_compare().expect("close the new session");
    }

    #[test]
    fn blind_start_forces_volume_matching_in_the_core_with_the_setting_off() {
        let work = TestWorkspace::new("blind-forced-loudness");
        let service = test_service(&work);
        service.set_compare_attach_seam(Some(null_attach_seam()));
        service.set_compare_blind_seed(Some(99));
        let patch = serde_json::json!({ "volume_matching": false });
        service
            .set_settings(patch.as_object().expect("object"))
            .expect("the setting saves off");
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
        let normal = wait_for_state(&sink, ack.session_id);
        assert!(!normal.volume_matching, "the stored setting is off");
        let core_matching = |service: &BridgeService| {
            service
                .compare
                .lock_state()
                .session
                .as_ref()
                .expect("ready holds a session")
                .state()
                .volume_matching
        };
        assert!(!core_matching(&service), "the core matching starts off");

        let started = service.compare_blind_start().expect("blind starts");
        assert!(started.volume_matching, "the blind view shows matching on");
        assert_eq!(started.gain_a_db, None, "the gains stay masked");
        assert!(
            core_matching(&service),
            "the core matching stands on in the blind session"
        );
        service
            .compare_blind_select(CompareBlindSlot::A)
            .expect("select slot A");
        assert!(
            core_matching(&service),
            "the core matching still stands on after a select"
        );

        service.compare_blind_end().expect("the blind session ends");
        let after = service.get_compare_state().expect("state after the end");
        assert!(
            !after.volume_matching,
            "the view goes back to the stored setting"
        );
        assert!(
            !core_matching(&service),
            "the core matching goes back to the stored setting"
        );
        assert!(
            !service.get_settings().expect("settings").volume_matching,
            "the blind session wrote no setting"
        );
        service.close_compare().expect("close");
    }

    #[test]
    fn blind_session_clears_on_close_and_on_a_new_open() {
        let work = TestWorkspace::new("blind-clears");
        let service = test_service(&work);
        service.set_compare_attach_seam(Some(null_attach_seam()));
        service.set_compare_blind_seed(Some(99));
        let (input, output) = pair_files(&work, "pair-one", 0.5);
        let (job_id, _history_id) =
            seed_finished_job(&service, &input, &output, true, Some(CPU_LINE));
        let sink = Arc::new(CollectCompareSink::default());
        let ack = service
            .open_compare(CompareSource::Job { job_id }, sink.clone())
            .expect("open");
        wait_for_state(&sink, ack.session_id);
        service.compare_blind_start().expect("blind starts");
        service
            .compare_blind_answer(CompareBlindSlot::A)
            .expect("answer A");

        service.close_compare().expect("close");
        assert!(
            service.compare.lock_state().blind.is_none(),
            "the close clears the blind session itself"
        );

        // A new open during a blind session drops it at once. This
        // path has no second clear: only the open clears here.
        let (input2, output2) = pair_files(&work, "pair-two", 0.5);
        let (job_id2, _history_id2) =
            seed_finished_job(&service, &input2, &output2, true, Some(CPU_LINE));
        let sink2 = Arc::new(CollectCompareSink::default());
        let ack2 = service
            .open_compare(CompareSource::Job { job_id: job_id2 }, sink2.clone())
            .expect("second open");
        wait_for_state(&sink2, ack2.session_id);
        service.compare_blind_start().expect("blind starts again");
        service
            .compare_blind_answer(CompareBlindSlot::B)
            .expect("answer B");

        let (input3, output3) = pair_files(&work, "pair-three", 0.5);
        let (job_id3, _history_id3) =
            seed_finished_job(&service, &input3, &output3, true, Some(CPU_LINE));
        let sink3 = Arc::new(CollectCompareSink::default());
        let ack3 = service
            .open_compare(CompareSource::Job { job_id: job_id3 }, sink3.clone())
            .expect("third open during the blind session");
        let current = wait_for_state(&sink3, ack3.session_id);
        assert_eq!(
            current.blind, None,
            "the new open dropped the blind session"
        );
        assert!(
            current.version.is_some(),
            "the new session names its version"
        );
        assert!(current.gain_a_db.is_some(), "the gains stand again");
        assert!(
            service.compare.lock_state().blind.is_none(),
            "the open clears the blind session itself"
        );
        let select_error = service
            .compare_blind_select(CompareBlindSlot::A)
            .expect_err("no blind session runs on the new compare");
        assert_eq!(select_error.code, ErrorCode::CompareNotBlind);
        service.close_compare().expect("close");
    }

    #[test]
    fn blind_session_survives_a_panic_in_play() {
        let work = TestWorkspace::new("blind-panic-play");
        let service = test_service(&work);
        let panicked = Arc::new(AtomicBool::new(false));
        let seam_panicked = panicked.clone();
        service.set_compare_attach_seam(Some(Arc::new(
            move |_session: &mut Session, reconnect: bool| {
                if reconnect && !seam_panicked.swap(true, Ordering::Relaxed) {
                    panic!("device open boom");
                }
                Ok(melomae_core::playback::DeviceInfo {
                    sample_rate: 44_100,
                    channels: 2,
                    sample_format: "F32".to_string(),
                })
            },
        )));
        service.set_compare_blind_seed(Some(99));
        let (input, output) = pair_files(&work, "pair", 0.5);
        let (job_id, _history_id) =
            seed_finished_job(&service, &input, &output, true, Some(CPU_LINE));
        let sink = Arc::new(CollectCompareSink::default());
        let ack = service
            .open_compare(CompareSource::Job { job_id }, sink.clone())
            .expect("open");
        wait_for_state(&sink, ack.session_id);
        service.compare_blind_start().expect("blind starts");
        let answered = service
            .compare_blind_answer(CompareBlindSlot::A)
            .expect("answer A");
        assert_eq!(
            answered.blind,
            Some(CompareBlindView {
                trial: 2,
                slot: CompareBlindSlot::X,
            })
        );
        service
            .compare
            .set_device_state_for_test(CompareDeviceState::Error);

        let (play_tx, play_rx) = std::sync::mpsc::channel();
        let play_service = service.clone();
        std::thread::spawn(move || {
            let _ = play_tx.send(play_service.compare_play());
        });
        let played = play_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("play ends after the panic");
        assert_eq!(
            played.expect_err("the panic fails the play").code,
            ErrorCode::WorkerFailed
        );

        let recovered = service
            .get_compare_state()
            .expect("the session stands after the panic");
        assert_eq!(
            recovered.blind,
            Some(CompareBlindView {
                trial: 2,
                slot: CompareBlindSlot::X,
            }),
            "the panic loses no trial"
        );
        assert_eq!(recovered.version, None, "the view stays masked");
        assert_eq!(recovered.device.state, CompareDeviceState::Error);

        let result = service
            .compare_blind_end()
            .expect("the blind session still ends");
        assert_eq!(result.trials, 1, "the answered trial still counts");
        assert_eq!(result.outcomes.len(), 1);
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
            (state.gain_a_db.expect("gain A") + 12.04).abs() < 1.5,
            "gain A {:?}",
            state.gain_a_db
        );
        assert_eq!(state.gain_b_db, Some(0.0));

        let off = service
            .compare_set_volume_matching(false)
            .expect("matching off");
        assert!(!off.volume_matching);
        assert_eq!(off.gain_a_db, Some(0.0));
        assert_eq!(off.gain_b_db, Some(0.0));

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
    fn compare_attach_during_the_install_send_keeps_the_session() {
        let work = TestWorkspace::new("install-window");
        let service = test_service(&work);
        service.set_compare_attach_seam(Some(null_attach_seam()));
        let (input, output) = pair_files(&work, "pair", 0.5);
        let (job_id, _history_id) =
            seed_finished_job(&service, &input, &output, true, Some(CPU_LINE));
        let blocking = Arc::new(BlockingCompareSink::new(true));
        let ack = service
            .open_compare(CompareSource::Job { job_id }, blocking.clone())
            .expect("open");
        wait_until("the install send entered the blocking sink", || {
            blocking.entered.load(Ordering::Relaxed)
        });
        let attached_sink = Arc::new(CollectCompareSink::default());
        let attached = service
            .attach_compare(attached_sink.clone())
            .expect("attach during the install send");
        assert_eq!(attached.map(|view| view.session_id), Some(ack.session_id));
        wait_for_state(&attached_sink, ack.session_id);
        blocking.release.store(true, Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(300));
        let state = service
            .get_compare_state()
            .expect("the session survives the failed install send to the old channel");
        assert_eq!(state.session_id, ack.session_id);
        service.close_compare().expect("close");
    }

    #[test]
    fn compare_attach_during_a_ticker_send_keeps_the_session() {
        let work = TestWorkspace::new("ticker-window");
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
        let blocking = Arc::new(BlockingCompareSink::new(false));
        service
            .attach_compare(blocking.clone())
            .expect("attach the blocking sink");
        let playing = service.compare_play().expect("play");
        assert!(playing.playing);
        blocking
            .armed
            .store(true, std::sync::atomic::Ordering::Relaxed);
        {
            // Move the position with no command send, so the ticker
            // owns the next state send on its own.
            service.compare.seek_for_test(22_050);
        }
        wait_until("a ticker send entered the blocking sink", || {
            blocking.entered.load(Ordering::Relaxed)
        });
        let attached_sink = Arc::new(CollectCompareSink::default());
        service
            .attach_compare(attached_sink.clone())
            .expect("attach during the blocked ticker send");
        wait_for_state(&attached_sink, ack.session_id);
        blocking
            .release
            .store(true, std::sync::atomic::Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(300));
        let state = service
            .get_compare_state()
            .expect("the session survives the failed ticker send to the old channel");
        assert_eq!(state.session_id, ack.session_id);
        service.close_compare().expect("close");
    }

    #[test]
    fn compare_attach_during_a_reconnect_open_sends_the_last_view() {
        let work = TestWorkspace::new("attach-reconnect");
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
        let installed = wait_for_state(&sink, ack.session_id);
        assert!(installed.length_ms > 0);
        service
            .compare
            .set_device_state_for_test(CompareDeviceState::Error);
        let (play_tx, play_rx) = std::sync::mpsc::channel();
        let play_service = service.clone();
        std::thread::spawn(move || {
            let _ = play_tx.send(play_service.compare_play());
        });
        wait_until("the reconnect open entered the seam", || {
            entered.load(Ordering::Relaxed)
        });
        let during = service
            .get_compare_state()
            .expect("a state during the reconnect open");
        assert_eq!(
            during.length_ms, installed.length_ms,
            "the last real view stands during the open"
        );
        let attached_sink = Arc::new(CollectCompareSink::default());
        let attached = service
            .attach_compare(attached_sink.clone())
            .expect("attach during the reconnect open");
        assert_eq!(attached.map(|view| view.session_id), Some(ack.session_id));
        let resent = wait_for_state(&attached_sink, ack.session_id);
        assert_eq!(resent.length_ms, installed.length_ms);
        release.store(true, Ordering::Relaxed);
        let played = play_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("play ends");
        assert!(played.expect("play completes").playing);
        service.close_compare().expect("close");
    }

    #[test]
    fn sink_gate_drops_lower_numbers_and_reports_them_delivered() {
        let inner = Arc::new(CollectCompareSink::default());
        let gate = SinkGate::new(inner.clone());
        assert!(gate.send(
            2,
            CompareEvent::Loading {
                session_id: 1,
                stage: CompareLoadStage::DecodingInput,
            }
        ));
        assert!(
            gate.send(
                1,
                CompareEvent::Loading {
                    session_id: 1,
                    stage: CompareLoadStage::CheckingFiles,
                }
            ),
            "a dropped event reports delivered, not a dead channel"
        );
        assert!(gate.send(
            3,
            CompareEvent::Closed {
                session_id: 1,
                reason: CompareClosedReason::Closed,
            }
        ));
        assert!(gate.send(
            2,
            CompareEvent::Loading {
                session_id: 1,
                stage: CompareLoadStage::CheckingFiles,
            }
        ));
        assert_eq!(
            inner.events(),
            vec![
                CompareEvent::Loading {
                    session_id: 1,
                    stage: CompareLoadStage::DecodingInput,
                },
                CompareEvent::Closed {
                    session_id: 1,
                    reason: CompareClosedReason::Closed,
                },
            ],
            "numbers rise and nothing lands after closed"
        );
    }

    #[test]
    fn compare_close_and_state_do_not_wait_for_a_hanging_stream_start() {
        let work = TestWorkspace::new("hanging-start");
        let service = test_service(&work);
        service.set_compare_attach_seam(Some(null_attach_seam()));
        let entered = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let seam_entered = entered.clone();
        let seam_release = release.clone();
        service.set_compare_start_seam(Some(Arc::new(move |_session: &mut Session| {
            seam_entered.store(true, Ordering::Relaxed);
            while !seam_release.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(1));
            }
            Ok(())
        })));
        let (input, output) = pair_files(&work, "pair", 0.5);
        let (job_id, _history_id) =
            seed_finished_job(&service, &input, &output, true, Some(CPU_LINE));
        let sink = Arc::new(CollectCompareSink::default());
        let ack = service
            .open_compare(CompareSource::Job { job_id }, sink.clone())
            .expect("open");
        wait_for_state(&sink, ack.session_id);

        let (play_tx, play_rx) = std::sync::mpsc::channel();
        let play_service = service.clone();
        std::thread::spawn(move || {
            let _ = play_tx.send(play_service.compare_play());
        });
        wait_until("the stream start entered the seam", || {
            entered.load(Ordering::Relaxed)
        });

        let (state_tx, state_rx) = std::sync::mpsc::channel();
        let state_service = service.clone();
        std::thread::spawn(move || {
            let _ = state_tx.send(state_service.get_compare_state());
        });
        let during = state_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("the state read must not wait for the start")
            .expect("the last view stands during the start");
        assert!(!during.playing);
        assert!(during.length_ms > 0);

        let (close_tx, close_rx) = std::sync::mpsc::channel();
        let close_service = service.clone();
        std::thread::spawn(move || {
            let _ = close_tx.send(close_service.close_compare());
        });
        close_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("the close must not wait for the start")
            .expect("close passes");

        release.store(true, Ordering::Relaxed);
        let played = play_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("play ends");
        let error = played.expect_err("the close superseded the play");
        assert_eq!(error.code, ErrorCode::CompareNoSession);
        std::thread::sleep(Duration::from_millis(200));
        let events = sink.events();
        let closed_at = events
            .iter()
            .position(|event| matches!(event, CompareEvent::Closed { .. }))
            .expect("one closed event");
        assert!(
            !events[closed_at + 1..]
                .iter()
                .any(|event| matches!(event, CompareEvent::State { state } if state.playing)),
            "no playing state after the close: {events:?}"
        );
        assert!(service.get_compare_state().is_none());
    }

    #[test]
    fn compare_panic_in_the_device_open_reinstalls_ready_with_the_device_in_error() {
        let work = TestWorkspace::new("panic-open");
        let service = test_service(&work);
        let panicked = Arc::new(AtomicBool::new(false));
        let seam_panicked = panicked.clone();
        service.set_compare_attach_seam(Some(Arc::new(
            move |_session: &mut Session, reconnect: bool| {
                if reconnect && !seam_panicked.swap(true, Ordering::Relaxed) {
                    panic!("device open boom");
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
        service
            .compare
            .set_device_state_for_test(CompareDeviceState::Error);
        let states_before = sink
            .events()
            .iter()
            .filter(|event| matches!(event, CompareEvent::State { .. }))
            .count();

        let (play_tx, play_rx) = std::sync::mpsc::channel();
        let play_service = service.clone();
        std::thread::spawn(move || {
            let _ = play_tx.send(play_service.compare_play());
        });
        let (pause_tx, pause_rx) = std::sync::mpsc::channel();
        let pause_service = service.clone();
        std::thread::spawn(move || {
            let _ = pause_tx.send(pause_service.compare_pause());
        });

        let played = play_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("play ends after the panic");
        let error = played.expect_err("the panic fails the play");
        assert_eq!(error.code, ErrorCode::WorkerFailed);
        assert!(
            error.message.contains("starting playback"),
            "the message speaks of the compare: {}",
            error.message
        );
        assert!(
            !error.message.to_lowercase().contains("batch"),
            "no batch advice reaches the compare page: {}",
            error.message
        );
        let paused = pause_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the waiting pause returns after the panic")
            .expect("pause applies to the recovered session");
        assert_eq!(paused.device.state, CompareDeviceState::Error);
        assert!(!paused.playing);

        let current = service
            .get_compare_state()
            .expect("the session stands after the panic");
        assert_eq!(current.device.state, CompareDeviceState::Error);
        assert!(!current.playing);

        // The recovery send and the pause send race. The pause
        // wakes on the recovery notify and builds the view with
        // the higher revision. When the pause sends first, the
        // gate drops the recovery send. One event and two events
        // both leave the newest state last.
        let states: Vec<CompareStateView> = state_events(&sink)
            .into_iter()
            .skip(states_before)
            .collect();
        assert!(
            states.len() == 1 || states.len() == 2,
            "one or two state events stand after the panic: {}",
            states.len()
        );
        assert!(
            states
                .windows(2)
                .all(|pair| pair[0].revision < pair[1].revision),
            "revisions rise across the state events"
        );
        let last = states.last().expect("one state event at least");
        assert_eq!(last.device.state, CompareDeviceState::Error);
        assert!(!last.playing);

        let replayed = service
            .compare_play()
            .expect("a second play works after the panic");
        assert_eq!(replayed.device.state, CompareDeviceState::Ready);
        assert!(replayed.playing);
        service.close_compare().expect("close");
    }

    #[test]
    fn compare_panic_in_the_stream_start_loses_to_a_close_in_the_same_moment() {
        let work = TestWorkspace::new("panic-start-close");
        let service = test_service(&work);
        service.set_compare_attach_seam(Some(null_attach_seam()));
        let entered = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let seam_entered = entered.clone();
        let seam_release = release.clone();
        service.set_compare_start_seam(Some(Arc::new(move |_session: &mut Session| {
            seam_entered.store(true, Ordering::Relaxed);
            while !seam_release.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(1));
            }
            panic!("stream start boom");
        })));
        let (input, output) = pair_files(&work, "pair", 0.5);
        let (job_id, _history_id) =
            seed_finished_job(&service, &input, &output, true, Some(CPU_LINE));
        let sink = Arc::new(CollectCompareSink::default());
        let ack = service
            .open_compare(CompareSource::Job { job_id }, sink.clone())
            .expect("open");
        wait_for_state(&sink, ack.session_id);

        let (play_tx, play_rx) = std::sync::mpsc::channel();
        let play_service = service.clone();
        std::thread::spawn(move || {
            let _ = play_tx.send(play_service.compare_play());
        });
        wait_until("the stream start entered the seam", || {
            entered.load(Ordering::Relaxed)
        });

        let (pause_tx, pause_rx) = std::sync::mpsc::channel();
        let pause_service = service.clone();
        std::thread::spawn(move || {
            let _ = pause_tx.send(pause_service.compare_pause());
        });
        std::thread::sleep(Duration::from_millis(100));

        let (close_tx, close_rx) = std::sync::mpsc::channel();
        let close_service = service.clone();
        std::thread::spawn(move || {
            let _ = close_tx.send(close_service.close_compare());
        });
        close_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("the close must not wait for the start")
            .expect("close passes");

        release.store(true, Ordering::Relaxed);
        let played = play_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("play ends after the panic and the close");
        let error = played.expect_err("the close superseded the panicked play");
        assert_eq!(error.code, ErrorCode::CompareNoSession);
        let paused = pause_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the waiting pause returns")
            .expect_err("the close ends the waiting pause");
        assert_eq!(paused.code, ErrorCode::CompareNoSession);

        assert!(service.get_compare_state().is_none());
        let events = sink.events();
        let closed_count = events
            .iter()
            .filter(|event| matches!(event, CompareEvent::Closed { .. }))
            .count();
        assert_eq!(closed_count, 1, "one closed event: {events:?}");
        let closed_at = events
            .iter()
            .position(|event| matches!(event, CompareEvent::Closed { .. }))
            .expect("one closed event");
        assert!(
            !events[closed_at + 1..]
                .iter()
                .any(|event| matches!(event, CompareEvent::State { .. })),
            "no state after the closed event: {events:?}"
        );
    }

    #[test]
    fn compare_random_action_orders_keep_one_last_event_per_channel() {
        let work = TestWorkspace::new("random-actions");
        let service = test_service(&work);
        service.set_compare_attach_seam(Some(null_attach_seam()));
        let (input_a, output_a) = pair_files(&work, "pairA", 0.5);
        let (job_a, _history_a) =
            seed_finished_job(&service, &input_a, &output_a, true, Some(CPU_LINE));
        let (input_b, output_b) = pair_files(&work, "pairB", 0.5);
        let (job_b, _history_b) =
            seed_finished_job(&service, &input_b, &output_b, true, Some(CPU_LINE));

        let mut sinks: Vec<Arc<CollectCompareSink>> = Vec::new();
        let mut seed: u64 = 0x5eed_1234_9876_5432;
        let mut next_op = move || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((seed >> 33) % 8) as usize
        };
        let mut opens = 0usize;
        let mut run_ops = |service: &BridgeService,
                           sinks: &mut Vec<Arc<CollectCompareSink>>,
                           opens: &mut usize,
                           count: usize| {
            for _ in 0..count {
                match next_op() {
                    0 | 1 => {
                        let sink = Arc::new(CollectCompareSink::default());
                        sinks.push(sink.clone());
                        let job_id = if next_op() % 2 == 0 { job_a } else { job_b };
                        if service
                            .open_compare(CompareSource::Job { job_id }, sink)
                            .is_ok()
                        {
                            *opens += 1;
                        }
                    }
                    2 => {
                        let _ = service.close_compare();
                    }
                    3 => {
                        let sink = Arc::new(CollectCompareSink::default());
                        sinks.push(sink.clone());
                        let _ = service.attach_compare(sink);
                    }
                    4 => {
                        let _ = service.compare_play();
                    }
                    5 => {
                        let _ = service.compare_pause();
                    }
                    6 => {
                        let _ = service.compare_seek_to(500);
                    }
                    _ => {
                        let _ = service.get_compare_state();
                    }
                }
            }
        };

        let started = Instant::now();
        // Phase one: loads wait at a gate that the cancel flag also
        // opens, so superseded loads leave at once.
        let release = Arc::new(AtomicBool::new(false));
        let seam_release = release.clone();
        service.set_compare_load_seam(Some(Arc::new(
            move |request: &LoadRequest, cancel: &AtomicBool, on_stage: &dyn Fn(LoadStage)| {
                while !seam_release.load(Ordering::Relaxed) {
                    if cancel.load(Ordering::Relaxed) {
                        return Err(LoadError::Cancelled {
                            stage: LoadStage::DecodingInput,
                        });
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                Session::load(request, cancel, on_stage)
            },
        )));
        run_ops(&service, &mut sinks, &mut opens, 120);
        release.store(true, Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(400));

        // Phase two: plain loads run to completion or cancellation.
        service.set_compare_load_seam(None);
        run_ops(&service, &mut sinks, &mut opens, 120);

        service.close_compare().expect("final close");
        std::thread::sleep(Duration::from_millis(400));
        assert!(
            service.get_compare_state().is_none(),
            "no session stands after the close"
        );
        assert!(opens > 0, "the run opened at least one compare");
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the random run took {:?}",
            started.elapsed()
        );

        for (index, sink) in sinks.iter().enumerate() {
            let events = sink.events();
            let mut terminal: Vec<(i64, usize)> = Vec::new();
            let mut closed_at: Option<usize> = None;
            for (position, event) in events.iter().enumerate() {
                let terminal_id = match event {
                    CompareEvent::Closed { session_id, .. } => Some(*session_id),
                    CompareEvent::Failed { session_id, .. } => Some(*session_id),
                    _ => None,
                };
                if let Some(id) = terminal_id {
                    if closed_at.is_none() {
                        closed_at = Some(position);
                    }
                    match terminal.iter_mut().find(|(seen, _)| *seen == id) {
                        Some((_, count)) => *count += 1,
                        None => terminal.push((id, 1)),
                    }
                }
            }
            for (id, count) in &terminal {
                assert_eq!(
                    *count, 1,
                    "sink {index} holds {count} last events for session {id}: {events:?}"
                );
            }
            if let Some(at) = closed_at {
                assert_eq!(
                    at + 1,
                    events.len(),
                    "sink {index} shows an event after its last event: {events:?}"
                );
            }
        }
    }

    #[test]
    fn compare_volume_matching_during_a_load_writes_nothing() {
        let work = TestWorkspace::new("volume-during-load");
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
                Session::load(request, cancel, on_stage)
            },
        )));
        let before = service.get_settings().expect("settings").volume_matching;
        let sink = Arc::new(CollectCompareSink::default());
        let ack = service
            .open_compare(CompareSource::Job { job_id }, sink.clone())
            .expect("the load starts");
        wait_until("the load entered the seam", || {
            gate.entered.load(Ordering::Relaxed)
        });
        let error = service
            .compare_set_volume_matching(!before)
            .expect_err("no ready session during a load");
        assert_eq!(error.code, ErrorCode::CompareNoSession);
        assert_eq!(
            service.get_settings().expect("settings").volume_matching,
            before,
            "the setting stays unwritten"
        );
        gate.release();
        wait_for_state(&sink, ack.session_id);
        let applied = service
            .compare_set_volume_matching(!before)
            .expect("a ready session accepts the switch");
        assert_eq!(applied.volume_matching, !before);
        service.close_compare().expect("close");
    }

    #[test]
    fn compare_volume_matching_during_a_reconnect_open_writes_nothing() {
        let work = TestWorkspace::new("volume-during-open");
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
        service
            .compare
            .set_device_state_for_test(CompareDeviceState::Error);
        let (play_tx, play_rx) = std::sync::mpsc::channel();
        let play_service = service.clone();
        std::thread::spawn(move || {
            let _ = play_tx.send(play_service.compare_play());
        });
        wait_until("the reconnect open entered the seam", || {
            entered.load(Ordering::Relaxed)
        });
        let before = service.get_settings().expect("settings").volume_matching;
        let (volume_tx, volume_rx) = std::sync::mpsc::channel();
        let volume_service = service.clone();
        std::thread::spawn(move || {
            let _ = volume_tx.send(volume_service.compare_set_volume_matching(!before));
        });
        let first = volume_rx.recv_timeout(Duration::from_secs(2));
        let prompt = first.is_ok();
        release.store(true, Ordering::Relaxed);
        let played = play_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("play ends");
        played.expect("play completes after the open");
        assert!(prompt, "the volume command answered during the open");
        let outcome = first
            .ok()
            .or_else(|| volume_rx.recv_timeout(Duration::from_secs(5)).ok())
            .expect("volume ends");
        let error = outcome.expect_err("no ready session during a device open");
        assert_eq!(error.code, ErrorCode::CompareNoSession);
        assert_eq!(
            service.get_settings().expect("settings").volume_matching,
            before,
            "the setting stays unwritten"
        );
        service.close_compare().expect("close");
    }

    #[test]
    fn compare_views_carry_a_rising_revision_and_attach_answers_the_source() {
        let work = TestWorkspace::new("view-revision");
        let service = test_service(&work);
        service.set_compare_attach_seam(Some(null_attach_seam()));
        let (input, output) = pair_files(&work, "pair", 0.5);
        let (job_id, _history_id) =
            seed_finished_job(&service, &input, &output, true, Some(CPU_LINE));
        let sink = Arc::new(CollectCompareSink::default());
        let ack = service
            .open_compare(CompareSource::Job { job_id }, sink.clone())
            .expect("open");
        let installed = wait_for_state(&sink, ack.session_id);
        let polled = service.get_compare_state().expect("state");
        assert!(
            polled.revision > installed.revision,
            "revisions rise: {} then {}",
            installed.revision,
            polled.revision
        );
        let answered = service.compare_pause().expect("pause");
        assert!(answered.revision > polled.revision);
        let event_revision = state_events(&sink)
            .last()
            .expect("the command event")
            .revision;
        assert_eq!(
            event_revision, answered.revision,
            "the answer and its event share one number"
        );

        let attached_sink = Arc::new(CollectCompareSink::default());
        let attached = service
            .attach_compare(attached_sink.clone())
            .expect("attach")
            .expect("a session stands");
        assert_eq!(attached.session_id, ack.session_id);
        assert_eq!(attached.source, CompareSource::Job { job_id });
        service.close_compare().expect("close");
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
        assert_eq!(attached.map(|view| view.session_id), Some(ack.session_id));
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
        service
            .compare
            .set_device_state_for_test(CompareDeviceState::Error);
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

        service
            .compare
            .set_device_state_for_test(CompareDeviceState::Error);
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
        service
            .compare
            .set_device_state_for_test(CompareDeviceState::Error);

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
    fn compare_budget_reads_the_batch_on_the_load_thread_at_load_start() {
        let work = TestWorkspace::new("budget-late-batch");
        let service = test_service(&work);
        service.set_test_chunk_seconds(4.0);
        service.set_compare_attach_seam(Some(null_attach_seam()));
        let batch_dir = work.dir("batch-in");
        let output_dir = work.dir("batch-out");
        let batch1 = batch_dir.join("batch1.wav");
        write_stereo_wav(&batch1, 2.0, 0.8);
        let patch =
            serde_json::json!({ "output_folder": output_dir.to_string_lossy().into_owned() });
        service
            .set_settings(patch.as_object().expect("object"))
            .expect("output folder saves");
        let text = batch1.to_string_lossy().into_owned();
        let meta = std::fs::metadata(&batch1).expect("batch input metadata");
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
                    scan_root: Some(batch_dir.to_string_lossy().into_owned()),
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
        let batch_item = crate::bridge::BatchItemInput {
            input_root: batch_dir.to_string_lossy().into_owned(),
            input_path: text,
            restore_enabled: true,
        };

        // The load thread holds at its start hook. The budget read
        // happens after the hook, so a batch that starts while the
        // hook holds still counts beside the load.
        let hook_entered = Arc::new(AtomicBool::new(false));
        let hook_release = Arc::new(AtomicBool::new(false));
        let seam_entered = hook_entered.clone();
        let seam_release = hook_release.clone();
        service.set_compare_load_start_seam(Some(Arc::new(move || {
            seam_entered.store(true, Ordering::Relaxed);
            while !seam_release.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(1));
            }
        })));
        let recorded_budget = Arc::new(Mutex::new(None::<u64>));
        let seam_budget = recorded_budget.clone();
        service.set_compare_load_seam(Some(Arc::new(
            move |request: &LoadRequest, cancel: &AtomicBool, on_stage: &dyn Fn(LoadStage)| {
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
            .expect("open before the batch starts");
        wait_until("the load thread reached its start hook", || {
            hook_entered.load(Ordering::Relaxed)
        });

        let gate = Arc::new(BatchGate {
            entered: AtomicBool::new(false),
            release: AtomicBool::new(false),
            peaks: Mutex::new(Vec::new()),
        });
        let batch_sink = Arc::new(crate::bridge::CollectSink::default());
        service
            .start_batch_with_opener(
                vec![batch_item],
                Arc::new(BatchGateOpener { gate: gate.clone() }),
                batch_sink.clone(),
            )
            .expect("batch starts after the open");
        wait_until("the batch worker entered the restore", || {
            gate.entered.load(Ordering::Relaxed)
        });

        hook_release.store(true, Ordering::Relaxed);
        wait_for_state(&sink, ack.session_id);
        let budget = recorded_budget
            .lock()
            .expect("budget slot")
            .expect("beside the late batch the load thread passes a budget");
        assert!(
            budget <= 1024 * 1024 * 1024,
            "budget {budget} passes 1 GiB beside a batch"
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
        let current = service
            .get_compare_state()
            .expect("the compare stays open beside the batch");
        assert_eq!(current.session_id, ack.session_id);
        service.close_compare().expect("close");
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
                        scan_root: Some(batch_dir.to_string_lossy().into_owned()),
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

    #[test]
    fn get_compare_spectrogram_without_a_session_returns_the_sibling_error() {
        let work = TestWorkspace::new("spectrogram-no-session");
        let service = test_service(&work);
        let error = service
            .get_compare_spectrogram()
            .expect_err("no ready session refuses");
        assert_eq!(error.code, ErrorCode::CompareNoSession);
    }

    #[test]
    fn get_compare_spectrogram_refuses_a_blind_test() {
        let work = TestWorkspace::new("spectrogram-blind");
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

        service.compare_blind_start().expect("blind starts");
        let error = service
            .get_compare_spectrogram()
            .expect_err("a blind test refuses the spectrogram");
        assert_eq!(error.code, ErrorCode::CompareBlindActive);
        service.compare_blind_end().expect("blind ends");

        let normal = service
            .get_compare_spectrogram()
            .expect("the normal session computes the spectrogram");
        assert_eq!(normal.columns, 600);
        assert_eq!(normal.rows, 160);
        assert_eq!(normal.max_hz, 22_050);

        service.compare_blind_start().expect("blind starts again");
        let cached_error = service
            .get_compare_spectrogram()
            .expect_err("a blind test refuses also when a result is kept");
        assert_eq!(cached_error.code, ErrorCode::CompareBlindActive);
        service.compare_blind_end().expect("blind ends again");
        let after = service
            .get_compare_spectrogram()
            .expect("the kept result returns after the blind test");
        assert_eq!(after, normal);
        service.close_compare().expect("close");
    }

    #[test]
    fn get_compare_spectrogram_keeps_an_in_flight_result_across_a_blind_test() {
        use std::sync::atomic::AtomicUsize;

        let work = TestWorkspace::new("spectrogram-blind-in-flight");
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

        let computes = Arc::new(AtomicUsize::new(0));
        let entered = Arc::new((Mutex::new(false), Condvar::new()));
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let counter = computes.clone();
        let entered_hook = entered.clone();
        let release_hook = release.clone();
        service.set_compare_spectrogram_start_seam(Some(Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
            {
                let (lock, ready) = &*entered_hook;
                let mut flag = lock.lock().expect("entered lock");
                *flag = true;
                ready.notify_all();
            }
            let (lock, go) = &*release_hook;
            let mut flag = lock.lock().expect("release lock");
            while !*flag {
                flag = go.wait(flag).expect("release wait");
            }
        })));

        let worker = service.clone();
        let handle = std::thread::spawn(move || worker.get_compare_spectrogram());
        {
            let (lock, ready) = &*entered;
            let mut flag = lock.lock().expect("entered lock");
            while !*flag {
                flag = ready.wait(flag).expect("entered wait");
            }
        }
        service.compare_blind_start().expect("blind starts");
        {
            let (lock, go) = &*release;
            let mut flag = lock.lock().expect("release lock");
            *flag = true;
            go.notify_all();
        }

        let in_flight = handle.join().expect("compute thread joins");
        let error = in_flight.expect_err("an in-flight compute returns no data while blind");
        assert_eq!(error.code, ErrorCode::CompareBlindActive);
        assert_eq!(computes.load(Ordering::SeqCst), 1);

        let refused = service
            .get_compare_spectrogram()
            .expect_err("a blind test refuses the kept result");
        assert_eq!(refused.code, ErrorCode::CompareBlindActive);
        assert_eq!(computes.load(Ordering::SeqCst), 1);

        service.compare_blind_end().expect("blind ends");
        let after = service
            .get_compare_spectrogram()
            .expect("the kept result returns after the blind test");
        assert_eq!(after.columns, 600);
        assert_eq!(after.rows, 160);
        assert_eq!(after.max_hz, 22_050);
        assert_eq!(
            computes.load(Ordering::SeqCst),
            1,
            "the post-blind call must return the kept result without a second compute"
        );
        service.set_compare_spectrogram_start_seam(None);
        service.close_compare().expect("close");
    }

    #[test]
    fn get_compare_spectrogram_maps_both_pictures_over_the_longer_length() {
        use base64::Engine as _;

        let work = TestWorkspace::new("spectrogram-unlike");
        let service = test_service(&work);
        service.set_compare_attach_seam(Some(null_attach_seam()));
        let row = (440.0 * ROWS as f64 / f64::from(MAX_HZ)).floor() as usize;
        let decode = |text: &str| {
            base64::engine::general_purpose::STANDARD
                .decode(text)
                .expect("base64 grid")
        };

        for (name, source_seconds, output_seconds) in
            [("short-source", 2.0, 4.0), ("short-output", 4.0, 2.0)]
        {
            let dir = work.dir(name);
            let input = dir.join("song.wav");
            let output = dir.join("song_restored.wav");
            write_stereo_wav(&input, source_seconds, 0.5);
            write_stereo_wav(&output, output_seconds, 0.5);
            let (job_id, _history_id) =
                seed_finished_job(&service, &input, &output, true, Some(CPU_LINE));
            let sink = Arc::new(CollectCompareSink::default());
            let ack = service
                .open_compare(CompareSource::Job { job_id }, sink.clone())
                .expect("open");
            let state = wait_for_state(&sink, ack.session_id);
            assert!(
                (3900..=4100).contains(&state.length_ms),
                "{name}: the session length must follow the longer file, got {}",
                state.length_ms
            );

            let grid = service
                .get_compare_spectrogram()
                .expect("the pair computes");
            let source = decode(&grid.source);
            let restored = decode(&grid.restored);
            let short_is_source = source_seconds < output_seconds;
            let short = if short_is_source { &source } else { &restored };
            let long = if short_is_source { &restored } else { &source };

            let half_second_column = COLUMNS / 8;
            assert!(
                source[half_second_column * ROWS + row] > 100,
                "{name}: the source must show the tone at 0.5 s"
            );
            assert!(
                restored[half_second_column * ROWS + row] > 100,
                "{name}: the restored picture must show the tone at 0.5 s"
            );
            assert!(
                long[COLUMNS * 3 / 4 * ROWS + row] > 100,
                "{name}: the longer file must keep its tone at 3 s"
            );
            for column in COLUMNS / 2..COLUMNS {
                for check_row in 0..ROWS {
                    assert_eq!(
                        short[column * ROWS + check_row],
                        0,
                        "{name}: time past the shorter file's end must be empty at column {column} row {check_row}"
                    );
                }
            }
            service.close_compare().expect("close");
        }
    }

    #[test]
    fn get_compare_spectrogram_keeps_the_result_and_decodes_nothing_twice() {
        use base64::Engine as _;
        use std::sync::atomic::AtomicUsize;

        let work = TestWorkspace::new("spectrogram-kept");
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

        // The open session keeps the decoded buffers. No file is read again.
        std::fs::remove_file(&input).expect("remove input after open");
        std::fs::remove_file(&output).expect("remove output after open");

        let computes = Arc::new(AtomicUsize::new(0));
        let counter = computes.clone();
        service.set_compare_spectrogram_start_seam(Some(Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        })));

        let first = service
            .get_compare_spectrogram()
            .expect("the first call computes");
        assert_eq!(computes.load(Ordering::SeqCst), 1);
        assert_eq!(first.columns, 600);
        assert_eq!(first.rows, 160);
        assert_eq!(first.max_hz, 22_050);
        let source = base64::engine::general_purpose::STANDARD
            .decode(&first.source)
            .expect("source is base64");
        let restored = base64::engine::general_purpose::STANDARD
            .decode(&first.restored)
            .expect("restored is base64");
        assert_eq!(source.len(), 600 * 160);
        assert_eq!(restored.len(), 600 * 160);
        assert!(source.iter().any(|byte| *byte > 0));
        assert!(restored.iter().any(|byte| *byte > 0));

        let second = service
            .get_compare_spectrogram()
            .expect("the second call returns the kept result");
        assert_eq!(second, first);
        assert_eq!(
            computes.load(Ordering::SeqCst),
            1,
            "the second call must not compute again"
        );
        service.set_compare_spectrogram_start_seam(None);
        service.close_compare().expect("close");
    }

    #[test]
    fn get_compare_spectrogram_is_freed_on_close_and_on_a_new_open() {
        use std::sync::atomic::AtomicUsize;

        let work = TestWorkspace::new("spectrogram-free");
        let service = test_service(&work);
        service.set_compare_attach_seam(Some(null_attach_seam()));
        let (input1, output1) = pair_files(&work, "pair1", 0.5);
        let (job1, _h1) = seed_finished_job(&service, &input1, &output1, true, Some(CPU_LINE));
        let (input2, output2) = pair_files(&work, "pair2", 0.25);
        let (job2, _h2) = seed_finished_job(&service, &input2, &output2, true, Some(CPU_LINE));

        let computes = Arc::new(AtomicUsize::new(0));
        let counter = computes.clone();
        service.set_compare_spectrogram_start_seam(Some(Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        })));

        let sink1 = Arc::new(CollectCompareSink::default());
        let ack1 = service
            .open_compare(CompareSource::Job { job_id: job1 }, sink1.clone())
            .expect("open first");
        wait_for_state(&sink1, ack1.session_id);
        let first = service
            .get_compare_spectrogram()
            .expect("first picture computes");
        assert_eq!(computes.load(Ordering::SeqCst), 1);
        assert!(service.compare.lock_state().spectrogram.is_some());

        service.close_compare().expect("close");
        assert!(
            service.compare.lock_state().spectrogram.is_none(),
            "close must free the kept picture"
        );
        let error = service
            .get_compare_spectrogram()
            .expect_err("a closed session has no picture");
        assert_eq!(error.code, ErrorCode::CompareNoSession);

        let sink2 = Arc::new(CollectCompareSink::default());
        let ack2 = service
            .open_compare(CompareSource::Job { job_id: job1 }, sink2.clone())
            .expect("open first again");
        wait_for_state(&sink2, ack2.session_id);
        let again = service
            .get_compare_spectrogram()
            .expect("a new session computes again");
        assert_eq!(computes.load(Ordering::SeqCst), 2);
        assert_eq!(again, first);

        let sink3 = Arc::new(CollectCompareSink::default());
        let ack3 = service
            .open_compare(CompareSource::Job { job_id: job2 }, sink3.clone())
            .expect("open second song");
        assert!(
            service.compare.lock_state().spectrogram.is_none(),
            "the load of another song must free the kept picture"
        );
        wait_for_state(&sink3, ack3.session_id);
        let second = service
            .get_compare_spectrogram()
            .expect("the second song computes");
        assert_eq!(computes.load(Ordering::SeqCst), 3);
        assert_ne!(second, first);
        service.set_compare_spectrogram_start_seam(None);
        service.close_compare().expect("close");
    }

    #[test]
    fn get_compare_spectrogram_close_while_it_computes() {
        let work = TestWorkspace::new("spectrogram-close-compute");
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

        let entered = Arc::new((Mutex::new(false), Condvar::new()));
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let entered_hook = entered.clone();
        let release_hook = release.clone();
        service.set_compare_spectrogram_start_seam(Some(Arc::new(move || {
            {
                let (lock, ready) = &*entered_hook;
                let mut flag = lock.lock().expect("entered lock");
                *flag = true;
                ready.notify_all();
            }
            let (lock, go) = &*release_hook;
            let mut flag = lock.lock().expect("release lock");
            while !*flag {
                flag = go.wait(flag).expect("release wait");
            }
        })));

        let worker = service.clone();
        let handle = std::thread::spawn(move || worker.get_compare_spectrogram());
        {
            let (lock, ready) = &*entered;
            let mut flag = lock.lock().expect("entered lock");
            while !*flag {
                flag = ready.wait(flag).expect("entered wait");
            }
        }

        let close_start = Instant::now();
        service
            .close_compare()
            .expect("close must not wait for the compute");
        assert!(
            close_start.elapsed() < Duration::from_secs(2),
            "close waited {:?} for a compute",
            close_start.elapsed()
        );
        assert!(service.get_compare_state().is_none());
        assert!(service.compare.lock_state().spectrogram.is_none());

        {
            let (lock, go) = &*release;
            let mut flag = lock.lock().expect("release lock");
            *flag = true;
            go.notify_all();
        }
        let result = handle.join().expect("compute thread joins");
        let error = result.expect_err("a closed session returns no data");
        assert_eq!(error.code, ErrorCode::CompareNoSession);
        assert!(
            service.compare.lock_state().spectrogram.is_none(),
            "the closed compute must store no picture"
        );
        service.set_compare_spectrogram_start_seam(None);
    }

    #[test]
    fn get_compare_spectrogram_close_drops_planes_between_columns() {
        use std::sync::atomic::AtomicUsize;

        let work = TestWorkspace::new("spectrogram-close-columns");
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
        let (source_planes, restored_planes) = service
            .compare
            .lock_state()
            .session
            .as_ref()
            .expect("ready holds a session")
            .spectrogram_planes();
        assert_eq!(Arc::strong_count(&source_planes), 2);
        assert_eq!(Arc::strong_count(&restored_planes), 2);

        let entered = Arc::new((Mutex::new(false), Condvar::new()));
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let columns = Arc::new(AtomicUsize::new(0));
        let entered_hook = entered.clone();
        let release_hook = release.clone();
        let columns_hook = columns.clone();
        service.set_compare_spectrogram_column_seam(Some(Arc::new(move || {
            let call = columns_hook.fetch_add(1, Ordering::SeqCst);
            if call == 0 {
                {
                    let (lock, ready) = &*entered_hook;
                    let mut flag = lock.lock().expect("entered lock");
                    *flag = true;
                    ready.notify_all();
                }
                let (lock, go) = &*release_hook;
                let mut flag = lock.lock().expect("release lock");
                while !*flag {
                    flag = go.wait(flag).expect("release wait");
                }
            }
        })));

        let worker = service.clone();
        let handle = std::thread::spawn(move || worker.get_compare_spectrogram());
        {
            let (lock, ready) = &*entered;
            let mut flag = lock.lock().expect("entered lock");
            while !*flag {
                flag = ready.wait(flag).expect("entered wait");
            }
        }
        assert_eq!(Arc::strong_count(&source_planes), 3);
        assert_eq!(Arc::strong_count(&restored_planes), 3);

        service
            .close_compare()
            .expect("close must not wait for the compute");
        assert_eq!(Arc::strong_count(&source_planes), 2);
        assert_eq!(Arc::strong_count(&restored_planes), 2);

        {
            let (lock, go) = &*release;
            let mut flag = lock.lock().expect("release lock");
            *flag = true;
            go.notify_all();
        }
        let result = handle.join().expect("compute thread joins");
        let error = result.expect_err("a closed session returns no data");
        assert_eq!(error.code, ErrorCode::CompareNoSession);
        assert!(
            columns.load(Ordering::SeqCst) <= 1,
            "the compute must stop between columns, ran {} columns",
            columns.load(Ordering::SeqCst)
        );
        assert_eq!(
            Arc::strong_count(&source_planes),
            1,
            "the compute must drop its source plane handle"
        );
        assert_eq!(
            Arc::strong_count(&restored_planes),
            1,
            "the compute must drop its restored plane handle"
        );
        service.set_compare_spectrogram_column_seam(None);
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
                let callbacks = service.compare.callback_count_for_test();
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
