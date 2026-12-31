// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
//! The Melomae headless command line.
//!
//! The CLI is the end-to-end restore path that agents and tests use (Stack §B). It
//! chains decode, chunk sizing, inference, and encode (task 07 scope 1) and holds no
//! pipeline logic of its own. `src-tauri` and the jobs pipeline reuse the core directly.

mod restore;

use std::process::ExitCode;

use clap::{Parser, Subcommand};

/// The Melomae headless command line.
#[derive(Debug, Parser)]
#[command(
    name = "melomae-cli",
    version,
    about = "Restore audio with Apollo, headless."
)]
struct Cli {
    /// The subcommand to run.
    #[command(subcommand)]
    command: Command,
}

/// The subcommands the CLI offers.
#[derive(Debug, Subcommand)]
enum Command {
    /// Restore one audio file.
    Restore(restore::RestoreArgs),
}

fn main() -> ExitCode {
    // A usage error exits here, with clap's exit code 2.
    let cli = Cli::parse();
    match cli.command {
        Command::Restore(args) => restore::run(args),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::error::ErrorKind;
    use std::path::Path;

    use crate::restore::{Device, Format};

    /// Take the restore arguments out of a parsed command line.
    fn restore_args(arguments: &[&str]) -> restore::RestoreArgs {
        let cli = Cli::try_parse_from(arguments).expect("the arguments must parse");
        match cli.command {
            Command::Restore(args) => args,
        }
    }

    #[test]
    fn the_restore_command_defaults_to_flac_auto_and_no_paths() {
        let args = restore_args(&["melomae-cli", "restore", "in.flac", "out.flac"]);
        assert_eq!(args.format, Format::Flac);
        assert_eq!(args.device, Device::Auto);
        assert_eq!(args.model, None);
        assert_eq!(args.onnxruntime, None);
        assert_eq!(args.chunk_seconds, None);
    }

    #[test]
    fn the_restore_command_reads_every_option() {
        let args = restore_args(&[
            "melomae-cli",
            "restore",
            "in.flac",
            "out.opus",
            "--format",
            "opus",
            "--device",
            "cpu",
            "--chunk-seconds",
            "17",
            "--model",
            "apollo.onnx",
            "--onnxruntime",
            "onnxruntime.dll",
        ]);
        assert_eq!(args.input, Path::new("in.flac"));
        assert_eq!(args.output, Path::new("out.opus"));
        assert_eq!(args.format, Format::Opus);
        assert_eq!(args.device, Device::Cpu);
        assert_eq!(args.chunk_seconds, Some(17.0));
        assert_eq!(args.model.as_deref(), Some(Path::new("apollo.onnx")));
        assert_eq!(
            args.onnxruntime.as_deref(),
            Some(Path::new("onnxruntime.dll"))
        );
    }

    #[test]
    fn gpu_is_a_device_value() {
        let args = restore_args(&[
            "melomae-cli",
            "restore",
            "in.flac",
            "out.flac",
            "--device",
            "gpu",
        ]);
        assert_eq!(args.device, Device::Gpu);
    }

    #[test]
    fn chunk_seconds_outside_the_limits_is_a_usage_error() {
        for value in [
            "120", "30.1", "3.9", "0", "-1", "NaN", "inf", "-inf", "6,5", "",
        ] {
            let flag = format!("--chunk-seconds={value}");
            let error =
                Cli::try_parse_from(["melomae-cli", "restore", "in.flac", "out.flac", &flag])
                    .expect_err("an out-of-limits chunk must be rejected");
            assert_eq!(error.kind(), ErrorKind::ValueValidation, "{value}");
            assert!(
                error.to_string().contains("between 4 and 30"),
                "{value}: the error must name the range: {error}"
            );
            let message = error.to_string();
            let first_line = message.lines().next().unwrap_or_default();
            assert_eq!(
                first_line.matches("--chunk-seconds").count(),
                1,
                "{value}: the flag must appear once in the first line: {error}"
            );
        }
    }

    #[test]
    fn chunk_seconds_at_both_bounds_parses() {
        for (value, expected) in [("4", 4.0), ("30", 30.0), ("6.5", 6.5)] {
            let flag = format!("--chunk-seconds={value}");
            let args = restore_args(&["melomae-cli", "restore", "in.flac", "out.flac", &flag]);
            assert_eq!(args.chunk_seconds, Some(expected), "{value}");
        }
    }

    #[test]
    fn an_unknown_device_is_a_usage_error() {
        let error = Cli::try_parse_from([
            "melomae-cli",
            "restore",
            "in.flac",
            "out.flac",
            "--device",
            "tpu",
        ])
        .expect_err("tpu must be rejected");
        assert_eq!(error.kind(), ErrorKind::InvalidValue);
    }

    #[test]
    fn an_unknown_format_is_a_usage_error() {
        let error = Cli::try_parse_from([
            "melomae-cli",
            "restore",
            "in.flac",
            "out.m4a",
            "--format",
            "m4a",
        ])
        .expect_err("m4a output must be rejected");
        assert_eq!(error.kind(), ErrorKind::InvalidValue);
    }

    #[test]
    fn ticket76_mp3_and_ogg_formats_parse() {
        for format in ["mp3", "ogg"] {
            let cli = Cli::try_parse_from([
                "melomae-cli",
                "restore",
                "in.flac",
                "out.x",
                "--format",
                format,
            ])
            .unwrap_or_else(|error| panic!("{format} must parse: {error}"));
            let Command::Restore(args) = cli.command;
            assert_eq!(args.format.label(), format);
        }
    }

    #[test]
    fn ticket76_bitrate_flag_parses_for_opus() {
        let cli = Cli::try_parse_from([
            "melomae-cli",
            "restore",
            "in.flac",
            "out.opus",
            "--format",
            "opus",
            "--bitrate",
            "192",
        ])
        .expect("--bitrate must parse");
        let Command::Restore(args) = cli.command;
        assert_eq!(args.format.label(), "opus");
    }

    #[test]
    fn ticket76_500_parses_for_ogg() {
        Cli::try_parse_from([
            "melomae-cli",
            "restore",
            "in.flac",
            "out.ogg",
            "--format",
            "ogg",
            "--bitrate",
            "500",
        ])
        .expect("Ogg at 500 kb/s must parse");
    }

    #[test]
    fn ticket76_500_is_refused_for_mp3_and_opus_with_a_clear_text() {
        for (format, name) in [("mp3", "MP3"), ("opus", "Opus")] {
            let cli = match Cli::try_parse_from([
                "melomae-cli",
                "restore",
                "in.flac",
                "out.x",
                "--format",
                format,
                "--bitrate",
                "500",
            ]) {
                Ok(cli) => cli,
                Err(error) => panic!("{format} 500 must be refused after parsing: {error}"),
            };
            let Command::Restore(args) = cli.command;
            let error = args
                .resolve_bitrate()
                .expect_err("500 must be refused for MP3 and Opus");
            assert!(
                error.contains("500"),
                "{format}: the text names 500: {error}"
            );
            assert!(
                error.contains(name),
                "{format}: the text names the format: {error}"
            );
        }
    }

    #[test]
    fn ticket76_flac_refuses_a_bitrate_choice() {
        let cli = Cli::try_parse_from([
            "melomae-cli",
            "restore",
            "in.mp3",
            "out.flac",
            "--format",
            "flac",
            "--bitrate",
            "320",
        ])
        .expect("--bitrate parses before validation");
        let Command::Restore(args) = cli.command;
        let error = args
            .resolve_bitrate()
            .expect_err("FLAC has no bitrate choice");
        assert!(error.contains("FLAC"), "the text names FLAC: {error}");
        assert!(
            error.contains("bitrate"),
            "the text names the bitrate: {error}"
        );
    }

    #[test]
    fn ticket76_defaults_are_320_for_mp3_and_ogg_and_256_for_opus() {
        use melomae_core::encode::Bitrate;
        for (format, expected) in [
            ("mp3", Some(Bitrate::Kbps320)),
            ("ogg", Some(Bitrate::Kbps320)),
            ("opus", Some(Bitrate::Kbps256)),
            ("flac", None),
            ("wav", None),
        ] {
            let cli = Cli::try_parse_from([
                "melomae-cli",
                "restore",
                "in.flac",
                "out.x",
                "--format",
                format,
            ])
            .expect("the format parses");
            let Command::Restore(args) = cli.command;
            assert_eq!(args.resolve_bitrate(), Ok(expected), "{format}");
        }
    }
}
