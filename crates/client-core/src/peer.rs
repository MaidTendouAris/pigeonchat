use anyhow::{Context, Result, ensure};
use pigeon_protocol::*;
use ring::digest;
use rustls::{
    DigitallySignedStruct, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{WebPkiSupportedAlgorithms, verify_tls12_signature, verify_tls13_signature},
    pki_types::{CertificateDer, ServerName, UnixTime},
};
use std::{
    future::Future,
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
    time::Duration,
};
use uuid::Uuid;

use crate::Identity;

pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(6);

#[derive(Debug)]
pub enum ConnectError {
    TrustRequired { fingerprint: String },
    PinMismatch { expected: String, received: String },
    Rejected(String),
    Network(String),
}

impl std::fmt::Display for ConnectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TrustRequired { .. } => f.write_str("需要确认服务器指纹"),
            Self::PinMismatch { .. } => f.write_str("服务器指纹已变更"),
            Self::Rejected(reason) | Self::Network(reason) => f.write_str(reason),
        }
    }
}

impl std::error::Error for ConnectError {}

pub struct Peer {
    pub server_build: ServerBuild,
    pub connection: SessionConnection,
    pub send_stream: ControlWriter,
    pub recv_stream: ControlReader,
    _endpoint: Option<quinn::Endpoint>,
}

impl Drop for Peer {
    fn drop(&mut self) {
        self.connection.close(0u8.into(), b"client closed");
    }
}

impl Peer {
    pub async fn connect(
        address: &str,
        name: &str,
        identity: &Identity,
        pin: Option<&str>,
    ) -> std::result::Result<(Self, Snapshot), ConnectError> {
        Self::connect_with_session(address, name, identity, pin, None, None).await
    }

    pub async fn connect_with_session(
        address: &str,
        name: &str,
        identity: &Identity,
        pin: Option<&str>,
        password: Option<&str>,
        initial_channel: Option<ChannelId>,
    ) -> std::result::Result<(Self, Snapshot), ConnectError> {
        Self::connect_with_invite(
            address,
            name,
            identity,
            pin,
            password,
            initial_channel,
            None,
        )
        .await
    }

    pub async fn connect_with_invite(
        address: &str,
        name: &str,
        identity: &Identity,
        pin: Option<&str>,
        password: Option<&str>,
        initial_channel: Option<ChannelId>,
        invite: Option<&str>,
    ) -> std::result::Result<(Self, Snapshot), ConnectError> {
        let address =
            normalize_address(address).map_err(|e| ConnectError::Rejected(e.to_string()))?;
        let mut addresses = timed(tokio::net::lookup_host(
            address.strip_prefix("wss://").unwrap_or(&address),
        ))
        .await
        .map_err(|e| ConnectError::Network(format!("无法解析服务器地址 {address}：{e}")))?
        .take(4)
        .collect::<Vec<_>>();
        addresses.dedup();
        let mut last = String::new();
        for remote in addresses {
            let (endpoint, connection, mut send_stream, mut recv_stream) = if address
                .starts_with("wss://")
            {
                let stream = match web_tls(remote, &address, pin, wire::CONTROL_ALPN).await {
                    Ok(stream) => stream,
                    Err(ConnectError::Network(e)) => {
                        last = e;
                        continue;
                    }
                    Err(e) => return Err(e),
                };
                let binding = stream
                    .get_ref()
                    .1
                    .export_keying_material([0; 32], b"pigeonchat/1 identity", Some(AUTH_CONTEXT))
                    .map_err(|e| ConnectError::Network(e.to_string()))?;
                let (conn, tx, rx) =
                    wire::web_session(stream, remote, binding, Some(address.clone()));
                (None, conn, tx, rx)
            } else {
                let (endpoint, connection) = match dial(remote, pin).await {
                    Err(ConnectError::Network(error)) => {
                        last = error;
                        continue;
                    }
                    Err(error) => return Err(error),
                    Ok(connected) => connected,
                };
                let (tx, rx) = timed(connection.open_bi())
                    .await
                    .map_err(|e| classify(&SessionConnection::Quic(connection.clone()), e))?;
                (
                    Some(endpoint),
                    SessionConnection::Quic(connection),
                    Box::new(tx) as ControlWriter,
                    Box::new(rx) as ControlReader,
                )
            };
            let pairing = identity.1.as_ref().is_some_and(Option::is_some);
            let (server_build, snapshot) = tokio::time::timeout(
                if pairing {
                    Duration::from_secs(310)
                } else {
                    CONNECT_TIMEOUT
                },
                authenticate(
                    &connection,
                    &mut send_stream,
                    &mut recv_stream,
                    identity,
                    name,
                    password,
                    initial_channel,
                    invite,
                ),
            )
            .await
            .map_err(|_| ConnectError::Network("等待身份确认超时".into()))?
            .map_err(|e| classify(&connection, e))?;
            return Ok((
                Self {
                    server_build,
                    connection,
                    send_stream,
                    recv_stream,
                    _endpoint: endpoint,
                },
                snapshot,
            ));
        }
        if address.starts_with("wss://") {
            return Err(ConnectError::Network(format!(
                "无法连接 {address}，请检查 WSS 端口及证书。{last}"
            )));
        }
        Err(ConnectError::Network(format!(
            "无法连接 {address}。请检查服务器是否运行及 UDP 端口是否可达。{last}"
        )))
    }

