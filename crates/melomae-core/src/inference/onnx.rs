// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
//! The ONNX Runtime model.
//!
//! The session loads `apollo.onnx` from a caller-given path. The model input
//! and output are both `(batch, channels, samples)` with dynamic axes, from the
//! task 01 export. This engine feeds one channel at a time.

use std::path::{Path, PathBuf};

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
        let session = builder
            .commit_from_file(path)
            .map_err(|error| classify_load_error(device, error.code(), error.message()))?;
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
///
/// On Unix the load uses `RTLD_NOW | RTLD_GLOBAL` ([`cuda_preload_flags`]), in
/// [`preload_library_names`] order and before ONNX Runtime loads its CUDA
/// provider. The global load makes the libraries available to that provider
/// with no `LD_LIBRARY_PATH` entry.
///
/// The folder must hold every name in [`preload_library_names`] under
/// exactly that name. The preload loads by full path and stops at the first
/// missing name. On Linux those names are the soname names
/// `libcudart.so.12`, `libcublasLt.so.12`, `libcublas.so.12`,
/// `libnvrtc.so.12`, `libcurand.so.10`, and `libcufft.so.11`, then the
/// `libcudnn` names ending in `.so.9` from `ort::ep::cuda::CUDNN_DYLIBS`.
/// A soname symlink to the versioned file satisfies a name. A folder with
/// only the versioned real files and no soname links fails at the first
/// missing name. The error names the full missing path.
pub(crate) fn preload_cuda_dylibs(folder: &Path) -> Result<(), InferenceError> {
    add_to_dll_search_path(folder);
    for name in preload_library_names() {
        let path = folder.join(name);
        preload_one(&path).map_err(|error| {
            InferenceError::ProviderStart(format!(
                "the CUDA library `{}` did not load: {error}",
                path.display()
            ))
        })?;
    }
    Ok(())
}

/// The libraries [`preload_cuda_dylibs`] loads, in load order.
///
/// The CUDA runtime comes first, then cuBLAS Lt, then cuBLAS. The cuDNN
/// libraries follow the CUDA libraries.
fn preload_library_names() -> Vec<&'static str> {
    CUDA_DYLIBS
        .iter()
        .chain(ort::ep::cuda::CUDNN_DYLIBS)
        .copied()
        .collect()
}

/// Load one library and keep it loaded for the rest of the process.
#[cfg(unix)]
fn preload_one(path: &Path) -> Result<(), libloading::Error> {
    let library = unsafe { libloading::os::unix::Library::open(Some(path), cuda_preload_flags()) }?;
    // Do not drop the handle: an unloaded library would leave the list again.
    std::mem::forget(library);
    Ok(())
}

/// Load one library and keep it loaded for the rest of the process.
#[cfg(not(unix))]
fn preload_one(path: &Path) -> Result<(), libloading::Error> {
    let library = unsafe { libloading::Library::new(path.as_os_str()) }?;
    // Do not drop the handle: an unloaded library would leave the list again.
    std::mem::forget(library);
    Ok(())
}

/// The flags of the Unix preload. Eager binding makes a missing dependency
/// fail at preload time. Global symbols let the CUDA provider, which
/// ONNX Runtime loads after the preload, resolve the preloaded libraries
/// with no `LD_LIBRARY_PATH` entry. That variable takes effect only at
/// process start, so a running process cannot use it for this folder.
#[cfg(unix)]
fn cuda_preload_flags() -> std::ffi::c_int {
    libloading::os::unix::RTLD_NOW | libloading::os::unix::RTLD_GLOBAL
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

/// Whether the NVIDIA driver reports at least one CUDA device.
///
/// The check loads the driver library by its full system path and
/// asks for the device count. It needs no downloaded library, so it
/// answers before any CUDA setup. A missing library, a failed call,
/// or a count of zero gives `false`. The answer caches for the
/// process: a missing driver never slows the start or fails it.
pub fn nvidia_gpu_present() -> bool {
    static PRESENT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *PRESENT.get_or_init(driver_reports_device)
}

fn driver_reports_device() -> bool {
    let library = match unsafe { libloading::Library::new(driver_library_path()) } {
        Ok(library) => library,
        Err(_) => return false,
    };
    let init: libloading::Symbol<unsafe extern "C" fn(u32) -> i32> =
        match unsafe { library.get(b"cuInit") } {
            Ok(symbol) => symbol,
            Err(_) => return false,
        };
    if unsafe { init(0) } != 0 {
        return false;
    }
    let get_count: libloading::Symbol<unsafe extern "C" fn(*mut i32) -> i32> =
        match unsafe { library.get(b"cuDeviceGetCount") } {
            Ok(symbol) => symbol,
            Err(_) => return false,
        };
    let mut count = 0i32;
    if unsafe { get_count(&mut count) } != 0 {
        return false;
    }
    count > 0
}

/// The full system path of the NVIDIA driver library.
#[cfg(windows)]
fn driver_library_path() -> PathBuf {
    let root = std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into());
    PathBuf::from(root).join("System32").join("nvcuda.dll")
}

