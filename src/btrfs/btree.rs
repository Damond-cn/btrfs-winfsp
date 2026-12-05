use super::chunk::ChunkMap;
use super::compress::verify_checksum;
use super::superblock::Superblock;
use super::types::{
    le_u32, le_u64, BtrfsHeader, BtrfsKey, BTRFS_DISK_KEY_SIZE, BTRFS_HEADER_SIZE,
    BTRFS_ITEM_SIZE, BTRFS_KEY_PTR_SIZE,
};
use crate::device::BlockDevice;
use crate::{BtrfsError, Result};

/// Read a B-Tree node at `logical`, validate its header and checksum.
pub fn read_node(
    dev: &dyn BlockDevice,
    chunks: &ChunkMap,
    sb: &Superblock,
    logical: u64,
) -> Result<(BtrfsHeader, Vec<u8>)> {
    let nodesize = sb.nodesize as usize;
    let mut buf = vec![0u8; nodesize];
    chunks.read_logical(dev, logical, &mut buf)?;

    let header = BtrfsHeader::parse(&buf).ok_or_else(|| BtrfsError::CorruptNode {
        logical,
        reason: "node smaller than btrfs_header".into(),
    })?;

    if header.bytenr != logical {
        return Err(BtrfsError::CorruptNode {
            logical,
            reason: format!("header bytenr {:#x} != expected {:#x}", header.bytenr, logical),
        });
    }

    match verify_checksum(sb.csum_type, &buf[0x20..], &header.csum) {
        Ok(true) => {}
        Ok(false) => {
            tracing::warn!(
                "B-Tree node checksum mismatch at logical {:#x} (owner={}, level={})",
                logical,
                header.owner,
                header.level
            );
        }
        Err(e) => {
            tracing::warn!("Node checksum verification error at {:#x}: {}", logical, e);
        }
    }

    Ok((header, buf))
}

/// Exact lookup for `target` in the B-Tree rooted at `root_logical`.
pub fn find_item(
    dev: &dyn BlockDevice,
    chunks: &ChunkMap,
    sb: &Superblock,
    root_logical: u64,
    target: BtrfsKey,
) -> Result<Option<Vec<u8>>> {
    let mut cur_logical = root_logical;

    loop {
        let (header, buf) = read_node(dev, chunks, sb, cur_logical)?;
        let nritems = header.nritems as usize;

        if header.level == 0 {
            // Leaf node: binary search `btrfs_item` entries
            let mut lo = 0usize;
            let mut hi = nritems;
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                let item_off = BTRFS_HEADER_SIZE + mid * BTRFS_ITEM_SIZE;
                let key = BtrfsKey::from_disk_bytes(&buf[item_off..item_off + BTRFS_DISK_KEY_SIZE]);
                match key.cmp(&target) {
                    std::cmp::Ordering::Less => lo = mid + 1,
                    std::cmp::Ordering::Greater => hi = mid,
                    std::cmp::Ordering::Equal => {
                        let data_off = BTRFS_HEADER_SIZE + le_u32(&buf, item_off + 17) as usize;
                        let data_size = le_u32(&buf, item_off + 21) as usize;
                        if data_off + data_size > buf.len() {
                            return Err(BtrfsError::CorruptNode {
                                logical: cur_logical,
                                reason: "leaf item out of bounds".into(),
                            });
                        }
                        return Ok(Some(buf[data_off..data_off + data_size].to_vec()));
                    }
                }
            }
            return Ok(None);
        } else {
            // Internal node: find the last key <= target
            if nritems == 0 {
                return Ok(None);
            }
            let mut lo = 0usize;
            let mut hi = nritems;
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                let ptr_off = BTRFS_HEADER_SIZE + mid * BTRFS_KEY_PTR_SIZE;
                let key = BtrfsKey::from_disk_bytes(&buf[ptr_off..ptr_off + BTRFS_DISK_KEY_SIZE]);
                if key <= target {
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            let child_idx = if lo == 0 { 0 } else { lo - 1 };
            let ptr_off = BTRFS_HEADER_SIZE + child_idx * BTRFS_KEY_PTR_SIZE;
            cur_logical = le_u64(&buf, ptr_off + 17);
        }
    }
}

/// Range scan returning all `(BtrfsKey, Vec<u8>)` items where `min_key <= key <= max_key`.
pub fn scan_items(
    dev: &dyn BlockDevice,
    chunks: &ChunkMap,
    sb: &Superblock,
    root_logical: u64,
    min_key: BtrfsKey,
    max_key: BtrfsKey,
) -> Result<Vec<(BtrfsKey, Vec<u8>)>> {
    let mut results = Vec::new();
    scan_recursive(dev, chunks, sb, root_logical, min_key, max_key, &mut results)?;
    Ok(results)
}

fn scan_recursive(
    dev: &dyn BlockDevice,
    chunks: &ChunkMap,
    sb: &Superblock,
    node_logical: u64,
    min_key: BtrfsKey,
    max_key: BtrfsKey,
    out: &mut Vec<(BtrfsKey, Vec<u8>)>,
) -> Result<()> {
    let (header, buf) = read_node(dev, chunks, sb, node_logical)?;
    let nritems = header.nritems as usize;
    if nritems == 0 {
        return Ok(());
    }

    if header.level == 0 {
        for i in 0..nritems {
            let item_off = BTRFS_HEADER_SIZE + i * BTRFS_ITEM_SIZE;
            let key = BtrfsKey::from_disk_bytes(&buf[item_off..item_off + BTRFS_DISK_KEY_SIZE]);
            if key < min_key {
                continue;
            }
            if key > max_key {
                break;
            }
            let data_off = BTRFS_HEADER_SIZE + le_u32(&buf, item_off + 17) as usize;
            let data_size = le_u32(&buf, item_off + 21) as usize;
            if data_off + data_size > buf.len() {
                return Err(BtrfsError::CorruptNode {
                    logical: node_logical,
                    reason: "leaf item out of bounds during scan".into(),
                });
            }
            out.push((key, buf[data_off..data_off + data_size].to_vec()));
        }
    } else {
        for i in 0..nritems {
            let ptr_off = BTRFS_HEADER_SIZE + i * BTRFS_KEY_PTR_SIZE;
            let key = BtrfsKey::from_disk_bytes(&buf[ptr_off..ptr_off + BTRFS_DISK_KEY_SIZE]);
            if key > max_key {
                break;
            }
            // Check next child's lower bound to prune children strictly < min_key
            if i + 1 < nritems {
                let next_off = BTRFS_HEADER_SIZE + (i + 1) * BTRFS_KEY_PTR_SIZE;
                let next_key =
                    BtrfsKey::from_disk_bytes(&buf[next_off..next_off + BTRFS_DISK_KEY_SIZE]);
                if next_key <= min_key {
                    continue;
                }
            }
            let child_logical = le_u64(&buf, ptr_off + 17);
            scan_recursive(dev, chunks, sb, child_logical, min_key, max_key, out)?;
        }
    }

    Ok(())
}