    pub async fn request(&mut self, id: Uuid, command: Command) -> Result<()> {
        timed(send(
            &mut self.send_stream,
            &ClientFrame::Request { id, command },
        ))
        .await
    }

    pub async fn receive(&mut self) -> Result<ServerFrame> {
        timed(receive_server(&mut self.recv_stream)).await
    }
}

pub fn normalize_address(input: &str) -> Result<String> {
    let input = input.trim();
    if let Some(authority) = input.strip_prefix("wss://") {
        let raw = authority
            .strip_suffix(wire::WSS_PATH)
            .or_else(|| authority.strip_suffix('/'))
            .unwrap_or(authority);
        ensure!(
            !raw.contains('/') && !raw.contains('@'),
            "请输入 wss://域名:端口"
        );
        let full = if raw.parse::<IpAddr>().is_ok() || !raw.contains(':') || raw.ends_with(']') {
            if let Ok(ip) = raw.parse::<IpAddr>() {
                SocketAddr::new(ip, 443).to_string()
            } else {
                format!("{raw}:443")
            }
        } else {
            raw.to_owned()
        };
        return Ok(format!("wss://{}", normalize_address(&full)?));
    }
    if let Ok(address) = input.parse::<SocketAddr>() {
        ensure!(address.port() > 0, "端口必须大于 0");
        return Ok(address.to_string());
    }
    if let Ok(ip) = input
        .parse::<IpAddr>()
        .or_else(|_| input.trim_start_matches('[').trim_end_matches(']').parse())
    {
        return Ok(SocketAddr::new(ip, DEFAULT_PORT).to_string());
    }
    let (host, port) = if let Some((host, port)) = input.rsplit_once(':') {
        (host, port.parse::<u16>().context("端口须为 1–65535")?)
    } else {
        (input, DEFAULT_PORT)
    };
    ensure!(
        !host.is_empty()
            && host.len() <= 253
            && port > 0
            && host
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'.' || c == b'-'),
        "请输入域名或 IP，可附带端口"
    );
    Ok(format!("{}:{port}", host.to_ascii_lowercase()))
}

#[test]
fn omitted_ports_use_the_default_without_overwriting_explicit_ports() -> Result<()> {
    assert_eq!(normalize_address("Voice.example")?, "voice.example:32579");
    assert_eq!(normalize_address("127.0.0.1")?, "127.0.0.1:32579");
    assert_eq!(normalize_address("::1")?, "[::1]:32579");
    assert_eq!(normalize_address("[::1]:49000")?, "[::1]:49000");
    assert_eq!(
        normalize_address("voice.example:49000")?,
        "voice.example:49000"
    );
    Ok(())
}

