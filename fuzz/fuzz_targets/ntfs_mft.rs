#![no_main]
use lazare::io::ImageSource;
use libfuzzer_sys::fuzz_target;

#[path = "common.rs"]
mod common;

fuzz_target!(|data: &[u8]| {
    let image = common::ntfs_image(data);
    let src = common::MemSource::new(image);
    let _ = lazare::fs::probe(&src, 0, src.len(), None, None);
});
