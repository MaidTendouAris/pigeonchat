use crate::appearance::rgb;
use crate::scrolling::SmoothList as _;
use crate::{
    view::{
        BLUE, BLUE_BG, Look, RED, RED_BG, action, badge, card, column, local_time, panel_scroll,
        row, secondary,
    },
    workspace::{Panel, Workspace},
};
use gpui_kit::{
    assets::IconName,
    component::{Sizable, button::ButtonVariants, menu::ContextMenuExt},
    *,
};
use pigeon_protocol::{Command, TextState};
use std::collections::VecDeque;

#[derive(Default)]
pub(crate) struct Center {
    entries: VecDeque<(i64, String)>,
    pub unread: usize,
    pub previous: Panel,
}
impl Center {
    pub fn new(initial: Option<String>) -> Self {
        let mut result = Self::default();
        if let Some(msg) = initial {
            result.push(msg);
        }
        result
    }
    pub fn push(&mut self, message: String) {
        if self.entries.len() >= 100 {
            self.entries.pop_back();
        }
        self.entries.push_front((
            chrono::Utc::now().timestamp(),
            message.chars().take(1024).collect(),
        ));
        self.unread = (self.unread + 1).min(self.entries.len());
    }
}
impl Workspace {
    // Input validation is shown in the open form and never added to the notification history.
    pub(crate) fn form_error(&mut self, msg: String) {
        self.notice = Some(msg);
        self.notice_since = Some(std::time::Instant::now());
    }
    pub(crate) fn inform(&mut self, msg: String) {
        self.form_error(msg);
    }
    pub(crate) fn text_room(&self) -> Option<i64> {
        self.selected.filter(|id| {
            self.private_active.is_none()
                && self
                    .channel(*id)
                    .is_some_and(|v| v.channel.text_only && v.can_join)
        })
    }
    pub(crate) fn can_search(&self) -> bool {
        self.text_room().is_some() && self.text_ready == self.text_room() && self.tools().is_some()
    }
    pub(crate) fn apply_retention(&mut self, state: TextState) {
        let keep = |id: i64| id >= state.oldest && id <= state.latest;
        if let Some(log) = self.messages.get_mut(&state.channel) {
            log.retain(|id, _| keep(*id));
            if log.contains_key(&state.oldest) || state.latest == 0 {
                self.history_more.insert(state.channel, false);
            }
        }
        self.search
            .results
            .retain(|m| m.channel != state.channel || keep(m.id));
    }
    pub(crate) fn change_text(&mut self, old: Option<i64>) {
        self.search = Default::default();
        self.cache.close_room();
        self.motion.clear_live_messages();
        self.text_ready = None;
        self.text_loading = None;
        self.text_error = None;
        self.read_pending = None;
        if old.is_some() {
            self.request(Command::CloseText, None);
        }
        self.switch_room_files();
        if let Some(channel) = self.text_room() {
            self.load_history(channel, None);
        }
    }
    pub(crate) fn acknowledge_visible(&mut self) {
        if !self.focused {
            return;
        }
        if self.panel == Panel::Center {
            self.center.unread = 0;
        }
        if self.panel != Panel::Chat || self.new_below != 0 {
            return;
        }
        if let Some(peer) = self.private_active.clone() {
            if let Some(chat) = self.private.get_mut(&peer) {
                chat.unread = 0;
            }
            self.mark_direct_letters_read(&peer);
        }
        let Some(channel) = self.text_ready else {
            return;
        };
        if self.text_room() != Some(channel) {
            return;
        }
        if self.files.listed == Some(channel) && self.files.unread.remove(&channel).is_some() {
            self.request(
                pigeon_protocol::files::FileRequest::Seen {
                    room: channel,
                    marker: self.files.marker,
                }
                .into(),
                None,
            );
        }
        let Some(state) = self
            .snapshot
            .as_ref()
            .and_then(|s| s.unread.iter().find(|v| v.channel == channel))
        else {
            return;
        };
        let through = state.latest;
        if state.unread > 0
            // Coalesce bursts in active channels and retry a missed receipt.
            && self.read_pending.is_none_or(|(room, last, sent)| {
                room != channel || sent.elapsed() >= std::time::Duration::from_millis(
                    if last == through { 3000 } else { 500 }
                )
            })
            && self
                .messages
                .get(&channel)
                .is_some_and(|log| log.contains_key(&through))
        {
            self.read_pending = Some((channel, through, std::time::Instant::now()));
            self.request(Command::ReadText { channel, through }, None);
        }
    }
    pub(crate) fn toggle_center(&mut self) {
        if self.panel == Panel::Center {
            self.panel = std::mem::take(&mut self.center.previous);
        } else {
            self.recording = false;
            self.center.previous = std::mem::replace(&mut self.panel, Panel::Center);
            self.center.unread = 0;
        }
    }
    pub(crate) fn center_view(&self, cx: &Context<Self>) -> Stateful<Div> {
        column()
            .id("notifications")
            .flex_1()
            .min_h_0()
            .smooth_list(self, "notifications", cx)
            .p_4()
            .gap_3()
            .child(
                row()
                    .gap_3()
                    .child(
                        action(
                            "center-back",
                            crate::i18n::tr("返回"),
                            Look::Outline,
                            cx,
                            |this, _, _| this.toggle_center(),
                        )
                        .icon(IconName::ArrowLeft)
                        .small(),
                    )
                    .child(
                        div()
                            .flex_1()
                            .font_weight(FontWeight::BOLD)
                            .child(crate::i18n::tr("消息中心")),
                    )
                    .child(
                        action(
                            "clear-center",
                            crate::i18n::tr("清空记录"),
                            Look::Ghost,
                            cx,
                            |this, _, _| {
                                this.center.entries.clear();
                                this.center.unread = 0;
                                this.pokes.clear();
                            },
                        )
                        .small(),
                    ),
            )
            .children(self.voice_request_bar(cx))
            .children(self.whisper_banner().map(|bar| {
                crate::motion::enter(bar, "whisper-enter", crate::motion::EntranceStyle::Drop)
            }))
            .children(self.poke_banner(cx).map(|bar| {
                crate::motion::enter(bar, "poke-enter", crate::motion::EntranceStyle::Drop)
            }))
            .children(
                self.tools()
                    .filter(|t| !t.announcement.is_empty())
                    .map(|_| {
                        action(
                            "read-announcement",
                            crate::i18n::tr("查看公告"),
                            Look::Outline,
                            cx,
                            |this, w, cx| this.open_bulletin(w, cx),
                        )
                        .small()
                    }),
            )
            .children(
                self.center
                    .entries
                    .is_empty()
                    .then(|| secondary(crate::i18n::tr("暂无系统消息"))),
            )
            .children(
                self.center
                    .entries
                    .iter()
                    .enumerate()
                    .map(|(idx, (at, body))| {
                        card().gap_1().child(secondary(local_time(*at))).child(
                            div()
                                .id(("notice-body", idx))
                                .role(gpui_kit::Role::Label)
                                .aria_label(crate::i18n::system(body))
                                .aria_value(crate::i18n::system(body))
                                .child(crate::i18n::system(body)),
                        )
                    }),
            )
    }
    pub(crate) fn direct_view(&self, cx: &Context<Self>) -> Stateful<Div> {
        let state = self.snapshot.as_ref().unwrap();
        let can_offline = self.can_offline_direct();
        let mut extra_peers: Vec<(String, String)> = Vec::new();
        for (id, thread) in &self.private {
            let is_online = state.members.iter().any(|m| m.id == *id);
            let is_in_offline = self
                .tools()
                .is_some_and(|t| t.offline.iter().any(|u| u.id == *id));
            if !is_online && !is_in_offline {
                extra_peers.push((id.clone(), thread.name.clone()));
            }
        }
        for letter in &self.letters {
            let is_online = state.members.iter().any(|m| m.id == letter.sender);
            let is_in_offline = self
                .tools()
                .is_some_and(|t| t.offline.iter().any(|u| u.id == letter.sender));
            if !is_online
                && !is_in_offline
                && !extra_peers.iter().any(|(id, _)| id == &letter.sender)
            {
                extra_peers.push((letter.sender.clone(), letter.name.clone()));
            }
        }
        let has_offline_dir = self
            .tools()
            .is_some_and(|t| !t.offline.is_empty() && t.mail_days > 0);
        panel_scroll(self, "directs", crate::i18n::tr("私聊"), cx)
            .child(secondary(if can_offline {
                crate::i18n::tr("选择成员发起私聊或一对一文件；对方离线时自动转为离线留言。")
            } else {
                crate::i18n::tr("选择在线成员发送私聊消息或一对一文件。")
            }))
            .children(
                (!state.chat.direct && !can_offline)
                    .then(|| badge(crate::i18n::tr("服主未开启私聊消息"), RED, RED_BG)),
            )
            .children(
                (state.members.len() < 2 && !has_offline_dir && extra_peers.is_empty())
                    .then(|| secondary(crate::i18n::tr("暂无其他在线成员"))),
            )
            .children(
                state
                    .members
                    .iter()
                    .filter(|m| m.id != state.me)
                    .enumerate()
                    .map(|(i, m)| {
                        let id = m.id.clone();
                        let unread = self.direct_unread_for(&id);
                        let file = id.clone();
                        row()
                            .gap_2()
                            .flex_wrap()
                            .child(self.avatars.member(m, 32.))
                            .child(div().min_w_0().flex_1().truncate().child(m.name.clone()))
                            .children(
                                (unread > 0).then(|| badge(unread.to_string(), BLUE, BLUE_BG)),
                            )
                            .child(
                                action(
                                    ("start-direct", i),
                                    crate::i18n::tr("私聊"),
                                    Look::Soft,
                                    cx,
                                    move |this, w, cx| this.open_direct(id.clone(), w, cx),
                                )
                                .accessibility_label(localized!(
                                    "私聊 {}，{unread} 条未读",
                                    "Message {}, {unread} unread",
                                    m.name
                                ))
                                .small(),
                            )
                            .child(
                                action(
                                    ("direct-file", i),
                                    crate::i18n::tr("发送文件"),
                                    Look::Outline,
                                    cx,
                                    move |this, w, cx| {
                                        this.open_direct(file.clone(), w, cx);
                                        if let Some(reason) = this.file_block() {
                                            this.inform(reason.into());
                                        } else {
                                            this.pick_files(w, cx);
                                        }
                                    },
                                )
                                .accessibility_label(localized!(
                                    "发送文件给 {}",
                                    "Send file to {}",
                                    m.name
                                ))
                                .small(),
                            )
                    }),
            )
            .children((!extra_peers.is_empty()).then(|| {
                let mut list = column()
                    .gap_1()
                    .pt_3()
                    .child(secondary(crate::i18n::tr("离线会话")).font_weight(FontWeight::BOLD));
                for (id, name) in extra_peers {
                    let unread = self.direct_unread_for(&id);
                    let open_id = id.clone();
                    let label = if unread > 0 {
                        localized!(
                            "私聊 {name}，{unread} 条未读",
                            "Message {name}, {unread} unread"
                        )
                    } else {
                        localized!("私聊 {name}（离线）", "Message {name} (offline)")
                    };
                    list = list.child(
                        gpui_kit::component::button::Button::new(SharedString::from(format!(
                            "direct-extra-{id}"
                        )))
                        .ghost()
                        .w_full()
                        .accessibility_label(label.clone())
                        .tooltip(label)
                        .child(
                            row()
                                .w_full()
                                .gap_2()
                                .child(crate::view::icon(
                                    IconName::MessagesSquare,
                                    crate::view::DIM,
                                    15.,
                                ))
                                .child(div().flex_1().min_w_0().truncate().child(name))
                                .children(
                                    (unread > 0).then(|| badge(unread.to_string(), BLUE, BLUE_BG)),
                                ),
                        )
                        .on_click(cx.listener(move |this, _, w, cx| {
                            this.open_direct(open_id.clone(), w, cx);
                            cx.notify();
                        })),
                    );
                }
                list
            }))
            .children(self.offline_rows(cx))
    }

