//! Keeps the computer from going to sleep in the middle of a transfer.

use std::process::Child;

#[derive(Default)]
pub struct KeepAwake {
    on: bool,
    #[allow(dead_code)]
    helper: Option<Child>,
}

impl KeepAwake {
    /// Call from one and the same thread: Windows ties the request to the calling thread.
    pub fn set(&mut self, on: bool) {
        if on == self.on {
            return;
        }
        self.on = on;
        self.apply(on);
    }

    #[cfg(windows)]
    fn apply(&mut self, on: bool) {
        use windows_sys::Win32::System::Power::{SetThreadExecutionState, ES_CONTINUOUS, ES_SYSTEM_REQUIRED};
        // SAFETY: a plain flag call without pointers.
        unsafe { SetThreadExecutionState(if on { ES_CONTINUOUS | ES_SYSTEM_REQUIRED } else { ES_CONTINUOUS }) };
    }

    /// The service that keeps WireLink running also keeps the phone awake.
    #[cfg(target_os = "android")]
    fn apply(&mut self, _on: bool) {}

    #[cfg(not(any(windows, target_os = "android")))]
    fn apply(&mut self, on: bool) {
        if let Some(mut c) = self.helper.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        if !on {
            return;
        }
        // Both helpers end by themselves if WireLink does.
        let pid = std::process::id().to_string();
        #[cfg(target_os = "macos")]
        let mut cmd = {
            let mut c = std::process::Command::new("/usr/bin/caffeinate");
            c.args(["-i", "-w", &pid]);
            c
        };
        #[cfg(not(target_os = "macos"))]
        let mut cmd = {
            let mut c = std::process::Command::new("systemd-inhibit");
            c.args(["--what=sleep:idle", "--who=WireLink", "--why=Copying files", "tail", "-f", "/dev/null", "--pid", &pid]);
            c
        };
        let quiet = std::process::Stdio::null;
        self.helper = cmd.stdin(quiet()).stdout(quiet()).stderr(quiet()).spawn().ok();
    }
}
