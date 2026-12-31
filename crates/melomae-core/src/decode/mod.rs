// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
//! Decode every supported input format to planar 32-bit float audio.
//!
//! [`decode_file`] demuxes and decodes MP3, AAC/M4A, Opus (Ogg and WebM), Vorbis, FLAC, ALAC,
//! WAV, and AIFF, then resamples to [`TARGET_SAMPLE_RATE`]. Opus packets are decoded with
//! libopus, the reference decoder; every other codec is decoded with Symphonia. The channel
//! count of the input is preserved.

mod hash;
mod matroska;
mod mp4;
pub(crate) mod resample;

use std::fmt;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use opusic_c::multistream::{Config as OpusMsConfig, Decoder as OpusMsDecoder};
use opusic_c::{Channels as OpusChannels, Decoder as OpusDecoder, SampleRate as OpusSampleRate};
use symphonia::core::codecs::audio::well_known::CODEC_ID_OPUS;
use symphonia::core::codecs::audio::{AudioCodecParameters, AudioDecoderOptions};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, TrackType};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::TimeBase;

/// The sample rate Apollo expects. [`decode_file`] resamples every input to this rate.
pub const TARGET_SAMPLE_RATE: u32 = 44_100;

/// The version of the linked libopus, for diagnostics and for recording against a reference.
pub fn opus_libopus_version() -> &'static str {
    opusic_c::version()
}

/// The rate libopus always decodes at, whatever rate the container signals.
const OPUS_SAMPLE_RATE: u32 = 48_000;

/// The longest Opus packet is 120 ms, so at most this many frames per channel come back.
const OPUS_MAX_FRAMES_PER_PACKET: usize = (OPUS_SAMPLE_RATE as usize * 120) / 1000;

/// The class of a [`DecodeError`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodeErrorKind {
    /// The file could not be opened or read.
    Io,
    /// The container or its codec is not supported, or the container is malformed.
    UnsupportedFormat,
    /// The container is malformed: an element is truncated or internally inconsistent.
    Malformed,
    /// The format is supported, but a packet could not be decoded.
    Decode,
    /// The container holds no decodable audio track.
    NoAudioTrack,
    /// The caller cancelled the decode.
    Cancelled,
    /// The caller set a frame limit and the decode passed it.
    FrameLimit,
}

/// An error from decoding an input file.
///
/// The error always names the file and states the reason, so a caller can report both.
#[derive(Debug)]
pub struct DecodeError {
    kind: DecodeErrorKind,
    path: PathBuf,
    reason: String,
    frames_seen_at_target_rate: Option<u64>,
}

impl DecodeError {
    fn new(kind: DecodeErrorKind, path: &Path, reason: impl Into<String>) -> Self {
        Self {
            kind,
            path: path.to_path_buf(),
            reason: reason.into(),
            frames_seen_at_target_rate: None,
        }
    }

    /// The frames decoded when a frame limit stopped the decode, at the target rate.
    ///
    /// `Some` only for a [`DecodeErrorKind::FrameLimit`] error. A caller with a byte budget
    /// turns the count into bytes with its channel count.
    pub fn frames_seen_at_target_rate(&self) -> Option<u64> {
        self.frames_seen_at_target_rate
    }

    /// The class of failure.
    pub fn kind(&self) -> DecodeErrorKind {
        self.kind
    }

    /// The file that could not be decoded.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Why the file could not be decoded.
    pub fn reason(&self) -> &str {
        &self.reason
    }
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.path.display(), self.reason)
    }
}

impl std::error::Error for DecodeError {}

/// A failed decode with the SHA-256 of the input, when the file was read to its end.
///
/// [`decode_file_with_sha256`] finishes the hash on the decode error path, so a failed job can
/// write its history row with no second read of the file (SRS §8.8). The hash is `None` when
/// the file could not be opened or read to its end. A caller then writes a `failed` history
/// row with no input hash. The store accepts a missing hash only for a failed row, and no
/// hash may be invented.
#[derive(Debug)]
pub struct DecodeWithHashError {
    error: DecodeError,
    input_sha256: Option<String>,
}

impl DecodeWithHashError {
    fn new(error: DecodeError, input_sha256: Option<String>) -> Self {
        Self {
            error,
            input_sha256,
        }
    }

    /// The decode failure.
    pub fn error(&self) -> &DecodeError {
        &self.error
    }

    /// The SHA-256 of the whole input file as lowercase hex.
    ///
    /// `None` when the file could not be opened or read to its end, so no hash exists for it.
    pub fn input_sha256(&self) -> Option<&str> {
        self.input_sha256.as_deref()
    }

    /// Take the decode failure and the input hash apart.
    pub fn into_parts(self) -> (DecodeError, Option<String>) {
        (self.error, self.input_sha256)
    }
}

impl fmt::Display for DecodeWithHashError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.error)
    }
}

impl std::error::Error for DecodeWithHashError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.error)
    }
}

/// Audio as planar 32-bit float channels.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioBuffer {
    sample_rate: u32,
    channels: Vec<Vec<f32>>,
}

impl AudioBuffer {
    /// Wrap planar channels at a sample rate.
    ///
    /// # Panics
    ///
    /// Panics if `channels` is empty or the planes do not all have the same length.
    pub fn new(sample_rate: u32, channels: Vec<Vec<f32>>) -> Self {
        assert!(!channels.is_empty(), "audio must have at least one channel");
        let frames = channels[0].len();
        assert!(
            channels.iter().all(|channel| channel.len() == frames),
            "audio planes must all be the same length"
        );
        Self {
            sample_rate,
            channels,
        }
    }

    /// The sample rate in Hertz.
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// The number of channels.
    pub fn channel_count(&self) -> usize {
        self.channels.len()
    }

    /// The number of frames in each channel.
    pub fn frames(&self) -> usize {
        self.channels[0].len()
    }

    /// Every channel, in the codec's native order.
    ///
    /// For Opus this is the Vorbis channel order defined by RFC 7845 section 5.1.1.2. The order is
    /// not normalized across codecs, and no speaker layout is retained: the channel count is the
    /// only layout information.
    pub fn channels(&self) -> &[Vec<f32>] {
        &self.channels
    }

    /// One channel, if the index is in range.
    pub fn channel(&self, index: usize) -> Option<&[f32]> {
        self.channels.get(index).map(Vec::as_slice)
    }

    /// Take the planar channels.
    pub fn into_channels(self) -> Vec<Vec<f32>> {
        self.channels
    }

    /// Resample to `target_sample_rate`, unless `cancel` is set.
    ///
    /// A set flag returns `None` at the next chunk boundary. The resample holds the same
    /// samples as [`AudioBuffer::resample_to`] when the flag stays clear.
    pub fn resample_to_with_cancel(
        &self,
        target_sample_rate: u32,
        cancel: &AtomicBool,
    ) -> Option<AudioBuffer> {
        // The flag comes first, also at an equal rate.
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        if self.sample_rate == target_sample_rate || self.frames() == 0 {
            return Some(AudioBuffer {
                sample_rate: target_sample_rate,
                channels: self.channels.clone(),
            });
        }
        Some(AudioBuffer::new(
            target_sample_rate,
            resample::planar_with_cancel(
                &self.channels,
                self.sample_rate,
                target_sample_rate,
                cancel,
            )?,
        ))
    }

    /// Resample this buffer to `target_sample_rate`, unless `cancel` is set.
    ///
    /// The handing-over form of [`AudioBuffer::resample_to_with_cancel`]. At an equal rate,
    /// or for an empty buffer, it returns this buffer with no clone. Callers that own the
    /// buffer and drop it after the resample use this form, so a same-rate decode holds no
    /// second copy of the audio.
    pub fn resample_into_with_cancel(
        self,
        target_sample_rate: u32,
        cancel: &AtomicBool,
    ) -> Option<AudioBuffer> {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        if self.sample_rate == target_sample_rate || self.frames() == 0 {
            return Some(AudioBuffer {
                sample_rate: target_sample_rate,
                channels: self.channels,
            });
        }
        Some(AudioBuffer::new(
            target_sample_rate,
            resample::planar_with_cancel(
                &self.channels,
                self.sample_rate,
                target_sample_rate,
                cancel,
            )?,
        ))
    }

