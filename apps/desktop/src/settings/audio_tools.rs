use super::*;
use crate::appearance::rgb;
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
    pub(crate) fn sharing_block(&self) -> Option<&'static str> {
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
    pub(crate) fn sharing_label(&self) -> &'static str {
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
                            |this, _, cx| this.open_app_sharing_window(cx),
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
                        |this, _, _| this.stop_app_sharing(),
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

#[cfg(test)]
mod tests {
    use super::{SettingsPage, TestPhase};
    #[cfg(windows)]
    use crate::subwindows::SubWindowKey;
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
    fn app_sharing_subwindow_couples_with_voice_and_persists_only_volume(cx: &mut TestAppContext) {
        let (model, visual, temp, _runtime) = crate::ui_tests::client(cx);
        let app = pigeon_audio::Application {
            pid: 87231,
            created: 1,
            name: "synthetic-player.exe".into(),
            active: true,
        };
        let app_two = pigeon_audio::Application {
            pid: 87232,
            created: 2,
            name: "synthetic-game.exe".into(),
            active: true,
        };
        visual.simulate_resize(size(px(1120.), px(760.)));
        // Start from VoiceActivation mode so we can verify auto-Continuous + automatic restoration.
        visual.update(|_, cx| {
            model.update(cx, |this, _| {
                this.profile.preferences.voice_mode = pigeon_client::VoiceMode::VoiceActivation;
                this.apply_voice_options();
                this.persist();
            });
        });

        // 1. Inside a voice channel, bottom-left dock shows the app-sharing icon button.
        visual.update(|window, cx| {
            window.render_frame(cx);
            assert!(window.find("dock-app-sharing").visible());
            window.click("dock-app-sharing", cx);
        });
        visual.run_until_parked();
        visual.update(|_, cx| {
            assert!(model.read(cx).has_subwindow(&SubWindowKey::AppSharing));
            model.update(cx, |this, cx| {
                this.status.applications = vec![app.clone(), app_two.clone()];
                this.status.scanning = false;
                this.status.scan_error = None;
                cx.notify();
            });
        });

        // 2. Interact inside the independent AppSharing subwindow (select app, start sharing -> Continuous).
        crate::ui_tests::with_subwindow(visual, &model, &SubWindowKey::AppSharing, |w, cx| {
            w.render_frame(cx);
            w.click(("share-source", app.pid as usize), cx);
            assert_eq!(model.read(cx).settings.selected_app.as_ref(), Some(&app));
            assert!(model.read(cx).audio.status().sharing.source.is_none());
            assert!(w.find("app-share-toggle").visible());
            assert!(w.find("share-start").visible());
            w.click("share-start", cx);
        });

        // Starting sharing auto-switches to Continuous; switching apps keeps original VoiceActivation saved.
        let volume = visual.update(|_, cx| model.read(cx).settings.application_volume.clone());
        visual.update(|_, cx| {
            assert_eq!(
                model.read(cx).profile.preferences.voice_mode,
                pigeon_client::VoiceMode::Continuous
            );
            assert!(model.read(cx).sharing_mode_overridden());
            model.update(cx, |this, _| {
                this.start_app_sharing(app_two.clone());
            });
            // Adjusting sharing volume persists 76% WITHOUT overwriting disk voice_mode with Continuous.
            volume.update(cx, |_, cx| cx.emit(SliderEvent::Release(76f32.into())));
            model.update(cx, |this, cx| {
                this.status.sharing.source = Some(app_two.clone());
                this.status.sharing.ready = true;
                this.status.sharing.level_db = Some(-21);
                this.status.transmitting = true;
                assert!(!this.sync_sharing_mode_override());
                assert_eq!(this.sharing_label(), "共享中");
                this.status.whispering = true;
                assert_eq!(this.sharing_label(), "共享暂停");
                this.status.whispering = false;
                cx.notify();
            });
        });
        let saved_mid_share = pigeon_client::ProfileStore::open(temp.path().to_owned())
            .unwrap()
            .profile()
            .unwrap();
        assert_eq!(
            saved_mid_share.preferences.voice_mode,
            pigeon_client::VoiceMode::VoiceActivation
        );

        // 3. Switching between voice channels keeps subwindow, sharing, AND Continuous mode active!
        visual.update(|w, cx| {
            model.update(cx, |this, cx| {
                let mut switched = this.snapshot.clone().unwrap();
                switched.room = Some(2);
                switched.epoch = 44;
                this.control(pigeon_protocol::ServerFrame::Snapshot { state: switched });
                cx.notify();
            });
            w.render_frame(cx);
            assert!(model.read(cx).has_subwindow(&SubWindowKey::AppSharing));
            assert!(model.read(cx).status.sharing.source.is_some());
            assert_eq!(
                model.read(cx).profile.preferences.voice_mode,
                pigeon_client::VoiceMode::Continuous
            );
            assert!(w.find("app-share-stop").visible());
        });

        // 4. Leaving voice completely auto-closes subwindow, hides dock icon, stops sharing, and restores VoiceActivation!
        visual.update(|w, cx| {
            model.update(cx, |this, cx| {
                let mut left = this.snapshot.clone().unwrap();
                left.room = None;
                this.control(pigeon_protocol::ServerFrame::Snapshot { state: left });
                cx.notify();
            });
            w.render_frame(cx);
        });
        visual.run_until_parked();
        visual.update(|w, cx| {
            w.render_frame(cx);
            assert!(!model.read(cx).has_subwindow(&SubWindowKey::AppSharing));
            assert!(model.read(cx).status.sharing.source.is_none());
            assert_eq!(
                model.read(cx).profile.preferences.voice_mode,
                pigeon_client::VoiceMode::VoiceActivation
            );
            assert!(!model.read(cx).sharing_mode_overridden());
            assert!(w.try_find("dock-app-sharing").is_none());
        });

        // 5. Rejoining voice, starting sharing from PushToTalk, then hiding controls continues sharing until explicitly stopped.
        visual.update(|w, cx| {
            model.update(cx, |this, cx| {
                this.profile.preferences.voice_mode = pigeon_client::VoiceMode::PushToTalk;
                this.apply_voice_options();
                let mut rejoined = this.snapshot.clone().unwrap();
                rejoined.room = Some(1);
                this.control(pigeon_protocol::ServerFrame::Snapshot { state: rejoined });
                cx.notify();
            });
            w.render_frame(cx);
            w.click("dock-app-sharing", cx);
        });
        visual.run_until_parked();
        visual.update(|_, cx| {
            model.update(cx, |this, cx| {
                this.start_app_sharing(app.clone());
                assert_eq!(
                    this.profile.preferences.voice_mode,
                    pigeon_client::VoiceMode::Continuous
                );
                this.status.sharing.source = Some(app.clone());
                this.status.sharing.ready = true;
                this.close_subwindow(&SubWindowKey::AppSharing, cx);
                cx.notify();
            });
        });
        visual.run_until_parked();
        visual.update(|_, cx| {
            assert!(!model.read(cx).has_subwindow(&SubWindowKey::AppSharing));
            assert!(model.read(cx).status.sharing.source.is_some());
            model.update(cx, |this, _| this.stop_app_sharing());
            assert_eq!(
                model.read(cx).profile.preferences.voice_mode,
                pigeon_client::VoiceMode::PushToTalk
            );
        });

        // 6. Async audio-thread stop (e.g., screen lock / target app exit) also restores previous voice mode!
        visual.update(|_, cx| {
            model.update(cx, |this, _| {
                this.start_app_sharing(app.clone());
                this.status.sharing.source = Some(app.clone());
                assert!(!this.sync_sharing_mode_override());
                // Target app exits -> audio thread drops sharing.source to None.
                this.status.sharing.source = None;
                assert!(this.sync_sharing_mode_override());
                assert_eq!(
                    this.profile.preferences.voice_mode,
                    pigeon_client::VoiceMode::PushToTalk
                );
                assert!(!this.sharing_mode_overridden());
            });
        });

        let saved = pigeon_client::ProfileStore::open(temp.path().to_owned())
            .unwrap()
            .profile()
            .unwrap();
        assert_eq!(saved.preferences.application_volume, 76);
        assert_eq!(saved.preferences.input_gain, 100);
        assert_eq!(saved.preferences.output_volume, 100);
        assert_eq!(
            saved.preferences.voice_mode,
            pigeon_client::VoiceMode::VoiceActivation
        );
        assert!(
            !std::fs::read_to_string(temp.path().join("profile.json"))
                .unwrap()
                .contains("synthetic-player")
        );
    }
}
