#![no_main]
//! `--config FILE`: hostile TOML checked against the `scan` options.
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(text) = std::str::from_utf8(data) {
        let _ = lazare::cli::config_fuzz(text);
    }
});
