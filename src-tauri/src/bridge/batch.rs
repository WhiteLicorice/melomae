// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
//! Batch preparation, planning, and workers (ticket 18).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use melomae_core::inference::{BackendOpener, Device, OnnxOpener};
use melomae_core::pipeline::{
    plan_batch, resume_file_for_db, retry_failed_job, run_batch, run_pending_jobs, validate_roots,
    BatchHandle, BatchReport, JobResult, PipelineConfig, PipelineEvent, PipelineItem, Stage,
};
use melomae_core::store::{Job, JobState, Store, Verdict};

use super::hub::EventHub;
use super::types::{
    BatchAck, BatchItemInput, BatchPreviewView, BatchReportView, BridgeEventPayload, CommandError,
    DeviceSetting, ErrorCode, EventStage, JobOutcomeView, JobResultView, OutputFormatView,
    PipelineEventView, PlannedView, RetryAck, RunKind,
};
use super::{
    display_path, parse_bridge_path, spawn_named, worker_failed_error, BatchKind, BridgeService,
    ClaimKind, EventSink, RunningBatch,
};

/// The most batch items one start or preview accepts. A real music
/// library stays far below it. The cap stops a bad page request from
/// forcing unbounded work on the blocking thread.
pub(crate) const MAX_BATCH_ITEMS: usize = 100_000;

/// The folder a waiting job writes to, from its recorded output
/// path. The encode temporary sits in the same folder. A job with
/// no recorded output falls back to its temporary path.
fn recorded_output_dir(job: &Job) -> Option<PathBuf> {
    let parent_of = |text: &str| Path::new(text).parent().map(Path::to_path_buf);
    job.output_path
        .as_deref()
        .and_then(parent_of)
        .or_else(|| job.temp_path.as_deref().and_then(parent_of))
}

/// True when every component of `prefix` opens `path`. Letter case
/// folds on Windows only, as in the core path comparison.
fn path_starts_with(path: &Path, prefix: &Path) -> bool {
    let mut rest = path.components();
    for component in prefix.components() {
        let Some(got) = rest.next() else {
            return false;
        };
        let (got_text, want_text) = (
            got.as_os_str().to_string_lossy(),
            component.as_os_str().to_string_lossy(),
        );
        let equal = if cfg!(windows) {
            got_text.eq_ignore_ascii_case(&want_text)
        } else {
            got_text == want_text
        };
        if !equal {
            return false;
        }
    }
    true
}

/// The nearest ancestor of `dir` that exists, itself included.
/// None when no ancestor exists, as on a missing drive.
fn nearest_existing_ancestor(dir: &Path) -> Option<PathBuf> {
    let mut current = Some(dir.to_path_buf());
    while let Some(path) = current {
        if path.exists() {
            return Some(path);
        }
        current = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(Path::to_path_buf);
    }
    None
}

/// An empty selection starts no batch and previews nothing.
fn require_batch_items(items: &[BatchItemInput]) -> Result<(), CommandError> {
    if items.is_empty() {
        return Err(CommandError::new(
            ErrorCode::InvalidPath,
            "at least one file is needed",
        ));
    }
    if items.len() > MAX_BATCH_ITEMS {
        return Err(CommandError::new(
            ErrorCode::InvalidPath,
            format!(
                "the batch holds {} files, at most {MAX_BATCH_ITEMS} are allowed",
                items.len()
            ),
        ));
    }
    Ok(())
}

fn stage_view(stage: Stage) -> EventStage {
    match stage {
        Stage::Decoding => EventStage::Decoding,
        Stage::Restoring => EventStage::Restoring,
        Stage::Encoding => EventStage::Encoding,
        Stage::Tagging => EventStage::Tagging,
        Stage::Done => EventStage::Done,
        Stage::Failed => EventStage::Failed,
        Stage::Cancelled => EventStage::Cancelled,
        Stage::Skipped => EventStage::Skipped,
    }
}

fn device_setting_view(device: Device) -> DeviceSetting {
    match device {
        Device::Auto => DeviceSetting::Auto,
        Device::Cpu => DeviceSetting::Cpu,
        Device::Gpu => DeviceSetting::Gpu,
    }
}

