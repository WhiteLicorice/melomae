//! Ogg Vorbis writing. The encoder module lands with ticket 76 step 4 (Ogg Vorbis).

use std::io::Write;
use std::sync::atomic::AtomicBool;

use crate::decode::AudioBuffer;

use super::{Bitrate, EncodeFailure, WriteResult};

pub(super) fn write(
    _writer: &mut dyn Write,
    _source: &AudioBuffer,
    _bitrate: Option<Bitrate>,
    _cancel: &AtomicBool,
) -> WriteResult {
    Err(EncodeFailure::Message(
        "Ogg Vorbis encoding is not implemented yet".to_string(),
    ))
}
