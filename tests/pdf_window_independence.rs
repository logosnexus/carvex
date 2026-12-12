//! D-127 (H-47): the PDF the scanner carves must not depend on where its first
//! carve window happens to end.
//!
//! A PDF candidate is first read through a 64 KiB window and the window grows
//! only while the parser answers "more". A footer that lands a few bytes before
//! the window end used to be judged on what the window showed, so the same
//! bytes were carved as one revision or as two depending on how the image was
//! aligned. Here the first revision always ends `d` bytes before a window end,
//! for a spread of `d`, and what follows its footer is one of three things:
//! unrelated bytes, blank lines, or an update straight away. The carved size
//! must be the same for every `d`.

mod common;

use carvex::scan::{run_scan, ScanContext, ScanInput, ScanMode, SyncMode};
use carvex::signatures::FileType;
use std::fs;
use std::sync::{Arc, Mutex};

/// The initial carve window of a PDF (`initial_carve_len` in `src/scan.rs`).
const WINDOW: usize = 64 * 1024;
/// How far before the window end the first revision's footer lands. Covers
/// the footer at the window end, inside the 64-byte revision window, and far
/// enough back that the whole update fits in the window.
const DISTANCES: [usize; 17] = [
    0, 1, 2, 5, 21, 40, 63, 64, 65, 100, 200, 300, 320, 400, 600, 4096, 20_000,
];

/// A one-revision PDF of exactly `len` bytes: a comment line in the body pads
/// it so that the footer ends at `len`.
fn first_revision(len: usize) -> Vec<u8> {
    let build = |pad: usize| -> Vec<u8> {
        let mut out = b"%PDF-1.4\n".to_vec();
        let o1 = out.len();
        out.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
        let o2 = out.len();
        out.extend_from_slice(b"2 0 obj\n<< /Type /Pages /Kids [1 0 R] /Count 0 >>\nendobj\n");
        match pad {
            0 => {}
            1 => out.push(b'\n'),
            _ => {
                out.push(b'%');
                out.extend(std::iter::repeat_n(b'p', pad - 2));
                out.push(b'\n');
            }
        }
        let xref = out.len();
        out.extend_from_slice(
            format!(
                "xref\n0 3\n0000000000 65535 f \n{o1:010} 00000 n \n{o2:010} 00000 n \n\
                 trailer\n<< /Size 3 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"
            )
            .as_bytes(),
        );
        out
    };
    let mut pad = len.saturating_sub(build(0).len());
    for _ in 0..4 {
        let pdf = build(pad);
        if pdf.len() == len {
            return pdf;
        }
        pad = (pad + len)
            .checked_sub(pdf.len())
            .expect("the padding stays positive");
    }
    panic!("cannot size a one-revision PDF to {len} bytes");
}

/// `pdf` followed by an incremental update with its own xref and footer.
fn with_update(mut pdf: Vec<u8>) -> Vec<u8> {
    let text = String::from_utf8_lossy(&pdf).into_owned();
    let at = text.rfind("startxref\n").expect("a startxref") + "startxref\n".len();
    let prev: usize = text[at..]
        .lines()
        .next()
        .and_then(|line| line.trim().parse().ok())
        .expect("a startxref offset");
    let o3 = pdf.len();
    pdf.extend_from_slice(b"3 0 obj\n<< /Type /Metadata >>\nendobj\n");
    let xref = pdf.len();
    pdf.extend_from_slice(
        format!(
            "xref\n0 1\n0000000000 65535 f \n3 1\n{o3:010} 00000 n \n\
             trailer\n<< /Size 4 /Root 1 0 R /Prev {prev} >>\nstartxref\n{xref}\n%%EOF\n"
        )
        .as_bytes(),
    );
    pdf
}

/// Page-description text, as found between revisions of damaged files. It holds
/// no revision marker.
fn stray_text(len: usize) -> Vec<u8> {
    let line = b"(signature cluster) Tj\nT*\n";
    line.iter().copied().cycle().take(len).collect()
}

/// Sizes of the PDFs the scanner carves from `image`, in output-name order.
fn carved_sizes(mut image: Vec<u8>) -> Vec<u64> {
    image.resize(2 * WINDOW, 0);
    let source = common::MemSource::new(image);
    let image_len = 2 * WINDOW as u64;
    let dir = tempfile::tempdir().expect("temp output directory");
    let regions = Arc::new(Mutex::new(Vec::new()));
    let input = ScanInput {
        source: &source,
        image: "window.img",
        image_identity: None,
        image_len,
        volumes: &[],
        extra_extents: &[],
        out_dir: dir.path(),
        unreadable_regions: &regions,
        skip_unreadable: false,
        interrupt: None,
    };
    let mut opts = common::scan_options(vec![FileType::Pdf], ScanMode::Raw);
    opts.min_size = 1;
    opts.threads = 1;
    opts.sync = SyncMode::None;
    run_scan(&input, &opts, &ScanContext::default()).expect("scan completes");
    let mut files: Vec<_> = fs::read_dir(dir.path())
        .expect("output dir")
        .filter_map(Result::ok)
        .filter(|entry| entry.path().is_file())
        .map(|entry| (entry.file_name(), entry.metadata().expect("metadata").len()))
        .collect();
    files.sort();
    files.into_iter().map(|(_, size)| size).collect()
}

fn len64(bytes: &[u8]) -> u64 {
    u64::try_from(bytes.len()).expect("length fits u64")
}

#[test]
fn a_footer_after_unrelated_bytes_is_never_carved_whatever_the_alignment() {
    for distance in DISTANCES {
        let first = first_revision(WINDOW - distance);
        let mut pdf = first.clone();
        pdf.extend_from_slice(&stray_text(100));
        let image = with_update(pdf);
        assert_eq!(
            carved_sizes(image),
            vec![len64(&first)],
            "the first revision ends {distance} bytes before the window end"
        );
    }
}

#[test]
fn an_update_after_blank_lines_is_always_carved_whatever_the_alignment() {
    for distance in DISTANCES {
        let mut pdf = first_revision(WINDOW - distance);
        pdf.extend_from_slice(&[b'\n'; 300]);
        let image = with_update(pdf);
        let whole = len64(&image);
        assert_eq!(
            carved_sizes(image),
            vec![whole],
            "the first revision ends {distance} bytes before the window end"
        );
    }
}

#[test]
fn an_update_right_after_the_footer_is_always_carved_whatever_the_alignment() {
    for distance in DISTANCES {
        let image = with_update(first_revision(WINDOW - distance));
        let whole = len64(&image);
        assert_eq!(
            carved_sizes(image),
            vec![whole],
            "the first revision ends {distance} bytes before the window end"
        );
    }
}
