//! Controller runs inside the human workspace. Device sessions never borrow its identity.
use crate::i18n::tr;
use crate::{
    view::{
        Look, action, card, column, field_view, help_icon, help_label, info_box, labeled_field,
        row, secondary,
    },
    workspace::{FollowUp, Workspace, field},
};
use gpui_kit::{
    component::input::{Input, InputState},
    *,
};
use pigeon_bot::Config;
use pigeon_client::ProfileStore;
use pigeon_protocol::{
    Role,
    bot::{self, Binding, Device, Grant, Notice, Policy, Request},
};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Instant,
};
use uuid::Uuid;

struct Local {
    dir: PathBuf,
    key: String,
    config: Config,
    probe: String,
    task: Option<tokio::task::JoinHandle<()>>,
    error: Arc<Mutex<String>>,
}
impl Drop for Local {
    fn drop(&mut self) {
        if let Some(t) = self.task.take() {
            t.abort();
        }
    }
}
pub(crate) struct BotPanel {
    name: Entity<InputState>,
    code: Entity<InputState>,
    agent: Entity<InputState>,
    port: Entity<InputState>,
    policy: Option<Policy>,
    binding: Option<Binding>,
    online: bool,
    audit: Vec<String>,
    pub(crate) grant: Grant,
    pub(crate) tags: Vec<(i64, String, String)>,
    approvals: Vec<(Uuid, String, Instant)>,
    preview: Option<(Device, Option<String>)>,
    local: Option<Local>,
    status: String,
    confirm: Option<&'static str>,
    template: &'static str,
    pub(crate) listening: Vec<String>,
}
impl BotPanel {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        Self {
            name: field(window, cx, tr("保留当前名称，默认「助手」"), "", false),
            code: field(window, cx, tr("Linux 显示的八位配对码"), "", false),
            agent: field(window, cx, tr("每个 Agent 使用独立名称"), "Codex", false),
            port: field(window, cx, tr("本机端口，默认 32580"), "", false),
            policy: None,
            binding: None,
            online: false,
            audit: vec![],
            grant: Grant::default(),
            tags: vec![],
            approvals: vec![],
            preview: None,
            local: None,
            status: String::new(),
            confirm: None,
            template: "Codex",
            listening: vec![],
        }
    }
    pub(crate) fn clear(&mut self) {
        self.policy = None;
        self.binding = None;
        self.local = None;
        self.approvals.clear();
        self.preview = None;
        self.confirm = None;
        self.tags.clear();
        self.listening.clear();
        self.status.clear();
        self.grant = Grant::default();
    }
    fn local_binding(&self) -> bool {
        self.local
            .as_ref()
            .zip(self.binding.as_ref())
            .is_some_and(|(l, b)| l.key == b.device.fingerprint)
    }
    fn stop(&mut self) {
        if let Some(t) = self.local.as_mut().and_then(|l| l.task.take()) {
            t.abort();
        }
        self.status.clear();
    }
    fn active(&self) -> bool {
        self.local
            .as_ref()
            .and_then(|l| l.task.as_ref())
            .is_some_and(|t| !t.is_finished())
    }
    fn load_local(
        &mut self,
        profiles: PathBuf,
        addr: &str,
        pin: &str,
        me: &str,
    ) -> anyhow::Result<()> {
        let dir = profiles.join(format!(
            "desktop-{}",
            &pigeon_bot::digest(&format!("{me}|{pin}|{addr}"))[..20]
        ));
        pigeon_bot::prepare(&dir)?;
        let key = ProfileStore::open(dir.clone())?.identity()?.fingerprint();
        let config = if dir.join("bot.json").exists() {
            Config::load(&dir)?
        } else {
            Config {
                address: addr.into(),
                pin: pin.into(),
                label: tr("本机桌面").into(),
                port: 32580,
                agents: vec![],
                directory: None,
            }
        };
        anyhow::ensure!(
            config.pin == pin && config.address == addr,
            tr("设备配置与当前社区不匹配")
        );
        self.local = Some(Local {
            dir,
            config,
            key,
            probe: String::new(),
            task: None,
            error: Default::default(),
        });
        Ok(())
    }
}
fn toggle(on: bool) -> Look {
    if on { Look::Primary } else { Look::Outline }
}
fn cap_names(caps: u32) -> String {
    bot::CAPS
        .iter()
        .filter(|(f, _)| caps & f != 0)
        .map(|(_, n)| tr(n))
        .collect::<Vec<_>>()
        .join(" · ")
}
impl Workspace {
    pub(crate) fn remember_tag(&mut self, id: &str, label: &str) {
        if let Some(ch) = self
            .selected
            .filter(|_| bot::is_bot(id) && self.private_active.is_none())
        {
            self.bot.tags.retain(|(c, i, _)| *c != ch || i != id);
            self.bot.tags.push((ch, id.into(), format!("@{label}")));
        }
    }
    fn bot_request(&mut self, r: Request) {
        self.request(r.into(), Some(FollowUp::Generic));
    }
    pub(crate) fn refresh_bot(&mut self) {
        self.bot
            .approvals
            .retain(|(_, _, ts)| ts.elapsed().as_secs() < 60);
        if self.bot.local.is_none()
            && let Some(pin) = self.profile.pins.get(&self.profile.address)
            && let Err(e) = self.bot.load_local(
                self.store.bot_profiles(),
                &self.profile.address,
                pin,
                &self.identity.fingerprint(),
            )
        {
            self.inform(e.to_string());
        }
        if let Some(local) = &self.bot.local {
            let error = local.error.lock().unwrap().clone();
            self.bot.status = if !error.is_empty() {
                error
            } else if self.bot.active() {
                std::fs::read_to_string(local.dir.join("status")).unwrap_or_default()
            } else {
                String::new()
            };
        }
        self.bot_request(Request::Status);
    }
    fn start_bot(&mut self) {
        if !self.bot.local_binding() || self.bot.active() {
            return;
        }
        let local = self.bot.local.as_mut().unwrap();
        let dir = local.dir.clone();
        let error = local.error.clone();
        error.lock().unwrap().clear();
        let password = self.dial.password.clone();
        local.probe = Uuid::new_v4().to_string();
        let probe = pigeon_bot::digest(&local.probe);
        self.bot.status = tr("正在建立独立连接…").into();
        local.task = Some(self.runtime.spawn(async move {
            if let Err(e) = pigeon_bot::run_with_password(dir, None, password, Some(probe)).await {
                *error.lock().unwrap() = e.to_string();
            }
        }));
    }
    pub(crate) fn handle_bot(&mut self, n: Notice) {
        match n {
            Notice::Status {
                policy,
                binding,
                online,
                audit,
            } => {
                let old = self.bot.binding.as_ref().map(|b| &b.grant);
                if self.bot.policy.is_none() || old != binding.as_ref().map(|b| &b.grant) {
                    self.bot.grant =
                        binding
                            .as_ref()
                            .map(|b| b.grant.clone())
                            .unwrap_or_else(|| Grant {
                                name: tr("助手").into(),
                                channels: self.selected.into_iter().collect(),
                                capabilities: bot::CHAT,
                                ..Default::default()
                            });
                }
                self.bot.policy = Some(policy.clone());
                self.bot.binding = binding;
                self.bot.online = online;
                self.bot.audit = audit;
                if !self.bot.local_binding()
                    || self.bot.binding.as_ref().is_some_and(|b| b.paused)
                    || !policy.enabled
                {
                    self.bot.stop();
                } else if self.bot.confirm == Some("run") {
                    self.start_bot();
                }
                self.bot.confirm = None;
            }
            Notice::Preview(device) => {
                if let Some((d, Some(_))) = &mut self.bot.preview {
                    *d = device;
                }
            }
            Notice::Approval { id, summary } => {
                self.bot
                    .approvals
                    .retain(|(_, _, ts)| ts.elapsed().as_secs() < 60);
                self.bot.approvals.push((id, summary, Instant::now()));
                self.inform(
                    tr("Bot 请求管理操作，请在设置 → MCP 与机器人中审核（60 秒内有效）").into(),
                );
            }
            Notice::Listening { bot, enabled } => {
                self.bot.listening.retain(|id| *id != bot);
                if enabled {
                    self.bot.listening.push(bot);
                    self.inform(
                        tr("本频道有 Bot 请求接收语音。默认拒绝，可在机器人设置中单独允许。")
                            .into(),
                    );
                }
            }
            _ => {}
        }
    }
    fn review(&mut self, id: Uuid, approve: bool) {
        self.bot.approvals.retain(|(i, _, _)| *i != id);
        self.bot_request(Request::Review { id, approve });
    }
    fn test_local(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(l) = &self.bot.local else { return };
        if !self.bot.active() {
            self.inform(tr("请先启动本机机器人").into());
            return;
        }
        let task = self
            .runtime
            .spawn(pigeon_bot::probe(l.config.port, l.probe.clone()));
        let device = l.key.clone();
        cx.spawn_in(w, async move |weak, cx| {
            let result = match task.await {
                Ok(Ok(s)) => s,
                Ok(Err(e)) => e.to_string(),
                Err(e) => e.to_string(),
            };
            let _ = weak.update_in(cx, |ws, _, cx| {
                if ws.bot.local.as_ref().is_some_and(|l| l.key == device) {
                    ws.refresh_bot();
                    ws.inform(result);
                    cx.notify();
                }
            });
        })
        .detach();
    }
    fn change_agent(
        &mut self,
        remove: Option<String>,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        let local = self
            .bot
            .local
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!(tr("没有本机设备")))?;
        let mut config = Config::load(&local.dir)?;
        let notice = if let Some(name) = remove {
            config.agents.retain(|a| a.name != name);
            config.save(&local.dir)?;
            tr("本机凭据已撤销")
        } else {
            let name = self.bot.agent.read(cx).value();
            anyhow::ensure!(
                !self.bot.grant.channels.is_empty(),
                tr("请至少选择一个授权频道")
            );
            let key = config.issue(
                name.trim(),
                self.bot.grant.capabilities,
                self.bot.grant.channels.clone(),
                vec![],
            )?;
            config.save(&local.dir)?;
            cx.write_to_clipboard(ClipboardItem::new_string(key));
            tr("新凭据已复制，仅显示一次。请保存为 PIGEONCHAT_MCP_TOKEN 并清空剪贴板。")
        };
        local.config = config;
        self.inform(notice.into());
        Ok(())
    }
    fn draft_bot(&self, cx: &App) -> Grant {
        let mut g = self.bot.grant.clone();
        let value = self.bot.name.read(cx).value();
        if !value.trim().is_empty() {
            g.name = value.trim().into();
        }
        g
    }
    fn bind_bot(&mut self, cx: &App) -> anyhow::Result<()> {
        let grant = self.draft_bot(cx);
        let (device, code) = self
            .bot
            .preview
            .clone()
            .ok_or_else(|| anyhow::anyhow!(tr("请先核对设备")))?;
        if code.is_none() {
            let local = self.bot.local.as_mut().unwrap();
            let port = self.bot.port.read(cx).value();
            if !port.trim().is_empty() {
                local.config.port = port.trim().parse()?;
            }
            local.config.save(&local.dir)?;
            self.bot.confirm = Some("run");
        }
        self.bot.preview = None;
        self.bot_request(Request::Bind {
            device,
            code,
            grant,
            replace: self
                .bot
                .binding
                .as_ref()
                .map(|b| b.device.fingerprint.clone()),
        });
        Ok(())
    }
    pub(crate) fn bot_settings(&self, cx: &Context<Self>) -> Div {
        let mut page = column().gap_3();
        let Some(s) = &self.snapshot else {
            return page.child(secondary(tr("先连接一个社区，再设置机器人。")));
        };
        let role = s
            .members
            .iter()
            .find(|m| m.id == s.me)
            .map_or(Role::Guest, |m| m.role);
        let b = &self.bot;
        page = page.child(row().gap_2().child(s.server.clone()).child(action(
            "bot-refresh",
            tr("刷新状态"),
            Look::Outline,
            cx,
            |t, _, _| t.refresh_bot(),
        )));
        for (i, (id, summary, _)) in b.approvals.iter().cloned().enumerate() {
            page = page.child(
                card()
                    .child(info_box(tr("管理请求 · 60 秒内有效"), Some(summary), true))
                    .child(
                        row()
                            .gap_2()
                            .child(action(
                                ("deny-bot", i),
                                tr("拒绝"),
                                Look::Soft,
                                cx,
                                move |t, _, _| t.review(id, false),
                            ))
                            .child(action(
                                ("allow-bot", i),
                                tr("批准本次操作"),
                                Look::Danger,
                                cx,
                                move |t, _, _| t.review(id, true),
                            )),
                    ),
            );
        }
        for (i, m) in s
            .members
            .iter()
            .enumerate()
            .filter(|(_, m)| bot::is_bot(&m.id) && m.room.is_some() && m.room == s.room)
        {
            let id = m.id.clone();
            let other = id.clone();
            page=page.child(card().child(info_box(&format!("{} [BOT] · {}",m.name,if s.tools.as_ref().is_some_and(|t|t.bot_consent.contains(&m.id)){tr("已允许接收我的语音")}else{tr("我的语音未授权")}),Some(tr("默认不转发你的声音。允许后，语音可能会交给外部服务。离开频道后自动失效。").into()),true))
       .child(row().gap_2().child(action(("deny-audio",i),tr("撤回授权"),Look::Soft,cx,move|t,_,_|t.bot_request(Request::Consent{bot:id.clone(),enabled:false})))
        .child(action(("ok-audio",i),tr("允许接收我的语音"),Look::Outline,cx,move|t,_,_|t.bot_request(Request::Consent{bot:other.clone(),enabled:true})))));
        }
        let Some(policy) = &b.policy else {
            return page.child(secondary(tr("正在读取机器人权限…")));
        };
        if role == Role::Owner {
            let mut controls = row().gap_2().flex_wrap();
            for (i, label) in [tr("启用机器人"), tr("允许普通成员使用")]
                .into_iter()
                .enumerate()
            {
                let mut p = policy.clone();
                let on = if i == 0 { p.enabled } else { p.members };
                if i == 0 {
                    p.enabled = !on;
                    if !on && p.capabilities == 0 {
                        p.capabilities = bot::CHAT;
                    }
                } else {
                    p.members = !on;
                }
                controls = controls.child(action(
                    ("bot-policy", i),
                    label,
                    toggle(on),
                    cx,
                    move |t, _, _| t.bot_request(Request::Policy(p.clone())),
                ));
            }
            let mut caps = row().gap_2().flex_wrap();
            for (i, &(bit, label)) in bot::CAPS.iter().enumerate() {
                let mut p = policy.clone();
                p.capabilities ^= bit;
                caps = caps.child(action(
                    ("bot-limit", i),
                    tr(label),
                    toggle(policy.capabilities & bit != 0),
                    cx,
                    move |t, _, _| t.bot_request(Request::Policy(p.clone())),
                ));
            }
            page = page.child(
                card()
                    .gap_2()
                    .child(tr("社区机器人策略"))
                    .child(controls)
                    .child(secondary(tr(
                        "社区功能上限 · 点击立即生效，默认仅服主和管理员可用",
                    )))
                    .child(caps),
            );
        }
        if let Some(active) = &b.binding {
            let paused = active.paused;
            let mut buttons = row().gap_2().flex_wrap().child(action(
                "bot-pause",
                if paused { tr("恢复") } else { tr("暂停") },
                Look::Outline,
                cx,
                move |t, _, _| {
                    if paused {
                        t.bot.confirm = Some("run");
                    }
                    t.bot_request(Request::Pause(!paused));
                },
            ));
            if b.local_binding() && !paused {
                let running = b.active();
                buttons = buttons.child(action(
                    "bot-run",
                    if running {
                        tr("停止本机")
                    } else {
                        tr("启动本机")
                    },
                    Look::Soft,
                    cx,
                    move |t, _, _| if running { t.bot.stop() } else { t.start_bot() },
                ));
            }
            buttons = buttons.child(action(
                "bot-remove",
                if b.confirm == Some("unlink") {
                    tr("确认解除并下线")
                } else {
                    tr("解除绑定")
                },
                Look::Danger,
                cx,
                |t, _, _| {
                    if t.bot.confirm == Some("unlink") {
                        t.bot_request(Request::Unlink);
                    } else {
                        t.bot.confirm = Some("unlink");
                    }
                },
            ));
            let mut current = card()
                .gap_2()
                .child(format!(
                    "{} [BOT] · {} · {}",
                    active.grant.name,
                    active.device.label,
                    if paused {
                        tr("已暂停")
                    } else if b.online {
                        tr("在线")
                    } else {
                        tr("离线")
                    }
                ))
                .child(secondary(format!(
                    "设备 {} · {} 个频道",
                    &active.device.fingerprint[..12],
                    active.grant.channels.len()
                )))
                .child(secondary(cap_names(active.grant.capabilities)))
                .child(buttons);
            if b.local_binding() {
                current = current.child(secondary(b.status.clone()));
            } else {
                current = current.child(secondary(tr(
                    "在运行设备上使用 pigeonchat --mcp-config 创建或撤销 Agent 凭据。",
                )));
            }
            page = page.child(current);
        }
        if !policy.permits(role) {
            return page.child(secondary(tr(
                "社区未启用机器人，或你的角色不具备创建权限。",
            )));
        }
        let mut presets = row().flex_wrap().gap_2();
        for (i, (mask, title)) in [(bot::CHAT, tr("聊天助手")), (bot::HISTORY, tr("只读助手"))]
            .into_iter()
            .enumerate()
        {
            if policy.capabilities & mask != 0 {
                let preset = action(
                    ("bot-presets", i),
                    title,
                    toggle(b.grant.capabilities == mask),
                    cx,
                    move |t, _, _| t.bot.grant.capabilities = mask,
                );
                presets = if mask == bot::CHAT {
                    presets.child(row().gap_1p5().child(preset).child(help_icon(
                        "chat-assistant",
                        tr("聊天助手只接收明确提及它的新消息，可引用回复。"),
                    )))
                } else {
                    presets.child(preset)
                };
            }
        }
        let mut caps = row().flex_wrap().gap_2();
        for (i, &(bit, label)) in bot::CAPS.iter().enumerate() {
            if policy.capabilities & bit != 0 && (bit != bot::ADMIN || role >= Role::Admin)
                || b.grant.has(bit)
            {
                caps = caps.child(action(
                    ("bot-cap", i),
                    tr(label),
                    toggle(b.grant.has(bit)),
                    cx,
                    move |t, _, _| t.bot.grant.capabilities ^= bit,
                ));
            }
        }
        let mut channels = row().flex_wrap().gap_2();
        for (i, ch) in s
            .channels
            .iter()
            .filter(|c| !c.channel.category)
            .enumerate()
        {
            let id = ch.channel.id;
            let on = b.grant.allows(id);
            channels = channels.child(action(
                ("bot-channel", i),
                ch.channel.name.clone(),
                toggle(on),
                cx,
                move |t, _, _| {
                    if on {
                        t.bot.grant.channels.retain(|c| *c != id);
                    } else {
                        t.bot.grant.channels.push(id);
                    }
                },
            ));
        }
        let mut editor = card()
            .gap_3()
            .child(field_view(tr("机器人名称"), Input::new(&b.name)))
            .child(
                row()
                    .gap_2()
                    .child(action(
                        "bot-avatar",
                        if b.grant.avatar.is_some() {
                            tr("更换头像")
                        } else {
                            tr("选择头像")
                        },
                        Look::Outline,
                        cx,
                        |t, w, c| t.pick_image(true, w, c),
                    ))
                    .child(action(
                        "bot-clear-avatar",
                        tr("移除头像"),
                        Look::Ghost,
                        cx,
                        |t, _, _| t.bot.grant.avatar = None,
                    )),
            )
            .child(presets)
            .child(caps)
            .child(tr("可用频道"))
            .child(channels);
        if b.binding.is_some() {
            editor = editor.child(action(
                "bot-update",
                tr("确认保存资料和所选权限"),
                Look::Primary,
                cx,
                |t, _, c| t.bot_request(Request::Update(t.draft_bot(c))),
            ));
        }
        page = page.child(editor);
        let mut devices = card().gap_2().child(tr("选择运行设备"));
        if b.local.is_some() && !b.local_binding() {
            devices = devices
                .child(field_view(tr("本机 MCP 端口"), Input::new(&b.port)))
                .child(action(
                    "bind-local",
                    tr("在本机运行"),
                    Look::Soft,
                    cx,
                    |t, _, _| {
                        if let Some(l) = &t.bot.local {
                            t.bot.preview = Some((
                                Device {
                                    fingerprint: l.key.clone(),
                                    label: l.config.label.clone(),
                                },
                                None,
                            ));
                        }
                    },
                ));
        }
        if let Some(pin) = self.profile.pins.get(&self.profile.address) {
            let fingerprint = pin.clone();
            devices = devices
                .child(secondary(format!("社区证书 {pin}")))
                .child(action(
                    "copy-bot-cert",
                    tr("复制社区证书指纹"),
                    Look::Ghost,
                    cx,
                    move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(fingerprint.clone()))
                    },
                ));
        }
        devices = devices
            .child(labeled_field(
                help_label(
                    "bot-pair",
                    tr("添加 Linux 设备"),
                    tr("在 Linux 上执行 pigeonchat -nogui --pair，确认同一社区后输入配对码。"),
                ),
                Input::new(&b.code),
            ))
            .child(action(
                "bot-pair",
                tr("核对设备"),
                Look::Outline,
                cx,
                |t, _, c| {
                    let code = t.bot.code.read(c).value().replace([' ', '-'], "");
                    t.bot.preview = Some((
                        Device {
                            label: String::new(),
                            fingerprint: String::new(),
                        },
                        Some(code.clone()),
                    ));
                    t.bot_request(Request::Inspect { code });
                },
            ));
        if let Some((d, _)) = &b.preview
            && !d.fingerprint.is_empty()
        {
            devices = devices
                .child(info_box(
                    tr("请核对设备指纹，确认后旧设备将立即下线"),
                    Some(format!(
                        "{} · {} · {} 个频道 · {}",
                        d.label,
                        d.fingerprint,
                        b.grant.channels.len(),
                        cap_names(b.grant.capabilities)
                    )),
                    true,
                ))
                .child(
                    row()
                        .gap_2()
                        .child(action(
                            "bot-no",
                            tr("取消"),
                            Look::Outline,
                            cx,
                            |t, _, _| {
                                if let Some((_, Some(code))) = t.bot.preview.take() {
                                    t.bot_request(Request::Reject { code });
                                }
                            },
                        ))
                        .child(action(
                            "bot-yes",
                            tr("确认授权此设备"),
                            Look::Primary,
                            cx,
                            |t, _, c| {
                                if let Err(e) = t.bind_bot(c) {
                                    t.inform(e.to_string());
                                }
                            },
                        )),
                );
        }
        page = page.child(devices);
        if b.local_binding()
            && let Some(local) = &b.local
        {
            let mut templates = row().gap_2().flex_wrap();
            for (i, label) in ["Codex", "Claude Code", "通用"].into_iter().enumerate() {
                templates = templates.child(action(
                    ("bot-client", i),
                    tr(label),
                    toggle(label == b.template),
                    cx,
                    move |t, _, _| t.bot.template = label,
                ));
            }
            let template = local.config.template(b.template);
            let mut agents = card()
                .gap_2()
                .child(
                    row()
                        .gap_2()
                        .flex_wrap()
                        .child(tr("本机 MCP · 仅允许回环访问"))
                        .child(action(
                            "test-mcp",
                            tr("测试连接"),
                            Look::Outline,
                            cx,
                            |t, w, c| t.test_local(w, c),
                        )),
                )
                .child(templates)
                .child(secondary(template.clone()))
                .child(action(
                    "bot-copy",
                    tr("复制连接配置"),
                    Look::Outline,
                    cx,
                    move |_, _, c| {
                        c.write_to_clipboard(ClipboardItem::new_string(template.clone()))
                    },
                ))
                .child(field_view(tr("Agent 名称"), Input::new(&b.agent)))
                .child(secondary(tr(
                    "新凭据仅允许上方所选功能与频道。同名凭据将立即失效。",
                )))
                .child(action(
                    "bot-issue",
                    tr("生成并复制凭据"),
                    Look::Primary,
                    cx,
                    |t, _, c| {
                        if let Err(e) = t.change_agent(None, c) {
                            t.inform(e.to_string());
                        }
                    },
                ));
            for (i, a) in local.config.agents.iter().enumerate() {
                let name = a.name.clone();
                agents = agents.child(
                    row()
                        .gap_2()
                        .child(secondary(format!(
                            "{} · {}",
                            name,
                            cap_names(a.capabilities)
                        )))
                        .child(action(
                            ("bot-revoke", i),
                            tr("撤销"),
                            Look::Danger,
                            cx,
                            move |t, _, c| {
                                if let Err(e) = t.change_agent(Some(name.clone()), c) {
                                    t.inform(e.to_string());
                                }
                            },
                        )),
                );
            }
            page = page.child(agents);
        }
        let mut audit = card().gap_2().child(tr("最近操作"));
        for line in &b.audit {
            audit = audit.child(secondary(line.clone()));
        }
        page.child(audit)
    }
}
