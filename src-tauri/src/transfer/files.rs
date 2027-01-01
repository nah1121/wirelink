//! File-system helpers for transfers: partial files, name clashes, dates and free space.

use crate::config::{lock, DuplicatePolicy};
use crate::error::{Result, WireLinkError};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// 1 MiB streaming chunks (low memory use).
pub const CHUNK_SIZE: usize = 1024 * 1024;
pub const PART_SUFFIX: &str = ".wirelink.part";

/// Date and permissions that travel with a file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FileMeta {
    pub modified_ms: Option<i64>,
    pub unix_mode: Option<u32>,
}

pub fn read_meta(m: &fs::Metadata) -> FileMeta {
    let modified_ms = m.modified().ok().map(|t| match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_millis() as i64,
        Err(e) => -(e.duration().as_millis() as i64),
    });
    #[cfg(unix)]
    let unix_mode = {
        use std::os::unix::fs::PermissionsExt;
        Some(m.permissions().mode() & 0o777)
    };
    #[cfg(not(unix))]
    let unix_mode = None;
    FileMeta { modified_ms, unix_mode }
}

/// Both ends hash what was read, so they agree even if the file was saved again halfway. Only its
/// size and date tell.
pub fn still_the_same(path: &Path, size: u64, modified_ms: Option<i64>) -> Result<()> {
    let m = fs::metadata(path)?;
    if m.len() == size && read_meta(&m).modified_ms == modified_ms { Ok(()) } else { Err(WireLinkError::Changed) }
}

/// Best effort: some file systems support neither.
pub fn apply_meta(path: &Path, meta: FileMeta) {
    if let Ok(f) = fs::OpenOptions::new().write(true).open(path) {
        set_meta(&f, meta);
    }
}

fn set_meta(f: &fs::File, meta: FileMeta) {
    if let Some(ms) = meta.modified_ms {
        let d = Duration::from_millis(ms.unsigned_abs());
        let t = if ms >= 0 { UNIX_EPOCH.checked_add(d) } else { UNIX_EPOCH.checked_sub(d) };
        if let Some(t) = t {
            let _ = f.set_times(fs::FileTimes::new().set_modified(t).set_accessed(SystemTime::now()));
        }
    }
    // The shared storage of Android has no permissions, and trying costs time.
    #[cfg(all(unix, not(target_os = "android")))]
    if let Some(mode) = meta.unix_mode {
        use std::os::unix::fs::PermissionsExt;
        // Plain permission bits only, and the owner can always read and write the result.
        let _ = f.set_permissions(fs::Permissions::from_mode((mode & 0o777) | 0o600));
    }
}

/// Like `create_dir_all`, but quick for a folder that is already there: some systems make
/// every attempt to create something expensive.
pub fn make_dir(path: &Path) -> std::io::Result<()> {
    if path.is_dir() { Ok(()) } else { fs::create_dir_all(path) }
}

/// Files up to this size are received and checked in memory and then written once, under their
/// final name. Opening, renaming and dating a partial file takes much longer than their contents.
pub const SMALL_FILE: u64 = 2 * 1024 * 1024;

/// Small files that are being written at the moment, noted on disk. If the app is killed halfway,
/// the next start removes what it cut off, so that it never passes for a complete file.
#[derive(Default)]
pub struct Saving(Mutex<Option<Notes>>);

struct Notes {
    file: fs::File,
    open: usize,
}

impl Saving {
    /// `None` keeps no notes.
    pub fn start(path: Option<PathBuf>) -> Self {
        let Some(path) = path else { return Self::default() };
        let mut cut_off = std::collections::HashMap::new();
        for line in fs::read_to_string(&path).unwrap_or_default().lines() {
            // The last line may be cut off as well. Its file then has no contents yet.
            let Ok((target, size)) = serde_json::from_str::<(PathBuf, Option<u64>)>(line) else { continue };
            match size {
                Some(size) => cut_off.insert(target, size),
                None => cut_off.remove(&target),
            };
        }
        for (target, size) in cut_off {
            if fs::symlink_metadata(&target).is_ok_and(|m| m.is_file() && m.len() < size) {
                log::warn!("Removing a file that was cut off while it was saved");
                let _ = fs::remove_file(target);
            }
        }
        let file = fs::File::create(&path).map_err(|e| log::warn!("No notes about files being saved: {e}")).ok();
        Self(Mutex::new(file.map(|file| Notes { file, open: 0 })))
    }

