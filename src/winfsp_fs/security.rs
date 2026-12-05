//! Maps Linux POSIX mode/UID/GID to Windows read-only file attributes,
//! Windows FILETIME timestamps, and a default read-only Security Descriptor.

use std::sync::OnceLock;
use windows::core::w;
use windows::Win32::Foundation::LocalFree;
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{GetSecurityDescriptorLength, PSECURITY_DESCRIPTOR};

/// Windows `FILE_ATTRIBUTE_READONLY`
pub const FILE_ATTRIBUTE_READONLY: u32 = 0x0000_0001;
/// Windows `FILE_ATTRIBUTE_DIRECTORY`
pub const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0000_0010;
/// Windows `FILE_ATTRIBUTE_ARCHIVE`
pub const FILE_ATTRIBUTE_ARCHIVE: u32 = 0x0000_0020;
/// Windows `FILE_ATTRIBUTE_REPARSE_POINT`
pub const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;

/// Difference between Windows FILETIME epoch (1601-01-01) and Unix epoch (1970-01-01) in seconds.
const WINDOWS_TICK_OFFSET_SECS: i64 = 11_644_473_600;
const TICKS_PER_SEC: u64 = 10_000_000;

/// Convert a POSIX `st_mode` to Windows `FILE_ATTRIBUTE_*` flags (always read-only).
pub fn posix_mode_to_win_attrs(mode: u32) -> u32 {
    let file_type = mode & 0o170000;
    let mut attrs = FILE_ATTRIBUTE_READONLY;
    if file_type == 0o040000 {
        attrs |= FILE_ATTRIBUTE_DIRECTORY;
    } else if file_type == 0o120000 {
        attrs |= FILE_ATTRIBUTE_REPARSE_POINT;
    } else {
        attrs |= FILE_ATTRIBUTE_ARCHIVE;
    }
    attrs
}

/// Convert a Btrfs `file_type` byte (`BTRFS_FT_*`) to Windows `FILE_ATTRIBUTE_*`.
pub fn btrfs_ft_to_win_attrs(file_type: u8) -> u32 {
    let mut attrs = FILE_ATTRIBUTE_READONLY;
    match file_type {
        2 => attrs |= FILE_ATTRIBUTE_DIRECTORY,
        7 => attrs |= FILE_ATTRIBUTE_REPARSE_POINT,
        _ => attrs |= FILE_ATTRIBUTE_ARCHIVE,
    }
    attrs
}

/// Convert Unix timestamp (seconds) to Windows FILETIME (100-ns intervals since 1601-01-01).
pub fn unix_to_win_filetime(secs: i64) -> u64 {
    let adjusted = secs.saturating_add(WINDOWS_TICK_OFFSET_SECS);
    if adjusted <= 0 {
        0
    } else {
        (adjusted as u64).saturating_mul(TICKS_PER_SEC)
    }
}

/// Return a cached self-relative Windows Security Descriptor granting read & execute
/// access to Everyone (`O:BAG:BAD:(A;;FRFX;;;WD)`).
pub fn readonly_security_descriptor() -> &'static [u8] {
    static SD: OnceLock<Vec<u8>> = OnceLock::new();
    SD.get_or_init(|| {
        let mut p_sd = PSECURITY_DESCRIPTOR::default();
        let mut sd_len: u32 = 0;
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                w!("O:BAG:BAD:(A;;FRFX;;;WD)"),
                SDDL_REVISION_1,
                &mut p_sd,
                Some(&mut sd_len),
            )
        };
        if ok.is_err() || p_sd.0.is_null() {
            return Vec::new();
        }
        let actual_len = unsafe { GetSecurityDescriptorLength(p_sd) } as usize;
        let bytes = unsafe { std::slice::from_raw_parts(p_sd.0 as *const u8, actual_len) }.to_vec();
        unsafe {
            let _ = LocalFree(Some(windows::Win32::Foundation::HLOCAL(p_sd.0)));
        }
        bytes
    })
}
