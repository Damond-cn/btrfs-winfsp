use super::types::{
    le_u32, BTRFS_COMPRESS_LZO, BTRFS_COMPRESS_NONE, BTRFS_COMPRESS_ZLIB, BTRFS_COMPRESS_ZSTD,
    BTRFS_CSUM_TYPE_CRC32C, BTRFS_CSUM_TYPE_XXHASH,
};
use crate::{BtrfsError, Result};
use std::io::Read;

/// Decompress an extent payload according to its Btrfs compression algorithm.
pub fn decompress(algo: u8, input: &[u8], expected_len: usize) -> Result<Vec<u8>> {
    match algo {
        BTRFS_COMPRESS_NONE => Ok(input.to_vec()),
        BTRFS_COMPRESS_ZLIB => {
            let mut decoder = flate2::read::ZlibDecoder::new(input);
            let mut out = Vec::with_capacity(expected_len);
            decoder
                .read_to_end(&mut out)
                .map_err(|e| BtrfsError::DecompressionFailed {
                    algo: "zlib",
                    reason: e.to_string(),
                })?;
            Ok(out)
        }
        BTRFS_COMPRESS_ZSTD => {
            let mut decoder = zstd::stream::read::Decoder::new(input).map_err(|e| {
                BtrfsError::DecompressionFailed {
                    algo: "zstd",
                    reason: e.to_string(),
                }
            })?;
            let mut out = Vec::with_capacity(expected_len);
            decoder
                .read_to_end(&mut out)
                .map_err(|e| BtrfsError::DecompressionFailed {
                    algo: "zstd",
                    reason: e.to_string(),
                })?;
            Ok(out)
        }
        BTRFS_COMPRESS_LZO => decompress_btrfs_lzo(input, expected_len),
        other => Err(BtrfsError::UnsupportedCompression(other)),
    }
}

/// Btrfs LZO format:
/// - 4-byte LE total compressed payload length (including this 4-byte header)
/// - Followed by 4 KiB page-aligned segments, each starting with a 4-byte LE segment length
///   followed by raw LZO1X compressed bytes for up to 4096 bytes of uncompressed data.
fn decompress_btrfs_lzo(input: &[u8], expected_len: usize) -> Result<Vec<u8>> {
    if input.len() < 4 {
        return Err(BtrfsError::DecompressionFailed {
            algo: "lzo",
            reason: "input shorter than 4-byte header".into(),
        });
    }
    let total_len = (le_u32(input, 0) as usize).min(input.len());
    let mut pos = 4usize;
    let mut out = Vec::with_capacity(expected_len);
    const PAGE_SIZE: usize = 4096;

    while pos + 4 <= total_len && out.len() < expected_len {
        // Btrfs aligns segment headers if remaining bytes in current 4K page < 4
        let in_page_rem = PAGE_SIZE - (pos % PAGE_SIZE);
        if in_page_rem < 4 {
            pos += in_page_rem;
            if pos + 4 > total_len {
                break;
            }
        }

        let seg_len = le_u32(input, pos) as usize;
        pos += 4;
        if seg_len == 0 || pos + seg_len > input.len() {
            return Err(BtrfsError::DecompressionFailed {
                algo: "lzo",
                reason: format!("invalid LZO segment length {} at offset {}", seg_len, pos - 4),
            });
        }

        let remaining = expected_len - out.len();
        let max_seg_out = remaining.min(PAGE_SIZE);
        let mut reader = std::io::Cursor::new(&input[pos..pos + seg_len]);
        let decompressed =
            lzokay_native::decompress(&mut reader, Some(max_seg_out)).map_err(|e| {
                BtrfsError::DecompressionFailed {
                    algo: "lzo",
                    reason: format!("{:?}", e),
                }
            })?;
        out.extend_from_slice(&decompressed);
        pos += seg_len;
    }

    Ok(out)
}

/// Verify a block checksum (CRC32C or xxHash64) against the stored digest.
pub fn verify_checksum(csum_type: u16, data: &[u8], expected: &[u8]) -> Result<bool> {
    match csum_type {
        BTRFS_CSUM_TYPE_CRC32C => {
            if expected.len() < 4 {
                return Ok(false);
            }
            let calc = crc32c::crc32c(data);
            Ok(calc.to_le_bytes() == expected[..4])
        }
        BTRFS_CSUM_TYPE_XXHASH => {
            if expected.len() < 8 {
                return Ok(false);
            }
            let calc = xxhash_rust::xxh64::xxh64(data, 0);
            Ok(calc.to_le_bytes() == expected[..8])
        }
        other => {
            tracing::warn!("Unsupported checksum type {}, skipping verification", other);
            Ok(true)
        }
    }
}
