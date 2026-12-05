pub mod path;
pub mod security;

use crate::btrfs::fs::{read_inode, InodeInfo};
use crate::btrfs::BtrfsVolume;
use crate::BtrfsError;
use path::{posix_to_win_symlink, win_to_btrfs_path};
use security::{posix_mode_to_win_attrs, readonly_security_descriptor, unix_to_win_filetime};
use std::ffi::c_void;
use std::sync::Arc;
use widestring::U16CString;
use windows::Win32::Foundation::{
    STATUS_ACCESS_DENIED, STATUS_BUFFER_OVERFLOW, STATUS_END_OF_FILE, STATUS_INTERNAL_ERROR,
    STATUS_MEDIA_WRITE_PROTECTED, STATUS_NOT_A_REPARSE_POINT, STATUS_OBJECT_NAME_NOT_FOUND,
};
use winfsp::filesystem::{
    DirBuffer, DirInfo, DirMarker, FileInfo, FileSecurity, FileSystemContext, OpenFileInfo,
    VolumeInfo, WideNameInfo,
};
use winfsp::host::{FileSystemHost, VolumeParams};
use winfsp::{winfsp_init_or_die, FspError, Result, U16CStr};

const IO_REPARSE_TAG_SYMLINK: u32 = 0xA000_000C;

/// Per-open-handle context stored by WinFsp.
pub struct BtrfsFileContext {
    pub inode: InodeInfo,
    pub dir_buffer: DirBuffer,
}

/// WinFsp `FileSystemContext` wrapping a read-only `BtrfsVolume`.
pub struct BtrfsWinFspContext {
    pub volume: Arc<BtrfsVolume>,
}

impl BtrfsWinFspContext {
    pub fn new(volume: Arc<BtrfsVolume>) -> Self {
        Self { volume }
    }

    fn fill_file_info(&self, inode: &InodeInfo, out: &mut FileInfo) {
        let sector = self.volume.superblock.sectorsize.max(4096) as u64;
        out.file_attributes = posix_mode_to_win_attrs(inode.mode);
        out.reparse_tag = if inode.is_symlink() {
            IO_REPARSE_TAG_SYMLINK
        } else {
            0
        };
        out.file_size = if inode.is_dir() { 0 } else { inode.size };
        out.allocation_size = if inode.is_dir() {
            0
        } else {
            ((inode.size + sector - 1) / sector) * sector
        };
        out.creation_time = unix_to_win_filetime(inode.ctime_sec);
        out.last_access_time = unix_to_win_filetime(inode.atime_sec);
        out.last_write_time = unix_to_win_filetime(inode.mtime_sec);
        out.change_time = unix_to_win_filetime(inode.ctime_sec);
        out.index_number = inode.ino;
        out.hard_links = 0;
        out.ea_size = 0;
    }

    fn resolve_win_path(&self, file_name: &U16CStr) -> Result<InodeInfo> {
        let win_str = file_name.to_string_lossy();
        let btrfs_path = win_to_btrfs_path(&win_str);
        self.volume.resolve_path(&btrfs_path).map_err(map_btrfs_err)
    }

