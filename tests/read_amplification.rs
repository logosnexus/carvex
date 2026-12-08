//! H-46/H-47: the carve phase must not re-read a candidate's window after the
//! parser's verdict is already decided.
//!
//! The image is built from real corpus heads cut inside their entropy/data
//! (the shape of `bench/perf/mk_trunc.py`): every truncated JPEG/PNG answers
//! `Need::More` on 8d98a3c and used to grow its window by doubling up to
//! `--max-size`, re-reading the whole prefix at every step.  A counting source
//! records the bytes the scanner actually asks for; the assertion is the H-46
//! acceptance bound, `1.25 x image + K x 256 KiB`.

mod common;

use carvex::io::ImageSource;
use carvex::scan::{run_scan, ScanContext, ScanInput, ScanMode};
use carvex::signatures::FileType;
use std::fs;
use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

const JPEG: &[u8] = include_bytes!("../bench/corpus/jpeg/jpeg_01_baseline_640x480.jpg");
const PNG: &[u8] = include_bytes!("../bench/corpus/png/png_02_rgb_800x600.png");
const IMAGE_BYTES: usize = 8 * 1024 * 1024;
const CANDIDATES: usize = 20;
const ALLOWANCE_PER_CANDIDATE: u64 = 256 * 1024;

/// Deterministic filler, so the fixture and its offsets do not depend on the
/// host RNG (the C.6A `p1` pitfall of H-46).
fn xorshift(state: &mut u64, out: &mut [u8]) {
    for byte in out {
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        *byte = (*state >> 24) as u8;
    }
}

fn truncated_png_head() -> Vec<u8> {
    let mut at = 8usize;
    while at + 8 <= PNG.len() {
        let len = u32::from_be_bytes([
            PNG[at],
            PNG[at + 1],
            PNG[at + 2],
            PNG[at + 3],
        ]) as usize;
        if PNG.get(at + 4..at + 8) == Some(b"IDAT") {
            let cut = at
                .saturating_add(4)
                .saturating_add(600)
                .min(PNG.len());
            return PNG[..cut].to_vec();
        }
        at = at.saturating_add(12).saturating_add(len);
    }
    PNG[..PNG.len() / 2].to_vec()
}

fn fixture() -> Vec<u8> {
    let jpeg = &JPEG[..JPEG.len() / 2];
    let png = truncated_png_head();
    let mut image = vec![0u8; IMAGE_BYTES];
    let slot = IMAGE_BYTES / CANDIDATES;
    let mut state = 0x2026_1207_0000_0001u64;
    for index in 0..CANDIDATES {
        let head = if index % 2 == 0 { jpeg } else { &png };
        let start = index * slot + 4096;
        let end = start + head.len();
        if end + 4096 >= IMAGE_BYTES {
            break;
        }
        image[start..end].copy_from_slice(head);
        let filler_end = (end + 64 * 1024).min(start + slot);
        xorshift(&mut state, &mut image[end..filler_end]);
    }
    image
}

struct CountingSource {
    data: Arc<Vec<u8>>,
    bytes: Arc<AtomicU64>,
    calls: Arc<AtomicU64>,
    largest: Arc<AtomicU64>,
}

impl ImageSource for CountingSource {
    fn len(&self) -> u64 {
        self.data.len() as u64
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let start = usize::try_from(offset).unwrap_or(usize::MAX);
        if start >= self.data.len() {
            return Ok(0);
        }
        let n = buf.len().min(self.data.len() - start);
        buf[..n].copy_from_slice(&self.data[start..start + n]);
        self.bytes.fetch_add(n as u64, Ordering::Relaxed);
        self.calls.fetch_add(1, Ordering::Relaxed);
        self.largest.fetch_max(n as u64, Ordering::Relaxed);
        Ok(n)
    }
}

