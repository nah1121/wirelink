use crate::error::Result;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use uuid::Uuid;

pub const DEFAULT_TRANSFER_PORT: u16 = 54321;
pub const DEFAULT_DISCOVERY_PORT: u16 = 54322;
pub const DISCOVERY_MULTICAST_V4: &str = "239.255.77.76";

/// What to do when an incoming file has the same name as one that already exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DuplicatePolicy {
    /// Keep both: the new file becomes `name (1).ext`.
    #[default]
    Rename,
    Replace,
    Skip,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    pub device_id: String,
    pub device_name: String,
    pub shared_dir: String,
    pub download_dir: String,
    pub listen_port: u16,
    /// `true` in current dev/pro build (auto-tunes MTU, Win firewall, Linux thunderbolt-net).
    /// Flip to `false` for unelevated commercial distribution.
    pub elevated_mode: bool,
    pub target_usb4_mtu: u32,
    pub require_pairing_pin: bool,
    /// Map of `device_id` -> pinned SHA-256 certificate fingerprint hex.
    pub trusted_peers: HashMap<String, String>,
    /// Skip the accept/decline prompt for incoming files from paired PCs.
    #[serde(default)]
    pub auto_accept: bool,
    #[serde(default)]
    pub duplicate_policy: DuplicatePolicy,
    /// Keep a log of finished transfers.
    #[serde(default = "default_true")]
    pub history_enabled: bool,
    /// Launch WireLink (hidden in the tray) when you sign in to Windows. Off by default.
    #[serde(default)]
    pub start_with_windows: bool,
    /// Closing the window keeps WireLink running in the tray so files can still arrive.
    #[serde(default = "default_true")]
    pub close_to_tray: bool,
    /// Desktop notifications for incoming files and text.
    #[serde(default = "default_true")]
    pub notifications: bool,
}

impl AppConfig {
    pub fn config_dir() -> PathBuf {
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("wirelink")
    }

    pub fn config_path() -> PathBuf {
        Self::config_dir().join("config.json")
    }

    pub fn default_shared_dir() -> PathBuf {
        dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("WireLinkShared")
    }

    pub fn default_download_dir() -> PathBuf {
        dirs::download_dir()
            .unwrap_or_else(Self::default_shared_dir)
            .join("WireLink")
    }

    pub fn load_or_create() -> Result<Self> {
        let path = Self::config_path();
        if path.exists() {
            let raw = fs::read_to_string(&path)?;
            let mut cfg: AppConfig = serde_json::from_str(&raw)?;
            fs::create_dir_all(&cfg.shared_dir)?;
            fs::create_dir_all(&cfg.download_dir)?;
            if cfg.listen_port == 0 {
                cfg.listen_port = DEFAULT_TRANSFER_PORT;
            }
            return Ok(cfg);
        }

        let hostname = sysinfo::System::host_name().unwrap_or_else(|| "WireLink-PC".to_string());
        let shared = Self::default_shared_dir();
        let downloads = Self::default_download_dir();
        fs::create_dir_all(Self::config_dir())?;
        fs::create_dir_all(&shared)?;
        fs::create_dir_all(&downloads)?;

        let cfg = Self {
            device_id: Uuid::new_v4().to_string(),
            device_name: hostname,
            shared_dir: shared.to_string_lossy().to_string(),
            download_dir: downloads.to_string_lossy().to_string(),
            listen_port: DEFAULT_TRANSFER_PORT,
            elevated_mode: true, // Current dev build runs elevated; flip false for commercial unelevated release.
            target_usb4_mtu: 9000,
            require_pairing_pin: true,
            trusted_peers: HashMap::new(),
            auto_accept: false,
            duplicate_policy: DuplicatePolicy::Rename,
            history_enabled: true,
            start_with_windows: false,
            close_to_tray: true,
            notifications: true,
        };
        cfg.save()?;
        Ok(cfg)
    }

    pub fn save(&self) -> Result<()> {
        fs::create_dir_all(Self::config_dir())?;
        let json = serde_json::to_string_pretty(self)?;
        fs::write(Self::config_path(), json)?;
        Ok(())
    }
}
