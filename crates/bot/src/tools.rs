use super::*;
use pigeon_protocol::files::{FileRequest, Route, Target};
pub const TOOLS: &[(&str, u32, &str, &str)] = &[
    ("get_self", 0, "", "Bot identity and effective access"),
    (
        "get_permissions",
        0,
        "channel_id? offset?",
        "Effective channel permissions (join means voice, chat and reply mean text)",
    ),
    ("get_server_info", 0, "", "Community name and description"),
    ("get_server_notice", 0, "", "Current community announcement"),
    ("list_channels", 0, "offset?", "Authorized channels"),
    ("get_channel", 0, "channel_id", "One channel"),
    ("list_members", 0, "channel_id? offset?", "Visible members"),
    ("get_member", 0, "member_id", "One public profile"),
    (
        "get_online_members",
        0,
        "channel_id? offset?",
        "Online members",
    ),
    (
        "get_message",
        0,
        "channel_id message_id",
        "Read an authorized message",
    ),
    (
        "get_messages",
        HISTORY,
        "channel_id before?",
        "Older messages in chronological order",
    ),
    (
        "get_mentions",
        0,
        "channel_id before?",
        "Messages explicitly mentioning this bot",
    ),
    (
        "send_message",
        WRITE,
        "channel_id text mentions? request_id?",
        "Post to one channel",
    ),
    (
        "reply_message",
        REPLY,
        "channel_id message_id text mentions? request_id?",
        "Reply to a message by ID",
    ),
    (
        "edit_message",
        WRITE,
        "channel_id message_id text",
        "Edit own post",
    ),
    (
        "recall_message",
        WRITE,
        "channel_id message_id",
        "Recall own post",
    ),
    (
        "subscribe_events",
        0,
        "channels? events?",
        "Start or replace event subscription; default to message.mentioned",
    ),
    (
        "wait_for_events",
        0,
        "cursor? timeout_ms?",
        "Wait for events up to 25 seconds",
    ),
    (
        "get_events",
        0,
        "cursor?",
        "Read next event batch without waiting",
    ),
    ("unsubscribe_events", 0, "", "End subscription"),
    (
        "search_messages",
        HISTORY,
        "channel_id query before?",
        "Search a channel",
    ),
    (
        "add_reaction",
        WRITE | HISTORY,
        "channel_id message_id emoji",
        "React with one supported emoji",
    ),
    (
        "remove_reaction",
        WRITE | HISTORY,
        "channel_id message_id",
        "Remove your reaction",
    ),
    (
        "get_pinned_messages",
        HISTORY,
        "channel_id before?",
        "Read pinned posts",
    ),
    (
        "pin_message",
        ADMIN,
        "channel_id message_id",
        "Request human approval to pin",
    ),
    (
        "unpin_message",
        ADMIN,
        "channel_id message_id",
        "Request human approval to unpin",
    ),
    (
        "list_attachments",
        FILES,
        "channel_id before? before_id?",
        "List stored files",
    ),
    (
        "get_attachment_info",
        FILES,
        "channel_id file_id",
        "Inspect an attachment from the last page",
    ),
    (
        "download_attachment",
        FILES,
        "channel_id file_id filename",
        "Download to an unused local filename",
    ),
    (
        "upload_file",
        FILES | WRITE,
        "channel_id filename caption?",
        "Upload a regular file from the exchange directory",
    ),
    (
        "send_image",
        FILES | WRITE,
        "channel_id filename caption?",
        "Upload a PNG JPEG or WebP image",
    ),
    (
        "get_transfer_status",
        FILES,
        "file_id",
        "Query own transfer",
    ),
    ("cancel_transfer", FILES, "file_id", "Cancel own transfer"),
    (
        "create_channel",
        ADMIN,
        "name parent? topic? capacity? text_only?",
        "Request a new channel",
    ),
    (
        "update_channel",
        ADMIN,
        "channel_id name? topic? capacity? parent? text_only?",
        "Request a channel edit",
    ),
    (
        "delete_channel",
        ADMIN,
        "channel_id",
        "Request deletion of one empty channel",
    ),
    (
        "move_channel",
        ADMIN,
        "channel_id position",
        "Request a new sibling position",
    ),
    (
        "set_server_notice",
        ADMIN,
        "text",
        "Request an announcement",
    ),
    (
        "move_member",
        ADMIN,
        "channel_id member_id",
        "Request a member move",
    ),
    (
        "mute_member",
        ADMIN,
        "member_id enabled",
        "Request server mute or unmute",
    ),
    ("kick_member", ADMIN, "member_id reason?", "Request removal"),
    ("ban_member", ADMIN, "member_id reason?", "Request ban"),
    (
        "list_bans",
        ADMIN,
        "offset?",
        "List bans with opaque member handles",
    ),
    (
        "unban_member",
        ADMIN,
        "member_id",
        "Request unban using the handle from list_bans",
    ),
    (
        "set_member_role",
        ADMIN,
        "member_id role",
        "Request a role (guest member admin)",
    ),
    (
        "create_invite",
        ADMIN,
        "count? valid_minutes?",
        "Request invitations",
    ),
    ("list_invites", ADMIN, "before?", "List invitation metadata"),
    ("revoke_invite", ADMIN, "invite_id", "Request revocation"),
    ("join_voice", VOICE, "channel_id", "Join a voice channel"),
    ("leave_voice", VOICE, "", "Leave voice"),
    (
        "get_voice_members",
        VOICE,
        "channel_id offset?",
        "Members in voice",
    ),
    (
        "get_speaking_members",
        VOICE | LISTEN,
        "offset?",
        "Consenting active speakers",
    ),
    ("set_bot_muted", VOICE, "enabled", "Mute bot output"),
    (
        "set_bot_deafened",
        VOICE,
        "enabled",
        "Disable incoming speech",
    ),
    (
        "play_audio",
        VOICE,
        "filename",
        "Play mono 48 kHz PCM16 LE WAV",
    ),
    ("stop_audio", VOICE, "", "Stop playback and flush output"),
    (
        "open_audio_input",
        VOICE | LISTEN,
        "",
        "Capture consenting speakers using the local PCM API",
    ),
    (
        "open_audio_output",
        VOICE,
        "",
        "Write mono PCM16 LE to the local PCM API",
    ),
    (
        "close_audio_stream",
        VOICE,
        "stream_id",
        "Close a local PCM handle",
    ),
];
fn reviewed(n: &str) -> bool {
    !matches!(n, "list_invites" | "list_bans")
        && TOOLS
            .iter()
            .any(|(name, cap, _, _)| *name == n && cap & ADMIN != 0)
}
fn allowed(a: &Agent, cap: u32, name: &str) -> bool {
    (a.capabilities & cap == cap || cap == REPLY && a.capabilities & WRITE != 0)
        && (a.tools.is_empty() || a.tools.iter().any(|t| t == name))
}
const EVENTS: &[&str] = &[
    "attachment.created",
    "channel.created",
    "channel.deleted",
    "channel.updated",
    "member.joined",
    "member.offline",
    "member.online",
    "member.role_changed",
    "message.created",
    "message.edited",
    "message.mentioned",
    "message.recalled",
    "permissions.changed",
    "reaction.added",
    "reaction.removed",
    "server.connected",
    "server.disconnected",
    "server.notice_updated",
    "transfer.completed",
    "voice.joined",
    "voice.left",
    "voice.speaking_started",
    "voice.speaking_stopped",
];
const ROLES: &[&str] = &["guest", "member", "admin"];

