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
    pub connection: quinn::Connection,
    pub send_stream: quinn::SendStream,
    pub recv_stream: quinn::RecvStream,
    _endpoint: quinn::Endpoint,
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
        let address =
            normalize_address(address).map_err(|e| ConnectError::Rejected(e.to_string()))?;
        let mut addresses = timed(tokio::net::lookup_host(&address))
            .await
            .map_err(|e| ConnectError::Network(format!("无法解析服务器地址 {address}：{e}")))?
            .take(4)
            .collect::<Vec<_>>();
        addresses.dedup();
        let mut last = String::new();
        for remote in addresses {
            let (endpoint, connection) = match dial(remote, pin).await {
                Err(ConnectError::Network(error)) => {
                    last = error;
                    continue;
                }
                Err(error) => return Err(error),
                Ok(connected) => connected,
            };
            let (mut send_stream, mut recv_stream) = timed(connection.open_bi())
                .await
                .map_err(|e| classify(&connection, e))?;
            let (server_build, snapshot) = timed(authenticate(
                &connection,
                &mut send_stream,
                &mut recv_stream,
                identity,
                name,
                password,
                initial_channel,
            ))
            .await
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
        timed(receive(&mut self.recv_stream)).await
    }
}

pub fn normalize_address(input: &str) -> Result<String> {
    let input = input.trim();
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

pub(crate) fn classify(connection: &quinn::Connection, error: anyhow::Error) -> ConnectError {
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

async fn authenticate(
    connection: &quinn::Connection,
    out: &mut quinn::SendStream,
    input: &mut quinn::RecvStream,
    identity: &Identity,
    name: &str,
    password: Option<&str>,
    initial_channel: Option<ChannelId>,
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
    let signature = identity.sign(&auth_payload(connection, &nonce)?);
    send(
        out,
        &ClientFrame::Authenticate {
            public_key: identity.public_key().to_vec(),
            signature,
            name: name.into(),
            password: password.map(str::to_owned),
            initial_channel,
        },
    )
    .await?;
    let ServerFrame::Snapshot { state } = receive(input).await? else {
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
