use anyhow::{Context, Result, ensure};
use bytes::{BufMut, Bytes, BytesMut};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
pub mod wire;
use uuid::Uuid;
pub use wire::{ControlReader, ControlWriter, SessionConnection};

pub mod bot;
pub mod files;

#[cfg(windows)]
pub fn dpapi(bytes: &[u8], encrypt: bool, label: &str) -> Result<Vec<u8>> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{
            CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
        },
    };
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len().try_into()?,
        pbData: bytes.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    // DPAPI reads the input slice and allocates the returned blob with LocalAlloc.
    unsafe {
        let ok = if encrypt {
            CryptProtectData(
                &input,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error())
                .with_context(|| format!("Windows 无法处理当前账户的{label}"));
        }
        let result = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(output.pbData.cast());
        Ok(result)
    }
}

pub const VERSION: u16 = 3;
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Parse a strict `MAJOR.MINOR.PATCH` stable release string (no leading zeros, prerelease, or build metadata).
pub fn parse_stable_release(release: &str) -> Option<(u64, u64, u64)> {
    fn parse_part(part: &str) -> Option<u64> {
        if part.is_empty()
            || !part.bytes().all(|b| b.is_ascii_digit())
            || (part.len() > 1 && part.starts_with('0'))
        {
            return None;
        }
        part.parse::<u64>().ok()
    }
    let mut parts = release.split('.');
    let major = parse_part(parts.next()?)?;
    let minor = parse_part(parts.next()?)?;
    let patch = parse_part(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

/// Clients and servers must share the same protocol version and `MAJOR.MINOR` release series.
/// Patch bumps (`X.Y.Z -> X.Y.(Z+1)`) are client-only changes and remain compatible with `X.Y.*` servers.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ServerBuild {
    pub protocol: u16,
    pub release: String,
    pub target: ServerTarget,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ServerTarget {
    WindowsX64,
    LinuxX64,
    #[serde(other)]
    Other,
}

impl ServerTarget {
    pub fn local() -> Self {
        match (std::env::consts::OS, std::env::consts::ARCH) {
            ("windows", "x86_64") => Self::WindowsX64,
            ("linux", "x86_64") if cfg!(target_env = "gnu") => Self::LinuxX64,
            _ => Self::Other,
        }
    }

    pub fn asset(self) -> Option<&'static str> {
        match self {
            Self::WindowsX64 => Some("pigeon-server-windows-x64.exe"),
            Self::LinuxX64 => Some("pigeon-server-linux-x64"),
            Self::Other => None,
        }
    }
}

impl ServerBuild {
    pub fn local() -> Self {
        Self {
            protocol: VERSION,
            release: APP_VERSION.into(),
            target: ServerTarget::local(),
        }
    }

    pub fn matches_client(&self, protocol: u16, release: &str) -> bool {
        if self.protocol != protocol {
            return false;
        }
        match (
            parse_stable_release(&self.release),
            parse_stable_release(release),
        ) {
            (Some((s_maj, s_min, _)), Some((c_maj, c_min, _))) => s_maj == c_maj && s_min == c_min,
            _ => !release.is_empty() && self.release == release,
        }
    }
}
pub const ALPN: &[u8] = b"pigeonchat/1";
pub const DEFAULT_PORT: u16 = 32579;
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
pub const DEFAULT_MAX_SESSIONS: u32 = 64;
pub const MAX_SESSIONS: u32 = i32::MAX as u32;
pub const fn default_max_sessions() -> u32 {
    DEFAULT_MAX_SESSIONS
}
pub const HISTORY_PAGE: usize = 20;
/// Maximum retention window for offline member last-seen timestamps (7 days).
pub const LAST_SEEN_MAX_DAYS: i64 = 7;
pub const LAST_SEEN_MAX_SECS: i64 = LAST_SEEN_MAX_DAYS * 86_400;
const MAX_CONTROL: usize = 1024 * 1024;
const MAX_SNAPSHOT: usize = 8 * MAX_CONTROL;
const MAX_OPUS: usize = 480;
/// Reserved speaker bit. A client sends only this bit for directed speech.
/// The server stamps the real speaker ID and preserves the bit for recipients.
pub const WHISPER_BIT: u64 = 1 << 63;
pub const MAX_ANNOUNCEMENT: usize = 512;
pub const RATE: u32 = 48_000;
pub const FRAME_SAMPLES: usize = 960;
pub const DEFAULT_VOICE_KBPS: u16 = 28;
pub const VOICE_KBPS: &[u16] = &[8, 12, 16, 20, 24, 28, 32, 40, 48, 64, 96, 128];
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

/// Identity fingerprints are only visible to Admins and Owners, and Admins must
/// never see an Owner's identity fingerprint.
pub fn can_view_fingerprint(viewer: Role, target: Role) -> bool {
    match viewer {
        Role::Owner => true,
        Role::Admin => target != Role::Owner,
        Role::Guest | Role::Member => false,
    }
}

/// Client IP:port addresses are visible to the user themselves, to Owners for
/// all members, and to Admins for non-Owner members.
pub fn can_view_client_address(viewer: Role, target: Role, is_self: bool) -> bool {
    is_self || can_view_fingerprint(viewer, target)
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
    pub capacity: u32,
    pub access: Access,
    #[serde(default)]
    pub lifetime: ChannelLifetime,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default)]
    pub category: bool,
    #[serde(default)]
    pub text_only: bool,
    /// Opus VBR target for one sender. Absent on legacy snapshots and non-voice rooms.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_kbps: Option<u16>,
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

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextTransport {
    #[default]
    Quic,
    Wss,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AccessSettings {
    pub text_transport: TextTransport,
    pub voice_enabled: bool,
    pub invite_only: bool,
}

impl Default for AccessSettings {
    fn default() -> Self {
        Self {
            text_transport: TextTransport::Quic,
            voice_enabled: true,
            invite_only: false,
        }
    }
}

pub const MAX_INVITES: u16 = 500;
pub const MAX_INVITE_MINUTES: u32 = 365 * 24 * 60;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ServerProfile {
    pub name: String,
    pub icon: String,
    pub welcome: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Invitation {
    pub id: String,
    pub suffix: String,
    pub expires: i64,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct InviteInventory {
    pub available: u32,
    pub redeemed: u64,
    pub items: Vec<Invitation>,
    pub next: Option<i64>,
}
// Keep email addresses, handles in URLs and repeated @ signs out of completion.
pub fn mention_boundary(text: &str, at: usize) -> bool {
    let left = &text[..at];
    if left.ends_with(|c: char| c.is_ascii_alphanumeric() || "_.%+-/@＠".contains(c)) {
        return false;
    }
    let word = left
        .rsplit(|c: char| c.is_whitespace() || "（「“，。；！、【".contains(c))
        .next()
        .unwrap_or("");
    !word.contains("://")
        && !word
            .get(..4)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("www."))
        && !(word.contains('.') && word.contains('/'))
}

pub fn mentions_user(text: &str, name: &str, id: &str) -> bool {
    text.match_indices(['@', '＠']).any(|(at, sign)| {
        let Some(tail) = text[at + sign.len()..].strip_prefix(name) else {
            return false;
        };
        if !mention_boundary(text, at) {
            return false;
        }
        if let Some(hash) = tail.strip_prefix('#') {
            return hash
                .strip_prefix(id.get(..8).unwrap_or(id))
                .is_some_and(|rest| !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_'));
        }
        !tail.starts_with(|c: char| c.is_alphanumeric() || "_@".contains(c))
    })
}
pub const REACTIONS: [&str; 8] = ["👍", "👎", "❤️", "😂", "🎉", "😮", "✅", "👀"];
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum MessageChange {
    Edit(String),
    React(String),
    Pin(bool),
}
#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct MessageState {
    pub edited: bool,
    pub pinned: bool,
    pub reactions: std::collections::BTreeMap<MemberId, String>,
}
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SearchScope {
    #[default]
    Channel,
    Server,
    Mentions,
    Pins,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Snapshot {
    #[serde(default)]
    pub access: AccessSettings,
    #[serde(default)]
    pub active_transport: TextTransport,
    #[serde(default = "default_max_sessions")]
    pub max_sessions: u32,
    pub chat: ChatPolicy,
    pub history_days: u16,
    pub unread: Vec<TextState>,
    pub server: String,
    #[serde(default)]
    pub profile: ServerProfile,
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OfflineMember {
    pub id: MemberId,
    pub name: String,
    /// Unix timestamp (seconds) when this member was last seen online.
    /// Omitted when unknown or older than `LAST_SEEN_MAX_DAYS`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen: Option<i64>,
    #[serde(default)]
    pub role: Role,
    #[serde(default, skip_serializing_if = "is_false")]
    pub server_muted: bool,
}

/// Session-specific additions. Only visible rooms and voice IDs may be included.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CommunityTools {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bot_channels: Vec<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bot_listeners: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bot_consent: Vec<String>,
    #[serde(default)]
    pub sync_history: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub offline: Vec<OfflineMember>,
    #[serde(default)]
    pub channel_media: bool,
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

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageReply {
    pub id: i64,
    pub sender: MemberId,
    pub name: String,
    pub excerpt: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub recalled: bool,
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
    #[serde(default, skip_serializing_if = "is_false")]
    pub recalled: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub recalled_by_admin: bool,
    #[serde(default)]
    pub state: MessageState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply: Option<MessageReply>,
}

impl Message {
    /// Includes the content and client UUID so restoring an older server backup
    /// cannot silently reuse a different post with the same numeric row ID.
    pub fn cache_tag(&self) -> String {
        let payload = serde_json::to_vec(self).expect("serializable message");
        hex::encode(ring::digest::digest(&ring::digest::SHA256, &payload))
    }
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

/// Direction-split traffic counters from the inspected member's perspective:
/// `in` = Server -> Client, `out` = Client -> Server.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct TrafficStats {
    pub loss_total_pct: f32,
    pub loss_in_pct: f32,
    pub loss_out_pct: f32,
    pub packets_in: u64,
    pub packets_out: u64,
    pub bytes_in: u64,
    pub bytes_out: u64,
    pub bps_in_1s: u64,
    pub bps_out_1s: u64,
    pub bps_in_1m: u64,
    pub bps_out_1m: u64,
}

/// Active per-member limits, quotas and QUIC transport path state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberQuotaStats {
    pub chat_burst_used: u16,
    pub chat_burst_limit: u16,
    pub history_pages_used: u16,
    pub history_pages_limit: u16,
    pub voice_pps_used: u16,
    pub voice_pps_limit: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_target_kbps: Option<u16>,
    pub chat_out_kbps: u16,
    pub file_enabled: bool,
    pub file_up_kbps: u32,
    pub file_down_kbps: u32,
    pub file_stored_bytes: u64,
    pub file_stored_limit_mib: u32,
    pub file_stored_count: u32,
    pub file_stored_count_limit: u32,
    pub file_bytes_in: u64,
    pub file_bytes_out: u64,
    pub current_mtu: u16,
    pub cwnd: u64,
    pub congestion_events: u64,
}

/// Periodic client-observed telemetry reported to the server without resetting idle time.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientTelemetry {
    pub sent_packets: u64,
    pub lost_packets: u64,
    pub voice_rx_packets: u64,
    pub voice_rx_lost: u64,
    pub file_bps_in: u64,
    pub file_bps_out: u64,
    pub file_bytes_in: u64,
    pub file_bytes_out: u64,
}

/// Detailed live connection telemetry for an online member.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemberConnectionInfo {
    pub member: MemberId,
    pub connected_secs: u64,
    pub idle_secs: u64,
    pub ping_ms: f32,
    pub ping_jitter_ms: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_fingerprint: Option<String>,
    pub total: TrafficStats,
    pub speech: TrafficStats,
    pub keepalive: TrafficStats,
    pub control: TrafficStats,
    pub file_bps_in: u64,
    pub file_bps_out: u64,
    pub quota: MemberQuotaStats,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientFrame {
    BotAuthenticate {
        public_key: Vec<u8>,
        signature: Vec<u8>,
        name: String,
        password: Option<String>,
        pair: Option<String>,
    },
    Hello {
        version: u16,
        #[serde(default)]
        app_version: String,
        #[serde(default)]
        member_tools: bool,
        #[serde(default)]
        activity: bool,
        #[serde(default)]
        tools: bool,
        // A distinct wire capability keeps legacy QUIC-file peers in chat-only mode.
        #[serde(default, rename = "isolated_files")]
        files: bool,
        #[serde(default)]
        channel_media: bool,
        #[serde(default)]
        r2_sha256: bool,
    },
    Authenticate {
        public_key: Vec<u8>,
        signature: Vec<u8>,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        password: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        initial_channel: Option<ChannelId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        invite: Option<String>,
    },
    Request {
        id: Uuid,
        command: Command,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Command {
    Bot {
        op: Box<bot::Request>,
    },
    Mention {
        channel: ChannelId,
        text: String,
        reply_to: Option<i64>,
        members: Vec<MemberId>,
    },
    ListInvites {
        before: Option<i64>,
    },
    RevokeInvite {
        id: String,
    },
    SetServerProfile {
        profile: ServerProfile,
    },
    ChangeMessage {
        channel: ChannelId,
        message_id: i64,
        change: MessageChange,
    },
    SetTextTransport {
        transport: TextTransport,
    },
    SetVoiceEnabled {
        enabled: bool,
    },
    SetInviteOnly {
        enabled: bool,
    },
    CreateInvites {
        count: u16,
        valid_minutes: u32,
    },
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
        #[serde(default)]
        scope: SearchScope,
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
    SyncHistory {
        channel: ChannelId,
        before: Option<i64>,
        known: Vec<String>,
    },
    History {
        channel: ChannelId,
        before: Option<i64>,
    },
    Say {
        channel: ChannelId,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply_to: Option<i64>,
    },
    RecallMessage {
        channel: ChannelId,
        message_id: i64,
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
        capacity: u32,
        access: Access,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lifetime: Option<ChannelLifetime>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        category: Option<bool>,
        #[serde(default)]
        text_only: Option<bool>,
        /// Omission keeps an existing room's setting.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        voice_kbps: Option<u16>,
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
    SetMaxSessions {
        max_sessions: u32,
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
    GetMemberConnectionInfo {
        member: MemberId,
    },
    ReportTelemetry {
        telemetry: ClientTelemetry,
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
    Bot {
        notice: Box<bot::Notice>,
    },
    InviteInventory {
        inventory: InviteInventory,
    },
    MessageChanged {
        message: Message,
    },
    InvitesCreated {
        request: Uuid,
        codes: Vec<String>,
        expires_at: i64,
    },
    TextState {
        state: TextState,
    },
    Files {
        event: Box<files::FileEvent>,
    },
    Challenge {
        nonce: Vec<u8>,
        #[serde(default)]
        server: Option<ServerBuild>,
    },
    Snapshot {
        state: Snapshot,
    },
    Result {
        id: Uuid,
        error: Option<String>,
    },
    HistoryDelta {
        request: Uuid,
        channel: ChannelId,
        before: Option<i64>,
        reused: Vec<i64>,
        messages: Vec<Message>,
        more: bool,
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
    MessageRecalled {
        channel: ChannelId,
        message_id: i64,
        by_admin: bool,
    },
    SearchResults {
        #[serde(default)]
        scope: SearchScope,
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
        #[serde(default, skip_serializing_if = "Option::is_none")]
        member: Option<String>,
    },
    Poked {
        name: String,
        text: String,
    },
    Disconnected {
        reason: String,
        retry: bool,
    },
    MemberConnectionInfo {
        info: Box<MemberConnectionInfo>,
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

/// Serialize once so large responses can be paced without changing the wire format.
pub fn encode_control<T: Serialize>(frame: &T) -> Result<Vec<u8>> {
    encode_bounded(frame, MAX_CONTROL)
}

pub fn encode_snapshot(state: Snapshot) -> Result<Vec<u8>> {
    let mut frame = ServerFrame::Snapshot { state };
    // Keep the normal control budget for small groups. Large rosters can
    // omit profile pictures, never the visibility-filtered membership list.
    if let Ok(bytes) = encode_control(&frame) {
        return Ok(bytes);
    }
    if let ServerFrame::Snapshot { state } = &mut frame {
        for member in &mut state.members {
            member.avatar = None;
        }
    }
    encode_bounded(&frame, MAX_SNAPSHOT)
}

fn encode_bounded<T: Serialize>(frame: &T, limit: usize) -> Result<Vec<u8>> {
    // Do not allocate an entire oversized roster before enforcing its limit.
    struct Limited<'a>(&'a mut Vec<u8>, usize);
    impl std::io::Write for Limited<'_> {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            if self.0.len() + buf.len() > self.1 {
                return Err(std::io::Error::other("Control message too large"));
            }
            self.0.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut bytes = vec![0; 4];
    serde_json::to_writer(Limited(&mut bytes, limit + 4), frame)?;
    let size = bytes.len() - 4;
    ensure!(size <= limit, "Control message too large");
    bytes[..4].copy_from_slice(&(size as u32).to_be_bytes());
    Ok(bytes)
}

pub async fn send<T: Serialize>(
    stream: &mut (impl tokio::io::AsyncWrite + Unpin),
    frame: &T,
) -> Result<()> {
    send_sized(stream, frame).await?;
    Ok(())
}

pub async fn send_sized<T: Serialize>(
    stream: &mut (impl tokio::io::AsyncWrite + Unpin),
    frame: &T,
) -> Result<usize> {
    let encoded = encode_control(frame)?;
    let len = encoded.len();
    stream.write_all(&encoded).await?;
    Ok(len)
}

pub async fn receive<T: DeserializeOwned>(
    stream: &mut (impl tokio::io::AsyncRead + Unpin),
) -> Result<T> {
    Ok(receive_sized(stream).await?.0)
}

pub async fn receive_sized<T: DeserializeOwned>(
    stream: &mut (impl tokio::io::AsyncRead + Unpin),
) -> Result<(T, usize)> {
    receive_limited(stream, MAX_CONTROL).await
}

pub async fn receive_server(
    stream: &mut (impl tokio::io::AsyncRead + Unpin),
) -> Result<ServerFrame> {
    let (frame, bytes) = receive_limited(stream, MAX_SNAPSHOT).await?;
    ensure!(
        bytes <= MAX_CONTROL + 4 || matches!(frame, ServerFrame::Snapshot { .. }),
        "Control message too large"
    );
    Ok(frame)
}

pub async fn receive_limited<T: DeserializeOwned>(
    stream: &mut (impl tokio::io::AsyncRead + Unpin),
    limit: usize,
) -> Result<(T, usize)> {
    let size = stream.read_u32().await? as usize;
    ensure!(
        (1..=limit.min(MAX_SNAPSHOT)).contains(&size),
        "Invalid control message size"
    );
    let mut payload = vec![0; size];
    stream.read_exact(&mut payload).await?;
    let frame = serde_json::from_slice(&payload).context("Invalid control message")?;
    Ok((frame, size + 4))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprint_and_address_visibility_matrix() {
        let roles = [Role::Guest, Role::Member, Role::Admin, Role::Owner];
        for viewer in roles {
            for target in roles {
                let expected_fp = match viewer {
                    Role::Owner => true,
                    Role::Admin => target != Role::Owner,
                    Role::Guest | Role::Member => false,
                };
                assert_eq!(
                    can_view_fingerprint(viewer, target),
                    expected_fp,
                    "fingerprint visibility mismatch for viewer={viewer:?} target={target:?}"
                );
                assert_eq!(
                    can_view_client_address(viewer, target, false),
                    expected_fp,
                    "peer address visibility mismatch for viewer={viewer:?} target={target:?}"
                );
                assert!(
                    can_view_client_address(viewer, target, true),
                    "self address should always be visible for viewer={viewer:?}"
                );
            }
        }
        // Explicitly double-check critical rule: Admin MUST NEVER see Owner fingerprint.
        assert!(!can_view_fingerprint(Role::Admin, Role::Owner));
        assert!(can_view_fingerprint(Role::Owner, Role::Owner));
        assert!(can_view_fingerprint(Role::Owner, Role::Admin));
        assert!(can_view_fingerprint(Role::Admin, Role::Admin));
        assert!(can_view_fingerprint(Role::Admin, Role::Member));
        assert!(!can_view_fingerprint(Role::Member, Role::Member));
        assert!(!can_view_fingerprint(Role::Guest, Role::Guest));
    }

    #[test]
    fn server_build_matches_major_minor_series_and_protocol() {
        let server = ServerBuild {
            protocol: VERSION,
            release: "0.2.0".into(),
            target: ServerTarget::LinuxX64,
        };
        // Same major.minor with any patch version is compatible.
        assert!(server.matches_client(VERSION, "0.2.0"));
        assert!(server.matches_client(VERSION, "0.2.1"));
        assert!(server.matches_client(VERSION, "0.2.99"));
        // Server on a higher patch still accepts same major.minor client.
        let server_patched = ServerBuild {
            release: "0.2.3".into(),
            ..server.clone()
        };
        assert!(server_patched.matches_client(VERSION, "0.2.0"));
        // Different minor, major, protocol, empty, or prerelease/build tags are rejected.
        assert!(!server.matches_client(VERSION, "0.1.3"));
        assert!(!server.matches_client(VERSION, "0.3.0"));
        assert!(!server.matches_client(VERSION, "1.2.0"));
        assert!(!server.matches_client(VERSION - 1, "0.2.0"));
        assert!(!server.matches_client(VERSION, ""));
        assert!(!server.matches_client(VERSION, "0.2.0-rc.1"));
        assert!(!server.matches_client(VERSION, "0.2.0+build"));
        assert!(!server.matches_client(VERSION, "0.02.0"));
        assert!(!server.matches_client(VERSION, "0.2"));
        // Prereleases still require exact match.
        let pre = ServerBuild {
            release: "0.2.0-pre.1".into(),
            ..server
        };
        assert!(pre.matches_client(VERSION, "0.2.0-pre.1"));
        assert!(!pre.matches_client(VERSION, "0.2.0-pre.2"));
        assert!(!pre.matches_client(VERSION, "0.2.0"));
    }

    #[test]
    fn offline_member_last_seen_wire_compatibility() {
        let legacy_json = r#"{"id":"abc","name":"Alice"}"#;
        let parsed: OfflineMember = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(
            parsed,
            OfflineMember {
                id: "abc".into(),
                name: "Alice".into(),
                last_seen: None,
                role: Role::Guest,
                server_muted: false,
            }
        );
        let serialized_none = serde_json::to_string(&parsed).unwrap();
        assert!(!serialized_none.contains("last_seen"));
        assert!(!serialized_none.contains("server_muted"));

        let with_seen = OfflineMember {
            id: "abc".into(),
            name: "Alice".into(),
            last_seen: Some(1_700_000_000),
            role: Role::Admin,
            server_muted: true,
        };
        let encoded = serde_json::to_string(&with_seen).unwrap();
        assert!(encoded.contains("last_seen"));
        assert!(encoded.contains("server_muted"));
        let decoded: OfflineMember = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, with_seen);
    }
}
