use super::*;
use pigeon_audio::TestPhase;

impl Workspace {
    pub(super) fn microphone_test(&self, cx: &Context<Self>) -> Div {
        let test = &self.status.mic_test;
        let active = test.active();
        let prefs = &self.profile.preferences;
        let output_problem = self.status.output_error.is_some() || prefs.output_volume == 0;
        let problem = if self.status.input_error.is_some() {
            Some(crate::i18n::tr("麦克风不可用，请检查输入设备和录音权限。"))
        } else if self.status.output_error.is_some() {
            Some(crate::i18n::tr("播放设备不可用，请检查语音输出。"))
        } else if prefs.output_volume == 0 {
            Some(crate::i18n::tr("播放音量为 0，请先调高语音输出音量。"))
        } else {
            None
        };
        let peak_advice = |peak: i8| match peak {
            ..=-60 => crate::i18n::tr("几乎没有声音，请检查麦克风、输入增益和录音权限"),
            -59..=-36 => crate::i18n::tr("声音较轻，可靠近麦克风或提高输入增益"),
            -5.. => crate::i18n::tr("声音较响，建议降低输入增益以减少失真"),
            _ => crate::i18n::tr("已检测到声音，可按听感微调输入增益与降噪"),
        };
        let message = match test.phase {
            TestPhase::Idle => match test.peak_db {
                Some(peak) => localized!("上次测试最高帧电平 {peak} dBFS · {}。开启后将实时回放处理后的声音（建议佩戴耳机）。","Last peak {peak} dBFS · {}. Listen live with headphones.",
                    peak_advice(peak)
                ),
                None => crate::i18n::tr("开启后实时回放处理后的麦克风声音（类似耳返），可边说话边调节降噪与增益。建议佩戴耳机，测试期间暂停对外发言与应用共享。").to_owned(),
            },
            TestPhase::Monitoring => match test.peak_db {
                Some(peak) => localized!("请对着麦克风说话 · 实时耳返中（仅本机，已暂停发言与应用共享）· 最高帧电平 {peak} dBFS · {}","Speak now · Local monitoring, transmission and sharing paused · Peak {peak} dBFS · {}",
                    peak_advice(peak)
                ),
                None => crate::i18n::tr("请对着麦克风说话 · 实时耳返中（仅本机，已暂停发言与应用共享）").to_owned(),
            },
        };
        group(crate::i18n::tr("语音测试"))
            .child(self.level_meter())
            .children((prefs.voice_mode == VoiceMode::VoiceActivation).then(|| {
                level_control(
                    crate::i18n::tr("激活阈值"),
                    format!("{} dBFS", prefs.activation_db),
                    &self.settings.threshold,
                )
            }))
            .child(
                row()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        action(
                            "mic-test",
                            if active {
                                crate::i18n::tr("停止耳返")
                            } else {
                                crate::i18n::tr("测试麦克风（实时耳返）")
                            },
                            if active { Look::Danger } else { Look::Primary },
                            cx,
                            move |this, _, _| {
                                this.audio.monitor_input(true);
                                this.audio.test_microphone(!active);
                            },
                        )
                        .icon(IconName::Mic)
                        .disabled(!active && problem.is_some()),
                    )
                    .children(
                        active.then(|| {
                            badge(crate::i18n::tr("实时耳返中 · 仅本机"), GREEN, GREEN_BG)
                        }),
                    )
                    .children(
                        (self.status.input_error.is_none() && output_problem).then(|| {
                            action(
                                "mic-test-output",
                                crate::i18n::tr("前往语音输出"),
                                Look::Ghost,
                                cx,
                                |this, _, _| this.open_settings(SettingsPage::Output),
                            )
                            .small()
                        }),
                    ),
            )
            .child(secondary(message))
            .children(
                problem
                    .or(test.error)
                    .map(|error| secondary(crate::i18n::system(error)).text_color(rgb(RED))),
            )
    }

    #[cfg(windows)]
    fn sharing_block(&self) -> Option<&'static str> {
        let Some(room) = self.current_room().and_then(|id| self.channel(id)) else {
            return Some(crate::i18n::tr("加入语音频道后可开始共享。"));
        };
        if !room.can_speak || self.me().is_none_or(|me| me.server_muted) {
            return Some(crate::i18n::tr("当前没有发言权限。"));
        }
        if self.mic_muted || self.deafened {
            return Some(crate::i18n::tr("已静音，解除静音后可共享。"));
        }
        None
    }

    #[cfg(windows)]
    fn sharing_label(&self) -> &'static str {
        if !self.status.sharing.ready {
            return crate::i18n::tr("正在连接");
        }
        if self.sharing_block().is_some()
            || self.status.mic_test.active()
            || self.status.whispering
            || self.profile.preferences.application_volume == 0
        {
            return crate::i18n::tr("共享暂停");
        }
        if self.status.transmitting {
            crate::i18n::tr("共享中")
        } else {
            crate::i18n::tr("等待发言")
        }
    }

    #[cfg(windows)]
    pub(super) fn sharing_settings(&self, cx: &Context<Self>) -> Div {
        let s = &self.status;
        let current = s.sharing.source.as_ref();
        let prefs = &self.profile.preferences;
        let selected = self.settings.selected_app.as_ref().and_then(|chosen| {
            s.applications
                .iter()
                .find(|app| app.pid == chosen.pid && app.created == chosen.created)
        });
        let same = selected.is_some_and(|app| {
            current.is_some_and(|c| c.pid == app.pid && c.created == app.created)
        });
        let changed = current.is_some() && !same;
        let block = self.sharing_block();
        let hint = match prefs.voice_mode {
            VoiceMode::PushToTalk => localized!(
                "按住 {} 同时发送应用声音和麦克风，松开暂停。",
                "Hold {} to send app and mic audio together. Release to pause.",
                key_name(self.key())
            ),
            VoiceMode::VoiceActivation => {
                crate::i18n::tr("应用或麦克风达到激活阈值时，两路声音会一起发送。").into()
            }
            VoiceMode::Continuous => {
                crate::i18n::tr("持续传输已开启。开始共享后，两路声音会一起发送。").into()
            }
        };
        let choice = selected.cloned();
        let channel = self
            .current_room()
            .and_then(|id| self.channel(id))
            .map(|room| localized!("发送到「{}」", "Sharing to {}", room.channel.name))
            .unwrap_or_else(|| crate::i18n::tr("尚未加入通话").into());
        let mut sharing = group(crate::i18n::tr("共享到语音频道"))
            .child(
                row()
                    .flex_wrap()
                    .gap_2()
                    .child(badge(channel, BLUE, BLUE_BG))
                    .children(current.map(|app| {
                        badge(
                            format!("{} · {}", self.sharing_label(), app.name),
                            GREEN,
                            GREEN_BG,
                        )
                    })),
            )
            .child(secondary(hint))
            .child(level_control(
                crate::i18n::tr("共享音量"),
                format!("{}%", prefs.application_volume),
                &self.settings.application_volume,
            ))
            .children(s.sharing.level_db.map(|db| {
                column()
                    .gap_1()
                    .child(secondary(localized!(
                        "应用输入电平  {db} dBFS",
                        "App level  {db} dBFS"
                    )))
                    .child(meter((db as f32 + 60.) / 60., GREEN))
            }))
            .child(secondary(crate::i18n::tr(
                "只改变对方听到的应用音量。喊话只发送麦克风，闭麦或耳机静音会暂停两路声音。",
            )))
            .child(
                row()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        action(
                            "share-start",
                            if changed {
                                crate::i18n::tr("切换共享应用")
                            } else {
                                crate::i18n::tr("开始共享")
                            },
                            Look::Primary,
                            cx,
                            move |this, _, _| {
                                if let (Some(source), Some(snapshot)) =
                                    (choice.as_ref(), this.snapshot.as_ref())
                                    && this.sharing_block().is_none()
                                {
                                    this.audio
                                        .share_application(Some((source.clone(), snapshot.epoch)));
                                }
                            },
                        )
                        .disabled(s.scanning || same || selected.is_none() || block.is_some()),
                    )
                    .children(current.map(|_| {
                        action(
                            "share-stop",
                            crate::i18n::tr("停止共享"),
                            Look::Danger,
                            cx,
                            |this, _, _| this.audio.share_application(None),
                        )
                    }))
                    .child(
                        action(
                            "share-mode",
                            crate::i18n::tr("发言设置"),
                            Look::Ghost,
                            cx,
                            |this, _, _| this.open_settings(SettingsPage::Input),
                        )
                        .small(),
                    ),
            )
            .children(block.map(secondary))
            .children(
                s.sharing
                    .error
                    .as_ref()
                    .map(|message| secondary(crate::i18n::system(message)).text_color(rgb(RED))),
            );
        if let Some(source) = selected
            && !same
        {
            sharing = sharing.child(secondary(localized!(
                "已选 {} · PID {}，确认后开始共享。",
                "Selected {} · PID {}. Confirm to share.",
                source.name,
                source.pid
            )));
        }
        let mut list = group(crate::i18n::tr("选择应用"))
            .child(secondary(crate::i18n::tr("一次选择一个应用，包含它的子进程。浏览器可能共享多个标签页。切换频道、断线、锁屏或应用退出会停止共享。")))
            .child(row().gap_2().flex_wrap()
                .child(action("share-refresh",if s.scanning { crate::i18n::tr("查找中…") } else { crate::i18n::tr("刷新列表") },Look::Outline,cx,
                    |this,_,_|this.audio.refresh_applications()).small().disabled(s.scanning))
                .child(secondary(crate::i18n::tr("先在目标应用中播放声音，再刷新。"))));
        if let Some(error) = &s.scan_error {
            list = list.child(secondary(crate::i18n::system(error)).text_color(rgb(RED)));
        } else if s.applications.is_empty() && !s.scanning {
            list = list.child(secondary(crate::i18n::tr(
                "未找到可用的播放应用。请检查 Windows 音频服务和设备。",
            )));
        }
        for app in &s.applications {
            let chosen = selected == Some(app);
            let app = app.clone();
            let label = format!(
                "{}　·　{}　·　PID {}",
                app.name,
                if app.active {
                    crate::i18n::tr("活动中")
                } else {
                    crate::i18n::tr("空闲")
                },
                app.pid
            );
            list = list.child(device_choice(
                ("share-source", app.pid as usize),
                label,
                chosen,
                cx,
                move |this, _, _| {
                    this.settings.selected_app = Some(app.clone());
                },
            ));
        }
        column().gap_4().child(sharing).child(list)
    }

    #[cfg(windows)]
    pub(crate) fn application_dock(&self, cx: &Context<Self>) -> Option<Div> {
        let app = self.status.sharing.source.as_ref()?;
        Some(
            row()
                .px_2()
                .py_1()
                .gap_1()
                .bg(rgb(GREEN_BG))
                .flex_shrink_0()
                .child(
                    div().flex_1().min_w_0().child(
                        list_choice(
                            "app-share-open",
                            format!("{} · {}", self.sharing_label(), app.name),
                            IconName::AudioLines,
                            false,
                            cx,
                            |this, _, _| this.open_settings(SettingsPage::Sharing),
                        )
                        .small(),
                    ),
                )
                .child(
                    action(
                        "app-share-stop",
                        crate::i18n::tr("停止"),
                        Look::Outline,
                        cx,
                        |this, _, _| this.audio.share_application(None),
                    )
                    .small(),
                ),
        )
    }
    #[cfg(not(windows))]
    pub(crate) fn application_dock(&self, _: &Context<Self>) -> Option<Div> {
        None
    }
}

