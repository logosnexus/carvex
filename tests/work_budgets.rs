//! H-09: deterministic work limits and the wall-clock safety net must produce
//! coded warnings, a partial report and `nondeterministic_stop` only for time.

mod common;

use carvex::io::ImageSource;
use carvex::scan::{run_scan, ScanContext, ScanInput, ScanMode, ScanReport};
use carvex::signatures::FileType;
use common::{scan_options, MemSource, JPEG_1X1};
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn run_raw(image: Vec<u8>, opts: &carvex::scan::ScanOptions) -> anyhow::Result<ScanReport> {
    let source = MemSource::new(image);
    let dir = tempfile::tempdir()?;
    let regions = Arc::new(Mutex::new(Vec::new()));
    let input = ScanInput {
        source: &source,
        image: "work-budgets.img",
        image_identity: None,
        image_len: source.len(),
        volumes: &[],
        extra_extents: &[],
        out_dir: dir.path(),
        unreadable_regions: &regions,
        skip_unreadable: false,
        interrupt: None,
    };
    run_scan(&input, opts, &ScanContext::default())
}

fn assert_code(report: &ScanReport, code: &str) {
    assert!(
        report
            .warnings
            .iter()
            .any(|w| { w.code == code && w.incomplete() }),
        "expected incomplete warning {code}, got {:?}",
        report.warnings
    );
}

#[test]
fn candidate_limit_keeps_a_deterministic_prefix() {
    let mut image = JPEG_1X1.to_vec();
    image.extend_from_slice(&[0u8; 512]);
    image.extend_from_slice(JPEG_1X1);
    let mut opts = scan_options(vec![FileType::Jpeg], ScanMode::Raw);
    opts.min_size = 1;
    opts.max_candidates = 1;
    opts.threads = 1;

    let report = run_raw(image, &opts).unwrap();
    assert_code(&report, "CANDIDATE_LIMIT");
    assert_eq!(
        report.files.len(),
        1,
        "only the in-quota candidate is written"
    );
    assert!(!report.nondeterministic_stop);
}

#[test]
fn work_limit_skips_an_oversized_candidate() {
    let mut image = JPEG_1X1[..2].to_vec();
    image.extend_from_slice(&[0xff, 0xfe]);
    image.extend_from_slice(&4100u16.to_be_bytes());
    image.extend_from_slice(&vec![b'C'; 4098]);
    image.extend_from_slice(&JPEG_1X1[2..]);

    let mut opts = scan_options(vec![FileType::Jpeg], ScanMode::Raw);
    opts.min_size = 1;
    opts.max_work_per_candidate = 1024;

    let report = run_raw(image, &opts).unwrap();
    assert_code(&report, "WORK_LIMIT");
    assert!(report.files.is_empty());
    assert!(!report.nondeterministic_stop);
}

#[test]
fn output_limit_stops_after_the_last_file_that_fits() {
    let mut image = JPEG_1X1.to_vec();
    image.extend_from_slice(&[0u8; 512]);
    image.extend_from_slice(JPEG_1X1);
    let mut opts = scan_options(vec![FileType::Jpeg], ScanMode::Raw);
    opts.min_size = 1;
    opts.max_output = JPEG_1X1.len() as u64;
    opts.threads = 1;

    let report = run_raw(image, &opts).unwrap();
    assert_code(&report, "OUTPUT_LIMIT");
    assert_eq!(report.files.len(), 1, "only the file that fits is written");
    assert_eq!(report.stats.bytes_written, JPEG_1X1.len() as u64);
    assert!(!report.nondeterministic_stop);
}

/// L6/H-45: pin the number of candidates reported as skipped once the
/// `--max-output` limit is reached. The existing test above pins the file
/// count and the coded warning; this one pins `skipped_output` itself.
#[test]
fn output_limit_reports_the_skipped_candidate_count() {
    let mut image = JPEG_1X1.to_vec();
    for _ in 0..2 {
        image.extend_from_slice(&[0u8; 512]);
        image.extend_from_slice(JPEG_1X1);
    }
    let mut opts = scan_options(vec![FileType::Jpeg], ScanMode::Raw);
    opts.min_size = 1;
    opts.max_output = JPEG_1X1.len() as u64;
    opts.threads = 1;

    let report = run_raw(image, &opts).unwrap();
    assert_code(&report, "OUTPUT_LIMIT");
    assert_eq!(report.files.len(), 1, "only the file that fits is written");
    let warning = report
        .warnings
        .iter()
        .find(|warning| warning.code == "OUTPUT_LIMIT")
        .expect("OUTPUT_LIMIT warning");
    assert!(
        warning.message.contains("2 candidate(s) were not written"),
        "skipped candidate count changed: {}",
        warning.message
    );
}

