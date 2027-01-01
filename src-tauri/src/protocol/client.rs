//! Outgoing connections: one TLS session to a paired computer and the requests it carries.

use crate::error::{Result, WireLinkError};
use crate::network::interface::peer_socket_addr;
use crate::protocol::frames::*;
use crate::protocol::Wire;
use crate::security::tls::DeviceIdentity;
use crate::transfer::files::{still_the_same, FileMeta};
use crate::transfer::lanes::{self, Job, Span, LANES_FROM};
use crate::transfer::pipeline::{guarded, hash_prefix_async, recv_file, recv_small, send_file};
use rustls::pki_types::ServerName;
use std::path::Path;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::time::Duration;
use tokio_rustls::client::TlsStream;
use tokio_rustls::TlsConnector;

const CONNECT_LIMIT: Duration = Duration::from_secs(8);
/// Extra connections are a bonus, so nobody waits long for them.
const LANE_LIMIT: Duration = Duration::from_secs(3);
const ASKING_AFTER: Duration = Duration::from_millis(700);
const REPLY_LIMIT: Duration = Duration::from_secs(30);
/// Long enough for the other side's question plus other questions in front of it.
const ANSWER_LIMIT: Duration = Duration::from_secs(10 * 60);
/// The receiver may need to flush a huge file to a slow drive before it answers.
const FINISH_LIMIT: Duration = Duration::from_secs(10 * 60);

/// Where a paired computer is right now, and the certificate it must show.
#[derive(Debug, Clone)]
pub struct Target {
    pub device_id: String,
    pub name: String,
    pub ip: String,
    pub port: u16,
    pub fingerprint: String,
    pub proto: u32,
    /// Reached over Wi-Fi or a router.
    pub shared: bool,
    /// A test connection got through.
    pub proven: bool,
    /// Counts the bytes of all connections made with this.
    pub traffic: Arc<AtomicU64>,
}

pub async fn open_tls(ip: &str, port: u16, name: &str, cfg: Arc<rustls::ClientConfig>, traffic: Arc<AtomicU64>) -> Result<TlsStream<Wire>> {
    let addr = peer_socket_addr(ip, port).map_err(|_| WireLinkError::PeerNotFound(name.into()))?;
    let tcp = tokio::time::timeout(CONNECT_LIMIT, crate::network::interface::connect(addr))
        .await
        .map_err(|_| WireLinkError::Link(format!("{name} did not answer.")))?
        .map_err(WireLinkError::net)?;
    let host = ServerName::try_from("wirelink.local").map_err(|e| WireLinkError::Tls(e.to_string()))?;
    tokio::time::timeout(CONNECT_LIMIT, TlsConnector::from(cfg).connect(host, crate::protocol::wire(tcp, traffic)))
        .await
        .map_err(|_| WireLinkError::Link(format!("{name} did not answer.")))?
        .map_err(WireLinkError::net)
}

#[derive(Clone)]
struct Route {
    ip: String,
    port: u16,
    name: String,
    cfg: Arc<rustls::ClientConfig>,
    traffic: Arc<AtomicU64>,
}

impl Route {
    async fn open(&self) -> Result<TlsStream<Wire>> {
        open_tls(&self.ip, self.port, &self.name, self.cfg.clone(), self.traffic.clone()).await
    }

    async fn lane(self, token: String, number: u8) -> Result<(u8, TlsStream<Wire>)> {
        let mut tls = self.open().await?;
        write_json_frame(&mut tls, &RequestFrame::Lane { token, number }).await?;
        match read_json_frame(&mut tls, MAX_RESPONSE).await? {
            ResponseFrame::Ok { .. } => Ok((number, tls)),
            other => Err(unexpected(other)),
        }
    }
}

pub struct Conn {
    tls: TlsStream<Wire>,
    /// To open more connections to the same computer.
    route: Route,
    pub proto: u32,
    /// Requests already served; a reused connection may have been closed by the other side.
    pub used: u32,
}

/// How one file of a send ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Pushed {
    Done,
    Skipped,
    NoAnswer,
}

