// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
//! Encode restored audio to FLAC, WAV, MP3, Ogg Vorbis, or Opus.
//!
//! [`encode`] writes one [`AudioBuffer`] to a file. It picks the writer for the output format, uses
//! the format's default bitrate, writes the stream to a temporary file next to the target, and
//! renames the file into place only when the stream is complete. FLAC, WAV, MP3, and Ogg Vorbis
//! write 44.1 kHz. Opus resamples to 48 kHz, which libopus always codes.
//!
//! FLAC uses the pure-Rust `flacenc` encoder at 24 bits. WAV uses the IEEE float 32-bit form, so
//! it is bit-exact. MP3 uses the bundled LAME C library. Ogg Vorbis uses the bundled libvorbis C
//! library. Opus uses the vendored libopus from `opusic-c` and a small Ogg writer.

mod flac;
mod mp3;
mod ogg;
mod opus;
mod vorbis;
mod wav;

use std::fmt;
use std::fs;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::decode::AudioBuffer;
use crate::tag_copy::TagSet;

/// The output format of a restore.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OutputFormat {
    /// FLAC, 24-bit, at the input sample rate. This is the default.
    Flac,
    /// WAV, IEEE float 32-bit, at the input sample rate.
    Wav,
    /// MP3, 44.1 kHz constant bitrate, with joint stereo for stereo or mono for mono.
    Mp3,
    /// Ogg Vorbis, 44.1 kHz variable bitrate.
    Vorbis,
    /// Opus in Ogg, 48 kHz, variable bitrate.
    Opus,
}

/// A bitrate choice of a lossy output format, in kilobits per second.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Bitrate {
    /// 128 kb/s.
    Kbps128,
    /// 192 kb/s.
    Kbps192,
    /// 256 kb/s.
    Kbps256,
    /// 320 kb/s.
    Kbps320,
    /// 500 kb/s. Ogg Vorbis only.
    Kbps500,
}

impl Bitrate {
    /// Every choice, in ascending order.
    pub const ALL: [Bitrate; 5] = [
        Bitrate::Kbps128,
        Bitrate::Kbps192,
        Bitrate::Kbps256,
        Bitrate::Kbps320,
        Bitrate::Kbps500,
    ];

    /// The choice in kilobits per second.
    pub const fn kbps(self) -> u32 {
        match self {
            Self::Kbps128 => 128,
            Self::Kbps192 => 192,
            Self::Kbps256 => 256,
            Self::Kbps320 => 320,
            Self::Kbps500 => 500,
        }
    }

    /// The choice for a value in kilobits per second, or `None` when it is not a choice.
    pub fn from_kbps(kbps: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|choice| choice.kbps() == kbps)
    }
}

/// The MP3 choices: 128, 192, 256, and 320 kb/s.
const MP3_BITRATES: [Bitrate; 4] = [
    Bitrate::Kbps128,
    Bitrate::Kbps192,
    Bitrate::Kbps256,
    Bitrate::Kbps320,
];

/// The Ogg Vorbis choices: 128, 192, 256, 320, and 500 kb/s.
const VORBIS_BITRATES: [Bitrate; 5] = [
    Bitrate::Kbps128,
    Bitrate::Kbps192,
    Bitrate::Kbps256,
    Bitrate::Kbps320,
    Bitrate::Kbps500,
];

impl OutputFormat {
    /// The file-name extension for the format, without the dot.
    pub fn extension(self) -> &'static str {
        match self {
            Self::Flac => "flac",
            Self::Wav => "wav",
            Self::Mp3 => "mp3",
            Self::Vorbis => "ogg",
            Self::Opus => "opus",
        }
    }

    /// The name of the format for messages and labels.
    pub fn label(self) -> &'static str {
        match self {
            Self::Flac => "FLAC",
            Self::Wav => "WAV",
            Self::Mp3 => "MP3",
            Self::Vorbis => "Ogg",
            Self::Opus => "Opus",
        }
    }

    /// Whether the format stores integers, and therefore clamps samples outside the +/-1.0 range.
    pub fn is_integer(self) -> bool {
        matches!(self, Self::Flac | Self::Mp3)
    }

    /// Whether the format takes a bitrate choice.
    pub fn supports_bitrate(self) -> bool {
        matches!(self, Self::Mp3 | Self::Vorbis | Self::Opus)
    }

    /// The bitrate choices the format accepts, in ascending order. FLAC and WAV accept none.
    pub fn allowed_bitrates(self) -> &'static [Bitrate] {
        match self {
            Self::Flac | Self::Wav => &[],
            Self::Mp3 => &MP3_BITRATES,
            Self::Vorbis => &VORBIS_BITRATES,
            Self::Opus => &MP3_BITRATES,
        }
    }

    /// The default bitrate: 320 kb/s for MP3 and Ogg Vorbis, 256 kb/s for Opus, and none for FLAC
    /// and WAV.
    pub fn default_bitrate(self) -> Option<Bitrate> {
        match self {
            Self::Flac | Self::Wav => None,
            Self::Mp3 | Self::Vorbis => Some(Bitrate::Kbps320),
            Self::Opus => Some(Bitrate::Kbps256),
        }
    }

    /// Resolve a requested bitrate for this format.
    ///
    /// `None` selects the default of the format. A FLAC or WAV target refuses any choice. A
    /// lossy target refuses a choice outside [`OutputFormat::allowed_bitrates`], with a message
    /// that names the format and its choices.
    pub fn resolve_bitrate(self, requested: Option<Bitrate>) -> Result<Option<Bitrate>, String> {
        if !self.supports_bitrate() {
            if requested.is_some() {
                return Err(format!("{} has no bitrate choice.", self.label()));
            }
            return Ok(None);
        }
        let Some(choice) = requested else {
            return Ok(self.default_bitrate());
        };
        if self.allowed_bitrates().contains(&choice) {
            return Ok(Some(choice));
        }
        Err(self.bitrate_refusal(choice.kbps()))
    }

    /// Resolve a requested bitrate given in kilobits per second.
    ///
    /// `None` selects the default of the format. A value that is not a choice fails with the same
    /// text as a choice the format does not allow.
    pub fn resolve_bitrate_kbps(self, requested: Option<u32>) -> Result<Option<Bitrate>, String> {
        match requested {
            None => self.resolve_bitrate(None),
            Some(kbps) => match Bitrate::from_kbps(kbps) {
                Some(choice) => self.resolve_bitrate(Some(choice)),
                None if self.supports_bitrate() => Err(self.bitrate_refusal(kbps)),
                None => Err(format!("{} has no bitrate choice.", self.label())),
            },
        }
    }

    /// The refusal text for a bitrate the format does not take.
    fn bitrate_refusal(self, kbps: u32) -> String {
        let allowed = self
            .allowed_bitrates()
            .iter()
            .map(|item| item.kbps().to_string())
            .collect::<Vec<_>>();
        let listed = match allowed.split_last() {
            Some((last, rest)) if !rest.is_empty() => {
                format!("{}, or {last}", rest.join(", "))
            }
            _ => allowed.join(", "),
        };
        format!(
            "{kbps} kb/s is not available for {}. Choose {listed} kb/s.",
            self.label()
        )
    }
}

