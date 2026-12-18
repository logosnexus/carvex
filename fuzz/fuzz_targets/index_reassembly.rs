#![no_main]
//! D-156: reassembly guided by a file's own index (ZIP central directory,
//! SQLite b-tree pages, MP4 sample table) over a volume whose every cluster
//! is free.

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    lazare::scan::fuzz_index_reassembly(data);
});
