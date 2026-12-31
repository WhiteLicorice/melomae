// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
//! The execution device of a restore, and the CPU fallback (SRS §6.3, §6.9, task 08).
//!
//! The device has three values: [`Device::Auto`], [`Device::Cpu`], and [`Device::Gpu`].
//! [`restore_on_device`] runs the job on the requested device. When the GPU provider fails
//! to start, fails during inference, runs out of memory, or returns a non-finite output,
//! it runs the job again on the CPU and reports the fallback to the caller, which tells
//! the user (SRS §6.3).

use std::sync::atomic::{AtomicBool, Ordering};

use super::{
    InferenceError, RestoreBackend, RestoreOutcome, RestoreProgress, RestoreSettings, ResumeParts,
};

/// The execution device of a restore (SRS §6.9).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Device {
    /// Choose the device automatically.
    Auto,
    /// Run on the CPU.
    Cpu,
    /// Run on the GPU.
    Gpu,
}

impl Device {
    /// The lower-case name for a message.
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Cpu => "cpu",
            Self::Gpu => "gpu",
        }
    }
}

impl std::fmt::Display for Device {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

/// Builds restore backends for a device, and reports whether a GPU can start.
///
/// The pipeline calls [`open`](BackendOpener::open) with [`Device::Cpu`] or
/// [`Device::Gpu`], never with [`Device::Auto`]. [`gpu_available`](BackendOpener::gpu_available)
/// lets [`restore_on_device`] decide whether `Auto` should try the GPU. It must be
/// safe to call before the first open.
pub trait BackendOpener {
    /// Whether a GPU execution provider can start on this machine.
    fn gpu_available(&self) -> bool;
    /// Open the backend for a device.
    ///
    /// It returns [`InferenceError::ProviderStart`] when the GPU provider is not
    /// present or fails to start, so the caller can fall back to the CPU.
    fn open(&self, device: Device) -> Result<Box<dyn RestoreBackend>, InferenceError>;
    /// The free VRAM of the GPU execution device, in bytes, or `None` when it
    /// cannot be read through this opener.
    ///
    /// The pipeline GPU chunk chooser reads it through the opener it was
    /// given, so an opener that wraps another one must pass the value on. A
    /// caching wrapper returns the figure it read right before the session
    /// opened, for every file of that session. The
    /// default is `None`. The chooser then uses its fixed conservative chunk.
    fn gpu_vram_bytes(&self) -> Option<u64> {
        None
    }
    /// The model side parts of a resume key (ticket 71): the model hash, the ONNX
    /// Runtime version, and the execution provider options word. The default holds
    /// empty strings, so a fake opener stores chunks under empty model parts. The
    /// production opener fills every field. A wrapper opener must pass the value on,
    /// as it does for [`gpu_vram_bytes`](BackendOpener::gpu_vram_bytes).
    fn resume_parts(&self) -> ResumeParts {
        ResumeParts::default()
    }
}

/// Why a GPU restore fell back to the CPU (SRS §6.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fallback {
    /// The device the caller requested.
    pub requested: Device,
    /// The reason the GPU path was abandoned.
    pub reason: InferenceError,
}

/// The device that ran a restore, and any fallback (SRS §6.3, §6.9).
#[derive(Debug, Clone, PartialEq)]
pub struct DeviceReport {
    /// The restore result.
    pub outcome: RestoreOutcome,
    /// The device that ran the restore.
    pub device: Device,
    /// The fallback, when the GPU path was abandoned.
    pub fallback: Option<Fallback>,
}

/// Run a restore on the requested device, with a CPU fallback (SRS §6.3).
///
/// The function tries the GPU first for [`Device::Gpu`], and for
/// [`Device::Auto`] only when [`BackendOpener::gpu_available`] is true. When the
/// GPU path fails to start, fails during inference, runs out of memory,
/// returns a non-finite output, or refuses at the settings stage for host
/// memory, the function runs the job again on the CPU,
/// reports the fallback to `on_fallback`, and returns a [`DeviceReport`]
/// whose `device` is [`Device::Cpu`]. The GPU backend drops before the CPU
/// settings are chosen, so the CPU chooser reads the memory the GPU session
/// freed. A cancel that lands during a run stays a cancel: the function
/// never falls back after a cancel, and a run error that races a cancel
/// returns [`RestoreOutcome::Cancelled`]. Every other error is returned
/// unchanged, and the CPU does not run. The CPU runs at most once. When the
/// CPU retry also fails, the function returns
/// [`BothFailed`](InferenceError::BothFailed), which names the GPU reason
/// and the CPU reason with both kinds readable.
///
/// `settings_for` chooses the settings for the device that will run, so a GPU
/// run can use a GPU-sized chunk and a fallback can use a CPU-sized chunk. It is
/// called at most once per attempt.
pub fn restore_on_device(
    opener: &dyn BackendOpener,
    requested: Device,
    channels: &[Vec<f32>],
    settings_for: &dyn Fn(Device) -> Result<RestoreSettings, InferenceError>,
    progress: &mut dyn FnMut(RestoreProgress),
    on_fallback: &mut dyn FnMut(&Fallback),
    cancel: &AtomicBool,
) -> Result<DeviceReport, InferenceError> {
    restore_on_device_with_resume(
        opener,
        requested,
        channels,
        settings_for,
        progress,
        on_fallback,
        cancel,
        None,
    )
}

