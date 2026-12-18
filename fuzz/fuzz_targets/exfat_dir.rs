#![no_main]
//! Deleted exFAT directory entries from hostile boot sectors and volumes.
use lazare::fs::{exfat, MetadataLimits, DEFAULT_METADATA_LIMITS};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let mut limits = MetadataLimits {
        max_depth: 4,
        max_entries: 64,
        max_entry_bytes: 64 * 1024,
        max_name_bytes: 128,
        max_runlist_entries: 64,
        min_size: 32,
        max_work_bytes: 64 * 1024,
        max_mft_scan_bytes: 64 * 1024,
        ..DEFAULT_METADATA_LIMITS
    };
    limits.max_entry_bytes = limits.max_entry_bytes.min(data.len() as u64);
    let boot = data.get(..data.len().min(512)).unwrap_or(data);
    let _ = exfat::deleted_entries_fuzz(boot, data, &limits);
});
