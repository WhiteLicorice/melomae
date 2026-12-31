//! CUDA setup state, download worker, and download commands (ticket 18).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use melomae_core::cuda_download::{
    agreements as cuda_agreements, consent_from_store, default_plan, ensure_cuda_libraries,
    free_space, record_consent, CudaConsent, CudaDevice, CudaDownloadError, CudaProbe,
    DownloadProgress, EnsureOutcome, NvidiaSmiProbe, ProgressStage, UseCpuReason,
};
use melomae_core::store::Store;

use super::hub::EventHub;
use super::types::{
    BridgeEventPayload, CommandError, ConsentView, CudaAck, CudaAgreementView, CudaView,
    OtherComponentView,
    DownloadProgressView, DownloadStageView, EnsureKindView, EnsureOutcomeView, ErrorCode,
    EventStage, RunKind, UseCpuReasonView,
};
use super::{
    display_path, runtime_library_name, spawn_named, worker_failed_error, BridgeService, ClaimKind,
    EventSink,
    RunningCuda,
};

/// The plan archives that no agreement covers, named with publisher
/// and license. The name and version come from the plan component
/// text. The publisher and license map by component name.
fn other_components() -> Vec<OtherComponentView> {
    let covered: Vec<&str> = cuda_agreements()
        .iter()
        .map(|agreement| agreement.component)
        .collect();
    default_plan()
        .archives
        .iter()
        .filter(|archive| {
            let prefix = format!("{} (", archive.component);
            !covered
                .iter()
                .any(|entry| *entry == archive.component || entry.starts_with(&prefix))
        })
        .map(|archive| {
            let (name, version) = split_component_version(&archive.component);
            let (publisher, license) = match name.as_str() {
                "ONNX Runtime" => ("Microsoft", "MIT"),
                _ => ("", ""),
            };
            OtherComponentView {
                name,
                version,
                publisher: publisher.to_string(),
                license: license.to_string(),
            }
        })
        .collect()
}

/// Split a plan component text into its name and version tokens. The
/// version token starts with a digit and holds a dot. Text after the
/// version drops out of the name.
fn split_component_version(component: &str) -> (String, String) {
    let mut name: Vec<&str> = Vec::new();
    let mut version = String::new();
    for token in component.split_whitespace() {
        let is_version = version.is_empty()
            && token.chars().next().is_some_and(|c| c.is_ascii_digit())
            && token.contains('.');
        if is_version {
            version = token.to_string();
        } else if version.is_empty() {
            name.push(token);
        }
    }
    (name.join(" "), version)
}

fn download_progress_view(progress: DownloadProgress) -> DownloadProgressView {
    DownloadProgressView {
        stage: match progress.stage {
            ProgressStage::Downloading => DownloadStageView::Downloading,
            ProgressStage::Verifying => DownloadStageView::Verifying,
            ProgressStage::Extracting => DownloadStageView::Extracting,
        },
        archive_index: progress.archive_index,
        archive_count: progress.archive_count,
        bytes_done: progress.bytes_done,
        bytes_total: progress.bytes_total,
    }
}

fn ensure_outcome_view(outcome: &EnsureOutcome) -> EnsureOutcomeView {
    match outcome {
        EnsureOutcome::Ready { lib_dir } => EnsureOutcomeView {
            kind: EnsureKindView::Ready,
            lib_dir: Some(display_path(lib_dir)),
            reason: None,
        },
        EnsureOutcome::UseCpu { reason } => EnsureOutcomeView {
            kind: EnsureKindView::UseCpu,
            lib_dir: None,
            reason: Some(match reason {
                UseCpuReason::Declined => UseCpuReasonView::Declined,
                UseCpuReason::NoCudaDevice => UseCpuReasonView::NoCudaDevice,
                UseCpuReason::DriverTooOld { .. } => UseCpuReasonView::DriverTooOld,
                UseCpuReason::UnsupportedComputeCapability { .. } => {
                    UseCpuReasonView::UnsupportedComputeCapability
                }
            }),
        },
    }
}

fn cuda_error(error: CudaDownloadError) -> CommandError {
    match error {
        CudaDownloadError::ConsentRequired => {
            CommandError::new(ErrorCode::CudaConsentRequired, error.to_string())
        }
        CudaDownloadError::Cancelled => CommandError::new(ErrorCode::Cancelled, error.to_string()),
        CudaDownloadError::DownloadLocked => {
            CommandError::new(ErrorCode::CudaAlreadyRunning, error.to_string())
        }
        other => CommandError::new(ErrorCode::CudaFailed, other.to_string()),
    }
}

impl BridgeService {
    pub(crate) fn installed_cuda_lib_dir(&self) -> Option<PathBuf> {
        let lib_dir = self.cache_dir.join(default_plan().tag).join("lib");
        if lib_dir.join(runtime_library_name()).is_file() {
            Some(lib_dir)
        } else {
            None
        }
    }

