// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
//! FLAC writing: 24-bit, at the input sample rate, with the pure-Rust `flacenc` encoder.
//!
//! `flacenc` supports up to 24 bits per sample (`flacenc::constant::MAX_BITS_PER_SAMPLE`), so the
//! pure-Rust encoder covers the required depth and no C library is needed. Samples are rounded to
//! the nearest 24-bit value with no dither. Samples outside the +/-1.0 range are clamped to the
//! 24-bit rails, and the count of clamped samples is returned.
//!
//! The writer streams. It writes the STREAMINFO block first with the
//! total sample count, encodes one block at a time through the public
//! `flacenc::encode_fixed_size_frame`, writes each frame at once, and patches the frame sizes
//! and the MD5 by seek at the end. Frames encode in runs of consecutive frames, one run per
//! thread, because `flacenc` keeps its working buffers in thread locals that a fresh thread
//! rebuilds for every frame. Nothing of the encoded stream is retained: peak memory is the
//! audio buffer plus one batch. The bytes equal the former whole-stream writer.

use std::io::{Seek, SeekFrom, Write};
use std::sync::atomic::{AtomicBool, Ordering};

use flacenc::bitsink::{BitSink, ByteSink};
use flacenc::component::BitRepr;
use flacenc::error::{OutputError, Verify};
use flacenc::source::{Context, Fill, FrameBuf};

use crate::decode::AudioBuffer;

use super::{EncodeFailure, EncodeOutcome, WriteResult};

/// The FLAC sample depth. The task requires 24 bits, and `flacenc` supports exactly that maximum.
const BITS_PER_SAMPLE: usize = 24;

/// The full scale of the signed 24-bit range: 2^23.
const SCALE: f64 = 8_388_608.0;

/// The largest 24-bit sample, `2^23 - 1`.
const MAX_SAMPLE: i32 = 8_388_607;

/// The smallest 24-bit sample, `-2^23`.
const MIN_SAMPLE: i32 = -8_388_608;

/// How much encoded audio the streaming sink holds before it writes through.
const FLUSH_BYTES: usize = 64 * 1024;

/// Consecutive frames one encoder thread encodes before it ends. The encoder keeps its
/// window table and buffers in thread locals, so a thread that stops after one frame pays
/// that setup for every frame. A run amortizes it over the run.
const RUN_FRAMES: usize = 32;

/// The most encoder threads in flight, whatever the machine offers.
const MAX_THREADS: usize = 16;

/// The batch memory budget in bytes. A batch holds its frame buffers and its encoded
/// frames. The budget keeps the batch plus the encoder thread locals inside the 64 MB the
/// brief allows over the audio buffer.
const BATCH_BUDGET_BYTES: usize = 32 * 1024 * 1024;

/// How an encoder thread stopped. It crosses the thread join as data because the encoder
/// error type is not Send.
enum EncodeThreadFailure {
    Cancelled,
    Message(String),
}

/// The failure for a panicked encoder thread, with its payload text when it has one.
///
/// A panic in the encoder is a normal encode error of the job. It must not crash the thread
/// that runs the batch.
fn thread_failure(payload: Box<dyn std::any::Any + Send>) -> EncodeThreadFailure {
    if let Some(text) = payload.downcast_ref::<String>() {
        return EncodeThreadFailure::Message(format!("the encoder thread panicked: {text}"));
    }
    if let Some(text) = payload.downcast_ref::<&str>() {
        return EncodeThreadFailure::Message(format!("the encoder thread panicked: {text}"));
    }
    EncodeThreadFailure::Message("the encoder thread panicked".to_string())
}

/// File offsets inside the STREAMINFO block the final patch writes. The block starts after the
/// 4 byte magic and its own 4 byte header: minimum frame size (3 bytes) at 12, maximum frame
/// size (3 bytes) at 15, and the MD5 (16 bytes) at 26. The block sizes stay at the fixed block
/// size and the total is correct from the first byte, so those never patch.
const OFFSET_MIN_FRAME_SIZE: u64 = 12;
const OFFSET_MAX_FRAME_SIZE: u64 = 15;
const OFFSET_MD5: u64 = 26;

// The sink never errors. A cancel and a write failure both make
// it discard bits, because the frame writer unwraps a destination error
// and would panic. The writer reads the recorded state after each frame
// and returns the failure itself.

