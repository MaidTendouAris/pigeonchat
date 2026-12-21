mod r2;
mod server_settings;

use crate::{
    menus,
    settings::SettingsPage,
    view::{
        BLUE, BLUE_BG, CLOUD, GREEN, GREEN_BG, INK, LINE, Look, MUTED, RED, WASH, badge, card,
        column, empty_state, field_view, icon, lifetime_name, local_time, message_line, role_name,
        row, secondary, section_title,
    },
    workspace::{FollowUp, ProfileField, Workspace, set},
};
use gpui_kit::{
    assets::IconName,
    component::{
        Disableable, Sizable, WindowExt as _,
        button::{Button, ButtonVariants},
        input::{Input, InputEvent, InputState, Textarea, TextareaState},
        menu::{DropdownMenu, PopupMenuItem},
    },
    *,
};
use pigeon_protocol::{ChannelId, ChannelLifetime, Command, MemberId, Role, files::FileRequest};
use server_settings::{FileTab, ServerSection};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum SubWindowKey {
    Media,
    Member(MemberId),
    ServerSettings,
    Bans,
    ChannelInfo(ChannelId),
    ChannelEditor,
    Moderate { member: MemberId, ban: bool },
    Profile(ProfileField),
    Poke(MemberId),
    Unlock(ChannelId),
    Bulletin,
    VoiceList,
    Contacts,
    Search,
    Transfers,
}

impl SubWindowKey {
    pub(crate) fn is_server_scoped(&self) -> bool {
        !matches!(self, Self::Contacts)
    }

    pub(crate) fn size_slot(&self) -> &'static str {
        match self {
            Self::Media => "media",
            Self::Member(_) => "member",
            Self::ServerSettings => "server_settings",
            Self::Bans => "bans",
            Self::ChannelInfo(_) => "channel_info",
            Self::ChannelEditor => "channel_editor",
            Self::Moderate { .. } => "moderate",
            Self::Profile(_) => "profile",
            Self::Poke(_) => "poke",
            Self::Unlock(_) => "unlock",
            Self::Bulletin => "bulletin",
            Self::VoiceList => "voice_list",
            Self::Contacts => "contacts",
            Self::Search => "search",
            Self::Transfers => "transfers",
        }
    }
}

#[derive(Clone)]
pub enum SubWindowKind {
    Member(MemberId),
    ServerSettings,
    Bans,
    ChannelInfo(ChannelId),
    ChannelEditor,
    Moderate { member: MemberId, ban: bool },
    Profile(ProfileField),
    Poke(MemberId),
    Unlock(ChannelId),
    Bulletin,
    VoiceList,
    Contacts,
    Search,
    Transfers,
}

impl SubWindowKind {
    pub fn key(&self) -> SubWindowKey {
        match self {
            Self::Member(id) => SubWindowKey::Member(id.clone()),
            Self::ServerSettings => SubWindowKey::ServerSettings,
            Self::Bans => SubWindowKey::Bans,
            Self::ChannelInfo(id) => SubWindowKey::ChannelInfo(*id),
            Self::ChannelEditor => SubWindowKey::ChannelEditor,
            Self::Moderate { member, ban } => SubWindowKey::Moderate {
                member: member.clone(),
                ban: *ban,
            },
            Self::Profile(field) => SubWindowKey::Profile(*field),
            Self::Poke(id) => SubWindowKey::Poke(id.clone()),
            Self::Unlock(id) => SubWindowKey::Unlock(*id),
            Self::Bulletin => SubWindowKey::Bulletin,
            Self::VoiceList => SubWindowKey::VoiceList,
            Self::Contacts => SubWindowKey::Contacts,
            Self::Search => SubWindowKey::Search,
            Self::Transfers => SubWindowKey::Transfers,
        }
    }

    fn bounds(&self) -> (Size<Pixels>, Size<Pixels>) {
        match self {
            Self::ServerSettings => (size(px(900.), px(660.)), size(px(700.), px(500.))),
            Self::Transfers => (size(px(780.), px(620.)), size(px(560.), px(440.))),
            Self::ChannelEditor => (size(px(620.), px(660.)), size(px(480.), px(500.))),
            Self::Search => (size(px(640.), px(560.)), size(px(460.), px(400.))),
            Self::Contacts => (size(px(600.), px(520.)), size(px(440.), px(380.))),
            Self::Bulletin => (size(px(580.), px(480.)), size(px(440.), px(360.))),
            Self::Member(_) => (size(px(540.), px(600.)), size(px(420.), px(420.))),
            Self::ChannelInfo(_) | Self::VoiceList => {
                (size(px(560.), px(540.)), size(px(420.), px(400.)))
            }
            Self::Bans => (size(px(560.), px(480.)), size(px(420.), px(340.))),
            Self::Moderate { .. } => (size(px(500.), px(360.)), size(px(400.), px(280.))),
            Self::Profile(_) | Self::Poke(_) | Self::Unlock(_) => {
                (size(px(460.), px(270.)), size(px(380.), px(220.)))
            }
        }
    }

    fn title(&self, ws: &Workspace) -> String {
        let server = ws
            .snapshot
            .as_ref()
            .map(|s| s.server.as_str())
            .unwrap_or("PigeonChat");
        match self {
            Self::Member(id) => ws.member(id).map_or_else(
                || crate::i18n::tr("成员与连接信息").into(),
                |m| localized!("成员与连接信息 · {}", "Member Info · {}", m.name),
            ),
            Self::ServerSettings => {
                localized!("当前服务器设置 · {server}", "Server Settings · {server}")
            }
            Self::Bans => localized!("管理封禁 · {server}", "Manage Bans · {server}"),
            Self::ChannelInfo(id) => ws.channel(*id).map_or_else(
                || crate::i18n::tr("频道信息与权限").into(),
                |c| localized!("频道信息 · {}", "Channel Info · {}", c.channel.name),
            ),
            Self::ChannelEditor => {
                let form = &ws.channel_form;
                if form.category && form.id.is_some() {
                    crate::i18n::tr("编辑频道分组").into()
                } else if form.category {
                    crate::i18n::tr("新建频道分组").into()
                } else if form.id.is_some() {
                    crate::i18n::tr("编辑频道").into()
                } else {
                    crate::i18n::tr("新建频道").into()
                }
            }
            Self::Moderate { member, ban } => {
                let name = ws.member(member).map_or("", |m| m.name.as_str());
                if *ban {
                    localized!("封禁成员 · {name}", "Ban Member · {name}")
                } else {
                    localized!("踢出成员 · {name}", "Kick Member · {name}")
                }
            }
            Self::Profile(field) => match field {
                ProfileField::Nickname => crate::i18n::tr("更改昵称").into(),
                ProfileField::Description => crate::i18n::tr("修改简介").into(),
                ProfileField::Away => crate::i18n::tr("设置离开状态").into(),
            },
            Self::Poke(id) => ws.member(id).map_or_else(
                || crate::i18n::tr("戳一戳").into(),
                |m| localized!("戳一戳 · {}", "Poke · {}", m.name),
            ),
            Self::Unlock(id) => ws.channel(*id).map_or_else(
                || crate::i18n::tr("加入密码频道").into(),
                |c| localized!("加入密码频道 · {}", "Unlock · {}", c.channel.name),
            ),
            Self::Bulletin => localized!("服务器公告 · {server}", "Bulletin · {server}"),
            Self::VoiceList => localized!("定向喊话 · {server}", "Whisper · {server}"),
            Self::Contacts => crate::i18n::tr("本机联系人").into(),
            Self::Search => crate::i18n::tr("搜索频道记录").into(),
            Self::Transfers => crate::i18n::tr("文件与传输").into(),
        }
    }
}

#[derive(Default)]
pub(super) struct SubWindowInputs {
    member_volume: Option<Entity<menus::MemberVolume>>,
    pub(super) owner: Option<Entity<InputState>>,
    pub(super) new_server_password: Option<Entity<InputState>>,
    pub(super) file_value: Option<Entity<InputState>>,
    pub(super) file_subject: Option<Entity<InputState>>,
    pub(super) channel_name: Option<Entity<InputState>>,
    pub(super) topic: Option<Entity<InputState>>,
    pub(super) capacity: Option<Entity<InputState>>,
    pub(super) channel_password: Option<Entity<InputState>>,
    pub(super) channel_description: Option<Entity<TextareaState>>,
    pub(super) reason: Option<Entity<InputState>>,
    pub(super) member_profile: Option<Entity<InputState>>,
    pub(super) poke: Option<Entity<InputState>>,
    pub(super) unlock: Option<Entity<InputState>>,
    pub(super) announcement: Option<Entity<TextareaState>>,
    pub(super) search: Option<Entity<InputState>>,
    pub(super) file_filter: Option<Entity<InputState>>,
    pub(super) file_author: Option<Entity<InputState>>,
    pub(super) file_caption: Option<Entity<InputState>>,
}

pub struct SubWindow {
    scrolling: crate::scrolling::Scrolling,
    pub(super) workspace: Entity<Workspace>,
    pub(super) main_window: AnyWindowHandle,
    kind: SubWindowKind,
    focus: FocusHandle,
    pub(super) server_section: ServerSection,
    pub(super) file_tab: FileTab,
    r2: Option<r2::Form>,
    pub(super) inputs: SubWindowInputs,
    synced_channel_rev: usize,
    synced_profile_rev: usize,
    synced_bulletin_rev: usize,
}

fn sub_input(
    window: &mut Window,
    cx: &mut Context<SubWindow>,
    placeholder: &str,
    value: &str,
    masked: bool,
) -> Entity<InputState> {
    cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(placeholder.to_owned())
            .default_value(value.to_owned())
            .masked(masked)
    })
}

fn announcement_validation(raw: &str) -> (usize, Option<String>) {
    use pigeon_protocol::MAX_ANNOUNCEMENT;
    let text = raw.trim();
    let count = text.chars().count();
    let error = if count > MAX_ANNOUNCEMENT {
        Some(localized!(
            "文本长度须为 0–{MAX_ANNOUNCEMENT} 字",
            "Use up to {MAX_ANNOUNCEMENT} characters"
        ))
    } else if text
        .chars()
        .any(|c| c.is_control() && c != '\n' && c != '\t')
    {
        Some(crate::i18n::tr("文本包含无效字符").into())
    } else {
        None
    };
    (count, error)
}

fn sub_textarea(
    window: &mut Window,
    cx: &mut Context<SubWindow>,
    placeholder: &str,
    value: &str,
    rows: usize,
) -> Entity<TextareaState> {
    cx.new(|cx| {
        TextareaState::new(window, cx)
            .placeholder(placeholder.to_owned())
            .default_value(value.to_owned())
            .rows(rows)
            .auto_grow(rows, rows + 6)
    })
}

