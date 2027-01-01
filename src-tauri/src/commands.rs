//! What the interface can ask for. Everything that may take time is async or on another thread.

use crate::config::{lock, DuplicatePolicy, KnownDevice, LinkMode, SettingsPatch};
use crate::error::{Result, WireLinkError};
use crate::network::diagnostics::{build_diagnostics, DiagnosticReport};
use crate::network::discovery::PeerInfo;
use crate::protocol::frames::RemoteEntry;
use crate::transfer::approvals::IncomingRequest;
use crate::transfer::engine::{Engine, ReceivedText};
use crate::transfer::history::HistoryEntry;
use crate::transfer::store::{BatchView, FilesPage, Root};
use crate::{Chosen, RecentLog, StartNotes};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, State};
#[cfg(desktop)]
use tauri_plugin_opener::OpenerExt;

type Eng<'a> = State<'a, Arc<Engine>>;

fn fail<T>(m: impl Into<String>) -> Result<T> {
    Err(WireLinkError::Protocol(m.into()))
}

/// Run something that blocks (disk, UAC prompts) without freezing the app.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| WireLinkError::Protocol(format!("Something went wrong: {e}")))
}

#[derive(Serialize)]
pub struct SettingsView {
    device_name: String,
    shared_dir: String,
    shared_warning: Option<String>,
    download_dir: String,
    auto_accept: bool,
    duplicate_policy: DuplicatePolicy,
    auto_resume: bool,
    history_enabled: bool,
    start_with_windows: bool,
    close_to_tray: bool,
    notifications: bool,
    onboarded: bool,
    mode: LinkMode,
    discoverable: bool,
}

fn settings(e: &Engine) -> SettingsView {
    let c = lock(&e.cfg);
    SettingsView {
        device_name: c.device_name.clone(),
        shared_dir: c.shared_dir.clone(),
        shared_warning: c.shared_warning(),
        download_dir: c.download_dir.clone(),
        auto_accept: c.auto_accept,
        duplicate_policy: c.duplicate_policy,
        auto_resume: c.auto_resume,
        history_enabled: c.history_enabled,
        start_with_windows: c.start_with_windows,
        close_to_tray: c.close_to_tray,
        notifications: c.notifications,
        onboarded: c.onboarded,
        mode: c.mode,
        discoverable: c.discoverable,
    }
}

#[derive(Clone, Serialize)]
pub struct DeviceView {
    device_id: String,
    #[serde(flatten)]
    info: KnownDevice,
}

/// Paired computers, whether or not they are connected.
pub fn devices(e: &Engine) -> Vec<DeviceView> {
    let c = lock(&e.cfg);
    let mut v: Vec<DeviceView> =
        c.trusted_peers.keys().map(|id| DeviceView { device_id: id.clone(), info: c.device(id) }).collect();
    v.sort_by_key(|d| (d.info.name.to_lowercase(), d.device_id.clone()));
    v
}

pub fn peers(e: &Engine) -> Vec<PeerInfo> {
    let mut v: Vec<PeerInfo> = lock(&e.peers).values().cloned().collect();
    v.sort_by_key(|p| (!p.trusted, p.device_name.to_lowercase(), p.device_id.clone()));
    v
}

#[derive(Serialize)]
pub struct Snapshot {
    version: String,
    os: &'static str,
    settings: SettingsView,
    devices: Vec<DeviceView>,
    peers: Vec<PeerInfo>,
    transfers: Vec<BatchView>,
    requests: Vec<IncomingRequest>,
    texts: Vec<ReceivedText>,
    pairing: Option<crate::protocol::pairing::PairingView>,
    notes: Vec<String>,
}

/// Everything the interface needs when it starts or reloads.
#[tauri::command]
pub fn snapshot(app: AppHandle, e: Eng, notes: State<StartNotes>, pairing: State<crate::PairingNow>) -> Snapshot {
    Snapshot {
        version: app.package_info().version.to_string(),
        os: std::env::consts::OS,
        settings: settings(&e),
        devices: devices(&e),
        peers: peers(&e),
        transfers: e.store.views(),
        requests: e.approvals.open(),
        texts: lock(&e.texts).clone(),
        pairing: lock(&pairing.0).clone(),
        notes: std::mem::take(&mut *lock(&notes.0)),
    }
}

