use anyhow::{bail, Context, Result};
use btrfs_winfsp::btrfs::BtrfsVolume;
use btrfs_winfsp::device::partition::scan_partitions;
use btrfs_winfsp::device::win_raw::{is_elevated, RawDevice};
use btrfs_winfsp::device::{BlockDevice, PartitionSlice};
use clap::{Parser, Subcommand};
use std::io::Write;
use std::sync::Arc;
use tracing_subscriber::EnvFilter;

/// Read-only Btrfs filesystem driver & inspector for Windows (powered by WinFsp).
#[derive(Debug, Parser)]
#[command(name = "btrfs-mount", version, about)]
struct Cli {
    /// Source device or image path (e.g. \\.\PhysicalDrive1, \\.\HarddiskVolume2, or disk.img)
    #[arg(short, long, global = true)]
    device: Option<String>,

    /// 1-based partition index to mount (if omitted, auto-detects the first Btrfs partition)
    #[arg(short, long, global = true)]
    partition: Option<usize>,

    /// Target Windows drive letter or mountpoint directory (e.g. Z: or C:\mnt\btrfs).
    /// If omitted, defaults to UNC network share mode (\btrfs\share) without a drive letter.
    #[arg(short, long)]
    mountpoint: Option<String>,

    /// UNC share prefix when mounting in UNC mode (default: \btrfs\share)
    #[arg(long)]
    unc: Option<String>,

    /// Do not automatically open Windows Explorer after mounting
    #[arg(long)]
    no_explorer: bool,

    /// Subvolume name or ID to mount (e.g. @ or @home; defaults to filesystem root)
    #[arg(short, long, global = true)]
    subvol: Option<String>,

    /// Enable verbose debug logging
    #[arg(short, long, global = true)]
    verbose: bool,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Launch interactive Terminal UI to select disk, partition, subvolume, and mountpoint
    Tui,
    /// Scan a physical disk or image file for MBR/GPT partitions and Btrfs signatures
    Probe,
    /// List all named subvolumes inside a Btrfs partition
    Subvols,
    /// List directory contents offline without mounting
    Ls {
        /// Path inside the Btrfs volume (e.g. / or /etc)
        #[arg(default_value = "/")]
        path: String,
    },
    /// Extract a single file offline without mounting
    Cat {
        /// File path inside the Btrfs volume
        path: String,
        /// Optional output file path on host (prints to stdout if omitted)
        #[arg(short, long)]
        out: Option<String>,
    },
}

