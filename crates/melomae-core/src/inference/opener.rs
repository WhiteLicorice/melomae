// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
//! The ONNX opener and the per device chunk choice (tasks 07, 08, and 17).
//!
//! The CLI restore command and the job pipeline call the same opener. It loads
//! the CPU backend, and the CUDA one when a provider is available, from a
//! caller given ONNX Runtime library and Apollo model path. It never builds a
//! second copy of the settings choice. The chooser for a device runs inside
//! [`chunk_settings`], so a fixed chunk skips the free memory read on every
//! device.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Mutex;

use super::chunk_budget::{
    file_reserve_bytes, predicted_gpu_host_peak_bytes, predicted_gpu_peak_bytes,
    predicted_peak_bytes, ChunkBudget, FileShape, MAX_CHUNK_SECONDS, MIN_CHUNK_SECONDS,
};
use super::onnx::tf32_outcome;
use super::resume::ResumeParts;
use super::{
    cuda_device_info, cuda_device_name, cuda_driver_version, cudnn_version, gpu_provider_available,
    load_onnx_backend, load_onnx_backend_on_device, runtime_version, BackendOpener, Device,
    InferenceError, RestoreBackend, RestoreSettings,
};

/// The execution provider option facts a resume key records (ticket 71). The loader
/// builds sessions with the memory arena and pattern off, and TF32 on only for the
/// tested GPU generation (task 65). Change this word list when the loader changes
/// either fact, because stored chunks from another configuration must not replay.
const EP_OPTIONS: &str = "arena-off,pattern-off,tf32=gpu-generation-rule,cudnn-default";

/// Opens the CPU restore backend, and the CUDA one when a provider is available.
///
/// Both devices load `apollo.onnx` through the caller given ONNX Runtime library. The GPU path
/// registers the CUDA execution provider (task 08). It needs the CUDA and cuDNN libraries, which
/// the GPU ONNX Runtime build keeps beside itself, so the folder of the library is the folder the
/// engine preloads. When the provider is not there, or fails to start, `open` reports
/// [`InferenceError::ProviderStart`], so the caller falls back to the CPU (SRS section 6.3).
pub struct OnnxOpener {
    /// The ONNX Runtime shared library.
    pub runtime: PathBuf,
    /// The Apollo ONNX model.
    pub model: PathBuf,
    /// The resume parts, read once and kept for every job of the batch. The model
    /// file hash and the GPU queries cost real work, so no job pays them twice.
    parts_cache: Mutex<Option<ResumeParts>>,
}

impl OnnxOpener {
    /// An opener for one runtime library and one model file.
    pub fn new(runtime: PathBuf, model: PathBuf) -> Self {
        Self {
            runtime,
            model,
            parts_cache: Mutex::new(None),
        }
    }

    /// The resume parts, computed on first use and then kept. A model hash read
    /// that fails gives an empty string, because the model load that follows fails
    /// on its own and no chunk gets stored under a wrong key. GPU queries that fail
    /// give empty strings and a TF32 outcome of off, which is also the loader
    /// fallback. The GPU facts describe the machine, so they ride in the key of
    /// CPU attempts too.
    fn resume_parts_cached(&self) -> ResumeParts {
        let mut held = self
            .parts_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if held.is_none() {
            let folder = self
                .cuda_folder()
                .map(|path| path.to_path_buf())
                .unwrap_or_default();
            *held = Some(ResumeParts {
                model_sha256: crate::decode::hash_file(&self.model, &AtomicBool::new(false))
                    .unwrap_or_default(),
                ort_version: runtime_version(&self.runtime).unwrap_or_default(),
                ep_options: EP_OPTIONS.to_string(),
                gpu_name: cuda_device_name(&folder).unwrap_or_default(),
                driver_version: cuda_driver_version(&folder)
                    .map(|version| version.to_string())
                    .unwrap_or_default(),
                cudnn_version: cudnn_version(&folder)
                    .map(|version| version.to_string())
                    .unwrap_or_default(),
                tf32: if tf32_outcome(&folder) { "on" } else { "off" }.to_string(),
            });
        }
        held.clone().expect("the parts slot was just filled")
    }

    /// The folder that holds the CUDA and cuDNN libraries, or `None` when the library has no
    /// parent directory.
    ///
    /// The GPU ONNX Runtime build keeps `onnxruntime_providers_cuda.dll` beside `onnxruntime.dll`,
    /// and `tools/fetch_cuda.py` (and, later, the app own download) puts the CUDA and cuDNN
    /// libraries in the same folder. So the parent of the runtime library is the folder to preload.
    pub fn cuda_folder(&self) -> Option<&Path> {
        self.runtime.parent()
    }
}

impl BackendOpener for OnnxOpener {
    fn gpu_vram_bytes(&self) -> Option<u64> {
        vram_bytes(self.cuda_folder())
    }

    fn resume_parts(&self) -> ResumeParts {
        self.resume_parts_cached()
    }

    fn gpu_available(&self) -> bool {
        self.cuda_folder()
            .is_some_and(|folder| gpu_provider_available(&self.runtime, folder))
    }

    fn open(&self, device: Device) -> Result<Box<dyn RestoreBackend>, InferenceError> {
        match device {
            Device::Cpu | Device::Auto => {
                Ok(Box::new(load_onnx_backend(&self.runtime, &self.model)?))
            }
            Device::Gpu => {
                let available = self
                    .cuda_folder()
                    .is_some_and(|folder| gpu_provider_available(&self.runtime, folder));
                if !available {
                    return Err(InferenceError::ProviderStart(format!(
                        "the CUDA execution provider is not available from the ONNX Runtime \
                         library `{}`",
                        self.runtime.display()
                    )));
                }
                Ok(Box::new(load_onnx_backend_on_device(
                    &self.runtime,
                    &self.model,
                    Device::Gpu,
                    self.cuda_folder(),
                )?))
            }
        }
    }
}

