use crate::config::AppConfig;
use crate::error::Result;
use sha2::{Digest, Sha256};

/// Derive a deterministic 6-digit Short Authentication String (PIN) from both peers' fingerprints.
/// Both computers display the exact same 6 digits so the user can verify there is no MITM.
pub fn derive_pairing_pin(fp_a: &str, fp_b: &str) -> String {
    let (first, second) = if fp_a <= fp_b {
        (fp_a, fp_b)
    } else {
        (fp_b, fp_a)
    };
    let mut hasher = Sha256::new();
    hasher.update(first.as_bytes());
    hasher.update(b":");
    hasher.update(second.as_bytes());
    let digest = hasher.finalize();
    let num = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]) % 1_000_000;
    format!("{num:06}")
}

pub fn trust_peer(cfg: &mut AppConfig, device_id: String, fingerprint_sha256: String) -> Result<()> {
    cfg.trusted_peers
        .insert(device_id, fingerprint_sha256.to_lowercase());
    cfg.save()
}

pub fn remove_peer(cfg: &mut AppConfig, device_id: &str) -> Result<()> {
    cfg.trusted_peers.remove(device_id);
    cfg.save()
}

pub fn is_trusted(cfg: &AppConfig, device_id: &str, fingerprint_sha256: &str) -> bool {
    cfg.trusted_peers
        .get(device_id)
        .map(|pinned| pinned.eq_ignore_ascii_case(fingerprint_sha256))
        .unwrap_or(false)
}