    /// Resample to `target_sample_rate`.
    ///
    /// A buffer that is already at the target rate, or that holds no frames, is copied unchanged.
    pub fn resample_to(&self, target_sample_rate: u32) -> AudioBuffer {
        if self.sample_rate == target_sample_rate || self.frames() == 0 {
            return AudioBuffer {
                sample_rate: target_sample_rate,
                channels: self.channels.clone(),
            };
        }
        AudioBuffer::new(
            target_sample_rate,
            resample::planar(&self.channels, self.sample_rate, target_sample_rate),
        )
    }
}

/// The error for a decode that the caller cancelled.
fn cancelled_error(path: &Path) -> DecodeError {
    DecodeError::new(DecodeErrorKind::Cancelled, path, "cancelled by the caller")
}

/// The native frame count a target-rate frame limit allows at one sample rate.
///
/// The count never passes the target count itself. At a higher native rate that second
/// bound holds the native buffer inside the byte share the target count implies, so the
/// decode peak (native buffer plus resampled buffer) stays under twice that share.
fn native_frame_limit(max_target_frames: Option<u64>, sample_rate: u32) -> Option<usize> {
    let target = max_target_frames?;
    let scaled = u128::from(target) * u128::from(sample_rate) / u128::from(TARGET_SAMPLE_RATE);
    let native = scaled.min(u128::from(target));
    Some(usize::try_from(native).unwrap_or(usize::MAX))
}

/// Grow one capped plane toward the next packet in large steps.
///
/// One step is one sixteenth of the native frame limit, never less than the packet and
/// never past the limit. A plane therefore copies about 16 times in one capped decode of
/// a song, instead of once for every packet. The count reaches 31 only when the limit is
/// below 32 packets. The limit counts decoded frames before any trim, because the plane
/// holds those frames too. Callers compare the length plus the packet with the
/// limit before this reserve, so the packet always fits under the clamp and the append
/// never grows by doubling. The decode still shrinks the plane at the end, so retained
/// capacity past the decoded length leaves with the shrink.
fn reserve_capped_step(channel: &mut Vec<f32>, packet_len: usize, limit: usize) {
    let needed = channel.len().saturating_add(packet_len);
    if channel.capacity() >= needed {
        return;
    }
    if limit == 0 {
        channel.reserve_exact(packet_len);
        return;
    }
    let step = (limit / 16).max(packet_len);
    let target = channel.len().saturating_add(step).max(needed).min(limit);
    channel.reserve_exact(target.saturating_sub(channel.len()));
}

/// The error for a decode that stopped at a frame limit.
fn frame_limit_error(
    path: &Path,
    seen_native: u64,
    sample_rate: u32,
    max_target_frames: u64,
) -> DecodeError {
    let seen_target = (u128::from(seen_native) * u128::from(TARGET_SAMPLE_RATE)
        / u128::from(sample_rate.max(1)))
    .min(u128::from(u64::MAX)) as u64;
    let mut error = DecodeError::new(
        DecodeErrorKind::FrameLimit,
        path,
        format!(
            "frame limit exceeded: {seen_native} frames at {sample_rate} Hz passed a limit of {max_target_frames} frames at {TARGET_SAMPLE_RATE} Hz"
        ),
    );
    error.frames_seen_at_target_rate = Some(seen_target);
    error
}

/// Decode a file and resample it to [`TARGET_SAMPLE_RATE`].
pub fn decode_file(path: impl AsRef<Path>) -> Result<AudioBuffer, DecodeError> {
    decode_file_with_cancel(path, &AtomicBool::new(false))
}

/// Decode a file and resample it, unless `cancel` is set.
///
/// The flag is checked between packets and between resample chunks. A set flag returns a
/// [`DecodeErrorKind::Cancelled`] error and no audio.
pub fn decode_file_with_cancel(
    path: impl AsRef<Path>,
    cancel: &AtomicBool,
) -> Result<AudioBuffer, DecodeError> {
    let path = path.as_ref();
    let native = decode_native_with_cancel(path, cancel)?;
    native
        .resample_into_with_cancel(TARGET_SAMPLE_RATE, cancel)
        .ok_or_else(|| cancelled_error(path))
}

/// Decode a file, resample it to [`TARGET_SAMPLE_RATE`], and return the SHA-256 of the whole file
/// as lowercase hex.
///
/// The hash follows the bytes the decoder reads, so the audio is not read twice (task 31 scope 4).
/// Only the bytes the decoder never reads, such as a tag after the audio, are read at the end. A
/// failed decode still finishes the hash and returns it in the error, when the file was read to
/// its end. See [`DecodeWithHashError`].
pub fn decode_file_with_sha256(
    path: impl AsRef<Path>,
) -> Result<(AudioBuffer, String), DecodeWithHashError> {
    decode_file_with_sha256_and_cancel(path, &AtomicBool::new(false), None)
}

/// Decode a file, resample it, hash it, unless `cancel` is set.
///
/// The flag is checked between packets and between resample chunks. A set
/// flag returns a [`DecodeErrorKind::Cancelled`] error with no hash. Any
/// other failed decode still finishes the hash when the file was read to
/// its end. This name carries no frame limit.
pub fn decode_file_with_sha256_cancel(
    path: impl AsRef<Path>,
    cancel: &AtomicBool,
) -> Result<(AudioBuffer, String), DecodeWithHashError> {
    decode_file_with_sha256_and_cancel(path, cancel, None)
}

/// Decode a file with its SHA-256, a cancel flag, and an optional frame limit.
///
/// The hash covers the bytes this decode reads, so the audio and the hash always belong to
/// the same open file. `max_target_frames` counts frames after the resample to
/// [`TARGET_SAMPLE_RATE`]. The decode stops inside its packet loop with a
/// [`DecodeErrorKind::FrameLimit`] error once the decoded count passes the limit. Callers
/// with no limit pass `None` and keep the old behavior. A cancelled decode returns no hash.
/// A resample cancel returns the finished hash. Any other failed decode still finishes the
/// hash when the file was read to its end.
pub fn decode_file_with_sha256_and_cancel(
    path: impl AsRef<Path>,
    cancel: &AtomicBool,
    max_target_frames: Option<u64>,
) -> Result<(AudioBuffer, String), DecodeWithHashError> {
    let path = path.as_ref();
    let no_hash = |error: DecodeError| DecodeWithHashError::new(error, None);
    let file = File::open(path)
        .map_err(|e| no_hash(DecodeError::new(DecodeErrorKind::Io, path, e.to_string())))?;
    let (source, hash) = hash::hashing(file)
        .map_err(|e| no_hash(DecodeError::new(DecodeErrorKind::Io, path, e.to_string())))?;
    let native = match decode_source(path, Box::new(source), cancel, max_target_frames) {
        Ok(native) => native,
        Err(error) => {
            // A cancelled decode skips the finish. The
            // caller discards the hash of a cancelled job, so reading the
            // unread tail for it is wasted work.
            if error.kind() == DecodeErrorKind::Cancelled {
                return Err(DecodeWithHashError::new(error, None));
            }
            // The decode failed, but the file bytes may still read to the end. Finish the hash,
            // so the caller can record the failed job against this input with no second read.
            // A finish that fails leaves no hash, and the decode error stays the failure.
            let input_sha256 = hash.finish().ok();
            return Err(DecodeWithHashError::new(error, input_sha256));
        }
    };
    let sha256 = hash.finish().map_err(|e| {
        no_hash(DecodeError::new(
            DecodeErrorKind::Io,
            path,
            format!("hash the input: {e}"),
        ))
    })?;
    // At the target rate the native buffer moves into the result. A resample call there
    // would clone a cap-sized buffer while the native one stays alive, and the pair peak
    // would pass the budget by a full buffer.
    if native.sample_rate() == TARGET_SAMPLE_RATE {
        return Ok((native, sha256));
    }
    let audio = native
        .resample_into_with_cancel(TARGET_SAMPLE_RATE, cancel)
        .ok_or_else(|| DecodeWithHashError::new(cancelled_error(path), Some(sha256.clone())))?;
    Ok((audio, sha256))
}

