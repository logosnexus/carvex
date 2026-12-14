//! D-139: an EWF-E01 set of ten or more segments opens.
//!
//! EWF names segments `.E01` to `.E99` and then `.EAA`, `.EAB` ... (libewf,
//! `EnCase`, FTK Imager). Before D-139 the reader decoded the two characters
//! after the first as base 36, so `.E10` meant segment 36 and a twelve-segment
//! set opened as `.E01`..`.E09` only, with a chunk-count error.

use carvex::image::fuzz_support::build_e01_with_chunk;
use carvex::image::E01Image;
use carvex::io::ImageSource;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const CHUNK: usize = 512;

/// Segment `n`'s extension in an upper-case `E` set.
fn extension(n: usize) -> String {
    if n < 100 {
        format!("E{n:02}")
    } else {
        let rest = n - 100;
        let letter = |v: usize| char::from(b'A' + u8::try_from(v % 26).unwrap());
        format!(
            "{}{}{}",
            char::from(b'E' + u8::try_from(rest / 676).unwrap()),
            letter(rest / 26),
            letter(rest)
        )
    }
}

/// Write a set of `segments` files, one 512-byte chunk each, and return the
/// media bytes and the path of every segment in order.
fn write_set(dir: &Path, segments: usize) -> (Vec<u8>, Vec<PathBuf>) {
    let media: Vec<u8> = (0..segments * CHUNK)
        .map(|i| u8::try_from((i * 7 + i / CHUNK * 13) % 251).unwrap())
        .collect();
    let total_sectors = (media.len() / 512) as u64;
    let mut paths = Vec::new();
    for (index, piece) in media.chunks(CHUNK).enumerate() {
        let number = index + 1;
        let mut segment = build_e01_with_chunk(piece, index % 2 == 0, CHUNK);
        segment[9..11].copy_from_slice(&u16::try_from(number).unwrap().to_le_bytes());
        // The volume section starts after the 13-byte header and one 76-byte
        // descriptor; every segment declares the whole media size.
        segment[89 + 16..89 + 24].copy_from_slice(&total_sectors.to_le_bytes());
        let path = dir.join(format!("case.{}", extension(number)));
        fs::write(&path, segment).unwrap();
        paths.push(path);
    }
    (media, paths)
}

fn read_all(image: &E01Image) -> Vec<u8> {
    let mut out = vec![0u8; usize::try_from(image.len()).unwrap()];
    let mut done = 0;
    while done < out.len() {
        let n = image.read_at(done as u64, &mut out[done..]).unwrap();
        assert!(n > 0, "short read at {done}");
        done += n;
    }
    out
}

#[test]
fn twelve_segments_open_from_the_first_and_from_e10() {
    let dir = tempfile::tempdir().unwrap();
    let (media, paths) = write_set(dir.path(), 12);
    assert!(paths[9].ends_with("case.E10"));
    for start in [&paths[0], &paths[9], &paths[11]] {
        let image = E01Image::open(start).unwrap();
        assert_eq!(image.len(), media.len() as u64, "{}", start.display());
        assert_eq!(read_all(&image), media, "{}", start.display());
    }
}

#[test]
fn a_set_past_e99_continues_at_eaa() {
    let dir = tempfile::tempdir().unwrap();
    let (media, paths) = write_set(dir.path(), 103);
    assert!(paths[98].ends_with("case.E99"));
    assert!(paths[99].ends_with("case.EAA"));
    assert!(paths[102].ends_with("case.EAD"));
    for start in [&paths[0], &paths[99], &paths[102]] {
        let image = E01Image::open(start).unwrap();
        assert_eq!(read_all(&image), media, "{}", start.display());
    }
}

#[test]
fn a_missing_segment_still_fails_instead_of_skipping_ahead() {
    let dir = tempfile::tempdir().unwrap();
    let (_, paths) = write_set(dir.path(), 12);
    fs::remove_file(&paths[10]).unwrap(); // case.E11
    let error = E01Image::open(&paths[0])
        .err()
        .expect("a gap must not open");
    assert!(
        format!("{error:#}").contains("chunks"),
        "unexpected error: {error:#}"
    );
}

#[test]
fn carvex_image_reads_a_twelve_segment_set_back_to_raw() {
    let dir = tempfile::tempdir().unwrap();
    let (media, paths) = write_set(dir.path(), 12);
    let out = dir.path().join("back.raw");
    let status = Command::new(env!("CARGO_BIN_EXE_carvex"))
        .arg("image")
        .arg(&paths[0])
        .arg("-o")
        .arg(&out)
        .arg("--no-banner")
        .status()
        .unwrap();
    assert!(status.success());
    assert_eq!(fs::read(&out).unwrap(), media);
}
