//! Works out which files a send consists of. Nothing is left out silently: whatever cannot be
//! read is reported, and empty folders are sent too.

use crate::security::path_guard::sanitize_component;
use crate::transfer::files::read_meta;
use crate::transfer::store::{FileItem, Root};
use std::collections::HashSet;
use std::path::Path;
use walkdir::WalkDir;

pub struct Plan {
    pub files: Vec<FileItem>,
    pub problems: Vec<String>,
}

pub fn join(a: &str, b: &str) -> String {
    match (a.trim_matches('/'), b.trim_matches('/')) {
        ("", b) => b.into(),
        (a, "") => a.into(),
        (a, b) => format!("{a}/{b}"),
    }
}

/// Two names that would be the same file on Windows or macOS must not overwrite each other.
pub fn unique(used: &mut HashSet<String>, rel: String) -> String {
    if used.insert(rel.to_lowercase()) {
        return rel;
    }
    let (dir, name) = rel.rsplit_once('/').map_or(("", rel.as_str()), |(d, n)| (d, n));
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => name.split_at(i),
        _ => (name, ""),
    };
    (1..)
        .map(|n| join(dir, &format!("{stem} ({n}){ext}")))
        .find(|c| used.insert(c.to_lowercase()))
        .expect("numbers do not run out")
}

pub fn plan_send(roots: &[Root], dest: &str, progress: impl Fn(u32, u64), stop: impl Fn() -> bool) -> Plan {
    let mut out = Plan { files: Vec::new(), problems: Vec::new() };
    let mut used = HashSet::new();
    let mut bytes = 0u64;
    for root in roots {
        let path = Path::new(&root.path);
        let name = path.file_name().map(|n| n.to_string_lossy().to_string());
        // A whole drive has no name; use its letter.
        let name = sanitize_component(&name.unwrap_or_else(|| root.path.replace([':', '\\', '/'], "") + " drive"));
        let top = unique(&mut used, join(dest, &name));
        if path.is_file() {
            match std::fs::metadata(path) {
                Ok(m) => {
                    let mut f = FileItem::new(top, root.path.clone(), m.len());
                    f.modified_ms = read_meta(&m).modified_ms;
                    bytes += f.size;
                    out.files.push(f);
                }
                Err(e) => out.problems.push(format!("{}: {e}", root.path)),
            }
            continue;
        }
        let mut dirs: Vec<(String, String)> = Vec::new();
        let mut parents = HashSet::new();
        for entry in WalkDir::new(path).sort_by_file_name() {
            if stop() {
                return out;
            }
            let entry = match entry {
                Ok(e) => e,
                Err(e) => {
                    let what = e.path().unwrap_or(path).display().to_string();
                    let why = e.io_error().map(|e| e.to_string()).unwrap_or_else(|| "cannot be read".into());
                    out.problems.push(format!("{what}: {why}"));
                    continue;
                }
            };
            let p = entry.path();
            let rel = p
                .strip_prefix(path)
                .unwrap_or(p)
                .components()
                .map(|c| sanitize_component(&c.as_os_str().to_string_lossy()))
                .collect::<Vec<_>>()
                .join("/");
            let rel = join(&top, &rel);
            if entry.depth() > 0 {
                parents.insert(rel.rsplit_once('/').map(|(d, _)| d.to_string()).unwrap_or_default());
            }
            // The chosen folder may itself be a link; only links further down are not followed.
            if entry.file_type().is_dir() || entry.depth() == 0 && p.is_dir() {
                dirs.push((rel, p.to_string_lossy().to_string()));
                continue;
            }
            match std::fs::metadata(p) {
                Ok(m) if m.is_file() => {
                    let mut f = FileItem::new(unique(&mut used, rel), p.to_string_lossy().to_string(), m.len());
                    f.modified_ms = read_meta(&m).modified_ms;
                    bytes += f.size;
                    out.files.push(f);
                    if out.files.len() % 256 == 0 {
                        progress(out.files.len() as u32, bytes);
                    }
                }
                Ok(m) if m.is_dir() => out.problems.push(format!("{}: links to folders are not followed", p.display())),
                Ok(_) => out.problems.push(format!("{}: not a regular file", p.display())),
                Err(e) => out.problems.push(format!("{}: {e}", p.display())),
            }
        }
        for (rel, src) in dirs {
            if !parents.contains(&rel) {
                let mut d = FileItem::new(rel, src, 0);
                d.is_dir = true;
                out.files.push(d);
            }
        }
    }
    progress(out.files.len() as u32, bytes);
    out
}

pub fn label(roots: &[Root]) -> String {
    match roots {
        [one] => one.path.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or("item").to_string(),
        many => format!("{} items", many.len()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_keep_structure_empty_folders_count_and_same_names_stay_apart() {
        let root = std::env::temp_dir().join(format!("wirelink_plan_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for d in ["photos/2024/trip", "photos/empty", "a", "b"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        for f in ["photos/a.jpg", "photos/2024/trip/b.jpg", "a/report.pdf", "b/report.pdf"] {
            std::fs::write(root.join(f), b"12").unwrap();
        }
        let r = |p: &str| Root { path: root.join(p).to_string_lossy().into(), is_dir: false, size: 0, modified_ms: None };
        let p = plan_send(&[r("photos"), r("a/report.pdf"), r("b/report.pdf")], "inbox", |_, _| {}, || false);
        assert!(p.problems.is_empty());
        let mut got: Vec<_> = p.files.iter().map(|f| (f.rel.as_str(), f.is_dir)).collect();
        got.sort();
        assert_eq!(
            got,
            vec![
                ("inbox/photos/2024/trip/b.jpg", false),
                ("inbox/photos/a.jpg", false),
                ("inbox/photos/empty", true),
                ("inbox/report (1).pdf", false),
                ("inbox/report.pdf", false),
            ]
        );
        let p = plan_send(&[r("missing")], "", |_, _| {}, || false);
        assert_eq!((p.files.len(), p.problems.len()), (0, 1), "a vanished item is reported");
        let _ = std::fs::remove_dir_all(root);
    }
}
