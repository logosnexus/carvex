//! `--max-fragments`: PNG files in three or more fragments, closed hop by hop
//! with the chunk CRC-32 (D-131). The default of 2 leaves B-06 as it was.

mod common;

use common::{
    chunk, fat32_first_free_offset_spc, fat32_volume_sectors_spc, scan_options, MemSource,
};
use flate2::write::ZlibEncoder;
use flate2::Compression;
use lazare::fs;
use lazare::io::ImageSource;
use lazare::scan::{run_scan, ScanContext, ScanInput, ScanMode, ScanReport};
use lazare::signatures::{FileType, ValidationMode, Validity};
use std::io::Write;
use std::sync::{Arc, Mutex};

const CLUSTER: usize = 4096;
const SECTORS: u32 = 4096;
const SPC: u8 = 8;

/// A deterministic RGB image: a gradient with pseudo-random noise, so the
/// deflate stream has no long runs and every cluster differs.
fn pixels(width: usize, height: usize, seed: u64) -> Vec<u8> {
    let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut raw = Vec::with_capacity((width * 3 + 1) * height);
    for y in 0..height {
        raw.push(0);
        for x in 0..width {
            for channel in 0..3usize {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                let noise = (state >> 33) as usize % 48;
                raw.push(u8::try_from((x * (channel + 1) + y * 2 + noise) % 256).unwrap());
            }
        }
    }
    raw
}

/// A PNG whose IDAT data is cut into chunks of `sizes` bytes (the last chunk
/// takes the rest, and `repeat` is used once `sizes` is used up).
fn png(width: usize, height: usize, seed: u64, sizes: &[usize], repeat: usize) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::new(6));
    encoder.write_all(&pixels(width, height, seed)).unwrap();
    let zlib = encoder.finish().unwrap();
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&u32::try_from(width).unwrap().to_be_bytes());
    ihdr.extend_from_slice(&u32::try_from(height).unwrap().to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    out.extend_from_slice(&chunk(b"IHDR", &ihdr));
    let mut rest = zlib.as_slice();
    let mut index = 0usize;
    while !rest.is_empty() {
        let want = sizes.get(index).copied().unwrap_or(repeat).min(rest.len());
        let (now, later) = rest.split_at(want);
        out.extend_from_slice(&chunk(b"IDAT", now));
        rest = later;
        index += 1;
    }
    out.extend_from_slice(&chunk(b"IEND", &[]));
    out
}

/// About 80 KiB: 20 clusters in 16 KiB chunks.
fn standard_png(seed: u64) -> Vec<u8> {
    png(220, 160, seed, &[], 16 * 1024)
}

/// Where the pieces of one file go: `(first cluster of the piece, clusters)`
/// for each piece, in file order, with `decoy` between them.
struct Layout {
    base: usize,
    /// First cluster of each piece after the first, relative to the end of
    /// the previous piece.
    gaps: Vec<usize>,
    /// Cluster index (in the file) where each piece after the first starts.
    cuts: Vec<usize>,
}

fn volume(file: &[u8], layout: &Layout, decoy: &[u8], extra: &[(usize, &[u8])]) -> Vec<u8> {
    let mut image = fat32_volume_sectors_spc(SECTORS, SPC);
    let first = fat32_first_free_offset_spc(SECTORS, SPC);
    let at = |cluster: usize| first + cluster * CLUSTER;
    let mut bounds = vec![0usize];
    bounds.extend(layout.cuts.iter().map(|c| c * CLUSTER));
    bounds.push(file.len());
    let mut cluster = layout.base;
    for (index, window) in bounds.windows(2).enumerate() {
        let piece = &file[window[0]..window[1]];
        image[at(cluster)..at(cluster) + piece.len()].copy_from_slice(piece);
        cluster += piece.len().div_ceil(CLUSTER);
        if let Some(&gap) = layout.gaps.get(index) {
            for g in 0..gap {
                let src = decoy
                    .get(g * CLUSTER..(g + 1) * CLUSTER)
                    .unwrap_or(&[0xA5; CLUSTER]);
                image[at(cluster + g)..at(cluster + g) + CLUSTER].copy_from_slice(src);
            }
            cluster += gap;
        }
    }
    for &(cluster, bytes) in extra {
        image[at(cluster)..at(cluster) + bytes.len()].copy_from_slice(bytes);
    }
    image
}

fn scan(image: Vec<u8>, tweak: impl FnOnce(&mut lazare::scan::ScanOptions)) -> ScanReport {
    let source = MemSource::new(image);
    let info = fs::detect(&source, source.len(), None, None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut opts = scan_options(vec![FileType::Png], ScanMode::Auto);
    opts.min_size = 1;
    opts.fragment_recovery = true;
    opts.validate = ValidationMode::Decode;
    opts.max_gap = 16;
    tweak(&mut opts);
    let regions = Arc::new(Mutex::new(Vec::new()));
    let volumes = std::slice::from_ref(&info);
    let input = ScanInput {
        source: &source,
        image: "chain.img",
        image_identity: None,
        image_len: source.len(),
        volumes,
        extra_extents: &[],
        out_dir: dir.path(),
        unreadable_regions: &regions,
        skip_unreadable: false,
        interrupt: None,
    };
    let report = run_scan(&input, &opts, &ScanContext::default()).unwrap();
    assert!(
        report.internal_errors.is_empty(),
        "{:?}",
        report.internal_errors
    );
    report
}

fn exact<'a>(report: &'a ScanReport, file: &[u8]) -> Option<&'a lazare::scan::CarvedFile> {
    let hash = lazare::util::sha256_hex(file);
    report.files.iter().find(|f| f.sha256 == hash)
}

