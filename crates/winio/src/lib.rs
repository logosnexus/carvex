//! D-136: Windows disk and volume queries for lazare.
//!
//! On Windows a raw device such as `\\.\PhysicalDrive2` or `\\.\E:` cannot be
//! sized with `File::metadata` (it fails with "Incorrect function"), and it
//! only accepts reads whose offset and length are multiples of its logical
//! sector size.  Both facts come from `DeviceIoControl`, which is an `unsafe`
//! FFI call.  The lazare crate forbids `unsafe`, so the three device queries
//! live here, behind two small `unsafe` calls, each with its safety argument
//! written next to it.
//!
//! On other platforms this crate is empty.

#![cfg_attr(not(windows), forbid(unsafe_code))]
#![deny(missing_docs)]

/// Size facts of an opened disk or volume device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceGeometry {
    /// Length of the device in bytes (`IOCTL_DISK_GET_LENGTH_INFO`).
    pub length: u64,
    /// Logical sector size in bytes, when the device reports one
    /// (`IOCTL_DISK_GET_DRIVE_GEOMETRY_EX`).  Reads must be aligned to it.
    pub logical_sector: Option<u32>,
}

#[cfg(windows)]
mod imp {
    use super::DeviceGeometry;
    use std::ffi::c_void;
    use std::fs::File;
    use std::io;
    use std::mem::size_of;
    use std::os::windows::io::AsRawHandle;
    use std::ptr;
    use windows_sys::Win32::System::Ioctl::{
        DISK_GEOMETRY, DISK_GEOMETRY_EX, FSCTL_ALLOW_EXTENDED_DASD_IO, GET_LENGTH_INFORMATION,
        IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, IOCTL_DISK_GET_LENGTH_INFO,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;

    /// Issue one synchronous `DeviceIoControl` whose output is a plain `T`.
    ///
    /// Returns the filled `T` and the byte count the driver wrote.
    fn ioctl_out<T: Copy + Default>(file: &File, code: u32) -> io::Result<(T, u32)> {
        let mut out = T::default();
        let mut returned = 0u32;
        let out_len = u32::try_from(size_of::<T>())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "ioctl buffer too large"))?;
        // SAFETY: the handle is borrowed from `file`, which stays open for the
        // whole call.  `out` is a live, writable `T` of exactly `out_len`
        // bytes, `returned` is a live u32, there is no input buffer, and the
        // overlapped pointer is null, so the call is synchronous and nothing
        // outlives this frame.  `T` is a `#[repr(C)]` plain-data struct from
        // windows-sys for which every bit pattern is valid.
        let ok = unsafe {
            DeviceIoControl(
                file.as_raw_handle() as _,
                code,
                ptr::null(),
                0,
                ptr::from_mut(&mut out).cast::<c_void>(),
                out_len,
                &mut returned,
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((out, returned))
    }

    pub fn device_geometry(file: &File) -> io::Result<DeviceGeometry> {
        let (info, returned) =
            ioctl_out::<GET_LENGTH_INFORMATION>(file, IOCTL_DISK_GET_LENGTH_INFO)?;
        if (returned as usize) < size_of::<GET_LENGTH_INFORMATION>() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "device returned a short length record",
            ));
        }
        let length = u64::try_from(info.Length).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "device reported a negative length",
            )
        })?;
        // The geometry record ends in a variable-length `Data` tail that is
        // not read; only `Geometry.BytesPerSector` is used, so a reply that
        // covers the `Geometry` field is enough.
        let logical_sector =
            match ioctl_out::<DISK_GEOMETRY_EX>(file, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX) {
                Ok((geometry, returned)) if returned as usize >= size_of::<DISK_GEOMETRY>() => {
                    Some(geometry.Geometry.BytesPerSector).filter(|s| *s > 0)
                }
                // A driver may reject a buffer without room for its partition
                // and detection tails; the length above is still valid.
                _ => None,
            };
        Ok(DeviceGeometry {
            length,
            logical_sector,
        })
    }

    pub fn allow_extended_volume_reads(file: &File) -> io::Result<()> {
        let mut returned = 0u32;
        // SAFETY: as in `ioctl_out`; this control code takes no input and
        // writes no output, so both buffers are null with length zero.
        let ok = unsafe {
            DeviceIoControl(
                file.as_raw_handle() as _,
                FSCTL_ALLOW_EXTENDED_DASD_IO,
                ptr::null(),
                0,
                ptr::null_mut(),
                0,
                &mut returned,
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

/// Query the length and logical sector size of an opened disk or volume.
///
/// Fails (usually with "Incorrect function") when `file` is not a disk or
/// volume device, for example a regular file.
#[cfg(windows)]
pub fn device_geometry(file: &std::fs::File) -> std::io::Result<DeviceGeometry> {
    imp::device_geometry(file)
}

/// Let reads on a volume handle (`\\.\E:`) reach past the end of the file
/// system it holds (`FSCTL_ALLOW_EXTENDED_DASD_IO`), so the whole volume,
/// including a backup boot sector after the file system's last cluster, can
/// be imaged.  Disks do not need it and may reject it; callers ignore errors.
#[cfg(windows)]
pub fn allow_extended_volume_reads(file: &std::fs::File) -> std::io::Result<()> {
    imp::allow_extended_volume_reads(file)
}
