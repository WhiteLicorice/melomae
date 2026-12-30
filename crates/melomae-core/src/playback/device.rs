//! The cpal backend: one output stream on the default device.
//!
//! The stream holds silence until the session plays. User pause stays in the render core, so
//! the stream never stops and starts for a pause. A device error in the stream callback only
//! sets one atomic flag. The screen sees it in the state snapshot and calls
//! [`Session::reconnect_device`] to reopen the current default device.
//!
//! Supported sample formats are F32, F64, I8, I16, I32, I64, U8, U16, U32, and U64. A default
//! device in another format (I24 or U24) falls back to the first supported configuration the
//! device lists. When none exists, attach returns [`DeviceError::NoSupportedConfig`].

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use super::engine::{
    f32_to_i16, f32_to_i32, f32_to_i64, f32_to_i8, f32_to_u16, f32_to_u32, f32_to_u64, f32_to_u8,
    EngineCore,
};
use super::Session;

/// The device stream parameters a session attached to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    /// The device sample rate in Hertz.
    pub sample_rate: u32,
    /// The device channel count.
    pub channels: u16,
    /// The device sample format, as the cpal name.
    pub sample_format: String,
}

/// A failure to open or start the output device.
#[derive(Debug)]
pub enum DeviceError {
    /// The host has no default output device.
    NoDevice,
    /// The device has no supported stream configuration. The text names a rejected format.
    NoSupportedConfig(String),
    /// The stream could not be built. The text carries the backend reason.
    BuildStreamFailed(String),
    /// The built stream could not start. The text carries the backend reason.
    StartFailed(String),
}

impl fmt::Display for DeviceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DeviceError::NoDevice => formatter.write_str("no output device"),
            DeviceError::NoSupportedConfig(reason) => {
                write!(formatter, "no supported output configuration: {reason}")
            }
            DeviceError::BuildStreamFailed(reason) => {
                write!(formatter, "build the output stream: {reason}")
            }
            DeviceError::StartFailed(reason) => {
                write!(formatter, "start the output stream: {reason}")
            }
        }
    }
}

impl std::error::Error for DeviceError {}

/// One open cpal stream and its parameters.
pub(crate) struct AttachedDevice {
    stream: cpal::platform::Stream,
    info: DeviceInfo,
    started: AtomicBool,
}

impl AttachedDevice {
    /// The parameters this stream opened with.
    pub(crate) fn info(&self) -> &DeviceInfo {
        &self.info
    }

    /// Start the stream once. Later calls are no-ops until the next attach.
    pub(crate) fn start_if_needed(&self) -> Result<(), DeviceError> {
        if self.started.swap(true, Ordering::Relaxed) {
            return Ok(());
        }
        match self.stream.play() {
            Ok(()) => Ok(()),
            Err(error) => {
                self.started.store(false, Ordering::Relaxed);
                Err(DeviceError::StartFailed(error.to_string()))
            }
        }
    }
}

/// Whether the render core can convert into one cpal sample format.
fn format_supported(format: cpal::SampleFormat) -> bool {
    use cpal::SampleFormat::*;
    matches!(
        format,
        F32 | F64 | I8 | I16 | I32 | I64 | U8 | U16 | U32 | U64
    )
}

/// Frames of f32 scratch one callback renders at a time. The buffer is preallocated.
const SCRATCH_FRAMES: usize = 8192;

/// Render from the core into one typed device slice through the scratch buffer.
fn fill<T: Copy>(
    engine: &mut EngineCore,
    scratch: &mut [f32],
    out: &mut [T],
    convert: fn(f32) -> T,
) {
    let mut done = 0usize;
    while done < out.len() {
        let count = (out.len() - done).min(scratch.len());
        engine.render(&mut scratch[..count]);
        for (slot, sample) in out[done..done + count].iter_mut().zip(&scratch[..count]) {
            *slot = convert(*sample);
        }
        done += count;
    }
}

impl Session {
    /// Open the current default output device and run one stream on the render core.
    ///
    /// A call with a healthy stream attached returns its parameters again. A call after a
    /// device error drops the dead stream and opens the new default device.
    pub fn attach_device(&mut self) -> Result<DeviceInfo, DeviceError> {
        if let Some(attached) = &self.device {
            if !self.shared.device_error.load(Ordering::Relaxed) {
                return Ok(attached.info().clone());
            }
        }
        self.device = None;

        let host = cpal::default_host();
        let device = host.default_output_device().ok_or(DeviceError::NoDevice)?;
        let default_config = device
            .default_output_config()
            .map_err(|error| DeviceError::NoSupportedConfig(error.to_string()))?;
        let chosen = if format_supported(default_config.sample_format()) {
            default_config
        } else {
            pick_supported_config(&device).ok_or_else(|| {
                DeviceError::NoSupportedConfig(format!(
                    "the default format {:?} has no supported alternative",
                    default_config.sample_format()
                ))
            })?
        };

        let rate = chosen.sample_rate();
        let channels = chosen.channels();
        let format = chosen.sample_format();
        let mut config = chosen.config();
        if buffer_size_fits(chosen.buffer_size(), 512) {
            config.buffer_size = cpal::BufferSize::Fixed(512);
        }

        let (callback, error_callback) =
            make_callbacks(self.shared.clone(), rate, channels, format);

        let stream = device
            .build_output_stream_raw(config, format, callback, error_callback, None)
            .or_else(|first_error| {
                if config.buffer_size == cpal::BufferSize::Default {
                    Err(first_error)
                } else {
                    // A fixed 512-frame buffer bounds the switch latency. A device that
                    // rejects it gets the platform default instead of a refusal.
                    let (callback, error_callback) =
                        make_callbacks(self.shared.clone(), rate, channels, format);
                    let retry_config = cpal::StreamConfig {
                        buffer_size: cpal::BufferSize::Default,
                        ..config
                    };
                    device.build_output_stream_raw(
                        retry_config,
                        format,
                        callback,
                        error_callback,
                        None,
                    )
                }
            })
            .map_err(|error| DeviceError::BuildStreamFailed(error.to_string()))?;

        let info = DeviceInfo {
            sample_rate: rate,
            channels,
            sample_format: format!("{format:?}"),
        };
        let attached = AttachedDevice {
            stream,
            info: info.clone(),
            started: AtomicBool::new(false),
        };
        self.device = Some(attached);
        self.shared.device_error.store(false, Ordering::Relaxed);
        if self.shared.playing.load(Ordering::Relaxed) {
            if let Some(attached) = &self.device {
                attached.start_if_needed()?;
            }
        }
        Ok(info)
    }