impl SubWindow {
    fn new(
        workspace: Entity<Workspace>,
        main_window: AnyWindowHandle,
        kind: SubWindowKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&workspace, |_, _, cx| cx.notify()).detach();
        let slot = kind.key().size_slot();
        let (default_size, min_size) = kind.bounds();
        let ws_bounds = workspace.clone();
        cx.observe_window_bounds(window, move |_, window, cx| {
            ws_bounds.update(cx, |ws, _| {
                ws.capture_subwindow_bounds(slot, default_size, min_size, window);
            });
        })
        .detach();
        let ws_close = workspace.downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            let _ = ws_close.update(cx, |ws, _| {
                ws.capture_subwindow_bounds(slot, default_size, min_size, window);
                ws.flush_window_bounds();
            });
            true
        });
        let ws_release = workspace.downgrade();
        cx.on_release(move |_, cx| {
            let _ = ws_release.update(cx, |ws, _| {
                ws.flush_window_bounds();
            });
        })
        .detach();
        let focus = cx.focus_handle();
        let (synced_channel_rev, synced_profile_rev, synced_bulletin_rev) = {
            let ws = workspace.read(cx);
            (
                ws.channel_editor_rev,
                ws.profile_editor_rev,
                ws.bulletin_rev,
            )
        };

        let mut inputs = SubWindowInputs::default();
        match &kind {
            SubWindowKind::Member(id) => {
                inputs.member_volume = Some(menus::MemberVolume::new(&workspace, id, cx));
            }
            SubWindowKind::ServerSettings => {
                let owner = sub_input(
                    window,
                    cx,
                    crate::i18n::tr("粘贴服务端生成的服主令牌"),
                    "",
                    true,
                );
                let pw = sub_input(window, cx, crate::i18n::tr("输入新服务器密码"), "", true);
                let file_value = sub_input(window, cx, crate::i18n::tr("输入正整数"), "", false);
                let file_subject = sub_input(
                    window,
                    cx,
                    crate::i18n::tr("身份指纹、#频道 ID 或角色名，留空代表全服"),
                    "",
                    false,
                );
                cx.subscribe_in(&owner, window, |this, input, event, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        let token = input.read(cx).value().to_string();
                        let ok = this.workspace.update(cx, |ws, cx| {
                            let ok = ws.claim_owner_token(token);
                            cx.notify();
                            ok
                        });
                        if ok {
                            set(input, "", window, cx);
                        }
                    }
                })
                .detach();
                cx.subscribe_in(&pw, window, |this, input, event, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        let val = input.read(cx).value().to_string();
                        let ok = this.workspace.update(cx, |ws, cx| {
                            let ok = ws.save_server_password_value(false, val);
                            cx.notify();
                            ok
                        });
                        if ok {
                            set(input, "", window, cx);
                        }
                    }
                })
                .detach();
                cx.subscribe_in(&file_value, window, |this, input, event, _, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        let raw = input.read(cx).value().trim().to_owned();
                        this.update_ws(cx, |ws, _| {
                            let Some(key) = ws.files.limit else { return };
                            if let Ok(n) = raw.parse::<u32>() {
                                server_settings::set_policy_key(ws, key, n.into());
                                ws.files.limit = None;
                            } else {
                                ws.form_error(crate::i18n::tr("请输入正整数").into());
                            }
                        });
                    }
                })
                .detach();
                inputs.owner = Some(owner);
                inputs.new_server_password = Some(pw);
                inputs.file_value = Some(file_value);
                inputs.file_subject = Some(file_subject);
            }
            SubWindowKind::ChannelEditor => {
                let (name, topic, desc, cap) = {
                    let ws = workspace.read(cx);
                    let room = ws.channel_form.id.and_then(|id| ws.channel(id));
                    (
                        room.map_or("", |r| r.channel.name.as_str()).to_owned(),
                        room.map_or("", |r| r.channel.topic.as_str()).to_owned(),
                        room.map_or("", |r| r.channel.description.as_str())
                            .to_owned(),
                        room.map_or(0, |r| r.channel.capacity).to_string(),
                    )
                };
                inputs.channel_name = Some(sub_input(
                    window,
                    cx,
                    crate::i18n::tr("输入频道名称"),
                    &name,
                    false,
                ));
                inputs.topic = Some(sub_input(
                    window,
                    cx,
                    crate::i18n::tr("可选频道话题"),
                    &topic,
                    false,
                ));
                inputs.capacity = Some(sub_input(
                    window,
                    cx,
                    crate::i18n::tr("0 表示不限"),
                    &cap,
                    false,
                ));
                inputs.channel_password = Some(sub_input(
                    window,
                    cx,
                    crate::i18n::tr("留空则保持不变"),
                    "",
                    true,
                ));
                inputs.channel_description = Some(sub_textarea(
                    window,
                    cx,
                    crate::i18n::tr("可选频道简介"),
                    &desc,
                    3,
                ));
            }
            SubWindowKind::Moderate { .. } => {
                inputs.reason = Some(sub_input(
                    window,
                    cx,
                    crate::i18n::tr("填写原因（可选）"),
                    "",
                    false,
                ));
            }
            SubWindowKind::Profile(field) => {
                let current = workspace
                    .read(cx)
                    .me()
                    .map_or_else(String::new, |me| match field {
                        ProfileField::Nickname => me.name.clone(),
                        ProfileField::Description => me.description.clone(),
                        ProfileField::Away => me.away.clone().unwrap_or_default(),
                    });
                let field = *field;
                let input = sub_input(window, cx, "", &current, false);
                input.read(cx).focus_handle(cx).focus(window, cx);
                cx.subscribe_in(&input, window, move |this, input, event, _, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        let val = input.read(cx).value().to_string();
                        this.update_ws(cx, |ws, _| ws.save_profile_value(field, val));
                    }
                })
                .detach();
                inputs.member_profile = Some(input);
            }
            SubWindowKind::Poke(member) => {
                let target = member.clone();
                let input = sub_input(window, cx, crate::i18n::tr("输入戳一戳留言"), "", false);
                input.read(cx).focus_handle(cx).focus(window, cx);
                cx.subscribe_in(&input, window, move |this, input, event, _, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        let text = input.read(cx).value().to_string();
                        this.update_ws(cx, |ws, _| ws.send_poke_value(&target, text));
                    }
                })
                .detach();
                inputs.poke = Some(input);
            }
            SubWindowKind::Unlock(channel_id) => {
                let room = *channel_id;
                let input = sub_input(window, cx, crate::i18n::tr("输入频道密码"), "", true);
                input.read(cx).focus_handle(cx).focus(window, cx);
                cx.subscribe_in(&input, window, move |this, input, event, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        let pw = input.read(cx).value().to_string();
                        let ok = this.workspace.update(cx, |ws, cx| {
                            let ok = ws.unlock_channel_value(room, pw);
                            cx.notify();
                            ok
                        });
                        if ok {
                            set(input, "", window, cx);
                        }
                    }
                })
                .detach();
                inputs.unlock = Some(input);
            }
            SubWindowKind::Bulletin => {
                let text = workspace
                    .read(cx)
                    .tools()
                    .map_or("", |t| t.announcement.as_str())
                    .to_owned();
                let input = cx.new(|cx| {
                    TextareaState::new(window, cx)
                        .placeholder(crate::i18n::tr("输入服务器公告，清空并发布即可撤下"))
                        .default_value(text)
                        .rows(4)
                });
                cx.subscribe(&input, |_, _, event, cx| {
                    if matches!(event, InputEvent::Change) {
                        cx.notify();
                    }
                })
                .detach();
                inputs.announcement = Some(input);
            }
            SubWindowKind::Search => {
                let query = workspace.read(cx).search.query.clone();
                let input = sub_input(
                    window,
                    cx,
                    crate::i18n::tr("输入关键词并回车搜索"),
                    &query,
                    false,
                );
                input.read(cx).focus_handle(cx).focus(window, cx);
                cx.subscribe_in(&input, window, |this, input, event, _, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        let q = input.read(cx).value().to_string();
                        this.update_ws(cx, |ws, _| ws.search_history_query(false, q));
                    }
                })
                .detach();
                inputs.search = Some(input);
            }
            SubWindowKind::Transfers => {
                inputs.file_filter = Some(sub_input(
                    window,
                    cx,
                    crate::i18n::tr("按文件名筛选"),
                    "",
                    false,
                ));
                inputs.file_author = Some(sub_input(
                    window,
                    cx,
                    crate::i18n::tr("按发送者筛选"),
                    "",
                    false,
                ));
                inputs.file_caption = Some(sub_input(
                    window,
                    cx,
                    crate::i18n::tr("可选说明"),
                    "",
                    false,
                ));
            }
            _ => {}
        }

        if matches!(
            kind,
            SubWindowKind::ServerSettings
                | SubWindowKind::Member(_)
                | SubWindowKind::Bans
                | SubWindowKind::ChannelInfo(_)
                | SubWindowKind::VoiceList
                | SubWindowKind::Contacts
                | SubWindowKind::Transfers
        ) {
            focus.focus(window, cx);
        }

        let file_tab = if workspace.read(cx).tools().is_some_and(|t| t.channel_media) {
            FileTab::Channels
        } else {
            FileTab::default()
        };
        Self {
            scrolling: Default::default(),
            workspace,
            main_window,
            kind,
            focus,
            server_section: ServerSection::default(),
            file_tab,
            r2: None,
            inputs,
            synced_channel_rev,
            synced_profile_rev,
            synced_bulletin_rev,
        }
    }

    pub(super) fn update_ws(
        &self,
        cx: &mut App,
        f: impl FnOnce(&mut Workspace, &mut Context<Workspace>),
    ) {
        self.workspace.update(cx, |ws, cx| {
            f(ws, cx);
            cx.notify();
        });
    }

    pub(super) fn focus_main(&self, cx: &mut App) {
        let _ = self.main_window.update(cx, |_, window, _| {
            window.activate_window();
        });
    }

    fn sync_revisions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.file_tab == FileTab::R2 {
            self.sync_r2(window, cx);
        } else {
            self.r2 = None;
        }
        let ws = self.workspace.read(cx);
        match &self.kind {
            SubWindowKind::ChannelEditor if ws.channel_editor_rev != self.synced_channel_rev => {
                self.synced_channel_rev = ws.channel_editor_rev;
                let form = &ws.channel_form;
                let room = form.id.and_then(|id| ws.channel(id));
                let name = room.map_or("", |r| r.channel.name.as_str()).to_owned();
                let topic = room.map_or("", |r| r.channel.topic.as_str()).to_owned();
                let desc = room
                    .map_or("", |r| r.channel.description.as_str())
                    .to_owned();
                let cap = room.map_or(0, |r| r.channel.capacity).to_string();
                let title = self.kind.title(ws);
                window.set_window_title(&title);
                if let Some(i) = &self.inputs.channel_name {
                    set(i, &name, window, cx);
                }
                if let Some(i) = &self.inputs.topic {
                    set(i, &topic, window, cx);
                }
                if let Some(i) = &self.inputs.capacity {
                    set(i, &cap, window, cx);
                }
                if let Some(i) = &self.inputs.channel_password {
                    set(i, "", window, cx);
                }
                if let Some(i) = &self.inputs.channel_description {
                    i.update(cx, |ta, cx| ta.set_value(desc, window, cx));
                }
            }
            SubWindowKind::Profile(field) if ws.profile_editor_rev != self.synced_profile_rev => {
                self.synced_profile_rev = ws.profile_editor_rev;
                let current = ws.me().map_or_else(String::new, |me| match field {
                    ProfileField::Nickname => me.name.clone(),
                    ProfileField::Description => me.description.clone(),
                    ProfileField::Away => me.away.clone().unwrap_or_default(),
                });
                if let Some(i) = &self.inputs.member_profile {
                    set(i, &current, window, cx);
                }
            }
            SubWindowKind::Bulletin if ws.bulletin_rev != self.synced_bulletin_rev => {
                self.synced_bulletin_rev = ws.bulletin_rev;
                let text = ws
                    .tools()
                    .map_or("", |t| t.announcement.as_str())
                    .to_owned();
                if let Some(i) = &self.inputs.announcement {
                    i.update(cx, |ta, cx| ta.set_value(text, window, cx));
                }
            }
            _ => {}
        }
    }

    fn notice_bar(&self, cx: &Context<Self>) -> Option<Div> {
        let notice = self.workspace.read(cx).notice.clone()?;
        Some(
            row()
                .flex_shrink_0()
                .px_4()
                .py_2()
                .gap_2()
                .bg(rgb(BLUE_BG))
                .border_b_1()
                .border_color(rgb(LINE))
                .child(icon(IconName::Info, BLUE, 14.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(13.))
                        .text_color(rgb(INK))
                        .child(crate::i18n::system(&notice)),
                )
                .child(
                    win_action(
                        "dismiss-subwindow-notice",
                        crate::i18n::tr("知道了"),
                        Look::Ghost,
                        cx,
                        |this, _, cx| this.update_ws(cx, |ws, _| ws.notice = None),
                    )
                    .small(),
                ),
        )
    }

    fn render_member(&self, id: &str, cx: &Context<Self>) -> Stateful<Div> {
        let ws = self.workspace.read(cx);
        let Some(member) = ws.member(id) else {
            return self.sub_scroll("member-away", cx).child(empty_state(
                IconName::UserRound,
                crate::i18n::tr("成员已离线"),
                crate::i18n::tr("该成员当前不在线或已不可见"),
            ));
        };
        let mine = ws.me().is_some_and(|me| me.id == member.id);
        let room = member.room.map_or_else(
            || crate::i18n::tr("在线（未加入语音）").to_owned(),
            |room_id| menus::channel_path(ws, room_id),
        );
        let direct = id.to_owned();
        let poke = id.to_owned();
        let muted = ws.locally_muted(id);
        let mute_id = id.to_owned();
        let favorite_id = id.to_owned();
        let member_id_for_copy = member.id.clone();

        let summary = card()
            .gap_3()
            .child(
                row()
                    .gap_3()
                    .child(ws.avatars.member(member, 44.))
                    .child(
                        column()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(18.))
                                    .font_weight(FontWeight::BOLD)
                                    .child(member.name.clone()),
                            )
                            .child(
                                secondary(format!("{} · {room}", role_name(member.role)))
                                    .truncate(),
                            ),
                    )
                    .child(menus::member_button_for(
                        self.workspace.downgrade(),
                        member.id.clone(),
                    )),
            )
            .children(
                (!member.description.is_empty())
                    .then(|| div().text_color(rgb(INK)).child(member.description.clone())),
            )
            .children(member.away.as_ref().map(|reason| {
                prop_row(
                    crate::i18n::tr("状态"),
                    if reason.is_empty() {
                        crate::i18n::tr("已离开").into()
                    } else {
                        localized!("已离开 · {reason}", "Away · {reason}")
                    },
                )
            }))
            .child(
                row()
                    .gap_2()
                    .flex_wrap()
                    .children(
                        member
                            .server_muted
                            .then(|| badge(crate::i18n::tr("服务端禁麦"), RED, 0xffedf0)),
                    )
                    .children(
                        member
                            .mic_muted
                            .then(|| badge(crate::i18n::tr("麦克风已关闭"), MUTED, CLOUD)),
                    )
                    .children(
                        member
                            .deafened
                            .then(|| badge(crate::i18n::tr("耳机已静音"), MUTED, CLOUD)),
                    )
                    .children(
                        member
                            .voice_granted
                            .then(|| badge(crate::i18n::tr("临时发言权限"), GREEN, GREEN_BG)),
                    )
                    .children(
                        ws.tools()
                            .filter(|t| t.priority.contains(&member.voice_id))
                            .map(|_| badge(crate::i18n::tr("优先发言"), BLUE, BLUE_BG)),
                    )
                    .children(
                        ws.tools()
                            .filter(|t| t.commanders.contains(&member.voice_id))
                            .map(|_| badge(crate::i18n::tr("频道指挥官"), GREEN, GREEN_BG)),
                    )
                    .children(muted.then(|| badge(crate::i18n::tr("本机静音"), MUTED, CLOUD))),
            )
            .children((!mine).then(|| {
                row()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        win_action(
                            "direct-from-details",
                            crate::i18n::tr("发起私聊"),
                            Look::Primary,
                            cx,
                            move |this, _, cx| {
                                let target = direct.clone();
                                let main = this.main_window;
                                let ws = this.workspace.clone();
                                let _ = main.update(cx, |_, window, cx| {
                                    ws.update(cx, |ws, cx| {
                                        ws.open_direct(target, window, cx);
                                        cx.notify();
                                    });
                                    window.activate_window();
                                });
                            },
                        )
                        .icon(IconName::MessagesSquare)
                        .small(),
                    )
                    .children(ws.activity_supported().then(|| {
                        win_action(
                            "poke-from-details",
                            crate::i18n::tr("戳一戳"),
                            Look::Outline,
                            cx,
                            move |this, _, cx| {
                                let target = poke.clone();
                                this.update_ws(cx, |ws, cx| ws.open_poke_window(target, cx));
                            },
                        )
                        .icon(IconName::Bell)
                        .small()
                    }))
                    .child(
                        win_action(
                            "favorite-member",
                            if ws.contact(id).is_some_and(|c| c.favorite) {
                                crate::i18n::tr("取消收藏")
                            } else {
                                crate::i18n::tr("收藏联系人")
                            },
                            Look::Outline,
                            cx,
                            move |this, _, cx| {
                                let target = favorite_id.clone();
                                this.update_ws(cx, |ws, _| ws.toggle_favorite(&target));
                            },
                        )
                        .icon(IconName::Star)
                        .small(),
                    )
                    .child(
                        win_action(
                            "local-mute-from-details",
                            if muted {
                                crate::i18n::tr("恢复本机声音")
                            } else {
                                crate::i18n::tr("仅在本机静音")
                            },
                            Look::Outline,
                            cx,
                            move |this, _, cx| {
                                let target = mute_id.clone();
                                this.update_ws(cx, |ws, _| ws.toggle_member_mute(&target));
                            },
                        )
                        .small(),
                    )
            }));

        let info = card()
            .gap_2()
            .child(section_title(
                IconName::Info,
                crate::i18n::tr("客户端连接信息"),
            ))
            .child(prop_row(crate::i18n::tr("所在语音"), room))
            .child(prop_row(
                crate::i18n::tr("服务器角色"),
                role_name(member.role).into(),
            ))
            .children(mine.then(|| {
                row()
                    .gap_2()
                    .justify_between()
                    .child(secondary(
                        ws.network
                            .map_or(crate::i18n::tr("往返延迟 · —").into(), |net| {
                                localized!("往返延迟 · {} ms", "Round trip · {} ms", net.rtt_ms)
                            }),
                    ))
                    .child(
                        win_action(
                            "member-diagnostics",
                            crate::i18n::tr("通话诊断"),
                            Look::Ghost,
                            cx,
                            |this, _, cx| {
                                this.update_ws(cx, |ws, _| {
                                    ws.open_settings(SettingsPage::Diagnostics)
                                });
                                this.focus_main(cx);
                            },
                        )
                        .small(),
                    )
            }))
            .child(
                row()
                    .gap_2()
                    .px_2p5()
                    .py_2()
                    .rounded_md()
                    .bg(rgb(WASH))
                    .border_1()
                    .border_color(rgb(LINE))
                    .child(
                        column()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(secondary(crate::i18n::tr("身份指纹")))
                            .child(
                                div()
                                    .font_family("Consolas")
                                    .text_size(px(12.))
                                    .truncate()
                                    .child(member.id.clone()),
                            ),
                    )
                    .child(
                        win_action(
                            "copy-member-fp",
                            crate::i18n::tr("复制"),
                            Look::Ghost,
                            cx,
                            move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    member_id_for_copy.clone(),
                                ));
                            },
                        )
                        .small(),
                    ),
            );

        let mut panel = self
            .sub_scroll("member-details", cx)
            .child(summary)
            .child(info);
        if !mine {
            panel = panel.child(card().child(self.inputs.member_volume.as_ref().unwrap().clone()));
        }
        panel
    }

    fn render_bans(&self, cx: &Context<Self>) -> Stateful<Div> {
        let ws = self.workspace.read(cx);
        let admin = ws.admin();
        self.sub_scroll("bans", cx)
            .child(
                row()
                    .justify_between()
                    .gap_2()
                    .child(section_title(
                        IconName::Shield,
                        crate::i18n::tr("服务器封禁列表"),
                    ))
                    .child(
                        win_action(
                            "refresh-bans",
                            crate::i18n::tr("刷新"),
                            Look::Outline,
                            cx,
                            |this, _, cx| {
                                this.update_ws(cx, |ws, _| {
                                    ws.request(Command::ListBans, Some(FollowUp::Quiet));
                                });
                            },
                        )
                        .icon(IconName::RefreshCw)
                        .small()
                        .disabled(!admin),
                    ),
            )
            .children(ws.bans.is_empty().then(|| {
                card().child(empty_state(
                    IconName::Shield,
                    crate::i18n::tr("没有封禁记录"),
                    crate::i18n::tr("封禁的身份会显示在这里"),
                ))
            }))
            .children(ws.bans.iter().enumerate().map(|(index, ban)| {
                let target = ban.id.clone();
                card().child(
                    row()
                        .gap_3()
                        .justify_between()
                        .child(
                            column()
                                .gap_1()
                                .min_w_0()
                                .flex_1()
                                .child(div().font_weight(FontWeight::BOLD).child(ban.name.clone()))
                                .child(secondary(if ban.reason.is_empty() {
                                    crate::i18n::tr("未填写原因").into()
                                } else {
                                    ban.reason.clone()
                                }))
                                .child(
                                    secondary(ban.id.clone()).font_family("Consolas").truncate(),
                                ),
                        )
                        .child(
                            win_action(
                                ("unban", index),
                                crate::i18n::tr("解除封禁"),
                                Look::Outline,
                                cx,
                                move |this, _, cx| {
                                    let target = target.clone();
                                    this.update_ws(cx, |ws, _| {
                                        ws.request(
                                            Command::Unban { member: target },
                                            Some(FollowUp::Generic),
                                        );
                                    });
                                },
                            )
                            .disabled(!admin),
                        ),
                )
            }))
    }

    fn render_channel_info(&self, id: ChannelId, cx: &Context<Self>) -> Stateful<Div> {
        let ws = self.workspace.read(cx);
        let Some(view) = ws.channel(id) else {
            return self
                .sub_scroll("channel-unavailable", cx)
                .child(empty_state(
                    IconName::Hash,
                    crate::i18n::tr("频道不可用"),
                    crate::i18n::tr("该频道已被删除或无权查看"),
                ));
        };
        let room = &view.channel;
        let subscribed = ws.shows_channel_members(room.id);
        let displayed: Vec<_> = ws
            .snapshot
            .iter()
            .flat_map(|s| &s.members)
            .filter(|m| subscribed && m.room == Some(room.id))
            .collect();
        let path = menus::channel_path(ws, room.id);
        let mute = ws.current_room() == Some(room.id) && ws.me().is_some_and(|m| m.server_muted);
        let perm = |label: &'static str, allowed: bool| {
            let state = if allowed {
                crate::i18n::tr("允许")
            } else {
                crate::i18n::tr("受限")
            };
            badge(
                format!("{label} · {state}"),
                if allowed { GREEN } else { MUTED },
                if allowed { GREEN_BG } else { CLOUD },
            )
        };
        let summary = card()
            .gap_2()
            .child(section_title(IconName::Hash, crate::i18n::tr("频道概览")))
            .child(prop_row(crate::i18n::tr("频道路径"), path))
            .child(prop_row(crate::i18n::tr("频道 ID"), room.id.to_string()))
            .children((!room.category && !room.text_only).then(|| {
                prop_row(
                    crate::i18n::tr("语音码率"),
                    format!(
                        "{} kbps",
                        room.voice_kbps
                            .unwrap_or(pigeon_protocol::DEFAULT_VOICE_KBPS)
                    ),
                )
            }))
            .child(prop_row(
                crate::i18n::tr("形态"),
                if room.category {
                    crate::i18n::tr("频道分组").into()
                } else if room.text_only {
                    crate::i18n::tr("文字频道").into()
                } else {
                    crate::i18n::tr("语音频道").into()
                },
            ))
            .children(ws.locked(room.id).then(|| {
                prop_row(
                    crate::i18n::tr("加入条件"),
                    crate::i18n::tr("需要频道密码").into(),
                )
            }))
            .child(prop_row(
                crate::i18n::tr("话题"),
                if room.topic.is_empty() {
                    "—".into()
                } else {
                    room.topic.clone()
                },
            ))
            .child(prop_row(
                crate::i18n::tr("人数上限"),
                if room.capacity == 0 {
                    crate::i18n::tr("不限").into()
                } else {
                    room.capacity.to_string()
                },
            ))
            .children(ws.activity_supported().then(|| {
                prop_row(
                    crate::i18n::tr("保留类型"),
                    lifetime_name(room.lifetime).into(),
                )
            }))
            .children(
                (!room.description.is_empty())
                    .then(|| prop_row(crate::i18n::tr("频道简介"), room.description.clone())),
            );
        let permissions = card()
            .gap_2()
            .child(section_title(
                IconName::Shield,
                crate::i18n::tr("我的频道权限"),
            ))
            .child(
                row()
                    .gap_2()
                    .flex_wrap()
                    .child(perm(crate::i18n::tr("查看"), true))
                    .child(perm(crate::i18n::tr("加入"), view.can_join))
                    .child(perm(crate::i18n::tr("发言"), view.can_speak && !mute))
                    .child(perm(crate::i18n::tr("发送消息"), view.can_chat)),
            );
        let occupants = card()
            .gap_2()
            .child(section_title(
                IconName::UsersRound,
                crate::i18n::tr("频道成员"),
            ))
            .children((!subscribed).then(|| {
                secondary(crate::i18n::tr(
                    "该频道已取消订阅，可在频道操作菜单中重新订阅。",
                ))
            }))
            .children(
                (subscribed && displayed.is_empty())
                    .then(|| secondary(crate::i18n::tr("频道当前无人"))),
            )
            .children(displayed.into_iter().map(|member| {
                let target = member.id.clone();
                row()
                    .gap_2()
                    .child(ws.avatars.member(member, 26.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(member.name.clone()),
                    )
                    .child(secondary(role_name(member.role)))
                    .child(
                        win_action(
                            SharedString::from(format!("room-info-{}", member.id)),
                            crate::i18n::tr("查看"),
                            Look::Ghost,
                            cx,
                            move |this, _, cx| {
                                let target = target.clone();
                                this.update_ws(cx, |ws, cx| ws.open_member_window(target, cx));
                            },
                        )
                        .small(),
                    )
            }));
        self.sub_scroll("channel-info", cx)
            .child(summary)
            .child(permissions)
            .child(occupants)
    }

    fn render_channel_editor(&self, cx: &Context<Self>) -> Stateful<Div> {
        let ws = self.workspace.read(cx);
        let form = &ws.channel_form;
        let role = ws.me().map_or(Role::Guest, |u| u.role);
        let parent_name = form
            .parent
            .and_then(|p| ws.channel(p))
            .map_or(crate::i18n::tr("顶级频道"), |r| r.channel.name.as_str());
        let max_lifetime = form
            .parent
            .and_then(|id| ws.channel(id))
            .map_or(ChannelLifetime::Permanent, |r| r.channel.lifetime);
        let min_lifetime = ws
            .snapshot
            .iter()
            .flat_map(|s| &s.channels)
            .filter(|r| form.id.is_some() && r.channel.parent == form.id)
            .map(|r| r.channel.lifetime)
            .max()
            .unwrap_or(ChannelLifetime::Temporary);
        let locked = form.id.is_some_and(|id| ws.locked(id));
        let last_text_blocked = form
            .id
            .is_some_and(|id| ws.would_delete_last_text_channel(id));

        let settings = card()
            .gap_3()
            .children(ws.channel_management_supported().then(|| {
                row()
                    .gap_2()
                    .flex_wrap()
                    .children([false, true].into_iter().enumerate().map(|(index, cat)| {
                        win_action(
                            ("channel-kind", index),
                            if cat {
                                crate::i18n::tr("频道分组")
                            } else {
                                crate::i18n::tr("语音频道")
                            },
                            if !form.text_only && form.category == cat {
                                Look::Soft
                            } else {
                                Look::Outline
                            },
                            cx,
                            move |this, _, cx| {
                                this.update_ws(cx, |ws, _| {
                                    ws.channel_form.text_only = false;
                                    ws.channel_form.category = cat;
                                    if cat {
                                        ws.channel_form.lifetime = ChannelLifetime::Permanent;
                                    }
                                });
                            },
                        )
                        .small()
                        .disabled(
                            (form.id.is_some() && form.text_only)
                                || (cat && max_lifetime != ChannelLifetime::Permanent),
                        )
                    }))
                    .child(
                        win_action(
                            ("channel-kind", 2usize),
                            crate::i18n::tr("文字频道"),
                            if form.text_only {
                                Look::Soft
                            } else {
                                Look::Outline
                            },
                            cx,
                            |this, _, cx| {
                                this.update_ws(cx, |ws, _| {
                                    ws.channel_form.category = false;
                                    ws.channel_form.text_only = true;
                                    ws.channel_form.lifetime = ChannelLifetime::Permanent;
                                });
                            },
                        )
                        .small()
                        .disabled(
                            form.id.is_some()
                                || max_lifetime != ChannelLifetime::Permanent
                                || !ws.snapshot.as_ref().is_some_and(|s| s.chat.text),
                        ),
                    )
            }))
            .child(field_view(
                crate::i18n::tr("频道名称"),
                Input::new(self.inputs.channel_name.as_ref().unwrap()),
            ))
            .child(field_view(
                crate::i18n::tr("频道话题"),
                Input::new(self.inputs.topic.as_ref().unwrap()),
            ))
            .children(ws.tools().and_then(|_| {
                (!form.text_only && (!form.category || locked)).then(|| {
                    column()
                        .gap_1()
                        .child(field_view(
                            if locked {
                                crate::i18n::tr("频道密码 · 已启用")
                            } else {
                                crate::i18n::tr("频道密码（可选）")
                            },
                            Input::new(self.inputs.channel_password.as_ref().unwrap())
                                .disabled(form.remove_password || form.category),
                        ))
                        .children(locked.then(|| {
                            row().child(
                                win_action(
                                    "clear-channel-password",
                                    if form.remove_password {
                                        crate::i18n::tr("撤销移除密码")
                                    } else {
                                        crate::i18n::tr("保存时移除密码")
                                    },
                                    if form.remove_password {
                                        Look::Soft
                                    } else {
                                        Look::Outline
                                    },
                                    cx,
                                    |this, _, cx| {
                                        this.update_ws(cx, |ws, _| {
                                            ws.channel_form.remove_password =
                                                !ws.channel_form.remove_password;
                                        });
                                    },
                                )
                                .small(),
                            )
                        }))
                })
            }))
            .children(ws.activity_supported().then(|| {
                column()
                    .gap_1()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(crate::i18n::tr("频道简介")),
                    )
                    .child(
                        Textarea::new(self.inputs.channel_description.as_ref().unwrap())
                            .aria_label(crate::i18n::tr("频道简介")),
                    )
            }))
            .children((!form.category && !form.text_only).then(|| {
                column()
                    .gap_2()
                    .child(field_view(
                        crate::i18n::tr("人数上限"),
                        Input::new(self.inputs.capacity.as_ref().unwrap()),
                    ))
                    .child(field_view(crate::i18n::tr("语音码率"), {
                        let current = form
                            .voice_kbps
                            .unwrap_or(pigeon_protocol::DEFAULT_VOICE_KBPS);
                        let model = self.workspace.downgrade();
                        Button::new("voice-bitrate")
                            .outline()
                            .label(format!("{current} kbps"))
                            .icon(icon(IconName::ChevronDown, INK, 15.))
                            .accessibility_label(crate::i18n::tr("语音码率"))
                            .dropdown_menu_with_anchor(Anchor::TopLeft, move |mut menu, _, _| {
                                for &rate in pigeon_protocol::VOICE_KBPS {
                                    let model = model.clone();
                                    menu = menu.item(
                                        PopupMenuItem::new(format!("{rate} kbps"))
                                            .checked(current == rate)
                                            .on_click(move |_, _, cx| {
                                                let _ = model.update(cx, |ws, cx| {
                                                    ws.channel_form.voice_kbps = Some(rate);
                                                    cx.notify();
                                                });
                                            }),
                                    );
                                }
                                menu
                            })
                    }))
                    .child(secondary(crate::i18n::tr(
                        "每位发言者的 Opus 目标码率。小队可选 40，带宽紧张时可选 16 或 28。",
                    )))
            }))
            .child(
                row()
                    .gap_2()
                    .justify_between()
                    .child(secondary(localized!(
                        "上级频道：{parent_name}",
                        "Parent · {parent_name}"
                    )))
                    .child(
                        win_action(
                            "toggle-parent-picker",
                            if form.select_parent {
                                crate::i18n::tr("收起上级列表")
                            } else {
                                crate::i18n::tr("更改上级频道")
                            },
                            Look::Outline,
                            cx,
                            |this, _, cx| {
                                this.update_ws(cx, |ws, _| {
                                    ws.channel_form.select_parent = !ws.channel_form.select_parent;
                                });
                            },
                        )
                        .small(),
                    ),
            )
            .children(form.select_parent.then(|| {
                let mut parents = vec![(None, crate::i18n::tr("顶级频道").to_owned())];
                if let Some(state) = &ws.snapshot {
                    for room in &state.channels {
                        if ws.allowed_parent(room.channel.id) {
                            parents.push((
                                Some(room.channel.id),
                                menus::channel_path(ws, room.channel.id),
                            ));
                        }
                    }
                }
                row()
                    .gap_1p5()
                    .flex_wrap()
                    .children(parents.into_iter().enumerate().map(|(i, (pid, label))| {
                        win_action(
                            ("parent-choice", i),
                            label,
                            if form.parent == pid {
                                Look::Soft
                            } else {
                                Look::Outline
                            },
                            cx,
                            move |this, _, cx| {
                                this.update_ws(cx, |ws, _| {
                                    ws.channel_form.parent = pid;
                                    ws.channel_form.select_parent = false;
                                });
                            },
                        )
                        .small()
                    }))
            }))
            .children(
                (ws.activity_supported() && !form.category && !form.text_only).then(|| {
                    column()
                        .gap_1()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(crate::i18n::tr("频道保留类型")),
                        )
                        .child(
                            row().gap_2().flex_wrap().children(
                                [
                                    ChannelLifetime::Permanent,
                                    ChannelLifetime::SemiPermanent,
                                    ChannelLifetime::Temporary,
                                ]
                                .into_iter()
                                .enumerate()
                                .map(|(i, lt)| {
                                    win_action(
                                        ("lifetime", i),
                                        lifetime_name(lt),
                                        if form.lifetime == lt {
                                            Look::Soft
                                        } else {
                                            Look::Outline
                                        },
                                        cx,
                                        move |this, _, cx| {
                                            this.update_ws(cx, |ws, _| {
                                                ws.channel_form.lifetime = lt;
                                            });
                                        },
                                    )
                                    .small()
                                    .disabled(lt > max_lifetime || lt < min_lifetime)
                                }),
                            ),
                        )
                }),
            );

        let permissions = card()
            .gap_2()
            .child(section_title(
                IconName::LockKeyhole,
                crate::i18n::tr("频道权限"),
            ))
            .child(secondary(crate::i18n::tr(
                "选择每项操作所需的最低角色，子频道可继承父频道的设置。",
            )))
            .children(
                [
                    (crate::i18n::tr("查看频道"), form.access.view, 0usize),
                    (crate::i18n::tr("加入频道"), form.access.join, 1),
                    (crate::i18n::tr("语音发言"), form.access.speak, 2),
                    (crate::i18n::tr("发送消息"), form.access.chat, 3),
                ]
                .into_iter()
                .map(|(label, selected, row_id)| {
                    row()
                        .gap_2()
                        .flex_wrap()
                        .child(
                            div()
                                .w(px(85.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(label),
                        )
                        .children(
                            [
                                None,
                                Some(Role::Guest),
                                Some(Role::Member),
                                Some(Role::Admin),
                                Some(Role::Owner),
                            ]
                            .into_iter()
                            .filter(|opt| opt.is_none_or(|l| l <= role))
                            .enumerate()
                            .map(|(opt_id, opt)| {
                                win_action(
                                    (label, opt_id),
                                    opt.map_or(crate::i18n::tr("继承"), role_name),
                                    if selected == opt {
                                        Look::Soft
                                    } else {
                                        Look::Outline
                                    },
                                    cx,
                                    move |this, _, cx| {
                                        this.update_ws(cx, |ws, _| {
                                            let a = &mut ws.channel_form.access;
                                            match row_id {
                                                0 => a.view = opt,
                                                1 => a.join = opt,
                                                2 => a.speak = opt,
                                                _ => a.chat = opt,
                                            }
                                        });
                                    },
                                )
                                .small()
                            }),
                        )
                }),
            );

        self.sub_scroll("channel-editor", cx)
            .child(
                row()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        win_action(
                            "save-channel",
                            crate::i18n::tr("保存频道"),
                            Look::Primary,
                            cx,
                            |this, _, cx| {
                                let name = this
                                    .inputs
                                    .channel_name
                                    .as_ref()
                                    .map(|i| i.read(cx).value().to_string())
                                    .unwrap_or_default();
                                let topic = this
                                    .inputs
                                    .topic
                                    .as_ref()
                                    .map(|i| i.read(cx).value().to_string())
                                    .unwrap_or_default();
                                let cap = this
                                    .inputs
                                    .capacity
                                    .as_ref()
                                    .map(|i| i.read(cx).value().to_string())
                                    .unwrap_or_default();
                                let pw = this
                                    .inputs
                                    .channel_password
                                    .as_ref()
                                    .map(|i| i.read(cx).value().to_string())
                                    .unwrap_or_default();
                                let desc = this
                                    .inputs
                                    .channel_description
                                    .as_ref()
                                    .map(|i| i.read(cx).value().to_string())
                                    .unwrap_or_default();
                                this.update_ws(cx, |ws, _| {
                                    ws.save_room_values(name, topic, desc, cap, pw);
                                });
                            },
                        )
                        .disabled(!ws.admin()),
                    )
                    .children(form.id.map(|channel| {
                        let blocked = (!ws.channel_management_supported()
                            && ws.channel_branch(Some(channel)).len() > 1)
                            || last_text_blocked;
                        win_action(
                            "delete-channel",
                            crate::i18n::tr("删除频道…"),
                            Look::Danger,
                            cx,
                            move |this, window, cx| {
                                let weak = this.workspace.downgrade();
                                this.workspace.update(cx, |ws, cx| {
                                    ws.confirm_channel_delete_in(channel, weak, window, cx);
                                    cx.notify();
                                });
                            },
                        )
                        .disabled(blocked)
                    })),
            )
            .children(last_text_blocked.then(|| {
                secondary(crate::i18n::tr(
                    "这是服务器上最后一个文字频道，作为默认入口不可删除。",
                ))
            }))
            .child(settings)
            .child(permissions)
    }

    fn render_moderate(&self, id: &str, ban: bool, cx: &Context<Self>) -> Stateful<Div> {
        let ws = self.workspace.read(cx);
        let Some(member) = ws.member(id).filter(|m| ws.can_manage(m)) else {
            return self
                .sub_scroll("moderation-unavailable", cx)
                .child(empty_state(
                    IconName::Shield,
                    crate::i18n::tr("成员不可管理"),
                    crate::i18n::tr("该成员已离线或权限不足"),
                ));
        };
        let target = id.to_owned();
        self.sub_scroll("confirm-moderation", cx).child(
            card()
                .gap_3()
                .child(
                    row().gap_2().child(ws.avatars.member(member, 34.)).child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(member.name.clone()),
                    ),
                )
                .child(secondary(if ban {
                    crate::i18n::tr("封禁后，该身份需要由管理员解除封禁才能再次连接。")
                } else {
                    crate::i18n::tr("该成员会立即断开连接。")
                }))
                .child(field_view(
                    crate::i18n::tr("原因（可选）"),
                    Input::new(self.inputs.reason.as_ref().unwrap()),
                ))
                .child(row().gap_2().child(win_action(
                    "confirm-member-moderation",
                    if ban {
                        crate::i18n::tr("确认封禁")
                    } else {
                        crate::i18n::tr("确认踢出")
                    },
                    Look::Danger,
                    cx,
                    move |this, _, cx| {
                        let target = target.clone();
                        let reason = this
                            .inputs
                            .reason
                            .as_ref()
                            .map(|i| i.read(cx).value().to_string())
                            .unwrap_or_default();
                        this.update_ws(cx, |ws, _| {
                            if !ws.member(&target).is_some_and(|m| ws.can_manage(m)) {
                                return;
                            }
                            let command = if ban {
                                Command::Ban {
                                    member: target,
                                    reason,
                                }
                            } else {
                                Command::Kick {
                                    member: target,
                                    reason,
                                }
                            };
                            ws.request(command, Some(FollowUp::Moderated));
                        });
                    },
                ))),
        )
    }

    fn render_profile(&self, field: ProfileField, cx: &Context<Self>) -> Stateful<Div> {
        let ws = self.workspace.read(cx);
        let (field_name, help) = match field {
            ProfileField::Nickname => (
                crate::i18n::tr("昵称"),
                crate::i18n::tr("保存后，在线成员会看到新昵称。"),
            ),
            ProfileField::Description => (
                crate::i18n::tr("简介"),
                crate::i18n::tr("同一服务器上能看到你的成员可以查看简介，留空可清除。"),
            ),
            ProfileField::Away => (
                crate::i18n::tr("离开留言"),
                crate::i18n::tr("留言可留空。同一服务器上能看到你的成员可以查看此状态。"),
            ),
        };
        self.sub_scroll("edit-member-profile", cx).child(
            card()
                .gap_3()
                .child(field_view(
                    field_name,
                    Input::new(self.inputs.member_profile.as_ref().unwrap()),
                ))
                .child(secondary(help))
                .child(
                    row().child(
                        win_action(
                            "save-member-profile",
                            crate::i18n::tr("保存"),
                            Look::Primary,
                            cx,
                            move |this, _, cx| {
                                let val = this
                                    .inputs
                                    .member_profile
                                    .as_ref()
                                    .map(|i| i.read(cx).value().to_string())
                                    .unwrap_or_default();
                                this.update_ws(cx, |ws, _| ws.save_profile_value(field, val));
                            },
                        )
                        .disabled(!ws.can_edit_profile(field)),
                    ),
                ),
        )
    }

    fn render_poke(&self, id: &str, cx: &Context<Self>) -> Stateful<Div> {
        let ws = self.workspace.read(cx);
        let Some(member) = ws.member(id).filter(|_| ws.activity_supported()) else {
            return self.sub_scroll("poke-unavailable", cx).child(empty_state(
                IconName::Bell,
                crate::i18n::tr("对方当前不可达"),
                crate::i18n::tr("该成员已离线或服务器不支持戳一戳"),
            ));
        };
        let target = id.to_owned();
        self.sub_scroll("poke-member", cx).child(
            card()
                .gap_3()
                .child(prop_row(crate::i18n::tr("收件人"), member.name.clone()))
                .child(field_view(
                    crate::i18n::tr("留言"),
                    Input::new(self.inputs.poke.as_ref().unwrap()),
                ))
                .child(
                    row().child(
                        win_action(
                            "send-poke",
                            crate::i18n::tr("发送"),
                            Look::Primary,
                            cx,
                            move |this, _, cx| {
                                let target = target.clone();
                                let text = this
                                    .inputs
                                    .poke
                                    .as_ref()
                                    .map(|i| i.read(cx).value().to_string())
                                    .unwrap_or_default();
                                this.update_ws(cx, |ws, _| ws.send_poke_value(&target, text));
                            },
                        )
                        .icon(IconName::Bell),
                    ),
                ),
        )
    }

    fn render_unlock(&self, id: ChannelId, cx: &Context<Self>) -> Stateful<Div> {
        let ws = self.workspace.read(cx);
        let title = ws.channel(id).map_or("", |v| v.channel.name.as_str());
        self.sub_scroll("unlock-panel", cx).child(
            card()
                .gap_3()
                .child(
                    row()
                        .gap_2()
                        .child(icon(IconName::LockKeyhole, BLUE, 18.))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(title.to_owned()),
                        ),
                )
                .child(field_view(
                    crate::i18n::tr("频道密码"),
                    Input::new(self.inputs.unlock.as_ref().unwrap()),
                ))
                .child(secondary(crate::i18n::tr(
                    "密码仅用于本次加入，不写入书签。",
                )))
                .child(row().child(win_action(
                    "unlock-room",
                    crate::i18n::tr("加入频道"),
                    Look::Primary,
                    cx,
                    move |this, w, cx| {
                        let Some(input) = this.inputs.unlock.clone() else {
                            return;
                        };
                        let pw = input.read(cx).value().to_string();
                        let ok = this.workspace.update(cx, |ws, cx| {
                            let ok = ws.unlock_channel_value(id, pw);
                            cx.notify();
                            ok
                        });
                        if ok {
                            set(&input, "", w, cx);
                        }
                    },
                ))),
        )
    }

    fn render_bulletin(&self, cx: &Context<Self>) -> Stateful<Div> {
        let ws = self.workspace.read(cx);
        let text = ws
            .tools()
            .map_or("", |t| t.announcement.as_str())
            .to_owned();
        let reload_text = text.clone();
        let input = self.inputs.announcement.as_ref().expect("bulletin input");
        let value = input.read(cx).value().to_string();
        let (count, error) = announcement_validation(&value);
        column()
            .id("bulletin")
            .flex_1()
            .min_h_0()
            .p_3()
            .gap_2()
            .child(
                self.scrolling
                    .bind(
                        column().id("bulletin-current").flex_1().min_h_0(),
                        ("bulletin-current", 0),
                        self.workspace.read(cx),
                        cx.entity_id(),
                    )
                    .child(
                        card()
                            .flex_shrink_0()
                            .gap_2()
                            .child(section_title(
                                IconName::Megaphone,
                                crate::i18n::tr("当前公告"),
                            ))
                            .child(if text.is_empty() {
                                crate::i18n::tr("暂无公告").to_owned()
                            } else {
                                text
                            }),
                    ),
            )
            .children(ws.admin().then(|| {
                card()
                    .flex_shrink_0()
                    .p_3()
                    .gap_2()
                    .child(
                        row()
                            .gap_2()
                            .child(
                                secondary(error.clone().unwrap_or_else(|| {
                                    crate::i18n::tr(
                                        "所有成员连接后都能看到公告。清空内容并发布即可撤下。",
                                    )
                                    .into()
                                }))
                                .flex_1()
                                .min_w_0()
                                .text_color(rgb(if error.is_some() { RED } else { MUTED })),
                            )
                            .child(
                                secondary(format!("{count}/{}", pigeon_protocol::MAX_ANNOUNCEMENT))
                                    .text_color(rgb(if error.is_some() { RED } else { MUTED })),
                            ),
                    )
                    .child(
                        Textarea::new(input)
                            .h(px(108.))
                            .aria_label(crate::i18n::tr("公告内容")),
                    )
                    .child(
                        row()
                            .gap_2()
                            .child(
                                win_action(
                                    "publish",
                                    crate::i18n::tr("发布公告"),
                                    Look::Primary,
                                    cx,
                                    |this, _, cx| {
                                        let text = this
                                            .inputs
                                            .announcement
                                            .as_ref()
                                            .map(|i| i.read(cx).value().to_string())
                                            .unwrap_or_default();
                                        if announcement_validation(&text).1.is_some() {
                                            return;
                                        }
                                        this.update_ws(cx, |ws, _| {
                                            ws.notice = None;
                                            ws.request(
                                                Command::SetAnnouncement { text },
                                                Some(FollowUp::Announcement),
                                            );
                                        });
                                    },
                                )
                                .disabled(error.is_some()),
                            )
                            .child(win_action(
                                "reload-announcement",
                                crate::i18n::tr("重新载入"),
                                Look::Outline,
                                cx,
                                move |this, w, cx| {
                                    if let Some(ta) = &this.inputs.announcement {
                                        let t = reload_text.clone();
                                        ta.update(cx, |input, cx| input.set_value(t, w, cx));
                                    }
                                },
                            )),
                    )
            }))
    }

    fn render_voice_list(&self, cx: &Context<Self>) -> Stateful<Div> {
        let ws = self.workspace.read(cx);
        let (Some(me), Some(tools), Some(state)) = (ws.me(), ws.tools(), ws.snapshot.as_ref())
        else {
            return self.sub_scroll("voice-list", cx).child(empty_state(
                IconName::Radio,
                crate::i18n::tr("定向喊话不可用"),
                crate::i18n::tr("连接支持定向喊话的服务器后可使用"),
            ));
        };
        let can_send = me.role >= Role::Member;
        let busy = ws.wants_targets();
        let commander = tools.commanders.contains(&me.voice_id);
        let priority = tools.priority.contains(&me.voice_id);
        let count = tools
            .receivers
            .iter()
            .filter(|id| {
                tools.targets.voices.contains(id)
                    || (tools.targets.commanders && tools.commanders.contains(id))
            })
            .count();

        let header = card()
            .gap_3()
            .child(
                row()
                    .gap_2()
                    .child(icon(IconName::Radio, BLUE, 18.))
                    .child(div().font_weight(FontWeight::BOLD).child(localized!(
                        "按住 {} 喊话",
                        "Hold {} to whisper",
                        ws.whisper_key_name()
                    )))
                    .child(badge(
                        localized!("已选 {count} 人", "{count} selected"),
                        BLUE,
                        BLUE_BG,
                    )),
            )
            .child(secondary(if can_send {
                crate::i18n::tr(
                    "仅向名单中的在线成员发送语音。需要当前语音频道的发言权限，重新连接后请重新选择。",
                )
            } else {
                crate::i18n::tr("访客可以接收喊话。发送喊话和担任频道指挥官需要成员或更高权限。")
            }))
            .children(can_send.then(|| {
                let my_id = me.id.clone();
                row()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        win_action(
                            "toggle-commander",
                            if commander {
                                crate::i18n::tr("退出频道指挥官")
                            } else {
                                crate::i18n::tr("设为频道指挥官")
                            },
                            if commander { Look::Soft } else { Look::Outline },
                            cx,
                            move |this, _, cx| {
                                this.update_ws(cx, |ws, _| {
                                    ws.request(
                                        Command::SetCommander {
                                            enabled: !commander,
                                        },
                                        Some(FollowUp::Quiet),
                                    );
                                });
                            },
                        )
                        .small(),
                    )
                    .child(
                        win_action(
                            "toggle-commanders-target",
                            if tools.targets.commanders {
                                crate::i18n::tr("已选所有指挥官")
                            } else {
                                crate::i18n::tr("向所有指挥官喊话")
                            },
                            if tools.targets.commanders {
                                Look::Soft
                            } else {
                                Look::Outline
                            },
                            cx,
                            |this, _, cx| {
                                this.update_ws(cx, |ws, _| ws.toggle_target(None));
                            },
                        )
                        .small()
                        .disabled(busy),
                    )
                    .children(ws.admin().then(|| {
                        win_action(
                            "toggle-own-priority",
                            if priority {
                                crate::i18n::tr("取消自己优先发言")
                            } else {
                                crate::i18n::tr("设为自己优先发言")
                            },
                            if priority { Look::Soft } else { Look::Outline },
                            cx,
                            move |this, _, cx| {
                                let my_id = my_id.clone();
                                this.update_ws(cx, |ws, _| {
                                    ws.request(
                                        Command::SetPriority {
                                            member: my_id,
                                            enabled: !priority,
                                        },
                                        Some(FollowUp::Quiet),
                                    );
                                });
                            },
                        )
                        .small()
                    }))
            }));

        let list = card()
            .gap_2()
            .child(section_title(
                IconName::UsersRound,
                crate::i18n::tr("可达接收者"),
            ))
            .children(
                tools
                    .receivers
                    .is_empty()
                    .then(|| secondary(crate::i18n::tr("当前没有其他支持定向喊话的在线成员。"))),
            )
            .children(
                state
                    .members
                    .iter()
                    .filter(|m| tools.receivers.contains(&m.voice_id))
                    .map(|m| {
                        let vid = m.voice_id;
                        let selected = tools.targets.voices.contains(&vid);
                        let room = m
                            .room
                            .and_then(|id| ws.channel(id))
                            .map_or(crate::i18n::tr("未加入语音"), |v| {
                                v.channel.name.as_str()
                            });
                        row()
                            .gap_2()
                            .pt_2()
                            .border_t_1()
                            .border_color(rgb(LINE))
                            .child(ws.avatars.member(m, 28.))
                            .child(
                                column()
                                    .min_w_0()
                                    .flex_1()
                                    .child(div().truncate().child(m.name.clone()))
                                    .child(secondary(room.to_owned()).truncate()),
                            )
                            .children(
                                tools
                                    .commanders
                                    .contains(&vid)
                                    .then(|| badge(crate::i18n::tr("指挥官"), GREEN, GREEN_BG)),
                            )
                            .child(
                                win_action(
                                    ("target", vid as usize),
                                    if selected {
                                        crate::i18n::tr("移除")
                                    } else {
                                        crate::i18n::tr("添加")
                                    },
                                    if selected { Look::Soft } else { Look::Outline },
                                    cx,
                                    move |this, _, cx| {
                                        this.update_ws(cx, |ws, _| ws.toggle_target(Some(vid)));
                                    },
                                )
                                .small()
                                .disabled(busy || !can_send),
                            )
                    }),
            );

        self.sub_scroll("voice-list", cx).child(header).child(list)
    }

    fn render_contacts(&self, cx: &Context<Self>) -> Stateful<Div> {
        let ws = self.workspace.read(cx);
        let mut contacts = ws.contacts().into_iter().flatten().collect::<Vec<_>>();
        contacts.sort_by_key(|(id, c)| (!c.favorite, ws.member(id).is_none(), &c.name));
        self.sub_scroll("local-contacts", cx)
            .child(secondary(crate::i18n::tr(
                "收藏、静音与音量随服务器证书保存在本机。右键频道成员可收藏。",
            )))
            .children(contacts.is_empty().then(|| {
                card().child(section_title(
                    IconName::Star,
                    crate::i18n::tr("尚未收藏或调整过成员"),
                ))
            }))
            .children(contacts.into_iter().map(|(id, entry)| {
                let star = id.clone();
                let mute = id.clone();
                let reset = id.clone();
                let peer = id.clone();
                let user = ws.member(id);
                let caption = match user {
                    Some(m) => m
                        .room
                        .and_then(|rid| ws.channel(rid))
                        .map_or(crate::i18n::tr("在线（未加入语音）"), |v| {
                            v.channel.name.as_str()
                        }),
                    None => crate::i18n::tr("离线或不可见"),
                };
                let name = user.map_or(&entry.name, |m| &m.name).clone();
                card().gap_2().child(
                    row()
                        .gap_2()
                        .flex_wrap()
                        .child(
                            column()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .truncate()
                                        .child(name),
                                )
                                .child(secondary(format!("{caption} · {}%", entry.volume()))),
                        )
                        .children(user.is_some().then(|| {
                            let peer = peer.clone();
                            win_action(
                                SharedString::from(format!("contact-info-{id}")),
                                crate::i18n::tr("查看"),
                                Look::Ghost,
                                cx,
                                move |this, _, cx| {
                                    let peer = peer.clone();
                                    this.update_ws(cx, |ws, cx| ws.open_member_window(peer, cx));
                                },
                            )
                            .small()
                        }))
                        .child(
                            win_action(
                                SharedString::from(format!("contact-mute-{id}")),
                                if entry.muted {
                                    crate::i18n::tr("取消静音")
                                } else {
                                    crate::i18n::tr("本机静音")
                                },
                                Look::Outline,
                                cx,
                                move |this, _, cx| {
                                    let mute = mute.clone();
                                    this.update_ws(cx, |ws, _| ws.toggle_member_mute(&mute));
                                },
                            )
                            .small(),
                        )
                        .child(
                            win_action(
                                SharedString::from(format!("contact-star-{id}")),
                                if entry.favorite {
                                    crate::i18n::tr("取消收藏")
                                } else {
                                    crate::i18n::tr("收藏")
                                },
                                if entry.favorite {
                                    Look::Soft
                                } else {
                                    Look::Outline
                                },
                                cx,
                                move |this, _, cx| {
                                    let star = star.clone();
                                    this.update_ws(cx, |ws, _| ws.toggle_favorite(&star));
                                },
                            )
                            .small(),
                        )
                        .children((entry.muted || entry.volume() != 100).then(|| {
                            win_action(
                                SharedString::from(format!("contact-reset-{id}")),
                                crate::i18n::tr("恢复默认音量并取消静音"),
                                Look::Ghost,
                                cx,
                                move |this, _, cx| {
                                    let reset = reset.clone();
                                    this.update_ws(cx, |ws, _| ws.reset_contact_audio(&reset));
                                },
                            )
                            .small()
                        })),
                )
            }))
    }

    fn render_search(&self, cx: &Context<Self>) -> Stateful<Div> {
        let ws = self.workspace.read(cx);
        let name = ws
            .text_room()
            .and_then(|id| ws.channel(id))
            .map_or("", |v| v.channel.name.as_str());
        let search = &ws.search;
        let status = if search.busy {
            crate::i18n::tr("搜索中…").into()
        } else if search.query.is_empty() {
            localized!(
                "检索「{name}」在服务器保留期内的消息",
                "Search retained messages in {name}"
            )
        } else {
            localized!(
                "「{name}」中匹配“{}”的消息 · 已显示 {} 条",
                "{name} · “{}” · {} results shown",
                search.query,
                search.results.len()
            )
        };
        self.sub_scroll("search-panel", cx)
            .child(
                card()
                    .gap_2()
                    .child(
                        row()
                            .gap_2()
                            .child(div().min_w_0().flex_1().child(
                                Input::new(self.inputs.search.as_ref().unwrap()).cleanable(true),
                            ))
                            .child(
                                win_action(
                                    "search-submit",
                                    crate::i18n::tr("搜索"),
                                    Look::Primary,
                                    cx,
                                    |this, _, cx| {
                                        let q = this
                                            .inputs
                                            .search
                                            .as_ref()
                                            .map(|i| i.read(cx).value().to_string())
                                            .unwrap_or_default();
                                        this.update_ws(cx, |ws, _| {
                                            ws.search_history_query(false, q)
                                        });
                                    },
                                )
                                .disabled(search.busy),
                            ),
                    )
                    .child(secondary(status)),
            )
            .children(search.results.iter().map(|msg| {
                let text = msg.text.clone();
                card().id(("search-result", msg.id as usize)).p_3().child(
                    row()
                        .gap_1()
                        .child(div().flex_1().min_w_0().child(message_line(
                            &msg.name,
                            &msg.text,
                            local_time(msg.sent_at),
                            ws.me().is_some_and(|me| me.id == msg.sender),
                        )))
                        .child(
                            win_action(
                                ("copy-result", msg.id as usize),
                                crate::i18n::tr("复制"),
                                Look::Ghost,
                                cx,
                                move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                                },
                            )
                            .small(),
                        ),
                )
            }))
            .children(search.more.then(|| {
                win_action(
                    "older-results",
                    crate::i18n::tr("加载更早的结果"),
                    Look::Outline,
                    cx,
                    |this, _, cx| {
                        this.update_ws(cx, |ws, _| ws.search_history_query(true, String::new()));
                    },
                )
                .disabled(search.busy)
            }))
    }

    fn render_transfers(&self, cx: &Context<Self>) -> Stateful<Div> {
        let ws = self.workspace.read(cx);
        let mut panel = self.sub_scroll("transfers", cx);
        let Some(p) = ws.files.policy.as_ref().filter(|p| p.enabled) else {
            return panel.child(card().child(secondary(
                ws.file_block().unwrap_or(crate::i18n::tr("文件不可用")),
            )));
        };
        if ws.files.busy > 0 {
            panel = panel.child(secondary(localized!(
                "正在后台校验 {} 个文件…",
                "Verifying {} files…",
                ws.files.busy
            )));
        }
        if !ws.files.drafts.is_empty()
            && let Some(caption) = &self.inputs.file_caption
        {
            panel = panel.child(ws.draft_box_for(p, true, caption, &self.workspace));
        }
        let name = self
            .inputs
            .file_filter
            .as_ref()
            .map(|i| i.read(cx).value().to_lowercase())
            .unwrap_or_default();
        let author = self
            .inputs
            .file_author
            .as_ref()
            .map(|i| i.read(cx).value().to_lowercase())
            .unwrap_or_default();
        let mut files: Vec<_> = ws
            .files
            .cards
            .values()
            .filter(|c| {
                (!ws.files.channel_only || c.file.target.room() == ws.text_room())
                    && c.file.name.to_lowercase().contains(&name)
                    && (c.author.to_lowercase().contains(&author) || c.sender.contains(&author))
            })
            .collect();
        files.sort_by_key(|c| {
            std::cmp::Reverse((if ws.files.sort_size { c.file.size } else { 0 }, c.created))
        });

        panel = panel
            .child(
                row()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        win_action(
                            "attach-more",
                            crate::i18n::tr("添加文件"),
                            Look::Primary,
                            cx,
                            |this, w, cx| this.update_ws(cx, |ws, cx| ws.pick_files(w, cx)),
                        )
                        .disabled(ws.file_block().is_some())
                        .small(),
                    )
                    .child(
                        win_action(
                            "file-view",
                            if ws.files.channel_only {
                                crate::i18n::tr("当前频道")
                            } else {
                                crate::i18n::tr("全部传输")
                            },
                            Look::Soft,
                            cx,
                            |this, _, cx| {
                                this.update_ws(cx, |ws, _| ws.files.channel_only ^= true);
                            },
                        )
                        .small(),
                    )
                    .child(
                        win_action(
                            "file-order",
                            if ws.files.sort_size {
                                crate::i18n::tr("按大小")
                            } else {
                                crate::i18n::tr("按时间")
                            },
                            Look::Outline,
                            cx,
                            |this, _, cx| {
                                this.update_ws(cx, |ws, _| ws.files.sort_size ^= true);
                            },
                        )
                        .small(),
                    )
                    .child(
                        win_action(
                            "file-refresh",
                            crate::i18n::tr("刷新"),
                            Look::Outline,
                            cx,
                            |this, _, cx| {
                                this.update_ws(cx, |ws, _| {
                                    ws.file_list(false, false);
                                    ws.file_list(true, false);
                                });
                            },
                        )
                        .small(),
                    ),
            )
            .child(
                row()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(self.inputs.file_filter.as_ref().unwrap())),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(self.inputs.file_author.as_ref().unwrap())),
                    ),
            )
            .children(files.is_empty().then(|| {
                card().child(secondary(crate::i18n::tr(
                    "没有匹配的附件。可在聊天中拖放或粘贴文件。",
                )))
            }))
            .children(
                files
                    .into_iter()
                    .enumerate()
                    .map(|(i, c)| ws.file_card_for(c, i, &self.workspace)),
            );

        for (index, cursor) in ws.files.cursor.iter().enumerate() {
            if cursor.is_some() {
                panel = panel.child(win_action(
                    ("more-files", index),
                    if index == 0 {
                        crate::i18n::tr("更多频道附件")
                    } else {
                        crate::i18n::tr("更多私聊附件")
                    },
                    Look::Outline,
                    cx,
                    move |this, _, cx| {
                        this.update_ws(cx, |ws, _| ws.file_list(index == 1, true));
                    },
                ));
            }
        }
        panel
    }
}