    pub(crate) fn offline_rows(&self, cx: &Context<Self>) -> Option<Div> {
        let tools = self.tools()?;
        if tools.offline.is_empty() || tools.mail_days == 0 {
            return None;
        }
        let now = chrono::Utc::now().timestamp();
        let mut list = column().gap_1().pt_3().child(
            secondary(localized!("离线 · {}", "Offline · {}", tools.offline.len()))
                .font_weight(FontWeight::BOLD),
        );
        for member in &tools.offline {
            let id = member.id.clone();
            let menu_id = id.clone();
            let model = cx.weak_entity();
            let name = member.name.clone();
            let unread = self.direct_unread_for(&id);
            let last_seen = format_last_seen_ago(member.last_seen, now);
            let label = match (unread > 0, last_seen.as_deref()) {
                (true, Some(seen)) => localized!(
                    "私聊 {name}（离线 · {seen}，{unread} 条未读）",
                    "Message {name} (offline · {seen}, {unread} unread)"
                ),
                (true, None) => localized!(
                    "私聊 {name}（离线留言，{unread} 条未读）",
                    "Message {name} (offline, {unread} unread)"
                ),
                (false, Some(seen)) => localized!(
                    "私聊 {name}（离线 · {seen}）",
                    "Message {name} (offline · {seen})"
                ),
                (false, None) => {
                    localized!("私聊 {name}（离线留言）", "Message {name} (offline)")
                }
            };
            list = list.child(
                div()
                    .id(SharedString::from(format!("offline-row-{id}")))
                    .w_full()
                    .child(
                        gpui_kit::component::button::Button::new(SharedString::from(format!(
                            "offline-{id}"
                        )))
                        .ghost()
                        .w_full()
                        .accessibility_label(label.clone())
                        .tooltip(label)
                        .child(
                            row()
                                .w_full()
                                .gap_2()
                                .child(crate::view::icon(
                                    IconName::MessagesSquare,
                                    crate::view::DIM,
                                    15.,
                                ))
                                .child(div().flex_1().min_w_0().truncate().child(name.clone()))
                                .children(last_seen.map(|seen| {
                                    div()
                                        .id(SharedString::from(format!("offline-seen-{id}")))
                                        .test_support()
                                        .aria_label(seen.clone())
                                        .flex_shrink_0()
                                        .text_size(px(11.))
                                        .text_color(rgb(crate::view::DIM))
                                        .child(seen)
                                }))
                                .children(
                                    (unread > 0).then(|| badge(unread.to_string(), BLUE, BLUE_BG)),
                                ),
                        )
                        .on_click(cx.listener(move |this, _, w, cx| {
                            this.open_direct(id.clone(), w, cx);
                            cx.notify();
                        })),
                    )
                    .test_support()
                    .context_menu(move |menu, w, cx| {
                        crate::menus::offline_member_menu(menu, &model, &menu_id, w, cx)
                    }),
            );
        }
        Some(list)
    }

