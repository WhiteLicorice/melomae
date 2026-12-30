//! The ONNX Runtime model.
//!
//! The session loads `apollo.onnx` from a caller-given path. The model input
//! and output are both `(batch, channels, samples)` with dynamic axes, from the
//! task 01 export. This engine feeds one channel at a time.

use std::path::Path;

use ort::environment::Environment;
use ort::session::builder::GraphOptimizationLevel;
use ort::session::Session;
use ort::value::Tensor;

use super::{Device, InferenceError, Model, MODEL_INPUT, MODEL_OUTPUT};

/// The session options the engine builds a model session with.
///
/// The derived `Default` is `false` for both fields. It turns the ONNX Runtime
/// CPU memory arena off. Task 05 measured the arena growing the peak from about
/// 11 GB after the first chunk to 22 GB after the last on a 60 s input. With
/// the arena off the peak stays at the one-chunk prediction. The memory pattern
/// optimization goes with it, as the measured configuration.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OnnxOptions {
    /// Use the ONNX Runtime CPU memory arena.
    pub memory_arena: bool,
    /// Use the ONNX Runtime memory pattern optimization.
    pub memory_pattern: bool,
}

/// An ONNX Runtime session over `apollo.onnx`.
pub struct OnnxModel {
    session: Session,
}

impl OnnxModel {
    /// Load the model from a file path.
    ///
    /// The caller passes the process's ONNX Runtime environment and the resource path of
    /// the shipped app.
    pub fn load(environment: &Environment, path: &Path) -> Result<Self, InferenceError> {
        Self::load_with_options(environment, path, OnnxOptions::default())
    }

    /// Load the model with explicit session options.
    ///
    /// A measurement uses this to compare the CPU memory arena on and off.
    pub fn load_with_options(
        environment: &Environment,
        path: &Path,
        options: OnnxOptions,
    ) -> Result<Self, InferenceError> {
        Self::load_on_device(environment, path, options, Device::Cpu, None)
    }

    /// Load the model on the device that will run it (task 08).
    ///
    /// [`Device::Cpu`] and [`Device::Auto`] load the model over the CPU execution
    /// provider only. [`Device::Gpu`] preloads the CUDA and cuDNN libraries from
    /// `cuda_folder` and registers the CUDA execution provider ahead of the CPU
    /// one. The CUDA provider is registered with `error_on_failure`, so a provider
    /// that cannot start returns [`InferenceError::ProviderStart`] instead of
    /// falling back silently; the caller then retries on the CPU (SRS §6.3).
    pub fn load_on_device(
        environment: &Environment,
        path: &Path,
        options: OnnxOptions,
        device: Device,
        cuda_folder: Option<&Path>,
    ) -> Result<Self, InferenceError> {
        let mut builder = Session::builder(environment)
            .map_err(model_error)?
            .with_optimization_level(GraphOptimizationLevel::Level3)
            .map_err(model_error)?;
        match device {
            Device::Gpu => {
                let folder = cuda_folder.ok_or_else(|| {
                    InferenceError::ProviderStart(
                        "no CUDA library folder is configured for the GPU device".to_string(),
                    )
                })?;
                preload_cuda_dylibs(folder)?;
                // TF32 runs only on a tested generation (task 65). ONNX Runtime turns
                // `use_tf32` on by default, although the `ort` rc.15 doc comment says it
                // is off. With TF32 on, an RTX 5050 restore missed SRS §12.1 against
                // the CPU by a max abs of 0.263, so every other generation stays off.
                let tf32 = cuda_device_info(folder).is_some_and(|info| {
                    tf32_enabled(Some((
                        info.compute_capability_major,
                        info.compute_capability_minor,
                    )))
                });
                builder = builder
                    .with_execution_providers([
                        ort::ep::CUDA::default()
                            .with_tf32(tf32)
                            .build()
                            .error_on_failure(),
                        cpu_dispatch(options),
                    ])
                    .map_err(|error| InferenceError::ProviderStart(error.to_string()))?;
            }
            Device::Cpu | Device::Auto => {
                if !options.memory_arena {
                    builder = builder
                        .with_execution_providers([cpu_dispatch(options)])
                        .map_err(model_error)?;
                }
            }
        }
        if !options.memory_pattern {
            builder = builder.with_memory_pattern(false).map_err(model_error)?;
        }
        let session = builder.commit_from_file(path).map_err(model_error)?;
        Ok(Self { session })
    }
}

