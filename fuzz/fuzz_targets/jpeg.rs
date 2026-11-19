#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = lazare::signatures::jpeg::analyze(data, false);
    let _ = lazare::signatures::jpeg::analyze(data, true);
});
