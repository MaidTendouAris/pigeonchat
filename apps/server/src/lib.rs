mod community;
#[path = "../../console.rs"]
pub mod console;
mod outbound;
mod password;
mod protection;
mod store;
mod transfer;

use anyhow::{Context, Result, bail, ensure};
use community::{Community, name_value};
use password::ServerPassword;
use pigeon_protocol::*;
use protection::{Admission, Bucket, Decision, Protection};
pub use protection::{Retry, Security};
use ring::{
    digest,
    rand::{SecureRandom, SystemRandom},
    signature,
};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use serde::{Deserialize, Serialize};
use std::sync::atomic::Ordering::Relaxed;
use std::{
    fs,
    io::Write,
    net::SocketAddr,
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
pub use store::{Settings, Store};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::Semaphore,
};

#[derive(Serialize, Deserialize)]
struct TlsIdentity {
    certificate: Vec<u8>,
    private_key: Vec<u8>,
}

pub struct Server {
    guard: Arc<Protection>,
    directory: std::path::PathBuf,
    endpoint: Option<quinn::Endpoint>,
    web_tls: tokio_rustls::TlsAcceptor,
    origin_tls: tokio_rustls::TlsAcceptor,
    stopped: tokio::sync::watch::Sender<bool>,
    file_listener: Option<tokio::net::TcpListener>,
    file_tls: tokio_rustls::TlsAcceptor,
    maintenance: std::path::PathBuf,
    _update_lock: fs::File,
    community: Arc<Mutex<Community>>,
    _directory_lock: fs::File,
    files: transfer::Service,
    pub fingerprint: String,
    pub owner_token: Option<String>,
}

fn bind_transports(
    bind: SocketAddr,
    config: quinn::ServerConfig,
    file_tcp: bool,
) -> Result<(quinn::Endpoint, Option<tokio::net::TcpListener>)> {
    // Prefer a matching pair of ephemeral ports. A TCP port reservation
    // must never prevent the voice service from starting.
    for attempt in 1..=8 {
        let udp = quinn::Endpoint::server(config.clone(), bind)
            .context("Could not bind the QUIC UDP port")?;
        if !file_tcp {
            return Ok((udp, None));
        }
        match std::net::TcpListener::bind(udp.local_addr()?).and_then(|tcp| {
            tcp.set_nonblocking(true)?;
            tokio::net::TcpListener::from_std(tcp)
        }) {
            Ok(tcp) => return Ok((udp, Some(tcp))),
            Err(_) if bind.port() == 0 && attempt < 8 => continue,
            Err(e) => {
                eprintln!(
                    "TCP file port unavailable ({}). Using a separate QUIC connection for file transfers.",
                    console::diagnostic(&e.into())
                );
                return Ok((udp, None));
            }
        }
    }
    unreachable!()
}

impl Server {
    pub fn open(directory: &Path, bind: SocketAddr) -> Result<Self> {
        Self::open_instance(directory, bind, false)
    }

    pub fn open_backup_copy(directory: &Path) -> Result<Self> {
        for name in [
            "backup.complete",
            "community.sqlite3",
            "server.json",
            "tls.json",
        ] {
            ensure!(
                directory
                    .join(name)
                    .symlink_metadata()
                    .with_context(|| format!("Cannot access backup file {name}"))?
                    .is_file(),
                "Backup is missing {name}"
            );
        }
        Self::open_instance(directory, "127.0.0.1:0".parse()?, true)
    }

