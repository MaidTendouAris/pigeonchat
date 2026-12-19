use anyhow::{Context, Result, ensure};
use bytes::{BufMut, Bytes, BytesMut};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use uuid::Uuid;

pub mod files;

pub const VERSION: u16 = 2;
pub const ALPN: &[u8] = b"pigeonchat/1";
pub const DEFAULT_PORT: u16 = 49000;
pub const DEFAULT_TEXT: ChannelId = 1;
pub const DEFAULT_VOICE: ChannelId = 2;
pub const MAX_TEXT: usize = 2000;
pub const MAX_NAME: usize = 32;
pub const MAX_DESCRIPTION: usize = 160;
pub const MAX_CHANNEL_DESCRIPTION: usize = 512;
pub const MAX_AWAY: usize = 80;
pub const MAX_POKE: usize = 120;
pub const MAX_SERVER_PASSWORD: usize = 128;
pub const AVATAR_EDGE: u32 = 32;
const AVATAR_RGB: usize = (AVATAR_EDGE * AVATAR_EDGE * 3) as usize;
pub const MAX_TOPIC: usize = 160;
pub const MAX_CHANNELS: usize = 128;
pub const MAX_SESSIONS: usize = 64;
pub const HISTORY_PAGE: usize = 20;
const MAX_CONTROL: usize = 1024 * 1024;
const MAX_OPUS: usize = 480;
/// Reserved speaker bit. A client sends only this bit for directed speech.
/// The server stamps the real speaker ID and preserves the bit for recipients.
pub const WHISPER_BIT: u64 = 1 << 63;
pub const MAX_ANNOUNCEMENT: usize = 512;
pub const RATE: u32 = 48_000;
pub const FRAME_SAMPLES: usize = 960;
pub const AUTH_CONTEXT: &[u8] = b"PigeonChat v1 identity proof";

