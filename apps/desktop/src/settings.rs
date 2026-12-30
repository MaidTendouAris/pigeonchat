use crate::appearance::rgb;
use crate::scrolling::SmoothList as _;
mod accent;
mod audio_tools;
mod connections;
pub(crate) mod packs;

use crate::{
    menus,
    view::{
        BLUE, BLUE_BG, CLOUD, DIM, GREEN, GREEN_BG, INK, LINE, Look, MUTED, RED, RED_BG, WASH,
        action, badge, card, column, field_view, fingerprint, icon, info_box, row, secondary,
    },
    workspace::{FollowUp, Panel, Workspace, field, key_name, set},
};
use connections::BookmarkForm;
use gpui_kit::{
    assets::IconName,
    component::{
        Disableable, Sizable,
        button::{Button, ButtonVariants},
        input::{Input, InputEvent, InputState},
        slider::{Slider, SliderEvent, SliderState},
        switch::Switch,
    },
    prelude::FluentBuilder,
    *,
};
use pigeon_audio::{
    CaptureMode, EchoReference, NoiseSuppressionLevel, ProcessingOptions, Sound, VoiceOptions,
};
use pigeon_client::{
    Bookmark, NoiseReduction, NotificationPreferences, Preferences, VoiceMode, normalize_address,
};
use pigeon_protocol::{ChannelId, Command, MAX_NAME, MAX_SERVER_PASSWORD, Role};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SettingsPage {
    Input,
    Output,
    Notifications,
    Hotkeys,
    #[cfg(windows)]
    Overlay,
    Appearance,
    Connections,
    Bots,
    Server,
    Identity,
    Diagnostics,
    Updates,
}

impl SettingsPage {
    const SECTIONS: &[(&'static str, &[Self])] = &[
        (
            "音频与通知",
            &[Self::Input, Self::Output, Self::Notifications],
        ),
        (
            "交互与外观",
            &[
                Self::Hotkeys,
                #[cfg(windows)]
                Self::Overlay,
                Self::Appearance,
            ],
        ),
        (
            "书签与服务器",
            &[Self::Connections, Self::Server, Self::Bots],
        ),
        (
            "安全与诊断",
            &[Self::Identity, Self::Diagnostics, Self::Updates],
        ),
    ];

    fn title(self) -> &'static str {
        match self {
            Self::Input => crate::i18n::tr("语音输入"),
            Self::Output => crate::i18n::tr("语音输出"),
            Self::Notifications => crate::i18n::tr("事件提示音"),
            Self::Hotkeys => crate::i18n::tr("快捷键"),
            #[cfg(windows)]
            Self::Overlay => crate::i18n::tr("游戏内覆盖"),
            Self::Appearance => crate::i18n::tr("界面"),
            Self::Connections => crate::i18n::tr("书签与连接"),
            Self::Bots => crate::i18n::tr("MCP 与机器人"),
            Self::Server => crate::i18n::tr("当前服务器"),
            Self::Identity => crate::i18n::tr("本机身份"),
            Self::Diagnostics => crate::i18n::tr("通话诊断"),
            Self::Updates => crate::i18n::tr("软件更新"),
        }
    }

    fn subtitle(self) -> &'static str {
        match self {
            Self::Input => crate::i18n::tr("配置发言模式、麦克风测试、降噪处理与输入设备。"),
            Self::Output => crate::i18n::tr("选择播放设备、调整输出音量并播放测试音。"),
            Self::Notifications => crate::i18n::tr("控制各类通话和消息事件的提示音开关与音量。"),
            Self::Hotkeys => crate::i18n::tr("自定义按键说话快捷键，并查看常用窗口操作。"),
            #[cfg(windows)]
            Self::Overlay => crate::i18n::tr("设置窗口化与全屏游戏中的性能监视、语音和消息。"),
            Self::Appearance => crate::i18n::tr("调整界面密度、动效和侧边栏宽度。"),
            Self::Connections => {
                crate::i18n::tr("管理服务器书签、自动重连与密码保存偏好，以及已信任证书。")
            }
            Self::Bots => crate::i18n::tr("管理机器人、设备配对与本机 Agent 授权。"),
            Self::Server => {
                crate::i18n::tr("查看当前服务器证书、领取服主权限，管理密码与文件传输。")
            }
            Self::Identity => crate::i18n::tr("查看设备身份指纹，导出或导入加密身份备份。"),
            Self::Diagnostics => crate::i18n::tr("实时查看网络连接质量与本地音频缓冲统计。"),
            Self::Updates => crate::i18n::tr("检查 GitHub 上的正式版，选择何时更新桌面端。"),
        }
    }

    fn symbol(self) -> IconName {
        match self {
            Self::Input => IconName::Mic,
            Self::Output => IconName::Headphones,
            Self::Notifications => IconName::Bell,
            Self::Hotkeys => IconName::Keyboard,
            #[cfg(windows)]
            Self::Overlay => IconName::Gamepad2,
            Self::Appearance => IconName::PanelsTopLeft,
            Self::Connections => IconName::Bookmark,
            Self::Bots => IconName::Cpu,
            Self::Server => IconName::Network,
            Self::Identity => IconName::Shield,
            Self::Diagnostics => IconName::Activity,
            Self::Updates => IconName::Download,
        }
    }
}

