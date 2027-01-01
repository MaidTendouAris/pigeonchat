mod devices;
use crate::{
    outbound::Outbound,
    protection::{Bucket, Protection},
};
use anyhow::{Context, Result, ensure};
use pigeon_protocol::*;
use ring::rand::{SecureRandom, SystemRandom};
use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    net::SocketAddr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use uuid::Uuid;

use crate::{
    Credentials,
    password::ServerPassword,
    store::{Store, now},
    transfer::FileSummary,
};

pub(crate) type TextIndex = HashMap<ChannelId, VecDeque<(i64, i64)>>;
#[derive(Default)]
struct WindowLimit(VecDeque<Instant>);
impl WindowLimit {
    fn active_count(&self, now: Instant) -> u16 {
        self.0
            .iter()
            .filter(|at| now.duration_since(**at) < Duration::from_secs(10))
            .count() as u16
    }
    fn take(&mut self, limit: u16) -> Result<()> {
        let now = Instant::now();
        while self
            .0
            .front()
            .is_some_and(|at| now.duration_since(*at) >= Duration::from_secs(10))
        {
            self.0.pop_front();
        }
        ensure!(
            self.0.len() < limit as usize,
            "消息请求过于频繁，请稍后重试"
        );
        self.0.push_back(now);
        Ok(())
    }
}
// A bounded burst fits one 20-row page, even for four-byte characters.
// Check before committing a post. Slow links never sleep under the voice lock.
struct ChatBudget {
    updated: Instant,
    available: f64,
}
impl ChatBudget {
    fn new() -> Self {
        Self {
            updated: Instant::now(),
            available: 256.0 * 1024.0,
        }
    }
    fn charge(&mut self, kbps: u16, bytes: usize) -> Result<()> {
        let rate = f64::from(kbps) * 125.0;
        let now = Instant::now();
        self.available = (self.available + now.duration_since(self.updated).as_secs_f64() * rate)
            .min(rate.max(256.0 * 1024.0));
        self.updated = now;
        ensure!(
            self.available >= bytes as f64,
            "消息流量已达上限，请缩短消息或稍后重试"
        );
        self.available -= bytes as f64;
        Ok(())
    }
}
fn page_size(messages: &[Message]) -> usize {
    messages
        .iter()
        .map(|m| m.text.len() + m.name.len() + 320 + m.state.reactions.len() * 80)
        .sum::<usize>()
        + 256
}
#[derive(Default)]
pub(crate) struct SessionCounters {
    voice_in_packets: AtomicU64,
    voice_in_bytes: AtomicU64,
    voice_out_packets: AtomicU64,
    voice_out_bytes: AtomicU64,
    control_in_packets: AtomicU64,
    control_in_bytes: AtomicU64,
    control_out_packets: AtomicU64,
    control_out_bytes: AtomicU64,
    keepalive_in_packets: AtomicU64,
    keepalive_in_bytes: AtomicU64,
    keepalive_out_packets: AtomicU64,
    keepalive_out_bytes: AtomicU64,
    keepalive_ids: Mutex<VecDeque<Uuid>>,
}

impl SessionCounters {
    pub(crate) fn record_voice_in(&self, bytes: u64) {
        self.voice_in_packets.fetch_add(1, Ordering::Relaxed);
        self.voice_in_bytes.fetch_add(bytes, Ordering::Relaxed);
    }

    pub(crate) fn record_voice_out(&self, bytes: u64) {
        self.voice_out_packets.fetch_add(1, Ordering::Relaxed);
        self.voice_out_bytes.fetch_add(bytes, Ordering::Relaxed);
    }

    pub(crate) fn record_control_in(&self, bytes: usize, keepalive: bool) {
        if keepalive {
            self.keepalive_in_packets.fetch_add(1, Ordering::Relaxed);
            self.keepalive_in_bytes
                .fetch_add(bytes as u64, Ordering::Relaxed);
        } else {
            self.control_in_packets.fetch_add(1, Ordering::Relaxed);
            self.control_in_bytes
                .fetch_add(bytes as u64, Ordering::Relaxed);
        }
    }

    pub(crate) fn record_control_out(&self, bytes: usize, keepalive: bool) {
        if keepalive {
            self.keepalive_out_packets.fetch_add(1, Ordering::Relaxed);
            self.keepalive_out_bytes
                .fetch_add(bytes as u64, Ordering::Relaxed);
        } else {
            self.control_out_packets.fetch_add(1, Ordering::Relaxed);
            self.control_out_bytes
                .fetch_add(bytes as u64, Ordering::Relaxed);
        }
    }

    pub(crate) fn mark_keepalive_request(&self, id: Uuid) {
        let mut ids = self.keepalive_ids.lock().expect("keepalive ids");
        if ids.len() >= 64 {
            ids.pop_front();
        }
        ids.push_back(id);
    }

    pub(crate) fn take_keepalive_reply(&self, id: Uuid) -> bool {
        let mut ids = self.keepalive_ids.lock().expect("keepalive ids");
        if let Some(pos) = ids.iter().position(|x| *x == id) {
            ids.remove(pos);
            true
        } else {
            false
        }
    }
}

#[derive(Clone, Copy)]
struct TelemetrySample {
    at: Instant,
    rtt_ms: f32,
    total_in_bytes: u64,
    total_out_bytes: u64,
    voice_in_bytes: u64,
    voice_out_bytes: u64,
    keepalive_in_bytes: u64,
    keepalive_out_bytes: u64,
    control_in_bytes: u64,
    control_out_bytes: u64,
}

struct SessionTelemetry {
    connected_at: Instant,
    last_active: Instant,
    last_sample: Instant,
    history: VecDeque<TelemetrySample>,
    client: ClientTelemetry,
    voice_seq: Option<(RoomEpoch, u32, Instant)>,
    voice_out_lost: u64,
}

fn loss_pct(lost: u64, total: u64) -> f32 {
    if total == 0 {
        0.0
    } else {
        ((lost.min(total) as f64 / total as f64) * 100.0) as f32
    }
}

fn combined_loss_pct(in_pct: f32, out_pct: f32) -> f32 {
    let p_in = (f64::from(in_pct) / 100.0).clamp(0.0, 1.0);
    let p_out = (f64::from(out_pct) / 100.0).clamp(0.0, 1.0);
    ((1.0 - (1.0 - p_in) * (1.0 - p_out)) * 100.0) as f32
}

fn quic_keepalive_counts(stats: &quinn::ConnectionStats) -> (u64, u64) {
    let in_pkts =
        stats.frame_tx.ping + stats.frame_tx.path_challenge + stats.frame_tx.path_response;
    let out_pkts =
        stats.frame_rx.ping + stats.frame_rx.path_challenge + stats.frame_rx.path_response;
    (in_pkts, out_pkts)
}

impl SessionTelemetry {
    fn new(stats: &quinn::ConnectionStats, counters: &SessionCounters) -> Self {
        let now = Instant::now();
        let initial = Self::make_sample(now, stats, counters);
        let mut history = VecDeque::with_capacity(64);
        history.push_back(initial);
        Self {
            connected_at: now,
            last_active: now,
            last_sample: now,
            history,
            client: ClientTelemetry::default(),
            voice_seq: None,
            voice_out_lost: 0,
        }
    }

    fn touch(&mut self) {
        self.last_active = Instant::now();
    }

    fn make_sample(
        now: Instant,
        stats: &quinn::ConnectionStats,
        counters: &SessionCounters,
    ) -> TelemetrySample {
        let (q_ka_in, q_ka_out) = quic_keepalive_counts(stats);
        let keepalive_in_bytes = q_ka_in
            .saturating_mul(36)
            .saturating_add(counters.keepalive_in_bytes.load(Ordering::Relaxed));
        let keepalive_out_bytes = q_ka_out
            .saturating_mul(36)
            .saturating_add(counters.keepalive_out_bytes.load(Ordering::Relaxed));
        TelemetrySample {
            at: now,
            rtt_ms: stats.path.rtt.as_secs_f32() * 1000.0,
            total_in_bytes: stats.udp_tx.bytes,
            total_out_bytes: stats.udp_rx.bytes,
            voice_in_bytes: counters.voice_in_bytes.load(Ordering::Relaxed),
            voice_out_bytes: counters.voice_out_bytes.load(Ordering::Relaxed),
            keepalive_in_bytes,
            keepalive_out_bytes,
            control_in_bytes: counters.control_in_bytes.load(Ordering::Relaxed),
            control_out_bytes: counters.control_out_bytes.load(Ordering::Relaxed),
        }
    }

    fn sample(&mut self, stats: &quinn::ConnectionStats, counters: &SessionCounters, now: Instant) {
        let sample = Self::make_sample(now, stats, counters);
        self.history.push_back(sample);
        self.last_sample = now;
        while self.history.len() > 62
            || (self.history.len() > 2
                && self
                    .history
                    .front()
                    .is_some_and(|s| now.duration_since(s.at) > Duration::from_secs(62)))
        {
            self.history.pop_front();
        }
    }

    fn note_voice_out(&mut self, epoch: RoomEpoch, seq: u32, now: Instant) {
        if let Some((prev_epoch, prev_seq, prev_at)) = self.voice_seq
            && prev_epoch == epoch
        {
            let diff = seq.wrapping_sub(prev_seq) as i32;
            if diff > 1 && diff <= 50 && now.duration_since(prev_at) < Duration::from_secs(2) {
                self.voice_out_lost = self.voice_out_lost.saturating_add((diff - 1) as u64);
            } else if (-50..0).contains(&diff) {
                self.voice_out_lost = self.voice_out_lost.saturating_sub(1);
                return;
            }
        }
        self.voice_seq = Some((epoch, seq, now));
    }

    fn rates(
        &self,
        now: Instant,
        current: &TelemetrySample,
        field: impl Fn(&TelemetrySample) -> u64,
    ) -> (u64, u64) {
        let cur_val = field(current);
        // 1-second window: find the newest sample at least 500ms old, or oldest available.
        let base_1s = self
            .history
            .iter()
            .rev()
            .find(|s| now.duration_since(s.at) >= Duration::from_millis(500))
            .or_else(|| self.history.front());
        let bps_1s = base_1s.map_or(0, |s| {
            let dt = now.duration_since(s.at).as_secs_f64().max(1.0);
            (cur_val.saturating_sub(field(s)) as f64 / dt) as u64
        });
        // 1-minute window: compare against the oldest sample within 60 seconds.
        let base_1m = self
            .history
            .iter()
            .find(|s| now.duration_since(s.at) <= Duration::from_secs(61))
            .or_else(|| self.history.front());
        let bps_1m = base_1m.map_or(0, |s| {
            let dt = now.duration_since(s.at).as_secs_f64().max(1.0);
            (cur_val.saturating_sub(field(s)) as f64 / dt) as u64
        });
        (bps_1s, bps_1m)
    }

    fn ping_and_jitter(&self, current_rtt_ms: f32) -> (f32, f32) {
        let n = self.history.len() + 1;
        if n < 2 {
            return (current_rtt_ms, 0.0);
        }
        let sum: f64 = self
            .history
            .iter()
            .map(|s| f64::from(s.rtt_ms))
            .sum::<f64>()
            + f64::from(current_rtt_ms);
        let mean = sum / n as f64;
        let var = (self
            .history
            .iter()
            .map(|s| {
                let d = f64::from(s.rtt_ms) - mean;
                d * d
            })
            .sum::<f64>()
            + (f64::from(current_rtt_ms) - mean).powi(2))
            / n as f64;
        (current_rtt_ms, var.sqrt() as f32)
    }
}

pub struct Community {
    bots: devices::Devices,
    access: AccessSettings,
    active_transport: TextTransport,
    max_sessions: u32,
    pub(super) guard: Arc<Protection>,
    pub(super) disk_low: bool,
    registrations: Bucket,
    work: Bucket,
    budget: ChatBudget,
    chat: ChatPolicy,
    index: TextIndex,
    chat_load: WindowLimit,
    page_load: WindowLimit,
    pub store: Store,
    pub(super) password: Option<ServerPassword>,
    profile: ServerProfile,
    announcement: String,
    locks: HashMap<ChannelId, ServerPassword>,
    channels: BTreeMap<ChannelId, Channel>,
    online: HashMap<MemberId, Session>,
    voice_rooms: HashMap<ChannelId, HashSet<MemberId>>,
    draining: bool,
    directory: Vec<OfflineMember>,
    next_epoch: u64,
    file_revision: u64,
    pub(crate) voice_bytes: [u64; 2],
    last_voice: Option<Instant>,
    speakers: usize,
    last_speaker_count: Instant,
    file_summary: Arc<Mutex<FileSummary>>,
}

struct Session {
    bot: Option<devices::Active>,
    bot_consent: HashSet<u64>,
    reading: Option<ChannelId>,
    reads: HashMap<ChannelId, i64>,
    sent: WindowLimit,
    pages: WindowLimit,
    recent: VecDeque<Uuid>,
    voice_sequence: i64,
    user: Member,
    epoch: RoomEpoch,
    connection: SessionConnection,
    outbound: Outbound,
    voice_budget: Bucket,
    voice_cursor: usize,
    voice_share: Bucket,
    last_spoke: Option<Instant>,
    work: Bucket,
    direct: VecDeque<(MemberId, Uuid)>,
    contacts: HashSet<MemberId>,
    voice_window: Instant,
    voice_count: u16,
    member_tools: bool,
    activity: bool,
    tools: bool,
    files: bool,
    channel_media: bool,
    r2_sha256: bool,
    priority: bool,
    commander: bool,
    targets: WhisperTargets,
    last_voice_request: Option<Instant>,
    last_poke: Option<Instant>,
    counters: Arc<SessionCounters>,
    telemetry: SessionTelemetry,
}

pub(super) enum PasswordJob {
    Check(ServerPassword, String),
    Replace(String),
}

pub(super) enum Proof {
    None,
    Checked(ServerPassword),
    Replacement(ServerPassword),
}

impl PasswordJob {
    pub(super) fn run(self) -> Result<Proof> {
        match self {
            Self::Check(hash, value) => {
                ensure!(hash.matches(&value), "频道密码不正确");
                Ok(Proof::Checked(hash))
            }
            Self::Replace(value) => Ok(Proof::Replacement(ServerPassword::hash(&value)?)),
        }
    }
}