fn pipeline_event_view(event: PipelineEvent) -> PipelineEventView {
    PipelineEventView {
        job_id: event.job_id,
        stage: stage_view(event.stage),
        chunk: event.progress.map(|p| p.chunk),
        chunks: event.progress.map(|p| p.chunks),
        channel: event.progress.map(|p| p.channel),
        channels: event.channels,
        eta_seconds: event.eta.map(|d| d.as_secs_f64()),
        message: event.message,
        device: event.device.map(device_setting_view),
    }
}

/// Map a core batch report. A store failure keeps its own code so the
/// page shows it in the terminal event.
pub fn batch_report_view(report: BatchReport) -> BatchReportView {
    let outcomes = report
        .outcomes
        .iter()
        .map(|outcome| JobOutcomeView {
            job_id: outcome.job_id,
            input_path: display_path(&outcome.input_path),
            output_path: outcome.output_path.as_deref().map(display_path),
            result: match outcome.result {
                JobResult::Restored => JobResultView::Restored,
                JobResult::Skipped => JobResultView::Skipped,
                JobResult::Failed => JobResultView::Failed,
                JobResult::Cancelled => JobResultView::Cancelled,
            },
            error: outcome.error.clone(),
            skip_reason: outcome.skip_reason.clone(),
            unsupported_fields: outcome.unsupported_fields.clone(),
            clamped: outcome.clamped,
            device: outcome.device.map(device_setting_view),
            fallback_reason: outcome.fallback_reason.clone(),
            tag_warning: outcome.tag_warning.clone(),
        })
        .collect();
    let store_failure = report.store_failure.as_ref().map(|failure| {
        CommandError::new(
            ErrorCode::BatchStoreFailed,
            format!("job {}: {}", failure.job_id, failure.error),
        )
    });
    BatchReportView {
        outcomes,
        store_failure,
    }
}

impl BridgeService {
    /// Prepare batch items. The page sends paths and the restore choice.
    /// The verdict and the scan root come from the stored triage row for
    /// that exact path text. The store holds the one scan root, so a page
    /// root that disagrees never plans a layout. An item with no triage
    /// row, or with a row that holds no scan root, fails the whole call: a
    /// batch holds only files a scan recorded under a known root. A
    /// missing file with a row still becomes a pipeline item with one
    /// per-file error in the second return value, so the pipeline fails
    /// that job at decode and the batch continues. Malformed path text
    /// (empty, NUL, or a namespace prefix) fails the whole call.
    pub fn prepare_batch_items(
        &self,
        items: &[BatchItemInput],
    ) -> Result<(Vec<PipelineItem>, Vec<CommandError>), CommandError> {
        let mut prepared = Vec::with_capacity(items.len());
        let mut errors = Vec::new();
        // One triage query for the whole batch. A lock per item would
        // hold the other commands up behind the item loop.
        let verdicts: std::collections::HashMap<String, (Verdict, Option<String>)> = self
            .store_read_retry(|store| {
                Ok(store
                    .triage_items()?
                    .into_iter()
                    .map(|row| (row.path, (row.verdict, row.scan_root)))
                    .collect())
            })?;
        for item in items {
            // The page root text must still parse. The stored root wins.
            let _page_root = parse_bridge_path(&item.input_root)?;
            let input_path = parse_bridge_path(&item.input_path)?;
            let Some(stored) = verdicts.get(&item.input_path) else {
                return Err(CommandError::new(
                    ErrorCode::NotScanned,
                    format!("no triage row for path: {}", item.input_path),
                ));
            };
            let verdict = stored.0;
            let stored_root = stored.1.clone().filter(|text| !text.trim().is_empty());
            let Some(stored_root) = stored_root else {
                return Err(CommandError::new(
                    ErrorCode::NotScanned,
                    format!(
                        "no scan folder is stored for path: {}. Scan the folder again.",
                        item.input_path
                    ),
                ));
            };
            let input_root = parse_bridge_path(&stored_root)?;
            if !input_path.is_file() {
                errors.push(CommandError::new(
                    ErrorCode::InvalidPath,
                    format!("input file does not exist: {}", item.input_path),
                ));
            }
            prepared.push(PipelineItem {
                input_root,
                input_path,
                verdict: Some(verdict),
                restore_enabled: item.restore_enabled,
            });
        }
        Ok((prepared, errors))
    }