/// Run a restore on the requested device, with an optional chunk store (ticket 71).
///
/// The body follows [`restore_on_device`]. The attempt device stamps itself into the
/// resume context, so a GPU attempt and its CPU fallback never share stored chunks.
/// A fallback therefore starts the file again, as ticket 71 scope 5 requires.
#[allow(clippy::too_many_arguments)]
pub fn restore_on_device_with_resume(
    opener: &dyn BackendOpener,
    requested: Device,
    channels: &[Vec<f32>],
    settings_for: &dyn Fn(Device) -> Result<RestoreSettings, InferenceError>,
    progress: &mut dyn FnMut(RestoreProgress),
    on_fallback: &mut dyn FnMut(&Fallback),
    cancel: &AtomicBool,
    resume: Option<&super::ResumeRequest>,
) -> Result<DeviceReport, InferenceError> {
    let attempt_gpu = match requested {
        Device::Cpu => false,
        Device::Gpu => true,
        Device::Auto => opener.gpu_available(),
    };
    if attempt_gpu {
        match run_on_device(
            opener,
            Device::Gpu,
            channels,
            settings_for,
            progress,
            cancel,
            resume,
        ) {
            Ok(outcome) => {
                return Ok(DeviceReport {
                    outcome,
                    device: Device::Gpu,
                    fallback: None,
                })
            }
            Err(_reason) if cancel.load(Ordering::Relaxed) => {
                return Ok(DeviceReport {
                    outcome: RestoreOutcome::Cancelled,
                    device: Device::Gpu,
                    fallback: None,
                });
            }
            Err(reason) if reason.falls_back_to_cpu() => {
                let fallback = Fallback { requested, reason };
                on_fallback(&fallback);
                let outcome = match run_on_device(
                    opener,
                    Device::Cpu,
                    channels,
                    settings_for,
                    progress,
                    cancel,
                    resume,
                ) {
                    Ok(outcome) => outcome,
                    Err(_error) if cancel.load(Ordering::Relaxed) => RestoreOutcome::Cancelled,
                    Err(error) => {
                        return Err(InferenceError::BothFailed {
                            gpu: Box::new(fallback.reason.clone()),
                            cpu: Box::new(error),
                        });
                    }
                };
                return Ok(DeviceReport {
                    outcome,
                    device: Device::Cpu,
                    fallback: Some(fallback),
                });
            }
            Err(error) => return Err(error),
        }
    }
    let outcome = match run_on_device(
        opener,
        Device::Cpu,
        channels,
        settings_for,
        progress,
        cancel,
        resume,
    ) {
        Ok(outcome) => outcome,
        Err(_error) if cancel.load(Ordering::Relaxed) => RestoreOutcome::Cancelled,
        Err(error) => return Err(error),
    };
    Ok(DeviceReport {
        outcome,
        device: Device::Cpu,
        fallback: None,
    })
}

