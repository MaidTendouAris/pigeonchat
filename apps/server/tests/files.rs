use anyhow::{Context, Result, bail};
use pigeon_client::{
    Identity, Link, LinkEvent, SessionOptions,
    transfer::{Transfers, describe},
};
use pigeon_protocol::{files::*, *};
use pigeon_server::Server;
use std::{net::SocketAddr, path::Path, sync::Arc, time::Duration};
use uuid::Uuid;

struct Client {
    link: Link,
    control: Transfers,
    id: String,
    backlog: Vec<FileEvent>,
    progress: Vec<pigeon_client::transfer::Progress>,
}
async fn start(dir: &Path, addr: &str) -> Result<(Arc<Server>, tokio::task::JoinHandle<()>)> {
    let server = Arc::new(Server::open(dir, addr.parse::<SocketAddr>()?)?);
    let s = server.clone();
    Ok((server, tokio::spawn(async move { s.serve().await })))
}
impl Client {
    async fn new(s: &Server, key: &Identity) -> Result<Self> {
        Self::connect(&s.local_addr()?.to_string(), &s.fingerprint, key).await
    }
    async fn connect(addr: &str, pin: &str, key: &Identity) -> Result<Self> {
        let id = key.fingerprint();
        let mut link = Link::start(
            &tokio::runtime::Handle::current(),
            addr.to_string(),
            id[..8].into(),
            key.clone(),
            Some(pin.into()),
            false,
            SessionOptions::default(),
        );
        let control = tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                match link.events.recv().await.context("offline")? {
                    LinkEvent::Files(control) => return Ok::<_, anyhow::Error>(control),
                    LinkEvent::Closed(e) => bail!(e),
                    _ => {}
                }
            }
        })
        .await??;
        let mut c = Self {
            link,
            id,
            control,
            backlog: vec![],
            progress: vec![],
        };
        c.event(|e| matches!(e, FileEvent::Status { .. })).await?;
        Ok(c)
    }
    async fn read(&mut self) -> Result<Option<(Uuid, Option<String>)>> {
        match self.link.events.recv().await.context("closed")? {
            LinkEvent::Control(ServerFrame::Files { event }) => self.backlog.push(*event),
            LinkEvent::Control(ServerFrame::Result { id, error }) => return Ok(Some((id, error))),
            LinkEvent::Progress(p) => {
                if let Some(e) = &p.error {
                    eprintln!("client error {e}");
                }
                self.progress.push(p);
            }
            LinkEvent::Closed(e) => bail!(e),
            _ => {}
        }
        Ok(None)
    }
    // Cancel only after data has actually crossed the file connection.
    // Fixed sleeps could expire before the TLS handshake on a busy runner.
    async fn wait_partial(&mut self, ticket: Uuid, size: u64) -> Result<()> {
        tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                if let Some(p) = self
                    .progress
                    .iter()
                    .find(|p| p.ticket == ticket && p.bytes > 0)
                {
                    anyhow::ensure!(
                        p.bytes < size,
                        "transfer did not report an intermediate offset"
                    );
                    return Ok(());
                }
                self.read().await?;
            }
        })
        .await
        .context("waiting for resumable file progress")?
    }
    async fn event(&mut self, test: impl Fn(&FileEvent) -> bool) -> Result<FileEvent> {
        tokio::time::timeout(
            Duration::from_secs(if std::env::var_os("PIGEON_LONG").is_some() {
                400
            } else {
                20
            }),
            async {
                loop {
                    if let Some(i) = self.backlog.iter().position(&test) {
                        return Ok(self.backlog.remove(i));
                    }
                    self.read().await?;
                }
            },
        )
        .await
        .context("waiting for file event")?
    }
    async fn result(&mut self, id: Uuid) -> Result<()> {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some((r, error)) = self.read().await?
                    && r == id
                {
                    if let Some(e) = error {
                        bail!(e)
                    }
                    return Ok(());
                }
            }
        })
        .await?
    }
    async fn cmd(&mut self, op: impl Into<Command>) -> Result<()> {
        let id = Uuid::new_v4();
        assert!(self.link.request(id, op.into()));
        self.result(id).await
    }
    async fn policy(&mut self, policy: &mut Policy) -> Result<()> {
        self.cmd(FileRequest::Configure {
            policy: Box::new(policy.clone()),
            finish_existing: false,
        })
        .await?;
        policy.revision += 1;
        Ok(())
    }
    async fn card(&mut self, file: Uuid) -> Result<Card> {
        let e = self
            .event(|e| matches!(e,FileEvent::Published(c) if c.file.id==file))
            .await?;
        let FileEvent::Published(c) = e else {
            unreachable!()
        };
        Ok(c)
    }
    async fn finish(&mut self, file: Uuid) -> Result<()> {
        if let FileEvent::State {
            text,
            success: false,
            ..
        } = self
            .event(|e| matches!(e,FileEvent::State{id,ended:true,..} if *id==file))
            .await
            .expect("terminal event required")
        {
            bail!("{text}")
        }
        Ok(())
    }
    async fn inspect(&mut self) -> Result<Activity> {
        self.backlog
            .retain(|x| !matches!(x, FileEvent::Status { .. }));
        self.cmd(FileRequest::Inspect).await?;
        let FileEvent::Status {
            activity: Some(a), ..
        } = self
            .event(|e| matches!(e, FileEvent::Status { .. }))
            .await?
        else {
            bail!("no activity")
        };
        Ok(*a)
    }
}
fn text(channel: i64) -> Command {
    Command::History {
        channel,
        before: None,
    }
}
async fn seed_text(a: &mut Client) -> Result<()> {
    a.cmd(Command::ConfigureChat {
        policy: ChatPolicy {
            voice: true,
            text: true,
            direct: true,
            burst: 30,
            ..Default::default()
        },
    })
    .await?;
    for name in ["Text", "Archive"] {
        a.cmd(Command::SaveChannel {
            password: None,
            channel: None,
            parent: None,
            name: name.into(),
            topic: String::new(),
            capacity: 0,
            access: Default::default(),
            lifetime: None,
            description: None,
            category: None,
            text_only: Some(true),
            voice_kbps: None,
        })
        .await?;
    }
    Ok(())
}
async fn pair(s: &Server, k1: &Identity, k2: &Identity) -> Result<(Client, Client)> {
    let mut a = Client::new(s, k1).await?;
    if let Some(token) = &s.owner_token {
        a.cmd(Command::ClaimOwner {
            token: token.clone(),
        })
        .await?;
    }
    let mut b = Client::new(s, k2).await?;
    if s.owner_token.is_some() {
        seed_text(&mut a).await?;
    }
    a.cmd(text(3)).await?;
    b.cmd(text(3)).await?;
    Ok((a, b))
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn policy_direct_relay_and_disable() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("server");
    let (s, server) = start(&root, "127.0.0.1:0").await?;
    let (mut a, mut b) = pair(&s, &Identity::generate()?, &Identity::generate()?).await?;
    let mut p = Policy {
        enabled: true,
        documents: true,
        ..Default::default()
    };
    assert!(b.policy(&mut p).await.is_err());
    assert!(
        b.cmd(FileRequest::List {
            inbox: true,
            before: None
        })
        .await
        .is_err()
    );
    a.policy(&mut p).await?;
    assert!(a.policy(&mut Policy::default()).await.is_err());
    let src = dir.path().join("发送.bin");
    for (route, n) in [
        (Route::Direct, 0),
        (Route::Direct, 1),
        (Route::Direct, CHUNK + 1),
        (Route::Relay, CHUNK * 2 + 1),
    ] {
        let data = (0..n).map(|i| (i % 251) as u8).collect::<Vec<_>>();
        std::fs::write(&src, &data)?;
        let f = describe(&src, Target::User(b.id.clone()), route, "测试".into()).await?;
        if route == Route::Relay {
            assert!(a.cmd(FileRequest::Publish(f.clone())).await.is_err());
            p.relay = true;
            a.policy(&mut p).await?;
        }
        let begin = std::time::Instant::now();
        let id = a.control.publish(f.clone(), src.clone())?;
        a.result(id).await?;
        let card = b.card(f.id).await?;
        assert!(a.inspect().await?.tasks.is_empty());
        let dest = dir.path().join(format!("saved-{n}"));
        let id = b.control.receive(&card, dest.clone())?;
        b.result(id).await?;
        let (x, y) = tokio::join!(a.finish(f.id), b.finish(f.id));
        x?;
        y?;
        assert_eq!(std::fs::read(dest)?, data);
        let activity = a.inspect().await?;
        println!(
            "{route:?} {n} bytes {:?}, server charged {} / {}",
            begin.elapsed(),
            activity.day_in,
            activity.day_out
        );
        if route == Route::Direct {
            assert_eq!((activity.day_in, activity.day_out), (0, 0));
        } else {
            assert_eq!(activity.day_out, n as u64);
            assert!(begin.elapsed().as_millis() > 1800);
        }
        assert!(!root.join("attachments").exists());
    }
    p.enabled = false;
    a.policy(&mut p).await?;
    assert!(
        a.cmd(FileRequest::List {
            inbox: false,
            before: None
        })
        .await
        .is_err()
    );
    b.cmd(Command::Join {
        channel: DEFAULT_VOICE,
    })
    .await?;
    b.cmd(Command::Say {
        channel: DEFAULT_VOICE,
        text: "voice & chat still online".into(),
        reply_to: None,
    })
    .await?;
    s.shutdown().await;
    server.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn retain_resume_restart_and_full_backup() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("data");
    let (s, server) = start(&root, "127.0.0.1:0").await?;
    let ka = Identity::generate()?;
    let kb = Identity::generate()?;
    let (mut a, mut b) = pair(&s, &ka, &kb).await?;
    let mut p = Policy {
        enabled: true,
        documents: true,
        store: true,
        downloads: true,
        ..Default::default()
    };
    a.policy(&mut p).await?;
    let src = dir.path().join("边界.dat");
    let data = vec![43u8; CHUNK + 3];
    std::fs::write(&src, &data)?;
    let f = describe(&src, Target::Room(3), Route::Upload, "早期附件".into()).await?;
    let id = a.control.publish(f.clone(), src.clone())?;
    a.result(id).await?;
    let FileEvent::Start(g) = a.event(|e| matches!(e, FileEvent::Start(_))).await? else {
        unreachable!()
    };
    a.wait_partial(g.ticket, f.size).await?;
    a.cmd(FileRequest::Cancel { ticket: g.ticket }).await?;
    assert!(a.finish(f.id).await.is_err());
    assert_eq!(a.inspect().await?.reserved, data.len() as u64);
    let id = a.control.publish(f.clone(), src)?;
    a.result(id).await?;
    a.finish(f.id).await?;
    assert!(
        a.progress
            .iter()
            .any(|x| x.ticket != g.ticket && x.bytes > 0 && x.speed == 0)
    );
    a.cmd(FileRequest::Publish(f.clone())).await?;
    assert_eq!(a.inspect().await?.count, 1);
    let card = b.card(f.id).await?;
    let dest = dir.path().join("restored.dat");
    let id = b.control.receive(&card, dest.clone())?;
    b.result(id).await?;
    let FileEvent::Start(g) = b.event(|e| matches!(e, FileEvent::Start(_))).await? else {
        unreachable!()
    };
    b.wait_partial(g.ticket, f.size).await?;
    b.cmd(FileRequest::Cancel { ticket: g.ticket }).await?;
    assert!(!dest.exists());
    drop(b);
    for i in 0..HISTORY_PAGE + 2 {
        a.cmd(Command::Say {
            channel: 3,
            text: format!("later {i}"),
            reply_to: None,
        })
        .await?;
        if i == 24 {
            tokio::time::sleep(Duration::from_secs(1)).await
        }
    }
    drop(a);
    s.shutdown().await;
    server.abort();
    let _ = server.await;
    drop(s);
    let backup = dir.path().join("backup");
    Server::backup_full(&root, &backup)?;
    let (s, server) = start(&backup, "127.0.0.1:0").await?;
    // A cleanup pass before the first login must see every permanent room.
    tokio::time::sleep(Duration::from_millis(2550)).await;
    let mut b = Client::new(&s, &kb).await?;
    b.cmd(text(3)).await?;
    b.cmd(FileRequest::List {
        inbox: false,
        before: None,
    })
    .await?;
    let FileEvent::Page { cards, .. } = b.event(|e| matches!(e, FileEvent::Page { .. })).await?
    else {
        unreachable!()
    };
    assert_eq!(cards.len(), 1);
    let id = b.control.receive(&cards[0], dest.clone())?;
    b.result(id).await?;
    b.finish(f.id).await?;
    assert!(b.progress.first().is_some_and(|x| x.bytes > 0));
    assert_eq!(std::fs::read(dest)?, data);
    s.shutdown().await;
    server.abort();
    Ok(())
}

