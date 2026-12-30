//! Session-scoped transfer capabilities. Only a local Send / Save decision
//! installs a path. No path from the network is ever opened.
use crate::{Identity, LinkEvent, Peer};
use anyhow::{Context, Result, ensure};
use pigeon_protocol::files::*;
use ring::{digest, signature};
use std::{
    collections::HashMap,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::{Semaphore, mpsc, oneshot, watch},
    task::JoinHandle,
};
use uuid::Uuid;

const DIRECT: &[u8] = b"pigeonchat/files-direct/1";
type Socket = tokio_rustls::TlsStream<tokio::net::TcpStream>;
enum Ready {
    Listen(u16, String),
    Quic,
}

struct FilePipe {
    out: Box<dyn tokio::io::AsyncWrite + Unpin + Send>,
    input: Box<dyn tokio::io::AsyncRead + Unpin + Send>,
    _connection: Option<quinn::Connection>,
    stopped: Option<std::pin::Pin<Box<dyn Future<Output = ()> + Send>>>,
}
impl FilePipe {
    fn tcp(
        socket: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    ) -> Self {
        let (input, out) = tokio::io::split(socket);
        Self {
            input: Box::new(input),
            out: Box::new(out),
            _connection: None,
            stopped: None,
        }
    }
    fn quic(c: quinn::Connection, out: quinn::SendStream, input: quinn::RecvStream) -> Self {
        let stopped = out.stopped();
        Self {
            out: Box::new(out),
            input: Box::new(input),
            _connection: Some(c),
            stopped: Some(Box::pin(async move {
                let _ = stopped.await;
            })),
        }
    }
}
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
        width: None,
        height: None,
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
    pressure: Arc<CloudPace>,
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
        self.pressure.voice.store(active, Ordering::Relaxed);
    }
    fn op(&self, op: FileRequest) {
        let _ = self.tx.try_send((Uuid::new_v4(), op));
    }
}

