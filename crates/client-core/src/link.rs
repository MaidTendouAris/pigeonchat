use crate::{
    ConnectError, Identity, Peer,
    peer::{classify, timed},
};
use pigeon_protocol::*;
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    runtime::Handle,
    sync::{mpsc, oneshot},
};
use uuid::Uuid;

pub enum LinkEvent {
    Connecting,
    Reconnecting(String),
    TrustRequired(String),
    PinMismatch { expected: String, received: String },
    Closed(String),
    Online(Snapshot),
    Files(crate::transfer::Transfers),
    Progress(crate::transfer::Progress),
    ChannelUnavailable,
    Control(ServerFrame),
    Network(NetworkStats),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NetworkStats {
    pub rtt_ms: u64,
    pub sent_packets: u64,
    pub lost_packets: u64,
    pub voice_sent: u64,
    pub voice_received: u64,
}

pub struct Link {
    commands: mpsc::Sender<(Uuid, Command)>,
    pub outgoing_audio: mpsc::Sender<Voice>,
    pub incoming_audio: mpsc::Receiver<Voice>,
    pub events: mpsc::Receiver<LinkEvent>,
    stop: Option<oneshot::Sender<()>>,
    auto_reconnect: Arc<AtomicBool>,
}

#[derive(Clone, Default)]
pub struct SessionOptions {
    pub password: Option<String>,
    pub initial_channel: Option<ChannelId>,
}

impl Link {
    pub fn start(
        runtime: &Handle,
        address: String,
        name: String,
        identity: Identity,
        pin: Option<String>,
        reconnect: bool,
        options: SessionOptions,
    ) -> Self {
        let (command_tx, command_rx) = mpsc::channel(32);
        let (voice_tx, voice_rx) = mpsc::channel(4);
        let (play_tx, play_rx) = mpsc::channel(64);
        let (events_tx, events_rx) = mpsc::channel(128);
        let (stop, stopped) = oneshot::channel();
        let auto_reconnect = Arc::new(AtomicBool::new(reconnect));
        let reconnect = auto_reconnect.clone();
        runtime.spawn(async move {
            let mut worker = Worker {
                address,
                name,
                identity,
                pin,
                commands: command_rx,
                voice: voice_rx,
                player: play_tx,
                events: events_tx,
                room: options.initial_channel,
                password: options.password,
                pending_password: None,
                room_unavailable: false,
                mic_muted: false,
                deafened: false,
                pending: BTreeMap::new(),
                reconnect,
            };
            tokio::select! {
                _ = stopped => {},
                _ = worker.run() => {},
            };
        });
        Self {
            commands: command_tx,
            outgoing_audio: voice_tx,
            incoming_audio: play_rx,
            events: events_rx,
            stop: Some(stop),
            auto_reconnect,
        }
    }

    pub fn request(&self, id: Uuid, command: Command) -> bool {
        self.commands.try_send((id, command)).is_ok()
    }

