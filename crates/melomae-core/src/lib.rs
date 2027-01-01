// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
//! The Melomae core pipeline.
//!
//! This crate holds decode, inference, encode, triage, tag, provenance,
//! and job code. It must not depend on any `tauri`
//! crate. The `no_tauri_dependency` test enforces that rule.

pub mod cuda_download;
pub mod decode;
pub mod encode;
pub mod inference;
pub mod output_folder;
pub mod pipeline;
pub mod playback;
pub mod provenance;
pub mod spectrogram;
pub mod store;
pub mod tag_copy;
pub mod triage;

/// The crate version, read from `Cargo.toml`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
