// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
//! First-run setup state, speed benchmark, and fixed links (ticket 25).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use melomae_core::inference::chunk_budget::{
    choose_chunk_for_machine, choose_gpu_chunk, host_available_bytes, FileShape,
};
use melomae_core::inference::{
    chunk_settings, BackendOpener, Device, RestoreBackend, RestoreOutcome, RestoreSettings,
    SAMPLE_RATE,
};

use super::panic_detail;
use super::types::{
    BenchmarkStage, BenchmarkView, CommandError, ErrorCode, LinkId, ModelState, SetupStep,
    SetupView,
};
use super::ClaimKind;

const SETTING_SETUP_STEPS: &str = "setup_completed_steps";
const SETTING_SETUP_BENCHMARK: &str = "setup_benchmark";
const BENCHMARK_SECONDS: f64 = 2.0;
const TRACK_SECONDS: usize = 240;
const BENCHMARK_CHANNELS: usize = 2;

/// A backend opener for the speed benchmark.
pub trait LinkOpener: Send + Sync {
    /// Open a URL in the default browser.
    fn open_url(&self, url: &str) -> Result<(), String>;
    /// Open a file or folder with the default handler.
    fn open_path(&self, path: &Path) -> Result<(), String>;
}

/// The fixed user message when the GPU benchmark try failed.
pub const GPU_FAILED_MESSAGE: &str =
    "The GPU speed test failed. Melomae will use the CPU on this computer.";

/// The fixed user message when the CPU benchmark try failed.
pub const CPU_FAILED_MESSAGE: &str =
    "The CPU speed test failed. Melomae will use the GPU figure on this computer.";

/// The Apollo source repository URL.
pub const APOLLO_SOURCE_URL: &str = "https://github.com/JusperLee/Apollo";
/// The Apollo model page URL.
pub const APOLLO_MODEL_URL: &str = "https://huggingface.co/JusperLee/Apollo";
/// The CC BY-SA 4.0 license text URL.
pub const CC_BY_SA_4_URL: &str = "https://creativecommons.org/licenses/by-sa/4.0/legalcode";
/// The Melomae source repository URL.
pub const MELOMAE_SOURCE_URL: &str = "https://github.com/WhiteLicorice/melomae";
/// The Melomae website URL.
pub const MELOMAE_WEBSITE_URL: &str = "https://whitelicorice.github.io/melomae/";
/// The WhiteLicorice GitHub profile URL.
pub const WHITE_LICORICE_PROFILE_URL: &str = "https://github.com/WhiteLicorice";
/// The GNU GPL version 3 license text URL.
pub const GPL3_URL: &str = "https://www.gnu.org/licenses/gpl-3.0.html";
/// The Microsoft x64 Visual C++ Redistributable download URL.
pub const VC_REDIST_URL: &str = melomae_core::inference::VC_REDIST_URL;

/// Expected minutes for a 4-minute track from one measured chunk time.
///
/// The measured time covers one 2 s input. The estimate scales it to a full
/// padded chunk of `chunk + 2 * pad` seconds for every chunk of the 4-minute
/// chunk schedule, then converts seconds to minutes and rounds to one decimal.
pub fn estimate_four_minute_minutes(
    measured_seconds: f64,
    chunk_seconds: f64,
    overlap_seconds: f64,
    pad_seconds: f64,
) -> f64 {
    let settings = RestoreSettings {
        chunk_seconds: Some(chunk_seconds),
        overlap_seconds,
        chunk_pad_seconds: pad_seconds,
    };
    let Ok(Some(sizes)) = settings.chunk_sizes() else {
        return 0.0;
    };
    let track_frames = TRACK_SECONDS * SAMPLE_RATE as usize;
    let chunks = window_count(track_frames, sizes.chunk, sizes.overlap);
    let padded_seconds = (sizes.chunk + 2 * sizes.pad) as f64 / f64::from(SAMPLE_RATE);
    let processed_seconds = chunks as f64 * padded_seconds;
    let total_seconds = measured_seconds * processed_seconds / BENCHMARK_SECONDS;
    let minutes = total_seconds / 60.0;
    (minutes * 10.0).round() / 10.0
}

/// The number of chunk windows over `total` samples. Each next window
/// starts one hop after the past one. The count stops when a window
/// reaches the end.
fn window_count(total: usize, chunk: usize, overlap: usize) -> usize {
    let hop = chunk.saturating_sub(overlap).max(1);
    let mut count = 1usize;
    let mut start = 0usize;
    while start + chunk < total {
        start += hop;
        count += 1;
    }
    count
}

fn step_word(step: SetupStep) -> &'static str {
    match step {
        SetupStep::Caveat => "caveat",
        SetupStep::OutputFolder => "outputFolder",
        SetupStep::Benchmark => "benchmark",
    }
}

fn parse_step(word: &str) -> Option<SetupStep> {
    match word {
        "caveat" => Some(SetupStep::Caveat),
        "outputFolder" => Some(SetupStep::OutputFolder),
        "benchmark" => Some(SetupStep::Benchmark),
        _ => None,
    }
}

/// Minutes for a 4-minute track from timed full windows.
///
/// `measured_seconds` covers `timed_windows` stereo windows of the
/// device chunk schedule. Each window in the schedule costs the same
/// steady time, and the first window of a real restore carries its
/// one-time excess once, so the total is the steady window time times
/// the window count of a 4-minute track plus the excess.
pub fn estimate_from_timed_windows(
    measured_seconds: f64,
    timed_windows: usize,
    first_window_excess_seconds: f64,
    chunk_seconds: f64,
    overlap_seconds: f64,
    pad_seconds: f64,
) -> f64 {
    let settings = RestoreSettings {
        chunk_seconds: Some(chunk_seconds),
        overlap_seconds,
        chunk_pad_seconds: pad_seconds,
    };
    let Ok(Some(sizes)) = settings.chunk_sizes() else {
        return 0.0;
    };
    let track_frames = TRACK_SECONDS * SAMPLE_RATE as usize;
    let windows = window_count(track_frames, sizes.chunk, sizes.overlap);
    let per_window = measured_seconds / timed_windows.max(1) as f64;
    let total_seconds = per_window * windows as f64 + first_window_excess_seconds.max(0.0);
    let minutes = total_seconds / 60.0;
    (minutes * 10.0).round() / 10.0
}

fn benchmark_signal_seconds(seconds: f64) -> Vec<Vec<f32>> {
    let frames = (seconds * f64::from(SAMPLE_RATE)) as usize;
    let rate = f64::from(SAMPLE_RATE);
    (0..BENCHMARK_CHANNELS)
        .map(|channel| {
            let tone = 220.0 + 110.0 * channel as f64;
            (0..frames)
                .map(|index| {
                    let t = index as f64 / rate;
                    (0.25 * (2.0 * std::f64::consts::PI * tone * t).sin()) as f32
                })
                .collect()
        })
        .collect()
}

fn benchmark_signal() -> Vec<Vec<f32>> {
    benchmark_signal_seconds(BENCHMARK_SECONDS)
}

fn cancel_error() -> CommandError {
    CommandError::new(ErrorCode::Cancelled, "the setup benchmark was cancelled")
}

fn minutes_from_settings(measured_seconds: f64, settings: &RestoreSettings) -> f64 {
    let chunk_seconds = settings.chunk_seconds.unwrap_or(TRACK_SECONDS as f64);
    estimate_four_minute_minutes(
        measured_seconds,
        chunk_seconds,
        settings.overlap_seconds,
        settings.chunk_pad_seconds,
    )
}

fn time_restore(
    backend: &dyn RestoreBackend,
    channels: &[Vec<f32>],
    settings: &RestoreSettings,
    cancel: &AtomicBool,
) -> Result<f64, CommandError> {
    let started = Instant::now();
    let outcome = backend
        .restore(channels, settings, &mut |_| {}, cancel)
        .map_err(|error| CommandError::new(ErrorCode::BenchmarkFailed, error.to_string()))?;
    let elapsed = started.elapsed().as_secs_f64();
    if cancel.load(Ordering::Relaxed) {
        return Err(cancel_error());
    }
    match outcome {
        RestoreOutcome::Complete(_) => Ok(elapsed),
        RestoreOutcome::Cancelled => Err(cancel_error()),
    }
}

/// Time one restore after one untimed warmup restore on the same
/// backend. The warmup pays the one-time costs. The timed restore
/// carries the steady cost, so the estimate scales steady work only.
fn time_restore_steady(
    backend: &dyn RestoreBackend,
    channels: &[Vec<f32>],
    settings: &RestoreSettings,
    cancel: &AtomicBool,
) -> Result<f64, CommandError> {
    let _ = time_restore(backend, channels, settings, cancel)?;
    time_restore(backend, channels, settings, cancel)
}

