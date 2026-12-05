pub mod btree;
pub mod chunk;
pub mod compress;
pub mod fs;
pub mod superblock;
pub mod types;

use crate::device::BlockDevice;
use crate::Result;
use std::sync::Arc;

/// High-level read-only handle to a mounted Btrfs partition.
pub struct BtrfsVolume {
    pub device: Arc<dyn BlockDevice>,
    pub superblock: superblock::Superblock,
    pub chunk_map: chunk::ChunkMap,
    /// Active FS tree root logical address (default or selected subvolume).
    pub fs_root_logical: u64,
    /// Root directory inode ID (typically 256).
    pub root_dirid: u64,
}

impl BtrfsVolume {
    /// Open a Btrfs volume from a `BlockDevice` (already sliced to the partition).
    pub fn open(device: Arc<dyn BlockDevice>, subvol: Option<&str>) -> Result<Self> {
        let superblock = superblock::Superblock::read_from(device.as_ref())?;
        let chunk_map = chunk::ChunkMap::load(device.as_ref(), &superblock)?;
        let (fs_root_logical, root_dirid) =
            fs::resolve_subvolume(device.as_ref(), &chunk_map, &superblock, subvol)?;

        tracing::info!(
            "Opened Btrfs volume '{}' (gen={}, nodesize={}, sectorsize={}, root_logical={:#x})",
            superblock.label,
            superblock.generation,
            superblock.nodesize,
            superblock.sectorsize,
            fs_root_logical
        );

        Ok(Self {
            device,
            superblock,
            chunk_map,
            fs_root_logical,
            root_dirid,
        })
    }

    pub fn resolve_path(&self, path: &str) -> Result<fs::InodeInfo> {
        fs::resolve_path(
            self.device.as_ref(),
            &self.chunk_map,
            &self.superblock,
            self.fs_root_logical,
            self.root_dirid,
            path,
        )
    }

    pub fn read_dir(&self, inode: &fs::InodeInfo) -> Result<Vec<fs::DirEntry>> {
        fs::read_dir(
            self.device.as_ref(),
            &self.chunk_map,
            &self.superblock,
            inode.tree_root,
            inode.ino,
        )
    }

    pub fn read_file_at(&self, inode: &fs::InodeInfo, offset: u64, buf: &mut [u8]) -> Result<usize> {
        fs::read_file_at(
            self.device.as_ref(),
            &self.chunk_map,
            &self.superblock,
            inode,
            offset,
            buf,
        )
    }

    /// Read the entire contents of a file (for offline `cat` and testing).
    pub fn read_file_all(&self, inode: &fs::InodeInfo) -> Result<Vec<u8>> {
        let mut out = vec![0u8; inode.size as usize];
        let mut off = 0usize;
        while off < out.len() {
            let n = self.read_file_at(inode, off as u64, &mut out[off..])?;
            if n == 0 {
                break;
            }
            off += n;
        }
        out.truncate(off);
        Ok(out)
    }

    /// List all named subvolumes `(id, name)` in this Btrfs volume.
    pub fn list_subvolumes(&self) -> Result<Vec<(u64, String)>> {
        fs::list_subvolumes(self.device.as_ref(), &self.chunk_map, &self.superblock)
    }
}
