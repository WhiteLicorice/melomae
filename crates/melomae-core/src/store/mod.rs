// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
//! Persistence for settings, jobs, triage results, and history.
//!
//! One SQLite database holds all four. The caller passes the database path, so
//! the app passes its data directory and tests pass a temporary file. Schema
//! migrations are numbered by `PRAGMA user_version`.

use std::fmt;
use std::path::Path;
use std::str::FromStr;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, Row};

/// The schema version this build writes. Each migration increments it.
const SCHEMA_VERSION: i64 = 10;

/// The tables and columns of migration 1.
const MIGRATION_1: &str = r#"
CREATE TABLE settings (
    key   TEXT PRIMARY KEY NOT NULL,
    value TEXT NOT NULL
);

CREATE TABLE jobs (
    id              INTEGER PRIMARY KEY,
    input_path      TEXT    NOT NULL,
    output_path     TEXT,
    restore_enabled INTEGER NOT NULL,
    state           TEXT    NOT NULL,
    error           TEXT,
    created_at      INTEGER NOT NULL
);

CREATE TABLE triage_items (
    id                 INTEGER PRIMARY KEY,
    path               TEXT    NOT NULL UNIQUE,
    size_bytes         INTEGER NOT NULL,
    modified_at        INTEGER NOT NULL,
    container          TEXT,
    codec              TEXT,
    bitrate_kbps       INTEGER,
    sample_rate_hz     INTEGER,
    bit_depth          INTEGER,
    duration_seconds   REAL,
    spectral_cutoff_hz REAL,
    verdict            TEXT    NOT NULL,
    reason             TEXT,
    scanned_at         INTEGER NOT NULL
);

CREATE TABLE history (
    id           INTEGER PRIMARY KEY,
    input_path   TEXT    NOT NULL,
    input_sha256 TEXT    NOT NULL,
    output_path  TEXT,
    verdict      TEXT,
    settings     TEXT,
    provenance   TEXT,
    result       TEXT    NOT NULL,
    recorded_at  INTEGER NOT NULL
);
"#;

/// Migration 2: `triage_items.modified_at` becomes nanoseconds since the Unix epoch.
///
/// The column keeps its name and type. Its meaning changes from whole seconds to nanoseconds, so a
/// stale whole-second row could match a file and hide a rescan. Every cached triage row is deleted,
/// because the cache is derived data and no released build has a database yet. The other tables
/// keep their rows.
const MIGRATION_2: &str = r#"
DELETE FROM triage_items;
"#;

/// Migration 3: `history.input_sha256` may be NULL only when `result` is `failed`.
///
/// A file with no readable hash is a failed file (SRS §8.8). Its history row
/// holds no hash, and no code invents one. SQLite cannot drop a NOT NULL in
/// place, so the migration builds the new table, copies each row with its id,
/// and swaps the names in one transaction. No table holds a foreign key to
/// `history`, and `history` holds no index or trigger, so the swap breaks
/// nothing.
const MIGRATION_3: &str = r#"
CREATE TABLE history_new (
    id           INTEGER PRIMARY KEY,
    input_path   TEXT    NOT NULL,
    input_sha256 TEXT,
    output_path  TEXT,
    verdict      TEXT,
    settings     TEXT,
    provenance   TEXT,
    result       TEXT    NOT NULL,
    recorded_at  INTEGER NOT NULL,
    CHECK (input_sha256 IS NOT NULL OR result = 'failed')
);

INSERT INTO history_new (
    id, input_path, input_sha256, output_path, verdict, settings,
    provenance, result, recorded_at)
SELECT id, input_path, input_sha256, output_path, verdict, settings,
       provenance, result, recorded_at
FROM history;

DROP TABLE history;

ALTER TABLE history_new RENAME TO history;
"#;

/// Migration 4: `triage_items` gains `analysis_version`.
///
/// Each older row gets the default 0. Version 0 matches no analysis version, because the
/// analysis versions start at 1. Each older row then reads again once at the next scan. No
/// row goes in this migration, so a verdict stands until its replacement exists. A row from
/// a newer analysis version also differs from the current version, so it reads again too.
const MIGRATION_4: &str = r#"
ALTER TABLE triage_items ADD COLUMN analysis_version INTEGER NOT NULL DEFAULT 0;
"#;

/// Migration 5: `jobs` gains `verdict`, `settings`, `provenance`, `temp_path`, and `input_sha256`.
///
/// The pipeline records what it knows while a job runs. The verdict belongs
/// to the job from its insert. The settings text lands when the chunk choice
/// is made. The provenance value, the encode temporary path, and the input
/// hash land before the encode starts. Startup recovery after a crash then
/// pairs the output file with its job by the exact recorded value and writes
/// the recorded hash, with no second read of the input. Every column is nullable. An older job row
/// reads back with none of them.
const MIGRATION_5: &str = r#"
ALTER TABLE jobs ADD COLUMN verdict TEXT;
ALTER TABLE jobs ADD COLUMN settings TEXT;
ALTER TABLE jobs ADD COLUMN provenance TEXT;
ALTER TABLE jobs ADD COLUMN temp_path TEXT;
ALTER TABLE jobs ADD COLUMN input_sha256 TEXT;
"#;

/// Migration 6: `history` gains `restore_ran` and `device`.
///
/// The pipeline records both facts at every ending from now on:
/// whether the job ran a restore, and the device that produced the
/// output. A failed, cancelled, or skipped row has no device. The
/// columns stay nullable. An older restored row backfills as
/// follows. Its own settings text decides first: a settings text
/// counts as a restore. Without one, the restore choice comes from
/// the linked job row when one exists: the newest done job with
/// the same input and output paths. Else the value stays NULL, and
/// NULL means a compare stays possible. The device of a restored
/// old row comes from its own settings text alone: a video memory
/// line ran on the GPU, a predicted inference peak line ran on the
/// CPU. A recovered row of an old build keeps an empty device.
const MIGRATION_6: &str = r#"
ALTER TABLE history ADD COLUMN restore_ran INTEGER;
ALTER TABLE history ADD COLUMN device TEXT;

UPDATE history
SET restore_ran = COALESCE(
        CASE WHEN result = 'restored' AND settings IS NOT NULL THEN 1 END,
        (SELECT CASE WHEN j.restore_enabled THEN 1 ELSE 0 END
         FROM jobs AS j
         WHERE j.input_path = history.input_path
           AND j.output_path IS history.output_path
           AND j.state = 'done'
         ORDER BY j.id DESC
         LIMIT 1),
        CASE WHEN settings IS NOT NULL THEN 1 END
    );

UPDATE history
SET device = CASE
        WHEN settings LIKE '%video memory%' THEN 'gpu'
        WHEN settings LIKE '%predicted inference peak%' THEN 'cpu'
    END
WHERE result = 'restored';
"#;

/// Migration 7: `jobs` and `history` gain `bitrate_kbps`.
///
/// A lossy job records the bitrate choice it started with, so a resumed or retried job keeps its
/// own choice after the setting changes. The history row records the same choice for the format
/// label. The columns stay nullable: an older job or history row has no stored choice, and an
/// older Opus row reads as 256 kb/s in the bridge.
const MIGRATION_7: &str = r#"
ALTER TABLE jobs ADD COLUMN bitrate_kbps INTEGER;
ALTER TABLE history ADD COLUMN bitrate_kbps INTEGER;
"#;

/// Migration 8: `triage_items` gains `scan_root`, and old rows go.
///
/// Each row records the folder or file the user added for that scan. The
/// mirrored output layout then survives a route change and a restart. An
/// older row holds no scan root. No rule here invents one from the file
/// path, because a parent folder root would write a flat layout with no
/// message. Every cached row goes, as in migration 2. The jobs, history,
/// and settings tables keep their rows. The user scans a folder again to
/// fill the rows.
const MIGRATION_8: &str = r#"
ALTER TABLE triage_items ADD COLUMN scan_root TEXT;
DELETE FROM triage_items;
"#;

/// Migration 9: `jobs` gains `skip_reason`.
///
/// A skipped ending writes its reason on the job row in the same
/// transaction that ends the job. A later session then reads the
/// reason from the row and shows the skipped state. The column stays
/// nullable: a job finished before this migration holds no reason
/// and keeps its done read.
const MIGRATION_9: &str = r#"
ALTER TABLE jobs ADD COLUMN skip_reason TEXT;
"#;

/// Migration 10: `jobs` gains `unsupported_fields` and `clamped`.
///
/// A restored ending writes the fields the output could not hold and the count of clamped samples
/// on the job row in the same transaction that ends the job. A later session reads both notes from
/// the row. The columns stay nullable or default zero: a job finished before this migration holds
/// no note and reads an empty list and zero.
const MIGRATION_10: &str = r#"
ALTER TABLE jobs ADD COLUMN unsupported_fields TEXT;
ALTER TABLE jobs ADD COLUMN clamped INTEGER NOT NULL DEFAULT 0;
"#;

/// The row identifier of a job.
pub type JobId = i64;

/// One queued job to insert in a batch: the input and planned output paths, the restore choice,
/// the triage verdict, and the lossy bitrate choice in kb/s when the format has one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewJobRow {
    /// The input file path text.
    pub input_path: String,
    /// Whether the job restores the audio.
    pub restore_enabled: bool,
    /// The planned output path text, when the job has one.
    pub output_path: Option<String>,
    /// The triage verdict recorded on the row, when known.
    pub verdict: Option<Verdict>,
    /// The lossy output bitrate in kb/s, or `None` for FLAC, WAV, or an older caller.
    pub bitrate_kbps: Option<u32>,
}

impl From<(String, bool, Option<String>, Option<Verdict>)> for NewJobRow {
    fn from(
        (input_path, restore_enabled, output_path, verdict): (
            String,
            bool,
            Option<String>,
            Option<Verdict>,
        ),
    ) -> Self {
        Self {
            input_path,
            restore_enabled,
            output_path,
            verdict,
            bitrate_kbps: None,
        }
    }
}

/// Every state of the job state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum JobState {
    Queued,
    Restoring,
    Encoding,
    Tagging,
    Done,
    Failed,
    Cancelled,
}

impl JobState {
    /// The value stored in the database.
    pub fn as_str(self) -> &'static str {
        match self {
            JobState::Queued => "queued",
            JobState::Restoring => "restoring",
            JobState::Encoding => "encoding",
            JobState::Tagging => "tagging",
            JobState::Done => "done",
            JobState::Failed => "failed",
            JobState::Cancelled => "cancelled",
        }
    }

    /// Whether the state ends the job. A terminal state has no exit.
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            JobState::Done | JobState::Failed | JobState::Cancelled
        )
    }

    /// Whether a job in this state may move to `next` (task 14 scope item 4).
    ///
    /// A job with restore on moves `queued -> restoring`. A job with restore
    /// off moves `queued -> encoding`. `queued -> failed` and
    /// `queued -> cancelled` are legal for either flag. Every active state
    /// accepts `failed` and `cancelled`. `tagging -> done` ends the job.
    /// Terminal states accept nothing.
    pub fn can_transition_to(self, next: JobState, restore_enabled: bool) -> bool {
        use JobState::*;

        match self {
            Queued => match next {
                Restoring => restore_enabled,
                Encoding => !restore_enabled,
                Failed | Cancelled => true,
                _ => false,
            },
            Restoring => matches!(next, Encoding | Failed | Cancelled),
            Encoding => matches!(next, Tagging | Failed | Cancelled),
            Tagging => matches!(next, Done | Failed | Cancelled),
            Done | Failed | Cancelled => false,
        }
    }
}

impl fmt::Display for JobState {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for JobState {
    type Err = StoreError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "queued" => Ok(JobState::Queued),
            "restoring" => Ok(JobState::Restoring),
            "encoding" => Ok(JobState::Encoding),
            "tagging" => Ok(JobState::Tagging),
            "done" => Ok(JobState::Done),
            "failed" => Ok(JobState::Failed),
            "cancelled" => Ok(JobState::Cancelled),
            other => Err(StoreError::UnknownValue {
                column: "state",
                value: other.to_string(),
            }),
        }
    }
}

/// The triage verdict of one input file (SRS §4.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Restore,
    LowBenefit,
    SuspectLossless,
    Lossless,
    Unreadable,
}

impl Verdict {
    /// The value stored in the database.
    pub fn as_str(self) -> &'static str {
        match self {
            Verdict::Restore => "restore",
            Verdict::LowBenefit => "low-benefit",
            Verdict::SuspectLossless => "suspect-lossless",
            Verdict::Lossless => "lossless",
            Verdict::Unreadable => "unreadable",
        }
    }
}

impl FromStr for Verdict {
    type Err = StoreError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "restore" => Ok(Verdict::Restore),
            "low-benefit" => Ok(Verdict::LowBenefit),
            "suspect-lossless" => Ok(Verdict::SuspectLossless),
            "lossless" => Ok(Verdict::Lossless),
            "unreadable" => Ok(Verdict::Unreadable),
            other => Err(StoreError::UnknownValue {
                column: "verdict",
                value: other.to_string(),
            }),
        }
    }
}

/// The result of one history row (SRS §9.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryResult {
    Restored,
    Skipped,
    Failed,
}

impl HistoryResult {
    /// The value stored in the database.
    pub fn as_str(self) -> &'static str {
        match self {
            HistoryResult::Restored => "restored",
            HistoryResult::Skipped => "skipped",
            HistoryResult::Failed => "failed",
        }
    }
}

impl FromStr for HistoryResult {
    type Err = StoreError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "restored" => Ok(HistoryResult::Restored),
            "skipped" => Ok(HistoryResult::Skipped),
            "failed" => Ok(HistoryResult::Failed),
            other => Err(StoreError::UnknownValue {
                column: "result",
                value: other.to_string(),
            }),
        }
    }
}

/// One job in the queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    pub id: JobId,
    pub input_path: String,
    pub output_path: Option<String>,
    pub restore_enabled: bool,
    pub state: JobState,
    pub error: Option<String>,
    pub created_at: i64,
    /// The triage verdict the job carries, recorded at insert.
    pub verdict: Option<Verdict>,
    /// The chunk budget text, recorded when the settings choice is made.
    pub settings: Option<String>,
    /// The provenance value stamped into the output, recorded before the encode.
    pub provenance: Option<String>,
    /// The encode temporary path, recorded before the encode starts.
    pub temp_path: Option<String>,
    /// The SHA-256 of the input the decode read, recorded before the encode.
    pub input_sha256: Option<String>,
    /// The lossy output bitrate in kilobits per second, when the job has one.
    pub bitrate_kbps: Option<u32>,
    /// The reason a skipped ending wrote, when the job ended skipped.
    pub skip_reason: Option<String>,
    /// The fields the output format could not hold, stored at the ending.
    pub unsupported_fields: Vec<String>,
    /// The count of samples clamped to the output range, stored at the ending.
    pub clamped: usize,
}

