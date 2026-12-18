#![no_main]
//! HTML report previews and EXIF reads on hostile carved bytes.
use lazare::html::{exif, thumb};
use lazare::signatures::FileType;
use libfuzzer_sys::fuzz_target;

/// Decode memory per preview, as small as a real run's bound allows.
const MAX_DECODE_MEMORY: u64 = 16 * 1024 * 1024;

fuzz_target!(|data: &[u8]| {
    let kind = if data.starts_with(&[0x89, b'P', b'N', b'G']) {
        FileType::Png
    } else {
        FileType::Jpeg
    };
    let _ = thumb::thumbnail(kind, data, 96, MAX_DECODE_MEMORY);
    let _ = exif::parse_jpeg(data);
});
