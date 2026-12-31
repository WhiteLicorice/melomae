// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
//! History page and detail commands (tickets 23 and 42, Rust part).
//!
//! The page reads newest-first pages by cursor. A cursor is the ID
//! of the last row of the page before it, so a new row between two
//! pages never shifts a later page. The name filter runs in the
//! store query. One row view carries the table fields and the
//! detail fields. Its compare fields come from a cheap check: file
//! existence only, no hash of any file.

use std::path::Path;

use melomae_core::store::{HistoryDevice, HistoryEntry, HistoryResult, HistoryRow};
use serde::{Deserialize, Serialize};

use super::compare::{compare_block, AvailabilityBlock};
use super::types::{
    CommandError, DeviceSetting, ErrorCode, HistoryResultView, OutputFormatView, VerdictView,
};
use super::BridgeService;

/// Why a compare is not possible for one history row. The cheap
/// check behind the history views finds these reasons. The load
/// finds the rest: a changed input, a pair past the budget, a file
/// that does not decode, and a missing sound device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum CompareUnavailableReason {
    /// The input file is gone.
    InputMissing,
    /// The row holds no output path, or the output file is gone.
    OutputMissing,
    /// The job only encoded the file. It has no restored version.
    EncodeOnly,
    /// The row is not a restored ending.
    NotRestored,
}

impl From<AvailabilityBlock> for CompareUnavailableReason {
    fn from(block: AvailabilityBlock) -> Self {
        match block {
            AvailabilityBlock::InputMissing => CompareUnavailableReason::InputMissing,
            AvailabilityBlock::OutputMissing => CompareUnavailableReason::OutputMissing,
            AvailabilityBlock::EncodeOnly => CompareUnavailableReason::EncodeOnly,
            AvailabilityBlock::NotRestored => CompareUnavailableReason::NotRestored,
        }
    }
}

/// One history row as the history screen reads it. The list rows and
/// the detail view carry the same fields.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct HistoryRowView {
    /// The history row ID. The page sends it for the detail view and
    /// for a compare open.
    pub id: i64,
    /// Seconds since the Unix epoch when the row was recorded.
    pub recorded_at: i64,
    /// The file name of the input path.
    pub file_name: String,
    /// The triage verdict word, when the row carries one. The page
    /// maps it to a plain label.
    pub verdict: Option<VerdictView>,
    /// The output format from the output path extension, when the
    /// extension names one.
    pub output_format: Option<OutputFormatView>,
    /// The lossy output bitrate in kb/s for the output format. Null for
    /// FLAC and WAV, and when the row has no output format. An older
    /// Opus row with no stored choice reads 256.
    pub bitrate_kbps: Option<u32>,
    /// The device that produced the output, recorded on the row at
    /// the ending. `None` on a failed or skipped row, and on an
    /// older restored row whose settings name no device.
    pub device: Option<DeviceSetting>,
    /// One of restored, skipped, or failed.
    pub result: HistoryResultView,
    /// The input path text.
    pub input_path: String,
    /// The output path text, when the row has one.
    pub output_path: Option<String>,
    /// The SHA-256 hex of the input, or null on a failed row with no
    /// readable hash.
    pub input_sha256: Option<String>,
    /// The settings text the pipeline recorded.
    pub settings: Option<String>,
    /// The provenance value stamped into the output.
    pub provenance: Option<String>,
    /// Whether a compare open can pass the cheap check. A pass here
    /// still can fail the load with a changed input, a pair past
    /// the budget, a decode failure, or a missing sound device.
    pub compare_possible: bool,
    /// The reason a compare is not possible, when it is not.
    pub compare_reason: Option<CompareUnavailableReason>,
}

/// One newest-first page of history rows with its cursor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct HistoryListView {
    /// The rows of this page, newest first.
    pub rows: Vec<HistoryRowView>,
    /// The ID of the last row of this page, or null at the oldest
    /// row. The page sends it as the cursor of the next page.
    pub next_cursor: Option<i64>,
    /// The total number of rows the filter matches.
    pub total: i64,
}

/// Whether a history row came from a job that only encoded. The
/// pipeline records the restore fact on the row at the ending, so
/// the read trusts that column. A missing fact on an older row
/// means a compare stays possible. A skipped or failed row is not
/// an encode-only row.
pub(crate) fn history_encode_only(row: &HistoryRow) -> bool {
    row.result == HistoryResult::Restored && row.restore_ran == Some(false)
}