pub(crate) async fn web_tls(
    remote: SocketAddr,
    address: &str,
    pin: Option<&str>,
    protocol: &[u8],
) -> std::result::Result<tokio_rustls::client::TlsStream<tokio::io::DuplexStream>, ConnectError> {
    let observed = Arc::new(Mutex::new(None));
    let result = tokio::time::timeout(Duration::from_secs(11), async {
        let host = address
            .strip_prefix("wss://")
            .and_then(|s| s.rsplit_once(':'))
            .context("WSS 地址无效")?
            .0;
        let name = ServerName::try_from(host.trim_matches(['[', ']']).to_owned())?;
        let socket = tokio::net::TcpStream::connect(remote).await?;
        socket.set_nodelay(true)?;
        let outer = tls_config(None, Default::default(), b"http/1.1")?;
        let tls = tokio_rustls::TlsConnector::from(Arc::new(outer))
            .connect(name.clone(), socket)
            .await?;
        let chain = tls
            .get_ref()
            .1
            .peer_certificates()
            .context("缺少 WSS 证书")?
            .to_vec();
        let (edge, intermediates) = chain.split_first().context("缺少 WSS 证书")?;
        let ws = wire::connect_ws(tls, address).await?;
        let origin = tls_config(pin, observed.clone(), protocol)?;
        let inner = tokio_rustls::TlsConnector::from(Arc::new(origin))
            .connect("pigeonchat.local".try_into()?, ws)
            .await?;
        ensure!(
            inner.get_ref().1.alpn_protocol() == Some(protocol),
            "WSS 内层协议不匹配"
        );
        // A direct self-signed server must present the pinned origin cert on
        // both layers. A different edge certificate must pass WebPKI validation.
        if inner
            .get_ref()
            .1
            .peer_certificates()
            .and_then(|c| c.first())
            != Some(edge)
        {
            let roots = tokio::task::spawn_blocking(|| {
                static CACHE: std::sync::OnceLock<Arc<rustls::RootCertStore>> =
                    std::sync::OnceLock::new();
                CACHE
                    .get_or_init(|| {
                        let mut roots = rustls::RootCertStore::empty();
                        roots.add_parsable_certificates(
                            rustls_native_certs::load_native_certs().certs,
                        );
                        Arc::new(roots)
                    })
                    .clone()
            })
            .await?;
            let verifier = rustls::client::WebPkiServerVerifier::builder_with_provider(
                roots,
                Arc::new(rustls::crypto::ring::default_provider()),
            )
            .build()?;
            verifier.verify_server_cert(edge, intermediates, &name, &[], UnixTime::now())?;
        }
        Ok::<_, anyhow::Error>(inner)
    })
    .await
    .map_err(|_| ConnectError::Network("WSS 握手超时".into()))?;
    let fingerprint = observed.lock().unwrap().take();
    match (pin, fingerprint, result) {
        (Some(expected), Some(received), Err(_)) if !expected.eq_ignore_ascii_case(&received) => {
            Err(ConnectError::PinMismatch {
                expected: expected.into(),
                received,
            })
        }
        (None, Some(fingerprint), Ok(_)) => Err(ConnectError::TrustRequired { fingerprint }),
        (Some(_), _, Ok(s)) => Ok(s),
        (_, _, Err(e)) => Err(ConnectError::Network(e.to_string())),
        _ => Err(ConnectError::Network("无法读取 WSS 源站指纹".into())),
    }
}

