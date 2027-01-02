// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
//! The on-disk store of finished chunks (ticket 71).
//!
//! A restore that stops in the middle keeps the kept part of every finished chunk in
//! one append-only file. The next start of the same job replays the stored chunks into
//! the blend and calls the model only for the rest. The blend sees the same numbers, so
//! the output equals the output of a run without a stop.
//!
//! Format version 4 layout. Chunk indices name windows over the mirrored
//! channel. Stored pieces hold the input part of each such window. A
//! version 2 file holds pieces in the old window positions. A version 3
//! file holds pieces from runs that never checked a segment at the
//! mirrored start. Neither file matches a version 4 key. The header holds the magic, the format version, the chunk,
//! overlap, and pad sizes, the sample rate, the thread count, the channel count and
//! frame counts, eleven key strings, and a CRC32 over all of it. The key strings are
//! the input hash, the model hash, the ONNX Runtime version, the execution provider
//! options, the GPU name, the driver version, the cuDNN version, the TF32 outcome,
//! the device, the decode fingerprint, and the app version. Each record holds its
//! channel, its chunk number, its length in samples,
//! a CRC32 over the record header and the payload, and the raw little-endian `f32`
//! kept samples. The scan at open stops at the first torn or bad record and keeps the
//! good prefix. Every record write ends with a sync, because a chunk takes seconds and
//! the sync adds little next to the model call.
//!
//! The store never fails a restore. A missing folder, a full disk, a locked file, or a
//! write error turns the store off for the run, and the restore starts from zero or
//! from the last good chunk. The caller owns the file life cycle. The pipeline deletes
//! it at every terminal job ending and the recovery sweep deletes it when its job row
//! is gone. This module never deletes a job file itself. The one exception is the CLI
//! sweep, which removes stale CLI files after seven days.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use fs2::FileExt;
use sha2::{Digest, Sha256};

use super::chunk_budget::{
    predicted_gpu_host_peak_bytes, predicted_gpu_peak_bytes, predicted_peak_bytes, FileShape,
};
use super::opener::ChunkChoice;
use super::{ChunkSizes, Device, SAMPLE_RATE};

/// The magic at the start of every resume file.
const MAGIC: &[u8; 4] = b"MLRS";
/// The format version of the header and the records. Bump it on any layout
/// change, and on any change to what a stored chunk means.
///
/// Version 4 stores mirrored window pieces from checked runs. Version 3
/// stored pieces from runs that never checked a segment at the mirrored
/// start, so a version 3 chunk can sit 1105 samples early. Version 2
/// stored pieces in the pre-mirror window positions. Neither key matches.
pub const FORMAT_VERSION: u32 = 4;

/// The decode and resample fingerprint, built from the resample constants and the
/// pinned decoder and resampler versions. The input hash covers the file bytes only,
/// so a decode change that alters the samples under an unchanged file must change
/// this string. The literal versions stay in step with `Cargo.toml`. The app version
/// in the key also starts every file again at each app update, which covers a
/// forgotten bump here.
fn decode_fingerprint() -> String {
    use crate::decode::resample;
    format!(
        "decode2-sinc{}-over{}-cut{}-ratio{}-chunk{}-corr{}-rubato5.0.1-symphonia0.6.1",
        resample::SINC_LEN,
        resample::OVERSAMPLING_FACTOR,
        resample::CUTOFF,
        resample::MAX_RATIO_RELATIVE,
        resample::CHUNK_FRAMES,
        resample::CORRECTION_HALF_LEN,
    )
}
/// The fixed record header: channel, chunk, length, and CRC32, four bytes each.
const RECORD_HEADER_LEN: usize = 16;
/// The longest key string the reader accepts. Longer means corrupt, not a real key.
const MAX_STRING_LEN: u32 = 4096;
/// The most header bytes the reader reads. A real header stays far below this bound.
const MAX_HEADER_BYTES: usize = 64 * 1024;
/// The most samples one record may claim. Longer means corrupt.
const MAX_RECORD_SAMPLES: u32 = 1 << 28;

/// The model side values of a resume key, supplied by the opener.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResumeParts {
    /// The SHA-256 of the model file as lowercase hex.
    pub model_sha256: String,
    /// The version string of the ONNX Runtime library.
    pub ort_version: String,
    /// The execution provider options that can change a result, in one word string.
    pub ep_options: String,
    /// The GPU model name, or empty when no GPU query answers. A GPU swap changes
    /// the kernels under an unchanged device label.
    pub gpu_name: String,
    /// The CUDA driver version as reported by the runtime, or empty when no GPU
    /// query answers. A driver update can change the CUDA kernels.
    pub driver_version: String,
    /// The cuDNN version as reported by the loaded library, or empty when no GPU
    /// query answers.
    pub cudnn_version: String,
    /// The TF32 outcome for this machine, `on` or `off`. The loader enables TF32
    /// only for one tested compute capability, so the outcome belongs in the key
    /// next to the rule.
    pub tf32: String,
}

/// What a caller asks the device layer to store: one file for one restore.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeRequest {
    /// The resume file path.
    pub file: PathBuf,
    /// The SHA-256 of the input file as lowercase hex.
    pub input_sha256: String,
    /// The model side key parts.
    pub parts: ResumeParts,
    /// The intra-op thread count the run uses. ORT takes its default per machine, so
    /// the caller records the machine count it can see.
    pub threads: u32,
    /// The sample rate of the decoded audio.
    pub sample_rate: u32,
    /// The channel count of the decoded audio. The engine stamps the true count of
    /// the channels it receives, so a caller value only drives the settings peek.
    pub channels: u32,
    /// The frame count of each channel, in channel order. The engine stamps the
    /// true lengths the same way.
    pub frames: Vec<u64>,
    /// The app version. An app update always starts the file again, which also
    /// covers a decode change that forgot its own mark.
    pub app_version: String,
}

