//! The few changes that need administrator rights.
//!
//! WireLink itself always runs as a normal user. On Windows a single `netsh` command is
//! started with administrator rights, which makes Windows ask the user first. On macOS and
//! Linux the user gets the one command to run; WireLink never elevates itself there.

use crate::error::{Result, WireLinkError};
use crate::network::interface::scan_cable_interfaces;

/// Adapter names come from the OS scan, but they are checked again because the value
/// crosses the IPC boundary and ends up in a command line. Letters of any language are
/// fine (Windows names adapters in the system language); quotes and control characters
/// are not.
pub(crate) fn is_safe_adapter_name(name: &str) -> bool {
    !name.trim().is_empty()
        && name.chars().count() <= 64
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '.' | '_' | '-' | '(' | ')' | '*' | '#'))
}

/// Only an adapter that currently carries a direct cable may be changed, never one that
/// leads to a router.
pub(crate) fn require_cable_adapter(interface_name: &str) -> Result<()> {
    if !is_safe_adapter_name(interface_name) {
        return Err(WireLinkError::Security("Unsupported adapter name".into()));
    }
    scan_cable_interfaces()
        .into_iter()
        .find(|i| i.name == interface_name && !i.has_default_gateway)
        .map(|_| ())
        .ok_or_else(|| {
            WireLinkError::Protocol("That adapter is not an active direct-cable adapter.".into())
        })
}

/// Start `netsh.exe` with administrator rights and wait for it.
///
/// No shell is involved and nothing is taken from environment variables (`TEMP`, `PATH`,
/// `SystemRoot`), because any program the user runs can change those and would then decide
/// what the approved prompt really starts.
#[cfg(target_os = "windows")]
pub(crate) mod elevated {
    use crate::error::{Result, WireLinkError};
    use std::ffi::c_void;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::{Path, PathBuf};

    // Declared here because the enabled `windows-sys` features do not include them.
    #[repr(C)]
    struct ShellExecuteInfoW {
        size: u32,
        mask: u32,
        hwnd: *mut c_void,
        verb: *const u16,
        file: *const u16,
        parameters: *const u16,
        directory: *const u16,
        show: i32,
        instance: *mut c_void,
        id_list: *mut c_void,
        class: *const u16,
        class_key: *mut c_void,
        hot_key: u32,
        icon: *mut c_void,
        process: *mut c_void,
    }

    #[link(name = "shell32")]
    extern "system" {
        fn ShellExecuteExW(info: *mut ShellExecuteInfoW) -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetSystemDirectoryW(buffer: *mut u16, size: u32) -> u32;
        fn WaitForSingleObject(handle: *mut c_void, milliseconds: u32) -> u32;
        fn GetExitCodeProcess(process: *mut c_void, code: *mut u32) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }

    const SEE_MASK_NOCLOSEPROCESS: u32 = 0x40;
    const SEE_MASK_NOASYNC: u32 = 0x100;
    const SEE_MASK_FLAG_NO_UI: u32 = 0x400;
    const SW_HIDE: i32 = 0;
    const ERROR_CANCELLED: i32 = 1223;
    const WAIT_OBJECT_0: u32 = 0;
    const TIMEOUT_MS: u32 = 60_000;

    pub(super) fn system_directory() -> Result<PathBuf> {
        let mut buf = [0u16; 260];
        // SAFETY: the buffer and its length match.
        let len = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
        if len == 0 || len >= buf.len() {
            return Err(WireLinkError::Protocol("Windows system folder not found.".into()));
        }
        Ok(PathBuf::from(std::ffi::OsString::from_wide(&buf[..len])))
    }

    /// Run `netsh` with these arguments after the user approves the administrator prompt.
    /// Returns its exit code. `arguments` must only contain validated values.
    pub(crate) fn run_netsh(arguments: &str) -> Result<u32> {
        let dir = system_directory()?;
        run_and_wait("runas", &dir.join("netsh.exe"), arguments, &dir)
    }