#[cfg(windows)]
fn process_sample() -> (usize, u64, u64) {
    use windows_sys::Win32::System::{ProcessStatus::*, Threading::*};
    // SAFETY: the pseudo handle stays valid for this process. The OS fills
    // fixed-size output records on success.
    unsafe {
        let h = GetCurrentProcess();
        let mut mem = PROCESS_MEMORY_COUNTERS::default();
        let mut io = IO_COUNTERS::default();
        let mut start = Default::default();
        let mut end = Default::default();
        let mut kernel = Default::default();
        let mut user = Default::default();
        assert_ne!(
            GetProcessMemoryInfo(h, &mut mem, std::mem::size_of_val(&mem) as u32),
            0
        );
        assert_ne!(GetProcessIoCounters(h, &mut io), 0);
        assert_ne!(
            GetProcessTimes(h, &mut start, &mut end, &mut kernel, &mut user),
            0
        );
        let ms = |f: windows_sys::Win32::Foundation::FILETIME| {
            ((u64::from(f.dwHighDateTime) << 32) + u64::from(f.dwLowDateTime)) / 10000
        };
        (
            mem.PeakWorkingSetSize,
            io.WriteTransferCount,
            ms(kernel) + ms(user),
        )
    }
}
#[cfg(not(windows))]
fn process_sample() -> (usize, u64, u64) {
    (0, 0, 0)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "helper for isolated processes"]