    fn open_instance(directory: &Path, bind: SocketAddr, check_backup: bool) -> Result<Self> {
        fs::create_dir_all(directory)?;
        let update_lock = lock_updates(directory)?;
        let maintenance = directory.join("maintenance.request");
        ensure!(
            !maintenance.try_exists()?,
            "Maintenance mode is active. Run 'resume' locally before starting the server."
        );
        let directory_lock = lock_data_directory(directory)?;
        if check_backup {
            // Reconciliation during normal startup could mask a missing or corrupt blob.
            Self::verify_storage(directory)?;
        }
        let settings = Settings::load(directory)?;
        let guard = Protection::new(settings.security);
        let tls = TlsIdentity::load(directory)?;
        let fingerprint = hex::encode(digest::digest(&digest::SHA256, &tls.certificate));
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut crypto = rustls::ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(tls.certificate)],
                PrivatePkcs8KeyDer::from(tls.private_key).into(),
            )?;
        crypto.alpn_protocols = vec![files::FILE_ALPN.to_vec()];
        let file_tls = tokio_rustls::TlsAcceptor::from(Arc::new(crypto.clone()));
        crypto.alpn_protocols = vec![b"http/1.1".to_vec()];
        let web_tls = tokio_rustls::TlsAcceptor::from(Arc::new(crypto.clone()));
        crypto.alpn_protocols = vec![wire::CONTROL_ALPN.to_vec(), files::FILE_ALPN.to_vec()];
        let origin_tls = tokio_rustls::TlsAcceptor::from(Arc::new(crypto.clone()));
        crypto.alpn_protocols = vec![ALPN.to_vec(), files::FILE_QUIC.to_vec()];
        let mut config = quinn::ServerConfig::with_crypto(Arc::new(
            quinn::crypto::rustls::QuicServerConfig::try_from(crypto)?,
        ));
        config
            .transport_config(Arc::new(transport()))
            .max_incoming(guard.config.handshakes as usize * 4)
            .incoming_buffer_size(32 * 1024)
            .incoming_buffer_size_total(4 * 1024 * 1024)
            .migration(!guard.config.proxied());
        // An ephemeral bind must also choose the same number for UDP and TCP.
        let store = Store::open(&directory.join("community.sqlite3"), settings.history_days)?;
        let (endpoint, file_listener) = if store.access()?.text_transport == TextTransport::Wss {
            let tcp = std::net::TcpListener::bind(bind).context("Could not bind the WSS port")?;
            tcp.set_nonblocking(true)?;
            (None, Some(tokio::net::TcpListener::from_std(tcp)?))
        } else {
            let (udp, tcp) = bind_transports(bind, config, guard.config.file_tcp)?;
            (Some(udp), tcp)
        };
        let owner_token = store.bootstrap()?;
        let file_summary = Arc::new(Mutex::new(transfer::FileSummary::default()));
        let community = Arc::new(Mutex::new(Community::new(
            store,
            settings.name,
            file_summary.clone(),
            guard.clone(),
        )?));
        // Sample before the first login, even if the accept loop is busy.
        if let Ok(free) = files::free_space(directory) {
            community.lock().unwrap().disk_low = free < files::mib(guard.config.disk_reserve_mib);
        }
        let files = transfer::Service::open(
            directory,
            settings.history_days,
            &community,
            file_listener.is_none(),
            file_summary,
        );
        Ok(Self {
            guard,
            directory: directory.to_owned(),
            maintenance,
            _update_lock: update_lock,
            files,
            endpoint,
            web_tls,
            origin_tls,
            stopped: tokio::sync::watch::channel(false).0,
            file_listener,
            file_tls,
            community,
            _directory_lock: directory_lock,
            fingerprint,
            owner_token,
        })
    }

    pub fn clear_password(directory: &Path) -> Result<()> {
        let database = directory.join("community.sqlite3");
        ensure!(database.is_file(), "Server database not found");
        let _update_lock = lock_updates(directory)?;
        let _directory_lock = lock_data_directory(directory)?;
        let settings = Settings::load(directory)?;
        Store::open(&database, settings.history_days)?.set_server_password("local-console", None)
    }

    pub fn set_max_sessions(directory: &Path, limit: u32) -> Result<()> {
        ensure!(
            (1..=MAX_SESSIONS).contains(&limit),
            "Session limit must be between 1 and {MAX_SESSIONS}"
        );
        let database = directory.join("community.sqlite3");
        ensure!(database.is_file(), "Server database not found");
        let _update_lock = lock_updates(directory)?;
        let _directory_lock = lock_data_directory(directory)?;
        // Change only the selected metadata, without running startup retention.
        Store::maintenance_store(&database, 0)?.set_max_sessions("local-console", limit)
    }

    pub fn set_text_transport(directory: &Path, transport: TextTransport) -> Result<()> {
        let _update = lock_updates(directory)?;
        let _lock = lock_data_directory(directory)?;
        let store = Store::maintenance_store(&directory.join("community.sqlite3"), 0)?;
        let mut access = store.access()?;
        access.text_transport = transport;
        store.save_access("local-console", access)
    }

    pub fn is_wss(&self) -> bool {
        self.endpoint.is_none()
    }

    async fn accept_quic(&self) -> Option<quinn::Incoming> {
        match &self.endpoint {
            Some(ep) => ep.accept().await,
            None => std::future::pending().await,
        }
    }

    pub fn startup_limits(&self) -> (u32, &Security) {
        (
            self.community.lock().unwrap().max_sessions(),
            &self.guard.config,
        )
    }

    pub fn local_addr(&self) -> Result<SocketAddr> {
        Ok(match &self.endpoint {
            Some(ep) => ep.local_addr()?,
            None => self
                .file_listener
                .as_ref()
                .context("No active WSS listener")?
                .local_addr()?,
        })
    }

    pub fn file_tcp_enabled(&self) -> bool {
        self.endpoint.is_some() && self.file_listener.is_some()
    }

    async fn accept_tcp(&self) -> std::io::Result<(tokio::net::TcpStream, SocketAddr)> {
        match &self.file_listener {
            Some(listener) => listener.accept().await,
            None => std::future::pending().await,
        }
    }

    pub async fn serve(&self) {
        let history = Arc::new(HistoryPacer::default());
        let mut jobs = tokio::task::JoinSet::new();
        let mut maintenance = tokio::time::interval(Duration::from_secs(1));
        maintenance.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut maintenance_ticks: u64 = 0;
        let mut stop = self.stopped.subscribe();
        let mut web = tokio::task::JoinSet::new();
        loop {
            tokio::select! {
                _=async {let _=stop.wait_for(|v| *v).await;}=>break,
                Some(_)=web.join_next(),if !web.is_empty()=>{},
                Ok((socket, addr)) = self.accept_tcp() => {
                    if self.is_wss(){
                        let Decision::Allow(permit)=self.guard.begin(addr.ip(),true,true) else {continue};
                        let tls=self.web_tls.clone();
                        let inner=self.origin_tls.clone();
                        let community=self.community.clone();
                        let files=self.files.clone();
                        let history=history.clone();
                        web.spawn(async move {
                            let guard=permit.guard.clone();
                            let expires=tokio::time::Instant::now()+Duration::from_secs(12);
                            let result=async {
                                socket.set_nodelay(true)?;
                                let stream=tokio::time::timeout_at(expires,async {
                                    let ws=wire::accept_ws(tls.accept(socket).await?).await?;
                                    Ok::<_,anyhow::Error>(inner.accept(ws).await?)
                                }).await??;
                                let crypto=stream.get_ref().1;
                                if crypto.alpn_protocol()==Some(files::FILE_ALPN) {
                                    ensure!(guard.file_grants.load(Relaxed),"未授权文件连接");
                                    return tokio::time::timeout_at(expires,files.accept_tls(stream)).await?;
                                }
                                ensure!(crypto.alpn_protocol()==Some(wire::CONTROL_ALPN),"WSS 协议不匹配");
                                let binding=crypto.export_keying_material([0;32],b"pigeonchat/1 identity",Some(AUTH_CONTEXT))?;
                                let wire=wire::web_session(stream,addr,binding,None);
                                serve_control(wire,community,permit,files,history,expires).await
                            }.await;
                            if result.is_err(){guard.counters.rejected.fetch_add(1,Relaxed);}
                        });
                        continue;
                    }
                    if !self.guard.file_grants.load(Relaxed) {
                        self.guard.counters.rejected.fetch_add(1, Relaxed);
                        continue;
                    }
                    let Decision::Allow(permit) = self.guard.begin(addr.ip(), true, true) else { continue };
                    let tls = self.file_tls.clone();
                    let files = self.files.clone();
                    let Ok(runtime) = files::file_runtime() else { continue };
                    runtime.spawn(async move {
                        if !matches!(tokio::time::timeout(Duration::from_secs(6), files.accept_tcp(tls, socket)).await, Ok(Ok(()))) {
                            permit.guard.counters.tcp_errors.fetch_add(1, Relaxed);
                        }
                    });
                }
                incoming = self.accept_quic() => {
                    let Some(incoming) = incoming else { break };
                    let permit = match self.guard.begin(incoming.remote_address().ip(), false, incoming.remote_address_validated()) {
                        Decision::Allow(p) => p,
                        Decision::Retry => { let _ = incoming.retry(); continue; }
                        Decision::Drop => { incoming.ignore(); continue; }
                    };
                    let community = self.community.clone();
                    let files=self.files.clone();
                    let history = history.clone();
                    tokio::spawn(async move {
                        let guard = permit.guard.clone();
                        if session(incoming, community, permit, files, history).await.is_err() {
                            guard.counters.rejected.fetch_add(1, Relaxed);
                        }
                    });
                }
                _ = maintenance.tick() => {
                    maintenance_ticks = maintenance_ticks.wrapping_add(1);
                    let disk_low = if maintenance_ticks.is_multiple_of(10) && self.guard.config.disk_reserve_mib > 0 {
                        let path = self.directory.clone();
                        let min = files::mib(self.guard.config.disk_reserve_mib);
                        tokio::task::spawn_blocking(move || files::free_space(&path).map(|n| n < min)).await.ok().and_then(Result::ok)
                    } else { None };
                    let (online, low, drained) = {
                        let mut c = self.community.lock().expect("community lock");
                        if let Some(low) = disk_low { c.disk_low = low; }
                        c.sample_telemetry();
                        (c.online_count(), c.disk_low, self.maintenance.try_exists().is_ok_and(|enabled| c.drain(enabled)))
                    };
                    if maintenance_ticks.is_multiple_of(60) {
                        self.guard.report(online, low);
                        if jobs.is_empty() {
                            let c = self.community.clone();
                            let path = self.directory.clone();
                            jobs.spawn_blocking(move || Community::housekeeping(c, path, maintenance_ticks.is_multiple_of(3600)));
                        }
                    }
                    if drained {
                        println!("All sessions have ended. Shutting down for maintenance.");
                        break;
                    }
                }
                Some(result) = jobs.join_next(), if !jobs.is_empty() => {
                    if !matches!(result, Ok(Ok(()))) {
                        eprintln!("Background database maintenance failed. Check the disk and database.");
                    }
                }
            }
        }
    }

    pub async fn shutdown(&self) {
        self.community
            .lock()
            .expect("community lock")
            .touch_online_last_seen();
        self.files.shutdown().await;
        self.stopped.send_replace(true);
        if let Some(ep) = &self.endpoint {
            ep.close(1u8.into(), "服务器已停止".as_bytes());
            ep.wait_idle().await;
        }
    }
}