impl Render for SubWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_revisions(window, cx);
        if !self.focus.contains_focused(window, cx) && !window.has_active_dialog(cx) {
            self.focus.focus(window, cx);
        }
        let body: AnyElement = match &self.kind {
            SubWindowKind::ServerSettings => self.render_server_settings(cx).into_any_element(),
            SubWindowKind::Member(id) => self.render_member(id, cx).into_any_element(),
            SubWindowKind::Bans => self.render_bans(cx).into_any_element(),
            SubWindowKind::ChannelInfo(id) => self
                .render_channel_info(*id, cx)
                .test_support()
                .into_any_element(),
            SubWindowKind::ChannelEditor => self.render_channel_editor(cx).into_any_element(),
            SubWindowKind::Moderate { member, ban } => {
                self.render_moderate(member, *ban, cx).into_any_element()
            }
            SubWindowKind::Profile(field) => self.render_profile(*field, cx).into_any_element(),
            SubWindowKind::Poke(id) => self.render_poke(id, cx).into_any_element(),
            SubWindowKind::Unlock(id) => self.render_unlock(*id, cx).into_any_element(),
            SubWindowKind::Bulletin => self.render_bulletin(cx).into_any_element(),
            SubWindowKind::VoiceList => self.render_voice_list(cx).into_any_element(),
            SubWindowKind::Contacts => self.render_contacts(cx).into_any_element(),
            SubWindowKind::Search => self.render_search(cx).into_any_element(),
            SubWindowKind::Transfers => self.render_transfers(cx).into_any_element(),
        };

        column()
            .size_full()
            .bg(rgb(WASH))
            .text_color(rgb(INK))
            .text_size(px(14.))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape"
                    && !event.is_held
                    && !window.has_active_dialog(cx)
                {
                    let slot = this.kind.key().size_slot();
                    let (default_size, min_size) = this.kind.bounds();
                    this.workspace.update(cx, |ws, _| {
                        ws.capture_subwindow_bounds(slot, default_size, min_size, window);
                        ws.flush_window_bounds();
                    });
                    window.remove_window();
                    cx.stop_propagation();
                }
            }))
            .children(self.notice_bar(cx))
            .child(body)
            .children(
                self.workspace
                    .read(cx)
                    .profile
                    .preferences
                    .page_animations
                    .then(|| self.scrolling.capture(cx.entity_id())),
            )
    }
}

