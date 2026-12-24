use crate::community::{ChannelDropZone, TreeDrag};
use crate::menus;
use crate::scrolling::SmoothList as _;
use crate::settings::{SettingsPage, list_choice};
use crate::subwindows::SubWindowKey;
use crate::workspace::*;
use gpui_kit::{
    TestSupportExt as _,
    assets::IconName,
    base::Popup,
    component::{
        Disableable, Icon, Sizable, Theme, ThemeStyled as _, WindowExt as _,
        button::{Button, ButtonCustomVariant, ButtonVariants},
        input::{Input, Textarea},
        menu::{ContextMenuExt, DropdownMenu},
        resizable::{h_resizable, resizable_panel},
    },
    prelude::FluentBuilder,
    *,
};
use pigeon_client::VoiceMode;
use pigeon_protocol::*;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    f32::consts::PI,
    sync::{Arc, LazyLock},
    time::Duration,
};
use uuid::Uuid;

pub(crate) const INK: u32 = 0x172641;
pub(crate) const MUTED: u32 = 0x53657f;
pub(crate) const DIM: u32 = 0x60718a;
pub(crate) const LINE: u32 = 0xd9e2ed;
pub(crate) const PAPER: u32 = 0xffffff;
pub(crate) const CLOUD: u32 = 0xf1f5fa;
pub(crate) const WASH: u32 = 0xf7f9fc;
pub(crate) const BLUE: u32 = 0x235fce;
pub(crate) const BLUE_BG: u32 = 0xdbe9ff;
pub(crate) const GREEN: u32 = 0x087a61;
pub(crate) const GREEN_BG: u32 = 0xe1f7ef;
pub(crate) const RED: u32 = 0xa83340;
pub(crate) const RED_BG: u32 = 0xffedf0;
const RAIL: u32 = 0x172b4a;
const RAIL_WIDTH: f32 = 66.;
const MEMBER_PANE_WIDTH: f32 = 212.;
const CONTENT_MIN_WIDTH: f32 = 345.;
const TREE_LINE: u32 = 0xb9cbdf;
const TREE_GROUP: u32 = 0xe4edf8;
const TREE_CURRENT: u32 = 0xdaf4ea;

#[derive(PartialEq, Eq)]
enum ContentPage {
    Connections,
    ServerPreview(String),
    Settings(SettingsPage),
    Channel(Option<ChannelId>, bool),
    Direct(MemberId),
    Detail(Panel),
}

#[derive(Default)]
pub(crate) struct PageTransition {
    page: Option<ContentPage>,
    revision: usize,
    animate: bool,
}

impl PageTransition {
    fn update(&mut self, page: ContentPage, enabled: bool) -> Option<usize> {
        if self.page.as_ref() != Some(&page) {
            self.animate = enabled && self.page.is_some();
            self.page = Some(page);
            self.revision += 1;
        }
        if !enabled {
            self.animate = false;
        }
        self.animate.then_some(self.revision)
    }
}

#[derive(Default)]
struct ChangeMotion<T: PartialEq> {
    value: Option<T>,
    revision: usize,
    animate: bool,
}

impl<T: PartialEq> ChangeMotion<T> {
    fn update(&mut self, next: T, enabled: bool) -> Option<usize> {
        if self.value.as_ref() != Some(&next) {
            self.animate = enabled && self.value.is_some();
            self.value = Some(next);
            self.revision += 1;
        }
        if !enabled {
            self.animate = false;
        }
        self.animate.then_some(self.revision)
    }

