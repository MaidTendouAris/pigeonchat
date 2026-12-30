//! Server-authoritative device grants. Only the owner session can approve a
//! binding or an individual privileged operation.
use super::*;
use pigeon_protocol::bot::*;
use std::time::Duration;
use tokio::sync::oneshot;

struct Pair {
    when: Instant,
    device: Device,
    answer: oneshot::Sender<bool>,
}
struct Pending {
    owner: String,
    actor: String,
    voice: u64,
    request: Uuid,
    op: Command,
    when: Instant,
    revision: u64,
}
pub(super) struct Devices {
    policy: Policy,
    pub(super) bindings: HashMap<String, Binding>,
    pairs: HashMap<String, Pair>,
    approvals: HashMap<Uuid, Pending>,
    attempts: Bucket,
}
pub(super) struct Active {
    pub(super) profile: crate::store::StoredMember,
    pub(super) owner: String,
    pub(super) key: String,
    pub(super) grant: Grant,
    pub(super) subscriptions: HashSet<i64>,
    pub(super) listening: bool,
}
impl Devices {
    pub(super) fn load(store: &Store) -> Result<Self> {
        Ok(Self {
            policy: store.bot_policy()?,
            bindings: store.bot_devices()?,
            pairs: HashMap::new(),
            approvals: HashMap::new(),
            attempts: Bucket::default(),
        })
    }
}
impl Community {
    pub(crate) fn pair(&mut self, code: String, device: Device) -> Result<oneshot::Receiver<bool>> {
        ensure!(
            self.bots.policy.enabled && !self.draining,
            "服务器未启用机器人"
        );
        self.bots
            .pairs
            .retain(|_, p| p.when.elapsed() < Duration::from_secs(300) && !p.answer.is_closed());
        ensure!(
            self.bots.pairs.len() < 16 && self.bots.attempts.take(Instant::now(), 0.5, 12., 1.),
            "配对请求过多"
        );
        ensure!(
            code.len() == 8
                && code.bytes().all(|x| x.is_ascii_digit())
                && !self.bots.pairs.contains_key(&code),
            "配对码冲突，请重试"
        );
        let (answer, rx) = oneshot::channel();
        self.bots.pairs.insert(
            code,
            Pair {
                when: Instant::now(),
                device,
                answer,
            },
        );
        Ok(rx)
    }
    pub(crate) fn cancel_pair(&mut self, code: &str, key: &str) {
        if self
            .bots
            .pairs
            .get(code)
            .is_some_and(|p| p.device.fingerprint == key)
        {
            self.bots.pairs.remove(code);
        }
    }
    pub(crate) fn prepare_login(&self, c: &mut Credentials) -> Result<()> {
        let device = self
            .bots
            .bindings
            .values()
            .find(|b| b.device.fingerprint == c.id);
        if c.device.is_none() {
            ensure!(device.is_none(), "设备凭据不能用于真人登录");
            return Ok(());
        }
        let binding = device.context("设备未授权或已解绑，请重新配对")?;
        c.id = binding.id.clone();
        c.name = binding.grant.name.clone();
        c.files = binding.grant.has(FILES) && self.bots.policy.capabilities & FILES != 0;
        c.channel_media = c.files;
        Ok(())
    }
    pub(super) fn active_bot(&self, id: &str) -> Result<Active> {
        let (owner, b) = self
            .bots
            .bindings
            .iter()
            .find(|(_, b)| b.id == id)
            .context("未绑定")?;
        let (name, role, muted) = self
            .store
            .member_summary(owner)?
            .context("所属用户不可用")?;
        ensure!(
            self.bots.policy.permits(role) && !b.paused,
            "Bot 已暂停或权限不足"
        );
        let mut grant = b.grant.clone();
        grant.capabilities &= self.bots.policy.capabilities;
        if role < Role::Admin {
            grant.capabilities &= !ADMIN;
        }
        grant
            .channels
            .retain(|c| self.permitted(role, *c, Action::View));
        Ok(Active {
            profile: crate::store::StoredMember {
                role,
                muted,
                avatar: grant.avatar.clone(),
                description: format!("BOT · {name}"),
            },
            grant,
            owner: owner.clone(),
            key: b.device.fingerprint.clone(),
            subscriptions: HashSet::new(),
            listening: false,
        })
    }
    pub(super) fn notice(&self, to: &str, event: Notice) {
        self.send_to(
            to,
            ServerFrame::Bot {
                notice: Box::new(event),
            },
        )
    }
    pub(super) fn send_access(&self, to: &str) {
        if let Some(b) = self.online.get(to).and_then(|s| s.bot.as_ref()) {
            self.notice(to, Notice::Access(b.grant.clone()));
        }
    }
    pub(super) fn stop_device(&mut self, id: &str) {
        if let Some(s) = self.online.remove(id) {
            self.index_room(id, s.user.room, None);
            s.connection
                .close(3u8.into(), "Bot 已暂停、替换或解绑".as_bytes());
            self.bots.approvals.retain(|_, p| p.actor != id);
            self.file_revision += 1;
        }
    }
    pub(super) fn revalidate_bots(&mut self) {
        if self.bots.bindings.is_empty() {
            return;
        }
        let ids: Vec<_> = self.online.keys().filter(|i| is_bot(i)).cloned().collect();
        for id in ids {
            let Ok(updated) = self.active_bot(&id) else {
                self.stop_device(&id);
                continue;
            };
            let s = &self.online[&id];
            let old = s.bot.as_ref().unwrap();
            if old.key != updated.key || s.files != updated.grant.has(FILES) {
                self.stop_device(&id);
                continue;
            }
            let lost = s.user.room.is_some_and(|r| {
                !updated.grant.has(VOICE)
                    || !updated.grant.allows(r)
                    || !self.permitted(updated.profile.role, r, Action::Join)
            });
            let changed = old.grant != updated.grant
                || s.user.role != updated.profile.role
                || s.user.server_muted != updated.profile.muted;
            if changed {
                let s = self.online.get_mut(&id).unwrap();
                s.user.role = updated.profile.role;
                s.user.server_muted = updated.profile.muted;
                s.user.name = updated.grant.name.clone();
                s.user.avatar = updated.grant.avatar.clone();
                s.user.voice_granted = false;
                s.reading = None;
                s.bot = Some(updated);
                self.bots.approvals.retain(|_, p| p.actor != id);
                self.send_access(&id);
            }
            if lost {
                self.leave_voice(&id);
            }
        }
    }
    fn validate_grant(&self, role: Role, g: &Grant) -> Result<()> {
        name_value(&g.name, MAX_NAME)?;
        ensure!(
            g.channels.len() <= 128
                && !g.channels.is_empty()
                && g.channels
                    .iter()
                    .all(|&c| self.permitted(role, c, Action::View)),
            "请选择可见频道"
        );
        ensure!(
            g.avatar.as_ref().is_none_or(|a| a.decode_rgb().is_some()),
            "头像无效"
        );
        ensure!(
            g.capabilities & !self.bots.policy.capabilities == 0
                && (!g.has(ADMIN) || role >= Role::Admin),
            "授权范围超出社区权限"
        );
        Ok(())
    }
    fn show_status(&self, owner: &str) -> Result<()> {
        let binding = self.bots.bindings.get(owner).cloned();
        let id = binding.as_ref().map_or("", |b| b.id.as_str());
        let online = self.online.contains_key(id);
        let audit = self.store.bot_audit(owner, id)?;
        self.notice(
            owner,
            Notice::Status {
                policy: self.bots.policy.clone(),
                binding,
                online,
                audit,
            },
        );
        Ok(())
    }
    pub(super) fn bot_action(&mut self, actor: &str, request: Uuid, op: Request) -> Result<()> {
        let me = self.online[actor].user.clone();
        if self.online[actor].bot.is_some() {
            return self.device_action(actor, request, op);
        }
        let current = self.bots.bindings.get(actor).cloned();
        match op {
            Request::Status => return self.show_status(actor),
            Request::Policy(p) => {
                ensure!(
                    me.role == Role::Owner && p.capabilities & !ALL == 0,
                    "需要服主权限"
                );
                self.store.set_bot_policy(actor, &p)?;
                if !p.enabled {
                    self.bots.pairs.clear();
                }
                self.bots.policy = p;
            }
            Request::Consent { bot, enabled } => {
                let target = self.online.get(&bot).context("Bot 不在线")?;
                ensure!(
                    target.bot.is_some() && me.room.is_some() && me.room == target.user.room,
                    "需在同一语音频道"
                );
                let vid = target.user.voice_id;
                let s = self.online.get_mut(actor).unwrap();
                if enabled {
                    s.bot_consent.insert(vid);
                } else if s.bot_consent.remove(&vid) {
                    self.notice(&bot, Notice::SpeakerRevoked);
                }
                self.online[actor].invalidate();
                return Ok(());
            }
            Request::Review { id, approve } => {
                let p = self.bots.approvals.get(&id).context("请求已过期")?;
                ensure!(p.owner == actor, "不能代他人批准");
                let p = self.bots.approvals.remove(&id).unwrap();
                if p.when.elapsed() >= Duration::from_secs(60)
                    || p.revision != self.file_revision
                    || !self.is_current(&p.actor, p.voice)
                {
                    self.complete_request(&p.actor, p.request, Err(anyhow::anyhow!("审批已失效")));
                    anyhow::bail!("状态已变化，请重新请求")
                }
                let result = if approve {
                    self.check_bot_command(&p.actor, &p.op)
                        .and_then(|_| self.execute(&p.actor, p.request, p.op, Proof::None))
                } else {
                    Err(anyhow::anyhow!("本人拒绝了请求"))
                };
                self.complete_request(&p.actor, p.request, result);
                self.store.note(
                    actor,
                    if approve { "bot_confirm" } else { "bot_deny" },
                    &p.request.to_string(),
                )?;
                return Ok(());
            }
            Request::Unlink => {
                let b = current.context("没有绑定设备")?;
                self.store.save_device(actor, None)?;
                self.bots.bindings.remove(actor);
                self.stop_device(&b.id);
            }
            op => {
                ensure!(self.bots.policy.permits(me.role), "未启用或不具备 Bot 资格");
                let mut paired = None;
                let b = match op {
                    Request::Inspect { ref code } | Request::Reject { ref code } => {
                        ensure!(
                            self.bots.attempts.take(Instant::now(), 0.5, 12., 1.),
                            "请稍后重试"
                        );
                        let p = self
                            .bots
                            .pairs
                            .get(code)
                            .filter(|p| p.when.elapsed() < Duration::from_secs(300))
                            .context("配对码无效或已过期")?;
                        if matches!(op, Request::Reject { .. }) {
                            self.bots.pairs.remove(code);
                        } else {
                            self.notice(actor, Notice::Preview(p.device.clone()))
                        }
                        return Ok(());
                    }
                    Request::Bind {
                        device,
                        code,
                        grant,
                        replace,
                    } => {
                        self.validate_grant(me.role, &grant)?;
                        ensure!(
                            replace == current.as_ref().map(|b| b.device.fingerprint.clone()),
                            "运行设备已变化，请刷新"
                        );
                        ensure!(
                            device.fingerprint.len() == 64
                                && hex::decode(&device.fingerprint).is_ok(),
                            "设备指纹无效"
                        );
                        name_value(&device.label, MAX_NAME)?;
                        if let Some(code) = code {
                            let p = self.bots.pairs.get(&code).context("配对码无效")?;
                            ensure!(
                                p.device.fingerprint == device.fingerprint
                                    && p.device.label == device.label
                                    && !p.answer.is_closed()
                                    && p.when.elapsed() < Duration::from_secs(300),
                                "设备信息变化或配对已过期"
                            );
                            paired = Some(code);
                        }
                        Binding {
                            id: current.map_or_else(|| format!("bot:{}", Uuid::new_v4()), |b| b.id),
                            device,
                            grant,
                            paused: false,
                        }
                    }
                    Request::Pause(paused) => {
                        let mut b = current.context("请先绑定设备")?;
                        b.paused = paused;
                        b
                    }
                    Request::Update(grant) => {
                        self.validate_grant(me.role, &grant)?;
                        let mut b = current.context("请先绑定设备")?;
                        b.grant = grant;
                        b
                    }
                    _ => anyhow::bail!("仅供 Bot 使用"),
                };
                self.store.save_device(actor, Some(&b))?;
                self.bots.bindings.insert(actor.to_owned(), b);
                if let Some(p) = paired.and_then(|c| self.bots.pairs.remove(&c)) {
                    let _ = p.answer.send(true);
                }
            }
        }
        self.broadcast_snapshot();
        self.show_status(actor)
    }
}