pub(super) fn win_action(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    look: Look,
    cx: &Context<SubWindow>,
    handler: impl Fn(&mut SubWindow, &mut Window, &mut Context<SubWindow>) + 'static,
) -> Button {
    let button = Button::new(id)
        .label(label)
        .on_click(cx.listener(move |this, _, window, cx| {
            handler(this, window, cx);
            cx.notify();
        }));
    match look {
        Look::Primary => button.primary(),
        Look::Soft => button.secondary(),
        Look::Outline => button.outline(),
        Look::Ghost => button.ghost(),
        Look::Danger => button.danger(),
    }
}

impl SubWindow {
    fn sub_scroll(&self, id: &'static str, cx: &Context<Self>) -> Stateful<Div> {
        self.scrolling
            .bind(
                column().id(id).flex_1().min_h_0().min_w_0(),
                (id, 0),
                self.workspace.read(cx),
                cx.entity_id(),
            )
            .p_4()
            .gap_3()
    }
}

fn prop_row(label: &'static str, value: String) -> Div {
    row()
        .items_start()
        .gap_3()
        .child(secondary(label).w(px(88.)).flex_shrink_0())
        .child(div().flex_1().min_w_0().text_size(px(13.)).child(value))
}

impl Workspace {
    pub fn has_subwindow(&self, key: &SubWindowKey) -> bool {
        self.subwindows.contains_key(key)
    }