    fn current(&self, enabled: bool) -> Option<usize> {
        (enabled && self.animate).then_some(self.revision)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum AudioHoverTarget {
    Mic,
    Output,
}

/// Shared hover-popup controller for the bottom-left mic and output icons.
/// Holding one active slot guarantees fast pointer transitions switch cleanly
/// without ever rendering two overlapping volume cards at the same time.
#[derive(Default)]
pub(crate) struct AudioHover {
    open: Option<AudioHoverTarget>,
    hover_trigger: Option<AudioHoverTarget>,
    hover_content: Option<AudioHoverTarget>,
    epoch: usize,
    task: Option<Task<()>>,
}

impl AudioHover {
    pub(crate) fn close(&mut self) {
        self.epoch += 1;
        self.task = None;
        self.open = None;
        self.hover_trigger = None;
        self.hover_content = None;
    }

    fn is_open(&self, target: AudioHoverTarget) -> bool {
        self.open == Some(target)
    }

    fn cancel_task(&mut self) -> usize {
        self.epoch += 1;
        self.task = None;
        self.epoch
    }
}

#[derive(Default)]
pub(crate) struct UiMotion {
    rail: ChangeMotion<String>,
    voice: ChangeMotion<(u8, Option<ChannelId>)>,
    mic: ChangeMotion<bool>,
    deafen: ChangeMotion<bool>,
    roster: ChangeMotion<bool>,
    jump: ChangeMotion<bool>,
    expanded: HashMap<ChannelId, usize>,
    expand_rev: usize,
    mic_hover_rev: usize,
    output_hover_rev: usize,
    send_rev: usize,
    send_animate: bool,
    live_messages: VecDeque<Uuid>,
}

impl UiMotion {
    fn note_room_expanded(&mut self, room: ChannelId, enabled: bool) {
        if enabled {
            self.expand_rev += 1;
            self.expanded.insert(room, self.expand_rev);
        } else {
            self.expanded.remove(&room);
        }
    }

    fn note_room_collapsed(&mut self, room: ChannelId) {
        self.expanded.remove(&room);
    }

    fn expanded_revision(&self, room: ChannelId, enabled: bool) -> Option<usize> {
        enabled.then(|| self.expanded.get(&room).copied()).flatten()
    }

    fn note_audio_hover_open(&mut self, target: AudioHoverTarget) {
        match target {
            AudioHoverTarget::Mic => self.mic_hover_rev += 1,
            AudioHoverTarget::Output => self.output_hover_rev += 1,
        }
    }

    pub(crate) fn note_message_sent(&mut self, enabled: bool) {
        self.send_rev += 1;
        self.send_animate = enabled;
    }

    fn send_revision(&self, enabled: bool) -> Option<usize> {
        (enabled && self.send_animate && self.send_rev > 0).then_some(self.send_rev)
    }

    pub(crate) fn note_live_message(&mut self, id: Uuid, enabled: bool) {
        if !enabled {
            return;
        }
        if !self.live_messages.contains(&id) {
            if self.live_messages.len() >= 64 {
                self.live_messages.pop_front();
            }
            self.live_messages.push_back(id);
        }
    }

    pub(crate) fn clear_live_messages(&mut self) {
        self.live_messages.clear();
    }

    fn is_live_message(&self, id: Uuid, enabled: bool) -> bool {
        enabled && self.live_messages.contains(&id)
    }
}

pub fn configure_theme(cx: &mut App) {
    Theme::update(cx, |theme| {
        theme.primary = rgb(BLUE).into();
        theme.primary_hover = rgb(0x204fa8).into();
        theme.primary_active = rgb(0x173e89).into();
        theme.primary_foreground = rgb(PAPER).into();
        theme.secondary = rgb(BLUE_BG).into();
        theme.secondary_foreground = rgb(BLUE).into();
        theme.secondary_hover = rgb(0xd7e6ff).into();
        theme.secondary_active = rgb(0xc9dcfc).into();
        theme.button_primary = theme.primary;
        theme.button_primary_foreground = theme.primary_foreground;
        theme.button_primary_hover = theme.primary_hover;
        theme.button_primary_active = theme.primary_active;
        theme.button_secondary = theme.secondary;
        theme.button_secondary_foreground = theme.secondary_foreground;
        theme.button_secondary_hover = theme.secondary_hover;
        theme.button_secondary_active = theme.secondary_active;
        theme.ring = rgb(0x92b9ff).into();
        theme.input = rgb(0xc6d3e2).into();
        theme.slider_bar = theme.primary;
    });
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let width = f32::from(window.viewport_size().width);
        let sidebar_max = (width - RAIL_WIDTH - CONTENT_MIN_WIDTH - 1.).clamp(218., 420.);
        let sidebar_width = f32::from(self.profile.preferences.sidebar_width).min(sidebar_max);
        let roster_fits = width >= RAIL_WIDTH + sidebar_width + MEMBER_PANE_WIDTH + 400.;
        let settings = self.panel == Panel::Settings;
        let community = self.in_community();
        let anim = self.profile.preferences.page_animations;
        let page = self.content_page();
        let transition = self.page_transition.update(page, anim);
        let rail_key = if settings {
            "settings".to_owned()
        } else if let Panel::ServerPreview(addr) = &self.panel {
            format!("preview:{addr}")
        } else if community {
            format!("server:{}", self.profile.address)
        } else {
            "home".to_owned()
        };
        self.motion.rail.update(rail_key, anim);
        let conn_tag = match self.connection {
            Connection::Online => 1,
            Connection::Connecting => 2,
            Connection::Retry(_) => 3,
            _ => 0,
        };
        self.motion
            .voice
            .update((conn_tag, self.current_room()), anim);
        self.motion.mic.update(self.mic_muted, anim);
        self.motion.deafen.update(self.deafened, anim);
        self.motion
            .roster
            .update(roster_fits && self.show_members, anim);
        self.motion.jump.update(self.new_below > 0, anim);
        let scale = window.scale_factor();
        let navigation = if settings {
            self.settings_navigation(cx).into_any_element()
        } else if community {
            self.navigation(sidebar_width, cx).into_any_element()
        } else {
            self.connection_navigation(scale, cx).into_any_element()
        };
        let body = if self.panel == Panel::Center {
            self.center_view(cx).into_any_element()
        } else if settings {
            self.settings_content(cx).into_any_element()
        } else if let Panel::ServerPreview(address) = &self.panel {
            self.server_preview_screen(address, scale, cx)
        } else if !community {
            self.connection_screen(scale, cx).into_any_element()
        } else {
            match &self.panel {
                Panel::Directs => self.direct_view(cx).into_any_element(),
                _ => self.chat(roster_fits, cx).into_any_element(),
            }
        };
        let body = column().flex_1().min_h_0().min_w_0().child(body);
        let body = match transition {
            Some(revision) => body
                .relative()
                .with_animation(
                    ("page-transition", revision),
                    Animation::new(Duration::from_millis(160)).with_easing(ease_out_quint()),
                    |body, progress| {
                        body.top(px(6. * (1. - progress)))
                            .opacity(0.68 + 0.32 * progress)
                    },
                )
                .into_any_element(),
            None => body.into_any_element(),
        };
        let sidebar = resizable_panel()
            .fixed()
            .size(px(sidebar_width))
            .size_range(px(218.)..px(sidebar_max))
            .child(
                column()
                    .size_full()
                    .min_h_0()
                    .bg(rgb(CLOUD))
                    .border_r_1()
                    .border_color(rgb(LINE))
                    .child(navigation)
                    .children(self.voice_tile(cx))
                    .children(self.application_dock(cx))
                    .child(self.personal_dock(cx)),
            );
        let workspace = resizable_panel()
            .size_range(px(CONTENT_MIN_WIDTH)..Pixels::MAX)
            .child(column().size_full().min_w_0().min_h_0().child(body));
        column()
            .size_full()
            .bg(rgb(WASH))
            .text_color(rgb(INK))
            .text_size(px(14.))
            .track_focus(&self.root_focus)
            // When the composer has focus, GPUI dispatches Paste before raw key events.
            .capture_action(
                cx.listener(|this, _: &gpui_kit::component::input::Paste, w, cx| {
                    if this.panel == Panel::Chat && this.paste_files(w, cx) {
                        cx.stop_propagation();
                        cx.notify();
                    }
                }),
            )
            .capture_key_down(cx.listener(|this, e: &KeyDownEvent, w, cx| {
                if !e.is_held
                    && e.keystroke.modifiers.control
                    && e.keystroke.key == "v"
                    && this.panel == Panel::Chat
                    && this.paste_files(w, cx)
                {
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, w, cx| {
                if this.panel == Panel::Chat {
                    this.stage_files(paths.0.to_vec(), None, w, cx);
                    cx.notify();
                }
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let key = &event.keystroke;
                if this.recording {
                    this.handle_key(key, true);
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                if key.key == "escape"
                    && !event.is_held
                    && !window.has_active_dialog(cx)
                    && this.panel == Panel::Chat
                    && this.active_reply().is_some()
                {
                    this.clear_reply();
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                if key.key == "escape"
                    && !event.is_held
                    && !window.has_active_dialog(cx)
                    && !matches!(this.panel, Panel::Chat | Panel::Connections)
                {
                    if this.panel == Panel::Center {
                        this.toggle_center();
                    } else if this.panel == Panel::Settings {
                        if this.settings_page == SettingsPage::Connections
                            && this.settings.is_form_open()
                        {
                            this.confirm = None;
                            this.settings.clear(window, cx);
                        } else {
                            this.leave_settings();
                        }
                    } else if matches!(this.panel, Panel::ServerPreview(_))
                        && this.snapshot.is_none()
                    {
                        this.open_connections();
                    } else {
                        this.open_community();
                        this.notice = None;
                    }
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                if !event.is_held
                    && key.modifiers.control
                    && !key.modifiers.alt
                    && !key.modifiers.platform
                {
                    match (key.modifiers.shift, key.key.as_str()) {
                        (true, "m") => {
                            this.toggle_mic();
                        }
                        (true, "d") => {
                            this.deafened = !this.deafened;
                            this.audio_flags();
                        }
                        (false, "j") if this.in_community() => this.open_transfers_window(cx),
                        (false, "k") if this.in_community() => this.open_contacts_window(cx),
                        (false, "f") if this.in_community() && this.tools().is_some() => {
                            this.open_search_window(cx)
                        }
                        (false, "," | "comma") => {
                            if this.panel == Panel::Settings {
                                this.leave_settings();
                            } else {
                                this.open_settings(this.settings_page);
                            }
                        }
                        _ => return,
                    }
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                if key.key == "enter"
                    && !event.is_held
                    && this.in_community()
                    && this.tree_focus.is_focused(window)
                    && let Some(room) = this.selected
                    && this.channel(room).is_some_and(|channel| channel.can_join)
                {
                    this.join(room, window, cx);
                    cx.notify();
                }
                if !cfg!(windows)
                    && !key.modifiers.control
                    && !key.modifiers.alt
                    && !key.modifiers.platform
                {
                    this.handle_key(key, true);
                }
            }))
            .on_key_up(cx.listener(|this, event: &KeyUpEvent, _, _| {
                if !cfg!(windows) {
                    this.handle_key(&event.keystroke, false);
                }
            }))
            .children(self.update_banner(cx))
            .child(
                row()
                    .items_stretch()
                    .flex_1()
                    .min_h_0()
                    .child(self.server_rail(scale, cx))
                    .child(
                        div().flex_1().min_w_0().min_h_0().child(
                            h_resizable("conversation-split")
                                .with_state(&self.sidebar)
                                .child(sidebar)
                                .child(workspace),
                        ),
                    ),
            )
            .children(anim.then(|| self.scrolling.capture(cx.entity_id())))
    }
}

impl Workspace {
    fn content_page(&self) -> ContentPage {
        if self.panel == Panel::Settings {
            return ContentPage::Settings(self.settings_page);
        }
        if let Panel::ServerPreview(address) = &self.panel {
            return ContentPage::ServerPreview(address.clone());
        }
        if !self.in_community() {
            return ContentPage::Connections;
        }
        match &self.panel {
            Panel::Chat => match &self.private_active {
                Some(peer) => ContentPage::Direct(peer.clone()),
                None => ContentPage::Channel(
                    self.selected,
                    self.current_room()
                        .is_some_and(|room| self.selected == Some(room)),
                ),
            },
            panel => ContentPage::Detail(panel.clone()),
        }
    }

    pub(crate) fn poke_banner(&self, cx: &Context<Self>) -> Option<Div> {
        self.pokes.front().map(|(name, text)| {
            row()
                .items_start()
                .flex_shrink_0()
                .px_4()
                .py_2()
                .gap_3()
                .bg(rgb(GREEN_BG))
                .child(icon(IconName::Bell, GREEN, 16.))
                .child(
                    column()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(localized!("{name} 戳了你一下", "{name} poked you")),
                        )
                        .children((!text.is_empty()).then(|| secondary(text.clone())))
                        .children((self.pokes.len() > 1).then(|| {
                            secondary(localized!("另有 {} 条", "{} more", self.pokes.len() - 1))
                        })),
                )
                .child(icon_action(
                    "dismiss-poke",
                    crate::i18n::tr("关闭戳一戳"),
                    IconName::X,
                    false,
                    cx,
                    |this, _, _| {
                        this.pokes.pop_front();
                    },
                ))
        })
    }

    pub(crate) fn whisper_banner(&self) -> Option<Div> {
        let anim = self.profile.preferences.page_animations;
        let sender = self.snapshot.as_ref().and_then(|s| {
            s.members
                .iter()
                .find(|m| self.status.incoming_whispers.contains(&m.voice_id))
        })?;
        let radio = icon(IconName::Radio, BLUE, 15.);
        let radio_el = if anim {
            div()
                .child(radio)
                .with_animation(
                    "incoming-whisper-pulse",
                    Animation::new(Duration::from_millis(750))
                        .repeat_synced()
                        .with_max_fps(24.)
                        .with_easing(pulsating_between(0.45, 1.0)),
                    |el, alpha| el.opacity(alpha),
                )
                .into_any_element()
        } else {
            radio.into_any_element()
        };
        Some(
            div().flex_shrink_0().child(
                row()
                    .id("incoming-whisper-banner")
                    .test_support()
                    .px_4()
                    .py_1()
                    .gap_2()
                    .bg(rgb(BLUE_BG))
                    .border_b_1()
                    .border_color(rgb(0xb6d2ff))
                    .child(radio_el)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(BLUE))
                            .child(localized!(
                                "{} 正在向你定向喊话",
                                "{} is whispering to you",
                                sender.name
                            )),
                    )
                    .child(speaking_bars("whisper-banner-wave", BLUE, anim)),
            ),
        )
    }

    fn in_community(&self) -> bool {
        self.snapshot.is_some()
            && !matches!(
                self.panel,
                Panel::Connections | Panel::ServerPreview(_) | Panel::Settings
            )
    }

    fn server_rail(&self, scale: f32, cx: &Context<Self>) -> Stateful<Div> {
        let anim = self.profile.preferences.page_animations;
        let rail_rev = self.motion.rail.current(anim);
        let online = self.snapshot.as_ref();
        let saved_current = self
            .profile
            .bookmarks
            .iter()
            .any(|bookmark| bookmark.address == self.profile.address);
        let home_active = self.panel != Panel::Settings
            && !self.in_community()
            && !matches!(self.panel, Panel::ServerPreview(_));
        let settings_open = self.panel == Panel::Settings;
        column()
            .id("server-rail")
            .w(px(RAIL_WIDTH))
            .h_full()
            .flex_shrink_0()
            .items_center()
            .gap_2()
            .pt_3()
            .pb_3()
            .bg(rgb(RAIL))
            .border_r_1()
            .border_color(rgb(LINE))
            .child(rail_home_item(
                home_active,
                rail_rev,
                scale,
                cx,
                |this, _, _| this.open_connections(),
            ))
            .child(div().w(px(29.)).h(px(1.)).bg(rgb(0x425775)))
            .child(
                column()
                    .id("rail-servers")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .items_center()
                    .smooth_list(self, "rail-servers", cx)
                    .gap_2()
                    .children(online.filter(|_| !saved_current).map(|state| {
                        let active = self.in_community();
                        rail_item_styled(
                            "rail-active-server",
                            format!("{} · {}", state.server, self.profile.address),
                            server_mark(&state.server, active),
                            active,
                            Some(GREEN),
                            None,
                            rail_rev,
                            cx,
                            |this, _, _, _| this.open_community(),
                        )
                    }))
                    .children(
                        self.profile
                            .bookmarks
                            .iter()
                            .enumerate()
                            .map(|(index, bookmark)| {
                                let shortcut = bookmark.clone();
                                let online_this = self.snapshot.is_some()
                                    && self.profile.address == bookmark.address;
                                let attempting_this = self.is_attempting_connection()
                                    && self.profile.address == bookmark.address;
                                let active = (self.in_community()
                                    && self.profile.address == bookmark.address)
                                    || matches!(
                                        &self.panel,
                                        Panel::ServerPreview(addr) if addr == &bookmark.address
                                    );
                                let status_color = if online_this {
                                    Some(GREEN)
                                } else if attempting_this {
                                    Some(0x7aa8ff)
                                } else {
                                    None
                                };
                                let hint = if online_this {
                                    crate::i18n::tr("单击进入服务器")
                                } else {
                                    crate::i18n::tr("单击查看信息，双击连接")
                                };
                                rail_item_styled(
                                    ("rail-bookmark", index),
                                    localized!(
                                        "{} · {}（{hint}）",
                                        "{} · {} ({hint})",
                                        bookmark.name,
                                        bookmark.address
                                    ),
                                    server_mark(&bookmark.name, active),
                                    active,
                                    status_color,
                                    None,
                                    rail_rev,
                                    cx,
                                    move |this, event, w, cx| {
                                        if online_this {
                                            this.open_community();
                                        } else if event.click_count() >= 2 {
                                            this.connect_or_enter_bookmark(&shortcut, w, cx);
                                        } else {
                                            this.open_server_preview(&shortcut, w, cx);
                                        }
                                    },
                                )
                            }),
                    )
                    .child(rail_item(
                        "rail-add-server",
                        crate::i18n::tr("连接或添加服务器"),
                        icon(IconName::Plus, 0xcde1ff, 20.),
                        false,
                        rail_rev,
                        cx,
                        |this, w, cx| {
                            this.open_connections();
                            this.fields.address.read(cx).focus_handle(cx).focus(w, cx);
                        },
                    )),
            )
            .child(div().w(px(29.)).h(px(1.)).bg(rgb(0x425775)))
            .children(online.map(|_| {
                let dm_unread = self.total_direct_unread();
                let dm_label = if dm_unread > 0 {
                    localized!(
                        "私聊，{dm_unread} 条未读",
                        "Direct messages, {dm_unread} unread"
                    )
                } else {
                    crate::i18n::tr("私聊").to_owned()
                };
                rail_item_styled(
                    "dock-directs",
                    dm_label,
                    icon(IconName::MessagesSquare, 0xdce8ff, 19.),
                    self.panel == Panel::Directs,
                    None,
                    (dm_unread > 0).then(|| ("dock-directs-badge", corner_badge_text(dm_unread))),
                    rail_rev,
                    cx,
                    |this, _, _, _| {
                        if this.panel == Panel::Settings {
                            this.leave_settings();
                        }
                        this.panel = Panel::Directs;
                    },
                )
            }))
            .child(rail_item_styled(
                "dock-center",
                crate::i18n::tr("消息中心"),
                icon(IconName::Bell, 0xdce8ff, 19.),
                self.panel == Panel::Center,
                None,
                (self.center.unread > 0)
                    .then(|| ("dock-center-badge", corner_badge_text(self.center.unread))),
                rail_rev,
                cx,
                |this, _, _, _| this.toggle_center(),
            ))
            .child(rail_item(
                "dock-settings",
                if settings_open {
                    crate::i18n::tr("关闭用户设置 · Ctrl + ,")
                } else {
                    crate::i18n::tr("打开用户设置 · Ctrl + ,")
                },
                column()
                    .items_center()
                    .justify_center()
                    .gap_0p5()
                    .child(icon(
                        IconName::Settings,
                        if settings_open { PAPER } else { 0xdce8ff },
                        16.,
                    ))
                    .child(
                        div()
                            .text_size(px(10.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(if settings_open { PAPER } else { 0xc9dcfa }))
                            .child(crate::i18n::tr("设置")),
                    ),
                settings_open,
                rail_rev,
                cx,
                |this, _, _| {
                    if this.panel == Panel::Settings {
                        this.leave_settings();
                    } else {
                        this.open_settings(this.settings_page);
                    }
                },
            ))
    }

    fn on_audio_trigger_hover(
        &mut self,
        target: AudioHoverTarget,
        hovered: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.panel == Panel::Settings {
            self.audio_hover.close();
            return;
        }
        if hovered {
            self.audio_hover.hover_trigger = Some(target);
            if self.audio_hover.open.is_some() {
                self.audio_hover.cancel_task();
                if self.audio_hover.open != Some(target) {
                    self.audio_hover.open = Some(target);
                    self.audio_hover.hover_content = None;
                    self.motion.note_audio_hover_open(target);
                }
                cx.notify();
                return;
            }
            let epoch = self.audio_hover.cancel_task();
            self.audio_hover.task = Some(cx.spawn_in(window, async move |weak, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(120))
                    .await;
                let _ = weak.update(cx, |this, cx| {
                    if this.panel != Panel::Settings
                        && this.audio_hover.epoch == epoch
                        && this.audio_hover.hover_trigger == Some(target)
                    {
                        this.audio_hover.open = Some(target);
                        this.motion.note_audio_hover_open(target);
                        cx.notify();
                    }
                });
            }));
        } else {
            if self.audio_hover.hover_trigger == Some(target) {
                self.audio_hover.hover_trigger = None;
            }
            self.schedule_audio_hover_close(window, cx);
        }
    }

    fn on_audio_content_hover(
        &mut self,
        target: AudioHoverTarget,
        hovered: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if hovered {
            if self.audio_hover.open == Some(target) {
                self.audio_hover.hover_content = Some(target);
                self.audio_hover.cancel_task();
            }
        } else {
            if self.audio_hover.hover_content == Some(target) {
                self.audio_hover.hover_content = None;
            }
            self.schedule_audio_hover_close(window, cx);
        }
    }

    fn schedule_audio_hover_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.audio_hover.hover_trigger.is_some() || self.audio_hover.hover_content.is_some() {
            return;
        }
        let epoch = self.audio_hover.cancel_task();
        if self.audio_hover.open.is_none() {
            return;
        }
        self.audio_hover.task = Some(cx.spawn_in(window, async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(240))
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.audio_hover.epoch == epoch
                    && this.audio_hover.hover_trigger.is_none()
                    && this.audio_hover.hover_content.is_none()
                {
                    this.audio_hover.open = None;
                    cx.notify();
                }
            });
        }));
    }

    #[allow(clippy::too_many_arguments)]
    fn audio_volume_popup(
        &self,
        target: AudioHoverTarget,
        popup_id: &'static str,
        trigger: AnyElement,
        icon_name: IconName,
        label: &'static str,
        status_text: String,
        muted: bool,
        slider_id: &'static str,
        slider: impl IntoElement,
        anim_id: Option<(&'static str, usize)>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let trigger_id = match target {
            AudioHoverTarget::Mic => "mic-hover-trigger",
            AudioHoverTarget::Output => "output-hover-trigger",
        };
        let trigger_wrap = div()
            .id(trigger_id)
            .on_hover(cx.listener(move |this, hovered, window, cx| {
                this.on_audio_trigger_hover(target, *hovered, window, cx);
            }))
            .child(trigger);
        let open = self.audio_hover.is_open(target);
        Popup::new(popup_id, trigger_wrap)
            .anchor(Anchor::BottomRight)
            .when(open, |popup| {
                let accent = if muted { RED } else { BLUE };
                let card = column()
                    .w(px(196.))
                    .px_3()
                    .py_2()
                    .gap_1p5()
                    .popover_style(cx)
                    .child(
                        row()
                            .justify_between()
                            .gap_2()
                            .child(
                                row().gap_1p5().child(icon(icon_name, accent, 14.)).child(
                                    div()
                                        .text_size(px(12.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(label),
                                ),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(accent))
                                    .child(status_text),
                            ),
                    )
                    .child(div().id(slider_id).test_support().w_full().child(slider));
                let animated = animate_slide_up(card, anim_id, 5.);
                let content_id = match target {
                    AudioHoverTarget::Mic => "mic-hover-content",
                    AudioHoverTarget::Output => "output-hover-content",
                };
                popup.content(
                    div()
                        .id(content_id)
                        .pb(px(6.))
                        .on_hover(cx.listener(move |this, hovered, window, cx| {
                            this.on_audio_content_hover(target, *hovered, window, cx);
                        }))
                        .child(animated),
                )
            })
            .into_any_element()
    }

    fn mic_audio_control(&self, cx: &Context<Self>) -> AnyElement {
        let anim = self.profile.preferences.page_animations;
        let gain = self.profile.preferences.input_gain;
        let muted = self.mic_muted || gain == 0;
        let trigger_btn = Button::new("mic")
            .ghost()
            .small()
            .when(muted, |button| button.bg(rgb(RED_BG)))
            .icon(icon(
                if muted {
                    IconName::MicOff
                } else {
                    IconName::Mic
                },
                if muted { RED } else { MUTED },
                16.,
            ))
            .accessibility_label(if self.mic_muted {
                crate::i18n::tr("打开麦克风 · Ctrl + Shift + M")
            } else {
                crate::i18n::tr("关闭麦克风 · Ctrl + Shift + M")
            })
            .on_click(cx.listener(|this, _, _, cx| {
                this.toggle_mic();
                cx.notify();
            }));
        let trigger = animate_tactile_nudge(
            trigger_btn,
            self.motion
                .mic
                .current(anim)
                .map(|rev| ("mic-toggle-anim", rev)),
        );
        if self.panel == Panel::Settings {
            return trigger;
        }
        self.audio_volume_popup(
            AudioHoverTarget::Mic,
            "mic-volume-hover",
            trigger,
            if muted {
                IconName::MicOff
            } else {
                IconName::Mic
            },
            crate::i18n::tr("麦克风"),
            if self.mic_muted {
                crate::i18n::tr("已闭麦").to_owned()
            } else {
                format!("{gain}%")
            },
            muted,
            "quick-input-volume",
            self.settings.input_slider(crate::i18n::tr("麦克风音量")),
            anim.then_some(("mic-hover-anim", self.motion.mic_hover_rev)),
            cx,
        )
    }

    fn output_audio_control(&self, cx: &Context<Self>) -> AnyElement {
        let anim = self.profile.preferences.page_animations;
        let volume = self.profile.preferences.output_volume;
        let muted = self.deafened || volume == 0;
        let trigger_btn = Button::new("output")
            .ghost()
            .small()
            .when(muted, |button| button.bg(rgb(RED_BG)))
            .icon(icon(
                if muted {
                    IconName::VolumeX
                } else {
                    IconName::Headphones
                },
                if muted { RED } else { MUTED },
                16.,
            ))
            .accessibility_label(if self.deafened {
                crate::i18n::tr("取消耳机静音 · Ctrl + Shift + D")
            } else {
                crate::i18n::tr("耳机静音 · Ctrl + Shift + D")
            })
            .on_click(cx.listener(|this, _, _, cx| {
                this.deafened = !this.deafened;
                this.audio_flags();
                cx.notify();
            }));
        let trigger = animate_tactile_nudge(
            trigger_btn,
            self.motion
                .deafen
                .current(anim)
                .map(|rev| ("deafen-toggle-anim", rev)),
        );
        if self.panel == Panel::Settings {
            return trigger;
        }
        self.audio_volume_popup(
            AudioHoverTarget::Output,
            "output-volume-hover",
            trigger,
            if muted {
                IconName::VolumeX
            } else {
                IconName::Volume2
            },
            crate::i18n::tr("扬声器"),
            if self.deafened {
                crate::i18n::tr("已静音").to_owned()
            } else {
                format!("{volume}%")
            },
            muted,
            "quick-volume",
            self.settings.output_slider(crate::i18n::tr("播放音量")),
            anim.then_some(("output-hover-anim", self.motion.output_hover_rev)),
            cx,
        )
    }

    fn connection_navigation(&self, scale: f32, cx: &Context<Self>) -> Div {
        let on_home = !matches!(self.panel, Panel::ServerPreview(_));
        column()
            .flex_1()
            .min_h_0()
            .gap_2()
            .px_3()
            .pb_3()
            .child(sidebar_title("PigeonChat", app_icon(22., scale)))
            .child(list_choice(
                "home-connection",
                crate::i18n::tr("服务器连接"),
                IconName::Network,
                on_home,
                cx,
                |this, w, cx| {
                    this.open_connections();
                    this.fields.address.read(cx).focus_handle(cx).focus(w, cx);
                },
            ))
            .child(list_choice(
                "manage-bookmarks",
                crate::i18n::tr("管理服务器书签"),
                IconName::Bookmark,
                false,
                cx,
                |this, _, _| {
                    this.open_settings(SettingsPage::Connections);
                },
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
    }

    fn server_preview_screen(&self, address: &str, scale: f32, cx: &Context<Self>) -> AnyElement {
        let Some(bookmark) = self
            .profile
            .bookmarks
            .iter()
            .find(|entry| entry.address == address)
            .cloned()
        else {
            return self.connection_screen(scale, cx).into_any_element();
        };

        let same_target = self.profile.address == bookmark.address;
        let online_this = self.snapshot.is_some() && same_target;
        let attempting_this = self.is_attempting_connection() && same_target;
        let other_attempting = self.is_attempting_connection() && !same_target;
        let other_online = self.snapshot.is_some() && !same_target;
        let trusted_pin = self.profile.pins.get(&bookmark.address);
        let has_saved_pw = self.has_saved_password(&bookmark.address);
        let clear_pw_addr = bookmark.address.clone();

        let (status_label, status_fg, status_bg) = if online_this {
            (crate::i18n::tr("已连接"), GREEN, GREEN_BG)
        } else if same_target {
            match &self.connection {
                Connection::Connecting => (crate::i18n::tr("正在连接"), BLUE, BLUE_BG),
                Connection::Retry(_) => (crate::i18n::tr("重试连接中"), RED, RED_BG),
                Connection::Trust(_) => (crate::i18n::tr("待核对指纹"), BLUE, BLUE_BG),
                Connection::Changed { .. } => (crate::i18n::tr("指纹已变更"), RED, RED_BG),
                Connection::Failed(_) => (crate::i18n::tr("连接失败"), RED, RED_BG),
                _ => (crate::i18n::tr("未连接"), MUTED, CLOUD),
            }
        } else {
            (crate::i18n::tr("未连接"), MUTED, CLOUD)
        };

        let connect_target = bookmark.clone();
        let edit_target = bookmark.clone();
        let copy_addr = bookmark.address.clone();
        let preview_addr = bookmark.address.clone();

        let action_card = if let (true, Some(state)) = (online_this, self.snapshot.as_ref()) {
            let role = self
                .me()
                .map_or(crate::i18n::tr("成员"), |m| role_name(m.role));
            let room_name = state.room.map_or_else(
                || crate::i18n::tr("未加入语音").to_owned(),
                |id| menus::channel_path(self, id),
            );
            let channel_count = state
                .channels
                .iter()
                .filter(|v| !v.channel.category)
                .count();
            let rtt = self
                .network
                .map_or_else(|| "—".into(), |net| format!("{} ms", net.rtt_ms));
            card()
                .gap_3()
                .child(section_title(
                    IconName::Activity,
                    crate::i18n::tr("当前会话"),
                ))
                .child(
                    row()
                        .gap_2()
                        .flex_wrap()
                        .child(preview_stat(
                            crate::i18n::tr("服务器名称"),
                            state.server.clone(),
                        ))
                        .child(preview_stat(
                            crate::i18n::tr("在线 / 频道"),
                            localized!(
                                "{} 人 · {} 个",
                                "{} online · {} channels",
                                state.members.len(),
                                channel_count
                            ),
                        ))
                        .child(preview_stat(crate::i18n::tr("当前频道"), room_name))
                        .child(preview_stat(
                            crate::i18n::tr("角色 / 延迟"),
                            format!("{role} · {rtt}"),
                        )),
                )
                .child(
                    row()
                        .gap_2()
                        .flex_wrap()
                        .child(
                            action(
                                "preview-enter-server",
                                crate::i18n::tr("进入服务器频道"),
                                Look::Primary,
                                cx,
                                |this, _, _| this.open_community(),
                            )
                            .icon(IconName::LogIn),
                        )
                        .child(
                            action(
                                "preview-server-settings",
                                crate::i18n::tr("当前服务器设置"),
                                Look::Outline,
                                cx,
                                |this, _, cx| this.open_server_settings(cx),
                            )
                            .icon(IconName::Settings),
                        )
                        .child(
                            action(
                                "preview-disconnect",
                                crate::i18n::tr("断开连接"),
                                Look::Danger,
                                cx,
                                move |this, w, cx| {
                                    this.disconnect(w, cx);
                                    this.panel = Panel::ServerPreview(preview_addr.clone());
                                },
                            )
                            .icon(IconName::Unplug),
                        ),
                )
        } else {
            let connect_label = if attempting_this {
                crate::i18n::tr("重新连接")
            } else if other_online {
                crate::i18n::tr("断开当前并连接")
            } else if other_attempting {
                crate::i18n::tr("打断并连接此服务器")
            } else {
                crate::i18n::tr("连接服务器")
            };
            let switch_hint = if let Some(state) = self.snapshot.as_ref().filter(|_| other_online) {
                Some(localized!(
                    "当前已连接到「{}」，连接此服务器将先断开当前通话。",
                    "Switching disconnects you from {} first.",
                    state.server
                ))
            } else if other_attempting {
                Some(localized!(
                    "当前正在尝试连接 {}，点击连接将立即打断并转而连接此服务器。",
                    "Switching ends the connection attempt to {}.",
                    self.profile.address
                ))
            } else {
                None
            };
            card()
                .gap_3()
                .child(section_title(IconName::LogIn, crate::i18n::tr("连接服务器")))
                .child(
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
                                .child(if has_saved_pw {
                                    row()
                                        .gap_1p5()
                                        .child(badge(crate::i18n::tr("已保存密码"), GREEN, GREEN_BG))
                                        .child(
                                            action(
                                                "clear-preview-saved-password",
                                                crate::i18n::tr("清除"),
                                                Look::Ghost,
                                                cx,
                                                move |this, _, _| {
                                                    if this.remove_saved_password(&clear_pw_addr) {
                                                        this.inform(
                                                            crate::i18n::tr("已清除该服务器的已保存密码").into(),
                                                        );
                                                    }
                                                },
                                            )
                                            .small()
                                            .disabled(self.backup_busy),
                                        )
                                } else {
                                    row().child(secondary(
                                        if self.profile.preferences.save_server_passwords {
                                            crate::i18n::tr("连接成功后自动保存")
                                        } else {
                                            crate::i18n::tr("自动保存已关闭")
                                        },
                                    ))
                                }),
                        )
                        .child(Input::new(&self.fields.preview_password).disabled(self.backup_busy))
                        .children(has_saved_pw.then(|| {
                            secondary(
                                crate::i18n::tr("留空将自动使用已保存密码；若服务器已更换密码，直接输入新密码连接即可更新。"),
                            )
                        })),
                )
                .children(switch_hint.map(secondary))
                .child(
                    row()
                        .gap_2()
                        .flex_wrap()
                        .child(
                            action(
                                "preview-connect",
                                connect_label,
                                Look::Primary,
                                cx,
                                move |this, w, cx| {
                                    let password = this.entered_preview_password(cx);
                                    this.connect_or_enter_bookmark_with_password(
                                        &connect_target,
                                        password,
                                        w,
                                        cx,
                                    );
                                },
                            )
                            .icon(IconName::LogIn)
                            .disabled(self.backup_busy),
                        )
                        .children(attempting_this.then(|| {
                            action(
                                "preview-cancel",
                                crate::i18n::tr("取消连接"),
                                Look::Outline,
                                cx,
                                |this, _, _| {
                                    this.abort_pending_link();
                                    this.inform(crate::i18n::tr("已取消连接").into());
                                },
                            )
                            .icon(IconName::X)
                        }))
                        .children(other_online.then(|| {
                            action(
                                "preview-return-active",
                                crate::i18n::tr("返回当前服务器"),
                                Look::Soft,
                                cx,
                                |this, _, _| this.open_community(),
                            )
                        })),
                )
                .children(
                    (same_target
                        && !matches!(self.connection, Connection::Idle | Connection::Online))
                    .then(|| self.connection_detail(cx)),
                )
        };

        let nickname_display = bookmark.nickname.clone().unwrap_or_else(|| {
            if self.profile.name.trim().is_empty() {
                crate::i18n::tr("使用连接页昵称").into()
            } else {
                localized!("默认昵称（{}）", "Default ({})", self.profile.name)
            }
        });
        let channel_display = bookmark.default_channel.map_or_else(
            || crate::i18n::tr("服务器大厅（默认）").into(),
            |id| self.bookmark_channel_summary(&bookmark.address, id),
        );
        let password_display = if has_saved_pw {
            (crate::i18n::tr("已加密保存"), GREEN)
        } else if online_this
            && self
                .snapshot
                .as_ref()
                .is_some_and(|state| state.password_required)
        {
            (crate::i18n::tr("需要密码（本机未保存）"), MUTED)
        } else {
            (crate::i18n::tr("未保存"), MUTED)
        };

        let info_card = card()
            .gap_3()
            .child(
                row()
                    .justify_between()
                    .gap_2()
                    .flex_wrap()
                    .child(section_title(
                        IconName::Bookmark,
                        crate::i18n::tr("服务器信息"),
                    ))
                    .child(
                        action(
                            "preview-edit-bookmark",
                            crate::i18n::tr("编辑书签"),
                            Look::Outline,
                            cx,
                            move |this, w, cx| {
                                this.open_settings(SettingsPage::Connections);
                                this.settings.edit(&edit_target, w, cx);
                            },
                        )
                        .icon(IconName::Pencil)
                        .small(),
                    ),
            )
            .child(
                row()
                    .justify_between()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        column()
                            .min_w_0()
                            .flex_1()
                            .gap_0p5()
                            .child(secondary(crate::i18n::tr("服务器地址")))
                            .child(
                                div()
                                    .font_family("Consolas")
                                    .truncate()
                                    .child(bookmark.address.clone()),
                            ),
                    )
                    .child(
                        action(
                            "preview-copy-address",
                            crate::i18n::tr("复制地址"),
                            Look::Ghost,
                            cx,
                            move |this, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(copy_addr.clone()));
                                this.inform(crate::i18n::tr("已复制服务器地址").into());
                            },
                        )
                        .icon(IconName::Copy)
                        .small(),
                    ),
            )
            .child(
                row()
                    .gap_4()
                    .flex_wrap()
                    .pt_2()
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .child(
                        column()
                            .min_w(px(140.))
                            .flex_1()
                            .gap_0p5()
                            .child(secondary(crate::i18n::tr("连接昵称")))
                            .child(div().truncate().child(nickname_display)),
                    )
                    .child(
                        column()
                            .min_w(px(140.))
                            .flex_1()
                            .gap_0p5()
                            .child(secondary(crate::i18n::tr("默认进入频道")))
                            .child(div().truncate().child(channel_display)),
                    )
                    .child(
                        column()
                            .min_w(px(120.))
                            .flex_1()
                            .gap_0p5()
                            .child(secondary(crate::i18n::tr("连接密码")))
                            .child(
                                div()
                                    .truncate()
                                    .text_color(rgb(password_display.1))
                                    .child(password_display.0),
                            ),
                    ),
            )
            .child(
                div()
                    .pt_2()
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .child(match trusted_pin {
                        Some(pin) => {
                            fingerprint(crate::i18n::tr("已信任的服务器证书指纹"), pin, cx)
                        }
                        None => secondary(crate::i18n::tr(
                            "尚未信任此服务器的证书指纹，首次连接时会展示 SHA-256 指纹供核对。",
                        )),
                    }),
            )
            .child(secondary(crate::i18n::tr(
                "提示：单击左侧服务器图标查看信息，双击图标可直接连接或进入。",
            )));

        column()
            .id("server-preview")
            .flex_1()
            .min_h_0()
            .min_w_0()
            .smooth_list(self, "server-preview", cx)
            .test_support()
            .bg(rgb(WASH))
            .items_center()
            .p_5()
            .child(
                column()
                    .w_full()
                    .max_w(px(640.))
                    .min_w_0()
                    .gap_4()
                    .child(
                        row()
                            .gap_3()
                            .pt_2()
                            .child(
                                row()
                                    .size(px(46.))
                                    .flex_shrink_0()
                                    .justify_center()
                                    .rounded(px(14.))
                                    .bg(rgb(if online_this { GREEN } else { BLUE }))
                                    .child(server_mark(&bookmark.name, true)),
                            )
                            .child(
                                column()
                                    .min_w_0()
                                    .flex_1()
                                    .gap_1()
                                    .child(
                                        row()
                                            .gap_2()
                                            .flex_wrap()
                                            .child(
                                                div()
                                                    .text_size(px(22.))
                                                    .font_weight(FontWeight::BOLD)
                                                    .truncate()
                                                    .child(bookmark.name),
                                            )
                                            .child(badge(status_label, status_fg, status_bg)),
                                    )
                                    .child(
                                        row()
                                            .gap_2()
                                            .flex_wrap()
                                            .child(
                                                secondary(bookmark.address)
                                                    .font_family("Consolas")
                                                    .truncate(),
                                            )
                                            .child(if trusted_pin.is_some() {
                                                secondary(crate::i18n::tr("已信任证书"))
                                                    .text_color(rgb(GREEN))
                                            } else {
                                                secondary(crate::i18n::tr("首次连接需核对指纹"))
                                            })
                                            .children(has_saved_pw.then(|| {
                                                secondary(crate::i18n::tr("已保存密码"))
                                                    .text_color(rgb(BLUE))
                                            })),
                                    ),
                            ),
                    )
                    .child(action_card)
                    .child(info_card),
            )
            .into_any_element()
    }

    fn connection_screen(&self, scale: f32, cx: &Context<Self>) -> impl IntoElement {
        let online = self.snapshot.is_some();
        let locked = self.backup_busy || online;
        let current_addr =
            pigeon_client::normalize_address(&self.fields.address.read(cx).value()).ok();
        let has_saved_pw = current_addr
            .as_deref()
            .is_some_and(|addr| self.has_saved_password(addr));
        let clear_addr = current_addr.clone();
        let (title, description) = match &self.connection {
            Connection::Online => (
                crate::i18n::tr("通话进行中"),
                crate::i18n::tr("返回当前服务器，或断开后切换到另一个服务器。"),
            ),
            Connection::Retry(_) => (
                crate::i18n::tr("正在尝试重新连接"),
                crate::i18n::tr(
                    "连接恢复后会尝试回到之前的频道。直接连接其他服务器会立即打断本次重试。",
                ),
            ),
            Connection::Connecting => (
                crate::i18n::tr("正在连接"),
                crate::i18n::tr("正在与服务器建立加密连接。也可直接连接其他服务器以打断当前尝试。"),
            ),
            Connection::Trust(_) | Connection::Changed { .. } => (
                crate::i18n::tr("确认服务器身份"),
                crate::i18n::tr("请和服主核对下方的服务器指纹。"),
            ),
            _ => (
                crate::i18n::tr("连接服务器"),
                crate::i18n::tr("输入服务器地址，选择队友看到的昵称。"),
            ),
        };
        column()
            .id("connection")
            .flex_1()
            .min_h_0()
            .min_w_0()
            .smooth_list(self,"connection",cx)
            .test_support()
            .bg(rgb(WASH))
            .items_center()
            .p_5()
            .child(
                column()
                    .w_full()
                    .max_w(px(610.))
                    .min_w_0()
                    .gap_4()
                    .child(
                        row()
                            .gap_3()
                            .pt_4()
                            .pb_2()
                            .child(app_icon(48., scale))
                            .child(
                                column()
                                    .min_w_0()
                                    .flex_1()
                                    .gap_1()
                                    .child(
                                        div()
                                            .text_size(px(24.))
                                            .font_weight(FontWeight::BOLD)
                                            .child(title),
                                    )
                                    .child(secondary(description)),
                            ),
                    )
                    .child(
                        card()
                            .child(field_view(
                                crate::i18n::tr("服务器地址"),
                                Input::new(&self.fields.address).disabled(locked),
                            ))
                            .child(field_view(
                                crate::i18n::tr("昵称"),
                                Input::new(&self.fields.name).disabled(locked),
                            ))
                            .child(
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
                                            .child(if has_saved_pw {
                                                row()
                                                    .gap_1p5()
                                                    .child(badge(
                                                        crate::i18n::tr("已保存密码 · 留空自动使用"),
                                                        GREEN,
                                                        GREEN_BG,
                                                    ))
                                                    .children(clear_addr.map(|addr| {
                                                        action(
                                                            "clear-connect-saved-password",
                                                            crate::i18n::tr("清除"),
                                                            Look::Ghost,
                                                            cx,
                                                            move |this, _, _| {
                                                                if this.remove_saved_password(&addr)
                                                                {
                                                                    this.inform(
                                                                        crate::i18n::tr("已清除该服务器的已保存密码")
                                                                            .into(),
                                                                    );
                                                                }
                                                            },
                                                        )
                                                        .small()
                                                        .disabled(locked)
                                                    }))
                                            } else {
                                                row().child(secondary(
                                                    if self
                                                        .profile
                                                        .preferences
                                                        .save_server_passwords
                                                    {
                                                        crate::i18n::tr("连接成功后自动保存")
                                                    } else {
                                                        crate::i18n::tr("自动保存已关闭")
                                                    },
                                                ))
                                            }),
                                    )
                                    .child(
                                        Input::new(&self.fields.connect_password).disabled(locked),
                                    ),
                            )
                            .child(
                                row()
                                    .gap_2()
                                    .flex_wrap()
                                    .child(
                                        action(
                                            "connect",
                                            crate::i18n::tr("连接"),
                                            Look::Primary,
                                            cx,
                                            |this, w, cx| this.connect_fields(w, cx),
                                        )
                                        .icon(IconName::LogIn)
                                        .disabled(locked),
                                    )
                                    .children(self.is_attempting_connection().then(|| {
                                        action(
                                            "cancel-connection",
                                            crate::i18n::tr("取消连接"),
                                            Look::Outline,
                                            cx,
                                            |this, w, cx| this.disconnect(w, cx),
                                        )
                                    }))
                                    .children(online.then(|| {
                                        action(
                                            "return-connection",
                                            crate::i18n::tr("返回服务器"),
                                            Look::Soft,
                                            cx,
                                            |this, _, _| this.open_community(),
                                        )
                                    })),
                            )
                            .children(
                                (!matches!(self.connection, Connection::Idle | Connection::Online))
                                    .then(|| self.connection_detail(cx)),
                            ),
                    )
                    .child(self.device_check(cx))
                    .children((!self.profile.bookmarks.is_empty()).then(|| {
                        card()
                            .gap_2()
                            .child(section_title(IconName::Bookmark, crate::i18n::tr("服务器书签")))
                            .children(self.profile.bookmarks.iter().enumerate().map(
                                |(index, bookmark)| {
                                    let shortcut = bookmark.clone();
                                    let current =
                                        online && self.profile.address == bookmark.address;
                                    let attempting_this = self.is_attempting_connection()
                                        && self.profile.address == bookmark.address;
                                    let saved_pw = self.has_saved_password(&bookmark.address);
                                    let subtitle = if saved_pw {
                                        localized!("{} · 已保存密码","{} · Password saved", bookmark.address)
                                    } else {
                                        bookmark.address.clone()
                                    };
                                    row()
                                        .gap_2()
                                        .justify_between()
                                        .p_2()
                                        .bg(rgb(WASH))
                                        .rounded_md()
                                        .child(
                                            column()
                                                .flex_1()
                                                .min_w_0()
                                                .child(
                                                    div()
                                                        .truncate()
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .child(bookmark.name.clone()),
                                                )
                                                .child(secondary(subtitle).truncate()),
                                        )
                                        .child(if current {
                                            action(
                                                ("book", index),
                                                crate::i18n::tr("返回"),
                                                Look::Soft,
                                                cx,
                                                |this, _, _| this.open_community(),
                                            )
                                            .small()
                                        } else if attempting_this {
                                            action(
                                                ("book", index),
                                                crate::i18n::tr("取消"),
                                                Look::Outline,
                                                cx,
                                                |this, w, cx| this.disconnect(w, cx),
                                            )
                                            .small()
                                        } else if !online {
                                            action(
                                                ("book", index),
                                                crate::i18n::tr("连接"),
                                                Look::Ghost,
                                                cx,
                                                move |this, w, cx| {
                                                    this.connect_bookmark(&shortcut, w, cx)
                                                },
                                            )
                                            .small()
                                            .disabled(self.backup_busy)
                                        } else {
                                            action(
                                                ("book", index),
                                                crate::i18n::tr("查看"),
                                                Look::Ghost,
                                                cx,
                                                move |this, w, cx| {
                                                    this.open_server_preview(&shortcut, w, cx)
                                                },
                                            )
                                            .small()
                                        })
                                },
                            ))
                    })),
            )
    }

    fn device_check(&self, cx: &Context<Self>) -> Div {
        let input = self.status.input_error.is_none();
        let output = self.status.output_error.is_none();
        let mode = match self.profile.preferences.voice_mode {
            VoiceMode::PushToTalk => {
                localized!("按住 {} 说话", "Hold {} to talk", key_name(self.key()))
            }
            VoiceMode::VoiceActivation => crate::i18n::tr("语音激活").into(),
            VoiceMode::Continuous => crate::i18n::tr("持续传输").into(),
        };
        card()
            .gap_3()
            .child(
                row()
                    .justify_between()
                    .gap_2()
                    .child(section_title(
                        IconName::AudioLines,
                        crate::i18n::tr("通话设备"),
                    ))
                    .child(
                        action(
                            "connection-test-tone",
                            crate::i18n::tr("播放测试音"),
                            Look::Soft,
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
                        crate::i18n::tr("麦克风"),
                        IconName::Mic,
                        SettingsPage::Input,
                        input,
                        if self.mic_muted {
                            crate::i18n::tr("已静音").into()
                        } else {
                            mode
                        },
                    ),
                    (
                        "output-check",
                        crate::i18n::tr("耳机与扬声器"),
                        IconName::Headphones,
                        SettingsPage::Output,
                        output,
                        if self.deafened {
                            crate::i18n::tr("已静音").into()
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
                    row()
                        .gap_2()
                        .pt_2()
                        .border_t_1()
                        .border_color(rgb(LINE))
                        .child(icon(glyph, if ok { GREEN } else { RED }, 16.))
                        .child(div().min_w_0().truncate().flex_1().child(label))
                        .child(
                            secondary(if ok {
                                detail
                            } else {
                                crate::i18n::tr("设备不可用").into()
                            })
                            .text_color(rgb(if ok {
                                MUTED
                            } else {
                                RED
                            })),
                        )
                        .child(
                            action(
                                id,
                                crate::i18n::tr("设置"),
                                Look::Ghost,
                                cx,
                                move |this, _, _| this.open_settings(page),
                            )
                            .small(),
                        )
                }),
            )
    }

    fn connection_detail(&self, cx: &Context<Self>) -> AnyElement {
        match &self.connection {
            Connection::Idle | Connection::Online => div().into_any_element(),
            Connection::Connecting => {
                info_box(crate::i18n::tr("正在建立加密连接"), None, false).into_any_element()
            }
            Connection::Retry(reason) => info_box(
                crate::i18n::tr("正在重试连接"),
                Some(crate::i18n::system(reason)),
                true,
            )
            .into_any_element(),
            Connection::Failed(reason) => info_box(
                crate::i18n::tr("连接已关闭"),
                Some(crate::i18n::system(reason)),
                true,
            )
            .into_any_element(),
            Connection::Trust(pin) => {
                let presented = pin.clone();
                info_box(
                    crate::i18n::tr("核对服务器指纹"),
                    Some(crate::i18n::tr("请与服主控制台显示的 SHA-256 指纹核对后继续。").into()),
                    false,
                )
                .child(fingerprint(crate::i18n::tr("收到的指纹"), pin, cx))
                .child(action(
                    "trust",
                    crate::i18n::tr("已核对，信任并连接"),
                    Look::Primary,
                    cx,
                    move |this, _, _| this.trust(presented.clone()),
                ))
                .into_any_element()
            }
            Connection::Changed { expected, received } => {
                let presented = received.clone();
                info_box(
                    crate::i18n::tr("服务器指纹已变更"),
                    Some(crate::i18n::tr("自动重连已暂停。请向服主核实证书是否已更换。").into()),
                    true,
                )
                .child(fingerprint(crate::i18n::tr("原指纹"), expected, cx))
                .child(fingerprint(crate::i18n::tr("新指纹"), received, cx))
                .child(action(
                    "replace-pin",
                    crate::i18n::tr("已核对，使用新指纹"),
                    Look::Danger,
                    cx,
                    move |this, _, _| this.trust(presented.clone()),
                ))
                .into_any_element()
            }
        }
    }

    fn navigation(&self, width: f32, cx: &Context<Self>) -> Div {
        let narrow = width < if crate::i18n::english() { 380. } else { 302. };
        let state = self.snapshot.as_ref().expect("online workspace");
        let filtered = filtered_rooms(state, &self.filter, |id| self.shows_channel_members(id));
        let online = state.members.len();
        let channels = state
            .channels
            .iter()
            .filter(|v| !v.channel.category)
            .count();
        let header = localized!(
            "{}，{online} 人在线，{channels} 个频道",
            "{}, {online} online, {channels} channels",
            state.server
        );
        let header_model = cx.weak_entity();
        let tree_model = cx.weak_entity();
        column()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .bg(rgb(CLOUD))
            .child(
                column()
                    .id("server-heading")
                    .flex_shrink_0()
                    .px_3()
                    .py_2()
                    .children(narrow.then(|| {
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::BOLD)
                            .truncate()
                            .child(state.server.clone())
                    }))
                    .child(
                        row()
                            .gap_1()
                            .children((!narrow).then(|| {
                                row()
                                    .size(px(30.))
                                    .flex_shrink_0()
                                    .justify_center()
                                    .rounded_md()
                                    .bg(rgb(PAPER))
                                    .child(icon(IconName::Network, BLUE, 16.))
                            }))
                            .child({
                                let counts = if narrow {
                                    localized!(
                                        "{online} 人在线 · {channels} 频道",
                                        "{online} online · {channels} ch."
                                    )
                                } else {
                                    localized!(
                                        "{online} 人在线 · {channels} 个频道",
                                        "{online} online · {channels} channels"
                                    )
                                };
                                column()
                                    .flex_1()
                                    .min_w_0()
                                    .children((!narrow).then(|| {
                                        div()
                                            .text_size(px(14.))
                                            .font_weight(FontWeight::BOLD)
                                            .truncate()
                                            .child(state.server.clone())
                                    }))
                                    .child(secondary(counts).truncate())
                            })
                            .child(icon_action(
                                "contacts-button",
                                crate::i18n::tr("本机联系人 · Ctrl + K"),
                                IconName::Star,
                                self.has_subwindow(&SubWindowKey::Contacts),
                                cx,
                                |this, _, cx| this.open_contacts_window(cx),
                            ))
                            .child(menus::server_button(cx)),
                    )
                    .role(gpui_kit::Role::Group)
                    .aria_label(header.clone())
                    .tooltip(move |w, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(header.clone()).build(w, cx)
                    })
                    .test_support()
                    .context_menu(move |menu, _, cx| menus::server_menu(menu, &header_model, cx)),
            )
            .children(state.tools.as_ref().map(|tools| {
                let unread =
                    !tools.announcement.is_empty() && self.read_announcement != tools.announcement;
                row()
                    .px_3()
                    .pb_2()
                    .gap_1()
                    .flex_shrink_0()
                    .child({
                        let active = unread || self.has_subwindow(&SubWindowKey::Bulletin);
                        let label = if unread {
                            crate::i18n::tr("有新公告")
                        } else {
                            crate::i18n::tr("服务器公告")
                        };
                        if narrow {
                            icon_action(
                                "bulletin-button",
                                label,
                                IconName::Megaphone,
                                active,
                                cx,
                                |this, _, cx| this.open_bulletin_window(cx),
                            )
                        } else {
                            action(
                                "bulletin-button",
                                crate::i18n::tr("公告"),
                                if active { Look::Soft } else { Look::Ghost },
                                cx,
                                |this, _, cx| this.open_bulletin_window(cx),
                            )
                            .icon(IconName::Megaphone)
                            .tooltip(label)
                            .accessibility_label(label)
                            .small()
                            .flex_1()
                            .min_w_0()
                        }
                    })
                    .child({
                        let active = self.has_whisper_targets()
                            || self.has_subwindow(&SubWindowKey::VoiceList);
                        if narrow {
                            icon_action(
                                "voice-list-button",
                                crate::i18n::tr("喊话"),
                                IconName::Radio,
                                active,
                                cx,
                                |this, _, cx| this.open_voice_list_window(cx),
                            )
                        } else {
                            action(
                                "voice-list-button",
                                crate::i18n::tr("喊话"),
                                if active { Look::Soft } else { Look::Ghost },
                                cx,
                                |this, _, cx| this.open_voice_list_window(cx),
                            )
                            .icon(IconName::Radio)
                            .small()
                            .flex_1()
                            .min_w_0()
                        }
                    })
                    .children(narrow.then(|| div().flex_1()))
                    .children(self.can_search().then(|| {
                        icon_action(
                            "search-history",
                            crate::i18n::tr("搜索文字频道记录 · Ctrl + F"),
                            IconName::Search,
                            self.has_subwindow(&SubWindowKey::Search),
                            cx,
                            |this, _, cx| this.open_search_window(cx),
                        )
                    }))
            }))
            .child(
                div()
                    .flex_shrink_0()
                    .px_3()
                    .pb_2()
                    .child(Input::new(&self.fields.filter).small().cleanable(true)),
            )
            .child(
                row()
                    .flex_shrink_0()
                    .h(px(30.))
                    .px_3()
                    .gap_2()
                    .child(secondary(crate::i18n::tr("频道")).font_weight(FontWeight::BOLD))
                    .child(div().flex_1())
                    .children(self.admin().then(|| {
                        if narrow {
                            return icon_action(
                                "new-room",
                                crate::i18n::tr("新建频道"),
                                IconName::Plus,
                                false,
                                cx,
                                |this, w, cx| this.edit_room(None, None, w, cx),
                            );
                        }
                        action(
                            "new-room",
                            crate::i18n::tr("新建频道"),
                            Look::Soft,
                            cx,
                            |this, w, cx| this.edit_room(None, None, w, cx),
                        )
                        .icon(IconName::Plus)
                        .small()
                    }))
                    .children(
                        (self.admin() && self.channel_management_supported()).then(|| {
                            icon_action(
                                "new-channel-group",
                                crate::i18n::tr("新建频道分组"),
                                IconName::FolderPlus,
                                false,
                                cx,
                                |this, w, cx| {
                                    this.new_channel_group(w, cx);
                                },
                            )
                        }),
                    )
                    .children((!self.admin()).then(|| {
                        action(
                            "channel-permissions",
                            crate::i18n::tr("管理权限"),
                            Look::Ghost,
                            cx,
                            |this, _, cx| {
                                this.open_server_settings(cx);
                            },
                        )
                        .tooltip(crate::i18n::tr("创建、排序和删除频道需要管理员或服主权限"))
                        .small()
                    })),
            )
            .child(
                column()
                    .id("tree-scroll")
                    .flex_1()
                    .min_h_0()
                    .smooth_list(self, "tree-scroll", cx)
                    .px_2()
                    .pb_2()
                    .child(
                        column().gap_0p5().track_focus(&self.tree_focus).children(
                            state
                                .channels
                                .iter()
                                .filter(|item| {
                                    item.channel.parent.is_none()
                                        && filtered
                                            .as_ref()
                                            .is_none_or(|ids| ids.contains(&item.channel.id))
                                })
                                .map(|item| {
                                    self.channel_tree(state, item, 0, filtered.as_ref(), cx)
                                }),
                        ),
                    )
                    .children(filtered.as_ref().filter(|ids| ids.is_empty()).map(|_| {
                        secondary(crate::i18n::tr("没有匹配的频道或成员"))
                            .px_2()
                            .py_3()
                    }))
                    .children(
                        (self.admin() && self.tools().is_some() && filtered.is_none()).then(|| {
                            let active_root = cx.has_active_drag()
                                && self.channel_drop == Some(ChannelDropZone::RootEnd);
                            div()
                                .id("tree-root-drop")
                                .test_support()
                                .flex_1()
                                .min_h(px(36.))
                                .relative()
                                .mt_1()
                                .rounded_md()
                                .when(active_root, |el| {
                                    el.bg(rgb(BLUE_BG)).child(drop_insert_line(true)).child(
                                        row()
                                            .px_2()
                                            .py_1()
                                            .gap_1()
                                            .child(icon(IconName::ArrowDown, BLUE, 12.))
                                            .child(
                                                div()
                                                    .text_size(px(11.))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(rgb(BLUE))
                                                    .child(crate::i18n::tr("释放以移到顶级末尾")),
                                            ),
                                    )
                                })
                                .on_drag_move::<TreeDrag>(cx.listener(
                                    |this, event: &DragMoveEvent<TreeDrag>, _, cx| {
                                        let TreeDrag::Room(dragged, _) = event.drag(cx) else {
                                            return;
                                        };
                                        let inside = event.bounds.contains(&event.event.position);
                                        if inside {
                                            let next = this
                                                .valid_room_drop(*dragged, ChannelDropZone::RootEnd)
                                                .then_some(ChannelDropZone::RootEnd);
                                            if this.channel_drop != next {
                                                this.channel_drop = next;
                                                cx.notify();
                                            }
                                        } else if this.channel_drop
                                            == Some(ChannelDropZone::RootEnd)
                                        {
                                            this.channel_drop = None;
                                            cx.notify();
                                        }
                                    },
                                ))
                                .on_drop(cx.listener(|this, drag: &TreeDrag, _, cx| {
                                    if let TreeDrag::Room(id, _) = drag {
                                        this.drop_room_at(*id, ChannelDropZone::RootEnd);
                                    } else {
                                        this.channel_drop = None;
                                    }
                                    cx.notify();
                                }))
                        }),
                    )
                    .context_menu(move |menu, _, cx| menus::server_menu(menu, &tree_model, cx)),
            )
            .children(self.direct_navigation(cx))
    }

    fn direct_navigation(&self, cx: &Context<Self>) -> Option<Div> {
        let mut peers: Vec<(MemberId, String)> = self
            .private
            .iter()
            .map(|(id, thread)| (id.clone(), thread.name.clone()))
            .collect();
        for letter in &self.letters {
            if !peers.iter().any(|(id, _)| id == &letter.sender) {
                peers.push((letter.sender.clone(), letter.name.clone()));
            }
        }
        (!peers.is_empty()).then(|| {
            column()
                .flex_shrink_0()
                .border_t_1()
                .border_color(rgb(LINE))
                .pt_2()
                .pb_2()
                .gap_1()
                .child(
                    secondary(crate::i18n::tr("私聊"))
                        .px_3()
                        .font_weight(FontWeight::BOLD),
                )
                .child(
                    column()
                        .id("direct-navigation")
                        .max_h(px(132.))
                        .smooth_list(self, "direct-navigation", cx)
                        .px_2()
                        .gap_1()
                        .children(peers.into_iter().map(|(id, name)| {
                            let peer = id.clone();
                            let active = self.panel == Panel::Chat
                                && self.private_active.as_ref() == Some(&id);
                            let unread = self.direct_unread_for(&id);
                            let online = self.member(&id).is_some();
                            let title = if name.is_empty() {
                                self.peer_display_name(&id)
                            } else {
                                name
                            };
                            Button::new(SharedString::from(format!("private-nav-{id}")))
                                .ghost()
                                .small()
                                .w_full()
                                .justify_start()
                                .when(active, |button| button.secondary())
                                .accessibility_label(if unread == 0 {
                                    title.clone()
                                } else {
                                    localized!("{}，{} 条未读", "{}, {} unread", title, unread)
                                })
                                .tooltip(title.clone())
                                .child(
                                    row()
                                        .w_full()
                                        .min_w_0()
                                        .gap_2()
                                        .child(icon(
                                            IconName::MessagesSquare,
                                            if online { BLUE } else { DIM },
                                            15.,
                                        ))
                                        .child(div().min_w_0().flex_1().truncate().child(title))
                                        .children((unread > 0).then(|| unread_pill(unread))),
                                )
                                .on_click(cx.listener(move |this, _, w, cx| {
                                    this.open_direct(peer.clone(), w, cx);
                                    cx.notify();
                                }))
                        })),
                )
        })
    }

    fn channel_tree(
        &self,
        state: &Snapshot,
        item: &ChannelView,
        depth: usize,
        filtered: Option<&HashSet<ChannelId>>,
        cx: &Context<Self>,
    ) -> Div {
        let room = item.channel.id;
        let subscribed = self.shows_channel_members(room);
        let people = state
            .members
            .iter()
            .filter(|member| subscribed && member.room == Some(room));
        let count = people.clone().count();
        let current = state.room == Some(room);
        let selected = self.selected == Some(room) && self.private_active.is_none();
        let collapsed = filtered.is_none() && self.collapsed.contains(&room);
        let channel_match =
            filtered.is_none() || item.channel.name.to_lowercase().contains(&self.filter);
        let people = people
            .filter(|member| channel_match || member.name.to_lowercase().contains(&self.filter));
        let children = state.channels.iter().filter(|child| {
            child.channel.parent == Some(room)
                && filtered.is_none_or(|rooms| rooms.contains(&child.channel.id))
        });
        let visible_people = people.clone().count();
        let visible_children = children.clone().count();
        let has_children = visible_people + visible_children > 0;
        let indent = tree_indent(depth);
        let child_indent = tree_indent(depth + 1);
        let category = item.channel.category;
        let actively_reading = selected
            && self.private_active.is_none()
            && self.panel == Panel::Chat
            && self.focused
            && self.new_below == 0
            && self.text_ready == Some(room);
        let unread = if actively_reading {
            0
        } else {
            state
                .unread
                .iter()
                .find(|s| s.channel == room)
                .map_or(0, |s| s.unread)
                + self.files.unread.get(&room).copied().unwrap_or_default()
        };
        let compact = self.profile.preferences.compact;
        let kind = if category {
            crate::i18n::tr("频道分组")
        } else if item.channel.text_only && crate::i18n::english() {
            "Text channel"
        } else if item.channel.text_only {
            crate::i18n::tr("文字频道")
        } else {
            crate::i18n::tr("语音频道")
        };
        let mut label = format!("{kind} · {}", item.channel.name);
        if current {
            label.push_str(&localized!(" · 通话中", " · In call"));
        }
        if selected {
            label.push_str(&localized!(" · 已选择", " · Selected"));
        }
        if unread > 0 {
            label.push_str(&localized!(" · {unread} 条未读", " · {unread} unread"));
        }
        let room_height = channel_row_height(compact, category);
        let member_height = if compact { 23. } else { 27. };
        let background = if selected {
            BLUE_BG
        } else if current {
            TREE_CURRENT
        } else if category {
            TREE_GROUP
        } else {
            CLOUD
        };
        let can_join = item.can_join;
        let count_text = if item.channel.capacity > 0 {
            format!("{count}/{}", item.channel.capacity)
        } else {
            count.to_string()
        };
        let drop_zone = cx.has_active_drag().then_some(self.channel_drop).flatten();
        let drop_before = drop_zone == Some(ChannelDropZone::Before(room));
        let drop_into = drop_zone == Some(ChannelDropZone::Into(room));
        let drop_after = drop_zone == Some(ChannelDropZone::After(room));
        let accepts_user_drop = !category && !item.channel.text_only;
        let model = cx.weak_entity();
        column()
            .child(
                row()
                    .gap_1()
                    .pl(px(indent))
                    .child(if has_children {
                        let label = if collapsed {
                            crate::i18n::tr("展开")
                        } else {
                            crate::i18n::tr("折叠")
                        };
                        Button::new(("expand-room", room as usize))
                            .ghost()
                            .p_0()
                            .size(px(22.))
                            .flex_shrink_0()
                            .disabled(filtered.is_some())
                            .accessibility_label(localized!(
                                "{label}{}",
                                "{label} {}",
                                item.channel.name
                            ))
                            .icon(icon(
                                if collapsed {
                                    IconName::ChevronRight
                                } else {
                                    IconName::ChevronDown
                                },
                                if category { BLUE } else { DIM },
                                13.,
                            ))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if this.collapsed.remove(&room) {
                                    let enabled = this.profile.preferences.page_animations;
                                    this.motion.note_room_expanded(room, enabled);
                                } else {
                                    this.collapsed.insert(room);
                                    this.motion.note_room_collapsed(room);
                                }
                                cx.notify();
                            }))
                            .into_any_element()
                    } else {
                        div().size(px(22.)).flex_shrink_0().into_any_element()
                    })
                    .child(
                        row()
                            .id(("room", room as usize))
                            .role(gpui_kit::Role::Button)
                            .aria_label(label)
                            .accessibility_id(format!("channel-{room}"))
                            .focusable()
                            .tab_stop(true)
                            .focus(|style| style.border_1().border_color(rgb(BLUE)))
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .gap_2()
                            .h(px(room_height))
                            .px_2()
                            .rounded_md()
                            .cursor_pointer()
                            .bg(rgb(if drop_into { 0xc2dcff } else { background }))
                            .when(drop_into, |row| row.border_1().border_color(rgb(BLUE)))
                            .hover(|style| style.bg(rgb(BLUE_BG)))
                            .when(
                                self.admin() && self.tools().is_some() && filtered.is_none(),
                                |row| {
                                    row.on_drag(
                                        TreeDrag::Room(room, item.channel.name.clone()),
                                        |drag, _, _, cx| cx.new(|_| drag.clone()),
                                    )
                                },
                            )
                            .on_drag_move::<TreeDrag>(cx.listener(
                                move |this, event: &DragMoveEvent<TreeDrag>, _, cx| {
                                    let dragged = match event.drag(cx) {
                                        TreeDrag::Room(id, _) => *id,
                                        TreeDrag::User(_, _) => {
                                            if this.channel_drop.take().is_some() {
                                                cx.notify();
                                            }
                                            return;
                                        }
                                    };
                                    if !event.bounds.contains(&event.event.position) {
                                        if matches!(
                                            this.channel_drop,
                                            Some(
                                                ChannelDropZone::Before(r)
                                                    | ChannelDropZone::Into(r)
                                                    | ChannelDropZone::After(r)
                                            ) if r == room
                                        ) {
                                            this.channel_drop = None;
                                            cx.notify();
                                        }
                                        return;
                                    }
                                    let height = f32::from(event.bounds.size.height).max(1.0);
                                    let rel_y =
                                        (f32::from(event.event.position.y - event.bounds.top())
                                            / height)
                                            .clamp(0.0, 1.0);
                                    let can_nest = this.can_nest_channel(dragged, room);
                                    let zone = if can_nest {
                                        if rel_y < 0.28 {
                                            ChannelDropZone::Before(room)
                                        } else if rel_y > 0.72 {
                                            ChannelDropZone::After(room)
                                        } else {
                                            ChannelDropZone::Into(room)
                                        }
                                    } else if rel_y < 0.5 {
                                        ChannelDropZone::Before(room)
                                    } else {
                                        ChannelDropZone::After(room)
                                    };
                                    let next = this.valid_room_drop(dragged, zone).then_some(zone);
                                    if this.channel_drop != next {
                                        this.channel_drop = next;
                                        cx.notify();
                                    }
                                },
                            ))
                            .when(accepts_user_drop && drop_zone.is_none(), |row| {
                                row.drag_over::<TreeDrag>(|style, _, _, _| {
                                    style.bg(rgb(0xc2dcff)).border_1().border_color(rgb(BLUE))
                                })
                            })
                            .on_drop(cx.listener(move |this, drag: &TreeDrag, w, cx| {
                                this.drop_on_room(drag, room, w, cx);
                                cx.notify();
                            }))
                            .children(drop_before.then(|| drop_insert_line(true)))
                            .children(drop_after.then(|| drop_insert_line(false)))
                            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                                this.tree_focus.focus(window, cx);
                                this.select_channel(room, window, cx);
                                if event.click_count() >= 2 && can_join {
                                    this.join(room, window, cx);
                                }
                                cx.notify();
                            }))
                            .child(icon(
                                if category {
                                    if collapsed || !has_children {
                                        IconName::Folder
                                    } else {
                                        IconName::FolderOpen
                                    }
                                } else if item.channel.text_only && item.can_join {
                                    IconName::Hash
                                } else if item.can_join && !self.locked(room) {
                                    IconName::Volume2
                                } else {
                                    IconName::LockKeyhole
                                },
                                if current {
                                    GREEN
                                } else if category || selected {
                                    BLUE
                                } else {
                                    DIM
                                },
                                15.,
                            ))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .truncate()
                                    .when(current || category, |this| {
                                        this.font_weight(FontWeight::BOLD)
                                    })
                                    .child(item.channel.name.clone()),
                            )
                            .children(
                                drop_into.then(|| badge(crate::i18n::tr("放入子级"), BLUE, PAPER)),
                            )
                            .children((!drop_into && current).then(|| dot(GREEN, 7.)))
                            .children((!drop_into && unread > 0).then(|| {
                                unread_pill(usize::from(unread))
                                    .id(("room-unread", room as usize))
                                    .test_support()
                            }))
                            .children(
                                (!drop_into
                                    && !category
                                    && !item.channel.text_only
                                    && (!subscribed || count > 0 || item.channel.capacity > 0))
                                    .then(|| {
                                        if subscribed {
                                            secondary(count_text)
                                                .min_w(px(15.))
                                                .text_align(TextAlign::Right)
                                                .into_any_element()
                                        } else {
                                            icon(IconName::BellOff, DIM, 13.).into_any_element()
                                        }
                                    }),
                            )
                            .test_support()
                            .context_menu(move |menu, window, cx| {
                                menus::channel_menu(menu, &model, room, window, cx)
                            }),
                    ),
            )
            .children((!collapsed).then(|| {
                let branch_anim = self
                    .motion
                    .expanded_revision(room, self.profile.preferences.page_animations);
                let branch = column()
                    .children((visible_people > 0).then(|| {
                        column()
                            .relative()
                            .children(
                                (visible_children > 0 && child_indent > indent)
                                    .then(|| tree_stem(indent + 11.).bottom_0()),
                            )
                            .children(people.enumerate().map(|(index, member)| {
                                tree_branch(
                                    self.member_row(member, &state.me, indent + 47., cx),
                                    indent + 39.,
                                    8.,
                                    member_height,
                                    index + 1 == visible_people,
                                )
                            }))
                    }))
                    .children(children.enumerate().map(|(index, child)| {
                        let entry = self.channel_tree(state, child, depth + 1, filtered, cx);
                        if child_indent > indent {
                            tree_branch(
                                entry,
                                indent + 11.,
                                (child_indent - indent - 4.).max(2.),
                                channel_row_height(compact, child.channel.category),
                                index + 1 == visible_children,
                            )
                        } else {
                            entry
                        }
                    }));
                animate_slide_down(
                    branch,
                    branch_anim.map(|rev| (SharedString::from(format!("tree-expand-{room}")), rev)),
                    6.,
                )
            }))
    }

    fn member_row(
        &self,
        member: &Member,
        me: &str,
        indent: f32,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let mine = member.id == me;
        let talking = if mine {
            self.status.transmitting
        } else {
            self.status.speakers.contains(&member.voice_id)
        };
        let open = member.id.clone();
        let subject = open.clone();
        let model = cx.weak_entity();
        let selected = if mine {
            self.has_subwindow(&SubWindowKey::Member(member.id.clone()))
        } else {
            self.private_active.as_deref() == Some(member.id.as_str())
        };
        let disabled = member.server_muted
            || member.mic_muted
            || member.deafened
            || self.locally_muted(&member.id);
        let icon_name = if talking {
            IconName::AudioLines
        } else if member.deafened {
            IconName::VolumeX
        } else if disabled {
            IconName::MicOff
        } else {
            IconName::UserRound
        };
        row()
            .id(SharedString::from(format!("member-{}", member.id)))
            .role(gpui_kit::Role::Button)
            .aria_label(format!("{} · {}", member.name, member_caption(member)))
            .accessibility_id(format!("member-{}", member.id))
            .focusable()
            .tab_stop(true)
            .focus(|style| style.border_1().border_color(rgb(BLUE)))
            .gap_2()
            .h(px(if self.profile.preferences.compact {
                23.
            } else {
                27.
            }))
            .ml(px(indent))
            .pl_1()
            .pr_2()
            .rounded_md()
            .bg(rgb(if selected { BLUE_BG } else { CLOUD }))
            .hover(|style| style.bg(rgb(0xe4ecf8)))
            .cursor_pointer()
            .when(mine || self.can_manage(member), |row| {
                row.on_drag(
                    TreeDrag::User(member.voice_id, member.name.clone()),
                    |drag, _, _, cx| cx.new(|_| drag.clone()),
                )
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                if mine {
                    this.show_member(open.clone(), cx);
                } else {
                    this.open_direct(open.clone(), window, cx);
                }
                cx.notify();
            }))
            .child(if talking {
                speaking_bars(
                    SharedString::from(format!("tree-wave-{}", member.id)),
                    GREEN,
                    self.profile.preferences.page_animations,
                )
            } else if disabled {
                icon(icon_name, DIM, 14.).into_any_element()
            } else {
                self.avatars
                    .image(member, 14.)
                    .unwrap_or_else(|| icon(icon_name, DIM, 14.).into_any_element())
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(13.))
                    .child(member.name.clone()),
            )
            .children(
                self.tools()
                    .filter(|t| t.priority.contains(&member.voice_id))
                    .map(|_| icon(IconName::Megaphone, BLUE, 13.)),
            )
            .children(
                self.tools()
                    .filter(|t| t.commanders.contains(&member.voice_id))
                    .map(|_| icon(IconName::Radio, GREEN, 13.)),
            )
            .children(
                self.contact(&member.id)
                    .filter(|c| c.favorite)
                    .map(|_| icon(IconName::Star, 0x966000, 13.)),
            )
            .children(mine.then(|| secondary(crate::i18n::tr("我"))))
            .children(
                member
                    .away
                    .is_some()
                    .then(|| badge(crate::i18n::tr("离开"), MUTED, 0xe2e7ef).py_0()),
            )
            .children(
                self.voice_requests
                    .contains_key(&member.id)
                    .then(|| icon(IconName::Hand, BLUE, 13.)),
            )
            .test_support()
            .context_menu(move |menu, w, cx| menus::member_menu(menu, &model, &subject, w, cx))
    }

    fn voice_status_summary(&self) -> Option<(String, u32)> {
        let room = self.current_room().and_then(|id| self.channel(id))?;
        let muted = self.me().is_some_and(|me| me.server_muted);
        let summary = if self.status.mic_test.active() {
            (crate::i18n::tr("语音测试 · 仅本机").into(), BLUE)
        } else if self.status.transmitting && !self.mic_muted && !self.deafened {
            if self.status.whispering {
                (crate::i18n::tr("正在喊话").into(), BLUE)
            } else {
                (crate::i18n::tr("正在发言").into(), GREEN)
            }
        } else if muted {
            (crate::i18n::tr("服务端禁麦").into(), RED)
        } else if self.deafened {
            (crate::i18n::tr("耳机已静音").into(), RED)
        } else if self.mic_muted {
            (crate::i18n::tr("麦克风已静音").into(), RED)
        } else if self.status.input_error.is_some() && !self.status.sharing.ready {
            (crate::i18n::tr("麦克风不可用").into(), RED)
        } else if !room.can_speak {
            (crate::i18n::tr("无发言权限").into(), RED)
        } else {
            let caption = match self.profile.preferences.voice_mode {
                VoiceMode::PushToTalk => {
                    localized!("按住 {} 说话", "Hold {} to talk", key_name(self.key()))
                }
                VoiceMode::VoiceActivation => crate::i18n::tr("语音激活").into(),
                VoiceMode::Continuous => crate::i18n::tr("持续传输").into(),
            };
            (caption, MUTED)
        };
        Some(summary)
    }

    fn speaking_avatar(
        &self,
        member: &Member,
        size: f32,
        speaking: bool,
        whispering: bool,
        anim: bool,
    ) -> AnyElement {
        let ring = if whispering { BLUE } else { GREEN };
        let inner = row()
            .p(px(2.))
            .rounded_full()
            .border_2()
            .border_color(if speaking {
                rgb(ring)
            } else {
                rgba(0x0000_0000)
            })
            .child(self.avatars.member(member, size));
        if speaking && anim {
            inner
                .with_animation(
                    "self-speaking-ring",
                    Animation::new(Duration::from_millis(760))
                        .repeat_synced()
                        .with_max_fps(24.)
                        .with_easing(pulsating_between(0.76, 1.0)),
                    |el, alpha| el.opacity(alpha),
                )
                .into_any_element()
        } else {
            inner.into_any_element()
        }
    }

    fn voice_tile(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let (state, state_color, connecting) = match self.connection {
            Connection::Online => {
                self.current_room()?;
                (crate::i18n::tr("语音已连接"), GREEN, false)
            }
            Connection::Connecting => (crate::i18n::tr("正在连接服务器"), BLUE, true),
            Connection::Retry(_) => (crate::i18n::tr("正在重新连接"), RED, true),
            _ => return None,
        };
        let anim = self.profile.preferences.page_animations;
        let room = self.current_room().and_then(|id| self.channel(id));
        let active_talk =
            room.is_some() && self.status.transmitting && !self.mic_muted && !self.deafened;
        let whispering = active_talk && self.status.whispering;
        let (pill_bg, pill_border) = if whispering {
            (0xeef4ff, 0x82aef7)
        } else if active_talk {
            (0xebf9f3, 0x6ec9a8)
        } else if connecting {
            (WASH, 0xc9d9ec)
        } else {
            (PAPER, 0xc7dfd6)
        };
        let indicator = if active_talk {
            speaking_bars(
                "call-pill-wave",
                if whispering { BLUE } else { GREEN },
                anim,
            )
        } else {
            status_dot("call-pill-dot", state_color, 7., connecting, anim)
        };
        let room_slot = if let Some(room) = room {
            let name = &room.channel.name;
            Button::new("current-voice-room")
                .ghost()
                .small()
                .flex_1()
                .min_w_0()
                .px_1()
                .justify_start()
                .accessibility_label(localized!("返回通话频道 {name}", "Return to {name}"))
                .tooltip(localized!(
                    "{state} · 点击返回「{name}」",
                    "{state} · Return to {name}"
                ))
                .child(
                    row()
                        .min_w_0()
                        .gap_1()
                        .child(icon(
                            IconName::Volume2,
                            if whispering { BLUE } else { GREEN },
                            14.,
                        ))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(px(12.))
                                .text_color(rgb(INK))
                                .child(name.clone()),
                        ),
                )
                .on_click(cx.listener(|this, _, w, cx| {
                    this.locate_channel(w, cx);
                    cx.notify();
                }))
                .into_any_element()
        } else {
            div()
                .min_w_0()
                .flex_1()
                .truncate()
                .pl_1()
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(12.))
                .text_color(rgb(state_color))
                .child(state)
                .into_any_element()
        };
        let pill = row()
            .flex_shrink_0()
            .mx_2()
            .mb_2()
            .px_2()
            .py_1()
            .gap_1()
            .rounded_lg()
            .bg(rgb(pill_bg))
            .border_1()
            .border_color(rgb(pill_border))
            .child(indicator)
            .child(room_slot)
            .children(self.network.map(|stats| {
                let tint = if stats.rtt_ms >= 180 {
                    RED
                } else if stats.rtt_ms >= 90 {
                    0x9a5a00
                } else {
                    GREEN
                };
                row()
                    .flex_shrink_0()
                    .gap_0p5()
                    .px_1()
                    .child(icon(IconName::Signal, tint, 12.))
                    .child(
                        div()
                            .text_size(px(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(tint))
                            .child(format!("{}ms", stats.rtt_ms)),
                    )
            }))
            .child(
                danger_icon_action(
                    "voice-disconnect",
                    if self.voice_change_pending() {
                        crate::i18n::tr("正在切换…")
                    } else if connecting {
                        crate::i18n::tr("取消连接")
                    } else {
                        crate::i18n::tr("退出语音")
                    },
                    if connecting {
                        IconName::Unplug
                    } else {
                        IconName::PhoneOff
                    },
                    false,
                    cx,
                    move |this, w, cx| {
                        if connecting {
                            this.disconnect(w, cx);
                        } else {
                            this.leave_voice();
                        }
                    },
                )
                .disabled(!connecting && self.voice_change_pending()),
            );
        Some(animate_slide_up(
            pill,
            self.motion
                .voice
                .current(anim)
                .map(|rev| ("voice-pill-anim", rev)),
            8.,
        ))
    }

    fn personal_dock(&self, cx: &Context<Self>) -> Div {
        let anim = self.profile.preferences.page_animations;
        let compact = self.profile.preferences.compact;
        let speaking = self.current_room().is_some()
            && self.status.transmitting
            && !self.mic_muted
            && !self.deafened;
        let whispering = speaking && self.status.whispering;
        let identity = if let Some(me) = self.me() {
            let model = cx.weak_entity();
            let member = me.id.clone();
            let (subtitle, subtitle_color) = if me.away.is_some() {
                (crate::i18n::tr("已离开").to_owned(), MUTED)
            } else if let Some(voice) = self.voice_status_summary() {
                voice
            } else {
                (member_caption(me).to_owned(), MUTED)
            };
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .child(
                    Button::new("own-member")
                        .ghost()
                        .p_0()
                        .px_1()
                        .h(px(if compact { 36. } else { 42. }))
                        .w_full()
                        .min_w_0()
                        .justify_start()
                        .accessibility_label(localized!(
                            "{} · 个人资料与状态",
                            "{} · Profile and status",
                            me.name
                        ))
                        .tooltip(localized!(
                            "{} · 点击管理个人状态与资料",
                            "{} · Manage profile and status",
                            me.name
                        ))
                        .child(
                            row()
                                .w_full()
                                .min_w_0()
                                .gap_2()
                                .child(self.speaking_avatar(
                                    me,
                                    if compact { 26. } else { 29. },
                                    speaking,
                                    whispering,
                                    anim,
                                ))
                                .child(dock_identity_tinted(&me.name, &subtitle, subtitle_color)),
                        )
                        .dropdown_menu_with_anchor(Anchor::BottomLeft, move |menu, w, cx| {
                            menus::member_menu(menu, &model, &member, w, cx)
                        }),
                )
                .into_any_element()
        } else {
            let name = if self.profile.name.is_empty() {
                crate::i18n::tr("本机用户")
            } else {
                &self.profile.name
            };
            row()
                .flex_1()
                .min_w_0()
                .gap_2()
                .pl_1()
                .child(avatar(name, BLUE_BG, BLUE, if compact { 28. } else { 31. }))
                .child(dock_identity(name, crate::i18n::tr("本机身份")))
                .into_any_element()
        };
        row()
            .flex_shrink_0()
            .gap_1()
            .px_2()
            .h(px(if compact { 46. } else { 54. }))
            .bg(rgb(0xe8eff8))
            .border_t_1()
            .border_color(rgb(LINE))
            .child(identity)
            .child(
                row()
                    .flex_shrink_0()
                    .gap_0p5()
                    .child(self.mic_audio_control(cx))
                    .child(self.output_audio_control(cx)),
            )
    }

    fn chat(&self, roster_fits: bool, cx: &Context<Self>) -> Div {
        if let Some(peer) = &self.private_active
            && let Some(thread) = self.private.get(peer)
        {
            let member = self.member(peer);
            let me = self.me().map(|member| member.id.as_str());
            let days = self.tools().map_or(0, |tools| tools.mail_days);
            let can_offline = self.can_offline_direct();
            let can_send = self.can_message_peer(peer);
            let status_text = if member.is_some() {
                if self.snapshot.as_ref().is_some_and(|s| s.chat.direct) {
                    crate::i18n::tr("在线私聊").to_owned()
                } else if can_offline {
                    localized!(
                        "在线 · 当前仅开启离线留言投递（保留 {days} 天）",
                        "Online · Stored as offline message ({days}d)"
                    )
                } else {
                    crate::i18n::tr("服主未开启私聊消息").to_owned()
                }
            } else if can_offline {
                localized!(
                    "离线 · 消息将以离线留言投递（最多保留 {days} 天）",
                    "Offline · Delivered as offline message (up to {days}d)"
                )
            } else if !self.snapshot.as_ref().is_some_and(|s| s.chat.mail) || days == 0 {
                crate::i18n::tr("对方离线 · 服务器未开启离线留言").to_owned()
            } else {
                crate::i18n::tr("对方离线 · 成为成员后可发送离线留言").to_owned()
            };
            let disabled_reason = if member.is_none() {
                if !self.snapshot.as_ref().is_some_and(|s| s.chat.mail) || days == 0 {
                    crate::i18n::tr("对方离线，服务器未开启离线留言")
                } else {
                    crate::i18n::tr("对方离线，成为服务器成员后可发送离线留言")
                }
            } else {
                crate::i18n::tr("服主未开启私聊消息")
            };
            let mut peer_letters: Vec<&pigeon_protocol::Letter> = self
                .letters
                .iter()
                .filter(|letter| &letter.sender == peer)
                .collect();
            peer_letters.sort_by_key(|letter| (letter.sent_at, letter.id));
            let title = if thread.name.is_empty() {
                self.peer_display_name(peer)
            } else {
                thread.name.clone()
            };
            let live_posts = thread.messages.iter().map(|message| {
                let mine = me == Some(&message.sender);
                let receipt = if mine {
                    if self.private_offline.contains(&message.id) {
                        crate::i18n::tr("离线留言 · 已存服务器")
                    } else if self.private_delivered.contains(&message.id) {
                        crate::i18n::tr("对方已接收")
                    } else {
                        crate::i18n::tr("服务器已接受")
                    }
                } else {
                    ""
                };
                let bubble = self.direct_message_row(
                    peer,
                    message,
                    format!("{}  {receipt}", local_time(message.sent_at)),
                    mine,
                    cx,
                );
                let animate = self
                    .motion
                    .is_live_message(message.id, self.profile.preferences.page_animations);
                (
                    message.sent_at,
                    animate_message_bubble(
                        bubble,
                        animate.then_some(("msg-anim", message.id.as_u128() as usize)),
                        mine,
                        false,
                    ),
                )
            });
            let letter_posts = peer_letters.iter().map(|letter| {
                let anim_id = crate::workspace::letter_anim_id(letter.id);
                let animate = self
                    .motion
                    .is_live_message(anim_id, self.profile.preferences.page_animations);
                let bubble = self.direct_letter_row(peer, letter, cx);
                (
                    letter.sent_at,
                    animate_message_bubble(
                        bubble,
                        animate.then_some(("msg-anim", anim_id.as_u128() as usize)),
                        false,
                        false,
                    ),
                )
            });
            return main_panel()
                .bg(rgb(PAPER))
                .child(
                    row().pr_3().border_b_1().border_color(rgb(LINE)).child(
                        chat_header(IconName::MessagesSquare, &title, &status_text)
                            .flex_1()
                            .min_w_0()
                            .border_0(),
                    ),
                )
                .child(
                    self.message_list(cx)
                        .children(
                            (thread.messages.is_empty()
                                && peer_letters.is_empty()
                                && !self.has_chat_files())
                            .then(|| {
                                empty_state(
                                    IconName::MessagesSquare,
                                    crate::i18n::tr("开始私聊"),
                                    if can_offline {
                                        crate::i18n::tr(
                                            "在线时实时投递，对方离线时自动转为离线留言",
                                        )
                                    } else {
                                        crate::i18n::tr("消息仅投递给当前在线的双方")
                                    },
                                )
                            }),
                        )
                        .children(self.timeline(cx, live_posts.chain(letter_posts)))
                        .children(
                            self.pending
                                .iter()
                                .filter(|(_, pending)| pending.direct.as_ref() == Some(peer))
                                .map(|(id, pending)| {
                                    let animate = self.motion.is_live_message(
                                        *id,
                                        self.profile.preferences.page_animations,
                                    );
                                    animate_message_bubble(
                                        self.pending_bubble_row(*id, pending),
                                        animate.then_some(("msg-anim", id.as_u128() as usize)),
                                        true,
                                        false,
                                    )
                                }),
                        ),
                )
                .children(self.jump_to_latest(cx))
                .child(self.composer(can_send, disabled_reason, cx));
        }
        let Some(room) = self.selected.and_then(|id| self.channel(id)) else {
            return main_panel().child(empty_state(
                IconName::Hash,
                crate::i18n::tr("选择频道"),
                crate::i18n::tr("在左侧查看社区频道"),
            ));
        };
        let id = room.channel.id;
        let inside = self.current_room() == Some(id) || self.text_room() == Some(id);
        let state = self.snapshot.as_ref().expect("online workspace");
        let topic = if room.channel.topic.is_empty() {
            crate::i18n::tr("未设置频道话题")
        } else {
            &room.channel.topic
        };
        let panel = main_panel().bg(rgb(PAPER)).child(
            row()
                .flex_shrink_0()
                .px_4()
                .gap_2()
                .flex_wrap()
                .justify_between()
                .border_b_1()
                .border_color(rgb(LINE))
                .child(
                    chat_header(
                        if room.channel.category {
                            IconName::Folder
                        } else if room.channel.text_only {
                            IconName::Hash
                        } else if self.locked(id) {
                            IconName::LockKeyhole
                        } else {
                            IconName::Volume2
                        },
                        &room.channel.name,
                        topic,
                    )
                    .border_0()
                    .px_0()
                    .flex_1()
                    .min_w(px(144.)),
                )
                .child(
                    row()
                        .gap_2()
                        .flex_shrink_0()
                        .flex_wrap()
                        .children((inside && !room.channel.text_only).then(|| {
                            let anim = self.profile.preferences.page_animations;
                            let (label, fg) = self
                                .voice_status_summary()
                                .unwrap_or_else(|| (crate::i18n::tr("当前频道").into(), GREEN));
                            let talking =
                                self.status.transmitting && !self.mic_muted && !self.deafened;
                            let whispering = talking && self.status.whispering;
                            let (pill_fg, pill_bg) = if whispering {
                                (BLUE, BLUE_BG)
                            } else if fg == RED {
                                (RED, RED_BG)
                            } else {
                                (GREEN, GREEN_BG)
                            };
                            Button::new("channel-voice-status")
                                .ghost()
                                .small()
                                .px_2()
                                .rounded_full()
                                .bg(rgb(pill_bg))
                                .accessibility_label(localized!(
                                    "当前通话状态：{label}",
                                    "Call status · {label}"
                                ))
                                .tooltip(crate::i18n::tr("当前通话频道 · 点击调整语音输入设置"))
                                .child(
                                    row()
                                        .gap_1p5()
                                        .child(if talking {
                                            speaking_bars("header-voice-wave", pill_fg, anim)
                                        } else {
                                            dot(pill_fg, 7.).into_any_element()
                                        })
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(rgb(pill_fg))
                                                .child(label),
                                        ),
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.open_settings(SettingsPage::Input);
                                    cx.notify();
                                }))
                        }))
                        .children((!inside && room.can_join).then(|| {
                            action(
                                "join-room",
                                if self.voice_change_pending() {
                                    crate::i18n::tr("正在切换…")
                                } else if self.locked(id) {
                                    crate::i18n::tr("输入密码加入")
                                } else {
                                    crate::i18n::tr("加入频道")
                                },
                                Look::Primary,
                                cx,
                                move |this, w, cx| this.join(id, w, cx),
                            )
                            .disabled(self.voice_change_pending())
                        }))
                        .children((!room.can_join).then(|| {
                            badge(
                                if room.channel.category {
                                    crate::i18n::tr("频道分组")
                                } else {
                                    crate::i18n::tr("访问受限")
                                },
                                MUTED,
                                CLOUD,
                            )
                        }))
                        .children((inside && roster_fits).then(|| {
                            icon_action(
                                "toggle-channel-members",
                                if self.show_members {
                                    crate::i18n::tr("收起频道成员")
                                } else {
                                    crate::i18n::tr("显示频道成员")
                                },
                                IconName::UsersRound,
                                self.show_members,
                                cx,
                                |this, _, _| this.show_members = !this.show_members,
                            )
                        }))
                        .child(menus::channel_button(id, cx)),
                ),
        );
        if !inside {
            let warn = room.can_join
                && room.can_speak
                && !room.channel.category
                && !room.channel.text_only
                && !self.mic_muted
                && !self.deafened
                && self.profile.preferences.voice_mode != VoiceMode::PushToTalk;
            return panel
                .children(
                    self.join_error
                        .as_ref()
                        .filter(|(room, _)| *room == id)
                        .map(|(_, e)| secondary(crate::i18n::system(e)).p_2().text_color(rgb(RED))),
                )
                .children(warn.then(|| {
                    let message = if self.profile.preferences.voice_mode == VoiceMode::Continuous {
                        crate::i18n::tr("持续传输已开启，加入后将立即发送麦克风声音")
                    } else {
                        crate::i18n::tr("语音激活已开启，加入后检测到声音时将自动发送")
                    };
                    row()
                        .id("voice-join-warning")
                        .flex_shrink_0()
                        .gap_2()
                        .px_3()
                        .py_2()
                        .bg(rgb(RED_BG))
                        .child(icon(IconName::Mic, RED, 16.))
                        .child(
                            div()
                                .id("voice-warning-text")
                                .flex_1()
                                .min_w_0()
                                .text_sm()
                                .text_color(rgb(RED))
                                .role(gpui_kit::Role::Label)
                                .aria_label(message)
                                .child(message),
                        )
                        .child(
                            action(
                                "mute-before-join",
                                crate::i18n::tr("先静音"),
                                Look::Outline,
                                cx,
                                |this, _, _| this.toggle_mic(),
                            )
                            .small(),
                        )
                }))
                .child(self.channel_preview(id, cx));
        }
        let log = self.messages.get(&id);
        let notices: Vec<&VoiceNotice> =
            if !room.channel.text_only && self.current_room() == Some(id) {
                self.voice_notices
                    .iter()
                    .filter(|notice| notice.channel == id)
                    .collect()
            } else {
                Vec::new()
            };
        let has_log = self.has_chat_files()
            || log.is_some_and(|log| !log.is_empty())
            || !notices.is_empty()
            || self.pending.values().any(|item| item.channel == Some(id));
        let feed_model = cx.weak_entity();
        let msg_list = self
            .message_list(cx)
            .children((room.channel.text_only && self.has_older_media()).then(|| {
                row().justify_center().child(
                    action(
                        "older-media",
                        crate::i18n::tr("加载较早附件"),
                        Look::Ghost,
                        cx,
                        |this, _, _| this.older_media(),
                    )
                    .small(),
                )
            }))
            .children(
                (room.channel.text_only && self.files.chat_offset > 0).then(|| {
                    row().justify_center().child(
                        action(
                            "latest-media",
                            crate::i18n::tr("返回最新附件"),
                            Look::Soft,
                            cx,
                            |this, _, _| {
                                this.files.chat_offset = 0;
                                this.jump_to_bottom();
                            },
                        )
                        .small(),
                    )
                }),
            )
            .children(
                self.history_more
                    .get(&id)
                    .copied()
                    .unwrap_or(false)
                    .then(|| {
                        row().justify_center().pb_2().child(
                            action(
                                "older",
                                crate::i18n::tr("加载较早消息"),
                                Look::Outline,
                                cx,
                                move |this, _, _| this.history(id),
                            )
                            .small(),
                        )
                    }),
            )
            .children((!has_log).then(|| self.welcome(room, cx)))
            .children(
                self.timeline(
                    cx,
                    log.into_iter()
                        .flat_map(|log| log.values())
                        .map(|message| {
                            let mine = message.sender == state.me;
                            let can_chat = room.can_chat
                                && (!room.channel.text_only || self.text_ready == Some(id));
                            let bubble = if message.recalled {
                                self.recalled_message_row(id, message, mine, cx)
                            } else if room.channel.text_only {
                                self.text_channel_message_row(id, message, mine, can_chat, cx)
                            } else {
                                self.channel_message_row(id, message, mine, can_chat, cx)
                            };
                            let animate = !message.recalled
                                && self.motion.is_live_message(
                                    message.client_id,
                                    self.profile.preferences.page_animations,
                                );
                            (
                                message.sent_at,
                                animate_message_bubble(
                                    bubble,
                                    animate.then_some((
                                        "msg-anim",
                                        message.client_id.as_u128() as usize,
                                    )),
                                    mine,
                                    room.channel.text_only,
                                ),
                            )
                        })
                        .chain(
                            notices
                                .iter()
                                .map(|notice| (notice.at, self.voice_notice_row(notice))),
                        ),
                ),
            )
            .children(
                self.pending
                    .iter()
                    .filter(|(_, pending)| pending.channel == Some(id))
                    .map(|(pending_id, pending)| {
                        let animate = self
                            .motion
                            .is_live_message(*pending_id, self.profile.preferences.page_animations);
                        let row = if room.channel.text_only {
                            self.pending_text_post_row(*pending_id, pending)
                        } else {
                            self.pending_bubble_row(*pending_id, pending)
                        };
                        animate_message_bubble(
                            row,
                            animate.then_some(("msg-anim", pending_id.as_u128() as usize)),
                            true,
                            room.channel.text_only,
                        )
                    }),
            );
        let msg_list_el = if room.channel.text_only {
            msg_list
                .test_support()
                .context_menu(move |menu, w, cx| {
                    menus::text_channel_feed_menu(menu, &feed_model, id, w, cx)
                })
                .into_any_element()
        } else {
            msg_list.into_any_element()
        };
        let feed = column()
            .id("message-feed")
            .test_support()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(msg_list_el)
            .children(self.jump_to_latest(cx))
            .children(
                self.text_error
                    .as_ref()
                    .filter(|_| room.channel.text_only && self.text_ready != Some(id))
                    .map(|err| {
                        row()
                            .gap_2()
                            .px_3()
                            .py_1()
                            .child(
                                secondary(crate::i18n::system(err))
                                    .flex_1()
                                    .text_color(rgb(RED)),
                            )
                            .child(
                                action(
                                    "retry-text",
                                    crate::i18n::tr("重试"),
                                    Look::Outline,
                                    cx,
                                    move |this, _, _| this.change_text(None),
                                )
                                .small(),
                            )
                    }),
            )
            .child(self.composer(
                room.can_chat && (!room.channel.text_only || self.text_ready == Some(id)),
                if !room.channel.text_only && !state.chat.voice {
                    crate::i18n::tr("服主未开启语音频道文字")
                } else if room.channel.text_only && self.text_ready != Some(id) {
                    if self.text_error.is_some() {
                        crate::i18n::tr("频道同步失败")
                    } else {
                        crate::i18n::tr("正在同步，请稍候或重新打开频道")
                    }
                } else {
                    crate::i18n::tr("当前角色无法在这个频道发消息")
                },
                cx,
            ));
        panel.child(
            row()
                .items_stretch()
                .flex_1()
                .min_h_0()
                .child(feed)
                .children(
                    (roster_fits && self.show_members).then(|| self.channel_roster(state, id, cx)),
                ),
        )
    }

    fn welcome(&self, room: &ChannelView, cx: &Context<Self>) -> Div {
        if room.channel.text_only {
            let loading = self.text_ready != Some(room.channel.id)
                && self
                    .text_loading
                    .is_some_and(|(channel, _)| channel == room.channel.id);
            return column()
                .gap_2()
                .p_3()
                .child(
                    row()
                        .gap_2()
                        .child(icon(IconName::Hash, BLUE, 22.))
                        .child(room.channel.name.clone()),
                )
                .child(secondary(room.channel.description.clone()))
                .child(secondary(if loading {
                    crate::i18n::tr("正在同步频道消息…")
                } else {
                    crate::i18n::tr("暂无频道消息")
                }));
        }
        let title = localized!("已加入 {}", "Joined {}", room.channel.name);
        let mode = if !room.can_speak || self.me().is_some_and(|m| m.server_muted) {
            crate::i18n::tr("当前没有发言权限").into()
        } else if self.deafened {
            crate::i18n::tr("耳机已静音，已暂停发言").into()
        } else if self.mic_muted {
            crate::i18n::tr("麦克风已静音").into()
        } else if self.status.mic_test.active() {
            crate::i18n::tr("正在本机测试麦克风，已暂停发送").into()
        } else if self.status.input_error.is_some() && !self.status.sharing.ready {
            crate::i18n::tr("麦克风不可用，请在语音设置中检查设备").into()
        } else if self.status.whispering {
            crate::i18n::tr("正在定向喊话").into()
        } else {
            match self.profile.preferences.voice_mode {
                VoiceMode::PushToTalk => {
                    localized!("按住 {} 说话", "Hold {} to talk", key_name(self.key()))
                }
                VoiceMode::VoiceActivation => crate::i18n::tr("语音激活已开启").into(),
                VoiceMode::Continuous => crate::i18n::tr("持续传输已开启").into(),
            }
        };
        let id = room.channel.id;
        column()
            .gap_3()
            .py_4()
            .px_2()
            .child(
                row()
                    .gap_3()
                    .child(
                        row()
                            .size(px(46.))
                            .flex_shrink_0()
                            .justify_center()
                            .rounded_xl()
                            .bg(rgb(GREEN_BG))
                            .child(icon(IconName::AudioLines, GREEN, 24.)),
                    )
                    .child(
                        column()
                            .min_w_0()
                            .flex_1()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(20.))
                                    .font_weight(FontWeight::BOLD)
                                    .truncate()
                                    .child(title),
                            )
                            .child(secondary(mode)),
                    ),
            )
            .children(
                (!room.channel.description.is_empty())
                    .then(|| secondary(room.channel.description.clone())),
            )
            .child(
                row()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        action(
                            "welcome-details",
                            crate::i18n::tr("频道信息"),
                            Look::Outline,
                            cx,
                            move |this, _, cx| this.open_channel_info_window(id, cx),
                        )
                        .icon(IconName::Info)
                        .small(),
                    )
                    .child(
                        action(
                            "welcome-sound",
                            crate::i18n::tr("语音设置"),
                            Look::Outline,
                            cx,
                            |this, _, _| this.open_settings(SettingsPage::Input),
                        )
                        .icon(IconName::Mic)
                        .small(),
                    )
                    .child(
                        action(
                            "copy-address",
                            crate::i18n::tr("复制服务器地址"),
                            Look::Outline,
                            cx,
                            |this, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    this.profile.address.clone(),
                                ));
                                this.inform(crate::i18n::tr("已复制服务器地址").into());
                            },
                        )
                        .icon(IconName::Copy)
                        .small(),
                    ),
            )
            .child(
                row()
                    .pt_2()
                    .gap_3()
                    .child(div().h(px(1.)).flex_1().bg(rgb(LINE)))
                    .child(secondary(crate::i18n::tr("暂无频道消息")))
                    .child(div().h(px(1.)).flex_1().bg(rgb(LINE))),
            )
    }

    fn channel_roster(
        &self,
        state: &Snapshot,
        room: ChannelId,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let anim = self.profile.preferences.page_animations;
        let is_text = self.text_room() == Some(room);
        let members = state
            .members
            .iter()
            .filter(|member| member.room == Some(room) || is_text);
        let roster = column()
            .id("channel-members")
            .w(px(MEMBER_PANE_WIDTH))
            .flex_shrink_0()
            .min_h_0()
            .smooth_list(self, "channel-members", cx)
            .test_support()
            .border_l_1()
            .border_color(rgb(LINE))
            .bg(rgb(WASH))
            .gap_1()
            .p_3()
            .child(
                row()
                    .gap_2()
                    .px_2()
                    .pb_2()
                    .child(icon(IconName::UsersRound, BLUE, 15.))
                    .child(
                        secondary(if is_text {
                            localized!("在线成员 · {}", "Online · {}", members.clone().count())
                        } else {
                            localized!("频道成员 · {}", "Members · {}", members.clone().count())
                        })
                        .font_weight(FontWeight::BOLD),
                    ),
            )
            .children(members.map(|member| {
                let peer = member.id.clone();
                let menu_peer = member.id.clone();
                let mine = member.id == state.me;
                let model = cx.weak_entity();
                let speaking = if member.id == state.me {
                    self.status.transmitting
                } else {
                    self.status.speakers.contains(&member.voice_id)
                };
                row()
                    .id(SharedString::from(format!("roster-member-{}", member.id)))
                    .role(gpui_kit::Role::Button)
                    .aria_label(format!("{} · {}", member.name, member_caption(member)))
                    .accessibility_id(format!("roster-member-{}", member.id))
                    .focusable()
                    .tab_stop(true)
                    .focus(|style| style.border_1().border_color(rgb(BLUE)))
                    .gap_2()
                    .rounded_md()
                    .px_2()
                    .py_1()
                    .cursor_pointer()
                    .hover(|style| style.bg(rgb(CLOUD)))
                    .when(member.id == state.me || self.can_manage(member), |row| {
                        row.on_drag(
                            TreeDrag::User(member.voice_id, member.name.clone()),
                            |drag, _, _, cx| cx.new(|_| drag.clone()),
                        )
                    })
                    .when(speaking, |row| row.bg(rgb(GREEN_BG)))
                    .child(self.avatars.member(member, 27.))
                    .child(dock_identity(&member.name, member_caption(member)))
                    .children(speaking.then(|| {
                        speaking_bars(
                            SharedString::from(format!("roster-wave-{}", member.id)),
                            GREEN,
                            anim,
                        )
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if !is_text && !mine {
                            this.open_direct(peer.clone(), window, cx);
                        } else {
                            this.show_member(peer.clone(), cx);
                        }
                        cx.notify();
                    }))
                    .test_support()
                    .context_menu(move |menu, w, cx| {
                        menus::member_menu(menu, &model, &menu_peer, w, cx)
                    })
            }))
            .children(is_text.then(|| self.offline_rows(cx)).flatten());
        animate_slide_left(
            roster,
            self.motion
                .roster
                .current(anim)
                .map(|rev| ("roster-slide-anim", rev)),
            12.,
        )
    }

    fn jump_to_latest(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let anim = self.profile.preferences.page_animations;
        (self.new_below > 0).then(|| {
            animate_slide_up(
                row().justify_center().py_1().child(
                    action(
                        "jump-latest",
                        localized!("{} 条新消息", "{} new messages", self.new_below),
                        Look::Soft,
                        cx,
                        |this, _, _| this.smooth_jump_to_bottom(),
                    )
                    .icon(IconName::ArrowDown)
                    .small(),
                ),
                self.motion
                    .jump
                    .current(anim)
                    .map(|rev| ("jump-latest-anim", rev)),
                8.,
            )
        })
    }

    /// Both text and media rows share the same left-aligned Discord author gutter,
    /// reading edge, and timestamp.
    pub(crate) fn channel_post(&self, sender: &str, name: &str, at: i64, body: Div) -> Div {
        let compact = self.profile.preferences.compact;
        let size = if compact { 30. } else { 38. };
        let mine = self.me().is_some_and(|s| s.id == sender);
        let picture = self.discord_avatar(sender, name, size);
        row()
            .w_full()
            .min_w_0()
            .items_start()
            .flex_shrink_0()
            .gap_3()
            .px_2()
            .py(px(if compact { 2. } else { 5. }))
            .rounded_md()
            .hover(|v| v.bg(rgb(0xf0f4fa)))
            .child(picture)
            .child(
                column()
                    .flex_1()
                    .min_w_0()
                    .gap(px(3.))
                    .child(
                        row()
                            .items_center()
                            .gap_2()
                            .min_w_0()
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(if mine { BLUE } else { INK }))
                                    .child(name.to_string()),
                            )
                            .child(
                                secondary(local_time(at))
                                    .text_color(rgb(DIM))
                                    .flex_shrink_0(),
                            ),
                    )
                    .child(body),
            )
    }

    fn discord_avatar(&self, sender: &str, name: &str, size: f32) -> AnyElement {
        self.member(sender)
            .map(|m| self.avatars.member(m, size))
            .unwrap_or_else(|| avatar(name, BLUE_BG, BLUE, size).into_any_element())
    }

    fn discord_reply_strip(
        &self,
        channel: ChannelId,
        msg_id: i64,
        reply: &MessageReply,
        compact: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let target_id = reply.id;
        let recalled = reply.recalled
            || self
                .messages
                .get(&channel)
                .and_then(|log| log.get(&target_id))
                .is_some_and(|m| m.recalled);
        let excerpt = if recalled {
            crate::i18n::tr("原消息已撤回").to_owned()
        } else {
            reply.excerpt.clone()
        };
        let indent = if compact { 14. } else { 18. };
        row()
            .id(("reply-quote", msg_id as usize))
            .test_support()
            .w_full()
            .min_w_0()
            .pl(px(indent))
            .gap_1p5()
            .items_center()
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.jump_to_message(channel, target_id);
                cx.notify();
            }))
            .child(
                div()
                    .w(px(if compact { 20. } else { 24. }))
                    .h(px(10.))
                    .mt(px(4.))
                    .border_l_2()
                    .border_t_2()
                    .border_color(rgb(TREE_LINE))
                    .rounded_tl(px(6.))
                    .flex_shrink_0(),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(MUTED))
                    .flex_shrink_0()
                    .child(reply.name.clone()),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_size(px(12.))
                    .text_color(rgb(DIM))
                    .child(excerpt),
            )
            .into_any_element()
    }

    fn text_channel_message_row(
        &self,
        channel: ChannelId,
        message: &Message,
        mine: bool,
        can_chat: bool,
        cx: &Context<Self>,
    ) -> Div {
        let compact = self.profile.preferences.compact;
        let size = if compact { 30. } else { 38. };
        let msg_id = message.id;
        let group_name = SharedString::from(format!("msg-row-{msg_id}"));
        let picture = self.discord_avatar(&message.sender, &message.name, size);
        let can_recall = self.can_recall_message(channel, message);
        let highlighted = self
            .highlight_message
            .is_some_and(|(ch, id, _)| ch == channel && id == msg_id);
        let reply_el = message
            .reply
            .as_ref()
            .map(|reply| self.discord_reply_strip(channel, msg_id, reply, compact, cx));
        let model = cx.weak_entity();
        let copy_text = message.text.clone();
        let reply_msg = message.clone();
        let quick_actions = row()
            .absolute()
            .right_2()
            .top_1()
            .gap_0p5()
            .px_1()
            .py(px(2.))
            .rounded_md()
            .bg(rgb(PAPER))
            .border_1()
            .border_color(rgb(LINE))
            .opacity(0.)
            .group_hover(group_name.clone(), |s| s.opacity(1.))
            .children(can_chat.then(|| {
                Button::new(("msg-quick-reply", msg_id as usize))
                    .ghost()
                    .xsmall()
                    .icon(icon(IconName::Quote, MUTED, 13.))
                    .accessibility_label(crate::i18n::tr("引用回复"))
                    .tooltip(crate::i18n::tr("引用回复"))
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.start_reply(channel, &reply_msg, w, cx);
                        cx.notify();
                    }))
            }))
            .child(
                Button::new(("msg-quick-copy", msg_id as usize))
                    .ghost()
                    .xsmall()
                    .icon(icon(IconName::Copy, MUTED, 13.))
                    .accessibility_label(crate::i18n::tr("复制消息"))
                    .tooltip(crate::i18n::tr("复制消息"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copy_text.clone()));
                        this.notice = Some(crate::i18n::tr("已复制消息").into());
                        cx.notify();
                    })),
            )
            .children(can_recall.then(|| {
                Button::new(("msg-quick-recall", msg_id as usize))
                    .ghost()
                    .xsmall()
                    .icon(icon(IconName::Undo2, MUTED, 13.))
                    .accessibility_label(crate::i18n::tr("撤回消息"))
                    .tooltip(crate::i18n::tr("撤回消息"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.recall_message(channel, msg_id);
                        cx.notify();
                    }))
            }));
        let post_row = row()
            .w_full()
            .min_w_0()
            .items_start()
            .gap_3()
            .child(picture)
            .child(
                column()
                    .flex_1()
                    .min_w_0()
                    .gap(px(3.))
                    .child(
                        row()
                            .items_center()
                            .gap_2()
                            .min_w_0()
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(if mine { BLUE } else { INK }))
                                    .child(message.name.clone()),
                            )
                            .child(
                                secondary(local_time(message.sent_at))
                                    .text_color(rgb(DIM))
                                    .flex_shrink_0(),
                            ),
                    )
                    .child(
                        div()
                            .id(("channel-text", msg_id as usize))
                            .test_support()
                            .role(gpui_kit::Role::Label)
                            .aria_label(format!("{} · {}", message.name, message.text))
                            .min_w_0()
                            .text_size(px(15.))
                            .text_color(rgb(INK))
                            .cursor_text()
                            .child(
                                gpui_kit::base::SelectableText::new(
                                    ("channel-text-sel", msg_id as usize),
                                    message.text.clone(),
                                )
                                .selection_color(rgba(0x235fce38).into()),
                            ),
                    ),
            );
        div().w_full().min_w_0().child(
            column()
                .id(("message-row", msg_id as usize))
                .group(group_name)
                .test_support()
                .relative()
                .w_full()
                .min_w_0()
                .flex_shrink_0()
                .gap(px(2.))
                .px_2()
                .py(px(if compact { 2. } else { 5. }))
                .rounded_md()
                .when(highlighted, |v| v.bg(rgb(0xe8f1ff)))
                .hover(|v| v.bg(rgb(0xf0f4fa)))
                .children(reply_el)
                .child(post_row)
                .child(quick_actions)
                .context_menu(move |menu, w, cx| {
                    menus::message_menu(menu, &model, channel, msg_id, w, cx)
                }),
        )
    }

    fn pending_text_post_row(&self, id: Uuid, pending: &PendingText) -> Div {
        let compact = self.profile.preferences.compact;
        let size = if compact { 30. } else { 38. };
        let error = pending.error.is_some();
        let (sender_id, name) = self
            .me()
            .map(|me| (me.id.as_str(), me.name.as_str()))
            .unwrap_or(("", crate::i18n::tr("我")));
        let detail = pending.error.as_ref().map_or_else(
            || crate::i18n::tr("发送中…").into(),
            |e| crate::i18n::system(e),
        );
        let picture = self.discord_avatar(sender_id, name, size);
        let indent = if compact { 14. } else { 18. };
        let reply_el = pending.reply.as_ref().map(|reply| {
            row()
                .w_full()
                .min_w_0()
                .pl(px(indent))
                .gap_1p5()
                .items_center()
                .child(
                    div()
                        .w(px(if compact { 20. } else { 24. }))
                        .h(px(10.))
                        .mt(px(4.))
                        .border_l_2()
                        .border_t_2()
                        .border_color(rgb(TREE_LINE))
                        .rounded_tl(px(6.))
                        .flex_shrink_0(),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(MUTED))
                        .flex_shrink_0()
                        .child(reply.name.clone()),
                )
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .text_size(px(12.))
                        .text_color(rgb(DIM))
                        .child(reply.excerpt.clone()),
                )
        });
        column()
            .w_full()
            .min_w_0()
            .flex_shrink_0()
            .gap(px(2.))
            .px_2()
            .py(px(if compact { 2. } else { 5. }))
            .rounded_md()
            .children(reply_el)
            .child(
                row()
                    .w_full()
                    .min_w_0()
                    .items_start()
                    .gap_3()
                    .child(picture)
                    .child(
                        column()
                            .flex_1()
                            .min_w_0()
                            .gap(px(3.))
                            .child(
                                row()
                                    .items_center()
                                    .gap_2()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(14.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(BLUE))
                                            .child(name.to_owned()),
                                    )
                                    .child(
                                        secondary(detail)
                                            .text_color(rgb(if error { RED } else { DIM }))
                                            .flex_shrink_0(),
                                    ),
                            )
                            .child(
                                div()
                                    .id(SharedString::from(format!("pending-text-{id}")))
                                    .min_w_0()
                                    .text_size(px(15.))
                                    .text_color(rgb(if error { RED } else { MUTED }))
                                    .child(pending.text.clone()),
                            ),
                    ),
            )
    }

    fn message_avatar(&self, sender: &str, name: &str, mine: bool, size: f32) -> AnyElement {
        self.member(sender)
            .map(|m| self.avatars.member(m, size))
            .unwrap_or_else(|| {
                avatar(
                    name,
                    if mine { BLUE_BG } else { CLOUD },
                    if mine { BLUE } else { MUTED },
                    size,
                )
                .into_any_element()
            })
    }

    fn voice_notice_row(&self, notice: &VoiceNotice) -> AnyElement {
        let joined = matches!(notice.kind, VoiceNoticeKind::JoinedChannel);
        let action = if joined {
            crate::i18n::tr("进入了频道")
        } else {
            crate::i18n::tr("离开了频道")
        };
        let text = if joined {
            localized!("{} 进入了频道", "{} joined the channel", notice.member)
        } else {
            localized!("{} 离开了频道", "{} left the channel", notice.member)
        };
        let time = local_time_seconds(notice.at);
        row()
            .w_full()
            .justify_center()
            .py_1()
            .child(
                row()
                    .id(("voice-notice", notice.id as usize))
                    .test_support()
                    .aria_label(format!("{time} · {text}"))
                    .max_w_full()
                    .min_w_0()
                    .gap_1p5()
                    .px_3()
                    .py_0p5()
                    .rounded_full()
                    .bg(rgb(WASH))
                    .border_1()
                    .border_color(rgb(0xe5ecf4))
                    .child(icon(
                        if joined {
                            IconName::UserRound
                        } else {
                            IconName::LogOut
                        },
                        if joined { GREEN } else { DIM },
                        12.,
                    ))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(11.))
                            .text_color(rgb(DIM))
                            .child(time),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(INK))
                            .child(notice.member.clone()),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(12.))
                            .text_color(rgb(MUTED))
                            .child(action),
                    ),
            )
            .into_any_element()
    }

    fn recalled_message_row(
        &self,
        channel: ChannelId,
        message: &Message,
        mine: bool,
        cx: &Context<Self>,
    ) -> Div {
        let msg_id = message.id;
        let text = if message.recalled_by_admin {
            crate::i18n::tr("管理员撤回了一条消息").to_owned()
        } else if mine {
            crate::i18n::tr("你撤回了一条消息").to_owned()
        } else {
            localized!("{} 撤回了一条消息", "{} recalled a message", message.name)
        };
        let can_reedit = mine && self.recalled_drafts.contains_key(&(channel, msg_id));
        let model = cx.weak_entity();
        row().w_full().justify_center().py_1().child(
            row()
                .id(("channel-recalled", msg_id as usize))
                .test_support()
                .gap_1p5()
                .px_3()
                .py_0p5()
                .rounded_full()
                .bg(rgb(WASH))
                .border_1()
                .border_color(rgb(0xe5ecf4))
                .child(div().text_size(px(12.)).text_color(rgb(DIM)).child(text))
                .children(can_reedit.then(|| {
                    Button::new(("reedit-recalled", msg_id as usize))
                        .ghost()
                        .xsmall()
                        .px_1()
                        .h(px(18.))
                        .text_color(rgb(BLUE))
                        .label(crate::i18n::tr("重新编辑"))
                        .on_click(cx.listener(move |this, _, w, cx| {
                            this.reedit_recalled(channel, msg_id, w, cx);
                            cx.notify();
                        }))
                }))
                .context_menu(move |menu, w, cx| {
                    menus::message_menu(menu, &model, channel, msg_id, w, cx)
                }),
        )
    }

    fn channel_message_row(
        &self,
        channel: ChannelId,
        message: &Message,
        mine: bool,
        can_chat: bool,
        cx: &Context<Self>,
    ) -> Div {
        let msg_id = message.id;
        let group_name = SharedString::from(format!("msg-row-{msg_id}"));
        let detail = local_time(message.sent_at);
        let user_avatar = self.message_avatar(&message.sender, &message.name, mine, 32.);
        let can_recall = self.can_recall_message(channel, message);
        let highlighted = self
            .highlight_message
            .is_some_and(|(ch, id, _)| ch == channel && id == msg_id);
        let reply_el = message
            .reply
            .as_ref()
            .map(|reply| self.reply_quote_card(channel, msg_id, reply, mine, cx));
        let model = cx.weak_entity();
        let bubble = chat_bubble(
            ("channel-text", msg_id as usize),
            ("channel-text-sel", msg_id as usize),
            &message.name,
            &message.text,
            detail,
            mine,
            false,
            false,
            reply_el,
        );
        let copy_text = message.text.clone();
        let reply_msg = message.clone();
        let quick_actions = row()
            .gap_0p5()
            .px_1()
            .py(px(2.))
            .rounded_md()
            .bg(rgb(PAPER))
            .border_1()
            .border_color(rgb(LINE))
            .opacity(0.)
            .group_hover(group_name.clone(), |s| s.opacity(1.))
            .children(can_chat.then(|| {
                Button::new(("msg-quick-reply", msg_id as usize))
                    .ghost()
                    .xsmall()
                    .icon(icon(IconName::Quote, MUTED, 13.))
                    .accessibility_label(crate::i18n::tr("引用回复"))
                    .tooltip(crate::i18n::tr("引用回复"))
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.start_reply(channel, &reply_msg, w, cx);
                        cx.notify();
                    }))
            }))
            .child(
                Button::new(("msg-quick-copy", msg_id as usize))
                    .ghost()
                    .xsmall()
                    .icon(icon(IconName::Copy, MUTED, 13.))
                    .accessibility_label(crate::i18n::tr("复制消息"))
                    .tooltip(crate::i18n::tr("复制消息"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copy_text.clone()));
                        this.notice = Some(crate::i18n::tr("已复制消息").into());
                        cx.notify();
                    })),
            )
            .children(can_recall.then(|| {
                Button::new(("msg-quick-recall", msg_id as usize))
                    .ghost()
                    .xsmall()
                    .icon(icon(IconName::Undo2, MUTED, 13.))
                    .accessibility_label(crate::i18n::tr("撤回消息"))
                    .tooltip(crate::i18n::tr("撤回消息"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.recall_message(channel, msg_id);
                        cx.notify();
                    }))
            }));
        let bubble_with_actions = if mine {
            row()
                .items_end()
                .gap_1p5()
                .child(quick_actions)
                .child(bubble)
        } else {
            row()
                .items_end()
                .gap_1p5()
                .child(bubble)
                .child(quick_actions)
        };
        let meta = bubble_meta(&message.name, local_time(message.sent_at), mine, false);
        let stack = column()
            .min_w_0()
            .gap_1()
            .when(mine, |col| col.items_end())
            .child(meta)
            .child(bubble_with_actions);
        let row_body = if mine {
            row()
                .w_full()
                .justify_end()
                .items_start()
                .gap_2p5()
                .px_2()
                .py_0p5()
                .rounded_lg()
                .when(highlighted, |el| el.bg(rgb(0xe8f1ff)))
                .child(stack)
                .child(user_avatar)
        } else {
            row()
                .w_full()
                .items_start()
                .gap_2p5()
                .px_2()
                .py_0p5()
                .rounded_lg()
                .when(highlighted, |el| el.bg(rgb(0xe8f1ff)))
                .child(user_avatar)
                .child(stack)
        };
        div().w_full().min_w_0().child(
            row_body
                .id(("message-row", msg_id as usize))
                .group(group_name)
                .test_support()
                .context_menu(move |menu, w, cx| {
                    menus::message_menu(menu, &model, channel, msg_id, w, cx)
                }),
        )
    }

    fn direct_message_row(
        &self,
        peer: &MemberId,
        message: &DirectMessage,
        detail: String,
        mine: bool,
        cx: &Context<Self>,
    ) -> Div {
        let msg_id = message.id;
        let peer_id = peer.clone();
        let model = cx.weak_entity();
        let user_avatar = self.message_avatar(&message.sender, &message.sender_name, mine, 32.);
        let bubble = chat_bubble(
            SharedString::from(format!("direct-text-{msg_id}")),
            SharedString::from(format!("direct-text-sel-{msg_id}")),
            &message.sender_name,
            &message.text,
            detail.clone(),
            mine,
            false,
            false,
            None,
        );
        let meta = bubble_meta(&message.sender_name, detail, mine, false);
        let stack = column()
            .min_w_0()
            .gap_1()
            .when(mine, |col| col.items_end())
            .child(meta)
            .child(bubble);
        let row_body = if mine {
            row()
                .w_full()
                .justify_end()
                .items_start()
                .gap_2p5()
                .px_2()
                .py_0p5()
                .child(stack)
                .child(user_avatar)
        } else {
            row()
                .w_full()
                .items_start()
                .gap_2p5()
                .px_2()
                .py_0p5()
                .child(user_avatar)
                .child(stack)
        };
        div().w_full().min_w_0().child(
            row_body
                .id(SharedString::from(format!("direct-row-{msg_id}")))
                .test_support()
                .context_menu(move |menu, w, cx| {
                    menus::direct_message_menu(menu, &model, peer_id.clone(), msg_id, w, cx)
                }),
        )
    }

    fn direct_letter_row(
        &self,
        peer: &MemberId,
        letter: &pigeon_protocol::Letter,
        cx: &Context<Self>,
    ) -> Div {
        let letter_id = letter.id;
        let peer_id = peer.clone();
        let model = cx.weak_entity();
        let detail = format!(
            "{}  {}",
            local_time(letter.sent_at),
            crate::i18n::tr("离线留言")
        );
        let user_avatar = self.message_avatar(&letter.sender, &letter.name, false, 32.);
        let bubble = chat_bubble(
            SharedString::from(format!("letter-text-{letter_id}")),
            SharedString::from(format!("letter-text-sel-{letter_id}")),
            &letter.name,
            &letter.text,
            detail.clone(),
            false,
            false,
            false,
            None,
        );
        let meta = bubble_meta(&letter.name, detail, false, false);
        let stack = column().min_w_0().gap_1().child(meta).child(bubble);
        let row_body = row()
            .w_full()
            .items_start()
            .gap_2p5()
            .px_2()
            .py_0p5()
            .child(user_avatar)
            .child(stack);
        div().w_full().min_w_0().child(
            row_body
                .id(SharedString::from(format!("letter-row-{letter_id}")))
                .test_support()
                .context_menu(move |menu, w, cx| {
                    menus::direct_letter_menu(menu, &model, peer_id.clone(), letter_id, w, cx)
                }),
        )
    }

    fn pending_bubble_row(&self, id: Uuid, pending: &PendingText) -> Div {
        let error = pending.error.is_some();
        let (sender_id, name) = self
            .me()
            .map(|me| (me.id.as_str(), me.name.as_str()))
            .unwrap_or(("", crate::i18n::tr("我")));
        let detail = pending.error.as_ref().map_or_else(
            || crate::i18n::tr("发送中…").into(),
            |e| crate::i18n::system(e),
        );
        let user_avatar = self.message_avatar(sender_id, name, true, 32.);
        let reply_el = pending
            .reply
            .as_ref()
            .map(|reply| static_reply_quote_card(reply, !error));
        let bubble = chat_bubble(
            SharedString::from(format!("pending-text-{id}")),
            SharedString::from(format!("pending-text-sel-{id}")),
            name,
            &pending.text,
            detail.clone(),
            true,
            true,
            error,
            reply_el,
        );
        let meta = bubble_meta(name, detail, true, error);
        let stack = column()
            .min_w_0()
            .gap_1()
            .items_end()
            .child(meta)
            .child(bubble);
        row()
            .w_full()
            .justify_end()
            .items_start()
            .gap_2p5()
            .px_2()
            .py_0p5()
            .child(stack)
            .child(user_avatar)
    }

    fn reply_quote_card(
        &self,
        channel: ChannelId,
        msg_id: i64,
        reply: &MessageReply,
        on_blue: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let target_id = reply.id;
        let recalled = reply.recalled
            || self
                .messages
                .get(&channel)
                .and_then(|log| log.get(&target_id))
                .is_some_and(|m| m.recalled);
        let excerpt = if recalled {
            crate::i18n::tr("原消息已撤回").to_owned()
        } else {
            reply.excerpt.clone()
        };
        let (bg_color, bar_color, name_color, body_color) = if on_blue {
            (
                rgba(0xffffff24),
                rgba(0xffffffb8),
                rgba(0xffffffef),
                rgba(0xffffffcc),
            )
        } else {
            (
                rgba(0x235fce14),
                rgba(0x235fceaa),
                rgba(0x172641ee),
                rgba(0x53657fee),
            )
        };
        row()
            .id(("reply-quote", msg_id as usize))
            .test_support()
            .w_full()
            .min_w_0()
            .gap_2()
            .px_2()
            .py_1()
            .mb_1()
            .rounded_md()
            .bg(bg_color)
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.jump_to_message(channel, target_id);
                cx.notify();
            }))
            .child(
                div()
                    .w(px(2.5))
                    .self_stretch()
                    .rounded_full()
                    .bg(bar_color)
                    .flex_shrink_0(),
            )
            .child(
                column()
                    .min_w_0()
                    .flex_1()
                    .gap(px(1.))
                    .child(
                        div()
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(name_color)
                            .truncate()
                            .child(reply.name.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(body_color)
                            .truncate()
                            .child(excerpt),
                    ),
            )
            .into_any_element()
    }

    fn message_list(&self, cx: &Context<Self>) -> Stateful<Div> {
        column()
            .id("messages")
            .flex_1()
            .min_h_0()
            .smooth_list(self, "messages", cx)
            .gap(px(if self.profile.preferences.compact {
                4.
            } else {
                8.
            }))
            .p_4()
    }

    fn composer(&self, enabled: bool, disabled_label: &'static str, cx: &Context<Self>) -> Div {
        let file_blocked = self.file_block();
        let attach_disabled = file_blocked.is_some();
        let transfers_open = self.has_subwindow(&SubWindowKey::Transfers);
        let active_files = self
            .files
            .tickets
            .keys()
            .filter(|id| !self.files.auto.contains(id))
            .count()
            + self.files.drafts.len();
        let attach_btn = Button::new("attach-file")
            .ghost()
            .small()
            .rounded_lg()
            .when(!attach_disabled, |btn| btn.bg(rgb(BLUE_BG)))
            .icon(icon(
                IconName::Paperclip,
                if attach_disabled { DIM } else { BLUE },
                16.,
            ))
            .accessibility_label(crate::i18n::tr("添加附件"))
            .disabled(attach_disabled)
            .tooltip(file_blocked.unwrap_or(crate::i18n::tr("添加附件，也可拖放或 Ctrl + V 粘贴")))
            .on_click(cx.listener(|this, _, w, cx| {
                this.pick_files(w, cx);
                cx.notify();
            }));
        let files_btn = Button::new("files-open")
            .ghost()
            .small()
            .rounded_lg()
            .when(transfers_open || active_files > 0, |btn| btn.secondary())
            .icon(icon(
                IconName::FolderOpen,
                if transfers_open || active_files > 0 {
                    BLUE
                } else {
                    MUTED
                },
                16.,
            ))
            .when(active_files > 0, |btn| btn.label(active_files.to_string()))
            .accessibility_label(crate::i18n::tr("文件与传输记录"))
            .tooltip(crate::i18n::tr("传输管理器与附件列表 · Ctrl + J"))
            .on_click(cx.listener(|this, _, _, cx| {
                this.open_transfers_window(cx);
                cx.notify();
            }));
        let tools = row()
            .flex_shrink_0()
            .gap_0p5()
            .p(px(3.))
            .rounded_lg()
            .bg(rgb(WASH))
            .border_1()
            .border_color(rgb(LINE))
            .children(enabled.then(|| {
                action(
                    "emoji-picker",
                    "😊",
                    if self.emoji { Look::Soft } else { Look::Ghost },
                    cx,
                    |this, _, _| this.emoji = !this.emoji,
                )
                .small()
                .tooltip(crate::i18n::tr("选择表情"))
            }))
            .child(attach_btn)
            .child(files_btn);
        let mut view = row()
            .gap_2()
            .px_4()
            .py_3()
            .flex_shrink_0()
            .border_t_1()
            .border_color(rgb(LINE))
            .bg(rgb(PAPER))
            .child(tools);
        if enabled {
            let send_rev = self
                .motion
                .send_revision(self.profile.preferences.page_animations);
            let send_btn = animate_send_launch(
                action(
                    "send",
                    crate::i18n::tr("发送"),
                    Look::Primary,
                    cx,
                    |this, w, cx| this.send_text(w, cx),
                )
                .icon(IconName::Send),
                send_rev.map(|rev| ("send-launch-anim", rev)),
            );
            view = view
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Textarea::new(&self.fields.compose)),
                )
                .child(send_btn);
        } else {
            view = view.child(secondary(disabled_label).py_2());
        }
        column()
            .flex_shrink_0()
            .children((enabled && self.emoji).then(|| self.emoji_picker(cx)))
            .children(self.files.problem.as_ref().map(|problem| {
                row()
                    .px_4()
                    .gap_1()
                    .child(
                        secondary(crate::i18n::system(problem))
                            .text_color(rgb(RED))
                            .flex_1(),
                    )
                    .child(icon_action(
                        "dismiss-problem",
                        crate::i18n::tr("关闭"),
                        IconName::X,
                        false,
                        cx,
                        |this, _, _| this.files.problem = None,
                    ))
            }))
            .children(self.inline_drafts(cx))
            .children(
                enabled
                    .then(|| self.active_reply().cloned())
                    .flatten()
                    .map(|reply| {
                        row()
                            .id("reply-preview-bar")
                            .test_support()
                            .px_4()
                            .py_1p5()
                            .gap_2()
                            .bg(rgb(WASH))
                            .border_t_1()
                            .border_color(rgb(LINE))
                            .child(icon(IconName::Quote, BLUE, 14.))
                            .child(
                                div()
                                    .w(px(2.5))
                                    .h(px(16.))
                                    .rounded_full()
                                    .bg(rgb(BLUE))
                                    .flex_shrink_0(),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(BLUE))
                                    .flex_shrink_0()
                                    .child(localized!("回复 {}", "Replying to {}", reply.name)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.))
                                    .text_color(rgb(MUTED))
                                    .child(reply.excerpt),
                            )
                            .child(icon_action(
                                "cancel-reply",
                                crate::i18n::tr("取消引用"),
                                IconName::X,
                                false,
                                cx,
                                |this, _, _| this.clear_reply(),
                            ))
                    }),
            )
            .child(view)
    }

    pub(crate) fn allowed_parent(&self, id: ChannelId) -> bool {
        let mut next = Some(id);
        while let Some(parent) = next {
            if self.channel_form.id == Some(parent) {
                return false;
            }
            next = self.channel(parent).and_then(|room| room.channel.parent);
        }
        true
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Look {
    Primary,
    Soft,
    Outline,
    Ghost,
    Danger,
}

pub(crate) fn action(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    look: Look,
    cx: &Context<Workspace>,
    handler: impl Fn(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
) -> Button {
    let button = Button::new(id)
        .label(label)
        .on_click(cx.listener(move |this, _, window, cx| {
            handler(this, window, cx);
            cx.notify();
        }));
    match look {
        Look::Primary => button.primary(),
        Look::Soft => button.secondary(),
        Look::Outline => button.outline(),
        Look::Ghost => button.ghost(),
        Look::Danger => button.danger(),
    }
}

pub(crate) fn ws_action(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    look: Look,
    ws: &Entity<Workspace>,
    handler: impl Fn(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
) -> Button {
    let ws = ws.clone();
    let button = Button::new(id).label(label).on_click(move |_, window, cx| {
        ws.update(cx, |this, cx| {
            handler(this, window, cx);
            cx.notify();
        });
    });
    match look {
        Look::Primary => button.primary(),
        Look::Soft => button.secondary(),
        Look::Outline => button.outline(),
        Look::Ghost => button.ghost(),
        Look::Danger => button.danger(),
    }
}

fn icon_action(
    id: &'static str,
    label: &'static str,
    symbol: IconName,
    active: bool,
    cx: &Context<Workspace>,
    handler: impl Fn(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
) -> Button {
    Button::new(id)
        .ghost()
        .when(active, |button| button.secondary())
        .small()
        .icon(icon(symbol, if active { BLUE } else { MUTED }, 16.))
        .accessibility_label(label)
        .tooltip(label)
        .on_click(cx.listener(move |this, _, window, cx| {
            handler(this, window, cx);
            cx.notify();
        }))
}

fn danger_icon_action(
    id: &'static str,
    label: &'static str,
    symbol: IconName,
    active: bool,
    cx: &Context<Workspace>,
    handler: impl Fn(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
) -> Button {
    Button::new(id)
        .ghost()
        .small()
        .when(active, |button| button.bg(rgb(RED_BG)))
        .icon(icon(symbol, if active { RED } else { MUTED }, 16.))
        .accessibility_label(label)
        .tooltip(label)
        .on_click(cx.listener(move |this, _, window, cx| {
            handler(this, window, cx);
            cx.notify();
        }))
}

fn preview_stat(label: &'static str, value: String) -> Div {
    column()
        .gap_0p5()
        .min_w(px(124.))
        .flex_1()
        .px_2p5()
        .py_2()
        .rounded_md()
        .bg(rgb(CLOUD))
        .child(secondary(label))
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .truncate()
                .child(value),
        )
}

fn rail_item(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    mark: impl IntoElement,
    active: bool,
    rail_rev: Option<usize>,
    cx: &Context<Workspace>,
    handler: impl Fn(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
) -> Div {
    rail_item_styled(
        id,
        label,
        mark,
        active,
        None,
        None,
        rail_rev,
        cx,
        move |this, _, window, cx| handler(this, window, cx),
    )
}

fn corner_badge_text(count: usize) -> SharedString {
    if count > 99 {
        SharedString::from("99+")
    } else {
        SharedString::from(count.to_string())
    }
}

#[allow(clippy::too_many_arguments)]
fn rail_item_styled(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    mark: impl IntoElement,
    active: bool,
    status_color: Option<u32>,
    corner_badge: Option<(&'static str, SharedString)>,
    rail_rev: Option<usize>,
    cx: &Context<Workspace>,
    handler: impl Fn(&mut Workspace, &ClickEvent, &mut Window, &mut Context<Workspace>) + 'static,
) -> Div {
    let label = label.into();
    let pill = active.then(|| {
        let base = div()
            .absolute()
            .left_0()
            .w(px(3.5))
            .rounded_r_full()
            .bg(rgb(0x8bb8ff));
        match rail_rev {
            Some(rev) => base
                .with_animation(
                    ("rail-pill-anim", rev),
                    Animation::new(Duration::from_millis(180)).with_easing(ease_out_quint()),
                    |bar, p| bar.h(px(8. + 16. * p)).opacity(0.4 + 0.6 * p),
                )
                .into_any_element(),
            None => base.h(px(24.)).into_any_element(),
        }
    });
    row()
        .relative()
        .w_full()
        .justify_center()
        .flex_shrink_0()
        .children(pill)
        .child(
            div()
                .relative()
                .size(px(44.))
                .flex_shrink_0()
                .child(
                    Button::new(id)
                        .custom(ButtonCustomVariant::new(cx))
                        .p_0()
                        .size(px(44.))
                        .flex_shrink_0()
                        .accessibility_label(label.clone())
                        .tooltip(label)
                        .child(
                            row()
                                .relative()
                                .size(px(42.))
                                .justify_center()
                                .rounded(px(if active { 13. } else { 15. }))
                                .bg(rgb(if active { BLUE } else { 0x263e60 }))
                                .border_1()
                                .border_color(rgb(if active { 0x6196fb } else { 0x344e71 }))
                                .hover(|style| {
                                    if active {
                                        style.bg(rgb(0x2a69dc)).border_color(rgb(0x7aa8ff))
                                    } else {
                                        style.bg(rgb(0x334f78)).border_color(rgb(0x557eb8))
                                    }
                                })
                                .child(mark)
                                .children(status_color.map(|color| {
                                    div()
                                        .absolute()
                                        .right(px(2.))
                                        .bottom(px(2.))
                                        .size(px(9.))
                                        .rounded_full()
                                        .bg(rgb(color))
                                        .border_1()
                                        .border_color(rgb(RAIL))
                                })),
                        )
                        .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                            handler(this, event, window, cx);
                            cx.notify();
                        })),
                )
                .children(corner_badge.map(|(badge_id, text)| {
                    row()
                        .id(badge_id)
                        .test_support()
                        .absolute()
                        .top(px(-2.))
                        .right(px(-2.))
                        .min_w(px(17.))
                        .h(px(17.))
                        .px(px(4.))
                        .justify_center()
                        .rounded_full()
                        .bg(rgb(0xd93b48))
                        .border_1()
                        .border_color(rgb(RAIL))
                        .text_color(rgb(PAPER))
                        .text_size(px(10.))
                        .line_height(px(10.))
                        .font_weight(FontWeight::BOLD)
                        .child(text)
                })),
        )
}

fn drop_insert_line(top: bool) -> Div {
    let base = div()
        .absolute()
        .left(px(2.))
        .right(px(2.))
        .h(px(2.))
        .bg(rgb(BLUE))
        .rounded_full()
        .child(
            div()
                .absolute()
                .left(px(-3.))
                .top(px(-2.))
                .size(px(6.))
                .rounded_full()
                .bg(rgb(BLUE)),
        );
    if top {
        base.top(px(-1.))
    } else {
        base.bottom(px(-1.))
    }
}

fn rail_home_item(
    active: bool,
    rail_rev: Option<usize>,
    scale: f32,
    cx: &Context<Workspace>,
    handler: impl Fn(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
) -> Div {
    let pill = active.then(|| {
        let base = div()
            .absolute()
            .left_0()
            .w(px(3.5))
            .rounded_r_full()
            .bg(rgb(0x8bb8ff));
        match rail_rev {
            Some(rev) => base
                .with_animation(
                    ("rail-pill-anim", rev),
                    Animation::new(Duration::from_millis(180)).with_easing(ease_out_quint()),
                    |bar, p| bar.h(px(8. + 16. * p)).opacity(0.4 + 0.6 * p),
                )
                .into_any_element(),
            None => base.h(px(24.)).into_any_element(),
        }
    });
    let radius = if active { 13. } else { 15. };
    row()
        .relative()
        .w_full()
        .justify_center()
        .flex_shrink_0()
        .children(pill)
        .child(
            Button::new("rail-home")
                .custom(ButtonCustomVariant::new(cx))
                .p_0()
                .size(px(44.))
                .flex_shrink_0()
                .accessibility_label(crate::i18n::tr("PigeonChat 首页"))
                .tooltip(crate::i18n::tr("PigeonChat 首页"))
                .child(
                    row()
                        .size(px(42.))
                        .justify_center()
                        .overflow_hidden()
                        .rounded(px(radius))
                        .bg(rgb(BLUE))
                        .border_1()
                        .border_color(rgb(if active { 0x7aa8ff } else { 0x3b5e96 }))
                        .opacity(if active { 1. } else { 0.88 })
                        .hover(|style| style.opacity(1.).border_color(rgb(0x7aa8ff)))
                        .child(app_icon(40., scale).rounded(px(radius - 1.))),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    handler(this, window, cx);
                    cx.notify();
                })),
        )
}

fn server_mark(name: &str, active: bool) -> Div {
    let initials: String = name.trim().chars().take(2).collect();
    div()
        .text_size(px(15.))
        .font_weight(FontWeight::BOLD)
        .text_color(rgb(if active { PAPER } else { 0xdce8ff }))
        .child(initials)
}

fn app_icon(size: f32, scale: f32) -> Img {
    static ICON_32: LazyLock<Arc<Image>> = LazyLock::new(|| {
        Arc::new(Image::from_bytes(
            ImageFormat::Png,
            include_bytes!(concat!(env!("OUT_DIR"), "/pigeonchat-32.png")).to_vec(),
        ))
    });
    static ICON_48: LazyLock<Arc<Image>> = LazyLock::new(|| {
        Arc::new(Image::from_bytes(
            ImageFormat::Png,
            include_bytes!(concat!(env!("OUT_DIR"), "/pigeonchat-48.png")).to_vec(),
        ))
    });
    static ICON_64: LazyLock<Arc<Image>> = LazyLock::new(|| {
        Arc::new(Image::from_bytes(
            ImageFormat::Png,
            include_bytes!(concat!(env!("OUT_DIR"), "/pigeonchat-64.png")).to_vec(),
        ))
    });
    static ICON_96: LazyLock<Arc<Image>> = LazyLock::new(|| {
        Arc::new(Image::from_bytes(
            ImageFormat::Png,
            include_bytes!(concat!(env!("OUT_DIR"), "/pigeonchat-96.png")).to_vec(),
        ))
    });
    let physical = (size * scale.max(1.)).round();
    let image = if physical <= 34. {
        ICON_32.clone()
    } else if physical <= 50. {
        ICON_48.clone()
    } else if physical <= 70. {
        ICON_64.clone()
    } else {
        ICON_96.clone()
    };
    img(image)
        .size(px(size))
        .rounded(px((size * 0.24).round()))
        .flex_shrink_0()
}

pub(crate) fn sidebar_title(title: &'static str, symbol: impl IntoElement) -> Div {
    row()
        .h(px(54.))
        .flex_shrink_0()
        .gap_2()
        .px_2()
        .child(symbol)
        .child(div().font_weight(FontWeight::BOLD).child(title))
}

fn dock_identity(name: &str, caption: &str) -> Div {
    dock_identity_tinted(name, caption, MUTED)
}

fn dock_identity_tinted(name: &str, caption: &str, caption_color: u32) -> Div {
    column()
        .min_w_0()
        .flex_1()
        .child(
            div()
                .text_size(px(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(INK))
                .truncate()
                .child(name.to_owned()),
        )
        .child(
            div()
                .text_size(px(11.))
                .text_color(rgb(caption_color))
                .truncate()
                .child(caption.to_owned()),
        )
}

fn speaking_bars(id: impl Into<ElementId>, color: u32, animate: bool) -> AnyElement {
    let container = row().h(px(12.)).gap(px(1.5)).items_center().flex_shrink_0();
    if animate {
        container
            .with_animation(
                id,
                Animation::new(Duration::from_millis(620))
                    .repeat_synced()
                    .with_max_fps(24.),
                move |bars, progress| {
                    let phase = progress * 2. * PI;
                    let h1 = 4. + 7. * (0.5 + 0.5 * phase.sin());
                    let h2 = 4. + 8. * (0.5 + 0.5 * (phase + 2.1).sin());
                    let h3 = 4. + 7. * (0.5 + 0.5 * (phase + 4.2).sin());
                    bars.child(div().w(px(2.5)).h(px(h1)).rounded_full().bg(rgb(color)))
                        .child(div().w(px(2.5)).h(px(h2)).rounded_full().bg(rgb(color)))
                        .child(div().w(px(2.5)).h(px(h3)).rounded_full().bg(rgb(color)))
                },
            )
            .into_any_element()
    } else {
        container
            .child(div().w(px(2.5)).h(px(6.)).rounded_full().bg(rgb(color)))
            .child(div().w(px(2.5)).h(px(11.)).rounded_full().bg(rgb(color)))
            .child(div().w(px(2.5)).h(px(8.)).rounded_full().bg(rgb(color)))
            .into_any_element()
    }
}

fn status_dot(
    id: impl Into<ElementId>,
    color: u32,
    size: f32,
    pulse: bool,
    animate: bool,
) -> AnyElement {
    let base = dot(color, size);
    if pulse && animate {
        base.with_animation(
            id,
            Animation::new(Duration::from_millis(900))
                .repeat_synced()
                .with_max_fps(20.)
                .with_easing(pulsating_between(0.35, 1.0)),
            |el, alpha| el.opacity(alpha),
        )
        .into_any_element()
    } else {
        base.into_any_element()
    }
}

fn animate_slide_up<E, I>(element: E, id: Option<I>, distance: f32) -> AnyElement
where
    E: IntoElement + Styled + 'static,
    I: Into<ElementId>,
{
    match id {
        Some(id) => element
            .relative()
            .with_animation(
                id,
                Animation::new(Duration::from_millis(180)).with_easing(ease_out_quint()),
                move |el, p| el.top(px(distance * (1. - p))).opacity(0.45 + 0.55 * p),
            )
            .into_any_element(),
        None => element.into_any_element(),
    }
}

fn animate_slide_down<E, I>(element: E, id: Option<I>, distance: f32) -> AnyElement
where
    E: IntoElement + Styled + 'static,
    I: Into<ElementId>,
{
    match id {
        Some(id) => element
            .relative()
            .with_animation(
                id,
                Animation::new(Duration::from_millis(160)).with_easing(ease_out_quint()),
                move |el, p| el.top(px(-distance * (1. - p))).opacity(0.45 + 0.55 * p),
            )
            .into_any_element(),
        None => element.into_any_element(),
    }
}

fn animate_slide_left<E, I>(element: E, id: Option<I>, distance: f32) -> AnyElement
where
    E: IntoElement + Styled + 'static,
    I: Into<ElementId>,
{
    match id {
        Some(id) => element
            .relative()
            .with_animation(
                id,
                Animation::new(Duration::from_millis(180)).with_easing(ease_out_quint()),
                move |el, p| el.left(px(distance * (1. - p))).opacity(0.5 + 0.5 * p),
            )
            .into_any_element(),
        None => element.into_any_element(),
    }
}

fn animate_tactile_nudge<I>(element: impl IntoElement, id: Option<I>) -> AnyElement
where
    I: Into<ElementId>,
{
    let wrapped = div().relative().child(element);
    match id {
        Some(id) => wrapped
            .with_animation(
                id,
                Animation::new(Duration::from_millis(180)).with_easing(ease_out_quint()),
                |el, p| el.top(px(-2.5 * (PI * p).sin())),
            )
            .into_any_element(),
        None => wrapped.into_any_element(),
    }
}

fn animate_message_bubble<I>(element: Div, id: Option<I>, mine: bool, flat_post: bool) -> AnyElement
where
    I: Into<ElementId>,
{
    match id {
        Some(id) => {
            let x_offset = if flat_post {
                0.
            } else if mine {
                4.
            } else {
                -4.
            };
            let y_offset = 6.;
            // Keep the direct child of `message_list` completely fixed in layout
            // so animating `.top(...)` never alters `ScrollHandle::max_offset()`
            // while `Scrolling` smoothly eases `offset.y` in exact lockstep.
            div()
                .w_full()
                .flex_shrink_0()
                .child(
                    element.relative().with_animation(
                        id,
                        Animation::new(Duration::from_millis(
                            crate::scrolling::MESSAGE_SCROLL_DURATION_MS,
                        ))
                        .with_easing(ease_out_quint()),
                        move |el, p| {
                            let remain = 1. - p;
                            el.top(px(y_offset * remain))
                                .when(x_offset != 0., |el| el.left(px(x_offset * remain)))
                                .opacity(0.25 + 0.75 * p)
                        },
                    ),
                )
                .into_any_element()
        }
        None => element.into_any_element(),
    }
}

fn animate_send_launch<I>(element: impl IntoElement, id: Option<I>) -> AnyElement
where
    I: Into<ElementId>,
{
    let wrapped = div().relative().child(element);
    match id {
        Some(id) => wrapped
            .with_animation(
                id,
                Animation::new(Duration::from_millis(180)).with_easing(ease_out_quint()),
                |el, p| el.left(px(3.5 * (PI * p).sin())),
            )
            .into_any_element(),
        None => wrapped.into_any_element(),
    }
}

pub(crate) fn row() -> Div {
    div().flex().items_center()
}
pub(crate) fn column() -> Div {
    div().flex().flex_col()
}
pub(crate) fn secondary(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(12.))
        .text_color(rgb(MUTED))
        .child(text.into())
}
pub(crate) fn icon(name: IconName, color: u32, size: f32) -> Icon {
    Icon::new(name).with_size(px(size)).text_color(rgb(color))
}
fn dot(color: u32, size: f32) -> Div {
    div()
        .size(px(size))
        .rounded_full()
        .flex_shrink_0()
        .bg(rgb(color))
}
pub(crate) fn badge(text: impl Into<SharedString>, fg: u32, bg: u32) -> Div {
    row()
        .flex_shrink_0()
        .px_2()
        .py_1()
        .rounded_full()
        .bg(rgb(bg))
        .text_color(rgb(fg))
        .text_size(px(12.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(text.into())
}
fn unread_pill(count: usize) -> Div {
    row()
        .flex_shrink_0()
        .min_w(px(16.))
        .h(px(16.))
        .px(px(4.5))
        .justify_center()
        .rounded_full()
        .bg(rgb(0x7c8b9e))
        .text_color(rgb(PAPER))
        .text_size(px(10.))
        .line_height(px(10.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(corner_badge_text(count))
}
pub(crate) fn field_view(label: &str, input: impl IntoElement) -> Div {
    column()
        .gap_1()
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child(label.to_owned()),
        )
        .child(input)
}
pub(crate) fn avatar(text: &str, bg: u32, fg: u32, size: f32) -> Div {
    row()
        .size(px(size))
        .flex_shrink_0()
        .justify_center()
        .rounded_full()
        .bg(rgb(bg))
        .text_color(rgb(fg))
        .font_weight(FontWeight::SEMIBOLD)
        .child(
            text.chars()
                .next()
                .unwrap_or('?')
                .to_uppercase()
                .to_string(),
        )
}
pub(crate) fn info_box(title: &str, text: Option<String>, alert: bool) -> Div {
    column()
        .gap_2()
        .p_3()
        .rounded_lg()
        .bg(rgb(if alert { RED_BG } else { BLUE_BG }))
        .child(
            div()
                .font_weight(FontWeight::BOLD)
                .text_color(rgb(if alert { RED } else { BLUE }))
                .child(title.to_owned()),
        )
        .children(text.map(secondary))
}
pub(crate) fn fingerprint(label: &'static str, value: &str, cx: &Context<Workspace>) -> Div {
    let copy = value.to_owned();
    column()
        .gap_1()
        .child(
            row().justify_between().child(secondary(label)).child(
                action(
                    label,
                    crate::i18n::tr("复制"),
                    Look::Ghost,
                    cx,
                    move |this, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                        this.inform(localized!("已复制{label}", "Copied {label}"));
                    },
                )
                .small(),
            ),
        )
        .child(
            div()
                .bg(rgb(PAPER))
                .rounded_md()
                .p_2()
                .font_family("Consolas")
                .text_size(px(12.))
                .child(
                    value
                        .as_bytes()
                        .chunks(32)
                        .filter_map(|chunk| std::str::from_utf8(chunk).ok())
                        .collect::<Vec<_>>()
                        .join("\n"),
                ),
        )
}
pub(crate) fn role_name(role: pigeon_protocol::Role) -> &'static str {
    match role {
        pigeon_protocol::Role::Guest => crate::i18n::tr("访客"),
        pigeon_protocol::Role::Member => crate::i18n::tr("成员"),
        pigeon_protocol::Role::Admin => crate::i18n::tr("管理员"),
        pigeon_protocol::Role::Owner => crate::i18n::tr("服主"),
    }
}

pub(crate) fn lifetime_name(lifetime: ChannelLifetime) -> &'static str {
    match lifetime {
        ChannelLifetime::Permanent => crate::i18n::tr("永久"),
        ChannelLifetime::SemiPermanent => crate::i18n::tr("半永久"),
        ChannelLifetime::Temporary => crate::i18n::tr("临时"),
    }
}

fn member_caption(member: &Member) -> &'static str {
    if member.away.is_some() {
        crate::i18n::tr("已离开")
    } else {
        role_name(member.role)
    }
}

fn tree_indent(depth: usize) -> f32 {
    depth.min(5) as f32 * 16. + depth.saturating_sub(5).min(3) as f32 * 5.
}

fn channel_row_height(compact: bool, category: bool) -> f32 {
    (if compact { 25. } else { 30. }) + if category { 2. } else { 0. }
}

fn tree_stem(x: f32) -> Div {
    div()
        .absolute()
        .left(px(x))
        .top_0()
        .w(px(1.))
        .bg(rgb(TREE_LINE))
}

fn tree_branch(entry: impl IntoElement, x: f32, arm: f32, height: f32, last: bool) -> Div {
    let midpoint = (height / 2.).floor();
    div()
        .relative()
        .min_w_0()
        .child(if last {
            tree_stem(x).h(px(midpoint + 1.))
        } else {
            tree_stem(x).bottom_0()
        })
        .child(
            div()
                .absolute()
                .left(px(x))
                .top(px(midpoint))
                .w(px(arm))
                .h(px(1.))
                .bg(rgb(TREE_LINE)),
        )
        .child(entry)
}

fn filtered_rooms(
    state: &Snapshot,
    query: &str,
    show_members: impl Fn(ChannelId) -> bool,
) -> Option<HashSet<ChannelId>> {
    if query.is_empty() {
        return None;
    }
    let ancestors: HashMap<_, _> = state
        .channels
        .iter()
        .map(|view| (view.channel.id, view.channel.parent))
        .collect();
    let channels = state
        .channels
        .iter()
        .filter(|view| view.channel.name.to_lowercase().contains(query))
        .map(|view| view.channel.id);
    let members = state.members.iter().filter_map(|member| {
        let room = member.room?;
        (show_members(room) && member.name.to_lowercase().contains(query)).then_some(room)
    });
    let mut visible = HashSet::new();
    for id in channels.chain(members) {
        let mut current = Some(id);
        while let Some(id) = current {
            if !visible.insert(id) {
                break;
            }
            current = ancestors.get(&id).copied().flatten();
        }
    }
    Some(visible)
}

fn main_panel() -> Div {
    column().flex_1().min_w_0().min_h_0().bg(rgb(WASH))
}

pub(crate) fn section_title(symbol: IconName, title: &'static str) -> Div {
    row().gap_2().child(icon(symbol, BLUE, 17.)).child(
        div()
            .font_weight(FontWeight::BOLD)
            .text_size(px(16.))
            .child(title),
    )
}

fn chat_header(symbol: IconName, title: &str, detail: &str) -> Div {
    row()
        .flex_shrink_0()
        .h(px(61.))
        .px_5()
        .gap_3()
        .border_b_1()
        .border_color(rgb(LINE))
        .child(
            row()
                .size(px(34.))
                .flex_shrink_0()
                .justify_center()
                .rounded_lg()
                .bg(rgb(BLUE_BG))
                .child(icon(symbol, BLUE, 18.)),
        )
        .child(
            column()
                .min_w_0()
                .flex_1()
                .gap_1()
                .child(
                    div()
                        .text_size(px(19.))
                        .font_weight(FontWeight::BOLD)
                        .truncate()
                        .child(title.to_owned()),
                )
                .child(secondary(detail.to_owned()).truncate()),
        )
}

pub(crate) fn card() -> Div {
    column()
        .gap_4()
        .p_4()
        .border_1()
        .border_color(rgb(LINE))
        .rounded_lg()
        .bg(rgb(PAPER))
}

pub(crate) fn panel_scroll(
    ws: &Workspace,
    id: &'static str,
    label: &'static str,
    cx: &Context<Workspace>,
) -> Stateful<Div> {
    main_panel()
        .id(id)
        .smooth_list(ws, id, cx)
        .gap_4()
        .p_5()
        .child(
            row()
                .gap_3()
                .child(
                    action(
                        "back-to-chat",
                        crate::i18n::tr("返回"),
                        Look::Outline,
                        cx,
                        |this, _, _| {
                            this.open_community();
                            this.confirm = None;
                            this.notice = None;
                        },
                    )
                    .icon(IconName::ArrowLeft)
                    .small(),
                )
                .child(
                    div()
                        .text_size(px(22.))
                        .font_weight(FontWeight::BOLD)
                        .child(label),
                ),
        )
}

pub(crate) fn empty_state(symbol: IconName, headline: &'static str, detail: &'static str) -> Div {
    column()
        .min_h(px(152.))
        .items_center()
        .justify_center()
        .gap_2()
        .p_4()
        .child(
            row()
                .size(px(45.))
                .justify_center()
                .rounded_lg()
                .bg(rgb(BLUE_BG))
                .child(icon(symbol, BLUE, 21.)),
        )
        .child(div().font_weight(FontWeight::BOLD).child(headline))
        .child(secondary(detail).text_center())
}

pub(crate) fn local_time(timestamp: i64) -> String {
    chrono::DateTime::from_timestamp(timestamp, 0).map_or_else(String::new, |date| {
        let local = date.with_timezone(&chrono::Local);
        let today = chrono::Local::now().date_naive();
        local
            .format(if local.date_naive() == today {
                "%H:%M"
            } else {
                "%m-%d %H:%M"
            })
            .to_string()
    })
}

pub(crate) fn local_time_seconds(timestamp: i64) -> String {
    chrono::DateTime::from_timestamp(timestamp, 0).map_or_else(String::new, |date| {
        let local = date.with_timezone(&chrono::Local);
        let today = chrono::Local::now().date_naive();
        local
            .format(if local.date_naive() == today {
                "%H:%M:%S"
            } else {
                "%m-%d %H:%M:%S"
            })
            .to_string()
    })
}

pub(crate) fn message_line(name: &str, text: &str, detail: String, mine: bool) -> Div {
    row()
        .items_start()
        .gap_3()
        .px_3()
        .py_2()
        .rounded_lg()
        .hover(|style| style.bg(rgb(WASH)))
        .child(avatar(
            name,
            if mine { BLUE_BG } else { CLOUD },
            if mine { BLUE } else { MUTED },
            32.,
        ))
        .child(
            column()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(
                    row()
                        .gap_2()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(px(13.))
                                .child(name.to_owned()),
                        )
                        .child(secondary(detail)),
                )
                .child(
                    div()
                        .id("result-text")
                        .role(gpui_kit::Role::Label)
                        .aria_label(format!("{name} · {text}"))
                        .text_size(px(14.))
                        .child(text.to_owned()),
                ),
        )
}

