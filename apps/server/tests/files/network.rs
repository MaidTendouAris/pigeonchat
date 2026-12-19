use super::*;
use pigeon_client::Peer;
use std::{
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};
use tokio::net::UdpSocket;

#[derive(Clone)]
struct Line {
    next: Arc<Mutex<Instant>>,
    weak: bool,
    rx: Arc<AtomicU64>,
    tx: Arc<AtomicU64>,
    lost: Arc<AtomicU64>,
}
impl Line {
    fn new(weak: bool) -> Self {
        Self {
            next: Arc::new(Mutex::new(Instant::now())),
            weak,
            rx: Default::default(),
            tx: Default::default(),
            lost: Default::default(),
        }
    }
    async fn route(&self, server: SocketAddr) -> Result<String> {
        let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await?);
        let address = socket.local_addr()?.to_string();
        let line = self.clone();
        tokio::spawn(async move {
            let mut buf = [0u8; 65535];
            let mut dest = None;
            let mut rng = socket.local_addr().unwrap().port() as u64;
            while let Ok((n, from)) = socket.recv_from(&mut buf).await {
                let outbound = from == server;
                let to = if outbound {
                    let Some(to) = dest else { continue };
                    to
                } else if *dest.get_or_insert(from) == from {
                    server
                } else {
                    continue;
                };
                let mut at = Instant::now();
                if outbound {
                    let mut next = line.next.lock().unwrap();
                    // One aggregate simulated 3 Mbps UDP/IP egress for every client.
                    if next.saturating_duration_since(at) > Duration::from_millis(120) {
                        line.lost.fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                    *next = at.max(*next) + Duration::from_secs_f64((n + 28) as f64 / 375000.);
                    at = *next;
                    line.tx.fetch_add(n as u64, Ordering::Relaxed);
                } else {
                    line.rx.fetch_add(n as u64, Ordering::Relaxed);
                }
                if line.weak {
                    rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
                    if rng >> 32 < 3 * 42949673 {
                        line.lost.fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                    at += Duration::from_millis(30 + (rng >> 16) % 21);
                }
                let bytes = buf[..n].to_vec();
                let socket = socket.clone();
                tokio::spawn(async move {
                    tokio::time::sleep_until(at.into()).await;
                    let _ = socket.send_to(&bytes, to).await;
                });
            }
        });
        Ok(address)
    }
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "controlled UDP delay, jitter, loss"]
async fn weak_network() -> Result<()> {
    let line = Line::new(true);
    let dir = tempfile::tempdir()?;
    let (s, task) = start(&dir.path().join("server"), "127.0.0.1:0").await?;
    let mut a = Client::connect(
        &line.route(s.local_addr()?).await?,
        &s.fingerprint,
        &Identity::generate()?,
    )
    .await?;
    a.cmd(Command::ClaimOwner {
        token: s.owner_token.clone().unwrap(),
    })
    .await?;
    let mut b = Client::connect(
        &line.route(s.local_addr()?).await?,
        &s.fingerprint,
        &Identity::generate()?,
    )
    .await?;
    seed_text(&mut a).await?;
    a.cmd(text(3)).await?;
    b.cmd(text(3)).await?;
    let mut p = Policy {
        enabled: true,
        documents: true,
        store: true,
        downloads: true,
        recovery_secs: 1,
        ..Default::default()
    };
    a.policy(&mut p).await?;
    let src = dir.path().join("src.bin");
    let dest = dir.path().join("saved.bin");
    let data = vec![12; CHUNK * 2];
    std::fs::write(&src, &data)?;
    let f = describe(&src, Target::Room(3), Route::Upload, "".into()).await?;
    let start = Instant::now();
    let r = a.control.publish(f.clone(), src)?;
    a.result(r).await?;
    a.finish(f.id).await?;
    let uploaded = start.elapsed();
    let c = b.card(f.id).await?;
    let r = b.control.receive(&c, dest.clone())?;
    b.result(r).await?;
    b.finish(f.id).await?;
    assert_eq!(std::fs::read(dest)?, data);
    println!(
        "80ms +/-20ms model 3% loss, upload {uploaded:?} download {:?}, dropped {} UDP frames, wire payload {} / {}",
        start.elapsed() - uploaded,
        line.lost.load(Ordering::Relaxed),
        line.rx.load(Ordering::Relaxed),
        line.tx.load(Ordering::Relaxed)
    );
    s.shutdown().await;
    task.abort();
    Ok(())
}

async fn voices(
    peers: &[(Peer, Snapshot)],
    size: usize,
    speakers: usize,
) -> Result<(usize, u64, u64, u64)> {
    let start = Instant::now();
    let mut tick = tokio::time::interval(Duration::from_millis(20));
    for seq in 0..130 {
        tick.tick().await;
        for (peer, s) in &peers[..speakers] {
            peer.connection.send_datagram(
                Voice {
                    epoch: s.epoch,
                    speaker: 0,
                    sequence: seq,
                    opus: vec![0; size].into(),
                }
                .encode(),
            )?;
        }
    }
    tokio::time::sleep(Duration::from_millis(180)).await;
    let mut count = 0;
    let mut rtt = 0;
    let mut lost = 0;
    for (peer, _) in peers {
        let stats = peer.connection.stats();
        rtt += stats.path.rtt.as_millis() as u64;
        lost += stats.path.lost_packets;
        while let Ok(Ok(_)) =
            tokio::time::timeout(Duration::from_millis(6), peer.connection.read_datagram()).await
        {
            count += 1;
        }
    }
    Ok((
        count,
        rtt / peers.len() as u64,
        lost,
        start.elapsed().as_millis() as u64,
    ))
}
#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
#[ignore = "shaped, simulated voice and concurrent server file streams"]
async fn shaped_matrix() -> Result<()> {
    for n in [10, 16, 24] {
        let line = Line::new(false);
        let dir = tempfile::tempdir()?;
        let (s, task) = start(&dir.path().join("server"), "127.0.0.1:0").await?;
        let mut a = Client::connect(
            &line.route(s.local_addr()?).await?,
            &s.fingerprint,
            &Identity::generate()?,
        )
        .await?;
        a.cmd(Command::ClaimOwner {
            token: s.owner_token.clone().unwrap(),
        })
        .await?;
        let mut b = Client::connect(
            &line.route(s.local_addr()?).await?,
            &s.fingerprint,
            &Identity::generate()?,
        )
        .await?;
        let mut peers = vec![];
        for _ in 2..n {
            peers.push(
                Peer::connect(
                    &line.route(s.local_addr()?).await?,
                    "test",
                    &Identity::generate()?,
                    Some(&s.fingerprint),
                )
                .await?,
            );
        }
        let mut p = Policy {
            enabled: true,
            documents: true,
            store: true,
            downloads: true,
            relay: true,
            recovery_secs: 1,
            ..Default::default()
        };
        let src = dir.path().join("mixed.bin");
        std::fs::write(&src, vec![52; 96 * 1024])?;
        let mut stored = None;
        for mode in ["baseline", "upload", "download", "relay", "overload"] {
            if mode == "upload" {
                a.policy(&mut p).await?;
            }
            if mode != "baseline" {
                for _ in 0..20 {
                    if a.inspect().await?.reason.is_empty() {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(300)).await;
                }
            }
            if mode == "upload" || mode == "relay" || mode == "overload" {
                let upload = mode == "upload";
                let f = describe(
                    &src,
                    Target::User(b.id.clone()),
                    if upload { Route::Upload } else { Route::Relay },
                    "".into(),
                )
                .await?;
                let r = a.control.publish(f.clone(), src.clone())?;
                a.result(r).await?;
                if upload {
                    stored = Some(f.id);
                } else {
                    let c = b.card(f.id).await?;
                    let r = b.control.receive(&c, dir.path().join(mode))?;
                    b.result(r).await?;
                }
            }
            if mode == "download" {
                let c = b.card(stored.unwrap()).await?;
                let r = b.control.receive(&c, dir.path().join(mode))?;
                b.result(r).await?;
            }
            let before = process_sample();
            let initial = a.inspect().await?;
            let data = voices(&peers, if mode == "overload" { 400 } else { 70 }, 2).await?;
            let then = Instant::now();
            let act = a.inspect().await?;
            let after = process_sample();
            println!(
                "n={n} {mode}: (delivered to instrumented peers, mean RTT ms, cumulative QUIC losses, ms) {data:?}, control {:?}, voice B/s {}/{}, charged files {}/{}, cap {} kbps, {}, peak WS {} KiB CPU {} ms",
                then.elapsed(),
                act.voice_in,
                act.voice_out,
                act.day_in - initial.day_in,
                act.day_out - initial.day_out,
                act.effective_out,
                act.reason,
                after.0 / 1024,
                after.2 - before.2
            );
            if mode == "upload" {
                a.finish(stored.unwrap()).await?;
            }
            if mode == "overload" && n >= 16 {
                assert_eq!(act.effective_out, 0);
                tokio::time::sleep(Duration::from_millis(175)).await;
                assert_eq!(a.inspect().await?.day_out, act.day_out);
            }
            if mode != "upload" {
                for t in act.tasks {
                    let _ = a.cmd(FileRequest::Cancel { ticket: t.ticket }).await;
                }
            }
            if mode == "overload" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(2000)).await;
        }
        s.shutdown().await;
        task.abort();
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "forces a direct timeout through endpoint-dependent UDP forwarding"]
async fn blocked_direct() -> Result<()> {
    let line = Line::new(false);
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("server");
    let (s, task) = start(&root, "127.0.0.1:0").await?;
    let mut a = Client::connect(
        &line.route(s.local_addr()?).await?,
        &s.fingerprint,
        &Identity::generate()?,
    )
    .await?;
    a.cmd(Command::ClaimOwner {
        token: s.owner_token.clone().unwrap(),
    })
    .await?;
    let mut b = Client::connect(
        &line.route(s.local_addr()?).await?,
        &s.fingerprint,
        &Identity::generate()?,
    )
    .await?;
    let mut p = Policy {
        enabled: true,
        documents: true,
        ..Default::default()
    };
    a.policy(&mut p).await?;
    let src = dir.path().join("private.dat");
    let dest = dir.path().join("save.dat");
    std::fs::write(&src, [9; 2048])?;
    let f = describe(&src, Target::User(b.id.clone()), Route::Direct, "".into()).await?;
    let r = a.control.publish(f.clone(), src)?;
    a.result(r).await?;
    let c = b.card(f.id).await?;
    let r = b.control.receive(&c, dest.clone())?;
    b.result(r).await?;
    assert!(b.finish(f.id).await.is_err());
    let activity = a.inspect().await?;
    assert_eq!(
        (activity.day_in, activity.day_out, activity.count),
        (0, 0, 0)
    );
    assert!(activity.tasks.is_empty() && !dest.exists() && !root.join("attachments").exists());
    s.shutdown().await;
    task.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
#[ignore = "mixed voice fanout and actual direct traffic"]
async fn direct_with_voice() -> Result<()> {
    for n in [10, 16, 24] {
        let line = Line::new(false);
        let dir = tempfile::tempdir()?;
        let (s, task) = start(&dir.path().join("server"), "127.0.0.1:0").await?;
        // Leave both endpoint mappings intact for the actual peer-to-peer path.
        let (mut a, mut b) = pair(&s, &Identity::generate()?, &Identity::generate()?).await?;
        let mut peers = vec![];
        for _ in 2..n {
            peers.push(
                Peer::connect(
                    &line.route(s.local_addr()?).await?,
                    "listener",
                    &Identity::generate()?,
                    Some(&s.fingerprint),
                )
                .await?,
            );
        }
        let mut p = Policy {
            enabled: true,
            documents: true,
            direct_kbps: 20000,
            direct_total_kbps: 20000,
            ..Default::default()
        };
        a.policy(&mut p).await?;
        let src = dir.path().join("mixed.bin");
        let size = 8 * MIB + u64::from(n != 10);
        std::fs::write(&src, vec![64; size as usize])?;
        let target = if n == 10 {
            Target::Room(3)
        } else {
            Target::User(b.id.clone())
        };
        let f = describe(&src, target, Route::Direct, "".into()).await?;
        let r = a.control.publish(f.clone(), src)?;
        a.result(r).await?;
        let c = b.card(f.id).await?;
        let start = Instant::now();
        let dst = dir.path().join("received.dat");
        let r = b.control.receive(&c, dst.clone())?;
        b.result(r).await?;
        let data = voices(&peers, 70, 2).await?;
        let control = Instant::now();
        let act = a.inspect().await?;
        let delay = control.elapsed();
        assert_eq!((act.day_in, act.day_out), (0, 0));
        b.finish(f.id).await?;
        assert_eq!(std::fs::metadata(dst)?.len(), size);
        println!(
            "n={n} direct {size} bytes in {:?}, voice (instrumented delivery, mean RTT ms, cumulative QUIC loss, window ms) {data:?}, control {delay:?}, server file bytes 0",
            start.elapsed()
        );
        s.shutdown().await;
        task.abort();
    }
    Ok(())
}
