//! Wire contract shared by the desktop controller, bot and community server.
use super::*;

impl From<Request> for Command {
    fn from(op: Request) -> Self {
        Command::Bot { op: Box::new(op) }
    }
}
pub const HISTORY: u32 = 1;
pub const WRITE: u32 = 2;
pub const FEED: u32 = 4;
pub const FILES: u32 = 8;
pub const ADMIN: u32 = 16;
pub const VOICE: u32 = 32;
pub const LISTEN: u32 = 64;
pub const REPLY: u32 = 128;
pub const ALL: u32 = 255;
pub const CHAT: u32 = REPLY;
pub const CAPS: &[(u32, &str)] = &[
    (REPLY, "引用回复"),
    (HISTORY, "读取历史"),
    (WRITE, "主动发言与互动"),
    (FEED, "全部频道事件"),
    (FILES, "附件"),
    (ADMIN, "管理（需确认）"),
    (VOICE, "语音发言"),
    (LISTEN, "接收授权音频"),
];

pub fn member_handle(bot: &str, id: &str) -> String {
    let sum = ring::digest::digest(&ring::digest::SHA256, format!("{bot}:{id}").as_bytes());
    format!("m_{}", hex::encode(&sum.as_ref()[..16]))
}
pub fn is_bot(id: &str) -> bool {
    id.starts_with("bot:")
}
pub fn display_name(id: &str, name: &str) -> String {
    if is_bot(id) {
        format!("{name} [BOT]")
    } else {
        name.into()
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Policy {
    pub enabled: bool,
    pub members: bool,
    pub capabilities: u32,
}
impl Policy {
    pub fn permits(&self, role: Role) -> bool {
        self.enabled && (role >= Role::Admin || (self.members && role >= Role::Member))
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Grant {
    pub name: String,
    pub avatar: Option<Avatar>,
    pub channels: Vec<ChannelId>,
    pub capabilities: u32,
}
impl Grant {
    pub fn has(&self, cap: u32) -> bool {
        self.capabilities & cap == cap
    }
    pub fn allows(&self, id: i64) -> bool {
        self.channels.contains(&id)
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Device {
    pub label: String,
    pub fingerprint: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Binding {
    pub id: String,
    pub device: Device,
    pub grant: Grant,
    pub paused: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Request {
    Status,
    Policy(Policy),
    Inspect {
        code: String,
    },
    Reject {
        code: String,
    },
    Bind {
        device: Device,
        code: Option<String>,
        grant: Grant,
        replace: Option<String>,
    },
    Update(Grant),
    Pause(bool),
    Unlink,
    Review {
        id: Uuid,
        approve: bool,
    },
    CancelApproval {
        original: Uuid,
    },
    Consent {
        bot: String,
        enabled: bool,
    },
    Listen(bool),
    Files(i64),
    Subscribe {
        channels: Vec<i64>,
    },
    Read {
        channel: i64,
        message: Option<i64>,
        before: Option<i64>,
        mentions: bool,
    },
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Notice {
    Status {
        policy: Policy,
        binding: Option<Binding>,
        online: bool,
        audit: Vec<String>,
    },
    Preview(Device),
    Approval {
        id: Uuid,
        summary: String,
    },
    Access(Grant),
    Messages {
        request: Uuid,
        messages: Vec<Message>,
        more: bool,
    },
    Bans {
        request: Uuid,
        bans: Vec<Ban>,
    },
    Published {
        request: Uuid,
        id: i64,
    },
    Post {
        event: String,
        message: Message,
    },
    Recall {
        channel: i64,
        id: i64,
    },
    Listening {
        bot: String,
        enabled: bool,
    },
    SpeakerRevoked,
    MemberJoined {
        member: String,
        name: String,
    },
}
pub fn device_proof(mut payload: Vec<u8>, code: Option<&str>) -> Vec<u8> {
    payload.extend_from_slice(b"/bot-device/v1/");
    payload.extend_from_slice(code.unwrap_or("").as_bytes());
    payload
}
