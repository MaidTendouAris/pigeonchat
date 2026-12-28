use crate::{
    view::{BLUE, DIM, column, icon, role_name, row, secondary},
    workspace::{FollowUp, ProfileField, Workspace},
};
use gpui_kit::{
    assets::IconName,
    component::{
        Sizable,
        button::{Button, ButtonVariants},
        menu::{DropdownMenu, PopupMenu, PopupMenuItem},
        slider::{Slider, SliderEvent, SliderState},
    },
    *,
};
use pigeon_protocol::{ChannelId, ChannelOrder, Command, MemberId, Role};
use uuid::Uuid;

fn item(
    model: &WeakEntity<Workspace>,
    label: impl Into<SharedString>,
    symbol: IconName,
    handler: impl Fn(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
) -> PopupMenuItem {
    let model = model.clone();
    PopupMenuItem::new(label)
        .icon(icon(symbol, DIM, 15.))
        .on_click(move |_, window, cx| {
            let _ = model.update(cx, |workspace, cx| {
                handler(workspace, window, cx);
                cx.notify();
            });
        })
}

fn command(
    model: &WeakEntity<Workspace>,
    label: impl Into<SharedString>,
    symbol: IconName,
    command: Command,
) -> PopupMenuItem {
    item(model, label, symbol, move |this, _, _| {
        this.request(command.clone(), Some(FollowUp::Generic));
    })
}

pub fn server_menu(
    menu: PopupMenu,
    model: &WeakEntity<Workspace>,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let Some(entity) = model.upgrade() else {
        return menu;
    };
    let workspace = entity.read(cx);
    let Some(state) = &workspace.snapshot else {
        return menu;
    };
    let admin = workspace.admin();
    let mut menu = menu
        .label(state.server.clone())
        .item(item(
            model,
            crate::i18n::tr("展开全部频道"),
            IconName::ChevronsDown,
            |this, w, cx| this.expand_branch(None, true, w, cx),
        ))
        .item(item(
            model,
            crate::i18n::tr("折叠全部频道"),
            IconName::ChevronsUp,
            |this, w, cx| this.expand_branch(None, false, w, cx),
        ));
    if admin {
        menu = menu
            .separator()
            .item(item(
                model,
                crate::i18n::tr("新建频道…"),
                IconName::Plus,
                |this, w, cx| this.edit_room(None, None, w, cx),
            ))
            .item(item(
                model,
                crate::i18n::tr("管理封禁"),
                IconName::Shield,
                |this, _, cx| {
                    this.open_bans_window(cx);
                },
            ));
        if workspace.channel_management_supported() {
            menu = menu.item(item(
                model,
                crate::i18n::tr("新建频道分组…"),
                IconName::FolderPlus,
                |this, w, cx| {
                    this.new_channel_group(w, cx);
                },
            ));
        }
    }
    menu = menu.separator().item(item(
        model,
        crate::i18n::tr("本机联系人"),
        IconName::Star,
        |this, _, cx| this.open_contacts_window(cx),
    ));
    let bookmarked = workspace
        .profile
        .bookmarks
        .iter()
        .any(|bookmark| bookmark.address == workspace.profile.address);
    menu = menu.item(item(
        model,
        if bookmarked {
            crate::i18n::tr("编辑服务器书签")
        } else {
            crate::i18n::tr("加入服务器书签")
        },
        IconName::Bookmark,
        |this, w, cx| this.bookmark(w, cx),
    ));
    menu.item(item(
        model,
        crate::i18n::tr("当前服务器设置"),
        IconName::Settings,
        |this, _, cx| this.open_server_settings(cx),
    ))
    .item(item(
        model,
        crate::i18n::tr("断开连接"),
        IconName::Unplug,
        |this, w, cx| this.disconnect(w, cx),
    ))
}

pub fn channel_menu(
    menu: PopupMenu,
    model: &WeakEntity<Workspace>,
    id: ChannelId,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let Some(entity) = model.upgrade() else {
        return menu;
    };
    let workspace = entity.read(cx);
    let Some(view) = workspace.channel(id) else {
        return menu;
    };
    let current = workspace.current_room() == Some(id);
    let branch = workspace.channel_branch(Some(id));
    let has_children = branch.len() > 1;
    let subscribed = workspace.channel_subscribed(id);
    let mut menu = menu.label(view.channel.name.clone()).item(
        item(
            model,
            if current {
                crate::i18n::tr("返回当前频道")
            } else {
                crate::i18n::tr("切换到频道")
            },
            IconName::LogIn,
            move |this, w, cx| {
                this.select_channel(id, w, cx);
                if this.current_room() != Some(id) {
                    this.join(id, w, cx);
                }
            },
        )
        .disabled(!current && !view.can_join),
    );
    if current {
        menu = menu.item(item(
            model,
            crate::i18n::tr("退出语音频道"),
            IconName::LogOut,
            |this, _, _| {
                this.leave_voice();
            },
        ));
    }
    menu = menu
        .item(item(
            model,
            crate::i18n::tr("频道信息与权限"),
            IconName::Info,
            move |this, _, cx| {
                this.open_channel_info_window(id, cx);
            },
        ))
        .separator()
        .item(item(
            model,
            if subscribed {
                crate::i18n::tr("取消订阅频道")
            } else {
                crate::i18n::tr("订阅频道")
            },
            if subscribed {
                IconName::BellOff
            } else {
                IconName::Bell
            },
            move |this, _, _| this.set_subscription(id, false, !subscribed),
        ));
    if has_children {
        menu = menu
            .item(item(
                model,
                crate::i18n::tr("订阅频道树"),
                IconName::Bell,
                move |this, _, _| {
                    this.set_subscription(id, true, true);
                },
            ))
            .item(item(
                model,
                crate::i18n::tr("取消订阅频道树"),
                IconName::BellOff,
                move |this, _, _| {
                    this.set_subscription(id, true, false);
                },
            ))
            .separator()
            .item(item(
                model,
                crate::i18n::tr("展开子频道"),
                IconName::ChevronsDown,
                move |this, w, cx| this.expand_branch(Some(id), true, w, cx),
            ))
            .item(item(
                model,
                crate::i18n::tr("折叠子频道"),
                IconName::ChevronsUp,
                move |this, w, cx| this.expand_branch(Some(id), false, w, cx),
            ));
    }
    if view.can_join && view.channel.text_only {
        menu = menu.item(item(
            model,
            crate::i18n::tr("设为书签默认文字频道"),
            IconName::Bookmark,
            move |this, _, _| {
                this.bookmark_default_channel(id);
            },
        ));
    }
    if workspace.admin() {
        let management = workspace.channel_management_supported();
        let last_text = workspace.would_delete_last_text_channel(id);
        menu = menu
            .separator()
            .item(item(
                model,
                crate::i18n::tr("编辑频道…"),
                IconName::Pencil,
                move |this, w, cx| this.edit_room(Some(id), None, w, cx),
            ))
            .item(
                item(
                    model,
                    if has_children && management {
                        crate::i18n::tr("删除频道及子频道…")
                    } else {
                        crate::i18n::tr("删除频道…")
                    },
                    IconName::Trash,
                    move |this, w, cx| this.confirm_channel_delete(id, w, cx),
                )
                .disabled((has_children && !management) || last_text),
            );
        menu = menu
            .item(item(
                model,
                crate::i18n::tr("新建子频道…"),
                IconName::FolderPlus,
                move |this, w, cx| this.edit_room(None, Some(id), w, cx),
            ))
            .item(item(
                model,
                crate::i18n::tr("新建顶级频道…"),
                IconName::Plus,
                |this, w, cx| this.edit_room(None, None, w, cx),
            ));
        if management {
            let model = model.clone();
            let mut visible_siblings = workspace
                .snapshot
                .iter()
                .flat_map(|state| &state.channels)
                .filter(|other| other.channel.parent == view.channel.parent);
            let has_earlier = visible_siblings
                .clone()
                .next()
                .is_some_and(|other| other.channel.id != id);
            let has_later = visible_siblings
                .next_back()
                .is_some_and(|other| other.channel.id != id);
            menu = menu.submenu_with_icon(
                Some(icon(IconName::ArrowDownUp, DIM, 15.)),
                crate::i18n::tr("频道排序"),
                window,
                cx,
                move |menu, _, _| {
                    [
                        (
                            crate::i18n::tr("移到最前"),
                            ChannelOrder::First,
                            has_earlier,
                            IconName::ChevronsUp,
                        ),
                        (
                            crate::i18n::tr("上移"),
                            ChannelOrder::Up,
                            has_earlier,
                            IconName::ChevronUp,
                        ),
                        (
                            crate::i18n::tr("下移"),
                            ChannelOrder::Down,
                            has_later,
                            IconName::ChevronDown,
                        ),
                        (
                            crate::i18n::tr("移到最后"),
                            ChannelOrder::Last,
                            has_later,
                            IconName::ChevronsDown,
                        ),
                    ]
                    .into_iter()
                    .fold(menu, |menu, (label, direction, enabled, symbol)| {
                        menu.item(
                            item(&model, label, symbol, move |this, _, _| {
                                this.order_channel(id, direction);
                            })
                            .disabled(!enabled),
                        )
                    })
                },
            );
        }
    }
    menu
}

/// Shared by the member context menu and the member details window.
pub(super) struct MemberVolume {
    workspace: WeakEntity<Workspace>,
    member: MemberId,
    state: Entity<SliderState>,
    dragging: bool,
}

impl MemberVolume {
    pub(super) fn new(workspace: &Entity<Workspace>, id: &str, cx: &mut App) -> Entity<Self> {
        let volume = workspace.read(cx).contact(id).map_or(100, |c| c.volume());
        cx.new(|cx| {
            let state = cx.new(|_| {
                SliderState::new()
                    .min(0.)
                    .max(300.)
                    .step(1.)
                    .default_value(f32::from(volume))
            });
            cx.subscribe(&state, |this: &mut Self, _, event, cx| {
                let value = match event {
                    SliderEvent::Change(v) | SliderEvent::Release(v) => v.start().round() as u16,
                };
                this.dragging = matches!(event, SliderEvent::Change(_));
                let _ = this.workspace.update(cx, |ws, cx| {
                    if this.dragging {
                        if let Some(member) = ws.member(&this.member) {
                            ws.audio.preview_member_volume(member.voice_id, value);
                        }
                    } else {
                        ws.set_member_volume(&this.member, value);
                        cx.notify();
                    }
                });
                cx.notify();
            })
            .detach();
            cx.observe(workspace, |_, _, cx| cx.notify()).detach();
            cx.on_release(|this: &mut Self, cx| {
                if this.dragging {
                    let _ = this.workspace.update(cx, |ws, _| ws.refresh_audio());
                }
            })
            .detach();
            Self {
                workspace: workspace.downgrade(),
                member: id.to_owned(),
                state,
                dragging: false,
            }
        })
    }
}

impl Render for MemberVolume {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let contact = self
            .workspace
            .upgrade()
            .and_then(|ws| ws.read(cx).contact(&self.member).cloned())
            .unwrap_or_default();
        if !self.dragging && self.state.read(cx).value().start() != f32::from(contact.volume()) {
            self.state.update(cx, |s, cx| {
                s.set_value(f32::from(contact.volume()), window, cx)
            });
        }
        let label = crate::i18n::tr("本机播放音量");
        let value = self.state.read(cx).value().start();
        column()
            .id("member-volume-control")
            .w_full()
            .py_1()
            .gap_1()
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(
                row()
                    .justify_between()
                    .child(label)
                    .child(secondary(format!("{value:.0}%"))),
            )
            .child(
                div().id("member-volume").w_full().child(
                    Slider::new(&self.state)
                        .accessibility_label(label)
                        .disabled(contact.muted),
                ),
            )
            .child(
                row()
                    .justify_between()
                    .child(secondary("0%"))
                    .child(secondary("300%")),
            )
    }
}

