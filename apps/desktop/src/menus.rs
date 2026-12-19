use crate::{
    view::{BLUE, DIM, icon, role_name},
    workspace::{FollowUp, ProfileField, Workspace},
};
use gpui_kit::{
    assets::IconName,
    component::{
        Sizable,
        button::{Button, ButtonVariants},
        menu::{DropdownMenu, PopupMenu, PopupMenuItem},
    },
    *,
};
use pigeon_protocol::{ChannelId, ChannelOrder, Command, MemberId, Role};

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
    let chosen_volume = workspace.contact(id).map_or(100, |entry| entry.volume());
    let volume_model = model.clone();
    let volume_member = member.id.clone();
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
        .submenu_with_icon(
            Some(icon(IconName::Volume2, DIM, 15.)),
            crate::i18n::tr("本机播放音量"),
            window,
            cx,
            move |menu, _, _| {
                [25, 50, 75, 100, 125, 150]
                    .into_iter()
                    .fold(menu, |menu, volume| {
                        let id = volume_member.clone();
                        menu.item(
                            item(
                                &volume_model,
                                format!("{volume}%"),
                                IconName::Volume,
                                move |this, _, _| {
                                    this.set_member_volume(&id, volume);
                                },
                            )
                            .checked(volume == chosen_volume),
                        )
                    })
            },
        );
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

fn menu_button(id: &'static str, label: &'static str) -> Button {
    Button::new(id)
        .ghost()
        .icon(icon(IconName::Ellipsis, BLUE, 18.))
        .small()
        .accessibility_label(label)
        .tooltip(label)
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
