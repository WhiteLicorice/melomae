// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
//! The `restore` subcommand.
//!
//! It chains the four core stages (task 07 scope 1): decode to 44.1 kHz float audio
//! (task 03), choose the chunk from the free memory (task 05), run Apollo through ONNX
//! Runtime (task 04), and encode the result (task 06). It reports one progress line per
//! chunk on stderr (scope 2), and it turns a cancel into exit code 130 (scope 3) without
//! writing an output file (scope 4).
//!
//! The Apollo model and the ONNX Runtime library are caller-given. Each defaults to a
//! file beside the executable and can be overridden with `--model` and `--onnxruntime`.
//! The app's own resource wiring is tasks 17, 27, and 28.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use clap::{Args, ValueEnum};
use melomae_core::decode::{decode_file_with_sha256_cancel, AudioBuffer};
use melomae_core::encode::{encode_with_bitrate, EncodeResult, OutputFormat as EncodeFormat};
use melomae_core::inference::chunk_budget::{
    choose_chunk_for_machine, choose_gpu_chunk, host_available_bytes, FileShape, MAX_CHUNK_SECONDS,
    MIN_CHUNK_SECONDS,
};
use melomae_core::inference::resume::{
    cli_resume_path, current_threads, describe_choice, reusable_sizes, sweep_stale_cli_files,
    ResumeRequest,
};
use melomae_core::inference::{
    check_system_runtime, chunk_choice, chunk_override_error, restore_on_device_with_resume,
    vram_bytes, BackendOpener, Device as CoreDevice, Fallback, InferenceError, OnnxOpener,
    RestoreOutcome, RestoreProgress, RestoreSettings, CHUNK_PAD_SECONDS, OVERLAP_SECONDS,
    SAMPLE_RATE, VC_REDIST_URL,
};
use melomae_core::tag_copy::{read_tags, TagErrorKind, TagSet};

/// The output format of a restore (SRS §7).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Format {
    /// FLAC, 24-bit, 44.1 kHz. This is the default.
    Flac,
    /// WAV, 32-bit float, 44.1 kHz.
    Wav,
    /// MP3, 44.1 kHz constant bitrate.
    Mp3,
    /// Ogg Vorbis, 44.1 kHz variable bitrate.
    #[value(alias = "vorbis")]
    Ogg,
    /// Opus in Ogg, 48 kHz variable bitrate.
    Opus,
}

impl Format {
    /// The core output format.
    fn as_encode(self) -> EncodeFormat {
        match self {
            Self::Flac => EncodeFormat::Flac,
            Self::Wav => EncodeFormat::Wav,
            Self::Mp3 => EncodeFormat::Mp3,
            Self::Ogg => EncodeFormat::Vorbis,
            Self::Opus => EncodeFormat::Opus,
        }
    }

    /// The lower-case name for a message.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Flac => "flac",
            Self::Wav => "wav",
            Self::Mp3 => "mp3",
            Self::Ogg => "ogg",
            Self::Opus => "opus",
        }
    }
}

/// The bitrate choice of a lossy output (SRS §7).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum BitrateChoice {
    /// 128 kb/s (about 128 kb/s for variable-bitrate Ogg Vorbis).
    #[value(name = "128")]
    Kbps128,
    /// 192 kb/s (about 192 kb/s for variable-bitrate Ogg Vorbis).
    #[value(name = "192")]
    Kbps192,
    /// 256 kb/s (about 256 kb/s for variable-bitrate Ogg Vorbis).
    #[value(name = "256")]
    Kbps256,
    /// 320 kb/s (about 320 kb/s for variable-bitrate Ogg Vorbis).
    #[value(name = "320")]
    Kbps320,
    /// 500 kb/s. Ogg Vorbis only, about 500 kb/s.
    #[value(name = "500")]
    Kbps500,
}

impl BitrateChoice {
    /// The core bitrate choice.
    pub(crate) fn as_core(self) -> melomae_core::encode::Bitrate {
        match self {
            Self::Kbps128 => melomae_core::encode::Bitrate::Kbps128,
            Self::Kbps192 => melomae_core::encode::Bitrate::Kbps192,
            Self::Kbps256 => melomae_core::encode::Bitrate::Kbps256,
            Self::Kbps320 => melomae_core::encode::Bitrate::Kbps320,
            Self::Kbps500 => melomae_core::encode::Bitrate::Kbps500,
        }
    }
}

/// The execution device (SRS §6.9).
///
/// `auto` chooses the GPU when a GPU execution provider can start, and the CPU otherwise. `gpu`
/// requests the GPU and falls back to the CPU, with a message, when the GPU path fails to start
/// or runs out of memory (SRS §6.3). `cpu` never opens the GPU.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Device {
    /// Choose the device automatically.
    Auto,
    /// Run on the CPU.
    Cpu,
    /// Run on the GPU, or fall back to the CPU.
    Gpu,
}

impl Device {
    /// The lower-case name for a message.
    fn label(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Cpu => "cpu",
            Self::Gpu => "gpu",
        }
    }

    /// The core device value.
    fn as_core(self) -> CoreDevice {
        match self {
            Self::Auto => CoreDevice::Auto,
            Self::Cpu => CoreDevice::Cpu,
            Self::Gpu => CoreDevice::Gpu,
        }
    }
}