/// One resume attempt: a request plus the device that runs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeContext {
    /// The resume file path.
    pub file: PathBuf,
    /// The SHA-256 of the input file as lowercase hex.
    pub input_sha256: String,
    /// The model side key parts.
    pub parts: ResumeParts,
    /// The device of this attempt. CPU and GPU results differ, so the device is part
    /// of the key and a fallback starts the file again.
    pub device: Device,
    /// The intra-op thread count the run uses.
    pub threads: u32,
    /// The sample rate of the decoded audio.
    pub sample_rate: u32,
    /// The channel count of the decoded audio.
    pub channels: u32,
    /// The frame count of each channel, in channel order.
    pub frames: Vec<u64>,
    /// The app version.
    pub app_version: String,
}

impl ResumeContext {
    /// Stamp this attempt device onto a caller request.
    pub fn from_request(request: &ResumeRequest, device: Device) -> Self {
        Self {
            file: request.file.clone(),
            input_sha256: request.input_sha256.clone(),
            parts: request.parts.clone(),
            device,
            threads: request.threads,
            sample_rate: request.sample_rate,
            channels: request.channels,
            frames: request.frames.clone(),
            app_version: request.app_version.clone(),
        }
    }
}

/// The thread count a caller records in the key.
pub fn current_threads() -> u32 {
    std::thread::available_parallelism().map_or(1, |count| count.get() as u32)
}

/// The CRC32 table, built once at compile time.
const fn crc_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut index = 0;
    while index < 256 {
        let mut value = index as u32;
        let mut bit = 0;
        while bit < 8 {
            value = if value & 1 != 0 {
                0xEDB8_8320 ^ (value >> 1)
            } else {
                value >> 1
            };
            bit += 1;
        }
        table[index] = value;
        index += 1;
    }
    table
}

const CRC_TABLE: [u32; 256] = crc_table();

/// Feed bytes into a running CRC state. The caller inverts the state at the start and
/// at the end, as the IEEE form requires.
fn crc_feed(mut crc: u32, bytes: &[u8]) -> u32 {
    for &byte in bytes {
        let slot = ((crc ^ u32::from(byte)) & 0xFF) as usize;
        crc = CRC_TABLE[slot] ^ (crc >> 8);
    }
    crc
}

/// The CRC32 of one byte slice.
fn crc32(bytes: &[u8]) -> u32 {
    !crc_feed(0xFFFF_FFFF, bytes)
}

/// The full header key of one resume file. A stored chunk serves a run only when the
/// whole key matches. The chunk size is the one field a later settings step may reuse,
/// through [`ResumeKey::recorded_sizes_if_matches`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeKey {
    input_sha256: String,
    model_sha256: String,
    ort_version: String,
    ep_options: String,
    gpu_name: String,
    driver_version: String,
    cudnn_version: String,
    tf32: String,
    device: String,
    decode: String,
    app_version: String,
    chunk: u64,
    overlap: u64,
    pad: u64,
    sample_rate: u32,
    threads: u32,
    channels: u32,
    frames: Vec<u64>,
    format_version: u32,
}

impl ResumeKey {
    /// Build the key of one attempt at one chunking.
    pub fn from_context(context: &ResumeContext, sizes: ChunkSizes) -> Self {
        Self {
            input_sha256: context.input_sha256.clone(),
            model_sha256: context.parts.model_sha256.clone(),
            ort_version: context.parts.ort_version.clone(),
            ep_options: context.parts.ep_options.clone(),
            gpu_name: context.parts.gpu_name.clone(),
            driver_version: context.parts.driver_version.clone(),
            cudnn_version: context.parts.cudnn_version.clone(),
            tf32: context.parts.tf32.clone(),
            device: context.device.label().to_string(),
            decode: decode_fingerprint(),
            app_version: context.app_version.clone(),
            chunk: sizes.chunk as u64,
            overlap: sizes.overlap as u64,
            pad: sizes.pad as u64,
            sample_rate: context.sample_rate,
            threads: context.threads,
            channels: context.channels,
            frames: context.frames.clone(),
            format_version: FORMAT_VERSION,
        }
    }

    /// Whether the two keys agree on every field except the chunk length. A settings
    /// step uses this to offer the recorded chunk again after a restart.
    fn matches_except_chunk(&self, other: &Self) -> bool {
        self.input_sha256 == other.input_sha256
            && self.model_sha256 == other.model_sha256
            && self.ort_version == other.ort_version
            && self.ep_options == other.ep_options
            && self.gpu_name == other.gpu_name
            && self.driver_version == other.driver_version
            && self.cudnn_version == other.cudnn_version
            && self.tf32 == other.tf32
            && self.device == other.device
            && self.decode == other.decode
            && self.app_version == other.app_version
            && self.overlap == other.overlap
            && self.pad == other.pad
            && self.sample_rate == other.sample_rate
            && self.threads == other.threads
            && self.channels == other.channels
            && self.frames == other.frames
            && self.format_version == other.format_version
    }

    /// The chunk sizes a file at `path` recorded for this key, when every field but
    /// the chunk length matches. Any read or parse failure gives `None`.
    pub fn recorded_sizes_if_matches(&self, path: &Path) -> Option<ChunkSizes> {
        let mut file = File::open(path).ok()?;
        let (recorded, _) = read_header(&mut file)?;
        if self.matches_except_chunk(&recorded) {
            Some(ChunkSizes {
                chunk: usize::try_from(recorded.chunk).ok()?,
                overlap: usize::try_from(recorded.overlap).ok()?,
                pad: usize::try_from(recorded.pad).ok()?,
            })
        } else {
            None
        }
    }

