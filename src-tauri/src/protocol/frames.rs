use crate::error::Result;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteEntry {
    pub name: String,
    pub relative_path: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified_epoch: u64,
}

/// Describes the whole send (one file, several files or a folder) so the receiver can ask
/// the user once instead of once per file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchInfo {
    pub id: String,
    /// File name, folder name or "N files".
    pub label: String,
    pub file_count: u32,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlAction {
    Pause,
    Cancel,
    Resume,
}

/// Which end of the transfer a control message is aimed at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlTarget {
    Sender,
    Receiver,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum RequestFrame {
    Ping,
    BrowseDir {
        relative_path: String,
    },
    Mkdir {
        relative_path: String,
    },
    /// Start (or resume) an upload. The file hash is not known up front: it follows the data in `PushDone`.
    PushFileInit {
        relative_path: String,
        total_bytes: u64,
        #[serde(default)]
        batch: Option<BatchInfo>,
        /// The sender's job id, so both PCs can pause, cancel and resume the same transfer.
        #[serde(default)]
        transfer_id: Option<String>,
    },
    /// Pause, cancel or resume a transfer from the other end. `transfer_id` is the sender's job id.
    Control {
        transfer_id: String,
        target: ControlTarget,
        action: ControlAction,
    },
    /// Sent after the last data byte of an upload; carries the BLAKE3 digest of the whole file.
    PushDone {
        blake3_hex: String,
    },
    PullFile {
        relative_path: String,
        offset: u64,
    },
    /// A short text message or clipboard contents (up to `MAX_TEXT_BYTES`).
    SendText {
        text: String,
    },
}

pub const MAX_TEXT_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ResponseFrame {
    Pong {
        device_id: String,
        device_name: String,
        os: String,
        fingerprint_sha256: String,
    },
    DirListing {
        entries: Vec<RemoteEntry>,
    },
    PushReady {
        resume_offset: u64,
    },
    /// The user on the receiving PC declined (or did not answer in time).
    Declined,
    /// The file already exists there and the receiver's policy is to skip duplicates.
    Skipped,
    PullReady {
        file_name: String,
        total_bytes: u64,
        start_offset: u64,
    },
    Ok {
        message: String,
        blake3_hex: Option<String>,
    },
    Error {
        message: String,
    },
}

pub async fn write_json_frame<W, T>(writer: &mut W, msg: &T) -> Result<()>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    let data = serde_json::to_vec(msg)?;
    let len = data.len() as u32;
    writer.write_all(&len.to_be_bytes()).await?;
    writer.write_all(&data).await?;
    writer.flush().await?;
    Ok(())
}

pub async fn read_json_frame<R, T>(reader: &mut R) -> Result<T>
where
    R: AsyncRead + Unpin,
    T: DeserializeOwned,
{
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf).await?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len > 16 * 1024 * 1024 {
        return Err(crate::error::WireLinkError::Protocol(format!(
            "Frame too large: {len} bytes"
        )));
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf).await?;
    Ok(serde_json::from_slice(&buf)?)
}
