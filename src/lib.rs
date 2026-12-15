//! `Lazare`: structural file carving for JPEG, PNG, PDF, DOCX, XLSX, PPTX,
//! `SQLite`, MP4, ZIP and RAR files. Every supported signature is scanned by default (D-141).
//!
//! The library is deliberately small and dependency-light so that the parsers
//! can be audited and fuzzed independently from the command-line front end.
//! The binary entry point lives in `src/main.rs`; all real work happens here.

#![forbid(unsafe_code)]
#![warn(missing_docs)]
// Presentation lives in `ui`; nothing else may write to the terminal.
#![cfg_attr(not(test), deny(clippy::print_stdout, clippy::print_stderr))]
// H-34 pedantic stage 1: low-risk readability and correctness lints. Numeric
// casts (stage 2) and API-ergonomics lints (stage 3) are staged separately so
// each change stays reviewable and no cast needs a blanket `allow`.
#![warn(
    clippy::cloned_instead_of_copied,
    clippy::doc_markdown,
    clippy::field_reassign_with_default,
    clippy::manual_let_else,
    clippy::map_unwrap_or,
    clippy::redundant_closure_for_method_calls,
    clippy::stable_sort_primitive,
    clippy::uninlined_format_args
)]

/// Command-line argument parsing and top-level command dispatch.
pub mod cli;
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
