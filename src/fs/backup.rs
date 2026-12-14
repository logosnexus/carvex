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

fn le64(buf: &[u8], off: usize) -> u64 {
    buf.get(off..off.saturating_add(8))
        .and_then(|b| <[u8; 8]>::try_from(b).ok())
        .map_or(0, u64::from_le_bytes)
}

/// Where the volume that starts at `offset` may end, for the backup search.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum VolumeEnd {
    /// `volume_len` bounds the volume (a partition, or the rest of the
    /// image): nothing at or past `offset + volume_len` belongs to it.
    Bound,
    /// `volume_len` is the length the boot sector declared (NTFS counts one
    /// sector fewer than the volume holds), so the NTFS copy may sit exactly
    /// at `offset + volume_len`.
    Declared,
}

/// Look for a usable backup boot sector of the volume that starts at `offset`
/// and spans `volume_len` bytes (see [`VolumeEnd`]).
pub(super) fn find_backup_boot(
    source: &dyn ImageSource,
    offset: u64,
    volume_len: u64,
    end: VolumeEnd,
) -> Option<BackupBoot> {
    let limit = offset.saturating_add(volume_len);
    let inside = |at: u64| match end {
        VolumeEnd::Bound => at.checked_add(512).is_some_and(|stop| stop <= limit),
        VolumeEnd::Declared => true,
    };
    // FAT32: the BPB names its own backup sector, and 6 is the universal value.
    if let Some(at) = offset.checked_add(6 * 512).filter(|at| inside(*at)) {
        if let Some(boot) = read_sector(source, at) {
            if super::looks_like_fat32(&boot) && le16(&boot, 0x32) == 6 {
                return Some(BackupBoot { boot, at });
            }
        }
    }
    // exFAT: sector 12 of the volume, with the sector size taken from the copy.
    for shift in 9u32..=12 {
        let Some(at) = offset.checked_add(12u64 << shift).filter(|at| inside(*at)) else {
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
    // NTFS: the last sector of the volume.  D-135 (review bug 5): during
    // detection `volume_len` is the partition length, and the sector at
    // `offset + volume_len` is the first one of the *next* partition (with
    // the usual empty MSR before C:, that is C:'s own boot sector).  So a
    // copy is trusted only when it points back at itself: the sectors it
    // declares end exactly where it was read, inside the volume.
    let mut tails: Vec<u64> = (9u32..=12)
        .filter_map(|shift| volume_len.checked_sub(1u64 << shift))
        .collect();
    if end == VolumeEnd::Declared {
        tails.push(volume_len);
    }
    for tail in tails {
        let Some(at) = offset.checked_add(tail) else {
            continue;
        };
        if end == VolumeEnd::Bound && at >= limit {
            continue;
        }
        if let Some(boot) = read_sector(source, at) {
            let bps = u64::from(le16(&boot, 0x0b));
            if boot.get(3..7) == Some(b"NTFS")
                && boot.get(510..512) == Some(&[0x55, 0xAA])
                && (512..=4096).contains(&bps)
                && bps.is_power_of_two()
                && le64(&boot, 0x28)
                    .checked_mul(bps)
                    .and_then(|len| offset.checked_add(len))
                    == Some(at)
            {
                return Some(BackupBoot { boot, at });
            }
        }
    }
    None
}
