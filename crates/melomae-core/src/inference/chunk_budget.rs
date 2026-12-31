// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
//! Choose the restore chunk size from the memory available at job start.
//!
//! SRS §6.4 and §12.3 require that a long file does not exhaust RAM. The peak
//! memory of a restore is the whole-file reserve plus the peak inference memory
//! of one chunk. The inference peak is modeled as a baseline plus a cost per
//! padded channel-second:
//!
//! ```text
//! peak = PEAK_BASE_BYTES + PEAK_BYTES_PER_CHANNEL_SECOND x (chunk + 2 x pad)
//! ```
//!
//! Task 01 first fitted `0.36 GB + 0.58 GB x channel-seconds` on a single
//! session run. Task 05 measured the real engine and found that the ONNX
//! Runtime CPU memory arena grew the peak across chunks, from about 11 GB after
//! the first chunk to 22 GB after the last on a 60 s input. The engine now
//! turns the arena off (see `inference::OnnxOptions`), and the constants below
//! are fitted on that shipping path. The engine runs one channel at a time
//! (Stack §C), so a padded second is one padded channel-second. The two values
//! are decimal bytes (1 GB = 1e9 bytes).
//!
//! The whole-file reserve ([`file_reserve_bytes`]) does not depend on the
//! chunk. The chooser reserves it before it picks a chunk, because the engine
//! holds whole-file buffers that grow with the file length.

use std::fmt;

use super::InferenceError;

/// The smallest chunk the chooser will pick, in seconds (task 05 scope 4).
pub const MIN_CHUNK_SECONDS: u64 = 4;

/// The largest chunk the chooser will pick, in seconds (task 05 scope 4).
pub const MAX_CHUNK_SECONDS: u64 = 30;

/// The audio inferred beyond each chunk edge and then discarded, in seconds
/// (task 05 scope 4).
pub const PAD_SECONDS: u64 = 1;

/// The available memory is divided by this value to give the peak budget
/// (task 05 scope 3).
pub const BUDGET_DIVISOR: u64 = 2;

/// The peak baseline, in bytes, fitted on the shipping engine path (task 05).
pub const PEAK_BASE_BYTES: u64 = 206_745_941;

/// The peak growth per padded channel-second, in bytes, fitted on the shipping
/// engine path (task 05).
pub const PEAK_BYTES_PER_CHANNEL_SECOND: u64 = 541_471_232;

/// The size of one `f32` sample, in bytes.
const BYTES_PER_SAMPLE: u64 = 4;

/// The frame count and channel count of the file a restore will process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileShape {
    /// The number of frames in the file.
    pub frames: u64,
    /// The number of channels in the file.
    pub channels: u64,
}

/// The whole-file buffers a restore holds for a file of this shape, in bytes.
///
/// The chunked engine allocates two buffers the length of the file, one for
/// the blended output and one for the weight sums. It also keeps every
/// finished channel. During the last channel it holds
/// `(channels + 1) x frames` samples of `f32`. The reserve counts one more
/// buffer of this length as a margin, so it uses `(channels + 2) x frames`.
/// The caller holds the decoded input as well, `channels x frames` samples of
/// `f32`. The reserve is the sum:
///
/// ```text
/// reserve = (2 x channels + 2) x frames x 4 bytes
/// ```
///
/// The decoded input is resident by the time a chunk runs. The reserve does not
/// depend on the chunk. It does not count the ONNX allocations or the per-chunk
/// tensors, which the inference peak covers.
pub fn file_reserve_bytes(shape: FileShape) -> u64 {
    (2 * shape.channels + 2) * shape.frames * BYTES_PER_SAMPLE
}

/// Which memory the `budget_bytes` and `available_bytes` fields name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChunkBudgetKind {
    /// Both fields name host memory. The CPU chooser uses this kind.
    HostMemory,
    /// Both fields name video memory. The host fields name host memory.
    VideoMemory,
    /// The video memory could not be read. Both fields carry zero.
    VideoMemoryUnknown,
}

/// The chunk the chooser picks, with the memory numbers behind it.
///
/// A caller logs this with its [`Display`](fmt::Display) implementation
/// (task 05 scope 7). Task 17 writes the text to the job row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChunkBudget {
    /// The chosen chunk length, in whole seconds.
    pub chunk_seconds: u64,
    /// The whole-file reserve for this file, in bytes ([`file_reserve_bytes`]).
    pub reserve_bytes: u64,
    /// The predicted peak memory of one padded chunk, in bytes.
    ///
    /// On the CPU this is host memory. On the GPU this is video memory.
    pub predicted_peak_bytes: u64,
    /// The predicted peak host memory of one padded chunk, in bytes.
    ///
    /// On the CPU this equals `predicted_peak_bytes`. On the GPU this is the
    /// measured host cost of one chunk.
    pub predicted_host_peak_bytes: u64,
    /// The budget the `kind` field names, in bytes.
    pub budget_bytes: u64,
    /// The available memory the `kind` field names, in bytes.
    pub available_bytes: u64,
    /// The host budget, in bytes. The CPU chooser sets this to `budget_bytes`.
    pub host_budget_bytes: u64,
    /// The free host memory at job start, in bytes.
    pub host_available_bytes: u64,
    /// Which memory the budget and available fields name.
    pub kind: ChunkBudgetKind,
}

impl ChunkBudget {
    /// The host total for this chunk, in bytes.
    ///
    /// On the CPU the total is the reserve plus the predicted peak. Both
    /// parts sit in host memory. The sum faces `budget_bytes` there. On the
    /// GPU the total is the reserve plus the predicted host peak. Both parts
    /// sit in host memory. The sum faces `host_budget_bytes` there. The GPU
    /// predicted peak is video memory and faces the video memory budget in
    /// the `VideoMemory` kind.
    pub fn total_bytes(&self) -> u64 {
        match self.kind {
            ChunkBudgetKind::HostMemory => self.reserve_bytes + self.predicted_peak_bytes,
            ChunkBudgetKind::VideoMemory | ChunkBudgetKind::VideoMemoryUnknown => {
                self.reserve_bytes + self.predicted_host_peak_bytes
            }
        }
    }
}