pub fn member_menu(
    menu: PopupMenu,
    model: &WeakEntity<Workspace>,
    id: &str,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let Some(entity) = model.upgrade() else {
        return menu;
    };
    let workspace = entity.read(cx);
    let (Some(member), Some(me)) = (workspace.member(id), workspace.me()) else {
        return menu;
    };
    let details = member.id.clone();
    let info = item(
        model,
        crate::i18n::tr("成员与连接信息"),
        IconName::Info,
        move |this, _, cx| this.show_member(details.clone(), cx),
    );
    let mut menu = menu.label(member.name.clone());
    let supports_activity = workspace.activity_supported();
    if me.id == member.id {
        if workspace.member_tools() {
            let channel = member.room;
            let can_speak = channel
                .and_then(|id| workspace.channel(id))
                .is_some_and(|room| room.can_speak);
            menu = menu
                .item(item(
                    model,
                    crate::i18n::tr("更改昵称…"),
                    IconName::Pencil,
                    |this, w, cx| this.edit_profile(ProfileField::Nickname, w, cx),
                ))
                .item(item(
                    model,
                    crate::i18n::tr("修改简介…"),
                    IconName::FileText,
                    |this, w, cx| this.edit_profile(ProfileField::Description, w, cx),
                ))
                .item(item(
                    model,
                    crate::i18n::tr("设置头像…"),
                    IconName::Image,
                    |this, w, cx| this.choose_avatar(w, cx),
                ))
                .item(
                    command(
                        model,
                        crate::i18n::tr("移除头像"),
                        IconName::ImageOff,
                        Command::SetAvatar { avatar: None },
                    )
                    .disabled(member.avatar.is_none()),
                )
                .item(
                    item(
                        model,
                        crate::i18n::tr("申请发言权限"),
                        IconName::Hand,
                        move |this, _, _| {
                            if let Some(channel) = channel {
                                this.request(
                                    Command::RequestVoice { channel },
                                    Some(FollowUp::VoiceRequested),
                                );
                            }
                        },
                    )
                    .disabled(channel.is_none() || can_speak || member.server_muted),
                )
                .separator();
        }
        if supports_activity {
            menu = menu.item(item(
                model,
                if member.away.is_some() {
                    crate::i18n::tr("编辑离开留言…")
                } else {
                    crate::i18n::tr("设置离开状态…")
                },
                IconName::Clock,
                |this, w, cx| this.edit_profile(ProfileField::Away, w, cx),
            ));
            if member.away.is_some() {
                menu = menu.item(command(
                    model,
                    crate::i18n::tr("恢复在线状态"),
                    IconName::UserRound,
                    Command::SetAway { message: None },
                ));
            }
            menu = menu.separator();
        }
        return menu
            .item(item(
                model,
                if workspace.mic_muted {
                    crate::i18n::tr("打开麦克风")
                } else {
                    crate::i18n::tr("关闭麦克风")
                },
                IconName::Mic,
                |this, _, _| {
                    this.toggle_mic();
                },
            ))
            .item(item(
                model,
                if workspace.deafened {
                    crate::i18n::tr("解除耳机静音")
                } else {
                    crate::i18n::tr("耳机静音")
                },
                IconName::Headphones,
                |this, _, _| {
                    this.deafened = !this.deafened;
                    this.audio_flags();
                },
            ))
            .separator()
            .item(info);
    }

    let private = member.id.clone();
    let poke = member.id.clone();
    let mute = member.id.clone();
    let locally_muted = workspace.locally_muted(id);
    let moderator = workspace.can_manage(member);
    let mut destinations = Vec::new();
    if moderator {
        destinations = workspace
            .snapshot
            .iter()
            .flat_map(|state| &state.channels)
            .filter(|view| {
                view.can_join
                    && !view.channel.text_only
                    && !workspace.locked(view.channel.id)
                    && Some(view.channel.id) != member.room
            })
            .map(|view| (view.channel.id, channel_path(workspace, view.channel.id)))
            .collect();
    }
    let member = member.clone();
    let my_role = me.role;
    let requested = member
        .room
        .is_some_and(|room| workspace.voice_requests.get(id) == Some(&room));
    let supports_voice = workspace.member_tools();
    menu = menu.item(item(
        model,
        crate::i18n::tr("发送私聊"),
        IconName::MessagesSquare,
        move |this, w, cx| this.open_direct(private.clone(), w, cx),
    ));
    if supports_activity {
        menu = menu.item(item(
            model,
            crate::i18n::tr("戳一戳…"),
            IconName::Bell,
            move |this, w, cx| this.open_poke(poke.clone(), w, cx),
        ));
    }
    let contact_id = member.id.clone();
    menu = menu.item(item(
        model,
        if workspace.contact(id).is_some_and(|c| c.favorite) {
            crate::i18n::tr("取消收藏联系人")
        } else {
            crate::i18n::tr("收藏联系人")
        },
        IconName::Star,
        move |this, _, _| this.toggle_favorite(&contact_id),
    ));
    if let Some(tools) = workspace.tools() {
        let voice = member.voice_id;
        if my_role >= Role::Member && tools.receivers.contains(&voice) {
            let selected = tools.targets.voices.contains(&voice);
            menu = menu.item(
                item(
                    model,
                    if selected {
                        crate::i18n::tr("移出喊话名单")
                    } else {
                        crate::i18n::tr("加入喊话名单")
                    },
                    IconName::Radio,
                    move |this, _, _| this.toggle_target(Some(voice)),
                )
                .disabled(workspace.wants_targets()),
            );
        }
        if moderator {
            let enabled = tools.priority.contains(&voice);
            menu = menu.item(command(
                model,
                if enabled {
                    crate::i18n::tr("取消优先发言")
                } else {
                    crate::i18n::tr("设为优先发言")
                },
                IconName::Megaphone,
                Command::SetPriority {
                    member: member.id.clone(),
                    enabled: !enabled,
                },
            ));
        }
    }
    menu = menu
        .item(item(
            model,
            if locally_muted {
                crate::i18n::tr("解除本机静音")
            } else {
                crate::i18n::tr("仅在本机静音")
            },
            IconName::VolumeX,
            move |this, _, _| this.toggle_member_mute(&mute),
        ))
        .item({
            let volume = MemberVolume::new(&entity, id, cx);
            PopupMenuItem::element(move |_, _| div().w(px(196.)).child(volume.clone()))
                .accessibility_label(crate::i18n::tr("本机播放音量"))
        });
    if moderator {
        menu = menu.separator();
        if !destinations.is_empty() {
            let move_model = model.clone();
            let move_member = member.id.clone();
            menu = menu.submenu_with_icon(
                Some(icon(IconName::ArrowRightLeft, DIM, 15.)),
                crate::i18n::tr("移动到频道"),
                window,
                cx,
                move |menu, _, _| {
                    destinations
                        .iter()
                        .fold(menu.scrollable(true), |menu, (room, label)| {
                            menu.item(command(
                                &move_model,
                                label.clone(),
                                IconName::Hash,
                                Command::Move {
                                    member: move_member.clone(),
                                    channel: *room,
                                },
                            ))
                        })
                },
            );
        }
        let role_model = model.clone();
        let role_member = member.id.clone();
        let current_role = member.role;
        menu = menu.submenu_with_icon(
            Some(icon(IconName::Shield, DIM, 15.)),
            crate::i18n::tr("设置服务器角色"),
            window,
            cx,
            move |menu, _, _| {
                [Role::Guest, Role::Member, Role::Admin]
                    .into_iter()
                    .filter(|role| *role < my_role)
                    .fold(menu, |menu, role| {
                        menu.item(
                            command(
                                &role_model,
                                role_name(role),
                                IconName::UserRound,
                                Command::SetRole {
                                    member: role_member.clone(),
                                    role,
                                },
                            )
                            .checked(role == current_role)
                            .disabled(role == current_role),
                        )
                    })
            },
        );
        if supports_voice
            && (requested || member.voice_granted)
            && let Some(channel) = member.room
        {
            menu = menu.item(
                command(
                    model,
                    if member.voice_granted {
                        crate::i18n::tr("收回临时发言权限")
                    } else {
                        crate::i18n::tr("允许本频道发言")
                    },
                    IconName::Hand,
                    Command::GrantVoice {
                        member: member.id.clone(),
                        channel,
                        granted: !member.voice_granted,
                    },
                )
                .disabled(member.server_muted),
            );
        }
        menu = menu.item(command(
            model,
            if member.server_muted {
                crate::i18n::tr("解除服务端禁麦")
            } else {
                crate::i18n::tr("服务端禁麦")
            },
            IconName::MicOff,
            Command::Mute {
                member: member.id.clone(),
                muted: !member.server_muted,
            },
        ));
        for (ban, label, symbol) in [
            (false, crate::i18n::tr("踢出服务器…"), IconName::LogOut),
            (true, crate::i18n::tr("封禁身份…"), IconName::Ban),
        ] {
            let member = member.id.clone();
            menu = menu.item(item(model, label, symbol, move |this, w, cx| {
                this.open_moderation(member.clone(), ban, w, cx)
            }));
        }
    }
    menu.separator().item(info)
}

