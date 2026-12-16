//! H-48: 1,500 complete small PNGs must not make the carve phase read more
//! than half the image again. Discovery reads every byte once and the write
//! stage copies each carved file once; those two unavoidable streams are
//! subtracted, so the assertion isolates the analysis windows. The old 64 KiB
//! initial window read 64 KiB per candidate (1.5x the 64 MiB image); the H-48
//! 16 KiB PNG window and the delta growth keep the remainder below 0.5x.

mod common;

use lazare::io::ImageSource;
use lazare::scan::{run_scan, ScanContext, ScanInput, ScanMode, SyncMode};
use lazare::signatures::FileType;
use std::fs;
use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

const PNG: &[u8] = include_bytes!("../bench/corpus/png/png_05_1bit_400x300.png");
const IMAGE_BYTES: usize = 64 * 1024 * 1024;
const CANDIDATES: usize = 1_500;
const SLOT: usize = IMAGE_BYTES / CANDIDATES;

fn fixture() -> Vec<u8> {
    assert!(PNG.len() + 4096 < SLOT, "fixture slot too small");
    let mut image = vec![0u8; IMAGE_BYTES];
    for index in 0..CANDIDATES {
        let start = index * SLOT + 4096;
        image[start..start + PNG.len()].copy_from_slice(PNG);
    }
    image
}

#[derive(Clone, Copy)]
struct CountingSource<'a> {
    data: &'a [u8],
    bytes: &'a AtomicU64,
    calls: &'a AtomicU64,
    largest: &'a AtomicU64,
}

impl ImageSource for CountingSource<'_> {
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
fn small_png_windows_stay_under_half_the_image() {
    let data = fixture();
    let image_bytes = data.len() as u64;
    let bytes = AtomicU64::new(0);
    let calls = AtomicU64::new(0);
    let largest = AtomicU64::new(0);
    let source = CountingSource {
        data: &data,
        bytes: &bytes,
        calls: &calls,
        largest: &largest,
    };
    let dir = tempfile::tempdir().expect("temp output directory");
    let regions = Arc::new(Mutex::new(Vec::new()));
    let input = ScanInput {
        source: &source,
        image: "small-png.img",
        image_identity: None,
        image_len: image_bytes,
        volumes: &[],
        extra_extents: &[],
        out_dir: dir.path(),
        unreadable_regions: &regions,
        skip_unreadable: false,
        interrupt: None,
    };
    let mut opts = common::scan_options(vec![FileType::Png], ScanMode::Raw);
    opts.min_size = 1;
    opts.threads = 1;
    opts.sync = SyncMode::None;
    opts.max_candidates = CANDIDATES as u64 + 16;
    let report = run_scan(&input, &opts, &ScanContext::default()).expect("scan completes");

    let total = bytes.load(Ordering::Relaxed);
    let written = report.stats.bytes_written;
    let discovery = image_bytes;
    let carve = total.saturating_sub(discovery.saturating_add(written));
    let allowed = image_bytes / 2;
    assert!(
        carve <= allowed,
        "H-48: carve-phase reads {carve} bytes ({:.2}x of the {image_bytes}-byte image) \
         > allowance {allowed}; total {total}, discovery {discovery}, written {written}, \
         {} calls, largest {} bytes, {} candidates, {} carved",
        carve as f64 / image_bytes as f64,
        calls.load(Ordering::Relaxed),
        largest.load(Ordering::Relaxed),
        report.stats.candidates,
        report.stats.carved,
    );
    assert_eq!(
        report.stats.carved, CANDIDATES,
        "fixture must carve every small PNG"
    );
    let files = fs::read_dir(dir.path())
        .expect("output dir")
        .filter_map(std::result::Result::ok)
        .filter(|entry| entry.path().is_file())
        .count();
    assert_eq!(files, report.stats.carved, "one output per carved file");
}
