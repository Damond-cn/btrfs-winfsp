use super::BlockDevice;
use crate::{BtrfsError, Result};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Mutex;

#[cfg(windows)]
use std::os::windows::ffi::OsStrExt;
#[cfg(windows)]
use windows::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED, HANDLE, INVALID_HANDLE_VALUE};
#[cfg(windows)]
use windows::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_RANDOM_ACCESS, FILE_GENERIC_READ,
    FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
#[cfg(windows)]
use windows::Win32::System::Ioctl::{DISK_GEOMETRY_EX, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX};
#[cfg(windows)]
use windows::Win32::System::IO::{DeviceIoControl, OVERLAPPED};
#[cfg(windows)]
use windows::core::PCWSTR;

enum DeviceBackend {
    RegularFile(Mutex<File>, u64),
    #[cfg(windows)]
    WinRaw {
        handle: RawHandleGuard,
        sector_size: u64,
        total_size: Option<u64>,
    },
}

#[cfg(windows)]
struct RawHandleGuard(HANDLE);

#[cfg(windows)]
unsafe impl Send for RawHandleGuard {}
#[cfg(windows)]
unsafe impl Sync for RawHandleGuard {}

#[cfg(windows)]
impl Drop for RawHandleGuard {
    fn drop(&mut self) {
        if self.0 != INVALID_HANDLE_VALUE && !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

/// Thread-safe raw block device or disk image reader.
pub struct RawDevice {
    backend: DeviceBackend,
}

impl RawDevice {
    /// Open a regular `.img`/`.raw` file or a Windows raw device (`\\.\PhysicalDriveX`, `\\.\HarddiskVolumeX`).
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path_ref = path.as_ref();
        let path_str = path_ref.to_string_lossy();

        #[cfg(windows)]
        if path_str.starts_with(r"\\.\") || path_str.starts_with(r"\\?\") {
            return Self::open_win_raw(&path_str);
        }

        let mut file = File::open(path_ref).map_err(|e| {
            if e.kind() == std::io::ErrorKind::PermissionDenied {
                BtrfsError::PermissionDenied
            } else {
                BtrfsError::Io(e)
            }
        })?;
        let size = file.seek(SeekFrom::End(0))?;
        Ok(Self {
            backend: DeviceBackend::RegularFile(Mutex::new(file), size),
        })
    }

    #[cfg(windows)]
    fn open_win_raw(path_str: &str) -> Result<Self> {
        let wide: Vec<u16> = std::ffi::OsStr::new(path_str)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        let handle = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                FILE_GENERIC_READ.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL | FILE_FLAG_RANDOM_ACCESS,
                None,
            )
        }
        .map_err(|e| {
            if e.code() == ERROR_ACCESS_DENIED.to_hresult() {
                BtrfsError::PermissionDenied
            } else {
                BtrfsError::Io(std::io::Error::from_raw_os_error(e.code().0))
            }
        })?;

        let guard = RawHandleGuard(handle);

        let mut geom = DISK_GEOMETRY_EX::default();
        let mut bytes_returned: u32 = 0;
        let ok = unsafe {
            DeviceIoControl(
                guard.0,
                IOCTL_DISK_GET_DRIVE_GEOMETRY_EX,
                None,
                0,
                Some(&mut geom as *mut _ as *mut _),
                std::mem::size_of::<DISK_GEOMETRY_EX>() as u32,
                Some(&mut bytes_returned),
                None,
            )
        };

        let (sector_size, total_size) = if ok.is_ok() {
            let bps = geom.Geometry.BytesPerSector.max(512) as u64;
            let disk_size = geom.DiskSize as u64;
            (bps, if disk_size > 0 { Some(disk_size) } else { None })
        } else {
            (4096, None)
        };

        tracing::debug!(
            "Opened Windows raw device '{}' (sector_size={}, total_size={:?})",
            path_str,
            sector_size,
            total_size
        );