/// The notes a finished job keeps for the Queue.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JobNotes {
    /// The fields the output format could not hold.
    pub unsupported_fields: Vec<String>,
    /// The count of samples clamped to the output range.
    pub clamped: usize,
}

/// One triaged input file. The fields match the task 16 measurements.
///
/// `modified_at` is nanoseconds since the Unix epoch (schema version 2). `scanned_at` is whole
/// seconds. `analysis_version` is the analysis version that produced the row. Migration 4
/// gives each older row the default 0, which matches no analysis version.
#[derive(Debug, Clone, PartialEq)]
pub struct TriageItem {
    pub path: String,
    /// The folder or file the user added for the scan that wrote this row.
    /// `None` only on a row no scan wrote, or on an older row a caller built
    /// by hand. Migration 8 deletes each older row.
    pub scan_root: Option<String>,
    pub size_bytes: i64,
    pub modified_at: i64,
    pub analysis_version: i64,
    pub container: Option<String>,
    pub codec: Option<String>,
    pub bitrate_kbps: Option<i64>,
    pub sample_rate_hz: Option<i64>,
    pub bit_depth: Option<i64>,
    pub duration_seconds: Option<f64>,
    pub spectral_cutoff_hz: Option<f64>,
    pub verdict: Verdict,
    pub reason: Option<String>,
    pub scanned_at: i64,
}

/// The device that ran a restore and produced the output (migration 6).
/// [Auto](crate::inference::Device::Auto) never completes a restore, so
/// it has no value here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HistoryDevice {
    /// The CPU ran the restore.
    Cpu,
    /// The GPU ran the restore.
    Gpu,
}

impl HistoryDevice {
    /// The value stored in the database.
    pub fn as_str(self) -> &'static str {
        match self {
            HistoryDevice::Cpu => "cpu",
            HistoryDevice::Gpu => "gpu",
        }
    }
}

impl FromStr for HistoryDevice {
    type Err = StoreError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "cpu" => Ok(HistoryDevice::Cpu),
            "gpu" => Ok(HistoryDevice::Gpu),
            other => Err(StoreError::UnknownValue {
                column: "device",
                value: other.to_string(),
            }),
        }
    }
}

/// One restore recorded in the history (SRS §8.8).
///
/// `input_sha256` is `None` only for a `failed` row whose file had no
/// readable hash. `insert_history` refuses an empty string in place of a
/// hash. The schema CHECK does not refuse one. Migration 3 keeps a version
/// 2 row that holds one. No shipped code wrote such a row.
///
/// `restore_ran` records whether the job ran a restore. `None` on an
/// older row means the fact is unknown, and a compare stays possible.
/// `device` is the device that produced the output. A failed,
/// cancelled, or skipped row has no device.
#[derive(Debug, Clone, PartialEq)]
pub struct HistoryRow {
    pub input_path: String,
    pub input_sha256: Option<String>,
    pub output_path: Option<String>,
    pub verdict: Option<Verdict>,
    pub settings: Option<String>,
    pub provenance: Option<String>,
    pub result: HistoryResult,
    pub recorded_at: i64,
    pub restore_ran: Option<bool>,
    pub device: Option<HistoryDevice>,
    /// The lossy output bitrate in kilobits per second, when the row has one.
    pub bitrate_kbps: Option<u32>,
}

/// One history row with its row id. The id of the last row of a page is
/// the cursor of the next page.
#[derive(Debug, Clone, PartialEq)]
pub struct HistoryEntry {
    pub id: i64,
    pub row: HistoryRow,
}

/// One newest-first page of history. `total` counts every row the filter
/// matches, not only this page. `next_cursor` is the id of the last row
/// of this page when a later page exists, and `None` at the oldest row.
#[derive(Debug, Clone, PartialEq)]
pub struct HistoryPage {
    pub entries: Vec<HistoryEntry>,
    pub next_cursor: Option<i64>,
    pub total: i64,
}

/// A failure from the store.
#[derive(Debug)]
pub enum StoreError {
    /// A SQLite call failed.
    Database(rusqlite::Error),
    /// The job cannot move from its current state to the requested state.
    IllegalTransition { from: JobState, to: JobState },
    /// A stored text value is not a known value for its column.
    UnknownValue { column: &'static str, value: String },
    /// No job has the requested id.
    JobNotFound(JobId),
    /// A history row needs an input hash, unless its result is `failed`.
    MissingInputHash { result: HistoryResult },
    /// The history row contradicts the final job state.
    IncoherentFinish {
        state: JobState,
        result: Option<HistoryResult>,
    },
    /// The database schema is newer than this build supports.
    UnsupportedSchema { found: i64, supported: i64 },
    /// A schema migration failed.
    Migration,
}

/// The startup class of a database open error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreOpenFailure {
    /// The database schema is newer than this build supports.
    NewerSchema,
    /// The database file is damaged or is not a SQLite database.
    DamagedFile,
    /// The database file is in use or the process has no permission.
    InUseOrPermission,
    /// The database file is read-only.
    ReadOnly,
    /// The disk is full.
    DiskFull,
    /// A schema migration failed.
    Migration,
    /// Any other database open error.
    Other,
}

impl StoreError {
    /// Classify a database open error for the startup message.
    pub fn open_failure(&self) -> StoreOpenFailure {
        match self {
            StoreError::UnsupportedSchema { .. } => StoreOpenFailure::NewerSchema,
            StoreError::Migration => StoreOpenFailure::Migration,
            StoreError::Database(rusqlite::Error::SqliteFailure(error, _)) => match error.code {
                rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase => {
                    StoreOpenFailure::DamagedFile
                }
                rusqlite::ErrorCode::ReadOnly => StoreOpenFailure::ReadOnly,
                rusqlite::ErrorCode::DiskFull => StoreOpenFailure::DiskFull,
                rusqlite::ErrorCode::DatabaseBusy
                | rusqlite::ErrorCode::DatabaseLocked
                | rusqlite::ErrorCode::PermissionDenied
                | rusqlite::ErrorCode::CannotOpen => StoreOpenFailure::InUseOrPermission,
                _ => StoreOpenFailure::Other,
            },
            _ => StoreOpenFailure::Other,
        }
    }
}

impl fmt::Display for StoreError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreError::Database(error) => write!(formatter, "database error: {error}"),
            StoreError::IllegalTransition { from, to } => {
                write!(formatter, "a job cannot move from {from} to {to}")
            }
            StoreError::UnknownValue { column, value } => {
                write!(formatter, "unknown {column} value: {value}")
            }
            StoreError::JobNotFound(id) => write!(formatter, "no job with id {id}"),
            StoreError::MissingInputHash { result } => write!(
                formatter,
                "a {} history row needs an input hash",
                result.as_str()
            ),
            StoreError::IncoherentFinish { state, result } => match result {
                Some(result) => write!(
                    formatter,
                    "a job ending in {state} cannot carry a {} history row",
                    result.as_str()
                ),
                None => write!(
                    formatter,
                    "a job ending in {state} needs the matching history row"
                ),
            },
            StoreError::UnsupportedSchema { found, supported } => write!(
                formatter,
                "the database schema is version {found}, but this build supports version {supported}"
            ),
            StoreError::Migration => write!(formatter, "database migration failed"),
        }
    }
}

impl std::error::Error for StoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            StoreError::Database(error) => Some(error),
            _ => None,
        }
    }
}

impl From<rusqlite::Error> for StoreError {
    fn from(error: rusqlite::Error) -> Self {
        StoreError::Database(error)
    }
}

fn keep_database_error_after_migration(error: &rusqlite::Error) -> bool {
    matches!(
        error,
        rusqlite::Error::SqliteFailure(ffi, _)
            if matches!(
                ffi.code,
                rusqlite::ErrorCode::ReadOnly
                    | rusqlite::ErrorCode::DiskFull
                    | rusqlite::ErrorCode::DatabaseBusy
                    | rusqlite::ErrorCode::DatabaseLocked
                    | rusqlite::ErrorCode::PermissionDenied
                    | rusqlite::ErrorCode::DatabaseCorrupt
                    | rusqlite::ErrorCode::NotADatabase
                    | rusqlite::ErrorCode::CannotOpen
                    | rusqlite::ErrorCode::SystemIoFailure
            )
    )
}

/// A handle to the SQLite database.
pub struct Store {
    connection: Connection,
    path: std::path::PathBuf,
}