impl Session {
    fn invalidate(&self) {
        if self.outbound.invalidate().is_err() {
            self.connection.close(4u8.into(), "控制消息积压".as_bytes());
        }
    }
    fn send(&self, event: ServerFrame) {
        if self.bot.is_some()
            && !matches!(
                event,
                ServerFrame::Bot { .. }
                    | ServerFrame::Result { .. }
                    | ServerFrame::Files { .. }
                    | ServerFrame::SearchResults { .. }
                    | ServerFrame::InvitesCreated { .. }
                    | ServerFrame::InviteInventory { .. }
                    | ServerFrame::Disconnected { .. }
            )
        {
            return;
        }
        if self.outbound.try_send(event).is_err() {
            self.connection.close(4u8.into(), "控制消息积压".as_bytes());
        }
    }
}

#[derive(Clone, Copy)]
enum Action {
    View,
    Join,
    Speak,
    Chat,
}

impl Community {
    pub fn new(
        store: Store,
        name: String,
        file_summary: Arc<Mutex<FileSummary>>,
        guard: Arc<Protection>,
    ) -> Result<Self> {
        let stored = store.channels()?;
        let expired: Vec<_> = stored
            .iter()
            .filter(|room| room.lifetime != ChannelLifetime::Permanent)
            .map(|room| room.id)
            .collect();
        if !expired.is_empty() {
            store.expire_channels(&expired)?;
        }
        let channels = stored
            .into_iter()
            .filter(|room| room.lifetime == ChannelLifetime::Permanent)
            .map(|channel| (channel.id, channel))
            .collect();
        let mut base = [0u8; 8];
        SystemRandom::new()
            .fill(&mut base)
            .map_err(|_| anyhow::anyhow!("Could not generate a voice session ID"))?;
        let password = store.server_password()?;
        let mut chat = store.chat_policy()?;
        if store.retention() == 0 {
            chat.text = false;
            chat.mail = false;
        }
        let directory = if chat.mail {
            store.recent_members()?
        } else {
            Vec::new()
        };
        Ok(Self {
            bots: devices::Devices::load(&store)?,
            access: store.access()?,
            active_transport: store.access()?.text_transport,
            max_sessions: store.max_sessions()?,
            guard,
            disk_low: false,
            registrations: Bucket::default(),
            work: Bucket::default(),
            budget: ChatBudget::new(),
            chat,
            index: store.text_index()?,
            chat_load: Default::default(),
            page_load: Default::default(),
            announcement: store.announcement()?,
            locks: store.channel_passwords()?,
            profile: store.profile(name)?,
            store,
            password,
            channels,
            online: HashMap::new(),
            voice_rooms: HashMap::new(),
            draining: false,
            directory,
            file_revision: 0,
            voice_bytes: [0; 2],
            last_voice: None,
            speakers: 1,
            last_speaker_count: Instant::now(),
            next_epoch: u64::from_be_bytes(base) >> 2,
            file_summary,
        })
    }

    pub(super) fn sample_telemetry(&mut self) {
        let now = Instant::now();
        for session in self.online.values_mut() {
            let stats = session.connection.stats();
            session.telemetry.sample(&stats, &session.counters, now);
        }
    }

    pub(super) fn touch_activity(&mut self, id: &str, voice_id: u64) {
        if self.is_current(id, voice_id)
            && let Some(session) = self.online.get_mut(id)
        {
            session.telemetry.touch();
        }
    }

    pub(super) fn is_keepalive_audio_probe(
        &self,
        id: &str,
        voice_id: u64,
        mic_muted: bool,
        deafened: bool,
    ) -> bool {
        self.is_current(id, voice_id)
            && self
                .online
                .get(id)
                .is_some_and(|s| s.user.mic_muted == mic_muted && s.user.deafened == deafened)
    }

    fn next_epoch(&mut self) -> u64 {
        self.next_epoch += 1;
        self.next_epoch
    }

    pub(super) fn drain(&mut self, enabled: bool) -> bool {
        self.draining = enabled;
        enabled && self.online.is_empty()
    }

    pub(super) fn admit(
        &mut self,
        credentials: Credentials,
        connection: SessionConnection,
        outbound: Outbound,
    ) -> Result<(u64, Arc<SessionCounters>)> {
        ensure!(!self.draining, "服务器正在维护，请稍后再连接");
        let Credentials {
            device,
            id,
            key,
            name,
            member_tools,
            activity,
            initial_channel,
            tools,
            files,
            channel_media,
            r2_sha256,
            password: _,
            invite,
            handshake_in_bytes,
            handshake_out_bytes,
        } = credentials;
        ensure!(
            self.online.len() < self.max_sessions as usize || self.online.contains_key(&id),
            "服务器人数已满"
        );
        let newcomer =
            device.is_none() && !self.bots.bindings.is_empty() && !self.store.known(&id)?;
        let bot = if device.is_some() {
            Some(self.active_bot(&id)?)
        } else {
            None
        };
        let profile = if let Some(b) = &bot {
            b.profile.clone()
        } else {
            self.store.admit_identity(
                &id,
                &key,
                &name,
                invite.as_deref(),
                self.access.invite_only,
                || {
                    ensure!(!self.disk_low, "磁盘空间不足，已暂停新身份注册");
                    let quota = f64::from(self.guard.config.new_guests_per_minute);
                    if !self
                        .registrations
                        .take(Instant::now(), quota / 60., quota, 1.)
                    {
                        self.guard
                            .counters
                            .guest_limited
                            .fetch_add(1, Ordering::Relaxed);
                        anyhow::bail!("服务器新身份注册繁忙，请稍后重试");
                    }
                    Ok(())
                },
            )?
        };
        if self.chat.mail {
            self.directory = self.store.recent_members()?;
        }
        let letters = if tools {
            self.store.mailbox(&id)?
        } else {
            Vec::new()
        };
        let room = initial_channel.filter(|room| {
            !self.locks.contains_key(room)
                && self.permitted(profile.role, *room, Action::Join)
                && self.room_has_space(*room, &id)
        });
        let reads = self.store.reads(&id)?;
        let voice_id = self.next_epoch();
        let previous = self.online.remove(&id);
        if let Some(previous) = &previous {
            previous
                .connection
                .close(3u8.into(), "同一身份已在另一客户端连接".as_bytes());
        }
        let counters = Arc::new(SessionCounters::default());
        counters.record_control_in(handshake_in_bytes, false);
        // Hello + Authenticate = 2 outgoing handshake frames.
        counters.control_out_packets.fetch_add(2, Ordering::Relaxed);
        counters
            .control_out_bytes
            .fetch_add(handshake_out_bytes as u64, Ordering::Relaxed);
        let initial_stats = connection.stats();
        let telemetry = SessionTelemetry::new(&initial_stats, &counters);
        self.online.insert(
            id.clone(),
            Session {
                bot,
                bot_consent: HashSet::new(),
                reading: None,
                reads,
                sent: Default::default(),
                pages: Default::default(),
                recent: VecDeque::new(),
                voice_sequence: 0,
                user: Member {
                    id: id.clone(),
                    voice_id,
                    name,
                    role: profile.role,
                    room,
                    server_muted: profile.muted,
                    mic_muted: false,
                    deafened: false,
                    away: None,
                    description: profile.description,
                    avatar: profile.avatar,
                    voice_granted: false,
                },
                epoch: voice_id,
                connection,
                outbound,
                voice_budget: Bucket::default(),
                voice_cursor: 0,
                voice_share: Bucket::default(),
                last_spoke: None,
                work: Bucket::default(),
                direct: VecDeque::new(),
                contacts: HashSet::new(),
                voice_window: Instant::now(),
                voice_count: 0,
                member_tools,
                activity,
                last_voice_request: None,
                tools,
                files,
                channel_media,
                r2_sha256,
                priority: false,
                commander: false,
                targets: WhisperTargets::default(),
                last_poke: None,
                counters: counters.clone(),
                telemetry,
            },
        );
        self.index_room(&id, previous.as_ref().and_then(|s| s.user.room), room);
        self.broadcast_snapshot();
        if !letters.is_empty() {
            self.send_to(&id, ServerFrame::Mailbox { letters });
        }
        match previous {
            Some(session) => self.channel_presence(&id, session.user.room, room),
            None => self.server_presence(&self.online[&id].user, Presence::ServerJoined),
        }
        self.send_access(&id);
        if newcomer {
            for peer in self.online.values().filter(|p| {
                p.bot
                    .as_ref()
                    .is_some_and(|b| b.grant.has(bot::FEED) && !b.subscriptions.is_empty())
            }) {
                self.notice(
                    &peer.user.id,
                    bot::Notice::MemberJoined {
                        member: id.clone(),
                        name: self.online[&id].user.name.clone(),
                    },
                );
            }
        }
        Ok((voice_id, counters))
    }

    pub fn leave(&mut self, id: &str, voice_id: u64) {
        if self.is_current(id, voice_id)
            && let Some(session) = self.online.remove(id)
        {
            self.index_room(id, session.user.room, None);
            self.record_last_seen(id);
            self.server_presence(&session.user, Presence::ServerLeft);
            self.broadcast_snapshot();
        }
    }

    fn record_last_seen(&mut self, id: &str) {
        if let Err(error) = self.store.touch_last_seen(id) {
            eprintln!(
                "could not update last_seen for {}: {}",
                crate::console::ascii(id),
                crate::console::diagnostic(&error)
            );
        }
        if self.chat.mail {
            match self.store.recent_members() {
                Ok(directory) => self.directory = directory,
                Err(error) => eprintln!(
                    "could not refresh offline directory: {}",
                    crate::console::diagnostic(&error)
                ),
            }
        }
    }

    pub(super) fn touch_online_last_seen(&mut self) {
        if self.online.is_empty() {
            return;
        }
        if let Err(error) = self
            .store
            .touch_last_seen_many(self.online.keys().map(String::as_str))
        {
            eprintln!(
                "could not update online last_seen timestamps: {}",
                crate::console::diagnostic(&error)
            );
        }
    }

    fn is_current(&self, id: &str, voice_id: u64) -> bool {
        self.online
            .get(id)
            .is_some_and(|session| session.user.voice_id == voice_id)
    }

    fn can_see_member(&self, viewer: Role, room: Option<ChannelId>) -> bool {
        room.is_none_or(|id| self.permitted(viewer, id, Action::View))
    }

    fn permitted(&self, role: Role, channel: ChannelId, action: Action) -> bool {
        if (!self.access.voice_enabled || self.channels.get(&channel).is_some_and(|c| c.text_only))
            && matches!(action, Action::Join | Action::Speak)
        {
            return false;
        }
        (!self
            .channels
            .get(&channel)
            .is_some_and(|room| room.category)
            || matches!(action, Action::View))
            && self.permitted_inherited(role, channel, action)
    }

    fn permitted_inherited(&self, role: Role, channel: ChannelId, action: Action) -> bool {
        let mut current = self.channels.get(&channel);
        let mut threshold = None;
        while let Some(room) = current {
            // A child cannot reveal a hidden ancestor.
            if room.access.view.is_some_and(|minimum| role < minimum) {
                return false;
            }
            threshold = threshold.or(match action {
                Action::View => room.access.view,
                Action::Join => room.access.join,
                Action::Speak => room.access.speak,
                Action::Chat => room.access.chat,
            });
            current = room.parent.and_then(|parent| self.channels.get(&parent));
        }
        self.channels.contains_key(&channel) && role >= threshold.unwrap_or(Role::Guest)
    }

    fn readable(&self, role: Role, room: ChannelId) -> bool {
        self.chat.text
            && self.store.retention() > 0
            && self.channels.get(&room).is_some_and(|c| c.text_only)
            && self.permitted_inherited(role, room, Action::Join)
    }
    fn text_state(&self, s: &Session, channel: i64) -> TextState {
        let mut state = TextState {
            channel,
            ..Default::default()
        };
        if let Some(ids) = self.index.get(&channel) {
            let through = s.reads.get(&channel).copied().unwrap_or(0);
            let cutoff = now() - 86400 * i64::from(self.chat.days.min(self.store.retention()));
            let start = ids.partition_point(|(_, at)| *at < cutoff);
            if let Some((id, _)) = ids.get(start) {
                state.oldest = *id;
                state.latest = ids.back().unwrap().0;
                state.unread =
                    (ids.len() - start.max(ids.partition_point(|(id, _)| *id <= through))) as u16;
            }
        }
        state
    }
    pub(super) fn housekeeping(
        shared: Arc<Mutex<Self>>,
        root: std::path::PathBuf,
        hourly: bool,
    ) -> Result<()> {
        let (days, guard, online) = {
            let c = shared.lock().unwrap();
            (
                c.store.retention(),
                c.guard.clone(),
                c.online.keys().cloned().collect::<Vec<_>>(),
            )
        };
        let db = Store::maintenance_store(&root.join("community.sqlite3"), days)?;
        for chunk in online.chunks(128) {
            db.touch_last_seen_many(chunk.iter().map(String::as_str))?;
        }
        if !hourly {
            return Ok(());
        }
        db.prune()?;
        db.trim_security(&guard.config)?;
        // Ordinary writes may run while a fresh index is being built. Never
        // install a stale index over a post or a policy change.
        for _ in 0..3 {
            let (revision, mail) = {
                let c = shared.lock().unwrap();
                (c.store.revision(), c.chat.mail)
            };
            let index = db.text_index()?;
            let directory = if mail {
                db.recent_members()?
            } else {
                Vec::new()
            };
            let mut c = shared.lock().unwrap();
            if revision == c.store.revision() {
                c.install_index(index, directory);
                return Ok(());
            }
        }
        let mut c = shared.lock().unwrap();
        let index = db.text_index()?;
        let directory = if c.chat.mail {
            db.recent_members()?
        } else {
            Vec::new()
        };
        c.install_index(index, directory);
        Ok(())
    }
    fn install_index(&mut self, index: TextIndex, directory: Vec<OfflineMember>) {
        let mut changed = false;
        if self.index != index {
            self.index = index;
            changed = true;
        }
        if self.chat.mail && self.directory != directory {
            self.directory = directory;
            changed = true;
        }
        if changed {
            self.broadcast_snapshot();
        }
    }
    fn offline(&self, role: Role) -> impl Iterator<Item = &OfflineMember> {
        self.directory
            .iter()
            .filter(move |u| {
                self.chat.mail && role >= Role::Member && !self.online.contains_key(&u.id)
            })
            .take(128)
    }