    /// The CUDA consent, agreements, and installed state.
    pub fn get_cuda_state(&self) -> Result<CudaView, CommandError> {
        let consent = self.store_retry(consent_from_store)?;
        let lib_dir = self.installed_cuda_lib_dir();
        let installed = lib_dir.is_some();
        let download_bytes = if installed {
            0
        } else {
            default_plan()
                .archives
                .iter()
                .fold(0u64, |total, archive| total.saturating_add(archive.size))
        };
        Ok(CudaView {
            consent: match consent {
                CudaConsent::NotAsked => ConsentView::NotAsked,
                CudaConsent::Accepted => ConsentView::Accepted,
                CudaConsent::Declined => ConsentView::Declined,
            },
            agreements: cuda_agreements()
                .iter()
                .map(|agreement| CudaAgreementView {
                    component: agreement.component.to_string(),
                    agreement: agreement.agreement.to_string(),
                    url: agreement.url.to_string(),
                })
                .collect(),
            other_components: other_components(),
            installed,
            lib_dir: lib_dir.as_deref().map(display_path),
            download_bytes: Some(download_bytes),
            free_disk_bytes: free_space(&self.cache_dir),
        })
    }

    /// Record the consent choice. Decline means the CPU and no download.
    /// A decline also stops a running download at once.
    pub fn set_cuda_consent(&self, accepted: bool) -> Result<CudaView, CommandError> {
        let consent = if accepted {
            CudaConsent::Accepted
        } else {
            CudaConsent::Declined
        };
        self.store_retry(|store| record_consent(store, consent))?;
        if !accepted {
            let slot = self.cuda_slot.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(running) = slot.as_ref() {
                running.cancel.store(true, Ordering::SeqCst);
            }
        }
        self.get_cuda_state()
    }

    fn clear_cuda_slot(&self, attempt_id: i64) {
        {
            let mut slot = self.cuda_slot.lock().unwrap_or_else(|p| p.into_inner());
            if slot
                .as_ref()
                .is_some_and(|run| run.attempt_id == attempt_id)
            {
                *slot = None;
            }
        }
        self.release_run(attempt_id);
    }

    /// Start the CUDA download. No download starts before the stored
    /// acceptance. One download runs at a time.
    pub fn start_cuda_download(
        self: &Arc<Self>,
        sink: Arc<dyn EventSink>,
    ) -> Result<CudaAck, CommandError> {
        self.start_cuda_download_with_probe(sink, Arc::new(NvidiaSmiProbe))
    }

    /// Start the CUDA download with a caller probe. Tests pass a fake that
    /// finds no device, so no network runs.
    pub fn start_cuda_download_with_probe(
        self: &Arc<Self>,
        sink: Arc<dyn EventSink>,
        probe: Arc<dyn CudaProbe + Send + Sync>,
    ) -> Result<CudaAck, CommandError> {
        // The consent read and the slot take share one lock hold. A
        // decline that lands before this block is seen in the read. A
        // decline after it sets the cancel flag of the running slot.
        let (attempt_id, hub, cancel) = {
            let mut slot = self.cuda_slot.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(running) = slot.as_ref() {
                return Err(CommandError::new(
                    ErrorCode::CudaAlreadyRunning,
                    format!("cuda download attempt {} is running", running.attempt_id),
                ));
            }
            let consent = self.store_retry(consent_from_store)?;
            if consent != CudaConsent::Accepted {
                let word = match consent {
                    CudaConsent::NotAsked => "not_asked",
                    CudaConsent::Accepted => "accepted",
                    CudaConsent::Declined => "declined",
                };
                return Err(CommandError::new(
                    ErrorCode::CudaConsentRequired,
                    format!("stored consent is {word}"),
                ));
            }
            let attempt_id = self.mint_attempt();
            self.claim_run(attempt_id, ClaimKind::Cuda)?;
            let hub = Arc::new(EventHub::new(attempt_id, RunKind::Cuda));
            hub.add_sink(sink);
            let cancel = Arc::new(AtomicBool::new(false));
            *slot = Some(RunningCuda {
                hub: hub.clone(),
                cancel: cancel.clone(),
                attempt_id,
            });
            (attempt_id, hub, cancel)
        };
        *self.last_cuda_hub.lock().unwrap_or_else(|p| p.into_inner()) =
            Some((attempt_id, hub.clone()));
        let service = self.clone();
        let hub_worker = hub.clone();
        if let Err(error) = spawn_named("melomae-cuda", RunKind::Cuda, move || {
            run_cuda_worker(service, hub_worker, cancel, probe, attempt_id);
        }) {
            self.clear_cuda_slot(attempt_id);
            return Err(error);
        }
        Ok(CudaAck { attempt_id })
    }