    fn build_symlink_reparse_data(&self, inode: &InodeInfo, buffer: &mut [u8]) -> Result<u64> {
        if !inode.is_symlink() {
            return Err(FspError::from(STATUS_NOT_A_REPARSE_POINT));
        }
        let target_bytes = self.volume.read_file_all(inode).map_err(map_btrfs_err)?;
        let target_posix = String::from_utf8_lossy(&target_bytes);
        let target_win = posix_to_win_symlink(&target_posix);
        let is_relative = !target_win.starts_with('\\');

        let utf16: Vec<u16> = target_win.encode_utf16().collect();
        let name_bytes = utf16.len() * 2;
        let reparse_data_len = 12 + name_bytes * 2;
        let total_len = 8 + reparse_data_len;

        if buffer.len() < total_len {
            return Err(FspError::from(STATUS_BUFFER_OVERFLOW));
        }

        buffer[0..4].copy_from_slice(&IO_REPARSE_TAG_SYMLINK.to_le_bytes());
        buffer[4..6].copy_from_slice(&(reparse_data_len as u16).to_le_bytes());
        buffer[6..8].copy_from_slice(&0u16.to_le_bytes());
        buffer[8..10].copy_from_slice(&0u16.to_le_bytes()); // SubstituteNameOffset
        buffer[10..12].copy_from_slice(&(name_bytes as u16).to_le_bytes()); // SubstituteNameLength
        buffer[12..14].copy_from_slice(&(name_bytes as u16).to_le_bytes()); // PrintNameOffset
        buffer[14..16].copy_from_slice(&(name_bytes as u16).to_le_bytes()); // PrintNameLength
        let flags: u32 = if is_relative { 1 } else { 0 };
        buffer[16..20].copy_from_slice(&flags.to_le_bytes());

        let mut pos = 20;
        for &u in &utf16 {
            buffer[pos..pos + 2].copy_from_slice(&u.to_le_bytes());
            pos += 2;
        }
        for &u in &utf16 {
            buffer[pos..pos + 2].copy_from_slice(&u.to_le_bytes());
            pos += 2;
        }

        Ok(total_len as u64)
    }
}

fn map_btrfs_err(err: BtrfsError) -> FspError {
    match err {
        BtrfsError::ItemNotFound { .. } | BtrfsError::SubvolumeNotFound(_) => {
            FspError::from(STATUS_OBJECT_NAME_NOT_FOUND)
        }
        BtrfsError::PermissionDenied => FspError::from(STATUS_ACCESS_DENIED),
        other => {
            tracing::error!("Btrfs read error: {}", other);
            FspError::from(STATUS_INTERNAL_ERROR)
        }
    }
}

impl FileSystemContext for BtrfsWinFspContext {
    type FileContext = BtrfsFileContext;

    fn get_volume_info(&self, out_volume_info: &mut VolumeInfo) -> Result<()> {
        let sb = &self.volume.superblock;
        out_volume_info.total_size = sb.total_bytes;
        out_volume_info.free_size = sb.total_bytes.saturating_sub(sb.bytes_used);
        let label = if sb.label.is_empty() {
            "Btrfs"
        } else {
            &sb.label
        };
        out_volume_info.set_volume_label(label);
        Ok(())
    }

    fn get_security_by_name(
        &self,
        file_name: &U16CStr,
        security_descriptor: Option<&mut [c_void]>,
        reparse_point_resolver: impl FnOnce(&U16CStr) -> Option<FileSecurity>,
    ) -> Result<FileSecurity> {
        if let Some(sec) = reparse_point_resolver(file_name) {
            return Ok(sec);
        }

        let inode = self.resolve_win_path(file_name)?;
        let sd = readonly_security_descriptor();

        if let Some(dst) = security_descriptor {
            if dst.len() < sd.len() {
                return Err(FspError::from(STATUS_BUFFER_OVERFLOW));
            }
            unsafe {
                std::ptr::copy_nonoverlapping(sd.as_ptr(), dst.as_mut_ptr() as *mut u8, sd.len());
            }
        }

        Ok(FileSecurity {
            reparse: inode.is_symlink(),
            sz_security_descriptor: sd.len() as u64,
            attributes: posix_mode_to_win_attrs(inode.mode),
        })
    }

    fn get_security(
        &self,
        _context: &Self::FileContext,
        security_descriptor: Option<&mut [c_void]>,
    ) -> Result<u64> {
        let sd = readonly_security_descriptor();
        if let Some(dst) = security_descriptor {
            if dst.len() < sd.len() {
                return Err(FspError::from(STATUS_BUFFER_OVERFLOW));
            }
            unsafe {
                std::ptr::copy_nonoverlapping(sd.as_ptr(), dst.as_mut_ptr() as *mut u8, sd.len());
            }
        }
        Ok(sd.len() as u64)
    }