#[test]
fn wall_clock_budget_flags_partial_results_as_nondeterministic() {
    let mut opts = scan_options(vec![FileType::Jpeg], ScanMode::Raw);
    opts.min_size = 1;
    opts.time_budget = Duration::from_nanos(1);

    let report = run_raw(JPEG_1X1.to_vec(), &opts).unwrap();
    assert_code(&report, "TIME_LIMIT");
    assert!(report.nondeterministic_stop);
    assert!(report.files.is_empty());
}

/// A source that sleeps on every read so the wall-clock budget expires after
/// some work has started but before a chunk finishes.
struct SlowSource {
    len: u64,
}

impl ImageSource for SlowSource {
    fn len(&self) -> u64 {
        self.len
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> std::io::Result<usize> {
        std::thread::sleep(Duration::from_millis(2));
        if offset >= self.len {
            return Ok(0);
        }
        let n = buf
            .len()
            .min((self.len - offset).min(usize::MAX as u64) as usize);
        buf[..n].fill(0);
        Ok(n)
    }
}

#[test]
fn time_budget_reports_only_finished_scan_bytes() {
    let source = SlowSource {
        len: 8 * 1024 * 1024,
    };
    let dir = tempfile::tempdir().unwrap();
    let regions = Arc::new(Mutex::new(Vec::new()));
    let input = ScanInput {
        source: &source,
        image: "slow.img",
        image_identity: None,
        image_len: source.len(),
        volumes: &[],
        extra_extents: &[],
        out_dir: dir.path(),
        unreadable_regions: &regions,
        skip_unreadable: false,
        interrupt: None,
    };
    let mut opts = scan_options(vec![FileType::Jpeg], ScanMode::Raw);
    opts.chunk_size = 64 * 1024;
    // 50 ms leaves ample room for test startup after the stop clock starts,
    // so at least one 2 ms read finishes; 128 chunks need 256 ms, so the
    // scan still stops well short of full coverage. A 1 ms budget could
    // expire during setup under full-suite load and credit nothing.
    opts.time_budget = Duration::from_millis(50);
    opts.threads = 1;
    let report = run_scan(&input, &opts, &ScanContext::default()).unwrap();
    assert_code(&report, "TIME_LIMIT");
    assert!(report.nondeterministic_stop);
    assert!(!report.interrupted);
    assert!(
        report.bytes_scanned < source.len(),
        "time-budget stop claimed full coverage: {} of {}",
        report.bytes_scanned,
        source.len()
    );
    assert!(
        report.bytes_scanned > 0,
        "time-budget stop reported no scanned bytes"
    );
    // duration_ms truncates the elapsed time to whole milliseconds, so the
    // exact rate lies between scanned/(duration+1) and scanned/duration.
    let ms = report.duration_ms.max(1) as f64 / 1000.0;
    let lo = report.bytes_scanned as f64 / (ms + 0.001) / (1024.0 * 1024.0);
    let hi = report.bytes_scanned as f64 / ms / (1024.0 * 1024.0);
    assert!(
        report.throughput_mib_s >= lo - 1.0 && report.throughput_mib_s <= hi + 1.0,
        "throughput {} does not match {} bytes / {} ms",
        report.throughput_mib_s,
        report.bytes_scanned,
        report.duration_ms
    );
}

#[test]
fn completed_scan_keeps_full_coverage() {
    let mut image = JPEG_1X1.to_vec();
    image.resize(512 * 1024, 0);
    let mut opts = scan_options(vec![FileType::Jpeg], ScanMode::Raw);
    opts.min_size = 1;
    opts.time_budget = Duration::from_secs(5);
    let report = run_raw(image.clone(), &opts).unwrap();
    assert!(!report.nondeterministic_stop);
    assert_eq!(report.bytes_scanned, image.len() as u64);
}