    /// Check each distinct output root of the waiting jobs once,
    /// before the first job. A failed root refuses the whole start
    /// with the folder check message. No job state changes and no
    /// file is touched, so the user connects the drive and presses
    /// again. Ticket 41.
    ///
    /// Root derivation. A job row records no output root. When the
    /// recorded output folder of a job sits under the stored output
    /// folder, the stored folder is its recorded root. The check
    /// then holds the stored folder itself to the strict rule. A
    /// mirror subfolder below it may be gone. The encode makes
    /// Melomae-made subfolders again. When the recorded folder sits
    /// outside the stored folder, the nearest derivable folder is
    /// its nearest existing ancestor. The check probes that
    /// ancestor. A drive with no existing ancestor fails as a
    /// missing drive at the recorded folder.
    fn waiting_roots(&self, jobs: &[Job]) -> Result<Vec<PathBuf>, CommandError> {
        let stored = self
            .get_settings()?
            .output_folder
            .and_then(|text| parse_bridge_path(&text).ok());
        let mut roots: Vec<PathBuf> = Vec::new();
        for job in jobs {
            let Some(recorded_dir) = recorded_output_dir(job) else {
                continue;
            };
            let root = match &stored {
                Some(stored_root) if path_starts_with(&recorded_dir, stored_root) => {
                    stored_root.clone()
                }
                _ => nearest_existing_ancestor(&recorded_dir).unwrap_or(recorded_dir),
            };
            if !roots.contains(&root) {
                roots.push(root);
            }
        }
        Ok(roots)
    }

    fn check_roots(&self, roots: &[PathBuf]) -> Result<(), CommandError> {
        for root in roots {
            let (view, system_text) = self.folder_check(root, true);
            if !view.ok {
                let reason = view.reason.expect("a failed check carries its reason");
                return Err(CommandError::folder_refusal(
                    reason.error_code(),
                    view.message,
                    &system_text,
                ));
            }
        }
        Ok(())
    }

    fn check_waiting_output_roots(&self, jobs: &[Job]) -> Result<(), CommandError> {
        let roots = self.waiting_roots(jobs)?;
        self.check_roots(&roots)
    }

    /// The waiting jobs of a resume or the one job of a retry, read
    /// fresh from the store.
    fn waiting_snapshot(&self, resume: bool, retry: Option<i64>) -> Result<Vec<Job>, CommandError> {
        if resume {
            Ok(self
                .store_read_retry(|store| store.jobs())?
                .into_iter()
                .filter(|job| job.state == JobState::Queued)
                .collect())
        } else {
            Ok(vec![self.store_read_retry(|store| {
                store.job(retry.expect("retry checked above"))
            })?])
        }
    }

    fn pipeline_config(&self, require_output: bool) -> Result<PipelineConfig, CommandError> {
        let settings = self.get_settings()?;
        let output_root = match &settings.output_folder {
            Some(text) => {
                let path = parse_bridge_path(text)?;
                if require_output {
                    let (view, system_text) = self.folder_check(&path, false);
                    if !view.ok {
                        let reason = view.reason.expect("a failed check carries its reason");
                        return Err(CommandError::folder_refusal(
                            reason.error_code(),
                            view.message,
                            &system_text,
                        ));
                    }
                }
                path
            }
            None => {
                if require_output {
                    return Err(CommandError::new(
                        ErrorCode::OutputFolderInvalid,
                        "no output folder is saved in the settings",
                    ));
                }
                self.exe_dir.clone()
            }
        };
        let format = settings.output_format.as_core();
        let bitrate = match settings.output_format {
            OutputFormatView::Flac | OutputFormatView::Wav => None,
            OutputFormatView::Mp3 => Some(
                melomae_core::encode::Bitrate::from_kbps(settings.mp3_bitrate)
                    .expect("a stored MP3 bitrate is validated"),
            ),
            OutputFormatView::Ogg => Some(
                melomae_core::encode::Bitrate::from_kbps(settings.ogg_bitrate)
                    .expect("a stored Ogg bitrate is validated"),
            ),
            OutputFormatView::Opus => Some(
                melomae_core::encode::Bitrate::from_kbps(settings.opus_bitrate)
                    .expect("a stored Opus bitrate is validated"),
            ),
        };
        let device = match settings.device {
            DeviceSetting::Cpu => Device::Cpu,
            DeviceSetting::Gpu => Device::Gpu,
            DeviceSetting::Auto => Device::Auto,
        };
        Ok(PipelineConfig {
            output_root,
            format,
            bitrate,
            device,
            chunk_seconds: self.chunk_seconds_override(),
        })
    }

