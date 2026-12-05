use thiserror::Error;

/// Unified error type for `btrfs-winfsp`.
#[derive(Debug, Error)]
pub enum BtrfsError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Invalid Btrfs superblock magic at offset 0x10040")]
    InvalidMagic,

    #[error("Unsupported or corrupted superblock: {0}")]
    InvalidSuperblock(String),

    #[error("Partition not found: {0}")]
    PartitionNotFound(String),

    #[error("Logical address {0:#x} not mapped in Chunk Tree")]
    UnmappedLogicalAddress(u64),

    #[error("Unsupported RAID / block group profile: {0:#x}")]
    UnsupportedProfile(u64),

    #[error("B-Tree corruption or invalid node header at logical {logical:#x}: {reason}")]
    CorruptNode { logical: u64, reason: String },

    #[error("Item not found: key=({objectid}, {item_type}, {offset})")]
    ItemNotFound {
        objectid: u64,
        item_type: u8,
        offset: u64,
    },

    #[error("Subvolume not found: {0}")]
    SubvolumeNotFound(String),

    #[error("Unsupported compression type: {0}")]
    UnsupportedCompression(u8),

    #[error("Decompression failed ({algo}): {reason}")]
    DecompressionFailed { algo: &'static str, reason: String },

    #[error("Checksum mismatch at logical {logical:#x}")]
    ChecksumMismatch { logical: u64 },

    #[error("Permission denied: administrator privileges required to open raw physical device")]
    PermissionDenied,

    #[error("Not implemented yet: {0}")]
    Unimplemented(&'static str),
}

pub type Result<T> = std::result::Result<T, BtrfsError>;
