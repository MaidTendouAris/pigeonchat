//! Session-scoped transfer capabilities. Only a local Send / Save decision
//! installs a path. No path from the network is ever opened.
use crate::{Identity, LinkEvent, Peer};
use anyhow::{Context, Result, bail, ensure};
use pigeon_protocol::files::*;
use ring::{digest, signature};
use std::{
    collections::HashMap,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::{Semaphore, mpsc, oneshot, watch},
    task::JoinHandle,
};
use uuid::Uuid;

const DIRECT: &[u8] = b"pigeonchat/files/1";
static HASH_SLOTS: Semaphore = Semaphore::const_new(2);
pub async fn describe(path: &Path, target: Target, route: Route, caption: String) -> Result<Offer> {
    let name = path
        .file_name()
        .and_then(|v| v.to_str())
        .context("请选择有正常文件名的文件")?
        .to_owned();
    ensure!(safe_name(&name), "文件名包含不可用字符或保留名");
    let _slot = HASH_SLOTS.acquire().await?;
    let mut f = open_source(path).await?;
    let size = f.metadata().await?.len();
    let sha256 = hex::encode(prefix(&mut f, size).await?.finish());
    ensure!(
        f.metadata().await?.len() == size,
        "生成摘要时原文件发生变化"
    );
    Ok(Offer {
        id: Uuid::new_v4(),
        name,
        target,
        route,
        caption,
        size,
        sha256,
    })
}
async fn open_source(path: &Path) -> Result<tokio::fs::File> {
    ensure!(
        tokio::fs::symlink_metadata(path)
            .await
            .context("原文件已丢失")?
            .is_file(),
        "请选择普通文件，不能发送链接"
    );
    tokio::fs::File::open(path).await.context("无法读取原文件")
}
#[derive(Debug, Clone)]
pub struct Progress {
    pub id: Uuid,
    pub ticket: Uuid,
    pub bytes: u64,
    pub speed: u64,
    pub error: Option<String>,
    pub saved: bool,
}
#[derive(Clone)]
struct Decision {
    request: Uuid,
    file: Offer,
    path: PathBuf,
    from: Option<String>,
}
#[derive(Clone)]
pub struct Transfers {
    decisions: Arc<Mutex<HashMap<Uuid, Decision>>>,
    tx: mpsc::Sender<(Uuid, FileRequest)>,
    pressure: Arc<AtomicBool>,
}
impl Transfers {
    pub fn publish(&self, file: Offer, path: PathBuf) -> Result<Uuid> {
        self.decide(
            Decision {
                request: Uuid::new_v4(),
                file: file.clone(),
                path,
                from: None,
            },
            FileRequest::Publish(file),
        )
    }
    pub fn receive(&self, c: &Card, path: PathBuf) -> Result<Uuid> {
        ensure!(
            c.unavailable.is_none() && safe_name(&c.file.name) && valid_digest(&c.file.sha256),
            "附件已失效或名称无效"
        );
        let route = if c.file.route == Route::Upload {
            Route::Download
        } else {
            c.file.route
        };
        self.decide(
            Decision {
                request: Uuid::new_v4(),
                file: c.file.clone(),
                path,
                from: Some(c.sender.clone()),
            },
            FileRequest::Accept {
                id: c.file.id,
                route,
            },
        )
    }
    fn decide(&self, d: Decision, op: FileRequest) -> Result<Uuid> {
        let mut decisions = self.decisions.lock().expect("decisions");
        let id = d.file.id;
        ensure!(
            decisions.len() < 128 || decisions.contains_key(&id),
            "本地文件队列已满，请撤回旧分享"
        );
        let request = d.request;
        self.tx
            .try_send((request, op))
            .context("连接已断开或请求队列已满")?;
        decisions.insert(id, d);
        Ok(request)
    }
    pub fn protect_voice(&self, active: bool) {
        self.pressure.store(active, Ordering::Relaxed);
    }
    fn op(&self, op: FileRequest) {
        let _ = self.tx.try_send((Uuid::new_v4(), op));
    }
}

