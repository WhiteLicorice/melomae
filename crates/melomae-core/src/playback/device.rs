// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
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
//!
//! The backend sits behind a small seam ([`OutputBackend`]) so tests can drive attach,
//! reconnect, and the error flag with a fake. Production uses [`CpalBackend`].

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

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

/// One stream configuration a backend offers.
#[derive(Debug, Clone)]
pub(crate) struct StreamConfigOffer {
    pub(crate) format: cpal::SampleFormat,
    pub(crate) channels: u16,
    /// The preferred rate. For a range offer this is a placeholder inside the range.
    pub(crate) rate: u32,
    pub(crate) min_rate: u32,
    pub(crate) max_rate: u32,
    pub(crate) buffer_min: Option<u32>,
    pub(crate) buffer_max: Option<u32>,
}

/// The configuration attach picked, ready to build.
#[derive(Debug, Clone)]
pub(crate) struct ChosenConfig {
    pub(crate) format: cpal::SampleFormat,
    pub(crate) channels: u16,
    pub(crate) rate: u32,
    /// The fixed buffer in frames. `None` asks the backend for its default.
    pub(crate) buffer_frames: Option<u32>,
}

/// The data callback of one stream attempt.
pub(crate) type DataCallback =
    Box<dyn FnMut(&mut cpal::Data, &cpal::OutputCallbackInfo) + Send + 'static>;
/// The error callback of one stream attempt. It carries no payload. The backend reports
/// failure through the shared flag this callback sets.
pub(crate) type ErrorCallback = Box<dyn FnMut() + Send + 'static>;

/// One open output stream behind the seam.
pub(crate) trait OutputStreamHandle: Send + Sync {
    /// Start the stream.
    fn start(&self) -> Result<(), DeviceError>;
    /// The parameters this stream opened with.
    fn info(&self) -> &DeviceInfo;
}

/// The seam between attach and one platform backend.
pub(crate) trait OutputBackend: Send {
    /// The current default configuration offer.
    fn default_offer(&self) -> Result<StreamConfigOffer, DeviceError>;
    /// Every configuration offer the device lists, default first when present.
    fn offers(&self) -> Vec<StreamConfigOffer>;
    /// Build one stream for a chosen configuration.
    ///
    /// `make_callbacks` runs once per build attempt and returns fresh callbacks.
    fn build(
        &self,
        chosen: &ChosenConfig,
        make_callbacks: &(dyn Fn() -> (DataCallback, ErrorCallback) + Sync),
    ) -> Result<Box<dyn OutputStreamHandle>, DeviceError>;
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

/// The cpal backend on the host default output device.
pub(crate) struct CpalBackend {
    device: cpal::platform::Device,
}

impl CpalBackend {
    /// The backend on the current default device, when one exists.
    fn new() -> Result<Self, DeviceError> {
        let host = cpal::default_host();
        let device = host.default_output_device().ok_or(DeviceError::NoDevice)?;
        Ok(Self { device })
    }
}

impl OutputBackend for CpalBackend {
    fn default_offer(&self) -> Result<StreamConfigOffer, DeviceError> {
        let config = self
            .device
            .default_output_config()
            .map_err(|error| DeviceError::NoSupportedConfig(error.to_string()))?;
        Ok(offer_from_supported(&config))
    }

    fn offers(&self) -> Vec<StreamConfigOffer> {
        let Ok(ranges) = self.device.supported_output_configs() else {
            return Vec::new();
        };
        ranges
            .map(|range| StreamConfigOffer {
                format: range.sample_format(),
                channels: range.channels(),
                rate: range.min_sample_rate(),
                min_rate: range.min_sample_rate(),
                max_rate: range.max_sample_rate(),
                buffer_min: None,
                buffer_max: None,
            })
            .collect()
    }

