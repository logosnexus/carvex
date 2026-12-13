#![deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used)]
//! Backup boot sectors.
//!
//! Quick formats and stray writes often destroy sector 0 of a volume while the
//! copy kept by the format survives: FAT32 keeps one at sector 6, `exFAT` at
//! sector 12 of its backup boot region and NTFS in the volume's last sector.
//! A backup is read only when the primary boot sector identifies nothing, and
//! only a copy that is a boot sector of the same family and points back at
//! itself is trusted.

use crate::io::{read_vec_at, ImageSource};

/// A boot sector found at a backup location.
pub(super) struct BackupBoot {
    /// The 512 bytes of the backup boot sector.
    pub boot: Vec<u8>,
    /// Absolute image offset the copy was read from.
    pub at: u64,
}

/// True when `boot` carries some boot-sector content: an NTFS or `exFAT` name or a
/// non-zero bytes-per-sector field. A zeroed or wiped sector is not.
pub(super) fn boot_is_recognised(boot: &[u8]) -> bool {
    boot.get(3..7) == Some(b"NTFS")
        || super::exfat::looks_like_exfat(boot)
        || boot.get(0x0b..0x0d).is_some_and(|bps| bps != [0, 0])
}

fn read_sector(source: &dyn ImageSource, at: u64) -> Option<Vec<u8>> {
    if at.checked_add(512)? > source.len() {
        return None;
    }
    read_vec_at(source, at, 512).ok()
}

fn le16(buf: &[u8], off: usize) -> u16 {
    buf.get(off..off.saturating_add(2))
        .and_then(|b| <[u8; 2]>::try_from(b).ok())
        .map_or(0, u16::from_le_bytes)
}

/// Look for a usable backup boot sector of the volume that starts at `offset`
/// and spans `volume_len` bytes (a partition length, or the rest of the image).
pub(super) fn find_backup_boot(
    source: &dyn ImageSource,
    offset: u64,
    volume_len: u64,
) -> Option<BackupBoot> {
    // FAT32: the BPB names its own backup sector, and 6 is the universal value.
    if let Some(at) = offset.checked_add(6 * 512) {
        if let Some(boot) = read_sector(source, at) {
            if super::looks_like_fat32(&boot) && le16(&boot, 0x32) == 6 {
                return Some(BackupBoot { boot, at });
            }
        }
    }
    // exFAT: sector 12 of the volume, with the sector size taken from the copy.
    for shift in 9u32..=12 {
        let Some(at) = offset.checked_add(12u64 << shift) else {
            continue;
        };
        if let Some(boot) = read_sector(source, at) {
            if super::exfat::looks_like_exfat(&boot)
                && boot.get(0x6C).copied().map(u32::from) == Some(shift)
            {
                return Some(BackupBoot { boot, at });
            }
        }
    }
    // NTFS: the very last sector of the volume (or the one past the counted
    // sectors, when the caller passes the length the boot sector declared).
    for tail in [volume_len.checked_sub(512), Some(volume_len)]
        .into_iter()
        .flatten()
    {
        let Some(at) = offset.checked_add(tail) else {
            continue;
        };
        if let Some(boot) = read_sector(source, at) {
            if boot.get(3..7) == Some(b"NTFS")
                && boot.get(510..512) == Some(&[0x55, 0xAA])
                && le16(&boot, 0x0b) >= 512
            {
                return Some(BackupBoot { boot, at });
            }
        }
    }
    None
}