/// The free VRAM of the execution device, in bytes, or `None` when it cannot be read.
///
/// The query reads device 0 in CUDA order through the runtime library in the
/// CUDA folder (task 65 and task 53). The chooser then sizes the GPU chunk
/// from the free VRAM. When the query fails, the chooser uses the fixed
/// conservative chunk of `choose_gpu_chunk(None, ..)`.
pub fn vram_bytes(cuda_folder: Option<&Path>) -> Option<u64> {
    let folder = cuda_folder?;
    cuda_device_info(folder).map(|info| info.free_bytes)
}

/// The chunk a run uses.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ChunkChoice {
    /// The caller fixed the chunk. The free memory chooser did not run.
    Fixed(f64),
    /// The memory chooser picked the chunk at job start.
    Chosen(ChunkBudget),
}

impl ChunkChoice {
    /// The chunk duration the engine runs with, in seconds.
    pub fn seconds(self) -> f64 {
        match self {
            Self::Fixed(seconds) => seconds,
            Self::Chosen(budget) => budget.chunk_seconds as f64,
        }
    }

    /// The `chunk budget:` line, which describes the chunk the run uses.
    ///
    /// A fixed chunk has no budget or available memory numbers to report, because the run
    /// never read the free memory. The line keeps the file reserve and the predicted peak of
    /// the fixed chunk, so a measurement still states the memory it ran at. A GPU run names the
    /// GPU peak, because that is the memory the device will use (task 08 scope 5).
    pub fn describe(self, shape: FileShape, device: Device) -> String {
        match self {
            Self::Chosen(budget) => budget.to_string(),
            Self::Fixed(seconds) => {
                let reserve = file_reserve_bytes(shape);
                // The memory fit takes whole seconds, so the peak describes the
                // rounded chunk. The line names that chunk and keeps the fixed value.
                let peak = match device {
                    Device::Gpu => predicted_gpu_peak_bytes,
                    _ => predicted_peak_bytes,
                };
                let rounded = seconds.round() as u64;
                let predicted = peak(rounded);
                // The reserve is host memory. A CPU peak is host memory too, so
                // their sum is one footprint. A GPU peak is video memory, so the
                // GPU line names the two pools apart and prints no total.
                match device {
                    Device::Gpu => format!(
                        "chunk {rounded}s: reserve {reserve} bytes, predicted video memory peak \
                         {predicted} bytes for the {rounded} s chunk, host total {} bytes in \
                         host memory, fixed by --chunk-seconds ({seconds}s)",
                        reserve + predicted_gpu_host_peak_bytes(rounded)
                    ),
                    _ => format!(
                        "chunk {rounded}s: reserve {reserve} bytes, predicted inference peak \
                         {predicted} bytes for the {rounded} s chunk, total {} bytes, \
                         fixed by --chunk-seconds ({seconds}s)",
                        reserve + predicted
                    ),
                }
            }
        }
    }
}

/// The error for a fixed chunk value outside the chunk limits.
///
/// The value must be finite and between [`MIN_CHUNK_SECONDS`] and
/// [`MAX_CHUNK_SECONDS`] seconds, with both bounds included. The message names
/// the range.
pub fn chunk_override_error(seconds: f64) -> Option<String> {
    if seconds.is_finite()
        && (MIN_CHUNK_SECONDS as f64) <= seconds
        && seconds <= (MAX_CHUNK_SECONDS as f64)
    {
        None
    } else {
        Some(format!(
            "must be a number between {MIN_CHUNK_SECONDS} and {MAX_CHUNK_SECONDS} \
             seconds, got {seconds}"
        ))
    }
}

/// The chunk a run uses: the caller fixed value, or the chooser pick.
///
/// `choose` is the free memory chooser. It runs only when no fixed value is
/// given, so a fixed chunk cannot fail from the machine free memory. A fixed
/// value outside the chunk limits is an error, and the chooser does not run
/// for it.
pub fn chunk_choice(
    override_seconds: Option<f64>,
    choose: impl FnOnce() -> Result<ChunkBudget, InferenceError>,
) -> Result<ChunkChoice, InferenceError> {
    match override_seconds {
        Some(seconds) => match chunk_override_error(seconds) {
            Some(error) => Err(InferenceError::Settings(format!("--chunk-seconds {error}"))),
            None => Ok(ChunkChoice::Fixed(seconds)),
        },
        None => choose().map(ChunkChoice::Chosen),
    }
}

/// The restore settings for one device, and its `chunk budget:` line.
///
/// `choose` is the device free memory chooser. It runs only when no fixed
/// chunk is given, so a fixed chunk skips the chooser on the CPU and on the
/// GPU. The line describes the chunk the run uses with that device own
/// predicted peak.
pub fn chunk_settings(
    override_seconds: Option<f64>,
    shape: FileShape,
    device: Device,
    choose: impl FnOnce() -> Result<ChunkBudget, InferenceError>,
) -> Result<(RestoreSettings, String), InferenceError> {
    let choice = chunk_choice(override_seconds, choose)?;
    let settings = RestoreSettings {
        chunk_seconds: Some(choice.seconds()),
        overlap_seconds: OVERLAP_SECONDS,
        chunk_pad_seconds: CHUNK_PAD_SECONDS,
    };
    Ok((settings, choice.describe(shape, device)))
}

/// The crossfade duration between chunks (task 05 scope 4).
pub const OVERLAP_SECONDS: f64 = 1.0;

/// The audio inferred beyond each chunk edge and then discarded (task 05 scope 4).
pub const CHUNK_PAD_SECONDS: f64 = 1.0;
