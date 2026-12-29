use super::*;
use crate::appearance::rgb;
use crate::i18n::tr;

fn welcome_banner(title: &'static str, compact: bool) -> Div {
    static SKY: LazyLock<Arc<Image>> = LazyLock::new(|| {
        Arc::new(Image::from_bytes(
            ImageFormat::Png,
            include_bytes!(concat!(env!("OUT_DIR"), "/join.png")).to_vec(),
        ))
    });
    let height = if compact { 68. } else { 116. };
    column()
        .relative()
        .h(px(height))
        .flex_shrink_0()
        .justify_center()
        .bg(fill())
        .rounded_t_xl()
        .child(
            img(SKY.clone())
                .absolute()
                .top_0()
                .right_0()
                .h(px(height))
                .w(px(height * 270. / 116.))
                .rounded_tr_xl(),
        )
        .child(
            column()
                .px(px(if compact { 16. } else { 26. }))
                .gap_1()
                .text_color(on_fill())
                .child(
                    div()
                        .text_size(px(if compact { 19. } else { 26. }))
                        .line_height(px(if compact { 26. } else { 36. }))
                        .font_weight(FontWeight::BOLD)
                        .child(title),
                )
                .when(!compact, |header| {
                    header.child(
                        div()
                            .text_color(on_fill())
                            .text_size(px(13.))
                            .line_height(px(20.))
                            .child(tr("与好友一起聊天、畅玩游戏")),
                    )
                }),
        )
}

impl Workspace {
    pub(super) fn connection_screen(&self, compact: bool, cx: &Context<Self>) -> impl IntoElement {
        let verifying = matches!(
            self.connection,
            Connection::Trust(_) | Connection::Changed { .. }
        );
        let title = if self.snapshot.is_some() {
            tr("已连接服务器")
        } else if verifying {
            tr("确认服务器身份")
        } else {
            tr("加入服务器")
        };
        let mut body = column()
            .gap_3()
            .line_height(px(20.))
            .p(px(if compact { 14. } else { 24. }));
        if let Some(state) = &self.snapshot {
            body = body
                .child(
                    row()
                        .gap_3()
                        .child(avatar(&state.server, GREEN_BG, GREEN, 42.))
                        .child(
                            column()
                                .min_w_0()
                                .flex_1()
                                .child(
                                    div()
                                        .font_weight(FontWeight::BOLD)
                                        .truncate()
                                        .child(state.server.clone()),
                                )
                                .child(secondary(self.profile.address.clone()).truncate()),
                        ),
                )
                .child(secondary(tr(
                    "返回当前服务器，或断开后切换到另一个服务器。",
                )))
                .child(
                    action(
                        "return-connection",
                        tr("返回服务器"),
                        Look::Primary,
                        cx,
                        |this, _, _| this.open_community(),
                    )
                    .large()
                    .w_full(),
                )
                .child(
                    action(
                        "disconnect-to-join",
                        tr("断开连接"),
                        Look::Ghost,
                        cx,
                        |this, w, cx| this.disconnect(w, cx),
                    )
                    .w_full(),
                );
        } else if verifying {
            body = body
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(self.profile.address.clone()),
                )
                .child(self.connection_detail(cx))
                .child(
                    action(
                        "cancel-connection",
                        tr("返回修改"),
                        Look::Ghost,
                        cx,
                        |this, w, cx| this.disconnect(w, cx),
                    )
                    .w_full(),
                );
        } else {
            if !matches!(self.connection, Connection::Idle) {
                body = body.child(self.connection_detail(cx));
            }
            body = body.child(self.join_form(compact, cx));
        }