impl Store {
    /// Opens the database at `path`, creating it when absent and running the
    /// schema migrations it needs.
    ///
    /// `open` does not touch the jobs. A second open while work still runs must
    /// not disturb that work. Call [`Store::recover_interrupted_jobs`] once at
    /// startup to requeue jobs that an earlier run left in flight.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StoreError> {
        let owned = path.as_ref().to_path_buf();
        let mut connection = Connection::open(&owned)?;
        register_lower_function(&connection)?;
        let found = read_user_version(&connection)?;
        if found > SCHEMA_VERSION {
            return Err(StoreError::UnsupportedSchema {
                found,
                supported: SCHEMA_VERSION,
            });
        }
        match migrate(&mut connection, found) {
            Ok(()) => {}
            Err(StoreError::Database(error)) => {
                if keep_database_error_after_migration(&error) {
                    return Err(StoreError::Database(error));
                }
                return Err(StoreError::Migration);
            }
            Err(_) => return Err(StoreError::Migration),
        }
        Ok(Self {
            connection,
            path: owned,
        })
    }

    /// The database file path this handle opened. The pipeline keeps each job resume
    /// file in a `resume` folder beside the database (ticket 71).
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Moves every interrupted job back to `queued` and returns how many moved.
    ///
    /// An interrupted job is one in `restoring`, `encoding`, or `tagging`,
    /// because no worker in this run owns it. The app calls this once at
    /// startup, before it starts any worker and before it opens a second
    /// handle. `open` does not call it, so a second open leaves live jobs
    /// alone.
    pub fn recover_interrupted_jobs(&self) -> Result<usize, StoreError> {
        let moved = self.connection.execute(
            "UPDATE jobs SET state = 'queued'
             WHERE state IN ('restoring', 'encoding', 'tagging')",
            [],
        )?;
        Ok(moved)
    }

    /// The schema version stored in `PRAGMA user_version`.
    pub fn schema_version(&self) -> Result<i64, StoreError> {
        read_user_version(&self.connection)
    }

    /// Writes a setting, replacing any earlier value.
    pub fn set_setting(&self, key: &str, value: &str) -> Result<(), StoreError> {
        self.connection.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    /// Reads a setting, or `None` when it was never written.
    pub fn setting(&self, key: &str) -> Result<Option<String>, StoreError> {
        let mut statement = self
            .connection
            .prepare("SELECT value FROM settings WHERE key = ?1")?;
        let mut rows = statement.query([key])?;
        match rows.next()? {
            Some(row) => Ok(Some(row.get(0)?)),
            None => Ok(None),
        }
    }

    /// Adds a job in the `queued` state and returns its id.
    pub fn insert_job(&self, input_path: &str, restore_enabled: bool) -> Result<JobId, StoreError> {
        self.connection.execute(
            "INSERT INTO jobs (input_path, restore_enabled, state, created_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                input_path,
                restore_enabled as i64,
                JobState::Queued.as_str(),
                now_unix()
            ],
        )?;
        Ok(self.connection.last_insert_rowid())
    }

    /// Reads one job by id.
    pub fn job(&self, id: JobId) -> Result<Job, StoreError> {
        let mut statement = self.connection.prepare(
            "SELECT id, input_path, output_path, restore_enabled, state, error, created_at, verdict, settings, provenance, temp_path, input_sha256, bitrate_kbps, skip_reason, unsupported_fields, clamped
             FROM jobs WHERE id = ?1",
        )?;
        let mut rows = statement.query([id])?;
        match rows.next()? {
            Some(row) => job_from_row(row),
            None => Err(StoreError::JobNotFound(id)),
        }
    }

    /// Moves a job to `next`.
    ///
    /// The validation covers the job's state and its restore setting. The write
    /// is conditional on the state that was read, so a change from another
    /// writer cannot be overwritten. On that conflict the store re-reads the
    /// job and returns [`StoreError::IllegalTransition`].
    pub fn transition_job(&self, id: JobId, next: JobState) -> Result<(), StoreError> {
        let from = self.job(id)?.state;
        if !from.can_transition_to(next, self.job(id)?.restore_enabled) {
            return Err(StoreError::IllegalTransition { from, to: next });
        }
        let changed = self.connection.execute(
            "UPDATE jobs SET state = ?1 WHERE id = ?2 AND state = ?3",
            params![next.as_str(), id, from.as_str()],
        )?;
        if changed == 1 {
            return Ok(());
        }
        let from = self.job(id)?.state;
        Err(StoreError::IllegalTransition { from, to: next })
    }

    /// Writes one triage result, replacing an earlier row for the same path.
    pub fn upsert_triage_item(&self, item: &TriageItem) -> Result<(), StoreError> {
        self.connection.execute(
            "INSERT INTO triage_items (
                 path, size_bytes, modified_at, container, codec, bitrate_kbps,
                 sample_rate_hz, bit_depth, duration_seconds, spectral_cutoff_hz,
                 verdict, reason, scanned_at, analysis_version, scan_root)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
             ON CONFLICT(path) DO UPDATE SET
                 size_bytes = excluded.size_bytes,
                 modified_at = excluded.modified_at,
                 container = excluded.container,
                 codec = excluded.codec,
                 bitrate_kbps = excluded.bitrate_kbps,
                 sample_rate_hz = excluded.sample_rate_hz,
                 bit_depth = excluded.bit_depth,
                 duration_seconds = excluded.duration_seconds,
                 spectral_cutoff_hz = excluded.spectral_cutoff_hz,
                 verdict = excluded.verdict,
                 reason = excluded.reason,
                 scanned_at = excluded.scanned_at,
                 analysis_version = excluded.analysis_version,
                 scan_root = excluded.scan_root",
            params![
                item.path,
                item.size_bytes,
                item.modified_at,
                item.container,
                item.codec,
                item.bitrate_kbps,
                item.sample_rate_hz,
                item.bit_depth,
                item.duration_seconds,
                item.spectral_cutoff_hz,
                item.verdict.as_str(),
                item.reason,
                item.scanned_at,
                item.analysis_version,
                item.scan_root,
            ],
        )?;
        Ok(())
    }

    /// Reads the triage result for one path, or `None` when absent.
    pub fn triage_item(&self, path: &str) -> Result<Option<TriageItem>, StoreError> {
        let mut statement = self.connection.prepare(
            "SELECT path, size_bytes, modified_at, container, codec, bitrate_kbps,
                    sample_rate_hz, bit_depth, duration_seconds, spectral_cutoff_hz,
                    verdict, reason, scanned_at, analysis_version, scan_root
             FROM triage_items WHERE path = ?1",
        )?;
        let mut rows = statement.query([path])?;
        match rows.next()? {
            Some(row) => Ok(Some(triage_item_from_row(row)?)),
            None => Ok(None),
        }
    }

    /// Reads every triage result, ordered by path.
    pub fn triage_items(&self) -> Result<Vec<TriageItem>, StoreError> {
        let mut statement = self.connection.prepare(
            "SELECT path, size_bytes, modified_at, container, codec, bitrate_kbps,
                    sample_rate_hz, bit_depth, duration_seconds, spectral_cutoff_hz,
                    verdict, reason, scanned_at, analysis_version, scan_root
             FROM triage_items ORDER BY path",
        )?;
        let mut rows = statement.query([])?;
        let mut items = Vec::new();
        while let Some(row) = rows.next()? {
            items.push(triage_item_from_row(row)?);
        }
        Ok(items)
    }

    /// Removes the triage results for `paths` in one transaction.
    ///
    /// One transaction holds the whole batch. A failure on any path fails the batch and leaves
    /// every row in place. A path with no row is not an error. An empty list does nothing.
    pub fn delete_triage_items(&self, paths: &[String]) -> Result<(), StoreError> {
        if paths.is_empty() {
            return Ok(());
        }
        let transaction = self.connection.unchecked_transaction()?;
        {
            let mut statement = transaction.prepare("DELETE FROM triage_items WHERE path = ?1")?;
            for path in paths {
                statement.execute([path.as_str()])?;
            }
        }
        transaction.commit()?;
        Ok(())
    }

    /// Appends one history row and returns its id.
    ///
    /// A row with no input hash needs the `failed` result. An empty string
    /// is not a hash, so this method refuses one under any result. Both
    /// cases return [`StoreError::MissingInputHash`]. The schema CHECK
    /// refuses only a NULL hash outside a `failed` row. It does not refuse
    /// an empty string. Migration 3 keeps a version 2 row that holds one.
    /// No shipped code wrote such a row.
    pub fn insert_history(&self, row: &HistoryRow) -> Result<i64, StoreError> {
        validate_history_hash(row)?;
        insert_history_row(&self.connection, row)?;
        Ok(self.connection.last_insert_rowid())
    }

    /// Reads every job in insertion order.
    pub fn jobs(&self) -> Result<Vec<Job>, StoreError> {
        let mut statement = self.connection.prepare(
            "SELECT id, input_path, output_path, restore_enabled, state, error, created_at, verdict, settings, provenance, temp_path, input_sha256, bitrate_kbps, skip_reason, unsupported_fields, clamped
             FROM jobs ORDER BY id",
        )?;
        let mut rows = statement.query([])?;
        let mut items = Vec::new();
        while let Some(row) = rows.next()? {
            items.push(job_from_row(row)?);
        }
        Ok(items)
    }

    /// Inserts a whole batch of queued jobs with their output paths and bitrate choices in one
    /// transaction.
    ///
    /// Each item is a [`NewJobRow`] or, for callers with no bitrate choice, the legacy
    /// `(input path, restore enabled, output path, verdict)` tuple. The commit is all or nothing,
    /// so a crash cannot leave a batch half inserted or a job without its output path. The
    /// returned IDs follow the item order.
    pub fn insert_jobs<I>(&self, items: &[I]) -> Result<Vec<JobId>, StoreError>
    where
        I: Clone + Into<NewJobRow>,
    {
        let transaction = self.connection.unchecked_transaction()?;
        let mut ids = Vec::with_capacity(items.len());
        for item in items {
            let row: NewJobRow = item.clone().into();
            transaction.execute(
                "INSERT INTO jobs (
                     input_path, output_path, restore_enabled, state, created_at, verdict,
                     bitrate_kbps)
                 VALUES (?1, ?2, ?3, 'queued', ?4, ?5, ?6)",
                params![
                    row.input_path,
                    row.output_path,
                    row.restore_enabled,
                    now_unix(),
                    row.verdict.map(Verdict::as_str),
                    row.bitrate_kbps.map(i64::from)
                ],
            )?;
            ids.push(transaction.last_insert_rowid());
        }
        transaction.commit()?;
        Ok(ids)
    }

    /// Records the settings text of a job when the chunk choice is made.
    ///
    /// Startup recovery reads it back for the repaired history row. An
    /// unknown job id returns [`StoreError::JobNotFound`].
    pub fn set_job_settings(&self, id: JobId, settings: Option<&str>) -> Result<(), StoreError> {
        let changed = self.connection.execute(
            "UPDATE jobs SET settings = ?1 WHERE id = ?2",
            params![settings, id],
        )?;
        if changed == 0 {
            return Err(StoreError::JobNotFound(id));
        }
        Ok(())
    }

    /// Records the provenance value, the encode temporary path, and the input hash.
    ///
    /// All three land in one update before the encode starts. Startup
    /// recovery pairs a finished output with its job by the exact recorded
    /// provenance value and writes the recorded hash, with no second read
    /// of the input. It removes only the recorded temporary file of a
    /// requeued job. An unknown job id returns [`StoreError::JobNotFound`].
    pub fn set_job_provenance_temp(
        &self,
        id: JobId,
        provenance: &str,
        temp_path: &str,
        input_sha256: &str,
    ) -> Result<(), StoreError> {
        let changed = self.connection.execute(
            "UPDATE jobs SET provenance = ?1, temp_path = ?2, input_sha256 = ?3 WHERE id = ?4",
            params![provenance, temp_path, input_sha256, id],
        )?;
        if changed == 0 {
            return Err(StoreError::JobNotFound(id));
        }
        Ok(())
    }

    /// Sets or clears the recorded encode temporary path of a job.
    ///
    /// `finish_job` settles the column in its transaction. Recovery calls this to
    /// clear a stale path after a successful sweep of a row that is not ending.
    /// An unknown job id returns [`StoreError::JobNotFound`].
    pub fn set_job_temp_path(&self, id: JobId, temp_path: Option<&str>) -> Result<(), StoreError> {
        let changed = self.connection.execute(
            "UPDATE jobs SET temp_path = ?1 WHERE id = ?2",
            params![temp_path, id],
        )?;
        if changed == 0 {
            return Err(StoreError::JobNotFound(id));
        }
        Ok(())
    }

    /// Records the planned output path of a job.
    ///
    /// The pipeline writes the path at batch start, before any stage runs. Recovery reads it
    /// back to pair a finished output with its job. An unknown job id returns
    /// [`StoreError::JobNotFound`].
    pub fn set_job_output_path(&self, id: JobId, output_path: &str) -> Result<(), StoreError> {
        let changed = self.connection.execute(
            "UPDATE jobs SET output_path = ?1 WHERE id = ?2",
            params![output_path, id],
        )?;
        if changed == 0 {
            return Err(StoreError::JobNotFound(id));
        }
        Ok(())
    }

    /// Ends a job in one transaction: the state walk, the error text, and the history row.
    ///
    /// `final_state` must be terminal. The walk from the current state to `final_state` uses
    /// only legal edges of [`JobState::can_transition_to`]. It passes through `restoring` only
    /// when the job has restore on, then `encoding`, then `tagging`, as far as the edges reach.
    /// A target no legal walk can reach returns [`StoreError::IllegalTransition`] and writes
    /// nothing. The history row, when given, passes the same hash rule as
    /// [`Store::insert_history`]. When the rule fails, nothing is written. The job row error
    /// becomes `error` in the same commit, so a failed job always carries its reason beside
    /// its state. A crash cannot split the row from the state, and no rerun writes a second
    /// row for the same ending. The transaction also settles `temp_path` from
    /// `keep_temp_path`: `None` clears the column, so a finished row
    /// never makes a later start touch its old temporary path again. `Some(path)`
    /// keeps that path, for a temporary the caller could not remove. The settle
    /// commits with the ending, so no second write can split the two.
    ///
    /// The history row must agree with the final state. `Done` carries a
    /// `Restored` or `Skipped` row. `Failed` carries a `Failed` row.
    /// `Cancelled` carries no row. Any other pair returns
    /// [`StoreError::IncoherentFinish`] and writes nothing.
    #[allow(clippy::too_many_arguments)]
    pub fn finish_job(
        &self,
        id: JobId,
        history: Option<&HistoryRow>,
        final_state: JobState,
        error: Option<&str>,
        keep_temp_path: Option<&str>,
        skip_reason: Option<&str>,
        notes: &JobNotes,
    ) -> Result<(), StoreError> {
        let result = history.map(|row| row.result);
        let coherent = match final_state {
            JobState::Done => matches!(
                result,
                Some(HistoryResult::Restored | HistoryResult::Skipped)
            ),
            JobState::Failed => result == Some(HistoryResult::Failed),
            JobState::Cancelled => result.is_none(),
            // A non-terminal target keeps the IllegalTransition refusal below.
            _ => true,
        };
        if !coherent {
            return Err(StoreError::IncoherentFinish {
                state: final_state,
                result,
            });
        }
        // Only a skipped ending writes a reason, and a skipped ending
        // always writes one. The reason lands on the job row in the
        // same transaction that ends the job.
        if skip_reason.is_some() != (result == Some(HistoryResult::Skipped)) {
            return Err(StoreError::IncoherentFinish {
                state: final_state,
                result,
            });
        }
        if let Some(row) = history {
            validate_history_hash(row)?;
        }
        let transaction = self.connection.unchecked_transaction()?;
        let job = {
            let mut statement = transaction.prepare(
                "SELECT id, input_path, output_path, restore_enabled, state, error, created_at, verdict, settings, provenance, temp_path, input_sha256, bitrate_kbps, skip_reason, unsupported_fields, clamped
                 FROM jobs WHERE id = ?1",
            )?;
            let mut rows = statement.query([id])?;
            match rows.next()? {
                Some(row) => job_from_row(row)?,
                None => return Err(StoreError::JobNotFound(id)),
            }
        };
        if !final_state.is_terminal() {
            return Err(StoreError::IllegalTransition {
                from: job.state,
                to: final_state,
            });
        }
        let mut path = vec![job.state];
        let mut current = job.state;
        for candidate in [JobState::Restoring, JobState::Encoding, JobState::Tagging] {
            if current.can_transition_to(candidate, job.restore_enabled) {
                path.push(candidate);
                current = candidate;
            }
        }
        if !current.can_transition_to(final_state, job.restore_enabled) {
            return Err(StoreError::IllegalTransition {
                from: current,
                to: final_state,
            });
        }
        path.push(final_state);
        for step in &path[1..] {
            transaction.execute(
                "UPDATE jobs SET state = ?1 WHERE id = ?2",
                params![step.as_str(), id],
            )?;
        }
        transaction.execute(
            "UPDATE jobs SET error = ?1 WHERE id = ?2",
            params![error, id],
        )?;
        transaction.execute(
            "UPDATE jobs SET temp_path = ?1 WHERE id = ?2",
            params![keep_temp_path, id],
        )?;
        transaction.execute(
            "UPDATE jobs SET skip_reason = ?1 WHERE id = ?2",
            params![skip_reason, id],
        )?;
        let unsupported_fields = if notes.unsupported_fields.is_empty() {
            None
        } else {
            Some(
                serde_json::to_string(&notes.unsupported_fields)
                    .expect("a string list serializes to JSON"),
            )
        };
        transaction.execute(
            "UPDATE jobs SET unsupported_fields = ?1, clamped = ?2 WHERE id = ?3",
            params![unsupported_fields, notes.clamped as i64, id],
        )?;
        if let Some(row) = history {
            insert_history_row(&transaction, row)?;
        }
        transaction.commit()?;
        Ok(())
    }

    /// Ends a queued job cancelled in one conditional write. Returns
    /// `true` when this call wrote the ending. A job in every other
    /// state keeps its state and the call returns `false`.
    ///
    /// The condition on the current state is the claim: the caller
    /// that needs a waiting job done now (a cancel from the page)
    /// writes only while the job still waits. Exactly one writer
    /// takes the ending. The run loop either never starts the job or
    /// stands down when it finds the cancelled state. No history row
    /// belongs to a cancelled ending.
    pub fn finish_cancelled_if_queued(&self, id: JobId) -> Result<bool, StoreError> {
        let changed = self.connection.execute(
            "UPDATE jobs SET state = ?1, error = NULL, temp_path = NULL
             WHERE id = ?2 AND state = ?3",
            params![JobState::Cancelled.as_str(), id, JobState::Queued.as_str()],
        )?;
        Ok(changed == 1)
    }

    /// Reads the history in insertion order.
    pub fn history(&self) -> Result<Vec<HistoryRow>, StoreError> {
        let mut statement = self.connection.prepare(
            "SELECT input_path, input_sha256, output_path, verdict, settings,
                    provenance, result, recorded_at, restore_ran, device, bitrate_kbps
             FROM history ORDER BY id",
        )?;
        let mut rows = statement.query([])?;
        let mut items = Vec::new();
        while let Some(row) = rows.next()? {
            items.push(history_from_row(row)?);
        }
        Ok(items)
    }

    /// Reads one newest-first page of history. `limit` reads at least one
    /// row at a time. `cursor` is the id of the last row of the page
    /// before it, and the page holds the rows with smaller ids. A new row
    /// between two pages has a larger id, so it never shifts a later
    /// page. `name_filter` keeps the rows whose input path holds the
    /// filter text, without regard to upper or lower case. The query
    /// folds both texts with `ml_lower`: Unicode lowercase, `ß` folded
    /// to `ss`, and NFC composition. So `Ä` matches in either
    /// normalization form, and `STRASSE` matches `straße`. The text is
    /// a plain substring, so `%` and `_` match only themselves.
    pub fn history_page(
        &self,
        limit: usize,
        cursor: Option<i64>,
        name_filter: Option<&str>,
    ) -> Result<HistoryPage, StoreError> {
        let limit = limit.max(1);
        let fetch = i64::try_from(limit.saturating_add(1)).unwrap_or(i64::MAX);
        let mut statement = self.connection.prepare(
            "SELECT id, input_path, input_sha256, output_path, verdict, settings,
                    provenance, result, recorded_at, restore_ran, device, bitrate_kbps
             FROM history
             WHERE (?1 IS NULL OR id < ?1)
               AND (?2 IS NULL OR instr(ml_lower(input_path), ml_lower(?2)) > 0)
             ORDER BY id DESC
             LIMIT ?3",
        )?;
        let mut rows = statement.query(params![cursor, name_filter, fetch])?;
        let mut entries = Vec::new();
        while let Some(row) = rows.next()? {
            entries.push(history_entry_from_row(row)?);
        }
        drop(rows);
        drop(statement);
        let next_cursor = if entries.len() > limit {
            entries.truncate(limit);
            entries.last().map(|entry| entry.id)
        } else {
            None
        };
        let total: i64 = self.connection.query_row(
            "SELECT COUNT(*) FROM history
             WHERE (?1 IS NULL OR instr(ml_lower(input_path), ml_lower(?1)) > 0)",
            [name_filter],
            |row| row.get(0),
        )?;
        Ok(HistoryPage {
            entries,
            next_cursor,
            total,
        })
    }

    /// Reads one history row by its id, or `None` when no row has it.
    pub fn history_entry(&self, id: i64) -> Result<Option<HistoryEntry>, StoreError> {
        let mut statement = self.connection.prepare(
            "SELECT id, input_path, input_sha256, output_path, verdict, settings,
                    provenance, result, recorded_at, restore_ran, device, bitrate_kbps
             FROM history WHERE id = ?1",
        )?;
        let mut rows = statement.query([id])?;
        match rows.next()? {
            Some(row) => Ok(Some(history_entry_from_row(row)?)),
            None => Ok(None),
        }
    }
}