    pub fn open_subwindow(&mut self, kind: SubWindowKind, cx: &mut Context<Self>) {
        let key = kind.key();
        if let Some(&handle) = self.subwindows.get(&key) {
            if cx.windows().contains(&handle) {
                cx.defer(move |cx| {
                    let _ = handle.update(cx, |_, window, _| {
                        window.activate_window();
                    });
                });
                return;
            }
            self.subwindows.remove(&key);
        }
        let (default_size, min_size) = kind.bounds();
        let title = kind.title(self);
        let options = WindowOptions {
            window_bounds: Some(self.subwindow_bounds(key.size_slot(), default_size, min_size, cx)),
            window_min_size: Some(min_size),
            app_id: Some("PigeonChat".into()),
            ..Default::default()
        };
        let ws_entity = cx.entity();
        let main_window = self.main_window;
        let key_for_build = key.clone();
        let opening = gpui_kit::open_window(options, cx, move |window, cx| {
            window.set_window_title(&title);
            let handle = window.window_handle();
            ws_entity.update(cx, |ws, cx| {
                ws.subwindows.insert(key_for_build, handle);
                cx.notify();
            });
            cx.new(|cx| SubWindow::new(ws_entity.clone(), main_window, kind, window, cx))
        });
        cx.spawn(async move |_, cx| {
            if let Ok((handle, _)) = opening.await {
                let _ = handle.update(cx, |_, window, _| {
                    window.activate_window();
                });
            }
        })
        .detach();
    }