    /// Encode the header with its trailing CRC32.
    fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&self.format_version.to_le_bytes());
        out.extend_from_slice(&self.chunk.to_le_bytes());
        out.extend_from_slice(&self.overlap.to_le_bytes());
        out.extend_from_slice(&self.pad.to_le_bytes());
        out.extend_from_slice(&self.sample_rate.to_le_bytes());
        out.extend_from_slice(&self.threads.to_le_bytes());
        out.extend_from_slice(&self.channels.to_le_bytes());
        for frame_count in &self.frames {
            out.extend_from_slice(&frame_count.to_le_bytes());
        }
        for value in [
            &self.input_sha256,
            &self.model_sha256,
            &self.ort_version,
            &self.ep_options,
            &self.gpu_name,
            &self.driver_version,
            &self.cudnn_version,
            &self.tf32,
            &self.device,
            &self.decode,
            &self.app_version,
        ] {
            out.extend_from_slice(&(value.len() as u32).to_le_bytes());
            out.extend_from_slice(value.as_bytes());
        }
        let crc = crc32(&out);
        out.extend_from_slice(&crc.to_le_bytes());
        out
    }

    /// Decode a header from the start of `bytes`. Returns the key and the header
    /// length in bytes, CRC included. Any defect gives `None`.
    fn decode(bytes: &[u8]) -> Option<(Self, usize)> {
        let mut at = 0usize;
        let take = |at: &mut usize, count: usize| -> Option<&[u8]> {
            let end = at.checked_add(count)?;
            let slice = bytes.get(*at..end)?;
            *at = end;
            Some(slice)
        };
        let words = |at: &mut usize, count: usize| -> Option<Vec<u64>> {
            let mut values = Vec::with_capacity(count);
            for _ in 0..count {
                values.push(u64::from_le_bytes(take(at, 8)?.try_into().ok()?));
            }
            Some(values)
        };
        if take(&mut at, 4)? != MAGIC {
            return None;
        }
        let format_version = u32::from_le_bytes(take(&mut at, 4)?.try_into().ok()?);
        let sizes = words(&mut at, 3)?;
        let sample_rate = u32::from_le_bytes(take(&mut at, 4)?.try_into().ok()?);
        let threads = u32::from_le_bytes(take(&mut at, 4)?.try_into().ok()?);
        let channels = u32::from_le_bytes(take(&mut at, 4)?.try_into().ok()?);
        if channels > 64 {
            return None;
        }
        let frames = words(&mut at, channels as usize)?;
        let mut strings = Vec::with_capacity(11);
        for _ in 0..11 {
            let len = u32::from_le_bytes(take(&mut at, 4)?.try_into().ok()?);
            if len > MAX_STRING_LEN {
                return None;
            }
            let raw = take(&mut at, len as usize)?;
            strings.push(String::from_utf8(raw.to_vec()).ok()?);
        }
        let stored_crc = u32::from_le_bytes(take(&mut at, 4)?.try_into().ok()?);
        if crc32(&bytes[..at - 4]) != stored_crc {
            return None;
        }
        let mut strings = strings.into_iter();
        Some((
            Self {
                input_sha256: strings.next()?,
                model_sha256: strings.next()?,
                ort_version: strings.next()?,
                ep_options: strings.next()?,
                gpu_name: strings.next()?,
                driver_version: strings.next()?,
                cudnn_version: strings.next()?,
                tf32: strings.next()?,
                device: strings.next()?,
                decode: strings.next()?,
                app_version: strings.next()?,
                chunk: sizes[0],
                overlap: sizes[1],
                pad: sizes[2],
                sample_rate,
                threads,
                channels,
                frames,
                format_version,
            },
            at,
        ))
    }
}

/// Read and decode the header at the current position. The caller positions the file
/// at the header start. Reads grow the buffer until the header decodes, the file ends,
/// or the bound hits. Any failure gives `None`.
fn read_header(file: &mut File) -> Option<(ResumeKey, usize)> {
    let mut buffer = vec![0u8; MAX_HEADER_BYTES];
    let mut filled = 0usize;
    loop {
        if let Some(decoded) = ResumeKey::decode(&buffer[..filled]) {
            return Some(decoded);
        }
        if filled == buffer.len() {
            return None;
        }
        let read = file.read(&mut buffer[filled..]).ok()?;
        if read == 0 {
            return None;
        }
        filled += read;
    }
}

/// The free bytes on the disk that hold `path`, when the disk answers.
fn free_bytes_for(path: &Path) -> Option<u64> {
    let folder = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())?;
    let target = fs::canonicalize(folder).ok()?;
    let disks = sysinfo::Disks::new_with_refreshed_list();
    let mut best: Option<(usize, u64)> = None;
    for disk in disks.iter() {
        let mount = disk.mount_point();
        if target.starts_with(mount) {
            let depth = mount.components().count();
            if best.is_none_or(|(held, _)| depth >= held) {
                best = Some((depth, disk.available_space()));
            }
        }
    }
    best.map(|(_, free)| free)
}

/// Whether the disk provably lacks room for the bytes still missing. An unknown free
/// space never blocks the store, because the writes fail safe on their own.
fn disk_too_small(path: &Path, expected_bytes: u64, already: u64) -> bool {
    let missing = expected_bytes.saturating_sub(already);
    free_bytes_for(path).is_some_and(|free| free < missing)
}

/// Scan the records after a matched header. Returns the index of the first record for
/// each `(channel, chunk)` pair, the offset just after the last good record, and the
/// payload offset of every kept record. The scan stops at the first torn or bad
/// record. The payload bytes stream through the CRC and never sit in memory whole.
/// The record index of an open store: first payload offset and length per chunk.
type ChunkIndex = HashMap<(u32, u32), (u64, u32)>;