/// The `restore` subcommand arguments.
#[derive(Debug, Args)]
pub struct RestoreArgs {
    /// The input audio file.
    pub input: PathBuf,
    /// The output file.
    pub output: PathBuf,
    /// The output format.
    #[arg(long, value_enum, default_value = "flac")]
    pub format: Format,
    /// The bitrate in kb/s for MP3, Ogg Vorbis, or Opus. Defaults to 320 for MP3 and Ogg, and to
    /// 256 for Opus. Ogg Vorbis is variable bitrate, so its choices are about 128, 192, 256, 320,
    /// or 500 kb/s.
    #[arg(long, value_enum, value_name = "KBPS")]
    pub bitrate: Option<BitrateChoice>,
    /// The execution device.
    #[arg(long, value_enum, default_value = "auto")]
    pub device: Device,
    /// The chunk duration in seconds. Overrides the memory-driven choice, so a
    /// measurement or a test can fix the chunk settings. The app always lets the
    /// chooser decide (SRS §6.4).
    #[arg(long, value_name = "SECONDS", value_parser = parse_chunk_seconds)]
    pub chunk_seconds: Option<f64>,
    /// The Apollo ONNX model. Defaults to `apollo.onnx` beside the executable.
    #[arg(long, value_name = "PATH")]
    pub model: Option<PathBuf>,
    /// The ONNX Runtime shared library. Defaults to `onnxruntime.dll` on Windows or
    /// `libonnxruntime.so` on Linux, beside the executable.
    #[arg(long, value_name = "PATH")]
    pub onnxruntime: Option<PathBuf>,
}

impl RestoreArgs {
    /// Resolve the bitrate choice for the output format.
    ///
    /// `None` selects the format default: 320 kb/s for MP3 and Ogg Vorbis, and 256 kb/s for Opus.
    /// FLAC and WAV refuse a choice. MP3 and Opus refuse 500 kb/s with a clear text.
    pub(crate) fn resolve_bitrate(&self) -> Result<Option<melomae_core::encode::Bitrate>, String> {
        self.format
            .as_encode()
            .resolve_bitrate(self.bitrate.map(BitrateChoice::as_core))
    }
}

/// The one cancel flag of the process. The ctrl-c handler sets it, and the engine stops
/// within one chunk when it is set (SRS §6.6).
static CANCELLED: AtomicBool = AtomicBool::new(false);

/// Parse a `--chunk-seconds` value for clap.
///
/// The parser rejects a value outside the chunk limits. The run stops with a
/// usage error before it reads an input or loads the model.
fn parse_chunk_seconds(value: &str) -> Result<f64, String> {
    let seconds: f64 = value.parse().map_err(|_| {
        format!(
            "must be a number between {MIN_CHUNK_SECONDS} and {MAX_CHUNK_SECONDS} \
             seconds, got {value}"
        )
    })?;
    match chunk_override_error(seconds) {
        Some(error) => Err(error),
        None => Ok(seconds),
    }
}

/// The Apollo model name beside the executable.
const DEFAULT_MODEL_NAME: &str = "apollo.onnx";

/// The ONNX Runtime library name beside the executable.
#[cfg(windows)]
const DEFAULT_RUNTIME_NAME: &str = "onnxruntime.dll";

/// The ONNX Runtime library name beside the executable.
#[cfg(not(windows))]
const DEFAULT_RUNTIME_NAME: &str = "libonnxruntime.so";

/// Run the `restore` subcommand and turn the result into the process exit code.
pub fn run(args: RestoreArgs) -> ExitCode {
    match execute(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failure::Cancelled) => ExitCode::from(130),
        Err(Failure::Message(message)) => {
            eprintln!("melomae-cli: {message}");
            ExitCode::from(1)
        }
    }
}

/// Why a restore did not finish.
enum Failure {
    /// The caller cancelled the run. The process exits 130.
    Cancelled,
    /// The run failed, with a message that names the reason.
    Message(String),
}