    /// Plan a batch with no job row written. Folder rule errors from
    /// `validate_roots` and the plan come back in `errors`.
    pub fn preview_batch(
        &self,
        items: &[BatchItemInput],
    ) -> Result<BatchPreviewView, CommandError> {
        require_batch_items(items)?;
        let mut errors: Vec<CommandError> = Vec::new();
        let (prepared_all, missing_errors) = match self.prepare_batch_items(items) {
            Ok(pair) => pair,
            Err(error) => {
                errors.push(error);
                (Vec::new(), Vec::new())
            }
        };
        errors.extend(missing_errors);
        let prepared: Vec<PipelineItem> = prepared_all
            .into_iter()
            .filter(|item| item.input_path.is_file())
            .collect();
        let settings = self.get_settings()?;
        let Some(output_text) = settings.output_folder.clone() else {
            errors.push(CommandError::new(
                ErrorCode::OutputFolderInvalid,
                "no output folder is saved in the settings",
            ));
            return Ok(BatchPreviewView {
                planned: Vec::new(),
                errors,
            });
        };
        let output_root = parse_bridge_path(&output_text)?;
        if prepared.is_empty() {
            return Ok(BatchPreviewView {
                planned: Vec::new(),
                errors,
            });
        }
        let mut roots: Vec<PathBuf> = Vec::new();
        for item in &prepared {
            if !roots.contains(&item.input_root) {
                roots.push(item.input_root.clone());
            }
        }
        let mut root_errors: Vec<CommandError> = Vec::new();
        for root in &roots {
            if let Err(error) = validate_roots(root, &output_root) {
                root_errors.push(CommandError::from_pipeline(error));
            }
        }
        if !root_errors.is_empty() {
            errors.extend(root_errors);
            return Ok(BatchPreviewView {
                planned: Vec::new(),
                errors,
            });
        }
        let format = settings.output_format.as_core();
        match plan_batch(&prepared, &output_root, format) {
            Ok(planned) => Ok(BatchPreviewView {
                planned: prepared
                    .iter()
                    .zip(planned.iter())
                    .map(|(item, output)| PlannedView {
                        input_path: display_path(&item.input_path),
                        output_path: display_path(output),
                    })
                    .collect(),
                errors,
            }),
            Err(error) => {
                errors.push(CommandError::from_pipeline(error));
                Ok(BatchPreviewView {
                    planned: Vec::new(),
                    errors,
                })
            }
        }
    }

    fn check_batch_files(&self) -> Result<(), CommandError> {
        let model = self.resolve_model_path();
        if !model.is_file() {
            return Err(CommandError::new(
                ErrorCode::ModelMissing,
                format!("model file does not exist: {}", model.display()),
            ));
        }
        let runtime = self.batch_runtime_path();
        if !runtime.is_file() {
            return Err(CommandError::new(
                ErrorCode::RuntimeMissing,
                format!("runtime library does not exist: {}", runtime.display()),
            ));
        }
        self.ensure_system_runtime()?;
        Ok(())
    }

    fn production_opener(&self) -> Arc<dyn BackendOpener + Send + Sync> {
        Arc::new(OnnxOpener::new(
            self.batch_runtime_path(),
            self.resolve_model_path(),
        ))
    }