    /// `size` when the writing starts, `None` when it is over.
    fn note(&self, target: &Path, size: Option<u64>) {
        use std::io::{Seek, Write};
        let mut notes = lock(&self.0);
        let (Some(n), Ok(mut line)) = (notes.as_mut(), serde_json::to_vec(&(target, size))) else { return };
        line.push(b'\n');
        n.open = if size.is_some() { n.open + 1 } else { n.open.saturating_sub(1) };
        // One write, so that a line is there or not.
        let _ = n.file.write(&line);
        // File names do not stay behind.
        if n.open == 0 && n.file.set_len(0).is_ok() {
            let _ = n.file.rewind();
        }
    }
}

/// Save a small file that arrived completely. Never destroys an existing file, unless the policy is
/// Replace. `None` means the policy is Skip and the name is taken.
pub fn save_small(data: &[u8], part: &Path, final_path: &Path, policy: DuplicatePolicy, meta: FileMeta, saving: &Saving) -> Result<Option<PathBuf>> {
    use std::io::Write;
    if policy == DuplicatePolicy::Replace && final_path.symlink_metadata().is_ok() {
        // The old contents must stay until the new ones are complete.
        fs::write(part, data)?;
        let saved = publish(part, final_path, policy)?;
        if let Some(p) = &saved {
            apply_meta(p, meta);
        }
        return Ok(saved);
    }
    for n in 0..10_000 {
        let target = if n == 0 { final_path.to_path_buf() } else { numbered(final_path, n) };
        match fs::OpenOptions::new().write(true).create_new(true).open(&target) {
            Ok(mut f) => {
                // Only now: before, the name could have belonged to a file of the user.
                saving.note(&target, Some(data.len() as u64));
                let written = f.write_all(data);
                if written.is_ok() {
                    set_meta(&f, meta);
                }
                drop(f);
                if written.is_err() {
                    let _ = fs::remove_file(&target);
                }
                saving.note(&target, None);
                written?;
                return Ok(Some(target));
            }
            Err(_) if target.symlink_metadata().is_ok() => {
                if policy == DuplicatePolicy::Skip {
                    return Ok(None);
                }
            }
            Err(e) => return Err(e.into()),
        }
    }
    Err(WireLinkError::Protocol("Too many files with this name already exist.".into()))
}

/// The partial file for one source file. Its name depends on who sends it and on the source's size
/// and date, so two senders never share one and a changed source never continues an old one.
pub fn part_path_for(final_path: &Path, peer_fp: &str, total: u64, modified_ms: Option<i64>) -> PathBuf {
    let name = final_path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let key = blake3::hash(format!("{}|{name}|{total}|{modified_ms:?}", peer_fp.to_lowercase()).as_bytes()).to_hex();
    let short: String = name.chars().take(40).collect();
    final_path.with_file_name(format!("{short}.{}{PART_SUFFIX}", &key[..12]))
}

fn numbered(final_path: &Path, n: u32) -> PathBuf {
    let stem = final_path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "file".into());
    let ext = final_path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    final_path.with_file_name(format!("{stem} ({n}){ext}"))
}

/// Rename in one step that fails if `to` exists. `None` where the system cannot do that; for a path
/// it cannot handle, the slower way below decides.
fn rename_new(from: &Path, to: &Path) -> Option<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let wide = |p: &Path| p.as_os_str().encode_wide().chain(Some(0)).collect::<Vec<u16>>();
        let (from, to) = (wide(from), wide(to));
        // SAFETY: both are NUL-terminated and outlive the call.
        let ok = unsafe { windows_sys::Win32::Storage::FileSystem::MoveFileExW(from.as_ptr(), to.as_ptr(), 0) };
        (ok != 0).then_some(())
    }
    #[cfg(not(windows))]
    {
        let _ = (from, to);
        None
    }
}