/// A bit sink that streams into the writer and checks the cancel flag per write.
///
/// It packs bits with the same `ByteSink` the whole-stream writer used. At a
/// byte alignment with a full buffer it writes the packed bytes through and
/// clears the buffer. The byte sequence is therefore the same as one write
/// of the whole stream. Memory stays bounded by the flush size plus one
/// frame of bits, instead of the whole encoded stream.
struct StreamingSink<'w, 'a> {
    writer: &'w mut dyn Write,
    cancel: &'a AtomicBool,
    buffer: ByteSink,
    /// Set when the flag was seen. Bits after that point are discarded, so
    /// the frame writer finishes the current frame into the void. The
    /// caller checks the flag between frames and stops there.
    cancelled: bool,
    /// The first write failure, with its original error. Bits after it are
    /// discarded like a cancel. The caller returns it after the frame, so
    /// the user reads the disk-full reason and the transaction removes the
    /// temporary file. Only the first failure is kept.
    write_error: Option<std::io::Error>,
}

impl<'w, 'a> StreamingSink<'w, 'a> {
    fn stopped(&mut self) -> bool {
        if self.cancel.load(Ordering::Relaxed) {
            self.cancelled = true;
        }
        self.cancelled || self.write_error.is_some()
    }

    fn flush_aligned(&mut self) {
        if self.buffer.len().is_multiple_of(8) && self.buffer.as_slice().len() >= FLUSH_BYTES {
            if self.write_error.is_none() && !self.cancelled {
                if let Err(error) = self.writer.write_all(self.buffer.as_slice()) {
                    self.write_error = Some(error);
                }
            }
            self.buffer.clear();
        }
    }
}

fn infallible<T>(result: Result<T, std::convert::Infallible>) -> T {
    match result {
        Ok(value) => value,
        Err(error) => match error {},
    }
}

impl BitSink for StreamingSink<'_, '_> {
    type Error = std::convert::Infallible;

    fn align_to_byte(&mut self) -> Result<usize, Self::Error> {
        if self.stopped() {
            return Ok(0);
        }
        let pads = infallible(self.buffer.align_to_byte());
        self.flush_aligned();
        Ok(pads)
    }

    fn write_lsbs<T: flacenc::bitsink::Bits>(
        &mut self,
        val: T,
        n: usize,
    ) -> Result<(), Self::Error> {
        if !self.stopped() {
            infallible(self.buffer.write_lsbs(val, n));
        }
        Ok(())
    }

    fn write_msbs<T: flacenc::bitsink::Bits>(
        &mut self,
        val: T,
        n: usize,
    ) -> Result<(), Self::Error> {
        if !self.stopped() {
            infallible(self.buffer.write_msbs(val, n));
        }
        Ok(())
    }

    fn write<T: flacenc::bitsink::Bits>(&mut self, val: T) -> Result<(), Self::Error> {
        if !self.stopped() {
            infallible(self.buffer.write(val));
        }
        Ok(())
    }
}

fn map_sink_error(error: OutputError<StreamingSink<'_, '_>>) -> EncodeFailure {
    match error {
        OutputError::Sink(infallible) => match infallible {},
        other => EncodeFailure::Message(format!("the FLAC stream is malformed: {other}")),
    }
}

