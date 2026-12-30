use super::*;
use pigeon_protocol::files::{FileRequest, Route, Target};
pub const TOOLS: &[(&str, u32, &str, &str)] = &[
    ("get_self", 0, "", "Bot identity and effective access"),
    (
        "get_permissions",
        0,
        "channel_id?",
        "Effective channel permissions",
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
        "channel_id name? topic? capacity? parent?",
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
    ("unban_member", ADMIN, "member_id", "Request unban"),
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
    ("get_voice_members", VOICE, "channel_id", "Members in voice"),
    (
        "get_speaking_members",
        VOICE | LISTEN,
        "",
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
    n != "list_invites"
        && TOOLS
            .iter()
            .any(|(name, cap, _, _)| *name == n && cap & ADMIN != 0)
}
fn allowed(a: &Agent, cap: u32, name: &str) -> bool {
    (a.capabilities & cap == cap || cap == REPLY && a.capabilities & WRITE != 0)
        && (a.tools.is_empty() || a.tools.iter().any(|t| t == name))
}
pub(super) fn list(agent: &Agent) -> Vec<Value> {
    TOOLS.iter().filter(|(n,c,_,_)|allowed(agent,*c,n)).map(|(n,_,args,desc)|{
    let mut props=json!({});let mut required=Vec::new();
    for arg in args.split_whitespace(){
        let key=arg.trim_end_matches('?');
        if key==arg{required.push(key);}
        props[key]=match key{
           "channels"=>json!({"type":"array","items":{"type":"integer"}}),
           "mentions"|"events"=>json!({"type":"array","items":{"type":"string"}}),
           "text_only"|"enabled"=>json!({"type":"boolean"}),
           "channel_id"|"message_id"|"before"|"offset"|"parent"|"position"|"valid_minutes"|"count"|"timeout_ms"|"capacity"=>json!({"type":"integer"}),
           _=>json!({"type":"string"})
        };
    }
    json!({"name":n,"description":desc,"inputSchema":{"type":"object","properties":props,"required":required,"additionalProperties":false}})
 }).collect()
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
            Config::load(&self.dir)?
                .agents
                .into_iter()
                .find(|a| a.digest == key)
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
                ensure!(
                    channels.len() <= 128 && events.len() <= 48,
                    "too many filters"
                );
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
                v["timeout_ms"].as_u64().unwrap_or(15000).min(25000)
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
        let rx = self.frames.subscribe();
        ensure!(self.link.request(id, cmd), "busy");
        self.response(rx, id, 10).await
    }
    pub(super) async fn send(&self, cmd: impl Into<Command>) -> Result<Value> {
        self.request(cmd.into(), Uuid::new_v4()).await
    }
    async fn response(
        &self,
        mut rx: broadcast::Receiver<Arc<ServerFrame>>,
        id: Uuid,
        seconds: u64,
    ) -> Result<Value> {
        let mut value = json!({"request_id":id});
        let deadline = tokio::time::Instant::now() + Duration::from_secs(seconds);
        loop {
            let frame = tokio::time::timeout_at(deadline, rx.recv())
                .await
                .context("outcome_unknown")?
                .context("outcome_unknown")?;
            match frame.as_ref() {
                ServerFrame::Result { id: r, error } if *r == id => {
                    if let Some(e) = error {
                        bail!("{e}")
                    }
                    return Ok(value);
                }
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
                _ if seconds > 10 => (),
                ServerFrame::SearchResults { messages, more, .. } => {
                    value = json!({"messages":messages,"more":more})
                }
                ServerFrame::InviteInventory { inventory } => value = json!(inventory),
                ServerFrame::Files { event } => {
                    if let FileEvent::Page { cards, more, .. } = event.as_ref() {
                        value = json!({"cards":cards,"more":more})
                    }
                }
                _ => (),
            }
        }
    }
    pub(super) fn path(&self, name: &str, existing: bool) -> Result<PathBuf> {
        ensure!(
            pigeon_protocol::files::safe_name(name) && Path::new(name).components().count() == 1,
            "unsafe_filename"
        );
        let dir = Config::load(&self.dir)?
            .directory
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
        self.send(Request::Files(c)).await?;
        if n == "list_attachments" {
            let before = if v["before"].is_null() {
                None
            } else {
                Some((num(v, "before")?, string(v, "before_id")?.parse()?))
            };
            return self
                .send(FileRequest::List {
                    inbox: false,
                    before,
                })
                .await;
        }
        let ctl = self.read().transfers.clone().context("files unavailable")?;
        let caption = v["caption"].as_str().unwrap_or_default();
        let rx = self.frames.subscribe();
        let (transfer, request) = if matches!(n, "get_attachment_info" | "download_attachment") {
            let card = self
                .read()
                .cards
                .get(&id()?)
                .filter(|c0| c0.file.target.room() == Some(c))
                .cloned()
                .context("list_attachments first")?;
            if n == "get_attachment_info" {
                return Ok(json!(card));
            }
            ensure!(card.file.route == Route::Upload, "only stored attachments");
            (
                card.file.id,
                ctl.receive(&card, self.path(string(v, "filename")?, false)?)?,
            )
        } else {
            let name = string(v, "filename")?;
            let path = self.path(name, true)?;
            if n == "send_image" {
                ensure!(
                    ["png", "jpg", "jpeg", "webp"].contains(
                        &name
                            .rsplit('.')
                            .next()
                            .unwrap_or("")
                            .to_ascii_lowercase()
                            .as_str()
                    ),
                    "expected image"
                )
            }
            let offer = pigeon_client::transfer::describe(
                &path,
                Target::Room(c),
                Route::Upload,
                caption.into(),
            )
            .await?;
            ensure!(self.authorize(&a.digest)? == *a, "permissions_changed");
            (offer.id, ctl.publish(offer, path)?)
        };
        {
            let mut l = self.read();
            if l.progress.len() >= 128
                && let Some(old) = l.progress.keys().next().copied()
            {
                l.progress.remove(&old);
            }
            l.progress.insert(
                transfer,
                (
                    a.digest.clone(),
                    json!({"file_id":transfer,"channel_id":c,"request_id":request}),
                ),
            );
        }
        self.response(rx, request, 10).await?;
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
                let items=s.channels.iter().filter(|t|a.channels.contains(&t.channel.id)&&filter.is_none_or(|c|t.channel.id==c)).map(|t|json!({"id":t.channel.id,"name":t.channel.name,"topic":t.channel.topic,"parent":t.channel.parent.filter(|id|a.channels.contains(id)),"text":t.channel.text_only,"join":t.can_join&&(t.channel.text_only||a.capabilities&VOICE!=0),"chat":t.can_chat&&a.capabilities&WRITE!=0,"reply":t.can_chat&&a.capabilities&(WRITE|REPLY)!=0,"history":t.can_join&&t.channel.text_only&&a.capabilities&HISTORY!=0,"speak":t.can_speak&&a.capabilities&VOICE!=0})).collect();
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
                let l = self.read();
                return Ok(batch(
                    s.members
                        .iter()
                        .filter(|m| {
                            visible(a, m)
                                && filter.is_none_or(|id| {
                                    m.room == Some(id)
                                        || s.channels
                                            .iter()
                                            .any(|v| v.channel.id == id && v.channel.text_only)
                                })
                                && (n != "get_speaking_members"
                                    || l.audio.speaking.contains_key(&m.voice_id))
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
                let channel = c()?;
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
                    text_only: old.map(|o| o.text_only).or(v["text_only"].as_bool()),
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
            "unban_member" => Command::Unban {
                member: string(v, "member_id")?.to_owned(),
            },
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
            "join_voice" => Command::Join { channel: c()? },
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
            let mut result = std::pin::pin!(self.response(rx, id, 62));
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