    fn build(
        &self,
        chosen: &ChosenConfig,
        make_callbacks: &(dyn Fn() -> (DataCallback, ErrorCallback) + Sync),
    ) -> Result<Box<dyn OutputStreamHandle>, DeviceError> {
        let mut attempts = vec![chosen.buffer_frames];
        if chosen.buffer_frames.is_some() {
            attempts.push(None);
        }
        let mut last_error = None;
        for buffer_frames in attempts {
            let (callback, mut error_callback) = make_callbacks();
            let config = cpal::StreamConfig {
                channels: chosen.channels,
                sample_rate: chosen.rate,
                buffer_size: match buffer_frames {
                    Some(frames) => cpal::BufferSize::Fixed(frames),
                    None => cpal::BufferSize::Default,
                },
            };
            match self.device.build_output_stream_raw(
                config,
                chosen.format,
                callback,
                move |_error: cpal::Error| error_callback(),
                None,
            ) {
                Ok(stream) => {
                    return Ok(Box::new(CpalStream {
                        stream,
                        info: DeviceInfo {
                            sample_rate: chosen.rate,
                            channels: chosen.channels,
                            sample_format: format!("{:?}", chosen.format),
                        },
                    }));
                }
                Err(error) => last_error = Some(error.to_string()),
            }
        }
        Err(DeviceError::BuildStreamFailed(
            last_error.unwrap_or_else(|| "unknown backend failure".to_string()),
        ))
    }
}

/// One cpal stream behind the seam.
struct CpalStream {
    stream: cpal::platform::Stream,
    info: DeviceInfo,
}

impl OutputStreamHandle for CpalStream {
    fn start(&self) -> Result<(), DeviceError> {
        self.stream
            .play()
            .map_err(|error| DeviceError::StartFailed(error.to_string()))
    }

    fn info(&self) -> &DeviceInfo {
        &self.info
    }
}

/// One offer from a supported stream configuration.
fn offer_from_supported(config: &cpal::SupportedStreamConfig) -> StreamConfigOffer {
    let (buffer_min, buffer_max) = match config.buffer_size() {
        cpal::SupportedBufferSize::Range { min, max } => (Some(*min), Some(*max)),
        cpal::SupportedBufferSize::Unknown => (None, None),
    };
    StreamConfigOffer {
        format: config.sample_format(),
        channels: config.channels(),
        rate: config.sample_rate(),
        min_rate: config.sample_rate(),
        max_rate: config.sample_rate(),
        buffer_min,
        buffer_max,
    }
}

/// Pick the configuration to build: the default when its format converts, else the first
/// listed supported offer at 44.1 kHz when its range allows.
fn pick_config(backend: &dyn OutputBackend) -> Result<ChosenConfig, DeviceError> {
    let default = backend.default_offer()?;
    if format_supported(default.format) {
        return Ok(chosen_from_offer(&default, default.rate));
    }
    for offer in backend.offers() {
        if !format_supported(offer.format) {
            continue;
        }
        let rate = crate::decode::TARGET_SAMPLE_RATE.clamp(offer.min_rate, offer.max_rate);
        return Ok(chosen_from_offer(&offer, rate));
    }
    Err(DeviceError::NoSupportedConfig(format!(
        "the default format {:?} has no supported alternative",
        default.format
    )))
}

/// One chosen configuration from one offer at one rate.
fn chosen_from_offer(offer: &StreamConfigOffer, rate: u32) -> ChosenConfig {
    let buffer_frames = match (offer.buffer_min, offer.buffer_max) {
        (None, None) => Some(512),
        (Some(min), Some(max)) if 512 >= min && 512 <= max => Some(512),
        _ => None,
    };
    ChosenConfig {
        format: offer.format,
        channels: offer.channels,
        rate,
        buffer_frames,
    }
}

/// One attached stream and its start state.
pub(crate) struct AttachedDevice {
    handle: Box<dyn OutputStreamHandle>,
    started: AtomicBool,
}

impl AttachedDevice {
    /// The parameters this stream opened with.
    pub(crate) fn info(&self) -> &DeviceInfo {
        self.handle.info()
    }

    /// Start the stream once. Later calls are no-ops until the next attach.
    pub(crate) fn start_if_needed(&self) -> Result<(), DeviceError> {
        if self.started.swap(true, Ordering::Relaxed) {
            return Ok(());
        }
        match self.handle.start() {
            Ok(()) => Ok(()),
            Err(error) => {
                self.started.store(false, Ordering::Relaxed);
                Err(error)
            }
        }
    }
}

impl Session {
    /// Open the current default output device and run one stream on the render core.
    ///
    /// A call with a healthy stream attached returns its parameters again. A call after a
    /// device error drops the dead stream and opens the new default device.
    pub fn attach_device(&mut self) -> Result<DeviceInfo, DeviceError> {
        let backend = CpalBackend::new()?;
        self.attach_with_backend(&backend)
    }