fn chain_of(pieces: usize) -> Layout {
    match pieces {
        3 => Layout {
            base: 4,
            gaps: vec![3, 5],
            cuts: vec![7, 15],
        },
        4 => Layout {
            base: 4,
            gaps: vec![3, 5, 2],
            cuts: vec![5, 11, 17],
        },
        _ => unreachable!(),
    }
}

#[test]
fn three_and_four_fragment_pngs_are_assembled_exactly_only_when_asked() {
    let file = standard_png(1);
    assert!(file.len() > 18 * CLUSTER, "{}", file.len());
    let decoy = standard_png(99);
    for pieces in [3usize, 4] {
        let image = volume(&file, &chain_of(pieces), &decoy[5 * CLUSTER..], &[]);
        // B-06 as it was: a break inside the tail defeats the two-fragment join.
        let plain = scan(image.clone(), |_| {});
        assert!(
            exact(&plain, &file).is_none(),
            "{pieces} fragments: the default must not change"
        );
        // One fragment short of the file is not enough either.
        let short = scan(image.clone(), |o| o.max_fragments = pieces - 1);
        assert!(exact(&short, &file).is_none(), "{pieces} fragments");

        let report = scan(image, |o| o.max_fragments = pieces);
        let found = exact(&report, &file)
            .unwrap_or_else(|| panic!("{pieces} fragments not assembled: {:#?}", report.files));
        assert_eq!(found.source, "joined");
        assert_eq!(found.validity, Validity::Verified);
        assert_eq!(found.fragments.len(), pieces);
        let join = found.join.as_ref().expect("join evidence");
        assert_eq!(join.method, "png_chunk_crc");
        assert!(join.unique);
        let layout = chain_of(pieces);
        let first = fat32_first_free_offset_spc(SECTORS, SPC);
        assert_eq!(found.offset, (first + layout.base * CLUSTER) as u64);
        // Pieces are in physical order, whole clusters but the last, and add up.
        let total: u64 = found.fragments.iter().map(|f| f.len).sum();
        assert_eq!(total, file.len() as u64);
        for window in found.fragments.windows(2) {
            assert!(window[1].offset >= window[0].offset + window[0].len + CLUSTER as u64);
            assert_eq!(window[0].len % CLUSTER as u64, 0);
        }
        assert_eq!(found.fragments[0].offset, found.offset);
        // Exactly one such record, and nothing else claims to be a stitch.
        let stitched = report.files.iter().filter(|f| f.source == "joined").count();
        assert_eq!(stitched, 1, "{:#?}", report.files);
    }
}

#[test]
fn a_cut_exactly_on_a_chunk_boundary_is_assembled() {
    // The first IDAT chunk ends on the first cluster boundary, so the first
    // break leaves no failing chunk behind; the next one is inside a chunk.
    let first_idat = CLUSTER - 33 - 12;
    let file = png(220, 160, 3, &[first_idat], 16 * 1024);
    assert_eq!(
        file[33..37],
        u32::try_from(first_idat).unwrap().to_be_bytes()
    );
    let layout = Layout {
        base: 4,
        gaps: vec![4, 3],
        cuts: vec![1, 9],
    };
    let decoy = standard_png(7);
    let image = volume(&file, &layout, &decoy[3 * CLUSTER..], &[]);
    let report = scan(image, |o| o.max_fragments = 3);
    let found = exact(&report, &file)
        .unwrap_or_else(|| panic!("boundary chain not assembled: {:#?}", report.files));
    assert_eq!(found.fragments.len(), 3);
}

#[test]
fn a_duplicated_fragment_is_ambiguous_and_nothing_is_guessed() {
    let file = standard_png(2);
    // The middle piece (file clusters 7..15) sits at cluster 4 + 7 + 12 = 23.
    let layout = Layout {
        base: 4,
        gaps: vec![12, 4],
        cuts: vec![7, 15],
    };
    let decoy = standard_png(50);
    let alone = volume(&file, &layout, &decoy[5 * CLUSTER..], &[]);
    let found = scan(alone, |o| o.max_fragments = 3);
    assert!(
        exact(&found, &file).is_some(),
        "without the copy the chain is found: {:#?}",
        found.files
    );
    // A second, identical copy of the middle piece inside the first gap: both
    // copies close the first break and both reach the last piece.
    let middle = &file[7 * CLUSTER..15 * CLUSTER];
    let image = volume(&file, &layout, &decoy[5 * CLUSTER..], &[(13, middle)]);
    let report = scan(image, |o| o.max_fragments = 3);
    assert!(
        report.files.iter().all(|f| f.fragments.len() < 3),
        "an ambiguous chain must not be emitted: {:#?}",
        report.files
    );
}

