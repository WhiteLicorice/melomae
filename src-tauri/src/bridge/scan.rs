// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
//! Scan worker and scan commands (ticket 18).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use melomae_core::store::Store;
use melomae_core::triage::{scan_roots, ScanProgress, ScanReport, TriageError};

/// The most scan roots one scan accepts.
pub(crate) const MAX_SCAN_ROOTS: usize = 1_000;

use super::hub::EventHub;
use super::types::{
    BridgeEventPayload, CommandError, ErrorCode, EventStage, RunKind, ScanAck,
    ScanProgressKindView, ScanProgressView, ScanReportView, ScanSkipView,
};
use super::{
    display_path, parse_bridge_path, spawn_named, worker_failed_error, BridgeService, ClaimKind,
    EventSink, RunningScan,
};

fn scan_progress_view(progress: ScanProgress) -> ScanProgressView {
    match progress {
        ScanProgress::Found(found) => ScanProgressView {
            kind: ScanProgressKindView::Found,
            found: Some(found),
            done: None,
            total: None,
        },
        ScanProgress::Visiting { done, total } => ScanProgressView {
            kind: ScanProgressKindView::Visiting,
            found: None,
            done: Some(done),
            total: Some(total),
        },
    }
}

fn scan_report_view(report: ScanReport) -> ScanReportView {
    ScanReportView {
        scanned: report.scanned,
        skipped: report.skipped,
        removed: report.removed,
        unreadable: report.unreadable,
        skips: report
            .skipped_paths
            .iter()
            .map(|skip| ScanSkipView {
                path: display_path(&skip.path),
                reason: skip.reason.clone(),
                not_found: skip.not_found,
            })
            .collect(),
        cancelled: report.cancelled,
    }
}

impl BridgeService {
    /// Start a scan on a worker thread. One scan runs at a time.
    pub fn start_scan(
        self: &Arc<Self>,
        roots_text: Vec<String>,
        sink: Arc<dyn EventSink>,
    ) -> Result<ScanAck, CommandError> {
        // The cap refuses before any per-root work. A real library
        // stays far below it.
        if roots_text.len() > MAX_SCAN_ROOTS {
            return Err(CommandError::new(
                ErrorCode::InvalidPath,
                format!(
                    "the scan holds {} folders, at most {MAX_SCAN_ROOTS} are allowed",
                    roots_text.len()
                ),
            ));
        }
        let mut roots = Vec::with_capacity(roots_text.len());
        for text in &roots_text {
            roots.push(parse_bridge_path(text)?);
        }
        if roots.is_empty() {
            return Err(CommandError::new(
                ErrorCode::InvalidPath,
                "at least one folder or file is needed",
            ));
        }
        let attempt_id = self.mint_attempt();
        let mut claim_guard = self.claim_run_guarded(attempt_id, ClaimKind::Scan)?;
        let hub = Arc::new(EventHub::new(attempt_id, RunKind::Scan));
        hub.add_sink(sink);
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let mut slot = self.scan_slot.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(running) = slot.as_ref() {
                let holder = running.attempt_id;
                drop(slot);
                return Err(CommandError::new(
                    ErrorCode::ScanAlreadyRunning,
                    format!("scan attempt {holder} is running"),
                ));
            }
            *slot = Some(RunningScan {
                hub: hub.clone(),
                cancel: cancel.clone(),
                attempt_id,
            });
        }
        *self.last_scan_hub.lock().unwrap_or_else(|p| p.into_inner()) =
            Some((attempt_id, hub.clone()));
        let service = self.clone();
        let hub_worker = hub.clone();
        if let Err(error) = spawn_named("melomae-scan", RunKind::Scan, move || {
            run_scan_worker(service, hub_worker, cancel, roots, attempt_id);
        }) {
            self.clear_scan_slot(attempt_id);
            return Err(error);
        }
        claim_guard.disarm();
        Ok(ScanAck { attempt_id })
    }

    /// Cancel the running scan. With no scan running this succeeds as a no-op.
    pub fn cancel_scan(&self) -> Result<(), CommandError> {
        let slot = self.scan_slot.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(running) = slot.as_ref() {
            running.cancel.store(true, Ordering::SeqCst);
        }
        Ok(())
    }

    /// Attach a new sink to the running scan and replay its latest
    /// events. After the run ends, attach falls back to the last scan hub.
    pub fn attach_scan(&self, sink: Arc<dyn EventSink>) -> Result<Option<i64>, CommandError> {
        let running = {
            let slot = self.scan_slot.lock().unwrap_or_else(|p| p.into_inner());
            slot.as_ref().map(|run| (run.attempt_id, run.hub.clone()))
        };
        let (attempt_id, hub) = match running {
            Some(found) => found,
            None => {
                let last = self
                    .last_scan_hub
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .clone();
                match last {
                    Some(found) => found,
                    None => return Ok(None),
                }
            }
        };
        hub.add_sink(sink);
        Ok(Some(attempt_id))
    }

    fn clear_scan_slot(&self, attempt_id: i64) {
        {
            let mut slot = self.scan_slot.lock().unwrap_or_else(|p| p.into_inner());
            if slot
                .as_ref()
                .is_some_and(|run| run.attempt_id == attempt_id)
            {
                *slot = None;
            }
        }
        self.release_run(attempt_id);
    }
}

fn run_scan_worker(
    service: Arc<BridgeService>,
    hub: Arc<EventHub>,
    cancel: Arc<AtomicBool>,
    roots: Vec<PathBuf>,
    attempt_id: i64,
) {
    let service_in = service.clone();
    let hub_in = hub.clone();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let store = Store::open(&service_in.db_path).map_err(TriageError::Store)?;
        let hub = hub_in.clone();
        scan_roots(
            &store,
            &roots,
            &mut |progress| {
                hub.emit(
                    None,
                    EventStage::Scanning,
                    BridgeEventPayload::ScanProgress {
                        progress: scan_progress_view(progress),
                    },
                );
            },
            &cancel,
        )
    }));
    let (stage, payload) = match outcome {
        Ok(Ok(report)) => (
            EventStage::Finished,
            BridgeEventPayload::ScanFinished {
                report: scan_report_view(report),
            },
        ),
        Ok(Err(TriageError::Cancelled)) => (
            EventStage::Failed,
            BridgeEventPayload::Failed {
                error: CommandError::new(ErrorCode::Cancelled, "scan cancelled"),
            },
        ),
        Ok(Err(error)) => {
            let code = if matches!(error, TriageError::Store(_)) {
                ErrorCode::StoreError
            } else {
                ErrorCode::ScanFailed
            };
            (
                EventStage::Failed,
                BridgeEventPayload::Failed {
                    error: CommandError::new(code, error.to_string()),
                },
            )
        }
        Err(panic) => (
            EventStage::Failed,
            BridgeEventPayload::Failed {
                error: worker_failed_error(panic, RunKind::Scan),
            },
        ),
    };
    service.clear_scan_slot(attempt_id);
    hub.emit(None, stage, payload);
}