    pub(crate) fn emoji_picker(&self, cx: &Context<Self>) -> Div {
        let mut picker = row()
            .gap_1()
            .flex_wrap()
            .px_3()
            .py_2()
            .mx_3()
            .mb_1()
            .rounded_lg()
            .shadow_md()
            .border_1()
            .border_color(rgb(crate::view::LINE))
            .bg(rgb(crate::view::PAPER));
        for (i,emoji) in "😀 😄 😂 🥹 😅 😎 😍 🤣 🤔 😭 😡 😴 🥳 😱 🙏 💪 👍 👎 👏 🤝 🫡 🫶 ❤️ 💔 🔥 ✨ 🎉 🚀 🎮 👀 ✅ ❌ 💯 🕊️ 🐱 🍻".split_whitespace().enumerate(){
            picker=picker.child(action(("emoji",i),emoji,Look::Ghost,cx,move|this,w,cx|{
                this.fields.compose.update(cx,|input,cx|input.insert(emoji,w,cx));
                this.fields.compose.read(cx).focus_handle(cx).focus(w,cx);
                this.emoji=false;
            }).small());
        }
        picker
    }
}

/// Infer a human-readable relative "last seen ago" label from a server-synced
/// Unix timestamp (seconds). Finest granularity is minutes; timestamps older
/// than 7 days (`LAST_SEEN_MAX_SECS`) or absent return `None`.
pub(crate) fn format_last_seen_ago(last_seen: Option<i64>, now: i64) -> Option<String> {
    let seen = last_seen.filter(|&ts| ts > 0)?;
    let elapsed = now.saturating_sub(seen);
    if elapsed > pigeon_protocol::LAST_SEEN_MAX_SECS {
        return None;
    }
    if elapsed < 60 {
        return Some(crate::i18n::tr("1分钟内").to_owned());
    }
    if elapsed < 3_600 {
        let minutes = elapsed / 60;
        return Some(localized!("{minutes}分钟前", "{minutes}m ago"));
    }
    if elapsed < 86_400 {
        let hours = elapsed / 3_600;
        return Some(localized!("{hours}小时前", "{hours}h ago"));
    }
    let days = (elapsed / 86_400).min(pigeon_protocol::LAST_SEEN_MAX_DAYS);
    Some(localized!("{days}天前", "{days}d ago"))
}