    /// Cancel the running CUDA download.
    pub fn cancel_cuda_download(&self) -> Result<(), CommandError> {
        let slot = self.cuda_slot.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(running) = slot.as_ref() {
            running.cancel.store(true, Ordering::SeqCst);
        }
        Ok(())
    }

    /// Attach a new sink to the running download and replay its latest
    /// events. After the run ends, attach falls back to the last hub.
    pub fn attach_cuda_download(
        &self,
        sink: Arc<dyn EventSink>,
    ) -> Result<Option<i64>, CommandError> {
        let running = {
            let slot = self.cuda_slot.lock().unwrap_or_else(|p| p.into_inner());
            slot.as_ref().map(|run| (run.attempt_id, run.hub.clone()))
        };
        let (attempt_id, hub) = match running {
            Some(found) => found,
            None => {
                let last = self
                    .last_cuda_hub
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

/// True when the store now says declined. A decline also sets the
/// cancel flag, so a running download stops at its next check.
pub(crate) fn decline_sets_cancel(store: &Store, cancel: &AtomicBool) -> bool {
    let declined = matches!(consent_from_store(store), Ok(CudaConsent::Declined));
    if declined {
        cancel.store(true, Ordering::SeqCst);
    }
    declined
}

fn consent_declined_now(db_path: &Path) -> bool {
    match Store::open(db_path) {
        Ok(store) => matches!(consent_from_store(&store), Ok(CudaConsent::Declined)),
        Err(_) => false,
    }
}

/// A probe that re-reads the stored consent first. A decline that
/// landed during the probe answers no device and sets the cancel flag,
/// so no download request follows.
struct ConsentProbe {
    inner: Arc<dyn CudaProbe + Send + Sync>,
    db_path: PathBuf,
    cancel: Arc<AtomicBool>,
}

impl CudaProbe for ConsentProbe {
    fn probe(&self) -> Option<CudaDevice> {
        match Store::open(&self.db_path) {
            Ok(store) if decline_sets_cancel(&store, &self.cancel) => None,
            _ => self.inner.probe(),
        }
    }
}

/// The terminal event of a CUDA run. A stored decline wins over every
/// late result: the run ends as declined and nothing counts as ready.
pub(crate) fn cuda_final_outcome(
    declined_now: bool,
    result: Result<EnsureOutcome, CudaDownloadError>,
) -> (EventStage, BridgeEventPayload) {
    if declined_now {
        return (
            EventStage::Finished,
            BridgeEventPayload::CudaFinished {
                outcome: EnsureOutcomeView {
                    kind: EnsureKindView::UseCpu,
                    lib_dir: None,
                    reason: Some(UseCpuReasonView::Declined),
                },
            },
        );
    }
    match result {
        Ok(outcome) => (
            EventStage::Finished,
            BridgeEventPayload::CudaFinished {
                outcome: ensure_outcome_view(&outcome),
            },
        ),
        Err(error) => (
            EventStage::Failed,
            BridgeEventPayload::Failed {
                error: cuda_error(error),
            },
        ),
    }
}

fn run_cuda_worker(
    service: Arc<BridgeService>,
    hub: Arc<EventHub>,
    cancel: Arc<AtomicBool>,
    probe: Arc<dyn CudaProbe + Send + Sync>,
    attempt_id: i64,
) {
    let service_in = service.clone();
    let hub_in = hub.clone();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let hub = hub_in.clone();
        // The worker reads the stored consent on its own connection.
        // A read failure fails closed: nothing downloads.
        let consent_now = match Store::open(&service_in.db_path) {
            Ok(store) => consent_from_store(&store).unwrap_or(CudaConsent::Declined),
            Err(_) => CudaConsent::Declined,
        };
        let probe = ConsentProbe {
            inner: probe,
            db_path: service_in.db_path.clone(),
            cancel: cancel.clone(),
        };
        let check_store = Store::open(&service_in.db_path).ok();
        let mut last_check: Option<(DownloadStageView, usize)> = None;
        ensure_cuda_libraries(
            &service_in.cache_dir,
            consent_now,
            &probe,
            &cancel,
            &mut |progress| {
                let view = download_progress_view(progress);
                let key = (view.stage, view.archive_index);
                if last_check != Some(key) {
                    last_check = Some(key);
                    if let Some(store) = check_store.as_ref() {
                        decline_sets_cancel(store, &cancel);
                    }
                }
                hub.emit(
                    None,
                    EventStage::Downloading,
                    BridgeEventPayload::CudaProgress { progress: view },
                );
            },
        )
    }));
    let (stage, payload) = match outcome {
        Ok(result) => cuda_final_outcome(consent_declined_now(&service.db_path), result),
        Err(panic) => (
            EventStage::Failed,
            BridgeEventPayload::Failed {
                error: worker_failed_error(panic, RunKind::Cuda),
            },
        ),
    };
    service.clear_gpu_cache();
    service.clear_cuda_slot(attempt_id);
    hub.emit(None, stage, payload);
}