impl fmt::Display for ChunkBudget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind {
            ChunkBudgetKind::HostMemory => write!(
                f,
                "chunk {}s: reserve {} bytes, predicted inference peak {} bytes, total {} bytes, \
                 budget {} bytes, available {} bytes",
                self.chunk_seconds,
                self.reserve_bytes,
                self.predicted_peak_bytes,
                self.total_bytes(),
                self.budget_bytes,
                self.available_bytes
            ),
            ChunkBudgetKind::VideoMemory => {
                write!(
                    f,
                    "chunk {}s: reserve {} bytes, predicted video memory peak {} bytes, \
                     video memory budget {} bytes, free video memory {} bytes, \
                     host total {} bytes, host budget {} bytes, free host memory {} bytes",
                    self.chunk_seconds,
                    self.reserve_bytes,
                    self.predicted_peak_bytes,
                    self.budget_bytes,
                    self.available_bytes,
                    self.total_bytes(),
                    self.host_budget_bytes,
                    self.host_available_bytes
                )?;
                if self.chunk_seconds == MIN_CHUNK_SECONDS
                    && self.predicted_peak_bytes > self.budget_bytes
                {
                    write!(f, ", minimum chunk")?;
                }
                Ok(())
            }
            ChunkBudgetKind::VideoMemoryUnknown => write!(
                f,
                "chunk {}s: reserve {} bytes, predicted video memory peak {} bytes, \
                 video memory unknown, host total {} bytes, host budget {} bytes, \
                 free host memory {} bytes",
                self.chunk_seconds,
                self.reserve_bytes,
                self.predicted_peak_bytes,
                self.total_bytes(),
                self.host_budget_bytes,
                self.host_available_bytes
            ),
        }
    }
}

/// The predicted peak inference memory of one padded chunk, in bytes.
///
/// The model is a baseline plus a fixed cost per padded channel-second, with
/// both pads counted (task 05 scope 1). The constants are fitted on the
/// shipping engine path (task 05).
pub fn predicted_peak_bytes(chunk_seconds: u64) -> u64 {
    PEAK_BASE_BYTES + PEAK_BYTES_PER_CHANNEL_SECOND * (chunk_seconds + 2 * PAD_SECONDS)
}

/// The largest chunk in the allowed range whose reserve and predicted peak fit
/// the budget.
///
/// Returns `None` when even [`MIN_CHUNK_SECONDS`] does not fit.
pub fn largest_chunk_within(budget_bytes: u64, reserve_bytes: u64) -> Option<u64> {
    largest_chunk_within_peak(budget_bytes, reserve_bytes, predicted_peak_bytes)
}

/// The largest allowed chunk whose reserve and predicted peak fit the budget.
fn largest_chunk_within_peak(
    budget_bytes: u64,
    reserve_bytes: u64,
    peak_bytes: impl Fn(u64) -> u64,
) -> Option<u64> {
    (MIN_CHUNK_SECONDS..=MAX_CHUNK_SECONDS)
        .rev()
        .find(|chunk| reserve_bytes + peak_bytes(*chunk) <= budget_bytes)
}

/// The numerator of the share of free video memory in the GPU budget.
///
/// The GPU budget is seven eighths of the free video memory. The desktop
/// needs a margin. A run that fails costs a whole CPU restore. The CPU share
/// stays at one [`BUDGET_DIVISOR`]th of the host memory.
pub const GPU_BUDGET_NUMERATOR: u64 = 7;

/// The denominator of the share of free video memory in the GPU budget.
pub const GPU_BUDGET_DENOMINATOR: u64 = 8;

/// The measured additional reserved video memory by chunk seconds, in bytes.
///
/// Each value is the reserved peak on top of the state after the session
/// load. Task 53 measured the values on an RTX 3060 Laptop GPU at compute
/// capability 8.6 with driver 621.47 on the 60 s stereo fixture. The task 53
/// record holds the points and the method. Step sizes can differ on another
/// GPU or driver. A run that still fails falls back to the CPU with a notice
/// (task 50).
const GPU_PEAK_TABLE_BYTES: [(u64, u64); 5] = [
    (4, 3_099_590_656),
    (5, 4_177_526_784),
    (6, 4_177_526_784),
    (7, 5_247_074_304),
    (8, 5_247_074_304),
];

/// The extrapolation growth per chunk second above 8 s, in bytes.
///
/// This value is an extrapolation. No run measured a chunk above 8 s for
/// this table. It equals the largest measured step between two neighbor
/// chunks in the table.
pub const GPU_PEAK_EXTRAPOLATION_BYTES_PER_SECOND: u64 = 1_077_936_128;

/// The chunk used when the VRAM cannot be queried (task 08 scope 5).
///
/// A caller that cannot read the VRAM budget uses this fixed, conservative
/// chunk instead of sizing from the free VRAM.
pub const GPU_FALLBACK_CHUNK_SECONDS: u64 = 6;

/// The predicted additional reserved video memory of one padded chunk, in bytes.
///
/// For 4 s to 8 s the value is the measured value of that chunk from
/// [`GPU_PEAK_TABLE_BYTES`]. Below 4 s the value is the 4 s value. Above 8 s
/// a line continues from the 8 s value with
/// [`GPU_PEAK_EXTRAPOLATION_BYTES_PER_SECOND`] per added chunk second. That
/// part is an extrapolation. The function never decreases as the chunk grows.
pub fn predicted_gpu_peak_bytes(chunk_seconds: u64) -> u64 {
    if chunk_seconds <= 4 {
        return GPU_PEAK_TABLE_BYTES[0].1;
    }
    if chunk_seconds <= 8 {
        return GPU_PEAK_TABLE_BYTES[(chunk_seconds - 4) as usize].1;
    }
    let last = GPU_PEAK_TABLE_BYTES[GPU_PEAK_TABLE_BYTES.len() - 1].1;
    last.saturating_add(GPU_PEAK_EXTRAPOLATION_BYTES_PER_SECOND.saturating_mul(chunk_seconds - 8))
}