pub fn offline_member_menu(
    menu: PopupMenu,
    model: &WeakEntity<Workspace>,
    id: &str,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let Some(entity) = model.upgrade() else {
        return menu;
    };
    let workspace = entity.read(cx);
    let (Some(member), Some(me)) = (workspace.offline_member(id), workspace.me()) else {
        return menu;
    };
    let member = member.clone();
    let my_role = me.role;
    let moderator = workspace.can_manage_offline(&member);
    let locally_muted = workspace.locally_muted(id);
    let private_id = member.id.clone();
    let contact_id = member.id.clone();
    let mute_id = member.id.clone();
    let mut menu = menu
        .label(format!("{} · {}", member.name, role_name(member.role)))
        .item(item(
            model,
            crate::i18n::tr("发送私聊"),
            IconName::MessagesSquare,
            move |this, w, cx| this.open_direct(private_id.clone(), w, cx),
        ))
        .item(item(
            model,
            if workspace.contact(id).is_some_and(|c| c.favorite) {
                crate::i18n::tr("取消收藏联系人")
            } else {
                crate::i18n::tr("收藏联系人")
            },
            IconName::Star,
            move |this, _, _| this.toggle_favorite(&contact_id),
        ))
        .item(item(
            model,
            if locally_muted {
                crate::i18n::tr("解除本机静音")
            } else {
                crate::i18n::tr("仅在本机静音")
            },
            IconName::VolumeX,
            move |this, _, _| this.toggle_member_mute(&mute_id),
        ));
    if moderator {
        menu = menu.separator();
        let role_model = model.clone();
        let role_member = member.id.clone();
        let current_role = member.role;
        menu = menu.submenu_with_icon(
            Some(icon(IconName::Shield, DIM, 15.)),
            crate::i18n::tr("设置服务器角色"),
            window,
            cx,
            move |menu, _, _| {
                [Role::Guest, Role::Member, Role::Admin]
                    .into_iter()
                    .filter(|role| *role < my_role)
                    .fold(menu, |menu, role| {
                        menu.item(
                            command(
                                &role_model,
                                role_name(role),
                                IconName::UserRound,
                                Command::SetRole {
                                    member: role_member.clone(),
                                    role,
                                },
                            )
                            .checked(role == current_role)
                            .disabled(role == current_role),
                        )
                    })
            },
        );
        menu = menu.item(command(
            model,
            if member.server_muted {
                crate::i18n::tr("解除服务端禁麦")
            } else {
                crate::i18n::tr("服务端禁麦")
            },
            IconName::MicOff,
            Command::Mute {
                member: member.id.clone(),
                muted: !member.server_muted,
            },
        ));
        let ban_member = member.id.clone();
        menu = menu.item(item(
            model,
            crate::i18n::tr("封禁身份…"),
            IconName::Ban,
            move |this, w, cx| this.open_moderation(ban_member.clone(), true, w, cx),
        ));
    }
    menu
}