    fn clear_batch_slot(&self, attempt_id: i64) {
        {
            let mut slot = self.batch_slot.lock().unwrap_or_else(|p| p.into_inner());
            if slot
                .as_ref()
                .is_some_and(|run| run.attempt_id == attempt_id)
            {
                *slot = None;
            }
        }
        self.release_run(attempt_id);
    }

    fn start_batch_inner(
        self: &Arc<Self>,
        items: Vec<BatchItemInput>,
        opener: Arc<dyn BackendOpener + Send + Sync>,
        sink: Arc<dyn EventSink>,
        resume: bool,
        retry: Option<i64>,
    ) -> Result<i64, CommandError> {
        if !resume && retry.is_none() {
            require_batch_items(&items)?;
        }
        let attempt_id = self.mint_attempt();
        // Every folder check runs before the claim. A slow drive
        // then holds no run claim, so a scan, a benchmark, and a
        // GPU setup can still start while the check runs. Two
        // presses in the same moment both check. One claims after
        // its check. The other gets the running answer from the
        // claim, which names the run that holds it. A batch that
        // starts and finishes during one press's check changes
        // the waiting set. The claim loop below re-reads the set
        // under the claim (store reads only, no probe) and checks
        // again outside the claim when the roots changed.
        let require_output = !resume && retry.is_none();
        let config = self.pipeline_config(require_output)?;
        let mut waiting: Vec<Job> = Vec::new();
        if resume || retry.is_some() {
            waiting = self.waiting_snapshot(resume, retry)?;
            self.check_waiting_output_roots(&waiting)?;
        }
        // The guard releases the claim on every path out of this
        // function until the worker takes the run at the spawn.
        let mut claim_guard = Some(self.claim_run_guarded(attempt_id, ClaimKind::Batch)?);
        loop {
            if !(resume || retry.is_some()) {
                break;
            }
            let checked = self.waiting_snapshot(resume, retry).and_then(|fresh| {
                let fresh_roots = self.waiting_roots(&fresh)?;
                let known_roots = self.waiting_roots(&waiting)?;
                let covered = fresh_roots.iter().all(|root| known_roots.contains(root));
                Ok((fresh, covered))
            });
            match checked {
                Ok((_, true)) => {
                    break;
                }
                Ok((fresh, false)) => {
                    waiting = fresh;
                    drop(claim_guard.take());
                    self.check_waiting_output_roots(&waiting)?;
                    claim_guard = Some(self.claim_run_guarded(attempt_id, ClaimKind::Batch)?);
                }
                Err(error) => {
                    return Err(error);
                }
            }
        }
        {
            let slot = self.batch_slot.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(running) = slot.as_ref() {
                let holder = running.attempt_id;
                drop(slot);
                return Err(CommandError::new(
                    ErrorCode::BatchAlreadyRunning,
                    format!("batch attempt {holder} is running"),
                ));
            }
        }
        // Item preparation reads the store under the claim. It
        // probes no folder. The claim refusal therefore still
        // names its holder ahead of a preparation refusal.
        let kind = if resume {
            BatchKind::Resume
        } else if let Some(old_id) = retry {
            BatchKind::Retry(old_id)
        } else {
            match self.prepare_batch_items(&items) {
                Ok((prepared, _missing)) => BatchKind::Start(prepared),
                Err(error) => {
                    return Err(error);
                }
            }
        };
        let hub = Arc::new(EventHub::new(attempt_id, RunKind::Batch));
        hub.add_sink(sink);
        let handle = BatchHandle::new();
        {
            let mut slot = self.batch_slot.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(running) = slot.as_ref() {
                let holder = running.attempt_id;
                drop(slot);
                return Err(CommandError::new(
                    ErrorCode::BatchAlreadyRunning,
                    format!("batch attempt {holder} is running"),
                ));
            }
            *slot = Some(RunningBatch {
                hub: hub.clone(),
                handle: handle.clone(),
                attempt_id,
            });
        }
        *self
            .last_batch_hub
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some((attempt_id, hub.clone()));
        let service = self.clone();
        let hub_worker = hub.clone();
        if let Err(error) = spawn_named("melomae-batch", RunKind::Batch, move || {
            run_batch_worker(
                service, hub_worker, handle, kind, config, opener, attempt_id,
            );
        }) {
            self.clear_batch_slot(attempt_id);
            return Err(error);
        }
        if let Some(guard) = claim_guard.as_mut() {
            guard.disarm();
        }
        Ok(attempt_id)
    }