/// The measured host cost of a GPU chunk, in bytes by chunk seconds.
///
/// Each value is the peak working set of the shipping GPU process minus the
/// whole-file reserve of the 60 s stereo fixture. Task 51 measured the
/// values on an RTX 3060 Laptop GPU with 6 GB of video memory. The 4 s to
/// 8 s values were measured with each chunk fitting in dedicated video
/// memory. The 10 s to 20 s values were measured on that full card. The
/// predicted peak there exceeds the card. Windows then backs the excess
/// with shared host memory. Those values are an upper limit that charges
/// spill on a full card. They are not the host cost of the same chunk on a
/// larger GPU. On a larger GPU the cost is probably lower. Nobody measured
/// it. A large GPU on a computer with little free RAM gets a shorter chunk
/// than it could run. The peaks occur during the run. The private bytes at
/// the budget line stay near the load value for every chunk. The host
/// budget derives from the available RAM. The SRS caps the peak restore
/// memory at half the available RAM. Peak restore memory is resident
/// memory. Private bytes is the commit charge. It counts committed private
/// pages whether or not they are resident. In this process it also counts
/// the committed mappings of GPU allocations. The available RAM measures
/// physical memory and does not measure the commit charge. The chooser
/// therefore charges the working set cost. A small page file stays an open
/// risk. The commit limit is the RAM plus the page file. Nobody measured
/// that limit here. The task 51 record holds the points for both measures
/// and the method.
const GPU_HOST_TABLE_BYTES: [(u64, u64); 7] = [
    (4, 1_030_160_768),
    (6, 1_063_612_800),
    (8, 1_097_056_640),
    (10, 2_069_639_552),
    (12, 3_240_890_752),
    (16, 5_372_252_544),
    (20, 8_776_307_072),
];

/// The extrapolation growth per chunk second above 20 s, in bytes.
///
/// This value is an extrapolation. No run measured a chunk above 20 s for
/// this table. It equals the largest measured step per second between two
/// neighbor points in the table.
pub const GPU_HOST_EXTRAPOLATION_BYTES_PER_SECOND: u64 = 851_013_632;

/// The predicted peak host memory of one GPU chunk, in bytes.
///
/// At a measured chunk the value is the measured value of that chunk. At a
/// chunk between two measured points the value is the next measured value.
/// Below 4 s the value is the 4 s value. Above 20 s a line continues from
/// the 20 s value with [`GPU_HOST_EXTRAPOLATION_BYTES_PER_SECOND`] per added
/// chunk second. That part is an extrapolation. The function never
/// decreases as the chunk grows.
pub fn predicted_gpu_host_peak_bytes(chunk_seconds: u64) -> u64 {
    for (chunk, bytes) in GPU_HOST_TABLE_BYTES {
        if chunk_seconds <= chunk {
            return bytes;
        }
    }
    let (last_chunk, last) = GPU_HOST_TABLE_BYTES[GPU_HOST_TABLE_BYTES.len() - 1];
    last.saturating_add(
        GPU_HOST_EXTRAPOLATION_BYTES_PER_SECOND.saturating_mul(chunk_seconds - last_chunk),
    )
}

/// Choose a GPU chunk from the VRAM the caller could read.
///
/// `vram_bytes` is the free VRAM of the execution device, or `None` when the app
/// cannot query it (task 08 scope 5). `host_available_bytes` is the free host
/// memory at job start. The host budget uses [`BUDGET_DIVISOR`]. The video
/// memory budget uses [`GPU_BUDGET_NUMERATOR`] over
/// [`GPU_BUDGET_DENOMINATOR`] of the free video memory.
///
/// When `vram_bytes` is `Some`, the chooser picks the largest chunk whose
/// predicted GPU peak fits the video memory budget and whose reserve plus
/// measured host cost fits the host budget. The whole-file reserve lives in
/// host RAM, so it does not charge the video memory budget (task 53). When
/// the reserve plus the minimum host cost exceeds the host budget, the
/// chooser returns [`InferenceError::InsufficientMemory`] with the host
/// numbers (task 51). When the video memory budget cannot fit the minimum
/// chunk and the host check passes at the minimum chunk, the chooser
/// returns the minimum chunk. The provider then runs that chunk or reports
/// out of memory.
///
/// When `vram_bytes` is `None`, the chooser returns the fixed
/// [`GPU_FALLBACK_CHUNK_SECONDS`] chunk only when its reserve plus measured
/// host cost fits the host budget. Otherwise it returns the same host error.
/// A fixed chunk result carries the `VideoMemoryUnknown` kind and zero
/// `available_bytes` and `budget_bytes` fields. Its display line names the
/// unknown video memory and prints no zero budget.
pub fn choose_gpu_chunk(
    vram_bytes: Option<u64>,
    host_available_bytes: u64,
    shape: FileShape,
) -> Result<ChunkBudget, InferenceError> {
    let reserve_bytes = file_reserve_bytes(shape);
    let host_budget_bytes = host_available_bytes / BUDGET_DIVISOR;
    let Some(vram) = vram_bytes else {
        let chunk_seconds = GPU_FALLBACK_CHUNK_SECONDS.clamp(MIN_CHUNK_SECONDS, MAX_CHUNK_SECONDS);
        let needed = reserve_bytes + predicted_gpu_host_peak_bytes(chunk_seconds);
        if needed > host_budget_bytes {
            return Err(InferenceError::InsufficientMemory {
                needed,
                budget: host_budget_bytes,
                available: host_available_bytes,
            });
        }
        return Ok(ChunkBudget {
            chunk_seconds,
            reserve_bytes,
            predicted_peak_bytes: predicted_gpu_peak_bytes(chunk_seconds),
            predicted_host_peak_bytes: predicted_gpu_host_peak_bytes(chunk_seconds),
            budget_bytes: 0,
            available_bytes: 0,
            host_budget_bytes,
            host_available_bytes,
            kind: ChunkBudgetKind::VideoMemoryUnknown,
        });
    };
    let budget_bytes =
        (vram as u128 * GPU_BUDGET_NUMERATOR as u128 / GPU_BUDGET_DENOMINATOR as u128) as u64;
    let mut chosen = None;
    for chunk in (MIN_CHUNK_SECONDS..=MAX_CHUNK_SECONDS).rev() {
        if predicted_gpu_peak_bytes(chunk) <= budget_bytes
            && reserve_bytes + predicted_gpu_host_peak_bytes(chunk) <= host_budget_bytes
        {
            chosen = Some(chunk);
            break;
        }
    }
    let chunk_seconds = match chosen {
        Some(chunk) => chunk,
        None if reserve_bytes + predicted_gpu_host_peak_bytes(MIN_CHUNK_SECONDS)
            > host_budget_bytes =>
        {
            return Err(InferenceError::InsufficientMemory {
                needed: reserve_bytes + predicted_gpu_host_peak_bytes(MIN_CHUNK_SECONDS),
                budget: host_budget_bytes,
                available: host_available_bytes,
            });
        }
        None => MIN_CHUNK_SECONDS,
    };
    Ok(ChunkBudget {
        chunk_seconds,
        reserve_bytes,
        predicted_peak_bytes: predicted_gpu_peak_bytes(chunk_seconds),
        predicted_host_peak_bytes: predicted_gpu_host_peak_bytes(chunk_seconds),
        budget_bytes,
        available_bytes: vram,
        host_budget_bytes,
        host_available_bytes,
        kind: ChunkBudgetKind::VideoMemory,
    })
}

