//! Pairing: both screens show the same 6-digit code and both people confirm it.
//!
//! The code comes from both certificates and two fresh random numbers. The computer that starts
//! commits to its number before it sees the other one, so somebody in the middle gets exactly one
//! guess in a million per attempt instead of being able to search for a matching certificate.

use crate::config::{clean_name, lock};
use crate::error::{Result, WireLinkError};
use crate::network::discovery::PeerInfo;
use crate::protocol::client::open_tls;
use crate::protocol::frames::{read_json_frame, write_json_frame};
use crate::protocol::PROTO_VERSION;
use crate::security::tls::sha256_hex;
use crate::transfer::engine::{AppEvent, Engine};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc;
use tokio_rustls::client::TlsStream;

const STEP: Duration = Duration::from_secs(10);
/// How long people have to compare the codes.
const CONFIRM_LIMIT: Duration = Duration::from_secs(120);
const COOLDOWN: Duration = Duration::from_secs(5);
/// The longest wait after attempts that broke off before a code was shown.
const MAX_COOLDOWN: Duration = Duration::from_secs(15 * 60);
const MAX_FRAME: usize = 4096;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "step", rename_all = "snake_case")]
enum Frame {
    Hello { proto: u32, device_id: String, name: String, os: String, commit: String },
    Nonce { device_id: String, name: String, os: String, nonce: String },
    Reveal { nonce: String },
    Confirm { ok: bool },
    Saved,
    Busy,
}

/// What the interface shows. `stage`: "connecting", "compare", "waiting", "done" or "failed".
#[derive(Debug, Clone, Serialize)]
pub struct PairingView {
    pub session_id: String,
    pub stage: String,
    /// Known once the code is shown.
    pub device_id: String,
    pub peer_name: String,
    pub code: Option<String>,
    /// True when the other computer started it.
    pub incoming: bool,
    /// A computer with this identity was paired before, with a different certificate.
    pub replaces: bool,
    pub message: Option<String>,
}

struct Active {
    id: String,
    outgoing: bool,
    peer_fp: String,
    answer: mpsc::UnboundedSender<bool>,
}

#[derive(Default)]
pub struct Pairing {
    active: Mutex<Option<Active>>,
    /// No incoming pairing before this time.
    blocked: Mutex<Option<Instant>>,
    /// Incoming attempts in a row that broke off once the other side could know the code.
    aborted: AtomicU32,
}

impl Pairing {
    pub fn respond(&self, session_id: &str, accept: bool) -> bool {
        match &*lock(&self.active) {
            Some(a) if a.id == session_id => a.answer.send(accept).is_ok(),
            _ => false,
        }
    }

    fn release(&self, id: &str) {
        let mut g = lock(&self.active);
        if g.as_ref().is_some_and(|a| a.id == id) {
            *g = None;
        }
    }
}

fn nonce() -> String {
    // Two v4 UUIDs: 244 random bits from the system generator.
    format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple())
}

fn commitment(nonce: &str, fp_a: &str, fp_b: &str) -> String {
    sha256_hex(format!("wirelink-commit|{nonce}|{fp_a}|{fp_b}").as_bytes())
}

fn code(na: &str, nb: &str, fp_a: &str, fp_b: &str) -> String {
    let h = sha256_hex(format!("wirelink-code|{na}|{nb}|{fp_a}|{fp_b}").as_bytes());
    let n = u64::from_str_radix(&h[..15], 16).unwrap_or(0) % 1_000_000;
    format!("{n:06}")
}

async fn step<S: AsyncRead + Unpin>(s: &mut S) -> Result<Frame> {
    tokio::time::timeout(STEP, read_json_frame(s, MAX_FRAME))
        .await
        .map_err(|_| WireLinkError::Link("The other computer did not answer.".into()))?
}

struct Other {
    device_id: String,
    name: String,
    os: String,
    fp: String,
}