/// Move a finished partial file to its final name without ever destroying an existing file, unless
/// the policy is Replace. `None` means the policy is Skip and the name is taken.
pub fn publish(part: &Path, final_path: &Path, policy: DuplicatePolicy) -> Result<Option<PathBuf>> {
    if policy == DuplicatePolicy::Replace {
        // A target that is open in another program is common on Windows; wait briefly, then keep both.
        for _ in 0..5 {
            if fs::rename(part, final_path).is_ok() {
                return Ok(Some(final_path.to_path_buf()));
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    for n in 0..10_000 {
        let target = if n == 0 { final_path.to_path_buf() } else { numbered(final_path, n) };
        if rename_new(part, &target).is_some() {
            return Ok(Some(target));
        }
        // create_new claims the name atomically, so nothing can appear between a check and the rename.
        match fs::OpenOptions::new().write(true).create_new(true).open(&target) {
            Ok(f) => {
                drop(f);
                if let Err(e) = fs::rename(part, &target) {
                    let _ = fs::remove_file(&target);
                    return Err(e.into());
                }
                return Ok(Some(target));
            }
            Err(_) if target.symlink_metadata().is_ok() => {
                if policy == DuplicatePolicy::Skip {
                    return Ok(None);
                }
            }
            Err(e) => return Err(e.into()),
        }
    }
    Err(WireLinkError::Protocol("Too many files with this name already exist.".into()))
}

/// Free bytes on the volume that holds `dir`, or `None` if the system cannot tell.
pub fn free_space(dir: &Path) -> Option<u64> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut free = 0u64;
        // SAFETY: `wide` is a valid NUL-terminated string and `free` outlives the call.
        let ok = unsafe {
            windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
                wide.as_ptr(),
                &mut free,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        (ok != 0).then_some(free)
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let c = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
        // SAFETY: zeroed statvfs is valid, `c` is NUL-terminated and both outlive the call.
        unsafe {
            let mut s: libc::statvfs = std::mem::zeroed();
            (libc::statvfs(c.as_ptr(), &mut s) == 0).then(|| s.f_bavail as u64 * s.f_frsize as u64)
        }
    }
}

pub fn human_bytes(b: u64) -> String {
    let (mut v, mut u) = (b as f64, 0);
    while v >= 1024.0 && u < 4 {
        v /= 1024.0;
        u += 1;
    }
    format!("{v:.*} {}", if u == 0 { 0 } else { 1 }, ["B", "KB", "MB", "GB", "TB"][u])
}

/// "5.0 GB needed, 1.2 GB free" if `required` bytes do not fit.
pub fn lacks_space(dir: &Path, required: u64) -> Option<String> {
    let free = free_space(dir).filter(|&f| f < required)?;
    Some(format!("{} needed, {} free", human_bytes(required), human_bytes(free)))
}

/// Mark a received file as coming from another computer, so the OS warns before running it.
pub fn mark_as_downloaded(path: &Path) {
    #[cfg(windows)]
    {
        let mut s = path.as_os_str().to_os_string();
        s.push(":Zone.Identifier");
        let _ = fs::write(PathBuf::from(s), b"[ZoneTransfer]\r\nZoneId=3\r\n");
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("/usr/bin/xattr")
            .args(["-w", "com.apple.quarantine", "0081;00000000;WireLink;"])
            .arg(path)
            .output();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    let _ = path;
}

/// Paths being written right now. A second writer waits for the first one to let go.
#[derive(Clone, Default)]
pub struct PathLocks(Arc<Mutex<HashSet<String>>>);

pub struct PathGuard {
    locks: PathLocks,
    key: String,
}

impl Drop for PathGuard {
    fn drop(&mut self) {
        lock(&self.locks.0).remove(&self.key);
    }
}

impl PathLocks {
    pub fn is_locked(&self, path: &Path) -> bool {
        lock(&self.0).contains(&path.to_string_lossy().to_lowercase())
    }

    pub async fn acquire(&self, path: &Path, wait: Duration) -> Result<PathGuard> {
        let key = path.to_string_lossy().to_lowercase();
        let end = std::time::Instant::now() + wait;
        loop {
            if lock(&self.0).insert(key.clone()) {
                return Ok(PathGuard { locks: self.clone(), key });
            }
            if std::time::Instant::now() >= end {
                return Err(WireLinkError::Protocol("This file is already being transferred.".into()));
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

/// Leftover partial files under `dir` that nobody is writing.
pub fn partial_files(dir: &Path, locks: &PathLocks) -> Vec<(PathBuf, u64)> {
    walkdir::WalkDir::new(dir)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file() && e.file_name().to_string_lossy().ends_with(PART_SUFFIX))
        .filter(|e| !locks.is_locked(e.path()))
        .map(|e| (e.path().to_path_buf(), e.metadata().map(|m| m.len()).unwrap_or(0)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(n: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("wirelink_files_{}_{n}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn publish_follows_the_policy_and_never_loses_a_file() {
        let d = dir("publish");
        let (part, f) = (d.join("p"), d.join("report.pdf"));
        let put = |t: &str| fs::write(&part, t).unwrap();
        put("1");
        assert_eq!(publish(&part, &f, DuplicatePolicy::Skip).unwrap(), Some(f.clone()), "a free name is used as is");
        put("2");
        assert_eq!(publish(&part, &f, DuplicatePolicy::Skip).unwrap(), None);
        assert_eq!(fs::read_to_string(&f).unwrap(), "1", "Skip leaves the existing file alone");
        assert_eq!(publish(&part, &f, DuplicatePolicy::Rename).unwrap(), Some(d.join("report (1).pdf")));
        put("3");
        assert_eq!(publish(&part, &f, DuplicatePolicy::Rename).unwrap(), Some(d.join("report (2).pdf")));
        put("4");
        assert_eq!(publish(&part, &f, DuplicatePolicy::Replace).unwrap(), Some(f.clone()));
        assert_eq!(fs::read_to_string(&f).unwrap(), "4");
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn small_files_follow_the_same_policy_and_keep_their_date() {
        let d = dir("small");
        let (part, f) = (d.join("p"), d.join("a.txt"));
        let meta = FileMeta { modified_ms: Some(1_000_000_000_000), unix_mode: None };
        let save = |t: &str, p| save_small(t.as_bytes(), &part, &f, p, meta, &Saving::default()).unwrap();
        let read = |n: &str| fs::read_to_string(d.join(n)).unwrap();
        assert_eq!(save("1", DuplicatePolicy::Rename), Some(f.clone()));
        assert_eq!(save("2", DuplicatePolicy::Skip), None);
        assert_eq!(read("a.txt"), "1");
        assert_eq!(save("3", DuplicatePolicy::Rename), Some(d.join("a (1).txt")));
        assert_eq!(save("4", DuplicatePolicy::Replace), Some(f.clone()));
        assert_eq!((read("a.txt"), read("a (1).txt")), ("4".into(), "3".into()));
        for n in ["a.txt", "a (1).txt"] {
            assert_eq!(read_meta(&fs::metadata(d.join(n)).unwrap()).modified_ms, meta.modified_ms, "{n}");
        }
        assert!(!part.exists());
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn only_files_that_were_cut_off_are_removed_at_the_next_start() {
        let d = dir("saving");
        let notes = d.join("saving.jsonl");
        let put = |n: &str, t: &str| { fs::write(d.join(n), t).unwrap(); d.join(n) };
        let saving = Saving::start(Some(notes.clone()));
        let save = |n: &str| save_small(b"12345", &d.join("p"), &d.join(n), DuplicatePolicy::Rename, FileMeta::default(), &saving).unwrap().unwrap();
        save("saved");
        // Changed by the user since.
        put("saved", "1");
        put("mine", "1");
        save("mine");
        for n in ["half", "empty", "whole"] {
            saving.note(&d.join(n), Some(5));
        }
        (put("half", "123"), put("empty", ""), put("whole", "12345"));
        // Killed while writing the next note.
        use std::io::Write;
        fs::OpenOptions::new().append(true).open(&notes).unwrap().write_all(b"[\"").unwrap();
        drop(saving);
        let _again = Saving::start(Some(notes.clone()));
        let there = |n: &str| d.join(n).exists();
        assert!(!there("half") && !there("empty"));
        assert!(there("whole") && there("saved") && there("mine") && there("mine (1)"));
        assert_eq!(fs::metadata(&notes).unwrap().len(), 0);
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn free_space_really_works_on_this_system() {
        let d = dir("space");
        let free = free_space(&d).expect("known volume");
        assert!(free > 0);
        assert!(lacks_space(&d, 1).is_none());
        assert!(lacks_space(&d, u64::MAX).is_some(), "a file that cannot fit must be refused");
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn dates_round_trip_and_partial_names_depend_on_the_source() {
        let d = dir("meta");
        let f = d.join("a.txt");
        fs::write(&f, b"x").unwrap();
        let meta = FileMeta { modified_ms: Some(1_000_000_000_000), unix_mode: None };
        apply_meta(&f, meta);
        assert_eq!(read_meta(&fs::metadata(&f).unwrap()).modified_ms, meta.modified_ms);
        let a = part_path_for(&f, "AA", 5, Some(1));
        assert_eq!(a, part_path_for(&f, "aa", 5, Some(1)));
        assert_ne!(a, part_path_for(&f, "bb", 5, Some(1)));
        assert_ne!(a, part_path_for(&f, "aa", 6, Some(1)));
        assert_ne!(a, part_path_for(&f, "aa", 5, Some(2)));
        let _ = fs::remove_dir_all(d);
    }
}