    pub fn set_auto_reconnect(&self, enabled: bool) {
        self.auto_reconnect.store(enabled, Ordering::Relaxed);
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
}

struct Worker {
    address: String,
    name: String,
    identity: Identity,
    pin: Option<String>,
    commands: mpsc::Receiver<(Uuid, Command)>,
    voice: mpsc::Receiver<Voice>,
    player: mpsc::Sender<Voice>,
    events: mpsc::Sender<LinkEvent>,
    room: Option<ChannelId>,
    password: Option<String>,
    pending_password: Option<(Uuid, Option<String>)>,
    room_unavailable: bool,
    mic_muted: bool,
    deafened: bool,
    pending: BTreeMap<Uuid, Command>,
    reconnect: Arc<AtomicBool>,
}

impl Worker {
    async fn run(&mut self) {
        let _ = self.events.send(LinkEvent::Connecting).await;
        let mut delay = 1;
        loop {
            let failure = match Peer::connect_with_session(
                &self.address,
                &self.name,
                &self.identity,
                self.pin.as_deref(),
                self.password.as_deref(),
                self.room,
            )
            .await
            {
                Ok((mut peer, mut state)) => {
                    delay = 1;
                    match self.restore(&mut peer, &mut state).await {
                        Ok(()) => self.live(&mut peer, state).await,
                        Err(error) => classify(&peer.connection, error),
                    }
                }
                Err(error) => error,
            };
            let (event, retry) = match failure {
                ConnectError::TrustRequired { fingerprint } => {
                    (LinkEvent::TrustRequired(fingerprint), false)
                }
                ConnectError::PinMismatch { expected, received } => {
                    (LinkEvent::PinMismatch { expected, received }, false)
                }
                ConnectError::Rejected(reason) => (LinkEvent::Closed(reason), false),
                ConnectError::Network(reason) if self.reconnect.load(Ordering::Relaxed) => {
                    (LinkEvent::Reconnecting(reason), true)
                }
                ConnectError::Network(reason) => (LinkEvent::Closed(reason), false),
            };
            if self.events.send(event).await.is_err() || !retry {
                break;
            }
            tokio::time::sleep(Duration::from_secs(delay)).await;
            delay = (delay * 2).min(10);
        }
    }

    async fn restore(&mut self, peer: &mut Peer, state: &mut Snapshot) -> anyhow::Result<()> {
        if !state.management
            && let Some(target) = self.room
            && state
                .channels
                .iter()
                .any(|view| view.channel.id == target && view.can_join && !view.channel.text_only)
        {
            let request = Uuid::new_v4();
            peer.request(request, Command::Join { channel: target })
                .await?;
            timed(async {
                loop {
                    match receive(&mut peer.recv_stream).await? {
                        ServerFrame::Snapshot { state: updated } => *state = updated,
                        ServerFrame::Result { id, .. } if id == request => break,
                        _ => {}
                    }
                }
                Ok::<(), anyhow::Error>(())
            })
            .await?;
        }
        self.room_unavailable = self.room.is_some() && self.room != state.room;
        self.room = state.room;
        if self.mic_muted || self.deafened {
            peer.request(
                Uuid::new_v4(),
                Command::SetAudio {
                    mic_muted: self.mic_muted,
                    deafened: self.deafened,
                },
            )
            .await?;
        }
        while self.voice.try_recv().is_ok() {}
        Ok(())
    }

    async fn live(&mut self, peer: &mut Peer, state: Snapshot) -> ConnectError {
        let connection = peer.connection.clone();
        let result = self.exchange(peer, state).await;
        match result {
            Ok(()) => ConnectError::Rejected("连接已关闭".into()),
            Err(error) => classify(&connection, error),
        }
    }