    /// Attach through one backend. Production passes the cpal backend. Tests pass a fake.
    pub(crate) fn attach_with_backend(
        &mut self,
        backend: &dyn OutputBackend,
    ) -> Result<DeviceInfo, DeviceError> {
        if let Some(attached) = &self.device {
            if !self.shared.device_error.load(Ordering::Relaxed) {
                return Ok(attached.info().clone());
            }
        }
        self.device = None;

        let chosen = pick_config(backend)?;
        let shared = self.shared.clone();
        let (rate, channels, format) = (chosen.rate, chosen.channels, chosen.format);
        let make_callbacks = move || make_callbacks(shared.clone(), rate, channels, format);
        let handle = backend.build(&chosen, &make_callbacks)?;
        let info = handle.info().clone();
        self.device = Some(AttachedDevice {
            handle,
            started: AtomicBool::new(false),
        });
        self.shared.device_error.store(false, Ordering::Relaxed);
        if self.shared.control_word() & super::engine::CONTROL_PLAYING != 0 {
            if let Some(attached) = &self.device {
                if let Err(error) = attached.start_if_needed() {
                    // Flag the failure like `play` does. The stream stays attached but
                    // marked dead, so the next attach drops it and builds a fresh one.
                    self.shared.device_error.store(true, Ordering::Relaxed);
                    return Err(error);
                }
            }
        }
        Ok(info)
    }

    /// Close the attached stream, if any. The buffers and the position stay.
    pub fn detach_device(&mut self) {
        self.device = None;
        self.shared.device_error.store(false, Ordering::Relaxed);
    }