pub(super) fn write<W: Write + Seek>(
    writer: &mut W,
    source: &AudioBuffer,
    cancel: &AtomicBool,
) -> WriteResult {
    let channels = source.channel_count();
    let frames = source.frames();

    let config = flacenc::config::Encoder::default()
        .into_verified()
        .map_err(|(_, error)| {
            EncodeFailure::Message(format!("the FLAC encoder config is invalid: {error}"))
        })?;
    let block_size = config.block_size;

    // The STREAMINFO object serves the header write and the per-frame calls. Its block sizes
    // stay at the fixed block size and its total is the known frame count, as the former
    // whole-stream writer left them after its reset.
    let mut header =
        flacenc::component::Stream::new(source.sample_rate() as usize, channels, BITS_PER_SAMPLE)
            .map_err(|error| {
            EncodeFailure::Message(format!("the FLAC stream info is invalid: {error}"))
        })?;
    header
        .stream_info_mut()
        .set_block_sizes(block_size, block_size)
        .map_err(|error| EncodeFailure::Message(format!("set the FLAC block sizes: {error}")))?;
    header.stream_info_mut().set_total_samples(frames);

    let mut context = Context::new(BITS_PER_SAMPLE, channels);
    let mut interleaved = vec![0i32; block_size * channels];
    let mut clamped = 0usize;
    let mut min_frame_size = u32::MAX;
    let mut max_frame_size = 0u32;

    // One thread per available core, at most MAX_THREADS. Each thread encodes a run of
    // RUN_FRAMES consecutive frames per batch. The batch frame count also fits the memory
    // budget at about 7 bytes per sample (4 for the frame buffer, about 3 for the encoded
    // frame of noise).
    let threads = std::thread::available_parallelism()
        .map(|parallel| parallel.get())
        .unwrap_or(1)
        .min(MAX_THREADS);
    let per_frame_bytes = (block_size * channels * 7).max(1);
    let by_memory = (BATCH_BUDGET_BYTES / per_frame_bytes).max(threads);
    let batch_frames = (threads * RUN_FRAMES).min(by_memory).max(1);

    {
        let mut sink = StreamingSink {
            writer,
            cancel,
            buffer: ByteSink::new(),
            cancelled: false,
            write_error: None,
        };
        // The magic and the STREAMINFO block header. The sink buffer is empty, so the bytes go to
        // the writer directly. No metadata block follows, so STREAMINFO is the last block (0x80).
        sink.writer
            .write_all(&[0x66, 0x4C, 0x61, 0x43, 0x80, 0, 0, 34])
            .map_err(EncodeFailure::Io)?;
        header
            .stream_info()
            .write(&mut sink)
            .map_err(map_sink_error)?;
        if let Some(error) = sink.write_error.take() {
            return Err(EncodeFailure::Io(error));
        }
        let info = header.stream_info();

        let mut block_start = 0usize;
        while block_start < frames {
            // Fill one batch of frame buffers in order. The context fill updates the MD5 and
            // the frame number in the same order the former reader did.
            let mut window: Vec<(FrameBuf, usize)> = Vec::new();
            while window.len() < batch_frames && block_start + window.len() * block_size < frames {
                if cancel.load(Ordering::Relaxed) {
                    return Err(EncodeFailure::Cancelled);
                }
                let taken = block_size.min(frames - (block_start + window.len() * block_size));
                let base = block_start + window.len() * block_size;
                for local in 0..taken {
                    for (channel, plane) in source.channels().iter().enumerate() {
                        let sample = plane[base + local];
                        if !(-1.0..=1.0).contains(&sample) {
                            clamped += 1;
                        }
                        interleaved[local * channels + channel] = quantize(sample);
                    }
                }
                let mut framebuf = FrameBuf::with_size(channels, block_size).map_err(|error| {
                    EncodeFailure::Message(format!("create the FLAC frame buffer: {error}"))
                })?;
                (&mut framebuf, &mut context)
                    .fill_interleaved(&interleaved[..taken * channels])
                    .map_err(|error| {
                        EncodeFailure::Message(format!("fill the FLAC frame buffer: {error}"))
                    })?;
                let frame_number = context.current_frame_number().unwrap_or(0);
                window.push((framebuf, frame_number));
            }

            // Encode the batch in runs. Each thread takes RUN_FRAMES consecutive frame
            // buffers and checks the flag between its frames, so its encoder thread locals
            // build once per run. The runs join in batch order and write in that order.
            let encoded: Vec<Result<Vec<flacenc::component::Frame>, EncodeThreadFailure>> =
                std::thread::scope(|scope| {
                    let config = &config;
                    let info = &info;
                    let cancel = &cancel;
                    let handles: Vec<_> = window
                        .chunks(RUN_FRAMES)
                        .map(|run| {
                            scope.spawn(move || {
                                let mut frames = Vec::with_capacity(run.len());
                                for (framebuf, frame_number) in run {
                                    if cancel.load(Ordering::Relaxed) {
                                        return Err(EncodeThreadFailure::Cancelled);
                                    }
                                    match flacenc::encode_fixed_size_frame(
                                        config,
                                        framebuf,
                                        *frame_number,
                                        info,
                                    ) {
                                        Ok(frame) => frames.push(frame),
                                        Err(error) => {
                                            return Err(EncodeThreadFailure::Message(
                                                error.to_string(),
                                            ));
                                        }
                                    }
                                }
                                Ok(frames)
                            })
                        })
                        .collect();
                    handles
                        .into_iter()
                        .map(|handle| {
                            handle
                                .join()
                                .unwrap_or_else(|payload| Err(thread_failure(payload)))
                        })
                        .collect()
                });

            for run in encoded {
                let run = run.map_err(|failure| match failure {
                    EncodeThreadFailure::Cancelled => EncodeFailure::Cancelled,
                    EncodeThreadFailure::Message(message) => {
                        EncodeFailure::Message(format!("the FLAC encoder failed: {message}"))
                    }
                })?;
                for frame in run {
                    if cancel.load(Ordering::Relaxed) {
                        return Err(EncodeFailure::Cancelled);
                    }
                    let frame_bytes = (frame.count_bits() / 8) as u32;
                    min_frame_size = min_frame_size.min(frame_bytes);
                    max_frame_size = max_frame_size.max(frame_bytes);
                    frame.write(&mut sink).map_err(map_sink_error)?;
                    if let Some(error) = sink.write_error.take() {
                        return Err(EncodeFailure::Io(error));
                    }
                }
            }
            block_start += window.len() * block_size;
        }

        if !sink.cancelled && sink.write_error.is_none() {
            sink.writer.write_all(sink.buffer.as_slice())?;
        }
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(EncodeFailure::Cancelled);
    }
    // Patch the header fields that only the finished frames decide.
    let patch = |writer: &mut W, offset: u64, bytes: &[u8]| -> Result<(), EncodeFailure> {
        writer.seek(SeekFrom::Start(offset))?;
        writer.write_all(bytes)?;
        Ok(())
    };
    patch(
        writer,
        OFFSET_MIN_FRAME_SIZE,
        &min_frame_size.to_be_bytes()[1..],
    )?;
    patch(
        writer,
        OFFSET_MAX_FRAME_SIZE,
        &max_frame_size.to_be_bytes()[1..],
    )?;
    patch(writer, OFFSET_MD5, &context.md5_digest())?;
    writer.flush()?;
    Ok(EncodeOutcome { clamped })
}