/// Registers `ml_lower`, the filter fold of one text. SQLite folds
/// only ASCII letters. The history name filter needs the full fold,
/// so the query calls this function on both sides of the substring
/// test. The fold lowercases, folds `ß` to `ss`, and composes to
/// NFC, so a name in either normalization form matches either form
/// of the filter text. ASCII text takes the fast path and allocates
/// only the lowered copy.
fn register_lower_function(connection: &Connection) -> Result<(), StoreError> {
    use rusqlite::functions::FunctionFlags;
    use unicode_normalization::UnicodeNormalization;

    connection.create_scalar_function(
        "ml_lower",
        1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |context| {
            let text: Option<String> = context.get(0)?;
            Ok(text.map(|text| {
                if text.is_ascii() {
                    text.to_ascii_lowercase()
                } else {
                    let lowered = text.to_lowercase().replace('ß', "ss");
                    lowered.nfc().collect()
                }
            }))
        },
    )?;
    Ok(())
}

/// The hash rule of one history row. An empty string is not a hash under any result. A missing
/// hash needs the `failed` result.
fn validate_history_hash(row: &HistoryRow) -> Result<(), StoreError> {
    let empty_hash = row.input_sha256.as_deref() == Some("");
    if empty_hash || (row.input_sha256.is_none() && row.result != HistoryResult::Failed) {
        return Err(StoreError::MissingInputHash { result: row.result });
    }
    Ok(())
}

/// Inserts one validated history row through `connection`, which may be a transaction.
fn insert_history_row(connection: &Connection, row: &HistoryRow) -> Result<(), StoreError> {
    connection.execute(
        "INSERT INTO history (
             input_path, input_sha256, output_path, verdict, settings,
             provenance, result, recorded_at, restore_ran, device, bitrate_kbps)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            row.input_path,
            row.input_sha256.as_deref(),
            row.output_path,
            row.verdict.map(Verdict::as_str),
            row.settings,
            row.provenance,
            row.result.as_str(),
            row.recorded_at,
            row.restore_ran.map(|ran| ran as i64),
            row.device.map(HistoryDevice::as_str),
            row.bitrate_kbps.map(i64::from),
        ],
    )?;
    Ok(())
}

/// Runs every migration above the stored version, one time each, in one transaction.
///
/// Each block is guarded by its own version, so a later migration 2 does not
/// replay migration 1. A caller rejects a version above `SCHEMA_VERSION`
/// before this runs. One transaction holds the whole chain and commits once.
/// A failure at any step rolls the whole chain back. The stored version takes
/// part in the transaction, so a failed chain keeps the version it started at.
fn migrate(connection: &mut Connection, from: i64) -> Result<(), StoreError> {
    if from >= SCHEMA_VERSION {
        return Ok(());
    }
    let transaction = connection.transaction()?;
    if from < 1 {
        transaction.execute_batch(MIGRATION_1)?;
    }
    if from < 2 {
        transaction.execute_batch(MIGRATION_2)?;
    }
    if from < 3 {
        transaction.execute_batch(MIGRATION_3)?;
    }
    if from < 4 {
        transaction.execute_batch(MIGRATION_4)?;
    }
    if from < 5 {
        transaction.execute_batch(MIGRATION_5)?;
    }
    if from < 6 {
        transaction.execute_batch(MIGRATION_6)?;
    }
    if from < 7 {
        transaction.execute_batch(MIGRATION_7)?;
    }
    if from < 8 {
        transaction.execute_batch(MIGRATION_8)?;
    }
    if from < 9 {
        transaction.execute_batch(MIGRATION_9)?;
    }
    if from < 10 {
        transaction.execute_batch(MIGRATION_10)?;
    }
    transaction.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION};"))?;
    transaction.commit()?;
    Ok(())
}

fn read_user_version(connection: &Connection) -> Result<i64, StoreError> {
    let version = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
    Ok(version)
}

fn job_from_row(row: &Row<'_>) -> Result<Job, StoreError> {
    Ok(Job {
        id: row.get(0)?,
        input_path: row.get(1)?,
        output_path: row.get(2)?,
        restore_enabled: row.get::<_, i64>(3)? != 0,
        state: row.get::<_, String>(4)?.parse()?,
        error: row.get(5)?,
        created_at: row.get(6)?,
        verdict: row
            .get::<_, Option<String>>(7)?
            .map(|value| value.parse())
            .transpose()?,
        settings: row.get(8)?,
        provenance: row.get(9)?,
        temp_path: row.get(10)?,
        input_sha256: row.get(11)?,
        bitrate_kbps: row
            .get::<_, Option<i64>>(12)?
            .and_then(|value| u32::try_from(value).ok()),
        skip_reason: row.get(13)?,
        unsupported_fields: row
            .get::<_, Option<String>>(14)?
            .map(|text| serde_json::from_str::<Vec<String>>(&text).unwrap_or_default())
            .unwrap_or_default(),
        clamped: row
            .get::<_, i64>(15)
            .ok()
            .and_then(|value| usize::try_from(value).ok())
            .unwrap_or(0),
    })
}

fn triage_item_from_row(row: &Row<'_>) -> Result<TriageItem, StoreError> {
    Ok(TriageItem {
        path: row.get(0)?,
        size_bytes: row.get(1)?,
        modified_at: row.get(2)?,
        container: row.get(3)?,
        codec: row.get(4)?,
        bitrate_kbps: row.get(5)?,
        sample_rate_hz: row.get(6)?,
        bit_depth: row.get(7)?,
        duration_seconds: row.get(8)?,
        spectral_cutoff_hz: row.get(9)?,
        verdict: row.get::<_, String>(10)?.parse()?,
        reason: row.get(11)?,
        scanned_at: row.get(12)?,
        analysis_version: row.get(13)?,
        scan_root: row.get(14)?,
    })
}

fn history_from_row(row: &Row<'_>) -> Result<HistoryRow, StoreError> {
    let verdict = row
        .get::<_, Option<String>>(3)?
        .map(|value| value.parse())
        .transpose()?;
    Ok(HistoryRow {
        input_path: row.get(0)?,
        input_sha256: row.get(1)?,
        output_path: row.get(2)?,
        verdict,
        settings: row.get(4)?,
        provenance: row.get(5)?,
        result: row.get::<_, String>(6)?.parse()?,
        recorded_at: row.get(7)?,
        restore_ran: row.get::<_, Option<i64>>(8)?.map(|ran| ran != 0),
        device: row
            .get::<_, Option<String>>(9)?
            .map(|value| value.parse())
            .transpose()?,
        bitrate_kbps: row
            .get::<_, Option<i64>>(10)?
            .and_then(|value| u32::try_from(value).ok()),
    })
}