/// The result of one encode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EncodeOutcome {
    /// The number of samples clamped to the +/-1.0 range. WAV and Opus clamp no sample, so this is
    /// zero for those formats.
    pub clamped: usize,
}

/// The result of an encode that a caller can cancel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncodeResult {
    /// The stream completed and was published into place.
    Complete(EncodeOutcome),
    /// The caller cancelled before the publish. Nothing was published and no temporary file
    /// remains.
    Cancelled,
    /// A file appeared at the target while the stream was written. Nothing was published, the
    /// appeared file is untouched, and no temporary file remains. The publish never replaces a
    /// file (SRS section 8.3). A caller turns this result into a skip.
    OutputExists,
}

/// An error from encoding an output file.
///
/// The error always names the file and states the reason, so a caller can report both.
#[derive(Debug)]
pub struct EncodeError {
    path: PathBuf,
    reason: String,
}

impl EncodeError {
    fn new(path: &Path, reason: impl Into<String>) -> Self {
        Self {
            path: path.to_path_buf(),
            reason: reason.into(),
        }
    }

    /// The file that could not be encoded.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Why the file could not be encoded.
    pub fn reason(&self) -> &str {
        &self.reason
    }
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.path.display(), self.reason)
    }
}

impl std::error::Error for EncodeError {}

/// The reason an encoder failed. The caller adds the target path.
///
/// It stays internal: the public [`EncodeError`] carries the path and a rendered reason.
#[derive(Debug)]
enum EncodeFailure {
    /// The output file could not be written.
    Io(std::io::Error),
    /// The caller cancelled while the stream was being written.
    Cancelled,
    /// The encoder rejected the input or a parameter.
    Message(String),
}

impl fmt::Display for EncodeFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "{error}"),
            Self::Cancelled => f.write_str("the caller cancelled the encode"),
            Self::Message(reason) => f.write_str(reason),
        }
    }
}

impl From<std::io::Error> for EncodeFailure {
    fn from(error: std::io::Error) -> Self {
        // The cancellable writer reports a cancel as a broken pipe. `write_all` retries an
        // interrupted write, so the cancel must not use `ErrorKind::Interrupted`.
        if error.kind() == std::io::ErrorKind::BrokenPipe {
            Self::Cancelled
        } else {
            Self::Io(error)
        }
    }
}

impl From<String> for EncodeFailure {
    fn from(reason: String) -> Self {
        Self::Message(reason)
    }
}

/// One encoder's result, before the caller adds the target path.
type WriteResult = Result<EncodeOutcome, EncodeFailure>;

#[cfg(test)]
thread_local! {
    static PANIC_WRITER: std::cell::Cell<Option<OutputFormat>> =
        const { std::cell::Cell::new(None) };
}

/// Test-only fault injection for the last-net paths.
#[cfg(test)]
pub(crate) mod test_fault {
    use std::cell::Cell;
    use std::path::Path;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum Fault {
        WriteTag,
        WriteTagDisk,
        ReadBack,
        ReadBackDisk,
        Strip,
        SecondWrite,
    }

    thread_local! {
        static FAULT: Cell<Option<Fault>> = const { Cell::new(None) };
    }

    pub(crate) fn set(fault: Option<Fault>) {
        FAULT.with(|slot| slot.set(fault));
    }

    fn current() -> Option<Fault> {
        FAULT.with(Cell::get)
    }

    fn simulated(path: &Path, reason: &str, disk: bool) -> crate::tag_copy::TagError {
        crate::tag_copy::simulated_error(path, reason, disk)
    }

    pub(super) fn tag_write_error(path: &Path) -> Option<crate::tag_copy::TagError> {
        match current()? {
            Fault::WriteTag => Some(simulated(path, "simulated tag write failure", false)),
            Fault::WriteTagDisk => Some(simulated(path, "simulated disk write failure", true)),
            _ => None,
        }
    }

    pub(super) fn read_back_error(path: &Path) -> Option<crate::tag_copy::TagError> {
        match current()? {
            Fault::ReadBack | Fault::Strip | Fault::SecondWrite => {
                Some(simulated(path, "simulated tag read back failure", false))
            }
            Fault::ReadBackDisk => Some(simulated(path, "simulated disk read failure", true)),
            _ => None,
        }
    }

    pub(super) fn strip_error(path: &Path) -> Option<crate::tag_copy::TagError> {
        match current()? {
            Fault::Strip | Fault::SecondWrite => {
                Some(simulated(path, "simulated empty tag write failure", false))
            }
            _ => None,
        }
    }

    pub(super) fn second_write_error() -> Option<String> {
        match current()? {
            Fault::SecondWrite => Some("simulated second audio write failure".to_string()),
            _ => None,
        }
    }
}