        // Flexible spacers center short forms without clipping the top of tall ones.
        column()
            .id("connection")
            .flex_1()
            .min_h_0()
            .min_w_0()
            .smooth_list(self, "connection", cx)
            .test_support()
            .bg(rgb(WASH))
            .items_center()
            .p(px(if compact { 10. } else { 22. }))
            .child(div().flex_1())
            .child(
                column()
                    .w_full()
                    .max_w(px(540.))
                    .min_w_0()
                    .flex_shrink_0()
                    .bg(rgb(PAPER))
                    .rounded_xl()
                    .shadow_md()
                    .child(welcome_banner(title, compact))
                    .child(body),
            )
            .child(div().flex_1())
    }

    pub(super) fn invite_input(&self, preview: bool, disabled: bool, cx: &Context<Self>) -> Input {
        let field = if preview {
            &self.fields.preview_invite
        } else {
            &self.fields.connect_invite
        };
        let masked = field.read(cx).presentation().is_masked();
        let label = if masked {
            tr("显示邀请码")
        } else {
            tr("隐藏邀请码")
        };
        Input::new(field)
            .aria_label(self.invite_label())
            .disabled(disabled)
            .suffix(
                action(
                    "invite-reveal",
                    label,
                    Look::Ghost,
                    cx,
                    move |this, w, cx| {
                        let f = if preview {
                            &this.fields.preview_invite
                        } else {
                            &this.fields.connect_invite
                        };
                        f.update(cx, |input, cx| input.toggle_masked(w, cx));
                    },
                )
                .small()
                .disabled(disabled),
            )
    }
    fn join_form(&self, compact: bool, cx: &Context<Self>) -> Div {
        let disabled = self.backup_busy || self.is_attempting_connection();
        let saved = self
            .join_address(cx)
            .ok()
            .filter(|addr| self.has_saved_password(addr));
        let entering_password = !self.fields.connect_password.read(cx).value().is_empty();
        let invite =
            field_view(self.invite_label(), self.invite_input(false, disabled, cx)).min_w_0();
        let password = field_view(
            tr("服务器密码（可选）"),
            Input::new(&self.fields.connect_password)
                .aria_label(tr("服务器密码（可选）"))
                .mask_toggle()
                .disabled(disabled),
        )
        .min_w_0();
        column()
            .gap(px(if compact { 8. } else { 14. }))
            .child(field_view(
                tr("服务器地址"),
                Input::new(&self.fields.address)
                    .aria_label(tr("服务器地址"))
                    .prefix(icon(IconName::Network, DIM, 16.))
                    .cleanable(false)
                    .disabled(disabled),
            ))
            .child(field_view(
                tr("昵称"),
                Input::new(&self.fields.name)
                    .aria_label(tr("昵称"))
                    .prefix(icon(IconName::UserRound, DIM, 16.))
                    .disabled(disabled),
            ))
            .child(if compact {
                column().gap_2().child(invite).child(password)
            } else {
                row()
                    .gap_3()
                    .child(invite.flex_1())
                    .child(password.flex_1())
            })
            .children(saved.map(|addr| {
                row()
                    .justify_between()
                    .gap_1()
                    .flex_wrap()
                    .child(secondary(tr("已保存密码 · 留空自动使用")).text_color(rgb(GREEN)))
                    .child(
                        action(
                            "clear-connect-saved-password",
                            tr("清除"),
                            Look::Ghost,
                            cx,
                            move |this, _, _| {
                                if this.remove_saved_password(&addr) {
                                    this.inform(tr("已清除该服务器的已保存密码").into());
                                }
                            },
                        )
                        .small()
                        .disabled(disabled),
                    )
            }))
            .when(entering_password, |form| {
                form.child(secondary(
                    if self.profile.preferences.save_server_passwords {
                        tr("连接成功后自动保存服务器密码")
                    } else {
                        tr("自动保存已关闭")
                    },
                ))
            })
            .child(self.advanced_port(cx))
            .children(self.connect_error.clone().map(form_error))
            .child(
                row()
                    .gap_2()
                    .child(
                        action(
                            "connect",
                            if self.is_attempting_connection() {
                                tr("连接中…")
                            } else {
                                tr("连接服务器")
                            },
                            Look::Primary,
                            cx,
                            |this, w, cx| this.connect_fields(w, cx),
                        )
                        .icon(IconName::LogIn)
                        .large()
                        .h(px(40.))
                        .flex_1()
                        .disabled(disabled),
                    )
                    .children(self.is_attempting_connection().then(|| {
                        action(
                            "cancel-connection",
                            tr("取消连接"),
                            Look::Outline,
                            cx,
                            |this, w, cx| this.disconnect(w, cx),
                        )
                        .large()
                    })),
            )
    }

    fn advanced_port(&self, cx: &Context<Self>) -> Div {
        let expanded = self.join_advanced;
        let value = self.fields.port.read(cx).value();
        let default = crate::join::default_port(&self.fields.address.read(cx).value());
        let custom = !value.trim().is_empty() && value.trim() != default.to_string();
        let invalid = custom
            && self.join_address(cx).is_err()
            && pigeon_client::normalize_address(&self.fields.address.read(cx).value()).is_ok();
        let toggle = action(
            "join-advanced",
            tr("高级设置"),
            Look::Ghost,
            cx,
            |this, window, cx| {
                this.finish_address(window, cx);
                this.join_advanced = !this.join_advanced;
            },
        )
        .small()
        .disabled(self.is_attempting_connection())
        .icon(
            icon(IconName::ChevronDown, DIM, 14.)
                .rotate(radians(PI * self.motion.advanced.amount())),
        );
        column()
            .child(row().justify_between().gap_2().child(toggle).when(
                (custom || default != DEFAULT_PORT) && !expanded,
                |line| {
                    line.child(
                        secondary(if invalid {
                            tr("端口须为 1–65535").to_owned()
                        } else if !custom {
                            format!("WSS · {default}")
                        } else {
                            localized!("端口 {}", "Port {}", value.trim())
                        })
                        .min_w_0()
                        .truncate()
                        .text_color(rgb(if invalid { RED } else { BLUE })),
                    )
                },
            ))
            .when(self.motion.advanced.visible(), |section| {
                section.child(
                    self.motion.advanced.fold(
                        column().pt_2().child(
                            column()
                                .id("join-port")
                                .test_support()
                                .p_3()
                                .gap_1()
                                .bg(rgb(CLOUD))
                                .rounded_lg()
                                .child(
                                    row()
                                        .gap_2()
                                        .child(
                                            div()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .child(tr("端口")),
                                        )
                                        .child(
                                            div().w(px(108.)).child(
                                                Input::new(&self.fields.port)
                                                    .aria_label(tr("端口"))
                                                    .cleanable(false)
                                                    .disabled(
                                                        self.backup_busy
                                                            || self.is_attempting_connection(),
                                                    ),
                                            ),
                                        )
                                        .when(custom, |line| {
                                            line.child(
                                                action(
                                                    "reset-join-port",
                                                    tr("恢复默认"),
                                                    Look::Ghost,
                                                    cx,
                                                    |this, window, cx| {
                                                        set(&this.fields.port, "", window, cx);
                                                        this.clear_join_secrets(window, cx);
                                                    },
                                                )
                                                .small()
                                                .disabled(
                                                    self.backup_busy
                                                        || self.is_attempting_connection(),
                                                ),
                                            )
                                        }),
                                )
                                .child(if invalid {
                                    secondary(tr("端口须为 1–65535")).text_color(rgb(RED))
                                } else {
                                    secondary(localized!(
                                        "留空使用默认端口 {default}。",
                                        "Leave blank to use port {default}."
                                    ))
                                }),
                        ),
                    ),
                )
            })
    }

    pub(super) fn connection_navigation(&self, scale: f32, cx: &Context<Self>) -> Div {
        let on_home = !matches!(self.panel, Panel::ServerPreview(_));
        column()
            .flex_1()
            .min_h_0()
            .px_3()
            .pb_3()
            .child(sidebar_title("PigeonChat", app_icon(24., scale)))
            .child(
                column()
                    .id("home-sidebar")
                    .line_height(px(20.))
                    .smooth_list(self, "home-sidebar", cx)
                    .flex_1()
                    .min_h_0()
                    .gap_2()
                    .child(list_choice(
                        "home-connection",
                        tr("加入服务器"),
                        IconName::Plus,
                        on_home,
                        cx,
                        |this, w, cx| this.focus_join_form(w, cx),
                    ))
                    .children(self.snapshot.as_ref().map(|state| {
                        list_choice(
                            "home-return-server",
                            state.server.clone(),
                            IconName::ArrowLeft,
                            false,
                            cx,
                            |this, _, _| this.open_community(),
                        )
                    }))
                    .child(
                        row()
                            .pt_3()
                            .pl_2()
                            .gap_1()
                            .justify_between()
                            .child(secondary(tr("服务器书签")).font_weight(FontWeight::SEMIBOLD))
                            .child(
                                action(
                                    "manage-bookmarks",
                                    tr("管理"),
                                    Look::Ghost,
                                    cx,
                                    |this, _, _| this.open_settings(SettingsPage::Connections),
                                )
                                .small()
                                .icon(IconName::Settings),
                            ),
                    )
                    .when(self.profile.bookmarks.is_empty(), |side| {
                        side.child(
                            secondary(tr("将常用服务器加入书签，下次就能在这里快速连接。"))
                                .px_2()
                                .line_height(px(19.)),
                        )
                    })
                    .children(
                        self.profile
                            .bookmarks
                            .iter()
                            .enumerate()
                            .map(|(index, bookmark)| self.bookmark_shortcut(index, bookmark, cx)),
                    )
                    .child(div().flex_1())
                    .child(self.device_check(cx)),
            )
    }

    fn bookmark_shortcut(
        &self,
        index: usize,
        bookmark: &pigeon_client::Bookmark,
        cx: &Context<Self>,
    ) -> Div {
        let current = self.snapshot.is_some() && self.profile.address == bookmark.address;
        let pending = self.is_attempting_connection() && self.profile.address == bookmark.address;
        let preview =
            matches!(&self.panel, Panel::ServerPreview(addr) if addr == &bookmark.address);
        let shortcut = bookmark.clone();
        let preview_target = bookmark.clone();
        let label = if current {
            tr("返回")
        } else if pending {
            tr("取消")
        } else if self.snapshot.is_some() {
            tr("查看")
        } else {
            tr("连接")
        };
        row()
            .gap_2()
            .py_1()
            .px_1()
            .rounded_md()
            .when(preview, |el| el.bg(rgb(BLUE_BG)))
            .child(
                row()
                    .id(("home-preview", index))
                    .min_w_0()
                    .gap_2()
                    .flex_1()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.open_server_preview(&preview_target, w, cx);
                        cx.notify();
                    }))
                    .child(avatar(
                        &bookmark.name,
                        if current { GREEN_BG } else { PAPER },
                        if current { GREEN } else { BLUE },
                        30.,
                    ))
                    .child(
                        column()
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(bookmark.name.clone()),
                            )
                            .child(
                                secondary(bookmark.address.clone())
                                    .line_height(px(18.))
                                    .truncate(),
                            ),
                    ),
            )
            .child(
                action(
                    ("book", index),
                    label,
                    Look::Ghost,
                    cx,
                    move |this, w, cx| {
                        if current {
                            this.open_community();
                        } else if pending {
                            this.disconnect(w, cx);
                        } else if this.snapshot.is_some() {
                            this.open_server_preview(&shortcut, w, cx);
                        } else {
                            this.connect_bookmark(&shortcut, w, cx);
                        }
                    },
                )
                .small()
                .disabled(self.backup_busy),
            )
    }

    fn device_check(&self, cx: &Context<Self>) -> Div {
        let input = self.status.input_error.is_none();
        let output = self.status.output_error.is_none();
        let mode = match self.profile.preferences.voice_mode {
            VoiceMode::PushToTalk => {
                localized!("按住 {} 说话", "Hold {} to talk", key_name(self.key()))
            }
            VoiceMode::VoiceActivation => tr("语音激活").into(),
            VoiceMode::Continuous => tr("持续传输").into(),
        };
        column()
            .flex_shrink_0()
            .gap_1()
            .pt_2()
            .border_t_1()
            .border_color(rgb(LINE))
            .child(
                row()
                    .pl_2()
                    .gap_1()
                    .justify_between()
                    .flex_wrap()
                    .child(secondary(tr("通话设备")).font_weight(FontWeight::SEMIBOLD))
                    .child(
                        action(
                            "connection-test-tone",
                            tr("播放测试音"),
                            Look::Ghost,
                            cx,
                            |this, _, _| this.audio.test_output(),
                        )
                        .icon(IconName::Play)
                        .small()
                        .disabled(!output || self.profile.preferences.output_volume == 0),
                    ),
            )
            .children(
                [
                    (
                        "input-check",
                        tr("麦克风"),
                        IconName::Mic,
                        SettingsPage::Input,
                        input,
                        if self.mic_muted {
                            tr("已静音").into()
                        } else {
                            mode
                        },
                    ),
                    (
                        "output-check",
                        tr("耳机与扬声器"),
                        IconName::Headphones,
                        SettingsPage::Output,
                        output,
                        if self.deafened {
                            tr("已静音").into()
                        } else {
                            localized!(
                                "音量 {}%",
                                "Volume {}%",
                                self.profile.preferences.output_volume
                            )
                        },
                    ),
                ]
                .into_iter()
                .map(|(id, label, glyph, page, ok, detail)| {
                    Button::new(id)
                        .ghost()
                        .w_full()
                        .accessibility_label(label)
                        .child(
                            row()
                                .gap_2()
                                .flex_1()
                                .min_w_0()
                                .child(icon(glyph, if ok { GREEN } else { RED }, 15.))
                                .child(div().min_w_0().truncate().flex_1().child(label))
                                .child(
                                    secondary(if ok {
                                        detail
                                    } else {
                                        tr("设备不可用").into()
                                    })
                                    .text_color(rgb(if ok {
                                        MUTED
                                    } else {
                                        RED
                                    })),
                                )
                                .child(icon(IconName::ChevronRight, DIM, 13.)),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open_settings(page);
                            cx.notify();
                        }))
                }),
            )
    }
}