/// Quantize one float sample to the signed 24-bit range, rounding to nearest and clamping to the
/// rails. `flacenc` requires input samples in `-2^23 ..= 2^23 - 1`.
fn quantize(sample: f32) -> i32 {
    let scaled = (f64::from(sample) * SCALE).round();
    scaled.clamp(f64::from(MIN_SAMPLE), f64::from(MAX_SAMPLE)) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quantize_rounds_to_nearest_and_clamps_to_the_rails() {
        assert_eq!(quantize(0.0), 0);
        assert_eq!(quantize(0.5), 4_194_304);
        assert_eq!(quantize(-0.5), -4_194_304);
        assert_eq!(quantize(1.0), MAX_SAMPLE, "the positive rail is 2^23 - 1");
        assert_eq!(quantize(-1.0), MIN_SAMPLE);
        assert_eq!(quantize(2.0), MAX_SAMPLE);
        assert_eq!(quantize(-9.0), MIN_SAMPLE);
    }

    #[test]
    fn a_flac_stream_records_24_bit_samples() {
        let source = AudioBuffer::new(44_100, vec![vec![0.25; 16]]);
        let mut cursor = std::io::Cursor::new(Vec::new());
        write(&mut cursor, &source, &AtomicBool::new(false)).expect("write the FLAC");
        let bytes = cursor.into_inner();

        assert_eq!(&bytes[0..4], b"fLaC");
        let block_header = &bytes[4..8];
        assert_eq!(
            block_header[0] & 0x7F,
            0,
            "the first block must be STREAMINFO"
        );
        let length = u32::from_be_bytes([0, block_header[1], block_header[2], block_header[3]]);
        assert_eq!(length, 34, "STREAMINFO is 34 bytes");

        let info = &bytes[8..8 + 34];
        let sample_rate = (usize::from(info[10]) << 12)
            | (usize::from(info[11]) << 4)
            | (usize::from(info[12]) >> 4);
        let channels = ((info[12] >> 1) & 0x07) + 1;
        let bits_per_sample =
            ((usize::from(info[12] & 0x01) << 4) | (usize::from(info[13]) >> 4)) + 1;
        assert_eq!(sample_rate, 44_100);
        assert_eq!(channels, 1);
        assert_eq!(
            bits_per_sample, 24,
            "the stream must declare 24-bit samples"
        );
    }

    #[test]
    fn a_flac_reports_each_sample_outside_the_unit_range() {
        let source = AudioBuffer::new(44_100, vec![vec![1.5, -1.5, 0.5, 1.0, -1.0]]);
        let mut cursor = std::io::Cursor::new(Vec::new());
        let outcome = write(&mut cursor, &source, &AtomicBool::new(false)).expect("write the FLAC");
        assert_eq!(outcome.clamped, 2);
    }

    #[test]
    fn a_preset_flag_stops_the_writer_before_any_block() {
        // Deterministic cancel pin: with the flag set
        // before the first block, no frame buffer fills and the writer
        // reaches no output byte. The timed latency test stays as a safety
        // net only.
        let source = AudioBuffer::new(44_100, vec![vec![0.25; 512]]);
        let mut cursor = std::io::Cursor::new(Vec::new());
        let error = write(&mut cursor, &source, &AtomicBool::new(true))
            .expect_err("a preset flag cancels the write");
        assert!(matches!(error, EncodeFailure::Cancelled), "{error:?}");
        assert_eq!(
            cursor.into_inner().len(),
            8,
            "only the magic and block header precede the first block check, so no frame byte ran"
        );
    }

    /// A writer that accepts a byte budget and then reports a full disk.
    struct FullDiskWriter {
        accepted: usize,
        budget: usize,
        position: u64,
    }

    impl std::io::Write for FullDiskWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            if self.accepted >= self.budget {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::StorageFull,
                    "simulated disk full",
                ));
            }
            let taken = (self.budget - self.accepted).min(buf.len());
            self.accepted += taken;
            self.position += taken as u64;
            Ok(taken)
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Seek for FullDiskWriter {
        fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
            self.position = match pos {
                SeekFrom::Start(offset) => offset,
                SeekFrom::Current(delta) => (self.position as i64 + delta) as u64,
                SeekFrom::End(delta) => (self.accepted as i64 + delta) as u64,
            };
            Ok(self.position)
        }
    }

    #[test]
    fn a_full_disk_mid_frame_returns_the_write_error_without_panicking() {
        // The frame writer unwraps a destination error, so the sink
        // must record the first write error, discard the rest, and let the
        // caller return it after the frame.
        let frames = 4096 * 24;
        let mut state = 0x2545_F491_4F6C_DD1Du64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % 2_000_001) as i32 - 1_000_000
        };
        let left: Vec<f32> = (0..frames).map(|_| next() as f32 / 1_000_000.0).collect();
        let right: Vec<f32> = (0..frames).map(|_| next() as f32 / 1_000_000.0).collect();
        let source = AudioBuffer::new(44_100, vec![left, right]);
        let mut writer = FullDiskWriter {
            accepted: 0,
            budget: 70_000,
            position: 0,
        };

        let error = write(&mut writer, &source, &AtomicBool::new(false))
            .expect_err("a full disk fails the write");
        let EncodeFailure::Io(io) = error else {
            panic!("a full disk is an io failure, got {error:?}");
        };
        assert_eq!(io.kind(), std::io::ErrorKind::StorageFull, "{io}");
        assert!(io.to_string().contains("simulated disk full"), "{io}");
        assert_eq!(
            writer.accepted, 70_000,
            "no byte is accepted after the disk fills"
        );
    }

    #[test]
    fn a_thread_panic_payload_becomes_an_encoder_failure_message() {
        // A panic in an encode thread is a normal encode error of
        // that job, with the payload text kept. The join site must not
        // expect, because an expect would crash the batch worker.
        let failure = thread_failure(Box::new("the window table broke".to_string()));
        let EncodeThreadFailure::Message(text) = failure else {
            panic!("a String payload is a message failure");
        };
        assert!(text.contains("the window table broke"), "{text}");

        let failure = thread_failure(Box::new("static text"));
        let EncodeThreadFailure::Message(text) = failure else {
            panic!("a str payload is a message failure");
        };
        assert!(text.contains("static text"), "{text}");

        let failure = thread_failure(Box::new(42i32));
        assert!(
            matches!(failure, EncodeThreadFailure::Message(_)),
            "a payload without text still becomes a message failure"
        );
    }

    #[test]
    fn the_streaming_sink_discards_bits_when_the_flag_is_set() {
        let mut bytes = Vec::new();
        let mut sink = StreamingSink {
            writer: &mut bytes,
            cancel: &AtomicBool::new(true),
            buffer: ByteSink::new(),
            cancelled: false,
            write_error: None,
        };
        sink.write_lsbs(7u8, 3)
            .expect("a set flag discards instead of erroring, so the frame writer cannot panic");
        assert!(sink.cancelled, "the sink records the cancel");
        assert!(bytes.is_empty(), "a discarded write reaches no writer");
    }
}