    async fn exchange(&mut self, peer: &mut Peer, state: Snapshot) -> anyhow::Result<()> {
        self.pending_password = None;
        let mut epoch = state.epoch;
        let me = state.me.clone();
        let supported = state.files.is_some();
        self.events.send(LinkEvent::Online(state)).await?;
        if std::mem::take(&mut self.room_unavailable) {
            self.events.send(LinkEvent::ChannelUnavailable).await?;
        }
        let (mut files, control) = crate::transfer::Engine::new(
            peer,
            self.identity.clone(),
            self.pin.clone().unwrap_or_default(),
            self.events.clone(),
        );
        if supported {
            self.events.send(LinkEvent::Files(control.clone())).await?;
            peer.request(Uuid::new_v4(), files::FileRequest::Inspect.into())
                .await?;
        }
        // Never replay speech-room messages or reopen a text subscription on reconnect.
        for (id, _) in std::mem::take(&mut self.pending) {
            self.events
                .send(LinkEvent::Control(ServerFrame::Result {
                    id,
                    error: Some("连接中断，消息可能未送达，请检查后重发".into()),
                }))
                .await?;
        }
        let mut latency = tokio::time::interval(Duration::from_secs(1));
        loop {
            let mut incoming = std::pin::pin!(receive::<ServerFrame>(&mut peer.recv_stream));
            let frame = loop {
                tokio::select! {
                    frame = &mut incoming => break frame?,
                    Some((id,op))=files.commands.recv(), if supported=>{
                        timed(send(&mut peer.send_stream,&ClientFrame::Request{id,command:op.into()})).await?;
                    }
                    command = self.commands.recv() => {
                        let Some((id, command)) = command else { return Ok(()) };
                        match &command {
                            Command::Files{..} if !supported=>{
                                self.events.send(LinkEvent::Control(ServerFrame::Result{id,error:Some("服务器版本不支持文件传输".into())})).await?;
                                continue
                            }
                            Command::Say { .. } if self.pending.len() == 32 => {
                                self.events.send(LinkEvent::Control(ServerFrame::Result {
                                    id, error: Some("待确认消息已达上限".into()),
                                })).await?;
                                continue;
                            }
                            Command::Say { .. } => { self.pending.insert(id, command.clone()); }
                            Command::SetAudio { mic_muted, deafened } => {
                                self.mic_muted = *mic_muted;
                                self.deafened = *deafened;
                            }
                            Command::SetServerPassword { password } => {
                                self.pending_password = Some((id, password.clone()));
                            }
                            _ => {}
                        }
                        timed(send(&mut peer.send_stream, &ClientFrame::Request { id, command })).await?;
                    }
                    datagram = peer.connection.read_datagram() => {
                        if let Some(voice) = Voice::decode(datagram?) && self.room.is_some() && voice.epoch == epoch && !self.deafened {
                            let _ = self.player.try_send(voice);
                        }
                    }
                    voice = self.voice.recv() => {
                        let Some(voice) = voice else { return Ok(()) };
                        if self.room.is_some() && voice.epoch == epoch && !self.mic_muted && !self.deafened {
                            let _ = peer.connection.send_datagram(voice.encode());
                        }
                    }
                    _ = latency.tick() => {
                        let stats = peer.connection.stats();
                        files.network(&stats);
                        let _ = self.events.try_send(LinkEvent::Network(NetworkStats {
                            rtt_ms: stats.path.rtt.as_millis() as u64,
                            sent_packets: stats.path.sent_packets,
                            lost_packets: stats.path.lost_packets,
                            voice_sent: stats.frame_tx.datagram,
                            voice_received: stats.frame_rx.datagram,
                        }));
                    }
                }
            };
            match &frame {
                ServerFrame::Files { event } if supported => files.event(event),
                ServerFrame::Snapshot { state } => {
                    self.room = state.room;
                    epoch = state.epoch;
                    if let Some(member) = state.members.iter().find(|member| member.id == me) {
                        self.name.clone_from(&member.name);
                    }
                }
                ServerFrame::Result { id, error } => {
                    if error.is_some() {
                        files.rejected(*id);
                    }
                    if self
                        .pending_password
                        .as_ref()
                        .is_some_and(|(pending_id, _)| pending_id == id)
                        && let Some((_, updated)) = self.pending_password.take()
                        && error.is_none()
                    {
                        self.password = updated;
                    }
                    self.pending.remove(id);
                }
                ServerFrame::Direct { message } if message.recipient == me => {
                    timed(send(
                        &mut peer.send_stream,
                        &ClientFrame::Request {
                            id: Uuid::new_v4(),
                            command: Command::ConfirmDirect {
                                sender: message.sender.clone(),
                                message: message.id,
                            },
                        },
                    ))
                    .await?;
                }
                ServerFrame::Disconnected { reason, retry } => {
                    if *retry {
                        anyhow::bail!("{reason}");
                    }
                    self.events.send(LinkEvent::Closed(reason.clone())).await?;
                    return Ok(());
                }
                _ => {}
            }
            self.events.send(LinkEvent::Control(frame)).await?;
        }
    }
}