/// Time full GPU windows. The input holds a chunk plus one hop, so a
/// restore runs two full padded windows per channel at the device
/// chunk size: the same inference calls a real restore makes. A
/// short input instead takes the whole-file path with a short
/// inference per channel, and scaling that cost by input seconds
/// misreads the steady chunk cost.
///
/// Returns the timed steady seconds, the window count of the timed
/// input, and the first window excess measured on the warmup (its
/// first window duration over the steady per-channel window, never
/// below zero). The warmup pays the one-time costs apart from that
/// first window, which a real restore also pays once.
fn time_gpu_windows(
    backend: &dyn RestoreBackend,
    channels: &[Vec<f32>],
    settings: &RestoreSettings,
    cancel: &AtomicBool,
) -> Result<(f64, usize, f64), CommandError> {
    let origin = Instant::now();
    let mut stamps: Vec<(usize, usize, f64)> = Vec::new();
    let outcome = backend
        .restore(
            channels,
            settings,
            &mut |progress| {
                stamps.push((
                    progress.channel,
                    progress.chunk,
                    origin.elapsed().as_secs_f64(),
                ));
            },
            cancel,
        )
        .map_err(|error| CommandError::new(ErrorCode::BenchmarkFailed, error.to_string()))?;
    if cancel.load(Ordering::Relaxed) {
        return Err(cancel_error());
    }
    match outcome {
        RestoreOutcome::Complete(_) => {}
        RestoreOutcome::Cancelled => return Err(cancel_error()),
    }
    let timed_seconds = time_restore(backend, channels, settings, cancel)?;
    let windows = match settings.chunk_sizes() {
        Ok(Some(sizes)) => {
            let frames = channels.first().map_or(0, Vec::len);
            window_count(frames, sizes.chunk, sizes.overlap)
        }
        _ => 1,
    };
    let first_window = stamps
        .iter()
        .find(|(channel, chunk, _)| *channel == 0 && *chunk == 0)
        .and_then(|(_, _, start)| {
            stamps
                .iter()
                .find(|(channel, chunk, _)| *channel == 0 && *chunk == 1)
                .map(|(_, _, next)| next - start)
        });
    let per_channel_steady = timed_seconds / (windows.max(1) * channels.len().max(1)) as f64;
    let excess = first_window
        .map(|duration| (duration - per_channel_steady).max(0.0))
        .unwrap_or(0.0);
    Ok((timed_seconds, windows, excess))
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

fn now_iso8601() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = seconds.div_euclid(86_400);
    let of_day = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        of_day / 3_600,
        (of_day % 3_600) / 60,
        of_day % 60
    )
}

/// The running benchmark slot: its cancel flag and attempt.
pub struct RunningBenchmark {
    pub(crate) cancel: Arc<AtomicBool>,
    pub(crate) attempt_id: i64,
}

impl super::BridgeService {
    /// Whether a benchmark currently holds the model.
    #[cfg(test)]
    pub(crate) fn benchmark_running(&self) -> bool {
        self.benchmark_slot
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_some()
    }

    /// Read the stored setup state.
    pub fn get_setup(&self) -> Result<SetupView, CommandError> {
        let (steps_raw, benchmark_raw) = self.store_read_retry(|store| {
            Ok((
                store.setting(SETTING_SETUP_STEPS)?,
                store.setting(SETTING_SETUP_BENCHMARK)?,
            ))
        })?;
        let mut completed: Vec<SetupStep> = steps_raw
            .unwrap_or_default()
            .split(',')
            .filter_map(parse_step)
            .collect();
        completed.sort();
        completed.dedup();
        let benchmark =
            benchmark_raw.and_then(|text| serde_json::from_str::<BenchmarkView>(&text).ok());
        Ok(SetupView {
            completed_steps: completed,
            benchmark,
        })
    }

    /// Store one completed setup step. One lock spans the whole
    /// read-modify-write cycle, so two completions at once both land.
    /// Unknown stored words stay in the text: a later build may know
    /// them, and this write must not erase them.
    pub fn complete_setup_step(&self, step: SetupStep) -> Result<SetupView, CommandError> {
        let _lock = self
            .setup_steps_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut view = self.get_setup()?;
        if !view.completed_steps.contains(&step) {
            view.completed_steps.push(step);
            view.completed_steps.sort();
            view.completed_steps.dedup();
            let unknown = self.unknown_step_words();
            let mut words: Vec<String> = view
                .completed_steps
                .iter()
                .map(|item| step_word(*item).to_string())
                .collect();
            words.extend(unknown);
            self.store_retry(|store| store.set_setting(SETTING_SETUP_STEPS, &words.join(",")))?;
        }
        self.get_setup()
    }

    /// Stored step words this build does not know, in stored order,
    /// each once. The rewrite in `complete_setup_step` keeps them.
    fn unknown_step_words(&self) -> Vec<String> {
        let raw = match self.store_read_retry(|store| store.setting(SETTING_SETUP_STEPS)) {
            Ok(Some(text)) => text,
            _ => return Vec::new(),
        };
        let mut unknown: Vec<String> = Vec::new();
        for word in raw.split(',') {
            if !word.is_empty() && parse_step(word).is_none() && !unknown.iter().any(|u| u == word)
            {
                unknown.push(word.to_string());
            }
        }
        unknown
    }