/// Hash a file without decoding it. The result is the SHA-256 of the whole file as lowercase hex.
///
/// The hash-only read exists for a job that skips before its decode (ticket 17). A skipped
/// history row still needs the input hash, and a second run over a library must not decode
/// every file just to learn that its output exists. The read reuses the same hashing reader
/// the decoder feeds, so both paths hash the same bytes. The flag is checked before each
/// block. A file that cannot be opened or read to its end returns an
/// [`DecodeErrorKind::Io`] error and no hash. A set flag returns a
/// [`DecodeErrorKind::Cancelled`] error and no hash.
pub fn hash_file(path: impl AsRef<Path>, cancel: &AtomicBool) -> Result<String, DecodeError> {
    use std::io::Read;

    let path = path.as_ref();
    let file =
        File::open(path).map_err(|e| DecodeError::new(DecodeErrorKind::Io, path, e.to_string()))?;
    let (mut source, hash) = hash::hashing(file)
        .map_err(|e| DecodeError::new(DecodeErrorKind::Io, path, e.to_string()))?;
    // Read block by block so a cancel lands within one block of the flag.
    let mut buffer = [0u8; 64 * 1024];
    loop {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(cancelled_error(path));
        }
        let read = source
            .read(&mut buffer)
            .map_err(|e| DecodeError::new(DecodeErrorKind::Io, path, e.to_string()))?;
        if read == 0 {
            break;
        }
    }
    drop(source);
    hash.finish()
        .map_err(|e| DecodeError::new(DecodeErrorKind::Io, path, format!("hash the input: {e}")))
}

/// Decode a file, keeping its native sample rate.
///
/// Opus always decodes at 48 kHz. Every other codec keeps the rate the container signals.
pub fn decode_file_native(path: &Path) -> Result<AudioBuffer, DecodeError> {
    decode_native_with_cancel(path, &AtomicBool::new(false))
}

/// Decode a file at its native rate, unless `cancel` is set between packets.
///
/// The triage scan uses this path. It measures at the native rate. The restore
/// path keeps [`decode_file_with_cancel`], which sends Apollo 44.1 kHz.
pub fn decode_file_native_with_cancel(
    path: impl AsRef<Path>,
    cancel: &AtomicBool,
) -> Result<AudioBuffer, DecodeError> {
    decode_native_with_cancel(path.as_ref(), cancel)
}

/// The count of real resamples on this thread. Test seam for the triage scan test.
#[cfg(test)]
pub(crate) fn resample_calls_for_test() -> usize {
    resample::resample_calls_for_test()
}

/// Decode a file at its native rate, unless `cancel` is set between packets.
fn decode_native_with_cancel(path: &Path, cancel: &AtomicBool) -> Result<AudioBuffer, DecodeError> {
    let file =
        File::open(path).map_err(|e| DecodeError::new(DecodeErrorKind::Io, path, e.to_string()))?;
    decode_source(path, Box::new(file), cancel, None)
}

/// Decode the open `source` of the file at `path`, keeping its native sample rate.
///
/// `path` names the file in errors and gives the format hint. Some formats also read their side
/// data, such as an edit list, from `path` directly.
fn decode_source(
    path: &Path,
    source: Box<dyn MediaSource>,
    cancel: &AtomicBool,
    max_target_frames: Option<u64>,
) -> Result<AudioBuffer, DecodeError> {
    let stream = MediaSourceStream::new(source, Default::default());

    let mut hint = Hint::new();
    if let Some(extension) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(extension);
    }

    let format = match symphonia::default::get_probe().probe(
        &hint,
        stream,
        FormatOptions::default(),
        MetadataOptions::default(),
    ) {
        Ok(format) => format,
        Err(error) => return Err(probe_failure(path, error)),
    };

    decode_format(path, format, cancel, max_target_frames)
}

/// The error for a failed probe. An Ogg Opus stream whose header the container probe rejects still
/// names itself when its mapping family is out of scope: read the `OpusHead` from the first Ogg
/// page directly, so a family-255 file reports the family rather than the dependency's rejection.
fn probe_failure(path: &Path, error: SymphoniaError) -> DecodeError {
    let named = read_ogg_opus_head(path)
        .and_then(|head| parse_opus_head(path, Some(&head)).err())
        .filter(|header| header.kind() == DecodeErrorKind::UnsupportedFormat);
    match named {
        Some(header) => DecodeError::new(
            DecodeErrorKind::UnsupportedFormat,
            path,
            header.reason().to_string(),
        ),
        None => DecodeError::new(DecodeErrorKind::UnsupportedFormat, path, error.to_string()),
    }
}

/// The Opus identification packet from the first Ogg page, when the file starts with one.
///
/// The `OpusHead` is the first packet of the first page, so the page header and its segment table
/// locate it. Only the first page is read, into a fixed-size buffer.
fn read_ogg_opus_head(path: &Path) -> Option<Vec<u8>> {
    let mut file = File::open(path).ok()?;
    let mut buffer = [0u8; 64 * 1024];
    let read = file.read(&mut buffer).ok()?;
    let data = &buffer[..read];
    if data.len() < 27 || &data[..4] != b"OggS" {
        return None;
    }
    let table_end = 27usize.checked_add(usize::from(data[26]))?;
    if data.len() < table_end {
        return None;
    }
    let mut packet_len = 0usize;
    for &lacing in &data[27..table_end] {
        packet_len = packet_len.checked_add(usize::from(lacing))?;
        if lacing < 255 {
            break;
        }
    }
    let packet_end = table_end.checked_add(packet_len)?;
    if packet_len < 8 || data.len() < packet_end {
        return None;
    }
    Some(data[table_end..packet_end].to_vec())
}

fn decode_format(
    path: &Path,
    mut format: Box<dyn FormatReader>,
    cancel: &AtomicBool,
    max_target_frames: Option<u64>,
) -> Result<AudioBuffer, DecodeError> {
    let (track_id, codec_params, track_time_base, track_duration, track_frames) = {
        let track = format.default_track(TrackType::Audio).ok_or_else(|| {
            DecodeError::new(DecodeErrorKind::NoAudioTrack, path, "no audio track")
        })?;
        let codec_params = track.codec_params.clone().ok_or_else(|| {
            DecodeError::new(
                DecodeErrorKind::NoAudioTrack,
                path,
                "the audio track has no codec parameters",
            )
        })?;
        (
            track.id,
            codec_params,
            track.time_base,
            track.duration,
            track.num_frames,
        )
    };

    let audio = codec_params.audio().ok_or_else(|| {
        DecodeError::new(
            DecodeErrorKind::NoAudioTrack,
            path,
            "the track is not audio",
        )
    })?;
    let channel_count = audio
        .channels
        .as_ref()
        .map_or(0, |channels| channels.count());
    if channel_count == 0 {
        return Err(DecodeError::new(
            DecodeErrorKind::UnsupportedFormat,
            path,
            "the audio track has no channel information",
        ));
    }

    if audio.codec == CODEC_ID_OPUS {
        return decode_opus(
            path,
            &mut *format,
            track_id,
            channel_count,
            audio.extra_data.as_deref(),
            cancel,
            max_target_frames,
        );
    }

    let sample_rate = audio.sample_rate.ok_or_else(|| {
        DecodeError::new(
            DecodeErrorKind::UnsupportedFormat,
            path,
            "unknown sample rate",
        )
    })?;
    // The track's duration is the number of valid media frames, in timebase units. When the
    // timebase is the reciprocal of the sample rate, that is a frame count, and the difference
    // from the decoded total is the container's trailing encoder padding.
    let sample_time_base = track_time_base == TimeBase::try_from_recip(sample_rate);
    // Symphonia fills `num_frames` from the container, but it is not always a declaration: for MP3
    // with no Xing, Info, or VBRI header it estimates the count from the bitrate and the physical
    // length. An estimate is not a completeness proof, and it can sit below the real count: the
    // first frames' average length does not hold for a variable rate file, so a trim to it cuts
    // audio off the end. Every other container here states an exact count (a WAV or AIFF data size,
    // a FLAC STREAMINFO total, an Ogg granule, an MP4 track timespan), so only MP3 needs its first
    // frame read.
    let count_declared = format.format_info().short_name != "mp3" || mp3_declares_frame_count(path);
    // Both the trim bound and the completeness check rest on that count, so both are skipped when
    // nothing declares it: a headerless MP3 keeps every frame it decodes, including its encoder
    // delay, because no header records how much of it to drop.
    let valid_frames = if sample_time_base && count_declared {
        track_duration.and_then(|duration| usize::try_from(duration.get()).ok())
    } else {
        None
    };
    let declared_frames = if sample_time_base && count_declared {
        track_frames
    } else {
        None
    };
    // An MP3 with no declared count also keeps its encoder delay: nothing records how much of it to
    // drop. The decoder's own gapless trim would cut to the estimate, so it is off for such a file
    // and on for every other one, where the count is exact and the padding must go.
    let gapless = count_declared;
    decode_with_symphonia(
        path,
        &mut *format,
        track_id,
        sample_rate,
        audio,
        Length {
            valid_frames,
            declared_frames,
            gapless,
            max_target_frames,
        },
        cancel,
    )
}