/// Run one restore from the parsed arguments.
fn execute(args: &RestoreArgs) -> Result<(), Failure> {
    // Install the handler first, so a cancel is honored during the decode and the model load too.
    install_cancel_handler().map_err(Failure::Message)?;

    // Reject a bitrate the format does not take before any input is read or the model is loaded.
    let bitrate = args.resolve_bitrate().map_err(Failure::Message)?;

    // Reject an output the CLI must not write before any input is read or model is loaded.
    preflight_output(&args.input, &args.output).map_err(Failure::Message)?;

    // Sweep stale CLI resume files first. A killed run leaves its file behind, and
    // the next start of any CLI command removes files older than seven days.
    let resume_dir = cli_resume_directory();
    sweep_stale_cli_files(&resume_dir);

    let model = resolve(
        args.model.as_deref(),
        DEFAULT_MODEL_NAME,
        "--model",
        "the Apollo model",
    )
    .map_err(Failure::Message)?;
    let runtime = resolve(
        args.onnxruntime.as_deref(),
        DEFAULT_RUNTIME_NAME,
        "--onnxruntime",
        "the ONNX Runtime library",
    )
    .map_err(Failure::Message)?;

    // The Microsoft Visual C++ runtime check runs before any input is decoded,
    // so a missing or old runtime reports the cause and its address at once.
    ensure_system_runtime().map_err(Failure::Message)?;

    // Decode first, so a bad input reports before the model is loaded. The decode
    // also hashes the input file, and the hash keys the resume file (ticket 71).
    let (audio, input_hash) = decode_file_with_sha256_cancel(&args.input, &CANCELLED)
        .map_err(|error| stage_error(error.into_parts().0.to_string()))?;
    check_cancelled()?;

    // Read the source tags before the model runs. A source whose tags cannot be
    // read fails here. It must not give an untagged output after a full restore.
    let tags = source_tags(&args.input).map_err(stage_error)?;
    check_cancelled()?;

    let shape = FileShape {
        frames: audio.frames() as u64,
        channels: audio.channel_count() as u64,
    };
    eprintln!(
        "melomae-cli: {} -> {} (format {}, device {})",
        args.input.display(),
        args.output.display(),
        args.format.label(),
        args.device.label()
    );

    // The chunk depends on the device that runs, because a GPU run sizes from the VRAM (task 08
    // scope 5) and a CPU run sizes from the free system memory (task 05). The chooser prints its
    // numbers when a device is opened, and a fallback chooses the CPU numbers for its own run.
    let opener = OnnxOpener::new(runtime, model);
    let resume_request = ResumeRequest {
        file: cli_resume_path(&resume_dir, &args.input, &args.output, &input_hash),
        input_sha256: input_hash,
        parts: opener.resume_parts(),
        threads: current_threads(),
        sample_rate: audio.sample_rate(),
        channels: audio.channels().len() as u32,
        frames: audio
            .channels()
            .iter()
            .map(|channel| channel.len() as u64)
            .collect(),
        app_version: melomae_core::VERSION.to_string(),
    };
    let settings_for = |device: CoreDevice| -> Result<RestoreSettings, InferenceError> {
        let choice = chunk_choice(args.chunk_seconds, || match device {
            CoreDevice::Gpu => choose_gpu_chunk(
                vram_bytes(opener.cuda_folder()),
                host_available_bytes(),
                shape,
            ),
            _ => choose_chunk_for_machine(shape),
        })?;
        let mut settings = RestoreSettings {
            chunk_seconds: Some(choice.seconds()),
            overlap_seconds: OVERLAP_SECONDS,
            chunk_pad_seconds: CHUNK_PAD_SECONDS,
        };
        let mut budget_line: Option<String> = None;
        // A recorded chunk stands when it still fits (ticket 71 scope 4). A fixed
        // chunk skips the reuse, and the header match decides at store open.
        if args.chunk_seconds.is_none() {
            let fresh = settings.chunk_sizes()?.expect("the choice chunks");
            if let Some(recorded) = reusable_sizes(&resume_request, device, fresh, &choice) {
                if recorded != fresh {
                    settings.chunk_seconds = Some(recorded.chunk as f64 / f64::from(SAMPLE_RATE));
                    budget_line = Some(describe_choice(shape, device, choice, recorded));
                }
            }
        }
        let budget_line = budget_line.unwrap_or_else(|| choice.describe(shape, device));
        eprintln!("melomae-cli: chunk budget: {budget_line}");
        Ok(settings)
    };

    let channels = audio.channel_count();
    // The fallback resets this clock. The CPU run then starts its chunk count and its
    // elapsed basis again, so the caller can show a fresh ETA for the CPU run.
    let started = std::cell::Cell::new(Instant::now());
    let mut progress = |report: RestoreProgress| {
        // One line per temporal chunk. The channels run one after the other, so the chunk is
        // reported when its last channel starts.
        if report.channel + 1 == channels {
            eprintln!(
                "chunk {}/{} elapsed {:.1}s",
                report.chunk + 1,
                report.chunks,
                started.get().elapsed().as_secs_f64()
            );
        }
    };
    // SRS §6.3: tell the user when the GPU path is abandoned. This runs before the CPU run, so
    // the message precedes the CPU progress lines.
    let mut on_fallback = |fallback: &Fallback| {
        started.set(Instant::now());
        eprintln!(
            "melomae-cli: GPU restore failed: {}; falling back to the CPU",
            fallback.reason
        );
    };

    let report = restore_on_device_with_resume(
        &opener,
        args.device.as_core(),
        audio.channels(),
        &settings_for,
        &mut progress,
        &mut on_fallback,
        &CANCELLED,
        Some(&resume_request),
    );
    // The restore call returned, so the job is over for the CLI. A kill inside the
    // restore never reaches this line, and the next start resumes from the file.
    let _ = std::fs::remove_file(&resume_request.file);
    let report = report.map_err(inference_failure)?;
    check_cancelled()?;

    eprintln!("melomae-cli: ran on device {}", report.device.label());

    // A cancel writes no output file. The encoder only runs on a complete restore, and it is
    // cancel-aware, so a cancel during the encode leaves no target and no temporary file either.
    let restored = match report.outcome {
        RestoreOutcome::Cancelled => return Err(Failure::Cancelled),
        RestoreOutcome::Complete(restored) => AudioBuffer::new(audio.sample_rate(), restored),
    };

    let (result, unsupported) = encode_with_bitrate(
        &restored,
        &args.output,
        args.format.as_encode(),
        bitrate,
        Some(&tags),
        Some(&CANCELLED),
    )
    .map_err(|error| Failure::Message(error.to_string()))?;
    match result {
        EncodeResult::Cancelled => Err(Failure::Cancelled),
        EncodeResult::OutputExists => Err(Failure::Message(format!(
            "the output appeared while the restore ran: `{}`. Melomae never replaces a file.",
            args.output.display()
        ))),
        EncodeResult::Complete(outcome) => {
            // SRS §5.5: name each field that the output format cannot hold.
            for field in &unsupported {
                eprintln!(
                    "melomae-cli: the {} output cannot hold the tag field {field}",
                    args.format.label()
                );
            }
            // SRS §7.4: report how many samples the integer format clamped.
            if args.format.as_encode().is_integer() && outcome.clamped > 0 {
                eprintln!("melomae-cli: clamped {} samples", outcome.clamped);
            }
            Ok(())
        }
    }
}

/// Fail the run when the caller has cancelled it.
fn check_cancelled() -> Result<(), Failure> {
    if CANCELLED.load(Ordering::SeqCst) {
        Err(Failure::Cancelled)
    } else {
        Ok(())
    }
}

/// The command line text for a missing or old Microsoft Visual C++ runtime.
fn system_runtime_message() -> String {
    format!(
        "the Microsoft Visual C++ runtime is missing or too old. \
         Install it from Microsoft: {VC_REDIST_URL}"
    )
}

