use crate::error::{Result, WireLinkError};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use uuid::Uuid;

pub const DEFAULT_TRANSFER_PORT: u16 = 54321;
pub const DEFAULT_DISCOVERY_PORT: u16 = 54322;
pub const DISCOVERY_MULTICAST_V4: &str = "239.255.77.76";
const CONFIG_VERSION: u32 = 1;

/// Lock a mutex even if another thread panicked while holding it: one failed task must not
/// silently disable the rest of the app.
pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Write a file so that a crash or power cut leaves either the old or the new version, never half.
pub fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    fs::rename(&tmp, path)
}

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

/// Which connections WireLink may use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LinkMode {
    /// Only a cable between two computers.
    #[default]
    Wired,
    /// The local network as well. A direct cable is still used when there is one.
    Wireless,
}

fn default_true() -> bool {
    true
}

/// What this PC remembers about a paired computer besides its pinned certificate.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KnownDevice {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub os: String,
    #[serde(default)]
    pub last_seen_epoch: u64,
    /// Accept files from this computer without asking.
    #[serde(default)]
    pub auto_accept: bool,
    /// Let this computer browse and download from the shared folder.
    #[serde(default = "default_true")]
    pub allow_browse: bool,
    /// Mark files from this computer as downloaded, so the OS warns before opening programs.
    #[serde(default)]
    pub mark_downloads: bool,
}

impl Default for KnownDevice {
    fn default() -> Self {
        Self {
            name: String::new(),
            os: String::new(),
            last_seen_epoch: 0,
            auto_accept: false,
            allow_browse: true,
            mark_downloads: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default)]
    pub config_version: u32,
    pub device_id: String,
    pub device_name: String,
    pub shared_dir: String,
    pub download_dir: String,
    pub listen_port: u16,
    /// Unused since 0.3; kept so older configs and downgrades still load.
    #[serde(default)]
    pub elevated_mode: bool,
    pub target_usb4_mtu: u32,
    #[serde(default = "default_true")]
    pub require_pairing_pin: bool,
    /// Map of `device_id` -> pinned SHA-256 certificate fingerprint hex.
    pub trusted_peers: HashMap<String, String>,
    #[serde(default)]
    pub known_devices: HashMap<String, KnownDevice>,
    /// Accept files from every paired PC without asking.
    #[serde(default)]
    pub auto_accept: bool,
    #[serde(default)]
    pub duplicate_policy: DuplicatePolicy,
    /// Go on receiving by itself after a lost connection, instead of waiting for Resume.
    #[serde(default = "default_true")]
    pub auto_resume: bool,
    /// Keep a log of finished transfers.
    #[serde(default = "default_true")]
    pub history_enabled: bool,
    /// Launch WireLink (hidden in the tray) at sign-in. Off by default.
    #[serde(default)]
    pub start_with_windows: bool,
    /// Closing the window keeps WireLink running in the tray so files can still arrive.
    #[serde(default = "default_true")]
    pub close_to_tray: bool,
    /// Desktop notifications for incoming files and text.
    #[serde(default = "default_true")]
    pub notifications: bool,
    #[serde(default)]
    pub mode: LinkMode,
    /// On a shared network, let computers that are not paired see this one.
    #[serde(default = "default_true")]
    pub discoverable: bool,
    /// The first-run guide was finished or skipped.
    #[serde(default)]
    pub onboarded: bool,
    /// The "still running in the tray" note was shown once.
    #[serde(default)]
    pub tray_note_shown: bool,
    /// Where this config is stored. `None` (tests) means it is never written to disk.
    #[serde(skip)]
    pub path: Option<PathBuf>,
}

/// The settings the interface may change. Pairings and identity are deliberately not here, so a
/// stale settings screen can never restore a removed computer.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct SettingsPatch {
    pub device_name: Option<String>,
    pub shared_dir: Option<String>,
    pub download_dir: Option<String>,
    pub auto_accept: Option<bool>,
    pub duplicate_policy: Option<DuplicatePolicy>,
    pub auto_resume: Option<bool>,
    pub history_enabled: Option<bool>,
    pub start_with_windows: Option<bool>,
    pub close_to_tray: Option<bool>,
    pub notifications: Option<bool>,
    pub onboarded: Option<bool>,
    pub mode: Option<LinkMode>,
    pub discoverable: Option<bool>,
}