/// Only an ISO base media file carries an edit list the decoder must apply. Every other container
/// (WAV, FLAC, MP3, Vorbis, AIFF) must not even open the edit-list reader.
fn needs_edit_list(short_name: &str) -> bool {
    short_name == "isomp4"
}

/// Whether an MP3 stream declares its frame count with a Xing, Info, or VBRI header.
///
/// Symphonia estimates `num_frames` from the bitrate and the physical length when no such header
/// exists, so an estimate is not a declared count. Any leading ID3v2 tags are skipped by reading
/// only their headers, so a tag of any size does not hide the audio; then a fixed 8 KiB window is
/// read to locate the first MPEG frame and its tag. When no frame header is found in that window the
/// count is treated as undeclared.
fn mp3_declares_frame_count(path: &Path) -> bool {
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let Some(audio_start) = mp3_audio_start(&mut file) else {
        return false;
    };
    if file.seek(SeekFrom::Start(audio_start)).is_err() {
        return false;
    }
    let mut buffer = [0u8; 8 * 1024];
    let Ok(read) = file.read(&mut buffer) else {
        return false;
    };
    let data = &buffer[..read];
    let Some(start) = mp3_frame_start(data) else {
        return false;
    };
    let Some(side_info) = mp3_side_info_len(&data[start..]) else {
        return false;
    };
    // The VBRI header sits a fixed 32 bytes after the frame header; the Xing/Info tag sits after
    // the side information, whose length depends on the version and the channel mode.
    if let Some(tag) = data.get(start + 4 + 32..start + 4 + 36) {
        if tag == b"VBRI" {
            return true;
        }
    }
    let tag = start + 4 + side_info;
    match data.get(tag..tag + 4) {
        Some(kind) if kind == b"Xing" || kind == b"Info" => {
            // The base Xing/Info tag states a frame count only when bit 0 of its flags is set.
            read_u32_be(data, tag + 4).is_some_and(|flags| flags & 0x1 != 0)
        }
        _ => false,
    }
}

/// The physical offset of the audio, past any leading ID3v2 tags.
///
/// Each tag's 10-byte header is read and validated without reading its body, then the file is
/// positioned past it. The loop repeats while another ID3v2 header follows. A header whose
/// synchsafe size has a high bit set is not a tag, so the audio starts there.
fn mp3_audio_start<R: Read + Seek>(file: &mut R) -> Option<u64> {
    let mut offset = 0u64;
    loop {
        file.seek(SeekFrom::Start(offset)).ok()?;
        let mut header = [0u8; 10];
        let read = file.read(&mut header).ok()?;
        if read < 10 || &header[..3] != b"ID3" {
            return Some(offset);
        }
        if header[6..10].iter().any(|byte| *byte >= 0x80) {
            return Some(offset);
        }
        let size = header[6..10]
            .iter()
            .fold(0u64, |value, byte| (value << 7) | u64::from(*byte));
        let footer = header[5] & 0x10 != 0;
        offset = offset.checked_add(10 + size + if footer { 10 } else { 0 })?;
    }
}

/// The first MPEG audio frame offset in a window that starts at the audio.
fn mp3_frame_start(data: &[u8]) -> Option<usize> {
    let mut offset = 0usize;
    while offset + 4 <= data.len() {
        if is_mpeg_frame_header(&data[offset..offset + 4]) {
            return Some(offset);
        }
        offset += 1;
    }
    None
}

/// The side-information length of a frame, from its four-byte header, or `None` when the header is
/// not a valid MPEG audio frame.
fn mp3_side_info_len(header: &[u8]) -> Option<usize> {
    if header.len() < 4 || !is_mpeg_frame_header(&header[..4]) {
        return None;
    }
    let mpeg1 = (header[1] >> 3) & 0x3 == 0b11;
    let mono = (header[3] >> 6) & 0x3 == 0b11;
    Some(match (mpeg1, mono) {
        (true, false) => 32,
        (true, true) => 17,
        (false, false) => 17,
        (false, true) => 9,
    })
}

/// Whether four bytes look like an MPEG audio frame header.
fn is_mpeg_frame_header(header: &[u8]) -> bool {
    if header.len() < 4 || header[0] != 0xFF || header[1] & 0xE0 != 0xE0 {
        return false;
    }
    let version = (header[1] >> 3) & 0x3;
    let layer = (header[1] >> 1) & 0x3;
    let bitrate = (header[2] >> 4) & 0xF;
    let sample_rate = (header[2] >> 2) & 0x3;
    version != 0b01 && layer != 0b00 && bitrate != 0x0 && bitrate != 0xF && sample_rate != 0x3
}

/// A big-endian `u32` at `offset`, when in range.
fn read_u32_be(data: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        data.get(offset..offset + 4)?.try_into().unwrap(),
    ))
}

/// What the container states about the stream's length, and how the decoder must treat it.
///
/// All three fields come from one source: the container's frame count. When the container states
/// none, nothing bounds the end, nothing checks completeness, and the decoder keeps every frame it
/// produces.
struct Length {
    /// The end of the valid audio, in frames, when the container states it.
    valid_frames: Option<usize>,
    /// The declared count the decoder must reach, when the container states it.
    declared_frames: Option<u64>,
    /// Whether the decoder trims the encoder delay and padding that the count excludes.
    gapless: bool,
    /// The frame limit at the target rate, when the caller set one.
    max_target_frames: Option<u64>,
}