#[cfg(windows)]
fn meter(fraction: f32, color: u32) -> Div {
    div().w_full().rounded_full().h(px(5.)).bg(rgb(LINE)).child(
        div()
            .rounded_full()
            .h_full()
            .w(relative(fraction.clamp(0., 1.)))
            .bg(rgb(color)),
    )
}

#[cfg(test)]
mod tests {
    use super::{SettingsPage, TestPhase};
    #[cfg(windows)]
    use gpui_kit::component::slider::SliderEvent;
    use gpui_kit::{TestAppContext, px, size, test::TestWindowExt};

    #[gpui_kit::test]
    fn local_check_has_controls_when_offline_and_while_playing(cx: &mut TestAppContext) {
        let (model, visual, _temp, _runtime) = crate::ui_tests::client(cx);
        visual.simulate_resize(size(px(790.), px(510.)));
        visual.update(|window, cx| {
            model.update(cx, |this, cx| {
                this.snapshot = None;
                this.open_settings(SettingsPage::Input);
                this.status.input_error = None;
                this.status.output_error = None;
                this.status.microphone_db = Some(-18);
                cx.notify();
            });
            window.render_frame(cx);
            assert!(window.find("mic-test").visible());
            window.click("mic-test", cx);
            model.update(cx, |this, cx| {
                this.status.mic_test.phase = TestPhase::Monitoring;
                this.status.mic_test.peak_db = Some(-18);
                cx.notify();
            });
            window.render_frame(cx);
            assert!(window.find("mic-test").bounds().right() < window.viewport_size().width);
            window.click("mic-test", cx);
            window.click("settings-back", cx);
            assert!(model.read(cx).panel != crate::workspace::Panel::Settings);
        });
    }