#[tauri::command]
pub async fn get_diagnostics(e: Eng<'_>) -> Result<DiagnosticReport> {
    let error = lock(&e.listener_error).clone();
    blocking(move || build_diagnostics(error)).await
}

#[tauri::command]
pub async fn update_settings(app: AppHandle, e: Eng<'_>, patch: SettingsPatch) -> Result<SettingsView> {
    if let Some(want) = patch.start_with_windows {
        if let Err(err) = crate::desktop::apply_autostart(&app, want) {
            return fail(format!("Could not change starting at sign-in: {err}"));
        }
    }
    let history = patch.history_enabled;
    let mode = patch.mode;
    lock(&e.cfg).apply(patch)?;
    if let Some(m) = mode {
        crate::network::interface::set_wireless(m == LinkMode::Wireless);
        if m == LinkMode::Wired {
            lock(&e.peers).retain(|_, p| !p.cable_kind.is_shared());
            let _ = app.emit("peers", peers(&e));
        }
        let error = lock(&e.listener_error).clone();
        let _ = app.emit("diagnostics", blocking(move || build_diagnostics(error)).await?);
    }
    if let Some(on) = history {
        e.history.set_enabled(on);
    }
    Ok(settings(&e))
}

// ---- computers ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct DevicePatch {
    auto_accept: Option<bool>,
    allow_browse: Option<bool>,
    mark_downloads: Option<bool>,
}

#[tauri::command]
pub async fn update_device(e: Eng<'_>, device_id: String, patch: DevicePatch) -> Result<Vec<DeviceView>> {
    {
        let mut c = lock(&e.cfg);
        let mut next = c.clone();
        if !next.trusted_peers.contains_key(&device_id) {
            return fail("This computer is no longer paired.");
        }
        let d = next.known_devices.entry(device_id).or_default();
        d.auto_accept = patch.auto_accept.unwrap_or(d.auto_accept);
        d.allow_browse = patch.allow_browse.unwrap_or(d.allow_browse);
        d.mark_downloads = patch.mark_downloads.unwrap_or(d.mark_downloads);
        next.save_everywhere()?;
        *c = next;
    }
    Ok(devices(&e))
}

#[tauri::command]
pub async fn remove_device(e: Eng<'_>, device_id: String) -> Result<()> {
    e.forget_peer(&device_id)
}

#[tauri::command]
pub async fn start_pairing(e: Eng<'_>, device_id: String) -> Result<String> {
    let peer = lock(&e.peers).get(&device_id).cloned();
    match peer {
        Some(p) => crate::protocol::pairing::start(&e, p),
        None => fail("That computer is not connected any more. Check the cable."),
    }
}

/// For networks that keep computers from finding each other: ask one address directly.
#[tauri::command]
pub async fn find_address(e: Eng<'_>, address: String) -> Result<String> {
    let Ok(ip) = address.trim().parse::<std::net::Ipv4Addr>() else {
        return fail("Enter an address like 192.168.1.20. It is on the Computers page of the other computer.");
    };
    if !blocking(move || crate::network::interface::is_peer_on_cable((ip, 1).into())).await? {
        return fail(format!("{ip} is not on the same network as this computer."));
    }
    lock(&e.hints).typed.insert(ip, None);
    for _ in 0..30 {
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        let found = lock(&e.hints).typed.get(&ip).cloned().flatten();
        if let Some(name) = found {
            lock(&e.hints).typed.remove(&ip);
            return Ok(name);
        }
    }
    lock(&e.hints).typed.remove(&ip);
    fail(format!("Nothing answered at {ip}. Check that WireLink is open there and set to Wireless. Guest networks often block computers from reaching each other."))
}

#[tauri::command]
pub fn respond_pairing(e: Eng, session_id: String, accept: bool) -> bool {
    e.pairing.respond(&session_id, accept)
}

// ---- files -------------------------------------------------------------------------------