async fn file_subprocess() -> Result<()> {
    let Ok(mode) = std::env::var("PIGEON_FILE_TEST_ROLE") else {
        return Ok(());
    };
    let dir = std::env::current_dir()?;
    let mut c = Client::connect(
        &std::env::var("PIGEON_ADDR")?,
        &std::env::var("PIGEON_PIN")?,
        &Identity::generate()?,
    )
    .await?;
    let routes = if std::env::var_os("PIGEON_LONG").is_some() {
        vec![(Route::Direct, 2 * MIB), (Route::Relay, 129 * MIB)]
    } else {
        vec![(Route::Direct, MIB)]
    };
    if mode == "send" {
        c.cmd(Command::ClaimOwner {
            token: std::env::var("PIGEON_TOKEN")?,
        })
        .await?;
        let mut p = Policy {
            enabled: true,
            documents: true,
            relay: true,
            relay_mib: 150,
            uplink_kbps: 100000,
            out_kbps: 30000,
            in_kbps: 30000,
            user_up_kbps: 30000,
            user_down_kbps: 30000,
            direct_kbps: 30000,
            direct_total_kbps: 30000,
            ..Default::default()
        };
        c.policy(&mut p).await?;
        let target = std::fs::read_to_string(dir.join("receiver"))?;
        for (route, len) in routes {
            let src = dir.join("input.bin");
            let mut file = std::fs::File::create(&src)?;
            let block = b"unique-body-72abc8128c0b4fb1".repeat(4096);
            let mut left = len;
            while left > 0 {
                let n = left.min(block.len() as u64);
                std::io::Write::write_all(&mut file, &block[..n as usize])?;
                left -= n;
            }
            drop(file);
            let f = describe(&src, Target::User(target.clone()), route, "".into()).await?;
            let r = c.control.publish(f.clone(), src)?;
            c.result(r).await?;
            c.finish(f.id).await?;
            let a = c.inspect().await?;
            if route == Route::Direct {
                assert_eq!(a.day_out, 0);
                println!(
                    "all server QUIC session UDP bytes {} in, {} out",
                    a.session_rx, a.session_tx
                );
                assert!(
                    a.session_rx < len / 2 && a.session_tx < len / 2,
                    "server traffic incompatible with direct path"
                );
            } else {
                assert_eq!(a.day_out, len);
            }
            println!(
                "independent clients {route:?} {len} server ingress {} egress {}",
                a.day_in, a.day_out
            );
        }
    } else {
        std::fs::write(dir.join("receiver"), &c.id)?;
        for (route, len) in routes {
            let FileEvent::Published(card) =
                c.event(|e| matches!(e, FileEvent::Published(_))).await?
            else {
                unreachable!()
            };
            assert_eq!(card.file.route, route);
            let dest = dir.join(format!("{route:?}.bin"));
            let id = c.control.receive(&card, dest.clone())?;
            c.result(id).await?;
            c.finish(card.file.id).await?;
            assert_eq!(std::fs::metadata(&dest)?.len(), len);
            assert_eq!(
                describe(&dest, Target::Room(3), Route::Direct, "".into())
                    .await?
                    .sha256,
                card.file.sha256
            );
        }
    }
    Ok(())
}
async fn isolated(long: bool) -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("server");
    let (s, server) = start(&root, "127.0.0.1:0").await?;
    let launch = |mode: &str| -> Result<_> {
        let mut cmd = std::process::Command::new(std::env::current_exe()?);
        cmd.current_dir(dir.path())
            .args(["--ignored", "--exact", "file_subprocess", "--nocapture"])
            .env("PIGEON_FILE_TEST_ROLE", mode)
            .env("PIGEON_ADDR", s.local_addr()?.to_string())
            .env("PIGEON_PIN", &s.fingerprint);
        if mode == "send" {
            cmd.env("PIGEON_TOKEN", s.owner_token.as_ref().unwrap());
        }
        if long {
            cmd.env("PIGEON_LONG", "1");
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        Ok(cmd.spawn()?)
    };
    let mut rx = launch("recv")?;
    let start = std::time::Instant::now();
    while !dir.path().join("receiver").exists() {
        assert!(rx.try_wait()?.is_none() && start.elapsed().as_secs() < 12);
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    let base = process_sample();
    let mut tx = launch("send")?;
    let mut peak = 0;
    let mut scans = 0;
    loop {
        let done = tx.try_wait()?.is_some() && rx.try_wait()?.is_some();
        let mut bytes = 0;
        for entry in std::fs::read_dir(&root)? {
            let entry = entry?;
            assert!(entry.file_type()?.is_file());
            assert!(matches!(
                entry.file_name().to_str().unwrap(),
                "community.sqlite3"
                    | "community.sqlite3-shm"
                    | "community.sqlite3-wal"
                    | "tls.json"
                    | "server.json"
                    | "server.lock"
                    | "update.lock"
            ));
            bytes += entry.metadata()?.len();
        }
        peak = peak.max(bytes);
        scans += 1;
        if done {
            break;
        }
        assert!(start.elapsed().as_secs() < 420);
        tokio::time::sleep(Duration::from_millis(60)).await;
    }
    assert!(tx.wait()?.success() && rx.wait()?.success());
    let end = process_sample();
    println!(
        "wall {:?}, samples {scans}, peak server dir {peak}, process (peak working set, IO write count in bytes incl network, CPU ms) {base:?} -> {end:?}",
        start.elapsed()
    );
    // SQLite uses mandatory byte-range locks in the WAL index on Windows.
    // Examine the live WAL and an online snapshot before closing it.
    let snap = dir.path().join("live.db");
    pigeon_server::Store::backup(&root.join("community.sqlite3"), &snap)?;
    for path in [snap, root.join("community.sqlite3-wal")] {
        let bytes = std::fs::read(path)?;
        assert!(!bytes.windows(11).any(|b| b == b"unique-body"));
    }
    s.shutdown().await;
    server.abort();
    let _ = server.await;
    drop(s);
    tokio::time::sleep(Duration::from_millis(400)).await;
    for entry in std::fs::read_dir(&root)? {
        let bytes = std::fs::read(entry?.path())?;
        assert!(!bytes.windows(11).any(|b| b == b"unique-body"));
    }
    assert!(peak < 8 * MIB);
    Ok(())
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "separate processes, ~3 minutes"]
async fn isolated_long_relay() -> Result<()> {
    isolated(true).await
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn isolated_direct() -> Result<()> {
    isolated(false).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn offline_scope_quota_revoke_and_reconnect() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("data");
    let ka = Identity::generate()?;
    let kb = Identity::generate()?;
    let (s, server) = start(&root, "127.0.0.1:0").await?;
    let (mut a, b) = pair(&s, &ka, &kb).await?;
    let mut p = Policy {
        enabled: true,
        documents: true,
        store: true,
        downloads: true,
        offline: true,
        free_mib: 1,
        user_count: 1,
        ..Default::default()
    };
    a.policy(&mut p).await?;
    let src = dir.path().join("private.dat");
    std::fs::write(&src, [7; 4096])?;
    let f = describe(
        &src,
        Target::User(b.id.clone()),
        Route::Upload,
        "只给收件人".into(),
    )
    .await?;
    a.cmd(Command::Whisper {
        member: b.id.clone(),
        text: "ordinary_does_not_persist".into(),
    })
    .await?;
    drop(b);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let id = a.control.publish(f.clone(), src.clone())?;
    a.result(id).await?;
    let mut extra = f.clone();
    extra.id = Uuid::new_v4();
    assert!(a.cmd(FileRequest::Publish(extra)).await.is_err());
    a.finish(f.id).await?;
    let mut eve = Client::new(&s, &Identity::generate()?).await?;
    assert!(
        eve.cmd(FileRequest::Accept {
            id: f.id,
            route: Route::Download
        })
        .await
        .is_err()
    );
    eve.cmd(FileRequest::List {
        inbox: true,
        before: None,
    })
    .await?;
    eve.event(|e| matches!(e,FileEvent::Page{cards,..}if cards.is_empty()))
        .await?;
    let mut b = Client::new(&s, &kb).await?;
    b.cmd(text(3)).await?;
    b.cmd(FileRequest::List {
        inbox: true,
        before: None,
    })
    .await?;
    let FileEvent::Page { cards, .. } = b.event(|e| matches!(e, FileEvent::Page { .. })).await?
    else {
        unreachable!()
    };
    assert_eq!(cards.len(), 1);
    let dest = dir.path().join("receive.bin");
    std::fs::write(&dest, b"existing")?;
    let id = b.control.receive(&cards[0], dest.clone())?;
    b.result(id).await?;
    assert!(b.finish(f.id).await.is_err());
    assert_eq!(std::fs::read(dest)?, b"existing");
    let path = dir.path().join("copy.bin");
    let id = b.control.receive(&cards[0], path.clone())?;
    b.result(id).await?;
    b.finish(f.id).await?;
    assert_eq!(std::fs::read(path)?, vec![7; 4096]);
    b.cmd(FileRequest::Reject { id: f.id }).await?;
    assert_eq!(a.inspect().await?.count, 0);
    assert!(
        b.cmd(FileRequest::Accept {
            id: f.id,
            route: Route::Download
        })
        .await
        .is_err()
    );
    let db = rusqlite::Connection::open(root.join("community.sqlite3"))?;
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM messages WHERE text='ordinary_does_not_persist'",
            [],
            |r| r.get::<_, u32>(0)
        )?,
        0
    );
    s.shutdown().await;
    server.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn policy_live_pause_cancel_and_permissions() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("data");
    let (s, server) = start(&root, "127.0.0.1:0").await?;
    let (mut a, mut b) = pair(&s, &Identity::generate()?, &Identity::generate()?).await?;
    let mut p = Policy {
        enabled: true,
        documents: true,
        relay: true,
        store: true,
        downloads: true,
        ..Default::default()
    };
    a.policy(&mut p).await?;
    let src = dir.path().join("payload.dat");
    std::fs::write(&src, vec![77; 128 * 1024])?;
    let mut f = describe(&src, Target::Room(3), Route::Direct, "".into()).await?;
    assert!(b.cmd(FileRequest::Publish(f.clone())).await.is_err());
    let mut invalid = f.clone();
    invalid.size = mib(8) + 1;
    assert!(a.cmd(FileRequest::Publish(invalid.clone())).await.is_err());
    invalid.route = Route::Upload;
    assert!(a.cmd(FileRequest::Publish(invalid)).await.is_err());
    let id = a.control.publish(f.clone(), src.clone())?;
    a.result(id).await?;
    b.cmd(text(4)).await?;
    assert!(
        b.cmd(FileRequest::Accept {
            id: f.id,
            route: Route::Direct
        })
        .await
        .is_err()
    );
    b.cmd(text(3)).await?;
    let card = b.card(f.id).await?;
    assert!(
        b.cmd(FileRequest::Accept {
            id: f.id,
            route: Route::Relay
        })
        .await
        .is_err()
    );
    let target = dir.path().join("incoming");
    let id = b.control.receive(&card, target.clone())?;
    b.result(id).await?;
    let FileEvent::Start(g) = b.event(|e| matches!(e, FileEvent::Start(_))).await? else {
        unreachable!()
    };
    b.cmd(text(4)).await?;
    assert!(b.finish(f.id).await.is_err());
    assert!(!target.exists());
    assert!(
        b.cmd(FileRequest::Report {
            ticket: g.ticket,
            bytes: f.size,
            done: true
        })
        .await
        .is_err()
    );
    f.id = Uuid::new_v4();
    f.target = Target::User(b.id.clone());
    f.route = Route::Relay;
    let r = a.control.publish(f.clone(), src.clone())?;
    a.result(r).await?;
    let c = b.card(f.id).await?;
    let r = b.control.receive(&c, target.clone())?;
    b.result(r).await?;
    tokio::time::sleep(Duration::from_millis(410)).await;
    p.paused = true;
    a.policy(&mut p).await?;
    let usage = a.inspect().await?.day_out;
    assert!(usage > 0);
    tokio::time::sleep(Duration::from_millis(390)).await;
    assert_eq!(a.inspect().await?.day_out, usage);
    p.paused = false;
    p.out_kbps = 80;
    a.policy(&mut p).await?;
    tokio::time::sleep(Duration::from_millis(620)).await;
    let inc = a.inspect().await?.day_out - usage;
    assert!((3000..9000).contains(&inc), "{inc}");
    p.deny.push(Deny {
        member: Some(b.id.clone()),
        role: None,
        channel: None,
        rights: vec![Right::Receive],
    });
    a.policy(&mut p).await?;
    assert!(b.finish(f.id).await.is_err());
    assert!(
        b.cmd(FileRequest::Accept {
            id: f.id,
            route: Route::Relay
        })
        .await
        .is_err()
    );
    assert!(!target.exists());
    assert!(!root.join("attachments").exists());
    p.deny.clear();
    p.relay = false;
    a.policy(&mut p).await?;
    assert!(a.cmd(FileRequest::Publish(f.clone())).await.is_err());
    f.id = Uuid::new_v4();
    f.route = Route::Direct;
    let r = a.control.publish(f.clone(), src.clone())?;
    a.result(r).await?;
    b.cmd(FileRequest::Reject { id: f.id }).await?;
    assert!(
        b.cmd(FileRequest::Accept {
            id: f.id,
            route: Route::Direct
        })
        .await
        .is_err()
    );
    s.shutdown().await;
    server.abort();
    Ok(())
}

