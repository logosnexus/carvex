//! D-143 (review of 0b9a2e6, LZ-01/LZ-02): VHD and VMDK metadata obeys the
//! caller's container limits like E01 does (H-55). A hostile declaration is
//! a typed error charged before any allocation, and the cooperative stop
//! check ends the open.

use std::fs;
use std::path::{Path, PathBuf};

use lazare::image::fuzz_support::{build_vhd_dynamic, build_vmdk_sparse};
use lazare::image::{
    open_image_with_options, ContainerLimits, InputFormat, OpenOptions, OpenStopped,
};

fn tmp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("lazare_d143_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn options(max_bytes: u64) -> OpenOptions {
    OpenOptions {
        container: ContainerLimits {
            max_bytes,
            ..ContainerLimits::default()
        },
        ..OpenOptions::default()
    }
}

fn checksum(buf: &mut [u8], at: usize) {
    buf[at..at + 4].fill(0);
    let sum: u64 = buf.iter().map(|b| u64::from(*b)).sum();
    buf[at..at + 4].copy_from_slice(&(!(sum as u32)).to_be_bytes());
}

fn vhd_footer(current_size: u64) -> Vec<u8> {
    let mut footer = vec![0u8; 512];
    footer[..8].copy_from_slice(b"conectix");
    footer[16..24].copy_from_slice(&512u64.to_be_bytes());
    footer[48..56].copy_from_slice(&current_size.to_be_bytes());
    footer[60..64].copy_from_slice(&3u32.to_be_bytes());
    checksum(&mut footer, 64);
    footer
}

/// A dynamic VHD whose BAT declares `entries` entries (all unallocated) for a
/// disk of `current_size` bytes in 512-byte blocks.
fn vhd_with_bat(dir: &Path, entries: u32, current_size: u64) -> PathBuf {
    let path = dir.join("bat.vhd");
    let mut out = vhd_footer(current_size);
    let mut header = vec![0u8; 1024];
    header[..8].copy_from_slice(b"cxsparse");
    header[8..16].copy_from_slice(&u64::MAX.to_be_bytes());
    header[16..24].copy_from_slice(&1536u64.to_be_bytes());
    header[24..28].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    header[28..32].copy_from_slice(&entries.to_be_bytes());
    header[32..36].copy_from_slice(&512u32.to_be_bytes());
    checksum(&mut header, 36);
    out.extend_from_slice(&header);
    out.resize(1536 + entries as usize * 4, 0xff);
    out.extend_from_slice(&vhd_footer(current_size));
    fs::write(&path, out).unwrap();
    path
}

/// LZ-01: the BAT the disk size needs is charged to `max_bytes` before it is
/// read. 1 Mi entries need 8 MiB of open-time metadata, over a 1 MiB budget.
#[test]
fn d143_vhd_bat_is_charged_to_the_budget() {
    let dir = tmp_dir("vhd_budget");
    let entries = 1u32 << 20;
    let path = vhd_with_bat(&dir, entries, u64::from(entries) * 512);
    let error = open_image_with_options(&path, InputFormat::Vhd, &options(1024 * 1024))
        .err()
        .expect("a BAT over the budget must not open");
    let message = format!("{error:#}");
    assert!(
        message.contains("VHD block allocation table") && message.contains("--max-memory"),
        "unexpected error: {message}"
    );
    // The same image opens when the budget allows it.
    let image = open_image_with_options(&path, InputFormat::Vhd, &options(64 * 1024 * 1024))
        .expect("a BAT inside the budget opens");
    assert_eq!(image.len, u64::from(entries) * 512);
}

/// LZ-01: a declared entry count far above what the disk size needs is only
/// an upper bound; the open reads the needed entries and stays inside a tiny
/// budget.
#[test]
fn d143_vhd_reads_only_the_needed_entries() {
    let dir = tmp_dir("vhd_needed");
    let path = vhd_with_bat(&dir, 1 << 20, 4096);
    let image = open_image_with_options(&path, InputFormat::Vhd, &options(1024))
        .expect("eight needed entries fit a 1 KiB budget");
    assert_eq!(image.len, 4096);
}

/// LZ-01: the open polls the caller's stop check.
#[test]
fn d143_vhd_open_honours_the_stop_check() {
    let dir = tmp_dir("vhd_stop");
    let path = dir.join("stop.vhd");
    fs::write(&path, build_vhd_dynamic(&[0x5a; 4096])).unwrap();
    let stopping = OpenOptions {
        container: ContainerLimits {
            stop: Some(Box::new(|| true)),
            ..ContainerLimits::default()
        },
        ..OpenOptions::default()
    };
    let error = open_image_with_options(&path, InputFormat::Vhd, &stopping)
        .err()
        .expect("a stopped open must fail");
    assert!(
        error.downcast_ref::<OpenStopped>().is_some(),
        "expected OpenStopped, got {error:#}"
    );
}

/// A monolithicSparse VMDK whose header declares a descriptor of
/// `descriptor_sectors` sectors at sector 1. The file is long enough to hold
/// it, so only the size cap can refuse it.
fn vmdk_with_descriptor(dir: &Path, descriptor_sectors: u64) -> PathBuf {
    let path = dir.join("desc.vmdk");
    let mut out = build_vmdk_sparse(&[0x33; 8192]);
    out[36..44].copy_from_slice(&descriptor_sectors.to_le_bytes());
    let needed = 512 + descriptor_sectors as usize * 512;
    if out.len() < needed {
        out.resize(needed, 0);
    }
    fs::write(&path, out).unwrap();
    path
}

/// LZ-02: an embedded descriptor larger than 1 MiB is refused before it is
/// read, whatever the budget.
#[test]
fn d143_vmdk_embedded_descriptor_is_capped() {
    let dir = tmp_dir("vmdk_cap");
    let path = vmdk_with_descriptor(&dir, 4096);
    let error = open_image_with_options(&path, InputFormat::Vmdk, &options(0))
        .err()
        .expect("a 2 MiB embedded descriptor must not open");
    let message = format!("{error:#}");
    assert!(
        message.contains("embedded descriptor") && message.contains("limit"),
        "unexpected error: {message}"
    );
}

/// LZ-02: the embedded descriptor is charged to `max_bytes`.
#[test]
fn d143_vmdk_descriptor_is_charged_to_the_budget() {
    let dir = tmp_dir("vmdk_budget");
    let path = vmdk_with_descriptor(&dir, 1);
    let error = open_image_with_options(&path, InputFormat::Vmdk, &options(512))
        .err()
        .expect("a descriptor over the budget must not open");
    let message = format!("{error:#}");
    assert!(
        message.contains("VMDK embedded descriptor") && message.contains("--max-memory"),
        "unexpected error: {message}"
    );
    open_image_with_options(&path, InputFormat::Vmdk, &options(1024 * 1024))
        .expect("the same descriptor opens inside the budget");
}
