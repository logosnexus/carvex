use super::*;

fn options(max_size: u64, max_memory: u64, max_output: u64) -> ScanOptions {
    ScanOptions {
        max_size,
        max_memory,
        max_output,
        ..ScanOptions::default()
    }
}

const MIB: u64 = 1024 * 1024;

/// D-151: the per-entry cap is the `--max-size` the user passed. A 600 MiB
/// value used to be cut to 64 MiB for NTFS and 512 MiB elsewhere by constants.
#[test]
fn d151_entry_cap_follows_max_size() {
    let (limits, source) = metadata_limits(&options(600 * MIB, 8 * 1024 * MIB, 0), 0);
    assert_eq!(limits.max_entry_bytes, 600 * MIB);
    assert_eq!(source, CapSource::Size);
    let (limits, _) = metadata_limits(&ScanOptions::default(), 0);
    assert_eq!(limits.max_entry_bytes, 64 * MIB);
}

/// D-151: memory and output can only lower the cap, and the flag that did is
/// the one the warning names.
#[test]
fn d151_memory_and_output_lower_the_cap_and_are_named() {
    let (limits, source) = metadata_limits(&options(600 * MIB, 256 * MIB, 0), 0);
    assert_eq!(limits.max_entry_bytes, 256 * MIB);
    assert_eq!(source, CapSource::Memory);
    assert_eq!(source.flag(), "--max-memory");
    assert_eq!(source.warning_code(), "METADATA_MEMORY_LIMIT");

    let (limits, source) = metadata_limits(&options(600 * MIB, 8 * 1024 * MIB, 100 * MIB), 0);
    assert_eq!(limits.max_entry_bytes, 100 * MIB);
    assert_eq!(source, CapSource::Output);
    assert_eq!(source.warning_code(), "METADATA_TRUNCATED_BY_LIMITS");
}

/// D-151: `0` means unlimited for memory and output; neither lowers the cap.
#[test]
fn d151_unlimited_memory_and_output_leave_max_size_alone() {
    let (limits, source) = metadata_limits(&options(600 * MIB, 0, 0), 0);
    assert_eq!(limits.max_entry_bytes, 600 * MIB);
    assert_eq!(source, CapSource::Size);
}

/// D-151: the container cache is charged to `--max-memory`, as in the scan.
#[test]
fn d151_container_cache_is_charged_to_the_memory_budget() {
    let (limits, source) = metadata_limits(&options(600 * MIB, 512 * MIB, 0), 100 * MIB);
    assert_eq!(limits.max_entry_bytes, 412 * MIB);
    assert_eq!(source, CapSource::Memory);
    // A cache larger than the budget cannot make the cap wrap around.
    let (limits, _) = metadata_limits(&options(600 * MIB, 64 * MIB, 0), 10_000 * MIB);
    assert_eq!(limits.max_entry_bytes, 0);
}
