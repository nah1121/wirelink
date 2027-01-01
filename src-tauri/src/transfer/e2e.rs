//! Two complete engines talking over real TLS connections on this machine. The "cable" between
//! them is a small proxy that tests can slow down, cut and plug back in.

use crate::config::{lock, AppConfig, DuplicatePolicy, KnownDevice};
use crate::error::WireLinkError;
use crate::network::discovery::{PeerInfo, Reachability};
use crate::network::interface::CableKind;
use crate::protocol::frames::*;
use crate::protocol::pairing::PairingView;
use crate::protocol::server::serve;
use crate::security::tls::DeviceIdentity;
use crate::transfer::approvals::ApprovalEvent;
use crate::transfer::engine::{AppEvent, Engine};
use crate::transfer::history::History;
use crate::transfer::store::*;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const ACCEPT: u8 = 0;
const DECLINE: u8 = 1;
const IGNORE: u8 = 2;

struct Cable {
    port: u16,
    up: Arc<AtomicBool>,
    /// Pause after each 64 KB, in milliseconds.
    drag: Arc<AtomicU64>,
    /// The far end does not notice a cut, like a computer whose own adapter stays up.
    silent: Arc<AtomicBool>,
    /// Connections opened so far.
    opened: Arc<AtomicU64>,
    /// How many of those, counted from the first, only crawl.
    held: Arc<AtomicU64>,
}

impl Cable {
    async fn to(port: u16) -> Self {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let c = Cable { port: l.local_addr().unwrap().port(), up: Arc::new(AtomicBool::new(true)), drag: Default::default(), silent: Default::default(), opened: Default::default(), held: Default::default() };
        let (up, drag, silent, opened, held) = (c.up.clone(), c.drag.clone(), c.silent.clone(), c.opened.clone(), c.held.clone());
        tokio::spawn(async move {
            loop {
                let Ok((a, _)) = l.accept().await else { return };
                let nr = opened.fetch_add(1, Ordering::Relaxed);
                if !up.load(Ordering::Relaxed) {
                    continue;
                }
                let (up, drag, silent, held) = (up.clone(), drag.clone(), silent.clone(), held.clone());
                tokio::spawn(async move {
                    let Ok(b) = TcpStream::connect(("127.0.0.1", port)).await else { return };
                    let ((mut ar, mut aw), (mut br, mut bw)) = (a.into_split(), b.into_split());
                    let cut = async { while up.load(Ordering::Relaxed) { tokio::time::sleep(Duration::from_millis(5)).await } };
                    let ms = || if nr < held.load(Ordering::Relaxed) { 250 } else { drag.load(Ordering::Relaxed) };
                    let both = async { tokio::join!(copy(&mut ar, &mut bw, ms), copy(&mut br, &mut aw, ms)) };
                    tokio::select! { _ = cut => {}, _ = both => {} }
                    if silent.load(Ordering::Relaxed) {
                        drop((ar, aw));
                        tokio::time::sleep(Duration::from_secs(60)).await;
                    }
                });
            }
        });
        c
    }

    /// Let the connections that are open now only crawl, so that what they carry cannot finish before
    /// a pause or cancel arrives, however busy this machine is. New connections are not affected.
    fn hold(&self) {
        self.held.store(self.opened.load(Ordering::Relaxed), Ordering::Relaxed);
    }
}

async fn copy(r: &mut (impl AsyncReadExt + Unpin), w: &mut (impl AsyncWriteExt + Unpin), delay: impl Fn() -> u64) {
    let mut buf = vec![0u8; 64 * 1024];
    while let Ok(n) = r.read(&mut buf).await {
        if n == 0 || w.write_all(&buf[..n]).await.is_err() {
            break;
        }
        let ms = delay();
        if ms > 0 {
            tokio::time::sleep(Duration::from_millis(ms)).await;
        }
    }
    let _ = w.shutdown().await;
}

struct Pc {
    e: Arc<Engine>,
    dir: PathBuf,
    port: u16,
    answer: Arc<AtomicU8>,
    asked: Arc<Mutex<Vec<String>>>,
    pairings: Arc<Mutex<Vec<PairingView>>>,
}

impl Drop for Pc {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

async fn pc(name: &str) -> Pc {
    let _ = crate::security::tls::provider().install_default();
    let dir = std::env::temp_dir().join(format!("wirelink_e2e_{}", uuid::Uuid::new_v4()));
    let cfg = AppConfig::for_test(name, &dir);
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let history = History::load_from(dir.join("history.json"), true);
    let store = Store::new(Some(history.clone()), Some(dir.join("transfers")));
    let answer = Arc::new(AtomicU8::new(ACCEPT));
    let (asked, pairings) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(Vec::new())));
    let slot: Arc<Mutex<Option<std::sync::Weak<Engine>>>> = Default::default();
    let (s2, a2, k2, p2) = (slot.clone(), answer.clone(), asked.clone(), pairings.clone());
    let events = move |ev| match ev {
        AppEvent::Approval(ApprovalEvent::Open(r)) => {
            lock(&k2).push(r.label.clone());
            let e = lock(&s2).as_ref().and_then(|w| w.upgrade()).unwrap();
            let how = a2.load(Ordering::Relaxed);
            if how != IGNORE {
                tokio::spawn(async move { e.approvals.respond(&r.request_id, how == ACCEPT) });
            }
        }
        AppEvent::Pairing(v) => lock(&p2).push(v),
        _ => {}
    };
    let e = Engine::new(cfg, DeviceIdentity::generate().unwrap(), history, store, |_, _| true, Box::new(events));
    *lock(&slot) = Some(Arc::downgrade(&e));
    tokio::spawn(serve(e.clone(), l));
    Pc { e, dir, port, answer, asked, pairings }
}

impl Pc {
    fn id(&self) -> String {
        lock(&self.e.cfg).device_id.clone()
    }

    fn info(&self, port: u16, proto: u32, trusted: bool) -> PeerInfo {
        PeerInfo {
            device_id: self.id(),
            device_name: lock(&self.e.cfg).device_name.clone(),
            os: "test".into(),
            ip: "127.0.0.1".into(),
            port,
            interface_name: "test".into(),
            cable_kind: CableKind::DirectEthernet,
            fingerprint_sha256: self.e.identity.fingerprint_sha256.clone(),
            trusted,
            last_seen_epoch: 0,
            reachability: Reachability::Reachable,
            proto,
            identity_changed: false,
        }
    }

    /// Know and trust `other`, reachable on `port`.
    fn trust(&self, other: &Pc, port: u16, proto: u32) {
        let info = other.info(port, proto, true);
        let mut c = lock(&self.e.cfg);
        c.trusted_peers.insert(info.device_id.clone(), info.fingerprint_sha256.clone());
        c.known_devices.insert(info.device_id.clone(), KnownDevice { name: info.device_name.clone(), ..Default::default() });
        drop(c);
        lock(&self.e.peers).insert(info.device_id.clone(), info);
    }

    fn down(&self) -> PathBuf {
        self.dir.join("down")
    }