/// Choose a chunk from the memory available at job start.
///
/// The budget is one [`BUDGET_DIVISOR`]th of the available memory. The chooser
/// reserves the file's whole-file buffers ([`file_reserve_bytes`]) and picks the
/// largest chunk whose reserve plus predicted inference peak fits the budget.
/// The pure function takes the available memory and the file shape as
/// arguments, so a caller can inject them. The wrapper
/// [`choose_chunk_for_machine`] reads the memory from the system.
pub fn choose_chunk(available_bytes: u64, shape: FileShape) -> Result<ChunkBudget, InferenceError> {
    let budget_bytes = available_bytes / BUDGET_DIVISOR;
    let reserve_bytes = file_reserve_bytes(shape);
    let Some(chunk_seconds) = largest_chunk_within(budget_bytes, reserve_bytes) else {
        return Err(InferenceError::InsufficientMemory {
            needed: reserve_bytes + predicted_peak_bytes(MIN_CHUNK_SECONDS),
            budget: budget_bytes,
            available: available_bytes,
        });
    };
    Ok(ChunkBudget {
        chunk_seconds,
        reserve_bytes,
        predicted_peak_bytes: predicted_peak_bytes(chunk_seconds),
        predicted_host_peak_bytes: predicted_peak_bytes(chunk_seconds),
        budget_bytes,
        available_bytes,
        host_budget_bytes: budget_bytes,
        host_available_bytes: available_bytes,
        kind: ChunkBudgetKind::HostMemory,
    })
}

/// Read the host memory available on this machine, in bytes.
pub fn host_available_bytes() -> u64 {
    let mut system = sysinfo::System::new();
    system.refresh_memory();
    system.available_memory()
}