/// The output format of one output path extension.
pub(crate) fn output_format_of(output_path: Option<&str>) -> Option<OutputFormatView> {
    let extension = Path::new(output_path?).extension()?.to_str()?;
    match extension.to_ascii_lowercase().as_str() {
        "flac" => Some(OutputFormatView::Flac),
        "wav" => Some(OutputFormatView::Wav),
        "mp3" => Some(OutputFormatView::Mp3),
        "ogg" => Some(OutputFormatView::Ogg),
        "opus" => Some(OutputFormatView::Opus),
        _ => None,
    }
}

/// The bitrate shown for an output format. A lossy format shows its stored choice when it is
/// still valid, and the format default otherwise. An older Opus row with no stored choice reads
/// 256 kb/s. FLAC and WAV have no bitrate.
pub(crate) fn bitrate_for_format(
    format: Option<OutputFormatView>,
    stored_kbps: Option<u32>,
) -> Option<u32> {
    let format = format?;
    let core = format.as_core();
    if !core.supports_bitrate() {
        return None;
    }
    stored_kbps
        .and_then(|kbps| core.resolve_bitrate_kbps(Some(kbps)).ok().flatten())
        .or_else(|| core.default_bitrate())
        .map(melomae_core::encode::Bitrate::kbps)
}

/// The view word of one recorded history device.
fn device_of(device: Option<HistoryDevice>) -> Option<DeviceSetting> {
    match device {
        Some(HistoryDevice::Cpu) => Some(DeviceSetting::Cpu),
        Some(HistoryDevice::Gpu) => Some(DeviceSetting::Gpu),
        None => None,
    }
}

/// The cheap compare block of one history row.
pub(crate) fn history_block(row: &HistoryRow) -> Option<AvailabilityBlock> {
    compare_block(
        Path::new(&row.input_path),
        row.output_path.as_deref().map(Path::new),
        row.result == HistoryResult::Restored,
        history_encode_only(row),
    )
}

fn history_row_view(entry: &HistoryEntry) -> HistoryRowView {
    let row = &entry.row;
    let block = history_block(row);
    let output_format = output_format_of(row.output_path.as_deref());
    HistoryRowView {
        id: entry.id,
        recorded_at: row.recorded_at,
        file_name: Path::new(&row.input_path)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| row.input_path.clone()),
        verdict: row.verdict.map(super::verdict_view),
        output_format,
        bitrate_kbps: bitrate_for_format(output_format, row.bitrate_kbps),
        device: device_of(row.device),
        result: super::history_result_view(row.result),
        input_path: row.input_path.clone(),
        output_path: row.output_path.clone(),
        input_sha256: row.input_sha256.clone(),
        settings: row.settings.clone(),
        provenance: row.provenance.clone(),
        compare_possible: block.is_none(),
        compare_reason: block.map(CompareUnavailableReason::from),
    }
}

impl BridgeService {
    /// One newest-first history page. `limit` clamps to 1 to 500
    /// rows. `cursor` is the last row ID of the page before it.
    /// `name_filter` keeps rows whose input path holds the text,
    /// without regard to upper or lower case.
    pub fn list_history_page(
        &self,
        limit: i64,
        cursor: Option<i64>,
        name_filter: Option<String>,
    ) -> Result<HistoryListView, CommandError> {
        let limit = usize::try_from(limit.clamp(1, 500)).unwrap_or(500);
        let filter = name_filter.as_deref().filter(|text| !text.is_empty());
        let page = self.store_read_retry(|store| store.history_page(limit, cursor, filter))?;
        Ok(HistoryListView {
            rows: page.entries.iter().map(history_row_view).collect(),
            next_cursor: page.next_cursor,
            total: page.total,
        })
    }

    /// One history row with its detail fields and its compare
    /// availability.
    pub fn get_history_detail(&self, history_id: i64) -> Result<HistoryRowView, CommandError> {
        let entry = self
            .store_read_retry(|store| store.history_entry(history_id))?
            .ok_or_else(|| {
                CommandError::new(
                    ErrorCode::HistoryNotFound,
                    format!("no history row with id {history_id}"),
                )
            })?;
        Ok(history_row_view(&entry))
    }
}

#[cfg(test)]
mod tests {
    use melomae_core::store::{HistoryResult, HistoryRow, Verdict};

