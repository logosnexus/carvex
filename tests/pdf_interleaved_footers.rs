//! D-127: interleaved PDFs after `smart` stopped reaching across unrelated
//! bytes for a later footer.
//!
//! Layout `A0 B0 A1 B1` on a FAT32 volume with 4 KiB clusters, where each file
//! is a first fragment of one cluster and a short second fragment that holds
//! its objects, xref and trailer. Before D-127 the carve that starts at B's
//! head ran through A's footer and the zero slack up to B's own footer, and
//! the two footers inside that carve were what made B-06 look for the real
//! tail. `smart` now ends the carve at the first footer that no revision
//! follows, so a carve that ends at a footer another fragment may continue is
//! flagged by a bounded look past its end (`footer_follows_carve`).

mod common;

use common::{fat32_interleaved, pdf_with_cluster_split, scan_options, MemSource};
use lazare::fs;
use lazare::io::ImageSource;
use lazare::scan::{run_scan, ScanContext, ScanInput, ScanMode};
use lazare::signatures::{FileType, ValidationMode};
use std::sync::{Arc, Mutex};

const CLUSTER: usize = 4096;

/// What the scan wrote: offset, size, source and SHA-256 of each file.
type Written = Vec<(u64, u64, String, String)>;

fn scan(image: Vec<u8>, fragment_recovery: bool) -> Written {
    let src = MemSource::new(image);
    let fs_info = fs::detect(&src, src.len(), None, None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let ctx = ScanContext {
        argv: vec!["interleaved-footers-test".to_string()],
        ..Default::default()
    };
    let volumes = std::slice::from_ref(&fs_info);
    let regions = Arc::new(Mutex::new(Vec::new()));
    let input = ScanInput {
        source: &src,
        image: "interleaved.img",
        image_identity: None,
        image_len: src.len(),
        volumes,
        extra_extents: &[],
        out_dir: dir.path(),
        unreadable_regions: &regions,
        skip_unreadable: false,
        interrupt: None,
    };
    let mut opts = scan_options(vec![FileType::Pdf], ScanMode::Auto);
    opts.min_size = 1;
    opts.fragment_recovery = fragment_recovery;
    opts.validate = ValidationMode::Structure;
    let report = run_scan(&input, &opts, &ctx).unwrap();
    let mut written: Written = report
        .files
        .iter()
        .map(|f| (f.offset, f.size, f.source.to_string(), f.sha256.clone()))
        .collect();
    written.sort();
    written
}

/// Two distinct documents of one length: B is A with a byte changed in the
/// first fragment and/or in the second.
fn pair(first: bool, second: bool) -> (Vec<u8>, Vec<u8>) {
    let a = pdf_with_cluster_split(CLUSTER);
    let mut b = a.clone();
    if first {
        b[20] = b'X';
    }
    if second {
        b[CLUSTER + 2] = b'X';
    }
    assert_ne!(a, b, "the two documents must differ");
    (a, b)
}

/// A and B differ in both fragments. B's head followed by A's second fragment
/// is a well-formed PDF, with one footer, that is not B; B is recovered only
/// when B-06 is asked to look for the tail, which the footer that follows the
/// carve (B's own, after A's second fragment and the slack) decides.
#[test]
fn a_head_that_runs_into_another_files_footer_is_still_stitched() {
    let (a, b) = pair(true, true);
    let written = scan(fat32_interleaved(&a, &b, CLUSTER), true);
    for (name, doc) in [("A", &a), ("B", &b)] {
        let hash = lazare::util::sha256_hex(doc);
        let found = written.iter().find(|f| f.3 == hash);
        assert!(
            found.is_some(),
            "file {name} not recovered exactly: {written:#?}"
        );
        assert_eq!(
            found.map(|f| f.2.as_str()),
            Some("joined"),
            "file {name} is a B-06 join: {written:#?}"
        );
    }
}

/// Without fragment recovery the carve at B's head is one document: it ends
/// at the first footer that no revision follows (A's second fragment is B's
/// own here, the files differ in the first fragment only) instead of running
/// on across the slack to a second footer and holding two documents.
#[test]
fn a_carve_ends_at_the_first_footer_that_no_revision_follows() {
    let (a, b) = pair(true, false);
    let written = scan(fat32_interleaved(&a, &b, CLUSTER), false);
    let hash_b = lazare::util::sha256_hex(&b);
    assert!(
        written
            .iter()
            .any(|f| f.1 == b.len() as u64 && f.3 == hash_b),
        "B's head must carve exactly B: {written:#?}"
    );
    assert!(
        written.iter().all(|f| f.1 == b.len() as u64),
        "no carve may hold two documents: {written:#?}"
    );
}