pub fn channel_button(id: ChannelId, cx: &Context<Workspace>) -> impl IntoElement {
    let model = cx.weak_entity();
    menu_button("channel-actions", crate::i18n::tr("频道操作"))
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, window, cx| {
            channel_menu(menu, &model, id, window, cx)
        })
}

pub fn server_button(cx: &Context<Workspace>) -> impl IntoElement {
    let model = cx.weak_entity();
    menu_button("server-actions", crate::i18n::tr("服务器操作"))
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
            server_menu(menu, &model, cx)
        })
}

pub fn member_button_for(model: WeakEntity<Workspace>, id: MemberId) -> impl IntoElement {
    menu_button("member-actions", crate::i18n::tr("成员操作"))
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, window, cx| {
            member_menu(menu, &model, &id, window, cx)
        })
}

// GPUI derives Invoke from the trigger's click listener. Popovers already
// handle pointer presses, so only keyboard activation needs a pointer equivalent.
pub(crate) fn activate_dropdown(event: &ClickEvent, window: &mut Window, cx: &mut App) {
    if let ClickEvent::Keyboard(key) = event {
        let position = key.bounds.center();
        window.defer(cx, move |window, cx| {
            window.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    position,
                    button: MouseButton::Left,
                    click_count: 1,
                    ..Default::default()
                }),
                cx,
            );
            window.dispatch_event(
                PlatformInput::MouseUp(MouseUpEvent {
                    position,
                    button: MouseButton::Left,
                    click_count: 1,
                    ..Default::default()
                }),
                cx,
            );
        });
    }
}
fn menu_button(id: &'static str, label: &'static str) -> Button {
    Button::new(id)
        .ghost()
        .icon(icon(IconName::Ellipsis, BLUE, 18.))
        .small()
        .accessibility_label(label)
        .tooltip(label)
        .on_click(activate_dropdown)
}