    use super::super::compare::test_support::*;
    use super::*;

    const CPU_LINE: &str =
        "chunk 8s: reserve 1 bytes, predicted inference peak 2 bytes, total 3 bytes";
    const GPU_LINE: &str =
        "chunk 8s: reserve 1 bytes, predicted video memory peak 2 bytes, host total 3 bytes";

    fn row(
        input_path: &str,
        output_path: Option<&str>,
        settings: Option<&str>,
        result: HistoryResult,
    ) -> HistoryRow {
        // The helper mirrors the pipeline facts: a settings line
        // means the restore ran on the device the line names. A
        // non-restored row carries no device.
        let device = match (result, settings) {
            (HistoryResult::Restored, Some(text)) if text.contains("video memory") => {
                Some(HistoryDevice::Gpu)
            }
            (HistoryResult::Restored, Some(text)) if text.contains("predicted inference peak") => {
                Some(HistoryDevice::Cpu)
            }
            _ => None,
        };
        HistoryRow {
            input_path: input_path.to_string(),
            input_sha256: Some("abc123".to_string()),
            output_path: output_path.map(str::to_string),
            verdict: Some(Verdict::Restore),
            settings: settings.map(str::to_string),
            provenance: Some("melomae=1".to_string()),
            result,
            recorded_at: 1_700_000_000,
            restore_ran: settings.is_some().then_some(true),
            device,
            bitrate_kbps: None,
        }
    }

    #[test]
    fn history_list_page_returns_detail_rows_newest_first() {
        let work = TestWorkspace::new("history-list");
        let service = test_service(&work);
        let dir = work.dir("pair");
        let input1 = dir.join("first.wav");
        let output1 = dir.join("first_restored.flac");
        let input2 = dir.join("second.wav");
        let output2 = dir.join("second_restored.wav");
        write_stereo_wav(&input1, 1.0, 0.5);
        write_stereo_wav(&output1, 1.0, 0.5);
        write_stereo_wav(&input2, 1.0, 0.5);
        write_stereo_wav(&output2, 1.0, 0.5);
        let (_job1, history1) =
            seed_finished_job(&service, &input1, &output1, true, Some(CPU_LINE));
        let (_job2, history2) =
            seed_finished_job(&service, &input2, &output2, true, Some(GPU_LINE));

        let page = service
            .list_history_page(10, None, None)
            .expect("history page");
        assert_eq!(page.total, 2);
        assert_eq!(page.next_cursor, None);
        assert_eq!(page.rows.len(), 2);

        let newest = &page.rows[0];
        assert_eq!(newest.id, history2);
        assert_eq!(newest.file_name, "second.wav");
        assert_eq!(newest.verdict, Some(super::super::VerdictView::Restore));
        assert_eq!(newest.output_format, Some(OutputFormatView::Wav));
        assert_eq!(newest.device, Some(DeviceSetting::Gpu));
        assert_eq!(newest.result, HistoryResultView::Restored);
        assert_eq!(newest.input_sha256.as_deref().map(str::len), Some(64));
        assert_eq!(newest.settings.as_deref(), Some(GPU_LINE));
        assert_eq!(newest.provenance.as_deref(), Some("melomae=1"));
        assert!(newest.compare_possible);
        assert_eq!(newest.compare_reason, None);
        assert_eq!(newest.recorded_at, 1_700_000_000);

        let oldest = &page.rows[1];
        assert_eq!(oldest.id, history1);
        assert_eq!(oldest.output_format, Some(OutputFormatView::Flac));
        assert_eq!(oldest.device, Some(DeviceSetting::Cpu));
        assert!(oldest.compare_possible);
    }