/// Show the code, wait for both people, and remember the other computer only if both agreed.
async fn confirm<S>(e: &Arc<Engine>, s: &mut S, view: &mut PairingView, other: Other, mut answers: mpsc::UnboundedReceiver<bool>) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    view.device_id = other.device_id.clone();
    view.peer_name = other.name.clone();
    view.replaces = lock(&e.cfg).trusted_peers.get(&other.device_id).is_some_and(|f| !f.eq_ignore_ascii_case(&other.fp));
    view.stage = "compare".into();
    e.emit(AppEvent::Pairing(view.clone()));

    let (mut mine, mut theirs) = (false, false);
    let (rd, mut wr) = tokio::io::split(s);
    async fn next<R: AsyncRead + Unpin>(mut rd: R) -> (Result<Frame>, R) {
        (read_json_frame(&mut rd, MAX_FRAME).await, rd)
    }
    let read = next(rd);
    tokio::pin!(read);
    let deadline = tokio::time::sleep(CONFIRM_LIMIT);
    tokio::pin!(deadline);
    while !(mine && theirs) {
        tokio::select! {
            // Also after a yes: people can change their mind until the other side has confirmed.
            a = answers.recv() => {
                let ok = a == Some(true);
                write_json_frame(&mut wr, &Frame::Confirm { ok }).await?;
                if !ok {
                    return Err(WireLinkError::Cancelled);
                }
                if mine {
                    continue;
                }
                mine = true;
                view.stage = "waiting".into();
                if !theirs {
                    e.emit(AppEvent::Pairing(view.clone()));
                }
            }
            (f, rd) = &mut read => match f {
                Ok(Frame::Confirm { ok: true }) => {
                    theirs = true;
                    read.set(next(rd));
                }
                Err(e) if !theirs => return Err(e),
                _ => return Err(WireLinkError::Declined(format!("Pairing was cancelled on {}.", other.name))),
            },
            _ = &mut deadline => return Err(WireLinkError::Declined("Nobody confirmed the code in time.".into())),
        }
    }
    e.remember_peer(&other.device_id, &other.fp, &other.name, &other.os)?;
    // Best effort: lets the other side finish cleanly before the connection closes.
    let _ = write_json_frame(&mut wr, &Frame::Saved).await;
    let _ = tokio::time::timeout(STEP, read).await;
    Ok(())
}

fn finish(e: &Arc<Engine>, mut view: PairingView, r: Result<()>) {
    e.pairing.release(&view.session_id);
    match r {
        Ok(()) => {
            view.stage = "done".into();
            view.message = None;
        }
        Err(err) => {
            view.stage = "failed".into();
            view.message = Some(match err {
                WireLinkError::Cancelled => "Pairing was cancelled.".into(),
                other => other.friendly(),
            });
        }
    }
    e.emit(AppEvent::Pairing(view));
}

/// Start pairing with a computer on the list. Progress arrives as `Pairing` events.
pub fn start(e: &Arc<Engine>, peer: PeerInfo) -> Result<String> {
    if peer.proto < 1 {
        return Err(WireLinkError::Protocol(format!(
            "{} runs an older WireLink. Update it to pair safely.",
            peer.device_name
        )));
    }
    let id = uuid::Uuid::new_v4().to_string();
    let (tx, rx) = mpsc::unbounded_channel();
    {
        let mut g = lock(&e.pairing.active);
        if g.is_some() {
            return Err(WireLinkError::Protocol("Finish the pairing that is already open first.".into()));
        }
        *g = Some(Active { id: id.clone(), outgoing: true, peer_fp: peer.fingerprint_sha256.to_lowercase(), answer: tx });
    }
    let view = PairingView {
        session_id: id.clone(),
        stage: "connecting".into(),
        device_id: peer.device_id.clone(),
        peer_name: clean_name(&peer.device_name),
        code: None,
        incoming: false,
        replaces: false,
        message: None,
    };
    e.emit(AppEvent::Pairing(view.clone()));
    let e = e.clone();
    tokio::spawn(async move {
        let mut view = view;
        let r = outgoing(&e, &peer, &mut view, rx).await;
        // Both people pressed Pair at once: the other session carries on, this one ends silently.
        let superseded = lock(&e.pairing.active).as_ref().is_some_and(|a| a.id != view.session_id);
        if !(superseded && r.is_err()) {
            finish(&e, view, r);
        }
    });
    Ok(id)
}

async fn outgoing(e: &Arc<Engine>, peer: &PeerInfo, view: &mut PairingView, mut rx: mpsc::UnboundedReceiver<bool>) -> Result<()> {
    // The only thing people can do before the code is shown is stop.
    let (mut s, other, code) = tokio::select! {
        r = exchange(e, peer) => r?,
        _ = rx.recv() => return Err(WireLinkError::Cancelled),
    };
    view.code = Some(code);
    confirm(e, &mut s, view, other, rx).await
}