#[test]
fn the_gap_and_fragment_limits_are_honoured() {
    let file = standard_png(4);
    let image = volume(&file, &chain_of(3), &standard_png(5)[CLUSTER..], &[]);
    // The first gap is 3 clusters, the second 5.
    let narrow = scan(image.clone(), |o| {
        o.max_fragments = 3;
        o.max_gap = 4;
    });
    assert!(exact(&narrow, &file).is_none(), "--max-gap 4 cannot span 5");
    let wide = scan(image, |o| {
        o.max_fragments = 3;
        o.max_gap = 5;
    });
    assert!(exact(&wide, &file).is_some(), "--max-gap 5 spans both gaps");
}

#[test]
fn files_the_two_fragment_join_handles_are_untouched() {
    // One file in two pieces, one contiguous: the chain stage must neither
    // change nor duplicate either.
    let a = standard_png(11);
    let b = standard_png(12);
    let two = Layout {
        base: 4,
        gaps: vec![3],
        cuts: vec![9],
    };
    let image = volume(&a, &two, &standard_png(13)[CLUSTER..], &[(60, &b)]);
    let plain = scan(image.clone(), |_| {});
    let chained = scan(image, |o| o.max_fragments = 4);
    let rows = |r: &ScanReport| serde_json::to_value(&r.files).unwrap();
    assert!(exact(&plain, &a).is_some() && exact(&plain, &b).is_some());
    assert_eq!(rows(&plain), rows(&chained));
    assert_eq!(
        serde_json::to_value(&plain.options)
            .unwrap()
            .get("max_fragments"),
        None
    );
    assert_eq!(
        serde_json::to_value(&chained.options).unwrap()["max_fragments"],
        4
    );
}

#[test]
fn a_chunk_interrupted_twice_is_left_alone() {
    // Both cuts fall inside one 64 KiB chunk: documented as not handled, and
    // it must fail closed rather than produce a different file.
    let file = png(220, 160, 6, &[], 64 * 1024);
    let layout = Layout {
        base: 4,
        gaps: vec![3, 5],
        cuts: vec![5, 9],
    };
    let image = volume(&file, &layout, &standard_png(8)[CLUSTER..], &[]);
    let report = scan(image, |o| o.max_fragments = 4);
    assert!(
        report.files.iter().all(|f| f.fragments.len() < 3),
        "{:#?}",
        report.files
    );
}

#[test]
fn cli_requires_the_flags_the_chain_depends_on() {
    let dir = tempfile::tempdir().unwrap();
    let image = dir.path().join("a.img");
    std::fs::write(&image, vec![0u8; 8192]).unwrap();
    let run = |args: &[&str]| {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_lazare"))
            .args(["scan", image.to_str().unwrap(), "-o"])
            .arg(dir.path().join(format!("o{}", args.join("_").len())))
            .args(["--no-fs", "--quiet"])
            .args(args)
            .output()
            .unwrap();
        (
            output.status.code(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    };
    let (code, err) = run(&["--fragment-max-pieces", "3"]);
    assert_eq!(code, Some(2), "{err}");
    assert!(err.contains("--recover fragments"), "{err}");
    let (code, err) = run(&["--recover=fragments", "--fragment-max-pieces", "3"]);
    assert_ne!(code, Some(0));
    assert!(err.contains("--validate decode"), "{err}");
    let (code, err) = run(&["--recover=fragments", "--fragment-max-pieces", "9"]);
    assert_eq!(code, Some(2), "{err}");
    let (code, err) = run(&[
        "--recover=fragments",
        "--fragment-max-pieces",
        "3",
        "--validate",
        "decode",
    ]);
    assert!(matches!(code, Some(0 | 3)), "{code:?} {err}");
}

mod robustness {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(24))]

        /// Whatever fills the free clusters, the chain stage terminates
        /// without a panic and only emits records whose bytes are the
        /// concatenation of their fragments.
        #[test]
        fn random_free_space_never_breaks_the_search(
            noise in proptest::collection::vec(any::<u8>(), 0..(40 * CLUSTER)),
            cut in 1usize..12,
        ) {
            let file = standard_png(21);
            let layout = Layout { base: 4, gaps: vec![2, 3], cuts: vec![cut, cut + 6] };
            let mut image = volume(&file, &layout, &standard_png(22)[CLUSTER..], &[]);
            let first = fat32_first_free_offset_spc(SECTORS, SPC);
            let at = first + 40 * CLUSTER;
            image[at..at + noise.len()].copy_from_slice(&noise);
            let report = scan(image, |o| o.max_fragments = 4);
            for f in report.files.iter().filter(|f| f.fragments.len() >= 3) {
                prop_assert_eq!(f.source.as_str(), "joined");
                let total: u64 = f.fragments.iter().map(|p| p.len).sum();
                prop_assert_eq!(total, f.size);
            }
        }
    }
}
