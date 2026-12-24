mod community;
mod password;
mod store;
mod transfer;

use anyhow::{Context, Result, bail, ensure};
use community::{Community, name_value};
use password::ServerPassword;
use pigeon_protocol::*;
use ring::{
    digest,
    rand::{SecureRandom, SystemRandom},
    signature,
};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    net::SocketAddr,
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
pub use store::{Settings, Store};
use tokio::sync::{Semaphore, mpsc};

#[derive(Serialize, Deserialize)]
struct TlsIdentity {
    certificate: Vec<u8>,
    private_key: Vec<u8>,
}

pub struct Server {
    endpoint: quinn::Endpoint,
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
) -> Result<(quinn::Endpoint, Option<tokio::net::TcpListener>)> {
    // Prefer a matching pair of ephemeral ports. A TCP port reservation
    // must never prevent the voice service from starting.
    for attempt in 1..=8 {
        let udp =
            quinn::Endpoint::server(config.clone(), bind).context("无法绑定 QUIC UDP 监听端口")?;
        match std::net::TcpListener::bind(udp.local_addr()?).and_then(|tcp| {
            tcp.set_nonblocking(true)?;
            tokio::net::TcpListener::from_std(tcp)
        }) {
            Ok(tcp) => return Ok((udp, Some(tcp))),
            Err(_) if bind.port() == 0 && attempt < 8 => continue,
            Err(e) => {
                eprintln!("文件 TCP 端口不可用，文件将使用独立 QUIC 连接：{e}");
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
                directory.join(name).symlink_metadata()?.is_file(),
                "备份缺少 {name}"
            );
        }
        Self::open_instance(directory, "127.0.0.1:0".parse()?, true)
    }

    fn open_instance(directory: &Path, bind: SocketAddr, check_backup: bool) -> Result<Self> {
        fs::create_dir_all(directory)?;
        let update_lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(directory.join("update.lock"))?;
        update_lock.try_lock().context("服务端正在运行或升级中")?;
        let maintenance = directory.join("maintenance.request");
        ensure!(
            !maintenance.try_exists()?,
            "已进入维护模式，请在本机执行 resume 后再启动"
        );
        let directory_lock = lock_data_directory(directory)?;
        if check_backup {
            // Reconciliation during normal startup could mask a missing or corrupt blob.
            Self::verify_storage(directory)?;
        }
        let settings = Settings::load(directory)?;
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
        crypto.alpn_protocols = vec![ALPN.to_vec(), files::FILE_QUIC.to_vec()];
        let mut config = quinn::ServerConfig::with_crypto(Arc::new(
            quinn::crypto::rustls::QuicServerConfig::try_from(crypto)?,
        ));
        config.transport_config(Arc::new(transport()));
        // An ephemeral bind must also choose the same number for UDP and TCP.
        let (endpoint, file_listener) = bind_transports(bind, config)?;
        let store = Store::open(&directory.join("community.sqlite3"), settings.history_days)?;
        let owner_token = store.bootstrap()?;
        let file_summary = Arc::new(Mutex::new(transfer::FileSummary::default()));
        let community = Arc::new(Mutex::new(Community::new(
            store,
            settings.name,
            file_summary.clone(),
        )?));
        let files = transfer::Service::open(
            directory,
            settings.history_days,
            &community,
            file_listener.is_none(),
            file_summary,
        );
        Ok(Self {
            maintenance,
            _update_lock: update_lock,
            files,
            endpoint,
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
        ensure!(database.is_file(), "找不到服务器数据库");
        let _directory_lock = lock_data_directory(directory)?;
        let settings = Settings::load(directory)?;
        Store::open(&database, settings.history_days)?.set_server_password("local-console", None)
    }

    pub fn local_addr(&self) -> Result<SocketAddr> {
        Ok(self.endpoint.local_addr()?)
    }

    pub fn file_tcp_enabled(&self) -> bool {
        self.file_listener.is_some()
    }

    async fn accept_tcp(&self) -> std::io::Result<(tokio::net::TcpStream, SocketAddr)> {
        match &self.file_listener {
            Some(listener) => listener.accept().await,
            None => std::future::pending().await,
        }
    }

    pub async fn serve(&self) {
        let limit = Arc::new(Semaphore::new(MAX_SESSIONS + 16));
        let handshakes = Arc::new(Semaphore::new(32));
        let password_checks = Arc::new(Semaphore::new(4));
        let history = Arc::new(HistoryPacer::default());
        let mut cleanup = tokio::time::interval(Duration::from_secs(3600));
        let mut maintenance = tokio::time::interval(Duration::from_secs(1));
        let mut maintenance_ticks: u64 = 0;
        loop {
            tokio::select! {
                Ok((socket, _)) = self.accept_tcp() => {
                    let Ok(permit) = handshakes.clone().try_acquire_owned() else { continue };
                    let tls = self.file_tls.clone();
                    let files = self.files.clone();
                    let Ok(runtime) = files::file_runtime() else { continue };
                    runtime.spawn(async move {
                        let _permit = permit;
                        let _ = tokio::time::timeout(Duration::from_secs(6), files.accept_tcp(tls, socket)).await;
                    });
                }
                incoming = self.endpoint.accept() => {
                    let Some(incoming) = incoming else { break };
                    let Ok(permit) = limit.clone().try_acquire_owned() else {
                        incoming.refuse();
                        continue;
                    };
                    let community = self.community.clone();
                    let files=self.files.clone();
                    let password_checks = password_checks.clone();
                    let history = history.clone();
                    tokio::spawn(async move {
                        let _permit = permit;
                        if let Err(error) = session(incoming, community, password_checks, files, history).await {
                            eprintln!("connection closed: {error}");
                        }
                    });
                }
                _ = maintenance.tick() => {
                    maintenance_ticks = maintenance_ticks.wrapping_add(1);
                    let mut c = self.community.lock().expect("community lock");
                    c.sample_telemetry();
                    if maintenance_ticks.is_multiple_of(60) {
                        c.touch_online_last_seen();
                    }
                    if let Ok(enabled) = self.maintenance.try_exists() && c.drain(enabled) {
                        println!("维护模式已清空在线会话，正在停服");
                        break;
                    }
                }
                _ = cleanup.tick() => {
                    if let Err(error) = self.community.lock().expect("community lock").prune() {
                        eprintln!("history cleanup failed: {error}");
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
        self.endpoint.close(1u8.into(), "服务器已停止".as_bytes());
        self.endpoint.wait_idle().await;
    }
}

fn lock_data_directory(directory: &Path) -> Result<fs::File> {
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(directory.join("server.lock"))?;
    lock.try_lock()
        .context("此数据目录正在被另一个服务端使用，或文件系统不支持锁定")?;
    Ok(lock)
}

impl TlsIdentity {
    fn load(directory: &Path) -> Result<Self> {
        let path = directory.join("tls.json");
        match fs::read(&path) {
            Ok(data) => serde_json::from_slice(&data).context("读取服务端 TLS 证书和私钥"),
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
    initial_channel: Option<ChannelId>,
    handshake_in_bytes: usize,
    handshake_out_bytes: usize,
}

async fn authenticate(
    connection: &quinn::Connection,
    out: &mut quinn::SendStream,
    input: &mut quinn::RecvStream,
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
    ) = receive_sized(input).await?
    else {
        bail!("缺少协议版本")
    };
    let build = ServerBuild::local();
    ensure!(
        build.matches_client(version, &app_version),
        "版本不匹配，请使用前两位版本匹配服务端 {} 的客户端（协议 v{}）或联系服主。",
        build.release,
        build.protocol
    );
    ensure!(
        connection.max_datagram_size().is_some(),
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
    let (
        ClientFrame::Authenticate {
            public_key,
            signature,
            name,
            password,
            initial_channel,
        },
        auth_bytes,
    ) = receive_sized(input).await?
    else {
        bail!("缺少身份认证");
    };
    ensure!(
        public_key.len() == 32 && signature.len() == 64,
        "身份签名格式无效"
    );
    signature::UnparsedPublicKey::new(&signature::ED25519, &public_key)
        .verify(&auth_payload(connection, &nonce)?, &signature)
        .map_err(|_| anyhow::anyhow!("身份签名无法验证"))?;
    let id = hex::encode(digest::digest(&digest::SHA256, &public_key));
    Ok(Credentials {
        id,
        key: public_key,
        name: name_value(&name, MAX_NAME)?.into(),
        member_tools,
        activity,
        password,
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
}

impl HistoryPacer {
    async fn write(&self, stream: &mut quinn::SendStream, frame: &ServerFrame) -> Result<usize> {
        const CHUNK: usize = 3072;
        const BYTES_PER_SEC: u64 = 192_000;
        let bytes = encode_control(frame)?;
        let total = bytes.len();
        for part in bytes.chunks(CHUNK) {
            {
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
            stream.write_all(part).await?;
        }
        Ok(total)
    }
}

async fn session(
    incoming: quinn::Incoming,
    community: Arc<Mutex<Community>>,
    password_checks: Arc<Semaphore>,
    files: transfer::Service,
    history: Arc<HistoryPacer>,
) -> Result<()> {
    let deadline = Duration::from_secs(8);
    let connection = tokio::time::timeout(deadline, incoming.into_future()).await??;
    let (mut out, mut input) = tokio::time::timeout(deadline, connection.accept_bi()).await??;
    let protocol = connection
        .handshake_data()
        .and_then(|data| data.downcast::<quinn::crypto::rustls::HandshakeData>().ok())
        .and_then(|data| data.protocol);
    if protocol.as_deref() == Some(files::FILE_QUIC) {
        // The file connection gets its own congestion controller and flow
        // control. It never enters the voice session or the community queue.
        return files::file_runtime()?
            .spawn(async move {
                tokio::time::timeout(deadline, files.accept_quic(connection, out, input)).await?
            })
            .await?;
    }
    let mut credentials =
        match tokio::time::timeout(deadline, authenticate(&connection, &mut out, &mut input)).await
        {
            Ok(Ok(credentials)) => credentials,
            Ok(Err(error)) => {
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
            connection.close(3u8.into(), "此服务器需要密码".as_bytes());
            return Ok(());
        };
        let accepted = password_operation(password_checks.clone(), deadline, move || {
            hash.matches(&password)
        })
        .await;
        match accepted {
            Ok(true) => {}
            Ok(false) => {
                connection.close(3u8.into(), "服务器密码不正确".as_bytes());
                return Ok(());
            }
            _ => {
                connection.close(3u8.into(), "服务器密码校验繁忙，请稍后重试".as_bytes());
                return Ok(());
            }
        }
    }
    let (tx, mut rx) = mpsc::channel(64);
    let id = credentials.id.clone();
    let negotiated = credentials.files;
    let admitted = {
        let mut community = community.lock().expect("community lock");
        if community.password == checked {
            community.admit(credentials, connection.clone(), tx)
        } else {
            Err(anyhow::anyhow!("服务器密码已更改，请重试"))
        }
    };
    let (voice_id, counters) = match admitted {
        Ok(pair) => pair,
        Err(error) => {
            let reason = if error.downcast_ref::<rusqlite::Error>().is_some() {
                eprintln!("admission database failure: {error}");
                "服务器暂时无法验证身份".into()
            } else {
                error.to_string()
            };
            connection.close(3u8.into(), reason.as_bytes());
            return Ok(());
        }
    };
    let _ = out.set_priority(10);
    let control_counters = counters.clone();
    let control = async {
        let mut last = Instant::now();
        let mut count = 0;
        loop {
            let (
                ClientFrame::Request {
                    id: request,
                    mut command,
                },
                wire_bytes,
            ) = receive_sized(&mut input).await?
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
            ensure!(count <= 40, "控制请求过于频繁");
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
                        password_operation(password_checks.clone(), deadline, move || {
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
                channel,
                query,
                before,
            } = command
            {
                let query = query.trim().to_owned();
                let reader = {
                    let mut c = community.lock().expect("community lock");
                    c.touch_activity(&id, voice_id);
                    c.search_reader(&id, voice_id, channel, &query)
                };
                let result = match reader {
                    Ok((reader, epoch)) => {
                        tokio::task::spawn_blocking(move || {
                            let (messages, more) = reader.search(channel, before, &query)?;
                            Ok((
                                ServerFrame::SearchResults {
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
                        password_operation(password_checks.clone(), deadline, move || job.run())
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
        while let Some(frame) = rx.recv().await {
            let is_keepalive = matches!(&frame, ServerFrame::Result { id, .. } if writer_counters.take_keepalive_reply(*id));
            let pace = matches!(
                frame,
                ServerFrame::History { .. }
                    | ServerFrame::HistoryDelta { .. }
                    | ServerFrame::SearchResults { .. }
            ) && community.lock().expect("community lock").voice_active();
            let written = if pace {
                history.write(&mut out, &frame).await?
            } else {
                send_sized(&mut out, &frame).await?
            };
            writer_counters.record_control_in(written, is_keepalive);
        }
        Ok(())
    };
    let media = async {
        loop {
            let datagram = connection.read_datagram().await?;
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