    /// Close the attached stream, if any. The buffers and the position stay.
    pub fn detach_device(&mut self) {
        self.device = None;
        self.shared.device_error.store(false, Ordering::Relaxed);
    }

    /// Close the stream and open the current default device again.
    pub fn reconnect_device(&mut self) -> Result<DeviceInfo, DeviceError> {
        self.detach_device();
        self.attach_device()
    }

    /// The parameters of the attached stream, if one is open.
    pub fn device_info(&self) -> Option<&DeviceInfo> {
        self.device.as_ref().map(AttachedDevice::info)
    }
}

/// Build the data and error callbacks for one stream attempt.
fn make_callbacks(
    shared: std::sync::Arc<super::engine::Shared>,
    rate: u32,
    channels: u16,
    format: cpal::SampleFormat,
) -> (
    impl FnMut(&mut cpal::Data, &cpal::OutputCallbackInfo) + Send + 'static,
    impl FnMut(cpal::Error) + Send + 'static,
) {
    let mut engine = EngineCore::new(shared.clone(), rate, channels);
    let mut scratch = vec![0f32; SCRATCH_FRAMES * usize::from(channels.max(1))];
    let error_shared = shared;
    let callback = move |data: &mut cpal::Data, _info: &cpal::OutputCallbackInfo| {
        engine.shared().bump_callbacks();
        match format {
            cpal::SampleFormat::F32 => {
                if let Some(out) = data.as_slice_mut::<f32>() {
                    fill(&mut engine, &mut scratch, out, |sample| sample);
                }
            }
            cpal::SampleFormat::F64 => {
                if let Some(out) = data.as_slice_mut::<f64>() {
                    fill(&mut engine, &mut scratch, out, f64::from);
                }
            }
            cpal::SampleFormat::I16 => {
                if let Some(out) = data.as_slice_mut::<i16>() {
                    fill(&mut engine, &mut scratch, out, f32_to_i16);
                }
            }
            cpal::SampleFormat::I32 => {
                if let Some(out) = data.as_slice_mut::<i32>() {
                    fill(&mut engine, &mut scratch, out, f32_to_i32);
                }
            }
            cpal::SampleFormat::I64 => {
                if let Some(out) = data.as_slice_mut::<i64>() {
                    fill(&mut engine, &mut scratch, out, f32_to_i64);
                }
            }
            cpal::SampleFormat::U16 => {
                if let Some(out) = data.as_slice_mut::<u16>() {
                    fill(&mut engine, &mut scratch, out, f32_to_u16);
                }
            }
            cpal::SampleFormat::U32 => {
                if let Some(out) = data.as_slice_mut::<u32>() {
                    fill(&mut engine, &mut scratch, out, f32_to_u32);
                }
            }
            cpal::SampleFormat::U64 => {
                if let Some(out) = data.as_slice_mut::<u64>() {
                    fill(&mut engine, &mut scratch, out, f32_to_u64);
                }
            }
            cpal::SampleFormat::I8 => {
                if let Some(out) = data.as_slice_mut::<i8>() {
                    fill(&mut engine, &mut scratch, out, f32_to_i8);
                }
            }
            cpal::SampleFormat::U8 => {
                if let Some(out) = data.as_slice_mut::<u8>() {
                    fill(&mut engine, &mut scratch, out, f32_to_u8);
                }
            }
            _ => {
                if let Some(out) = data.as_slice_mut::<f32>() {
                    out.fill(0.0);
                }
            }
        }
    };
    let error_callback = move |_error: cpal::Error| {
        error_shared.device_error.store(true, Ordering::Relaxed);
    };
    (callback, error_callback)
}

/// The first listed configuration in a supported format, at 44.1 kHz when the range allows.
fn pick_supported_config(device: &cpal::platform::Device) -> Option<cpal::SupportedStreamConfig> {
    let ranges = device.supported_output_configs().ok()?;
    for range in ranges {
        if !format_supported(range.sample_format()) {
            continue;
        }
        let rate = crate::decode::TARGET_SAMPLE_RATE
            .clamp(range.min_sample_rate(), range.max_sample_rate());
        if let Some(config) = range.try_with_sample_rate(rate) {
            return Some(config);
        }
    }
    None
}

/// Whether a fixed frame count sits inside one supported buffer size range.
fn buffer_size_fits(size: &cpal::SupportedBufferSize, frames: u32) -> bool {
    match size {
        cpal::SupportedBufferSize::Range { min, max } => frames >= *min && frames <= *max,
        cpal::SupportedBufferSize::Unknown => true,
    }
}
