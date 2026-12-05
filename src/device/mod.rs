pub mod partition;
pub mod win_raw;

use crate::Result;

/// Thread-safe, read-only random-access block device abstraction.
/// Implemented for Windows raw physical disks/volumes and regular `.img`/`.raw` files.
pub trait BlockDevice: Send + Sync {
    /// Read exact bytes starting at `offset` into `buf`.
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<()>;

    /// Total size of the device or partition in bytes, if known.
    fn size(&self) -> Option<u64>;
}

/// A read-only slice of a `BlockDevice` representing a single partition.
pub struct PartitionSlice<D: BlockDevice> {
    inner: D,
    start_offset: u64,
    length: u64,
}

impl<D: BlockDevice> PartitionSlice<D> {
    pub fn new(inner: D, start_offset: u64, length: u64) -> Self {
        Self {
            inner,
            start_offset,
            length,
        }
    }
}

impl<D: BlockDevice> BlockDevice for PartitionSlice<D> {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<()> {
        let abs_offset = self.start_offset.saturating_add(offset);
        self.inner.read_at(abs_offset, buf)
    }

    fn size(&self) -> Option<u64> {
        Some(self.length)
    }
}