type Socket = (quinn::Connection, quinn::SendStream, quinn::RecvStream);
type Pending = Arc<Mutex<HashMap<Uuid, (SocketAddr, oneshot::Sender<Socket>)>>>;
struct Job {
    task: JoinHandle<()>,
    lease: watch::Sender<(Instant, u32)>,
    ready: Option<oneshot::Sender<()>>,
    listener: bool,
}
impl Drop for Job {
    fn drop(&mut self) {
        self.task.abort();
    }
}
pub(crate) struct Engine {
    pub commands: mpsc::Receiver<(Uuid, FileRequest)>,
    control: Transfers,
    endpoint: quinn::Endpoint,
    server: quinn::Connection,
    identity: Identity,
    pin: String,
    events: mpsc::Sender<LinkEvent>,
    jobs: HashMap<Uuid, Job>,
    pending: Pending,
    listener: Option<JoinHandle<()>>,
    slow: Arc<AtomicBool>,
    network_sample: Option<(u64, u64, u64)>,
}
impl Drop for Engine {
    fn drop(&mut self) {
        self.close_listener();
    }
}
impl Engine {
    pub fn new(
        peer: &Peer,
        identity: Identity,
        pin: String,
        events: mpsc::Sender<LinkEvent>,
    ) -> (Self, Transfers) {
        let (tx, commands) = mpsc::channel(64);
        let control = Transfers {
            tx,
            decisions: Default::default(),
            pressure: Default::default(),
        };
        (
            Self {
                commands,
                control: control.clone(),
                endpoint: peer.endpoint.clone(),
                server: peer.connection.clone(),
                identity,
                pin,
                events,
                jobs: HashMap::new(),
                pending: Default::default(),
                listener: None,
                slow: Default::default(),
                network_sample: None,
            },
            control,
        )
    }
    pub fn network(&mut self, s: &quinn::ConnectionStats) {
        let rtt = s.path.rtt.as_millis() as u64;
        let (base, sent, lost) = self.network_sample.unwrap_or((rtt, 0, 0));
        let packets = s.path.sent_packets.saturating_sub(sent);
        self.slow.store(
            rtt > base + 80
                || (packets >= 10 && s.path.lost_packets.saturating_sub(lost) * 100 > packets * 3),
            Ordering::Relaxed,
        );
        self.network_sample = Some((base.min(rtt), s.path.sent_packets, s.path.lost_packets));
    }
    fn close_listener(&mut self) {
        if let Some(job) = self.listener.take() {
            job.abort();
            self.endpoint.set_server_config(None);
        }
    }
    pub fn rejected(&self, request: Uuid) {
        // A failed publish/accept will never get a terminal task event.
        // Match the request so an older error cannot revoke a later retry.
        self.control
            .decisions
            .lock()
            .expect("decisions")
            .retain(|_, d| d.request != request);
    }
    pub fn event(&mut self, e: &FileEvent) {
        match e {
            FileEvent::Start(g) => {
                if let Err(e) = self.start(g.clone()) {
                    self.control.op(FileRequest::Cancel { ticket: g.ticket });
                    let _ = self.events.try_send(LinkEvent::Progress(Progress {
                        id: g.card.file.id,
                        ticket: g.ticket,
                        bytes: 0,
                        speed: 0,
                        error: Some(e.to_string()),
                        saved: false,
                    }));
                }
            }
            FileEvent::Ready { ticket } => {
                if let Some(job) = self.jobs.get_mut(ticket)
                    && let Some(tx) = job.ready.take()
                {
                    let _ = tx.send(());
                }
            }
            FileEvent::Lease {
                ticket,
                seconds,
                kbps,
            } => {
                if let Some(job) = self.jobs.get(ticket) {
                    job.lease.send_replace((
                        Instant::now() + Duration::from_secs(u64::from((*seconds).min(60))),
                        *kbps,
                    ));
                }
            }
            FileEvent::State {
                ticket,
                id,
                ended: true,
                success,
                ..
            } => {
                self.jobs.remove(ticket);
                self.pending.lock().expect("pending").remove(ticket);
                if !self.jobs.values().any(|j| j.listener) {
                    self.close_listener();
                }
                self.control
                    .decisions
                    .lock()
                    .expect("decisions")
                    .retain(|key, d| {
                        key != id
                            || (d.from.is_none()
                                && d.file.route != Route::Upload
                                && (!success || d.file.target.room().is_some()))
                    });
            }
            FileEvent::Removed { id, .. } => {
                self.control.decisions.lock().expect("decisions").remove(id);
            }
            FileEvent::Status { policy, .. } if !policy.enabled => {
                self.jobs.clear();
                self.close_listener();
                self.pending.lock().expect("pending").clear();
                self.control.decisions.lock().expect("decisions").clear();
            }
            _ => {}
        }
    }
    fn start(&mut self, g: Grant) -> Result<()> {
        let id = g.card.file.id;
        let ticket = g.ticket;
        let d = self
            .control
            .decisions
            .lock()
            .expect("decisions")
            .get(&id)
            .cloned()
            .context("请重新选择文件并授权")?;
        ensure!(
            d.file == g.card.file && !self.jobs.contains_key(&ticket),
            "邀请或版本不匹配"
        );
        let me = self.identity.fingerprint();
        let send = d.from.is_none();
        let route = if !send && d.file.route == Route::Upload {
            Route::Download
        } else {
            d.file.route
        };
        ensure!(
            g.route == route
                && if send {
                    g.card.sender == me
                        && match &d.file.target {
                            Target::User(to) => route == Route::Upload || *to == g.receiver,
                            Target::Room(_) => true,
                        }
                } else {
                    g.receiver == me && d.from.as_ref() == Some(&g.card.sender)
                },
            "传输目标或方式不匹配"
        );
        let listener = send && route == Route::Direct;
        let (ready, wait) = oneshot::channel();
        let (incoming, socket) = oneshot::channel();
        if listener {
            if self.listener.is_none() {
                self.listener = Some(listen(&self.endpoint, self.pending.clone())?);
            }
            self.pending
                .lock()
                .expect("pending")
                .insert(ticket, (g.peer.context("缺少直连地址")?, incoming));
        }
        let (lease, rx) = watch::channel((
            Instant::now() + Duration::from_secs(u64::from(g.lease_secs.min(60))),
            g.kbps,
        ));
        let transfer = Transfer {
            g,
            d,
            me,
            identity: self.identity.clone(),
            server: self.server.clone(),
            endpoint: self.endpoint.clone(),
            pin: self.pin.clone(),
            events: self.events.clone(),
            control: self.control.clone(),
            slow: self.slow.clone(),
            lease: rx.clone(),
        };
        let task = tokio::spawn(async move {
            let result = tokio::select! {
                r=transfer.execute(socket,wait)=>r,
                _=expired(rx),if route==Route::Direct=>Err(anyhow::anyhow!("直连授权过期，请重新连接并确认")),
                _=transfer.server.closed()=>Err(anyhow::anyhow!("连接中断，可重新授权续传"))
            };
            if let Err(error) = result {
                let _ = transfer
                    .events
                    .send(LinkEvent::Progress(Progress {
                        id,
                        ticket,
                        bytes: 0,
                        speed: 0,
                        error: Some(transfer_error(&error)),
                        saved: false,
                    }))
                    .await;
                transfer.control.op(FileRequest::Cancel { ticket });
            }
        });
        self.jobs.insert(
            ticket,
            Job {
                task,
                lease,
                ready: Some(ready),
                listener,
            },
        );
        Ok(())
    }
}
fn transfer_error(error: &anyhow::Error) -> String {
    let reason = error.to_string();
    if reason.is_ascii() {
        format!("文件连接中断，请检查网络后重试（{reason}）")
    } else {
        reason
    }
}
async fn expired(mut lease: watch::Receiver<(Instant, u32)>) {
    loop {
        let (deadline, _) = *lease.borrow_and_update();
        tokio::select! {
            _=tokio::time::sleep_until(deadline.into())=>break,
            r=lease.changed()=>if r.is_err(){break}
        }
    }
}
fn listen(endpoint: &quinn::Endpoint, pending: Pending) -> Result<JoinHandle<()>> {
    let cert = rcgen::generate_simple_self_signed(vec!["file.pigeonchat.local".into()])?;
    let mut crypto = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_protocol_versions(&[&rustls::version::TLS13])?
    .with_no_client_auth()
    .with_single_cert(
        vec![cert.cert.der().clone()],
        rustls::pki_types::PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der()).into(),
    )?;
    crypto.alpn_protocols = vec![DIRECT.to_vec()];
    let mut config = quinn::ServerConfig::with_crypto(Arc::new(
        quinn::crypto::rustls::QuicServerConfig::try_from(crypto)?,
    ));
    config.transport_config(Arc::new(pigeon_protocol::transport()));
    endpoint.set_server_config(Some(config));
    let ep = endpoint.clone();
    Ok(tokio::spawn(async move {
        while let Some(incoming) = ep.accept().await {
            let remote = incoming.remote_address();
            if !pending
                .lock()
                .expect("pending")
                .values()
                .any(|v| v.0 == remote)
            {
                incoming.refuse();
                continue;
            }
            let _ = tokio::time::timeout(Duration::from_secs(5), async {
                let c = incoming.await.ok()?;
                let (out, mut input) = c.accept_bi().await.ok()?;
                let ticket = Uuid::from_u128(input.read_u128().await.ok()?);
                let mut tasks = pending.lock().expect("pending");
                if tasks.get(&ticket)?.0 == remote {
                    let (_, tx) = tasks.remove(&ticket)?;
                    let _ = tx.send((c, out, input));
                }
                Some(())
            })
            .await;
        }
    }))
}