    pub(super) fn run_and_wait(verb: &str, program: &Path, arguments: &str, dir: &Path) -> Result<u32> {
        let wide = |s: &std::ffi::OsStr| s.encode_wide().chain([0]).collect::<Vec<u16>>();
        let verb = wide(verb.as_ref());
        let file = wide(program.as_os_str());
        let parameters = wide(arguments.as_ref());
        let directory = wide(dir.as_os_str());
        let mut info = ShellExecuteInfoW {
            size: std::mem::size_of::<ShellExecuteInfoW>() as u32,
            mask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
            hwnd: std::ptr::null_mut(),
            verb: verb.as_ptr(),
            file: file.as_ptr(),
            parameters: parameters.as_ptr(),
            directory: directory.as_ptr(),
            show: SW_HIDE,
            instance: std::ptr::null_mut(),
            id_list: std::ptr::null_mut(),
            class: std::ptr::null(),
            class_key: std::ptr::null_mut(),
            hot_key: 0,
            icon: std::ptr::null_mut(),
            process: std::ptr::null_mut(),
        };
        // SAFETY: the struct matches SHELLEXECUTEINFOW and every string outlives the call.
        if unsafe { ShellExecuteExW(&mut info) } == 0 {
            let e = std::io::Error::last_os_error();
            if e.raw_os_error() == Some(ERROR_CANCELLED) {
                return Err(WireLinkError::Protocol(
                    "Nothing was changed because the administrator prompt was declined.".into(),
                ));
            }
            return Err(e.into());
        }
        if info.process.is_null() {
            return Err(WireLinkError::Protocol("Windows did not start the change.".into()));
        }
        let mut code = 1u32;
        // SAFETY: the handle is valid (checked above) and closed exactly once.
        let finished = unsafe {
            let ok = WaitForSingleObject(info.process, TIMEOUT_MS) == WAIT_OBJECT_0
                && GetExitCodeProcess(info.process, &mut code) != 0;
            CloseHandle(info.process);
            ok
        };
        if finished {
            Ok(code)
        } else {
            Err(WireLinkError::Protocol("Windows took too long to apply the change.".into()))
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn struct_layout_matches_windows() {
            #[cfg(target_pointer_width = "64")]
            assert_eq!(std::mem::size_of::<ShellExecuteInfoW>(), 112);
            #[cfg(target_pointer_width = "32")]
            assert_eq!(std::mem::size_of::<ShellExecuteInfoW>(), 60);
        }

        /// Same path as the real change, but not elevated and with commands that change nothing.
        #[test]
        fn runs_netsh_and_returns_its_exit_code() {
            let dir = system_directory().unwrap();
            let netsh = dir.join("netsh.exe");
            assert!(netsh.is_absolute() && netsh.exists());
            assert_eq!(run_and_wait("open", &netsh, "interface ipv4 show subinterfaces", &dir).unwrap(), 0);
            assert_ne!(run_and_wait("open", &netsh, "interface ipv4 show nonsense", &dir).unwrap(), 0);
            assert!(run_and_wait("open", &dir.join("no-such-program.exe"), "", &dir).is_err());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_real_adapter_names() {
        for n in [
            "Ethernet", "Ethernet 5", "Local Area Connection* 10", "enp3s0",
            "USB4(TM) P2P Network Adapter", "以太网 2", "Connexion réseau",
        ] {
            assert!(is_safe_adapter_name(n), "{n}");
        }
    }

    #[test]
    fn rejects_injection_attempts() {
        for n in [
            "", " ", "Ethernet\"; calc", "a'b", "x;y", "a&b", "a|b", "$env:x", "`x", "a\nb", "%PATH%",
            "a\" mtu=1", "a\\", "a/b", "a=b",
        ] {
            assert!(!is_safe_adapter_name(n), "{n:?}");
        }
    }

    #[test]
    fn refuses_unknown_adapters_before_asking() {
        assert!(require_cable_adapter("no such adapter").is_err());
        assert!(require_cable_adapter("x\" & calc").is_err());
    }
}