/// Device names travel in broadcasts and prompts: one line, no control characters, 64 at most.
pub fn clean_name(raw: &str) -> String {
    raw.chars().filter(|c| !c.is_control()).collect::<String>().trim().chars().take(64).collect()
}

fn checked_folder(raw: &str) -> Result<String> {
    let p = Path::new(raw.trim());
    if !p.is_absolute() {
        return Err(WireLinkError::Protocol("Choose a full folder path.".into()));
    }
    if !p.is_dir() {
        return Err(WireLinkError::Protocol(format!("That folder does not exist: {}", p.display())));
    }
    Ok(p.to_string_lossy().to_string())
}

impl AppConfig {
    pub fn config_dir() -> PathBuf {
        // Lets a development build run next to an installed copy without touching its data.
        #[cfg(debug_assertions)]
        if let Some(d) = std::env::var_os("WIRELINK_DEV_DIR") {
            return d.into();
        }
        #[cfg(target_os = "android")]
        return crate::phone::files_dir().join("wirelink");
        #[cfg(not(target_os = "android"))]
        dirs::config_dir().unwrap_or_else(|| PathBuf::from(".")).join("wirelink")
    }

    pub fn default_shared_dir() -> PathBuf {
        #[cfg(target_os = "android")]
        return Path::new(crate::phone::STORAGE).join("WireLinkShared");
        #[cfg(not(target_os = "android"))]
        dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")).join("WireLinkShared")
    }

    pub fn default_download_dir() -> PathBuf {
        #[cfg(target_os = "android")]
        return Path::new(crate::phone::STORAGE).join("Download/WireLink");
        #[cfg(not(target_os = "android"))]
        dirs::download_dir().unwrap_or_else(Self::default_shared_dir).join("WireLink")
    }

    fn fresh() -> Self {
        #[cfg(target_os = "android")]
        let hostname = crate::phone::device_name();
        #[cfg(not(target_os = "android"))]
        let hostname = sysinfo::System::host_name().unwrap_or_else(|| "My computer".to_string());
        Self {
            config_version: CONFIG_VERSION,
            device_id: Uuid::new_v4().to_string(),
            device_name: clean_name(&hostname),
            shared_dir: Self::default_shared_dir().to_string_lossy().to_string(),
            download_dir: Self::default_download_dir().to_string_lossy().to_string(),
            listen_port: DEFAULT_TRANSFER_PORT,
            elevated_mode: false,
            target_usb4_mtu: 9000,
            require_pairing_pin: true,
            trusted_peers: HashMap::new(),
            known_devices: HashMap::new(),
            auto_accept: false,
            duplicate_policy: DuplicatePolicy::Rename,
            auto_resume: true,
            history_enabled: true,
            start_with_windows: false,
            close_to_tray: true,
            notifications: true,
            onboarded: false,
            mode: if cfg!(target_os = "android") { LinkMode::Wireless } else { LinkMode::Wired },
            discoverable: true,
            tray_note_shown: false,
            path: None,
        }
    }