enum Arg {
    Text,
    Choice(&'static [&'static str]),
    Int(i64, i64),
    Bool,
    List(Box<Arg>, usize),
}
impl Arg {
    fn for_key(key: &str) -> Self {
        match key {
            "channels" => Self::List(Box::new(Self::Int(1, i64::MAX)), 128),
            "mentions" => Self::List(Box::new(Self::Text), 16),
            "events" => Self::List(Box::new(Self::Choice(EVENTS)), 48),
            "role" => Self::Choice(ROLES),
            "text_only" | "enabled" => Self::Bool,
            "timeout_ms" => Self::Int(0, 25000),
            "capacity" | "position" | "offset" => Self::Int(0, u32::MAX.into()),
            "channel_id" | "message_id" | "before" | "parent" | "valid_minutes" | "count" => {
                Self::Int(1, i64::MAX)
            }
            _ => Self::Text,
        }
    }
    fn schema(&self) -> Value {
        match self {
            Self::Text => json!({"type":"string"}),
            Self::Choice(items) => json!({"type":"string","enum":items}),
            Self::Int(min, max) => json!({"type":"integer","minimum":min,"maximum":max}),
            Self::Bool => json!({"type":"boolean"}),
            Self::List(item, max) => json!({"type":"array","items":item.schema(),"maxItems":max}),
        }
    }
    fn validate(&self, key: &str, value: &Value) -> Result<()> {
        match self {
            Self::Text => ensure!(value.is_string(), "expected string: {key}"),
            Self::Choice(choices) => ensure!(
                value.as_str().is_some_and(|v| choices.contains(&v)),
                "invalid {key}, expected one of {}",
                choices.join(", ")
            ),
            Self::Int(min, max) => ensure!(
                value.as_i64().is_some_and(|n| (*min..=*max).contains(&n)),
                "invalid {key}: expected integer {min}..={max}"
            ),
            Self::Bool => ensure!(value.is_boolean(), "expected boolean: {key}"),
            Self::List(item, max) => {
                let values = value
                    .as_array()
                    .with_context(|| format!("expected array: {key}"))?;
                ensure!(values.len() <= *max, "too many {key}");
                for v in values {
                    item.validate(key, v)?;
                }
            }
        }
        Ok(())
    }
}
fn validate(n: &str, args: &Value) -> Result<()> {
    let fields = TOOLS.iter().find(|t| t.0 == n).context("unknown_tool")?.2;
    let obj = args.as_object().context("arguments must be an object")?;
    for key in obj.keys() {
        ensure!(
            fields
                .split_whitespace()
                .any(|field| field.trim_end_matches('?') == key),
            "unexpected argument: {key}"
        );
    }
    for field in fields.split_whitespace() {
        let key = field.trim_end_matches('?');
        if let Some(v) = obj.get(key) {
            Arg::for_key(key).validate(key, v)?;
        } else {
            ensure!(field.ends_with('?'), "missing {key}");
        }
    }
    if n == "send_image" {
        let ext = Path::new(string(args, "filename")?)
            .extension()
            .and_then(|s| s.to_str());
        ensure!(
            ext.is_some_and(|ext| ["png", "jpg", "jpeg", "webp"]
                .iter()
                .any(|fmt| ext.eq_ignore_ascii_case(fmt))),
            "expected image"
        );
    }
    if n == "list_attachments" {
        ensure!(
            obj.contains_key("before") == obj.contains_key("before_id"),
            "before and before_id must be provided together"
        );
    }
    Ok(())
}
pub(super) fn list(agent: &Agent) -> Vec<Value> {
    TOOLS
        .iter()
        .filter(|(name, cap, _, _)| allowed(agent, *cap, name))
        .map(|(name, _, args, description)| {
            let mut properties = json!({});
            let mut required = Vec::new();
            for arg in args.split_whitespace() {
                let key = arg.trim_end_matches('?');
                if key == arg {
                    required.push(key);
                }
                properties[key] = Arg::for_key(key).schema();
            }
            json!({
                "name":name,
                "description":description,
                "inputSchema":{
                    "type":"object",
                    "properties":properties,
                    "required":required,
                    "additionalProperties":false
                }
            })
        })
        .collect()
}
pub(super) fn check(a: &Agent, n: &str) -> Result<()> {
    let (_, c, _, _) = TOOLS
        .iter()
        .find(|(t, _, _, _)| *t == n)
        .context("unknown_tool")?;
    ensure!(allowed(a, *c, n), "permission_denied");
    Ok(())
}
fn scope(a: &Agent, id: i64) -> Result<()> {
    ensure!(a.channels.contains(&id), "channel_denied");
    Ok(())
}
fn channel(a: &Agent, v: &Value) -> Result<i64> {
    let c = num(v, "channel_id")?;
    scope(a, c)?;
    Ok(c)
}
fn num(v: &Value, k: &str) -> Result<i64> {
    v[k].as_i64().with_context(|| format!("invalid {k}"))
}
fn string<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str().with_context(|| format!("invalid {k}"))
}
fn flag(v: &Value) -> Result<bool> {
    v["enabled"].as_bool().context("expected enabled")
}
fn batch(mut items: Vec<Value>, v: &Value) -> Value {
    let offset = v["offset"].as_u64().unwrap_or_default() as usize;
    let n = items.len();
    let page = items.drain(..).skip(offset).take(50).collect::<Vec<_>>();
    json!({"items":page,"next_offset":(offset.saturating_add(50)<n).then_some(offset.saturating_add(50))})
}
fn member(m: &Member) -> Value {
    json!({"id":m.id,"name":m.name,"bot":is_bot(&m.id),"role":m.role,"channel_id":m.room,"voice_id":m.room.map(|_|m.voice_id),"muted":m.server_muted||m.mic_muted})
}
fn visible(a: &Agent, m: &Member) -> bool {
    m.room.is_none_or(|c| a.channels.contains(&c))
}
// Older 0.6 servers omitted request IDs on these three query frames. The
// single-flight gate serializes legacy queries. Also verify their kind and
// parameters, and discard untagged data if another request completes first.
enum Expected {
    Ack,
    Search(i64, SearchScope, String, Option<i64>),
    Invites,
    Bans,
    Files(i64, bool),
}