fn lock_updates(directory: &Path) -> Result<fs::File> {
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(directory.join("update.lock"))?;
    lock.try_lock()
        .context("The server is running or an upgrade is in progress")?;
    Ok(lock)
}

fn lock_data_directory(directory: &Path) -> Result<fs::File> {
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(directory.join("server.lock"))?;
    lock.try_lock().context(
        "Another server is using this data directory or the filesystem does not support locking",
    )?;
    Ok(lock)
}

impl TlsIdentity {
    fn load(directory: &Path) -> Result<Self> {
        let path = directory.join("tls.json");
        match fs::read(&path) {
            Ok(data) => serde_json::from_slice(&data)
                .context("Could not read the server TLS certificate and private key from tls.json"),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let generated =
                    rcgen::generate_simple_self_signed(vec!["pigeonchat.local".into()])?;
                let identity = Self {
                    certificate: generated.cert.der().to_vec(),
                    private_key: generated.signing_key.serialize_der(),
                };
                let mut options = fs::OpenOptions::new();
                options.create_new(true).write(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    options.mode(0o600);
                }
                let mut file = options.open(&path)?;
                if let Err(error) = file
                    .write_all(&serde_json::to_vec(&identity)?)
                    .and_then(|_| file.sync_all())
                {
                    drop(file);
                    let _ = fs::remove_file(path);
                    return Err(error.into());
                }
                Ok(identity)
            }
            Err(error) => Err(error.into()),
        }
    }
}