async fn dial(
    remote: SocketAddr,
    pin: Option<&str>,
) -> std::result::Result<(quinn::Endpoint, quinn::Connection), ConnectError> {
    let config_error = |error| ConnectError::Network(format!("无法初始化 QUIC：{error}"));
    let observed = Arc::new(Mutex::new(None));
    let config = client_config(pin, observed.clone(), ALPN)?;
    let bind = if remote.is_ipv4() {
        ([0, 0, 0, 0], 0).into()
    } else {
        ([0; 8], 0).into()
    };
    let mut endpoint = quinn::Endpoint::client(bind).map_err(|e| config_error(e.to_string()))?;
    endpoint.set_default_client_config(config);
    let pending = endpoint
        .connect(remote, "pigeonchat.local")
        .map_err(|e| config_error(e.to_string()))?;
    let result = timed(pending).await;
    let observed = observed.lock().expect("certificate pin lock").take();
    match (pin, observed, result) {
        (Some(expected), Some(received), Err(_)) if !expected.eq_ignore_ascii_case(&received) => {
            Err(ConnectError::PinMismatch {
                expected: expected.into(),
                received,
            })
        }
        (None, Some(fingerprint), Ok(connection)) => {
            connection.close(0u8.into(), b"certificate probe");
            Err(ConnectError::TrustRequired { fingerprint })
        }
        (Some(_), _, Ok(connection)) => Ok((endpoint, connection)),
        (_, _, Err(error)) => Err(ConnectError::Network(error.to_string())),
        (None, None, Ok(_)) => Err(ConnectError::Network("无法读取服务端证书".into())),
    }
}

pub(crate) fn classify(connection: &SessionConnection, error: anyhow::Error) -> ConnectError {
    if let Some(ConnectError::Rejected(reason)) = error.downcast_ref::<ConnectError>() {
        return ConnectError::Rejected(reason.clone());
    }
    match connection.close_reason() {
        Some(quinn::ConnectionError::ApplicationClosed(close))
            if close.error_code == 3u8.into() =>
        {
            ConnectError::Rejected(String::from_utf8_lossy(&close.reason).into_owned())
        }
        _ => ConnectError::Network(error.to_string()),
    }
}

pub(crate) async fn timed<T, E: Into<anyhow::Error>>(
    future: impl Future<Output = std::result::Result<T, E>>,
) -> Result<T> {
    tokio::time::timeout(CONNECT_TIMEOUT, future)
        .await
        .context("等待服务器响应超时")?
        .map_err(Into::into)
}

#[allow(clippy::too_many_arguments)]
async fn authenticate(
    connection: &SessionConnection,
    out: &mut ControlWriter,
    input: &mut ControlReader,
    identity: &Identity,
    name: &str,
    password: Option<&str>,
    initial_channel: Option<ChannelId>,
    invite: Option<&str>,
) -> Result<(ServerBuild, Snapshot)> {
    send(
        out,
        &ClientFrame::Hello {
            version: VERSION,
            app_version: APP_VERSION.into(),
            member_tools: true,
            activity: true,
            tools: true,
            files: true,
            channel_media: true,
            r2_sha256: true,
        },
    )
    .await?;
    let ServerFrame::Challenge { nonce, server } = receive(input).await? else {
        anyhow::bail!("服务器未发送身份挑战")
    };
    let server = require_matching_server(server)?;
    let payload = connection.auth_payload(&nonce)?;
    if let Some(pair) = &identity.1 {
        send(
            out,
            &ClientFrame::BotAuthenticate {
                public_key: identity.public_key().to_vec(),
                signature: identity.sign(&bot::device_proof(payload, pair.as_deref())),
                name: name.to_owned(),
                password: password.map(str::to_owned),
                pair: pair.clone(),
            },
        )
        .await?;
    } else {
        let signature = identity.sign(&payload);
        send(
            out,
            &ClientFrame::Authenticate {
                public_key: identity.public_key().to_vec(),
                signature,
                name: name.into(),
                password: password.map(str::to_owned),
                invite: invite.map(str::to_owned),
                initial_channel,
            },
        )
        .await?;
    }
    let ServerFrame::Snapshot { state } = receive_server(input).await? else {
        anyhow::bail!("服务器未返回频道状态")
    };
    Ok((server, state))
}

