//! Files chosen outside the window: the right-click menu, the tray and the macOS Dock. The system
//! starts one copy of WireLink per selected file, some of them before the first copy is ready to
//! listen, so each leaves a note in a folder and the running copy collects them.

use crate::config::{write_atomic, AppConfig};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The other files of the same selection arrive within this time.
const SETTLE: Duration = Duration::from_millis(500);

fn folder() -> PathBuf {
    AppConfig::config_dir().join("outbox")
}

/// What follows `--send` on the command line.
fn from_args(args: impl Iterator<Item = std::ffi::OsString>, cwd: &Path) -> Vec<PathBuf> {
    args.skip_while(|a| a != "--send").skip(1).map(|a| cwd.join(a)).filter(|p| p.exists()).collect()
}

/// An update starts WireLink again with the arguments of the old process, which may be a send that
/// happened long ago.
pub fn before_update() {
    let _ = std::fs::create_dir_all(folder());
    let _ = std::fs::write(folder().join("updating"), b"");
}

/// The update did not happen after all.
pub fn update_failed() {
    let _ = std::fs::remove_file(folder().join("updating"));
}

/// Called first thing, also by a copy that is about to hand over to the one already running.
pub fn note_args() {
    if std::fs::remove_file(folder().join("updating")).is_ok() {
        return;
    }
    let cwd = std::env::current_dir().unwrap_or_default();
    note(&from_args(std::env::args_os(), &cwd));
}

pub fn note(paths: &[PathBuf]) {
    note_in(&folder(), paths);
}

fn note_in(dir: &Path, paths: &[PathBuf]) {
    if paths.is_empty() {
        return;
    }
    let text: Vec<_> = paths.iter().map(|p| p.to_string_lossy()).collect();
    let r = serde_json::to_vec(&text).map_err(std::io::Error::other);
    if let Err(e) = r.and_then(|j| write_atomic(&dir.join(format!("{}.json", uuid::Uuid::new_v4())), &j)) {
        log::warn!("Could not pass on the chosen files: {e}");
    }
}

/// Everything that was chosen, once nothing more is coming in.
pub fn collect() -> Vec<String> {
    collect_in(&folder(), SETTLE)
}

fn collect_in(dir: &Path, settle: Duration) -> Vec<String> {
    let notes: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .collect();
    let fresh = |e: &std::fs::DirEntry| {
        let age = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
        age.is_some_and(|a| a < settle)
    };
    if notes.iter().any(fresh) {
        return Vec::new();
    }
    let mut out: Vec<String> = Vec::new();
    for n in notes {
        let list = std::fs::read(n.path()).ok().and_then(|b| serde_json::from_slice::<Vec<String>>(&b).ok());
        // Only taken if it can be removed, or the same files would be sent again and again.
        if std::fs::remove_file(n.path()).is_ok() {
            out.extend(list.unwrap_or_default());
        }
    }
    out.sort();
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_selection_that_arrives_in_pieces_is_collected_once_as_a_whole() {
        let d = std::env::temp_dir().join(format!("wirelink_outbox_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        for f in ["a b.txt", "c.txt"] {
            std::fs::write(d.join(f), b"").unwrap();
        }
        let args = |v: &[&str]| from_args(v.iter().map(|s| s.into()), &d);
        assert!(args(&["wirelink.exe", "--minimized", "c.txt"]).is_empty(), "only after --send");
        let one = args(&["wirelink.exe", "--send", "a b.txt", "missing.txt"]);
        assert_eq!(one, [d.join("a b.txt")]);
        let out = d.join("out");
        note_in(&out, &one);
        note_in(&out, &args(&["wirelink.exe", "--send", "c.txt"]));
        note_in(&out, &one);
        assert!(collect_in(&out, Duration::from_secs(60)).is_empty(), "more may be coming");
        let want = [d.join("a b.txt"), d.join("c.txt")].map(|p| p.to_string_lossy().to_string());
        assert_eq!(collect_in(&out, Duration::ZERO), want);
        assert!(collect_in(&out, Duration::ZERO).is_empty());
        let _ = std::fs::remove_dir_all(d);
    }
}