struct Credentials {
    device: Option<Option<String>>,
    id: MemberId,
    key: Vec<u8>,
    name: String,
    member_tools: bool,
    activity: bool,
    tools: bool,
    files: bool,
    channel_media: bool,
    r2_sha256: bool,
    password: Option<String>,
    invite: Option<String>,
    initial_channel: Option<ChannelId>,
    handshake_in_bytes: usize,
    handshake_out_bytes: usize,
}

async fn authenticate(
    connection: &SessionConnection,
    out: &mut ControlWriter,
    input: &mut ControlReader,
) -> Result<Credentials> {
    let (
        ClientFrame::Hello {
            version,
            app_version,
            member_tools,
            activity,
            tools,
            files,
            channel_media,
            r2_sha256,
        },
        hello_bytes,
    ) = receive_limited(input, 4096).await?
    else {
        bail!("缺少协议版本")
    };
    let build = ServerBuild::local();
    ensure!(
        build.matches_client(version, &app_version),
        "协议版本不匹配。服务端需要协议 v{}，客户端使用协议 v{}。",
        build.protocol,
        version
    );
    ensure!(
        !matches!(connection,SessionConnection::Quic(q) if q.max_datagram_size().is_none()),
        "连接不支持语音数据报"
    );
    let mut nonce = [0u8; 32];
    SystemRandom::new()
        .fill(&mut nonce)
        .map_err(|_| anyhow::anyhow!("无法生成认证挑战"))?;
    let challenge_bytes = send_sized(
        out,
        &ServerFrame::Challenge {
            nonce: nonce.to_vec(),
            server: Some(build),
        },
    )
    .await?;
    let (frame, auth_bytes) = receive_limited(input, 8192).await?;
    let (public_key, signature, name, password, invite, initial_channel, device) = match frame {
        ClientFrame::Authenticate {
            public_key,
            signature,
            name,
            password,
            invite,
            initial_channel,
        } => (
            public_key,
            signature,
            name,
            password,
            invite,
            initial_channel,
            None,
        ),
        ClientFrame::BotAuthenticate {
            public_key,
            signature,
            name,
            password,
            pair,
        } => (
            public_key,
            signature,
            name,
            password,
            None,
            None,
            Some(pair),
        ),
        _ => bail!("缺少身份认证"),
    };
    let mut payload = connection.auth_payload(&nonce)?;
    if let Some(code) = &device {
        payload = bot::device_proof(payload, code.as_deref())
    }
    ensure!(
        public_key.len() == 32 && signature.len() == 64,
        "身份签名格式无效"
    );
    signature::UnparsedPublicKey::new(&signature::ED25519, &public_key)
        .verify(&payload, &signature)
        .map_err(|_| anyhow::anyhow!("身份签名无法验证"))?;
    let id = hex::encode(digest::digest(&digest::SHA256, &public_key));
    Ok(Credentials {
        device,
        id,
        key: public_key,
        name: name_value(&name, MAX_NAME)?.into(),
        member_tools,
        activity,
        password,
        invite,
        tools,
        files,
        channel_media,
        r2_sha256,
        initial_channel,
        handshake_in_bytes: challenge_bytes,
        handshake_out_bytes: hello_bytes + auth_bytes,
    })
}