/// Read the memory available on this machine and choose a chunk.
///
/// The pipeline calls this once at job start (task 05 scope 2).
pub fn choose_chunk_for_machine(shape: FileShape) -> Result<ChunkBudget, InferenceError> {
    choose_chunk(host_available_bytes(), shape)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One gibibyte, as a binary multiple.
    const GIB: u64 = 1024 * 1024 * 1024;

    /// One second of audio at 44.1 kHz.
    const SECOND: u64 = 44_100;

    /// The shape of a file of `seconds` seconds and `channels` channels.
    fn shape(seconds: u64, channels: u64) -> FileShape {
        FileShape {
            frames: SECOND * seconds,
            channels,
        }
    }

    #[test]
    fn chunk_budget_chooses_the_largest_chunk_that_fits() {
        // A short file, so the whole-file reserve is small.
        let short = shape(13, 2);
        let cases = [
            (8 * GIB, 5u64),
            (16 * GIB, 13),
            (64 * GIB, MAX_CHUNK_SECONDS),
        ];
        for (available, expected) in cases {
            let budget = choose_chunk(available, short).expect("the memory must fit a chunk");
            assert_eq!(
                budget.chunk_seconds, expected,
                "available {available} bytes"
            );
            assert_eq!(budget.available_bytes, available);
            assert_eq!(budget.budget_bytes, available / BUDGET_DIVISOR);
            assert_eq!(budget.reserve_bytes, file_reserve_bytes(short));
            assert_eq!(
                budget.predicted_peak_bytes,
                predicted_peak_bytes(expected),
                "the result must carry the predicted peak"
            );
            assert_eq!(
                budget.total_bytes(),
                budget.reserve_bytes + budget.predicted_peak_bytes
            );
            assert!(budget.total_bytes() <= budget.budget_bytes);
            // The next chunk up, when there is one, must not fit.
            if expected < MAX_CHUNK_SECONDS {
                assert!(
                    budget.reserve_bytes + predicted_peak_bytes(expected + 1) > budget.budget_bytes,
                    "chunk {} must not fit",
                    expected + 1
                );
            }
        }
    }

    #[test]
    fn chunk_budget_accepts_an_exact_budget_match() {
        // The `<=` predicate must include a chunk whose total equals the budget.
        let short = shape(13, 2);
        let reserve = file_reserve_bytes(short);
        let available = (reserve + predicted_peak_bytes(13)) * BUDGET_DIVISOR;
        let budget = choose_chunk(available, short).expect("the exact match must fit");
        assert_eq!(budget.chunk_seconds, 13);
        assert_eq!(budget.total_bytes(), budget.budget_bytes);
    }

    #[test]
    fn chunk_budget_reserves_the_whole_file_buffers() {
        // The engine part counts two accumulation buffers and every channel,
        // which is one buffer more than the engine holds at its peak. The
        // caller holds the decoded input.
        for (seconds, channels) in [(1u64, 1u64), (60, 2), (600, 2), (3_600, 6)] {
            let file = shape(seconds, channels);
            let engine = (channels + 2) * file.frames * 4;
            let input = channels * file.frames * 4;
            assert_eq!(file_reserve_bytes(file), engine + input);
        }
    }

    #[test]
    fn chunk_budget_shortens_the_chunk_for_a_long_stereo_file() {
        let available = 16 * GIB;
        let long = shape(600, 2);
        // With no file reserve, 16 GiB fits a 13 s chunk.
        assert_eq!(
            largest_chunk_within(available / BUDGET_DIVISOR, 0),
            Some(13)
        );
        let budget = choose_chunk(available, long).expect("the memory must fit a chunk");
        assert_eq!(budget.chunk_seconds, 12);
        assert!(budget.total_bytes() <= budget.budget_bytes);
    }

    #[test]
    fn chunk_budget_shortens_the_chunk_for_a_long_mono_file() {
        let available = 16 * GIB;
        let long = shape(3_600, 1);
        assert_eq!(
            largest_chunk_within(available / BUDGET_DIVISOR, 0),
            Some(13)
        );
        let budget = choose_chunk(available, long).expect("the memory must fit a chunk");
        assert_eq!(budget.chunk_seconds, 8);
        assert!(budget.total_bytes() <= budget.budget_bytes);
    }

    #[test]
    fn chunk_budget_rejects_a_one_hour_six_channel_file() {
        // Port of the reviewer's rev05_long_six_channel_file_must_fit_the_restore_budget.
        // At 8649843 the chooser accepted the file even though the engine's
        // whole-file buffers alone exceed the budget.
        let available = 8 * GIB;
        let long = shape(3_600, 6);
        let engine = (long.channels + 2) * long.frames * 4;
        assert!(
            engine > available / BUDGET_DIVISOR,
            "the case must prove the reserve exceeds the budget"
        );
        let error = choose_chunk(available, long).expect_err("the reserve must not fit");
        let message = error.to_string();
        let budget = available / BUDGET_DIVISOR;
        assert!(
            message.contains(&budget.to_string()),
            "the message must name the budget {budget}: {message}"
        );
        assert!(
            message.contains(&available.to_string()),
            "the message must name the available memory {available}: {message}"
        );
        let needed = file_reserve_bytes(long) + predicted_peak_bytes(MIN_CHUNK_SECONDS);
        assert!(
            message.contains(&needed.to_string()),
            "the message must name the total {needed}: {message}"
        );
    }

    #[test]
    fn chunk_budget_rejects_memory_below_the_floor() {
        let short = shape(60, 2);
        for available in [2 * GIB, 4 * GIB] {
            let error = choose_chunk(available, short).expect_err("the memory must be too small");
            let message = error.to_string();
            let needed = file_reserve_bytes(short) + predicted_peak_bytes(MIN_CHUNK_SECONDS);
            assert!(
                message.contains(&needed.to_string()),
                "the message must name the needed memory {needed}: {message}"
            );
            assert!(
                message.contains(&available.to_string()),
                "the message must name the available memory {available}: {message}"
            );
        }
    }

    #[test]
    fn chunk_budget_floor_error_names_the_half_ram_budget() {
        // Port of the reviewer's rev05_floor_error_must_explain_the_half_ram_budget.
        // The message must name the limiting budget, the total, and the available.
        let available = 4 * GIB;
        let short = shape(60, 2);
        let error = choose_chunk(available, short).expect_err("the memory must be too small");
        let message = error.to_string();
        let budget = available / BUDGET_DIVISOR;
        let needed = file_reserve_bytes(short) + predicted_peak_bytes(MIN_CHUNK_SECONDS);
        assert!(
            message.contains(&budget.to_string()),
            "rejection must name the limiting budget {budget}: {message}"
        );
        assert!(
            message.contains(&needed.to_string()),
            "rejection must name the required total {needed}: {message}"
        );
        assert!(
            message.contains(&available.to_string()),
            "rejection must name the available memory {available}: {message}"
        );
    }

    #[test]
    fn chunk_budget_display_names_the_chunk_and_the_numbers() {
        let budget = choose_chunk(16 * GIB, shape(13, 2)).expect("the memory must fit a chunk");
        assert_eq!(budget.chunk_seconds, 13);
        let text = budget.to_string();
        for value in [
            budget.chunk_seconds.to_string(),
            budget.reserve_bytes.to_string(),
            budget.predicted_peak_bytes.to_string(),
            budget.total_bytes().to_string(),
            budget.budget_bytes.to_string(),
            budget.available_bytes.to_string(),
        ] {
            assert!(text.contains(&value), "{value} must show: {text}");
        }
    }

    #[test]
    fn predicted_peak_grows_per_padded_channel_second() {
        // The fitted line, with both pads counted.
        assert_eq!(predicted_peak_bytes(4), 3_455_573_333);
        assert_eq!(predicted_peak_bytes(8), 5_621_458_261);
        assert_eq!(predicted_peak_bytes(12), 7_787_343_189);
        assert_eq!(predicted_peak_bytes(30), 17_533_825_365);
        assert_eq!(
            predicted_peak_bytes(10) - predicted_peak_bytes(9),
            PEAK_BYTES_PER_CHANNEL_SECOND
        );
    }

    #[test]
    fn predicted_peak_matches_the_measured_engine_peaks() {
        // The peaks task 05 measured on the shipping path (arena off), on a
        // 60 s stereo input at chunk 4, 8, and 12 seconds
        // (`SCRATCH/evidence-05/probe-fit.txt`). The fit uses these points, so
        // the model must reproduce each within the 15% acceptance band.
        let measured = [
            (4u64, 3_456_028_672u64),
            (8, 5_620_547_584),
            (12, 7_787_798_528),
        ];
        for (chunk, peak) in measured {
            let predicted = predicted_peak_bytes(chunk);
            let error = (predicted as f64 - peak as f64) / peak as f64;
            assert!(
                error.abs() <= 0.15,
                "chunk {chunk}s: predicted {predicted} against measured {peak} is {error:.4}"
            );
        }
    }

    /// One mebibyte, as a binary multiple.
    const MIB: u64 = 1024 * 1024;

    /// The video memory budget for a free value under the seven eighths share.
    fn gpu_budget(vram: u64) -> u64 {
        (vram as u128 * GPU_BUDGET_NUMERATOR as u128 / GPU_BUDGET_DENOMINATOR as u128) as u64
    }

    #[test]
    fn gpu_peak_grows_per_padded_channel_second() {
        assert_eq!(
            predicted_gpu_peak_bytes(10) - predicted_gpu_peak_bytes(9),
            GPU_PEAK_EXTRAPOLATION_BYTES_PER_SECOND
        );
        assert_eq!(predicted_gpu_peak_bytes(MIN_CHUNK_SECONDS), 3_099_590_656);
    }

    #[test]
    fn gpu_chunk_is_the_largest_that_fits_the_vram_budget() {
        let short = shape(60, 2);
        let vram = 6 * GIB;
        let budget =
            choose_gpu_chunk(Some(vram), 64 * GIB, short).expect("the VRAM must fit a chunk");
        assert_eq!(budget.available_bytes, vram);
        assert_eq!(budget.budget_bytes, gpu_budget(vram));
        assert_eq!(budget.reserve_bytes, file_reserve_bytes(short));
        assert_eq!(
            budget.predicted_peak_bytes,
            predicted_gpu_peak_bytes(budget.chunk_seconds)
        );
        assert!(budget.predicted_peak_bytes <= budget.budget_bytes);
        // The next chunk up, when there is one, must not fit the VRAM budget.
        if budget.chunk_seconds < MAX_CHUNK_SECONDS {
            assert!(
                predicted_gpu_peak_bytes(budget.chunk_seconds + 1) > budget.budget_bytes,
                "chunk {} must not fit",
                budget.chunk_seconds + 1
            );
        }
    }

    #[test]
    fn gpu_chunk_is_a_fixed_conservative_chunk_when_vram_is_unknown() {
        let budget = choose_gpu_chunk(None, 64 * GIB, shape(600, 2))
            .expect("the fixed fallback must be picked");
        assert_eq!(budget.chunk_seconds, GPU_FALLBACK_CHUNK_SECONDS);
        assert_eq!(
            budget.available_bytes, 0,
            "zero means the VRAM was not queryable"
        );
        assert_eq!(budget.budget_bytes, 0);
        assert_eq!(
            budget.predicted_peak_bytes,
            predicted_gpu_peak_bytes(GPU_FALLBACK_CHUNK_SECONDS)
        );
    }

    #[test]
    fn gpu_chunk_uses_the_minimum_chunk_when_the_budget_is_below_the_floor() {
        let short = shape(60, 2);
        // The desktop uses part of a 6 GB GPU. A small free value must still
        // give the minimum chunk instead of failing the GPU job. The provider
        // runs that chunk, or it reports out of memory and the caller falls
        // back to the CPU.
        let just_below_floor = (predicted_gpu_peak_bytes(MIN_CHUNK_SECONDS) * 8).div_ceil(7) - 1;
        for vram in [256 * MIB, 2 * GIB, just_below_floor] {
            let budget = choose_gpu_chunk(Some(vram), 64 * GIB, short)
                .expect("a small free value must still pick the minimum chunk");
            assert_eq!(budget.chunk_seconds, MIN_CHUNK_SECONDS, "vram {vram}");
            assert_eq!(budget.available_bytes, vram);
            assert_eq!(budget.budget_bytes, gpu_budget(vram));
            assert_eq!(
                budget.predicted_peak_bytes,
                predicted_gpu_peak_bytes(MIN_CHUNK_SECONDS)
            );
        }
    }

    #[test]
    fn gpu_chunk_ignores_the_host_reserve_against_the_vram_budget() {
        // The whole-file reserve lives in host RAM. The VRAM budget must charge
        // only the predicted GPU peak against the free VRAM.
        let long = shape(600, 2);
        let vram = 6 * GIB;
        let budget_bytes = gpu_budget(vram);
        assert!(
            file_reserve_bytes(long) + predicted_gpu_peak_bytes(8) > budget_bytes,
            "the case must prove the old reserve charge breaks the fit"
        );
        let budget = choose_gpu_chunk(Some(vram), 64 * GIB, long)
            .expect("the GPU peak alone must fit the VRAM budget");
        assert_eq!(budget.chunk_seconds, 8);
        assert_eq!(budget.reserve_bytes, file_reserve_bytes(long));
        assert!(budget.predicted_peak_bytes <= budget.budget_bytes);
    }

    #[test]
    fn gpu_chunk_never_grows_as_the_vram_shrinks() {
        let short = shape(60, 2);
        let big = choose_gpu_chunk(Some(24 * GIB), 64 * GIB, short)
            .expect("the big VRAM must fit")
            .chunk_seconds;
        let small = choose_gpu_chunk(Some(12 * GIB), 64 * GIB, short)
            .expect("the small VRAM must fit")
            .chunk_seconds;
        assert!(small <= big, "less VRAM must not allow a larger chunk");
    }

    #[test]
    fn gpu_chunk_rejects_a_reserve_over_the_host_budget_when_vram_is_unknown() {
        // Task 51 scope 1: the fixed chunk must pass the host check that the
        // CPU chooser uses.
        let long = shape(600, 2);
        let host = 512 * MIB;
        let error = choose_gpu_chunk(None, host, long)
            .expect_err("the reserve must not fit the host budget");
        let message = error.to_string();
        let needed =
            file_reserve_bytes(long) + predicted_gpu_host_peak_bytes(GPU_FALLBACK_CHUNK_SECONDS);
        assert!(
            message.contains(&needed.to_string()),
            "the message must name {needed}: {message}"
        );
        assert!(
            message.contains(&(host / BUDGET_DIVISOR).to_string()),
            "the message must name the host budget {}: {message}",
            host / BUDGET_DIVISOR
        );
        assert!(
            message.contains(&host.to_string()),
            "the message must name the host available {host}: {message}"
        );
    }

    #[test]
    fn gpu_chunk_rejects_a_reserve_over_the_host_budget_when_vram_is_known() {
        // The known VRAM branch had the same gap. Ample VRAM must not hide a
        // reserve that exceeds the host budget at the minimum chunk.
        let long = shape(600, 2);
        let host = 512 * MIB;
        let error = choose_gpu_chunk(Some(24 * GIB), host, long)
            .expect_err("the reserve must not fit the host budget");
        let message = error.to_string();
        let needed = file_reserve_bytes(long) + predicted_gpu_host_peak_bytes(MIN_CHUNK_SECONDS);
        assert!(
            message.contains(&needed.to_string()),
            "the message must name {needed}: {message}"
        );
        assert!(
            message.contains(&(host / BUDGET_DIVISOR).to_string()),
            "the message must name the host budget {}: {message}",
            host / BUDGET_DIVISOR
        );
    }

    #[test]
    fn gpu_host_peak_matches_the_measured_points_and_never_decreases() {
        let measured = [
            (4u64, 1_030_160_768u64),
            (6, 1_063_612_800),
            (8, 1_097_056_640),
            (10, 2_069_639_552),
            (12, 3_240_890_752),
            (16, 5_372_252_544),
            (20, 8_776_307_072),
        ];
        for (chunk, bytes) in measured {
            assert_eq!(
                predicted_gpu_host_peak_bytes(chunk),
                bytes,
                "chunk {chunk}s must sit on the measured point"
            );
        }
        // Between points the next measured value applies.
        assert_eq!(predicted_gpu_host_peak_bytes(5), 1_063_612_800);
        assert_eq!(predicted_gpu_host_peak_bytes(9), 2_069_639_552);
        let mut previous = predicted_gpu_host_peak_bytes(0);
        for chunk in 1..=30u64 {
            let current = predicted_gpu_host_peak_bytes(chunk);
            assert!(current >= previous, "chunk {chunk}s must not drop");
            previous = current;
        }
        assert_eq!(
            predicted_gpu_host_peak_bytes(21) - predicted_gpu_host_peak_bytes(20),
            GPU_HOST_EXTRAPOLATION_BYTES_PER_SECOND
        );
    }

    #[test]
    fn gpu_chunk_shortens_for_the_host_budget_when_vram_is_known() {
        // Both budgets bind at once. The measured host cost picks the smaller
        // chunk even when the VRAM budget would allow the largest chunk.
        let short = shape(60, 2);
        let host = 8_000_000_000u64;
        let budget = choose_gpu_chunk(Some(24 * GIB), host, short)
            .expect("the minimum chunk must fit both budgets");
        assert_eq!(budget.chunk_seconds, 12);
        assert!(
            budget.total_bytes() <= host / BUDGET_DIVISOR,
            "reserve plus peak {} must fit the host budget {}",
            budget.total_bytes(),
            host / BUDGET_DIVISOR
        );
    }

    #[test]
    fn gpu_chunk_passes_the_host_check_with_8_gib_for_a_600_second_file() {
        // The host check charges the measured host cost of a GPU chunk. It
        // must not charge the video memory peak against host memory.
        let long = shape(600, 2);
        let host = 8 * GIB;
        let unknown = choose_gpu_chunk(None, host, long)
            .expect("the fixed chunk must fit the measured host cost");
        assert_eq!(unknown.chunk_seconds, GPU_FALLBACK_CHUNK_SECONDS);
        let known = choose_gpu_chunk(Some(24 * GIB), host, long)
            .expect("a chunk must fit the measured host cost");
        assert_eq!(known.chunk_seconds, 12);
    }

    #[test]
    fn gpu_chunk_refuses_a_reserve_above_the_host_budget() {
        let huge = shape(3600, 2);
        let host = 8 * GIB;
        let unknown_error = choose_gpu_chunk(None, host, huge)
            .expect_err("the reserve must not fit the host budget");
        assert!(
            unknown_error.to_string().contains("4873852800"),
            "{unknown_error}"
        );
        let known_error = choose_gpu_chunk(Some(24 * GIB), host, huge)
            .expect_err("the reserve must not fit the host budget");
        assert!(
            known_error.to_string().contains("4840400768"),
            "{known_error}"
        );
    }

    #[test]
    fn gpu_chunk_shortens_for_the_measured_host_cost_at_large_chunks() {
        // The measured host cost grows above 8 s. A small host budget must
        // shorten the chunk there even when the video memory would allow 24 s.
        let short = shape(60, 2);
        let budget = choose_gpu_chunk(Some(24 * GIB), 8 * GIB, short)
            .expect("a chunk must fit the measured host cost");
        assert_eq!(budget.chunk_seconds, 12);
    }

    #[test]
    fn gpu_display_names_the_video_memory_and_host_budgets() {
        let short = shape(60, 2);
        let vram = 6 * GIB;
        let host = 16 * GIB;
        let budget = choose_gpu_chunk(Some(vram), host, short).expect("the VRAM must fit a chunk");
        assert_eq!(budget.kind, ChunkBudgetKind::VideoMemory);
        assert_eq!(budget.host_budget_bytes, host / BUDGET_DIVISOR);
        assert_eq!(budget.host_available_bytes, host);
        let line = budget.to_string();
        assert!(line.starts_with("chunk 8s:"), "{line}");
        for fragment in [
            format!(
                "predicted video memory peak {} bytes",
                budget.predicted_peak_bytes
            ),
            format!("video memory budget {} bytes", gpu_budget(vram)),
            format!("free video memory {} bytes", vram),
            format!("host total {} bytes", budget.total_bytes()),
            format!("host budget {} bytes", host / BUDGET_DIVISOR),
            format!("free host memory {} bytes", host),
        ] {
            assert!(line.contains(&fragment), "{fragment} missing: {line}");
        }
        assert!(!line.contains("minimum chunk"), "{line}");
    }

    #[test]
    fn gpu_display_says_video_memory_unknown_without_a_zero_budget() {
        let host = 16 * GIB;
        let budget =
            choose_gpu_chunk(None, host, shape(600, 2)).expect("the fixed fallback must be picked");
        assert_eq!(budget.kind, ChunkBudgetKind::VideoMemoryUnknown);
        assert_eq!(budget.host_budget_bytes, host / BUDGET_DIVISOR);
        assert_eq!(budget.host_available_bytes, host);
        let line = budget.to_string();
        assert!(line.starts_with("chunk 6s:"), "{line}");
        assert!(line.contains("video memory unknown"), "{line}");
        for fragment in [
            format!("host total {} bytes", budget.total_bytes()),
            format!("host budget {} bytes", host / BUDGET_DIVISOR),
            format!("free host memory {} bytes", host),
        ] {
            assert!(line.contains(&fragment), "{fragment} missing: {line}");
        }
        assert!(!line.contains("budget 0 bytes"), "{line}");
        assert!(!line.contains("available 0 bytes"), "{line}");
    }

    #[test]
    fn gpu_display_names_the_minimum_chunk_above_the_budget() {
        let short = shape(60, 2);
        let host = 16 * GIB;
        let below = choose_gpu_chunk(Some(2 * GIB), host, short)
            .expect("the minimum chunk must be picked below the floor");
        let line = below.to_string();
        assert!(line.starts_with("chunk 4s:"), "{line}");
        assert!(line.contains("minimum chunk"), "{line}");

        // At the free value whose budget just fits the minimum peak, the
        // line must not claim the above budget case.
        let exactly = (predicted_gpu_peak_bytes(MIN_CHUNK_SECONDS) * 8).div_ceil(7);
        let fits = choose_gpu_chunk(Some(exactly), host, short)
            .expect("the minimum chunk must fit at the exact budget");
        let line = fits.to_string();
        assert!(!line.contains("minimum chunk"), "{line}");
    }

    #[test]
    fn gpu_peak_matches_the_measured_reserved_points() {
        // Additional reserved bytes after the session load on the RTX 3060
        // Laptop in task 53. The prediction for 4 s to 8 s is the measured
        // value of that chunk.
        let measured = [
            (4u64, 3_099_590_656u64),
            (5, 4_177_526_784),
            (6, 4_177_526_784),
            (7, 5_247_074_304),
            (8, 5_247_074_304),
        ];
        for (chunk, bytes) in measured {
            assert_eq!(
                predicted_gpu_peak_bytes(chunk),
                bytes,
                "chunk {chunk}s must sit on the measured point"
            );
        }
    }

    #[test]
    fn gpu_peak_never_decreases_and_extrapolates_above_8_seconds() {
        let mut previous = predicted_gpu_peak_bytes(0);
        for chunk in 1..=30u64 {
            let current = predicted_gpu_peak_bytes(chunk);
            assert!(
                current >= previous,
                "chunk {chunk}s must not drop below the previous chunk"
            );
            previous = current;
        }
        assert!(predicted_gpu_peak_bytes(9) > predicted_gpu_peak_bytes(8));
        assert!(predicted_gpu_peak_bytes(10) > predicted_gpu_peak_bytes(9));
    }

    #[test]
    fn gpu_chunk_picks_6_seconds_at_this_machines_free_value() {
        // The free value the CLI queried on the RTX 3060 in task 53.
        let budget = choose_gpu_chunk(Some(5_234_491_392), 64 * GIB, shape(60, 2))
            .expect("the minimum chunk must be picked");
        assert_eq!(budget.chunk_seconds, 6);
    }

    #[test]
    fn gpu_chunk_boundary_neighbors_follow_the_seven_eighths_share() {
        // Chunks 7 s and 8 s share one measured value, so the boundary with
        // distinct neighbors sits between 8 s and the extrapolated 9 s.
        let short = shape(60, 2);
        let threshold = (predicted_gpu_peak_bytes(9) * 8).div_ceil(7);
        let below = choose_gpu_chunk(Some(threshold - 1), 64 * GIB, short)
            .expect("the chunk below the boundary must be picked");
        assert_eq!(below.chunk_seconds, 8);
        let at = choose_gpu_chunk(Some(threshold), 64 * GIB, short)
            .expect("the chunk at the boundary must be picked");
        assert_eq!(at.chunk_seconds, 9);
    }

    #[test]
    fn cpu_display_stays_byte_for_byte() {
        let budget = choose_chunk(16 * GIB, shape(13, 2)).expect("the memory must fit a chunk");
        let expected = format!(
            "chunk {}s: reserve {} bytes, predicted inference peak {} bytes, total {} bytes, budget {} bytes, available {} bytes",
            budget.chunk_seconds,
            budget.reserve_bytes,
            budget.predicted_peak_bytes,
            budget.total_bytes(),
            budget.budget_bytes,
            budget.available_bytes
        );
        assert_eq!(budget.to_string(), expected);
    }
}
