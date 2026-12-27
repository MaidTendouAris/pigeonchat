//! QUIC is unchanged. WSS carries a pinned TLS stream so an HTTP proxy never
//! receives credentials or gets to substitute its TLS exporter for the origin's.
use anyhow::{Context, Result, bail, ensure};
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use std::{net::SocketAddr, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream},
    sync::{Mutex, mpsc, watch},
};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{
        Message,
        handshake::server::{Request, Response},
        protocol::WebSocketConfig,
    },
};

pub type ControlReader = Box<dyn AsyncRead + Unpin + Send + Sync>;
pub type ControlWriter = Box<dyn AsyncWrite + Unpin + Send + Sync>;
pub const WSS_PATH: &str = "/pigeonchat";
pub const CONTROL_ALPN: &[u8] = b"pigeonchat/ws/1";
const CHUNK: usize = 16 * 1024;
const TIMEOUT: Duration = Duration::from_secs(20);

fn config() -> Option<WebSocketConfig> {
    Some(
        WebSocketConfig::default()
            .read_buffer_size(CHUNK)
            .write_buffer_size(0)
            .max_frame_size(Some(CHUNK))
            .max_message_size(Some(CHUNK)),
    )
}

#[allow(clippy::result_large_err)] // tungstenite mandates a full HTTP error response for this callback.
pub async fn accept_ws<S: AsyncRead + AsyncWrite + Send + Unpin + 'static>(
    stream: S,
) -> Result<DuplexStream> {
    let ws = tokio_tungstenite::accept_hdr_async_with_config(
        stream,
        |req: &Request, response: Response| {
            if req.uri().path() != WSS_PATH || req.headers().contains_key("origin") {
                return Err(Response::builder().status(403).body(None).unwrap());
            }
            Ok(response)
        },
        config(),
    )
    .await?;
    Ok(binary_stream(ws))
}

pub async fn connect_ws<S: AsyncRead + AsyncWrite + Send + Unpin + 'static>(
    stream: S,
    address: &str,
) -> Result<DuplexStream> {
    let (ws, _) = tokio_tungstenite::client_async_with_config(
        format!("{address}{WSS_PATH}"),
        stream,
        config(),
    )
    .await?;
    Ok(binary_stream(ws))
}

fn binary_stream<S: AsyncRead + AsyncWrite + Send + Unpin + 'static>(
    mut ws: WebSocketStream<S>,
) -> DuplexStream {
    let (app, mut net) = tokio::io::duplex(CHUNK * 2);
    tokio::spawn(async move {
        let mut buf = [0; CHUNK];
        // File senders half-close and wait for the receiver's verification.
        // An empty binary frame is FIN in one direction, not WebSocket Close.
        let (mut sent_fin, mut received_fin) = (false, false);
        let mut deadline = tokio::time::Instant::now() + TIMEOUT;
        while !sent_fin || !received_fin {
            tokio::select! {
                _=tokio::time::sleep_until(deadline),if sent_fin||received_fin=>break,
                v = net.read(&mut buf),if !sent_fin => match v {
                    Err(_)=>break,
                    Ok(0) => {
                        tokio::time::timeout(TIMEOUT,ws.send(Message::Binary(Bytes::new()))).await??;
                        sent_fin=true;deadline=tokio::time::Instant::now()+TIMEOUT;
                    },
                    Ok(n)=>tokio::time::timeout(TIMEOUT,ws.send(Message::Binary(Bytes::copy_from_slice(&buf[..n])))).await??,
                },
                msg = ws.next()=>match msg {
                    Some(Ok(Message::Binary(b))) if !received_fin && b.is_empty()=>{
                        net.shutdown().await?;received_fin=true;deadline=tokio::time::Instant::now()+TIMEOUT;
                    },
                    Some(Ok(Message::Binary(b))) if !received_fin=>tokio::time::timeout(TIMEOUT,net.write_all(&b)).await??,
                    Some(Ok(Message::Ping(_)))=>tokio::time::timeout(TIMEOUT,ws.flush()).await??,
                    Some(Ok(Message::Pong(_)))=>{},
                    _=>break,
                }
            }
        }
        Ok::<_, anyhow::Error>(())
    });
    app
}

#[derive(Clone)]
pub enum SessionConnection {
    Quic(quinn::Connection),
    Wss(Arc<WebSession>),
}
pub struct WebSession {
    remote: SocketAddr,
    binding: [u8; 32],
    voice: mpsc::Sender<Bytes>,
    incoming: Mutex<mpsc::Receiver<Bytes>>,
    stop: watch::Sender<Option<(quinn::VarInt, Bytes)>>,
    address: Option<String>,
}

