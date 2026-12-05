use super::btree::{find_item, scan_items};
use super::chunk::ChunkMap;
use super::compress::decompress;
use super::superblock::Superblock;
use super::types::{
    le_i64, le_u16, le_u32, le_u64, BtrfsKey, BTRFS_COMPRESS_NONE, BTRFS_DIR_INDEX_KEY,
    BTRFS_EXTENT_DATA_KEY, BTRFS_FILE_EXTENT_INLINE, BTRFS_FILE_EXTENT_PREALLOC,
    BTRFS_FILE_EXTENT_REG, BTRFS_FS_TREE_OBJECTID, BTRFS_INODE_ITEM_KEY, BTRFS_ROOT_ITEM_KEY,
    BTRFS_ROOT_REF_KEY,
};
use crate::device::BlockDevice;
use crate::{BtrfsError, Result};

/// POSIX file type & metadata extracted from `INODE_ITEM`.
#[derive(Debug, Clone)]
pub struct InodeInfo {
    pub tree_root: u64,
    pub ino: u64,
    pub size: u64,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub nlink: u32,
    pub atime_sec: i64,
    pub mtime_sec: i64,
    pub ctime_sec: i64,
}

impl InodeInfo {
    pub fn parse(tree_root: u64, ino: u64, data: &[u8]) -> Result<Self> {
        if data.len() < 160 {
            return Err(BtrfsError::CorruptNode {
                logical: tree_root,
                reason: format!("INODE_ITEM too short ({} bytes)", data.len()),
            });
        }
        Ok(Self {
            tree_root,
            ino,
            size: le_u64(data, 16),
            nlink: le_u32(data, 40),
            uid: le_u32(data, 44),
            gid: le_u32(data, 48),
            mode: le_u32(data, 52),
            atime_sec: le_i64(data, 112),
            ctime_sec: le_i64(data, 124),
            mtime_sec: le_i64(data, 136),
        })
    }

    pub fn is_dir(&self) -> bool {
        (self.mode & 0o170000) == 0o040000
    }

    pub fn is_symlink(&self) -> bool {
        (self.mode & 0o170000) == 0o120000
    }
}

/// Directory entry extracted from `DIR_INDEX`.
#[derive(Debug, Clone)]
pub struct DirEntry {
    pub name: String,
    pub child_objectid: u64,
    pub child_type: u8,
    pub file_type: u8,
}

/// Look up a `ROOT_ITEM` by subvolume objectid in `ROOT_TREE` and return `(bytenr, root_dirid)`.
pub fn lookup_root_item(
    dev: &dyn BlockDevice,
    chunks: &ChunkMap,
    sb: &Superblock,
    tree_id: u64,
) -> Result<(u64, u64)> {
    let min_key = BtrfsKey::new(tree_id, BTRFS_ROOT_ITEM_KEY, 0);
    let max_key = BtrfsKey::new(tree_id, BTRFS_ROOT_ITEM_KEY, u64::MAX);
    let items = scan_items(dev, chunks, sb, sb.root, min_key, max_key)?;
    let (_, data) = items
        .into_iter()
        .last()
        .ok_or_else(|| BtrfsError::SubvolumeNotFound(format!("tree_id={}", tree_id)))?;

    if data.len() < 184 {
        return Err(BtrfsError::CorruptNode {
            logical: sb.root,
            reason: "ROOT_ITEM smaller than 184 bytes".into(),
        });
    }
    let root_dirid = le_u64(&data, 168);
    let bytenr = le_u64(&data, 176);
    Ok((bytenr, root_dirid))
}

/// Resolve a subvolume name (e.g. `@` or `@home`) or numeric ID to `(bytenr, root_dirid)`.
pub fn resolve_subvolume(
    dev: &dyn BlockDevice,
    chunks: &ChunkMap,
    sb: &Superblock,
    subvol: Option<&str>,
) -> Result<(u64, u64)> {
    let Some(name) = subvol else {
        return lookup_root_item(dev, chunks, sb, BTRFS_FS_TREE_OBJECTID);
    };

    if let Ok(id) = name.parse::<u64>() {
        return lookup_root_item(dev, chunks, sb, id);
    }

    let trimmed = name.trim_start_matches('/');
    // Scan ROOT_REF_KEYs in ROOT_TREE
    let min_key = BtrfsKey::new(0, BTRFS_ROOT_REF_KEY, 0);
    let max_key = BtrfsKey::new(u64::MAX, BTRFS_ROOT_REF_KEY, u64::MAX);
    let refs = scan_items(dev, chunks, sb, sb.root, min_key, max_key)?;

    for (key, data) in refs {
        if key.item_type != BTRFS_ROOT_REF_KEY || data.len() < 18 {
            continue;
        }
        let name_len = le_u16(&data, 16) as usize;
        if 18 + name_len <= data.len() {
            let ref_name = String::from_utf8_lossy(&data[18..18 + name_len]);
            if ref_name == trimmed {
                return lookup_root_item(dev, chunks, sb, key.offset);
            }
        }
    }

    Err(BtrfsError::SubvolumeNotFound(name.to_string()))
}