/// Test seam: make the next writer call for `format` panic inside the writer.
#[cfg(test)]
pub(crate) fn panic_next_writer_for_test(format: OutputFormat) {
    PANIC_WRITER.with(|slot| slot.set(Some(format)));
}

#[cfg(test)]
pub(crate) fn maybe_panic_writer_for_test(format: OutputFormat) {
    let fire = PANIC_WRITER.with(|slot| {
        if slot.get() == Some(format) {
            slot.set(None);
            true
        } else {
            false
        }
    });
    if fire {
        panic!("simulated panic inside the {} writer", format.extension());
    }
}

/// The one sample rate the output formats are defined at. Every input is checked against it.
pub const INPUT_SAMPLE_RATE: u32 = 44_100;

/// A flag that is never set, for callers that pass no cancel flag.
static NEVER_CANCELLED: AtomicBool = AtomicBool::new(false);

/// Encode `source` to `target` in `format`, with `tags` and a cancel flag.
///
/// This is the one encode entry. A caller passes the tags of the source and its
/// cancel flag here. A caller with no tags passes `None` for `tags`. A caller
/// that cannot cancel passes `None` for `cancel`.
///
/// The input must hold at least one frame and one channel, must be at [`INPUT_SAMPLE_RATE`], and
/// must hold only finite samples. A rejected input returns an [`EncodeError`] before the output
/// directory is created or the temporary file exists, so it never touches the file system.
///
/// The encoder writes a temporary file in the target directory and publishes it at `target` only
/// when the stream is complete. The publish creates the target name exclusively. It never
/// replaces a file that appeared while the stream was written. Such a race returns
/// [`EncodeResult::OutputExists`] and leaves the appeared file untouched. An incomplete stream
/// never reaches `target`, and the temporary file is removed on any error or cancel. The tags
/// land in the temporary file, so `target` never appears without its tags.
///
/// `cancel` is checked while the stream is written. The FLAC writer checks
/// it on every bit write, so a long FLAC stream stops inside the encode and
/// not only after it. The flag is also checked after the audio, after the
/// tags, and once more before the publish. The publish is the
/// completion boundary. A cancel before it returns [`EncodeResult::Cancelled`]
/// with an empty list. It removes the temporary file and leaves `target`
/// untouched. A cancel after the publish is ignored, so a completed encode can
/// report success.
///
/// The returned list names each field that the output format cannot hold. A
/// field is never dropped in silence.
pub fn encode(
    source: &AudioBuffer,
    target: &Path,
    format: OutputFormat,
    tags: Option<&TagSet>,
    cancel: Option<&AtomicBool>,
) -> Result<(EncodeResult, Vec<String>), EncodeError> {
    encode_with_bitrate(source, target, format, None, tags, cancel)
}

/// Encode like [`encode`], with a bitrate choice for a lossy format.
///
/// `bitrate` with `None` selects the format's default: 320 kb/s for MP3 and Ogg Vorbis, and
/// 256 kb/s for Opus. FLAC and WAV refuse a choice. A lossy format refuses a choice that its
/// [`OutputFormat::allowed_bitrates`] does not list.
pub fn encode_with_bitrate(
    source: &AudioBuffer,
    target: &Path,
    format: OutputFormat,
    bitrate: Option<Bitrate>,
    tags: Option<&TagSet>,
    cancel: Option<&AtomicBool>,
) -> Result<(EncodeResult, Vec<String>), EncodeError> {
    encode_with_temporary_and_bitrate(source, target, format, bitrate, tags, cancel, None)
}

/// Encode like [`encode`], with a caller-chosen temporary path.
///
/// The pipeline records the temporary path in the job row before the encode
/// starts, so startup recovery after a crash removes exactly that file and
/// no other. `temporary_path_for` names the path the encoder itself would
/// choose. With `None` the temporary path stays encoder-chosen, as in
/// [`encode`].
pub fn encode_with_temporary(
    source: &AudioBuffer,
    target: &Path,
    format: OutputFormat,
    tags: Option<&TagSet>,
    cancel: Option<&AtomicBool>,
    temporary_override: Option<&Path>,
) -> Result<(EncodeResult, Vec<String>), EncodeError> {
    encode_with_temporary_and_bitrate(
        source,
        target,
        format,
        None,
        tags,
        cancel,
        temporary_override,
    )
}

/// Encode with a bitrate choice and a caller-chosen temporary path.
#[allow(clippy::too_many_arguments)]
pub fn encode_with_temporary_and_bitrate(
    source: &AudioBuffer,
    target: &Path,
    format: OutputFormat,
    bitrate: Option<Bitrate>,
    tags: Option<&TagSet>,
    cancel: Option<&AtomicBool>,
    temporary_override: Option<&Path>,
) -> Result<(EncodeResult, Vec<String>), EncodeError> {
    let cancel = cancel.unwrap_or(&NEVER_CANCELLED);
    let bitrate = format
        .resolve_bitrate(bitrate)
        .map_err(|reason| EncodeError::new(target, reason))?;
    encode_transaction(
        source,
        target,
        format,
        bitrate,
        tags,
        cancel,
        temporary_override,
    )
}