fn bubble_meta(name: &str, detail: String, mine: bool, error: bool) -> Div {
    if mine {
        row()
            .gap_2()
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(if error { RED } else { DIM }))
                    .child(detail),
            )
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(12.))
                    .text_color(rgb(BLUE))
                    .child(name.to_owned()),
            )
    } else {
        row()
            .gap_2()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(12.))
                    .text_color(rgb(INK))
                    .child(name.to_owned()),
            )
            .child(div().text_size(px(11.)).text_color(rgb(DIM)).child(detail))
    }
}

fn static_reply_quote_card(reply: &MessageReply, on_soft_blue: bool) -> AnyElement {
    let (bg_color, bar_color, name_color, body_color) = if on_soft_blue {
        (
            rgba(0x235fce16),
            rgba(0x235fceaa),
            rgba(0x172641ee),
            rgba(0x53657fee),
        )
    } else {
        (
            rgba(0xa8334014),
            rgba(0xa83340aa),
            rgba(0xa83340ee),
            rgba(0xa83340cc),
        )
    };
    row()
        .w_full()
        .min_w_0()
        .gap_2()
        .px_2()
        .py_1()
        .mb_1()
        .rounded_md()
        .bg(bg_color)
        .child(
            div()
                .w(px(2.5))
                .self_stretch()
                .rounded_full()
                .bg(bar_color)
                .flex_shrink_0(),
        )
        .child(
            column()
                .min_w_0()
                .flex_1()
                .gap(px(1.))
                .child(
                    div()
                        .text_size(px(11.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(name_color)
                        .truncate()
                        .child(reply.name.clone()),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(body_color)
                        .truncate()
                        .child(reply.excerpt.clone()),
                ),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn chat_bubble(
    id: impl Into<ElementId>,
    selection_id: impl Into<ElementId>,
    name: &str,
    text: &str,
    detail: String,
    mine: bool,
    pending: bool,
    error: bool,
    reply: Option<AnyElement>,
) -> impl IntoElement {
    let (bubble_bg, bubble_border, bubble_fg, sel_bg) = if error {
        (RED_BG, 0xf2b5be, RED, rgba(0xa8334038))
    } else if pending {
        (0xe8f1ff, 0xadc8fb, INK, rgba(0x235fce38))
    } else if mine {
        (BLUE, 0x1e55bd, PAPER, rgba(0xffffff55))
    } else {
        (CLOUD, 0xe1e9f4, INK, rgba(0x235fce38))
    };
    column()
        .id(id)
        .test_support()
        .role(gpui_kit::Role::Label)
        .aria_label(format!("{name} · {detail} · {text}"))
        .px_3()
        .py_2()
        .max_w(px(520.))
        .rounded(px(14.))
        .when(mine, |b| b.rounded_tr(px(4.)))
        .when(!mine, |b| b.rounded_tl(px(4.)))
        .bg(rgb(bubble_bg))
        .border_1()
        .border_color(rgb(bubble_border))
        .text_size(px(14.))
        .text_color(rgb(bubble_fg))
        .children(reply)
        .child(
            div().min_w_0().cursor_text().child(
                gpui_kit::base::SelectableText::new(selection_id, text.to_owned())
                    .selection_color(sel_bg.into()),
            ),
        )
}

#[cfg(test)]
mod transition_tests {
    use super::{ContentPage, PageTransition, SettingsPage, UiMotion};

    #[test]
    fn animation_changes_only_on_navigation_and_stops_when_disabled() {
        let mut state = PageTransition::default();
        assert_eq!(state.update(ContentPage::Connections, true), None);
        let settings = || ContentPage::Settings(SettingsPage::Appearance);
        let first = state.update(settings(), true).unwrap();
        assert_eq!(state.update(settings(), true), Some(first));
        assert_eq!(state.update(settings(), false), None);
        assert_eq!(state.update(ContentPage::Connections, false), None);
        assert_eq!(state.update(ContentPage::Connections, true), None);
        let next = state.update(settings(), true).unwrap();
        assert!(next > first);
    }

    #[test]
    fn ui_motion_triggers_only_on_state_changes_and_honors_disabled_flag() {
        let mut motion = UiMotion::default();
        assert_eq!(motion.mic.update(false, true), None);
        let first_mute = motion.mic.update(true, true).unwrap();
        assert_eq!(motion.mic.update(true, true), Some(first_mute));
        assert_eq!(motion.mic.current(false), None);
        let unmute = motion.mic.update(false, true).unwrap();
        assert!(unmute > first_mute);

        motion.note_room_expanded(7, true);
        let exp = motion.expanded_revision(7, true).unwrap();
        assert_eq!(motion.expanded_revision(7, false), None);
        motion.note_room_collapsed(7);
        assert_eq!(motion.expanded_revision(7, true), None);
        motion.note_room_expanded(7, true);
        assert!(motion.expanded_revision(7, true).unwrap() > exp);

        assert_eq!(motion.send_revision(true), None);
        motion.note_message_sent(true);
        let send1 = motion.send_revision(true).unwrap();
        assert_eq!(motion.send_revision(false), None);
        motion.note_message_sent(true);
        assert!(motion.send_revision(true).unwrap() > send1);

        let id_a = uuid::Uuid::new_v4();
        let id_b = uuid::Uuid::new_v4();
        motion.note_live_message(id_a, true);
        assert!(motion.is_live_message(id_a, true));
        assert!(!motion.is_live_message(id_a, false));
        assert!(!motion.is_live_message(id_b, true));
    }
}
