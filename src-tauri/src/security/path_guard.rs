use crate::error::{Result, WireLinkError};
use std::path::{Component, Path, PathBuf};

const WINDOWS_RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "COM¹", "COM²", "COM³", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9", "LPT¹",
    "LPT²", "LPT³",
];

fn is_reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").trim_end().to_uppercase();
    WINDOWS_RESERVED.contains(&stem.as_str())
}

/// Sanitize a single filename/directory component for cross-OS safety (Win/Mac/Linux).
pub fn sanitize_component(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let cleaned = cleaned.trim_end_matches([' ', '.']).to_string();
    if cleaned.is_empty() {
        return "_".to_string();
    }
    if is_reserved(&cleaned) {
        return format!("_{cleaned}");
    }
    cleaned
}

fn components(relative_path: &str) -> Result<Vec<String>> {
    if relative_path.len() > 8192 {
        return Err(WireLinkError::Security("the path is too long".into()));
    }
    let mut out = Vec::new();
    for comp in Path::new(relative_path).components() {
        match comp {
            Component::Normal(part) => {
                let name = part.to_str().ok_or_else(|| WireLinkError::Security("unreadable file name".into()))?;
                if name.contains('\0') {
                    return Err(WireLinkError::Security("invalid file name".into()));
                }
                out.push(name.to_string());
            }
            Component::CurDir => continue,
            _ => return Err(WireLinkError::Security("the path leaves the allowed folder".into())),
        }
    }
    Ok(out)
}

/// The deepest part of `path` that exists must really be inside `root` once links are followed.
/// Checking only the full path would miss a link in the middle of a path that is about to be created.
fn check_contained(root: &Path, path: &Path) -> Result<()> {
    let canon_root = root.canonicalize()?;
    let mut probe = path.to_path_buf();
    loop {
        // symlink_metadata also sees a dangling link, which exists() would report as missing.
        if probe.symlink_metadata().is_ok() {
            let real = probe
                .canonicalize()
                .map_err(|_| WireLinkError::Security("a link points outside the allowed folder".into()))?;
            if !real.starts_with(&canon_root) {
                return Err(WireLinkError::Security("a link points outside the allowed folder".into()));
            }
            return Ok(());
        }
        if !probe.pop() {
            return Err(WireLinkError::Security("the folder is not available".into()));
        }
    }
}

/// Resolve a peer-supplied path for writing: names are made safe for every OS.
pub fn resolve_safe_path(root_dir: &Path, relative_path: &str) -> Result<PathBuf> {
    crate::transfer::files::make_dir(root_dir)?;
    let mut resolved = root_dir.to_path_buf();
    for name in components(relative_path)? {
        resolved.push(sanitize_component(&name));
    }
    check_contained(root_dir, &resolved)?;
    Ok(resolved)
}

/// Resolve a peer-supplied path for reading an existing item. Names are not rewritten (a Mac or
/// Linux file may legally contain ':'), but anything Windows treats specially is refused there.
pub fn resolve_existing(root_dir: &Path, relative_path: &str) -> Result<PathBuf> {
    let mut resolved = root_dir.to_path_buf();
    for name in components(relative_path)? {
        if cfg!(windows) && (name.contains(':') || is_reserved(&name)) {
            return Err(WireLinkError::Security("invalid file name".into()));
        }
        resolved.push(name);
    }
    check_contained(root_dir, &resolved)?;
    // WireLink's own settings hold this computer's private key; never serve them.
    if let (Ok(real), Ok(own)) = (resolved.canonicalize(), crate::config::AppConfig::config_dir().canonicalize()) {
        if real.starts_with(&own) {
            return Err(WireLinkError::Security("this folder is private".into()));
        }
    }
    Ok(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn traversal_and_special_names_are_refused_or_made_safe() {
        let root = std::env::temp_dir().join(format!("wirelink_guard_{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        for bad in ["../x", "a/../../x", "/etc/passwd"] {
            assert!(resolve_safe_path(&root, bad).is_err(), "{bad}");
            assert!(resolve_existing(&root, bad).is_err(), "{bad}");
        }
        assert_eq!(resolve_safe_path(&root, "a/NUL.txt").unwrap(), root.join("a").join("_NUL.txt"));
        assert_eq!(sanitize_component("10:30 ..."), "10_30");
        assert_eq!(sanitize_component("nul .txt"), "_nul .txt");
        let _ = fs::remove_dir_all(root);
    }

    /// A link inside the folder must not let a *new* file be created outside it.
    #[test]
    fn links_cannot_be_used_to_create_files_outside() {
        let base = std::env::temp_dir().join(format!("wirelink_link_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let (root, outside) = (base.join("root"), base.join("outside"));
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&outside).unwrap();
        let link = root.join("link");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        #[cfg(windows)]
        {
            // Junctions need no special rights, unlike symlinks.
            let ok = std::process::Command::new("cmd")
                .args(["/c", "mklink", "/J"])
                .arg(&link)
                .arg(&outside)
                .output()
                .unwrap();
            assert!(ok.status.success());
        }
        assert!(resolve_safe_path(&root, "link/new/file.txt").is_err());
        assert!(resolve_safe_path(&root, "fine/new/file.txt").is_ok());
        #[cfg(windows)]
        let _ = fs::remove_dir(&link);
        let _ = fs::remove_dir_all(base);
    }
}