fn scan_records(file: &mut File, header_len: usize) -> (ChunkIndex, u64) {
    let mut index: ChunkIndex = HashMap::new();
    let mut good_end = header_len as u64;
    let mut position = good_end;
    let mut header = [0u8; RECORD_HEADER_LEN];
    let mut block = [0u8; 8192];
    loop {
        if file.read_exact(&mut header).is_err() {
            break;
        }
        let channel = u32::from_le_bytes(header[0..4].try_into().expect("four bytes"));
        let chunk = u32::from_le_bytes(header[4..8].try_into().expect("four bytes"));
        let length = u32::from_le_bytes(header[8..12].try_into().expect("four bytes"));
        let stored_crc = u32::from_le_bytes(header[12..16].try_into().expect("four bytes"));
        if length > MAX_RECORD_SAMPLES {
            break;
        }
        let mut crc = crc_feed(0xFFFF_FFFF, &header[0..12]);
        let mut remaining = u64::from(length) * 4;
        let mut intact = true;
        while remaining > 0 {
            let want = remaining.min(block.len() as u64) as usize;
            if file.read_exact(&mut block[..want]).is_err() {
                intact = false;
                break;
            }
            crc = crc_feed(crc, &block[..want]);
            // A non-finite sample under a valid CRC marks the record damaged. The
            // scan stops there, so the record and its tail drop and the caller
            // computes those chunks again.
            if block[..want]
                .chunks_exact(4)
                .any(|part| !f32::from_le_bytes(part.try_into().expect("four bytes")).is_finite())
            {
                intact = false;
                break;
            }
            remaining -= want as u64;
        }
        if !intact || crc != !stored_crc {
            break;
        }
        index
            .entry((channel, chunk))
            .or_insert((position + RECORD_HEADER_LEN as u64, length));
        position += RECORD_HEADER_LEN as u64 + u64::from(length) * 4;
        good_end = position;
    }
    (index, good_end)
}

/// Write a fresh header and sync it. Returns the header length in bytes.
fn write_header(file: &mut File, key: &ResumeKey) -> io::Result<u64> {
    let header = key.encode();
    file.write_all(&header)?;
    file.sync_data()?;
    Ok(header.len() as u64)
}

/// The open store of one restore. The file lock stays held until the store drops, so a
/// second process that opens the same file runs without resume instead of mixing
/// records into it.
pub struct ChunkStore {
    file: File,
    index: ChunkIndex,
    end: u64,
    enabled: bool,
}

impl ChunkStore {
    /// Open the store for one attempt, or give `None` when the store cannot serve.
    ///
    /// A matching file replays its good prefix and truncates the torn tail. A file
    /// with a different key starts again from an empty header. A missing file starts
    /// fresh. Every failure path returns `None`, and the restore runs without a store.
    pub fn open(context: &ResumeContext, sizes: ChunkSizes, expected_bytes: u64) -> Option<Self> {
        let key = ResumeKey::from_context(context, sizes);
        let path = &context.file;
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).ok()?;
            }
        }
        match OpenOptions::new().read(true).write(true).open(path) {
            Ok(mut file) => {
                file.try_lock_exclusive().ok()?;
                let already = file.metadata().map(|meta| meta.len()).unwrap_or(0);
                if disk_too_small(path, expected_bytes, already) {
                    return None;
                }
                file.seek(SeekFrom::Start(0)).ok()?;
                let scanned = read_header(&mut file).and_then(|(recorded, header_len)| {
                    if recorded != key {
                        return None;
                    }
                    file.seek(SeekFrom::Start(header_len as u64)).ok()?;
                    Some((header_len, scan_records(&mut file, header_len)))
                });
                if let Some((_, (index, good_end))) = scanned {
                    if good_end < already {
                        file.set_len(good_end).ok()?;
                    }
                    file.seek(SeekFrom::Start(good_end)).ok()?;
                    Some(Self {
                        file,
                        index,
                        end: good_end,
                        enabled: true,
                    })
                } else {
                    file.set_len(0).ok()?;
                    file.seek(SeekFrom::Start(0)).ok()?;
                    let end = write_header(&mut file, &key).ok()?;
                    Some(Self {
                        file,
                        index: HashMap::new(),
                        end,
                        enabled: true,
                    })
                }
            }
            Err(_) => {
                if disk_too_small(path, expected_bytes, 0) {
                    return None;
                }
                let mut file = OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create_new(true)
                    .open(path)
                    .ok()?;
                file.try_lock_exclusive().ok()?;
                let end = write_header(&mut file, &key).ok()?;
                Some(Self {
                    file,
                    index: HashMap::new(),
                    end,
                    enabled: true,
                })
            }
        }
    }

    /// The stored kept samples of one chunk, when the index holds them at the wanted
    /// length. A read failure gives `None`, and the caller runs the model instead.
    pub fn stored(&mut self, channel: usize, chunk: usize, kept_len: usize) -> Option<Vec<f32>> {
        let key = (u32::try_from(channel).ok()?, u32::try_from(chunk).ok()?);
        let &(offset, length) = self.index.get(&key)?;
        if length as usize != kept_len {
            return None;
        }
        self.file.seek(SeekFrom::Start(offset)).ok()?;
        let mut bytes = vec![0u8; kept_len * 4];
        let read = self.file.read_exact(&mut bytes);
        self.file.seek(SeekFrom::Start(self.end)).ok()?;
        read.ok()?;
        Some(
            bytes
                .chunks_exact(4)
                .map(|part| f32::from_le_bytes(part.try_into().expect("four bytes")))
                .collect(),
        )
    }

    /// Append one kept chunk and sync it before the next chunk starts. Any write
    /// failure turns the store off for the rest of the run. The restore goes on.
    pub fn append(&mut self, channel: usize, chunk: usize, kept: &[f32]) {
        if !self.enabled {
            return;
        }
        let (Ok(channel), Ok(chunk), Ok(length)) = (
            u32::try_from(channel),
            u32::try_from(chunk),
            u32::try_from(kept.len()),
        ) else {
            self.enabled = false;
            return;
        };
        let payload_len = kept.len() * 4;
        let mut header = [0u8; RECORD_HEADER_LEN];
        header[0..4].copy_from_slice(&channel.to_le_bytes());
        header[4..8].copy_from_slice(&chunk.to_le_bytes());
        header[8..12].copy_from_slice(&length.to_le_bytes());
        let mut payload = Vec::with_capacity(payload_len);
        for sample in kept {
            payload.extend_from_slice(&sample.to_le_bytes());
        }
        let mut crc = crc_feed(0xFFFF_FFFF, &header[0..12]);
        crc = crc_feed(crc, &payload);
        header[12..16].copy_from_slice(&(!crc).to_le_bytes());
        let offset = self.end;
        let written = self
            .file
            .write_all(&header)
            .and_then(|()| self.file.write_all(&payload))
            .and_then(|()| self.file.sync_data());
        match written {
            Ok(()) => {
                self.index
                    .entry((channel, chunk))
                    .or_insert((offset + RECORD_HEADER_LEN as u64, length));
                self.end += RECORD_HEADER_LEN as u64 + payload_len as u64;
            }
            Err(_) => {
                self.enabled = false;
            }
        }
    }
}