#[tauri::command]
pub async fn browse(e: Eng<'_>, device_id: String, path: String) -> Result<Vec<RemoteEntry>> {
    e.browse(&device_id, &path).await
}

#[tauri::command]
pub async fn make_folder(e: Eng<'_>, device_id: String, path: String) -> Result<()> {
    e.mkdir(&device_id, &path).await
}

/// `dest`: folder below the other computer's download folder; empty for the folder itself.
#[tauri::command]
pub async fn send_paths(e: Eng<'_>, device_id: String, paths: Vec<PathBuf>, dest: Option<String>, label: Option<String>) -> Result<String> {
    e.send(&device_id, paths, dest.unwrap_or_default(), label)
}

/// Files chosen in the right-click menu, the tray or the Dock. Handed out once.
#[tauri::command]
pub fn take_chosen(chosen: State<Chosen>) -> Vec<String> {
    std::mem::take(&mut *lock(&chosen.0))
}

#[tauri::command]
pub async fn download(e: Eng<'_>, device_id: String, items: Vec<RemoteEntry>) -> Result<String> {
    e.download(&device_id, items)
}

#[tauri::command]
pub async fn pause_transfer(e: Eng<'_>, id: String) -> Result<()> {
    e.stop(&id, false).await
}

#[tauri::command]
pub async fn cancel_transfer(e: Eng<'_>, id: String) -> Result<()> {
    e.stop(&id, true).await
}

/// Resume and retry both continue on the same card.
#[tauri::command]
pub async fn resume_transfer(e: Eng<'_>, id: String) -> Result<()> {
    e.resume(&id).await
}

#[tauri::command]
pub fn remove_transfer(e: Eng, id: String) -> bool {
    e.store.remove(&id)
}

#[tauri::command]
pub fn clear_finished(e: Eng) {
    e.store.clear_finished()
}

#[tauri::command]
pub async fn transfer_files(e: Eng<'_>, id: String, only_failed: bool, offset: usize, limit: usize) -> Result<FilesPage> {
    match e.store.files(&id, only_failed, offset, limit) {
        Some(p) => Ok(p),
        None => fail("That transfer is no longer in the list."),
    }
}

#[tauri::command]
pub fn respond_incoming(e: Eng, request_id: String, accept: bool) -> bool {
    e.approvals.respond(&request_id, accept)
}

#[tauri::command]
pub async fn send_text(e: Eng<'_>, device_id: String, text: String) -> Result<()> {
    e.send_text(&device_id, &text).await
}

#[tauri::command]
pub fn dismiss_text(e: Eng, id: String) {
    lock(&e.texts).retain(|t| t.id != id);
}

/// Things that would run when opened. These are only shown in their folder.
fn may_run(p: &Path) -> bool {
    const RUNS: &[&str] = &[
        "exe", "com", "bat", "cmd", "msi", "msix", "appx", "appinstaller", "application", "scr", "pif", "ps1", "psm1",
        "vbs", "vbe", "js", "jse", "wsf", "wsh", "hta", "cpl", "msc", "jar", "lnk", "url", "reg", "inf", "scf", "gadget",
        "chm", "iso", "img", "vhd", "vhdx", "library-ms", "settingcontent-ms", "sh", "bash", "zsh", "command", "tool",
        "app", "pkg", "dmg", "workflow", "terminal", "action", "scpt", "applescript", "desktop", "run", "appimage",
        "deb", "apk", "rpm", "flatpakref", "py", "pyw", "pl", "rb", "webloc", "inetloc", "fileloc", "docm", "xlsm", "pptm",
        "xll", "one", "theme", "diagcab", "msp", "mst", "ade", "adp", "mdb", "accde",
    ];
    if let Some(x) = p.extension() {
        return RUNS.contains(&x.to_string_lossy().to_lowercase().as_str());
    }
    #[cfg(unix)]
    if p.is_file() {
        use std::os::unix::fs::PermissionsExt;
        return p.metadata().map(|m| m.permissions().mode() & 0o111 != 0).unwrap_or(true);
    }
    false
}

