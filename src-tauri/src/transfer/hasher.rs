use crate::error::{Result, WireLinkError};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use sysinfo::Disks;

pub const CHUNK_SIZE: usize = 1024 * 1024; // 1 MiB streaming chunks (low RAM footprint).

/// Construct a clean temporary resume path without double-dots on extensionless files.
pub fn part_path_for(final_path: &Path) -> PathBuf {
    let file_name = final_path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".to_string());
    final_path.with_file_name(format!("{file_name}.wirelink.part"))
}

/// Where a finished file should be saved, given what already exists there.
/// `None` means "skip": the file exists and the policy says to leave it alone.
pub fn resolve_duplicate(final_path: &Path, policy: crate::config::DuplicatePolicy) -> Option<PathBuf> {
    use crate::config::DuplicatePolicy::*;
    if !final_path.exists() {
        return Some(final_path.to_path_buf());
    }
    match policy {
        Replace => Some(final_path.to_path_buf()),
        Skip => None,
        Rename => {
            let stem = final_path
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "file".into());
            let ext = final_path
                .extension()
                .map(|e| format!(".{}", e.to_string_lossy()))
                .unwrap_or_default();
            (1..10_000)
                .map(|n| final_path.with_file_name(format!("{stem} ({n}){ext}")))
                .find(|p| !p.exists())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DuplicatePolicy;

    #[test]
    fn duplicate_policies() {
        let dir = std::env::temp_dir().join(format!("wirelink_dup_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("report.pdf");
        assert_eq!(resolve_duplicate(&f, DuplicatePolicy::Skip), Some(f.clone()), "free name is used as is");
        std::fs::write(&f, b"x").unwrap();
        assert_eq!(resolve_duplicate(&f, DuplicatePolicy::Skip), None);
        assert_eq!(resolve_duplicate(&f, DuplicatePolicy::Replace), Some(f.clone()));
        assert_eq!(resolve_duplicate(&f, DuplicatePolicy::Rename), Some(dir.join("report (1).pdf")));
        std::fs::write(dir.join("report (1).pdf"), b"x").unwrap();
        assert_eq!(resolve_duplicate(&f, DuplicatePolicy::Rename), Some(dir.join("report (2).pdf")));
        let bare = dir.join("README");
        std::fs::write(&bare, b"x").unwrap();
        assert_eq!(resolve_duplicate(&bare, DuplicatePolicy::Rename), Some(dir.join("README (1)")));
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// Verify enough free disk space exists on the target volume before writing incoming bytes.
pub fn check_free_space(target_dir: &Path, required_bytes: u64) -> Result<()> {
    let disks = Disks::new_with_refreshed_list();
    let canon = target_dir.canonicalize().unwrap_or_else(|_| target_dir.to_path_buf());

    // Pick the disk with the longest matching mount point prefix.
    let best = disks
        .iter()
        .filter(|d| canon.starts_with(d.mount_point()))
        .max_by_key(|d| d.mount_point().as_os_str().len());

    if let Some(disk) = best {
        let avail = disk.available_space();
        if avail < required_bytes {
            return Err(WireLinkError::Protocol(format!(
                "Insufficient disk space: need {required_bytes} bytes, only {avail} bytes available"
            )));
        }
    }
    Ok(())
}

/// Stream-hash a file with BLAKE3 without loading the entire file into memory.
pub fn blake3_file_hex(path: &Path) -> Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; CHUNK_SIZE];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().to_hex().to_string())
}

/// Non-blocking async wrapper for BLAKE3 hashing on Tokio's blocking thread pool.
pub async fn blake3_file_hex_async(path: PathBuf) -> Result<String> {
    tokio::task::spawn_blocking(move || blake3_file_hex(&path))
        .await
        .map_err(|e| WireLinkError::Protocol(format!("Hash task join error: {e}")))?
}

pub fn blake3_chunk_hex(chunk: &[u8]) -> String {
    blake3::hash(chunk).to_hex().to_string()
}
