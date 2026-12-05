use super::BlockDevice;
use crate::btrfs::types::{BTRFS_MAGIC, BTRFS_SUPER_INFO_OFFSET};
use crate::Result;

/// Partition table scheme detected on a disk or image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartitionScheme {
    None,
    Mbr,
    Gpt,
}

/// Metadata for a discovered partition.
#[derive(Debug, Clone)]
pub struct PartitionInfo {
    /// 1-based partition index.
    pub index: usize,
    /// Byte offset from the start of the disk/image.
    pub start_offset: u64,
    /// Partition length in bytes.
    pub length: u64,
    /// Whether Btrfs superblock magic (`_BHRfS_M` at `+0x10040`) was detected.
    pub is_btrfs: bool,
    /// Optional GPT partition name.
    pub name: Option<String>,
}

/// Check if a Btrfs superblock magic (`_BHRfS_M`) exists at `base_offset + 0x10040`.
pub fn has_btrfs_magic(dev: &dyn BlockDevice, base_offset: u64) -> bool {
    let mut magic = [0u8; 8];
    let magic_offset = base_offset.saturating_add(BTRFS_SUPER_INFO_OFFSET + 0x40);
    if dev.read_at(magic_offset, &mut magic).is_ok() {
        magic == BTRFS_MAGIC
    } else {
        false
    }
}

/// Scan a block device for MBR/GPT partitions and probe each for Btrfs magic.
pub fn scan_partitions(dev: &dyn BlockDevice) -> Result<(PartitionScheme, Vec<PartitionInfo>)> {
    if has_btrfs_magic(dev, 0) {
        let length = dev.size().unwrap_or(0);
        return Ok((
            PartitionScheme::None,
            vec![PartitionInfo {
                index: 1,
                start_offset: 0,
                length,
                is_btrfs: true,
                name: Some("Raw Btrfs Volume".to_string()),
            }],
        ));
    }

    let mut mbr = [0u8; 512];
    dev.read_at(0, &mut mbr)?;

    if mbr[510] != 0x55 || mbr[511] != 0xAA {
        return Ok((PartitionScheme::None, Vec::new()));
    }

    let first_part_type = mbr[446 + 4];
    if first_part_type == 0xEE {
        if let Some(gpt_parts) = try_parse_gpt(dev)? {
            return Ok((PartitionScheme::Gpt, gpt_parts));
        }
    }

    let mut parts = Vec::new();
    for i in 0..4 {
        let entry = &mbr[446 + i * 16..446 + (i + 1) * 16];
        let part_type = entry[4];
        if part_type == 0 {
            continue;
        }
        let start_lba = u32::from_le_bytes(entry[8..12].try_into().unwrap()) as u64;
        let num_sectors = u32::from_le_bytes(entry[12..16].try_into().unwrap()) as u64;
        let start_offset = start_lba * 512;
        let length = num_sectors * 512;
        let is_btrfs = has_btrfs_magic(dev, start_offset);

        parts.push(PartitionInfo {
            index: i + 1,
            start_offset,
            length,
            is_btrfs,
            name: None,
        });
    }

    Ok((PartitionScheme::Mbr, parts))
}

fn try_parse_gpt(dev: &dyn BlockDevice) -> Result<Option<Vec<PartitionInfo>>> {
    let mut hdr = [0u8; 512];
    dev.read_at(512, &mut hdr)?;
    if &hdr[0..8] != b"EFI PART" {
        return Ok(None);
    }

    let part_entry_lba = u64::from_le_bytes(hdr[72..80].try_into().unwrap());
    let num_entries = u32::from_le_bytes(hdr[80..84].try_into().unwrap()) as usize;
    let entry_size = u32::from_le_bytes(hdr[84..88].try_into().unwrap()) as usize;

    if entry_size < 128 || num_entries > 1024 {
        return Ok(None);
    }

    let table_bytes = num_entries * entry_size;
    let mut table = vec![0u8; table_bytes];
    dev.read_at(part_entry_lba * 512, &mut table)?;

    let mut parts = Vec::new();
    for i in 0..num_entries {
        let entry = &table[i * entry_size..(i + 1) * entry_size];
        if entry[0..16].iter().all(|&b| b == 0) {
            continue;
        }
        let first_lba = u64::from_le_bytes(entry[32..40].try_into().unwrap());
        let last_lba = u64::from_le_bytes(entry[40..48].try_into().unwrap());
        if last_lba < first_lba {
            continue;
        }
        let start_offset = first_lba * 512;
        let length = (last_lba - first_lba + 1) * 512;

        let name_u16: Vec<u16> = entry[56..128]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&c| c != 0)
            .collect();
        let name = if name_u16.is_empty() {
            None
        } else {
            Some(String::from_utf16_lossy(&name_u16))
        };

        let is_btrfs = has_btrfs_magic(dev, start_offset);
        parts.push(PartitionInfo {
            index: parts.len() + 1,
            start_offset,
            length,
            is_btrfs,
            name,
        });
    }

    Ok(Some(parts))
}
