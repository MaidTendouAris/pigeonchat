use crate::{
    ConnectError, Identity, Peer,
    peer::{classify, timed},
};
use pigeon_protocol::*;
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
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
    Online(Snapshot, ServerBuild),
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
    incoming_audio: Option<mpsc::Receiver<Voice>>,
    pub events: mpsc::Receiver<LinkEvent>,
    stop: Option<oneshot::Sender<()>>,
    auto_reconnect: Arc<AtomicBool>,
}

#[derive(Clone, Default)]
pub struct SessionOptions {
    pub password: Option<String>,
    pub invite: Option<String>,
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
                player: play_tx,
                events: events_tx,
                room: options.initial_channel,
                password: options.password,
                invite: options.invite,
                pending_password: None,
                room_unavailable: false,
                mic_muted: false,
                deafened: false,
                pending: BTreeMap::new(),
                reconnect,
            };
            tokio::select! {
                _ = stopped => {},
                _ = worker.run(voice_rx) => {},
            };
        });
        Self {
            commands: command_tx,
            outgoing_audio: voice_tx,
            incoming_audio: Some(play_rx),
            events: events_rx,
            stop: Some(stop),
            auto_reconnect,
        }
    }

    pub fn request(&self, id: Uuid, command: Command) -> bool {
        self.commands.try_send((id, command)).is_ok()
    }

    /// Transfer the only receiver to the audio worker for this connection.
    pub fn take_incoming_audio(&mut self) -> Option<mpsc::Receiver<Voice>> {
        self.incoming_audio.take()
    }

    pub fn worker_stopped(&self) -> bool {
        self.commands.is_closed() && self.events.is_empty()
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

// QUIC keep-alives and voice datagrams can continue while the ordered control
// stream is stuck. Only matching command results prove both directions work.
struct ControlHealth {
    last_ack: Instant,
    outstanding: BTreeMap<Uuid, Instant>,
    probe: Option<Uuid>,
}

impl ControlHealth {
    fn new(now: Instant) -> Self {
        Self {
            last_ack: now,
            outstanding: BTreeMap::new(),
            probe: None,
        }
    }

    fn sent(&mut self, id: Uuid, now: Instant) {
        self.outstanding.entry(id).or_insert(now);
    }

    fn acknowledge(&mut self, id: Uuid, now: Instant) -> bool {
        if self.outstanding.remove(&id).is_some() {
            self.last_ack = now;
        }
        if self.probe == Some(id) {
            self.probe = None;
            return true;
        }
        false
    }

    fn tick(&mut self, now: Instant) -> anyhow::Result<Option<Uuid>> {
        anyhow::ensure!(
            !self
                .outstanding
                .values()
                .any(|sent| now.duration_since(*sent) >= Duration::from_secs(10)),
            "控制请求超时，连接已失去响应"
        );
        if self.outstanding.is_empty()
            && now.duration_since(self.last_ack) >= Duration::from_secs(6)
        {
            let id = Uuid::new_v4();
            self.probe = Some(id);
            self.sent(id, now);
            return Ok(Some(id));
        }
        Ok(None)
    }
}

struct Worker {
    address: String,
    name: String,
    identity: Identity,
    pin: Option<String>,
    commands: mpsc::Receiver<(Uuid, Command)>,
    player: mpsc::Sender<Voice>,
    events: mpsc::Sender<LinkEvent>,
    room: Option<ChannelId>,
    password: Option<String>,
    invite: Option<String>,
    pending_password: Option<(Uuid, Option<String>)>,
    room_unavailable: bool,
    mic_muted: bool,
    deafened: bool,
    pending: BTreeMap<Uuid, Command>,
    reconnect: Arc<AtomicBool>,
}

impl Worker {
    async fn run(&mut self, mut voice: mpsc::Receiver<Voice>) {
        let _ = self.events.send(LinkEvent::Connecting).await;
        let mut delay = 1;
        let mut retrying = false;
        loop {
            let failure = match Peer::connect_with_invite(
                &self.address,
                &self.name,
                &self.identity,
                self.pin.as_deref(),
                self.password.as_deref(),
                self.room,
                self.invite.as_deref(),
            )
            .await
            {
                Ok((mut peer, mut state)) => {
                    self.invite = None;
                    if self.identity.1.is_some() {
                        self.identity.1 = Some(None);
                    }
                    delay = 1;
                    match self.restore(&mut peer, &mut state).await {
                        Ok(()) => {
                            // Commands queued on the previous connection must never execute
                            // against the replacement session (including voice and file actions).
                            if retrying {
                                while let Ok((id, _)) = self.commands.try_recv() {
                                    let _ = self
                                        .events
                                        .send(LinkEvent::Control(ServerFrame::Result {
                                            id,
                                            error: Some("连接中断，操作未发送，请重试".into()),
                                        }))
                                        .await;
                                }
                            }
                            while voice.try_recv().is_ok() {}
                            self.live(&mut peer, state, &mut voice).await
                        }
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
            retrying = true;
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
                    match receive_server(&mut peer.recv_stream).await? {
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
        Ok(())
    }

    async fn live(
        &mut self,
        peer: &mut Peer,
        state: Snapshot,
        voice: &mut mpsc::Receiver<Voice>,
    ) -> ConnectError {
        let connection = peer.connection.clone();
        // Keep servicing both media directions even while the GUI event queue
        // or a reliable stream write is blocked. Drop both futures on reconnect.
        let (route, media_route) = tokio::sync::watch::channel(self.media_route(state.epoch));
        let voice_rx = Arc::new(VoiceRxCounters::default());
        let player = self.player.clone();
        let result = tokio::select! {
            result = self.exchange(peer, state, route, voice_rx.clone()) => result,
            result = media(&connection, voice, player, media_route, voice_rx) => result,
        };
        match result {
            Ok(()) => ConnectError::Rejected("连接已关闭".into()),
            Err(error) => classify(&connection, error),
        }
    }

    fn media_route(&self, epoch: RoomEpoch) -> MediaRoute {
        MediaRoute {
            listen: self.room.is_some() && !self.deafened,
            mic_muted: self.mic_muted,
            epoch,
        }
    }

    async fn exchange(
        &mut self,
        peer: &mut Peer,
        state: Snapshot,
        route: tokio::sync::watch::Sender<MediaRoute>,
        voice_rx: Arc<VoiceRxCounters>,
    ) -> anyhow::Result<()> {
        self.pending_password = None;
        let mut epoch = state.epoch;
        let me = state.me.clone();
        let supported = state.files.is_some();
        self.events
            .send(LinkEvent::Online(state, peer.server_build.clone()))
            .await?;
        if std::mem::take(&mut self.room_unavailable) {
            self.events.send(LinkEvent::ChannelUnavailable).await?;
        }
        let (mut files, control) = crate::transfer::Engine::new(
            peer,
            self.identity.clone(),
            me.clone(),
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
        let mut health = ControlHealth::new(Instant::now());
        let mut latency = tokio::time::interval(Duration::from_secs(1));
        latency.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut last_file_bytes = (0u64, 0u64);
        let mut last_telemetry_at: Option<Instant> = None;
        let mut telemetry_ids: VecDeque<Uuid> = VecDeque::with_capacity(16);
        loop {
            let mut incoming = std::pin::pin!(receive_server(&mut peer.recv_stream));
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
                                route.send_replace(self.media_route(epoch));
                            }
                            Command::SetServerPassword { password } => {
                                self.pending_password = Some((id, password.clone()));
                            }
                            _ => {}
                        }
                        // File requests run on a separate queue with their own deadlines.
                        if !matches!(command,Command::Files{..}) {
                            health.sent(id, Instant::now());
                        }
                        timed(send(&mut peer.send_stream, &ClientFrame::Request { id, command })).await?;
                    }
                    _ = latency.tick() => {
                        if let Some(id)=health.tick(Instant::now())? {
                            // Reaffirm our current flags using the idempotent v2 operation.
                            // No snapshot is broadcast when they have not changed.
                            timed(send(&mut peer.send_stream, &ClientFrame::Request {
                                id, command: Command::SetAudio { mic_muted:self.mic_muted, deafened:self.deafened }
                            })).await?;
                        }
                        let stats = peer.connection.stats();
                        files.network(&stats);
                        let cur_file = files.file_bytes();
                        let file_bps_in = cur_file.0.saturating_sub(last_file_bytes.0);
                        let file_bps_out = cur_file.1.saturating_sub(last_file_bytes.1);
                        last_file_bytes = cur_file;
                        let now = Instant::now();
                        let should_report = last_telemetry_at
                            .is_none_or(|t| now.duration_since(t) >= Duration::from_secs(2))
                            || file_bps_in > 0
                            || file_bps_out > 0;
                        if should_report {
                            last_telemetry_at = Some(now);
                            let id = Uuid::new_v4();
                            if telemetry_ids.len() >= 16 {
                                telemetry_ids.pop_front();
                            }
                            telemetry_ids.push_back(id);
                            let telemetry = ClientTelemetry {
                                sent_packets: stats.path.sent_packets,
                                lost_packets: stats.path.lost_packets,
                                voice_rx_packets: voice_rx.packets.load(Ordering::Relaxed),
                                voice_rx_lost: voice_rx.lost.load(Ordering::Relaxed),
                                file_bps_in,
                                file_bps_out,
                                file_bytes_in: cur_file.0,
                                file_bytes_out: cur_file.1,
                            };
                            timed(send(
                                &mut peer.send_stream,
                                &ClientFrame::Request {
                                    id,
                                    command: Command::ReportTelemetry { telemetry },
                                },
                            ))
                            .await?;
                        }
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
                    route.send_replace(self.media_route(epoch));
                    if let Some(member) = state.members.iter().find(|member| member.id == me) {
                        self.name.clone_from(&member.name);
                    }
                }
                ServerFrame::Result { id, error } => {
                    if let Some(pos) = telemetry_ids.iter().position(|x| x == id) {
                        telemetry_ids.remove(pos);
                        continue;
                    }
                    if health.acknowledge(*id, Instant::now()) {
                        continue;
                    }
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

#[derive(Default)]
struct VoiceRxCounters {
    packets: AtomicU64,
    lost: AtomicU64,
}

#[derive(Clone, Copy)]
struct MediaRoute {
    listen: bool,
    mic_muted: bool,
    epoch: RoomEpoch,
}

async fn media(
    connection: &SessionConnection,
    outgoing: &mut mpsc::Receiver<Voice>,
    player: mpsc::Sender<Voice>,
    route: tokio::sync::watch::Receiver<MediaRoute>,
    voice_rx: Arc<VoiceRxCounters>,
) -> anyhow::Result<()> {
    let mut seq_state: HashMap<(RoomEpoch, u64), (u32, Instant)> = HashMap::new();
    loop {
        tokio::select! {
            datagram = connection.read_datagram() => {
                let current = *route.borrow();
                if let Some(voice) = Voice::decode(datagram?)
                    && current.listen && voice.epoch == current.epoch {
                    voice_rx.packets.fetch_add(1, Ordering::Relaxed);
                    let now = Instant::now();
                    let key = (voice.epoch, voice.speaker);
                    if let Some((prev_seq, prev_at)) = seq_state.get_mut(&key) {
                        let diff = voice.sequence.wrapping_sub(*prev_seq) as i32;
                        if diff > 1 && diff <= 50 && now.duration_since(*prev_at) < Duration::from_secs(2) {
                            voice_rx.lost.fetch_add((diff - 1) as u64, Ordering::Relaxed);
                            *prev_seq = voice.sequence;
                            *prev_at = now;
                        } else if (-50..0).contains(&diff) {
                            let cur = voice_rx.lost.load(Ordering::Relaxed);
                            if cur > 0 {
                                voice_rx.lost.store(cur - 1, Ordering::Relaxed);
                            }
                        } else {
                            *prev_seq = voice.sequence;
                            *prev_at = now;
                        }
                    } else {
                        if seq_state.len() >= 64 {
                            seq_state.retain(|_, (_, at)| now.duration_since(*at) < Duration::from_secs(30));
                        }
                        seq_state.insert(key, (voice.sequence, now));
                    }
                    let _ = player.try_send(voice);
                }
            }
            voice = outgoing.recv() => {
                let Some(voice) = voice else { return Ok(()) };
                let current = *route.borrow();
                if current.listen && !current.mic_muted && voice.epoch == current.epoch {
                    let _ = connection.send_datagram(voice.encode());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stalled_control_stream_times_out_even_with_unrelated_replies() {
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        let mut health = ControlHealth::new(start);
        assert!(health.tick(at(5)).unwrap().is_none());
        let probe = health.tick(at(6)).unwrap().unwrap();
        assert!(health.tick(at(12)).unwrap().is_none());
        assert!(health.acknowledge(probe, at(13)));
        assert!(health.tick(at(18)).unwrap().is_none());
        health.sent(Uuid::new_v4(), at(18));
        let other = Uuid::new_v4();
        health.sent(other, at(20));
        assert!(!health.acknowledge(other, at(24)));
        assert!(health.tick(at(28)).is_err());
        let mut idle = ControlHealth::new(start);
        assert!(idle.tick(at(6)).unwrap().is_some());
        assert!(idle.tick(at(16)).is_err());
    }
}