/// The recorded chunk sizes to reuse for a fresh choice, when they still fit.
///
/// A settings step calls this with the fresh choice in hand. The recorded sizes stand
/// when every key field but the chunk length matches. A recorded chunk at or below
/// the fresh one fits the budget behind the fresh choice, because the peak model
/// grows with the chunk length. A recorded chunk larger than the fresh one also
/// stands under the tolerance rule per pool: the host total
/// (whole-file reserve plus host peak) faces the host budget, and the video
/// peak alone faces the video budget. Each may exceed its budget by at most
/// one step of predicted peak at the recorded length, and it must keep a
/// spare floor under the
/// real free memory (1 GiB on the host pool, 256 MiB on the video pool). One step
/// of free memory noise at a restart therefore keeps the stored work. For the 60 s
/// stereo proof file the recorded 16 s total of 10 016 732 117 bytes exceeds a
/// fresh 15 s half budget by at most 541 471 232 bytes and stays at least
/// 8 933 789 653 bytes under the real free memory. Anything beyond the rule takes
/// the fresh choice, and the header check at store open then starts the file again.
pub fn reusable_sizes(
    request: &ResumeRequest,
    device: Device,
    fresh: ChunkSizes,
    fresh_choice: &ChunkChoice,
) -> Option<ChunkSizes> {
    let context = ResumeContext::from_request(request, device);
    let key = ResumeKey::from_context(&context, fresh);
    let recorded = key.recorded_sizes_if_matches(&request.file)?;
    if recorded.chunk <= fresh.chunk {
        return Some(recorded);
    }
    let ChunkChoice::Chosen(budget) = fresh_choice else {
        return None;
    };
    if !recorded.chunk.is_multiple_of(SAMPLE_RATE as usize)
        || !fresh.chunk.is_multiple_of(SAMPLE_RATE as usize)
    {
        return None;
    }
    let recorded_secs = (recorded.chunk / SAMPLE_RATE as usize) as u64;
    let fresh_secs = (fresh.chunk / SAMPLE_RATE as usize) as u64;
    if recorded_secs != fresh_secs + 1 {
        return None;
    }
    let reserve = budget.reserve_bytes;
    let host_peak = |secs: u64| match device {
        Device::Gpu => predicted_gpu_host_peak_bytes(secs),
        _ => predicted_peak_bytes(secs),
    };
    let host_step = host_peak(recorded_secs) - host_peak(recorded_secs - 1);
    let host_total = reserve + host_peak(recorded_secs);
    if host_total > budget.host_budget_bytes + host_step
        || host_total > budget.host_available_bytes.saturating_sub(1_073_741_824)
    {
        return None;
    }
    if device == Device::Gpu && budget.kind == super::chunk_budget::ChunkBudgetKind::VideoMemory {
        let video_step =
            predicted_gpu_peak_bytes(recorded_secs) - predicted_gpu_peak_bytes(recorded_secs - 1);
        let video_peak = predicted_gpu_peak_bytes(recorded_secs);
        if video_peak > budget.budget_bytes + video_step
            || video_peak > budget.available_bytes.saturating_sub(268_435_456)
        {
            return None;
        }
    }
    Some(recorded)
}

/// The budget line for a choice that reuses the recorded chunk. The fresh budget
/// keeps its reserve and budget numbers, and its peaks move to the recorded length.
/// A recorded length that is not a whole number of seconds keeps the fresh line,
/// because the budget model speaks in whole seconds.
pub fn describe_choice(
    shape: FileShape,
    device: Device,
    choice: ChunkChoice,
    recorded: ChunkSizes,
) -> String {
    match choice {
        ChunkChoice::Chosen(mut budget) if recorded.chunk.is_multiple_of(SAMPLE_RATE as usize) => {
            let seconds = (recorded.chunk / SAMPLE_RATE as usize) as u64;
            budget.chunk_seconds = seconds;
            budget.predicted_peak_bytes = match device {
                Device::Gpu => predicted_gpu_peak_bytes(seconds),
                _ => predicted_peak_bytes(seconds),
            };
            budget.predicted_host_peak_bytes = match device {
                Device::Gpu => predicted_gpu_host_peak_bytes(seconds),
                _ => predicted_peak_bytes(seconds),
            };
            ChunkChoice::Chosen(budget).describe(shape, device)
        }
        other => other.describe(shape, device),
    }
}

/// The CLI resume file for one command inside the CLI resume folder. The name hashes
/// the input path, the output path, and the input hash, so a repeat of the same
/// command finds the same file and a different command never collides with it.
pub fn cli_resume_path(dir: &Path, input: &Path, output: &Path, input_sha256: &str) -> PathBuf {
    let mut hasher = Sha256::new();
    hasher.update(input.to_string_lossy().as_bytes());
    hasher.update(b"|");
    hasher.update(output.to_string_lossy().as_bytes());
    hasher.update(b"|");
    hasher.update(input_sha256.as_bytes());
    dir.join(format!("cli-{:x}.bin", hasher.finalize()))
}

