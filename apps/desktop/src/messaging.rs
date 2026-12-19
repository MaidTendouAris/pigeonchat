use crate::{
    view::{
        BLUE, BLUE_BG, Look, RED, RED_BG, action, badge, card, column, local_time, panel_scroll,
        row, secondary,
    },
    workspace::{FollowUp, Panel, Workspace},
};
use gpui_kit::{assets::IconName, component::Sizable, *};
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
    pub(crate) fn inform(&mut self, msg: String) {
        self.center.push(msg.clone());
        self.notice = Some(msg);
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
        self.text_room().is_some()
            && self.text_ready == self.text_room()
            && self.tools().is_some()
            && self.snapshot.as_ref().is_some_and(|s| s.chat.search)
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
        self.text_ready = None;
        self.text_loading = None;
        self.read_pending = None;
        if let Some(channel) = old {
            self.messages.remove(&channel);
            self.history_more.remove(&channel);
            self.request(Command::CloseText, None);
        }
        self.clear_room_cards();
        if let Some(channel) = self.text_room() {
            self.text_loading = Some(channel);
            self.request(
                Command::History {
                    channel,
                    before: None,
                },
                Some(FollowUp::Quiet),
            );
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
        if let Some(peer) = &self.private_active
            && let Some(chat) = self.private.get_mut(peer)
        {
            chat.unread = 0;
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
            .overflow_y_scroll()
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
            .children(self.whisper_banner())
            .children(self.poke_banner(cx))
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
            .children(self.center.entries.iter().map(|(at, body)| {
                card()
                    .gap_1()
                    .child(secondary(local_time(*at)))
                    .child(crate::i18n::system(body))
            }))
    }
    pub(crate) fn direct_view(&self, cx: &Context<Self>) -> Stateful<Div> {
        let state = self.snapshot.as_ref().unwrap();
        panel_scroll("directs", crate::i18n::tr("私聊"), cx)
            .child(secondary(crate::i18n::tr(
                "选择在线成员发送私聊消息或一对一文件。",
            )))
            .children(
                (!state.chat.direct)
                    .then(|| badge(crate::i18n::tr("服主未开启私聊消息"), RED, RED_BG)),
            )
            .children(
                (state.members.len() < 2).then(|| secondary(crate::i18n::tr("暂无其他在线成员"))),
            )
            .children(
                state
                    .members
                    .iter()
                    .filter(|m| m.id != state.me)
                    .enumerate()
                    .map(|(i, m)| {
                        let id = m.id.clone();
                        let unread = self.private.get(&id).map_or(0, |c| c.unread);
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
                                .small(),
                            )
                    }),
            )
    }
    pub(crate) fn emoji_picker(&self, cx: &Context<Self>) -> Div {
        let mut picker = row().gap_1().flex_wrap().px_3().py_2();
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