/// Refuse the restore before decode when the Microsoft Visual C++ runtime is
/// missing or too old.
fn ensure_system_runtime() -> Result<(), String> {
    let check = check_system_runtime();
    if check.is_present() {
        return Ok(());
    }
    Err(system_runtime_message())
}

/// Turn a restore failure into the plain command line failure. A missing or
/// old Microsoft Visual C++ runtime names the cause and its address, also
/// when it sits inside a both-failed error from a GPU fallback.
fn inference_failure(error: InferenceError) -> Failure {
    if error.is_system_runtime_missing() {
        Failure::Message(system_runtime_message())
    } else {
        Failure::Message(error.to_string())
    }
}

/// Turn a stage error into a failure: a cancel that landed during the stage is a cancel, not an
/// error, even when the stage reported it as one.
fn stage_error(message: String) -> Failure {
    if CANCELLED.load(Ordering::SeqCst) {
        Failure::Cancelled
    } else {
        Failure::Message(message)
    }
}

/// The tags of the source file.
///
/// The core reader tries the type from the content of the file first.
/// It tries the type from the name of the file second. A container with no
/// reader in this stack, such as WebM, gives an empty set and one stderr line.
/// A source whose tags cannot be read gives an empty set whose one note names
/// every tag as lost; the restore still runs. A disk error fails the run.
fn source_tags(input: &Path) -> Result<TagSet, String> {
    match read_tags(input) {
        Ok(tags) => Ok(tags),
        Err(error) if error.kind() == TagErrorKind::NoReader => {
            eprintln!(
                "melomae-cli: the tags of {} were not copied, because Melomae cannot read \
                 tags from this kind of file",
                input.display()
            );
            Ok(TagSet::default())
        }
        Err(error) if error.is_disk_error() => Err(format!("read the tags: {error}")),
        Err(_) => Ok(TagSet::unreadable()),
    }
}

/// Reject an output the CLI must not write, before any input is read or model is loaded.
///
/// The output must not resolve to the input, must not already exist, and its parent must be an
/// existing directory. Melomae never replaces a file and never creates the output folder here; the
/// app's skip-or-replace policy is task 17's (SRS §8).
fn preflight_output(input: &Path, output: &Path) -> Result<(), String> {
    if resolves_to_the_input(input, output) {
        return Err(format!(
            "the output is the input: `{}`. Melomae never replaces a file.",
            output.display()
        ));
    }
    if output.exists() {
        return Err(format!(
            "the output already exists: `{}`. Melomae never replaces a file.",
            output.display()
        ));
    }
    let parent = output.parent().unwrap_or_else(|| Path::new(""));
    if !parent.as_os_str().is_empty() {
        let check = melomae_core::output_folder::check_output_folder(parent);
        if !check.ok {
            return Err(output_folder_message(parent, &check));
        }
    }
    Ok(())
}

/// The refusal sentence for one failed output folder check. The
/// system text follows the sentence when it says more than it. The
/// shared action sentence ends the refusal.
fn output_folder_message(
    parent: &Path,
    check: &melomae_core::output_folder::OutputFolderCheck,
) -> String {
    use melomae_core::output_folder::{folder_check_action, OutputFolderReason};
    let sentence = match check.reason {
        Some(OutputFolderReason::Missing) => {
            format!("the output directory does not exist: {}.", parent.display())
        }
        Some(OutputFolderReason::NotAFolder) => {
            format!(
                "the output directory {} is a file, not a folder.",
                parent.display()
            )
        }
        Some(OutputFolderReason::NoWriteAccess) => {
            format!(
                "Melomae cannot write in the output directory {}.",
                parent.display()
            )
        }
        Some(OutputFolderReason::DriveMissing) => {
            format!("the output drive for {} does not exist.", parent.display())
        }
        Some(OutputFolderReason::DiskFull) => {
            format!("the disk holding {} is full.", parent.display())
        }
        Some(OutputFolderReason::CleanupFailed) => {
            format!(
                "Melomae could not remove its test file {} from the output directory {}.",
                check.probe_name,
                parent.display()
            )
        }
        None => format!(
            "the output directory {} is not usable. Pick a different folder.",
            parent.display()
        ),
    };
    let system = if check.system_text.is_empty() || check.system_text == sentence {
        String::new()
    } else {
        format!(" {}", check.system_text)
    };
    let action = folder_check_action(check.reason, false);
    if action.is_empty() {
        format!("{sentence}{system}")
    } else {
        format!("{sentence}{system} {action}")
    }
}

/// Whether `output` resolves to the same file as `input`.
///
/// The file identity is compared first (a volume and file id on Windows, a device and inode on
/// Linux), then the canonical parent plus file name, case-insensitively on Windows. The second
/// comparison also covers an output path that does not exist yet.
fn resolves_to_the_input(input: &Path, output: &Path) -> bool {
    if let Ok(true) = same_file::is_same_file(input, output) {
        return true;
    }
    match (comparable_path(input), comparable_path(output)) {
        (Some(input), Some(output)) => input == output,
        _ => false,
    }
}

/// The canonical parent directory plus file name, lower-cased on Windows when
/// the name is valid Unicode. An invalid name keeps its exact bytes.
fn comparable_path(path: &Path) -> Option<(std::ffi::OsString, std::ffi::OsString)> {
    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let parent = parent.canonicalize().ok()?;
    let name = path.file_name()?;
    Some((os_compare_key(parent.as_os_str()), os_compare_key(name)))
}

/// One compare key for a path part. On Windows each valid character lowers and
/// each invalid wide unit stays as it stands, so case variants of one invalid
/// name compare equal and a different invalid unit stays distinct.
#[cfg(windows)]
fn os_compare_key(part: &std::ffi::OsStr) -> std::ffi::OsString {
    fold_wide_case(part)
}