/// Open a received item or show it in its folder. The path is looked up here, so the interface
/// can only ever name things WireLink itself saved.
#[tauri::command]
pub async fn open_saved(app: AppHandle, e: Eng<'_>, id: String, file_id: Option<String>, reveal: bool) -> Result<()> {
    let from_list = e.store.get(&id, |b| match &file_id {
        Some(f) => b.files.iter().find(|x| &x.id == f).and_then(|x| x.saved_path.clone()),
        None => b.saved_path.clone(),
    });
    let path = match from_list {
        Some(p) => p,
        None => e.history.get(&id).and_then(|h| h.saved_path),
    };
    let Some(path) = path.map(PathBuf::from) else { return fail("There is no saved file for this transfer.") };
    if !path.exists() {
        return fail("The file was moved or deleted.");
    }
    #[cfg(target_os = "android")]
    {
        let _ = app;
        return crate::phone::open(&path, reveal || may_run(&path));
    }
    #[cfg(desktop)]
    let text = path.to_string_lossy().to_string();
    #[cfg(desktop)]
    let r = if reveal || may_run(&path) {
        app.opener().reveal_item_in_dir(&path)
    } else {
        app.opener().open_path(text, None::<&str>)
    };
    #[cfg(desktop)]
    r.map_err(|e| WireLinkError::Protocol(format!("Could not open it: {e}")))
}

/// `which`: "download" or "shared".
#[tauri::command]
pub async fn open_folder(app: AppHandle, e: Eng<'_>, which: String) -> Result<()> {
    let dir = {
        let c = lock(&e.cfg);
        if which == "shared" { c.shared_dir.clone() } else { c.download_dir.clone() }
    };
    if !Path::new(&dir).is_dir() {
        return fail(format!("This folder is not available: {dir}"));
    }
    #[cfg(target_os = "android")]
    {
        let _ = app;
        return crate::phone::open(Path::new(&dir), true);
    }
    #[cfg(desktop)]
    app.opener().open_path(dir, None::<&str>).map_err(|e| WireLinkError::Protocol(format!("Could not open it: {e}")))
}

#[derive(Serialize)]
pub struct Amount {
    files: u64,
    bytes: u64,
}

fn amount(list: &[(PathBuf, u64)]) -> Amount {
    Amount { files: list.len() as u64, bytes: list.iter().map(|x| x.1).sum() }
}

/// Partial files left by transfers that are gone from the list.
#[tauri::command]
pub async fn leftover_files(e: Eng<'_>) -> Result<Amount> {
    let e = e.inner().clone();
    blocking(move || amount(&e.leftovers())).await
}

#[tauri::command]
pub async fn clean_leftovers(e: Eng<'_>) -> Result<Amount> {
    let e = e.inner().clone();
    blocking(move || {
        let mut list = e.leftovers();
        list.retain(|(p, _)| std::fs::remove_file(p).is_ok());
        amount(&list)
    })
    .await
}

// ---- moving to a new computer ------------------------------------------------------------

#[derive(Serialize)]
pub struct PersonalFolder {
    name: &'static str,
    path: String,
}

#[tauri::command]
pub fn personal_folders() -> Vec<PersonalFolder> {
    let all = [
        ("Documents", dirs::document_dir()),
        ("Pictures", dirs::picture_dir()),
        ("Desktop", dirs::desktop_dir()),
        ("Downloads", dirs::download_dir()),
        ("Music", dirs::audio_dir()),
        ("Videos", dirs::video_dir()),
    ];
    all.into_iter()
        .filter_map(|(name, p)| p.filter(|p| p.is_dir()).map(|p| PersonalFolder { name, path: p.to_string_lossy().into() }))
        .collect()
}

/// Number and size of the files that sending `path` would copy.
#[tauri::command]
pub async fn measure(path: String) -> Result<Amount> {
    blocking(move || {
        let root = Root { is_dir: Path::new(&path).is_dir(), path, size: 0, modified_ms: None };
        let plan = crate::transfer::plan::plan_send(&[root], "", |_, _| {}, || false);
        let files = plan.files.iter().filter(|f| !f.is_dir);
        Amount { files: files.clone().count() as u64, bytes: files.map(|f| f.size).sum() }
    })
    .await
}