    /// Load the settings. Never fails: a damaged file is set aside and the backup or defaults are
    /// used, and the returned notes tell the user what happened.
    pub fn load(dir: &Path) -> (Self, Vec<String>) {
        let path = dir.join("config.json");
        let backup = dir.join("config.json.bak");
        let mut notes = Vec::new();
        let read = |p: &Path| -> Option<AppConfig> {
            // A virus scanner or backup program may hold the file for a moment; that is no damage.
            let mut text = fs::read_to_string(p);
            for _ in 0..10 {
                match &text {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => std::thread::sleep(std::time::Duration::from_millis(200)),
                    _ => break,
                }
                text = fs::read_to_string(p);
            }
            serde_json::from_str(&text.ok()?).ok()
        };

        let mut cfg = if !path.exists() && !backup.exists() {
            Self::fresh()
        } else if let Some(c) = read(&path) {
            c
        } else {
            let _ = fs::rename(&path, dir.join("config.damaged.json"));
            match read(&backup) {
                Some(c) => {
                    notes.push("Your settings file was damaged, so WireLink restored the last good copy. Check your paired computers and folders.".into());
                    c
                }
                None => {
                    notes.push(
                        "Your settings file was damaged and could not be restored. WireLink started with default settings, so you need to pair your computers again.".into(),
                    );
                    Self::fresh()
                }
            }
        };
        cfg.path = Some(path);
        if cfg.listen_port == 0 {
            cfg.listen_port = DEFAULT_TRANSFER_PORT;
        }
        if cfg.config_version < 1 {
            cfg.elevated_mode = false;
            // Someone who already paired a computer does not need the first-run guide.
            cfg.onboarded = !cfg.trusted_peers.is_empty();
            cfg.config_version = CONFIG_VERSION;
        }
        let ids: Vec<String> = cfg.trusted_peers.keys().cloned().collect();
        for id in ids {
            cfg.known_devices.entry(id).or_default();
        }
        for (what, folder) in [("download", &cfg.download_dir), ("shared", &cfg.shared_dir)] {
            // Android asks for access to the storage on the first screen, after this.
            if fs::create_dir_all(folder).is_err() && !cfg!(target_os = "android") {
                notes.push(format!(
                    "Your {what} folder is not available right now: {folder}. Reconnect the drive or choose another folder in Settings."
                ));
            }
        }
        if let Err(e) = cfg.save() {
            notes.push(format!("WireLink could not save its settings: {e}"));
        }
        (cfg, notes)
    }

    pub fn save(&self) -> Result<()> {
        let Some(path) = &self.path else { return Ok(()) };
        let json = serde_json::to_string_pretty(self)?;
        // Keep the last version that parses as a backup.
        if fs::read_to_string(path).ok().and_then(|t| serde_json::from_str::<AppConfig>(&t).ok()).is_some() {
            let _ = fs::copy(path, path.with_file_name("config.json.bak"));
        }
        write_atomic(path, json.as_bytes())?;
        Ok(())
    }

    /// Save to the backup as well, so restoring it can never bring back access that was taken away.
    pub fn save_everywhere(&self) -> Result<()> {
        self.save()?;
        if let Some(path) = &self.path {
            fs::copy(path, path.with_file_name("config.json.bak"))?;
        }
        Ok(())
    }

    /// Validate and apply a change from the interface, then save it. On error nothing changes.
    pub fn apply(&mut self, p: SettingsPatch) -> Result<()> {
        let mut next = self.clone();
        if let Some(n) = p.device_name {
            let n = clean_name(&n);
            if n.is_empty() {
                return Err(WireLinkError::Protocol("Enter a name for this computer.".into()));
            }
            next.device_name = n;
        }
        if let Some(d) = p.shared_dir {
            next.shared_dir = checked_folder(&d)?;
        }
        if let Some(d) = p.download_dir {
            next.download_dir = checked_folder(&d)?;
        }
        macro_rules! set { ($($f:ident),*) => { $( if let Some(v) = p.$f { next.$f = v; } )* } }
        set!(auto_accept, duplicate_policy, auto_resume, history_enabled, start_with_windows, close_to_tray, notifications, onboarded, mode, discoverable);
        if next.auto_accept != self.auto_accept || next.shared_dir != self.shared_dir {
            next.save_everywhere()?;
        } else {
            next.save()?;
        }
        *self = next;
        Ok(())
    }

    /// Strangers on the network do not get to know this computer. Does not matter on a cable.
    pub fn hidden(&self) -> bool {
        // A phone goes along to every café, so strangers see it only while WireLink is on its screen.
        #[cfg(target_os = "android")]
        if self.mode == LinkMode::Wireless && !crate::phone::is_visible() {
            return true;
        }
        self.mode == LinkMode::Wireless && !self.discoverable
    }

    /// A plain warning when the shared folder exposes more than people usually intend.
    pub fn shared_warning(&self) -> Option<String> {
        let p = Path::new(&self.shared_dir);
        let is = |q: Option<PathBuf>| q.map(|q| q == p).unwrap_or(false);
        if cfg!(target_os = "android") && p.parent().is_none_or(|d| d == Path::new("/storage") || d == Path::new("/storage/emulated")) {
            Some("Paired computers can open and download everything on this device or card, including all photos. Choose a folder to share less.".into())
        } else if p.parent().is_none() {
            Some("This shares a whole drive. Paired computers can download everything on it.".into())
        } else if is(dirs::home_dir()) || dirs::home_dir().map(|h| h.starts_with(p)).unwrap_or(false) {
            Some("This shares your whole user folder, including private app data. A dedicated folder is safer.".into())
        } else {
            None
        }
    }

