// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
//! The SHA-256 of an input file, computed from the bytes the decoder reads (task 31 scope 4).
//!
//! The history row holds the input hash (SRS §8.8). The decoder already reads the whole audio
//! stream, so the hash follows its reads instead of reading the file a second time.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::{Arc, Mutex, PoisonError};

use sha2::{Digest, Sha256};
use symphonia::core::io::MediaSource;

/// The running hash of one file. It covers the bytes from the start of the file to `hashed`.
#[derive(Default)]
struct Progress {
    hasher: Sha256,
    hashed: u64,
}

/// A file that feeds the bytes it reads, in file order, into a shared SHA-256.
///
/// The decoder reads mostly forward, but it can seek. A read that covers the end of the hashed
/// prefix adds the bytes past that end. A read after a forward seek adds nothing, and a read of
/// bytes already hashed adds nothing. [`InputHash::finish`] reads the bytes that no read covered.
pub(super) struct HashingFile {
    file: File,
    position: u64,
    progress: Arc<Mutex<Progress>>,
}

/// The hash side of a [`HashingFile`]. It finishes the hash after the decoder is done.
pub(super) struct InputHash {
    /// A second handle to the same open file, so the tail comes from the file the decoder read.
    file: File,
    progress: Arc<Mutex<Progress>>,
}

/// Wrap an open file, so its reads feed the hash.
pub(super) fn hashing(file: File) -> io::Result<(HashingFile, InputHash)> {
    let progress = Arc::new(Mutex::new(Progress::default()));
    let tail = file.try_clone()?;
    Ok((
        HashingFile {
            file,
            position: 0,
            progress: Arc::clone(&progress),
        },
        InputHash {
            file: tail,
            progress,
        },
    ))
}

impl Read for HashingFile {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.file.read(buffer)?;
        let start = self.position;
        let end = start + read as u64;
        let mut progress = self.progress.lock().unwrap_or_else(PoisonError::into_inner);
        if start <= progress.hashed && progress.hashed < end {
            let skip = (progress.hashed - start) as usize;
            progress.hasher.update(&buffer[skip..read]);
            progress.hashed = end;
        }
        self.position = end;
        Ok(read)
    }
}

impl Seek for HashingFile {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.position = self.file.seek(position)?;
        Ok(self.position)
    }
}

impl MediaSource for HashingFile {
    fn is_seekable(&self) -> bool {
        self.file.is_seekable()
    }

    fn byte_len(&self) -> Option<u64> {
        self.file.byte_len()
    }
}

impl InputHash {
    /// The lowercase hex SHA-256 of the whole file.
    ///
    /// Call it after the decoder has dropped its [`HashingFile`]: the two handles share one file
    /// cursor. Only the bytes past the hashed prefix are read here, such as a tag after the audio.
    pub(super) fn finish(mut self) -> io::Result<String> {
        let Progress { mut hasher, hashed } =
            std::mem::take(&mut *self.progress.lock().unwrap_or_else(PoisonError::into_inner));
        self.file.seek(SeekFrom::Start(hashed))?;
        io::copy(&mut self.file, &mut hasher)?;
        Ok(format!("{:x}", hasher.finalize()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::io::Write;

    /// A temporary file with `bytes`, removed when dropped.
    struct Scratch(std::path::PathBuf);

    impl Scratch {
        fn new(tag: &str, bytes: &[u8]) -> Self {
            let path = std::env::temp_dir().join(format!(
                "melomae-hash-{tag}-{}-{:?}",
                std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos(),
                std::thread::current().id()
            ));
            File::create(&path).unwrap().write_all(bytes).unwrap();
            Self(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    fn expected(bytes: &[u8]) -> String {
        format!("{:x}", Sha256::digest(bytes))
    }

    #[test]
    fn seeks_and_rereads_still_hash_every_byte_once() {
        let bytes: Vec<u8> = (0..10_000u32).map(|n| (n * 7 % 251) as u8).collect();
        let scratch = Scratch::new("seeks", &bytes);
        let (mut source, hash) = hashing(File::open(&scratch.0).unwrap()).unwrap();
        let mut buffer = [0u8; 1000];
        source.read_exact(&mut buffer).unwrap(); // 0..1000
        source.seek(SeekFrom::Start(500)).unwrap();
        source.read_exact(&mut buffer).unwrap(); // 500..1500, half already hashed
        source.seek(SeekFrom::Start(4000)).unwrap();
        source.read_exact(&mut buffer).unwrap(); // a gap: adds nothing
        source.seek(SeekFrom::Start(1500)).unwrap();
        source.read_exact(&mut buffer).unwrap(); // 1500..2500
        drop(source);
        assert_eq!(
            hash.progress.lock().unwrap().hashed,
            2500,
            "the reads fed the hash"
        );
        assert_eq!(hash.finish().unwrap(), expected(&bytes));
    }

    #[test]
    fn the_decoder_reads_feed_the_hash_and_finish_reads_only_the_tail() {
        // A mono 16-bit WAV with one second of audio, then a chunk the decoder never reads.
        let samples = 44_100u32;
        let data_len = samples * 2;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len + 8 + 4).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        for field in [16u32, 1 | (1 << 16), 44_100, 88_200, 2 | (16 << 16)] {
            bytes.extend_from_slice(&field.to_le_bytes());
        }
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        bytes.extend((0..data_len).map(|n| (n % 7) as u8));
        let data_end = bytes.len() as u64;
        bytes.extend_from_slice(b"junk");
        bytes.extend_from_slice(&4u32.to_le_bytes());
        bytes.extend_from_slice(b"tail");
        let scratch = Scratch::new("decode", &bytes);

        let (source, hash) = hashing(File::open(&scratch.0).unwrap()).unwrap();
        let audio = super::super::decode_source(
            &scratch.0,
            Box::new(source),
            &std::sync::atomic::AtomicBool::new(false),
            None,
        )
        .unwrap();
        assert_eq!(audio.frames(), samples as usize);
        let hashed = hash.progress.lock().unwrap().hashed;
        assert!(
            hashed >= data_end,
            "the decoder reads must cover the audio: hashed {hashed} of {data_end} bytes"
        );
        assert_eq!(hash.finish().unwrap(), expected(&bytes));
    }

    #[test]
    fn a_source_that_is_never_read_is_hashed_whole() {
        let bytes = b"no read at all".to_vec();
        let scratch = Scratch::new("unread", &bytes);
        let (source, hash) = hashing(File::open(&scratch.0).unwrap()).unwrap();
        drop(source);
        assert_eq!(hash.finish().unwrap(), expected(&bytes));
    }
}