/// Whether TF32 may run on a compute capability (task 65).
///
/// The list holds only generations with parity numbers in a task record. An
/// unknown value gives `false`, so a failed query keeps TF32 off. To add a
/// generation, run the `inference_gpu` parity test with TF32 on for that GPU
/// and record the numbers in the task record first.
fn tf32_enabled(compute_capability: Option<(i32, i32)>) -> bool {
    matches!(compute_capability, Some((8, 6)))
}

/// The CPU execution provider with the engine's arena setting.
fn cpu_dispatch(options: OnnxOptions) -> ort::ep::ExecutionProviderDispatch {
    ort::ep::CPU::default()
        .with_arena_allocator(options.memory_arena)
        .build()
}

/// The CUDA 12 libraries the CUDA execution provider needs (task 63).
///
/// The engine runs the CUDA 12 build of ONNX Runtime with the CUDA 12 wheels that
/// `tools/fetch_cuda.py` pins. `ort` 2.0.0-rc.15 lists the CUDA 13 names in
/// `ort::ep::cuda::CUDA_DYLIBS`, so the engine keeps the CUDA 12 names that `ort`
/// 2.0.0-rc.13 listed. The cuDNN 9 names still come from `ort::ep::cuda::CUDNN_DYLIBS`.
#[cfg(windows)]
pub(crate) const CUDA_DYLIBS: &[&str] = &[
    "cudart64_12.dll",
    "cublasLt64_12.dll",
    "cublas64_12.dll",
    "cufft64_11.dll",
];
/// The CUDA 12 libraries the CUDA execution provider needs; see the Windows list.
#[cfg(not(windows))]
pub(crate) const CUDA_DYLIBS: &[&str] = &[
    "libcudart.so.12",
    "libcublasLt.so.12",
    "libcublas.so.12",
    "libnvrtc.so.12",
    "libcurand.so.10",
    "libcufft.so.11",
];

/// Preload the CUDA and cuDNN libraries the CUDA execution provider needs.
///
/// `folder` holds the CUDA and cuDNN dynamic libraries. The GPU ONNX Runtime build
/// and its `onnxruntime_providers_cuda.dll` sit in the same folder, so the provider
/// finds its dependencies. A library that does not load is a provider-start
/// failure, which the caller turns into a CPU fallback (SRS §6.3).
///
/// The function loads each library with `libloading` and keeps it in the process's
/// loaded-module list. It does not use `ort::ep::cuda::preload_dylibs`, because that
/// function builds an `ort::Error` when a library fails to load, and building an
/// `ort::Error` touches `ort`'s global API, which loads a default ONNX Runtime and
/// panics when no runtime is set up yet.
pub(crate) fn preload_cuda_dylibs(folder: &Path) -> Result<(), InferenceError> {
    add_to_dll_search_path(folder);
    for name in CUDA_DYLIBS.iter().chain(ort::ep::cuda::CUDNN_DYLIBS) {
        let path = folder.join(name);
        let library = unsafe { libloading::Library::new(path.as_os_str()) }.map_err(|error| {
            InferenceError::ProviderStart(format!(
                "the CUDA library `{}` did not load: {error}",
                path.display()
            ))
        })?;
        // Do not drop the handle: an unloaded library would leave the list again.
        std::mem::forget(library);
    }
    Ok(())
}

/// The CUDA device 0 properties the engine reads (tasks 65 and 53).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CudaDeviceInfo {
    /// The major part of the compute capability.
    pub compute_capability_major: i32,
    /// The minor part of the compute capability.
    pub compute_capability_minor: i32,
    /// The free video memory, in bytes.
    pub free_bytes: u64,
    /// The total video memory, in bytes.
    pub total_bytes: u64,
}