    /// Test seam: install a stream handle whose drop panics. Bridge
    /// tests use it to prove that a panicking session drop loses no
    /// Closed event and reaches no caller.
    pub fn attach_drop_panicking_device_for_test(&mut self) {
        struct PanickingHandle {
            info: DeviceInfo,
        }
        impl OutputStreamHandle for PanickingHandle {
            fn start(&self) -> Result<(), DeviceError> {
                Ok(())
            }
            fn info(&self) -> &DeviceInfo {
                &self.info
            }
        }
        impl Drop for PanickingHandle {
            fn drop(&mut self) {
                panic!("the stream drop panics");
            }
        }
        self.device = Some(AttachedDevice {
            handle: Box::new(PanickingHandle {
                info: DeviceInfo {
                    sample_rate: 44_100,
                    channels: 2,
                    sample_format: "F32".to_string(),
                },
            }),
            started: AtomicBool::new(true),
        });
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
    shared: Arc<super::engine::Shared>,
    rate: u32,
    channels: u16,
    format: cpal::SampleFormat,
) -> (DataCallback, ErrorCallback) {
    let mut engine = EngineCore::new(shared.clone(), rate, channels);
    let mut scratch = vec![0f32; SCRATCH_FRAMES * usize::from(channels.max(1))];
    let callback: DataCallback = Box::new(
        move |data: &mut cpal::Data, _info: &cpal::OutputCallbackInfo| {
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
        },
    );
    let error_callback: ErrorCallback = Box::new(move || {
        shared.device_error.store(true, Ordering::Relaxed);
    });
    (callback, error_callback)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::AudioBuffer;
    use crate::playback::{BufferOptions, VersionId};
    use std::sync::Mutex;

    struct FakeStream {
        info: DeviceInfo,
        started: AtomicBool,
        fail_start: bool,
        error_callback: Mutex<Option<ErrorCallback>>,
    }

    impl FakeStream {
        fn simulate_error(&self) {
            if let Some(mut callback) = self.error_callback.lock().unwrap().take() {
                callback();
            }
        }
    }

    impl OutputStreamHandle for FakeStream {
        fn start(&self) -> Result<(), DeviceError> {
            if self.fail_start {
                return Err(DeviceError::StartFailed("fake start failure".to_string()));
            }
            self.started.store(true, Ordering::Relaxed);
            Ok(())
        }

        fn info(&self) -> &DeviceInfo {
            &self.info
        }
    }

    struct FakeBackend {
        offers: Mutex<Vec<StreamConfigOffer>>,
        streams: Mutex<Vec<Arc<FakeStream>>>,
        fail_start: AtomicBool,
    }

    fn offer(rate: u32) -> StreamConfigOffer {
        StreamConfigOffer {
            format: cpal::SampleFormat::F32,
            channels: 2,
            rate,
            min_rate: rate,
            max_rate: rate,
            buffer_min: None,
            buffer_max: None,
        }
    }

    impl OutputBackend for FakeBackend {
        fn default_offer(&self) -> Result<StreamConfigOffer, DeviceError> {
            self.offers
                .lock()
                .unwrap()
                .first()
                .cloned()
                .ok_or(DeviceError::NoDevice)
        }

        fn offers(&self) -> Vec<StreamConfigOffer> {
            self.offers.lock().unwrap().clone()
        }

        fn build(
            &self,
            chosen: &ChosenConfig,
            make_callbacks: &(dyn Fn() -> (DataCallback, ErrorCallback) + Sync),
        ) -> Result<Box<dyn OutputStreamHandle>, DeviceError> {
            let (_data, error_callback) = make_callbacks();
            let stream = Arc::new(FakeStream {
                info: DeviceInfo {
                    sample_rate: chosen.rate,
                    channels: chosen.channels,
                    sample_format: format!("{:?}", chosen.format),
                },
                started: AtomicBool::new(false),
                fail_start: self.fail_start.load(Ordering::Relaxed),
                error_callback: Mutex::new(Some(error_callback)),
            });
            self.streams.lock().unwrap().push(stream.clone());
            Ok(Box::new(FakeHandle(stream)))
        }
    }

    struct FakeHandle(Arc<FakeStream>);

    impl OutputStreamHandle for FakeHandle {
        fn start(&self) -> Result<(), DeviceError> {
            self.0.start()
        }

        fn info(&self) -> &DeviceInfo {
            self.0.info()
        }
    }

    fn quiet_session() -> Session {
        let buffer = AudioBuffer::new(44_100, vec![vec![0.0f32; 4_410], vec![0.0f32; 4_410]]);
        Session::from_buffers(buffer.clone(), buffer, BufferOptions::default())
            .expect("build the fake-test session")
    }

    #[test]
    fn reconnect_picks_up_a_new_default_rate_and_the_error_flag_surfaces() {
        let backend = FakeBackend {
            offers: Mutex::new(vec![offer(48_000)]),
            streams: Mutex::new(Vec::new()),
            fail_start: AtomicBool::new(false),
        };
        let mut session = quiet_session();
        let first = session
            .attach_with_backend(&backend)
            .expect("attach at 48 kHz");
        assert_eq!(first.sample_rate, 48_000);
        let again = session
            .attach_with_backend(&backend)
            .expect("healthy attach returns cached");
        assert_eq!(again.sample_rate, 48_000);
        assert_eq!(
            backend.streams.lock().unwrap().len(),
            1,
            "no second build while healthy"
        );

        session.switch();
        assert_eq!(session.state().active_version, VersionId::B);

        backend.streams.lock().unwrap()[0].simulate_error();
        assert!(
            session.state().device_error,
            "the error flag must reach the state"
        );

        *backend.offers.lock().unwrap() = vec![offer(44_100)];
        let second = session
            .attach_with_backend(&backend)
            .expect("reattach after the error");
        assert_eq!(second.sample_rate, 44_100, "the new default rate wins");
        assert_eq!(
            backend.streams.lock().unwrap().len(),
            2,
            "a fresh stream was built"
        );
        assert!(
            !session.state().device_error,
            "a healthy stream clears the flag"
        );
        assert_eq!(
            session.device_info().map(|info| info.sample_rate),
            Some(44_100)
        );
    }

    #[test]
    fn a_failed_start_on_attach_sets_the_error_flag_and_the_next_attach_retries() {
        let backend = FakeBackend {
            offers: Mutex::new(vec![offer(48_000)]),
            streams: Mutex::new(Vec::new()),
            fail_start: AtomicBool::new(true),
        };
        let mut session = quiet_session();
        session
            .play()
            .expect("play with no device sets the render state");
        let error = session
            .attach_with_backend(&backend)
            .expect_err("the start failure must surface");
        assert!(matches!(error, DeviceError::StartFailed(_)), "{error}");
        assert!(
            session.state().device_error,
            "the flag must show the failure"
        );

        backend.fail_start.store(false, Ordering::Relaxed);
        let info = session
            .attach_with_backend(&backend)
            .expect("the next attach retries the build");
        assert_eq!(info.sample_rate, 48_000);
        assert_eq!(
            backend.streams.lock().unwrap().len(),
            2,
            "a fresh stream was built"
        );
        assert!(!session.state().device_error);
    }
}
