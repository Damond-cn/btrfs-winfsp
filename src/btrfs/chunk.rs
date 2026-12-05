use super::btree::scan_items;
use super::superblock::Superblock;
use super::types::{
    le_u16, le_u64, BtrfsKey, BTRFS_BLOCK_GROUP_DUP, BTRFS_BLOCK_GROUP_PROFILE_MASK,
    BTRFS_CHUNK_ITEM_KEY, BTRFS_CHUNK_TREE_OBJECTID, BTRFS_DISK_KEY_SIZE,
};
use crate::device::BlockDevice;
use crate::{BtrfsError, Result};

/// A single logical-to-physical chunk stripe mapping.
#[derive(Debug, Clone)]
pub struct ChunkMapping {
    pub logical_start: u64,
    pub length: u64,
    pub chunk_type: u64,
    pub physical_offset: u64,
    pub num_stripes: u16,
}

/// Maps Btrfs logical addresses to physical partition byte offsets.
#[derive(Debug, Default, Clone)]
pub struct ChunkMap {
    chunks: Vec<ChunkMapping>,
}

impl ChunkMap {
    pub fn new() -> Self {
        Self::default()
    }

    /// Bootstrap ChunkMap from `superblock.sys_chunk_array`, then load all chunks from `CHUNK_TREE`.
    pub fn load(dev: &dyn BlockDevice, sb: &Superblock) -> Result<Self> {
        let mut map = Self::from_sys_chunk_array(&sb.sys_chunk_array)?;

        let min_key = BtrfsKey::new(0, BTRFS_CHUNK_ITEM_KEY, 0);
        let max_key = BtrfsKey::new(u64::MAX, BTRFS_CHUNK_ITEM_KEY, u64::MAX);
        let items = scan_items(dev, &map, sb, sb.chunk_root, min_key, max_key)?;

        for (key, data) in items {
            if key.item_type == BTRFS_CHUNK_ITEM_KEY {
                if let Some(mapping) = Self::parse_chunk_item(key.offset, &data)? {
                    map.insert(mapping);
                }
            }
        }

        tracing::debug!("Loaded {} chunk mappings from Chunk Tree", map.chunks.len());
        Ok(map)
    }

    /// Parse the bootstrap `sys_chunk_array` embedded in the superblock.
    pub fn from_sys_chunk_array(buf: &[u8]) -> Result<Self> {
        let mut map = Self::new();
        let mut pos = 0usize;

        while pos + BTRFS_DISK_KEY_SIZE + 48 <= buf.len() {
            let key = BtrfsKey::from_disk_bytes(&buf[pos..pos + BTRFS_DISK_KEY_SIZE]);
            pos += BTRFS_DISK_KEY_SIZE;

            let num_stripes = le_u16(buf, pos + 44);
            let chunk_size = 48 + (num_stripes as usize) * 32;
            if pos + chunk_size > buf.len() {
                break;
            }

            if key.item_type == BTRFS_CHUNK_ITEM_KEY {
                if let Some(mapping) = Self::parse_chunk_item(key.offset, &buf[pos..pos + chunk_size])? {
                    map.insert(mapping);
                }
            }
            pos += chunk_size;
        }

        let _ = BTRFS_CHUNK_TREE_OBJECTID;
        Ok(map)
    }

    fn parse_chunk_item(logical_start: u64, data: &[u8]) -> Result<Option<ChunkMapping>> {
        if data.len() < 48 + 32 {
            return Ok(None);
        }
        let length = le_u64(data, 0);
        let chunk_type = le_u64(data, 24);
        let num_stripes = le_u16(data, 44);
        if num_stripes == 0 {
            return Ok(None);
        }

        // Stripe 0 starts at offset 48; its physical offset is at +8 (`btrfs_stripe.offset`).
        let physical_offset = le_u64(data, 48 + 8);

        let profile = chunk_type & BTRFS_BLOCK_GROUP_PROFILE_MASK;
        // SINGLE (profile == 0) and DUP (profile == BTRFS_BLOCK_GROUP_DUP) are supported on a single device.
        if profile != 0 && profile != BTRFS_BLOCK_GROUP_DUP {
            tracing::warn!(
                "Chunk at logical {:#x} uses unsupported RAID profile {:#x} (num_stripes={})",
                logical_start,
                profile,
                num_stripes
            );
        }

        Ok(Some(ChunkMapping {
            logical_start,
            length,
            chunk_type,
            physical_offset,
            num_stripes,
        }))
    }

    fn insert(&mut self, mapping: ChunkMapping) {
        if let Some(existing) = self
            .chunks
            .iter_mut()
            .find(|c| c.logical_start == mapping.logical_start)
        {
            *existing = mapping;
        } else {
            self.chunks.push(mapping);
            self.chunks.sort_by_key(|c| c.logical_start);
        }
    }

    /// Resolve a logical byte address to a physical byte offset on the partition.
    pub fn logical_to_physical(&self, logical: u64) -> Result<u64> {
        let idx = self
            .chunks
            .partition_point(|c| c.logical_start <= logical);
        if idx == 0 {
            return Err(BtrfsError::UnmappedLogicalAddress(logical));
        }
        let chunk = &self.chunks[idx - 1];
        if logical >= chunk.logical_start + chunk.length {
            return Err(BtrfsError::UnmappedLogicalAddress(logical));
        }

        let profile = chunk.chunk_type & BTRFS_BLOCK_GROUP_PROFILE_MASK;
        if profile != 0 && profile != BTRFS_BLOCK_GROUP_DUP {
            return Err(BtrfsError::UnsupportedProfile(profile));
        }

        Ok(chunk.physical_offset + (logical - chunk.logical_start))
    }

    /// Read `buf.len()` bytes starting at `logical` address, handling chunk boundaries if needed.
    pub fn read_logical(&self, dev: &dyn BlockDevice, logical: u64, buf: &mut [u8]) -> Result<()> {
        let mut done = 0usize;
        while done < buf.len() {
            let cur_logical = logical + done as u64;
            let phys = self.logical_to_physical(cur_logical)?;
            // Find how many bytes remain in the current chunk
            let idx = self
                .chunks
                .partition_point(|c| c.logical_start <= cur_logical);
            let chunk = &self.chunks[idx - 1];
            let chunk_rem = (chunk.logical_start + chunk.length - cur_logical) as usize;
            let to_read = (buf.len() - done).min(chunk_rem);
            dev.read_at(phys, &mut buf[done..done + to_read])?;
            done += to_read;
        }
        Ok(())
    }
}
