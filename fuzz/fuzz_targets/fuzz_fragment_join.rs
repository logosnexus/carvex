#![no_main]
//! H-14: B-06 fragment-join reads, analysis, validation and budget accounting.
//! D-152: also the footer search and the lengths that heads declare.

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    lazare::scan::fuzz_fragment_join(data);
    lazare::scan::fuzz_fragment_footers(data);
    lazare::scan::fuzz_png_crc_oracle(data);
});