/// The full system path of the NVIDIA driver library.
#[cfg(not(windows))]
fn driver_library_path() -> PathBuf {
    PathBuf::from("libcuda.so.1")
}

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

/// The name of device 0 from the NVIDIA driver library.
///
/// The pinned `cudart64_12.dll` has no `cudaDeviceGetName`,
/// so the query uses the driver API `cuDeviceGetName` in the driver
/// library at [`driver_library_path`], the one helper this module uses
/// for the driver library path. The folder argument stays for the caller, and
/// the name does not depend on it. Any failed call gives `None`. The resume
/// key records the name, because a GPU swap changes the kernels under an
/// unchanged device label.
pub fn cuda_device_name(_cuda_folder: &Path) -> Option<String> {
    let library = unsafe { libloading::Library::new(driver_library_path()) }.ok()?;
    let init: libloading::Symbol<unsafe extern "C" fn(u32) -> i32> =
        unsafe { library.get(b"cuInit") }.ok()?;
    if unsafe { init(0) } != 0 {
        return None;
    }
    let get_name: libloading::Symbol<unsafe extern "C" fn(*mut std::ffi::c_char, i32, i32) -> i32> =
        unsafe { library.get(b"cuDeviceGetName") }.ok()?;
    let mut buffer = vec![0 as std::ffi::c_char; 256];
    if unsafe { get_name(buffer.as_mut_ptr(), buffer.len() as i32, 0) } != 0 {
        return None;
    }
    let text = unsafe { std::ffi::CStr::from_ptr(buffer.as_ptr()) }
        .to_string_lossy()
        .into_owned();
    let text = text.trim().to_string();
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

/// The driver version encoded by the CUDA runtime in `cuda_folder`, as the runtime
/// reports it. Any failed call gives `None`. The resume key records the number,
/// because a driver update can change the CUDA kernels.
pub fn cuda_driver_version(cuda_folder: &Path) -> Option<i32> {
    let cudart = CUDA_DYLIBS.iter().find(|name| name.contains("cudart"))?;
    let library = unsafe { libloading::Library::new(cuda_folder.join(cudart)) }.ok()?;
    let get_version: libloading::Symbol<unsafe extern "C" fn(*mut i32) -> i32> =
        unsafe { library.get(b"cudaDriverGetVersion") }.ok()?;
    let mut version = 0i32;
    if unsafe { get_version(&mut version) } != 0 {
        return None;
    }
    Some(version)
}

/// The cuDNN version reported by the first cuDNN library in `cuda_folder`.
/// Any failure gives `None`. The resume key records the number.
///
/// The query runs the preload first, in the same order and with the same
/// search path as the GPU open path, and then reads the symbol from the
/// already loaded module. A direct load of a cuDNN library before that
/// preload makes the CUDA provider die at open with an invalid handle
/// (measured on the pinned runtime folder). A folder with
/// no cuDNN library, such as the CPU runtime folder, loads nothing.
pub fn cudnn_version(cuda_folder: &Path) -> Option<usize> {
    if !ort::ep::cuda::CUDNN_DYLIBS
        .iter()
        .any(|name| cuda_folder.join(name).exists())
    {
        return None;
    }
    preload_cuda_dylibs(cuda_folder).ok()?;
    for name in ort::ep::cuda::CUDNN_DYLIBS {
        let Ok(library) = (unsafe { libloading::Library::new(cuda_folder.join(name)) }) else {
            continue;
        };
        let Ok(get_version) =
            (unsafe { library.get::<unsafe extern "C" fn() -> usize>(b"cudnnGetVersion") })
        else {
            continue;
        };
        return Some(unsafe { get_version() });
    }
    None
}

/// Whether a session on the device in `cuda_folder` runs with TF32. The answer
/// applies the same [`tf32_enabled`] rule as the loader, so the resume key records
/// the outcome this machine runs with.
pub(crate) fn tf32_outcome(cuda_folder: &Path) -> bool {
    cuda_device_info(cuda_folder).is_some_and(|info| {
        tf32_enabled(Some((
            info.compute_capability_major,
            info.compute_capability_minor,
        )))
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
/// Linux makes this helper unnecessary. The Unix preload in
/// [`preload_cuda_dylibs`] loads each library by full path with
/// `RTLD_GLOBAL` before the provider loads, so no search path entry is
/// needed. `LD_LIBRARY_PATH` takes effect only at process start and cannot
/// serve a folder that the caller gives at run time.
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
            .map_err(|error| classify_run_error(error.code(), error.message()))?;
        let output = outputs.get(MODEL_OUTPUT).ok_or_else(|| {
            InferenceError::Model(format!("the model has no output named {MODEL_OUTPUT}"))
        })?;
        let (shape, data) = output
            .try_extract_tensor::<f32>()
            .map_err(|error| classify_run_error(error.code(), error.message()))?;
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

/// Classify a `session.run` failure for the CPU fallback (task 50, SRS §6.3).
///
/// ONNX Runtime 1.31.1 has no out-of-memory error code. A forced CUDA allocation
/// failure on a 6 GB GPU returned `GenericFailure` with the BFC arena text
/// `Failed to allocate memory for requested buffer of size ...` (measured
/// 2026-12-30). The plain text `out of memory` was only read in the CUDA
/// runtime library text. No run here produced it. An allocation failure under
/// `ExecutionProviderFailure` takes
/// the same path. Every other run failure is a plain run error. Both kinds
/// fall back to the CPU after a GPU attempt, and neither loops after a CPU
/// attempt.
fn classify_run_error(code: ort::error::ErrorCode, message: &str) -> InferenceError {
    if allocation_failed(message) && failure_code(code) {
        InferenceError::OutOfMemory(message.to_owned())
    } else {
        InferenceError::Run(message.to_owned())
    }
}

/// Classify a session load failure for the CPU fallback (task 50 follow-up).
///
/// A CPU or Auto load keeps [`InferenceError::Model`]. A GPU load with a file
/// code keeps `Model` too, so a missing or damaged model file fails once with
/// the model message and never retries with a GPU message. A GPU allocation
/// failure becomes [`InferenceError::OutOfMemory`]. Every other GPU load
/// failure becomes [`InferenceError::ProviderStart`], because the GPU session
/// failed to start.
fn classify_load_error(
    device: Device,
    code: ort::error::ErrorCode,
    message: &str,
) -> InferenceError {
    if device != Device::Gpu {
        return InferenceError::Model(message.to_owned());
    }
    if matches!(
        code,
        ort::error::ErrorCode::NoSuchFile
            | ort::error::ErrorCode::NoModel
            | ort::error::ErrorCode::InvalidProtobuf
            | ort::error::ErrorCode::InvalidGraph
    ) {
        return InferenceError::Model(message.to_owned());
    }
    if allocation_failed(message) && failure_code(code) {
        return InferenceError::OutOfMemory(message.to_owned());
    }
    InferenceError::ProviderStart(message.to_owned())
}

/// Whether the message carries an allocation failure text. The BFC arena
/// text was measured in a forced failure. The plain `out of memory` text was
/// only read in the CUDA runtime library.
fn allocation_failed(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("failed to allocate memory") || lower.contains("out of memory")
}

/// Whether the code can carry a provider allocation or execution failure.
fn failure_code(code: ort::error::ErrorCode) -> bool {
    matches!(
        code,
        ort::error::ErrorCode::GenericFailure | ort::error::ErrorCode::ExecutionProviderFailure
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "needs an NVIDIA driver on this machine"]
    fn nvidia_gpu_present_reads_the_real_driver() {
        let present = nvidia_gpu_present();
        eprintln!("nvidia_gpu_present on this machine: {present}");
        assert!(present, "this machine has an NVIDIA GPU");
    }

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

    /// The text ONNX Runtime 1.31.1 returned for a forced CUDA allocation
    /// failure on the 6 GB GPU (task 50 probe, 2026-12-30). The code was
    /// `GenericFailure`.
    const CUDA_OOM_MESSAGE: &str = "Non-zero status code returned while running Mul node. \
        Name:'node_mul_7902' Status Message: \
        N:\\_work\\1\\s\\onnxruntime\\core\\framework\\bfc_arena.cc:360 \
        onnxruntime::BFCArena::AllocateRawInternal Failed to allocate memory for \
        requested buffer of size 1573191680\n";

    #[test]
    fn the_forced_cuda_allocation_failure_is_out_of_memory() {
        let error = classify_run_error(ort::error::ErrorCode::GenericFailure, CUDA_OOM_MESSAGE);
        assert!(
            matches!(error, InferenceError::OutOfMemory(_)),
            "the measured CUDA allocation failure must classify as out of memory, got: {error}"
        );
        assert!(error.falls_back_to_cpu());
        let ep_error = classify_run_error(
            ort::error::ErrorCode::ExecutionProviderFailure,
            CUDA_OOM_MESSAGE,
        );
        assert!(matches!(ep_error, InferenceError::OutOfMemory(_)));
    }

    #[test]
    fn a_cudnn_run_failure_is_a_run_error_that_falls_back() {
        let error = classify_run_error(
            ort::error::ErrorCode::GenericFailure,
            "Non-zero status code returned while running ConvTranspose node. \
             Status Message: CUDNN_STATUS_SUBLIBRARY_LOADING_FAILED",
        );
        assert!(matches!(error, InferenceError::Run(_)), "got: {error}");
        assert!(error.falls_back_to_cpu());
        assert!(
            error.to_string().contains("the inference run failed"),
            "the message must name the reason in plain words, got: {error}"
        );
    }

    #[test]
    fn an_allocation_text_under_an_unrelated_code_stays_a_run_error() {
        let error = classify_run_error(ort::error::ErrorCode::InvalidArgument, CUDA_OOM_MESSAGE);
        assert!(matches!(error, InferenceError::Run(_)), "got: {error}");
    }

    #[test]
    fn a_cuda_out_of_memory_text_is_out_of_memory() {
        let error = classify_run_error(
            ort::error::ErrorCode::GenericFailure,
            "CUDA failure 2: out of memory",
        );
        assert!(
            matches!(error, InferenceError::OutOfMemory(_)),
            "got: {error}"
        );
        assert!(error.falls_back_to_cpu());
    }

    #[test]
    fn an_out_of_memory_text_under_an_unrelated_code_stays_a_run_error() {
        let error = classify_run_error(
            ort::error::ErrorCode::InvalidArgument,
            "CUDA failure 2: out of memory",
        );
        assert!(matches!(error, InferenceError::Run(_)), "got: {error}");
    }

    #[test]
    fn a_gpu_load_allocation_failure_is_out_of_memory() {
        let error = classify_load_error(
            Device::Gpu,
            ort::error::ErrorCode::GenericFailure,
            CUDA_OOM_MESSAGE,
        );
        assert!(
            matches!(error, InferenceError::OutOfMemory(_)),
            "got: {error}"
        );
        assert!(error.falls_back_to_cpu());
    }

    #[test]
    fn a_gpu_load_provider_failure_falls_back_to_the_cpu() {
        let error = classify_load_error(
            Device::Gpu,
            ort::error::ErrorCode::ExecutionProviderFailure,
            "CUDA error: invalid device function",
        );
        assert!(
            matches!(error, InferenceError::ProviderStart(_)),
            "got: {error}"
        );
        assert!(error.falls_back_to_cpu());
    }

    #[test]
    fn a_gpu_load_file_failure_stays_a_model_error() {
        for code in [
            ort::error::ErrorCode::NoSuchFile,
            ort::error::ErrorCode::NoModel,
            ort::error::ErrorCode::InvalidProtobuf,
            ort::error::ErrorCode::InvalidGraph,
        ] {
            let error = classify_load_error(Device::Gpu, code, "the model file is bad");
            assert!(
                matches!(error, InferenceError::Model(_)),
                "code {code:?} must stay a model error, got: {error}"
            );
            assert!(
                !error.falls_back_to_cpu(),
                "code {code:?} must not fall back"
            );
        }
    }

    #[test]
    fn a_cpu_load_failure_stays_a_model_error() {
        for device in [Device::Cpu, Device::Auto] {
            for code in [
                ort::error::ErrorCode::GenericFailure,
                ort::error::ErrorCode::ExecutionProviderFailure,
            ] {
                let error = classify_load_error(device, code, CUDA_OOM_MESSAGE);
                assert!(
                    matches!(error, InferenceError::Model(_)),
                    "device {device} code {code:?} must stay a model error, got: {error}"
                );
                assert!(!error.falls_back_to_cpu());
            }
        }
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

    #[test]
    #[ignore = "reads the real NVIDIA driver on this machine"]
    fn cuda_device_name_reads_the_real_name() {
        let name = cuda_device_name(Path::new("ignored-folder"));
        eprintln!("cuda_device_name on this machine: {name:?}");
        assert!(name.is_some_and(|text| !text.is_empty()));
    }

    #[test]
    fn gpu_identity_queries_are_none_without_a_cuda_library() {
        let folder = Path::new("no-such-cuda-folder");
        assert!(cuda_driver_version(folder).is_none());
        assert!(cudnn_version(folder).is_none());
        assert!(!tf32_outcome(folder));
    }

    #[test]
    fn the_preload_list_puts_cudart_and_cudnn_first() {
        let names = preload_library_names();
        let cudart = names
            .iter()
            .position(|name| name.contains("cudart"))
            .expect("the preload list must hold the CUDA runtime");
        let cublas_lt = names
            .iter()
            .position(|name| name.contains("cublasLt"))
            .expect("the preload list must hold cuBLAS Lt");
        let cublas = names
            .iter()
            .position(|name| name.contains("cublas") && !name.contains("cublasLt"))
            .expect("the preload list must hold cuBLAS");
        assert!(
            cudart < cublas_lt && cublas_lt < cublas,
            "the preload list must load cudart before cublasLt before cublas: {names:?}"
        );
        let cudnn = names
            .iter()
            .position(|name| name.contains("cudnn") && !name.contains("cudnn_"))
            .expect("the preload list must hold the cuDNN main library");
        assert!(
            cudnn > cublas,
            "the preload list must load the CUDA libraries before cuDNN: {names:?}"
        );
        assert!(
            names
                .iter()
                .all(|name| !name.contains("_13") && !name.contains(".so.13")),
            "the preload list must stay on CUDA 12, not CUDA 13: {names:?}"
        );
    }

    #[test]
    fn a_missing_preload_library_names_the_missing_file() {
        let dir =
            std::env::temp_dir().join(format!("melomae-preload-missing-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create the empty preload folder");
        let error = preload_cuda_dylibs(&dir).expect_err("an empty folder must fail");
        let missing = dir.join(preload_library_names()[0]);
        assert!(
            matches!(error, InferenceError::ProviderStart(_)),
            "a missing library must be a provider start failure, got: {error}"
        );
        assert!(
            error.to_string().contains(&missing.display().to_string()),
            "the error must name the missing file {}, got: {error}",
            missing.display()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_nonexistent_preload_folder_names_the_missing_file() {
        let dir =
            std::env::temp_dir().join(format!("melomae-preload-nofolder-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let error = preload_cuda_dylibs(&dir).expect_err("a missing folder must fail");
        let missing = dir.join(preload_library_names()[0]);
        assert!(
            matches!(error, InferenceError::ProviderStart(_)),
            "a missing folder must be a provider start failure, got: {error}"
        );
        assert!(
            error.to_string().contains(&missing.display().to_string()),
            "the error must name the missing file {}, got: {error}",
            missing.display()
        );
    }

    #[test]
    fn a_single_missing_preload_library_names_that_file() {
        let dir =
            std::env::temp_dir().join(format!("melomae-preload-onemiss-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create the preload folder");
        // Stand in for the first library with a system library that loads.
        // The second library stays missing on purpose.
        #[cfg(windows)]
        let stand_in = {
            let windir = std::env::var_os("WINDIR").expect("WINDIR must be set on Windows");
            Path::new(&windir).join("System32").join("kernel32.dll")
        };
        #[cfg(unix)]
        let stand_in = [
            "/lib/x86_64-linux-gnu/libc.so.6",
            "/usr/lib/libc.so.6",
            "/lib64/libc.so.6",
        ]
        .iter()
        .map(Path::new)
        .find(|candidate| candidate.exists())
        .expect("a libc shared object must exist on this Unix system")
        .to_path_buf();
        let names = preload_library_names();
        std::fs::copy(&stand_in, dir.join(names[0]))
            .expect("copy the stand-in for the first library");
        let error = preload_cuda_dylibs(&dir).expect_err("one missing library must fail");
        let missing = dir.join(names[1]);
        assert!(
            matches!(error, InferenceError::ProviderStart(_)),
            "a missing library must be a provider start failure, got: {error}"
        );
        assert!(
            error.to_string().contains(&missing.display().to_string()),
            "the error must name the missing file {}, got: {error}",
            missing.display()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn the_unix_preload_flags_are_global_and_eager() {
        use libloading::os::unix::{RTLD_GLOBAL, RTLD_LOCAL, RTLD_NOW};
        let flags = cuda_preload_flags();
        assert_ne!(flags & RTLD_GLOBAL, 0, "the Unix preload must be global");
        assert_ne!(flags & RTLD_NOW, 0, "the Unix preload must be eager");
        assert_eq!(flags & RTLD_LOCAL, 0, "the Unix preload must not be local");
    }
}