fn decode_with_symphonia(
    path: &Path,
    format: &mut dyn FormatReader,
    track_id: u32,
    sample_rate: u32,
    params: &AudioCodecParameters,
    length: Length,
    cancel: &AtomicBool,
) -> Result<AudioBuffer, DecodeError> {
    let max_target_frames = length.max_target_frames;
    let options = AudioDecoderOptions::default().gapless(length.gapless);
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(params, &options)
        .map_err(|e| DecodeError::new(DecodeErrorKind::UnsupportedFormat, path, e.to_string()))?;

    let mut channels: Vec<Vec<f32>> = Vec::new();
    let mut planes: Vec<Vec<f32>> = Vec::new();
    let mut rate = sample_rate;
    // An edit list can keep frames past the stated track length, so a mid-loop trim to the
    // stated length runs only where no edit list applies.
    let edit_may_keep_more = needs_edit_list(format.format_info().short_name);

    // An unknown-size Matroska Segment runs to the end of the file, which the demuxer reports as
    // an unexpected EOF. A structural scan proves that end is valid. Every other format, and a
    // truncated Matroska file, treats the same error as truncation.
    let accept_eof_at_end = if format.format_info().short_name == "mkv" {
        let mut reader = File::open(path)
            .map_err(|e| DecodeError::new(DecodeErrorKind::Io, path, e.to_string()))?;
        matroska::opus_trim(path, &mut reader, 0, sample_rate, cancel)?.valid_eof
    } else {
        false
    };

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(cancelled_error(path));
        }
        let packet = match format.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            Err(SymphoniaError::ResetRequired) => break,
            Err(SymphoniaError::IoError(error))
                if error.kind() == std::io::ErrorKind::UnexpectedEof && accept_eof_at_end =>
            {
                break
            }
            Err(e) => {
                return Err(DecodeError::new(
                    DecodeErrorKind::Decode,
                    path,
                    e.to_string(),
                ))
            }
        };
        if packet.track_id != track_id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(buffer) => {
                rate = buffer.spec().rate();
                buffer.copy_to_vecs_planar::<f32>(&mut planes);
                if channels.is_empty() {
                    channels = vec![Vec::new(); planes.len()];
                    // Reserve the stated length once, capped by the frame limit. Exact
                    // capacity from the start keeps growth copies and retained overshoot
                    // out of the capped pair peak. A stated length never reserves alone:
                    // without a limit the reserve stays at the old growth behavior.
                    if let (Some(valid), Some(limit)) = (
                        length.valid_frames,
                        native_frame_limit(max_target_frames, rate),
                    ) {
                        let want = valid.min(limit);
                        for channel in &mut channels {
                            channel.reserve_exact(want);
                        }
                    }
                }
                // Compare with the limit before the reserve. A packet that passes the limit
                // refuses here with the same frame count the old append-then-check order
                // reported. Grow in steps of one sixteenth of the limit whenever the capacity
                // cannot hold the next packet. This holds when the container states no length,
                // and also when it states too small a length. Exact growth per packet would
                // copy the plane for every packet. The end shrink releases the overshoot.
                if let Some(limit) = native_frame_limit(max_target_frames, rate) {
                    let packet_frames = planes.first().map_or(0, Vec::len);
                    let seen = channels[0].len() + packet_frames;
                    if seen > limit {
                        return Err(frame_limit_error(
                            path,
                            seen as u64,
                            rate,
                            max_target_frames.unwrap_or(0),
                        ));
                    }
                    for (channel, plane) in channels.iter_mut().zip(&planes) {
                        reserve_capped_step(channel, plane.len(), limit);
                    }
                }
                for (channel, plane) in channels.iter_mut().zip(&planes) {
                    channel.extend_from_slice(plane);
                }
                // On the capped path, trim back to the stated length as soon as the decode
                // passes it. A too-small stated length then retains only the stated frames.
                // The final trim below still applies the same bound, so this changes only
                // what stays allocated during the loop.
                if max_target_frames.is_some() && !edit_may_keep_more {
                    if let Some(valid) = length.valid_frames {
                        if channels[0].len() > valid {
                            for channel in &mut channels {
                                channel.truncate(valid);
                            }
                        }
                    }
                }
            }
            // A single bad packet is skipped; the rest of the file still decodes.
            Err(SymphoniaError::DecodeError(_)) | Err(SymphoniaError::IoError(_)) => continue,
            Err(SymphoniaError::ResetRequired) => break,
            Err(e) => {
                return Err(DecodeError::new(
                    DecodeErrorKind::Decode,
                    path,
                    e.to_string(),
                ))
            }
        }
    }

    if channels.is_empty() {
        return Err(DecodeError::new(
            DecodeErrorKind::Decode,
            path,
            "no decodable audio frames",
        ));
    }

    // Match ffmpeg's gapless length. The edit list gives the start trim and the presentation
    // length, so the end is exactly `start + duration`. Formats without an edit list fall back to
    // the track's declared duration, and otherwise keep every decoded frame.
    let decoded_frames = channels[0].len();
    // A container that declares a frame count must deliver at least that many frames. Fewer means
    // the file lost media: a truncated stream that still ends on a frame boundary, for example. The
    // count and the decoded total are compared in the same terms, because the MP3 decoder trims its
    // packet delay and padding itself and the declared count excludes those frames. Do not pad or
    // clamp; report it.
    if let Some(declared) = length
        .declared_frames
        .and_then(|declared| usize::try_from(declared).ok())
    {
        if decoded_frames < declared {
            return Err(DecodeError::new(
                DecodeErrorKind::Malformed,
                path,
                format!(
                    "the container declares {declared} frames but the decoder produced \
                     {decoded_frames}"
                ),
            ));
        }
    }
    // Only an MP4 container has an edit list. Skip the reader for every other format, so a WAV or
    // FLAC decode never opens it.
    let edit = if needs_edit_list(format.format_info().short_name) {
        mp4::edit_list_trim(path, track_id, rate)?
    } else {
        None
    };
    let start_trim = edit.map_or(0, |edit| edit.start);
    let valid_frames = match edit {
        Some(edit) => Some(start_trim.saturating_add(edit.duration)),
        None => length.valid_frames,
    };
    let end = valid_frames.unwrap_or(decoded_frames).min(decoded_frames);
    let start_trim = start_trim.min(end);
    // A stated length of zero, or a trim that removes every frame, yields no audio. Refuse
    // it instead of returning a silent buffer that callers mistake for a real track.
    if end == start_trim {
        return Err(DecodeError::new(
            DecodeErrorKind::Malformed,
            path,
            "the decoded stream holds no valid audio frames",
        ));
    }
    for channel in &mut channels {
        channel.truncate(end);
        channel.drain(..start_trim);
    }
    if max_target_frames.is_some() {
        // Release any growth overshoot before the caller holds this buffer through the
        // next file decode.
        for channel in &mut channels {
            channel.shrink_to_fit();
        }
    }
    Ok(AudioBuffer::new(rate, channels))
}

fn decode_opus(
    path: &Path,
    format: &mut dyn FormatReader,
    track_id: u32,
    channel_count: usize,
    extra_data: Option<&[u8]>,
    cancel: &AtomicBool,
    max_target_frames: Option<u64>,
) -> Result<AudioBuffer, DecodeError> {
    let head = parse_opus_head(path, extra_data)?;
    if head.channels != channel_count {
        return Err(DecodeError::new(
            DecodeErrorKind::Malformed,
            path,
            format!(
                "the Opus header declares {} channels but the track declares {channel_count}",
                head.channels
            ),
        ));
    }
    // Matroska carries the delay as the selected track's `CodecDelay` and the padding as each of
    // its blocks' `DiscardPadding`; symphonia surfaces neither. The scanner reads only those
    // elements through its own bounded reader, so it never loads the whole file. Ogg is not EBML,
    // so the scanner returns `None` and the Ogg path below runs instead.
    let matroska = {
        let mut reader = File::open(path)
            .map_err(|e| DecodeError::new(DecodeErrorKind::Io, path, e.to_string()))?;
        matroska::opus_trim(
            path,
            &mut reader,
            u64::from(track_id),
            OPUS_SAMPLE_RATE,
            cancel,
        )?
    };
    // A clean end of file is only a valid boundary for a Matroska stream whose structural scan
    // proved it. A truncated WebM fails the scan above, before this loop runs.
    let accept_eof_at_end = matroska.valid_eof;
    let matroska_trim = matroska.trim;

    let pre_skip = match &matroska_trim {
        Some(trim) => trim.pre_skip,
        None => head.pre_skip,
    };
    let mut decoder = build_opus_backend(path, &head)?;

    let mut channels: Vec<Vec<f32>> = vec![Vec::new(); channel_count];
    let mut block = vec![0f32; OPUS_MAX_FRAMES_PER_PACKET * channel_count];
    let mut trailing_padding = 0usize;

    // Each Matroska block holds `frames` decoded packets; apply its trim when the block ends.
    let blocks: &[matroska::BlockTrim] = matroska_trim.as_ref().map_or(&[], |trim| &trim.blocks);
    let mut block_index = 0usize;
    let mut packets_left = blocks.first().map_or(0, |entry| entry.frames);
    let mut block_start = 0usize;
    let mut in_block = !blocks.is_empty();

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(cancelled_error(path));
        }
        let packet = match format.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            Err(SymphoniaError::ResetRequired) => break,
            // An unknown-size Segment runs to the end of the file. Symphonia reports that clean
            // end as an unexpected EOF from its EBML iterator. Accept it only when the structural
            // scan validated the end; otherwise it is a truncation.
            Err(SymphoniaError::IoError(error))
                if error.kind() == std::io::ErrorKind::UnexpectedEof && accept_eof_at_end =>
            {
                break
            }
            Err(e) => {
                return Err(DecodeError::new(
                    DecodeErrorKind::Decode,
                    path,
                    e.to_string(),
                ))
            }
        };
        if packet.track_id != track_id {
            continue;
        }

        let decoded = decoder
            .decode(&packet.data, &mut block[..])
            .map_err(|reason| DecodeError::new(DecodeErrorKind::Decode, path, reason))?;

        if matroska_trim.is_none() {
            trailing_padding += packet.trim_end.get() as usize;
        }
        // Compare with the limit before the reserve and the append. A packet that passes
        // the limit refuses here with the same frame count the old append-then-check order
        // reported, and no doubling growth happens on the crossing packet.
        if let Some(limit) = native_frame_limit(max_target_frames, OPUS_SAMPLE_RATE) {
            let seen = channels[0].len() + decoded;
            if seen > limit {
                return Err(frame_limit_error(
                    path,
                    seen as u64,
                    OPUS_SAMPLE_RATE,
                    max_target_frames.unwrap_or(0),
                ));
            }
        }
        for (channel, plane) in channels.iter_mut().enumerate() {
            if let Some(limit) = native_frame_limit(max_target_frames, OPUS_SAMPLE_RATE) {
                reserve_capped_step(plane, decoded, limit);
            } else {
                plane.reserve(decoded);
            }
            for frame in 0..decoded {
                plane.push(block[frame * channel_count + channel]);
            }
        }

        if in_block {
            packets_left = packets_left.saturating_sub(1);
            if packets_left == 0 {
                apply_block_trim(
                    path,
                    &mut channels,
                    block_start,
                    blocks[block_index].padding,
                )?;
                block_index += 1;
                block_start = channels.first().map_or(0, Vec::len);
                match blocks.get(block_index) {
                    Some(entry) => packets_left = entry.frames,
                    None => in_block = false,
                }
            }
        }
    }

    let total = channels.first().map_or(0, Vec::len);
    if total == 0 {
        return Err(DecodeError::new(
            DecodeErrorKind::Decode,
            path,
            "no decodable Opus frames",
        ));
    }

    // libopus returns the whole decoded block, including the encoder's pre-skip. Symphonia does
    // not turn the Opus pre-skip into a per-packet trim, so drop it from the start here, using
    // the value from the identification header. For Ogg the trailing padding comes from the last
    // packets' trim; for Matroska the block trims above already removed both ends. Together these
    // make the decoded length exact.
    let end = total
        .checked_sub(trailing_padding)
        .filter(|end| *end >= pre_skip)
        .ok_or_else(|| {
            DecodeError::new(
                DecodeErrorKind::Decode,
                path,
                "the Opus pre-skip and padding exceed the decoded frame count",
            )
        })?;
    for plane in &mut channels {
        plane.truncate(end);
        plane.drain(..pre_skip);
    }
    if channels[0].is_empty() {
        return Err(DecodeError::new(
            DecodeErrorKind::Malformed,
            path,
            "the decoded Opus stream holds no valid audio frames",
        ));
    }

    // The `OpusHead` output gain is a signed Q7.8 decibel value. Apply it once as a float scale,
    // in both the single-stream and the multistream path; neither binding applies it for us. Keep
    // the samples as float and add no clipping.
    if head.output_gain != 0 {
        let scale = 10f32.powf(f32::from(head.output_gain) / (20.0 * 256.0));
        for plane in &mut channels {
            for sample in plane.iter_mut() {
                *sample *= scale;
            }
        }
    }
    if max_target_frames.is_some() {
        for plane in &mut channels {
            plane.shrink_to_fit();
        }
    }
    Ok(AudioBuffer::new(OPUS_SAMPLE_RATE, channels))
}