/// List all named subvolumes `(subvol_id, name)` found in `ROOT_TREE`.
pub fn list_subvolumes(
    dev: &dyn BlockDevice,
    chunks: &ChunkMap,
    sb: &Superblock,
) -> Result<Vec<(u64, String)>> {
    let min_key = BtrfsKey::new(0, BTRFS_ROOT_REF_KEY, 0);
    let max_key = BtrfsKey::new(u64::MAX, BTRFS_ROOT_REF_KEY, u64::MAX);
    let refs = scan_items(dev, chunks, sb, sb.root, min_key, max_key)?;

    let mut result = Vec::new();
    for (key, data) in refs {
        if key.item_type != BTRFS_ROOT_REF_KEY || data.len() < 18 {
            continue;
        }
        let name_len = le_u16(&data, 16) as usize;
        if 18 + name_len <= data.len() {
            let ref_name = String::from_utf8_lossy(&data[18..18 + name_len]).to_string();
            result.push((key.offset, ref_name));
        }
    }
    Ok(result)
}

/// Read an `INODE_ITEM` for `ino` in `tree_root`.
pub fn read_inode(
    dev: &dyn BlockDevice,
    chunks: &ChunkMap,
    sb: &Superblock,
    tree_root: u64,
    ino: u64,
) -> Result<InodeInfo> {
    let key = BtrfsKey::new(ino, BTRFS_INODE_ITEM_KEY, 0);
    let data = find_item(dev, chunks, sb, tree_root, key)?.ok_or(BtrfsError::ItemNotFound {
        objectid: ino,
        item_type: BTRFS_INODE_ITEM_KEY,
        offset: 0,
    })?;
    InodeInfo::parse(tree_root, ino, &data)
}

/// List all directory entries under `dir_ino` in `tree_root`.
pub fn read_dir(
    dev: &dyn BlockDevice,
    chunks: &ChunkMap,
    sb: &Superblock,
    tree_root: u64,
    dir_ino: u64,
) -> Result<Vec<DirEntry>> {
    let min_key = BtrfsKey::new(dir_ino, BTRFS_DIR_INDEX_KEY, 0);
    let max_key = BtrfsKey::new(dir_ino, BTRFS_DIR_INDEX_KEY, u64::MAX);
    let items = scan_items(dev, chunks, sb, tree_root, min_key, max_key)?;

    let mut entries = Vec::with_capacity(items.len());
    for (key, data) in items {
        if key.item_type != BTRFS_DIR_INDEX_KEY || data.len() < 30 {
            continue;
        }
        let loc = BtrfsKey::from_disk_bytes(&data[0..17]);
        let name_len = le_u16(&data, 27) as usize;
        let file_type = data[29];
        if 30 + name_len > data.len() {
            continue;
        }
        let name = String::from_utf8_lossy(&data[30..30 + name_len]).to_string();
        entries.push(DirEntry {
            name,
            child_objectid: loc.objectid,
            child_type: loc.item_type,
            file_type,
        });
    }

    Ok(entries)
}

/// Resolve a POSIX path (relative to `root_tree_logical` / `root_dirid`) to `InodeInfo`.
pub fn resolve_path(
    dev: &dyn BlockDevice,
    chunks: &ChunkMap,
    sb: &Superblock,
    root_tree_logical: u64,
    root_dirid: u64,
    path: &str,
) -> Result<InodeInfo> {
    let mut cur_tree = root_tree_logical;
    let mut cur_ino = root_dirid;

    for part in path.split('/').filter(|p| !p.is_empty() && *p != ".") {
        let entries = read_dir(dev, chunks, sb, cur_tree, cur_ino)?;
        let entry = entries
            .into_iter()
            .find(|e| e.name == part)
            .ok_or_else(|| BtrfsError::ItemNotFound {
                objectid: cur_ino,
                item_type: BTRFS_DIR_INDEX_KEY,
                offset: 0,
            })?;

        if entry.child_type == BTRFS_ROOT_ITEM_KEY {
            let (sub_tree, sub_dirid) = lookup_root_item(dev, chunks, sb, entry.child_objectid)?;
            cur_tree = sub_tree;
            cur_ino = sub_dirid;
        } else {
            cur_ino = entry.child_objectid;
        }
    }

    read_inode(dev, chunks, sb, cur_tree, cur_ino)
}

