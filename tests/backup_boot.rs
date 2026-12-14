//! D-135 (review bug 5): the NTFS backup boot sector is the last sector of
//! its own volume.  During detection the volume length is the partition
//! length, so the sector right after it belongs to the next partition and
//! must never be taken for a backup.

mod common;

use carvex::fs;
use common::{mbr_image, MemSource};

const BPS: usize = 512;

/// An NTFS boot sector declaring `total_sectors` (the volume holds one more:
/// the backup copy).
fn ntfs_boot(total_sectors: u64) -> Vec<u8> {
    let mut boot = vec![0u8; BPS];
    boot[0..3].copy_from_slice(&[0xEB, 0x52, 0x90]);
    boot[3..11].copy_from_slice(b"NTFS    ");
    boot[0x0B..0x0D].copy_from_slice(&512u16.to_le_bytes());
    boot[0x0D] = 8;
    boot[0x15] = 0xF8;
    boot[0x28..0x30].copy_from_slice(&total_sectors.to_le_bytes());
    boot[0x30..0x38].copy_from_slice(&4u64.to_le_bytes());
    boot[0x38..0x40].copy_from_slice(&8u64.to_le_bytes());
    boot[0x40] = 0xF6;
    boot[0x44] = 1;
    boot[510..512].copy_from_slice(&[0x55, 0xAA]);
    boot
}

#[test]
fn an_empty_partition_before_ntfs_does_not_borrow_its_boot_sector() {
    // The standard Windows layout: an unformatted MSR right before C:
    // (partition indexes in a `VolumeSet` are one-based).
    let msr = vec![0u8; 64 * BPS];
    let mut c_drive = vec![0u8; 64 * BPS];
    c_drive[..BPS].copy_from_slice(&ntfs_boot(63));
    let image = mbr_image(&[(64, 0x0C, &msr), (128, 0x07, &c_drive)]);
    let source = MemSource::new(image.clone());
    let set = fs::detect_all(&source, image.len() as u64).unwrap();
    assert!(
        set.volumes.iter().all(|v| v.partition_index != Some(1)),
        "the empty partition was detected through C:'s boot sector"
    );
    let msr_errors: Vec<_> = set
        .errors
        .iter()
        .filter(|e| e.partition_index == 1)
        .map(|e| e.reason.clone())
        .collect();
    assert!(msr_errors.is_empty(), "{msr_errors:?}");
    assert!(set.unsupported.iter().any(|p| p.index == 1));
}

#[test]
fn an_ntfs_backup_is_used_only_when_it_points_back_at_itself() {
    // 64-sector partition: the copy sits in its last sector (63).
    let mut volume = vec![0u8; 64 * BPS];
    volume[63 * BPS..64 * BPS].copy_from_slice(&ntfs_boot(63));
    let image = mbr_image(&[(64, 0x07, &volume)]);
    let source = MemSource::new(image.clone());
    let offset = 64 * BPS as u64;
    let len = image.len() as u64;
    // Whether or not the rest of the volume parses, detection reaches the
    // copy and names it.
    let found = fs::probe_backup(&source, offset, 64 * BPS as u64, len, (None, None));
    match found {
        Ok(Some(info)) => assert_eq!(
            info.details.get("boot_sector").map(String::as_str),
            Some(format!("backup at byte {}", offset + 63 * BPS as u64).as_str())
        ),
        Ok(None) => panic!("a self-describing copy in the last sector was not found"),
        Err(error) => assert!(
            format!("{error:#}").contains(&format!("at byte {}", offset + 63 * BPS as u64)),
            "{error:#}"
        ),
    }
    // A copy whose sector count points elsewhere is not trusted.
    let mut wrong = volume.clone();
    wrong[63 * BPS..64 * BPS].copy_from_slice(&ntfs_boot(40));
    let image = mbr_image(&[(64, 0x07, &wrong)]);
    let source = MemSource::new(image.clone());
    assert!(matches!(
        fs::probe_backup(
            &source,
            offset,
            64 * BPS as u64,
            image.len() as u64,
            (None, None)
        ),
        Ok(None)
    ));
}