    fn pending_needs_restore(&self) -> Result<bool, CommandError> {
        let jobs = self.store_read_retry(|store| store.jobs())?;
        Ok(jobs
            .iter()
            .any(|job| job.state == JobState::Queued && job.restore_enabled))
    }

    /// The retry gate. The job must be failed or cancelled and must
    /// hold an output path. Returns whether the retried job restores.
    /// The worker repeats the check as a backstop.
    fn check_retryable(&self, job_id: i64) -> Result<bool, CommandError> {
        let job = self.store_read_retry(|store| store.job(job_id))?;
        if !matches!(job.state, JobState::Failed | JobState::Cancelled) {
            return Err(CommandError::from_pipeline(
                melomae_core::pipeline::PipelineError::JobNotRetryable {
                    job_id,
                    state: job.state,
                },
            ));
        }
        if job.output_path.is_none() {
            return Err(CommandError::new(
                ErrorCode::JobNoOutput,
                format!("job {job_id} has no output path to retry"),
            ));
        }
        Ok(job.restore_enabled)
    }

    /// Start a batch with the production opener. The model and runtime
    /// files must exist before any restoring worker starts. A batch in
    /// which every job only re-encodes needs neither file.
    pub fn start_batch(
        self: &Arc<Self>,
        items: Vec<BatchItemInput>,
        sink: Arc<dyn EventSink>,
    ) -> Result<BatchAck, CommandError> {
        let opener = if items.iter().any(|item| item.restore_enabled) {
            self.check_batch_files()?;
            self.restore_opener()?
        } else {
            self.production_opener()
        };
        let attempt_id = self.start_batch_inner(items, opener, sink, false, None)?;
        Ok(BatchAck { attempt_id })
    }

    /// Start a batch with a caller opener. Tests pass fake backends here.
    pub fn start_batch_with_opener(
        self: &Arc<Self>,
        items: Vec<BatchItemInput>,
        opener: Arc<dyn BackendOpener + Send + Sync>,
        sink: Arc<dyn EventSink>,
    ) -> Result<BatchAck, CommandError> {
        let attempt_id = self.start_batch_inner(items, opener, sink, false, None)?;
        Ok(BatchAck { attempt_id })
    }

    /// Resume the pending (queued) jobs on their existing rows.
    pub fn resume_batch(
        self: &Arc<Self>,
        sink: Arc<dyn EventSink>,
    ) -> Result<BatchAck, CommandError> {
        let opener = if self.pending_needs_restore()? {
            self.check_batch_files()?;
            self.restore_opener()?
        } else {
            self.production_opener()
        };
        let attempt_id = self.start_batch_inner(Vec::new(), opener, sink, true, None)?;
        Ok(BatchAck { attempt_id })
    }

    /// Resume the pending jobs with a caller opener. Tests use this seam.
    pub fn resume_batch_with_opener(
        self: &Arc<Self>,
        opener: Arc<dyn BackendOpener + Send + Sync>,
        sink: Arc<dyn EventSink>,
    ) -> Result<BatchAck, CommandError> {
        let attempt_id = self.start_batch_inner(Vec::new(), opener, sink, true, None)?;
        Ok(BatchAck { attempt_id })
    }

    /// Retry one failed or cancelled job as a new job row.
    pub fn retry_job(
        self: &Arc<Self>,
        job_id: i64,
        sink: Arc<dyn EventSink>,
    ) -> Result<RetryAck, CommandError> {
        let opener = if self.check_retryable(job_id)? {
            self.check_batch_files()?;
            self.restore_opener()?
        } else {
            self.production_opener()
        };
        let attempt_id = self.start_batch_inner(Vec::new(), opener, sink, false, Some(job_id))?;
        Ok(RetryAck {
            attempt_id,
            old_job_id: job_id,
        })
    }