pub fn message_menu(
    menu: PopupMenu,
    model: &WeakEntity<Workspace>,
    channel: ChannelId,
    message_id: i64,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let Some(entity) = model.upgrade() else {
        return menu;
    };
    let selected = gpui_kit::base::TextSelection::selected_text(window, cx)
        .trim()
        .to_owned();
    let workspace = entity.read(cx);
    let Some(message) = workspace
        .messages
        .get(&channel)
        .and_then(|log| log.get(&message_id))
        .cloned()
    else {
        return menu;
    };
    if message.recalled {
        let can_reedit = workspace
            .recalled_drafts
            .contains_key(&(channel, message_id));
        if can_reedit {
            return menu.item(item(
                model,
                crate::i18n::tr("重新编辑"),
                IconName::Pencil,
                move |this, w, cx| this.reedit_recalled(channel, message_id, w, cx),
            ));
        }
        return menu;
    }
    let mine = workspace.me().is_some_and(|me| me.id == message.sender);
    let sender_online = workspace.member(&message.sender).is_some();
    let is_text_channel = workspace
        .channel(channel)
        .is_some_and(|v| v.channel.text_only);
    let can_chat = workspace.channel(channel).is_some_and(|v| v.can_chat)
        && (!is_text_channel || workspace.text_ready == Some(channel));
    let admin = workspace.admin();
    let can_dm = workspace.can_offline_direct() && workspace.can_reach_offline(&message.sender);
    let can_recall = workspace.can_recall_message(channel, &message);
    let mut menu = menu;
    if is_text_channel && can_chat {
        if mine {
            menu = menu.item(item(
                model,
                crate::i18n::tr("编辑消息"),
                IconName::Pencil,
                move |this, w, cx| this.edit_post(channel, message_id, w, cx),
            ));
        }
        let target = model.clone();
        menu = menu.submenu_with_icon(
            Some(icon(IconName::MessagesSquare, DIM, 15.)),
            crate::i18n::tr("表情回应"),
            window,
            cx,
            move |menu, _, _| {
                pigeon_protocol::REACTIONS
                    .into_iter()
                    .fold(menu, |menu, emoji| {
                        menu.item(item(
                            &target,
                            emoji,
                            IconName::MessagesSquare,
                            move |this, _, _| {
                                this.change_post(
                                    channel,
                                    message_id,
                                    pigeon_protocol::MessageChange::React(emoji.into()),
                                )
                            },
                        ))
                    })
            },
        );
    }
    if is_text_channel && admin {
        let pinned = message.state.pinned;
        menu = menu.item(item(
            model,
            if pinned {
                crate::i18n::tr("取消置顶")
            } else {
                crate::i18n::tr("置顶消息")
            },
            IconName::Bookmark,
            move |this, _, _| {
                this.change_post(
                    channel,
                    message_id,
                    pigeon_protocol::MessageChange::Pin(!pinned),
                )
            },
        ));
    }
    if !selected.is_empty() {
        let chosen = selected.clone();
        menu = menu.item(item(
            model,
            crate::i18n::tr("复制选中文本"),
            IconName::Copy,
            move |this, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(chosen.clone()));
                this.inform(crate::i18n::tr("已复制选中文本").into());
            },
        ));
    }
    let full_text = message.text.clone();
    menu = menu.item(item(
        model,
        crate::i18n::tr("复制消息"),
        IconName::Copy,
        move |this, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(full_text.clone()));
            this.inform(crate::i18n::tr("已复制消息").into());
        },
    ));
    if can_chat {
        if is_text_channel {
            let reply_msg = message.clone();
            menu = menu.item(item(
                model,
                crate::i18n::tr("引用回复"),
                IconName::Quote,
                move |this, w, cx| this.start_reply(channel, &reply_msg, w, cx),
            ));
        }
        if !mine {
            let mention_name = message.name.clone();
            let mention_id = message.sender.clone();
            menu = menu.item(item(
                model,
                localized!("@提及 {}", "@Mention {}", message.name),
                IconName::UserRound,
                move |this, w, cx| this.mention_member(&mention_id, &mention_name, w, cx),
            ));
        }
    }
    if sender_online {
        let info_id = message.sender.clone();
        menu = menu.separator().item(item(
            model,
            crate::i18n::tr("查看发送者信息"),
            IconName::Info,
            move |this, _, cx| this.show_member(info_id.clone(), cx),
        ));
        if !mine {
            let dm_id = message.sender.clone();
            menu = menu.item(item(
                model,
                crate::i18n::tr("发送私聊"),
                IconName::MessagesSquare,
                move |this, w, cx| this.open_direct(dm_id.clone(), w, cx),
            ));
        }
    } else if !mine && can_dm {
        let dm_id = message.sender.clone();
        menu = menu.separator().item(item(
            model,
            crate::i18n::tr("发送私聊"),
            IconName::MessagesSquare,
            move |this, w, cx| this.open_direct(dm_id.clone(), w, cx),
        ));
    }
    if can_recall {
        menu = menu.separator().item(item(
            model,
            crate::i18n::tr("撤回消息"),
            IconName::Undo2,
            move |this, _, _| this.recall_message(channel, message_id),
        ));
    }
    menu
}