#[cfg(test)]
mod tests {
    use super::format_last_seen_ago;

    #[test]
    fn last_seen_relative_formatting_respects_boundaries_and_seven_day_cap() {
        crate::i18n::apply(pigeon_client::Language::SimplifiedChinese);
        let now = 1_800_000_000i64;
        assert_eq!(format_last_seen_ago(None, now), None);
        assert_eq!(format_last_seen_ago(Some(0), now), None);
        // Minor clock skew (server timestamp slightly ahead) clamps to < 1 minute.
        assert_eq!(
            format_last_seen_ago(Some(now + 15), now).as_deref(),
            Some("1分钟内")
        );
        assert_eq!(
            format_last_seen_ago(Some(now), now).as_deref(),
            Some("1分钟内")
        );
        assert_eq!(
            format_last_seen_ago(Some(now - 59), now).as_deref(),
            Some("1分钟内")
        );
        assert_eq!(
            format_last_seen_ago(Some(now - 60), now).as_deref(),
            Some("1分钟前")
        );
        assert_eq!(
            format_last_seen_ago(Some(now - 59 * 60 - 59), now).as_deref(),
            Some("59分钟前")
        );
        assert_eq!(
            format_last_seen_ago(Some(now - 60 * 60), now).as_deref(),
            Some("1小时前")
        );
        assert_eq!(
            format_last_seen_ago(Some(now - 23 * 3_600 - 3_599), now).as_deref(),
            Some("23小时前")
        );
        assert_eq!(
            format_last_seen_ago(Some(now - 24 * 3_600), now).as_deref(),
            Some("1天前")
        );
        assert_eq!(
            format_last_seen_ago(Some(now - 6 * 86_400 - 10), now).as_deref(),
            Some("6天前")
        );
        assert_eq!(
            format_last_seen_ago(Some(now - 7 * 86_400), now).as_deref(),
            Some("7天前")
        );
        assert_eq!(format_last_seen_ago(Some(now - 7 * 86_400 - 1), now), None);

        crate::i18n::apply(pigeon_client::Language::English);
        assert_eq!(
            format_last_seen_ago(Some(now - 10), now).as_deref(),
            Some("<1m ago")
        );
        assert_eq!(
            format_last_seen_ago(Some(now - 180), now).as_deref(),
            Some("3m ago")
        );
        assert_eq!(
            format_last_seen_ago(Some(now - 7_200), now).as_deref(),
            Some("2h ago")
        );
        assert_eq!(
            format_last_seen_ago(Some(now - 4 * 86_400), now).as_deref(),
            Some("4d ago")
        );
        crate::i18n::apply(pigeon_client::Language::SimplifiedChinese);
    }
}