    pub(super) fn online_count(&self) -> usize {
        self.online.len()
    }
    pub(super) fn max_sessions(&self) -> u32 {
        self.max_sessions
    }

    pub(super) fn current_snapshot(&self, id: &str, voice: u64) -> Result<Snapshot> {
        ensure!(self.is_current(id, voice), "会话已结束");
        Ok(self.snapshot(&self.online[id]))
    }

    fn snapshot(&self, session: &Session) -> Snapshot {
        let role = session.user.role;
        let mut ordered: Vec<_> = self.channels.values().collect();
        ordered.sort_unstable_by_key(|channel| (channel.position, channel.id));
        let channels: Vec<_> = ordered
            .into_iter()
            .filter(|channel| {
                self.permitted(role, channel.id, Action::View)
                    && session
                        .bot
                        .as_ref()
                        .is_none_or(|b| b.grant.allows(channel.id))
            })
            .map(|channel| {
                let mut details = channel.clone();
                if !session.activity {
                    details.description.clear();
                    details.lifetime = ChannelLifetime::Permanent;
                }
                ChannelView {
                    channel: details,
                    can_join: self.permitted(role, channel.id, Action::Join)
                        || self.readable(role, channel.id),
                    can_speak: self.permitted(role, channel.id, Action::Speak)
                        || (session.user.room == Some(channel.id) && session.user.voice_granted),
                    can_chat: self.permitted(role, channel.id, Action::Chat)
                        && if channel.text_only {
                            self.readable(role, channel.id)
                        } else {
                            self.chat.voice
                        },
                }
            })
            .collect();
        let mut members: Vec<_> = self
            .online
            .values()
            .filter(|other| {
                self.can_see_member(role, other.user.room)
                    && session
                        .bot
                        .as_ref()
                        .is_none_or(|b| other.user.room.is_none_or(|r| b.grant.allows(r)))
            })
            .map(|other| {
                let mut member = other.user.clone();
                if !session.member_tools {
                    member.description.clear();
                    member.avatar = None;
                }
                if !session.activity {
                    member.away = None;
                }
                member
            })
            .collect();
        members.sort_by_key(|member| member.voice_id);
        let tools = session.tools.then(|| {
            let mut tools = CommunityTools {
                sync_history: true,
                offline: if session.channel_media && session.bot.is_none() {
                    self.offline(role).cloned().collect()
                } else {
                    Vec::new()
                },
                channel_media: session.channel_media,
                mail_days: if self.chat.mail {
                    self.store.mail_days()
                } else {
                    0
                },
                locked: channels
                    .iter()
                    .filter_map(|view| {
                        self.locks
                            .contains_key(&view.channel.id)
                            .then_some(view.channel.id)
                    })
                    .collect(),
                announcement: self.announcement.clone(),
                targets: session.targets.clone(),
                ..Default::default()
            };
            for member in &members {
                let other = &self.online[&member.id];
                if session.bot.is_none()
                    && let Some(b) = &other.bot
                {
                    for id in &b.grant.channels {
                        if channels.iter().any(|c| c.channel.id == *id)
                            && !tools.bot_channels.contains(id)
                        {
                            tools.bot_channels.push(*id);
                        }
                    }
                    if session.user.room.is_some() && session.user.room == member.room {
                        if b.listening {
                            tools.bot_listeners.push(member.id.clone());
                        }
                        if session.bot_consent.contains(&member.voice_id) {
                            tools.bot_consent.push(member.id.clone());
                        }
                    }
                }
                if other.priority {
                    tools.priority.push(member.voice_id);
                }
                if other.commander {
                    tools.commanders.push(member.voice_id);
                }
                if other.tools
                    && other.bot.is_none()
                    && member.id != session.user.id
                    && self.can_see_member(member.role, session.user.room)
                {
                    tools.receivers.push(member.voice_id);
                }
            }
            tools
                .targets
                .voices
                .retain(|id| tools.receivers.binary_search(id).is_ok());
            tools
        });
        let files = session.files.then(|| {
            self.online
                .values()
                .filter(|peer| {
                    peer.files
                        && self.can_see_member(session.user.role, peer.user.room)
                        && session.bot.is_none()
                        && peer.bot.is_none()
                })
                .map(|p| p.user.id.clone())
                .collect()
        });
        Snapshot {
            access: self.access,
            active_transport: self.active_transport,
            max_sessions: self.max_sessions,
            chat: self.chat,
            history_days: self.store.retention(),
            unread: channels
                .iter()
                .filter(|v| session.bot.is_none() && v.channel.text_only && v.can_join)
                .map(|v| self.text_state(session, v.channel.id))
                .collect(),
            files,
            server: self.profile.name.clone(),
            profile: self.profile.clone(),
            me: session.user.id.clone(),
            room: session.user.room,
            epoch: session.epoch,
            channels,
            members,
            member_tools: true,
            activity: session.activity,
            management: true,
            password_required: self.password.is_some(),
            tools: tools.map(Box::new),
        }
    }

    fn broadcast_snapshot(&mut self) {
        self.revalidate_bots();
        self.file_revision += 1;
        if let Err(error) = self.expire_empty_channels() {
            eprintln!(
                "could not expire temporary channels: {}",
                crate::console::diagnostic(&error)
            );
        }
        let lost: Vec<_> = self
            .online
            .iter()
            .filter(|(_, s)| s.reading.is_some_and(|r| !self.readable(s.user.role, r)))
            .map(|(id, _)| id.clone())
            .collect();
        for id in lost {
            self.online.get_mut(&id).unwrap().reading = None;
        }
        let by_voice: HashMap<_, _> = self
            .online
            .values()
            .map(|s| (s.user.voice_id, &s.user))
            .collect();
        let stale: Vec<_> = self
            .online
            .iter()
            .filter(|(_, session)| !session.targets.voices.is_empty())
            .filter_map(|(actor, session)| {
                let mut active = session.targets.voices.clone();
                active.retain(|voice| {
                    by_voice.get(voice).is_some_and(|other| {
                        self.can_see_member(session.user.role, other.room)
                            && self.can_see_member(other.role, session.user.room)
                    })
                });
                (active.len() != session.targets.voices.len()).then(|| (actor.clone(), active))
            })
            .collect();
        for (id, active) in stale {
            let next = self.next_epoch();
            let session = self.online.get_mut(&id).expect("active sender");
            session.targets.voices = active;
            session.epoch = next;
        }
        for session in self.online.values() {
            session.invalidate();
        }
    }

    fn occupied_branches(&self) -> HashSet<ChannelId> {
        let mut occupied = HashSet::new();
        for session in self.online.values() {
            let mut current = session.user.room;
            while let Some(room) = current.filter(|id| occupied.insert(*id)) {
                current = self.channels.get(&room).and_then(|channel| channel.parent);
            }
        }
        occupied
    }

    fn expire_empty_channels(&mut self) -> Result<()> {
        let temporary = self
            .channels
            .values()
            .filter(|room| room.lifetime == ChannelLifetime::Temporary);
        if temporary.clone().next().is_none() {
            return Ok(());
        }
        let occupied = self.occupied_branches();
        let empty: Vec<_> = temporary
            .map(|room| room.id)
            .filter(|id| !occupied.contains(id))
            .collect();
        if !empty.is_empty() {
            self.store.expire_channels(&empty)?;
            for id in empty {
                self.channels.remove(&id);
                self.locks.remove(&id);
            }
        }
        Ok(())
    }

    fn server_presence(&self, member: &Member, event: Presence) {
        for observer in self.online.values() {
            if observer.activity
                && observer.user.id != member.id
                && self.can_see_member(observer.user.role, member.room)
            {
                observer.send(ServerFrame::Presence {
                    event,
                    in_channel: member.room.is_some() && observer.user.room == member.room,
                    member: Some(member.name.clone()),
                });
            }
        }
    }

    fn move_to(&mut self, id: &str, room: ChannelId) -> Result<bool> {
        ensure!(self.access.voice_enabled, "语音服务已关闭");
        let user = &self.online.get(id).context("成员已离线")?.user;
        if user.room == Some(room) {
            return Ok(false);
        }
        ensure!(
            self.permitted(user.role, room, Action::Join),
            "此成员无权进入该频道"
        );
        ensure!(self.room_has_space(room, id), "目标频道已满");
        self.relocate(id, Some(room));
        Ok(true)
    }

    fn leave_voice(&mut self, id: &str) -> bool {
        if self
            .online
            .get(id)
            .is_some_and(|session| session.user.room.is_some())
        {
            self.relocate(id, None);
            true
        } else {
            false
        }
    }

    fn room_has_space(&self, room: ChannelId, moving: &str) -> bool {
        let limit = self.channels[&room].capacity as usize;
        limit == 0
            || self
                .voice_rooms
                .get(&room)
                .is_none_or(|members| members.len() - usize::from(members.contains(moving)) < limit)
    }

    fn index_room(&mut self, id: &str, from: Option<ChannelId>, to: Option<ChannelId>) {
        if from == to {
            return;
        }
        if let Some(s) = self.online.get(id) {
            for peer in self
                .online
                .values()
                .filter(|p| s.bot_consent.contains(&p.user.voice_id))
            {
                self.notice(&peer.user.id, bot::Notice::SpeakerRevoked);
            }
        }
        if let Some(s) = self.online.get_mut(id) {
            s.bot_consent.clear();
            if let Some(b) = &mut s.bot {
                b.listening = false;
                let v = s.user.voice_id;
                for other in self.online.values_mut() {
                    other.bot_consent.remove(&v);
                }
            }
        }
        if let Some(old) = from
            && let Some(members) = self.voice_rooms.get_mut(&old)
        {
            members.remove(id);
            if members.is_empty() {
                self.voice_rooms.remove(&old);
            }
        }
        if let Some(new) = to {
            self.voice_rooms
                .entry(new)
                .or_default()
                .insert(id.to_owned());
        }
    }

    fn sibling_ids(&self, parent: Option<ChannelId>) -> Vec<ChannelId> {
        let mut siblings: Vec<_> = self
            .channels
            .values()
            .filter(|room| room.parent == parent)
            .collect();
        siblings.sort_unstable_by_key(|room| (room.position, room.id));
        siblings.into_iter().map(|room| room.id).collect()
    }

    fn order_channel(
        &mut self,
        actor: &Member,
        channel: ChannelId,
        direction: ChannelOrder,
    ) -> Result<()> {
        ensure!(
            actor.role >= Role::Admin && self.permitted(actor.role, channel, Action::View),
            "无权排序此频道"
        );
        let old_parent = self.channels[&channel].parent;
        if let ChannelOrder::Place {
            parent: target_parent,
            anchor,
        } = direction
        {
            if target_parent != old_parent
                && let Some(p) = target_parent
            {
                ensure!(
                    self.permitted(actor.role, p, Action::View),
                    "父频道不存在或无权管理"
                );
                let mut ancestor = Some(p);
                while let Some(id) = ancestor {
                    ensure!(id != channel, "不能将频道移入自身或其子频道");
                    ancestor = self.channels.get(&id).and_then(|room| room.parent);
                }
                ensure!(
                    self.channels[&p].lifetime >= self.channels[&channel].lifetime,
                    "子频道不能比父频道保留更久"
                );
            }
            match anchor {
                ChannelAnchor::Before(id) | ChannelAnchor::After(id) => {
                    ensure!(
                        id != channel
                            && self.permitted(actor.role, id, Action::View)
                            && self
                                .channels
                                .get(&id)
                                .is_some_and(|room| room.parent == target_parent),
                        "目标排序位置无效"
                    );
                }
                ChannelAnchor::Start | ChannelAnchor::End => {}
            }
            let current_target = self.sibling_ids(target_parent);
            let mut next_target: Vec<_> = current_target
                .iter()
                .copied()
                .filter(|id| *id != channel)
                .collect();
            let index = match anchor {
                ChannelAnchor::Start => 0,
                ChannelAnchor::End => next_target.len(),
                ChannelAnchor::Before(id) => next_target
                    .iter()
                    .position(|candidate| *candidate == id)
                    .context("目标排序位置无效")?,
                ChannelAnchor::After(id) => {
                    next_target
                        .iter()
                        .position(|candidate| *candidate == id)
                        .context("目标排序位置无效")?
                        + 1
                }
            };
            next_target.insert(index, channel);
            if target_parent != old_parent {
                let old_siblings: Vec<_> = self
                    .sibling_ids(old_parent)
                    .into_iter()
                    .filter(|id| *id != channel)
                    .collect();
                self.store.place_channel(
                    &actor.id,
                    channel,
                    target_parent,
                    Some(&old_siblings),
                    &next_target,
                )?;
                self.channels
                    .get_mut(&channel)
                    .expect("moved channel")
                    .parent = target_parent;
                for (position, id) in old_siblings.into_iter().enumerate() {
                    self.channels.get_mut(&id).expect("old sibling").position = position as i64;
                }
                for (position, id) in next_target.into_iter().enumerate() {
                    self.channels.get_mut(&id).expect("new sibling").position = position as i64;
                }
                self.refresh_room_permissions(Some(channel));
                self.broadcast_snapshot();
            } else if next_target != current_target {
                self.store
                    .order_channels(&actor.id, channel, &next_target)?;
                for (position, id) in next_target.into_iter().enumerate() {
                    self.channels
                        .get_mut(&id)
                        .expect("sibling channel")
                        .position = position as i64;
                }
                self.broadcast_snapshot();
            }
            return Ok(());
        }
        let mut ids = self.sibling_ids(old_parent);
        let old = ids
            .iter()
            .position(|id| *id == channel)
            .expect("channel belongs to sibling list");
        let earlier = (0..old).filter(|i| self.permitted(actor.role, ids[*i], Action::View));
        let later =
            (old + 1..ids.len()).filter(|i| self.permitted(actor.role, ids[*i], Action::View));
        let target = match direction {
            ChannelOrder::First => earlier.into_iter().next(),
            ChannelOrder::Up => earlier.into_iter().next_back(),
            ChannelOrder::Down => later.into_iter().next(),
            ChannelOrder::Last => later.into_iter().next_back(),
            ChannelOrder::At(id) => {
                ensure!(
                    self.permitted(actor.role, id, Action::View)
                        && self.channels[&id].parent == old_parent,
                    "只能在同一层级拖动频道"
                );
                ids.iter()
                    .position(|candidate| *candidate == id && id != channel)
            }
            ChannelOrder::Place { .. } => unreachable!(),
        };
        if let Some(target) = target {
            ids.remove(old);
            ids.insert(target, channel);
            self.store.order_channels(&actor.id, channel, &ids)?;
            for (position, id) in ids.into_iter().enumerate() {
                self.channels
                    .get_mut(&id)
                    .expect("sibling channel")
                    .position = position as i64;
            }
            self.broadcast_snapshot();
        }
        Ok(())
    }

