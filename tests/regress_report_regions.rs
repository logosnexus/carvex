//! D-193 (B8): unreadable regions found after the carve-time snapshot are
//! still in the report.

mod common;

use common::{png_1x1, scan_options};
use lazare::image::{RegionLog, UnreadableRegion};
use lazare::io::ImageSource;
use lazare::scan::{run_scan, ScanContext, ScanInput, ScanMode};
use lazare::signatures::FileType;
use std::io;

/// A source whose sector at `flaky` reads fine during the scan and fails on
/// the short re-read that output writing makes. It logs the failure as
/// `PolicySource` does under `--on-read-error zero`.
struct FailsOnRewrite {
    data: Vec<u8>,
    flaky: u64,
    log: RegionLog,
}

impl ImageSource for FailsOnRewrite {
    fn len(&self) -> u64 {
        self.data.len() as u64
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let start = usize::try_from(offset).unwrap();
        if start >= self.data.len() {
            return Ok(0);
        }
        let n = buf.len().min(self.data.len() - start);
        buf[..n].copy_from_slice(&self.data[start..start + n]);
        if offset == self.flaky && n < 4096 {
            buf[..n].fill(0);
            self.log.lock().unwrap().push(UnreadableRegion {
                offset,
                len: n as u64,
                reason: "io_error".to_string(),
                detail: None,
            });
        }
        Ok(n)
    }
}

#[test]
fn d193_regions_found_while_writing_are_reported() {
    let mut image = vec![0u8; 8192];
    image.extend(png_1x1());
    image.resize(65536, 0);
    let dir = tempfile::tempdir().unwrap();
    let log = RegionLog::default();
    let source = FailsOnRewrite {
        data: image.clone(),
        flaky: 8192,
        log: log.clone(),
    };
    let mut opts = scan_options(vec![FileType::Png], ScanMode::Raw);
    opts.min_size = 1;
    let input = ScanInput {
        source: &source,
        image: "flaky.img",
        image_identity: None,
        image_len: u64::try_from(image.len()).unwrap(),
        volumes: &[],
        extra_extents: &[],
        out_dir: dir.path(),
        unreadable_regions: &log,
        skip_unreadable: false,
        interrupt: None,
    };
    let report = run_scan(&input, &opts, &ScanContext::default()).unwrap();
    assert!(
        !log.lock().unwrap().is_empty(),
        "the write re-read must fail"
    );
    assert_eq!(report.unreadable_regions.len(), 1, "{report:?}");
    assert_eq!(report.unreadable_regions[0].offset, 8192);
}