    /// Retry one job with a caller opener. Tests use this seam.
    pub fn retry_job_with_opener(
        self: &Arc<Self>,
        job_id: i64,
        opener: Arc<dyn BackendOpener + Send + Sync>,
        sink: Arc<dyn EventSink>,
    ) -> Result<RetryAck, CommandError> {
        let _ = self.check_retryable(job_id)?;
        let attempt_id = self.start_batch_inner(Vec::new(), opener, sink, false, Some(job_id))?;
        Ok(RetryAck {
            attempt_id,
            old_job_id: job_id,
        })
    }

    /// Cancel one job. A queued job, in or outside the running batch,
    /// ends cancelled at once through the claim; its resume file goes
    /// with the claim. A running job of the running batch stops between
    /// chunks instead. A job in any other state keeps its state.
    pub fn cancel_job(&self, job_id: i64) -> Result<(), CommandError> {
        self.store_read_retry(|store| store.job(job_id).map(|_| ()))?;
        for _ in 0..8 {
            let running = {
                let slot = self.batch_slot.lock().unwrap_or_else(|p| p.into_inner());
                slot.as_ref()
                    .map(|running| (running.handle.clone(), running.hub.clone()))
            };
            let hub = running.as_ref().map(|(_, hub)| hub.as_ref());
            let mut handled = false;
            if let Some((handle, _)) = running.as_ref() {
                if handle.cancel_job(job_id) {
                    handled = true;
                }
            }
            if self.finish_queued_cancelled(hub, job_id)? {
                handled = true;
            }
            if handled {
                return Ok(());
            }
            // The row may have moved between the slot read and the claim.
            // Retry while it waits or works in a batch that just started.
            let job = self.store_read_retry(|store| store.job(job_id))?;
            match job.state {
                JobState::Queued
                | JobState::Restoring
                | JobState::Encoding
                | JobState::Tagging => {
                    std::thread::yield_now();
                }
                _ => break,
            }
        }
        Err(CommandError::new(
            ErrorCode::JobNotRunning,
            format!("job {job_id} is not running in the current batch"),
        ))
    }

    /// Cancel every waiting row in the store, in and outside the running
    /// batch, and every running job of the current batch. Waiting jobs
    /// end cancelled at once, as in `cancel_job`. The running job stops
    /// between chunks.
    pub fn cancel_batch(&self) -> Result<(), CommandError> {
        let running = {
            let slot = self.batch_slot.lock().unwrap_or_else(|p| p.into_inner());
            slot.as_ref()
                .map(|running| (running.handle.clone(), running.hub.clone()))
        };
        let hub = running.as_ref().map(|(_, hub)| hub.clone());
        if let Some((handle, _)) = running.as_ref() {
            handle.cancel_all();
        }
        let queued_ids: Vec<i64> = self.store_read_retry(|store| {
            Ok(store
                .jobs()?
                .into_iter()
                .filter(|job| job.state == JobState::Queued)
                .map(|job| job.id)
                .collect())
        })?;
        for job_id in queued_ids {
            self.finish_queued_cancelled(hub.as_deref(), job_id)?;
        }
        if let Some((handle, _)) = running.as_ref() {
            for job_id in handle.registered_jobs() {
                self.finish_queued_cancelled(hub.as_deref(), job_id)?;
            }
        }
        Ok(())
    }