impl SessionConnection {
    pub fn is_wss(&self) -> bool {
        matches!(self, Self::Wss(_))
    }
    pub fn wss_address(&self) -> Option<String> {
        match self {
            Self::Wss(w) => w.address.clone(),
            _ => None,
        }
    }
    pub fn remote_address(&self) -> SocketAddr {
        match self {
            Self::Quic(q) => q.remote_address(),
            Self::Wss(w) => w.remote,
        }
    }
    pub fn stats(&self) -> quinn::ConnectionStats {
        match self {
            Self::Quic(q) => q.stats(),
            Self::Wss(_) => Default::default(),
        }
    }
    pub fn auth_payload(&self, nonce: &[u8]) -> Result<Vec<u8>> {
        ensure!(nonce.len() == 32, "Invalid server challenge");
        match self {
            Self::Quic(q) => crate::auth_payload(q, nonce),
            Self::Wss(w) => Ok([crate::AUTH_CONTEXT, nonce, &w.binding].concat()),
        }
    }
    pub fn close(&self, code: quinn::VarInt, reason: &[u8]) {
        match self {
            Self::Quic(q) => q.close(code, reason),
            Self::Wss(w) => {
                w.stop.send_if_modified(|v| {
                    if v.is_some() {
                        return false;
                    }
                    *v = Some((
                        code,
                        Bytes::copy_from_slice(&reason[..reason.len().min(1024)]),
                    ));
                    true
                });
            }
        }
    }
    pub fn close_reason(&self) -> Option<quinn::ConnectionError> {
        match self {
            Self::Quic(q) => q.close_reason(),
            Self::Wss(w) => w.stop.borrow().as_ref().map(|(code, reason)| {
                quinn::ConnectionError::ApplicationClosed(quinn::ApplicationClose {
                    error_code: *code,
                    reason: reason.clone(),
                })
            }),
        }
    }
    pub async fn closed(&self) {
        match self {
            Self::Quic(q) => {
                q.closed().await;
            }
            Self::Wss(w) => {
                let _ = w.stop.subscribe().wait_for(Option::is_some).await;
            }
        }
    }
    pub fn send_datagram(&self, packet: Bytes) -> Result<()> {
        match self {
            Self::Quic(q) => q.send_datagram(packet)?,
            Self::Wss(w) => w
                .voice
                .try_send(packet)
                .map_err(|_| anyhow::anyhow!("语音队列已满"))?,
        }
        Ok(())
    }
    pub async fn read_datagram(&self) -> Result<Bytes> {
        match self {
            Self::Quic(q) => Ok(q.read_datagram().await?),
            Self::Wss(w) => w.incoming.lock().await.recv().await.context("WSS 已断开"),
        }
    }
}

async fn write_chunk(out: &mut (impl AsyncWrite + Unpin), tag: u8, data: &[u8]) -> Result<()> {
    let mut frame = Vec::with_capacity(data.len() + 3);
    frame.push(tag);
    frame.extend_from_slice(&(data.len() as u16).to_be_bytes());
    frame.extend_from_slice(data);
    out.write_all(&frame).await?;
    out.flush().await?;
    Ok(())
}

/// Keep voice separate from the reliable control queue. WSS still has TCP
/// head-of-line blocking, so do not accumulate stale audio when congested.
pub fn web_session<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
    stream: S,
    remote: SocketAddr,
    binding: [u8; 32],
    address: Option<String>,
) -> (SessionConnection, ControlWriter, ControlReader) {
    let (mut input, mut out) = tokio::io::split(stream);
    let (app, net) = tokio::io::duplex(CHUNK * 2);
    let (mut read, mut write) = tokio::io::split(net);
    let (reader, writer) = tokio::io::split(app);
    let (voice, mut speech) = mpsc::channel::<Bytes>(32);
    let (received, incoming) = mpsc::channel(32);
    let (stop, mut closed) = watch::channel::<Option<(quinn::VarInt, Bytes)>>(None);
    let notify = stop.clone();
    let mut end = stop.subscribe();
    tokio::spawn(async move {
        let mut data = [0; CHUNK];
        let receive = async {
            loop {
                let tag = tokio::time::timeout(TIMEOUT, input.read_u8()).await??;
                let n = tokio::time::timeout(Duration::from_secs(8), async {
                    let n = input.read_u16().await? as usize;
                    ensure!((1..=CHUNK).contains(&n), "无效 WSS 帧");
                    input.read_exact(&mut data[..n]).await?;
                    Ok::<_, anyhow::Error>(n)
                })
                .await??;
                match tag {
                    0 => tokio::time::timeout(TIMEOUT, write.write_all(&data[..n])).await??,
                    1 if n <= 500 => {
                        let _ = received.try_send(Bytes::copy_from_slice(&data[..n]));
                    }
                    2 if n <= 1025 => {
                        notify.send_replace(Some((
                            data[0].into(),
                            Bytes::copy_from_slice(&data[1..n]),
                        )));
                        return Ok::<_, anyhow::Error>(());
                    }
                    _ => bail!("无效 WSS 数据"),
                }
            }
        };
        tokio::select! {_=end.changed()=>{},_=receive=>{}}
        notify.send_if_modified(|v| {
            if v.is_none() {
                *v = Some((0u8.into(), Bytes::new()));
                true
            } else {
                false
            }
        });
    });
    tokio::spawn(async move {
        let mut buf = [0; CHUNK];
        loop {
            let (tag, bytes) = tokio::select! {
                biased;
                _=closed.changed()=>{
                    let status=closed.borrow().clone();
                    if let Some((code,reason))=status{
                        let mut data=vec![code.into_inner() as u8];data.extend_from_slice(&reason);
                        let _=tokio::time::timeout(Duration::from_secs(1),write_chunk(&mut out,2,&data)).await;
                    }
                    break
                },
                n=read.read(&mut buf)=>{let n=n?;if n==0 {break};(0,Bytes::copy_from_slice(&buf[..n]))},
                Some(b)=speech.recv()=>(1,b),
            };
            tokio::time::timeout(TIMEOUT, write_chunk(&mut out, tag, &bytes)).await??;
        }
        let _ = tokio::time::timeout(Duration::from_secs(1), out.shutdown()).await;
        Ok::<_, anyhow::Error>(())
    });
    let session = WebSession {
        remote,
        binding,
        voice,
        incoming: Mutex::new(incoming),
        stop,
        address,
    };
    (
        SessionConnection::Wss(Arc::new(session)),
        Box::new(writer),
        Box::new(reader),
    )
}