/// Remove one Matroska block's `DiscardPadding` from the decoded audio: a positive value from the
/// end of the block, a negative value from its start. The block runs from `start` to the current
/// end of `channels`, which is where every block so far has been appended.
fn apply_block_trim(
    path: &Path,
    channels: &mut [Vec<f32>],
    start: usize,
    padding: i64,
) -> Result<(), DecodeError> {
    let end = channels.first().map_or(0, Vec::len);
    let decoded = end.saturating_sub(start);
    let drop = usize::try_from(padding.unsigned_abs()).unwrap_or(usize::MAX);
    if drop == 0 {
        return Ok(());
    }
    if drop > decoded {
        return Err(DecodeError::new(
            DecodeErrorKind::Malformed,
            path,
            "a DiscardPadding is larger than its decoded block",
        ));
    }
    if padding > 0 {
        for channel in channels.iter_mut() {
            channel.truncate(end - drop);
        }
    } else {
        for channel in channels.iter_mut() {
            channel.drain(start..start + drop);
        }
    }
    Ok(())
}

/// The `OpusHead` identification header fields the decoder needs.
///
/// RFC 7845 section 5.1 defines the layout: bytes 0 to 7 are the magic, byte 8 is the version,
/// byte 9 is the channel count, bytes 10 and 11 are the pre-skip, bytes 16 and 17 are the signed
/// output gain in Q7.8 decibels, byte 18 is the channel mapping family, byte 19 is the stream
/// count, byte 20 is the coupled stream count, and bytes 21 onward are the mapping table, one
/// entry per channel.
#[derive(Debug)]
struct OpusHead {
    /// The channel count, from byte 9.
    channels: usize,
    /// The pre-skip, in samples at 48 kHz, from bytes 10 and 11.
    pre_skip: usize,
    /// The output gain, signed Q7.8 decibels, from bytes 16 and 17.
    output_gain: i16,
    /// The channel mapping family, from byte 18.
    mapping_family: u8,
    /// The number of elementary streams, from byte 19 (mapping family 0 always has one).
    stream_count: u8,
    /// The number of coupled streams, from byte 20.
    coupled_count: u8,
    /// The mapping table, one entry per channel.
    mapping: Vec<u8>,
}

/// Parse and validate the `OpusHead` identification header. A malformed or unsupported header
/// returns a typed error that names the file and the offending field.
fn parse_opus_head(path: &Path, extra_data: Option<&[u8]>) -> Result<OpusHead, DecodeError> {
    let malformed = |reason: &str| DecodeError::new(DecodeErrorKind::Malformed, path, reason);
    let data =
        extra_data.ok_or_else(|| malformed("the Opus track has no identification header"))?;
    if data.len() < 19 || &data[..8] != b"OpusHead" {
        return Err(malformed(
            "the Opus identification header is missing or truncated",
        ));
    }
    // RFC 7845 section 5.1: a version is compatible when its upper four bits are zero. Anything
    // else is a different, incompatible format.
    if data[8] >> 4 != 0 {
        return Err(malformed("the Opus header version is incompatible"));
    }
    let channels = usize::from(data[9]);
    if channels == 0 {
        return Err(malformed("the Opus header declares no channels"));
    }
    let pre_skip = usize::from(u16::from_le_bytes([data[10], data[11]]));
    let output_gain = i16::from_le_bytes([data[16], data[17]]);
    let mapping_family = data[18];
    let (stream_count, coupled_count, mapping) = match mapping_family {
        0 => {
            if channels > 2 {
                return Err(malformed(
                    "the Opus header declares more than two channels in mapping family 0",
                ));
            }
            (1, u8::from(channels == 2), (0..channels as u8).collect())
        }
        1 => {
            let table_end = 21usize
                .checked_add(channels)
                .ok_or_else(|| malformed("the Opus header channel count is out of range"))?;
            if data.len() < table_end {
                return Err(malformed(
                    "the Opus identification header is missing its mapping table",
                ));
            }
            let stream_count = data[19];
            let coupled_count = data[20];
            if stream_count == 0 || coupled_count > stream_count {
                return Err(malformed(
                    "the Opus header declares an invalid stream count",
                ));
            }
            let total = usize::from(stream_count) + usize::from(coupled_count);
            // RFC 7845 section 5.1 allows a decoded channel to be unassigned, so the stream and
            // coupled counts may exceed the channel count. The mapping table indexes into N + M
            // decoded streams, or 255 for silence.
            if total > 255 {
                return Err(malformed("the Opus header declares more than 255 streams"));
            }
            let mapping = data[21..table_end].to_vec();
            if mapping
                .iter()
                .any(|value| *value != 255 && usize::from(*value) >= total)
            {
                return Err(malformed(
                    "the Opus header's channel mapping is out of range",
                ));
            }
            (stream_count, coupled_count, mapping)
        }
        // Ruling for task 03: mapping family 255 is out of scope in every container. It must name
        // itself and its channel count, never the dependency's container-level rejection.
        255 => {
            return Err(DecodeError::new(
                DecodeErrorKind::UnsupportedFormat,
                path,
                format!("the Opus mapping family 255 with {channels} channels is not supported"),
            ))
        }
        other => {
            return Err(DecodeError::new(
                DecodeErrorKind::UnsupportedFormat,
                path,
                format!("the Opus channel mapping family {other} is not supported"),
            ))
        }
    };
    Ok(OpusHead {
        channels,
        pre_skip,
        output_gain,
        mapping_family,
        stream_count,
        coupled_count,
        mapping,
    })
}

/// The libopus decoder for one file: the single-stream decoder for unpacked mono or stereo, and
/// the multistream decoder for a mapped channel layout.
enum OpusBackend {
    Single(OpusDecoder),
    Mapped(OpusMsDecoder),
}

