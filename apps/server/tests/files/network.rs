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

// Model a firewall which permits UDP only. Track source ports to prove that
// each file gets a different QUIC connection from the ongoing voice call.
async fn udp_only(
    server: SocketAddr,
    ports: Arc<AtomicU64>,
    bytes: Arc<[AtomicU64; 4]>,
) -> Result<String> {
    let proxy = Arc::new(UdpSocket::bind("127.0.0.1:0").await?);
    let addr = proxy.local_addr()?.to_string();
    let egress = Arc::new(Mutex::new(Instant::now()));
    tokio::spawn(async move {
        let mut routes = std::collections::HashMap::new();
        let mut data = [0; 65535];
        while let Ok((n, from)) = proxy.recv_from(&mut data).await {
            if let std::collections::hash_map::Entry::Vacant(entry) = routes.entry(from) {
                let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
                socket.connect(server).await.unwrap();
                let idx = ports.fetch_add(1, Ordering::Relaxed) as usize;
                entry.insert((socket.clone(), idx));
                let bytes = bytes.clone();
                let egress = egress.clone();
                let proxy = proxy.clone();
                tokio::spawn(async move {
                    let mut data = [0; 65535];
                    while let Ok(n) = socket.recv(&mut data).await {
                        bytes[idx].fetch_add(n as u64, Ordering::Relaxed);
                        // Serialize all four paths through the same 3 Mbps link.
                        let at = {
                            let mut next = egress.lock().unwrap();
                            *next = Instant::now().max(*next)
                                + Duration::from_secs_f64((n + 28) as f64 / 375000.);
                            *next
                        };
                        tokio::time::sleep_until(at.into()).await;
                        let _ = proxy.send_to(&data[..n], from).await;
                    }
                });
            }
            let (socket, idx) = &routes[&from];
            bytes[*idx].fetch_add(n as u64, Ordering::Relaxed);
            let _ = socket.send(&data[..n]).await;
        }
    });
    Ok(addr)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gateway_disables_direct_addresses_and_keeps_quic_relay() -> Result<()> {
    relay_only(false).await
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn wss_file_relay_uses_independent_websocket() -> Result<()> {
    relay_only(true).await
}
async fn relay_only(wss: bool) -> Result<()> {
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("server.json"),
        r#"{"security":{"trusted_proxies":["127.0.0.1"],"file_tcp":false}}"#,
    )?;
    let mut first_token = None;
    if wss {
        let s = Server::open(dir.path(), "127.0.0.1:0".parse()?)?;
        first_token = s.owner_token.clone();
        s.shutdown().await;
        drop(s);
        Server::set_text_transport(dir.path(), TextTransport::Wss)?;
    }
    let (s, task) = start(dir.path(), "127.0.0.1:0").await?;
    let (mut a, mut b) = if wss {
        let addr = format!("wss://{}", s.local_addr()?);
        let mut a = Client::connect(&addr, &s.fingerprint, &Identity::generate()?).await?;
        a.cmd(Command::ClaimOwner {
            token: first_token.unwrap(),
        })
        .await?;
        let mut b = Client::connect(&addr, &s.fingerprint, &Identity::generate()?).await?;
        seed_text(&mut a).await?;
        a.cmd(text(3)).await?;
        b.cmd(text(3)).await?;
        (a, b)
    } else {
        pair(&s, &Identity::generate()?, &Identity::generate()?).await?
    };
    let mut p = Policy {
        enabled: true,
        documents: true,
        lan: true,
        public: true,
        relay: true,
        ..Default::default()
    };
    a.policy(&mut p).await?;
    let FileEvent::Status { policy, .. } = b
        .event(
            |event| matches!(event, FileEvent::Status {policy,..} if policy.revision == p.revision),
        )
        .await?
    else {
        unreachable!()
    };
    assert!(!policy.public && !policy.lan && policy.relay);
    let source = dir.path().join("source.bin");
    let data = vec![0x2a; CHUNK + 1];
    std::fs::write(&source, &data)?;
    let direct = describe(&source, Target::Room(3), Route::Direct, "".into()).await?;
    let error = a.cmd(FileRequest::Publish(direct)).await.unwrap_err();
    assert!(error.to_string().contains("直连已关闭"));
    let f = describe(&source, Target::User(b.id.clone()), Route::Relay, "".into()).await?;
    let r = a.control.publish(f.clone(), source)?;
    a.result(r).await?;
    let card = b.card(f.id).await?;
    let target = dir.path().join("download.bin");
    let r = b.control.receive(&card, target.clone())?;
    b.result(r).await?;
    let FileEvent::Start(grant) = b.event(|e| matches!(e, FileEvent::Start(_))).await? else {
        unreachable!()
    };
    assert!(grant.quic_only != wss && grant.peer.is_none());
    b.finish(f.id).await?;
    assert_eq!(std::fs::read(target)?, data);
    s.shutdown().await;
    task.await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn occupied_tcp_port_keeps_voice_and_file_service_available() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let occupied = loop {
        let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        if UdpSocket::bind(tcp.local_addr()?).await.is_ok() {
            break tcp;
        }
    };
    let (s, server) = start(
        &dir.path().join("server"),
        &occupied.local_addr()?.to_string(),
    )
    .await?;
    assert!(!s.file_tcp_enabled());
    let (mut a, mut b) = pair(&s, &Identity::generate()?, &Identity::generate()?).await?;
    a.cmd(Command::Join {
        channel: DEFAULT_VOICE,
    })
    .await?;
    let mut p = Policy {
        enabled: true,
        documents: true,
        store: true,
        downloads: true,
        ..Default::default()
    };
    a.policy(&mut p).await?;
    let source = dir.path().join("store.bin");
    let data = vec![0x42; CHUNK + 1];
    std::fs::write(&source, &data)?;
    let f = describe(&source, Target::Room(3), Route::Upload, "".into()).await?;
    let r = a.control.publish(f.clone(), source)?;
    a.result(r).await?;
    a.finish(f.id).await?;
    let target = dir.path().join("download.bin");
    let card = b.card(f.id).await?;
    let r = b.control.receive(&card, target.clone())?;
    b.result(r).await?;
    b.finish(f.id).await?;
    assert_eq!(std::fs::read(target)?, data);
    assert!(
        tokio::time::timeout(Duration::from_millis(50), occupied.accept())
            .await
            .is_err()
    );
    s.shutdown().await;
    server.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn udp_only_relay_keeps_voice_on_independent_connections() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (s, server) = start(&dir.path().join("server"), "127.0.0.1:0").await?;
    let ports = Arc::new(AtomicU64::new(0));
    let bytes: Arc<[AtomicU64; 4]> = Default::default();
    let address = udp_only(s.local_addr()?, ports.clone(), bytes.clone()).await?;
    let mut a = Client::connect(&address, &s.fingerprint, &Identity::generate()?).await?;
    let mut b = Client::connect(&address, &s.fingerprint, &Identity::generate()?).await?;
    a.cmd(Command::ClaimOwner {
        token: s.owner_token.clone().unwrap(),
    })
    .await?;
    for c in [&mut a, &mut b] {
        c.cmd(Command::Join {
            channel: DEFAULT_VOICE,
        })
        .await?;
    }
    let mut policy = Policy {
        enabled: true,
        relay: true,
        documents: true,
        ..Default::default()
    };
    a.policy(&mut policy).await?;
    assert_eq!(ports.load(Ordering::Relaxed), 2);
    let source = dir.path().join("relay.bin");
    let target = dir.path().join("received.bin");
    let data = vec![0x54; 3 * CHUNK + 1];
    std::fs::write(&source, &data)?;
    let f = describe(&source, Target::User(b.id.clone()), Route::Relay, "".into()).await?;
    let r = a.control.publish(f.clone(), source)?;
    a.result(r).await?;
    let c = b.card(f.id).await?;
    let r = b.control.receive(&c, target.clone())?;
    b.result(r).await?;
    tokio::time::timeout(Duration::from_secs(7), async {
        while ports.load(Ordering::Relaxed) < 4 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    assert_eq!(ports.load(Ordering::Relaxed), 4);
    let mut a_rx = a.link.take_incoming_audio().unwrap();
    let mut b_rx = b.link.take_incoming_audio().unwrap();
    // Obtain their current epochs from an independent talker.
    let (peer, state) = Peer::connect_with_session(
        &s.local_addr()?.to_string(),
        "voice",
        &Identity::generate()?,
        Some(&s.fingerprint),
        None,
        Some(DEFAULT_VOICE),
    )
    .await?;
    peer.connection.send_datagram(
        Voice {
            epoch: state.epoch,
            sequence: 0,
            speaker: 0,
            opus: vec![0; 70].into(),
        }
        .encode(),
    )?;
    let mut packet = tokio::time::timeout(Duration::from_secs(2), a_rx.recv())
        .await?
        .unwrap();
    packet.speaker = 0;
    let mut other = tokio::time::timeout(Duration::from_secs(2), b_rx.recv())
        .await?
        .unwrap();
    other.speaker = 0;
    let mut sent = Vec::new();
    let mut received = Vec::new();
    let mut tick = tokio::time::interval(Duration::from_millis(20));
    // Both clients talk continuously, independently of delivery time.
    tokio::time::timeout(Duration::from_secs(6), async {
        while received.len() < 200 {
            tokio::select! {
                _ = tick.tick(), if sent.len() < 100 => {
                    sent.push(Instant::now());
                    packet.sequence = sent.len() as u32;
                    other.sequence = packet.sequence;
                    a.link.outgoing_audio.send(packet.clone()).await?;
                    b.link.outgoing_audio.send(other.clone()).await?;
                }
                Some(v) = a_rx.recv() => received.push((0, v.sequence, Instant::now())),
                Some(v) = b_rx.recv() => received.push((1, v.sequence, Instant::now())),
            }
        }
        Ok::<(), anyhow::Error>(())
    })
    .await??;
    let mut seen = std::collections::HashSet::new();
    let mut latencies = Vec::new();
    for (id, seq, at) in received {
        assert!(seen.insert((id, seq)));
        latencies.push(at.duration_since(sent[seq as usize - 1]));
    }
    latencies.sort_unstable();
    eprintln!(
        "3 Mbps, 200/200 voice packets, p50 {:?}, p95 {:?}, max {:?}",
        latencies[99], latencies[189], latencies[199]
    );
    b.finish(f.id).await?;
    assert_eq!(std::fs::read(target)?, data);
    assert!(a.inspect().await?.day_out >= data.len() as u64);
    assert_eq!(ports.load(Ordering::Relaxed), 4);
    let totals = bytes.each_ref().map(|n| n.load(Ordering::Relaxed));
    eprintln!("UDP payload bytes [voice A, voice B, file 1, file 2] = {totals:?}");
    assert!(totals[..2].iter().all(|&n| n < data.len() as u64));
    assert!(totals[2..].iter().all(|&n| n >= data.len() as u64));
    s.shutdown().await;
    server.abort();
    Ok(())
}

#[derive(Clone)]
struct Line {
    next: Arc<Mutex<Instant>>,
    weak: bool,
    rx: Arc<AtomicU64>,
    tx: Arc<AtomicU64>,
    lost: Arc<AtomicU64>,
    tcp_in: Arc<AtomicU64>,
    tcp_out: Arc<AtomicU64>,
}
impl Line {
    fn new(weak: bool) -> Self {
        Self {
            next: Arc::new(Mutex::new(Instant::now())),
            weak,
            rx: Default::default(),
            tx: Default::default(),
            lost: Default::default(),
            tcp_in: Default::default(),
            tcp_out: Default::default(),
        }
    }
    async fn route(&self, server: SocketAddr) -> Result<String> {
        self.route_from(server, "127.0.0.1:0").await
    }
    async fn route_from(&self, server: SocketAddr, bind: &str) -> Result<String> {
        // OS-selected UDP ports may be reserved by TCP on Windows.
        let mut retries = 0;
        let (listener, socket) = loop {
            let listener = tokio::net::TcpListener::bind(bind).await?;
            match UdpSocket::bind(listener.local_addr()?).await {
                Ok(socket) => break (listener, Arc::new(socket)),
                Err(e)
                    if retries < 12
                        && matches!(
                            e.kind(),
                            std::io::ErrorKind::AddrInUse | std::io::ErrorKind::PermissionDenied
                        ) =>
                {
                    retries += 1
                }
                Err(e) => return Err(e.into()),
            }
        };
        let address = socket.local_addr()?.to_string();
        let tcp = self.clone();
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                let tcp = tcp.clone();
                tokio::spawn(async move {
                    use tokio::io::{AsyncReadExt, AsyncWriteExt};
                    let origin = tokio::net::TcpStream::connect(server).await?;
                    let (mut rx, mut tx) = client.into_split();
                    let (mut input, mut out) = origin.into_split();
                    let upload = async {
                        let n = tokio::io::copy(&mut rx, &mut out).await?;
                        tcp.tcp_in.fetch_add(n, Ordering::Relaxed);
                        out.shutdown().await
                    };
                    let download = async {
                        let mut buf = [0; 1400];
                        loop {
                            let n = input.read(&mut buf).await?;
                            if n == 0 {
                                return tx.shutdown().await;
                            }
                            let at = {
                                let mut next = tcp.next.lock().unwrap();
                                *next = Instant::now().max(*next)
                                    + Duration::from_secs_f64((n + 40) as f64 / 375000.);
                                *next
                            };
                            tokio::time::sleep_until(at.into()).await;
                            tx.write_all(&buf[..n]).await?;
                            tcp.tcp_out.fetch_add(n as u64, Ordering::Relaxed);
                        }
                    };
                    tokio::try_join!(upload, download)?;
                    Ok::<_, std::io::Error>(())
                });
            }
        });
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
                    // One shared simulated 3 Mbps egress for all TCP and UDP clients.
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
    assert!(line.tcp_in.load(Ordering::Relaxed) >= data.len() as u64);
    assert!(line.tcp_out.load(Ordering::Relaxed) >= data.len() as u64);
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
    assert!(peers.iter().all(|(_, s)| s.room == Some(DEFAULT_VOICE)));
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
    assert!(
        count > 0,
        "no voice packets reached any instrumented listener"
    );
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
        std::fs::create_dir(dir.path().join("server"))?;
        std::fs::write(
            dir.path().join("server/server.json"),
            r#"{"security":{"egress_kbps":3000}}"#,
        )?;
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
        a.cmd(Command::Join {
            channel: DEFAULT_VOICE,
        })
        .await?;
        b.cmd(Command::Join {
            channel: DEFAULT_VOICE,
        })
        .await?;
        let mut peers = vec![];
        for _ in 2..n {
            peers.push(
                Peer::connect_with_session(
                    &line.route(s.local_addr()?).await?,
                    "test",
                    &Identity::generate()?,
                    Some(&s.fingerprint),
                    None,
                    Some(DEFAULT_VOICE),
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
            if mode == "overload" {
                // A sustained 400-byte frame exceeds the default 28 kbps sender
                // budget. Exercise that gate separately before loading the link.
                let limited = voices(&peers, 400, 2).await?;
                assert!(
                    limited.0 < 130 * (n - 3),
                    "sustained excess input was not limited"
                );
                println!("n={n} per-speaker limit: {} delivered", limited.0);
                // 400 bytes / 20ms is within the VBR envelope for 128 kbps.
                a.cmd(Command::SaveChannel {
                    channel: Some(DEFAULT_VOICE),
                    parent: None,
                    name: "Voice".into(),
                    topic: String::new(),
                    capacity: 0,
                    access: Access::default(),
                    lifetime: None,
                    description: None,
                    category: None,
                    text_only: None,
                    voice_kbps: Some(128),
                    password: None,
                })
                .await?;
            }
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
#[ignore = "simulates a direct TCP source IP differing from the authorized peer"]
async fn blocked_direct() -> Result<()> {
    let line = Line::new(false);
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("server");
    let (s, task) = start(&root, "127.0.0.1:0").await?;
    let mut a = Client::new(&s, &Identity::generate()?).await?;
    a.cmd(Command::ClaimOwner {
        token: s.owner_token.clone().unwrap(),
    })
    .await?;
    // The peer is announced from .2 but opens the TCP connection from .1.
    let mut b = Client::connect(
        &line.route_from(s.local_addr()?, "127.0.0.2:0").await?,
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
        // The direct TCP transfer bypasses the server proxy.
        let (mut a, mut b) = pair(&s, &Identity::generate()?, &Identity::generate()?).await?;
        a.cmd(Command::Join {
            channel: DEFAULT_VOICE,
        })
        .await?;
        b.cmd(Command::Join {
            channel: DEFAULT_VOICE,
        })
        .await?;
        let mut peers = vec![];
        for _ in 2..n {
            peers.push(
                Peer::connect_with_session(
                    &line.route(s.local_addr()?).await?,
                    "listener",
                    &Identity::generate()?,
                    Some(&s.fingerprint),
                    None,
                    Some(DEFAULT_VOICE),
                )
                .await?,
            );
        }
        // Measure the join burst separately. At 24 peers the initial
        // snapshots alone can fill the proxy queue before any file is sent.
        let before = line.lost.load(Ordering::Relaxed);
        let cold = voices(&peers, 70, 2).await?;
        let after_join = line.lost.load(Ordering::Relaxed);
        let baseline = voices(&peers, 70, 2).await?;
        let after_baseline = line.lost.load(Ordering::Relaxed);
        println!(
            "n={n} no file: after join {cold:?}, steady {baseline:?}, proxy drops {} / {}",
            after_join - before,
            after_baseline - after_join
        );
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
            "n={n} direct {size} bytes in {:?}, voice (instrumented delivery, mean RTT ms, cumulative QUIC loss, window ms) {data:?}, control {delay:?}, server file bytes 0, proxy drops {}",
            start.elapsed(),
            line.lost.load(Ordering::Relaxed) - after_baseline
        );
        s.shutdown().await;
        task.abort();
    }
    Ok(())
}
