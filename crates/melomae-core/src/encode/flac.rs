//! FLAC writing: 24-bit, at the input sample rate, with the pure-Rust `flacenc` encoder.
//!
//! `flacenc` supports up to 24 bits per sample (`flacenc::constant::MAX_BITS_PER_SAMPLE`), so the
//! pure-Rust encoder covers the required depth and no C library is needed. Samples are rounded to
//! the nearest 24-bit value with no dither. Samples outside the +/-1.0 range are clamped to the
//! 24-bit rails, and the count of clamped samples is returned.
//!
//! The writer streams (fix round 5, point 16). It writes the STREAMINFO block first with the
//! total sample count, encodes one block at a time through the public
//! `flacenc::encode_fixed_size_frame`, writes each frame at once, and patches the frame sizes
//! and the MD5 by seek at the end. Persistent worker threads encode the frames, because
//! `flacenc` keeps its working buffers in thread locals that a fresh thread rebuilds for
//! every frame. Nothing of the encoded stream is retained: peak memory is the audio buffer
//! plus one batch. The bytes equal the former whole-stream writer.

use std::fmt;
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

/// The most encoder worker threads, whatever the machine offers.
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

/// File offsets inside the STREAMINFO block the final patch writes. The block starts after the
/// 4 byte magic and its own 4 byte header: minimum frame size (3 bytes) at 12, maximum frame
/// size (3 bytes) at 15, and the MD5 (16 bytes) at 26. The block sizes stay at the fixed block
/// size and the total is correct from the first byte, so those never patch.
const OFFSET_MIN_FRAME_SIZE: u64 = 12;
const OFFSET_MAX_FRAME_SIZE: u64 = 15;
const OFFSET_MD5: u64 = 26;

/// Why the streaming sink stopped. A cancel never appears here: the sink
/// discards bits on a cancel instead of erroring, because the frame writer
/// unwraps a destination error and would panic. The writer checks the flag
/// itself between frames.
#[derive(Debug)]
enum FlacSinkError {
    /// The output writer failed.
    Io(std::io::Error),
}

impl fmt::Display for FlacSinkError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for FlacSinkError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
        }
    }
}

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
}

impl<'w, 'a> StreamingSink<'w, 'a> {
    fn check(&mut self) -> bool {
        if self.cancel.load(Ordering::Relaxed) {
            self.cancelled = true;
        }
        self.cancelled
    }

    fn flush_aligned(&mut self) -> Result<(), FlacSinkError> {
        if self.buffer.len().is_multiple_of(8) && self.buffer.as_slice().len() >= FLUSH_BYTES {
            if !self.cancelled {
                self.writer
                    .write_all(self.buffer.as_slice())
                    .map_err(FlacSinkError::Io)?;
            }
            self.buffer.clear();
        }
        Ok(())
    }
}

fn infallible<T>(result: Result<T, std::convert::Infallible>) -> T {
    match result {
        Ok(value) => value,
        Err(error) => match error {},
    }
}

impl BitSink for StreamingSink<'_, '_> {
    type Error = FlacSinkError;

    fn align_to_byte(&mut self) -> Result<usize, Self::Error> {
        if self.check() {
            return Ok(0);
        }
        let pads = infallible(self.buffer.align_to_byte());
        self.flush_aligned()?;
        Ok(pads)
    }

    fn write_lsbs<T: flacenc::bitsink::Bits>(
        &mut self,
        val: T,
        n: usize,
    ) -> Result<(), Self::Error> {
        if !self.check() {
            infallible(self.buffer.write_lsbs(val, n));
        }
        Ok(())
    }

    fn write_msbs<T: flacenc::bitsink::Bits>(
        &mut self,
        val: T,
        n: usize,
    ) -> Result<(), Self::Error> {
        if !self.check() {
            infallible(self.buffer.write_msbs(val, n));
        }
        Ok(())
    }

    fn write<T: flacenc::bitsink::Bits>(&mut self, val: T) -> Result<(), Self::Error> {
        if !self.check() {
            infallible(self.buffer.write(val));
        }
        Ok(())
    }
}