impl Community {
    fn device_action(&mut self, actor: &str, request: Uuid, op: Request) -> Result<()> {
        let s = &self.online[actor];
        let b = s.bot.as_ref().unwrap();
        let role = s.user.role;
        match op {
            Request::CancelApproval { original } => {
                self.bots
                    .approvals
                    .retain(|_, p| p.actor != actor || p.request != original);
            }
            Request::Read {
                channel,
                message,
                before,
                mentions,
            } => {
                let restricted = !b.grant.has(HISTORY);
                ensure!(
                    b.grant.allows(channel)
                        && self.readable(role, channel)
                        && (!restricted || mentions || message.is_some()),
                    "无权读取"
                );
                let (mut messages, more) = self.store.bot_page(
                    channel,
                    before,
                    message,
                    (restricted || mentions).then_some(actor),
                )?;
                if restricted || mentions {
                    for m in &mut messages {
                        m.reply = None;
                        m.state = Default::default();
                    }
                }
                self.page_load.take(120)?;
                self.budget
                    .charge(self.chat.out_kbps, page_size(&messages))?;
                self.notice(
                    actor,
                    Notice::Messages {
                        request,
                        messages,
                        more,
                    },
                );
            }
            Request::Subscribe { channels } => {
                ensure!(
                    channels.len() <= 128 && channels.iter().all(|&c| b.grant.allows(c)),
                    "订阅越权"
                );
                self.online
                    .get_mut(actor)
                    .unwrap()
                    .bot
                    .as_mut()
                    .unwrap()
                    .subscriptions = channels.into_iter().collect();
            }
            Request::Listen(enabled) => {
                ensure!(
                    !enabled || (b.grant.has(VOICE | LISTEN) && s.user.room.is_some()),
                    "未授权音频输入"
                );
                let room = s.user.room;
                self.online
                    .get_mut(actor)
                    .unwrap()
                    .bot
                    .as_mut()
                    .unwrap()
                    .listening = enabled;
                for peer in self
                    .online
                    .values()
                    .filter(|p| room.is_some() && p.user.room == room && p.bot.is_none())
                {
                    self.notice(
                        &peer.user.id,
                        Notice::Listening {
                            bot: actor.into(),
                            enabled,
                        },
                    );
                    peer.invalidate();
                }
            }
            Request::Files(c) => {
                ensure!(
                    b.grant.has(FILES) && b.grant.allows(c) && self.readable(role, c),
                    "无权访问附件"
                );
                self.online.get_mut(actor).unwrap().reading = Some(c);
                self.file_revision += 1;
            }
            _ => anyhow::bail!("禁止设备管理授权"),
        }
        Ok(())
    }
    pub(super) fn notify_post(&self, m: &Message, kind: &str, mentions: &[String]) {
        if is_bot(&m.sender) {
            return;
        }
        for (owner, binding) in &self.bots.bindings {
            let Some(s) = self.online.get(&binding.id) else {
                continue;
            };
            let b = s.bot.as_ref().unwrap();
            if !b.subscriptions.contains(&m.channel)
                || !b.grant.allows(m.channel)
                || !self.readable(s.user.role, m.channel)
            {
                continue;
            }
            if kind == "message.edited" && !b.grant.has(FEED) {
                self.notice(
                    &s.user.id,
                    Notice::Recall {
                        channel: m.channel,
                        id: m.id,
                    },
                );
                continue;
            }
            let mentioned = mentions.contains(&s.user.id);
            if !mentioned && !b.grant.has(FEED) {
                continue;
            }
            if b.owner != *owner {
                continue;
            }
            let mut message = m.clone();
            if !b.grant.has(HISTORY) {
                message.reply = None;
                message.state = Default::default();
            }
            self.notice(
                &s.user.id,
                Notice::Post {
                    event: if mentioned { "message.mentioned" } else { kind }.into(),
                    message,
                },
            );
        }
    }
    pub(super) fn check_bot_command(&self, actor: &str, cmd: &Command) -> Result<bool> {
        use Command::*;
        let s = &self.online[actor];
        let b = s.bot.as_ref().context("设备未授权")?;
        let g = &b.grant;
        let target = |member: &str| {
            member != b.owner
                && !is_bot(member)
                && self
                    .online
                    .get(member)
                    .is_none_or(|s| s.user.room.is_none_or(|c| g.allows(c)))
        };
        let admin = g.has(ADMIN) && s.user.role >= Role::Admin;
        let mut review = false;
        let ok = match cmd {
            Bot { op } => matches!(
                **op,
                Request::CancelApproval { .. }
                    | Request::Listen(_)
                    | Request::Subscribe { .. }
                    | Request::Files(_)
                    | Request::Read { .. }
            ),
            ReportTelemetry { .. } | SetAudio { .. } | LeaveVoice => true,
            Join { channel } | JoinLocked { channel, .. } => g.has(VOICE) && g.allows(*channel),
            Say {
                channel, reply_to, ..
            }
            | Mention {
                channel, reply_to, ..
            } => {
                g.allows(*channel)
                    && self.readable(s.user.role, *channel)
                    && (g.has(WRITE)
                        || (g.has(REPLY)
                            && reply_to.is_some_and(|id| {
                                self.store.mentioned(id, actor).unwrap_or(false)
                            })))
            }
            SearchHistory { scope, channel, .. } => {
                g.has(HISTORY)
                    && g.allows(*channel)
                    && matches!(scope, SearchScope::Channel | SearchScope::Pins)
            }
            RecallMessage { channel, .. } => g.has(WRITE) && g.allows(*channel),
            ChangeMessage {
                channel, change, ..
            } => {
                g.allows(*channel)
                    && match change {
                        MessageChange::Pin(_) => {
                            review = true;
                            admin
                        }
                        MessageChange::React(_) => g.has(WRITE | HISTORY),
                        MessageChange::Edit(_) => g.has(WRITE),
                    }
            }
            Files { request } => {
                g.has(FILES)
                    && match request.as_ref() {
                        files::FileRequest::Publish(o) => {
                            g.has(WRITE)
                                && o.route == files::Route::Upload
                                && o.target
                                    .room()
                                    .is_some_and(|c| g.allows(c) && s.reading == Some(c))
                        }
                        files::FileRequest::List { inbox: false, .. }
                        | files::FileRequest::Accept {
                            route: files::Route::Download,
                            ..
                        } => s.reading.is_some_and(|r| g.allows(r)),
                        files::FileRequest::Inspect
                        | files::FileRequest::Cancel { .. }
                        | files::FileRequest::Report { .. } => true,
                        _ => false,
                    }
            }
            ListInvites { .. } | ListBans => admin,
            other => {
                review = true;
                admin
                    && match other {
                        SaveChannel {
                            channel,
                            parent,
                            password,
                            ..
                        } => {
                            password.is_none()
                                && channel.is_none_or(|c| g.allows(c))
                                && parent.is_none_or(|c| g.allows(c))
                        }
                        DeleteChannel {
                            channel,
                            recursive: false,
                        }
                        | OrderChannel { channel, .. } => g.allows(*channel),
                        Move { member, channel } => target(member) && g.allows(*channel),
                        Mute { member, .. }
                        | Kick { member, .. }
                        | Ban { member, .. }
                        | Unban { member }
                        | SetRole { member, .. } => target(member),
                        SetAnnouncement { .. } | CreateInvites { .. } | RevokeInvite { .. } => true,
                        _ => false,
                    }
            }
        };
        ensure!(ok, "Bot 操作未获授权");
        Ok(review)
    }
    pub(super) fn authorize_command(
        &mut self,
        actor: &str,
        request: Uuid,
        cmd: &Command,
    ) -> Result<bool> {
        if !is_bot(actor) {
            match cmd {
                Command::SetRole { member, .. }
                | Command::Mute { member, .. }
                | Command::Ban { member, .. }
                | Command::Move { member, .. }
                | Command::GrantVoice { member, .. } => {
                    ensure!(!is_bot(member), "Bot 权限由所属用户管理")
                }
                _ => (),
            }
            return Ok(true);
        }
        let review = self.check_bot_command(actor, cmd)?;
        let b = self.online[actor].bot.as_ref().unwrap();
        if !matches!(
            cmd,
            Command::ReportTelemetry { .. } | Command::SetAudio { .. } | Command::Bot { .. }
        ) && !matches!(cmd,Command::Files{request} if matches!(**request,files::FileRequest::Report{..}|files::FileRequest::Inspect))
        {
            let action = format!("{cmd:?}")
                .split([' ', '{'])
                .next()
                .unwrap_or("request")
                .to_owned();
            let obj = serde_json::to_value(cmd)?;
            let mut detail = format!("{} {} {request}", b.owner, b.key);
            for name in ["member", "channel", "message_id", "id", "parent"] {
                if let Some(v) = obj.get(name).filter(|x| !x.is_null()) {
                    detail.push_str(&format!(" {name}={v}"));
                }
            }
            self.store.note(actor, &format!("bot_{action}"), &detail)?;
        }
        if review {
            ensure!(self.online.contains_key(&b.owner), "需要本人在线确认");
            self.bots
                .approvals
                .retain(|_, p| p.when.elapsed() < Duration::from_secs(60));
            ensure!(
                !self.bots.approvals.values().any(|p| p.actor == actor),
                "已有待确认操作"
            );
            let id = Uuid::new_v4();
            let summary = serde_json::to_string(cmd)?;
            ensure!(summary.chars().count() <= 512, "参数过长，无法安全预览");
            let owner = b.owner.clone();
            self.bots.approvals.insert(
                id,
                Pending {
                    when: Instant::now(),
                    owner: owner.clone(),
                    actor: actor.into(),
                    voice: self.online[actor].user.voice_id,
                    revision: self.file_revision,
                    request,
                    op: cmd.clone(),
                },
            );
            self.notice(&owner, Notice::Approval { id, summary });
            return Ok(false);
        }
        Ok(true)
    }
}