pub struct PushRequest<'a> {
    pub path: &'a Path,
    pub rel: &'a str,
    pub file_id: &'a str,
    pub size: u64,
    pub meta: FileMeta,
    pub batch: BatchInfo,
}

pub struct PullStart {
    pub total: u64,
    pub start: u64,
    pub meta: FileMeta,
    lane_token: Option<String>,
}

/// Each extra connection works by itself; dropping the set closes them all.
fn run_lanes(open: Vec<TlsStream<Wire>>, jobs: Vec<Job>) -> tokio::task::JoinSet<()> {
    let mut set = tokio::task::JoinSet::new();
    for (mut tls, job) in open.into_iter().zip(jobs) {
        set.spawn(async move {
            if let Err(e) = job.run(&mut tls).await {
                log::info!("Extra connection ended: {e}");
            }
        });
    }
    set
}

fn unexpected(r: ResponseFrame) -> WireLinkError {
    match r {
        ResponseFrame::Error { message } => WireLinkError::Protocol(message),
        ResponseFrame::Declined => WireLinkError::Declined("Declined on the other computer.".into()),
        ResponseFrame::Stopped { cancel: false, note: Some(why) } => WireLinkError::OnHold(why),
        ResponseFrame::Stopped { cancel, .. } => WireLinkError::StoppedByPeer { cancel },
        _ => WireLinkError::Protocol("The other computer sent an unexpected answer.".into()),
    }
}

impl Conn {
    pub async fn open(me: &DeviceIdentity, t: &Target) -> Result<Self> {
        let cfg = DeviceIdentity::build_client_config_with(me, &t.fingerprint)?;
        let route = Route { ip: t.ip.clone(), port: t.port, name: t.name.clone(), cfg, traffic: t.traffic.clone() };
        Ok(Self { tls: route.open().await?, route, proto: t.proto, used: 0 })
    }

    /// Open extra connections if the other side offered them. Fewer than hoped for is fine.
    async fn open_lanes(&mut self, token: Option<String>, stop: &impl Fn() -> bool) -> Result<Vec<TlsStream<Wire>>> {
        let Some(token) = token else { return Ok(Vec::new()) };
        let mut opening = tokio::task::JoinSet::new();
        for number in 0..lanes::EXTRA as u8 {
            opening.spawn(tokio::time::timeout(LANE_LIMIT, self.route.clone().lane(token.clone(), number)));
        }
        let (mut numbers, mut open) = (Vec::new(), Vec::new());
        while let Some(r) = guarded(async { Ok(opening.join_next().await) }, stop, CONNECT_LIMIT).await? {
            if let Ok(Ok(Ok((number, tls)))) = r {
                numbers.push(number);
                open.push(tls);
            }
        }
        write_json_frame(&mut self.tls, &RequestFrame::LanesOpen { numbers }).await?;
        Ok(open)
    }

    async fn reply(&mut self, limit: Duration, stop: &impl Fn() -> bool) -> Result<ResponseFrame> {
        guarded(read_json_frame(&mut self.tls, MAX_RESPONSE), stop, limit).await
    }

    async fn ask(&mut self, req: &RequestFrame, limit: Duration) -> Result<ResponseFrame> {
        self.used += 1;
        write_json_frame(&mut self.tls, req).await?;
        self.reply(limit, &|| false).await
    }

    async fn ask_ok(&mut self, req: &RequestFrame, limit: Duration) -> Result<()> {
        match self.ask(req, limit).await? {
            ResponseFrame::Ok { .. } => Ok(()),
            other => Err(unexpected(other)),
        }
    }

    /// The other computer's current name and system, over the authenticated connection.
    pub async fn ping(&mut self) -> Result<(String, String)> {
        match self.ask(&RequestFrame::Ping, REPLY_LIMIT).await? {
            ResponseFrame::Pong { device_name, os, .. } => Ok((device_name, os)),
            other => Err(unexpected(other)),
        }
    }

    pub async fn browse(&mut self, path: &str) -> Result<Vec<RemoteEntry>> {
        match self.ask(&RequestFrame::BrowseDir { relative_path: path.into() }, REPLY_LIMIT * 4).await? {
            ResponseFrame::DirListing { entries } => Ok(entries),
            other => Err(unexpected(other)),
        }
    }