    fn file(&self, rel: &str, data: &[u8]) -> PathBuf {
        let p = self.dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, data).unwrap();
        p
    }

    fn view(&self, id: &str) -> BatchView {
        self.e.store.views().into_iter().find(|v| v.id == id).expect("card")
    }

    fn only(&self) -> BatchView {
        let v = self.e.store.views();
        assert_eq!(v.len(), 1, "exactly one card expected");
        v.into_iter().next().unwrap()
    }

    async fn wait(&self, id: &str, want: impl Fn(&BatchView) -> bool) -> BatchView {
        let end = Instant::now() + Duration::from_secs(30);
        loop {
            let v = self.view(id);
            if want(&v) {
                return v;
            }
            let bad = self.e.store.files(id, true, 0, 5).unwrap().files;
            assert!(Instant::now() < end, "timed out in state {:?}: {:?} {bad:?} {:?}", v.state, v.note, v.problems);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn state(&self, id: &str, s: BatchState) -> BatchView {
        self.wait(id, |v| v.state == s).await
    }

    async fn wait_card(&self, want: impl Fn(&BatchView) -> bool) {
        let end = Instant::now() + Duration::from_secs(30);
        while !self.e.store.views().iter().any(&want) {
            assert!(Instant::now() < end, "no such card");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    async fn wait_file(&self, name: &str) {
        let end = Instant::now() + Duration::from_secs(30);
        // Small files are written under their final name, so wait for the contents too.
        while std::fs::metadata(self.down().join(name)).map_or(0, |m| m.len()) == 0 {
            assert!(Instant::now() < end, "{name} never came");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    fn parts(&self) -> usize {
        crate::transfer::files::partial_files(&self.down(), &self.e.locks).len()
    }
}

/// Two paired computers with a cable from the first to the second and one back.
async fn pair_up() -> (Pc, Pc, Cable, Cable) {
    let (a, b) = (pc("alpha").await, pc("beta").await);
    let (ab, ba) = (Cable::to(b.port).await, Cable::to(a.port).await);
    a.trust(&b, ab.port, 1);
    b.trust(&a, ba.port, 1);
    (a, b, ab, ba)
}

fn noise(n: usize) -> Vec<u8> {
    let mut out = vec![0u8; n];
    blake3::Hasher::new().update(&n.to_le_bytes()).finalize_xof().fill(&mut out);
    out
}

fn read(p: impl AsRef<Path>) -> Vec<u8> {
    std::fs::read(p.as_ref()).unwrap_or_else(|e| panic!("{}: {e}", p.as_ref().display()))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_arrives_complete_with_one_question_and_one_card() {
    let (a, b, _x, _y) = pair_up().await;
    for i in 0..300 {
        a.file(&format!("Trip/day {}/p{i}.txt", i % 7), format!("photo {i}").as_bytes());
    }
    let big = noise(3_000_000);
    let src = a.file("Trip/movie.bin", &big);
    let old = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_500_000_000);
    std::fs::File::options().write(true).open(&src).unwrap().set_modified(old).unwrap();
    a.file("Trip/zero.txt", b"");
    std::fs::create_dir_all(a.dir.join("Trip/empty/inner")).unwrap();

    let id = a.e.send(&b.id(), vec![a.dir.join("Trip")], String::new(), None).unwrap();
    let v = a.state(&id, BatchState::Completed).await;
    assert_eq!((v.file_count, v.files_done, v.done_bytes == v.total_bytes), (303, 303, true));
    let r = b.only();
    let r = b.state(&r.id, BatchState::Completed).await;
    assert_eq!((r.label.as_str(), r.files_done, r.peer_name.as_str()), ("Trip", 303, "alpha"));
    assert_eq!(PathBuf::from(r.saved_path.unwrap()), b.down().join("Trip"));
    assert_eq!(lock(&b.asked).as_slice(), ["Trip"], "one question for the whole folder");
    assert_eq!(read(b.down().join("Trip/movie.bin")), big);
    assert_eq!(read(b.down().join("Trip/day 3/p3.txt")), b"photo 3");
    assert_eq!(std::fs::metadata(b.down().join("Trip/movie.bin")).unwrap().modified().unwrap(), old, "dates are kept");
    assert!(b.down().join("Trip/zero.txt").is_file() && b.down().join("Trip/empty/inner").is_dir());
    assert_eq!(b.parts(), 0);
    assert_eq!(b.e.history.list().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn declined_and_unanswered_sends_stop_without_saving_anything() {
    let (a, b, _x, _y) = pair_up().await;
    let f = a.file("a.txt", b"hello");
    b.answer.store(DECLINE, Ordering::Relaxed);
    let id = a.e.send(&b.id(), vec![f.clone()], String::new(), None).unwrap();
    let v = a.state(&id, BatchState::Declined).await;
    assert!(v.can_retry && v.note.unwrap().contains("beta"));
    assert!(b.e.store.views().is_empty() && !b.down().join("a.txt").exists());

    // While the question is open the sender can cancel, and the question goes away.
    b.answer.store(IGNORE, Ordering::Relaxed);
    let f2 = a.file("b.txt", b"hello");
    let id2 = a.e.send(&b.id(), vec![f2], String::new(), None).unwrap();
    a.state(&id2, BatchState::AwaitingApproval).await;
    assert_eq!(b.e.approvals.open().len(), 1);
    a.e.stop(&id2, true).await.unwrap();
    for _ in 0..200 {
        if b.e.approvals.open().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(b.e.approvals.open().is_empty(), "the question closes when the sender gives up");
    assert_eq!(a.view(&id2).state, BatchState::Cancelled);
}

#[tokio::test(flavor = "multi_thread")]
async fn either_computer_can_pause_and_either_can_resume_on_the_same_card() {
    let (a, b, ab, _y) = pair_up().await;
    ab.drag.store(10, Ordering::Relaxed);
    let data = noise(12_000_000);
    let f = a.file("big.bin", &data);
    let id = a.e.send(&b.id(), vec![f], String::new(), None).unwrap();
    a.wait(&id, |v| v.done_bytes > 1_000_000).await;
    let rid = b.only().id;
    b.wait(&rid, |v| v.done_bytes > 1_000_000).await;
    ab.hold();

    // Paused by the sender, resumed by the receiver.
    a.e.stop(&id, false).await.unwrap();
    assert_eq!((a.view(&id).state, b.view(&rid).state), (BatchState::Paused, BatchState::Paused));
    assert!(b.view(&rid).stopped_by_peer && b.view(&rid).can_resume);
    // The receiver lets go of the file once it notices the pause.
    let end = Instant::now() + Duration::from_secs(10);
    while b.parts() == 0 {
        assert!(Instant::now() < end, "the partial file is kept and let go");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let have = b.view(&rid).done_bytes;
    assert!(have > 0 && b.parts() == 1, "the partial file is kept: {have} bytes, {} files", b.parts());
    b.e.resume(&rid).await.unwrap();
    a.wait(&id, |v| v.state == BatchState::Active && v.done_bytes > have).await;

    // Paused by the receiver, resumed by the sender.
    b.wait(&rid, |v| v.state == BatchState::Active).await;
    ab.hold();
    b.e.stop(&rid, false).await.unwrap();
    a.state(&id, BatchState::Paused).await;
    assert!(a.view(&id).stopped_by_peer);
    a.e.resume(&id).await.unwrap();
    ab.drag.store(0, Ordering::Relaxed);
    a.state(&id, BatchState::Completed).await;
    b.state(&rid, BatchState::Completed).await;
    assert_eq!((a.e.store.views().len(), b.e.store.views().len()), (1, 1), "no new cards");
    assert_eq!(lock(&b.asked).len(), 1, "resuming does not ask again");
    assert_eq!(read(b.down().join("big.bin")), data);
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelling_from_either_side_removes_the_partial_file() {
    for by_receiver in [false, true] {
        let (a, b, ab, _y) = pair_up().await;
        ab.drag.store(10, Ordering::Relaxed);
        let f = a.file("big.bin", &noise(12_000_000));
        let id = a.e.send(&b.id(), vec![f], String::new(), None).unwrap();
        a.wait(&id, |v| v.done_bytes > 500_000).await;
        ab.hold();
        let rid = b.only().id;
        if by_receiver {
            b.e.stop(&rid, true).await.unwrap();
        } else {
            a.e.stop(&id, true).await.unwrap();
        }
        a.state(&id, BatchState::Cancelled).await;
        b.state(&rid, BatchState::Cancelled).await;
        let end = Instant::now() + Duration::from_secs(5);
        while b.parts() > 0 || std::fs::read_dir(b.down()).unwrap().count() > 0 {
            assert!(Instant::now() < end, "partial file left behind (by_receiver={by_receiver})");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // The one who cancelled decides; the other side cannot restart it.
        assert_eq!(a.view(&id).can_retry, true);
        if !by_receiver {
            assert!(b.e.resume(&rid).await.is_err(), "the sender's cancel is final for the receiver");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pulled_cable_is_waited_for_and_the_file_continues() {
    let (a, b, ab, _y) = pair_up().await;
    ab.drag.store(5, Ordering::Relaxed);
    let data = noise(12_000_000);
    let f = a.file("big.bin", &data);
    let id = a.e.send(&b.id(), vec![f], String::new(), None).unwrap();
    let v = a.wait(&id, |v| v.done_bytes > 2_000_000).await;
    ab.up.store(false, Ordering::Relaxed);
    a.state(&id, BatchState::WaitingForPeer).await;
    let have = b.wait(&b.only().id, |v| v.done_bytes > 0).await.done_bytes;
    ab.up.store(true, Ordering::Relaxed);
    // It must continue, not start again.
    let again = a.state(&id, BatchState::Active).await;
    assert!(have > 0 && again.done_bytes >= have, "{} after {have}, sent {}", again.done_bytes, v.done_bytes);
    ab.drag.store(0, Ordering::Relaxed);
    a.state(&id, BatchState::Completed).await;
    assert_eq!(read(b.down().join("big.bin")), data);
    assert_eq!(lock(&b.asked).len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn unfinished_transfers_survive_a_restart() {
    let (a, b, ab, _y) = pair_up().await;
    ab.drag.store(10, Ordering::Relaxed);
    let data = noise(8_000_000);
    let f = a.file("big.bin", &data);
    let id = a.e.send(&b.id(), vec![f], String::new(), None).unwrap();
    a.wait(&id, |v| v.done_bytes > 1_000_000).await;
    a.e.store.persist(true);

    let fresh = Store::new(None, Some(a.dir.join("transfers")));
    fresh.restore();
    let v = fresh.views();
    assert_eq!((v.len(), v[0].state, v[0].can_resume), (1, BatchState::Paused, true));
    assert!(v[0].note.as_ref().unwrap().contains("Resume"));
    ab.drag.store(0, Ordering::Relaxed);
    a.state(&id, BatchState::Completed).await;
    a.e.store.persist(true);
    assert_eq!(std::fs::read_dir(a.dir.join("transfers")).unwrap().count(), 0, "finished transfers are not kept");
}

#[tokio::test(flavor = "multi_thread")]
async fn existing_files_follow_the_duplicate_setting() {
    let (a, b, _x, _y) = pair_up().await;
    let run = |policy, text: &'static str| {
        lock(&b.e.cfg).duplicate_policy = policy;
        let f = a.file("report.txt", text.as_bytes());
        let id = a.e.send(&b.id(), vec![f], String::new(), None).unwrap();
        let a = &a;
        async move { a.state(&id, BatchState::Completed).await }
    };
    run(DuplicatePolicy::Rename, "one").await;
    run(DuplicatePolicy::Rename, "two!").await;
    assert_eq!((read(b.down().join("report.txt")), read(b.down().join("report (1).txt"))), (b"one".to_vec(), b"two!".to_vec()));
    let v = run(DuplicatePolicy::Skip, "three").await;
    assert_eq!((v.files_skipped, read(b.down().join("report.txt"))), (1, b"one".to_vec()));
    run(DuplicatePolicy::Replace, "four").await;
    assert_eq!(read(b.down().join("report.txt")), b"four");
}

#[tokio::test(flavor = "multi_thread")]
async fn folders_can_be_downloaded_paused_from_the_other_side_and_resumed() {
    let (a, b, ab, _y) = pair_up().await;
    let data = noise(9_000_000);
    b.file("shared/Work/big.bin", &data);
    for i in 0..40 {
        b.file(&format!("shared/Work/notes/n{i}.txt"), b"note");
    }
    std::fs::create_dir_all(b.dir.join("shared/Work/empty")).unwrap();
    let list = a.e.browse(&b.id(), "").await.unwrap();
    assert_eq!((list.len(), list[0].name.as_str(), list[0].is_dir), (1, "Work", true));
    ab.drag.store(5, Ordering::Relaxed);
    let id = a.e.download(&b.id(), list).unwrap();
    a.wait(&id, |v| v.done_bytes > 1_000_000).await;
    ab.hold();
    let shown = b.only();
    assert_eq!((shown.direction, shown.peer_name.as_str()), (TransferDirection::Send, "alpha"));
    b.e.stop(&shown.id, false).await.unwrap();
    a.state(&id, BatchState::Paused).await;
    a.e.resume(&id).await.unwrap();
    ab.drag.store(0, Ordering::Relaxed);
    let v = a.state(&id, BatchState::Completed).await;
    assert_eq!(v.files_done, 42);
    b.state(&shown.id, BatchState::Completed).await;
    assert_eq!(read(a.down().join("Work/big.bin")), data);
    assert!(a.down().join("Work/notes/n39.txt").is_file() && a.down().join("Work/empty").is_dir());
    assert_eq!(a.parts(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn one_bad_file_does_not_stop_the_rest_and_can_be_retried() {
    let (a, b, _x, _y) = pair_up().await;
    for n in ["a", "sub/b", "c"] {
        a.file(&format!("Set/{n}.txt"), n.as_bytes());
    }
    // A file is in the way of one of the folders.
    let blocker = b.file("down/Set/sub", b"in the way");
    let id = a.e.send(&b.id(), vec![a.dir.join("Set")], String::new(), None).unwrap();
    let v = a.state(&id, BatchState::Partial).await;
    assert_eq!((v.files_done, v.files_failed, v.can_retry), (2, 1, true));
    let bad = a.e.store.files(&id, true, 0, 10).unwrap();
    assert!(bad.files[0].error.is_some() && bad.files[0].rel == "Set/sub/b.txt");
    std::fs::remove_file(blocker).unwrap();
    a.e.resume(&id).await.unwrap();
    let v = a.state(&id, BatchState::Completed).await;
    assert_eq!((v.files_done, a.e.store.views().len(), b.e.store.views().len()), (3, 1, 1));
    assert_eq!(read(b.down().join("Set/sub/b.txt")), b"sub/b");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_removed_computer_loses_access_at_once() {
    let (a, b, ab, _y) = pair_up().await;
    ab.drag.store(10, Ordering::Relaxed);
    let f = a.file("big.bin", &noise(12_000_000));
    let id = a.e.send(&b.id(), vec![f.clone()], String::new(), None).unwrap();
    a.wait(&id, |v| v.done_bytes > 500_000).await;
    b.e.forget_peer(&a.id()).unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!b.down().join("big.bin").exists());
    assert!(a.e.browse(&b.id(), "").await.is_err());
    a.e.forget_peer(&b.id()).unwrap();
    assert!(matches!(a.e.send(&b.id(), vec![f], String::new(), None), Err(WireLinkError::UntrustedPeer(_))));
}

#[tokio::test(flavor = "multi_thread")]
async fn sharing_can_be_turned_off_per_computer() {
    let (a, b, _x, _y) = pair_up().await;
    b.file("shared/secret.txt", b"x");
    assert_eq!(a.e.browse(&b.id(), "").await.unwrap().len(), 1);
    assert!(a.e.browse(&b.id(), "../").await.is_err());
    lock(&b.e.cfg).known_devices.get_mut(&a.id()).unwrap().allow_browse = false;
    assert!(a.e.browse(&b.id(), "").await.unwrap_err().to_string().contains("does not share"));
    assert!(a.e.mkdir(&b.id(), "x").await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn text_is_delivered_after_a_yes() {
    let (a, b, _x, _y) = pair_up().await;
    a.e.send_text(&b.id(), "hello there").await.unwrap();
    assert_eq!(lock(&b.e.texts)[0].text, "hello there");
    b.answer.store(DECLINE, Ordering::Relaxed);
    assert!(matches!(a.e.send_text(&b.id(), "again").await, Err(WireLinkError::Declined(_))));
}

async fn codes(a: &Pc, b: &Pc) -> (PairingView, PairingView) {
    let find = |p: &Pc| lock(&p.pairings).iter().rev().find(|v| v.stage == "compare").cloned();
    for _ in 0..500 {
        if let (Some(x), Some(y)) = (find(a), find(b)) {
            return (x, y);
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("no code: {:?} {:?}", lock(&a.pairings), lock(&b.pairings));
}

async fn ended(p: &Pc) -> PairingView {
    for _ in 0..500 {
        if let Some(v) = lock(&p.pairings).iter().find(|v| v.stage == "done" || v.stage == "failed") {
            return v.clone();
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("pairing did not end");
}

#[tokio::test(flavor = "multi_thread")]
async fn pairing_shows_the_same_code_and_needs_both_people() {
    let (a, b) = (pc("alpha").await, pc("beta").await);
    lock(&b.e.peers).insert(a.id(), a.info(a.port, 1, false));
    crate::protocol::pairing::start(&a.e, b.info(b.port, 1, false)).unwrap();
    let (x, y) = codes(&a, &b).await;
    assert_eq!(x.code, y.code);
    assert_eq!(x.code.as_ref().unwrap().chars().filter(|c| c.is_ascii_digit()).count(), 6);
    assert!(!x.incoming && y.incoming);
    assert!(a.e.pairing.respond(&x.session_id, true));
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(lock(&b.e.cfg).trusted_peers.is_empty(), "one yes is not enough");
    assert!(b.e.pairing.respond(&y.session_id, true));
    assert_eq!((ended(&a).await.stage, ended(&b).await.stage), ("done".to_string(), "done".to_string()));
    assert_eq!(lock(&a.e.cfg).trusted_peers.get(&b.id()), Some(&b.e.identity.fingerprint_sha256));
    assert_eq!(lock(&b.e.cfg).trusted_peers.get(&a.id()), Some(&a.e.identity.fingerprint_sha256));
    assert!(lock(&b.e.peers)[&a.id()].trusted);
}

#[tokio::test(flavor = "multi_thread")]
async fn pairing_refused_on_one_side_pairs_nobody() {
    let (a, b) = (pc("alpha").await, pc("beta").await);
    crate::protocol::pairing::start(&a.e, b.info(b.port, 1, false)).unwrap();
    let (x, y) = codes(&a, &b).await;
    a.e.pairing.respond(&x.session_id, true);
    b.e.pairing.respond(&y.session_id, false);
    assert_eq!((ended(&a).await.stage, ended(&b).await.stage), ("failed".to_string(), "failed".to_string()));
    assert!(lock(&a.e.cfg).trusted_peers.is_empty() && lock(&b.e.cfg).trusted_peers.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pairing_that_gets_no_answer_can_be_stopped_at_once() {
    let a = pc("alpha").await;
    let deaf = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let info = a.info(deaf.local_addr().unwrap().port(), 1, false);
    let id = crate::protocol::pairing::start(&a.e, info.clone()).unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    a.e.pairing.respond(&id, false);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(ended(&a).await.stage, "failed");
    assert!(crate::protocol::pairing::start(&a.e, info).is_ok(), "the next one can start");
}

#[tokio::test(flavor = "multi_thread")]
async fn changing_your_mind_after_the_code_pairs_nobody() {
    let (a, b) = (pc("alpha").await, pc("beta").await);
    crate::protocol::pairing::start(&a.e, b.info(b.port, 1, false)).unwrap();
    let (x, y) = codes(&a, &b).await;
    assert_eq!((x.device_id, y.device_id), (b.id(), a.id()));
    a.e.pairing.respond(&x.session_id, true);
    tokio::time::sleep(Duration::from_millis(200)).await;
    a.e.pairing.respond(&x.session_id, false);
    assert_eq!((ended(&a).await.stage, ended(&b).await.stage), ("failed".to_string(), "failed".to_string()));
    b.e.pairing.respond(&y.session_id, true);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(lock(&a.e.cfg).trusted_peers.is_empty() && lock(&b.e.cfg).trusted_peers.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_saved_again_while_the_other_side_decides_arrives_in_its_new_form() {
    let (a, b, _x, _y) = pair_up().await;
    b.answer.store(IGNORE, Ordering::Relaxed);
    let f = a.file("report.txt", b"first version");
    let id = a.e.send(&b.id(), vec![f], String::new(), None).unwrap();
    a.state(&id, BatchState::AwaitingApproval).await;
    a.file("report.txt", b"second version, which is longer");
    b.answer.store(ACCEPT, Ordering::Relaxed);
    assert!(b.e.approvals.respond(&b.e.approvals.open()[0].request_id, true));
    a.state(&id, BatchState::Completed).await;
    assert_eq!(read(b.down().join("report.txt")), b"second version, which is longer");
    assert_eq!(b.state(&b.only().id, BatchState::Completed).await.file_count, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_saved_during_the_copy_is_never_mixed() {
    for download in [false, true] {
        let (a, b, ab, _y) = pair_up().await;
        ab.drag.store(3, Ordering::Relaxed);
        // Too big for the network buffers. A smaller file can be sent completely, and rightly in its
        // old form, before the change below.
        let size = 48_000_000;
        let (old, new) = (noise(size), noise(size + 1)[1..].to_vec());
        let src = if download { b.file("shared/big.bin", &old) } else { a.file("big.bin", &old) };
        let id = if download {
            let list = a.e.browse(&b.id(), "").await.unwrap();
            a.e.download(&b.id(), list).unwrap()
        } else {
            a.e.send(&b.id(), vec![src.clone()], String::new(), None).unwrap()
        };
        a.wait(&id, |v| v.done_bytes > 2_000_000).await;
        std::fs::write(&src, &new).unwrap();
        let later = std::time::SystemTime::now() + Duration::from_secs(5);
        std::fs::File::options().write(true).open(&src).unwrap().set_modified(later).unwrap();
        ab.drag.store(0, Ordering::Relaxed);
        a.state(&id, BatchState::Completed).await;
        let to = if download { &a } else { &b };
        let got = read(to.down().join("big.bin"));
        assert!(got == new || got == old, "mixed contents (download={download})");
        assert!(got == new, "the old version arrived (download={download})");
        assert_eq!(to.parts(), 0, "download={download}");
    }
}

/// Many programs save by emptying the file first and then writing it again.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_is_emptied_and_saved_again_during_the_copy_is_sent_again() {
    for download in [false, true] {
        let (a, b, ab, _y) = pair_up().await;
        ab.drag.store(3, Ordering::Relaxed);
        let (old, new) = (noise(48_000_000), noise(5_000_000));
        let src = if download { b.file("shared/big.bin", &old) } else { a.file("big.bin", &old) };
        let id = if download {
            let list = a.e.browse(&b.id(), "").await.unwrap();
            a.e.download(&b.id(), list).unwrap()
        } else {
            a.e.send(&b.id(), vec![src.clone()], String::new(), None).unwrap()
        };
        a.wait(&id, |v| v.done_bytes > 2_000_000).await;
        std::fs::write(&src, b"").unwrap();
        ab.drag.store(0, Ordering::Relaxed);
        tokio::time::sleep(Duration::from_millis(400)).await;
        std::fs::write(&src, &new).unwrap();
        a.state(&id, BatchState::Completed).await;
        let to = if download { &a } else { &b };
        assert!(read(to.down().join("big.bin")) == new, "download={download}");
        assert_eq!(to.parts(), 0, "download={download}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_send_that_is_retried_ends_complete_on_both_sides() {
    let (a, b, ab, _y) = pair_up().await;
    ab.drag.store(10, Ordering::Relaxed);
    let f = a.file("big.bin", &noise(6_000_000));
    let id = a.e.send(&b.id(), vec![f], String::new(), None).unwrap();
    a.wait(&id, |v| v.done_bytes > 500_000).await;
    ab.hold();
    let rid = b.only().id;
    a.e.stop(&id, true).await.unwrap();
    b.state(&rid, BatchState::Cancelled).await;
    ab.drag.store(0, Ordering::Relaxed);
    a.e.resume(&id).await.unwrap();
    a.state(&id, BatchState::Completed).await;
    let r = b.state(&rid, BatchState::Completed).await;
    assert_eq!((r.file_count, r.files_done, b.e.store.views().len()), (1, 1, 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_connection_takes_over_from_one_that_hangs() {
    let (a, b, ab, _y) = pair_up().await;
    ab.drag.store(5, Ordering::Relaxed);
    ab.silent.store(true, Ordering::Relaxed);
    let data = noise(12_000_000);
    let f = a.file("big.bin", &data);
    let id = a.e.send(&b.id(), vec![f], String::new(), None).unwrap();
    a.wait(&id, |v| v.done_bytes > 3_000_000).await;
    ab.up.store(false, Ordering::Relaxed);
    a.state(&id, BatchState::WaitingForPeer).await;
    ab.up.store(true, Ordering::Relaxed);
    ab.drag.store(0, Ordering::Relaxed);
    a.state(&id, BatchState::Completed).await;
    b.state(&b.only().id, BatchState::Completed).await;
    assert_eq!(read(b.down().join("big.bin")), data);
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_a_computer_closes_its_question_and_stops_its_downloads() {
    let (a, b, ab, _y) = pair_up().await;
    b.answer.store(IGNORE, Ordering::Relaxed);
    let f = a.file("a.txt", b"hello");
    let id = a.e.send(&b.id(), vec![f], String::new(), None).unwrap();
    a.state(&id, BatchState::AwaitingApproval).await;
    // A download the way 0.2 asks for it: without a card on the other side.
    b.file("shared/big.bin", &noise(20_000_000));
    ab.drag.store(10, Ordering::Relaxed);
    let cfg = DeviceIdentity::build_client_config_with(&a.e.identity, &b.e.identity.fingerprint_sha256).unwrap();
    let mut s = crate::protocol::client::open_tls("127.0.0.1", ab.port, "b", cfg, Default::default()).await.unwrap();
    let pull = RequestFrame::PullFile { relative_path: "big.bin".into(), offset: 0, batch: None, transfer_id: None, lanes: false };
    write_json_frame(&mut s, &pull).await.unwrap();
    let r: ResponseFrame = read_json_frame(&mut s, MAX_RESPONSE).await.unwrap();
    assert!(matches!(r, ResponseFrame::PullReady { .. }));

    b.e.forget_peer(&a.id()).unwrap();
    a.state(&id, BatchState::Declined).await;
    assert!(b.e.approvals.open().is_empty() && b.e.store.views().is_empty() && !b.down().join("a.txt").exists());
    ab.drag.store(0, Ordering::Relaxed);
    let mut rest = Vec::new();
    let _ = s.read_to_end(&mut rest).await;
    assert!(rest.len() < 20_000_000, "the download went on after the computer was removed");
}

#[tokio::test(flavor = "multi_thread")]
async fn pairing_again_keeps_the_restrictions() {
    let (a, b, _x, _y) = pair_up().await;
    {
        let mut c = lock(&b.e.cfg);
        let d = c.known_devices.get_mut(&a.id()).unwrap();
        (d.allow_browse, d.mark_downloads, d.auto_accept) = (false, true, true);
    }
    b.e.remember_peer(&a.id(), &a.e.identity.fingerprint_sha256, "alpha", "linux").unwrap();
    let d = lock(&b.e.cfg).device(&a.id());
    assert_eq!((d.allow_browse, d.mark_downloads, d.auto_accept, d.os.as_str()), (false, true, false, "linux"));
}

/// What WireLink 0.2 sends: one connection per file, without the newer fields.
#[tokio::test(flavor = "multi_thread")]
async fn files_from_the_previous_release_are_still_received() {
    let (a, b, ab, _y) = pair_up().await;
    let send = |name: &'static str, batch: &'static str| {
        let cfg = DeviceIdentity::build_client_config_with(&a.e.identity, &b.e.identity.fingerprint_sha256).unwrap();
        let port = ab.port;
        async move {
            let mut s = crate::protocol::client::open_tls("127.0.0.1", port, "b", cfg, Default::default()).await.unwrap();
            let raw = format!(
                r#"{{"op":"push_file_init","relative_path":"{name}","total_bytes":5,"batch":{{"id":"{batch}","label":"Old","file_count":2,"total_bytes":10}},"transfer_id":"{batch}-{}"}}"#,
                name.len()
            );
            s.write_u32(raw.len() as u32).await.unwrap();
            s.write_all(raw.as_bytes()).await.unwrap();
            s.flush().await.unwrap();
            let r: ResponseFrame = read_json_frame(&mut s, MAX_RESPONSE).await.unwrap();
            if !matches!(r, ResponseFrame::PushReady { resume_offset: 0, .. }) {
                return format!("{r:?}");
            }
            s.write_all(b"hello").await.unwrap();
            write_json_frame(&mut s, &RequestFrame::PushDone { blake3_hex: blake3::hash(b"hello").to_hex().to_string() }).await.unwrap();
            format!("{:?}", read_json_frame::<_, ResponseFrame>(&mut s, MAX_RESPONSE).await.unwrap())
        }
    };
    assert!(send("Old/a.txt", "b-1").await.starts_with("Ok"));
    assert!(send("Old/bb.txt", "b-1").await.starts_with("Ok"));
    assert_eq!(read(b.down().join("Old/bb.txt")), b"hello");
    assert_eq!((b.only().state, lock(&b.asked).len()), (BatchState::Completed, 1));
    // The reply got lost and the user pressed Retry: 0.2 must get an answer that it knows.
    assert_eq!(send("Old/bb.txt", "b-1").await, "Skipped");
    b.answer.store(DECLINE, Ordering::Relaxed);
    assert_eq!(send("c.txt", "b-2").await, "Declined");
}

#[tokio::test(flavor = "multi_thread")]
async fn sends_to_the_previous_release_use_one_connection_per_file() {
    let (a, b, ab, _y) = pair_up().await;
    a.trust(&b, ab.port, 0);
    for i in 0..20 {
        a.file(&format!("Set/{i}.txt"), b"x");
    }
    let id = a.e.send(&b.id(), vec![a.dir.join("Set")], String::new(), None).unwrap();
    assert_eq!(a.state(&id, BatchState::Completed).await.files_done, 20);
    b.state(&b.only().id, BatchState::Completed).await;
}

/// Pause must hold a folder from 0.2 back instead of refusing it: a refusal ends all other files.
#[tokio::test(flavor = "multi_thread")]
async fn a_paused_folder_from_the_previous_release_waits_and_goes_on() {
    let (a, b, ab, ba) = pair_up().await;
    b.trust(&a, ba.port, 0);
    let push = |n: u32| {
        let cfg = DeviceIdentity::build_client_config_with(&a.e.identity, &b.e.identity.fingerprint_sha256).unwrap();
        let port = ab.port;
        async move {
            let mut s = crate::protocol::client::open_tls("127.0.0.1", port, "b", cfg, Default::default()).await.unwrap();
            let info = BatchInfo { id: "old".into(), label: "Old".into(), file_count: 2, total_bytes: 10, attempt: 0, interruptions: 0 };
            let init = RequestFrame::PushFileInit {
                relative_path: format!("Old/{n}.txt"), total_bytes: 5, batch: Some(info), transfer_id: Some(format!("job-{n}")),
                modified_ms: None, unix_mode: None, proto: 0, lanes: false,
            };
            write_json_frame(&mut s, &init).await.unwrap();
            let r: ResponseFrame = read_json_frame(&mut s, MAX_RESPONSE).await.unwrap();
            assert!(matches!(r, ResponseFrame::PushReady { .. }), "{r:?}");
            s.write_all(b"hello").await.unwrap();
            write_json_frame(&mut s, &RequestFrame::PushDone { blake3_hex: blake3::hash(b"hello").to_hex().to_string() }).await.unwrap();
            let _: ResponseFrame = read_json_frame(&mut s, MAX_RESPONSE).await.unwrap();
        }
    };
    push(1).await;
    let id = b.only().id;
    b.e.stop(&id, false).await.unwrap();
    let second = tokio::spawn(push(2));
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(!second.is_finished() && b.view(&id).files_done == 1, "held back while paused");
    b.e.resume(&id).await.unwrap();
    second.await.unwrap();
    assert_eq!(b.state(&id, BatchState::Completed).await.files_done, 2);
}

/// 0.2 has one job per file and stops them one by one.
#[tokio::test(flavor = "multi_thread")]
async fn the_previous_release_can_stop_one_file_of_a_folder() {
    let (a, b, ab, _y) = pair_up().await;
    let open = || async {
        let cfg = DeviceIdentity::build_client_config_with(&a.e.identity, &b.e.identity.fingerprint_sha256).unwrap();
        crate::protocol::client::open_tls("127.0.0.1", ab.port, "b", cfg, Default::default()).await.unwrap()
    };
    let init = |n: u32| {
        let info = BatchInfo { id: "old".into(), label: "Old".into(), file_count: 2, total_bytes: 10, attempt: 0, interruptions: 0 };
        RequestFrame::PushFileInit {
            relative_path: format!("Old/{n}.txt"), total_bytes: 5, batch: Some(info), transfer_id: Some(format!("job-{n}")),
            modified_ms: None, unix_mode: None, proto: 0, lanes: false,
        }
    };
    let mut one = open().await;
    write_json_frame(&mut one, &init(1)).await.unwrap();
    let _: ResponseFrame = read_json_frame(&mut one, MAX_RESPONSE).await.unwrap();
    one.write_all(b"he").await.unwrap();
    let mut c = open().await;
    let stop = RequestFrame::Control { transfer_id: "job-1".into(), target: ControlTarget::Receiver, action: ControlAction::Cancel };
    write_json_frame(&mut c, &stop).await.unwrap();
    let _: ResponseFrame = read_json_frame(&mut c, MAX_RESPONSE).await.unwrap();
    drop(one);

    let mut two = open().await;
    write_json_frame(&mut two, &init(2)).await.unwrap();
    let r: ResponseFrame = read_json_frame(&mut two, MAX_RESPONSE).await.unwrap();
    assert!(matches!(r, ResponseFrame::PushReady { .. }), "the other file goes on: {r:?}");
    two.write_all(b"hello").await.unwrap();
    write_json_frame(&mut two, &RequestFrame::PushDone { blake3_hex: blake3::hash(b"hello").to_hex().to_string() }).await.unwrap();
    let _: ResponseFrame = read_json_frame(&mut two, MAX_RESPONSE).await.unwrap();
    let v = b.state(&b.only().id, BatchState::Partial).await;
    assert_eq!((v.files_done, v.files_failed, b.parts()), (1, 1, 0));
}

/// Sending to a computer that is not there waits, survives closing WireLink, and goes by itself.
#[tokio::test(flavor = "multi_thread")]
async fn a_send_to_an_absent_computer_goes_by_itself_later_even_after_a_restart() {
    let (a, b, ab, _y) = pair_up().await;
    let gone = lock(&a.e.peers).remove(&b.id()).unwrap();
    let f = a.file("a.txt", b"later");
    let id = a.e.send(&b.id(), vec![f], String::new(), None).unwrap();
    let v = a.state(&id, BatchState::WaitingForPeer).await;
    assert_eq!(v.peer_name, "beta");
    assert!(!a.e.store.busy(), "waiting does not hold up quitting or updating");

    // Closed and opened again: a new engine with the same files and identity.
    a.e.store.persist(true);
    let store = Store::new(None, Some(a.dir.join("transfers")));
    let go_on = store.restore();
    assert_eq!(go_on, [id.clone()]);
    a.e.stop(&id, true).await.unwrap();
    let cfg = lock(&a.e.cfg).clone();
    let again = Engine::new(cfg, a.e.identity.clone(), History::load_from(a.dir.join("h2.json"), true), store, |_, _| true, Box::new(|_| {}));
    again.continue_after_start(go_on).await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(!b.down().join("a.txt").exists());
    lock(&again.peers).insert(b.id(), gone);
    b.wait_file("a.txt").await;
    assert_eq!(read(b.down().join("a.txt")), b"later");
    assert!(ab.opened.load(Ordering::Relaxed) > 0);

    // What somebody paused stays paused.
    let s = Store::new(None, Some(a.dir.join("t3")));
    let mut p = Batch::new(TransferDirection::Send, (b.id(), String::new(), String::new()), "x".into(), vec![], String::new());
    p.state = BatchState::Paused;
    s.add(p);
    let id = s.views()[0].id.clone();
    s.set_plan(&id, vec![], vec![]);
    s.persist(true);
    let r = Store::new(None, Some(a.dir.join("t3")));
    assert!(r.restore().is_empty() && r.views().len() == 1);
}

/// A drive that is unplugged pauses the transfer on the side that noticed and on the other one.
#[tokio::test(flavor = "multi_thread")]
async fn an_unplugged_drive_pauses_instead_of_failing_every_file() {
    let (a, b, _x, _y) = pair_up().await;
    // The drive with the files to send.
    for i in 0..10 {
        a.file(&format!("drive/Set/{i}.txt"), b"x");
    }
    b.answer.store(IGNORE, Ordering::Relaxed);
    let id = a.e.send(&b.id(), vec![a.dir.join("drive/Set")], String::new(), None).unwrap();
    a.state(&id, BatchState::AwaitingApproval).await;
    std::fs::rename(a.dir.join("drive"), a.dir.join("away")).unwrap();
    let q = b.e.approvals.open()[0].request_id.clone();
    b.e.approvals.respond(&q, true);
    let v = a.state(&id, BatchState::Paused).await;
    assert!(v.note.unwrap().contains("not connected") && v.files_failed == 0);
    std::fs::rename(a.dir.join("away"), a.dir.join("drive")).unwrap();
    a.e.resume(&id).await.unwrap();
    assert_eq!(a.state(&id, BatchState::Completed).await.files_done, 10);

    // The drive with the download folder: a file stands where the folder should be.
    b.answer.store(ACCEPT, Ordering::Relaxed);
    let good = lock(&b.e.cfg).download_dir.clone();
    let bad = b.file("notafolder", b"");
    lock(&b.e.cfg).download_dir = bad.join("down").to_string_lossy().into();
    let f = a.file("one.txt", b"1");
    let id = a.e.send(&b.id(), vec![f], String::new(), None).unwrap();
    let v = a.state(&id, BatchState::Paused).await;
    assert!(v.note.unwrap().contains("beta"), "says which computer needs help");
    lock(&b.e.cfg).download_dir = good;
    a.e.resume(&id).await.unwrap();
    a.state(&id, BatchState::Completed).await;
}

/// Somebody cancelled or paused over there while this computer was off. Starting again is not a
/// person asking for more, so it must not overrule that.
#[tokio::test(flavor = "multi_thread")]
async fn carrying_on_after_a_start_respects_a_pause_on_the_other_computer() {
    let (a, b, ab, _y) = pair_up().await;
    lock(&b.e.cfg).auto_accept = true;
    ab.drag.store(10, Ordering::Relaxed);
    let f = a.file("big.bin", &noise(6_000_000));
    let id = a.e.send(&b.id(), vec![f], String::new(), None).unwrap();
    b.wait_card(|v| v.done_bytes > 500_000).await;
    ab.hold();
    a.e.store.persist(true);
    ab.up.store(false, Ordering::Relaxed); // off
    let store = Store::new(None, Some(a.dir.join("transfers")));
    let go_on = store.restore();
    a.e.store.stop(&id, false, false, None);
    b.e.stop_local(&b.only().id, true, false);
    ab.up.store(true, Ordering::Relaxed);
    let cfg = lock(&a.e.cfg).clone();
    let again = Engine::new(cfg, a.e.identity.clone(), History::load_from(a.dir.join("h2.json"), true), store, |_, _| true, Box::new(|_| {}));
    again.peers.lock().unwrap().extend(lock(&a.e.peers).clone());
    again.continue_after_start(go_on).await;
    let end = Instant::now() + Duration::from_secs(20);
    while again.store.views()[0].state != BatchState::Cancelled {
        assert!(Instant::now() < end, "{:?}", again.store.views()[0].state);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!b.down().join("big.bin").exists());
}

/// The receiving computer was closed too. Its card has to let the rest in without a click.
#[tokio::test(flavor = "multi_thread")]
async fn an_incoming_transfer_waits_for_its_sender_after_a_restart() {
    let (a, b, ab, _y) = pair_up().await;
    ab.drag.store(10, Ordering::Relaxed);
    let f = a.file("big.bin", &noise(6_000_000));
    a.e.send(&b.id(), vec![f], String::new(), None).unwrap();
    b.wait_card(|v| v.done_bytes > 500_000).await;
    b.e.store.persist(true);
    let s = Store::new(None, Some(b.dir.join("transfers")));
    assert!(s.restore().is_empty(), "the other computer drives it");
    let v = &s.views()[0];
    assert_eq!((v.state, v.can_pause), (BatchState::WaitingForPeer, true));
    let (info, file) = a.e.store.get(&a.only().id, |x| (x.info(), x.files[0].clone())).unwrap();
    assert_eq!(s.admit(&v.id, &info, &file.id, &file.rel, file.size, file.modified_ms), Admission::Go);
}

/// Wi-Fi first, then a cable is plugged in, then it is pulled again: one transfer all the way.
#[tokio::test(flavor = "multi_thread")]
async fn a_running_folder_moves_to_a_cable_and_back() {
    let (a, b, wifi, _y) = pair_up().await;
    let cable = Cable::to(b.port).await;
    let on = |port, kind| {
        let mut p = b.info(port, 1, true);
        p.cable_kind = kind;
        lock(&a.e.peers).insert(p.device_id.clone(), p);
    };
    lock(&a.e.cfg).mode = crate::config::LinkMode::Wireless;
    on(wifi.port, CableKind::Wifi);
    wifi.drag.store(10, Ordering::Relaxed);
    cable.drag.store(10, Ordering::Relaxed);
    for i in 0..400 {
        a.file(&format!("Set/{i}.bin"), &noise(20_000 + i));
    }
    let id = a.e.send(&b.id(), vec![a.dir.join("Set")], String::new(), None).unwrap();
    a.wait(&id, |v| v.files_done > 20).await;
    assert_eq!(cable.opened.load(Ordering::Relaxed), 0);
    on(cable.port, CableKind::DirectEthernet);
    let v = a.wait(&id, |_| cable.opened.load(Ordering::Relaxed) > 0).await;
    a.wait(&id, |w| w.files_done > v.files_done + 20).await;
    cable.up.store(false, Ordering::Relaxed);
    on(wifi.port, CableKind::Wifi);
    wifi.drag.store(0, Ordering::Relaxed);
    let v = a.state(&id, BatchState::Completed).await;
    assert_eq!((v.files_done, lock(&b.asked).len()), (400, 1));
    for i in [0, 199, 399] {
        assert_eq!(read(b.down().join(format!("Set/{i}.bin"))), noise(20_000 + i));
    }
}

/// "Only over a cable" also counts for what is already running over Wi-Fi.
#[tokio::test(flavor = "multi_thread")]
async fn switching_to_wired_stops_wifi_at_once_and_waits_for_a_cable() {
    let (a, b, wifi, _y) = pair_up().await;
    let on = |kind| {
        let mut p = b.info(wifi.port, 1, true);
        p.cable_kind = kind;
        lock(&a.e.peers).insert(p.device_id.clone(), p);
    };
    lock(&a.e.cfg).mode = crate::config::LinkMode::Wireless;
    on(CableKind::Wifi);
    wifi.drag.store(10, Ordering::Relaxed);
    let data = noise(12_000_000);
    let f = a.file("big.bin", &data);
    let id = a.e.send(&b.id(), vec![f], String::new(), None).unwrap();
    a.wait(&id, |v| v.done_bytes > 2_000_000).await;
    lock(&a.e.cfg).mode = crate::config::LinkMode::Wired;
    let v = a.state(&id, BatchState::WaitingForPeer).await;
    let opened = wifi.opened.load(Ordering::Relaxed);
    tokio::time::sleep(Duration::from_secs(2)).await;
    let w = a.view(&id);
    assert_eq!((w.done_bytes, wifi.opened.load(Ordering::Relaxed)), (v.done_bytes, opened), "nothing more over Wi-Fi");
    on(CableKind::DirectEthernet);
    wifi.drag.store(0, Ordering::Relaxed);
    a.state(&id, BatchState::Completed).await;
    assert!(read(b.down().join("big.bin")) == data);
}

/// Somebody repeats the announcement of a paired computer from their own address.
#[tokio::test(flavor = "multi_thread")]
async fn an_impostor_only_delays_a_transfer_and_is_remembered() {
    let (a, b, ab, _y) = pair_up().await;
    let stranger = pc("stranger").await;
    stranger.trust(&a, a.port, 1);
    a.trust(&b, stranger.port, 1);
    let f = a.file("a.txt", b"secret");
    let id = a.e.send(&b.id(), vec![f], String::new(), None).unwrap();
    a.state(&id, BatchState::WaitingForPeer).await;
    assert!(lock(&a.e.hints).impostors.contains_key(&(b.id(), "127.0.0.1".into())));
    assert!(!lock(&a.e.peers).contains_key(&b.id()), "room for the real one");
    a.trust(&b, ab.port, 1);
    a.state(&id, BatchState::Completed).await;
    assert!(stranger.e.store.views().is_empty());
}

/// Nobody has a disk this small, so the file claims to be enormous.
#[tokio::test(flavor = "multi_thread")]
async fn a_full_disk_pauses_both_sides_with_the_reason() {
    let (a, b, ab, _y) = pair_up().await;
    let cfg = DeviceIdentity::build_client_config_with(&a.e.identity, &b.e.identity.fingerprint_sha256).unwrap();
    let mut s = crate::protocol::client::open_tls("127.0.0.1", ab.port, "b", cfg, Default::default()).await.unwrap();
    let info = BatchInfo { id: "big".into(), label: "Big".into(), file_count: 1, total_bytes: 1 << 60, attempt: 0, interruptions: 0 };
    let init = RequestFrame::PushFileInit {
        relative_path: "Big.iso".into(), total_bytes: 1 << 60, batch: Some(info), transfer_id: Some("f".into()),
        modified_ms: None, unix_mode: None, proto: 1, lanes: true,
    };
    write_json_frame(&mut s, &init).await.unwrap();
    let r: ResponseFrame = read_json_frame(&mut s, MAX_RESPONSE).await.unwrap();
    assert!(matches!(&r, ResponseFrame::Stopped { cancel: false, note: Some(n) } if n.contains("beta") && n.contains("free")), "{r:?}");
    let v = b.only();
    assert_eq!((v.state, v.can_resume, v.files_failed), (BatchState::Paused, true, 0));
    assert!(v.note.unwrap().contains("Free some space"));
}

/// Big files go over several connections. Pausing, pulling the cable and downloading must work the
/// same as with one, and small files must not open more.
#[tokio::test(flavor = "multi_thread")]
async fn big_files_use_several_connections_both_ways_and_resume() {
    let (a, b, ab, ba) = pair_up().await;
    let data = noise(40_000_000);
    let f = a.file("big.bin", &data);
    ab.drag.store(4, Ordering::Relaxed);
    let id = a.e.send(&b.id(), vec![f], String::new(), None).unwrap();
    a.wait(&id, |v| v.done_bytes > 9_000_000).await;
    ab.hold();
    assert_eq!(ab.opened.load(Ordering::Relaxed), 1 + crate::transfer::lanes::EXTRA as u64);
    a.e.stop(&id, false).await.unwrap();
    b.state(&b.only().id, BatchState::Paused).await;
    let have = b.wait(&b.only().id, |v| v.done_bytes > 0).await.done_bytes;
    a.e.resume(&id).await.unwrap();
    let v = a.state(&id, BatchState::Active).await;
    assert!(have > 0 && v.done_bytes >= have, "continues at {} after {have}", v.done_bytes);
    ab.up.store(false, Ordering::Relaxed);
    a.state(&id, BatchState::WaitingForPeer).await;
    ab.drag.store(0, Ordering::Relaxed);
    ab.up.store(true, Ordering::Relaxed);
    a.state(&id, BatchState::Completed).await;
    assert!(read(b.down().join("big.bin")) == data);

    // The other way round: b downloads from the shared folder of a.
    let shared = PathBuf::from(&lock(&a.e.cfg).shared_dir);
    std::fs::create_dir_all(&shared).unwrap();
    std::fs::write(shared.join("film.bin"), &data).unwrap();
    std::fs::write(shared.join("small.bin"), b"x").unwrap();
    let list = b.e.browse(&a.id(), "").await.unwrap();
    let pick = |n: &str| list.iter().filter(|x| x.name == n).cloned().collect::<Vec<_>>();
    let before = ba.opened.load(Ordering::Relaxed);
    let id = b.e.download(&a.id(), pick("film.bin")).unwrap();
    b.state(&id, BatchState::Completed).await;
    assert!(ba.opened.load(Ordering::Relaxed) - before > crate::transfer::lanes::EXTRA as u64);
    assert!(read(b.down().join("film.bin")) == data);
    let before = ba.opened.load(Ordering::Relaxed);
    let id = b.e.download(&a.id(), pick("small.bin")).unwrap();
    b.state(&id, BatchState::Completed).await;
    assert!(ba.opened.load(Ordering::Relaxed) - before <= 2, "one for the file, one to say it is done");
}

/// cargo test --release --lib bench_ -- --ignored --nocapture --test-threads=1
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn bench_small_files_and_one_big_file() {
    let (a, b) = (pc("alpha").await, pc("beta").await);
    a.trust(&b, b.port, 1);
    b.trust(&a, a.port, 1);
    for i in 0..5000 {
        a.file(&format!("Small/{}/{i}.txt", i % 50), &noise(4096));
    }
    a.file("big.bin", &noise(3 << 30));
    for (what, path) in [("5000 files of 4 KB", "Small"), ("one 3 GB file", "big.bin"), ("the same again", "big.bin")] {
        let t = Instant::now();
        let id = a.e.send(&b.id(), vec![a.dir.join(path)], format!("run {what}"), None).unwrap();
        let end = Instant::now() + Duration::from_secs(120);
        while a.view(&id).state != BatchState::Completed {
            assert!(Instant::now() < end && !a.view(&id).state.is_finished());
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let s = t.elapsed().as_secs_f64();
        println!("{what}: {s:.1} s, {:.0} MB/s", a.view(&id).total_bytes as f64 / 1e6 / s);
    }
}

/// With "resume by itself" off on the receiving side, a lost connection ends in a pause on both
/// computers, and Resume on either one goes on without asking again.
#[tokio::test(flavor = "multi_thread")]
async fn the_receiver_can_ask_for_a_click_after_an_interruption() {
    for on_receiver in [true, false] {
        let (a, b, ab, _y) = pair_up().await;
        lock(&b.e.cfg).auto_resume = false;
        ab.drag.store(10, Ordering::Relaxed);
        let data = noise(6_000_000);
        let f = a.file("big.bin", &data);
        let id = a.e.send(&b.id(), vec![f], String::new(), None).unwrap();
        b.wait_card(|v| v.done_bytes > 1_500_000).await;
        ab.up.store(false, Ordering::Relaxed);
        a.state(&id, BatchState::WaitingForPeer).await;
        ab.up.store(true, Ordering::Relaxed);
        ab.drag.store(0, Ordering::Relaxed);
        let rid = b.only().id;
        let there = b.state(&rid, BatchState::Paused).await;
        let here = a.state(&id, BatchState::Paused).await;
        assert!(there.can_resume && !there.stopped_by_peer && there.note.unwrap().contains("interrupted"));
        assert!(here.can_resume && here.note.unwrap().contains("interrupted"));
        assert!(there.done_bytes > 1_000_000 && !b.down().join("big.bin").exists());
        if on_receiver { b.e.resume(&rid).await.unwrap() } else { a.e.resume(&id).await.unwrap() }
        a.state(&id, BatchState::Completed).await;
        b.state(&rid, BatchState::Completed).await;
        assert!(read(b.down().join("big.bin")) == data);
        assert_eq!(lock(&b.asked).len(), 1);
    }
}

/// The same for a folder with many files at once, and for a download, which the receiver drives.
#[tokio::test(flavor = "multi_thread")]
async fn folders_and_downloads_wait_for_a_click_too() {
    let (a, b, ab, _y) = pair_up().await;
    lock(&b.e.cfg).auto_resume = false;
    ab.drag.store(10, Ordering::Relaxed);
    for i in 0..300 {
        a.file(&format!("Set/{i}.bin"), &noise(20_000 + i));
    }
    let id = a.e.send(&b.id(), vec![a.dir.join("Set")], String::new(), None).unwrap();
    a.wait(&id, |v| v.files_done > 20).await;
    ab.up.store(false, Ordering::Relaxed);
    a.state(&id, BatchState::WaitingForPeer).await;
    ab.up.store(true, Ordering::Relaxed);
    a.state(&id, BatchState::Paused).await;
    let rid = b.only().id;
    b.state(&rid, BatchState::Paused).await;
    b.e.resume(&rid).await.unwrap();
    assert_eq!(a.state(&id, BatchState::Completed).await.files_done, 300);

    // Nothing was moving yet: going on is not a resume, so nobody has to click.
    let (a, b, ab, _y) = pair_up().await;
    lock(&a.e.cfg).auto_resume = false;
    let data = noise(6_000_000);
    b.file("shared/big.bin", &data);
    let list = a.e.browse(&b.id(), "").await.unwrap();
    ab.drag.store(10, Ordering::Relaxed);
    ab.up.store(false, Ordering::Relaxed);
    let id = a.e.download(&b.id(), list).unwrap();
    a.state(&id, BatchState::WaitingForPeer).await;
    ab.up.store(true, Ordering::Relaxed);
    a.wait(&id, |v| v.done_bytes > 1_500_000).await;
    ab.up.store(false, Ordering::Relaxed);
    a.state(&id, BatchState::WaitingForPeer).await;
    ab.up.store(true, Ordering::Relaxed);
    ab.drag.store(0, Ordering::Relaxed);
    assert!(a.state(&id, BatchState::Paused).await.note.unwrap().contains("interrupted"));
    b.wait(&b.only().id, |v| v.state == BatchState::Paused && v.stopped_by_peer).await;
    a.e.resume(&id).await.unwrap();
    a.state(&id, BatchState::Completed).await;
    assert!(read(a.down().join("big.bin")) == data);
}

/// Carries data until `dead`, then keeps its connections open without a sign of life.
async fn link_that_dies(to: u16) -> (u16, Arc<AtomicBool>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let dead = Arc::new(AtomicBool::new(false));
    let d = dead.clone();
    tokio::spawn(async move {
        loop {
            let gone = async { while !d.load(Ordering::Relaxed) { tokio::time::sleep(Duration::from_millis(5)).await } };
            let x = tokio::select! { r = l.accept() => r.unwrap().0, _ = gone => return };
            let d = d.clone();
            tokio::spawn(async move {
                let y = TcpStream::connect(("127.0.0.1", to)).await.unwrap();
                let ((mut ar, mut aw), (mut br, mut bw)) = (x.into_split(), y.into_split());
                let gone = async { while !d.load(Ordering::Relaxed) { tokio::time::sleep(Duration::from_millis(5)).await } };
                tokio::select! { _ = gone => {}, _ = async { tokio::join!(copy(&mut ar, &mut bw, || 10), copy(&mut br, &mut aw, || 10)) } => {} }
                tokio::time::sleep(Duration::from_secs(60)).await;
            });
        }
    });
    (port, dead)
}

/// A pulled cable often gives no error at all. The transfer has to notice by itself and take the
/// other way, long before the system gives up on the connection.
#[tokio::test(flavor = "multi_thread")]
async fn a_connection_that_goes_silent_is_left_quickly() {
    let (a, b, wifi, _y) = pair_up().await;
    let (port, dead) = link_that_dies(b.port).await;
    lock(&a.e.peers).insert(b.id(), b.info(port, 1, true));
    let data = noise(12_000_000);
    let f = a.file("big.bin", &data);
    let id = a.e.send(&b.id(), vec![f], String::new(), None).unwrap();
    a.wait(&id, |v| v.done_bytes > 2_000_000).await;
    dead.store(true, Ordering::Relaxed);
    let start = Instant::now();
    a.state(&id, BatchState::WaitingForPeer).await;
    assert!(lock(&a.e.peers)[&b.id()].reachability != Reachability::Reachable, "makes room for another address");
    lock(&a.e.peers).insert(b.id(), b.info(wifi.port, 1, true));
    a.state(&id, BatchState::Completed).await;
    assert!(start.elapsed() < Duration::from_secs(15), "{:?}", start.elapsed());
    assert!(read(b.down().join("big.bin")) == data);
}

/// Without "resume by itself", a download that WireLink was closed on waits for a click, and the
/// other computer gets to know that, so it can offer Resume as well.
#[tokio::test(flavor = "multi_thread")]
async fn a_download_waits_for_a_click_after_a_restart_and_the_sharer_knows() {
    let (a, b, ab, _y) = pair_up().await;
    lock(&a.e.cfg).auto_resume = false;
    b.file("shared/big.bin", &noise(6_000_000));
    let list = a.e.browse(&b.id(), "").await.unwrap();
    ab.drag.store(10, Ordering::Relaxed);
    let id = a.e.download(&b.id(), list).unwrap();
    a.wait(&id, |v| v.done_bytes > 1_500_000).await;
    a.e.store.persist(true);
    ab.up.store(false, Ordering::Relaxed); // closed
    let store = Store::new(None, Some(a.dir.join("transfers")));
    let go_on = store.restore();
    a.e.store.stop(&id, false, false, None);
    while !b.e.store.is_idle(&b.only().id) { tokio::time::sleep(Duration::from_millis(10)).await }
    ab.up.store(true, Ordering::Relaxed);
    let cfg = lock(&a.e.cfg).clone();
    let again = Engine::new(cfg, a.e.identity.clone(), History::load_from(a.dir.join("h2.json"), true), store, |_, _| true, Box::new(|_| {}));
    lock(&again.peers).extend(lock(&a.e.peers).clone());
    again.continue_after_start(go_on).await;
    let v = b.state(&b.only().id, BatchState::Paused).await;
    assert!(v.can_resume && v.stopped_by_peer);
    assert_eq!(again.store.views()[0].state, BatchState::Paused);
}

/// The mode can change while a connection is still being made. The transfer has to go on waiting
/// for a cable then, not end without anybody working on it.
#[tokio::test(flavor = "multi_thread")]
async fn switching_to_wired_while_connecting_keeps_the_transfer_going() {
    let (a, b, good, _y) = pair_up().await;
    let silent = TcpListener::bind("127.0.0.1:0").await.unwrap(); // connects, then says nothing
    let on = |port, kind| {
        let mut p = b.info(port, 1, true);
        p.cable_kind = kind;
        lock(&a.e.peers).insert(p.device_id.clone(), p);
    };
    lock(&a.e.cfg).mode = crate::config::LinkMode::Wireless;
    on(silent.local_addr().unwrap().port(), CableKind::Wifi);
    let f = a.file("a.txt", b"hello");
    let id = a.e.send(&b.id(), vec![f], String::new(), None).unwrap();
    let _held = silent.accept().await.unwrap();
    lock(&a.e.cfg).mode = crate::config::LinkMode::Wired;
    assert!(a.state(&id, BatchState::WaitingForPeer).await.note.unwrap().contains("Wired"));
    on(good.port, CableKind::DirectEthernet);
    a.state(&id, BatchState::Completed).await;
    assert_eq!(read(b.down().join("a.txt")), b"hello");
}

/// Between two files of a folder a dead connection looks like somebody thinking about a question.
/// Everything was accepted long ago, so the card must not claim that.
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_connection_in_a_folder_is_not_shown_as_a_question() {
    let (a, b, good, _y) = pair_up().await;
    let (port, dead) = link_that_dies(b.port).await;
    lock(&a.e.peers).insert(b.id(), b.info(port, 1, true));
    for i in 0..2000 {
        a.file(&format!("Set/{i}.bin"), &noise(20_000 + i));
    }
    let id = a.e.send(&b.id(), vec![a.dir.join("Set")], String::new(), None).unwrap();
    a.wait(&id, |v| v.files_done > 20).await;
    dead.store(true, Ordering::Relaxed);
    a.wait(&id, |v| {
        assert_ne!(v.state, BatchState::AwaitingApproval);
        v.state == BatchState::WaitingForPeer
    }).await;
    lock(&a.e.peers).insert(b.id(), b.info(good.port, 1, true));
    assert_eq!(a.state(&id, BatchState::Completed).await.files_done, 2000);
}