pub type ChannelId = i64;
pub type MemberId = String;
pub type RoomEpoch = u64;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct ChatPolicy {
    pub revision: u64,
    pub voice: bool,
    pub text: bool,
    pub direct: bool,
    pub mail: bool,
    pub search: bool,
    pub days: u16,
    pub per_channel: u16,
    pub characters: u16,
    pub burst: u16,
    pub out_kbps: u16,
}
impl Default for ChatPolicy {
    fn default() -> Self {
        Self {
            revision: 0,
            voice: false,
            text: true,
            mail: false,
            direct: false,
            search: false,
            days: 7,
            per_channel: 500,
            characters: 2000,
            burst: 10,
            out_kbps: 256,
        }
    }
}
impl ChatPolicy {
    pub fn validate(self) -> Result<()> {
        ensure!(
            (1..=90).contains(&self.days)
                && (1..=2000).contains(&self.per_channel)
                && (1..=MAX_TEXT).contains(&(self.characters as usize))
                && (1..=30).contains(&self.burst)
                && (32..=8192).contains(&self.out_kbps),
            "消息策略超出范围"
        );
        Ok(())
    }
}
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TextState {
    pub channel: ChannelId,
    pub oldest: i64,
    pub latest: i64,
    pub unread: u16,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum Role {
    #[default]
    Guest,
    Member,
    Admin,
    Owner,
}

impl Role {
    pub fn from_level(level: i64) -> anyhow::Result<Self> {
        match level {
            0 => Ok(Self::Guest),
            1 => Ok(Self::Member),
            2 => Ok(Self::Admin),
            3 => Ok(Self::Owner),
            _ => anyhow::bail!("Invalid role"),
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Access {
    pub view: Option<Role>,
    pub join: Option<Role>,
    pub speak: Option<Role>,
    pub chat: Option<Role>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelLifetime {
    Temporary,
    SemiPermanent,
    #[default]
    Permanent,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Channel {
    pub id: ChannelId,
    pub parent: Option<ChannelId>,
    pub name: String,
    pub topic: String,
    pub capacity: u16,
    pub access: Access,
    #[serde(default)]
    pub lifetime: ChannelLifetime,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default)]
    pub category: bool,
    #[serde(default)]
    pub text_only: bool,
    #[serde(skip)]
    pub position: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelView {
    pub channel: Channel,
    pub can_join: bool,
    pub can_speak: bool,
    pub can_chat: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Member {
    pub id: MemberId,
    pub voice_id: u64,
    pub name: String,
    pub role: Role,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room: Option<ChannelId>,
    pub server_muted: bool,
    pub mic_muted: bool,
    pub deafened: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub away: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<Avatar>,
    #[serde(default)]
    pub voice_granted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Avatar(std::sync::Arc<str>);

impl Avatar {
    pub fn from_rgb(rgb: &[u8]) -> Option<Self> {
        (rgb.len() == AVATAR_RGB).then(|| Self(STANDARD.encode(rgb).into()))
    }

    pub fn decode_rgb(&self) -> Option<Vec<u8>> {
        if self.0.len() != AVATAR_RGB * 4 / 3 {
            return None;
        }
        STANDARD
            .decode(self.0.as_bytes())
            .ok()
            .filter(|rgb| rgb.len() == AVATAR_RGB)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Snapshot {
    pub chat: ChatPolicy,
    pub history_days: u16,
    pub unread: Vec<TextState>,
    pub server: String,
    pub me: MemberId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room: Option<ChannelId>,
    pub epoch: RoomEpoch,
    pub channels: Vec<ChannelView>,
    pub members: Vec<Member>,
    #[serde(default)]
    pub member_tools: bool,
    #[serde(default)]
    pub activity: bool,
    #[serde(default)]
    pub management: bool,
    #[serde(default)]
    pub password_required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<Box<CommunityTools>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<Vec<MemberId>>,
}

/// Session-specific additions. Only visible rooms and voice IDs may be included.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CommunityTools {
    #[serde(default)]
    pub mail_days: u16,
    pub locked: Vec<ChannelId>,
    pub announcement: String,
    pub priority: Vec<u64>,
    pub commanders: Vec<u64>,
    pub receivers: Vec<u64>,
    pub targets: WhisperTargets,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WhisperTargets {
    pub voices: Vec<u64>,
    pub commanders: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub id: i64,
    pub client_id: Uuid,
    pub channel: ChannelId,
    pub sender: MemberId,
    pub name: String,
    pub text: String,
    pub sent_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectMessage {
    pub id: Uuid,
    pub sender: MemberId,
    pub sender_name: String,
    pub recipient: MemberId,
    pub recipient_name: String,
    pub text: String,
    pub sent_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Letter {
    pub id: i64,
    pub sender: MemberId,
    pub name: String,
    pub text: String,
    pub sent_at: i64,
    pub read: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Ban {
    pub id: MemberId,
    pub name: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientFrame {
    Hello {
        version: u16,
        #[serde(default)]
        member_tools: bool,
        #[serde(default)]
        activity: bool,
        #[serde(default)]
        tools: bool,
        #[serde(default)]
        files: bool,
    },
    Authenticate {
        public_key: Vec<u8>,
        signature: Vec<u8>,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        password: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        initial_channel: Option<ChannelId>,
    },
    Request {
        id: Uuid,
        command: Command,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Command {
    ConfigureChat {
        policy: ChatPolicy,
    },
    CloseText,
    ReadText {
        channel: ChannelId,
        through: i64,
    },
    Files {
        request: Box<files::FileRequest>,
    },
    Join {
        channel: ChannelId,
    },
    LeaveVoice,
    JoinLocked {
        channel: ChannelId,
        password: String,
    },
    SetAnnouncement {
        text: String,
    },
    SearchHistory {
        channel: ChannelId,
        query: String,
        before: Option<i64>,
    },
    SetPriority {
        member: MemberId,
        enabled: bool,
    },
    SetCommander {
        enabled: bool,
    },
    SetWhisperTargets {
        targets: WhisperTargets,
    },
    History {
        channel: ChannelId,
        before: Option<i64>,
    },
    Say {
        channel: ChannelId,
        text: String,
    },
    Whisper {
        member: MemberId,
        text: String,
    },
    SendMail {
        member: MemberId,
        text: String,
    },
    ReadMail {
        id: i64,
    },
    DeleteMail {
        id: i64,
    },
    ConfirmDirect {
        sender: MemberId,
        message: Uuid,
    },
    SetAudio {
        mic_muted: bool,
        deafened: bool,
    },
    SetAway {
        message: Option<String>,
    },
    Poke {
        member: MemberId,
        text: String,
    },
    Rename {
        name: String,
    },
    SetDescription {
        description: String,
    },
    SetAvatar {
        avatar: Option<Avatar>,
    },
    RequestVoice {
        channel: ChannelId,
    },
    GrantVoice {
        member: MemberId,
        channel: ChannelId,
        granted: bool,
    },
    ClaimOwner {
        token: String,
    },
    SaveChannel {
        /// Missing keeps the current verifier, empty explicitly removes it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        password: Option<String>,
        channel: Option<ChannelId>,
        parent: Option<ChannelId>,
        name: String,
        topic: String,
        capacity: u16,
        access: Access,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lifetime: Option<ChannelLifetime>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        category: Option<bool>,
        #[serde(default)]
        text_only: Option<bool>,
    },
    DeleteChannel {
        channel: ChannelId,
        #[serde(default)]
        recursive: bool,
    },
    OrderChannel {
        channel: ChannelId,
        direction: ChannelOrder,
    },
    SetServerPassword {
        password: Option<String>,
    },
    Move {
        member: MemberId,
        channel: ChannelId,
    },
    Mute {
        member: MemberId,
        muted: bool,
    },
    Kick {
        member: MemberId,
        reason: String,
    },
    Ban {
        member: MemberId,
        reason: String,
    },
    Unban {
        member: MemberId,
    },
    ListBans,
    SetRole {
        member: MemberId,
        role: Role,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Presence {
    ServerJoined,
    ServerLeft,
    ChannelJoined,
    ChannelLeft,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelAnchor {
    Start,
    End,
    Before(ChannelId),
    After(ChannelId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelOrder {
    First,
    Up,
    Down,
    Last,
    At(ChannelId),
    Place {
        parent: Option<ChannelId>,
        anchor: ChannelAnchor,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerFrame {
    TextState {
        state: TextState,
    },
    Files {
        event: Box<files::FileEvent>,
    },
    Challenge {
        nonce: Vec<u8>,
    },
    Snapshot {
        state: Snapshot,
    },
    Result {
        id: Uuid,
        error: Option<String>,
    },
    History {
        channel: ChannelId,
        messages: Vec<Message>,
        more: bool,
        before: Option<i64>,
    },
    Message {
        message: Message,
    },
    SearchResults {
        channel: ChannelId,
        query: String,
        messages: Vec<Message>,
        more: bool,
        before: Option<i64>,
    },
    Direct {
        message: DirectMessage,
    },
    Mailbox {
        letters: Vec<Letter>,
    },
    DirectDelivered {
        id: Uuid,
    },
    Bans {
        bans: Vec<Ban>,
    },
    VoiceRequested {
        member: MemberId,
        channel: ChannelId,
    },
    Presence {
        event: Presence,
        in_channel: bool,
    },
    Poked {
        name: String,
        text: String,
    },
    Disconnected {
        reason: String,
        retry: bool,
    },
}

pub fn transport() -> quinn::TransportConfig {
    let mut config = quinn::TransportConfig::default();
    config
        .keep_alive_interval(Some(std::time::Duration::from_secs(5)))
        .max_idle_timeout(Some(quinn::IdleTimeout::from(quinn::VarInt::from_u32(
            20_000,
        ))))
        .max_concurrent_bidi_streams(1u8.into())
        .stream_receive_window(262144u32.into())
        .receive_window(1048576u32.into())
        .send_window(1048576)
        .max_concurrent_uni_streams(0u8.into())
        .datagram_receive_buffer_size(Some(64 * 1024))
        .datagram_send_buffer_size(24 * 1024);
    config
}

pub async fn send<T: Serialize>(stream: &mut quinn::SendStream, frame: &T) -> Result<()> {
    let payload = serde_json::to_vec(frame)?;
    ensure!(payload.len() <= MAX_CONTROL, "Control message too large");
    stream.write_u32(payload.len() as u32).await?;
    stream.write_all(&payload).await?;
    Ok(())
}

pub async fn receive<T: DeserializeOwned>(stream: &mut quinn::RecvStream) -> Result<T> {
    let size = stream.read_u32().await? as usize;
    ensure!(
        (1..=MAX_CONTROL).contains(&size),
        "Invalid control message size"
    );
    let mut payload = vec![0; size];
    stream.read_exact(&mut payload).await?;
    serde_json::from_slice(&payload).context("Invalid control message")
}

pub fn auth_payload(connection: &quinn::Connection, nonce: &[u8]) -> Result<Vec<u8>> {
    ensure!(nonce.len() == 32, "Invalid server challenge");
    let mut binding = [0; 32];
    connection
        .export_keying_material(&mut binding, b"pigeonchat/1 identity", AUTH_CONTEXT)
        .map_err(|_| anyhow::anyhow!("Could not bind proof to TLS connection"))?;
    Ok([AUTH_CONTEXT, nonce, &binding].concat())
}

#[derive(Debug, Clone)]
pub struct Voice {
    pub epoch: RoomEpoch,
    pub speaker: u64,
    pub sequence: u32,
    pub opus: Bytes,
}

impl Voice {
    pub fn encode(&self) -> Bytes {
        let mut frame = BytesMut::with_capacity(20 + self.opus.len());
        frame.put_u64(self.epoch);
        frame.put_u64(self.speaker);
        frame.put_u32(self.sequence);
        frame.extend_from_slice(&self.opus);
        frame.freeze()
    }

    pub fn decode(frame: Bytes) -> Option<Self> {
        if !(21..=20 + MAX_OPUS).contains(&frame.len()) {
            return None;
        }
        Some(Self {
            epoch: u64::from_be_bytes(frame[..8].try_into().ok()?),
            speaker: u64::from_be_bytes(frame[8..16].try_into().ok()?),
            sequence: u32::from_be_bytes(frame[16..20].try_into().ok()?),
            opus: frame.slice(20..),
        })
    }
}
use base64::{Engine as _, engine::general_purpose::STANDARD};
