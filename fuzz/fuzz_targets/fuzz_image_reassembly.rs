#![no_main]
//! D-155: the incremental JPEG and PNG decoders and the boundary-match search
//! that `--image-reassembly` runs over the clusters after a head.

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    lazare::scan::fuzz_image_reassembly(data);
});