impl OpusBackend {
    /// Decode one packet into `output`, returning the number of frames per channel.
    fn decode(&mut self, packet: &[u8], output: &mut [f32]) -> Result<usize, String> {
        match self {
            Self::Single(decoder) => decoder
                .decode_float_to_slice(packet, output, false)
                .map_err(|e| e.message().to_string()),
            Self::Mapped(decoder) => decoder
                .decode_float_to_slice(packet, output, false)
                .map_err(|e| e.message().to_string()),
        }
    }
}

/// Build the decoder for a validated `OpusHead`.
///
/// Mapping family 0 is unpacked mono or stereo and uses the single-stream decoder. Every other
/// family carries a mapping table and uses libopus's multistream decoder, whose channel count is a
/// compile-time constant, so each supported count gets its own arm.
fn build_opus_backend(path: &Path, head: &OpusHead) -> Result<OpusBackend, DecodeError> {
    let rate = OpusSampleRate::Hz48000;
    if head.mapping_family == 0 {
        let opus_channels = match head.channels {
            1 => OpusChannels::Mono,
            2 => OpusChannels::Stereo,
            _ => {
                return Err(DecodeError::new(
                    DecodeErrorKind::Malformed,
                    path,
                    "the Opus header declares more than two channels in mapping family 0",
                ))
            }
        };
        let decoder = OpusDecoder::new(opus_channels, rate)
            .map_err(|e| DecodeError::new(DecodeErrorKind::Decode, path, e.message()))?;
        return Ok(OpusBackend::Single(decoder));
    }

    // Mapping family 1 uses the multistream decoder, whose channel count is a compile-time constant
    // of at most eight. A legal header outside that scope is unsupported, not malformed. Mapping
    // family 255 is rejected at the header, before this is reached.
    let total = usize::from(head.stream_count) + usize::from(head.coupled_count);
    if head.channels > 8 || total > head.channels {
        return Err(DecodeError::new(
            DecodeErrorKind::UnsupportedFormat,
            path,
            format!(
                "the Opus mapping family {} with {} channels and {} + {} streams is outside the \
                 supported range: family 0 unpacked mono and stereo, and family 1 up to eight \
                 channels whose stream and coupled counts sum to no more than the channel count",
                head.mapping_family, head.channels, head.stream_count, head.coupled_count
            ),
        ));
    }

    macro_rules! mapped {
        ($n:literal) => {{
            let mut mapping = [0u8; $n];
            mapping.copy_from_slice(&head.mapping[..$n]);
            let config =
                OpusMsConfig::<$n>::try_new(head.stream_count, head.coupled_count, mapping)
                    .ok_or_else(|| {
                        DecodeError::new(
                            DecodeErrorKind::Malformed,
                            path,
                            "the Opus channel mapping is invalid",
                        )
                    })?;
            let decoder = OpusMsDecoder::new(config, rate)
                .map_err(|e| DecodeError::new(DecodeErrorKind::Decode, path, e.message()))?;
            Ok(OpusBackend::Mapped(decoder))
        }};
    }

    match head.channels {
        1 => mapped!(1),
        2 => mapped!(2),
        3 => mapped!(3),
        4 => mapped!(4),
        5 => mapped!(5),
        6 => mapped!(6),
        7 => mapped!(7),
        8 => mapped!(8),
        other => Err(DecodeError::new(
            DecodeErrorKind::UnsupportedFormat,
            path,
            format!("Opus decode supports at most eight channels, not {other}"),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resample_to_the_same_rate_is_a_copy() {
        let buffer = AudioBuffer::new(44_100, vec![vec![0.0, 0.25, -0.5], vec![0.5, 0.0, 0.25]]);
        let resampled = buffer.resample_to(44_100);
        assert_eq!(resampled, buffer);
    }

    #[test]
    fn a_cancelled_resample_returns_none_and_a_live_one_matches() {
        let samples: Vec<f32> = (0..48_000usize)
            .map(|n| (n as f32 * 0.01).sin() * 0.25)
            .collect();
        let buffer = AudioBuffer::new(48_000, vec![samples]);
        assert!(
            buffer
                .resample_to_with_cancel(44_100, &AtomicBool::new(true))
                .is_none(),
            "a set flag cancels the resample"
        );
        let live = buffer
            .resample_to_with_cancel(44_100, &AtomicBool::new(false))
            .expect("a clear flag resamples");
        assert_eq!(
            live,
            buffer.resample_to(44_100),
            "the chunked resample matches the whole-buffer resample"
        );

        // The equal-rate shortcut checks the flag
        // first. The borrowed form still clones at an equal rate, but a set
        // flag must cancel before that clone.
        let same_rate = AudioBuffer::new(44_100, vec![vec![0.0, 0.25, -0.5]]);
        assert!(
            same_rate
                .resample_to_with_cancel(44_100, &AtomicBool::new(true))
                .is_none(),
            "a set flag cancels even at an equal rate"
        );
        let handed = same_rate
            .clone()
            .resample_into_with_cancel(44_100, &AtomicBool::new(false))
            .expect("a clear flag hands the buffer over");
        assert_eq!(handed, same_rate, "the handed-over buffer is unchanged");
        assert!(
            same_rate
                .clone()
                .resample_into_with_cancel(44_100, &AtomicBool::new(true))
                .is_none(),
            "the handing-over form also checks the flag first"
        );
    }

    #[test]
    fn a_cancelled_decode_returns_the_cancelled_kind() {
        let path = std::env::temp_dir().join(format!(
            "melomae-decode-cancel-{}.wav",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let frames = 4_410usize;
        let data_len = (frames * 2) as u32;
        let mut out = Vec::with_capacity(44 + frames * 2);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_len).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&44_100u32.to_le_bytes());
        out.extend_from_slice(&(44_100u32 * 2).to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_len.to_le_bytes());
        for n in 0..frames {
            let sample = (0.2
                * (2.0 * std::f64::consts::PI * 440.0 * n as f64 / 44_100.0).sin()
                * 32767.0) as i16;
            out.extend_from_slice(&sample.to_le_bytes());
        }
        std::fs::write(&path, out).expect("write the cancel probe wav");

        let error = decode_file_with_cancel(&path, &AtomicBool::new(true))
            .expect_err("a set flag cancels the decode");
        assert_eq!(error.kind(), DecodeErrorKind::Cancelled);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_frame_limit_stops_the_decode_and_names_the_seen_count() {
        let path = std::env::temp_dir().join(format!(
            "melomae-decode-limit-{}.wav",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let frames = 4_410usize;
        let data_len = (frames * 2) as u32;
        let mut out = Vec::with_capacity(44 + frames * 2);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_len).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&44_100u32.to_le_bytes());
        out.extend_from_slice(&(44_100u32 * 2).to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_len.to_le_bytes());
        for n in 0..frames {
            let sample = (0.2
                * (2.0 * std::f64::consts::PI * 440.0 * n as f64 / 44_100.0).sin()
                * 32767.0) as i16;
            out.extend_from_slice(&sample.to_le_bytes());
        }
        std::fs::write(&path, out).expect("write the limit probe wav");

        let error = decode_file_with_sha256_and_cancel(&path, &AtomicBool::new(false), Some(1_000))
            .expect_err("the limit must stop the decode");
        assert_eq!(error.error().kind(), DecodeErrorKind::FrameLimit);
        assert!(
            error.error().frames_seen_at_target_rate().unwrap_or(0) > 1_000,
            "seen count: {:?}",
            error.error().frames_seen_at_target_rate()
        );
        assert!(
            error.input_sha256().is_some(),
            "the hash still covers the whole file"
        );
        let (audio, sha256) =
            decode_file_with_sha256_and_cancel(&path, &AtomicBool::new(false), None)
                .expect("no limit decodes the whole file");
        assert_eq!(audio.frames(), frames);
        assert_eq!(Some(sha256.as_str()), error.input_sha256());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn the_restore_path_and_the_capped_path_agree_on_samples_and_hash() {
        let path = std::env::temp_dir().join(format!(
            "melomae-decode-agree-{}.wav",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let frames = 48_000usize;
        let data_len = (frames * 2 * 4) as u32;
        let mut out = Vec::with_capacity(44 + frames * 2 * 4);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_len).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&3u16.to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&48_000u32.to_le_bytes());
        out.extend_from_slice(&(48_000u32 * 8).to_le_bytes());
        out.extend_from_slice(&8u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_len.to_le_bytes());
        for n in 0..frames {
            let sample =
                (0.3 * (2.0 * std::f64::consts::PI * 440.0 * n as f64 / 48_000.0).sin()) as f32;
            out.extend_from_slice(&sample.to_le_bytes());
            out.extend_from_slice(&sample.to_le_bytes());
        }
        std::fs::write(&path, out).expect("write the agree probe wav");

        let restored = decode_file(&path).expect("the restore path decodes");
        let (capped, hash_capped) =
            decode_file_with_sha256_and_cancel(&path, &AtomicBool::new(false), None)
                .expect("the capped path decodes");
        let (_, hash_plain) = decode_file_with_sha256(&path).expect("the hash path decodes");
        assert_eq!(hash_capped, hash_plain);
        assert_eq!(capped.frames(), restored.frames());
        assert_eq!(capped.channel_count(), restored.channel_count());
        for (left, right) in capped
            .channels()
            .iter()
            .zip(restored.channels())
            .flat_map(|(a, b)| a.iter().zip(b))
        {
            assert_eq!(left.to_bits(), right.to_bits(), "samples must not change");
        }
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn decode_error_display_names_the_file_and_the_reason() {
        let error = DecodeError::new(
            DecodeErrorKind::Decode,
            Path::new("song.opus"),
            "bad packet",
        );
        assert_eq!(error.to_string(), "song.opus: bad packet");
        assert_eq!(error.reason(), "bad packet");
        assert_eq!(error.kind(), DecodeErrorKind::Decode);
    }

    #[test]
    fn decode_reports_a_missing_file_by_name() {
        let error = decode_file(Path::new("does-not-exist.mp3")).expect_err("must fail");
        assert_eq!(error.kind(), DecodeErrorKind::Io);
        assert!(error.to_string().contains("does-not-exist.mp3"));
    }

    #[test]
    #[should_panic(expected = "same length")]
    fn audio_buffer_rejects_ragged_planes() {
        AudioBuffer::new(44_100, vec![vec![0.0, 0.5], vec![0.0]]);
    }

    #[test]
    fn decode_source_never_spawns_a_process() {
        // The decoder must not depend on ffmpeg: only the test setup runs it. The needles are
        // built at runtime so this test does not match its own source.
        let needles = [
            concat!("Command", "::new"),
            concat!("process", "::Command"),
            concat!("std", "::process"),
        ];
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src")
            .join("decode");
        for entry in std::fs::read_dir(&dir).expect("read the decode source directory") {
            let path = entry.expect("read a decode source entry").path();
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).expect("read a decode source file");
            for needle in needles {
                assert!(
                    !text.contains(needle),
                    "{} must not spawn a process ({needle})",
                    path.display()
                );
            }
        }
    }

    #[test]
    fn only_the_mp4_container_needs_the_edit_list() {
        // These are symphonia's container short names. Only the MP4 reader carries an edit list.
        for short_name in ["wav", "flac", "mp3", "ogg", "aiff", "mkv"] {
            assert!(
                !needs_edit_list(short_name),
                "{short_name} must not open the edit-list reader"
            );
        }
        assert!(needs_edit_list("isomp4"));
    }

    /// A minimal `OpusHead` with the given channel count, mapping family, stream counts, and
    /// mapping table.
    fn opus_head(
        channels: u8,
        mapping_family: u8,
        stream_count: u8,
        coupled_count: u8,
        mapping: &[u8],
    ) -> Vec<u8> {
        let mut head = vec![0u8; 21 + usize::from(channels)];
        head[..8].copy_from_slice(b"OpusHead");
        head[9] = channels;
        head[18] = mapping_family;
        if mapping_family != 0 {
            head[19] = stream_count;
            head[20] = coupled_count;
            head[21..21 + mapping.len()].copy_from_slice(mapping);
        }
        head
    }

    #[test]
    fn a_bad_opus_head_returns_a_typed_error() {
        // Mapping family 0 allows only one or two channels, so a six-channel family 0 header is
        // malformed and must be rejected before any decoder is built.
        let head = opus_head(6, 0, 0, 0, &[]);
        let error = parse_opus_head(Path::new("bad.opus"), Some(&head)).expect_err("a bad header");
        assert_eq!(error.kind(), DecodeErrorKind::Malformed);
        assert!(
            error.reason().contains("mapping family 0"),
            "the error must name the bad field, got: {}",
            error.reason()
        );

        // A truncated header has no complete mapping table and is also malformed.
        let mut truncated = opus_head(6, 1, 4, 2, &[0, 1, 2, 3, 4, 5]);
        truncated.truncate(20);
        let error =
            parse_opus_head(Path::new("bad.opus"), Some(&truncated)).expect_err("truncated");
        assert_eq!(error.kind(), DecodeErrorKind::Malformed);

        // A coupled count larger than the stream count is malformed.
        let head = opus_head(6, 1, 2, 3, &[0, 1, 2, 3]);
        let error =
            parse_opus_head(Path::new("bad.opus"), Some(&head)).expect_err("bad stream counts");
        assert_eq!(error.kind(), DecodeErrorKind::Malformed);
    }

    #[test]
    fn a_valid_opus_head_reports_its_mapping() {
        // The standard 5.1 layout: four streams, two of them coupled, in Vorbis channel order.
        let head = opus_head(6, 1, 4, 2, &[0, 1, 2, 3, 4, 5]);
        let parsed = parse_opus_head(Path::new("good.opus"), Some(&head)).expect("a valid header");
        assert_eq!(parsed.channels, 6);
        assert_eq!(parsed.mapping_family, 1);
        assert_eq!(parsed.stream_count, 4);
        assert_eq!(parsed.coupled_count, 2);
        assert_eq!(parsed.mapping, vec![0, 1, 2, 3, 4, 5]);

        let stereo = parse_opus_head(Path::new("good.opus"), Some(&opus_head(2, 0, 0, 0, &[])))
            .expect("a valid stereo header");
        assert_eq!(stereo.stream_count, 1);
        assert_eq!(stereo.coupled_count, 1);
        assert_eq!(stereo.mapping, vec![0, 1]);
    }

    /// B3: a legal header with an unassigned decoded channel (C=2, N=2, M=1) parses, but the
    /// backend is out of scope and must return a typed `UnsupportedFormat`, never `Malformed`.
    #[test]
    fn an_unassigned_decoded_channel_is_unsupported() {
        let head = opus_head(2, 1, 2, 1, &[0, 1]);
        let parsed =
            parse_opus_head(Path::new("unused.opus"), Some(&head)).expect("a legal header");
        let error = match build_opus_backend(Path::new("unused.opus"), &parsed) {
            Ok(_) => panic!("an unassigned decoded channel is out of scope"),
            Err(error) => error,
        };
        assert_eq!(error.kind(), DecodeErrorKind::UnsupportedFormat);
        let reason = error.reason().to_string();
        assert!(reason.contains("family 1"), "{reason}");
        assert!(reason.contains("2 channels"), "{reason}");
        assert!(reason.contains("2") && reason.contains("1"), "{reason}");
    }

    /// D4: mapping family 255 is out of scope in every container, so the header parse itself
    /// returns a typed `UnsupportedFormat` that names the family and the channel count. This
    /// replaces the round-2 tests that expected family 255 within eight channels to build.
    #[test]
    fn family_255_is_unsupported_and_names_itself() {
        let head = opus_head(6, 255, 4, 2, &[0, 1, 2, 3, 4, 5]);
        let error = parse_opus_head(Path::new("f255.opus"), Some(&head))
            .expect_err("family 255 is out of scope");
        assert_eq!(error.kind(), DecodeErrorKind::UnsupportedFormat);
        let reason = error.reason().to_string();
        assert!(reason.contains("mapping family 255"), "{reason}");
        assert!(reason.contains("6 channels"), "{reason}");
    }

    /// B3: a version byte whose upper four bits are not zero is incompatible and malformed.
    #[test]
    fn an_incompatible_opus_version_is_malformed() {
        let mut head = opus_head(2, 0, 0, 0, &[]);
        head[8] = 16;
        let error = parse_opus_head(Path::new("bad.opus"), Some(&head))
            .expect_err("an incompatible version");
        assert_eq!(error.kind(), DecodeErrorKind::Malformed);
    }
}