    /// The claim for a waiting job. One conditional store write ends a
    /// queued job cancelled. Its resume file from an earlier stop goes
    /// with the claim. When a batch hub is given, the hub emits its one
    /// cancelled event, in the same shape the run loop emits for a job it
    /// ends itself. A job in any other state keeps its loop ending, and
    /// this helper emits nothing for it.
    fn finish_queued_cancelled(
        &self,
        hub: Option<&EventHub>,
        job_id: i64,
    ) -> Result<bool, CommandError> {
        let claimed = self.store_retry(|store| store.finish_cancelled_if_queued(job_id))?;
        if claimed {
            let _ = std::fs::remove_file(resume_file_for_db(&self.db_path, job_id));
            if let Some(hub) = hub {
                hub.emit(
                    Some(job_id),
                    EventStage::Cancelled,
                    BridgeEventPayload::BatchProgress {
                        event: PipelineEventView {
                            job_id,
                            stage: EventStage::Cancelled,
                            chunk: None,
                            chunks: None,
                            channel: None,
                            channels: None,
                            eta_seconds: None,
                            message: None,
                            device: None,
                        },
                    },
                );
            }
        }
        Ok(claimed)
    }

    /// Show the output file of one job in the file manager. The page
    /// sends only the job ID. The stored output path is the only path
    /// used. The file must exist.
    pub fn reveal_job_output(&self, job_id: i64) -> Result<(), CommandError> {
        let job = self.store_read_retry(|store| store.job(job_id))?;
        let output = job.output_path.ok_or_else(|| {
            CommandError::new(
                ErrorCode::JobNoOutput,
                format!("job {job_id} has no output path"),
            )
        })?;
        let path = PathBuf::from(&output);
        if !path.is_file() {
            return Err(CommandError::new(
                ErrorCode::JobOutputGone,
                format!("output file is gone: {output}"),
            ));
        }
        let opener = self
            .reveal_opener
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        opener(&path)
    }

    /// Attach a new sink to the running batch and replay its latest
    /// events. Between the slot clear and the terminal event, and after
    /// the run ends, attach falls back to the last batch hub.
    pub fn attach_batch(&self, sink: Arc<dyn EventSink>) -> Result<Option<i64>, CommandError> {
        let running = {
            let slot = self.batch_slot.lock().unwrap_or_else(|p| p.into_inner());
            slot.as_ref().map(|run| (run.attempt_id, run.hub.clone()))
        };
        let (attempt_id, hub) = match running {
            Some(found) => found,
            None => {
                let last = self
                    .last_batch_hub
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
}

fn run_batch_worker(
    service: Arc<BridgeService>,
    hub: Arc<EventHub>,
    handle: BatchHandle,
    kind: BatchKind,
    config: PipelineConfig,
    opener: Arc<dyn BackendOpener + Send + Sync>,
    attempt_id: i64,
) {
    let service_in = service.clone();
    let hub_in = hub.clone();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let store = Store::open(&service_in.db_path).map_err(CommandError::from_store)?;
        service_in.recover_with(&store, true)?;
        let hub = hub_in.clone();
        let mut events = |event: PipelineEvent| {
            let stage = stage_view(event.stage);
            hub.emit(
                Some(event.job_id),
                stage,
                BridgeEventPayload::BatchProgress {
                    event: pipeline_event_view(event),
                },
            );
        };
        let result = match kind {
            BatchKind::Start(items) => run_batch(
                &store,
                &config,
                &items,
                opener.as_ref(),
                &handle,
                &mut events,
            ),
            BatchKind::Resume => {
                run_pending_jobs(&store, &config, opener.as_ref(), &handle, &mut events)
            }
            BatchKind::Retry(old_id) => retry_failed_job(
                &store,
                &config,
                old_id,
                opener.as_ref(),
                &handle,
                &mut events,
            )
            .map(|one| BatchReport {
                outcomes: vec![one],
                store_failure: None,
            }),
        };
        result.map_err(CommandError::from_pipeline)
    }));
    let (stage, payload) = match outcome {
        Ok(Ok(report)) => (
            EventStage::Finished,
            BridgeEventPayload::BatchFinished {
                report: batch_report_view(report),
            },
        ),
        Ok(Err(error)) => (EventStage::Failed, BridgeEventPayload::Failed { error }),
        Err(panic) => {
            service.recovery_gate.mark_stale();
            (
                EventStage::Failed,
                BridgeEventPayload::Failed {
                    error: worker_failed_error(panic, RunKind::Batch),
                },
            )
        }
    };
    service.clear_batch_slot(attempt_id);
    hub.emit(None, stage, payload);
}