/// One compare key for a path part. Other file systems here read names exactly.
#[cfg(not(windows))]
fn os_compare_key(part: &std::ffi::OsStr) -> std::ffi::OsString {
    part.to_os_string()
}

/// Lower each valid character in the wide form of `part` and keep each invalid
/// wide unit unchanged. A valid surrogate pair lowers as one character.
#[cfg(windows)]
fn fold_wide_case(part: &std::ffi::OsStr) -> std::ffi::OsString {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};

    let units: Vec<u16> = part.encode_wide().collect();
    let mut folded: Vec<u16> = Vec::with_capacity(units.len());
    let mut index = 0;
    while index < units.len() {
        let unit = units[index];
        let scalar = if (0xD800..0xDC00).contains(&unit) {
            let low = units.get(index + 1).copied().unwrap_or(0);
            if (0xDC00..0xE000).contains(&low) {
                Some(0x1_0000 + (((unit - 0xD800) as u32) << 10) + u32::from(low - 0xDC00))
            } else {
                None
            }
        } else if (0xDC00..0xE000).contains(&unit) {
            None
        } else {
            Some(u32::from(unit))
        };
        match scalar.and_then(char::from_u32) {
            Some(character) => {
                let width = if index < units.len() && (0xD800..0xDC00).contains(&unit) {
                    2
                } else {
                    1
                };
                for lowered in character.to_lowercase() {
                    let mut buffer = [0u16; 2];
                    folded.extend(lowered.encode_utf16(&mut buffer).iter().copied());
                }
                index += width.max(1);
            }
            None => {
                folded.push(unit);
                index += 1;
            }
        }
    }
    std::ffi::OsString::from_wide(&folded)
}

/// Install the process cancel handler once.
///
/// The handler sets [`CANCELLED`]. `ctrlc` handles `CTRL_BREAK_EVENT` on Windows: its
/// handler ignores the console control-event code (`ctrlc-3.5.2/src/platform/windows/
/// mod.rs:30`), and `ctrlc` documents that `Ctrl+C` maps to `CTRL_C_EVENT` or
/// `CTRL_BREAK_EVENT` (`src/lib.rs:18`).
fn install_cancel_handler() -> Result<(), String> {
    ctrlc::set_handler(|| CANCELLED.store(true, Ordering::SeqCst))
        .map_err(|error| format!("install the cancel handler: {error}"))
}

/// Resolve a caller-given path, or a default name beside the executable.
fn resolve(
    explicit: Option<&Path>,
    default_name: &str,
    flag: &str,
    what: &str,
) -> Result<PathBuf, String> {
    resolve_in(
        explicit,
        executable_directory().as_deref(),
        default_name,
        flag,
        what,
    )
}

/// Resolve a path against an explicit default directory, so a test can inject the
/// directory instead of the running executable's own.
fn resolve_in(
    explicit: Option<&Path>,
    default_directory: Option<&Path>,
    default_name: &str,
    flag: &str,
    what: &str,
) -> Result<PathBuf, String> {
    let (path, source) = match explicit {
        Some(path) => (path.to_path_buf(), format!("given by `{flag}`")),
        None => {
            let directory = default_directory.ok_or_else(|| {
                format!(
                    "cannot find the directory of the running executable to look for \
                     `{default_name}`; pass `{flag} <path>`"
                )
            })?;
            (
                directory.join(default_name),
                format!("beside the executable, as `{default_name}`"),
            )
        }
    };
    if !path.is_file() {
        return Err(format!(
            "{what} is not a file: `{}` ({source}). Pass `{flag} <path>`.",
            path.display()
        ));
    }
    Ok(path)
}

/// The folder that holds the CLI resume files. It is the `melomae-resume` folder under
/// the temp folder. The `MELOMAE_RESUME_DIR` override works in debug builds and tests
/// only, as the other path overrides do. A release build ignores it.
fn cli_resume_directory() -> PathBuf {
    #[cfg(debug_assertions)]
    if let Some(dir) = std::env::var_os("MELOMAE_RESUME_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
    std::env::temp_dir().join("melomae-resume")
}

/// The directory that holds the running executable.
fn executable_directory() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|executable| executable.parent().map(Path::to_path_buf))
}

#[cfg(test)]
mod tests {
    use super::*;

    use melomae_core::inference::chunk_budget::{
        file_reserve_bytes, predicted_gpu_host_peak_bytes, predicted_gpu_peak_bytes,
        predicted_peak_bytes,
    };
    use melomae_core::inference::{chunk_choice, chunk_settings, ChunkChoice};