// ChatBudget controls the long-term allowance. A single admitted history page
// can still occupy hundreds of milliseconds on a 3 Mbps uplink. During voice,
// share one short-burst allowance across all readers, including other rooms.
#[derive(Default)]
struct HistoryPacer {
    next: tokio::sync::Mutex<Option<tokio::time::Instant>>,
    control: tokio::sync::Mutex<()>,
}

impl HistoryPacer {
    async fn write(
        &self,
        stream: &mut ControlWriter,
        bytes: &[u8],
        pace: bool,
        guard: &Protection,
    ) -> Result<usize> {
        const CHUNK: usize = 3072;
        const BYTES_PER_SEC: u64 = 192_000;
        let total = bytes.len();
        for part in bytes.chunks(CHUNK) {
            if pace {
                let mut next = self.next.lock().await;
                if let Some(at) = *next
                    && at > tokio::time::Instant::now()
                {
                    tokio::time::sleep_until(at).await;
                }
                *next = Some(
                    tokio::time::Instant::now()
                        + Duration::from_micros(part.len() as u64 * 1_000_000 / BYTES_PER_SEC),
                );
            }
            {
                let _turn = if pace {
                    None
                } else {
                    Some(self.control.lock().await)
                };
                while !guard.egress.reliable(part.len(), pace) {
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
            }
            tokio::time::timeout(Duration::from_secs(8), stream.write_all(part)).await??;
            guard
                .counters
                .control_tx
                .fetch_add(part.len() as u64, Relaxed);
        }
        Ok(total)
    }
}

async fn read_request(
    input: &mut ControlReader,
    bytes: &mut Bucket,
    guard: &Protection,
) -> Result<(ClientFrame, usize)> {
    // Keep idle users connected. Start a progress deadline once a frame begins.
    let mut header = [0u8; 4];
    input.read_exact(&mut header[..1]).await?;
    tokio::time::timeout(Duration::from_secs(8), async {
        input.read_exact(&mut header[1..]).await?;
        let size = u32::from_be_bytes(header) as usize;
        if !(1..=64 * 1024).contains(&size)
            || !bytes.take(Instant::now(), 64. * 1024., 128. * 1024., (size + 4) as f64)
        {
            guard.counters.control_limited.fetch_add(1, Relaxed);
            bail!("控制消息超出限制");
        }
        let mut payload = vec![0; size];
        input.read_exact(&mut payload).await?;
        guard
            .counters
            .control_rx
            .fetch_add((size + 4) as u64, Relaxed);
        Ok((
            serde_json::from_slice(&payload).context("控制消息格式无效")?,
            size + 4,
        ))
    })
    .await?
}

async fn session(
    incoming: quinn::Incoming,
    community: Arc<Mutex<Community>>,
    permit: Admission,
    files: transfer::Service,
    history: Arc<HistoryPacer>,
) -> Result<()> {
    let guard = permit.guard.clone();
    let deadline = Duration::from_secs(8);
    let expires = tokio::time::Instant::now() + deadline;
    let connection = tokio::time::timeout_at(expires, incoming.into_future()).await??;
    let (out, input) = tokio::time::timeout_at(expires, connection.accept_bi()).await??;
    let protocol = connection
        .handshake_data()
        .and_then(|data| data.downcast::<quinn::crypto::rustls::HandshakeData>().ok())
        .and_then(|data| data.protocol);
    if protocol.as_deref() == Some(files::FILE_QUIC) {
        ensure!(guard.file_grants.load(Relaxed), "没有可用的文件任务");
        // The file connection gets its own congestion controller and flow
        // control. It never enters the voice session or the community queue.
        return files::file_runtime()?
            .spawn(async move {
                tokio::time::timeout_at(expires, files.accept_quic(connection, out, input)).await?
            })
            .await?;
    }
    let _ = out.set_priority(10);
    serve_control(
        (
            SessionConnection::Quic(connection),
            Box::new(out),
            Box::new(input),
        ),
        community,
        permit,
        files,
        history,
        expires,
    )
    .await
}

async fn serve_control(
    (connection, mut out, mut input): (SessionConnection, ControlWriter, ControlReader),
    community: Arc<Mutex<Community>>,
    permit: Admission,
    files: transfer::Service,
    history: Arc<HistoryPacer>,
    expires: tokio::time::Instant,
) -> Result<()> {
    let guard = permit.guard.clone();
    let deadline = Duration::from_secs(8);
    let mut credentials =
        match tokio::time::timeout_at(expires, authenticate(&connection, &mut out, &mut input))
            .await
        {
            Ok(Ok(credentials)) => credentials,
            Ok(Err(error)) => {
                guard.counters.rejected.fetch_add(1, Relaxed);
                connection.close(3u8.into(), error.to_string().as_bytes());
                return Ok(());
            }
            Err(error) => {
                connection.close(3u8.into(), "身份认证超时".as_bytes());
                return Err(error.into());
            }
        };
    let checked = community.lock().expect("community lock").password.clone();
    if let Some(hash) = checked.clone() {
        let Some(password) = credentials.password.take() else {
            guard.counters.rejected.fetch_add(1, Relaxed);
            connection.close(3u8.into(), "此服务器需要密码".as_bytes());
            return Ok(());
        };
        let accepted = password_operation(
            guard.passwords.clone(),
            expires.saturating_duration_since(tokio::time::Instant::now()),
            move || hash.matches(&password),
        )
        .await;
        match accepted {
            Ok(true) => {}
            Ok(false) => {
                permit.failed();
                connection.close(3u8.into(), "服务器密码不正确".as_bytes());
                return Ok(());
            }
            _ => {
                guard.counters.rejected.fetch_add(1, Relaxed);
                connection.close(3u8.into(), "服务器密码校验繁忙，请稍后重试".as_bytes());
                return Ok(());
            }
        }
    }
    let mut permit = Some(permit);
    let mut expires = expires;
    if let Some(Some(code)) = &credentials.device {
        let pair = community.lock().unwrap().pair(
            code.clone(),
            bot::Device {
                label: credentials.name.clone(),
                fingerprint: credentials.id.clone(),
            },
        );
        let receiver = match pair {
            Ok(r) => r,
            Err(e) => {
                connection.close(3u8.into(), e.to_string().as_bytes());
                return Ok(());
            }
        };
        drop(permit.take());
        let approved = tokio::select! {
            _=connection.closed()=>false,
            reply=tokio::time::timeout(Duration::from_secs(300),receiver)=>matches!(reply,Ok(Ok(true))),
        };
        community.lock().unwrap().cancel_pair(code, &credentials.id);
        if !approved {
            connection.close(3u8.into(), "配对被取消或已过期".as_bytes());
            return Ok(());
        }
        expires = tokio::time::Instant::now() + deadline;
    }
    let (tx, mut rx) = outbound::channel(guard.clone());
    let mut id = credentials.id.clone();
    let mut negotiated = credentials.files;
    let admitted = {
        let mut community = community.lock().expect("community lock");
        if tokio::time::Instant::now() >= expires {
            Err(anyhow::anyhow!("身份认证超时"))
        } else if community.password == checked {
            community.prepare_login(&mut credentials).and_then(|()| {
                id = credentials.id.clone();
                negotiated = credentials.files;
                community.admit(credentials, connection.clone(), tx)
            })
        } else {
            Err(anyhow::anyhow!("服务器密码已更改，请重试"))
        }
    };
    let (voice_id, counters) = match admitted {
        Ok(pair) => pair,
        Err(error) => {
            if error.is::<store::InvalidInvite>()
                && let Some(ref permit) = permit
            {
                permit.failed();
            }
            guard.counters.rejected.fetch_add(1, Relaxed);
            let reason = if error.downcast_ref::<rusqlite::Error>().is_some() {
                eprintln!(
                    "admission database failure: {}",
                    console::diagnostic(&error)
                );
                "服务器暂时无法验证身份".into()
            } else {
                error.to_string()
            };
            connection.close(3u8.into(), reason.as_bytes());
            return Ok(());
        }
    };
    drop(permit);
    guard.counters.accepted.fetch_add(1, Relaxed);

    let control_counters = counters.clone();
    let control = async {
        let mut bytes = Bucket::default();
        let mut last = Instant::now();
        let mut count = 0;
        loop {
            let (
                ClientFrame::Request {
                    id: request,
                    mut command,
                },
                wire_bytes,
            ) = read_request(&mut input, &mut bytes, &guard).await?
            else {
                bail!("认证后仅接受请求");
            };
            let is_keepalive = match &command {
                Command::ReportTelemetry { .. } => true,
                Command::SetAudio {
                    mic_muted,
                    deafened,
                } => community
                    .lock()
                    .expect("community lock")
                    .is_keepalive_audio_probe(&id, voice_id, *mic_muted, *deafened),
                _ => false,
            };
            control_counters.record_control_out(wire_bytes, is_keepalive);
            if is_keepalive {
                control_counters.mark_keepalive_request(request);
            }
            if last.elapsed() >= Duration::from_secs(1) {
                last = Instant::now();
                count = 0;
            }
            count += 1;
            if count > 40 {
                guard.counters.control_limited.fetch_add(1, Relaxed);
                bail!("控制请求过于频繁");
            }
            if !is_keepalive
                && !community
                    .lock()
                    .unwrap()
                    .allow_work(&id, voice_id, request, &command)
            {
                continue;
            }
            if let Command::Files { request: op } = command {
                let active_file_op = matches!(
                    *op,
                    files::FileRequest::Publish(_)
                        | files::FileRequest::Accept { .. }
                        | files::FileRequest::Remove { .. }
                        | files::FileRequest::Cancel { .. }
                        | files::FileRequest::Configure { .. }
                        | files::FileRequest::Clean { .. }
                        | files::FileRequest::StopAll
                        | files::FileRequest::R2(_)
                );
                if active_file_op {
                    community
                        .lock()
                        .expect("community lock")
                        .touch_activity(&id, voice_id);
                }
                if !negotiated || !files.submit(&id, voice_id, request, op) {
                    community
                        .lock()
                        .expect("community lock")
                        .file_error(&id, voice_id, request);
                }
            } else if let Command::SetServerPassword { password } = command {
                let owner = {
                    let mut c = community.lock().expect("community lock");
                    c.touch_activity(&id, voice_id);
                    c.is_owner_session(&id, voice_id)
                };
                let hash = match (owner, password) {
                    (true, Some(password)) => {
                        password_operation(guard.changes.clone(), deadline, move || {
                            ServerPassword::hash(&password)
                        })
                        .await
                        .and_then(|result| result.map(Some))
                    }
                    (true, None) => Ok(None),
                    (false, _) => Err(anyhow::anyhow!("只有服主可以修改服务器密码")),
                };
                community
                    .lock()
                    .expect("community lock")
                    .password_request(&id, voice_id, request, hash);
            } else if let Command::SearchHistory {
                scope,
                channel,
                query,
                before,
            } = command
            {
                let query = query.trim().to_owned();
                let slot = guard.searches.clone().try_acquire_owned();
                let reader = {
                    let mut c = community.lock().expect("community lock");
                    c.touch_activity(&id, voice_id);
                    slot.context("检索繁忙，请稍后重试").and_then(|slot| {
                        c.search_reader(&id, voice_id, channel, &query, scope).map(
                            |(reader, epoch, channels, name)| {
                                (reader, epoch, channels, name, slot, id.clone())
                            },
                        )
                    })
                };
                let result = match reader {
                    Ok((reader, epoch, channels, name, slot, actor)) => {
                        tokio::task::spawn_blocking(move || {
                            let _slot = slot;
                            let (messages, more) = reader.find_posts(
                                &channels,
                                before,
                                &query,
                                scope,
                                Some((&name, &actor)),
                            )?;
                            Ok((
                                ServerFrame::SearchResults {
                                    request: pigeon_protocol::bot::is_bot(&actor)
                                        .then_some(request),
                                    scope,
                                    channel,
                                    query,
                                    before,
                                    messages,
                                    more,
                                },
                                epoch,
                            ))
                        })
                        .await?
                    }
                    Err(error) => Err(error),
                };
                community
                    .lock()
                    .expect("community lock")
                    .finish_search(&id, voice_id, request, result);
            } else {
                let job = community.lock().expect("community lock").password_job(
                    &id,
                    voice_id,
                    &mut command,
                );
                let proof = match job {
                    Ok(Some(job)) => {
                        password_operation(guard.changes.clone(), deadline, move || job.run())
                            .await
                            .and_then(|value| value)
                    }
                    Ok(None) => Ok(community::Proof::None),
                    Err(error) => Err(error),
                };
                community
                    .lock()
                    .expect("community lock")
                    .request(&id, voice_id, request, command, proof);
            }
        }
    };
    let writer_counters = counters.clone();
    let writer = async {
        while let Some(item) = rx.recv().await {
            let (written, is_keepalive) = match item {
                outbound::Item::Snapshot(dirty) => {
                    let slot = guard.snapshots.acquire().await?;
                    let state = {
                        let c = community.lock().unwrap();
                        dirty.store(false, std::sync::atomic::Ordering::Release);
                        c.current_snapshot(&id, voice_id)?
                    };
                    let bytes = encode_snapshot(state)?;
                    // A separate pool avoids waiting for data queued behind this
                    // snapshot. Bound the number of encoders waiting for space.
                    let _bytes = guard
                        .snapshot_bytes
                        .acquire_many(bytes.len() as u32)
                        .await?;
                    drop(slot);
                    (history.write(&mut out, &bytes, false, &guard).await?, false)
                }
                outbound::Item::Data {
                    bytes,
                    history: bulk,
                    result,
                    _permits,
                } => {
                    let keep = result.is_some_and(|id| writer_counters.take_keepalive_reply(id));
                    let pace = bulk && community.lock().unwrap().voice_active();
                    (history.write(&mut out, &bytes, pace, &guard).await?, keep)
                }
            };
            writer_counters.record_control_in(written, is_keepalive);
        }
        Ok(())
    };
    let media = async {
        let mut packets = Bucket::default();
        loop {
            let datagram = connection.read_datagram().await?;
            if !packets.take(Instant::now(), 100., 100., 1.) {
                guard.counters.media_limited.fetch_add(1, Relaxed);
                bail!("语音数据报过于频繁");
            }
            if let Some(frame) = Voice::decode(datagram) {
                community
                    .lock()
                    .expect("community lock")
                    .relay(&id, voice_id, frame);
            }
        }
    };
    let result: Result<()> = tokio::select! { result = control => result, result = writer => result, result = media => result };
    community
        .lock()
        .expect("community lock")
        .leave(&id, voice_id);
    // The transport reports ordinary peer disconnects as errors.
    if connection.close_reason().is_some() {
        return Ok(());
    }
    let (code, reason) = result.as_ref().map_or_else(
        |error| (3u8, error.to_string()),
        |_| (0, "session ended".into()),
    );
    connection.close(code.into(), reason.as_bytes());
    result
}

async fn password_operation<T: Send + 'static>(
    slots: Arc<Semaphore>,
    deadline: Duration,
    operation: impl FnOnce() -> T + Send + 'static,
) -> Result<T> {
    tokio::time::timeout(deadline, async move {
        let permit = slots.acquire_owned().await?;
        let result = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            operation()
        })
        .await?;
        Ok(result)
    })
    .await
    .context("服务器密码校验繁忙，请稍后重试")?
}
