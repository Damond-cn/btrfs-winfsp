use btrfs_winfsp::btrfs::compress::{decompress, verify_checksum};
use btrfs_winfsp::btrfs::types::{
    BTRFS_COMPRESS_NONE, BTRFS_COMPRESS_ZLIB, BTRFS_COMPRESS_ZSTD, BTRFS_CSUM_TYPE_CRC32C,
    BTRFS_CSUM_TYPE_XXHASH,
};
use btrfs_winfsp::btrfs::BtrfsVolume;
use btrfs_winfsp::device::partition::scan_partitions;
use btrfs_winfsp::device::win_raw::RawDevice;
use btrfs_winfsp::device::BlockDevice;
use std::io::Write;
use std::path::Path;
use std::sync::Arc;

#[test]
fn test_checksum_crc32c_and_xxhash() {
    let payload = b"btrfs-winfsp checksum verification payload";
    let crc = crc32c::crc32c(payload).to_le_bytes();
    assert!(verify_checksum(BTRFS_CSUM_TYPE_CRC32C, payload, &crc).unwrap());
    assert!(!verify_checksum(BTRFS_CSUM_TYPE_CRC32C, payload, &[0, 0, 0, 0]).unwrap());

    let xxh = xxhash_rust::xxh64::xxh64(payload, 0).to_le_bytes();
    assert!(verify_checksum(BTRFS_CSUM_TYPE_XXHASH, payload, &xxh).unwrap());
}

#[test]
fn test_decompress_none_zlib_zstd() {
    let raw = b"repeated btrfs extent data block! ".repeat(16);

    // NONE
    assert_eq!(
        decompress(BTRFS_COMPRESS_NONE, &raw, raw.len()).unwrap(),
        raw
    );

    // ZLIB
    let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    enc.write_all(&raw).unwrap();
    let zlib_bytes = enc.finish().unwrap();
    assert_eq!(
        decompress(BTRFS_COMPRESS_ZLIB, &zlib_bytes, raw.len()).unwrap(),
        raw
    );

    // ZSTD
    let zstd_bytes = zstd::encode_all(&raw[..], 3).unwrap();
    assert_eq!(
        decompress(BTRFS_COMPRESS_ZSTD, &zstd_bytes, raw.len()).unwrap(),
        raw
    );
}

#[test]
fn test_real_btrfs_image_if_present() {
    let img_path = Path::new("test_btrfs.img");
    if !img_path.exists() {
        return;
    }

    let dev: Arc<dyn BlockDevice> = Arc::new(RawDevice::open(img_path).unwrap());
    let (_scheme, parts) = scan_partitions(dev.as_ref()).unwrap();
    assert!(parts.iter().any(|p| p.is_btrfs));

    let vol = BtrfsVolume::open(dev, None).unwrap();
    assert_eq!(vol.superblock.label, "TestBtrfs");

    let root = vol.resolve_path("/").unwrap();
    let entries = vol.read_dir(&root).unwrap();
    let names: Vec<_> = entries.iter().map(|e| e.name.as_str()).collect();
    assert!(names.contains(&"hello.txt"));
    assert!(names.contains(&"large.txt"));
    assert!(names.contains(&"subdir"));

    let hello = vol.resolve_path("/hello.txt").unwrap();
    let content = vol.read_file_all(&hello).unwrap();
    assert_eq!(
        String::from_utf8_lossy(&content).trim(),
        "Hello Btrfs from Windows WinFsp!"
    );

    let nested = vol.resolve_path("/subdir/nested.txt").unwrap();
    let nested_content = vol.read_file_all(&nested).unwrap();
    assert_eq!(
        String::from_utf8_lossy(&nested_content).trim(),
        "Nested file content"
    );
}

#[test]
fn test_invalid_magic_rejected() {
    struct ZeroDevice;
    impl BlockDevice for ZeroDevice {
        fn read_at(&self, _offset: u64, buf: &mut [u8]) -> btrfs_winfsp::Result<()> {
            buf.fill(0);
            Ok(())
        }
        fn size(&self) -> Option<u64> {
            Some(1024 * 1024)
        }
    }

    let dev: Arc<dyn BlockDevice> = Arc::new(ZeroDevice);
    let err = BtrfsVolume::open(dev, None).err().expect("should fail");
    assert!(matches!(err, btrfs_winfsp::BtrfsError::InvalidMagic));
}

#[cfg(all(windows, feature = "winfsp-mount"))]
#[test]
fn test_winfsp_path_and_security_mapping() {
    use btrfs_winfsp::winfsp_fs::path::{posix_to_win_symlink, win_to_btrfs_path};
    use btrfs_winfsp::winfsp_fs::security::{
        posix_mode_to_win_attrs, unix_to_win_filetime, FILE_ATTRIBUTE_DIRECTORY,
        FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_REPARSE_POINT,
    };

    assert_eq!(win_to_btrfs_path(""), "/");
    assert_eq!(win_to_btrfs_path("\\etc\\fstab"), "/etc/fstab");
    assert_eq!(posix_to_win_symlink("a/b/c"), "a\\b\\c");

    let dir_attrs = posix_mode_to_win_attrs(0o040755);
    assert_ne!(dir_attrs & FILE_ATTRIBUTE_READONLY, 0);
    assert_ne!(dir_attrs & FILE_ATTRIBUTE_DIRECTORY, 0);

    let link_attrs = posix_mode_to_win_attrs(0o120777);
    assert_ne!(link_attrs & FILE_ATTRIBUTE_REPARSE_POINT, 0);

    // 1970-01-01T00:00:00Z -> 11644473600 * 10^7
    assert_eq!(unix_to_win_filetime(0), 116_444_736_000_000_000);
}