/// Delete stale CLI resume files in `dir`. A file counts as stale when its name
/// carries the CLI prefix, its modification time is older than seven days, and no
/// process holds its lock. A locked file stays, because a running restore owns it.
/// Every failure stays silent, because the sweep must never stop a restore.
pub fn sweep_stale_cli_files(dir: &Path) {
    let cutoff = SystemTime::now() - Duration::from_secs(7 * 24 * 60 * 60);
    sweep_stale_cli_files_older_than(dir, cutoff);
}

/// The sweep with an explicit cutoff, so tests can name the age rule directly.
fn sweep_stale_cli_files_older_than(dir: &Path, cutoff: SystemTime) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("cli-") || !name.ends_with(".bin") {
            continue;
        }
        let Ok(modified) = entry.metadata().and_then(|meta| meta.modified()) else {
            continue;
        };
        if modified >= cutoff {
            continue;
        }
        let Ok(file) = OpenOptions::new().read(true).write(true).open(entry.path()) else {
            continue;
        };
        if file.try_lock_exclusive().is_err() {
            continue;
        }
        let _ = fs::remove_file(entry.path());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// A unique temporary folder for one test, removed at drop.
    struct TempFolder {
        path: PathBuf,
    }

    impl TempFolder {
        fn new(tag: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let nanos = SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0);
            let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "melomae-resume-unit-{tag}-{}-{nanos}-{sequence}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("create the test folder");
            Self { path }
        }
    }

    impl Drop for TempFolder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn test_context(file: PathBuf) -> ResumeContext {
        ResumeContext {
            file,
            input_sha256: "input-hash".to_string(),
            parts: ResumeParts {
                model_sha256: "model-hash".to_string(),
                ort_version: "1.31.1".to_string(),
                ep_options: "cpu-default".to_string(),
                gpu_name: "Test GPU".to_string(),
                driver_version: "55.10".to_string(),
                cudnn_version: "91000".to_string(),
                tf32: "off".to_string(),
            },
            device: Device::Cpu,
            threads: 8,
            sample_rate: 44_100,
            channels: 1,
            frames: vec![100],
            app_version: "0.0.0-test".to_string(),
        }
    }

    #[test]
    fn store_replays_appended_chunks_after_reopen() {
        let folder = TempFolder::new("reopen");
        let file = folder.path.join("job-1.bin");
        let context = test_context(file.clone());
        let sizes = ChunkSizes {
            chunk: 11_025,
            overlap: 4_410,
            pad: 0,
        };
        let kept: Vec<f32> = (0..100).map(|i| i as f32 * 0.25 - 3.0).collect();
        {
            let mut store = ChunkStore::open(&context, sizes, 0).expect("the store opens");
            store.append(1, 7, &kept);
        }
        let mut reopened = ChunkStore::open(&context, sizes, 0).expect("the store reopens");
        assert_eq!(
            reopened.stored(1, 7, kept.len()),
            Some(kept),
            "the appended chunk replays after a reopen"
        );
    }

    #[test]
    fn open_truncates_a_torn_tail() {
        let folder = TempFolder::new("truncate");
        let file = folder.path.join("job-1.bin");
        let context = test_context(file.clone());
        let sizes = ChunkSizes {
            chunk: 11_025,
            overlap: 4_410,
            pad: 0,
        };
        {
            let mut store = ChunkStore::open(&context, sizes, 0).expect("the store opens");
            store.append(0, 0, &[1.0, 2.0, 3.0]);
            store.append(0, 1, &[4.0, 5.0]);
        }
        let good_len = fs::metadata(&file).expect("read the file metadata").len();
        // A torn tail longer than every record the resume appends. Without the
        // truncate at open the file keeps this length, because the next append
        // rewrites only the first torn record in place.
        {
            let mut tail = OpenOptions::new()
                .append(true)
                .open(&file)
                .expect("open to append");
            tail.write_all(&vec![0xABu8; 4096])
                .expect("write the torn tail");
        }
        assert_eq!(
            fs::metadata(&file).expect("read the length").len(),
            good_len + 4096
        );
        let reopened = ChunkStore::open(&context, sizes, 0).expect("the store reopens");
        drop(reopened);
        assert_eq!(
            fs::metadata(&file)
                .expect("read the length after open")
                .len(),
            good_len,
            "open truncates the torn tail to the last good record"
        );
        let mut again = ChunkStore::open(&context, sizes, 0).expect("the store reopens again");
        assert_eq!(again.stored(0, 0, 3), Some(vec![1.0, 2.0, 3.0]));
        assert_eq!(again.stored(0, 1, 2), Some(vec![4.0, 5.0]));
    }

    #[test]
    fn nonfinite_record_drops_itself_and_the_tail() {
        let folder = TempFolder::new("nonfinite");
        let file = folder.path.join("job-1.bin");
        let context = test_context(file.clone());
        let sizes = ChunkSizes {
            chunk: 11_025,
            overlap: 4_410,
            pad: 0,
        };
        let good: Vec<f32> = (0..100).map(|i| i as f32 * 0.25).collect();
        let good_len = good.len();
        let damaged: Vec<f32> = vec![1.0, f32::NAN, 3.0];
        {
            let mut store = ChunkStore::open(&context, sizes, 0).expect("the store opens");
            store.append(0, 0, &good);
            store.append(0, 1, &damaged);
            store.append(0, 2, &good);
        }
        let mut reopened = ChunkStore::open(&context, sizes, 0).expect("the store reopens");
        assert_eq!(
            reopened.stored(0, 0, good.len()),
            Some(good),
            "the record before the damaged record replays"
        );
        assert_eq!(
            reopened.stored(0, 1, damaged.len()),
            None,
            "the non-finite record does not replay"
        );
        assert_eq!(
            reopened.stored(0, 2, good_len),
            None,
            "records after the damaged record drop with it"
        );
    }

    #[test]
    fn app_version_change_starts_the_file_again() {
        let folder = TempFolder::new("app-version");
        let file = folder.path.join("job-1.bin");
        let context = test_context(file.clone());
        let sizes = ChunkSizes {
            chunk: 11_025,
            overlap: 4_410,
            pad: 0,
        };
        {
            let mut store = ChunkStore::open(&context, sizes, 0).expect("the store opens");
            store.append(0, 0, &[1.0, 2.0]);
        }
        let mut updated = context.clone();
        updated.app_version = "0.0.1-test".to_string();
        let key = ResumeKey::from_context(&updated, sizes);
        assert_eq!(
            key.recorded_sizes_if_matches(&file),
            None,
            "a new app version must not match the recorded header"
        );
        let mut reopened = ChunkStore::open(&updated, sizes, 0).expect("the store reopens");
        assert_eq!(
            reopened.stored(0, 0, 2),
            None,
            "the old version chunks start again"
        );
    }

    #[test]
    fn version_two_header_is_invalid_for_the_mirrored_engine() {
        // A version 2 file holds kept chunks in the old chunk positions.
        // The mirrored engine keeps its chunks in mirrored positions, so a
        // version 2 header must not match, serve sizes, or replay a chunk.
        let folder = TempFolder::new("version-two");
        let file = folder.path.join("job-1.bin");
        let context = test_context(file.clone());
        let sizes = ChunkSizes {
            chunk: 11_025,
            overlap: 4_410,
            pad: 0,
        };
        let mut old_key = ResumeKey::from_context(&context, sizes);
        old_key.format_version = 2;
        fs::write(&file, old_key.encode()).expect("write the old header");

        let key = ResumeKey::from_context(&context, sizes);
        assert_eq!(
            key.recorded_sizes_if_matches(&file),
            None,
            "a version 2 header serves no sizes to the mirrored engine"
        );
        let mut reopened = ChunkStore::open(&context, sizes, 0).expect("the store opens");
        assert_eq!(
            reopened.stored(0, 0, 3),
            None,
            "no chunk replays from a version 2 file"
        );
    }

    #[test]
    fn version_three_header_is_invalid_for_the_checked_engine() {
        // A version 3 file holds chunks from runs that never checked a
        // segment at the mirrored start. The checked engine must not
        // serve sizes from it or replay a chunk from it.
        let folder = TempFolder::new("version-three");
        let file = folder.path.join("job-1.bin");
        let context = test_context(file.clone());
        let sizes = ChunkSizes {
            chunk: 11_025,
            overlap: 4_410,
            pad: 0,
        };
        let mut old_key = ResumeKey::from_context(&context, sizes);
        old_key.format_version = 3;
        fs::write(&file, old_key.encode()).expect("write the old header");

        let key = ResumeKey::from_context(&context, sizes);
        assert_eq!(
            key.recorded_sizes_if_matches(&file),
            None,
            "a version 3 header serves no sizes to the checked engine"
        );
        let mut reopened = ChunkStore::open(&context, sizes, 0).expect("the store opens");
        assert_eq!(
            reopened.stored(0, 0, 3),
            None,
            "no chunk replays from a version 3 file"
        );
    }

    #[test]
    fn crc32_matches_the_ieee_check_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0);
    }

    #[test]
    fn header_round_trip_and_chunk_only_difference() {
        let folder = TempFolder::new("header");
        let file = folder.path.join("job-1.bin");
        let context = test_context(file.clone());
        let sizes = ChunkSizes {
            chunk: 529_200,
            overlap: 44_100,
            pad: 44_100,
        };
        let mut store = ChunkStore::open(&context, sizes, 0).expect("the store opens");
        store.append(0, 0, &[1.0, -2.0, 3.5]);
        drop(store);

        let key = ResumeKey::from_context(
            &context,
            ChunkSizes {
                chunk: 441_000,
                ..sizes
            },
        );
        assert_eq!(
            key.recorded_sizes_if_matches(&file),
            Some(sizes),
            "a smaller fresh chunk still matches the recorded header"
        );

        let other_key = ResumeKey::from_context(
            &context,
            ChunkSizes {
                chunk: 441_000,
                overlap: 22_050,
                pad: 44_100,
            },
        );
        assert_eq!(
            other_key.recorded_sizes_if_matches(&file),
            None,
            "an overlap change must not match"
        );
    }

    #[test]
    fn sweep_removes_only_stale_unlocked_cli_files() {
        let folder = TempFolder::new("sweep");
        let stale = folder.path.join("cli-stale.bin");
        let other = folder.path.join("job-1.bin");
        let locked = folder.path.join("cli-locked.bin");
        for path in [&stale, &other, &locked] {
            fs::write(path, b"x").expect("write the test file");
        }
        let cutoff = SystemTime::now() + Duration::from_secs(3600);
        let held = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&locked)
            .expect("open the locked file");
        held.try_lock_exclusive().expect("lock the file");

        sweep_stale_cli_files_older_than(&folder.path, cutoff);

        assert!(!stale.exists(), "a stale CLI file goes");
        assert!(other.exists(), "a non-CLI name stays");
        assert!(locked.exists(), "a locked file stays");
        drop(held);

        // The seven day sweep reads the modification time, so a file written now
        // stays. Write the fresh file after the first sweep, then run the public one.
        let fresh = folder.path.join("cli-fresh.bin");
        fs::write(&fresh, b"x").expect("write the fresh file");
        sweep_stale_cli_files(&folder.path);
        assert!(fresh.exists(), "a fresh CLI file stays");
        assert!(locked.exists(), "an unlocked fresh file also stays");
    }

    #[test]
    fn video_tolerance_keeps_the_recorded_chunk_without_the_host_reserve() {
        // A 60 minute stereo reserve of 3 810 240 000
        // bytes lives in host memory. The fresh GPU chooser charges it to the
        // host budget only, so the tolerance rule must not charge it to the
        // video budget either.
        let folder = TempFolder::new("video-tolerance");
        let file = folder.path.join("job-1.bin");
        let frames_60min = 60 * 60 * 44_100u64;
        let mut context = test_context(file.clone());
        context.device = Device::Gpu;
        context.channels = 2;
        context.frames = vec![frames_60min, frames_60min];
        let recorded = ChunkSizes {
            chunk: 7 * 44_100,
            overlap: 44_100,
            pad: 44_100,
        };
        {
            let store = ChunkStore::open(&context, recorded, 0).expect("the store opens");
            drop(store);
        }
        let request = ResumeRequest {
            file: file.clone(),
            input_sha256: context.input_sha256.clone(),
            parts: context.parts.clone(),
            threads: context.threads,
            sample_rate: context.sample_rate,
            channels: context.channels,
            frames: context.frames.clone(),
            app_version: context.app_version.clone(),
        };
        let shape = FileShape {
            frames: frames_60min,
            channels: 2,
        };
        let budget = crate::inference::chunk_budget::choose_gpu_chunk(
            Some(5_990_000_000),
            20_000_000_000,
            shape,
        )
        .expect("the GPU chooser picks a chunk");
        assert_eq!(budget.chunk_seconds, 6, "the fresh choice drops to 6 s");
        assert_eq!(budget.reserve_bytes, 3_810_240_000);
        let fresh = ChunkSizes {
            chunk: 6 * 44_100,
            ..recorded
        };
        assert_eq!(
            reusable_sizes(&request, Device::Gpu, fresh, &ChunkChoice::Chosen(budget)),
            Some(recorded),
            "the recorded 7 s chunk stands inside the tolerance rule"
        );
    }

    #[test]
    fn host_floor_rejects_one_byte_under_and_keeps_the_floor_byte() {
        // The 1 GiB host spare floor at the byte. The chooser cannot reach
        // this edge, because its half budget binds long before the floor
        // does, so the budget carries the exact tolerance edge by hand and
        // only the floor decides between the two runs.
        use crate::inference::chunk_budget::{ChunkBudget, ChunkBudgetKind};
        let folder = TempFolder::new("host-floor");
        let file = folder.path.join("job-1.bin");
        let mut context = test_context(file.clone());
        context.channels = 1;
        context.frames = vec![600_000];
        let recorded = ChunkSizes {
            chunk: 12 * 44_100,
            overlap: 44_100,
            pad: 44_100,
        };
        {
            let store = ChunkStore::open(&context, recorded, 0).expect("the store opens");
            drop(store);
        }
        let request = ResumeRequest {
            file: file.clone(),
            input_sha256: context.input_sha256.clone(),
            parts: context.parts.clone(),
            threads: context.threads,
            sample_rate: context.sample_rate,
            channels: context.channels,
            frames: context.frames.clone(),
            app_version: context.app_version.clone(),
        };
        let reserve = 9_600_000u64;
        let peak_11 = predicted_peak_bytes(11);
        let peak_12 = predicted_peak_bytes(12);
        let step = peak_12 - peak_11;
        let total = reserve + peak_12;
        let host_budget = total - step;
        let floor_free = total + 1_073_741_824;
        let fresh = ChunkSizes {
            chunk: 11 * 44_100,
            ..recorded
        };
        for (available, expected) in [(floor_free - 1, None), (floor_free, Some(recorded))] {
            let budget = ChunkBudget {
                chunk_seconds: 11,
                reserve_bytes: reserve,
                predicted_peak_bytes: peak_11,
                predicted_host_peak_bytes: peak_11,
                budget_bytes: host_budget,
                available_bytes: available,
                host_budget_bytes: host_budget,
                host_available_bytes: available,
                kind: ChunkBudgetKind::HostMemory,
            };
            assert_eq!(
                reusable_sizes(&request, Device::Cpu, fresh, &ChunkChoice::Chosen(budget)),
                expected,
                "free host memory {available} at the 1 GiB floor edge"
            );
        }
    }

    #[test]
    fn video_floor_rejects_one_byte_under_and_keeps_the_floor_byte() {
        // The 256 MiB video spare floor at the byte, with the budget from
        // the real GPU chooser. The recorded 7 s chunk stands at the floor
        // byte and falls one byte under it.
        let folder = TempFolder::new("video-floor");
        let file = folder.path.join("job-1.bin");
        let mut context = test_context(file.clone());
        context.device = Device::Gpu;
        context.channels = 2;
        context.frames = vec![2_646_000, 2_646_000];
        let recorded = ChunkSizes {
            chunk: 7 * 44_100,
            overlap: 44_100,
            pad: 44_100,
        };
        {
            let store = ChunkStore::open(&context, recorded, 0).expect("the store opens");
            drop(store);
        }
        let request = ResumeRequest {
            file: file.clone(),
            input_sha256: context.input_sha256.clone(),
            parts: context.parts.clone(),
            threads: context.threads,
            sample_rate: context.sample_rate,
            channels: context.channels,
            frames: context.frames.clone(),
            app_version: context.app_version.clone(),
        };
        let shape = FileShape {
            frames: 2_646_000,
            channels: 2,
        };
        let floor_free = predicted_gpu_peak_bytes(7) + 268_435_456;
        let fresh = ChunkSizes {
            chunk: 6 * 44_100,
            ..recorded
        };
        for (free, expected) in [(floor_free - 1, None), (floor_free, Some(recorded))] {
            let budget =
                crate::inference::chunk_budget::choose_gpu_chunk(Some(free), 20_000_000_000, shape)
                    .expect("the GPU chooser picks a chunk");
            assert_eq!(budget.chunk_seconds, 6, "the fresh choice drops to 6 s");
            assert_eq!(
                reusable_sizes(&request, Device::Gpu, fresh, &ChunkChoice::Chosen(budget)),
                expected,
                "free video memory {free} at the 256 MiB floor edge"
            );
        }
    }
}
