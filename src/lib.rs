//! `Lazare`: structural file carving for JPEG, PNG, PDF, DOCX, XLSX, PPTX,
//! `SQLite`, MP4, ZIP and RAR files. Every supported signature is scanned by default (D-141).
//!
//! The library is deliberately small and dependency-light so that the parsers
//! can be audited and fuzzed independently from the command-line front end.
//! The binary entry point lives in `src/main.rs`; all real work happens here.
//!
//! # Stability
//!
//! This library is the implementation of the `lazare` command, not a
//! supported API: public items may change or disappear in any release,
//! including patch releases, and errors are plain [`anyhow::Error`] values.
//! Integrate through the command line and its versioned JSON report
//! (`docs/report.schema.json`) instead (D-147).

#![forbid(unsafe_code)]
#![warn(missing_docs)]
// Carved bytes are hostile input: no slice index, unwrap or expect may panic
// anywhere in the library, new modules included. Tests opt out locally.
#![deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used)]
// Presentation lives in `ui`; nothing else may write to the terminal.
#![cfg_attr(not(test), deny(clippy::print_stdout, clippy::print_stderr))]
// Lint levels shared with the rest of the workspace are in Cargo.toml (D-147).

/// Command-line argument parsing and top-level command dispatch.
pub mod cli;
/// Refuse outputs on the disk being recovered.
pub mod device_guard;
/// EWF-E01 writer behind `lazare image --output-format e01`.
pub mod ewf_write;
pub mod fs;
pub mod html;
pub mod image;
/// Read-error-tolerant copy of a source to a raw image (`lazare image`).
pub mod imaging;
pub mod io;
/// Report serialization, schema validation helpers, and output formatting.
pub mod report;
/// Scan planning, carving pipeline, post-filtering, and report assembly.
pub mod scan;
/// Save and resume the result of header discovery.
pub mod session;
pub mod signatures;
pub mod ui;
/// Shared utility helpers (sizes, hashes, time, formatting).
pub mod util;