pub fn direct_message_menu(
    menu: PopupMenu,
    model: &WeakEntity<Workspace>,
    peer: MemberId,
    message_id: Uuid,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let Some(entity) = model.upgrade() else {
        return menu;
    };
    let selected = gpui_kit::base::TextSelection::selected_text(window, cx)
        .trim()
        .to_owned();
    let workspace = entity.read(cx);
    let Some(message) = workspace
        .private
        .get(&peer)
        .and_then(|thread| thread.messages.iter().find(|m| m.id == message_id))
        .cloned()
    else {
        return menu;
    };
    let can_chat = workspace.can_message_peer(&peer);
    let mut menu = menu;
    if !selected.is_empty() {
        let chosen = selected.clone();
        menu = menu.item(item(
            model,
            crate::i18n::tr("复制选中文本"),
            IconName::Copy,
            move |this, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(chosen.clone()));
                this.inform(crate::i18n::tr("已复制选中文本").into());
            },
        ));
    }
    let full_text = message.text.clone();
    menu = menu.item(item(
        model,
        crate::i18n::tr("复制消息"),
        IconName::Copy,
        move |this, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(full_text.clone()));
            this.inform(crate::i18n::tr("已复制消息").into());
        },
    ));
    if can_chat {
        let name = message.sender_name.clone();
        let text = message.text.clone();
        menu = menu.item(item(
            model,
            crate::i18n::tr("引用回复"),
            IconName::Quote,
            move |this, w, cx| this.quote_direct_text(&name, &text, w, cx),
        ));
    }
    if workspace.member(&message.sender).is_some() {
        let sender_id = message.sender.clone();
        menu = menu.separator().item(item(
            model,
            crate::i18n::tr("查看发送者信息"),
            IconName::Info,
            move |this, _, cx| this.show_member(sender_id.clone(), cx),
        ));
    }
    menu
}

