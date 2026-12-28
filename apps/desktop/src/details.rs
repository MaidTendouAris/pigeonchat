use crate::appearance::rgb;
use crate::scrolling::SmoothList as _;
use crate::{
    menus,
    view::{
        BLUE, BLUE_BG, CLOUD, GREEN, GREEN_BG, LINE, Look, MUTED, action, badge, card, column,
        icon, lifetime_name, role_name, row, secondary, section_title,
    },
    workspace::{FollowUp, Workspace},
};
use gpui_kit::{assets::IconName, component::Sizable, *};
use pigeon_protocol::{ChannelId, ChannelView, Command};

impl Workspace {
    pub fn channel_preview(&self, id: ChannelId, cx: &Context<Self>) -> Stateful<Div> {
        column()
            .id("channel-preview")
            .flex_1()
            .min_h_0()
            .smooth_list(self, "channel-preview", cx)
            .px_4()
            .py_3()
            .children(self.channel(id).map(|room| self.channel_summary(room, cx)))
    }

    fn channel_summary(&self, view: &ChannelView, cx: &Context<Self>) -> Div {
        let room = &view.channel;
        let subscribed = self.shows_channel_members(room.id);
        let displayed = self
            .snapshot
            .iter()
            .flat_map(|state| &state.members)
            .filter(|member| subscribed && member.room == Some(room.id));
        let count = displayed.clone().count();
        let path = menus::channel_path(self, room.id);
        let mute = self.current_room() == Some(room.id)
            && self.me().is_some_and(|member| member.server_muted);
        let summary = card()
            .gap_2()
            .child(section_title(IconName::Hash, crate::i18n::tr("概览")))
            .child(property(crate::i18n::tr("频道路径"), path))
            .child(property(crate::i18n::tr("频道 ID"), room.id.to_string()))
            .children(self.locked(room.id).then(|| {
                property(
                    crate::i18n::tr("加入条件"),
                    crate::i18n::tr("需要频道密码").into(),
                )
            }))
            .children(room.category.then(|| {
                property(
                    crate::i18n::tr("用途"),
                    crate::i18n::tr("频道分组，可展开查看子频道").into(),
                )
            }))
            .child(property(
                crate::i18n::tr("话题"),
                if room.topic.is_empty() {
                    "—".into()
                } else {
                    room.topic.clone()
                },
            ))
            .child(property(
                crate::i18n::tr("人数上限"),
                if room.capacity == 0 {
                    crate::i18n::tr("不限").into()
                } else {
                    room.capacity.to_string()
                },
            ))
            .children(self.activity_supported().then(|| {
                property(
                    crate::i18n::tr("频道类型"),
                    lifetime_name(room.lifetime).into(),
                )
            }))
            .children(
                (!room.description.is_empty())
                    .then(|| property(crate::i18n::tr("频道简介"), room.description.clone())),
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
                    .child(permission(crate::i18n::tr("查看"), true))
                    .child(permission(crate::i18n::tr("加入"), view.can_join))
                    .child(permission(crate::i18n::tr("发言"), view.can_speak && !mute))
                    .child(permission(crate::i18n::tr("发送消息"), view.can_chat)),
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
                (subscribed && count == 0).then(|| secondary(crate::i18n::tr("频道当前无人"))),
            )
            .children(displayed.map(|member| {
                let id = member.id.clone();
                row()
                    .gap_2()
                    .child(self.avatars.member(member, 26.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(member.name.clone()),
                    )
                    .child(secondary(role_name(member.role)))
                    .child(
                        action(
                            SharedString::from(format!("room-info-{id}")),
                            crate::i18n::tr("查看"),
                            Look::Ghost,
                            cx,
                            move |this, _, cx| this.show_member(id.clone(), cx),
                        )
                        .small(),
                    )
            }));
        column()
            .w_full()
            .max_w(px(800.))
            .gap_3()
            .child(summary)
            .child(permissions)
            .child(occupants)
    }

    pub fn voice_request_bar(&self, cx: &Context<Self>) -> Option<Div> {
        let (member, channel) = self.voice_requests.iter().find_map(|(id, channel)| {
            self.member(id)
                .filter(|member| self.can_manage(member))
                .map(|member| (member, *channel))
        })?;
        let target = member.id.clone();
        let dismiss = member.id.clone();
        let text = localized!(
            "{} 在「{}」申请发言",
            "{} wants to speak in {}",
            member.name,
            menus::channel_path(self, channel)
        );
        Some(
            row()
                .flex_shrink_0()
                .px_3()
                .py_1()
                .gap_2()
                .bg(rgb(BLUE_BG))
                .border_b_1()
                .border_color(rgb(LINE))
                .child(icon(IconName::Hand, BLUE, 15.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(13.))
                        .child(text),
                )
                .child(
                    action(
                        "approve-voice",
                        crate::i18n::tr("允许发言"),
                        Look::Soft,
                        cx,
                        move |this, _, _| {
                            this.request(
                                Command::GrantVoice {
                                    member: target.clone(),
                                    channel,
                                    granted: true,
                                },
                                Some(FollowUp::Generic),
                            );
                        },
                    )
                    .small(),
                )
                .child(
                    action(
                        "dismiss-voice",
                        crate::i18n::tr("忽略"),
                        Look::Ghost,
                        cx,
                        move |this, _, _| {
                            this.voice_requests.remove(&dismiss);
                        },
                    )
                    .small(),
                ),
        )
    }
}

fn property(label: &'static str, value: String) -> Div {
    row()
        .items_start()
        .gap_3()
        .child(secondary(label).w(px(88.)).flex_shrink_0())
        .child(div().flex_1().min_w_0().text_size(px(13.)).child(value))
}

fn permission(action: &str, allowed: bool) -> Div {
    let state = if allowed {
        crate::i18n::tr("允许")
    } else {
        crate::i18n::tr("受限")
    };
    badge(
        format!("{action} · {state}"),
        if allowed { GREEN } else { MUTED },
        if allowed { GREEN_BG } else { CLOUD },
    )
}