impl Expected {
    fn payload(&self, frame: &ServerFrame, id: Uuid) -> Option<(Value, bool)> {
        let (value, request) = match (self, frame) {
            (
                Self::Search(c, s, q, b),
                ServerFrame::SearchResults {
                    request,
                    channel,
                    scope,
                    query,
                    before,
                    messages,
                    more,
                },
            ) if c == channel
                && s == scope
                && q == query
                && b == before
                && messages.iter().all(|m| m.channel == *c) =>
            {
                (json!({"messages":messages,"more":more}), *request)
            }
            (Self::Invites, ServerFrame::InviteInventory { request, inventory }) => {
                (json!(inventory), *request)
            }
            (Self::Files(c, first), ServerFrame::Files { event }) => {
                let FileEvent::Page {
                    request,
                    room: Some(room),
                    first: f,
                    cards,
                    more,
                } = event.as_ref()
                else {
                    return None;
                };
                if c != room
                    || first != f
                    || !cards.iter().all(|card| card.file.target.room() == Some(*c))
                {
                    return None;
                }
                (json!({"cards":cards,"more":more}), *request)
            }
            (Self::Bans, ServerFrame::Bot { notice }) => {
                let Notice::Bans { request, bans } = notice.as_ref() else {
                    return None;
                };
                let items = bans
                    .iter()
                    .map(|ban| json!({"member_id":ban.id,"name":ban.name,"reason":ban.reason}))
                    .collect::<Vec<_>>();
                (json!({"items":items}), Some(*request))
            }
            _ => return None,
        };
        request
            .is_none_or(|r| r == id)
            .then_some((value, request.is_none()))
    }
}
impl Shared {
    pub(super) fn authorize(&self, key: &str) -> Result<Agent> {
        let mut agent = if self.probe.as_deref() == Some(key) {
            Agent {
                name: "local-test".into(),
                digest: key.into(),
                capabilities: 0,
                channels: vec![],
                tools: vec!["get_self".into()],
            }
        } else {
            self.config
                .get(&self.dir)?
                .agents
                .iter()
                .find(|a| a.digest == key)
                .cloned()
                .context("unauthorized")?
        };
        let l = self.read();
        let grant = l.grant.as_ref().context("offline")?;
        agent.capabilities &= grant.capabilities;
        if agent.channels.is_empty() {
            agent.channels = grant.channels.clone()
        } else {
            agent.channels.retain(|id| grant.allows(*id));
        }
        if let Some(s) = &l.state {
            agent
                .channels
                .retain(|c| s.channels.iter().any(|v| v.channel.id == *c));
        }
        Ok(agent)
    }
    fn opaque(&self, id: &str) -> String {
        member_handle(
            &self
                .read()
                .state
                .as_ref()
                .map(|s| s.me.clone())
                .unwrap_or_default(),
            id,
        )
    }
    fn redact(&self, v: &mut Value) {
        match v {
            Value::String(s) if s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()) => {
                *s = self.opaque(s)
            }
            Value::Array(a) => {
                for x in a {
                    self.redact(x)
                }
            }
            Value::Object(obj) => {
                for (k, v) in obj.iter_mut() {
                    if !matches!(
                        k.as_str(),
                        "text"
                            | "name"
                            | "hash"
                            | "sha256"
                            | "description"
                            | "topic"
                            | "caption"
                            | "welcome"
                            | "notice"
                    ) {
                        self.redact(v)
                    }
                }
                let ids: Vec<_> = obj
                    .keys()
                    .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                    .cloned()
                    .collect();
                for id in ids {
                    if let Some(v) = obj.remove(&id) {
                        obj.insert(self.opaque(&id), v);
                    }
                }
            }
            _ => (),
        }
    }
    fn find_member(&self, s: &Snapshot, a: &Agent, id: &str) -> Result<String> {
        s.members
            .iter()
            .find(|m| visible(a, m) && (self.opaque(&m.id) == id || is_bot(&m.id) && m.id == id))
            .map(|m| m.id.clone())
            .context("member_not_visible")
    }
    pub(super) async fn call(&self, key: &str, n: &str, args: Value) -> Result<Value> {
        let a = self.authorize(key)?;
        check(&a, n)?;
        validate(n, &args)?;
        let mut value = if n.ends_with("_events") {
            self.events(&a, n, &args).await?
        } else if reviewed(n) {
            self.tool(&a, n, &args).await?
        } else {
            let _lock = tokio::time::timeout(Duration::from_secs(3), self.gate.lock())
                .await
                .context("busy")?;
            let current = self.authorize(key)?;
            ensure!(current == a, "permissions_changed");
            self.tool(&a, n, &args).await?
        };
        ensure!(self.authorize(key)? == a, "permissions_changed");
        self.redact(&mut value);
        Ok(value)
    }
    async fn events(&self, a: &Agent, name: &str, v: &Value) -> Result<Value> {
        let key = &a.digest;
        match name {
            "subscribe_events" => {
                let channels: Vec<i64> = if v["channels"].is_null() {
                    a.channels.clone()
                } else {
                    serde_json::from_value(v["channels"].clone())?
                };
                for c in &channels {
                    scope(a, *c)?;
                }
                let events: Vec<String> = if v["events"].is_null() {
                    vec!["message.mentioned".into()]
                } else {
                    serde_json::from_value(v["events"].clone())?
                };
                let subscription = Uuid::new_v4();
                let (generation, cursor) = {
                    let mut l = self.read();
                    let cursor = l.seq;
                    let generation = l.generation;
                    l.subscriptions.insert(
                        key.clone(),
                        Subscription {
                            id: subscription,
                            channels,
                            events,
                            cursor,
                            generation,
                            start: cursor,
                        },
                    );
                    (generation, cursor)
                };
                self.send(Request::Subscribe {
                    channels: self.subscribed_channels(),
                })
                .await?;
                self.notify.send_modify(|v| *v += 1);
                return Ok(json!({"cursor":format!("{subscription}:{generation}:{cursor}")}));
            }
            "unsubscribe_events" => {
                self.read().subscriptions.remove(key);
                self.resubscribe();
                self.notify.send_modify(|v| *v += 1);
                return Ok(json!({"subscribed":false}));
            }
            _ => (),
        }
        let until = tokio::time::Instant::now()
            + Duration::from_millis(if name == "wait_for_events" {
                v["timeout_ms"].as_u64().unwrap_or(15000)
            } else {
                0
            });
        let mut change = self.notify.subscribe();
        loop {
            {
                let mut l = self.read();
                let sub = l.subscriptions.get(key).context("subscribe_first")?;
                let epoch_id = l.generation;
                let subscription = sub.id;
                let (session, g, cursor) = if let Some(raw) = v["cursor"].as_str() {
                    let (s, remaining) = raw.split_once(':').context("invalid_cursor")?;
                    let (g, c) = remaining.split_once(':').context("invalid_cursor")?;
                    (Uuid::parse_str(s)?, Uuid::parse_str(g)?, c.parse::<u64>()?)
                } else {
                    (sub.id, sub.generation, sub.cursor)
                };
                let gap = session != subscription
                    || g != epoch_id
                    || cursor > l.seq
                    || cursor < sub.start
                    || l.events
                        .front()
                        .is_some_and(|e| cursor.saturating_add(1) < e.seq);
                let mut last = l.seq;
                let mut batch = Vec::new();
                for e in &l.events {
                    if e.seq <= sub.start
                        || (!gap && e.seq <= cursor)
                        || a.capabilities & e.cap != e.cap
                        || e.channel.is_some_and(|id| {
                            !sub.channels.contains(&id) || !a.channels.contains(&id)
                        })
                        || (!sub.events.is_empty()
                            && !sub.events.iter().any(|t| e.value["event"] == *t))
                    {
                        continue;
                    }
                    batch.push(e.value.clone());
                    if batch.len() == 32 {
                        last = e.seq;
                        break;
                    }
                }
                if gap || !batch.is_empty() || tokio::time::Instant::now() >= until {
                    let sub = l.subscriptions.get_mut(key).unwrap();
                    sub.cursor = last;
                    sub.generation = epoch_id;
                    if !batch.is_empty() {
                        l.taken = now();
                    }
                    return Ok(
                        json!({"cursor":format!("{subscription}:{epoch_id}:{last}"),"gap":gap,"events":batch}),
                    );
                }
            }
            let _ = tokio::time::timeout_at(until, change.changed()).await;
        }
    }

    async fn request(&self, cmd: Command, id: Uuid) -> Result<Value> {
        let expected = match &cmd {
            Command::SearchHistory {
                channel,
                scope,
                query,
                before,
            } => Expected::Search(*channel, *scope, query.clone(), *before),
            Command::ListInvites { .. } => Expected::Invites,
            Command::ListBans => Expected::Bans,
            _ => Expected::Ack,
        };
        let rx = self.frames.subscribe();
        ensure!(self.link.request(id, cmd), "busy");
        self.response(rx, id, 10, expected).await
    }
    pub(super) async fn send(&self, cmd: impl Into<Command>) -> Result<Value> {
        self.request(cmd.into(), Uuid::new_v4()).await
    }
    async fn response(
        &self,
        mut rx: broadcast::Receiver<Arc<ServerFrame>>,
        id: Uuid,
        seconds: u64,
        expected: Expected,
    ) -> Result<Value> {
        let mut payload = None;
        let mut value = json!({"request_id":id});
        let deadline = tokio::time::Instant::now() + Duration::from_secs(seconds);
        loop {
            let frame = tokio::time::timeout_at(deadline, rx.recv())
                .await
                .context("outcome_unknown")?
                .context("outcome_unknown")?;
            if let Some((v, legacy)) = expected.payload(&frame, id) {
                if !legacy || !matches!(payload, Some((_, false))) {
                    payload = Some((v, legacy));
                }
                continue;
            }
            match frame.as_ref() {
                ServerFrame::Result { id: r, error } if *r == id => {
                    if let Some(e) = error {
                        bail!("{e}")
                    }
                    if !matches!(expected, Expected::Ack) {
                        return payload
                            .map(|(v, _)| v)
                            .context("missing correlated response");
                    }
                    return Ok(value);
                }
                ServerFrame::Result { .. } if matches!(payload, Some((_, true))) => payload = None,
                ServerFrame::Bot { notice } => match notice.as_ref() {
                    Notice::Messages {
                        request,
                        messages,
                        more,
                    } if *request == id => value = json!({"messages":messages,"more":more}),
                    Notice::Published { request, id: post } if *request == id => {
                        value["message_id"] = json!(post)
                    }
                    _ => (),
                },
                ServerFrame::InvitesCreated {
                    request,
                    codes,
                    expires_at,
                } if *request == id => value = json!({"codes":codes,"expires_at":expires_at}),
                _ => (),
            }
        }
    }
    pub(super) fn path(&self, name: &str, existing: bool) -> Result<PathBuf> {
        ensure!(
            pigeon_protocol::files::safe_name(name) && Path::new(name).components().count() == 1,
            "unsafe_filename"
        );
        let dir = self
            .config
            .get(&self.dir)?
            .directory
            .clone()
            .unwrap_or_else(|| self.dir.join("exchange"));
        fs::create_dir_all(&dir)?;
        ensure!(dir.symlink_metadata()?.is_dir(), "unsafe_directory");
        let path = dir.canonicalize()?.join(name);
        if existing {
            ensure!(
                path.symlink_metadata()?.is_file() && path.canonicalize()? == path,
                "unsafe_file"
            );
        } else {
            ensure!(path.symlink_metadata().is_err(), "file_exists");
        }
        Ok(path)
    }
    async fn file_tool(&self, a: &Agent, n: &str, v: &Value) -> Result<Value> {
        let id = || -> Result<Uuid> { Ok(string(v, "file_id")?.parse()?) };
        if matches!(n, "get_transfer_status" | "cancel_transfer") {
            let info = self
                .read()
                .progress
                .get(&id()?)
                .filter(|(key, v)| {
                    key == &a.digest
                        && v["channel_id"]
                            .as_i64()
                            .is_some_and(|c| a.channels.contains(&c))
                })
                .map(|(_, v)| v.clone())
                .context("unknown transfer")?;
            if n == "get_transfer_status" {
                return Ok(info);
            }
            return self
                .send(FileRequest::Cancel {
                    ticket: serde_json::from_value(info["ticket"].clone())?,
                })
                .await;
        }
        let c = channel(a, v)?;
        if n == "list_attachments" {
            let before = if v["before"].is_null() {
                None
            } else {
                Some((num(v, "before")?, string(v, "before_id")?.parse()?))
            };
            self.send(Request::Files(c)).await?;
            let rx = self.frames.subscribe();
            let request = Uuid::new_v4();
            ensure!(
                self.link.request(
                    request,
                    FileRequest::List {
                        inbox: false,
                        before
                    }
                    .into()
                ),
                "busy"
            );
            let page = self
                .response(rx, request, 10, Expected::Files(c, before.is_none()))
                .await?;
            let cards: Vec<Card> =
                serde_json::from_value(page["cards"].clone()).context("missing attachment page")?;
            ensure!(
                cards.iter().all(|card| card.file.target.room() == Some(c)),
                "attachment channel mismatch"
            );
            let mut l = self.read();
            let cached = l.cards.entry(a.digest.clone()).or_default();
            cached.retain(|card| card.file.target.room() != Some(c));
            cached.extend(cards);
            // Keep only the last few channels per credential, never another agent's page.
            let excess = cached
                .len()
                .saturating_sub(4 * pigeon_protocol::files::PAGE);
            cached.drain(..excess);
            return Ok(page);
        }
        let ctl = self.read().transfers.clone().context("files unavailable")?;
        let caption = v["caption"].as_str().unwrap_or_default();
        let rx = self.frames.subscribe();
        let (transfer, request) = if matches!(n, "get_attachment_info" | "download_attachment") {
            let file_id = id()?;
            let card = self
                .read()
                .cards
                .get(&a.digest)
                .and_then(|cards| {
                    cards
                        .iter()
                        .find(|card| card.file.id == file_id && card.file.target.room() == Some(c))
                })
                .cloned()
                .context("list_attachments first")?;
            if n == "get_attachment_info" {
                return Ok(json!(card));
            }
            ensure!(card.file.route == Route::Upload, "only stored attachments");
            self.send(Request::Files(c)).await?;
            ensure!(self.authorize(&a.digest)? == *a, "permissions_changed");
            {
                let mut l = self.read();
                ensure!(
                    l.progress
                        .get(&file_id)
                        .is_none_or(|(_, v)| transfer_finished(v)),
                    "transfer already active"
                );
                l.reserve_transfer()?;
            }
            (
                card.file.id,
                ctl.receive(&card, self.path(string(v, "filename")?, false)?)?,
            )
        } else {
            let name = string(v, "filename")?;
            let path = self.path(name, true)?;
            let offer = pigeon_client::transfer::describe(
                &path,
                Target::Room(c),
                Route::Upload,
                caption.into(),
            )
            .await?;
            self.send(Request::Files(c)).await?;
            ensure!(self.authorize(&a.digest)? == *a, "permissions_changed");
            self.read().reserve_transfer()?;
            (offer.id, ctl.publish(offer, path)?)
        };
        {
            let mut l = self.read();
            l.progress_order.retain(|id| *id != transfer);
            l.progress_order.push_back(transfer);
            l.progress.insert(
                transfer,
                (
                    a.digest.clone(),
                    json!({"file_id":transfer,"channel_id":c,"request_id":request}),
                ),
            );
        }
        if let Err(e) = self.response(rx, request, 10, Expected::Ack).await {
            if e.to_string() != "outcome_unknown"
                && let Some((_, v)) = self.read().progress.get_mut(&transfer)
            {
                v["failed"] = json!(true);
            }
            return Err(e);
        }
        Ok(json!({"file_id":transfer,"request_id":request}))
    }
    async fn tool(&self, a: &Agent, n: &str, v: &Value) -> Result<Value> {
        let s = self.read().state.clone().context("offline")?;
        let me = s.members.iter().find(|m| m.id == s.me).context("offline")?;
        if matches!(
            n,
            "join_voice" | "leave_voice" | "set_bot_muted" | "set_bot_deafened"
        ) && let Some(room) = s.room
        {
            scope(a, room)?;
        }
        let c = || channel(a, v);
        let target = || self.find_member(&s, a, string(v, "member_id")?);
        let msg = || num(v, "message_id");
        let before = v["before"].as_i64();
        let text = || string(v, "text").map(String::from);
        let reason = || v["reason"].as_str().unwrap_or_default().to_string();
        let required = || -> Result<&Channel> {
            let id = c()?;
            Ok(&s
                .channels
                .iter()
                .find(|t| t.channel.id == id)
                .context("missing channel")?
                .channel)
        };
        let cmd = match n {
            "get_self" => {
                let mut this = member(me);
                if !visible(a, me) {
                    this["channel_id"] = Value::Null;
                }
                return Ok(json!({"bot":this,"channels":a.channels,"capabilities":a.capabilities}));
            }
            "get_server_info" => {
                return Ok(
                    json!({"name":s.server,"welcome":s.profile.welcome,"icon":s.profile.icon}),
                );
            }
            "get_server_notice" => {
                return Ok(json!({"notice":s.tools.as_ref().map(|t|t.announcement.as_str())}));
            }
            "get_permissions" | "list_channels" | "get_channel" => {
                let filter = if v["channel_id"].is_null() && n != "get_channel" {
                    None
                } else {
                    Some(c()?)
                };
                let items=s.channels.iter()
                    .filter(|t|a.channels.contains(&t.channel.id)&&filter.is_none_or(|c|t.channel.id==c))
                    .map(|t| {
                        let room=&t.channel;
                        let text=room.text_only && !room.category;
                        let readable=text && t.can_join && s.chat.text;
                        let chat=readable && t.can_chat;
                        let voice=!text && !room.category && s.access.voice_enabled && a.capabilities & VOICE != 0;
                        json!({
                            "id":room.id,"name":room.name,"topic":room.topic,
                            "parent":room.parent.filter(|id|a.channels.contains(id)),
                            "text":text,"category":room.category,
                            "join":voice && t.can_join && allowed(a,VOICE,"join_voice"),
                            "chat":chat && allowed(a,WRITE,"send_message"),
                            "reply":chat && allowed(a,REPLY,"reply_message"),
                            "history":readable && allowed(a,HISTORY,"get_messages"),
                            "speak":voice && t.can_speak && !me.server_muted && (allowed(a,VOICE,"play_audio") || allowed(a,VOICE,"open_audio_output"))
                        })
                    }).collect();
                return Ok(batch(items, v));
            }
            "get_member" => {
                let id = target()?;
                return Ok(member(
                    s.members.iter().find(|m| m.id == id).context("missing")?,
                ));
            }
            "list_members"
            | "get_online_members"
            | "get_voice_members"
            | "get_speaking_members" => {
                let filter = if v["channel_id"].is_null() && n != "get_voice_members" {
                    None
                } else {
                    Some(c()?)
                };
                let text_roster = n != "get_voice_members"
                    && filter.is_some_and(|id| {
                        s.channels
                            .iter()
                            .any(|t| t.channel.id == id && t.channel.text_only)
                    });
                let l = self.read();
                return Ok(batch(
                    s.members
                        .iter()
                        .filter(|m| {
                            visible(a, m)
                                && filter.is_none_or(|id| text_roster || m.room == Some(id))
                                && (n != "get_speaking_members"
                                    || (m.room.is_some()
                                        && m.room == s.room
                                        && l.audio.speaking.contains_key(&m.voice_id)))
                        })
                        .map(member)
                        .collect(),
                    v,
                ));
            }
            "get_message" | "get_messages" | "get_mentions" => Request::Read {
                channel: c()?,
                before,
                message: if n == "get_message" {
                    Some(msg()?)
                } else {
                    None
                },
                mentions: n == "get_mentions" || a.capabilities & HISTORY == 0,
            }
            .into(),
            "send_message" | "reply_message" => {
                let room = required()?;
                ensure!(
                    room.text_only && !room.category,
                    "Bot 只能向文字频道发送消息"
                );
                let channel = room.id;
                let reply_to = if n == "reply_message" {
                    Some(msg()?)
                } else {
                    None
                };
                if let Some(id) = reply_to
                    && a.capabilities & WRITE == 0
                {
                    let r = self
                        .send(Request::Read {
                            channel,
                            message: Some(id),
                            before: None,
                            mentions: true,
                        })
                        .await?;
                    ensure!(r["messages"][0]["id"] == id, "not_mentioned");
                }
                let members = if let Some(ids) = v["mentions"].as_array() {
                    ids.iter()
                        .map(|m| self.find_member(&s, a, m.as_str().context("bad mention")?))
                        .collect::<Result<Vec<_>>>()?
                } else {
                    vec![]
                };
                let id = if let Some(r) = v["request_id"].as_str() {
                    r.parse()?
                } else {
                    Uuid::new_v4()
                };
                return self
                    .request(
                        Command::Mention {
                            channel,
                            reply_to,
                            text: text()?,
                            members,
                        },
                        id,
                    )
                    .await;
            }
            "recall_message" => Command::RecallMessage {
                channel: c()?,
                message_id: msg()?,
            },
            "search_messages" | "get_pinned_messages" => Command::SearchHistory {
                channel: c()?,
                before,
                scope: if n == "search_messages" {
                    SearchScope::Channel
                } else {
                    SearchScope::Pins
                },
                query: if n == "search_messages" {
                    string(v, "query")?.into()
                } else {
                    String::new()
                },
            },
            "edit_message" | "add_reaction" | "remove_reaction" | "pin_message"
            | "unpin_message" => {
                let channel = c()?;
                let message_id = msg()?;
                let change = match n {
                    "edit_message" => MessageChange::Edit(text()?),
                    "pin_message" | "unpin_message" => MessageChange::Pin(n == "pin_message"),
                    _ => {
                        let r = self
                            .send(Request::Read {
                                channel,
                                message: Some(message_id),
                                before: None,
                                mentions: false,
                            })
                            .await?;
                        ensure!(r["messages"][0]["id"] == message_id, "消息已撤回或已过期");
                        let current = r["messages"][0]["state"]["reactions"][&s.me].as_str();
                        let desired = if n == "add_reaction" {
                            Some(string(v, "emoji")?)
                        } else {
                            None
                        };
                        if current == desired {
                            return Ok(json!({"changed":false}));
                        }
                        MessageChange::React(
                            desired.or(current).context("missing reaction")?.into(),
                        )
                    }
                };
                Command::ChangeMessage {
                    channel,
                    message_id,
                    change,
                }
            }
            "list_attachments"
            | "get_attachment_info"
            | "download_attachment"
            | "upload_file"
            | "send_image"
            | "get_transfer_status"
            | "cancel_transfer" => return self.file_tool(a, n, v).await,
            "create_channel" | "update_channel" => {
                let old = if n == "update_channel" {
                    Some(required()?)
                } else {
                    None
                };
                let parent = v["parent"].as_i64().or_else(|| old.and_then(|o| o.parent));
                if let Some(p) = parent {
                    scope(a, p)?
                }
                Command::SaveChannel {
                    channel: old.map(|o| o.id),
                    parent,
                    name: v["name"]
                        .as_str()
                        .or_else(|| old.map(|o| o.name.as_str()))
                        .context("name")?
                        .to_owned(),
                    topic: v["topic"]
                        .as_str()
                        .or_else(|| old.map(|o| o.topic.as_str()))
                        .unwrap_or_default()
                        .into(),
                    capacity: v["capacity"]
                        .as_u64()
                        .map(u32::try_from)
                        .transpose()?
                        .unwrap_or_else(|| old.map_or(0, |o| o.capacity)),
                    access: old.map(|o| o.access).unwrap_or_default(),
                    password: None,
                    lifetime: old.map(|o| o.lifetime),
                    description: old.map(|o| o.description.clone()),
                    category: old.map(|o| o.category),
                    text_only: v["text_only"]
                        .as_bool()
                        .or_else(|| old.map(|o| o.text_only)),
                    voice_kbps: None,
                }
            }
            "delete_channel" => Command::DeleteChannel {
                channel: c()?,
                recursive: false,
            },
            "move_channel" => Command::OrderChannel {
                channel: c()?,
                direction: ChannelOrder::At(num(v, "position")?),
            },
            "set_server_notice" => Command::SetAnnouncement { text: text()? },
            "move_member" => Command::Move {
                channel: c()?,
                member: target()?,
            },
            "mute_member" => Command::Mute {
                member: target()?,
                muted: flag(v)?,
            },
            "kick_member" => Command::Kick {
                member: target()?,
                reason: reason(),
            },
            "ban_member" => Command::Ban {
                member: target()?,
                reason: reason(),
            },
            "list_bans" => {
                let bans = self.send(Command::ListBans).await?;
                let items = bans["items"].as_array().context("missing bans response")?;
                return Ok(batch(items.clone(), v));
            }
            "unban_member" => {
                // The server resolves this handle against the ban table at approval time.
                // Banned members are offline and cannot be looked up in the roster.
                let id = string(v, "member_id")?;
                ensure!(
                    id.strip_prefix("m_")
                        .is_some_and(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())),
                    "expected member_id from list_bans"
                );
                Command::Unban {
                    member: id.to_owned(),
                }
            }
            "set_member_role" => Command::SetRole {
                member: target()?,
                role: serde_json::from_value(v["role"].clone())?,
            },
            "create_invite" => Command::CreateInvites {
                count: v["count"].as_i64().unwrap_or(1).try_into()?,
                valid_minutes: v["valid_minutes"].as_i64().unwrap_or(60).try_into()?,
            },
            "list_invites" => Command::ListInvites { before },
            "revoke_invite" => Command::RevokeInvite {
                id: string(v, "invite_id")?.into(),
            },
            "join_voice" => {
                let dest = required()?;
                ensure!(!dest.text_only && !dest.category, "不是语音频道");
                Command::Join { channel: dest.id }
            }
            "leave_voice" => Command::LeaveVoice,
            "set_bot_muted" => Command::SetAudio {
                mic_muted: flag(v)?,
                deafened: me.deafened,
            },
            "set_bot_deafened" => Command::SetAudio {
                mic_muted: me.mic_muted,
                deafened: flag(v)?,
            },
            _ => {
                scope(a, s.room.context("join_voice first")?)?;
                return self.audio_tool(a, n, v).await;
            }
        };
        if reviewed(n) {
            let id = Uuid::new_v4();
            let rx = self.frames.subscribe();
            ensure!(self.link.request(id, cmd), "busy");
            let mut result = std::pin::pin!(self.response(rx, id, 62, Expected::Ack));
            loop {
                tokio::select! {
                    value=&mut result=>return value,
                    _=tokio::time::sleep(Duration::from_millis(300))=>{
                        if self.authorize(&a.digest).as_ref().ok()!=Some(a){
                            self.link.request(Uuid::new_v4(),Request::CancelApproval{original:id}.into());
                            bail!("permissions_changed")
                        }
                    }
                }
            }
        }
        self.send(cmd).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wrong_request_never_supplies_identical_query_payload() {
        let id = Uuid::new_v4();
        let other = Uuid::new_v4();
        let search = ServerFrame::SearchResults {
            request: Some(id),
            channel: 1,
            scope: SearchScope::Channel,
            query: "text".into(),
            messages: vec![],
            more: false,
            before: None,
        };
        let invites = ServerFrame::InviteInventory {
            request: Some(id),
            inventory: Default::default(),
        };
        let files = ServerFrame::Files {
            event: Box::new(FileEvent::Page {
                request: Some(id),
                room: Some(1),
                cards: vec![],
                more: false,
                first: true,
            }),
        };
        let expected = [
            (
                Expected::Search(1, SearchScope::Channel, "text".into(), None),
                &search,
            ),
            (Expected::Invites, &invites),
            (Expected::Files(1, true), &files),
        ];
        for (index, (query, frame)) in expected.iter().enumerate() {
            assert!(matches!(query.payload(frame, id), Some((_, false))));
            assert!(query.payload(frame, other).is_none());
            assert!(query.payload(expected[(index + 1) % 3].1, id).is_none());
        }
        assert!(Expected::Files(2, true).payload(&files, id).is_none());
        let old = ServerFrame::InviteInventory {
            request: None,
            inventory: Default::default(),
        };
        assert!(matches!(
            Expected::Invites.payload(&old, id),
            Some((_, true))
        ));
    }
    #[test]
    fn input_schema_matches_validators() {
        let a = Agent {
            name: "test".into(),
            digest: "".into(),
            capabilities: ALL,
            channels: vec![],
            tools: vec![],
        };
        for tool in list(&a) {
            let name = tool["name"].as_str().unwrap();
            assert_eq!(tool["inputSchema"]["additionalProperties"], false);
            assert!(
                validate(name, &json!({"unknown":true}))
                    .unwrap_err()
                    .to_string()
                    .contains("unexpected argument")
            );
        }
        assert!(validate("wait_for_events", &json!({"timeout_ms":0})).is_ok());
        assert!(validate("wait_for_events", &json!({"timeout_ms":25001})).is_err());
        assert!(validate("list_channels", &json!({"offset":null})).is_err());
        assert!(validate("list_attachments", &json!({"channel_id":1,"before_id":"x"})).is_err());
        assert!(validate("send_image", &json!({"channel_id":1,"filename":"png"})).is_err());
        assert!(
            validate(
                "update_channel",
                &json!({"channel_id":1,"text_only":"true"})
            )
            .is_err()
        );
        for event in EVENTS {
            assert!(validate("subscribe_events", &json!({"events":[event]})).is_ok());
        }
    }
}