pub fn direct_letter_menu(
    menu: PopupMenu,
    model: &WeakEntity<Workspace>,
    peer: MemberId,
    letter_id: i64,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let Some(entity) = model.upgrade() else {
        return menu;
    };
    let selected = gpui_kit::base::TextSelection::selected_text(window, cx)
        .trim()
        .to_owned();
    let workspace = entity.read(cx);
    let Some(letter) = workspace
        .letters
        .iter()
        .find(|l| l.id == letter_id)
        .cloned()
    else {
        return menu;
    };
    let can_chat = workspace.can_message_peer(&peer);
    let mut menu = menu;
    if !selected.is_empty() {
        let chosen = selected.clone();
        menu = menu.item(item(
            model,
            crate::i18n::tr("复制选中文本"),
            IconName::Copy,
            move |this, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(chosen.clone()));
                this.inform(crate::i18n::tr("已复制选中文本").into());
            },
        ));
    }
    let full_text = letter.text.clone();
    menu = menu.item(item(
        model,
        crate::i18n::tr("复制消息"),
        IconName::Copy,
        move |this, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(full_text.clone()));
            this.inform(crate::i18n::tr("已复制消息").into());
        },
    ));
    if can_chat {
        let name = letter.name.clone();
        let text = letter.text.clone();
        menu = menu.item(item(
            model,
            crate::i18n::tr("引用回复"),
            IconName::Quote,
            move |this, w, cx| this.quote_direct_text(&name, &text, w, cx),
        ));
    }
    if workspace.member(&letter.sender).is_some() {
        let sender_id = letter.sender.clone();
        menu = menu.separator().item(item(
            model,
            crate::i18n::tr("查看发送者信息"),
            IconName::Info,
            move |this, _, cx| this.show_member(sender_id.clone(), cx),
        ));
    }
    menu.separator().item(item(
        model,
        crate::i18n::tr("删除离线留言"),
        IconName::Trash,
        move |this, _, _| this.delete_offline_letter(letter_id),
    ))
}