fn open_btrfs_partition(
    device_path: &str,
    partition_idx: Option<usize>,
    subvol: Option<&str>,
) -> Result<BtrfsVolume> {
    if (device_path.starts_with(r"\\.\") || device_path.starts_with(r"\\?\")) && !is_elevated() {
        bail!(
            "Administrator privileges are required to access raw Windows device '{}'.\n\
             Please restart this terminal as Administrator.",
            device_path
        );
    }

    let raw = RawDevice::open(device_path)
        .with_context(|| format!("Failed to open device '{}'", device_path))?;

    let (scheme, parts) = scan_partitions(&raw)?;
    tracing::debug!("Partition scheme: {:?}, found {} entries", scheme, parts.len());

    let selected = if let Some(idx) = partition_idx {
        parts
            .into_iter()
            .find(|p| p.index == idx)
            .with_context(|| format!("Partition {} not found", idx))?
    } else {
        parts
            .into_iter()
            .find(|p| p.is_btrfs)
            .context("No Btrfs partition found on device")?
    };

    if !selected.is_btrfs {
        bail!(
            "Partition {} (offset={:#x}) does not contain a valid Btrfs signature (_BHRfS_M)",
            selected.index,
            selected.start_offset
        );
    }

    let slice: Arc<dyn BlockDevice> = Arc::new(PartitionSlice::new(
        raw,
        selected.start_offset,
        selected.length,
    ));
    let vol = BtrfsVolume::open(slice, subvol)?;
    Ok(vol)
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    let filter = if cli.verbose {
        EnvFilter::new("debug")
    } else {
        EnvFilter::new("info")
    };
    tracing_subscriber::fmt().with_env_filter(filter).init();

    if matches!(cli.command, Some(Commands::Tui)) || (cli.device.is_none() && cli.command.is_none())
    {
        let selection = btrfs_winfsp::tui::run_interactive_wizard()?;
        #[cfg(all(windows, feature = "winfsp-mount"))]
        {
            use btrfs_winfsp::tui::TuiMountTarget;
            use btrfs_winfsp::winfsp_fs::{mount_btrfs_volume, MountTarget};
            let target = match selection.target {
                TuiMountTarget::Unc(p) => MountTarget::Unc(p),
                TuiMountTarget::DriveOrDir(p) => MountTarget::DriveOrDir(p),
            };
            mount_btrfs_volume(selection.volume, &target, !cli.no_explorer)?;
        }
        #[cfg(not(all(windows, feature = "winfsp-mount")))]
        {
            let _ = selection;
            bail!("WinFsp mount support is disabled (built without 'winfsp-mount' feature)");
        }
        return Ok(());
    }

    let device_path = cli
        .device
        .as_deref()
        .context("Missing --device argument (or run without arguments for interactive TUI)")?;

    match cli.command {
        Some(Commands::Tui) => unreachable!(),
        Some(Commands::Probe) => {
            if (device_path.starts_with(r"\\.\") || device_path.starts_with(r"\\?\"))
                && !is_elevated()
            {
                bail!(
                    "Administrator privileges are required to probe raw Windows device '{}'.",
                    device_path
                );
            }
            let raw = RawDevice::open(device_path)?;
            let (scheme, parts) = scan_partitions(&raw)?;
            println!("Device: {} | Partition Scheme: {:?}", device_path, scheme);
            for p in parts {
                println!(
                    "  Partition {:>2}: offset={:#012x}, size={:>10} B, btrfs={}, name={:?}",
                    p.index, p.start_offset, p.length, p.is_btrfs, p.name
                );
            }
        }
        Some(Commands::Subvols) => {
            let vol = open_btrfs_partition(device_path, cli.partition, None)?;
            let subvols = vol.list_subvolumes()?;
            println!("Subvolumes ({} named):", subvols.len());
            for (id, name) in subvols {
                println!("  subvolid={:<6}  {}", id, name);
            }
        }
        Some(Commands::Ls { path }) => {
            let vol = open_btrfs_partition(device_path, cli.partition, cli.subvol.as_deref())?;
            let inode = vol.resolve_path(&path)?;
            if !inode.is_dir() {
                println!("{} (size={} B, mode={:#o})", path, inode.size, inode.mode);
                return Ok(());
            }
            let entries = vol.read_dir(&inode)?;
            println!("Directory {} ({} entries):", path, entries.len());
            for e in entries {
                let kind = match e.file_type {
                    2 => "DIR ",
                    7 => "LINK",
                    1 => "FILE",
                    _ => "OTHR",
                };
                println!("  [{}] {:>8}  {}", kind, e.child_objectid, e.name);
            }
        }
        Some(Commands::Cat { path, out }) => {
            let vol = open_btrfs_partition(device_path, cli.partition, cli.subvol.as_deref())?;
            let inode = vol.resolve_path(&path)?;
            if inode.is_dir() {
                bail!("'{}' is a directory", path);
            }
            let data = vol.read_file_all(&inode)?;
            if let Some(out_path) = out {
                std::fs::write(&out_path, &data)
                    .with_context(|| format!("Failed to write '{}'", out_path))?;
                println!("Extracted {} bytes to '{}'", data.len(), out_path);
            } else {
                std::io::stdout().write_all(&data)?;
            }
        }
        None => {
            #[cfg(all(windows, feature = "winfsp-mount"))]
            {
                use btrfs_winfsp::winfsp_fs::{mount_btrfs_volume, MountTarget};
                let target = if let Some(mp) = cli.mountpoint {
                    if mp.len() == 2 && mp.ends_with(':') && is_elevated() {
                        tracing::warn!(
                            "Mounting drive letter '{}' as Administrator. If Explorer cannot see it, run and reboot:\n  \
                             reg add \"HKLM\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Policies\\System\" /v EnableLinkedConnections /t REG_DWORD /d 1 /f",
                            mp
                        );
                    }
                    MountTarget::DriveOrDir(mp)
                } else {
                    MountTarget::Unc(cli.unc.unwrap_or_else(|| r"\btrfs\share".to_string()))
                };

                let vol = Arc::new(open_btrfs_partition(
                    device_path,
                    cli.partition,
                    cli.subvol.as_deref(),
                )?);
                mount_btrfs_volume(vol, &target, !cli.no_explorer)?;
            }

            #[cfg(not(all(windows, feature = "winfsp-mount")))]
            {
                let _ = (cli.mountpoint, cli.unc, cli.no_explorer);
                bail!("WinFsp mount support is disabled (built without 'winfsp-mount' feature)");
            }
        }
    }

    Ok(())
}