    #[test]
    fn history_detail_reports_the_cheap_compare_reasons() {
        let work = TestWorkspace::new("history-reasons");
        let service = test_service(&work);
        let dir = work.dir("pair");
        let input = dir.join("song.wav");
        let output = dir.join("song.opus");
        write_stereo_wav(&input, 1.0, 0.5);
        write_stereo_wav(&output, 1.0, 0.5);
        let input_text = input.to_string_lossy().into_owned();
        let output_text = output.to_string_lossy().into_owned();

        let ok_id = seed_history_row(
            &service,
            &row(
                &input_text,
                Some(&output_text),
                Some(CPU_LINE),
                HistoryResult::Restored,
            ),
        );
        let ok = service.get_history_detail(ok_id).expect("detail");
        assert!(ok.compare_possible);
        assert_eq!(ok.output_format, Some(OutputFormatView::Opus));

        let gone_input_id = seed_history_row(
            &service,
            &row(
                &dir.join("gone.wav").to_string_lossy(),
                Some(&output_text),
                Some(CPU_LINE),
                HistoryResult::Restored,
            ),
        );
        let gone_input = service.get_history_detail(gone_input_id).expect("detail");
        assert!(!gone_input.compare_possible);
        assert_eq!(
            gone_input.compare_reason,
            Some(CompareUnavailableReason::InputMissing)
        );

        let gone_output_id = seed_history_row(
            &service,
            &row(
                &input_text,
                Some(&dir.join("gone.flac").to_string_lossy()),
                Some(CPU_LINE),
                HistoryResult::Restored,
            ),
        );
        let gone_output = service.get_history_detail(gone_output_id).expect("detail");
        assert_eq!(
            gone_output.compare_reason,
            Some(CompareUnavailableReason::OutputMissing)
        );

        let no_output_id = seed_history_row(
            &service,
            &row(&input_text, None, Some(CPU_LINE), HistoryResult::Restored),
        );
        let no_output = service.get_history_detail(no_output_id).expect("detail");
        assert_eq!(
            no_output.compare_reason,
            Some(CompareUnavailableReason::OutputMissing)
        );

        let skipped_id = seed_history_row(
            &service,
            &row(
                &input_text,
                Some(&output_text),
                Some(CPU_LINE),
                HistoryResult::Skipped,
            ),
        );
        let skipped = service.get_history_detail(skipped_id).expect("detail");
        assert_eq!(
            skipped.compare_reason,
            Some(CompareUnavailableReason::NotRestored)
        );

        let mut encode_only_row = row(
            &input_text,
            Some(&output_text),
            None,
            HistoryResult::Restored,
        );
        encode_only_row.restore_ran = Some(false);
        let encode_only_id = seed_history_row(&service, &encode_only_row);
        let encode_only = service.get_history_detail(encode_only_id).expect("detail");
        assert_eq!(
            encode_only.compare_reason,
            Some(CompareUnavailableReason::EncodeOnly)
        );
        assert_eq!(encode_only.device, None);

        let missing = service
            .get_history_detail(999_999)
            .expect_err("an unknown row");
        assert_eq!(missing.code, ErrorCode::HistoryNotFound);
    }

    #[test]
    fn store_failure_text_says_read_for_a_read_and_save_for_a_write() {
        use melomae_core::store::StoreError;

        let failure = || StoreError::UnknownValue {
            column: "device",
            value: "tape".to_string(),
        };
        let read = CommandError::from_store_read(failure());
        assert_eq!(read.code, ErrorCode::StoreError);
        assert!(
            read.message.contains("could not read its database"),
            "read message: {}",
            read.message
        );
        let write = CommandError::from_store(failure());
        assert_eq!(write.code, ErrorCode::StoreError);
        assert!(
            write.message.contains("could not save to its database"),
            "write message: {}",
            write.message
        );
        assert_eq!(read.detail, write.detail, "only the text differs");
    }

    #[test]
    fn store_failure_at_read_commands_says_read_and_at_a_write_says_save() {
        use std::sync::Arc;

        let work = TestWorkspace::new("store-failure-texts");
        let service = test_service(&work);
        let dir = work.dir("pair");
        let input = dir.join("song.wav");
        let output = dir.join("song_restored.wav");
        write_stereo_wav(&input, 2.0, 0.5);
        write_stereo_wav(&output, 2.0, 0.5);
        let (job_id, _history_id) =
            seed_finished_job(&service, &input, &output, true, Some(CPU_LINE));
        let connection = rusqlite::Connection::open(work.db_path()).expect("second connection");
        connection
            .execute_batch("DROP TABLE jobs;")
            .expect("drop the jobs table");

        let reveal = service
            .reveal_job_output(job_id)
            .expect_err("the read behind reveal fails");
        assert_eq!(reveal.code, ErrorCode::StoreError);
        assert!(
            reveal.message.contains("could not read its database"),
            "reveal says read: {}",
            reveal.message
        );

        let sink = Arc::new(crate::bridge::CollectSink::default());
        let retry = service
            .retry_job(job_id, sink)
            .expect_err("the read behind retry fails first");
        assert_eq!(retry.code, ErrorCode::StoreError);
        assert!(
            retry.message.contains("could not read its database"),
            "retry says read: {}",
            retry.message
        );

        connection
            .execute_batch("DROP TABLE settings;")
            .expect("drop the settings table");
        let patch = serde_json::json!({ "volume_matching": false });
        let write = service
            .set_settings(patch.as_object().expect("object"))
            .expect_err("the write fails");
        assert_eq!(write.code, ErrorCode::StoreError);
        assert!(
            write.message.contains("could not save to its database"),
            "a write still says save: {}",
            write.message
        );
    }

