//! H-10: a panic in one candidate must not abort the whole scan.

mod common;

use common::{scan_options, MemSource, JPEG_1X1};
use lazare::image::{open_image_with_options, set_test_panic_in_open, InputFormat, OpenOptions};
use lazare::io::ImageSource;
use lazare::scan::{run_scan, set_test_panic_at_offset, ScanContext, ScanInput, ScanMode};
use lazare::signatures::FileType;
use std::sync::{Arc, Mutex};

#[test]
fn one_panicking_candidate_does_not_stop_other_candidates() {
    let gap = 512usize;
    let panic_offset = (JPEG_1X1.len() + gap) as u64;
    let mut image = JPEG_1X1.to_vec();
    image.extend_from_slice(&vec![0u8; gap]);
    image.extend_from_slice(JPEG_1X1);

    let mut opts = scan_options(vec![FileType::Jpeg], ScanMode::Raw);
    opts.min_size = 1;
    opts.threads = 1;
    set_test_panic_at_offset(panic_offset);
    let reset = ResetPanic;

    let source = MemSource::new(image);
    let dir = tempfile::tempdir().unwrap();
    let regions = Arc::new(Mutex::new(Vec::new()));
    let input = ScanInput {
        source: &source,
        image: "panic-containment.img",
        image_identity: None,
        image_len: source.len(),
        volumes: &[],
        extra_extents: &[],
        out_dir: dir.path(),
        unreadable_regions: &regions,
        skip_unreadable: false,
        interrupt: None,
    };
    let report = run_scan(&input, &opts, &ScanContext::default()).unwrap();

    assert!(
        report
            .warnings
            .iter()
            .any(|w| w.code == "CANDIDATE_PANIC" && w.incomplete()),
        "warnings: {:?}",
        report.warnings
    );
    assert_eq!(
        report.files.len(),
        1,
        "the healthy candidate must still be written"
    );
    assert_eq!(report.stats.internal_errors, 1);
    assert_eq!(report.internal_errors.len(), 1);
    let record = &report.internal_errors[0];
    assert_eq!(record.offset, panic_offset);
    assert_eq!(record.file_type, FileType::Jpeg);
    assert!(
        record.message.contains("test-only panic injected"),
        "message: {}",
        record.message
    );
    drop(reset);
}

#[test]
fn parser_panics_become_typed_errors() {
    let dir = tempfile::tempdir().unwrap();
    let image = dir.path().join("raw.img");
    std::fs::write(&image, b"not really an image").unwrap();
    set_test_panic_in_open(true);
    let reset = ResetOpenPanic;

    let Err(error) = open_image_with_options(&image, InputFormat::Raw, &OpenOptions::default())
    else {
        panic!("a parser panic must become a typed error");
    };
    assert!(
        error.to_string().contains("image parser panicked"),
        "error: {error}"
    );
    drop(reset);
}

#[test]
fn every_explicit_profile_keeps_panic_unwind() {
    let manifest = include_str!("../Cargo.toml");
    assert!(manifest.contains("[profile.dev]"));
    assert!(manifest.contains("[profile.release]"));
    for section in manifest.split("[profile.").skip(1) {
        let name = section.split(']').next().unwrap_or("");
        let body = section.split("\n[").next().unwrap_or(section);
        assert!(
            body.contains("panic = \"unwind\""),
            "profile {name} must keep panic = \"unwind\""
        );
    }
}

struct ResetPanic;

impl Drop for ResetPanic {
    fn drop(&mut self) {
        set_test_panic_at_offset(u64::MAX);
    }
}

struct ResetOpenPanic;

impl Drop for ResetOpenPanic {
    fn drop(&mut self) {
        set_test_panic_in_open(false);
    }
}

/// D-163: a panic while decoding a preview leaves that file without a
/// preview; the HTML report is still written with every file listed.
#[test]
fn d163_preview_panic_does_not_stop_the_html_report() {
    let mut image = vec![0u8; 4096];
    for payload in [JPEG_1X1.to_vec(), common::png_1x1()] {
        image.extend_from_slice(&payload);
        image.resize(image.len().div_ceil(4096) * 4096 + 4096, 0);
    }
    let mut opts = scan_options(vec![FileType::Jpeg, FileType::Png], ScanMode::Raw);
    opts.min_size = 1;
    let source = MemSource::new(image.clone());
    let dir = tempfile::tempdir().unwrap();
    let regions = Arc::new(Mutex::new(Vec::new()));
    let input = ScanInput {
        source: &source,
        image: "card.img",
        image_identity: None,
        image_len: image.len() as u64,
        volumes: &[],
        extra_extents: &[],
        out_dir: dir.path(),
        unreadable_regions: &regions,
        skip_unreadable: false,
        interrupt: None,
    };
    let report = run_scan(&input, &opts, &ScanContext::default()).unwrap();
    assert_eq!(report.files.len(), 2);
    let page = dir.path().join("report.html");
    let options = lazare::html::HtmlOptions::default();

    lazare::html::set_test_panic_in_thumbnail(true);
    let reset = ResetThumbnailPanic;
    let summary = lazare::html::write_html_report(&report, &page, &options).unwrap();
    assert_eq!((summary.cards, summary.thumbnails), (2, 0));
    assert!(std::fs::read_to_string(&page).unwrap().contains("</html>"));
    drop(reset);

    let summary = lazare::html::write_html_report(&report, &page, &options).unwrap();
    assert_eq!((summary.cards, summary.thumbnails), (2, 2));
}

struct ResetThumbnailPanic;

impl Drop for ResetThumbnailPanic {
    fn drop(&mut self) {
        lazare::html::set_test_panic_in_thumbnail(false);
    }
}
