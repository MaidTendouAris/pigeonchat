use super::*;
use crate::appearance::rgb;
use crate::view::{MUTED, PAPER};

#[derive(Clone, PartialEq, Eq, Default)]
pub(super) enum BookmarkForm {
    #[default]
    Closed,
    Adding,
    Editing(String),
}

impl SettingsControls {
    pub fn edit(&mut self, bookmark: &Bookmark, window: &mut Window, cx: &mut App) {
        self.bookmark_form = BookmarkForm::Editing(bookmark.address.clone());
        self.clear_bookmark_password = false;
        self.choosing_bookmark_channel = false;
        set(&self.bookmark_name, &bookmark.name, window, cx);
        set(&self.bookmark_address, &bookmark.address, window, cx);
        set(
            &self.bookmark_nickname,
            bookmark.nickname.as_deref().unwrap_or_default(),
            window,
            cx,
        );
        set(&self.bookmark_password, "", window, cx);
        set(
            &self.bookmark_channel,
            &bookmark
                .default_channel
                .map_or_else(String::new, |room| room.to_string()),
            window,
            cx,
        );
    }

    pub(super) fn start_add(&mut self, window: &mut Window, cx: &mut App) {
        self.clear(window, cx);
        self.bookmark_form = BookmarkForm::Adding;
    }

    pub(super) fn prefill_current(
        &mut self,
        name: &str,
        address: &str,
        nickname: Option<&str>,
        channel: Option<ChannelId>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.clear_bookmark_password = false;
        self.choosing_bookmark_channel = false;
        set(&self.bookmark_name, name, window, cx);
        set(&self.bookmark_address, address, window, cx);
        set(
            &self.bookmark_nickname,
            nickname.unwrap_or_default(),
            window,
            cx,
        );
        set(&self.bookmark_password, "", window, cx);
        set(
            &self.bookmark_channel,
            &channel.map_or_else(String::new, |room| room.to_string()),
            window,
            cx,
        );
    }

    pub fn clear(&mut self, window: &mut Window, cx: &mut App) {
        self.bookmark_form = BookmarkForm::Closed;
        self.clear_bookmark_password = false;
        self.choosing_bookmark_channel = false;
        for field in [
            &self.bookmark_name,
            &self.bookmark_address,
            &self.bookmark_nickname,
            &self.bookmark_password,
            &self.bookmark_channel,
        ] {
            set(field, "", window, cx);
        }
    }

    pub(crate) fn close_form(&mut self) {
        self.bookmark_form = BookmarkForm::Closed;
        self.clear_bookmark_password = false;
        self.choosing_bookmark_channel = false;
    }

    pub(crate) fn is_form_open(&self) -> bool {
        !matches!(self.bookmark_form, BookmarkForm::Closed)
    }

    pub(super) fn editing_address(&self) -> Option<&str> {
        match &self.bookmark_form {
            BookmarkForm::Editing(address) => Some(address.as_str()),
            _ => None,
        }
    }
}

impl Workspace {
    pub(super) fn connection_settings(&self, cx: &Context<Self>) -> Div {
        let prefs = &self.profile.preferences;
        let adding = matches!(self.settings.bookmark_form, BookmarkForm::Adding);
        let online_server = self.snapshot.as_ref();
        let current_bookmarked = online_server.is_some()
            && self
                .profile
                .bookmarks
                .iter()
                .any(|bookmark| bookmark.address == self.profile.address);
        let total = self.profile.bookmarks.len();

        let mut bookmarks_card = card().gap_3().child(
            row()
                .justify_between()
                .gap_2()
                .flex_wrap()
                .child(
                    row()
                        .gap_2()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(px(15.))
                                .child(crate::i18n::tr("服务器书签")),
                        )
                        .children((total > 0).then(|| {
                            badge(localized!("{total} 个", "{total} saved"), MUTED, CLOUD)
                        })),
                )
                .child(
                    row()
                        .gap_2()
                        .flex_wrap()
                        .children((online_server.is_some() && !current_bookmarked).then(|| {
                            action(
                                "bookmark-current-server",
                                crate::i18n::tr("收藏当前服务器"),
                                Look::Soft,
                                cx,
                                |this, w, cx| {
                                    this.confirm = None;
                                    this.bookmark(w, cx);
                                },
                            )
                            .icon(IconName::Bookmark)
                            .small()
                        }))
                        .child(
                            action(
                                "add-bookmark",
                                if adding {
                                    crate::i18n::tr("收起表单")
                                } else {
                                    crate::i18n::tr("新增书签")
                                },
                                if adding {
                                    Look::Outline
                                } else if total == 0 {
                                    Look::Primary
                                } else {
                                    Look::Outline
                                },
                                cx,
                                move |this, w, cx| {
                                    this.confirm = None;
                                    if adding {
                                        this.settings.clear(w, cx);
                                    } else {
                                        this.bookmark_error = None;
                                        this.settings.start_add(w, cx);
                                        this.settings
                                            .bookmark_name
                                            .read(cx)
                                            .focus_handle(cx)
                                            .focus(w, cx);
                                    }
                                },
                            )
                            .icon(if adding { IconName::X } else { IconName::Plus })
                            .small(),
                        ),
                ),
        );

        if adding {
            bookmarks_card = bookmarks_card.child(
                div()
                    .p_3()
                    .rounded_md()
                    .bg(rgb(WASH))
                    .border_1()
                    .border_color(rgb(0xb6d2ff))
                    .child(crate::motion::enter(
                        self.bookmark_editor(false, cx),
                        "bookmark-create-enter",
                        crate::motion::EntranceStyle::Drop,
                    )),
            );
        }

        if total == 0 && !adding {
            bookmarks_card = bookmarks_card.child(
                column()
                    .gap_2()
                    .p_3()
                    .rounded_md()
                    .bg(rgb(WASH))
                    .child(secondary(
                        crate::i18n::tr("尚未保存服务器书签。保存常用服务器后，可从左侧栏和连接页一键连接，并自动应用专用昵称与默认频道。"),
                    )),
            );
        } else {
            bookmarks_card = bookmarks_card.children(
                self.profile
                    .bookmarks
                    .iter()
                    .enumerate()
                    .map(|(index, bookmark)| self.bookmark_row(index, total, bookmark, cx)),
            );
        }

        let save_password_hint = if cfg!(windows) {
            crate::i18n::tr(
                "连接加密服务器成功后，使用当前 Windows 账户 DPAPI 加密保存在本机，下次连接自动填充。",
            )
        } else {
            crate::i18n::tr("连接加密服务器成功后，保存在本机受限权限文件中，下次连接自动填充。")
        };