/// Encode one stream and, when given, its tags, in the one order that keeps the completion
/// boundary honest: write the audio, check `cancel`, write the tags, check `cancel` once more, then
/// publish. Every cancel or error before the publish removes the temporary file, so `target` is only
/// ever created by a finished encode. The returned list names the fields the target could not
/// hold.
fn encode_transaction(
    source: &AudioBuffer,
    target: &Path,
    format: OutputFormat,
    bitrate: Option<Bitrate>,
    tags: Option<&TagSet>,
    cancel: &AtomicBool,
    temporary_override: Option<&Path>,
) -> Result<(EncodeResult, Vec<String>), EncodeError> {
    match validate(source, cancel) {
        Ok(()) => {}
        Err(EncodeFailure::Cancelled) => return Ok((EncodeResult::Cancelled, Vec::new())),
        Err(EncodeFailure::Message(reason)) => {
            return Err(EncodeError::new(target, reason));
        }
        Err(EncodeFailure::Io(error)) => return Err(EncodeError::new(target, error.to_string())),
    }

    // A caller-supplied verbatim target loses its prefix here. Folder
    // creation and the publish then see one resolved plain path. The publish
    // re-adds the prefix for the rename itself.
    let normalized =
        normalize_target(target).map_err(|reason| EncodeError::new(target, reason.to_string()))?;
    let target = normalized.as_path();

    if let Some(parent) = target.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| {
                EncodeError::new(target, format!("create the output directory: {e}"))
            })?;
        }
    }

    if cancel.load(Ordering::Relaxed) {
        return Ok((EncodeResult::Cancelled, Vec::new()));
    }

    let temporary = match temporary_override {
        Some(path) => path.to_path_buf(),
        None => temporary_path_for(target),
    };
    let outcome = match write_stream(&temporary, source, format, bitrate, cancel) {
        Ok(outcome) => outcome,
        Err(EncodeFailure::Cancelled) => {
            let _ = fs::remove_file(&temporary);
            return Ok((EncodeResult::Cancelled, Vec::new()));
        }
        Err(reason) => {
            let _ = fs::remove_file(&temporary);
            return Err(EncodeError::new(target, reason.to_string()));
        }
    };

    if cancel.load(Ordering::Relaxed) {
        let _ = fs::remove_file(&temporary);
        return Ok((EncodeResult::Cancelled, Vec::new()));
    }

    let mut unsupported = Vec::new();
    if let Some(tags) = tags {
        let mut tag_failed = false;
        let write_result = {
            #[cfg(test)]
            if let Some(error) = test_fault::tag_write_error(&temporary) {
                Err(error)
            } else {
                crate::tag_copy::write_into(&temporary, format, tags)
            }
            #[cfg(not(test))]
            {
                crate::tag_copy::write_into(&temporary, format, tags)
            }
        };
        match write_result {
            Ok(()) => {
                // Read the tags back from the temporary file, so a value the writer dropped is
                // named in the returned list instead of lost in silence.
                let read_result = {
                    #[cfg(test)]
                    if let Some(error) = test_fault::read_back_error(&temporary) {
                        Err(error)
                    } else {
                        crate::tag_copy::read_written_tags(&temporary, format)
                    }
                    #[cfg(not(test))]
                    {
                        crate::tag_copy::read_written_tags(&temporary, format)
                    }
                };
                match read_result {
                    Ok(written) => {
                        unsupported = tags.unsupported_for(format);
                        for name in crate::tag_copy::write_losses(tags, &written) {
                            if !unsupported.contains(&name) {
                                unsupported.push(name);
                            }
                        }
                    }
                    Err(error) if error.is_disk_error() => {
                        let _ = fs::remove_file(&temporary);
                        return Err(EncodeError::new(
                            target,
                            format!("read the written tags: {error}"),
                        ));
                    }
                    Err(_) => {
                        // The whole tag read back as unreadable: remove it so the audio remains.
                        if let Err(error) =
                            strip_written_tags(&temporary, format, source, bitrate, cancel)
                        {
                            let _ = fs::remove_file(&temporary);
                            return Err(EncodeError::new(
                                target,
                                format!("remove the unreadable tags: {error}"),
                            ));
                        }
                        tag_failed = true;
                    }
                }
            }
            Err(error) if error.is_disk_error() => {
                let _ = fs::remove_file(&temporary);
                return Err(EncodeError::new(target, format!("write the tags: {error}")));
            }
            Err(_) => {
                // The whole tag failed in the library before it touched the audio file. Remove
                // any tag in case the format changed the file first.
                if let Err(error) = strip_written_tags(&temporary, format, source, bitrate, cancel)
                {
                    let _ = fs::remove_file(&temporary);
                    return Err(EncodeError::new(
                        target,
                        format!("remove the failed tags: {error}"),
                    ));
                }
                tag_failed = true;
            }
        }
        if tag_failed {
            unsupported = crate::tag_copy::source_field_names(tags);
        }
    }

    if cancel.load(Ordering::Relaxed) {
        let _ = fs::remove_file(&temporary);
        return Ok((EncodeResult::Cancelled, Vec::new()));
    }

    match publish(&temporary, target) {
        Ok(()) => Ok((EncodeResult::Complete(outcome), unsupported)),
        Err(PublishFailure::OutputExists) => {
            let _ = fs::remove_file(&temporary);
            Ok((EncodeResult::OutputExists, Vec::new()))
        }
        Err(PublishFailure::Io(error)) => {
            let _ = fs::remove_file(&temporary);
            Err(EncodeError::new(
                target,
                format!("rename the completed file into place: {error}"),
            ))
        }
    }
}

/// Remove the tag from a temporary file, or write the audio stream again when that fails. The
/// result is a file that carries the audio and no tag.
fn strip_written_tags(
    temporary: &Path,
    format: OutputFormat,
    source: &AudioBuffer,
    bitrate: Option<Bitrate>,
    cancel: &AtomicBool,
) -> Result<(), String> {
    let strip_result = {
        #[cfg(test)]
        if let Some(error) = test_fault::strip_error(temporary) {
            Err(error)
        } else {
            crate::tag_copy::write_into(temporary, format, &TagSet::default())
        }
        #[cfg(not(test))]
        {
            crate::tag_copy::write_into(temporary, format, &TagSet::default())
        }
    };
    match strip_result {
        Ok(()) => Ok(()),
        Err(error) if error.is_disk_error() => Err(error.to_string()),
        Err(_) => {
            #[cfg(test)]
            if let Some(reason) = test_fault::second_write_error() {
                return Err(reason);
            }
            match write_stream(temporary, source, format, bitrate, cancel) {
                Ok(_) | Err(EncodeFailure::Cancelled) => Ok(()),
                Err(reason) => Err(reason.to_string()),
            }
        }
    }
}