// ---- phones --------------------------------------------------------------------------------

#[derive(Serialize)]
pub struct FolderList {
    /// Empty for the list of storages.
    path: String,
    parent: Option<String>,
    folders: Vec<PersonalFolderPath>,
}

#[derive(Serialize)]
pub struct PersonalFolderPath {
    name: String,
    path: String,
}

/// What the user still has to allow. Nothing on computers.
#[tauri::command]
pub async fn phone_status(e: Eng<'_>) -> Result<serde_json::Value> {
    #[cfg(target_os = "android")]
    {
        let s = blocking(crate::phone::status).await?;
        if s["files"] == true {
            let c = lock(&e.cfg);
            let _ = std::fs::create_dir_all(&c.download_dir);
            let _ = std::fs::create_dir_all(&c.shared_dir);
        }
        return Ok(s);
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = e;
        Ok(serde_json::Value::Null)
    }
}

/// Open one of Android's own settings screens: files, notifications, battery or tethering.
#[tauri::command]
pub async fn phone_settings(what: String) -> Result<()> {
    #[cfg(target_os = "android")]
    return blocking(move || crate::phone::settings(&what)).await?;
    #[cfg(not(target_os = "android"))]
    fail(format!("Only phones have this: {what}"))
}

/// Android's file picker. Empty when the user cancels.
#[tauri::command]
pub async fn phone_pick() -> Result<Vec<String>> {
    #[cfg(target_os = "android")]
    return blocking(crate::phone::pick).await?;
    #[cfg(not(target_os = "android"))]
    Ok(Vec::new())
}

/// Colours of the bars around the app.
#[tauri::command]
pub async fn phone_look(dark: bool) -> Result<()> {
    #[cfg(target_os = "android")]
    crate::phone::look(dark);
    let _ = dark;
    Ok(())
}

/// The folders in a folder. Android's own folder picker refuses Download and whole storages.
#[tauri::command]
pub async fn phone_folders(path: String) -> Result<FolderList> {
    #[cfg(target_os = "android")]
    return blocking(move || list_folders(path, crate::phone::storages())).await?;
    #[cfg(not(target_os = "android"))]
    list_folders(path, Vec::new())
}

fn list_folders(path: String, storages: Vec<(String, String)>) -> Result<FolderList> {
    let entry = |(name, path)| PersonalFolderPath { name, path };
    if path.is_empty() {
        return Ok(FolderList { path, parent: None, folders: storages.into_iter().map(entry).collect() });
    }
    let here = Path::new(&path);
    let Some(top) = storages.iter().map(|s| Path::new(&s.1)).find(|t| here.starts_with(t)) else {
        return fail("This folder is not on the storage of this phone.");
    };
    let mut names: Vec<String> = std::fs::read_dir(here)?
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| !n.starts_with('.'))
        .collect();
    names.sort_by_key(|n| n.to_lowercase());
    let parent = if here == top { String::new() } else { here.parent().unwrap_or(top).to_string_lossy().to_string() };
    let folders = names.into_iter().map(|n| { let p = here.join(&n).to_string_lossy().to_string(); entry((n, p)) }).collect();
    Ok(FolderList { path, parent: Some(parent), folders })
}

// ---- adapters ----------------------------------------------------------------------------

#[tauri::command]
pub async fn fix_adapter(interface_name: String) -> Result<String> {
    blocking(move || crate::network::adapter_fix::set_adapter_automatic(&interface_name)).await?
}

// ---- history and support -----------------------------------------------------------------

#[tauri::command]
pub async fn get_history(e: Eng<'_>) -> Result<Vec<HistoryEntry>> {
    Ok(e.history.list())
}

#[tauri::command]
pub async fn clear_history(e: Eng<'_>) -> Result<()> {
    e.history.clear();
    Ok(())
}

