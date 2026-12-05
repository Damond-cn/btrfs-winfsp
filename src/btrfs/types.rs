//! On-disk Btrfs binary constants, key types, and little-endian parsers.

/// Btrfs superblock magic string: `_BHRfS_M`.
pub const BTRFS_MAGIC: [u8; 8] = *b"_BHRfS_M";

/// Primary superblock offset (64 KiB) and backup superblock offsets (64 MiB, 256 GiB).
pub const BTRFS_SUPER_INFO_OFFSET: u64 = 0x1_0000;
pub const BTRFS_SUPER_INFO_SIZE: usize = 4096;
pub const BTRFS_SUPER_MIRROR_OFFSETS: [u64; 3] = [
    0x1_0000,       // 64 KiB (primary)
    0x400_0000,     // 64 MiB (backup 1)
    0x40_0000_0000, // 256 GiB (backup 2)
];

/// Well-known Btrfs tree object IDs.
pub const BTRFS_ROOT_TREE_OBJECTID: u64 = 1;
pub const BTRFS_CHUNK_TREE_OBJECTID: u64 = 3;
pub const BTRFS_FS_TREE_OBJECTID: u64 = 5;
pub const BTRFS_FIRST_FREE_OBJECTID: u64 = 256;

/// Btrfs key item types.
pub const BTRFS_INODE_ITEM_KEY: u8 = 1;
pub const BTRFS_INODE_REF_KEY: u8 = 12;
pub const BTRFS_DIR_ITEM_KEY: u8 = 84;
pub const BTRFS_DIR_INDEX_KEY: u8 = 96;
pub const BTRFS_EXTENT_DATA_KEY: u8 = 108;
pub const BTRFS_ROOT_ITEM_KEY: u8 = 132;
pub const BTRFS_ROOT_REF_KEY: u8 = 156;
pub const BTRFS_CHUNK_ITEM_KEY: u8 = 228;

/// Directory entry file types (`btrfs_dir_item.type`).
pub const BTRFS_FT_UNKNOWN: u8 = 0;
pub const BTRFS_FT_REG_FILE: u8 = 1;
pub const BTRFS_FT_DIR: u8 = 2;
pub const BTRFS_FT_CHRDEV: u8 = 3;
pub const BTRFS_FT_BLKDEV: u8 = 4;
pub const BTRFS_FT_FIFO: u8 = 5;
pub const BTRFS_FT_SOCK: u8 = 6;
pub const BTRFS_FT_SYMLINK: u8 = 7;

/// Checksum types stored in superblock `csum_type`.
pub const BTRFS_CSUM_TYPE_CRC32C: u16 = 0;
pub const BTRFS_CSUM_TYPE_XXHASH: u16 = 1;
pub const BTRFS_CSUM_TYPE_SHA256: u16 = 2;
pub const BTRFS_CSUM_TYPE_BLAKE2: u16 = 3;

/// Compression algorithms in `EXTENT_DATA`.
pub const BTRFS_COMPRESS_NONE: u8 = 0;
pub const BTRFS_COMPRESS_ZLIB: u8 = 1;
pub const BTRFS_COMPRESS_LZO: u8 = 2;
pub const BTRFS_COMPRESS_ZSTD: u8 = 3;

/// Extent data types.
pub const BTRFS_FILE_EXTENT_INLINE: u8 = 0;
pub const BTRFS_FILE_EXTENT_REG: u8 = 1;
pub const BTRFS_FILE_EXTENT_PREALLOC: u8 = 2;

/// Block group profile flags (bits 3..=10 of `btrfs_chunk.type`).
pub const BTRFS_BLOCK_GROUP_RAID0: u64 = 1 << 3;
pub const BTRFS_BLOCK_GROUP_RAID1: u64 = 1 << 4;
pub const BTRFS_BLOCK_GROUP_DUP: u64 = 1 << 5;
pub const BTRFS_BLOCK_GROUP_RAID10: u64 = 1 << 6;
pub const BTRFS_BLOCK_GROUP_RAID5: u64 = 1 << 7;
pub const BTRFS_BLOCK_GROUP_RAID6: u64 = 1 << 8;
pub const BTRFS_BLOCK_GROUP_RAID1C3: u64 = 1 << 9;
pub const BTRFS_BLOCK_GROUP_RAID1C4: u64 = 1 << 10;
pub const BTRFS_BLOCK_GROUP_PROFILE_MASK: u64 = BTRFS_BLOCK_GROUP_RAID0
    | BTRFS_BLOCK_GROUP_RAID1
    | BTRFS_BLOCK_GROUP_DUP
    | BTRFS_BLOCK_GROUP_RAID10
    | BTRFS_BLOCK_GROUP_RAID5
    | BTRFS_BLOCK_GROUP_RAID6
    | BTRFS_BLOCK_GROUP_RAID1C3
    | BTRFS_BLOCK_GROUP_RAID1C4;

/// Size of `btrfs_header` in bytes.
pub const BTRFS_HEADER_SIZE: usize = 101;
/// Size of `btrfs_disk_key` in bytes.
pub const BTRFS_DISK_KEY_SIZE: usize = 17;
/// Size of `btrfs_key_ptr` in bytes.
pub const BTRFS_KEY_PTR_SIZE: usize = 33;
/// Size of `btrfs_item` in bytes.
pub const BTRFS_ITEM_SIZE: usize = 25;

#[inline]
pub fn le_u16(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes(b[off..off + 2].try_into().unwrap())
}

#[inline]
pub fn le_u32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(b[off..off + 4].try_into().unwrap())
}

#[inline]
pub fn le_u64(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(b[off..off + 8].try_into().unwrap())
}

#[inline]
pub fn le_i64(b: &[u8], off: usize) -> i64 {
    i64::from_le_bytes(b[off..off + 8].try_into().unwrap())
}

/// Universal Btrfs B-Tree search key `(objectid, item_type, offset)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct BtrfsKey {
    pub objectid: u64,
    pub item_type: u8,
    pub offset: u64,
}

impl BtrfsKey {
    pub fn new(objectid: u64, item_type: u8, offset: u64) -> Self {
        Self {
            objectid,
            item_type,
            offset,
        }
    }

    pub fn from_disk_bytes(b: &[u8]) -> Self {
        Self {
            objectid: le_u64(b, 0),
            item_type: b[8],
            offset: le_u64(b, 9),
        }
    }
}

/// Parsed Btrfs B-Tree node header (`btrfs_header`, 101 bytes).
#[derive(Debug, Clone)]
pub struct BtrfsHeader {
    pub csum: [u8; 32],
    pub fsid: [u8; 16],
    pub bytenr: u64,
    pub flags: u64,
    pub generation: u64,
    pub owner: u64,
    pub nritems: u32,
    pub level: u8,
}

impl BtrfsHeader {
    pub fn parse(b: &[u8]) -> Option<Self> {
        if b.len() < BTRFS_HEADER_SIZE {
            return None;
        }
        let mut csum = [0u8; 32];
        csum.copy_from_slice(&b[0..32]);
        let mut fsid = [0u8; 16];
        fsid.copy_from_slice(&b[32..48]);
        Some(Self {
            csum,
            fsid,
            bytenr: le_u64(b, 48),
            flags: le_u64(b, 56),
            generation: le_u64(b, 80),
            owner: le_u64(b, 88),
            nritems: le_u32(b, 96),
            level: b[100],
        })
    }
}