    #[cfg(windows)]
    #[gpui_kit::test]
    fn app_selection_requires_confirmation_and_only_volume_persists(cx: &mut TestAppContext) {
        let (model, visual, temp, _runtime) = crate::ui_tests::client(cx);
        let app = pigeon_audio::Application {
            pid: 87231,
            created: 1,
            name: "synthetic-player.exe".into(),
            active: true,
        };
        visual.simulate_resize(size(px(1120.), px(760.)));
        visual.update(|window, cx| {
            window.render_frame(cx);
            window.click("dock-settings", cx);
            window.click(("settings-page", SettingsPage::Sharing as usize), cx);
            model.update(cx, |this, cx| {
                this.status.applications = vec![app.clone()];
                this.status.scanning = false;
                this.status.scan_error = None;
                cx.notify();
            });
            window.render_frame(cx);
            window.click(("share-source", app.pid as usize), cx);
            assert_eq!(model.read(cx).settings.selected_app.as_ref(), Some(&app));
            assert!(model.read(cx).audio.status().sharing.source.is_none());
            assert!(window.find("share-start").visible());
            let volume = model.read(cx).settings.application_volume.clone();
            volume.update(cx, |_, cx| cx.emit(SliderEvent::Release(76f32.into())));
            model.update(cx, |this, cx| {
                this.status.sharing.source = Some(app.clone());
                this.status.sharing.ready = true;
                this.status.sharing.level_db = Some(-21);
                this.status.transmitting = true;
                assert_eq!(this.sharing_label(), "共享中");
                this.status.whispering = true;
                assert_eq!(this.sharing_label(), "共享暂停");
                this.status.whispering = false;
                this.mic_muted = true;
                assert!(this.sharing_block().is_some());
                cx.notify();
            });
            window.render_frame(cx);
            assert!(window.find("share-stop").visible());
            window.click("settings-back", cx);
            assert!(window.find("app-share-stop").visible());
        });
        visual.simulate_resize(size(px(790.), px(510.)));
        visual.update(|window, cx| {
            window.render_frame(cx);
            window.click("app-share-open", cx);
            assert!(model.read(cx).settings_page == SettingsPage::Sharing);
            assert!(window.find("app-share-stop").bounds().right() < window.viewport_size().width);
            window.click("app-share-stop", cx);
        });
        let saved = pigeon_client::ProfileStore::open(temp.path().to_owned())
            .unwrap()
            .profile()
            .unwrap();
        assert_eq!(saved.preferences.application_volume, 76);
        assert_eq!(saved.preferences.input_gain, 100);
        assert_eq!(saved.preferences.output_volume, 100);
        assert!(
            !std::fs::read_to_string(temp.path().join("profile.json"))
                .unwrap()
                .contains("synthetic-player")
        );
    }
}