#[test]
#[ignore = "H-46 red until H-47: the carve window grows on a decided verdict"]
fn truncated_candidates_do_not_read_more_than_the_allowance() {
    let data = fixture();
    let image_bytes = data.len() as u64;
    let bytes = Arc::new(AtomicU64::new(0));
    let calls = Arc::new(AtomicU64::new(0));
    let largest = Arc::new(AtomicU64::new(0));
    let source = CountingSource {
        data: Arc::new(data),
        bytes: Arc::clone(&bytes),
        calls: Arc::clone(&calls),
        largest: Arc::clone(&largest),
    };
    let dir = tempfile::tempdir().expect("temp output directory");
    let regions = Arc::new(Mutex::new(Vec::new()));
    let input = ScanInput {
        source: &source,
        image: "trunc.img",
        image_identity: None,
        image_len: image_bytes,
        volumes: &[],
        extra_extents: &[],
        out_dir: dir.path(),
        unreadable_regions: &regions,
        skip_unreadable: false,
        interrupt: None,
    };
    let mut opts = common::scan_options(FileType::all().to_vec(), ScanMode::Raw);
    opts.min_size = 1;
    opts.max_candidates = CANDIDATES as u64 + 16;
    let report = run_scan(&input, &opts, &ScanContext::default()).expect("scan completes");
    let read = bytes.load(Ordering::Relaxed);
    let allowed = image_bytes + image_bytes / 4 + CANDIDATES as u64 * ALLOWANCE_PER_CANDIDATE;
    assert!(
        read <= allowed,
        "H-46/H-47: read {read} bytes ({:.2}x of the {image_bytes}-byte image) > allowance {allowed}; \
         {} calls, largest {} bytes, {} candidates, {} carved",
        read as f64 / image_bytes as f64,
        calls.load(Ordering::Relaxed),
        largest.load(Ordering::Relaxed),
        report.stats.candidates,
        report.stats.carved,
    );
    assert!(report.stats.carved >= CANDIDATES, "fixture must carve its candidates");
    let written = fs::read_dir(dir.path()).expect("output dir").count();
    assert_eq!(written, report.stats.carved);
}

/// The gate compares output trees, so the digest must cover names as well as
/// bytes and must not depend on directory order.
fn tree_digest(root: &std::path::Path) -> String {
    use sha2::{Digest, Sha256};
    use std::collections::BTreeMap;
    let mut entries = BTreeMap::new();
    for entry in fs::read_dir(root).expect("output dir") {
        let entry = entry.expect("dir entry");
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = entry.file_name().into_string().expect("utf-8 name");
        let bytes = fs::read(&path).expect("read output");
        let digest = Sha256::digest(bytes);
        entries.insert(name, hex(&digest));
    }
    let mut hasher = Sha256::new();
    for (name, digest) in entries {
        hasher.update(name.as_bytes());
        hasher.update(b"\0");
        hasher.update(digest.as_bytes());
        hasher.update(b"\n");
    }
    hex(&hasher.finalize())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn output_tree_digest_is_order_independent_and_covers_names() {
    let root = tempfile::tempdir().expect("temp tree");
    let a = root.path().join("00001.jpeg");
    let b = root.path().join("00002.png");
    std::fs::write(&a, b"same bytes").expect("write a");
    std::fs::write(&b, b"same bytes").expect("write b");
    let first = tree_digest(root.path());
    std::fs::write(root.path().join("00003.pdf"), b"same bytes").expect("write c");
    let third = tree_digest(root.path());
    assert_ne!(first, third, "a new name must change the digest");
    std::fs::remove_file(root.path().join("00003.pdf")).expect("remove c");
    std::fs::rename(&a, root.path().join("renamed.jpeg")).expect("rename a");
    let renamed = tree_digest(root.path());
    assert_ne!(
        first, renamed,
        "renaming a file with identical bytes must change the digest"
    );
    assert_eq!(
        renamed,
        tree_digest(root.path()),
        "the digest of one tree must be stable"
    );
}
