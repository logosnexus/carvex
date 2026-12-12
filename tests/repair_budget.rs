//! H-53 follow-up (L1): a `--repair` whose rebuilt file cannot fit
//! `--max-memory` is skipped (D-104) and must give its carve permit back.
//!
//! Kept in its own test binary: the fixture is 16 MiB and `memory_budget.rs`
//! asserts on the process-wide peak RSS, so sharing a process made that
//! assertion depend on test scheduling.

mod common;

use carvex::io::ImageSource;
use carvex::scan::{run_scan, ScanContext, ScanInput, ScanMode};
use carvex::signatures::FileType;
use common::{scan_options, MemSource};
use std::sync::{Arc, Mutex};

fn run_raw(
    image: Vec<u8>,
    opts: &carvex::scan::ScanOptions,
) -> anyhow::Result<carvex::scan::ScanReport> {
    let src = MemSource::new(image);
    let dir = tempfile::tempdir()?;
    let ctx = ScanContext::default();
    let regions = Arc::new(Mutex::new(Vec::new()));
    let input = ScanInput {
        source: &src,
        image: "near-budget.img",
        image_identity: None,
        image_len: src.len(),
        volumes: &[],
        extra_extents: &[],
        out_dir: dir.path(),
        unreadable_regions: &regions,
        skip_unreadable: false,
        interrupt: None,
    };
    run_scan(&input, opts, &ctx)
}

/// H-53 follow-up (L1): every object is complete but the file has no
/// xref/trailer, so `--repair` has to append one. `total` is the exact size.
fn pdf_without_trailer(total: usize) -> Vec<u8> {
    let objects: &[u8] = b"%PDF-1.4\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n\
          2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n\
          3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >>\nendobj\n";
    let tail: &[u8] = b"\nendstream\nendobj\n";
    let header = |length: usize| format!("4 0 obj\n<< /Length {length} >>\nstream\n");
    // The header grows with the number of digits in /Length: iterate to the
    // fixed point (two rounds for any realistic size).
    let mut length = total - objects.len() - tail.len() - header(0).len();
    for _ in 0..4 {
        length = total - objects.len() - tail.len() - header(length).len();
    }
    let line = b"BT /F1 12 Tf 72 720 Td (hello) Tj ET\n";
    let mut out = objects.to_vec();
    out.extend_from_slice(header(length).as_bytes());
    let body_start = out.len();
    while out.len() < body_start + length {
        out.extend_from_slice(line);
    }
    out.truncate(body_start + length);
    out.extend_from_slice(tail);
    assert_eq!(out.len(), total, "fixture must have the requested size");
    out
}

/// A small complete PDF (xref, trailer and `%%EOF`) that needs no repair.
fn small_complete_pdf() -> Vec<u8> {
    let mut out = b"%PDF-1.4\n".to_vec();
    let o1 = out.len();
    out.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
    let o2 = out.len();
    out.extend_from_slice(b"2 0 obj\n<< /Type /Pages /Kids [1 0 R] /Count 0 >>\nendobj\n");
    let xref = out.len();
    out.extend_from_slice(
        format!(
            "xref\n0 3\n0000000000 65535 f \n{o1:010} 00000 n \n{o2:010} 00000 n \n\
             trailer\n<< /Size 3 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"
        )
        .as_bytes(),
    );
    out
}

#[test]
fn repair_that_cannot_fit_the_budget_is_skipped_without_leaking_its_permit() {
    // H-53 follow-up (L1): the carve buffer fills the whole 16 MiB budget and
    // the rebuilt file (original + appended trailer) is a few hundred bytes
    // larger than the budget itself, so D-104 skips the candidate with
    // CANDIDATE_SKIPPED_BUDGET. `attempt_repair` disarmed the carve guard
    // before returning that outcome, so the 16 MiB permit was never given back:
    // the next reservation waited for ever (`--time-budget` and SIGINT could
    // not end the untimed ones), and a PDF carved after the skipped one was
    // lost or the scan hung. A small complete PDF follows the large one here;
    // it is only carved if the permit came back.
    let big = pdf_without_trailer(16 * 1024 * 1024 - 16);
    let small = small_complete_pdf();
    let small_offset = big.len() as u64;
    let mut image = big;
    image.extend_from_slice(&small);
    let mut opts = scan_options(vec![FileType::Pdf], ScanMode::Raw);
    opts.min_size = 1;
    opts.max_size = 32 * 1024 * 1024;
    opts.max_truncated_size = 32 * 1024 * 1024;
    opts.max_memory = 16 * 1024 * 1024;
    opts.threads = 1;
    opts.repair = true;
    opts.min_score = 0;

    let (tx, rx) = std::sync::mpsc::channel();
    let handle = std::thread::spawn(move || {
        let _ = tx.send(run_raw(image, &opts));
    });
    match rx.recv_timeout(std::time::Duration::from_secs(20)) {
        Ok(Ok(report)) => {
            let skipped: Vec<_> = report
                .warnings
                .iter()
                .filter(|w| w.code == "CANDIDATE_SKIPPED_BUDGET")
                .collect();
            assert_eq!(
                skipped.len(),
                1,
                "the oversized repair must be one explicit skip: {:?}",
                report.warnings
            );
            assert!(skipped[0].incomplete(), "a skipped candidate is exit 3");
            assert_eq!(
                report.files.len(),
                1,
                "only the small PDF can be carved: {:?}",
                report.warnings
            );
            assert_eq!(
                report.files[0].offset, small_offset,
                "the file after the skipped candidate must still be carved"
            );
            handle.join().unwrap();
        }
        Ok(Err(error)) => panic!("scan failed: {error:#}"),
        // The worker is wedged on the leaked permit; do not join it.
        Err(error) => panic!("scan did not finish (leaked budget permit): {error}"),
    }
}