    fn relocate(&mut self, id: &str, room: Option<ChannelId>) {
        let epoch = self.next_epoch();
        if let Some(session) = self.online.get_mut(id) {
            let old_room = session.user.room;
            session.user.room = room;
            session.user.voice_granted = false;
            session.epoch = epoch;
            self.index_room(id, old_room, room);
            self.channel_presence(id, old_room, room);
        }
    }

    fn channel_presence(&self, id: &str, from: Option<ChannelId>, to: Option<ChannelId>) {
        if from == to {
            return;
        }
        for observer in self
            .online
            .values()
            .filter(|peer| peer.activity && peer.user.id != id)
        {
            let event = if to.is_some() && observer.user.room == to {
                Presence::ChannelJoined
            } else if from.is_some() && observer.user.room == from {
                Presence::ChannelLeft
            } else {
                continue;
            };
            if self.can_see_member(observer.user.role, observer.user.room) {
                observer.send(ServerFrame::Presence {
                    event,
                    in_channel: true,
                    member: self.online.get(id).map(|s| s.user.name.clone()),
                });
            }
        }
    }

    fn refresh_room_permissions(&mut self, changed: Option<ChannelId>) {
        // Rotate the media epoch as permissions change to reject in-flight packets.
        let updates: Vec<_> = self
            .online
            .values()
            .filter_map(|session| {
                let room = session.user.room?;
                // A deletion affects only users whose room disappeared. For an ACL edit
                // include descendants, since their effective rules may be inherited.
                let affected = match changed {
                    None => !self.channels.contains_key(&room),
                    Some(changed) => {
                        let mut cursor = Some(room);
                        let mut found = false;
                        while let Some(id) = cursor {
                            if id == changed {
                                found = true;
                                break;
                            }
                            cursor = self.channels.get(&id).and_then(|c| c.parent);
                        }
                        found
                    }
                };
                affected.then(|| {
                    let next = self
                        .permitted(session.user.role, room, Action::Join)
                        .then_some(room);
                    (session.user.id.clone(), next)
                })
            })
            .collect();
        for (id, room) in updates {
            self.relocate(&id, room);
        }
    }

    fn moderator(&self, actor: &Member, target: &str) -> Result<Member> {
        ensure!(actor.role >= Role::Admin, "需要管理员权限");
        let target = &self.online.get(target).context("成员已离线")?.user;
        ensure!(
            actor.role > target.role && self.can_see_member(actor.role, target.room),
            "无权管理此成员"
        );
        Ok(target.clone())
    }

    /// Authorize moderation against either an online session or a known offline user.
    /// Returns `(name, current_role, is_online)`.
    fn moderate_known(&self, actor: &Member, target: &str) -> Result<(String, Role, bool)> {
        if self.online.contains_key(target) {
            let other = self.moderator(actor, target)?;
            return Ok((other.name, other.role, true));
        }
        ensure!(actor.role >= Role::Admin, "需要管理员权限");
        ensure!(actor.id != target, "无权管理此成员");
        let (name, target_role, _) = self
            .store
            .member_summary(target)?
            .context("找不到该成员或已被封禁")?;
        ensure!(actor.role > target_role, "无权管理此成员");
        Ok((name, target_role, false))
    }

    fn send_to(&self, id: &str, frame: ServerFrame) {
        if let Some(session) = self.online.get(id) {
            session.send(frame);
        }
    }

    pub(super) fn search_reader(
        &mut self,
        actor: &str,
        voice: u64,
        room: ChannelId,
        query: &str,
        scope: SearchScope,
    ) -> Result<(Store, RoomEpoch, Vec<i64>, String)> {
        ensure!(self.is_current(actor, voice), "会话已结束");
        let session = &self.online[actor];
        let role = session.user.role;
        ensure!(
            session.tools
                && (session.bot.is_some() || session.reading == Some(room))
                && self.readable(role, room),
            "请先打开文字频道"
        );
        if matches!(scope, SearchScope::Server | SearchScope::Channel) {
            ensure!(self.chat.search, "服主未开启搜索");
            text_value(query, 1, 80)?;
        } else {
            ensure!(query.is_empty(), "无效的筛选条件");
        }
        let channels = if matches!(scope, SearchScope::Mentions | SearchScope::Server) {
            self.channels
                .keys()
                .copied()
                .filter(|&c| self.readable(role, c))
                .collect()
        } else {
            vec![room]
        };
        let name = session.user.name.clone();
        self.online.get_mut(actor).unwrap().pages.take(12)?;
        self.page_load.take(120)?;
        Ok((self.store.reader()?, self.chat.revision, channels, name))
    }
    pub(super) fn finish_search(
        &mut self,
        actor: &str,
        voice: u64,
        id: Uuid,
        result: Result<(ServerFrame, RoomEpoch)>,
    ) {
        if !self.is_current(actor, voice) {
            return;
        }
        let outcome = result.and_then(|(event, epoch)| {
            ensure!(
                self.chat.revision==epoch && matches!(&event,ServerFrame::SearchResults{channel,messages,..} if (self.online[actor].reading==Some(*channel)||self.online[actor].bot.as_ref().is_some_and(|b|b.grant.has(bot::HISTORY)&&b.grant.allows(*channel))) && self.readable(self.online[actor].user.role,*channel) && messages.iter().all(|m|self.readable(self.online[actor].user.role,m.channel))),
                "频道状态已变化，请重新检索"
            );
            if let ServerFrame::SearchResults{messages,..}=&event {
                self.budget.charge(self.chat.out_kbps,page_size(messages))?;
            }
            self.send_to(actor, event);
            Ok(())
        });
        self.complete_request(actor, id, outcome);
    }

    pub(super) fn password_job(
        &self,
        actor: &str,
        voice_id: u64,
        command: &mut Command,
    ) -> Result<Option<PasswordJob>> {
        ensure!(self.is_current(actor, voice_id), "会话已结束");
        let user = &self.online[actor].user;
        match command {
            Command::JoinLocked { channel, password } => {
                ensure!(
                    self.permitted(user.role, *channel, Action::Join),
                    "没有进入此频道的权限"
                );
                let hash = self
                    .locks
                    .get(channel)
                    .context("频道密码已移除，请重新加入")?;
                Ok(Some(PasswordJob::Check(
                    hash.clone(),
                    std::mem::take(password),
                )))
            }
            Command::SaveChannel {
                password: Some(value),
                ..
            } if !value.is_empty() => {
                ensure!(user.role >= Role::Admin, "需要管理员权限");
                Ok(Some(PasswordJob::Replace(std::mem::take(value))))
            }
            _ => Ok(None),
        }
    }

    pub(super) fn allow_work(
        &mut self,
        actor: &str,
        voice: u64,
        request: Uuid,
        command: &Command,
    ) -> bool {
        if !self.is_current(actor, voice) {
            return false;
        }
        let cost = match command {
            Command::CreateInvites { .. } => 32.,
            Command::SetTextTransport { .. }
            | Command::SetVoiceEnabled { .. }
            | Command::SetInviteOnly { .. } => 8.,
            Command::JoinLocked { .. } | Command::SetServerPassword { .. } => 12.,
            Command::SaveChannel { .. }
            | Command::ConfigureChat { .. }
            | Command::SetMaxSessions { .. }
            | Command::SetAvatar { .. }
            | Command::SetDescription { .. }
            | Command::SetAway { .. }
            | Command::Rename { .. }
            | Command::Join { .. }
            | Command::LeaveVoice
            | Command::SetAudio { .. }
            | Command::SetCommander { .. }
            | Command::SetWhisperTargets { .. }
            | Command::SearchHistory { .. }
            | Command::ClaimOwner { .. } => 4.,
            Command::Files { request }
                if matches!(
                    request.as_ref(),
                    files::FileRequest::Configure { .. }
                        | files::FileRequest::R2(_)
                        | files::FileRequest::Clean { .. }
                ) =>
            {
                6.
            }
            Command::Files { .. } | Command::GetMemberConnectionInfo { .. } => 2.,
            _ => 1.,
        };
        let now = Instant::now();
        let rate = 400. + self.online.len().min(500) as f64 * 4.;
        if !self
            .online
            .get_mut(actor)
            .unwrap()
            .work
            .take(now, 32., 96., cost)
            || !self.work.take(now, rate, rate * 2., cost)
        {
            self.guard
                .counters
                .control_limited
                .fetch_add(1, Ordering::Relaxed);
            self.complete_request(
                actor,
                request,
                Err(anyhow::anyhow!("操作过于频繁，请稍后重试")),
            );
            return false;
        }
        if self.disk_low
            && matches!(
                command,
                Command::Say { .. }
                    | Command::Mention { .. }
                    | Command::SendMail { .. }
                    | Command::SetAvatar { .. }
                    | Command::CreateInvites { .. }
            )
        {
            self.complete_request(
                actor,
                request,
                Err(anyhow::anyhow!("磁盘空间不足，暂时无法写入")),
            );
            return false;
        }
        match self.authorize_command(actor, request, command) {
            Ok(execute) => execute,
            Err(e) => {
                self.complete_request(actor, request, Err(e));
                false
            }
        }
    }

    pub(super) fn request(
        &mut self,
        actor: &str,
        voice_id: u64,
        id: Uuid,
        command: Command,
        proof: Result<Proof>,
    ) {
        if !self.is_current(actor, voice_id) {
            return;
        }
        let result = proof.and_then(|proof| {
            if bot::is_bot(actor) {
                self.check_bot_command(actor, &command)?;
            }
            self.execute(actor, id, command, proof)
        });
        self.complete_request(actor, id, result);
    }

    pub(super) fn is_owner_session(&self, actor: &str, voice_id: u64) -> bool {
        self.is_current(actor, voice_id)
            && !bot::is_bot(actor)
            && self.online[actor].user.role == Role::Owner
    }

    pub(super) fn password_request(
        &mut self,
        actor: &str,
        voice_id: u64,
        id: Uuid,
        password: Result<Option<ServerPassword>>,
    ) {
        if !self.is_current(actor, voice_id) {
            return;
        }
        let result = (|| {
            ensure!(
                self.is_owner_session(actor, voice_id),
                "只有服主可以修改服务器密码"
            );
            let password = password?;
            self.store.set_server_password(actor, password.as_ref())?;
            self.password = password;
            self.broadcast_snapshot();
            Ok(())
        })();
        self.complete_request(actor, id, result);
    }

    fn complete_request(&self, actor: &str, id: Uuid, result: Result<()>) {
        let error = match result {
            Ok(()) => None,
            Err(error) if error.downcast_ref::<rusqlite::Error>().is_some() => {
                eprintln!(
                    "database operation failed: {}",
                    crate::console::diagnostic(&error)
                );
                Some("服务器无法写入或读取数据".into())
            }
            Err(error) => Some(error.to_string()),
        };
        if bot::is_bot(actor) && error.is_some() {
            let _ = self.store.note(actor, "bot_failed", &id.to_string());
        }
        self.send_to(actor, ServerFrame::Result { id, error });
    }

