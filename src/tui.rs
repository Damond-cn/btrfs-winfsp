use crate::btrfs::BtrfsVolume;
use crate::device::partition::{scan_partitions, PartitionInfo};
use crate::device::win_raw::{
    enumerate_physical_drives, free_drive_letters, is_elevated, RawDevice,
};
use crate::device::{BlockDevice, PartitionSlice};
use anyhow::{bail, Context, Result};
use console::style;
use dialoguer::{theme::ColorfulTheme, Confirm, Input, Select};
use std::sync::Arc;

/// Selected mount target mode from the interactive Terminal UI.
#[derive(Debug, Clone)]
pub enum TuiMountTarget {
    Unc(String),
    DriveOrDir(String),
}

/// Configuration selected interactively by the user in the Terminal UI.
pub struct MountSelection {
    pub volume: Arc<BtrfsVolume>,
    pub device_path: String,
    pub partition_index: usize,
    pub subvol: Option<String>,
    pub target: TuiMountTarget,
}

fn format_bytes(bytes: u64) -> String {
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    if bytes as f64 >= GIB {
        format!("{:.2} GiB", bytes as f64 / GIB)
    } else {
        format!("{:.1} MiB", bytes as f64 / MIB)
    }
}

/// Run the interactive Terminal UI to select disk/image, partition, subvolume, and mountpoint.
pub fn run_interactive_wizard() -> Result<MountSelection> {
    let theme = ColorfulTheme::default();
    let admin = is_elevated();

    println!();
    println!(
        "{}",
        style("╔══════════════════════════════════════════════════════════════╗").cyan()
    );
    println!(
        "{}",
        style("║        btrfs-winfsp  |  Read-Only Btrfs Mounter (WinFsp)     ║")
            .cyan()
            .bold()
    );
    println!(
        "{}",
        style("╚══════════════════════════════════════════════════════════════╝").cyan()
    );

    if admin {
        println!(
            "  Privilege: {} (Physical disks & image files accessible)",
            style("Administrator").green().bold()
        );
    } else {
        println!(
            "  Privilege: {} (Physical disks hidden; run as Administrator to access \\\\.\\PhysicalDriveX)",
            style("Standard User").yellow().bold()
        );
    }
    println!();

    // 1. Discover candidate sources: physical disks + local .img/.raw files
    let mut source_labels: Vec<String> = Vec::new();
    let mut source_paths: Vec<Option<String>> = Vec::new();

    for (path, size_opt) in enumerate_physical_drives() {
        let sz_str = size_opt.map(format_bytes).unwrap_or_else(|| "Unknown size".into());
        let btrfs_hint = match RawDevice::open(&path).and_then(|d| scan_partitions(&d)) {
            Ok((scheme, parts)) => {
                let btrfs_cnt = parts.iter().filter(|p| p.is_btrfs).count();
                if btrfs_cnt > 0 {
                    format!(" | {:?}, {} Btrfs partition(s)", scheme, btrfs_cnt)
                } else {
                    format!(" | {:?}, {} partition(s)", scheme, parts.len())
                }
            }
            Err(_) => String::new(),
        };
        source_labels.push(format!("{} ({}{})", path, sz_str, btrfs_hint));
        source_paths.push(Some(path));
    }

    if let Ok(entries) = std::fs::read_dir(".") {
        for entry in entries.flatten() {
            let p = entry.path();
            if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
                if ext.eq_ignore_ascii_case("img") || ext.eq_ignore_ascii_case("raw") {
                    let sz = entry.metadata().map(|m| format_bytes(m.len())).unwrap_or_default();
                    let p_str = p.display().to_string();
                    source_labels.push(format!("Image: {} ({})", p_str, sz));
                    source_paths.push(Some(p_str));
                }
            }
        }
    }

    source_labels.push("Enter custom disk/volume/image path...".to_string());
    source_paths.push(None);

    let src_idx = Select::with_theme(&theme)
        .with_prompt("Select source disk or Btrfs image")
        .items(&source_labels)
        .default(0)
        .interact()?;

    let device_path = match &source_paths[src_idx] {
        Some(p) => p.clone(),
        None => Input::<String>::with_theme(&theme)
            .with_prompt("Enter device or image path (e.g. \\\\.\\PhysicalDrive1 or disk.img)")
            .interact_text()?,
    };

    // 2. Scan partitions
    let raw = RawDevice::open(&device_path)
        .with_context(|| format!("Failed to open '{}'", device_path))?;
    let (scheme, parts) = scan_partitions(&raw)?;
    if parts.is_empty() {
        bail!("No partitions or Btrfs signature found on '{}'", device_path);
    }

    let part_labels: Vec<String> = parts
        .iter()
        .map(|p| {
            let tag = if p.is_btrfs {
                style("[Btrfs]").green().bold().to_string()
            } else {
                style("[Other]").dim().to_string()
            };
            let name = p.name.as_deref().unwrap_or("");
            format!(
                "{} Partition {} | offset={:#x}, size={} {}",
                tag,
                p.index,
                p.start_offset,
                format_bytes(p.length),
                name
            )
        })
        .collect();

    let default_part = parts.iter().position(|p| p.is_btrfs).unwrap_or(0);
    let part_choice = Select::with_theme(&theme)
        .with_prompt(format!("Select partition (Scheme: {:?})", scheme))
        .items(&part_labels)
        .default(default_part)
        .interact()?;

    let selected_part: &PartitionInfo = &parts[part_choice];
    if !selected_part.is_btrfs {
        bail!(
            "Partition {} does not contain a valid Btrfs superblock (_BHRfS_M)",
            selected_part.index
        );
    }

    let slice: Arc<dyn BlockDevice> = Arc::new(PartitionSlice::new(
        raw,
        selected_part.start_offset,
        selected_part.length,
    ));

    // 3. Open default volume to discover subvolumes
    let base_vol = BtrfsVolume::open(Arc::clone(&slice), None)?;
    let subvols = base_vol.list_subvolumes().unwrap_or_default();

    let mut subvol_labels = vec!["<Default FS Root (tree 5)>".to_string()];
    let mut subvol_values: Vec<Option<String>> = vec![None];
    for (id, name) in &subvols {
        subvol_labels.push(format!("{} (subvolid={})", name, id));
        subvol_values.push(Some(name.clone()));
    }
    subvol_labels.push("Enter custom subvolume name or ID...".to_string());

    let subvol_choice = Select::with_theme(&theme)
        .with_prompt("Select subvolume to mount")
        .items(&subvol_labels)
        .default(0)
        .interact()?;

    let selected_subvol = if subvol_choice < subvol_values.len() {
        subvol_values[subvol_choice].clone()
    } else {
        let custom: String = Input::with_theme(&theme)
            .with_prompt("Subvolume name or numeric ID")
            .interact_text()?;
        if custom.trim().is_empty() {
            None
        } else {
            Some(custom.trim().to_string())
        }
    };

    let volume = if selected_subvol.is_some() {
        Arc::new(BtrfsVolume::open(slice, selected_subvol.as_deref())?)
    } else {
        Arc::new(base_vol)
    };

    // 4. Select Windows mount mode (UNC is default, no drive letter)
    let free_drives = free_drive_letters();
    let mut mp_labels: Vec<String> = vec![
        "UNC Network Share (\\\\btrfs\\share) [Default - No drive letter, auto-opens Explorer]"
            .to_string(),
    ];
    let drive_count = free_drives.len().min(6);
    for d in free_drives.iter().take(drive_count) {
        mp_labels.push(format!("Drive Letter {}", d));
    }
    mp_labels.push("Enter custom mountpoint directory (e.g. C:\\mnt\\btrfs)...".to_string());

    let mp_choice = Select::with_theme(&theme)
        .with_prompt("Select mount mode")
        .items(&mp_labels)
        .default(0)
        .interact()?;

    let target = if mp_choice == 0 {
        let custom_share: String = Input::with_theme(&theme)
            .with_prompt("UNC share path")
            .default(r"\btrfs\share".to_string())
            .interact_text()?;
        TuiMountTarget::Unc(custom_share)
    } else if mp_choice <= drive_count {
        let drive = free_drives[mp_choice - 1].clone();
        if admin {
            println!();
            println!(
                "{}",
                style("  [Tip] Mounting a drive letter from an Administrator terminal may be invisible to Explorer.")
                    .yellow()
            );
            println!(
                "{}",
                style("        To make drive letters visible across sessions, run and reboot:")
                    .yellow()
            );
            println!(
                "        {}",
                style(r#"reg add "HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System" /v EnableLinkedConnections /t REG_DWORD /d 1 /f"#)
                    .cyan()
            );
        }
        TuiMountTarget::DriveOrDir(drive)
    } else {
        let custom_dir = Input::<String>::with_theme(&theme)
            .with_prompt("Enter mountpoint directory (must not exist yet, e.g. C:\\mnt\\btrfs)")
            .interact_text()?;
        TuiMountTarget::DriveOrDir(custom_dir)
    };

    let target_display = match &target {
        TuiMountTarget::Unc(p) => format!(r"\\{}", p.trim_start_matches('\\')),
        TuiMountTarget::DriveOrDir(p) => p.clone(),
    };

    // 5. Summary & confirmation
    println!();
    println!("{}", style("─── Mount Configuration Summary ───").bold());
    println!("  Device       : {}", device_path);
    println!("  Partition    : {}", selected_part.index);
    println!(
        "  Label        : {}",
        if volume.superblock.label.is_empty() {
            "<unlabeled>"
        } else {
            &volume.superblock.label
        }
    );
    println!(
        "  Subvolume    : {}",
        selected_subvol.as_deref().unwrap_or("<default>")
    );
    println!("  Mount Target : {}", target_display);
    println!("  Open Explorer: {}", style("Yes").green());
    println!("  Mode         : {}", style("Read-Only (Safe)").green());
    println!();

    let confirm = Confirm::with_theme(&theme)
        .with_prompt("Proceed with mounting?")
        .default(true)
        .interact()?;

    if !confirm {
        bail!("Mount cancelled by user");
    }

    Ok(MountSelection {
        volume,
        device_path,
        partition_index: selected_part.index,
        subvol: selected_subvol,
        target,
    })
}