    pub async fn mkdir(&mut self, path: &str) -> Result<()> {
        self.ask_ok(&RequestFrame::Mkdir { relative_path: path.into() }, REPLY_LIMIT).await
    }

    pub async fn send_text(&mut self, text: &str) -> Result<()> {
        self.ask_ok(&RequestFrame::SendText { text: text.into() }, ANSWER_LIMIT).await
    }

    pub async fn control(&mut self, transfer_id: &str, target: ControlTarget, action: ControlAction) -> Result<()> {
        self.ask_ok(&RequestFrame::Control { transfer_id: transfer_id.into(), target, action }, REPLY_LIMIT).await
    }

    pub async fn batch_done(&mut self, batch_id: &str, missing: u32) -> Result<()> {
        self.ask_ok(&RequestFrame::BatchDone { batch_id: batch_id.into(), missing: Some(missing) }, REPLY_LIMIT).await
    }

    /// `asking` is called when the answer takes a moment, i.e. the other user is being asked. It gets
    /// the time waited and is called again until it returns true.
    async fn answer(&mut self, stop: &impl Fn() -> bool, asking: impl Fn(Duration) -> bool) -> Result<ResponseFrame> {
        let read = read_json_frame(&mut self.tls, MAX_RESPONSE);
        tokio::pin!(read);
        let start = std::time::Instant::now();
        loop {
            tokio::select! {
                r = &mut read => return r,
                _ = tokio::time::sleep(ASKING_AFTER) => {}
            }
            if stop() {
                return Err(WireLinkError::Cancelled);
            }
            if asking(start.elapsed()) {
                break;
            }
        }
        guarded(read, stop, ANSWER_LIMIT).await
    }

    pub async fn push_dir(&mut self, rel: &str, file_id: &str, batch: BatchInfo, stop: &impl Fn() -> bool, asking: impl Fn(Duration) -> bool) -> Result<Pushed> {
        self.used += 1;
        let req = RequestFrame::PushDir { relative_path: rel.into(), batch, transfer_id: file_id.into() };
        write_json_frame(&mut self.tls, &req).await?;
        match self.answer(stop, asking).await? {
            ResponseFrame::Ok { .. } | ResponseFrame::AlreadyHere => Ok(Pushed::Done),
            ResponseFrame::NoAnswer => Ok(Pushed::NoAnswer),
            other => Err(unexpected(other)),
        }
    }

    pub async fn push(&mut self, r: PushRequest<'_>, mut progress: impl FnMut(u64, bool), stop: &impl Fn() -> bool, asking: impl Fn(Duration) -> bool) -> Result<Pushed> {
        self.used += 1;
        let req = RequestFrame::PushFileInit {
            relative_path: r.rel.into(),
            total_bytes: r.size,
            batch: Some(r.batch),
            transfer_id: Some(r.file_id.into()),
            modified_ms: r.meta.modified_ms,
            unix_mode: r.meta.unix_mode,
            proto: crate::protocol::PROTO_VERSION,
            lanes: r.size >= LANES_FROM,
        };
        write_json_frame(&mut self.tls, &req).await?;
        let (offset, token) = match self.answer(stop, asking).await? {
            ResponseFrame::PushReady { resume_offset, lane_token } => (resume_offset, lane_token),
            ResponseFrame::AlreadyHere => return Ok(Pushed::Done),
            ResponseFrame::Skipped => return Ok(Pushed::Skipped),
            ResponseFrame::NoAnswer => return Ok(Pushed::NoAnswer),
            other => return Err(unexpected(other)),
        };
        if offset > r.size {
            return Err(WireLinkError::Protocol("The other computer sent an unexpected answer.".into()));
        }
        // The question may have been open for minutes.
        still_the_same(r.path, r.size, r.meta.modified_ms)?;
        progress(offset, false);
        let extra = self.open_lanes(token, stop).await?;
        let (out, jobs) = lanes::sending(extra.len(), Span { start: offset, total: r.size });
        let _lanes = run_lanes(extra, jobs);
        let hasher = hash_prefix_async(r.path.to_path_buf(), offset, stop).await?;

        // Listen while sending, so a full disk or a pause over there stops the stream at once.
        let (mut rd, mut wr) = tokio::io::split(&mut self.tls);
        let early = read_json_frame::<_, ResponseFrame>(&mut rd, MAX_RESPONSE);
        tokio::pin!(early);
        let sent = async {
            let hex = send_file(&mut wr, out, r.path, offset, r.size, hasher, |n| progress(n, true), stop).await?;
            still_the_same(r.path, r.size, r.meta.modified_ms)?;
            guarded(write_json_frame(&mut wr, &RequestFrame::PushDone { blake3_hex: hex }), stop, FINISH_LIMIT).await
        };
        let reply = tokio::select! {
            biased;
            e = &mut early => e?,
            s = sent => match s {
                Ok(()) => guarded(early, stop, FINISH_LIMIT).await?,
                // A reason that is already on its way explains more than "connection lost".
                Err(e) if e.is_link() => match tokio::time::timeout(Duration::from_secs(1), early).await {
                    Ok(Ok(frame)) => frame,
                    _ => return Err(e),
                },
                Err(e) => return Err(e),
            },
        };
        match reply {
            ResponseFrame::Ok { .. } => Ok(Pushed::Done),
            other => Err(unexpected(other)),
        }
    }