    fn execute(
        &mut self,
        actor: &str,
        request: Uuid,
        command: Command,
        proof: Proof,
    ) -> Result<()> {
        let who = self.online[actor].user.clone();
        let role = who.role;
        // Background probes, telemetry heartbeats, read receipts, and inspecting
        // connection info must NOT reset the user's idle timer.
        let is_user_activity = !matches!(
            &command,
            Command::GetMemberConnectionInfo { .. }
                | Command::ReportTelemetry { .. }
                | Command::ConfirmDirect { .. }
                | Command::SetAudio { .. }
        );
        if is_user_activity {
            self.online
                .get_mut(actor)
                .expect("authenticated")
                .telemetry
                .touch();
        }
        if matches!(
            command,
            Command::Whisper { .. }
                | Command::Mention { .. }
                | Command::Say { .. }
                | Command::ChangeMessage { .. }
                | Command::SendMail { .. }
        ) {
            self.online
                .get_mut(actor)
                .unwrap()
                .sent
                .take(self.chat.burst)?;
            if let Some(owner) = self.online[actor].bot.as_ref().map(|b| b.owner.clone())
                && let Some(session) = self.online.get_mut(&owner)
            {
                session.sent.take(self.chat.burst)?;
            }
            self.chat_load.take(150)?;
        }
        let mut mentions = Vec::new();
        let command = match command {
            Command::Mention {
                channel,
                text,
                reply_to,
                members,
            } => {
                ensure!(
                    members.len() <= 16
                        && members.iter().all(|m| self
                            .online
                            .get(m)
                            .is_some_and(|s| self.can_see_member(role, s.user.room)
                                && text.contains(&format!("@{}", s.user.name)))),
                    "提及目标已改变"
                );
                mentions = members;
                Command::Say {
                    channel,
                    text,
                    reply_to,
                }
            }
            Command::Bot { op } => return self.bot_action(actor, request, *op),
            c => c,
        };
        match command {
            Command::Bot { .. } | Command::Mention { .. } => unreachable!(),
            Command::ListInvites { before } => {
                ensure!(role >= Role::Admin, "需要管理员权限");
                self.send_to(
                    actor,
                    ServerFrame::InviteInventory {
                        request: bot::is_bot(actor).then_some(request),
                        inventory: self.store.invites(before)?,
                    },
                );
            }
            Command::RevokeInvite { id } => {
                ensure!(role >= Role::Admin, "需要管理员权限");
                self.store.revoke_invite(actor, &id)?;
                self.send_to(
                    actor,
                    ServerFrame::InviteInventory {
                        request: bot::is_bot(actor).then_some(request),
                        inventory: self.store.invites(None)?,
                    },
                );
            }
            Command::SetServerProfile { mut profile } => {
                ensure!(role == Role::Owner, "仅服主可修改服务器资料");
                profile.name = name_value(&profile.name, 64)?.to_owned();
                profile.icon = text_value(&profile.icon, 0, 8)?.to_owned();
                ensure!(
                    !profile.icon.chars().any(char::is_control),
                    "图标不能包含控制字符"
                );
                profile.welcome = text_value(&profile.welcome, 0, 240)?.to_owned();
                self.store.save_profile(actor, &profile)?;
                self.profile = profile;
                self.broadcast_snapshot();
            }
            Command::ChangeMessage {
                channel,
                message_id,
                mut change,
            } => {
                ensure!(
                    self.readable(role, channel)
                        && (bot::is_bot(actor) || self.online[actor].reading == Some(channel)),
                    "请先打开文字频道"
                );
                if matches!(change, MessageChange::Pin(_)) {
                    ensure!(role >= Role::Admin, "仅管理员可置顶消息");
                } else {
                    ensure!(
                        self.permitted(role, channel, Action::Chat),
                        "无权向该频道发送消息"
                    );
                }
                if let MessageChange::Edit(text) = &mut change {
                    *text = text_value(text, 1, self.chat.characters as usize)?.to_owned();
                }
                let recipients: Vec<_> = self
                    .online
                    .iter()
                    .filter(|(_, s)| {
                        s.reading == Some(channel) && self.readable(s.user.role, channel)
                    })
                    .map(|(id, _)| id.clone())
                    .collect();
                let reaction = matches!(&change, MessageChange::React(_));
                let message =
                    self.store
                        .change_post(actor, channel, message_id, change, |msg| {
                            self.budget.charge(
                                self.chat.out_kbps,
                                page_size(std::slice::from_ref(msg)) * recipients.len(),
                            )
                        })?;
                let event = if !reaction {
                    "message.edited"
                } else if message.state.reactions.contains_key(actor) {
                    "reaction.added"
                } else {
                    "reaction.removed"
                };
                self.notify_post(&message, event, &[]);
                for id in recipients {
                    self.send_to(
                        &id,
                        ServerFrame::MessageChanged {
                            message: message.clone(),
                        },
                    );
                }
            }
            Command::CreateInvites {
                count,
                valid_minutes,
            } => {
                ensure!(role >= Role::Admin, "只有服主和管理员可以生成邀请码");
                let (codes, expires_at) = self.store.create_invites(actor, count, valid_minutes)?;
                self.send_to(
                    actor,
                    ServerFrame::InvitesCreated {
                        request,
                        codes,
                        expires_at,
                    },
                );
            }
            change @ (Command::SetVoiceEnabled { .. }
            | Command::SetTextTransport { .. }
            | Command::SetInviteOnly { .. }) => {
                ensure!(role == Role::Owner, "仅服主可调整服务器接入设置");
                let mut next = self.access;
                match change {
                    Command::SetVoiceEnabled { enabled } => next.voice_enabled = enabled,
                    Command::SetTextTransport { transport } => next.text_transport = transport,
                    Command::SetInviteOnly { enabled } => next.invite_only = enabled,
                    _ => unreachable!(),
                }
                if next != self.access {
                    self.store.save_access(actor, next)?;
                    let disable = self.access.voice_enabled && !next.voice_enabled;
                    self.access = next;
                    if disable {
                        self.voice_rooms.clear();
                        self.last_voice = None;
                        // One broadcast for the entire server, no quadratic presence storm.
                        let mut epoch = self.next_epoch;
                        for s in self.online.values_mut() {
                            epoch = epoch.wrapping_add(1);
                            s.epoch = epoch;
                            s.user.room = None;
                            s.user.voice_granted = false;
                            s.targets = WhisperTargets::default();
                            s.commander = false;
                            s.priority = false;
                            s.last_spoke = None;
                        }
                        self.next_epoch = epoch;
                    }
                    self.broadcast_snapshot();
                }
            }
            Command::SetMaxSessions { max_sessions } => {
                ensure!(role == Role::Owner, "只有服主可以修改服务器人数上限");
                if self.max_sessions != max_sessions {
                    self.store.set_max_sessions(actor, max_sessions)?;
                    self.max_sessions = max_sessions;
                    self.broadcast_snapshot();
                }
            }
            Command::ConfigureChat { mut policy } => {
                ensure!(role == Role::Owner, "只有服主可以修改消息策略");
                ensure!(
                    policy.revision == self.chat.revision,
                    "策略版本已变化，请刷新后重试"
                );
                ensure!(
                    !policy.text || self.store.retention() > 0,
                    "服务器 history_days 为 0，无法开启文字频道"
                );
                ensure!(
                    !policy.mail || self.store.retention() > 0,
                    "服务器 history_days 为 0，无法开启留言"
                );
                ensure!(
                    self.store.retention() == 0 || policy.days <= self.store.retention(),
                    "保留天数超出服务器上限"
                );
                policy.revision += 1;
                self.store.configure_chat(actor, policy)?;
                self.chat = policy;
                self.directory = if policy.mail {
                    self.store.recent_members()?
                } else {
                    Vec::new()
                };
                self.index = self.store.text_index()?;
                self.broadcast_snapshot();
            }
            Command::CloseText => {
                if self.online.get_mut(actor).unwrap().reading.take().is_some() {
                    self.file_revision += 1;
                }
            }
            Command::ReadText { channel, through } => {
                let s = &self.online[actor];
                ensure!(
                    self.readable(role, channel)
                        && s.reading == Some(channel)
                        && self
                            .index
                            .get(&channel)
                            .is_some_and(|ids| ids.binary_search_by_key(&through, |x| x.0).is_ok()),
                    "已读位置无效"
                );
                if through > s.reads.get(&channel).copied().unwrap_or_default() {
                    self.store.mark_read(actor, channel, through)?;
                    self.online
                        .get_mut(actor)
                        .unwrap()
                        .reads
                        .insert(channel, through);
                    let s = &self.online[actor];
                    s.send(ServerFrame::TextState {
                        state: self.text_state(s, channel),
                    });
                }
            }
            Command::Files { .. } => anyhow::bail!("文件服务不可用"),
            Command::LeaveVoice => {
                if self.leave_voice(actor) {
                    self.broadcast_snapshot();
                }
            }
            Command::Join { channel } | Command::JoinLocked { channel, .. } => {
                ensure!(
                    self.permitted(role, channel, Action::Join),
                    "没有进入此频道的权限"
                );
                match (self.locks.get(&channel), proof) {
                    (Some(current), Proof::Checked(checked)) => {
                        ensure!(current == &checked, "频道密码已更改，请重试")
                    }
                    (Some(_), _) => anyhow::bail!("此频道需要密码"),
                    (None, Proof::Checked(_)) => anyhow::bail!("频道密码已移除，请重新加入"),
                    _ => {}
                }
                if self.move_to(actor, channel)? {
                    self.broadcast_snapshot();
                }
            }
            Command::SetAnnouncement { text } => {
                ensure!(role >= Role::Admin, "需要管理员权限");
                let text = text_value(&text, 0, MAX_ANNOUNCEMENT)?;
                if self.announcement != text {
                    self.store.set_announcement(actor, text)?;
                    self.announcement = text.into();
                    self.broadcast_snapshot();
                }
            }
            Command::SetPriority { member, enabled } => {
                if member == actor {
                    ensure!(role >= Role::Admin, "需要管理员权限");
                } else {
                    self.moderator(&who, &member)?;
                }
                self.store.note(
                    actor,
                    if enabled {
                        "give_priority"
                    } else {
                        "remove_priority"
                    },
                    &member,
                )?;
                self.online
                    .get_mut(&member)
                    .expect("online member")
                    .priority = enabled;
                self.broadcast_snapshot();
            }
            Command::SetCommander { enabled } => {
                ensure!(
                    role >= Role::Member && self.online[actor].tools,
                    "需要成员权限和新版客户端"
                );
                self.online.get_mut(actor).expect("authenticated").commander = enabled;
                self.broadcast_snapshot();
            }
            Command::SetWhisperTargets { mut targets } => {
                ensure!(
                    role >= Role::Member && self.online[actor].tools,
                    "需要成员权限和新版客户端"
                );
                ensure!(targets.voices.len() <= self.online.len(), "喊话名单过长");
                targets.voices.sort_unstable();
                targets.voices.dedup();
                let reachable: HashSet<_> = self
                    .online
                    .values()
                    .filter(|other| {
                        other.tools
                            && other.user.id != actor
                            && self.can_see_member(role, other.user.room)
                            && self.can_see_member(other.user.role, who.room)
                    })
                    .map(|other| other.user.voice_id)
                    .collect();
                ensure!(
                    targets.voices.iter().all(|voice| reachable.contains(voice)),
                    "喊话对象不可达"
                );
                // Rotate only the media epoch. A target edit must not revoke temporary speech.
                let epoch = self.next_epoch();
                let session = self.online.get_mut(actor).expect("authenticated");
                session.targets = targets;
                session.epoch = epoch;
                session.invalidate();
            }
            Command::SearchHistory { .. } => anyhow::bail!("检索须由当前连接会话处理"),
            Command::Rename { name } => {
                let name = name_value(&name, MAX_NAME)?;
                if who.name != name {
                    self.store.rename(actor, name)?;
                    if let Some(item) = self.directory.iter_mut().find(|item| item.id == actor) {
                        item.name = name.into();
                    }
                    self.online.get_mut(actor).expect("authenticated").user.name = name.into();
                    self.broadcast_snapshot();
                }
            }
            Command::SetDescription { description } => {
                let description = text_value(&description, 0, MAX_DESCRIPTION)?;
                if who.description != description {
                    self.store.describe(actor, description)?;
                    self.online
                        .get_mut(actor)
                        .expect("authenticated")
                        .user
                        .description = description.into();
                    self.broadcast_snapshot();
                }
            }
            Command::SetAvatar { avatar } => {
                ensure!(
                    avatar
                        .as_ref()
                        .is_none_or(|avatar| avatar.decode_rgb().is_some()),
                    "头像数据格式无效"
                );
                if who.avatar != avatar {
                    self.store.set_avatar(actor, avatar.as_ref())?;
                    self.online
                        .get_mut(actor)
                        .expect("authenticated")
                        .user
                        .avatar = avatar;
                    self.broadcast_snapshot();
                }
            }
            Command::RequestVoice { channel } => self.request_voice(&who, channel)?,
            Command::GrantVoice {
                member,
                channel,
                granted,
            } => {
                let other = self.moderator(&who, &member)?;
                ensure!(other.room == Some(channel), "成员已切换频道");
                ensure!(!other.server_muted, "先解除该成员的服务端禁麦");
                if granted {
                    ensure!(
                        !self.permitted(other.role, channel, Action::Speak),
                        "成员已有发言权限"
                    );
                }
                if other.voice_granted != granted {
                    self.store.note(
                        actor,
                        if granted {
                            "grant_voice"
                        } else {
                            "revoke_voice"
                        },
                        &member,
                    )?;
                    let epoch = self.next_epoch();
                    let session = self.online.get_mut(&member).expect("moderated member");
                    session.user.voice_granted = granted;
                    session.epoch = epoch;
                    self.broadcast_snapshot();
                }
            }
            Command::History { channel, before }
            | Command::SyncHistory {
                channel, before, ..
            } => {
                ensure!(
                    self.readable(role, channel)
                        && (before.is_none()
                            || (bot::is_bot(actor) || self.online[actor].reading == Some(channel))),
                    "无权读取文字频道或语音频道无历史"
                );
                self.online.get_mut(actor).unwrap().pages.take(12)?;
                self.page_load.take(120)?;
                let (mut messages, more) = self.store.history(channel, before)?;
                let frame = if let Command::SyncHistory { known, .. } = command {
                    ensure!(
                        known.len() <= HISTORY_PAGE
                            && known.iter().all(|tag| files::valid_digest(tag)),
                        "无效的历史缓存索引"
                    );
                    let mut reused = Vec::new();
                    messages.retain(|m| {
                        if known.contains(&m.cache_tag()) {
                            reused.push(m.id);
                            false
                        } else {
                            true
                        }
                    });
                    self.budget.charge(
                        self.chat.out_kbps,
                        page_size(&messages) + 128 + reused.len() * 24,
                    )?;
                    ServerFrame::HistoryDelta {
                        request,
                        channel,
                        before,
                        reused,
                        messages,
                        more,
                    }
                } else {
                    self.budget
                        .charge(self.chat.out_kbps, page_size(&messages))?;
                    ServerFrame::History {
                        channel,
                        messages,
                        more,
                        before,
                    }
                };
                if self.online.get_mut(actor).unwrap().reading.replace(channel) != Some(channel) {
                    self.file_revision += 1;
                }
                self.send_to(actor, frame);
            }
            Command::Say {
                channel,
                text,
                reply_to,
            } => {
                ensure!(
                    self.permitted(role, channel, Action::Chat),
                    "无权向该频道发送消息"
                );
                let text = text_value(&text, 1, self.chat.characters as usize)?;
                if self.readable(role, channel) {
                    ensure!(
                        (bot::is_bot(actor) || self.online[actor].reading == Some(channel)),
                        "请先打开文字频道"
                    );
                    let cost = self
                        .online
                        .values()
                        .filter(|s| self.readable(s.user.role, channel))
                        .map(|s| {
                            if s.reading == Some(channel) {
                                text.len() + 640
                            } else {
                                128
                            }
                        })
                        .sum();
                    self.budget.charge(self.chat.out_kbps, cost)?;
                    if let Some(message) = self
                        .store
                        .say(actor, &who.name, request, channel, text, reply_to)?
                    {
                        self.store.save_mentions(message.id, &mentions)?;
                        self.notify_post(&message, "message.created", &mentions);
                        let ids = self.index.entry(channel).or_default();
                        ids.push_back((message.id, message.sent_at));
                        while ids.len() > self.chat.per_channel as usize {
                            ids.pop_front();
                        }
                        // The sender has already read their own message; advance their cursor
                        // immediately so their sidebar never flashes an unread badge.
                        self.store.mark_read(actor, channel, message.id)?;
                        if let Some(sender_session) = self.online.get_mut(actor) {
                            let entry = sender_session.reads.entry(channel).or_insert(0);
                            if message.id > *entry {
                                *entry = message.id;
                            }
                        }
                        for session in self
                            .online
                            .values()
                            .filter(|s| self.readable(s.user.role, channel))
                        {
                            if session.reading == Some(channel) {
                                session.send(ServerFrame::Message {
                                    message: message.clone(),
                                });
                            }
                            session.send(ServerFrame::TextState {
                                state: self.text_state(session, channel),
                            });
                        }
                    }
                    if bot::is_bot(actor)
                        && let Some(id) = self.store.post_id(actor, request)?
                    {
                        self.notice(actor, bot::Notice::Published { request, id });
                    }
                } else {
                    ensure!(
                        who.room == Some(channel) && self.chat.voice,
                        "仅限当前语音频道，或服主未开启语音频道文字"
                    );
                    let recipients = self
                        .online
                        .values()
                        .filter(|s| s.user.room == Some(channel))
                        .count();
                    self.budget
                        .charge(self.chat.out_kbps, recipients * (text.len() + 512))?;
                    // Session-local sequence numbers cannot reveal traffic in other rooms.
                    let sender = self.online.get_mut(actor).unwrap();
                    if sender.recent.contains(&request) {
                        return Ok(());
                    }
                    if sender.recent.len() == 128 {
                        sender.recent.pop_front();
                    }
                    sender.recent.push_back(request);
                    let sent_at = now();
                    for session in self
                        .online
                        .values_mut()
                        .filter(|s| s.user.room == Some(channel))
                    {
                        session.voice_sequence += 1;
                        session.send(ServerFrame::Message {
                            message: Message {
                                id: session.voice_sequence,
                                client_id: request,
                                channel,
                                sender: actor.to_owned(),
                                name: who.name.clone(),
                                text: text.to_owned(),
                                sent_at,
                                recalled: false,
                                recalled_by_admin: false,
                                state: Default::default(),
                                reply: None,
                            },
                        });
                    }
                }
            }
            Command::RecallMessage {
                channel,
                message_id,
            } => {
                ensure!(
                    self.readable(role, channel),
                    "只能在可访问的文字频道中撤回消息"
                );
                let Some((sender, sender_role, already_recalled)) =
                    self.store.message_meta(channel, message_id)?
                else {
                    anyhow::bail!("消息不存在或已过期");
                };
                ensure!(!already_recalled, "该消息已撤回");
                let is_self = sender == actor;
                ensure!(is_self || !bot::is_bot(actor), "Bot 仅可撤回自己的消息");
                let by_admin = !is_self;
                ensure!(
                    is_self || (role >= Role::Admin && role > sender_role),
                    "无权撤回此消息"
                );
                if self
                    .store
                    .recall_message(actor, channel, message_id, by_admin)?
                {
                    for session in self
                        .online
                        .values()
                        .filter(|s| self.readable(s.user.role, channel))
                    {
                        if !bot::is_bot(&sender)
                            && session
                                .bot
                                .as_ref()
                                .is_some_and(|b| b.subscriptions.contains(&channel))
                        {
                            session.send(ServerFrame::Bot {
                                notice: Box::new(bot::Notice::Recall {
                                    channel,
                                    id: message_id,
                                }),
                            });
                        }
                        if session.reading == Some(channel) {
                            session.send(ServerFrame::MessageRecalled {
                                channel,
                                message_id,
                                by_admin,
                            });
                        }
                    }
                }
            }
            Command::Whisper { member, text } => {
                ensure!(self.chat.direct, "服主未开启私聊消息");
                ensure!(member != actor, "不能向自己发送私聊");
                let text = text_value(&text, 1, self.chat.characters as usize)?;
                let other = &self.online.get(&member).context("对方当前不可达")?.user;
                ensure!(
                    self.can_see_member(role, other.room)
                        && self.can_see_member(other.role, who.room),
                    "对方当前不可达"
                );
                self.budget
                    .charge(self.chat.out_kbps, (text.len() + 640) * 2)?;
                let target = self.online.get_mut(&member).context("成员已离线")?;
                if target
                    .direct
                    .iter()
                    .any(|(sender, id)| sender == actor && *id == request)
                {
                    return Ok(());
                }
                if target.direct.len() == 128 {
                    target.direct.pop_front();
                }
                target.contacts.insert(actor.into());
                target.direct.push_back((actor.into(), request));
                let message = DirectMessage {
                    id: request,
                    sender: actor.into(),
                    sender_name: who.name,
                    recipient: member,
                    recipient_name: target.user.name.clone(),
                    text: text.into(),
                    sent_at: now(),
                };
                target.send(ServerFrame::Direct {
                    message: message.clone(),
                });
                self.online
                    .get_mut(actor)
                    .expect("authenticated")
                    .contacts
                    .insert(message.recipient.clone());
                self.send_to(actor, ServerFrame::Direct { message });
            }
            Command::SendMail { member, text } => {
                ensure!(self.chat.mail, "服务器已关闭留言");
                ensure!(
                    self.online[actor].tools && role >= Role::Member && member != actor,
                    "需要成员权限且不能向自己留言"
                );
                let text = text_value(&text, 1, self.chat.characters as usize)?;
                self.budget
                    .charge(self.chat.out_kbps, (text.len() + 512) * 2)?;
                let known = self.offline(role).any(|entry| entry.id == member)
                    || self.online[actor].contacts.contains(&member)
                    || self.online.get(&member).is_some_and(|other| {
                        other.tools
                            && self.can_see_member(role, other.user.room)
                            && self.can_see_member(other.user.role, who.room)
                    })
                    || self
                        .store
                        .mailbox(actor)?
                        .iter()
                        .any(|letter| letter.sender == member);
                ensure!(known, "只能向可见成员或已有会话的联系人留言");
                self.store
                    .send_mail(actor, &who.name, &member, text, request)?;
                self.online
                    .get_mut(actor)
                    .expect("authenticated")
                    .contacts
                    .insert(member.clone());
                if self.online.get(&member).is_some_and(|other| other.tools) {
                    self.send_to(
                        &member,
                        ServerFrame::Mailbox {
                            letters: self.store.mailbox(&member)?,
                        },
                    );
                }
            }
            Command::ReadMail { id } | Command::DeleteMail { id } => {
                ensure!(self.online[actor].tools, "客户端不支持收件箱");
                self.store
                    .change_mail(actor, id, matches!(command, Command::DeleteMail { .. }))?;
                self.send_to(
                    actor,
                    ServerFrame::Mailbox {
                        letters: self.store.mailbox(actor)?,
                    },
                );
            }
            Command::ConfirmDirect { sender, message } => {
                let direct = &mut self.online.get_mut(actor).expect("authenticated").direct;
                if let Some(index) = direct
                    .iter()
                    .position(|(from, id)| from == &sender && *id == message)
                {
                    direct.remove(index);
                    self.send_to(&sender, ServerFrame::DirectDelivered { id: message });
                }
            }
            Command::SetAudio {
                mic_muted,
                deafened,
            } => {
                let session = self.online.get_mut(actor).expect("authenticated");
                if session.user.mic_muted != mic_muted || session.user.deafened != deafened {
                    session.user.mic_muted = mic_muted;
                    session.user.deafened = deafened;
                    session.telemetry.touch();
                    self.broadcast_snapshot();
                }
            }
            Command::SetAway { message } => {
                let message = message
                    .as_deref()
                    .map(|text| text_value(text, 0, MAX_AWAY).map(str::to_owned))
                    .transpose()?;
                let user = &mut self.online.get_mut(actor).expect("authenticated").user;
                if user.away != message {
                    user.away = message;
                    self.broadcast_snapshot();
                }
            }
            Command::Poke { member, text } => {
                self.poke(&who, &member, &text)?;
            }
            Command::ClaimOwner { token } => {
                self.store.claim(actor, token.trim())?;
                self.online.get_mut(actor).expect("authenticated").user.role = Role::Owner;
                self.broadcast_snapshot();
            }
            Command::SaveChannel {
                channel,
                password,
                parent,
                name,
                topic,
                capacity,
                access,
                lifetime,
                description,
                category,
                text_only,
                voice_kbps,
            } => {
                ensure!(role >= Role::Admin, "需要管理员权限");
                if let Some(id) = channel {
                    ensure!(
                        self.permitted(role, id, Action::View),
                        "频道不存在或无权管理"
                    );
                } else {
                    ensure!(self.channels.len() < MAX_CHANNELS, "频道数量已达上限");
                }
                if let Some(p) = parent {
                    ensure!(
                        self.permitted(role, p, Action::View),
                        "父频道不存在或无权管理"
                    );
                }
                let mut ancestor = parent;
                while let Some(id) = ancestor {
                    ensure!(Some(id) != channel, "不能将频道移入自身或其子频道");
                    ancestor = self.channels.get(&id).and_then(|room| room.parent);
                }
                ensure!(
                    [access.view, access.join, access.speak, access.chat]
                        .into_iter()
                        .flatten()
                        .all(|minimum| minimum <= role),
                    "不可设置高于自身的频道角色要求"
                );
                ensure!(capacity <= MAX_SESSIONS, "人数上限不能超过 {MAX_SESSIONS}");
                let name = name_value(&name, MAX_NAME)?.to_owned();
                let topic = text_value(&topic, 0, MAX_TOPIC)?.to_owned();
                let existing = channel.and_then(|id| self.channels.get(&id));
                let lifetime = lifetime
                    .or_else(|| existing.map(|room| room.lifetime))
                    .unwrap_or_default();
                let category = category
                    .or_else(|| existing.map(|room| room.category))
                    .unwrap_or_default();
                let text_only = text_only
                    .or_else(|| existing.map(|c| c.text_only))
                    .unwrap_or(false);
                ensure!(
                    voice_kbps.is_none() || (!text_only && !category),
                    "仅语音频道可设置语音码率"
                );
                ensure!(
                    voice_kbps.is_none_or(|rate| VOICE_KBPS.contains(&rate)),
                    "请选择有效的语音码率档位"
                );
                let voice_kbps = (!text_only && !category).then(|| {
                    voice_kbps
                        .or_else(|| existing.and_then(|room| room.voice_kbps))
                        .unwrap_or(DEFAULT_VOICE_KBPS)
                });
                if let Some(old) = existing.filter(|c| c.text_only != text_only) {
                    ensure!(
                        !old.category
                            && !category
                            && old.lifetime == ChannelLifetime::Permanent
                            && lifetime == ChannelLifetime::Permanent,
                        "仅永久的非分组频道可转换类型"
                    );
                    ensure!(
                        self.online
                            .values()
                            .all(|s| s.user.room != Some(old.id) && s.reading != Some(old.id)),
                        "频道仍有成员正在使用，暂不能转换类型"
                    );
                    ensure!(
                        !text_only || self.chat.text && !self.locks.contains_key(&old.id),
                        "请先启用文字频道并移除频道密码"
                    );
                    ensure!(
                        text_only
                            || self
                                .channels
                                .values()
                                .any(|c| c.text_only && c.id != old.id),
                        "服务器至少需要保留一个文字频道作为入口"
                    );
                }
                ensure!(
                    !text_only
                        || ((existing.is_some() || self.chat.text)
                            && !category
                            && capacity == 0
                            && lifetime == ChannelLifetime::Permanent
                            && password.is_none()),
                    "文字频道须已启用、永久、无密码且不限制人数"
                );
                ensure!(
                    !category || lifetime == ChannelLifetime::Permanent,
                    "分组必须为永久类型"
                );
                ensure!(
                    parent.is_none_or(|id| self.channels[&id].lifetime >= lifetime),
                    "子频道不能比父频道保留更久"
                );
                ensure!(
                    channel.is_none_or(|id| self
                        .channels
                        .values()
                        .all(|room| { room.parent != Some(id) || room.lifetime <= lifetime })),
                    "有子频道的保留时间长于所选类型"
                );
                if lifetime == ChannelLifetime::Temporary {
                    if let Some(id) = channel {
                        ensure!(
                            self.occupied_branches().contains(&id),
                            "有成员在频道或其子频道中时才能改为临时频道"
                        );
                    } else {
                        ensure!(
                            access.join.is_some()
                                || parent.is_none_or(|id| self.permitted_inherited(
                                    role,
                                    id,
                                    Action::Join
                                )),
                            "新建临时频道时，创建者须能进入该频道"
                        );
                    }
                }
                let description = match description {
                    Some(text) => text_value(&text, 0, MAX_CHANNEL_DESCRIPTION)?.to_owned(),
                    None => existing.map_or_else(String::new, |room| room.description.clone()),
                };
                let position = existing.filter(|room| room.parent == parent).map_or_else(
                    || {
                        self.channels
                            .values()
                            .filter(|room| room.parent == parent)
                            .map(|room| room.position)
                            .max()
                            .unwrap_or_default()
                            + 1
                    },
                    |room| room.position,
                );
                let rules_changed = existing.is_some_and(|old| {
                    old.access != access
                        || old.category != category
                        || old.parent != parent
                        || old.text_only != text_only
                });
                let mut saved = Channel {
                    id: channel.unwrap_or_default(),
                    parent,
                    name,
                    topic,
                    capacity,
                    access,
                    lifetime,
                    description,
                    category,
                    text_only,
                    voice_kbps,
                    position,
                };
                let lock = match (password, proof) {
                    (Some(_), Proof::Replacement(hash)) => Some(hash),
                    (Some(value), _) if value.is_empty() => None,
                    (None, _) => self.locks.get(&saved.id).cloned(),
                    _ => anyhow::bail!("频道密码未校验"),
                };
                ensure!(
                    !category || lock.is_none(),
                    "频道分组不能设置密码，请先移除密码"
                );
                ensure!(
                    self.access.voice_enabled
                        || channel.is_some()
                        || lifetime != ChannelLifetime::Temporary,
                    "语音服务已关闭"
                );
                saved.id =
                    self.store
                        .save_channel(actor, &saved, channel.is_none(), lock.as_ref())?;
                if let Some(hash) = lock {
                    self.locks.insert(saved.id, hash);
                } else {
                    self.locks.remove(&saved.id);
                }
                let saved_id = saved.id;
                self.channels.insert(saved.id, saved);
                if rules_changed {
                    self.refresh_room_permissions(Some(saved_id));
                }
                if channel.is_none() && lifetime == ChannelLifetime::Temporary {
                    self.relocate(actor, Some(saved_id));
                }
                self.broadcast_snapshot();
            }
            Command::DeleteChannel { channel, recursive } => {
                ensure!(role >= Role::Admin, "需要管理员权限");
                ensure!(self.permitted(role, channel, Action::View), "频道不可删除");
                let mut branch = vec![channel];
                let mut index = 0;
                while let Some(parent) = branch.get(index).copied() {
                    let children = self
                        .channels
                        .values()
                        .filter(|room| room.parent == Some(parent));
                    for child in children {
                        ensure!(recursive, "频道下仍有子频道，请确认后删除整个分支");
                        ensure!(
                            self.permitted(role, child.id, Action::View),
                            "无权删除该分支中的所有频道"
                        );
                        branch.push(child.id);
                    }
                    index += 1;
                }
                let total_text = self.channels.values().filter(|c| c.text_only).count();
                let deleting_text = branch
                    .iter()
                    .filter(|id| self.channels.get(id).is_some_and(|c| c.text_only))
                    .count();
                ensure!(
                    deleting_text == 0 || deleting_text < total_text,
                    "服务器至少需要保留一个文字频道作为入口，无法删除最后一个文字频道"
                );
                self.store.delete_channel_branch(actor, &branch)?;
                for id in branch {
                    self.index.remove(&id);
                    self.channels.remove(&id);
                    self.locks.remove(&id);
                }
                self.refresh_room_permissions(None);
                self.broadcast_snapshot();
            }
            Command::OrderChannel { channel, direction } => {
                self.order_channel(&who, channel, direction)?
            }
            Command::SetServerPassword { .. } => {
                anyhow::bail!("密码变更须由当前连接会话处理");
            }
            Command::Move { member, channel } => {
                self.moderator(&who, &member)?;
                ensure!(
                    self.permitted(role, channel, Action::View),
                    "目标频道不可见"
                );
                ensure!(
                    !self.locks.contains_key(&channel),
                    "请让成员自行输入密码加入此频道"
                );
                if self.move_to(&member, channel)? {
                    if let Err(error) = self.store.note(actor, "move", &member) {
                        eprintln!(
                            "could not audit move: {}",
                            crate::console::diagnostic(&error)
                        );
                    }
                    self.broadcast_snapshot();
                }
            }
            Command::Mute { member, muted } => {
                let (_, _, is_online) = self.moderate_known(&who, &member)?;
                self.store.mute(actor, &member, muted)?;
                if is_online {
                    let room = self.online[&member].user.room;
                    self.online
                        .get_mut(&member)
                        .expect("moderated member")
                        .user
                        .server_muted = muted;
                    self.relocate(&member, room);
                }
                if let Some(entry) = self.directory.iter_mut().find(|item| item.id == member) {
                    entry.server_muted = muted;
                }
                self.broadcast_snapshot();
            }
            Command::Kick { member, reason } => {
                self.moderator(&who, &member)?;
                let reason = text_value(&reason, 0, 80)?;
                self.store.note(actor, "kick", &member)?;
                self.eject(&member, &format!("你已被管理员移出服务器。{reason}"));
            }
            Command::Ban { member, reason } => {
                let (name, _, is_online) = self.moderate_known(&who, &member)?;
                let reason = text_value(&reason, 0, 80)?;
                self.store.ban(actor, &member, &name, reason)?;
                if let Some(b) = self.bots.bindings.remove(&member) {
                    self.stop_device(&b.id);
                    self.store.save_device(&member, None)?;
                }
                self.directory.retain(|item| item.id != member);
                if is_online {
                    self.eject(&member, &format!("此身份已被封禁。{reason}"));
                } else {
                    self.broadcast_snapshot();
                }
            }
            Command::Unban { member } => {
                ensure!(role >= Role::Admin, "需要管理员权限");
                let member = if bot::is_bot(actor) {
                    self.store
                        .bans()?
                        .into_iter()
                        .find(|b| bot::member_handle(actor, &b.id) == member)
                        .context("请选择当前封禁列表中的用户")?
                        .id
                } else {
                    member
                };
                self.store.unban(actor, role, &member)?;
                if self.chat.mail {
                    self.directory = self.store.recent_members()?;
                    self.broadcast_snapshot();
                }
                self.send_to(
                    actor,
                    ServerFrame::Bans {
                        bans: self.store.bans()?,
                    },
                );
            }
            Command::ListBans => {
                ensure!(role >= Role::Admin, "需要管理员权限");
                let mut bans = self.store.bans()?;
                if bot::is_bot(actor) {
                    for ban in &mut bans {
                        ban.id = bot::member_handle(actor, &ban.id);
                    }
                    self.notice(actor, bot::Notice::Bans { request, bans });
                } else {
                    self.send_to(actor, ServerFrame::Bans { bans });
                }
            }
            Command::SetRole {
                member,
                role: new_role,
            } => {
                let (_, old_role, is_online) = self.moderate_known(&who, &member)?;
                ensure!(new_role < role, "只能授予低于自身的角色");
                self.store.set_role(actor, &member, new_role)?;
                if is_online {
                    let room = self.online[&member].user.room;
                    let session = self.online.get_mut(&member).expect("moderated member");
                    session.user.role = new_role;
                    if new_role < Role::Member {
                        session.commander = false;
                        session.targets = WhisperTargets::default();
                    }
                    if new_role < old_role {
                        session.priority = false;
                    }
                    let room = room.filter(|r| self.permitted(new_role, *r, Action::Join));
                    self.relocate(&member, room);
                }
                if let Some(entry) = self.directory.iter_mut().find(|item| item.id == member) {
                    entry.role = new_role;
                }
                self.broadcast_snapshot();
            }
            Command::ReportTelemetry { telemetry } => {
                self.online
                    .get_mut(actor)
                    .expect("authenticated")
                    .telemetry
                    .client = telemetry;
            }
            Command::GetMemberConnectionInfo { member } => {
                let info = self.member_connection_info(actor, role, &member)?;
                self.send_to(
                    actor,
                    ServerFrame::MemberConnectionInfo {
                        info: Box::new(info),
                    },
                );
            }
        }
        Ok(())
    }

