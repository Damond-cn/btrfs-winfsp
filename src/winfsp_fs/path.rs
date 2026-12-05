//! Windows (`\foo\bar`) <-> Btrfs POSIX (`/foo/bar`) path normalization.

/// Normalize a Windows WinFsp path (e.g. `\dir\file.txt`) into a Btrfs path (`/dir/file.txt`).
pub fn win_to_btrfs_path(win_path: &str) -> String {
    let replaced = win_path.replace('\\', "/");
    if replaced.is_empty() {
        "/".to_string()
    } else if replaced.starts_with('/') {
        replaced
    } else {
        format!("/{}", replaced)
    }
}

/// Convert a POSIX symlink target (`a/b/c`) into a Windows relative/absolute path (`a\b\c`).
pub fn posix_to_win_symlink(target: &str) -> String {
    target.replace('/', "\\")
}