type NotificationToggle = (&'static str, fn(&mut NotificationPreferences) -> &mut bool);

pub struct SettingsControls {
    pub(crate) accent: accent::AccentEditor,
    gain: Entity<SliderState>,
    volume: Entity<SliderState>,
    #[cfg(windows)]
    application_volume: Entity<SliderState>,
    #[cfg(windows)]
    pub(crate) selected_app: Option<pigeon_audio::Application>,
    notification_volume: Entity<SliderState>,
    threshold: Entity<SliderState>,
    #[cfg(windows)]
    transparency: Entity<SliderState>,
    #[cfg(windows)]
    overlay_size: Entity<SliderState>,
    bookmark_name: Entity<InputState>,
    bookmark_address: Entity<InputState>,
    bookmark_nickname: Entity<InputState>,
    pub(crate) bookmark_password: Entity<InputState>,
    bookmark_channel: Entity<InputState>,
    pub(crate) clear_bookmark_password: bool,
    pub(crate) choosing_bookmark_channel: bool,
    bookmark_form: BookmarkForm,
    show_saved_passwords: bool,
    show_trusted_pins: bool,
    identity_import: bool,
}

#[derive(Clone, Copy)]
enum AudioSlider {
    Gain,
    #[cfg(windows)]
    ApplicationVolume,
    Volume,
    NotificationVolume,
    Threshold,
}

impl SettingsControls {
    pub(crate) fn input_slider(&self, label: &'static str) -> Slider {
        Slider::new(&self.gain).accessibility_label(label)
    }

    pub(crate) fn output_slider(&self, label: &'static str) -> Slider {
        Slider::new(&self.volume).accessibility_label(label)
    }

    #[cfg(windows)]
    pub(crate) fn application_volume_slider(&self) -> &Entity<SliderState> {
        &self.application_volume
    }

    pub fn new(
        window: &mut Window,
        cx: &mut Context<Workspace>,
        prefs: &Preferences,
        #[cfg(windows)] overlay_scale: u8,
    ) -> Self {
        let bookmark_name = field(window, cx, crate::i18n::tr("例如 周末小队"), "", false);
        let bookmark_address = field(window, cx, crate::i18n::tr("域名或 IP:端口"), "", false);
        let bookmark_nickname = field(window, cx, crate::i18n::tr("留空时使用默认昵称"), "", false);
        let bookmark_password = field(window, cx, crate::i18n::tr("服务器密码（可选）"), "", true);
        let bookmark_channel = field(
            window,
            cx,
            crate::i18n::tr("留空默认进入服务器大厅"),
            "",
            false,
        );
        for input in [
            &bookmark_name,
            &bookmark_address,
            &bookmark_nickname,
            &bookmark_channel,
        ] {
            cx.subscribe_in(input, window, |this, _, event, window, cx| match event {
                InputEvent::Change => {
                    this.bookmark_error = None;
                    cx.notify();
                }
                InputEvent::PressEnter { .. }
                    if this.panel == Panel::Settings
                        && this.settings_page == SettingsPage::Connections
                        && this.settings.is_form_open() =>
                {
                    this.save_bookmark(window, cx);
                    cx.notify();
                }
                _ => {}
            })
            .detach();
        }
        cx.subscribe_in(
            &bookmark_password,
            window,
            |this, input, event, window, cx| match event {
                InputEvent::Change => {
                    this.bookmark_error = None;
                    if !input.read(cx).value().is_empty() {
                        this.settings.clear_bookmark_password = false;
                    }
                    cx.notify();
                }
                InputEvent::PressEnter { .. }
                    if this.panel == Panel::Settings
                        && this.settings_page == SettingsPage::Connections
                        && this.settings.is_form_open() =>
                {
                    this.save_bookmark(window, cx);
                    cx.notify();
                }
                _ => {}
            },
        )
        .detach();
        Self {
            accent: accent::AccentEditor::new(window, cx, prefs),
            #[cfg(windows)]
            transparency: overlay_slider(cx, prefs.overlay.background_transparency, false),
            #[cfg(windows)]
            overlay_size: overlay_slider(cx, overlay_scale, true),
            gain: audio_slider(
                cx,
                AudioSlider::Gain,
                0.,
                200.,
                5.,
                f32::from(prefs.input_gain),
            ),
            #[cfg(windows)]
            selected_app: None,
            #[cfg(windows)]
            application_volume: audio_slider(
                cx,
                AudioSlider::ApplicationVolume,
                0.,
                200.,
                1.,
                f32::from(prefs.application_volume),
            ),
            volume: audio_slider(
                cx,
                AudioSlider::Volume,
                0.,
                100.,
                1.,
                f32::from(prefs.output_volume),
            ),
            notification_volume: audio_slider(
                cx,
                AudioSlider::NotificationVolume,
                0.,
                100.,
                1.,
                f32::from(prefs.notifications.volume),
            ),
            threshold: audio_slider(
                cx,
                AudioSlider::Threshold,
                -60.,
                -12.,
                1.,
                f32::from(prefs.activation_db),
            ),
            bookmark_name,
            bookmark_address,
            bookmark_nickname,
            bookmark_password,
            bookmark_channel,
            clear_bookmark_password: false,
            choosing_bookmark_channel: false,
            bookmark_form: BookmarkForm::Closed,
            show_saved_passwords: false,
            show_trusted_pins: false,
            identity_import: false,
        }
    }
}

#[cfg(windows)]
fn overlay_slider(cx: &mut Context<Workspace>, value: u8, size: bool) -> Entity<SliderState> {
    let state = cx.new(|_| {
        SliderState::new()
            .min(if size { 60. } else { 0. })
            .max(if size { 200. } else { 100. })
            .step(5.)
            .default_value(f32::from(value))
    });
    cx.subscribe(&state, move |this, _, event, cx| {
        let (value, release) = match event {
            SliderEvent::Change(value) => (value.start(), false),
            SliderEvent::Release(value) => (value.start(), true),
        };
        let percent = value.round() as u8;
        if size {
            this.overlay.options.scale = percent.clamp(60, 200);
            this.overlay.resize_preview();
            if release {
                this.save_overlay_options();
            }
        } else {
            this.profile.preferences.overlay.background_transparency = percent;
            this.overlay.adjust_preview(percent);
            if release {
                this.persist();
            }
        }
        cx.notify();
    })
    .detach();
    state
}

fn audio_slider(
    cx: &mut Context<Workspace>,
    slider: AudioSlider,
    min: f32,
    max: f32,
    step: f32,
    value: f32,
) -> Entity<SliderState> {
    let state = cx.new(|_| {
        SliderState::new()
            .min(min)
            .max(max)
            .step(step)
            .default_value(value)
    });
    cx.subscribe(&state, move |this, _, event, cx| {
        let (value, release) = match event {
            SliderEvent::Change(value) => (value.start(), false),
            SliderEvent::Release(value) => (value.start(), true),
        };
        let prefs = &mut this.profile.preferences;
        match slider {
            #[cfg(windows)]
            AudioSlider::ApplicationVolume => prefs.application_volume = value.round() as u8,
            AudioSlider::Gain => prefs.input_gain = value.round() as u16,
            AudioSlider::Volume => prefs.output_volume = value.round() as u8,
            AudioSlider::NotificationVolume => prefs.notifications.volume = value.round() as u8,
            AudioSlider::Threshold => prefs.activation_db = value.round() as i8,
        }
        if matches!(slider, AudioSlider::NotificationVolume) {
            if prefs.notifications.volume == 0 {
                this.audio.stop_event_sounds();
            }
        } else {
            this.apply_voice_options();
        }
        if release {
            this.persist();
        }
        cx.notify();
    })
    .detach();
    state
}

pub fn voice_options(prefs: &Preferences) -> VoiceOptions {
    VoiceOptions {
        mode: match prefs.voice_mode {
            VoiceMode::PushToTalk => CaptureMode::PushToTalk,
            VoiceMode::VoiceActivation => CaptureMode::VoiceActivation,
            VoiceMode::Continuous => CaptureMode::Continuous,
        },
        input_gain: prefs.input_gain,
        application_volume: prefs.application_volume,
        output_volume: prefs.output_volume,
        receive_agc: prefs.receive_agc,
        activation_db: prefs.activation_db,
        processing: ProcessingOptions {
            noise: match prefs.noise_reduction {
                NoiseReduction::Off => None,
                NoiseReduction::Low => Some(NoiseSuppressionLevel::Low),
                NoiseReduction::Moderate => Some(NoiseSuppressionLevel::Moderate),
                NoiseReduction::High => Some(NoiseSuppressionLevel::High),
                NoiseReduction::VeryHigh => Some(NoiseSuppressionLevel::VeryHigh),
            },
            echo_cancellation: prefs.echo_cancellation,
            keyboard_suppression: prefs.keyboard_suppression,
        },
    }
}

impl Workspace {
    pub fn settings_navigation(&self, cx: &Context<Self>) -> Div {
        let online = self.snapshot.is_some();
        let mut list = column()
            .id("settings-navigation")
            .smooth_list(self, "settings-nav", cx)
            .flex_1()
            .min_h_0()
            .gap_0p5();

        for (section_idx, &(heading, items)) in SettingsPage::SECTIONS.iter().enumerate() {
            list = list.child(nav_section(crate::i18n::tr(heading), section_idx > 0));
            for &item in items {
                let is_server_win = item == SettingsPage::Server;
                let selected = !is_server_win && item == self.settings_page;
                let show_online_dot = is_server_win && online;
                list = list.child(nav_choice(
                    ("settings-page", item as usize),
                    item.title(),
                    item.symbol(),
                    selected,
                    show_online_dot,
                    cx,
                    move |this, _, cx| {
                        if is_server_win {
                            this.open_server_settings(cx);
                        } else {
                            this.open_settings(item);
                        }
                    },
                ));
            }
        }

        column()
            .flex_1()
            .min_h_0()
            .gap_2()
            .px_3()
            .pb_3()
            .child(crate::view::sidebar_title(
                crate::i18n::tr("用户设置"),
                icon(IconName::Settings, BLUE, 17.),
            ))
            .child(list_choice(
                "settings-back",
                crate::i18n::tr("返回工作区"),
                IconName::ArrowLeft,
                false,
                cx,
                |this, _, _| {
                    this.leave_settings();
                },
            ))
            .child(list)
    }

    pub fn settings_content(&self, cx: &Context<Self>) -> impl IntoElement {
        let page = self.settings_page;
        let contents = match page {
            SettingsPage::Input => self.input_settings(cx),
            SettingsPage::Output => self.output_settings(cx),
            SettingsPage::Notifications => self.notification_settings(cx),
            SettingsPage::Hotkeys => self.hotkey_settings(cx),
            #[cfg(windows)]
            SettingsPage::Overlay => self.overlay_settings(cx),
            SettingsPage::Appearance => self.appearance_settings(cx),
            SettingsPage::Connections => self.connection_settings(cx),
            SettingsPage::Bots => self.bot_settings(cx),
            SettingsPage::Server => self.server_settings(cx),
            SettingsPage::Identity => self.identity_settings(cx),
            SettingsPage::Diagnostics => self.diagnostics_settings(cx),
            SettingsPage::Updates => self.update_settings(cx),
        };
        column()
            .id(("settings-content", page as usize))
            .flex_1()
            .min_w_0()
            .min_h_0()
            .smooth_list(self, "settings-content", cx)
            .items_center()
            .p_5()
            .child(
                column()
                    .w_full()
                    .max_w(px(780.))
                    .min_w_0()
                    .gap_3()
                    .child(
                        row()
                            .gap_3()
                            .child(
                                row()
                                    .size(px(34.))
                                    .flex_shrink_0()
                                    .justify_center()
                                    .rounded_lg()
                                    .bg(rgb(BLUE_BG))
                                    .child(icon(page.symbol(), BLUE, 18.)),
                            )
                            .child(
                                column()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .font_weight(FontWeight::BOLD)
                                            .text_size(px(20.))
                                            .child(page.title()),
                                    )
                                    .child(secondary(page.subtitle())),
                            ),
                    )
                    .child(contents),
            )
    }

    fn input_settings(&self, cx: &Context<Self>) -> Div {
        let prefs = &self.profile.preferences;
        let mode = prefs.voice_mode;
        let mode_hint = match mode {
            VoiceMode::PushToTalk => crate::i18n::tr("按住绑定的按键开始发言，松开即停止。"),
            VoiceMode::VoiceActivation => {
                crate::i18n::tr("麦克风电平达到阈值时发言，低于阈值约 280 毫秒后停止。")
            }
            VoiceMode::Continuous => {
                crate::i18n::tr("进入可发言的频道后，麦克风会持续发送声音。可在左下角关闭麦克风。")
            }
        };
        column()
            .gap_3()
            .child(
                group(crate::i18n::tr("发言模式"))
                    .child(
                        row().gap_2().flex_wrap().children(
                            [
                                (VoiceMode::PushToTalk, crate::i18n::tr("按键说话")),
                                (VoiceMode::VoiceActivation, crate::i18n::tr("语音激活")),
                                (VoiceMode::Continuous, crate::i18n::tr("持续传输")),
                            ]
                            .into_iter()
                            .enumerate()
                            .map(|(index, (choice, label))| {
                                action(
                                    ("voice-mode", index),
                                    label,
                                    if mode == choice {
                                        Look::Soft
                                    } else {
                                        Look::Outline
                                    },
                                    cx,
                                    move |this, _, _| {
                                        #[cfg(windows)]
                                        this.clear_sharing_mode_override();
                                        this.profile.preferences.voice_mode = choice;
                                        this.apply_voice_options();
                                        this.persist();
                                    },
                                )
                            }),
                        ),
                    )
                    .child(secondary(mode_hint))
                    .children({
                        #[cfg(windows)]
                        let note = self.sharing_mode_overridden().then(|| {
                            secondary(crate::i18n::tr(
                                "应用声音共享已临时切换为持续传输，停止共享后将自动恢复原发言模式。",
                            ))
                            .text_color(rgb(BLUE))
                        });
                        #[cfg(not(windows))]
                        let note: Option<Div> = None;
                        note
                    })
                    .children((mode == VoiceMode::PushToTalk).then(|| {
                        crate::motion::enter(row().gap_3().child(keycap(key_name(self.key()))).child(
                            action(
                                "configure-ptt",
                                crate::i18n::tr("设置按键"),
                                Look::Ghost,
                                cx,
                                |this, _, _| this.open_settings(SettingsPage::Hotkeys),
                            )
                            .small(),
                        ), "ptt-options-in", crate::motion::EntranceStyle::Drop)
                    })),
            )
            .child(self.microphone_test(cx))
            .child(self.processing_settings(cx))
            .child(
                group(crate::i18n::tr("麦克风"))
                    .child(level_control(
                        crate::i18n::tr("输入增益"),
                        format!("{}%", prefs.input_gain),
                        &self.settings.gain,
                    ))
                    .child(self.devices(true, cx)),
            )
    }

    fn processing_settings(&self, cx: &Context<Self>) -> Div {
        let prefs = &self.profile.preferences;
        let toggle = |id: &'static str,
                      label: &'static str,
                      hint: &'static str,
                      checked: bool,
                      select: fn(&mut Preferences) -> &mut bool| {
            row()
                .gap_3()
                .pt_2()
                .border_t_1()
                .border_color(rgb(LINE))
                .justify_between()
                .child(
                    column()
                        .min_w_0()
                        .gap_1()
                        .child(label)
                        .child(secondary(hint)),
                )
                .child(
                    Switch::new(id)
                        .accessibility_label(label)
                        .checked(checked)
                        .on_change(cx.listener(move |this, value: &bool, _, cx| {
                            *select(&mut this.profile.preferences) = *value;
                            this.apply_voice_options();
                            this.persist();
                            cx.notify();
                        })),
                )
        };
        let hint = match prefs.noise_reduction {
            NoiseReduction::Off => crate::i18n::tr("保留环境声。下方两项可单独开启。"),
            NoiseReduction::Low => crate::i18n::tr("轻微降低底噪，适合安静的房间。"),
            NoiseReduction::Moderate => crate::i18n::tr("适合持续的风扇声、空调声。"),
            NoiseReduction::High => crate::i18n::tr("适合较吵的环境，轻声说话时可能损失细节。"),
            NoiseReduction::VeryHigh => crate::i18n::tr("尽量压低背景声，可能影响音色和轻声词尾。"),
        };
        group(crate::i18n::tr("通话降噪"))
            .child(
                row()
                    .flex_wrap()
                    .gap_2()
                    .child(crate::i18n::tr("背景降噪"))
                    .children(
                        [
                            (NoiseReduction::Off, crate::i18n::tr("关闭")),
                            (NoiseReduction::Low, crate::i18n::tr("轻度")),
                            (NoiseReduction::Moderate, crate::i18n::tr("适中")),
                            (NoiseReduction::High, crate::i18n::tr("强力")),
                            (NoiseReduction::VeryHigh, crate::i18n::tr("极强")),
                        ]
                        .into_iter()
                        .enumerate()
                        .map(|(index, (level, label))| {
                            action(
                                ("noise-level", index),
                                label,
                                if level == prefs.noise_reduction {
                                    Look::Soft
                                } else {
                                    Look::Outline
                                },
                                cx,
                                move |this, _, _| {
                                    this.profile.preferences.noise_reduction = level;
                                    this.apply_voice_options();
                                    this.persist();
                                },
                            )
                            .small()
                        }),
                    ),
            )
            .child(secondary(hint))
            .child(toggle(
                "echo-cancellation",
                crate::i18n::tr("回声消除"),
                if prefs.echo_cancellation && self.status.output_error.is_some() {
                    crate::i18n::tr("播放设备不可用。设备恢复后会自动启用回声消除。")
                } else if prefs.echo_cancellation && self.status.mic_test.active() {
                    crate::i18n::tr("实时耳返期间暂停回声消除。")
                } else if prefs.echo_cancellation
                    && self.status.echo_reference == EchoReference::System
                {
                    crate::i18n::tr("正在使用所选输出设备的系统混音，仅用于本地消回声。")
                } else if cfg!(windows)
                    && prefs.echo_cancellation
                    && self.status.echo_reference == EchoReference::Playback
                {
                    crate::i18n::tr("系统混音暂不可用，当前仅消除 PigeonChat 的回声。")
                } else if cfg!(windows) {
                    crate::i18n::tr("减少同一输出设备上通话、游戏和音乐的外放回声。")
                } else {
                    crate::i18n::tr("外放时，减少麦克风回传的通话声和提示音。")
                },
                prefs.echo_cancellation,
                |p| &mut p.echo_cancellation,
            ))
            .child(toggle(
                "keyboard-suppression",
                crate::i18n::tr("键盘声抑制"),
                crate::i18n::tr("减弱短促的敲击声，仅分析声音。"),
                prefs.keyboard_suppression,
                |p| &mut p.keyboard_suppression,
            ))
    }

    fn level_meter(&self) -> Div {
        let db = self.status.microphone_db;
        let filled = db.map_or(0, |db| i32::from(db).clamp(-60, 0) + 60);
        let threshold = i32::from(self.profile.preferences.activation_db) + 60;
        let activation = self.profile.preferences.voice_mode == VoiceMode::VoiceActivation;
        let level = |db: Option<i8>| {
            db.map_or_else(
                || "—".into(),
                |db| {
                    if db < -60 {
                        crate::i18n::tr("低于 −60 dBFS").into()
                    } else {
                        format!("{db} dBFS")
                    }
                },
            )
        };
        column()
            .gap_1()
            .child(
                row()
                    .flex_wrap()
                    .gap_1()
                    .justify_between()
                    .child(secondary(self.status.unprocessed_db.map_or_else(
                        || crate::i18n::tr("当前输入电平").to_string(),
                        |before| localized!("处理前  {}", "Before  {}", level(Some(before))),
                    )))
                    .child(secondary(if self.status.unprocessed_db.is_some() {
                        localized!("处理后  {}", "After  {}", level(db))
                    } else {
                        level(db)
                    })),
            )
            .child(row().gap(px(2.)).h(px(8.)).children((1..=30).map(|index| {
                let mark = index * 2;
                let color = if activation && threshold.div_euclid(2) == index - 1 {
                    BLUE
                } else if mark <= filled && mark > 54 {
                    0xc0883f
                } else if mark <= filled {
                    GREEN
                } else {
                    0xe2e9f1
                };
                div().flex_1().h_full().rounded_sm().bg(rgb(color))
            })))
            .children(activation.then(|| {
                crate::motion::fade_in(
                    secondary(crate::i18n::tr(
                        "蓝色刻度标出当前激活阈值，可拖动下方滑块微调",
                    )),
                    "activation-in",
                )
            }))
    }

    fn output_settings(&self, cx: &Context<Self>) -> Div {
        let volume = self.profile.preferences.output_volume;
        let test_hint = if self.status.output_error.is_some() {
            crate::i18n::tr("播放设备当前不可用，请检查系统音频设置。")
        } else if volume == 0 {
            crate::i18n::tr("当前输出音量为 0%，调高音量后可听见测试音。")
        } else if self.deafened {
            crate::i18n::tr("耳机当前已静音，测试音仍会在所选设备本地播放。")
        } else {
            crate::i18n::tr("测试音只在当前播放设备本地播放。")
        };
        column()
            .gap_4()
            .child(
                group(crate::i18n::tr("输出音量与测试"))
                    .child(level_control(
                        crate::i18n::tr("输出音量"),
                        format!("{volume}%"),
                        &self.settings.volume,
                    ))
                    .child(
                        row()
                            .gap_3()
                            .flex_wrap()
                            .child(
                                action(
                                    "playback-test",
                                    crate::i18n::tr("播放测试音"),
                                    Look::Outline,
                                    cx,
                                    |this, _, _| this.audio.test_output(),
                                )
                                .icon(IconName::Volume2)
                                .disabled(self.status.output_error.is_some() || volume == 0),
                            )
                            .child(secondary(test_hint)),
                    ),
            )
            .child(group(crate::i18n::tr("接收端自动增益")).child(
                row()
                    .gap_3()
                    .justify_between()
                    .child(secondary(crate::i18n::tr("分别平衡其他成员的声音，再应用你为每个人设置的音量。不会改变你的麦克风音量。")))
                    .child(
                        Switch::new("receive-agc")
                            .accessibility_label(crate::i18n::tr("接收端自动增益"))
                            .checked(self.profile.preferences.receive_agc)
                            .on_change(cx.listener(|this, enabled: &bool, _, cx| {
                                this.profile.preferences.receive_agc = *enabled;
                                this.apply_voice_options();
                                this.persist();
                                cx.notify();
                            })),
                    ),
            ))
            .child(group(crate::i18n::tr("播放设备")).child(self.devices(false, cx)))
    }

    fn notification_settings(&self, cx: &Context<Self>) -> Div {
        let prefs = &self.profile.preferences.notifications;
        let status_badge = if !prefs.enabled {
            badge(crate::i18n::tr("已关闭"), MUTED, CLOUD)
        } else if prefs.volume == 0 {
            badge(crate::i18n::tr("已静音"), MUTED, CLOUD)
        } else {
            badge(
                localized!("音量 {}%", "Volume {}%", prefs.volume),
                GREEN,
                GREEN_BG,
            )
        };
        let settings = card()
            .gap_3()
            .child(
                row()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(15.))
                            .child(crate::i18n::tr("播放设置")),
                    )
                    .child(status_badge),
            )
            .child(notification_switch(
                "sounds-enabled",
                crate::i18n::tr("播放事件提示音"),
                prefs.enabled,
                true,
                cx,
                |prefs| &mut prefs.enabled,
            ))
            .child(level_control(
                crate::i18n::tr("提示音音量"),
                format!("{}%", prefs.volume),
                &self.settings.notification_volume,
            ))
            .child(secondary(crate::i18n::tr(
                "提示音使用当前播放设备，并受输出音量控制。耳机静音时仍可手动试听。",
            )));

        let can_preview = prefs.volume > 0 && self.status.output_error.is_none();
        let enabled_events = Sound::ALL
            .into_iter()
            .filter(|&sound| sound != Sound::OutputTest && self.sound_enabled(sound))
            .count();
        let total_events = Sound::COUNT - 1;
        let events = card()
            .gap_1p5()
            .child(
                row()
                    .justify_between()
                    .flex_wrap()
                    .gap_2()
                    .pb_1()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(15.))
                            .child(crate::i18n::tr("事件与音效")),
                    )
                    .child(badge(
                        localized!(
                            "已启用 {enabled_events} / {total_events}",
                            "{enabled_events} / {total_events} enabled"
                        ),
                        if prefs.enabled { BLUE } else { MUTED },
                        if prefs.enabled { BLUE_BG } else { CLOUD },
                    )),
            )
            .children((!can_preview).then(|| {
                secondary(if self.status.output_error.is_some() {
                    crate::i18n::tr("播放设备不可用，暂无法试听。")
                } else {
                    crate::i18n::tr("提示音音量为 0%，调高后可点击试听。")
                })
            }))
            .child(subgroup_label(crate::i18n::tr("服务器动态"), false))
            .child(self.sound_event_row(
                Sound::ServerJoined,
                crate::i18n::tr("自己进入服务器"),
                Some(("sounds-server-joined", |prefs| &mut prefs.server_joined)),
                can_preview,
                cx,
            ))
            .child(self.sound_event_row(
                Sound::ServerLeft,
                crate::i18n::tr("自己退出服务器"),
                Some(("sounds-server-left", |prefs| &mut prefs.server_left)),
                can_preview,
                cx,
            ))
            .child(self.sound_event_row(
                Sound::PeerServerJoined,
                crate::i18n::tr("他人进入服务器"),
                Some(("sounds-peer-server-joined", |prefs| {
                    &mut prefs.peer_server_joined
                })),
                can_preview,
                cx,
            ))
            .child(self.sound_event_row(
                Sound::PeerServerLeft,
                crate::i18n::tr("他人退出服务器"),
                Some(("sounds-peer-server-left", |prefs| {
                    &mut prefs.peer_server_left
                })),
                can_preview,
                cx,
            ))
            .child(subgroup_label(crate::i18n::tr("语音频道动态"), true))
            .child(self.sound_event_row(
                Sound::ChannelJoined,
                crate::i18n::tr("自己进入语音频道"),
                Some(("sounds-channel-joined", |prefs| &mut prefs.channel_joined)),
                can_preview,
                cx,
            ))
            .child(self.sound_event_row(
                Sound::ChannelSwitched,
                crate::i18n::tr("自己切换语音频道"),
                Some(("sounds-channel-switched", |prefs| {
                    &mut prefs.channel_switched
                })),
                can_preview,
                cx,
            ))
            .child(self.sound_event_row(
                Sound::ChannelLeft,
                crate::i18n::tr("自己离开语音频道"),
                Some(("sounds-channel-left", |prefs| &mut prefs.channel_left)),
                can_preview,
                cx,
            ))
            .child(self.sound_event_row(
                Sound::PeerChannelJoined,
                crate::i18n::tr("他人进入当前语音频道"),
                Some(("sounds-peer-channel-joined", |prefs| {
                    &mut prefs.peer_channel_joined
                })),
                can_preview,
                cx,
            ))
            .child(self.sound_event_row(
                Sound::PeerChannelLeft,
                crate::i18n::tr("他人离开当前语音频道"),
                Some(("sounds-peer-channel-left", |prefs| {
                    &mut prefs.peer_channel_left
                })),
                can_preview,
                cx,
            ))
            .child(subgroup_label(crate::i18n::tr("消息与互动"), true))
            .child(self.sound_event_row(
                Sound::Poke,
                crate::i18n::tr("收到戳一戳"),
                Some(("sounds-pokes", |prefs| &mut prefs.pokes)),
                can_preview,
                cx,
            ))
            .child(self.sound_event_row(
                Sound::Direct,
                crate::i18n::tr("收到未读私聊或留言"),
                Some(("sounds-direct", |prefs| &mut prefs.direct)),
                can_preview,
                cx,
            ))
            .child(self.sound_event_row(
                Sound::Mention,
                crate::i18n::tr("频道消息提及我"),
                Some(("sounds-mentions", |prefs| &mut prefs.mentions)),
                can_preview,
                cx,
            ))
            .child(self.sound_event_row(
                Sound::ChannelMessage,
                crate::i18n::tr("文字频道新消息"),
                Some(("sounds-channel-messages", |prefs| {
                    &mut prefs.channel_messages
                })),
                can_preview,
                cx,
            ))
            .child(self.sound_event_row(
                Sound::Announcement,
                crate::i18n::tr("服务器公告更新"),
                Some(("sounds-announcements", |prefs| &mut prefs.announcements)),
                can_preview,
                cx,
            ))
            .child(subgroup_label(crate::i18n::tr("通话与语音控制"), true))
            .child(self.sound_event_row(
                Sound::VoiceRequest,
                crate::i18n::tr("收到发言申请"),
                Some(("sounds-voice_requests", |prefs| &mut prefs.voice_requests)),
                can_preview,
                cx,
            ))
            .child(self.sound_event_row(
                Sound::Whisper,
                crate::i18n::tr("收到定向喊话"),
                Some(("sounds-whispers", |prefs| &mut prefs.whispers)),
                can_preview,
                cx,
            ))
            .child(self.sound_event_row(
                Sound::MicOff,
                crate::i18n::tr("关闭麦克风"),
                Some(("sounds-mic-off", |prefs| &mut prefs.mic_off)),
                can_preview,
                cx,
            ))
            .child(self.sound_event_row(
                Sound::MicOn,
                crate::i18n::tr("开启麦克风"),
                Some(("sounds-mic-on", |prefs| &mut prefs.mic_on)),
                can_preview,
                cx,
            ))
            .child(subgroup_label(crate::i18n::tr("设备测试"), true))
            .child(self.sound_event_row(
                Sound::OutputTest,
                crate::i18n::tr("输出测试"),
                None,
                can_preview,
                cx,
            ));

        column()
            .gap_4()
            .child(
                div().flex().flex_wrap().gap_4().children(
                    [settings, self.sound_pack_card(cx)]
                        .into_iter()
                        .map(|panel| panel.flex_basis(px(334.)).flex_grow(1.).min_w_0()),
                ),
            )
            .child(events)
    }

    fn sound_event_row(
        &self,
        sound: Sound,
        label: &'static str,
        toggle: Option<NotificationToggle>,
        can_preview: bool,
        cx: &Context<Self>,
    ) -> Div {
        let prefs = &self.profile.preferences.notifications;
        let in_pack = self.sound_pack.in_pack(sound);
        let uses_pack = self.sound_uses_pack(sound);
        let fallback = self.sound_uses_default(sound);
        let mut left = row()
            .gap_2()
            .flex_wrap()
            .items_center()
            .min_w_0()
            .child(div().min_w_0().child(label));
        if in_pack {
            left = left.child(if uses_pack {
                badge(crate::i18n::tr("音效包"), GREEN, GREEN_BG)
            } else {
                badge(crate::i18n::tr("已回退默认"), MUTED, CLOUD)
            });
        }
        if toggle.is_none() {
            left = left.child(badge(crate::i18n::tr("手动播放"), MUTED, CLOUD));
        }

        let mut controls = row().gap_2().flex_wrap().items_center().ml_auto();
        if in_pack {
            controls = controls.child(
                row()
                    .gap_1p5()
                    .px_2()
                    .py_0p5()
                    .rounded_md()
                    .bg(rgb(CLOUD))
                    .items_center()
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(MUTED))
                            .child(crate::i18n::tr("回退默认")),
                    )
                    .child(
                        Switch::new(("sound-fallback", sound.index()))
                            .accessibility_label(localized!(
                                "{label} · 回退默认",
                                "{label} · Fallback to default"
                            ))
                            .checked(fallback)
                            .on_change(cx.listener(move |this, use_default: &bool, _, cx| {
                                this.set_sound_fallback(sound, *use_default);
                                cx.notify();
                            })),
                    ),
            );
        }
        controls = controls.child(
            Button::new(("preview-sound", sound.index()))
                .outline()
                .xsmall()
                .icon(IconName::Play)
                .label(crate::i18n::tr("试听"))
                .accessibility_label(localized!("试听 {label}", "Preview {label}"))
                .disabled(!can_preview)
                .on_click(cx.listener(move |this, _, _, _| {
                    this.audio
                        .preview_sound(sound, this.profile.preferences.notifications.volume);
                })),
        );
        if let Some((switch_id, select)) = toggle {
            let checked = self.sound_enabled(sound);
            controls = controls.child(
                Switch::new(switch_id)
                    .accessibility_label(label)
                    .checked(checked)
                    .disabled(!prefs.enabled)
                    .on_change(cx.listener(move |this, checked: &bool, _, cx| {
                        let prefs = &mut this.profile.preferences.notifications;
                        *select(prefs) = *checked;
                        if !prefs.enabled {
                            this.audio.stop_event_sounds();
                        }
                        this.persist();
                        cx.notify();
                    })),
            );
        }

        row()
            .gap_2()
            .flex_wrap()
            .items_center()
            .justify_between()
            .child(left)
            .child(controls)
    }

    fn devices(&self, input: bool, cx: &Context<Self>) -> Div {
        let (devices, chosen, error, prefix) = if input {
            (
                &self.status.inputs,
                &self.profile.input_device,
                &self.status.input_error,
                "input-device",
            )
        } else {
            (
                &self.status.outputs,
                &self.profile.output_device,
                &self.status.output_error,
                "output-device",
            )
        };
        let mut selection = column()
            .gap_1()
            .child(device_choice(
                (prefix, 0usize),
                crate::i18n::tr("跟随系统默认设备"),
                chosen.is_none(),
                cx,
                move |this, _, _| this.choose_device(input, None),
            ))
            .children(devices.iter().enumerate().map(|(idx, device)| {
                let id = device.id.clone();
                device_choice(
                    (prefix, idx + 1),
                    device.name.clone(),
                    chosen.as_ref() == Some(&id),
                    cx,
                    move |this, _, _| this.choose_device(input, Some(id.clone())),
                )
            }));
        if let Some(error) = error {
            selection = selection.child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(RED))
                    .child(crate::i18n::system(error)),
            );
        }
        selection
    }

    fn hotkey_settings(&self, cx: &Context<Self>) -> Div {
        use crate::i18n::tr;
        let keys = self.bindings();
        let mut voice=group(tr("语音快捷键"))
            .child(secondary(tr("点击录入后按键，可组合 Ctrl、Shift、Alt。单独使用修饰键或鼠标侧键时，可直接点选下方按键。")));
        let titles = [
            tr("按键说话"),
            tr("定向喊话"),
            tr("开关麦克风"),
            tr("开关耳机静音"),
        ];
        for (slot, title) in titles.into_iter().enumerate() {
            let active = self.recording && self.recording_slot == slot;
            let record = action(
                ("record", slot),
                if active {
                    tr("取消录入")
                } else {
                    tr("录入按键")
                },
                Look::Outline,
                cx,
                move |this, w, cx| {
                    this.recording = !active;
                    this.recording_slot = slot;
                    if !active {
                        this.record_focus.focus(w, cx);
                    }
                    this.refresh_audio();
                },
            );
            let disable = action(
                ("unbind", slot),
                tr("禁用"),
                Look::Ghost,
                cx,
                move |this, _, _| this.bind_voice(slot, 0),
            );
            voice = voice.child(
                row()
                    .gap_2()
                    .flex_wrap()
                    .child(div().flex_1().child(title))
                    .child(keycap(key_name(keys[slot])))
                    .child(record.small())
                    .child(disable.small().disabled(keys[slot] == 0)),
            );
            if active {
                let choices = [5, 6, 20, 17, 18, 16, 192, 32].into_iter().map(|key| {
                    action(
                        ("quick-key", key as usize),
                        key_name(key),
                        Look::Soft,
                        cx,
                        move |this, _, _| this.bind_voice(slot, key),
                    )
                    .small()
                });
                voice = voice.child(row().gap_1().flex_wrap().children(choices));
            }
        }
        let reset = action(
            "reset-hotkeys",
            tr("恢复默认快捷键"),
            Look::Outline,
            cx,
            |this, _, _| this.reset_hotkeys(),
        );
        column()
            .gap_4()
            .child(voice.child(row().track_focus(&self.record_focus).child(reset)))
            .child(
                group(tr("窗口快捷键"))
                    .child(shortcut(crate::i18n::tr("打开或退出设置"), "Ctrl + ,"))
                    .child(shortcut(crate::i18n::tr("本机联系人"), "Ctrl + K"))
                    .child(shortcut(crate::i18n::tr("打开文件传输"), "Ctrl + J"))
                    .child(shortcut(crate::i18n::tr("搜索文字频道记录"), "Ctrl + F"))
                    .child(shortcut(
                        crate::i18n::tr("返回工作区 / 关闭当前面板"),
                        "Esc",
                    ))
                    .child(shortcut(crate::i18n::tr("加入选中的频道"), "Enter"))
                    .child(shortcut(crate::i18n::tr("发送当前消息"), "Enter")),
            )
    }

    #[cfg(windows)]
    fn overlay_settings(&self, cx: &Context<Self>) -> Div {
        use crate::overlay::options::Detection;
        use pigeon_client::OverlayPreferences;
        let options = &self.overlay.options;
        let prefs = self.profile.preferences.overlay;
        let toggle = |id: &'static str,
                      label: &'static str,
                      hint: &'static str,
                      enabled: bool,
                      field: fn(&mut OverlayPreferences) -> &mut bool| {
            let mut current = prefs;
            row()
                .justify_between()
                .gap_3()
                .child(
                    column()
                        .min_w_0()
                        .gap_1()
                        .child(label)
                        .child(secondary(hint)),
                )
                .child(
                    Switch::new(id)
                        .accessibility_label(label)
                        .checked(*field(&mut current))
                        .disabled(!enabled)
                        .on_change(cx.listener(move |this, checked: &bool, _, cx| {
                            *field(&mut this.profile.preferences.overlay) = *checked;
                            if id == "overlay-performance" {
                                this.save_overlay_options();
                            }
                            this.overlay
                                .settings_changed(this.profile.preferences.overlay);
                            this.persist();
                            cx.notify();
                        })),
                )
        };
        column()
            .gap_4()
            .child(
                group(crate::i18n::tr("游戏识别与外观"))
                    .child(toggle(
                        "overlay-enabled",
                        crate::i18n::tr("启用游戏内覆盖"),
                        crate::i18n::tr(
                            "跟随前台游戏，鼠标可穿透。语音和消息需要连接服务器。",
                        ),
                        true,
                        |p| &mut p.enabled,
                    ))
                    .child(level_control(
                        crate::i18n::tr("背景透明度"),
                        format!("{}%", prefs.background_transparency),
                        &self.settings.transparency,
                    ).id("overlay-transparency"))
                    .child(level_control(crate::i18n::tr("覆盖大小"), format!("{}%", options.scale), &self.settings.overlay_size).id("overlay-size"))
                    .child(row().gap_2().flex_wrap().children([
                        (Detection::Automatic, crate::i18n::tr("自动识别")),
                        (Detection::Fullscreen, crate::i18n::tr("仅全屏")),
                        (Detection::Registered, crate::i18n::tr("仅指定程序")),
                    ].into_iter().enumerate().map(|(i, (mode, label))| {
                        action(("overlay-detection", i), label, if options.detection == mode { Look::Soft } else { Look::Outline }, cx, move |this, _, _| {
                            this.overlay.options.detection = mode;
                            this.save_overlay_options();
                        }).small()
                    })))
                    .child(secondary(match options.detection {
                        Detection::Automatic => crate::i18n::tr("识别全屏应用和常见窗口化游戏。漏识别时可添加游戏主程序。"),
                        Detection::Fullscreen => crate::i18n::tr("仅跟随铺满显示器的前台应用，包括视频和浏览器。"),
                        Detection::Registered => crate::i18n::tr("只在下方程序位于前台时显示，包括窗口和全屏模式。"),
                    }))
                    .when(options.detection != Detection::Fullscreen, |group| group
                        .child(row().gap_2().child(action("overlay-add-game", crate::i18n::tr("添加游戏程序"), Look::Outline, cx, |this, _, cx| this.add_overlay_game(cx)).small()))
                        .children(options.games.iter().enumerate().map(|(index, path)| {
                            row().gap_2().child(div().flex_1().min_w_0().truncate().child(path.to_string_lossy().into_owned()))
                            .child(action(("overlay-remove", index), crate::i18n::tr("移除"), Look::Outline, cx, move |this, _, _| {
                                if index < this.overlay.options.games.len() {
                                    this.overlay.options.games.remove(index);
                                    this.save_overlay_options();
                                }
                            }).small())
                        })))
                    .child(
                        row()
                            .gap_3()
                            .flex_wrap()
                            .pt_3()
                            .border_t_1()
                            .border_color(rgb(LINE))
                            .child(
                                action(
                                    "overlay-preview",
                                    crate::i18n::tr("预览 5 秒"),
                                    Look::Outline,
                                    cx,
                                    |this, _, _| this.overlay.preview(),
                                )
                                .disabled(
                                    !prefs.voice && !prefs.messages && !options.extra.enabled(prefs),
                                ),
                            )
                            .child(secondary(crate::i18n::tr(
                                "预览使用示例数据。小窗口会自动缩小覆盖层。",
                            ))),
                    ),
            )
            .child(
                group(crate::i18n::tr("性能监视"))
                    .child(toggle(
                        "overlay-performance",
                        crate::i18n::tr("显示性能面板"),
                        crate::i18n::tr("可离线使用。缺少帧数据时保留图表和数值位置。"),
                        prefs.enabled,
                        |p| &mut p.performance,
                    ))
                    .children(prefs.performance.then(|| self.monitor_settings(cx)))
                    .children(prefs.performance.then(|| {
                        row().gap_2().flex_wrap()
                            .child(action("overlay-check", if self.overlay.checking_sensors {
                                crate::i18n::tr("正在读取…")
                            } else {crate::i18n::tr("检测本机传感器")}, Look::Outline, cx,
                                |this, _, cx| this.check_overlay_sensors(cx))
                                .small().disabled(self.overlay.checking_sensors))
                            .children(self.overlay.readings.clone().map(secondary))
                    }))
                    .children(prefs.performance.then(|| {
                        if crate::overlay::permissions::elevated() {
                            secondary(crate::i18n::tr("当前以管理员身份运行。")).into_any_element()
                        } else {
                            column().gap_2().child(secondary(crate::i18n::tr("当前使用普通权限。若帧率提示无权限或无法读取部分传感器，可按需申请管理员权限。")))
                                .child(row().child(action("overlay-elevate", crate::i18n::tr("以管理员身份重启"), Look::Outline, cx, |this, w, cx| this.confirm_overlay_restart(w, cx)).small())).into_any_element()
                        }
                    })),
            )
            .child(
                group(crate::i18n::tr("语音与消息"))
                    .child(toggle(
                        "overlay-voice",
                        crate::i18n::tr("左侧中上方 · 语音状态"),
                        crate::i18n::tr("显示通话频道、麦克风状态和正在发言或喊话的成员。"),
                        prefs.enabled,
                        |p| &mut p.voice,
                    ))
                    .child(toggle(
                        "overlay-hide-idle",
                        crate::i18n::tr("无人发言时自动收起"),
                        crate::i18n::tr("有人说话时淡入，安静片刻后淡出。关闭后语音栏常驻。"),
                        prefs.enabled && prefs.voice,
                        |p| &mut p.auto_hide_voice,
                    ))
                    .child(toggle(
                        "overlay-messages",
                        crate::i18n::tr("右下角 · 新消息"),
                        crate::i18n::tr(
                            "显示当前语音频道的文字消息与频道通知，保留 6 秒，最多 3 条。",
                        ),
                        prefs.enabled,
                        |p| &mut p.messages,
                    ))
                    .child(toggle(
                        "overlay-text",
                        crate::i18n::tr("显示消息正文"),
                        crate::i18n::tr("关闭后只显示来源和发件人。直播或共享屏幕时建议关闭。"),
                        prefs.enabled && prefs.messages,
                        |p| &mut p.show_text,
                    )),
            )
            .child(secondary(crate::i18n::tr(
                "建议使用无边框全屏。独占全屏游戏可能无法显示覆盖层。",
            )))
    }

    #[cfg(windows)]
    fn monitor_settings(&self, cx: &Context<Self>) -> Div {
        use gpui_kit::component::checkbox::Checkbox;
        use pigeon_client::{OverlayMetrics, OverlayPosition::*};
        let prefs = self.profile.preferences.overlay;
        let item =
            |id: &'static str, label: &'static str, field: fn(&mut OverlayMetrics) -> &mut bool| {
                let mut current = prefs.metrics;
                div().w(px(116.)).child(
                    Checkbox::new(id)
                        .checked(*field(&mut current))
                        .label(label)
                        .disabled(!prefs.enabled)
                        .on_change(cx.listener(move |this, checked: &bool, _, cx| {
                            *field(&mut this.profile.preferences.overlay.metrics) = *checked;
                            this.overlay
                                .settings_changed(this.profile.preferences.overlay);
                            this.persist();
                            cx.notify();
                        })),
                )
            };
        let extra =
            |id: &'static str,
             label: &'static str,
             field: fn(&mut crate::overlay::options::Extra) -> &mut bool| {
                let mut current = self.overlay.options.extra;
                div().w(px(130.)).child(
                    Checkbox::new(id)
                        .checked(*field(&mut current))
                        .label(label)
                        .disabled(!prefs.enabled)
                        .on_change(cx.listener(move |this, checked: &bool, _, cx| {
                            *field(&mut this.overlay.options.extra) = *checked;
                            this.overlay
                                .settings_changed(this.profile.preferences.overlay);
                            this.save_overlay_options();
                            cx.notify();
                        })),
                )
            };
        let options = || row().flex_wrap().gap_2();
        column()
            .gap_3()
            .pt_3()
            .border_t_1()
            .border_color(rgb(LINE))
            .child(
                options().child(crate::i18n::tr("显示位置")).children(
                    [
                        (TopLeft, crate::i18n::tr("左上角")),
                        (TopRight, crate::i18n::tr("右上角")),
                        (BottomLeft, crate::i18n::tr("左下角")),
                        (BottomRight, crate::i18n::tr("右下角")),
                    ]
                    .into_iter()
                    .enumerate()
                    .map(|(index, (position, label))| {
                        action(
                            ("overlay-position", index),
                            label,
                            if prefs.position == position {
                                Look::Soft
                            } else {
                                Look::Outline
                            },
                            cx,
                            move |this, _, _| {
                                this.profile.preferences.overlay.position = position;
                                this.overlay
                                    .settings_changed(this.profile.preferences.overlay);
                                this.persist();
                            },
                        )
                        .small()
                        .disabled(!prefs.enabled)
                    }),
                ),
            )
            .children(
                (prefs.position == BottomRight && prefs.messages)
                    .then(|| secondary(crate::i18n::tr("新消息会显示在性能面板上方。"))),
            )
            .child(secondary(crate::i18n::tr("帧率与帧时间")))
            .child(
                options()
                    .child(item("overlay-fps", crate::i18n::tr("提交 FPS"), |m| {
                        &mut m.fps
                    }))
                    .child(item("overlay-time", crate::i18n::tr("帧时间"), |m| {
                        &mut m.frame_time
                    }))
                    .child(item(
                        "overlay-graph",
                        crate::i18n::tr("帧时间图"),
                        |m| &mut m.graph,
                    ))
                    .child(item(
                        "overlay-average",
                        crate::i18n::tr("平均 FPS"),
                        |m| &mut m.average,
                    ))
                    .child(item("overlay-low1", "1% Low", |m| &mut m.low_1))
                    .child(item("overlay-low01", "0.1% Low", |m| &mut m.low_01)),
            )
            .child(secondary(crate::i18n::tr("系统与通话")))
            .child(
                options()
                    .child(item("overlay-cpu", "CPU", |m| &mut m.cpu))
                    .child(item("overlay-gpu", "GPU", |m| &mut m.gpu))
                    .child(item("overlay-ram", crate::i18n::tr("内存"), |m| {
                        &mut m.ram
                    }))
                    .child(item("overlay-vram", crate::i18n::tr("显存"), |m| {
                        &mut m.vram
                    }))
                    .child(item(
                        "overlay-latency",
                        crate::i18n::tr("通话延迟"),
                        |m| &mut m.latency,
                    ))
                    .child(item("overlay-loss", crate::i18n::tr("通话丢包"), |m| {
                        &mut m.loss
                    })),
            )
            .child(secondary(crate::i18n::tr("温度、频率与功耗")))
            .child(options()
                .child(extra("overlay-cpu-temp", crate::i18n::tr("CPU 温度"), |m| &mut m.cpu_temp))
                .child(extra("overlay-gpu-temp", crate::i18n::tr("GPU 温度"), |m| &mut m.gpu_temp))
                .child(extra("overlay-cpu-frequency", crate::i18n::tr("CPU 频率"), |m| &mut m.cpu_frequency))
                .child(extra("overlay-gpu-frequency", crate::i18n::tr("GPU 频率"), |m| &mut m.gpu_frequency))
                .child(extra("overlay-cpu-power", crate::i18n::tr("CPU 功耗"), |m| &mut m.cpu_power))
                .child(extra("overlay-gpu-power", crate::i18n::tr("GPU 功耗"), |m| &mut m.gpu_power))
                .child(extra("overlay-vram-frequency", crate::i18n::tr("显存频率"), |m| &mut m.vram_frequency))
                .child(extra("overlay-gpu-fan", crate::i18n::tr("GPU 风扇"), |m| &mut m.gpu_fan))
            )
            .child(secondary(crate::i18n::tr("前台游戏进程")))
            .child(options()
                .child(extra("overlay-game-cpu", crate::i18n::tr("游戏 CPU"), |m| &mut m.game_cpu))
                .child(extra("overlay-game-gpu", crate::i18n::tr("游戏 GPU"), |m| &mut m.game_gpu))
                .child(extra("overlay-game-ram", crate::i18n::tr("游戏内存"), |m| &mut m.game_ram))
                .child(extra("overlay-game-vram", crate::i18n::tr("游戏显存"), |m| &mut m.game_vram))
            )
            .child(secondary(crate::i18n::tr("CPU 温度与功耗支持 HWiNFO 共享内存、LibreHardwareMonitor 和 OpenHardwareMonitor。部分华硕电脑还支持直接读取 CPU 温度。缺少读数时显示 —。")))
            .children(
                (!self.overlay.options.extra.enabled(prefs))
                    .then(|| secondary(crate::i18n::tr("未选择指标，性能面板已隐藏。"))),
            )
            .children(prefs.metrics.frames().then(|| {
                secondary(crate::i18n::tr(
                    "DirectX 帧率需要 Windows 性能日志权限。取消所有帧率与帧时间项可停止跟踪。",
                ))
            }))
    }

    fn appearance_settings(&self, cx: &Context<Self>) -> Div {
        let prefs = &self.profile.preferences;
        let default_width = Preferences::default().sidebar_width;
        let default_window = pigeon_client::WindowState::default();
        let window_label = if prefs.window.maximized {
            localized!(
                "窗口大小 · {} × {}（最大化）",
                "Window size · {} × {} (Maximized)",
                prefs.window.width,
                prefs.window.height
            )
        } else {
            localized!(
                "窗口大小 · {} × {}",
                "Window size · {} × {}",
                prefs.window.width,
                prefs.window.height
            )
        };
        let window_is_default = prefs.window == default_window && prefs.subwindow_sizes.is_empty();
        use crate::i18n::tr;
        use pigeon_client::Appearance;
        let modes = [
            (Appearance::System, tr("跟随系统")),
            (Appearance::Light, tr("浅色")),
            (Appearance::Dark, tr("深色")),
        ];
        let themes = modes.into_iter().enumerate().map(|(idx, (mode, label))| {
            action(
                ("theme", idx),
                label,
                if prefs.appearance == mode {
                    Look::Soft
                } else {
                    Look::Outline
                },
                cx,
                move |this, window, cx| {
                    this.profile.preferences.appearance = mode;
                    this.persist();
                    this.refresh_appearance(window, cx);
                },
            )
        });
        let startup = cfg!(windows).then(|| {
            let selected = if !prefs.startup {
                0
            } else if prefs.start_hidden {
                2
            } else {
                1
            };
            let choices = [tr("关闭"), tr("显示窗口"), tr("静默到托盘")]
                .into_iter()
                .enumerate()
                .map(|(idx, label)| {
                    action(
                        ("startup", idx),
                        label,
                        if selected == idx {
                            Look::Soft
                        } else {
                            Look::Outline
                        },
                        cx,
                        move |this, _, _| {
                            if crate::appearance::startup(idx != 0, idx == 2).is_ok() {
                                this.profile.preferences.startup = idx != 0;
                                this.profile.preferences.start_hidden = idx == 2;
                                this.persist();
                            } else {
                                this.inform(tr("无法更新当前用户的自启动设置").into());
                            }
                        },
                    )
                });
            row()
                .gap_2()
                .flex_wrap()
                .child(tr("开机自启动"))
                .children(choices)
        });
        group(tr("窗口布局")).child(row().gap_2().flex_wrap().child(tr("主题")).children(themes))
            .child(self.accent_settings(cx))
            .children(startup)
        .child(row().gap_2().flex_wrap().child("Language / 语言").children([
                (pigeon_client::Language::System,crate::i18n::tr("跟随系统")),
                (pigeon_client::Language::English,"English"),
                (pigeon_client::Language::SimplifiedChinese,"简体中文"),
            ].into_iter().enumerate().map(|(i,(language,label))|{
                action(("language",i),label,if prefs.language==language {Look::Soft}else{Look::Outline},cx,move|this,w,cx|{
                    this.profile.preferences.language=language;
                    crate::i18n::apply(language);
                    this.tray.set_english(crate::i18n::english());
                    this.relabel_inputs(w,cx);
                    this.persist();
                }).small()
            })))
            .child(
                row()
                    .justify_between()
                    .gap_3()
                    .child(
                        column()
                            .min_w_0()
                            .gap_1()
                            .child(crate::i18n::tr("紧凑显示"))
                            .child(secondary(crate::i18n::tr("缩小频道树行距、个人区和消息间距。"))),
                    )
                    .child(
                        Switch::new("compact-layout")
                            .accessibility_label(crate::i18n::tr("紧凑显示"))
                            .checked(prefs.compact)
                            .on_change(cx.listener(|this, checked: &bool, _, cx| {
                                this.profile.preferences.compact = *checked;
                                this.persist();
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
                            .child(crate::i18n::tr("界面过渡与交互动效"))
                            .child(secondary(
                                crate::i18n::tr("平滑滚动消息和列表，切换页面、收发消息和操作语音控件时显示动效。关闭后立即切换。"),
                            )),
                    )
                    .child(
                        Switch::new("page-animations")
                            .accessibility_label(crate::i18n::tr("界面过渡与交互动效"))
                            .checked(prefs.page_animations)
                            .on_change(cx.listener(|this, checked: &bool, _, cx| {
                                this.profile.preferences.page_animations = *checked;
                                cx.set_reduce_motion(!*checked);
                                this.persist();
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
                            .child(crate::i18n::tr("关闭窗口时最小化到系统托盘"))
                            .child(secondary(crate::i18n::tr(
                                "开启后点击关闭按钮将最小化到系统托盘并保持后台运行，右键托盘图标选择「退出」才会彻底关闭。",
                            ))),
                    )
                    .child(
                        Switch::new("close-to-tray")
                            .accessibility_label(crate::i18n::tr("关闭窗口时最小化到系统托盘"))
                            .checked(prefs.close_to_tray)
                            .on_change(cx.listener(|this, checked: &bool, _, cx| {
                                this.profile.preferences.close_to_tray = *checked;
                                this.persist();
                                cx.notify();
                            })),
                    ),
            )
            .child(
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
                            .gap_1()
                            .child(localized!("频道栏宽度 · {} px","Channel width · {} px", prefs.sidebar_width))
                            .child(secondary(localized!("默认 {default_width} px，可在主窗口拖动频道栏右侧分隔线调整。","Default {default_width} px. Drag the sidebar divider to resize."
                            ))),
                    )
                    .child(
                        action(
                            "reset-sidebar",
                            crate::i18n::tr("恢复默认宽度"),
                            Look::Outline,
                            cx,
                            move |this, w, cx| {
                                this.profile.preferences.sidebar_width = default_width;
                                this.sidebar.update(cx, |state, cx| {
                                    state.resize_panel(0, px(f32::from(default_width)), w, cx)
                                });
                                this.persist();
                            },
                        )
                        .disabled(prefs.sidebar_width == default_width),
                    ),
            )
            .child(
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
                            .gap_1()
                            .child(window_label)
                            .child(secondary(localized!(
                                "默认 {} × {}，关闭或调整主窗口与子窗口后自动记忆尺寸。",
                                "Default {} × {}. Main and sub-window sizes are saved automatically.",
                                default_window.width,
                                default_window.height
                            ))),
                    )
                    .child(
                        action(
                            "reset-window-size",
                            crate::i18n::tr("恢复默认大小"),
                            Look::Outline,
                            cx,
                            |this, w, _| {
                                this.reset_window_sizes(w);
                            },
                        )
                        .disabled(window_is_default),
                    ),
            )
            .child(self.cache_settings(cx))
    }

    fn cache_settings(&self, cx: &Context<Self>) -> Div {
        let limit = self.profile.preferences.cache_mib;
        let used = crate::files::size(self.cache.used);
        let status = if self.cache.failed {
            crate::i18n::tr("本地缓存不可用，已改为从服务器加载").to_owned()
        } else if limit == 0 {
            crate::i18n::tr("缓存已关闭").to_owned()
        } else {
            localized!(
                "已使用 {used} · 上限 {limit} MiB",
                "{used} used · {limit} MiB limit"
            )
        };
        column()
            .gap_2()
            .pt_3()
            .border_t_1()
            .border_color(rgb(LINE))
            .child(
                row()
                    .justify_between()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(crate::i18n::tr("本地聊天缓存")),
                    )
                    .child(secondary(status)),
            )
            .child(secondary(crate::i18n::tr(
                "本机未加密缓存文字和语音频道消息、进出记录及已加载媒体，不含普通私聊。默认 2 GiB，空间不足时清理最旧内容。",
            )))
            .child(secondary(crate::i18n::tr(
                "大小可设为 64–32768 MiB。填 0 关闭并清空缓存，另存的文件不受影响。",
            )))
            .child(
                row()
                    .gap_2()
                    .flex_wrap()
                    .child(div().w(px(110.)).child(
                        Input::new(&self.fields.cache_size).aria_label(crate::i18n::tr("缓存大小")),
                    ))
                    .child(secondary("MiB"))
                    .child(
                        action(
                            "cache-apply",
                            crate::i18n::tr("应用"),
                            Look::Primary,
                            cx,
                            |this, _, cx| {
                                let value = this
                                    .fields
                                    .cache_size
                                    .read(cx)
                                    .value()
                                    .trim()
                                    .parse::<u32>();
                                match value {
                                    Ok(limit) if limit == 0 || (64..=32768).contains(&limit) => {
                                        this.cache_limit(limit, false);
                                        this.confirm = None;
                                    }
                                    _ => this.form_error(
                                        crate::i18n::tr("缓存大小须为 64–32768 MiB，或填 0 关闭")
                                            .into(),
                                    ),
                                }
                            },
                        )
                        .small(),
                    )
                    .child(
                        action(
                            "cache-default",
                            crate::i18n::tr("恢复默认"),
                            Look::Outline,
                            cx,
                            |this, w, cx| {
                                set(&this.fields.cache_size, "2048", w, cx);
                                this.cache_limit(2048, false);
                                this.confirm = None;
                            },
                        )
                        .small(),
                    )
                    .child(
                        action(
                            "cache-clear",
                            if self.confirm.as_deref() == Some("cache-clear") {
                                crate::i18n::tr("确认清空缓存")
                            } else {
                                crate::i18n::tr("清空缓存")
                            },
                            Look::Ghost,
                            cx,
                            |this, _, _| {
                                if this.confirm.as_deref() == Some("cache-clear") {
                                    this.cache_limit(this.profile.preferences.cache_mib, true);
                                    this.confirm = None;
                                } else {
                                    this.confirm = Some("cache-clear".into());
                                }
                            },
                        )
                        .small(),
                    ),
            )
    }
    fn identity_settings(&self, cx: &Context<Self>) -> Div {
        let linked = self.has_link();
        let import_mode = self.settings.identity_import;
        let confirming_import = self.confirm.as_deref() == Some("import");
        let backup_card = group(crate::i18n::tr("加密备份"))
            .child(
                row()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        action(
                            "identity-mode-export",
                            crate::i18n::tr("导出"),
                            if !import_mode {
                                Look::Soft
                            } else {
                                Look::Outline
                            },
                            cx,
                            |this, w, cx| {this.clear_backup_secrets(w,cx);this.settings.identity_import = false;
                                this.confirm = None;
                            },
                        )
                        .small(),
                    )
                    .child(
                        action(
                            "identity-mode-import",
                            crate::i18n::tr("导入"),
                            if import_mode {
                                Look::Soft
                            } else {
                                Look::Outline
                            },
                            cx,
                            |this, w, cx| {this.clear_backup_secrets(w,cx);this.settings.identity_import = true;
                                this.confirm = None;
                            },
                        )
                        .small(),
                    ),
            )
            .children((import_mode && linked).then(|| {
                info_box(
                    crate::i18n::tr("导入前请先断开连接"),
                    Some(crate::i18n::tr("替换本机身份会影响服务器角色识别，请先断开当前服务器连接。").into()),
                    false,
                )
            }))
            .child(
                row()
                    .gap_2()
                    .items_end()
                    .flex_wrap()
                    .child(div().flex_1().min_w(px(200.)).child(field_view(
                        if import_mode { crate::i18n::tr("备份文件路径") } else { crate::i18n::tr("导出保存位置") },
                        Input::new(&self.fields.backup)
                            .disabled(self.backup_busy || (import_mode && linked)),
                    )))
                    .child(if import_mode {
                        action(
                            "pick-import",
                            crate::i18n::tr("选择备份文件"),
                            Look::Outline,
                            cx,
                            |this, w, cx| this.choose_backup_path(true, w, cx),
                        )
                        .disabled(linked || self.backup_busy)
                    } else {
                        action(
                            "pick-export",
                            crate::i18n::tr("选择保存位置"),
                            Look::Outline,
                            cx,
                            |this, w, cx| this.choose_backup_path(false, w, cx),
                        )
                        .disabled(self.backup_busy)
                    }),
            )
            .child(
                column()
                    .gap_1()
                    .child(field_view(
                        if import_mode { crate::i18n::tr("备份口令") } else { crate::i18n::tr("设置备份口令") },
                        Input::new(&self.fields.password).mask_toggle()
                            .disabled(self.backup_busy || (import_mode && linked)),
                    ))
                    .children((!import_mode).then(||field_view(crate::i18n::tr("确认备份口令"),Input::new(&self.fields.confirm_password).mask_toggle().disabled(self.backup_busy))))
                .children(self.backup_error.clone().map(crate::view::form_error))
                .child(secondary(if import_mode {
                        crate::i18n::tr("填写导出该 .pcid 备份时使用的原口令。导入后将覆盖当前设备身份，建议先导出原身份。")
                    } else {
                        crate::i18n::tr("口令至少 12 个字符，用于加密 .pcid 备份文件。请妥善保管，遗忘后无法恢复。")
                    })),
            )
            .child(if import_mode {
                row()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        action(
                            "import-id",
                            if confirming_import {
                                crate::i18n::tr("确认替换身份")
                            } else {
                                crate::i18n::tr("导入身份")
                            },
                            if confirming_import {
                                Look::Danger
                            } else {
                                Look::Primary
                            },
                            cx,
                            |this, w, cx| this.backup(true, w, cx),
                        )
                        .disabled(linked || self.backup_busy),
                    )
                    .children(confirming_import.then(|| {
                        action("cancel-import-id", crate::i18n::tr("取消"), Look::Outline, cx, |this, _, _| {
                            this.confirm = None;
                            this.notice = None;
                        })
                    }))
            } else {
                row().gap_2().flex_wrap().child(
                    action(
                        "export-id",
                        crate::i18n::tr("导出加密备份"),
                        Look::Primary,
                        cx,
                        |this, w, cx| this.backup(false, w, cx),
                    )
                    .disabled(self.backup_busy),
                )
            });

        column()
            .gap_4()
            .child(
                group(crate::i18n::tr("设备身份"))
                    .child(secondary(crate::i18n::tr(
                        "服务器通过身份指纹识别你的角色与权限。换电脑时可用加密备份完整迁移。",
                    )))
                    .child(fingerprint(
                        crate::i18n::tr("身份指纹"),
                        &self.identity.fingerprint(),
                        cx,
                    )),
            )
            .child(backup_card)
    }

    fn choose_backup_path(&mut self, import: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.confirm = None;
        let source = import.then(|| {
            cx.prompt_for_paths(PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: Some(crate::i18n::tr("选择 PigeonChat 身份备份").into()),
            })
        });
        let destination = (!import).then(|| {
            let directory =
                std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
            cx.prompt_for_new_path(&directory, Some("PigeonChat-identity.pcid"))
        });
        cx.spawn_in(window, async move |weak, cx| {
            let result: anyhow::Result<_> = async {
                if let Some(source) = source {
                    Ok(source.await??.and_then(|paths| paths.into_iter().next()))
                } else if let Some(destination) = destination {
                    destination.await?
                } else {
                    Ok(None)
                }
            }
            .await;
            let _ = weak.update_in(cx, |this, w, cx| {
                match result {
                    Ok(Some(path)) => set(&this.fields.backup, &path.to_string_lossy(), w, cx),
                    Ok(None) => {}
                    Err(error) => this.inform(localized!(
                        "无法选择文件：{error}",
                        "Cannot select file · {error}"
                    )),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn diagnostics_settings(&self, cx: &Context<Self>) -> Div {
        let net = self.network;
        let status = &self.status;
        let rtt = net.map_or_else(|| "—".into(), |stats| format!("{} ms", stats.rtt_ms));
        let loss = net.filter(|stats| stats.sent_packets > 0).map_or_else(
            || "—".into(),
            |stats| {
                format!(
                    "{:.1}%",
                    stats.lost_packets as f64 * 100.0 / stats.sent_packets as f64
                )
            },
        );
        let datagrams = net.map_or_else(
            || "—".into(),
            |stats| format!("{} / {}", stats.voice_sent, stats.voice_received),
        );
        let queue = localized!("{} 帧", "{} frames", status.jitter_frames);
        let bitrate = status
            .encoder_kbps
            .map_or_else(|| "—".into(), |rate| format!("{rate} kbps"));
        let summary = localized!(
            "PigeonChat 通话诊断\n往返延迟 {rtt}\nQUIC 出站丢包估计 {loss}\n语音数据报发送/接收 {datagrams}\n编码目标码率 {bitrate}\n抖动缓冲当前最大深度 {queue}\n丢帧补偿 {}\n播放欠载 {}",
            "PigeonChat call diagnostics\nRound trip {rtt}\nEstimated QUIC outgoing loss {loss}\nVoice sent/received {datagrams}\nEncoder target {bitrate}\nMax jitter buffer {queue}\nConcealed frames {}\nUnderruns {}",
            status.concealed_frames,
            status.output_underruns
        );
        let conn_badge = match &self.snapshot {
            Some(_) => badge(crate::i18n::tr("已连接"), GREEN, GREEN_BG),
            None if self.has_link() => badge(crate::i18n::tr("正在连接"), BLUE, BLUE_BG),
            None => badge(crate::i18n::tr("未连接"), MUTED, CLOUD),
        };
        let conn_detail = self
            .snapshot
            .as_ref()
            .map(|state| format!("{} · {}", state.server, self.profile.address));
        let input_device_name = self
            .profile
            .input_device
            .as_ref()
            .and_then(|id| status.inputs.iter().find(|d| &d.id == id))
            .map_or(crate::i18n::tr("跟随系统默认"), |d| d.name.as_str());
        let output_device_name = self
            .profile
            .output_device
            .as_ref()
            .and_then(|id| status.outputs.iter().find(|d| &d.id == id))
            .map_or(crate::i18n::tr("跟随系统默认"), |d| d.name.as_str());

        column()
            .gap_4()
            .child(
                card()
                    .gap_3()
                    .child(
                        row()
                            .justify_between()
                            .gap_2()
                            .flex_wrap()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(px(15.))
                                    .child(crate::i18n::tr("当前连接")),
                            )
                            .child(conn_badge),
                    )
                    .children(conn_detail.map(|detail| secondary(detail).truncate()))
                    .child(
                        row()
                            .gap_2()
                            .flex_wrap()
                            .child(metric(crate::i18n::tr("往返延迟"), rtt))
                            .child(metric(crate::i18n::tr("QUIC 出站丢包估计"), loss))
                            .child(metric(
                                crate::i18n::tr("语音数据报 · 发送 / 接收"),
                                datagrams,
                            )),
                    ),
            )
            .child(
                group(crate::i18n::tr("本地音频"))
                    .child(
                        row()
                            .gap_2()
                            .flex_wrap()
                            .child(metric(crate::i18n::tr("编码目标码率"), bitrate))
                            .child(metric(crate::i18n::tr("单个说话者最大排队深度"), queue))
                            .child(metric(
                                crate::i18n::tr("丢帧补偿"),
                                status.concealed_frames.to_string(),
                            ))
                            .child(metric(
                                crate::i18n::tr("播放欠载"),
                                status.output_underruns.to_string(),
                            )),
                    )
                    .child(secondary(localized!(
                        "输入设备 · {input_device_name}　|　播放设备 · {output_device_name}",
                        "Input · {input_device_name}  /  Output · {output_device_name}"
                    )))
                    .children(status.input_error.as_ref().map(|error| {
                        secondary(localized!("输入异常 · {error}", "Input error · {error}"))
                            .text_color(rgb(RED))
                    }))
                    .children(status.output_error.as_ref().map(|error| {
                        secondary(localized!("输出异常 · {error}", "Output error · {error}"))
                            .text_color(rgb(RED))
                    })),
            )
            .child(
                row().child(
                    action(
                        "copy-diagnostics",
                        crate::i18n::tr("复制诊断摘要"),
                        Look::Outline,
                        cx,
                        move |this, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(summary.clone()));
                            this.inform(crate::i18n::tr("诊断摘要已复制").into());
                        },
                    )
                    .icon(IconName::Copy),
                ),
            )
    }
}

fn nav_section(title: &'static str, spaced: bool) -> Div {
    div()
        .when(spaced, |el| el.pt_2p5())
        .pb_0p5()
        .px_2()
        .text_size(px(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(DIM))
        .child(title)
}

fn subgroup_label(title: &'static str, bordered: bool) -> Div {
    div()
        .when(bordered, |el| {
            el.pt_2p5().border_t_1().border_color(rgb(LINE))
        })
        .text_size(px(12.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(MUTED))
        .child(title)
}

fn notification_switch(
    id: &'static str,
    label: &'static str,
    checked: bool,
    enabled: bool,
    cx: &Context<Workspace>,
    select: fn(&mut NotificationPreferences) -> &mut bool,
) -> Div {
    row()
        .gap_3()
        .justify_between()
        .child(div().min_w_0().child(label))
        .child(
            Switch::new(id)
                .accessibility_label(label)
                .checked(checked)
                .disabled(!enabled)
                .on_change(cx.listener(move |this, checked: &bool, _, cx| {
                    let prefs = &mut this.profile.preferences.notifications;
                    *select(prefs) = *checked;
                    if !prefs.enabled {
                        this.audio.stop_event_sounds();
                    }
                    this.persist();
                    cx.notify();
                })),
        )
}

fn device_choice(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    cx: &Context<Workspace>,
    handler: impl Fn(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
) -> impl IntoElement {
    list_choice(
        id,
        label,
        if selected {
            IconName::CircleCheck
        } else {
            IconName::Circle
        },
        selected,
        cx,
        handler,
    )
    .small()
}

fn nav_choice(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    symbol: IconName,
    selected: bool,
    online_dot: bool,
    cx: &Context<Workspace>,
    handler: impl Fn(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
) -> Button {
    let label = label.into();
    let button = Button::new(id)
        .w_full()
        .accessibility_label(label.clone())
        .child(
            row()
                .flex_1()
                .min_w_0()
                .gap_2()
                .child(if selected {
                    crate::motion::enter(
                        div().child(icon(symbol, BLUE, 15.)),
                        "settings-picked",
                        crate::motion::EntranceStyle::Accent,
                    )
                    .into_any_element()
                } else {
                    div().child(icon(symbol, DIM, 15.)).into_any_element()
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(rgb(if selected { BLUE } else { INK }))
                        .child(label),
                )
                .children(online_dot.then(|| {
                    div()
                        .size(px(7.))
                        .rounded_full()
                        .flex_shrink_0()
                        .bg(rgb(GREEN))
                })),
        )
        .on_click(cx.listener(move |this, _, window, cx| {
            handler(this, window, cx);
            cx.notify();
        }));
    if selected {
        button.secondary()
    } else {
        button.ghost()
    }
}

pub(crate) fn list_choice(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    symbol: IconName,
    selected: bool,
    cx: &Context<Workspace>,
    handler: impl Fn(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
) -> Button {
    nav_choice(id, label, symbol, selected, false, cx, handler)
}

fn group(title: &'static str) -> Div {
    card().gap_3().child(
        div()
            .font_weight(FontWeight::SEMIBOLD)
            .text_size(px(15.))
            .child(title),
    )
}

fn keycap(label: impl Into<SharedString>) -> Div {
    badge(label, BLUE, BLUE_BG)
        .rounded_md()
        .font_family("Consolas")
}

fn level_control(title: &'static str, value: String, state: &Entity<SliderState>) -> Div {
    column()
        .gap_2()
        .pt_2()
        .child(
            row()
                .justify_between()
                .child(div().font_weight(FontWeight::MEDIUM).child(title))
                .child(secondary(value)),
        )
        .child(Slider::new(state).accessibility_label(title))
}

fn shortcut(label: &'static str, key: &'static str) -> Div {
    row()
        .gap_2()
        .justify_between()
        .child(secondary(label))
        .child(keycap(key))
}

fn metric(title: &'static str, value: String) -> Div {
    column()
        .gap_1()
        .min_w(px(148.))
        .flex_1()
        .px_3()
        .py_2()
        .rounded_md()
        .bg(rgb(CLOUD))
        .child(secondary(title))
        .child(
            div()
                .text_color(rgb(INK))
                .font_weight(FontWeight::BOLD)
                .text_size(px(17.))
                .child(value),
        )
}

impl Workspace {
    fn relabel_inputs(&mut self, w: &mut Window, cx: &mut App) {
        self.fields.address.update(cx, |input, cx| {
            input.set_placeholder(crate::i18n::tr("域名或 IP，例如 chat.example.com"), w, cx)
        });
        self.fields.connect_invite.update(cx, |input, cx| {
            input.set_placeholder(crate::i18n::tr("首次加入时填写 16 位码"), w, cx)
        });
        self.fields.preview_invite.update(cx, |input, cx| {
            input.set_placeholder(crate::i18n::tr("首次加入时填写 16 位邀请码（可选）"), w, cx)
        });
        self.fields.connect_password.update(cx, |input, cx| {
            input.set_placeholder(crate::i18n::tr("服务器要求密码时填写"), w, cx)
        });
        self.fields.preview_password.update(cx, |input, cx| {
            input.set_placeholder(crate::i18n::tr("服务器要求密码时填写"), w, cx)
        });
        self.fields.new_server_password.update(cx, |input, cx| {
            input.set_placeholder(crate::i18n::tr("输入新的服务器密码"), w, cx)
        });
        self.fields.name.update(cx, |input, cx| {
            input.set_placeholder(crate::i18n::tr("填写你的昵称"), w, cx)
        });
        self.fields.owner.update(cx, |input, cx| {
            input.set_placeholder(crate::i18n::tr("服务端控制台显示的令牌"), w, cx)
        });
        self.fields.channel_name.update(cx, |input, cx| {
            input.set_placeholder(crate::i18n::tr("输入频道名称"), w, cx)
        });
        self.fields.channel_password.update(cx, |input, cx| {
            input.set_placeholder(crate::i18n::tr("留空保持原状"), w, cx)
        });
        self.fields.unlock.update(cx, |input, cx| {
            input.set_placeholder(crate::i18n::tr("输入频道密码"), w, cx)
        });
        self.fields.search.update(cx, |input, cx| {
            input.set_placeholder(crate::i18n::tr("按昵称或消息内容搜索"), w, cx)
        });
        self.fields.topic.update(cx, |input, cx| {
            input.set_placeholder(crate::i18n::tr("输入频道话题"), w, cx)
        });
        self.fields.capacity.update(cx, |input, cx| {
            input.set_placeholder(crate::i18n::tr("0 表示不限"), w, cx)
        });
        self.fields.reason.update(cx, |input, cx| {
            input.set_placeholder(crate::i18n::tr("可选，最多 80 字"), w, cx)
        });
        self.fields.poke.update(cx, |input, cx| {
            input.set_placeholder(crate::i18n::tr("可选，最多 120 字"), w, cx)
        });
        self.fields.member_profile.update(cx, |input, cx| {
            input.set_placeholder(crate::i18n::tr("填写资料"), w, cx)
        });
        self.fields.file_filter.update(cx, |input, cx| {
            input.set_placeholder(crate::i18n::tr("搜索文件名"), w, cx)
        });
        self.fields.file_author.update(cx, |input, cx| {
            input.set_placeholder(crate::i18n::tr("上传者昵称或身份"), w, cx)
        });
        self.fields.file_caption.update(cx, |input, cx| {
            input.set_placeholder(crate::i18n::tr("添加附件说明（可选）"), w, cx)
        });
        self.fields.file_value.update(cx, |input, cx| {
            input.set_placeholder(crate::i18n::tr("输入新的正整数限额"), w, cx)
        });
        self.fields.file_subject.update(cx, |input, cx| {
            input.set_placeholder(
                crate::i18n::tr("成员指纹、#频道 ID 或角色，空白表示全服"),
                w,
                cx,
            )
        });
        self.fields.filter.update(cx, |input, cx| {
            input.set_placeholder(crate::i18n::tr("查找频道或成员"), w, cx)
        });
        self.fields.backup.update(cx, |input, cx| {
            input.set_placeholder(crate::i18n::tr("填写身份备份文件的路径"), w, cx)
        });
        self.fields.password.update(cx, |input, cx| {
            input.set_placeholder(crate::i18n::tr("至少 12 个字符"), w, cx)
        });
        self.settings.bookmark_name.update(cx, |input, cx| {
            input.set_placeholder(crate::i18n::tr("例如 周末小队"), w, cx)
        });
        self.settings.bookmark_address.update(cx, |input, cx| {
            input.set_placeholder(crate::i18n::tr("域名或 IP:端口"), w, cx)
        });
        self.settings.bookmark_nickname.update(cx, |input, cx| {
            input.set_placeholder(crate::i18n::tr("留空时使用默认昵称"), w, cx)
        });
        self.settings.bookmark_password.update(cx, |input, cx| {
            input.set_placeholder(crate::i18n::tr("留空保持原状，输入可设置或更新"), w, cx)
        });
        self.settings.bookmark_channel.update(cx, |input, cx| {
            input.set_placeholder(crate::i18n::tr("留空默认进入服务器大厅"), w, cx)
        });
        self.fields.compose.update(cx, |input, cx| {
            input.set_placeholder(crate::i18n::tr("输入消息，Shift + Enter 换行"), w, cx)
        });
        self.fields.announcement.update(cx, |input, cx| {
            input.set_placeholder(crate::i18n::tr("输入服务器公告，最多 512 字"), w, cx)
        });
        self.fields.channel_description.update(cx, |input, cx| {
            input.set_placeholder(crate::i18n::tr("填写详细说明"), w, cx)
        });
    }
}
