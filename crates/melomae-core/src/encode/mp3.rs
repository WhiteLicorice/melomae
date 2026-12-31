// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
//! MP3 writing: 44.1 kHz constant bitrate, joint stereo for stereo and mono for mono, through the
//! bundled LAME 4.1 C library in `mp3lame-sys`.
//!
//! The stream is written through a cancel-aware writer, one block of frames at a time, so memory
//! stays flat and a cancel lands inside the encode. LAME reserves the first frame for its
//! Xing/Info tag, which holds the encoder delay and padding. The encoder puts the finished LAME
//! frame into that reserved slot at the start of the file, so a decoder trims the delay and padding
//! and returns the exact input length.
//!
//! LAME's lowpass filter stays at the value LAME selects for each bitrate. `lame_set_lowpassfreq`
//! with 0 lets LAME choose it from the constant bitrate table. The report records the measured
//! cutoff at each bitrate and what turning the filter off at 320 kb/s costs.
//!
//! Samples outside the +/-1.0 range are clamped to the range and counted, like the integer FLAC
//! format (SRS section 7.4).

use std::ffi::c_int;
use std::io::{Seek, SeekFrom, Write};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};

use mp3lame_sys as lame;

use crate::decode::AudioBuffer;

use super::{Bitrate, EncodeFailure, EncodeOutcome, OutputFormat, WriteResult};

/// One block of frames passed to LAME per call, so the buffers stay small and a cancel is checked
/// often enough.
const BLOCK_FRAMES: usize = 16_384;

/// The LAME quality setting. 0 is the slowest and highest quality search, 2 the near-best setting
/// that LAME recommends for most work. The report records the measurement for both settings.
const DEFAULT_QUALITY: c_int = 2;

/// The lowpass cutoff LAME uses when this value is 0: one entry per constant bitrate in LAME's
/// table.
const DEFAULT_LOWPASS_HZ: c_int = 0;

/// The bytes LAME may need for one flush call at 44.1 kHz.
const FLUSH_BUFFER: usize = 7_200;

/// One LAME encoder instance and its owned allocation.
struct LameEncoder {
    gfp: *mut lame::lame_global_flags,
}

impl LameEncoder {
    fn new() -> Result<Self, EncodeFailure> {
        let gfp = unsafe { lame::lame_init() };
        if gfp.is_null() {
            return Err(EncodeFailure::Message(
                "create the MP3 encoder: LAME returned no instance".to_string(),
            ));
        }
        Ok(Self { gfp })
    }

    fn check(&mut self, code: c_int, what: &str) -> Result<(), EncodeFailure> {
        if code < 0 {
            return Err(EncodeFailure::Message(format!("{what}: LAME error {code}")));
        }
        Ok(())
    }
}

impl Drop for LameEncoder {
    fn drop(&mut self) {
        if !self.gfp.is_null() {
            unsafe {
                lame::lame_close(self.gfp);
            }
        }
    }
}

/// One encoder option set that the measurement tests can vary.
pub(super) struct Mp3Options {
    /// The LAME algorithm quality, 0 to 9.
    pub quality: c_int,
    /// The lowpass cutoff in Hz, 0 for LAME's choice, -1 for no lowpass filter.
    pub lowpass_hz: c_int,
}

impl Default for Mp3Options {
    fn default() -> Self {
        Self {
            quality: DEFAULT_QUALITY,
            lowpass_hz: DEFAULT_LOWPASS_HZ,
        }
    }
}

pub(super) fn write<W: Write + Seek>(
    writer: &mut W,
    source: &AudioBuffer,
    bitrate: Option<Bitrate>,
    cancel: &AtomicBool,
) -> WriteResult {
    write_with_options(writer, source, bitrate, cancel, Mp3Options::default())
}