    fn member_connection_info(
        &mut self,
        viewer_id: &str,
        viewer_role: Role,
        target_id: &str,
    ) -> Result<MemberConnectionInfo> {
        let now = Instant::now();
        let target_room = self.online.get(target_id).context("成员已离线")?.user.room;
        ensure!(
            self.can_see_member(viewer_role, target_room),
            "对方当前不可见"
        );
        let target_voice_kbps = target_room
            .and_then(|r| self.channels.get(&r))
            .and_then(|c| c.voice_kbps);
        let chat_burst_limit = self.chat.burst;
        let chat_out_kbps = self.chat.out_kbps;

        let target = self.online.get_mut(target_id).context("成员已离线")?;
        let stats = target.connection.stats();
        if now.duration_since(target.telemetry.last_sample) >= Duration::from_millis(500) {
            target.telemetry.sample(&stats, &target.counters, now);
        }
        let current = SessionTelemetry::make_sample(now, &stats, &target.counters);
        let (ping_ms, ping_jitter_ms) = target.telemetry.ping_and_jitter(current.rtt_ms);

        let connected_secs = now.duration_since(target.telemetry.connected_at).as_secs();
        let idle_secs = now.duration_since(target.telemetry.last_active).as_secs();

        let client_address = (!self.guard.config.proxied()
            && !target.connection.is_wss()
            && can_view_client_address(viewer_role, target.user.role, viewer_id == target.user.id))
        .then(|| {
            let remote = target.connection.remote_address();
            SocketAddr::new(remote.ip().to_canonical(), remote.port()).to_string()
        });
        let identity_fingerprint =
            can_view_fingerprint(viewer_role, target.user.role).then(|| target.user.id.clone());

        // Total QUIC path traffic & loss
        let total_loss_in = loss_pct(stats.path.lost_packets, stats.path.sent_packets);
        let total_loss_out = loss_pct(
            target.telemetry.client.lost_packets,
            target.telemetry.client.sent_packets,
        );
        let (total_bps_in_1s, total_bps_in_1m) =
            target.telemetry.rates(now, &current, |s| s.total_in_bytes);
        let (total_bps_out_1s, total_bps_out_1m) =
            target.telemetry.rates(now, &current, |s| s.total_out_bytes);
        let total = TrafficStats {
            loss_total_pct: combined_loss_pct(total_loss_in, total_loss_out),
            loss_in_pct: total_loss_in,
            loss_out_pct: total_loss_out,
            packets_in: stats.udp_tx.datagrams,
            packets_out: stats.udp_rx.datagrams,
            bytes_in: current.total_in_bytes,
            bytes_out: current.total_out_bytes,
            bps_in_1s: total_bps_in_1s,
            bps_out_1s: total_bps_out_1s,
            bps_in_1m: total_bps_in_1m,
            bps_out_1m: total_bps_out_1m,
        };

        // Voice / Speech traffic & loss
        let voice_in_pkts = target.counters.voice_in_packets.load(Ordering::Relaxed);
        let voice_out_pkts = target.counters.voice_out_packets.load(Ordering::Relaxed);
        let voice_loss_in = loss_pct(
            target.telemetry.client.voice_rx_lost,
            target
                .telemetry
                .client
                .voice_rx_packets
                .saturating_add(target.telemetry.client.voice_rx_lost),
        );
        let voice_loss_out = loss_pct(
            target.telemetry.voice_out_lost,
            voice_out_pkts.saturating_add(target.telemetry.voice_out_lost),
        );
        let (voice_bps_in_1s, voice_bps_in_1m) =
            target.telemetry.rates(now, &current, |s| s.voice_in_bytes);
        let (voice_bps_out_1s, voice_bps_out_1m) =
            target.telemetry.rates(now, &current, |s| s.voice_out_bytes);
        let speech = TrafficStats {
            loss_total_pct: combined_loss_pct(voice_loss_in, voice_loss_out),
            loss_in_pct: voice_loss_in,
            loss_out_pct: voice_loss_out,
            packets_in: voice_in_pkts,
            packets_out: voice_out_pkts,
            bytes_in: current.voice_in_bytes,
            bytes_out: current.voice_out_bytes,
            bps_in_1s: voice_bps_in_1s,
            bps_out_1s: voice_bps_out_1s,
            bps_in_1m: voice_bps_in_1m,
            bps_out_1m: voice_bps_out_1m,
        };

        // Keepalive traffic
        let (q_ka_in, q_ka_out) = quic_keepalive_counts(&stats);
        let ka_in_pkts =
            q_ka_in.saturating_add(target.counters.keepalive_in_packets.load(Ordering::Relaxed));
        let ka_out_pkts = q_ka_out.saturating_add(
            target
                .counters
                .keepalive_out_packets
                .load(Ordering::Relaxed),
        );
        let ka_loss_in = if ka_in_pkts > 0 { total_loss_in } else { 0.0 };
        let ka_loss_out = if ka_out_pkts > 0 { total_loss_out } else { 0.0 };
        let (ka_bps_in_1s, ka_bps_in_1m) = target
            .telemetry
            .rates(now, &current, |s| s.keepalive_in_bytes);
        let (ka_bps_out_1s, ka_bps_out_1m) = target
            .telemetry
            .rates(now, &current, |s| s.keepalive_out_bytes);
        let keepalive = TrafficStats {
            loss_total_pct: combined_loss_pct(ka_loss_in, ka_loss_out),
            loss_in_pct: ka_loss_in,
            loss_out_pct: ka_loss_out,
            packets_in: ka_in_pkts,
            packets_out: ka_out_pkts,
            bytes_in: current.keepalive_in_bytes,
            bytes_out: current.keepalive_out_bytes,
            bps_in_1s: ka_bps_in_1s,
            bps_out_1s: ka_bps_out_1s,
            bps_in_1m: ka_bps_in_1m,
            bps_out_1m: ka_bps_out_1m,
        };

        // Control stream traffic
        let ctrl_in_pkts = target.counters.control_in_packets.load(Ordering::Relaxed);
        let ctrl_out_pkts = target.counters.control_out_packets.load(Ordering::Relaxed);
        let ctrl_loss_in = if ctrl_in_pkts > 0 { total_loss_in } else { 0.0 };
        let ctrl_loss_out = if ctrl_out_pkts > 0 {
            total_loss_out
        } else {
            0.0
        };
        let (ctrl_bps_in_1s, ctrl_bps_in_1m) = target
            .telemetry
            .rates(now, &current, |s| s.control_in_bytes);
        let (ctrl_bps_out_1s, ctrl_bps_out_1m) = target
            .telemetry
            .rates(now, &current, |s| s.control_out_bytes);
        let control = TrafficStats {
            loss_total_pct: combined_loss_pct(ctrl_loss_in, ctrl_loss_out),
            loss_in_pct: ctrl_loss_in,
            loss_out_pct: ctrl_loss_out,
            packets_in: ctrl_in_pkts,
            packets_out: ctrl_out_pkts,
            bytes_in: current.control_in_bytes,
            bytes_out: current.control_out_bytes,
            bps_in_1s: ctrl_bps_in_1s,
            bps_out_1s: ctrl_bps_out_1s,
            bps_in_1m: ctrl_bps_in_1m,
            bps_out_1m: ctrl_bps_out_1m,
        };

        let chat_burst_used = target.sent.active_count(now);
        let history_pages_used = target.pages.active_count(now);
        let voice_pps_used = if target.voice_window.elapsed() < Duration::from_secs(1) {
            target.voice_count
        } else {
            0
        };
        let client_file_bps_in = target.telemetry.client.file_bps_in;
        let client_file_bps_out = target.telemetry.client.file_bps_out;
        let client_file_bytes_in = target.telemetry.client.file_bytes_in;
        let client_file_bytes_out = target.telemetry.client.file_bytes_out;
        let member = target.user.id.clone();

        let (
            file_enabled,
            file_up_kbps,
            file_down_kbps,
            file_stored_bytes,
            file_stored_limit_mib,
            file_stored_count,
            file_stored_count_limit,
            srv_file_rate,
            srv_file_total,
        ) = {
            let summary = self.file_summary.lock().expect("file summary");
            let stored = summary.stored.get(target_id).copied().unwrap_or((0, 0));
            let rate = summary.rates.get(target_id).copied().unwrap_or([0, 0]);
            let total = summary.totals.get(target_id).copied().unwrap_or([0, 0]);
            (
                summary.enabled,
                summary.user_up_kbps,
                summary.user_down_kbps,
                stored.0,
                summary.user_mib,
                stored.1,
                summary.user_count,
                rate,
                total,
            )
        };

        let file_bps_in = client_file_bps_in.max(srv_file_rate[0]);
        let file_bps_out = client_file_bps_out.max(srv_file_rate[1]);
        let file_bytes_in = client_file_bytes_in.max(srv_file_total[0]);
        let file_bytes_out = client_file_bytes_out.max(srv_file_total[1]);

        Ok(MemberConnectionInfo {
            member,
            connected_secs,
            idle_secs,
            ping_ms,
            ping_jitter_ms,
            client_address,
            identity_fingerprint,
            total,
            speech,
            keepalive,
            control,
            file_bps_in,
            file_bps_out,
            quota: MemberQuotaStats {
                chat_burst_used,
                chat_burst_limit,
                history_pages_used,
                history_pages_limit: 12,
                voice_pps_used,
                voice_pps_limit: 65,
                voice_target_kbps: target_voice_kbps,
                chat_out_kbps,
                file_enabled,
                file_up_kbps,
                file_down_kbps,
                file_stored_bytes,
                file_stored_limit_mib,
                file_stored_count,
                file_stored_count_limit,
                file_bytes_in,
                file_bytes_out,
                current_mtu: stats.path.current_mtu,
                cwnd: stats.path.cwnd,
                congestion_events: stats.path.congestion_events,
            },
        })
    }

