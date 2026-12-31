// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
//! Ogg Vorbis writing: 44.1 kHz variable bitrate through the bundled libvorbis (aoTuV and
//! Lancer patches) in `vorbis_rs`.
//!
//! The encoder uses libvorbis pure quality VBR mode (`QualityVbr`), not the nominal bitrate mode:
//! the nominal bitrate mode fails for mono at 256 kb/s and above because libvorbis divides the
//! requested rate by the channel count and the uncoupled setup template stops at 240 kb/s per
//! channel. Quality mode accepts every choice for mono and stereo. The choices name libvorbis
//! quality presets, not exact mean rates: Ogg Vorbis is variable bitrate, so the mean bitrate is
//! content dependent and often lower than the nominal number.
//!
//! | Choice | libvorbis quality |
//! |---|---|
//! | 128 | 0.4 |
//! | 192 | 0.6 |
//! | 256 | 0.8 |
//! | 320 | 0.9 |
//! | 500 | 1.0 (quality 10, top preset; mean varies with content) |
//!
//! The libvorbis Ogg writer sets the final page granule position to the exact sample count, so a
//! decoder returns the exact input length. The input samples are not clamped: Vorbis is a floating
//! point codec and does not require the integer +/-1.0 range.

use std::io::Write;
use std::num::{NonZeroU32, NonZeroU8};
use std::sync::atomic::{AtomicBool, Ordering};

use vorbis_rs::{
    VorbisBitrateManagementStrategy, VorbisEncoder, VorbisEncoderBuilder, VorbisError,
};

use crate::decode::AudioBuffer;

use super::{Bitrate, EncodeFailure, EncodeOutcome, OutputFormat, WriteResult};

/// The rate Vorbis outputs in Melomae. Vorbis takes the 44.1 kHz rate of the input.
const OUTPUT_RATE: u32 = 44_100;

/// The fixed Ogg stream serial number.
const SERIAL: i32 = 0x4d45_4c4f;

/// Frames passed per encode call. libvorbis documents 1024 as a reasonable block size.
const BLOCK_FRAMES: usize = 1024;

/// The libvorbis quality factor for a bitrate choice.
fn quality_for(bitrate: Bitrate) -> f32 {
    match bitrate {
        Bitrate::Kbps128 => 0.4,
        Bitrate::Kbps192 => 0.6,
        Bitrate::Kbps256 => 0.8,
        Bitrate::Kbps320 => 0.9,
        Bitrate::Kbps500 => 1.0,
    }
}

/// Map one vorbis_rs error to the encoder failure kind, keeping a cancel as a cancel.
fn map_error(error: VorbisError, what: &str) -> EncodeFailure {
    match error {
        VorbisError::Io(io) => EncodeFailure::from(io),
        other => EncodeFailure::Message(format!("{what}: {other}")),
    }
}

pub(super) fn write(
    writer: &mut dyn Write,
    source: &AudioBuffer,
    bitrate: Option<Bitrate>,
    cancel: &AtomicBool,
) -> WriteResult {
    write_with_quality(writer, source, bitrate, cancel, None)
}

/// Write one Ogg Vorbis stream, with an optional explicit quality override for measurement.
pub(super) fn write_with_quality(
    writer: &mut dyn Write,
    source: &AudioBuffer,
    bitrate: Option<Bitrate>,
    cancel: &AtomicBool,
    quality_override: Option<f32>,
) -> WriteResult {
    #[cfg(test)]
    super::maybe_panic_writer_for_test(OutputFormat::Vorbis);
    let channels = source.channel_count();
    if channels == 0 || channels > 2 {
        return Err(EncodeFailure::Message(format!(
            "the Ogg Vorbis encoder writes one or two channels, not {channels}"
        )));
    }
    let bitrate = bitrate
        .or_else(|| OutputFormat::Vorbis.default_bitrate())
        .ok_or_else(|| {
            EncodeFailure::Message("the Ogg Vorbis encoder has no bitrate choice".to_string())
        })?;
    let quality = quality_override.unwrap_or_else(|| quality_for(bitrate));
    let rate = NonZeroU32::new(OUTPUT_RATE).expect("44.1 kHz is not zero");
    let channel_count = NonZeroU8::new(channels as u8).expect("one or two channels");
    let mut builder = VorbisEncoderBuilder::new_with_serial(rate, channel_count, writer, SERIAL);
    builder.bitrate_management_strategy(VorbisBitrateManagementStrategy::QualityVbr {
        target_quality: quality,
    });
    let mut encoder = builder
        .build()
        .map_err(|error| map_error(error, "build the Ogg Vorbis encoder"))?;

    let frames = source.frames();
    let planes = source.channels();
    let mut start = 0usize;
    while start < frames {
        if cancel.load(Ordering::Relaxed) {
            return Err(EncodeFailure::Cancelled);
        }
        let end = (start + BLOCK_FRAMES).min(frames);
        let block: Vec<&[f32]> = planes.iter().map(|plane| &plane[start..end]).collect();
        encoder
            .encode_audio_block(&block)
            .map_err(|error| map_error(error, "encode an Ogg Vorbis block"))?;
        start = end;
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(EncodeFailure::Cancelled);
    }
    finish(encoder)?;
    Ok(EncodeOutcome { clamped: 0 })
}

/// Finish and flush an encoder, turning its error into the crate failure kind.
fn finish(encoder: VorbisEncoder<&mut dyn Write>) -> Result<(), EncodeFailure> {
    encoder
        .finish()
        .map(|_sink| ())
        .map_err(|error| map_error(error, "finish the Ogg Vorbis stream"))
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

    #[test]
    fn a_full_disk_error_ends_the_vorbis_stream_as_an_io_failure() {
        struct FullWriter;
        impl Write for FullWriter {
            fn write(&mut self, _buffer: &[u8]) -> io::Result<usize> {
                Err(io::Error::new(io::ErrorKind::StorageFull, "disk full"))
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let source = AudioBuffer::new(44_100, vec![vec![0.0; 44_100], vec![0.0; 44_100]]);
        let error = write_with_quality(
            &mut FullWriter,
            &source,
            Some(Bitrate::Kbps320),
            &AtomicBool::new(false),
            None,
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
    fn a_cancel_after_the_first_write_stops_the_vorbis_stream_inside_the_encode() {
        let frames = BLOCK_FRAMES * 8;
        let source = AudioBuffer::new(44_100, vec![vec![0.0; frames], vec![0.0; frames]]);
        let flag = AtomicBool::new(false);
        let mut writer = CancelAfterWrite {
            flag: &flag,
            writes: 0,
        };
        let error = write_with_quality(&mut writer, &source, Some(Bitrate::Kbps320), &flag, None)
            .expect_err("the flag set by the first write must stop the next block");
        assert!(matches!(error, EncodeFailure::Cancelled), "{error:?}");
        assert!(writer.writes >= 1, "the stream wrote at least one page");
    }
}
