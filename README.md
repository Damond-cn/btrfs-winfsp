# btrfs-winfsp

A **read-only** Btrfs filesystem driver, interactive Terminal UI mounter, and offline inspector for Windows, powered by **WinFsp** (user-mode) and **Rust**.

> **Safety First**: `btrfs-winfsp` strictly operates in **Read-Only Mode** (`FILE_ATTRIBUTE_READONLY`, `STATUS_MEDIA_WRITE_PROTECTED`), ensuring zero risk of metadata or CoW corruption on your Linux Btrfs partitions.

---

## Features

- **Automatic Administrator Elevation**: Embedded Windows UAC manifest (`requireAdministrator`) automatically requests elevation so `\\.\PhysicalDriveX` and `\\.\HarddiskVolumeX` are accessible out of the box.
- **Interactive Terminal UI (TUI)**: Run `btrfs-winfsp.exe` without arguments to interactively browse physical disks / `.img` files, partitions, subvolumes, and mount targets.
- **UNC Network Share Mode (Default)**: Mounts as `\\btrfs\share` via `WinFsp.Net` **without** occupying a drive letter and automatically opens Windows Explorer—avoiding UAC drive-letter session isolation issues.
- **Drive Letter & Directory Mount Modes**: Optionally mount to a classic drive letter (`Z:`) or an empty directory path (`C:\mnt\btrfs`).
- **Full Btrfs Read-Only Engine**:
  - Automatic **GPT / MBR** partition table parsing & Btrfs magic (`_BHRfS_M` at `+0x10040`) scanning
  - Primary & backup superblock discovery with checksum verification
  - `sys_chunk_array` & `CHUNK_TREE` logical-to-physical mapping (`SINGLE` & single-disk `DUP`)
  - Generic B-Tree traversal (`Internal` & `Leaf` nodes)
  - Subvolume mounting (`--subvol @` or numeric ID) & nested subvolume traversal
  - Inline, Regular, Sparse, and Preallocated extents
  - Transparent decompression (`zlib`, `lzo`, `zstd`) and `CRC32C` / `xxHash64` verification
  - POSIX symlinks mapped to Windows `IO_REPARSE_TAG_SYMLINK` reparse points

---

## Quick Start (Portable ZIP)

1. **Install WinFsp Runtime** (required once on the target Windows machine):
   ```powershell
   winget install WinFsp.WinFsp
   ```
   *(Offline inspection commands `probe`, `ls`, `cat`, and `subvols` work even without WinFsp.)*
2. **Download & Extract** `btrfs-winfsp-*-windows-x86_64.zip` from GitHub Releases / Actions Artifacts.
3. **Double-click or run `btrfs-winfsp.exe`** (Windows will prompt for Administrator elevation via UAC):
   - Follow the interactive Terminal UI to pick your disk/image, partition, and subvolume.
   - By default, it mounts as **UNC Share (`\\btrfs\share`)** and opens **Windows Explorer** automatically.
   - Press `Ctrl+C` in the terminal window to unmount cleanly.

---

## CLI Usage

### 1. Interactive Terminal UI

```powershell
btrfs-winfsp.exe
# or explicitly:
btrfs-winfsp.exe tui
```

### 2. Direct Mount Mode

```powershell
# Default: Mount as UNC network share (\\btrfs\share) without a drive letter & auto-open Explorer
btrfs-winfsp.exe --device \\.\PhysicalDrive1 --partition 2 --subvol @

# Mount with a custom UNC share path
btrfs-winfsp.exe --device .\disk.img --unc \btrfs\myshare

# Mount to a classic Windows drive letter (Z:) or folder mountpoint
btrfs-winfsp.exe --device \\.\PhysicalDrive1 --partition 2 --mountpoint Z: --subvol @
```

Optional flags:
- `--no-explorer`: Do not automatically launch Windows Explorer after mounting.
- `-v, --verbose`: Enable debug-level logging.

### 3. Offline Inspection Commands (No Mount Required)

```powershell
# Scan partitions and Btrfs signatures
btrfs-winfsp.exe --device .\disk.img probe

# List named subvolumes
btrfs-winfsp.exe --device .\disk.img subvols

# List directory contents
btrfs-winfsp.exe --device .\disk.img ls /etc

# Extract a file
btrfs-winfsp.exe --device .\disk.img cat /etc/fstab -o fstab.txt
```

---

## Troubleshooting

### Windows Explorer cannot see a mounted drive letter (`Z:`)
When mounting a **drive letter** from an elevated (Administrator) process, Windows isolates drive letters between elevated and standard user tokens (`explorer.exe` runs unelevated).
- **Recommended**: Use the default **UNC mode (`\\btrfs\share`)** or a **folder mountpoint** (`--mountpoint C:\mnt\btrfs`).
- **Alternative (share drive letters across UAC)**: Enable `EnableLinkedConnections` in an Administrator terminal and **reboot**:
  ```powershell
  reg add "HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System" /v EnableLinkedConnections /t REG_DWORD /d 1 /f
  ```

### Unsupported RAID profile
Multi-disk or striped/parity RAID profiles (`RAID0`, `RAID1`, `RAID10`, `RAID5`, `RAID6`) are detected and rejected with `UnsupportedProfile`. Only `SINGLE` and single-disk `DUP` profiles are supported in v0.1.

---

## Build from Source

### Prerequisites
1. **Rust Toolchain** (`x86_64-pc-windows-msvc`): `winget install Rustlang.Rustup`
2. **MSVC Build Tools** (Visual Studio C++ workload)
3. **LLVM (`libclang.dll`)** (for `winfsp-sys` bindgen): `winget install LLVM.LLVM`
4. **WinFsp**: `winget install WinFsp.WinFsp`

### Commands

```powershell
$env:LIBCLANG_PATH = "C:\Program Files\LLVM\bin"

# Run unit & integration tests
cargo test

# Build release binary (with embedded UAC requireAdministrator manifest)
cargo build --release
```

---

## Project Architecture

```text
src/
├── main.rs            # CLI entry point (clap) & mode dispatch
├── tui.rs             # Interactive Terminal UI wizard (dialoguer)
├── error.rs           # Unified error types (thiserror)
├── device/
│   ├── win_raw.rs     # Windows raw disk/volume reader & UAC elevation check
│   └── partition.rs   # GPT / MBR partition parser & Btrfs magic scanner
├── btrfs/
│   ├── superblock.rs  # Primary & backup superblock reader
│   ├── chunk.rs       # sys_chunk_array & Chunk Tree logical->physical mapper
│   ├── btree.rs       # Generic B-Tree traversal & binary search
│   ├── fs.rs          # Subvolumes, INODE_ITEM, DIR_INDEX, EXTENT_DATA
│   └── compress.rs    # zlib / lzo / zstd decompression & CRC32C / xxHash64
└── winfsp_fs/
    ├── mod.rs         # WinFsp FileSystemContext & WinFsp.Net UNC host
    ├── security.rs    # POSIX -> Windows read-only attributes & Security Descriptor
    └── path.rs        # Windows <-> POSIX path & symlink conversion
```
