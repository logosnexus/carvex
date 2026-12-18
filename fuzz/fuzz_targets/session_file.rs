#![no_main]
//! `--resume FILE`: hostile session files against a small image. The image
//! and the discovery match the seed in `corpus/session_file`, so mutations
//! of the seed get past the fingerprint and reach the candidate checks.
use lazare::fs::fat32::SliceSource;
use lazare::session::{load_from_reader, Discovery};
use libfuzzer_sys::fuzz_target;
use std::path::Path;
use std::sync::OnceLock;

const IMAGE_LEN: usize = 64 * 1024;
const JFIF: &[u8] = &[0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46, 0x49, 0x46, 0x00];

fn image() -> &'static [u8] {
    static IMAGE: OnceLock<Vec<u8>> = OnceLock::new();
    IMAGE.get_or_init(|| {
        let mut image = vec![0u8; IMAGE_LEN];
        image[4096..4096 + JFIF.len()].copy_from_slice(JFIF);
        image
    })
}

fuzz_target!(|data: &[u8]| {
    let image = image();
    let source = SliceSource { data: image };
    let current = Discovery {
        mode: "raw".to_string(),
        types: vec!["jpeg".to_string(), "png".to_string()],
        align: "None".to_string(),
        chunk_size: 4 * 1024 * 1024,
        max_candidates: 1_000_000,
        extents: vec![(0, IMAGE_LEN as u64)],
        volumes: Vec::new(),
    };
    let _ = load_from_reader(
        data,
        Path::new("fuzz.session"),
        &source,
        IMAGE_LEN as u64,
        &current,
    );
});
