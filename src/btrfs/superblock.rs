use super::compress::verify_checksum;
use super::types::{
    le_u16, le_u32, le_u64, BTRFS_MAGIC, BTRFS_SUPER_INFO_SIZE, BTRFS_SUPER_MIRROR_OFFSETS,
};
use crate::device::BlockDevice;
use crate::{BtrfsError, Result};

/// Parsed Btrfs superblock metadata.
#[derive(Debug, Clone)]
pub struct Superblock {
    pub fsid: [u8; 16],
    pub generation: u64,
    pub root: u64,
    pub chunk_root: u64,
    pub total_bytes: u64,
    pub bytes_used: u64,
    pub root_dir_objectid: u64,
    pub sectorsize: u32,
    pub nodesize: u32,
    pub csum_type: u16,
    pub root_level: u8,
    pub chunk_root_level: u8,
    pub label: String,
    pub sys_chunk_array: Vec<u8>,
}

impl Superblock {
    /// Read and validate the primary superblock (or fallback to backup mirrors).
    pub fn read_from(dev: &dyn BlockDevice) -> Result<Self> {
        let mut best: Option<Self> = None;
        let mut buf = vec![0u8; BTRFS_SUPER_INFO_SIZE];

        for &offset in &BTRFS_SUPER_MIRROR_OFFSETS {
            if let Some(sz) = dev.size() {
                if offset + (BTRFS_SUPER_INFO_SIZE as u64) > sz {
                    continue;
                }
            }
            if dev.read_at(offset, &mut buf).is_err() {
                continue;
            }
            if &buf[0x40..0x48] != BTRFS_MAGIC {
                continue;
            }
            let sb = Self::parse(&buf)?;
            if best
                .as_ref()
                .map_or(true, |b| sb.generation > b.generation)
            {
                best = Some(sb);
            }
        }

        best.ok_or(BtrfsError::InvalidMagic)
    }

    fn parse(buf: &[u8]) -> Result<Self> {
        if buf.len() < BTRFS_SUPER_INFO_SIZE {
            return Err(BtrfsError::InvalidSuperblock("buffer too small".into()));
        }
        if &buf[0x40..0x48] != BTRFS_MAGIC {
            return Err(BtrfsError::InvalidMagic);
        }

        let csum_type = le_u16(buf, 0xC4);
        match verify_checksum(csum_type, &buf[0x20..], &buf[0..0x20]) {
            Ok(true) => {}
            Ok(false) => {
                tracing::warn!("Superblock checksum mismatch (csum_type={})", csum_type);
            }
            Err(e) => {
                tracing::warn!("Superblock checksum check error: {}", e);
            }
        }

        let mut fsid = [0u8; 16];
        fsid.copy_from_slice(&buf[0x20..0x30]);

        let sys_chunk_array_size = le_u32(buf, 0xA0) as usize;
        if sys_chunk_array_size > 2048 {
            return Err(BtrfsError::InvalidSuperblock(format!(
                "sys_chunk_array_size {} exceeds 2048",
                sys_chunk_array_size
            )));
        }
        let sys_chunk_array = buf[0x32B..0x32B + sys_chunk_array_size].to_vec();

        let label_raw = &buf[0x12B..0x22B];
        let label_end = label_raw.iter().position(|&b| b == 0).unwrap_or(256);
        let label = String::from_utf8_lossy(&label_raw[..label_end]).to_string();

        let sectorsize = le_u32(buf, 0x90);
        let nodesize = le_u32(buf, 0x94);
        if nodesize < 4096 || nodesize > 65536 {
            return Err(BtrfsError::InvalidSuperblock(format!(
                "invalid nodesize {}",
                nodesize
            )));
        }

        Ok(Self {
            fsid,
            generation: le_u64(buf, 0x48),
            root: le_u64(buf, 0x50),
            chunk_root: le_u64(buf, 0x58),
            total_bytes: le_u64(buf, 0x70),
            bytes_used: le_u64(buf, 0x78),
            root_dir_objectid: le_u64(buf, 0x80),
            sectorsize,
            nodesize,
            csum_type,
            root_level: buf[0xC6],
            chunk_root_level: buf[0xC7],
            label,
            sys_chunk_array,
        })
    }
}