        let mut reconnect_card = group(crate::i18n::tr("连接偏好"))
            .child(
                row()
                    .justify_between()
                    .gap_3()
                    .child(
                        column()
                            .min_w_0()
                            .gap_1()
                            .child(crate::i18n::tr("断线后自动重连"))
                            .child(secondary(crate::i18n::tr(
                                "网络意外中断时自动尝试重连，恢复后会尽量回到原频道。",
                            ))),
                    )
                    .child(
                        Switch::new("auto-reconnect")
                            .accessibility_label(crate::i18n::tr("断线后自动重连"))
                            .checked(prefs.auto_reconnect)
                            .on_change(cx.listener(|this, checked: &bool, _, cx| {
                                this.set_auto_reconnect(*checked);
                                cx.notify();
                            })),
                    ),
            )
            .child(
                row()
                    .justify_between()
                    .gap_3()
                    .pt_3()
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .child(
                        column()
                            .min_w_0()
                            .gap_1()
                            .child(crate::i18n::tr("自动保存服务器密码"))
                            .child(secondary(save_password_hint)),
                    )
                    .child(
                        Switch::new("save-server-passwords")
                            .accessibility_label(crate::i18n::tr("自动保存服务器密码"))
                            .checked(prefs.save_server_passwords)
                            .on_change(cx.listener(|this, checked: &bool, _, cx| {
                                this.set_save_server_passwords(*checked);
                                cx.notify();
                            })),
                    ),
            );

        if let Some(state) = online_server {
            reconnect_card = reconnect_card.child(
                row()
                    .justify_between()
                    .gap_3()
                    .flex_wrap()
                    .pt_3()
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .child(
                        column()
                            .min_w_0()
                            .flex_1()
                            .gap_0p5()
                            .child(localized!(
                                "当前已连接 · {}",
                                "Connected · {}",
                                state.server
                            ))
                            .child(secondary(crate::i18n::tr(
                                "证书指纹、服主权限、服务器密码和文件传输策略位于「当前服务器」。",
                            ))),
                    )
                    .child(
                        action(
                            "goto-server-settings",
                            crate::i18n::tr("当前服务器设置"),
                            Look::Outline,
                            cx,
                            |this, _, cx| this.open_server_settings(cx),
                        )
                        .icon(IconName::ChevronRight)
                        .small(),
                    ),
            );
        }

        let mut page = column().gap_4().child(bookmarks_card).child(reconnect_card);

        if !self.server_passwords.is_empty() {
            page = page.child(self.saved_passwords_card(cx));
        }

        if !self.profile.pins.is_empty() {
            page = page.child(self.trusted_pins_card(cx));
        }