/// Reads one history entry. Column 0 holds the id. The row columns
/// follow in the same order as [`history_from_row`].
fn history_entry_from_row(row: &Row<'_>) -> Result<HistoryEntry, StoreError> {
    let verdict = row
        .get::<_, Option<String>>(4)?
        .map(|value| value.parse())
        .transpose()?;
    Ok(HistoryEntry {
        id: row.get(0)?,
        row: HistoryRow {
            input_path: row.get(1)?,
            input_sha256: row.get(2)?,
            output_path: row.get(3)?,
            verdict,
            settings: row.get(5)?,
            provenance: row.get(6)?,
            result: row.get::<_, String>(7)?.parse()?,
            recorded_at: row.get(8)?,
            restore_ran: row.get::<_, Option<i64>>(9)?.map(|ran| ran != 0),
            device: row
                .get::<_, Option<String>>(10)?
                .map(|value| value.parse())
                .transpose()?,
            bitrate_kbps: row
                .get::<_, Option<i64>>(11)?
                .and_then(|value| u32::try_from(value).ok()),
        },
    })
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::time::{SystemTime, UNIX_EPOCH};

    use sha2::{Digest, Sha256};

    use super::*;

    const PINNED_MIGRATION_HASHES: [(i64, &str, &str); 10] = [
        (
            1,
            MIGRATION_1,
            "a7f220e1ac76dc21e7c4f0fabe81ebcf9b18c1ee181560aa4ed3db9b3aae5805",
        ),
        (
            2,
            MIGRATION_2,
            "a424913a9a53e7f92c6cb3f3e41dce3d4b54845f43099333280e6b283a18393f",
        ),
        (
            3,
            MIGRATION_3,
            "ded164b08167ee8cc31b4ec695f11bb8545cc1f4b49aa6f0148651b3cddca8fe",
        ),
        (
            4,
            MIGRATION_4,
            "cec1d6c42c305eeff51683577c1bd61587a710c048c4af2bd181c525d5902873",
        ),
        (
            5,
            MIGRATION_5,
            "fe185046bd1a9b07f6fd625ff2d43d539d94d379523b624578703ef688728307",
        ),
        (
            6,
            MIGRATION_6,
            "da99f31df78fa5243e6b6afab0fd3eabae410ce132d576af4402b508c562226c",
        ),
        (
            7,
            MIGRATION_7,
            "aea4d82fc2df06aa87857d4fb4fc9d89becacfa50e58d6dcb4439ecd1b73cae6",
        ),
        (
            8,
            MIGRATION_8,
            "96a4ea9fc83901fc5a6e2d28a71ed2a000705ef540b34b1f3fe4bc14d5de69b6",
        ),
        (
            9,
            MIGRATION_9,
            "225776ebbf0b3a13aaca8cb02517d13b83a383ff2ed4fa11abc787a9b56906ac",
        ),
        (
            10,
            MIGRATION_10,
            "82f752211252f1fdcff013482323570757dd2f9fcc7e7e49e5113d29798bb780",
        ),
    ];

    fn migration_sha256(text: &str) -> String {
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        format!("{:x}", Sha256::digest(normalized.as_bytes()))
    }

    #[test]
    fn migrations_1_to_10_keep_their_exact_text() {
        for (number, text, expected) in PINNED_MIGRATION_HASHES {
            let actual = migration_sha256(text);
            assert_eq!(
                actual, expected,
                "Migration {number} changed. Add a new migration with a higher number. Do not edit an old migration. A database that already ran the old text does not run the changed text again. Restore the old text of migration {number} and put the change in the new migration. Expected SHA-256 {expected}, got {actual}."
            );
        }
    }

    #[test]
    fn failed_migration_keeps_database_error_codes_for_damage_io_and_permission() {
        let cases = [
            (11, true),
            (26, true),
            (14, true),
            (10, true),
            (8, true),
            (13, true),
            (5, true),
            (6, true),
            (3, true),
            (1, false),
        ];
        for (code, keep) in cases {
            let error = rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(code),
                Some("sqlite".to_string()),
            );
            assert_eq!(
                keep_database_error_after_migration(&error),
                keep,
                "SQLite result code {code}"
            );
        }
    }

    /// A temporary database file that is deleted when it drops.
    struct TempDb {
        path: PathBuf,
    }

    impl TempDb {
        fn new(tag: &str) -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};

            static COUNTER: AtomicU64 = AtomicU64::new(0);

            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
            let mut path = std::env::temp_dir();
            path.push(format!(
                "melomae-store-{tag}-{}-{nanos}-{sequence}.db",
                std::process::id()
            ));
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDb {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
            for suffix in ["-journal", "-wal", "-shm"] {
                let mut sidecar = self.path.clone().into_os_string();
                sidecar.push(suffix);
                let _ = std::fs::remove_file(PathBuf::from(sidecar));
            }
        }
    }

    fn columns(store: &Store, table: &str) -> Vec<String> {
        let mut statement = store
            .connection
            .prepare(&format!("PRAGMA table_info({table})"))
            .unwrap();
        statement
            .query_map([], |row| row.get::<_, String>(1))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    }

    const ALL_STATES: [JobState; 7] = [
        JobState::Queued,
        JobState::Restoring,
        JobState::Encoding,
        JobState::Tagging,
        JobState::Done,
        JobState::Failed,
        JobState::Cancelled,
    ];

    #[test]
    fn transition_table_accepts_legal_and_rejects_illegal() {
        use JobState::*;

        for restore_enabled in [false, true] {
            for from in ALL_STATES {
                for to in ALL_STATES {
                    let expected = match from {
                        Queued => match to {
                            Restoring => restore_enabled,
                            Encoding => !restore_enabled,
                            Failed | Cancelled => true,
                            _ => false,
                        },
                        Restoring => matches!(to, Encoding | Failed | Cancelled),
                        Encoding => matches!(to, Tagging | Failed | Cancelled),
                        Tagging => matches!(to, Done | Failed | Cancelled),
                        Done | Failed | Cancelled => false,
                    };
                    assert_eq!(
                        from.can_transition_to(to, restore_enabled),
                        expected,
                        "unexpected rule for restore_enabled={restore_enabled}, {from:?} -> {to:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn illegal_transition_returns_a_typed_error_and_keeps_the_state() {
        let db = TempDb::new("illegal");
        let store = Store::open(db.path()).unwrap();
        let id = store.insert_job("/music/a.mp3", true).unwrap();

        let error = store.transition_job(id, JobState::Done).unwrap_err();
        match error {
            StoreError::IllegalTransition { from, to } => {
                assert_eq!(from, JobState::Queued);
                assert_eq!(to, JobState::Done);
            }
            other => panic!("expected an IllegalTransition, got {other:?}"),
        }
        assert_eq!(store.job(id).unwrap().state, JobState::Queued);

        store.transition_job(id, JobState::Restoring).unwrap();
        assert_eq!(store.job(id).unwrap().state, JobState::Restoring);
    }

    #[test]
    fn ticket76_migration_7_adds_the_bitrate_columns() {
        let db = TempDb::new("migrate7");
        let store = Store::open(db.path()).expect("open the store");
        assert_eq!(
            store.schema_version().unwrap(),
            10,
            "the store opens at the current version"
        );
        assert!(columns(&store, "jobs").contains(&"bitrate_kbps".to_string()));
        assert!(columns(&store, "history").contains(&"bitrate_kbps".to_string()));
    }

    #[test]
    fn migration_8_adds_the_scan_root_and_clears_old_triage_rows() {
        let db = TempDb::new("migrate8");
        {
            let connection = Connection::open(db.path()).unwrap();
            connection.execute_batch(MIGRATION_1).unwrap();
            connection.execute_batch(MIGRATION_2).unwrap();
            connection.execute_batch(MIGRATION_3).unwrap();
            connection.execute_batch(MIGRATION_4).unwrap();
            connection.execute_batch(MIGRATION_5).unwrap();
            connection.execute_batch(MIGRATION_6).unwrap();
            connection.execute_batch(MIGRATION_7).unwrap();
            connection
                .execute_batch(
                    "PRAGMA user_version = 7;
                     INSERT INTO settings (key, value) VALUES ('output_dir', '/music/out');
                     INSERT INTO jobs (input_path, output_path, restore_enabled, state, created_at)
                     VALUES ('/music/a.mp3', '/music/out/a.flac', 1, 'done', 1700000000);
                     INSERT INTO history
                         (input_path, input_sha256, output_path, verdict, result, recorded_at)
                     VALUES ('/music/a.mp3', 'abc', '/music/out/a.flac', 'restore',
                             'restored', 1700000000);
                     INSERT INTO triage_items
                         (path, size_bytes, modified_at, verdict, scanned_at, analysis_version)
                     VALUES ('/music/a.mp3', 4200000, 1700000000, 'restore', 1700000000, 2)",
                )
                .unwrap();
        }

        let store = Store::open(db.path()).unwrap();

        assert_eq!(
            store.schema_version().unwrap(),
            10,
            "a version 7 store opens at version 10"
        );
        assert!(
            columns(&store, "triage_items").contains(&"scan_root".to_string()),
            "triage_items gains scan_root"
        );
        assert!(
            store.triage_items().unwrap().is_empty(),
            "migration 8 clears rows that hold no scan root"
        );
        assert_eq!(
            store.setting("output_dir").unwrap().as_deref(),
            Some("/music/out"),
            "migration 8 keeps the settings rows"
        );
        assert_eq!(
            store.job(1).unwrap().input_path,
            "/music/a.mp3",
            "migration 8 keeps the job rows"
        );
        assert_eq!(
            store.history().unwrap().len(),
            1,
            "migration 8 keeps the history rows"
        );
    }

    #[test]
    fn triage_items_round_trip_the_scan_root_and_update_it_in_place() {
        let db = TempDb::new("triage-root");
        let store = Store::open(db.path()).unwrap();
        let item = TriageItem {
            path: "/music/album/a.mp3".to_string(),
            scan_root: Some("/music".to_string()),
            size_bytes: 4_200_000,
            modified_at: 1_700_000_000,
            container: Some("MP3".to_string()),
            codec: Some("mp3".to_string()),
            bitrate_kbps: Some(128),
            sample_rate_hz: Some(44_100),
            bit_depth: None,
            duration_seconds: Some(180.0),
            spectral_cutoff_hz: Some(16_000.0),
            verdict: Verdict::Restore,
            reason: None,
            scanned_at: 1_700_000_100,
            analysis_version: 2,
        };
        store.upsert_triage_item(&item).unwrap();
        assert_eq!(
            store.triage_item("/music/album/a.mp3").unwrap(),
            Some(item.clone()),
            "the scan root reads back"
        );

        let moved = TriageItem {
            scan_root: Some("/other".to_string()),
            ..item.clone()
        };
        store.upsert_triage_item(&moved).unwrap();
        assert_eq!(
            store.triage_item("/music/album/a.mp3").unwrap(),
            Some(moved),
            "an upsert replaces the scan root in place"
        );

        let rootless = TriageItem {
            path: "/music/b.mp3".to_string(),
            scan_root: None,
            ..item
        };
        store.upsert_triage_item(&rootless).unwrap();
        assert_eq!(
            store.triage_item("/music/b.mp3").unwrap(),
            Some(rootless),
            "a row with no scan root reads back with none"
        );
    }

    #[test]
    fn ticket76_a_version_6_database_opens_with_its_settings_and_null_bitrates() {
        let db = TempDb::new("migrate6-old");
        {
            let connection = Connection::open(db.path()).unwrap();
            connection.execute_batch(MIGRATION_1).unwrap();
            connection.execute_batch(MIGRATION_2).unwrap();
            connection.execute_batch(MIGRATION_3).unwrap();
            connection.execute_batch(MIGRATION_4).unwrap();
            connection.execute_batch(MIGRATION_5).unwrap();
            connection.execute_batch(MIGRATION_6).unwrap();
            connection
                .execute_batch(
                    "PRAGMA user_version = 6;
                     INSERT INTO settings (key, value) VALUES ('output_format', 'opus');
                     INSERT INTO settings (key, value) VALUES ('output_dir', '/music/out');
                     INSERT INTO jobs (input_path, output_path, restore_enabled, state, created_at)
                     VALUES ('/music/a.mp3', '/music/out/a.opus', 0, 'done', 1700000000);
                     INSERT INTO history
                         (input_path, input_sha256, output_path, result, recorded_at)
                     VALUES ('/music/a.mp3', 'abc', '/music/out/a.opus', 'restored', 1700000000);",
                )
                .unwrap();
        }
        let store = Store::open(db.path()).expect("open the old database");
        assert_eq!(store.schema_version().unwrap(), 10);
        assert_eq!(
            store.setting("output_format").unwrap().as_deref(),
            Some("opus"),
            "the old format setting keeps its meaning"
        );
        assert_eq!(
            store.setting("output_dir").unwrap().as_deref(),
            Some("/music/out")
        );
        assert_eq!(
            store.job(1).unwrap().bitrate_kbps,
            None,
            "an old job has no stored bitrate"
        );
        let history = store.history().unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(
            history[0].bitrate_kbps, None,
            "an old history row has no stored bitrate"
        );
    }

    #[test]
    fn ticket76_a_job_and_history_row_keep_their_stored_bitrate() {
        let db = TempDb::new("bitrate-store");
        let store = Store::open(db.path()).unwrap();
        let ids = store
            .insert_jobs(&[
                NewJobRow {
                    input_path: "/music/a.wav".to_string(),
                    restore_enabled: false,
                    output_path: Some("/out/a.mp3".to_string()),
                    verdict: None,
                    bitrate_kbps: Some(192),
                },
                NewJobRow {
                    input_path: "/music/b.wav".to_string(),
                    restore_enabled: false,
                    output_path: Some("/out/b.ogg".to_string()),
                    verdict: None,
                    bitrate_kbps: Some(500),
                },
            ])
            .unwrap();
        assert_eq!(store.job(ids[0]).unwrap().bitrate_kbps, Some(192));
        assert_eq!(store.job(ids[1]).unwrap().bitrate_kbps, Some(500));
        let row = HistoryRow {
            input_path: "/music/a.wav".to_string(),
            input_sha256: Some("abc".to_string()),
            output_path: Some("/out/a.mp3".to_string()),
            verdict: None,
            settings: None,
            provenance: None,
            result: HistoryResult::Restored,
            recorded_at: 1_700_000_000,
            restore_ran: Some(false),
            device: None,
            bitrate_kbps: Some(192),
        };
        store.insert_history(&row).unwrap();
        assert_eq!(store.history().unwrap()[0].bitrate_kbps, Some(192));
        assert_eq!(
            store.history_page(10, None, None).unwrap().entries[0]
                .row
                .bitrate_kbps,
            Some(192)
        );
    }

    #[test]
    fn migration_builds_the_schema_from_an_empty_file() {
        let db = TempDb::new("migrate");
        let store = Store::open(db.path()).unwrap();

        assert_eq!(store.schema_version().unwrap(), 10);

        let triage = columns(&store, "triage_items");
        for column in [
            "path",
            "size_bytes",
            "modified_at",
            "container",
            "codec",
            "bitrate_kbps",
            "sample_rate_hz",
            "bit_depth",
            "duration_seconds",
            "spectral_cutoff_hz",
            "verdict",
            "reason",
            "scanned_at",
            "analysis_version",
            "scan_root",
        ] {
            assert!(
                triage.iter().any(|name| name == column),
                "triage_items is missing {column}"
            );
        }

        let history = columns(&store, "history");
        for column in [
            "input_path",
            "input_sha256",
            "output_path",
            "verdict",
            "settings",
            "provenance",
            "result",
            "recorded_at",
            "restore_ran",
            "device",
        ] {
            assert!(
                history.iter().any(|name| name == column),
                "history is missing {column}"
            );
        }
    }

    #[test]
    fn migration_2_clears_triage_rows_and_keeps_the_other_tables() {
        let db = TempDb::new("migrate2");
        {
            let connection = Connection::open(db.path()).unwrap();
            connection.execute_batch(MIGRATION_1).unwrap();
            connection
                .execute_batch("PRAGMA user_version = 1;")
                .unwrap();
            connection
                .execute(
                    "INSERT INTO triage_items
                         (path, size_bytes, modified_at, verdict, scanned_at)
                     VALUES ('/music/a.mp3', 4200000, 1700000000, 'restore', 1700000000)",
                    [],
                )
                .unwrap();
            connection
                .execute(
                    "INSERT INTO settings (key, value) VALUES ('output_dir', '/music/out')",
                    [],
                )
                .unwrap();
            connection
                .execute(
                    "INSERT INTO jobs (input_path, restore_enabled, state, created_at)
                     VALUES ('/music/a.mp3', 1, 'queued', 1700000000)",
                    [],
                )
                .unwrap();
        }

        let store = Store::open(db.path()).unwrap();

        assert_eq!(store.schema_version().unwrap(), 10);
        assert!(
            store.triage_items().unwrap().is_empty(),
            "migration 2 clears every cached triage row"
        );
        assert_eq!(
            store.setting("output_dir").unwrap().as_deref(),
            Some("/music/out")
        );
        assert_eq!(store.job(1).unwrap().input_path, "/music/a.mp3");
    }

    /// Builds a version 2 database with one history row for each result.
    ///
    /// The rows keep the ids 10, 20, and 30, so a migration that renumbers or
    /// drops a row fails the checks that read this file back.
    fn version2_db_with_history(tag: &str) -> TempDb {
        let db = TempDb::new(tag);
        let connection = Connection::open(db.path()).unwrap();
        connection.execute_batch(MIGRATION_1).unwrap();
        connection.execute_batch(MIGRATION_2).unwrap();
        connection
            .execute_batch("PRAGMA user_version = 2;")
            .unwrap();
        connection
            .execute(
                "INSERT INTO history
                     (id, input_path, input_sha256, output_path, verdict, settings,
                      provenance, result, recorded_at)
                 VALUES (10, '/music/a.mp3', 'aaa111', '/music/out/a.flac', 'restore',
                         'restore=true', 'model=apollo', 'restored', 1700000000)",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO history
                     (id, input_path, input_sha256, output_path, verdict, settings,
                      provenance, result, recorded_at)
                 VALUES (20, '/music/b.mp3', 'bbb222', NULL, NULL, NULL, NULL,
                         'skipped', 1700000100)",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO history
                     (id, input_path, input_sha256, output_path, verdict, settings,
                      provenance, result, recorded_at)
                 VALUES (30, '/music/c.mp3', 'ccc333', NULL, 'unreadable',
                         'restore=false', NULL, 'failed', 1700000200)",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO jobs (input_path, restore_enabled, state, created_at)
                 VALUES ('/music/a.mp3', 1, 'done', 1700000000)",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO settings (key, value) VALUES ('output_dir', '/music/out')",
                [],
            )
            .unwrap();
        db
    }

    #[test]
    fn migration_3_keeps_every_history_value_and_id() {
        let db = version2_db_with_history("migrate3");
        let store = Store::open(db.path()).unwrap();

        assert_eq!(store.schema_version().unwrap(), 10);
        let expected = vec![
            HistoryRow {
                input_path: "/music/a.mp3".to_string(),
                input_sha256: Some("aaa111".to_string()),
                output_path: Some("/music/out/a.flac".to_string()),
                verdict: Some(Verdict::Restore),
                settings: Some("restore=true".to_string()),
                provenance: Some("model=apollo".to_string()),
                result: HistoryResult::Restored,
                recorded_at: 1_700_000_000,
                restore_ran: Some(true),
                device: None,
                bitrate_kbps: None,
            },
            HistoryRow {
                input_path: "/music/b.mp3".to_string(),
                input_sha256: Some("bbb222".to_string()),
                output_path: None,
                verdict: None,
                settings: None,
                provenance: None,
                result: HistoryResult::Skipped,
                recorded_at: 1_700_000_100,
                restore_ran: None,
                device: None,
                bitrate_kbps: None,
            },
            HistoryRow {
                input_path: "/music/c.mp3".to_string(),
                input_sha256: Some("ccc333".to_string()),
                output_path: None,
                verdict: Some(Verdict::Unreadable),
                settings: Some("restore=false".to_string()),
                provenance: None,
                result: HistoryResult::Failed,
                recorded_at: 1_700_000_200,
                restore_ran: Some(true),
                device: None,
                bitrate_kbps: None,
            },
        ];
        assert_eq!(store.history().unwrap(), expected);
        let ids: Vec<i64> = store
            .connection
            .prepare("SELECT id FROM history ORDER BY id")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(ids, vec![10, 20, 30]);
        assert_eq!(
            store.setting("output_dir").unwrap().as_deref(),
            Some("/music/out")
        );
        assert_eq!(store.job(1).unwrap().input_path, "/music/a.mp3");
    }

    /// Builds a database at schema version 1, 2, or 3 with one row in each table.
    fn earlier_version_db(tag: &str, version: i64) -> TempDb {
        let db = TempDb::new(tag);
        let connection = Connection::open(db.path()).unwrap();
        connection.execute_batch(MIGRATION_1).unwrap();
        if version >= 2 {
            connection.execute_batch(MIGRATION_2).unwrap();
        }
        if version >= 3 {
            connection.execute_batch(MIGRATION_3).unwrap();
        }
        if version >= 4 {
            connection.execute_batch(MIGRATION_4).unwrap();
        }
        connection
            .execute_batch(&format!("PRAGMA user_version = {version};"))
            .unwrap();
        connection
            .execute(
                "INSERT INTO triage_items
                     (path, size_bytes, modified_at, container, codec, bitrate_kbps,
                      sample_rate_hz, bit_depth, duration_seconds, spectral_cutoff_hz,
                      verdict, reason, scanned_at)
                 VALUES ('/music/a.wav', 4200000, 1700000000000000000, 'wav', 'pcm', 100,
                         44100, 16, 180.0, 16000.0, 'restore', NULL, 1700000100)",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO settings (key, value) VALUES ('output_dir', '/music/out')",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO jobs (input_path, restore_enabled, state, created_at)
                 VALUES ('/music/a.wav', 1, 'queued', 1700000000)",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO history
                     (input_path, input_sha256, output_path, verdict, settings,
                      provenance, result, recorded_at)
                 VALUES ('/music/a.wav', 'aaa111', '/music/out/a.flac', 'restore',
                         'restore=true', 'model=apollo', 'restored', 1700000000)",
                [],
            )
            .unwrap();
        db
    }

    #[test]
    fn migration_9_keeps_rows_and_old_done_jobs_read_no_skip_reason() {
        let db = TempDb::new("migrate9");
        {
            let connection = Connection::open(db.path()).unwrap();
            for migration in [
                MIGRATION_1,
                MIGRATION_2,
                MIGRATION_3,
                MIGRATION_4,
                MIGRATION_5,
                MIGRATION_6,
                MIGRATION_7,
                MIGRATION_8,
            ] {
                connection.execute_batch(migration).unwrap();
            }
            connection
                .execute_batch("PRAGMA user_version = 8;")
                .unwrap();
            connection
                .execute(
                    "INSERT INTO jobs (input_path, restore_enabled, state, created_at)
                     VALUES ('/music/a.wav', 1, 'done', 1700000000)",
                    [],
                )
                .unwrap();
            connection
                .execute(
                    "INSERT INTO settings (key, value) VALUES ('output_dir', '/music/out')",
                    [],
                )
                .unwrap();
            connection
                .execute(
                    "INSERT INTO history
                         (input_path, input_sha256, output_path, verdict, settings,
                          provenance, result, recorded_at)
                     VALUES ('/music/a.wav', 'aaa111', '/music/out/a.flac', 'restore',
                             'restore=true', 'model=apollo', 'skipped', 1700000000)",
                    [],
                )
                .unwrap();
        }
        let store = Store::open(db.path()).unwrap();
        assert_eq!(
            store.schema_version().unwrap(),
            10,
            "a version 8 store opens at version 10"
        );
        assert_eq!(
            store.setting("output_dir").unwrap().as_deref(),
            Some("/music/out"),
            "the setting row stays"
        );
        let job = store.job(1).unwrap();
        assert_eq!(
            job.state,
            JobState::Done,
            "the old done job keeps its state"
        );
        assert_eq!(
            job.skip_reason, None,
            "a job finished before the column reads no skip reason"
        );
        assert_eq!(store.history().unwrap().len(), 1, "the history row stays");
    }

    #[test]
    fn migration_10_keeps_rows_and_old_jobs_read_no_note() {
        let db = TempDb::new("migrate10");
        {
            let connection = Connection::open(db.path()).unwrap();
            for migration in [
                MIGRATION_1,
                MIGRATION_2,
                MIGRATION_3,
                MIGRATION_4,
                MIGRATION_5,
                MIGRATION_6,
                MIGRATION_7,
                MIGRATION_8,
                MIGRATION_9,
            ] {
                connection.execute_batch(migration).unwrap();
            }
            connection
                .execute_batch("PRAGMA user_version = 9;")
                .unwrap();
            connection
                .execute(
                    "INSERT INTO jobs (input_path, restore_enabled, state, created_at)
                     VALUES ('/music/a.wav', 1, 'done', 1700000000)",
                    [],
                )
                .unwrap();
        }
        let store = Store::open(db.path()).unwrap();
        assert_eq!(store.schema_version().unwrap(), 10);
        let jobs = columns(&store, "jobs");
        assert!(jobs.iter().any(|name| name == "unsupported_fields"));
        assert!(jobs.iter().any(|name| name == "clamped"));
        let job = store.job(1).unwrap();
        assert_eq!(job.state, JobState::Done);
        assert!(job.unsupported_fields.is_empty());
        assert_eq!(job.clamped, 0);
    }

    #[test]
    fn finish_job_stores_the_dropped_fields_and_clamp_count() {
        let db = TempDb::new("job-notes");
        let store = Store::open(db.path()).unwrap();
        let id = store.insert_job("/music/a.mp3", true).unwrap();
        let row = HistoryRow {
            input_path: "/music/a.mp3".to_string(),
            input_sha256: Some("abc123".to_string()),
            output_path: Some("/music/out/a.mp3".to_string()),
            verdict: None,
            settings: None,
            provenance: None,
            result: HistoryResult::Restored,
            recorded_at: 1_700_000_600,
            restore_ran: Some(true),
            device: None,
            bitrate_kbps: None,
        };
        let notes = JobNotes {
            unsupported_fields: vec!["DESCRIPTION".to_string(), "DATE".to_string()],
            clamped: 7,
        };
        store
            .finish_job(id, Some(&row), JobState::Done, None, None, None, &notes)
            .unwrap();
        let job = store.job(id).unwrap();
        assert_eq!(job.unsupported_fields, notes.unsupported_fields);
        assert_eq!(job.clamped, 7);
        drop(store);
        let reopened = Store::open(db.path()).unwrap();
        let job = reopened.job(id).unwrap();
        assert_eq!(job.unsupported_fields, notes.unsupported_fields);
        assert_eq!(job.clamped, 7);

        // A refused ending writes no note.
        let refused_id = reopened.insert_job("/music/b.mp3", true).unwrap();
        let error = reopened
            .finish_job(refused_id, None, JobState::Done, None, None, None, &notes)
            .unwrap_err();
        assert!(matches!(error, StoreError::IncoherentFinish { .. }));
        let refused = reopened.job(refused_id).unwrap();
        assert!(refused.unsupported_fields.is_empty());
        assert_eq!(refused.clamped, 0);
    }

    #[test]
    fn finish_job_stores_the_skip_reason_with_the_ending() {
        let db = TempDb::new("skip-reason-store");
        let store = Store::open(db.path()).unwrap();
        let id = store.insert_job("/music/a.mp3", true).unwrap();
        let row = HistoryRow {
            input_path: "/music/a.mp3".to_string(),
            input_sha256: Some("abc123".to_string()),
            output_path: None,
            verdict: None,
            settings: None,
            provenance: None,
            result: HistoryResult::Skipped,
            recorded_at: 1_700_000_600,
            restore_ran: None,
            device: None,
            bitrate_kbps: None,
        };
        store
            .finish_job(
                id,
                Some(&row),
                JobState::Done,
                None,
                None,
                Some("exists already"),
                &JobNotes::default(),
            )
            .unwrap();
        let job = store.job(id).unwrap();
        assert_eq!(job.state, JobState::Done);
        assert_eq!(
            job.skip_reason.as_deref(),
            Some("exists already"),
            "the ending write stores the reason on the job row"
        );
        assert_eq!(store.history().unwrap().len(), 1);
    }

    #[test]
    fn finish_job_refuses_a_skip_reason_that_disagrees_with_the_history_row() {
        let db = TempDb::new("skip-reason-coherence");
        let store = Store::open(db.path()).unwrap();
        let row = |result: HistoryResult| HistoryRow {
            input_path: "/music/a.mp3".to_string(),
            input_sha256: Some("abc123".to_string()),
            output_path: None,
            verdict: None,
            settings: None,
            provenance: None,
            result,
            recorded_at: 1_700_000_600,
            restore_ran: None,
            device: None,
            bitrate_kbps: None,
        };

        // A reason with a Restored row is incoherent.
        let restored_id = store.insert_job("/music/a.mp3", true).unwrap();
        let error = store
            .finish_job(
                restored_id,
                Some(&row(HistoryResult::Restored)),
                JobState::Done,
                None,
                None,
                Some("exists already"),
                &JobNotes::default(),
            )
            .unwrap_err();
        assert!(
            matches!(error, StoreError::IncoherentFinish { .. }),
            "a reason with a restored row is refused as incoherent, got {error:?}"
        );
        let job = store.job(restored_id).unwrap();
        assert_eq!(job.state, JobState::Queued, "the refusal changes no state");
        assert_eq!(job.skip_reason, None, "the refusal writes no reason");

        // A Skipped row with no reason is incoherent.
        let skipped_id = store.insert_job("/music/a.mp3", true).unwrap();
        let error = store
            .finish_job(
                skipped_id,
                Some(&row(HistoryResult::Skipped)),
                JobState::Done,
                None,
                None,
                None,
                &JobNotes::default(),
            )
            .unwrap_err();
        assert!(
            matches!(error, StoreError::IncoherentFinish { .. }),
            "a skipped row with no reason is refused as incoherent, got {error:?}"
        );
        let job = store.job(skipped_id).unwrap();
        assert_eq!(job.state, JobState::Queued, "the refusal changes no state");
        assert_eq!(job.skip_reason, None, "the refusal writes no reason");

        assert!(
            store.history().unwrap().is_empty(),
            "a refusal writes no history row"
        );
    }

    #[test]
    fn migration_4_opens_a_store_of_each_earlier_version_with_its_other_rows_intact() {
        for version in [1, 2, 3] {
            let db = earlier_version_db("migrate4", version);
            let store = Store::open(db.path()).unwrap();

            assert_eq!(
                store.schema_version().unwrap(),
                10,
                "a version {version} store opens at version 10"
            );
            assert_eq!(
                store.setting("output_dir").unwrap().as_deref(),
                Some("/music/out"),
                "version {version} keeps its setting row"
            );
            assert_eq!(
                store.job(1).unwrap().input_path,
                "/music/a.wav",
                "version {version} keeps its job row"
            );
            let history = store.history().unwrap();
            assert_eq!(history.len(), 1, "version {version} keeps its history row");
            assert_eq!(
                history[0].input_sha256.as_deref(),
                Some("aaa111"),
                "version {version} keeps its history values"
            );
            // Migration 8 clears each cached triage row, because an older
            // row holds no scan root. Migration 2 already cleared the
            // version 1 rows. The settings, jobs, and history rows stay.
            assert!(
                store.triage_items().unwrap().is_empty(),
                "version {version} triage rows go with no scan root"
            );
        }
    }

    #[test]
    fn migration_5_opens_a_store_of_each_earlier_version_with_its_rows_intact() {
        for version in [3, 4] {
            let db = earlier_version_db("migrate5", version);
            let store = Store::open(db.path()).unwrap();
            assert_eq!(
                store.schema_version().unwrap(),
                10,
                "a version {version} store opens at version 10"
            );
            let job = store.job(1).unwrap();
            assert_eq!(
                job.input_path, "/music/a.wav",
                "version {version} keeps its job"
            );
            assert_eq!(
                job.verdict, None,
                "version {version} job verdict starts empty"
            );
            assert_eq!(
                job.settings, None,
                "version {version} job settings start empty"
            );
            assert_eq!(
                job.provenance, None,
                "version {version} provenance starts empty"
            );
            assert_eq!(
                job.temp_path, None,
                "version {version} temp path starts empty"
            );
            assert_eq!(
                store.setting("output_dir").unwrap().as_deref(),
                Some("/music/out"),
                "version {version} keeps its setting row"
            );
        }

        let fresh = TempDb::new("migrate5-fresh");
        let store = Store::open(fresh.path()).unwrap();
        assert_eq!(store.schema_version().unwrap(), 10);
        let mut statement = store.connection.prepare("PRAGMA table_info(jobs)").unwrap();
        let mut names = Vec::new();
        let mut rows = statement.query([]).unwrap();
        while let Some(row) = rows.next().unwrap() {
            names.push(row.get::<_, String>(1).unwrap());
        }
        for column in [
            "verdict",
            "settings",
            "provenance",
            "temp_path",
            "input_sha256",
        ] {
            assert!(
                names.iter().any(|name| name == column),
                "jobs gains {column}"
            );
        }
    }

    /// Builds a version 5 database with the migration 6 backfill cases.
    ///
    /// One linked restored job, one restored row with only a settings
    /// text, the pre-fix recovery shape (restored, no settings, no
    /// verdict), one true encode-only row with its linked job, and one
    /// failed row with a GPU settings line.
    fn version5_db_with_history(tag: &str) -> TempDb {
        let db = TempDb::new(tag);
        let connection = Connection::open(db.path()).unwrap();
        connection.execute_batch(MIGRATION_1).unwrap();
        connection.execute_batch(MIGRATION_2).unwrap();
        connection.execute_batch(MIGRATION_3).unwrap();
        connection.execute_batch(MIGRATION_4).unwrap();
        connection.execute_batch(MIGRATION_5).unwrap();
        connection
            .execute_batch("PRAGMA user_version = 5;")
            .unwrap();
        connection
            .execute(
                "INSERT INTO jobs (input_path, output_path, restore_enabled, state, created_at)
                 VALUES ('/music/linked.mp3', '/music/out/linked.flac', 1, 'done', 1700000000),
                        ('/music/encode.mp3', '/music/out/encode.flac', 0, 'done', 1700000000),
                        ('/music/contra.mp3', '/music/out/contra.flac', 0, 'done', 1700000000),
                        ('/music/queued.mp3', '/music/out/queued.flac', 1, 'done', 1700000000),
                        ('/music/queued.mp3', '/music/out/queued.flac', 0, 'queued', 1700000100)",
                [],
            )
            .unwrap();
        for row in [
            "INSERT INTO history
                 (input_path, input_sha256, output_path, verdict, settings, provenance, result, recorded_at)
             VALUES ('/music/linked.mp3', 'hash1', '/music/out/linked.flac', 'restore',
                     'chunk 8s predicted video memory peak 2 bytes', 'melomae=1', 'restored', 1700000000)",
            "INSERT INTO history
                 (input_path, input_sha256, output_path, verdict, settings, provenance, result, recorded_at)
             VALUES ('/music/settings.mp3', 'hash2', '/music/out/settings.flac', 'restore',
                     'chunk 8s predicted inference peak 2 bytes', 'melomae=1', 'restored', 1700000000)",
            "INSERT INTO history
                 (input_path, input_sha256, output_path, verdict, settings, provenance, result, recorded_at)
             VALUES ('/music/recovered.mp3', 'hash3', '/music/out/recovered.flac', NULL,
                     NULL, 'melomae=1', 'restored', 1700000000)",
            "INSERT INTO history
                 (input_path, input_sha256, output_path, verdict, settings, provenance, result, recorded_at)
             VALUES ('/music/encode.mp3', 'hash4', '/music/out/encode.flac', 'restore',
                     NULL, 'melomae=1', 'restored', 1700000000)",
            "INSERT INTO history
                 (input_path, input_sha256, output_path, verdict, settings, provenance, result, recorded_at)
             VALUES ('/music/failed.mp3', 'hash5', '/music/out/failed.flac', 'restore',
                     'chunk 8s predicted video memory peak 2 bytes', NULL, 'failed', 1700000000)",
            "INSERT INTO history
                 (input_path, input_sha256, output_path, verdict, settings, provenance, result, recorded_at)
             VALUES ('/music/contra.mp3', 'hash6', '/music/out/contra.flac', 'restore',
                     'chunk 8s predicted video memory peak 2 bytes', 'melomae=1', 'restored', 1700000000)",
            "INSERT INTO history
                 (input_path, input_sha256, output_path, verdict, settings, provenance, result, recorded_at)
             VALUES ('/music/queued.mp3', 'hash7', '/music/out/queued.flac', 'restore',
                     NULL, 'melomae=1', 'restored', 1700000000)",
        ] {
            connection.execute(row, []).unwrap();
        }
        db
    }

    #[test]
    fn migration_6_backfills_restore_and_device_facts() {
        let db = version5_db_with_history("migrate6");
        let store = Store::open(db.path()).unwrap();

        assert_eq!(store.schema_version().unwrap(), 10);
        let rows = store.history().unwrap();
        let by_name = |name: &str| {
            rows.iter()
                .find(|row| row.input_path == name)
                .expect("the seeded row")
                .clone()
        };
        let linked = by_name("/music/linked.mp3");
        assert_eq!(
            linked.restore_ran,
            Some(true),
            "the linked job ran a restore"
        );
        assert_eq!(linked.device, Some(HistoryDevice::Gpu));

        let settings_only = by_name("/music/settings.mp3");
        assert_eq!(settings_only.restore_ran, Some(true));
        assert_eq!(settings_only.device, Some(HistoryDevice::Cpu));

        let recovered = by_name("/music/recovered.mp3");
        assert_eq!(recovered.restore_ran, None, "no fact survives for this row");
        assert_eq!(recovered.device, None);

        let encode_only = by_name("/music/encode.mp3");
        assert_eq!(
            encode_only.restore_ran,
            Some(false),
            "the linked job only encoded"
        );
        assert_eq!(encode_only.device, None);

        let failed = by_name("/music/failed.mp3");
        assert_eq!(failed.device, None, "a failed row has no device");

        let contra = by_name("/music/contra.mp3");
        assert_eq!(
            contra.restore_ran,
            Some(true),
            "the settings text decides before the linked job row"
        );
        assert_eq!(contra.device, Some(HistoryDevice::Gpu));

        let queued = by_name("/music/queued.mp3");
        assert_eq!(
            queued.restore_ran,
            Some(true),
            "only a done job row counts as linked"
        );
        assert_eq!(queued.device, None);
    }

    #[test]
    fn a_failed_migration_4_changes_nothing() {
        let db = earlier_version_db("migrate4fail", 3);
        {
            // The column already stands, so migration 4 fails on the duplicate.
            let connection = Connection::open(db.path()).unwrap();
            connection
                .execute(
                    "ALTER TABLE triage_items ADD COLUMN analysis_version INTEGER NOT NULL DEFAULT 0",
                    [],
                )
                .unwrap();
        }

        assert!(
            Store::open(db.path()).is_err(),
            "the duplicate column fails migration 4"
        );

        let connection = Connection::open(db.path()).unwrap();
        assert_eq!(
            read_user_version(&connection).unwrap(),
            3,
            "a failed migration keeps the stored version"
        );
        let verdict: String = connection
            .query_row(
                "SELECT verdict FROM triage_items WHERE path = '/music/a.wav'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            verdict, "restore",
            "a failed migration keeps the triage row"
        );
        let setting: String = connection
            .query_row(
                "SELECT value FROM settings WHERE key = 'output_dir'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            setting, "/music/out",
            "a failed migration keeps the setting row"
        );
    }

    #[test]
    fn a_failed_migration_from_version_1_changes_nothing() {
        let db = earlier_version_db("migrate1fail", 1);
        {
            // The column already stands, so migration 4 fails at the end of the chain.
            let connection = Connection::open(db.path()).unwrap();
            connection
                .execute(
                    "ALTER TABLE triage_items ADD COLUMN analysis_version INTEGER NOT NULL DEFAULT 0",
                    [],
                )
                .unwrap();
        }

        assert!(
            Store::open(db.path()).is_err(),
            "the duplicate column fails the migration chain"
        );

        let connection = Connection::open(db.path()).unwrap();
        assert_eq!(
            read_user_version(&connection).unwrap(),
            1,
            "a failed chain keeps the stored version, so user_version takes part in the transaction"
        );
        let verdict: String = connection
            .query_row(
                "SELECT verdict FROM triage_items WHERE path = '/music/a.wav'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            verdict, "restore",
            "a failed chain keeps the triage row that migration 2 deletes"
        );
        let setting: String = connection
            .query_row(
                "SELECT value FROM settings WHERE key = 'output_dir'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            setting, "/music/out",
            "a failed chain keeps the setting row"
        );
    }

    #[test]
    fn a_failed_history_row_without_a_hash_round_trips() {
        let db = TempDb::new("hashless-failed");
        let store = Store::open(db.path()).unwrap();
        let row = HistoryRow {
            input_path: "/music/locked.mp3".to_string(),
            input_sha256: None,
            output_path: None,
            verdict: Some(Verdict::Unreadable),
            settings: None,
            provenance: None,
            result: HistoryResult::Failed,
            recorded_at: 1_700_000_300,
            restore_ran: None,
            device: None,
            bitrate_kbps: None,
        };
        store.insert_history(&row).unwrap();

        assert_eq!(store.history().unwrap(), vec![row]);
        let nulls: i64 = store
            .connection
            .query_row(
                "SELECT COUNT(*) FROM history WHERE input_sha256 IS NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(nulls, 1);
    }

    #[test]
    fn a_non_failed_history_row_without_a_hash_is_refused() {
        let db = TempDb::new("hashless-restored");
        let store = Store::open(db.path()).unwrap();
        for result in [HistoryResult::Restored, HistoryResult::Skipped] {
            let row = HistoryRow {
                input_path: "/music/a.mp3".to_string(),
                input_sha256: None,
                output_path: None,
                verdict: None,
                settings: None,
                provenance: None,
                result,
                recorded_at: 1_700_000_400,
                restore_ran: None,
                device: None,
                bitrate_kbps: None,
            };
            let error = store.insert_history(&row).unwrap_err();
            match error {
                StoreError::MissingInputHash { result: refused } => {
                    assert_eq!(refused, result);
                }
                other => panic!("expected a MissingInputHash error, got {other:?}"),
            }
        }
        // An empty string is not a hash. This method refuses it in place of one.
        let row = HistoryRow {
            input_path: "/music/a.mp3".to_string(),
            input_sha256: Some(String::new()),
            output_path: None,
            verdict: None,
            settings: None,
            provenance: None,
            result: HistoryResult::Failed,
            recorded_at: 1_700_000_500,
            restore_ran: None,
            device: None,
            bitrate_kbps: None,
        };
        let error = store.insert_history(&row).unwrap_err();
        assert!(
            matches!(error, StoreError::MissingInputHash { .. }),
            "an empty hash is refused, got {error:?}"
        );
        assert!(store.history().unwrap().is_empty());
    }

    #[test]
    fn finish_job_refuses_a_history_row_that_contradicts_the_final_state() {
        let db = TempDb::new("coherence");
        let store = Store::open(db.path()).unwrap();
        let row = |result: HistoryResult| HistoryRow {
            input_path: "/music/a.mp3".to_string(),
            input_sha256: Some("abc123".to_string()),
            output_path: None,
            verdict: None,
            settings: None,
            provenance: None,
            result,
            recorded_at: 1_700_000_600,
            restore_ran: None,
            device: None,
            bitrate_kbps: None,
        };
        let new_job = |store: &Store| store.insert_job("/music/a.mp3", true).unwrap();

        // Done carries a Restored or a Skipped row. Failed carries a Failed
        // row. Cancelled carries none. Every other pair is refused and
        // writes nothing.
        let refused: [(JobState, Option<HistoryResult>); 8] = [
            (JobState::Done, Some(HistoryResult::Failed)),
            (JobState::Done, None),
            (JobState::Failed, Some(HistoryResult::Restored)),
            (JobState::Failed, Some(HistoryResult::Skipped)),
            (JobState::Failed, None),
            (JobState::Cancelled, Some(HistoryResult::Restored)),
            (JobState::Cancelled, Some(HistoryResult::Skipped)),
            (JobState::Cancelled, Some(HistoryResult::Failed)),
        ];
        for (state, result) in refused {
            let id = new_job(&store);
            let given = result.map(&row);
            let error = store
                .finish_job(
                    id,
                    given.as_ref(),
                    state,
                    None,
                    None,
                    None,
                    &JobNotes::default(),
                )
                .unwrap_err();
            assert!(
                matches!(error, StoreError::IncoherentFinish { .. }),
                "{state:?} with {result:?} is refused as incoherent, got {error:?}"
            );
            assert_eq!(
                store.job(id).unwrap().state,
                JobState::Queued,
                "{state:?} with {result:?} writes no state change"
            );
        }
        assert!(
            store.history().unwrap().is_empty(),
            "a refusal writes no history row"
        );

        // The coherent pairs end their jobs.
        let done_id = new_job(&store);
        store
            .finish_job(
                done_id,
                Some(&row(HistoryResult::Restored)),
                JobState::Done,
                None,
                None,
                None,
                &JobNotes::default(),
            )
            .unwrap();
        let failed_id = new_job(&store);
        store
            .finish_job(
                failed_id,
                Some(&row(HistoryResult::Failed)),
                JobState::Failed,
                Some("boom"),
                None,
                None,
                &JobNotes::default(),
            )
            .unwrap();
        let cancelled_id = new_job(&store);
        store
            .finish_job(
                cancelled_id,
                None,
                JobState::Cancelled,
                None,
                None,
                None,
                &JobNotes::default(),
            )
            .unwrap();
        assert_eq!(store.history().unwrap().len(), 2);

        // A finished job cannot finish again. The refusal
        // writes nothing: the state and the history stay as they were.
        let again = store.finish_job(
            failed_id,
            Some(&row(HistoryResult::Failed)),
            JobState::Failed,
            Some("again"),
            None,
            None,
            &JobNotes::default(),
        );
        assert!(again.is_err(), "a second ending is refused, got {again:?}");
        assert_eq!(store.job(failed_id).unwrap().state, JobState::Failed);
        assert_eq!(store.job(failed_id).unwrap().error.as_deref(), Some("boom"));
        assert_eq!(store.history().unwrap().len(), 2);
    }

    /// A finish with a kept temp path commits the terminal state
    /// and the kept path in one transaction. No second write can split
    /// the ending from the record.
    #[test]
    fn a_finish_with_a_kept_temp_path_commits_one_state() {
        let db = TempDb::new("finish-kept-temp");
        let store = Store::open(db.path()).unwrap();
        let kept_id = store.insert_job("/music/kept.mp3", true).unwrap();
        store
            .set_job_provenance_temp(kept_id, "value", "/music/.kept.tmp", "hash")
            .unwrap();
        store.transition_job(kept_id, JobState::Restoring).unwrap();
        store.transition_job(kept_id, JobState::Encoding).unwrap();
        store
            .finish_job(
                kept_id,
                None,
                JobState::Cancelled,
                None,
                Some("/music/.kept.tmp"),
                None,
                &JobNotes::default(),
            )
            .unwrap();
        let kept = store.job(kept_id).unwrap();
        assert_eq!(kept.state, JobState::Cancelled);
        assert_eq!(
            kept.temp_path.as_deref(),
            Some("/music/.kept.tmp"),
            "the kept path commits with the ending"
        );

        let cleared_id = store.insert_job("/music/cleared.mp3", true).unwrap();
        store
            .set_job_provenance_temp(cleared_id, "value", "/music/.cleared.tmp", "hash")
            .unwrap();
        store
            .transition_job(cleared_id, JobState::Restoring)
            .unwrap();
        store
            .transition_job(cleared_id, JobState::Encoding)
            .unwrap();
        store
            .finish_job(
                cleared_id,
                None,
                JobState::Cancelled,
                None,
                None,
                None,
                &JobNotes::default(),
            )
            .unwrap();
        let cleared = store.job(cleared_id).unwrap();
        assert_eq!(cleared.state, JobState::Cancelled);
        assert_eq!(
            cleared.temp_path, None,
            "None clears the path in the same commit"
        );
    }

    #[test]
    fn a_new_database_has_the_migrated_history_schema() {
        let migrated_db = version2_db_with_history("schema-migrated");
        let migrated = Store::open(migrated_db.path()).unwrap();
        let fresh_db = TempDb::new("schema-fresh");
        let fresh = Store::open(fresh_db.path()).unwrap();

        let info = |store: &Store| -> Vec<(String, String, i64, i64)> {
            store
                .connection
                .prepare("PRAGMA table_info(history)")
                .unwrap()
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, i64>(3)?,
                        row.get::<_, i64>(5)?,
                    ))
                })
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap()
        };
        let sql = |store: &Store| -> String {
            let text: String = store
                .connection
                .query_row(
                    "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'history'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            text.split_whitespace().collect::<Vec<_>>().join(" ")
        };
        assert_eq!(info(&fresh), info(&migrated));
        assert_eq!(sql(&fresh), sql(&migrated));
        assert!(
            sql(&fresh).contains("CHECK (input_sha256 IS NOT NULL OR result = 'failed')"),
            "the schema holds the failed-only NULL rule: {}",
            sql(&fresh)
        );

        // The database itself refuses a missing hash outside a failed row.
        let refused = fresh.connection.execute(
            "INSERT INTO history
                 (input_path, input_sha256, result, recorded_at)
             VALUES ('/music/x.mp3', NULL, 'restored', 1700000600)",
            [],
        );
        assert!(
            refused.is_err(),
            "the CHECK refuses a hashless restored row"
        );
        fresh
            .connection
            .execute(
                "INSERT INTO history
                     (input_path, input_sha256, result, recorded_at)
                 VALUES ('/music/y.mp3', NULL, 'failed', 1700000700)",
                [],
            )
            .unwrap();
    }

    #[test]
    fn a_restore_off_job_moves_from_queued_to_encoding() {
        let db = TempDb::new("restore-off");
        let store = Store::open(db.path()).unwrap();
        let id = store.insert_job("/music/a.mp3", false).unwrap();
        assert!(!store.job(id).unwrap().restore_enabled);

        store.transition_job(id, JobState::Encoding).unwrap();
        assert_eq!(store.job(id).unwrap().state, JobState::Encoding);
    }

    #[test]
    fn triage_items_round_trip_and_update_in_place() {
        let db = TempDb::new("triage");
        let store = Store::open(db.path()).unwrap();
        let item = TriageItem {
            path: "/music/a.mp3".to_string(),
            scan_root: Some("/music".to_string()),
            size_bytes: 4_200_000,
            modified_at: 1_700_000_000,
            container: Some("MP3".to_string()),
            codec: Some("mp3".to_string()),
            bitrate_kbps: Some(128),
            sample_rate_hz: Some(44_100),
            bit_depth: None,
            duration_seconds: Some(180.0),
            spectral_cutoff_hz: Some(16_000.0),
            verdict: Verdict::Restore,
            reason: None,
            scanned_at: 1_700_000_100,
            analysis_version: 7,
        };
        store.upsert_triage_item(&item).unwrap();
        assert_eq!(
            store.triage_item("/music/a.mp3").unwrap(),
            Some(item.clone())
        );

        let resized = TriageItem {
            size_bytes: 9_900_000,
            modified_at: 1_700_000_200,
            verdict: Verdict::LowBenefit,
            analysis_version: 8,
            ..item.clone()
        };
        store.upsert_triage_item(&resized).unwrap();
        assert_eq!(store.triage_item("/music/a.mp3").unwrap(), Some(resized));
        assert_eq!(store.triage_item("/music/missing.mp3").unwrap(), None);
    }

    #[test]
    fn delete_triage_items_removes_every_row_or_none() {
        let db = TempDb::new("batchdelete");
        let store = Store::open(db.path()).unwrap();
        let make_item = |path: &str| TriageItem {
            path: path.to_string(),
            scan_root: None,
            size_bytes: 10,
            modified_at: 1_700_000_000,
            container: Some("MP3".to_string()),
            codec: Some("mp3".to_string()),
            bitrate_kbps: Some(128),
            sample_rate_hz: Some(44_100),
            bit_depth: None,
            duration_seconds: Some(10.0),
            spectral_cutoff_hz: Some(16_000.0),
            verdict: Verdict::Restore,
            reason: None,
            scanned_at: 1_700_000_100,
            analysis_version: 1,
        };
        let paths: Vec<String> = ["/music/a.mp3", "/music/b.mp3", "/music/c.mp3"]
            .iter()
            .map(|path| path.to_string())
            .collect();
        for path in &paths {
            store.upsert_triage_item(&make_item(path)).unwrap();
        }

        store
            .delete_triage_items(&[])
            .expect("an empty batch is not an error");

        store
            .connection
            .execute_batch(
                "CREATE TRIGGER fail_middle_delete BEFORE DELETE ON triage_items \
                 WHEN OLD.path = '/music/b.mp3' \
                 BEGIN SELECT RAISE(ABORT, 'delete blocked'); END;",
            )
            .unwrap();
        assert!(
            store.delete_triage_items(&paths).is_err(),
            "a failure in the middle fails the batch"
        );
        for path in &paths {
            assert!(
                store.triage_item(path).unwrap().is_some(),
                "the failed batch leaves {path} in place"
            );
        }

        store
            .connection
            .execute_batch("DROP TRIGGER fail_middle_delete;")
            .unwrap();
        store.delete_triage_items(&paths).unwrap();
        for path in &paths {
            assert!(
                store.triage_item(path).unwrap().is_none(),
                "the batch removes {path}"
            );
        }
        store
            .delete_triage_items(&paths)
            .expect("a batch of absent paths is not an error");
    }

    fn page_row(input_path: &str, recorded_at: i64) -> HistoryRow {
        HistoryRow {
            input_path: input_path.to_string(),
            input_sha256: Some("hash".to_string()),
            output_path: Some("C:\\out\\song.flac".to_string()),
            verdict: Some(Verdict::Restore),
            settings: Some("chunk 8s".to_string()),
            provenance: Some("prov=1".to_string()),
            result: HistoryResult::Restored,
            recorded_at,
            restore_ran: Some(true),
            device: None,
            bitrate_kbps: None,
        }
    }

    fn seed_page_rows(store: &Store, names: &[&str]) -> Vec<i64> {
        let mut ids = Vec::with_capacity(names.len());
        for (index, name) in names.iter().enumerate() {
            ids.push(
                store
                    .insert_history(&page_row(name, index as i64))
                    .expect("seed history row"),
            );
        }
        ids
    }

    fn page_ids(page: &HistoryPage) -> Vec<i64> {
        page.entries.iter().map(|entry| entry.id).collect()
    }

    #[test]
    fn history_page_reads_newest_first_pages_that_match_the_reversed_full_list() {
        let db = TempDb::new("history-page");
        let store = Store::open(db.path()).unwrap();
        let names = ["a.wav", "b.wav", "c.wav", "d.wav", "e.wav"];
        let ids = seed_page_rows(&store, &names);

        let first = store.history_page(2, None, None).unwrap();
        assert_eq!(page_ids(&first), vec![ids[4], ids[3]]);
        assert_eq!(first.next_cursor, Some(ids[3]));
        assert_eq!(first.total, 5);

        let second = store.history_page(2, first.next_cursor, None).unwrap();
        assert_eq!(page_ids(&second), vec![ids[2], ids[1]]);
        assert_eq!(second.next_cursor, Some(ids[1]));

        let third = store.history_page(2, second.next_cursor, None).unwrap();
        assert_eq!(page_ids(&third), vec![ids[0]]);
        assert_eq!(third.next_cursor, None);
        assert_eq!(third.total, 5);

        let mut walked: Vec<String> = Vec::new();
        for page in [&first, &second, &third] {
            walked.extend(
                page.entries
                    .iter()
                    .map(|entry| entry.row.input_path.clone()),
            );
        }
        let mut full: Vec<String> = store
            .history()
            .unwrap()
            .iter()
            .map(|row| row.input_path.clone())
            .collect();
        full.reverse();
        assert_eq!(walked, full);
    }

    #[test]
    fn history_page_cursor_stays_stable_when_a_new_row_arrives_between_pages() {
        let db = TempDb::new("history-page-stable");
        let store = Store::open(db.path()).unwrap();
        let ids = seed_page_rows(&store, &["a.wav", "b.wav", "c.wav", "d.wav", "e.wav"]);

        let first = store.history_page(2, None, None).unwrap();
        assert_eq!(page_ids(&first), vec![ids[4], ids[3]]);

        let late = store.insert_history(&page_row("late.wav", 99)).unwrap();

        let second = store.history_page(2, first.next_cursor, None).unwrap();
        assert_eq!(page_ids(&second), vec![ids[2], ids[1]]);
        let third = store.history_page(2, second.next_cursor, None).unwrap();
        assert_eq!(page_ids(&third), vec![ids[0]]);
        assert_eq!(third.next_cursor, None);
        assert!(!page_ids(&second).contains(&late));
        assert!(!page_ids(&third).contains(&late));
    }

    #[test]
    fn history_page_filter_ignores_case_and_treats_percent_and_underscore_as_text() {
        let db = TempDb::new("history-page-filter");
        let store = Store::open(db.path()).unwrap();
        let ids = seed_page_rows(
            &store,
            &[
                "C:\\music\\Änderung.wav",
                "C:\\music\\plain.wav",
                "C:\\music\\100%_loud.wav",
                "C:\\music\\1000loud.wav",
            ],
        );

        let umlaut = store.history_page(10, None, Some("ä")).unwrap();
        assert_eq!(page_ids(&umlaut), vec![ids[0]]);
        assert_eq!(umlaut.total, 1);

        let upper = store.history_page(10, None, Some("ÄNDER")).unwrap();
        assert_eq!(page_ids(&upper), vec![ids[0]]);

        let plain = store.history_page(10, None, Some("PLAIN")).unwrap();
        assert_eq!(page_ids(&plain), vec![ids[1]]);

        let percent = store.history_page(10, None, Some("%")).unwrap();
        assert_eq!(page_ids(&percent), vec![ids[2]]);

        let underscore = store.history_page(10, None, Some("_")).unwrap();
        assert_eq!(page_ids(&underscore), vec![ids[2]]);

        let hundred = store.history_page(10, None, Some("100%")).unwrap();
        assert_eq!(page_ids(&hundred), vec![ids[2]]);
        assert_eq!(hundred.total, 1);
    }

    #[test]
    fn history_page_filter_matches_both_unicode_forms_and_sharp_s() {
        let db = TempDb::new("history-page-unicode-forms");
        let store = Store::open(db.path()).unwrap();
        let nfc_row = "C:\\music\\Änderung.wav";
        let nfd_row = "C:\\music\\A\u{0308}nderung.wav";
        let sharp_row = "C:\\music\\straße.wav";
        let ids = seed_page_rows(
            &store,
            &[nfc_row, nfd_row, sharp_row, "C:\\music\\plain.wav"],
        );

        let nfc_filter = store.history_page(10, None, Some("ä")).unwrap();
        assert_eq!(page_ids(&nfc_filter), vec![ids[1], ids[0]]);
        assert_eq!(nfc_filter.total, 2);

        let nfd_filter = store.history_page(10, None, Some("a\u{0308}")).unwrap();
        assert_eq!(page_ids(&nfd_filter), vec![ids[1], ids[0]]);
        assert_eq!(nfd_filter.total, 2);

        let upper_strasse = store.history_page(10, None, Some("STRASSE")).unwrap();
        assert_eq!(page_ids(&upper_strasse), vec![ids[2]]);
        assert_eq!(upper_strasse.total, 1);

        let lower_strasse = store.history_page(10, None, Some("strasse")).unwrap();
        assert_eq!(page_ids(&lower_strasse), vec![ids[2]]);

        let sharp_filter = store.history_page(10, None, Some("straße")).unwrap();
        assert_eq!(page_ids(&sharp_filter), vec![ids[2]]);
    }

    #[test]
    fn history_page_filtered_scan_on_100k_rows_stays_under_3_s() {
        let db = TempDb::new("history-page-100k");
        let mut store = Store::open(db.path()).unwrap();
        {
            let transaction = store.connection.transaction().unwrap();
            for index in 0..100_000 {
                transaction
                    .execute(
                        "INSERT INTO history
                             (input_path, input_sha256, output_path, verdict, settings,
                              provenance, result, recorded_at)
                         VALUES (?1, 'hash', 'C:\\out\\song.flac', 'restore', 'chunk 8s',
                                 'prov=1', 'restored', ?2)",
                        params![format!("C:\\music\\song{index}.wav"), index],
                    )
                    .unwrap();
            }
            transaction.commit().unwrap();
        }
        // One warm read puts the database pages in cache. The timed
        // read then measures the scan itself.
        let _warm = store.history_page(500, None, Some("song99999")).unwrap();
        let start = std::time::Instant::now();
        let page = store.history_page(500, None, Some("song99999")).unwrap();
        let elapsed = start.elapsed();
        assert_eq!(page.entries.len(), 1);
        assert_eq!(page.total, 1);
        assert!(
            elapsed < std::time::Duration::from_secs(3),
            "one filtered page on 100,000 rows took {elapsed:?}, \
             past the 3 second guard against a much slower query"
        );
        eprintln!("100k filtered page: {elapsed:?}");
    }

    #[test]
    fn history_entry_reads_one_row_by_id_and_misses_unknown_ids() {
        let db = TempDb::new("history-entry");
        let store = Store::open(db.path()).unwrap();
        let ids = seed_page_rows(&store, &["one.wav", "two.wav"]);

        let entry = store
            .history_entry(ids[1])
            .unwrap()
            .expect("the row exists");
        assert_eq!(entry.id, ids[1]);
        assert_eq!(entry.row.input_path, "two.wav");
        assert_eq!(entry.row.output_path.as_deref(), Some("C:\\out\\song.flac"));
        assert!(store.history_entry(999_999).unwrap().is_none());
    }

    #[test]
    fn history_page_past_the_oldest_row_is_empty_with_the_full_total() {
        let db = TempDb::new("history-page-end");
        let store = Store::open(db.path()).unwrap();
        let ids = seed_page_rows(&store, &["a.wav", "b.wav", "c.wav"]);

        let page = store.history_page(2, Some(ids[0]), None).unwrap();
        assert!(page.entries.is_empty());
        assert_eq!(page.next_cursor, None);
        assert_eq!(page.total, 3);
    }
}

#[cfg(test)]
mod race_tests;
