#![no_main]
use lazare::fs::ntfs;
use libfuzzer_sys::fuzz_target;

// D-153: the `$LogFile`, Volume Shadow Copy and `$UsnJrnl` readers behind
// `--metadata-history`, fed the same hostile bytes.
fuzz_target!(|data: &[u8]| {
    let _ = ntfs::history_parsers_fuzz(data);
});