    pub fn close_subwindow(&mut self, key: &SubWindowKey, cx: &mut App) {
        if let Some(handle) = self.subwindows.remove(key) {
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, window, _| {
                    window.remove_window();
                });
            });
        }
    }

    pub fn close_server_subwindows(&mut self, cx: &mut App) {
        let keys: Vec<_> = self
            .subwindows
            .keys()
            .filter(|k| k.is_server_scoped())
            .cloned()
            .collect();
        for key in keys {
            self.close_subwindow(&key, cx);
        }
    }

    pub fn open_server_settings(&mut self, cx: &mut Context<Self>) {
        self.notice = None;
        if self.files.policy.is_some() {
            self.file_request(FileRequest::Inspect);
        }
        self.open_subwindow(SubWindowKind::ServerSettings, cx);
    }

    pub fn open_bans_window(&mut self, cx: &mut Context<Self>) {
        self.notice = None;
        self.request(Command::ListBans, Some(FollowUp::Quiet));
        self.open_subwindow(SubWindowKind::Bans, cx);
    }

    pub fn open_member_window(&mut self, member: MemberId, cx: &mut Context<Self>) {
        self.notice = None;
        self.open_subwindow(SubWindowKind::Member(member), cx);
    }

    pub fn open_channel_info_window(&mut self, id: ChannelId, cx: &mut Context<Self>) {
        self.notice = None;
        self.open_subwindow(SubWindowKind::ChannelInfo(id), cx);
    }

    pub fn open_channel_editor_window(
        &mut self,
        id: Option<ChannelId>,
        parent: Option<ChannelId>,
        category: bool,
        cx: &mut Context<Self>,
    ) {
        let room = id.and_then(|id| self.channel(id).map(|view| view.channel.clone()));
        self.channel_form = crate::workspace::ChannelForm {
            id,
            parent: room.as_ref().map_or(parent, |room| room.parent),
            access: room
                .as_ref()
                .map_or(pigeon_protocol::Access::default(), |room| room.access),
            text_only: room.as_ref().is_some_and(|r| r.text_only),
            voice_kbps: room.as_ref().and_then(|r| r.voice_kbps),
            category: room.as_ref().map_or(category, |room| room.category),
            lifetime: room
                .as_ref()
                .map(|room| room.lifetime)
                .or_else(|| parent.and_then(|p| self.channel(p).map(|v| v.channel.lifetime)))
                .unwrap_or_default(),
            ..Default::default()
        };
        if self.channel_form.category {
            self.channel_form.lifetime = ChannelLifetime::Permanent;
        }
        self.channel_editor_rev += 1;
        self.notice = None;
        self.open_subwindow(SubWindowKind::ChannelEditor, cx);
    }

    pub fn open_moderation_window(&mut self, member: MemberId, ban: bool, cx: &mut Context<Self>) {
        if !self.member(&member).is_some_and(|m| self.can_manage(m)) {
            return;
        }
        self.notice = None;
        self.open_subwindow(SubWindowKind::Moderate { member, ban }, cx);
    }

    pub fn open_profile_window(&mut self, field: ProfileField, cx: &mut Context<Self>) {
        if !self.can_edit_profile(field) {
            return;
        }
        self.profile_editor_rev += 1;
        self.notice = None;
        self.open_subwindow(SubWindowKind::Profile(field), cx);
    }

    pub fn open_poke_window(&mut self, member: MemberId, cx: &mut Context<Self>) {
        if !self.activity_supported()
            || !self
                .member(&member)
                .is_some_and(|u| self.me().is_some_and(|me| me.id != u.id))
        {
            return;
        }
        self.notice = None;
        self.open_subwindow(SubWindowKind::Poke(member), cx);
    }

    pub fn open_unlock_window(&mut self, id: ChannelId, cx: &mut Context<Self>) {
        self.notice = None;
        self.open_subwindow(SubWindowKind::Unlock(id), cx);
    }

    pub fn open_bulletin_window(&mut self, cx: &mut Context<Self>) {
        let Some(tools) = self.tools() else { return };
        self.read_announcement = tools.announcement.clone();
        self.bulletin_rev += 1;
        self.notice = None;
        self.open_subwindow(SubWindowKind::Bulletin, cx);
    }

    pub fn open_voice_list_window(&mut self, cx: &mut Context<Self>) {
        self.notice = None;
        self.open_subwindow(SubWindowKind::VoiceList, cx);
    }

    pub fn open_contacts_window(&mut self, cx: &mut Context<Self>) {
        self.notice = None;
        self.open_subwindow(SubWindowKind::Contacts, cx);
    }

    pub fn open_search_window(&mut self, cx: &mut Context<Self>) {
        if !self.can_search() {
            return;
        }
        self.notice = None;
        self.open_subwindow(SubWindowKind::Search, cx);
    }

    pub fn open_transfers_window(&mut self, cx: &mut Context<Self>) {
        self.notice = None;
        self.open_subwindow(SubWindowKind::Transfers, cx);
    }
}
