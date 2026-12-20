use serde::Serialize;
use thiserror::Error;

#[derive(Error, Debug)]
pub enum WireLinkError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Serialization error: {0}")]
    Serde(#[from] serde_json::Error),

    #[error("TLS error: {0}")]
    Tls(String),

    #[error("Security violation: {0}")]
    Security(String),

    #[error("Peer not found: {0}")]
    PeerNotFound(String),

    #[error("Peer not trusted yet: {0}")]
    UntrustedPeer(String),

    #[error("No eligible cable interface available")]
    NoCableInterface,

    #[error("Checksum mismatch: expected {expected}, got {actual}")]
    ChecksumMismatch { expected: String, actual: String },

    #[error("Protocol error: {0}")]
    Protocol(String),

    #[error("Cancelled")]
    Cancelled,

    #[error("{0}")]
    Declined(String),
}

impl Serialize for WireLinkError {
    fn serialize<S>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        let text = self.to_string();
        // The peer's server closes the TLS session with these alerts when it has not paired us.
        let rejected = ["UnknownCA", "BadCertificate", "CertificateRequired", "AccessDenied", "certificate"]
            .iter()
            .any(|k| text.contains(k))
            && text.to_lowercase().contains("alert");
        if rejected {
            return serializer.serialize_str(
                "The other computer has not paired with this one yet. On that computer, open WireLink, click Pair, and confirm the same 6-digit PIN. Both computers must trust each other.",
            );
        }
        serializer.serialize_str(&text)
    }
}

pub type Result<T> = std::result::Result<T, WireLinkError>;