/// The `cudaDeviceAttr` value for the compute capability major part.
const CUDA_COMPUTE_CAPABILITY_MAJOR_ATTR: i32 = 75;
/// The `cudaDeviceAttr` value for the compute capability minor part.
const CUDA_COMPUTE_CAPABILITY_MINOR_ATTR: i32 = 76;

/// Read device 0 in CUDA order from the CUDA runtime library in `cuda_folder`.
///
/// The query uses the runtime library the provider already preloads. It sets
/// device 0 first, so it reads the device the CUDA provider uses. The runtime
/// applies `CUDA_VISIBLE_DEVICES`, so device 0 is the first visible device.
/// Any failed call gives `None`, and the caller keeps the safe fallback.
pub fn cuda_device_info(cuda_folder: &Path) -> Option<CudaDeviceInfo> {
    let cudart = CUDA_DYLIBS.iter().find(|name| name.contains("cudart"))?;
    let library = unsafe { libloading::Library::new(cuda_folder.join(cudart)) }.ok()?;
    let set_device: libloading::Symbol<unsafe extern "C" fn(i32) -> i32> =
        unsafe { library.get(b"cudaSetDevice") }.ok()?;
    let get_attribute: libloading::Symbol<unsafe extern "C" fn(*mut i32, i32, i32) -> i32> =
        unsafe { library.get(b"cudaDeviceGetAttribute") }.ok()?;
    let mem_get_info: libloading::Symbol<unsafe extern "C" fn(*mut usize, *mut usize) -> i32> =
        unsafe { library.get(b"cudaMemGetInfo") }.ok()?;
    if unsafe { set_device(0) } != 0 {
        return None;
    }
    let mut major = -1;
    if unsafe { get_attribute(&mut major, CUDA_COMPUTE_CAPABILITY_MAJOR_ATTR, 0) } != 0 {
        return None;
    }
    let mut minor = -1;
    if unsafe { get_attribute(&mut minor, CUDA_COMPUTE_CAPABILITY_MINOR_ATTR, 0) } != 0 {
        return None;
    }
    let mut free_bytes = 0usize;
    let mut total_bytes = 0usize;
    if unsafe { mem_get_info(&mut free_bytes, &mut total_bytes) } != 0 {
        return None;
    }
    Some(CudaDeviceInfo {
        compute_capability_major: major,
        compute_capability_minor: minor,
        free_bytes: free_bytes as u64,
        total_bytes: total_bytes as u64,
    })
}

/// Put `folder` on the DLL search path, once per process (Windows).
///
/// [`preload_cuda_dylibs`] loads every library of [`CUDA_DYLIBS`] and `CUDNN_DYLIBS` by
/// full path, but the cuDNN 9 frontend also loads `cudnn_engines_tensor_ir64_9.dll` at
/// run time by bare name. Windows resolves a bare name through the search path, not
/// through the folder of the library that asks for it, so the preload alone leaves the
/// engine sublibrary out. Without this folder on the path, a GPU run then fails in the
/// first `ConvTranspose` node with `CUDNN_STATUS_SUBLIBRARY_LOADING_FAILED` (measured
/// 2026-11-18).
///
/// Linux resolves a library this way through `LD_LIBRARY_PATH`, which only takes
/// effect at process start, so this helper does nothing there. The Linux GPU path is
/// backlog work.
#[cfg(windows)]
fn add_to_dll_search_path(folder: &Path) {
    let current = std::env::var_os("PATH").unwrap_or_default();
    if std::env::split_paths(&current).any(|entry| entry == folder) {
        return;
    }
    let mut paths = vec![folder.to_path_buf()];
    paths.extend(std::env::split_paths(&current));
    if let Ok(joined) = std::env::join_paths(paths) {
        std::env::set_var("PATH", joined);
    }
}

/// No-op off Windows; see the Windows version for the reason.
#[cfg(not(windows))]
fn add_to_dll_search_path(_folder: &Path) {}