    /// The crate directory, which holds files a test can resolve.
    fn crate_directory() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
    }

    #[test]
    fn preflight_checks_the_output_folder_with_the_core_check() {
        let root =
            std::env::temp_dir().join(format!("melomae-cli-preflight-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("test root");
        let input = root.join("input.wav");
        std::fs::write(&input, b"not audio").expect("input file");

        // A file as the output parent is not a folder.
        let file_parent = root.join("a-file.txt");
        std::fs::write(&file_parent, b"text").expect("file parent");
        let output = file_parent.join("out.flac");
        let error = preflight_output(&input, &output).expect_err("a file parent refuses");
        assert!(
            error.contains("is a file, not a folder"),
            "the refusal names the file parent: {error}"
        );
        assert!(
            error.ends_with("Pick a folder."),
            "the file refusal ends with what to do: {error}"
        );

        // A missing parent does not exist.
        let missing_parent = root.join("missing");
        let output = missing_parent.join("out.flac");
        let error = preflight_output(&input, &output).expect_err("a missing parent refuses");
        assert!(
            error.contains("does not exist") && error.contains("missing"),
            "the refusal names the missing parent: {error}"
        );
        assert!(
            error.ends_with("Create the folder, or pick an existing folder."),
            "the missing refusal ends with what to do: {error}"
        );

        // A writable parent passes and leaves no probe behind.
        let output = root.join("out.flac");
        preflight_output(&input, &output).expect("a writable parent passes");
        let leftovers: Vec<_> = std::fs::read_dir(&root)
            .expect("read root")
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".melomae-write-check-")
            })
            .collect();
        assert!(leftovers.is_empty(), "no probe file stays: {leftovers:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn output_folder_refusals_end_with_the_action() {
        use melomae_core::output_folder::{OutputFolderCheck, OutputFolderReason};
        let cases = [
            (
                OutputFolderReason::Missing,
                "Create the folder, or pick an existing folder.",
            ),
            (OutputFolderReason::NotAFolder, "Pick a folder."),
            (
                OutputFolderReason::NoWriteAccess,
                "Pick a folder Melomae can write to, or fix the folder permissions.",
            ),
            (
                OutputFolderReason::DriveMissing,
                "Connect the drive, or pick a folder on a drive that exists.",
            ),
            (
                OutputFolderReason::DiskFull,
                "Free space on the disk, or pick a folder on another disk.",
            ),
            (
                OutputFolderReason::CleanupFailed,
                "Remove that file by hand, then try again.",
            ),
        ];
        for (reason, action) in cases {
            let check = OutputFolderCheck {
                ok: false,
                reason: Some(reason),
                system_text: "Access is denied. (os error 5)".to_string(),
                probe_name: ".melomae-write-check-1-2-3".to_string(),
            };
            let message = output_folder_message(Path::new("out"), &check);
            assert!(
                message.ends_with(action),
                "the {reason:?} refusal ends with what to do: {message}"
            );
        }
        let unknown = OutputFolderCheck {
            ok: false,
            reason: None,
            system_text: String::new(),
            probe_name: String::new(),
        };
        let message = output_folder_message(Path::new("out"), &unknown);
        assert!(
            message.ends_with("Pick a different folder."),
            "the fallback refusal ends with what to do: {message}"
        );
    }

    #[test]
    fn a_system_runtime_failure_names_the_cause_and_the_address() {
        let direct = inference_failure(InferenceError::SystemRuntimeMissing("missing".into()));
        let wrapped = inference_failure(InferenceError::BothFailed {
            gpu: Box::new(InferenceError::ProviderStart("no provider".into())),
            cpu: Box::new(InferenceError::SystemRuntimeMissing("missing".into())),
        });
        for failure in [direct, wrapped] {
            match failure {
                Failure::Message(text) => {
                    assert!(text.contains("Microsoft Visual C++ runtime is missing or too old"));
                    assert!(text.contains("https://aka.ms/vc14/vc_redist.x64.exe"));
                }
                Failure::Cancelled => panic!("must be a message"),
            }
        }
        match inference_failure(InferenceError::Runtime("boom".into())) {
            Failure::Message(text) => assert!(text.contains("boom")),
            Failure::Cancelled => panic!("must be a message"),
        }
    }

    #[test]
    fn every_format_maps_to_its_core_format() {
        assert_eq!(Format::Flac.as_encode(), EncodeFormat::Flac);
        assert_eq!(Format::Wav.as_encode(), EncodeFormat::Wav);
        assert_eq!(Format::Opus.as_encode(), EncodeFormat::Opus);
        assert_eq!(Format::Flac.label(), "flac");
        assert_eq!(Format::Wav.label(), "wav");
        assert_eq!(Format::Opus.label(), "opus");
        assert_eq!(Device::Auto.label(), "auto");
        assert_eq!(Device::Cpu.label(), "cpu");
        assert_eq!(Device::Gpu.label(), "gpu");
        assert_eq!(Device::Auto.as_core(), CoreDevice::Auto);
        assert_eq!(Device::Cpu.as_core(), CoreDevice::Cpu);
        assert_eq!(Device::Gpu.as_core(), CoreDevice::Gpu);
    }

    #[test]
    fn the_opener_reports_no_gpu_and_a_gpu_request_fails_to_start() {
        // The crate directory holds no CUDA libraries, so the provider is not available: `auto`
        // runs the CPU and `gpu` must be a fallback, not a panic (SRS §6.3).
        use melomae_core::inference::BackendOpener as _;
        let opener = OnnxOpener::new(
            crate_directory().join("Cargo.toml"),
            crate_directory().join("Cargo.toml"),
        );
        assert!(!opener.gpu_available());
        let error = match opener.open(CoreDevice::Gpu) {
            Ok(_) => panic!("a GPU request must fail to start"),
            Err(error) => error,
        };
        assert!(matches!(error, InferenceError::ProviderStart(_)), "{error}");
        assert!(
            error.falls_back_to_cpu(),
            "a provider-start failure must trigger the CPU fallback"
        );
    }

    /// A file name that is not valid Unicode, with `suffix` on it.
    #[cfg(any(windows, unix))]
    fn invalid_unicode_name(suffix: &str) -> std::ffi::OsString {
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStringExt;
            let mut name = std::ffi::OsString::from_wide(&[0xD800]);
            name.push(suffix);
            name
        }
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            let mut name = std::ffi::OsString::from_vec(vec![0xFF]);
            name.push(suffix);
            name
        }
    }

    #[cfg(windows)]
    #[test]
    fn an_invalid_unicode_name_in_both_cases_is_the_input() {
        use std::os::windows::ffi::OsStringExt;

        let dir = std::env::temp_dir().join(format!("melomae-cli-casefold-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create the folder");
        let upper = dir.join(std::ffi::OsString::from_wide(&[
            'B' as u16, 'A' as u16, 'D' as u16, 0xD800, '.' as u16, 'W' as u16, 'A' as u16,
            'V' as u16,
        ]));
        let lower_same = dir.join(std::ffi::OsString::from_wide(&[
            'b' as u16, 'a' as u16, 'd' as u16, 0xD800, '.' as u16, 'w' as u16, 'a' as u16,
            'v' as u16,
        ]));
        let lower_other = dir.join(std::ffi::OsString::from_wide(&[
            'b' as u16, 'a' as u16, 'd' as u16, 0xDC00, '.' as u16, 'w' as u16, 'a' as u16,
            'v' as u16,
        ]));
        assert!(
            resolves_to_the_input(&upper, &lower_same),
            "case variants of one invalid name are the same output"
        );
        assert!(
            !resolves_to_the_input(&upper, &lower_other),
            "a different invalid unit stays a different output"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(any(windows, unix))]
    #[test]
    fn an_invalid_unicode_output_name_is_not_the_input() {
        let dir = std::env::temp_dir().join(format!("melomae-cli-invalid-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create the folder");
        let invalid = dir.join(invalid_unicode_name(".wav"));
        let neighbour = dir.join("\u{FFFD}.wav");
        assert!(
            !resolves_to_the_input(&invalid, &neighbour),
            "a replacement-name neighbour is a different output"
        );
        assert!(
            resolves_to_the_input(&invalid, &invalid),
            "the same invalid name is the same output"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_explicit_path_wins() {
        let existing = crate_directory().join("Cargo.toml");
        let resolved = resolve_in(
            Some(&existing),
            None,
            DEFAULT_MODEL_NAME,
            "--model",
            "the Apollo model",
        )
        .expect("an existing file resolves");
        assert_eq!(resolved, existing);
    }

    #[test]
    fn a_missing_explicit_path_names_the_path_and_the_flag() {
        let missing = crate_directory().join("no-such-model.onnx");
        let error = resolve_in(
            Some(&missing),
            None,
            DEFAULT_MODEL_NAME,
            "--model",
            "the Apollo model",
        )
        .expect_err("a missing file must fail");
        assert!(error.contains("no-such-model.onnx"), "{error}");
        assert!(error.contains("--model"), "{error}");
    }

    #[test]
    fn a_missing_default_names_the_default_and_the_flag() {
        let error = resolve_in(
            None,
            Some(&crate_directory()),
            "no-such-model.onnx",
            "--model",
            "the Apollo model",
        )
        .expect_err("a missing default must fail");
        assert!(error.contains("no-such-model.onnx"), "{error}");
        assert!(error.contains("--model"), "{error}");
    }

    #[test]
    fn a_default_beside_the_executable_resolves_when_it_exists() {
        // `Cargo.toml` stands in for the model: it exists in the crate directory.
        let resolved = resolve_in(
            None,
            Some(&crate_directory()),
            "Cargo.toml",
            "--model",
            "the Apollo model",
        )
        .expect("the default exists");
        assert_eq!(resolved, crate_directory().join("Cargo.toml"));
    }

    #[test]
    fn a_missing_executable_directory_names_the_flag() {
        let error = resolve_in(
            None,
            None,
            DEFAULT_RUNTIME_NAME,
            "--onnxruntime",
            "the ONNX Runtime library",
        )
        .expect_err("no executable directory must fail");
        assert!(error.contains("--onnxruntime"), "{error}");
    }

    #[test]
    fn the_default_runtime_name_matches_the_platform() {
        if cfg!(windows) {
            assert_eq!(DEFAULT_RUNTIME_NAME, "onnxruntime.dll");
        } else {
            assert_eq!(DEFAULT_RUNTIME_NAME, "libonnxruntime.so");
        }
    }

    /// One gibibyte, as a binary multiple.
    const GIB: u64 = 1024 * 1024 * 1024;

    /// The fixed chunk the tests in this module use, in seconds.
    const FIXED_CHUNK_SECONDS: f64 = 6.0;

    /// A stereo file of `seconds` seconds at 44.1 kHz.
    fn stereo_shape(seconds: u64) -> FileShape {
        FileShape {
            frames: 44_100 * seconds,
            channels: 2,
        }
    }

    #[test]
    fn a_fixed_chunk_never_calls_the_free_memory_chooser() {
        // Acceptance item 1: `--chunk-seconds` must skip the chooser, so a machine with less
        // free memory than the chooser needs cannot fail a fixed-chunk run.
        let shape = stereo_shape(13);
        let choice = chunk_choice(Some(FIXED_CHUNK_SECONDS), || {
            panic!("the chooser must not run when --chunk-seconds is given")
        })
        .expect("a fixed chunk always resolves");
        assert_eq!(choice, ChunkChoice::Fixed(FIXED_CHUNK_SECONDS));
        assert_eq!(choice.seconds(), FIXED_CHUNK_SECONDS);

        // The budget line describes the chunk the run uses, not the chooser's.
        let line = choice.describe(shape, CoreDevice::Cpu);
        assert!(line.contains("chunk 6s"), "{line}");
        assert!(
            line.contains(&predicted_peak_bytes(6).to_string()),
            "the line must name the fixed chunk's predicted peak: {line}"
        );
        assert!(
            line.contains(&file_reserve_bytes(shape).to_string()),
            "the line must name the file reserve: {line}"
        );
        assert!(line.contains("fixed by --chunk-seconds"), "{line}");
        assert!(
            !line.contains("available"),
            "a fixed chunk reads no free memory: {line}"
        );
    }

    #[test]
    fn a_fixed_gpu_chunk_never_calls_the_gpu_chooser() {
        // A GPU run with a fixed chunk must skip the GPU chooser, which task 53 makes read the
        // free VRAM. A panicking chooser proves it never ran, and the budget line must name the
        // GPU peak of the chunk the run uses, not the CPU peak.
        let shape = stereo_shape(13);
        let (settings, line) =
            chunk_settings(Some(FIXED_CHUNK_SECONDS), shape, CoreDevice::Gpu, || {
                panic!("the GPU chooser must not run when --chunk-seconds is given")
            })
            .expect("a fixed chunk always resolves");
        assert_eq!(settings.chunk_seconds, Some(FIXED_CHUNK_SECONDS));
        assert!(line.contains("chunk 6s"), "{line}");
        assert!(
            line.contains(&predicted_gpu_peak_bytes(6).to_string()),
            "a fixed GPU run must name the GPU peak: {line}"
        );
        assert!(
            !line.contains(&predicted_peak_bytes(6).to_string()),
            "a fixed GPU run must not name the CPU peak: {line}"
        );
        assert!(line.contains("fixed by --chunk-seconds"), "{line}");
        assert!(
            !line.contains("available"),
            "a fixed chunk reads no free memory: {line}"
        );

        // `auto` may open either device, so it skips the chooser the same way.
        chunk_settings(Some(FIXED_CHUNK_SECONDS), shape, CoreDevice::Auto, || {
            panic!("the chooser must not run for a fixed chunk on any device")
        })
        .expect("a fixed chunk always resolves");
    }

    #[test]
    fn a_fixed_chunk_outside_the_limits_is_rejected() {
        // Ticket 47: NaN, infinity, zero, a negative value, and both sides of
        // the range fail. The chooser must not run for a rejected override.
        for seconds in [
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            0.0,
            -1.0,
            3.9,
            30.1,
            120.0,
        ] {
            let error = chunk_choice(Some(seconds), || {
                panic!("the chooser must not run for a rejected override")
            })
            .expect_err("an out-of-limits chunk must be rejected");
            assert!(
                error.to_string().contains("between 4 and 30"),
                "{seconds}: the error must name the range: {error}"
            );
            assert!(
                error
                    .to_string()
                    .starts_with("--chunk-seconds must be a number"),
                "{seconds}: the settings error must name the flag once: {error}"
            );
        }

        for seconds in [4.0, 30.0] {
            let choice = chunk_choice(Some(seconds), || {
                panic!("the chooser must not run when --chunk-seconds is given")
            })
            .expect("a chunk at a bound must pass");
            assert_eq!(choice, ChunkChoice::Fixed(seconds));
        }
    }

    #[test]
    fn a_fractional_fixed_chunk_names_the_chunk_its_peak_describes() {
        // Ticket 60: the peak comes from the rounded whole seconds. The line
        // must name that chunk, and it must keep the fixed value.
        let shape = stereo_shape(13);
        let line = ChunkChoice::Fixed(6.5).describe(shape, CoreDevice::Cpu);
        assert!(
            line.contains("chunk 7s"),
            "the line must name the rounded chunk: {line}"
        );
        assert!(
            line.contains(&predicted_peak_bytes(7).to_string()),
            "the line must name the 7 s CPU peak: {line}"
        );
        assert!(
            line.contains("6.5"),
            "the line must keep the fixed value: {line}"
        );

        let line = ChunkChoice::Fixed(6.5).describe(shape, CoreDevice::Gpu);
        assert!(
            line.contains("chunk 7s"),
            "the GPU line must name the rounded chunk: {line}"
        );
        assert!(
            line.contains(&predicted_gpu_peak_bytes(7).to_string()),
            "the line must name the 7 s GPU peak: {line}"
        );
    }

    #[test]
    fn a_gpu_fixed_line_does_not_add_the_host_reserve_to_the_video_peak() {
        // The line uses the chooser words for the two pools. The host total is
        // the reserve plus the predicted host cost. The video peak stays apart.
        let shape = stereo_shape(13);
        let reserve = file_reserve_bytes(shape);
        let peak = predicted_gpu_peak_bytes(7);
        let host_total = reserve + predicted_gpu_host_peak_bytes(7);
        let line = ChunkChoice::Fixed(6.5).describe(shape, CoreDevice::Gpu);
        assert!(
            line.contains("predicted video memory peak"),
            "the line must name the video pool: {line}"
        );
        assert!(
            line.contains(&peak.to_string()),
            "the line must name the video peak: {line}"
        );
        assert!(
            line.contains("host total") && line.contains("in host memory"),
            "the line must name the host pool: {line}"
        );
        assert!(
            line.contains(&host_total.to_string()),
            "the line must name the host total: {line}"
        );
        assert!(
            !line.contains(&(reserve + peak).to_string()),
            "the line must not add the two pools into one total: {line}"
        );
    }

    #[test]
    fn the_chooser_picks_the_chunk_from_the_budget_the_caller_gives() {
        // The one test that covers the chooser, with a budget the test sets. 8 GiB picks 5 s
        // for a 13 s stereo file, so the machine's memory cannot move it.
        let shape = stereo_shape(13);
        let available = 8 * GIB;
        let choice = chunk_choice(None, || {
            melomae_core::inference::chunk_budget::choose_chunk(available, shape)
        })
        .expect("8 GiB fits the smallest chunk");
        let ChunkChoice::Chosen(budget) = choice else {
            panic!("no override must use the chooser's chunk");
        };
        assert_eq!(budget.chunk_seconds, 5);
        assert_eq!(budget.available_bytes, available);
        assert_eq!(choice.seconds(), 5.0);
        assert_eq!(choice.describe(shape, CoreDevice::Cpu), budget.to_string());
    }
}