/// Read file bytes `[offset .. offset + buf.len()]` for `inode`.
/// Returns the number of bytes actually read (0 at EOF).
pub fn read_file_at(
    dev: &dyn BlockDevice,
    chunks: &ChunkMap,
    sb: &Superblock,
    inode: &InodeInfo,
    offset: u64,
    buf: &mut [u8],
) -> Result<usize> {
    if offset >= inode.size || buf.is_empty() {
        return Ok(0);
    }

    let max_read = ((inode.size - offset) as usize).min(buf.len());
    let target_end = offset + max_read as u64;
    buf[..max_read].fill(0);

    let min_key = BtrfsKey::new(inode.ino, BTRFS_EXTENT_DATA_KEY, 0);
    let max_key = BtrfsKey::new(inode.ino, BTRFS_EXTENT_DATA_KEY, target_end.saturating_sub(1));
    let extents = scan_items(dev, chunks, sb, inode.tree_root, min_key, max_key)?;

    for (key, data) in extents {
        if key.item_type != BTRFS_EXTENT_DATA_KEY || data.len() < 21 {
            continue;
        }
        let file_off = key.offset;
        let ram_bytes = le_u64(&data, 8);
        let compression = data[16];
        let extent_type = data[20];

        match extent_type {
            BTRFS_FILE_EXTENT_INLINE => {
                let inline_raw = &data[21..];
                let payload = if compression == BTRFS_COMPRESS_NONE {
                    inline_raw.to_vec()
                } else {
                    decompress(compression, inline_raw, ram_bytes as usize)?
                };
                let ext_end = file_off + payload.len() as u64;
                copy_overlap(offset, max_read, file_off, ext_end, &payload, 0, buf);
            }
            BTRFS_FILE_EXTENT_REG | BTRFS_FILE_EXTENT_PREALLOC => {
                if data.len() < 53 {
                    continue;
                }
                let disk_bytenr = le_u64(&data, 21);
                let disk_num_bytes = le_u64(&data, 29);
                let ext_offset = le_u64(&data, 37);
                let num_bytes = le_u64(&data, 45);
                let ext_end = file_off + num_bytes;

                if ext_end <= offset || file_off >= target_end {
                    continue;
                }
                // Sparse hole or preallocated unwritten extent -> already zero-filled
                if extent_type == BTRFS_FILE_EXTENT_PREALLOC || disk_bytenr == 0 {
                    continue;
                }

                if compression == BTRFS_COMPRESS_NONE {
                    // Uncompressed regular extent: read only the overlapping byte range!
                    let ov_start = offset.max(file_off);
                    let ov_end = target_end.min(ext_end);
                    let ov_len = (ov_end - ov_start) as usize;
                    let read_logical = disk_bytenr + ext_offset + (ov_start - file_off);
                    let dst_off = (ov_start - offset) as usize;
                    chunks.read_logical(dev, read_logical, &mut buf[dst_off..dst_off + ov_len])?;
                } else {
                    // Compressed extent: read compressed payload, decompress to `ram_bytes`, then slice
                    let mut raw = vec![0u8; disk_num_bytes as usize];
                    chunks.read_logical(dev, disk_bytenr, &mut raw)?;
                    let decompressed = decompress(compression, &raw, ram_bytes as usize)?;
                    let slice_start = ext_offset as usize;
                    let slice_end = (slice_start + num_bytes as usize).min(decompressed.len());
                    if slice_start < slice_end {
                        copy_overlap(
                            offset,
                            max_read,
                            file_off,
                            ext_end,
                            &decompressed[slice_start..slice_end],
                            0,
                            buf,
                        );
                    }
                }
            }
            _ => {}
        }
    }

    Ok(max_read)
}

fn copy_overlap(
    req_start: u64,
    req_len: usize,
    ext_start: u64,
    ext_end: u64,
    src: &[u8],
    src_base: u64,
    dst: &mut [u8],
) {
    let req_end = req_start + req_len as u64;
    let ov_start = req_start.max(ext_start);
    let ov_end = req_end.min(ext_end);
    if ov_start >= ov_end {
        return;
    }
    let src_off = (ov_start - ext_start + src_base) as usize;
    let dst_off = (ov_start - req_start) as usize;
    let len = (ov_end - ov_start) as usize;
    if src_off + len <= src.len() && dst_off + len <= dst.len() {
        dst[dst_off..dst_off + len].copy_from_slice(&src[src_off..src_off + len]);
    }
}
