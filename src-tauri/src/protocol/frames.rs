use crate::error::{Result, WireLinkError};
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
    /// Goes up each time a person presses Resume or Retry, so a stopped batch can start again.
    #[serde(default)]
    pub attempt: u32,
    /// How often the connection was lost while something was moving. Lets the receiver decide
    /// whether to go on by itself.
    #[serde(default)]
    pub interruptions: u32,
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
        #[serde(default)]
        modified_ms: Option<i64>,
        #[serde(default)]
        unix_mode: Option<u32>,
        /// The sender's protocol version, so replies it cannot understand are never used.
        #[serde(default)]
        proto: u32,
        /// The sender can use extra connections for this file.
        #[serde(default)]
        lanes: bool,
    },
    /// Create a folder of a send, so empty folders arrive too. Protocol 1.
    PushDir {
        relative_path: String,
        batch: BatchInfo,
        transfer_id: String,
    },
    /// The computer that drives a batch has nothing left to do. Protocol 1.
    BatchDone {
        batch_id: String,
        /// Files that could not be delivered.
        #[serde(default)]
        missing: Option<u32>,
    },
    /// Pause, cancel or resume from the other end. `transfer_id` is the batch id, or the sender's
    /// file id when either side is older than protocol 1.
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
        #[serde(default)]
        batch: Option<BatchInfo>,
        #[serde(default)]
        transfer_id: Option<String>,
        #[serde(default)]
        lanes: bool,
    },
    /// Turns this connection into an extra one for the file that offered `token`.
    Lane {
        token: String,
        number: u8,
    },
    /// Follows a reply with a `lane_token`: which extra connections joined. Data comes next.
    LanesOpen {
        numbers: Vec<u8>,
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
        /// Extra connections may join with this. Only set when the request asked for it.
        #[serde(default)]
        lane_token: Option<String>,
    },
    /// The user on the receiving PC declined (or did not answer in time).
    Declined,
    /// The file already exists there and the receiver's policy is to skip duplicates.
    Skipped,
    /// This exact file already arrived in this batch (the last reply was lost). Protocol 1.
    AlreadyHere,
    /// Nobody answered the question on the receiving PC. Protocol 1.
    NoAnswer,
    /// The user of the other PC paused or cancelled this batch. Protocol 1.
    Stopped {
        cancel: bool,
        /// Why it had to pause by itself, e.g. a full disk.
        #[serde(default)]
        note: Option<String>,
    },
    PullReady {
        file_name: String,
        total_bytes: u64,
        start_offset: u64,
        #[serde(default)]
        modified_ms: Option<i64>,
        #[serde(default)]
        unix_mode: Option<u32>,
        #[serde(default)]
        lane_token: Option<String>,
    },
    Ok {
        message: String,
        blake3_hex: Option<String>,
    },
    Error {
        message: String,
    },
}

/// Requests are small (text is the largest); folder listings can be long.
pub const MAX_REQUEST: usize = 8 * 1024 * 1024;
pub const MAX_RESPONSE: usize = 128 * 1024 * 1024;

pub async fn write_json_frame<W, T>(writer: &mut W, msg: &T) -> Result<()>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    let body = serde_json::to_vec(msg)?;
    let mut data = Vec::with_capacity(body.len() + 4);
    data.extend_from_slice(&(body.len() as u32).to_be_bytes());
    data.extend_from_slice(&body);
    writer.write_all(&data).await.map_err(WireLinkError::net)?;
    writer.flush().await.map_err(WireLinkError::net)
}

pub async fn read_json_frame<R, T>(reader: &mut R, max: usize) -> Result<T>
where
    R: AsyncRead + Unpin,
    T: DeserializeOwned,
{
    read_next_frame(reader, max).await?.ok_or_else(|| WireLinkError::Link("The connection was closed.".into()))
}

/// Like `read_json_frame`, but a connection that closes cleanly between frames is `None`.
pub async fn read_next_frame<R, T>(reader: &mut R, max: usize) -> Result<Option<T>>
where
    R: AsyncRead + Unpin,
    T: DeserializeOwned,
{
    let mut head = [0u8; 4];
    match reader.read(&mut head[..1]).await {
        Ok(0) => return Ok(None),
        Ok(_) => {}
        // Older versions close without a TLS goodbye.
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(WireLinkError::net(e)),
    }
    reader.read_exact(&mut head[1..]).await.map_err(WireLinkError::net)?;
    let len = u32::from_be_bytes(head) as usize;
    if len > max {
        return Err(WireLinkError::Protocol(format!("The other computer sent a message that is too large ({len} bytes).")));
    }
    // Grow with the data that really arrives instead of trusting the announced length.
    let mut buf = Vec::with_capacity(len.min(64 * 1024));
    let n = reader.take(len as u64).read_to_end(&mut buf).await.map_err(WireLinkError::net)?;
    if n != len {
        return Err(WireLinkError::Link("The connection was interrupted.".into()));
    }
    Ok(Some(serde_json::from_slice(&buf)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 0.2.x sends and reads frames without the new fields; both directions must keep working.
    #[test]
    fn frames_stay_compatible_with_older_versions() {
        let old = r#"{"op":"push_file_init","relative_path":"a","total_bytes":1,"batch":{"id":"b","label":"l","file_count":1,"total_bytes":1},"transfer_id":"t"}"#;
        match serde_json::from_str::<RequestFrame>(old).unwrap() {
            RequestFrame::PushFileInit { proto, modified_ms, batch, .. } => {
                assert_eq!((proto, modified_ms, batch.unwrap().attempt), (0, None, 0));
            }
            other => panic!("{other:?}"),
        }
        let old = r#"{"op":"pull_file","relative_path":"a","offset":3}"#;
        assert!(matches!(serde_json::from_str(old).unwrap(), RequestFrame::PullFile { offset: 3, batch: None, .. }));
        let old = r#"{"status":"pull_ready","file_name":"a","total_bytes":1,"start_offset":0}"#;
        assert!(matches!(serde_json::from_str(old).unwrap(), ResponseFrame::PullReady { modified_ms: None, .. }));
    }

    #[tokio::test]
    async fn oversized_frames_are_refused_before_memory_is_reserved() {
        let (mut a, mut b) = tokio::io::duplex(64);
        a.write_all(&u32::MAX.to_be_bytes()).await.unwrap();
        assert!(read_json_frame::<_, RequestFrame>(&mut b, MAX_REQUEST).await.is_err());
    }
}