    fn open(
        &self,
        file_name: &U16CStr,
        _create_options: u32,
        _granted_access: u32,
        file_info: &mut OpenFileInfo,
    ) -> Result<Self::FileContext> {
        let inode = self.resolve_win_path(file_name)?;
        self.fill_file_info(&inode, file_info.as_mut());
        Ok(BtrfsFileContext {
            inode,
            dir_buffer: DirBuffer::new(),
        })
    }

    fn close(&self, _context: Self::FileContext) {}

    fn get_file_info(&self, context: &Self::FileContext, file_info: &mut FileInfo) -> Result<()> {
        self.fill_file_info(&context.inode, file_info);
        Ok(())
    }

    fn read(&self, context: &Self::FileContext, buffer: &mut [u8], offset: u64) -> Result<u32> {
        if offset >= context.inode.size {
            return Err(FspError::from(STATUS_END_OF_FILE));
        }
        let n = self
            .volume
            .read_file_at(&context.inode, offset, buffer)
            .map_err(map_btrfs_err)?;
        if n == 0 {
            return Err(FspError::from(STATUS_END_OF_FILE));
        }
        Ok(n as u32)
    }

    fn read_directory(
        &self,
        context: &Self::FileContext,
        _pattern: Option<&U16CStr>,
        marker: DirMarker,
        buffer: &mut [u8],
    ) -> Result<u32> {
        if let Ok(lock) = context.dir_buffer.acquire(marker.is_none(), None) {
            let entries = self.volume.read_dir(&context.inode).map_err(map_btrfs_err)?;

            // Add `.` and `..`
            for dot in [".", ".."] {
                let mut di = DirInfo::<255>::new();
                self.fill_file_info(&context.inode, di.file_info_mut());
                let name_u16 = U16CString::from_str(dot).unwrap();
                di.set_name_cstr(&name_u16)?;
                lock.write(&mut di)?;
            }

            for entry in entries {
                let mut di = DirInfo::<255>::new();
                let child_inode = if entry.child_type == crate::btrfs::types::BTRFS_ROOT_ITEM_KEY {
                    match crate::btrfs::fs::lookup_root_item(
                        self.volume.device.as_ref(),
                        &self.volume.chunk_map,
                        &self.volume.superblock,
                        entry.child_objectid,
                    ) {
                        Ok((sub_tree, sub_dirid)) => read_inode(
                            self.volume.device.as_ref(),
                            &self.volume.chunk_map,
                            &self.volume.superblock,
                            sub_tree,
                            sub_dirid,
                        ),
                        Err(e) => Err(e),
                    }
                } else {
                    read_inode(
                        self.volume.device.as_ref(),
                        &self.volume.chunk_map,
                        &self.volume.superblock,
                        context.inode.tree_root,
                        entry.child_objectid,
                    )
                };

                match child_inode {
                    Ok(info) => self.fill_file_info(&info, di.file_info_mut()),
                    Err(_) => {
                        di.file_info_mut().file_attributes =
                            security::btrfs_ft_to_win_attrs(entry.file_type);
                        di.file_info_mut().index_number = entry.child_objectid;
                    }
                }

                if let Ok(name_u16) = U16CString::from_str(&entry.name) {
                    if di.set_name_cstr(&name_u16).is_ok() {
                        lock.write(&mut di)?;
                    }
                }
            }
        }

        Ok(context.dir_buffer.read(marker, buffer))
    }

    fn get_reparse_point_by_name(
        &self,
        file_name: &U16CStr,
        _is_directory: bool,
        buffer: &mut [u8],
    ) -> Result<u64> {
        let inode = self.resolve_win_path(file_name)?;
        self.build_symlink_reparse_data(&inode, buffer)
    }

    fn get_reparse_point(
        &self,
        context: &Self::FileContext,
        _file_name: &U16CStr,
        buffer: &mut [u8],
    ) -> Result<u64> {
        self.build_symlink_reparse_data(&context.inode, buffer)
    }

    fn set_delete(
        &self,
        _context: &Self::FileContext,
        _file_name: &U16CStr,
        _delete_file: bool,
    ) -> Result<()> {
        Err(FspError::from(STATUS_MEDIA_WRITE_PROTECTED))
    }
}

