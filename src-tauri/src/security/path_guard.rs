use crate::error::{Result, WireLinkError};
use std::path::{Component, Path, PathBuf};

const WINDOWS_RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Sanitize a single filename/directory component for cross-OS safety (Win/Mac/Linux).
pub fn sanitize_component(name: &str) -> String {
    let mut cleaned: String = name
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();

    cleaned = cleaned.trim_end_matches(|c| c == ' ' || c == '.').to_string();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        return "_".to_string();
    }

    let stem = cleaned.split('.').next().unwrap_or("").to_uppercase();
    if WINDOWS_RESERVED.contains(&stem.as_str()) {
        cleaned = format!("_{cleaned}");
    }
    cleaned
}

/// Strictly resolve a peer-supplied relative path inside `root_dir`.
/// Blocks `..`, absolute paths, root prefixes, and symlink escapes outside `root_dir`.
pub fn resolve_safe_path(root_dir: &Path, relative_path: &str) -> Result<PathBuf> {
    let rel = Path::new(relative_path);
    let mut resolved = root_dir.to_path_buf();

    for comp in rel.components() {
        match comp {
            Component::Normal(part) => {
                let name = part
                    .to_str()
                    .ok_or_else(|| WireLinkError::Security("Non-UTF8 path rejected".into()))?;
                if name.contains('\0') {
                    return Err(WireLinkError::Security("Null byte in path".into()));
                }
                resolved.push(sanitize_component(name));
            }
            Component::CurDir => continue,
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(WireLinkError::Security(format!(
                    "Illegal path component in '{relative_path}'"
                )));
            }
        }
    }

    // If the resolved path exists, canonicalize both to block symlink escapes.
    if root_dir.exists() && resolved.exists() {
        let canon_root = root_dir.canonicalize()?;
        let canon_target = resolved.canonicalize()?;
        if !canon_target.starts_with(&canon_root) {
            return Err(WireLinkError::Security(
                "Symlink escape outside shared root rejected".into(),
            ));
        }
    }

    Ok(resolved)
}