fn require_matching_server(server: Option<ServerBuild>) -> Result<ServerBuild> {
    match server {
        Some(info) if info.matches_client(VERSION, APP_VERSION) => Ok(info),
        _ => Err(ConnectError::Rejected(format!(
            "服务端版本不匹配或缺少版本信息，请确认两端前两位版本一致或联系服主。当前客户端 {APP_VERSION}（协议 v{VERSION}）"
        ))
        .into()),
    }
}

#[test]
fn challenge_requires_a_matching_build_before_authentication() {
    let expected = ServerBuild::local();
    assert_eq!(
        require_matching_server(Some(expected.clone())).unwrap(),
        expected
    );
    if let Some((maj, min, patch)) = pigeon_protocol::parse_stable_release(APP_VERSION) {
        let same_series = ServerBuild {
            release: format!("{maj}.{min}.{}", patch + 1),
            ..expected.clone()
        };
        assert_eq!(
            require_matching_server(Some(same_series.clone())).unwrap(),
            same_series
        );
        let diff_minor = ServerBuild {
            release: format!("{maj}.{}.0", min + 1),
            ..expected.clone()
        };
        assert!(matches!(
            require_matching_server(Some(diff_minor))
                .unwrap_err()
                .downcast_ref::<ConnectError>(),
            Some(ConnectError::Rejected(_))
        ));
    }
    for build in [
        None,
        Some(ServerBuild {
            protocol: VERSION - 1,
            ..expected.clone()
        }),
        Some(ServerBuild {
            release: format!("{APP_VERSION}-test"),
            ..expected
        }),
    ] {
        let err = require_matching_server(build).unwrap_err();
        assert!(matches!(
            err.downcast_ref::<ConnectError>(),
            Some(ConnectError::Rejected(_))
        ));
    }
}

#[derive(Debug)]
struct Pinned {
    expected: Option<String>,
    observed: Arc<Mutex<Option<String>>>,
    algorithms: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        certificate: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        let fingerprint = hex::encode(digest::digest(&digest::SHA256, certificate.as_ref()));
        let allowed = self.expected.as_ref().is_none_or(|pin| *pin == fingerprint);
        *self.observed.lock().expect("certificate pin lock") = Some(fingerprint);
        if allowed {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General(
                "PigeonChat certificate pin mismatch".into(),
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        msg: &[u8],
        cert: &CertificateDer<'_>,
        sig: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(msg, cert, sig, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        msg: &[u8],
        cert: &CertificateDer<'_>,
        sig: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(msg, cert, sig, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

pub(crate) fn client_config(
    pin: Option<&str>,
    observed: Arc<Mutex<Option<String>>>,
    alpn: &[u8],
) -> std::result::Result<quinn::ClientConfig, ConnectError> {
    let crypto = tls_config(pin, observed, alpn)?;
    let mut config = quinn::ClientConfig::new(Arc::new(
        quinn::crypto::rustls::QuicClientConfig::try_from(crypto)
            .map_err(|e| ConnectError::Network(format!("无法初始化 QUIC：{e}")))?,
    ));
    config.transport_config(Arc::new(if alpn == ALPN {
        transport()
    } else {
        files::file_transport()
    }));
    Ok(config)
}

pub(crate) fn tls_config(
    pin: Option<&str>,
    observed: Arc<Mutex<Option<String>>>,
    alpn: &[u8],
) -> std::result::Result<rustls::ClientConfig, ConnectError> {
    let config_error = |error| ConnectError::Network(format!("无法初始化 QUIC：{error}"));
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let verifier = Arc::new(Pinned {
        expected: pin.map(|pin| pin.to_ascii_lowercase()),
        observed: observed.clone(),
        algorithms: provider.signature_verification_algorithms,
    });
    let mut crypto = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| config_error(e.to_string()))?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    crypto.alpn_protocols = vec![alpn.to_vec()];
    Ok(crypto)
}