struct Job {
    task: JoinHandle<()>,
    lease: watch::Sender<(Instant, u32)>,
    ready: Option<oneshot::Sender<Ready>>,
}
impl Drop for Job {
    fn drop(&mut self) {
        self.task.abort();
    }
}
pub(crate) struct Engine {
    pub commands: mpsc::Receiver<(Uuid, FileRequest)>,
    control: Transfers,
    server: pigeon_protocol::SessionConnection,
    identity: Identity,
    account: String,
    pin: String,
    events: mpsc::Sender<LinkEvent>,
    jobs: HashMap<Uuid, Job>,
    slow: Arc<AtomicBool>,
    network_sample: Option<(u64, u64, u64)>,
    file_meter: Arc<[AtomicU64; 2]>,
}
impl Engine {
    pub fn new(
        peer: &Peer,
        identity: Identity,
        account: String,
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
                server: peer.connection.clone(),
                identity,
                account,
                pin,
                events,
                jobs: HashMap::new(),
                slow: Default::default(),
                network_sample: None,
                file_meter: Default::default(),
            },
            control,
        )
    }
    pub fn file_bytes(&self) -> (u64, u64) {
        (
            self.file_meter[0].load(Ordering::Relaxed),
            self.file_meter[1].load(Ordering::Relaxed),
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
        self.control.pressure.sample(
            rtt.saturating_sub(base),
            packets,
            s.path.lost_packets.saturating_sub(lost),
        );
        self.network_sample = Some((base.min(rtt), s.path.sent_packets, s.path.lost_packets));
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
            FileEvent::DirectQuic { ticket } => {
                if let Some(job) = self.jobs.get_mut(ticket)
                    && let Some(tx) = job.ready.take()
                {
                    let _ = tx.send(Ready::Quic);
                }
            }
            FileEvent::Ready {
                ticket,
                port,
                fingerprint,
            } => {
                if let Some(job) = self.jobs.get_mut(ticket)
                    && let Some(tx) = job.ready.take()
                {
                    let _ = tx.send(Ready::Listen(*port, fingerprint.clone()));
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
        let me = self.account.clone();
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
        let (ready, wait) = oneshot::channel();
        let (lease, rx) = watch::channel((
            Instant::now() + Duration::from_secs(u64::from(g.lease_secs.min(60))),
            g.kbps,
        ));
        let transfer = Transfer {
            g,
            d,
            me,
            identity: self.identity.clone(),
            server_addr: self.server.remote_address(),
            wss: self.server.wss_address(),
            pin: self.pin.clone(),
            events: self.events.clone(),
            control: self.control.clone(),
            slow: self.slow.clone(),
            lease: rx.clone(),
            file_meter: self.file_meter.clone(),
        };
        // The file data path only receives a socket address. The supervisor
        // watches session lifetime so a disconnect immediately drops the job.
        let session = self.server.clone();
        let task = file_runtime()?.spawn(async move {
            let result = tokio::select! {
                r=transfer.execute(wait)=>r,
                _=expired(rx),if route==Route::Direct=>Err(anyhow::anyhow!("直连授权过期，请重新连接并确认")),
                _=session.closed()=>Err(anyhow::anyhow!("连接中断，可重新授权续传"))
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
fn tls_binding(socket: &Socket, label: &[u8], context: &[u8]) -> Result<[u8; 32]> {
    Ok(match socket {
        Socket::Client(conn) => {
            conn.get_ref()
                .1
                .export_keying_material([0; 32], label, Some(context))?
        }
        Socket::Server(conn) => {
            conn.get_ref()
                .1
                .export_keying_material([0; 32], label, Some(context))?
        }
    })
}

fn wildcard(addr: SocketAddr) -> &'static str {
    if addr.is_ipv4() {
        "0.0.0.0:0"
    } else {
        "[::]:0"
    }
}

fn transport_failure(e: &std::io::Error) -> bool {
    use std::io::ErrorKind::*;
    matches!(
        e.kind(),
        ConnectionRefused
            | ConnectionReset
            | ConnectionAborted
            | TimedOut
            | UnexpectedEof
            | HostUnreachable
            | NetworkUnreachable
            | AddrNotAvailable
            | PermissionDenied
            | BrokenPipe
    )
}

// Only transport failures before authentication may select QUIC. A rejected
// pin, wrong protocol or invalid signature always terminates the transfer.
async fn try_tcp(address: SocketAddr, pin: &str, protocol: &[u8]) -> Result<Option<Socket>> {
    match tokio::time::timeout(Duration::from_secs(3), connect_file(address, pin, protocol)).await {
        Err(_) => Ok(None),
        Ok(Err(e)) if e.downcast_ref().is_some_and(transport_failure) => Ok(None),
        Ok(result) => result.map(Some),
    }
}

async fn connect_file(address: SocketAddr, pin: &str, protocol: &[u8]) -> Result<Socket> {
    ensure!(valid_digest(pin), "缺少文件连接指纹");
    let crypto = crate::peer::tls_config(Some(pin), Default::default(), protocol)?;
    let tcp = tokio::net::TcpStream::connect(address)
        .await
        .context("无法连接文件 TCP 端口，请检查地址与防火墙")?;
    tcp.set_nodelay(true)?;
    let tls = tokio_rustls::TlsConnector::from(Arc::new(crypto))
        .connect("file.pigeonchat.local".try_into()?, tcp)
        .await?;
    ensure!(
        tls.get_ref().1.alpn_protocol() == Some(protocol),
        "文件协议不匹配"
    );
    Ok(tls.into())
}

fn direct_config() -> Result<(rustls::ServerConfig, String)> {
    let cert = rcgen::generate_simple_self_signed(vec!["file.pigeonchat.local".into()])?;
    let fingerprint = hex::encode(digest::digest(&digest::SHA256, cert.cert.der().as_ref()));
    let mut config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_protocol_versions(&[&rustls::version::TLS13])?
    .with_no_client_auth()
    .with_single_cert(
        vec![cert.cert.der().clone()],
        rustls::pki_types::PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der()).into(),
    )?;
    config.alpn_protocols = vec![DIRECT.to_vec()];
    Ok((config, fingerprint))
}

fn direct_tcp(socket: Socket, context: &[u8]) -> Result<(FilePipe, [u8; 32])> {
    let binding = tls_binding(&socket, b"EXPORTER-PigeonChat-Direct-v1", context)?;
    Ok((FilePipe::tcp(socket), binding))
}

struct Transfer {
    g: Grant,
    d: Decision,
    me: String,
    identity: Identity,
    server_addr: SocketAddr,
    wss: Option<String>,
    pin: String,
    events: mpsc::Sender<LinkEvent>,
    control: Transfers,
    slow: Arc<AtomicBool>,
    lease: watch::Receiver<(Instant, u32)>,
    file_meter: Arc<[AtomicU64; 2]>,
}
impl Transfer {
    async fn direct(&self, wait: oneshot::Receiver<Ready>) -> Result<FilePipe> {
        let mut addr = self.g.peer.context("缺少直连地址")?;
        let sender = self.d.from.is_none();
        let context = serde_json::to_vec(&(self.g.ticket, &self.g.card, &self.g.receiver))?;
        let (mut pipe, binding) = if sender {
            let (config, fingerprint) = direct_config()?;
            let listener = tokio::net::TcpListener::bind(wildcard(addr)).await.ok();
            let port = listener
                .as_ref()
                .map(|l| l.local_addr())
                .transpose()?
                .map_or(0, |a| a.port());
            self.control.op(FileRequest::Listening {
                ticket: self.g.ticket,
                port,
                fingerprint,
            });
            let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config.clone()));
            let accept = async {
                let Some(listener) = listener else {
                    return std::future::pending().await;
                };
                loop {
                    let (tcp, remote) = listener.accept().await?;
                    if remote.ip().to_canonical() != addr.ip().to_canonical() {
                        continue;
                    }
                    tcp.set_nodelay(true)?;
                    let tls = match acceptor.accept(tcp).await {
                        // A reset during the handshake can also cause the
                        // receiver to request QUIC via the control channel.
                        Err(e) if transport_failure(&e) => continue,
                        result => result?,
                    };
                    ensure!(
                        tls.get_ref().1.alpn_protocol() == Some(DIRECT),
                        "直连协议不匹配"
                    );
                    return Ok::<Socket, anyhow::Error>(tls.into());
                }
            };
            tokio::select! {
                result = accept => direct_tcp(result?, &context)?,
                ready = wait => {
                    ensure!(matches!(ready?, Ready::Quic), "直连协商无效");
                    self.direct_quic(addr, Some(config), None, &context).await?
                }
            }
        } else {
            let Ready::Listen(port, fingerprint) = wait.await? else {
                anyhow::bail!("直连协商无效")
            };
            ensure!(port == 0 || port >= 1024, "直连端口无效");
            addr.set_port(port);
            if port != 0
                && let Some(conn) = try_tcp(addr, &fingerprint, DIRECT).await?
            {
                direct_tcp(conn, &context)?
            } else {
                self.direct_quic(addr, None, Some(&fingerprint), &context)
                    .await?
            }
        };
        let proof = |role: bool| [DIRECT, &[u8::from(role)], &binding].concat();
        pipe.out.write_all(self.identity.public_key()).await?;
        pipe.out
            .write_all(&self.identity.sign(&proof(sender)))
            .await?;
        pipe.out.flush().await?;
        let mut key = [0; 32];
        let mut sig = [0; 64];
        pipe.input.read_exact(&mut key).await?;
        pipe.input.read_exact(&mut sig).await?;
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
        Ok(pipe)
    }

    async fn direct_quic(
        &self,
        mut addr: SocketAddr,
        config: Option<rustls::ServerConfig>,
        pin: Option<&str>,
        context: &[u8],
    ) -> Result<(FilePipe, [u8; 32])> {
        let bind = wildcard(addr).parse()?;
        let endpoint = if let Some(config) = config {
            let mut server = quinn::ServerConfig::with_crypto(Arc::new(
                quinn::crypto::rustls::QuicServerConfig::try_from(config)?,
            ));
            server.transport_config(Arc::new(file_transport()));
            quinn::Endpoint::server(server, bind)?
        } else {
            quinn::Endpoint::client(bind)?
        };
        // Discover the peer's mapping from the authenticated file socket.
        // Never listen on the voice endpoint or silently change to relay.
        let mut rendezvous = self.server_quic(&endpoint).await?;
        addr.set_port(rendezvous.input.read_u16().await?);
        let client = crate::peer::client_config(pin, Default::default(), DIRECT)?;
        let (conn, out, input) = if pin.is_none() {
            let _probe = endpoint
                .connect_with(client, addr, "file.pigeonchat.local")
                .ok();
            let conn = loop {
                let incoming = endpoint.accept().await.context("直连端点关闭")?;
                if incoming.remote_address() != addr {
                    incoming.refuse();
                    continue;
                }
                break incoming.await?;
            };
            let (out, input) = conn.accept_bi().await?;
            (conn, out, input)
        } else {
            let conn = endpoint
                .connect_with(client, addr, "file.pigeonchat.local")?
                .await?;
            let (out, input) = conn.open_bi().await?;
            (conn, out, input)
        };
        let mut binding = [0; 32];
        conn.export_keying_material(&mut binding, b"EXPORTER-PigeonChat-Direct-v1", context)
            .map_err(|_| anyhow::anyhow!("无法绑定直连身份"))?;
        Ok((FilePipe::quic(conn, out, input), binding))
    }

    async fn server_quic(&self, endpoint: &quinn::Endpoint) -> Result<FilePipe> {
        let config = crate::peer::client_config(Some(&self.pin), Default::default(), FILE_QUIC)?;
        let conn = endpoint
            .connect_with(config, self.server_addr, "file.pigeonchat.local")?
            .await?;
        let (mut out, input) = conn.open_bi().await?;
        let _ = out.set_priority(-10);
        let mut proof = [0; 32];
        conn.export_keying_material(&mut proof, FILE_EXPORTER, self.g.ticket.as_bytes())
            .map_err(|_| anyhow::anyhow!("无法绑定文件连接"))?;
        self.identify(&mut out, &proof).await?;
        Ok(FilePipe::quic(conn, out, input))
    }

    async fn identify(
        &self,
        out: &mut (impl tokio::io::AsyncWrite + Unpin),
        proof: &[u8],
    ) -> Result<()> {
        out.write_u128(self.g.ticket.as_u128()).await?;
        out.write_all(self.identity.public_key()).await?;
        out.write_all(&self.identity.sign(proof)).await?;
        out.flush().await?;
        Ok(())
    }

    async fn connect_server(&self) -> Result<FilePipe> {
        let addr = self.server_addr;
        if let Some(address) = &self.wss {
            let mut tls = crate::peer::web_tls(addr, address, Some(&self.pin), FILE_ALPN).await?;
            let proof = tls.get_ref().1.export_keying_material(
                [0; 32],
                FILE_EXPORTER,
                Some(self.g.ticket.as_bytes()),
            )?;
            self.identify(&mut tls, &proof).await?;
            return Ok(FilePipe::tcp(tls));
        }
        if !self.g.quic_only
            && let Some(mut conn) = try_tcp(addr, &self.pin, FILE_ALPN).await?
        {
            let proof = tls_binding(&conn, FILE_EXPORTER, self.g.ticket.as_bytes())?;
            self.identify(&mut conn, &proof).await?;
            Ok(FilePipe::tcp(conn))
        } else {
            let endpoint = quinn::Endpoint::client(wildcard(addr).parse()?)?;
            self.server_quic(&endpoint).await
        }
    }

    async fn execute(&self, wait: oneshot::Receiver<Ready>) -> Result<()> {
        if let Some(url) = self.g.r2.as_ref().and_then(r2_url) {
            if self.g.route == Route::Download && self.save(None, Some(url.clone())).await? {
                // Acknowledge only after verifying and atomically publishing the file.
                self.control
                    .tx
                    .send((
                        Uuid::new_v4(),
                        FileRequest::Report {
                            ticket: self.g.ticket,
                            bytes: self.d.file.size,
                            done: true,
                        },
                    ))
                    .await
                    .map_err(|_| anyhow::anyhow!("连接中断，可重新授权续传"))?;
                return Ok(());
            }
            if self.g.route == Route::Upload {
                self.cloud_put(url).await?;
            }
        }
        ensure!(
            self.wss.is_none() || self.g.route != Route::Direct,
            "WSS 模式不允许文件直连"
        );
        let mut pipe = if self.g.route == Route::Direct {
            tokio::time::timeout(Duration::from_secs(12), self.direct(wait))
                .await
                .context("直连超时，请重试或双方确认中转")??
        } else {
            tokio::time::timeout(Duration::from_secs(10), self.connect_server())
                .await
                .context("文件连接超时，请检查 TCP 和 UDP 端口")??
        };
        if self.d.from.is_none() {
            self.send(&mut pipe.out, &mut pipe.input).await?;
        } else {
            self.save(Some(&mut pipe), None).await?;
        }
        if let Some(stopped) = pipe.stopped.take() {
            let _ = tokio::time::timeout(Duration::from_secs(2), stopped).await;
        }
        Ok(())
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
    async fn send(
        &self,
        out: &mut (impl tokio::io::AsyncWrite + Unpin),
        input: &mut (impl tokio::io::AsyncRead + Unpin),
    ) -> Result<()> {
        let size = self.d.file.size;
        let direct = self.g.route == Route::Direct;
        // The PUT already checked the source before transmitting. If the server
        // confirmed that exact object, do not reopen and hash it two more times.
        let ack = if self.g.route == Route::Upload && self.g.r2.is_some() {
            let (offset, sum) = read_prefix(input, size).await?;
            if offset == size {
                ensure!(hex::encode(sum) == self.d.file.sha256, "R2 文件校验失败");
                out.shutdown().await?;
                ensure!(input.read_u8().await? == 1, "对方尚未校验完成");
                return Ok(());
            }
            Some((offset, sum))
        } else {
            None
        };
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
        let (mut offset, sum) = match ack {
            Some(pair) => pair,
            None => read_prefix(input, size).await?,
        };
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
                    || self.control.pressure.voice.load(Ordering::Relaxed)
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
            self.file_meter[1].fetch_add(n as u64, Ordering::Relaxed);
            offset += n as u64;
            if last.elapsed().as_millis() >= 250 || offset == size {
                self.progress(offset, start, time, false);
                last = Instant::now();
            }
        }
        out.shutdown().await?;
        ensure!(input.read_u8().await? == 1, "对方尚未校验完成");
        Ok(())
    }
    async fn cloud_put(&self, url: reqwest::Url) -> Result<()> {
        use tokio::io::AsyncSeekExt;
        let Ok(client) = r2_upload_http() else {
            return Ok(());
        };
        let mut file = open_source(&self.d.path).await?;
        let size = self.d.file.size;
        {
            let _slot = HASH_SLOTS.acquire().await?;
            ensure!(
                file.metadata().await?.len() == size
                    && matches_hash(prefix(&mut file, size).await?, &self.d.file.sha256),
                "原文件内容已变化，请重新发送"
            );
            file.rewind().await?;
        }
        // The normal authenticated pipe handles verification and fallback.
        // Never put a presigned URL or an HTTP error containing it in UI events.
        let at = Instant::now();
        self.progress(0, 0, at, false);
        let slow = self.slow.clone();
        let voice = self.control.pressure.clone();
        let events = self.events.clone();
        let id = self.d.file.id;
        let ticket = self.g.ticket;
        let meter = self.file_meter.clone();
        let prev_sent = Arc::new(AtomicU64::new(0));
        let result = upload_object(client, url, file, &self.d.file, slow, voice, move |sent| {
            let prev = prev_sent.swap(sent, Ordering::Relaxed);
            let delta = sent.saturating_sub(prev);
            if delta > 0 {
                meter[1].fetch_add(delta, Ordering::Relaxed);
            }
            let _ = events.try_send(LinkEvent::Progress(Progress {
                id,
                ticket,
                bytes: sent,
                speed: (sent as f64 / at.elapsed().as_secs_f64().max(0.1)) as u64,
                error: None,
                saved: false,
            }));
        })
        .await;
        match result {
            Ok(r) if r.status().is_success() => {
                #[cfg(debug_assertions)]
                eprintln!("R2 PUT succeeded");
            }
            Ok(mut r) => {
                let status = r.status().as_u16();
                // Only surface known provider error codes. The XML may also
                // echo a signed request or a credential, so never log it.
                let body = r.chunk().await.ok().flatten().unwrap_or_default();
                let xml = String::from_utf8_lossy(&body);
                let kind = [
                    "SignatureDoesNotMatch",
                    "InvalidAccessKeyId",
                    "AccessDenied",
                    "ExpiredRequest",
                    "RequestTimeTooSkewed",
                    "InvalidRequest",
                    "InvalidArgument",
                    "InvalidToken",
                    "Unauthorized",
                    "BadDigest",
                ]
                .into_iter()
                .find(|s| xml.contains(s))
                .unwrap_or("other");
                eprintln!("R2 PUT HTTP {status} ({kind}), using the fallback transport");
            }
            Err(e) => eprintln!(
                "R2 PUT failed (timeout={}, connect={}), using the fallback transport",
                e.is_timeout(),
                e.is_connect()
            ),
        }
        Ok(())
    }

    async fn cloud_get(
        &self,
        url: reqwest::Url,
        file: &mut tokio::fs::File,
        mut hash: Hash,
        start: u64,
    ) -> Result<Hash> {
        let size = self.d.file.size;
        if start == size {
            return Ok(hash);
        }
        let duration = r2_timeout(&url);
        let mut req = r2_http()?.get(url).timeout(duration);
        if start > 0 {
            req = req.header(reqwest::header::RANGE, format!("bytes={start}-"));
        }
        let mut response = req.send().await?;
        ensure!(
            response.content_length() == Some(size - start)
                && if start == 0 {
                    response.status() == reqwest::StatusCode::OK
                } else {
                    response.status() == reqwest::StatusCode::PARTIAL_CONTENT
                },
            "R2 响应无效"
        );
        let at = Instant::now();
        let mut last = at;
        let mut offset = start;
        let mut output = tokio::io::BufWriter::with_capacity(256 * 1024, file);
        while let Some(buf) = response.chunk().await? {
            offset += buf.len() as u64;
            ensure!(offset <= size, "R2 响应无效");
            self.control.pressure.pace(&self.slow, buf.len()).await;
            output.write_all(&buf).await?;
            self.file_meter[0].fetch_add(buf.len() as u64, Ordering::Relaxed);
            hash.update(&buf);
            if last.elapsed() >= Duration::from_millis(250) {
                self.progress(offset, start, at, false);
                last = Instant::now();
            }
        }
        output.flush().await?;
        ensure!(
            offset == size && matches_hash(hash.clone(), &self.d.file.sha256),
            "R2 文件校验失败"
        );
        Ok(hash)
    }

    async fn save(
        &self,
        mut pipe: Option<&mut FilePipe>,
        cloud: Option<reqwest::Url>,
    ) -> Result<bool> {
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
        let initial = offset;
        let begin = Instant::now();
        if let Some(url) = cloud {
            match self.cloud_get(url, &mut file, hash, offset).await {
                Ok(checked) => {
                    hash = checked;
                }
                Err(_) => {
                    // Preserve only the pre-existing resumable prefix. A corrupt
                    // or truncated cloud response must never poison local retry.
                    file.flush().await?;
                    file.set_len(offset).await?;
                    return Ok(false);
                }
            }
        }
        if let Some(pipe) = pipe.as_mut() {
            let input = &mut pipe.input;
            send_prefix(&mut pipe.out, offset, &hash).await?;
            let time = Instant::now();
            let mut last = time;
            let start = offset;
            self.progress(offset, start, time, false);
            let mut buf = vec![0; CHUNK];
            while offset < size {
                let max = (size - offset).min(CHUNK as u64) as usize;
                let n = input
                    .read(&mut buf[..max])
                    .await
                    .context("下载中断，请重试续传")?;
                ensure!(n != 0, "文件长度不足，请重试");
                file.write_all(&buf[..n])
                    .await
                    .context("本机磁盘不足或无法写入")?;
                self.file_meter[0].fetch_add(n as u64, Ordering::Relaxed);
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
            ensure!(input.read(&mut [0; 1]).await? == 0, "收到超长文件");
        }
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
        self.progress(size, initial, begin, true);
        if let Some(pipe) = pipe {
            pipe.out.write_u8(1).await?;
            pipe.out.shutdown().await?;
        }
        if self.g.route == Route::Direct {
            self.control.op(FileRequest::Report {
                ticket: self.g.ticket,
                bytes: size,
                done: true,
            });
        }
        Ok(true)
    }
}

async fn upload_object(
    client: &reqwest::Client,
    url: reqwest::Url,
    file: tokio::fs::File,
    offer: &Offer,
    slow: Arc<AtomicBool>,
    voice: Arc<CloudPace>,
    progress: impl Fn(u64) + Clone + Send + 'static,
) -> reqwest::Result<reqwest::Response> {
    let size = offer.size;
    let at = Instant::now();
    let stream =
        futures_util::stream::try_unfold((file, 0u64, at), move |(mut f, offset, mut last)| {
            let (slow, voice, progress) = (slow.clone(), voice.clone(), progress.clone());
            async move {
                if offset == size {
                    return Ok::<_, std::io::Error>(None);
                }
                let chunk = if voice.voice.load(Ordering::Relaxed) || slow.load(Ordering::Relaxed) {
                    8192
                } else {
                    CHUNK
                };
                let n = (size - offset).min(chunk as u64) as usize;
                let mut bytes = vec![0; n];
                f.read_exact(&mut bytes).await?;
                voice.pace(&slow, n).await;
                let sent = offset + n as u64;
                if last.elapsed() >= Duration::from_millis(250) || sent == size {
                    last = Instant::now();
                    progress(sent);
                }
                Ok(Some((bytes, (f, sent, last))))
            }
        });
    let mut request = client.put(url.clone());
    if url.query_pairs().any(|(name, value)| {
        name == "X-Amz-SignedHeaders" && value.split(';').any(|s| s == "x-amz-checksum-sha256")
    }) {
        request = request.header(
            "x-amz-checksum-sha256",
            r2_checksum(&offer.sha256).unwrap_or_default(),
        );
    }
    request
        .version(reqwest::Version::HTTP_11)
        .timeout(r2_timeout(&url))
        .header(reqwest::header::CONTENT_LENGTH, size)
        .header(reqwest::header::IF_NONE_MATCH, "*")
        .body(reqwest::Body::wrap_stream(stream))
        .send()
        .await
}

// The client-to-bucket link does not cross the server traffic shaper. Share
// one limiter between all cloud transfers for this session. Grow only when
// real traffic and the once-per-second call transport samples both permit it.
struct CloudPace {
    voice: AtomicBool,
    kbps: AtomicU32,
    bytes: AtomicU32,
    turn: tokio::sync::Mutex<()>,
}

impl Default for CloudPace {
    fn default() -> Self {
        Self {
            voice: AtomicBool::new(false),
            kbps: AtomicU32::new(1024),
            bytes: AtomicU32::new(0),
            turn: tokio::sync::Mutex::new(()),
        }
    }
}

impl CloudPace {
    fn sample(&self, extra_rtt_ms: u64, packets: u64, lost: u64) {
        let bytes = self.bytes.swap(0, Ordering::Relaxed);
        let prev = self.kbps.load(Ordering::Relaxed);
        let rate =
            if extra_rtt_ms >= 40 || (packets >= 10 && lost.saturating_mul(100) >= packets * 2) {
                256
            } else if extra_rtt_ms >= 18 || lost > 0 {
                (prev / 2).clamp(256, 1024)
            } else if bytes == 0 || !self.voice.load(Ordering::Relaxed) {
                1024
            } else if packets >= 8 && bytes >= prev * 75 {
                (prev + prev / 2).min(4096)
            } else {
                prev
            };
        self.kbps.store(rate, Ordering::Relaxed);
    }

    async fn pace(&self, slow: &AtomicBool, n: usize) {
        if !slow.load(Ordering::Relaxed) && !self.voice.load(Ordering::Relaxed) {
            return;
        }
        let _turn = self.turn.lock().await;
        let rate = if slow.load(Ordering::Relaxed) {
            256
        } else {
            self.kbps.load(Ordering::Relaxed)
        };
        tokio::time::sleep(Duration::from_secs_f64(n as f64 / (rate as f64 * 125.0))).await;
        self.bytes.fetch_add(n as u32, Ordering::Relaxed);
    }
}

fn r2_url(s: &R2Url) -> Option<reqwest::Url> {
    let url = reqwest::Url::parse(&s.0).ok()?;
    (url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && r2_host(url.host_str()?))
    .then_some(url)
}
fn r2_timeout(url: &reqwest::Url) -> Duration {
    Duration::from_secs(
        url.query_pairs()
            .find(|(k, _)| k == "X-Amz-Expires")
            .and_then(|(_, v)| v.parse::<u64>().ok())
            .unwrap_or(60)
            .clamp(30, 900),
    )
}
fn r2_http() -> Result<&'static reqwest::Client> {
    static HTTP: std::sync::LazyLock<reqwest::Result<reqwest::Client>> =
        std::sync::LazyLock::new(|| {
            reqwest::Client::builder()
                .https_only(true)
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(6))
                .read_timeout(Duration::from_secs(20))
                .build()
        });
    HTTP.as_ref()
        .map_err(|_| anyhow::anyhow!("R2 HTTPS 初始化失败"))
}
// Streaming PUT uploads must not set `ClientBuilder::read_timeout`: in reqwest,
// that timer starts immediately when `send()` is called and would abort any
// upload taking longer than the read timeout before response headers arrive.
// Per-request `.timeout(r2_timeout(&url))` bounds total upload lifetime instead.
fn r2_upload_http() -> Result<&'static reqwest::Client> {
    static HTTP: std::sync::LazyLock<reqwest::Result<reqwest::Client>> =
        std::sync::LazyLock::new(|| {
            reqwest::Client::builder()
                .https_only(true)
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(8))
                .tcp_keepalive(Duration::from_secs(30))
                .build()
        });
    HTTP.as_ref()
        .map_err(|_| anyhow::anyhow!("R2 HTTPS 初始化失败"))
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
    #[test]
    fn cloud_budget_responds_to_call_latency_and_loss() {
        let p = CloudPace::default();
        p.voice.store(true, Ordering::Relaxed);
        for _ in 0..8 {
            p.bytes.store(512000, Ordering::Relaxed);
            p.sample(1, 50, 0);
        }
        assert_eq!(p.kbps.load(Ordering::Relaxed), 4096);
        p.sample(20, 50, 0);
        assert_eq!(p.kbps.load(Ordering::Relaxed), 1024);
        p.sample(45, 50, 0);
        assert_eq!(p.kbps.load(Ordering::Relaxed), 256);
        p.sample(1, 50, 0);
        assert_eq!(p.kbps.load(Ordering::Relaxed), 1024);
        p.sample(1, 50, 2);
        assert_eq!(p.kbps.load(Ordering::Relaxed), 256);
    }

    #[tokio::test]
    async fn cloud_upload_paces_voice_and_preserves_signed_headers() -> Result<()> {
        use tokio::io::{AsyncBufReadExt, BufReader};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let url = reqwest::Url::parse(&format!(
            "http://{addr}/fixture?X-Amz-SignedHeaders=content-length%3Bhost%3Bif-none-match%3Bx-amz-checksum-sha256"
        ))?;
        assert!(r2_url(&R2Url(url.to_string())).is_none());
        let bytes = vec![0x72; CHUNK + 123];
        let size = bytes.len() as u64;
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("upload");
        tokio::fs::write(&path, &bytes).await?;
        let offer = describe(&path, Target::Room(3), Route::Upload, String::new()).await?;
        let checksum = r2_checksum(&offer.sha256).unwrap();
        let server = tokio::spawn(async move {
            let mut socket = BufReader::new(listener.accept().await?.0);
            let mut headers = String::new();
            loop {
                let n = socket.read_line(&mut headers).await?;
                ensure!(n > 0 && headers.len() < 8192);
                if headers.ends_with("\r\n\r\n") {
                    break;
                }
            }
            ensure!(headers.contains(&format!("x-amz-checksum-sha256: {checksum}\r\n")));
            let headers = headers.to_ascii_lowercase();
            ensure!(headers.starts_with("put /fixture?") && headers.contains(" http/1.1"));
            ensure!(headers.contains(&format!("content-length: {size}\r\n")));
            ensure!(headers.contains("if-none-match: *\r\n") && !headers.contains("chunked"));
            let mut got = vec![0; bytes.len()];
            socket.read_exact(&mut got).await?;
            ensure!(got == bytes);
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                .await?;
            Ok::<_, anyhow::Error>(())
        });
        let client = reqwest::Client::builder().no_proxy().build()?;
        let t = Instant::now();
        let result = upload_object(
            &client,
            url,
            tokio::fs::File::open(&path).await?,
            &offer,
            Default::default(),
            Arc::new(CloudPace {
                voice: AtomicBool::new(true),
                ..Default::default()
            }),
            |_| {},
        )
        .await;
        server.await??;
        assert!(result?.status().is_success() && t.elapsed() >= Duration::from_millis(240));
        Ok(())
    }

    #[tokio::test]
    async fn cloud_upload_handles_empty_regular_file_and_long_stream_without_read_timeout()
    -> Result<()> {
        use tokio::io::{AsyncBufReadExt, BufReader};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let url = reqwest::Url::parse(&format!(
            "http://{addr}/empty.txt?X-Amz-Expires=60&X-Amz-SignedHeaders=content-length%3Bhost%3Bif-none-match%3Bx-amz-checksum-sha256"
        ))?;
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("empty.txt");
        tokio::fs::write(&path, b"").await?;
        let offer = describe(&path, Target::Room(3), Route::Upload, String::new()).await?;
        assert_eq!(offer.size, 0);
        let checksum = r2_checksum(&offer.sha256).unwrap();
        let server = tokio::spawn(async move {
            let mut socket = BufReader::new(listener.accept().await?.0);
            let mut headers = String::new();
            loop {
                let n = socket.read_line(&mut headers).await?;
                ensure!(n > 0 && headers.len() < 8192);
                if headers.ends_with("\r\n\r\n") {
                    break;
                }
            }
            ensure!(headers.contains(&format!("x-amz-checksum-sha256: {checksum}\r\n")));
            let headers = headers.to_ascii_lowercase();
            ensure!(headers.contains("content-length: 0\r\n"));
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                .await?;
            Ok::<_, anyhow::Error>(())
        });
        let client = reqwest::Client::builder().no_proxy().build()?;
        let result = upload_object(
            &client,
            url,
            tokio::fs::File::open(&path).await?,
            &offer,
            Default::default(),
            Arc::new(CloudPace::default()),
            |_| {},
        )
        .await?;
        server.await??;
        assert!(result.status().is_success());
        assert!(r2_upload_http().is_ok());
        Ok(())
    }

    #[tokio::test]
    async fn file_tcp_pin_mismatch_does_not_select_quic() -> Result<()> {
        let (config, pin) = direct_config()?;
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let serve = tokio::spawn(async move {
            for _ in 0..2 {
                let (socket, _) = listener.accept().await.unwrap();
                let _ = acceptor.accept(socket).await;
            }
        });
        assert!(try_tcp(addr, &"0".repeat(64), DIRECT).await.is_err());
        assert!(try_tcp(addr, &pin, DIRECT).await?.is_some());
        serve.await?;
        Ok(())
    }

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
