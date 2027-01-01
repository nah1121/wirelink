//! The bridge to the Kotlin half of the Android app (`Phone.kt`). It goes through the app itself
//! and not through a screen, so it also works after the screen was swiped away.

use crate::error::{Result, WireLinkError};
use jni::objects::{JClass, JObject, JString, JValue};
use jni::JavaVM;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const STORAGE: &str = "/storage/emulated/0";

fn call(what: &str, arg: &str) -> std::result::Result<String, String> {
    let ctx = ndk_context::android_context();
    // SAFETY: both pointers come from Tauri, which keeps them valid for the life of the process.
    let vm = unsafe { JavaVM::from_raw(ctx.vm().cast()) }.map_err(|e| e.to_string())?;
    let app = unsafe { JObject::from_raw(ctx.context().cast()) };
    let mut env = vm.attach_current_thread().map_err(|e| e.to_string())?;
    let r = env.with_local_frame(16, |env| -> jni::errors::Result<String> {
        // Threads made by Rust only know the system's classes, so ask the app for its own.
        let loader = env.call_method(&app, "getClassLoader", "()Ljava/lang/ClassLoader;", &[])?.l()?;
        let name = env.new_string("com.wirelink.app.Phone")?;
        let class = env.call_method(&loader, "loadClass", "(Ljava/lang/String;)Ljava/lang/Class;", &[JValue::Object(&name)])?.l()?;
        let (what, arg) = (env.new_string(what)?, env.new_string(arg)?);
        let out = env.call_static_method(
            JClass::from(class),
            "call",
            "(Landroid/content/Context;Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;",
            &[JValue::Object(&app), JValue::Object(&what), JValue::Object(&arg)],
        )?;
        let out = JString::from(out.l()?);
        let text: String = env.get_string(&out)?.into();
        Ok(text)
    });
    if r.is_err() && env.exception_check().unwrap_or(false) {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
    // Kotlin reports its own problems as "!" and the reason.
    match r.map_err(|e| e.to_string())? {
        t if t.starts_with('!') => Err(t[1..].to_string()),
        t => Ok(t),
    }
}

/// For things that are nice to have: a failure is only logged.
fn tell(what: &str, arg: &str) -> String {
    call(what, arg).unwrap_or_else(|e| {
        log::warn!("Android could not do {what}: {e}");
        String::new()
    })
}

fn asked<T>(r: std::result::Result<T, String>) -> Result<T> {
    r.map_err(WireLinkError::Protocol)
}

/// The private folder of the app.
pub fn files_dir() -> PathBuf {
    static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| match call("dir", "") {
        Ok(d) => d.into(),
        // Going on would make a new identity somewhere else.
        Err(e) => panic!("Android did not name the app's folder: {e}"),
    })
    .clone()
}

pub fn device_name() -> String {
    Some(tell("name", "")).filter(|n| !n.is_empty()).unwrap_or_else(|| "My phone".into())
}

pub fn status() -> serde_json::Value {
    serde_json::from_str(&tell("status", "")).unwrap_or_default()
}

/// Name and path of the built-in storage and of memory cards.
pub fn storages() -> Vec<(String, String)> {
    serde_json::from_str(&tell("storages", "")).unwrap_or_default()
}

pub fn settings(what: &str) -> Result<()> {
    asked(call("settings", what)).map(|_| ())
}

/// Show Android's file picker and wait for the answer. Files that are not on this phone, such as
/// those of a cloud app, are copied first.
pub fn pick() -> Result<Vec<String>> {
    let id = asked(call("pick", ""))?;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(1800) {
        std::thread::sleep(Duration::from_millis(150));
        let answer = asked(call("picked", &id))?;
        if !answer.is_empty() {
            return Ok(serde_json::from_str(&answer)?);
        }
    }
    Ok(Vec::new())
}

pub fn look(dark: bool) {
    tell("look", if dark { "dark" } else { "light" });
}

/// Open a file, or the folder it is in.
pub fn open(path: &Path, folder: bool) -> Result<()> {
    asked(call(if folder { "folder" } else { "view" }, &path.to_string_lossy())).map(|_| ())
}

/// Start the service that keeps WireLink running and reachable.
pub fn serve() {
    tell("serve", "");
}

/// What the lasting notification says. No percentage means that nothing is being copied.
pub fn progress(text: &str, percent: Option<u64>) {
    tell("progress", &serde_json::json!({ "text": text, "percent": percent }).to_string());
}

pub fn alert(title: &str, body: &str, urgent: bool) {
    tell("alert", &serde_json::json!({ "title": title, "body": body, "urgent": urgent }).to_string());
}

/// Make received photos and videos show up in the gallery.
pub fn scan(path: &str) {
    tell("scan", path);
}

/// The screen of the app is open, in front or next to another app.
pub fn is_visible() -> bool {
    call("visible", "").map_or(true, |a| a == "yes")
}

/// The user pressed Stop in the notification.
pub fn stop_asked() -> bool {
    call("stopping", "").is_ok_and(|a| a == "yes")
}

pub fn end() {
    tell("end", "");
}

/// Android throws away what programs print, so the log goes to the system's own.
pub fn log_line(buf: &[u8]) {
    #[link(name = "log")]
    extern "C" {
        fn __android_log_write(prio: libc::c_int, tag: *const libc::c_char, text: *const libc::c_char) -> libc::c_int;
    }
    const INFO: libc::c_int = 4;
    let text: Vec<u8> = buf.iter().copied().filter(|&b| b != 0).collect();
    if let Ok(text) = std::ffi::CString::new(text) {
        // SAFETY: both strings end in NUL and outlive the call.
        unsafe { __android_log_write(INFO, c"WireLink".as_ptr(), text.as_ptr()) };
    }
}