/// Ensure `winfsp-x64.dll` can be delay-loaded even if `WinFsp\bin` is not in `PATH`.
fn ensure_winfsp_dll_path() {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::System::LibraryLoader::SetDllDirectoryW;

    let candidates = [
        r"C:\Program Files (x86)\WinFsp\bin",
        r"C:\Program Files\WinFsp\bin",
    ];
    for dir in candidates {
        if std::path::Path::new(dir).join("winfsp-x64.dll").exists() {
            let wide: Vec<u16> = std::ffi::OsStr::new(dir)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            unsafe {
                let _ = SetDllDirectoryW(PCWSTR(wide.as_ptr()));
            }
            tracing::debug!("Registered WinFsp DLL directory: {}", dir);
            return;
        }
    }
}

/// Target mount mode for WinFsp.
#[derive(Debug, Clone)]
pub enum MountTarget {
    /// WinFsp.Net UNC share without a drive letter (e.g. `\btrfs\share` -> `\\btrfs\share`).
    Unc(String),
    /// Classic drive letter (`Z:`) or directory mountpoint (`C:\mnt\btrfs`).
    DriveOrDir(String),
}

impl MountTarget {
    /// Path suitable for opening in Windows Explorer.
    pub fn explorer_path(&self) -> String {
        match self {
            MountTarget::Unc(prefix) => {
                let trimmed = prefix.trim_start_matches('\\');
                format!(r"\\{}", trimmed)
            }
            MountTarget::DriveOrDir(p) => {
                if p.len() == 2 && p.ends_with(':') {
                    format!(r"{}\", p)
                } else {
                    p.clone()
                }
            }
        }
    }
}

/// Mount a `BtrfsVolume` using either UNC mode or a drive/directory mountpoint,
/// optionally open Windows Explorer, and block until `Ctrl+C`.
pub fn mount_btrfs_volume(
    volume: Arc<BtrfsVolume>,
    target: &MountTarget,
    open_explorer: bool,
) -> anyhow::Result<()> {
    ensure_winfsp_dll_path();
    winfsp_init_or_die();

    let serial = u32::from_le_bytes(volume.superblock.fsid[0..4].try_into().unwrap_or([1, 0, 0, 0]));

    let mut params = VolumeParams::new();
    params
        .filesystem_name("Btrfs")
        .read_only_volume(true)
        .case_sensitive_search(false)
        .case_preserved_names(true)
        .unicode_on_disk(true)
        .persistent_acls(true)
        .reparse_points(true)
        .max_component_length(255)
        .volume_serial_number(serial)
        .volume_creation_time(unix_to_win_filetime(0))
        .file_info_timeout(1000)
        .sector_size(volume.superblock.sectorsize.min(65535) as u16)
        .sectors_per_allocation_unit(1);

    if let MountTarget::Unc(prefix) = target {
        params.prefix(prefix);
    }

    let ctx = BtrfsWinFspContext::new(volume);
    let mut host: FileSystemHost<BtrfsWinFspContext> = FileSystemHost::new(params, ctx)?;

    match target {
        MountTarget::Unc(_) => {
            // UNC mode (`WinFsp.Net`): do not assign a drive letter, just start the dispatcher.
        }
        MountTarget::DriveOrDir(mp) => {
            host.mount(mp)?;
        }
    }

    host.start()?;

    let display_path = target.explorer_path();
    tracing::info!(
        "Btrfs volume mounted at '{}' (Read-Only). Press Ctrl+C to unmount.",
        display_path
    );

    if open_explorer {
        if let Err(e) = std::process::Command::new("explorer.exe")
            .arg(&display_path)
            .spawn()
        {
            tracing::warn!("Failed to launch Windows Explorer for '{}': {}", display_path, e);
        }
    }

    let (tx, rx) = std::sync::mpsc::channel();
    ctrlc::set_handler(move || {
        let _ = tx.send(());
    })?;

    let _ = rx.recv();
    tracing::info!("Unmounting '{}'...", display_path);
    host.stop();
    host.unmount();
    tracing::info!("Unmounted cleanly.");
    Ok(())
}
