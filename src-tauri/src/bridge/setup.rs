//! First-run setup state, speed benchmark, and fixed links (ticket 25, lane BM).

use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use super::types::{
    BenchmarkStage, BenchmarkView, CommandError, ErrorCode, LinkId, SetupStep, SetupView,
};

/// A backend opener for the speed benchmark.
pub trait LinkOpener: Send + Sync {
    /// Open a URL in the default browser.
    fn open_url(&self, url: &str) -> Result<(), String>;
    /// Open a file or folder with the default handler.
    fn open_path(&self, path: &Path) -> Result<(), String>;
}

/// The running benchmark slot: its cancel flag.
pub struct RunningBenchmark {
    pub(crate) cancel: Arc<AtomicBool>,
}

impl super::BridgeService {
    /// Whether a benchmark currently holds the model.
    pub(crate) fn benchmark_running(&self) -> bool {
        self.benchmark_slot
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_some()
    }

    /// Read the stored setup state.
    pub fn get_setup(&self) -> Result<SetupView, CommandError> {
        Err(CommandError::new(
            ErrorCode::Internal,
            "setup commands are not implemented yet",
        ))
    }

    /// Store one completed setup step.
    pub fn complete_setup_step(&self, _step: SetupStep) -> Result<SetupView, CommandError> {
        Err(CommandError::new(
            ErrorCode::Internal,
            "setup commands are not implemented yet",
        ))
    }

    /// Run the speed benchmark and send each stage to the callback.
    pub fn run_benchmark(
        &self,
        _on_stage: Arc<dyn Fn(BenchmarkStage) + Send + Sync>,
    ) -> Result<BenchmarkView, CommandError> {
        Err(CommandError::new(
            ErrorCode::Internal,
            "setup commands are not implemented yet",
        ))
    }

    /// Cancel the running benchmark.
    pub fn cancel_benchmark(&self) -> Result<(), CommandError> {
        Ok(())
    }

    /// Open one fixed link or notice file.
    pub fn open_link(&self, _link: LinkId) -> Result<(), CommandError> {
        Err(CommandError::new(
            ErrorCode::LinkUnavailable,
            "setup links are not implemented yet",
        ))
    }

    /// Open one NVIDIA agreement link.
    pub fn open_cuda_agreement(&self, _index: usize) -> Result<(), CommandError> {
        Err(CommandError::new(
            ErrorCode::LinkUnavailable,
            "setup links are not implemented yet",
        ))
    }

    /// Open the licenses folder of the installed CUDA library set.
    pub fn open_cuda_licenses(&self) -> Result<(), CommandError> {
        Err(CommandError::new(
            ErrorCode::LinkUnavailable,
            "setup links are not implemented yet",
        ))
    }
}