struct Transfer {
    g: Grant,
    d: Decision,
    me: String,
    identity: Identity,
    server: quinn::Connection,
    endpoint: quinn::Endpoint,
    pin: String,
    events: mpsc::Sender<LinkEvent>,
    control: Transfers,
    slow: Arc<AtomicBool>,
    lease: watch::Receiver<(Instant, u32)>,
}
impl Transfer {
    async fn direct(
        &self,
        socket: oneshot::Receiver<Socket>,
        wait: oneshot::Receiver<()>,
    ) -> Result<Socket> {
        let addr = self.g.peer.context("缺少直连地址")?;
        let ticket = self.g.ticket;
        let sender = self.d.from.is_none();
        let config = crate::peer::client_config(None, Default::default(), DIRECT)?;
        let (conn, mut out, mut input) = if sender {
            // Both sides use their existing UDP mapping. A reverse Initial is
            // only a connectivity probe, never a data or authorization channel.
            let _probe = self
                .endpoint
                .connect_with(config, addr, "file.pigeonchat.local")
                .ok();
            self.control.op(FileRequest::Listening { ticket });
            socket.await?
        } else {
            wait.await?;
            let conn = self
                .endpoint
                .connect_with(config, addr, "file.pigeonchat.local")?
                .await?;
            let (mut out, input) = conn.open_bi().await?;
            out.write_u128(ticket.as_u128()).await?;
            (conn, out, input)
        };
        // A server certificate is ephemeral. Authenticate BOTH identities over
        // this TLS exporter before any file data, prefix hash or offset.
        let context = serde_json::to_vec(&(ticket, &self.g.card, &self.g.receiver))?;
        let mut binding = [0; 32];
        conn.export_keying_material(&mut binding, b"pigeonchat/1 file proof", &context)
            .map_err(|_| anyhow::anyhow!("无法绑定直连身份"))?;
        let proof = |role: bool| [DIRECT, &[u8::from(role)], &binding].concat();
        out.write_all(self.identity.public_key()).await?;
        out.write_all(&self.identity.sign(&proof(sender))).await?;
        let mut key = [0; 32];
        let mut sig = [0; 64];
        input.read_exact(&mut key).await?;
        input.read_exact(&mut sig).await?;
        let expected = if sender {
            &self.g.receiver
        } else {
            &self.g.card.sender
        };
        ensure!(
            hex::encode(digest::digest(&digest::SHA256, &key)) == *expected,
            "直连身份不匹配"
        );
        signature::UnparsedPublicKey::new(&signature::ED25519, key)
            .verify(&proof(!sender), &sig)
            .map_err(|_| anyhow::anyhow!("直连签名校验失败"))?;
        Ok((conn, out, input))
    }
    async fn execute(
        &self,
        socket: oneshot::Receiver<Socket>,
        wait: oneshot::Receiver<()>,
    ) -> Result<()> {
        let (_connection, mut out, mut input) = if self.g.route == Route::Direct {
            tokio::time::timeout(Duration::from_secs(12), self.direct(socket, wait))
                .await
                .context("直连超时，请重试或双方确认中转")??
        } else {
            let (mut out, input) =
                tokio::time::timeout(Duration::from_secs(10), self.server.open_bi())
                    .await
                    .context("文件流未获授权")??;
            let _ = out.set_priority(-10);
            out.write_u128(self.g.ticket.as_u128()).await?;
            (self.server.clone(), out, input)
        };
        if self.d.from.is_none() {
            self.send(&mut out, &mut input).await
        } else {
            self.save(&mut out, &mut input).await
        }
    }
    fn progress(&self, offset: u64, start: u64, time: Instant, saved: bool) {
        let p = Progress {
            id: self.g.card.file.id,
            ticket: self.g.ticket,
            bytes: offset,
            speed: ((offset - start) as f64 / time.elapsed().as_secs_f64().max(0.1)) as u64,
            error: None,
            saved,
        };
        let _ = self.events.try_send(LinkEvent::Progress(p));
    }
    async fn send(&self, out: &mut quinn::SendStream, input: &mut quinn::RecvStream) -> Result<()> {
        let size = self.d.file.size;
        let direct = self.g.route == Route::Direct;
        let mut file = open_source(&self.d.path).await?;
        ensure!(
            file.metadata().await?.len() == size,
            "原文件大小已变化，请重新选择"
        );
        // An online share can be accepted hours after publication. Reopen and
        // verify the entire source before delivering even a resumable prefix.
        {
            use tokio::io::AsyncSeekExt;
            let _slot = HASH_SLOTS.acquire().await?;
            ensure!(
                matches_hash(prefix(&mut file, size).await?, &self.d.file.sha256),
                "原文件内容已变化，请重新发送"
            );
            file.rewind().await?;
        }
        let (mut offset, sum) = read_prefix(input, size).await?;
        let mut hash = {
            let _slot = HASH_SLOTS.acquire().await?;
            prefix(&mut file, offset).await?
        };
        ensure!(
            hash.clone().finish().as_ref() == sum,
            "断点校验失败，原文件已变化或已收数据损坏，请换新路径或重新发送"
        );
        let start = offset;
        let time = Instant::now();
        let mut last = time;
        let mut buf = vec![0; CHUNK];
        self.progress(offset, start, time, false);
        while offset < size {
            let n = if direct {
                let mut rate = self.lease.borrow().1;
                while rate == 0 {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    rate = self.lease.borrow().1;
                }
                if self.slow.load(Ordering::Relaxed)
                    || self.control.pressure.load(Ordering::Relaxed)
                {
                    rate = (rate / 4).max(1);
                }
                let n = (size - offset).min(CHUNK as u64).min(u64::from(rate) * 5) as usize;
                tokio::time::sleep(Duration::from_secs_f64(n as f64 / (rate as f64 * 125.0))).await;
                n
            } else {
                input.read_u32().await? as usize
            };
            ensure!(
                (1..=CHUNK).contains(&n) && n as u64 <= size - offset,
                "文件流长度无效"
            );
            file.read_exact(&mut buf[..n])
                .await
                .context("原文件已改变")?;
            hash.update(&buf[..n]);
            if offset + n as u64 == size {
                ensure!(
                    matches_hash(hash.clone(), &self.d.file.sha256)
                        && file.metadata().await?.len() == size,
                    "原文件内容已变化，请重新发送"
                );
            }
            out.write_all(&buf[..n]).await?;
            offset += n as u64;
            if last.elapsed().as_millis() >= 250 || offset == size {
                self.progress(offset, start, time, false);
                last = Instant::now();
            }
        }
        out.finish()?;
        if self.g.route != Route::Upload {
            ensure!(input.read_u8().await? == 1, "对方尚未校验完成");
        }
        Ok(())
    }
    async fn save(&self, out: &mut quinn::SendStream, input: &mut quinn::RecvStream) -> Result<()> {
        let target = &self.d.path;
        let size = self.d.file.size;
        let parent = target.parent().context("请选择下载目录")?;
        ensure!(
            safe_name(target.file_name().and_then(|v| v.to_str()).unwrap_or("")),
            "另存为名称不安全"
        );
        ensure!(
            tokio::fs::symlink_metadata(target).await.is_err(),
            "同名文件已存在，请更换名称"
        );
        let key = serde_json::to_vec(&(
            &self.pin,
            &self.me,
            &self.g.card.sender,
            &self.d.file.target,
            &self.d.file.sha256,
            size,
            target,
        ))?;
        let partial = parent.join(format!(
            ".pigeon-{}.part",
            hex::encode(digest::digest(&digest::SHA256, &key))
        ));
        let p = parent.to_owned();
        let (file, mut offset) = tokio::task::spawn_blocking(move || -> Result<_> {
            let mut opts = std::fs::OpenOptions::new();
            opts.read(true).append(true);
            match partial.symlink_metadata() {
                Ok(m) => ensure!(m.is_file(), "断点文件不是普通文件"),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    opts.create_new(true);
                }
                Err(e) => return Err(e.into()),
            }
            let file = opts.open(&partial).context("无法创建下载临时文件")?;
            file.try_lock().context("同一断点正在使用")?;
            let offset = file.metadata()?.len();
            ensure!(offset <= size, "断点损坏，请换新文件名");
            ensure!(
                free_space(&p)? >= size - offset,
                "本机磁盘空间不足，释放空间后重试"
            );
            Ok(((file, partial), offset))
        })
        .await??;
        let (file, partial) = file;
        let mut file = tokio::fs::File::from_std(file);
        let mut hash = {
            let _slot = HASH_SLOTS.acquire().await?;
            prefix(&mut file, offset).await?
        };
        send_prefix(out, offset, &hash).await?;
        let time = Instant::now();
        let mut last = time;
        let start = offset;
        self.progress(offset, start, time, false);
        let mut buf = vec![0; CHUNK];
        while offset < size {
            let max = (size - offset).min(CHUNK as u64) as usize;
            let Some(n) = input
                .read(&mut buf[..max])
                .await
                .context("下载中断，请重试续传")?
            else {
                bail!("文件长度不足，请重试")
            };
            file.write_all(&buf[..n])
                .await
                .context("本机磁盘不足或无法写入")?;
            hash.update(&buf[..n]);
            offset += n as u64;
            if last.elapsed().as_millis() >= 250 {
                self.progress(offset, start, time, false);
                if self.g.route == Route::Direct && last_report(time, last) {
                    self.control.op(FileRequest::Report {
                        ticket: self.g.ticket,
                        bytes: offset,
                        done: false,
                    });
                }
                last = Instant::now();
            }
        }
        ensure!(input.read_chunk(1, true).await?.is_none(), "收到超长文件");
        ensure!(
            matches_hash(hash, &self.d.file.sha256),
            "SHA-256 校验失败，未交付，请更换名称重试"
        );
        file.flush().await?;
        file.sync_data().await?;
        ensure!(file.metadata().await?.len() == size, "下载文件被修改");
        drop(file);
        let final_path = target.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            ensure!(regular(&partial)? == size, "下载文件发生变化");
            let temp = tempfile::TempPath::try_from_path(partial)?;
            if let Err(e) = temp.persist_noclobber(final_path) {
                let _ = e.path.keep();
                return Err(e.error).context("提交失败，请选择未使用的文件名");
            }
            Ok(())
        })
        .await??;
        self.progress(size, start, time, true);
        out.write_u8(1).await?;
        out.finish()?;
        if self.g.route == Route::Direct {
            self.control.op(FileRequest::Report {
                ticket: self.g.ticket,
                bytes: size,
                done: true,
            });
            let _ = tokio::time::timeout(Duration::from_secs(2), out.stopped()).await;
        }
        Ok(())
    }
}
fn last_report(start: Instant, previous: Instant) -> bool {
    start.elapsed().as_secs() > previous.duration_since(start).as_secs()
}

pub fn upload_key(scope: &str, offer: &Offer) -> String {
    let mut f = offer.clone();
    f.id = Uuid::nil();
    hex::encode(digest::digest(
        &digest::SHA256,
        &serde_json::to_vec(&(scope, f)).expect("serializable offer"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn direct_lease_expires_even_with_an_open_control_channel() {
        let (tx, rx) = watch::channel((Instant::now() + Duration::from_millis(40), 256));
        let waiter = tokio::spawn(expired(rx));
        tx.send_replace((Instant::now() + Duration::from_millis(180), 128));
        tokio::time::sleep(Duration::from_millis(65)).await;
        assert!(!waiter.is_finished());
        tokio::time::timeout(Duration::from_millis(500), waiter)
            .await
            .unwrap()
            .unwrap();
    }
}