pub fn text_channel_feed_menu(
    menu: PopupMenu,
    model: &WeakEntity<Workspace>,
    channel: ChannelId,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let Some(entity) = model.upgrade() else {
        return menu;
    };
    let selected = gpui_kit::base::TextSelection::selected_text(window, cx)
        .trim()
        .to_owned();
    let workspace = entity.read(cx);
    let Some(view) = workspace.channel(channel) else {
        return menu;
    };
    let mut menu = menu;
    if !selected.is_empty() {
        let chosen = selected.clone();
        menu = menu
            .item(item(
                model,
                crate::i18n::tr("复制选中文本"),
                IconName::Copy,
                move |this, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(chosen.clone()));
                    this.inform(crate::i18n::tr("已复制选中文本").into());
                },
            ))
            .separator();
    }
    menu = menu.label(format!("# {}", view.channel.name));
    if workspace.can_search() {
        menu = menu.item(item(
            model,
            crate::i18n::tr("搜索频道记录"),
            IconName::Search,
            |this, _, cx| this.open_search_window(cx),
        ));
    }
    if workspace.file_block().is_none() {
        menu = menu.item(item(
            model,
            crate::i18n::tr("发送附件…"),
            IconName::Paperclip,
            |this, w, cx| this.pick_files(w, cx),
        ));
    }
    menu = menu
        .item(item(
            model,
            crate::i18n::tr("文件与传输记录"),
            IconName::FolderOpen,
            |this, _, cx| this.open_transfers_window(cx),
        ))
        .item(item(
            model,
            crate::i18n::tr("滚动到最新消息"),
            IconName::ArrowDown,
            |this, _, _| this.smooth_jump_to_bottom(),
        ))
        .separator()
        .item(item(
            model,
            crate::i18n::tr("频道信息与权限"),
            IconName::Info,
            move |this, _, cx| this.open_channel_info_window(channel, cx),
        ));
    if workspace.admin() {
        menu = menu.item(item(
            model,
            crate::i18n::tr("编辑频道…"),
            IconName::Pencil,
            move |this, w, cx| this.edit_room(Some(channel), None, w, cx),
        ));
    }
    menu
}

pub fn media_post_menu(
    menu: PopupMenu,
    model: &WeakEntity<Workspace>,
    id: Uuid,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let Some(entity) = model.upgrade() else {
        return menu;
    };
    let workspace = entity.read(cx);
    let Some(card) = workspace.files.cards.get(&id).cloned() else {
        return menu;
    };
    let mine = workspace.me().is_some_and(|u| u.id == card.sender);
    let now = chrono::Utc::now().timestamp();
    let expired = card.expires > 0 && card.expires <= now;
    let local = workspace.files.local_media(id).is_some();
    let can_preview = crate::files::previewable(&card.file)
        && !expired
        && card.unavailable.is_none()
        && workspace
            .files
            .policy
            .as_ref()
            .is_some_and(|p| p.previews_for(&card.file));
    let is_image =
        pigeon_protocol::files::media(&card.file.name) == pigeon_protocol::files::Media::Image;
    let can_save = (!mine || card.file.route == pigeon_protocol::files::Route::Upload)
        && !expired
        && card.unavailable.is_none()
        && card.expires > 0;
    let can_withdraw = card.unavailable.is_none()
        && (mine
            || workspace.me().is_some_and(|m| {
                workspace.files.policy.as_ref().is_some_and(|p| {
                    p.allows(
                        pigeon_protocol::files::Right::Manage,
                        &m.id,
                        m.role,
                        card.file.target.room(),
                    )
                })
            }));
    let mut menu = menu.label(card.file.name.clone());
    if can_preview {
        menu = menu.item(item(
            model,
            crate::i18n::tr("打开查看器"),
            if is_image {
                IconName::Image
            } else {
                IconName::Play
            },
            move |this, _, cx| this.request_viewer_public(id, cx),
        ));
    }
    if is_image && local {
        menu = menu.item(item(
            model,
            crate::i18n::tr("复制图片"),
            IconName::Copy,
            move |this, _, cx| this.copy_local_image(id, cx),
        ));
    }
    if !card.file.caption.is_empty() {
        let caption = card.file.caption.clone();
        menu = menu.item(item(
            model,
            crate::i18n::tr("复制附件说明"),
            IconName::Copy,
            move |this, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(caption.clone()));
                this.inform(crate::i18n::tr("已复制附件说明").into());
            },
        ));
    }
    if can_save {
        menu = menu.item(item(
            model,
            crate::i18n::tr("另存为"),
            IconName::Download,
            move |this, w, cx| this.save_file(id, w, cx),
        ));
    }
    if can_withdraw {
        menu = menu.separator().item(item(
            model,
            crate::i18n::tr("撤回"),
            IconName::Undo2,
            move |this, _, _| {
                this.file_request(pigeon_protocol::files::FileRequest::Remove { id });
            },
        ));
    }
    menu
}

pub fn channel_path(workspace: &Workspace, channel: ChannelId) -> String {
    let mut branch = Vec::new();
    let mut current = workspace.channel(channel);
    while let Some(view) = current {
        branch.push(view.channel.name.as_str());
        current = view
            .channel
            .parent
            .and_then(|parent| workspace.channel(parent));
    }
    branch.reverse();
    branch.join(" / ")
}