    fn poke(&mut self, sender: &Member, recipient: &str, text: &str) -> Result<()> {
        ensure!(sender.id != recipient, "不能戳自己");
        let text = text_value(text, 0, MAX_POKE)?;
        let target = self.online.get(recipient).context("对方当前不可达")?;
        ensure!(
            self.can_see_member(sender.role, target.user.room)
                && self.can_see_member(target.user.role, sender.room),
            "对方当前不可达"
        );
        ensure!(target.activity, "对方的客户端暂不支持戳一戳");
        ensure!(
            self.online[&sender.id]
                .last_poke
                .is_none_or(|at| at.elapsed() >= Duration::from_secs(5)),
            "发送过于频繁，请稍后再试"
        );
        target.send(ServerFrame::Poked {
            name: sender.name.clone(),
            text: text.into(),
        });
        self.online
            .get_mut(&sender.id)
            .expect("authenticated")
            .last_poke = Some(Instant::now());
        Ok(())
    }

    fn request_voice(&mut self, member: &Member, channel: ChannelId) -> Result<()> {
        ensure!(member.room == Some(channel), "你已切换频道");
        ensure!(!member.server_muted, "你已被服务端禁麦");
        ensure!(
            !member.voice_granted && !self.permitted(member.role, channel, Action::Speak),
            "你已有发言权限"
        );
        let requested = self.online[&member.id].last_voice_request;
        ensure!(
            requested.is_none_or(|at| at.elapsed() >= Duration::from_secs(20)),
            "请稍等再申请发言"
        );
        let moderators: Vec<_> = self
            .online
            .values()
            .filter(|session| {
                session.member_tools
                    && session.user.role >= Role::Admin
                    && session.user.role > member.role
                    && self.permitted(session.user.role, channel, Action::View)
            })
            .collect();
        ensure!(!moderators.is_empty(), "当前没有可以处理申请的在线管理员");
        for moderator in moderators {
            moderator.send(ServerFrame::VoiceRequested {
                member: member.id.clone(),
                channel,
            });
        }
        self.online
            .get_mut(&member.id)
            .expect("authenticated")
            .last_voice_request = Some(Instant::now());
        Ok(())
    }