    pub async fn pull_start(&mut self, path: &str, offset: u64, batch: BatchInfo, file_id: &str, stop: &impl Fn() -> bool) -> Result<PullStart> {
        self.used += 1;
        let req = RequestFrame::PullFile {
            relative_path: path.into(),
            offset,
            batch: Some(batch),
            transfer_id: Some(file_id.into()),
            lanes: true,
        };
        write_json_frame(&mut self.tls, &req).await?;
        match self.reply(REPLY_LIMIT, stop).await? {
            ResponseFrame::PullReady { total_bytes, start_offset, modified_ms, unix_mode, lane_token, .. } if start_offset <= total_bytes => {
                Ok(PullStart { total: total_bytes, start: start_offset, meta: FileMeta { modified_ms, unix_mode }, lane_token })
            }
            other => Err(unexpected(other)),
        }
    }

    /// Receive the whole small file announced by `pull_start` and check its digest.
    pub async fn pull_small(&mut self, s: &PullStart, stop: &impl Fn() -> bool) -> Result<Vec<u8>> {
        let (data, actual) = recv_small(&mut self.tls, s.total, stop).await?;
        self.digest(&actual, stop).await?;
        Ok(data)
    }

    /// The other side says what it sent. It has to be what arrived.
    async fn digest(&mut self, actual: &str, stop: &impl Fn() -> bool) -> Result<()> {
        match self.reply(REPLY_LIMIT, stop).await? {
            ResponseFrame::Ok { blake3_hex: Some(h), .. } if h.eq_ignore_ascii_case(actual) => Ok(()),
            ResponseFrame::Ok { .. } => Err(WireLinkError::ChecksumMismatch),
            // Sent instead of the digest when the file was saved again during the copy.
            ResponseFrame::Error { .. } => Err(WireLinkError::Changed),
            other => Err(unexpected(other)),
        }
    }

    /// Receive the file announced by `pull_start` into `part` and check its digest.
    pub async fn pull_data(&mut self, part: &Path, s: &PullStart, mut progress: impl FnMut(u64, bool), stop: &impl Fn() -> bool) -> Result<()> {
        progress(s.start, false);
        let extra = self.open_lanes(s.lane_token.clone(), stop).await?;
        let (inn, jobs) = lanes::receiving(extra.len(), Span { start: s.start, total: s.total });
        let _lanes = run_lanes(extra, jobs);
        let hasher = hash_prefix_async(part.to_path_buf(), s.start, stop).await?;
        let actual = recv_file(&mut self.tls, inn, part, s.start, s.total, hasher, |n| progress(n, true), stop).await?;
        let r = self.digest(&actual, stop).await;
        if matches!(r, Err(WireLinkError::ChecksumMismatch | WireLinkError::Changed)) {
            let _ = std::fs::remove_file(part);
        }
        r
    }
}
