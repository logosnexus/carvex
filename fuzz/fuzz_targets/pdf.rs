#![no_main]
use lazare::signatures::PdfEofMode;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    for mode in [PdfEofMode::First, PdfEofMode::Last, PdfEofMode::Smart] {
        let _ = lazare::signatures::pdf::analyze(data, false, mode);
        let _ = lazare::signatures::pdf::analyze(data, true, mode);
    }
});