    #[test]
    fn history_restored_row_without_settings_stays_compare_possible() {
        let work = TestWorkspace::new("history-fixture-row");
        let service = test_service(&work);
        let dir = work.dir("pair");
        let input = dir.join("song.wav");
        let output = dir.join("song_restored.flac");
        write_stereo_wav(&input, 1.0, 0.5);
        write_stereo_wav(&output, 1.0, 0.5);
        let input_text = input.to_string_lossy().into_owned();
        let output_text = output.to_string_lossy().into_owned();

        // The pre-fix recovery shape: restored, no settings text.
        // The row must not read as encode-only.
        let fixture_id = seed_history_row(
            &service,
            &row(
                &input_text,
                Some(&output_text),
                None,
                HistoryResult::Restored,
            ),
        );
        let fixture = service.get_history_detail(fixture_id).expect("detail");
        assert!(
            fixture.compare_possible,
            "reason: {:?}",
            fixture.compare_reason
        );
        assert_eq!(fixture.compare_reason, None);
        assert_eq!(fixture.device, None);

        // A failed row names no device, even when its settings text
        // holds a device line from the attempt that failed.
        let failed_id = seed_history_row(
            &service,
            &row(
                &input_text,
                Some(&output_text),
                Some(GPU_LINE),
                HistoryResult::Failed,
            ),
        );
        let failed = service.get_history_detail(failed_id).expect("detail");
        assert_eq!(failed.device, None);
        assert_eq!(
            failed.compare_reason,
            Some(CompareUnavailableReason::NotRestored)
        );
    }

    #[test]
    fn history_list_page_cursor_and_filter_run_through_the_bridge() {
        let work = TestWorkspace::new("history-cursor");
        let service = test_service(&work);
        let id1 = seed_history_row(
            &service,
            &row(
                "C:\\music\\Änderung.wav",
                None,
                Some(CPU_LINE),
                HistoryResult::Restored,
            ),
        );
        let id2 = seed_history_row(
            &service,
            &row(
                "C:\\music\\plain.wav",
                None,
                Some(CPU_LINE),
                HistoryResult::Restored,
            ),
        );
        let id3 = seed_history_row(
            &service,
            &row(
                "C:\\music\\third.wav",
                None,
                Some(CPU_LINE),
                HistoryResult::Restored,
            ),
        );
        assert!(id1 < id2 && id2 < id3);

        let first = service
            .list_history_page(2, None, None)
            .expect("first page");
        assert_eq!(
            first.rows.iter().map(|r| r.id).collect::<Vec<_>>(),
            vec![id3, id2]
        );
        assert_eq!(first.next_cursor, Some(id2));
        assert_eq!(first.total, 3);

        // A row that arrives between the pages does not shift the second page.
        let late = seed_history_row(
            &service,
            &row(
                "C:\\music\\late.wav",
                None,
                Some(CPU_LINE),
                HistoryResult::Restored,
            ),
        );
        let second = service
            .list_history_page(2, first.next_cursor, None)
            .expect("second page");
        assert_eq!(
            second.rows.iter().map(|r| r.id).collect::<Vec<_>>(),
            vec![id1]
        );
        assert!(!second.rows.iter().any(|r| r.id == late));
        assert_eq!(second.next_cursor, None);

        let filtered = service
            .list_history_page(10, None, Some("ä".to_string()))
            .expect("filtered page");
        assert_eq!(
            filtered.rows.iter().map(|r| r.id).collect::<Vec<_>>(),
            vec![id1]
        );
        assert_eq!(filtered.total, 1);

        let clamped = service
            .list_history_page(0, None, None)
            .expect("clamped page");
        assert_eq!(clamped.rows.len(), 1);
    }
}