        page
    }

    fn bookmark_row(
        &self,
        index: usize,
        total: usize,
        bookmark: &Bookmark,
        cx: &Context<Self>,
    ) -> Div {
        let open = bookmark.clone();
        let edit = bookmark.clone();
        let remove = bookmark.address.clone();
        let remove_name = bookmark.name.clone();
        let online_this = self.snapshot.is_some() && self.profile.address == bookmark.address;
        let connecting_this =
            self.has_link() && self.snapshot.is_none() && self.profile.address == bookmark.address;
        let is_editing = self.settings.editing_address() == Some(bookmark.address.as_str());
        let trusted = self.profile.pins.contains_key(&bookmark.address);
        let has_saved_password = self.has_saved_password(&bookmark.address);
        let remove_key = format!("remove-bookmark:{}", bookmark.address);
        let confirm_remove = self.confirm.as_deref() == Some(remove_key.as_str());
        let switch_key = format!("switch-bookmark:{}", bookmark.address);
        let confirm_switch = self.confirm.as_deref() == Some(switch_key.as_str());

        let connect_action = if online_this {
            action(
                ("use-bookmark", index),
                crate::i18n::tr("返回服务器"),
                Look::Soft,
                cx,
                |this, _, _| this.open_community(),
            )
            .small()
        } else if connecting_this {
            action(
                ("use-bookmark", index),
                crate::i18n::tr("取消连接"),
                Look::Outline,
                cx,
                |this, _, _| {
                    this.confirm = None;
                    this.abort_pending_link();
                    this.inform(crate::i18n::tr("已取消连接").into());
                },
            )
            .small()
        } else if self.snapshot.is_none() && !self.backup_busy {
            action(
                ("use-bookmark", index),
                crate::i18n::tr("连接"),
                Look::Soft,
                cx,
                move |this, w, cx| {
                    this.confirm = None;
                    this.connect_bookmark(&open, w, cx);
                },
            )
            .small()
        } else if self.snapshot.is_some() && !self.backup_busy {
            action(
                ("use-bookmark", index),
                if confirm_switch {
                    crate::i18n::tr("确认切换")
                } else {
                    crate::i18n::tr("切换")
                },
                if confirm_switch {
                    Look::Primary
                } else {
                    Look::Outline
                },
                cx,
                move |this, w, cx| {
                    let key = format!("switch-bookmark:{}", open.address);
                    if this.confirm.as_deref() == Some(key.as_str()) {
                        this.confirm = None;
                        this.switch_to_bookmark(&open, w, cx);
                    } else {
                        this.confirm = Some(key);
                        this.inform(localized!(
                            "再次点击「确认切换」将断开当前服务器并连接到「{}」。",
                            "Confirm again to disconnect and connect to {}.",
                            open.name
                        ));
                    }
                },
            )
            .small()
        } else {
            action(
                ("use-bookmark", index),
                crate::i18n::tr("连接"),
                Look::Ghost,
                cx,
                |_, _, _| {},
            )
            .small()
            .disabled(true)
        };

        let mut meta = row().gap_2().flex_wrap();
        if let Some(nick) = &bookmark.nickname {
            meta = meta.child(secondary(localized!(
                "专用昵称 · {nick}",
                "Nickname · {nick}"
            )));
        }
        if let Some(id) = bookmark.default_channel {
            meta = meta.child(secondary(localized!(
                "默认进入 · {}",
                "Default · {}",
                self.bookmark_channel_summary(&bookmark.address, id)
            )));
        }
        let has_meta = bookmark.nickname.is_some() || bookmark.default_channel.is_some();

        let border_color = if is_editing {
            0x92b9ff
        } else if online_this {
            0xa7e3ce
        } else {
            LINE
        };

        let mut container = column()
            .gap_3()
            .p_3()
            .rounded_md()
            .bg(rgb(WASH))
            .border_1()
            .border_color(rgb(border_color))
            .child(
                row()
                    .gap_2()
                    .flex_wrap()
                    .justify_between()
                    .child(
                        row()
                            .gap_2p5()
                            .flex_1()
                            .min_w(px(180.))
                            .child(
                                row()
                                    .size(px(32.))
                                    .flex_shrink_0()
                                    .justify_center()
                                    .rounded_md()
                                    .bg(rgb(if online_this {
                                        GREEN_BG
                                    } else if is_editing {
                                        BLUE_BG
                                    } else {
                                        CLOUD
                                    }))
                                    .child(icon(
                                        IconName::Bookmark,
                                        if online_this {
                                            GREEN
                                        } else if is_editing {
                                            BLUE
                                        } else {
                                            DIM
                                        },
                                        15.,
                                    )),
                            )
                            .child(
                                column()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_0p5()
                                    .child(
                                        row()
                                            .gap_1p5()
                                            .flex_wrap()
                                            .child(
                                                div()
                                                    .truncate()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .child(bookmark.name.clone()),
                                            )
                                            .children(online_this.then(|| {
                                                badge(
                                                    crate::i18n::tr("当前已连接"),
                                                    GREEN,
                                                    GREEN_BG,
                                                )
                                            }))
                                            .children(connecting_this.then(|| {
                                                badge(crate::i18n::tr("连接中"), BLUE, BLUE_BG)
                                            }))
                                            .children(is_editing.then(|| {
                                                badge(crate::i18n::tr("编辑中"), BLUE, BLUE_BG)
                                            })),
                                    )
                                    .child(
                                        row()
                                            .gap_2()
                                            .flex_wrap()
                                            .child(
                                                secondary(bookmark.address.clone())
                                                    .font_family("Consolas")
                                                    .truncate(),
                                            )
                                            .children(trusted.then(|| {
                                                div()
                                                    .text_size(px(11.))
                                                    .text_color(rgb(GREEN))
                                                    .child(crate::i18n::tr("已信任证书"))
                                            }))
                                            .children(has_saved_password.then(|| {
                                                div()
                                                    .text_size(px(11.))
                                                    .text_color(rgb(BLUE))
                                                    .child(crate::i18n::tr("已保存密码"))
                                            })),
                                    )
                                    .children(has_meta.then_some(meta)),
                            ),
                    )
                    .child(
                        row()
                            .gap_1()
                            .flex_wrap()
                            .child(connect_action)
                            .children(confirm_switch.then(|| {
                                action(
                                    ("cancel-switch-bookmark", index),
                                    crate::i18n::tr("取消"),
                                    Look::Ghost,
                                    cx,
                                    |this, _, _| {
                                        this.confirm = None;
                                        this.notice = None;
                                    },
                                )
                                .small()
                            }))
                            .children((total > 1).then(|| {
                                row()
                                    .gap_0p5()
                                    .child(
                                        Button::new(("move-bookmark-up", index))
                                            .ghost()
                                            .small()
                                            .icon(icon(
                                                IconName::ChevronUp,
                                                if index == 0 { LINE } else { MUTED },
                                                14.,
                                            ))
                                            .accessibility_label(crate::i18n::tr("上移书签"))
                                            .tooltip(crate::i18n::tr("上移"))
                                            .disabled(index == 0)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.move_bookmark(index, -1);
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        Button::new(("move-bookmark-down", index))
                                            .ghost()
                                            .small()
                                            .icon(icon(
                                                IconName::ChevronDown,
                                                if index + 1 == total { LINE } else { MUTED },
                                                14.,
                                            ))
                                            .accessibility_label(crate::i18n::tr("下移书签"))
                                            .tooltip(crate::i18n::tr("下移"))
                                            .disabled(index + 1 == total)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.move_bookmark(index, 1);
                                                cx.notify();
                                            })),
                                    )
                            }))
                            .child(
                                action(
                                    ("edit-bookmark", index),
                                    if is_editing {
                                        crate::i18n::tr("收起")
                                    } else {
                                        crate::i18n::tr("编辑")
                                    },
                                    if is_editing { Look::Soft } else { Look::Ghost },
                                    cx,
                                    move |this, w, cx| {
                                        this.confirm = None;
                                        if is_editing {
                                            this.settings.clear(w, cx);
                                        } else {
                                            this.settings.edit(&edit, w, cx);
                                        }
                                    },
                                )
                                .small(),
                            )
                            .child(
                                action(
                                    ("remove-bookmark", index),
                                    if confirm_remove {
                                        crate::i18n::tr("确认移除")
                                    } else {
                                        crate::i18n::tr("移除")
                                    },
                                    if confirm_remove {
                                        Look::Danger
                                    } else {
                                        Look::Ghost
                                    },
                                    cx,
                                    move |this, w, cx| {
                                        this.remove_bookmark(&remove, &remove_name, w, cx);
                                    },
                                )
                                .small(),
                            )
                            .children(confirm_remove.then(|| {
                                action(
                                    ("cancel-remove-bookmark", index),
                                    crate::i18n::tr("取消"),
                                    Look::Ghost,
                                    cx,
                                    |this, _, _| {
                                        this.confirm = None;
                                        this.notice = None;
                                    },
                                )
                                .small()
                            })),
                    ),
            );

        if is_editing {
            container = container.child(div().pt_3().border_t_1().border_color(rgb(LINE)).child(
                crate::motion::enter(
                    self.bookmark_editor(true, cx),
                    "bookmark-edit-enter",
                    crate::motion::EntranceStyle::Drop,
                ),
            ));
        }

        container
    }

    pub(crate) fn bookmark_channel_summary(&self, address: &str, id: ChannelId) -> String {
        if self.snapshot.is_some() && address == self.profile.address {
            if self.channel(id).is_some() {
                return menus::channel_path(self, id);
            }
            return localized!("频道 #{id}（当前不可用）", "Channel #{id} (unavailable)");
        }
        localized!("频道 #{id}", "Channel #{id}")
    }

    fn bookmark_editor(&self, editing: bool, cx: &Context<Self>) -> Div {
        let form = &self.settings;
        let raw_address = form.bookmark_address.read(cx).value();
        let editing_addr = form.editing_address();
        let addr_feedback: Option<(String, bool)> = if raw_address.trim().is_empty() {
            None
        } else {
            match normalize_address(&raw_address) {
                Err(error) => Some((error.to_string(), true)),
                Ok(normalized) => {
                    if self.profile.bookmarks.iter().any(|entry| {
                        entry.address == normalized && Some(entry.address.as_str()) != editing_addr
                    }) {
                        Some((
                            crate::i18n::tr("该服务器地址已有书签，请更换地址或直接编辑已有书签。")
                                .into(),
                            true,
                        ))
                    } else if normalized != raw_address.trim() {
                        Some((
                            localized!(
                                "保存时将规范化为 {normalized}",
                                "Will be saved as {normalized}"
                            ),
                            false,
                        ))
                    } else {
                        None
                    }
                }
            }
        };

        let nick_hint = if self.profile.name.trim().is_empty() {
            crate::i18n::tr("留空时使用连接页填写的昵称。").to_owned()
        } else {
            localized!(
                "留空时使用默认昵称「{}」。",
                "Blank uses the default name “{}”.",
                self.profile.name
            )
        };

        let can_prefill = !editing
            && self.snapshot.is_some()
            && !self
                .profile
                .bookmarks
                .iter()
                .any(|entry| entry.address == self.profile.address);

        let mut editor = column()
            .gap_3()
            .children(self.bookmark_error.clone().map(crate::view::form_error));

        if !editing {
            editor = editor.child(
                row()
                    .justify_between()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(crate::i18n::tr("新增书签")),
                    )
                    .children(can_prefill.then(|| {
                        action(
                            "prefill-current-bookmark",
                            crate::i18n::tr("填入当前服务器"),
                            Look::Ghost,
                            cx,
                            |this, w, cx| {
                                if let Some(state) = &this.snapshot {
                                    let name = state.server.clone();
                                    let addr = this.profile.address.clone();
                                    let nick = (this.active_nickname() != this.profile.name)
                                        .then(|| this.active_nickname().to_owned());
                                    let room = this.text_room();
                                    this.settings.prefill_current(
                                        &name,
                                        &addr,
                                        nick.as_deref(),
                                        room,
                                        w,
                                        cx,
                                    );
                                }
                            },
                        )
                        .small()
                    })),
            );
        }

        editor
            .child(
                row()
                    .items_start()
                    .flex_wrap()
                    .gap_3()
                    .child(div().flex_1().min_w(px(180.)).child(field_view(
                        crate::i18n::tr("名称"),
                        Input::new(&form.bookmark_name),
                    )))
                    .child(
                        column()
                            .flex_1()
                            .min_w(px(180.))
                            .gap_1()
                            .child(field_view(
                                crate::i18n::tr("服务器地址"),
                                Input::new(&form.bookmark_address),
                            ))
                            .children(addr_feedback.map(|(text, is_error)| {
                                secondary(text).text_color(rgb(if is_error { RED } else { MUTED }))
                            })),
                    ),
            )
            .child(
                column()
                    .gap_1()
                    .child(field_view(
                        crate::i18n::tr("专用昵称（可选）"),
                        Input::new(&form.bookmark_nickname),
                    ))
                    .child(secondary(nick_hint)),
            )
            .child(self.bookmark_password_field(editing, cx))
            .child(self.bookmark_channel_field(cx))
            .child(
                row()
                    .gap_2()
                    .flex_wrap()
                    .child(action(
                        "save-bookmark",
                        if editing {
                            crate::i18n::tr("保存修改")
                        } else {
                            crate::i18n::tr("保存书签")
                        },
                        Look::Primary,
                        cx,
                        |this, w, cx| this.save_bookmark(w, cx),
                    ))
                    .child(action(
                        "cancel-bookmark",
                        crate::i18n::tr("取消"),
                        Look::Outline,
                        cx,
                        |this, w, cx| {
                            this.confirm = None;
                            this.settings.clear(w, cx);
                        },
                    )),
            )
    }

    fn bookmark_channel_field(&self, cx: &Context<Self>) -> Div {
        let form = &self.settings;
        let can_choose = self.snapshot.is_some()
            && normalize_address(&form.bookmark_address.read(cx).value())
                .is_ok_and(|address| address == self.profile.address);
        let raw_channel = form.bookmark_channel.read(cx).value();
        let trimmed = raw_channel.trim();
        let selected = trimmed.parse::<ChannelId>().ok().filter(|id| *id > 0);
        let invalid = !trimmed.is_empty() && selected.is_none();

        if can_choose {
            let current = self.text_room();
            let (display_text, is_warning) = if invalid {
                (crate::i18n::tr("频道 ID 无效，请重新选择").to_owned(), true)
            } else if let Some(id) = selected {
                if self.channel(id).is_some_and(|v| v.channel.text_only) {
                    (menus::channel_path(self, id), false)
                } else {
                    (
                        localized!(
                            "频道 #{id}（当前不可用，连接时将进入主文字频道）",
                            "Channel #{id} unavailable. Will open main text channel."
                        ),
                        true,
                    )
                }
            } else {
                (crate::i18n::tr("主文字频道（默认）").to_owned(), false)
            };

            let default_selected = selected.is_none();

            column()
                .gap_2()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(crate::i18n::tr("默认进入频道（可选）")),
                )
                .child(
                    row()
                        .gap_2()
                        .flex_wrap()
                        .justify_between()
                        .px_3()
                        .py_2()
                        .rounded_md()
                        .bg(rgb(PAPER))
                        .border_1()
                        .border_color(rgb(if is_warning { RED } else { LINE }))
                        .child(
                            row()
                                .gap_2()
                                .flex_1()
                                .min_w(px(140.))
                                .child(icon(
                                    IconName::Hash,
                                    if is_warning { RED } else { BLUE },
                                    14.,
                                ))
                                .child(
                                    div()
                                        .truncate()
                                        .text_color(rgb(if is_warning { RED } else { INK }))
                                        .child(display_text),
                                ),
                        )
                        .child(
                            row()
                                .gap_1()
                                .flex_wrap()
                                .child(
                                    action(
                                        "choose-bookmark-channel",
                                        if form.choosing_bookmark_channel {
                                            crate::i18n::tr("收起列表")
                                        } else {
                                            crate::i18n::tr("选择频道")
                                        },
                                        Look::Outline,
                                        cx,
                                        |this, _, _| {
                                            this.settings.choosing_bookmark_channel =
                                                !this.settings.choosing_bookmark_channel;
                                        },
                                    )
                                    .icon(if form.choosing_bookmark_channel {
                                        IconName::ChevronUp
                                    } else {
                                        IconName::ChevronDown
                                    })
                                    .small(),
                                )
                                .children(current.map(|id| {
                                    action(
                                        "bookmark-use-current",
                                        crate::i18n::tr("使用当前频道"),
                                        Look::Ghost,
                                        cx,
                                        move |this, w, cx| {
                                            set(
                                                &this.settings.bookmark_channel,
                                                &id.to_string(),
                                                w,
                                                cx,
                                            );
                                            this.settings.choosing_bookmark_channel = false;
                                        },
                                    )
                                    .small()
                                }))
                                .children((!trimmed.is_empty()).then(|| {
                                    action(
                                        "bookmark-clear-channel",
                                        crate::i18n::tr("恢复默认"),
                                        Look::Ghost,
                                        cx,
                                        |this, w, cx| {
                                            set(&this.settings.bookmark_channel, "", w, cx);
                                            this.settings.choosing_bookmark_channel = false;
                                        },
                                    )
                                    .small()
                                })),
                        ),
                )
                .children(form.choosing_bookmark_channel.then(|| {
                    div()
                        .p_1p5()
                        .rounded_md()
                        .bg(rgb(PAPER))
                        .border_1()
                        .border_color(rgb(LINE))
                        .child(
                            column()
                                .id("bookmark-channel-options")
                                .smooth_list(self, "bookmark-channel-options", cx)
                                .max_h(px(180.))
                                .gap_1()
                                .child(list_choice(
                                    "bookmark-use-lobby",
                                    crate::i18n::tr("主文字频道（默认）"),
                                    IconName::Hash,
                                    default_selected,
                                    cx,
                                    |this, w, cx| {
                                        set(&this.settings.bookmark_channel, "", w, cx);
                                        this.settings.choosing_bookmark_channel = false;
                                    },
                                ))
                                .children(
                                    self.snapshot
                                        .iter()
                                        .flat_map(|state| &state.channels)
                                        .filter(|room| room.can_join && room.channel.text_only)
                                        .map(|room| {
                                            let id = room.channel.id;
                                            list_choice(
                                                ("bookmark-channel", id as usize),
                                                menus::channel_path(self, id),
                                                IconName::Hash,
                                                selected == Some(id),
                                                cx,
                                                move |this, w, cx| {
                                                    set(
                                                        &this.settings.bookmark_channel,
                                                        &id.to_string(),
                                                        w,
                                                        cx,
                                                    );
                                                    this.settings.choosing_bookmark_channel = false;
                                                },
                                            )
                                        }),
                                ),
                        )
                }))
        } else {
            column()
                .gap_1()
                .child(
                    row()
                        .gap_2()
                        .items_end()
                        .child(div().flex_1().min_w_0().child(field_view(
                            crate::i18n::tr("默认进入频道 ID（可选）"),
                            Input::new(&form.bookmark_channel),
                        )))
                        .children((!trimmed.is_empty()).then(|| {
                            action(
                                "bookmark-clear-channel",
                                crate::i18n::tr("清空"),
                                Look::Outline,
                                cx,
                                |this, w, cx| {
                                    set(&this.settings.bookmark_channel, "", w, cx);
                                },
                            )
                        })),
                )
                .child(if invalid {
                    secondary(crate::i18n::tr("频道 ID 须为正整数，或留空使用服务器大厅。")).text_color(rgb(RED))
                } else {
                    secondary(
                        crate::i18n::tr("留空默认进入服务器大厅。连接该服务器后可直接从频道列表选择；离线时可在「频道信息」查看频道 ID。"),
                    )
                })
        }
    }

    fn bookmark_password_field(&self, editing: bool, cx: &Context<Self>) -> Div {
        let form = &self.settings;
        let normalized_input = normalize_address(&form.bookmark_address.read(cx).value()).ok();
        let target_saved = normalized_input
            .as_deref()
            .is_some_and(|addr| self.has_saved_password(addr));
        let editing_old_saved = editing
            && form
                .editing_address()
                .is_some_and(|addr| self.has_saved_password(addr));
        let has_existing = target_saved || editing_old_saved;
        let clearing = form.clear_bookmark_password && has_existing;
        let raw_password = form.bookmark_password.read(cx).value();
        let invalid = !raw_password.is_empty()
            && (raw_password.trim().is_empty()
                || raw_password.chars().count() > MAX_SERVER_PASSWORD
                || raw_password.chars().any(char::is_control));

        let hint = if invalid {
            localized!(
                "服务器密码须为 1–{MAX_SERVER_PASSWORD} 字，且不能包含控制字符或全为空白",
                "Use 1–{MAX_SERVER_PASSWORD} characters without controls or only whitespace"
            )
        } else if clearing {
            crate::i18n::tr("点击下方保存后将清除此服务器的本机密码。").into()
        } else if has_existing {
            crate::i18n::tr("留空将保留当前已保存的密码；输入新密码可替换。").into()
        } else {
            crate::i18n::tr("可选。填写后连接此服务器时将自动使用，本地加密保存。").into()
        };

        column()
            .gap_1()
            .child(
                row()
                    .justify_between()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(crate::i18n::tr("服务器密码（可选）")),
                    )
                    .children(has_existing.then(|| {
                        row()
                            .gap_1p5()
                            .flex_wrap()
                            .child(if clearing {
                                badge(crate::i18n::tr("保存时将清除密码"), RED, RED_BG)
                            } else {
                                badge(crate::i18n::tr("已保存密码"), GREEN, GREEN_BG)
                            })
                            .child(if clearing {
                                action(
                                    "bookmark-keep-password",
                                    crate::i18n::tr("撤销清除"),
                                    Look::Ghost,
                                    cx,
                                    |this, _, _| {
                                        this.settings.clear_bookmark_password = false;
                                    },
                                )
                                .small()
                            } else {
                                action(
                                    "bookmark-clear-password",
                                    crate::i18n::tr("清除已保存密码"),
                                    Look::Ghost,
                                    cx,
                                    |this, w, cx| {
                                        this.settings.clear_bookmark_password = true;
                                        set(&this.settings.bookmark_password, "", w, cx);
                                    },
                                )
                                .small()
                            })
                    })),
            )
            .child(Input::new(&form.bookmark_password).disabled(clearing))
            .child(secondary(hint).text_color(rgb(if invalid { RED } else { MUTED })))
    }

    fn saved_passwords_card(&self, cx: &Context<Self>) -> Div {
        let count = self.server_passwords.len();
        let open = self.settings.show_saved_passwords;
        let confirming_clear_all = self.confirm.as_deref() == Some("clear-all-saved-passwords");
        let storage_hint = if cfg!(windows) {
            crate::i18n::tr(
                "密码独立存放在受当前 Windows 账户 DPAPI 保护的 server_passwords.dat 中，不会写入普通配置 profile.json。",
            )
        } else {
            crate::i18n::tr(
                "密码独立存放在本机受限权限文件 server_passwords.dat 中，不会写入普通配置 profile.json。",
            )
        };

        let mut container = card().gap_3().child(
            row()
                .justify_between()
                .gap_2()
                .flex_wrap()
                .child(
                    row()
                        .gap_2()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(px(15.))
                                .child(crate::i18n::tr("已保存的服务器密码")),
                        )
                        .child(badge(
                            localized!("{count} 台", "{count} servers"),
                            MUTED,
                            CLOUD,
                        )),
                )
                .child(
                    row()
                        .gap_1p5()
                        .flex_wrap()
                        .child(
                            action(
                                "clear-all-saved-passwords",
                                if confirming_clear_all {
                                    crate::i18n::tr("确认清空")
                                } else {
                                    crate::i18n::tr("清空全部")
                                },
                                if confirming_clear_all {
                                    Look::Danger
                                } else {
                                    Look::Ghost
                                },
                                cx,
                                |this, _, _| this.clear_all_saved_passwords_confirmed(),
                            )
                            .small(),
                        )
                        .children(confirming_clear_all.then(|| {
                            action(
                                "cancel-clear-all-saved-passwords",
                                crate::i18n::tr("取消"),
                                Look::Ghost,
                                cx,
                                |this, _, _| {
                                    this.confirm = None;
                                    this.notice = None;
                                },
                            )
                            .small()
                        }))
                        .child(
                            action(
                                "toggle-saved-passwords",
                                if open {
                                    crate::i18n::tr("收起")
                                } else {
                                    crate::i18n::tr("展开管理")
                                },
                                Look::Outline,
                                cx,
                                |this, _, _| {
                                    this.settings.show_saved_passwords =
                                        !this.settings.show_saved_passwords;
                                },
                            )
                            .icon(if open {
                                IconName::ChevronUp
                            } else {
                                IconName::ChevronDown
                            })
                            .small(),
                        ),
                ),
        );

        if !open {
            return container.child(secondary(storage_hint));
        }

        container = container.child(secondary(storage_hint)).children(
            self.server_passwords
                .keys()
                .enumerate()
                .map(|(index, address)| {
                    let is_active = self.snapshot.is_some() && self.profile.address == *address;
                    let bookmark = self
                        .profile
                        .bookmarks
                        .iter()
                        .find(|entry| entry.address == *address)
                        .cloned();
                    let title = bookmark
                        .as_ref()
                        .map(|entry| entry.name.clone())
                        .unwrap_or_else(|| address.clone());
                    let addr_remove = address.clone();
                    let key = format!("remove-saved-password:{address}");
                    let confirming = self.confirm.as_deref() == Some(key.as_str());
                    row()
                        .gap_2()
                        .flex_wrap()
                        .justify_between()
                        .p_2p5()
                        .rounded_md()
                        .bg(rgb(WASH))
                        .child(
                            column()
                                .flex_1()
                                .min_w(px(180.))
                                .gap_0p5()
                                .child(
                                    row()
                                        .gap_1p5()
                                        .flex_wrap()
                                        .child(
                                            div()
                                                .truncate()
                                                .font_weight(FontWeight::MEDIUM)
                                                .child(title),
                                        )
                                        .children(is_active.then(|| {
                                            badge(crate::i18n::tr("当前连接"), GREEN, GREEN_BG)
                                        })),
                                )
                                .child(
                                    secondary(localized!(
                                        "{address} · 已加密保存",
                                        "{address} · Encrypted"
                                    ))
                                    .font_family("Consolas")
                                    .truncate(),
                                ),
                        )
                        .child(
                            row()
                                .gap_1()
                                .flex_wrap()
                                .children(bookmark.map(|edit_bookmark| {
                                    action(
                                        ("edit-saved-pw-bookmark", index),
                                        crate::i18n::tr("编辑书签"),
                                        Look::Ghost,
                                        cx,
                                        move |this, w, cx| {
                                            this.confirm = None;
                                            this.settings.edit(&edit_bookmark, w, cx);
                                        },
                                    )
                                    .small()
                                }))
                                .child(
                                    action(
                                        ("remove-saved-password", index),
                                        if confirming {
                                            crate::i18n::tr("确认移除")
                                        } else {
                                            crate::i18n::tr("移除")
                                        },
                                        if confirming {
                                            Look::Danger
                                        } else {
                                            Look::Ghost
                                        },
                                        cx,
                                        move |this, _, _| {
                                            this.remove_saved_password_confirmed(&addr_remove);
                                        },
                                    )
                                    .small(),
                                )
                                .children(confirming.then(|| {
                                    action(
                                        ("cancel-remove-saved-password", index),
                                        crate::i18n::tr("取消"),
                                        Look::Ghost,
                                        cx,
                                        |this, _, _| {
                                            this.confirm = None;
                                            this.notice = None;
                                        },
                                    )
                                    .small()
                                })),
                        )
                }),
        );
        container
    }

    fn trusted_pins_card(&self, cx: &Context<Self>) -> Div {
        let count = self.profile.pins.len();
        let open = self.settings.show_trusted_pins;
        let mut container = card().gap_3().child(
            row()
                .justify_between()
                .gap_2()
                .flex_wrap()
                .child(
                    row()
                        .gap_2()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(px(15.))
                                .child(crate::i18n::tr("已信任的服务器证书")),
                        )
                        .child(badge(
                            localized!("{count} 台", "{count} servers"),
                            MUTED,
                            CLOUD,
                        )),
                )
                .child(
                    action(
                        "toggle-trusted-pins",
                        if open {
                            crate::i18n::tr("收起")
                        } else {
                            crate::i18n::tr("展开管理")
                        },
                        Look::Outline,
                        cx,
                        |this, _, _| {
                            this.settings.show_trusted_pins = !this.settings.show_trusted_pins;
                        },
                    )
                    .icon(if open {
                        IconName::ChevronUp
                    } else {
                        IconName::ChevronDown
                    })
                    .small(),
                ),
        );

        if !open {
            return container.child(secondary(
                crate::i18n::tr("首次连接核对证书指纹后会自动记住，用于防止后续连接被替换。需要更换服务器证书时可在此移除记录。"),
            ));
        }

        container = container.children(self.profile.pins.iter().enumerate().map(
            |(index, (address, pin))| {
                let is_active = self.has_link() && self.profile.address == *address;
                let title = self
                    .profile
                    .bookmarks
                    .iter()
                    .find(|entry| entry.address == *address)
                    .map(|entry| entry.name.clone());
                let pin_copy = pin.clone();
                let addr_remove = address.clone();
                let key = format!("remove-pin:{address}");
                let confirming = self.confirm.as_deref() == Some(key.as_str());
                let preview = if pin.len() > 28 {
                    format!("{}…{}", &pin[..14], &pin[pin.len() - 12..])
                } else {
                    pin.clone()
                };
                row()
                    .gap_2()
                    .flex_wrap()
                    .justify_between()
                    .p_2p5()
                    .rounded_md()
                    .bg(rgb(WASH))
                    .child(
                        column()
                            .flex_1()
                            .min_w(px(180.))
                            .gap_0p5()
                            .child(
                                row()
                                    .gap_1p5()
                                    .flex_wrap()
                                    .child(
                                        div()
                                            .truncate()
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(title.unwrap_or_else(|| address.clone())),
                                    )
                                    .children(is_active.then(|| {
                                        badge(crate::i18n::tr("当前连接"), GREEN, GREEN_BG)
                                    })),
                            )
                            .child(
                                secondary(format!("{address} · {preview}"))
                                    .font_family("Consolas")
                                    .truncate(),
                            ),
                    )
                    .child(
                        row()
                            .gap_1()
                            .flex_wrap()
                            .child(
                                action(
                                    ("copy-pin", index),
                                    crate::i18n::tr("复制指纹"),
                                    Look::Ghost,
                                    cx,
                                    move |this, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            pin_copy.clone(),
                                        ));
                                        this.inform(crate::i18n::tr("已复制服务器证书指纹").into());
                                    },
                                )
                                .small(),
                            )
                            .child(
                                action(
                                    ("remove-pin", index),
                                    if confirming {
                                        crate::i18n::tr("确认移除")
                                    } else {
                                        crate::i18n::tr("移除信任")
                                    },
                                    if confirming {
                                        Look::Danger
                                    } else {
                                        Look::Ghost
                                    },
                                    cx,
                                    move |this, _, _| this.remove_trusted_pin(&addr_remove),
                                )
                                .small()
                                .disabled(is_active),
                            )
                            .children(confirming.then(|| {
                                action(
                                    ("cancel-remove-pin", index),
                                    crate::i18n::tr("取消"),
                                    Look::Ghost,
                                    cx,
                                    |this, _, _| {
                                        this.confirm = None;
                                        this.notice = None;
                                    },
                                )
                                .small()
                            })),
                    )
            },
        ));
        container
    }

    pub(super) fn server_settings(&self, cx: &Context<Self>) -> Div {
        let Some(state) = self.snapshot.as_ref() else {
            return card()
                .items_center()
                .gap_3()
                .py_6()
                .child(
                    row()
                        .size(px(46.))
                        .justify_center()
                        .rounded_lg()
                        .bg(rgb(BLUE_BG))
                        .child(icon(IconName::Network, BLUE, 22.)),
                )
                .child(
                    div()
                        .font_weight(FontWeight::BOLD)
                        .text_size(px(16.))
                        .child(crate::i18n::tr("当前未连接服务器")),
                )
                .child(
                    secondary(
                        crate::i18n::tr("连接到服务器后，可在独立窗口中查看服务器证书指纹、领取服主权限、设置服务器密码及配置文件传输策略。"),
                    )
                    .text_center(),
                )
                .child(
                    row()
                        .gap_2()
                        .flex_wrap()
                        .child(action(
                            "server-goto-connect",
                            crate::i18n::tr("前往连接服务器"),
                            Look::Primary,
                            cx,
                            |this, _, _| this.open_connections(),
                        ))
                        .child(action(
                            "server-goto-bookmarks",
                            crate::i18n::tr("管理书签"),
                            Look::Outline,
                            cx,
                            |this, _, _| this.open_settings(SettingsPage::Connections),
                        )),
                );
        };

        card()
            .items_center()
            .gap_3()
            .py_6()
            .child(
                row()
                    .size(px(46.))
                    .justify_center()
                    .rounded_lg()
                    .bg(rgb(BLUE_BG))
                    .child(icon(IconName::Network, BLUE, 22.)),
            )
            .child(
                div()
                    .font_weight(FontWeight::BOLD)
                    .text_size(px(16.))
                    .child(state.server.clone()),
            )
            .child(
                secondary(crate::i18n::tr(
                    "当前服务器设置（概览与访问、消息与频道、文件传输）已在独立子窗口中打开，方便与主聊天窗口并行操作。",
                ))
                .text_center(),
            )
            .child(
                action(
                    "open-server-settings-window",
                    crate::i18n::tr("打开当前服务器设置窗口"),
                    Look::Primary,
                    cx,
                    |this, _, cx| this.open_server_settings(cx),
                )
                .icon(IconName::SlidersHorizontal),
            )
    }

    pub(crate) fn claim_owner_token(&mut self, token: String) -> bool {
        let token = token.trim().to_owned();
        if token.is_empty() {
            self.inform(crate::i18n::tr("请填写服主令牌").into());
            false
        } else {
            self.request(
                Command::ClaimOwner { token },
                Some(FollowUp::Done(crate::i18n::tr("已领取服主权限"))),
            );
            true
        }
    }

    pub(crate) fn save_max_sessions(&mut self, raw: &str) {
        if self.me().is_none_or(|me| me.role != Role::Owner) {
            return;
        }
        let Some(max_sessions) = raw
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|n| (1..=pigeon_protocol::MAX_SESSIONS).contains(n))
        else {
            self.inform(crate::i18n::tr("服务器人数上限须为 1–2147483647").into());
            return;
        };
        self.request(
            Command::SetMaxSessions { max_sessions },
            Some(FollowUp::Done(crate::i18n::tr("人数上限已保存"))),
        );
    }

    pub(crate) fn save_server_password_value(&mut self, clear: bool, value: String) -> bool {
        if !self.channel_management_supported() || self.me().is_none_or(|me| me.role != Role::Owner)
        {
            return false;
        }
        if clear && self.confirm.as_deref() != Some("remove-server-password") {
            self.confirm = Some("remove-server-password".into());
            self.inform(crate::i18n::tr("移除后，新的连接无需服务器密码。请再次点击确认。").into());
            return false;
        }
        let password = if clear {
            None
        } else {
            if value.trim().is_empty()
                || value.chars().count() > MAX_SERVER_PASSWORD
                || value.chars().any(char::is_control)
            {
                self.inform(localized!(
                    "服务器密码须为 1–{MAX_SERVER_PASSWORD} 字，且不能包含控制字符或全为空白",
                    "Use 1–{MAX_SERVER_PASSWORD} characters without controls or only whitespace"
                ));
                return false;
            }
            Some(value)
        };
        self.confirm = None;
        self.request(
            Command::SetServerPassword {
                password: password.clone(),
            },
            Some(FollowUp::SetServerPassword {
                address: self.profile.address.clone(),
                password,
            }),
        );
        true
    }

    pub(super) fn save_bookmark(&mut self, window: &mut Window, cx: &mut App) {
        let name = self
            .settings
            .bookmark_name
            .read(cx)
            .value()
            .trim()
            .to_owned();
        let nickname = self
            .settings
            .bookmark_nickname
            .read(cx)
            .value()
            .trim()
            .to_owned();
        self.bookmark_error = None;
        if name.is_empty() || name.chars().count() > 80 || name.chars().any(char::is_control) {
            self.settings
                .bookmark_name
                .read(cx)
                .focus_handle(cx)
                .focus(window, cx);
            self.bookmark_error = Some(crate::i18n::tr("书签名称须为 1–80 字").into());
            return;
        }
        let address = match normalize_address(&self.settings.bookmark_address.read(cx).value()) {
            Ok(address) => address,
            Err(error) => {
                self.settings
                    .bookmark_address
                    .read(cx)
                    .focus_handle(cx)
                    .focus(window, cx);
                self.bookmark_error = Some(error.to_string());
                return;
            }
        };
        let channel = self.settings.bookmark_channel.read(cx).value();
        let default_channel = if channel.trim().is_empty() {
            None
        } else if let Some(id) = channel
            .trim()
            .parse::<ChannelId>()
            .ok()
            .filter(|id| *id > 0)
        {
            Some(id)
        } else {
            self.settings
                .bookmark_channel
                .read(cx)
                .focus_handle(cx)
                .focus(window, cx);
            self.bookmark_error = Some(crate::i18n::tr("默认频道 ID 须为正整数").into());
            return;
        };
        if nickname.chars().count() > MAX_NAME || nickname.chars().any(char::is_control) {
            self.settings
                .bookmark_nickname
                .read(cx)
                .focus_handle(cx)
                .focus(window, cx);
            self.bookmark_error = Some(crate::i18n::tr("专用昵称最多 32 字").into());
            return;
        }
        let raw_password = self.settings.bookmark_password.read(cx).value().to_string();
        let clear_password = self.settings.clear_bookmark_password;
        if !clear_password
            && !raw_password.is_empty()
            && (raw_password.trim().is_empty()
                || raw_password.chars().count() > MAX_SERVER_PASSWORD
                || raw_password.chars().any(char::is_control))
        {
            self.settings
                .bookmark_password
                .read(cx)
                .focus_handle(cx)
                .focus(window, cx);
            self.bookmark_error = Some(localized!(
                "服务器密码须为 1–{MAX_SERVER_PASSWORD} 字，且不能包含控制字符或全为空白",
                "Use 1–{MAX_SERVER_PASSWORD} characters without controls or only whitespace"
            ));
            return;
        }
        let editing = self.settings.editing_address().map(str::to_owned);
        if self.profile.bookmarks.iter().any(|entry| {
            entry.address == address && Some(entry.address.as_str()) != editing.as_deref()
        }) {
            self.settings
                .bookmark_address
                .read(cx)
                .focus_handle(cx)
                .focus(window, cx);
            self.bookmark_error = Some(crate::i18n::tr("该服务器地址已有书签").into());
            return;
        }
        let backup = self.profile.bookmarks.clone();
        let target_address = address.clone();
        let bookmark = Bookmark {
            name,
            address,
            nickname: (!nickname.is_empty()).then_some(nickname),
            default_channel,
        };
        if let Some(bookmark_before) = self
            .profile
            .bookmarks
            .iter_mut()
            .find(|entry| Some(entry.address.as_str()) == editing.as_deref())
        {
            *bookmark_before = bookmark;
        } else {
            self.profile.bookmarks.push(bookmark);
        }
        if self.persist() {
            let password_backup = self.server_passwords.clone();
            let mut passwords_changed = false;
            if clear_password {
                passwords_changed |= self.server_passwords.remove(&target_address).is_some();
                if let Some(old) = editing.as_deref().filter(|old| *old != target_address) {
                    passwords_changed |= self.server_passwords.remove(old).is_some();
                }
            } else if !raw_password.is_empty() {
                if let Some(old) = editing.as_deref().filter(|old| *old != target_address) {
                    passwords_changed |= self.server_passwords.remove(old).is_some();
                }
                passwords_changed |= self
                    .server_passwords
                    .insert(target_address.clone(), raw_password)
                    != password_backup.get(&target_address).cloned();
            } else if let Some(old) = editing.as_deref().filter(|old| *old != target_address)
                && !self.server_passwords.contains_key(&target_address)
                && let Some(migrated) = self.server_passwords.remove(old)
            {
                self.server_passwords.insert(target_address, migrated);
                passwords_changed = true;
            }
            if passwords_changed && !self.persist_passwords() {
                self.server_passwords = password_backup;
                self.confirm = None;
                self.settings.clear(window, cx);
                return;
            }
            self.confirm = None;
            self.settings.clear(window, cx);
            self.inform(crate::i18n::tr("书签已保存").into());
        } else {
            self.profile.bookmarks = backup;
        }
    }

    fn move_bookmark(&mut self, index: usize, delta: isize) {
        let Some(target) = index.checked_add_signed(delta) else {
            return;
        };
        if index >= self.profile.bookmarks.len() || target >= self.profile.bookmarks.len() {
            return;
        }
        self.confirm = None;
        let backup = self.profile.bookmarks.clone();
        self.profile.bookmarks.swap(index, target);
        if !self.persist() {
            self.profile.bookmarks = backup;
        }
    }

    fn remove_bookmark(&mut self, address: &str, name: &str, window: &mut Window, cx: &mut App) {
        let key = format!("remove-bookmark:{address}");
        if self.confirm.as_deref() != Some(key.as_str()) {
            self.confirm = Some(key);
            self.inform(localized!(
                "再次点击「确认移除」将删除书签「{name}」。",
                "Confirm again to delete “{name}”."
            ));
            return;
        }
        self.confirm = None;
        let backup = self.profile.bookmarks.clone();
        self.profile
            .bookmarks
            .retain(|entry| entry.address != address);
        if self.persist() {
            if self.settings.editing_address() == Some(address) {
                self.settings.clear(window, cx);
            }
            self.inform(localized!("已移除书签「{name}」", "Removed “{name}”"));
        } else {
            self.profile.bookmarks = backup;
        }
    }

    fn remove_saved_password_confirmed(&mut self, address: &str) {
        let key = format!("remove-saved-password:{address}");
        if self.confirm.as_deref() != Some(key.as_str()) {
            self.confirm = Some(key);
            self.inform(localized!(
                "再次点击将移除 {address} 的已保存密码，下次连接需重新输入。",
                "Click again to remove the password for {address}. Enter it next time."
            ));
            return;
        }
        self.confirm = None;
        if self.remove_saved_password(address) {
            self.inform(localized!(
                "已移除 {address} 的已保存密码",
                "Password removed for {address}"
            ));
        }
    }

    fn clear_all_saved_passwords_confirmed(&mut self) {
        if self.confirm.as_deref() != Some("clear-all-saved-passwords") {
            self.confirm = Some("clear-all-saved-passwords".into());
            self.inform(
                crate::i18n::tr("再次点击「确认清空」将删除本机保存的全部服务器密码。").into(),
            );
            return;
        }
        self.confirm = None;
        if self.clear_all_saved_passwords() {
            self.settings.show_saved_passwords = false;
            self.inform(crate::i18n::tr("已清空全部已保存的服务器密码").into());
        }
    }

    fn remove_trusted_pin(&mut self, address: &str) {
        if self.has_link() && self.profile.address == address {
            self.inform(crate::i18n::tr("断开该服务器连接后才可移除其证书信任").into());
            return;
        }
        let key = format!("remove-pin:{address}");
        if self.confirm.as_deref() != Some(key.as_str()) {
            self.confirm = Some(key);
            self.inform(localized!(
                "再次点击将移除 {address} 的已信任证书，下次连接需重新核对指纹。",
                "Click again to forget {address}. Verify again next time."
            ));
            return;
        }
        self.confirm = None;
        if let Some(previous) = self.profile.pins.remove(address) {
            if self.persist() {
                self.inform(localized!(
                    "已移除 {address} 的证书信任记录",
                    "Certificate forgotten for {address}"
                ));
            } else {
                self.profile.pins.insert(address.to_owned(), previous);
            }
        }
    }
}