/// Write one MP3 stream with explicit encoder options.
pub(super) fn write_with_options<W: Write + Seek>(
    writer: &mut W,
    source: &AudioBuffer,
    bitrate: Option<Bitrate>,
    cancel: &AtomicBool,
    options: Mp3Options,
) -> WriteResult {
    #[cfg(test)]
    super::maybe_panic_writer_for_test(OutputFormat::Mp3);
    let channels = source.channel_count();
    let mode = match channels {
        1 => lame::MPEG_mode::MONO,
        2 => lame::MPEG_mode::JOINT_STEREO,
        other => {
            return Err(EncodeFailure::Message(format!(
                "the MP3 encoder writes one or two channels, not {other}"
            )))
        }
    };
    let bitrate = bitrate
        .or_else(|| OutputFormat::Mp3.default_bitrate())
        .ok_or_else(|| {
            EncodeFailure::Message("the MP3 encoder has no bitrate choice".to_string())
        })?;
    let kbps = c_int::try_from(bitrate.kbps())
        .map_err(|_| EncodeFailure::Message("the MP3 bitrate does not fit LAME".to_string()))?;
    let frames = source.frames();

    let mut encoder = LameEncoder::new()?;
    unsafe {
        encoder.check(
            lame::lame_set_in_samplerate(encoder.gfp, source.sample_rate() as c_int),
            "set the MP3 sample rate",
        )?;
        encoder.check(
            lame::lame_set_num_channels(encoder.gfp, channels as c_int),
            "set the MP3 channel count",
        )?;
        encoder.check(
            lame::lame_set_mode(encoder.gfp, mode),
            "set the MP3 channel mode",
        )?;
        encoder.check(
            lame::lame_set_brate(encoder.gfp, kbps),
            "set the MP3 bitrate",
        )?;
        encoder.check(
            lame::lame_set_VBR(encoder.gfp, lame::vbr_mode::vbr_off),
            "enable MP3 constant bitrate",
        )?;
        encoder.check(
            lame::lame_set_quality(encoder.gfp, options.quality),
            "set the MP3 quality",
        )?;
        encoder.check(
            lame::lame_set_lowpassfreq(encoder.gfp, options.lowpass_hz),
            "set the MP3 lowpass filter",
        )?;
        encoder.check(
            lame::lame_set_bWriteVbrTag(encoder.gfp, 1),
            "enable the LAME tag",
        )?;
        encoder.check(lame::lame_init_params(encoder.gfp), "start the MP3 encoder")?;
    }

    let mut left = vec![0f32; BLOCK_FRAMES];
    let mut right = vec![0f32; BLOCK_FRAMES];
    let mut output = vec![0u8; BLOCK_FRAMES + BLOCK_FRAMES / 4 + FLUSH_BUFFER];
    let mut clamped = 0usize;
    let mut written = 0usize;
    let mut frame = 0usize;
    while frame < frames {
        if cancel.load(Ordering::Relaxed) {
            return Err(EncodeFailure::Cancelled);
        }
        let count = BLOCK_FRAMES.min(frames - frame);
        let planes = source.channels();
        for index in 0..count {
            let sample = planes[0][frame + index];
            if !(-1.0..=1.0).contains(&sample) {
                clamped += 1;
            }
            left[index] = sample.clamp(-1.0, 1.0);
        }
        if channels == 2 {
            for index in 0..count {
                let sample = planes[1][frame + index];
                if !(-1.0..=1.0).contains(&sample) {
                    clamped += 1;
                }
                right[index] = sample.clamp(-1.0, 1.0);
            }
        }
        let right_ptr = if channels == 2 {
            right.as_ptr()
        } else {
            left.as_ptr()
        };
        let encoded = unsafe {
            lame::lame_encode_buffer_ieee_float(
                encoder.gfp,
                left.as_ptr(),
                right_ptr,
                count as c_int,
                output.as_mut_ptr(),
                output.len() as c_int,
            )
        };
        if encoded < 0 {
            return Err(EncodeFailure::Message(format!(
                "encode MP3 frames: LAME error {encoded}"
            )));
        }
        let encoded = encoded as usize;
        if encoded > 0 {
            writer.write_all(&output[..encoded])?;
            written += encoded;
        }
        frame += count;
    }

    if cancel.load(Ordering::Relaxed) {
        return Err(EncodeFailure::Cancelled);
    }
    let flushed =
        unsafe { lame::lame_encode_flush(encoder.gfp, output.as_mut_ptr(), FLUSH_BUFFER as c_int) };
    if flushed < 0 {
        return Err(EncodeFailure::Message(format!(
            "finish the MP3 stream: LAME error {flushed}"
        )));
    }
    let flushed = flushed as usize;
    if flushed > 0 {
        writer.write_all(&output[..flushed])?;
        written += flushed;
    }

    // The reserved tag frame sits at the start of the audio. Replace it with the finished frame
    // that carries the encoder delay, the padding, and the frame count.
    let tag_size = unsafe { lame::lame_get_lametag_frame(encoder.gfp, ptr::null_mut(), 0) };
    if tag_size == 0 {
        return Err(EncodeFailure::Message(
            "the MP3 stream holds no LAME tag frame".to_string(),
        ));
    }
    if tag_size > written {
        return Err(EncodeFailure::Message(format!(
            "the LAME tag frame of {tag_size} bytes is larger than the {written} bytes written"
        )));
    }
    let mut tag = vec![0u8; tag_size];
    let tag_written =
        unsafe { lame::lame_get_lametag_frame(encoder.gfp, tag.as_mut_ptr(), tag.len()) };
    if tag_written != tag_size {
        return Err(EncodeFailure::Message(format!(
            "write the LAME tag frame: expected {tag_size} bytes, got {tag_written}"
        )));
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(EncodeFailure::Cancelled);
    }
    writer.seek(SeekFrom::Start(0))?;
    writer.write_all(&tag)?;
    writer.flush()?;
    Ok(EncodeOutcome { clamped })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;

    struct CancelAfterWrite<'a> {
        flag: &'a AtomicBool,
        writes: usize,
    }

    impl Write for CancelAfterWrite<'_> {
        fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
            self.flag.store(true, Ordering::SeqCst);
            self.writes += 1;
            Ok(buffer.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Seek for CancelAfterWrite<'_> {
        fn seek(&mut self, _position: SeekFrom) -> io::Result<u64> {
            Ok(0)
        }
    }

    #[test]
    fn a_full_disk_error_ends_the_mp3_stream_as_an_io_failure() {
        struct FullWriter;
        impl Write for FullWriter {
            fn write(&mut self, _buffer: &[u8]) -> io::Result<usize> {
                Err(io::Error::new(io::ErrorKind::StorageFull, "disk full"))
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        impl Seek for FullWriter {
            fn seek(&mut self, _position: SeekFrom) -> io::Result<u64> {
                Ok(0)
            }
        }

        let source = AudioBuffer::new(44_100, vec![vec![0.0; 44_100], vec![0.0; 44_100]]);
        let error = write_with_options(
            &mut FullWriter,
            &source,
            Some(Bitrate::Kbps320),
            &AtomicBool::new(false),
            Mp3Options::default(),
        )
        .expect_err("a full disk must fail the write");
        match error {
            EncodeFailure::Io(error) => {
                assert_eq!(error.kind(), io::ErrorKind::StorageFull);
            }
            other => panic!("expected an I/O failure, got {other:?}"),
        }
    }

    #[test]
    fn a_cancel_after_the_first_block_stops_the_mp3_stream_inside_the_encode() {
        let frames = BLOCK_FRAMES + 8_192;
        let source = AudioBuffer::new(44_100, vec![vec![0.0; frames], vec![0.0; frames]]);
        let flag = AtomicBool::new(false);
        let mut writer = CancelAfterWrite {
            flag: &flag,
            writes: 0,
        };
        let error = write_with_options(
            &mut writer,
            &source,
            Some(Bitrate::Kbps320),
            &flag,
            Mp3Options::default(),
        )
        .expect_err("the flag set by the first write must stop the next block");
        assert!(matches!(error, EncodeFailure::Cancelled), "{error:?}");
        assert_eq!(writer.writes, 1, "the stream stopped after the first block");
    }
}