/// Everything up to the code, on the side that starts.
async fn exchange(e: &Arc<Engine>, peer: &PeerInfo) -> Result<(TlsStream<crate::protocol::Wire>, Other, String)> {
    let me = e.identity.fingerprint_sha256.clone();
    let fp = peer.fingerprint_sha256.to_lowercase();
    let cfg = e.identity.build_pairing_client_config(&fp)?;
    let mut s = open_tls(&peer.ip, peer.port, &peer.device_name, cfg, Default::default()).await?;
    let mine = nonce();
    let (device_id, name) = {
        let c = lock(&e.cfg);
        (c.device_id.clone(), c.device_name.clone())
    };
    let hello = Frame::Hello { proto: PROTO_VERSION, device_id, name, os: std::env::consts::OS.into(), commit: commitment(&mine, &me, &fp) };
    write_json_frame(&mut s, &hello).await?;
    match step(&mut s).await? {
        Frame::Nonce { device_id, name, os, nonce } => {
            if device_id != peer.device_id {
                return Err(WireLinkError::Security("the other computer changed its identity".into()));
            }
            write_json_frame(&mut s, &Frame::Reveal { nonce: mine.clone() }).await?;
            let code = code(&mine, &nonce, &me, &fp);
            Ok((s, Other { device_id, name: clean_name(&name), os: clean_name(&os), fp }, code))
        }
        Frame::Busy => {
            // If they started at the same moment, their request is about to arrive here.
            tokio::time::sleep(Duration::from_millis(800)).await;
            Err(WireLinkError::Protocol(format!("{} is busy with another pairing. Try again in a moment.", peer.device_name)))
        }
        _ => Err(WireLinkError::Protocol("The other computer sent an unexpected answer.".into())),
    }
}

/// Serve a pairing connection. `peer_fp` was taken from the TLS session, not from a message.
pub async fn incoming<S>(e: &Arc<Engine>, s: &mut S, peer_fp: String) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let me = e.identity.fingerprint_sha256.clone();
    let Frame::Hello { device_id, name, os, commit, .. } = step(s).await? else {
        return Err(WireLinkError::Protocol("Unexpected pairing message".into()));
    };
    let id = uuid::Uuid::new_v4().to_string();
    let (tx, rx) = mpsc::unbounded_channel();
    let busy = {
        let mut g = lock(&e.pairing.active);
        let taken = match &*g {
            None => false,
            // Both pressed Pair: the computer with the smaller fingerprint keeps its own session.
            Some(a) => !(a.outgoing && a.peer_fp == peer_fp && me > peer_fp),
        };
        let cooling = lock(&e.pairing.blocked).is_some_and(|t| Instant::now() < t);
        let own = device_id == lock(&e.cfg).device_id;
        if !taken && !cooling && !own {
            *g = Some(Active { id: id.clone(), outgoing: false, peer_fp: peer_fp.clone(), answer: tx });
        }
        taken || cooling || own
    };
    if busy {
        return write_json_frame(s, &Frame::Busy).await;
    }
    let name = clean_name(&name);
    let mut view = PairingView {
        session_id: id,
        stage: "connecting".into(),
        device_id: device_id.clone(),
        peer_name: name.clone(),
        code: None,
        incoming: true,
        replaces: false,
        message: None,
    };
    let r = async {
        let mine = nonce();
        let (my_id, my_name) = {
            let c = lock(&e.cfg);
            (c.device_id.clone(), c.device_name.clone())
        };
        write_json_frame(s, &Frame::Nonce { device_id: my_id, name: my_name, os: std::env::consts::OS.into(), nonce: mine.clone() }).await?;
        let Frame::Reveal { nonce } = step(s).await? else {
            return Err(WireLinkError::Protocol("Unexpected pairing message".into()));
        };
        if commitment(&nonce, &peer_fp, &me) != commit {
            return Err(WireLinkError::Security("the pairing data does not match".into()));
        }
        view.code = Some(code(&nonce, &mine, &peer_fp, &me));
        confirm(e, s, &mut view, Other { device_id, name, os: clean_name(&os), fp: peer_fp }, rx).await
    }
    .await;
    if view.code.is_some() {
        e.pairing.aborted.store(0, Ordering::Relaxed);
    }
    if r.is_err() {
        // Whoever starts can work out the code before we show it. Hanging up at that point to try
        // for a better one gets slower every time.
        let n = if view.code.is_some() { 0 } else { e.pairing.aborted.fetch_add(1, Ordering::Relaxed).min(16) };
        *lock(&e.pairing.blocked) = Some(Instant::now() + (COOLDOWN * (1 << n)).min(MAX_COOLDOWN));
        if n > 0 {
            log::warn!("{n} pairing attempts in a row broke off before a code was shown");
        }
    }
    // Nothing was shown yet if it failed before the code: do not bother the user.
    if view.code.is_some() {
        finish(e, view, r);
    } else {
        e.pairing.release(&view.session_id);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_code_depends_on_every_input_and_the_commitment_binds_the_nonce() {
        let base = code("a", "b", "x", "y");
        assert_eq!(base.len(), 6);
        assert_eq!(base, code("a", "b", "x", "y"));
        for other in [code("c", "b", "x", "y"), code("a", "c", "x", "y"), code("a", "b", "z", "y"), code("a", "b", "x", "z")] {
            assert_ne!(base, other);
        }
        assert_ne!(commitment("a", "x", "y"), commitment("b", "x", "y"));
        assert_ne!(nonce(), nonce());
    }
}