    fn eject(&mut self, id: &str, reason: &str) {
        if let Some(session) = self.online.remove(id) {
            self.index_room(id, session.user.room, None);
            session.connection.close(3u8.into(), reason.as_bytes());
            self.record_last_seen(id);
            self.server_presence(&session.user, Presence::ServerLeft);
            self.broadcast_snapshot();
        }
    }

    pub fn voice_active(&self) -> bool {
        self.last_voice
            .is_some_and(|t| t.elapsed() < Duration::from_secs(1))
    }

    pub fn relay(&mut self, actor: &str, voice_id: u64, mut frame: Voice) {
        if !self.access.voice_enabled {
            return;
        }
        let Some(session) = self.online.get_mut(actor) else {
            return;
        };
        let user = &session.user;
        if user.voice_id != voice_id
            || frame.epoch != session.epoch
            || !matches!(frame.speaker, 0 | WHISPER_BIT)
            || user.mic_muted
            || user.server_muted
            || user.deafened
        {
            return;
        }
        if session.voice_window.elapsed() >= Duration::from_secs(1) {
            session.voice_count = 0;
            session.voice_window = Instant::now();
        }
        if session.voice_count >= 65 {
            self.guard
                .counters
                .media_limited
                .fetch_add(1, Ordering::Relaxed);
            return;
        }
        session.voice_count += 1;
        let Some(room) = user.room else {
            return;
        };
        let (role, granted) = (user.role, user.voice_granted);
        if !granted && !self.permitted(role, room, Action::Speak) {
            return;
        }
        let directed = frame.speaker == WHISPER_BIT;
        let source = &self.online[actor];
        if directed && (role < Role::Member || !source.tools) {
            return;
        }
        let voice_len = frame.opus.len() as u64 + 20;
        let now = Instant::now();
        // Approximate UDP/IP + QUIC datagram header and authentication tag.
        let overhead = if source
            .connection
            .remote_address()
            .ip()
            .to_canonical()
            .is_ipv4()
        {
            56
        } else {
            76
        };
        let wire = voice_len as usize + overhead;
        let target = f64::from(
            self.channels[&room]
                .voice_kbps
                .unwrap_or(DEFAULT_VOICE_KBPS),
        );
        // Allow VBR peaks, but constrain long-term payload independent of packet rate.
        let rate = 125. * (target * 1.5).max(target + 12.);
        if self.last_speaker_count.elapsed() >= Duration::from_millis(100) {
            self.speakers = self
                .online
                .values()
                .filter(|s| {
                    s.last_spoke
                        .is_some_and(|t| now.duration_since(t) < Duration::from_millis(300))
                })
                .count()
                .max(1);
            self.last_speaker_count = now;
        }
        let mut share = usize::MAX;
        if let Some(speaker_session) = self.online.get_mut(actor) {
            if !speaker_session.voice_budget.take(
                now,
                rate,
                (rate * 0.25).max(960.),
                frame.opus.len() as f64,
            ) {
                self.guard
                    .counters
                    .media_limited
                    .fetch_add(1, Ordering::Relaxed);
                return;
            }
            speaker_session.last_spoke = Some(now);
            if self.guard.egress.congested() {
                let rate =
                    self.guard.config.egress_kbps as f64 * 125. * 0.94 / self.speakers as f64;
                share = (speaker_session
                    .voice_share
                    .available(now, rate, (rate * 0.1).max(1024.))
                    / wire as f64) as usize;
            }
            speaker_session.counters.record_voice_out(voice_len);
            speaker_session
                .telemetry
                .note_voice_out(frame.epoch, frame.sequence, now);
            speaker_session.telemetry.touch();
        }
        let source = &self.online[actor];
        self.voice_bytes[0] += voice_len;
        self.guard
            .counters
            .voice_rx
            .fetch_add(voice_len, Ordering::Relaxed);
        self.last_voice = Some(now);
        frame.speaker |= voice_id;
        let listening = |target: &&Session| {
            target.user.voice_id != voice_id
                && !target.user.deafened
                && target.bot.as_ref().is_none_or(|b| {
                    !directed
                        && b.listening
                        && source.bot.is_none()
                        && source.bot_consent.contains(&target.user.voice_id)
                })
        };
        let recipients: Vec<_> = if directed {
            self.online
                .values()
                .filter(listening)
                .filter(|target| {
                    target.tools
                        && target.user.room.is_some()
                        && (source
                            .targets
                            .voices
                            .binary_search(&target.user.voice_id)
                            .is_ok()
                            || (source.targets.commanders && target.commander))
                        && self.can_see_member(role, target.user.room)
                        && self.permitted(target.user.role, room, Action::View)
                })
                .collect()
        } else {
            // Ordinary audio only visits the current room. Keep the live room
            // check so a stale index can never deliver across rooms.
            self.voice_rooms
                .get(&room)
                .into_iter()
                .flatten()
                .filter_map(|id| self.online.get(id))
                .filter(listening)
                .filter(|target| target.user.room == Some(room))
                .collect()
        };
        let count = recipients.len();
        if count == 0 {
            return;
        }
        let start = source.voice_cursor % count;
        let allowed = self.guard.egress.media(now, wire, count.min(share));
        self.guard
            .counters
            .media_limited
            .fetch_add((count - allowed) as u64, Ordering::Relaxed);
        // Rotate the first recipient rather than consistently dropping the same listeners.
        let mut sent = 0;
        for index in 0..allowed {
            let target = recipients[(start + index) % count];
            frame.epoch = target.epoch;
            if target.connection.send_datagram(frame.encode()).is_ok() {
                sent += voice_len;
                target.counters.record_voice_in(voice_len);
            }
        }
        self.voice_bytes[1] += sent;
        self.guard
            .counters
            .voice_tx
            .fetch_add(sent, Ordering::Relaxed);
        let source = self.online.get_mut(actor).unwrap();
        source.voice_cursor = (start + allowed) % count;
        if share != usize::MAX {
            source.voice_share.consume(allowed * wire);
        }
    }
}

pub fn name_value(value: &str, max: usize) -> Result<&str> {
    let value = text_value(value, 1, max)?;
    ensure!(!value.chars().any(char::is_control), "名称不能包含控制字符");
    Ok(value)
}

fn text_value(value: &str, min: usize, max: usize) -> Result<&str> {
    let value = value.trim();
    ensure!(
        (min..=max).contains(&value.chars().count()),
        "文本长度须为 {min}–{max} 字"
    );
    ensure!(
        !value
            .chars()
            .any(|ch| ch.is_control() && ch != '\n' && ch != '\t'),
        "文本包含无效字符"
    );
    Ok(value)
}

impl Community {
    pub(super) fn file_error(&self, id: &str, session: u64, request: Uuid) {
        if self.is_current(id, session) {
            self.complete_request(
                id,
                request,
                Err(anyhow::anyhow!("文件服务繁忙或版本不支持")),
            );
        }
    }
    pub(super) fn file_contact(&self, id: &str, session: u64, target: &str) -> bool {
        self.is_current(id, session) && self.online[id].contacts.contains(target)
    }
    pub(super) fn file_view(&self, view: &mut crate::transfer::View) -> Vec<String> {
        if view.revision == Some(self.file_revision) {
            return Vec::new();
        }
        let mut changed = Vec::new();
        view.revision = Some(self.file_revision);
        view.rooms = self.channels.keys().copied().collect();
        view.users = self
            .online
            .iter()
            .map(|(id, s)| {
                let role = s.user.role;
                let room = s.user.room;
                let read = self
                    .channels
                    .keys()
                    .copied()
                    .filter(|r| {
                        self.readable(role, *r) && s.bot.as_ref().is_none_or(|b| b.grant.allows(*r))
                    })
                    .collect();
                if view
                    .users
                    .get(id)
                    .is_some_and(|old| old.role != role || old.read != read)
                {
                    changed.push(id.clone());
                }
                (
                    id.clone(),
                    crate::transfer::User {
                        device: s.bot.as_ref().map(|b| b.key.clone()),
                        session: s.user.voice_id,
                        reading: s.reading,
                        files: s.files,
                        channel_media: s.channel_media,
                        r2_sha256: s.r2_sha256,
                        name: s.user.name.clone(),
                        role,
                        room,
                        chat: self
                            .channels
                            .keys()
                            .copied()
                            .filter(|r| {
                                self.readable(role, *r)
                                    && s.bot.as_ref().is_none_or(|b| b.grant.allows(*r))
                                    && self.permitted(role, *r, Action::Chat)
                            })
                            .collect(),
                        read,
                        visible: self
                            .channels
                            .keys()
                            .copied()
                            .filter(|r| self.permitted(role, *r, Action::View))
                            .collect(),
                        connection: s.connection.clone(),
                        tx: s.outbound.clone(),
                    },
                )
            })
            .collect();
        changed
    }
}

#[test]
fn chat_burst_and_rate_limits_recover() {
    let mut requests = WindowLimit::default();
    requests.take(1).unwrap();
    assert!(requests.take(1).is_err());
    requests.0[0] -= Duration::from_secs(10);
    requests.take(1).unwrap();
    let mut budget = ChatBudget::new();
    budget.charge(32, 256 * 1024).unwrap();
    assert!(budget.charge(32, 8000).is_err());
    budget.updated -= Duration::from_secs(2);
    budget.charge(32, 8000).unwrap();
    budget.updated -= Duration::from_secs(120);
    assert!(budget.charge(32, 256 * 1024 + 1).is_err());
}