/// Check the input against the output contract, and return the reason for the first problem.
///
/// A non-finite sample means a failed numerical result upstream. It must not be written as
/// silence, so it is rejected instead of replaced. The scan covers the whole buffer, so it
/// checks the cancel flag per block.
fn validate(source: &AudioBuffer, cancel: &AtomicBool) -> Result<(), EncodeFailure> {
    let message = |text: String| EncodeFailure::Message(text);
    if source.frames() == 0 {
        return Err(message("the input holds no frames".to_string()));
    }
    if source.channel_count() == 0 {
        return Err(message("the input holds no channels".to_string()));
    }
    if source.sample_rate() != INPUT_SAMPLE_RATE {
        return Err(message(format!(
            "the input sample rate is {} Hz, not {INPUT_SAMPLE_RATE} Hz",
            source.sample_rate()
        )));
    }
    for (channel, plane) in source.channels().iter().enumerate() {
        for (frame, sample) in plane.iter().enumerate() {
            if frame.is_multiple_of(65_536) && cancel.load(Ordering::Relaxed) {
                return Err(EncodeFailure::Cancelled);
            }
            if !sample.is_finite() {
                return Err(message(format!(
                    "the input holds a non-finite sample at channel {channel} frame {frame}: {sample}"
                )));
            }
        }
    }
    Ok(())
}

/// Write one encoded stream to `path`, which must be a temporary file.
///
/// The stream is written through a [`CancellableWriter`], so a cancel is reported at every write
/// and at the final flush, before the caller renames the file into place.
fn write_stream(
    path: &Path,
    source: &AudioBuffer,
    format: OutputFormat,
    bitrate: Option<Bitrate>,
    cancel: &AtomicBool,
) -> WriteResult {
    let file = fs::File::create(path)?;
    let mut writer = BufWriter::new(CancellableWriter::new(file, cancel));
    let outcome = match format {
        OutputFormat::Flac => flac::write(&mut writer, source, cancel),
        OutputFormat::Wav => wav::write(&mut writer, source),
        OutputFormat::Mp3 => mp3::write(&mut writer, source, bitrate, cancel),
        OutputFormat::Vorbis => vorbis::write(&mut writer, source, bitrate, cancel),
        OutputFormat::Opus => opus::write(&mut writer, source, bitrate, cancel),
    }?;
    writer.flush()?;
    Ok(outcome)
}

/// A writer that reports a broken pipe once the caller cancels.
///
/// Every encoder writes through a `dyn Write`, so wrapping the file here checks the cancel flag at
/// each write and at the flush, without changing the writers.
struct CancellableWriter<'a, W: Write> {
    inner: W,
    cancel: &'a AtomicBool,
}

impl<'a, W: Write> CancellableWriter<'a, W> {
    fn new(inner: W, cancel: &'a AtomicBool) -> Self {
        Self { inner, cancel }
    }

    /// Return the cancellation error when the caller has set the flag.
    ///
    /// The kind is [`std::io::ErrorKind::BrokenPipe`], not `Interrupted`: `write_all` retries an
    /// interrupted write and would spin forever.
    fn check(&self) -> std::io::Result<()> {
        if self.cancel.load(Ordering::Relaxed) {
            Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "the caller cancelled the encode",
            ))
        } else {
            Ok(())
        }
    }
}

impl<W: Write> Write for CancellableWriter<'_, W> {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        self.check()?;
        self.inner.write(buffer)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.check()?;
        self.inner.flush()
    }
}

/// Seeking passes through for the FLAC header patch. The writes after a seek
/// still check the flag.
impl<W: Write + std::io::Seek> std::io::Seek for CancellableWriter<'_, W> {
    fn seek(&mut self, position: std::io::SeekFrom) -> std::io::Result<u64> {
        self.inner.seek(position)
    }
}

/// Why a publish failed.
#[derive(Debug)]
enum PublishFailure {
    /// A file already sits at the target. The publish must not replace it.
    OutputExists,
    /// The publish itself failed.
    Io(std::io::Error),
}

#[cfg(test)]
mod publish_tests {
    use super::*;

