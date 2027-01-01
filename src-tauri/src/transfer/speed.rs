//! What each stage of a transfer can do by itself, to see which one holds the others back.
//! cargo test --release --lib stage_speeds -- --ignored --nocapture

use crate::security::tls::DeviceIdentity;
use std::fs::File;
use std::io::{Read, Write};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const N: usize = 2 << 30;
const CHUNK: usize = crate::transfer::files::CHUNK_SIZE;

fn show(what: &str, t: Instant) {
    println!("{what}: {:.0} MB/s", N as f64 / 1e6 / t.elapsed().as_secs_f64());
}

async fn put(mut w: impl AsyncWrite + Unpin, data: Vec<u8>, n: usize) {
    for _ in 0..n {
        w.write_all(&data).await.unwrap();
    }
    w.flush().await.unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
}

async fn get(mut r: impl AsyncRead + Unpin, n: usize) {
    let mut b = vec![0u8; CHUNK];
    for _ in 0..n {
        r.read_exact(&mut b).await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn stage_speeds() {
    let dir = std::env::temp_dir().join(format!("wirelink_speed_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut data = vec![0u8; CHUNK];
    blake3::Hasher::new().finalize_xof().fill(&mut data);
    let f = dir.join("a");

    let t = Instant::now();
    let mut w = File::create(&f).unwrap();
    for _ in 0..N / CHUNK {
        w.write_all(&data).unwrap();
    }
    show("write", t);
    w.sync_all().unwrap();
    show("write and flush", t);
    let t = Instant::now();
    let mut r = File::open(&f).unwrap();
    let mut buf = data.clone();
    while r.read(&mut buf).unwrap() > 0 {}
    show("read, cached", t);
    let t = Instant::now();
    let mut h = blake3::Hasher::new();
    for _ in 0..N / CHUNK {
        h.update(&data);
    }
    show("hash", t);

    let _ = crate::security::tls::provider().install_default();
    let me = DeviceIdentity::generate().unwrap();
    let sc = me.build_server_config(Arc::new(|_| true)).unwrap();
    for (streams, tls) in [(1usize, false), (1, true), (2, true), (4, true)] {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let mut set = tokio::task::JoinSet::new();
        let t = Instant::now();
        for _ in 0..streams {
            let cc = DeviceIdentity::build_client_config_with(&me, &me.fingerprint_sha256).unwrap();
            let c = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            let (s, _) = l.accept().await.unwrap();
            let (c, s) = (crate::protocol::wire(c, Default::default()), crate::protocol::wire(s, Default::default()));
            let (sc, data, n) = (sc.clone(), data.clone(), N / CHUNK / streams);
            if tls {
                set.spawn(async move { get(tokio_rustls::TlsAcceptor::from(sc).accept(s).await.unwrap(), n).await });
                set.spawn(async move {
                    let name = rustls::pki_types::ServerName::try_from("wirelink.local").unwrap();
                    put(tokio_rustls::TlsConnector::from(cc).connect(name, c).await.unwrap(), data, n).await
                });
            } else {
                set.spawn(get(s, n));
                set.spawn(put(c, data, n));
            }
        }
        while let Some(r) = set.join_next().await {
            r.unwrap();
        }
        show(&format!("{streams} connection(s), encrypted: {tls}"), t);
    }
    let _ = std::fs::remove_dir_all(dir);
}