        Ok(Self {
            backend: DeviceBackend::WinRaw {
                handle: guard,
                sector_size,
                total_size,
            },
        })
    }
}

impl BlockDevice for RawDevice {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<()> {
        if buf.is_empty() {
            return Ok(());
        }
        match &self.backend {
            DeviceBackend::RegularFile(file_mutex, _) => {
                let mut file = file_mutex.lock().unwrap();
                file.seek(SeekFrom::Start(offset))?;
                file.read_exact(buf)?;
                Ok(())
            }
            #[cfg(windows)]
            DeviceBackend::WinRaw {
                handle,
                sector_size,
                ..
            } => {
                let sec = *sector_size;
                let aligned_start = (offset / sec) * sec;
                let head_skip = (offset - aligned_start) as usize;
                let end_offset = offset
                    .checked_add(buf.len() as u64)
                    .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "offset overflow"))?;
                let aligned_end = ((end_offset + sec - 1) / sec) * sec;
                let total_to_read = (aligned_end - aligned_start) as usize;

                let mut aligned_buf = vec![0u8; total_to_read];
                let mut overlapped = OVERLAPPED::default();
                overlapped.Anonymous.Anonymous.Offset = (aligned_start & 0xFFFF_FFFF) as u32;
                overlapped.Anonymous.Anonymous.OffsetHigh = (aligned_start >> 32) as u32;

                let mut bytes_read: u32 = 0;
                unsafe {
                    ReadFile(
                        handle.0,
                        Some(&mut aligned_buf),
                        Some(&mut bytes_read),
                        Some(&mut overlapped),
                    )
                }
                .map_err(|e| BtrfsError::Io(std::io::Error::from_raw_os_error(e.code().0)))?;

                if (bytes_read as usize) < head_skip + buf.len() {
                    return Err(BtrfsError::Io(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        format!(
                            "short read on raw device at {:#x}: wanted {} bytes, got {}",
                            aligned_start,
                            head_skip + buf.len(),
                            bytes_read
                        ),
                    )));
                }

                buf.copy_from_slice(&aligned_buf[head_skip..head_skip + buf.len()]);
                Ok(())
            }
        }
    }

    fn size(&self) -> Option<u64> {
        match &self.backend {
            DeviceBackend::RegularFile(_, sz) => Some(*sz),
            #[cfg(windows)]
            DeviceBackend::WinRaw { total_size, .. } => *total_size,
        }
    }
}

/// Check whether the current process is running with Windows Administrator privileges.
pub fn is_elevated() -> bool {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::Security::{
            GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
        };
        use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION::default();
        let mut ret_len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elevation as *mut _ as *mut _),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        );
        let _ = CloseHandle(token);
        ok.is_ok() && elevation.TokenIsElevated != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Probe `\\.\PhysicalDrive0` .. `\\.\PhysicalDrive15` and return `(device_path, size_bytes)`
/// for each accessible physical disk.
pub fn enumerate_physical_drives() -> Vec<(String, Option<u64>)> {
    let mut drives = Vec::new();
    #[cfg(windows)]
    for idx in 0..16 {
        let path = format!(r"\\.\PhysicalDrive{}", idx);
        if let Ok(dev) = RawDevice::open(&path) {
            drives.push((path, dev.size()));
        }
    }
    drives
}

/// Return available Windows drive letters (from `Z:` down to `D:`).
pub fn free_drive_letters() -> Vec<String> {
    #[cfg(windows)]
    {
        use windows::Win32::Storage::FileSystem::GetLogicalDrives;
        let mask = unsafe { GetLogicalDrives() };
        let mut free = Vec::new();
        for bit in (3..26).rev() {
            if (mask & (1 << bit)) == 0 {
                let letter = (b'A' + bit as u8) as char;
                free.push(format!("{}:", letter));
            }
        }
        free
    }
    #[cfg(not(windows))]
    {
        vec!["Z:".to_string()]
    }
}
