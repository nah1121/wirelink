use serde::Serialize;
use thiserror::Error;

#[derive(Error, Debug)]
pub enum WireLinkError {
    /// A problem with a file or folder on this computer.
    #[error("{0}")]
    Io(#[from] std::io::Error),

    #[error("The other computer sent something WireLink does not understand. Install the same version on both. ({0})")]
    Serde(#[from] serde_json::Error),

    /// The cable or connection failed. Transfers wait and continue by themselves after this.
    #[error("{0}")]
    Link(String),

    #[error("Secure connection failed: {0}")]
    Tls(String),

    #[error("Blocked for safety: {0}")]
    Security(String),

    #[error("{0} is not connected right now.")]
    PeerNotFound(String),

    #[error("{0} is not paired with this computer.")]
    UntrustedPeer(String),

    #[error("The file did not arrive intact, so it was discarded. Try again.")]
    ChecksumMismatch,

    /// The source was saved by another program during the copy; the copy would mix old and new.
    #[error("This file keeps changing while it is being copied. Close the program that uses it, then retry.")]
    Changed,

    #[error("{0}")]
    Protocol(String),

    #[error("Cancelled")]
    Cancelled,

    #[error("{0}")]
    Declined(String),

    /// The user of the other computer paused or cancelled.
    #[error("Stopped on the other computer")]
    StoppedByPeer { cancel: bool },

    /// The certificate is not the one from the pairing: somebody else uses this address.
    #[error("Another computer answered in its place.")]
    WrongComputer,

    /// Nothing is wrong with the file, but it cannot go on until somebody helps, e.g. because a disk
    /// is full. The transfer pauses and keeps what it has.
    #[error("{0}")]
    OnHold(String),
}

const NOT_PAIRED: &str =
    "The other computer no longer trusts this one. Remove it on the Computers page and pair again.";

impl WireLinkError {
    /// Classify an error from a network stream: TLS problems are final, everything else is the link.
    pub fn net(e: std::io::Error) -> Self {
        if let Some(t) = e.get_ref().and_then(|i| i.downcast_ref::<rustls::Error>()) {
            return match t {
                rustls::Error::General(m) if m.starts_with(crate::security::tls::PIN_MISMATCH) => Self::WrongComputer,
                rustls::Error::AlertReceived(_) => Self::Tls(NOT_PAIRED.into()),
                other => Self::Tls(other.to_string()),
            };
        }
        use std::io::ErrorKind::*;
        Self::Link(match e.kind() {
            ConnectionRefused => "WireLink is not running on the other computer.".into(),
            UnexpectedEof | ConnectionReset | ConnectionAborted | BrokenPipe => "The connection was interrupted.".into(),
            TimedOut => "The other computer stopped responding.".into(),
            // What a Mac says when it does not let the app use the local network.
            _ if cfg!(target_os = "macos") && e.raw_os_error() == Some(65) => "This Mac could not reach the other computer. Open System Settings > Privacy & Security > Local Network, turn WireLink off and on again, then reopen WireLink.".into(),
            _ => format!("The connection failed: {e}"),
        })
    }

    pub fn is_link(&self) -> bool {
        matches!(self, Self::Link(_) | Self::PeerNotFound(_) | Self::WrongComputer)
    }

    pub fn is_disk_full(&self) -> bool {
        let full: &[i32] = if cfg!(windows) { &[112, 39] } else { &[28] };
        matches!(self, Self::Io(e) if e.raw_os_error().is_some_and(|c| full.contains(&c)))
    }

    /// A message for people, for file errors that would otherwise be raw OS text.
    pub fn friendly(&self) -> String {
        if let Self::Io(e) = self {
            use std::io::ErrorKind::*;
            return match e.kind() {
                NotFound => "The file or folder no longer exists.".into(),
                PermissionDenied => "WireLink is not allowed to use this file or folder, or another program has it open.".into(),
                _ if self.is_disk_full() => "The disk is full.".into(),
                _ if matches!(e.raw_os_error(), Some(32) | Some(33)) && cfg!(windows) => {
                    "Another program has this file open.".into()
                }
                _ => e.to_string(),
            };
        }
        self.to_string()
    }
}

impl Serialize for WireLinkError {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(&self.friendly())
    }
}

pub type Result<T> = std::result::Result<T, WireLinkError>;