#[path = "files/network.rs"]
mod network;
#[path = "files/r2.rs"]
mod r2;

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn ipv6_direct_and_source_changes_never_publish_corrupt_data() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("server");
    let (s, task) = start(&root, "[::1]:0").await?;
    let (mut a, mut b) = pair(&s, &Identity::generate()?, &Identity::generate()?).await?;
    let mut p = Policy {
        enabled: true,
        documents: true,
        ..Default::default()
    };
    a.policy(&mut p).await?;
    let src = dir.path().join("source.dat");
    let dest = dir.path().join("dest.dat");
    let data = vec![52u8; CHUNK];
    std::fs::write(&src, &data)?;
    for change in [true, false] {
        let f = describe(&src, Target::User(b.id.clone()), Route::Direct, "".into()).await?;
        let id = a.control.publish(f.clone(), src.clone())?;
        a.result(id).await?;
        let card = b.card(f.id).await?;
        if change {
            std::fs::write(&src, vec![53u8; CHUNK])?;
        }
        let id = b.control.receive(&card, dest.clone())?;
        b.result(id).await?;
        let out = b.finish(f.id).await;
        if change {
            assert!(out.is_err() && !dest.exists());
            std::fs::write(&src, &data)?;
        } else {
            out?;
            assert_eq!(std::fs::read(&dest)?, data);
        }
        assert_eq!(a.inspect().await?.day_out, 0);
        assert!(!root.join("attachments").exists());
    }
    s.shutdown().await;
    task.abort();
    Ok(())
}
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn version_gate_and_minimal_hello_with_closed_streams() -> Result<()> {
    use ring::signature::KeyPair;
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    std::fs::write(
        root.join("server.json"),
        br#"{"name":"legacy","history_days":7}"#,
    )?;
    let (s, task) = start(root, "127.0.0.1:0").await?;
    let tls: serde_json::Value = serde_json::from_slice(&std::fs::read(root.join("tls.json"))?)?;
    let cert: Vec<u8> = serde_json::from_value(tls["certificate"].clone())?;
    let mut roots = rustls::RootCertStore::empty();
    roots.add(rustls::pki_types::CertificateDer::from(cert))?;
    let mut conf = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_protocol_versions(&[&rustls::version::TLS13])?
    .with_root_certificates(roots)
    .with_no_client_auth();
    conf.alpn_protocols = vec![ALPN.to_vec()];
    let mut ep = quinn::Endpoint::client("127.0.0.1:0".parse()?)?;
    ep.set_default_client_config(quinn::ClientConfig::new(Arc::new(
        quinn::crypto::rustls::QuicClientConfig::try_from(conf)?,
    )));
    for protocol in [VERSION - 1, VERSION + 1] {
        let hello =
            serde_json::json!({"type":"hello","version":protocol,"app_version":APP_VERSION});
        let rejected = ep.connect(s.local_addr()?, "pigeonchat.local")?.await?;
        let (mut out, _input) = rejected.open_bi().await?;
        send(&mut out, &hello).await?;
        let reason = tokio::time::timeout(Duration::from_secs(3), rejected.closed()).await?;
        let quinn::ConnectionError::ApplicationClosed(close) = reason else {
            bail!("missing rejection")
        };
        assert_eq!(close.error_code, 3u8.into());
        let message = String::from_utf8_lossy(&close.reason);
        assert!(message.contains(&format!("服务端需要协议 v{VERSION}")));
        assert!(message.contains(&format!("客户端使用协议 v{protocol}")));
    }
    // A minimal Hello, a future major release and a prerelease all use the same protocol.
    for hello in [
        serde_json::json!({"type":"hello","version":VERSION}),
        serde_json::json!({"type":"hello","version":VERSION,"app_version":"999.0.0"}),
        serde_json::json!({"type":"hello","version":VERSION,"app_version":"0.999.0-rc.1+dev"}),
    ] {
        let conn = ep.connect(s.local_addr()?, "pigeonchat.local")?.await?;
        let (mut out, mut input) = conn.open_bi().await?;
        send(&mut out, &hello).await?;
        let ServerFrame::Challenge { server, .. } = receive(&mut input).await? else {
            bail!("missing challenge")
        };
        assert_eq!(server, Some(ServerBuild::local()));
        conn.close(0u8.into(), b"done");
    }
    // Exercise authentication and basic channel operations across release series.
    let c = ep.connect(s.local_addr()?, "pigeonchat.local")?.await?;
    let (mut out, mut input) = c.open_bi().await?;
    send(
        &mut out,
        &serde_json::json!({"type":"hello","version":VERSION,"app_version":"0.5.1"}),
    )
    .await?;
    let ServerFrame::Challenge { nonce, server } = receive(&mut input).await? else {
        bail!("challenge")
    };
    assert_eq!(server, Some(ServerBuild::local()));
    assert!(
        tokio::time::timeout(Duration::from_millis(100), c.open_bi())
            .await
            .is_err()
    );
    let key = ring::signature::Ed25519KeyPair::from_seed_unchecked(&[17u8; 32]).unwrap();
    send(
        &mut out,
        &ClientFrame::Authenticate {
            public_key: key.public_key().as_ref().to_vec(),
            signature: key.sign(&auth_payload(&c, &nonce)?).as_ref().to_vec(),
            name: "Old".into(),
            invite: None,
            password: None,
            initial_channel: Some(DEFAULT_VOICE),
        },
    )
    .await?;
    let ServerFrame::Snapshot { state } = receive(&mut input).await? else {
        bail!("snapshot")
    };
    assert!(state.files.is_none());
    let mut a = Client::new(&s, &Identity::generate()?).await?;
    a.cmd(Command::ClaimOwner {
        token: s.owner_token.clone().unwrap(),
    })
    .await?;
    seed_text(&mut a).await?;
    let mut p = Policy {
        enabled: true,
        documents: true,
        ..Default::default()
    };
    a.policy(&mut p).await?;
    let id = Uuid::new_v4();
    send(
        &mut out,
        &ClientFrame::Request {
            id,
            command: Command::Say {
                channel: DEFAULT_VOICE,
                text: "legacy".into(),
                reply_to: None,
            },
        },
    )
    .await?;
    tokio::time::timeout(Duration::from_secs(4), async {
        loop {
            match receive(&mut input).await? {
                ServerFrame::Files { .. } => bail!("legacy received file event"),
                ServerFrame::Result { id: r, error: None } if id == r => break,
                _ => {}
            }
        }
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    assert!(
        tokio::time::timeout(Duration::from_millis(100), c.open_bi())
            .await
            .is_err()
    );
    s.shutdown().await;
    task.abort();
    Ok(())
}
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn storage_faults_are_isolated_and_missing_objects_marked() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("server");
    let ka = Identity::generate()?;
    let kb = Identity::generate()?;
    let (s, task) = start(&root, "127.0.0.1:0").await?;
    let (mut a, b) = pair(&s, &ka, &kb).await?;
    let mut p = Policy {
        enabled: true,
        documents: true,
        store: true,
        downloads: true,
        ..Default::default()
    };
    a.policy(&mut p).await?;
    let src = dir.path().join("src.txt");
    std::fs::write(&src, b"hello")?;
    let f = describe(&src, Target::Room(3), Route::Upload, "".into()).await?;
    let id = a.control.publish(f.clone(), src)?;
    a.result(id).await?;
    a.finish(f.id).await?;
    let snap = dir.path().join("copy");
    std::fs::create_dir(&snap)?;
    pigeon_server::Store::backup(
        &root.join("community.sqlite3"),
        &snap.join("community.sqlite3"),
    )?;
    drop((a, b));
    s.shutdown().await;
    task.abort();
    let _ = task.await;
    drop(s);
    let (s, task) = start(&snap, "127.0.0.1:0").await?;
    let mut b = Client::new(&s, &kb).await?;
    b.cmd(text(3)).await?;
    b.cmd(FileRequest::List {
        inbox: false,
        before: None,
    })
    .await?;
    let FileEvent::Page { cards, .. } = b.event(|e| matches!(e, FileEvent::Page { .. })).await?
    else {
        unreachable!()
    };
    assert!(cards[0].unavailable.is_some());
    assert!(
        b.cmd(FileRequest::Accept {
            id: f.id,
            route: Route::Download
        })
        .await
        .is_err()
    );
    s.shutdown().await;
    task.abort();
    let root = dir.path().join("broken");
    std::fs::create_dir(&root)?;
    std::fs::write(root.join("attachments"), b"wrong type")?;
    let (s, task) = start(&root, "127.0.0.1:0").await?;
    let (mut a, _) = pair(&s, &ka, &kb).await?;
    p.revision = 0;
    a.policy(&mut p).await?;
    assert!(a.cmd(FileRequest::Publish(f)).await.is_err());
    a.cmd(Command::Say {
        channel: 3,
        text: "still alive".into(),
        reply_to: None,
    })
    .await?;
    let db = rusqlite::Connection::open(root.join("community.sqlite3"))?;
    db.execute_batch("CREATE TRIGGER test_abort BEFORE INSERT ON meta WHEN NEW.key='files_v1' BEGIN SELECT RAISE(ABORT,'test failure'); END;")?;
    p.enabled = false;
    assert!(a.policy(&mut p).await.is_err());
    a.cmd(FileRequest::List {
        inbox: false,
        before: None,
    })
    .await?;
    s.shutdown().await;
    task.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn channel_deletion_ban_and_emergency_stop_revoke_active_and_queued() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("server");
    let (s, task) = start(&root, "127.0.0.1:0").await?;
    let ka = Identity::generate()?;
    let kb = Identity::generate()?;
    let (mut a, mut b) = pair(&s, &ka, &kb).await?;
    let mut c = Client::new(&s, &Identity::generate()?).await?;
    c.cmd(text(3)).await?;
    let mut p = Policy {
        enabled: true,
        documents: true,
        direct_kbps: 128,
        store: true,
        downloads: true,
        ..Default::default()
    };
    a.policy(&mut p).await?;
    a.cmd(text(4)).await?;
    b.cmd(text(4)).await?;
    let src = tmp.path().join("channel.dat");
    std::fs::write(&src, [55u8; 4096])?;
    let file = describe(&src, Target::Room(4), Route::Upload, "".into()).await?;
    let request = a.control.publish(file.clone(), src.clone())?;
    a.result(request).await?;
    a.finish(file.id).await?;
    let _ = b.card(file.id).await?;
    assert!(
        c.cmd(FileRequest::Accept {
            id: file.id,
            route: Route::Download
        })
        .await
        .is_err()
    );
    a.cmd(text(3)).await?;
    b.cmd(text(3)).await?;
    a.cmd(Command::DeleteChannel {
        channel: 4,
        recursive: true,
    })
    .await?;
    assert!(
        b.cmd(FileRequest::Accept {
            id: file.id,
            route: Route::Download
        })
        .await
        .is_err()
    );
    std::fs::write(&src, vec![152u8; MIB as usize])?;
    let file = describe(&src, Target::Room(3), Route::Direct, "".into()).await?;
    let request = a.control.publish(file.clone(), src.clone())?;
    a.result(request).await?;
    let card = b.card(file.id).await?;
    let b_path = tmp.path().join("b");
    let c_path = tmp.path().join("c");
    let request = b.control.receive(&card, b_path.clone())?;
    b.result(request).await?;
    b.event(|e| matches!(e, FileEvent::Start(_))).await?;
    let request = c.control.receive(&card, c_path.clone())?;
    c.result(request).await?;
    tokio::time::sleep(Duration::from_millis(175)).await;
    let status = a.inspect().await?;
    assert_eq!(status.tasks.len(), 2);
    assert_eq!(
        status
            .tasks
            .iter()
            .filter(|t| t.state.contains("排队"))
            .count(),
        1
    );
    p.enabled = false;
    a.policy(&mut p).await?;
    assert!(b.finish(file.id).await.is_err());
    assert!(c.finish(file.id).await.is_err());
    assert!(a.inspect().await?.tasks.is_empty());
    assert!(!b_path.exists() && !c_path.exists());
    p.enabled = true;
    a.policy(&mut p).await?;
    assert!(
        b.cmd(FileRequest::Accept {
            id: file.id,
            route: Route::Direct
        })
        .await
        .is_err()
    );
    let mut next = file;
    next.id = Uuid::new_v4();
    let request = a.control.publish(next.clone(), src)?;
    a.result(request).await?;
    let card = b.card(next.id).await?;
    let request = b.control.receive(&card, b_path.clone())?;
    b.result(request).await?;
    b.event(|e| matches!(e, FileEvent::Start(_))).await?;
    a.cmd(Command::Ban {
        member: b.id.clone(),
        reason: "测试".into(),
    })
    .await?;
    assert!(a.finish(next.id).await.is_err());
    assert!(!b_path.exists());
    assert!(
        pigeon_client::Peer::connect(&s.local_addr()?.to_string(), "b", &kb, Some(&s.fingerprint))
            .await
            .is_err()
    );
    tokio::time::sleep(Duration::from_millis(2200)).await;
    assert_eq!(a.inspect().await?.count, 0);
    s.shutdown().await;
    task.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn online_resume_after_both_sessions_and_server_restart() -> Result<()> {
    for route in [Route::Direct, Route::Relay] {
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("server");
        let ka = Identity::generate()?;
        let kb = Identity::generate()?;
        let src = dir.path().join("source.dat");
        let dest = dir.path().join("saved.dat");
        let payload = (0..96 * 1024).map(|n| (n % 227) as u8).collect::<Vec<_>>();
        std::fs::write(&src, &payload)?;
        let (s, task) = start(&root, "127.0.0.1:0").await?;
        let (mut a, mut b) = pair(&s, &ka, &kb).await?;
        a.policy(&mut Policy {
            enabled: true,
            documents: true,
            relay: true,
            direct_kbps: 256,
            ..Default::default()
        })
        .await?;
        let mut f = describe(&src, Target::User(b.id.clone()), route, String::new()).await?;
        let r = a.control.publish(f.clone(), src.clone())?;
        a.result(r).await?;
        let c = b.card(f.id).await?;
        let r = b.control.receive(&c, dest.clone())?;
        b.result(r).await?;
        tokio::time::timeout(Duration::from_secs(5), async {
            while !b.progress.iter().any(|p| p.bytes > 0) {
                b.read().await?;
            }
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        s.shutdown().await;
        task.abort();
        let _ = task.await;
        drop((a, b, s));
        assert!(!dest.exists() && !root.join("attachments").exists());
        let part = std::fs::read_dir(dir.path())?
            .flatten()
            .map(|e| e.path())
            .find(|p| p.extension().is_some_and(|e| e == "part"))
            .context("missing checkpoint")?;
        let saved = std::fs::read(&part)?;
        assert!(!saved.is_empty() && saved.len() < payload.len());
        assert_eq!(payload[..saved.len()], saved);
        let (s, task) = start(&root, "127.0.0.1:0").await?;
        let (mut a, mut b) = pair(&s, &ka, &kb).await?;
        let initial = a.inspect().await?;
        assert!(initial.tasks.is_empty() && initial.count == 0);
        assert!(
            b.cmd(FileRequest::Accept { id: f.id, route })
                .await
                .is_err()
        );
        for corrupt in [true, false] {
            let mut prefix = saved.clone();
            if corrupt {
                prefix[0] ^= 1;
            }
            std::fs::write(&part, prefix)?;
            f.id = Uuid::new_v4();
            let r = a.control.publish(f.clone(), src.clone())?;
            a.result(r).await?;
            let c = b.card(f.id).await?;
            let r = b.control.receive(&c, dest.clone())?;
            b.result(r).await?;
            let result = b.finish(f.id).await;
            if corrupt {
                assert!(result.is_err() && !dest.exists());
                assert!(a.finish(f.id).await.is_err());
                a.cmd(FileRequest::Remove { id: f.id }).await?;
            } else {
                result?;
                assert!(
                    b.progress
                        .iter()
                        .any(|p| p.id == f.id && p.bytes == saved.len() as u64 && p.speed == 0)
                );
                assert_eq!(std::fs::read(&dest)?, payload);
                assert!(!part.exists());
            }
        }
        let activity = a.inspect().await?;
        assert_eq!(activity.count, 0);
        assert!(!root.join("attachments").exists());
        if route == Route::Direct {
            assert_eq!((activity.day_in, activity.day_out), (0, 0));
        } else {
            assert!(initial.day_out >= saved.len() as u64);
            assert!(activity.day_out >= initial.day_out + f.size - saved.len() as u64);
        }
        s.shutdown().await;
        task.abort();
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn private_upload_losing_recipient_rechecks_offline_permission() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (s, task) = start(&dir.path().join("server"), "127.0.0.1:0").await?;
    let (mut a, b) = pair(&s, &Identity::generate()?, &Identity::generate()?).await?;
    a.policy(&mut Policy {
        enabled: true,
        documents: true,
        store: true,
        downloads: true,
        offline: true,
        ..Default::default()
    })
    .await?;
    let src = dir.path().join("source.bin");
    std::fs::write(&src, vec![9; 65536])?;
    let f = describe(
        &src,
        Target::User(b.id.clone()),
        Route::Upload,
        String::new(),
    )
    .await?;
    let r = a.control.publish(f.clone(), src)?;
    a.result(r).await?;
    a.event(|e| matches!(e, FileEvent::Start(_))).await?;
    drop(b);
    assert!(a.finish(f.id).await.is_err());
    let act = a.inspect().await?;
    assert_eq!(act.used, 0);
    assert_eq!(act.reserved, f.size);
    a.cmd(FileRequest::Remove { id: f.id }).await?;
    assert_eq!(a.inspect().await?.count, 0);
    s.shutdown().await;
    task.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_reservations_and_real_high_water_cleanup() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("server");
    let (s, task) = start(&root, "127.0.0.1:0").await?;
    let (mut a, mut b) = pair(&s, &Identity::generate()?, &Identity::generate()?).await?;
    let mut p = Policy {
        enabled: true,
        documents: true,
        store: true,
        downloads: true,
        total_mib: 1,
        uploads: 3,
        auto_clean: false,
        free_mib: 1,
        in_kbps: 20000,
        user_up_kbps: 20000,
        uplink_kbps: 50000,
        ..Default::default()
    };
    a.policy(&mut p).await?;
    let mut requests = vec![];
    for i in 0..12 {
        let src = dir.path().join(format!("file-{i}.bin"));
        let kib = match i {
            5 => 320,
            11 => 96,
            _ => 64,
        };
        std::fs::write(&src, vec![i; kib * 1024])?;
        let f = describe(&src, Target::Room(3), Route::Upload, String::new()).await?;
        requests.push((f.id, a.control.publish(f, src)?));
    }
    for (i, (_, r)) in requests.iter().enumerate() {
        assert_eq!(a.result(*r).await.is_ok(), i != 11);
    }
    let act = a.inspect().await?;
    assert_eq!(act.reserved + act.used, 960 * 1024);
    assert!(act.tasks.len() > 3);
    for (id, _) in &requests[..11] {
        a.finish(*id).await?;
    }
    let act = a.inspect().await?;
    let largest = requests[5].0;
    assert_eq!(act.cleanup, vec![(largest, 320 * 1024)]);
    assert_eq!((act.count, act.used, act.reserved), (11, 960 * 1024, 0));
    p.auto_clean = true;
    a.policy(&mut p).await?;
    b.event(|e| matches!(e, FileEvent::Removed { id, .. } if *id == largest))
        .await?;
    let act = a.inspect().await?;
    assert_eq!((act.count, act.used, act.reserved), (10, 640 * 1024, 0));
    assert!(
        b.cmd(FileRequest::Accept {
            id: largest,
            route: Route::Download
        })
        .await
        .is_err()
    );
    let objects = root.join("attachments/objects");
    let files = std::fs::read_dir(objects)?.collect::<std::io::Result<Vec<_>>>()?;
    assert_eq!(files.len(), 10);
    for object in files {
        assert_eq!(object.metadata()?.len(), 64 * 1024);
    }
    s.shutdown().await;
    task.abort();
    Ok(())
}
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn media_gates_and_lazy_attachment_counts() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (s, server) = start(dir.path(), "127.0.0.1:0").await?;
    let kb = Identity::generate()?;
    let (mut a, mut b) = pair(&s, &Identity::generate()?, &kb).await?;
    let mut p = Policy {
        enabled: true,
        store: true,
        downloads: true,
        ..Default::default()
    };
    a.policy(&mut p).await?;
    let src = dir.path().join("photo.PNG");
    std::fs::write(&src, [5u8; 2048])?;
    let mut f = describe(&src, Target::Room(3), Route::Upload, "caption".into()).await?;
    assert!(
        a.cmd(FileRequest::Publish(f.clone()))
            .await
            .unwrap_err()
            .to_string()
            .contains("图片")
    );
    f.name = "clip.mp4".into();
    assert!(
        a.cmd(FileRequest::Publish(f.clone()))
            .await
            .unwrap_err()
            .to_string()
            .contains("视频")
    );
    p.images = true;
    p.image_mib = 1;
    a.policy(&mut p).await?;
    f.name = "photo.PNG".into();
    let mut bad = f.clone();
    bad.size = MIB + 1;
    assert!(
        a.cmd(FileRequest::Publish(bad))
            .await
            .unwrap_err()
            .to_string()
            .contains("1 MiB")
    );
    bad = f.clone();
    bad.target = Target::Room(DEFAULT_VOICE);
    assert!(a.cmd(FileRequest::Publish(bad)).await.is_err());
    b.cmd(Command::CloseText).await?;
    let id = a.control.publish(f.clone(), src)?;
    a.result(id).await?;
    a.finish(f.id).await?;
    let unread = |e: &FileEvent| matches!(e,FileEvent::Unread{rooms,..} if rooms.contains(&(3,1)));
    let FileEvent::Unread { marker: old, .. } = b.event(unread).await? else {
        unreachable!()
    };
    assert!(
        !b.backlog
            .iter()
            .any(|e| matches!(e, FileEvent::Published(_) | FileEvent::Page { .. }))
    );
    assert!(
        b.cmd(FileRequest::List {
            inbox: false,
            before: None
        })
        .await
        .is_err()
    );
    drop(b);
    let mut b = Client::new(&s, &kb).await?;
    let FileEvent::Unread { marker, .. } = b.event(unread).await? else {
        unreachable!()
    };
    b.cmd(text(3)).await?;
    b.cmd(FileRequest::List {
        inbox: false,
        before: None,
    })
    .await?;
    b.event(|e| matches!(e,FileEvent::Page{cards,..} if cards.len()==1 && cards[0].file==f))
        .await?;
    b.cmd(FileRequest::Seen {
        room: 3,
        marker: old,
    })
    .await?;
    assert_ne!(marker, old);
    assert!(
        !b.backlog
            .iter()
            .any(|e| matches!(e, FileEvent::Unread{rooms,..} if rooms.is_empty()))
    );
    b.cmd(FileRequest::Seen { room: 3, marker }).await?;
    drop(b);
    let mut b = Client::new(&s, &kb).await?;
    b.event(|e| matches!(e,FileEvent::Unread{rooms,..} if rooms.is_empty()))
        .await?;
    s.shutdown().await;
    server.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn media_channel_staging_is_scoped_then_downloadable_with_no_private_permissions()
-> Result<()> {
    let dir = tempfile::tempdir()?;
    let (s, task) = start(dir.path(), "127.0.0.1:0").await?;
    let (mut sender, mut reader) = pair(&s, &Identity::generate()?, &Identity::generate()?).await?;
    let mut elsewhere = Client::new(&s, &Identity::generate()?).await?;
    elsewhere.cmd(text(4)).await?;
    let mut policy = Policy {
        enabled: true,
        private: false,
        channel_media: Some(ChannelMedia {
            images: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    sender.policy(&mut policy).await?;
    let src = dir.path().join("photo.png");
    std::fs::write(&src, vec![1_u8; 32768])?;
    let f = describe(&src, Target::Room(3), Route::Upload, "caption".into()).await?;
    let mut direct = f.clone();
    direct.route = Route::Direct;
    assert!(sender.cmd(FileRequest::Publish(direct)).await.is_err());
    let req = sender.control.publish(f.clone(), src.clone())?;
    sender.result(req).await?;
    let card = reader.card(f.id).await?;
    assert!(card.expires > 0);
    // Recipients must not receive premature staging notifications before upload completes.
    assert!(
        !reader
            .backlog
            .iter()
            .any(|e| matches!(e, FileEvent::Staging { .. }))
    );
    let dest = dir.path().join("local.png");
    let req = reader.control.receive(&card, dest.clone())?;
    reader.result(req).await?;
    reader.finish(f.id).await?;
    assert_eq!(std::fs::read(&src)?, std::fs::read(dest)?);
    let mut another = f.clone();
    another.id = Uuid::new_v4();
    another.name = "blocked.mp4".into();
    assert!(
        sender
            .cmd(FileRequest::Publish(another.clone()))
            .await
            .is_err()
    );
    let src = dir.path().join("cancel.png");
    std::fs::write(&src, vec![42; 1024 * 1024])?;
    let another = describe(&src, Target::Room(3), Route::Upload, "cancel".into()).await?;
    let req = sender.control.publish(another.clone(), src)?;
    sender.result(req).await?;
    let FileEvent::Queued { ticket, .. } = sender
        .event(|e| matches!(e, FileEvent::Queued{id,..} if *id==another.id))
        .await?
    else {
        unreachable!()
    };
    sender.cmd(FileRequest::Cancel { ticket }).await?;
    assert!(sender.finish(another.id).await.is_err());
    reader.cmd(FileRequest::Inspect).await?;
    assert!(
        !reader
            .backlog
            .iter()
            .any(|e| matches!(e, FileEvent::Staging { .. })
                || matches!(e, FileEvent::Published(c) if c.file.id == another.id))
    );
    elsewhere.cmd(FileRequest::Inspect).await?;
    assert!(
        !elsewhere
            .backlog
            .iter()
            .any(|e| matches!(e, FileEvent::Staging { .. } | FileEvent::Published(_)))
    );
    s.shutdown().await;
    task.abort();
    Ok(())
}