/// Open a device's backend, choose its settings, and run the restore.
fn run_on_device(
    opener: &dyn BackendOpener,
    device: Device,
    channels: &[Vec<f32>],
    settings_for: &dyn Fn(Device) -> Result<RestoreSettings, InferenceError>,
    progress: &mut dyn FnMut(RestoreProgress),
    cancel: &AtomicBool,
    resume: Option<&super::ResumeRequest>,
) -> Result<RestoreOutcome, InferenceError> {
    let backend = opener.open(device)?;
    let settings = settings_for(device)?;
    let context = resume.map(|request| super::ResumeContext::from_request(request, device));
    backend.restore_with_resume(channels, &settings, progress, cancel, context.as_ref())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inference::{
        restore_on_device, InferenceError, RestoreOutcome, RestoreProgress, RestoreSettings,
    };
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Mutex};

    /// A backend that returns a fixed sample value, so a test can tell which backend ran.
    struct MarkerBackend {
        marker: f32,
        run_error: Option<InferenceError>,
        progress: Vec<RestoreProgress>,
        cancel_on_run: Option<Arc<AtomicBool>>,
        dropped: Option<Arc<AtomicBool>>,
    }

    impl Drop for MarkerBackend {
        fn drop(&mut self) {
            if let Some(dropped) = &self.dropped {
                dropped.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        }
    }

    impl RestoreBackend for MarkerBackend {
        fn restore(
            &self,
            channels: &[Vec<f32>],
            _settings: &RestoreSettings,
            progress: &mut dyn FnMut(RestoreProgress),
            _cancel: &AtomicBool,
        ) -> Result<RestoreOutcome, InferenceError> {
            for report in &self.progress {
                progress(*report);
            }
            if let Some(cancel) = &self.cancel_on_run {
                cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            if let Some(error) = &self.run_error {
                return Err(error.clone());
            }
            Ok(RestoreOutcome::Complete(
                channels
                    .iter()
                    .map(|channel| vec![self.marker; channel.len()])
                    .collect(),
            ))
        }
    }

    /// An opener a test drives. It records every device it is asked to open.
    struct FakeOpener {
        gpu_available: bool,
        cpu_open: Result<f32, InferenceError>,
        gpu_open: Result<f32, InferenceError>,
        gpu_run_error: Option<InferenceError>,
        cpu_run_error: Option<InferenceError>,
        gpu_progress: Vec<RestoreProgress>,
        cpu_progress: Vec<RestoreProgress>,
        gpu_cancel_on_run: Option<Arc<AtomicBool>>,
        cpu_cancel_on_run: Option<Arc<AtomicBool>>,
        gpu_dropped: Option<Arc<AtomicBool>>,
        opened: Mutex<Vec<Device>>,
    }

    impl FakeOpener {
        fn new(gpu_available: bool) -> Self {
            Self {
                gpu_available,
                cpu_open: Ok(0.0),
                gpu_open: Ok(1.0),
                gpu_run_error: None,
                cpu_run_error: None,
                gpu_progress: Vec::new(),
                cpu_progress: Vec::new(),
                gpu_cancel_on_run: None,
                cpu_cancel_on_run: None,
                gpu_dropped: None,
                opened: Mutex::new(Vec::new()),
            }
        }

        fn opened(&self) -> Vec<Device> {
            self.opened.lock().expect("the opened list").clone()
        }
    }

    impl BackendOpener for FakeOpener {
        fn gpu_available(&self) -> bool {
            self.gpu_available
        }

        fn open(&self, device: Device) -> Result<Box<dyn RestoreBackend>, InferenceError> {
            self.opened.lock().expect("the opened list").push(device);
            let result = match device {
                Device::Auto => unreachable!("the opener is never asked to open Auto"),
                Device::Cpu => self.cpu_open.clone(),
                Device::Gpu => self.gpu_open.clone(),
            };
            match result {
                Ok(marker) => {
                    let (run_error, progress, cancel_on_run, dropped) = match device {
                        Device::Cpu => (
                            self.cpu_run_error.clone(),
                            self.cpu_progress.clone(),
                            self.cpu_cancel_on_run.clone(),
                            None,
                        ),
                        Device::Gpu => (
                            self.gpu_run_error.clone(),
                            self.gpu_progress.clone(),
                            self.gpu_cancel_on_run.clone(),
                            self.gpu_dropped.clone(),
                        ),
                        Device::Auto => (None, Vec::new(), None, None),
                    };
                    Ok(Box::new(MarkerBackend {
                        marker,
                        run_error,
                        progress,
                        cancel_on_run,
                        dropped,
                    }))
                }
                Err(error) => Err(error),
            }
        }
    }

    /// A settings chooser that records the device and returns a distinguishable chunk.
    fn recording_settings(
        seen: &Mutex<Vec<Device>>,
    ) -> impl Fn(Device) -> Result<RestoreSettings, InferenceError> + '_ {
        |device| {
            seen.lock().expect("the seen list").push(device);
            Ok(RestoreSettings {
                chunk_seconds: Some(match device {
                    Device::Gpu => 5.0,
                    _ => 20.0,
                }),
                overlap_seconds: 1.0,
                chunk_pad_seconds: 1.0,
            })
        }
    }

    /// The restored marker value of a report.
    fn marker(report: &DeviceReport) -> f32 {
        match &report.outcome {
            RestoreOutcome::Complete(channels) => channels[0][0],
            RestoreOutcome::Cancelled => panic!("the run must not cancel"),
        }
    }

    /// One channel of samples, so the fakes have something to run on.
    fn audio() -> Vec<Vec<f32>> {
        vec![vec![0.0f32; 1_000]]
    }

    #[test]
    fn a_provider_start_failure_falls_back_to_the_cpu_and_reports_it() {
        let mut opener = FakeOpener::new(true);
        opener.gpu_open = Err(InferenceError::ProviderStart("no GPU provider".to_string()));
        let seen = Mutex::new(Vec::new());
        let notified = Mutex::new(Vec::new());
        let report = restore_on_device(
            &opener,
            Device::Gpu,
            &audio(),
            &recording_settings(&seen),
            &mut |_| {},
            &mut |fallback: &Fallback| {
                notified
                    .lock()
                    .expect("the notified list")
                    .push(fallback.reason.clone());
            },
            &AtomicBool::new(false),
        )
        .expect("the fallback must succeed");
        assert_eq!(report.device, Device::Cpu);
        assert_eq!(marker(&report), 0.0, "the CPU backend must have run");
        let fallback = report.fallback.expect("the fallback must be reported");
        assert_eq!(fallback.requested, Device::Gpu);
        assert!(matches!(fallback.reason, InferenceError::ProviderStart(_)));
        assert_eq!(
            notified.lock().expect("the notified list").len(),
            1,
            "the caller must be told once, before the CPU run"
        );
        assert!(matches!(
            notified.lock().expect("the notified list")[0],
            InferenceError::ProviderStart(_)
        ));
        assert_eq!(opener.opened(), vec![Device::Gpu, Device::Cpu]);
        // The GPU backend never opened, so only the CPU settings are chosen.
        assert_eq!(*seen.lock().unwrap(), vec![Device::Cpu]);
    }

    #[test]
    fn an_out_of_memory_failure_falls_back_to_the_cpu_and_reports_it() {
        let mut opener = FakeOpener::new(true);
        opener.gpu_run_error = Some(InferenceError::OutOfMemory("VRAM full".to_string()));
        let seen = Mutex::new(Vec::new());
        let report = restore_on_device(
            &opener,
            Device::Gpu,
            &audio(),
            &recording_settings(&seen),
            &mut |_| {},
            &mut |_| {},
            &AtomicBool::new(false),
        )
        .expect("the fallback must succeed");
        assert_eq!(report.device, Device::Cpu);
        assert_eq!(marker(&report), 0.0, "the CPU backend must have run");
        let fallback = report.fallback.expect("the fallback must be reported");
        assert!(matches!(fallback.reason, InferenceError::OutOfMemory(_)));
        assert_eq!(opener.opened(), vec![Device::Gpu, Device::Cpu]);
        assert_eq!(*seen.lock().unwrap(), vec![Device::Gpu, Device::Cpu]);
    }

    #[test]
    fn a_gpu_host_memory_refusal_falls_back_to_the_cpu_and_reports_it() {
        // The GPU settings stage can refuse for host memory (task 51). The CPU
        // chooser has its own budget, so the CPU run must still happen.
        let opener = FakeOpener::new(true);
        let seen = Mutex::new(Vec::new());
        let settings = |device: Device| match device {
            Device::Gpu => {
                seen.lock().expect("the seen list").push(device);
                Err(InferenceError::InsufficientMemory {
                    needed: 4_812_566_784,
                    budget: 4_294_967_296,
                    available: 8_589_934_592,
                })
            }
            _ => {
                seen.lock().expect("the seen list").push(device);
                Ok(RestoreSettings {
                    chunk_seconds: Some(20.0),
                    overlap_seconds: 1.0,
                    chunk_pad_seconds: 1.0,
                })
            }
        };
        let report = restore_on_device(
            &opener,
            Device::Gpu,
            &audio(),
            &settings,
            &mut |_| {},
            &mut |_| {},
            &AtomicBool::new(false),
        )
        .expect("the CPU run must happen after the GPU host refusal");
        assert_eq!(report.device, Device::Cpu);
        assert_eq!(marker(&report), 0.0, "the CPU backend must have run");
        let fallback = report.fallback.expect("the fallback must be reported");
        assert!(matches!(
            fallback.reason,
            InferenceError::InsufficientMemory {
                needed: 4_812_566_784,
                ..
            }
        ));
        assert_eq!(opener.opened(), vec![Device::Gpu, Device::Cpu]);
        assert_eq!(*seen.lock().unwrap(), vec![Device::Gpu, Device::Cpu]);
    }

    #[test]
    fn a_gpu_and_cpu_host_memory_refusal_names_both_reasons() {
        let opener = FakeOpener::new(true);
        let settings = |device: Device| match device {
            Device::Gpu => Err(InferenceError::InsufficientMemory {
                needed: 4_812_566_784,
                budget: 4_294_967_296,
                available: 8_589_934_592,
            }),
            _ => Err(InferenceError::InsufficientMemory {
                needed: 8_191_000_000,
                budget: 4_294_967_296,
                available: 8_589_934_592,
            }),
        };
        let error = restore_on_device(
            &opener,
            Device::Gpu,
            &audio(),
            &settings,
            &mut |_| {},
            &mut |_| {},
            &AtomicBool::new(false),
        )
        .expect_err("both refusals must surface");
        assert!(
            matches!(error, InferenceError::BothFailed { .. }),
            "both reasons must be named, got: {error}"
        );
        let message = error.to_string();
        assert!(message.contains("4812566784"), "{message}");
        assert!(message.contains("8191000000"), "{message}");
    }

    #[test]
    fn a_gpu_request_with_no_gpu_falls_back_to_the_cpu() {
        let mut opener = FakeOpener::new(false);
        opener.gpu_open = Err(InferenceError::ProviderStart("no GPU".to_string()));
        let seen = Mutex::new(Vec::new());
        let report = restore_on_device(
            &opener,
            Device::Gpu,
            &audio(),
            &recording_settings(&seen),
            &mut |_| {},
            &mut |_| {},
            &AtomicBool::new(false),
        )
        .expect("the fallback must succeed");
        assert_eq!(report.device, Device::Cpu);
        assert_eq!(
            report.fallback.expect("the fallback").requested,
            Device::Gpu
        );
        assert_eq!(opener.opened(), vec![Device::Gpu, Device::Cpu]);
    }

    #[test]
    fn auto_without_a_gpu_runs_on_the_cpu_with_no_fallback() {
        let opener = FakeOpener::new(false);
        let seen = Mutex::new(Vec::new());
        let report = restore_on_device(
            &opener,
            Device::Auto,
            &audio(),
            &recording_settings(&seen),
            &mut |_| {},
            &mut |_| {},
            &AtomicBool::new(false),
        )
        .expect("the run must succeed");
        assert_eq!(report.device, Device::Cpu);
        assert!(report.fallback.is_none(), "Auto must not report a fallback");
        assert_eq!(opener.opened(), vec![Device::Cpu]);
        assert_eq!(*seen.lock().unwrap(), vec![Device::Cpu]);
    }

    #[test]
    fn auto_with_a_gpu_runs_on_the_gpu() {
        let opener = FakeOpener::new(true);
        let seen = Mutex::new(Vec::new());
        let report = restore_on_device(
            &opener,
            Device::Auto,
            &audio(),
            &recording_settings(&seen),
            &mut |_| {},
            &mut |_| {},
            &AtomicBool::new(false),
        )
        .expect("the run must succeed");
        assert_eq!(report.device, Device::Gpu);
        assert_eq!(marker(&report), 1.0, "the GPU backend must have run");
        assert!(report.fallback.is_none());
        assert_eq!(opener.opened(), vec![Device::Gpu]);
    }

    #[test]
    fn a_cpu_request_never_opens_the_gpu() {
        let opener = FakeOpener::new(true);
        let seen = Mutex::new(Vec::new());
        let report = restore_on_device(
            &opener,
            Device::Cpu,
            &audio(),
            &recording_settings(&seen),
            &mut |_| {},
            &mut |_| {},
            &AtomicBool::new(false),
        )
        .expect("the run must succeed");
        assert_eq!(report.device, Device::Cpu);
        assert!(report.fallback.is_none());
        assert_eq!(opener.opened(), vec![Device::Cpu]);
    }

    #[test]
    fn a_non_fallback_error_is_returned_and_the_cpu_is_not_run() {
        let mut opener = FakeOpener::new(true);
        opener.gpu_run_error = Some(InferenceError::Model("boom".to_string()));
        let seen = Mutex::new(Vec::new());
        let error = restore_on_device(
            &opener,
            Device::Gpu,
            &audio(),
            &recording_settings(&seen),
            &mut |_| {},
            &mut |_| {},
            &AtomicBool::new(false),
        )
        .expect_err("a model error must not fall back");
        assert!(matches!(error, InferenceError::Model(_)), "{error}");
        assert_eq!(opener.opened(), vec![Device::Gpu], "the CPU must not run");
    }

    #[test]
    fn a_cpu_request_reports_a_cpu_error_unchanged() {
        let mut opener = FakeOpener::new(false);
        opener.cpu_run_error = Some(InferenceError::OutOfMemory("RAM full".to_string()));
        let seen = Mutex::new(Vec::new());
        let error = restore_on_device(
            &opener,
            Device::Cpu,
            &audio(),
            &recording_settings(&seen),
            &mut |_| {},
            &mut |_| {},
            &AtomicBool::new(false),
        )
        .expect_err("a CPU error must be returned");
        assert!(matches!(error, InferenceError::OutOfMemory(_)), "{error}");
    }

    #[test]
    fn a_cancel_during_a_gpu_run_never_falls_back() {
        let mut opener = FakeOpener::new(true);
        let cancel = Arc::new(AtomicBool::new(false));
        opener.gpu_cancel_on_run = Some(Arc::clone(&cancel));
        opener.gpu_run_error = Some(InferenceError::OutOfMemory("VRAM full".to_string()));
        let seen = Mutex::new(Vec::new());
        let report = restore_on_device(
            &opener,
            Device::Gpu,
            &audio(),
            &recording_settings(&seen),
            &mut |_| {},
            &mut |_| {},
            &cancel,
        )
        .expect("a cancel must stay a cancel");
        assert_eq!(
            report.outcome,
            RestoreOutcome::Cancelled,
            "a cancel during the GPU run must stay a cancel"
        );
        assert_eq!(report.device, Device::Gpu);
        assert!(report.fallback.is_none(), "a cancel must never fall back");
        assert_eq!(
            opener.opened(),
            vec![Device::Gpu],
            "the CPU must not run after a cancel"
        );
    }

    #[test]
    fn a_cpu_failure_after_a_fallback_is_returned_once() {
        let mut opener = FakeOpener::new(true);
        opener.gpu_open = Err(InferenceError::ProviderStart("no GPU provider".to_string()));
        opener.cpu_run_error = Some(InferenceError::Model("boom".to_string()));
        let seen = Mutex::new(Vec::new());
        let error = restore_on_device(
            &opener,
            Device::Gpu,
            &audio(),
            &recording_settings(&seen),
            &mut |_| {},
            &mut |_| {},
            &AtomicBool::new(false),
        )
        .expect_err("a CPU failure must stay a job error");
        assert!(
            matches!(error, InferenceError::BothFailed { gpu: _, cpu: _ }),
            "{error}"
        );
        assert!(
            !error.falls_back_to_cpu(),
            "a both-failed error must not loop"
        );
        assert_eq!(
            opener.opened(),
            vec![Device::Gpu, Device::Cpu],
            "the CPU must run exactly once and never loop"
        );
    }

    #[test]
    fn progress_restarts_after_a_mid_file_fallback() {
        let mut opener = FakeOpener::new(true);
        opener.gpu_progress = vec![
            RestoreProgress {
                chunk: 0,
                chunks: 7,
                channel: 0,
            },
            RestoreProgress {
                chunk: 1,
                chunks: 7,
                channel: 0,
            },
        ];
        opener.gpu_run_error = Some(InferenceError::OutOfMemory("VRAM full".to_string()));
        opener.cpu_progress = vec![
            RestoreProgress {
                chunk: 0,
                chunks: 3,
                channel: 0,
            },
            RestoreProgress {
                chunk: 1,
                chunks: 3,
                channel: 0,
            },
            RestoreProgress {
                chunk: 2,
                chunks: 3,
                channel: 0,
            },
        ];
        let seen = Mutex::new(Vec::new());
        let events: Mutex<Vec<String>> = Mutex::new(Vec::new());
        let report = restore_on_device(
            &opener,
            Device::Gpu,
            &audio(),
            &recording_settings(&seen),
            &mut |progress: RestoreProgress| {
                events.lock().expect("the events").push(format!(
                    "progress {}/{}",
                    progress.chunk + 1,
                    progress.chunks
                ));
            },
            &mut |_fallback: &Fallback| {
                events
                    .lock()
                    .expect("the events")
                    .push("fallback".to_string());
            },
            &AtomicBool::new(false),
        )
        .expect("the fallback must succeed");
        assert_eq!(report.device, Device::Cpu);
        assert_eq!(
            *events.lock().expect("the events"),
            vec![
                "progress 1/7",
                "progress 2/7",
                "fallback",
                "progress 1/3",
                "progress 2/3",
                "progress 3/3",
            ],
            "the caller must see the chunk count start again after the fallback notice"
        );
    }

    #[test]
    fn the_gpu_backend_frees_before_the_cpu_settings_are_chosen() {
        let mut opener = FakeOpener::new(true);
        let dropped = Arc::new(AtomicBool::new(false));
        opener.gpu_dropped = Some(Arc::clone(&dropped));
        opener.gpu_run_error = Some(InferenceError::OutOfMemory("VRAM full".to_string()));
        let chosen: Mutex<Vec<(Device, bool)>> = Mutex::new(Vec::new());
        let settings_for = |device: Device| {
            chosen
                .lock()
                .expect("the chosen list")
                .push((device, dropped.load(std::sync::atomic::Ordering::Relaxed)));
            Ok(RestoreSettings {
                chunk_seconds: Some(20.0),
                overlap_seconds: 1.0,
                chunk_pad_seconds: 1.0,
            })
        };
        let report = restore_on_device(
            &opener,
            Device::Gpu,
            &audio(),
            &settings_for,
            &mut |_| {},
            &mut |_| {},
            &AtomicBool::new(false),
        )
        .expect("the fallback must succeed");
        assert_eq!(report.device, Device::Cpu);
        assert_eq!(
            *chosen.lock().expect("the chosen list"),
            vec![(Device::Gpu, false), (Device::Cpu, true)],
            "the GPU session must free its memory before the CPU chooser reads free memory"
        );
    }

    #[test]
    fn a_gpu_run_failure_falls_back_to_the_cpu_and_reports_it() {
        let mut opener = FakeOpener::new(true);
        opener.gpu_run_error = Some(InferenceError::Run(
            "CUDNN_STATUS_SUBLIBRARY_LOADING_FAILED".to_string(),
        ));
        let seen = Mutex::new(Vec::new());
        let report = restore_on_device(
            &opener,
            Device::Gpu,
            &audio(),
            &recording_settings(&seen),
            &mut |_| {},
            &mut |_| {},
            &AtomicBool::new(false),
        )
        .expect("the fallback must succeed");
        assert_eq!(report.device, Device::Cpu);
        assert_eq!(marker(&report), 0.0, "the CPU backend must have run");
        let fallback = report.fallback.expect("the fallback must be reported");
        assert!(matches!(fallback.reason, InferenceError::Run(_)));
        assert_eq!(
            fallback.reason.to_string(),
            "the inference run failed: CUDNN_STATUS_SUBLIBRARY_LOADING_FAILED",
            "the user message must name the reason in plain words"
        );
        assert_eq!(opener.opened(), vec![Device::Gpu, Device::Cpu]);
        assert_eq!(*seen.lock().unwrap(), vec![Device::Gpu, Device::Cpu]);
    }

    #[test]
    fn a_cpu_run_failure_after_a_gpu_run_failure_is_returned_once() {
        let mut opener = FakeOpener::new(true);
        opener.gpu_run_error = Some(InferenceError::Run("gpu boom".to_string()));
        opener.cpu_run_error = Some(InferenceError::Run("cpu boom".to_string()));
        let seen = Mutex::new(Vec::new());
        let error = restore_on_device(
            &opener,
            Device::Gpu,
            &audio(),
            &recording_settings(&seen),
            &mut |_| {},
            &mut |_| {},
            &AtomicBool::new(false),
        )
        .expect_err("a CPU run failure must stay a job error");
        assert_eq!(
            error,
            InferenceError::BothFailed {
                gpu: Box::new(InferenceError::Run("gpu boom".to_string())),
                cpu: Box::new(InferenceError::Run("cpu boom".to_string())),
            }
        );
        assert_eq!(
            opener.opened(),
            vec![Device::Gpu, Device::Cpu],
            "the CPU must run exactly once and never loop"
        );
    }

    #[test]
    fn a_non_finite_gpu_output_falls_back_to_the_cpu_and_reports_it() {
        let mut opener = FakeOpener::new(true);
        opener.gpu_run_error = Some(InferenceError::NonFinite {
            channel: 0,
            index: 5,
        });
        let seen = Mutex::new(Vec::new());
        let notices = Mutex::new(0usize);
        let report = restore_on_device(
            &opener,
            Device::Gpu,
            &audio(),
            &recording_settings(&seen),
            &mut |_| {},
            &mut |_fallback| {
                *notices.lock().expect("the notices") += 1;
            },
            &AtomicBool::new(false),
        )
        .expect("the fallback must succeed");
        assert_eq!(report.device, Device::Cpu);
        assert_eq!(marker(&report), 0.0, "the CPU backend must have run");
        match &report.outcome {
            RestoreOutcome::Complete(channels) => assert!(
                channels
                    .iter()
                    .all(|channel| channel.iter().all(|s| s.is_finite())),
                "the CPU result must be finite"
            ),
            RestoreOutcome::Cancelled => panic!("the run must not cancel"),
        }
        let fallback = report.fallback.expect("the fallback must be reported");
        assert!(
            matches!(fallback.reason, InferenceError::NonFinite { .. }),
            "got: {}",
            fallback.reason
        );
        assert_eq!(
            *notices.lock().expect("the notices"),
            1,
            "the caller must be told once"
        );
        assert_eq!(opener.opened(), vec![Device::Gpu, Device::Cpu]);
    }

    #[test]
    fn a_non_finite_cpu_output_after_a_fallback_stays_an_error() {
        let mut opener = FakeOpener::new(true);
        opener.gpu_run_error = Some(InferenceError::NonFinite {
            channel: 0,
            index: 5,
        });
        opener.cpu_run_error = Some(InferenceError::NonFinite {
            channel: 0,
            index: 9,
        });
        let seen = Mutex::new(Vec::new());
        let error = restore_on_device(
            &opener,
            Device::Gpu,
            &audio(),
            &recording_settings(&seen),
            &mut |_| {},
            &mut |_| {},
            &AtomicBool::new(false),
        )
        .expect_err("a CPU non-finite output must stay a job error");
        match &error {
            InferenceError::BothFailed { gpu, cpu } => {
                assert!(
                    matches!(**gpu, InferenceError::NonFinite { index: 5, .. }),
                    "got: {error}"
                );
                assert!(
                    matches!(**cpu, InferenceError::NonFinite { index: 9, .. }),
                    "got: {error}"
                );
            }
            other => panic!("got: {other}"),
        }
        assert_eq!(
            opener.opened(),
            vec![Device::Gpu, Device::Cpu],
            "the CPU must run exactly once and never loop"
        );
    }

    #[test]
    fn a_cpu_failure_after_a_fallback_names_both_reasons() {
        let mut opener = FakeOpener::new(true);
        opener.gpu_open = Err(InferenceError::ProviderStart(
            "gpu provider gone".to_string(),
        ));
        opener.cpu_run_error = Some(InferenceError::Model("cpu model boom".to_string()));
        let seen = Mutex::new(Vec::new());
        let error = restore_on_device(
            &opener,
            Device::Gpu,
            &audio(),
            &recording_settings(&seen),
            &mut |_| {},
            &mut |_| {},
            &AtomicBool::new(false),
        )
        .expect_err("a CPU failure after a fallback must return both reasons");
        match &error {
            InferenceError::BothFailed { gpu, cpu } => {
                assert!(
                    matches!(**gpu, InferenceError::ProviderStart(_)),
                    "got: {error}"
                );
                assert!(matches!(**cpu, InferenceError::Model(_)), "got: {error}");
            }
            other => panic!("got: {other}"),
        }
        assert!(!error.falls_back_to_cpu());
        let text = error.to_string();
        assert!(
            text.contains("the GPU attempt failed"),
            "the error must call it an attempt, got: {text}"
        );
        assert!(
            text.contains("gpu provider gone"),
            "the error must name the GPU reason, got: {text}"
        );
        assert!(
            text.contains("cpu model boom"),
            "the error must name the CPU reason, got: {text}"
        );
        assert_eq!(opener.opened(), vec![Device::Gpu, Device::Cpu]);
    }

    #[test]
    fn a_cancel_during_the_cpu_run_after_a_fallback_stays_a_cancel() {
        let mut opener = FakeOpener::new(true);
        let cancel = Arc::new(AtomicBool::new(false));
        opener.gpu_open = Err(InferenceError::ProviderStart("no GPU provider".to_string()));
        opener.cpu_cancel_on_run = Some(Arc::clone(&cancel));
        opener.cpu_run_error = Some(InferenceError::Model("cpu boom".to_string()));
        let seen = Mutex::new(Vec::new());
        let report = restore_on_device(
            &opener,
            Device::Gpu,
            &audio(),
            &recording_settings(&seen),
            &mut |_| {},
            &mut |_| {},
            &cancel,
        )
        .expect("a cancel must stay a cancel");
        assert_eq!(report.outcome, RestoreOutcome::Cancelled);
        assert_eq!(report.device, Device::Cpu);
        let fallback = report
            .fallback
            .expect("the fallback must stay in the report");
        assert!(matches!(fallback.reason, InferenceError::ProviderStart(_)));
        assert_eq!(opener.opened(), vec![Device::Gpu, Device::Cpu]);
    }

    #[test]
    fn a_cancel_during_a_direct_cpu_run_stays_a_cancel() {
        let mut opener = FakeOpener::new(false);
        let cancel = Arc::new(AtomicBool::new(false));
        opener.cpu_cancel_on_run = Some(Arc::clone(&cancel));
        opener.cpu_run_error = Some(InferenceError::Model("cpu boom".to_string()));
        let seen = Mutex::new(Vec::new());
        let report = restore_on_device(
            &opener,
            Device::Cpu,
            &audio(),
            &recording_settings(&seen),
            &mut |_| {},
            &mut |_| {},
            &cancel,
        )
        .expect("a cancel must stay a cancel");
        assert_eq!(report.outcome, RestoreOutcome::Cancelled);
        assert_eq!(report.device, Device::Cpu);
        assert!(report.fallback.is_none());
        assert_eq!(opener.opened(), vec![Device::Cpu]);
    }
}