    pub fn device(&self, device_id: &str) -> KnownDevice {
        self.known_devices.get(device_id).cloned().unwrap_or_default()
    }

    /// The paired device that owns this certificate.
    pub fn device_id_for(&self, fingerprint: &str) -> Option<String> {
        self.trusted_peers.iter().find(|(_, v)| v.eq_ignore_ascii_case(fingerprint)).map(|(k, _)| k.clone())
    }

    /// In-memory settings for tests; never touches the user's files.
    #[cfg(test)]
    pub fn for_test(name: &str, dir: &Path) -> Self {
        let (shared, down) = (dir.join("shared"), dir.join("down"));
        fs::create_dir_all(&shared).unwrap();
        fs::create_dir_all(&down).unwrap();
        Self {
            device_id: format!("id-{name}"),
            device_name: name.into(),
            shared_dir: shared.to_string_lossy().to_string(),
            download_dir: down.to_string_lossy().to_string(),
            ..Self::fresh()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("wirelink_cfg_{}_{name}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_damaged_config_falls_back_to_the_backup_and_never_fails() {
        let d = dir("damaged");
        let mut c = AppConfig::for_test("pc", &d);
        c.path = Some(d.join("config.json"));
        c.trusted_peers.insert("x".into(), "ab".into());
        c.save().unwrap();
        c.save().unwrap(); // the second save leaves a backup
        fs::write(d.join("config.json"), "{ \"device_id\": ").unwrap();
        let (r, notes) = AppConfig::load(&d);
        assert_eq!(r.trusted_peers.get("x").map(String::as_str), Some("ab"), "pairings survive");
        assert_eq!(notes.len(), 1);
        assert!(d.join("config.damaged.json").exists());
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn a_missing_download_drive_is_a_note_not_a_crash_and_keeps_the_setting() {
        let d = dir("drive");
        let mut c = AppConfig::for_test("pc", &d);
        c.path = Some(d.join("config.json"));
        // A file where the folder should be: cannot be created on any OS.
        fs::write(d.join("blocker"), b"x").unwrap();
        c.download_dir = d.join("blocker").join("in").to_string_lossy().to_string();
        c.save().unwrap();
        let (r, notes) = AppConfig::load(&d);
        assert_eq!(r.download_dir, c.download_dir);
        assert!(notes[0].contains("download folder"));
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn configs_from_older_versions_load_and_turn_admin_mode_off() {
        let d = dir("old");
        fs::write(
            d.join("config.json"),
            serde_json::json!({
                "device_id": "a", "device_name": "PC", "shared_dir": d.join("s"), "download_dir": d.join("d"),
                "listen_port": 54321, "elevated_mode": true, "target_usb4_mtu": 9000,
                "require_pairing_pin": true, "trusted_peers": {"b": "ff"}
            })
            .to_string(),
        )
        .unwrap();
        let (c, notes) = AppConfig::load(&d);
        assert!(notes.is_empty(), "{notes:?}");
        assert!(!c.elevated_mode && c.onboarded);
        assert!(c.known_devices["b"].allow_browse, "existing pairings keep working");
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn settings_changes_are_validated() {
        let d = dir("patch");
        let mut c = AppConfig::for_test("pc", &d);
        let before = c.download_dir.clone();
        assert!(c.apply(SettingsPatch { download_dir: Some(d.join("typo").to_string_lossy().into()), ..Default::default() }).is_err());
        assert!(c.apply(SettingsPatch { device_name: Some(" \n ".into()), ..Default::default() }).is_err());
        assert_eq!(c.download_dir, before);
        c.apply(SettingsPatch { device_name: Some("Desk\n PC".into()), ..Default::default() }).unwrap();
        assert_eq!(c.device_name, "Desk PC");
        let _ = fs::remove_dir_all(d);
    }
}