/// The version of the ONNX Runtime library at `library`.
///
/// Task 01 measured on 1.30.0. Task 05 records the version its measurements ran
/// on, because a different runtime can change the peak memory. The engine loads
/// ONNX Runtime at run time, so this reads `OrtGetApiBase::GetVersionString` from
/// the given shared library. Loading an already loaded library returns the same
/// module, so the process still holds one runtime.
pub fn runtime_version(library: &Path) -> Option<String> {
    let library = unsafe { libloading::Library::new(library) }.ok()?;
    let base_getter: libloading::Symbol<unsafe extern "C" fn() -> *const ort::sys::OrtApiBase> =
        unsafe { library.get(b"OrtGetApiBase") }.ok()?;
    let base = unsafe { base_getter() };
    if base.is_null() {
        return None;
    }
    let version = unsafe { ((*base).GetVersionString)() };
    if version.is_null() {
        return None;
    }
    Some(
        unsafe { std::ffi::CStr::from_ptr(version) }
            .to_string_lossy()
            .into_owned(),
    )
}

impl Model for OnnxModel {
    fn infer(&mut self, samples: &[f32]) -> Result<Vec<f32>, InferenceError> {
        let expected = [1i64, 1i64, samples.len() as i64];
        let tensor =
            Tensor::from_array((expected.to_vec(), samples.to_vec())).map_err(model_error)?;
        let outputs = self
            .session
            .run(ort::inputs![MODEL_INPUT => tensor])
            .map_err(model_error)?;
        let output = outputs.get(MODEL_OUTPUT).ok_or_else(|| {
            InferenceError::Model(format!("the model has no output named {MODEL_OUTPUT}"))
        })?;
        let (shape, data) = output.try_extract_tensor::<f32>().map_err(model_error)?;
        let dims: Vec<i64> = shape.iter().copied().collect();
        if dims != expected {
            return Err(InferenceError::Model(format!(
                "the model output shape {dims:?} does not match {expected:?}"
            )));
        }
        Ok(data.to_vec())
    }
}

/// Fold any ONNX Runtime error into [`InferenceError::Model`].
fn model_error(error: impl std::fmt::Display) -> InferenceError {
    InferenceError::Model(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cuda_dylibs_pin_cuda_12_libraries_in_dependency_order() {
        assert!(!CUDA_DYLIBS.is_empty());
        for name in CUDA_DYLIBS {
            assert!(
                !name.contains("_13") && !name.contains(".so.13"),
                "CUDA_DYLIBS must stay on CUDA 12, not CUDA 13: {name}"
            );
        }
        let cudart = CUDA_DYLIBS
            .iter()
            .position(|name| name.contains("cudart"))
            .expect("cudart must be preloaded");
        let cublas_lt = CUDA_DYLIBS
            .iter()
            .position(|name| name.contains("cublasLt"))
            .expect("cublasLt must be preloaded");
        let cublas = CUDA_DYLIBS
            .iter()
            .position(|name| name.contains("cublas") && !name.contains("cublasLt"))
            .expect("cublas must be preloaded");
        assert!(
            cudart < cublas_lt && cublas_lt < cublas,
            "CUDA_DYLIBS must load cudart before cublasLt before cublas: {CUDA_DYLIBS:?}"
        );
    }

    #[test]
    fn tf32_is_on_only_for_compute_capability_8_6() {
        // Task 65 measured 8.6 on the RTX 3060 Laptop within SRS §12.1.
        assert!(tf32_enabled(Some((8, 6))));
        // Blackwell 12.0 missed §12.1 with TF32 on in task 64.
        assert!(!tf32_enabled(Some((12, 0))));
        // Task 63 holds no parity numbers that name an 8.9 GPU, so 8.9 stays off.
        assert!(!tf32_enabled(Some((8, 9))));
        assert!(!tf32_enabled(Some((8, 0))));
        assert!(!tf32_enabled(None));
    }

    #[test]
    fn cuda_device_info_is_none_without_a_cudart_library() {
        assert!(cuda_device_info(Path::new("no-such-cuda-folder")).is_none());
    }
}