    fn check_benchmark_prerequisites(&self) -> Result<(), CommandError> {
        let model = self.model_state();
        match model.state {
            ModelState::Ready => {}
            ModelState::Missing => {
                return Err(CommandError::new(
                    ErrorCode::ModelMissing,
                    format!(
                        "model file does not exist: {}",
                        self.resolve_model_path().display()
                    ),
                ))
            }
            ModelState::WrongHash => {
                return Err(CommandError::new(
                    ErrorCode::ModelHashMismatch,
                    format!(
                        "model hash does not match the pin: expected {}, got {}",
                        model.expected_sha256,
                        model.actual_sha256.as_deref().unwrap_or("unreadable")
                    ),
                ))
            }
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

    /// Run the speed benchmark and send each stage to the callback.
    pub fn run_benchmark(
        &self,
        on_stage: Arc<dyn Fn(BenchmarkStage) + Send + Sync>,
    ) -> Result<BenchmarkView, CommandError> {
        self.run_benchmark_gated(on_stage, true, None)
    }

    /// Run the benchmark with a caller opener. Tests pass fakes here.
    pub fn run_benchmark_with_opener(
        &self,
        on_stage: Arc<dyn Fn(BenchmarkStage) + Send + Sync>,
        opener: Arc<dyn BackendOpener + Send + Sync>,
    ) -> Result<BenchmarkView, CommandError> {
        self.run_benchmark_gated(on_stage, false, Some(opener))
    }

    /// Run the benchmark under the claim and slot. The slot and its
    /// cancel flag exist before the prerequisite checks, so a cancel
    /// during those checks stops the run instead of getting lost.
    fn run_benchmark_gated(
        &self,
        on_stage: Arc<dyn Fn(BenchmarkStage) + Send + Sync>,
        check_prerequisites: bool,
        opener: Option<Arc<dyn BackendOpener + Send + Sync>>,
    ) -> Result<BenchmarkView, CommandError> {
        let claim_id = self.mint_attempt();
        let _claim_guard = self.claim_run_guarded(claim_id, ClaimKind::Benchmark)?;
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let mut slot = self
                .benchmark_slot
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            if slot.is_some() {
                drop(slot);
                return Err(CommandError::new(
                    ErrorCode::BenchmarkRunning,
                    "a setup benchmark is running",
                ));
            }
            *slot = Some(RunningBenchmark {
                cancel: cancel.clone(),
                attempt_id: claim_id,
            });
        }
        let result = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            #[cfg(test)]
            self.run_prereq_hook_for_test();
            if cancel.load(Ordering::Relaxed) {
                return Err(cancel_error());
            }
            if check_prerequisites {
                self.check_benchmark_prerequisites()?;
            }
            let opener: Arc<dyn BackendOpener + Send + Sync> = match opener {
                Some(opener) => opener,
                None => self.restore_opener()?,
            };
            self.execute_benchmark(opener.as_ref(), &on_stage, &cancel)
        })) {
            Ok(value) => value,
            Err(payload) => Err(CommandError::new(
                ErrorCode::BenchmarkFailed,
                panic_detail(payload),
            )),
        };
        *self
            .benchmark_slot
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = None;
        result
    }

    fn execute_benchmark(
        &self,
        opener: &(dyn BackendOpener + Send + Sync),
        on_stage: &Arc<dyn Fn(BenchmarkStage) + Send + Sync>,
        cancel: &AtomicBool,
    ) -> Result<BenchmarkView, CommandError> {
        on_stage(BenchmarkStage::Opening);
        if cancel.load(Ordering::Relaxed) {
            return Err(cancel_error());
        }
        let shape = FileShape {
            frames: (TRACK_SECONDS * SAMPLE_RATE as usize) as u64,
            channels: BENCHMARK_CHANNELS as u64,
        };
        let signal = benchmark_signal();

        on_stage(BenchmarkStage::Cpu);
        let mut cpu_minutes = 0.0;
        let mut cpu_failed = None;
        let mut cpu_error: Option<CommandError> = None;
        // The CPU try carries the same panic guard as the GPU try. The
        // backend box lives inside the closure, so a panic (or a return)
        // drops it and releases the model memory before the GPU stage.
        let cpu_try = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(
            || -> Result<f64, CommandError> {
                let (cpu_settings, _cpu_line) =
                    chunk_settings(self.chunk_seconds_override(), shape, Device::Cpu, || {
                        choose_chunk_for_machine(shape)
                    })
                    .map_err(|error| {
                        CommandError::new(
                            ErrorCode::BenchmarkFailed,
                            format!("cpu chunk settings failed: {error}"),
                        )
                    })?;
                let cpu_backend = opener.open(Device::Cpu).map_err(|error| {
                    CommandError::new(
                        ErrorCode::BenchmarkFailed,
                        format!("cpu session open failed: {error}"),
                    )
                })?;
                if cancel.load(Ordering::Relaxed) {
                    return Err(cancel_error());
                }
                let seconds =
                    time_restore_steady(cpu_backend.as_ref(), &signal, &cpu_settings, cancel)?;
                Ok(minutes_from_settings(seconds, &cpu_settings))
            },
        )) {
            Ok(result) => result,
            Err(_) => Err(CommandError::new(
                ErrorCode::BenchmarkFailed,
                "cpu benchmark panicked",
            )),
        };
        match cpu_try {
            Ok(minutes) => cpu_minutes = minutes,
            Err(error) if error.code == ErrorCode::Cancelled => return Err(error),
            Err(error) => {
                cpu_failed = Some(CPU_FAILED_MESSAGE.to_string());
                cpu_error = Some(error);
            }
        }

        let mut gpu_minutes = None;
        let mut gpu_failed = None;
        // The probe carries the same panic guard as both device tries.
        // A panic in it reads as a GPU failure and keeps the CPU
        // figure. Without the guard it would unwind past the GPU
        // stage and lose the CPU result with it.
        let gpu_available =
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.gpu_available())) {
                Ok(available) => available,
                Err(_) => {
                    gpu_failed = Some(GPU_FAILED_MESSAGE.to_string());
                    false
                }
            };
        if gpu_available {
            on_stage(BenchmarkStage::Gpu);
            if cancel.load(Ordering::Relaxed) {
                return Err(cancel_error());
            }
            let gpu_try = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                || -> Result<f64, CommandError> {
                    let (gpu_settings, _gpu_line) =
                        chunk_settings(self.chunk_seconds_override(), shape, Device::Gpu, || {
                            choose_gpu_chunk(opener.gpu_vram_bytes(), host_available_bytes(), shape)
                        })
                        .map_err(|error| {
                            CommandError::new(
                                ErrorCode::BenchmarkFailed,
                                format!("gpu chunk settings failed: {error}"),
                            )
                        })?;
                    let gpu_backend = opener.open(Device::Gpu).map_err(|error| {
                        CommandError::new(
                            ErrorCode::BenchmarkFailed,
                            format!("gpu session open failed: {error}"),
                        )
                    })?;
                    if cancel.load(Ordering::Relaxed) {
                        return Err(cancel_error());
                    }
                    // Time full windows at the GPU chunk size. The
                    // input is one chunk plus one hop (two windows).
                    // Its restore peak is one padded chunk, the same
                    // peak the chooser sized for a real restore, so a
                    // machine with little memory holds no more than a
                    // real chunk holds.
                    let chunk_seconds = gpu_settings.chunk_seconds.unwrap_or(BENCHMARK_SECONDS);
                    let hop_seconds = (chunk_seconds - gpu_settings.overlap_seconds).max(0.0);
                    let gpu_signal = benchmark_signal_seconds(chunk_seconds + hop_seconds);
                    let (seconds, windows, excess) =
                        time_gpu_windows(gpu_backend.as_ref(), &gpu_signal, &gpu_settings, cancel)?;
                    Ok(estimate_from_timed_windows(
                        seconds,
                        windows,
                        excess,
                        chunk_seconds,
                        gpu_settings.overlap_seconds,
                        gpu_settings.chunk_pad_seconds,
                    ))
                },
            )) {
                Ok(result) => result,
                Err(_) => Err(CommandError::new(
                    ErrorCode::BenchmarkFailed,
                    "gpu benchmark panicked",
                )),
            };
            match gpu_try {
                Ok(minutes) => gpu_minutes = Some(minutes),
                Err(error) if error.code == ErrorCode::Cancelled => return Err(error),
                Err(_) => gpu_failed = Some(GPU_FAILED_MESSAGE.to_string()),
            }
        }
        if cancel.load(Ordering::Relaxed) {
            return Err(cancel_error());
        }
        if cpu_failed.is_some() && gpu_minutes.is_none() && gpu_failed.is_none() {
            return Err(cpu_error.expect("a failed cpu try keeps its error"));
        }
        let view = BenchmarkView {
            cpu_minutes,
            gpu_minutes,
            gpu_failed,
            cpu_failed,
            measured_at: now_iso8601(),
        };
        let text = serde_json::to_string(&view).map_err(|error| {
            CommandError::new(
                ErrorCode::Internal,
                format!("cannot encode benchmark result: {error}"),
            )
        })?;
        self.store_retry(|store| store.set_setting(SETTING_SETUP_BENCHMARK, &text))?;
        Ok(view)
    }

    /// Install the link opener the production app uses.
    pub fn set_link_opener(&self, opener: Arc<dyn LinkOpener + Send + Sync>) {
        *self.link_opener.lock().unwrap_or_else(|p| p.into_inner()) = Some(opener);
    }

    /// Override the notice file root in tests.
    #[cfg(test)]
    pub fn set_notice_root_for_test(&self, root: std::path::PathBuf) {
        *self
            .notice_root_for_test
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some(root);
    }

    /// Cancel the running benchmark.
    pub fn cancel_benchmark(&self) -> Result<(), CommandError> {
        let slot = self
            .benchmark_slot
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if let Some(running) = slot.as_ref() {
            running.cancel.store(true, Ordering::SeqCst);
        }
        Ok(())
    }

    fn link_opener(&self) -> Result<Arc<dyn LinkOpener + Send + Sync>, CommandError> {
        self.link_opener
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
            .ok_or_else(|| {
                CommandError::new(ErrorCode::LinkUnavailable, "no link opener is installed")
            })
    }

    fn notice_path(&self, relative: &str) -> PathBuf {
        #[cfg(test)]
        if let Some(root) = self
            .notice_root_for_test
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
        {
            return root.join(relative);
        }
        #[cfg(debug_assertions)]
        {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join(relative)
        }
        #[cfg(not(debug_assertions))]
        {
            let bundled = self.exe_dir.join("resources").join(relative);
            if bundled.is_file() {
                bundled
            } else {
                self.exe_dir.join(relative)
            }
        }
    }

    /// Open one fixed link or notice file.
    pub fn open_link(&self, link: LinkId) -> Result<(), CommandError> {
        let opener = self.link_opener()?;
        let url = match link {
            LinkId::ApolloSource => Some(APOLLO_SOURCE_URL),
            LinkId::ApolloModel => Some(APOLLO_MODEL_URL),
            LinkId::CcBySa4 => Some(CC_BY_SA_4_URL),
            LinkId::MelomaeSource => Some(MELOMAE_SOURCE_URL),
            LinkId::MelomaeWebsite => Some(MELOMAE_WEBSITE_URL),
            LinkId::WhiteLicoriceProfile => Some(WHITE_LICORICE_PROFILE_URL),
            LinkId::Gpl3 => Some(GPL3_URL),
            LinkId::VcRedist => Some(VC_REDIST_URL),
            LinkId::ThirdPartyNotices | LinkId::ModelNotice | LinkId::LicenseExceptions => None,
        };
        if let Some(url) = url {
            return opener
                .open_url(url)
                .map_err(|error| CommandError::new(ErrorCode::LinkUnavailable, error));
        }
        let relative = match link {
            LinkId::ThirdPartyNotices => "THIRD_PARTY_NOTICES.md",
            LinkId::ModelNotice => "models/NOTICE.md",
            LinkId::LicenseExceptions => "LICENSE-EXCEPTIONS",
            _ => unreachable!("url links returned above"),
        };
        let path = self.notice_path(relative);
        if !path.is_file() {
            return Err(CommandError::new(
                ErrorCode::LinkUnavailable,
                format!("notice file does not exist: {}", path.display()),
            ));
        }
        opener
            .open_path(&path)
            .map_err(|error| CommandError::new(ErrorCode::LinkUnavailable, error))
    }

    /// Open one NVIDIA agreement link.
    pub fn open_cuda_agreement(&self, index: usize) -> Result<(), CommandError> {
        let opener = self.link_opener()?;
        let agreement = super::cuda::platform_agreements()
            .get(index)
            .copied()
            .ok_or_else(|| {
                CommandError::new(
                    ErrorCode::LinkUnavailable,
                    format!("no NVIDIA agreement at index {index}"),
                )
            })?;
        opener
            .open_url(agreement.url)
            .map_err(|error| CommandError::new(ErrorCode::LinkUnavailable, error))
    }

    /// Open the licenses folder of the installed CUDA library set.
    pub fn open_cuda_licenses(&self) -> Result<(), CommandError> {
        let opener = self.link_opener()?;
        let lib_dir = self.installed_cuda_lib_dir().ok_or_else(|| {
            CommandError::new(
                ErrorCode::LinkUnavailable,
                "no installed CUDA library set exists",
            )
        })?;
        let licenses = lib_dir.join("licenses");
        if !licenses.is_dir() {
            return Err(CommandError::new(
                ErrorCode::LinkUnavailable,
                format!("licenses folder does not exist: {}", licenses.display()),
            ));
        }
        opener
            .open_path(&licenses)
            .map_err(|error| CommandError::new(ErrorCode::LinkUnavailable, error))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::types::*;
    use crate::bridge::{BridgeService, CollectSink, EXPECTED_MODEL_SHA256};
    use melomae_core::inference::{
        BackendOpener, Device, InferenceError, OnnxOpener, RestoreBackend, RestoreOutcome,
        RestoreProgress, RestoreSettings,
    };
    #[cfg(windows)]
    use melomae_core::inference::{SystemRuntimeCheck, SystemRuntimeState};
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    struct TempDir {
        root: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let root = std::env::temp_dir().join(format!(
                "melomae-bm-{label}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).expect("create temp root");
            Self { root }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn service_in(work: &TempDir) -> Arc<BridgeService> {
        let service = Arc::new(
            BridgeService::new(
                work.root.join("melomae.db"),
                work.root.join("exe"),
                work.root.join("cache"),
            )
            .expect("service opens"),
        );
        service.set_test_chunk_seconds(4.0);
        service.set_test_nvidia_gpu(true);
        service
    }

    fn seed_gpu(service: &BridgeService, available: bool) {
        let model_path = service.resolve_model_path();
        let runtime_path = service.batch_runtime_path();
        *service.gpu_cache.lock().expect("gpu cache") = Some(crate::bridge::GpuCacheEntry {
            model: (
                model_path.clone(),
                crate::bridge::file_fingerprint(&model_path),
            ),
            runtime: (
                runtime_path.clone(),
                crate::bridge::file_fingerprint(&runtime_path),
            ),
            available,
        });
    }

    #[derive(Clone)]
    struct FakeBackend {
        calls: Arc<AtomicUsize>,
        chunks: usize,
        delay: Duration,
        first_delay: Duration,
        fail: bool,
        panic: bool,
    }

    impl RestoreBackend for FakeBackend {
        fn restore(
            &self,
            channels: &[Vec<f32>],
            _settings: &RestoreSettings,
            progress: &mut dyn FnMut(RestoreProgress),
            cancel: &AtomicBool,
        ) -> Result<RestoreOutcome, InferenceError> {
            if self.first_delay > Duration::ZERO && self.calls.load(Ordering::SeqCst) == 0 {
                std::thread::sleep(self.first_delay);
            }
            for chunk in 0..self.chunks {
                if cancel.load(Ordering::Relaxed) {
                    return Ok(RestoreOutcome::Cancelled);
                }
                progress(RestoreProgress {
                    chunk,
                    chunks: self.chunks,
                    channel: 0,
                });
                self.calls.fetch_add(1, Ordering::SeqCst);
                if !self.delay.is_zero() {
                    std::thread::sleep(self.delay);
                }
                if self.fail {
                    return Err(InferenceError::Run("fake run failure".to_string()));
                }
                if self.panic {
                    panic!("fake benchmark backend panic");
                }
            }
            if cancel.load(Ordering::Relaxed) {
                return Ok(RestoreOutcome::Cancelled);
            }
            Ok(RestoreOutcome::Complete(channels.to_vec()))
        }
    }

    struct FakeOpener {
        devices: Arc<Mutex<Vec<Device>>>,
        backend: FakeBackend,
        fail_cpu: bool,
        fail_gpu: bool,
        panic_gpu_open: bool,
        vram: Option<u64>,
    }

    impl FakeOpener {
        fn new(chunks: usize, delay: Duration) -> Self {
            Self {
                devices: Arc::new(Mutex::new(Vec::new())),
                backend: FakeBackend {
                    calls: Arc::new(AtomicUsize::new(0)),
                    chunks,
                    delay,
                    first_delay: Duration::ZERO,
                    fail: false,
                    panic: false,
                },
                fail_cpu: false,
                fail_gpu: false,
                panic_gpu_open: false,
                vram: Some(6 * 1024 * 1024 * 1024),
            }
        }
    }

    impl BackendOpener for FakeOpener {
        fn gpu_available(&self) -> bool {
            true
        }

        fn open(&self, device: Device) -> Result<Box<dyn RestoreBackend>, InferenceError> {
            self.devices.lock().expect("devices lock").push(device);
            match device {
                Device::Cpu if self.fail_cpu => Err(InferenceError::ProviderStart(
                    "fake cpu open failure".to_string(),
                )),
                Device::Gpu if self.fail_gpu => Err(InferenceError::ProviderStart(
                    "fake gpu open failure".to_string(),
                )),
                Device::Gpu if self.panic_gpu_open => panic!("fake gpu open panic"),
                _ => Ok(Box::new(self.backend.clone())),
            }
        }

        fn gpu_vram_bytes(&self) -> Option<u64> {
            self.vram
        }
    }

    type StageSink = Arc<dyn Fn(BenchmarkStage) + Send + Sync>;
    type StageRecorder = (Arc<Mutex<Vec<BenchmarkStage>>>, StageSink);

    fn stage_sink() -> StageRecorder {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_in = seen.clone();
        let sink = Arc::new(move |stage: BenchmarkStage| {
            seen_in.lock().expect("stages lock").push(stage);
        });
        (seen, sink)
    }

    #[test]
    fn setup_state_starts_empty_and_stores_steps_in_order_across_restart() {
        let work = TempDir::new("state");
        let service = service_in(&work);
        let first = service.get_setup().expect("setup reads");
        assert!(first.completed_steps.is_empty());
        assert!(first.benchmark.is_none());

        service
            .complete_setup_step(SetupStep::Benchmark)
            .expect("benchmark step stores");
        let after = service
            .complete_setup_step(SetupStep::Caveat)
            .expect("caveat step stores");
        assert_eq!(
            after.completed_steps,
            vec![SetupStep::Caveat, SetupStep::Benchmark]
        );
        let again = service
            .complete_setup_step(SetupStep::Caveat)
            .expect("repeat step is idempotent");
        assert_eq!(again.completed_steps, after.completed_steps);

        let reopened = service_in(&work);
        let persisted = reopened.get_setup().expect("setup reads after restart");
        assert_eq!(persisted.completed_steps, after.completed_steps);
    }

    #[test]
    fn estimate_four_minute_minutes_uses_the_chunk_schedule() {
        assert_eq!(estimate_four_minute_minutes(2.0, 4.0, 1.0, 1.0), 8.0);
        assert_eq!(estimate_four_minute_minutes(2.0, 17.0, 1.0, 1.0), 4.8);
        assert_ne!(estimate_four_minute_minutes(2.0, 4.0, 1.0, 1.0), 4.0);
    }

    #[test]
    fn estimate_from_timed_windows_scales_full_windows_and_counts_the_excess_once() {
        // Two timed windows in 1.3 s at chunk 6 s: 48 windows in four
        // minutes give 31.2 s, which rounds to 0.5 minutes.
        assert_eq!(estimate_from_timed_windows(1.3, 2, 0.0, 6.0, 1.0, 1.0), 0.5);
        // A 9 s first-window excess adds once: 40.2 s rounds to 0.7.
        assert_eq!(estimate_from_timed_windows(1.3, 2, 9.0, 6.0, 1.0, 1.0), 0.7);
        // A negative excess counts as zero.
        assert_eq!(
            estimate_from_timed_windows(1.3, 2, -3.0, 6.0, 1.0, 1.0),
            0.5
        );
    }

    #[test]
    fn benchmark_runs_cpu_and_sends_stages_without_gpu() {
        let work = TempDir::new("bench-cpu");
        let service = service_in(&work);
        seed_gpu(&service, false);
        let opener = Arc::new(FakeOpener::new(2, Duration::from_millis(50)));
        let (stages, sink) = stage_sink();
        let view = service
            .run_benchmark_with_opener(sink, opener.clone())
            .expect("cpu benchmark succeeds");
        assert!(view.cpu_minutes > 0.0, "cpu minutes: {}", view.cpu_minutes);
        assert_eq!(view.gpu_minutes, None);
        assert_eq!(view.gpu_failed, None);
        assert_eq!(view.measured_at.len(), 20, "ISO 8601: {}", view.measured_at);
        assert!(view.measured_at.ends_with('Z'));
        assert_eq!(*opener.devices.lock().expect("devices"), vec![Device::Cpu]);
        assert_eq!(
            *stages.lock().expect("stages"),
            vec![BenchmarkStage::Opening, BenchmarkStage::Cpu]
        );
        let stored = service.get_setup().expect("setup reads").benchmark;
        assert_eq!(stored, Some(view));
    }

    #[test]
    fn gpu_runs_when_available_and_a_gpu_failure_gives_cpu_result_and_gpu_failed() {
        let work = TempDir::new("bench-gpu");
        let service = service_in(&work);
        seed_gpu(&service, true);
        let opener = Arc::new(FakeOpener::new(1, Duration::from_millis(50)));
        let (stages, sink) = stage_sink();
        let view = service
            .run_benchmark_with_opener(sink, opener.clone())
            .expect("gpu benchmark succeeds");
        assert!(view.cpu_minutes > 0.0);
        assert!(view.gpu_minutes.is_some());
        assert_eq!(view.gpu_failed, None);
        assert_eq!(
            *opener.devices.lock().expect("devices"),
            vec![Device::Cpu, Device::Gpu]
        );
        assert_eq!(
            *stages.lock().expect("stages"),
            vec![
                BenchmarkStage::Opening,
                BenchmarkStage::Cpu,
                BenchmarkStage::Gpu
            ]
        );

        let mut failing = FakeOpener::new(1, Duration::from_millis(50));
        failing.fail_gpu = true;
        let failing = Arc::new(failing);
        let (_, sink) = stage_sink();
        let view = service
            .run_benchmark_with_opener(sink, failing)
            .expect("gpu failure keeps the cpu result");
        assert!(view.cpu_minutes > 0.0);
        assert_eq!(view.gpu_minutes, None);
        assert_eq!(view.gpu_failed.as_deref(), Some(GPU_FAILED_MESSAGE));
    }

    #[test]
    fn a_gpu_panic_keeps_the_cpu_result_and_gives_gpu_failed() {
        let work = TempDir::new("bench-gpu-panic");
        let service = service_in(&work);
        seed_gpu(&service, true);
        let mut opener = FakeOpener::new(1, Duration::from_millis(50));
        opener.panic_gpu_open = true;
        let (_, sink) = stage_sink();
        let view = service
            .run_benchmark_with_opener(sink, Arc::new(opener))
            .expect("a gpu panic keeps the cpu result");
        assert!(view.cpu_minutes > 0.0);
        assert_eq!(view.gpu_minutes, None);
        assert_eq!(view.gpu_failed.as_deref(), Some(GPU_FAILED_MESSAGE));
        assert!(
            !service.benchmark_running(),
            "slot must clear after the panic"
        );
    }

    /// A CPU backend that panics in the restore and records its drop.
    struct PanicCpuBackend {
        events: Arc<Mutex<Vec<String>>>,
    }

    impl Drop for PanicCpuBackend {
        fn drop(&mut self) {
            self.events
                .lock()
                .expect("events lock")
                .push("cpu backend dropped".to_string());
        }
    }

    impl RestoreBackend for PanicCpuBackend {
        fn restore(
            &self,
            _channels: &[Vec<f32>],
            _settings: &RestoreSettings,
            _progress: &mut dyn FnMut(RestoreProgress),
            _cancel: &AtomicBool,
        ) -> Result<RestoreOutcome, InferenceError> {
            panic!("fake cpu benchmark panic");
        }
    }

    struct CpuPanicOpener {
        events: Arc<Mutex<Vec<String>>>,
        good: FakeBackend,
    }

    impl BackendOpener for CpuPanicOpener {
        fn gpu_available(&self) -> bool {
            true
        }

        fn open(&self, device: Device) -> Result<Box<dyn RestoreBackend>, InferenceError> {
            match device {
                Device::Cpu => Ok(Box::new(PanicCpuBackend {
                    events: self.events.clone(),
                })),
                _ => {
                    self.events
                        .lock()
                        .expect("events lock")
                        .push("gpu open".to_string());
                    Ok(Box::new(self.good.clone()))
                }
            }
        }

        fn gpu_vram_bytes(&self) -> Option<u64> {
            Some(6 * 1024 * 1024 * 1024)
        }
    }

    #[test]
    fn a_cpu_panic_keeps_the_gpu_result_and_releases_the_cpu_backend_first() {
        let work = TempDir::new("bench-cpu-panic");
        let service = service_in(&work);
        seed_gpu(&service, true);
        let events = Arc::new(Mutex::new(Vec::new()));
        let opener = Arc::new(CpuPanicOpener {
            events: events.clone(),
            good: FakeBackend {
                calls: Arc::new(AtomicUsize::new(0)),
                chunks: 1,
                delay: Duration::from_millis(10),
                first_delay: Duration::ZERO,
                fail: false,
                panic: false,
            },
        });
        let (_, sink) = stage_sink();
        let view = service
            .run_benchmark_with_opener(sink, opener)
            .expect("a cpu panic keeps the gpu result");
        assert_eq!(view.cpu_minutes, 0.0);
        assert_eq!(view.cpu_failed.as_deref(), Some(CPU_FAILED_MESSAGE));
        assert!(view.gpu_minutes.is_some(), "the gpu figure survives");
        assert_eq!(view.gpu_failed, None);
        let events = events.lock().expect("events lock");
        let dropped = events
            .iter()
            .position(|event| event == "cpu backend dropped")
            .expect("the cpu backend drops");
        let gpu_open = events
            .iter()
            .position(|event| event == "gpu open")
            .expect("the gpu stage runs");
        assert!(
            dropped < gpu_open,
            "the failed cpu try releases its backend before the gpu stage: {events:?}"
        );
        assert!(
            !service.benchmark_running(),
            "slot must clear after the panic"
        );
    }

    /// A backend that sleeps once per inference call, like the real
    /// engine: a whole-file input costs one call per channel, a
    /// chunked input costs one call per window per channel.
    struct WindowSleepBackend {
        sleep: Duration,
    }

    impl RestoreBackend for WindowSleepBackend {
        fn restore(
            &self,
            channels: &[Vec<f32>],
            settings: &RestoreSettings,
            progress: &mut dyn FnMut(RestoreProgress),
            cancel: &AtomicBool,
        ) -> Result<RestoreOutcome, InferenceError> {
            let frames = channels.first().map_or(0, Vec::len);
            let windows = match settings.chunk_sizes() {
                Ok(Some(sizes)) if frames > sizes.chunk => {
                    let hop = (sizes.chunk - sizes.overlap).max(1);
                    let mut count = 1usize;
                    let mut start = 0usize;
                    while start + sizes.chunk < frames {
                        start += hop;
                        count += 1;
                    }
                    count
                }
                _ => 1,
            };
            for (channel, _) in channels.iter().enumerate() {
                for chunk in 0..windows {
                    if cancel.load(Ordering::Relaxed) {
                        return Ok(RestoreOutcome::Cancelled);
                    }
                    progress(RestoreProgress {
                        chunk,
                        chunks: windows,
                        channel,
                    });
                    std::thread::sleep(self.sleep);
                }
            }
            if cancel.load(Ordering::Relaxed) {
                return Ok(RestoreOutcome::Cancelled);
            }
            Ok(RestoreOutcome::Complete(channels.to_vec()))
        }
    }

    struct WindowSleepOpener {
        sleep: Duration,
    }

    impl BackendOpener for WindowSleepOpener {
        fn gpu_available(&self) -> bool {
            true
        }

        fn open(&self, _device: Device) -> Result<Box<dyn RestoreBackend>, InferenceError> {
            Ok(Box::new(WindowSleepBackend { sleep: self.sleep }))
        }

        fn gpu_vram_bytes(&self) -> Option<u64> {
            Some(6 * 1024 * 1024 * 1024)
        }
    }

    #[test]
    fn the_gpu_estimate_times_full_chunks_not_the_tiny_input() {
        let work = TempDir::new("bench-gpu-chunk-time");
        let service = service_in(&work);
        seed_gpu(&service, true);
        let opener = Arc::new(WindowSleepOpener {
            sleep: Duration::from_millis(100),
        });
        let (_, sink) = stage_sink();
        let view = service
            .run_benchmark_with_opener(sink, opener)
            .expect("the benchmark succeeds");
        let gpu_minutes = view.gpu_minutes.expect("the gpu figure exists");
        // One inference sleeps 100 ms. A full stereo window is two
        // inferences (0.2 s) and a 4 minute track at the test chunk
        // holds 80 windows, so the estimate sits near 0.3 minutes.
        // Scaling the tiny 2 s input instead reads about 0.8.
        assert!(
            gpu_minutes > 0.0 && gpu_minutes < 0.5,
            "the gpu estimate times full chunks: {gpu_minutes}"
        );
    }

    #[test]
    fn a_panic_in_the_gpu_probe_keeps_the_cpu_figure() {
        let work = TempDir::new("bench-probe-panic");
        let service = service_in(&work);
        service.set_gpu_availability_for_test(Arc::new(|| panic!("fake gpu probe panic")));
        let opener = Arc::new(FakeOpener::new(1, Duration::from_millis(200)));
        let (_, sink) = stage_sink();
        let view = service
            .run_benchmark_with_opener(sink, opener.clone())
            .expect("a probe panic keeps the cpu figure");
        assert!(view.cpu_minutes > 0.0, "the cpu figure survives");
        assert_eq!(view.cpu_failed, None);
        assert_eq!(view.gpu_minutes, None);
        assert_eq!(
            view.gpu_failed.as_deref(),
            Some(GPU_FAILED_MESSAGE),
            "the probe panic reads as a gpu failure"
        );
        assert_eq!(
            *opener.devices.lock().expect("devices"),
            vec![Device::Cpu],
            "no gpu open follows the probe panic"
        );
        let stored = service.get_setup().expect("setup reads").benchmark;
        assert_eq!(stored, Some(view), "the cpu figure is stored");
        assert!(
            !service.benchmark_running(),
            "slot must clear after the probe panic"
        );
    }

    /// An opener that counts resume-parts reads. The benchmark must
    /// never ask, so it can never write a resume file.
    struct CountingResumeOpener {
        resume_calls: Arc<AtomicUsize>,
        backend: FakeBackend,
    }

    impl BackendOpener for CountingResumeOpener {
        fn gpu_available(&self) -> bool {
            false
        }

        fn open(&self, _device: Device) -> Result<Box<dyn RestoreBackend>, InferenceError> {
            Ok(Box::new(self.backend.clone()))
        }

        fn resume_parts(&self) -> melomae_core::inference::ResumeParts {
            self.resume_calls.fetch_add(1, Ordering::Relaxed);
            melomae_core::inference::ResumeParts::default()
        }
    }

    #[test]
    fn the_speed_test_writes_no_resume_file() {
        let work = TempDir::new("bench-no-resume");
        let service = service_in(&work);
        let resume_calls = Arc::new(AtomicUsize::new(0));
        let opener = Arc::new(CountingResumeOpener {
            resume_calls: resume_calls.clone(),
            backend: FakeBackend {
                calls: Arc::new(AtomicUsize::new(0)),
                chunks: 1,
                delay: Duration::from_millis(10),
                first_delay: Duration::ZERO,
                fail: false,
                panic: false,
            },
        });
        let (_, sink) = stage_sink();
        service
            .run_benchmark_with_opener(sink, opener)
            .expect("the benchmark succeeds");
        assert_eq!(
            resume_calls.load(Ordering::Relaxed),
            0,
            "the benchmark never reads resume parts"
        );
        let resume_dir = work.root.join("resume");
        assert!(
            !resume_dir.exists()
                || fs::read_dir(&resume_dir)
                    .expect("resume dir reads")
                    .next()
                    .is_none(),
            "the speed test writes no resume file"
        );
    }

    /// The production benchmark against the real model and the pinned
    /// CUDA runtime. Ignored by default: run explicitly in a heavy
    /// slot, for example with `MELOMAE_CUDA_LIB_DIR` pointing at the
    /// installed library folder.
    #[test]
    #[ignore = "needs the real model and the CUDA runtime"]
    fn real_speed_test_with_the_pinned_cuda_runtime() {
        let lib_dir = std::env::var_os("MELOMAE_CUDA_LIB_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(
                    r"D:\Creative Corner\Projects\Software\melomae\.cache\cuda\v1.31.1-cuda12\lib",
                )
            });
        let runtime = lib_dir.join(crate::bridge::runtime_library_name());
        let model = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("models")
            .join("apollo.onnx");
        if !runtime.is_file() || !model.is_file() {
            eprintln!(
                "skipping real speed test: runtime {} or model {} missing",
                runtime.display(),
                model.display()
            );
            return;
        }
        let work = TempDir::new("real-bench");
        let service = Arc::new(
            BridgeService::new(
                work.root.join("melomae.db"),
                work.root.join("exe"),
                work.root.join("cache"),
            )
            .expect("service opens"),
        );
        seed_gpu(&service, true);
        let opener = Arc::new(OnnxOpener::new(runtime, model));
        let (_, sink) = stage_sink();
        let started = Instant::now();
        let view = service
            .run_benchmark_with_opener(sink, opener)
            .expect("the real benchmark succeeds");
        eprintln!(
            "REALBENCH cpu_minutes={} gpu_minutes={:?} gpu_failed={:?} cpu_failed={:?} wall={:.1}s",
            view.cpu_minutes,
            view.gpu_minutes,
            view.gpu_failed,
            view.cpu_failed,
            started.elapsed().as_secs_f64()
        );
        assert!(view.cpu_minutes > 0.0, "the cpu figure exists");
        assert!(view.gpu_minutes.is_some(), "the gpu figure exists");
    }

    #[test]
    fn benchmark_never_tries_the_gpu_after_a_decline() {
        let work = TempDir::new("bench-decline");
        let service = service_in(&work);
        let lib_dir = work
            .root
            .join("cache")
            .join(melomae_core::cuda_download::default_plan().tag)
            .join("lib");
        fs::create_dir_all(&lib_dir).expect("cuda lib dir creates");
        let cuda_runtime = lib_dir.join(crate::bridge::runtime_library_name());
        fs::write(&cuda_runtime, b"cuda runtime").expect("cuda runtime writes");
        let model_path = service.resolve_model_path();
        *service.gpu_cache.lock().expect("gpu cache") = Some(crate::bridge::GpuCacheEntry {
            model: (
                model_path.clone(),
                crate::bridge::file_fingerprint(&model_path),
            ),
            runtime: (
                cuda_runtime.clone(),
                crate::bridge::file_fingerprint(&cuda_runtime),
            ),
            available: true,
        });
        let opener = Arc::new(FakeOpener::new(1, Duration::from_millis(50)));
        let (_, sink) = stage_sink();
        let view = service
            .run_benchmark_with_opener(sink, opener.clone())
            .expect("benchmark succeeds on the cpu");
        assert_eq!(view.gpu_minutes, None, "no gpu try after a decline");
        assert_eq!(*opener.devices.lock().expect("devices"), vec![Device::Cpu]);
    }

    #[test]
    fn benchmark_starters_released_together_leave_exactly_one_winner() {
        let work = TempDir::new("bench-barrier");
        let service = service_in(&work);
        seed_gpu(&service, false);
        let input_dir = work.root.join("in");
        fs::create_dir_all(&input_dir).expect("input dir");
        let input_file = input_dir.join("song.wav");
        fs::write(&input_file, b"fake").expect("input file");
        let output_dir = work.root.join("out");
        fs::create_dir_all(&output_dir).expect("output dir");
        let patch =
            serde_json::json!({ "output_folder": output_dir.to_string_lossy().into_owned() });
        service
            .set_settings(patch.as_object().expect("object"))
            .expect("output folder saves");
        let path_text = input_file.to_string_lossy().into_owned();
        service
            .store_retry(|store| {
                store.upsert_triage_item(&melomae_core::store::TriageItem {
                    path: path_text.clone(),
                    scan_root: Some(input_dir.to_string_lossy().into_owned()),
                    size_bytes: 4,
                    modified_at: 0,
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
            .expect("row seeds");
        let item = BatchItemInput {
            input_root: input_dir.to_string_lossy().into_owned(),
            input_path: path_text,
            restore_enabled: false,
        };
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let bench_service = service.clone();
        let bench_barrier = barrier.clone();
        let bench_thread = std::thread::spawn(move || {
            let opener = Arc::new(FakeOpener::new(1, Duration::from_millis(20)));
            let (_, sink) = stage_sink();
            bench_barrier.wait();
            bench_service.run_benchmark_with_opener(sink, opener)
        });
        let batch_service = service.clone();
        let batch_barrier = barrier.clone();
        let batch_thread = std::thread::spawn(move || {
            let opener = Arc::new(FakeOpener::new(1, Duration::ZERO));
            batch_barrier.wait();
            batch_service.start_batch_with_opener(
                vec![item],
                opener,
                Arc::new(CollectSink::default()),
            )
        });
        let bench_result = bench_thread.join().expect("benchmark thread");
        let batch_result = batch_thread.join().expect("batch thread");
        assert_ne!(
            bench_result.is_ok(),
            batch_result.is_ok(),
            "exactly one starter wins: bench={bench_result:?} batch={batch_result:?}"
        );
        if let Err(error) = &bench_result {
            assert_eq!(error.code, ErrorCode::BatchAlreadyRunning);
        }
        if let Err(error) = &batch_result {
            assert_eq!(error.code, ErrorCode::BenchmarkRunning);
        }
    }

    #[test]
    fn cpu_failure_still_runs_the_gpu_stage() {
        let work = TempDir::new("bench-cpu-fail-gpu");
        let service = service_in(&work);
        seed_gpu(&service, true);
        let mut opener = FakeOpener::new(1, Duration::from_millis(50));
        opener.fail_cpu = true;
        let (_, sink) = stage_sink();
        let view = service
            .run_benchmark_with_opener(sink, Arc::new(opener))
            .expect("the gpu figure survives a cpu failure");
        assert_eq!(view.cpu_failed.as_deref(), Some(CPU_FAILED_MESSAGE));
        assert_eq!(view.cpu_minutes, 0.0);
        assert!(view.gpu_minutes.is_some(), "the gpu stage ran");
    }

    #[test]
    fn the_first_restore_cost_stays_out_of_the_estimate() {
        let work = TempDir::new("bench-warmup");
        let service = service_in(&work);
        seed_gpu(&service, false);
        let mut opener = FakeOpener::new(1, Duration::from_millis(50));
        opener.backend.first_delay = Duration::from_millis(450);
        let (_, sink) = stage_sink();
        let view = service
            .run_benchmark_with_opener(sink, Arc::new(opener))
            .expect("benchmark succeeds");
        let steady = estimate_four_minute_minutes(0.05, 4.0, 1.0, 1.0);
        let contaminated = estimate_four_minute_minutes(0.50, 4.0, 1.0, 1.0);
        assert!(view.cpu_minutes > 0.0, "cpu minutes: {}", view.cpu_minutes);
        assert!(
            view.cpu_minutes < contaminated * 0.5,
            "the warmup cost must not scale: cpu={} steady={steady} contaminated={contaminated}",
            view.cpu_minutes
        );
        assert!(
            view.cpu_minutes > steady * 0.5,
            "the steady cost counts: cpu={} steady={steady}",
            view.cpu_minutes
        );
    }

    #[test]
    fn concurrent_step_completions_both_land() {
        for round in 0..25 {
            let work = TempDir::new(&format!("steps-race-{round}"));
            let service = service_in(&work);
            let barrier = Arc::new(std::sync::Barrier::new(2));
            let first = service.clone();
            let first_barrier = barrier.clone();
            let first_thread = std::thread::spawn(move || {
                first_barrier.wait();
                first.complete_setup_step(SetupStep::Caveat)
            });
            let second = service.clone();
            let second_barrier = barrier.clone();
            let second_thread = std::thread::spawn(move || {
                second_barrier.wait();
                second.complete_setup_step(SetupStep::Benchmark)
            });
            first_thread
                .join()
                .expect("first thread")
                .expect("first completes");
            second_thread
                .join()
                .expect("second thread")
                .expect("second completes");
            let view = service.get_setup().expect("setup reads");
            assert!(
                view.completed_steps.contains(&SetupStep::Caveat)
                    && view.completed_steps.contains(&SetupStep::Benchmark),
                "round {round} lost a step: {:?}",
                view.completed_steps
            );
        }
    }

    #[test]
    fn unknown_stored_step_words_survive_a_completion() {
        let work = TempDir::new("steps-unknown");
        let service = service_in(&work);
        service
            .store_retry(|store| {
                store.set_setting(SETTING_SETUP_STEPS, "benchmark,banana,caveat,caveat")
            })
            .expect("seed stored steps");
        let view = service.get_setup().expect("setup reads");
        assert_eq!(
            view.completed_steps,
            vec![SetupStep::Caveat, SetupStep::Benchmark]
        );
        service
            .complete_setup_step(SetupStep::OutputFolder)
            .expect("completion stores");
        let stored = service
            .store_retry(|store| store.setting(SETTING_SETUP_STEPS))
            .expect("stored text reads")
            .expect("stored text exists");
        assert!(
            stored.split(',').any(|word| word == "banana"),
            "the unknown word stays: {stored}"
        );
        let view = service.get_setup().expect("setup reads");
        assert_eq!(
            view.completed_steps,
            vec![
                SetupStep::Caveat,
                SetupStep::OutputFolder,
                SetupStep::Benchmark
            ]
        );
    }

    #[test]
    fn cancel_during_the_prerequisite_checks_stops_the_benchmark() {
        let work = TempDir::new("bench-prereq-cancel");
        let service = service_in(&work);
        let cancelling = service.clone();
        service.set_test_prereq_hook(Arc::new(move || {
            let _ = cancelling.cancel_benchmark();
        }));
        let (_, sink) = stage_sink();
        let error = service
            .run_benchmark(sink)
            .expect_err("a cancel in the checks stops the run");
        assert_eq!(error.code, ErrorCode::Cancelled);
    }

    #[test]
    fn benchmark_and_batch_refuse_each_other() {
        let work = TempDir::new("bench-batch");
        let service = service_in(&work);
        seed_gpu(&service, false);
        service
            .claim_run(41, ClaimKind::Batch)
            .expect("batch claim");
        let opener = Arc::new(FakeOpener::new(1, Duration::ZERO));
        let (_, sink) = stage_sink();
        let error = service
            .run_benchmark_with_opener(sink, opener.clone())
            .expect_err("benchmark must refuse beside a batch");
        assert_eq!(error.code, ErrorCode::BatchAlreadyRunning);
        service.release_run(41);

        service
            .claim_run(42, ClaimKind::Benchmark)
            .expect("benchmark claim");
        let input_dir = work.root.join("in");
        fs::create_dir_all(&input_dir).expect("input dir");
        let input_file = input_dir.join("a.flac");
        fs::write(&input_file, b"fake").expect("input file");
        let output_dir = work.root.join("out");
        fs::create_dir_all(&output_dir).expect("output dir");
        let patch =
            serde_json::json!({ "output_folder": output_dir.to_string_lossy().into_owned() });
        service
            .set_settings(patch.as_object().expect("object"))
            .expect("output folder saves");
        let item = BatchItemInput {
            input_root: input_dir.to_string_lossy().into_owned(),
            input_path: input_file.to_string_lossy().into_owned(),
            restore_enabled: true,
        };
        let error = service
            .start_batch_with_opener(vec![item], opener, Arc::new(CollectSink::default()))
            .expect_err("batch must refuse beside a benchmark");
        assert_eq!(error.code, ErrorCode::BenchmarkRunning);
        service.release_run(42);
    }

    #[test]
    fn cancel_stops_at_the_next_chunk_and_clears_the_slot() {
        let work = TempDir::new("bench-cancel");
        let service = service_in(&work);
        seed_gpu(&service, false);
        let opener = Arc::new(FakeOpener::new(5, Duration::from_millis(80)));
        let calls = opener.backend.calls.clone();
        let worker_service = service.clone();
        let (_, sink) = stage_sink();
        let handle =
            std::thread::spawn(move || worker_service.run_benchmark_with_opener(sink, opener));
        let deadline = Instant::now() + Duration::from_secs(5);
        while calls.load(Ordering::SeqCst) == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        service.cancel_benchmark().expect("cancel sets the flag");
        let result = handle.join().expect("benchmark thread");
        let error = result.expect_err("cancel must stop the benchmark");
        assert_eq!(error.code, ErrorCode::Cancelled);
        assert!(
            calls.load(Ordering::SeqCst) < 5,
            "cancel must stop before the last chunk"
        );
        assert!(!service.benchmark_running(), "slot must clear after cancel");
    }

    #[test]
    fn cpu_failure_gives_benchmark_failed() {
        let work = TempDir::new("bench-fail");
        let service = service_in(&work);
        seed_gpu(&service, false);
        let mut opener = FakeOpener::new(1, Duration::ZERO);
        opener.fail_cpu = true;
        let (_, sink) = stage_sink();
        let error = service
            .run_benchmark_with_opener(sink, Arc::new(opener))
            .expect_err("cpu open failure must fail the benchmark");
        assert_eq!(error.code, ErrorCode::BenchmarkFailed);
        assert!(!service.benchmark_running());
    }

    #[test]
    fn benchmark_panic_and_backend_error_free_the_slot() {
        let work = TempDir::new("bench-panic");
        let service = service_in(&work);
        seed_gpu(&service, false);

        let mut panicking = FakeOpener::new(1, Duration::ZERO);
        panicking.backend.panic = true;
        let (_, sink) = stage_sink();
        let error = service
            .run_benchmark_with_opener(sink, Arc::new(panicking))
            .expect_err("panic must end the benchmark");
        assert_eq!(error.code, ErrorCode::BenchmarkFailed);
        assert!(!service.benchmark_running(), "slot must clear after panic");

        let mut failing = FakeOpener::new(1, Duration::ZERO);
        failing.backend.fail = true;
        let (_, sink) = stage_sink();
        let error = service
            .run_benchmark_with_opener(sink, Arc::new(failing))
            .expect_err("backend error must end the benchmark");
        assert_eq!(error.code, ErrorCode::BenchmarkFailed);
        assert!(!service.benchmark_running(), "slot must clear after error");
    }

    #[test]
    fn missing_or_changed_model_and_missing_runtime_give_typed_errors() {
        let work = TempDir::new("bench-files");
        let service = service_in(&work);
        let (_, sink) = stage_sink();
        let error = service
            .run_benchmark(sink.clone())
            .expect_err("missing model must fail");
        assert_eq!(error.code, ErrorCode::ModelMissing);

        let exe = work.root.join("exe");
        fs::create_dir_all(&exe).expect("exe dir");
        let model = exe.join("apollo.onnx");
        fs::write(&model, b"not the pinned model").expect("write bad model");
        let error = service
            .run_benchmark(sink.clone())
            .expect_err("changed model must fail");
        assert_eq!(error.code, ErrorCode::ModelHashMismatch);
        assert!(
            error.message.contains("pinned version"),
            "message: {}",
            error.message
        );
        assert!(error.detail.contains("hash"), "detail: {}", error.detail);

        let key = fs::metadata(&model)
            .ok()
            .and_then(|meta| meta.modified().ok().map(|mtime| (mtime, meta.len())));
        *service.model_cache.lock().expect("model cache") = Some((
            key,
            ModelView {
                state: ModelState::Ready,
                path: Some(model.to_string_lossy().into_owned()),
                expected_sha256: EXPECTED_MODEL_SHA256.to_string(),
                actual_sha256: Some(EXPECTED_MODEL_SHA256.to_string()),
            },
        ));
        let error = service
            .run_benchmark(sink)
            .expect_err("missing runtime must fail");
        assert_eq!(error.code, ErrorCode::RuntimeMissing);
    }

    #[cfg(windows)]
    #[test]
    fn a_missing_or_old_system_runtime_stops_the_benchmark_before_work() {
        let work = TempDir::new("bench-system-runtime");
        let service = service_in(&work);
        let exe = work.root.join("exe");
        fs::create_dir_all(&exe).expect("exe dir");
        fs::write(exe.join("onnxruntime.dll"), b"runtime placeholder").expect("runtime writes");
        *service.model_cache.lock().expect("model cache") = Some((
            None,
            ModelView {
                state: ModelState::Ready,
                path: Some("apollo.onnx".to_string()),
                expected_sha256: EXPECTED_MODEL_SHA256.to_string(),
                actual_sha256: Some(EXPECTED_MODEL_SHA256.to_string()),
            },
        ));
        for state in [SystemRuntimeState::Missing, SystemRuntimeState::TooOld] {
            let detail = format!("debug system runtime state: {state:?}");
            service.set_system_runtime_for_test(SystemRuntimeCheck {
                state,
                detail: detail.clone(),
            });
            let (_, sink) = stage_sink();
            let error = service
                .run_benchmark(sink)
                .expect_err("missing or old system runtime must stop the benchmark");
            assert_eq!(error.code, ErrorCode::SystemRuntimeMissing);
            assert_eq!(
                error.message,
                "The Microsoft Visual C++ runtime is missing or too old."
            );
            assert!(error.detail.contains(&detail), "detail: {}", error.detail);
            assert!(!error.message.to_lowercase().contains(".dll"));
            assert!(
                !service.benchmark_running(),
                "the benchmark slot must stay free"
            );
            assert!(
                service
                    .get_setup()
                    .expect("setup reads")
                    .completed_steps
                    .is_empty(),
                "a refused benchmark completes no setup step"
            );
            assert!(
                service
                    .get_setup()
                    .expect("setup reads")
                    .benchmark
                    .is_none(),
                "no benchmark result is stored"
            );
        }
    }

    struct FakeLinkOpener {
        urls: Mutex<Vec<String>>,
        paths: Mutex<Vec<PathBuf>>,
    }

    impl FakeLinkOpener {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                urls: Mutex::new(Vec::new()),
                paths: Mutex::new(Vec::new()),
            })
        }
    }

    impl LinkOpener for FakeLinkOpener {
        fn open_url(&self, url: &str) -> Result<(), String> {
            self.urls.lock().expect("urls").push(url.to_string());
            Ok(())
        }

        fn open_path(&self, path: &Path) -> Result<(), String> {
            self.paths.lock().expect("paths").push(path.to_path_buf());
            Ok(())
        }
    }

    #[test]
    fn links_open_fixed_urls_and_notice_files_and_cuda_agreements() {
        let work = TempDir::new("links");
        let service = service_in(&work);
        let error = service
            .open_link(LinkId::ApolloSource)
            .expect_err("no opener installed is link_unavailable");
        assert_eq!(error.code, ErrorCode::LinkUnavailable);

        let opener = FakeLinkOpener::new();
        service.set_link_opener(opener.clone());
        assert_eq!(
            MELOMAE_SOURCE_URL,
            "https://github.com/WhiteLicorice/melomae"
        );
        assert_eq!(
            MELOMAE_WEBSITE_URL,
            "https://whitelicorice.github.io/melomae/"
        );
        assert_eq!(
            WHITE_LICORICE_PROFILE_URL,
            "https://github.com/WhiteLicorice"
        );
        assert_eq!(VC_REDIST_URL, "https://aka.ms/vc14/vc_redist.x64.exe");
        assert!(
            serde_json::from_str::<LinkId>("\"https://example.com\"").is_err(),
            "a raw address is not a link id"
        );
        let cases = [
            (LinkId::ApolloSource, APOLLO_SOURCE_URL),
            (LinkId::ApolloModel, APOLLO_MODEL_URL),
            (LinkId::CcBySa4, CC_BY_SA_4_URL),
            (LinkId::MelomaeSource, MELOMAE_SOURCE_URL),
            (LinkId::MelomaeWebsite, MELOMAE_WEBSITE_URL),
            (LinkId::WhiteLicoriceProfile, WHITE_LICORICE_PROFILE_URL),
            (LinkId::Gpl3, GPL3_URL),
            (LinkId::VcRedist, VC_REDIST_URL),
        ];
        for (id, expected) in cases {
            service.open_link(id).expect("url link opens");
            assert_eq!(
                opener.urls.lock().expect("urls").last().map(String::as_str),
                Some(expected)
            );
        }

        let notices = work.root.join("notices");
        fs::create_dir_all(notices.join("models")).expect("notice dirs");
        fs::write(notices.join("THIRD_PARTY_NOTICES.md"), b"notices").expect("write notices");
        fs::write(notices.join("models").join("NOTICE.md"), b"model notice")
            .expect("write model notice");
        fs::write(notices.join("LICENSE-EXCEPTIONS"), b"exception").expect("write exception");
        service.set_notice_root_for_test(notices.clone());
        for (id, rel) in [
            (LinkId::ThirdPartyNotices, "THIRD_PARTY_NOTICES.md"),
            (LinkId::ModelNotice, "models/NOTICE.md"),
            (LinkId::LicenseExceptions, "LICENSE-EXCEPTIONS"),
        ] {
            service.open_link(id).expect("notice file opens");
            assert_eq!(
                opener.paths.lock().expect("paths").last(),
                Some(&notices.join(rel))
            );
        }
        fs::remove_file(notices.join("LICENSE-EXCEPTIONS")).expect("remove exception");
        let error = service
            .open_link(LinkId::LicenseExceptions)
            .expect_err("missing notice file is link_unavailable");
        assert_eq!(error.code, ErrorCode::LinkUnavailable);

        #[cfg(windows)]
        {
            service
                .open_cuda_agreement(0)
                .expect("first agreement opens");
            let expected = crate::bridge::cuda::platform_agreements()[0].url;
            assert_eq!(
                opener.urls.lock().expect("urls").last().map(String::as_str),
                Some(expected)
            );
        }
        #[cfg(not(windows))]
        {
            assert!(
                crate::bridge::cuda::platform_agreements().is_empty(),
                "the Linux plan holds no archive, so no agreement opens"
            );
        }
        let error = service
            .open_cuda_agreement(999)
            .expect_err("bad index is link_unavailable");
        assert_eq!(error.code, ErrorCode::LinkUnavailable);

        let error = service
            .open_cuda_licenses()
            .expect_err("no installed set is link_unavailable");
        assert_eq!(error.code, ErrorCode::LinkUnavailable);
        let plan = melomae_core::cuda_download::default_plan();
        let tag_dir = work.root.join("cache").join(&plan.tag);
        let lib_dir = tag_dir.join("lib");
        fs::create_dir_all(lib_dir.join("licenses")).expect("licenses dir");
        fs::write(lib_dir.join(crate::bridge::runtime_library_name()), b"fake")
            .expect("fake runtime");
        fs::write(lib_dir.join("onnxruntime_providers_cuda.dll"), b"fake").expect("fake provider");
        let marker: String = plan
            .archives
            .iter()
            .map(|archive| format!("{} {}\n", archive.file_name, archive.sha256))
            .collect();
        fs::write(tag_dir.join(".complete"), marker).expect("marker writes");
        service.open_cuda_licenses().expect("licenses folder opens");
        assert_eq!(
            opener.paths.lock().expect("paths").last(),
            Some(&lib_dir.join("licenses"))
        );
    }
}