    #[test]
    fn publish_moves_the_temporary_file_to_a_fresh_target() {
        let dir = std::env::temp_dir().join(format!(
            "melomae-publish-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        fs::create_dir_all(&dir).expect("create the test folder");
        let temporary = dir.join(".out.flac.melomae-1-1.tmp");
        let target = dir.join("out.flac");
        fs::write(&temporary, b"finished").expect("write the temporary file");

        publish(&temporary, &target).expect("publish to a fresh target");

        assert_eq!(fs::read(&target).expect("read the target"), b"finished");
        assert!(
            !temporary.exists(),
            "the publish consumes the temporary name"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// Builds nested folders until the path is at least `wanted` characters long.
    fn deep_dir(base: &Path, wanted: usize) -> PathBuf {
        let mut dir = base.to_path_buf();
        let mut step = 0;
        while dir.to_string_lossy().len() < wanted {
            step += 1;
            dir.push(format!("segment-{step}-{}", "x".repeat(28)));
        }
        fs::create_dir_all(&dir).expect("create the deep folders");
        dir
    }

    #[cfg(windows)]
    #[test]
    fn the_verbatim_form_handles_unc_slashes_and_an_existing_prefix() {
        let text = |wide: &[u16]| String::from_utf16_lossy(wide);
        assert_eq!(
            text(&verbatim_wide(Path::new(r"\\server\share\out.flac"))),
            r"\\?\UNC\server\share\out.flac"
        );
        assert_eq!(
            text(&verbatim_wide(Path::new("//server/share/out.flac"))),
            r"\\?\UNC\server\share\out.flac"
        );
        assert_eq!(
            text(&verbatim_wide(Path::new(r"\\?\C:\music\out.flac"))),
            r"\\?\C:\music\out.flac"
        );
        assert_eq!(
            text(&verbatim_wide(Path::new("C:/music/out.flac"))),
            r"\\?\C:\music\out.flac"
        );
        let relative = verbatim_wide(Path::new("out.flac"));
        assert!(
            text(&relative).ends_with(r"\out.flac") && text(&relative).starts_with(r"\\?\"),
            "a relative path becomes absolute verbatim: {}",
            text(&relative)
        );
    }

    #[cfg(windows)]
    #[test]
    fn the_verbatim_form_resolves_dot_components() {
        let text = |wide: &[u16]| String::from_utf16_lossy(wide);
        assert_eq!(
            text(&verbatim_wide(Path::new(r"D:\music\..\out\a.flac"))),
            r"\\?\D:\out\a.flac"
        );
        assert_eq!(
            text(&verbatim_wide(Path::new(r"C:\music\.\sub\..\a.flac"))),
            r"\\?\C:\music\a.flac"
        );
        assert_eq!(
            text(&verbatim_wide(Path::new(r"C:\music\sub\..\..\a.flac"))),
            r"\\?\C:\a.flac"
        );
    }

    #[cfg(windows)]
    #[test]
    fn the_verbatim_form_matches_absolute_for_trailing_space_and_dot_names() {
        // Windows decides these spellings. A folder name with a trailing
        // space and a folder named `...` both stay as they are. The
        // verbatim form must keep what `std::path::absolute` keeps.
        let text = |wide: &[u16]| String::from_utf16_lossy(wide);
        for spelled in [
            r"C:\b\dir \x.flac",
            r"C:\b\...\x.flac",
            r"C:\b\realdir.\out.flac ",
        ] {
            let path = Path::new(spelled);
            let absolute = std::path::absolute(path)
                .expect("resolve the path")
                .to_string_lossy()
                .replace('/', "\\");
            let expected = format!(r"\\?\{}", absolute);
            assert_eq!(
                text(&verbatim_wide(path)),
                expected,
                "the verbatim form matches absolute for {spelled}"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn publish_through_a_dotdot_component() {
        let base = std::env::temp_dir().join(format!(
            "melomae-publish-dotdot-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        let out_dir = base.join("out");
        fs::create_dir_all(out_dir.join("deep")).expect("create the folders");
        let temporary = out_dir.join(".out.flac.melomae-1-1.tmp");
        fs::write(&temporary, b"finished").expect("write the temporary file");
        let target = out_dir.join("deep").join("..").join("out.flac");

        publish(&temporary, &target).expect("publish through a .. component");

        assert_eq!(
            fs::read(out_dir.join("out.flac")).expect("read the target"),
            b"finished"
        );
        assert!(
            !temporary.exists(),
            "the publish consumes the temporary name"
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(windows)]
    #[test]
    fn publish_through_a_dot_component() {
        let base = std::env::temp_dir().join(format!(
            "melomae-publish-dot-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        fs::create_dir_all(&base).expect("create the folder");
        let temporary = base.join(".out.flac.melomae-1-1.tmp");
        fs::write(&temporary, b"finished").expect("write the temporary file");
        let target = base.join(".").join("out.flac");

        publish(&temporary, &target).expect("publish through a . component");

        assert_eq!(
            fs::read(base.join("out.flac")).expect("read the target"),
            b"finished"
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(windows)]
    #[test]
    fn publish_with_trailing_dots_and_spaces_matches_the_standard_library() {
        let base = std::env::temp_dir().join(format!(
            "melomae-publish-trailing-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        let real_dir = base.join("realdir");
        fs::create_dir_all(&real_dir).expect("create the folder");
        // The standard library itself strips a trailing dot or space when
        // it opens the path. The publish must land in the same place.
        fs::write(base.join("realdir.").join("probe.txt"), b"probe")
            .expect("write through the dotted spelling");
        assert!(
            real_dir.join("probe.txt").is_file(),
            "the standard library reads the dotted spelling as the real folder"
        );

        let temporary = real_dir.join(".out.flac.melomae-1-1.tmp");
        fs::write(&temporary, b"finished").expect("write the temporary file");
        let target = base.join("realdir.").join("out.flac ");

        publish(&temporary, &target).expect("publish with trailing dot and space");

        assert_eq!(
            fs::read(real_dir.join("out.flac")).expect("read the target"),
            b"finished",
            "the file lands where the standard library reads it"
        );
        for entry in fs::read_dir(&base).expect("list the base folder") {
            let name = entry.expect("read the entry").file_name();
            let name = name.to_string_lossy();
            assert!(
                !name.ends_with('.') && !name.ends_with(' '),
                "no literal trailing-dot folder was created: {name}"
            );
        }
        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(windows)]
    #[test]
    fn publish_to_a_target_over_the_windows_path_limit() {
        let base = std::env::temp_dir().join(format!(
            "melomae-publish-long-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        let dir = deep_dir(&base, 320);
        let temporary = dir.join(".out.flac.melomae-1-1.tmp");
        let target = dir.join("out.flac");
        assert!(target.to_string_lossy().len() > 300, "the target is long");
        fs::write(&temporary, b"finished").expect("write the temporary file");

        publish(&temporary, &target).expect("publish over the classic path limit");

        assert_eq!(fs::read(&target).expect("read the target"), b"finished");
        assert!(
            !temporary.exists(),
            "the publish consumes the temporary name"
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(windows)]
    #[test]
    fn publish_when_only_the_temporary_name_is_over_the_limit() {
        let base = std::env::temp_dir().join(format!(
            "melomae-publish-longtemp-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        // The target path stays under 259 characters. The temporary name in
        // the same folder carries the encoder suffix and crosses the limit.
        let dir = deep_dir(&base, 235);
        let target = dir.join("out.flac");
        let temporary = dir.join(".out.flac.melomae-99999-1798660000000000000.tmp");
        assert!(
            target.to_string_lossy().len() < 259,
            "the target stays under the limit: {}",
            target.to_string_lossy().len()
        );
        assert!(
            temporary.to_string_lossy().len() > 259,
            "the temporary crosses the limit: {}",
            temporary.to_string_lossy().len()
        );
        fs::write(&temporary, b"finished").expect("write the temporary file");

        publish(&temporary, &target).expect("publish with a long temporary name");

        assert_eq!(fs::read(&target).expect("read the target"), b"finished");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn publish_refuses_a_target_that_sits_there() {
        let dir = std::env::temp_dir().join(format!(
            "melomae-publish-exists-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        fs::create_dir_all(&dir).expect("create the test folder");
        let temporary = dir.join(".out.flac.melomae-1-1.tmp");
        let target = dir.join("out.flac");
        fs::write(&temporary, b"finished").expect("write the temporary file");
        fs::write(&target, b"sitting").expect("write the sitting file");

        let refused = publish(&temporary, &target);
        assert!(matches!(refused, Err(PublishFailure::OutputExists)));
        assert_eq!(fs::read(&target).expect("read the target"), b"sitting");
        assert!(
            temporary.exists(),
            "a refused publish keeps the temporary file"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}

/// How the no-replace rename ended.
enum NoReplace {
    Done,
    Exists,
    Unsupported,
    Io(std::io::Error),
}

/// The encode target with any verbatim prefix removed and dots resolved.
///
/// Folder creation rejects a verbatim spelling (error 53 or 123), and the
/// verbatim form turns off dot resolution, so a caller-supplied `\\?\` target
/// becomes one plain absolute path here. The publish adds the prefix again
/// for the rename itself. A device path under `\\.\` is refused, because it
/// names a device and not a file Melomae may write.
fn normalize_target(target: &Path) -> Result<PathBuf, EncodeFailure> {
    #[cfg(windows)]
    {
        use std::ffi::OsString;
        use std::os::windows::ffi::{OsStrExt, OsStringExt};

        let wide: Vec<u16> = target.as_os_str().encode_wide().collect();
        let is_sep = |unit: u16| unit == '\\' as u16 || unit == '/' as u16;
        if wide.len() >= 4
            && is_sep(wide[0])
            && is_sep(wide[1])
            && wide[2] == '?' as u16
            && is_sep(wide[3])
        {
            let rest = &wide[4..];
            let is_unc = rest.len() >= 4
                && (rest[0] == 'U' as u16 || rest[0] == 'u' as u16)
                && (rest[1] == 'N' as u16 || rest[1] == 'n' as u16)
                && (rest[2] == 'C' as u16 || rest[2] == 'c' as u16)
                && is_sep(rest[3]);
            let plain: Vec<u16> = if is_unc {
                let mut owned = vec!['\\' as u16, '\\' as u16];
                owned.extend_from_slice(&rest[4..]);
                owned
            } else {
                rest.to_vec()
            };
            let plain_path = PathBuf::from(OsString::from_wide(&plain));
            return Ok(std::path::absolute(&plain_path)?);
        }
        if wide.len() >= 4
            && is_sep(wide[0])
            && is_sep(wide[1])
            && wide[2] == '.' as u16
            && is_sep(wide[3])
        {
            return Err(EncodeFailure::Message(
                "the target is a device path, not a file. Choose a regular output file."
                    .to_string(),
            ));
        }
    }
    Ok(target.to_path_buf())
}

/// The verbatim wide form of `path`, for a raw Win32 call.
///
/// A raw Win32 call refuses a path over the classic limit unless the
/// program carries the long-path manifest entry, and Melomae has none.
/// The verbatim form has no limit. It also turns off the normalization the
/// Win32 layer usually does, so the path is resolved first and the prefix
/// is added after. Resolution is `std::path::absolute`, which asks
/// Windows itself. Dot components resolve, and a folder name with a
/// trailing space or a folder named `...` keeps the spelling Windows
/// keeps. No segment rule of our own may second-guess that.
///
/// Forward slashes become backslashes. A drive path gains the `\\?\`
/// prefix. A UNC path `\\server\share` becomes `\\?\UNC\server\share`. A
/// path that already carries the verbatim prefix, and a device path under
/// `\\.\`, keeps its form untouched.
#[cfg(windows)]
fn verbatim_wide(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;

    let slash = '\\' as u16;
    let spelled: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .map(|unit| if unit == '/' as u16 { slash } else { unit })
        .collect();
    // Already verbatim (`\\?\...`) or a device path (`\\.\...`).
    if spelled.starts_with(&[slash, slash, '?' as u16])
        || spelled.starts_with(&[slash, slash, '.' as u16])
    {
        return spelled;
    }

    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let wide: Vec<u16> = absolute
        .as_os_str()
        .encode_wide()
        .map(|unit| if unit == '/' as u16 { slash } else { unit })
        .collect();

    let mut out = vec![slash, slash, '?' as u16, slash];
    if wide.starts_with(&[slash, slash]) {
        // UNC: `\\server\share` becomes `\\?\UNC\server\share`.
        out.extend_from_slice(&['U' as u16, 'N' as u16, 'C' as u16, slash]);
        out.extend_from_slice(&wide[2..]);
    } else {
        out.extend_from_slice(&wide);
    }
    out
}

/// Rename `temporary` to `target` in one step, without replacing.
///
/// Windows: `MoveFileExW` with no flags. Without `MOVEFILE_REPLACE_EXISTING`
/// the call fails when the destination exists. It works on FAT and exFAT.
/// A destination error of `ERROR_FILE_EXISTS` or `ERROR_ALREADY_EXISTS`
/// means the target sits there. `ERROR_NOT_SUPPORTED` means the file
/// system does not know the call, so the caller falls back. Both paths go
/// in the verbatim form of [`verbatim_wide`].
#[cfg(windows)]
fn rename_no_replace(temporary: &Path, target: &Path) -> NoReplace {
    extern "system" {
        fn MoveFileExW(existing: *const u16, new_file: *const u16, flags: u32) -> i32;
        fn GetLastError() -> u32;
    }

    let mut from = verbatim_wide(temporary);
    from.push(0);
    let mut to = verbatim_wide(target);
    to.push(0);
    let moved = unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) };
    if moved != 0 {
        return NoReplace::Done;
    }
    match unsafe { GetLastError() } {
        80 | 183 => NoReplace::Exists,
        50 => NoReplace::Unsupported,
        _ => NoReplace::Io(std::io::Error::last_os_error()),
    }
}

/// Linux: `renameat2` with `RENAME_NOREPLACE`. The call fails with
/// `EEXIST` (17) when the destination exists, and with `ENOTEMPTY` (39)
/// when a directory sits there, so both mean the target exists. `ENOSYS`,
/// `EINVAL`, and `EOPNOTSUPP` mean the kernel or file system does not know
/// the flag, so the caller falls back.
#[cfg(target_os = "linux")]
fn rename_no_replace(temporary: &Path, target: &Path) -> NoReplace {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    extern "C" {
        fn renameat2(
            old_dirfd: i32,
            old_path: *const std::ffi::c_char,
            new_dirfd: i32,
            new_path: *const std::ffi::c_char,
            flags: u32,
        ) -> i32;
    }

    const AT_FDCWD: i32 = -100;
    const RENAME_NOREPLACE: u32 = 1;
    let from = match CString::new(temporary.as_os_str().as_bytes()) {
        Ok(value) => value,
        Err(_) => return NoReplace::Unsupported,
    };
    let to = match CString::new(target.as_os_str().as_bytes()) {
        Ok(value) => value,
        Err(_) => return NoReplace::Unsupported,
    };
    let moved = unsafe {
        renameat2(
            AT_FDCWD,
            from.as_ptr(),
            AT_FDCWD,
            to.as_ptr(),
            RENAME_NOREPLACE,
        )
    };
    if moved == 0 {
        return NoReplace::Done;
    }
    let error = std::io::Error::last_os_error();
    match error.raw_os_error() {
        Some(17 | 39) => NoReplace::Exists,
        Some(38 | 22 | 95) => NoReplace::Unsupported,
        _ => NoReplace::Io(error),
    }
}

/// Other systems have no no-replace rename. The caller falls back.
#[cfg(not(any(windows, target_os = "linux")))]
fn rename_no_replace(_temporary: &Path, _target: &Path) -> NoReplace {
    NoReplace::Unsupported
}

/// Publish the completed temporary file at `target` without ever replacing a file.
///
/// A plain rename replaces an existing file on both platforms. A file that
/// appears while the stream is written would then lose its bytes, which
/// breaks SRS section 8.3. The publish therefore renames without replace
/// (see [`rename_no_replace`]). Only a file system that does not know that
/// call falls back to a hard link at the target. The link fails when the
/// target exists. On success the temporary name is removed. A file system
/// without hard links falls back further to a checked rename. The check
/// and the rename are two steps there, so a file that appears in between
/// can still lose. The small window stays, named here. That fallback only
/// runs when the hard link fails for a reason other than an existing
/// target.
fn publish(temporary: &Path, target: &Path) -> Result<(), PublishFailure> {
    match rename_no_replace(temporary, target) {
        NoReplace::Done => Ok(()),
        NoReplace::Exists => Err(PublishFailure::OutputExists),
        NoReplace::Io(error) => Err(PublishFailure::Io(error)),
        NoReplace::Unsupported => match fs::hard_link(temporary, target) {
            Ok(()) => {
                let _ = fs::remove_file(temporary);
                Ok(())
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                Err(PublishFailure::OutputExists)
            }
            Err(_) => {
                if target.symlink_metadata().is_ok() {
                    return Err(PublishFailure::OutputExists);
                }
                fs::rename(temporary, target).map_err(PublishFailure::Io)
            }
        },
    }
}

/// A hidden temporary path in the target's directory, so the publish stays on one file system.
///
/// The pipeline records this path in the job row before the encode starts,
/// so startup recovery removes exactly this file after a crash.
pub fn temporary_path_for(target: &Path) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let name = target
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("output");
    target.with_file_name(format!(
        ".{name}.melomae-{}-{stamp}.tmp",
        std::process::id()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_output_format_reports_its_extension_and_clamping() {
        assert_eq!(OutputFormat::Flac.extension(), "flac");
        assert_eq!(OutputFormat::Wav.extension(), "wav");
        assert_eq!(OutputFormat::Opus.extension(), "opus");
        assert!(OutputFormat::Flac.is_integer());
        assert!(!OutputFormat::Wav.is_integer());
        assert!(!OutputFormat::Opus.is_integer());
    }

    #[test]
    fn the_temporary_path_is_a_hidden_sibling_of_the_target() {
        let temporary = temporary_path_for(Path::new("/music/out/restored.flac"));
        assert_eq!(temporary.parent(), Some(Path::new("/music/out")));
        let name = temporary.file_name().unwrap().to_str().unwrap();
        assert!(name.starts_with(".restored.flac"), "{name}");
        assert!(name.ends_with(".tmp"), "{name}");
    }

    #[test]
    fn the_input_check_rejects_empty_wrong_rate_and_non_finite_inputs() {
        let never = AtomicBool::new(false);
        let nan = AudioBuffer::new(44_100, vec![vec![0.0, f32::NAN, 0.0]]);
        let reason = validate(&nan, &never).expect_err("a NaN sample must be rejected");
        let EncodeFailure::Message(reason) = reason else {
            panic!("a NaN sample is a message failure, got {reason:?}");
        };
        assert!(reason.contains("channel 0 frame 1"), "{reason}");

        assert!(validate(&AudioBuffer::new(44_100, vec![Vec::new()]), &never).is_err());
        assert!(validate(&AudioBuffer::new(0, vec![vec![0.0]]), &never).is_err());
        assert!(validate(&AudioBuffer::new(48_000, vec![vec![0.0]]), &never).is_err());
        assert!(validate(&AudioBuffer::new(44_100, vec![vec![0.0; 4]]), &never).is_ok());

        let cancelled = validate(
            &AudioBuffer::new(44_100, vec![vec![0.0; 4]]),
            &AtomicBool::new(true),
        )
        .expect_err("a set flag cancels the scan");
        assert!(matches!(cancelled, EncodeFailure::Cancelled));
    }
}