fn map_sink_error(error: OutputError<StreamingSink<'_, '_>>) -> EncodeFailure {
    match error {
        OutputError::Sink(FlacSinkError::Io(io)) => EncodeFailure::Io(io),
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

    // One persistent worker per available core, at most MAX_THREADS. The workers live for
    // the whole encode, so their encoder thread locals build once. The batch frame count
    // fits the memory budget at about 7 bytes per sample (4 for the frame buffer, about 3
    // for the encoded frame of noise).
    let threads = std::thread::available_parallelism()
        .map(|parallel| parallel.get())
        .unwrap_or(1)
        .min(MAX_THREADS);
    let per_frame_bytes = (block_size * channels * 7).max(1);
    let by_memory = (BATCH_BUDGET_BYTES / per_frame_bytes).max(threads);
    let batch_frames = (threads * 32).min(by_memory).max(1);

    {
        let mut sink = StreamingSink {
            writer,
            cancel,
            buffer: ByteSink::new(),
            cancelled: false,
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
        let info = header.stream_info();

        // Persistent workers for the whole encode. Jobs and results travel over bounded
        // channels sized by one batch, so the in-flight memory stays inside the budget
        // and the main thread never waits on a full queue while feeding. Each worker
        // checks the flag before the frame it takes.
        let write_batches = std::thread::scope(|scope| -> WriteResult {
            let (job_tx, job_rx) =
                std::sync::mpsc::sync_channel::<(usize, FrameBuf, usize)>(batch_frames);
            let job_rx = std::sync::Arc::new(std::sync::Mutex::new(job_rx));
            let (res_tx, res_rx) = std::sync::mpsc::sync_channel::<(
                usize,
                Result<flacenc::component::Frame, EncodeThreadFailure>,
            )>(batch_frames);
            for _ in 0..threads {
                let job_rx = std::sync::Arc::clone(&job_rx);
                let res_tx = res_tx.clone();
                let config = &config;
                let info = &info;
                let cancel = &cancel;
                scope.spawn(move || loop {
                    let job = job_rx.lock().expect("the job queue lock").recv();
                    let Ok((index, framebuf, frame_number)) = job else {
                        break;
                    };
                    let result = if cancel.load(Ordering::Relaxed) {
                        Err(EncodeThreadFailure::Cancelled)
                    } else {
                        flacenc::encode_fixed_size_frame(config, &framebuf, frame_number, info)
                            .map_err(|error| EncodeThreadFailure::Message(error.to_string()))
                    };
                    if res_tx.send((index, result)).is_err() {
                        break;
                    }
                });
            }
            drop(res_tx);

            let mut block_start = 0usize;
            while block_start < frames {
                // Fill one batch of frame buffers in order. The context fill updates the MD5 and
                // the frame number in the same order the former reader did.
                let mut window: Vec<(FrameBuf, usize)> = Vec::new();
                while window.len() < batch_frames
                    && block_start + window.len() * block_size < frames
                {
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
                    let mut framebuf =
                        FrameBuf::with_size(channels, block_size).map_err(|error| {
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

                // Send the batch to the workers and collect every answer. Results land by
                // batch index, so the write order is the frame order.
                let batch_len = window.len();
                for (local, (framebuf, frame_number)) in window.into_iter().enumerate() {
                    job_tx.send((local, framebuf, frame_number)).map_err(|_| {
                        EncodeFailure::Message("the FLAC encoder stopped".to_string())
                    })?;
                }
                let mut results: Vec<
                    Option<Result<flacenc::component::Frame, EncodeThreadFailure>>,
                > = Vec::new();
                results.resize_with(batch_len, || None);
                for _ in 0..batch_len {
                    let (local, result) = res_rx.recv().map_err(|_| {
                        EncodeFailure::Message("the FLAC encoder stopped".to_string())
                    })?;
                    results[local] = Some(result);
                }

                for result in results {
                    if cancel.load(Ordering::Relaxed) {
                        return Err(EncodeFailure::Cancelled);
                    }
                    let frame =
                        result
                            .expect("every job answered")
                            .map_err(|failure| match failure {
                                EncodeThreadFailure::Cancelled => EncodeFailure::Cancelled,
                                EncodeThreadFailure::Message(message) => EncodeFailure::Message(
                                    format!("the FLAC encoder failed: {message}"),
                                ),
                            })?;
                    let frame_bytes = (frame.count_bits() / 8) as u32;
                    min_frame_size = min_frame_size.min(frame_bytes);
                    max_frame_size = max_frame_size.max(frame_bytes);
                    frame.write(&mut sink).map_err(map_sink_error)?;
                }
                block_start += batch_len * block_size;
            }
            Ok(EncodeOutcome { clamped })
        });
        write_batches?;

        if !sink.cancelled {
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
        // Deterministic cancel pin (fix round 5, point 9): with the flag set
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

    #[test]
    fn the_streaming_sink_discards_bits_when_the_flag_is_set() {
        let mut bytes = Vec::new();
        let mut sink = StreamingSink {
            writer: &mut bytes,
            cancel: &AtomicBool::new(true),
            buffer: ByteSink::new(),
            cancelled: false,
        };
        sink.write_lsbs(7u8, 3)
            .expect("a set flag discards instead of erroring, so the frame writer cannot panic");
        assert!(sink.cancelled, "the sink records the cancel");
        assert!(bytes.is_empty(), "a discarded write reaches no writer");
    }
}