/// Write a text file the user can attach to a support request. No file names, no file contents.
#[tauri::command]
pub async fn save_report(app: AppHandle, e: Eng<'_>, recent: State<'_, RecentLog>, path: PathBuf) -> Result<()> {
    let error = lock(&e.listener_error).clone();
    let report = blocking(move || build_diagnostics(error)).await?;
    let peers = peers(&e);
    let states: Vec<String> = e
        .store
        .views()
        .iter()
        .map(|b| format!("{:?} {:?} files={}/{} bytes={}/{}", b.direction, b.state, b.files_done, b.file_count, b.done_bytes, b.total_bytes))
        .collect();
    let log: Vec<String> = lock(&recent.0).iter().cloned().collect();
    let text = format!(
        "WireLink {} on {} {}\n{}\n\nConnection\n{}\n\nComputers\n{}\n\nTransfers\n{}\n\nLog\n{}\n",
        app.package_info().version,
        std::env::consts::OS,
        std::env::consts::ARCH,
        sysinfo::System::long_os_version().unwrap_or_default(),
        serde_json::to_string_pretty(&report)?,
        serde_json::to_string_pretty(&peers)?,
        states.join("\n"),
        log.join("\n"),
    );
    std::fs::write(path, text)?;
    Ok(())
}

// ---- updates -----------------------------------------------------------------------------

/// Android installs apps itself, so there WireLink has no updater.
#[cfg(mobile)]
#[tauri::command]
pub async fn check_for_update() -> Result<Option<UpdateInfo>> {
    Ok(None)
}

#[cfg(mobile)]
#[tauri::command]
pub async fn install_update() -> Result<()> {
    fail("Download the new version from the WireLink page.")
}

/// An update found by `check_for_update`, kept until the user chooses to install it.
#[cfg(desktop)]
#[derive(Default)]
pub struct PendingUpdate(pub Mutex<Option<tauri_plugin_updater::Update>>, tokio::sync::Mutex<()>);

#[derive(Debug, Clone, Serialize)]
pub struct UpdateInfo {
    pub version: String,
    pub current: String,
    pub notes: Option<String>,
}

/// Look for a newer release. `Ok(None)` means this is the latest version.
#[cfg(desktop)]
#[tauri::command]
pub async fn check_for_update(app: AppHandle, pending: State<'_, PendingUpdate>) -> Result<Option<UpdateInfo>> {
    use tauri_plugin_updater::UpdaterExt;
    let updater = app
        .updater_builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .map_err(|e| WireLinkError::Protocol(format!("Updates are not set up: {e}")))?;
    match updater.check().await {
        Ok(Some(u)) => {
            let info = UpdateInfo { version: u.version.clone(), current: u.current_version.clone(), notes: u.body.clone() };
            *lock(&pending.0) = Some(u);
            Ok(Some(info))
        }
        Ok(None) => Ok(None),
        Err(e) => {
            log::warn!("Update check failed: {e}");
            fail("Could not check for updates. This is the one thing WireLink needs the internet for; check your connection and try again.")
        }
    }
}

/// Download and install the update found earlier, then restart. It stays available on failure.
#[cfg(desktop)]
#[tauri::command]
pub async fn install_update(app: AppHandle, e: Eng<'_>, pending: State<'_, PendingUpdate>) -> Result<()> {
    let Some(mut update) = lock(&pending.0).clone() else { return fail("Check for updates first.") };
    let Ok(_only_one) = pending.1.try_lock() else { return fail("The update is already being installed.") };
    if e.store.busy() {
        return fail("A transfer is running. Install the update when it has finished, or pause it first.");
    }
    // The short limit of the check must not cut off the download itself.
    update.timeout = None;
    let mut done = 0u64;
    let progress = app.clone();
    let bytes = update
        .download(
            move |n, total| {
                done += n as u64;
                let _ = progress.emit("update-progress", (done, total));
            },
            || {},
        )
        .await
        .map_err(|e| WireLinkError::Protocol(format!("The update could not be downloaded: {e}")))?;
    if e.store.busy() {
        return fail("A transfer started in the meantime. Install the update when it has finished.");
    }
    // On Windows the installer ends this process right away.
    e.store.persist(true);
    e.history.flush();
    crate::outbox::before_update();
    update.install(bytes).map_err(|e| {
        crate::outbox::update_failed();
        WireLinkError::Protocol(format!("The update could not be installed: {e}"))
    })?;
    app.restart()
}
